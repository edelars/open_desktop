//! Audio controller compatible with Intel High Definition Audio (PCI 8086:2668, class 0x040300)
//! with one output stream and one codec, for the board's PCI function 00:07.0 (S11-42).
//! Contract: `docs/specs/AUDIO_DEVICE.md`; register semantics: Intel High Definition Audio
//! Specification, Revision 1.0a (June 17, 2010).
//!
//! The device is a `BusDevice` on BAR0 (16 KiB). A `BusDevice` cannot reach guest RAM, so
//! register writes only record state; the machine owner calls [`HdaHandle::service`] between
//! guest quanta, which runs the CORB/RIRB command rings, fetches the stream's blocks from guest
//! RAM into the [`AudioSink`] and writes the DMA position buffer. The stream position is a
//! function of the board's virtual clock. Interrupts are one level on PCI INTA, routed to IOAPIC
//! GSI 19. Nothing a guest writes (ring bases, BDL, lengths) makes the model panic or block: a
//! bad descriptor is DESE, a failed command fetch CMEI.

mod codec;
pub(crate) mod irq_source;
mod regs;
mod stream;
#[cfg(test)]
mod tests;

pub use self::codec::HDA_CODEC_VENDOR_DEVICE_ID;
use self::codec::{Codec, VerbEffect};
use self::regs::*;
use self::stream::{FIFOS_VALUE, Stream};
use crate::audio_sink::{AUDIO_BLOCK_BYTES, AudioBlock, AudioSink, AudioWriteResult};
use crate::nvme::{BusDma, GuestDma};
use crate::pci_ecam::{
    COMMAND_BUS_MASTER, COMMAND_INTX_DISABLE, COMMAND_MEMORY_ENABLE, PciFunction, Type0Config,
};
use crate::virtual_clock::VirtualClockHandle;
use crate::{
    AccessWidth, BusDevice, DeviceAccess, DeviceError, GuestPhysicalRange, IoSpace, MachineBus,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// BAR0 of PCI function 00:07.0: 64-bit non-prefetchable memory, 16 KiB (the register set and
/// the aliases at 0x2000 above it), programmed at board creation.
pub const HDA_PCI_BAR_BASE: u64 = 0xFC00_C000;
pub const HDA_PCI_BAR_BYTES: u64 = 0x4000;
/// PCI device number of the controller on bus 0 (function 0).
pub const HDA_PCI_SLOT: u8 = 7;
/// Fixed route of INTA to the IO-APIC (NVMe uses GSI 16, xHCI 17, the NIC 18).
pub const HDA_INTX_GSI: u32 = 19;
/// Intel ICH6 High Definition Audio controller: Linux binds `snd_hda_intel` by this ID, Windows
/// `hdaudbus` by the class (AUDIO_DEVICE.md section 9, item 1).
pub const HDA_VENDOR_ID: u16 = 0x8086;
pub const HDA_DEVICE_ID: u16 = 0x2668;
pub const HDA_REVISION_ID: u8 = 0x01;
/// Multimedia, High Definition Audio, programming interface 0.
pub const HDA_CLASS_CODE: u32 = 0x04_03_00;

/// Commands one `service` call takes from the CORB: the whole ring.
const CORB_BUDGET: u16 = RING_ENTRIES;

/// [`HdaHandle::attach_sink`] refused the sink.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HdaAttachError {
    AlreadyAttached,
}

/// Monotonic diagnostics of the model; they survive resets. The sink keeps its own counters
/// (`underruns`, `dropped_blocks` of the host ring).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct HdaCounters {
    /// Blocks the sink accepted.
    pub blocks_written: u64,
    /// Blocks the sink refused (it was full); the stream position keeps running.
    pub sink_dropped_blocks: u64,
    /// Blocks fetched with no sink attached.
    pub blocks_without_sink: u64,
    /// Blocks sent as silence: the converter is not on the stream's tag or the pin output is off.
    pub muted_blocks: u64,
    /// Blocks of virtual time skipped without reading (more than one `service` can fetch).
    pub skipped_blocks: u64,
    /// RUN set with a format other than 48 kHz/16 bit/stereo.
    pub format_rejects: u64,
    /// The stream stopped with DESE: a bad BDL, CBL or LVI, or a guest RAM read that failed.
    pub descriptor_errors: u64,
    /// Codec verbs executed (CORB and immediate command).
    pub verbs: u64,
    /// Verbs the addressed node does not implement (answered with 0).
    pub unsupported_verbs: u64,
    /// Responses lost because the RIRB DMA engine was off (RIRBOIS).
    pub rirb_overruns: u64,
    /// CORB fetches, RIRB writes or DMA position writes that failed (outside RAM).
    pub dma_errors: u64,
    /// Accesses to offsets the model does not implement (reads return 0, writes are ignored).
    pub unmodelled_reads: u64,
    pub unmodelled_writes: u64,
    pub controller_resets: u64,
}

