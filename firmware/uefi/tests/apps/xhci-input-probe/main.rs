#![no_std]
#![no_main]

use core::{arch::asm, ffi::c_void, mem::size_of, ptr};

use od_firmware::console::text_in::{
    InputKey, SIMPLE_TEXT_INPUT_PROTOCOL_GUID, SimpleTextInputProtocol,
};
use od_firmware::{
    gop::protocol::{
        BLT_BUFFER_TO_VIDEO, BltPixel, GRAPHICS_OUTPUT_PROTOCOL_GUID, GraphicsOutputProtocol,
    },
    uefi::{status::Status, system_table::SystemTable, types::Handle},
    usb::input_probe::{
        CAPTURE_MAGIC, CAPTURE_VERSION, INPUT_PROBE_PROTOCOL_GUID, InputProbeCapture,
    },
};

const WIDTH: usize = 640;
const HEIGHT: usize = 480;
const PIXELS: usize = WIDTH * HEIGHT;
const STAGE_READY: u8 = 1;
const STAGE_DOWN: u8 = 2;
const STAGE_UP: u8 = 3;
const STAGE_NO_INPUT: u8 = 4;
const REQUIRED_NO_INPUT_POLLS: u32 = 4;
const USAGE_A_DOWN: [u8; 8] = [0, 0, 0x04, 0, 0, 0, 0, 0];
const USAGE_A_UP: [u8; 8] = [0; 8];
const PROBE_DATA_BYTES: usize = 44;

const BLACK: BltPixel = pixel(0, 0, 0);
const DARK: BltPixel = pixel(0x20, 0x20, 0x20);
const WHITE: BltPixel = pixel(0xff, 0xff, 0xff);

const fn pixel(red: u8, green: u8, blue: u8) -> BltPixel {
    BltPixel {
        blue,
        green,
        red,
        reserved: 0,
    }
}

#[derive(Clone, Copy)]
struct ProbeState {
    last_status: u64,
    last_scan_code: u16,
    last_unicode_char: u16,
    success_count: u32,
    not_ready_count: u32,
    raw_report_count: u32,
    no_input_poll_count: u32,
}

impl ProbeState {
    const fn new() -> Self {
        Self {
            last_status: 0,
            last_scan_code: 0,
            last_unicode_char: 0,
            success_count: 0,
            not_ready_count: 0,
            raw_report_count: 0,
            no_input_poll_count: 0,
        }
    }

    fn encode(self, reports: [[u8; 8]; 2]) -> [u8; PROBE_DATA_BYTES] {
        let mut bytes = [0; PROBE_DATA_BYTES];
        bytes[0..8].copy_from_slice(&self.last_status.to_le_bytes());
        bytes[8..10].copy_from_slice(&self.last_scan_code.to_le_bytes());
        bytes[10..12].copy_from_slice(&self.last_unicode_char.to_le_bytes());
        bytes[12..16].copy_from_slice(&self.success_count.to_le_bytes());
        bytes[16..20].copy_from_slice(&self.not_ready_count.to_le_bytes());
        bytes[20..24].copy_from_slice(&self.raw_report_count.to_le_bytes());
        bytes[24..28].copy_from_slice(&self.no_input_poll_count.to_le_bytes());
        bytes[28..36].copy_from_slice(&reports[0]);
        bytes[36..44].copy_from_slice(&reports[1]);
        bytes
    }
}

// The bounded 640x480 BGRX report visualization is submitted as one GOP BLT per stage.
static mut FRAME: [BltPixel; PIXELS] = [BLACK; PIXELS];

