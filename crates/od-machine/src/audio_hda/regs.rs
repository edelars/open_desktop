//! Controller register offsets and bits (Intel High Definition Audio Specification, Revision 1.0a,
//! June 17, 2010, section 3.3; the immediate command interface of section 3.4). Offsets are
//! relative to BAR0. With ISS = 0 the only output stream descriptor starts at 0x80. The model
//! serves registers dword by dword; offsets that lie inside a dword (`#[cfg(test)]`) are named for
//! the tests, which address them the way drivers do.

pub(super) const GCAP: u64 = 0x00;
#[cfg(test)]
pub(super) const VMIN: u64 = 0x02;
#[cfg(test)]
pub(super) const VMAJ: u64 = 0x03;
pub(super) const OUTPAY: u64 = 0x04;
#[cfg(test)]
pub(super) const INPAY: u64 = 0x06;
pub(super) const GCTL: u64 = 0x08;
pub(super) const WAKEEN: u64 = 0x0C;
#[cfg(test)]
pub(super) const STATESTS: u64 = 0x0E;
pub(super) const GSTS: u64 = 0x10;
pub(super) const OUTSTRMPAY: u64 = 0x18;
#[cfg(test)]
pub(super) const INSTRMPAY: u64 = 0x1A;
pub(super) const INTCTL: u64 = 0x20;
pub(super) const INTSTS: u64 = 0x24;
pub(super) const WALCLK: u64 = 0x30;
/// Where ICH-class drivers keep SSYNC (Linux `AZX_DCAPS_OLD_SSYNC`); the specification has
/// nothing at 0x34. Both offsets are one register here.
pub(super) const SSYNC_OLD: u64 = 0x34;
pub(super) const SSYNC: u64 = 0x38;
pub(super) const CORBLBASE: u64 = 0x40;
pub(super) const CORBUBASE: u64 = 0x44;
pub(super) const CORBWP: u64 = 0x48;
#[cfg(test)]
pub(super) const CORBRP: u64 = 0x4A;
pub(super) const CORBCTL: u64 = 0x4C;
#[cfg(test)]
pub(super) const CORBSTS: u64 = 0x4D;
#[cfg(test)]
pub(super) const CORBSIZE: u64 = 0x4E;
pub(super) const RIRBLBASE: u64 = 0x50;
pub(super) const RIRBUBASE: u64 = 0x54;
pub(super) const RIRBWP: u64 = 0x58;
#[cfg(test)]
pub(super) const RINTCNT: u64 = 0x5A;
pub(super) const RIRBCTL: u64 = 0x5C;
#[cfg(test)]
pub(super) const RIRBSTS: u64 = 0x5D;
#[cfg(test)]
pub(super) const RIRBSIZE: u64 = 0x5E;
pub(super) const ICOI: u64 = 0x60;
pub(super) const ICII: u64 = 0x64;
pub(super) const ICIS: u64 = 0x68;
pub(super) const DPLBASE: u64 = 0x70;
pub(super) const DPUBASE: u64 = 0x74;
/// Output stream descriptor 0.
pub(super) const SD0CTL: u64 = 0x80;
#[cfg(test)]
pub(super) const SD0STS: u64 = 0x83;
pub(super) const SD0LPIB: u64 = 0x84;
pub(super) const SD0CBL: u64 = 0x88;
pub(super) const SD0LVI: u64 = 0x8C;
pub(super) const SD0FIFOS: u64 = 0x90;
#[cfg(test)]
pub(super) const SD0FMT: u64 = 0x92;
pub(super) const SD0BDPL: u64 = 0x98;
pub(super) const SD0BDPU: u64 = 0x9C;
/// Aliases at 0x2000 above the originals (sections 3.3.44 and 3.3.45).
pub(super) const WALCLKA: u64 = 0x2030;
pub(super) const SD0LPIBA: u64 = 0x2084;

