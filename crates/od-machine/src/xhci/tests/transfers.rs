//! Tests of the transfer rings (S8-42, slice C): control transfers on EP0 and Interrupt IN, with
//! a scripted USB device behind the root port. Every refusal of the contract has its test.

use super::*;
use crate::xhci::slots::EndpointState;
use crate::xhci::trb::{
    CC_BABBLE_DETECTED_ERROR, CC_DATA_BUFFER_ERROR, CC_SHORT_PACKET, CC_STALL_ERROR, CC_STOPPED,
    CC_USB_TRANSACTION_ERROR, TRB_TYPE_LINK, TRB_TYPE_RESET_ENDPOINT,
    TRB_TYPE_SET_TR_DEQUEUE_POINTER, TRB_TYPE_STOP_ENDPOINT, TRB_TYPE_TRANSFER_EVENT,
};
use crate::{ControlResponse, InterruptStatus, UsbDevice};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

pub(super) const IOC: u32 = 1 << 5;
pub(super) const ISP: u32 = 1 << 2;
pub(super) const CH: u32 = 1 << 4;
pub(super) const BEI: u32 = 1 << 9;
pub(super) const IDT: u32 = 1 << 6;

pub(super) const EP0_RING: u64 = 0x7_0000;
/// The 64-bit value `usbxhci` writes in an Event Data TRB: the event it generates carries it.
pub(super) const MARKER: u64 = 0xC_0000;
pub(super) const INTERRUPT_RING: u64 = 0x7_1000;
pub(super) const BUF: u64 = 0x9_0000;
pub(super) const BUF2: u64 = 0xA_0000;
pub(super) const BIG_RING: u64 = 0xB_0000;
pub(super) const INPUT: u64 = 0x5_0000;
pub(super) const OUTPUT_BASE: u64 = 0x6_0000;
pub(super) const EP0: u32 = 1;
pub(super) const EP3: u32 = 3;

#[derive(Default)]
struct Script {
    address: u8,
    requests: Vec<([u8; 8], Vec<u8>)>,
    responses: VecDeque<ControlResponse>,
    reports: VecDeque<Vec<u8>>,
    halted: bool,
    resets: u32,
    /// Announce this length instead of the real report length.
    announce: Option<usize>,
}

/// A device whose answers the test scripts; clones share the script.
#[derive(Clone, Default)]
pub(super) struct TestDevice(Arc<Mutex<Script>>);

impl TestDevice {
    fn with<R>(&self, f: impl FnOnce(&mut Script) -> R) -> R {
        f(&mut self.0.lock().unwrap())
    }
    fn respond(&self, response: ControlResponse) {
        self.with(|s| s.responses.push_back(response));
    }
    fn report(&self, report: &[u8]) {
        self.with(|s| s.reports.push_back(report.to_vec()));
    }
    fn requests(&self) -> Vec<([u8; 8], Vec<u8>)> {
        self.with(|s| s.requests.clone())
    }
}

impl UsbDevice for TestDevice {
    fn address(&self) -> u8 {
        self.with(|s| s.address)
    }
    fn set_address(&mut self, address: u8) {
        self.with(|s| s.address = address);
    }
    fn reset(&mut self) {
        self.with(|s| {
            s.address = 0;
            s.resets += 1;
        });
    }
    fn control(&mut self, setup: &[u8; 8], out_data: &[u8]) -> ControlResponse {
        self.with(|s| {
            s.requests.push((*setup, out_data.to_vec()));
            s.responses.pop_front().unwrap_or(ControlResponse::Stall)
        })
    }
    fn interrupt_in(&mut self) -> InterruptStatus {
        self.with(|s| {
            if s.halted {
                InterruptStatus::Stall
            } else {
                s.reports.front().map_or(InterruptStatus::Nak, |r| {
                    InterruptStatus::Report(s.announce.unwrap_or(r.len()))
                })
            }
        })
    }
    fn take_interrupt_report(&mut self) -> Vec<u8> {
        self.with(|s| s.reports.pop_front().unwrap_or_default())
    }
}

pub(super) fn output(slot: u32) -> u64 {
    OUTPUT_BASE + u64::from(slot) * 0x1000
}

pub(super) fn slot_ctx(port: u32, entries: u32) -> [u32; 8] {
    [entries << 27, port << 16, 0, 0, 0, 0, 0, 0]
}

pub(super) fn ep_ctx(kind: u32, mps: u32, dequeue: u64, interval: u32) -> [u32; 8] {
    let raw = dequeue | 1;
    [
        interval << 16,
        (kind << 3) | (3 << 1) | (mps << 16),
        raw as u32,
        (raw >> 32) as u32,
        8,
        0,
        0,
        0,
    ]
}

pub(super) fn pointer_command(kind: u32, pointer: u64, slot: u32, flags: u32) -> [u32; 4] {
    [
        pointer as u32,
        (pointer >> 32) as u32,
        0,
        (slot << 24) | (kind << 10) | flags,
    ]
}

pub(super) fn endpoint_command(kind: u32, slot: u32, dci: u32) -> [u32; 4] {
    [0, 0, 0, (slot << 24) | (dci << 16) | (kind << 10)]
}

pub(super) fn set_dequeue_command(slot: u32, dci: u32, pointer: u64) -> [u32; 4] {
    [
        (pointer | 1) as u32,
        ((pointer | 1) >> 32) as u32,
        0,
        (slot << 24) | (dci << 16) | (TRB_TYPE_SET_TR_DEQUEUE_POINTER << 10),
    ]
}

// ---- TRB builders (cycle bit 1)

pub(super) fn setup_trb(
    request_type: u8,
    request: u8,
    value: u16,
    index: u16,
    length: u16,
    trt: u32,
    flags: u32,
) -> [u32; 4] {
    [
        u32::from(request_type) | (u32::from(request) << 8) | (u32::from(value) << 16),
        u32::from(index) | (u32::from(length) << 16),
        8,
        (2 << 10) | IDT | (trt << 16) | flags | 1,
    ]
}

pub(super) fn data_trb(buffer: u64, length: u32, dir_in: bool, flags: u32) -> [u32; 4] {
    [
        buffer as u32,
        (buffer >> 32) as u32,
        length,
        (3 << 10) | (u32::from(dir_in) << 16) | flags | 1,
    ]
}

pub(super) fn normal_trb(buffer: u64, length: u32, flags: u32) -> [u32; 4] {
    [
        buffer as u32,
        (buffer >> 32) as u32,
        length,
        (1 << 10) | flags | 1,
    ]
}

pub(super) fn status_trb(dir_in: bool, flags: u32) -> [u32; 4] {
    [0, 0, 0, (4 << 10) | (u32::from(dir_in) << 16) | flags | 1]
}

/// An Event Data TRB (a TD marker) with the 64-bit value the driver wrote in it: the event it
/// generates carries that value, not the address of the marker.
pub(super) fn event_data_trb(parameter: u64, flags: u32) -> [u32; 4] {
    [
        parameter as u32,
        (parameter >> 32) as u32,
        0,
        (7 << 10) | flags | 1,
    ]
}

/// GET_DESCRIPTOR(device) of `length` bytes: setup (TRT IN).
pub(super) fn get_descriptor(length: u16, flags: u32) -> [u32; 4] {
    setup_trb(0x80, 6, 0x0100, 0, length, 3, flags)
}

pub(super) fn set_configuration(flags: u32) -> [u32; 4] {
    setup_trb(0x00, 9, 1, 0, 0, 0, flags)
}

pub(super) struct Fixture {
    pub(super) rig: Rig,
    pub(super) device: TestDevice,
    pub(super) slot: u32,
}

impl Rig {
    pub(super) fn put_ring(&mut self, base: u64, trbs: &[[u32; 4]]) {
        for (index, trb) in trbs.iter().enumerate() {
            self.put_trb(base + 16 * index as u64, *trb);
        }
    }

    pub(super) fn ring_endpoint(&mut self, slot: u32, dci: u32) {
        self.set_dword(doorbell(u64::from(slot)), dci);
    }

    /// Transfer Events and nothing else, in ring order; ERDP follows.
    pub(super) fn transfer_events(&mut self) -> Vec<Event> {
        let events = self.events();
        assert!(
            events.iter().all(|e| e.kind == TRB_TYPE_TRANSFER_EVENT),
            "{events:?}"
        );
        events
    }

    pub(super) fn out_ep_context(&mut self, slot: u32, dci: u32) -> [u32; 8] {
        let raw = self.mem_read(output(slot) + 32 * u64::from(dci), 32);
        let mut context = [0u32; 8];
        for (dword, chunk) in context.iter_mut().zip(raw.chunks_exact(4)) {
            *dword = u32::from_le_bytes(chunk.try_into().unwrap());
        }
        context
    }

    /// Stop Endpoint: both of its events are consumed.
    pub(super) fn stop_endpoint(&mut self, slot: u32, dci: u32) {
        self.push_command(endpoint_command(TRB_TYPE_STOP_ENDPOINT, slot, dci));
        self.ring_command_doorbell();
        self.service();
        assert_eq!(self.events().len(), 2);
    }

    pub(super) fn command_ok(&mut self, trb: [u32; 4]) {
        assert_eq!(self.command(trb).code, CC_SUCCESS);
    }
}

pub(super) fn write_input(rig: &mut Rig, add: u32, slot: [u32; 8], ep0: [u32; 8], ep3: [u32; 8]) {
    let mut put = |address: u64, context: [u32; 8]| {
        let mut raw = Vec::new();
        for dword in context {
            raw.extend_from_slice(&dword.to_le_bytes());
        }
        rig.mem_write(address, &raw);
    };
    put(INPUT, [0, add, 0, 0, 0, 0, 0, 0]);
    put(INPUT + 32, slot);
    put(INPUT + 64, ep0);
    put(INPUT + 128, ep3);
}

/// A running controller with a scripted device on `port`, the port reset, a slot Addressed
/// (BSR = 0) whose EP0 ring is at [`EP0_RING`].
pub(super) fn addressed(port: u32) -> Fixture {
    addressed_with_ring(port, EP0_RING)
}

pub(super) fn addressed_with_ring(port: u32, ep0_ring: u64) -> Fixture {
    addressed_with(port, ep0_ring, |xhci, device| {
        xhci.attach_device(port as usize, Box::new(device.clone()))
            .unwrap();
    })
}

/// The device on `port` behind the rig: the port reset, Enable Slot, the slot addressed (BSR = 0)
/// with its EP0 ring at `ep0_ring`. Used by [`addressed_with`] and after a HCRST, when the
/// driver re-enumerates a controller reset.
pub(super) fn address_a_device(rig: &mut Rig, port: u32, ep0_ring: u64) -> u32 {
    rig.set_dword(portsc(u64::from(port)), PORTSC_PR);
    rig.advance_ns(XHCI_USB_PORT_RESET_NS);
    rig.set_dword(portsc(u64::from(port)), PORTSC_PRC);
    rig.service();
    rig.events();
    let slot = rig.enable_slot().slot_id;
    rig.mem_write(output(slot), &vec![0u8; 0x1000]);
    rig.mem_write(DCBAA + 8 * u64::from(slot), &output(slot).to_le_bytes());
    write_input(
        rig,
        0b11,
        slot_ctx(port, 1),
        ep_ctx(4, 64, ep0_ring, 0),
        [0; 8],
    );
    rig.command_ok(pointer_command(TRB_TYPE_ADDRESS_DEVICE, INPUT, slot, 0));
    slot
}

