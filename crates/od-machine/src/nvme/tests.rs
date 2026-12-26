//! Tests of the NVMe controller through `MachineBus`, the way a driver uses it:
//! registers, doorbells, command and completion queues in guest RAM.

use super::controller::{MAX_IO_QUEUES, VERSION};
use super::queues::{CQE_BYTES, SQE_BYTES};
use super::*;
use crate::{
    AccessWidth, BusAccessError, DeviceError, GuestPhysicalAddress, GuestPhysicalRange, MachineBus,
    MachineMemoryMap, MemoryRegionKind, MemoryRegionSpec, MmioBinding, RamLimits,
};

const RAM_BYTES: u64 = 16 << 20;
const ASQ: u64 = 0x1_0000;
const ACQ: u64 = 0x2_0000;
const DATA: u64 = 0x3_0000;
const IO_SQ: u64 = 0x4_0000;
const IO_CQ: u64 = 0x5_0000;
const ADMIN_ENTRIES: u16 = 16;
const SECTORS: u64 = 0x0010_0000;

const ADMIN_SQ_DOORBELL: u64 = 0x1000;
const ADMIN_CQ_DOORBELL: u64 = 0x1004;
const IO1_SQ_DOORBELL: u64 = 0x1008;
const IO1_CQ_DOORBELL: u64 = 0x100C;

const OPC_DELETE_SQ: u8 = 0x00;
const OPC_CREATE_SQ: u8 = 0x01;
const OPC_GET_LOG_PAGE: u8 = 0x02;
const OPC_DELETE_CQ: u8 = 0x04;
const OPC_CREATE_CQ: u8 = 0x05;
const OPC_IDENTIFY: u8 = 0x06;
const OPC_ABORT: u8 = 0x08;
const OPC_SET_FEATURES: u8 = 0x09;
const OPC_GET_FEATURES: u8 = 0x0A;
const OPC_AER: u8 = 0x0C;

fn config() -> NvmeConfig {
    NvmeConfig {
        namespace_sectors: SECTORS,
        ..NvmeConfig::default()
    }
}

/// A submission queue entry under construction.
#[derive(Clone, Copy, Default)]
struct Sqe {
    opcode: u8,
    fuse: u8,
    psdt: u8,
    nsid: u32,
    prp1: u64,
    prp2: u64,
    cdw10: u32,
    cdw11: u32,
    cdw12: u32,
    cdw13: u32,
    cdw14: u32,
}

