//! Attach Simple File System to the FAT volumes of storage's ESP and Basic Data partition handles.

use core::{ffi::c_void, mem::size_of, ptr, slice};

use crate::{
    block::{
        block_io::{BLOCK_IO_PROTOCOL_GUID, BlockIo},
        disk_io::{DISK_IO_PROTOCOL_GUID, DiskIo},
        partition_gpt::{BASIC_DATA_PARTITION, SYSTEM_PARTITION},
        storage::{PARTITION_INFO_PROTOCOL_GUID, PartitionInfo},
    },
    bs::{
        boot_services_active,
        memory::{allocate_pool, free_pool},
    },
    fat::{Entry, ReadAt, Volume},
    mem::map::MemoryType,
    uefi::{
        guid::Guid,
        status::Status,
        system_table::{BootServices, SystemTable},
        types::Handle,
    },
};

use super::file::new_handle;
pub use super::{
    file::FileProtocol,
    info::{FILE_INFO_GUID, FILE_SYSTEM_INFO_GUID, FileInfo, FileSystemInfo},
};

pub const SIMPLE_FILE_SYSTEM_PROTOCOL_GUID: Guid = Guid {
    data1: 0x964e_5b22,
    data2: 0x6459,
    data3: 0x11d2,
    data4: [0x8e, 0x39, 0, 0xa0, 0xc9, 0x69, 0x72, 0x3b],
};

#[repr(C)]
pub struct SimpleFileSystem {
    pub revision: u64,
    pub open_volume: unsafe extern "efiapi" fn(*mut Self, *mut *mut FileProtocol) -> Status,
}

#[repr(C)]
pub(super) struct Mounted {
    protocol: SimpleFileSystem,
    pub(super) volume: Volume,
    pub(super) disk: Disk,
}

#[derive(Clone, Copy)]
pub(super) struct Disk {
    interface: *mut DiskIo,
    media_id: u32,
}

impl ReadAt for Disk {
    fn read_at(&mut self, offset: u64, out: &mut [u8]) -> Result<(), Status> {
        // SAFETY: the published partition handle (ESP or Basic Data) owns the live Disk I/O
        // protocol.
        let status = unsafe {
            ((*self.interface).read_disk)(
                self.interface,
                self.media_id,
                offset,
                out.len(),
                out.as_mut_ptr(),
            )
        };
        check(status)
    }
}

pub(super) fn check(status: Status) -> Result<(), Status> {
    if status == Status::SUCCESS {
        Ok(())
    } else {
        Err(status)
    }
}

unsafe extern "efiapi" fn open_volume(
    this: *mut SimpleFileSystem,
    out: *mut *mut FileProtocol,
) -> Status {
    if this.is_null() || out.is_null() {
        return Status::INVALID_PARAMETER;
    }
    #[cfg(target_os = "none")]
    unsafe {
        crate::bs::event::poll_due_events()
    };
    if !unsafe { boot_services_active() } {
        return Status::NOT_READY;
    }
    // SAFETY: the protocol is at offset zero of its pinned mount record.
    let mounted = unsafe { &*this.cast::<Mounted>() };
    match new_handle(mounted, Entry::root()) {
        Ok(file) => {
            unsafe { out.write(file) };
            Status::SUCCESS
        }
        Err(status) => status,
    }
}

unsafe fn interface<T>(boot: &BootServices, handle: Handle, guid: &Guid) -> Result<*mut T, Status> {
    let mut value = ptr::null_mut();
    check(unsafe { (boot.handle_protocol)(handle, guid, &mut value) })?;
    if value.is_null() {
        Err(Status::DEVICE_ERROR)
    } else {
        Ok(value.cast())
    }
}

/// GPT partition types whose FAT volume gets Simple File System, in mount order (S7-32 slice V).
/// Every ESP is mounted before every Microsoft Basic Data partition: the boot manager takes the
/// volumes in the order of their Simple File System bindings, so an ESP keeps its precedence for
/// `\EFI\BOOT\BOOTX64.EFI`. A Basic Data partition holds the converted installation medium, which
/// Windows Setup reads only from a volume with a drive letter (ADR-0012).
const VOLUME_TYPES: [Guid; 2] = [SYSTEM_PARTITION, BASIC_DATA_PARTITION];