/// Work done by one [`HdaHandle::service`] call.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct HdaServiceReport {
    /// Commands taken from the CORB.
    pub verbs: u32,
    /// Blocks fetched from guest RAM.
    pub blocks: u64,
}

/// Everything CRST resets (section 3.3.7): the controller registers, the rings and the stream.
struct Hw {
    gctl: u32,
    gsts: u16,
    intctl: u32,
    ssync: u32,
    /// Virtual time at which CRST left reset (the wall clock counts from it).
    wall_clock_origin_ns: u64,
    corb_base: u64,
    corb_wp: u8,
    corb_rp: u8,
    corb_rp_reset: bool,
    corbctl: u8,
    corbsts: u8,
    rirb_base: u64,
    rirb_wp: u8,
    rintcnt: u8,
    rirbctl: u8,
    rirbsts: u8,
    icw: u32,
    irr: u32,
    ics: u16,
    dplbase: u32,
    dpubase: u32,
    /// The last value written to the DMA position buffer and its address.
    position_written: Option<(u64, u32)>,
    stream: Stream,
}

impl Hw {
    fn new() -> Self {
        Self {
            gctl: 0,
            gsts: 0,
            intctl: 0,
            ssync: 0,
            wall_clock_origin_ns: 0,
            corb_base: 0,
            corb_wp: 0,
            corb_rp: 0,
            corb_rp_reset: false,
            corbctl: 0,
            corbsts: 0,
            rirb_base: 0,
            rirb_wp: 0,
            rintcnt: 0,
            rirbctl: 0,
            rirbsts: 0,
            icw: 0,
            irr: 0,
            ics: 0,
            dplbase: 0,
            dpubase: 0,
            position_written: None,
            stream: Stream::new(),
        }
    }

    fn in_reset(&self) -> bool {
        self.gctl & GCTL_CRST == 0
    }

    fn position_buffer(&self) -> Option<u64> {
        (self.dplbase & DPLBASE_ENABLE != 0)
            .then(|| u64::from(self.dplbase & BASE_ALIGN_MASK) | (u64::from(self.dpubase) << 32))
    }
}

struct HdaState {
    pci: Type0Config,
    clock: VirtualClockHandle,
    hw: Hw,
    /// WAKEEN and STATESTS survive CRST (power-on reset only, sections 3.3.8, 3.3.9).
    wakeen: u16,
    statests: u16,
    codec: Codec,
    sink: Option<Box<dyn AudioSink>>,
    /// Scratch of one block as fetched (bytes) and as handed to the sink (samples).
    raw_block: Box<[u8; AUDIO_BLOCK_BYTES]>,
    block: Box<AudioBlock>,
    counters: HdaCounters,
    host_dirty: Arc<AtomicBool>,
}

impl HdaState {
    fn new(clock: VirtualClockHandle, host_dirty: Arc<AtomicBool>) -> Self {
        Self {
            pci: Self::initial_pci(),
            clock,
            hw: Hw::new(),
            wakeen: 0,
            statests: 0,
            codec: Codec::new(),
            sink: None,
            raw_block: Box::new([0; AUDIO_BLOCK_BYTES]),
            block: Box::new([0; crate::audio_sink::AUDIO_BLOCK_SAMPLES]),
            counters: HdaCounters::default(),
            host_dirty,
        }
    }

    /// The PCI configuration at board creation: 8086:2668, class 0x040300, 64-bit BAR0 at
    /// [`HDA_PCI_BAR_BASE`], INTA.
    fn initial_pci() -> Type0Config {
        let mut pci = Type0Config::new(
            HDA_VENDOR_ID,
            HDA_DEVICE_ID,
            HDA_REVISION_ID,
            HDA_CLASS_CODE,
            Some(HDA_PCI_BAR_BYTES as u32),
        )
        .expect("the controller has a valid constant class and BAR size");
        pci.configure_64_bit_memory_bar0(HDA_PCI_BAR_BASE);
        pci.configure_inta();
        pci
    }

    fn now(&self) -> u64 {
        self.clock.snapshot().now_ns()
    }

    /// Controller reset (CRST written 0): registers, rings, stream and codec controls to their
    /// reset values, and the sink drops what it queued (AUDIO_DEVICE.md section 4.1).
    fn controller_reset(&mut self) {
        self.hw = Hw::new();
        self.codec.reset();
        self.counters.controller_resets += 1;
        if let Some(sink) = self.sink.as_mut() {
            sink.flush();
        }
    }