/// GCAP: OSS = 1 (bits 15:12), ISS = 0, BSS = 0, NSDO = 0 (one SDO), 64OK = 1.
pub(super) const GCAP_VALUE: u16 = 0x1001;
pub(super) const VMIN_VALUE: u8 = 0x00;
pub(super) const VMAJ_VALUE: u8 = 0x01;
/// Reset values of the specification (60 and 29 words a frame at the default link clock).
pub(super) const OUTPAY_VALUE: u16 = 0x3C;
pub(super) const INPAY_VALUE: u16 = 0x1D;
/// 0: no limit beyond OUTPAY (the stream of the model needs 2 words a frame).
pub(super) const OUTSTRMPAY_VALUE: u16 = 0;
pub(super) const INSTRMPAY_VALUE: u16 = 0;

pub(super) const GCTL_CRST: u32 = 1 << 0;
pub(super) const GCTL_FCNTRL: u32 = 1 << 1;
pub(super) const GCTL_UNSOL: u32 = 1 << 8;
pub(super) const GSTS_FSTS: u16 = 1 << 1;
/// SDIN wake enable and state change bits (14:0).
pub(super) const SDIN_MASK: u16 = 0x7FFF;
/// SDIN line of the codec (address 0).
pub(super) const SDIN0: u16 = 1 << 0;

pub(super) const INT_GIE: u32 = 1 << 31;
pub(super) const INT_CIE: u32 = 1 << 30;
/// The SIE/SIS bit of output stream 0 (the first stream in register order, as ISS = 0).
pub(super) const INT_STREAM0: u32 = 1 << 0;
pub(super) const SSYNC_STREAM0: u32 = 1 << 0;

/// The base registers drop bits 6:0 (128-byte alignment).
pub(super) const BASE_ALIGN_MASK: u32 = !0x7F;
pub(super) const CORBRP_RST: u16 = 1 << 15;
pub(super) const CORBCTL_CMEIE: u8 = 1 << 0;
pub(super) const CORBCTL_RUN: u8 = 1 << 1;
pub(super) const CORBSTS_CMEI: u8 = 1 << 0;
pub(super) const RIRBWP_RST: u16 = 1 << 15;
pub(super) const RIRBCTL_RINTCTL: u8 = 1 << 0;
pub(super) const RIRBCTL_DMAEN: u8 = 1 << 1;
pub(super) const RIRBCTL_OIC: u8 = 1 << 2;
pub(super) const RIRBSTS_RINTFL: u8 = 1 << 0;
pub(super) const RIRBSTS_OIS: u8 = 1 << 2;
/// CORBSIZE/RIRBSIZE: only 256 entries (capability `0100b`, size `10b`, read-only).
pub(super) const RING_SIZE_VALUE: u8 = 0x42;
pub(super) const RING_ENTRIES: u16 = 256;
pub(super) const ICIS_ICB: u16 = 1 << 0;
pub(super) const ICIS_IRV: u16 = 1 << 1;
pub(super) const DPLBASE_ENABLE: u32 = 1 << 0;

pub(super) const SDCTL_SRST: u32 = 1 << 0;
pub(super) const SDCTL_RUN: u32 = 1 << 1;
pub(super) const SDCTL_IOCE: u32 = 1 << 2;
pub(super) const SDCTL_FEIE: u32 = 1 << 3;
pub(super) const SDCTL_DEIE: u32 = 1 << 4;
/// STRM, bits 23:20.
pub(super) const SDCTL_STRM_SHIFT: u32 = 20;
/// Writable bits: STRM, DEIE, FEIE, IOCE, RUN, SRST. STRIPE (one SDO), TP and DIR read as 0.
pub(super) const SDCTL_WRITABLE: u32 = 0x00F0_001F;
pub(super) const SDSTS_BCIS: u8 = 1 << 2;
pub(super) const SDSTS_FIFOE: u8 = 1 << 3;
pub(super) const SDSTS_DESE: u8 = 1 << 4;
pub(super) const SDSTS_FIFORDY: u8 = 1 << 5;
pub(super) const SDSTS_RW1C: u8 = SDSTS_BCIS | SDSTS_FIFOE | SDSTS_DESE;
/// SDnFMT bits the guest can write: 14:8 and 6:0 (bits 15 and 7 are reserved).
pub(super) const SDFMT_WRITABLE: u16 = 0x7F7F;
/// The only format the model plays: 48 kHz (BASE 0, MULT 0, DIV 0), 16 bits, 2 channels.
pub(super) const SDFMT_48K_16BIT_STEREO: u16 = 0x0011;
