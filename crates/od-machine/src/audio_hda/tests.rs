//! Tests of the audio controller (S11-42) through the PCI function and `MachineBus`, the way a
//! driver uses it: registers, CORB/RIRB in guest RAM, a BDL and its buffers, a recording sink and
//! a virtual clock moved by the test. Contract: `docs/specs/AUDIO_DEVICE.md`.
// 12-bit verbs are written as `0x<verb>_<payload>` (`0xF00_04`: Get Parameter 04h).
#![allow(clippy::unusual_byte_groupings)]

use super::codec::{PIN_CONFIG_DEFAULT, SUBSYSTEM_ID};
use super::irq_source::HdaIoapicIrqSource;
use super::regs::*;
use super::stream::MAX_BLOCKS_PER_SERVICE;
use super::*;
use crate::audio_sink::AUDIO_BLOCK_SAMPLES;
use crate::{
    BusAccessError, GuestPhysicalAddress, MachineMemoryMap, MemoryRegionKind, MemoryRegionSpec,
    MmioBinding, RamLimits,
};

const RAM_BYTES: u64 = 16 << 20;
const CORB: u64 = 0x1_0000;
const RIRB: u64 = 0x1_1000;
const BDL: u64 = 0x2_0000;
const POSITION: u64 = 0x3_0000;
const BUFFER: u64 = 0x10_0000;
/// Not mapped at all.
const UNMAPPED: u64 = 0x8000_0000;
const COMMAND_MSE: u32 = 1 << 1;
const COMMAND_BME: u32 = 1 << 2;
/// 10 ms of the stream.
const BLOCK_NS: u64 = 10_000_000;
const BLOCK: u64 = AUDIO_BLOCK_BYTES as u64;

#[derive(Default)]
struct Recording {
    blocks: Vec<AudioBlock>,
    flushes: u32,
    refuse: bool,
}

#[derive(Clone, Default)]
struct RecordingSink(Arc<Mutex<Recording>>);

impl RecordingSink {
    fn get(&self) -> std::sync::MutexGuard<'_, Recording> {
        self.0.lock().unwrap()
    }
}

impl AudioSink for RecordingSink {
    fn write_block(&mut self, block: &AudioBlock) -> AudioWriteResult {
        let mut recording = self.get();
        if recording.refuse {
            return AudioWriteResult::Dropped;
        }
        recording.blocks.push(*block);
        AudioWriteResult::Accepted
    }

    fn flush(&mut self) {
        self.get().flushes += 1;
    }
}

struct Rig {
    bus: MachineBus,
    pci: HdaPciFunction,
    audio: HdaHandle,
    clock: VirtualClockHandle,
    sink: RecordingSink,
}

/// The controller with decoding and bus mastering on, out of reset, a sink attached.
fn rig() -> Rig {
    let mut rig = bare_rig();
    rig.pci
        .config_write(0x04, AccessWidth::Word, COMMAND_MSE | COMMAND_BME);
    rig.set32(GCTL, GCTL_CRST);
    rig
}

fn bare_rig() -> Rig {
    build_rig(true)
}

fn build_rig(attach_sink: bool) -> Rig {
    build_rig_with(attach_sink, Vec::new())
}

/// The controller's BAR and RAM, plus `extra` MMIO devices (base, size, device).
fn build_rig_with(attach_sink: bool, extra: Vec<(u64, u64, Box<dyn BusDevice>)>) -> Rig {
    let clock = VirtualClockHandle::new(1_000_000_000).unwrap();
    let (device, audio, pci) = HdaDevice::new_pci(clock.clone());
    let range =
        |start, len| GuestPhysicalRange::new(GuestPhysicalAddress::new(start), len).unwrap();
    let mut regions = vec![
        MemoryRegionSpec::new(range(0, RAM_BYTES), MemoryRegionKind::Ram),
        MemoryRegionSpec::new(
            range(HDA_PCI_BAR_BASE, HDA_PCI_BAR_BYTES),
            MemoryRegionKind::Mmio,
        ),
    ];
    let mut devices: Vec<Box<dyn BusDevice>> = vec![Box::new(device)];
    let mut bindings = vec![MmioBinding {
        region_start: GuestPhysicalAddress::new(HDA_PCI_BAR_BASE),
        device_index: 0,
    }];
    for (base, size, device) in extra {
        regions.push(MemoryRegionSpec::new(
            range(base, size),
            MemoryRegionKind::Mmio,
        ));
        bindings.push(MmioBinding {
            region_start: GuestPhysicalAddress::new(base),
            device_index: devices.len(),
        });
        devices.push(device);
    }
    let map = MachineMemoryMap::new(36, regions).unwrap();
    let bus = MachineBus::new(map, RamLimits::new(RAM_BYTES), devices, bindings, vec![]).unwrap();
    let sink = RecordingSink::default();
    if attach_sink {
        audio.attach_sink(Box::new(sink.clone())).unwrap();
    }
    Rig {
        bus,
        pci,
        audio,
        clock,
        sink,
    }
}

impl Rig {
    fn read(&mut self, offset: u64, width: AccessWidth) -> Result<u64, BusAccessError> {
        self.bus
            .read_physical(GuestPhysicalAddress::new(HDA_PCI_BAR_BASE + offset), width)
    }

    fn write(&mut self, offset: u64, width: AccessWidth, value: u64) -> Result<(), BusAccessError> {
        self.bus.write_physical(
            GuestPhysicalAddress::new(HDA_PCI_BAR_BASE + offset),
            width,
            value,
            |_| {},
        )
    }

    fn get8(&mut self, offset: u64) -> u8 {
        self.read(offset, AccessWidth::Byte).unwrap() as u8
    }
    fn get16(&mut self, offset: u64) -> u16 {
        self.read(offset, AccessWidth::Word).unwrap() as u16
    }
    fn get32(&mut self, offset: u64) -> u32 {
        self.read(offset, AccessWidth::Dword).unwrap() as u32
    }
    fn set8(&mut self, offset: u64, value: u8) {
        self.write(offset, AccessWidth::Byte, value.into()).unwrap();
    }
    fn set16(&mut self, offset: u64, value: u16) {
        self.write(offset, AccessWidth::Word, value.into()).unwrap();
    }
    fn set32(&mut self, offset: u64, value: u32) {
        self.write(offset, AccessWidth::Dword, value.into())
            .unwrap();
    }

