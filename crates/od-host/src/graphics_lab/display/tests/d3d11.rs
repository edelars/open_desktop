use super::*;
use std::ffi::{CStr, CString, c_int, c_void};
use std::os::unix::ffi::OsStrExt;
use std::panic::{AssertUnwindSafe, catch_unwind};

const BRIDGE_OK: u32 = 0;
const ODGX_UNSUPPORTED: u32 = 11;
const STAGING_GPA: u64 = 0x20_000;

#[repr(C)]
struct BusHost {
    context: *mut c_void,
    read32: Option<unsafe extern "C" fn(*mut c_void, u32) -> u32>,
    write32: Option<unsafe extern "C" fn(*mut c_void, u32, u32)>,
    barrier: Option<unsafe extern "C" fn(*mut c_void)>,
    stage_copy: Option<unsafe extern "C" fn(*mut c_void, u64, *const c_void, u32) -> c_int>,
    ticks: Option<unsafe extern "C" fn(*mut c_void) -> u64>,
    wait: Option<unsafe extern "C" fn(*mut c_void)>,
    image_ready: Option<unsafe extern "C" fn(*mut c_void, *const u32, u32, u32, u32)>,
}

#[repr(C)]
#[derive(Default)]
struct BridgeResult {
    status: u32,
    image_count: u32,
    rejected_status: u32,
}

struct BridgeLibrary(*mut c_void);

impl Drop for BridgeLibrary {
    fn drop(&mut self) {
        unsafe { libc::dlclose(self.0) };
    }
}

struct IntegrationState {
    lab: DisplayGraphicsLab,
    metal: *mut super::super::super::MetalContext,
    metal_owner: *mut *mut super::super::super::MetalContext,
    mode: DisplayMode,
    mode_revision: u64,
    pending: Option<GraphicsWork>,
    submitted_at: Option<std::time::Instant>,
    expected: [Vec<u8>; 2],
    frames_seen: usize,
    ticks: u64,
    callback_failed: bool,
}

fn guarded<T>(context: *mut c_void, fallback: T, f: impl FnOnce(&mut IntegrationState) -> T) -> T {
    if context.is_null() {
        return fallback;
    }
    let state = unsafe { &mut *(context.cast::<IntegrationState>()) };
    match catch_unwind(AssertUnwindSafe(|| f(state))) {
        Ok(value) => value,
        Err(_) => {
            state.callback_failed = true;
            fallback
        }
    }
}

unsafe extern "C" fn host_read32(context: *mut c_void, offset: u32) -> u32 {
    guarded(context, 0, |state| {
        read_reg(&mut state.lab.bus, LAB_BASE + u64::from(offset))
    })
}

unsafe extern "C" fn host_write32(context: *mut c_void, offset: u32, value: u32) {
    guarded(context, (), |state| {
        if offset == 0x18 && value == 2 {
            super::tick_lab_clock(&mut state.lab);
            state.submitted_at = Some(std::time::Instant::now());
        }
        super::write_queue(&mut state.lab, u64::from(offset), value);
    });
}

unsafe extern "C" fn host_barrier(_context: *mut c_void) {}

unsafe extern "C" fn host_stage_copy(
    context: *mut c_void,
    gpa: u64,
    source: *const c_void,
    bytes: u32,
) -> c_int {
    guarded(context, 0, |state| {
        if source.is_null() || gpa != STAGING_GPA || bytes == 0 || bytes % 4 != 0 {
            return 0;
        }
        let source = unsafe { std::slice::from_raw_parts(source.cast::<u8>(), bytes as usize) };
        super::write_ram(&mut state.lab.bus, gpa, source);
        1
    })
}

unsafe extern "C" fn host_ticks(context: *mut c_void) -> u64 {
    guarded(context, 0, |state| {
        state.ticks = state.ticks.wrapping_add(1);
        state.ticks
    })
}

fn finish_reset(state: &mut IntegrationState, work: &GraphicsWork) {
    assert!(matches!(
        &work.operation,
        od_machine::graphics_lab::GraphicsOperation::Reset
    ));
    assert_eq!(
        read_reg(&mut state.lab.bus, LAB_BASE + 0x08),
        od_machine::graphics_lab::GraphicsState::Resetting as u32
    );
    unsafe { super::super::super::od_graphics_lab_metal_destroy(state.metal) };
    state.metal = std::ptr::null_mut();
    unsafe { *state.metal_owner = std::ptr::null_mut() };
    let mut replacement = std::ptr::null_mut();
    let status = unsafe { super::super::super::od_graphics_lab_metal_create(&mut replacement) };
    if status == 0 {
        state.metal = replacement;
        unsafe { *state.metal_owner = replacement };
        state.lab.graphics.set_backend_ready(true);
        assert!(
            state
                .lab
                .graphics
                .complete(work.key, od_machine::graphics_lab::GraphicsCompletion::ok(),)
        );
    } else {
        assert!(state.lab.graphics.complete(
            work.key,
            od_machine::graphics_lab::GraphicsCompletion::failed(
                od_machine::graphics_lab::GraphicsStatus::DeviceLost,
            ),
        ));
        panic!("Metal context recreation failed during guest RESET: {status}");
    }
}

