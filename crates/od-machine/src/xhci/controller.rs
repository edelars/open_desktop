//! Register file, run/stop and reset state machine, doorbells and the servicing
//! loop of the xHCI controller model (S8-42, slice A). Contract:
//! `docs/specs/XHCI_DEVICE.md`.
//!
//! The controller is a `BusDevice` on the BAR0 window of PCI function 00:05.0. A
//! `BusDevice` cannot reach guest RAM, so doorbell and register writes only record
//! state; the machine owner calls [`XhciHandle::service`] between guest quanta,
//! which loads the event ring segment, publishes Port Status Change Events and
//! executes the command ring (`docs/specs/XHCI_DEVICE.md` section 3). Time is the
//! virtual clock handed in at construction: port reset (50 ms) and `MFINDEX`.

use super::commands::{self, CommandEnv};
use super::device::{InputEvent, InputQueueFull, InterruptStatus, NullDevice, UsbDevice};
use super::hid::{HidDevice, HidHandle};
use super::hid_descriptors::HidKind;
use super::ports::Port;
use super::regs::{self, MAX_PORTS, MAX_SLOTS};
use super::ring::{EventRing, MAX_SEGMENT_TRBS, MIN_SEGMENT_TRBS};
use super::slots::{
    DCI_BULK_IN, DCI_BULK_OUT, DCI_EP0, DCI_INTERRUPT_IN, Endpoint, EndpointState, Slot, SlotState,
};
use super::trace::{self, XhciTrace, XhciTraceEvent};
use super::transfers::{
    self, Disposition, Execution, PlannedEvent, Position, Scan, ScanStop, TRANSFER_BUDGET, TdKind,
};
use super::trb::{
    CC_SUCCESS, TRB_BYTES, TRB_TYPE_ADDRESS_DEVICE, TRB_TYPE_CONFIGURE_ENDPOINT, TRB_TYPE_LINK,
    TRB_TYPE_RESET_ENDPOINT, TRB_TYPE_SET_TR_DEQUEUE_POINTER, TRB_TYPE_STOP_ENDPOINT, Trb,
    command_completion_event, event_ring_full_event, port_status_change_event, transfer_event,
};
use super::{XHCI_PCI_BAR_BASE, XHCI_PCI_BAR_BYTES, XHCI_USB_PORT_RESET_NS};
use crate::nvme::{BusDma, DmaError, GuestDma};
use crate::pci_ecam::{
    COMMAND_BUS_MASTER, COMMAND_INTX_DISABLE, COMMAND_MEMORY_ENABLE, PciFunction, Type0Config,
};
use crate::{
    AccessWidth, BusDevice, DeviceAccess, DeviceError, GuestPhysicalRange, IoSpace, MachineBus,
    PhysicalMemory, VirtualClockHandle,
};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// Input events the machine queues for the controller (contract section 16), and the ones one
/// `service` call hands to the devices (contract section 3).
const INPUT_QUEUE_CAPACITY: usize = 256;
const INPUT_EVENTS_PER_SERVICE: usize = 64;

/// At most this many command TRBs (Link TRBs included) are consumed per `service` call.
const COMMAND_BUDGET: u32 = 256;

/// Configuration of the model that is not part of the guest-visible contract.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct XhciConfig {
    /// Duration of a port reset in virtual nanoseconds. The contract value is
    /// [`XHCI_USB_PORT_RESET_NS`]; tests may set 0.
    pub port_reset_ns: u64,
}

impl Default for XhciConfig {
    fn default() -> Self {
        Self {
            port_reset_ns: XHCI_USB_PORT_RESET_NS,
        }
    }
}

/// Registers and counters of the controller at one moment ([`XhciHandle::snapshot`]): USBCMD,
/// USBSTS, CRCR (CRR bit only: the pointer reads 0), DCBAAP, IMAN, ERSTBA, PCI Command, BAR0
/// and the guest RAM accesses made by the controller since creation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct XhciSnapshot {
    pub usbcmd: u32,
    pub usbsts: u32,
    pub crcr: u64,
    pub dcbaap: u64,
    pub iman: u32,
    pub erstba: u64,
    pub pci_command: u16,
    pub bar0: u64,
    pub ram_accesses: u64,
}

/// Why the controller raised Host System Error (USBSTS.HSE), kept for diagnostics.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HseCause {
    /// The ERST entry is not in RAM, or its segment base or size is invalid.
    EventRingSegment,
    /// The event ring segment cannot be written (not RAM).
    EventRingDma,
    /// A command TRB or Link target is not in RAM.
    CommandRingDma,
    /// A transfer ring TRB is not in RAM.
    TransferRingDma,
    /// An Input Context cannot be read, or an Output Device Context (DCBAA entry 0, unaligned
    /// or not in RAM) cannot be read or written.
    ContextDma,
}

/// Work done by one [`XhciHandle::service`] call.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct XhciServiceReport {
    /// Command TRBs executed (Link TRBs are not counted).
    pub commands: u32,
    /// Events written to the event ring, including Event Ring Full Error.
    pub events: u32,
}

/// Everything HCRST resets: Operational, Runtime and port state, slots and rings.
#[derive(Debug)]
struct Hw {
    running: bool,
    hse: bool,
    /// A Host System Error happened since the last HCRST: R/S = 1 is refused even after the
    /// driver cleared USBSTS.HSE.
    fault_latched: bool,
    eint: bool,
    pcd: bool,
    inte: bool,
    hsee: bool,
    dnctrl: u32,
    /// Command ring dequeue pointer and its cycle state (CRCR.RCS); CRR is set by the
    /// first doorbell 0 and cleared by R/S = 0 and HCRST.
    cmd_ptr: u64,
    cmd_cycle: bool,
    crr: bool,
    cmd_doorbell: bool,
    dcbaap: u64,
    max_slots_en: u8,
    iman_ip: bool,
    iman_ie: bool,
    imod: u32,
    erstsz: u16,
    erstba: u64,
    /// ERDP pointer (63:4) and DESI (2:0) as written; EHB is separate.
    erdp: u64,
    ehb: bool,
    ring: Option<EventRing>,
    erst_load_pending: bool,
    slots: [Slot; MAX_SLOTS],
    ports: [Port; MAX_PORTS],
}

impl Hw {
    fn new() -> Self {
        Self {
            running: false,
            hse: false,
            fault_latched: false,
            eint: false,
            pcd: false,
            inte: false,
            hsee: false,
            dnctrl: 0,
            cmd_ptr: 0,
            cmd_cycle: false,
            crr: false,
            cmd_doorbell: false,
            dcbaap: 0,
            max_slots_en: 0,
            iman_ip: false,
            iman_ie: false,
            imod: regs::IMOD_RESET,
            erstsz: 0,
            erstba: 0,
            erdp: 0,
            ehb: false,
            ring: None,
            erst_load_pending: false,
            slots: [Slot::disabled(); MAX_SLOTS],
            ports: [Port::new(), Port::new(), Port::storage(false)],
        }
    }
}

/// The facts the vCPU quanta and the interrupt chain read without the controller's lock. Every
/// write happens under that lock, after the state change it reports, so a reader that sees a flag
/// down has missed nothing that was not also reported to the thread that made the change.
#[derive(Debug)]
pub(crate) struct Signals {
    /// `service` has something to do (a register write, input, or work it left behind): the one
    /// atomic load of the hot path of every quantum.
    work: AtomicBool,
    /// The INTx level may have changed since the interrupt line last took it.
    level: AtomicBool,
    /// The earliest virtual time at which a port reset completes; `u64::MAX` when none runs.
    port_deadline: AtomicU64,
    /// A HID device is configured by the guest and its Interrupt IN endpoint runs (the driver
    /// is ready for input); updated under the controller lock.
    hid_ready: AtomicBool,
    /// The wake-up of a loop that waits out an idle guest in real time
    /// ([`crate::IdlePacing::Realtime`]); set by the board when that mode is chosen.
    host_wake: std::sync::OnceLock<Arc<crate::HostWake>>,
}

impl Signals {
    /// Host input was queued: end the real-time wait of an idle guest at once.
    fn notify_host(&self) {
        if let Some(wake) = self.host_wake.get() {
            wake.notify();
        }
    }

    fn new() -> Self {
        Self {
            work: AtomicBool::new(false),
            level: AtomicBool::new(false),
            port_deadline: AtomicU64::new(u64::MAX),
            hid_ready: AtomicBool::new(false),
            host_wake: std::sync::OnceLock::new(),
        }
    }
}

#[derive(Debug)]
pub(crate) struct XhciState {
    config: XhciConfig,
    storage_enabled: bool,
    storage_connected: bool,
    bulk_out_held: [Option<Vec<u8>>; MAX_SLOTS],
    clock: VirtualClockHandle,
    pci: Type0Config,
    hw: Hw,
    ignored_doorbells: u64,
    ram_accesses: u64,
    /// Times IP went up (a new interrupt for the driver), since creation: an upper bound of the
    /// handler entries the controller can cause.
    ip_episodes: u64,
    /// Events written since creation (not reset by HCRST); `service` reports the difference.
    events_written: u64,
    hse_cause: Option<HseCause>,
    devices: Devices,
    /// Input events of the host waiting for `service` (bounded, contract section 16).
    input: VecDeque<InputEvent>,
    /// Last Interrupt IN endpoint state told to each device.
    endpoint_active: [bool; MAX_PORTS],
    /// A guest register write or a queued input event since the last `service`. Shared with the
    /// handle so that the run loop reads it at every instruction boundary without the state lock.
    host_dirty: Arc<AtomicBool>,
    signals: Arc<Signals>,
    /// Observed changes for the report of the runner (bounded, diagnostics only; HCRST keeps it).
    trace: XhciTrace,
    /// The TRBs on both sides of the first ring the run could not execute are in the trace
    /// (diagnostics only): a driver that retries would push the first failure out of the log.
    /// HCRST keeps it, so the earliest evidence of the run stays in the report.
    ring_window_reported: bool,
    /// The Input Context of the first Address Device of the run is in the trace (diagnostics
    /// only, once per run): it says what the driver wrote around the dequeue the model read.
    input_context_reported: bool,

    /// The first Interrupt IN ring scan of a slot went into [`INTERRUPT_RING`].
    interrupt_ring_reported: [bool; MAX_SLOTS],

