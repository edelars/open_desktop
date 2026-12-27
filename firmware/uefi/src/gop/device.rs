//! Fixed-register display transport from DISPLAY_DEVICE.md §§4–6, 14.

use core::{
    ptr,
    sync::atomic::{Ordering, compiler_fence},
};

#[cfg(feature = "s8-20-nvme-fixture")]
use crate::pci::{self, ConfigSpace};
use crate::{
    acpi::manifest::device_type,
    handoff::{Handoff, region_kind},
    uefi::status::Status,
};

pub(super) const REGISTERS_BASE: u64 = 0xfc00_0000;
pub(super) const REGISTERS_BYTES: u64 = 0x1000;
const FRAMEBUFFER_BASE: u64 = 0xf800_0000;
const FRAMEBUFFER_BYTES: u64 = 0x0240_0000;
#[cfg(feature = "s8-20-nvme-fixture")]
const PCI_DISPLAY_DEVICE: u8 = 3;
#[cfg(feature = "s8-20-nvme-fixture")]
const PCI_ID: u16 = 0x00;
#[cfg(feature = "s8-20-nvme-fixture")]
const PCI_VENDOR_DEVICE: u32 = 0x0001_4f44;
#[cfg(feature = "s8-20-nvme-fixture")]
const PCI_DISPLAY_CLASS: u32 = 0x038000;
const SIGNATURE: u32 = 0x4246_444f;
const BGRX8888: u32 = 1;
pub(super) const PIXEL_BYTES: usize = 4;

const ID: usize = 0x000;
const VERSION: usize = 0x004;
const CAPS: usize = 0x008;
const MAX_WIDTH: usize = 0x00c;
const MAX_HEIGHT: usize = 0x010;
const FORMATS: usize = 0x014;
const FB_BASE_LOW: usize = 0x018;
const FB_BASE_HIGH: usize = 0x01c;
const FB_SIZE: usize = 0x020;
const WIDTH: usize = 0x040;
const HEIGHT: usize = 0x044;
const FORMAT: usize = 0x048;
const MODE_COMMIT: usize = 0x04c;
const ACTIVE_WIDTH: usize = 0x060;
const ACTIVE_HEIGHT: usize = 0x064;
const ACTIVE_FORMAT: usize = 0x068;
const STRIDE: usize = 0x06c;
const STATUS: usize = 0x070;
const FRAME_GENERATION: usize = 0x080;
const MODE_COUNT: usize = 0x110;
const MODE_TABLE: usize = 0x400;
const MODE_ENTRY_BYTES: usize = 16;
const MODE_TABLE_ENTRIES: u32 = 64;
const CAPS_MODE_LIST: u32 = 1;
const STATUS_ACTIVE: u32 = 1;
const STATUS_FRAME_READY: u32 = 1 << 1;
const COMMIT_ERROR_MASK: u32 = 0xff << 8;
const FRAME_ERROR_MASK: u32 = 0xff << 16;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Geometry {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) stride: u32,
    pub(super) bytes: usize,
}

impl Geometry {
    fn new(width: u32, height: u32, capacity: usize) -> Option<Self> {
        if width == 0 || height == 0 {
            return None;
        }
        let stride = width.checked_mul(PIXEL_BYTES as u32)?;
        let bytes = (stride as usize).checked_mul(height as usize)?;
        (bytes <= capacity).then_some(Self {
            width,
            height,
            stride,
            bytes,
        })
    }
}

pub(super) struct Display {
    pub(super) mode_count: u32,
    pub(super) framebuffer: u64,
    capacity: usize,
    max_width: u32,
    max_height: u32,
}