    /// Board reset: power-on state (CRST 0, WAKEEN and STATESTS 0), PCI configuration as at
    /// creation; the Implementation ID and Configuration Default return to their defaults.
    fn platform_reset(&mut self) {
        self.controller_reset();
        self.wakeen = 0;
        self.statests = 0;
        self.codec = Codec::new();
        self.pci = Self::initial_pci();
        self.host_dirty.store(false, Ordering::Relaxed);
    }

    fn memory_decode_enabled(&self) -> bool {
        self.pci.command() & COMMAND_MEMORY_ENABLE != 0
            && self.pci.memory_bar0_address() == HDA_PCI_BAR_BASE
    }

    fn dma_enabled(&self) -> bool {
        self.pci.command() & COMMAND_BUS_MASTER != 0
    }

    /// CIS of INTSTS (section 3.3.15): a response interrupt, a response overrun, a codec state
    /// change or a CORB memory error, each with its enable.
    fn controller_interrupt_status(&self) -> bool {
        let hw = &self.hw;
        (hw.rirbsts & RIRBSTS_RINTFL != 0 && hw.rirbctl & RIRBCTL_RINTCTL != 0)
            || (hw.rirbsts & RIRBSTS_OIS != 0 && hw.rirbctl & RIRBCTL_OIC != 0)
            || (hw.corbsts & CORBSTS_CMEI != 0 && hw.corbctl & CORBCTL_CMEIE != 0)
            || self.statests & self.wakeen & SDIN_MASK != 0
    }

    fn intsts(&self) -> u32 {
        let cis = self.controller_interrupt_status();
        let sis = self.hw.stream.interrupt_status();
        let mut value = 0;
        if cis {
            value |= INT_CIE;
        }
        if sis {
            value |= INT_STREAM0;
        }
        if cis || sis {
            value |= INT_GIE;
        }
        value
    }

    /// The controller requests an interrupt (section 3.5): GIE, and a controller or stream
    /// condition with its enable. This is PCI Status.Interrupt Status, which Command.INTx
    /// Disable does not affect (PCI Local Bus 3.0, section 6.2.3).
    fn interrupt_requested(&self) -> bool {
        let intctl = self.hw.intctl;
        let requested = (intctl & INT_CIE != 0 && self.controller_interrupt_status())
            || (intctl & INT_STREAM0 != 0 && self.hw.stream.interrupt_status());
        intctl & INT_GIE != 0 && requested
    }

    /// INTx level: the request, unless Command.INTx Disable is set.
    fn interrupt_level(&self) -> bool {
        self.interrupt_requested() && self.pci.command() & COMMAND_INTX_DISABLE == 0
    }

    /// Whether the stream engine can move at all: out of controller reset and with bus
    /// mastering (without BME `service` does nothing, so no stream event can be due).
    fn engine_live(&self) -> bool {
        !self.hw.in_reset() && self.dma_enabled()
    }

    fn check_access(offset: u64, width: AccessWidth) -> Result<(), DeviceError> {
        if offset >= HDA_PCI_BAR_BYTES || offset + u64::from(width.bytes()) > HDA_PCI_BAR_BYTES {
            return Err(DeviceError::UnknownOffset);
        }
        if !offset.is_multiple_of(u64::from(width.bytes())) {
            return Err(DeviceError::Misaligned);
        }
        Ok(())
    }

    /// Any naturally aligned access of 1, 2, 4 or 8 bytes: it is served dword by dword.
    fn read_register(&mut self, offset: u64, width: AccessWidth) -> Result<u64, DeviceError> {
        Self::check_access(offset, width)?;
        let now = self.now();
        let low = self.read_dword(offset & !3, now);
        let value = match width {
            AccessWidth::Qword => {
                u64::from(low) | (u64::from(self.read_dword(offset + 4, now)) << 32)
            }
            _ => {
                let shift = (offset & 3) * 8;
                let mask = u64::MAX >> (64 - u32::from(width.bytes()) * 8);
                (u64::from(low) >> shift) & mask
            }
        };
        Ok(value)
    }

    fn write_register(
        &mut self,
        offset: u64,
        width: AccessWidth,
        value: u64,
    ) -> Result<(), DeviceError> {
        Self::check_access(offset, width)?;
        let now = self.now();
        match width {
            AccessWidth::Qword => {
                self.write_dword(offset, value as u32, u32::MAX, now);
                self.write_dword(offset + 4, (value >> 32) as u32, u32::MAX, now);
            }
            _ => {
                let shift = (offset & 3) * 8;
                let mask = (u64::MAX >> (64 - u32::from(width.bytes()) * 8)) << shift;
                self.write_dword(offset & !3, (value << shift) as u32, mask as u32, now);
            }
        }
        Ok(())
    }

