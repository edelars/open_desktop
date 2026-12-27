//! PCI type-0 endpoint for the isolated S10B graphics lab profile.

use std::sync::{Arc, Mutex};

use crate::bus::{AccessWidth, BusDevice, DeviceAccess, DeviceError, InputRamSnapshot, IoSpace};
use crate::graphics_lab::{GraphicsDevice, GraphicsHandle, LAB_BASE, LAB_SIZE};
use crate::pci_ecam::{PciFunction, Type0Config};

pub const SLOT: u8 = 11;
pub const APERTURE_SIZE: u64 = 2 * LAB_SIZE;
pub const DEFAULT_BAR: u64 = LAB_BASE + LAB_SIZE;

const VENDOR_ID: u16 = 0x4F44;
const DEVICE_ID: u16 = 0x0002;
const CLASS_CODE: u32 = 0x030200;
const REVISION: u8 = 1;
const BAR_SIZE: u32 = LAB_SIZE as u32;
const COMMAND_MEMORY_ENABLE: u16 = 1 << 1;
const COMMAND_BUS_MASTER: u16 = 1 << 2;
const VALID_BAR0: [u32; 2] = [LAB_BASE as u32, DEFAULT_BAR as u32];

struct State {
    config: Type0Config,
    graphics: GraphicsDevice,
}

type SharedState = Arc<Mutex<State>>;

/// Creates one isolated PCI graphics endpoint and its 8 MiB MMIO aperture device.
pub fn new(initial_bar: u32) -> (impl PciFunction, impl BusDevice, GraphicsHandle) {
    let (graphics, handle) = GraphicsDevice::new_programmable();
    let mut config = Type0Config::new(VENDOR_ID, DEVICE_ID, REVISION, CLASS_CODE, Some(BAR_SIZE))
        .expect("S10B BAR size and class code are valid");
    config.configure_32_bit_memory_bar0(initial_bar);
    let shared = Arc::new(Mutex::new(State { config, graphics }));
    (
        PciEndpoint(Arc::clone(&shared)),
        PciAperture(shared),
        handle,
    )
}

struct PciEndpoint(SharedState);

impl PciFunction for PciEndpoint {
    fn config_read(&mut self, register: u16, width: AccessWidth) -> u32 {
        let mut state = self.0.lock().expect("graphics PCI mutex poisoned");
        state.config.config_read(register, width)
    }

    fn config_write(&mut self, register: u16, width: AccessWidth, value: u32) {
        let mut state = self.0.lock().expect("graphics PCI mutex poisoned");
        state.config.config_write(register, width, value);
    }
}

struct PciAperture(SharedState);

impl PciAperture {
    fn decoded_offset(state: &State, access: DeviceAccess) -> Option<u64> {
        if state.config.command() & COMMAND_MEMORY_ENABLE == 0 {
            return None;
        }
        let bar = state.config.bar0();
        if !VALID_BAR0.contains(&bar) {
            return None;
        }
        let address = LAB_BASE.checked_add(access.offset)?;
        address
            .checked_sub(u64::from(bar))
            .filter(|offset| *offset < LAB_SIZE)
    }
}

impl BusDevice for PciAperture {
    fn read(&mut self, access: DeviceAccess) -> Result<u64, DeviceError> {
        validate_access(access)?;
        // Lock order is bus device table -> endpoint state -> GraphicsDevice inner state.
        // Neither the endpoint nor GraphicsDevice calls back into the bus or PCI config.
        let mut state = self.0.lock().expect("graphics PCI mutex poisoned");
        let offset = Self::decoded_offset(&state, access).ok_or(DeviceError::UnknownOffset)?;
        state.graphics.read(DeviceAccess { offset, ..access })
    }

    fn write(&mut self, access: DeviceAccess, value: u64) -> Result<(), DeviceError> {
        validate_access(access)?;
        let mut state = self.0.lock().expect("graphics PCI mutex poisoned");
        let offset = Self::decoded_offset(&state, access).ok_or(DeviceError::UnknownOffset)?;
        state
            .graphics
            .write(DeviceAccess { offset, ..access }, value)
    }

    fn write_with_input_snapshot(
        &mut self,
        access: DeviceAccess,
        value: u64,
        snapshot: &InputRamSnapshot<'_>,
    ) -> Result<(), DeviceError> {
        validate_access(access)?;
        let mut state = self.0.lock().expect("graphics PCI mutex poisoned");
        let offset = Self::decoded_offset(&state, access).ok_or(DeviceError::UnknownOffset)?;
        let translated = DeviceAccess { offset, ..access };
        if state.config.command() & COMMAND_BUS_MASTER == 0 {
            return state.graphics.write(translated, value);
        }
        state
            .graphics
            .write_with_input_snapshot(translated, value, snapshot)
    }
}