/// Like [`addressed`]; `attach` puts the device behind the port (the scripted one is passed in).
pub(super) fn addressed_with(
    port: u32,
    ep0_ring: u64,
    attach: impl FnOnce(&XhciHandle, &TestDevice),
) -> Fixture {
    let mut rig = running_rig();
    let device = TestDevice::default();
    attach(&rig.xhci, &device);
    let slot = address_a_device(&mut rig, port, ep0_ring);
    Fixture { rig, device, slot }
}

/// An Addressed slot with the interrupt endpoint configured (ring at [`INTERRUPT_RING`]).
pub(super) fn configured(port: u32) -> Fixture {
    add_interrupt_endpoint(addressed(port), port)
}

pub(super) fn add_interrupt_endpoint(mut f: Fixture, port: u32) -> Fixture {
    let mps = if port == 1 { 8 } else { 6 };
    write_input(
        &mut f.rig,
        0b1001,
        slot_ctx(port, 3),
        [0; 8],
        ep_ctx(7, mps, INTERRUPT_RING, 6),
    );
    f.rig.command_ok(pointer_command(
        TRB_TYPE_CONFIGURE_ENDPOINT,
        INPUT,
        f.slot,
        0,
    ));
    f
}

use crate::xhci::trb::{TRB_TYPE_ADDRESS_DEVICE, TRB_TYPE_CONFIGURE_ENDPOINT};

impl Fixture {
    pub(super) fn state(&self, dci: u32) -> EndpointState {
        self.rig.xhci.endpoint_state(self.slot as usize, dci)
    }
    pub(super) fn ring(&mut self, dci: u32) {
        self.rig.ring_endpoint(self.slot, dci);
        self.rig.service();
    }
}

// ---------------------------------------------------------------- control transfers

fn device_bytes() -> Vec<u8> {
    (0..18).map(|i| 0xA0 + i as u8).collect()
}

#[test]
fn control_in_transfer_returns_the_descriptor_and_completes_the_status_stage() {
    let mut f = addressed(1);
    f.device.respond(ControlResponse::Data(device_bytes()));
    f.rig.put_ring(
        EP0_RING,
        &[
            get_descriptor(18, 0),
            data_trb(BUF, 18, true, IOC),
            status_trb(false, IOC),
        ],
    );
    f.ring(EP0);
    let events = f.rig.transfer_events();
    assert_eq!(events.len(), 2);
    assert_eq!(
        (events[0].parameter, events[0].code),
        (EP0_RING + 16, CC_SUCCESS)
    );
    assert_eq!(events[0].raw[2] & 0xFF_FFFF, 0);
    assert_eq!(
        (events[0].slot_id, (events[0].raw[3] >> 16) & 0x1F),
        (f.slot, EP0)
    );
    assert_eq!(
        (events[1].parameter, events[1].code),
        (EP0_RING + 32, CC_SUCCESS)
    );
    assert_eq!(f.rig.mem_read(BUF, 18), device_bytes());
    let requests = f.device.requests();
    assert_eq!(requests, vec![([0x80, 6, 0, 1, 0, 0, 18, 0], vec![])]);
    assert_eq!(f.state(EP0), EndpointState::Running);
    let context = f.rig.out_ep_context(f.slot, EP0);
    assert_eq!(
        context[2],
        (EP0_RING + 48) as u32 | 1,
        "the dequeue pointer is behind the TD"
    );
}

#[test]
fn control_transfer_without_data_has_only_a_status_stage() {
    let mut f = addressed(1);
    f.device.respond(ControlResponse::Ack);
    f.rig
        .put_ring(EP0_RING, &[set_configuration(0), status_trb(true, IOC)]);
    f.ring(EP0);
    let events = f.rig.transfer_events();
    assert_eq!(events.len(), 1);
    assert_eq!(
        (events[0].parameter, events[0].code),
        (EP0_RING + 16, CC_SUCCESS)
    );
    assert_eq!(f.device.requests()[0].0[1], 9);
}

#[test]
fn control_setup_stage_with_ioc_completes_with_its_own_event() {
    let mut f = addressed(1);
    f.device.respond(ControlResponse::Ack);
    f.rig
        .put_ring(EP0_RING, &[set_configuration(IOC), status_trb(true, 0)]);
    f.ring(EP0);
    let events = f.rig.transfer_events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].parameter, EP0_RING);
    assert_eq!(events[0].code, CC_SUCCESS);
}

#[test]
fn control_out_transfer_passes_the_data_to_the_device() {
    let mut f = addressed(1);
    f.device.respond(ControlResponse::Ack);
    f.rig.mem_write(BUF, &[0xDE, 0xAD, 0xBE]);
    f.rig.put_ring(
        EP0_RING,
        &[
            setup_trb(0x21, 9, 0x0200, 0, 3, 2, 0),
            data_trb(BUF, 3, false, IOC),
            status_trb(true, IOC),
        ],
    );
    f.ring(EP0);
    assert_eq!(f.rig.transfer_events().len(), 2);
    assert_eq!(f.device.requests()[0].1, vec![0xDE, 0xAD, 0xBE]);
}

#[test]
fn control_out_transfer_takes_immediate_data_from_the_trb() {
    let mut f = addressed(1);
    f.device.respond(ControlResponse::Ack);
    let mut data = data_trb(0, 1, false, IOC | IDT);
    data[0] = 0x05;
    f.rig.put_ring(
        EP0_RING,
        &[
            setup_trb(0x21, 9, 0x0200, 0, 1, 2, 0),
            data,
            status_trb(true, IOC),
        ],
    );
    f.ring(EP0);
    assert_eq!(f.rig.transfer_events().len(), 2);
    assert_eq!(f.device.requests()[0].1, vec![0x05]);
}

#[test]
fn control_data_stage_chain_crosses_the_page_boundary() {
    let mut f = addressed(1);
    let config: Vec<u8> = (0..34).map(|i| i as u8).collect();
    f.device.respond(ControlResponse::Data(config.clone()));
    // 20 bytes at the end of one page, 14 bytes in another buffer; only the last TRB has IOC.
    f.rig.put_ring(
        EP0_RING,
        &[
            setup_trb(0x80, 6, 0x0200, 0, 34, 3, 0),
            data_trb(BUF + 0xFEC, 20, true, CH),
            normal_trb(BUF2, 14, IOC),
            status_trb(false, IOC),
        ],
    );
    f.ring(EP0);
    let events = f.rig.transfer_events();
    assert_eq!(events.len(), 2);
    assert_eq!(
        (events[0].parameter, events[0].code),
        (EP0_RING + 32, CC_SUCCESS)
    );
    assert_eq!(f.rig.mem_read(BUF + 0xFEC, 20), config[..20]);
    assert_eq!(f.rig.mem_read(BUF2, 14), config[20..]);
}

#[test]
fn control_data_stage_chain_reports_every_trb_with_ioc() {
    let mut f = addressed(1);
    f.device.respond(ControlResponse::Data(vec![7; 16]));
    f.rig.put_ring(
        EP0_RING,
        &[
            get_descriptor(16, 0),
            data_trb(BUF, 8, true, CH | IOC),
            normal_trb(BUF2, 8, IOC),
            status_trb(false, 0),
        ],
    );
    f.ring(EP0);
    let events = f.rig.transfer_events();
    assert_eq!(
        events.iter().map(|e| e.parameter).collect::<Vec<_>>(),
        vec![EP0_RING + 16, EP0_RING + 32]
    );
}

#[test]
fn control_chain_may_pass_through_a_link_trb() {
    let mut f = addressed(1);
    f.device.respond(ControlResponse::Data(vec![9; 16]));
    let target = EP0_RING + 0x100;
    f.rig.put_ring(
        EP0_RING,
        &[
            get_descriptor(16, 0),
            data_trb(BUF, 8, true, CH),
            [
                target as u32,
                (target >> 32) as u32,
                0,
                (TRB_TYPE_LINK << 10) | 2 | 1,
            ],
        ],
    );
    // After the Link TRB's Toggle Cycle the ring expects cycle 0.
    let mut normal = normal_trb(BUF2, 8, IOC);
    normal[3] &= !1;
    let mut status = status_trb(false, IOC);
    status[3] &= !1;
    // A stale TRB (cycle 1) ends the ring after the Status Stage.
    f.rig
        .put_ring(target, &[normal, status, status_trb(false, 0)]);
    f.ring(EP0);
    let events = f.rig.transfer_events();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].parameter, target);
    let context = f.rig.out_ep_context(f.slot, EP0);
    assert_eq!(
        context[2],
        (target + 32) as u32,
        "dequeue behind the Status Stage, DCS 0"
    );
}

#[test]
fn control_short_packet_with_isp_reports_the_remainder() {
    let mut f = addressed(1);
    f.device.respond(ControlResponse::Data(vec![1; 8]));
    f.rig.put_ring(
        EP0_RING,
        &[
            get_descriptor(18, 0),
            data_trb(BUF, 18, true, ISP),
            status_trb(false, IOC),
        ],
    );
    f.ring(EP0);
    let events = f.rig.transfer_events();
    assert_eq!(events.len(), 2);
    assert_eq!(
        (events[0].parameter, events[0].code),
        (EP0_RING + 16, CC_SHORT_PACKET)
    );
    assert_eq!(events[0].raw[2] & 0xFF_FFFF, 10);
    assert_eq!(
        events[1].code, CC_SUCCESS,
        "the Status Stage still completes"
    );
    assert_eq!(f.rig.mem_read(BUF, 8), vec![1; 8]);
}

#[test]
fn control_short_packet_with_ioc_only_is_also_a_short_packet_event() {
    let mut f = addressed(1);
    f.device.respond(ControlResponse::Data(vec![1; 8]));
    f.rig.put_ring(
        EP0_RING,
        &[
            get_descriptor(18, 0),
            data_trb(BUF, 18, true, IOC),
            status_trb(false, IOC),
        ],
    );
    f.ring(EP0);
    let events = f.rig.transfer_events();
    assert_eq!(
        (events[0].code, events[0].raw[2] & 0xFF_FFFF),
        (CC_SHORT_PACKET, 10)
    );
}

#[test]
fn control_short_packet_without_isp_or_ioc_gives_no_data_stage_event() {
    let mut f = addressed(1);
    f.device.respond(ControlResponse::Data(vec![1; 8]));
    f.rig.put_ring(
        EP0_RING,
        &[
            get_descriptor(18, 0),
            data_trb(BUF, 18, true, 0),
            status_trb(false, IOC),
        ],
    );
    f.ring(EP0);
    let events = f.rig.transfer_events();
    assert_eq!(events.len(), 1, "only the Status Stage event");
    assert_eq!(events[0].parameter, EP0_RING + 32);
    assert_eq!(
        f.rig.mem_read(BUF, 8),
        vec![1; 8],
        "the data was transferred"
    );
}