impl Display {
    /// # Safety
    /// The validated boot handoff describes the live board's identity map.
    pub(super) unsafe fn discover(handoff: &Handoff<'_>) -> Result<Option<Self>, Status> {
        let (devices, count) = handoff.device_entries();
        let Some((index, entry)) = devices[..count]
            .iter()
            .enumerate()
            .find(|(_, entry)| entry.device_type == device_type::DISPLAY && entry.is_present())
        else {
            return Ok(None);
        };
        let owner = index as u32;
        if entry.base != REGISTERS_BASE
            || entry.length != REGISTERS_BYTES
            || !handoff.regions().any(|region| {
                region.kind == region_kind::MMIO
                    && region.owner == owner
                    && region.base == REGISTERS_BASE
                    && region.length == REGISTERS_BYTES
            })
            || !handoff.regions().any(|region| {
                region.kind == region_kind::FRAMEBUFFER
                    && region.owner == owner
                    && region.attrs == 0
                    && region.base == FRAMEBUFFER_BASE
                    && region.length == FRAMEBUFFER_BYTES
            })
        {
            return Err(Status::DEVICE_ERROR);
        }
        // SAFETY: the exact register window and its framebuffer are mapped by the board.
        unsafe {
            #[cfg(feature = "s8-20-nvme-fixture")]
            if let Some(ecam_base) = pci::ecam_window(handoff).map_err(|_| Status::DEVICE_ERROR)? {
                // SAFETY: ecam_window validated a present bus-0 ECAM window in the handoff.
                let ecam = pci::Ecam::new(ecam_base);
                let second_framebuffer = handoff.regions().any(|region| {
                    region.kind == region_kind::FRAMEBUFFER
                        && region.owner == owner
                        && region.attrs == 1
                        && region.base == 0xf400_0000
                        && region.length == FRAMEBUFFER_BYTES
                });
                enable_fixture_pci_display(&ecam, second_framebuffer)?;
            }
            if Self::read(ID) != SIGNATURE
                || Self::read(VERSION) != 2
                || Self::read(CAPS) & CAPS_MODE_LIST == 0
                || Self::read(FORMATS) & (1 << BGRX8888) == 0
            {
                return Err(Status::UNSUPPORTED);
            }
            let framebuffer =
                u64::from(Self::read(FB_BASE_LOW)) | (u64::from(Self::read(FB_BASE_HIGH)) << 32);
            let capacity = Self::read(FB_SIZE) as usize;
            let mode_count = Self::read(MODE_COUNT);
            if framebuffer != FRAMEBUFFER_BASE
                || capacity as u64 != FRAMEBUFFER_BYTES
                || !(1..=MODE_TABLE_ENTRIES).contains(&mode_count)
            {
                return Err(Status::DEVICE_ERROR);
            }
            Ok(Some(Self {
                framebuffer,
                capacity,
                mode_count,
                max_width: Self::read(MAX_WIDTH),
                max_height: Self::read(MAX_HEIGHT),
            }))
        }
    }

    pub(super) fn mode(&self, number: u32) -> Result<Geometry, Status> {
        if number >= self.mode_count {
            return Err(Status::UNSUPPORTED);
        }
        let at = MODE_TABLE + number as usize * MODE_ENTRY_BYTES;
        // SAFETY: discovery validated the register window and table count.
        let (width, height, format) =
            unsafe { (Self::read(at), Self::read(at + 4), Self::read(at + 8)) };
        if width > self.max_width || height > self.max_height || format != BGRX8888 {
            return Err(Status::DEVICE_ERROR);
        }
        Geometry::new(width, height, self.capacity).ok_or(Status::DEVICE_ERROR)
    }

    pub(super) fn commit_mode(&self, mode: Geometry) -> Result<(), Status> {
        // SAFETY: discovery validated the window and mode() checked this geometry.
        unsafe {
            Self::write(WIDTH, mode.width);
            Self::write(HEIGHT, mode.height);
            Self::write(FORMAT, BGRX8888);
            Self::write(MODE_COMMIT, 1);
            if Self::read(STATUS) & (STATUS_ACTIVE | COMMIT_ERROR_MASK) != STATUS_ACTIVE
                || (
                    Self::read(ACTIVE_WIDTH),
                    Self::read(ACTIVE_HEIGHT),
                    Self::read(ACTIVE_FORMAT),
                    Self::read(STRIDE),
                ) != (mode.width, mode.height, BGRX8888, mode.stride)
            {
                return Err(Status::DEVICE_ERROR);
            }
        }
        Ok(())
    }