impl Sqe {
    fn new(opcode: u8) -> Self {
        Self {
            opcode,
            ..Self::default()
        }
    }
    fn nsid(mut self, nsid: u32) -> Self {
        self.nsid = nsid;
        self
    }
    fn prp(mut self, prp1: u64, prp2: u64) -> Self {
        self.prp1 = prp1;
        self.prp2 = prp2;
        self
    }
    fn cdw(mut self, cdw10: u32, cdw11: u32) -> Self {
        self.cdw10 = cdw10;
        self.cdw11 = cdw11;
        self
    }
    fn with_offset(mut self, offset: u32) -> Self {
        self.cdw12 = offset;
        self
    }
    /// Read/Write/Flush fields: `SLBA` and `NLB` (0's based).
    fn rw(mut self, slba: u64, nlb: u16) -> Self {
        self.cdw10 = slba as u32;
        self.cdw11 = (slba >> 32) as u32;
        self.cdw12 = (self.cdw12 & !0xFFFF) | u32::from(nlb);
        self
    }
    fn cdw12_bits(mut self, bits: u32) -> Self {
        self.cdw12 |= bits;
        self
    }
    fn cdw13(mut self, value: u32) -> Self {
        self.cdw13 = value;
        self
    }
    fn cdw14(mut self, value: u32) -> Self {
        self.cdw14 = value;
        self
    }
    fn fuse(mut self, fuse: u8) -> Self {
        self.fuse = fuse;
        self
    }
    fn psdt(mut self, psdt: u8) -> Self {
        self.psdt = psdt;
        self
    }
    fn raw(&self, cid: u16) -> [u8; SQE_BYTES] {
        let mut raw = [0u8; SQE_BYTES];
        let dw0 = u32::from(self.opcode)
            | (u32::from(self.fuse) << 8)
            | (u32::from(self.psdt) << 14)
            | (u32::from(cid) << 16);
        raw[0..4].copy_from_slice(&dw0.to_le_bytes());
        raw[4..8].copy_from_slice(&self.nsid.to_le_bytes());
        raw[24..32].copy_from_slice(&self.prp1.to_le_bytes());
        raw[32..40].copy_from_slice(&self.prp2.to_le_bytes());
        raw[40..44].copy_from_slice(&self.cdw10.to_le_bytes());
        raw[44..48].copy_from_slice(&self.cdw11.to_le_bytes());
        raw[48..52].copy_from_slice(&self.cdw12.to_le_bytes());
        raw[52..56].copy_from_slice(&self.cdw13.to_le_bytes());
        raw[56..60].copy_from_slice(&self.cdw14.to_le_bytes());
        raw
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Cqe {
    dw0: u32,
    sqhd: u16,
    sqid: u16,
    cid: u16,
    phase: bool,
    sc: u8,
    sct: u8,
    more: bool,
    dnr: bool,
}

impl Cqe {
    fn parse(raw: &[u8; CQE_BYTES]) -> Self {
        let dw =
            |index: usize| u32::from_le_bytes(raw[index * 4..index * 4 + 4].try_into().unwrap());
        Self {
            dw0: dw(0),
            sqhd: dw(2) as u16,
            sqid: (dw(2) >> 16) as u16,
            cid: dw(3) as u16,
            phase: (dw(3) >> 16) & 1 == 1,
            sc: ((dw(3) >> 17) & 0xFF) as u8,
            sct: ((dw(3) >> 25) & 0x7) as u8,
            more: (dw(3) >> 30) & 1 == 1,
            dnr: dw(3) >> 31 == 1,
        }
    }
    fn status(&self) -> (u8, u8) {
        (self.sct, self.sc)
    }
}

struct Rig {
    bus: MachineBus,
    nvme: NvmeHandle,
    sq_tail: u16,
    cq_head: u16,
    cq_phase: bool,
    next_cid: u16,
    io_sq_tail: u16,
    io_cq_head: u16,
    io_cq_phase: bool,
}

fn rig_with(config: NvmeConfig) -> Rig {
    let (device, nvme) = NvmeDevice::new_with_handle(config).unwrap();
    let range =
        |start, len| GuestPhysicalRange::new(GuestPhysicalAddress::new(start), len).unwrap();
    let map = MachineMemoryMap::new(
        36,
        vec![
            MemoryRegionSpec::new(range(0, RAM_BYTES), MemoryRegionKind::Ram),
            MemoryRegionSpec::new(
                range(NVME_MMIO_BASE, NVME_MMIO_BYTES),
                MemoryRegionKind::Mmio,
            ),
        ],
    )
    .unwrap();
    let bus = MachineBus::new(
        map,
        RamLimits::new(RAM_BYTES),
        vec![Box::new(device)],
        vec![MmioBinding {
            region_start: GuestPhysicalAddress::new(NVME_MMIO_BASE),
            device_index: 0,
        }],
        vec![],
    )
    .unwrap();
    Rig {
        bus,
        nvme,
        sq_tail: 0,
        cq_head: 0,
        cq_phase: true,
        next_cid: 0x100,
        io_sq_tail: 0,
        io_cq_head: 0,
        io_cq_phase: true,
    }
}

fn rig() -> Rig {
    rig_with(config())
}

const CC_ENABLE: u32 = 1 | (6 << 16) | (4 << 20);

impl Rig {
    fn address(offset: u64) -> GuestPhysicalAddress {
        GuestPhysicalAddress::new(NVME_MMIO_BASE + offset)
    }
    fn read(&mut self, offset: u64, width: AccessWidth) -> Result<u64, BusAccessError> {
        self.bus.read_physical(Self::address(offset), width)
    }
    fn write(&mut self, offset: u64, width: AccessWidth, value: u64) -> Result<(), BusAccessError> {
        self.bus
            .write_physical(Self::address(offset), width, value, |_| {})
    }
    fn dword(&mut self, offset: u64) -> u32 {
        self.read(offset, AccessWidth::Dword).unwrap() as u32
    }
    fn set_dword(&mut self, offset: u64, value: u32) {
        self.write(offset, AccessWidth::Dword, u64::from(value))
            .unwrap();
    }
    fn mem_write(&mut self, address: u64, bytes: &[u8]) {
        self.bus
            .write_flat_bytes(GuestPhysicalAddress::new(address), bytes, |_| {})
            .unwrap();
    }
    fn mem_read(&mut self, address: u64, len: usize) -> Vec<u8> {
        let mut bytes = vec![0u8; len];
        self.bus
            .read_flat_bytes(GuestPhysicalAddress::new(address), &mut bytes)
            .unwrap();
        bytes
    }
    fn service(&mut self) -> NvmeServiceReport {
        self.nvme.service(&mut self.bus, |_| {})
    }

    /// Programs AQA/ASQ/ACQ and enables the controller.
    fn enable(&mut self) {
        self.enable_with_cc(CC_ENABLE);
    }

    fn enable_with_cc(&mut self, cc: u32) {
        let aqa = u32::from(ADMIN_ENTRIES - 1) | (u32::from(ADMIN_ENTRIES - 1) << 16);
        self.set_dword(0x24, aqa);
        self.write(0x28, AccessWidth::Qword, ASQ).unwrap();
        self.write(0x30, AccessWidth::Qword, ACQ).unwrap();
        self.set_dword(0x14, cc);
        assert_eq!(self.dword(0x1C) & 0b11, 1, "RDY set, CFS clear");
    }

    fn enabled() -> Self {
        let mut rig = rig();
        rig.enable();
        rig
    }

    fn poll_admin(&mut self) -> Option<Cqe> {
        let address = ACQ + u64::from(self.cq_head) * CQE_BYTES as u64;
        let raw: [u8; CQE_BYTES] = self.mem_read(address, CQE_BYTES).try_into().unwrap();
        let cqe = Cqe::parse(&raw);
        if cqe.phase != self.cq_phase {
            return None;
        }
        self.cq_head += 1;
        if self.cq_head == ADMIN_ENTRIES {
            self.cq_head = 0;
            self.cq_phase = !self.cq_phase;
        }
        self.set_dword(ADMIN_CQ_DOORBELL, u32::from(self.cq_head));
        Some(cqe)
    }

    /// Submits one admin command and returns its completion, if one was posted.
    fn admin_try(&mut self, sqe: Sqe) -> (u16, Option<Cqe>) {
        let cid = self.next_cid;
        self.next_cid += 1;
        let address = ASQ + u64::from(self.sq_tail) * SQE_BYTES as u64;
        self.mem_write(address, &sqe.raw(cid));
        self.sq_tail = (self.sq_tail + 1) % ADMIN_ENTRIES;
        self.set_dword(ADMIN_SQ_DOORBELL, u32::from(self.sq_tail));
        assert!(self.nvme.doorbell_pending());
        self.service();
        assert!(!self.nvme.doorbell_pending());
        (cid, self.poll_admin())
    }

    fn admin(&mut self, sqe: Sqe) -> Cqe {
        let (cid, cqe) = self.admin_try(sqe);
        let cqe = cqe.expect("admin command completed");
        assert_eq!(cqe.cid, cid);
        assert_eq!(cqe.sqid, 0);
        cqe
    }

    fn identify(&mut self, cns: u32, nsid: u32) -> (Cqe, Vec<u8>) {
        self.mem_write(DATA, &[0xAA; 4096]);
        let cqe = self.admin(Sqe::new(OPC_IDENTIFY).nsid(nsid).prp(DATA, 0).cdw(cns, 0));
        (cqe, self.mem_read(DATA, 4096))
    }

    fn log_page(&mut self, lid: u8, bytes: usize, nsid: u32, rae: bool) -> (Cqe, Vec<u8>) {
        self.mem_write(DATA, &vec![0xAA; bytes]);
        let numd = (bytes / 4 - 1) as u32;
        let cdw10 = u32::from(lid) | (u32::from(rae) << 15) | (numd << 16);
        let cqe = self.admin(
            Sqe::new(OPC_GET_LOG_PAGE)
                .nsid(nsid)
                .prp(DATA, 0)
                .cdw(cdw10, 0),
        );
        (cqe, self.mem_read(DATA, bytes))
    }

    fn create_io_queues(&mut self) {
        let cq = self.admin(Sqe::new(OPC_CREATE_CQ).prp(IO_CQ, 0).cdw(1 | (3 << 16), 1));
        assert_eq!(cq.status(), (0, 0));
        let sq = self.admin(
            Sqe::new(OPC_CREATE_SQ)
                .prp(IO_SQ, 0)
                .cdw(1 | (3 << 16), 1 | (1 << 16)),
        );
        assert_eq!(sq.status(), (0, 0));
    }

    fn device_error(result: Result<u64, BusAccessError>) -> DeviceError {
        match result {
            Err(BusAccessError::Device { source, .. }) => source,
            other => panic!("expected a device error, got {other:?}"),
        }
    }
    fn write_error(result: Result<(), BusAccessError>) -> DeviceError {
        match result {
            Err(BusAccessError::Device { source, .. }) => source,
            other => panic!("expected a device error, got {other:?}"),
        }
    }
}

fn u16_at(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes(bytes[offset..offset + 2].try_into().unwrap())
}
fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}
fn u64_at(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
}

// ---------------------------------------------------------------- registers

#[test]
fn cap_and_vs_report_the_declared_capabilities() {
    let mut rig = rig();
    let cap = rig.read(0x00, AccessWidth::Qword).unwrap();
    assert_eq!(cap & 0xFFFF, 1023, "MQES, 0's based");
    assert_eq!((cap >> 16) & 1, 1, "CQR: contiguous queues required");
    assert_eq!((cap >> 17) & 3, 0, "AMS: round robin only");
    assert_eq!((cap >> 24) & 0xFF, 1, "TO");
    assert_eq!((cap >> 32) & 0xF, 0, "DSTRD");
    assert_eq!((cap >> 36) & 1, 0, "NSSRS");
    assert_eq!((cap >> 37) & 0xFF, 1, "CSS: NVM command set only");
    assert_eq!((cap >> 48) & 0xFF, 0, "MPSMIN = MPSMAX = 4 KiB");
    assert_eq!(cap >> 56, 0, "no PMR, CMB, NSSS, CRMS");
    // The two dword halves read the same value.
    assert_eq!(u64::from(rig.dword(0x00)), cap & 0xFFFF_FFFF);
    assert_eq!(u64::from(rig.dword(0x04)), cap >> 32);
    assert_eq!(rig.dword(0x08), VERSION);
    assert_eq!(rig.dword(0x14), 0, "CC resets to 0");
    assert_eq!(rig.dword(0x1C), 0, "CSTS resets to 0");
}

#[test]
fn register_access_errors_are_device_errors() {
    let mut rig = rig();
    assert_eq!(
        Rig::device_error(rig.read(0x08, AccessWidth::Byte)),
        DeviceError::UnsupportedWidth
    );
    assert_eq!(
        Rig::device_error(rig.read(0x0A, AccessWidth::Word)),
        DeviceError::UnsupportedWidth
    );
    assert_eq!(
        Rig::device_error(rig.read(0x02, AccessWidth::Dword)),
        DeviceError::Misaligned
    );
    assert_eq!(
        Rig::device_error(rig.read(0x04, AccessWidth::Qword)),
        DeviceError::Misaligned
    );
    // A qword at 0x08 spans VS and INTMS.
    assert_eq!(
        Rig::device_error(rig.read(0x08, AccessWidth::Qword)),
        DeviceError::CrossesRegister
    );
    for offset in [0x00, 0x08, 0x1C] {
        assert_eq!(
            Rig::write_error(rig.write(offset, AccessWidth::Dword, 1)),
            DeviceError::ReadOnly,
            "offset {offset:#x}"
        );
    }
    // Reserved properties read as zero and ignore writes.
    rig.set_dword(0x100, 0xFFFF_FFFF);
    assert_eq!(rig.dword(0x100), 0);
    rig.set_dword(0x20, 0x4E56_4D65);
    assert_eq!(rig.dword(0x20), 0, "NSSR is not implemented");
}

#[test]
fn intms_and_intmc_set_and_clear_the_same_mask() {
    let mut rig = rig();
    rig.set_dword(0x0C, 0b1010);
    assert_eq!(rig.dword(0x0C), 0b1010);
    assert_eq!(rig.dword(0x10), 0b1010);
    rig.set_dword(0x10, 0b0010);
    assert_eq!(rig.dword(0x0C), 0b1000);
}

#[test]
fn enable_sets_rdy_and_disable_clears_it_and_the_queues() {
    let mut rig = Rig::enabled();
    assert_eq!(rig.dword(0x14) & 1, 1);
    rig.admin(Sqe::new(OPC_GET_FEATURES).cdw(0x07, 0));
    // CC.EN = 0 is a controller reset.
    rig.set_dword(0x14, 0);
    assert_eq!(rig.dword(0x1C), 0, "RDY cleared");
    assert!(!rig.nvme.is_ready());
    assert_eq!(
        Rig::write_error(rig.write(ADMIN_SQ_DOORBELL, AccessWidth::Dword, 1)),
        DeviceError::UnsupportedConfiguration,
        "doorbells are dead while RDY = 0"
    );
    // After a reset the admin queues are created afresh and start empty.
    let mut again = Rig::enabled();
    again.admin(Sqe::new(OPC_GET_FEATURES).cdw(0x07, 0));
    again.set_dword(0x14, 0);
    again.sq_tail = 0;
    again.cq_head = 0;
    again.cq_phase = true;
    again.mem_write(ACQ, &[0u8; CQE_BYTES * 2]);
    again.enable();
    let cqe = again.admin(Sqe::new(OPC_GET_FEATURES).cdw(0x07, 0));
    assert_eq!(cqe.sqhd, 1);
}

#[test]
fn io_entry_sizes_can_be_configured_after_admin_queues_are_ready() {
    let mut rig = rig();
    let enable = 1;
    let sqes = 6 << 16;
    let cqes = 4 << 20;
    let unsupported_sqes = 5 << 16;
    let unsupported_cqes = 3 << 20;
    let invalid_size = (1, 0x02);
    let success = (0, 0);
    let create_cq = Sqe::new(OPC_CREATE_CQ).prp(IO_CQ, 0).cdw(1 | (3 << 16), 1);
    let create_sq = Sqe::new(OPC_CREATE_SQ)
        .prp(IO_SQ, 0)
        .cdw(1 | (3 << 16), 1 | (1 << 16));

    rig.enable_with_cc(enable);
    let (identify, page) = rig.identify(1, 0);
    assert_eq!(identify.status(), success);
    assert_eq!(page[512..514], [0x66, 0x44]);
    assert_eq!(rig.admin(create_cq).status(), invalid_size);
    rig.set_dword(0x14, enable | unsupported_cqes);
    assert_eq!(rig.dword(0x14), enable | unsupported_cqes);
    assert_eq!(rig.admin(create_cq).status(), invalid_size);

    rig.set_dword(0x14, enable | cqes);
    assert_eq!(rig.admin(create_cq).status(), success);
    assert_eq!(rig.admin(create_sq).status(), invalid_size);
    rig.set_dword(0x14, enable | unsupported_sqes | unsupported_cqes);
    assert_eq!(rig.dword(0x14), enable | unsupported_sqes | cqes);
    assert_eq!(rig.admin(create_sq).status(), invalid_size);
    assert_eq!(rig.dword(0x1C) & 0b11, 1, "RDY set, CFS clear");

    rig.set_dword(0x14, enable | sqes);
    assert_eq!(rig.admin(create_sq).status(), success);
    rig.set_dword(0x14, enable);
    assert_eq!(rig.dword(0x14), CC_ENABLE);

    assert_eq!(
        rig.admin(Sqe::new(OPC_DELETE_SQ).cdw(1, 0)).status(),
        success
    );
    rig.set_dword(0x14, enable);
    assert_eq!(rig.dword(0x14), enable | cqes);
    assert_eq!(
        rig.admin(Sqe::new(OPC_DELETE_CQ).cdw(1, 0)).status(),
        success
    );
    rig.set_dword(0x14, enable);
    assert_eq!(rig.dword(0x14), enable);
}

#[test]
fn invalid_cc_values_set_cfs_instead_of_rdy() {
    for (name, cc) in [
        ("MPS = 1", CC_ENABLE | (1 << 7)),
        ("CSS = 1", CC_ENABLE | (1 << 4)),
        ("AMS = 1", CC_ENABLE | (1 << 11)),
    ] {
        let mut rig = rig();
        rig.set_dword(0x24, 0x000F_000F);
        rig.write(0x28, AccessWidth::Qword, ASQ).unwrap();
        rig.write(0x30, AccessWidth::Qword, ACQ).unwrap();
        rig.set_dword(0x14, cc);
        assert_eq!(rig.dword(0x1C), 0b10, "{name}: CFS set, RDY clear");
        assert!(!rig.nvme.is_ready());
        rig.set_dword(0x14, 0);
        assert_eq!(rig.dword(0x1C), 0, "{name}: reset clears CFS");
    }
    // AQA with a one-entry queue is invalid, too.
    let mut rig = rig();
    rig.set_dword(0x24, 0x0000_0000);
    rig.set_dword(0x14, CC_ENABLE);
    assert_eq!(rig.dword(0x1C), 0b10);
}

#[test]
fn admin_queue_registers_are_busy_while_enabled() {
    let mut rig = Rig::enabled();
    assert_eq!(
        Rig::write_error(rig.write(0x24, AccessWidth::Dword, 1)),
        DeviceError::Busy
    );
    assert_eq!(
        Rig::write_error(rig.write(0x28, AccessWidth::Qword, 0x9000)),
        DeviceError::Busy
    );
    assert_eq!(rig.read(0x28, AccessWidth::Qword).unwrap(), ASQ);
}

#[test]
fn asq_and_acq_accept_dword_halves_and_ignore_the_low_12_bits() {
    let mut rig = rig();
    rig.set_dword(0x28, 0x1234_5FFF);
    rig.set_dword(0x2C, 0x0000_0001);
    assert_eq!(rig.read(0x28, AccessWidth::Qword).unwrap(), 0x1_1234_5000);
}

#[test]
fn shutdown_notification_completes_immediately() {
    let mut rig = Rig::enabled();
    rig.set_dword(0x14, CC_ENABLE | (1 << 14));
    assert_eq!((rig.dword(0x1C) >> 2) & 3, 0b10, "SHST: shutdown complete");
    assert_eq!(rig.dword(0x1C) & 1, 1, "RDY stays set until CC.EN = 0");
}

// ---------------------------------------------------------------- doorbells

#[test]
fn doorbell_outside_the_declared_queues_is_an_error() {
    let mut rig = Rig::enabled();
    let last = 0x1000 + 8 * MAX_IO_QUEUES as u64 + 4;
    // The CQ doorbell of the last offered queue is in range (its queue is just not created).
    assert!(rig.write(last, AccessWidth::Dword, 0).is_ok());
    for offset in [last + 4, 0x1100, 0x1FFC] {
        assert_eq!(
            Rig::write_error(rig.write(offset, AccessWidth::Dword, 1)),
            DeviceError::UnknownOffset,
            "offset {offset:#x}"
        );
        assert_eq!(
            Rig::device_error(rig.read(offset, AccessWidth::Dword)),
            DeviceError::UnknownOffset
        );
    }
    assert_eq!(
        Rig::write_error(rig.write(0x1001, AccessWidth::Dword, 1)),
        DeviceError::Misaligned
    );
    assert_eq!(
        Rig::write_error(rig.write(0x1000, AccessWidth::Word, 1)),
        DeviceError::UnsupportedWidth
    );
    assert_eq!(
        Rig::device_error(rig.read(0x1000, AccessWidth::Dword)),
        DeviceError::WriteOnly
    );
}

#[test]
fn doorbell_value_not_below_the_queue_size_is_logged_and_ignored() {
    let mut rig = Rig::enabled();
    // The device accepts the write (value out of range) but changes nothing.
    rig.set_dword(ADMIN_SQ_DOORBELL, u32::from(ADMIN_ENTRIES));
    assert!(!rig.nvme.doorbell_pending());
    assert_eq!(rig.service().commands, 0);
    let (cqe, page) = rig.log_page(0x01, 4096, 0xFFFF_FFFF, true);
    assert_eq!(cqe.status(), (0, 0));
    assert_eq!(u64_at(&page, 0), 1, "error count");
    assert_eq!(u16_at(&page, 8), u16::MAX, "no command-specific SQID");
    assert_eq!(u16_at(&page, 10), 0xFFFF, "no command id");
    assert_eq!(u16_at(&page, 14), 0xFFFF, "no command parameter");
    assert_eq!(u32_at(&page, 24), 0xFFFF_FFFF, "no namespace");
}

#[test]
fn doorbell_of_a_queue_that_does_not_exist_raises_the_invalid_register_event() {
    let mut rig = Rig::enabled();
    let (aer_cid, none) = rig.admin_try(Sqe::new(OPC_AER));
    assert!(none.is_none(), "AER stays outstanding");
    assert!(!rig.nvme.doorbell_pending());
    rig.set_dword(IO1_SQ_DOORBELL, 1);
    assert!(rig.nvme.doorbell_pending());
    let service = rig
        .nvme
        .try_service_one_pending_ram(rig.bus.physical_memory(), |_| {})
        .unwrap();
    assert_eq!((service.commands, service.completions), (0, 1));
    let event = rig.poll_admin().expect("event completion");
    assert_eq!(event.cid, aer_cid);
    // Event type 0 (error), info 0 (invalid doorbell register), log page 1.
    assert_eq!(event.dw0, 0x0001_0000);
    assert_eq!(event.status(), (0, 0));
}

// ---------------------------------------------------------------- identify

#[test]
fn identify_controller_matches_the_declared_structure_byte_for_byte() {
    let mut rig = Rig::enabled();
    let (cqe, page) = rig.identify(1, 0);
    assert_eq!(cqe.status(), (0, 0));
    assert_eq!(cqe.sqhd, 1);

    let mut expected = vec![0u8; 4096];
    let put = |expected: &mut Vec<u8>, offset: usize, bytes: &[u8]| {
        expected[offset..offset + bytes.len()].copy_from_slice(bytes);
    };
    put(&mut expected, 4, b"OD-NVME-0001        "); // SN
    put(
        &mut expected,
        24,
        b"Open Desktop Virtual NVMe               ",
    ); // MN
    put(&mut expected, 64, b"0.1.0   "); // FR
    expected[77] = 8; // MDTS: 2^8 pages = 1 MiB
    put(&mut expected, 80, &0x0002_0000u32.to_le_bytes()); // VER
    expected[111] = 1; // CNTRLTYPE: I/O controller
    expected[258] = 3; // ACL
    expected[259] = 3; // AERL
    expected[260] = 0x03; // FRMW
    expected[261] = 0x06; // LPA: extended Get Log Page and command effects
    expected[262] = 63; // ELPE
    put(&mut expected, 266, &343u16.to_le_bytes()); // WCTEMP
    put(&mut expected, 268, &358u16.to_le_bytes()); // CCTEMP
    put(
        &mut expected,
        280,
        &(u128::from(SECTORS) * 512).to_le_bytes(),
    ); // TNVMCAP
    expected[512] = 0x66; // SQES
    expected[513] = 0x44; // CQES
    put(&mut expected, 516, &1u32.to_le_bytes()); // NN
    expected[525] = 0x04; // VWC: no volatile cache or broadcast Flush
    let nqn = b"nqn.2014-08.org.nvmexpress:uuid:4f70656e-4465-736b-746f-704e564d6553";
    put(&mut expected, 768, nqn); // SUBNQN
    put(&mut expected, 2048, &2500u16.to_le_bytes()); // PSD0.MP
    assert_eq!(page, expected);
}

#[test]
fn identify_controller_declares_no_unimplemented_capability() {
    let mut rig = Rig::enabled();
    let (_, page) = rig.identify(1, 0);
    assert_eq!(
        u16_at(&page, 256),
        0,
        "OACS: no security/format/firmware/NS management"
    );
    assert_eq!(u16_at(&page, 520), 0, "ONCS: only Read, Write, Flush");
    assert_eq!(u16_at(&page, 522), 0, "FUSES: no fused operations");
    assert_eq!(u32_at(&page, 536), 0, "SGLS: SGL not supported");
    assert_eq!(page[525] & 1, 0, "VWC.VWCP: no volatile write cache");
    assert_eq!((page[525] >> 1) & 3, 2, "VWC.FB: no broadcast Flush");
    assert_eq!(
        u32_at(&page, 92),
        0,
        "OAES: no optional asynchronous events"
    );
    assert_eq!(page[263], 0, "NPSS: one power state");
}

#[test]
fn identify_namespace_matches_the_declared_structure_byte_for_byte() {
    let mut rig = Rig::enabled();
    let (cqe, page) = rig.identify(0, 1);
    assert_eq!(cqe.status(), (0, 0));
    let mut expected = vec![0u8; 4096];
    let sectors = SECTORS.to_le_bytes();
    expected[0..8].copy_from_slice(&sectors); // NSZE
    expected[8..16].copy_from_slice(&sectors); // NCAP
    expected[16..24].copy_from_slice(&sectors); // NUSE
    expected[48..64].copy_from_slice(&(u128::from(SECTORS) * 512).to_le_bytes()); // NVMCAP
    expected[104..120].copy_from_slice(b"OpenDesktopNVMeN"); // NGUID
    expected[128..132].copy_from_slice(&0x0009_0000u32.to_le_bytes()); // LBAF0: LBADS = 9
    assert_eq!(page, expected);
    assert_eq!(page[25], 0, "NLBAF: one LBA format");
    assert_eq!(page[26] & 0xF, 0, "FLBAS: format 0 in use");
}

#[test]
fn identify_namespace_rejects_other_namespace_ids() {
    let mut rig = Rig::enabled();
    for nsid in [0, 2, 0xFFFF_FFFE, 0xFFFF_FFFF] {
        let (cqe, _) = rig.identify(0, nsid);
        assert_eq!(
            cqe.status(),
            (0, 0x0B),
            "nsid {nsid:#x}: Invalid Namespace or Format"
        );
        assert!(cqe.dnr);
    }
}

#[test]
fn active_namespace_list_holds_namespace_one() {
    let mut rig = Rig::enabled();
    let (cqe, list) = rig.identify(2, 0);
    assert_eq!(cqe.status(), (0, 0));
    assert_eq!(u32_at(&list, 0), 1);
    assert!(
        list[4..].iter().all(|&b| b == 0),
        "list ends with a zero entry"
    );
    // The list holds NSIDs greater than the one in the command.
    let (_, list) = rig.identify(2, 1);
    assert!(list.iter().all(|&b| b == 0));
    let (cqe, _) = rig.identify(2, 0xFFFF_FFFE);
    assert_eq!(cqe.status(), (0, 0x0B));
}

#[test]
fn namespace_descriptor_list_has_nguid_and_command_set() {
    let mut rig = Rig::enabled();
    let (cqe, page) = rig.identify(3, 1);
    assert_eq!(cqe.status(), (0, 0));
    assert_eq!(&page[0..4], &[2, 16, 0, 0]);
    assert_eq!(&page[4..20], b"OpenDesktopNVMeN");
    assert_eq!(&page[20..24], &[4, 1, 0, 0]);
    assert_eq!(page[24], 0, "CSI 0 = NVM command set");
    assert!(
        page[25..].iter().all(|&b| b == 0),
        "terminating zero descriptor"
    );
}

#[test]
fn identify_nvm_command_set_structures_and_active_list() {
    let mut rig = Rig::enabled();
    for (cns, nsid) in [(5, 1), (6, 0)] {
        let (cqe, page) = rig.identify(cns, nsid);
        assert_eq!(cqe.status(), (0, 0));
        assert_eq!(page, vec![0; 4096]);

        rig.mem_write(DATA, &[0xAA; 4096]);
        let cqe = rig.admin(
            Sqe::new(OPC_IDENTIFY)
                .nsid(nsid)
                .prp(DATA, 0)
                .cdw(cns, 2 << 24),
        );
        assert_eq!(cqe.status(), (0, 0x02), "unsupported CSI for CNS {cns}");
        assert_eq!(rig.mem_read(DATA, 4096), vec![0xAA; 4096]);
    }

    for nsid in [0, 1, 2, 0xFFFF_FFFD, 0xFFFF_FFFE, 0xFFFF_FFFF] {
        let (unfiltered, unfiltered_page) = rig.identify(2, nsid);
        let (filtered, filtered_page) = rig.identify(7, nsid);
        assert_eq!(filtered.status(), unfiltered.status());
        assert_eq!(filtered_page, unfiltered_page);
    }
    let unsupported_set = Sqe::new(OPC_IDENTIFY).prp(DATA, 0).cdw(7, 2 << 24);
    assert_eq!(rig.admin(unsupported_set).status(), (0, 0x02));
    assert_eq!(rig.identify(6, 1).0.status(), (0, 0x02));
}

#[test]
fn identify_common_namespace_reports_readiness() {
    let (mut with_backend, _) = Rig::with_disk();
    let mut without_backend = Rig::enabled();
    for (rig, ready) in [(&mut with_backend, 1), (&mut without_backend, 0)] {
        let (cqe, page) = rig.identify(8, 1);
        assert_eq!(cqe.status(), (0, 0));
        let mut expected = vec![0; 4096];
        expected[2] = 0x80; // IEKS; no reservation types advertised
        expected[14] = ready;
        assert_eq!(page, expected);
    }
    for cns in [5, 8] {
        for nsid in [0, 2, 0xFFFF_FFFE, 0xFFFF_FFFF] {
            let (cqe, page) = with_backend.identify(cns, nsid);
            assert_eq!(cqe.status(), (0, 0x0B));
            assert_eq!(page, vec![0xAA; 4096]);
        }
    }
}

#[test]
fn identify_with_unsupported_cns_or_sgl_is_invalid_field() {
    let mut rig = Rig::enabled();
    let (cqe, _) = rig.identify(0x77, 0);
    assert_eq!(cqe.status(), (0, 0x02));
    let mut sqe = Sqe::new(OPC_IDENTIFY).prp(DATA, 0).cdw(1, 0);
    sqe.psdt = 1;
    assert_eq!(rig.admin(sqe).status(), (0, 0x02), "SGL is not supported");
}

#[test]
fn identify_with_a_prp_outside_ram_is_a_data_transfer_error() {
    let mut rig = Rig::enabled();
    let cqe = rig.admin(Sqe::new(OPC_IDENTIFY).prp(RAM_BYTES + 0x1000, 0).cdw(1, 0));
    assert_eq!(cqe.status(), (0, 0x04));
    assert!(!cqe.dnr, "a transfer error may be retried");
    // PRP1 inside the NVMe window itself is not RAM either: no re-entrancy.
    let cqe = rig.admin(Sqe::new(OPC_IDENTIFY).prp(NVME_MMIO_BASE, 0).cdw(1, 0));
    assert_eq!(cqe.status(), (0, 0x04));
}

#[test]
fn identify_transfer_crosses_a_page_boundary_with_prp2() {
    let mut rig = Rig::enabled();
    let (_, whole) = rig.identify(1, 0);
    // PRP1 starts 0x800 into a page: 0x800 bytes there, the rest at PRP2.
    let prp1 = DATA + 0x1800;
    let prp2 = DATA + 0x4000;
    rig.mem_write(prp1, &[0xAA; 0x800]);
    rig.mem_write(prp2, &[0xAA; 0x1000]);
    let cqe = rig.admin(Sqe::new(OPC_IDENTIFY).prp(prp1, prp2).cdw(1, 0));
    assert_eq!(cqe.status(), (0, 0));
    let mut joined = rig.mem_read(prp1, 0x800);
    joined.extend(rig.mem_read(prp2, 0x800));
    assert_eq!(joined, whole[..0x1000].to_vec());
    // Nothing beyond the 4096 bytes is touched.
    assert_eq!(rig.mem_read(prp2 + 0x800, 0x800), vec![0xAA; 0x800]);
    // A PRP2 that is not page aligned is PRP Offset Invalid.
    let cqe = rig.admin(Sqe::new(OPC_IDENTIFY).prp(prp1, prp2 + 8).cdw(1, 0));
    assert_eq!(cqe.status(), (0, 0x13));
}

// ---------------------------------------------------------------- queues

#[test]
fn io_queues_are_created_and_completions_carry_the_phase_bit() {
    let mut rig = Rig::enabled();
    rig.create_io_queues();
    // No backend is attached: every Read is Namespace Not Ready, but it still
    // completes, in order, with a flipping phase tag.
    let mut head = 0u16;
    let mut phase = true;
    let mut tail = 0u16;
    for round in 0..5u16 {
        let cid = 0x700 + round;
        let sqe = Sqe::new(0x02).nsid(1);
        rig.mem_write(IO_SQ + u64::from(tail) * SQE_BYTES as u64, &sqe.raw(cid));
        tail = (tail + 1) % 4;
        rig.set_dword(IO1_SQ_DOORBELL, u32::from(tail));
        rig.service();
        let raw = rig.mem_read(IO_CQ + u64::from(head) * CQE_BYTES as u64, CQE_BYTES);
        let cqe = Cqe::parse(&raw.try_into().unwrap());
        assert_eq!(cqe.cid, cid);
        assert_eq!(cqe.sqid, 1);
        assert_eq!(cqe.sqhd, tail);
        assert_eq!(cqe.phase, phase, "round {round}");
        assert_eq!(cqe.status(), (0, 0x82), "Namespace Not Ready");
        assert!(!cqe.dnr, "may be retried once a backend is attached");
        head = (head + 1) % 4;
        if head == 0 {
            phase = !phase;
        }
        rig.set_dword(IO1_CQ_DOORBELL, u32::from(head));
    }
    assert!(!phase, "the phase flipped once after the fourth entry");
}

#[test]
fn full_completion_queue_stops_servicing_until_the_host_moves_the_head() {
    let mut rig = Rig::enabled();
    rig.create_io_queues();
    // A 4-entry CQ holds 3 completions (head == tail means empty).
    for index in 0..3u16 {
        rig.mem_write(
            IO_SQ + u64::from(index) * SQE_BYTES as u64,
            &Sqe::new(0x02).nsid(1).raw(0x800 + index),
        );
    }
    rig.set_dword(IO1_SQ_DOORBELL, 3);
    assert_eq!(rig.service().completions, 3);
    rig.mem_write(
        IO_SQ + 3 * SQE_BYTES as u64,
        &Sqe::new(0x02).nsid(1).raw(0x803),
    );
    rig.set_dword(IO1_SQ_DOORBELL, 0);
    let report = rig.service();
    assert_eq!(
        (report.commands, report.completions),
        (0, 0),
        "CQ full: command stays queued"
    );
    // The host consumes entries; the command is then executed and completes in slot 3.
    rig.set_dword(IO1_CQ_DOORBELL, 3);
    assert!(rig.nvme.doorbell_pending());
    let report = rig.service();
    assert_eq!((report.commands, report.completions), (1, 1));
    let raw = rig.mem_read(IO_CQ + 3 * CQE_BYTES as u64, CQE_BYTES);
    let cqe = Cqe::parse(&raw.try_into().unwrap());
    assert_eq!((cqe.cid, cqe.sqhd, cqe.phase), (0x803, 0, true));
    // Entries 0..2 were never overwritten.
    let raw = rig.mem_read(IO_CQ, CQE_BYTES);
    assert_eq!(Cqe::parse(&raw.try_into().unwrap()).cid, 0x800);
}

#[test]
fn create_sq_without_its_cq_is_completion_queue_invalid() {
    let mut rig = Rig::enabled();
    let cqe = rig.admin(
        Sqe::new(OPC_CREATE_SQ)
            .prp(IO_SQ, 0)
            .cdw(1 | (3 << 16), 1 | (1 << 16)),
    );
    assert_eq!(cqe.status(), (1, 0x00));
    // Once the CQ exists, creation succeeds; the same ids are then taken.
    let cq = rig.admin(Sqe::new(OPC_CREATE_CQ).prp(IO_CQ, 0).cdw(1 | (3 << 16), 1));
    assert_eq!(cq.status(), (0, 0));
    let sq = rig.admin(
        Sqe::new(OPC_CREATE_SQ)
            .prp(IO_SQ, 0)
            .cdw(1 | (3 << 16), 1 | (1 << 16)),
    );
    assert_eq!(sq.status(), (0, 0));
    let again = rig.admin(Sqe::new(OPC_CREATE_CQ).prp(IO_CQ, 0).cdw(1 | (3 << 16), 1));
    assert_eq!(again.status(), (1, 0x01), "Invalid Queue Identifier");
}

#[test]
fn queue_creation_validates_identifier_size_and_contiguity() {
    let mut rig = Rig::enabled();
    let create_cq = |cdw10, cdw11, prp1| Sqe::new(OPC_CREATE_CQ).prp(prp1, 0).cdw(cdw10, cdw11);
    // Queue id 0 and ids above the offered count.
    assert_eq!(rig.admin(create_cq(3 << 16, 1, IO_CQ)).status(), (1, 0x01));
    assert_eq!(
        rig.admin(create_cq(5 | (3 << 16), 1, IO_CQ)).status(),
        (1, 0x01)
    );
    // Size: QSIZE 0 means one entry (below the minimum of two); 1024 is the maximum.
    assert_eq!(rig.admin(create_cq(1, 1, IO_CQ)).status(), (1, 0x02));
    assert_eq!(
        rig.admin(create_cq(1 | (1024 << 16), 1, IO_CQ)).status(),
        (1, 0x02)
    );
    // Not physically contiguous (PC = 0) is refused because CAP.CQR = 1.
    assert_eq!(
        rig.admin(create_cq(1 | (3 << 16), 0, IO_CQ)).status(),
        (0, 0x02)
    );
    // PRP1 must be page aligned.
    assert_eq!(
        rig.admin(create_cq(1 | (3 << 16), 1, IO_CQ + 0x100))
            .status(),
        (0, 0x02)
    );
    // Interrupt vectors other than 0 do not exist with pin-based interrupts.
    assert_eq!(
        rig.admin(create_cq(1 | (3 << 16), 1 | 0b10 | (1 << 16), IO_CQ))
            .status(),
        (1, 0x08)
    );
    // The largest legal queue is accepted.
    assert_eq!(
        rig.admin(create_cq(1 | (1023 << 16), 1, IO_CQ)).status(),
        (0, 0)
    );
}

#[test]
fn deleting_a_cq_that_a_sq_uses_is_invalid_queue_deletion() {
    let mut rig = Rig::enabled();
    rig.create_io_queues();
    let delete_cq = Sqe::new(OPC_DELETE_CQ).cdw(1, 0);
    assert_eq!(rig.admin(delete_cq).status(), (1, 0x0C));
    assert_eq!(
        rig.admin(Sqe::new(OPC_DELETE_SQ).cdw(1, 0)).status(),
        (0, 0)
    );
    assert_eq!(rig.admin(delete_cq).status(), (0, 0));
    // Deleted queues are gone: ids are invalid again, and can be reused.
    assert_eq!(
        rig.admin(Sqe::new(OPC_DELETE_SQ).cdw(1, 0)).status(),
        (1, 0x01)
    );
    assert_eq!(
        rig.admin(Sqe::new(OPC_DELETE_CQ).cdw(1, 0)).status(),
        (1, 0x01)
    );
    assert_eq!(
        rig.admin(Sqe::new(OPC_DELETE_CQ).cdw(0, 0)).status(),
        (1, 0x01),
        "admin CQ"
    );
    rig.create_io_queues();
}

#[test]
fn round_robin_visits_admin_and_io_queues_once_per_round() {
    let mut rig = rig();
    rig.nvme
        .attach_backend(Box::new(InMemoryBackend::new(8).unwrap()))
        .unwrap();
    rig.enable();
    assert_eq!(
        rig.admin(Sqe::new(OPC_SET_FEATURES).cdw(0x01, 0)).status(),
        (0, 0)
    );
    rig.create_io_queues();
    let sq2 = IO_SQ + 0x1000;
    let cq2 = IO_CQ + 0x1000;
    let qsize = 2 | (3 << 16);
    assert_eq!(
        rig.admin(Sqe::new(OPC_CREATE_CQ).prp(cq2, 0).cdw(qsize, 1))
            .status(),
        (0, 0)
    );
    assert_eq!(
        rig.admin(
            Sqe::new(OPC_CREATE_SQ)
                .prp(sq2, 0)
                .cdw(qsize, 1 | (2 << 16))
        )
        .status(),
        (0, 0)
    );

    let admin_cq = ACQ + u64::from(rig.cq_head) * CQE_BYTES as u64;
    for index in 0..2u16 {
        let admin_sqe = ASQ + u64::from(rig.sq_tail + index) * SQE_BYTES as u64;
        rig.mem_write(
            admin_sqe,
            &Sqe::new(OPC_GET_FEATURES).cdw(0x07, 0).raw(0x30 + index),
        );
        let offset = u64::from(index) * SQE_BYTES as u64;
        rig.mem_write(IO_SQ + offset, &Sqe::new(0x00).nsid(1).raw(0x40 + index));
        rig.mem_write(sq2 + offset, &Sqe::new(0x00).nsid(1).raw(0x50 + index));
    }
    rig.set_dword(ADMIN_SQ_DOORBELL, u32::from(rig.sq_tail + 2));
    rig.set_dword(IO1_SQ_DOORBELL, 2);
    rig.set_dword(IO1_SQ_DOORBELL + 8, 2);

    let mut committed = Vec::new();
    let report = rig
        .nvme
        .service(&mut rig.bus, |range| committed.push(range.start().get()));
    let cqe_bytes = CQE_BYTES as u64;
    assert_eq!((report.commands, report.completions), (6, 6));
    assert_eq!(
        committed,
        [
            admin_cq,
            IO_CQ,
            cq2,
            admin_cq + cqe_bytes,
            IO_CQ + cqe_bytes,
            cq2 + cqe_bytes
        ]
    );
    for (address, cid) in committed
        .into_iter()
        .zip([0x30, 0x40, 0x50, 0x31, 0x41, 0x51])
    {
        let raw = rig.mem_read(address, CQE_BYTES).try_into().unwrap();
        let completion = Cqe::parse(&raw);
        assert_eq!((completion.cid, completion.status()), (cid, (0, 0)));
    }
}

#[test]
fn delete_sq_services_tail_submitted_io_before_posting_its_admin_completion() {
    let mut rig = Rig::enabled();
    rig.create_io_queues();

    let io_cid = rig.io_queue(Sqe::new(OPC_FLUSH).nsid(1));
    let admin_cid = rig.next_cid;
    rig.next_cid += 1;
    let admin_address = ACQ + u64::from(rig.cq_head) * CQE_BYTES as u64;
    let sqe_address = ASQ + u64::from(rig.sq_tail) * SQE_BYTES as u64;
    rig.mem_write(
        sqe_address,
        &Sqe::new(OPC_DELETE_SQ).cdw(1, 0).raw(admin_cid),
    );
    rig.sq_tail = (rig.sq_tail + 1) % ADMIN_ENTRIES;
    rig.set_dword(ADMIN_SQ_DOORBELL, u32::from(rig.sq_tail));

    let mut committed = Vec::new();
    let report = rig
        .nvme
        .service(&mut rig.bus, |range| committed.push(range.start().get()));
    assert_eq!((report.commands, report.completions), (2, 2));
    assert_eq!(committed, [IO_CQ, admin_address]);

    let io_cqe = rig.io_poll().expect("submitted I/O command completed");
    assert_eq!((io_cqe.cid, io_cqe.sqid), (io_cid, 1));
    assert_eq!(io_cqe.status(), (0, 0x82), "Namespace Not Ready");
    let admin_cqe = rig.poll_admin().expect("Delete SQ completed");
    assert_eq!((admin_cqe.cid, admin_cqe.sqid), (admin_cid, 0));
    assert_eq!(admin_cqe.status(), (0, 0));
    assert_eq!(
        rig.admin(Sqe::new(OPC_DELETE_CQ).cdw(1, 0)).status(),
        (0, 0),
        "Delete SQ removed the queue only after its submitted command completed"
    );
}

#[test]
fn delete_sq_aborts_tail_submitted_commands_when_the_cq_lacks_room() {
    let mut rig = rig();
    let disk = SharedBackend::new(DISK_SECTORS);
    rig.nvme.attach_backend(Box::new(disk.clone())).unwrap();
    rig.enable();
    rig.create_io_queues();

    let existing_cid = rig.io_queue(Sqe::new(OPC_FLUSH).nsid(1));
    rig.service();
    assert_eq!(rig.io_cq_entry(0).cid, existing_cid);
    let payload = pattern(512, 0xA7);
    rig.mem_write(BUF_A, &payload);
    for lba in 0..3 {
        rig.io_queue(Sqe::new(OPC_WRITE).nsid(1).prp(BUF_A, 0).rw(lba, 0));
    }

    let deleted = rig.admin(Sqe::new(OPC_DELETE_SQ).cdw(1, 0));
    assert_eq!(deleted.status(), (0, 0));
    assert_eq!(
        disk.bytes(0, 3),
        vec![0; 3 * 512],
        "implicit abort has no I/O side effect"
    );
    assert_eq!(rig.io_poll().unwrap().cid, existing_cid);
    assert!(
        rig.io_poll().is_none(),
        "aborted SQ entries have no I/O CQEs"
    );
    assert_eq!(
        rig.admin(Sqe::new(OPC_DELETE_CQ).cdw(1, 0)).status(),
        (0, 0),
        "the SQ is deleted successfully after implicit abort"
    );
}

#[test]
fn fatal_io_cq_dma_failure_stops_delete_sq_before_later_side_effects_or_admin_cqe() {
    let mut rig = rig();
    let disk = SharedBackend::new(DISK_SECTORS);
    rig.nvme.attach_backend(Box::new(disk.clone())).unwrap();
    rig.enable();
    let invalid_cq = RAM_BYTES + 0x1000;
    assert_eq!(
        rig.admin(
            Sqe::new(OPC_CREATE_CQ)
                .prp(invalid_cq, 0)
                .cdw(1 | (3 << 16), 1)
        )
        .status(),
        (0, 0)
    );
    assert_eq!(
        rig.admin(
            Sqe::new(OPC_CREATE_SQ)
                .prp(IO_SQ, 0)
                .cdw(1 | (3 << 16), 1 | (1 << 16))
        )
        .status(),
        (0, 0)
    );
    let first = pattern(512, 0x31);
    let second = pattern(512, 0x92);
    rig.mem_write(BUF_A, &first);
    rig.mem_write(BUF_B, &second);
    rig.io_queue(Sqe::new(OPC_WRITE).nsid(1).prp(BUF_A, 0).rw(0, 0));
    rig.io_queue(Sqe::new(OPC_WRITE).nsid(1).prp(BUF_B, 0).rw(1, 0));
    let admin_cqe_address = ACQ + u64::from(rig.cq_head) * CQE_BYTES as u64;
    let admin_cid = rig.next_cid;
    let admin_sqe_address = ASQ + u64::from(rig.sq_tail) * SQE_BYTES as u64;
    rig.mem_write(
        admin_sqe_address,
        &Sqe::new(OPC_DELETE_SQ).cdw(1, 0).raw(admin_cid),
    );
    rig.sq_tail = (rig.sq_tail + 1) % ADMIN_ENTRIES;
    rig.set_dword(ADMIN_SQ_DOORBELL, u32::from(rig.sq_tail));

    rig.service();
    assert_eq!(rig.dword(0x1C) & 0b11, 0b11, "CQ DMA failure sets CFS");
    assert_eq!(
        disk.bytes(0, 1),
        first,
        "first command executed before CQ write failed"
    );
    assert_eq!(
        disk.bytes(1, 1),
        vec![0; 512],
        "later commands stop after fatal CFS"
    );
    let admin_cqe = Cqe::parse(
        &rig.mem_read(admin_cqe_address, CQE_BYTES)
            .try_into()
            .unwrap(),
    );
    assert_ne!(
        admin_cqe.phase, rig.cq_phase,
        "Delete SQ must not post an admin CQE after CFS"
    );
}

#[test]
fn controller_scoped_admin_commands_reject_nonzero_nsid() {
    let mut rig = Rig::enabled();
    rig.create_io_queues();

    for command in [
        Sqe::new(OPC_CREATE_CQ)
            .nsid(1)
            .prp(IO_CQ, 0)
            .cdw(1 | (3 << 16), 1),
        Sqe::new(OPC_CREATE_SQ)
            .nsid(1)
            .prp(IO_SQ, 0)
            .cdw(1 | (3 << 16), 1 | (1 << 16)),
        Sqe::new(OPC_DELETE_CQ).nsid(1).cdw(1, 0),
        Sqe::new(OPC_DELETE_SQ).nsid(1).cdw(1, 0),
        Sqe::new(OPC_ABORT).nsid(1).cdw(0x1234 << 16, 0),
        Sqe::new(OPC_AER).nsid(1),
    ] {
        assert_eq!(
            rig.admin(command).status(),
            (0, 0x02),
            "opcode {:#04x}",
            command.opcode
        );
    }

    let controller_identify = rig.identify(1, 1).0;
    assert_eq!(
        controller_identify.status(),
        (0, 0x02),
        "Identify Controller"
    );

    // These implemented feature IDs are controller-scoped. Error Recovery
    // remains namespace-scoped and is validated separately.
    for fid in [0x01, 0x02, 0x04, 0x07, 0x08, 0x09, 0x0A, 0x0B] {
        assert_eq!(
            rig.admin(Sqe::new(OPC_SET_FEATURES).nsid(1).cdw(fid, 0))
                .status(),
            (0, 0x02),
            "Set Features FID {fid:#04x}"
        );
        assert_eq!(
            rig.admin(Sqe::new(OPC_GET_FEATURES).nsid(1).cdw(fid, 0))
                .status(),
            (0, 0x02),
            "Get Features FID {fid:#04x}"
        );
    }
    assert_eq!(
        rig.admin(Sqe::new(OPC_SET_FEATURES).nsid(9).cdw(0x05, 0))
            .status(),
        (0, 0x0B),
        "Error Recovery retains namespace validation"
    );
}

// ---------------------------------------------------------------- features

#[test]
fn number_of_queues_is_reported_and_can_be_lowered_before_queues_exist() {
    let mut rig = Rig::enabled();
    let get = Sqe::new(OPC_GET_FEATURES).cdw(0x07, 0);
    let cqe = rig.admin(get);
    assert_eq!(cqe.status(), (0, 0));
    // NSQA and NCQA, 0's based: four I/O queue pairs.
    assert_eq!(cqe.dw0, 3 | (3 << 16));
    // Ask for more than offered: the controller grants what it has.
    let set = rig.admin(Sqe::new(OPC_SET_FEATURES).cdw(0x07, 63 | (63 << 16)));
    assert_eq!((set.status(), set.dw0), ((0, 0), 3 | (3 << 16)));
    let set = rig.admin(Sqe::new(OPC_SET_FEATURES).cdw(0x07, 1 | (2 << 16)));
    assert_eq!((set.status(), set.dw0), ((0, 0), 1 | (2 << 16)));
    assert_eq!(rig.admin(get).dw0, 1 | (2 << 16));
    // Queue ids above the granted count are refused.
    let cq3 = Sqe::new(OPC_CREATE_CQ).prp(IO_CQ, 0).cdw(4 | (3 << 16), 1);
    assert_eq!(rig.admin(cq3).status(), (1, 0x01));
    let cq3 = Sqe::new(OPC_CREATE_CQ).prp(IO_CQ, 0).cdw(3 | (3 << 16), 1);
    assert_eq!(rig.admin(cq3).status(), (0, 0));
    // Once an I/O queue exists the number cannot change.
    let late = rig.admin(Sqe::new(OPC_SET_FEATURES).cdw(0x07, 0));
    assert_eq!(late.status(), (0, 0x0C), "Command Sequence Error");
    // 0xFFFF is reserved.
    let mut fresh = Rig::enabled();
    let bad = fresh.admin(Sqe::new(OPC_SET_FEATURES).cdw(0x07, 0xFFFF));
    assert_eq!(bad.status(), (0, 0x02));
}

#[test]
fn mandatory_features_round_trip_and_unsupported_ones_are_invalid_field() {
    let mut rig = Rig::enabled();
    let set = |rig: &mut Rig, fid: u32, value: u32| {
        rig.admin(Sqe::new(OPC_SET_FEATURES).nsid(0).cdw(fid, value))
    };
    let get = |rig: &mut Rig, fid: u32, value: u32| {
        rig.admin(Sqe::new(OPC_GET_FEATURES).nsid(0).cdw(fid, value))
    };
    // Arbitration (01h): reserved bits are dropped.
    assert_eq!(get(&mut rig, 0x01, 0).dw0, 7);
    assert_eq!(set(&mut rig, 0x01, 0x0302_0101).status(), (0, 0));
    assert_eq!(get(&mut rig, 0x01, 0).dw0, 0x0302_0101);
    // Power Management (02h): one power state.
    assert_eq!(set(&mut rig, 0x02, 0).status(), (0, 0));
    assert_eq!(set(&mut rig, 0x02, 1).status(), (0, 0x02));
    assert_eq!(get(&mut rig, 0x02, 0).dw0, 0);
    // Temperature Threshold (04h): composite sensor, over and under.
    assert_eq!(get(&mut rig, 0x04, 0).dw0, 343);
    assert_eq!(set(&mut rig, 0x04, 350).status(), (0, 0));
    assert_eq!(set(&mut rig, 0x04, (1 << 20) | 280).status(), (0, 0));
    assert_eq!(get(&mut rig, 0x04, 0).dw0, 350);
    assert_eq!(get(&mut rig, 0x04, 1 << 20).dw0, 280);
    assert_eq!(
        set(&mut rig, 0x04, (1 << 16) | 300).status(),
        (0, 0x02),
        "sensor 1 absent"
    );
    // Error Recovery (05h): TLER, no DULBE.
    assert_eq!(set(&mut rig, 0x05, 50).status(), (0, 0));
    assert_eq!(get(&mut rig, 0x05, 0).dw0, 50);
    assert_eq!(set(&mut rig, 0x05, 1 << 16).status(), (0, 0x02));
    let bad_ns = rig.admin(Sqe::new(OPC_SET_FEATURES).nsid(9).cdw(0x05, 0));
    assert_eq!(bad_ns.status(), (0, 0x0B));
    // Interrupt Coalescing (08h) and Interrupt Vector Configuration (09h).
    assert_eq!(set(&mut rig, 0x08, 0x0A05).status(), (0, 0));
    assert_eq!(get(&mut rig, 0x08, 0).dw0, 0x0A05);
    assert_eq!(set(&mut rig, 0x09, 1 << 16).status(), (0, 0));
    assert_eq!(get(&mut rig, 0x09, 0).dw0, 1 << 16);
    assert_eq!(
        set(&mut rig, 0x09, 1).status(),
        (0, 0x02),
        "only vector 0 exists"
    );
    // Write Atomicity Normal (0Ah) and Asynchronous Event Configuration (0Bh).
    assert_eq!(set(&mut rig, 0x0A, 1).status(), (0, 0));
    assert_eq!(get(&mut rig, 0x0A, 0).dw0, 1);
    assert_eq!(set(&mut rig, 0x0B, 0x1F).status(), (0, 0));
    assert_eq!(get(&mut rig, 0x0B, 0).dw0, 0x1F);
    assert_eq!(set(&mut rig, 0x0B, 0x100).status(), (0, 0x02), "OAES = 0");
    // Not implemented: Volatile Write Cache (06h, VWC = 0), LBA Range Type (03h), APST (0Ch).
    for fid in [0x03, 0x06, 0x0C, 0x80, 0xC0] {
        assert_eq!(
            set(&mut rig, fid, 0).status(),
            (0, 0x02),
            "set fid {fid:#x}"
        );
        assert_eq!(
            get(&mut rig, fid, 0).status(),
            (0, 0x02),
            "get fid {fid:#x}"
        );
    }
}

#[test]
fn get_features_select_and_set_features_save_are_limited_to_current_and_default() {
    let mut rig = Rig::enabled();
    rig.admin(Sqe::new(OPC_SET_FEATURES).cdw(0x08, 0x0A05));
    let current = rig.admin(Sqe::new(OPC_GET_FEATURES).cdw(0x08, 0));
    let default = rig.admin(Sqe::new(OPC_GET_FEATURES).cdw(0x08 | (1 << 8), 0));
    assert_eq!((current.dw0, default.dw0), (0x0A05, 0));
    for select in [2u32, 3] {
        let cqe = rig.admin(Sqe::new(OPC_GET_FEATURES).cdw(0x08 | (select << 8), 0));
        assert_eq!(cqe.status(), (0, 0x02), "select {select}");
    }
    let save = rig.admin(Sqe::new(OPC_SET_FEATURES).cdw(0x08 | (1 << 31), 1));
    assert_eq!(save.status(), (0, 0x02), "nothing is persistent");
}

#[test]
fn features_return_to_their_defaults_after_a_controller_reset() {
    let mut rig = Rig::enabled();
    rig.admin(Sqe::new(OPC_SET_FEATURES).cdw(0x08, 0x0A05));
    rig.admin(Sqe::new(OPC_SET_FEATURES).cdw(0x07, 0));
    rig.set_dword(0x14, 0);
    rig.sq_tail = 0;
    rig.cq_head = 0;
    rig.cq_phase = true;
    rig.mem_write(ACQ, &[0u8; CQE_BYTES * 2]);
    rig.enable();
    assert_eq!(rig.admin(Sqe::new(OPC_GET_FEATURES).cdw(0x08, 0)).dw0, 0);
    assert_eq!(
        rig.admin(Sqe::new(OPC_GET_FEATURES).cdw(0x07, 0)).dw0,
        3 | (3 << 16)
    );
}

// ---------------------------------------------------------------- log pages

#[test]
fn error_information_log_records_failed_commands_newest_first() {
    let mut rig = Rig::enabled();
    let (_, page) = rig.log_page(0x01, 4096, 0, true);
    assert!(
        page.iter().all(|&b| b == 0),
        "no errors yet: all entries unused"
    );
    let (cid_a, a) = rig.admin_try(Sqe::new(0x7F)); // invalid opcode
    let (cid_b, b) = rig.admin_try(Sqe::new(OPC_IDENTIFY).nsid(7).prp(DATA, 0).cdw(0, 0));
    let a = a.unwrap();
    let b = b.unwrap();
    assert_eq!(a.status(), (0, 0x01));
    assert_eq!(b.status(), (0, 0x0B));
    assert!(a.more && b.more);
    let (cqe, page) = rig.log_page(0x01, 4096, 0, true);
    assert_eq!(cqe.status(), (0, 0));
    assert!(!cqe.more);
    // Entry 0 is the newest error (Identify with NSID 7), entry 1 the opcode.
    assert_eq!(u64_at(&page, 0), 2, "Error Count");
    assert_eq!(u16_at(&page, 8), 0, "SQID");
    assert_eq!(u16_at(&page, 10), cid_b, "CID");
    let status = u16_at(&page, 12);
    assert_eq!((status >> 1) & 0xFF, 0x0B, "SC");
    assert_eq!((status >> 9) & 0x7, 0, "SCT");
    assert_eq!((status >> 14) & 1, 1, "M");
    assert_eq!(status & 1, u16::from(b.phase), "P");
    assert_eq!(status >> 15, 1, "DNR");
    assert_eq!(u16_at(&page, 14), 4, "NSID starts at byte 4, bit 0");
    assert_eq!(u32_at(&page, 24), 7, "NSID of the failed command");
    assert_eq!(u64_at(&page, 64), 1);
    assert_eq!(u16_at(&page, 64 + 10), cid_a);
    assert_eq!(u32_at(&page, 64 + 24), 0xFFFF_FFFF);
    assert!(page[128..].iter().all(|&b| b == 0));
    // A short read returns the prefix.
    let (_, short) = rig.log_page(0x01, 64, 0, true);
    assert_eq!(short, page[..64].to_vec());
}

#[test]
fn error_information_log_locates_invalid_command_parameters() {
    let mut rig = Rig::enabled();
    let cases = [
        (Sqe::new(OPC_IDENTIFY).cdw(0x77, 0), (0, 0x02), 40), // CNS
        (Sqe::new(OPC_IDENTIFY).cdw(6, 2 << 24), (0, 0x02), 47), // CSI
        (Sqe::new(OPC_IDENTIFY).cdw(1, 0).psdt(1), (0, 0x02), 0x0601), // PSDT
        (Sqe::new(OPC_CREATE_CQ).cdw(1, 1), (1, 0x02), 42),   // QSIZE
        (
            Sqe::new(OPC_SET_FEATURES).cdw(1 | (1 << 31), 0),
            (0, 0x02),
            0x072B,
        ), // SV
        (
            Sqe::new(OPC_IDENTIFY).prp(DATA + 2, 0).cdw(1, 0),
            (0, 0x02),
            24,
        ), // PRP1
        (Sqe::new(OPC_SET_FEATURES).cdw(0x0B, 0x101), (0, 0x02), 45), // AEC bit 8, not bit 0
    ];
    for (sqe, status, location) in cases {
        let cqe = rig.admin(sqe);
        assert_eq!(cqe.status(), status);
        assert!(cqe.more);
        let (_, entry) = rig.log_page(0x01, 64, 0, true);
        assert_eq!(u16_at(&entry, 14), location);
        assert_eq!(u64_at(&entry, 16), 0, "admin error has no LBA");
    }
}

#[test]
fn error_information_log_reports_the_first_invalid_lba() {
    let (mut rig, _) = Rig::with_disk();
    for (start, nlb, location, lba) in [
        (DISK_SECTORS - 1, 1, 48, DISK_SECTORS), // NLB extends past NSZE
        (DISK_SECTORS + 7, 0, 40, DISK_SECTORS + 7), // SLBA outside the namespace
        (u64::MAX, 1, 40, u64::MAX),             // overflowing range
    ] {
        let cqe = rig.io(Sqe::new(OPC_READ).nsid(1).prp(BUF_A, 0).rw(start, nlb));
        assert_eq!(cqe.status(), (0, 0x80));
        assert!(cqe.more);
        let (_, entry) = rig.log_page(0x01, 64, 0, true);
        assert_eq!(u16_at(&entry, 8), 1, "I/O SQID");
        assert_eq!(u16_at(&entry, 14), location);
        assert_eq!(u64_at(&entry, 16), lba);
    }

    let cqe = rig.io(Sqe::new(OPC_WRITE).nsid(1).prp(BUF_A, 0).rw(5, 0).cdw13(7));
    assert_eq!(cqe.status(), (0, 0x02));
    let (_, entry) = rig.log_page(0x01, 64, 0, true);
    assert_eq!(u16_at(&entry, 14), 52, "DSM.AF starts at byte 52, bit 0");
    assert_eq!(u64_at(&entry, 16), 0, "invalid hint has no failed LBA");
}

#[test]
fn controller_reset_clears_error_log_entries_but_keeps_the_counts() {
    let mut rig = Rig::enabled();
    assert!(rig.admin(Sqe::new(0x7F)).more);
    assert_eq!(u64_at(&rig.log_page(0x01, 64, 0, true).1, 0), 1);

    rig.set_dword(0x14, 0);
    rig.sq_tail = 0;
    rig.cq_head = 0;
    rig.cq_phase = true;
    rig.mem_write(ACQ, &[0; CQE_BYTES * 2]);
    rig.enable();

    let (_, log) = rig.log_page(0x01, 4096, 0, true);
    assert!(log.iter().all(|byte| *byte == 0));
    let (_, smart) = rig.log_page(0x02, 512, 0, true);
    assert_eq!(u64_at(&smart, 176), 1);
    let (cid, completion) = rig.admin_try(Sqe::new(0x7F));
    assert!(completion.unwrap().more);
    let (_, log) = rig.log_page(0x01, 128, 0, true);
    assert_eq!(u64_at(&log, 0), 2);
    assert_eq!(u16_at(&log, 10), cid);
    assert!(log[64..].iter().all(|byte| *byte == 0));
    let (_, smart) = rig.log_page(0x02, 512, 0, true);
    assert_eq!(u64_at(&smart, 176), 2);
}

#[test]
fn smart_health_log_is_a_512_byte_structure_with_live_values() {
    let mut rig = Rig::enabled();
    let (cqe, page) = rig.log_page(0x02, 512, 0xFFFF_FFFF, true);
    assert_eq!(cqe.status(), (0, 0));
    assert_eq!(page[0], 0, "no critical warning");
    assert_eq!(u16_at(&page, 1), 300, "composite temperature in kelvin");
    assert_eq!(page[3], 100, "available spare");
    assert_eq!(page[4], 10, "available spare threshold");
    assert_eq!(page[5], 0, "percentage used");
    assert_eq!(u64_at(&page, 112), 1, "power cycles");
    assert_eq!(u64_at(&page, 176), 0, "error log entries");
    for field in [32, 48, 64, 80, 96, 128, 144, 160] {
        assert_eq!(u64_at(&page, field), 0, "no I/O performed: field {field}");
    }
    // The error count follows the Error Information log.
    rig.admin(Sqe::new(0x7F));
    let (_, page) = rig.log_page(0x02, 512, 0, true);
    assert_eq!(u64_at(&page, 176), 1);
    assert!(page[216..].iter().all(|&b| b == 0));
    // Offsets and namespace rules.
    rig.mem_write(DATA, &[0xAA; 8]);
    let at_offset = Sqe::new(OPC_GET_LOG_PAGE)
        .prp(DATA, 0)
        .cdw(0x02 | (1 << 16), 0)
        .with_offset(112);
    assert_eq!(rig.admin(at_offset).status(), (0, 0));
    let power_cycles = rig.mem_read(DATA, 8);
    assert_eq!(
        u64::from_le_bytes(power_cycles.try_into().unwrap()),
        1,
        "LPO selects power cycles"
    );
    let (cqe, _) = rig.log_page(0x02, 512, 1, true);
    assert_eq!(
        cqe.status(),
        (0, 0x02),
        "LPA bit 0 clear: controller-wide only"
    );
}

#[test]
fn firmware_slot_log_names_the_active_revision() {
    let mut rig = Rig::enabled();
    let (cqe, page) = rig.log_page(0x03, 512, 0, true);
    assert_eq!(cqe.status(), (0, 0));
    assert_eq!(page[0], 0x01, "AFI: slot 1 active");
    assert_eq!(&page[8..16], b"0.1.0   ");
    assert!(page[1..8].iter().all(|&b| b == 0));
    assert!(page[16..].iter().all(|&b| b == 0), "slots 2-7 empty");
}

#[test]
fn log_discovery_reports_supported_logs_commands_and_features() {
    let mut rig = Rig::enabled();
    let (cqe, logs) = rig.log_page(0x00, 1024, 0, false);
    assert_eq!(cqe.status(), (0, 0));
    for lid in 0..256 {
        let supported = matches!(lid, 0x00..=0x03 | 0x05 | 0x12);
        assert_eq!(u32_at(&logs, lid * 4), u32::from(supported), "LID {lid:#x}");
    }

    let (cqe, commands) = rig.log_page(0x05, 4096, u32::MAX, false);
    assert_eq!(cqe.status(), (0, 0));
    for opcode in 0..256 {
        let admin = matches!(opcode, 0x00..=0x02 | 0x04..=0x06 | 0x08..=0x0A | 0x0C);
        assert_eq!(u32_at(&commands, opcode * 4), u32::from(admin));
        let io_effects = match opcode {
            0x00 | 0x02 => 1,
            0x01 => 3,
            _ => 0,
        };
        assert_eq!(u32_at(&commands, 1024 + opcode * 4), io_effects);
    }
    assert!(commands[2048..].iter().all(|&byte| byte == 0));

    let (cqe, features) = rig.log_page(0x12, 1024, 0, false);
    assert_eq!(cqe.status(), (0, 0));
    for fid in 0..256 {
        let effects = match fid {
            0x05 => 1 | (1 << 20), // Error Recovery has namespace scope.
            0x01 | 0x02 | 0x04 | 0x07..=0x0B => 1 | (1 << 21),
            _ => 0,
        };
        assert_eq!(u32_at(&features, fid * 4), effects, "FID {fid:#x}");
    }
}

#[test]
fn discovery_logs_are_controller_scoped_and_use_byte_offsets() {
    let mut rig = Rig::enabled();
    for (lid, offset, entry) in [
        (0x00, 0x12 * 4, 1),
        (0x05, 1028, 3),
        (0x12, 0x05 * 4, 0x100001),
    ] {
        let request = Sqe::new(OPC_GET_LOG_PAGE)
            .prp(DATA, 0)
            .cdw(lid, 0)
            .with_offset(offset);
        assert_eq!(rig.admin(request.nsid(1)).status(), (0, 0x02));
        assert_eq!(rig.admin(request.cdw14(1 << 23)).status(), (0, 0x02));
        assert_eq!(rig.admin(request.cdw14(1)).status(), (0, 0x02));
        // CSI has no effect when CC.CSS selects the NVM command set directly.
        rig.mem_write(DATA, &[0xAA; 8]);
        assert_eq!(rig.admin(request.cdw14(0xFF << 24)).status(), (0, 0));
        let output = rig.mem_read(DATA, 8);
        assert_eq!(u32_at(&output, 0), entry);
        assert_eq!(output[4..], [0xAA; 4]);
    }
}

#[test]
fn discovery_log_allows_an_oversized_transfer_within_mdts() {
    let mut rig = Rig::enabled();
    rig.mem_write(DATA + 4096, &[0xAA; 8]);
    let request = Sqe::new(OPC_GET_LOG_PAGE)
        .prp(DATA, DATA + 4096)
        .cdw(0x05 | (1024 << 16), 0);
    assert_eq!(rig.admin(request).status(), (0, 0));
    assert_eq!(u32_at(&rig.mem_read(DATA, 8), 0), 1);
    assert_eq!(
        rig.mem_read(DATA + 4096, 8),
        [0, 0, 0, 0, 0xAA, 0xAA, 0xAA, 0xAA]
    );
    assert_eq!(rig.admin(request.with_offset(4100)).status(), (0, 0x02));
    assert_eq!(rig.admin(request.cdw(0x05, 4)).status(), (0, 0x02));
}

#[test]
fn log_pages_check_supported_id_scope_and_offset() {
    let mut rig = Rig::enabled();
    let (cqe, _) = rig.log_page(0x7F, 512, 0, true);
    assert_eq!(cqe.status(), (1, 0x09), "Invalid Log Page");
    let (cqe, _) = rig.log_page(0x01, 64, 1, true);
    assert_eq!(cqe.status(), (0, 0x02));
    let (cqe, page) = rig.log_page(0x02, 1024, 0, true);
    assert_eq!(cqe.status(), (0, 0));
    assert_eq!(u16_at(&page, 1), 300);
    assert!(page[512..].iter().all(|&byte| byte == 0));
    // An offset past the end or not aligned to a dword is invalid.
    let long = Sqe::new(OPC_GET_LOG_PAGE)
        .prp(DATA, 0)
        .cdw(0x02 | (1 << 16), 0);
    assert_eq!(rig.admin(long.with_offset(516)).status(), (0, 0x02));
    assert_eq!(rig.admin(long.with_offset(2)).status(), (0, 0x02));
}

// ---------------------------------------------------------------- AER, abort

#[test]
fn async_event_request_is_accepted_and_stays_outstanding() {
    let mut rig = Rig::enabled();
    let (_, none) = rig.admin_try(Sqe::new(OPC_AER));
    assert!(none.is_none(), "no completion without an event");
    // The command was consumed: SQHD advanced and later commands still complete.
    let cqe = rig.admin(Sqe::new(OPC_GET_FEATURES).cdw(0x07, 0));
    assert_eq!(cqe.sqhd, 2);
    // AERL = 3: four may be outstanding, the fifth is refused.
    for _ in 0..3 {
        assert!(rig.admin_try(Sqe::new(OPC_AER)).1.is_none());
    }
    let limit = rig.admin(Sqe::new(OPC_AER));
    assert_eq!(
        limit.status(),
        (1, 0x05),
        "Asynchronous Event Request Limit Exceeded"
    );
}

#[test]
fn async_event_completes_with_event_type_info_and_log_page() {
    let mut rig = Rig::enabled();
    let (aer, _) = rig.admin_try(Sqe::new(OPC_AER));
    rig.set_dword(ADMIN_SQ_DOORBELL, 0xFFFF);
    assert!(rig.nvme.doorbell_pending());
    assert_eq!(rig.service().completions, 1);
    let event = rig.poll_admin().expect("event completion");
    assert_eq!(event.cid, aer);
    // Type 0 (error status), info 1 (invalid doorbell write value), log page 1.
    assert_eq!(event.dw0, 0x0001_0100);
    assert_eq!(event.status(), (0, 0));
    // A second event of the same type stays masked until the log page is read
    // with RAE = 0; a queued AER then waits again.
    let (second, _) = rig.admin_try(Sqe::new(OPC_AER));
    rig.set_dword(ADMIN_SQ_DOORBELL, 0xFFFF);
    rig.service();
    assert!(rig.poll_admin().is_none(), "masked");
    rig.log_page(0x01, 64, 0, false);
    rig.set_dword(ADMIN_SQ_DOORBELL, 0xFFFF);
    rig.service();
    let again = rig.poll_admin().expect("unmasked event");
    assert_eq!((again.cid, again.dw0), (second, 0x0001_0100));
}

#[test]
fn an_event_that_happens_first_completes_the_next_aer_at_once() {
    let mut rig = Rig::enabled();
    rig.set_dword(ADMIN_CQ_DOORBELL, 0xFFFF);
    let (cid, cqe) = rig.admin_try(Sqe::new(OPC_AER));
    let cqe = cqe.expect("queued event completes the request");
    assert_eq!((cqe.cid, cqe.dw0), (cid, 0x0001_0100));
}

#[test]
fn composite_temperature_threshold_updates_smart_and_reports_enabled_events() {
    let mut rig = Rig::enabled();
    let (_, page) = rig.log_page(0x02, 512, 0, true);
    assert_eq!((page[0], u16_at(&page, 1)), (0, 300));

    let (first, pending) = rig.admin_try(Sqe::new(OPC_AER));
    assert!(pending.is_none());
    let set_all = (0xF << 16) | 300;
    assert_eq!(
        rig.admin(Sqe::new(OPC_SET_FEATURES).cdw(4, set_all))
            .status(),
        (0, 0)
    );
    let (_, page) = rig.log_page(0x02, 512, 0, true);
    assert_eq!(page[0], 2, "temperature equals over threshold");
    assert!(
        rig.poll_admin().is_none(),
        "notification disabled by default"
    );
    assert_eq!(rig.admin(Sqe::new(OPC_GET_FEATURES).cdw(4, 0)).dw0, 300);
    assert_eq!(
        rig.admin(Sqe::new(OPC_GET_FEATURES).cdw(4, 0xF << 16))
            .status(),
        (0, 0x02),
        "all-sensors selector is Set-only"
    );
    let hysteresis = (1 << 22) | 343;
    assert_eq!(
        rig.admin(Sqe::new(OPC_SET_FEATURES).cdw(4, hysteresis))
            .status(),
        (0, 0x02),
        "hysteresis is not advertised"
    );

    rig.admin(Sqe::new(OPC_SET_FEATURES).cdw(0x0B, 2));
    let event = rig.poll_admin().expect("enabled temperature event");
    assert_eq!(
        (event.cid, event.dw0, event.status()),
        (first, 0x0002_0101, (0, 0))
    );
    rig.admin(Sqe::new(OPC_SET_FEATURES).cdw(4, 343));
    let (_, page) = rig.log_page(0x02, 512, 0, false);
    assert_eq!(page[0], 0, "warning cleared after restoring default");

    let (second, pending) = rig.admin_try(Sqe::new(OPC_AER));
    assert!(pending.is_none());
    rig.admin(Sqe::new(OPC_SET_FEATURES).cdw(4, (1 << 20) | 300));
    let event = rig.poll_admin().expect("under threshold event");
    assert_eq!((event.cid, event.dw0), (second, 0x0002_0101));
    let (_, page) = rig.log_page(0x02, 512, 0, true);
    assert_eq!(page[0], 2, "temperature equals under threshold");
}

#[test]
fn log_acknowledgement_clears_only_the_matching_pending_event() {
    let mut rig = Rig::enabled();
    rig.admin(Sqe::new(OPC_SET_FEATURES).cdw(0x0B, 2));
    rig.admin(Sqe::new(OPC_SET_FEATURES).cdw(4, 300)); // pending SMART
    rig.set_dword(ADMIN_CQ_DOORBELL, 0xFFFF); // pending Error
    rig.log_page(0x03, 512, 0, false); // firmware-slot log does not own either event
    rig.log_page(0x02, 512, 0, true); // keep the SMART event
    rig.log_page(0x01, 64, 0, false); // clear the Error event before requesting it

    let event = rig.admin(Sqe::new(OPC_AER));
    assert_eq!(event.dw0, 0x0002_0101);
    rig.admin(Sqe::new(OPC_SET_FEATURES).cdw(4, 343));
    rig.log_page(0x02, 512, 0, false); // acknowledge the first SMART event
    rig.admin(Sqe::new(OPC_SET_FEATURES).cdw(4, 300)); // second pending SMART
    let (_, page) = rig.log_page(0x02, 512, 0, false); // clear before requesting it
    assert_eq!(
        page[0], 2,
        "acknowledgement does not change the temperature warning"
    );
    assert!(rig.admin_try(Sqe::new(OPC_AER)).1.is_none());
}

#[test]
fn abort_reports_the_target_as_not_aborted() {
    let mut rig = Rig::enabled();
    // Abort targets (SQID 0, CID 0x1234); it has completed or never existed.
    let cqe = rig.admin(Sqe::new(OPC_ABORT).cdw(0x1234 << 16, 0));
    assert_eq!(cqe.status(), (0, 0));
    assert_eq!(cqe.dw0 & 1, 1, "command not aborted");
    // An unknown submission queue is an invalid field.
    let cqe = rig.admin(Sqe::new(OPC_ABORT).cdw(3, 0));
    assert_eq!(cqe.status(), (0, 0x02));
    let cqe = rig.admin(Sqe::new(OPC_ABORT).cdw(0x40, 0));
    assert_eq!(cqe.status(), (0, 0x02));
}

#[test]
fn commands_the_controller_does_not_implement_are_invalid_opcodes() {
    let mut rig = Rig::enabled();
    for opcode in [
        0x03, 0x0D, 0x10, 0x11, 0x14, 0x15, 0x18, 0x7C, 0x80, 0x81, 0x84, 0xC0, 0xFF,
    ] {
        let cqe = rig.admin(Sqe::new(opcode));
        assert_eq!(cqe.status(), (0, 0x01), "admin opcode {opcode:#x}");
        assert!(cqe.dnr);
    }
    let mut raw = Sqe::new(OPC_IDENTIFY).prp(DATA, 0).cdw(1, 0).raw(0x55);
    raw[1] |= 0x01; // FUSE = first command
    rig.mem_write(ASQ + u64::from(rig.sq_tail) * SQE_BYTES as u64, &raw);
    rig.sq_tail += 1;
    rig.set_dword(ADMIN_SQ_DOORBELL, u32::from(rig.sq_tail));
    rig.service();
    assert_eq!(
        rig.poll_admin().unwrap().status(),
        (0, 0x02),
        "fused operations"
    );
}

#[test]
fn service_does_nothing_while_the_controller_is_disabled() {
    let mut rig = rig();
    assert_eq!(rig.service(), NvmeServiceReport::default());
    assert!(!rig.nvme.doorbell_pending());
}

#[test]
fn a_completion_queue_outside_ram_sets_the_fatal_status() {
    let mut rig = rig();
    rig.set_dword(0x24, 0x000F_000F);
    rig.write(0x28, AccessWidth::Qword, ASQ).unwrap();
    rig.write(0x30, AccessWidth::Qword, RAM_BYTES + 0x10_0000)
        .unwrap();
    rig.set_dword(0x14, CC_ENABLE);
    rig.mem_write(ASQ, &Sqe::new(OPC_GET_FEATURES).cdw(0x07, 0).raw(1));
    rig.set_dword(ADMIN_SQ_DOORBELL, 1);
    let report = rig.service();
    assert_eq!(report.completions, 0);
    assert_eq!(rig.dword(0x1C) & 0b10, 0b10, "CSTS.CFS");
}

#[test]
fn config_is_validated() {
    let bad = |config: NvmeConfig| NvmeDevice::new_with_handle(config).err();
    assert_eq!(
        bad(NvmeConfig {
            namespace_sectors: 0,
            ..config()
        }),
        Some(NvmeConfigError::EmptyNamespace)
    );
    let mut text = config();
    text.serial[0] = 0x07;
    assert_eq!(bad(text), Some(NvmeConfigError::NotAscii("serial")));
    let mut uuid = config();
    uuid.namespace_uuid = [0; 16];
    assert_eq!(bad(uuid), Some(NvmeConfigError::ZeroUuid("namespace_uuid")));
    for mdts in [0u8, 9, 255] {
        assert_eq!(
            bad(NvmeConfig { mdts, ..config() }),
            Some(NvmeConfigError::InvalidMdts(mdts))
        );
    }
    assert!(bad(config()).is_none());
}

// ------------------------------------------------------- I/O (slice B)

use std::sync::{Arc, Mutex};

const OPC_FLUSH: u8 = 0x00;
const OPC_WRITE: u8 = 0x01;
const OPC_READ: u8 = 0x02;
/// Sectors of the test disk (2 MiB).
const DISK_SECTORS: u64 = 4096;
const IO_ENTRIES: u16 = 4;
/// Guest buffers for I/O (all page aligned, inside RAM).
const BUF_A: u64 = 0x10_0000;
const BUF_B: u64 = 0x20_0000;
const BUF_C: u64 = 0x30_0000;
const LIST: u64 = 0x40_0000;

/// A backend whose content the test can inspect after it moved into the controller.
#[derive(Clone)]
struct SharedBackend(Arc<Mutex<InMemoryBackend>>);

impl SharedBackend {
    fn new(sectors: u64) -> Self {
        Self(Arc::new(Mutex::new(InMemoryBackend::new(sectors).unwrap())))
    }
    fn bytes(&self, lba: u64, sectors: usize) -> Vec<u8> {
        let disk = self.0.lock().unwrap();
        let start = lba as usize * 512;
        disk.as_bytes()[start..start + sectors * 512].to_vec()
    }
    fn flushes(&self) -> u64 {
        self.0.lock().unwrap().flush_count()
    }
}

impl NvmeBackend for SharedBackend {
    fn sector_count(&self) -> u64 {
        self.0.lock().unwrap().sector_count()
    }
    fn read_sectors(&mut self, lba: u64, buffer: &mut [u8]) -> Result<(), BackendError> {
        self.0.lock().unwrap().read_sectors(lba, buffer)
    }
    fn write_sectors(&mut self, lba: u64, data: &[u8]) -> Result<(), BackendError> {
        self.0.lock().unwrap().write_sectors(lba, data)
    }
    fn flush(&mut self) -> Result<(), BackendError> {
        self.0.lock().unwrap().flush()
    }
}

struct CachedState {
    volatile: InMemoryBackend,
    durable: Vec<u8>,
    cached_writes: usize,
    durable_writes: usize,
    flushes: usize,
    fail_flush: bool,
}

#[derive(Clone)]
struct CachedBackend(Arc<Mutex<CachedState>>);

impl CachedBackend {
    fn new() -> Self {
        let disk = InMemoryBackend::new(DISK_SECTORS).unwrap();
        Self(Arc::new(Mutex::new(CachedState {
            durable: disk.as_bytes().to_vec(),
            volatile: disk,
            cached_writes: 0,
            durable_writes: 0,
            flushes: 0,
            fail_flush: false,
        })))
    }
}

impl NvmeBackend for CachedBackend {
    fn sector_count(&self) -> u64 {
        DISK_SECTORS
    }
    fn supports_write_cache(&self) -> bool {
        true
    }
    fn read_sectors(&mut self, lba: u64, data: &mut [u8]) -> Result<(), BackendError> {
        self.0.lock().unwrap().volatile.read_sectors(lba, data)
    }
    fn write_sectors(&mut self, lba: u64, data: &[u8]) -> Result<(), BackendError> {
        let mut s = self.0.lock().unwrap();
        s.volatile.write_sectors(lba, data)?;
        s.durable = s.volatile.as_bytes().to_vec();
        s.durable_writes += 1;
        Ok(())
    }
    fn write_sectors_cached(&mut self, lba: u64, data: &[u8]) -> Result<(), BackendError> {
        let mut s = self.0.lock().unwrap();
        s.volatile.write_sectors(lba, data)?;
        s.cached_writes += 1;
        Ok(())
    }
    fn flush(&mut self) -> Result<(), BackendError> {
        let mut s = self.0.lock().unwrap();
        s.flushes += 1;
        if s.fail_flush {
            return Err(BackendError::Io);
        }
        s.durable = s.volatile.as_bytes().to_vec();
        Ok(())
    }
}

fn rig_with_cache() -> (Rig, CachedBackend) {
    let mut rig = rig();
    let disk = CachedBackend::new();
    rig.nvme.attach_backend(Box::new(disk.clone())).unwrap();
    rig.enable();
    rig.create_io_queues();
    (rig, disk)
}

#[test]
fn volatile_write_cache_fua_flush_disable_and_reset() {
    let (mut rig, disk) = rig_with_cache();
    assert_eq!(rig.identify(1, 0).1[525] & 1, 1);
    assert_eq!(rig.admin(Sqe::new(OPC_GET_FEATURES).cdw(6, 0)).dw0, 1);
    assert_eq!(
        rig.admin(Sqe::new(OPC_GET_FEATURES).cdw(6 | (1 << 8), 0))
            .dw0,
        1
    );
    for select in [2, 3] {
        assert_eq!(
            rig.admin(Sqe::new(OPC_GET_FEATURES).cdw(6 | (select << 8), 0))
                .status(),
            (0, 2)
        );
    }
    rig.mem_write(BUF_A, &[0x51; 512]);
    assert_eq!(
        rig.io(Sqe::new(OPC_WRITE).nsid(1).prp(BUF_A, 0).rw(2, 0))
            .status(),
        (0, 0)
    );
    {
        let s = disk.0.lock().unwrap();
        assert_eq!(s.cached_writes, 1);
        assert_eq!(s.durable[1024], 0);
    }
    assert_eq!(
        rig.io(Sqe::new(OPC_READ)
            .nsid(1)
            .prp(BUF_B, 0)
            .rw(2, 0)
            .cdw12_bits(1 << 30))
            .status(),
        (0, 0)
    );
    {
        let s = disk.0.lock().unwrap();
        assert_eq!(s.flushes, 1);
        assert_eq!(s.durable[1024], 0x51);
    }
    rig.mem_write(BUF_A, &[0x73; 512]);
    assert_eq!(
        rig.io(Sqe::new(OPC_WRITE)
            .nsid(1)
            .prp(BUF_A, 0)
            .rw(3, 0)
            .cdw12_bits(1 << 30))
            .status(),
        (0, 0)
    );
    {
        let s = disk.0.lock().unwrap();
        assert_eq!(s.durable_writes, 1);
        assert_eq!(s.durable[1536], 0x73);
    }
    assert_eq!(
        rig.admin(Sqe::new(OPC_SET_FEATURES).cdw(6, 0)).status(),
        (0, 0)
    );
    assert_eq!(rig.admin(Sqe::new(OPC_GET_FEATURES).cdw(6, 0)).dw0, 0);
    assert_eq!(
        rig.admin(Sqe::new(OPC_GET_FEATURES).cdw(6 | (1 << 8), 0))
            .dw0,
        1
    );
    assert_eq!(disk.0.lock().unwrap().flushes, 2);
    assert_eq!(
        rig.io(Sqe::new(OPC_WRITE).nsid(1).prp(BUF_A, 0).rw(4, 0))
            .status(),
        (0, 0)
    );
    assert_eq!(disk.0.lock().unwrap().durable_writes, 2);
    rig.set_dword(0x14, 0);
    rig.restart();
    assert_eq!(rig.admin(Sqe::new(OPC_GET_FEATURES).cdw(6, 0)).dw0, 1);
    assert_eq!(rig.io(Sqe::new(OPC_FLUSH).nsid(1)).status(), (0, 0));
    assert_eq!(disk.0.lock().unwrap().flushes, 3);
}

#[test]
fn volatile_write_cache_refuses_failed_flush_and_shutdown() {
    let (mut rig, disk) = rig_with_cache();
    disk.0.lock().unwrap().fail_flush = true;
    assert_eq!(
        rig.admin(Sqe::new(OPC_SET_FEATURES).cdw(6, 0)).status(),
        (0, 6)
    );
    assert_eq!(rig.admin(Sqe::new(OPC_GET_FEATURES).cdw(6, 0)).dw0, 1);
    assert_eq!(
        rig.io(Sqe::new(OPC_READ)
            .nsid(1)
            .prp(BUF_A, 0)
            .rw(0, 0)
            .cdw12_bits(1 << 30))
            .status(),
        (0, 6)
    );
    assert_eq!(rig.nvme.flush_backend(), Err(BackendError::Io));
    let cc = rig.dword(0x14);
    rig.set_dword(0x14, cc | (1 << 14));
    let csts = rig.dword(0x1c);
    assert_ne!(csts & 2, 0, "CFS");
    assert_ne!(csts & 0xc, 8, "shutdown cannot report complete");
    rig.set_dword(0x14, cc | (1 << 14));
    assert_ne!(
        rig.dword(0x1c) & 0xc,
        8,
        "retry cannot report complete after failure"
    );
}

#[test]
fn volatile_write_cache_survives_controller_reset_and_shutdown_flushes() {
    let (mut rig, disk) = rig_with_cache();
    rig.mem_write(BUF_A, &[0x35; 512]);
    assert_eq!(
        rig.io(Sqe::new(OPC_WRITE).nsid(1).prp(BUF_A, 0).rw(2, 0))
            .status(),
        (0, 0)
    );
    rig.set_dword(0x14, 0);
    {
        let s = disk.0.lock().unwrap();
        assert_eq!(s.flushes, 0);
        assert_eq!(s.durable[1024], 0);
    }
    rig.restart();
    assert_eq!(rig.admin(Sqe::new(OPC_GET_FEATURES).cdw(6, 0)).dw0, 1);
    assert_eq!(
        rig.io(Sqe::new(OPC_READ).nsid(1).prp(BUF_B, 0).rw(2, 0))
            .status(),
        (0, 0)
    );
    assert_eq!(rig.mem_read(BUF_B, 512), [0x35; 512]);
    let cc = rig.dword(0x14);
    rig.set_dword(0x14, cc | (1 << 14));
    assert_eq!(rig.dword(0x1c) & 0xc, 8);
    let s = disk.0.lock().unwrap();
    assert_eq!(s.flushes, 1);
    assert_eq!(s.durable[1024], 0x35);
}

#[test]
fn read_only_attachment_does_not_advertise_backend_cache() {
    let mut rig = rig();
    let disk = CachedBackend::new();
    rig.nvme
        .attach_backend_read_only(Box::new(disk.clone()))
        .unwrap();
    rig.enable();
    assert_eq!(rig.identify(1, 0).1[525] & 1, 0);
    assert_eq!(
        rig.admin(Sqe::new(OPC_GET_FEATURES).cdw(6, 0)).status(),
        (0, 2)
    );
    assert_eq!(rig.nvme.flush_backend(), Ok(()));
    assert_eq!(disk.0.lock().unwrap().flushes, 0);
}

/// A backend whose every access fails with an I/O error.
struct FailingBackend;

impl NvmeBackend for FailingBackend {
    fn sector_count(&self) -> u64 {
        DISK_SECTORS
    }
    fn read_sectors(&mut self, _: u64, _: &mut [u8]) -> Result<(), BackendError> {
        Err(BackendError::Io)
    }
    fn write_sectors(&mut self, _: u64, _: &[u8]) -> Result<(), BackendError> {
        Err(BackendError::Io)
    }
    fn flush(&mut self) -> Result<(), BackendError> {
        Err(BackendError::Io)
    }
}

/// A backend that claims to have no sectors.
struct EmptyBackend;

impl NvmeBackend for EmptyBackend {
    fn sector_count(&self) -> u64 {
        0
    }
    fn read_sectors(&mut self, _: u64, _: &mut [u8]) -> Result<(), BackendError> {
        Err(BackendError::OutOfRange)
    }
    fn write_sectors(&mut self, _: u64, _: &[u8]) -> Result<(), BackendError> {
        Err(BackendError::OutOfRange)
    }
    fn flush(&mut self) -> Result<(), BackendError> {
        Ok(())
    }
}

fn pattern(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|index| (index as u8).wrapping_mul(7).wrapping_add(seed))
        .collect()
}

