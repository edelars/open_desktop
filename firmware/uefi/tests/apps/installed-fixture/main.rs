//! The "installed Windows" of the installation fixture (`tools/build/make_install_fixture_iso.py`
//! `--system-app`): prints the line of the `hello` application and powers the machine off, as an
//! installed system that runs and shuts down does (`Shutdown`, exit 0 of `windows-install run`).
//! `hello` returns instead, which leaves the firmware with nothing to boot.
#![no_std]
#![no_main]

use core::ptr;
use od_firmware::uefi::{
    runtime::RESET_SHUTDOWN,
    status::Status,
    system_table::SystemTable,
    types::{Char16, Handle},
};
use od_firmware_test_apps::{ascii_to_char16, output};

// The same text as `hello`, so one marker names the installed system in every smoke.
const TEXT: &str = concat!("OD-UEFI hello ", env!("CARGO_PKG_VERSION"), "\r\n\0");
static MESSAGE: [Char16; TEXT.len()] = ascii_to_char16(TEXT.as_bytes());
static MESSAGE_ADDRESS: &[Char16; TEXT.len()] = &MESSAGE;

#[unsafe(no_mangle)]
unsafe extern "efiapi" fn efi_main(handle: Handle, system: *mut SystemTable) -> Status {
    if handle.is_null() || system.is_null() {
        return Status::INVALID_PARAMETER;
    }
    let message = unsafe { ptr::read_volatile(&MESSAGE_ADDRESS) };
    let status = unsafe { output(system, message.as_ptr()) };
    if status.is_error() {
        return status;
    }
    unsafe {
        ((*(*system).runtime_services).reset_system)(
            RESET_SHUTDOWN,
            Status::SUCCESS,
            0,
            ptr::null(),
        );
    }
    Status::SUCCESS
}
