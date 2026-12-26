//! S10B lab bridge from a completed graphics PRESENT to the ordinary display.
//!
//! The IMAGE window is read and copied by the existing x86 interpreter using
//! two bounded MOV instructions and a small identity-addressed bus adapter.
//! This exercises the machine bus and framebuffer path; it is not a product
//! display or WDDM path.

pub(super) mod client;
#[cfg(all(target_os = "macos", any(test, od_graphics_lab_ddi)))]
pub(super) mod d3d11_guest;

use od_isa::{
    AccessContext, AccessOrigin, GuestMemory, InstructionMode, LongModeState, MemoryError,
    PrivilegeLevel,
};
#[cfg(test)]
use od_machine::graphics_lab::VERSION;
use od_machine::graphics_lab::{
    GraphicsDevice, GraphicsHandle, GraphicsOperation, GraphicsSlotState, GraphicsStatus,
    GraphicsWork, LAB_BASE, LAB_SIZE,
};
use od_machine::{
    AccessWidth, BusBuildError, DisplayDevice, DisplayHandle, DisplayMode, DisplayReadError,
    FrameInfo, GuestPhysicalAddress, GuestPhysicalRange, MachineBus, MachineMemoryMap,
    MemoryRegionKind, MemoryRegionSpec, MmioBinding, PciEcam, RamLimits,
};
use std::time::{Duration, Instant};

const IMAGE_BASE: u64 = 0x0020_0000;
const DISPLAY_BASE: u64 = od_machine::DISPLAY_REGISTERS_BASE;
const DISPLAY_STATUS: u64 = 0x070;
const DISPLAY_FRAME_GENERATION: u64 = 0x080;
const DISPLAY_MODE_WIDTH: u64 = 0x040;
const DISPLAY_MODE_HEIGHT: u64 = 0x044;
const DISPLAY_MODE_FORMAT: u64 = 0x048;
const DISPLAY_MODE_COMMIT: u64 = 0x04C;
const X86_RIP: u64 = 0x9000;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DisplayPublishError {
    WrongDevice {
        expected: u64,
        actual: u64,
    },
    StaleEpoch {
        expected: u32,
        actual: u32,
    },
    SlotNotDone {
        actual: u32,
    },
    FenceMismatch {
        expected: u32,
        actual: u32,
    },
    FailedPresent {
        status: u32,
    },
    NotPresent,
    PresentModeMismatch {
        width: u32,
        height: u32,
    },
    LastMismatch {
        expected: u32,
        actual: u32,
    },
    WrongMode {
        expected: DisplayMode,
        actual: DisplayMode,
    },
    ModeChanged {
        expected_revision: u64,
        actual_revision: u64,
    },
    FramebufferAlreadyChanged {
        expected_generation: u64,
        actual_generation: u64,
    },
    X86Step(String),
    FrameError(u32),
    DisplayCommitError(u32),
    Readback(DisplayReadError),
}

/// A self-contained display and graphics queue map for host-directed S10B tests.
/// RAM must include the four-byte x86 fragment at physical address `0x9000`.
pub struct DisplayGraphicsLab {
    pub bus: MachineBus,
    pub display: DisplayHandle,
    pub graphics: GraphicsHandle,
    clock_start: Instant,
    clock_offset: Duration,
    #[cfg(test)]
    submitted_at: Option<(od_machine::graphics_lab::GraphicsWorkKey, Instant)>,
}

impl DisplayGraphicsLab {
    /// Creates one machine bus containing RAM, one regular display, and one
    /// isolated graphics queue. `ram_bytes` must leave room for the lab tables.
    pub fn new(ram_bytes: u64) -> Result<Self, BusBuildError> {
        Self::build(ram_bytes, false)
    }

    /// Creates the same isolated map with the programmable S10B operation set.
    pub fn new_programmable(ram_bytes: u64) -> Result<Self, BusBuildError> {
        Self::build(ram_bytes, true)
    }

    fn build(ram_bytes: u64, programmable: bool) -> Result<Self, BusBuildError> {
        let (graphics_device, graphics) = if programmable {
            GraphicsDevice::new_programmable()
        } else {
            GraphicsDevice::new()
        };
        Self::assemble(ram_bytes, Box::new(graphics_device), graphics, None)
    }

    /// Creates the programmable guest DDI profile behind its isolated PCI function.
    /// The absent-function case is used only by the guest preflight integration test.
    #[cfg(all(target_os = "macos", any(test, od_graphics_lab_ddi)))]
    pub(super) fn new_programmable_pci(
        ram_bytes: u64,
        initial_bar: u32,
        pci_present: bool,
    ) -> Result<Self, BusBuildError> {
        let (function, aperture, graphics) = od_machine::graphics_lab::pci::new(initial_bar);
        let mut ecam = PciEcam::new();
        if pci_present {
            ecam.add_function(
                0,
                od_machine::graphics_lab::pci::SLOT,
                0,
                Box::new(function),
            )
            .expect("isolated graphics PCI slot is available");
        }
        Self::assemble(ram_bytes, Box::new(aperture), graphics, Some(ecam))
    }

