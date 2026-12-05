#![no_std]
#![no_main]

//! Test double of an unattended OS installation (the ISO route fixture).
//!
//! The app is the `\EFI\BOOT\BOOTX64.EFI` of a synthetic installation ISO that
//! `tools/build/make_install_fixture_iso.py` builds. It does what the
//! route needs to see from a finished installation and nothing more:
//!
//! 1. finds `\Autounattend.xml` and `\sources\FIXTURE.IMG` on the volume it was
//!    started from (it never prints the answer file: it holds the password);
//! 2. reads `\OD8\nonce.txt` from the volume labelled `OD8PAYLOAD`;
//! 3. draws a fixed frame through GOP;
//! 4. writes the "installed system" (`FIXTURE.IMG`, see below) to the one empty
//!    writable disk and reads it back;
//! 5. sends the two markers an installed guest would write to the payload disk
//!    straight to COM1 (the firmware's FAT is read-only, so COM1 is the fixture's
//!    channel), each line the same bytes as in `OD8\markers.txt`, and powers off.
//!
//! Any failure prints one `OD8-FIXTURE FAIL: <reason>` line and powers off
//! without markers.
//!
//! Interactive mode (no `\Autounattend.xml` on the media): after the frame the app prints
//! `OD8 interactive ready`, then one `OD8 key <scan> <char>` line per key read from ConIn
//! (a test of the input path; see `read_keys`) and runs the installation when Enter comes.
//!
//! A disk with an all-zero primary GPT but data further on is overwritten; the app lives only in the
//! test ISO.
//!
//! `FIXTURE.IMG` is a sparse disk image: a 512-byte header (`ODFXIMG1`, total
//! sectors u64, run count u32), `run count` records (LBA u64, sectors u32,
//! reserved u32) at offset 32, then the data of the runs back to back, starting
//! at the next 512-byte boundary after the table. Sectors outside the runs stay
//! zero. Little endian.
//!
//! Like the other test apps it keeps bulk work in volatile byte loops: the
//! compiler's `memset`/`memcpy`/`bcmp` use `REP` forms the firmware
//! application CPU profile does not execute.

use core::{arch::asm, ffi::c_void, mem::offset_of, ptr, slice};
use od_firmware::{
    acpi::sha256::sha256,
    block::block_io::{BLOCK_IO_PROTOCOL_GUID, BlockIo},
    console::text_in::{InputKey, SimpleTextInputProtocol},
    fs::simple_fs::{
        FILE_INFO_GUID, FILE_SYSTEM_INFO_GUID, FileInfo, FileProtocol, FileSystemInfo,
        SIMPLE_FILE_SYSTEM_PROTOCOL_GUID, SimpleFileSystem,
    },
    gop::protocol::{
        BLT_VIDEO_FILL, BltPixel, GRAPHICS_OUTPUT_PROTOCOL_GUID, GraphicsOutputProtocol,
    },
    mem::map::MemoryType,
    uefi::{
        guid::Guid,
        loaded_image::{LOADED_IMAGE_PROTOCOL_GUID, LoadedImageProtocol},
        runtime::{RESET_COLD, RESET_SHUTDOWN},
        status::Status,
        system_table::{BootServices, SystemTable},
        types::{Char16, Handle},
    },
};
use od_firmware_test_apps::ascii_to_char16;

/// The `<CurrentBuild>.<UBR>` string of the pretend Windows. The `firstlogon`
/// marker carries its SHA-256 (as `firstlogon.ps1` does); the fixture ISO's
/// `install.wim` states the same `<BUILD>.<SPBUILD>`.
const BUILD: &[u8] = b"26100.1";
const PAYLOAD_LABEL: &[u8] = b"OD8PAYLOAD";
const SECTOR: usize = 512;
/// The sectors that must be zero on the target before the write: the primary GPT area.
const EMPTY_SECTORS: usize = 34;
const IMAGE_MAGIC: &[u8; 8] = b"ODFXIMG1";
const TABLE_AT: usize = 32;
/// One transfer of the verify read; a run is read back in pieces of this size.
const PIECE: usize = 64 * 1024;

