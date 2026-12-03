//! Prepared tools media C ABI. Metadata is trusted by the caller, not authenticated here.
use std::fs::File;
use std::os::fd::FromRawFd;
use std::sync::Mutex;

use crate::tools_disk::{ReleaseManifest, SnapshotError, ToolsDiskSnapshot, VerifyError};

const OK: u32 = 0;
const INVALID_ARGUMENT: u32 = 1;
const IO_ERROR: u32 = 2;
const NOT_READ_ONLY: u32 = 3;
const NOT_REGULAR_FILE: u32 = 4;
const TOO_LARGE: u32 = 5;
const INVALID_IMAGE: u32 = 6;
const IMAGE_HASH_MISMATCH: u32 = 7;
const SIZE_MISMATCH: u32 = 8;
const BUSY: u32 = 9;
const INVALID_HANDLE: u32 = 10;
const HANDLE_EXHAUSTED: u32 = 11;
const MAX_IMAGE: u64 = 128 * 1024 * 1024;
const PATHS: [&str; 3] = [
    "ODTOOLS/WINDOWS/X64/OpenDesktopClipboardBridge.exe",
    "ODTOOLS/WINDOWS/X64/OpenDesktopGuestAgent.exe",
    "ODTOOLS/WINDOWS/X64/install.ps1",
];

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Metadata {
    struct_size: u32,
    flags: u32,
    image_size_bytes: u64,
    release_len: u32,
    reserved0: u32,
    release: [u8; 128],
    image_sha256: [u8; 32],
    clipboard_bridge_sha256: [u8; 32],
    guest_agent_sha256: [u8; 32],
    installer_sha256: [u8; 32],
    reserved1: [u8; 8],
}

enum Slot {
    Empty,
    Preparing,
    Ready(u64, ToolsDiskSnapshot),
    Transferring(u64),
}
struct Registry {
    slot: Slot,
    next: Option<u64>,
}
static REGISTRY: Mutex<Registry> = Mutex::new(Registry {
    slot: Slot::Empty,
    next: Some(1),
});

struct Reservation;
impl Reservation {
    fn acquire() -> Result<Self, u32> {
        let mut registry = REGISTRY.lock().expect("tools media registry poisoned");
        if !matches!(registry.slot, Slot::Empty) {
            return Err(BUSY);
        }
        registry.slot = Slot::Preparing;
        Ok(Self)
    }
    fn publish(self, snapshot: ToolsDiskSnapshot) -> Result<u64, u32> {
        let mut registry = REGISTRY.lock().expect("tools media registry poisoned");
        let token = match registry.next {
            Some(token) => token,
            None => {
                drop(registry);
                return Err(HANDLE_EXHAUSTED);
            }
        };
        registry.next = token.checked_add(1);
        registry.slot = Slot::Ready(token, snapshot);
        std::mem::forget(self);
        Ok(token)
    }
}
impl Drop for Reservation {
    fn drop(&mut self) {
        let mut registry = REGISTRY.lock().expect("tools media registry poisoned");
        assert!(matches!(registry.slot, Slot::Preparing));
        registry.slot = Slot::Empty;
    }
}

/// Holds the original snapshot until attachment succeeds or this guard is dropped.
/// Only the exact ready token can acquire the transfer reservation.
#[allow(dead_code)] // Used by the future product session, not exported through C.
pub(crate) struct MediaTransfer {
    token: u64,
    snapshot: Option<ToolsDiskSnapshot>,
}

#[allow(dead_code)]
impl MediaTransfer {
    pub(crate) fn byte_len(&self) -> u64 {
        self.snapshot
            .as_ref()
            .expect("transfer snapshot missing")
            .byte_len()
    }
    pub(crate) fn reserve(token: u64) -> Result<Self, u32> {
        let mut registry = REGISTRY.lock().expect("tools media registry poisoned");
        match &registry.slot {
            Slot::Transferring(current) if *current == token => return Err(BUSY),
            Slot::Ready(current, _) if *current == token => {}
            _ => return Err(INVALID_HANDLE),
        }
        let Slot::Ready(_, snapshot) =
            std::mem::replace(&mut registry.slot, Slot::Transferring(token))
        else {
            unreachable!("checked ready slot")
        };
        Ok(Self {
            token,
            snapshot: Some(snapshot),
        })
    }

