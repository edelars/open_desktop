//! Private S10B ODFT owner entry points.
//!
//! The opaque pointer is only valid for the single trusted Swift caller that
//! receives it from `display_begin_v1`. Calls must be serialized. The caller
//! must initialize `OdDisplayFrameInfo.abi_version` and `struct_size`, and pass
//! live, writable, correctly sized, non-overlapping buffers. It must
//! call destroy exactly once. A forged, stale, concurrently used, or double
//! destroyed pointer cannot be validated by a C ABI and is outside this
//! private lab contract.

use super::{
    ACTION_ACK, ACTION_OPEN, ACTION_SUBMIT, MAGIC, MetalContext, MetalFacts, REG_A, REG_ACK_ID,
    REG_ACTION, REG_B, REG_BYTES, REG_C, REG_EPOCH, REG_EXPECT, REG_FENCE, REG_GPA_HI, REG_GPA_LO,
    REG_ID, REG_LAST, REG_MAGIC, REG_OBJECT, REG_OP, REG_RESULT, REG_SELECT, REG_SLOT, REG_STATUS,
    REG_VERSION, process_work,
};
use crate::display::{
    ABI_VERSION, MODE_FLAG_ACTIVE, MODE_FLAG_HAS_FRAME, OdDisplayFrameInfo, OdDisplayMode,
    STATUS_ABI_MISMATCH, STATUS_BUFFER_LENGTH, STATUS_INTERNAL_ERROR, STATUS_INVALID_ARGUMENT,
    STATUS_MEMORY_ERROR,
};
use od_machine::graphics_lab::{
    GraphicsSlotState, GraphicsStatus, GraphicsWork, GraphicsWorkKey, LAB_BASE, VERSION,
};
use od_machine::{AccessWidth, DISPLAY_FORMAT_BGRX8888, DisplayMode, GuestPhysicalAddress};
use std::io::Write;
use std::mem::size_of;
use std::ptr;
use std::time::Instant;

const CLEAR_NAVY_RGBA: u32 = 0xff70_1919;
const STATUS_INTERNAL_ERROR_I32: i32 = STATUS_INTERNAL_ERROR as i32;
const STATUS_INVALID_ARGUMENT_I32: i32 = STATUS_INVALID_ARGUMENT as i32;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct OdGraphicsLabTraceV1 {
    pub scene: u32,
    pub epoch: u32,
    pub draw_fence: u32,
    pub present_fence: u32,
    pub event_value: u64,
}

struct NativeMetal(*mut MetalContext);

impl NativeMetal {
    fn create() -> Result<Self, i32> {
        let mut context = ptr::null_mut();
        let status = unsafe { super::od_graphics_lab_metal_create(&mut context) };
        if status == 0 && !context.is_null() {
            Ok(Self(context))
        } else {
            Err(if status == 0 {
                STATUS_INTERNAL_ERROR_I32
            } else {
                status
            })
        }
    }
}

impl Drop for NativeMetal {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { super::od_graphics_lab_metal_destroy(self.0) };
            self.0 = ptr::null_mut();
        }
    }
}

struct Owner {
    lab: super::display::DisplayGraphicsLab,
    mode: DisplayMode,
    mode_revision: u64,
    trace: OdGraphicsLabTraceV1,
    frame: od_machine::FrameInfo,
    read_done: bool,
}

struct SubmittedWork {
    work: GraphicsWork,
    submitted_at: Instant,
}

#[cfg(od_graphics_lab_ddi)]
fn valid_guest_ddi_report(
    report: &super::display::d3d11_guest::GuestReport,
    recovered: bool,
) -> bool {
    use super::display::d3d11_guest::WorkKind as K;
    const NORMAL: [K; 12] = [
        K::Target,
        K::Vertices,
        K::VertexShader,
        K::PixelShader,
        K::Clear,
        K::Present,
        K::Draw,
        K::Present,
        K::Destroy,
        K::DestroyInput,
        K::DestroyInput,
        K::DestroyInput,
    ];
    if report.work.len() != if recovered { 20 } else { 13 } {
        return false;
    }
    let Some(frame) = report.frame.as_ref() else {
        return false;
    };
    let valid_segment = |segment: &[super::display::d3d11_guest::WorkResult], expected: &[K]| {
        segment.len() == expected.len()
            && segment
                .iter()
                .zip(expected)
                .enumerate()
                .all(|(i, (work, kind))| {
                    work.kind == *kind
                        && work.status == 0
                        && work.fence == i as u32 + 1
                        && (!matches!(work.kind, K::Target | K::Clear | K::Draw | K::Present)
                            || work.event_value == u64::from(work.fence))
                })
    };
    let normal_start = if recovered { 7 } else { 0 };
    let normal = &report.work[normal_start..normal_start + 12];
    let pre_reset_ok = valid_segment(normal, &NORMAL);
    let reset = if recovered {
        &report.work[19]
    } else {
        &report.work[12]
    };
    let reset_ok = reset.kind == K::Reset && reset.status == 0 && reset.fence == 0;
    let recovery_prefix_ok = if recovered {
        valid_segment(&report.work[..6], &NORMAL[..6])
            && report.work[6].kind == K::Reset
            && report.work[6].status == 0
            && report.work[6].fence == 0
    } else {
        true
    };
    report.hlt_status == 0
        && report.mode.width == 800
        && report.mode.height == 600
        && report.mode.stride == 3200
        && report.mode.format == DISPLAY_FORMAT_BGRX8888
        && report.mode_revision == 1
        && frame.generation == 2
        && frame.mode_change_count == 1
        && report.present_epoch == if recovered { 2 } else { 1 }
        && report.draw_fence == 7
        && report.present_fence == 8
        && report.event_value == 8
        && report.reset_epoch == if recovered { 3 } else { 2 }
        && report.display_doorbells == 2
        && report.frame_generation == 2
        && report.stale_present_rejected == recovered
        && pre_reset_ok
        && reset_ok
        && recovery_prefix_ok
}

/// Opaque owner returned to the private Swift ODFT caller.
#[repr(C)]
pub struct OdGraphicsLabDisplay {
    owner: Owner,
}