impl Rig {
    /// Controller with an attached disk, enabled, with I/O queue pair 1.
    fn with_disk() -> (Self, SharedBackend) {
        let mut rig = rig();
        let disk = SharedBackend::new(DISK_SECTORS);
        rig.nvme.attach_backend(Box::new(disk.clone())).unwrap();
        rig.enable();
        rig.create_io_queues();
        (rig, disk)
    }

    fn io_cq_entry(&mut self, index: u16) -> Cqe {
        let raw = self.mem_read(IO_CQ + u64::from(index) * CQE_BYTES as u64, CQE_BYTES);
        Cqe::parse(&raw.try_into().unwrap())
    }

    /// Enables the controller again after a reset (`CC.EN = 0`) and recreates
    /// I/O queue pair 1; the guest-side ring state starts over.
    fn restart(&mut self) {
        self.sq_tail = 0;
        self.cq_head = 0;
        self.cq_phase = true;
        self.io_sq_tail = 0;
        self.io_cq_head = 0;
        self.io_cq_phase = true;
        self.mem_write(ACQ, &[0; ADMIN_ENTRIES as usize * CQE_BYTES]);
        self.mem_write(IO_CQ, &[0; IO_ENTRIES as usize * CQE_BYTES]);
        self.enable();
        self.create_io_queues();
    }

