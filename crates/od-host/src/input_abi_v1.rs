//! Public C ABI for one firmware-backed input machine (S10-16).
//!
//! This layer only translates fixed-width C values to the existing
//! [`crate::firmware_input_owner::FirmwareMachineRegistry`]. The registry
//! creates and owns the one `LoadedFirmwareBoard`; this module never creates a
//! second board or retains caller-owned memory.

use crate::firmware_input_owner::{
    AbsolutePointerV1, FirmwareInputError, FirmwareInputRecord, FirmwareInputToken,
    FirmwareMachineRegistry, FirmwareMachineToken, FirmwareOwnerCreateError, FirmwareOwnerError,
};
use crate::input_adapter::{KeyboardUsage, classify_keyboard_usage};
use od_machine::{
    DisplayReadError, FirmwareBoardConfig, FirmwareBoardError, FirmwareRunReport, PagedProbeExit,
    XhciConfig,
};
use std::mem::{align_of, offset_of, size_of};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::OnceLock;

const ABI_VERSION: u32 = 0x0001_0000;
const CAP_HID_EVENT_QUEUE: u64 = 1;
const CAP_DISPLAY_FRAME_COPY: u64 = 1 << 1;
const FIRMWARE_IMAGE_BYTES: usize = 0x0040_0000;
const MACHINE_CONFIG_SIZE: usize = 16;
const RUN_RESULT_SIZE: usize = 32;
const DISPLAY_INFO_SIZE: usize = 48;
pub(crate) const EVENT_SIZE: usize = 64;
const ENDPOINT_INFO_SIZE: usize = 24;

const STATUS_OK: u32 = 0;
const STATUS_INVALID_ARGUMENT: u32 = 1;
const STATUS_ABI_MISMATCH: u32 = 2;
const STATUS_INVALID_HANDLE: u32 = 3;
const STATUS_DEVICE_NOT_PRESENT: u32 = 4;
const STATUS_QUEUE_FULL: u32 = 5;
pub(crate) const STATUS_UNSUPPORTED_EVENT: u32 = 6;
const STATUS_STALE_EVENT: u32 = 7;
const STATUS_BUSY: u32 = 8;
const STATUS_INTERNAL_ERROR: u32 = 9;

const MACHINE_FLAG_XHCI: u32 = 1;
const DISPLAY_FLAG_ACTIVE: u32 = 1;

const RUN_BUDGET_EXHAUSTED: u32 = 1;
const RUN_STOPPED: u32 = 2;
const RUN_HALTED: u32 = 3;
const RUN_SHUTDOWN: u32 = 4;
const RUN_REJECTED: u32 = 5;
const RUN_INTEGRATION_ERROR: u32 = 6;
const RUN_UNSUPPORTED: u32 = 7;
const RUN_ARCHITECTURAL_FAULT: u32 = 8;
const RUN_BACKEND_ERROR: u32 = 9;
const RUN_PORT_IO_ERROR: u32 = 10;

static REGISTRY: OnceLock<FirmwareMachineRegistry> = OnceLock::new();