const ANSWER: [Char16; b"\\Autounattend.xml\0".len()] = ascii_to_char16(b"\\Autounattend.xml\0");
const IMAGE: [Char16; b"\\sources\\FIXTURE.IMG\0".len()] =
    ascii_to_char16(b"\\sources\\FIXTURE.IMG\0");
const NONCE: [Char16; b"\\OD8\\nonce.txt\0".len()] = ascii_to_char16(b"\\OD8\\nonce.txt\0");

type Fail = &'static str;
type Step<T> = Result<T, Fail>;

fn ok(status: Status, why: Fail) -> Step<()> {
    if status == Status::SUCCESS {
        Ok(())
    } else {
        Err(why)
    }
}

fn same(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len()
        && left.iter().zip(right).all(|(a, b)| {
            // SAFETY: valid references.
            unsafe { ptr::read_volatile(a) == ptr::read_volatile(b) }
        })
}

fn copy(target: &mut [u8], source: &[u8]) {
    for (to, from) in target.iter_mut().zip(source) {
        // SAFETY: valid references.
        unsafe { ptr::write_volatile(to, ptr::read_volatile(from)) };
    }
}

fn is_zero(bytes: &[u8]) -> bool {
    bytes
        .iter()
        // SAFETY: a valid reference.
        .all(|byte| unsafe { ptr::read_volatile(byte) } == 0)
}

fn le32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn le64(bytes: &[u8], at: usize) -> u64 {
    let mut value = 0;
    for index in (0..8).rev() {
        value = value << 8 | u64::from(bytes[at + index]);
    }
    value
}

/// A pool buffer, freed on drop.
struct Pool<'a> {
    boot: &'a BootServices,
    bytes: *mut u8,
    len: usize,
}

impl<'a> Pool<'a> {
    fn new(boot: &'a BootServices, len: usize) -> Step<Self> {
        let mut buffer = ptr::null_mut::<c_void>();
        ok(
            unsafe { (boot.allocate_pool)(MemoryType::LOADER_DATA, len, &mut buffer) },
            "out of memory",
        )?;
        Ok(Self {
            boot,
            bytes: buffer.cast(),
            len,
        })
    }

    #[allow(clippy::mut_from_ref)]
    fn slice(&self) -> &mut [u8] {
        // SAFETY: a live pool allocation of `len` bytes owned by this value.
        unsafe { slice::from_raw_parts_mut(self.bytes, self.len) }
    }
}

impl Drop for Pool<'_> {
    fn drop(&mut self) {
        let _ = unsafe { (self.boot.free_pool)(self.bytes.cast()) };
    }
}

/// The handles that carry `guid`, freed on drop.
struct Handles<'a> {
    boot: &'a BootServices,
    list: *mut Handle,
    count: usize,
}

impl<'a> Handles<'a> {
    fn with(boot: &'a BootServices, guid: &Guid) -> Step<Self> {
        let mut list = ptr::null_mut::<Handle>();
        let mut count = 0;
        ok(
            unsafe { (boot.locate_handle_buffer)(2, guid, ptr::null_mut(), &mut count, &mut list) },
            "no handles for a protocol",
        )?;
        Ok(Self { boot, list, count })
    }

    fn slice(&self) -> &[Handle] {
        if self.list.is_null() {
            &[]
        } else {
            // SAFETY: the firmware returned `count` handles.
            unsafe { slice::from_raw_parts(self.list, self.count) }
        }
    }
}

impl Drop for Handles<'_> {
    fn drop(&mut self) {
        if !self.list.is_null() {
            let _ = unsafe { (self.boot.free_pool)(self.list.cast()) };
        }
    }
}