#[test]
fn control_chain_short_packet_events_follow_the_contract() {
    let mut f = addressed(1);
    f.device.respond(ControlResponse::Data(vec![5; 12]));
    // 8 + 8 + 8 bytes, the device returns 12: the short packet is in the second TRB (ISP only);
    // the first TRB (IOC) completed, the third (IOC) is skipped but reports the same remainder.
    f.rig.put_ring(
        EP0_RING,
        &[
            get_descriptor(24, 0),
            data_trb(BUF, 8, true, CH | IOC),
            normal_trb(BUF + 0x100, 8, CH | ISP),
            normal_trb(BUF + 0x200, 8, IOC),
            status_trb(false, 0),
        ],
    );
    f.ring(EP0);
    let events = f.rig.transfer_events();
    let summary: Vec<_> = events
        .iter()
        .map(|e| (e.parameter, e.code, e.raw[2] & 0xFF_FFFF))
        .collect();
    assert_eq!(
        summary,
        vec![
            (EP0_RING + 16, CC_SUCCESS, 0),
            (EP0_RING + 32, CC_SHORT_PACKET, 4),
            (EP0_RING + 48, CC_SHORT_PACKET, 4),
        ]
    );
    assert_eq!(f.rig.mem_read(BUF + 0x100, 4), vec![5; 4]);
}

#[test]
fn control_transfer_length_is_limited_by_wlength() {
    let mut f = addressed(1);
    f.device.respond(ControlResponse::Data(device_bytes()));
    f.rig.put_ring(
        EP0_RING,
        &[
            get_descriptor(8, 0),
            data_trb(BUF, 18, true, IOC),
            status_trb(false, 0),
        ],
    );
    f.ring(EP0);
    let events = f.rig.transfer_events();
    assert_eq!(
        (events[0].code, events[0].raw[2] & 0xFF_FFFF),
        (CC_SHORT_PACKET, 10)
    );
    assert_eq!(
        f.rig.mem_read(BUF + 8, 4),
        vec![0; 4],
        "nothing beyond wLength is written"
    );
}

#[test]
fn trt_dir_and_wlength_mismatches_are_not_checked_by_the_controller() {
    // xHCI 4.11.2.2: the controller does not check TRT, DIR or the sum of the lengths against wLength.
    let mut f = addressed(1);
    f.device.respond(ControlResponse::Data(device_bytes()));
    f.rig.put_ring(
        EP0_RING,
        &[
            // TRT says "no data", the request says 4 bytes IN, the Data Stage has 18 and DIR OUT
            // for the Status Stage as well.
            setup_trb(0x80, 6, 0x0100, 0, 4, 0, 0),
            data_trb(BUF, 18, true, IOC),
            status_trb(false, IOC),
        ],
    );
    f.ring(EP0);
    let events = f.rig.transfer_events();
    assert_eq!(events.len(), 2);
    assert_eq!(
        events[0].code, CC_SHORT_PACKET,
        "4 bytes of wLength against 18 queued"
    );
    assert_eq!(events[1].code, CC_SUCCESS);
    assert_eq!(f.state(EP0), EndpointState::Running);
}

#[test]
fn a_status_stage_without_ioc_produces_no_event() {
    let mut f = addressed(1);
    f.device.respond(ControlResponse::Ack);
    f.rig
        .put_ring(EP0_RING, &[set_configuration(0), status_trb(true, 0)]);
    f.ring(EP0);
    assert!(f.rig.events().is_empty());
    assert_eq!(
        f.rig.out_ep_context(f.slot, EP0)[2],
        (EP0_RING + 32) as u32 | 1
    );
}

#[test]
fn block_event_interrupt_writes_the_event_without_an_interrupt() {
    let mut f = addressed(1);
    f.device.respond(ControlResponse::Data(vec![1; 16]));
    f.rig.set_dword(IMAN, IP | IE);
    f.rig.set_dword(USBSTS, EINT);
    f.rig.put_ring(
        EP0_RING,
        &[
            get_descriptor(16, 0),
            data_trb(BUF, 8, true, CH),
            normal_trb(BUF2, 8, IOC | BEI),
            status_trb(false, 0),
        ],
    );
    f.ring(EP0);
    assert_eq!(f.rig.iman() & IP, 0);
    assert!(!f.rig.xhci.sample_pci_interrupts());
    assert_eq!(f.rig.transfer_events().len(), 1);
}

#[test]
fn block_event_interrupt_is_ignored_in_the_reserved_bit_of_a_status_stage() {
    let mut f = addressed(1);
    f.device.respond(ControlResponse::Ack);
    f.rig.set_dword(IMAN, IP | IE);
    f.rig.put_ring(
        EP0_RING,
        &[set_configuration(0), status_trb(true, IOC | BEI)],
    );
    f.ring(EP0);
    assert_eq!(f.rig.iman() & IP, IP);
}

#[test]
fn a_zero_length_trb_in_a_chain_takes_no_data_and_the_chain_goes_on() {
    let mut f = addressed(1);
    let bytes: Vec<u8> = (0..34).collect();
    f.device.respond(ControlResponse::Data(bytes.clone()));
    f.rig.put_ring(
        EP0_RING,
        &[
            get_descriptor(34, 0),
            data_trb(BUF, 8, true, CH),
            normal_trb(BUF + 0x100, 0, CH),
            normal_trb(BUF2, 26, IOC),
            status_trb(false, 0),
        ],
    );
    f.ring(EP0);
    let events = f.rig.transfer_events();
    assert_eq!(
        (events[0].code, events[0].raw[2] & 0xFF_FFFF),
        (CC_SUCCESS, 0)
    );
    assert_eq!(f.rig.mem_read(BUF2, 26), bytes[8..]);
}

#[test]
fn an_interrupt_in_chain_short_report_reports_the_remainder_of_the_short_trb() {
    let mut f = configured(1);
    f.device.report(&[1; 6]);
    f.rig.put_ring(
        INTERRUPT_RING,
        &[normal_trb(BUF, 8, CH), normal_trb(BUF2, 8, IOC)],
    );
    f.ring(EP3);
    // The report ends in the first TRB (6 of 8 bytes, remainder 2), which has neither ISP nor
    // IOC: only the later TRB with IOC reports, with the same code and remainder.
    let events = f.rig.transfer_events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].parameter, INTERRUPT_RING + 16);
    assert_eq!(
        (events[0].code, events[0].raw[2] & 0xFF_FFFF),
        (CC_SHORT_PACKET, 2)
    );
}

/// The interrupt TD `usbxhci` queues for a HID device: a chained Normal TRB at the end of the
/// report, followed by an Event Data TRB with IOC — the way it ends a control TD.
#[test]
fn an_interrupt_in_td_ends_at_an_event_data_trb_with_its_report() {
    let mut f = configured(1);
    f.device.report(&[0x1F; 8]);
    f.rig.put_ring(
        INTERRUPT_RING,
        &[normal_trb(BUF, 8, CH), event_data_trb(MARKER, IOC)],
    );
    f.ring(EP3);
    let events = f.rig.transfer_events();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].parameter, MARKER);
    assert_eq!(events[0].code, CC_SUCCESS);
    assert_eq!(events[0].length(), 8, "the bytes the report moved");
    assert!(events[0].event_data());
    assert_eq!(f.rig.mem_read(BUF, 8), vec![0x1F; 8]);
    assert_eq!(f.state(EP3), EndpointState::Running);
}

/// Two Event Data TRBs behind one interrupt report: the first reports the bytes the TD moved,
/// the second the bytes moved since it (none), as the control TD's markers do (EDTLA).
#[test]
fn interrupt_in_markers_report_the_bytes_moved_since_the_previous_marker() {
    let mut f = configured(1);
    f.device.report(&[0x1F; 8]);
    f.rig.put_ring(
        INTERRUPT_RING,
        &[
            normal_trb(BUF, 8, CH),
            event_data_trb(MARKER, IOC),
            event_data_trb(MARKER + 8, IOC),
        ],
    );
    f.ring(EP3);
    let events = f.rig.transfer_events();
    assert_eq!(events.len(), 2, "{events:?}");
    assert_eq!(events[0].parameter, MARKER);
    assert_eq!(events[0].length(), 8, "the first marker took the report");
    assert_eq!(events[1].parameter, MARKER + 8);
    assert_eq!(
        events[1].length(),
        0,
        "the second moved nothing since the first"
    );
    assert_eq!(f.state(EP3), EndpointState::Running);
}

#[test]
fn an_interrupt_in_nak_needs_no_room_in_the_event_ring() {
    let mut f = configured(1);
    // 14 No Ops leave two free TRBs; polling an idle endpoint must not write the Full Error.
    for _ in 0..14 {
        f.rig.push_command(no_op());
    }
    f.rig.ring_command_doorbell();
    f.rig.service();
    f.rig.put_ring(INTERRUPT_RING, &[normal_trb(BUF, 8, IOC)]);
    f.ring(EP3);
    f.rig.service();
    let events = f.rig.peek_events();
    assert_eq!(events.len(), 14, "only the completions");
    assert!(
        events
            .iter()
            .all(|e| e.kind == TRB_TYPE_COMMAND_COMPLETION_EVENT)
    );
}

#[test]
fn the_dequeue_pointer_skips_a_link_trb_behind_a_finished_td() {
    let mut f = configured(1);
    // The first TD is followed by a Link TRB back to the start of the segment (Toggle Cycle).
    f.rig.put_ring(
        INTERRUPT_RING,
        &[
            normal_trb(BUF, 8, IOC),
            [
                INTERRUPT_RING as u32 + 0x100,
                0,
                0,
                (TRB_TYPE_LINK << 10) | 2 | 1,
            ],
        ],
    );
    f.rig.put_trb(
        INTERRUPT_RING + 0x100,
        [BUF as u32 + 0x100, 0, 8, (1 << 10) | IOC],
    );
    f.device.report(&[1; 8]);
    f.ring(EP3);
    f.rig.events();
    // The next TRB (cycle 0 after the toggle) is already valid: Stop Endpoint sees it.
    let context = f.rig.out_ep_context(f.slot, EP3);
    assert_eq!(
        context[2],
        (INTERRUPT_RING + 0x100) as u32,
        "behind the Link TRB, DCS 0"
    );
    f.rig
        .push_command(endpoint_command(TRB_TYPE_STOP_ENDPOINT, f.slot, EP3));
    f.rig.ring_command_doorbell();
    f.rig.service();
    let events = f.rig.events();
    assert_eq!(events[0].code, CC_STOPPED);
    assert_eq!(events[0].parameter, INTERRUPT_RING + 0x100);
}

#[test]
fn a_ring_of_link_trbs_that_cannot_be_passed_is_a_trb_error() {
    let mut f = addressed(1);
    f.rig
        .put_trb(EP0_RING, [EP0_RING as u32, 0, 0, (TRB_TYPE_LINK << 10) | 1]);
    f.ring(EP0);
    let events = f.rig.transfer_events();
    assert_eq!(events[0].code, CC_TRB_ERROR);
    assert_eq!(f.state(EP0), EndpointState::Error);
    assert!(!f.rig.xhci.service_pending());
}

