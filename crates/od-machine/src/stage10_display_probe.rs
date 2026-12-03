//! Guest display probe loader (S10-08).
//!
//! The probe image is own freestanding x86-64 code in an ODFWIMG1 container, built by
//! `tools/build/build_stage10_display_probe.py` (see its manifest in
//! `tests/fixtures/guest/stage10/`). It runs on the firmware board: the image is
//! loaded with [`load_firmware_image`] and advanced with
//! [`LoadedFirmwareBoard::run_boot`] (the CPL0 set loop). That path executes dword MMIO
//! stores into the display registers and dword stores into the framebuffer region
//! (DISPLAY_DEVICE.md 13.1). Nothing here writes a display register or a framebuffer byte
//! on behalf of the guest: the frame is whatever the guest code stored.

use crate::acpi_blob::sha256;
use crate::{
    AgentChannel, DisplayHandle, DisplayMode, DisplayReadError, FIRMWARE_IMAGE_BYTES,
    FirmwareBoardConfig, FirmwareBoardError, FrameInfo, LoadedFirmwareBoard, MachineBus,
    PagedProbeExit, load_firmware_image,
};
use od_isa::Register;
use std::fmt;

#[derive(Debug, Eq, PartialEq)]
pub enum Stage10DisplayProbeError {
    /// The stored image is longer than the 4 MiB firmware image.
    ImageTooLarge { actual: usize },
    /// The firmware board refused the padded image (header, CRC, configuration).
    Board(FirmwareBoardError),
}

impl fmt::Display for Stage10DisplayProbeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Stage10DisplayProbe load failed: {self:?}")
    }
}

impl std::error::Error for Stage10DisplayProbeError {}

/// How far the probe got in one [`LoadedStage10DisplayProbe::step`] call.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stage10ProbeOutcome {
    /// The budget was used up; the guest is still running.
    BudgetExhausted,
    /// The guest executed HLT. Final: later steps execute nothing.
    Halted,
    /// Any other end (fault, unsupported opcode, backend or port error). Final.
    Failed,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Stage10ProbeStep {
    pub outcome: Stage10ProbeOutcome,
    /// Instructions retired by this call.
    pub retired: u64,
    /// For [`Stage10ProbeOutcome::Failed`]: the exit of the paged loop, as text.
    pub failure: Option<String>,
}

/// What the probe and the device show after the run. STATUS values are what the guest itself
/// read: EDX after `MODE_COMMIT`, R9D after the `FRAME_GENERATION` doorbell.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Stage10DisplayProbeReport {
    pub outcome: Option<Stage10ProbeOutcome>,
    pub failure: Option<String>,
    pub retired: u64,
    /// Set only when the guest halted: before HLT these registers hold nothing the probe wrote.
    pub status_after_commit: Option<u32>,
    pub status_after_frame: Option<u32>,
    pub mode: DisplayMode,
    pub generation: u64,
    pub mode_change_count: u64,
    /// SHA-256 of the frame copied by `DisplayHandle::read_frame_into`; `None` if no frame
    /// can be read (see `frame_error`).
    pub frame_sha256: Option<[u8; 32]>,
    pub frame_error: Option<String>,
    /// Screen 1 is present only for the opt-in two-screen guest probe.
    pub second_screen: Option<Stage10DisplayScreenReport>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Stage10DisplayScreenReport {
    pub mode: DisplayMode,
    pub generation: u64,
    pub mode_change_count: u64,
    pub frame_sha256: Option<[u8; 32]>,
    pub frame_error: Option<String>,
}