impl Owner {
    fn begin(scene: u32) -> Result<Self, i32> {
        Self::begin_inner(scene, None)
    }

    fn begin_gated(scene: u32, gate_fd: i32) -> Result<Self, i32> {
        Self::begin_inner(scene, Some(gate_fd))
    }

    fn begin_inner(scene: u32, gate_fd: Option<i32>) -> Result<Self, i32> {
        #[cfg(od_graphics_lab_ddi)]
        if matches!(scene, 8 | 9) {
            if gate_fd.is_some() {
                return Err(STATUS_INVALID_ARGUMENT_I32);
            }
            let recovered = scene == 9;
            let image = include_bytes!(concat!(env!("OUT_DIR"), "/od3d11_guest.bin"));
            let report = if recovered {
                super::display::d3d11_guest::execute_pci_recovery(
                    image,
                    od_machine::graphics_lab::pci::DEFAULT_BAR as u32,
                    [1, 0, 1, 1],
                    false,
                )
            } else {
                super::display::d3d11_guest::execute(image, false, false)
            }
            .map_err(|_| STATUS_INTERNAL_ERROR_I32)?;
            if !valid_guest_ddi_report(&report, recovered) {
                return Err(STATUS_INTERNAL_ERROR_I32);
            }
            let frame = report.frame.ok_or(STATUS_INTERNAL_ERROR_I32)?;
            use std::io::Write as _;
            writeln!(
                std::io::stderr().lock(),
                "OD_GRAPHICS_DDI scene={} epoch={} draw_fence={} present_fence={} event_value={} generation={} mode_change_count={} hlt_status={} steps={} commands={} publications={} reset_epoch={}{}",
                scene, report.present_epoch, report.draw_fence, report.present_fence,
                report.event_value, report.frame_generation, report.mode_revision,
                report.hlt_status, report.steps,
                report.work.iter().filter(|work| work.kind != super::display::d3d11_guest::WorkKind::Reset).count(),
                report.display_doorbells, report.reset_epoch,
                if recovered { format!(" stale_present_rejected={}", u8::from(report.stale_present_rejected)) } else { String::new() }
            ).map_err(|_| STATUS_INTERNAL_ERROR_I32)?;
            return Ok(Self {
                lab: report.lab,
                mode: report.mode,
                mode_revision: report.mode_revision,
                trace: OdGraphicsLabTraceV1 {
                    scene,
                    epoch: report.present_epoch,
                    draw_fence: report.draw_fence,
                    present_fence: report.present_fence,
                    event_value: report.event_value,
                },
                frame,
                read_done: false,
            });
        }
        #[cfg(not(od_graphics_lab_ddi))]
        if !(1..=7).contains(&scene) {
            return Err(STATUS_INVALID_ARGUMENT_I32);
        }
        #[cfg(od_graphics_lab_ddi)]
        if !(1..=9).contains(&scene) {
            return Err(STATUS_INVALID_ARGUMENT_I32);
        }
        let clock_origin = Instant::now();
        let mut lab = if scene == 1 {
            super::display::DisplayGraphicsLab::new(0x0040_0000)
        } else {
            super::display::DisplayGraphicsLab::new_programmable(0x0040_0000)
        }
        .map_err(|_| STATUS_INTERNAL_ERROR_I32)?;
        let metal = NativeMetal::create()?;
        if scene >= 3 {
            lab.graphics.set_backend_ready(true);
            let (guest_scene, clear, variant) = match scene {
                3 => (
                    1,
                    CLEAR_NAVY_RGBA,
                    super::display::client::ClientVariant::Standard,
                ),
                4 => (
                    2,
                    CLEAR_NAVY_RGBA,
                    super::display::client::ClientVariant::Standard,
                ),
                5 => (
                    1,
                    0xffd0_7a28,
                    super::display::client::ClientVariant::AlternateClearA,
                ),
                6 => (
                    2,
                    CLEAR_NAVY_RGBA,
                    super::display::client::ClientVariant::RedPixelB,
                ),
                7 => (
                    2,
                    CLEAR_NAVY_RGBA,
                    super::display::client::ClientVariant::ReversedVerticesB,
                ),
                _ => unreachable!("validated x86 selector"),
            };
            let report = if let Some(gate_fd) = gate_fd {
                let mut wait = |deadline| wait_for_gate(gate_fd, scene, deadline);
                super::display::client::run_variant_with_gate(
                    &mut lab,
                    metal.0,
                    guest_scene,
                    clear,
                    variant,
                    &mut wait,
                )
                .map_err(|_| STATUS_INTERNAL_ERROR_I32)?
            } else {
                super::display::client::run_variant(&mut lab, metal.0, guest_scene, clear, variant)
                    .map_err(|_| STATUS_INTERNAL_ERROR_I32)?
            };
            let expected_draw_fence = if guest_scene == 1 { 0 } else { 6 };
            let expected_present_fence = if guest_scene == 1 { 3 } else { 7 };
            let expected_input_mask = if guest_scene == 1 { 0 } else { 7 };
            let expected_draw_inputs = if guest_scene == 1 {
                None
            } else {
                Some([3, 4, 5])
            };
            if report.scene != guest_scene
                || report.guest_clear_rgba != Some(clear)
                || report.guest_input_submit_mask != expected_input_mask
                || report.guest_draw_inputs != expected_draw_inputs
                || report.guest_draw_submits != u32::from(guest_scene == 2)
                || report.guest_draw_event != u64::from(expected_draw_fence)
                || report.epoch != 1
                || report.draw_fence != expected_draw_fence
                || report.present_fence != expected_present_fence
                || report.event_value != u64::from(expected_present_fence)
                || report.frame.generation != 1
                || report.mode != report.frame.mode
                || report.mode_revision != 1
                || report.frame.mode_change_count != 1
                || report.hlt_status != 0
                || report.steps == 0
                || report.rep_continuations == 0
                || report.memory_operations / 2 < report.framebuffer_words
                || report.framebuffer_words != 480_000
                || !report.ack_visible
            {
                return Err(STATUS_INTERNAL_ERROR_I32);
            }
            if gate_fd.is_some() {
                if report.guest_clear_event != 2 {
                    return Err(STATUS_INTERNAL_ERROR_I32);
                }
                writeln!(
                    std::io::stderr().lock(),
                    "OD_GRAPHICS_CONTINUED pid={} scene={} epoch=1 clear_event=2 draw_event={} present_event={} generation=1",
                    std::process::id(),
                    scene,
                    report.guest_draw_event,
                    report.event_value,
                )
                .map_err(|_| STATUS_INTERNAL_ERROR_I32)?;
            }
            let draw_inputs = report.guest_draw_inputs.unwrap_or([0; 3]);
            let variant_trace = if scene >= 5 {
                format!(
                    " guest_clear_rgba={} guest_input_submit_mask={} guest_draw_submits={} guest_draw_input0={} guest_draw_input1={} guest_draw_input2={} guest_draw_event={}",
                    report.guest_clear_rgba.unwrap_or(0),
                    report.guest_input_submit_mask,
                    report.guest_draw_submits,
                    draw_inputs[0],
                    draw_inputs[1],
                    draw_inputs[2],
                    report.guest_draw_event,
                )
            } else {
                String::new()
            };
            writeln!(
                std::io::stderr().lock(),
                "OD_GRAPHICS_X86 scene={scene} guest_scene={} epoch={} present_fence={} generation={} mode_change_count={} hlt_status={} steps={} rep_continuations={} framebuffer_words={}{}",
                report.scene,
                report.epoch,
                report.present_fence,
                report.frame.generation,
                report.mode_revision,
                report.hlt_status,
                report.steps,
                report.rep_continuations,
                report.framebuffer_words,
                variant_trace,
            )
            .map_err(|_| STATUS_INTERNAL_ERROR_I32)?;
            return Ok(Self {
                lab,
                mode: report.mode,
                mode_revision: report.mode_revision,
                trace: OdGraphicsLabTraceV1 {
                    scene,
                    epoch: report.epoch,
                    draw_fence: report.draw_fence,
                    present_fence: report.present_fence,
                    event_value: report.event_value,
                },
                frame: report.frame,
                read_done: false,
            });
        }
        let mode = DisplayMode {
            width: 800,
            height: 600,
            stride: 3200,
            format: DISPLAY_FORMAT_BGRX8888,
        };
        let mode_revision = lab.set_mode(mode).map_err(|_| STATUS_INTERNAL_ERROR_I32)?;
        lab.graphics.set_backend_ready(true);
        open(&mut lab)?;
        let target = submit(&mut lab, 1, 1, 1, [800, 600, 0], 0, 0, clock_origin)?;
        run_work(&mut lab, &metal, &target, clock_origin)?;
        acknowledge(&mut lab, target.work.key, clock_origin)?;

        let clear = submit(
            &mut lab,
            2,
            5,
            1,
            [CLEAR_NAVY_RGBA, 0, 0],
            0,
            0,
            clock_origin,
        )?;
        let clear_facts = run_work(&mut lab, &metal, &clear, clock_origin)?;
        if clear_facts.event_value != u64::from(clear.work.key.fence) {
            return Err(STATUS_INTERNAL_ERROR_I32);
        }
        acknowledge(&mut lab, clear.work.key, clock_origin)?;

        let mut draw_fence = 0;
        if scene == 2 {
            let vertices = super::shader::packed_vertices([
                [0.0, 0.5, 0.0],
                [0.5, -0.5, 0.0],
                [-0.5, -0.5, 0.0],
            ]);
            let vertex_shader = super::shader::vertex_program();
            let pixel_shader = super::shader::fragment_program([1, 1, 0, 1]);
            for (fence, op, object, gpa, bytes) in [
                (3, 2, 3, 0x20_000, vertices.as_slice()),
                (4, 3, 4, 0x21_000, vertex_shader.as_slice()),
                (5, 4, 5, 0x22_000, pixel_shader.as_slice()),
            ] {
                write_ram(&mut lab, gpa, bytes)?;
                let input = submit(
                    &mut lab,
                    fence,
                    op,
                    object,
                    [0; 3],
                    gpa,
                    bytes.len() as u32,
                    clock_origin,
                )?;
                run_work(&mut lab, &metal, &input, clock_origin)?;
                acknowledge(&mut lab, input.work.key, clock_origin)?;
            }
            let draw = submit(&mut lab, 6, 6, 1, [3, 4, 5], 0, 0, clock_origin)?;
            let facts = run_work(&mut lab, &metal, &draw, clock_origin)?;
            if facts.event_value != 6 {
                return Err(STATUS_INTERNAL_ERROR_I32);
            }
            draw_fence = draw.work.key.fence;
            acknowledge(&mut lab, draw.work.key, clock_origin)?;
        }

        let present_fence = if scene == 1 { 3 } else { 7 };
        let present = submit(&mut lab, present_fence, 7, 1, [0; 3], 0, 0, clock_origin)?;
        let facts = run_work(&mut lab, &metal, &present, clock_origin)?;
        if facts.event_value != u64::from(present_fence) {
            return Err(STATUS_INTERNAL_ERROR_I32);
        }
        let frame = lab
            .publish_present(&present.work, mode, mode_revision)
            .map_err(|_| STATUS_INTERNAL_ERROR_I32)?;
        acknowledge(&mut lab, present.work.key, clock_origin)?;
        if scene == 2 {
            for (fence, object) in [(8, 3), (9, 4), (10, 5)] {
                let destroy = submit(&mut lab, fence, 8, object, [0; 3], 0, 0, clock_origin)?;
                run_work(&mut lab, &metal, &destroy, clock_origin)?;
                acknowledge(&mut lab, destroy.work.key, clock_origin)?;
            }
        }
        let destroy_target_fence = if scene == 1 { 4 } else { 11 };
        let destroy_target = submit(
            &mut lab,
            destroy_target_fence,
            8,
            1,
            [0; 3],
            0,
            0,
            clock_origin,
        )?;
        run_work(&mut lab, &metal, &destroy_target, clock_origin)?;
        acknowledge(&mut lab, destroy_target.work.key, clock_origin)?;
        Ok(Self {
            lab,
            mode,
            mode_revision,
            trace: OdGraphicsLabTraceV1 {
                scene,
                epoch: present.work.key.epoch,
                draw_fence,
                present_fence,
                event_value: facts.event_value,
            },
            frame,
            read_done: false,
        })
    }