#[test]
fn an_incomplete_control_td_waits_for_its_status_stage() {
    let mut f = addressed(1);
    f.device.respond(ControlResponse::Ack);
    f.rig.put_ring(EP0_RING, &[set_configuration(0)]);
    f.ring(EP0);
    assert!(
        f.device.requests().is_empty(),
        "nothing is executed half-queued"
    );
    assert!(!f.rig.xhci.service_pending());
    f.rig.put_trb(EP0_RING + 16, status_trb(true, IOC));
    f.ring(EP0);
    assert_eq!(f.rig.transfer_events().len(), 1);
}

#[test]
fn a_doorbell_on_an_empty_control_ring_does_nothing() {
    let mut f = addressed(1);
    f.ring(EP0);
    assert!(f.rig.events().is_empty());
    assert_eq!(f.state(EP0), EndpointState::Running);
}

#[test]
fn two_control_tds_in_one_doorbell_both_run() {
    let mut f = addressed(1);
    f.device.respond(ControlResponse::Ack);
    f.device.respond(ControlResponse::Ack);
    f.rig.put_ring(
        EP0_RING,
        &[
            set_configuration(0),
            status_trb(true, IOC),
            set_configuration(0),
            status_trb(true, IOC),
        ],
    );
    f.ring(EP0);
    assert_eq!(f.rig.transfer_events().len(), 2);
    assert_eq!(f.device.requests().len(), 2);
}

#[test]
fn a_default_slot_runs_control_transfers_with_the_device_at_address_zero() {
    let mut rig = running_rig();
    let device = TestDevice::default();
    rig.xhci.attach_device(1, Box::new(device.clone())).unwrap();
    rig.set_dword(portsc(1), PORTSC_PR);
    rig.advance_ns(XHCI_USB_PORT_RESET_NS);
    rig.set_dword(portsc(1), PORTSC_PRC);
    rig.service();
    rig.events();
    let slot = rig.enable_slot().slot_id;
    rig.mem_write(output(slot), &vec![0u8; 0x1000]);
    rig.mem_write(DCBAA + 8 * u64::from(slot), &output(slot).to_le_bytes());
    write_input(
        &mut rig,
        0b11,
        slot_ctx(1, 1),
        ep_ctx(4, 64, EP0_RING, 0),
        [0; 8],
    );
    rig.command_ok(pointer_command(
        TRB_TYPE_ADDRESS_DEVICE,
        INPUT,
        slot,
        1 << 9,
    ));
    device.respond(ControlResponse::Data(device_bytes()));
    rig.put_ring(
        EP0_RING,
        &[
            get_descriptor(8, 0),
            data_trb(BUF, 8, true, IOC),
            status_trb(false, 0),
        ],
    );
    rig.ring_endpoint(slot, EP0);
    rig.service();
    assert_eq!(rig.transfer_events()[0].code, CC_SUCCESS);
}

#[test]
fn control_transfers_are_limited_by_the_trb_budget_of_one_service_call() {
    let mut f = addressed_with_ring(1, BIG_RING);
    // 130 no-data TDs (setup + status, no IOC) = 260 TRBs; one call consumes 256 TRBs.
    let mut trbs = Vec::new();
    for _ in 0..130 {
        trbs.push(set_configuration(0));
        trbs.push(status_trb(true, 0));
    }
    f.rig.put_ring(BIG_RING, &trbs);
    for _ in 0..130 {
        f.device.respond(ControlResponse::Ack);
    }
    f.ring(EP0);
    assert_eq!(f.device.requests().len(), 128);
    assert!(
        f.rig.xhci.service_pending(),
        "the rest waits for the next call"
    );
    f.rig.service();
    assert_eq!(f.device.requests().len(), 130);
    assert!(!f.rig.xhci.service_pending());
}

// ---- errors of control transfers

#[test]
fn a_stalled_request_halts_ep0_with_a_stall_error_on_the_data_stage() {
    let mut f = addressed(1);
    f.device.respond(ControlResponse::Stall);
    f.rig.put_ring(
        EP0_RING,
        &[
            get_descriptor(18, 0),
            data_trb(BUF, 18, true, IOC),
            status_trb(false, IOC),
        ],
    );
    f.ring(EP0);
    let events = f.rig.transfer_events();
    assert_eq!(events.len(), 1, "the Status Stage is not executed");
    assert_eq!(
        (events[0].parameter, events[0].code),
        (EP0_RING + 16, CC_STALL_ERROR)
    );
    assert_eq!(events[0].raw[2] & 0xFF_FFFF, 18);
    assert_eq!(f.state(EP0), EndpointState::Halted);
    assert_eq!(
        f.rig.out_ep_context(f.slot, EP0)[0] & 7,
        2,
        "EP State Halted in the context"
    );
    // A doorbell on a Halted endpoint is ignored.
    f.rig.ring_endpoint(f.slot, EP0);
    assert_eq!(f.rig.xhci.ignored_doorbells(), 1);
}

#[test]
fn a_stalled_request_without_data_stalls_at_the_status_stage() {
    let mut f = addressed(1);
    f.device.respond(ControlResponse::Stall);
    f.rig
        .put_ring(EP0_RING, &[set_configuration(0), status_trb(true, IOC)]);
    f.ring(EP0);
    let events = f.rig.transfer_events();
    assert_eq!(
        (events[0].parameter, events[0].code),
        (EP0_RING + 16, CC_STALL_ERROR)
    );
    assert_eq!(f.state(EP0), EndpointState::Halted);
}

#[test]
fn ep0_recovers_from_a_stall_with_reset_endpoint_and_set_tr_dequeue_pointer() {
    let mut f = addressed(1);
    f.device.respond(ControlResponse::Stall);
    f.rig.put_ring(
        EP0_RING,
        &[
            get_descriptor(18, 0),
            data_trb(BUF, 18, true, IOC),
            status_trb(false, IOC),
        ],
    );
    f.ring(EP0);
    f.rig.events();
    // The driver skips the failed TD and queues the next one behind it.
    f.rig
        .command_ok(endpoint_command(TRB_TYPE_RESET_ENDPOINT, f.slot, EP0));
    assert_eq!(f.state(EP0), EndpointState::Stopped);
    f.rig
        .command_ok(set_dequeue_command(f.slot, EP0, EP0_RING + 0x100));
    f.device.respond(ControlResponse::Data(device_bytes()));
    f.rig.put_ring(
        EP0_RING + 0x100,
        &[
            get_descriptor(18, 0),
            data_trb(BUF, 18, true, IOC),
            status_trb(false, IOC),
        ],
    );
    f.ring(EP0);
    assert_eq!(f.state(EP0), EndpointState::Running);
    let events = f.rig.transfer_events();
    assert_eq!(
        (events[0].code, events[0].parameter),
        (CC_SUCCESS, EP0_RING + 0x110)
    );
}

#[test]
fn set_address_in_a_setup_stage_is_a_trb_error_and_puts_ep0_in_error() {
    let mut f = addressed(1);
    f.rig.put_ring(
        EP0_RING,
        &[setup_trb(0x00, 5, 9, 0, 0, 0, IOC), status_trb(true, IOC)],
    );
    f.ring(EP0);
    let events = f.rig.transfer_events();
    assert_eq!(
        (events[0].parameter, events[0].code),
        (EP0_RING, CC_TRB_ERROR)
    );
    assert_eq!(f.state(EP0), EndpointState::Error);
    assert!(
        f.device.requests().is_empty(),
        "the device never sees SET_ADDRESS"
    );
    assert_eq!(f.rig.out_ep_context(f.slot, EP0)[0] & 7, 4);
}

#[test]
fn ep0_recovers_from_a_trb_error_with_set_tr_dequeue_pointer() {
    let mut f = addressed(1);
    f.rig.put_ring(
        EP0_RING,
        &[setup_trb(0x00, 5, 9, 0, 0, 0, 0), status_trb(true, 0)],
    );
    f.ring(EP0);
    f.rig.events();
    f.rig
        .command_ok(set_dequeue_command(f.slot, EP0, EP0_RING + 0x100));
    assert_eq!(f.state(EP0), EndpointState::Stopped, "Error to Stopped");
    f.device.respond(ControlResponse::Ack);
    f.rig.put_ring(
        EP0_RING + 0x100,
        &[set_configuration(0), status_trb(true, IOC)],
    );
    f.ring(EP0);
    assert_eq!(f.state(EP0), EndpointState::Running);
    assert_eq!(f.rig.transfer_events().len(), 1);
}

/// Queues a damaged control TD and expects TRB Error at TRB \`offender\` of the ring.
fn expect_control_trb_error(trbs: &[[u32; 4]], offender: u64) {
    let mut f = addressed(1);
    f.rig.put_ring(EP0_RING, trbs);
    f.ring(EP0);
    let events = f.rig.transfer_events();
    assert_eq!(events.len(), 1);
    assert_eq!(
        (events[0].parameter, events[0].code),
        (EP0_RING + 16 * offender, CC_TRB_ERROR)
    );
    assert_eq!(f.state(EP0), EndpointState::Error);
    assert!(f.device.requests().is_empty());
}

#[test]
fn a_setup_stage_without_immediate_data_is_a_trb_error() {
    let mut setup = get_descriptor(18, 0);
    setup[3] &= !IDT;
    expect_control_trb_error(
        &[setup, data_trb(BUF, 18, true, 0), status_trb(false, 0)],
        0,
    );
}

#[test]
fn a_setup_stage_with_a_length_other_than_8_is_a_trb_error() {
    let mut setup = get_descriptor(18, 0);
    setup[2] = 9;
    expect_control_trb_error(&[setup, status_trb(false, 0)], 0);
}

#[test]
fn a_chained_setup_stage_is_a_trb_error() {
    expect_control_trb_error(
        &[
            get_descriptor(18, CH),
            data_trb(BUF, 18, true, 0),
            status_trb(false, 0),
        ],
        0,
    );
}

#[test]
fn a_setup_stage_with_an_interrupter_target_is_a_trb_error() {
    let mut setup = get_descriptor(18, 0);
    setup[2] |= 1 << 22;
    expect_control_trb_error(&[setup, status_trb(false, 0)], 0);
}

#[test]
fn a_ring_that_does_not_start_with_a_setup_stage_is_a_trb_error() {
    expect_control_trb_error(&[status_trb(false, 0)], 0);
    expect_control_trb_error(&[normal_trb(BUF, 8, 0)], 0);
}

#[test]
fn a_transfer_no_op_trb_is_a_trb_error() {
    // Type 8 is a v1 deviation (contract section 8); type 7 is an Event Data marker of the TD.
    let trb = |kind: u32| [0, 0, 0, (kind << 10) | 1];
    expect_control_trb_error(&[trb(8)], 0);
    expect_control_trb_error(&[get_descriptor(18, 0), trb(8)], 1);
}