    fn wall_clock(&self, now: u64) -> u32 {
        if self.hw.in_reset() {
            return 0;
        }
        // 24 MHz: 24 ticks a microsecond; the counter wraps at 32 bits (section 3.3.16).
        let elapsed = u128::from(now.saturating_sub(self.hw.wall_clock_origin_ns));
        (elapsed * 24 / 1000) as u32
    }

    /// The dword at the aligned `offset`, assembled from the registers in it.
    fn read_dword(&mut self, offset: u64, now: u64) -> u32 {
        let hw = &self.hw;
        let stream = &hw.stream;
        let word = |low: u16, high: u16| u32::from(low) | (u32::from(high) << 16);
        match offset {
            GCAP => {
                u32::from(GCAP_VALUE)
                    | (u32::from(VMIN_VALUE) << 16)
                    | (u32::from(VMAJ_VALUE) << 24)
            }
            OUTPAY => word(OUTPAY_VALUE, INPAY_VALUE),
            GCTL => hw.gctl,
            WAKEEN => word(self.wakeen, self.statests),
            GSTS => u32::from(hw.gsts),
            OUTSTRMPAY => word(OUTSTRMPAY_VALUE, INSTRMPAY_VALUE),
            INTCTL => hw.intctl,
            INTSTS => self.intsts(),
            WALCLK | WALCLKA => self.wall_clock(now),
            SSYNC | SSYNC_OLD => hw.ssync,
            CORBLBASE => hw.corb_base as u32,
            CORBUBASE => (hw.corb_base >> 32) as u32,
            CORBWP => {
                let rp = u16::from(hw.corb_rp) | if hw.corb_rp_reset { CORBRP_RST } else { 0 };
                word(u16::from(hw.corb_wp), rp)
            }
            CORBCTL => {
                u32::from(hw.corbctl)
                    | (u32::from(hw.corbsts) << 8)
                    | (u32::from(RING_SIZE_VALUE) << 16)
            }
            RIRBLBASE => hw.rirb_base as u32,
            RIRBUBASE => (hw.rirb_base >> 32) as u32,
            RIRBWP => word(u16::from(hw.rirb_wp), u16::from(hw.rintcnt)),
            RIRBCTL => {
                u32::from(hw.rirbctl)
                    | (u32::from(hw.rirbsts) << 8)
                    | (u32::from(RING_SIZE_VALUE) << 16)
            }
            ICOI => hw.icw,
            ICII => hw.irr,
            ICIS => u32::from(hw.ics),
            DPLBASE => hw.dplbase,
            DPUBASE => hw.dpubase,
            SD0CTL => stream.ctl | (u32::from(stream.status()) << 24),
            SD0LPIB | SD0LPIBA => stream.lpib(now),
            SD0CBL => stream.cbl,
            SD0LVI => u32::from(stream.lvi),
            SD0FIFOS => word(FIFOS_VALUE, stream.fmt),
            SD0BDPL => stream.bdl as u32,
            SD0BDPU => (stream.bdl >> 32) as u32,
            _ => {
                self.counters.unmodelled_reads += 1;
                0
            }
        }
    }

