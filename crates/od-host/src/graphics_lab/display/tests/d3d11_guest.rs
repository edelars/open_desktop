use super::*;
use od_machine::graphics_lab::GraphicsCompletion;
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const IMAGE_LOAD_GPA: u64 = 0x10_0000;
const GUEST_STACK: u64 = 0x7f_ffd8;
const VERTICES_GPA: u64 = 0x20_000;
const VERTEX_SHADER_GPA: u64 = 0x21_000;
const PIXEL_SHADER_GPA: u64 = 0x22_000;
const SCRATCH_GPA: u64 = 0x30_0000;
const STALE_STATUS: u32 = 0xd311_0007;
const MODE: DisplayMode = DisplayMode {
    width: 800,
    height: 600,
    stride: 3200,
    format: od_machine::DISPLAY_FORMAT_BGRX8888,
};
const STEP_LIMIT: u64 = 60_000_000;
const WALL_LIMIT: Duration = Duration::from_secs(300);

struct MetalGuard(*mut super::super::super::MetalContext);

impl Drop for MetalGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { super::super::super::od_graphics_lab_metal_destroy(self.0) };
            self.0 = std::ptr::null_mut();
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum WorkKind {
    Target,
    Clear,
    Present,
    Destroy,
    Vertices,
    VertexShader,
    PixelShader,
    Draw,
    DestroyInput,
    Reset,
}

fn work_kind(operation: &GraphicsOperation) -> WorkKind {
    match operation {
        GraphicsOperation::Target { .. } => WorkKind::Target,
        GraphicsOperation::Clear { .. } => WorkKind::Clear,
        GraphicsOperation::Present { .. } => WorkKind::Present,
        GraphicsOperation::Destroy { .. } => WorkKind::Destroy,
        GraphicsOperation::Vertices { .. } => WorkKind::Vertices,
        GraphicsOperation::VertexShader { .. } => WorkKind::VertexShader,
        GraphicsOperation::PixelShader { .. } => WorkKind::PixelShader,
        GraphicsOperation::Draw { .. } => WorkKind::Draw,
        GraphicsOperation::DestroyInput { .. } => WorkKind::DestroyInput,
        GraphicsOperation::Reset => WorkKind::Reset,
    }
}

struct GuestRun<'lab, 'expected> {
    lab: &'lab mut DisplayGraphicsLab,
    metal: *mut super::super::super::MetalContext,
    metal_owner: &'lab mut MetalGuard,
    expected_frames: &'expected [Vec<u8>; 2],
    inject_stale_on_framebuffer_copy: bool,
    reset_epoch: Option<(u32, u32)>,
    steps: u64,
    reads: u64,
    writes: u64,
    display_doorbells: u32,
    work: Vec<(u32, WorkKind, u32)>,
    frames: Vec<(u64, Vec<u8>)>,
}

struct GuestReport {
    eax: u32,
    halted: bool,
    steps: u64,
    reads: u64,
    writes: u64,
    fences: Vec<u32>,
    work: Vec<(WorkKind, u32)>,
    frames: Vec<(u64, Vec<u8>)>,
    doorbells: u32,
    reset_epoch: Option<(u32, u32)>,
    mode: DisplayMode,
    mode_revision: u64,
    frame_generation: u64,
}

struct X64GuestMemory<'a, 'lab, 'expected>(&'a mut GuestRun<'lab, 'expected>);