/// The TD shape the Windows driver `usbxhci` posts: the Data Stage chains into an Event Data TRB,
/// which reports its own Transfer Event, and the Status Stage follows (the run that measured it:
/// `docs/KNOWN_ISSUES.md`, ISSUE-808).
#[test]
fn an_event_data_trb_closes_the_data_stage_with_its_own_event() {
    let mut f = addressed(1);
    f.device.respond(ControlResponse::Data(device_bytes()));
    f.rig.put_ring(
        EP0_RING,
        &[
            get_descriptor(18, 0),
            data_trb(BUF, 18, true, CH),
            event_data_trb(MARKER, IOC),
            status_trb(false, CH),
            event_data_trb(MARKER + 8, IOC),
        ],
    );
    f.ring(EP0);
    let events = f.rig.transfer_events();
    assert_eq!(
        events
            .iter()
            .map(|event| event.parameter)
            .collect::<Vec<u64>>(),
        vec![MARKER, MARKER + 8],
        "the value of the marker, not its address: {events:?}"
    );
    // The chained Data Stage asks for no event of its own: the driver learns that the data went
    // out from the marker's event, which carries the bytes the TD moved, and the Status Stage
    // ends the TD.
    assert!(events.iter().all(|event| event.event_data()));
    assert!(events.iter().all(|event| event.code == CC_SUCCESS));
    assert_eq!(
        events
            .iter()
            .map(|event| event.length())
            .collect::<Vec<u32>>(),
        vec![18, 0],
        "the bytes of the Data Stage, then the bytes since the previous marker"
    );
    assert_eq!(
        f.rig.mem_read(BUF, 18),
        device_bytes(),
        "the data is written"
    );
    assert_eq!(f.state(EP0), EndpointState::Running);
    let context = f.rig.out_ep_context(f.slot, EP0);
    assert_eq!(
        context[2],
        (EP0_RING + 80) as u32 | 1,
        "the dequeue pointer is behind the TD, past the TD end marker"
    );
}

/// The LED report the HID driver sends after `configure_endpoint`: a one-byte OUT Data Stage
/// whose data is inside the TRB (IDT), chained into the Status Stage.
#[test]
fn a_chained_data_stage_with_immediate_data_writes_the_bytes_of_the_trb() {
    let mut f = addressed(1);
    f.device.respond(ControlResponse::Ack);
    let data = [0x02, 0, 1, (3 << 10) | CH | IDT | 1];
    f.rig.put_ring(
        EP0_RING,
        &[
            setup_trb(0x21, 9, 0x0200, 0, 1, 2, 0),
            data,
            status_trb(false, IOC),
        ],
    );
    f.ring(EP0);
    let requests = f.device.requests();
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert_eq!(requests[0].0[1], 9, "SET_REPORT");
    assert_eq!(requests[0].1, vec![0x02], "the LED report of the TRB");
    assert_eq!(f.rig.transfer_events().len(), 1, "the Status Stage");
    assert_eq!(f.state(EP0), EndpointState::Running);
}

/// Immediate data is OUT data only: an IN Data Stage with IDT is a TRB Error.
#[test]
fn a_data_stage_with_immediate_data_in_is_a_trb_error() {
    let data = [0, 0, 1, (3 << 10) | IDT | (1 << 16) | 1];
    expect_control_trb_error(&[get_descriptor(1, 0), data, status_trb(false, 0)], 1);
}

/// Immediate data of more than 8 bytes is a TRB Error (xHCI table 6-34).
#[test]
fn a_data_stage_with_immediate_data_of_more_than_8_bytes_is_a_trb_error() {
    let data = [0, 0, 9, (3 << 10) | CH | IDT | 1];
    expect_control_trb_error(
        &[
            setup_trb(0x21, 9, 0x0200, 0, 9, 2, 0),
            data,
            status_trb(false, 0),
        ],
        1,
    );
}

#[test]
fn an_event_data_trb_before_the_setup_stage_is_a_marker_of_the_td() {
    let mut f = addressed(1);
    f.device.respond(ControlResponse::Data(device_bytes()));
    f.rig.put_ring(
        EP0_RING,
        &[
            event_data_trb(MARKER, IOC),
            get_descriptor(18, 0),
            data_trb(BUF, 18, true, IOC),
            status_trb(false, IOC),
        ],
    );
    f.ring(EP0);
    let events = f.rig.transfer_events();
    assert_eq!(
        events
            .iter()
            .map(|event| event.parameter)
            .collect::<Vec<u64>>(),
        vec![MARKER, EP0_RING + 32, EP0_RING + 48],
        "the marker, the data stage and the status: {events:?}"
    );
    assert!(events[0].event_data(), "the marker's event: {events:?}");
    assert_eq!(
        events[0].length(),
        0,
        "nothing has moved before the first stage"
    );
    assert_eq!(f.rig.mem_read(BUF, 18), device_bytes());
}

/// The descriptor read the Windows driver opens a device with: the driver asks for 64 bytes and
/// the device answers the 18 of the device descriptor. Every marker behind the short Data Stage
/// reports the short packet, the first one with the bytes received and the marker of the TD end
/// with the bytes since the previous marker, which is what completes the transfer (PAE = 1).
#[test]
fn an_event_data_trb_behind_a_short_data_stage_reports_the_bytes_it_received() {
    let mut f = addressed(1);
    f.device.respond(ControlResponse::Data(device_bytes()));
    f.rig.put_ring(
        EP0_RING,
        &[
            get_descriptor(64, 0),
            data_trb(BUF, 64, true, CH),
            event_data_trb(MARKER, IOC),
            status_trb(false, CH),
            event_data_trb(MARKER + 8, IOC),
        ],
    );
    f.ring(EP0);
    let events = f.rig.transfer_events();
    assert_eq!(
        events
            .iter()
            .map(|event| event.parameter)
            .collect::<Vec<u64>>(),
        vec![MARKER, MARKER + 8],
        "{events:?}"
    );
    assert!(events.iter().all(|event| event.code == CC_SHORT_PACKET));
    assert_eq!(
        events
            .iter()
            .map(|event| event.length())
            .collect::<Vec<u32>>(),
        vec![18, 0],
        "the bytes the device answered, then the bytes since the previous marker"
    );
    assert!(events.iter().all(|event| event.event_data()));
    assert_eq!(f.rig.mem_read(BUF, 18), device_bytes());
    assert_eq!(f.state(EP0), EndpointState::Running);
    let context = f.rig.out_ep_context(f.slot, EP0);
    assert_eq!(
        context[2],
        (EP0_RING + 80) as u32 | 1,
        "a short packet ends the TD too"
    );
}

#[test]
fn a_status_stage_with_an_interrupter_target_is_a_trb_error() {
    let mut status = status_trb(true, 0);
    status[2] |= 1 << 22;
    expect_control_trb_error(&[set_configuration(0), status], 1);
}

#[test]
fn a_data_stage_chain_of_more_than_64_trbs_is_a_trb_error() {
    let mut trbs = vec![get_descriptor(65, 0), data_trb(BUF, 1, true, CH)];
    for _ in 0..64 {
        trbs.push(normal_trb(BUF, 1, CH));
    }
    trbs.push(status_trb(false, 0));
    expect_control_trb_error(&trbs, 65);
}

#[test]
fn a_data_stage_chain_of_64_trbs_is_accepted() {
    let mut f = addressed(1);
    f.device.respond(ControlResponse::Data(vec![3; 64]));
    let mut trbs = vec![get_descriptor(64, 0), data_trb(BUF, 1, true, CH)];
    for _ in 0..62 {
        trbs.push(normal_trb(BUF + 0x100, 1, CH));
    }
    trbs.push(normal_trb(BUF + 0x100, 1, IOC));
    trbs.push(status_trb(false, IOC));
    f.rig.put_ring(EP0_RING, &trbs);
    f.ring(EP0);
    assert_eq!(f.rig.transfer_events().len(), 2);
}

#[test]
fn a_data_stage_longer_than_65535_bytes_is_a_trb_error() {
    expect_control_trb_error(
        &[
            get_descriptor(100, 0),
            data_trb(BUF, 40_000, true, CH),
            normal_trb(BUF, 30_000, 0),
            status_trb(false, 0),
        ],
        1,
    );
}

#[test]
fn immediate_data_in_an_in_data_stage_is_a_trb_error() {
    expect_control_trb_error(
        &[
            get_descriptor(4, 0),
            data_trb(0, 4, true, IDT),
            status_trb(false, 0),
        ],
        1,
    );
}

#[test]
fn immediate_data_of_more_than_8_bytes_is_a_trb_error() {
    expect_control_trb_error(
        &[
            setup_trb(0x21, 9, 0, 0, 9, 2, 0),
            data_trb(0, 9, false, IDT),
            status_trb(true, 0),
        ],
        1,
    );
}

#[test]
fn a_data_buffer_outside_ram_is_a_data_buffer_error_and_halts_ep0() {
    let mut f = addressed(1);
    f.device.respond(ControlResponse::Data(device_bytes()));
    f.rig.put_ring(
        EP0_RING,
        &[
            get_descriptor(18, 0),
            data_trb(UNMAPPED, 18, true, IOC),
            status_trb(false, IOC),
        ],
    );
    f.ring(EP0);
    let events = f.rig.transfer_events();
    assert_eq!(
        (events[0].parameter, events[0].code),
        (EP0_RING + 16, CC_DATA_BUFFER_ERROR)
    );
    assert_eq!(f.state(EP0), EndpointState::Halted);
}

#[test]
fn an_out_buffer_outside_ram_is_a_data_buffer_error_and_the_device_is_not_asked() {
    let mut f = addressed(1);
    f.rig.put_ring(
        EP0_RING,
        &[
            setup_trb(0x21, 9, 0x0200, 0, 3, 2, 0),
            data_trb(UNMAPPED, 3, false, IOC),
            status_trb(true, IOC),
        ],
    );
    f.ring(EP0);
    let events = f.rig.transfer_events();
    assert_eq!(events[0].code, CC_DATA_BUFFER_ERROR);
    assert_eq!(f.state(EP0), EndpointState::Halted);
    assert!(f.device.requests().is_empty());
}

#[test]
fn a_device_that_lost_its_address_gives_a_usb_transaction_error_and_halts_ep0() {
    let mut f = addressed(1);
    // A port reset puts the device back to address 0; the slot still says Addressed.
    f.rig.set_dword(portsc(1), PORTSC_PR);
    f.rig.advance_ns(XHCI_USB_PORT_RESET_NS);
    f.rig.set_dword(portsc(1), PORTSC_PRC);
    f.rig.service();
    f.rig.events();
    f.device.respond(ControlResponse::Ack);
    f.rig
        .put_ring(EP0_RING, &[set_configuration(0), status_trb(true, IOC)]);
    f.ring(EP0);
    let events = f.rig.transfer_events();
    assert_eq!(
        (events[0].parameter, events[0].code),
        (EP0_RING, CC_USB_TRANSACTION_ERROR)
    );
    assert_eq!(f.state(EP0), EndpointState::Halted);
    assert!(f.device.requests().is_empty());
}