    fn assemble(
        ram_bytes: u64,
        graphics_device: Box<dyn od_machine::BusDevice>,
        graphics: GraphicsHandle,
        ecam: Option<PciEcam>,
    ) -> Result<Self, BusBuildError> {
        let (display_device, display) = DisplayDevice::new_with_handle();
        let framebuffer = GuestPhysicalRange::new(
            GuestPhysicalAddress::new(od_machine::DISPLAY_FRAMEBUFFER_BASE),
            od_machine::DISPLAY_FRAMEBUFFER_BYTES,
        )
        .expect("display framebuffer range is valid");
        let mut regions = vec![
            MemoryRegionSpec::new(
                GuestPhysicalRange::new(GuestPhysicalAddress::new(0), ram_bytes)
                    .expect("lab RAM range is valid"),
                MemoryRegionKind::Ram,
            ),
            MemoryRegionSpec::new(framebuffer, MemoryRegionKind::Framebuffer),
            MemoryRegionSpec::new(
                GuestPhysicalRange::new(GuestPhysicalAddress::new(DISPLAY_BASE), 0x1000)
                    .expect("display register range is valid"),
                MemoryRegionKind::Mmio,
            ),
            MemoryRegionSpec::new(
                GuestPhysicalRange::new(
                    GuestPhysicalAddress::new(LAB_BASE),
                    ecam.as_ref().map_or(LAB_SIZE, |_| 2 * LAB_SIZE),
                )
                .expect("graphics queue range is valid"),
                MemoryRegionKind::Mmio,
            ),
        ];
        let mut devices = vec![
            Box::new(display_device) as Box<dyn od_machine::BusDevice>,
            graphics_device,
        ];
        let mut bindings = vec![
            MmioBinding {
                region_start: GuestPhysicalAddress::new(DISPLAY_BASE),
                device_index: 0,
            },
            MmioBinding {
                region_start: GuestPhysicalAddress::new(LAB_BASE),
                device_index: 1,
            },
        ];
        if let Some(ecam) = ecam {
            regions.push(MemoryRegionSpec::new(
                GuestPhysicalRange::new(
                    GuestPhysicalAddress::new(od_machine::PCI_ECAM_BASE),
                    od_machine::PCI_ECAM_BYTES,
                )
                .expect("PCI ECAM range is valid"),
                MemoryRegionKind::Mmio,
            ));
            bindings.push(MmioBinding {
                region_start: GuestPhysicalAddress::new(od_machine::PCI_ECAM_BASE),
                device_index: 2,
            });
            devices.push(Box::new(ecam));
        }
        let map = MachineMemoryMap::new(36, regions).expect("S10B lab map is valid");
        let bus = MachineBus::new(map, RamLimits::new(ram_bytes), devices, bindings, vec![])?;
        Ok(Self {
            bus,
            display,
            graphics,
            clock_start: Instant::now(),
            clock_offset: Duration::ZERO,
            #[cfg(test)]
            submitted_at: None,
        })
    }

    /// Sets a display mode through the regular device registers and returns its
    /// revision. The caller passes both values back to `publish_present`.
    pub fn set_mode(&mut self, mode: DisplayMode) -> Result<u64, DisplayPublishError> {
        write_reg(&mut self.bus, DISPLAY_BASE + DISPLAY_MODE_WIDTH, mode.width);
        write_reg(
            &mut self.bus,
            DISPLAY_BASE + DISPLAY_MODE_HEIGHT,
            mode.height,
        );
        write_reg(
            &mut self.bus,
            DISPLAY_BASE + DISPLAY_MODE_FORMAT,
            mode.format,
        );
        write_reg(&mut self.bus, DISPLAY_BASE + DISPLAY_MODE_COMMIT, 1);
        let commit_error = (read_reg(&mut self.bus, DISPLAY_BASE + DISPLAY_STATUS) >> 8) & 0xff;
        if commit_error != 0 {
            return Err(DisplayPublishError::DisplayCommitError(commit_error));
        }
        let actual = self.display.current_mode();
        if actual != mode {
            return Err(DisplayPublishError::WrongMode {
                expected: mode,
                actual,
            });
        }
        Ok(self.display.mode_change_count())
    }