    /// The first Interrupt IN TD a slot executed since its last pipe command went into
    /// [`INTERRUPT_REPORT`] (diagnostics only): an executed TD is otherwise silent in the log,
    /// and whether a pipe delivered reports at all decides between "the driver waited for
    /// nothing" and "the event did not satisfy it".
    interrupt_report_reported: [bool; MAX_SLOTS],
}

/// The devices behind the root ports (they outlive HCRST; HCRST resets them).
struct Devices([Box<dyn UsbDevice>; MAX_PORTS]);

impl std::fmt::Debug for Devices {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Devices")
    }
}

/// Counts the guest RAM accesses made on behalf of the controller.
struct CountingDma<'a> {
    inner: &'a mut dyn GuestDma,
    accesses: u64,
}

impl GuestDma for CountingDma<'_> {
    fn read(&mut self, address: u64, buffer: &mut [u8]) -> Result<(), DmaError> {
        self.accesses += 1;
        self.inner.read(address, buffer)
    }

    fn write(&mut self, address: u64, data: &[u8]) -> Result<(), DmaError> {
        self.accesses += 1;
        self.inner.write(address, data)
    }
}

impl XhciState {
    fn new(
        config: XhciConfig,
        clock: VirtualClockHandle,
        host_dirty: Arc<AtomicBool>,
        signals: Arc<Signals>,
    ) -> Self {
        Self {
            config,
            storage_enabled: false,
            storage_connected: false,
            bulk_out_held: std::array::from_fn(|_| None),
            clock,
            pci: Self::initial_pci(),
            hw: Hw::new(),
            ignored_doorbells: 0,
            ram_accesses: 0,
            ip_episodes: 0,
            events_written: 0,
            hse_cause: None,
            devices: Devices(std::array::from_fn(|_| {
                Box::new(NullDevice::default()) as Box<dyn UsbDevice>
            })),
            input: VecDeque::new(),
            endpoint_active: [false; MAX_PORTS],
            host_dirty,
            signals,
            trace: XhciTrace::default(),
            ring_window_reported: false,
            input_context_reported: false,
            interrupt_ring_reported: [false; MAX_SLOTS],
            interrupt_report_reported: [false; MAX_SLOTS],
        }
    }

    /// A guest register write, a PCI configuration write or queued host input: `service` is due
    /// and the INTx level may have moved. Called under the lock after the change.
    fn kick(&self) {
        self.host_dirty.store(true, Ordering::Relaxed);
        self.kick_quiet();
    }

    /// [`Self::kick`] without the guest-write wake-up flag (`wakeup_pending`): board setup and PCI
    /// configuration changes.
    fn kick_quiet(&self) {
        self.signals.work.store(true, Ordering::Release);
        self.signals.level.store(true, Ordering::Release);
    }

    /// Whether `service` would do anything now (without polling the ports): what the work flag
    /// is set to after a call. An Interrupt IN endpoint polling an empty device is not work.
    fn service_wanted(&self) -> bool {
        self.input_deliverable() || self.dma_enabled() && self.work_pending()
    }

    /// The earliest completion of a running port reset, published for the hot path.
    fn publish_port_deadline(&self) {
        let deadline = self
            .hw
            .ports
            .iter()
            .filter_map(Port::reset_deadline)
            .min()
            .unwrap_or(u64::MAX);
        self.signals
            .port_deadline
            .store(deadline, Ordering::Release);
    }

    /// The PCI configuration at board creation: reserved project identity (as the NVMe endpoint;
    /// drivers bind by class 0x0C0330), BAR0 programmed at [`XHCI_PCI_BAR_BASE`], INTA.
    fn initial_pci() -> Type0Config {
        let mut pci = Type0Config::new(
            0xD1A6,
            0x0010,
            0x01,
            0x0C_03_30,
            Some(XHCI_PCI_BAR_BYTES as u32),
        )
        .expect("xHCI has a valid constant class and BAR size");
        pci.configure_64_bit_memory_bar0(XHCI_PCI_BAR_BASE);
        pci.configure_inta();
        pci
    }

    /// Board reset (contract section 12.2): HCRST, the devices reset, the input queue empty, and
    /// the PCI configuration back to the values at board creation. Diagnostics stay.
    fn platform_reset(&mut self) {
        self.record_controller_reset();
        self.hw = Hw::new();
        self.hw.ports[2] = Port::storage(self.storage_connected);
        self.bulk_out_held.fill_with(|| None);
        self.devices
            .0
            .iter_mut()
            .for_each(|device| device.host_controller_reset());
        self.input.clear();
        self.sync_endpoint_activity(); // also publishes hid_endpoints_configured
        self.pci = Self::initial_pci();
        self.host_dirty.store(false, Ordering::Relaxed);
        self.signals.work.store(false, Ordering::Release);
        self.signals.level.store(true, Ordering::Release);
        self.publish_port_deadline();
    }

    /// The guest reset the controller (HCRST, or the board did): the slots and the devices are
    /// back in their power-on state, so nothing reports input any more.
    fn record_controller_reset(&mut self) {
        let ns = self.now_ns();
        self.trace.record(XhciTraceEvent {
            ns,
            what: trace::CONTROLLER_RESET,
            slot: 0,
            port: 0,
            code: 0,
            ready: false,
            at: 0,
            words: [0; 2],
        });
    }

    fn now_ns(&self) -> u64 {
        self.clock.snapshot().now_ns()
    }

    /// The `code` of an executed-TD trace record: the number of the planned Transfer Events and
    /// the completion code of each, eight bits apiece (0 — the event is not planned).
    fn planned_events_code(events: &[PlannedEvent]) -> u32 {
        events.len() as u32
            | events.first().map_or(0, |event| event.code) << 8
            | events.get(1).map_or(0, |event| event.code) << 16
    }

    fn memory_decode_enabled(&self) -> bool {
        self.pci.command() & COMMAND_MEMORY_ENABLE != 0
            && self.pci.memory_bar0_address() == XHCI_PCI_BAR_BASE
    }

    fn dma_enabled(&self) -> bool {
        self.pci.command() & COMMAND_BUS_MASTER != 0
    }

    /// Completes port resets whose virtual time has come.
    fn poll_ports(&mut self) {
        // Nothing runs: no clock read (the clock is behind its own lock).
        if self.signals.port_deadline.load(Ordering::Acquire) == u64::MAX {
            return;
        }
        let now = self.now_ns();
        for index in 0..MAX_PORTS {
            let Some(newly_changed) = self.hw.ports[index].poll(now) else {
                continue;
            };
            // The bus reset returns the device to the Default state.
            self.devices.0[index].reset();
            self.hw.pcd |= newly_changed;
            let portsc = self.hw.ports[index].portsc();
            self.trace.record(XhciTraceEvent {
                ns: now,
                what: trace::PORT_RESET,
                slot: 0,
                port: (index + 1) as u16,
                code: portsc,
                ready: false,
                at: 0,
                words: [0; 2],
            });
            // A completed reset owes a Port Status Change Event.
            self.signals.work.store(true, Ordering::Release);
        }
        self.publish_hid_ready();
        self.publish_port_deadline();
    }

    /// INTx level of Interrupter 0 (contract section 5): IP with IE and INTE, or a Host
    /// System Error with HSEE, unless Command.INTx Disable is set.
    fn interrupt_level(&self) -> bool {
        let hw = &self.hw;
        let line = (hw.iman_ip && hw.iman_ie && hw.inte) || (hw.hse && hw.hsee && hw.iman_ie);
        line && self.pci.command() & COMMAND_INTX_DISABLE == 0
    }

    /// Host System Error: the controller stops and waits for HCRST.
    fn fault(&mut self, cause: HseCause) {
        let hw = &mut self.hw;
        hw.hse = true;
        hw.fault_latched = true;
        hw.running = false;
        hw.crr = false;
        hw.cmd_doorbell = false;
        self.hse_cause = Some(cause);
    }

    /// An event was written: IP, EHB and EINT go up unless an earlier event is still
    /// unacknowledged or the event blocks its interrupt (BEI).
    fn note_event_written(&mut self, raise_interrupt: bool) {
        self.events_written += 1;
        if raise_interrupt && !self.hw.ehb {
            self.ip_episodes += 1;
            let hw = &mut self.hw;
            hw.iman_ip = true;
            hw.ehb = true;
            hw.eint = true;
        }
    }

    fn usbsts(&self) -> u32 {
        let hw = &self.hw;
        (if hw.running { 0 } else { regs::USBSTS_HCH })
            | if hw.hse { regs::USBSTS_HSE } else { 0 }
            | if hw.eint { regs::USBSTS_EINT } else { 0 }
            | if hw.pcd { regs::USBSTS_PCD } else { 0 }
    }

    /// A 4-byte aligned register or register half.
    fn read_dword(&self, offset: u64) -> u32 {
        let hw = &self.hw;
        match offset {
            0x00 => regs::CAPLENGTH | (regs::HCIVERSION << 16),
            0x04 => {
                if self.storage_enabled {
                    regs::HCSPARAMS1 + (1 << 24)
                } else {
                    regs::HCSPARAMS1
                }
            }
            0x08 | 0x0C | 0x1C => 0,
            0x10 => regs::HCCPARAMS1,
            0x14 => regs::DBOFF,
            0x18 => regs::RTSOFF,
            regs::USBCMD => {
                (if hw.running { regs::USBCMD_RS } else { 0 })
                    | if hw.inte { regs::USBCMD_INTE } else { 0 }
                    | if hw.hsee { regs::USBCMD_HSEE } else { 0 }
            }
            regs::USBSTS => self.usbsts(),
            regs::PAGESIZE => 1,
            regs::DNCTRL => hw.dnctrl,
            regs::CRCR => {
                if hw.crr {
                    regs::CRCR_CRR
                } else {
                    0
                }
            }
            regs::DCBAAP => hw.dcbaap as u32,
            0x54 => (hw.dcbaap >> 32) as u32,
            regs::CONFIG => u32::from(hw.max_slots_en),
            regs::PORT_BASE..=0x44F => {
                let port = ((offset - regs::PORT_BASE) / regs::PORT_STRIDE) as usize;
                if (offset - regs::PORT_BASE) % regs::PORT_STRIDE == 0 {
                    if port < 2 || self.storage_enabled {
                        hw.ports[port].portsc()
                    } else {
                        0
                    }
                } else {
                    0
                }
            }
            regs::MFINDEX => regs::mfindex(self.now_ns()),
            regs::IMAN => {
                (if hw.iman_ip { regs::IMAN_IP } else { 0 })
                    | if hw.iman_ie { regs::IMAN_IE } else { 0 }
            }
            regs::IMOD => hw.imod,
            regs::ERSTSZ => u32::from(hw.erstsz),
            regs::ERSTBA => hw.erstba as u32,
            0x1034 => (hw.erstba >> 32) as u32,
            regs::ERDP => (hw.erdp as u32) | if hw.ehb { regs::ERDP_EHB } else { 0 },
            0x103C => (hw.erdp >> 32) as u32,
            regs::XECP..=0x3FFF => {
                if offset == regs::XECP + 8 && self.storage_enabled {
                    0x0000_0301
                } else {
                    regs::extended_capability(offset)
                }
            }
            // Doorbells read 0; every other offset inside BAR0 is undefined and reads 0.
            _ => 0,
        }
    }