    /// Queues one command on I/O SQ 1 without servicing; returns its CID.
    fn io_queue(&mut self, sqe: Sqe) -> u16 {
        let cid = self.next_cid;
        self.next_cid += 1;
        let address = IO_SQ + u64::from(self.io_sq_tail) * SQE_BYTES as u64;
        self.mem_write(address, &sqe.raw(cid));
        self.io_sq_tail = (self.io_sq_tail + 1) % IO_ENTRIES;
        self.set_dword(IO1_SQ_DOORBELL, u32::from(self.io_sq_tail));
        cid
    }

    /// Takes the next completion of I/O CQ 1 and rings its head doorbell.
    fn io_poll(&mut self) -> Option<Cqe> {
        let cqe = self.io_cq_entry(self.io_cq_head);
        if cqe.phase != self.io_cq_phase {
            return None;
        }
        self.io_cq_head = (self.io_cq_head + 1) % IO_ENTRIES;
        if self.io_cq_head == 0 {
            self.io_cq_phase = !self.io_cq_phase;
        }
        self.set_dword(IO1_CQ_DOORBELL, u32::from(self.io_cq_head));
        Some(cqe)
    }

    /// Submits one I/O command and returns its completion.
    fn io(&mut self, sqe: Sqe) -> Cqe {
        let cid = self.io_queue(sqe);
        self.service();
        let cqe = self.io_poll().expect("I/O command completed");
        assert_eq!((cqe.cid, cqe.sqid), (cid, 1));
        cqe
    }
}