    /// Copies a successful PRESENT image to the active display mode and rings
    /// its regular frame doorbell. The caller must provide the mode revision
    /// captured before PRESENT was accepted.
    pub fn publish_present(
        &mut self,
        work: &GraphicsWork,
        expected_mode: DisplayMode,
        expected_mode_revision: u64,
    ) -> Result<FrameInfo, DisplayPublishError> {
        let GraphicsOperation::Present { width, height, .. } = &work.operation else {
            return Err(DisplayPublishError::NotPresent);
        };
        if *width != expected_mode.width || *height != expected_mode.height {
            return Err(DisplayPublishError::PresentModeMismatch {
                width: *width,
                height: *height,
            });
        }
        let key = work.key;
        let actual_instance = self.graphics.instance_id();
        if key.instance_id != actual_instance {
            return Err(DisplayPublishError::WrongDevice {
                expected: key.instance_id,
                actual: actual_instance,
            });
        }
        let epoch = read_reg(&mut self.bus, LAB_BASE + 0x0C);
        if epoch != key.epoch {
            return Err(DisplayPublishError::StaleEpoch {
                expected: key.epoch,
                actual: epoch,
            });
        }
        let slot = read_reg(&mut self.bus, LAB_BASE + 0x20);
        if slot != GraphicsSlotState::Done as u32 {
            return Err(DisplayPublishError::SlotNotDone { actual: slot });
        }
        let fence = read_reg(&mut self.bus, LAB_BASE + 0x24);
        if fence != key.fence {
            return Err(DisplayPublishError::FenceMismatch {
                expected: key.fence,
                actual: fence,
            });
        }
        let status = read_reg(&mut self.bus, LAB_BASE + 0x28);
        if status != GraphicsStatus::Ok as u32 {
            return Err(DisplayPublishError::FailedPresent { status });
        }
        let last = read_reg(&mut self.bus, LAB_BASE + 0x30);
        if last != key.fence {
            return Err(DisplayPublishError::LastMismatch {
                expected: key.fence,
                actual: last,
            });
        }

        let actual_mode = self.display.current_mode();
        if actual_mode != expected_mode {
            return Err(DisplayPublishError::WrongMode {
                expected: expected_mode,
                actual: actual_mode,
            });
        }
        let revision = self.display.mode_change_count();
        if revision != expected_mode_revision {
            return Err(DisplayPublishError::ModeChanged {
                expected_revision: expected_mode_revision,
                actual_revision: revision,
            });
        }
        if expected_mode.width == 0
            || expected_mode.height == 0
            || expected_mode.format != od_machine::DISPLAY_FORMAT_BGRX8888
            || expected_mode.stride != expected_mode.width.saturating_mul(4)
        {
            return Err(DisplayPublishError::WrongMode {
                expected: expected_mode,
                actual: actual_mode,
            });
        }
        let initial_generation = self.display.frame_generation();
        let pixel_count = usize::try_from(expected_mode.width)
            .ok()
            .and_then(|w| {
                usize::try_from(expected_mode.height)
                    .ok()
                    .and_then(|h| w.checked_mul(h))
            })
            .ok_or_else(|| DisplayPublishError::X86Step("pixel count overflow".into()))?;

        self.install_x86_copy_fragment()?;
        for index in 0..pixel_count {
            let offset = u64::try_from(index)
                .ok()
                .and_then(|n| n.checked_mul(4))
                .ok_or_else(|| DisplayPublishError::X86Step("pixel offset overflow".into()))?;
            let mut state = LongModeState::default();
            state.rip = X86_RIP;
            state.gpr[3] = LAB_BASE + IMAGE_BASE + offset;
            let context = AccessContext {
                mode: InstructionMode::Long64,
                privilege: PrivilegeLevel::Ring0,
                origin: AccessOrigin::Explicit,
            };
            let mut memory = BusMemory(&mut self.bus);
            let load =
                od_isa::execute::step(&mut state, &mut memory, context).map_err(|error| {
                    DisplayPublishError::X86Step(format!("x86 MOV load failed: {error:?}"))
                })?;
            if load != od_isa::execute::StepOutcome::Advanced {
                return Err(DisplayPublishError::X86Step(format!(
                    "x86 MOV load did not advance: {load:?}"
                )));
            }
            state.gpr[3] = od_machine::DISPLAY_FRAMEBUFFER_BASE + offset;
            state.rip = X86_RIP + 2;
            let store =
                od_isa::execute::step(&mut state, &mut memory, context).map_err(|error| {
                    DisplayPublishError::X86Step(format!("x86 MOV store failed: {error:?}"))
                })?;
            if store != od_isa::execute::StepOutcome::Advanced {
                return Err(DisplayPublishError::X86Step(format!(
                    "x86 MOV store did not advance: {store:?}"
                )));
            }
        }

        let after_epoch = read_reg(&mut self.bus, LAB_BASE + 0x0C);
        if after_epoch != key.epoch {
            return Err(DisplayPublishError::StaleEpoch {
                expected: key.epoch,
                actual: after_epoch,
            });
        }
        let after_mode = self.display.current_mode();
        if after_mode != expected_mode {
            return Err(DisplayPublishError::WrongMode {
                expected: expected_mode,
                actual: after_mode,
            });
        }
        let after_revision = self.display.mode_change_count();
        if after_revision != expected_mode_revision {
            return Err(DisplayPublishError::ModeChanged {
                expected_revision: expected_mode_revision,
                actual_revision: after_revision,
            });
        }
        let after_generation = self.display.frame_generation();
        if after_generation != initial_generation {
            return Err(DisplayPublishError::FramebufferAlreadyChanged {
                expected_generation: initial_generation,
                actual_generation: after_generation,
            });
        }

        write_reg(&mut self.bus, DISPLAY_BASE + DISPLAY_FRAME_GENERATION, 1);
        let frame_error = (read_reg(&mut self.bus, DISPLAY_BASE + DISPLAY_STATUS) >> 16) & 0xff;
        if frame_error != 0 {
            return Err(DisplayPublishError::FrameError(frame_error));
        }
        let mut output = vec![0; expected_mode.frame_bytes() as usize];
        let frame = self
            .display
            .read_frame_into(&self.bus, &mut output)
            .map_err(DisplayPublishError::Readback)?;
        if frame.generation != initial_generation.saturating_add(1)
            || frame.mode != expected_mode
            || frame.mode_change_count != expected_mode_revision
        {
            return Err(DisplayPublishError::FramebufferAlreadyChanged {
                expected_generation: initial_generation.saturating_add(1),
                actual_generation: frame.generation,
            });
        }
        Ok(frame)
    }

    fn install_x86_copy_fragment(&mut self) -> Result<(), DisplayPublishError> {
        // The interpreter fetches `MOV EAX,[RBX]` and `MOV [RBX],EAX` from RAM.
        // Their data operands use the identity-addressed machine bus, including
        // the queue's MMIO IMAGE window and the display framebuffer.
        for (index, byte) in [0x8Bu8, 0x03, 0x89, 0x03].into_iter().enumerate() {
            self.bus
                .write_physical(
                    GuestPhysicalAddress::new(X86_RIP + index as u64),
                    AccessWidth::Byte,
                    u64::from(byte),
                    |_| {},
                )
                .map_err(|error| DisplayPublishError::X86Step(format!("write code: {error:?}")))?;
        }
        Ok(())
    }
}

fn read_reg(bus: &mut MachineBus, address: u64) -> u32 {
    bus.read_physical(GuestPhysicalAddress::new(address), AccessWidth::Dword)
        .expect("lab device dword read is valid") as u32
}

fn write_reg(bus: &mut MachineBus, address: u64, value: u32) {
    bus.write_physical(
        GuestPhysicalAddress::new(address),
        AccessWidth::Dword,
        u64::from(value),
        |_| {},
    )
    .expect("lab device dword write is valid");
}

struct BusMemory<'a>(&'a mut MachineBus);

impl GuestMemory for BusMemory<'_> {
    fn fetch(&mut self, address: u64, _context: AccessContext) -> Result<u8, MemoryError> {
        self.read_width(address, AccessWidth::Byte)
            .map(|value| value as u8)
    }

    fn read(
        &mut self,
        address: u64,
        _context: AccessContext,
        destination: &mut [u8],
    ) -> Result<(), MemoryError> {
        let width = access_width(destination.len())?;
        let value = self.read_width(address, width)?;
        destination.copy_from_slice(&value.to_le_bytes()[..destination.len()]);
        Ok(())
    }

    fn write(
        &mut self,
        address: u64,
        _context: AccessContext,
        source: &[u8],
    ) -> Result<(), MemoryError> {
        let width = access_width(source.len())?;
        let mut bytes = [0; 8];
        bytes[..source.len()].copy_from_slice(source);
        self.0
            .write_physical(
                GuestPhysicalAddress::new(address),
                width,
                u64::from_le_bytes(bytes),
                |_| {},
            )
            .map(|_| ())
            .map_err(|error| MemoryError::Backend(format!("bus write failed: {error:?}")))
    }

    fn mfence(&mut self, _context: AccessContext) -> Result<(), MemoryError> {
        // The lab executes one x86 owner synchronously. Every RAM/MMIO write
        // has completed before step returns, and no asynchronous worker can
        // observe a partially published command. There is no deferred write
        // buffer for MFENCE to drain in this profile.
        Ok(())
    }
}