    fn check_access(offset: u64, width: AccessWidth, write: bool) -> Result<(), DeviceError> {
        let narrow_read = !write
            && matches!(width, AccessWidth::Byte | AccessWidth::Word)
            && offset < regs::CAPABILITY_END;
        match width {
            AccessWidth::Byte | AccessWidth::Word if !narrow_read => {
                return Err(DeviceError::UnsupportedWidth);
            }
            AccessWidth::Qword if !regs::is_qword_register(offset & !7) => {
                return Err(DeviceError::UnsupportedWidth);
            }
            _ => {}
        }
        if !offset.is_multiple_of(u64::from(width.bytes())) {
            return Err(DeviceError::Misaligned);
        }
        Ok(())
    }

    fn read_register(&self, offset: u64, width: AccessWidth) -> Result<u64, DeviceError> {
        Self::check_access(offset, width, false)?;
        Ok(match width {
            AccessWidth::Qword => {
                u64::from(self.read_dword(offset)) | (u64::from(self.read_dword(offset + 4)) << 32)
            }
            AccessWidth::Dword => u64::from(self.read_dword(offset)),
            narrow => {
                let shift = (offset % 4) * 8;
                let mask = (1u64 << (narrow.bytes() * 8)) - 1;
                (u64::from(self.read_dword(offset & !3)) >> shift) & mask
            }
        })
    }

    fn write_register(
        &mut self,
        offset: u64,
        width: AccessWidth,
        value: u64,
    ) -> Result<(), DeviceError> {
        Self::check_access(offset, width, true)?;
        if width == AccessWidth::Qword {
            self.write_dword(offset, value as u32, false);
            self.write_dword(offset + 4, (value >> 32) as u32, false);
            self.apply_erdp(offset, value as u32 & regs::ERDP_EHB != 0);
        } else {
            self.write_dword(offset, value as u32, true);
        }
        Ok(())
    }

    /// A 4-byte aligned register write. `apply_erdp_now` is false for the halves of a
    /// qword write, which moves the event ring dequeue pointer once afterwards.
    fn write_dword(&mut self, offset: u64, value: u32, apply_erdp_now: bool) {
        let now = self.now_ns();
        let stopped = !self.hw.running;
        match offset {
            regs::USBCMD => self.write_usbcmd(value),
            regs::USBSTS => {
                let hw = &mut self.hw;
                if value & regs::USBSTS_HSE != 0 {
                    hw.hse = false;
                }
                if value & regs::USBSTS_EINT != 0 {
                    hw.eint = false;
                }
                if value & regs::USBSTS_PCD != 0 {
                    hw.pcd = false;
                }
            }
            regs::DNCTRL => self.hw.dnctrl = value & 0xFFFF,
            regs::CRCR if !self.hw.crr => {
                let hw = &mut self.hw;
                hw.cmd_cycle = value & regs::CRCR_RCS != 0;
                hw.cmd_ptr = (hw.cmd_ptr & !0xFFFF_FFFF) | u64::from(value & 0xFFFF_FFC0);
            }
            0x3C if !self.hw.crr => {
                let hw = &mut self.hw;
                hw.cmd_ptr = (hw.cmd_ptr & 0xFFFF_FFFF) | (u64::from(value) << 32);
            }
            regs::DCBAAP if stopped => {
                let hw = &mut self.hw;
                hw.dcbaap = (hw.dcbaap & !0xFFFF_FFFF) | u64::from(value & 0xFFFF_FFC0);
            }
            0x54 if stopped => {
                let hw = &mut self.hw;
                hw.dcbaap = (hw.dcbaap & 0xFFFF_FFFF) | (u64::from(value) << 32);
            }
            regs::CONFIG if stopped => self.hw.max_slots_en = value as u8,
            regs::PORT_BASE..=0x44F => {
                if (offset - regs::PORT_BASE) % regs::PORT_STRIDE == 0 {
                    let port = ((offset - regs::PORT_BASE) / regs::PORT_STRIDE) as usize;
                    if port == 2 && !self.storage_enabled {
                        return;
                    }
                    if port == 2 && value & (1 << 4) != 0 {
                        self.bulk_out_held.fill_with(|| None);
                        for slot in &mut self.hw.slots {
                            if slot.port == 3 {
                                slot.bulk_waiting = 0;
                                slot.pending &= !((1 << DCI_BULK_OUT) | (1 << DCI_BULK_IN));
                            }
                        }
                    }
                    let reset_ns = self.config.port_reset_ns;
                    if let Some(newly_changed) = self.hw.ports[port].write(value, now, reset_ns) {
                        self.devices.0[port].reset();
                        self.hw.pcd |= newly_changed;
                    }
                }
            }
            regs::DOORBELLS..=0x823 => {
                self.write_doorbell(((offset - regs::DOORBELLS) / 4) as usize, value)
            }
            regs::IMAN => {
                let hw = &mut self.hw;
                if value & regs::IMAN_IP != 0 {
                    hw.iman_ip = false;
                }
                hw.iman_ie = value & regs::IMAN_IE != 0;
            }
            regs::IMOD => self.hw.imod = value,
            regs::ERSTSZ if stopped && value & 0xFFFF <= 1 => {
                self.hw.erstsz = (value & 0xFFFF) as u16
            }
            regs::ERSTBA if stopped => {
                let hw = &mut self.hw;
                hw.erstba = (hw.erstba & !0xFFFF_FFFF) | u64::from(value & 0xFFFF_FFC0);
            }
            0x1034 if stopped => {
                let hw = &mut self.hw;
                hw.erstba = (hw.erstba & 0xFFFF_FFFF) | (u64::from(value) << 32);
                hw.erst_load_pending = true;
            }
            regs::ERDP => {
                let hw = &mut self.hw;
                hw.erdp = (hw.erdp & !0xFFFF_FFFF) | u64::from(value & 0xFFFF_FFF7);
                if value & regs::ERDP_EHB != 0 {
                    hw.ehb = false;
                }
                if apply_erdp_now {
                    self.apply_erdp(offset, value & regs::ERDP_EHB != 0);
                }
            }
            0x103C => {
                let hw = &mut self.hw;
                hw.erdp = (hw.erdp & 0xFFFF_FFFF) | (u64::from(value) << 32);
                if apply_erdp_now {
                    self.apply_erdp(offset, false);
                }
            }
            // Read-only registers, reserved bits and undefined offsets ignore writes; so do
            // writes the Run/Stop state refuses (CRCR while CRR = 1, DCBAAP, CONFIG, ERSTSZ and
            // ERSTBA while R/S = 1).
            _ => {}
        }
    }

    /// Moves the event ring dequeue pointer to the ERDP the driver wrote; `acknowledged` is
    /// EHB = 1 in the write.
    fn apply_erdp(&mut self, offset: u64, acknowledged: bool) {
        if offset & !7 != regs::ERDP {
            return;
        }
        let pointer = self.hw.erdp & !0xF;
        let Some(ring) = self.hw.ring.as_mut() else {
            return;
        };
        ring.set_dequeue_pointer(pointer, acknowledged);
        // Events written while EHB = 1 raised no interrupt: when the driver clears EHB and
        // events are still in the ring, IP, EHB and EINT go up again (xHCI 4.17.2).
        if acknowledged && ring.unconsumed() > 0 {
            self.ip_episodes += 1;
            let hw = &mut self.hw;
            hw.iman_ip = true;
            hw.ehb = true;
            hw.eint = true;
        }
    }

    fn write_usbcmd(&mut self, value: u32) {
        if value & regs::USBCMD_HCRST != 0 {
            // HCRST resets the whole controller state; the rest of the write is moot. The PCI
            // configuration, the configuration of the model and the diagnostics stay.
            self.record_controller_reset();
            self.hw = Hw::new();
            self.hw.ports[2] = Port::storage(self.storage_connected);
            self.bulk_out_held.fill_with(|| None);
            self.devices
                .0
                .iter_mut()
                .for_each(|device| device.host_controller_reset());
            self.input.clear();
            self.publish_hid_ready();
            return;
        }
        let hw = &mut self.hw;
        hw.inte = value & regs::USBCMD_INTE != 0;
        hw.hsee = value & regs::USBCMD_HSEE != 0;
        let run = value & regs::USBCMD_RS != 0;
        if run && !hw.running {
            // R/S = 1 is ignored after a Host System Error until HCRST.
            hw.running = !hw.hse && !hw.fault_latched;
        } else if !run && hw.running {
            hw.running = false;
            hw.crr = false;
            hw.cmd_doorbell = false;
        }
    }

    /// Doorbell `index` (0 is the command ring, 1..=8 are slots). A doorbell the controller
    /// cannot act on is ignored and counted.
    fn write_doorbell(&mut self, index: usize, value: u32) {
        let target = value & 0xFF;
        let accepted = if !self.hw.running {
            false
        } else if index == 0 {
            let command = target == 0;
            self.hw.crr |= command;
            self.hw.cmd_doorbell |= command;
            command
        } else {
            Self::slot_doorbell(&mut self.hw.slots[index - 1], value)
        };
        if !accepted {
            self.ignored_doorbells += 1;
        }
        let ns = self.now_ns();
        let ready = self.signals.hid_ready.load(Ordering::Acquire);
        self.trace.record(XhciTraceEvent {
            ns,
            what: if accepted {
                trace::DOORBELL
            } else {
                trace::DOORBELL_IGNORED
            },
            slot: index as u8,
            port: 0,
            code: target,
            ready,
            at: 0,
            words: [0; 2],
        });
    }