    fn read(&mut self, output: &mut [u8]) -> Result<OdDisplayFrameInfo, u32> {
        let frame = self
            .lab
            .display
            .read_frame_into(&self.lab.bus, output)
            .map_err(|_| STATUS_MEMORY_ERROR)?;
        if frame != self.frame {
            return Err(STATUS_INTERNAL_ERROR as u32);
        }
        self.read_done = true;
        Ok(OdDisplayFrameInfo {
            abi_version: ABI_VERSION,
            struct_size: size_of::<OdDisplayFrameInfo>() as u32,
            width: frame.mode.width,
            height: frame.mode.height,
            stride: frame.mode.stride,
            format: frame.mode.format,
            reserved0: 0,
            reserved1: 0,
            generation: frame.generation,
            mode_change_count: frame.mode_change_count,
        })
    }
}

fn write_reg(
    lab: &mut super::display::DisplayGraphicsLab,
    offset: u64,
    value: u32,
) -> Result<(), i32> {
    lab.bus
        .write_physical(
            GuestPhysicalAddress::new(LAB_BASE + offset),
            AccessWidth::Dword,
            u64::from(value),
            |_| {},
        )
        .map(|_| ())
        .map_err(|_| STATUS_INTERNAL_ERROR_I32)
}

fn read_reg(lab: &mut super::display::DisplayGraphicsLab, offset: u64) -> Result<u32, i32> {
    lab.bus
        .read_physical(
            GuestPhysicalAddress::new(LAB_BASE + offset),
            AccessWidth::Dword,
        )
        .map(|value| value as u32)
        .map_err(|_| STATUS_INTERNAL_ERROR_I32)
}