fn protocol<T>(boot: &BootServices, handle: Handle, guid: &Guid) -> Option<*mut T> {
    let mut interface = ptr::null_mut::<c_void>();
    let status = unsafe { (boot.handle_protocol)(handle, guid, &mut interface) };
    (status == Status::SUCCESS && !interface.is_null()).then_some(interface.cast())
}

/// The root directory of the FAT volume on `handle`.
fn open_root(boot: &BootServices, handle: Handle) -> Option<*mut FileProtocol> {
    let fs = protocol::<SimpleFileSystem>(boot, handle, &SIMPLE_FILE_SYSTEM_PROTOCOL_GUID)?;
    let mut root = ptr::null_mut();
    let status = unsafe { ((*fs).open_volume)(fs, &mut root) };
    (status == Status::SUCCESS && !root.is_null()).then_some(root)
}

/// The whole of `path` (NUL-terminated UTF-16) below `root`, `None` when it is absent.
fn read_file<'a>(
    boot: &'a BootServices,
    root: *mut FileProtocol,
    path: &[Char16],
    limit: usize,
) -> Step<Option<Pool<'a>>> {
    let mut file = ptr::null_mut();
    if unsafe { ((*root).open)(root, &mut file, path.as_ptr(), 1, 0) } != Status::SUCCESS {
        return Ok(None);
    }
    let result = (|| {
        let mut info = [0u8; 256];
        let mut size = info.len();
        ok(
            unsafe {
                ((*file).get_info)(file, &FILE_INFO_GUID, &mut size, info.as_mut_ptr().cast())
            },
            "file info",
        )?;
        let length = unsafe { info.as_ptr().cast::<FileInfo>().read_unaligned() }.file_size;
        if length == 0 || length > limit as u64 {
            return Err("file empty or too large");
        }
        let pool = Pool::new(boot, length as usize)?;
        let mut done = 0;
        while done < pool.len {
            let mut step = pool.len - done;
            ok(
                unsafe { ((*file).read)(file, &mut step, pool.bytes.add(done).cast()) },
                "file read",
            )?;
            if step == 0 {
                return Err("file ended early");
            }
            done += step;
        }
        Ok(pool)
    })();
    let _ = unsafe { ((*file).close)(file) };
    result.map(Some)
}

fn volume_label_is_payload(root: *mut FileProtocol) -> bool {
    let mut buffer = [0u8; 128];
    let mut size = buffer.len();
    if unsafe {
        ((*root).get_info)(
            root,
            &FILE_SYSTEM_INFO_GUID,
            &mut size,
            buffer.as_mut_ptr().cast(),
        )
    } != Status::SUCCESS
    {
        return false;
    }
    let at = offset_of!(FileSystemInfo, volume_label);
    let label = &buffer[at..size.min(buffer.len())];
    let mut text = [0u8; 16];
    let mut length = 0;
    for pair in label.chunks_exact(2) {
        let unit = u16::from_le_bytes([pair[0], pair[1]]);
        if unit == 0 || length == text.len() || unit > 0x7f {
            break;
        }
        text[length] = unit as u8;
        length += 1;
    }
    // FAT pads a short label with spaces, which the firmware may or may not trim.
    while length > 0 && text[length - 1] == b' ' {
        length -= 1;
    }
    same(&text[..length], PAYLOAD_LABEL)
}

/// `\sources\FIXTURE.IMG` is returned, and whether the media is the interactive one (no
/// `\Autounattend.xml` on it); with the file present it must not be empty. The volume is the one
/// the app was loaded from.
fn read_media<'a>(boot: &'a BootServices, image: Handle) -> Step<(Pool<'a>, bool)> {
    let loaded = protocol::<LoadedImageProtocol>(boot, image, &LOADED_IMAGE_PROTOCOL_GUID)
        .ok_or("no loaded image protocol")?;
    let device = unsafe { (*loaded).device_handle };
    let root = open_root(boot, device).ok_or("the boot volume has no file system")?;
    // The answer file is only checked (it holds the password): at most 64 KiB, never printed.
    let interactive = read_file(boot, root, &ANSWER, 64 * 1024)?.is_none();
    let media = read_file(boot, root, &IMAGE, 8 * 1024 * 1024)?
        .ok_or("sources\\FIXTURE.IMG is missing")?;
    Ok((media, interactive))
}