    /// Writes the bytes of `mask` of the dword at the aligned `offset`.
    fn write_dword(&mut self, offset: u64, value: u32, mask: u32, now: u64) {
        let merge =
            |old: u32, writable: u32| (old & !(mask & writable)) | (value & mask & writable);
        // While CRST is 0 only GCTL, WAKEEN and STATESTS take writes (section 3.3.7).
        if self.hw.in_reset() && offset != GCTL && offset != WAKEEN {
            return;
        }
        match offset {
            GCAP | OUTPAY | OUTSTRMPAY | INTSTS | WALCLK | WALCLKA | SD0LPIBA => {}
            GCTL => self.write_gctl(merge(self.hw.gctl, u32::MAX), mask, now),
            WAKEEN => {
                if mask & 0xFFFF != 0 {
                    self.wakeen = merge(u32::from(self.wakeen), u32::from(SDIN_MASK)) as u16;
                }
                let clear = ((value & mask) >> 16) as u16 & SDIN_MASK;
                self.statests &= !clear;
            }
            GSTS => self.hw.gsts &= !((value & mask) as u16 & GSTS_FSTS),
            INTCTL => {
                self.hw.intctl = merge(self.hw.intctl, INT_GIE | INT_CIE | INT_STREAM0);
            }
            SSYNC | SSYNC_OLD => {
                self.hw.ssync = merge(self.hw.ssync, SSYNC_STREAM0);
                let blocked = self.hw.ssync & SSYNC_STREAM0 != 0;
                self.hw.stream.set_sync_blocked(blocked, now);
            }
            CORBLBASE => {
                let low = merge(self.hw.corb_base as u32, BASE_ALIGN_MASK);
                self.hw.corb_base = (self.hw.corb_base & !0xFFFF_FFFF) | u64::from(low);
            }
            CORBUBASE => {
                let high = merge((self.hw.corb_base >> 32) as u32, u32::MAX);
                self.hw.corb_base = (self.hw.corb_base & 0xFFFF_FFFF) | (u64::from(high) << 32);
            }
            CORBWP => {
                if mask & 0xFF != 0 {
                    self.hw.corb_wp = value as u8;
                }
                if mask & 0x8000_0000 != 0 {
                    // CORBRPRST: the read pointer goes to 0 and the bit reads back as written.
                    self.hw.corb_rp_reset = value & 0x8000_0000 != 0;
                    if self.hw.corb_rp_reset {
                        self.hw.corb_rp = 0;
                    }
                }
            }
            CORBCTL => {
                if mask & 0xFF != 0 {
                    self.hw.corbctl = value as u8 & (CORBCTL_RUN | CORBCTL_CMEIE);
                }
                self.hw.corbsts &= !(((value & mask) >> 8) as u8 & CORBSTS_CMEI);
            }
            RIRBLBASE => {
                let low = merge(self.hw.rirb_base as u32, BASE_ALIGN_MASK);
                self.hw.rirb_base = (self.hw.rirb_base & !0xFFFF_FFFF) | u64::from(low);
            }
            RIRBUBASE => {
                let high = merge((self.hw.rirb_base >> 32) as u32, u32::MAX);
                self.hw.rirb_base = (self.hw.rirb_base & 0xFFFF_FFFF) | (u64::from(high) << 32);
            }
            RIRBWP => {
                // RIRBWPRST (write only, reads 0) resets the write pointer.
                if mask & 0xFF00 != 0 && value & u32::from(RIRBWP_RST) != 0 {
                    self.hw.rirb_wp = 0;
                }
                if mask & 0x00FF_0000 != 0 {
                    self.hw.rintcnt = (value >> 16) as u8;
                }
            }
            RIRBCTL => {
                if mask & 0xFF != 0 {
                    self.hw.rirbctl = value as u8 & (RIRBCTL_RINTCTL | RIRBCTL_DMAEN | RIRBCTL_OIC);
                }
                self.hw.rirbsts &= !(((value & mask) >> 8) as u8 & (RIRBSTS_RINTFL | RIRBSTS_OIS));
            }
            ICOI => self.hw.icw = merge(self.hw.icw, u32::MAX),
            ICIS => self.write_ics(value & mask),
            DPLBASE => {
                self.hw.dplbase = merge(self.hw.dplbase, BASE_ALIGN_MASK | DPLBASE_ENABLE);
            }
            DPUBASE => self.hw.dpubase = merge(self.hw.dpubase, u32::MAX),
            SD0CTL => self.write_stream_control(value, mask, now),
            SD0CBL => {
                if self.hw.stream.configurable() {
                    self.hw.stream.cbl = merge(self.hw.stream.cbl, u32::MAX);
                }
            }
            SD0LVI => {
                if self.hw.stream.configurable() {
                    self.hw.stream.lvi = merge(u32::from(self.hw.stream.lvi), 0xFF) as u16;
                }
            }
            SD0FIFOS => {
                if self.hw.stream.configurable() {
                    let fmt = merge(
                        u32::from(self.hw.stream.fmt) << 16,
                        u32::from(SDFMT_WRITABLE) << 16,
                    );
                    self.hw.stream.fmt = (fmt >> 16) as u16;
                }
            }
            SD0BDPL => {
                if self.hw.stream.configurable() {
                    let low = merge(self.hw.stream.bdl as u32, BASE_ALIGN_MASK);
                    self.hw.stream.bdl = (self.hw.stream.bdl & !0xFFFF_FFFF) | u64::from(low);
                }
            }
            SD0BDPU => {
                if self.hw.stream.configurable() {
                    let high = merge((self.hw.stream.bdl >> 32) as u32, u32::MAX);
                    self.hw.stream.bdl =
                        (self.hw.stream.bdl & 0xFFFF_FFFF) | (u64::from(high) << 32);
                }
            }
            // Read-only.
            ICII | SD0LPIB => {}
            _ => self.counters.unmodelled_writes += 1,
        }
    }