impl BusMemory<'_> {
    fn read_width(&mut self, address: u64, width: AccessWidth) -> Result<u64, MemoryError> {
        self.0
            .read_physical(GuestPhysicalAddress::new(address), width)
            .map_err(|error| MemoryError::Backend(format!("bus read failed: {error:?}")))
    }
}

fn access_width(length: usize) -> Result<AccessWidth, MemoryError> {
    match length {
        1 => Ok(AccessWidth::Byte),
        2 => Ok(AccessWidth::Word),
        4 => Ok(AccessWidth::Dword),
        8 => Ok(AccessWidth::Qword),
        _ => Err(MemoryError::Backend(format!(
            "unsupported bus operand size {length}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use od_machine::graphics_lab::{GraphicsCompletion, GraphicsImage};

    const MODE: DisplayMode = DisplayMode {
        width: 3,
        height: 2,
        stride: 12,
        format: od_machine::DISPLAY_FORMAT_BGRX8888,
    };

    fn write_queue(lab: &mut DisplayGraphicsLab, offset: u64, value: u32) {
        write_reg(&mut lab.bus, LAB_BASE + offset, value);
    }

    fn open(lab: &mut DisplayGraphicsLab) {
        lab.graphics.set_backend_ready(true);
        let epoch = read_reg(&mut lab.bus, LAB_BASE + 0x0c);
        write_queue(lab, 0x10, VERSION);
        write_queue(lab, 0x14, epoch);
        write_queue(lab, 0x18, 1);
        assert_eq!(read_reg(&mut lab.bus, LAB_BASE + 0x1C), 0);
    }

    fn completed_present(
        lab: &mut DisplayGraphicsLab,
        mode: DisplayMode,
        pixels: Vec<u8>,
        completion_status: GraphicsStatus,
    ) -> (GraphicsWork, u64) {
        let mode_revision = lab.set_mode(mode).unwrap();
        open(lab);
        for (offset, value) in [
            (0x40, 1),
            (0x44, 1),
            (0x48, 1),
            (0x4C, mode.width),
            (0x50, mode.height),
        ] {
            write_queue(lab, offset, value);
        }
        write_queue(lab, 0x14, 1);
        write_queue(lab, 0x18, 2);
        let target = lab.graphics.take_work().unwrap();
        assert!(lab.graphics.complete(target.key, GraphicsCompletion::ok()));
        write_queue(lab, 0x34, 1);
        write_queue(lab, 0x14, 1);
        write_queue(lab, 0x18, 3);

        for (offset, value) in [(0x40, 2), (0x44, 7), (0x48, 1), (0x4C, 0), (0x50, 0)] {
            write_queue(lab, offset, value);
        }
        write_queue(lab, 0x14, 1);
        write_queue(lab, 0x18, 2);
        let present = lab.graphics.take_work().unwrap();
        let image = (completion_status == GraphicsStatus::Ok).then_some(GraphicsImage {
            width: mode.width,
            height: mode.height,
            bgrx: pixels,
        });
        assert!(lab.graphics.complete(
            present.key,
            GraphicsCompletion {
                status: completion_status,
                image,
            },
        ));
        (present, mode_revision)
    }

    fn submit_work(
        lab: &mut DisplayGraphicsLab,
        fence: u32,
        operation: u32,
        object: u32,
        a: u32,
        b: u32,
    ) -> GraphicsWork {
        write_submit_fields(lab, fence, operation, object, a, b);
        submit_prepared_work(lab)
    }

    fn write_submit_fields(
        lab: &mut DisplayGraphicsLab,
        fence: u32,
        operation: u32,
        object: u32,
        a: u32,
        b: u32,
    ) {
        write_submit_full(lab, fence, operation, object, [a, b, 0], 0, 0);
    }

    fn write_submit_full(
        lab: &mut DisplayGraphicsLab,
        fence: u32,
        operation: u32,
        object: u32,
        args: [u32; 3],
        gpa: u64,
        bytes: u32,
    ) {
        for (offset, value) in [
            (0x40, fence),
            (0x44, operation),
            (0x48, object),
            (0x4C, args[0]),
            (0x50, args[1]),
            (0x54, args[2]),
            (0x58, gpa as u32),
            (0x5C, (gpa >> 32) as u32),
            (0x60, bytes),
        ] {
            write_queue(lab, offset, value);
        }
    }

    fn write_ram(bus: &mut MachineBus, gpa: u64, bytes: &[u8]) {
        assert_eq!(bytes.len() % 4, 0);
        for (index, word) in bytes.chunks_exact(4).enumerate() {
            bus.write_physical(
                GuestPhysicalAddress::new(gpa + (index * 4) as u64),
                AccessWidth::Dword,
                u64::from(u32::from_le_bytes(word.try_into().unwrap())),
                |_| {},
            )
            .expect("input bytes fit in lab RAM");
        }
    }

    fn submit_input_work(
        lab: &mut DisplayGraphicsLab,
        fence: u32,
        operation: u32,
        object: u32,
        gpa: u64,
        bytes: &[u8],
        args: [u32; 3],
    ) -> GraphicsWork {
        write_submit_full(lab, fence, operation, object, args, gpa, bytes.len() as u32);
        tick_lab_clock(lab);
        let submitted_at = Instant::now();
        let epoch = read_reg(&mut lab.bus, LAB_BASE + 0x0c);
        write_queue(lab, 0x14, epoch);
        write_queue(lab, 0x18, 2);
        assert_eq!(read_reg(&mut lab.bus, LAB_BASE + 0x1c), 0);
        write_ram(&mut lab.bus, gpa, &vec![0; bytes.len()]);
        let work = lab.graphics.take_work().expect("accepted command has work");
        lab.submitted_at = Some((work.key, submitted_at));
        work
    }

    fn ack(lab: &mut DisplayGraphicsLab, fence: u32) {
        let epoch = read_reg(&mut lab.bus, LAB_BASE + 0x0c);
        write_queue(lab, 0x14, epoch);
        write_queue(lab, 0x34, fence);
        write_queue(lab, 0x18, 3);
        assert_eq!(read_reg(&mut lab.bus, LAB_BASE + 0x1C), 0);
    }

    fn submit_prepared_work(lab: &mut DisplayGraphicsLab) -> GraphicsWork {
        tick_lab_clock(lab);
        let submitted_at = Instant::now();
        let epoch = read_reg(&mut lab.bus, LAB_BASE + 0x0c);
        write_queue(lab, 0x14, epoch);
        write_queue(lab, 0x18, 2);
        assert_eq!(read_reg(&mut lab.bus, LAB_BASE + 0x1c), 0);
        let work = lab.graphics.take_work().expect("accepted command has work");
        lab.submitted_at = Some((work.key, submitted_at));
        work
    }

    fn tick_lab_clock(lab: &mut DisplayGraphicsLab) {
        let elapsed = lab.clock_start.elapsed().saturating_add(lab.clock_offset);
        lab.graphics
            .tick_to(elapsed.as_millis().min(u128::from(u64::MAX)) as u64)
            .expect("synthetic lab clock is monotonic");
    }

    fn advance_lab_clock(lab: &mut DisplayGraphicsLab, duration: Duration) {
        lab.clock_offset = lab.clock_offset.saturating_add(duration);
        tick_lab_clock(lab);
    }

    #[cfg(target_os = "macos")]
    fn finish_on_metal(
        lab: &mut DisplayGraphicsLab,
        work: &GraphicsWork,
        context: *mut super::super::MetalContext,
    ) -> super::super::MetalFacts {
        let (key, submitted_at) = lab
            .submitted_at
            .take()
            .expect("SUBMIT recorded its original deadline");
        assert_eq!(key, work.key);
        tick_lab_clock(lab);
        if read_reg(&mut lab.bus, LAB_BASE + 0x20) == GraphicsSlotState::Done as u32 {
            assert_eq!(
                read_reg(&mut lab.bus, LAB_BASE + 0x28),
                GraphicsStatus::Timeout as u32
            );
            return super::super::MetalFacts::default();
        }
        let (completion, facts) = super::super::process_work(work, context, submitted_at).unwrap();
        tick_lab_clock(lab);
        if read_reg(&mut lab.bus, LAB_BASE + 0x20) == GraphicsSlotState::Pending as u32 {
            assert!(lab.graphics.complete(work.key, completion));
        } else {
            assert_eq!(
                read_reg(&mut lab.bus, LAB_BASE + 0x28),
                GraphicsStatus::Timeout as u32,
                "late backend completion is discarded after the owner timeout"
            );
        }
        facts
    }

    #[cfg(target_os = "macos")]
    fn assert_completed(lab: &mut DisplayGraphicsLab, fence: u32, status: GraphicsStatus) {
        assert_eq!(read_reg(&mut lab.bus, LAB_BASE + 0x20), 2);
        assert_eq!(read_reg(&mut lab.bus, LAB_BASE + 0x24), fence);
        assert_eq!(read_reg(&mut lab.bus, LAB_BASE + 0x28), status as u32);
        assert_eq!(read_reg(&mut lab.bus, LAB_BASE + 0x30), fence);
    }

    #[test]
    fn completed_present_moves_pixels_through_x86_and_publishes_display_generation() {
        let mut lab = DisplayGraphicsLab::new(0x10_0000).unwrap();
        let expected = vec![
            1, 2, 3, 0, 4, 5, 6, 0, 7, 8, 9, 0, 10, 11, 12, 0, 13, 14, 15, 0, 16, 17, 18, 0,
        ];
        let (present, revision) =
            completed_present(&mut lab, MODE, expected.clone(), GraphicsStatus::Ok);
        let frame = lab.publish_present(&present, MODE, revision).unwrap();
        assert_eq!(frame.generation, 1);
        assert_eq!(frame.mode, MODE);
        let mut pixels = vec![0; expected.len()];
        let readback = lab.display.read_frame_into(&lab.bus, &mut pixels).unwrap();
        assert_eq!(readback.generation, 1);
        assert_eq!(pixels, expected);
    }

    #[test]
    fn epoch_change_and_failed_present_do_not_publish_generation() {
        let mut lab = DisplayGraphicsLab::new(0x10_0000).unwrap();
        let (present, revision) = completed_present(
            &mut lab,
            MODE,
            vec![0; MODE.frame_bytes() as usize],
            GraphicsStatus::Ok,
        );
        lab.graphics.external_reset();
        assert!(matches!(
            lab.publish_present(&present, MODE, revision),
            Err(DisplayPublishError::StaleEpoch { .. })
        ));
        assert_eq!(lab.display.frame_generation(), 0);

        let mut failed = DisplayGraphicsLab::new(0x10_0000).unwrap();
        let (present, revision) =
            completed_present(&mut failed, MODE, vec![], GraphicsStatus::Compile);
        assert_eq!(
            failed.publish_present(&present, MODE, revision),
            Err(DisplayPublishError::FailedPresent {
                status: GraphicsStatus::Compile as u32
            })
        );
        assert_eq!(failed.display.frame_generation(), 0);
    }

    #[test]
    fn same_size_mode_commit_invalidates_the_captured_display_revision() {
        let mut lab = DisplayGraphicsLab::new(0x10_0000).unwrap();
        let (present, revision) = completed_present(
            &mut lab,
            MODE,
            vec![0; MODE.frame_bytes() as usize],
            GraphicsStatus::Ok,
        );
        let newer_revision = lab.set_mode(MODE).unwrap();
        assert_ne!(revision, newer_revision);
        assert_eq!(
            lab.publish_present(&present, MODE, revision),
            Err(DisplayPublishError::ModeChanged {
                expected_revision: revision,
                actual_revision: newer_revision
            })
        );
        assert_eq!(lab.display.frame_generation(), 0);
    }

    #[test]
    fn wrong_device_and_stale_fence_are_rejected_before_display_publication() {
        let mut first = DisplayGraphicsLab::new(0x10_0000).unwrap();
        let (present, revision) = completed_present(
            &mut first,
            MODE,
            vec![0; MODE.frame_bytes() as usize],
            GraphicsStatus::Ok,
        );
        let mut second = DisplayGraphicsLab::new(0x10_0000).unwrap();
        second.set_mode(MODE).unwrap();
        assert!(matches!(
            second.publish_present(&present, MODE, revision),
            Err(DisplayPublishError::WrongDevice { .. })
        ));
        assert_eq!(second.display.frame_generation(), 0);

        let stale = GraphicsWork {
            key: od_machine::graphics_lab::GraphicsWorkKey {
                fence: present.key.fence + 1,
                ..present.key
            },
            operation: GraphicsOperation::Present {
                object: 1,
                width: MODE.width,
                height: MODE.height,
            },
        };
        assert_eq!(
            first.publish_present(&stale, MODE, revision),
            Err(DisplayPublishError::FenceMismatch {
                expected: stale.key.fence,
                actual: present.key.fence
            })
        );
        assert_eq!(first.display.frame_generation(), 0);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn metal_present_copies_800_by_600_through_x86_to_display() {
        use std::ptr;

        let mut context = ptr::null_mut();
        assert_eq!(
            unsafe { super::super::od_graphics_lab_metal_create(&mut context) },
            0
        );
        let result = (|| {
            let mut lab = DisplayGraphicsLab::new(0x10_0000).unwrap();
            let mode = DisplayMode {
                width: 800,
                height: 600,
                stride: 3200,
                format: od_machine::DISPLAY_FORMAT_BGRX8888,
            };
            let revision = lab.set_mode(mode).unwrap();
            lab.graphics.set_backend_ready(true);
            write_queue(&mut lab, 0x10, VERSION);
            write_queue(&mut lab, 0x14, 1);
            write_queue(&mut lab, 0x18, 1);
            assert_eq!(read_reg(&mut lab.bus, LAB_BASE + 0x1C), 0);

            let target = submit_work(&mut lab, 1, 1, 1, 800, 600);
            finish_on_metal(&mut lab, &target, context);
            ack(&mut lab, 1);

            let clear = submit_work(&mut lab, 2, 5, 1, 0xff70_1919, 0);
            finish_on_metal(&mut lab, &clear, context);
            ack(&mut lab, 2);

            let present = submit_work(&mut lab, 3, 7, 1, 0, 0);
            let facts = finish_on_metal(&mut lab, &present, context);
            assert_eq!(facts.event_value, 3);
            let frame = lab.publish_present(&present, mode, revision).unwrap();
            assert_eq!(frame.generation, 1);
            assert_eq!(frame.mode_change_count, revision);
            let expected_first = super::super::expected_bgrx(800, 600, 0xff70_1919).unwrap();
            let mut pixels = vec![0; mode.frame_bytes() as usize];
            let readback = lab.display.read_frame_into(&lab.bus, &mut pixels).unwrap();
            assert_eq!(readback.generation, 1);
            assert_eq!(pixels, expected_first);

            ack(&mut lab, 3);
            let repeat = submit_work(&mut lab, 4, 7, 1, 0, 0);
            let facts = finish_on_metal(&mut lab, &repeat, context);
            assert_eq!(facts.event_value, 4);
            let frame = lab.publish_present(&repeat, mode, revision).unwrap();
            assert_eq!(frame.generation, 2);
            pixels.fill(0);
            let readback = lab.display.read_frame_into(&lab.bus, &mut pixels).unwrap();
            assert_eq!(readback.generation, 2);
            assert_eq!(pixels, expected_first);

            ack(&mut lab, 4);
            let second_clear = submit_work(&mut lab, 5, 5, 1, 0xffe4_a721, 0);
            let facts = finish_on_metal(&mut lab, &second_clear, context);
            assert_eq!(facts.event_value, 5);
            ack(&mut lab, 5);

            let second_present = submit_work(&mut lab, 6, 7, 1, 0, 0);
            let facts = finish_on_metal(&mut lab, &second_present, context);
            assert_eq!(facts.event_value, 6);
            let frame = lab
                .publish_present(&second_present, mode, revision)
                .unwrap();
            assert_eq!(frame.generation, 3);
            let expected_second = super::super::expected_bgrx(800, 600, 0xffe4_a721).unwrap();
            pixels.fill(0);
            let readback = lab.display.read_frame_into(&lab.bus, &mut pixels).unwrap();
            assert_eq!(readback.generation, 3);
            assert_eq!(pixels, expected_second);

            // PRESENT with a nonzero reserved A field is rejected synchronously.
            // It must leave both the completed generation and its bytes untouched.
            ack(&mut lab, 6);
            write_submit_fields(&mut lab, 7, 7, 1, 1, 0);
            write_queue(&mut lab, 0x14, 1);
            write_queue(&mut lab, 0x18, 2);
            assert_eq!(
                read_reg(&mut lab.bus, LAB_BASE + 0x1c),
                GraphicsStatus::BadArgument as u32
            );
            assert_eq!(read_reg(&mut lab.bus, LAB_BASE + 0x20), 0);
            assert_eq!(read_reg(&mut lab.bus, LAB_BASE + 0x30), 6);
            assert_eq!(lab.display.frame_generation(), 3);
            pixels.fill(0);
            let readback = lab.display.read_frame_into(&lab.bus, &mut pixels).unwrap();
            assert_eq!(readback.generation, 3);
            assert_eq!(pixels, expected_second);
        })();
        unsafe { super::super::od_graphics_lab_metal_destroy(context) };
        result
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn metal_present_copies_programmable_draw_from_mmio_snapshots_to_display() {
        use std::ptr;

        let mut context = ptr::null_mut();
        assert_eq!(
            unsafe { super::super::od_graphics_lab_metal_create(&mut context) },
            0
        );
        let result = (|| {
            let mut lab = DisplayGraphicsLab::new_programmable(0x10_0000).unwrap();
            let mode = DisplayMode {
                width: 800,
                height: 600,
                stride: 3200,
                format: od_machine::DISPLAY_FORMAT_BGRX8888,
            };
            let revision = lab.set_mode(mode).unwrap();
            assert_eq!(read_reg(&mut lab.bus, LAB_BASE), 0x5847_444f);
            assert_eq!(read_reg(&mut lab.bus, LAB_BASE + 4), VERSION);
            lab.graphics.set_backend_ready(true);
            write_queue(&mut lab, 0x10, VERSION);
            write_queue(&mut lab, 0x14, 1);
            write_queue(&mut lab, 0x18, 1);
            assert_eq!(read_reg(&mut lab.bus, LAB_BASE + 0x1c), 0);
            assert_eq!(read_reg(&mut lab.bus, LAB_BASE + 0x20), 0);
            assert_eq!(read_reg(&mut lab.bus, LAB_BASE + 0x30), 0);

            let target = submit_work(&mut lab, 1, 1, 1, 800, 600);
            finish_on_metal(&mut lab, &target, context);
            assert_completed(&mut lab, 1, GraphicsStatus::Ok);
            ack(&mut lab, 1);
            let clear = submit_work(&mut lab, 2, 5, 1, 0xff70_1919, 0);
            finish_on_metal(&mut lab, &clear, context);
            assert_completed(&mut lab, 2, GraphicsStatus::Ok);
            ack(&mut lab, 2);

            let points = [[0.0, 0.5, 0.0], [0.5, -0.5, 0.0], [-0.5, -0.5, 0.0]];
            let vertices = super::super::shader::packed_vertices(points);
            let vertex_tokens = super::super::shader::vertex_program();
            let pixel_tokens = super::super::shader::fragment_program([1, 1, 0, 1]);
            // A bad physical input range is rejected before it consumes the
            // monotonically increasing ID or changes LAST.
            write_submit_full(&mut lab, 3, 2, 3, [0; 3], 0x100_000, 36);
            write_queue(&mut lab, 0x14, 1);
            write_queue(&mut lab, 0x18, 2);
            assert_eq!(
                read_reg(&mut lab.bus, LAB_BASE + 0x1c),
                GraphicsStatus::BadAddress as u32
            );
            assert_eq!(read_reg(&mut lab.bus, LAB_BASE + 0x20), 0);
            assert_eq!(read_reg(&mut lab.bus, LAB_BASE + 0x30), 2);

            for (fence, op, id, gpa, bytes) in [
                (3, 2, 3, 0x20_000, vertices.as_slice()),
                (4, 3, 4, 0x21_000, vertex_tokens.as_slice()),
                (5, 4, 5, 0x22_000, pixel_tokens.as_slice()),
            ] {
                write_ram(&mut lab.bus, gpa, bytes);
                let work = submit_input_work(&mut lab, fence, op, id, gpa, bytes, [0; 3]);
                finish_on_metal(&mut lab, &work, context);
                assert_completed(&mut lab, fence, GraphicsStatus::Ok);
                ack(&mut lab, fence);
            }

            write_submit_full(&mut lab, 6, 6, 1, [3, 4, 5], 0, 0);
            let draw = submit_prepared_work(&mut lab);
            let facts = finish_on_metal(&mut lab, &draw, context);
            assert_eq!(facts.event_value, 6);
            assert_completed(&mut lab, 6, GraphicsStatus::Ok);
            ack(&mut lab, 6);

            let destroy_vertices = submit_work(&mut lab, 7, 8, 3, 0, 0);
            finish_on_metal(&mut lab, &destroy_vertices, context);
            assert_completed(&mut lab, 7, GraphicsStatus::Ok);
            ack(&mut lab, 7);

            write_submit_full(&mut lab, 8, 6, 1, [3, 4, 5], 0, 0);
            write_queue(&mut lab, 0x14, 1);
            write_queue(&mut lab, 0x18, 2);
            assert_eq!(
                read_reg(&mut lab.bus, LAB_BASE + 0x1c),
                GraphicsStatus::BadObject as u32
            );
            assert_eq!(read_reg(&mut lab.bus, LAB_BASE + 0x20), 0);
            assert_eq!(read_reg(&mut lab.bus, LAB_BASE + 0x30), 7);

            let reverse_vertices = super::super::shader::packed_vertices([
                [0.0, 0.5, 0.0],
                [-0.5, -0.5, 0.0],
                [0.5, -0.5, 0.0],
            ]);
            write_ram(&mut lab.bus, 0x23_000, &reverse_vertices);
            let reverse_input =
                submit_input_work(&mut lab, 8, 2, 8, 0x23_000, &reverse_vertices, [0; 3]);
            finish_on_metal(&mut lab, &reverse_input, context);
            assert_completed(&mut lab, 8, GraphicsStatus::Ok);
            ack(&mut lab, 8);

            // This opposite-winding draw has no CLEAR between draws. Its
            // culled fragments must leave every prior framebuffer byte intact.
            write_submit_full(&mut lab, 9, 6, 1, [8, 4, 5], 0, 0);
            let reverse_draw = submit_prepared_work(&mut lab);
            let facts = finish_on_metal(&mut lab, &reverse_draw, context);
            assert_eq!(facts.event_value, 9);
            assert_completed(&mut lab, 9, GraphicsStatus::Ok);
            ack(&mut lab, 9);

            let present = submit_work(&mut lab, 10, 7, 1, 0, 0);
            let facts = finish_on_metal(&mut lab, &present, context);
            assert_eq!(facts.event_value, 10);
            let frame = lab.publish_present(&present, mode, revision).unwrap();
            let (expected, covered) = super::super::triangle::integer_oracle(
                [[400, 150], [600, 450], [200, 450]],
                true,
                [255, 255, 0, 255],
                [25, 25, 112, 255],
            );
            assert_eq!(covered, 60_000);
            assert_eq!(frame.generation, 1);
            let mut pixels = vec![0; mode.frame_bytes() as usize];
            let readback = lab.display.read_frame_into(&lab.bus, &mut pixels).unwrap();
            assert_eq!(readback.generation, 1);
            super::super::triangle::assert_frame(&pixels, &expected);

            ack(&mut lab, 10);
            for (fence, object) in [(11, 8), (12, 4), (13, 5)] {
                let destroy = submit_work(&mut lab, fence, 8, object, 0, 0);
                finish_on_metal(&mut lab, &destroy, context);
                assert_completed(&mut lab, fence, GraphicsStatus::Ok);
                ack(&mut lab, fence);
            }

            let repeat = submit_work(&mut lab, 14, 7, 1, 0, 0);
            let facts = finish_on_metal(&mut lab, &repeat, context);
            assert_eq!(facts.event_value, 14);
            let frame = lab.publish_present(&repeat, mode, revision).unwrap();
            assert_eq!(frame.generation, 2);
            pixels.fill(0);
            let readback = lab.display.read_frame_into(&lab.bus, &mut pixels).unwrap();
            assert_eq!(readback.generation, 2);
            super::super::triangle::assert_frame(&pixels, &expected);

            ack(&mut lab, 14);
            write_submit_full(&mut lab, 15, 7, 1, [1, 0, 0], 0, 0);
            write_queue(&mut lab, 0x14, 1);
            write_queue(&mut lab, 0x18, 2);
            assert_eq!(
                read_reg(&mut lab.bus, LAB_BASE + 0x1c),
                GraphicsStatus::BadArgument as u32
            );
            assert_eq!(read_reg(&mut lab.bus, LAB_BASE + 0x20), 0);
            assert_eq!(read_reg(&mut lab.bus, LAB_BASE + 0x30), 14);
            assert_eq!(lab.display.frame_generation(), 2);
            pixels.fill(0);
            let readback = lab.display.read_frame_into(&lab.bus, &mut pixels).unwrap();
            assert_eq!(readback.generation, 2);
            super::super::triangle::assert_frame(&pixels, &expected);
        })();
        unsafe { super::super::od_graphics_lab_metal_destroy(context) };
        result
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn programmable_bad_inputs_consume_ids_and_allow_retry() {
        use std::ptr;

        let mut context = ptr::null_mut();
        assert_eq!(
            unsafe { super::super::od_graphics_lab_metal_create(&mut context) },
            0
        );
        let result = (|| {
            let mut lab = DisplayGraphicsLab::new_programmable(0x10_0000).unwrap();
            lab.graphics.set_backend_ready(true);
            write_queue(&mut lab, 0x10, VERSION);
            write_queue(&mut lab, 0x14, 1);
            write_queue(&mut lab, 0x18, 1);
            assert_eq!(read_reg(&mut lab.bus, LAB_BASE + 0x1c), 0);
            assert_eq!(read_reg(&mut lab.bus, LAB_BASE + 0x20), 0);
            assert_eq!(read_reg(&mut lab.bus, LAB_BASE + 0x30), 0);

            let bad_vertices = super::super::shader::packed_vertices([
                [f32::NAN, 0.5, 0.0],
                [0.5, -0.5, 0.0],
                [-0.5, -0.5, 0.0],
            ]);
            write_ram(&mut lab.bus, 0x20_000, &bad_vertices);
            let bad = submit_input_work(&mut lab, 1, 2, 1, 0x20_000, &bad_vertices, [0; 3]);
            let (completion, _) =
                super::super::process_work(&bad, context, std::time::Instant::now()).unwrap();
            assert_eq!(completion.status, GraphicsStatus::BadArgument);
            assert!(lab.graphics.complete(bad.key, completion));
            assert_completed(&mut lab, 1, GraphicsStatus::BadArgument);
            ack(&mut lab, 1);

            let vertices = super::super::shader::packed_vertices([
                [0.0, 0.5, 0.0],
                [0.5, -0.5, 0.0],
                [-0.5, -0.5, 0.0],
            ]);
            write_ram(&mut lab.bus, 0x21_000, &vertices);
            let retry = submit_input_work(&mut lab, 2, 2, 2, 0x21_000, &vertices, [0; 3]);
            finish_on_metal(&mut lab, &retry, context);
            assert_completed(&mut lab, 2, GraphicsStatus::Ok);
            ack(&mut lab, 2);

            let mut bad_vertex_tokens = super::super::shader::vertex_program();
            bad_vertex_tokens[4..8].copy_from_slice(&0u32.to_le_bytes());
            write_ram(&mut lab.bus, 0x22_000, &bad_vertex_tokens);
            let bad = submit_input_work(&mut lab, 3, 3, 3, 0x22_000, &bad_vertex_tokens, [0; 3]);
            let (completion, _) =
                super::super::process_work(&bad, context, std::time::Instant::now()).unwrap();
            assert_eq!(completion.status, GraphicsStatus::Malformed);
            assert!(lab.graphics.complete(bad.key, completion));
            assert_completed(&mut lab, 3, GraphicsStatus::Malformed);
            ack(&mut lab, 3);

            let vertex_tokens = super::super::shader::vertex_program();
            write_ram(&mut lab.bus, 0x23_000, &vertex_tokens);
            let retry = submit_input_work(&mut lab, 4, 3, 4, 0x23_000, &vertex_tokens, [0; 3]);
            finish_on_metal(&mut lab, &retry, context);
            assert_completed(&mut lab, 4, GraphicsStatus::Ok);
            ack(&mut lab, 4);

            let pixel_tokens = super::super::shader::fragment_program([1, 1, 0, 1]);
            let invalid_msl = b"not a Metal shader";
            assert_eq!(
                unsafe {
                    super::super::od_graphics_lab_metal_create_shader(
                        context,
                        0xffff,
                        4,
                        pixel_tokens.as_ptr(),
                        pixel_tokens.len(),
                        invalid_msl.as_ptr(),
                        invalid_msl.len(),
                    )
                },
                8
            );

            write_ram(&mut lab.bus, 0x24_000, &pixel_tokens);
            let retry = submit_input_work(&mut lab, 5, 4, 5, 0x24_000, &pixel_tokens, [0; 3]);
            finish_on_metal(&mut lab, &retry, context);
            assert_completed(&mut lab, 5, GraphicsStatus::Ok);
            ack(&mut lab, 5);

            for (fence, object) in [(6, 2), (7, 4), (8, 5)] {
                let destroy = submit_work(&mut lab, fence, 8, object, 0, 0);
                finish_on_metal(&mut lab, &destroy, context);
                assert_completed(&mut lab, fence, GraphicsStatus::Ok);
                ack(&mut lab, fence);
            }

            // Exercise the host's end-to-end deadline deterministically: this
            // accepted command is processed as if six seconds had elapsed.
            let overdue = submit_work(&mut lab, 9, 1, 9, 16, 16);
            advance_lab_clock(&mut lab, Duration::from_secs(6));
            let facts = finish_on_metal(&mut lab, &overdue, context);
            assert_eq!(facts.event_value, 0);
            assert_completed(&mut lab, 9, GraphicsStatus::Timeout);
        })();
        unsafe { super::super::od_graphics_lab_metal_destroy(context) };
        result
    }

    mod allocations;
    #[cfg(target_os = "macos")]
    mod d3d11;
    #[cfg(target_os = "macos")]
    mod d3d11_guest;
    mod lifetime;
    mod recovery;
}