#[test]
fn a_disabled_port_gives_a_usb_transaction_error() {
    let mut f = addressed(1);
    f.rig.set_dword(portsc(1), PORTSC_PED);
    f.rig
        .put_ring(EP0_RING, &[set_configuration(0), status_trb(true, IOC)]);
    f.ring(EP0);
    assert_eq!(f.rig.transfer_events()[0].code, CC_USB_TRANSACTION_ERROR);
}

#[test]
fn a_control_td_waits_for_room_in_the_event_ring() {
    let mut f = addressed(1);
    // 14 No Ops leave two TRBs: a TD with an event needs room for it and the reserved TRB.
    for _ in 0..14 {
        f.rig.push_command(no_op());
    }
    f.rig.ring_command_doorbell();
    f.rig.service();
    f.device.respond(ControlResponse::Ack);
    f.rig
        .put_ring(EP0_RING, &[set_configuration(0), status_trb(true, IOC)]);
    f.rig.ring_endpoint(f.slot, EP0);
    f.rig.service();
    assert!(
        f.device.requests().is_empty(),
        "not executed without room for its events"
    );
    assert!(!f.rig.xhci.service_pending());
    let before = f.rig.peek_events().len();
    assert_eq!(before, 15, "14 completions and the Event Ring Full Error");
    f.rig.acknowledge_events();
    assert!(f.rig.xhci.service_pending());
    f.rig.service();
    assert_eq!(f.device.requests().len(), 1);
    assert_eq!(f.rig.events().last().unwrap().kind, TRB_TYPE_TRANSFER_EVENT);
}

#[test]
fn a_stopped_endpoint_does_not_run_until_its_doorbell() {
    let mut f = addressed(1);
    f.rig
        .push_command(endpoint_command(TRB_TYPE_STOP_ENDPOINT, f.slot, EP0));
    f.rig.ring_command_doorbell();
    f.rig.service();
    f.rig.events();
    f.device.respond(ControlResponse::Ack);
    f.rig
        .put_ring(EP0_RING, &[set_configuration(0), status_trb(true, IOC)]);
    f.rig.service();
    assert!(f.device.requests().is_empty());
    f.ring(EP0);
    assert_eq!(f.rig.transfer_events().len(), 1);
}

// ---------------------------------------------------------------- Interrupt IN

#[test]
fn interrupt_in_delivers_a_keyboard_report() {
    let mut f = configured(1);
    f.rig.put_ring(
        INTERRUPT_RING,
        &[normal_trb(BUF, 8, IOC), normal_trb(BUF + 0x100, 8, IOC)],
    );
    f.ring(EP3);
    assert!(
        f.rig.events().is_empty(),
        "no report: the TRB is not consumed"
    );
    f.device.report(&[0x02, 0, 0x04, 0, 0, 0, 0, 0]);
    f.rig.service();
    let events = f.rig.transfer_events();
    assert_eq!(events.len(), 1);
    assert_eq!(
        (events[0].parameter, events[0].code),
        (INTERRUPT_RING, CC_SUCCESS)
    );
    assert_eq!(events[0].raw[2] & 0xFF_FFFF, 0);
    assert_eq!(
        (events[0].slot_id, (events[0].raw[3] >> 16) & 0x1F),
        (f.slot, EP3)
    );
    assert_eq!(f.rig.mem_read(BUF, 8), vec![0x02, 0, 0x04, 0, 0, 0, 0, 0]);
    assert_eq!(
        f.rig.out_ep_context(f.slot, EP3)[2],
        (INTERRUPT_RING + 16) as u32 | 1
    );
    assert_eq!(f.state(EP3), EndpointState::Running);
}

#[test]
fn interrupt_in_naks_until_a_report_is_ready_without_a_new_doorbell() {
    let mut f = configured(1);
    f.rig.put_ring(INTERRUPT_RING, &[normal_trb(BUF, 8, IOC)]);
    f.ring(EP3);
    assert!(
        !f.rig.xhci.service_pending(),
        "an endpoint that polls an empty device is not work (the NAK ended it)"
    );
    f.rig.service();
    assert!(f.rig.events().is_empty());
    f.device.report(&[1, 2, 3, 4, 5, 6, 7, 8]);
    f.rig.service();
    assert_eq!(f.rig.transfer_events().len(), 1);
    assert!(!f.rig.xhci.service_pending(), "the ring is empty again");
}

#[test]
fn interrupt_in_gives_one_report_per_trb() {
    let mut f = configured(1);
    f.device.report(&[1; 8]);
    f.device.report(&[2; 8]);
    f.rig.put_ring(
        INTERRUPT_RING,
        &[
            normal_trb(BUF, 8, IOC),
            normal_trb(BUF + 0x100, 8, IOC),
            normal_trb(BUF + 0x200, 8, IOC),
        ],
    );
    f.ring(EP3);
    assert_eq!(f.rig.transfer_events().len(), 2);
    assert_eq!(f.rig.mem_read(BUF, 8), vec![1; 8]);
    assert_eq!(f.rig.mem_read(BUF + 0x100, 8), vec![2; 8]);
    assert_eq!(
        f.rig.mem_read(BUF + 0x200, 8),
        vec![0; 8],
        "the third TRB waits"
    );
}

#[test]
fn interrupt_in_short_report_with_isp_is_a_short_packet() {
    let mut f = configured(1);
    f.device.report(&[9; 6]);
    f.rig
        .put_ring(INTERRUPT_RING, &[normal_trb(BUF, 8, IOC | ISP)]);
    f.ring(EP3);
    let events = f.rig.transfer_events();
    assert_eq!(
        (events[0].code, events[0].raw[2] & 0xFF_FFFF),
        (CC_SHORT_PACKET, 2)
    );
}

#[test]
fn interrupt_in_short_report_with_ioc_only_is_also_a_short_packet() {
    let mut f = configured(1);
    f.device.report(&[9; 6]);
    f.rig.put_ring(INTERRUPT_RING, &[normal_trb(BUF, 8, IOC)]);
    f.ring(EP3);
    let events = f.rig.transfer_events();
    assert_eq!(
        (events[0].code, events[0].raw[2] & 0xFF_FFFF),
        (CC_SHORT_PACKET, 2)
    );
}

#[test]
fn interrupt_in_report_of_the_pointer_fits_a_six_byte_trb() {
    let mut f = configured(2);
    f.device.report(&[1, 2, 3, 4, 5, 6]);
    f.rig.put_ring(INTERRUPT_RING, &[normal_trb(BUF, 6, IOC)]);
    f.ring(EP3);
    let events = f.rig.transfer_events();
    assert_eq!(
        (events[0].code, events[0].raw[2] & 0xFF_FFFF),
        (CC_SUCCESS, 0)
    );
}

/// The first Interrupt IN TD of a slot since its last pipe command goes into the log — a report
/// the pipe delivers, with the events it planned; a stopped pipe and a stalled one open new
/// sessions, each recorded with its first delivery (`ready` and `words` travel with the record:
/// the readiness the model published and the shape of the TD). The TD is the shape `usbxhci`
/// queues: a chained Normal TRB and an Event Data TRB.
#[test]
fn the_trace_records_the_first_interrupt_report_since_the_last_pipe_command() {
    let mut f = configured(1);
    f.rig.put_ring(
        INTERRUPT_RING,
        &[
            normal_trb(BUF, 8, CH),
            event_data_trb(MARKER, IOC),
            normal_trb(BUF + 0x100, 8, CH),
            event_data_trb(MARKER + 0x10, IOC),
            normal_trb(BUF + 0x200, 8, CH),
            event_data_trb(MARKER + 0x20, IOC),
            normal_trb(BUF + 0x300, 8, CH),
            event_data_trb(MARKER + 0x30, IOC),
        ],
    );
    f.ring(EP3);
    let reports = |rig: &mut Rig| -> Vec<XhciTraceEvent> {
        rig.xhci
            .trace()
            .into_iter()
            .filter(|event| event.what == "interrupt_report")
            .collect()
    };
    assert!(reports(&mut f.rig).is_empty(), "nothing delivered yet");
    f.device.report(&[1; 8]);
    f.rig.service();
    let records = reports(&mut f.rig);
    assert_eq!(records.len(), 1, "the first delivery is recorded");
    assert_eq!(records[0].slot, f.slot as u8);
    assert_eq!(records[0].port, 1);
    assert_eq!(records[0].code, 1 | CC_SUCCESS << 8, "one event, Success");
    assert_eq!(records[0].at, MARKER, "the parameter of its Event Data TRB");
    assert_eq!(records[0].words, [0, (1 << 10) | CH | 1], "no Status Stage");
    f.device.report(&[2; 8]);
    f.rig.service();
    assert_eq!(
        reports(&mut f.rig).len(),
        1,
        "the same pipe is not recorded again"
    );
    f.rig.events();
    // The driver stops the pipe and resumes it: the next report of the new session is recorded,
    // and the stop is logged with the 1-based Slot ID like every other record.
    f.rig.stop_endpoint(f.slot, EP3);
    let stops: Vec<XhciTraceEvent> = f
        .rig
        .xhci
        .trace()
        .into_iter()
        .filter(|event| event.what == "interrupt_stop")
        .collect();
    assert_eq!(stops.len(), 1);
    assert_eq!(
        stops[0].slot, f.slot as u8,
        "the 1-based Slot ID, not an index"
    );
    f.device.report(&[3; 8]);
    f.ring(EP3);
    f.rig.service();
    let records = reports(&mut f.rig);
    assert_eq!(records.len(), 2, "the resumed session is recorded again");
    assert_eq!(records[1].at, MARKER + 0x20);
    assert_eq!(records[1].ready, f.rig.xhci.hid_endpoints_configured());
    assert_eq!(f.rig.mem_read(BUF + 0x200, 8), vec![3; 8]);
    f.rig.events();
    // A stall opens a session of its own (the driver stops and re-arms first, as it does): its
    // event is a Stall at the TRB, and the log says so.
    f.device.with(|s| s.halted = true);
    f.rig.stop_endpoint(f.slot, EP3);
    f.ring(EP3);
    f.rig.service();
    let records = reports(&mut f.rig);
    assert_eq!(records.len(), 3, "the stalled session is recorded");
    assert_eq!(records[2].code, 1 | CC_STALL_ERROR << 8, "one event, Stall");
    assert_eq!(
        records[2].at,
        INTERRUPT_RING + 0x60,
        "the Normal TRB of the stalled TD"
    );
    assert_eq!(f.state(EP3), EndpointState::Halted);
}

#[test]
fn interrupt_in_report_fills_a_chain_in_order() {
    let mut f = configured(1);
    f.device.report(&[1, 2, 3, 4, 5, 6, 7, 8]);
    f.rig.put_ring(
        INTERRUPT_RING,
        &[normal_trb(BUF, 4, CH), normal_trb(BUF2, 4, IOC)],
    );
    f.ring(EP3);
    let events = f.rig.transfer_events();
    assert_eq!(events.len(), 1);
    assert_eq!(
        (events[0].parameter, events[0].code),
        (INTERRUPT_RING + 16, CC_SUCCESS)
    );
    assert_eq!(f.rig.mem_read(BUF, 4), vec![1, 2, 3, 4]);
    assert_eq!(f.rig.mem_read(BUF2, 4), vec![5, 6, 7, 8]);
}