#[test]
fn write_then_read_round_trips_across_a_page_boundary_with_prp1_and_prp2() {
    let (mut rig, disk) = Rig::with_disk();
    // Two sectors with PRP1 = BUF_A + 0xE00 (0x200 bytes before the end of
    // the page): 0x200 bytes in the first page (PRP1), 0x200 in the next
    // one (PRP2, BUF_B).
    let payload = pattern(1024, 3);
    rig.mem_write(BUF_A + 0xE00, &payload[..0x200]);
    rig.mem_write(BUF_B, &payload[0x200..]);
    let write = rig.io(Sqe::new(OPC_WRITE)
        .nsid(1)
        .prp(BUF_A + 0xE00, BUF_B)
        .rw(10, 1));
    assert_eq!(write.status(), (0, 0));
    assert_eq!(disk.bytes(10, 2), payload);
    // Read it back into a differently split buffer.
    let read = rig.io(Sqe::new(OPC_READ)
        .nsid(1)
        .prp(BUF_C + 0xF00, BUF_A)
        .rw(10, 1));
    assert_eq!(read.status(), (0, 0));
    assert_eq!(rig.mem_read(BUF_C + 0xF00, 0x100), payload[..0x100]);
    assert_eq!(rig.mem_read(BUF_A, 0x300), payload[0x100..]);
    // A transfer inside one page needs no PRP2.
    let one = rig.io(Sqe::new(OPC_READ).nsid(1).prp(BUF_B, 0).rw(11, 0));
    assert_eq!(one.status(), (0, 0));
    assert_eq!(rig.mem_read(BUF_B, 512), payload[512..]);
    // Other sectors stay zero.
    assert!(disk.bytes(9, 1).iter().all(|&b| b == 0));
    assert!(disk.bytes(12, 1).iter().all(|&b| b == 0));
}