    /// A doorbell of a slot (contract 9.1 and 9.3): the slot must be Default, Addressed or
    /// Configured, the DCI 1 or 3 (DCI 3 only in a Configured slot), the stream id 0. A Stopped endpoint
    /// becomes Running; Disabled, Halted and Error endpoints ignore the doorbell. Returns
    /// `false` when the doorbell is ignored. An accepted doorbell leaves transfer work pending
    /// for `service`.
    fn slot_doorbell(slot: &mut Slot, value: u32) -> bool {
        let dci = value & 0xFF;
        let stream_id = value >> 16;
        let slot_state = slot.state;
        let usable = match dci {
            // EP0 of a Default slot carries the descriptor requests sent to address 0.
            1 => slot_state.is_addressable(),
            2 | 3 | 5 => slot_state == SlotState::Configured,
            _ => false,
        };
        if !usable || slot.port == 0 || stream_id != 0 {
            return false;
        }
        slot.bulk_waiting &= !(1 << dci);
        match slot.endpoint_mut(dci) {
            Some(endpoint) if endpoint.state == EndpointState::Stopped => {
                endpoint.state = EndpointState::Running;
                // The Output Endpoint Context says Stopped until `service` writes Running.
                slot.unmirrored |= 1 << dci;
                slot.pending |= 1 << dci;
                true
            }
            Some(endpoint) if endpoint.state == EndpointState::Running => {
                slot.pending |= 1 << dci;
                true
            }
            _ => false,
        }
    }

    /// Loads the single ERST entry written to ERSTBA and initializes the event ring.
    /// Writes EP State and the dequeue pointer of endpoints that a doorbell or a transfer changed
    /// into their Output Endpoint Contexts.
    fn mirror_endpoint_states(&mut self, dma: &mut dyn GuestDma) {
        for index in 0..MAX_SLOTS {
            let slot = self.hw.slots[index];
            if slot.unmirrored == 0 {
                continue;
            }
            self.hw.slots[index].unmirrored = 0;
            let result = commands::output_context_of(self.hw.dcbaap, dma, index as u32 + 1)
                .and_then(|output| {
                    (0..32u32)
                        .filter(|dci| slot.unmirrored & (1 << dci) != 0)
                        .try_for_each(|dci| {
                            let endpoint = slot
                                .endpoint(dci)
                                .copied()
                                .unwrap_or_else(Endpoint::disabled);
                            commands::mirror_endpoint(dma, output, dci, &endpoint)
                        })
                });
            if result.is_err() {
                self.fault(HseCause::ContextDma);
                return;
            }
        }
    }

    fn load_event_ring(&mut self, dma: &mut dyn GuestDma) {
        if !self.hw.erst_load_pending || self.hw.erstsz != 1 {
            return;
        }
        self.hw.erst_load_pending = false;
        let mut entry = [0u8; 16];
        if dma.read(self.hw.erstba, &mut entry).is_err() {
            self.fault(HseCause::EventRingSegment);
            return;
        }
        let base = u64::from_le_bytes(entry[0..8].try_into().expect("8 bytes"));
        let size = u32::from(u16::from_le_bytes([entry[8], entry[9]]));
        let size_valid = (MIN_SEGMENT_TRBS..=MAX_SEGMENT_TRBS).contains(&size);
        let mut probe = [0u8; 16];
        let in_ram = size_valid
            && base.is_multiple_of(64)
            && dma.read(base, &mut probe).is_ok()
            && dma
                .read(base + u64::from(size - 1) * TRB_BYTES, &mut probe)
                .is_ok();
        if !in_ram {
            self.fault(HseCause::EventRingSegment);
            return;
        }
        self.hw.ring = Some(EventRing::new(base, size));
    }

    /// Makes room for `count` more events and the TRB kept for the Event Ring Full Error. When
    /// there is not enough room the ring gets the Event Ring Full Error once and processing is
    /// blocked until the driver moves ERDP.
    fn reserve_events(&mut self, dma: &mut dyn GuestDma, count: u32) -> bool {
        let Some(ring) = self.hw.ring.as_mut() else {
            return false;
        };
        if ring.full_reported() || ring.free() == 0 {
            return false;
        }
        // A TD with more events than the ring can hold waits for an empty ring and loses the
        // rest (a driver gives the event ring room for its rings).
        let count = count.min(ring.size() - 1);
        if ring.free() > count {
            return true;
        }
        // The last TRBs are reserved for the Event Ring Full Error.
        match ring.write(dma, event_ring_full_event()) {
            Ok(()) => {
                ring.mark_full_reported();
                self.note_event_written(true);
            }
            Err(DmaError) => self.fault(HseCause::EventRingDma),
        }
        false
    }

    /// Writes an event into room made by [`Self::reserve_events`].
    fn post_event(&mut self, dma: &mut dyn GuestDma, event: Trb) {
        self.post_event_with(dma, event, true);
    }

    /// Like [`Self::post_event`]; `raise_interrupt` is false for a TRB with BEI = 1.
    fn post_event_with(&mut self, dma: &mut dyn GuestDma, event: Trb, raise_interrupt: bool) {
        let Some(ring) = self.hw.ring.as_mut() else {
            return;
        };
        if ring.free() == 0 {
            return;
        }
        match ring.write(dma, event) {
            Ok(()) => self.note_event_written(raise_interrupt),
            Err(DmaError) => self.fault(HseCause::EventRingDma),
        }
    }

    fn publish_port_events(&mut self, dma: &mut dyn GuestDma) {
        for index in 0..MAX_PORTS {
            if !self.hw.ports[index].event_due() {
                continue;
            }
            if !self.reserve_events(dma, 1) {
                return;
            }
            self.post_event(dma, port_status_change_event(index as u32 + 1));
            if self.hw.hse {
                return;
            }
            self.hw.ports[index].mark_event_reported();
        }
    }

    /// Executes the command ring from the dequeue pointer until the first TRB whose cycle bit
    /// differs from the ring cycle state (empty ring), the event ring has no room, or the
    /// budget of one call is spent.
    fn run_commands(&mut self, dma: &mut dyn GuestDma, report: &mut XhciServiceReport) {
        if !self.hw.cmd_doorbell {
            return;
        }
        for _ in 0..COMMAND_BUDGET {
            let address = self.hw.cmd_ptr;
            let mut raw = [0u8; 16];
            if dma.read(address, &mut raw).is_err() {
                self.fault(HseCause::CommandRingDma);
                return;
            }
            let trb = Trb::from_bytes(&raw);
            if trb.cycle() != self.hw.cmd_cycle {
                self.hw.cmd_doorbell = false;
                return;
            }
            if trb.trb_type() == TRB_TYPE_LINK {
                // A Link TRB moves the ring without an event.
                // The target is the start of a command ring segment: 64-byte aligned.
                let target = trb.parameter() & !0xF;
                if !target.is_multiple_of(64) {
                    self.fault(HseCause::CommandRingDma);
                    return;
                }
                let hw = &mut self.hw;
                hw.cmd_cycle ^= trb.toggle_cycle();
                hw.cmd_ptr = target;
                continue;
            }
            // Stop Endpoint writes a Transfer Event before the Command Completion Event.
            let events = if trb.trb_type() == TRB_TYPE_STOP_ENDPOINT {
                2
            } else {
                1
            };
            if !self.reserve_events(dma, events) {
                return;
            }
            let hw = &mut self.hw;
            let mut env = CommandEnv {
                slots: &mut hw.slots,
                ports: &mut hw.ports,
                devices: &mut self.devices.0,
                max_slots_enabled: hw.max_slots_en,
                port_count: if self.storage_enabled { MAX_PORTS } else { 2 },
                dcbaap: hw.dcbaap,
                dma: &mut *dma,
            };
            let Ok(result) = commands::execute(&mut env, &trb) else {
                self.fault(HseCause::ContextDma);
                return;
            };
            if result.code == CC_SUCCESS
                && trb.slot_id() > 0
                && (trb.slot_id() as usize) <= MAX_SLOTS
            {
                let index = trb.slot_id() as usize - 1;
                let affected = match trb.trb_type() {
                    TRB_TYPE_CONFIGURE_ENDPOINT => result.changed_endpoints,
                    TRB_TYPE_STOP_ENDPOINT
                    | TRB_TYPE_RESET_ENDPOINT
                    | TRB_TYPE_SET_TR_DEQUEUE_POINTER => 1u32 << ((trb.0[3] >> 16) & 0x1f),
                    super::trb::TRB_TYPE_RESET_DEVICE | super::trb::TRB_TYPE_DISABLE_SLOT => {
                        u32::MAX
                    }
                    _ => 0,
                };
                self.hw.slots[index].bulk_waiting &= !affected;
                if affected & (1 << DCI_BULK_OUT) != 0 {
                    self.bulk_out_held[index] = None;
                }
            }
            let ns = self.now_ns();
            self.trace.record(XhciTraceEvent {
                ns,
                what: trace::command_name(trb.trb_type()),
                slot: result.slot_id as u8,
                port: 0,
                code: result.code,
                ready: self.signals.hid_ready.load(Ordering::Acquire),
                at: address,
                words: [trb.0[2], trb.0[3]],
            });
            if trb.trb_type() == TRB_TYPE_STOP_ENDPOINT
                && (trb.0[3] >> 16) & 0x1F == DCI_INTERRUPT_IN
            {
                self.record_interrupt_stop(dma, result.slot_id);
            }
            if trb.trb_type() == TRB_TYPE_ADDRESS_DEVICE {
                let slot = trb.slot_id();
                self.record_input_context(dma, trb.parameter() & !0xF, slot, trace::INPUT_CONTEXT);
            } else if trb.trb_type() == TRB_TYPE_CONFIGURE_ENDPOINT {
                let slot = trb.slot_id();
                self.record_input_context(
                    dma,
                    trb.parameter() & !0xF,
                    slot,
                    trace::CONFIGURE_CONTEXT,
                );
            }
            // A command that (re)arms the interrupt pipe opens a new report session: the first
            // delivery after it goes into the log again ([`trace::INTERRUPT_REPORT`]). A Reset
            // Endpoint opens one too: it leaves the dequeue where the halt stopped it, and the
            // doorbell after it runs the same TD to a different event. HCRST and the board reset
            // need no clearing here: they leave no slot, so a delivery can only follow a
            // Configure Endpoint of this list.
            if result.code == CC_SUCCESS
                && matches!(
                    trb.trb_type(),
                    TRB_TYPE_CONFIGURE_ENDPOINT
                        | TRB_TYPE_RESET_ENDPOINT
                        | TRB_TYPE_STOP_ENDPOINT
                        | TRB_TYPE_SET_TR_DEQUEUE_POINTER
                )
            {
                // Slot ID 0 is not a slot: it must not fold into slot 1.
                if let Some(slot_id) = result.slot_id.checked_sub(1)
                    && (slot_id as usize) < MAX_SLOTS
                {
                    self.interrupt_report_reported[slot_id as usize] = false;
                }
            }
            self.hw.cmd_ptr = address.wrapping_add(TRB_BYTES);
            if let Some(event) = result.transfer_event {
                self.post_event(dma, event);
            }
            self.post_event(
                dma,
                command_completion_event(address, result.code, result.slot_id),
            );
            if self.hw.hse {
                return;
            }
            report.commands += 1;
        }
    }

