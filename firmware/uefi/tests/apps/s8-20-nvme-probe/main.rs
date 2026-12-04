#![no_std]
#![no_main]

use core::{arch::asm, ffi::c_void, mem::MaybeUninit, ptr, slice};
use od_firmware::{
    block::block_io::{BLOCK_IO_PROTOCOL_GUID, BlockIo},
    device_path::DEVICE_PATH_PROTOCOL_GUID,
    mem::map::{MemoryDescriptor, MemoryType},
    uefi::{status::Status, system_table::SystemTable, types::Handle},
};
use od_firmware_test_apps::{ascii_to_char16, output};

// This opt-in test app runs only on the S8-20 board contract. Before touching
// any register, its EFI map must describe each entire range as MMIO.
const ECAM: u64 = 0xfc10_0000;
const BARS: [u64; 3] = [0xfc00_4000, 0xfc04_0000, 0xfc04_4000];
const SLOTS: [u64; 3] = [4, 8, 9];

unsafe fn mmio_u32(address: u64) -> u32 {
    unsafe { ptr::with_exposed_provenance::<u32>(address as usize).read_volatile() }
}

unsafe fn mapped(
    map: &MaybeUninit<[MemoryDescriptor; 256]>,
    size: usize,
    stride: usize,
    base: u64,
    length: u64,
) -> bool {
    if stride != size_of::<MemoryDescriptor>() || size > size_of_val(map) || size % stride != 0 {
        return false;
    }
    let Some(end) = base.checked_add(length) else {
        return false;
    };
    for index in 0..size / stride {
        let desc = unsafe { &*map.as_ptr().cast::<MemoryDescriptor>().add(index) };
        let Some(desc_end) = desc
            .number_of_pages
            .checked_mul(4096)
            .and_then(|n| desc.physical_start.checked_add(n))
        else {
            return false;
        };
        if desc.memory_type == MemoryType::MEMORY_MAPPED_IO.raw()
            && desc.physical_start <= base
            && desc_end >= end
        {
            return true;
        }
    }
    false
}

unsafe fn pci_and_state(active: bool) -> bool {
    for index in 0..3 {
        let cfg = ECAM + (SLOTS[index] << 15);
        let id = unsafe { mmio_u32(cfg) };
        let command = unsafe { mmio_u32(cfg + 4) };
        let class = unsafe { mmio_u32(cfg + 8) } >> 8;
        let low = unsafe { mmio_u32(cfg + 0x10) };
        let high = unsafe { mmio_u32(cfg + 0x14) };
        let bar = (u64::from(high) << 32) | u64::from(low & !15);
        if id == u32::MAX
            || id & 0xffff == 0xffff
            || class != 0x010802
            || command & 2 == 0
            || low & 15 != 4
            || bar != BARS[index]
        {
            return false;
        }
        let cc = unsafe { mmio_u32(bar + 0x14) };
        let csts = unsafe { mmio_u32(bar + 0x1c) };
        if csts & 2 != 0 || (cc & 1 != 0) != active || (csts & 1 != 0) != active {
            return false;
        }
    }
    true
}

#[unsafe(no_mangle)]
unsafe extern "efiapi" fn efi_main(image: Handle, system: *mut SystemTable) -> Status {
    if image.is_null() || system.is_null() {
        return Status::INVALID_PARAMETER;
    }
    if unsafe { verify(system) }.is_none() {
        return Status::LOAD_ERROR;
    }
    const LINE: &[u8] = b"OD8 S8-20 three distinct NVMe disks verified\r\n\0";
    let line = ascii_to_char16::<{ LINE.len() }>(LINE);
    if unsafe { output(system, line.as_ptr()) }.is_error() {
        return Status::LOAD_ERROR;
    }
    let boot = unsafe { (*system).boot_services };
    let mut map = MaybeUninit::<[MemoryDescriptor; 256]>::uninit();
    for _ in 0..2 {
        let mut size = size_of_val(&map);
        let (mut key, mut desc_size, mut version) = (0, 0, 0);
        let status = unsafe {
            ((*boot).get_memory_map)(
                &mut size,
                map.as_mut_ptr().cast(),
                &mut key,
                &mut desc_size,
                &mut version,
            )
        };
        if status.is_error() {
            return status;
        }
        if !unsafe { mapped(&map, size, desc_size, ECAM, 0x100000) }
            || BARS
                .iter()
                .any(|&bar| !unsafe { mapped(&map, size, desc_size, bar, 0x4000) })
            || !unsafe { pci_and_state(true) }
        {
            return Status::LOAD_ERROR;
        }
        let status = unsafe { ((*boot).exit_boot_services)(image, key) };
        if status == Status::SUCCESS {
            for byte in b"OD8 S8-20 ExitBootServices ok\r\n" {
                unsafe {
                    asm!("out dx, al", in("dx") 0x3f8u16, in("al") *byte, options(nomem, nostack))
                };
            }
            // EBS callbacks and permission updates leave these MMIO identity mappings
            // intact; this application does not change its mappings.
            if unsafe { pci_and_state(false) } {
                for byte in b"OD8 S8-20 PCI NVMe quiesced\r\n" {
                    unsafe {
                        asm!("out dx, al", in("dx") 0x3f8u16, in("al") *byte, options(nomem, nostack))
                    };
                }
            }
            unsafe { asm!("cli", "2: hlt", "jmp 2b", options(nomem, nostack, noreturn)) }
        }
        if status != Status::INVALID_PARAMETER {
            return status;
        }
    }
    Status::INVALID_PARAMETER
}

