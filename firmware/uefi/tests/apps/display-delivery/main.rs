#![no_std]
#![no_main]

use core::{arch::asm, ffi::c_void, ptr, slice};
#[cfg(feature = "display-delivery-installed")]
use od_firmware::HANDOFF_GPA;
use od_firmware::{
    acpi::sha256::sha256,
    block::{
        block_io::{BLOCK_IO_PROTOCOL_GUID, BlockIo},
        storage::{PARTITION_INFO_PROTOCOL_GUID, PartitionInfo},
    },
    device_path::DEVICE_PATH_PROTOCOL_GUID,
    fs::simple_fs::{
        FILE_INFO_GUID, FileProtocol, SIMPLE_FILE_SYSTEM_PROTOCOL_GUID, SimpleFileSystem,
    },
    uefi::{
        guid::Guid,
        status::Status,
        system_table::{BootServices, SystemTable},
        types::Handle,
    },
};
#[cfg(feature = "display-delivery-installed")]
use od_firmware::{
    handoff::{HANDOFF_MINOR_MAX, HANDOFF_WINDOW_SIZE, Handoff},
    uefi::runtime::RESET_SHUTDOWN,
};
extern crate od_firmware_test_apps as _;

const BASIC_DATA: Guid = Guid {
    data1: 0xebd0_a0a2,
    data2: 0xb9e5,
    data3: 0x4433,
    data4: [0x87, 0xc0, 0x68, 0xb6, 0xb7, 0x26, 0x99, 0xc7],
};
const MAX_FILE_BYTES: usize = 2 * 1024 * 1024;
const FILES: [&[u8]; 6] = [
    b"oddisplay.sys",
    b"odresize.exe",
    b"oddisplay.inf",
    b"install-display.ps1",
    b"oddisplay.cer",
    b"oddisplay.package.json",
];
const OPTIONAL_CAT: &[u8] = b"oddisplay.cat";

unsafe fn serial(bytes: &[u8]) {
    for &byte in bytes {
        unsafe { asm!("out dx, al", in("dx") 0x3f8u16, in("al") byte, options(nomem, nostack)) };
    }
}
fn hex_digit(value: u8) -> u8 {
    if value < 10 {
        b'0' + value
    } else {
        b'a' + value - 10
    }
}
unsafe fn print_file(name: &[u8], bytes: &[u8]) {
    unsafe {
        serial(b"OD8-DISPLAY-FILE ");
        serial(name);
        serial(b" ");
    }
    let mut number = [0u8; 20];
    let mut value = bytes.len();
    let mut at = number.len();
    if value == 0 {
        at -= 1;
        number[at] = b'0';
    } else {
        while value != 0 {
            at -= 1;
            number[at] = b'0' + (value % 10) as u8;
            value /= 10;
        }
    }
    unsafe {
        serial(&number[at..]);
        serial(b" ");
    }
    for byte in sha256(bytes) {
        unsafe {
            serial(&[hex_digit(byte >> 4), hex_digit(byte & 15)]);
        }
    }
    unsafe {
        serial(b"\r\n");
    }
}
unsafe fn fail(_system: *mut SystemTable, stage: &[u8], name: Option<&[u8]>) -> ! {
    unsafe {
        serial(b"\r\nOD8-DISPLAY-DELIVERY FAIL ");
        serial(stage);
    }
    if let Some(name) = name {
        unsafe {
            serial(b" ");
            serial(name);
        }
    }
    unsafe {
        serial(b"\r\n");
    }
    #[cfg(feature = "display-delivery-installed")]
    unsafe {
        reset_shutdown(_system, Status::DEVICE_ERROR);
    }
    #[cfg(not(feature = "display-delivery-installed"))]
    unsafe {
        asm!("cli", "2: hlt", "jmp 2b", options(nomem, nostack, noreturn))
    }
}
unsafe fn report_file_failure(stage: &[u8], name: &[u8]) {
    unsafe {
        serial(b"\r\nOD8-DISPLAY-DELIVERY FAIL ");
        serial(stage);
        serial(b" ");
        serial(name);
        serial(b"\r\n");
    }
}
#[cfg(not(feature = "display-delivery-installed"))]
unsafe fn halt(message: &[u8]) -> ! {
    unsafe {
        serial(message);
    }
    unsafe { asm!("cli", "2: hlt", "jmp 2b", options(nomem, nostack, noreturn)) }
}