impl GuestMemory for X64GuestMemory<'_, '_, '_> {
    fn fetch(&mut self, address: u64, _context: AccessContext) -> Result<u8, MemoryError> {
        self.0.reads += 1;
        self.0
            .lab
            .bus
            .read_physical(GuestPhysicalAddress::new(address), AccessWidth::Byte)
            .map(|value| value as u8)
            .map_err(|error| MemoryError::Backend(format!("fetch {address:#x}: {error:?}")))
    }

    fn read(
        &mut self,
        address: u64,
        _context: AccessContext,
        destination: &mut [u8],
    ) -> Result<(), MemoryError> {
        self.0.reads += 1;
        if destination.len() == 16 {
            self.vector_access_is_ram(address, 16)?;
            for half in 0..2 {
                let value = self
                    .0
                    .lab
                    .bus
                    .read_physical(
                        GuestPhysicalAddress::new(address + (half * 8) as u64),
                        AccessWidth::Qword,
                    )
                    .map_err(|error| {
                        MemoryError::Backend(format!("xmm read {address:#x}: {error:?}"))
                    })?;
                destination[half * 8..half * 8 + 8].copy_from_slice(&value.to_le_bytes());
            }
            return Ok(());
        }
        let width = access_width(destination.len())?;
        let value = self
            .0
            .lab
            .bus
            .read_physical(GuestPhysicalAddress::new(address), width)
            .map_err(|error| MemoryError::Backend(format!("read {address:#x}: {error:?}")))?;
        destination.copy_from_slice(&value.to_le_bytes()[..destination.len()]);
        Ok(())
    }

    fn write(
        &mut self,
        address: u64,
        _context: AccessContext,
        source: &[u8],
    ) -> Result<(), MemoryError> {
        self.0.writes += 1;
        if source.len() == 16 {
            self.vector_access_is_ram(address, 16)?;
            for half in 0..2 {
                let value = u64::from_le_bytes(source[half * 8..half * 8 + 8].try_into().unwrap());
                self.0
                    .lab
                    .bus
                    .write_physical(
                        GuestPhysicalAddress::new(address + (half * 8) as u64),
                        AccessWidth::Qword,
                        value,
                        |_| {},
                    )
                    .map_err(|error| {
                        MemoryError::Backend(format!("xmm write {address:#x}: {error:?}"))
                    })?;
            }
            return Ok(());
        }
        let action_started_at = if address == LAB_BASE + 0x18
            && source.len() == 4
            && u32::from_le_bytes(source.try_into().unwrap()) == 2
        {
            super::tick_lab_clock(self.0.lab);
            Some(Instant::now())
        } else {
            None
        };
        let width = access_width(source.len())?;
        let mut bytes = [0; 8];
        bytes[..source.len()].copy_from_slice(source);
        self.0
            .lab
            .bus
            .write_physical(
                GuestPhysicalAddress::new(address),
                width,
                u64::from_le_bytes(bytes),
                |_| {},
            )
            .map_err(|error| MemoryError::Backend(format!("write {address:#x}: {error:?}")))?;

        if address == DISPLAY_BASE + DISPLAY_FRAME_GENERATION && source.len() == 4 {
            self.0.display_doorbells += 1;
            let mut pixels = vec![0; MODE.frame_bytes() as usize];
            let frame = self
                .0
                .lab
                .display
                .read_frame_into(&self.0.lab.bus, &mut pixels)
                .map_err(|error| MemoryError::Backend(format!("display readback: {error:?}")))?;
            let expected = self
                .0
                .expected_frames
                .get(frame.generation.saturating_sub(1) as usize)
                .ok_or_else(|| {
                    MemoryError::Backend("guest published more than two frames".into())
                })?;
            let mut scratch = vec![0; expected.len()];
            for (index, chunk) in scratch.chunks_exact_mut(4).enumerate() {
                let value = self
                    .0
                    .lab
                    .bus
                    .read_physical(
                        GuestPhysicalAddress::new(SCRATCH_GPA + index as u64 * 4),
                        AccessWidth::Dword,
                    )
                    .map_err(|error| {
                        MemoryError::Backend(format!("read guest scratch: {error:?}"))
                    })?;
                chunk.copy_from_slice(&(value as u32).to_le_bytes());
            }
            assert_pixels_equal("guest scratch before doorbell", &scratch, expected);
            self.0.frames.push((frame.generation, pixels));
        }

        if address == LAB_BASE + 0x18 && source.len() == 4 {
            if let Some(work) = self.0.lab.graphics.take_work() {
                let kind = work_kind(&work.operation);
                let completion_status = if kind == WorkKind::Reset {
                    complete_guest_reset(self.0, &work)
                } else {
                    self.0.lab.submitted_at =
                        Some((work.key, action_started_at.unwrap_or_else(Instant::now)));
                    let _facts = super::finish_on_metal(self.0.lab, &work, self.0.metal);
                    read_reg(&mut self.0.lab.bus, LAB_BASE + 0x28)
                };
                self.0.work.push((work.key.fence, kind, completion_status));
            }
        }
        Ok(())
    }

    fn mfence(&mut self, _context: AccessContext) -> Result<(), MemoryError> {
        Ok(())
    }
}

impl X64GuestMemory<'_, '_, '_> {
    fn vector_access_is_ram(&self, address: u64, bytes: u64) -> Result<(), MemoryError> {
        let end = address.checked_add(bytes).ok_or_else(|| {
            MemoryError::Backend(format!("vector range overflow at {address:#x}"))
        })?;
        if end > 8 * 1024 * 1024 {
            return Err(MemoryError::Backend(format!(
                "16-byte vector access outside ordinary lab RAM at {address:#x}"
            )));
        }
        Ok(())
    }
}