#[test]
fn write_then_read_round_trips_through_a_prp_list() {
    let (mut rig, disk) = Rig::with_disk();
    // 24 sectors (12 KiB) starting 0x800 into the first page: 0x800 + 2 pages
    // + 0x800, so PRP2 is a list of three pages.
    let payload = pattern(24 * 512, 9);
    let pages = [BUF_B, BUF_B + 0x5000, BUF_B + 0x2000];
    rig.mem_write(BUF_A + 0x800, &payload[..0x800]);
    rig.mem_write(pages[0], &payload[0x800..0x1800]);
    rig.mem_write(pages[1], &payload[0x1800..0x2800]);
    rig.mem_write(pages[2], &payload[0x2800..]);
    for (index, page) in pages.iter().enumerate() {
        rig.mem_write(LIST + index as u64 * 8, &page.to_le_bytes());
    }
    let write = rig.io(Sqe::new(OPC_WRITE)
        .nsid(1)
        .prp(BUF_A + 0x800, LIST)
        .rw(100, 23));
    assert_eq!(write.status(), (0, 0));
    assert_eq!(disk.bytes(100, 24), payload);
    // Read into a fresh set of pages; PRP1 page-aligned this time.
    let targets = [BUF_C + 0x1000, BUF_C + 0x9000];
    for (index, page) in targets.iter().enumerate() {
        rig.mem_write(LIST + 0x1000 + index as u64 * 8, &page.to_le_bytes());
    }
    let read = rig.io(Sqe::new(OPC_READ)
        .nsid(1)
        .prp(BUF_C, LIST + 0x1000)
        .rw(100, 23));
    assert_eq!(read.status(), (0, 0));
    assert_eq!(rig.mem_read(BUF_C, 0x1000), payload[..0x1000]);
    assert_eq!(rig.mem_read(targets[0], 0x1000), payload[0x1000..0x2000]);
    assert_eq!(rig.mem_read(targets[1], 0x1000), payload[0x2000..0x3000]);
}

#[test]
fn the_largest_transfer_is_one_mebibyte_and_a_larger_nlb_is_invalid_field() {
    let (mut rig, disk) = Rig::with_disk();
    // MDTS = 8: 2048 sectors. PRP1 page-aligned plus a list of 255 pages.
    let payload = pattern(1 << 20, 5);
    rig.mem_write(BUF_A, &payload[..0x1000]);
    for page in 1..256u64 {
        let address = BUF_B + page * 0x1000;
        rig.mem_write(address, &payload[page as usize * 0x1000..][..0x1000]);
        rig.mem_write(LIST + (page - 1) * 8, &address.to_le_bytes());
    }
    let write = rig.io(Sqe::new(OPC_WRITE).nsid(1).prp(BUF_A, LIST).rw(0, 2047));
    assert_eq!(write.status(), (0, 0));
    assert_eq!(disk.bytes(0, 2048), payload);
    for nlb in [2048u16, 4095, 0xFFFF] {
        for opcode in [OPC_READ, OPC_WRITE] {
            let cqe = rig.io(Sqe::new(opcode).nsid(1).prp(BUF_A, LIST).rw(0, nlb));
            assert_eq!(cqe.status(), (0, 0x02), "opcode {opcode} NLB {nlb}");
            assert!(cqe.dnr);
        }
    }
    assert_eq!(disk.bytes(0, 2048), payload, "failed writes change nothing");
}

/// A smaller `NvmeConfig::mdts` (a test parameter for drivers that split transfers) is the MDTS
/// of Identify Controller and the limit of Read, Write and Get Log Page: 2^mdts pages; one sector
/// more is `Invalid Field`, and only the successful commands are counted in `io_counts`.
#[test]
fn a_smaller_mdts_limits_every_transfer_and_is_reported() {
    for mdts in [1u8, 2, 4] {
        let mut rig = rig_with(NvmeConfig { mdts, ..config() });
        let disk = SharedBackend::new(DISK_SECTORS);
        rig.nvme.attach_backend(Box::new(disk.clone())).unwrap();
        rig.enable();
        rig.create_io_queues();
        let (identify, controller) = rig.identify(1, 0);
        assert_eq!(identify.status(), (0, 0));
        assert_eq!(controller[77], mdts, "MDTS");
        let pages = 1u64 << mdts;
        let sectors = pages * 8;
        let payload = pattern(pages as usize * 0x1000, mdts);
        rig.mem_write(BUF_A, &payload[..0x1000]);
        for page in 1..pages {
            let address = BUF_B + page * 0x1000;
            rig.mem_write(address, &payload[page as usize * 0x1000..][..0x1000]);
            rig.mem_write(LIST + (page - 1) * 8, &address.to_le_bytes());
        }
        let prp2 = if pages == 2 { BUF_B + 0x1000 } else { LIST };
        let nlb = (sectors - 1) as u16;
        let write = rig.io(Sqe::new(OPC_WRITE).nsid(1).prp(BUF_A, prp2).rw(0, nlb));
        assert_eq!(write.status(), (0, 0), "MDTS {mdts}");
        assert_eq!(disk.bytes(0, sectors as usize), payload, "MDTS {mdts}");
        let read = rig.io(Sqe::new(OPC_READ).nsid(1).prp(BUF_C, prp2).rw(0, nlb));
        assert_eq!(read.status(), (0, 0), "MDTS {mdts}");
        assert_eq!(
            rig.mem_read(BUF_C, 0x1000),
            payload[..0x1000],
            "MDTS {mdts}"
        );
        for opcode in [OPC_READ, OPC_WRITE] {
            let cqe = rig.io(Sqe::new(opcode).nsid(1).prp(BUF_A, LIST).rw(0, nlb + 1));
            assert_eq!(cqe.status(), (0, 0x02), "MDTS {mdts} opcode {opcode}");
        }
        assert_eq!(
            rig.nvme.io_counts(),
            NvmeIoCounts {
                read_commands: 1,
                write_commands: 1,
                sectors_read: sectors,
                sectors_written: sectors,
            },
            "MDTS {mdts}"
        );
        // Get Log Page (Error Information, 64 bytes an entry): 2^mdts pages and one dword more.
        for (dwords, status) in [(pages * 1024, (0, 0)), (pages * 1024 + 1, (0, 0x02))] {
            let numd = (dwords - 1) as u32;
            let cqe = rig.admin(
                Sqe::new(OPC_GET_LOG_PAGE)
                    .prp(BUF_A, LIST)
                    .cdw(0x01 | (numd & 0xFFFF) << 16, numd >> 16),
            );
            assert_eq!(cqe.status(), status, "MDTS {mdts} log of {dwords} dwords");
        }
    }
}

#[test]
fn flush_succeeds_and_reaches_the_backend() {
    let (mut rig, disk) = Rig::with_disk();
    assert_eq!(disk.flushes(), 0);
    let cqe = rig.io(Sqe::new(OPC_FLUSH).nsid(1));
    assert_eq!(cqe.status(), (0, 0));
    assert_eq!(cqe.dw0, 0);
    assert_eq!(disk.flushes(), 1);
    // PRPs and the other dwords are ignored by Flush; SGL and fused bits are not.
    assert_eq!(
        rig.io(Sqe::new(OPC_FLUSH).nsid(1).psdt(1)).status(),
        (0, 0x02)
    );
    assert_eq!(
        rig.io(Sqe::new(OPC_FLUSH).nsid(1).fuse(1)).status(),
        (0, 0x02)
    );
    assert_eq!(disk.flushes(), 1);
}

#[test]
fn lba_outside_the_namespace_is_lba_out_of_range() {
    let (mut rig, disk) = Rig::with_disk();
    let last = DISK_SECTORS - 1;
    // The last sector is valid, one sector past the end is not.
    let ok = rig.io(Sqe::new(OPC_WRITE).nsid(1).prp(BUF_A, 0).rw(last, 0));
    assert_eq!(ok.status(), (0, 0));
    for (slba, nlb) in [
        (last, 1u16),
        (DISK_SECTORS, 0),
        (DISK_SECTORS - 2, 2),
        (1 << 32, 0),
        (u64::MAX, 0),
        (u64::MAX, 1),
        (u64::MAX - 1, 3),
    ] {
        for opcode in [OPC_READ, OPC_WRITE] {
            let cqe = rig.io(Sqe::new(opcode).nsid(1).prp(BUF_A, BUF_B).rw(slba, nlb));
            assert_eq!(cqe.status(), (0, 0x80), "opcode {opcode} {slba:#x}+{nlb}");
            assert!(cqe.dnr);
        }
    }
    assert!(disk.bytes(last - 1, 1).iter().all(|&b| b == 0));
}

#[test]
fn namespace_id_other_than_one_is_invalid_namespace_or_format() {
    let (mut rig, _) = Rig::with_disk();
    for nsid in [0u32, 2, 0xFFFF_FFFE, 0xFFFF_FFFF] {
        for opcode in [OPC_READ, OPC_WRITE, OPC_FLUSH] {
            let cqe = rig.io(Sqe::new(opcode).nsid(nsid).prp(BUF_A, 0).rw(0, 0));
            assert_eq!(cqe.status(), (0, 0x0B), "opcode {opcode} nsid {nsid:#x}");
            assert!(cqe.dnr);
        }
    }
}

#[test]
fn read_write_accept_fua_limited_retry_and_dataset_attributes() {
    let (mut rig, disk) = Rig::with_disk();
    let data = pattern(512, 3);
    rig.mem_write(BUF_A, &data);
    let write = Sqe::new(OPC_WRITE)
        .nsid(1)
        .prp(BUF_A, 0)
        .rw(5, 0)
        .cdw12_bits((3 << 30) | (1 << 20)) // LR, FUA and ignored Write DTYPE
        .cdw13((0x1234 << 16) | 0xF6); // ignored DSPEC and valid DSM attributes
    assert_eq!(rig.io(write).status(), (0, 0));
    assert_eq!(disk.bytes(5, 1), data);

    let read = Sqe::new(OPC_READ)
        .nsid(1)
        .prp(BUF_B, 0)
        .rw(5, 0)
        .cdw12_bits(3 << 30)
        .cdw13(0xF8); // access frequency 8 is valid for Read only
    assert_eq!(rig.io(read).status(), (0, 0));
    assert_eq!(rig.mem_read(BUF_B, 512), data);
    assert_eq!(disk.flushes(), 0, "FUA uses the write-through backend");
}

#[test]
fn unsupported_fields_and_sgl_are_invalid_field_and_change_nothing() {
    let (mut rig, disk) = Rig::with_disk();
    rig.mem_write(BUF_A, &[0xEE; 512]);
    let base = || Sqe::new(OPC_WRITE).nsid(1).prp(BUF_A, 0).rw(5, 0);
    let rejected = [
        ("PRCHK", base().cdw12_bits(1 << 26)),
        ("PRACT", base().cdw12_bits(1 << 29)),
        ("STC", base().cdw12_bits(1 << 24)),
        ("CETYPE", base().cdw12_bits(1 << 16)),
        ("reserved CDW13 bit 8", base().cdw13(1 << 8)),
        ("reserved DSM frequency", base().cdw13(9)),
        ("SGL", base().psdt(1)),
        ("fused", base().fuse(2)),
    ];
    for (name, sqe) in rejected {
        for opcode in [OPC_WRITE, OPC_READ] {
            let sqe = Sqe { opcode, ..sqe };
            let cqe = rig.io(sqe);
            assert_eq!(cqe.status(), (0, 0x02), "{name}, opcode {opcode}");
            assert!(cqe.dnr, "{name}");
        }
    }
    assert_eq!(rig.io(base().cdw13(7)).status(), (0, 0x02));
    for sqe in [base().cdw12_bits(1 << 20), base().cdw13(1 << 16)] {
        let read = Sqe {
            opcode: OPC_READ,
            ..sqe
        };
        assert_eq!(rig.io(read).status(), (0, 0x02));
    }
    assert!(disk.bytes(5, 1).iter().all(|&b| b == 0));
    // The same command without the field is accepted.
    assert_eq!(rig.io(base()).status(), (0, 0));
    assert_eq!(disk.bytes(5, 1), vec![0xEE; 512]);
}

#[test]
fn limited_retry_and_dsm_hints_are_accepted_and_ignored() {
    let (mut rig, disk) = Rig::with_disk();
    let first = pattern(8 * 512, 11);
    rig.mem_write(BUF_A, &first);
    let write = rig.io(Sqe::new(OPC_WRITE).nsid(1).prp(BUF_A, 0).rw(8, 7));
    assert_eq!(write.status(), (0, 0));
    assert_eq!(disk.bytes(8, 8), first);
    // Read with LR and a DSM hint (Linux REQ_FAILFAST_DEV | REQ_RAHEAD), then
    // with other DSM hint values: all succeed and return the data.
    for (name, bits, dsm) in [
        ("LR + FREQ_PREFETCH", 1u32 << 31, 7u32),
        ("DSM 0xF8", 0, 0xF8),
        ("DSM bit 7", 0, 1 << 7),
    ] {
        rig.mem_write(BUF_B, &[0; 8 * 512]);
        let read = rig.io(Sqe::new(OPC_READ)
            .nsid(1)
            .prp(BUF_B, 0)
            .rw(8, 7)
            .cdw12_bits(bits)
            .cdw13(dsm));
        assert_eq!(read.status(), (0, 0), "{name}");
        assert_eq!(rig.mem_read(BUF_B, 8 * 512), first, "{name}");
        assert_eq!(disk.bytes(8, 8), first, "{name}");
    }
    // Write with LR and a DSM hint stores the new data.
    let second = pattern(8 * 512, 99);
    rig.mem_write(BUF_C, &second);
    let write = rig.io(Sqe::new(OPC_WRITE)
        .nsid(1)
        .prp(BUF_C, 0)
        .rw(8, 7)
        .cdw12_bits(1 << 31)
        .cdw13(6));
    assert_eq!(write.status(), (0, 0));
    assert_eq!(disk.bytes(8, 8), second);
}