    fn device_error<T: std::fmt::Debug>(result: Result<T, BusAccessError>) -> DeviceError {
        match result {
            Err(BusAccessError::Device { source, .. }) => source,
            other => panic!("expected a device error, got {other:?}"),
        }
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

    fn mem32(&mut self, address: u64) -> u32 {
        u32::from_le_bytes(self.mem_read(address, 4).try_into().unwrap())
    }

    fn service(&mut self) -> HdaServiceReport {
        self.audio.service(&mut self.bus, |_| {})
    }

    fn advance(&self, ns: u64) {
        self.clock.advance_standalone(ns).unwrap();
    }

    fn now(&self) -> u64 {
        self.clock.snapshot().now_ns()
    }

    /// CORB at [`CORB`] and RIRB at [`RIRB`], both running, a response interrupt per batch.
    fn start_command_rings(&mut self) {
        self.set32(CORBLBASE, CORB as u32);
        self.set32(CORBUBASE, 0);
        self.set16(CORBRP, CORBRP_RST);
        assert_eq!(self.get16(CORBRP), CORBRP_RST, "the reset reads back");
        self.set16(CORBRP, 0);
        self.set16(CORBWP, 0);
        self.set32(RIRBLBASE, RIRB as u32);
        self.set32(RIRBUBASE, 0);
        self.set16(RIRBWP, RIRBWP_RST);
        self.set16(RINTCNT, 1);
        self.set8(RIRBCTL, RIRBCTL_DMAEN | RIRBCTL_RINTCTL);
        self.set8(CORBCTL, CORBCTL_RUN);
    }

    /// Queues `commands` in the CORB, services once and returns the responses written to the
    /// RIRB since the last call (with their extended words).
    fn send(&mut self, commands: &[u32]) -> Vec<(u32, u32)> {
        let first_rirb = self.get16(RIRBWP) as u8;
        let mut wp = self.get16(CORBWP) as u8;
        for command in commands {
            wp = wp.wrapping_add(1);
            self.mem_write(CORB + u64::from(wp) * 4, &command.to_le_bytes());
        }
        self.set16(CORBWP, u16::from(wp));
        self.service();
        assert_eq!(self.get16(CORBRP) as u8, wp, "every command was fetched");
        let last = self.get16(RIRBWP) as u8;
        let mut responses = Vec::new();
        let mut slot = first_rirb;
        while slot != last {
            slot = slot.wrapping_add(1);
            let entry = self.mem_read(RIRB + u64::from(slot) * 8, 8);
            responses.push((
                u32::from_le_bytes(entry[0..4].try_into().unwrap()),
                u32::from_le_bytes(entry[4..8].try_into().unwrap()),
            ));
        }
        responses
    }

    /// One verb through the CORB; its solicited response.
    fn verb(&mut self, nid: u8, verb: u32) -> u32 {
        let responses = self.send(&[command(nid, verb)]);
        assert_eq!(responses.len(), 1, "one response for {verb:#x}");
        assert_eq!(responses[0].1, 0, "codec 0, solicited");
        responses[0].0
    }

    /// The codec path for stream tag `tag`: converter on the tag, pin output on.
    fn open_codec_path(&mut self, tag: u8) {
        self.start_command_rings();
        self.verb(2, 0x706_00 | (u32::from(tag) << 4));
        self.verb(
            3,
            0x707_00 | u32::from(super::codec::PIN_CONTROL_OUT_ENABLE),
        );
        // The driver has taken the responses.
        self.set8(RIRBSTS, RIRBSTS_RINTFL);
    }

    /// A BDL of `entries` (address, length, IOC) at [`BDL`], CBL as their sum, LVI, the 48 kHz
    /// 16-bit stereo format and stream tag 1.
    fn program_stream(&mut self, entries: &[(u64, u32, bool)]) {
        for (index, (address, length, ioc)) in entries.iter().enumerate() {
            let mut entry = [0u8; 16];
            entry[0..8].copy_from_slice(&address.to_le_bytes());
            entry[8..12].copy_from_slice(&length.to_le_bytes());
            entry[12] = u8::from(*ioc);
            self.mem_write(BDL + index as u64 * 16, &entry);
        }
        let cbl: u32 = entries.iter().map(|entry| entry.1).sum();
        self.set32(SD0BDPL, BDL as u32);
        self.set32(SD0BDPU, 0);
        self.set32(SD0CBL, cbl);
        self.set16(SD0LVI, entries.len() as u16 - 1);
        self.set16(SD0FMT, SDFMT_48K_16BIT_STEREO);
        self.set8(SD0CTL + 2, 1 << 4);
    }

    /// Sets or clears bits of the first SDnCTL byte, as drivers do with a read-modify-write.
    fn set_ctl_bits(&mut self, bits: u32, on: bool) {
        let ctl = self.get8(SD0CTL);
        let ctl = if on {
            ctl | bits as u8
        } else {
            ctl & !(bits as u8)
        };
        self.set8(SD0CTL, ctl);
    }

    fn run(&mut self) {
        self.set_ctl_bits(SDCTL_RUN, true);
    }

    fn stop(&mut self) {
        self.set_ctl_bits(SDCTL_RUN, false);
    }

    fn counters(&self) -> HdaCounters {
        self.audio.counters()
    }
}

fn command(nid: u8, verb: u32) -> u32 {
    (u32::from(nid) << 20) | verb
}

/// A cyclic buffer of `bytes` at [`BUFFER`] whose 16-bit samples count up from 0.
fn fill_counting(rig: &mut Rig, bytes: usize) {
    let data: Vec<u8> = (0..bytes / 2)
        .flat_map(|index| (index as i16).to_le_bytes())
        .collect();
    rig.mem_write(BUFFER, &data);
}

/// The samples of the counting buffer from byte `start` on, wrapping at `cbl`.
fn counting_block(start: u64, cbl: u64) -> AudioBlock {
    let mut block = [0i16; AUDIO_BLOCK_SAMPLES];
    for (index, sample) in block.iter_mut().enumerate() {
        *sample = (((start + index as u64 * 2) % cbl) / 2) as i16;
    }
    block
}

/// Two 25 ms entries (4 800 bytes each), IOC on both, a playing codec path, RUN at time 0.
fn running_rig() -> Rig {
    let mut rig = rig();
    fill_counting(&mut rig, 9600);
    rig.open_codec_path(1);
    rig.program_stream(&[(BUFFER, 4800, true), (BUFFER + 4800, 4800, true)]);
    rig.run();
    rig
}

// ---------------------------------------------------------------- PCI function

#[test]
fn the_pci_function_has_the_contract_identity_class_bar_and_inta() {
    let mut rig = bare_rig();
    assert_eq!(rig.pci.config_read(0x00, AccessWidth::Dword), 0x2668_8086);
    assert_eq!(
        rig.pci.config_read(0x08, AccessWidth::Dword),
        0x0403_0001,
        "class 040300, revision 1"
    );
    // A 64-bit memory BAR (type 10b) below 4 GiB.
    assert_eq!(
        rig.pci.config_read(0x10, AccessWidth::Dword),
        HDA_PCI_BAR_BASE as u32 | 0x4
    );
    assert_eq!(rig.pci.config_read(0x14, AccessWidth::Dword), 0);
    assert_eq!(rig.pci.config_read(0x3D, AccessWidth::Byte), 1, "INTA");
    // The BAR sizing probe sees 16 KiB.
    rig.pci.config_write(0x10, AccessWidth::Dword, 0xFFFF_FFFF);
    assert_eq!(
        rig.pci.config_read(0x10, AccessWidth::Dword) & !0xF,
        !(HDA_PCI_BAR_BYTES as u32 - 1)
    );
}

#[test]
fn registers_read_all_ones_and_ignore_writes_until_memory_decoding_is_on() {
    let mut rig = bare_rig();
    assert_eq!(rig.get32(GCAP), 0xFFFF_FFFF);
    assert_eq!(rig.get8(VMAJ), 0xFF);
    rig.set32(GCTL, GCTL_CRST);
    rig.pci.config_write(0x04, AccessWidth::Word, COMMAND_MSE);
    assert_eq!(rig.get32(GCTL), 0, "the write before MSE was dropped");
}

#[test]
fn command_io_bit_is_not_implemented() {
    let mut rig = bare_rig();
    rig.pci.config_write(0x04, AccessWidth::Word, 0x7);
    assert_eq!(rig.pci.config_read(0x04, AccessWidth::Word) & 0x7, 0x6);
}

// ---------------------------------------------------------------- global registers

#[test]
fn capability_registers_have_the_contract_values_at_every_width() {
    let mut rig = rig();
    assert_eq!(
        rig.get16(GCAP),
        0x1001,
        "OSS 1, ISS 0, BSS 0, one SDO, 64OK"
    );
    assert_eq!(rig.get8(VMIN), 0);
    assert_eq!(rig.get8(VMAJ), 1);
    assert_eq!(rig.get32(GCAP), 0x0100_1001);
    assert_eq!(rig.get16(OUTPAY), 0x3C);
    assert_eq!(rig.get16(INPAY), 0x1D);
    assert_eq!(rig.get16(OUTSTRMPAY), 0);
    assert_eq!(rig.get16(INSTRMPAY), 0);
    assert_eq!(rig.get8(CORBSIZE), 0x42, "256 entries only");
    assert_eq!(rig.get8(RIRBSIZE), 0x42);
    assert_eq!(rig.get16(SD0FIFOS), 1920);
    assert_eq!(
        rig.read(GCAP, AccessWidth::Qword).unwrap(),
        0x001D_003C_0100_1001
    );
    // Read-only registers ignore writes.
    rig.set16(GCAP, 0);
    rig.set8(CORBSIZE, 0);
    assert_eq!(rig.get16(GCAP), 0x1001);
    assert_eq!(rig.get8(CORBSIZE), 0x42);
}

#[test]
fn misaligned_out_of_range_and_unmodelled_accesses() {
    let mut rig = rig();
    assert_eq!(
        Rig::device_error(rig.read(0x2, AccessWidth::Dword)),
        DeviceError::Misaligned
    );
    assert_eq!(
        Rig::device_error(rig.read(0x1, AccessWidth::Word)),
        DeviceError::Misaligned
    );
    assert_eq!(
        Rig::device_error(rig.read(0x4, AccessWidth::Qword)),
        DeviceError::Misaligned
    );
    // Offsets beyond the registers but inside the BAR read 0 and are counted.
    assert_eq!(rig.get32(0x1000), 0);
    rig.set32(0x1000, 1);
    assert_eq!(rig.counters().unmodelled_reads, 1);
    assert_eq!(rig.counters().unmodelled_writes, 1);
}

#[test]
fn controller_reset_holds_the_registers_and_leaving_it_reports_the_codec() {
    let mut rig = bare_rig();
    rig.pci
        .config_write(0x04, AccessWidth::Word, COMMAND_MSE | COMMAND_BME);
    assert_eq!(rig.get32(GCTL), 0, "CRST is 0 after power-on");
    rig.set32(INTCTL, INT_GIE);
    assert_eq!(rig.get32(INTCTL), 0, "writes have no effect in reset");
    rig.set16(WAKEEN, 1);
    assert_eq!(rig.get16(WAKEEN), 1, "except WAKEEN");
    rig.set32(GCTL, GCTL_CRST | GCTL_UNSOL);
    assert_eq!(rig.get32(GCTL), GCTL_CRST | GCTL_UNSOL);
    assert_eq!(
        rig.get16(STATESTS),
        SDIN0,
        "the codec on SDIN0 asks for an address"
    );
    // STATESTS is RW1C.
    rig.set16(STATESTS, SDIN0);
    assert_eq!(rig.get16(STATESTS), 0);
    // Back into reset: the registers return to their defaults, WAKEEN stays, the sink flushes.
    rig.set32(INTCTL, INT_GIE);
    rig.set32(CORBLBASE, CORB as u32);
    rig.set32(GCTL, 0);
    assert_eq!(rig.get32(GCTL), 0);
    assert_eq!(rig.get32(INTCTL), 0);
    assert_eq!(rig.get32(CORBLBASE), 0);
    assert_eq!(rig.get16(WAKEEN), 1);
    assert_eq!(rig.sink.get().flushes, 1);
    assert_eq!(rig.counters().controller_resets, 1);
}

#[test]
fn a_state_change_with_wakeen_is_a_controller_interrupt() {
    let mut rig = bare_rig();
    rig.pci
        .config_write(0x04, AccessWidth::Word, COMMAND_MSE | COMMAND_BME);
    rig.set16(WAKEEN, 1);
    rig.set32(GCTL, GCTL_CRST);
    rig.set32(INTCTL, INT_GIE | INT_CIE);
    assert_eq!(rig.get32(INTSTS), INT_GIE | INT_CIE);
    assert!(rig.audio.sample_pci_interrupts());
    // Command.INTx Disable gates the line, not the status.
    rig.pci.config_write(
        0x04,
        AccessWidth::Word,
        COMMAND_MSE | COMMAND_BME | u32::from(COMMAND_INTX_DISABLE),
    );
    assert!(!rig.audio.sample_pci_interrupts());
    assert_eq!(rig.get32(INTSTS), INT_GIE | INT_CIE);
    rig.pci
        .config_write(0x04, AccessWidth::Word, COMMAND_MSE | COMMAND_BME);
    // The PCI status bit follows the line.
    assert_ne!(rig.pci.config_read(0x06, AccessWidth::Word) & (1 << 3), 0);
    rig.set16(STATESTS, SDIN0);
    assert!(!rig.audio.sample_pci_interrupts());
    assert_eq!(rig.get32(INTSTS), 0);
}

#[test]
fn the_wall_clock_counts_24_mhz_of_virtual_time_from_leaving_reset() {
    let mut rig = bare_rig();
    rig.pci
        .config_write(0x04, AccessWidth::Word, COMMAND_MSE | COMMAND_BME);
    rig.advance(5_000);
    assert_eq!(rig.get32(WALCLK), 0, "0 in reset");
    rig.set32(GCTL, GCTL_CRST);
    rig.advance(1_000_000);
    assert_eq!(rig.get32(WALCLK), 24_000);
    assert_eq!(rig.get32(WALCLKA), 24_000, "the alias");
    // It wraps at 32 bits (about 179 s).
    rig.advance(179_000_000_000);
    let ticks = (179_001_000_000u128 * 24 / 1000) as u32;
    assert_eq!(rig.get32(WALCLK), ticks);
}

#[test]
fn flush_control_completes_at_once() {
    let mut rig = rig();
    rig.set32(GCTL, GCTL_CRST | GCTL_FCNTRL);
    assert_eq!(rig.get16(GSTS), GSTS_FSTS);
    assert_eq!(rig.get32(GCTL), GCTL_CRST);
    rig.set16(GSTS, GSTS_FSTS);
    assert_eq!(rig.get16(GSTS), 0);
}

#[test]
fn base_registers_keep_128_byte_alignment() {
    let mut rig = rig();
    for register in [CORBLBASE, RIRBLBASE, SD0BDPL] {
        rig.set32(register, 0x1234_56FF);
        assert_eq!(rig.get32(register), 0x1234_5680, "{register:#x}");
    }
    rig.set32(DPLBASE, 0x1234_56FF);
    assert_eq!(rig.get32(DPLBASE), 0x1234_5681, "bit 0 enables the buffer");
    rig.set32(CORBUBASE, 0xDEAD_BEEF);
    assert_eq!(rig.get32(CORBUBASE), 0xDEAD_BEEF, "64-bit addresses (64OK)");
    rig.write(CORBLBASE, AccessWidth::Qword, 0x1_0000_0100)
        .unwrap();
    assert_eq!(rig.get32(CORBLBASE), 0x100);
    assert_eq!(rig.get32(CORBUBASE), 1);
}

// ---------------------------------------------------------------- CORB, RIRB and the codec

#[test]
fn corb_commands_get_rirb_responses_with_a_response_interrupt() {
    let mut rig = rig();
    rig.start_command_rings();
    rig.set32(INTCTL, INT_GIE | INT_CIE);
    let responses = rig.send(&[
        command(0, 0xF00_00),
        command(0, 0xF00_02),
        command(0, 0xF00_04),
        command(1, 0xF00_04),
        command(1, 0xF00_05),
    ]);
    assert_eq!(
        responses,
        vec![
            (HDA_CODEC_VENDOR_DEVICE_ID, 0),
            (0x0010_0100, 0),
            (0x0001_0001, 0),
            (0x0002_0002, 0),
            (0x0000_0001, 0)
        ]
    );
    assert_eq!(rig.get16(RIRBWP), 5);
    assert_eq!(rig.get8(RIRBSTS), RIRBSTS_RINTFL);
    assert_eq!(rig.get32(INTSTS), INT_GIE | INT_CIE);
    assert!(rig.audio.sample_pci_interrupts());
    rig.set8(RIRBSTS, RIRBSTS_RINTFL);
    assert!(!rig.audio.sample_pci_interrupts());
    assert_eq!(rig.counters().verbs, 5);
    assert_eq!(rig.counters().unsupported_verbs, 0);
}

#[test]
fn the_rings_wrap_after_256_entries_and_the_pointers_reset() {
    let mut rig = rig();
    rig.start_command_rings();
    for _ in 0..3 {
        let commands = vec![command(0, 0xF00_00); 100];
        let responses = rig.send(&commands);
        assert_eq!(responses.len(), 100);
        assert!(
            responses
                .iter()
                .all(|&(r, _)| r == HDA_CODEC_VENDOR_DEVICE_ID)
        );
    }
    assert_eq!(rig.get16(CORBRP), 300 % 256);
    assert_eq!(rig.get16(RIRBWP), 300 % 256);
    // The pointer resets (with the engines stopped, as software does).
    rig.set8(CORBCTL, 0);
    rig.set8(RIRBCTL, 0);
    rig.set16(CORBRP, CORBRP_RST);
    rig.set16(CORBRP, 0);
    rig.set16(RIRBWP, RIRBWP_RST);
    assert_eq!(rig.get16(CORBRP), 0);
    assert_eq!(rig.get16(RIRBWP), 0, "RIRBWPRST reads 0");
}

#[test]
fn commands_wait_for_corbrun_and_responses_without_rirb_dma_are_an_overrun() {
    let mut rig = rig();
    rig.start_command_rings();
    rig.set8(CORBCTL, 0);
    rig.mem_write(CORB + 4, &command(0, 0xF00_00).to_le_bytes());
    rig.set16(CORBWP, 1);
    rig.service();
    assert_eq!(rig.get16(CORBRP), 0, "the CORB engine is stopped");
    rig.set8(RIRBCTL, RIRBCTL_OIC);
    rig.set8(CORBCTL, CORBCTL_RUN);
    rig.set32(INTCTL, INT_GIE | INT_CIE);
    rig.service();
    assert_eq!(rig.get16(CORBRP), 1);
    assert_eq!(rig.get16(RIRBWP), 0);
    assert_eq!(rig.get8(RIRBSTS), RIRBSTS_OIS);
    assert_eq!(rig.counters().rirb_overruns, 1);
    assert!(rig.audio.sample_pci_interrupts(), "RIRBOIC");
}

#[test]
fn a_corb_outside_ram_is_a_memory_error_that_stops_the_engine() {
    let mut rig = rig();
    rig.start_command_rings();
    rig.set8(CORBCTL, 0);
    rig.set32(CORBLBASE, UNMAPPED as u32);
    rig.set8(CORBCTL, CORBCTL_RUN | CORBCTL_CMEIE);
    rig.set16(CORBWP, 1);
    rig.set32(INTCTL, INT_GIE | INT_CIE);
    rig.service();
    assert_eq!(rig.get8(CORBSTS), CORBSTS_CMEI);
    assert_eq!(rig.get8(CORBCTL) & CORBCTL_RUN, 0);
    assert_eq!(rig.get16(CORBRP), 0);
    assert_eq!(rig.counters().dma_errors, 1);
    assert!(rig.audio.sample_pci_interrupts());
    rig.set8(CORBSTS, CORBSTS_CMEI);
    assert!(!rig.audio.sample_pci_interrupts());
    // A CORB at the very end of the address space does not overflow the address arithmetic.
    rig.set32(CORBLBASE, 0xFFFF_FF80);
    rig.set32(CORBUBASE, 0xFFFF_FFFF);
    rig.set8(CORBCTL, CORBCTL_RUN);
    rig.service();
    assert_eq!(rig.get8(CORBSTS), CORBSTS_CMEI);
}

#[test]
fn without_bus_mastering_nothing_is_fetched() {
    let mut rig = rig();
    rig.start_command_rings();
    rig.pci.config_write(0x04, AccessWidth::Word, COMMAND_MSE);
    rig.mem_write(CORB + 4, &command(0, 0xF00_00).to_le_bytes());
    rig.set16(CORBWP, 1);
    assert_eq!(rig.service(), HdaServiceReport::default());
    assert_eq!(rig.get16(CORBRP), 0);
}

#[test]
fn the_codec_reports_the_contract_topology_and_capabilities() {
    let mut rig = rig();
    rig.start_command_rings();
    let parameter = |rig: &mut Rig, nid: u8, id: u32| rig.verb(nid, 0xF00_00 | id);
    // Audio Function Group.
    assert_eq!(
        parameter(&mut rig, 1, 0x08),
        0,
        "no beep, delays per widget"
    );
    assert_eq!(
        parameter(&mut rig, 1, 0x0A),
        (1 << 17) | (1 << 6),
        "16 bit, 48 kHz"
    );
    assert_eq!(parameter(&mut rig, 1, 0x0B), 1, "PCM");
    assert_eq!(parameter(&mut rig, 1, 0x0F), 0x9, "D0 and D3");
    // Output converter: Audio Output, Format Override, stereo; no connection list.
    assert_eq!(parameter(&mut rig, 2, 0x09), 0x0000_0011);
    assert_eq!(parameter(&mut rig, 2, 0x0A), (1 << 17) | (1 << 6));
    assert_eq!(parameter(&mut rig, 2, 0x0B), 1);
    assert_eq!(parameter(&mut rig, 2, 0x0E), 0);
    // Pin: Pin Complex with a connection list, stereo; output capable; one entry, NID 2.
    assert_eq!(parameter(&mut rig, 3, 0x09), 0x0040_0101);
    assert_eq!(parameter(&mut rig, 3, 0x0C), 1 << 4);
    assert_eq!(parameter(&mut rig, 3, 0x0E), 1);
    assert_eq!(rig.verb(3, 0xF02_00), 2);
    assert_eq!(rig.verb(3, 0xF1C_00), PIN_CONFIG_DEFAULT);
    assert_eq!(rig.verb(1, 0xF20_00), SUBSYSTEM_ID);
    // Absent capabilities (amplifiers, processing, GPIO) are 0 and not counted.
    for (nid, id) in [
        (1, 0x0D),
        (1, 0x12),
        (1, 0x10),
        (1, 0x11),
        (2, 0x12),
        (3, 0x0D),
    ] {
        assert_eq!(parameter(&mut rig, nid, id), 0);
    }
    assert_eq!(rig.counters().unsupported_verbs, 0);
    // A node that does not exist answers 0 and is counted.
    assert_eq!(parameter(&mut rig, 4, 0x09), 0);
    assert_eq!(rig.counters().unsupported_verbs, 1);
}

#[test]
fn codec_controls_are_stored_masked_and_read_back() {
    let mut rig = rig();
    rig.start_command_rings();
    // Converter format (4-bit verbs with a 16-bit payload), stream/channel, channel count.
    assert_eq!(rig.verb(2, 0x2_0011), 0);
    assert_eq!(rig.verb(2, 0xA_0000), 0x0011);
    rig.verb(2, 0x706_10);
    assert_eq!(rig.verb(2, 0xF06_00), 0x10);
    assert_eq!(rig.verb(2, 0xF2D_00), 1, "two channels after reset");
    rig.verb(2, 0x72D_03);
    assert_eq!(rig.verb(2, 0xF2D_00), 3);
    // The pin keeps Out Enable only (no headphone amp, no input, no VRef).
    rig.verb(3, 0x707_FF);
    assert_eq!(rig.verb(3, 0xF07_00), 0x40);
    // Power state of the AFG: D3 and back; D1 is refused with PS-Error.
    rig.verb(1, 0x705_03);
    assert_eq!(rig.verb(1, 0xF05_00), 0x33);
    rig.verb(1, 0x705_01);
    assert_eq!(rig.verb(1, 0xF05_00), 0x133);
    rig.verb(1, 0x705_00);
    assert_eq!(rig.verb(1, 0xF05_00), 0x00);
    // Configuration Default and Implementation ID are written byte by byte.
    rig.verb(3, 0x71C_F0);
    rig.verb(3, 0x71F_40);
    assert_eq!(rig.verb(3, 0xF1C_00), 0x4001_41F0);
    rig.verb(1, 0x723_12);
    assert_eq!(rig.verb(1, 0xF20_00), 0x12A6_0001);
    // Function Reset: the controls return to power-on, those two survive.
    rig.verb(1, 0x7FF_00);
    assert_eq!(rig.verb(2, 0xA_0000), 0);
    assert_eq!(rig.verb(2, 0xF06_00), 0);
    assert_eq!(rig.verb(3, 0xF07_00), 0);
    assert_eq!(rig.verb(3, 0xF1C_00), 0x4001_41F0);
    assert_eq!(rig.verb(1, 0xF20_00), 0x12A6_0001);
    // So does a controller reset.
    rig.set32(GCTL, 0);
    rig.set32(GCTL, GCTL_CRST);
    rig.start_command_rings();
    assert_eq!(rig.verb(3, 0xF1C_00), 0x4001_41F0);
    assert_eq!(rig.counters().unsupported_verbs, 0);
}

#[test]
fn verbs_a_node_does_not_have_are_answered_with_zero_and_counted() {
    let mut rig = rig();
    rig.start_command_rings();
    for (nid, verb) in [
        (2, 0x707_40), // pin control on the converter
        (3, 0x706_10), // stream on the pin
        (2, 0xB_8000), // amplifier gain: no amplifiers
        (3, 0xF09_00), // pin sense: not capable
        (1, 0xF0C_00), // EAPD
        (0, 0xF05_00), // power state of the root
        (2, 0xF70_00), // a vendor verb
    ] {
        assert_eq!(rig.verb(nid, verb), 0, "{nid}: {verb:#x}");
    }
    assert_eq!(rig.counters().unsupported_verbs, 7);
    // The converter is untouched by the verb meant for the pin.
    assert_eq!(rig.verb(3, 0xF07_00), 0);
}

#[test]
fn the_null_command_and_other_codec_addresses_get_no_response() {
    let mut rig = rig();
    rig.start_command_rings();
    let responses = rig.send(&[0, 0x1000_0000 | 0xF00_00, command(0, 0xF00_00)]);
    assert_eq!(responses, vec![(HDA_CODEC_VENDOR_DEVICE_ID, 0)]);
    assert_eq!(rig.counters().verbs, 1);
}

#[test]
fn the_immediate_command_interface_answers_at_once() {
    let mut rig = rig();
    rig.set32(ICOI, command(0, 0xF00_00));
    rig.set16(ICIS, ICIS_ICB);
    assert_eq!(rig.get16(ICIS), ICIS_IRV, "ICB clear, IRV set");
    assert_eq!(rig.get32(ICII), HDA_CODEC_VENDOR_DEVICE_ID);
    rig.set16(ICIS, ICIS_IRV);
    assert_eq!(rig.get16(ICIS), 0);
    // A command without a response leaves IRV clear.
    rig.set32(ICOI, 0);
    rig.set16(ICIS, ICIS_ICB);
    assert_eq!(rig.get16(ICIS), 0);
}

// ---------------------------------------------------------------- the output stream

#[test]
fn stream_reset_clears_the_descriptor_and_reads_back() {
    let mut rig = rig();
    rig.program_stream(&[(BUFFER, 4800, true), (BUFFER + 4800, 4800, true)]);
    rig.set8(SD0CTL, SDCTL_SRST as u8);
    assert_eq!(rig.get8(SD0CTL), SDCTL_SRST as u8);
    rig.set8(SD0CTL, 0);
    assert_eq!(rig.get8(SD0CTL), 0);
    for register in [SD0CBL, SD0BDPL, SD0LPIB] {
        assert_eq!(rig.get32(register), 0, "{register:#x}");
    }
    assert_eq!(rig.get16(SD0LVI), 0);
    assert_eq!(rig.get16(SD0FMT), 0);
    assert_eq!(rig.get8(SD0CTL + 2), 0, "the stream tag");
}

#[test]
fn the_stream_control_and_status_bytes_are_independent() {
    let mut rig = rig();
    // STRIPE, TP and DIR read as 0; STRM, DEIE, FEIE, IOCE are kept.
    rig.set32(SD0CTL, 0x00FF_001C);
    assert_eq!(rig.get32(SD0CTL), 0x00F0_001C);
    // A dword write with zeros in the status byte clears nothing; RW1C bits clear.
    rig.set32(SD0CTL, 0x00F0_001C | (u32::from(SDSTS_BCIS) << 24));
    assert_eq!(rig.get8(SD0STS), 0);
}

#[test]
fn the_link_position_follows_virtual_time_and_never_passes_the_fetched_data() {
    let mut rig = running_rig();
    assert_eq!(rig.get32(SD0LPIB), 0);
    let report = rig.service();
    assert_eq!(report.blocks, 1, "the first block is fetched at once");
    assert_eq!(rig.get8(SD0STS), SDSTS_FIFORDY);
    rig.advance(5_000_000);
    assert_eq!(rig.get32(SD0LPIB), 960, "240 frames of 4 bytes");
    rig.advance(7_000_000);
    assert_eq!(
        rig.get32(SD0LPIB),
        1920,
        "12 ms by time, held at the fetched block until the next service"
    );
    assert_eq!(rig.get32(SD0LPIBA), 1920, "the alias");
    assert_eq!(rig.service().blocks, 1);
    assert_eq!(rig.get32(SD0LPIB), 2304, "576 frames");
    // The sink got the guest's samples unchanged, block by block.
    let blocks = rig.sink.get().blocks.clone();
    assert_eq!(
        blocks,
        vec![counting_block(0, 9600), counting_block(1920, 9600)]
    );
    assert_eq!(rig.counters().blocks_written, 2);
}

#[test]
fn next_event_is_the_next_block_or_buffer_completion() {
    let mut rig = running_rig();
    // Before the first service the new run is due at once (rounded up to now + 1).
    assert_eq!(rig.audio.next_event_ns(), Some(1));
    rig.service();
    assert_eq!(rig.audio.next_event_ns(), Some(BLOCK_NS));
    rig.advance(BLOCK_NS);
    rig.service();
    assert_eq!(rig.audio.next_event_ns(), Some(2 * BLOCK_NS));
    rig.advance(2 * BLOCK_NS);
    rig.service();
    // 30 ms fetched 4 blocks (to 7 680 bytes); the IOC end of entry 1 (9 600 bytes, 50 ms)
    // comes after the next block (40 ms).
    assert_eq!(rig.audio.next_event_ns(), Some(4 * BLOCK_NS));
    // Without the IOC path enabled there is no interrupt to wake for.
    assert_eq!(rig.audio.next_interrupt_ns(), None);
    // Entry 0 completed at 25 ms; once its BCIS is taken, the next completion is entry 1's.
    rig.set8(SD0STS, SDSTS_BCIS);
    rig.set32(INTCTL, INT_GIE | INT_STREAM0);
    rig.set_ctl_bits(SDCTL_IOCE, true);
    assert_eq!(rig.audio.next_interrupt_ns(), Some(50_000_000));
}

#[test]
fn completing_an_ioc_buffer_sets_bcis_and_the_stream_interrupt() {
    let mut rig = running_rig();
    rig.set_ctl_bits(SDCTL_IOCE, true);
    rig.set32(INTCTL, INT_GIE | INT_STREAM0);
    rig.service();
    rig.advance(24_000_000);
    rig.service();
    assert_eq!(
        rig.get8(SD0STS) & SDSTS_BCIS,
        0,
        "4 608 bytes: entry 0 not done"
    );
    rig.advance(1_000_000);
    rig.service();
    assert_eq!(
        rig.get8(SD0STS) & SDSTS_BCIS,
        SDSTS_BCIS,
        "4 800 bytes at 25 ms"
    );
    assert_eq!(rig.get32(INTSTS), INT_GIE | INT_STREAM0);
    assert!(rig.audio.sample_pci_interrupts());
    // RW1C through the status byte.
    rig.set8(SD0STS, SDSTS_BCIS);
    assert!(!rig.audio.sample_pci_interrupts());
    // The second entry completes at 50 ms, where the position wraps to 0.
    rig.advance(25_000_000);
    rig.service();
    assert_eq!(rig.get8(SD0STS) & SDSTS_BCIS, SDSTS_BCIS);
    assert_eq!(rig.get32(SD0LPIB), 0, "9 600 mod CBL");
    rig.advance(1_000_000);
    rig.service();
    assert_eq!(rig.get32(SD0LPIB), 192, "48 frames into the next cycle");
    // Without IOCE the status is still set, the interrupt is not raised.
    rig.set8(SD0STS, SDSTS_BCIS);
    rig.set_ctl_bits(SDCTL_IOCE, false);
    rig.advance(24_000_000);
    rig.service();
    assert_eq!(rig.get8(SD0STS) & SDSTS_BCIS, SDSTS_BCIS);
    assert!(!rig.audio.sample_pci_interrupts());
}

#[test]
fn entries_without_ioc_complete_silently() {
    let mut rig = rig();
    fill_counting(&mut rig, 9600);
    rig.open_codec_path(1);
    rig.program_stream(&[(BUFFER, 4800, false), (BUFFER + 4800, 4800, true)]);
    rig.run();
    rig.service();
    rig.advance(30_000_000);
    rig.service();
    assert_eq!(rig.get8(SD0STS) & SDSTS_BCIS, 0);
    rig.advance(20_000_000);
    rig.service();
    assert_eq!(rig.get8(SD0STS) & SDSTS_BCIS, SDSTS_BCIS);
}

#[test]
fn the_dma_position_buffer_holds_the_position_of_stream_0() {
    let mut rig = running_rig();
    rig.mem_write(POSITION, &[0xAA; 8]);
    rig.set32(DPLBASE, POSITION as u32 | DPLBASE_ENABLE);
    rig.set32(DPUBASE, 0);
    rig.service();
    assert_eq!(rig.mem32(POSITION), 0);
    rig.advance(7_000_000);
    rig.service();
    assert_eq!(rig.mem32(POSITION), 1344, "336 frames");
    assert_eq!(
        rig.mem_read(POSITION + 4, 4),
        [0xAA; 4],
        "the reserved dword is left"
    );
    // A buffer outside RAM is a counted DMA error, not a fault of the stream.
    rig.set32(DPLBASE, UNMAPPED as u32 | DPLBASE_ENABLE);
    rig.service();
    assert_eq!(rig.counters().dma_errors, 1);
    assert_eq!(rig.get8(SD0STS) & SDSTS_DESE, 0);
}

#[test]
fn a_small_cyclic_buffer_is_read_around_several_times_per_block() {
    let mut rig = rig();
    fill_counting(&mut rig, 512);
    rig.open_codec_path(1);
    // Two entries of 256 bytes: one block covers the cycle 3.75 times.
    rig.program_stream(&[(BUFFER, 256, false), (BUFFER + 256, 256, false)]);
    rig.run();
    rig.service();
    rig.advance(BLOCK_NS);
    rig.service();
    let blocks = rig.sink.get().blocks.clone();
    assert_eq!(
        blocks,
        vec![counting_block(0, 512), counting_block(1920, 512)]
    );
}

#[test]
fn entries_of_odd_lengths_and_unaligned_addresses_are_read_as_described() {
    let mut rig = rig();
    fill_counting(&mut rig, 4096);
    rig.open_codec_path(1);
    // The guest should use 128-byte aligned buffers; a byte-exact read of what it described
    // is safe either way.
    rig.program_stream(&[(BUFFER, 1001, false), (BUFFER + 1001, 2999, false)]);
    rig.run();
    rig.service();
    let blocks = rig.sink.get().blocks.clone();
    assert_eq!(blocks, vec![counting_block(0, 4000)]);
}

#[test]
fn stop_keeps_the_position_and_resume_continues_from_it() {
    let mut rig = running_rig();
    rig.service();
    rig.advance(5_000_000);
    rig.stop();
    assert_eq!(rig.get8(SD0CTL) & SDCTL_RUN as u8, 0, "RUN reads 0 at once");
    assert_eq!(rig.get32(SD0LPIB), 960);
    rig.advance(100_000_000);
    rig.service();
    assert_eq!(rig.get32(SD0LPIB), 960, "a stopped stream does not move");
    assert_eq!(rig.sink.get().blocks.len(), 1);
    rig.run();
    rig.service();
    assert_eq!(
        rig.sink.get().blocks.len(),
        1,
        "the block at 960 was fetched before"
    );
    rig.advance(5_000_000);
    rig.service();
    assert_eq!(rig.get32(SD0LPIB), 1920);
    let blocks = rig.sink.get().blocks.clone();
    assert_eq!(
        blocks,
        vec![counting_block(0, 9600), counting_block(1920, 9600)]
    );
    // Stream reset returns the position to 0.
    rig.stop();
    rig.set8(SD0CTL, SDCTL_SRST as u8);
    rig.set8(SD0CTL, 0);
    assert_eq!(rig.get32(SD0LPIB), 0);
}

#[test]
fn buffer_registers_are_ignored_while_the_stream_runs() {
    let mut rig = running_rig();
    rig.set32(SD0CBL, 64);
    rig.set16(SD0LVI, 7);
    rig.set16(SD0FMT, 0x4011);
    rig.set32(SD0BDPL, 0x8000);
    assert_eq!(rig.get32(SD0CBL), 9600);
    assert_eq!(rig.get16(SD0LVI), 1);
    assert_eq!(rig.get16(SD0FMT), SDFMT_48K_16BIT_STEREO);
    assert_eq!(rig.get32(SD0BDPL), BDL as u32);
}

#[test]
fn ssync_holds_the_stream_until_it_is_cleared() {
    let mut rig = rig();
    fill_counting(&mut rig, 9600);
    rig.open_codec_path(1);
    rig.program_stream(&[(BUFFER, 4800, true), (BUFFER + 4800, 4800, true)]);
    // ICH drivers use 0x34, the specification 0x38: one register.
    rig.set32(SSYNC_OLD, SSYNC_STREAM0);
    assert_eq!(rig.get32(SSYNC), SSYNC_STREAM0);
    rig.run();
    rig.service();
    rig.advance(20_000_000);
    rig.service();
    assert_eq!(rig.get32(SD0LPIB), 0);
    assert!(rig.sink.get().blocks.is_empty());
    rig.set32(SSYNC, 0);
    rig.service();
    rig.advance(5_000_000);
    assert_eq!(rig.get32(SD0LPIB), 960, "time counts from the release");
    assert_eq!(rig.sink.get().blocks.len(), 1);
}

#[test]
fn a_format_other_than_48k_16bit_stereo_is_rejected_and_reads_nothing() {
    for format in [0x4011u16, 0x0031, 0x0013, 0x0010, 0x0811, 0x0111] {
        let mut rig = rig();
        rig.open_codec_path(1);
        rig.program_stream(&[(BUFFER, 4800, true), (BUFFER + 4800, 4800, true)]);
        rig.set16(SD0FMT, format);
        rig.run();
        rig.service();
        rig.advance(30_000_000);
        rig.service();
        assert_eq!(rig.counters().format_rejects, 1, "{format:#x}");
        assert_eq!(rig.get32(SD0LPIB), 0);
        assert_eq!(rig.get8(SD0STS), 0, "no BCIS, no FIFORDY");
        assert!(rig.sink.get().blocks.is_empty());
        assert_eq!(rig.audio.next_event_ns(), None);
    }
}

#[test]
fn bad_descriptors_stop_the_stream_with_dese() {
    type Setup = fn(&mut Rig);
    let cases: [(&str, Setup); 8] = [
        ("LVI 0 (one entry)", |rig| {
            rig.program_stream(&[(BUFFER, 4800, true)]);
        }),
        ("an entry of length 0", |rig| {
            rig.program_stream(&[
                (BUFFER, 4800, true),
                (BUFFER, 0, true),
                (BUFFER, 4800, true),
            ]);
        }),
        ("CBL above the entries", |rig| {
            rig.program_stream(&[(BUFFER, 4800, true), (BUFFER, 4800, true)]);
            rig.set32(SD0CBL, 9604);
        }),
        ("CBL below the entries", |rig| {
            rig.program_stream(&[(BUFFER, 4800, true), (BUFFER, 4800, true)]);
            rig.set32(SD0CBL, 4800);
        }),
        ("CBL not a multiple of 4", |rig| {
            rig.program_stream(&[(BUFFER, 4801, true), (BUFFER, 4800, true)]);
        }),
        ("CBL above 4 MiB", |rig| {
            rig.program_stream(&[(BUFFER, 0x20_0000, true), (BUFFER, 0x20_0004, true)]);
        }),
        ("a BDL outside RAM", |rig| {
            rig.program_stream(&[(BUFFER, 4800, true), (BUFFER, 4800, true)]);
            rig.set32(SD0BDPL, UNMAPPED as u32);
        }),
        ("a buffer outside RAM", |rig| {
            rig.program_stream(&[(UNMAPPED, 4800, true), (BUFFER, 4800, true)]);
        }),
    ];
    for (name, setup) in cases {
        let mut rig = rig();
        rig.open_codec_path(1);
        setup(&mut rig);
        rig.set_ctl_bits(SDCTL_DEIE, true);
        rig.set32(INTCTL, INT_GIE | INT_STREAM0);
        rig.run();
        rig.service();
        assert_eq!(rig.get8(SD0STS) & SDSTS_DESE, SDSTS_DESE, "{name}");
        assert_eq!(rig.get8(SD0CTL) & SDCTL_RUN as u8, 0, "{name}: RUN cleared");
        assert_eq!(rig.counters().descriptor_errors, 1, "{name}");
        assert!(rig.audio.sample_pci_interrupts(), "{name}: DEIE");
        assert!(rig.sink.get().blocks.is_empty(), "{name}");
        rig.advance(30_000_000);
        rig.service();
        assert_eq!(rig.counters().descriptor_errors, 1, "{name}: once");
        assert_eq!(rig.audio.next_event_ns(), None, "{name}");
    }
}

#[test]
fn a_buffer_that_leaves_ram_later_stops_the_stream_at_that_block() {
    let mut rig = rig();
    rig.open_codec_path(1);
    // The second entry starts at the end of RAM: its first block reads past it.
    rig.program_stream(&[(BUFFER, 1920, false), (RAM_BYTES - 960, 1920, false)]);
    rig.run();
    rig.service();
    rig.advance(BLOCK_NS);
    rig.service();
    assert_eq!(rig.get8(SD0STS) & SDSTS_DESE, SDSTS_DESE);
    assert_eq!(
        rig.get32(SD0LPIB),
        1920,
        "the position stops at the block that failed"
    );
    assert_eq!(rig.sink.get().blocks.len(), 1);
}

#[test]
fn a_closed_codec_path_plays_silence_and_counts_it() {
    for (tag, pin_on) in [(2u8, true), (1, false), (0, true)] {
        let mut rig = rig();
        fill_counting(&mut rig, 9600);
        rig.start_command_rings();
        rig.verb(2, 0x706_00 | (u32::from(tag) << 4));
        if pin_on {
            rig.verb(3, 0x707_40);
        }
        rig.program_stream(&[(BUFFER, 4800, true), (BUFFER + 4800, 4800, true)]);
        rig.run();
        rig.service();
        assert_eq!(rig.sink.get().blocks, vec![[0i16; AUDIO_BLOCK_SAMPLES]]);
        assert_eq!(rig.counters().muted_blocks, 1);
        // The position runs as for an open path.
        rig.advance(5_000_000);
        assert_eq!(rig.get32(SD0LPIB), 960);
    }
}

#[test]
fn a_full_sink_drops_blocks_and_the_position_keeps_running() {
    let mut rig = running_rig();
    rig.sink.get().refuse = true;
    for _ in 0..5 {
        rig.service();
        rig.advance(BLOCK_NS);
    }
    assert_eq!(rig.counters().sink_dropped_blocks, 5);
    assert_eq!(rig.get32(SD0LPIB), (5 * BLOCK) as u32 % 9600);
    rig.sink.get().refuse = false;
    rig.service();
    assert_eq!(rig.counters().blocks_written, 1);
}

#[test]
fn without_a_sink_the_stream_runs_and_counts_the_blocks() {
    let mut rig = build_rig(false);
    rig.pci
        .config_write(0x04, AccessWidth::Word, COMMAND_MSE | COMMAND_BME);
    rig.set32(GCTL, GCTL_CRST);
    fill_counting(&mut rig, 9600);
    rig.open_codec_path(1);
    rig.program_stream(&[(BUFFER, 4800, true), (BUFFER + 4800, 4800, true)]);
    rig.run();
    rig.service();
    rig.advance(BLOCK_NS);
    rig.service();
    assert_eq!(rig.counters().blocks_without_sink, 2);
    assert_eq!(rig.get32(SD0LPIB), 1920);
}

#[test]
fn a_long_gap_without_service_is_caught_up_without_blocking_the_guest() {
    // The guest stops refilling and the host does not service for a second of virtual time:
    // the position is exact, the controller reads at most 16 blocks and skips the rest, and
    // every completed IOC buffer is reported once (BCIS is sticky).
    let mut rig = running_rig();
    rig.service();
    rig.advance(1_000_000_000);
    let report = rig.service();
    assert_eq!(report.blocks, MAX_BLOCKS_PER_SERVICE);
    // Blocks 0..=100 are due; 1 was fetched, 16 now, 84 skipped.
    assert_eq!(rig.counters().skipped_blocks, 84);
    assert_eq!(rig.get32(SD0LPIB), (192_000u64 % 9600) as u32);
    assert_eq!(rig.get8(SD0STS) & SDSTS_BCIS, SDSTS_BCIS);
    // The last fetched block is the one the position is in.
    let blocks = rig.sink.get().blocks.clone();
    assert_eq!(*blocks.last().unwrap(), counting_block(100 * BLOCK, 9600));
    assert_eq!(rig.audio.next_event_ns(), Some(rig.now() + BLOCK_NS));
}

#[test]
fn crst_during_playback_flushes_the_sink_and_resets_the_stream() {
    let mut rig = running_rig();
    rig.service();
    rig.advance(BLOCK_NS);
    rig.service();
    rig.set32(GCTL, 0);
    assert_eq!(rig.sink.get().flushes, 1);
    rig.set32(GCTL, GCTL_CRST);
    assert_eq!(rig.get32(SD0CTL), 0);
    assert_eq!(rig.get32(SD0LPIB), 0);
    rig.advance(BLOCK_NS);
    rig.service();
    assert_eq!(
        rig.sink.get().blocks.len(),
        2,
        "nothing is played after the reset"
    );
    assert_eq!(rig.audio.next_event_ns(), None);
}

#[test]
fn platform_reset_returns_to_power_on() {
    let mut rig = running_rig();
    rig.service();
    rig.set16(WAKEEN, 1);
    rig.audio.platform_reset();
    assert_eq!(rig.pci.config_read(0x04, AccessWidth::Word), 0);
    rig.pci
        .config_write(0x04, AccessWidth::Word, COMMAND_MSE | COMMAND_BME);
    assert_eq!(rig.get32(GCTL), 0);
    assert_eq!(rig.get16(WAKEEN), 0);
    assert_eq!(rig.get16(STATESTS), 0);
    assert_eq!(rig.sink.get().flushes, 1);
    assert!(!rig.audio.wakeup_pending());
}

#[test]
fn a_guest_register_write_wakes_the_loop_until_the_next_service() {
    let mut rig = rig();
    rig.service();
    assert!(!rig.audio.wakeup_pending());
    rig.set16(CORBWP, 1);
    assert!(rig.audio.wakeup_pending());
    rig.service();
    assert!(!rig.audio.wakeup_pending());
}

#[test]
fn a_second_sink_is_refused() {
    let rig = rig();
    assert_eq!(
        rig.audio.attach_sink(Box::new(RecordingSink::default())),
        Err(HdaAttachError::AlreadyAttached)
    );
}

// ---------------------------------------------------------------- review fixes (S11-42)

#[test]
fn a_stream_that_cannot_move_has_no_event_and_no_wake() {
    // RUN before Command.BME: `service` does nothing, so no event may cut the quantum.
    let mut rig = running_rig();
    rig.pci.config_write(0x04, AccessWidth::Word, COMMAND_MSE);
    rig.set_ctl_bits(SDCTL_IOCE, true);
    rig.set32(INTCTL, INT_GIE | INT_STREAM0);
    assert_eq!(rig.audio.next_event_ns(), None);
    assert_eq!(rig.audio.next_interrupt_ns(), None);
    rig.advance(BLOCK_NS);
    assert_eq!(rig.service(), HdaServiceReport::default());
    assert_eq!(rig.audio.next_event_ns(), None);
    // Bus mastering back on: the stream has work again.
    rig.pci
        .config_write(0x04, AccessWidth::Word, COMMAND_MSE | COMMAND_BME);
    assert_eq!(rig.audio.next_event_ns(), Some(rig.now() + 1));
    // In controller reset nothing runs either.
    rig.set32(GCTL, 0);
    assert_eq!(rig.audio.next_event_ns(), None);
}

#[test]
fn a_raised_line_is_no_reason_for_another_wake() {
    let mut rig = running_rig();
    rig.set_ctl_bits(SDCTL_IOCE, true);
    rig.set32(INTCTL, INT_GIE | INT_STREAM0);
    rig.service();
    rig.advance(25_000_000);
    rig.service();
    assert!(rig.audio.sample_pci_interrupts());
    assert_eq!(rig.audio.next_interrupt_ns(), None);
    rig.set8(SD0STS, SDSTS_BCIS);
    assert_eq!(rig.audio.next_interrupt_ns(), Some(50_000_000));
}

#[test]
fn stopping_reports_the_completions_up_to_the_frozen_position_once() {
    let mut rig = running_rig();
    rig.service();
    rig.advance(BLOCK_NS);
    rig.service();
    rig.advance(BLOCK_NS);
    rig.service();
    // 25 ms: entry 0 (4 800 bytes) completes after the last service, before the stop.
    rig.advance(5_000_000);
    rig.stop();
    assert_eq!(rig.get32(SD0LPIB), 4800);
    assert_eq!(
        rig.get8(SD0STS) & SDSTS_BCIS,
        SDSTS_BCIS,
        "reported at the stop"
    );
    rig.set8(SD0STS, SDSTS_BCIS);
    rig.run();
    rig.service();
    rig.advance(1_000_000);
    rig.service();
    assert_eq!(
        rig.get8(SD0STS) & SDSTS_BCIS,
        0,
        "not reported again after the resume"
    );
}

#[test]
fn pci_interrupt_status_ignores_intx_disable() {
    let mut rig = running_rig();
    rig.set_ctl_bits(SDCTL_IOCE, true);
    rig.set32(INTCTL, INT_GIE | INT_STREAM0);
    rig.service();
    rig.advance(25_000_000);
    rig.service();
    rig.pci.config_write(
        0x04,
        AccessWidth::Word,
        COMMAND_MSE | COMMAND_BME | u32::from(COMMAND_INTX_DISABLE),
    );
    assert!(!rig.audio.sample_pci_interrupts(), "the line is gated");
    assert_ne!(
        rig.pci.config_read(0x06, AccessWidth::Word) & (1 << 3),
        0,
        "Status.Interrupt Status still shows the request"
    );
}

/// The controller with an IOAPIC and a software-enabled Local APIC on the same bus, INTIN19
/// connected and programmed level/active-low to vector 0x61, and the controller's line source
/// over a source that has nothing of its own.
fn apic_rig(masked: bool) -> (Rig, HdaIoapicIrqSource, crate::LocalApicHandle) {
    use crate::irq_source::NoIrqSource;
    use crate::{IO_APIC_MMIO_BASE, IO_APIC_MMIO_SIZE, IoApic, LOCAL_APIC_MMIO_BASE};
    use crate::{LOCAL_APIC_MMIO_SIZE, LocalApic};
    let local = LocalApic::new();
    let apic = local.handle();
    apic.set_global_enabled(true).unwrap();
    let io = IoApic::new(apic.clone());
    let io_handle = io.handle();
    io_handle.connect_audio_line();
    let mut rig = build_rig_with(
        true,
        vec![
            (IO_APIC_MMIO_BASE, IO_APIC_MMIO_SIZE, Box::new(io)),
            (LOCAL_APIC_MMIO_BASE, LOCAL_APIC_MMIO_SIZE, Box::new(local)),
        ],
    );
    let mmio = |rig: &mut Rig, address: u64, value: u64| {
        rig.bus
            .write_physical(
                GuestPhysicalAddress::new(address),
                AccessWidth::Dword,
                value,
                |_| {},
            )
            .unwrap();
    };
    mmio(&mut rig, LOCAL_APIC_MMIO_BASE + 0xF0, 0x1FF);
    mmio(&mut rig, IO_APIC_MMIO_BASE, 0x10 + 2 * 19);
    let mask = if masked { 1 << 16 } else { 0 };
    mmio(
        &mut rig,
        IO_APIC_MMIO_BASE + 0x10,
        u64::from(crate::apic_pair::SCI_LEVEL_LOW) | mask | 0x61,
    );
    rig.pci
        .config_write(0x04, AccessWidth::Word, COMMAND_MSE | COMMAND_BME);
    rig.set32(GCTL, GCTL_CRST);
    let source = HdaIoapicIrqSource::new(Box::new(NoIrqSource), rig.audio.clone(), io_handle);
    (rig, source, apic)
}

#[test]
fn a_completion_wake_followed_by_service_delivers_the_vector() {
    use crate::irq_source::BoardIrqSource;
    let (mut rig, source, apic) = apic_rig(false);
    fill_counting(&mut rig, 9600);
    rig.open_codec_path(1);
    rig.program_stream(&[(BUFFER, 4800, true), (BUFFER + 4800, 4800, true)]);
    rig.set_ctl_bits(SDCTL_IOCE, true);
    rig.set32(INTCTL, INT_GIE | INT_STREAM0);
    rig.run();
    rig.service();
    // A halted CPU: the source names the completion of entry 0 as its wake.
    assert_eq!(source.wake_ns(), Some(25_000_000));
    assert_eq!(source.next_deadline_ns(), Some(BLOCK_NS));
    // The board skips the idle time and services the controller before the next boundary
    // (firmware_board.rs, after `idle_to`): the boundary then finds the vector.
    rig.advance(25_000_000 - rig.now());
    assert_eq!(source.pending_vector(), None);
    assert_eq!(
        apic.pending(),
        None,
        "without the service the completion is not reported"
    );
    rig.service();
    source.pending_vector();
    assert_eq!(apic.pending(), Some(0x61));
    assert_eq!(apic.acknowledge(), Some(0x61));
    // In service (Remote IRR) the route gives no further wake.
    assert_eq!(source.wake_ns(), None);
}

#[test]
fn a_masked_intin19_gives_no_completion_wake() {
    use crate::irq_source::BoardIrqSource;
    let (mut rig, source, _apic) = apic_rig(true);
    rig.open_codec_path(1);
    rig.program_stream(&[(BUFFER, 4800, true), (BUFFER + 4800, 4800, true)]);
    rig.set_ctl_bits(SDCTL_IOCE, true);
    rig.set32(INTCTL, INT_GIE | INT_STREAM0);
    rig.run();
    rig.service();
    assert_eq!(rig.audio.next_interrupt_ns(), Some(25_000_000));
    assert_eq!(source.wake_ns(), None);
}