    fn write_gctl(&mut self, value: u32, mask: u32, now: u64) {
        if mask & 0xFF == 0 && mask & 0xFF00 == 0 {
            return;
        }
        let was_running = !self.hw.in_reset();
        if value & GCTL_CRST == 0 {
            if was_running {
                self.controller_reset();
            }
            return;
        }
        if !was_running {
            // Leaving reset: the codec on SDIN0 requests its address (STATESTS bit 0).
            self.hw.wall_clock_origin_ns = now;
            self.statests |= SDIN0;
        }
        self.hw.gctl = value & (GCTL_CRST | GCTL_UNSOL);
        if value & GCTL_FCNTRL != 0 {
            // Nothing is buffered beyond guest RAM and the sink: the flush completes at once.
            self.hw.gsts |= GSTS_FSTS;
        }
    }

    fn write_ics(&mut self, value: u32) {
        let value = value as u16;
        self.hw.ics &= !(value & ICIS_IRV);
        if value & ICIS_ICB != 0 {
            // The immediate command is answered at once (section 3.4).
            if let Some(response) = self.execute_verb(self.hw.icw) {
                self.hw.irr = response;
                self.hw.ics |= ICIS_IRV;
            }
        }
    }

    fn write_stream_control(&mut self, value: u32, mask: u32, now: u64) {
        let stream = &mut self.hw.stream;
        // SDnSTS (byte 3): RW1C.
        stream.sts &= !(((value & mask) >> 24) as u8 & SDSTS_RW1C);
        let mask = mask & 0x00FF_FFFF;
        if mask == 0 {
            return;
        }
        let old = stream.ctl;
        let new = ((old & !mask) | (value & mask)) & SDCTL_WRITABLE;
        if new & SDCTL_SRST != 0 {
            // Stream reset: every stream register to its reset value, SRST reads 1.
            stream.reset();
            stream.ctl = SDCTL_SRST;
            return;
        }
        stream.ctl = new;
        match (old & SDCTL_RUN != 0, new & SDCTL_RUN != 0) {
            (false, true) => {
                if !stream.start(now) {
                    self.counters.format_rejects += 1;
                }
            }
            (true, false) => stream.stop(now),
            _ => {}
        }
    }

    /// Runs one codec command; counts it.
    fn execute_verb(&mut self, command: u32) -> Option<u32> {
        let (response, effect) = self.codec.execute(command)?;
        self.counters.verbs += 1;
        if effect == VerbEffect::Unsupported {
            self.counters.unsupported_verbs += 1;
        }
        Some(response)
    }

    /// The CORB/RIRB engines (sections 4.4.1, 4.4.2): every command between CORBRP and CORBWP is
    /// executed and its response written to the RIRB.
    fn service_command_rings(&mut self, dma: &mut dyn GuestDma) -> u32 {
        if self.hw.corbctl & CORBCTL_RUN == 0 {
            return 0;
        }
        let mut executed = 0u32;
        let mut responses = 0u32;
        let mut budget = CORB_BUDGET;
        while self.hw.corb_rp != self.hw.corb_wp && budget > 0 {
            budget -= 1;
            let index = self.hw.corb_rp.wrapping_add(1);
            let mut command = [0u8; 4];
            let address = self.hw.corb_base.checked_add(u64::from(index) * 4);
            if address.is_none_or(|address| dma.read(address, &mut command).is_err()) {
                // A memory error: the engine stops until software restarts it (section 3.3.23).
                self.hw.corbsts |= CORBSTS_CMEI;
                self.hw.corbctl &= !CORBCTL_RUN;
                self.counters.dma_errors += 1;
                break;
            }
            self.hw.corb_rp = index;
            executed += 1;
            let Some(response) = self.execute_verb(u32::from_le_bytes(command)) else {
                continue;
            };
            if self.hw.rirbctl & RIRBCTL_DMAEN == 0 {
                self.hw.rirbsts |= RIRBSTS_OIS;
                self.counters.rirb_overruns += 1;
                continue;
            }
            let slot = self.hw.rirb_wp.wrapping_add(1);
            let mut entry = [0u8; 8];
            entry[..4].copy_from_slice(&response.to_le_bytes());
            // Response Extended: codec address 0 (SDIN0), solicited.
            let address = self.hw.rirb_base.checked_add(u64::from(slot) * 8);
            if address.is_none_or(|address| dma.write(address, &entry).is_err()) {
                self.counters.dma_errors += 1;
                continue;
            }
            self.hw.rirb_wp = slot;
            responses += 1;
        }
        // All responses of a batch arrive together, so the "empty response slot" condition
        // follows the last one at once (section 3.3.29).
        if responses > 0 && self.hw.rirbctl & RIRBCTL_RINTCTL != 0 {
            self.hw.rirbsts |= RIRBSTS_RINTFL;
        }
        executed
    }