/// Whether a partition carries a volume to mount: an ESP that Partition Info marks as the system
/// partition, or a Microsoft Basic Data partition. The Basic Data attribute bits 60–63 (read-only,
/// shadow copy, hidden, no drive letter) are not interpreted. A partition with the No Block I/O
/// attribute has no handle at all (storage.rs).
fn carries_volume(info: &PartitionInfo) -> bool {
    let kind = info.partition.partition_type;
    (kind == SYSTEM_PARTITION && info.system != 0) || kind == BASIC_DATA_PARTITION
}

unsafe fn mount(boot: &BootServices, mut handle: Handle) -> Result<(), Status> {
    let info =
        unsafe { &*interface::<PartitionInfo>(boot, handle, &PARTITION_INFO_PROTOCOL_GUID)? };
    if !carries_volume(info) {
        return Ok(());
    }
    let block = unsafe { &*interface::<BlockIo>(boot, handle, &BLOCK_IO_PROTOCOL_GUID)? };
    let media = unsafe { block.media.as_ref() }.ok_or(Status::DEVICE_ERROR)?;
    if media.logical_partition == 0 || media.media_present == 0 {
        return Ok(());
    }
    let byte_count = media
        .last_block
        .checked_add(1)
        .and_then(|blocks| blocks.checked_mul(u64::from(media.block_size)))
        .ok_or(Status::DEVICE_ERROR)?;
    let mut disk = Disk {
        interface: unsafe { interface::<DiskIo>(boot, handle, &DISK_IO_PROTOCOL_GUID) }?,
        media_id: media.media_id,
    };
    let volume = match Volume::mount(&mut disk, byte_count) {
        Ok(volume) => volume,
        Err(Status::UNSUPPORTED | Status::VOLUME_CORRUPTED | Status::NO_MEDIA) => return Ok(()),
        Err(error) => return Err(error),
    };
    let mut pointer = ptr::null_mut();
    check(unsafe {
        allocate_pool(
            MemoryType::BOOT_SERVICES_DATA,
            size_of::<Mounted>(),
            &mut pointer,
        )
    })?;
    let mounted = pointer.cast::<Mounted>();
    unsafe {
        mounted.write(Mounted {
            protocol: SimpleFileSystem {
                revision: 0x0001_0000,
                open_volume,
            },
            volume,
            disk,
        })
    };
    let status = unsafe {
        (boot.install_protocol_interface)(
            &mut handle,
            &SIMPLE_FILE_SYSTEM_PROTOCOL_GUID,
            0,
            pointer,
        )
    };
    if status != Status::SUCCESS {
        // InstallProtocolInterface leaves the existing device handle undisturbed on failure.
        unsafe { free_pool(pointer) };
    }
    check(status)
}

/// # Safety
/// The BSP calls this with a live System Table before starting any EFI applications.
pub unsafe fn install(system: *mut SystemTable) -> Status {
    let boot = unsafe { &*(*system).boot_services };
    for kind in &VOLUME_TYPES {
        let status = unsafe { mount_type(boot, kind) };
        if status != Status::SUCCESS {
            return status;
        }
    }
    Status::SUCCESS
}