#[test]
fn interrupt_in_without_ioc_consumes_the_trb_silently() {
    let mut f = configured(1);
    f.device.report(&[7; 8]);
    f.rig.put_ring(INTERRUPT_RING, &[normal_trb(BUF, 8, 0)]);
    f.ring(EP3);
    assert!(f.rig.events().is_empty());
    assert_eq!(f.rig.mem_read(BUF, 8), vec![7; 8]);
    assert_eq!(
        f.rig.out_ep_context(f.slot, EP3)[2],
        (INTERRUPT_RING + 16) as u32 | 1
    );
}

#[test]
fn interrupt_in_block_event_interrupt_writes_the_event_quietly() {
    let mut f = configured(1);
    f.rig.set_dword(IMAN, IP | IE);
    f.device.report(&[7; 8]);
    f.rig
        .put_ring(INTERRUPT_RING, &[normal_trb(BUF, 8, IOC | BEI)]);
    f.ring(EP3);
    assert_eq!(f.rig.iman() & IP, 0);
    assert_eq!(f.rig.transfer_events().len(), 1);
}

#[test]
fn a_td_shorter_than_the_report_is_a_babble_error_and_halts_the_endpoint() {
    let mut f = configured(1);
    f.device.report(&[4; 8]);
    f.rig.put_ring(INTERRUPT_RING, &[normal_trb(BUF, 4, IOC)]);
    f.ring(EP3);
    let events = f.rig.transfer_events();
    assert_eq!(
        (events[0].parameter, events[0].code),
        (INTERRUPT_RING, CC_BABBLE_DETECTED_ERROR)
    );
    assert_eq!(f.state(EP3), EndpointState::Halted);
    // The report stays in the device: after recovery a big enough TRB gets it.
    f.rig
        .command_ok(endpoint_command(TRB_TYPE_RESET_ENDPOINT, f.slot, EP3));
    f.rig
        .command_ok(set_dequeue_command(f.slot, EP3, INTERRUPT_RING + 0x100));
    f.rig
        .put_ring(INTERRUPT_RING + 0x100, &[normal_trb(BUF2, 8, IOC)]);
    f.ring(EP3);
    assert_eq!(f.rig.transfer_events()[0].code, CC_SUCCESS);
    assert_eq!(f.rig.mem_read(BUF2, 8), vec![4; 8]);
}

#[test]
fn a_halted_device_endpoint_gives_a_stall_error_and_keeps_the_trb() {
    let mut f = configured(1);
    f.device.with(|s| s.halted = true);
    f.device.report(&[1; 8]);
    f.rig.put_ring(INTERRUPT_RING, &[normal_trb(BUF, 8, IOC)]);
    f.ring(EP3);
    let events = f.rig.transfer_events();
    assert_eq!(
        (events[0].parameter, events[0].code),
        (INTERRUPT_RING, CC_STALL_ERROR)
    );
    assert_eq!(f.state(EP3), EndpointState::Halted);
    assert_eq!(
        f.rig.mem_read(BUF, 8),
        vec![0; 8],
        "the TRB was not consumed"
    );
    assert_eq!(
        f.rig.out_ep_context(f.slot, EP3)[2],
        INTERRUPT_RING as u32 | 1
    );
}

#[test]
fn interrupt_in_with_a_non_normal_trb_is_a_trb_error() {
    let mut f = configured(1);
    f.rig.put_ring(INTERRUPT_RING, &[status_trb(true, IOC)]);
    f.ring(EP3);
    let events = f.rig.transfer_events();
    assert_eq!(
        (events[0].parameter, events[0].code),
        (INTERRUPT_RING, CC_TRB_ERROR)
    );
    assert_eq!(f.state(EP3), EndpointState::Error);
}

#[test]
fn interrupt_in_with_an_interrupter_target_is_a_trb_error() {
    let mut f = configured(1);
    let mut trb = normal_trb(BUF, 8, IOC);
    trb[2] |= 1 << 22;
    f.rig.put_ring(INTERRUPT_RING, &[trb]);
    f.ring(EP3);
    assert_eq!(f.rig.transfer_events()[0].code, CC_TRB_ERROR);
    assert_eq!(f.state(EP3), EndpointState::Error);
}

#[test]
fn interrupt_in_with_immediate_data_is_a_trb_error() {
    let mut f = configured(1);
    f.rig
        .put_ring(INTERRUPT_RING, &[normal_trb(BUF, 8, IOC | IDT)]);
    f.ring(EP3);
    assert_eq!(f.rig.transfer_events()[0].code, CC_TRB_ERROR);
}

#[test]
fn interrupt_in_chain_of_more_than_64_trbs_is_a_trb_error() {
    let mut f = configured(1);
    let mut trbs: Vec<[u32; 4]> = (0..65).map(|_| normal_trb(BUF, 1, CH)).collect();
    trbs.push(normal_trb(BUF, 1, IOC));
    f.rig.put_ring(INTERRUPT_RING, &trbs);
    f.ring(EP3);
    let events = f.rig.transfer_events();
    assert_eq!(
        (events[0].parameter, events[0].code),
        (INTERRUPT_RING + 64 * 16, CC_TRB_ERROR)
    );
}

#[test]
fn an_interrupt_buffer_outside_ram_is_a_data_buffer_error() {
    let mut f = configured(1);
    f.device.report(&[1; 8]);
    f.rig
        .put_ring(INTERRUPT_RING, &[normal_trb(UNMAPPED, 8, IOC)]);
    f.ring(EP3);
    assert_eq!(f.rig.transfer_events()[0].code, CC_DATA_BUFFER_ERROR);
    assert_eq!(f.state(EP3), EndpointState::Halted);
}

#[test]
fn interrupt_in_after_a_port_reset_is_a_usb_transaction_error() {
    let mut f = configured(1);
    f.rig.set_dword(portsc(1), PORTSC_PR);
    f.rig.advance_ns(XHCI_USB_PORT_RESET_NS);
    f.rig.set_dword(portsc(1), PORTSC_PRC);
    f.rig.service();
    f.rig.events();
    f.device.report(&[1; 8]);
    f.rig.put_ring(INTERRUPT_RING, &[normal_trb(BUF, 8, IOC)]);
    f.ring(EP3);
    assert_eq!(f.rig.transfer_events()[0].code, CC_USB_TRANSACTION_ERROR);
    assert_eq!(f.state(EP3), EndpointState::Halted);
}

#[test]
fn a_stopped_interrupt_endpoint_gets_no_report_until_its_doorbell() {
    let mut f = configured(1);
    f.rig.put_ring(INTERRUPT_RING, &[normal_trb(BUF, 8, IOC)]);
    f.rig
        .push_command(endpoint_command(TRB_TYPE_STOP_ENDPOINT, f.slot, EP3));
    f.rig.ring_command_doorbell();
    f.rig.service();
    let events = f.rig.events();
    assert_eq!(events[0].code, CC_STOPPED, "the queued TRB is still valid");
    f.device.report(&[3; 8]);
    f.rig.service();
    assert!(f.rig.events().is_empty());
    f.ring(EP3);
    assert_eq!(f.rig.transfer_events().len(), 1);
    assert_eq!(f.rig.mem_read(BUF, 8), vec![3; 8]);
}

#[test]
fn interrupt_in_transfers_are_limited_by_the_trb_budget() {
    let mut f = configured(1);
    let trbs: Vec<[u32; 4]> = (0..300).map(|_| normal_trb(BUF, 8, 0)).collect();
    // The interrupt ring region holds 256 TRBs; use a bigger ring through Set TR Dequeue Pointer.
    f.rig.stop_endpoint(f.slot, EP3);
    f.rig.command_ok(set_dequeue_command(f.slot, EP3, BIG_RING));
    f.rig.put_ring(BIG_RING, &trbs);
    for _ in 0..300 {
        f.device.report(&[1; 8]);
    }
    f.ring(EP3);
    assert_eq!(f.device.with(|s| s.reports.len()), 300 - 256);
    assert!(f.rig.xhci.service_pending());
    f.rig.service();
    assert_eq!(f.device.with(|s| s.reports.len()), 0);
}

#[test]
fn hcrst_and_port_resets_reset_the_device() {
    let mut f = addressed(1);
    let after_setup = f.device.with(|s| s.resets);
    f.rig.set_dword(USBCMD, HCRST);
    assert_eq!(f.device.with(|s| s.resets), after_setup + 1);
    assert_eq!(f.device.with(|s| s.address), 0);
}

#[test]
fn a_report_longer_than_announced_is_a_babble_error() {
    let mut f = configured(1);
    f.device.with(|s| s.announce = Some(4));
    f.device.report(&[1; 8]);
    f.rig.put_ring(INTERRUPT_RING, &[normal_trb(BUF, 4, IOC)]);
    f.ring(EP3);
    assert_eq!(f.rig.transfer_events()[0].code, CC_BABBLE_DETECTED_ERROR);
    assert_eq!(f.state(EP3), EndpointState::Halted);
}

/// A Reset Endpoint alone opens a new report session: after it the doorbell re-runs the TD the
/// halt left in the ring, and that delivery is in the log again (no Set TR Dequeue Pointer, the
/// dequeue is where the halt left it).
#[test]
fn a_reset_endpoint_opens_the_interrupt_report_session() {
    let mut f = configured(1);
    f.rig.put_ring(INTERRUPT_RING, &[normal_trb(BUF, 8, IOC)]);
    f.ring(EP3);
    f.device.with(|s| s.halted = true);
    f.device.report(&[1; 8]);
    f.rig.service();
    let reports = |rig: &mut Rig| -> Vec<XhciTraceEvent> {
        rig.xhci
            .trace()
            .into_iter()
            .filter(|event| event.what == "interrupt_report")
            .collect()
    };
    let records = reports(&mut f.rig);
    assert_eq!(records.len(), 1, "the stall of the session is recorded");
    assert_eq!(records[0].code, 1 | CC_STALL_ERROR << 8);
    f.rig.events();
    f.rig
        .command_ok(endpoint_command(TRB_TYPE_RESET_ENDPOINT, f.slot, EP3));
    // The doorbell re-runs the stalled TD: a new session, and the log has it.
    f.ring(EP3);
    f.rig.service();
    let records = reports(&mut f.rig);
    assert_eq!(
        records.len(),
        2,
        "the session after Reset Endpoint is a new one"
    );
    assert_eq!(records[1].at, INTERRUPT_RING, "the stalled TD again");
    assert_eq!(records[1].code, 1 | CC_STALL_ERROR << 8);
}