    /// Attach is the irreversible commit. All remaining fallible setup must precede it.
    pub(crate) fn attach(
        self,
        handle: &od_machine::NvmeHandle,
    ) -> Result<(), od_machine::NvmeAttachError> {
        self.try_attach(handle).map_err(|(error, _transfer)| error)
    }

    /// Return the reservation on refusal so the worker can drop the temporary board first.
    pub(crate) fn try_attach(
        self,
        handle: &od_machine::NvmeHandle,
    ) -> Result<(), (od_machine::NvmeAttachError, Self)> {
        match self.try_attach_deferred(handle) {
            Ok(transfer) => {
                transfer.commit(|| {});
                Ok(())
            }
            Err(error) => Err(error),
        }
    }
    pub(crate) fn try_attach_deferred(
        mut self,
        handle: &od_machine::NvmeHandle,
    ) -> Result<Self, (od_machine::NvmeAttachError, Self)> {
        // Holding the mutex across the ownership move poisons the registry on panic;
        // a lost snapshot must never look like a safely recoverable refusal.
        let registry = REGISTRY.lock().expect("tools media registry poisoned");
        assert!(matches!(registry.slot, Slot::Transferring(token) if token == self.token));
        let snapshot = self.snapshot.take().expect("transfer snapshot missing");
        match snapshot.try_attach(handle) {
            Ok(()) => {
                drop(registry);
                Ok(self)
            }
            Err((error, snapshot)) => {
                self.snapshot = Some(snapshot);
                drop(registry);
                Err((error, self))
            }
        }
    }
    pub(crate) fn commit(self, publish: impl FnOnce()) {
        assert!(self.snapshot.is_none());
        let mut registry = REGISTRY.lock().expect("tools media registry poisoned");
        assert!(matches!(registry.slot, Slot::Transferring(token) if token == self.token));
        publish();
        registry.slot = Slot::Empty;
        std::mem::forget(self);
    }
}

impl Drop for MediaTransfer {
    fn drop(&mut self) {
        if self.snapshot.is_none() {
            panic!("attached media receipt lost before commit");
        }
        if let Some(snapshot) = self.snapshot.take() {
            let mut registry = REGISTRY.lock().expect("tools media registry poisoned");
            assert!(matches!(registry.slot, Slot::Transferring(token) if token == self.token));
            registry.slot = Slot::Ready(self.token, snapshot);
        }
    }
}

fn ranges_valid(metadata: *const Metadata, out: *mut u64) -> bool {
    let m = metadata as usize;
    let o = out as usize;
    if m == 0 || o == 0 || !m.is_multiple_of(8) || !o.is_multiple_of(8) {
        return false;
    }
    match (
        m.checked_add(std::mem::size_of::<Metadata>()),
        o.checked_add(8),
    ) {
        (Some(me), Some(oe)) => me <= o || oe <= m,
        _ => false,
    }
}

fn valid_metadata(m: &Metadata) -> bool {
    let len = m.release_len as usize;
    m.struct_size == 288
        && m.flags == 0
        && m.reserved0 == 0
        && m.reserved1 == [0; 8]
        && m.image_size_bytes > 0
        && m.image_size_bytes <= MAX_IMAGE
        && m.image_size_bytes.is_multiple_of(512)
        && (1..=128).contains(&len)
        && m.release[len..].iter().all(|&b| b == 0)
        && m.release[..len]
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(b))
        && &m.release[..len] != b"."
        && &m.release[..len] != b".."
}