fn open(lab: &mut super::display::DisplayGraphicsLab) -> Result<(), i32> {
    if read_reg(lab, REG_MAGIC)? != MAGIC || read_reg(lab, REG_VERSION)? != VERSION {
        return Err(STATUS_INTERNAL_ERROR_I32);
    }
    write_reg(lab, REG_SELECT, VERSION)?;
    write_reg(lab, REG_EXPECT, 1)?;
    write_reg(lab, REG_ACTION, ACTION_OPEN)?;
    if read_reg(lab, REG_RESULT)? == 0 {
        Ok(())
    } else {
        Err(STATUS_INTERNAL_ERROR_I32)
    }
}

fn submit(
    lab: &mut super::display::DisplayGraphicsLab,
    fence: u32,
    opcode: u32,
    object: u32,
    args: [u32; 3],
    gpa: u64,
    bytes: u32,
    clock_origin: Instant,
) -> Result<SubmittedWork, i32> {
    let epoch = read_reg(lab, REG_EPOCH)?;
    for (offset, value) in [
        (REG_ID, fence),
        (REG_OP, opcode),
        (REG_OBJECT, object),
        (REG_A, args[0]),
        (REG_B, args[1]),
        (REG_C, args[2]),
        (REG_GPA_LO, gpa as u32),
        (REG_GPA_HI, (gpa >> 32) as u32),
        (REG_BYTES, bytes),
        (REG_EXPECT, epoch),
    ] {
        write_reg(lab, offset, value)?;
    }
    tick(lab, clock_origin)?;
    let submitted_at = Instant::now();
    write_reg(lab, REG_ACTION, ACTION_SUBMIT)?;
    if read_reg(lab, REG_RESULT)? != 0 {
        return Err(STATUS_INTERNAL_ERROR_I32);
    }
    tick(lab, clock_origin)?;
    if read_reg(lab, REG_SLOT)? != GraphicsSlotState::Pending as u32 {
        return Err(STATUS_INTERNAL_ERROR_I32);
    }
    let work = lab.graphics.take_work().ok_or(STATUS_INTERNAL_ERROR_I32)?;
    if work.key.instance_id != lab.graphics.instance_id()
        || work.key.epoch != epoch
        || work.key.fence != fence
    {
        return Err(STATUS_INTERNAL_ERROR_I32);
    }
    Ok(SubmittedWork { work, submitted_at })
}

fn acknowledge(
    lab: &mut super::display::DisplayGraphicsLab,
    key: GraphicsWorkKey,
    clock_origin: Instant,
) -> Result<(), i32> {
    if read_reg(lab, REG_EPOCH)? != key.epoch
        || read_reg(lab, REG_SLOT)? != GraphicsSlotState::Done as u32
        || read_reg(lab, REG_FENCE)? != key.fence
        || read_reg(lab, REG_STATUS)? != GraphicsStatus::Ok as u32
    {
        return Err(STATUS_INTERNAL_ERROR_I32);
    }
    tick(lab, clock_origin)?;
    write_reg(lab, REG_ACK_ID, key.fence)?;
    write_reg(lab, REG_EXPECT, key.epoch)?;
    write_reg(lab, REG_ACTION, ACTION_ACK)?;
    if read_reg(lab, REG_RESULT)? == 0 && read_reg(lab, REG_LAST)? == key.fence {
        Ok(())
    } else {
        Err(STATUS_INTERNAL_ERROR_I32)
    }
}

fn run_work(
    lab: &mut super::display::DisplayGraphicsLab,
    metal: &NativeMetal,
    submitted: &SubmittedWork,
    clock_origin: Instant,
) -> Result<MetalFacts, i32> {
    let work = &submitted.work;
    if work.key.instance_id != lab.graphics.instance_id()
        || read_reg(lab, REG_SLOT)? != GraphicsSlotState::Pending as u32
        || read_reg(lab, REG_EPOCH)? != work.key.epoch
        || read_reg(lab, REG_FENCE)? != work.key.fence
    {
        return Err(STATUS_INTERNAL_ERROR_I32);
    }
    let (completion, facts) = process_work(work, metal.0, submitted.submitted_at)?;
    tick(lab, clock_origin)?;
    let status = completion.status;
    if !lab.graphics.complete(work.key, completion) {
        return Err(STATUS_INTERNAL_ERROR_I32);
    }
    if status != GraphicsStatus::Ok
        || read_reg(lab, REG_EPOCH)? != work.key.epoch
        || read_reg(lab, REG_SLOT)? != GraphicsSlotState::Done as u32
        || read_reg(lab, REG_FENCE)? != work.key.fence
        || read_reg(lab, REG_STATUS)? != GraphicsStatus::Ok as u32
    {
        return Err(STATUS_INTERNAL_ERROR_I32);
    }
    Ok(facts)
}