/// Interactive mode (a test of the input path, no answer file on the media): draws the frame,
/// sends `OD8 interactive ready` to COM1, then for every key read from ConIn sends
/// `OD8 key <scan code> <unicode char>` (4 lower-case hex digits each) to COM1 and draws a white
/// 16x16 square for it in the band between the swatches and the box (the nth key, 20 pixels
/// apart, wrapping). Enter ends the loop and the "installation" follows; Escape resets the
/// machine (a test of the input channel across a guest reset).
fn read_keys(boot: &BootServices, system: *mut SystemTable) -> Step<()> {
    let input = unsafe { (*system).console_in() }.cast::<SimpleTextInputProtocol>();
    if input.is_null() {
        return Err("no ConIn");
    }
    let handles = Handles::with(boot, &GRAPHICS_OUTPUT_PROTOCOL_GUID)?;
    let handle = *handles.slice().first().ok_or("no GOP")?;
    let gop = protocol::<GraphicsOutputProtocol>(boot, handle, &GRAPHICS_OUTPUT_PROTOCOL_GUID)
        .ok_or("no GOP interface")?;
    let info = unsafe { (*(*gop).mode).info.as_ref() }.ok_or("no GOP mode")?;
    let (width, height) = (
        info.horizontal_resolution as usize,
        info.vertical_resolution as usize,
    );
    draw_frame(boot)?;
    serial(b"OD8 interactive ready\n");
    let event = unsafe { (*input).wait_for_key };
    let mut count = 0usize;
    loop {
        let mut index = usize::MAX;
        ok(
            unsafe { (boot.wait_for_event)(1, &event, &mut index) },
            "wait for key failed",
        )?;
        let mut key = InputKey {
            scan_code: 0,
            unicode_char: 0,
        };
        let status = unsafe { ((*input).read_key_stroke)(input, &mut key) };
        if status == Status::NOT_READY {
            continue;
        }
        ok(status, "read key failed")?;
        let mut line = [0u8; 20];
        copy(&mut line[..8], b"OD8 key ");
        for (offset, value) in [(8, key.scan_code), (13, key.unicode_char)] {
            for digit in 0..4 {
                line[offset + digit] = b"0123456789abcdef"[usize::from(value >> (12 - 4 * digit)) & 15];
            }
        }
        line[12] = b' ';
        line[17] = b'\n';
        serial(&line[..18]);
        fill(
            gop,
            pixel(0xff, 0xff, 0xff),
            (count * 20) % (width - 20),
            height / 4 * 3 + 8,
            16,
            16,
        )?;
        count += 1;
        if key.scan_code == 0 && matches!(key.unicode_char, 10 | 13) {
            return Ok(());
        }
        // Escape (scan code 0x17) resets the machine (a cold reset: the run restarts the board).
        if key.scan_code == 0x17 {
            unsafe {
                ((*(*system).runtime_services).reset_system)(
                    RESET_COLD,
                    Status::SUCCESS,
                    0,
                    ptr::null(),
                );
            }
        }
    }
}

