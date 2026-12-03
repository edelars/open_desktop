//! Test-only C bridge. Never linked into the product or its public ABI.
use od_host::tools_disk::{ReleaseManifest, SnapshotError, ToolsDiskSnapshot, VerifyError};
use od_machine::{NvmeBackend, NvmeConfig, NvmeDevice};
use std::ffi::{CStr, c_char};
use std::fs::File;
use std::os::fd::FromRawFd;

const PATHS: [&str; 3] = [
    "ODTOOLS/WINDOWS/X64/OpenDesktopClipboardBridge.exe",
    "ODTOOLS/WINDOWS/X64/OpenDesktopGuestAgent.exe",
    "ODTOOLS/WINDOWS/X64/install.ps1",
];

// fd is duplicated: its owner remains responsible for closing it. Inputs are
// fixed-length buffers originating in the test Swift process.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fixture_snapshot_capture(
    fd: i32,
    size: u64,
    release: *const c_char,
    hashes: *const u8,
    output: *mut *mut ToolsDiskSnapshot,
) -> i32 {
    if release.is_null() || hashes.is_null() || output.is_null() {
        return 1;
    }
    unsafe { *output = std::ptr::null_mut() };
    let release = match unsafe { CStr::from_ptr(release) }.to_str() {
        Ok(v) => v,
        Err(_) => return 1,
    };
    let hashes = unsafe { std::slice::from_raw_parts(hashes, 128) };
    let expected: [u8; 32] = hashes[..32].try_into().unwrap();
    let manifest = ReleaseManifest {
        release: release.to_owned(),
        files: PATHS
            .iter()
            .enumerate()
            .map(|(i, p)| (*p, hashes[32 + i * 32..64 + i * 32].try_into().unwrap()))
            .collect(),
    };
    let duplicate = unsafe { libc::dup(fd) };
    if duplicate < 0 {
        return 1;
    }
    let file = unsafe { File::from_raw_fd(duplicate) };
    let snapshot = match ToolsDiskSnapshot::capture_file(file, &expected, &manifest) {
        Ok(v) => v,
        Err(SnapshotError::NotReadOnly) => return 2,
        Err(SnapshotError::NotRegularFile) => return 3,
        Err(SnapshotError::Verify(VerifyError::Corrupt("image_hash_mismatch"))) => return 4,
        Err(SnapshotError::Verify(VerifyError::Corrupt("tools_hash_mismatch"))) => return 5,
        Err(_) => return 1,
    };
    if snapshot.sector_count().checked_mul(512) != Some(size) {
        return 6;
    }
    unsafe { *output = Box::into_raw(Box::new(snapshot)) };
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fixture_snapshot_probe(
    snapshot: *mut ToolsDiskSnapshot,
    expected: *const u8,
    len: usize,
) -> i32 {
    if snapshot.is_null() || expected.is_null() {
        return 1;
    }
    let snapshot = unsafe { &mut *snapshot };
    if snapshot.sector_count().checked_mul(512) != Some(len as u64) {
        return 1;
    }
    let mut bytes = vec![0; len];
    if snapshot.read_sectors(0, &mut bytes).is_err()
        || bytes != unsafe { std::slice::from_raw_parts(expected, len) }
        || snapshot.write_sectors(0, &[0; 512]).is_ok()
        || snapshot.flush().is_err()
    {
        return 1;
    }
    0
}

// Consumes the handle on success or failure; attach transfers the exact snapshot.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fixture_snapshot_attach(snapshot: *mut ToolsDiskSnapshot) -> i32 {
    if snapshot.is_null() {
        return 1;
    }
    let snapshot = unsafe { Box::from_raw(snapshot) };
    let Ok((_device, handle)) = NvmeDevice::new_with_handle(NvmeConfig::default()) else {
        return 1;
    };
    if snapshot.attach(&handle).is_ok() {
        0
    } else {
        1
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fixture_snapshot_free(snapshot: *mut ToolsDiskSnapshot) {
    if !snapshot.is_null() {
        drop(unsafe { Box::from_raw(snapshot) });
    }
}