    /// Tells each device whether its Interrupt IN endpoint is Running (a Configured slot on its
    /// port), then hands over up to [`INPUT_EVENTS_PER_SERVICE`] queued input events.
    fn dispatch_input(&mut self) {
        self.sync_endpoint_activity();
        let mut delivered = 0;
        let mut index = 0;
        // Events a device cannot take yet stay queued (in order per device); the others go on.
        while delivered < INPUT_EVENTS_PER_SERVICE && index < self.input.len() {
            let event = self.input[index];
            if !self
                .devices
                .0
                .iter()
                .all(|device| device.input_ready(&event))
            {
                index += 1;
                continue;
            }
            self.input.remove(index);
            for device in &mut self.devices.0 {
                device.input(&event);
            }
            delivered += 1;
        }
        self.arm_ready_endpoints(false);
    }

    /// Some queued input event can be handed over now.
    fn input_deliverable(&self) -> bool {
        self.input.iter().any(|event| {
            self.devices
                .0
                .iter()
                .all(|device| device.input_ready(event))
        })
    }

    /// Tells each device whether its Interrupt IN endpoint is in use: a Configured slot on its
    /// port with the endpoint Running, Halted (a report waits for the recovery) or Stopped (the
    /// driver paused the pipe to cancel a read it had given up on, and will ring the doorbell
    /// again or tear the slot down — the reports queued meanwhile are kept).
    fn sync_endpoint_activity(&mut self) {
        for port in 0..MAX_PORTS {
            let active = self.hw.slots.iter().any(|slot| {
                usize::from(slot.port) == port + 1
                    && slot.state == SlotState::Configured
                    && matches!(
                        slot.interrupt_in.state,
                        EndpointState::Running | EndpointState::Halted | EndpointState::Stopped
                    )
            });
            if active != self.endpoint_active[port] {
                self.endpoint_active[port] = active;
                self.devices.0[port].set_interrupt_endpoint_active(active);
            }
        }
        self.publish_hid_ready();
    }

    /// Publishes [`XhciHandle::hid_endpoints_configured`]: after everything that can change it
    /// (endpoint sync, port reset, HCRST, board reset).
    fn publish_hid_ready(&mut self) {
        let reporting = self
            .devices
            .0
            .iter()
            .position(|device| device.reporting())
            .map_or(0, |port| port as u16 + 1);
        let ready = reporting != 0;
        if ready != self.signals.hid_ready.load(Ordering::Acquire) {
            let ns = self.now_ns();
            self.trace.record(XhciTraceEvent {
                ns,
                what: trace::HID_READY,
                slot: 0,
                port: reporting,
                code: 0,
                ready,
                at: 0,
                words: [0; 2],
            });
        }
        self.signals.hid_ready.store(ready, Ordering::Release);
    }

    /// Marks the Interrupt IN endpoint of every Configured slot as work when its device has a
    /// report (or a stall) to hand over: the other half of the NAK rule of [`Self::run_endpoint`].
    /// A device makes reports from the input events `dispatch_input` hands it (the transfers of
    /// the same call follow, and an endpoint whose ring is empty drops the mark there, so a report
    /// waiting for a TD is not work between two calls), and a stall from a control request
    /// `service_rings` executes: only the stall is marked at the end of `service_rings`
    /// (`stalls_only`), because nothing follows it in that call.
    fn arm_ready_endpoints(&mut self, stalls_only: bool) {
        for index in 0..MAX_SLOTS {
            let slot = &self.hw.slots[index];
            if slot.state != SlotState::Configured
                || slot.interrupt_in.state != EndpointState::Running
                || !(1..=MAX_PORTS).contains(&usize::from(slot.port))
            {
                continue;
            }
            let port = usize::from(slot.port) - 1;
            let status = self.devices.0[port].interrupt_in();
            let ready = match status {
                InterruptStatus::Nak => false,
                InterruptStatus::Stall => true,
                // A report is made by `dispatch_input`, which the transfers of the same call
                // follow: marking it after them would leave work for a ring with no TD.
                _ => !stalls_only,
            };
            if ready {
                self.hw.slots[index].pending |= 1 << DCI_INTERRUPT_IN;
            }
        }
    }

    fn work_pending(&self) -> bool {
        let hw = &self.hw;
        if hw.hse {
            return false;
        }
        if hw.erst_load_pending && hw.erstsz == 1 {
            return true;
        }
        let room = hw.ring.as_ref().is_some_and(EventRing::has_room);
        hw.running
            && (hw.slots.iter().any(|slot| slot.unmirrored != 0)
                || room
                    && (hw.cmd_doorbell
                        || hw.ports.iter().any(Port::event_due)
                        || hw.slots.iter().any(|slot| slot.pending != 0)))
    }

    fn service(&mut self, dma: &mut dyn GuestDma) -> XhciServiceReport {
        let mut report = XhciServiceReport::default();
        let events_before = self.events_written;
        self.service_rings(dma, &mut report);
        report.events = (self.events_written - events_before) as u32;
        report
    }

    fn service_rings(&mut self, dma: &mut dyn GuestDma, report: &mut XhciServiceReport) {
        if self.hw.hse {
            return;
        }
        self.load_event_ring(dma);
        if self.hw.hse || !self.hw.running {
            return;
        }
        self.mirror_endpoint_states(dma);
        if self.hw.hse {
            return;
        }
        self.publish_port_events(dma);
        if !self.hw.hse {
            self.run_commands(dma, report);
        }
        if !self.hw.hse {
            self.run_transfers(dma);
        }
        if !self.hw.hse {
            self.mirror_endpoint_states(dma);
        }
        // An endpoint a command stopped must not keep reports until the next call.
        self.sync_endpoint_activity();
        // A control request of this call may have made the device report (a stall after
        // SET_FEATURE(ENDPOINT_HALT)): the endpoint is work again for the next call.
        self.arm_ready_endpoints(true);
    }

    /// Executes the transfer rings of every endpoint with pending work.
    fn run_transfers(&mut self, dma: &mut dyn GuestDma) {
        for index in 0..MAX_SLOTS {
            for dci in [DCI_EP0, DCI_INTERRUPT_IN, DCI_BULK_OUT, DCI_BULK_IN] {
                if self.hw.slots[index].pending & (1 << dci) != 0 {
                    self.run_endpoint(dma, index, dci);
                    if self.hw.hse {
                        return;
                    }
                }
            }
        }
    }