/// The nonce of the payload disk: `\OD8\nonce.txt` of the only volume labelled `OD8PAYLOAD`;
/// `None` when there is no such volume (a manual installation has no payload disk).
fn read_nonce(boot: &BootServices) -> Step<Option<[u8; 32]>> {
    let handles = Handles::with(boot, &SIMPLE_FILE_SYSTEM_PROTOCOL_GUID)?;
    let mut found = None;
    for &handle in handles.slice() {
        let Some(root) = open_root(boot, handle) else {
            continue;
        };
        if !volume_label_is_payload(root) {
            continue;
        }
        if found.is_some() {
            return Err("more than one OD8PAYLOAD volume");
        }
        let file = read_file(boot, root, &NONCE, 64)?.ok_or("OD8\\nonce.txt is missing")?;
        let text = file.slice();
        if text.len() != 32
            || !text
                .iter()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(byte))
        {
            return Err("OD8\\nonce.txt is not 32 lowercase hex digits");
        }
        let mut nonce = [0u8; 32];
        copy(&mut nonce, text);
        found = Some(nonce);
    }
    Ok(found)
}

const fn pixel(red: u8, green: u8, blue: u8) -> BltPixel {
    BltPixel {
        blue,
        green,
        red,
        reserved: 0,
    }
}

fn fill(
    gop: *mut GraphicsOutputProtocol,
    color: BltPixel,
    x: usize,
    y: usize,
    w: usize,
    h: usize,
) -> Step<()> {
    let mut color = color;
    ok(
        unsafe { ((*gop).blt)(gop, &mut color, BLT_VIDEO_FILL, 0, 0, x, y, w, h, 0) },
        "GOP fill failed",
    )
}

/// The fixed frame, for a W x H mode (the smoke recomputes it from this
/// description, see `tests/system/install_fixture_route_smoke.py`):
/// dark blue background; eight colour bars over the top half; sixteen gradient
/// swatches in the band from H/2 to 3H/4; a white box centred at 7H/8.
fn draw_frame(boot: &BootServices) -> Step<()> {
    let handles = Handles::with(boot, &GRAPHICS_OUTPUT_PROTOCOL_GUID)?;
    let handle = *handles.slice().first().ok_or("no GOP")?;
    let gop = protocol::<GraphicsOutputProtocol>(boot, handle, &GRAPHICS_OUTPUT_PROTOCOL_GUID)
        .ok_or("no GOP interface")?;
    let info = unsafe { (*(*gop).mode).info.as_ref() }.ok_or("no GOP mode")?;
    let (width, height) = (
        info.horizontal_resolution as usize,
        info.vertical_resolution as usize,
    );
    const BARS: [BltPixel; 8] = [
        pixel(0xff, 0xff, 0xff),
        pixel(0xff, 0xff, 0),
        pixel(0, 0xff, 0xff),
        pixel(0, 0xff, 0),
        pixel(0xff, 0, 0xff),
        pixel(0xff, 0, 0),
        pixel(0, 0, 0xff),
        pixel(0, 0, 0),
    ];
    fill(gop, pixel(0x12, 0x1c, 0x2e), 0, 0, width, height)?;
    for (index, color) in BARS.into_iter().enumerate() {
        fill(gop, color, index * (width / 8), 0, width / 8, height / 2)?;
    }
    for index in 0..16usize {
        let level = (index << 4) as u8;
        fill(
            gop,
            pixel(level, 0xff - level, 0x80),
            index * (width / 16),
            height / 2,
            width / 16,
            height / 4,
        )?;
    }
    fill(
        gop,
        pixel(0xff, 0xff, 0xff),
        width / 2 - 64,
        height / 8 * 7 - 32,
        128,
        64,
    )
}

struct Target {
    block: *mut BlockIo,
    media: u32,
}

impl Target {
    fn read(&self, lba: u64, out: &mut [u8]) -> Step<()> {
        ok(
            unsafe {
                ((*self.block).read_blocks)(
                    self.block,
                    self.media,
                    lba,
                    out.len(),
                    out.as_mut_ptr(),
                )
            },
            "target read failed",
        )
    }
}

