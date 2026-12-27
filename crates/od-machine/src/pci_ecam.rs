//! PCI ECAM window, legacy conf1 ports and type-0 configuration function model
//! (S4-30a, S4-30b).
//!
//! One segment, one bus (0). The window is a plain MMIO region served by
//! [`PciEcam`]. The board registers it behind an opt-in flag (S4-30c,
//! `FirmwareBoardConfig::pci_ecam`) with an empty bus 0: no production function is
//! registered by the base board. An attached endpoint owns its register decode.

use crate::{AccessWidth, BusDevice, DeviceAccess, DeviceError, IoSpace};
use std::collections::BTreeMap;

pub const PCI_ECAM_BASE: u64 = 0xFC10_0000;
pub const PCI_ECAM_START_BUS: u8 = 0;
pub const PCI_ECAM_END_BUS: u8 = 0;
pub const PCI_ECAM_BYTES: u64 = 0x10_0000;

/// First port of the legacy conf1 block (CONFIG_ADDRESS); the block is
/// `PCI_CONF1_PORT_BYTES` long and ends at 0xCFF (CONFIG_DATA at 0xCFC).
pub const PCI_CONF1_BASE_PORT: u16 = 0xCF8;
pub const PCI_CONF1_PORT_BYTES: u32 = 8;

/// PCI segment group of the only root (S4-30c).
pub const PCI_ECAM_SEGMENT: u16 = 0;

/// Typed board descriptor of the ECAM window: one segment, a bus range and the
/// MMIO window (S4-30c). It is the single source of the handoff device entry
/// (code 7: `param0` = segment, `param1` = `start_bus | end_bus << 8`) and of
/// the future MCFG allocation (S4-31).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PciEcamDescriptor {
    pub segment: u16,
    pub start_bus: u8,
    pub end_bus: u8,
    pub base: u64,
    pub size: u64,
}

impl PciEcamDescriptor {
    /// Handoff `param1` of device code 7.
    pub const fn handoff_param1(&self) -> u64 {
        self.start_bus as u64 | (self.end_bus as u64) << 8
    }
}

/// The ECAM window of the board: segment 0, bus 0 only, 1 MiB.
pub const PCI_ECAM_DESCRIPTOR: PciEcamDescriptor = PciEcamDescriptor {
    segment: PCI_ECAM_SEGMENT,
    start_bus: PCI_ECAM_START_BUS,
    end_bus: PCI_ECAM_END_BUS,
    base: PCI_ECAM_BASE,
    size: PCI_ECAM_BYTES,
};

// ECAM gives every bus exactly 1 MiB (256 devices*functions * 4 KiB).
const _: () = assert!(
    PCI_ECAM_DESCRIPTOR.size
        == (PCI_ECAM_DESCRIPTOR.end_bus as u64 - PCI_ECAM_DESCRIPTOR.start_bus as u64 + 1) << 20
);

const COMMAND_RW_MASK: u32 = 0x0007;
pub(crate) const COMMAND_IO_ENABLE: u16 = 1 << 0;
pub(crate) const COMMAND_MEMORY_ENABLE: u16 = 1 << 1;
pub(crate) const COMMAND_BUS_MASTER: u16 = 1 << 2;
pub(crate) const COMMAND_INTX_DISABLE: u16 = 1 << 10;
const STATUS_INTERRUPT: u32 = 1 << 19;
const BAR_TYPE_64_BIT: u32 = 0x4;
const DISPLAY_BAR0_MASK: u32 = 0xFFFF_F000;
const DISPLAY_BAR1_MASK: u32 = 0xFC00_0000;
const DISPLAY_BAR2_MASK: u32 = 0xFC00_0000;
const DISPLAY_COMMAND_MEMORY_ENABLE: u16 = COMMAND_MEMORY_ENABLE;

/// Snapshot of the test-only display PCI function's guest-programmed decode.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct DisplayPciSnapshot {
    pub(crate) bar0: u32,
    pub(crate) bar1: u32,
    pub(crate) bar2: u32,
    pub(crate) memory_enabled: bool,
}

#[derive(Default)]
struct DisplayPciState {
    bar0: u32,
    bar1: u32,
    bar2: u32,
    second_screen: bool,
    command: u16,
    shared: Option<(
        std::sync::Arc<crate::bus::SharedDisplayDecode>,
        crate::display_device::DisplayDevice,
    )>,
}

/// Shared owner view of the runtime PCI config function. Guest config writes set `pending` while
/// holding the PCI function lock; the exclusive board runner observes it at the next instruction
/// boundary and applies the snapshot after that lock has been released.
#[derive(Clone)]
pub(crate) struct DisplayPciHandle {
    state: std::sync::Arc<std::sync::Mutex<DisplayPciState>>,
    pending: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl DisplayPciHandle {
    pub(crate) fn new(second_screen: bool) -> (Self, Box<dyn PciFunction>) {
        let state = std::sync::Arc::new(std::sync::Mutex::new(DisplayPciState {
            bar0: 0xFC00_0000,
            bar1: 0xF800_0000,
            bar2: if second_screen { 0xF400_0000 } else { 0 },
            second_screen,
            command: 0,
            shared: None,
        }));
        let pending = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let handle = Self {
            state: std::sync::Arc::clone(&state),
            pending: std::sync::Arc::clone(&pending),
        };
        (handle, Box::new(DisplayPciFunction { state, pending }))
    }

    pub(crate) fn pending_flag(&self) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        std::sync::Arc::clone(&self.pending)
    }

    pub(crate) fn attach_shared_decode(
        &self,
        decode: std::sync::Arc<crate::bus::SharedDisplayDecode>,
        display: crate::display_device::DisplayDevice,
    ) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.shared = Some((decode, display));
    }

    pub(crate) fn has_shared_decode(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .shared
            .is_some()
    }

    pub(crate) fn take_snapshot(&self) -> Option<DisplayPciSnapshot> {
        if !self
            .pending
            .swap(false, std::sync::atomic::Ordering::AcqRel)
        {
            return None;
        }
        let state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Some(DisplayPciSnapshot {
            bar0: state.bar0,
            bar1: state.bar1,
            bar2: state.bar2,
            memory_enabled: state.command & DISPLAY_COMMAND_MEMORY_ENABLE != 0,
        })
    }
}