    /// Executes TDs of one endpoint until its ring is empty or incomplete, the device NAKs, the
    /// endpoint stops running, the event ring has no room, or the budget is spent.
    fn run_endpoint(&mut self, dma: &mut dyn GuestDma, index: usize, dci: u32) {
        let bit = 1 << dci;
        let slot_id = index as u32 + 1;
        let mut budget = TRANSFER_BUDGET;
        loop {
            let slot = self.hw.slots[index];
            let endpoint = slot
                .endpoint(dci)
                .copied()
                .unwrap_or_else(Endpoint::disabled);
            let slot_usable = if dci == DCI_EP0 {
                slot.state.is_addressable()
            } else {
                slot.state == SlotState::Configured
            };
            if !slot_usable || endpoint.state != EndpointState::Running {
                self.hw.slots[index].pending &= !bit;
                return;
            }
            let first_td = budget == TRANSFER_BUDGET;
            let scan = if dci == DCI_EP0 {
                transfers::scan_control(dma, &endpoint, &mut budget)
            } else if dci == DCI_INTERRUPT_IN {
                transfers::scan_interrupt(dma, &endpoint, &mut budget)
            } else {
                transfers::scan_bulk(dma, &endpoint, &mut budget)
            };
            let execution = match scan {
                Err(ScanStop::Dma) => {
                    self.fault(HseCause::TransferRingDma);
                    return;
                }
                // The rest of the ring waits for the next `service` call, unless a whole call
                // could not get through one TD: such a ring (Link TRBs in a loop) is a TRB Error.
                Err(ScanStop::Budget) if !first_td => return,
                Err(ScanStop::Budget) => {
                    if !self.reserve_events(dma, 1) {
                        return;
                    }
                    Execution::trb_error_at(Position {
                        pointer: endpoint.dequeue,
                        dcs: endpoint.dcs,
                    })
                }
                Ok(Scan::Empty) => {
                    self.record_ring(index, dci, trace::RING_EMPTY, endpoint.dequeue, [0; 2]);
                    if dci == DCI_INTERRUPT_IN {
                        self.record_interrupt_ring(dma, &endpoint, index + 1);
                    }
                    self.hw.slots[index].pending &= !bit;
                    return;
                }
                Ok(Scan::Incomplete) => {
                    self.record_ring(index, dci, trace::TD_INCOMPLETE, endpoint.dequeue, [0; 2]);
                    self.hw.slots[index].pending &= !bit;
                    return;
                }
                Ok(Scan::Invalid(located)) => {
                    let words = [located.trb.0[2], located.trb.0[3]];
                    self.record_ring(index, dci, trace::TRB_INVALID, located.address, words);
                    self.record_ring_sides(dma, index, dci, located.address);
                    if !self.reserve_events(dma, 1) {
                        return;
                    }
                    Execution::trb_error(&located)
                }
                Ok(Scan::Td(td)) => {
                    let port = usize::from(slot.port) - 1;
                    // The device must be where the slot's context says: address 0 in a Default
                    // slot, the Slot ID once addressed (a port reset puts it back to 0).
                    let expected = if slot.state == SlotState::Default {
                        0
                    } else {
                        slot_id as u8
                    };
                    let usable = self.hw.ports[port].is_enabled()
                        && self.devices.0[port].address() == expected;
                    // An Interrupt IN poll that gets a NAK writes no event and needs no room. The
                    // endpoint stops being work until the device has a report
                    // ([`Self::arm_ready_endpoints`]): a driver that always keeps a TD on the
                    // endpoint must not make every quantum of every vCPU service the controller.
                    if dci == DCI_INTERRUPT_IN
                        && td.kind() == TdKind::InterruptIn
                        && usable
                        && self.devices.0[port].interrupt_in() == InterruptStatus::Nak
                    {
                        self.hw.slots[index].pending &= !bit;
                        return;
                    }
                    if !self.reserve_events(dma, td.event_bound()) {
                        return;
                    }
                    let control = (td.kind() == TdKind::Control).then(|| {
                        (
                            transfers::control_name(&td),
                            self.now_ns(),
                            self.signals.hid_ready.load(Ordering::Acquire),
                        )
                    });
                    let device = &mut *self.devices.0[port];
                    let execution = match td.kind() {
                        TdKind::Control => transfers::execute_control(dma, &td, device, usable),
                        TdKind::InterruptIn if dci == DCI_INTERRUPT_IN => {
                            transfers::execute_interrupt(dma, &td, device, usable)
                        }
                        TdKind::InterruptIn => transfers::execute_bulk(
                            dma,
                            &td,
                            device,
                            usable,
                            dci == DCI_BULK_IN,
                            &mut self.bulk_out_held[index],
                        ),
                    };
                    // A control request says what the driver asked next (and whether it stalled):
                    // without it a device that stops being ready has no visible cause.
                    if let Some((what, ns, ready)) = control {
                        let code = execution.events.first().map_or(0, |event| event.code);
                        self.trace.record(XhciTraceEvent {
                            ns,
                            what,
                            slot: slot_id as u8,
                            port: (port + 1) as u16,
                            code,
                            ready,
                            at: execution.events.first().map_or(0, |event| event.address),
                            words: [0; 2],
                        });
                        // The shape of the TD and the events it planned: a driver that waits for
                        // an event no TRB asks for waits five seconds and resets the port.
                        self.trace.record(XhciTraceEvent {
                            ns: self.now_ns(),
                            what: trace::CONTROL_TRANSFER,
                            slot: slot_id as u8,
                            port: (port + 1) as u16,
                            // The events it planned: how many and the completion code of each,
                            // eight bits apiece.
                            code: Self::planned_events_code(&execution.events),
                            ready,
                            at: 0,
                            words: td.shape(),
                        });
                    }
                    // The first executed Interrupt IN TD of a slot since its last pipe command
                    // (Configure Endpoint, Reset Endpoint, Stop Endpoint, Set TR Dequeue
                    // Pointer): an executed TD is otherwise silent in the log, and whether a
                    // pipe delivered a report at all — and with which events — decides between
                    // "the driver waited for nothing" and "the event did not satisfy it".
                    if td.kind() == TdKind::InterruptIn && !self.interrupt_report_reported[index] {
                        self.interrupt_report_reported[index] = true;
                        self.trace.record(XhciTraceEvent {
                            ns: self.now_ns(),
                            what: trace::INTERRUPT_REPORT,
                            slot: slot_id as u8,
                            port: (port + 1) as u16,
                            code: Self::planned_events_code(&execution.events),
                            ready: self.signals.hid_ready.load(Ordering::Acquire),
                            at: execution.events.first().map_or(0, |event| event.address),
                            words: td.shape(),
                        });
                    }
                    execution
                }
            };
            if !self.finish_transfer(dma, index, dci, &execution) {
                return;
            }
        }
    }

    /// Records the Input Context of the first Address Device of the run, twelve 16-byte records
    /// from the pointer: the slot and endpoint contexts a driver filled are what the model read
    /// its ring from, and a report that shows only the ring cannot tell a wrong ring from a wrong
    /// pointer into it. `what` tells the command (`usbxhci` configures its Interrupt IN endpoint
    /// separately, and that Context is the one its ring came from).
    fn record_input_context(
        &mut self,
        dma: &mut dyn GuestDma,
        input: u64,
        slot: u32,
        what: &'static str,
    ) {
        // Every Configure Endpoint gets its Context recorded: the first of a slot may be a
        // "no change" command with an all-zero Context, and the ring the model keeps is the one
        // of the last one that added the endpoint.
        if what != trace::CONFIGURE_CONTEXT
            && std::mem::replace(&mut self.input_context_reported, true)
        {
            return;
        }
        // The Input Context: Input Control (0), Slot (32), Endpoint Contexts from 64 on, one per
        // DCI: the Interrupt IN endpoint of DCI 3 is at 128, so eight records never show it.
        let mut raw = [0u8; 16 * 12];
        if dma.read(input, &mut raw).is_err() {
            return;
        }
        let ns = self.now_ns();
        let ready = self.signals.hid_ready.load(Ordering::Acquire);
        for (chunk, record) in raw.chunks_exact(16).enumerate() {
            let trb = Trb::from_bytes(record.try_into().expect("16 bytes"));
            self.trace.record(XhciTraceEvent {
                ns,
                what,
                slot: slot as u8,
                port: 0,
                code: 0,
                ready,
                at: input + (chunk * 16) as u64,
                words: [trb.0[2], trb.0[3]],
            });
        }
    }

    /// Records the TRB an Interrupt IN Stop Endpoint stopped at, next to the second Transfer
    /// Event the command posts: a TD the driver cancelled is in the ring the model never read.
    fn record_interrupt_stop(&mut self, dma: &mut dyn GuestDma, slot_id: u32) {
        // Slot ID 0 is not a slot: it must not fold into slot 1. The record keeps the 1-based
        // Slot ID, like every other record.
        let Some(index) = slot_id
            .checked_sub(1)
            .filter(|index| (*index as usize) < MAX_SLOTS)
        else {
            return;
        };
        let Some(endpoint) = self.hw.slots[index as usize].endpoint(DCI_INTERRUPT_IN) else {
            return;
        };
        let mut raw = [0u8; 16];
        let trb = match dma.read(endpoint.dequeue, &mut raw) {
            Ok(()) => Trb::from_bytes(&raw),
            Err(_) => Trb([0; 4]),
        };
        self.trace.record(XhciTraceEvent {
            ns: self.now_ns(),
            what: trace::INTERRUPT_STOP,
            slot: (index + 1) as u8,
            port: 0,
            code: u32::from(endpoint.dcs),
            ready: self.signals.hid_ready.load(Ordering::Acquire),
            at: endpoint.dequeue,
            words: [trb.0[2], trb.0[3]],
        });
    }

    /// Records the first Interrupt IN ring scan of the run: the TRB at the endpoint's dequeue
    /// pointer and its cycle bit next to the DCS the model expects there. A driver that has not
    /// queued its TD yet leaves zeros; a TD at another pointer or with the other cycle bit looks
    /// the same in the report without this.
    fn record_interrupt_ring(&mut self, dma: &mut dyn GuestDma, endpoint: &Endpoint, slot: usize) {
        let once = &mut self.interrupt_ring_reported[slot - 1];
        if std::mem::replace(once, true) {
            return;
        }
        let mut raw = [0u8; 16];
        let trb = match dma.read(endpoint.dequeue, &mut raw) {
            Ok(()) => Trb::from_bytes(&raw),
            Err(_) => Trb([0; 4]),
        };
        self.trace.record(XhciTraceEvent {
            ns: self.now_ns(),
            what: trace::INTERRUPT_RING,
            slot: slot as u8,
            port: 0,
            code: u32::from(endpoint.dcs) | (u32::from(trb.cycle()) << 1),
            ready: self.signals.hid_ready.load(Ordering::Acquire),
            at: endpoint.dequeue,
            words: [trb.0[2], trb.0[3]],
        });
    }

    /// Records the TRBs on both sides of a dequeue pointer: a record of the TRB at the pointer
    /// alone does not say whether the driver queued its TD there or at a neighbouring TRB. Only the
    /// first rejected TRB of the run gets the window: a driver that leaves its ring empty (the
    /// firmware after every TD) would otherwise spend the bound of the log on empty rings.
    fn record_ring_sides(&mut self, dma: &mut dyn GuestDma, index: usize, dci: u32, at: u64) {
        if std::mem::replace(&mut self.ring_window_reported, true) {
            return;
        }
        let step = TRB_BYTES as i64;
        let sides = [
            (-3 * step, trace::TRB_BEFORE_THREE),
            (-2 * step, trace::TRB_BEFORE_TWO),
            (-step, trace::TRB_BEFORE),
            (step, trace::TRB_AFTER),
            (2 * step, trace::TRB_AFTER_TWO),
            (3 * step, trace::TRB_AFTER_THREE),
        ];
        for (offset, what) in sides {
            let address = at.wrapping_add_signed(offset);
            let mut raw = [0u8; 16];
            let words = match dma.read(address, &mut raw) {
                Ok(()) => {
                    let trb = Trb::from_bytes(&raw);
                    [trb.0[2], trb.0[3]]
                }
                Err(_) => [0; 2],
            };
            self.record_ring(index, dci, what, address, words);
        }
    }

    /// Records what the transfer ring of an endpoint showed to `service` when it ran no TD: a
    /// driver whose TD the model rejects, or whose ring it does not see, is otherwise silent.
    fn record_ring(
        &mut self,
        index: usize,
        dci: u32,
        what: &'static str,
        at: u64,
        words: [u32; 2],
    ) {
        self.trace.record(XhciTraceEvent {
            ns: self.now_ns(),
            what,
            slot: (index + 1) as u8,
            port: 0,
            code: dci,
            ready: self.signals.hid_ready.load(Ordering::Acquire),
            at,
            words,
        });
    }