    /// Whether the codec plays the stream: the converter listens to its tag and the pin drives
    /// the output (AUDIO_DEVICE.md section 4.3).
    fn codec_path_open(&self) -> bool {
        let tag = self.hw.stream.stream_tag();
        tag != 0 && self.codec.converter_stream() == tag && self.codec.pin_output_enabled()
    }

    fn service(&mut self, dma: &mut dyn GuestDma) -> HdaServiceReport {
        if self.hw.in_reset() {
            return HdaServiceReport::default();
        }
        let verbs = self.service_command_rings(dma);
        let now = self.now();
        let open = self.codec_path_open();
        let Self {
            hw,
            sink,
            raw_block,
            block,
            counters,
            ..
        } = self;
        let report = hw.stream.service(now, dma, raw_block, |bytes| {
            if open {
                let (pairs, _) = bytes.as_chunks::<2>();
                for (sample, pair) in block.iter_mut().zip(pairs) {
                    *sample = i16::from_le_bytes(*pair);
                }
            } else {
                block.fill(0);
                counters.muted_blocks += 1;
            }
            match sink.as_mut().map(|sink| sink.write_block(block)) {
                Some(AudioWriteResult::Accepted) => counters.blocks_written += 1,
                Some(AudioWriteResult::Dropped) => counters.sink_dropped_blocks += 1,
                None => counters.blocks_without_sink += 1,
            }
        });
        counters.skipped_blocks += report.blocks_skipped;
        if report.descriptor_error {
            counters.descriptor_errors += 1;
        }
        self.write_position_buffer(dma, now);
        HdaServiceReport {
            verbs,
            blocks: report.blocks_fetched,
        }
    }

    /// DMA position buffer (section 3.6.1): the position of stream descriptor 0 at dword 0,
    /// written when it changed.
    fn write_position_buffer(&mut self, dma: &mut dyn GuestDma, now: u64) {
        let Some(address) = self.hw.position_buffer() else {
            self.hw.position_written = None;
            return;
        };
        let position = self.hw.stream.lpib(now);
        if self.hw.position_written == Some((address, position)) {
            return;
        }
        if dma.write(address, &position.to_le_bytes()).is_err() {
            self.counters.dma_errors += 1;
        }
        self.hw.position_written = Some((address, position));
    }

    /// The next virtual time at which `service` has stream work, not before `now + 1`.
    fn next_event_ns(&self) -> Option<u64> {
        if !self.engine_live() {
            return None;
        }
        let now = self.now();
        self.hw
            .stream
            .next_event_ns()
            .map(|event| event.max(now.saturating_add(1)))
    }

    /// The next virtual time a buffer completion can raise the interrupt line: the stream's IOC
    /// path enabled up to GIE and the line not already raised (`None` otherwise).
    fn next_interrupt_ns(&self) -> Option<u64> {
        let enabled = self.engine_live()
            && !self.interrupt_level()
            && self.hw.intctl & (INT_GIE | INT_STREAM0) == (INT_GIE | INT_STREAM0)
            && self.hw.stream.ctl & SDCTL_IOCE != 0
            && self.pci.command() & COMMAND_INTX_DISABLE == 0;
        if !enabled {
            return None;
        }
        let now = self.now();
        self.hw
            .stream
            .next_completion_ns()
            .map(|event| event.max(now.saturating_add(1)))
    }
}

fn lock(state: &Mutex<HdaState>) -> std::sync::MutexGuard<'_, HdaState> {
    state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The controller as an MMIO `BusDevice` on BAR0.
pub struct HdaDevice {
    state: Arc<Mutex<HdaState>>,
}

/// Host-side handle aliasing the controller state; drives servicing and reports diagnostics.
#[derive(Clone, Debug)]
pub struct HdaHandle {
    state: Arc<Mutex<HdaState>>,
    dirty: Arc<AtomicBool>,
}

// The state holds a trait object; Debug of the handle shows the counters only.
impl std::fmt::Debug for HdaState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HdaState")
            .field("counters", &self.counters)
            .finish_non_exhaustive()
    }
}

/// The ECAM/conf1 frontend of PCI function 00:07.0. Command, BAR0 and the INTx level share the
/// device's mutex with MMIO and DMA.
pub struct HdaPciFunction(HdaHandle);

impl PciFunction for HdaPciFunction {
    fn config_read(&mut self, register: u16, width: AccessWidth) -> u32 {
        let mut state = lock(&self.0.state);
        let requested = state.interrupt_requested();
        state.pci.observe_interrupt(requested);
        state.pci.config_read(register, width)
    }