struct DisplayPciFunction {
    state: std::sync::Arc<std::sync::Mutex<DisplayPciState>>,
    pending: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl PciFunction for DisplayPciFunction {
    fn config_read(&mut self, register: u16, width: AccessWidth) -> u32 {
        let register = register & 0xFFF;
        if register >= 0x100 {
            return all_ones(width);
        }
        let state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let dword = match register & !3 {
            0x00 => 0x0001_4F44,
            0x04 => u32::from(state.command),
            0x08 => 0x0380_0000,
            0x10 => state.bar0,
            0x14 => state.bar1,
            0x18 if state.second_screen => state.bar2,
            _ => 0,
        };
        let shift = u32::from(register & 3) * 8;
        match width {
            AccessWidth::Byte => (dword >> shift) & 0xFF,
            AccessWidth::Word => (dword >> shift) & 0xFFFF,
            _ => dword >> shift,
        }
    }

    fn config_write(&mut self, register: u16, width: AccessWidth, value: u32) {
        let register = register & 0xFFF;
        if register >= 0x100 {
            return;
        }
        let shift = u32::from(register & 3) * 8;
        let width_mask = match width {
            AccessWidth::Byte => 0xFF,
            AccessWidth::Word => 0xFFFF,
            _ => 0xFFFF_FFFF,
        } << shift;
        let shifted = value << shift;
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let register = register & !3;
        match register {
            0x04 => {
                state.command = ((u32::from(state.command) & !width_mask) | (shifted & width_mask))
                    as u16
                    & DISPLAY_COMMAND_MEMORY_ENABLE;
            }
            0x10 => {
                state.bar0 =
                    ((state.bar0 & !width_mask) | (shifted & width_mask)) & DISPLAY_BAR0_MASK;
            }
            0x14 => {
                state.bar1 =
                    ((state.bar1 & !width_mask) | (shifted & width_mask)) & DISPLAY_BAR1_MASK;
            }
            0x18 if state.second_screen => {
                state.bar2 =
                    ((state.bar2 & !width_mask) | (shifted & width_mask)) & DISPLAY_BAR2_MASK;
            }
            _ => return,
        }
        if let Some((decode, display)) = &state.shared {
            let enabled = decode.publish_bars(
                state.bar0,
                state.bar1,
                state.command & DISPLAY_COMMAND_MEMORY_ENABLE != 0,
            );
            display.set_pci_bases(
                u64::from(state.bar0 & 0xFFFF_F000),
                u64::from(state.bar1 & 0xFC00_0000),
                u64::from(state.bar2 & 0xFC00_0000),
                enabled,
            );
        } else {
            self.pending
                .store(true, std::sync::atomic::Ordering::Release);
        }
    }
}

// Offsets inside the conf1 block.
const CONF1_ADDRESS_OFFSET: u64 = 0; // 0xCF8, latch changes by dword write only
const CONF1_LEGACY_OFFSET: u64 = 2; // 0xCFA..=0xCFB: byte/word reads all ones, writes ignored
const CONF1_LEGACY_LAST: u64 = 3;
const CONF1_DATA_OFFSET: u64 = 4; // 0xCFC..=0xCFF
const CONF1_DATA_LAST: u64 = 7;
const CONF1_ENABLE: u32 = 1 << 31;
/// Stored latch bits: enable (31), bus (23:16), device (15:11), function
/// (10:8), register (7:2). Bits 30:24 and 1:0 are unsupported and read as 0.
const CONF1_LATCH_MASK: u32 = 0x80FF_FFFC;

/// A decoded ECAM address.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EcamAddress {
    pub bus: u8,
    pub device: u8,
    pub function: u8,
    pub register: u16,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EcamAddressError {
    /// Offset is beyond the 256 buses addressable by ECAM.
    OutsideWindow,
    /// Bus number is outside `[PCI_ECAM_START_BUS, PCI_ECAM_END_BUS]`.
    InvalidBusNumber(u16),
}

/// Decodes an offset inside the ECAM window.
pub fn decode_ecam_offset(offset: u64) -> Result<EcamAddress, EcamAddressError> {
    let bus = offset >> 20;
    if bus > 0xFF {
        return Err(EcamAddressError::OutsideWindow);
    }
    if bus < u64::from(PCI_ECAM_START_BUS) || bus > u64::from(PCI_ECAM_END_BUS) {
        return Err(EcamAddressError::InvalidBusNumber(bus as u16));
    }
    Ok(EcamAddress {
        bus: bus as u8,
        device: ((offset >> 15) & 0x1F) as u8,
        function: ((offset >> 12) & 0x7) as u8,
        register: (offset & 0xFFF) as u16,
    })
}

/// A PCI configuration function. Accesses are already validated: width is
/// 1, 2 or 4 bytes and `register` is aligned to it.
pub trait PciFunction: Send {
    fn config_read(&mut self, register: u16, width: AccessWidth) -> u32;
    fn config_write(&mut self, register: u16, width: AccessWidth, value: u32);
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Type0ConfigError {
    /// BAR size must be a power of two in `16..=2^31`.
    InvalidBarSize(u32),
    /// Class code is 24 bits (class, subclass, prog-if).
    InvalidClassCode(u32),
}

/// Type-0 configuration header with an optional memory BAR0.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Type0Config {
    vendor_id: u16,
    device_id: u16,
    revision_class: u32,
    command: u16,
    interrupt_line: u8,
    interrupt_pin: u8,
    interrupt_status: bool,
    capability_pointer: u8,
    bar0_mask: u32,
    bar0: u32,
    bar0_upper: Option<u32>,
}

impl Type0Config {
    /// `class_code` is the 24-bit class/subclass/prog-if; `bar0_size` is the
    /// BAR0 window size in bytes, or `None` when BAR0 is not implemented.
    pub fn new(
        vendor_id: u16,
        device_id: u16,
        revision: u8,
        class_code: u32,
        bar0_size: Option<u32>,
    ) -> Result<Self, Type0ConfigError> {
        if class_code > 0xFF_FFFF {
            return Err(Type0ConfigError::InvalidClassCode(class_code));
        }
        let bar0_mask = match bar0_size {
            None => 0,
            Some(size) if size >= 16 && size.is_power_of_two() => !(size - 1) & 0xFFFF_FFF0,
            Some(size) => return Err(Type0ConfigError::InvalidBarSize(size)),
        };
        Ok(Self {
            vendor_id,
            device_id,
            revision_class: (class_code << 8) | u32::from(revision),
            command: 0,
            interrupt_line: 0,
            interrupt_pin: 0,
            interrupt_status: false,
            capability_pointer: 0,
            bar0_mask,
            bar0: 0,
            bar0_upper: None,
        })
    }

    pub fn command(&self) -> u16 {
        self.command
    }

    pub fn bar0(&self) -> u32 {
        self.bar0
    }

    /// Assign a 64-bit non-prefetchable BAR to the endpoint's initial address.
    pub(crate) fn configure_64_bit_memory_bar0(&mut self, address: u64) {
        debug_assert!(self.bar0_mask != 0);
        self.bar0 = (address as u32) & self.bar0_mask;
        self.bar0_upper = Some((address >> 32) as u32);
    }

    /// Assign a 32-bit non-prefetchable BAR to the endpoint's initial address.
    pub(crate) fn configure_32_bit_memory_bar0(&mut self, address: u32) {
        debug_assert!(self.bar0_mask != 0);
        self.bar0 = address & self.bar0_mask;
        self.bar0_upper = None;
    }

    pub(crate) fn memory_bar0_address(&self) -> u64 {
        u64::from(self.bar0) | (u64::from(self.bar0_upper.unwrap_or(0)) << 32)
    }

    pub(crate) fn configure_inta(&mut self) {
        self.interrupt_pin = 1;
        self.interrupt_line = 0xff;
    }

    pub(crate) fn set_capability_pointer(&mut self, offset: u8) {
        self.capability_pointer = offset;
    }

    pub(crate) fn observe_interrupt(&mut self, asserted: bool) {
        self.interrupt_status = asserted;
    }

    fn read_dword(&self, register: u16) -> u32 {
        match register {
            0x00 => u32::from(self.vendor_id) | (u32::from(self.device_id) << 16),
            0x04 => {
                u32::from(self.command)
                    | if self.interrupt_status {
                        STATUS_INTERRUPT
                    } else {
                        0
                    }
                    | if self.capability_pointer != 0 {
                        1 << 20 // PCI Status: Capabilities List
                    } else {
                        0
                    }
            }
            0x08 => self.revision_class,
            0x0C => 0, // cache line, latency, header type 0x00, BIST
            0x10 => {
                self.bar0
                    | if self.bar0_upper.is_some() {
                        BAR_TYPE_64_BIT
                    } else {
                        0
                    }
            }
            0x14 => self.bar0_upper.unwrap_or(0),
            0x34 => u32::from(self.capability_pointer),
            0x3C => u32::from(self.interrupt_line) | (u32::from(self.interrupt_pin) << 8),
            _ => 0,
        }
    }

    fn write_dword(&mut self, register: u16, value: u32, byte_mask: u32) {
        let merge = |old: u32| (old & !byte_mask) | (value & byte_mask);
        match register {
            0x04 => {
                let rw_mask = COMMAND_RW_MASK
                    | if self.interrupt_pin != 0 {
                        u32::from(COMMAND_INTX_DISABLE)
                    } else {
                        0
                    };
                self.command = (merge(u32::from(self.command)) & rw_mask) as u16;
            }
            0x10 => self.bar0 = merge(self.bar0) & self.bar0_mask,
            0x14 => {
                if let Some(upper) = self.bar0_upper.as_mut() {
                    *upper = merge(*upper);
                }
            }
            0x3C => self.interrupt_line = merge(u32::from(self.interrupt_line)) as u8,
            _ => {}
        }
    }
}

impl PciFunction for Type0Config {
    fn config_read(&mut self, register: u16, width: AccessWidth) -> u32 {
        let register = register & 0xFFF;
        if register >= 0x100 {
            return 0;
        }
        let shift = u32::from(register & 3) * 8;
        let value = self.read_dword(register & !3) >> shift;
        match width {
            AccessWidth::Byte => value & 0xFF,
            AccessWidth::Word => value & 0xFFFF,
            _ => value,
        }
    }