    /// Posts the events of an executed TD and moves the endpoint. Returns `true` when the next TD
    /// may run.
    fn finish_transfer(
        &mut self,
        dma: &mut dyn GuestDma,
        index: usize,
        dci: u32,
        execution: &Execution,
    ) -> bool {
        let slot_id = index as u32 + 1;
        for PlannedEvent {
            address,
            code,
            remaining,
            block_interrupt,
            event_data,
        } in &execution.events
        {
            let event = transfer_event(*address, *code, *remaining, slot_id, dci, *event_data);
            self.post_event_with(dma, event, !block_interrupt);
            if self.hw.hse {
                return false;
            }
        }
        let slot = &mut self.hw.slots[index];
        let Some(endpoint) = slot.endpoint_mut(dci) else {
            return false;
        };
        match execution.disposition {
            Disposition::Retry => {
                if dci == DCI_BULK_IN || dci == DCI_BULK_OUT {
                    slot.pending &= !(1 << dci);
                    slot.bulk_waiting |= 1 << dci;
                }
                return false;
            }
            Disposition::Done(position) => {
                endpoint.dequeue = position.pointer;
                endpoint.dcs = position.dcs;
            }
            Disposition::Halt(position) | Disposition::Fail(position) => {
                endpoint.state = if matches!(execution.disposition, Disposition::Fail(_)) {
                    EndpointState::Error
                } else {
                    EndpointState::Halted
                };
                endpoint.dequeue = position.pointer;
                endpoint.dcs = position.dcs;
            }
        }
        let still_running = endpoint.state == EndpointState::Running;
        slot.unmirrored |= 1 << dci;
        if !still_running {
            slot.pending &= !(1 << dci);
        }
        still_running
    }
}

#[cfg(test)]
impl XhciHandle {
    /// Test hook: the endpoint state of a slot (slot ids and DCI 1 or 3).
    pub(super) fn endpoint_state(&self, slot_id: usize, dci: u32) -> EndpointState {
        lock(&self.state).hw.slots[slot_id - 1].endpoint_state(dci)
    }

    /// Test hook: puts an endpoint into a state transfers will reach in the transfer slice
    /// (Halted, Error).
    pub(super) fn force_endpoint_state(&self, slot_id: usize, dci: u32, state: EndpointState) {
        let mut guard = lock(&self.state);
        let endpoint = guard.hw.slots[slot_id - 1]
            .endpoint_mut(dci)
            .expect("endpoint exists");
        endpoint.state = state;
    }

    /// Test hook: the USB address the device behind a root port was given.
    pub(super) fn device_address(&self, port: usize) -> u8 {
        lock(&self.state).devices.0[port - 1].address()
    }
}

fn lock(state: &Mutex<XhciState>) -> std::sync::MutexGuard<'_, XhciState> {
    state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The xHCI controller as an MMIO `BusDevice` on BAR0.
pub struct XhciDevice {
    state: Arc<Mutex<XhciState>>,
}

/// Host-side handle aliasing the controller state; drives servicing and reports diagnostics.
#[derive(Clone, Debug)]
pub struct XhciHandle {
    state: Arc<Mutex<XhciState>>,
    dirty: Arc<AtomicBool>,
    signals: Arc<Signals>,
    clock: VirtualClockHandle,
}

/// The ECAM/conf1 frontend of PCI function 00:05.0. Command, BAR0 and the INTx level share
/// the controller's mutex with MMIO and DMA.
pub struct XhciPciFunction(XhciHandle);

impl PciFunction for XhciPciFunction {
    fn config_read(&mut self, register: u16, width: AccessWidth) -> u32 {
        let mut state = lock(&self.0.state);
        let asserted = state.interrupt_level();
        state.pci.observe_interrupt(asserted);
        state.pci.config_read(register, width)
    }

    fn config_write(&mut self, register: u16, width: AccessWidth, value: u32) {
        // Command.IO (bit 0, the byte at 0x04) is not implemented: the function has no I/O BAR.
        let value = if register == 0x04 { value & !1 } else { value };
        let mut state = lock(&self.0.state);
        state.pci.config_write(register, width, value);
        // Bus Master Enable lets `service` start; INTx Disable moves the level.
        state.kick_quiet();
    }
}

impl XhciDevice {
    /// Creates the controller (stopped, ports attached and not reset) with its handle and
    /// the PCI function. `clock` is the board's virtual clock.
    pub fn new_pci(
        config: XhciConfig,
        clock: VirtualClockHandle,
    ) -> (Self, XhciHandle, XhciPciFunction) {
        let dirty = Arc::new(AtomicBool::new(false));
        let signals = Arc::new(Signals::new());
        let state = Arc::new(Mutex::new(XhciState::new(
            config,
            clock.clone(),
            Arc::clone(&dirty),
            Arc::clone(&signals),
        )));
        let handle = XhciHandle {
            state: Arc::clone(&state),
            dirty,
            signals,
            clock,
        };
        (Self { state }, handle.clone(), XhciPciFunction(handle))
    }
}

/// Host-side handles of the two HID devices.
#[derive(Clone, Debug)]
pub struct HidDevices {
    pub keyboard: HidHandle,
    pub pointer: HidHandle,
}

/// A port number outside `1..=2`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InvalidPort(pub usize);

impl XhciHandle {
    /// Attaches the model of a device to root port `port` (1 or 2), replacing the previous one.
    /// The device is reset: board setup time, not for a running guest.
    pub fn attach_device(
        &self,
        port: usize,
        mut device: Box<dyn UsbDevice>,
    ) -> Result<(), InvalidPort> {
        if !(1..=2).contains(&port) {
            return Err(InvalidPort(port));
        }
        device.reset();
        let mut state = lock(&self.state);
        state.devices.0[port - 1] = device;
        state.endpoint_active[port - 1] = false;
        state.kick_quiet();
        drop(state);
        self.signals.notify_host();
        Ok(())
    }

    /// Advertise the optional empty USB 2 root port before the guest starts.
    pub fn enable_storage_port(&self) {
        let mut state = lock(&self.state);
        if !state.hw.running {
            state.storage_enabled = true;
        }
    }

    pub fn connect_storage(&self, mut device: Box<dyn UsbDevice>) -> Result<(), InvalidPort> {
        let mut state = lock(&self.state);
        if !state.storage_enabled || state.storage_connected {
            return Err(InvalidPort(3));
        }
        device.reset();
        state.devices.0[2] = device;
        state.storage_connected = true;
        if state.hw.ports[2].set_connected(true) {
            state.hw.pcd = true;
        }
        state.kick();
        drop(state);
        self.signals.notify_host();
        Ok(())
    }

    pub fn disconnect_storage(&self) {
        let mut state = lock(&self.state);
        if !state.storage_connected {
            return;
        }
        state.bulk_out_held.fill_with(|| None);
        state.devices.0[2].reset();
        state.devices.0[2] = Box::new(NullDevice::default());
        state.storage_connected = false;
        state.hw.ports[2].set_connected(false);
        for slot in &mut state.hw.slots {
            if slot.port == 3 {
                slot.pending = 0;
                slot.bulk_waiting = 0;
                // Keep the slot allocated for Disable Slot, but never associate it with a
                // subsequently attached device at the same physical port.
                slot.port = 0;
            }
        }
        state.hw.pcd = true;
        state.publish_port_deadline();
        state.kick();
        drop(state);
        self.signals.notify_host();
    }

    /// Retry pending storage transfers after the backend becomes ready.
    pub fn notify_storage(&self) {
        let mut state = lock(&self.state);
        if !state.storage_connected {
            return;
        }
        for slot in &mut state.hw.slots {
            if slot.port == 3 && slot.state == SlotState::Configured {
                let ready = slot.bulk_waiting;
                slot.bulk_waiting = 0;
                slot.pending |= ready;
            }
        }
        state.kick();
        drop(state);
        self.signals.notify_host();
    }

    /// The guest wrote an xHCI register (a doorbell, ERDP, USBCMD, a port) or the host queued an
    /// input event since the last [`Self::service`]: the machine owner ends the guest quantum and
    /// services the controller, as for an NVMe doorbell. Unlike [`Self::service_pending`] it
    /// goes false after the call even while an Interrupt IN endpoint polls for a report.
    pub fn wakeup_pending(&self) -> bool {
        self.dirty.load(Ordering::Relaxed)
    }

    /// The flag of [`Self::wakeup_pending`] itself (the board's `stop` reads it).
    pub(crate) fn wakeup_flag(&self) -> &AtomicBool {
        &self.dirty
    }