#[cfg(feature = "display-delivery-installed")]
unsafe fn reset_shutdown(system: *mut SystemTable, status: Status) -> ! {
    if !system.is_null() {
        let runtime = unsafe { (*system).runtime_services };
        if !runtime.is_null() {
            unsafe {
                ((*runtime).reset_system)(RESET_SHUTDOWN, status, 0, ptr::null());
            }
        }
    }
    unsafe { asm!("cli", "2: hlt", "jmp 2b", options(nomem, nostack, noreturn)) }
}

#[cfg(feature = "display-delivery-installed")]
fn installed_display_bars() -> Option<(u64, u64, u64)> {
    const PCI_ID: u16 = 0x00;
    const PCI_COMMAND: u16 = 0x04;
    const PCI_CLASS: u16 = 0x08;
    #[cfg(feature = "display-delivery-dual")]
    const PCI_BAR0: u16 = 0x10;
    const PCI_BAR1: u16 = 0x14;
    const PCI_BAR2: u16 = 0x18;
    const COMMAND_MEMORY_SPACE: u32 = 1 << 1;
    const DISPLAY_ID: u32 = 0x0001_4f44;
    const DISPLAY_CLASS: u32 = 0x038000;
    const ECAM_BUS_BYTES: u64 = 1 << 20;

    let handoff_bytes =
        unsafe { slice::from_raw_parts(HANDOFF_GPA as *const u8, HANDOFF_WINDOW_SIZE) };
    let Ok(handoff) = Handoff::parse_for_boot(handoff_bytes, HANDOFF_MINOR_MAX) else {
        return None;
    };
    let (entries, count) = handoff.device_entries();
    let ecam = entries[..count].iter().find(|entry| {
        entry.device_type == od_firmware::acpi::manifest::device_type::PCIE_ECAM
            && entry.is_present()
    })?;
    if ecam.is_pio() || ecam.base == 0 || ecam.length < ECAM_BUS_BYTES {
        return None;
    }

    let read = |device: u8, register: u16| {
        let offset = ((u64::from(device)) << 15) | u64::from(register & !3);
        unsafe {
            ptr::with_exposed_provenance::<u32>((ecam.base + offset) as usize).read_volatile()
        }
    };
    #[cfg(feature = "display-delivery-dual")]
    let bar0 = read(3, PCI_BAR0);
    #[cfg(not(feature = "display-delivery-dual"))]
    let bar0 = 0u32;
    let bar1 = read(3, PCI_BAR1);
    let bar2 = read(3, PCI_BAR2);
    (read(3, PCI_ID) == DISPLAY_ID
        && read(3, PCI_CLASS) >> 8 == DISPLAY_CLASS
        && bar1 == 0xf800_0000
        && bar2 == 0xf400_0000
        && read(3, PCI_COMMAND) & COMMAND_MEMORY_SPACE != 0
        && read(11, PCI_ID) == u32::MAX)
        .then_some((u64::from(bar0), u64::from(bar1), u64::from(bar2)))
}

#[cfg(feature = "display-delivery-dual")]
unsafe extern "efiapi" fn dual_stall(context: *mut c_void, microseconds: usize) -> usize {
    if context.is_null() {
        return Status::INVALID_PARAMETER.raw();
    }
    let boot = unsafe { &mut *context.cast::<BootServices>() };
    unsafe { (boot.stall)(microseconds) }.raw()
}

#[cfg(feature = "display-delivery-dual")]
unsafe extern "efiapi" {
    fn odfb_efi_run(
        bar0: u64,
        bar1: u64,
        bar2: u64,
        stall_context: *mut c_void,
        stall: unsafe extern "efiapi" fn(*mut c_void, usize) -> usize,
    ) -> i32;
}

#[unsafe(no_mangle)]
unsafe extern "efiapi" fn efi_main(image: Handle, system: *mut SystemTable) -> Status {
    unsafe {
        serial(b"\r\n");
    }
    if image.is_null() || system.is_null() {
        unsafe {
            fail(system, b"invalid entry", None);
        }
    }
    #[cfg(feature = "display-delivery-dual")]
    let bars = installed_display_bars()
        .filter(|bars| bars.0 == 0xfc00_0000)
        .unwrap_or_else(|| unsafe {
            fail(system, b"pci profile", None);
        });
    #[cfg(all(
        feature = "display-delivery-installed",
        not(feature = "display-delivery-dual")
    ))]
    if installed_display_bars().is_none() {
        unsafe {
            fail(system, b"pci profile", None);
        }
    }
    #[cfg(feature = "display-delivery-installed")]
    unsafe {
        serial(b"OD8-DISPLAY-PCI 4f44:0001 dual-bar no-accelerator\r\n");
    }
    if unsafe { verify(system) }.is_none() {
        unsafe {
            fail(system, b"verification", None);
        }
    }
    #[cfg(feature = "display-delivery-dual")]
    {
        let boot = unsafe { (*system).boot_services };
        if boot.is_null()
            || unsafe { odfb_efi_run(bars.0, bars.1, bars.2, boot.cast(), dual_stall) } != 1
        {
            unsafe {
                fail(system, b"display integration", None);
            }
        }
        unsafe {
            serial(b"OD8-DISPLAY-DUAL COMPLETE screen0=800x600 screen1=640x480\r\n");
        }
    }
    #[cfg(feature = "display-delivery-installed")]
    unsafe {
        serial(b"\r\nOD8-DISPLAY-DELIVERY COMPLETE\r\n");
        reset_shutdown(system, Status::SUCCESS);
    }
    #[cfg(not(feature = "display-delivery-installed"))]
    unsafe {
        halt(b"\r\nOD8-DISPLAY-DELIVERY COMPLETE\r\n");
    }
}

