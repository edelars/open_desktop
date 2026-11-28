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
const USAGE_A_DOWN: [u8; 8] = [0, 0, 0x04, 0, 0, 0, 0, 0];
const USAGE_A_UP: [u8; 8] = [0; 8];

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
    if render(gop, STAGE_READY, &[0; 8]) != Status::SUCCESS {
        return Status::DEVICE_ERROR;
    }

    let mut stage = STAGE_READY;
    loop {
        // ReadKeyStroke calls the firmware driver's polling path, which consumes actual
        // xHCI Interrupt IN completions; the diagnostic capture observes raw DMA bytes.
        let mut key = InputKey {
            scan_code: 0,
            unicode_char: 0,
        };
        let key_status = unsafe { ((*input).read_key_stroke)(input, &mut key) };
        if key_status != Status::SUCCESS && key_status != Status::NOT_READY {
            return key_status;
        }

        let count = unsafe { ptr::addr_of!((*capture).report_count).read_volatile() };
        let overflow = unsafe { ptr::addr_of!((*capture).overflow).read_volatile() };
        if overflow != 0 || count > 2 {
            return Status::COMPROMISED_DATA;
        }
        if count >= 1 && stage == STAGE_READY {
            let down = unsafe { ptr::addr_of!((*capture).reports[0]).read_volatile() };
            if down != USAGE_A_DOWN || render(gop, STAGE_DOWN, &down) != Status::SUCCESS {
                return Status::DEVICE_ERROR;
            }
            stage = STAGE_DOWN;
        }
        if count == 2 && stage == STAGE_DOWN {
            let up = unsafe { ptr::addr_of!((*capture).reports[1]).read_volatile() };
            if up != USAGE_A_UP || render(gop, STAGE_UP, &up) != Status::SUCCESS {
                return Status::DEVICE_ERROR;
            }
            return Status::SUCCESS;
        }
        if unsafe { (boot.stall)(1_000) } != Status::SUCCESS {
            return Status::DEVICE_ERROR;
        }
    }
}

fn render(gop: *mut GraphicsOutputProtocol, stage: u8, report: &[u8; 8]) -> Status {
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
    for (byte_index, byte) in report.iter().copied().enumerate() {
        for bit in 0..8 {
            let color = if byte & (1 << bit) != 0 { WHITE } else { DARK };
            fill_rect(frame, 8 + byte_index * 24, 48 + bit * 24, 16, 16, color);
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