/// Mounts the partitions whose type marker (installed by storage.rs) is `kind`, in the order of
/// their handles.
unsafe fn mount_type(boot: &BootServices, kind: &Guid) -> Status {
    let mut count = 0;
    let mut handles = ptr::null_mut();
    let status =
        unsafe { (boot.locate_handle_buffer)(2, kind, ptr::null_mut(), &mut count, &mut handles) };
    if status == Status::NOT_FOUND {
        return Status::SUCCESS;
    }
    if status != Status::SUCCESS || count == 0 || handles.is_null() {
        return if status == Status::SUCCESS {
            Status::DEVICE_ERROR
        } else {
            status
        };
    }
    let result = unsafe { slice::from_raw_parts(handles, count) }
        .iter()
        .try_for_each(|&handle| unsafe { mount(boot, handle) });
    let freed = unsafe { (boot.free_pool)(handles.cast()) };
    result.err().unwrap_or(freed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::{block_io::BlockMedia, partition_gpt::Partition};
    use std::{boxed::Box, cell::RefCell, vec::Vec};

    /// The fake handle database of one test: the partition handles in creation order, the type
    /// markers `install` located, in order, and the handles whose Block I/O `mount` asked for,
    /// that is, the partitions that passed the type check.
    #[derive(Default)]
    struct Fake {
        partitions: Vec<(Handle, &'static PartitionInfo)>,
        located: Vec<Guid>,
        reached: Vec<Handle>,
        block: Option<&'static BlockIo>,
    }

    std::thread_local! {
        static FAKE: RefCell<Fake> = RefCell::new(Fake::default());
    }

    unsafe extern "efiapi" fn locate(
        search: u32,
        protocol: *const Guid,
        _: *mut c_void,
        count: *mut usize,
        buffer: *mut *mut Handle,
    ) -> Status {
        // No panic here: it would not unwind out of an `efiapi` function.
        if search != 2 {
            return Status::INVALID_PARAMETER;
        }
        let kind = unsafe { protocol.read() };
        let handles: Vec<Handle> = FAKE.with_borrow_mut(|fake| {
            fake.located.push(kind);
            fake.partitions
                .iter()
                .filter(|(_, info)| info.partition.partition_type == kind)
                .map(|&(handle, _)| handle)
                .collect()
        });
        if handles.is_empty() {
            return Status::NOT_FOUND;
        }
        unsafe {
            count.write(handles.len());
            buffer.write(Box::leak(handles.into_boxed_slice()).as_mut_ptr());
        }
        Status::SUCCESS
    }

    unsafe extern "efiapi" fn handle_protocol(
        handle: Handle,
        protocol: *const Guid,
        out: *mut *mut c_void,
    ) -> Status {
        let protocol = unsafe { protocol.read() };
        let found: Option<*const c_void> = FAKE.with_borrow_mut(|fake| {
            if protocol == PARTITION_INFO_PROTOCOL_GUID {
                fake.partitions
                    .iter()
                    .find(|&&(known, _)| known == handle)
                    .map(|&(_, info)| ptr::from_ref(info).cast())
            } else if protocol == BLOCK_IO_PROTOCOL_GUID {
                fake.reached.push(handle);
                fake.block.map(|block| ptr::from_ref(block).cast())
            } else {
                None
            }
        });
        match found {
            Some(interface) => {
                unsafe { out.write(interface.cast_mut()) };
                Status::SUCCESS
            }
            None => Status::UNSUPPORTED,
        }
    }

    unsafe extern "efiapi" fn keep(_: *mut c_void) -> Status {
        Status::SUCCESS
    }

    unsafe extern "efiapi" fn no_reset(_: *mut BlockIo, _: u8) -> Status {
        Status::UNSUPPORTED
    }

    unsafe extern "efiapi" fn no_read(
        _: *mut BlockIo,
        _: u32,
        _: u64,
        _: usize,
        _: *mut u8,
    ) -> Status {
        Status::UNSUPPORTED
    }

    unsafe extern "efiapi" fn no_write(
        _: *mut BlockIo,
        _: u32,
        _: u64,
        _: usize,
        _: *const u8,
    ) -> Status {
        Status::UNSUPPORTED
    }

    unsafe extern "efiapi" fn no_flush(_: *mut BlockIo) -> Status {
        Status::UNSUPPORTED
    }

    fn info(kind: Guid, system: u8, attributes: u64) -> &'static PartitionInfo {
        // SAFETY: Partition Info holds only integers and arrays of them; zero is a valid value.
        let mut info: PartitionInfo = unsafe { core::mem::zeroed() };
        info.revision = 0x0001_0000;
        info.partition_type = 2;
        info.system = system;
        info.partition = Partition {
            partition_type: kind,
            attributes,
            ..info.partition
        };
        Box::leak(Box::new(info))
    }

    /// Block I/O of a partition without media: `mount` stops at it before reading the volume.
    fn absent_media() -> &'static BlockIo {
        let media = Box::leak(Box::new(BlockMedia {
            media_id: 1,
            removable_media: 0,
            media_present: 0,
            logical_partition: 1,
            read_only: 0,
            write_caching: 0,
            block_size: 512,
            io_align: 1,
            last_block: 31,
            lowest_aligned_lba: 0,
            logical_blocks_per_physical_block: 1,
        }));
        Box::leak(Box::new(BlockIo {
            revision: 0x0002_0001,
            media,
            reset: no_reset,
            read_blocks: no_read,
            write_blocks: no_write,
            flush_blocks: no_flush,
        }))
    }

    /// Runs `install` against the fake handle database.
    fn install_on_fake() -> Status {
        let mut boot = BootServices::diagnostic();
        boot.locate_handle_buffer = locate;
        boot.handle_protocol = handle_protocol;
        boot.free_pool = keep;
        let mut system = SystemTable::diagnostic(ptr::null(), ptr::null_mut(), &mut boot);
        unsafe { install(&mut system) }
    }

    /// S7-32 slice V: the volumes of a Basic Data partition are mounted, those of every ESP first.
    /// The handles are created as on a Windows disk, Basic Data before the ESP, so the order comes
    /// from the type passes, not from the handles. A Basic Data partition with the attribute bits
    /// 60–63 set is still mounted; an ESP that Partition Info does not mark as the system partition
    /// and a partition of another type (Microsoft Reserved) are not.
    #[test]
    fn s7_32_v_basic_data_volumes_are_mounted_after_every_esp() {
        const RESERVED: Guid = Guid {
            data1: 0xe3c9_e316,
            data2: 0x0b5c,
            data3: 0x4db8,
            data4: [0x81, 0x7d, 0xf9, 0x2d, 0xf0, 0x02, 0x15, 0xae],
        };
        let handle = |id: usize| ptr::without_provenance_mut::<c_void>(id);
        let windows_flags = 0xf << 60;
        FAKE.with_borrow_mut(|fake| {
            *fake = Fake {
                partitions: Vec::from([
                    (handle(1), info(BASIC_DATA_PARTITION, 0, 0)),
                    (handle(2), info(RESERVED, 0, 0)),
                    (handle(3), info(SYSTEM_PARTITION, 1, 0)),
                    (handle(4), info(SYSTEM_PARTITION, 0, 0)),
                    (handle(5), info(BASIC_DATA_PARTITION, 0, windows_flags)),
                ]),
                block: Some(absent_media()),
                ..Fake::default()
            }
        });
        assert_eq!(install_on_fake(), Status::SUCCESS);
        FAKE.with_borrow(|fake| {
            assert_eq!(fake.located, [SYSTEM_PARTITION, BASIC_DATA_PARTITION]);
            assert_eq!(fake.reached, [handle(3), handle(1), handle(5)]);
        });
    }

    /// The converted installation medium (ADR-0012, S7-32 slice V) has a single Basic Data
    /// partition and no ESP: the ESP pass finds nothing and the Basic Data pass still runs.
    #[test]
    fn s7_32_v_a_disk_without_an_esp_mounts_its_basic_data_volume() {
        let only = ptr::without_provenance_mut::<c_void>(7);
        FAKE.with_borrow_mut(|fake| {
            *fake = Fake {
                partitions: Vec::from([(only, info(BASIC_DATA_PARTITION, 0, 0))]),
                block: Some(absent_media()),
                ..Fake::default()
            }
        });
        assert_eq!(install_on_fake(), Status::SUCCESS);
        FAKE.with_borrow(|fake| {
            assert_eq!(fake.located, [SYSTEM_PARTITION, BASIC_DATA_PARTITION]);
            assert_eq!(fake.reached, [only]);
        });
    }
}