unsafe fn verify(system: *mut SystemTable) -> Option<()> {
    let boot = unsafe { (*system).boot_services.as_ref() }?;
    let mut handles = ptr::null_mut::<Handle>();
    let mut count = 0;
    if unsafe {
        (boot.locate_handle_buffer)(
            2,
            &BLOCK_IO_PROTOCOL_GUID,
            ptr::null_mut(),
            &mut count,
            &mut handles,
        )
    } != Status::SUCCESS
        || handles.is_null()
    {
        return None;
    }
    let mut disks = [ptr::null_mut::<BlockIo>(); 3];
    let mut found = 0u8;
    let result = (|| {
        for &handle in unsafe { slice::from_raw_parts(handles, count) } {
            let mut raw = ptr::null_mut::<c_void>();
            if unsafe { (boot.handle_protocol)(handle, &BLOCK_IO_PROTOCOL_GUID, &mut raw) }
                != Status::SUCCESS
                || raw.is_null()
            {
                return None;
            }
            let block = raw.cast::<BlockIo>();
            let media = unsafe { (*block).media.as_ref() }?;
            if media.logical_partition != 0 {
                continue;
            }
            let mut raw_path = ptr::null_mut::<c_void>();
            if unsafe { (boot.handle_protocol)(handle, &DEVICE_PATH_PROTOCOL_GUID, &mut raw_path) }
                != Status::SUCCESS
                || raw_path.is_null()
            {
                return None;
            }
            let path = unsafe { slice::from_raw_parts(raw_path.cast::<u8>(), 38) };
            if path[..4] != [2, 1, 12, 0]
                || path[12..17] != [1, 1, 6, 0, 0]
                || path[18..26] != [3, 23, 16, 0, 1, 0, 0, 0]
                || path[34..38] != [0x7f, 0xff, 4, 0]
            {
                return None;
            }
            let index = match path[17] {
                4 => 0,
                8 => 1,
                9 => 2,
                _ => return None,
            };
            if found & (1 << index) != 0
                || media.block_size != 512
                || media.media_present != 1
                || media.read_only != u8::from(index == 0)
                || media.last_block != [2047, 4095, 81919][index]
            {
                return None;
            }
            let mut data = [0u8; 512];
            if unsafe {
                ((*block).read_blocks)(block, media.media_id, 0, data.len(), data.as_mut_ptr())
            } != Status::SUCCESS
                || &data[..10] != [b"OD8-DISK-0", b"OD8-DISK-1", b"OD8-DISK-2"][index]
            {
                return None;
            }
            disks[index] = block;
            found |= 1 << index;
        }
        if found != 7 {
            return None;
        }
        let mut originals = [[0u8; 512]; 3];
        for index in 0..3 {
            let block = disks[index];
            let id = unsafe { (*(*block).media).media_id };
            if unsafe { ((*block).read_blocks)(block, id, 64, 512, originals[index].as_mut_ptr()) }
                != Status::SUCCESS
            {
                return None;
            }
        }
        let protected = [0x5au8; 512];
        let ro = disks[0];
        let ro_id = unsafe { (*(*ro).media).media_id };
        if unsafe { ((*ro).write_blocks)(ro, ro_id, 64, 512, protected.as_ptr()) }
            != Status::WRITE_PROTECTED
        {
            return None;
        }
        for index in 0..3 {
            let block = disks[index];
            let id = unsafe { (*(*block).media).media_id };
            let mut read = [0u8; 512];
            if unsafe { ((*block).read_blocks)(block, id, 64, 512, read.as_mut_ptr()) }
                != Status::SUCCESS
                || read != originals[index]
            {
                return None;
            }
        }
        for index in 1..3 {
            let block = disks[index];
            let id = unsafe { (*(*block).media).media_id };
            let changed = [0xa0 + index as u8; 512];
            let mut valid =
                unsafe { ((*block).write_blocks)(block, id, 64, 512, changed.as_ptr()) }
                    == Status::SUCCESS;
            let mut read = [0u8; 512];
            for other in 0..3 {
                let other_block = disks[other];
                let other_id = unsafe { (*(*other_block).media).media_id };
                if unsafe {
                    ((*other_block).read_blocks)(other_block, other_id, 64, 512, read.as_mut_ptr())
                } != Status::SUCCESS
                    || read
                        != if other == index {
                            changed
                        } else {
                            originals[other]
                        }
                {
                    valid = false;
                }
            }
            let restored =
                unsafe { ((*block).write_blocks)(block, id, 64, 512, originals[index].as_ptr()) }
                    == Status::SUCCESS;
            let mut reread = [0u8; 512];
            let checked =
                unsafe { ((*block).read_blocks)(block, id, 64, 512, reread.as_mut_ptr()) }
                    == Status::SUCCESS
                    && reread == originals[index];
            if !valid || !restored || !checked {
                return None;
            }
        }
        Some(())
    })();
    unsafe { (boot.free_pool)(handles.cast()) };
    result
}