/// The driver re-enumerates after a HCRST: its Configure Endpoint opens a new report session,
/// and the first delivery of the re-enumerated pipe is in the log again.
#[test]
fn reenumeration_after_hcrst_opens_the_interrupt_report_session() {
    let mut f = configured(1);
    f.rig.put_ring(
        INTERRUPT_RING,
        &[normal_trb(BUF, 8, CH), event_data_trb(MARKER, IOC)],
    );
    f.ring(EP3);
    f.device.report(&[1; 8]);
    f.rig.service();
    let reports = |rig: &mut Rig| -> Vec<XhciTraceEvent> {
        rig.xhci
            .trace()
            .into_iter()
            .filter(|event| event.what == "interrupt_report")
            .collect()
    };
    assert_eq!(reports(&mut f.rig).len(), 1);
    f.rig.events();
    // HCRST itself touches no sessions (no slot, no delivery can follow); the Configure
    // Endpoint of the re-enumeration reopens the session. The log keeps the record of before
    // the reset, so the test pins the same controller through the reset.
    f.rig.set_dword(USBCMD, HCRST);
    f.rig.service();
    // The driver re-enumerates as after any controller reset: rings programmed again, then the
    // port reset, slot addressed, the interrupt endpoint configured, the read TD ringed.
    f.rig.start_with(8);
    let slot = address_a_device(&mut f.rig, 1, EP0_RING);
    let mut f = Fixture {
        rig: f.rig,
        device: f.device,
        slot,
    };
    let mut f = add_interrupt_endpoint(f, 1);
    f.rig.put_ring(
        INTERRUPT_RING,
        &[normal_trb(BUF2, 8, CH), event_data_trb(MARKER + 0x40, IOC)],
    );
    f.ring(EP3);
    f.device.report(&[2; 8]);
    f.rig.service();
    let records = reports(&mut f.rig);
    assert_eq!(records.len(), 2, "the session after HCRST is a new one");
    assert_eq!(records[1].slot, slot as u8);
    assert_eq!(records[1].at, MARKER + 0x40);
}

#[test]
fn storage_hotplug_and_bulk_retry_deliver_chained_data() {
    use crate::UsbBulk;
    #[derive(Default)]
    struct BulkState {
        address: u8,
        ready: bool,
        outs: Vec<Vec<u8>>,
    }
    struct BulkDevice(Arc<Mutex<BulkState>>);
    impl UsbDevice for BulkDevice {
        fn address(&self) -> u8 {
            self.0.lock().unwrap().address
        }
        fn set_address(&mut self, address: u8) {
            self.0.lock().unwrap().address = address;
        }
        fn reset(&mut self) {
            self.0.lock().unwrap().address = 0;
        }
        fn control(&mut self, _: &[u8; 8], _: &[u8]) -> ControlResponse {
            ControlResponse::Ack
        }
        fn interrupt_in(&mut self) -> InterruptStatus {
            InterruptStatus::Nak
        }
        fn take_interrupt_report(&mut self) -> Vec<u8> {
            Vec::new()
        }
        fn bulk_out(&mut self, data: &[u8]) -> UsbBulk {
            let mut state = self.0.lock().unwrap();
            if !state.ready {
                return UsbBulk::Pending;
            }
            state.outs.push(data.to_vec());
            UsbBulk::Complete(Vec::new())
        }
        fn bulk_in(&mut self, _: usize) -> UsbBulk {
            UsbBulk::Complete(vec![9, 8, 7])
        }
    }
    let script = Arc::new(Mutex::new(BulkState::default()));
    let mut rig = rig();
    assert_eq!(rig.dword(4) >> 24, 2);
    rig.xhci.enable_storage_port();
    assert_eq!(rig.dword(4) >> 24, 3);
    assert_eq!(rig.dword(portsc(3)) & 1, 0);
    rig.start();
    rig.xhci
        .connect_storage(Box::new(BulkDevice(script.clone())))
        .unwrap();
    rig.service();
    assert_eq!(rig.events().len(), 1);
    assert_ne!(rig.dword(portsc(3)) & 1, 0);
    rig.set_dword(portsc(3), PORTSC_CSC);
    let slot = address_a_device(&mut rig, 3, EP0_RING);
    write_input(
        &mut rig,
        1 | (1 << 2) | (1 << 5),
        slot_ctx(3, 5),
        [0; 8],
        [0; 8],
    );
    for (dci, context) in [
        (2u64, ep_ctx(2, 512, INTERRUPT_RING, 0)),
        (5, ep_ctx(6, 512, BIG_RING, 0)),
    ] {
        let bytes: Vec<u8> = context.iter().flat_map(|word| word.to_le_bytes()).collect();
        rig.mem_write(INPUT + 32 * (dci + 1), &bytes);
    }
    rig.command_ok(pointer_command(TRB_TYPE_CONFIGURE_ENDPOINT, INPUT, slot, 0));
    rig.mem_write(BUF, &[1, 2]);
    rig.mem_write(BUF2, &[3, 4]);
    rig.put_ring(
        INTERRUPT_RING,
        &[normal_trb(BUF, 2, CH), normal_trb(BUF2, 2, IOC)],
    );
    rig.ring_endpoint(slot, 2);
    rig.service();
    assert!(rig.transfer_events().is_empty());
    // While OUT is pending, IN completes and is stopped and reconfigured. None of these
    // operations may consume the OUT snapshot or its wake-up registration.
    rig.mem_write(BUF, &[0xff, 0xff]);
    rig.put_ring(BIG_RING, &[normal_trb(BUF + 0x100, 8, IOC | ISP)]);
    rig.ring_endpoint(slot, 5);
    rig.service();
    let events = rig.transfer_events();
    assert_eq!(events[0].code, CC_SHORT_PACKET);
    assert_eq!(rig.mem_read(BUF + 0x100, 3), [9, 8, 7]);
    rig.stop_endpoint(slot, 5);
    write_input(&mut rig, 1 | (1 << 5), slot_ctx(3, 5), [0; 8], [0; 8]);
    rig.mem_write(INPUT, &(1u32 << 5).to_le_bytes());
    let context = ep_ctx(6, 512, BIG_RING + 0x100, 0);
    let bytes: Vec<u8> = context.iter().flat_map(|word| word.to_le_bytes()).collect();
    rig.mem_write(INPUT + 32 * 6, &bytes);
    rig.command_ok(pointer_command(TRB_TYPE_CONFIGURE_ENDPOINT, INPUT, slot, 0));
    script.lock().unwrap().ready = true;
    rig.xhci.notify_storage();
    rig.service();
    assert_eq!(script.lock().unwrap().outs, vec![vec![1, 2, 3, 4]]);
    assert_eq!(rig.transfer_events()[0].code, CC_SUCCESS);
    rig.xhci.disconnect_storage();
    rig.service();
    assert_eq!(rig.dword(portsc(3)) & 1, 0);
    assert_eq!(rig.events().len(), 1);
}

#[test]
fn mass_storage_read_write_protect_and_reconnect_via_real_xhci_rings() {
    use crate::{UsbMassStorage, UsbStorageBackend, UsbStorageError, UsbStorageRead};
    struct Memory {
        reply: Option<UsbStorageRead>,
    }
    impl UsbStorageBackend for Memory {
        fn request_read(
            &mut self,
            generation: u64,
            offset: u64,
            len: usize,
        ) -> Result<bool, UsbStorageError> {
            self.reply = Some(UsbStorageRead {
                generation,
                data: Ok((0..len).map(|i| (offset as usize + i) as u8).collect()),
            });
            Ok(true)
        }
        fn poll_read(&mut self) -> Option<UsbStorageRead> {
            self.reply.take()
        }
        fn reset(&mut self, _: u64) {
            self.reply = None;
        }
        fn eject(&mut self) {}
    }
    fn disk() -> Box<dyn UsbDevice> {
        Box::new(UsbMassStorage::new(Box::new(Memory { reply: None }), 4096, 512).unwrap())
    }
    fn cbw(op: u8, len: u32, direction: u8) -> Vec<u8> {
        let mut cbw = vec![0; 31];
        cbw[..4].copy_from_slice(b"USBC");
        cbw[4..8].copy_from_slice(&42u32.to_le_bytes());
        cbw[8..12].copy_from_slice(&len.to_le_bytes());
        cbw[12] = direction;
        cbw[14] = 10;
        cbw[15] = op;
        cbw[23] = 1;
        cbw
    }
    fn out(rig: &mut Rig, slot: u32, at: u64, data: &[u8]) {
        rig.mem_write(BUF, data);
        rig.put_trb(INTERRUPT_RING + at, normal_trb(BUF, data.len() as u32, IOC));
        rig.ring_endpoint(slot, 2);
        rig.service();
        assert_eq!(rig.transfer_events()[0].code, CC_SUCCESS);
    }
    fn input(rig: &mut Rig, slot: u32, at: u64, len: usize) -> Vec<u8> {
        rig.put_trb(BIG_RING + at, normal_trb(BUF2, len as u32, IOC | ISP));
        rig.ring_endpoint(slot, 5);
        rig.service();
        assert_eq!(rig.transfer_events()[0].code, CC_SUCCESS);
        rig.mem_read(BUF2, len)
    }
    let mut rig = rig();
    rig.xhci.enable_storage_port();
    rig.start();
    rig.xhci.connect_storage(disk()).unwrap();
    rig.service();
    rig.events();
    rig.set_dword(portsc(3), PORTSC_CSC);
    let slot = address_a_device(&mut rig, 3, EP0_RING);
    rig.put_ring(EP0_RING, &[set_configuration(0), status_trb(true, IOC)]);
    rig.ring_endpoint(slot, EP0);
    rig.service();
    assert_eq!(rig.transfer_events()[0].code, CC_SUCCESS);
    write_input(
        &mut rig,
        1 | (1 << 2) | (1 << 5),
        slot_ctx(3, 5),
        [0; 8],
        [0; 8],
    );
    for (dci, context) in [
        (2u64, ep_ctx(2, 512, INTERRUPT_RING, 0)),
        (5, ep_ctx(6, 512, BIG_RING, 0)),
    ] {
        let bytes: Vec<u8> = context.iter().flat_map(|word| word.to_le_bytes()).collect();
        rig.mem_write(INPUT + 32 * (dci + 1), &bytes);
    }
    rig.command_ok(pointer_command(TRB_TYPE_CONFIGURE_ENDPOINT, INPUT, slot, 0));
    out(&mut rig, slot, 0, &cbw(0x28, 512, 0x80));
    assert_eq!(
        input(&mut rig, slot, 0, 512),
        (0..512).map(|i| i as u8).collect::<Vec<_>>()
    );
    let csw = input(&mut rig, slot, 16, 13);
    assert_eq!(&csw[..4], b"USBS");
    assert_eq!(csw[12], 0);
    out(&mut rig, slot, 16, &cbw(0x2a, 512, 0));
    out(&mut rig, slot, 32, &[0x55; 512]);
    assert_eq!(input(&mut rig, slot, 32, 13)[12], 1);
    rig.xhci.disconnect_storage();
    rig.service();
    rig.events();
    rig.xhci.connect_storage(disk()).unwrap();
    rig.service();
    rig.events();
    rig.ring_endpoint(slot, 2);
    rig.xhci.notify_storage();
    rig.service();
    assert!(
        rig.transfer_events().is_empty(),
        "old slot cannot reach replacement device"
    );
}