unsafe fn verify(system: *mut SystemTable) -> Option<()> {
    let boot = unsafe { (*system).boot_services.as_ref() }?;
    let mut count = 0usize;
    let mut handles = ptr::null_mut::<Handle>();
    let status = unsafe {
        (boot.locate_handle_buffer)(
            2,
            &SIMPLE_FILE_SYSTEM_PROTOCOL_GUID,
            ptr::null_mut(),
            &mut count,
            &mut handles,
        )
    };
    if status != Status::SUCCESS || handles.is_null() || count == 0 {
        if !handles.is_null() {
            unsafe { (boot.free_pool)(handles.cast()) };
        }
        return None;
    }
    let mut selected: Handle = ptr::null_mut();
    for &candidate in unsafe { slice::from_raw_parts(handles, count) } {
        if unsafe { is_payload_volume(boot, candidate) } {
            if !selected.is_null() {
                let _ = unsafe { (boot.free_pool)(handles.cast()) };
                return None;
            }
            selected = candidate;
        }
    }
    if unsafe { (boot.free_pool)(handles.cast()) } != Status::SUCCESS || selected.is_null() {
        return None;
    }
    let handle = selected;
    let mut raw = ptr::null_mut::<c_void>();
    if unsafe { (boot.handle_protocol)(handle, &SIMPLE_FILE_SYSTEM_PROTOCOL_GUID, &mut raw) }
        != Status::SUCCESS
        || raw.is_null()
    {
        return None;
    }
    let fs = raw.cast::<SimpleFileSystem>();
    if unsafe { (*fs).revision } != 0x10000 || !unsafe { is_payload_volume(boot, handle) } {
        return None;
    }
    let mut root = ptr::null_mut::<FileProtocol>();
    if unsafe { ((*fs).open_volume)(fs, &mut root) } != Status::SUCCESS || root.is_null() {
        return None;
    }
    let result = unsafe { read_package(boot, root) };
    let close_status = unsafe { ((*root).close)(root) };
    if result.is_none() || close_status != Status::SUCCESS {
        return None;
    }
    Some(())
}

unsafe fn is_payload_volume(boot: &BootServices, handle: Handle) -> bool {
    let mut raw = ptr::null_mut::<c_void>();
    if unsafe { (boot.handle_protocol)(handle, &BLOCK_IO_PROTOCOL_GUID, &mut raw) }
        != Status::SUCCESS
        || raw.is_null()
    {
        return false;
    }
    let block = raw.cast::<BlockIo>();
    let Some(media) = (unsafe { (*block).media.as_ref() }) else {
        return false;
    };
    if media.logical_partition == 0
        || media.media_present == 0
        || media.read_only == 0
        || media.block_size != 512
    {
        return false;
    }
    raw = ptr::null_mut();
    if unsafe { (boot.handle_protocol)(handle, &PARTITION_INFO_PROTOCOL_GUID, &mut raw) }
        != Status::SUCCESS
        || raw.is_null()
    {
        return false;
    }
    let partition = unsafe { &*raw.cast::<PartitionInfo>() };
    if partition.partition_type != 2 || partition.partition.partition_type != BASIC_DATA {
        return false;
    }
    raw = ptr::null_mut();
    if unsafe { (boot.handle_protocol)(handle, &DEVICE_PATH_PROTOCOL_GUID, &mut raw) }
        != Status::SUCCESS
        || raw.is_null()
    {
        return false;
    }
    unsafe { is_nvme_basic_data_path(raw.cast::<u8>()) }
}