    pub(super) fn publish_frame(&self) -> Result<(), Status> {
        // Keep ordinary framebuffer stores before the volatile device doorbell.
        compiler_fence(Ordering::Release);
        // SAFETY: discovery validated the register window.
        unsafe {
            Self::write(FRAME_GENERATION, 0);
            if Self::read(STATUS) & (STATUS_FRAME_READY | FRAME_ERROR_MASK) != STATUS_FRAME_READY {
                return Err(Status::DEVICE_ERROR);
            }
        }
        Ok(())
    }

    unsafe fn read(offset: usize) -> u32 {
        let address = (REGISTERS_BASE as usize) + offset;
        // SAFETY: every caller validated this fixed MMIO window and uses aligned dword registers.
        unsafe { ptr::read_volatile(ptr::with_exposed_provenance(address)) }
    }

    unsafe fn write(offset: usize, value: u32) {
        let address = (REGISTERS_BASE as usize) + offset;
        // SAFETY: every caller validated this fixed MMIO window and uses aligned dword registers.
        unsafe { ptr::write_volatile(ptr::with_exposed_provenance_mut(address), value) };
    }
}

#[cfg(all(test, feature = "s8-20-nvme-fixture"))]
mod tests {
    use super::*;
    use core::cell::Cell;

    struct MockConfig {
        registers: [Cell<u32>; 16],
        writes: [Cell<u32>; 2],
        write_count: Cell<usize>,
        ignore_command_write: bool,
    }

    impl MockConfig {
        fn display(command: u32) -> Self {
            let mut registers = [0; 16];
            registers[(PCI_ID / 4) as usize] = PCI_VENDOR_DEVICE;
            registers[(pci::CLASS_REGISTER / 4) as usize] = PCI_DISPLAY_CLASS << 8;
            registers[(pci::COMMAND_REGISTER / 4) as usize] = command;
            registers[(pci::BAR0_LOW / 4) as usize] = 0xfc00_0000;
            registers[((pci::BAR0_LOW + 4) / 4) as usize] = 0xf800_0000;
            registers[((pci::BAR0_LOW + 8) / 4) as usize] = 0xf400_0000;
            Self {
                registers: registers.map(Cell::new),
                writes: [Cell::new(0), Cell::new(0)],
                write_count: Cell::new(0),
                ignore_command_write: false,
            }
        }
    }

    impl ConfigSpace for MockConfig {
        fn read(&self, device: u8, function: u8, register: u16) -> u32 {
            assert_eq!((device, function), (PCI_DISPLAY_DEVICE, 0));
            self.registers[(register / 4) as usize].get()
        }

        fn write(&self, device: u8, function: u8, register: u16, value: u32) {
            assert_eq!((device, function), (PCI_DISPLAY_DEVICE, 0));
            assert_eq!(register, pci::COMMAND_REGISTER);
            let index = (register / 4) as usize;
            if !self.ignore_command_write {
                let status = self.registers[index].get() & 0xffff_0000;
                self.registers[index].set(status | (value & 0xffff));
            }
            let count = self.write_count.get();
            self.writes[count].set(value);
            self.write_count.set(count + 1);
        }
    }

    #[test]
    fn pci_fixture_display_enables_mse_without_bus_master_or_status_w1c() {
        let source = MockConfig::display(0x00a0_0000);

        assert_eq!(enable_fixture_pci_display(&source, true), Ok(true));
        assert_eq!(source.read(3, 0, pci::COMMAND_REGISTER), 0x00a0_0002);
        assert_eq!(source.write_count.get(), 1);
        assert_eq!(source.writes[0].get(), 0x0000_0002);
    }

    #[test]
    fn pci_foreign_function_is_untouched() {
        let source = MockConfig::display(0);
        source.registers[(PCI_ID / 4) as usize].set(0x1234_5678);

        assert_eq!(enable_fixture_pci_display(&source, true), Ok(false));
        assert_eq!(source.write_count.get(), 0);
    }