fn registry() -> &'static FirmwareMachineRegistry {
    REGISTRY.get_or_init(FirmwareMachineRegistry::default)
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct MachineConfigV1 {
    abi_version: u32,
    struct_size: u32,
    flags: u32,
    reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct RunResultV1 {
    abi_version: u32,
    struct_size: u32,
    outcome: u32,
    reserved: u32,
    retired: u64,
    quanta: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct DisplayInfoV1 {
    abi_version: u32,
    struct_size: u32,
    flags: u32,
    width: u32,
    height: u32,
    stride: u32,
    format: u32,
    reserved: u32,
    mode_epoch: u64,
    frame_generation: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct EventV1 {
    abi_version: u32,
    struct_size: u32,
    kind: u32,
    flags: u32,
    mode_epoch: u64,
    usage_page: u16,
    usage: u16,
    value: u32,
    abs_x: u16,
    abs_y: u16,
    wheel: i32,
    pan: i32,
    reserved: [u32; 5],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct EndpointInfoV1 {
    abi_version: u32,
    struct_size: u32,
    flags: u32,
    reserved: u32,
    current_mode_epoch: u64,
}

const _: () = assert!(size_of::<MachineConfigV1>() == MACHINE_CONFIG_SIZE);
const _: () = assert!(align_of::<MachineConfigV1>() == 4);
const _: () = assert!(offset_of!(MachineConfigV1, abi_version) == 0);
const _: () = assert!(offset_of!(MachineConfigV1, struct_size) == 4);
const _: () = assert!(offset_of!(MachineConfigV1, flags) == 8);
const _: () = assert!(offset_of!(MachineConfigV1, reserved) == 12);
const _: () = assert!(size_of::<RunResultV1>() == RUN_RESULT_SIZE);
const _: () = assert!(align_of::<RunResultV1>() == 8);
const _: () = assert!(offset_of!(RunResultV1, abi_version) == 0);
const _: () = assert!(offset_of!(RunResultV1, struct_size) == 4);
const _: () = assert!(offset_of!(RunResultV1, outcome) == 8);
const _: () = assert!(offset_of!(RunResultV1, reserved) == 12);
const _: () = assert!(offset_of!(RunResultV1, retired) == 16);
const _: () = assert!(offset_of!(RunResultV1, quanta) == 24);
const _: () = assert!(size_of::<DisplayInfoV1>() == DISPLAY_INFO_SIZE);
const _: () = assert!(align_of::<DisplayInfoV1>() == 8);
const _: () = assert!(offset_of!(DisplayInfoV1, abi_version) == 0);
const _: () = assert!(offset_of!(DisplayInfoV1, struct_size) == 4);
const _: () = assert!(offset_of!(DisplayInfoV1, flags) == 8);
const _: () = assert!(offset_of!(DisplayInfoV1, width) == 12);
const _: () = assert!(offset_of!(DisplayInfoV1, height) == 16);
const _: () = assert!(offset_of!(DisplayInfoV1, stride) == 20);
const _: () = assert!(offset_of!(DisplayInfoV1, format) == 24);
const _: () = assert!(offset_of!(DisplayInfoV1, reserved) == 28);
const _: () = assert!(offset_of!(DisplayInfoV1, mode_epoch) == 32);
const _: () = assert!(offset_of!(DisplayInfoV1, frame_generation) == 40);
const _: () = assert!(size_of::<EventV1>() == EVENT_SIZE);
const _: () = assert!(align_of::<EventV1>() == 8);
const _: () = assert!(offset_of!(EventV1, abi_version) == 0);
const _: () = assert!(offset_of!(EventV1, struct_size) == 4);
const _: () = assert!(offset_of!(EventV1, kind) == 8);
const _: () = assert!(offset_of!(EventV1, flags) == 12);
const _: () = assert!(offset_of!(EventV1, mode_epoch) == 16);
const _: () = assert!(offset_of!(EventV1, usage_page) == 24);
const _: () = assert!(offset_of!(EventV1, usage) == 26);
const _: () = assert!(offset_of!(EventV1, value) == 28);
const _: () = assert!(offset_of!(EventV1, abs_x) == 32);
const _: () = assert!(offset_of!(EventV1, abs_y) == 34);
const _: () = assert!(offset_of!(EventV1, wheel) == 36);
const _: () = assert!(offset_of!(EventV1, pan) == 40);
const _: () = assert!(offset_of!(EventV1, reserved) == 44);
const _: () = assert!(size_of::<EndpointInfoV1>() == ENDPOINT_INFO_SIZE);
const _: () = assert!(align_of::<EndpointInfoV1>() == 8);
const _: () = assert!(offset_of!(EndpointInfoV1, abi_version) == 0);
const _: () = assert!(offset_of!(EndpointInfoV1, struct_size) == 4);
const _: () = assert!(offset_of!(EndpointInfoV1, flags) == 8);
const _: () = assert!(offset_of!(EndpointInfoV1, reserved) == 12);
const _: () = assert!(offset_of!(EndpointInfoV1, current_mode_epoch) == 16);

fn guarded(body: impl FnOnce() -> u32) -> u32 {
    catch_unwind(AssertUnwindSafe(body)).unwrap_or(STATUS_INTERNAL_ERROR)
}

fn valid_ptr<T>(pointer: *const T) -> bool {
    !pointer.is_null() && pointer.is_aligned()
}

fn ranges_overlap<T, U>(a: *const T, a_len: usize, b: *const U, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let (a, b) = (a.addr(), b.addr());
    a < b.saturating_add(b_len) && b < a.saturating_add(a_len)
}

unsafe fn output_header<T>(pointer: *const T, expected_size: usize) -> Result<(), u32> {
    if !valid_ptr(pointer) {
        return Err(STATUS_INVALID_ARGUMENT);
    }
    // SAFETY: caller-provided pointer has been checked for null and alignment;
    // the ABI caller remains responsible for supplying readable header bytes.
    let words = pointer.cast::<u32>();
    let (version, size) = unsafe { (words.read(), words.add(1).read()) };
    if version != ABI_VERSION || size as usize != expected_size {
        Err(STATUS_ABI_MISMATCH)
    } else {
        Ok(())
    }
}

fn status_input(error: FirmwareInputError) -> u32 {
    match error {
        FirmwareInputError::InvalidArgument => STATUS_INVALID_ARGUMENT,
        FirmwareInputError::InvalidHandle => STATUS_INVALID_HANDLE,
        FirmwareInputError::Busy => STATUS_BUSY,
        FirmwareInputError::DeviceAbsent => STATUS_DEVICE_NOT_PRESENT,
        FirmwareInputError::QueueFull => STATUS_QUEUE_FULL,
        FirmwareInputError::UnsupportedEvent => STATUS_UNSUPPORTED_EVENT,
        FirmwareInputError::StaleEvent => STATUS_STALE_EVENT,
    }
}

fn status_owner(error: FirmwareOwnerError) -> u32 {
    match error {
        FirmwareOwnerError::Input(error) => status_input(error),
        FirmwareOwnerError::Firmware(_) | FirmwareOwnerError::Display(_) => STATUS_INTERNAL_ERROR,
        FirmwareOwnerError::TokenExhausted => STATUS_INTERNAL_ERROR,
    }
}

fn status_frame(error: FirmwareOwnerError) -> u32 {
    match error {
        FirmwareOwnerError::Input(error) => status_input(error),
        FirmwareOwnerError::Display(
            DisplayReadError::NoActiveMode
            | DisplayReadError::NoFrame
            | DisplayReadError::ModeChanged,
        ) => STATUS_STALE_EVENT,
        FirmwareOwnerError::Display(DisplayReadError::BufferLength { .. }) => {
            STATUS_INVALID_ARGUMENT
        }
        FirmwareOwnerError::Display(
            DisplayReadError::NoSuchScreen | DisplayReadError::Memory(_),
        )
        | FirmwareOwnerError::Firmware(_)
        | FirmwareOwnerError::TokenExhausted => STATUS_INTERNAL_ERROR,
    }
}

fn status_create(error: FirmwareOwnerCreateError) -> u32 {
    match error {
        FirmwareOwnerCreateError::Firmware(
            FirmwareBoardError::ImageSize { .. }
            | FirmwareBoardError::ImageHeader { .. }
            | FirmwareBoardError::ImageTruncated { .. }
            | FirmwareBoardError::ImageCrc { .. }
            | FirmwareBoardError::Config(_),
        ) => STATUS_INVALID_ARGUMENT,
        FirmwareOwnerCreateError::Firmware(_) | FirmwareOwnerCreateError::TokenExhausted => {
            STATUS_INTERNAL_ERROR
        }
    }
}

fn run_outcome(report: &FirmwareRunReport) -> u32 {
    match report.exit {
        PagedProbeExit::BudgetExhausted => RUN_BUDGET_EXHAUSTED,
        PagedProbeExit::Stopped => RUN_STOPPED,
        PagedProbeExit::Halted => RUN_HALTED,
        PagedProbeExit::Shutdown => RUN_SHUTDOWN,
        PagedProbeExit::Rejected(_) => RUN_REJECTED,
        PagedProbeExit::IntegrationError(_) => RUN_INTEGRATION_ERROR,
        PagedProbeExit::Unsupported { .. } => RUN_UNSUPPORTED,
        PagedProbeExit::Fault(_) => RUN_ARCHITECTURAL_FAULT,
        PagedProbeExit::Backend(_) => RUN_BACKEND_ERROR,
        PagedProbeExit::PortIo(_) => RUN_PORT_IO_ERROR,
    }
}

/// The record behind 64 bytes whose header the caller has checked (little-endian fields).
pub(crate) fn event_from_bytes(bytes: &[u8; EVENT_SIZE]) -> EventV1 {
    let u16_at = |at: usize| u16::from_le_bytes([bytes[at], bytes[at + 1]]);
    let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let i32_at = |at: usize| i32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    EventV1 {
        abi_version: u32_at(0),
        struct_size: u32_at(4),
        kind: u32_at(8),
        flags: u32_at(12),
        mode_epoch: u64::from_le_bytes(bytes[16..24].try_into().unwrap()),
        usage_page: u16_at(24),
        usage: u16_at(26),
        value: u32_at(28),
        abs_x: u16_at(32),
        abs_y: u16_at(34),
        wheel: i32_at(36),
        pan: i32_at(40),
        reserved: std::array::from_fn(|index| u32_at(44 + 4 * index)),
    }
}

pub(crate) fn event_to_record(event: EventV1) -> Result<FirmwareInputRecord, u32> {
    if event.reserved.iter().any(|value| *value != 0) {
        return Err(STATUS_INVALID_ARGUMENT);
    }
    match event.kind {
        1 => {
            if event.flags != 0
                || event.mode_epoch != 0
                || event.usage_page != 0x07
                || event.usage > u8::MAX.into()
                || event.value > 1
                || event.abs_x != 0
                || event.abs_y != 0
                || event.wheel != 0
                || event.pan != 0
            {
                return Err(STATUS_INVALID_ARGUMENT);
            }
            if classify_keyboard_usage(event.usage) == KeyboardUsage::Invalid {
                return Err(STATUS_INVALID_ARGUMENT);
            }
            Ok(FirmwareInputRecord::Key {
                usage: event.usage as u8,
                pressed: event.value == 1,
            })
        }
        2 => {
            if event.flags & !1 != 0
                || event.usage_page != 0
                || event.usage != 0
                || event.value != 0
            {
                return Err(STATUS_INVALID_ARGUMENT);
            }
            if event.flags == 1 && (event.abs_x > 32767 || event.abs_y > 32767) {
                return Err(STATUS_INVALID_ARGUMENT);
            }
            if event.flags == 0 && (event.mode_epoch != 0 || event.abs_x != 0 || event.abs_y != 0) {
                return Err(STATUS_INVALID_ARGUMENT);
            }
            if event.pan != 0 {
                return Err(STATUS_UNSUPPORTED_EVENT);
            }
            if event.flags == 1 {
                Ok(FirmwareInputRecord::PointerMotion {
                    absolute: Some(AbsolutePointerV1 {
                        mode_epoch: event.mode_epoch,
                        x: event.abs_x,
                        y: event.abs_y,
                    }),
                    wheel: event.wheel,
                    pan: 0,
                })
            } else {
                if event.mode_epoch != 0 || event.abs_x != 0 || event.abs_y != 0 || event.wheel == 0
                {
                    return Err(STATUS_INVALID_ARGUMENT);
                }
                Ok(FirmwareInputRecord::PointerMotion {
                    absolute: None,
                    wheel: event.wheel,
                    pan: 0,
                })
            }
        }
        3 => {
            if event.flags != 0
                || event.usage_page != 0x09
                || !(1..=3).contains(&event.usage)
                || event.value > 1
                || event.abs_x != 0
                || event.abs_y != 0
                || event.wheel != 0
                || event.pan != 0
                || (event.value == 0 && event.mode_epoch != 0)
            {
                return Err(STATUS_INVALID_ARGUMENT);
            }
            Ok(FirmwareInputRecord::Button {
                button: event.usage as u8,
                pressed: event.value == 1,
                mode_epoch: (event.value == 1).then_some(event.mode_epoch),
            })
        }
        4 => {
            if event.flags != 0
                || event.mode_epoch != 0
                || event.usage_page != 0
                || event.usage != 0
                || event.value != 0
                || event.abs_x != 0
                || event.abs_y != 0
                || event.wheel != 0
                || event.pan != 0
            {
                return Err(STATUS_INVALID_ARGUMENT);
            }
            Ok(FirmwareInputRecord::FocusLost)
        }
        _ => Err(STATUS_INVALID_ARGUMENT),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn od_input_abi_version() -> u32 {
    ABI_VERSION
}

#[unsafe(no_mangle)]
pub extern "C" fn od_input_abi_capabilities() -> u64 {
    CAP_HID_EVENT_QUEUE | CAP_DISPLAY_FRAME_COPY
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn od_input_machine_create_v1(
    firmware_image: *const u8,
    firmware_image_len: usize,
    config: *const MachineConfigV1,
    out_machine: *mut u64,
) -> u32 {
    guarded(|| {
        if !valid_ptr(out_machine) || !valid_ptr(config) || firmware_image.is_null() {
            return STATUS_INVALID_ARGUMENT;
        }
        if firmware_image_len != FIRMWARE_IMAGE_BYTES
            || firmware_image_len > isize::MAX as usize
            || ranges_overlap(
                firmware_image,
                firmware_image_len,
                config,
                size_of::<MachineConfigV1>(),
            )
            || ranges_overlap(
                firmware_image,
                firmware_image_len,
                out_machine,
                size_of::<u64>(),
            )
            || ranges_overlap(
                config,
                size_of::<MachineConfigV1>(),
                out_machine,
                size_of::<u64>(),
            )
        {
            return STATUS_INVALID_ARGUMENT;
        }
        // Validate the fixed header before loading any other caller fields.
        // SAFETY: pointer shape checked; readable header bytes are a caller obligation.
        if let Err(status) = unsafe { output_header(config, MACHINE_CONFIG_SIZE) } {
            return status;
        }
        // SAFETY: the exact header has been validated; caller supplies the full struct.
        let config_value = unsafe { config.read() };
        if config_value.reserved != 0 || config_value.flags & !MACHINE_FLAG_XHCI != 0 {
            return STATUS_INVALID_ARGUMENT;
        }
        // SAFETY: `out_machine` is aligned/non-null and the caller promises writable storage.
        if unsafe { out_machine.read() } != 0 {
            return STATUS_INVALID_ARGUMENT;
        }
        // SAFETY: non-null pointer and the exact supported image extent were checked above.
        let image = unsafe { std::slice::from_raw_parts(firmware_image, firmware_image_len) };
        let mut board_config = FirmwareBoardConfig::default();
        if config_value.flags & MACHINE_FLAG_XHCI != 0 {
            board_config.pci_ecam = true;
            board_config.xhci = Some(XhciConfig::default());
        }
        match registry().create_firmware_machine(image, &board_config) {
            Ok(token) => {
                // SAFETY: validated writable output pointer; write only after success.
                unsafe { out_machine.write(token.value()) };
                STATUS_OK
            }
            Err(error) => status_create(error),
        }
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn od_input_machine_run_v1(
    machine: u64,
    instruction_budget: u64,
    out_result: *mut RunResultV1,
) -> u32 {
    guarded(|| {
        // SAFETY: output header read after null/alignment validation.
        if let Err(status) = unsafe { output_header(out_result, RUN_RESULT_SIZE) } {
            return status;
        }
        // SAFETY: output header was validated above and caller supplies the full struct.
        if unsafe { (*out_result).reserved } != 0 {
            return STATUS_INVALID_ARGUMENT;
        }
        if machine == 0 {
            return STATUS_INVALID_ARGUMENT;
        }
        match registry().run_boot(
            FirmwareMachineToken::from_abi_value(machine),
            instruction_budget,
        ) {
            Ok(report) => {
                let output = RunResultV1 {
                    abi_version: ABI_VERSION,
                    struct_size: RUN_RESULT_SIZE as u32,
                    outcome: run_outcome(&report),
                    reserved: 0,
                    retired: report.retired,
                    quanta: report.quanta,
                };
                // SAFETY: output pointer was checked and caller owns writable struct storage.
                unsafe { out_result.write(output) };
                STATUS_OK
            }
            Err(error) => status_owner(error),
        }
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn od_input_machine_display_v1(
    machine: u64,
    out_display: *mut DisplayInfoV1,
) -> u32 {
    guarded(|| {
        // SAFETY: output header read after null/alignment validation.
        if let Err(status) = unsafe { output_header(out_display, DISPLAY_INFO_SIZE) } {
            return status;
        }
        // SAFETY: output header was validated above and caller supplies the full struct.
        if unsafe { (*out_display).reserved } != 0 {
            return STATUS_INVALID_ARGUMENT;
        }
        if machine == 0 {
            return STATUS_INVALID_ARGUMENT;
        }
        match registry().display_snapshot(FirmwareMachineToken::from_abi_value(machine)) {
            Ok(snapshot) => {
                let output = DisplayInfoV1 {
                    abi_version: ABI_VERSION,
                    struct_size: DISPLAY_INFO_SIZE as u32,
                    flags: u32::from(snapshot.mode.is_active()) * DISPLAY_FLAG_ACTIVE,
                    width: snapshot.mode.width,
                    height: snapshot.mode.height,
                    stride: snapshot.mode.stride,
                    format: snapshot.mode.format,
                    reserved: 0,
                    mode_epoch: snapshot.mode_epoch,
                    frame_generation: snapshot.generation,
                };
                // SAFETY: output pointer was checked and caller owns writable struct storage.
                unsafe { out_display.write(output) };
                STATUS_OK
            }
            Err(error) => status_owner(error),
        }
    })
}

/// Copies the active frame owned by this same firmware machine token. Pixel bytes and metadata are staged and published
/// only after the board confirms one stable frame copy; a failed call leaves both caller outputs unchanged.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn od_input_machine_read_frame_v1(
    machine: u64,
    frame_buffer: *mut u8,
    frame_capacity: usize,
    out_display: *mut DisplayInfoV1,
) -> u32 {
    guarded(|| {
        if machine == 0 || frame_buffer.is_null() || frame_capacity > isize::MAX as usize {
            return STATUS_INVALID_ARGUMENT;
        }
        // Validate the exact output structure header before reading its reserved field or using caller memory.
        if let Err(status) = unsafe { output_header(out_display, DISPLAY_INFO_SIZE) } {
            return status;
        }
        // SAFETY: the exact structure header and alignment were checked; caller supplies readable metadata bytes.
        if unsafe { (*out_display).reserved } != 0 {
            return STATUS_INVALID_ARGUMENT;
        }
        if ranges_overlap(frame_buffer, frame_capacity, out_display, DISPLAY_INFO_SIZE) {
            return STATUS_INVALID_ARGUMENT;
        }

        let token = FirmwareMachineToken::from_abi_value(machine);
        let snapshot = match registry().display_snapshot(token) {
            Ok(value) => value,
            Err(error) => return status_frame(error),
        };
        if !snapshot.mode.is_active() {
            return STATUS_STALE_EVENT;
        }
        let Some(expected_len) = usize::try_from(snapshot.mode.frame_bytes()).ok() else {
            return STATUS_INTERNAL_ERROR;
        };
        // Exact length mirrors DisplayHandle::read_frame_into and bounds both allocation and caller writes to the active
        // frame's stride*height. Larger buffers are rejected rather than silently widening the ABI copy region.
        if expected_len == 0 || frame_capacity != expected_len {
            return STATUS_INVALID_ARGUMENT;
        }

        let mut staged = Vec::new();
        if staged.try_reserve_exact(expected_len).is_err() {
            return STATUS_INTERNAL_ERROR;
        }
        staged.resize(expected_len, 0);
        let frame = match registry().read_display_frame_into(token, &mut staged) {
            Ok(value) => value,
            Err(error) => return status_frame(error),
        };
        if usize::try_from(frame.mode.frame_bytes()).ok() != Some(expected_len) {
            return STATUS_INTERNAL_ERROR;
        }
        let output = DisplayInfoV1 {
            abi_version: ABI_VERSION,
            struct_size: DISPLAY_INFO_SIZE as u32,
            flags: DISPLAY_FLAG_ACTIVE,
            width: frame.mode.width,
            height: frame.mode.height,
            stride: frame.mode.stride,
            format: frame.mode.format,
            reserved: 0,
            mode_epoch: frame.mode_change_count,
            frame_generation: frame.generation,
        };
        // SAFETY: caller guarantees writable `frame_capacity == expected_len` bytes and writable, non-overlapping
        // metadata. Both outputs are written only after the full board-owned copy succeeded.
        unsafe {
            std::ptr::copy_nonoverlapping(staged.as_ptr(), frame_buffer, expected_len);
            out_display.write(output);
        }
        STATUS_OK
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn od_input_machine_destroy_v1(machine: u64) -> u32 {
    guarded(|| {
        if machine == 0 {
            return STATUS_INVALID_ARGUMENT;
        }
        registry()
            .destroy_firmware_machine(FirmwareMachineToken::from_abi_value(machine))
            .map_or_else(status_input, |_| STATUS_OK)
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn od_input_bind_v1(machine: u64, out_endpoint: *mut u64) -> u32 {
    guarded(|| {
        if !valid_ptr(out_endpoint) {
            return STATUS_INVALID_ARGUMENT;
        }
        if machine == 0 {
            return STATUS_INVALID_ARGUMENT;
        }
        // SAFETY: valid aligned out pointer; caller owns readable/writable storage.
        if unsafe { out_endpoint.read() } != 0 {
            return STATUS_INVALID_ARGUMENT;
        }
        match registry().bind_input(FirmwareMachineToken::from_abi_value(machine)) {
            Ok(endpoint) => {
                // SAFETY: output pointer checked; write only on success.
                unsafe { out_endpoint.write(endpoint.value()) };
                STATUS_OK
            }
            Err(error) => status_owner(error),
        }
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn od_input_endpoint_get_info_v1(
    endpoint: u64,
    out_info: *mut EndpointInfoV1,
) -> u32 {
    guarded(|| {
        // SAFETY: output header read after null/alignment validation.
        if let Err(status) = unsafe { output_header(out_info, ENDPOINT_INFO_SIZE) } {
            return status;
        }
        // SAFETY: output header was validated above and caller supplies the full struct.
        if unsafe { (*out_info).reserved } != 0 {
            return STATUS_INVALID_ARGUMENT;
        }
        if endpoint == 0 {
            return STATUS_INVALID_ARGUMENT;
        }
        match registry().input_endpoint_info(FirmwareInputToken::from_abi_value(endpoint)) {
            Ok(info) => {
                let output = EndpointInfoV1 {
                    abi_version: ABI_VERSION,
                    struct_size: ENDPOINT_INFO_SIZE as u32,
                    flags: u32::from(info.device_present)
                        | (u32::from(info.display_mode_active) << 1),
                    reserved: 0,
                    current_mode_epoch: info.mode_epoch,
                };
                // SAFETY: output pointer was checked and caller owns writable struct storage.
                unsafe { out_info.write(output) };
                STATUS_OK
            }
            Err(error) => status_input(error),
        }
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn od_input_submit_v1(endpoint: u64, event: *const EventV1) -> u32 {
    guarded(|| {
        if !valid_ptr(event) || endpoint == 0 {
            return STATUS_INVALID_ARGUMENT;
        }
        // Validate the fixed header before loading other event fields.
        // SAFETY: pointer shape checked; readable header bytes are a caller obligation.
        if let Err(status) = unsafe { output_header(event, EVENT_SIZE) } {
            return status;
        }
        // SAFETY: exact header validated; caller supplies the full struct.
        let event = unsafe { event.read() };
        let record = match event_to_record(event) {
            Ok(record) => record,
            Err(status) => return status,
        };
        registry()
            .submit_input(FirmwareInputToken::from_abi_value(endpoint), record)
            .map_or_else(status_input, |_| STATUS_OK)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn od_input_unbind_v1(endpoint: u64) -> u32 {
    guarded(|| {
        if endpoint == 0 {
            return STATUS_INVALID_ARGUMENT;
        }
        registry()
            .unbind_input(FirmwareInputToken::from_abi_value(endpoint))
            .map_or_else(status_input, |_| STATUS_OK)
    })
}

#[cfg(test)]
#[path = "input_abi_v1_tests.rs"]
mod tests;
