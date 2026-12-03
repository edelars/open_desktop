//! Compile-time test-only capture of completed boot-keyboard Interrupt IN reports.
//!
//! This module is compiled into the special xHCI input-probe ROM only. It observes
//! the existing firmware driver's successfully completed DMA report; it does not
//! replace enumeration, transfer handling, or report decoding.

use core::{
    ffi::c_void,
    ptr,
    sync::atomic::{Ordering, compiler_fence},
};

use crate::uefi::{guid::Guid, status::Status, system_table::SystemTable, types::Handle};

pub const REPORT_CAPACITY: usize = 2;
pub const REPORT_BYTES: usize = 8;
pub const CAPTURE_MAGIC: u32 = u32::from_le_bytes(*b"ODKR");
pub const CAPTURE_VERSION: u32 = 1;

pub const INPUT_PROBE_PROTOCOL_GUID: Guid = Guid {
    data1: 0x9f8e_3d17,
    data2: 0x4b65,
    data3: 0x4aa9,
    data4: [0x8a, 0x41, 0x4d, 0x71, 0x93, 0xa2, 0x00, 0x16],
};

/// Fixed, bounded test-only protocol data. `report_count` is published after each
/// complete report copy; `overflow` means the probe did not stop after two reports.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct InputProbeCapture {
    pub magic: u32,
    pub version: u32,
    pub report_count: u32,
    pub overflow: u32,
    pub reports: [[u8; REPORT_BYTES]; REPORT_CAPACITY],
}

static mut CAPTURE: InputProbeCapture = InputProbeCapture {
    magic: CAPTURE_MAGIC,
    version: CAPTURE_VERSION,
    report_count: 0,
    overflow: 0,
    reports: [[0; REPORT_BYTES]; REPORT_CAPACITY],
};

/// Reset and publish the fixed data protocol before the default FV probe app starts.
/// Called only on the BSP after Boot Services initialization.
pub unsafe fn install(system: *mut SystemTable) -> Status {
    reset();
    let capture = ptr::addr_of_mut!(CAPTURE);
    if system.is_null() {
        return Status::INVALID_PARAMETER;
    }
    let boot = unsafe { ptr::addr_of!((*system).boot_services).read() };
    if boot.is_null() {
        return Status::INVALID_PARAMETER;
    }
    let mut handle: Handle = ptr::null_mut();
    unsafe {
        ((*boot).install_protocol_interface)(
            &mut handle,
            &INPUT_PROBE_PROTOCOL_GUID,
            0,
            capture.cast::<c_void>(),
        )
    }
}

fn reset() {
    let capture = ptr::addr_of_mut!(CAPTURE);
    unsafe {
        capture.write(InputProbeCapture {
            magic: CAPTURE_MAGIC,
            version: CAPTURE_VERSION,
            report_count: 0,
            overflow: 0,
            reports: [[0; REPORT_BYTES]; REPORT_CAPACITY],
        });
    }
}

/// Record only complete, successful reports delivered to the already armed keyboard endpoint.
pub fn record(report: &[u8; REPORT_BYTES]) {
    let capture = ptr::addr_of_mut!(CAPTURE);
    let count = unsafe { ptr::addr_of!((*capture).report_count).read_volatile() } as usize;
    if count < REPORT_CAPACITY {
        unsafe { ptr::addr_of_mut!((*capture).reports[count]).write_volatile(*report) };
        compiler_fence(Ordering::Release);
        unsafe { ptr::addr_of_mut!((*capture).report_count).write_volatile((count + 1) as u32) };
    } else {
        unsafe { ptr::addr_of_mut!((*capture).overflow).write_volatile(1) };
    }
}

const _: () = {
    assert!(core::mem::size_of::<InputProbeCapture>() == 32);
    assert!(core::mem::align_of::<InputProbeCapture>() == 4);
    assert!(core::mem::offset_of!(InputProbeCapture, reports) == 16);
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captures_exactly_two_complete_records_then_marks_overflow() {
        reset();
        let down = [0, 0, 4, 0, 0, 0, 0, 0];
        let up = [0; 8];
        record(&down);
        record(&up);
        record(&down);
        let capture = unsafe { ptr::read_volatile(ptr::addr_of!(CAPTURE)) };
        assert_eq!(capture.magic, CAPTURE_MAGIC);
        assert_eq!(capture.version, CAPTURE_VERSION);
        assert_eq!(capture.report_count, 2);
        assert_eq!(capture.overflow, 1);
        assert_eq!(capture.reports, [down, up]);
    }
}