fn tick(lab: &super::display::DisplayGraphicsLab, clock_origin: Instant) -> Result<(), i32> {
    lab.graphics
        .tick_to(super::elapsed_ms(clock_origin))
        .map_err(|_| STATUS_INTERNAL_ERROR_I32)
}

fn write_ram(
    lab: &mut super::display::DisplayGraphicsLab,
    gpa: u64,
    bytes: &[u8],
) -> Result<(), i32> {
    if bytes.len() % 4 != 0 {
        return Err(STATUS_INVALID_ARGUMENT_I32);
    }
    for (index, word) in bytes.chunks_exact(4).enumerate() {
        let offset = u64::try_from(index).map_err(|_| STATUS_INTERNAL_ERROR_I32)? * 4;
        lab.bus
            .write_physical(
                GuestPhysicalAddress::new(gpa + offset),
                AccessWidth::Dword,
                u64::from(u32::from_le_bytes(
                    word.try_into().map_err(|_| STATUS_INTERNAL_ERROR_I32)?,
                )),
                |_| {},
            )
            .map_err(|_| STATUS_INTERNAL_ERROR_I32)?;
    }
    Ok(())
}

fn gate_error(message: impl Into<String>) -> super::display::client::ClientError {
    super::display::client::ClientError::Display(message.into())
}