#[test]
fn bad_prp_is_a_status_and_a_failed_write_leaves_the_disk_unchanged() {
    let (mut rig, disk) = Rig::with_disk();
    rig.mem_write(BUF_A, &pattern(1024, 1));
    rig.io(Sqe::new(OPC_WRITE).nsid(1).prp(BUF_A, 0).rw(20, 1));
    let good = disk.bytes(20, 2);
    // PRP1 in the controller's own MMIO window and outside RAM: Data Transfer Error.
    for bad in [NVME_MMIO_BASE, RAM_BYTES + 0x1000] {
        let write = rig.io(Sqe::new(OPC_WRITE).nsid(1).prp(bad, 0).rw(20, 0));
        assert_eq!(write.status(), (0, 0x04), "write from {bad:#x}");
        assert!(!write.dnr, "a transfer error may be retried");
        let read = rig.io(Sqe::new(OPC_READ).nsid(1).prp(bad, 0).rw(20, 0));
        assert_eq!(read.status(), (0, 0x04), "read into {bad:#x}");
    }
    // PRP2 as the second page must be page aligned: PRP Offset Invalid.
    let cqe = rig.io(Sqe::new(OPC_WRITE)
        .nsid(1)
        .prp(BUF_A + 0xE00, BUF_B + 8)
        .rw(20, 1));
    assert_eq!(cqe.status(), (0, 0x13));
    // PRP1 not dword aligned: Invalid Field.
    let cqe = rig.io(Sqe::new(OPC_READ).nsid(1).prp(BUF_A + 2, 0).rw(20, 0));
    assert_eq!(cqe.status(), (0, 0x02));
    assert_eq!(disk.bytes(20, 2), good);
}

#[test]
fn a_failing_backend_completes_with_internal_error() {
    let mut rig = rig();
    rig.nvme.attach_backend(Box::new(FailingBackend)).unwrap();
    rig.enable();
    rig.create_io_queues();
    for opcode in [OPC_READ, OPC_WRITE, OPC_FLUSH] {
        let cqe = rig.io(Sqe::new(opcode).nsid(1).prp(BUF_A, 0).rw(0, 0));
        assert_eq!(cqe.status(), (0, 0x06), "opcode {opcode}");
        assert!(!cqe.dnr);
    }
}

/// A backend over a shared disk that fails reads while `fail_reads` is set and counts the
/// write calls that reach it.
struct ProbedBackend {
    disk: SharedBackend,
    fail_reads: Arc<std::sync::atomic::AtomicBool>,
    writes: Arc<std::sync::atomic::AtomicUsize>,
}

impl NvmeBackend for ProbedBackend {
    fn sector_count(&self) -> u64 {
        self.disk.sector_count()
    }
    fn read_sectors(&mut self, lba: u64, buffer: &mut [u8]) -> Result<(), BackendError> {
        if self.fail_reads.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(BackendError::Io);
        }
        self.disk.read_sectors(lba, buffer)
    }
    fn write_sectors(&mut self, lba: u64, data: &[u8]) -> Result<(), BackendError> {
        self.writes
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.disk.write_sectors(lba, data)
    }
    fn flush(&mut self) -> Result<(), BackendError> {
        self.disk.flush()
    }
}

impl Rig {
    /// [`Rig::with_disk`] with a [`ProbedBackend`]: the disk, its read failure switch and its
    /// write call count.
    fn with_probed_disk() -> (
        Self,
        SharedBackend,
        Arc<std::sync::atomic::AtomicBool>,
        Arc<std::sync::atomic::AtomicUsize>,
    ) {
        let mut rig = rig();
        let disk = SharedBackend::new(DISK_SECTORS);
        let fail_reads = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let writes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        rig.nvme
            .attach_backend(Box::new(ProbedBackend {
                disk: disk.clone(),
                fail_reads: Arc::clone(&fail_reads),
                writes: Arc::clone(&writes),
            }))
            .unwrap();
        rig.enable();
        rig.create_io_queues();
        (rig, disk, fail_reads, writes)
    }
}

/// The data of a read goes through a buffer the controller keeps between commands. A read the
/// backend fails after a successful one leaves the guest buffer as it was: neither partial new
/// data nor the data of the earlier read reach it, for a one-page, a two-page and a listed
/// transfer.
#[test]
fn a_failed_backend_read_leaves_the_guest_buffer_untouched_after_a_good_read() {
    let (mut rig, disk, fail_reads, _) = Rig::with_probed_disk();
    let content = pattern(24 * 512, 0x31);
    disk.0.lock().unwrap().write_sectors(40, &content).unwrap();
    let pages = [BUF_C + 0x3000, BUF_C + 0x5000];
    for (index, page) in pages.iter().enumerate() {
        rig.mem_write(LIST + index as u64 * 8, &page.to_le_bytes());
    }
    let sentinel = vec![0x5Au8; 0x1000];
    for (prp1, prp2, nlb) in [
        (BUF_A, 0, 7u16),
        (BUF_A + 0x800, BUF_B, 7),
        (BUF_A, LIST, 23),
    ] {
        // A good read first: the kept buffer now holds `content`.
        fail_reads.store(false, std::sync::atomic::Ordering::Relaxed);
        let good = rig.io(Sqe::new(OPC_READ).nsid(1).prp(prp1, prp2).rw(40, nlb));
        assert_eq!(good.status(), (0, 0));
        assert_eq!(rig.mem_read(prp1, 0x200), content[..0x200]);
        for page in [prp1 & !0xFFF, BUF_B].into_iter().chain(pages) {
            rig.mem_write(page, &sentinel);
        }
        fail_reads.store(true, std::sync::atomic::Ordering::Relaxed);
        let failed = rig.io(Sqe::new(OPC_READ).nsid(1).prp(prp1, prp2).rw(40, nlb));
        assert_eq!(failed.status(), (0, 0x06), "Internal Error");
        for page in [prp1 & !0xFFF, BUF_B].into_iter().chain(pages) {
            assert_eq!(
                rig.mem_read(page, 0x1000),
                sentinel,
                "page {page:#x} after a failed read of {} sectors",
                nlb + 1
            );
        }
    }
}

/// Transfers of growing and shrinking sizes one after another (the kept buffer is resized each
/// time, past the capacity it keeps too): every read returns exactly its sectors and writes no
/// byte past the end of its transfer.
#[test]
fn transfers_of_changing_sizes_return_exactly_their_own_sectors() {
    let (mut rig, disk) = Rig::with_disk();
    let content = pattern(1 << 20, 0x47);
    disk.0.lock().unwrap().write_sectors(0, &content).unwrap();
    for page in 1..256u64 {
        rig.mem_write(
            LIST + (page - 1) * 8,
            &(BUF_B + page * 0x1000).to_le_bytes(),
        );
    }
    // PRP1 is BUF_A; listed page `p` is BUF_B + p * 0x1000, so byte `o` of a transfer past its
    // first page lands at BUF_B + o.
    let at = |offset: usize| {
        if offset < 0x1000 {
            BUF_A + offset as u64
        } else {
            BUF_B + offset as u64
        }
    };
    for (lba, sectors) in [
        (5u64, 1usize),
        (0, 2048),
        (9, 3),
        (100, 16),
        (3, 1),
        (0, 8),
        (1, 2),
    ] {
        let bytes = sectors * 512;
        let label = format!("{sectors} sectors at {lba}");
        // Guard bytes from the end of the transfer to the end of its last page.
        let tail = at(bytes - 1) + 1;
        let guard = vec![0xC3u8; (0x1000 - (tail & 0xFFF) as usize) % 0x1000];
        if !guard.is_empty() {
            rig.mem_write(tail, &guard);
        }
        let prp2 = if bytes <= 0x1000 { 0 } else { LIST };
        let read = rig.io(Sqe::new(OPC_READ)
            .nsid(1)
            .prp(BUF_A, prp2)
            .rw(lba, (sectors - 1) as u16));
        assert_eq!(read.status(), (0, 0), "{label}");
        let mut got = rig.mem_read(BUF_A, bytes.min(0x1000));
        if bytes > 0x1000 {
            got.extend(rig.mem_read(BUF_B + 0x1000, bytes - 0x1000));
        }
        assert_eq!(got, content[lba as usize * 512..][..bytes], "{label}");
        if !guard.is_empty() {
            assert_eq!(
                rig.mem_read(tail, guard.len()),
                guard,
                "{label}: a byte past the transfer changed"
            );
        }
    }
}

/// A backend over `inner` that claims `extra` sectors more than `inner` holds (a read reaching
/// past its real end fails as the read of a medium shorter than its namespace), and that fails
/// a read after it has filled the first half of the buffer while `fail_midway` is set.
struct ContractProbe {
    inner: Box<dyn NvmeBackend + Send>,
    extra: u64,
    fail_midway: Arc<std::sync::atomic::AtomicBool>,
}

impl NvmeBackend for ContractProbe {
    fn sector_count(&self) -> u64 {
        self.inner.sector_count() + self.extra
    }
    fn read_sectors(&mut self, lba: u64, buffer: &mut [u8]) -> Result<(), BackendError> {
        if self.fail_midway.load(std::sync::atomic::Ordering::Relaxed) {
            let half = buffer.len() / 2;
            buffer[..half].fill(0xEE);
            return Err(BackendError::Io);
        }
        self.inner.read_sectors(lba, buffer)
    }
    fn write_sectors(&mut self, lba: u64, data: &[u8]) -> Result<(), BackendError> {
        self.inner.write_sectors(lba, data)
    }
    fn flush(&mut self) -> Result<(), BackendError> {
        self.inner.flush()
    }
}

/// The controller keeps one transfer buffer between commands, its content unspecified
/// (`io::with_transfer`); that holds because a backend fills all of the buffer it is given or
/// fails. For each backend of this crate (in memory, read-only bytes), behind a probe that makes
/// the namespace 8 sectors larger than the medium: after a 16 KiB read, a 3-sector read gives
/// exactly its sectors and nothing past them, a read of sectors that hold zeros gives zeros (not
/// the bytes of the earlier read), and a read the backend fails after filling half the buffer,
/// a read past the real end of the medium and a read past the end of the namespace complete
/// with an error and leave the guest's pages as they were.
#[test]
fn a_read_after_a_longer_one_gets_no_byte_of_it_from_any_backend() {
    const MEDIUM: usize = 64;
    // Sectors 0..48 hold a pattern, 48..64 zeros.
    let mut content = pattern(MEDIUM * 512, 0x5D);
    content[48 * 512..].fill(0);
    let backends: [(&str, Box<dyn NvmeBackend + Send>); 2] = [
        (
            "in memory",
            Box::new(InMemoryBackend::from_bytes(content.clone()).unwrap()),
        ),
        (
            "read-only bytes",
            Box::new(super::ReadOnlyBytes(content.clone().into())),
        ),
    ];
    for (name, inner) in backends {
        let fail_midway = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut rig = rig();
        rig.nvme
            .attach_backend(Box::new(ContractProbe {
                inner,
                extra: 8,
                fail_midway: Arc::clone(&fail_midway),
            }))
            .unwrap();
        rig.enable();
        rig.create_io_queues();
        for page in 1..4u64 {
            rig.mem_write(
                LIST + (page - 1) * 8,
                &(BUF_B + page * 0x1000).to_le_bytes(),
            );
        }
        let sentinel = vec![0xC3u8; 0x4000];
        let fill = |rig: &mut Rig| {
            rig.mem_write(BUF_A, &sentinel[..0x1000]);
            rig.mem_write(BUF_B, &sentinel);
        };
        // A 16 KiB read: the kept buffer holds 32 sectors of the pattern.
        let long = rig.io(Sqe::new(OPC_READ).nsid(1).prp(BUF_A, LIST).rw(0, 31));
        assert_eq!(long.status(), (0, 0), "{name}");
        assert_eq!(rig.mem_read(BUF_A, 0x1000), content[..0x1000], "{name}");
        assert_eq!(
            rig.mem_read(BUF_B + 0x1000, 0x3000),
            content[0x1000..0x4000],
            "{name}"
        );
        // Three sectors elsewhere: their bytes, then the guest's own up to the end of the page.
        fill(&mut rig);
        let short = rig.io(Sqe::new(OPC_READ).nsid(1).prp(BUF_A, 0).rw(40, 2));
        assert_eq!(short.status(), (0, 0), "{name}");
        assert_eq!(
            rig.mem_read(BUF_A, 1536),
            content[40 * 512..43 * 512],
            "{name}"
        );
        assert_eq!(
            rig.mem_read(BUF_A + 1536, 0x1000 - 1536),
            sentinel[1536..0x1000],
            "{name}"
        );
        // Sixteen sectors of zeros over two pages: zeros, no byte of the 16 KiB read.
        fill(&mut rig);
        let zeros = rig.io(Sqe::new(OPC_READ).nsid(1).prp(BUF_A, BUF_B).rw(48, 15));
        assert_eq!(zeros.status(), (0, 0), "{name}");
        assert_eq!(rig.mem_read(BUF_A, 0x1000), [0u8; 0x1000], "{name}");
        assert_eq!(rig.mem_read(BUF_B, 0x1000), [0u8; 0x1000], "{name}");
        assert_eq!(
            rig.mem_read(BUF_B + 0x1000, 0x3000),
            sentinel[0x1000..],
            "{name}"
        );
        // Failures: the guest's pages stay as they were.
        for (label, lba, nlb, status, midway) in [
            (
                "a backend failure after half the buffer",
                0u64,
                15u16,
                (0, 0x06),
                true,
            ),
            ("past the end of the medium", 60, 7, (0, 0x06), false),
            ("past the end of the namespace", 70, 3, (0, 0x80), false),
        ] {
            fail_midway.store(midway, std::sync::atomic::Ordering::Relaxed);
            fill(&mut rig);
            let failed = rig.io(Sqe::new(OPC_READ).nsid(1).prp(BUF_A, BUF_B).rw(lba, nlb));
            assert_eq!(failed.status(), status, "{name}: {label}");
            assert_eq!(
                rig.mem_read(BUF_A, 0x1000),
                sentinel[..0x1000],
                "{name}: {label}"
            );
            assert_eq!(rig.mem_read(BUF_B, 0x4000), sentinel, "{name}: {label}");
        }
        fail_midway.store(false, std::sync::atomic::Ordering::Relaxed);
    }
}

/// A write whose payload cannot be fetched whole (a PRP list entry that is not page aligned,
/// a listed page outside RAM) fails before the backend is called, also when the first pages
/// of the payload were readable.
#[test]
fn a_write_with_a_bad_listed_page_never_reaches_the_backend() {
    let (mut rig, disk, _, writes) = Rig::with_probed_disk();
    rig.mem_write(BUF_A, &pattern(0x1000, 1));
    rig.mem_write(BUF_B, &pattern(0x1000, 2));
    for (third, status) in [(BUF_C + 0x10, 0x13), (RAM_BYTES + 0x1000, 0x04)] {
        rig.mem_write(LIST, &BUF_B.to_le_bytes());
        rig.mem_write(LIST + 8, &third.to_le_bytes());
        let write = rig.io(Sqe::new(OPC_WRITE).nsid(1).prp(BUF_A, LIST).rw(60, 23));
        assert_eq!(write.status(), (0, status), "third page {third:#x}");
        assert_eq!(writes.load(std::sync::atomic::Ordering::Relaxed), 0);
        assert!(disk.bytes(60, 24).iter().all(|&byte| byte == 0));
    }
}

#[test]
fn other_io_opcodes_are_invalid_command_opcode() {
    let (mut rig, _) = Rig::with_disk();
    // Write Uncorrectable, Compare, Write Zeroes, Dataset Management, Verify, Copy.
    for opcode in [0x04, 0x05, 0x08, 0x09, 0x0C, 0x19, 0x7F, 0x80, 0xFF] {
        let cqe = rig.io(Sqe::new(opcode).nsid(1).prp(BUF_A, 0).rw(0, 0));
        assert_eq!(cqe.status(), (0, 0x01), "I/O opcode {opcode:#x}");
        assert!(cqe.dnr);
    }
}

#[test]
fn without_a_backend_io_is_namespace_not_ready_until_one_is_attached() {
    let mut rig = rig();
    rig.enable();
    rig.create_io_queues();
    for opcode in [OPC_READ, OPC_WRITE, OPC_FLUSH] {
        let cqe = rig.io(Sqe::new(opcode).nsid(1).prp(BUF_A, 0).rw(0, 0));
        assert_eq!(cqe.status(), (0, 0x82), "opcode {opcode}");
        assert!(!cqe.dnr);
    }
    // An invalid NSID is still reported as such, before the missing backend.
    let cqe = rig.io(Sqe::new(OPC_READ).nsid(2).prp(BUF_A, 0).rw(0, 0));
    assert_eq!(cqe.status(), (0, 0x0B));
    // The disk can only change while the controller is off.
    let disk = SharedBackend::new(DISK_SECTORS);
    assert_eq!(
        rig.nvme.attach_backend(Box::new(disk.clone())),
        Err(NvmeAttachError::ControllerEnabled)
    );
    rig.set_dword(0x14, 0);
    assert_eq!(
        rig.nvme.attach_backend(Box::new(EmptyBackend)),
        Err(NvmeAttachError::EmptyBackend)
    );
    rig.nvme.attach_backend(Box::new(disk.clone())).unwrap();
    rig.restart();
    let cqe = rig.io(Sqe::new(OPC_FLUSH).nsid(1));
    assert_eq!(cqe.status(), (0, 0));
    assert_eq!(disk.flushes(), 1);
}

#[test]
fn identify_namespace_follows_the_size_of_the_attached_backend() {
    let mut rig = rig();
    // The configured size (SECTORS) is replaced by the backend's.
    rig.nvme
        .attach_backend(Box::new(InMemoryBackend::new(DISK_SECTORS).unwrap()))
        .unwrap();
    rig.enable();
    let (cqe, page) = rig.identify(0, 1);
    assert_eq!(cqe.status(), (0, 0));
    for offset in [0, 8, 16] {
        assert_eq!(u64_at(&page, offset), DISK_SECTORS, "NSZE/NCAP/NUSE");
    }
    assert_eq!(page[26], 0, "FLBAS: format 0");
    assert_eq!(u32_at(&page, 128) >> 16 & 0xFF, 9, "LBAF0.LBADS = 9");
    let (_, controller) = rig.identify(1, 0);
    assert_eq!(
        u128::from_le_bytes(controller[280..296].try_into().unwrap()),
        u128::from(DISK_SECTORS) * 512,
        "TNVMCAP"
    );
    assert_eq!(controller[77], 8, "MDTS");
}

/// A disk that was filled before it became write protected.
fn protected_disk() -> (Rig, SharedBackend, Vec<u8>) {
    let mut rig = rig();
    let disk = SharedBackend::new(DISK_SECTORS);
    let content = pattern(1024, 7);
    disk.0.lock().unwrap().write_sectors(30, &content).unwrap();
    rig.nvme
        .attach_backend_read_only(Box::new(disk.clone()))
        .unwrap();
    rig.enable();
    rig.create_io_queues();
    (rig, disk, content)
}