fn validate_access(access: DeviceAccess) -> Result<(), DeviceError> {
    if access.space != IoSpace::Mmio {
        return Err(DeviceError::UnsupportedSpace);
    }
    if access.width != AccessWidth::Dword {
        return Err(DeviceError::UnsupportedWidth);
    }
    if access.offset & 3 != 0 {
        return Err(DeviceError::Misaligned);
    }
    if access.offset >= APERTURE_SIZE {
        return Err(DeviceError::UnknownOffset);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::{BusAccessError, MachineBus, MmioBinding};
    use crate::graphics_lab::{GraphicsCompletion, GraphicsOperation, GraphicsStatus};
    use crate::pci_ecam::{PCI_ECAM_BASE, PCI_ECAM_BYTES, PciEcam, PciEcamError};
    use crate::physical_memory::{
        GuestPhysicalAddress, GuestPhysicalRange, MachineMemoryMap, MemoryRegionKind,
        MemoryRegionSpec, RamLimits,
    };

    const RAM_SIZE: u64 = 0x10_0000;
    const COMMAND: u16 = COMMAND_MEMORY_ENABLE | COMMAND_BUS_MASTER;

    fn config_address(register: u64) -> u64 {
        PCI_ECAM_BASE + (u64::from(SLOT) << 15) + register
    }

    fn aperture_address(bar: u64, offset: u64) -> u64 {
        bar + offset
    }

    fn bus() -> (MachineBus, GraphicsHandle) {
        let (function, aperture, handle) = new(DEFAULT_BAR as u32);
        let mut ecam = PciEcam::new();
        ecam.add_function(0, SLOT, 0, Box::new(function)).unwrap();
        let map = MachineMemoryMap::new(
            36,
            vec![
                MemoryRegionSpec::new(
                    GuestPhysicalRange::new(GuestPhysicalAddress::new(0), RAM_SIZE).unwrap(),
                    MemoryRegionKind::Ram,
                ),
                MemoryRegionSpec::new(
                    GuestPhysicalRange::new(
                        GuestPhysicalAddress::new(PCI_ECAM_BASE),
                        PCI_ECAM_BYTES,
                    )
                    .unwrap(),
                    MemoryRegionKind::Mmio,
                ),
                MemoryRegionSpec::new(
                    GuestPhysicalRange::new(GuestPhysicalAddress::new(LAB_BASE), APERTURE_SIZE)
                        .unwrap(),
                    MemoryRegionKind::Mmio,
                ),
            ],
        )
        .unwrap();
        let bus = MachineBus::new(
            map,
            RamLimits::new(RAM_SIZE),
            vec![Box::new(ecam), Box::new(aperture)],
            vec![
                MmioBinding {
                    region_start: GuestPhysicalAddress::new(PCI_ECAM_BASE),
                    device_index: 0,
                },
                MmioBinding {
                    region_start: GuestPhysicalAddress::new(LAB_BASE),
                    device_index: 1,
                },
            ],
            vec![],
        )
        .unwrap();
        (bus, handle)
    }

    fn read(bus: &mut MachineBus, address: u64, width: AccessWidth) -> Result<u64, BusAccessError> {
        bus.read_physical(GuestPhysicalAddress::new(address), width)
    }

    fn write(
        bus: &mut MachineBus,
        address: u64,
        width: AccessWidth,
        value: u64,
    ) -> Result<(), BusAccessError> {
        bus.write_physical(GuestPhysicalAddress::new(address), width, value, |_| {})
    }

    fn cfg_read(bus: &mut MachineBus, register: u64, width: AccessWidth) -> u32 {
        read(bus, config_address(register), width).unwrap() as u32
    }

    fn cfg_write(bus: &mut MachineBus, register: u64, width: AccessWidth, value: u32) {
        write(bus, config_address(register), width, u64::from(value)).unwrap();
    }

    fn bar_read(bus: &mut MachineBus, bar: u64, offset: u64) -> u32 {
        read(bus, aperture_address(bar, offset), AccessWidth::Dword).unwrap() as u32
    }

    fn bar_write(bus: &mut MachineBus, bar: u64, offset: u64, value: u32) {
        write(
            bus,
            aperture_address(bar, offset),
            AccessWidth::Dword,
            u64::from(value),
        )
        .unwrap();
    }

    fn enable(bus: &mut MachineBus, command: u16) {
        cfg_write(bus, 0x04, AccessWidth::Word, u32::from(command));
    }

    fn open(bus: &mut MachineBus, handle: &GraphicsHandle) {
        handle.set_backend_ready(true);
        bar_write(bus, DEFAULT_BAR, 0x10, 0x0001_0000);
        bar_write(bus, DEFAULT_BAR, 0x14, 1);
        bar_write(bus, DEFAULT_BAR, 0x18, 1);
        assert_eq!(bar_read(bus, DEFAULT_BAR, 0x1c), GraphicsStatus::Ok as u32);
    }

    fn target(
        bus: &mut MachineBus,
        handle: &GraphicsHandle,
    ) -> crate::graphics_lab::GraphicsWorkKey {
        open(bus, handle);
        for (offset, value) in [
            (0x40, 1),
            (0x44, 1),
            (0x48, 1),
            (0x4c, 64),
            (0x50, 64),
            (0x14, 1),
            (0x18, 2),
        ] {
            bar_write(bus, DEFAULT_BAR, offset, value);
        }
        let work = handle.take_work().expect("TARGET submission is pending");
        assert!(matches!(work.operation, GraphicsOperation::Target { .. }));
        assert!(handle.complete(work.key, GraphicsCompletion::ok()));
        bar_write(bus, DEFAULT_BAR, 0x34, 1);
        bar_write(bus, DEFAULT_BAR, 0x14, 1);
        bar_write(bus, DEFAULT_BAR, 0x18, 3);
        assert_eq!(bar_read(bus, DEFAULT_BAR, 0x1c), GraphicsStatus::Ok as u32);
        work.key
    }

    fn write_ram(bus: &mut MachineBus, address: u64, bytes: &[u8]) {
        for (index, byte) in bytes.iter().enumerate() {
            write(
                bus,
                address + index as u64,
                AccessWidth::Byte,
                u64::from(*byte),
            )
            .unwrap();
        }
    }

    #[test]
    fn type0_identity_bar_probe_partial_writes_and_slot_collision() {
        let (mut bus, _) = bus();
        assert_eq!(cfg_read(&mut bus, 0x00, AccessWidth::Dword), 0x0002_4F44);
        assert_eq!(cfg_read(&mut bus, 0x08, AccessWidth::Dword), 0x0302_0001);
        assert_eq!(cfg_read(&mut bus, 0x0e, AccessWidth::Byte), 0);
        assert_eq!(
            cfg_read(&mut bus, 0x10, AccessWidth::Dword),
            DEFAULT_BAR as u32
        );

        cfg_write(&mut bus, 0x04, AccessWidth::Byte, 2);
        cfg_write(&mut bus, 0x05, AccessWidth::Byte, 0);
        assert_eq!(cfg_read(&mut bus, 0x04, AccessWidth::Word), 2);
        assert_eq!(bar_read(&mut bus, DEFAULT_BAR, 0), 0x5847_444f);
        assert_eq!(
            read(
                &mut bus,
                aperture_address(DEFAULT_BAR, 1),
                AccessWidth::Dword
            ),
            Err(BusAccessError::Device {
                device_index: 1,
                source: DeviceError::Misaligned,
            })
        );
        assert_eq!(
            read(
                &mut bus,
                aperture_address(DEFAULT_BAR, 0),
                AccessWidth::Word
            ),
            Err(BusAccessError::Device {
                device_index: 1,
                source: DeviceError::UnsupportedWidth,
            })
        );
        assert_eq!(
            read(&mut bus, aperture_address(LAB_BASE, 0), AccessWidth::Dword),
            Err(BusAccessError::Device {
                device_index: 1,
                source: DeviceError::UnknownOffset,
            })
        );

        cfg_write(&mut bus, 0x10, AccessWidth::Dword, u32::MAX);
        assert_eq!(cfg_read(&mut bus, 0x10, AccessWidth::Dword), 0xFFC0_0000);
        for bar in [LAB_BASE, DEFAULT_BAR] {
            assert_eq!(
                read(&mut bus, aperture_address(bar, 0), AccessWidth::Dword),
                Err(BusAccessError::Device {
                    device_index: 1,
                    source: DeviceError::UnknownOffset,
                })
            );
        }
        cfg_write(&mut bus, 0x12, AccessWidth::Word, 0xFC40);
        assert_eq!(
            cfg_read(&mut bus, 0x10, AccessWidth::Dword),
            LAB_BASE as u32
        );
        assert_eq!(cfg_read(&mut bus, 0x11, AccessWidth::Byte), 0);

        let mut ecam = PciEcam::new();
        let (function, _, _) = new(DEFAULT_BAR as u32);
        ecam.add_function(0, SLOT, 0, Box::new(function)).unwrap();
        let (other, _, _) = new(DEFAULT_BAR as u32);
        assert_eq!(
            ecam.add_function(0, SLOT, 0, Box::new(other)),
            Err(PciEcamError::SlotOccupied)
        );
    }

    #[test]
    fn disabled_invalid_and_old_bar_addresses_are_closed_and_move_keeps_live_state() {
        let (mut bus, handle) = bus();
        assert_eq!(
            read(
                &mut bus,
                aperture_address(DEFAULT_BAR, 0),
                AccessWidth::Dword
            ),
            Err(BusAccessError::Device {
                device_index: 1,
                source: DeviceError::UnknownOffset,
            })
        );
        assert_eq!(
            write(
                &mut bus,
                aperture_address(DEFAULT_BAR, 0),
                AccessWidth::Dword,
                0
            ),
            Err(BusAccessError::Device {
                device_index: 1,
                source: DeviceError::UnknownOffset,
            })
        );
        enable(&mut bus, COMMAND_MEMORY_ENABLE);
        assert_eq!(bar_read(&mut bus, DEFAULT_BAR, 0), 0x5847_444f);
        let _pending = target(&mut bus, &handle);
        assert_eq!(bar_read(&mut bus, DEFAULT_BAR, 0x08), 1);

        for invalid_bar in [0, PCI_ECAM_BASE as u32, 0xD000_0000] {
            cfg_write(&mut bus, 0x10, AccessWidth::Dword, invalid_bar);
            assert_eq!(
                read(&mut bus, aperture_address(LAB_BASE, 0), AccessWidth::Dword),
                Err(BusAccessError::Device {
                    device_index: 1,
                    source: DeviceError::UnknownOffset,
                })
            );
        }
        cfg_write(&mut bus, 0x10, AccessWidth::Dword, LAB_BASE as u32);
        assert_eq!(
            read(
                &mut bus,
                aperture_address(DEFAULT_BAR, 0),
                AccessWidth::Dword
            ),
            Err(BusAccessError::Device {
                device_index: 1,
                source: DeviceError::UnknownOffset,
            })
        );
        assert_eq!(bar_read(&mut bus, LAB_BASE, 0x08), 1);
        for (offset, value) in [
            (0x40, 2),
            (0x44, 5),
            (0x48, 1),
            (0x4c, 0xFF00_FFFF),
            (0x50, 0),
            (0x54, 0),
            (0x58, 0),
            (0x5c, 0),
            (0x60, 0),
            (0x14, 1),
            (0x18, 2),
        ] {
            bar_write(&mut bus, LAB_BASE, offset, value);
        }
        let clear = handle
            .take_work()
            .expect("live TARGET accepts CLEAR after BAR move");
        assert!(matches!(
            clear.operation,
            GraphicsOperation::Clear { object: 1, .. }
        ));
    }

    #[test]
    fn bus_master_gates_ram_snapshot_and_reset_rejects_late_completion() {
        let (mut bus, handle) = bus();
        enable(&mut bus, COMMAND_MEMORY_ENABLE);
        target(&mut bus, &handle);
        write_ram(&mut bus, 0x1000, &[0x5A; 36]);
        for (offset, value) in [
            (0x40, 2),
            (0x44, 2),
            (0x48, 2),
            (0x4c, 0),
            (0x50, 0),
            (0x54, 0),
            (0x58, 0x1000),
            (0x60, 36),
            (0x14, 1),
        ] {
            bar_write(&mut bus, DEFAULT_BAR, offset, value);
        }
        bar_write(&mut bus, DEFAULT_BAR, 0x18, 2);
        assert_eq!(
            bar_read(&mut bus, DEFAULT_BAR, 0x1c),
            GraphicsStatus::Unsupported as u32
        );
        assert_eq!(bar_read(&mut bus, DEFAULT_BAR, 0x20), 0);

        enable(&mut bus, COMMAND);
        handle
            .inner
            .lock()
            .expect("graphics test mutex poisoned")
            .fail_next_input_allocation = true;
        bar_write(&mut bus, DEFAULT_BAR, 0x18, 2);
        assert_eq!(
            bar_read(&mut bus, DEFAULT_BAR, 0x1c),
            GraphicsStatus::NoMemory as u32
        );
        assert_eq!(bar_read(&mut bus, DEFAULT_BAR, 0x20), 0);
        bar_write(&mut bus, DEFAULT_BAR, 0x18, 2);
        assert_eq!(
            bar_read(&mut bus, DEFAULT_BAR, 0x1c),
            GraphicsStatus::Ok as u32
        );
        let input_work = handle.take_work().expect("input submission is pending");
        match &input_work.operation {
            GraphicsOperation::Vertices { input, .. } => {
                assert_eq!(input.as_bytes(), &[0x5A; 36]);
            }
            other => panic!("expected copied vertices, got {other:?}"),
        }

        enable(&mut bus, 0);
        assert_eq!(
            read(
                &mut bus,
                aperture_address(DEFAULT_BAR, 0),
                AccessWidth::Dword
            ),
            Err(BusAccessError::Device {
                device_index: 1,
                source: DeviceError::UnknownOffset,
            })
        );
        assert_eq!(
            write(
                &mut bus,
                aperture_address(DEFAULT_BAR, 0),
                AccessWidth::Dword,
                0
            ),
            Err(BusAccessError::Device {
                device_index: 1,
                source: DeviceError::UnknownOffset,
            })
        );
        write_ram(&mut bus, 0x1000, &[0xA5; 36]);
        match &input_work.operation {
            GraphicsOperation::Vertices { input, .. } => {
                assert_eq!(input.as_bytes(), &[0x5A; 36]);
            }
            other => panic!("expected copied vertices, got {other:?}"),
        }
        enable(&mut bus, COMMAND);
        let command_before_reset = cfg_read(&mut bus, 0x04, AccessWidth::Word);
        assert_eq!(command_before_reset, u32::from(COMMAND));
        bar_write(&mut bus, DEFAULT_BAR, 0x14, 1);
        bar_write(&mut bus, DEFAULT_BAR, 0x18, 4);
        assert_eq!(
            bar_read(&mut bus, DEFAULT_BAR, 0x1c),
            GraphicsStatus::Busy as u32
        );
        assert!(handle.complete(input_work.key, GraphicsCompletion::ok()));
        bar_write(&mut bus, DEFAULT_BAR, 0x34, 2);
        bar_write(&mut bus, DEFAULT_BAR, 0x14, 1);
        bar_write(&mut bus, DEFAULT_BAR, 0x18, 3);
        assert_eq!(
            bar_read(&mut bus, DEFAULT_BAR, 0x1c),
            GraphicsStatus::Ok as u32
        );
        bar_write(&mut bus, DEFAULT_BAR, 0x14, 1);
        bar_write(&mut bus, DEFAULT_BAR, 0x18, 4);
        assert_eq!(
            bar_read(&mut bus, DEFAULT_BAR, 0x1c),
            GraphicsStatus::Ok as u32
        );
        let reset = handle.take_work().expect("RESET is pending");
        assert!(matches!(reset.operation, GraphicsOperation::Reset));
        assert!(!handle.complete(input_work.key, GraphicsCompletion::ok()));
        assert_eq!(bar_read(&mut bus, DEFAULT_BAR, 0x0c), 2);
        assert!(handle.complete(reset.key, GraphicsCompletion::ok()));
        assert_eq!(bar_read(&mut bus, DEFAULT_BAR, 0x08), 0);
        assert_eq!(
            cfg_read(&mut bus, 0x04, AccessWidth::Word),
            command_before_reset
        );
    }

    #[test]
    fn independent_endpoints_have_independent_graphics_state() {
        let (mut first_bus, first) = bus();
        let (mut second_bus, second) = bus();
        enable(&mut first_bus, COMMAND_MEMORY_ENABLE);
        open(&mut first_bus, &first);
        assert_eq!(bar_read(&mut first_bus, DEFAULT_BAR, 0x08), 1);
        assert_eq!(
            read(
                &mut second_bus,
                aperture_address(DEFAULT_BAR, 0x08),
                AccessWidth::Dword
            ),
            Err(BusAccessError::Device {
                device_index: 1,
                source: DeviceError::UnknownOffset,
            })
        );
        enable(&mut second_bus, COMMAND_MEMORY_ENABLE);
        assert_eq!(bar_read(&mut second_bus, DEFAULT_BAR, 0x08), 0);
        assert_ne!(first.instance_id(), second.instance_id());
    }
}