    fn config_write(&mut self, register: u16, width: AccessWidth, value: u32) {
        let register = register & 0xFFF;
        if register >= 0x100 {
            return;
        }
        let shift = u32::from(register & 3) * 8;
        let width_mask = match width {
            AccessWidth::Byte => 0xFF,
            AccessWidth::Word => 0xFFFF,
            _ => 0xFFFF_FFFF,
        };
        self.write_dword(register & !3, value << shift, width_mask << shift);
    }
}

/// PCI configuration device. Holds functions by `(bus, device, function)` and
/// serves them through two front ends over the same table: the ECAM MMIO
/// window (`IoSpace::Mmio`) and legacy conf1 ports 0xCF8..=0xCFF
/// (`IoSpace::Pio`, offsets relative to [`PCI_CONF1_BASE_PORT`]). The device is
/// registered on the bus once per space (two bindings, one `device_index`).
#[derive(Default)]
pub struct PciEcam {
    functions: BTreeMap<(u8, u8, u8), Box<dyn PciFunction>>,
    conf1_latch: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PciEcamError {
    InvalidSlot,
    SlotOccupied,
    InvalidBusNumber,
}

impl PciEcam {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a single-function device. Only function 0 is accepted: the
    /// type-0 header has no multi-function bit, so enumerators never probe
    /// functions 1..=7 and they are not modelled.
    pub fn add_function(
        &mut self,
        bus: u8,
        device: u8,
        function: u8,
        config: Box<dyn PciFunction>,
    ) -> Result<(), PciEcamError> {
        if !(PCI_ECAM_START_BUS..=PCI_ECAM_END_BUS).contains(&bus) {
            return Err(PciEcamError::InvalidBusNumber);
        }
        if device > 31 || function != 0 {
            return Err(PciEcamError::InvalidSlot);
        }
        let key = (bus, device, function);
        if self.functions.contains_key(&key) {
            return Err(PciEcamError::SlotOccupied);
        }
        self.functions.insert(key, config);
        Ok(())
    }

    /// Shared read path for ECAM and conf1. Absent function: all ones.
    fn config_read(&mut self, address: EcamAddress, width: AccessWidth) -> u32 {
        match self
            .functions
            .get_mut(&(address.bus, address.device, address.function))
        {
            Some(function) => function.config_read(address.register, width),
            None => all_ones(width),
        }
    }

    /// Shared write path for ECAM and conf1. Absent function: dropped (master
    /// abort), not an error.
    fn config_write(&mut self, address: EcamAddress, width: AccessWidth, value: u32) {
        if let Some(function) =
            self.functions
                .get_mut(&(address.bus, address.device, address.function))
        {
            function.config_write(address.register, width, value);
        }
    }

    /// Checks width and alignment for both spaces before any state changes.
    fn validate_shape(access: DeviceAccess) -> Result<(), DeviceError> {
        let len = match access.width {
            AccessWidth::Qword => return Err(DeviceError::UnsupportedWidth),
            width => u64::from(width.bytes()),
        };
        if !access.offset.is_multiple_of(len) {
            return Err(DeviceError::Misaligned);
        }
        Ok(())
    }

    fn validate_ecam(access: DeviceAccess) -> Result<(EcamAddress, AccessWidth), DeviceError> {
        Self::validate_shape(access)?;
        let address = decode_ecam_offset(access.offset).map_err(|_| DeviceError::UnknownOffset)?;
        Ok((address, access.width))
    }

    /// Target of the data port for the latched address, or `None` when the
    /// enable bit is clear or the bus is not 0 (reads as all ones, writes are
    /// dropped). `n` is the byte offset inside the data dword (0..=3).
    fn conf1_target(&self, n: u16) -> Option<EcamAddress> {
        let latch = self.conf1_latch;
        if latch & CONF1_ENABLE == 0 {
            return None;
        }
        let bus = ((latch >> 16) & 0xFF) as u8;
        if bus != PCI_ECAM_START_BUS {
            // Conf1 can name any of 256 buses; only bus 0 exists. Unlike ECAM
            // (which rejects out-of-range buses with `UnknownOffset`), this is
            // an ordinary absent access: all ones / write dropped.
            return None;
        }
        Some(EcamAddress {
            bus,
            device: ((latch >> 11) & 0x1F) as u8,
            function: ((latch >> 8) & 0x7) as u8,
            register: (latch & 0xFC) as u16 + n,
        })
    }

    fn read_conf1(&mut self, access: DeviceAccess) -> Result<u64, DeviceError> {
        Self::validate_shape(access)?;
        match (access.offset, access.width) {
            (CONF1_ADDRESS_OFFSET, AccessWidth::Dword) => Ok(u64::from(self.conf1_latch)),
            // The latch is dword-only; 0xCF9..=0xCFB are separate registers.
            // Byte/word reads of 0xCF8..=0xCFB never expose latch bytes: they
            // read all ones, so the Linux conf2 probe (`inb(0xCF8) == 0 &&
            // inb(0xCFA) == 0`) fails whatever the latch holds.
            (CONF1_ADDRESS_OFFSET | CONF1_LEGACY_OFFSET..=CONF1_LEGACY_LAST, width) => {
                Ok(u64::from(all_ones(width)))
            }
            (CONF1_DATA_OFFSET..=CONF1_DATA_LAST, width) => {
                let n = (access.offset - CONF1_DATA_OFFSET) as u16;
                Ok(match self.conf1_target(n) {
                    Some(address) => u64::from(self.config_read(address, width)),
                    None => u64::from(all_ones(width)),
                })
            }
            // 0xCF9 is the reset control register; reset is not implemented.
            // An explicit error: a silent ignore would hide a reset that does
            // not work. Offsets past the block take the same path.
            _ => Err(DeviceError::UnknownOffset),
        }
    }

    fn write_conf1(&mut self, access: DeviceAccess, value: u64) -> Result<(), DeviceError> {
        Self::validate_shape(access)?;
        match (access.offset, access.width) {
            (CONF1_ADDRESS_OFFSET, AccessWidth::Dword) => {
                self.conf1_latch = (value as u32) & CONF1_LATCH_MASK;
                Ok(())
            }
            // Byte/word writes to 0xCF8..=0xCFB (including Linux `outb` to 0xCFB
            // and the conf2 probe's `outb` to 0xCF8/0xCFA) are ignored.
            (CONF1_ADDRESS_OFFSET | CONF1_LEGACY_OFFSET..=CONF1_LEGACY_LAST, _) => Ok(()),
            (CONF1_DATA_OFFSET..=CONF1_DATA_LAST, width) => {
                let n = (access.offset - CONF1_DATA_OFFSET) as u16;
                if let Some(address) = self.conf1_target(n) {
                    self.config_write(address, width, value as u32);
                }
                Ok(())
            }
            // 0xCF9: reset control not implemented (see `read_conf1`).
            _ => Err(DeviceError::UnknownOffset),
        }
    }
}

fn all_ones(width: AccessWidth) -> u32 {
    match width {
        AccessWidth::Byte => 0xFF,
        AccessWidth::Word => 0xFFFF,
        _ => 0xFFFF_FFFF,
    }
}

impl BusDevice for PciEcam {
    fn read(&mut self, access: DeviceAccess) -> Result<u64, DeviceError> {
        match access.space {
            IoSpace::Mmio => {
                let (address, width) = Self::validate_ecam(access)?;
                Ok(u64::from(self.config_read(address, width)))
            }
            IoSpace::Pio => self.read_conf1(access),
        }
    }

    fn write(&mut self, access: DeviceAccess, value: u64) -> Result<(), DeviceError> {
        match access.space {
            IoSpace::Mmio => {
                let (address, width) = Self::validate_ecam(access)?;
                self.config_write(address, width, value as u32);
                Ok(())
            }
            IoSpace::Pio => self.write_conf1(access, value),
        }
    }
}

/// The configuration device shared by two front ends: the machine bus and the firmware's exact
/// MMIO windows (the firmware profile serves ECAM beside its other device registers). Both see
/// one function table.
#[derive(Clone)]
pub(crate) struct SharedPciEcam(std::sync::Arc<std::sync::Mutex<PciEcam>>);

impl SharedPciEcam {
    pub(crate) fn new(ecam: PciEcam) -> Self {
        Self(std::sync::Arc::new(std::sync::Mutex::new(ecam)))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, PciEcam> {
        self.0.lock().unwrap_or_else(|error| error.into_inner())
    }

    pub(crate) fn read_mmio(&self, access: DeviceAccess) -> Result<u64, DeviceError> {
        BusDevice::read(&mut *self.lock(), access)
    }

    pub(crate) fn write_mmio(&self, access: DeviceAccess, value: u64) -> Result<(), DeviceError> {
        BusDevice::write(&mut *self.lock(), access, value)
    }
}

impl BusDevice for SharedPciEcam {
    fn read(&mut self, access: DeviceAccess) -> Result<u64, DeviceError> {
        self.read_mmio(access)
    }