#[test]
fn write_protected_namespace_reports_nsattr_bit_0_and_otherwise_matches_a_writable_one() {
    let (mut rig, _, _) = protected_disk();
    let (cqe, page) = rig.identify(0, 1);
    assert_eq!(cqe.status(), (0, 0));
    assert_eq!(page[99], 1, "NSATTR bit 0: Write Protected");
    let (mut writable, _) = Rig::with_disk();
    let (_, mut expected) = writable.identify(0, 1);
    assert_eq!(expected[99], 0, "a writable namespace leaves NSATTR clear");
    expected[99] = 1;
    assert_eq!(page, expected, "only NSATTR differs");
}

#[test]
fn write_to_a_protected_namespace_is_refused_before_the_payload_and_the_disk_are_touched() {
    let (mut rig, disk, content) = protected_disk();
    rig.mem_write(BUF_A, &pattern(512, 9));
    let write = rig.io(Sqe::new(OPC_WRITE).nsid(1).prp(BUF_A, 0).rw(30, 0));
    assert_eq!(write.status(), (0, 0x20), "Namespace is Write Protected");
    assert!(write.dnr, "a retry cannot succeed");
    // The payload is not fetched: a PRP outside RAM, which fails a writable
    // namespace with Data Transfer Error, still reports the protection.
    let bad_prp = rig.io(Sqe::new(OPC_WRITE)
        .nsid(1)
        .prp(RAM_BYTES + 0x1000, 0)
        .rw(30, 0));
    assert_eq!(bad_prp.status(), (0, 0x20));
    // FUA does not change it either.
    let fua = rig.io(Sqe::new(OPC_WRITE)
        .nsid(1)
        .prp(BUF_A, 0)
        .rw(30, 0)
        .cdw12_bits(1 << 30));
    assert_eq!(fua.status(), (0, 0x20));
    assert_eq!(disk.bytes(30, 2), content, "the disk is unchanged");
    assert_eq!(disk.flushes(), 0);
    // Checks that precede the write keep their precedence: LBA Out of Range and Invalid Field.
    let range = rig.io(Sqe::new(OPC_WRITE)
        .nsid(1)
        .prp(BUF_A, 0)
        .rw(DISK_SECTORS, 0));
    assert_eq!(range.status(), (0, 0x80));
    let field = rig.io(Sqe::new(OPC_WRITE)
        .nsid(1)
        .prp(BUF_A, 0)
        .rw(30, 0)
        .cdw12_bits(1 << 16));
    assert_eq!(field.status(), (0, 0x02));
    assert_eq!(disk.bytes(30, 2), content);
}

#[test]
fn a_protected_namespace_still_reads_and_flush_succeeds_without_touching_the_disk() {
    let (mut rig, disk, content) = protected_disk();
    let read = rig.io(Sqe::new(OPC_READ).nsid(1).prp(BUF_C, 0).rw(30, 1));
    assert_eq!(read.status(), (0, 0));
    assert_eq!(rig.mem_read(BUF_C, 1024), content);
    let flush = rig.io(Sqe::new(OPC_FLUSH).nsid(1));
    assert_eq!(flush.status(), (0, 0));
    assert_eq!(disk.flushes(), 0, "Flush does not reach a protected disk");
    // The other Flush checks still apply.
    assert_eq!(
        rig.io(Sqe::new(OPC_FLUSH).nsid(1).fuse(1)).status(),
        (0, 0x02)
    );
}

#[ignore = "requires an explicit small raw image in OD_NVME_PAYLOAD_IMAGE"]
#[test]
fn read_only_payload_image_round_trips_through_guest_queues() {
    let image_path = std::env::var("OD_NVME_PAYLOAD_IMAGE")
        .expect("set OD_NVME_PAYLOAD_IMAGE to an existing raw image");
    let image_path = std::path::Path::new(&image_path);
    assert!(
        image_path.is_absolute(),
        "payload image path must be absolute"
    );

    const MAX_IMAGE_BYTES: u64 = 64 * 1024 * 1024;
    let metadata = std::fs::metadata(image_path).expect("inspect payload image");
    assert!(
        metadata.is_file(),
        "payload image path must name a regular file"
    );
    assert!(
        (512..=MAX_IMAGE_BYTES).contains(&metadata.len()),
        "payload image must be between 512 bytes and 64 MiB"
    );

    let file = std::fs::File::open(image_path).expect("open payload image");
    let mut limited = std::io::Read::take(file, MAX_IMAGE_BYTES + 1);
    let mut image = Vec::new();
    std::io::Read::read_to_end(&mut limited, &mut image).expect("read payload image");
    assert!(
        (512..=MAX_IMAGE_BYTES as usize).contains(&image.len()),
        "payload image must be between 512 bytes and 64 MiB"
    );
    assert_eq!(
        image.len() % 512,
        0,
        "payload image must contain whole sectors"
    );

    let mut rig = rig();
    rig.nvme
        .attach_backend_read_only(Box::new(
            InMemoryBackend::from_bytes(image.clone()).unwrap(),
        ))
        .unwrap();
    rig.enable();
    rig.create_io_queues();

    let (identify, namespace) = rig.identify(0, 1);
    assert_eq!(identify.status(), (0, 0));
    assert_eq!(u64_at(&namespace, 0), (image.len() / 512) as u64);
    assert_eq!(namespace[99] & 1, 1, "namespace is write protected");

    rig.mem_write(BUF_A, &[0xA5; 512]);
    let write = rig.io(Sqe::new(OPC_WRITE).nsid(1).prp(BUF_A, 0).rw(0, 0));
    assert_eq!(write.status(), (0, 0x20), "Namespace is Write Protected");

    const POISON: [u8; 4096] = [0xA5; 4096];
    let mut offset = 0usize;
    while offset < image.len() {
        let chunk_len = (image.len() - offset).min(4096);
        let sector_count = chunk_len / 512;
        rig.mem_write(BUF_A, &POISON[..chunk_len]);
        let read = rig.io(Sqe::new(OPC_READ)
            .nsid(1)
            .prp(BUF_A, 0)
            .rw((offset / 512) as u64, (sector_count - 1) as u16));
        assert_eq!(read.status(), (0, 0), "read at byte offset {offset}");

        let actual = rig.mem_read(BUF_A, chunk_len);
        if let Some(index) = actual
            .iter()
            .zip(&image[offset..offset + chunk_len])
            .position(|(actual, expected)| actual != expected)
        {
            panic!("payload mismatch at byte offset {}", offset + index);
        }
        offset += chunk_len;
    }
}

#[test]
fn write_protection_survives_a_controller_reset_and_a_new_attach_clears_it() {
    let (mut protected, _, _) = protected_disk();
    protected.set_dword(0x14, 0);
    protected.sq_tail = 0;
    protected.cq_head = 0;
    protected.cq_phase = true;
    protected.mem_write(ACQ, &[0u8; CQE_BYTES * 2]);
    protected.enable();
    let (_, page) = protected.identify(0, 1);
    assert_eq!(page[99], 1, "the host-set flag is not guest state");
    // A new attachment while the controller is disabled replaces the flag.
    let mut again = rig();
    again
        .nvme
        .attach_backend_read_only(Box::new(InMemoryBackend::new(DISK_SECTORS).unwrap()))
        .unwrap();
    again
        .nvme
        .attach_backend(Box::new(InMemoryBackend::new(DISK_SECTORS).unwrap()))
        .unwrap();
    again.enable();
    let (_, page) = again.identify(0, 1);
    assert_eq!(page[99], 0);
}

#[test]
fn controller_read_only_policy_rejects_reattachment_after_reset() {
    let mut rig = rig();
    let mut bytes = vec![0u8; DISK_SECTORS as usize * 512];
    let content = pattern(512, 7);
    bytes[..512].copy_from_slice(&content);
    rig.nvme.enforce_read_only();
    rig.nvme
        .attach_backend(Box::new(super::ReadOnlyBytes(bytes.into())))
        .unwrap();
    rig.nvme.platform_reset();
    assert_eq!(
        rig.nvme
            .attach_backend(Box::new(InMemoryBackend::new(DISK_SECTORS * 2).unwrap())),
        Err(NvmeAttachError::BackendSealed)
    );
    rig.enable();
    let (_, page) = rig.identify(0, 1);
    assert_eq!(page[99], 1);
    assert_eq!(u64_at(&page, 0), DISK_SECTORS);
    rig.create_io_queues();
    assert_eq!(
        rig.io(Sqe::new(OPC_READ).nsid(1).prp(BUF_C, 0).rw(0, 0))
            .status(),
        (0, 0)
    );
    assert_eq!(rig.mem_read(BUF_C, 512), content);
    assert_eq!(
        rig.io(Sqe::new(OPC_WRITE).nsid(1).prp(BUF_A, 0).rw(0, 0))
            .status(),
        (0, 0x20)
    );
    assert_eq!(rig.io(Sqe::new(OPC_FLUSH).nsid(1)).status(), (0, 0));
}

#[test]
fn tools_owned_bytes_read_independently_of_primary_writes() {
    let mut primary = rig();
    let disk = SharedBackend::new(DISK_SECTORS);
    primary.nvme.attach_backend(Box::new(disk.clone())).unwrap();
    primary.enable();
    primary.create_io_queues();

    let mut tools = rig();
    let mut bytes = vec![0u8; DISK_SECTORS as usize * 512];
    let content = pattern(512, 7);
    bytes[30 * 512..31 * 512].copy_from_slice(&content);
    tools.nvme.enforce_read_only();
    tools
        .nvme
        .attach_backend(Box::new(super::ReadOnlyBytes(bytes.into())))
        .unwrap();
    tools.enable();
    tools.create_io_queues();
    primary.mem_write(BUF_A, &pattern(512, 9));
    assert_eq!(
        primary
            .io(Sqe::new(OPC_WRITE).nsid(1).prp(BUF_A, 0).rw(30, 0))
            .status(),
        (0, 0)
    );
    assert_eq!(
        tools
            .io(Sqe::new(OPC_READ).nsid(1).prp(BUF_C, 0).rw(30, 0))
            .status(),
        (0, 0)
    );
    assert_eq!(tools.mem_read(BUF_C, 512), content);
    assert_ne!(disk.bytes(30, 1), content);
}

#[test]
fn a_full_completion_queue_holds_back_writes_until_the_host_moves_the_head() {
    let (mut rig, disk) = Rig::with_disk();
    rig.mem_write(BUF_A, &[0x5A; 512]);
    // Three Flushes fill the 4-entry CQ (one slot stays free by definition).
    for _ in 0..3 {
        rig.io_queue(Sqe::new(OPC_FLUSH).nsid(1));
    }
    assert_eq!(rig.service().completions, 3);
    let cid = rig.io_queue(Sqe::new(OPC_WRITE).nsid(1).prp(BUF_A, 0).rw(7, 0));
    let report = rig.service();
    assert_eq!((report.commands, report.completions), (0, 0));
    assert!(
        disk.bytes(7, 1).iter().all(|&b| b == 0),
        "the write is not executed while its completion has no room"
    );
    // The host consumes the three completions; the write then runs.
    for _ in 0..3 {
        assert!(rig.io_poll().is_some());
    }
    let report = rig.service();
    assert_eq!((report.commands, report.completions), (1, 1));
    assert_eq!(disk.bytes(7, 1), vec![0x5A; 512]);
    let cqe = rig.io_poll().unwrap();
    assert_eq!((cqe.cid, cqe.status()), (cid, (0, 0)));
}

#[test]
fn io_on_a_submission_queue_that_does_not_exist_is_not_executed() {
    let mut rig = Rig::enabled();
    // No I/O queue exists: the doorbell is the invalid-register event, the
    // command in memory is never fetched and no completion appears.
    rig.mem_write(IO_SQ, &Sqe::new(OPC_FLUSH).nsid(1).raw(0x900));
    rig.set_dword(IO1_SQ_DOORBELL, 1);
    let report = rig.service();
    assert_eq!((report.commands, report.completions), (0, 0));
    assert_eq!(rig.dword(0x1C) & 0b11, 1, "the controller stays ready");
    // Queue ids that were never created: Invalid Queue Identifier.
    let cqe = rig.admin(Sqe::new(OPC_DELETE_SQ).cdw(1, 0));
    assert_eq!(cqe.status(), (1, 0x01));
    // After Delete I/O SQ the queue is gone again.
    rig.create_io_queues();
    assert_eq!(
        rig.admin(Sqe::new(OPC_DELETE_SQ).cdw(1, 0)).status(),
        (0, 0)
    );
    rig.mem_write(IO_SQ, &Sqe::new(OPC_FLUSH).nsid(1).raw(0x901));
    rig.set_dword(IO1_SQ_DOORBELL, 1);
    let report = rig.service();
    assert_eq!((report.commands, report.completions), (0, 0));
    assert_eq!(
        rig.admin(Sqe::new(OPC_DELETE_CQ).cdw(1, 0)).status(),
        (0, 0)
    );
}

#[test]
fn smart_health_log_counts_host_io_commands_and_data_units() {
    let (mut rig, _) = Rig::with_disk();
    rig.mem_write(BUF_A, &pattern(0x1000, 2));
    // 8 sectors written twice, read once; 16 sectors written in total.
    for _ in 0..2 {
        rig.io(Sqe::new(OPC_WRITE).nsid(1).prp(BUF_A, 0).rw(0, 7));
    }
    rig.io(Sqe::new(OPC_READ).nsid(1).prp(BUF_B, 0).rw(0, 7));
    // Failed commands are not counted.
    rig.io(Sqe::new(OPC_READ).nsid(1).prp(BUF_B, 0).rw(DISK_SECTORS, 0));
    let (cqe, page) = rig.log_page(0x02, 512, 0, true);
    assert_eq!(cqe.status(), (0, 0));
    assert_eq!(
        u64_at(&page, 32),
        1,
        "data units read (1000 sectors, rounded up)"
    );
    assert_eq!(u64_at(&page, 48), 1, "data units written");
    assert_eq!(u64_at(&page, 64), 1, "host read commands");
    assert_eq!(u64_at(&page, 80), 2, "host write commands");
    assert_eq!(u64_at(&page, 176), 1, "the failed read is in the error log");
}

#[test]
fn one_command_service_alternates_between_io_queues() {
    let mut rig = rig();
    rig.nvme
        .attach_backend(Box::new(InMemoryBackend::new(8).unwrap()))
        .unwrap();
    rig.enable();
    assert_eq!(
        rig.admin(Sqe::new(OPC_SET_FEATURES).cdw(0x01, 0)).status(),
        (0, 0)
    );
    rig.create_io_queues();
    let sq2 = IO_SQ + 0x1000;
    let cq2 = IO_CQ + 0x1000;
    let qsize = 2 | (3 << 16);
    assert_eq!(
        rig.admin(Sqe::new(OPC_CREATE_CQ).prp(cq2, 0).cdw(qsize, 1))
            .status(),
        (0, 0)
    );
    assert_eq!(
        rig.admin(
            Sqe::new(OPC_CREATE_SQ)
                .prp(sq2, 0)
                .cdw(qsize, 1 | (2 << 16))
        )
        .status(),
        (0, 0)
    );
    for index in 0..2u16 {
        let offset = u64::from(index) * SQE_BYTES as u64;
        rig.mem_write(IO_SQ + offset, &Sqe::new(0x00).nsid(1).raw(0x40 + index));
        rig.mem_write(sq2 + offset, &Sqe::new(0x00).nsid(1).raw(0x50 + index));
    }
    rig.set_dword(IO1_SQ_DOORBELL, 2);
    rig.set_dword(IO1_SQ_DOORBELL + 8, 2);

    let mut committed = Vec::new();
    for _ in 0..4 {
        let report = rig
            .nvme
            .try_service_one_pending_ram(rig.bus.physical_memory(), |range| {
                committed.push(range.start().get())
            })
            .unwrap();
        assert_eq!(report.commands, 1);
    }
    let cqe_bytes = CQE_BYTES as u64;
    assert_eq!(
        committed,
        [IO_CQ, cq2, IO_CQ + cqe_bytes, cq2 + cqe_bytes],
        "a producer on one queue must not starve the other"
    );
}

#[test]
fn independent_pci_endpoints_keep_their_bar_decode_and_msix_tables() {
    use crate::{BusDevice, DeviceAccess, IoSpace, LocalApic};
    let apic = LocalApic::new().handle();
    let (mut first, _, first_fn) = NvmeDevice::new_pci(config(), apic.clone()).unwrap();
    let (mut second, _, second_fn) = NvmeDevice::new_pci_at(config(), apic, 0xfc04_0000).unwrap();
    assert!(matches!(
        NvmeDevice::new_pci_at(config(), LocalApic::new().handle(), 0xfc04_1000),
        Err(NvmeConfigError::InvalidPciBar)
    ));
    let mut ecam = crate::pci_ecam::PciEcam::new();
    ecam.add_function(0, 4, 0, Box::new(first_fn)).unwrap();
    ecam.add_function(0, 8, 0, Box::new(second_fn)).unwrap();
    let cfg = |slot: u64, register: u64| DeviceAccess {
        space: IoSpace::Mmio,
        offset: (slot << 15) + register,
        width: AccessWidth::Dword,
    };
    let bar = |offset| DeviceAccess {
        space: IoSpace::Mmio,
        offset,
        width: AccessWidth::Dword,
    };
    assert_eq!(ecam.read(cfg(4, 0x08)).unwrap() >> 8, 0x010802);
    assert_eq!(ecam.read(cfg(8, 0x08)).unwrap() >> 8, 0x010802);
    assert_eq!(ecam.read(cfg(4, 0x10)).unwrap(), 0xfc00_4004);
    assert_eq!(ecam.read(cfg(8, 0x10)).unwrap(), 0xfc04_0004);
    ecam.write(cfg(4, 0x04), 6).unwrap();
    ecam.write(cfg(8, 0x04), 6).unwrap();
    assert_ne!(first.read(bar(0)).unwrap(), u32::MAX as u64);
    assert_ne!(second.read(bar(0)).unwrap(), u32::MAX as u64);
    ecam.write(cfg(4, 0x50), 0x8000_0000).unwrap();
    assert_ne!(ecam.read(cfg(4, 0x50)).unwrap() & 0x8000_0000, 0);
    assert_eq!(ecam.read(cfg(8, 0x50)).unwrap() & 0x8000_0000, 0);
    first.write(bar(0x2000), 0xfee0_0000).unwrap();
    second.write(bar(0x2000), 0xfee0_1000).unwrap();
    assert_eq!(first.read(bar(0x2000)).unwrap(), 0xfee0_0000);
    assert_eq!(second.read(bar(0x2000)).unwrap(), 0xfee0_1000);
    ecam.write(cfg(8, 0x10), 0xfc00_4000).unwrap();
    assert_eq!(second.read(bar(0)).unwrap(), u32::MAX as u64);
    assert_ne!(first.read(bar(0)).unwrap(), u32::MAX as u64);
    ecam.write(cfg(8, 0x10), 0xfc04_0000).unwrap();
    assert_eq!(second.read(bar(0x2000)).unwrap(), 0xfee0_1000);
}