unsafe extern "C" fn host_wait(context: *mut c_void) {
    guarded(context, (), |state| {
        let work = state
            .lab
            .graphics
            .take_work()
            .expect("accepted UMD command or RESET must have backend work");
        if matches!(
            &work.operation,
            od_machine::graphics_lab::GraphicsOperation::Reset
        ) {
            finish_reset(state, &work);
            return;
        }
        state.lab.submitted_at = Some((
            work.key,
            state
                .submitted_at
                .take()
                .expect("MMIO SUBMIT timestamp is recorded before the doorbell"),
        ));
        super::finish_on_metal(&mut state.lab, &work, state.metal);
        state.pending = Some(work);
    });
}

unsafe extern "C" fn host_image_ready(
    context: *mut c_void,
    scratch: *const u32,
    width: u32,
    height: u32,
    stride: u32,
) {
    guarded(context, (), |state| {
        assert_eq!((width, height, stride), (800, 600, 3200));
        assert!(state.frames_seen < state.expected.len());
        assert!(!scratch.is_null());
        let bytes =
            unsafe { std::slice::from_raw_parts(scratch.cast::<u8>(), (stride * height) as usize) };
        assert_eq!(bytes, state.expected[state.frames_seen]);

        let work = state
            .pending
            .take()
            .expect("ACKed IMAGE must correspond to a completed PRESENT");
        let od_machine::graphics_lab::GraphicsOperation::Present { width, height, .. } =
            &work.operation
        else {
            panic!("IMAGE callback must follow PRESENT");
        };
        assert_eq!((*width, *height), (state.mode.width, state.mode.height));
        assert_eq!(
            read_reg(&mut state.lab.bus, LAB_BASE + 0x0c),
            work.key.epoch,
            "the guest graphics epoch must remain current after ACK"
        );
        assert_eq!(state.lab.display.current_mode(), state.mode);
        assert_eq!(state.lab.display.mode_change_count(), state.mode_revision);
        let initial_generation = state.lab.display.frame_generation();
        assert_eq!(initial_generation, state.frames_seen as u64);

        for (index, pixel) in bytes.chunks_exact(4).enumerate() {
            let value = u32::from_le_bytes(pixel.try_into().unwrap());
            state
                .lab
                .bus
                .write_physical(
                    od_machine::GuestPhysicalAddress::new(
                        od_machine::DISPLAY_FRAMEBUFFER_BASE + (index as u64) * 4,
                    ),
                    od_machine::AccessWidth::Dword,
                    u64::from(value),
                    |_| {},
                )
                .expect("ACKed image must fit in the configured display framebuffer");
        }
        assert_eq!(
            read_reg(&mut state.lab.bus, LAB_BASE + 0x0c),
            work.key.epoch,
            "epoch must still match before the display doorbell"
        );
        assert_eq!(state.lab.display.current_mode(), state.mode);
        assert_eq!(state.lab.display.mode_change_count(), state.mode_revision);
        assert_eq!(state.lab.display.frame_generation(), initial_generation);
        write_reg(
            &mut state.lab.bus,
            DISPLAY_BASE + DISPLAY_FRAME_GENERATION,
            1,
        );
        assert_eq!(
            (read_reg(&mut state.lab.bus, DISPLAY_BASE + DISPLAY_STATUS) >> 16) & 0xff,
            0,
            "display rejected the ACKed image"
        );
        let mut displayed = vec![0; bytes.len()];
        let readback = state
            .lab
            .display
            .read_frame_into(&state.lab.bus, &mut displayed)
            .expect("published display frame should be readable");
        assert_eq!(readback.generation, initial_generation + 1);
        assert_eq!(readback.mode_change_count, state.mode_revision);
        assert_eq!(displayed, bytes);
        state.frames_seen += 1;
    });
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires a locally compiled odgx_bus dylib; see the test comment"]
fn portable_umd_kmd_mmio_metal_and_display_round_trip() {
    let library_path = std::env::var_os("OD_D3D11_LAB_LIBRARY")
        .expect("set OD_D3D11_LAB_LIBRARY to the compiled odgx_bus.dylib");
    let library_path = CString::new(library_path.as_os_str().as_bytes())
        .expect("dynamic library path must not contain NUL");
    let handle = unsafe { libc::dlopen(library_path.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
    assert!(
        !handle.is_null(),
        "dlopen failed: {}",
        dynamic_loader_error()
    );
    let library = BridgeLibrary(handle);
    let symbol = CString::new("odgx_bus_run").unwrap();
    let entry = unsafe { libc::dlsym(library.0, symbol.as_ptr()) };
    assert!(!entry.is_null(), "dlsym failed: {}", dynamic_loader_error());
    let run: unsafe extern "C" fn(
        *const BusHost,
        *const c_void,
        u32,
        *const c_void,
        u32,
        *const c_void,
        u32,
        *mut BridgeResult,
    ) -> c_int = unsafe { std::mem::transmute(entry) };

    let mut metal = std::ptr::null_mut();
    assert_eq!(
        unsafe { super::super::super::od_graphics_lab_metal_create(&mut metal) },
        0
    );
    let test_result = catch_unwind(AssertUnwindSafe(|| {
        let mode = DisplayMode {
            width: 800,
            height: 600,
            stride: 3200,
            format: od_machine::DISPLAY_FORMAT_BGRX8888,
        };
        let mut lab = DisplayGraphicsLab::new_programmable(0x10_0000).unwrap();
        let mode_revision = lab.set_mode(mode).unwrap();
        lab.graphics.set_backend_ready(true);

        let background = 0xff70_1919;
        let clear = super::super::super::expected_bgrx(800, 600, background).unwrap();
        let (triangle, covered) = super::super::super::triangle::integer_oracle(
            [[400, 150], [600, 450], [200, 450]],
            true,
            [255, 255, 0, 255],
            [25, 25, 112, 255],
        );
        assert_eq!(covered, 60_000);
        let vertices = super::super::super::shader::packed_vertices([
            [0.0, 0.5, 0.0],
            [0.5, -0.5, 0.0],
            [-0.5, -0.5, 0.0],
        ]);
        let vertex_tokens = super::super::super::shader::vertex_program();
        let pixel_tokens = super::super::super::shader::fragment_program([1, 1, 0, 1]);
        let mut state = IntegrationState {
            lab,
            metal,
            metal_owner: &mut metal,
            mode,
            mode_revision,
            pending: None,
            submitted_at: None,
            expected: [clear, triangle],
            frames_seen: 0,
            ticks: 0,
            callback_failed: false,
        };
        let host = BusHost {
            context: (&mut state as *mut IntegrationState).cast(),
            read32: Some(host_read32),
            write32: Some(host_write32),
            barrier: Some(host_barrier),
            stage_copy: Some(host_stage_copy),
            ticks: Some(host_ticks),
            wait: Some(host_wait),
            image_ready: Some(host_image_ready),
        };
        let mut bridge_result = BridgeResult::default();
        let status = unsafe {
            run(
                &host,
                vertices.as_ptr().cast(),
                vertices.len() as u32,
                vertex_tokens.as_ptr().cast(),
                vertex_tokens.len() as u32,
                pixel_tokens.as_ptr().cast(),
                pixel_tokens.len() as u32,
                &mut bridge_result,
            )
        };
        assert_eq!(status, 0);
        assert_eq!(bridge_result.status, BRIDGE_OK);
        assert_eq!(bridge_result.image_count, 2);
        assert_eq!(bridge_result.rejected_status, ODGX_UNSUPPORTED);
        assert!(!state.callback_failed, "host callback caught a panic");
        assert_eq!(state.frames_seen, 2);
        assert_eq!(state.lab.display.mode_change_count(), mode_revision);
        assert_eq!(state.lab.display.frame_generation(), 2);
        let mut displayed = vec![0; state.expected[1].len()];
        let readback = state
            .lab
            .display
            .read_frame_into(&state.lab.bus, &mut displayed)
            .unwrap();
        assert_eq!(readback.generation, 2);
        assert_eq!(displayed, state.expected[1]);
    }));
    if !metal.is_null() {
        unsafe { super::super::super::od_graphics_lab_metal_destroy(metal) };
    }
    drop(library);
    if let Err(payload) = test_result {
        std::panic::resume_unwind(payload);
    }
}

#[cfg(target_os = "macos")]
fn dynamic_loader_error() -> String {
    let error = unsafe { libc::dlerror() };
    if error.is_null() {
        "no loader detail".to_owned()
    } else {
        unsafe { CStr::from_ptr(error) }
            .to_string_lossy()
            .into_owned()
    }
}