    /// The controller's lock, held by the caller: a peer that is in the way of the line.
    #[cfg(test)]
    pub(crate) fn lock_state_for_test(&self) -> std::sync::MutexGuard<'_, XhciState> {
        lock(&self.state)
    }

    /// The hot path of a vCPU quantum: `service_ram` has something to do. One atomic load; a
    /// running port reset adds a read of the clock. An Interrupt IN endpoint polling a device
    /// without a report is not work (unlike [`Self::service_pending`], which counts it
    /// until the first NAK is seen).
    pub(crate) fn service_due(&self) -> bool {
        if self.signals.work.load(Ordering::Acquire) {
            return true;
        }
        let deadline = self.signals.port_deadline.load(Ordering::Acquire);
        deadline != u64::MAX && self.clock.snapshot().now_ns() >= deadline
    }

    /// The virtual time at which a running port reset completes, if one runs: the controller
    /// must be served then (a Port Status Change Event is owed), also while every vCPU sleeps.
    pub(crate) fn port_deadline_ns(&self) -> Option<u64> {
        match self.signals.port_deadline.load(Ordering::Acquire) {
            u64::MAX => None,
            deadline => Some(deadline),
        }
    }

    /// Tests only: leave the work flag up as a controller with work nothing can do (an event
    /// ring waiting for room, a service budget used up) does.
    #[cfg(test)]
    pub(crate) fn raise_work_flag(&self) {
        self.signals.work.store(true, Ordering::Release);
    }

    /// The INTx level may have changed since the last [`Self::take_level`] (one atomic load).
    pub(crate) fn level_may_have_changed(&self) -> bool {
        self.signals.level.load(Ordering::Acquire)
    }

    /// The line could not present the level (no IOAPIC route yet): sample again next time.
    pub(crate) fn signals_level_retry(&self) {
        self.signals.level.store(true, Ordering::Release);
    }

    /// The INTx level for the interrupt line, taking the "may have changed" flag: the flag goes
    /// down under the controller's lock, before the level is read, so a change after it raises
    /// the flag again. With `wait` false a busy controller is not waited for (`None`, flag kept).
    pub(crate) fn take_level(&self, wait: bool) -> Option<bool> {
        let state = if wait {
            lock(&self.state)
        } else {
            match self.state.try_lock() {
                Ok(state) => state,
                Err(std::sync::TryLockError::Poisoned(error)) => error.into_inner(),
                Err(std::sync::TryLockError::WouldBlock) => return None,
            }
        };
        state.signals.level.store(false, Ordering::Release);
        Some(state.interrupt_level())
    }

    /// Board reset: the controller returns to its power-on state (HCRST, devices reset, input
    /// queue empty, PCI configuration as at board creation). The devices stay attached.
    pub fn platform_reset(&self) {
        lock(&self.state).platform_reset();
    }

    /// Connect the wake-up of a real-time idle wait: host input queued from now on notifies it.
    /// Connected once (a second call keeps the first).
    pub(crate) fn set_host_wake(&self, wake: Arc<crate::HostWake>) {
        let _ = self.signals.host_wake.set(wake);
    }

    /// The guest has configured an interactive HID device and its Interrupt IN endpoint runs
    /// (the driver is ready for input). One atomic load, no controller lock. False after HCRST,
    /// port reset, Disable Slot / Stop Endpoint and board reset.
    pub fn hid_endpoints_configured(&self) -> bool {
        self.signals.hid_ready.load(Ordering::Acquire)
    }

    /// The INTx level without waiting for a worker that holds the controller (`None` then).
    pub fn try_sample_pci_interrupts(&self) -> Option<bool> {
        match self.state.try_lock() {
            Ok(state) => Some(state.interrupt_level()),
            Err(std::sync::TryLockError::Poisoned(error)) => {
                Some(error.into_inner().interrupt_level())
            }
            Err(std::sync::TryLockError::WouldBlock) => None,
        }
    }

    /// Attaches the keyboard (port 1) and the absolute pointer (port 2); returns their host-side
    /// handles (LED state, counters).
    pub fn attach_hid_devices(&self) -> HidDevices {
        let (keyboard, keyboard_handle) = HidDevice::new(HidKind::Keyboard);
        let (pointer, pointer_handle) = HidDevice::new(HidKind::Pointer);
        let mut state = lock(&self.state);
        state.devices.0[0] = Box::new(keyboard);
        state.devices.0[1] = Box::new(pointer);
        state.endpoint_active = [false; MAX_PORTS];
        state.kick_quiet();
        HidDevices {
            keyboard: keyboard_handle,
            pointer: pointer_handle,
        }
    }

    /// Queues an input event for the devices (USB HID Usage IDs, absolute pointer). The queue
    /// holds 256 events; a full queue refuses the event, nothing is lost silently. `service`
    /// hands up to 64 events per call to the devices.
    pub fn push_input(&self, event: InputEvent) -> Result<(), InputQueueFull> {
        let mut state = lock(&self.state);
        if state.input.len() >= INPUT_QUEUE_CAPACITY {
            return Err(InputQueueFull);
        }
        state.input.push_back(event);
        state.kick();
        drop(state);
        self.signals.notify_host();
        Ok(())
    }

    /// Atomically queues a bounded group of host input events. If the complete
    /// slice does not fit, no prefix is appended and `InputQueueFull` is
    /// returned. This lets a machine-owner adapter preserve logical batch
    /// boundaries while retaining `push_input` for existing callers.
    pub fn push_input_batch(&self, events: &[InputEvent]) -> Result<(), InputQueueFull> {
        if events.is_empty() {
            return Ok(());
        }
        let mut state = lock(&self.state);
        if events.len() > INPUT_QUEUE_CAPACITY.saturating_sub(state.input.len()) {
            return Err(InputQueueFull);
        }
        state.input.extend(events.iter().copied());
        state.kick();
        drop(state);
        self.signals.notify_host();
        Ok(())
    }

    /// The INTx level of the function (before the IO-APIC): Interrupter 0 or Host System Error.
    pub fn sample_pci_interrupts(&self) -> bool {
        lock(&self.state).interrupt_level()
    }

    /// `service` has work it can do: an ERST to load, or (running, with room in the event
    /// ring) a command doorbell or a Port Status Change Event owed. The machine owner services
    /// the controller between guest quanta while this is true. A blocked ring (full event ring)
    /// is not work until the driver moves ERDP.
    pub fn service_pending(&self) -> bool {
        let mut state = lock(&self.state);
        state.poll_ports();
        state.input_deliverable() || state.dma_enabled() && state.work_pending()
    }

    /// Doorbells the controller ignored (halted, slot not enabled, DCI not 1 or 3, stream id,
    /// or a nonzero target of doorbell 0).
    pub fn ignored_doorbells(&self) -> u64 {
        lock(&self.state).ignored_doorbells
    }

    /// Times IP went up since creation (a test's bound for the handler entries).
    #[cfg(test)]
    pub(crate) fn ip_episodes(&self) -> u64 {
        lock(&self.state).ip_episodes
    }

    /// Guest RAM accesses (each read or write) made by the controller since creation.
    pub fn ram_accesses(&self) -> u64 {
        lock(&self.state).ram_accesses
    }

    /// Read-only copy of the registers and counters that the check of XHCI_DEVICE.md section 12.3
    /// (state after the firmware stopped the controller at ExitBootServices) inspects.
    pub fn snapshot(&self) -> XhciSnapshot {
        let state = lock(&self.state);
        let dword = |offset| u64::from(state.read_dword(offset));
        XhciSnapshot {
            usbcmd: state.read_dword(regs::USBCMD),
            usbsts: state.read_dword(regs::USBSTS),
            crcr: dword(regs::CRCR),
            dcbaap: dword(regs::DCBAAP) | dword(0x54) << 32,
            iman: state.read_dword(regs::IMAN),
            erstba: dword(regs::ERSTBA) | dword(0x1034) << 32,
            pci_command: state.pci.command(),
            bar0: state.pci.memory_bar0_address(),
            ram_accesses: state.ram_accesses,
        }
    }

    /// The observed changes of the controller, oldest first (at most [`TRACE_CAPACITY`]).
    pub fn trace(&self) -> Vec<XhciTraceEvent> {
        lock(&self.state).trace.events()
    }

    /// Records the log dropped for its bound; a run that needs more says so.
    pub fn trace_dropped(&self) -> u64 {
        lock(&self.state).trace.dropped()
    }

    /// The cause of the last Host System Error, if any since creation.
    pub fn hse_cause(&self) -> Option<HseCause> {
        lock(&self.state).hse_cause
    }

    /// Loads the event ring, publishes pending Port Status Change Events and executes the
    /// command ring. Guest memory is touched only through `bus` and only in RAM;
    /// `committed_write` receives every written range. Without Command.BME nothing is
    /// done.
    pub fn service(
        &self,
        bus: &mut MachineBus,
        committed_write: impl FnMut(GuestPhysicalRange),
    ) -> XhciServiceReport {
        self.service_ram(bus.physical_memory(), committed_write)
    }

    /// [`Self::service`] on the guest RAM alone: the quantum of a vCPU holds the bus by a shared
    /// reference and reaches the controller's DMA through the same physical memory.
    pub(crate) fn service_ram(
        &self,
        memory: &PhysicalMemory,
        committed_write: impl FnMut(GuestPhysicalRange),
    ) -> XhciServiceReport {
        let mut state = lock(&self.state);
        state.poll_ports();
        state.host_dirty.store(false, Ordering::Relaxed);
        // Input is state of the devices, not DMA: it is handed over without Command.BME.
        state.dispatch_input();
        let report = if state.dma_enabled() {
            let mut bus_dma = BusDma {
                memory,
                committed: committed_write,
            };
            let mut dma = CountingDma {
                inner: &mut bus_dma,
                accesses: 0,
            };
            let report = state.service(&mut dma);
            let accesses = dma.accesses;
            state.ram_accesses += accesses;
            report
        } else {
            XhciServiceReport::default()
        };
        // Events may have been written (the level), and work may be left (a budget ran out, an
        // event ring is waiting for room): the flags say so for the next quantum.
        state.signals.level.store(true, Ordering::Release);
        let wanted = state.service_wanted();
        state.signals.work.store(wanted, Ordering::Release);
        state.publish_port_deadline();
        report
    }
}

impl XhciDevice {
    /// A second device on the same controller state, for the firmware's exact-window MMIO path.
    pub(crate) fn mmio_endpoint(&self) -> Self {
        Self {
            state: Arc::clone(&self.state),
        }
    }

    pub(crate) fn read_mmio(&self, access: DeviceAccess) -> Result<u64, DeviceError> {
        if access.space != IoSpace::Mmio {
            return Err(DeviceError::UnsupportedSpace);
        }
        let mut state = lock(&self.state);
        if !state.memory_decode_enabled() {
            return Ok(u64::MAX >> (64 - access.width.bytes() * 8));
        }
        state.poll_ports();
        state.read_register(access.offset, access.width)
    }

    pub(crate) fn write_mmio(&self, access: DeviceAccess, value: u64) -> Result<(), DeviceError> {
        if access.space != IoSpace::Mmio {
            return Err(DeviceError::UnsupportedSpace);
        }
        let mut state = lock(&self.state);
        if !state.memory_decode_enabled() {
            return Ok(());
        }
        state.poll_ports();
        state.kick();
        let result = state.write_register(access.offset, access.width, value);
        // A PORTSC write may have started a reset; HCRST may have ended one.
        state.publish_port_deadline();
        result
    }
}

impl BusDevice for XhciDevice {
    fn read(&mut self, access: DeviceAccess) -> Result<u64, DeviceError> {
        self.read_mmio(access)
    }

    fn write(&mut self, access: DeviceAccess, value: u64) -> Result<(), DeviceError> {
        self.write_mmio(access, value)
    }
}