impl Stage10DisplayProbeReport {
    pub fn frame_sha256_hex(&self) -> Option<String> {
        self.frame_sha256.map(|digest| hex(&digest))
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A probe image loaded on the firmware board, not yet (or partly) run.
pub struct LoadedStage10DisplayProbe {
    board: LoadedFirmwareBoard,
    finished: Option<Stage10ProbeOutcome>,
    failure: Option<String>,
    retired: u64,
}

/// Loads a stored probe image: an ODFWIMG1 image, optionally with trailing zero bytes trimmed.
/// It is zero-padded to [`FIRMWARE_IMAGE_BYTES`] and loaded on the default firmware board
/// (the display device at its fixed addresses, no other optional device).
pub fn load_stage10_display_probe(
    image: &[u8],
) -> Result<LoadedStage10DisplayProbe, Stage10DisplayProbeError> {
    load_stage10_display_probe_with_second_screen(image, false)
}

/// Loads the opt-in two-screen guest probe configuration. The image must itself program screen 1.
pub fn load_stage10_display_probe_with_second_screen(
    image: &[u8],
    second_screen: bool,
) -> Result<LoadedStage10DisplayProbe, Stage10DisplayProbeError> {
    load_stage10_display_probe_with_options(image, second_screen, false)
}

/// Loads the Stage 10 display probe with an opt-in COM2 agent channel on the same firmware board.
/// This is a bounded S11-22 host integration profile; the existing S10-09 profile stays unchanged.
pub fn load_stage10_display_probe_with_agent_channel(
    image: &[u8],
) -> Result<LoadedStage10DisplayProbe, Stage10DisplayProbeError> {
    load_stage10_display_probe_with_options(image, false, true)
}

fn load_stage10_display_probe_with_options(
    image: &[u8],
    second_screen: bool,
    agent_channel: bool,
) -> Result<LoadedStage10DisplayProbe, Stage10DisplayProbeError> {
    if image.len() > FIRMWARE_IMAGE_BYTES {
        return Err(Stage10DisplayProbeError::ImageTooLarge {
            actual: image.len(),
        });
    }
    let mut padded = vec![0u8; FIRMWARE_IMAGE_BYTES];
    padded[..image.len()].copy_from_slice(image);
    let mut config = FirmwareBoardConfig::default();
    config.second_screen = second_screen;
    config.agent_channel = agent_channel;
    let board = load_firmware_image(&padded, &config).map_err(Stage10DisplayProbeError::Board)?;
    Ok(LoadedStage10DisplayProbe {
        board,
        finished: None,
        failure: None,
        retired: 0,
    })
}

impl LoadedStage10DisplayProbe {
    /// Returns the COM2 host channel when it was enabled in the board configuration.
    pub fn agent_channel(&self) -> Option<AgentChannel> {
        self.board.agent_channel()
    }

    /// Executes at most `budget` guest instructions. After a final outcome (HLT or a
    /// failure) it executes nothing and repeats that outcome with `retired = 0`.
    pub fn step(&mut self, budget: u64) -> Result<Stage10ProbeStep, FirmwareBoardError> {
        if let Some(outcome) = self.finished {
            return Ok(Stage10ProbeStep {
                outcome,
                retired: 0,
                failure: self.failure.clone(),
            });
        }
        if budget == 0 {
            return Ok(Stage10ProbeStep {
                outcome: Stage10ProbeOutcome::BudgetExhausted,
                retired: 0,
                failure: None,
            });
        }
        let report = self.board.run_boot(budget)?;
        self.retired += report.retired;
        let outcome = match report.exit {
            PagedProbeExit::Halted => Stage10ProbeOutcome::Halted,
            PagedProbeExit::BudgetExhausted => Stage10ProbeOutcome::BudgetExhausted,
            _ => Stage10ProbeOutcome::Failed,
        };
        let failure = (outcome == Stage10ProbeOutcome::Failed).then(|| {
            format!(
                "{:?}; page_fault={:?}; memory_error={:?}",
                report.exit, report.page_fault, report.memory_error
            )
        });
        if outcome != Stage10ProbeOutcome::BudgetExhausted {
            self.finished = Some(outcome);
            self.failure = failure.clone();
        }
        Ok(Stage10ProbeStep {
            outcome,
            retired: report.retired,
            failure,
        })
    }

    pub fn display(&self) -> DisplayHandle {
        self.board.display()
    }

    pub fn bus(&self) -> &MachineBus {
        self.board.bus()
    }

    /// Mutable bus access for bounded host-side fixture inspection and diagnostics.
    #[doc(hidden)]
    pub fn bus_mut(&mut self) -> &mut MachineBus {
        self.board.bus_mut()
    }

    /// Copies the current frame through `DisplayHandle::read_frame_into`.
    pub fn read_frame(&self) -> Result<(FrameInfo, Vec<u8>), DisplayReadError> {
        let display = self.board.display();
        let bytes = display.current_mode().frame_bytes();
        let mut frame = vec![0u8; usize::try_from(bytes).unwrap_or(0)];
        let info = display.read_frame_into(self.board.bus(), &mut frame)?;
        Ok((info, frame))
    }

    pub fn read_second_frame(&self) -> Result<(FrameInfo, Vec<u8>), DisplayReadError> {
        let display = self.board.display();
        let mode = display
            .second_screen_state()
            .ok_or(DisplayReadError::NoSuchScreen)?
            .mode;
        let bytes = usize::try_from(mode.frame_bytes()).unwrap_or(0);
        let mut frame = vec![0u8; bytes];
        let info = display.read_second_frame_into(self.board.bus(), &mut frame)?;
        Ok((info, frame))
    }

    pub fn report(&self) -> Stage10DisplayProbeReport {
        let display = self.board.display();
        let gpr = &self.board.state().gpr;
        let halted = self.finished == Some(Stage10ProbeOutcome::Halted);
        let (frame_sha256, frame_error) = match self.read_frame() {
            Ok((_, frame)) => (Some(sha256(&frame)), None),
            Err(error) => (None, Some(format!("{error:?}"))),
        };
        let second_screen = display.second_screen_state().map(|screen| {
            let (frame_sha256, frame_error) = match self.read_second_frame() {
                Ok((_, frame)) => (Some(sha256(&frame)), None),
                Err(error) => (None, Some(format!("{error:?}"))),
            };
            Stage10DisplayScreenReport {
                mode: screen.mode,
                generation: screen.generation,
                mode_change_count: screen.mode_change_count,
                frame_sha256,
                frame_error,
            }
        });
        Stage10DisplayProbeReport {
            outcome: self.finished,
            failure: self.failure.clone(),
            retired: self.retired,
            status_after_commit: halted.then(|| gpr[Register::Rdx as usize] as u32),
            status_after_frame: halted.then(|| {
                let status_register = if second_screen.is_some() {
                    Register::R12
                } else {
                    Register::R9
                };
                gpr[status_register as usize] as u32
            }),
            mode: display.current_mode(),
            generation: display.frame_generation(),
            mode_change_count: display.mode_change_count(),
            frame_sha256,
            frame_error,
            second_screen,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    const IMAGE: &[u8] =
        include_bytes!("../../../tests/fixtures/guest/stage10/display_probe_bars_64x48_seed0.img");
    const MANIFEST: &str =
        include_str!("../../../tests/fixtures/guest/stage10/display_probe_bars_64x48_seed0.json");
    const REFERENCE: &[u8] =
        include_bytes!("../../../tests/fixtures/guest/stage10/bars_64x48_seed0.raw");
    const TWO_SCREEN_IMAGE: &[u8] = include_bytes!(
        "../../../tests/fixtures/guest/stage10/display_probe_bars_64x48_seed0_two_screen.img"
    );
    const TWO_SCREEN_MANIFEST: &str = include_str!(
        "../../../tests/fixtures/guest/stage10/display_probe_bars_64x48_seed0_two_screen.json"
    );
    const SECOND_REFERENCE: &[u8] =
        include_bytes!("../../../tests/fixtures/guest/stage10/checker_80x60_seed0x204080.raw");
    const LIFECYCLE_IMAGE: &[u8] = include_bytes!(
        "../../../tests/fixtures/guest/stage10/display_probe_bars_64x48_seed0_two_screen_lifecycle.img"
    );
    const LIFECYCLE_MANIFEST: &str = include_str!(
        "../../../tests/fixtures/guest/stage10/display_probe_bars_64x48_seed0_two_screen_lifecycle.json"
    );
    const RESET_IMAGE: &[u8] = include_bytes!(
        "../../../tests/fixtures/guest/stage10/display_probe_bars_64x48_seed0_two_screen_reset_reinit.img"
    );
    const RESET_MANIFEST: &str = include_str!(
        "../../../tests/fixtures/guest/stage10/display_probe_bars_64x48_seed0_two_screen_reset_reinit.json"
    );
    const RESET_DISABLED_IMAGE: &[u8] = include_bytes!(
        "../../../tests/fixtures/guest/stage10/display_probe_bars_64x48_seed0_two_screen_reset_reinit_disabled.img"
    );
    const RESET_DISABLED_MANIFEST: &str = include_str!(
        "../../../tests/fixtures/guest/stage10/display_probe_bars_64x48_seed0_two_screen_reset_reinit_disabled.json"
    );

    fn manifest() -> Value {
        serde_json::from_str(MANIFEST).unwrap()
    }

    #[test]
    fn two_screen_guest_probe_draws_both_manifest_frames() {
        let manifest: Value = serde_json::from_str(TWO_SCREEN_MANIFEST).unwrap();
        assert_eq!(manifest["image_sha256"], hex(&sha256(TWO_SCREEN_IMAGE)));
        assert_eq!(manifest["expected_frame_sha256"], hex(&sha256(REFERENCE)));
        assert_eq!(
            manifest["second_screen"]["expected_frame_sha256"],
            hex(&sha256(SECOND_REFERENCE))
        );
        let mut probe =
            load_stage10_display_probe_with_second_screen(TWO_SCREEN_IMAGE, true).unwrap();
        let step = probe.step(number(&manifest, "instruction_budget")).unwrap();
        assert_eq!(step.outcome, Stage10ProbeOutcome::Halted, "{step:?}");
        assert_eq!(step.retired, number(&manifest, "expected_retired"));
        let report = probe.report();
        assert_eq!(report.generation, 1);
        assert_eq!(report.mode_change_count, 1);
        assert_eq!(
            report.status_after_commit,
            Some(number(&manifest, "expected_status_after_commit") as u32)
        );
        assert_eq!(
            report.status_after_frame,
            Some(number(&manifest, "expected_status_after_frame") as u32)
        );
        assert_eq!(report.mode.width, 64);
        let (primary_info, primary_frame) = probe.read_frame().unwrap();
        assert_eq!(primary_info.generation, 1);
        assert_eq!(primary_info.mode.width, 64);
        assert_eq!(primary_info.mode.height, 48);
        assert_eq!(primary_frame, REFERENCE);
        let second = report.second_screen.unwrap();
        assert_eq!(second.mode.width, 80);
        assert_eq!(second.mode.height, 60);
        assert_eq!(second.generation, 1);
        assert_eq!(second.mode_change_count, 1);
        let (second_info, actual_second) = probe.read_second_frame().unwrap();
        assert_eq!(second_info.generation, 1);
        assert_eq!(second_info.mode.width, 80);
        assert_eq!(second_info.mode.height, 60);
        assert_eq!(second.frame_sha256.unwrap(), sha256(SECOND_REFERENCE));
        assert_eq!(actual_second, SECOND_REFERENCE);
    }

    #[test]
    fn guest_screen1_lifecycle_checks_errors_and_two_frames() {
        let manifest: Value = serde_json::from_str(LIFECYCLE_MANIFEST).unwrap();
        assert_eq!(manifest["image_sha256"], hex(&sha256(LIFECYCLE_IMAGE)));
        let mut probe =
            load_stage10_display_probe_with_second_screen(LIFECYCLE_IMAGE, true).unwrap();
        let step = probe.step(25_993).unwrap();
        assert_eq!(
            step.outcome,
            Stage10ProbeOutcome::BudgetExhausted,
            "{step:?}"
        );
        let gpr = &probe.board.state().gpr;
        assert_ne!(gpr[Register::R13 as usize] & 8, 0, "guest-read CAPS");
        assert_eq!(
            gpr[Register::R14 as usize] as u32,
            0x100,
            "guest-read SIZE_NOT_SET"
        );
        assert_eq!(
            probe
                .display()
                .second_screen_state()
                .unwrap()
                .mode_change_count,
            0
        );
        let step = probe.step(47_308).unwrap();
        assert_eq!(
            step.outcome,
            Stage10ProbeOutcome::BudgetExhausted,
            "{step:?}"
        );
        let (first, pixels) = probe.read_second_frame().unwrap_or_else(|error| {
            panic!("{error:?}: {:?}", probe.display().second_screen_state())
        });
        assert_eq!(first.generation, 1);
        assert_eq!(
            probe
                .display()
                .second_screen_state()
                .unwrap()
                .frame_mode_epoch,
            1
        );
        assert_eq!(sha256(&pixels), sha256(SECOND_REFERENCE));
        let (primary, primary_pixels) = probe.read_frame().unwrap();
        assert_eq!(primary.generation, 1);
        assert_eq!(sha256(&primary_pixels), sha256(REFERENCE));
        probe.step(3).unwrap();
        assert_eq!(probe.board.state().gpr[Register::R15 as usize] as u32, 4);
        assert_eq!(
            probe.read_second_frame().unwrap_err(),
            DisplayReadError::NoActiveMode
        );
        probe.step(3).unwrap();
        assert_eq!(
            probe.board.state().gpr[Register::Rbx as usize] as u32,
            0x50004
        );
        assert_eq!(probe.display().second_screen_state().unwrap().generation, 1);
        probe.step(2).unwrap();
        assert_eq!(
            probe.board.state().gpr[Register::R11 as usize] as u32,
            0x50001
        );
        assert_eq!(
            probe.read_second_frame().unwrap_err(),
            DisplayReadError::NoFrame
        );
        probe.step(2).unwrap();
        assert_eq!(probe.board.state().gpr[Register::R10 as usize] as u32, 3);
        let (second, pixels) = probe.read_second_frame().unwrap();
        assert_eq!(second.generation, 2);
        assert_eq!(
            probe
                .display()
                .second_screen_state()
                .unwrap()
                .frame_mode_epoch,
            3
        );
        assert_eq!(sha256(&pixels), sha256(SECOND_REFERENCE));
        assert_eq!(
            probe
                .display()
                .second_screen_state()
                .unwrap()
                .mode_change_count,
            3
        );
        let (primary_after, primary_pixels_after) = probe.read_frame().unwrap();
        assert_eq!(primary_after.generation, primary.generation);
        assert_eq!(primary_pixels_after, primary_pixels);
        let final_step = probe.step(1).unwrap();
        assert_eq!(
            final_step.outcome,
            Stage10ProbeOutcome::Halted,
            "{final_step:?}"
        );
        assert_eq!(
            probe.report().retired,
            number(&manifest, "expected_retired")
        );
    }

    #[test]
    fn guest_screen1_lifecycle_stops_when_capability_is_absent() {
        let mut probe = load_stage10_display_probe(LIFECYCLE_IMAGE).unwrap();
        let step = probe.step(30_000).unwrap();
        assert_eq!(step.outcome, Stage10ProbeOutcome::Halted, "{step:?}");
        assert_eq!(probe.board.state().gpr[Register::R13 as usize] & 8, 0);
        assert!(probe.display().second_screen_state().is_none());
    }

    #[test]
    fn guest_reinitializes_both_screens_after_host_reset() {
        use crate::physical_memory::GuestPhysicalAddress;
        let manifest: Value = serde_json::from_str(RESET_MANIFEST).unwrap();
        assert_eq!(manifest["image_sha256"], hex(&sha256(RESET_IMAGE)));
        let mut probe = load_stage10_display_probe_with_second_screen(RESET_IMAGE, true).unwrap();
        let step = probe.step(73_297).unwrap();
        assert_eq!(
            step.outcome,
            Stage10ProbeOutcome::BudgetExhausted,
            "{step:?}"
        );
        assert_eq!(probe.board.state().gpr[Register::R13 as usize], 1);
        let (first0, pixels0) = probe.read_frame().unwrap();
        let (first1, pixels1) = probe.read_second_frame().unwrap();
        assert_eq!((first0.generation, first1.generation), (1, 1));
        assert_eq!(sha256(&pixels0), sha256(REFERENCE));
        assert_eq!(sha256(&pixels1), sha256(SECOND_REFERENCE));
        let handle = probe.display();
        handle.reset();
        assert_eq!(
            probe.read_frame().unwrap_err(),
            DisplayReadError::NoActiveMode
        );
        assert_eq!(
            probe.read_second_frame().unwrap_err(),
            DisplayReadError::NoActiveMode
        );
        assert_eq!(handle.frame_generation(), 1);
        let reset1 = handle.second_screen_state().unwrap();
        assert_eq!(reset1.generation, 1);
        assert!(!reset1.disabled);
        assert_eq!(handle.mode_change_count(), 2);
        assert_eq!(reset1.mode_change_count, 2);
        let mut backing0 = vec![0; pixels0.len()];
        let mut backing1 = vec![0; pixels1.len()];
        probe
            .bus()
            .read_framebuffer_bytes(GuestPhysicalAddress::new(0xF800_0000), &mut backing0)
            .unwrap();
        probe
            .bus()
            .read_framebuffer_bytes(GuestPhysicalAddress::new(0xF400_0000), &mut backing1)
            .unwrap();
        assert_eq!(backing0, pixels0);
        assert_eq!(backing1, pixels1);
        let step = probe.step(11).unwrap();
        assert_eq!(
            step.outcome,
            Stage10ProbeOutcome::BudgetExhausted,
            "{step:?}"
        );
        for reg in [Register::Rbx, Register::R12, Register::R10, Register::R11] {
            assert_eq!(
                probe.board.state().gpr[reg as usize],
                0,
                "guest-read reset width/status: {reg:?}"
            );
        }
        assert_eq!(
            probe.board.state().gpr[Register::R14 as usize],
            0,
            "guest-read protocol after reset"
        );
        assert_eq!(
            probe.board.state().gpr[Register::R15 as usize],
            1,
            "guest-read renegotiated protocol"
        );
        let step = probe.step(8).unwrap();
        assert_eq!(
            step.outcome,
            Stage10ProbeOutcome::BudgetExhausted,
            "{step:?}"
        );
        assert_eq!(probe.read_frame().unwrap_err(), DisplayReadError::NoFrame);
        assert_eq!(
            probe.read_second_frame().unwrap_err(),
            DisplayReadError::NoActiveMode
        );
        let step = probe.step(200_000).unwrap();
        assert_eq!(step.outcome, Stage10ProbeOutcome::Halted, "{step:?}");
        let (second0, pixels0_after) = probe.read_frame().unwrap();
        let (second1, pixels1_after) = probe.read_second_frame().unwrap();
        assert_eq!((second0.generation, second1.generation), (2, 2));
        assert_eq!(
            (second0.mode_change_count, second1.mode_change_count),
            (3, 3)
        );
        assert_eq!(handle.mode_change_count(), 3);
        let state1 = handle.second_screen_state().unwrap();
        assert_eq!((state1.mode_change_count, state1.frame_mode_epoch), (3, 3));
        assert_eq!(pixels0_after, pixels0);
        assert_eq!(pixels1_after, pixels1);
        assert_eq!(
            probe.report().retired,
            number(&manifest, "expected_retired")
        );
    }

    #[test]
    fn guest_preserves_disabled_second_screen_after_host_reset() {
        use crate::physical_memory::GuestPhysicalAddress;
        let manifest: Value = serde_json::from_str(RESET_DISABLED_MANIFEST).unwrap();
        assert_eq!(manifest["image_sha256"], hex(&sha256(RESET_DISABLED_IMAGE)));
        let mut probe =
            load_stage10_display_probe_with_second_screen(RESET_DISABLED_IMAGE, true).unwrap();
        assert_eq!(
            probe.step(73_297).unwrap().outcome,
            Stage10ProbeOutcome::BudgetExhausted
        );
        let (first0, pixels0) = probe.read_frame().unwrap();
        let (first1, pixels1) = probe.read_second_frame().unwrap();
        assert_eq!((first0.generation, first1.generation), (1, 1));
        assert_eq!(pixels0, REFERENCE);
        assert_eq!(pixels1, SECOND_REFERENCE);
        probe.step(3).unwrap();
        assert_eq!(probe.board.state().gpr[Register::R15 as usize], 4);
        assert!(probe.display().second_screen_state().unwrap().disabled);
        assert_eq!(
            probe.read_second_frame().unwrap_err(),
            DisplayReadError::NoActiveMode
        );
        let handle = probe.display();
        handle.reset();
        assert_eq!(
            probe.read_frame().unwrap_err(),
            DisplayReadError::NoActiveMode
        );
        assert_eq!(handle.frame_generation(), 1);
        let state = handle.second_screen_state().unwrap();
        assert!(!state.disabled);
        assert_eq!(state.generation, 1);
        assert_eq!(
            probe.read_second_frame().unwrap_err(),
            DisplayReadError::NoActiveMode
        );
        let mut backing = vec![0; pixels1.len()];
        probe
            .bus()
            .read_framebuffer_bytes(GuestPhysicalAddress::new(0xF400_0000), &mut backing)
            .unwrap();
        assert_eq!(backing, pixels1);
        probe.step(13).unwrap();
        for reg in [
            Register::Rbx,
            Register::R12,
            Register::R10,
            Register::R11,
            Register::R14,
            Register::R8,
            Register::R9,
        ] {
            assert_eq!(
                probe.board.state().gpr[reg as usize],
                0,
                "guest reset read: {reg:?}"
            );
        }
        assert_eq!(probe.board.state().gpr[Register::R15 as usize], 1);
        assert_eq!(
            probe.step(200_000).unwrap().outcome,
            Stage10ProbeOutcome::Halted
        );
        assert_eq!(probe.board.state().gpr[Register::R8 as usize], 4);
        assert_eq!(probe.board.state().gpr[Register::R9 as usize], 0x50004);
        let state = handle.second_screen_state().unwrap();
        assert!(state.disabled);
        assert_eq!(state.generation, 1);
        assert_eq!(
            probe.read_second_frame().unwrap_err(),
            DisplayReadError::NoActiveMode
        );
        probe
            .bus()
            .read_framebuffer_bytes(GuestPhysicalAddress::new(0xF400_0000), &mut backing)
            .unwrap();
        assert_eq!(backing, pixels1);
        let (second0, pixels0_after) = probe.read_frame().unwrap();
        assert_eq!(second0.generation, 2);
        assert_eq!(pixels0_after, pixels0);
        assert_eq!(
            probe.report().retired,
            number(&manifest, "expected_retired")
        );
    }

    fn number(manifest: &Value, key: &str) -> u64 {
        manifest[key].as_u64().unwrap()
    }

    #[test]
    fn stage10_display_probe_fixture_matches_its_manifest() {
        let manifest = manifest();
        assert_eq!(number(&manifest, "image_bytes"), IMAGE.len() as u64);
        assert_eq!(
            manifest["image_sha256"].as_str().unwrap(),
            hex(&sha256(IMAGE))
        );
        assert_eq!(
            manifest["expected_frame_sha256"].as_str().unwrap(),
            hex(&sha256(REFERENCE))
        );
        assert_eq!(number(&manifest, "frame_bytes"), REFERENCE.len() as u64);
    }

    #[test]
    fn stage10_display_probe_draws_the_manifest_frame() {
        let manifest = manifest();
        let mut probe = load_stage10_display_probe(IMAGE).unwrap();
        let step = probe.step(number(&manifest, "instruction_budget")).unwrap();
        assert_eq!(step.outcome, Stage10ProbeOutcome::Halted, "{step:?}");
        assert_eq!(step.retired, number(&manifest, "expected_retired"));
        let report = probe.report();
        assert_eq!(report.outcome, Some(Stage10ProbeOutcome::Halted));
        assert_eq!(
            u64::from(report.status_after_commit.unwrap()),
            number(&manifest, "expected_status_after_commit")
        );
        assert_eq!(
            u64::from(report.status_after_frame.unwrap()),
            number(&manifest, "expected_status_after_frame")
        );
        assert_eq!(report.generation, number(&manifest, "expected_generation"));
        assert_eq!(report.mode.width as u64, number(&manifest, "width"));
        assert_eq!(report.mode.height as u64, number(&manifest, "height"));
        assert_eq!(report.mode.stride as u64, number(&manifest, "stride"));
        assert_eq!(report.mode.format as u64, number(&manifest, "format"));
        assert_eq!(
            report.frame_sha256_hex().unwrap(),
            manifest["expected_frame_sha256"].as_str().unwrap()
        );
        let (info, frame) = probe.read_frame().unwrap();
        assert_eq!(info.generation, 1);
        assert_eq!(
            frame, REFERENCE,
            "the guest frame is the reference, byte for byte"
        );
    }

    #[test]
    fn stage10_display_probe_resumes_across_small_quanta() {
        let manifest = manifest();
        let mut probe = load_stage10_display_probe(IMAGE).unwrap();
        let mut total = 0;
        let mut steps = 0;
        loop {
            let step = probe.step(1000).unwrap();
            total += step.retired;
            steps += 1;
            assert!(steps < 1000, "the probe must reach HLT");
            if step.outcome == Stage10ProbeOutcome::Halted {
                break;
            }
            assert_eq!(step.outcome, Stage10ProbeOutcome::BudgetExhausted);
            assert!(step.retired <= 1000);
        }
        assert!(steps > 1);
        assert_eq!(total, number(&manifest, "expected_retired"));
        assert_eq!(
            probe.report().frame_sha256_hex().unwrap(),
            manifest["expected_frame_sha256"].as_str().unwrap()
        );
        // HLT is final: nothing more is executed.
        let again = probe.step(1000).unwrap();
        assert_eq!(again.outcome, Stage10ProbeOutcome::Halted);
        assert_eq!(again.retired, 0);
    }

    #[test]
    fn stage10_display_probe_budget_exhausted_has_no_frame_yet() {
        let mut probe = load_stage10_display_probe(IMAGE).unwrap();
        let step = probe.step(50).unwrap();
        assert_eq!(step.outcome, Stage10ProbeOutcome::BudgetExhausted);
        assert_eq!(step.retired, 50);
        let report = probe.report();
        assert_eq!(report.outcome, None);
        assert_eq!(report.generation, 0);
        assert_eq!(report.status_after_commit, None);
        assert_eq!(report.status_after_frame, None);
        assert_eq!(report.frame_sha256, None);
        assert!(report.frame_error.is_some());
        let zero = probe.step(0).unwrap();
        assert_eq!(zero.outcome, Stage10ProbeOutcome::BudgetExhausted);
        assert_eq!(zero.retired, 0);
    }

    #[test]
    fn stage10_display_probe_can_move_between_threads() {
        // od-host keeps the probe inside a session that is dropped on any thread.
        fn assert_send<T: Send>() {}
        assert_send::<LoadedStage10DisplayProbe>();
    }

    #[test]
    fn stage10_display_probe_refuses_bad_images() {
        let too_large = vec![0u8; FIRMWARE_IMAGE_BYTES + 1];
        assert!(matches!(
            load_stage10_display_probe(&too_large),
            Err(Stage10DisplayProbeError::ImageTooLarge { actual }) if actual == FIRMWARE_IMAGE_BYTES + 1
        ));
        let mut corrupt = IMAGE.to_vec();
        corrupt[0x41] ^= 0xFF;
        assert!(matches!(
            load_stage10_display_probe(&corrupt),
            Err(Stage10DisplayProbeError::Board(
                FirmwareBoardError::ImageCrc { .. }
            ))
        ));
    }

    #[test]
    fn stage10_display_probe_stops_on_an_unsupported_access() {
        // Break the display register base: the store goes to unmapped physical memory.
        let mut image = IMAGE.to_vec();
        image[0x44] = 0xFD; // mov esi, 0xFD000000
        // Recompute the CRC over the padded image.
        image[0x30..0x34].fill(0);
        let mut padded = image.clone();
        padded.resize(FIRMWARE_IMAGE_BYTES, 0);
        let crc = crate::crc32::crc32_ieee(&[&padded[..]]);
        image[0x30..0x34].copy_from_slice(&crc.to_le_bytes());
        let mut probe = load_stage10_display_probe(&image).unwrap();
        let step = probe.step(1000).unwrap();
        assert_eq!(step.outcome, Stage10ProbeOutcome::Failed, "{step:?}");
        assert!(step.failure.is_some());
        assert_eq!(probe.display().frame_generation(), 0);
        let again = probe.step(1000).unwrap();
        assert_eq!(again.outcome, Stage10ProbeOutcome::Failed);
        assert_eq!(again.retired, 0);
    }
}