unsafe fn is_nvme_basic_data_path(path: *const u8) -> bool {
    // Protocol paths are terminated sequences of length-prefixed nodes. Copy only the
    // bounded sequence we need, validating each extent before reading its payload.
    let mut bytes = [0u8; 128];
    let mut copied = 0usize;
    let mut offset = 0usize;
    loop {
        if copied + 4 > bytes.len() || offset > 256 {
            return false;
        }
        let header = unsafe { slice::from_raw_parts(path.add(offset), 4) };
        let length = usize::from(u16::from_le_bytes([header[2], header[3]]));
        if length < 4 || copied + length > bytes.len() || offset + length > 256 {
            return false;
        }
        unsafe {
            ptr::copy_nonoverlapping(path.add(offset), bytes.as_mut_ptr().add(copied), length)
        };
        if header[0] == 0x7f {
            if header[1] != 0xff || length != 4 {
                return false;
            }
            copied += length;
            break;
        }
        copied += length;
        offset += length;
    }
    // PCI root (12), PCI controller (6), NVMe namespace (16), GPT partition (42), End (4).
    copied == 80
        && bytes[..4] == [2, 1, 12, 0]
        && bytes[12..18] == [1, 1, 6, 0, 0, 8]
        && bytes[18..22] == [3, 23, 16, 0]
        && bytes[22..26] == [1, 0, 0, 0]
        && bytes[34..38] == [4, 1, 42, 0]
        && bytes[76..80] == [0x7f, 0xff, 4, 0]
}

unsafe fn read_package(boot: &BootServices, root: *mut FileProtocol) -> Option<()> {
    for (name, optional) in FILES
        .into_iter()
        .map(|name| (name, false))
        .chain(core::iter::once((OPTIONAL_CAT, true)))
    {
        let mut path = [0u16; 96];
        let prefix = b"\\OD8\\Display\\";
        let mut length = 0;
        for &byte in prefix.iter().chain(name) {
            path[length] = u16::from(byte);
            length += 1;
        }
        path[length] = 0;
        let mut file = ptr::null_mut::<FileProtocol>();
        let open_status = unsafe { ((*root).open)(root, &mut file, path.as_ptr(), 1, 0) };
        if optional && open_status == Status::NOT_FOUND && file.is_null() {
            continue;
        }
        if open_status != Status::SUCCESS || file.is_null() {
            unsafe {
                report_file_failure(b"open", name);
            }
            return None;
        }
        let outcome = unsafe { read_one(boot, file, name) };
        let closed = unsafe { ((*file).close)(file) } == Status::SUCCESS;
        if outcome.is_none() {
            return None;
        }
        if !closed {
            unsafe {
                report_file_failure(b"close", name);
            }
            return None;
        }
    }
    Some(())
}

unsafe fn read_one(boot: &BootServices, file: *mut FileProtocol, name: &[u8]) -> Option<()> {
    let mut info = [0u8; 128];
    let mut info_size = info.len();
    if unsafe {
        ((*file).get_info)(
            file,
            &FILE_INFO_GUID,
            &mut info_size,
            info.as_mut_ptr().cast(),
        )
    } != Status::SUCCESS
        || info_size < 24
    {
        unsafe {
            report_file_failure(b"metadata", name);
        }
        return None;
    }
    let length = usize::try_from(u64::from_ne_bytes(info[8..16].try_into().ok()?)).ok()?;
    if length == 0 || length > MAX_FILE_BYTES {
        unsafe {
            report_file_failure(b"size", name);
        }
        return None;
    }
    let mut buffer = ptr::null_mut::<c_void>();
    if unsafe {
        (boot.allocate_pool)(
            od_firmware::mem::map::MemoryType::BOOT_SERVICES_DATA,
            length,
            &mut buffer,
        )
    } != Status::SUCCESS
        || buffer.is_null()
    {
        unsafe {
            report_file_failure(b"allocation", name);
        }
        return None;
    }
    let result = (|| {
        let mut total = 0usize;
        while total < length {
            let mut amount = length - total;
            let status =
                unsafe { ((*file).read)(file, &mut amount, buffer.cast::<u8>().add(total).cast()) };
            if status != Status::SUCCESS || amount == 0 || amount > length - total {
                unsafe {
                    report_file_failure(b"read", name);
                }
                return None;
            }
            total += amount;
        }
        let mut extra = 1usize;
        let mut byte = 0u8;
        if unsafe { ((*file).read)(file, &mut extra, (&mut byte as *mut u8).cast()) }
            != Status::SUCCESS
            || extra != 0
        {
            unsafe {
                report_file_failure(b"eof", name);
            }
            return None;
        }
        unsafe {
            print_file(name, slice::from_raw_parts(buffer.cast(), length));
        }
        Some(())
    })();
    let freed = unsafe { (boot.free_pool)(buffer) } == Status::SUCCESS;
    if freed { result } else { None }
}