#[unsafe(no_mangle)]
unsafe extern "efiapi" fn efi_main(handle: Handle, system: *mut SystemTable) -> Status {
    if handle.is_null() || system.is_null() {
        return Status::INVALID_PARAMETER;
    }
    let Some(boot) = (unsafe { (*system).boot_services.as_ref() }) else {
        return Status::INVALID_PARAMETER;
    };
    let mut capture_ptr: *mut c_void = ptr::null_mut();
    let status = unsafe {
        (boot.locate_protocol)(
            &INPUT_PROBE_PROTOCOL_GUID,
            ptr::null_mut(),
            &mut capture_ptr,
        )
    };
    if status != Status::SUCCESS || capture_ptr.is_null() {
        return Status::NOT_FOUND;
    }
    let mut gop_ptr: *mut c_void = ptr::null_mut();
    let status = unsafe {
        (boot.locate_protocol)(
            &GRAPHICS_OUTPUT_PROTOCOL_GUID,
            ptr::null_mut(),
            &mut gop_ptr,
        )
    };
    if status != Status::SUCCESS || gop_ptr.is_null() {
        return Status::NOT_FOUND;
    }
    let mut input_ptr: *mut c_void = ptr::null_mut();
    let status = unsafe {
        (boot.locate_protocol)(
            &SIMPLE_TEXT_INPUT_PROTOCOL_GUID,
            ptr::null_mut(),
            &mut input_ptr,
        )
    };
    if status != Status::SUCCESS || input_ptr.is_null() {
        return Status::NOT_FOUND;
    }
    let capture = capture_ptr.cast::<InputProbeCapture>();
    let gop = gop_ptr.cast::<GraphicsOutputProtocol>();
    let input = input_ptr.cast::<SimpleTextInputProtocol>();
    let mode = unsafe { (*gop).mode.as_ref() };
    let Some(mode) = mode else {
        return Status::DEVICE_ERROR;
    };
    let info = unsafe { mode.info.as_ref() };
    let Some(info) = info else {
        return Status::DEVICE_ERROR;
    };
    if info.horizontal_resolution as usize != WIDTH
        || info.vertical_resolution as usize != HEIGHT
        || info.pixels_per_scan_line as usize != WIDTH
        || info.pixel_format != 1
        || unsafe { ptr::read_volatile(capture) }.magic != CAPTURE_MAGIC
        || unsafe { ptr::addr_of!((*capture).version).read_volatile() } != CAPTURE_VERSION
        || unsafe { ptr::addr_of!((*capture).report_count).read_volatile() } != 0
        || unsafe { ptr::addr_of!((*capture).overflow).read_volatile() } != 0
    {
        return Status::COMPROMISED_DATA;
    }
    let mut state = ProbeState::new();
    let mut first_key = InputKey {
        scan_code: 0,
        unicode_char: 0,
    };
    let initial_status = unsafe { ((*input).read_key_stroke)(input, &mut first_key) };
    let mut reports = [[0u8; 8]; 2];
    if initial_status != Status::NOT_READY
        || unsafe { ptr::addr_of!((*capture).report_count).read_volatile() } != 0
    {
        return Status::DEVICE_ERROR;
    }
    state.last_status = initial_status.raw() as u64;
    state.not_ready_count = 1;
    if render(gop, STAGE_READY, state, reports) != Status::SUCCESS {
        return Status::DEVICE_ERROR;
    }

    let mut down_consumed = false;
    let mut no_input_published = false;
    loop {
        let mut report_count = unsafe { ptr::addr_of!((*capture).report_count).read_volatile() };
        let mut overflow = unsafe { ptr::addr_of!((*capture).overflow).read_volatile() };
        if overflow != 0 || report_count > 2 {
            return Status::COMPROMISED_DATA;
        }
        state.raw_report_count = u32::from(report_count);
        reports = [
            unsafe { ptr::addr_of!((*capture).reports[0]).read_volatile() },
            unsafe { ptr::addr_of!((*capture).reports[1]).read_volatile() },
        ];

        // Once the actual UP DMA completion is visible, make a new protocol call.
        // This must not reuse the NOT_READY returned by the poll that discovered UP.
        if down_consumed && report_count == 2 {
            let mut key = InputKey {
                scan_code: 0,
                unicode_char: 0,
            };
            let status = unsafe { ((*input).read_key_stroke)(input, &mut key) };
            state.last_status = status.raw() as u64;
            report_count = unsafe { ptr::addr_of!((*capture).report_count).read_volatile() };
            overflow = unsafe { ptr::addr_of!((*capture).overflow).read_volatile() };
            reports = [
                unsafe { ptr::addr_of!((*capture).reports[0]).read_volatile() },
                unsafe { ptr::addr_of!((*capture).reports[1]).read_volatile() },
            ];
            if status != Status::NOT_READY {
                return Status::DEVICE_ERROR;
            }
            state.not_ready_count = state.not_ready_count.saturating_add(1);
            if overflow != 0
                || report_count != 2
                || state.success_count != 1
                || reports[0] != USAGE_A_DOWN
                || reports[1] != USAGE_A_UP
            {
                return Status::COMPROMISED_DATA;
            }
            state.raw_report_count = 2;
            if render(gop, STAGE_UP, state, reports) != Status::SUCCESS {
                return Status::DEVICE_ERROR;
            }
            return Status::SUCCESS;
        }

        // ReadKeyStroke drives the normal firmware xHCI/ConIn path. Only inspect
        // InputKey after SUCCESS; a NOT_READY call leaves its output undefined.
        let mut key = InputKey {
            scan_code: 0,
            unicode_char: 0,
        };
        let status = unsafe { ((*input).read_key_stroke)(input, &mut key) };
        state.last_status = status.raw() as u64;
        report_count = unsafe { ptr::addr_of!((*capture).report_count).read_volatile() };
        overflow = unsafe { ptr::addr_of!((*capture).overflow).read_volatile() };
        if overflow != 0 || report_count > 2 {
            return Status::COMPROMISED_DATA;
        }
        state.raw_report_count = u32::from(report_count);
        reports = [
            unsafe { ptr::addr_of!((*capture).reports[0]).read_volatile() },
            unsafe { ptr::addr_of!((*capture).reports[1]).read_volatile() },
        ];

        if status == Status::SUCCESS {
            if down_consumed
                || key.scan_code != 0
                || key.unicode_char != 0x0061
                || report_count != 1
                || reports[0] != USAGE_A_DOWN
                || state.success_count != 0
            {
                return Status::DEVICE_ERROR;
            }
            state.last_scan_code = key.scan_code;
            state.last_unicode_char = key.unicode_char;
            state.success_count = 1;
            down_consumed = true;
            if render(gop, STAGE_DOWN, state, reports) != Status::SUCCESS {
                return Status::DEVICE_ERROR;
            }
        } else if status == Status::NOT_READY {
            state.not_ready_count = state.not_ready_count.saturating_add(1);
            if !down_consumed && report_count == 0 {
                if state.no_input_poll_count < REQUIRED_NO_INPUT_POLLS {
                    state.no_input_poll_count += 1;
                    if state.no_input_poll_count == REQUIRED_NO_INPUT_POLLS && !no_input_published {
                        if render(gop, STAGE_NO_INPUT, state, reports) != Status::SUCCESS {
                            return Status::DEVICE_ERROR;
                        }
                        no_input_published = true;
                    }
                }
            } else if !down_consumed && report_count != 0 {
                // A raw DOWN without its matching text protocol result is not success.
                return Status::DEVICE_ERROR;
            } else if down_consumed && report_count == 2 {
                // The next loop makes a distinct ReadKeyStroke after both raw reports.
                continue;
            }
        } else {
            return status;
        }
        if unsafe { (boot.stall)(1_000) } != Status::SUCCESS {
            return Status::DEVICE_ERROR;
        }
    }
}