fn error_status(error: SnapshotError) -> u32 {
    match error {
        SnapshotError::Io(_) => IO_ERROR,
        SnapshotError::NotReadOnly => NOT_READ_ONLY,
        SnapshotError::NotRegularFile => NOT_REGULAR_FILE,
        SnapshotError::TooLarge => TOO_LARGE,
        SnapshotError::Verify(VerifyError::Corrupt("image_hash_mismatch")) => IMAGE_HASH_MISMATCH,
        SnapshotError::InvalidSize | SnapshotError::Verify(_) => INVALID_IMAGE,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn od_tools_media_abi_version() -> u32 {
    0x0001_0000
}

/// Caller must provide live, stable, appropriately sized memory, and keep the borrowed FD open.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn od_tools_media_prepare_v1(
    source_fd: i32,
    metadata: *const Metadata,
    out_handle: *mut u64,
) -> u32 {
    if !ranges_valid(metadata, out_handle) {
        return INVALID_ARGUMENT;
    }
    // SAFETY: The caller guarantees both checked ranges are live for this call.
    unsafe {
        out_handle.write(0);
    }
    // SAFETY: The checked metadata pointer is aligned and the caller guarantees readable memory.
    let metadata = unsafe { metadata.read() };
    if !valid_metadata(&metadata) || source_fd < 0 {
        return INVALID_ARGUMENT;
    }
    let reservation = match Reservation::acquire() {
        Ok(r) => r,
        Err(e) => return e,
    };
    // SAFETY: fcntl does not take ownership of the borrowed caller descriptor.
    let duplicate = unsafe { libc::fcntl(source_fd, libc::F_DUPFD_CLOEXEC, 0) };
    if duplicate < 0 {
        return IO_ERROR;
    }
    // SAFETY: fcntl returned a newly owned descriptor.
    let file = unsafe { File::from_raw_fd(duplicate) };
    let release = String::from_utf8(metadata.release[..metadata.release_len as usize].to_vec())
        .expect("validated ASCII release");
    let manifest = ReleaseManifest {
        release,
        files: vec![
            (PATHS[0], metadata.clipboard_bridge_sha256),
            (PATHS[1], metadata.guest_agent_sha256),
            (PATHS[2], metadata.installer_sha256),
        ],
    };
    let snapshot = match ToolsDiskSnapshot::capture_file(file, &metadata.image_sha256, &manifest) {
        Ok(snapshot) => snapshot,
        Err(error) => return error_status(error),
    };
    if snapshot.byte_len() != metadata.image_size_bytes {
        return SIZE_MISMATCH;
    }
    let token = match reservation.publish(snapshot) {
        Ok(token) => token,
        Err(error) => return error,
    };
    // SAFETY: The caller keeps the output range writable for the whole call.
    unsafe {
        out_handle.write(token);
    }
    OK
}

#[unsafe(no_mangle)]
pub extern "C" fn od_tools_media_release_v1(handle: u64) -> u32 {
    let mut registry = REGISTRY.lock().expect("tools media registry poisoned");
    if !matches!(&registry.slot, Slot::Ready(token, _) if *token == handle) {
        return INVALID_HANDLE;
    }
    let removed = std::mem::replace(&mut registry.slot, Slot::Empty);
    if let Slot::Ready(_, snapshot) = removed {
        drop(snapshot);
    }
    drop(registry);
    OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use od_machine::{
        AccessWidth, BusDevice, DeviceAccess, IoSpace, NvmeBackend, NvmeConfig, NvmeDevice,
    };
    use std::mem::{align_of, offset_of, size_of};

    static TEST_REGISTRY: Mutex<()> = Mutex::new(());

    fn metadata() -> Metadata {
        Metadata {
            struct_size: 288,
            flags: 0,
            image_size_bytes: 512,
            release_len: 3,
            reserved0: 0,
            release: {
                let mut b = [0; 128];
                b[..3].copy_from_slice(b"1.0");
                b
            },
            image_sha256: [0; 32],
            clipboard_bridge_sha256: [0; 32],
            guest_agent_sha256: [0; 32],
            installer_sha256: [0; 32],
            reserved1: [0; 8],
        }
    }

    #[test]
    fn session_registry_restores_exact_media_on_failed_create() {
        use crate::product_session_registry::Registry;
        use crate::product_session_worker::tests::image;
        let _test_registry = TEST_REGISTRY.lock().unwrap();
        let snapshot = ToolsDiskSnapshot::registry_test_sized_snapshot(1024 * 1024);
        let address = snapshot.registry_test_address();
        let token = Reservation::acquire().unwrap().publish(snapshot).unwrap();
        let sessions = Registry::new();
        assert!(
            sessions
                .create(vec![0; 4 * 1024 * 1024], 128 * 1024 * 1024, 0, Some(token))
                .is_err()
        );
        {
            let registry = REGISTRY.lock().unwrap();
            match &registry.slot {
                Slot::Ready(restored_token, snapshot) => {
                    assert_eq!(*restored_token, token);
                    assert_eq!(snapshot.registry_test_address(), address);
                }
                _ => panic!("snapshot was not restored"),
            }
        }
        let session = sessions
            .create(image(), 128 * 1024 * 1024, 0, Some(token))
            .unwrap();
        assert!(matches!(REGISTRY.lock().unwrap().slot, Slot::Empty));
        sessions.destroy(session).unwrap();
        assert_eq!(od_tools_media_release_v1(token), INVALID_HANDLE);
    }

    #[test]
    fn worker_restores_original_media_on_bad_firmware_and_consumes_on_success() {
        use crate::product_session_worker::{Worker, tests::image};
        let _test_registry = TEST_REGISTRY.lock().unwrap();
        let snapshot = ToolsDiskSnapshot::registry_test_sized_snapshot(1024 * 1024);
        let address = snapshot.registry_test_address();
        let token = Reservation::acquire().unwrap().publish(snapshot).unwrap();
        let media = MediaTransfer::reserve(token).unwrap();
        assert!(
            Worker::create(vec![0; 4 * 1024 * 1024], 128 * 1024 * 1024, 0, Some(media)).is_err()
        );
        {
            let registry = REGISTRY.lock().unwrap();
            match &registry.slot {
                Slot::Ready(t, restored) => {
                    assert_eq!(*t, token);
                    assert_eq!(restored.registry_test_address(), address);
                }
                _ => panic!("snapshot was not restored"),
            }
        }
        let media = MediaTransfer::reserve(token).unwrap();
        let mut worker = Worker::create(image(), 128 * 1024 * 1024, 0, Some(media)).unwrap();
        assert!(matches!(REGISTRY.lock().unwrap().slot, Slot::Transferring(t) if t == token));
        worker.take_pending_media().unwrap().commit(|| {});
        assert!(matches!(REGISTRY.lock().unwrap().slot, Slot::Empty));
        drop(worker);
    }

    #[test]
    fn transfer_reserves_rolls_back_and_commits_original_snapshot() {
        let _test_registry = TEST_REGISTRY.lock().unwrap();
        let snapshot = ToolsDiskSnapshot::registry_test_snapshot();
        let address = snapshot.registry_test_address();
        let token = Reservation::acquire().unwrap().publish(snapshot).unwrap();
        assert!(matches!(MediaTransfer::reserve(0), Err(INVALID_HANDLE)));
        let transfer = MediaTransfer::reserve(token).unwrap();
        assert!(matches!(MediaTransfer::reserve(token), Err(BUSY)));
        assert!(matches!(
            MediaTransfer::reserve(token + 1),
            Err(INVALID_HANDLE)
        ));
        let preparing = std::thread::spawn(|| {
            let mut output = 99;
            let status = unsafe { od_tools_media_prepare_v1(i32::MAX, &metadata(), &mut output) };
            (status, output)
        });
        let releasing = std::thread::spawn(move || od_tools_media_release_v1(token));
        assert_eq!(preparing.join().unwrap(), (BUSY, 0));
        assert_eq!(releasing.join().unwrap(), INVALID_HANDLE);
        drop(transfer);
        let transfer = MediaTransfer::reserve(token).unwrap();
        assert_eq!(
            transfer.snapshot.as_ref().unwrap().registry_test_address(),
            address
        );

        let (mut device, handle) = NvmeDevice::new_with_handle(NvmeConfig::default()).unwrap();
        for (offset, width, value) in [
            (0x24, AccessWidth::Dword, 15 | (15 << 16)),
            (0x28, AccessWidth::Qword, 0x10000),
            (0x30, AccessWidth::Qword, 0x20000),
            (0x14, AccessWidth::Dword, 1 | (6 << 16) | (4 << 20)),
        ] {
            device
                .write(
                    DeviceAccess {
                        space: IoSpace::Mmio,
                        offset,
                        width,
                    },
                    value,
                )
                .unwrap();
        }
        assert_eq!(
            transfer.attach(&handle),
            Err(od_machine::NvmeAttachError::ControllerEnabled)
        );
        let mut transfer = MediaTransfer::reserve(token).unwrap();
        let snapshot = transfer.snapshot.as_mut().unwrap();
        assert_eq!(snapshot.registry_test_address(), address);
        let mut bytes = [1; 512];
        snapshot.read_sectors(0, &mut bytes).unwrap();
        assert_eq!(bytes, [0; 512]);
        let (_device, handle) = NvmeDevice::new_with_handle(NvmeConfig::default()).unwrap();
        assert_eq!(transfer.attach(&handle), Ok(()));
        assert_eq!(od_tools_media_release_v1(token), INVALID_HANDLE);
        assert!(matches!(MediaTransfer::reserve(token), Err(INVALID_HANDLE)));
        let next = Reservation::acquire()
            .unwrap()
            .publish(ToolsDiskSnapshot::registry_test_snapshot())
            .unwrap();
        assert_ne!(next, token);
        assert_eq!(od_tools_media_release_v1(next), OK);
    }

    #[test]
    fn layout_validation_and_registry_failure_paths() {
        let _test_registry = TEST_REGISTRY.lock().unwrap();
        assert_eq!((size_of::<Metadata>(), align_of::<Metadata>()), (288, 8));
        assert_eq!(offset_of!(Metadata, release), 24);
        assert_eq!(offset_of!(Metadata, image_sha256), 152);
        assert_eq!(offset_of!(Metadata, clipboard_bridge_sha256), 184);
        assert_eq!(offset_of!(Metadata, guest_agent_sha256), 216);
        assert_eq!(offset_of!(Metadata, installer_sha256), 248);
        assert_eq!(offset_of!(Metadata, reserved1), 280);
        let mut m = metadata();
        assert!(valid_metadata(&m));
        m.release[3] = 1;
        assert!(!valid_metadata(&m));
        m.release[3] = 0;
        m.release_len = 0;
        assert!(!valid_metadata(&m));
        m.release_len = 129;
        assert!(!valid_metadata(&m));
        m.release_len = 3;
        m.release[0] = b'/';
        assert!(!valid_metadata(&m));
        m.release[0] = b'1';
        m.reserved1[7] = 1;
        assert!(!valid_metadata(&m));
        m.reserved1[7] = 0;
        m.image_size_bytes = MAX_IMAGE + 512;
        assert!(!valid_metadata(&m));
        m.image_size_bytes = 512;
        let mut out = 99;
        unsafe {
            assert_eq!(
                od_tools_media_prepare_v1(-1, &m, &mut out),
                INVALID_ARGUMENT
            );
            assert_eq!(out, 0);
            out = 99;
            assert_eq!(
                od_tools_media_prepare_v1(-1, std::ptr::null(), &mut out),
                INVALID_ARGUMENT
            );
            assert_eq!(out, 99);
            assert_eq!(
                od_tools_media_prepare_v1(-1, &m, (&m as *const Metadata).cast_mut().cast()),
                INVALID_ARGUMENT
            );
            assert_eq!(od_tools_media_prepare_v1(i32::MAX, &m, &mut out), IO_ERROR);
            assert_eq!(out, 0);
        }
        let stale = Reservation::acquire()
            .unwrap()
            .publish(ToolsDiskSnapshot::registry_test_snapshot())
            .unwrap();
        assert_eq!(od_tools_media_release_v1(stale), OK);
        let reservation = Reservation::acquire().unwrap();
        assert!(matches!(Reservation::acquire(), Err(BUSY)));
        let preparing = std::thread::spawn(move || {
            let metadata = metadata();
            let mut output = 123;
            let status = unsafe { od_tools_media_prepare_v1(i32::MAX, &metadata, &mut output) };
            (status, output)
        });
        let releasing = std::thread::spawn(move || od_tools_media_release_v1(stale));
        assert_eq!(preparing.join().unwrap(), (BUSY, 0));
        assert_eq!(releasing.join().unwrap(), INVALID_HANDLE);
        assert!(matches!(Reservation::acquire(), Err(BUSY)));
        let token = reservation
            .publish(ToolsDiskSnapshot::registry_test_snapshot())
            .unwrap();
        assert_eq!(od_tools_media_release_v1(token), OK);
        assert!(Reservation::acquire().is_ok());
        assert_eq!(od_tools_media_release_v1(0), INVALID_HANDLE);
        {
            let mut registry = REGISTRY.lock().unwrap();
            registry.next = Some(u64::MAX);
        }
        let last = Reservation::acquire()
            .unwrap()
            .publish(ToolsDiskSnapshot::registry_test_snapshot())
            .unwrap();
        assert_eq!(last, u64::MAX);
        assert_eq!(od_tools_media_release_v1(last), OK);
        assert_eq!(
            Reservation::acquire()
                .unwrap()
                .publish(ToolsDiskSnapshot::registry_test_snapshot()),
            Err(HANDLE_EXHAUSTED)
        );
        assert!(Reservation::acquire().is_ok());
        REGISTRY.lock().unwrap().next = Some(1);
    }
}