    fn config_write(&mut self, register: u16, width: AccessWidth, value: u32) {
        // Command.IO (bit 0, the byte at 0x04) is not implemented: the function has no I/O BAR.
        let value = if register == 0x04 { value & !1 } else { value };
        lock(&self.0.state).pci.config_write(register, width, value);
    }
}

impl HdaDevice {
    /// Creates the controller (no sink attached yet, CRST 0) with its handle and the PCI
    /// function. `clock` is the board's virtual clock.
    pub fn new_pci(clock: VirtualClockHandle) -> (Self, HdaHandle, HdaPciFunction) {
        let dirty = Arc::new(AtomicBool::new(false));
        let state = Arc::new(Mutex::new(HdaState::new(clock, Arc::clone(&dirty))));
        let handle = HdaHandle {
            state: Arc::clone(&state),
            dirty,
        };
        (Self { state }, handle.clone(), HdaPciFunction(handle))
    }

    /// A second device on the same state, for the firmware's exact-window MMIO path.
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
            return Ok(u64::MAX >> (64 - u32::from(access.width.bytes()) * 8));
        }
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
        state.write_register(access.offset, access.width, value)?;
        // A guest write (CORBWP, RUN, ...) ends the quantum so that it is served at once.
        state.host_dirty.store(true, Ordering::Relaxed);
        Ok(())
    }
}

impl BusDevice for HdaDevice {
    fn read(&mut self, access: DeviceAccess) -> Result<u64, DeviceError> {
        self.read_mmio(access)
    }

    fn write(&mut self, access: DeviceAccess, value: u64) -> Result<(), DeviceError> {
        self.write_mmio(access, value)
    }
}

impl HdaHandle {
    /// Connects the audio output (AUDIO_DEVICE.md section 5). One sink per controller; the
    /// controller owns it from now on and calls it from `service` and the controller reset only.
    pub fn attach_sink(&self, sink: Box<dyn AudioSink>) -> Result<(), HdaAttachError> {
        let mut state = lock(&self.state);
        if state.sink.is_some() {
            return Err(HdaAttachError::AlreadyAttached);
        }
        state.sink = Some(sink);
        Ok(())
    }

    /// The guest wrote a register since the last `service`: the run loop ends its quantum.
    pub fn wakeup_pending(&self) -> bool {
        self.dirty.load(Ordering::Relaxed)
    }

    /// Board reset: power-on state of the controller, the codec and the PCI configuration.
    pub fn platform_reset(&self) {
        lock(&self.state).platform_reset();
    }

    /// The INTx level without waiting for a worker that holds the device (`None` then).
    pub fn try_sample_pci_interrupts(&self) -> Option<bool> {
        match self.state.try_lock() {
            Ok(state) => Some(state.interrupt_level()),
            Err(std::sync::TryLockError::Poisoned(error)) => {
                Some(error.into_inner().interrupt_level())
            }
            Err(std::sync::TryLockError::WouldBlock) => None,
        }
    }

    pub fn sample_pci_interrupts(&self) -> bool {
        lock(&self.state).interrupt_level()
    }

    /// The next virtual time (ns) at which the stream has work for `service` (a block to fetch, a
    /// buffer to complete), never before now + 1; `None` while no stream runs or when a worker
    /// holds the device. The board cuts its quantum there.
    pub fn next_event_ns(&self) -> Option<u64> {
        self.state.try_lock().ok()?.next_event_ns()
    }

    /// The next virtual time (ns) a buffer completion can assert the interrupt line, never
    /// before now + 1 (`None`: the path is masked in the controller or no stream runs).
    pub fn next_interrupt_ns(&self) -> Option<u64> {
        self.state.try_lock().ok()?.next_interrupt_ns()
    }

    /// Diagnostics of the model.
    pub fn counters(&self) -> HdaCounters {
        lock(&self.state).counters
    }

    /// Runs the command rings, the stream and the position buffer up to the board clock
    /// (AUDIO_DEVICE.md section 11). Guest memory is touched only through `bus` and only in RAM;
    /// `committed_write` receives every written range. Without Command.BME nothing is done.
    pub fn service(
        &self,
        bus: &mut MachineBus,
        committed_write: impl FnMut(GuestPhysicalRange),
    ) -> HdaServiceReport {
        let mut state = lock(&self.state);
        state.host_dirty.store(false, Ordering::Relaxed);
        if !state.dma_enabled() {
            return HdaServiceReport::default();
        }
        let mut dma = BusDma {
            memory: bus.physical_memory(),
            committed: committed_write,
        };
        state.service(&mut dma)
    }
}