#[test]
#[ignore = "macOS-only end-to-end x64 guest D3D11 DDI test; requires OD_D3D11_X64_IMAGE and Metal"]
#[cfg(target_os = "macos")]
fn x64_guest_d3d11_ddi_draws_on_metal() {
    let path = PathBuf::from(
        std::env::var_os("OD_D3D11_X64_IMAGE")
            .expect("OD_D3D11_X64_IMAGE must name od3d11_guest.bin"),
    );
    assert!(
        path.is_absolute(),
        "OD_D3D11_X64_IMAGE must be an absolute path: {}",
        path.display()
    );
    let image = fs::read(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    assert!(
        image.len() >= 8 && image.len() <= 1024 * 1024,
        "guest image size {} is outside 8..=1 MiB",
        image.len()
    );
    let entry = u32::from_le_bytes(image[..4].try_into().unwrap()) as u64;
    assert!(
        entry >= IMAGE_LOAD_GPA && entry < IMAGE_LOAD_GPA + image.len() as u64,
        "entry {entry:#x} is outside loaded image"
    );

    let expected = expected_frames();
    let pass = run_guest(&image, entry, &expected, false);
    assert_eq!(
        pass.eax, 0,
        "positive guest failed: status={:#010x} work={:?} fences={:?} steps={} frame_generation={} doorbells={}",
        pass.eax, pass.work, pass.fences, pass.steps, pass.frame_generation, pass.doorbells
    );
    assert!(pass.halted);
    assert_eq!(pass.frames.len(), 2);
    assert_eq!(pass.frames[0].0, 1);
    assert_pixels_equal("framebuffer generation 1", &pass.frames[0].1, &expected[0]);
    assert_eq!(pass.frames[1].0, 2);
    assert_pixels_equal("framebuffer generation 2", &pass.frames[1].1, &expected[1]);
    assert_eq!(
        pass.work.iter().map(|(kind, _)| *kind).collect::<Vec<_>>(),
        vec![
            WorkKind::Target,
            WorkKind::Vertices,
            WorkKind::VertexShader,
            WorkKind::PixelShader,
            WorkKind::Clear,
            WorkKind::Present,
            WorkKind::Draw,
            WorkKind::Present,
            WorkKind::Destroy,
            WorkKind::DestroyInput,
            WorkKind::DestroyInput,
            WorkKind::DestroyInput,
            WorkKind::Reset,
        ],
        "DDI commands, rejected calls, teardown, and reset must match the guest scenario"
    );
    assert!(
        pass.work
            .iter()
            .all(|(_, status)| *status == GraphicsStatus::Ok as u32)
    );
    assert_eq!(pass.fences.len(), pass.work.len());
    assert_eq!(
        pass.fences.iter().take(12).copied().collect::<Vec<_>>(),
        (1..=12).collect::<Vec<_>>()
    );
    assert_eq!(pass.doorbells, 2);
    assert_eq!(pass.mode, MODE);
    assert_eq!(
        pass.mode_revision, 1,
        "the guest must COMMIT the mode exactly once"
    );
    assert_eq!(pass.frame_generation, 2);
    eprintln!(
        "x64 D3D11 guest: steps={} memory_reads={} memory_writes={} fences={:?}",
        pass.steps, pass.reads, pass.writes, pass.fences
    );

    let stale = run_guest(&image, entry, &expected, true);
    assert_eq!(
        stale.eax, STALE_STATUS,
        "stale guest failed: status={:#010x} work={:?} fences={:?} steps={} frame_generation={} doorbells={}",
        stale.eax, stale.work, stale.fences, stale.steps, stale.frame_generation, stale.doorbells
    );
    assert!(stale.halted);
    let (old_epoch, new_epoch) = stale
        .reset_epoch
        .expect("host injected one queue reset during framebuffer REP copy");
    assert_ne!(
        old_epoch, new_epoch,
        "external reset must advance the queue epoch"
    );
    assert_eq!(
        stale.doorbells, 0,
        "stale guest must not publish the framebuffer doorbell"
    );
    assert!(
        stale.frames.is_empty(),
        "stale guest must not publish a display generation"
    );
    assert_eq!(stale.frame_generation, 0);
    assert_eq!(stale.mode, MODE);
    assert_eq!(
        stale.mode_revision, 1,
        "guest COMMIT must still occur before the stale copy"
    );
    assert_eq!(
        stale.work.iter().map(|(kind, _)| *kind).collect::<Vec<_>>(),
        vec![
            WorkKind::Target,
            WorkKind::Vertices,
            WorkKind::VertexShader,
            WorkKind::PixelShader,
            WorkKind::Clear,
            WorkKind::Present,
            WorkKind::Reset,
        ],
        "stale epoch must stop the guest before its remaining DDI work and teardown"
    );
    assert!(stale.reset_epoch.is_some());
}

fn complete_guest_reset(run: &mut GuestRun<'_, '_>, work: &GraphicsWork) -> u32 {
    assert_eq!(
        read_reg(&mut run.lab.bus, LAB_BASE + 0x08),
        od_machine::graphics_lab::GraphicsState::Resetting as u32
    );
    unsafe { super::super::super::od_graphics_lab_metal_destroy(run.metal) };
    run.metal_owner.0 = std::ptr::null_mut();
    let mut replacement = std::ptr::null_mut();
    let status = unsafe { super::super::super::od_graphics_lab_metal_create(&mut replacement) };
    assert_eq!(status, 0, "recreate Metal during guest RESET");
    run.metal = replacement;
    run.metal_owner.0 = replacement;
    run.lab.graphics.set_backend_ready(true);
    assert!(
        run.lab
            .graphics
            .complete(work.key, GraphicsCompletion::ok())
    );
    read_reg(&mut run.lab.bus, LAB_BASE + 0x28)
}

fn expected_frames() -> [Vec<u8>; 2] {
    let clear = super::super::super::expected_bgrx(800, 600, 0xff70_1919).unwrap();
    let (triangle, covered) = super::super::super::triangle::integer_oracle(
        [[400, 150], [600, 450], [200, 450]],
        true,
        [255, 255, 0, 255],
        [25, 25, 112, 255],
    );
    assert_eq!(covered, 60_000);
    [clear, triangle]
}

fn run_guest(image: &[u8], entry: u64, expected: &[Vec<u8>; 2], inject_stale: bool) -> GuestReport {
    let mut context = std::ptr::null_mut();
    let metal_status = unsafe { super::super::super::od_graphics_lab_metal_create(&mut context) };
    let mut metal = MetalGuard(context);
    assert_eq!(metal_status, 0, "create Metal context");
    let vertices = super::super::super::shader::packed_vertices([
        [0.0, 0.5, 0.0],
        [0.5, -0.5, 0.0],
        [-0.5, -0.5, 0.0],
    ]);
    let vertex_shader = super::super::super::shader::vertex_program();
    let pixel_shader = super::super::super::shader::fragment_program([1, 1, 0, 1]);
    let mut lab = DisplayGraphicsLab::new_programmable(8 * 1024 * 1024).unwrap();
    lab.graphics.set_backend_ready(true);
    write_ram(&mut lab.bus, IMAGE_LOAD_GPA, image);
    write_ram(&mut lab.bus, VERTICES_GPA, &vertices);
    write_ram(&mut lab.bus, VERTEX_SHADER_GPA, &vertex_shader);
    write_ram(&mut lab.bus, PIXEL_SHADER_GPA, &pixel_shader);
    let mut run = GuestRun {
        lab: &mut lab,
        metal: metal.0,
        metal_owner: &mut metal,
        expected_frames: expected,
        inject_stale_on_framebuffer_copy: inject_stale,
        reset_epoch: None,
        steps: 0,
        reads: 0,
        writes: 0,
        display_doorbells: 0,
        work: Vec::new(),
        frames: Vec::new(),
    };
    let mut cpu = LongModeState::default();
    cpu.rip = entry;
    cpu.gpr[4] = GUEST_STACK;
    cpu.activity = Some(od_isa::CpuActivity::Running);
    cpu.sti_shadow = Some(od_isa::StiShadow::Clear);
    cpu.rflags &= !(1 << 10);
    cpu.sse = Some(od_isa::state::SseState {
        xmm: [[0; 16]; 16],
        ymm_hi: [[0; 16]; 16],
        mxcsr: 0x1f80,
    });
    cpu.x87 = Some(od_isa::state::X87State::fixture_seed());
    let context = AccessContext {
        mode: InstructionMode::Long64,
        privilege: PrivilegeLevel::Ring0,
        origin: AccessOrigin::Explicit,
    };
    let deadline = Instant::now() + WALL_LIMIT;
    let eax = loop {
        if Instant::now() >= deadline {
            let bytes = instruction_bytes(&mut run.lab.bus, cpu.rip);
            panic!(
                "guest wall timeout at rip={:#x} bytes={bytes:02x?} eax={:#x} steps={}",
                cpu.rip, cpu.gpr[0] as u32, run.steps
            );
        }
        if run.steps >= STEP_LIMIT {
            let bytes = instruction_bytes(&mut run.lab.bus, cpu.rip);
            panic!(
                "guest step limit at rip={:#x} bytes={bytes:02x?} eax={:#x} steps={}",
                cpu.rip, cpu.gpr[0] as u32, run.steps
            );
        }
        let before_rip = cpu.rip;
        let step = {
            let mut memory = X64GuestMemory(&mut run);
            match od_isa::execute::step(&mut cpu, &mut memory, context) {
                Ok(od_isa::execute::StepOutcome::Unsupported { opcode: 0xf4 }) => {
                    od_isa::execute::step_with_halt_profile(
                        &mut cpu,
                        &mut memory,
                        context,
                        &od_isa::HaltProfile::Long64V1,
                    )
                }
                other => other,
            }
        };
        run.steps += 1;
        match step {
            Ok(od_isa::execute::StepOutcome::Halted)
            | Ok(od_isa::execute::StepOutcome::Advanced)
                if cpu.activity == Some(od_isa::CpuActivity::Halted) =>
            {
                break cpu.gpr[0] as u32;
            }
            Ok(od_isa::execute::StepOutcome::Advanced | od_isa::execute::StepOutcome::Branched) => {
            }
            Ok(od_isa::execute::StepOutcome::RepIterationBudgetExhausted) => {
                if run.inject_stale_on_framebuffer_copy
                    && run.reset_epoch.is_none()
                    && run.frames.is_empty()
                    && (od_machine::DISPLAY_FRAMEBUFFER_BASE
                        ..od_machine::DISPLAY_FRAMEBUFFER_BASE
                            + od_machine::DISPLAY_FRAMEBUFFER_BYTES)
                        .contains(&cpu.gpr[7])
                {
                    let old_epoch = read_reg(&mut run.lab.bus, LAB_BASE + 0x0c);
                    run.lab.graphics.external_reset();
                    let new_epoch = read_reg(&mut run.lab.bus, LAB_BASE + 0x0c);
                    run.reset_epoch = Some((old_epoch, new_epoch));
                    let reset = run
                        .lab
                        .graphics
                        .take_work()
                        .expect("external reset must queue backend RESET work");
                    assert_eq!(work_kind(&reset.operation), WorkKind::Reset);
                    let status = complete_guest_reset(&mut run, &reset);
                    run.work.push((reset.key.fence, WorkKind::Reset, status));
                }
            }
            Ok(other) => {
                let bytes = instruction_bytes(&mut run.lab.bus, before_rip);
                panic!(
                    "unexpected guest outcome {other:?} at rip={before_rip:#x} bytes={bytes:02x?} eax={:#x} steps={}",
                    cpu.gpr[0] as u32, run.steps
                );
            }
            Err(error) => {
                let bytes = instruction_bytes(&mut run.lab.bus, before_rip);
                panic!(
                    "guest step error at rip={before_rip:#x} bytes={bytes:02x?} eax={:#x} steps={}: {error:?}",
                    cpu.gpr[0] as u32, run.steps
                );
            }
        }
    };
    let halted = cpu.activity == Some(od_isa::CpuActivity::Halted);
    let steps = run.steps;
    let reads = run.reads;
    let writes = run.writes;
    let fences = run.work.iter().map(|(fence, _, _)| *fence).collect();
    let work = run
        .work
        .iter()
        .map(|(_, kind, status)| (*kind, *status))
        .collect();
    let frames = std::mem::take(&mut run.frames);
    let doorbells = run.display_doorbells;
    let reset_epoch = run.reset_epoch;
    drop(run);
    let report = GuestReport {
        eax,
        halted,
        steps,
        reads,
        writes,
        fences,
        work,
        frames,
        doorbells,
        reset_epoch,
        mode: lab.display.current_mode(),
        mode_revision: lab.display.mode_change_count(),
        frame_generation: lab.display.frame_generation(),
    };
    report
}

fn instruction_bytes(bus: &mut MachineBus, rip: u64) -> [u8; 8] {
    let mut bytes = [0; 8];
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = bus
            .read_physical(
                GuestPhysicalAddress::new(rip.saturating_add(index as u64)),
                AccessWidth::Byte,
            )
            .unwrap_or(0) as u8;
    }
    bytes
}

fn assert_pixels_equal(label: &str, actual: &[u8], expected: &[u8]) {
    if let Some((offset, (actual_byte, expected_byte))) = actual
        .iter()
        .zip(expected)
        .enumerate()
        .find(|(_, (actual_byte, expected_byte))| actual_byte != expected_byte)
    {
        panic!(
            "{label} mismatch at byte {offset}: actual={actual_byte:#04x} expected={expected_byte:#04x}; lengths actual={} expected={}",
            actual.len(),
            expected.len()
        );
    }
    assert_eq!(actual.len(), expected.len(), "{label} length mismatch");
}