    #[test]
    fn pci_invalid_handoff_bars_and_command_are_rejected_before_write() {
        let single_screen = MockConfig::display(0);
        single_screen.registers[((pci::BAR0_LOW + 8) / 4) as usize].set(0);
        assert_eq!(enable_fixture_pci_display(&single_screen, false), Ok(true));
        assert_eq!(
            single_screen.read(3, 0, pci::COMMAND_REGISTER),
            pci::COMMAND_MEMORY_SPACE
        );
        assert_eq!(single_screen.write_count.get(), 1);

        let unexpected_second_framebuffer = MockConfig::display(0);
        assert_eq!(
            enable_fixture_pci_display(&unexpected_second_framebuffer, false),
            Err(Status::DEVICE_ERROR)
        );
        assert_eq!(unexpected_second_framebuffer.write_count.get(), 0);

        let missing_second_framebuffer = MockConfig::display(0);
        missing_second_framebuffer.registers[((pci::BAR0_LOW + 8) / 4) as usize].set(0);
        assert_eq!(
            enable_fixture_pci_display(&missing_second_framebuffer, true),
            Err(Status::DEVICE_ERROR)
        );

        let bad_bar = MockConfig::display(0);
        bad_bar.registers[(pci::BAR0_LOW / 4) as usize].set(0xfc00_0004);
        assert_eq!(
            enable_fixture_pci_display(&bad_bar, true),
            Err(Status::DEVICE_ERROR)
        );

        for command in [pci::COMMAND_MEMORY_SPACE, pci::COMMAND_BUS_MASTER] {
            let config = MockConfig::display(command);
            assert_eq!(
                enable_fixture_pci_display(&config, true),
                Err(Status::DEVICE_ERROR)
            );
            assert_eq!(config.write_count.get(), 0);
        }
    }

    #[test]
    fn pci_mse_readback_failure_is_reported() {
        let mut config = MockConfig::display(0);
        config.ignore_command_write = true;

        assert_eq!(
            enable_fixture_pci_display(&config, true),
            Err(Status::DEVICE_ERROR)
        );
        assert_eq!(config.write_count.get(), 1);
    }
}

/// Enables only the exact test-fixture display function. A nonmatching function is left alone so
/// the fixed-address GOP path remains available on ordinary firmware and boards.
#[cfg(feature = "s8-20-nvme-fixture")]
fn enable_fixture_pci_display(
    config: &impl ConfigSpace,
    second_framebuffer: bool,
) -> Result<bool, Status> {
    let identity = config.read(PCI_DISPLAY_DEVICE, 0, PCI_ID);
    if identity != PCI_VENDOR_DEVICE
        || config.read(PCI_DISPLAY_DEVICE, 0, pci::CLASS_REGISTER) >> 8 != PCI_DISPLAY_CLASS
    {
        return Ok(false);
    }
    // The fixture contract uses 32-bit, non-prefetchable BARs. Checking the complete low dword
    // also rejects I/O, 64-bit, and prefetchable BAR encodings before Command is touched. BAR2 is
    // absent on the single-screen board and has an exact fixed address on the dual-screen board.
    for (register, expected) in [
        (pci::BAR0_LOW, 0xfc00_0000),
        (pci::BAR0_LOW + 4, 0xf800_0000),
    ] {
        if config.read(PCI_DISPLAY_DEVICE, 0, register) != expected {
            return Err(Status::DEVICE_ERROR);
        }
    }
    let bar2 = config.read(PCI_DISPLAY_DEVICE, 0, pci::BAR0_LOW + 8);
    if (second_framebuffer && bar2 != 0xf400_0000) || (!second_framebuffer && bar2 != 0) {
        return Err(Status::DEVICE_ERROR);
    }

    let command = config.read(PCI_DISPLAY_DEVICE, 0, pci::COMMAND_REGISTER);
    let command_bits = command & 0xffff;
    if command_bits & pci::COMMAND_MEMORY_SPACE != 0 || command_bits & pci::COMMAND_BUS_MASTER != 0
    {
        return Err(Status::DEVICE_ERROR);
    }
    // The upper half is PCI Status and contains W1C bits. Write zeros there, preserving only
    // the low command bits while setting MSE; this cannot acknowledge a pending status bit.
    config.write(
        PCI_DISPLAY_DEVICE,
        0,
        pci::COMMAND_REGISTER,
        command_bits | pci::COMMAND_MEMORY_SPACE,
    );
    if config.read(PCI_DISPLAY_DEVICE, 0, pci::COMMAND_REGISTER) & pci::COMMAND_MEMORY_SPACE == 0 {
        return Err(Status::DEVICE_ERROR);
    }
    Ok(true)
}