/// The one writable whole disk whose first sectors are zero and that can hold `sectors`.
fn find_target(boot: &BootServices, sectors: u64) -> Step<Target> {
    let handles = Handles::with(boot, &BLOCK_IO_PROTOCOL_GUID)?;
    let mut found: Option<Target> = None;
    let buffer = Pool::new(boot, EMPTY_SECTORS * SECTOR)?;
    for &handle in handles.slice() {
        let Some(block) = protocol::<BlockIo>(boot, handle, &BLOCK_IO_PROTOCOL_GUID) else {
            continue;
        };
        let Some(media) = (unsafe { (*block).media.as_ref() }) else {
            continue;
        };
        if media.logical_partition != 0
            || media.media_present == 0
            || media.read_only != 0
            || media.block_size as usize != SECTOR
            || media.last_block + 1 < sectors
        {
            continue;
        }
        let candidate = Target {
            block,
            media: media.media_id,
        };
        candidate.read(0, buffer.slice())?;
        if !is_zero(buffer.slice()) {
            continue;
        }
        if found.is_some() {
            return Err("more than one empty writable disk");
        }
        found = Some(candidate);
    }
    found.ok_or("no empty writable target disk")
}

/// Writes the runs of `image` to the target and reads each back.
fn install(boot: &BootServices, image: &Pool<'_>) -> Step<()> {
    let bytes = image.slice();
    if bytes.len() < SECTOR || !same(&bytes[..8], IMAGE_MAGIC) {
        return Err("FIXTURE.IMG has a wrong header");
    }
    let total = le64(bytes, 8);
    let runs = le32(bytes, 16) as usize;
    let data_at = (TABLE_AT + runs * 16).div_ceil(SECTOR) * SECTOR;
    if runs == 0 || runs > 4096 || data_at > bytes.len() {
        return Err("FIXTURE.IMG has a wrong run table");
    }
    let mut end = data_at;
    for run in 0..runs {
        let record = TABLE_AT + run * 16;
        let (lba, sectors) = (le64(bytes, record), u64::from(le32(bytes, record + 8)));
        if sectors == 0 || lba.checked_add(sectors).is_none_or(|end| end > total) {
            return Err("FIXTURE.IMG has a run outside the disk");
        }
        end += sectors as usize * SECTOR;
    }
    if end != bytes.len() {
        return Err("FIXTURE.IMG length does not match its runs");
    }
    let target = find_target(boot, total)?;
    let check = Pool::new(boot, PIECE)?;
    let mut at = data_at;
    for run in 0..runs {
        let record = TABLE_AT + run * 16;
        let (lba, sectors) = (le64(bytes, record), le32(bytes, record + 8) as usize);
        let data = &bytes[at..at + sectors * SECTOR];
        ok(
            unsafe {
                ((*target.block).write_blocks)(
                    target.block,
                    target.media,
                    lba,
                    data.len(),
                    data.as_ptr(),
                )
            },
            "target write failed",
        )?;
        let mut done = 0;
        while done < data.len() {
            let piece = (data.len() - done).min(PIECE);
            let back = &mut check.slice()[..piece];
            target.read(lba + (done / SECTOR) as u64, back)?;
            if !same(back, &data[done..done + piece]) {
                return Err("target read-back differs");
            }
            done += piece;
        }
        at += data.len();
    }
    ok(
        unsafe { ((*target.block).flush_blocks)(target.block) },
        "target flush failed",
    )
}

fn hex(digest: &[u8; 32], out: &mut [u8]) {
    for (index, byte) in digest.iter().enumerate() {
        out[2 * index] = b"0123456789abcdef"[usize::from(byte >> 4)];
        out[2 * index + 1] = b"0123456789abcdef"[usize::from(byte & 15)];
    }
}

/// `OD8 <nonce> <phase> ok <hash>` followed by LF, in `line`; its length.
fn marker(line: &mut [u8; 160], nonce: &[u8; 32], phase: &[u8], digest: &[u8; 32]) -> usize {
    let mut length = 0;
    for part in [&b"OD8 "[..], nonce, b" ", phase, b" ok "] {
        copy(&mut line[length..length + part.len()], part);
        length += part.len();
    }
    hex(digest, &mut line[length..length + 64]);
    length += 64;
    line[length] = b'\n';
    length + 1
}