fn wait_for_gate(
    gate_fd: i32,
    scene: u32,
    deadline: Instant,
) -> Result<(), super::display::client::ClientError> {
    writeln!(
        std::io::stderr().lock(),
        "OD_GRAPHICS_GATE pid={} scene={} epoch=1 target_event=1 last=1 slot=0 generation=0",
        std::process::id(),
        scene,
    )
    .map_err(|error| gate_error(error.to_string()))?;

    loop {
        let now = Instant::now();
        if now >= deadline {
            return Err(gate_error("display gate deadline expired"));
        }
        let remaining = deadline.duration_since(now);
        let timeout_ms = remaining
            .as_nanos()
            .div_ceil(1_000_000)
            .min(i32::MAX as u128) as i32;
        let mut poll_fd = libc::pollfd {
            fd: gate_fd,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: poll_fd points to one initialized pollfd for this call.
        let ready = unsafe { libc::poll(&mut poll_fd, 1, timeout_ms) };
        if ready < 0 {
            if std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return Err(gate_error("display gate poll failed"));
        }
        if ready == 0 {
            if Instant::now() >= deadline {
                return Err(gate_error("display gate deadline expired"));
            }
            continue;
        }
        if poll_fd.revents & libc::POLLNVAL != 0 || poll_fd.revents & libc::POLLERR != 0 {
            return Err(gate_error("display gate socket became invalid"));
        }
        if poll_fd.revents & (libc::POLLIN | libc::POLLHUP) == 0 {
            return Err(gate_error(
                "display gate socket reported an unsupported event",
            ));
        }
        if Instant::now() >= deadline {
            return Err(gate_error("display gate deadline expired"));
        }

        let mut byte = 0_u8;
        // SAFETY: byte is writable for one byte and the caller retains gate_fd.
        let received = unsafe {
            libc::recv(
                gate_fd,
                (&mut byte as *mut u8).cast(),
                1,
                libc::MSG_DONTWAIT,
            )
        };
        if received == 1 {
            if Instant::now() >= deadline || byte != b'G' {
                return Err(gate_error(
                    "display gate received an invalid byte or expired",
                ));
            }
            return Ok(());
        }
        if received == 0 {
            return Err(gate_error("display gate peer closed"));
        }
        let error = std::io::Error::last_os_error();
        match error.raw_os_error() {
            Some(code)
                if code == libc::EINTR || code == libc::EAGAIN || code == libc::EWOULDBLOCK =>
            {
                continue;
            }
            _ => return Err(gate_error("display gate receive failed")),
        }
    }
}

fn valid_gate_socket(gate_fd: i32) -> bool {
    let mut socket_type: libc::c_int = 0;
    let mut socket_type_len = size_of::<libc::c_int>() as libc::socklen_t;
    // SAFETY: both output pointers refer to initialized, correctly sized locals.
    let type_result = unsafe {
        libc::getsockopt(
            gate_fd,
            libc::SOL_SOCKET,
            libc::SO_TYPE,
            (&mut socket_type as *mut libc::c_int).cast(),
            &mut socket_type_len,
        )
    };
    if type_result != 0 || socket_type != libc::SOCK_STREAM {
        return false;
    }

    // SAFETY: an all-zero sockaddr_storage is a valid output buffer for getpeername.
    let mut peer: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
    let mut peer_len = size_of::<libc::sockaddr_storage>() as libc::socklen_t;
    // SAFETY: peer and peer_len provide a writable sockaddr_storage buffer.
    let peer_result = unsafe {
        libc::getpeername(
            gate_fd,
            (&mut peer as *mut libc::sockaddr_storage).cast(),
            &mut peer_len,
        )
    };
    peer_result == 0
        && peer_len >= size_of::<libc::sa_family_t>() as libc::socklen_t
        && peer.ss_family as libc::c_int == libc::AF_UNIX
}

fn overlaps<T, U>(a: *const T, b: *const U) -> bool {
    let a0 = a as usize;
    let b0 = b as usize;
    let Some(a1) = a0.checked_add(size_of::<T>()) else {
        return true;
    };
    let Some(b1) = b0.checked_add(size_of::<U>()) else {
        return true;
    };
    a0 < b1 && b0 < a1
}

fn overlaps_ranges(a: *const u8, a_len: usize, b: *const u8, b_len: usize) -> bool {
    let a0 = a as usize;
    let b0 = b as usize;
    let Some(a1) = a0.checked_add(a_len) else {
        return true;
    };
    let Some(b1) = b0.checked_add(b_len) else {
        return true;
    };
    a0 < b1 && b0 < a1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn od_graphics_lab_display_begin_v1(
    scene: u32,
    out_owner: *mut *mut OdGraphicsLabDisplay,
    out_mode: *mut OdDisplayMode,
    out_trace: *mut OdGraphicsLabTraceV1,
) -> i32 {
    // SAFETY: begin_entry validates the output pointers before writing; the
    // caller must still provide live writable buffers as required by this ABI.
    unsafe { begin_entry(scene, None, out_owner, out_mode, out_trace) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn od_graphics_lab_display_begin_gated_v1(
    scene: u32,
    gate_fd: i32,
    out_owner: *mut *mut OdGraphicsLabDisplay,
    out_mode: *mut OdDisplayMode,
    out_trace: *mut OdGraphicsLabTraceV1,
) -> i32 {
    // SAFETY: begin_entry validates the output pointers before writing; the
    // caller must still provide live writable buffers as required by this ABI.
    unsafe { begin_entry(scene, Some(gate_fd), out_owner, out_mode, out_trace) }
}

unsafe fn begin_entry(
    scene: u32,
    gate_fd: Option<i32>,
    out_owner: *mut *mut OdGraphicsLabDisplay,
    out_mode: *mut OdDisplayMode,
    out_trace: *mut OdGraphicsLabTraceV1,
) -> i32 {
    if out_owner.is_null()
        || out_mode.is_null()
        || out_trace.is_null()
        || (out_owner as usize) % std::mem::align_of::<*mut OdGraphicsLabDisplay>() != 0
        || (out_mode as usize) % std::mem::align_of::<OdDisplayMode>() != 0
        || (out_trace as usize) % std::mem::align_of::<OdGraphicsLabTraceV1>() != 0
        || overlaps(out_owner, out_mode)
        || overlaps(out_owner, out_trace)
        || overlaps(out_mode, out_trace)
    {
        return STATUS_INVALID_ARGUMENT_I32;
    }
    unsafe { out_owner.write(ptr::null_mut()) };
    let scene_valid = if cfg!(od_graphics_lab_ddi) {
        (1..=9).contains(&scene)
    } else {
        (1..=7).contains(&scene)
    };
    if !scene_valid
        || gate_fd.is_some_and(|fd| !(scene == 3 || scene == 4) || fd < 4 || !valid_gate_socket(fd))
    {
        return STATUS_INVALID_ARGUMENT_I32;
    }
    let owner = match gate_fd {
        Some(fd) => Owner::begin_gated(scene, fd),
        None => Owner::begin(scene),
    };
    let owner = match owner {
        Ok(owner) => owner,
        Err(status) => return status,
    };
    let mode = OdDisplayMode {
        abi_version: ABI_VERSION,
        struct_size: size_of::<OdDisplayMode>() as u32,
        width: owner.mode.width,
        height: owner.mode.height,
        stride: owner.mode.stride,
        format: owner.mode.format,
        flags: MODE_FLAG_ACTIVE | MODE_FLAG_HAS_FRAME,
        reserved: 0,
        generation: owner.frame.generation,
        mode_change_count: owner.mode_revision,
    };
    let trace = owner.trace;
    let boxed = Box::into_raw(Box::new(OdGraphicsLabDisplay { owner }));
    unsafe {
        out_mode.write(mode);
        out_trace.write(trace);
        out_owner.write(boxed);
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn od_graphics_lab_display_read_v1(
    owner: *mut OdGraphicsLabDisplay,
    pixels: *mut u8,
    len: usize,
    out_info: *mut OdDisplayFrameInfo,
) -> u32 {
    if owner.is_null()
        || pixels.is_null()
        || out_info.is_null()
        || (owner as usize) % std::mem::align_of::<OdGraphicsLabDisplay>() != 0
        || (out_info as usize) % std::mem::align_of::<OdDisplayFrameInfo>() != 0
    {
        return STATUS_INVALID_ARGUMENT as u32;
    }
    let owner_start = owner.cast::<u8>();
    if overlaps_ranges(
        pixels,
        len,
        out_info.cast::<u8>(),
        size_of::<OdDisplayFrameInfo>(),
    ) || overlaps_ranges(pixels, len, owner_start, size_of::<OdGraphicsLabDisplay>())
        || overlaps_ranges(
            out_info.cast(),
            size_of::<OdDisplayFrameInfo>(),
            owner_start,
            size_of::<OdGraphicsLabDisplay>(),
        )
    {
        return STATUS_INVALID_ARGUMENT as u32;
    }
    let (abi_version, struct_size) = unsafe { ((*out_info).abi_version, (*out_info).struct_size) };
    if abi_version != ABI_VERSION || struct_size as usize != size_of::<OdDisplayFrameInfo>() {
        return STATUS_ABI_MISMATCH;
    }
    let owner = unsafe { &mut (*owner).owner };
    if owner.read_done {
        return STATUS_INVALID_ARGUMENT as u32;
    }
    let needed = match usize::try_from(owner.mode.frame_bytes()) {
        Ok(needed) => needed,
        Err(_) => return STATUS_INTERNAL_ERROR as u32,
    };
    if len != needed {
        return STATUS_BUFFER_LENGTH;
    }
    let output = unsafe { std::slice::from_raw_parts_mut(pixels, len) };
    match owner.read(output) {
        Ok(info) => {
            unsafe { out_info.write(info) };
            0
        }
        Err(status) => status,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn od_graphics_lab_display_destroy_v1(owner: *mut OdGraphicsLabDisplay) {
    if !owner.is_null() {
        unsafe { drop(Box::from_raw(owner)) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gated_begin_rejects_invalid_scene_and_fd_without_panicking() {
        use std::os::fd::AsRawFd;

        let (gate, peer) = std::os::unix::net::UnixStream::pair().unwrap();
        let valid_fd = gate.as_raw_fd().max(peer.as_raw_fd());
        assert!(valid_fd >= 4);
        let mut owner = ptr::dangling_mut::<OdGraphicsLabDisplay>();
        let mut mode = std::mem::MaybeUninit::<OdDisplayMode>::uninit();
        let mut trace = std::mem::MaybeUninit::<OdGraphicsLabTraceV1>::uninit();
        unsafe {
            assert_eq!(
                od_graphics_lab_display_begin_gated_v1(
                    2,
                    valid_fd,
                    &mut owner,
                    mode.as_mut_ptr(),
                    trace.as_mut_ptr(),
                ),
                STATUS_INVALID_ARGUMENT_I32,
            );
            assert!(owner.is_null());
            owner = ptr::dangling_mut::<OdGraphicsLabDisplay>();
            assert_eq!(
                od_graphics_lab_display_begin_gated_v1(
                    8,
                    valid_fd,
                    &mut owner,
                    mode.as_mut_ptr(),
                    trace.as_mut_ptr(),
                ),
                STATUS_INVALID_ARGUMENT_I32,
            );
            assert!(owner.is_null());
            #[cfg(od_graphics_lab_ddi)]
            {
                owner = ptr::dangling_mut::<OdGraphicsLabDisplay>();
                assert_eq!(
                    od_graphics_lab_display_begin_gated_v1(
                        9,
                        valid_fd,
                        &mut owner,
                        mode.as_mut_ptr(),
                        trace.as_mut_ptr(),
                    ),
                    STATUS_INVALID_ARGUMENT_I32,
                );
                assert!(owner.is_null());
            }
            owner = ptr::dangling_mut::<OdGraphicsLabDisplay>();
            assert_eq!(
                od_graphics_lab_display_begin_gated_v1(
                    3,
                    -1,
                    &mut owner,
                    mode.as_mut_ptr(),
                    trace.as_mut_ptr(),
                ),
                STATUS_INVALID_ARGUMENT_I32,
            );
            assert!(owner.is_null());
        }
    }

    #[test]
    fn valid_gate_socket_accepts_unix_stream_socketpair() {
        use std::os::fd::AsRawFd;

        let (gate, _peer) = std::os::unix::net::UnixStream::pair().unwrap();
        assert!(valid_gate_socket(gate.as_raw_fd()));
    }

    #[test]
    fn display_gate_timeout_is_bounded() {
        use std::os::fd::AsRawFd;

        let (gate, _peer) = std::os::unix::net::UnixStream::pair().unwrap();
        let started = Instant::now();
        let result = wait_for_gate(
            gate.as_raw_fd(),
            3,
            started + std::time::Duration::from_millis(30),
        );
        let elapsed = started.elapsed();
        assert!(result.is_err());
        assert!(elapsed >= std::time::Duration::from_millis(20));
        assert!(elapsed < std::time::Duration::from_secs(1));
    }

    #[test]
    fn abi_struct_sizes_and_invalid_arguments_are_stable() {
        assert_eq!(size_of::<OdGraphicsLabTraceV1>(), 24);
        assert_eq!(size_of::<OdDisplayMode>(), 48);
        assert_eq!(size_of::<OdDisplayFrameInfo>(), 48);
        unsafe {
            assert_eq!(
                od_graphics_lab_display_begin_v1(
                    0,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut()
                ),
                STATUS_INVALID_ARGUMENT as i32
            );
            let mut owner = ptr::null_mut();
            let mut mode = std::mem::MaybeUninit::<OdDisplayMode>::uninit();
            let mut trace = std::mem::MaybeUninit::<OdGraphicsLabTraceV1>::uninit();
            assert_eq!(
                od_graphics_lab_display_begin_v1(
                    0,
                    &mut owner,
                    mode.as_mut_ptr(),
                    trace.as_mut_ptr()
                ),
                STATUS_INVALID_ARGUMENT as i32
            );
            assert!(owner.is_null());
            let invalid_scene = if cfg!(od_graphics_lab_ddi) { 10 } else { 8 };
            assert_eq!(
                od_graphics_lab_display_begin_v1(
                    invalid_scene,
                    &mut owner,
                    mode.as_mut_ptr(),
                    trace.as_mut_ptr()
                ),
                STATUS_INVALID_ARGUMENT as i32
            );
            assert!(owner.is_null());
            assert_eq!(
                od_graphics_lab_display_read_v1(
                    ptr::null_mut(),
                    ptr::null_mut(),
                    0,
                    ptr::null_mut()
                ),
                STATUS_INVALID_ARGUMENT as u32
            );
            od_graphics_lab_display_destroy_v1(ptr::null_mut());
        }
    }

    #[test]
    fn overlapping_begin_and_read_outputs_are_rejected_before_dereference() {
        let mut owner_output = std::mem::MaybeUninit::<*mut OdGraphicsLabDisplay>::uninit();
        let mut trace = std::mem::MaybeUninit::<OdGraphicsLabTraceV1>::uninit();
        let aliased_mode = owner_output.as_mut_ptr().cast::<OdDisplayMode>();
        unsafe {
            assert_eq!(
                od_graphics_lab_display_begin_v1(
                    1,
                    owner_output.as_mut_ptr(),
                    aliased_mode,
                    trace.as_mut_ptr(),
                ),
                STATUS_INVALID_ARGUMENT as i32
            );
        }

        #[repr(align(8))]
        struct Aligned([u8; 256]);
        let mut storage = Aligned([0; 256]);
        let owner = storage.0.as_mut_ptr().cast::<OdGraphicsLabDisplay>();
        let mut info = std::mem::MaybeUninit::<OdDisplayFrameInfo>::uninit();
        unsafe {
            assert_eq!(
                od_graphics_lab_display_read_v1(
                    owner,
                    storage.0.as_mut_ptr(),
                    4,
                    info.as_mut_ptr()
                ),
                STATUS_INVALID_ARGUMENT
            );
        }
    }

    #[test]
    fn real_owner_read_checks_abi_length_overlap_and_one_shot_use() {
        let mut raw_owner = ptr::null_mut();
        let mut mode_out = std::mem::MaybeUninit::<OdDisplayMode>::uninit();
        let mut trace_out = std::mem::MaybeUninit::<OdGraphicsLabTraceV1>::uninit();
        unsafe {
            assert_eq!(
                od_graphics_lab_display_begin_v1(
                    1,
                    &mut raw_owner,
                    mode_out.as_mut_ptr(),
                    trace_out.as_mut_ptr(),
                ),
                0
            );
        }
        assert!(!raw_owner.is_null());
        let mode = unsafe { mode_out.assume_init() };
        let frame_len = mode.stride as usize * mode.height as usize;
        let mut pixel_words = vec![0u64; frame_len / size_of::<u64>()];
        let pixels = pixel_words.as_mut_ptr().cast::<u8>();
        let mut short = [0u8; 8];
        let mut info = OdDisplayFrameInfo {
            abi_version: ABI_VERSION + 1,
            struct_size: size_of::<OdDisplayFrameInfo>() as u32,
            width: 0,
            height: 0,
            stride: 0,
            format: 0,
            reserved0: 0,
            reserved1: 0,
            generation: 0,
            mode_change_count: 0,
        };
        unsafe {
            assert_eq!(
                od_graphics_lab_display_read_v1(raw_owner, pixels, frame_len, &mut info,),
                STATUS_ABI_MISMATCH
            );
            info.abi_version = ABI_VERSION;
            info.struct_size = (size_of::<OdDisplayFrameInfo>() - 1) as u32;
            assert_eq!(
                od_graphics_lab_display_read_v1(raw_owner, pixels, frame_len, &mut info,),
                STATUS_ABI_MISMATCH
            );
            info.struct_size = size_of::<OdDisplayFrameInfo>() as u32;
            assert_eq!(
                od_graphics_lab_display_read_v1(
                    raw_owner,
                    short.as_mut_ptr(),
                    short.len(),
                    &mut info,
                ),
                STATUS_BUFFER_LENGTH
            );
        }

        let embedded_info = unsafe { pixels.add(64).cast::<OdDisplayFrameInfo>() };
        unsafe {
            embedded_info.write(info);
            assert_eq!(
                od_graphics_lab_display_read_v1(raw_owner, pixels, frame_len, embedded_info,),
                STATUS_INVALID_ARGUMENT
            );
        }

        unsafe {
            assert_eq!(
                od_graphics_lab_display_read_v1(raw_owner, pixels, frame_len, &mut info,),
                0
            );
            assert_eq!(info.generation, mode.generation);
            assert_eq!(info.mode_change_count, mode.mode_change_count);
            assert_eq!(
                od_graphics_lab_display_read_v1(raw_owner, pixels, frame_len, &mut info,),
                STATUS_INVALID_ARGUMENT
            );
            od_graphics_lab_display_destroy_v1(raw_owner);
        }
    }

    #[test]
    fn real_x86_guest_scenes_return_guest_frame_and_trace() {
        for (scene, draw_fence, present_fence, event_value) in [
            (3, 0, 3, 3),
            (4, 6, 7, 7),
            (5, 0, 3, 3),
            (6, 6, 7, 7),
            (7, 6, 7, 7),
        ] {
            let mut raw_owner = ptr::null_mut();
            let mut mode_out = std::mem::MaybeUninit::<OdDisplayMode>::uninit();
            let mut trace_out = std::mem::MaybeUninit::<OdGraphicsLabTraceV1>::uninit();
            let status = unsafe {
                od_graphics_lab_display_begin_v1(
                    scene,
                    &mut raw_owner,
                    mode_out.as_mut_ptr(),
                    trace_out.as_mut_ptr(),
                )
            };
            assert_eq!(status, 0, "scene {scene}");
            assert!(!raw_owner.is_null());
            let mode = unsafe { mode_out.assume_init() };
            let trace = unsafe { trace_out.assume_init() };
            assert_eq!(trace.scene, scene);
            assert_eq!(trace.epoch, 1);
            assert_eq!(trace.draw_fence, draw_fence);
            assert_eq!(trace.present_fence, present_fence);
            assert_eq!(trace.event_value, event_value);
            assert_eq!(mode.generation, 1);
            assert_eq!(mode.mode_change_count, 1);

            let frame_len = mode.stride as usize * mode.height as usize;
            let mut pixels = vec![0u8; frame_len];
            let mut info = OdDisplayFrameInfo {
                abi_version: ABI_VERSION,
                struct_size: size_of::<OdDisplayFrameInfo>() as u32,
                width: 0,
                height: 0,
                stride: 0,
                format: 0,
                reserved0: 0,
                reserved1: 0,
                generation: 0,
                mode_change_count: 0,
            };
            let read_status = unsafe {
                od_graphics_lab_display_read_v1(
                    raw_owner,
                    pixels.as_mut_ptr(),
                    pixels.len(),
                    &mut info,
                )
            };
            assert_eq!(read_status, 0, "scene {scene}");
            assert_eq!(info.generation, 1);
            assert_eq!(info.mode_change_count, 1);
            unsafe { od_graphics_lab_display_destroy_v1(raw_owner) };
        }
    }

    #[cfg(od_graphics_lab_ddi)]
    #[test]
    fn ddi_recovery_scene_returns_recovered_trace() {
        let mut owner = ptr::null_mut();
        let mut mode = std::mem::MaybeUninit::<OdDisplayMode>::uninit();
        let mut trace = std::mem::MaybeUninit::<OdGraphicsLabTraceV1>::uninit();
        let status = unsafe {
            od_graphics_lab_display_begin_v1(9, &mut owner, mode.as_mut_ptr(), trace.as_mut_ptr())
        };
        assert_eq!(status, 0);
        assert!(!owner.is_null());
        let mode = unsafe { mode.assume_init() };
        let trace = unsafe { trace.assume_init() };
        assert_eq!(trace.scene, 9);
        assert_eq!(trace.epoch, 2);
        assert_eq!(trace.draw_fence, 7);
        assert_eq!(trace.present_fence, 8);
        assert_eq!(trace.event_value, 8);
        assert_eq!(mode.generation, 2);
        assert_eq!(mode.mode_change_count, 1);
        unsafe { od_graphics_lab_display_destroy_v1(owner) };
    }
}