    fn write(&mut self, access: DeviceAccess, value: u64) -> Result<(), DeviceError> {
        self.write_mmio(access, value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        BusAccessError, GuestPhysicalAddress, GuestPhysicalRange, MachineBus, MachineMemoryMap,
        MemoryRegionKind, MemoryRegionSpec, MmioBinding, PortAddress, PortRange, PortRegionBinding,
        RamLimits,
    };
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    // diagnostic-only, не объявляется платой
    const TEST_VENDOR: u16 = 0xD1A6;
    const TEST_DEVICE: u16 = 0x0001;
    const TEST_CLASS_UNCLASSIFIED: u32 = 0xFF0000;
    const TEST_BAR0_SIZE: u32 = 4096;

    fn endpoint() -> Type0Config {
        Type0Config::new(
            TEST_VENDOR,
            TEST_DEVICE,
            1,
            TEST_CLASS_UNCLASSIFIED,
            Some(TEST_BAR0_SIZE),
        )
        .unwrap()
    }

    fn acc(offset: u64, width: AccessWidth) -> DeviceAccess {
        DeviceAccess {
            space: IoSpace::Mmio,
            offset,
            width,
        }
    }

    fn pio(offset: u64, width: AccessWidth) -> DeviceAccess {
        DeviceAccess {
            space: IoSpace::Pio,
            offset,
            width,
        }
    }

    fn off(dev: u64, func: u64, reg: u64) -> u64 {
        (dev << 15) | (func << 12) | reg
    }

    fn ecam_with_endpoint() -> PciEcam {
        let mut ecam = PciEcam::new();
        ecam.add_function(0, 3, 0, Box::new(endpoint())).unwrap();
        ecam
    }

    use AccessWidth::{Byte, Dword, Qword, Word};

    #[test]
    fn window_does_not_overlap_other_devices() {
        use crate::display_device::{DISPLAY_REGISTERS_BASE, DISPLAY_REGISTERS_BYTES};
        use crate::nvme::{NVME_MMIO_BASE, NVME_MMIO_BYTES};
        // Compile-time: the window starts after the display registers and the
        // NVMe window, and ends at or below 0xFEC0_0000 (the upper bound of the
        // range left unassigned in FIRMWARE_BOOT.md).
        const _: () = assert!(DISPLAY_REGISTERS_BASE + DISPLAY_REGISTERS_BYTES <= PCI_ECAM_BASE);
        const _: () = assert!(NVME_MMIO_BASE + NVME_MMIO_BYTES <= PCI_ECAM_BASE);
        const _: () = assert!(PCI_ECAM_BASE + PCI_ECAM_BYTES <= 0xFEC0_0000);
        assert_eq!(PCI_ECAM_BYTES, 1 << 20);
    }

    #[test]
    fn descriptor_matches_the_window_constants() {
        let d = PCI_ECAM_DESCRIPTOR;
        assert_eq!(
            (d.segment, d.start_bus, d.end_bus, d.base, d.size),
            (0, 0, 0, 0xFC10_0000, 0x10_0000)
        );
        assert_eq!(d.handoff_param1(), 0);
        let wide = PciEcamDescriptor {
            start_bus: 4,
            end_bus: 7,
            ..d
        };
        assert_eq!(wide.handoff_param1(), 4 | (7 << 8));
    }

    #[test]
    fn class_code_wider_than_24_bits_is_rejected() {
        assert_eq!(
            Type0Config::new(1, 1, 0, 0x0100_0000, None),
            Err(Type0ConfigError::InvalidClassCode(0x0100_0000))
        );
        assert!(Type0Config::new(1, 1, 0, 0xFF_FFFF, None).is_ok());
    }

    #[test]
    fn decode_edges() {
        let first = decode_ecam_offset(0).unwrap();
        assert_eq!(
            (first.bus, first.device, first.function, first.register),
            (0, 0, 0, 0)
        );
        let last = decode_ecam_offset(PCI_ECAM_BYTES - 1).unwrap();
        assert_eq!(
            (last.bus, last.device, last.function, last.register),
            (0, 31, 7, 4095)
        );
        let mid = decode_ecam_offset(off(5, 2, 0x10)).unwrap();
        assert_eq!((mid.device, mid.function, mid.register), (5, 2, 0x10));
        assert_eq!(
            decode_ecam_offset(PCI_ECAM_BYTES),
            Err(EcamAddressError::InvalidBusNumber(1))
        );
        assert_eq!(
            decode_ecam_offset(256 << 20),
            Err(EcamAddressError::OutsideWindow)
        );
        let mut ecam = PciEcam::new();
        assert_eq!(
            ecam.read(acc(PCI_ECAM_BYTES, Byte)),
            Err(DeviceError::UnknownOffset)
        );
        assert_eq!(
            ecam.add_function(1, 0, 0, Box::new(endpoint())),
            Err(PciEcamError::InvalidBusNumber)
        );
        assert_eq!(
            ecam.add_function(0, 32, 0, Box::new(endpoint())),
            Err(PciEcamError::InvalidSlot)
        );
        assert_eq!(
            ecam.add_function(0, 3, 1, Box::new(endpoint())),
            Err(PciEcamError::InvalidSlot)
        );
    }

    #[test]
    fn widths_and_alignment() {
        let mut ecam = ecam_with_endpoint();
        let base = off(3, 0, 0);
        assert_eq!(
            ecam.read(acc(base, Qword)),
            Err(DeviceError::UnsupportedWidth)
        );
        assert_eq!(
            ecam.write(acc(base, Qword), 0),
            Err(DeviceError::UnsupportedWidth)
        );
        assert_eq!(ecam.read(acc(base + 1, Word)), Err(DeviceError::Misaligned));
        assert_eq!(
            ecam.read(acc(base + 2, Dword)),
            Err(DeviceError::Misaligned)
        );
        assert_eq!(
            ecam.write(acc(base + 3, Word), 0),
            Err(DeviceError::Misaligned)
        );
        assert!(ecam.read(acc(base + 1, Byte)).is_ok());
        assert!(ecam.read(acc(base + 2, Word)).is_ok());
        assert!(ecam.read(acc(base + 4, Dword)).is_ok());
        // The conf1 block is reached only through `IoSpace::Pio` (S4-30b): a
        // byte read of the latch offset is all ones, never an ECAM access.
        let pio = DeviceAccess {
            space: IoSpace::Pio,
            offset: 0,
            width: Byte,
        };
        assert_eq!(ecam.read(pio), Ok(0xFF));
    }

    struct Counting(Arc<AtomicU32>);
    impl PciFunction for Counting {
        fn config_read(&mut self, _: u16, _: AccessWidth) -> u32 {
            self.0.fetch_add(1, Ordering::Relaxed);
            0
        }
        fn config_write(&mut self, _: u16, _: AccessWidth, _: u32) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn absent_function() {
        let calls = Arc::new(AtomicU32::new(0));
        let mut ecam = PciEcam::new();
        ecam.add_function(0, 1, 0, Box::new(Counting(calls.clone())))
            .unwrap();
        ecam.add_function(0, 3, 0, Box::new(endpoint())).unwrap();
        for (dev, func) in [(0, 0), (1, 1), (2, 0), (31, 7), (3, 1)] {
            let o = off(dev, func, 0);
            assert_eq!(ecam.read(acc(o, Byte)), Ok(0xFF));
            assert_eq!(ecam.read(acc(o, Word)), Ok(0xFFFF));
            assert_eq!(ecam.read(acc(o, Dword)), Ok(0xFFFF_FFFF));
            ecam.write(acc(o + 4, Word), 0x7).unwrap();
            ecam.write(acc(o + 0x3C, Byte), 0x55).unwrap();
        }
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        let present = off(3, 0, 4);
        assert_eq!(ecam.read(acc(present, Word)), Ok(0));
        assert_eq!(ecam.read(acc(off(3, 0, 0x3C), Byte)), Ok(0));
    }

    #[test]
    fn display_bar_function_uses_fixed_masks_partial_writes_and_shared_frontends() {
        let (handle, function) = DisplayPciHandle::new(true);
        let mut ecam = PciEcam::new();
        ecam.add_function(0, 3, 0, function).unwrap();
        assert_eq!(ecam.read(acc(off(3, 0, 0x00), Dword)).unwrap(), 0x0001_4F44);
        assert_eq!(ecam.read(acc(off(3, 0, 0x08), Dword)).unwrap(), 0x0380_0000);
        assert_eq!(ecam.read(acc(off(3, 0, 0x18), Dword)).unwrap(), 0xF400_0000);

        ecam.write(acc(off(3, 0, 0x10), Dword), 0xFFFF_FFFF)
            .unwrap();
        ecam.write(acc(off(3, 0, 0x14), Dword), 0xFFFF_FFFF)
            .unwrap();
        ecam.write(acc(off(3, 0, 0x18), Dword), 0xFFFF_FFFF)
            .unwrap();
        assert_eq!(ecam.read(acc(off(3, 0, 0x10), Dword)).unwrap(), 0xFFFF_F000);
        assert_eq!(ecam.read(acc(off(3, 0, 0x14), Dword)).unwrap(), 0xFC00_0000);
        assert_eq!(ecam.read(acc(off(3, 0, 0x18), Dword)).unwrap(), 0xFC00_0000);
        let snapshot = handle.take_snapshot().unwrap();
        assert_eq!(snapshot.bar0, 0xFFFF_F000);
        assert_eq!(snapshot.bar1, 0xFC00_0000);
        assert_eq!(snapshot.bar2, 0xFC00_0000);
        assert!(!snapshot.memory_enabled);

        ecam.write(acc(off(3, 0, 0x13), Byte), 0xFD).unwrap();
        ecam.write(acc(off(3, 0, 0x17), Byte), 0xE0).unwrap();
        ecam.write(acc(off(3, 0, 0x1B), Byte), 0xE4).unwrap();
        ecam.write(acc(off(3, 0, 0x04), Word), u64::from(COMMAND_MEMORY_ENABLE))
            .unwrap();
        let snapshot = handle.take_snapshot().unwrap();
        assert_eq!(snapshot.bar0, 0xFDFF_F000);
        assert_eq!(snapshot.bar1, 0xE000_0000);
        assert_eq!(snapshot.bar2, 0xE400_0000);
        assert!(snapshot.memory_enabled);
        ecam.write(
            pio(CONF1_ADDRESS_OFFSET, Dword),
            0x8000_0000 | (3 << 11) | 0x10,
        )
        .unwrap();
        assert_eq!(
            ecam.read(pio(CONF1_DATA_OFFSET, Dword)).unwrap(),
            0xFDFF_F000
        );
        ecam.write(
            pio(CONF1_ADDRESS_OFFSET, Dword),
            0x8000_0000 | (3 << 11) | 0x14,
        )
        .unwrap();
        assert_eq!(
            ecam.read(pio(CONF1_DATA_OFFSET, Dword)).unwrap(),
            0xE000_0000
        );
        ecam.write(
            pio(CONF1_ADDRESS_OFFSET, Dword),
            0x8000_0000 | (3 << 11) | 0x18,
        )
        .unwrap();
        assert_eq!(
            ecam.read(pio(CONF1_DATA_OFFSET, Dword)).unwrap(),
            0xE400_0000
        );
    }

    #[test]
    fn display_pci_bar2_is_absent_in_one_screen_profile() {
        let (handle, function) = DisplayPciHandle::new(false);
        let mut ecam = PciEcam::new();
        ecam.add_function(0, 3, 0, function).unwrap();
        assert_eq!(ecam.read(acc(off(3, 0, 0x18), Dword)).unwrap(), 0);
        ecam.write(acc(off(3, 0, 0x18), Dword), u32::MAX.into())
            .unwrap();
        assert_eq!(ecam.read(acc(off(3, 0, 0x18), Dword)).unwrap(), 0);
        assert!(handle.take_snapshot().is_none());
        assert_eq!(
            handle
                .pending_flag()
                .load(std::sync::atomic::Ordering::Acquire),
            false
        );
    }

    #[test]
    fn endpoint_identity_and_readonly() {
        let mut ecam = ecam_with_endpoint();
        let b = off(3, 0, 0);
        assert_eq!(ecam.read(acc(b, Word)), Ok(u64::from(TEST_VENDOR)));
        assert_eq!(ecam.read(acc(b + 2, Word)), Ok(u64::from(TEST_DEVICE)));
        assert_eq!(
            ecam.read(acc(b, Dword)),
            Ok(u64::from(TEST_VENDOR) | (u64::from(TEST_DEVICE) << 16))
        );
        assert_eq!(ecam.read(acc(b + 0x08, Dword)), Ok(0xFF00_0001));
        assert_eq!(ecam.read(acc(b + 0x0B, Byte)), Ok(0xFF));
        assert_eq!(ecam.read(acc(b + 0x0E, Byte)), Ok(0));
        assert_eq!(ecam.read(acc(b + 0x34, Byte)), Ok(0));
        // RO fields ignore writes.
        for (reg, w) in [
            (0x00, Dword),
            (0x02, Word),
            (0x06, Word),
            (0x08, Dword),
            (0x0E, Byte),
            (0x14, Dword),
            (0x27, Byte),
            (0x3D, Byte),
            (0x100, Dword),
            (0xFFC, Dword),
        ] {
            ecam.write(acc(b + reg, w), 0xFFFF_FFFF).unwrap();
        }
        assert_eq!(
            ecam.read(acc(b, Dword)),
            Ok(u64::from(TEST_VENDOR) | (u64::from(TEST_DEVICE) << 16))
        );
        assert_eq!(ecam.read(acc(b + 0x06, Word)), Ok(0));
        assert_eq!(ecam.read(acc(b + 0x08, Dword)), Ok(0xFF00_0001));
        assert_eq!(ecam.read(acc(b + 0x0E, Byte)), Ok(0));
        assert_eq!(ecam.read(acc(b + 0x14, Dword)), Ok(0));
        assert_eq!(ecam.read(acc(b + 0x3D, Byte)), Ok(0));
        assert_eq!(ecam.read(acc(b + 0x100, Dword)), Ok(0));
        assert_eq!(ecam.read(acc(b + 0xFFC, Dword)), Ok(0));
    }

    #[test]
    fn endpoint_command_and_interrupt_line() {
        let mut ecam = ecam_with_endpoint();
        let b = off(3, 0, 0);
        ecam.write(acc(b + 4, Word), 0xFFFF).unwrap();
        assert_eq!(ecam.read(acc(b + 4, Word)), Ok(0x7));
        assert_eq!(ecam.read(acc(b + 4, Dword)), Ok(0x7)); // status stays 0
        ecam.write(acc(b + 4, Dword), 0xFFFF_0002).unwrap();
        assert_eq!(ecam.read(acc(b + 4, Word)), Ok(0x2));
        ecam.write(acc(b + 4, Byte), 0x5).unwrap();
        assert_eq!(ecam.read(acc(b + 4, Word)), Ok(0x5));
        ecam.write(acc(b + 5, Byte), 0xFF).unwrap();
        assert_eq!(ecam.read(acc(b + 4, Word)), Ok(0x5));
        ecam.write(acc(b + 0x3C, Byte), 0xA5).unwrap();
        assert_eq!(ecam.read(acc(b + 0x3C, Byte)), Ok(0xA5));
        assert_eq!(ecam.read(acc(b + 0x3D, Byte)), Ok(0));
        ecam.write(acc(b + 0x3C, Dword), 0xFFFF_FF11).unwrap();
        assert_eq!(ecam.read(acc(b + 0x3C, Dword)), Ok(0x11));
    }

    #[test]
    fn endpoint_bar_sizing() {
        let mut ecam = ecam_with_endpoint();
        let bar = off(3, 0, 0x10);
        assert_eq!(ecam.read(acc(bar, Dword)), Ok(0));
        ecam.write(acc(bar, Dword), 0xFFFF_FFFF).unwrap();
        assert_eq!(ecam.read(acc(bar, Dword)), Ok(0xFFFF_F000));
        ecam.write(acc(bar, Dword), 0x1234_5678).unwrap();
        assert_eq!(ecam.read(acc(bar, Dword)), Ok(0x1234_5000));
        // RO bits 0..3 stay zero (memory, 32-bit, non-prefetchable).
        ecam.write(acc(bar, Dword), 0x0000_000F).unwrap();
        assert_eq!(ecam.read(acc(bar, Dword)).unwrap() & 0xF, 0);
        ecam.write(acc(bar, Dword), 0xFFFF_FFFF).unwrap();
        ecam.write(acc(bar, Dword), 0x8000_0000).unwrap();
        assert_eq!(ecam.read(acc(bar, Dword)), Ok(0x8000_0000));
        // Misaligned writes are rejected and change nothing.
        assert_eq!(
            ecam.write(acc(bar + 1, Dword), 0),
            Err(DeviceError::Misaligned)
        );
        assert_eq!(
            ecam.write(acc(bar + 2, Dword), 0),
            Err(DeviceError::Misaligned)
        );
        assert_eq!(ecam.read(acc(bar, Dword)), Ok(0x8000_0000));
        // Byte write merges and masks.
        ecam.write(acc(bar + 1, Byte), 0xFF).unwrap();
        assert_eq!(ecam.read(acc(bar, Dword)), Ok(0x8000_F000));
        // Other BARs are RO 0.
        for i in 1..6 {
            ecam.write(acc(off(3, 0, 0x10 + 4 * i), Dword), 0xFFFF_FFFF)
                .unwrap();
            assert_eq!(ecam.read(acc(off(3, 0, 0x10 + 4 * i), Dword)), Ok(0));
        }
    }

    #[test]
    fn invalid_bar_size_rejected() {
        for size in [0, 8, 24, 4097] {
            assert_eq!(
                Type0Config::new(1, 1, 0, 0, Some(size)),
                Err(Type0ConfigError::InvalidBarSize(size))
            );
        }
        let mut none = Type0Config::new(1, 1, 0, 0, None).unwrap();
        none.config_write(0x10, Dword, 0xFFFF_FFFF);
        assert_eq!(none.config_read(0x10, Dword), 0);
    }

    #[test]
    fn device_error_leaves_state_unchanged() {
        let mut ecam = ecam_with_endpoint();
        let b = off(3, 0, 0);
        ecam.write(acc(b + 0x3C, Byte), 0x42).unwrap();
        assert!(ecam.write(acc(b + 0x3C, Qword), 0xFF).is_err());
        assert!(ecam.write(acc(b + 0x3D, Dword), 0xFF).is_err());
        assert!(ecam.write(acc(PCI_ECAM_BYTES + 0x3C, Byte), 0xFF).is_err());
        assert_eq!(ecam.read(acc(b + 0x3C, Byte)), Ok(0x42));
    }

    fn bus_with_ecam() -> MachineBus {
        let range =
            |start, len| GuestPhysicalRange::new(GuestPhysicalAddress::new(start), len).unwrap();
        let map = MachineMemoryMap::new(
            36,
            vec![
                MemoryRegionSpec::new(range(0, 1 << 20), MemoryRegionKind::Ram),
                MemoryRegionSpec::new(range(PCI_ECAM_BASE, PCI_ECAM_BYTES), MemoryRegionKind::Mmio),
            ],
        )
        .unwrap();
        MachineBus::new(
            map,
            RamLimits::new(1 << 20),
            vec![Box::new(ecam_with_endpoint())],
            vec![MmioBinding {
                region_start: GuestPhysicalAddress::new(PCI_ECAM_BASE),
                device_index: 0,
            }],
            // Same device object as the ECAM window: one table, two bindings.
            vec![PortRegionBinding {
                range: PortRange::new(PortAddress::new(PCI_CONF1_BASE_PORT), PCI_CONF1_PORT_BYTES)
                    .unwrap(),
                device_index: 0,
            }],
        )
        .unwrap()
    }

    #[test]
    fn through_machine_bus() {
        let mut bus = bus_with_ecam();
        let at = |o: u64| GuestPhysicalAddress::new(PCI_ECAM_BASE + o);
        assert_eq!(
            bus.read_physical(at(off(3, 0, 0)), Dword),
            Ok(u64::from(TEST_VENDOR) | (u64::from(TEST_DEVICE) << 16))
        );
        assert_eq!(bus.read_physical(at(off(4, 0, 0)), Dword), Ok(0xFFFF_FFFF));
        bus.write_physical(at(off(3, 0, 0x3C)), Byte, 0x7, |_| {})
            .unwrap();
        assert_eq!(bus.read_physical(at(off(3, 0, 0x3C)), Byte), Ok(0x7));
        assert!(matches!(
            bus.read_physical(at(off(3, 0, 0)), Qword),
            Err(BusAccessError::Device {
                source: DeviceError::UnsupportedWidth,
                ..
            })
        ));
        assert!(matches!(
            bus.read_physical(at(off(3, 0, 1)), Word),
            Err(BusAccessError::Device {
                source: DeviceError::Misaligned,
                ..
            })
        ));
        // Outside the window never reaches the ECAM device.
        let outside = GuestPhysicalAddress::new(PCI_ECAM_BASE + PCI_ECAM_BYTES);
        assert!(bus.read_physical(outside, Byte).is_err());
        assert!(!matches!(
            bus.read_physical(outside, Byte),
            Err(BusAccessError::Device { .. })
        ));
        assert_eq!(bus.read_physical(at(off(3, 0, 0x3C)), Byte), Ok(0x7));
    }

    #[test]
    fn overlapping_registration_rejected() {
        let range =
            |start, len| GuestPhysicalRange::new(GuestPhysicalAddress::new(start), len).unwrap();
        let map = MachineMemoryMap::new(
            36,
            vec![
                MemoryRegionSpec::new(range(0, 1 << 20), MemoryRegionKind::Ram),
                MemoryRegionSpec::new(range(PCI_ECAM_BASE, PCI_ECAM_BYTES), MemoryRegionKind::Mmio),
                MemoryRegionSpec::new(
                    range(PCI_ECAM_BASE + 0x8_0000, 0x1000),
                    MemoryRegionKind::Mmio,
                ),
            ],
        );
        assert!(map.is_err());
        // Binding the same region twice is rejected by the bus.
        let map = MachineMemoryMap::new(
            36,
            vec![
                MemoryRegionSpec::new(range(0, 1 << 20), MemoryRegionKind::Ram),
                MemoryRegionSpec::new(range(PCI_ECAM_BASE, PCI_ECAM_BYTES), MemoryRegionKind::Mmio),
            ],
        )
        .unwrap();
        let binding = || MmioBinding {
            region_start: GuestPhysicalAddress::new(PCI_ECAM_BASE),
            device_index: 0,
        };
        assert!(
            MachineBus::new(
                map,
                RamLimits::new(1 << 20),
                vec![Box::new(PciEcam::new())],
                vec![binding(), binding()],
                vec![],
            )
            .is_err()
        );
    }

    // ---- S4-30b: legacy conf1 over the same function table ----

    const CF8: u16 = 0xCF8;
    const CFC: u16 = 0xCFC;

    fn port(p: u16) -> PortAddress {
        PortAddress::new(p)
    }

    /// Conf1 address for bus 0.
    fn conf1(dev: u32, func: u32, reg: u32) -> u32 {
        0x8000_0000 | (dev << 11) | (func << 8) | (reg & 0xFC)
    }

    fn device_error(result: Result<impl std::fmt::Debug, BusAccessError>) -> DeviceError {
        match result {
            Err(BusAccessError::Device { source, .. }) => source,
            other => panic!("expected device error, got {other:?}"),
        }
    }

    fn inl(bus: &mut MachineBus, p: u16) -> u32 {
        bus.read_port(port(p), Dword).unwrap()
    }

    fn outl(bus: &mut MachineBus, p: u16, v: u32) {
        bus.write_port(port(p), Dword, v).unwrap();
    }

    fn ecam_at(o: u64) -> GuestPhysicalAddress {
        GuestPhysicalAddress::new(PCI_ECAM_BASE + o)
    }

    #[test]
    fn linux_pci_check_type1_sequence() {
        let mut bus = bus_with_ecam();
        // Exact order of pci_check_type1 (arch/x86/pci/direct.c): outb 0xCFB,
        // save latch, write 0x80000000, read it back, sanity check, restore.
        bus.write_port(port(0xCFB), Byte, 0x01).unwrap();
        let saved = inl(&mut bus, CF8);
        assert_eq!(saved, 0);
        outl(&mut bus, CF8, 0x8000_0000);
        assert_eq!(inl(&mut bus, CF8), 0x8000_0000);
        // pci_sanity_check reads the class word (0x0A) and the vendor word
        // (0x00) of 00:00.0; no host bridge is declared, so both are all ones.
        outl(&mut bus, CF8, conf1(0, 0, 0x0A));
        assert_eq!(bus.read_port(port(CFC + 2), Word), Ok(0xFFFF));
        outl(&mut bus, CF8, conf1(0, 0, 0x00));
        assert_eq!(bus.read_port(port(CFC), Word), Ok(0xFFFF));
        outl(&mut bus, CF8, saved);
        assert_eq!(inl(&mut bus, CF8), 0);
        // A non-zero previous latch is restored exactly.
        outl(&mut bus, CF8, conf1(3, 0, 0x3C));
        bus.write_port(port(0xCFB), Byte, 0x01).unwrap();
        let saved = inl(&mut bus, CF8);
        outl(&mut bus, CF8, 0x8000_0000);
        assert_eq!(inl(&mut bus, CF8), 0x8000_0000);
        outl(&mut bus, CF8, saved);
        assert_eq!(inl(&mut bus, CF8), conf1(3, 0, 0x3C));
    }

    #[test]
    fn latch_keeps_only_supported_bits() {
        let mut bus = bus_with_ecam();
        outl(&mut bus, CF8, 0xFFFF_FFFF);
        assert_eq!(inl(&mut bus, CF8), 0x80FF_FFFC);
        outl(&mut bus, CF8, 0x7FFF_FFFF);
        assert_eq!(inl(&mut bus, CF8), 0x00FF_FFFC);
        outl(&mut bus, CF8, 0x0F00_0003);
        assert_eq!(inl(&mut bus, CF8), 0);
        // Bits 1:0 are dropped: register field 0 with bits 1:0 = 3 reads back as 0.
        outl(&mut bus, CF8, conf1(3, 0, 0) | 3);
        assert_eq!(inl(&mut bus, CF8), conf1(3, 0, 0));
    }

    #[test]
    fn disabled_latch_reads_ones_and_drops_writes() {
        let mut bus = bus_with_ecam();
        // Aim the latch at the endpoint but keep bit 31 clear.
        let aimed = conf1(3, 0, 0) & 0x7FFF_FFFF;
        outl(&mut bus, CF8, aimed);
        assert_eq!(inl(&mut bus, CF8), aimed);
        assert_eq!(bus.read_port(port(CFC), Byte), Ok(0xFF));
        assert_eq!(bus.read_port(port(CFC + 2), Word), Ok(0xFFFF));
        assert_eq!(inl(&mut bus, CFC), 0xFFFF_FFFF);
        // Write command through the disabled latch, then enable and look.
        outl(&mut bus, CF8, aimed | (4 & 0xFC));
        bus.write_port(port(CFC), Word, 0x7).unwrap();
        outl(&mut bus, CF8, conf1(3, 0, 4));
        assert_eq!(bus.read_port(port(CFC), Word), Ok(0));
        // The latch survives the data accesses.
        assert_eq!(inl(&mut bus, CF8), conf1(3, 0, 4));
    }

    #[test]
    fn conf1_decodes_device_function_register() {
        let mut bus = bus_with_ecam();
        outl(&mut bus, CF8, conf1(3, 0, 0));
        assert_eq!(
            inl(&mut bus, CFC),
            u32::from(TEST_VENDOR) | (u32::from(TEST_DEVICE) << 16)
        );
        // Byte and word through CFC+n.
        assert_eq!(
            bus.read_port(port(CFC), Byte),
            Ok(u32::from(TEST_VENDOR & 0xFF))
        );
        assert_eq!(
            bus.read_port(port(CFC + 1), Byte),
            Ok(u32::from(TEST_VENDOR >> 8))
        );
        assert_eq!(bus.read_port(port(CFC), Word), Ok(u32::from(TEST_VENDOR)));
        assert_eq!(
            bus.read_port(port(CFC + 2), Word),
            Ok(u32::from(TEST_DEVICE))
        );
        // Register field plus n: latch register 0x08 + byte 3 is class code.
        outl(&mut bus, CF8, conf1(3, 0, 0x08));
        assert_eq!(inl(&mut bus, CFC), 0xFF00_0001);
        assert_eq!(bus.read_port(port(CFC + 3), Byte), Ok(0xFF));
        // Other devices and functions are absent.
        for (dev, func) in [(0, 0), (2, 0), (4, 0), (31, 0), (3, 1), (3, 7)] {
            outl(&mut bus, CF8, conf1(dev, func, 0));
            assert_eq!(inl(&mut bus, CFC), 0xFFFF_FFFF, "{dev}:{func}");
            assert_eq!(bus.read_port(port(CFC + 1), Byte), Ok(0xFF));
        }
        // Writes: byte at 0xCFC+n merges into the register (interrupt line).
        outl(&mut bus, CF8, conf1(3, 0, 0x3C));
        bus.write_port(port(CFC), Byte, 0xA5).unwrap();
        assert_eq!(bus.read_port(port(CFC), Byte), Ok(0xA5));
        assert_eq!(bus.read_port(port(CFC + 1), Byte), Ok(0));
        // The highest conf1 register (0xFC) is reachable and reads zero.
        outl(&mut bus, CF8, conf1(3, 0, 0xFC));
        assert_eq!(inl(&mut bus, CFC), 0);
        // Writes to an absent function are dropped and never reach it.
        let calls = Arc::new(AtomicU32::new(0));
        let mut ecam = PciEcam::new();
        ecam.add_function(0, 1, 0, Box::new(Counting(calls.clone())))
            .unwrap();
        let pio = |offset, width| DeviceAccess {
            space: IoSpace::Pio,
            offset,
            width,
        };
        ecam.write(pio(0, Dword), u64::from(conf1(2, 0, 4)))
            .unwrap();
        ecam.write(pio(4, Dword), 0xFFFF_FFFF).unwrap();
        assert_eq!(ecam.read(pio(4, Dword)), Ok(0xFFFF_FFFF));
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        ecam.write(pio(0, Dword), u64::from(conf1(1, 0, 4)))
            .unwrap();
        ecam.write(pio(4, Word), 1).unwrap();
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn conf1_rejects_bad_shapes_without_changing_state() {
        let mut bus = bus_with_ecam();
        outl(&mut bus, CF8, conf1(3, 0, 0x3C));
        bus.write_port(port(CFC), Byte, 0x42).unwrap();
        let snapshot = |bus: &mut MachineBus| {
            (
                inl(bus, CF8),
                bus.read_port(port(CFC), Byte).unwrap(),
                bus.read_physical(ecam_at(off(3, 0, 0x3C)), Byte).unwrap(),
            )
        };
        let before = snapshot(&mut bus);
        assert_eq!(before, (conf1(3, 0, 0x3C), 0x42, 0x42));
        // Qword is rejected by the bus; the device rejects it too.
        assert_eq!(
            bus.write_port(port(CFC), Qword, 0xFF),
            Err(BusAccessError::UnsupportedWidth)
        );
        assert_eq!(
            bus.read_port(port(CFC), Qword),
            Err(BusAccessError::UnsupportedWidth)
        );
        let mut ecam = ecam_with_endpoint();
        let pio = |offset, width| DeviceAccess {
            space: IoSpace::Pio,
            offset,
            width,
        };
        assert_eq!(ecam.read(pio(4, Qword)), Err(DeviceError::UnsupportedWidth));
        assert_eq!(
            ecam.write(pio(0, Qword), 0xFFFF_FFFF),
            Err(DeviceError::UnsupportedWidth)
        );
        // Misaligned data accesses. Inside the block the device reports
        // `Misaligned`; accesses that also run past 0xCFF never reach it.
        for (p, w) in [(CFC + 1, Word), (CFC - 2, Dword), (CFC - 3, Dword)] {
            assert_eq!(
                device_error(bus.write_port(port(p), w, 0xFFFF_FFFF)),
                DeviceError::Misaligned
            );
            assert_eq!(
                device_error(bus.read_port(port(p), w)),
                DeviceError::Misaligned
            );
        }
        for (p, w) in [(CFC + 1, Dword), (CFC + 2, Dword), (CFC + 3, Word)] {
            assert_eq!(
                bus.write_port(port(p), w, 0xFFFF_FFFF),
                Err(BusAccessError::CrossesRegion)
            );
            assert_eq!(
                bus.read_port(port(p), w),
                Err(BusAccessError::CrossesRegion)
            );
        }
        for (offset, w) in [(5, Dword), (6, Dword), (7, Word), (5, Word)] {
            assert_eq!(
                ecam.write(pio(offset, w), 0xFFFF_FFFF),
                Err(DeviceError::Misaligned)
            );
            assert_eq!(ecam.read(pio(offset, w)), Err(DeviceError::Misaligned));
        }
        // The latch changes only by dword write: byte/word writes are ignored
        // and byte/word reads give all ones (never latch bytes).
        for w in [Byte, Word] {
            bus.write_port(port(CF8), w, 0x8000_0000).unwrap();
            assert_eq!(bus.read_port(port(CF8), w).unwrap(), all_ones(w));
        }
        // Outside the block: not a device access at all.
        assert_eq!(
            bus.write_port(port(0xD00), Byte, 1),
            Err(BusAccessError::UnmappedPort(port(0xD00)))
        );
        // Every rejected access on the bus above left the latch and the function intact.
        assert_eq!(snapshot(&mut bus), before);
    }

    #[test]
    fn conf1_and_ecam_share_function_state() {
        let mut bus = bus_with_ecam();
        // BAR0 sizing through conf1, seen through ECAM.
        outl(&mut bus, CF8, conf1(3, 0, 0x10));
        assert_eq!(inl(&mut bus, CFC), 0);
        outl(&mut bus, CFC, 0xFFFF_FFFF);
        assert_eq!(inl(&mut bus, CFC), 0xFFFF_F000);
        assert_eq!(
            bus.read_physical(ecam_at(off(3, 0, 0x10)), Dword),
            Ok(0xFFFF_F000)
        );
        // Program the BAR through ECAM, read it back through conf1.
        bus.write_physical(ecam_at(off(3, 0, 0x10)), Dword, 0x1234_5678, |_| {})
            .unwrap();
        assert_eq!(inl(&mut bus, CFC), 0x1234_5000);
        // Command through conf1 (word at 0xCFC), seen through ECAM, and back.
        outl(&mut bus, CF8, conf1(3, 0, 0x04));
        bus.write_port(port(CFC), Word, 0xFFFF).unwrap();
        assert_eq!(bus.read_physical(ecam_at(off(3, 0, 4)), Word), Ok(0x7));
        bus.write_physical(ecam_at(off(3, 0, 4)), Word, 0x2, |_| {})
            .unwrap();
        assert_eq!(bus.read_port(port(CFC), Word), Ok(0x2));
        // ECAM access does not disturb the conf1 latch.
        assert_eq!(inl(&mut bus, CF8), conf1(3, 0, 0x04));
    }

    #[test]
    fn conf1_bus_above_zero_is_absent_but_ecam_bus_is_error() {
        let mut bus = bus_with_ecam();
        // Conf1 names bus 1: ordinary absent access.
        for bus_number in [1u32, 0x7F, 0xFF] {
            outl(&mut bus, CF8, conf1(3, 0, 0x3C) | (bus_number << 16));
            assert_eq!(inl(&mut bus, CF8), conf1(3, 0, 0x3C) | (bus_number << 16));
            assert_eq!(inl(&mut bus, CFC), 0xFFFF_FFFF);
            assert_eq!(bus.read_port(port(CFC), Byte), Ok(0xFF));
            bus.write_port(port(CFC), Byte, 0x99).unwrap();
        }
        // The write above did not land on bus 0.
        outl(&mut bus, CF8, conf1(3, 0, 0x3C));
        assert_eq!(bus.read_port(port(CFC), Byte), Ok(0));
        // ECAM, same bus: UnknownOffset at the device (the bus never even
        // routes bus-1 offsets because the window covers bus 0 only).
        let mut ecam = ecam_with_endpoint();
        let bus1 = (1u64 << 20) | off(3, 0, 0x3C);
        assert_eq!(ecam.read(acc(bus1, Byte)), Err(DeviceError::UnknownOffset));
        assert_eq!(
            ecam.write(acc(bus1, Byte), 1),
            Err(DeviceError::UnknownOffset)
        );
        assert!(bus.read_physical(ecam_at(bus1), Byte).is_err());
    }

    #[test]
    fn ports_cf9_cfa_cfb_are_explicit() {
        let mut bus = bus_with_ecam();
        outl(&mut bus, CF8, conf1(3, 0, 0x3C));
        bus.write_port(port(CFC), Byte, 0x42).unwrap();
        let state = |bus: &mut MachineBus| (inl(bus, CF8), bus.read_port(port(CFC), Byte).unwrap());
        let before = state(&mut bus);
        // 0xCFA and 0xCFB: writes ignored, reads all ones, no state. 0xCFB
        // gets `outb(0x01)` from pci_check_type1; 0xCFA gets `outb(0)` from the
        // conf2 probe. Conf2 itself is not implemented.
        for p in [0xCFAu16, 0xCFB] {
            for v in [0x00, 0x01, 0xFF] {
                bus.write_port(port(p), Byte, v).unwrap();
                assert_eq!(bus.read_port(port(p), Byte), Ok(0xFF));
            }
        }
        bus.write_port(port(0xCFA), Word, 0).unwrap();
        assert_eq!(bus.read_port(port(0xCFA), Word), Ok(0xFFFF));
        assert_eq!(state(&mut bus), before);
        // 0xCF9 is the reset control register. Reset is not implemented, so
        // the access is an explicit device error (not a silent success that
        // would look like a completed reset), and nothing changes.
        assert_eq!(
            device_error(bus.write_port(port(0xCF9), Byte, 0x0E)),
            DeviceError::UnknownOffset
        );
        assert_eq!(
            device_error(bus.read_port(port(0xCF9), Byte)),
            DeviceError::UnknownOffset
        );
        // A word at 0xCF9 is misaligned.
        assert_eq!(
            device_error(bus.read_port(port(0xCF9), Word)),
            DeviceError::Misaligned
        );
        assert_eq!(state(&mut bus), before);
    }

    /// Linux `pci_check_type2` (arch/x86/pci/direct.c): conf2 works only if
    /// `inb(0xCF8) == 0 && inb(0xCFA) == 0` after three `outb(0, ..)`.
    fn check_type2_gate(bus: &mut MachineBus) -> bool {
        bus.write_port(port(0xCFB), Byte, 0).unwrap();
        bus.write_port(port(0xCF8), Byte, 0).unwrap();
        bus.write_port(port(0xCFA), Byte, 0).unwrap();
        bus.read_port(port(0xCF8), Byte).unwrap() == 0
            && bus.read_port(port(0xCFA), Byte).unwrap() == 0
    }

    #[test]
    fn conf2_probe_is_rejected_for_any_latch_state() {
        let mut bus = bus_with_ecam();
        // Fresh latch (0) would read 0x00 if latch bytes were exposed.
        assert!(!check_type2_gate(&mut bus));
        // After the type1 probe wrote 0x80000000 the low byte is also 0.
        outl(&mut bus, CF8, 0x8000_0000);
        assert!(!check_type2_gate(&mut bus));
        // The probe's byte writes never disturb the latch.
        assert_eq!(inl(&mut bus, CF8), 0x8000_0000);
        outl(&mut bus, CF8, conf1(3, 0, 0x3C));
        assert!(!check_type2_gate(&mut bus));
        assert_eq!(inl(&mut bus, CF8), conf1(3, 0, 0x3C));
        // The gate fails before conf2 data ports 0xC000..0xCFFF are touched.
        assert_eq!(
            bus.read_port(port(0xC000), Byte),
            Err(BusAccessError::UnmappedPort(port(0xC000)))
        );
    }
}