/// Prints `text` on the console (COM1); an LF is sent as CR LF.
fn print(system: *mut SystemTable, text: &[u8]) {
    let console = unsafe { (*system).console_out() }
        .cast::<od_firmware::console::text_out::SimpleTextOutputProtocol>();
    if console.is_null() {
        return;
    }
    let mut buffer = [0 as Char16; 65];
    let mut used = 0;
    for &byte in text {
        let wide = if byte == b'\n' { 2 } else { 1 };
        if used + wide >= buffer.len() {
            buffer[used] = 0;
            unsafe { ((*console).output_string)(console, buffer.as_ptr()) };
            used = 0;
        }
        if byte == b'\n' {
            buffer[used] = u16::from(b'\r');
            used += 1;
        }
        buffer[used] = u16::from(byte);
        used += 1;
    }
    buffer[used] = 0;
    unsafe { ((*console).output_string)(console, buffer.as_ptr()) };
}

/// Sends `bytes` to COM1 unchanged. The firmware console wraps lines at 80 columns, which
/// would cut a marker line (about 110 bytes), so the markers bypass it, as a guest driver would.
fn serial(bytes: &[u8]) {
    for &byte in bytes {
        unsafe { asm!("out dx, al", in("dx") 0x3f8u16, in("al") byte, options(nomem, nostack)) };
    }
}

fn run(image: Handle, system: *mut SystemTable) -> Step<()> {
    let boot = unsafe { (*system).boot_services.as_ref() }.ok_or("no boot services")?;
    let (media_image, no_answer_file) = read_media(boot, image)?;
    let nonce = read_nonce(boot)?;
    // No answer file, or no payload disk (a manual installation: its minimal answer file is
    // there, the operator is a person): the keys decide, and no markers are written.
    let interactive = no_answer_file || nonce.is_none();
    if interactive {
        print(system, b"OD8-FIXTURE: interactive media (no answer file or no payload disk)\n");
    } else {
        print(
            system,
            b"OD8-FIXTURE: answer file and system image found on the media\n",
        );
    }
    if nonce.is_some() {
        print(system, b"OD8-FIXTURE: payload nonce read\n");
    }
    if interactive {
        read_keys(boot, system)?;
    } else {
        draw_frame(boot)?;
    }
    print(system, b"OD8-FIXTURE: frame drawn\n");
    install(boot, &media_image)?;
    print(system, b"OD8-FIXTURE: system image written and verified\n");
    let Some(nonce) = nonce else {
        return Ok(());
    };
    // The markers, exactly the bytes `firstlogon.ps1` appends to OD8\markers.txt:
    // the shutdown hash covers every byte before its line.
    let mut first = [0u8; 160];
    let first_length = marker(&mut first, &nonce, b"firstlogon", &sha256(BUILD));
    let mut second = [0u8; 160];
    let second_length = marker(
        &mut second,
        &nonce,
        b"shutdown",
        &sha256(&first[..first_length]),
    );
    serial(&first[..first_length]);
    serial(&second[..second_length]);
    Ok(())
}

#[unsafe(no_mangle)]
unsafe extern "efiapi" fn efi_main(image: Handle, system: *mut SystemTable) -> Status {
    if image.is_null() || system.is_null() {
        return Status::INVALID_PARAMETER;
    }
    let result = run(image, system);
    if let Err(reason) = result {
        print(system, b"OD8-FIXTURE FAIL: ");
        print(system, reason.as_bytes());
        print(system, b"\n");
    }
    let status = if result.is_ok() {
        Status::SUCCESS
    } else {
        Status::LOAD_ERROR
    };
    unsafe {
        ((*(*system).runtime_services).reset_system)(RESET_SHUTDOWN, status, 0, ptr::null());
    }
    status
}