fn render(
    gop: *mut GraphicsOutputProtocol,
    stage: u8,
    state: ProbeState,
    reports: [[u8; 8]; 2],
) -> Status {
    let frame = ptr::addr_of_mut!(FRAME).cast::<BltPixel>();
    // Keep the freestanding test app within the modeled instruction set: LLVM lowers
    // `write_bytes` to REP STOSQ on this target, which this firmware CPU profile does not
    // implement. Volatile pixel stores also make the guest-owned framebuffer writes explicit.
    for index in 0..PIXELS {
        unsafe { ptr::write_volatile(frame.add(index), BLACK) };
    }
    let stage_color = match stage {
        STAGE_READY => pixel(0, 0xff, 0),
        STAGE_DOWN => pixel(0, 0x80, 0xff),
        STAGE_UP => pixel(0xff, 0x80, 0),
        STAGE_NO_INPUT => pixel(0xff, 0, 0xff),
        _ => pixel(0xff, 0, 0),
    };
    for y in 0..16 {
        for x in 0..WIDTH {
            unsafe { frame.add(y * WIDTH + x).write(stage_color) };
        }
    }
    for bit in 0..3 {
        if stage & (1 << bit) != 0 {
            fill_rect(frame, 8 + bit * 24, 20, 16, 12, WHITE);
        }
    }
    let encoded = state.encode(reports);
    for (byte_index, byte) in encoded.iter().copied().enumerate() {
        for bit in 0..8 {
            let color = if byte & (1 << bit) != 0 { WHITE } else { DARK };
            fill_rect(frame, 8 + byte_index * 14, 48 + bit * 18, 10, 12, color);
        }
    }
    unsafe {
        ((*gop).blt)(
            gop,
            frame,
            BLT_BUFFER_TO_VIDEO,
            0,
            0,
            0,
            0,
            WIDTH,
            HEIGHT,
            WIDTH * size_of::<BltPixel>(),
        )
    }
}

fn fill_rect(
    frame: *mut BltPixel,
    x: usize,
    y: usize,
    width: usize,
    height: usize,
    color: BltPixel,
) {
    for row in y..y + height {
        for col in x..x + width {
            unsafe { frame.add(row * WIDTH + col).write(color) };
        }
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo<'_>) -> ! {
    unsafe { asm!("cli", "2: hlt", "jmp 2b", options(nomem, nostack, noreturn)) }
}
