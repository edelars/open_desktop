//! `boot-firmware`: start a firmware image on firmware board v1 (S7-03).
//!
//! The runner only reads the image, calls `od_machine::load_firmware_image`,
//! drives `run_boot` and reports. Loading, quanta, COM1 draining and virtual
//! time (`retired * 1 ns` per quantum) live in `od-machine`
//! (`docs/specs/FIRMWARE_BOOT.md` sections 8 and 11).

use crate::run_journal::{
    DEFAULT_MAX_BYTES, DEFAULT_MAX_FILES, FrameDumpConfig, JournalConfig, RunJournal, StopInfo,
};
#[cfg(test)]
use crate::state_files::RunnerNvramSource;
use crate::state_files::{generate_platform_certificate, secure_boot_snapshot};
use crate::state_files::{
    is_clean_boundary, publish_state_pair, remove_stale_temporaries, replace_private_file,
    replace_tpm_state,
};
use crate::stop_snapshot::{self, BoardMemory};

fn snapshot_detail_targets_match(detail: Option<&str>, expected: Option<&str>) -> bool {
    match (detail, expected) {
        (None, None) => true,
        (Some(detail), Some(expected)) => {
            let parse = |s: &str| {
                s.strip_prefix("0x")
                    .filter(|hex| {
                        !hex.is_empty() && hex.bytes().all(|byte| byte.is_ascii_hexdigit())
                    })
                    .and_then(|hex| u64::from_str_radix(hex, 16).ok())
                    .filter(|&rip| rip != 0)
            };
            parse(detail).is_some_and(|rip| Some(rip) == parse(expected))
        }
        _ => false,
    }
}

/// Owns the inherited one-shot diagnostic socket and joins its reader on exit.
#[cfg(unix)]
struct PcSnapshotControl {
    state: std::sync::Arc<std::sync::atomic::AtomicU8>,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    reader: Option<std::thread::JoinHandle<()>>,
}

#[cfg(unix)]
impl PcSnapshotControl {
    fn new(fd: i32) -> std::io::Result<Self> {
        use std::os::fd::{FromRawFd, OwnedFd};
        if fd < 3 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "invalid diagnostic socket",
            ));
        }
        // Duplicate first: an environment-provided number is not necessarily an owned,
        // open descriptor. The inherited original remains untouched until process exit.
        let duplicate = unsafe { libc::dup(fd) };
        if duplicate < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: a successful dup returns a new descriptor owned by this function.
        let owned = unsafe { OwnedFd::from_raw_fd(duplicate) };
        let mut kind: libc::c_int = 0;
        let mut len = std::mem::size_of_val(&kind) as libc::socklen_t;
        let ok = unsafe {
            libc::getsockopt(
                duplicate,
                libc::SOL_SOCKET,
                libc::SO_TYPE,
                (&mut kind as *mut libc::c_int).cast(),
                &mut len,
            )
        };
        let mut peer: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
        let mut peer_len = std::mem::size_of_val(&peer) as libc::socklen_t;
        let connected = unsafe {
            libc::getpeername(
                duplicate,
                (&mut peer as *mut libc::sockaddr_storage).cast(),
                &mut peer_len,
            )
        };
        if ok != 0
            || kind != libc::SOCK_STREAM
            || connected != 0
            || peer.ss_family as libc::c_int != libc::AF_UNIX
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "diagnostic descriptor must be a connected Unix stream",
            ));
        }
        let mut socket = std::os::unix::net::UnixStream::from(owned);
        socket.set_read_timeout(Some(std::time::Duration::from_millis(100)))?;
        let state = std::sync::Arc::new(std::sync::atomic::AtomicU8::new(0));
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (state_thread, cancel_thread) = (state.clone(), cancel.clone());
        let reader = std::thread::spawn(move || {
            use std::io::Read as _;
            use std::sync::atomic::Ordering;
            let mut bytes = Vec::new();
            while !cancel_thread.load(Ordering::Acquire) {
                let mut buf = [0u8; 2];
                match socket.read(&mut buf) {
                    Ok(0) => {
                        if bytes == b"S" {
                            if state_thread
                                .compare_exchange(1, 2, Ordering::AcqRel, Ordering::Acquire)
                                .is_err()
                            {
                                state_thread.store(3, Ordering::Release);
                            }
                        } else {
                            state_thread.store(3, Ordering::Release);
                        }
                        return;
                    }
                    Ok(n) => {
                        if state_thread.load(Ordering::Acquire) != 1 {
                            state_thread.store(3, Ordering::Release);
                            return;
                        }
                        bytes.extend_from_slice(&buf[..n]);
                        if bytes.len() > 1 || bytes != b"S" {
                            state_thread.store(3, Ordering::Release);
                            return;
                        }
                    }
                    Err(error)
                        if matches!(
                            error.kind(),
                            std::io::ErrorKind::WouldBlock
                                | std::io::ErrorKind::TimedOut
                                | std::io::ErrorKind::Interrupted
                        ) =>
                    {
                        continue;
                    }
                    Err(_) => {
                        state_thread.store(3, Ordering::Release);
                        return;
                    }
                }
            }
        });
        Ok(Self {
            state,
            cancel,
            reader: Some(reader),
        })
    }
}

#[cfg(unix)]
impl Drop for PcSnapshotControl {
    fn drop(&mut self) {
        self.cancel
            .store(true, std::sync::atomic::Ordering::Release);
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

#[cfg(all(test, unix))]
mod pc_snapshot_control_tests {
    use super::{PcSnapshotControl, snapshot_detail_targets_match};
    use std::io::Write as _;
    use std::os::fd::AsRawFd as _;
    use std::sync::atomic::Ordering;

    #[test]
    fn detail_target_requires_matching_valid_snapshot_target() {
        assert!(snapshot_detail_targets_match(None, None));
        assert!(snapshot_detail_targets_match(
            Some("0x56249d6d6400"),
            Some("0x56249d6d6400")
        ));
        for (detail, expected) in [
            (Some("0x4000"), None),
            (None, Some("0x4000")),
            (Some("0x4000"), Some("0x4001")),
            (Some("0x+4000"), Some("0x4000")),
            (Some("0xZZ"), Some("0xZZ")),
            (Some("0x0"), Some("0x0")),
        ] {
            assert!(!snapshot_detail_targets_match(detail, expected));
        }
    }

    fn wait(state: &std::sync::atomic::AtomicU8, value: u8) {
        for _ in 0..100 {
            if state.load(Ordering::Acquire) == value {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("control did not reach {value}");
    }

    #[test]
    fn request_requires_pre_checkpoint_and_exactly_one_byte() {
        for (armed, bytes, expected) in [
            (true, &b"S"[..], 2),
            (false, &b"S"[..], 3),
            (true, &b"SS"[..], 3),
            (true, &b""[..], 3),
        ] {
            let (mut sender, receiver) = std::os::unix::net::UnixStream::pair().unwrap();
            let control = PcSnapshotControl::new(receiver.as_raw_fd()).unwrap();
            if armed {
                control.state.store(1, Ordering::Release);
            }
            sender.write_all(bytes).unwrap();
            let _ = sender.shutdown(std::net::Shutdown::Write);
            wait(&control.state, expected);
        }
    }

    #[test]
    fn dropping_control_cancels_blocked_reader() {
        let (_sender, receiver) = std::os::unix::net::UnixStream::pair().unwrap();
        let control = PcSnapshotControl::new(receiver.as_raw_fd()).unwrap();
        drop(control);
    }

    #[test]
    fn invalid_descriptors_fail_without_closing_the_original() {
        let file = std::fs::File::open("/dev/null").unwrap();
        assert!(PcSnapshotControl::new(file.as_raw_fd()).is_err());
        assert!(file.metadata().is_ok());
        assert!(PcSnapshotControl::new(i32::MAX).is_err());
    }

    #[test]
    fn request_byte_before_pre_is_rejected_even_if_eof_is_late() {
        let (mut sender, receiver) = std::os::unix::net::UnixStream::pair().unwrap();
        let control = PcSnapshotControl::new(receiver.as_raw_fd()).unwrap();
        sender.write_all(b"S").unwrap();
        wait(&control.state, 3);
        let _ = sender.shutdown(std::net::Shutdown::Write);
        assert_eq!(control.state.load(Ordering::Acquire), 3);
    }
}
use od_machine::{
    FIRMWARE_EXECUTION_CYCLE_NS, FIRMWARE_IMAGE_BYTES, FirmwareBoardConfig, FirmwareFvApp,
    InMemoryBackend, LoadedFirmwareBoard, MachineStopReason, NVRAM_SNAPSHOT_BYTES, NvramConfig,
    PagedProbeExit, PlatformResetKind, QuantumProgress, TpmConfig, firmware_handoff_block,
    load_firmware_image,
};
use od_testkit::sha256_hex;
use serde_json::{Value, json};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::Instant;

/// `--budget unlimited`: no instruction limit the run could reach (2^62 instructions are decades
/// of host time); the report says `"budget": "unlimited"`.
const UNLIMITED_BUDGET: u64 = 1 << 62;

#[derive(serde::Deserialize)]
struct GuestRipHitSpecFile {
    elf_path: String,
    elf_sha256: String,
    load_bias: u64,
    output_path: String,
    candidates: Vec<GuestRipHitCandidateFile>,
}

#[derive(serde::Deserialize)]
struct GuestRipHitCandidateFile {
    elf_vaddr: u64,
    expected_bytes: String,
    form_tag: String,
    symbol: Option<String>,
}

#[derive(Debug)]
struct LoadedGuestRipHitSpec {
    spec: od_machine::GuestRipHitSpec,
    spec_path: PathBuf,
    elf_path: PathBuf,
    output_path: String,
}

fn parse_hex_bytes(value: &str) -> Result<Vec<u8>, String> {
    let value = value.strip_prefix("0x").unwrap_or(value);
    if value.is_empty() || value.len() % 2 != 0 {
        return Err("expected_bytes must be a nonempty even-length hex string".to_owned());
    }
    let nibble = |byte: u8| match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    };
    value
        .as_bytes()
        .chunks_exact(2)
        .map(|pair| {
            let high = nibble(pair[0]);
            let low = nibble(pair[1]);
            match (high, low) {
                (Some(high), Some(low)) => Ok((high << 4) | low),
                _ => Err("expected_bytes contains a non-hex digit".to_owned()),
            }
        })
        .collect()
}

fn elf_executable_file_offset(elf: &[u8], elf_vaddr: u64, length: usize) -> Result<usize, String> {
    if elf.len() < 64
        || &elf[..4] != b"\x7fELF"
        || elf[4] != 2
        || elf[5] != 1
        || u16::from_le_bytes([elf[18], elf[19]]) != 62
    {
        return Err("rip-hit ELF must be a little-endian ELF64 x86-64 image".to_owned());
    }
    let phoff = usize::try_from(u64::from_le_bytes(elf[32..40].try_into().unwrap()))
        .map_err(|_| "ELF program-header offset does not fit the host".to_owned())?;
    let phentsize = usize::from(u16::from_le_bytes([elf[54], elf[55]]));
    let phnum = usize::from(u16::from_le_bytes([elf[56], elf[57]]));
    if phentsize < 56 || phnum == 0 || phnum > 1024 {
        return Err("ELF program-header table is invalid or unbounded".to_owned());
    }
    for index in 0..phnum {
        let at = phoff
            .checked_add(
                index
                    .checked_mul(phentsize)
                    .ok_or("ELF header range overflow")?,
            )
            .ok_or("ELF header range overflow")?;
        let header = elf
            .get(at..at.checked_add(56).ok_or("ELF header range overflow")?)
            .ok_or("ELF program-header table is truncated")?;
        let kind = u32::from_le_bytes(header[0..4].try_into().unwrap());
        let flags = u32::from_le_bytes(header[4..8].try_into().unwrap());
        if kind != 1 || flags & 1 == 0 {
            continue;
        }
        let file_offset = u64::from_le_bytes(header[8..16].try_into().unwrap());
        let virtual_address = u64::from_le_bytes(header[16..24].try_into().unwrap());
        let file_size = u64::from_le_bytes(header[32..40].try_into().unwrap());
        let Some(segment_end) = virtual_address.checked_add(file_size) else {
            return Err("ELF executable segment range overflows".to_owned());
        };
        let candidate_end = elf_vaddr
            .checked_add(length as u64)
            .ok_or("candidate ELF virtual-address range overflows")?;
        if elf_vaddr < virtual_address || candidate_end > segment_end {
            continue;
        }
        let offset = file_offset
            .checked_add(elf_vaddr - virtual_address)
            .ok_or("ELF candidate file offset overflows")?;
        let offset = usize::try_from(offset)
            .map_err(|_| "ELF candidate file offset does not fit the host".to_owned())?;
        if offset
            .checked_add(length)
            .is_some_and(|end| end <= elf.len())
        {
            return Ok(offset);
        }
    }
    Err(format!(
        "candidate ELF virtual address 0x{elf_vaddr:x} is outside executable file-backed ELF segments"
    ))
}

fn elf_type(elf: &[u8]) -> Result<u16, String> {
    if elf.len() < 64 || &elf[..4] != b"\x7fELF" || elf[4] != 2 || elf[5] != 1 {
        return Err("rip-hit ELF must be a little-endian ELF64 image".to_owned());
    }
    Ok(u16::from_le_bytes([elf[16], elf[17]]))
}

fn load_guest_rip_hit_spec(path: &str) -> Result<LoadedGuestRipHitSpec, String> {
    let spec_path = Path::new(path);
    let raw = fs::read(spec_path).map_err(|error| format!("{path}: {error}"))?;
    let parsed: GuestRipHitSpecFile = serde_json::from_slice(&raw)
        .map_err(|error| format!("{path}: invalid RIP hit JSON: {error}"))?;
    let parent = spec_path.parent().unwrap_or_else(|| Path::new("."));
    let elf_path = {
        let input = Path::new(&parsed.elf_path);
        if input.is_absolute() {
            input.to_owned()
        } else {
            parent.join(input)
        }
    };
    let elf = fs::read(&elf_path).map_err(|error| format!("{}: {error}", elf_path.display()))?;
    let actual_sha256 = sha256_hex(&elf);
    if !actual_sha256.eq_ignore_ascii_case(&parsed.elf_sha256) {
        return Err(format!(
            "RIP hit ELF SHA-256 mismatch: expected {}, got {actual_sha256}",
            parsed.elf_sha256
        ));
    }
    match elf_type(&elf)? {
        2 if parsed.load_bias != 0 => {
            return Err("ET_EXEC RIP hit ELF requires load_bias 0".to_owned());
        }
        2 | 3 => {}
        _ => return Err("RIP hit ELF must be ET_EXEC or ET_DYN".to_owned()),
    }
    let candidates = parsed
        .candidates
        .into_iter()
        .map(|candidate| {
            let expected_bytes = parse_hex_bytes(&candidate.expected_bytes)?;
            let offset =
                elf_executable_file_offset(&elf, candidate.elf_vaddr, expected_bytes.len())?;
            if elf[offset..offset + expected_bytes.len()] != expected_bytes {
                return Err(format!(
                    "candidate 0x{:x} bytes do not match the hashed ELF",
                    candidate.elf_vaddr
                ));
            }
            Ok(od_machine::GuestRipHitCandidate {
                elf_vaddr: candidate.elf_vaddr,
                expected_bytes,
                form_tag: candidate.form_tag,
                symbol: candidate.symbol,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let spec = od_machine::GuestRipHitSpec {
        elf_sha256: actual_sha256,
        load_bias: parsed.load_bias,
        candidates,
    };
    spec.validate().map_err(str::to_owned)?;
    for candidate in &spec.candidates {
        let guest_rip = spec.load_bias + candidate.elf_vaddr;
        let sign = (guest_rip >> 47) & 1;
        if (sign == 0 && guest_rip >> 48 != 0) || (sign == 1 && guest_rip >> 48 != 0xffff) {
            return Err(format!(
                "candidate guest RIP 0x{guest_rip:x} is non-canonical"
            ));
        }
    }
    let output = Path::new(&parsed.output_path);
    let output_path = if output.is_absolute() {
        output.to_owned()
    } else {
        parent.join(output)
    };
    if output_path == spec_path || output_path == elf_path {
        return Err("RIP hit output must not alias the spec or ELF".to_owned());
    }
    Ok(LoadedGuestRipHitSpec {
        spec,
        spec_path: spec_path.to_owned(),
        elf_path,
        output_path: output_path.to_string_lossy().into_owned(),
    })
}

/// The reports' `budget` field: the number, or `"unlimited"`.
fn budget_json(budget: u64) -> Value {
    if budget == UNLIMITED_BUDGET {
        json!("unlimited")
    } else {
        json!(budget)
    }
}

const USAGE: &str = "boot-firmware --image <bin> --com1-out <file> --budget <steps>|unlimited [--stop-on-sigterm [--stop-on-parent-exit]] [--com1-live <new file>] [--idle-pacing instant|realtime] \
                    [--fv-app hello|ebs|vars|rt|acpi|gop|blk|fs|tpm|reboot] [--tpm [--tpm-log] [--tpm-state-in <file>] [--tpm-state-out <new file>]] [--xhci [--xhci-keys <list> | --xhci-keys-at <retired>:<list> ... | --input-fd <n>]] [--frame-shm-fd <n> [--second-frame-shm-fd <n>] [--frame-interval-ms <ms>]] [--nvram-reboot-out <file>] \
                    [--reboot-cycles <n> [--reboot-kind cold|warm]] [--reset-restarts <n>|unlimited] \
                    [--nvram-in <file>] [--nvram-out <file>] \
                    [--acpi-out <file>] [--framebuffer-out <file>] [(--nvme-image <raw> | --disk <path>[,ro]) [--nvme-pci] [--disk-write-cache <path> ...] [--nvme-mdts <1..8>]] \
                    [--cpu-loop firmware|unified [--guest linux|windows] [--msr-unknown gp|stop]] [--vcpus <1..4>] [--parallel] [--lock-memory] [--turbo-order tso] [--ram-mib <n>] [--mark-rip <hex>] [--sample-rip <hex> ...] [--op-histogram-out <file>] [--rip-hit-spec <json>] [--no-turbo] [--turbo-stats] [--turbo-profile] [--turbo-compat32] \
                    [--page-fault-signature <hex-bytes>] \
                    [--device-errors stop|log[:<n>]] [--cr0-log <n>] \
                    [--stop-snapshot <file> [--peek (<hex>|rip_module+<hex>)[:<bytes>] ...]] [--phase-log <file>] \
                    [--framebuffer-every <virtual seconds> --framebuffer-dir <dir> \
                    [--framebuffer-max-files <n>] [--framebuffer-max-bytes <n>]] \
                    [--display-test-disk <raw> --display-test-sha256 <hex> [--display-test-pci]] [--display-pci]\n\
\x20\x20--display-test-disk with --display-test-sha256: laboratory-only, installed S8-20 unified \
Windows with one writable system.raw and --nvme-pci; captures and verifies one bounded raw image \
then attaches it as the final read-only NVMe namespace. --display-test-pci selects the two-screen \
PCI candidate board for direct ROM/firmware experiments; the supplied disk still determines guest behavior. \
It requires the unified interleaved profile and --no-turbo. --display-pci is the one-screen installed \
Windows PCI route and requires --parallel (Turbo/TSO), --xhci, and --nvme-pci.\n\
\x20\x20--disk <path>,ro: the file is opened read-only under a shared lock and the namespace is \
write protected: the guest sees NSATTR bit 0 and every Write is refused with Namespace is Write \
Protected (docs/specs/NVME_DEVICE.md 14.6); the file is never modified.\n\
\x20\x20--disk-write-cache <path>: opt in per writable disk (up to four); every cached disk is flushed at the boundary.\n\
\x20\x20--disk with --nvram-reboot-out: the second boot reopens the disk after the first \
board is dropped, so the writer lock (LOCK_EX) is released between the two boots \
(limitation until S8-23).\n\
\x20\x20--cpu-loop unified runs through the turbo engine (a template JIT) where the host has one; \
--no-turbo runs every instruction through the general interpreter step (the reference mode), and \
--turbo-stats prints the statistics of the engine to stderr at the end of the run; --turbo-profile \
prints them with the profile of its slow exits (the forms the general step ran for it, why, and the \
host time after them; it reads the clock twice per run: never for speed).\n\
\x20\x20--page-fault-signature <hex-bytes> (parallel unified Windows only): record at most one matching \
CPL3 user-read-not-present #PF (error code 4) per vCPU, before delivery; the snapshot contains GPRs, \
CR3, CR2, error code and a read-only page-table walk. Match is exact instruction bytes; max 15 bytes.\n\
\x20\x20--lock-memory: wires the board RAM into physical memory (mlock): the host neither swaps \
nor compresses it. A range that cannot be wired is a warning on stderr and the machine runs \
unwired; wired pages stay wired until the process exits.\n\
\x20\x20--nvme-pci (--cpu-loop unified, with --nvme-image or --disk): the NVMe controller is a PCI \
function (bus 0, slot 4, BAR0 0xFC004000, INTx to GSI 16) instead of the firmware's fixed window; \
the firmware finds it through ECAM and the report records nvme_pci: true.\n\
\x20\x20--nvme-mdts <1..8> (with --nvme-image or --disk): the controller's largest transfer of one \
command is 2^n pages of 4 KiB instead of 2^8 (a test of drivers that split transfers); with \
several --disk it applies to every controller. Every run with an NVMe disk reports nvme_io: the \
Read and Write commands the boot disk (ordinal 0) completed successfully and their sectors; each \
extra --disk is reported by ordinal in nvme_io_extra. With --reset-restarts the top-level nvme_io \
is the last boot's; each earlier boot keeps its own in previous_boots[*].nvme_io.\n\
\x20\x20--peek (with --stop-snapshot, up to 16): the snapshot also holds the guest-virtual bytes at the \
hexadecimal address, or at the hexadecimal offset from the base of the image that covers RIP \
(rip_module+<hex>), 64 bytes unless :<bytes> (decimal, 1 to 4096) is given; reads only, like the \
rest of the snapshot.\n\
\x20\x20--device-errors (--cpu-loop unified): stop (the default) ends the run on the first guest PIO or \
MMIO access a device refuses or no device serves; log is a DIAGNOSTIC run: such an access is \
completed as an open bus (a write is dropped, a read returns all ones) and counted by device, \
address, direction, width and error in the report's device_errors, up to <n> accesses (100000 \
by default) and 4096 groups, after which the next refusal stops the run as with stop. The \
result of a log run is not a compatibility result: the guest runs on past what the model refused.\n\
\x20\x20--cr0-log <n> (--cpu-loop unified, n from 1 to 4096): the report's cr0_writes lists the first \
<n> instructions that changed CR0 and failed attempts of MOV CR0 (RIP with its module and RVA, CPL, \
old and new CR0 or the fault, RAX, RCX, RDI, and the run's retired instructions, delivered \
exceptions and interrupts at that point) and counts all of them; it changes no result.\n\
\x20\x20--tpm-log (with --tpm): the report's tpm_log counts the TPM2 commands the guest started through \
the CRB and lists the first 256 with the board's virtual time at START (ns, the clock of virtual_ns and \
of --mark-rip), the command code and the response code, then counts the accepted guest accesses to \
the CRB registers per locality, register and direction with the time of the first and the last (the \
board clock, precise to a quantum of the loop); never parameters, register values or response data; \
it changes no result.";
/// The largest `<n>` of `--cr0-log`.
const CR0_LOG_MAX_LIMIT: usize = 4096;
/// `--device-errors log` without a limit: the accesses the log absorbs before it stops the run.
const DEVICE_ERROR_LOG_DEFAULT_LIMIT: u64 = 100_000;
/// The largest `<n>` of `--device-errors log:<n>`.
const DEVICE_ERROR_LOG_MAX_LIMIT: u64 = 1_000_000_000;
/// The status of a `--device-errors log` run that reached a completed stop after it absorbed at
/// least one refused access, and its exit code (the codes of `boot-firmware`: 0 completed,
/// 3 invalid input, 4 loader error, 5 error, 6 firmware stop, 7 this).
const STATUS_COMPLETED_WITH_ABSORBED_DEVICE_ERRORS: &str = "completed_with_absorbed_device_errors";
const EXIT_COMPLETED_WITH_ABSORBED_DEVICE_ERRORS: u8 = 7;
// Match the milestones in the given order. Repeated RIPs consume separate
// visits, and later milestones remain pending until the next expected RIP.
const MAX_RIP_SAMPLES: usize = 64;
const MAX_TRACE_CALLS: usize = 64;

/// One process mapping with a full turbo arena for each vCPU.
fn turbo_arenas(
    vcpus: usize,
) -> Result<Vec<od_host::JitArenaPart>, od_host::ExecutableMemoryError> {
    let bytes = od_machine::TURBO_ARENA_BYTES
        .checked_mul(vcpus)
        .ok_or(od_host::ExecutableMemoryError::AllocationFailed)?;
    Ok(od_host::JitArena::new(bytes)?.split(vcpus))
}

/// Wires every `(address, len)` into physical memory (`mlock`): the host then neither swaps nor
/// compresses them. A failure is a warning, not a run error: the machine runs unwired as before.
/// Returns the bytes wired and the number of ranges that could not be wired.
///
/// # Safety
/// Each range must be a live mapping owned by this process for the rest of the run (the RAM
/// backing of the board).
unsafe fn lock_ranges(
    what: &str,
    ranges: impl IntoIterator<Item = (*mut u8, usize)>,
) -> (usize, usize) {
    let page = host_page_size();
    let mut locked = 0usize;
    let mut failed = 0usize;
    let mut first = None;
    for (address, len) in ranges {
        if len == 0 {
            continue;
        }
        // `mlock` wants page-aligned ranges: round out to the pages holding this one. The range
        // comes from a whole allocation, so its surrounding pages are mapped.
        let start = address as usize & !(page - 1);
        let end = (address as usize + len).div_ceil(page) * page;
        // SAFETY: the caller guarantees each range is a live owned mapping; rounding out stays
        // inside the allocation's pages.
        if unsafe { libc::mlock(start as *const libc::c_void, end - start) } == 0 {
            locked += len;
        } else {
            failed += 1;
            first.get_or_insert_with(|| std::io::Error::last_os_error());
        }
    }
    if let Some(error) = first {
        eprintln!(
            "memory lock ({what}): {locked} bytes wired, {failed} range(s) not wired: {error}"
        );
    }
    (locked, failed)
}

/// The host page size, for the page-aligned ranges of `mlock`.
fn host_page_size() -> usize {
    // SAFETY: `sysconf` with a constant name only reads a process-wide value.
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    usize::try_from(page)
        .ok()
        .filter(|page| page.is_power_of_two())
        .unwrap_or(4096)
}
const DUMP_USAGE: &str =
    "dump-handoff-block --out <file> [--fv-app hello|ebs|vars|rt|acpi|gop|blk|fs|tpm|reboot]";
const PREPARE_NVRAM_USAGE: &str =
    "prepare-secure-boot-nvram setup|defaults --out <new file> [--nvram-in <protected snapshot>]";

struct Options {
    image: String,
    vcpus: usize,
    parallel: bool,
    /// `--lock-memory`: wire the board RAM into physical memory (`mlock`), so the host neither
    /// swaps nor compresses it.
    lock_memory: bool,
    turbo_order: od_machine::MemoryOrder,
    /// S7-32: `--guest linux|windows` (unified loop only): the CPUID profile of the run.
    guest: od_machine::UnifiedGuest,
    /// ISSUE-836: `--msr-unknown gp|stop` (unified loop, `--guest windows`): whether an MSR
    /// outside the Windows MSR file stops the run (`stop`, the ADR-0013 default) or is the
    /// architectural `#GP(0)` the guest kernel handles (`gp`).
    msr_windows_unknown_gp: bool,
    /// S7-32: `--ram-mib <n>`: the guest RAM (a multiple of 2 MiB, 128 MiB by default).
    ram_mib: Option<u64>,
    /// S7-32: `--nvme-pci` (unified loop with an NVMe source): the controller is a PCI function
    /// (slot 4, BAR0 0xFC004000) instead of the firmware's fixed window.
    nvme_pci: bool,
    nat_mac: Option<[u8; 6]>,
    /// `--nvme-mdts <1..8>` (with an NVMe source): the controller's MDTS, 8 by default.
    nvme_mdts: Option<u8>,
    com1_out: String,
    /// `--budget <n>`, or [`UNLIMITED_BUDGET`] for `--budget unlimited`.
    budget: u64,
    /// `--stop-on-sigterm` (unified loop only): SIGTERM ends the run like a guest shutdown, with
    /// the report and every requested output written; the report says `host_stop: true`.
    stop_on_sigterm: bool,
    /// `--stop-on-parent-exit` (needs `--stop-on-sigterm`): the death of the parent process is a
    /// stop request like SIGTERM, reported with `host_stop_reason: "parent_exit"`.
    stop_on_parent_exit: bool,
    /// `--com1-live FILE`: COM1 streamed into a new file while the guest runs (`com1_live`).
    com1_live: Option<String>,
    /// `--idle-pacing instant|realtime`: how fast the virtual clock goes while every vCPU sleeps.
    idle_pacing: IdlePacing,
    fv_app: Option<FirmwareFvApp>,
    nvram_reboot_out: Option<String>,
    nvram_in: Option<String>,
    nvram_out: Option<String>,
    tpm_state_in: Option<String>,
    tpm_state_out: Option<String>,
    acpi_out: Option<String>,
    framebuffer_out: Option<String>,
    /// Smoke-suite input: the whole file is copied into memory and attached as
    /// a volatile namespace. Guest writes never reach the file.
    nvme_image: Option<String>,
    /// S8-21: RAW file attached through the stage 5 persistent backend (locked,
    /// durable flush after each write), or read-only with `disk_read_only`.
    /// Mutually exclusive with `nvme_image`.
    disk: Option<String>,
    /// Explicit laboratory-only display driver disk source and pinned digest.
    display_test_disk: Option<String>,
    display_test_sha256: Option<String>,
    /// Direct laboratory PCI display path, requiring the verified payload disk profile.
    display_test_pci: bool,
    /// Internal installed Windows PCI display path with one screen.
    display_pci: bool,
    /// S8-21: `--disk <path>,ro`: shared read lease and a write-protected namespace.
    disk_read_only: bool,
    /// One owned snapshot captured before the first guest fetch; consumed by the first boot.
    display_test_snapshot: Option<Vec<u8>>,
    extra_disks: Vec<(String, bool)>,
    data_disks: Vec<String>,
    disk_write_cache: Vec<usize>,
    tpm: bool,
    /// S7-32 slice W: `--tpm-log` (with `--tpm`): the report carries the CRB command log.
    tpm_log: bool,
    /// S7-34: the board gets the PCI ECAM window and the xHCI controller with the keyboard on
    /// port 1 and the absolute pointer on port 2 (`--xhci`; XHCI_DEVICE.md).
    xhci: bool,
    /// S7-34 slice C: HID key events (Usage ID, pressed) fed to the keyboard behind the xHCI
    /// controller while the ROM runs (`--xhci-keys`, see [`parse_xhci_keys`]).
    xhci_keys: Vec<(u8, bool)>,
    scheduled_xhci: Vec<(u64, u8, bool)>,
    /// `--input-fd N` (with `--xhci`, unified Windows, 2..=4 vCPUs): the read end of the input
    /// channel (EXECUTOR_CHANNELS_V1 section 2).
    input_fd: Option<i32>,
    /// `--frame-shm-fd N` (unified Windows, 2..=4 vCPUs): the shared-memory frame channel
    /// (EXECUTOR_CHANNELS_V1 section 3), and `--frame-interval-ms` its shortest real-time period.
    frame_shm_fd: Option<i32>,
    /// `--second-frame-shm-fd N` (display-test PCI): an independent ODEF channel for screen 1.
    second_frame_shm_fd: Option<i32>,
    usb_storage_fd: Option<i32>,
    frame_interval: std::time::Duration,
    /// S7-26: boot, reset in process and boot again this many times (`--fv-app reboot`).
    reboot_cycles: Option<u64>,
    reset_restarts: Option<u32>,
    reboot_kind: PlatformResetKind,
    sample_rips: Vec<u64>,
    /// S8-10: JSON snapshot of the stopped machine (any stop except machine `Shutdown`).
    stop_snapshot: Option<String>,
    /// S7-32: guest-virtual reads written into the stop snapshot (`--peek`).
    peeks: Vec<stop_snapshot::Peek>,
    /// S8-11: JSON lines, one per phase event.
    phase_log: Option<String>,
    /// S8-11: periodic raw screen dumps of any boot.
    framebuffer: Option<FramebufferDumps>,
    /// S7-31c: `--cpu-loop unified` runs the ROM and the guest it starts in the CPL0 profile set
    /// loop on a board with the Linux profile (ADR-0013 variant (b)).
    unified: bool,
    /// S7-31d: `--mark-rip` (unified loop only): record the first boundary at this RIP.
    mark_rip: Option<u64>,
    /// Bounded opt-in: capture a matching CPL3 #PF instruction per vCPU in parallel Windows.
    page_fault_signature: Option<Vec<u8>>,
    /// S7-31q: `--trace-call NAME=0xADDR[:guid=N][:name=N]` (unified loop only): watch the entry of
    /// a ROM function (physical address); N (0..=3) is the argument that points to a GUID or to a
    /// UCS-2 name. The report lists each call with its GUID and name, never values.
    trace_calls: Vec<od_machine::CallTraceTarget>,
    /// S7-31q: `--trace-system-table <hex>`: the guest address of `EFI_SYSTEM_TABLE`, for the `slot=` targets.
    trace_system_table: Option<u64>,
    /// PERF-20: `--op-histogram-out <file>` (unified loop only): the histogram of the retired
    /// operations (operation, operand kind, operand size, CPL) as JSON.
    op_histogram_out: Option<String>,
    /// Opt-in exact guest-RIP hit spec for unified Windows SMP diagnostics.
    rip_hit_spec: Option<String>,
    /// `--no-turbo` (unified loop only): the loop runs the general interpreter step only (the
    /// reference mode); by default it runs through the turbo engine where the host has one.
    no_turbo: bool,
    /// Explicit bounded Windows compatibility-mode native diagnostic.
    turbo_compat32: bool,
    /// `--turbo-stats` (unified loop only): the statistics of the turbo engine go to stderr at the
    /// end of the run.
    turbo_stats: bool,
    /// S7-32 `--turbo-profile` (unified loop only): `--turbo-stats` with the profile of the slow
    /// exits.
    turbo_profile: bool,
    /// S7-32 diagnostic `--device-errors log[:<n>]` (unified loop only): the number of refused
    /// device accesses the run absorbs and logs; `None` (`stop`, the default) ends the run on
    /// the first one.
    device_error_limit: Option<u64>,
    /// S7-32 slice R `--cr0-log <n>` (unified loop only): the journal of `MOV CR0` keeps `n`
    /// entries.
    cr0_log: Option<usize>,
}

/// `--framebuffer-every`, `--framebuffer-dir` and the limits.
struct FramebufferDumps {
    dir: String,
    every_ns: u64,
    max_files: u64,
    max_bytes: u64,
}

/// Where the single NVMe namespace of the board comes from.
#[derive(Clone, Copy)]
enum NvmeSource<'a> {
    Memory(&'a str),
    Disk { path: &'a str, read_only: bool },
}

impl Options {
    fn nvme_path(&self) -> Option<&str> {
        self.disk.as_deref().or(self.nvme_image.as_deref())
    }

    fn nvme_source(&self) -> Option<NvmeSource<'_>> {
        match (&self.disk, &self.nvme_image) {
            (Some(path), _) => Some(NvmeSource::Disk {
                path,
                read_only: self.disk_read_only,
            }),
            (None, Some(path)) => Some(NvmeSource::Memory(path)),
            (None, None) => None,
        }
    }
}

fn parse_trace_call(value: &str) -> Result<od_machine::CallTraceTarget, String> {
    let invalid = || {
        format!(
            "invalid --trace-call '{value}'; expected NAME=0xADDR[:guid=N][:name=N][:slot=OFFSET]"
        )
    };
    let (name, rest) = value.split_once('=').ok_or_else(invalid)?;
    let mut parts = rest.split(':');
    let address = parts.next().ok_or_else(invalid)?;
    let physical = u64::from_str_radix(address.strip_prefix("0x").unwrap_or(address), 16)
        .map_err(|_| invalid())?;
    let (mut guid_arg, mut name_arg, mut rt_slot) = (None, None, None);
    for part in parts {
        let (key, number) = part.split_once('=').ok_or_else(invalid)?;
        match key {
            "guid" | "name" => {
                let index: u8 = number
                    .parse()
                    .ok()
                    .filter(|index| *index < 4)
                    .ok_or_else(invalid)?;
                let slot = if key == "guid" {
                    &mut guid_arg
                } else {
                    &mut name_arg
                };
                if slot.replace(index).is_some() {
                    return Err(invalid());
                }
            }
            "slot" if rt_slot.is_none() => {
                rt_slot = Some(number.parse::<u16>().map_err(|_| invalid())?)
            }
            _ => return Err(invalid()),
        }
    }
    if name.is_empty() || (physical == 0 && rt_slot.is_none()) {
        return Err(invalid());
    }
    Ok(od_machine::CallTraceTarget {
        name: name.to_owned(),
        physical,
        guid_arg,
        name_arg,
        rt_slot,
    })
}

fn parse_page_fault_signature(value: &str) -> Result<Vec<u8>, String> {
    let hex = value.strip_prefix("0x").unwrap_or(value);
    if !hex.is_ascii()
        || !hex.bytes().all(|byte| byte.is_ascii_hexdigit())
        || hex.is_empty()
        || hex.len() % 2 != 0
        || hex.len() > 30
    {
        return Err(
            "--page-fault-signature expects 1 to 15 bytes of even-length hexadecimal".into(),
        );
    }
    (0..hex.len())
        .step_by(2)
        .map(|offset| {
            u8::from_str_radix(&hex[offset..offset + 2], 16)
                .map_err(|_| "--page-fault-signature contains non-hexadecimal bytes".to_owned())
        })
        .collect()
}

fn tpm_config(snapshot: Option<Vec<u8>>) -> io::Result<TpmConfig> {
    let mut config = TpmConfig {
        entropy: vec![0; 48],
        snapshot,
    };
    File::open("/dev/urandom")?.read_exact(&mut config.entropy)?;
    Ok(config)
}

// od-tpm accepts at most a 1 MiB payload, plus a 16-byte header and SHA-256.
pub(crate) const TPM_STATE_MAX_BYTES: u64 = (1 << 20) + 48;

fn read_tpm_state(path: &str) -> io::Result<Vec<u8>> {
    #[cfg(not(unix))]
    return Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "private TPM state requires Unix file permissions",
    ));
    #[cfg(unix)]
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let before = fs::symlink_metadata(path)?;
    if !before.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "TPM state must be a regular file",
        ));
    }
    let mut open = OpenOptions::new();
    open.read(true);
    #[cfg(unix)]
    open.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let file = open.open(path)?;
    let after = file.metadata()?;
    #[cfg(unix)]
    if !after.is_file()
        || before.dev() != after.dev()
        || before.ino() != after.ino()
        || after.mode() & 0o077 != 0
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "TPM state must be private and unchanged while opening",
        ));
    }
    if after.len() > TPM_STATE_MAX_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "TPM state exceeds the size limit",
        ));
    }
    // The snapshot contains secrets: avoid growth reallocations that leave old copies behind.
    let mut bytes = Vec::with_capacity(TPM_STATE_MAX_BYTES as usize + 1);
    file.take(TPM_STATE_MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > TPM_STATE_MAX_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "TPM state exceeds the size limit",
        ));
    }
    Ok(bytes)
}

/// The explicit UTC base of the board RTC: 2024-01-01T00:00:00Z.
const RTC_BASE_UNIX_SECONDS: u64 = 1_704_067_200;

/// The board the unified loop runs the Linux profile on.
fn apply_unified(config: &mut FirmwareBoardConfig) {
    // The Linux profile needs the PM block, the ACPI tables and the ECAM window.
    config.linux_profile = true;
    config.acpi_pm = true;
    config.acpi_tables = true;
    config.pci_ecam = true;
    // Without an RTC base the CMOS ports are absent (reads 0xFF, so UIP is always set) and the
    // kernel's mc146818_get_time times out: "Unable to read current time from RTC" (S7-31o,
    // ISSUE-641). The same explicit UTC base as the fv_app boards; never a host date.
    config
        .rtc_base_unix_seconds
        .get_or_insert(RTC_BASE_UNIX_SECONDS);
}

fn display_test_nvme_identity(snapshot: &[u8]) -> od_machine::NvmeConfig {
    debug_assert!(!snapshot.is_empty() && snapshot.len().is_multiple_of(512));
    let mut identity = data_disk_identity("display-test.raw");
    identity.namespace_sectors = (snapshot.len() / 512) as u64;
    identity
}

fn data_disk_identity(name: &str) -> od_machine::NvmeConfig {
    let hash = sha256_hex(name.as_bytes());
    let mut config = od_machine::NvmeConfig::default();
    config.serial[..3].copy_from_slice(b"ODD");
    config.serial[3..].copy_from_slice(&hash.as_bytes()[..17]);
    for i in 1..16 {
        config.subsystem_uuid[i] =
            u8::from_str_radix(&hash[2 * (i - 1)..2 * i], 16).expect("sha256 hex");
        config.namespace_uuid[i] =
            u8::from_str_radix(&hash[32 + 2 * (i - 1)..32 + 2 * i], 16).expect("sha256 hex");
    }
    config.subsystem_uuid[0] = 0xd1;
    config.namespace_uuid[0] = 0xd2;
    config
}

fn board_config(
    fv_app: Option<FirmwareFvApp>,
    reboot: bool,
    tpm: Option<TpmConfig>,
) -> FirmwareBoardConfig {
    let rt = fv_app == Some(FirmwareFvApp::Rt);
    let acpi = fv_app == Some(FirmwareFvApp::Acpi);
    let acpi_present = rt || acpi || tpm.is_some();
    FirmwareBoardConfig {
        fv_app,
        acpi_pm: acpi_present,
        acpi_tables: acpi_present,
        tpm,
        rtc_base_unix_seconds: (rt || acpi).then_some(RTC_BASE_UNIX_SECONDS),
        pci_ecam: acpi,
        // Stable fixture identity for the diagnostic firmware-volume application.
        system_uuid: if acpi {
            *b"\x79\xa3\x31\x49\x27\x43\x80\x43\xa2\x9b\x88\x19\x20\x31\x6b\x40"
        } else {
            [0; 16]
        },
        serial: if acpi {
            b"OD-S7-13".to_vec()
        } else {
            Vec::new()
        },
        nvram: (rt || reboot || fv_app == Some(FirmwareFvApp::Reboot))
            .then_some(NvramConfig::Empty),
        nvme: matches!(fv_app, Some(FirmwareFvApp::Blk | FirmwareFvApp::Fs))
            .then(Default::default)
            .into_iter()
            .collect(),
        ..FirmwareBoardConfig::default()
    }
}

fn parse_app(value: &str) -> Result<FirmwareFvApp, String> {
    match value {
        "hello" => Ok(FirmwareFvApp::Hello),
        "ebs" => Ok(FirmwareFvApp::Ebs),
        "vars" => Ok(FirmwareFvApp::Vars),
        "rt" => Ok(FirmwareFvApp::Rt),
        "acpi" => Ok(FirmwareFvApp::Acpi),
        "gop" => Ok(FirmwareFvApp::Gop),
        "blk" => Ok(FirmwareFvApp::Blk),
        "fs" => Ok(FirmwareFvApp::Fs),
        "tpm" => Ok(FirmwareFvApp::Tpm),
        "reboot" => Ok(FirmwareFvApp::Reboot),
        _ => Err(format!(
            "invalid --fv-app '{value}'; expected hello, ebs, vars, rt, acpi, gop, blk, fs, tpm or reboot"
        )),
    }
}

pub fn dump_handoff(args: &[String]) -> ExitCode {
    let run = || -> Result<(), String> {
        let mut out = None;
        let mut app = None;
        for option in args.chunks(2) {
            match option {
                [name, value] if name == "--out" && out.is_none() => out = Some(value),
                [name, value] if name == "--fv-app" && app.is_none() => {
                    app = Some(parse_app(value)?);
                }
                _ => return Err(format!("usage: {DUMP_USAGE}")),
            }
        }
        let path = out.ok_or_else(|| format!("usage: {DUMP_USAGE}"))?;
        // Only the descriptor is serialized. No TPM is created by this command.
        let tpm =
            matches!(app, Some(FirmwareFvApp::Tpm | FirmwareFvApp::Reboot)).then(|| TpmConfig {
                entropy: Vec::new(),
                snapshot: None,
            });
        let block = firmware_handoff_block(&board_config(app, false, tpm))
            .map_err(|error| format!("{error:?}"))?;
        fs::write(path, block).map_err(|error| format!("{path}: {error}"))
    };
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("dump-handoff-block: {error}");
            ExitCode::from(3)
        }
    }
}

pub fn run(args: &[String]) -> ExitCode {
    let mut options = match parse(args) {
        Ok(options) => options,
        Err(detail) => return emit(failure("invalid_input", "arguments", detail), 3),
    };
    if options.vcpus > 2 {
        eprintln!(
            "--vcpus 3..=4: experimental diagnostic configuration; product support is pending S6-38 validation"
        );
    }
    if options.stop_on_sigterm {
        match crate::host_stop::install() {
            Ok(flag) => {
                if options.stop_on_parent_exit {
                    crate::host_stop::watch_parent(flag, std::time::Duration::from_millis(50));
                }
            }
            Err(detail) => return emit(failure("invalid_input", "stop_on_sigterm", detail), 3),
        }
    }
    if let Some(reboot_out) = &options.nvram_reboot_out
        && let Err(error) = validate_reboot_paths(&options.image, &options.com1_out, reboot_out)
    {
        return emit(failure("invalid_input", "paths", error), 3);
    }
    if let Some(path) = &options.acpi_out
        && let Err(error) = validate_output_paths(&options.image, &options.com1_out, path)
    {
        return emit(failure("invalid_input", "paths", error), 3);
    }
    if let Some(path) = &options.framebuffer_out
        && let Err(error) = validate_framebuffer_paths(&options.image, &options.com1_out, path)
    {
        return emit(failure("invalid_input", "paths", error), 3);
    }
    if let Some(path) = options.nvme_path()
        && let Err(error) = validate_nvme_paths(path, &options)
    {
        return emit(failure("invalid_input", "paths", error), 3);
    }
    if let Err(error) = validate_all_disk_paths(&options) {
        return emit(failure("invalid_input", "paths", error), 3);
    }
    if let Some(limit) = options.reset_restarts {
        if let Err(error) = validate_reset_artifact_families(&options, limit) {
            return emit(failure("invalid_input", "paths", error), 3);
        }
    }
    if let Err(error) = validate_nvram_paths(&options) {
        return emit(failure("invalid_input", "paths", error), 3);
    }
    if let Err(error) = validate_diagnostic_paths(&options) {
        return emit(failure("invalid_input", "paths", error), 3);
    }
    if options.display_test_disk.is_some()
        && let Err(error) = validate_display_test_output_aliases(&options)
    {
        return emit(failure("invalid_input", "display_test_disk", error), 3);
    }
    if let (Some(path), Some(digest)) = (
        options.display_test_disk.as_deref(),
        options.display_test_sha256.as_deref(),
    ) {
        let system = options
            .disk
            .as_deref()
            .expect("display profile requires system disk");
        options.display_test_snapshot = match capture_display_test_snapshot(path, digest, system) {
            Ok(snapshot) => Some(snapshot),
            Err(error) => return emit(failure("invalid_input", "display_test_disk", error), 3),
        };
    }
    let rip_hit_capture = match options
        .rip_hit_spec
        .as_deref()
        .map(load_guest_rip_hit_spec)
        .transpose()
    {
        Ok(capture) => capture,
        Err(error) => return emit(failure("invalid_input", "rip_hit_spec", error), 3),
    };
    if let Some(capture) = &rip_hit_capture {
        if let Err(error) = validate_guest_rip_hit_output_path(&options, capture) {
            return emit(failure("invalid_input", "rip_hit_spec", error), 3);
        }
    }
    if let Err(error) = validate_tpm_paths(&options) {
        return emit(failure("invalid_input", "tpm_state", error), 3);
    }
    let mut image = Vec::with_capacity(FIRMWARE_IMAGE_BYTES + 1);
    let read = File::open(&options.image).and_then(|file| {
        file.take(FIRMWARE_IMAGE_BYTES as u64 + 1)
            .read_to_end(&mut image)
    });
    if let Err(error) = read {
        return emit(failure("invalid_input", "image_file", error.to_string()), 3);
    }
    let tpm = if options.tpm
        || matches!(
            options.fv_app,
            Some(FirmwareFvApp::Tpm | FirmwareFvApp::Reboot)
        ) {
        let snapshot = match options
            .tpm_state_in
            .as_deref()
            .map(read_tpm_state)
            .transpose()
        {
            Ok(snapshot) => snapshot,
            Err(error) => {
                return emit(
                    failure(
                        "invalid_input",
                        "tpm_state_in",
                        format!("cannot read private TPM state: {:?}", error.kind()),
                    ),
                    3,
                );
            }
        };
        match tpm_config(snapshot) {
            Ok(config) => Some(config),
            Err(error) => {
                return emit(failure("loader_error", "tpm_entropy", error.to_string()), 4);
            }
        }
    } else {
        None
    };
    let mut config = board_config(options.fv_app, options.nvram_reboot_out.is_some(), tpm);
    config.vcpu_count = options.vcpus;
    config.nic = options.nat_mac.map(|mac| od_machine::NicConfig { mac });
    if options.unified {
        apply_unified(&mut config);
    }
    if options.display_test_pci || options.display_pci {
        config.display_enabled = true;
        config.second_screen = options.display_test_pci;
    }
    if let Some(mib) = options.ram_mib {
        // The board validates the range and the 2 MiB multiple (`validate_config`); only the
        // conversion is checked here.
        let Some(bytes) = mib.checked_mul(1 << 20) else {
            return emit(
                failure(
                    "invalid_input",
                    "arguments",
                    format!("--ram-mib {mib} is too large"),
                ),
                3,
            );
        };
        config.ram_bytes = bytes;
    }
    if options.nvme_path().is_some() {
        config.nvme = (0..1
            + options.extra_disks.len()
            + usize::from(options.display_test_disk.is_some()))
            .map(|index| {
                let mut identity = od_machine::NvmeConfig::default();
                if index > 0 {
                    if options.display_test_disk.is_some() && index == 1 + options.extra_disks.len()
                    {
                        identity = display_test_nvme_identity(
                            options
                                .display_test_snapshot
                                .as_deref()
                                .expect("display snapshot captured before board setup"),
                        );
                    } else if let Some(path) = options.data_disks.get(index - 1) {
                        let name = Path::new(path)
                            .file_name()
                            .and_then(|s| s.to_str())
                            .expect("validated data name");
                        identity = data_disk_identity(name);
                    } else {
                        identity.serial[11] = b'1' + index as u8;
                        identity.subsystem_uuid[0] ^= index as u8;
                        identity.namespace_uuid[0] ^= index as u8;
                    }
                }
                // `--nvme-mdts` applies to every controller.
                if let Some(mdts) = options.nvme_mdts {
                    identity.mdts = mdts;
                }
                identity
            })
            .collect();
        config.nvme_pci = options.nvme_pci;
    }
    if options.xhci {
        config.pci_ecam = true;
        config.xhci = Some(Default::default());
    }
    if let Some(path) = &options.nvram_in {
        let bytes = match read_nvram_snapshot(path) {
            Ok(bytes) => bytes,
            Err(error) => return emit(failure("invalid_input", "nvram_in", error.to_string()), 3),
        };
        config.nvram = Some(NvramConfig::Snapshot(bytes));
    } else if options.nvram_out.is_some()
        || (options.nvme_path().is_some() && options.fv_app.is_none())
    {
        config.nvram.get_or_insert(NvramConfig::Empty);
    }
    if let Some(cycles) = options.reboot_cycles {
        return run_reboot_cycles(&options, &image, &config, cycles);
    }
    // The journal creates its files (the phase log and the dump directory), so only its
    // configuration is built here; `boot` creates it once the image is loaded and the NVMe
    // controller is attached. A run refused before that point (bad arguments or paths, an
    // unreadable image or NVRAM snapshot, a loader or NVMe refusal) leaves neither file behind.
    // Temporary files a killed earlier run left next to the state files it would publish.
    for path in [
        options.nvram_out.as_deref(),
        options.tpm_state_out.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        remove_stale_temporaries(path);
    }
    let mut diagnostics = Diagnostics {
        stop_snapshot: options.stop_snapshot.clone(),
        peeks: options.peeks.clone(),
        op_histogram_out: options.op_histogram_out.clone(),
        rip_hit_spec: rip_hit_capture.as_ref().map(|capture| capture.spec.clone()),
        rip_hit_out: rip_hit_capture
            .as_ref()
            .map(|capture| capture.output_path.clone()),
        no_turbo: options.no_turbo,
        #[cfg(feature = "s8-20-nvme-fixture")]
        display_test_pci: options.display_test_pci || options.display_pci,
        turbo_compat32: options.turbo_compat32,
        parallel: options.parallel,
        msr_windows_unknown_gp: options.msr_windows_unknown_gp,
        lock_memory: options.lock_memory,
        turbo_order: options.turbo_order,
        turbo_stats: options.turbo_stats || options.turbo_profile,
        turbo_profile: options.turbo_profile,
        page_fault_signature: options.page_fault_signature.clone(),
        journal_config: journal_config(&options),
        journal: None,
        device_error_limit: options.device_error_limit,
        cr0_log: options.cr0_log,
        tpm_log: options.tpm_log,
        reset_mode: options.reset_restarts.is_some(),
        restart: 0,
        retained_backends: Vec::new(),
        display_test_snapshot: options.display_test_snapshot.take(),
        extra_disks: options.extra_disks.clone(),
        data_disks: options.data_disks.clone(),
        disk_write_cache: options.disk_write_cache.clone(),
        scheduled_xhci: options.scheduled_xhci.clone(),
        stop_on_sigterm: options.stop_on_sigterm,
        com1_live: None,
        idle_pacing: options.idle_pacing,
        input: None,
        frame: None,
        second_frame: None,
        epoch: None,
        usb_storage_fd: options.usb_storage_fd,
    };
    // The headers are checked before the guest starts: a bad channel is a refusal (code 3).
    if options.input_fd.is_some()
        || options.frame_shm_fd.is_some()
        || options.second_frame_shm_fd.is_some()
    {
        diagnostics.epoch = Some(crate::published_epoch::shared());
    }
    if let (Some(fd), Some(epoch)) = (options.input_fd, &diagnostics.epoch) {
        match crate::input_channel::InputChannel::open(fd, epoch.clone()) {
            Ok(channel) => {
                diagnostics.input = Some(std::sync::Arc::new(std::sync::Mutex::new(channel)));
            }
            Err(detail) => return emit(failure("invalid_input", "input_fd", detail), 3),
        }
    }
    if let (Some(fd), Some(epoch)) = (options.frame_shm_fd, &diagnostics.epoch) {
        match crate::frame_channel::FrameChannel::open(fd, epoch.clone(), options.frame_interval) {
            Ok(channel) => {
                diagnostics.frame = Some(std::sync::Arc::new(std::sync::Mutex::new(channel)));
            }
            Err(detail) => return emit(failure("invalid_input", "frame_shm_fd", detail), 3),
        }
    }
    if let Some(fd) = options.second_frame_shm_fd {
        match crate::frame_channel::FrameChannel::open_second(
            fd,
            crate::published_epoch::shared(),
            options.frame_interval,
        ) {
            Ok(channel) => {
                diagnostics.second_frame =
                    Some(std::sync::Arc::new(std::sync::Mutex::new(channel)));
            }
            Err(detail) => return emit(failure("invalid_input", "second_frame_shm_fd", detail), 3),
        }
    }
    // The live COM1 file is created last of the refusals, so a run that is refused for its arguments
    // or its channels leaves no file behind.
    if let Some(path) = &options.com1_live {
        let created = com1_live_distinct(
            path,
            &[
                ("--com1-out", &options.com1_out),
                ("--image", &options.image),
            ],
        )
        .and_then(|()| crate::com1_live::Com1Live::create(path));
        match created {
            Ok(live) => diagnostics.com1_live = Some(live),
            Err(detail) => return emit(failure("invalid_input", "com1_live", detail), 3),
        }
    }
    if let Some(limit) = options.reset_restarts {
        return run_reset_restarts(&options, &image, config, diagnostics, limit);
    }
    let nvme = options.nvme_source();
    let mut first = match boot(
        &image,
        &config,
        options.budget,
        &options.com1_out,
        nvme,
        &options.sample_rips,
        &mut diagnostics,
        options.unified.then_some(options.guest),
        options.mark_rip,
        &options.trace_calls,
        options.trace_system_table,
        &options.xhci_keys,
    ) {
        Ok(run) => run,
        Err((value, code)) => return emit(value, code),
    };
    // NVRAM first (inside the boot outputs), then the TPM state: the same order everywhere.
    if let Err((value, code)) = write_boot_outputs(&options, &mut first) {
        return emit(value, code);
    }
    if let Err(error) = publish_tpm_state(&options, &mut first) {
        first.report["status"] = json!("error");
        first.report["error"] = json!({"kind": "tpm_state_out", "detail": format!("publication failed: {:?}", error.kind())});
        return emit(first.report, 5);
    }
    let Some(reboot_out) = options.nvram_reboot_out.clone() else {
        return emit(first.report, first.code);
    };
    if !first.returned_to_firmware() {
        let mut report = first.report;
        if matches!(first.code, 0 | EXIT_COMPLETED_WITH_ABSORBED_DEVICE_ERRORS) {
            report["status"] = json!("error");
            report["error"] =
                json!({"kind": "nvram_reboot", "detail": "first boot did not finish vars"});
        }
        return emit(report, error_exit_code(first.code));
    }
    let Some(snapshot) = first.board.nvram_snapshot() else {
        return emit(
            failure("run_error", "nvram", "NVRAM was not bound".into()),
            5,
        );
    };
    let snapshot_sha256 = sha256_hex(&snapshot);
    let BootRun {
        report: first_report,
        board,
        ..
    } = first;
    // The first output now exists. Check aliases again on case-insensitive filesystems.
    if let Err(error) = validate_reboot_paths(&options.image, &options.com1_out, &reboot_out) {
        let mut value = failure("invalid_input", "paths", error);
        value["initial_boot"] = first_report;
        return emit(value, 3);
    }
    let tpm = match board
        .tpm_state_snapshot()
        .map(|snapshot| tpm_config(Some(snapshot)))
        .transpose()
    {
        Ok(tpm) => tpm,
        Err(error) => {
            let mut value = failure("loader_error", "tpm_entropy", error.to_string());
            value["initial_boot"] = first_report;
            return emit(value, 4);
        }
    };
    // Known limitation (until S8-23): the board owns the persistent disk backend
    // and its writer lock (LOCK_EX). Dropping it releases the lock, and the second
    // boot below opens the --disk file again, so between the two boots another
    // process can take the lock and write the image.
    drop(board);
    let restored = FirmwareBoardConfig {
        nvram: Some(NvramConfig::Snapshot(snapshot)),
        tpm,
        ..config
    };
    let second = match boot(
        &image,
        &restored,
        options.budget,
        &reboot_out,
        nvme,
        &[],
        &mut Diagnostics {
            lock_memory: diagnostics.lock_memory,
            ..Diagnostics::default()
        },
        None,
        None,
        &[],
        None,
        &[],
    ) {
        Ok(run) => run,
        Err((mut value, code)) => {
            value["initial_boot"] = first_report;
            return emit(value, code);
        }
    };
    let completed = second.returned_to_firmware();
    emit(
        json!({
            "schema_version": 1,
            "command": "boot-firmware",
            "status": if completed { "completed" } else { "error" },
            "exit": second.report["exit"],
            "nvram_snapshot_sha256": snapshot_sha256,
            "boots": [first_report, second.report],
        }),
        if completed { 0 } else { second.code.max(5) },
    )
}

/// The pace of the virtual clock while every vCPU sleeps in `HLT`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum IdlePacing {
    /// The clock jumps to the next deadline at once: deterministic runs (the default).
    #[default]
    Instant,
    /// The clock goes no faster than the real one, and the sleep ends at once for host input: for
    /// a machine a person uses (a key held for 100 ms must not look like seconds to the guest).
    Realtime,
}

/// Puts `pacing` into effect on the board (before the run; both Windows loops read it from the
/// board). In `realtime` the loop calls the host hook (the quantum hook of the interleaved loop, the
/// frame observer of the parallel one) at least once per poll interval while the guest idles, so
/// the SIGTERM flag and the input channel are looked at in time; the run does not end because every
/// vCPU is idle, only by a host stop or a guest shutdown.
fn apply_idle_pacing(board: &mut LoadedFirmwareBoard, pacing: IdlePacing) {
    if pacing == IdlePacing::Realtime {
        board.set_idle_pacing(od_machine::IdlePacing::Realtime);
    }
}

/// The NVRAM and the TPM state at a clean boundary (a reset, or the end of the run), NVRAM first.
fn publish_reset_boundary(
    options: &Options,
    nvram: Option<&[u8]>,
    tpm: Option<&[u8]>,
) -> Result<(), (&'static str, io::Error)> {
    publish_state_pair(
        options.nvram_out.as_deref(),
        options.tpm_state_out.as_deref(),
        nvram,
        tpm,
    )
}

/// Whether an output state path is also its input (bundle mode, `state_files`): the run updates
/// the files it started from, so the pair must stay whole.
fn bundle_state(options: &Options) -> bool {
    let same = |input: &Option<String>, output: &Option<String>| match (input, output) {
        (Some(input), Some(output)) => {
            match (
                RebootPath::resolve(Path::new(input)),
                RebootPath::resolve(Path::new(output)),
            ) {
                (Ok(input), Ok(output)) => input.aliases(&output),
                _ => input == output,
            }
        }
        _ => false,
    };
    same(&options.nvram_in, &options.nvram_out)
        || same(&options.tpm_state_in, &options.tpm_state_out)
}

/// In bundle mode neither state file is touched unless the run ended at a clean boundary; says
/// so in the report (`state_publication`). Outside bundle mode the old rules apply (NVRAM after any
/// stop, TPM after `Shutdown`) and the report is unchanged.
fn bundle_publication_blocked(options: &Options, report: &mut Value) -> bool {
    if !bundle_state(options) {
        return false;
    }
    let clean = is_clean_boundary(
        report["exit"].as_str().unwrap_or(""),
        report["stop_reason"].as_str(),
    );
    if clean {
        report["state_publication"] = json!({"published": true});
    } else {
        report["state_publication"] = json!({
            "published": false,
            "reason": "stop_not_clean_boundary",
            "exit": report["exit"].clone(),
            "stop_reason": report["stop_reason"].clone(),
            "detail": "the NVRAM and TPM files keep the last whole pair",
        });
    }
    !clean
}

/// The outputs a single boot writes after it ran (`--acpi-out`, `--framebuffer-out`,
/// `--nvram-out`), through the one exit of every failure after the boot (S7-32): the failure
/// report keeps the diagnostic mark and the log of a `--device-errors log` run (nothing for
/// `stop`). `Err` is the report and the exit code of the first output that failed.
fn write_boot_outputs(options: &Options, first: &mut BootRun) -> Result<(), (Value, u8)> {
    boot_outputs(options, first).map_err(|(mut value, code)| {
        mark_device_error_diagnostic(
            &mut value,
            &first.board,
            options.device_error_limit,
            options.tpm_log,
        );
        (value, code)
    })
}

/// Check the bounded sidecar name families without expanding an arbitrary u32
/// restart count. Existing entries are refused before any disk lease is taken.
fn validate_reset_artifact_families(options: &Options, limit: u32) -> Result<(), String> {
    let fixed: Vec<&str> = [
        Some(options.image.as_str()),
        Some(options.com1_out.as_str()),
        options.nvme_path(),
        options.nvram_in.as_deref(),
        options.nvram_out.as_deref(),
        options.tpm_state_in.as_deref(),
        options.tpm_state_out.as_deref(),
        options.phase_log.as_deref(),
        options.stop_snapshot.as_deref(),
        options.acpi_out.as_deref(),
        options.framebuffer_out.as_deref(),
    ]
    .into_iter()
    .flatten()
    .chain(options.extra_disks.iter().map(|(path, _)| path.as_str()))
    .collect();
    let fixed = fixed
        .into_iter()
        .map(|path| {
            RebootPath::resolve(Path::new(path))
                .map(|r| r.absolute)
                .map_err(|e| e.to_string())
        })
        .collect::<Result<Vec<_>, _>>()?;
    for base in [
        Some(options.com1_out.as_str()),
        options.stop_snapshot.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        let path = Path::new(base);
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("invalid sidecar base name")?;
        let raw_parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let parent = RebootPath::resolve(raw_parent)
            .map_err(|e| e.to_string())?
            .absolute;
        let prefix = format!("{name}.boot.");
        let matches_family = |name: &std::ffi::OsStr| {
            name.to_str()
                .and_then(|name| name.strip_prefix(&prefix))
                .and_then(|suffix| {
                    suffix
                        .parse::<u32>()
                        .ok()
                        .filter(|index| index.to_string() == suffix)
                })
                .is_some_and(|index| index <= limit)
        };
        if fixed.iter().any(|path| {
            path.parent() == Some(parent.as_path()) && path.file_name().is_some_and(matches_family)
        }) {
            return Err("a run input or output aliases a planned per-boot artifact".to_owned());
        }
        if let Some(frames) = &options.framebuffer {
            let dir = RebootPath::resolve_creatable_dir(Path::new(&frames.dir))
                .map_err(|e| e.to_string())?;
            if parent.starts_with(&dir.absolute)
                || dir
                    .absolute
                    .strip_prefix(&parent)
                    .ok()
                    .and_then(|relative| relative.components().next())
                    .is_some_and(|component| matches_family(component.as_os_str()))
            {
                return Err("per-boot artifacts overlap framebuffer directory".to_owned());
            }
        }
        for entry in fs::read_dir(&parent).map_err(|e| format!("{}: {e}", parent.display()))? {
            let entry = entry.map_err(|e| e.to_string())?;
            if matches_family(&entry.file_name()) {
                return Err("a planned per-boot artifact already exists".to_owned());
            }
        }
    }
    Ok(())
}

fn validate_reset_artifact(options: &Options, path: &str) -> Result<(), String> {
    let artifact = RebootPath::resolve(Path::new(path)).map_err(|e| e.to_string())?;
    for other in [
        Some(options.image.as_str()),
        Some(options.com1_out.as_str()),
        options.nvme_path(),
        options.nvram_in.as_deref(),
        options.nvram_out.as_deref(),
        options.tpm_state_in.as_deref(),
        options.tpm_state_out.as_deref(),
        options.phase_log.as_deref(),
        options.stop_snapshot.as_deref(),
        options.acpi_out.as_deref(),
        options.framebuffer_out.as_deref(),
    ]
    .into_iter()
    .flatten()
    .chain(options.extra_disks.iter().map(|(path, _)| path.as_str()))
    {
        let other = RebootPath::resolve(Path::new(other)).map_err(|e| e.to_string())?;
        if artifact.aliases(&other) {
            return Err("per-boot artifact aliases a run input or output".into());
        }
    }
    if let Some(frames) = &options.framebuffer {
        let dir =
            RebootPath::resolve_creatable_dir(Path::new(&frames.dir)).map_err(|e| e.to_string())?;
        if artifact.absolute.starts_with(&dir.absolute) {
            return Err("per-boot artifact is inside the framebuffer directory".into());
        }
    }
    Ok(())
}

/// S8-23 continuity: each true Reset starts a fresh board. The exact backend
/// and its lock move between boards; no guest or host worker remains running.
fn run_reset_restarts(
    options: &Options,
    image: &[u8],
    mut config: FirmwareBoardConfig,
    mut diagnostics: Diagnostics,
    limit: u32,
) -> ExitCode {
    let mut boots = Vec::new();
    let mut com1 = Vec::new();
    for index in 0..=limit {
        diagnostics.restart = index;
        let path = format!("{}.boot.{index}", options.com1_out);
        if let Err(error) = validate_reset_artifact(options, &path) {
            let mut value = failure("invalid_input", "com1_out", error);
            value["boots"] = json!(boots);
            return emit(value, 3);
        }
        if let Err(error) = OpenOptions::new().write(true).create_new(true).open(&path) {
            let mut value = failure("invalid_input", "com1_out", error.to_string());
            value["boots"] = json!(boots);
            return emit(value, 3);
        }
        let snapshot = options
            .stop_snapshot
            .as_ref()
            .map(|base| format!("{base}.boot.{index}"));
        if let Some(path) = &snapshot {
            if let Err(error) = validate_reset_artifact(options, path).and_then(|()| {
                OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(path)
                    .map(|_| ())
                    .map_err(|error| error.to_string())
            }) {
                let mut value = failure("invalid_input", "stop_snapshot", error);
                value["boots"] = json!(boots);
                return emit(value, 3);
            }
        }
        diagnostics.stop_snapshot.clone_from(&snapshot);
        let outcome = boot(
            image,
            &config,
            options.budget,
            &path,
            options.nvme_source(),
            &[],
            &mut diagnostics,
            Some(options.guest),
            None,
            &[],
            None,
            &[],
        );
        let mut run = match outcome {
            Ok(run) => run,
            Err((mut value, code)) => {
                let offset = com1.len();
                if let Ok(bytes) = fs::read(&path) {
                    com1.extend_from_slice(&bytes);
                }
                if let Err(error) = fs::write(&options.com1_out, &com1) {
                    value["com1_out_error"] = json!(error.to_string());
                }
                if let (Some(source), Some(target)) = (&snapshot, &options.stop_snapshot) {
                    if value["stop_snapshot"]["written"] == true {
                        match fs::copy(source, target) {
                            Ok(_) => value["stop_snapshot"]["path"] = json!(target),
                            Err(error) => {
                                value["stop_snapshot"] = json!({"path": target, "written": false, "error": error.to_string(), "per_boot_path": source})
                            }
                        }
                    } else {
                        let _ = fs::remove_file(source);
                    }
                }
                value["restart"] = json!(index);
                value["com1_offset"] = json!(offset);
                value["com1_out"] = json!(options.com1_out);
                value["total_com1_bytes"] = json!(com1.len());
                value["total_retired"] = Value::Null;
                value["total_quanta"] = Value::Null;
                value["reset_restarts"] = json!(index);
                value["reset_limit"] = json!(limit);
                value["previous_boots"] = json!(boots);
                return emit(value, code);
            }
        };
        let offset = com1.len();
        com1.extend_from_slice(run.board.com1_transcript());
        run.report["com1_offset"] = json!(offset);
        run.report["restart"] = json!(index);
        if let Err(error) = fs::write(&options.com1_out, &com1) {
            let mut value = failure("invalid_input", "com1_out", error.to_string());
            value["boots"] = json!(boots);
            return emit(value, 3);
        }
        let reset = run.report["exit"] == "stopped"
            && run.report["stop_reason"] == "Reset"
            && run.code == 0;
        if !reset || index == limit {
            if let (Some(source), Some(target)) = (&snapshot, &options.stop_snapshot) {
                if run.report["stop_snapshot"]["written"] == true {
                    if let Err(error) = fs::copy(source, target) {
                        let mut value = failure("run_error", "stop_snapshot", error.to_string());
                        value["terminal_boot"] = run.report;
                        value["previous_boots"] = json!(boots);
                        return emit(value, 5);
                    }
                    run.report["stop_snapshot"]["path"] = json!(target);
                } else {
                    let _ = fs::remove_file(source);
                }
            }
            let terminal_boot = run.report.clone();
            if let Err((mut value, code)) = write_boot_outputs(options, &mut run) {
                value["terminal_boot"] = terminal_boot;
                value["previous_boots"] = json!(boots);
                value["com1_out"] = json!(options.com1_out);
                value["total_com1_bytes"] = json!(com1.len());
                return emit(value, code);
            }
            if let Err(error) = publish_tpm_state(options, &mut run) {
                run.report["status"] = json!("error");
                run.report["error"] = json!({"kind": "tpm_state_out", "detail": format!("publication failed: {:?}", error.kind())});
                run.report["previous_boots"] = json!(boots);
                return emit(run.report, 5);
            }
            let mut result = run.report;
            let mut code = run.code;
            if reset {
                result["status"] = json!("reset_limit_exhausted");
                code = 5;
            }
            let total_retired = boots
                .iter()
                .filter_map(|boot: &Value| boot["retired"].as_u64())
                .fold(0u64, u64::saturating_add)
                .saturating_add(result["retired"].as_u64().unwrap_or(0));
            let total_quanta = boots
                .iter()
                .filter_map(|boot: &Value| boot["quanta"].as_u64())
                .fold(0u64, u64::saturating_add)
                .saturating_add(result["quanta"].as_u64().unwrap_or(0));
            result["total_retired"] = json!(total_retired);
            result["total_quanta"] = json!(total_quanta);
            result["total_com1_bytes"] = json!(com1.len());
            result["reset_restarts"] = json!(index);
            result["reset_limit"] = json!(limit);
            result["com1_out"] = json!(options.com1_out);
            result["previous_boots"] = json!(boots);
            return emit(result, code);
        }
        let nvram = run.board.nvram_snapshot();
        let tpm = run.board.tpm_state_snapshot();
        // The reset boundary is a point a host stop or a crash can follow: the outputs hold the
        // state of the boot that just ended (atomic replace; the same path as the input is fine).
        if let Err((kind, error)) =
            publish_reset_boundary(options, nvram.as_deref(), tpm.as_deref())
        {
            let mut value = failure(
                "run_error",
                kind,
                format!("reset boundary publication failed: {:?}", error.kind()),
            );
            boots.push(run.report);
            value["boots"] = json!(boots);
            return emit(value, 5);
        }
        boots.push(run.report);
        #[cfg(not(feature = "s8-20-nvme-fixture"))]
        let backend = match run.board.into_reset_nvme_backend() {
            Ok(backend) => backend,
            Err(_) => {
                let mut value = failure(
                    "run_error",
                    "reset",
                    "board did not retain the Reset stop".into(),
                );
                value["boots"] = json!(boots);
                return emit(value, 5);
            }
        };
        #[cfg(not(feature = "s8-20-nvme-fixture"))]
        {
            diagnostics.retained_backends = backend.into_iter().collect();
        }
        #[cfg(feature = "s8-20-nvme-fixture")]
        {
            diagnostics.retained_backends = match run.board.into_reset_nvme_backends() {
                Ok(backends) => backends,
                Err(_) => {
                    let mut value = failure(
                        "run_error",
                        "reset",
                        "board or NVMe topology not transferable".into(),
                    );
                    value["boots"] = json!(boots);
                    return emit(value, 5);
                }
            };
        }
        config.nvram = nvram.map(NvramConfig::Snapshot);
        config.tpm = match tpm.map(|snapshot| tpm_config(Some(snapshot))).transpose() {
            Ok(tpm) => tpm,
            Err(error) => {
                let mut value = failure("run_error", "tpm_entropy", error.to_string());
                value["boots"] = json!(boots);
                return emit(value, 5);
            }
        };
    }
    unreachable!("the reset bound always terminates the loop")
}

/// The body of [`write_boot_outputs`], without the diagnostic mark.
fn boot_outputs(options: &Options, first: &mut BootRun) -> Result<(), (Value, u8)> {
    if let Some(path) = &options.acpi_out {
        if options.fv_app == Some(FirmwareFvApp::Acpi)
            && !first.finished_app(b"OD-FW image acpi: EFI_SUCCESS\r\n")
        {
            first.report["status"] = json!("error");
            first.report["error"] = json!({
                "kind": "acpi_out",
                "detail": "firmware did not complete the acpi application",
            });
            return Err((
                std::mem::take(&mut first.report),
                error_exit_code(first.code),
            ));
        }
        let write = validate_output_paths(&options.image, &options.com1_out, path)
            .and_then(|()| {
                first
                    .board
                    .read_acpi_reservations()
                    .map_err(|error| format!("{error:?}"))
            })
            .and_then(|bytes| fs::write(path, bytes).map_err(|error| error.to_string()));
        if let Err(error) = write {
            return Err((failure("run_error", "acpi_out", error), 5));
        }
    }
    if let Some(path) = &options.framebuffer_out {
        // The unified loop has no FV application: the frame is whatever the guest left (S7-31p).
        if !options.unified && !first.finished_app(b"OD-FW image gop: EFI_SUCCESS\r\n") {
            first.report["status"] = json!("error");
            first.report["error"] = json!({
                "kind": "framebuffer_out",
                "detail": "firmware did not complete the gop application",
            });
            return Err((
                std::mem::take(&mut first.report),
                error_exit_code(first.code),
            ));
        }
        if let Err(error) = validate_framebuffer_paths(&options.image, &options.com1_out, path) {
            return Err((failure("invalid_input", "paths", error), 3));
        }
        let display = first.board.display();
        let mode = display.current_mode();
        let mut pixels = vec![0; mode.frame_bytes() as usize];
        match display.read_frame_into(first.board.bus_mut(), &mut pixels) {
            Ok(frame) => {
                if let Err(error) = fs::write(path, &pixels) {
                    return Err((
                        failure("run_error", "framebuffer_out", error.to_string()),
                        5,
                    ));
                }
                first.report["framebuffer"] = json!({
                    "width": frame.mode.width, "height": frame.mode.height, "stride": frame.mode.stride,
                    "format": frame.mode.format, "generation": frame.generation,
                    "mode_change_count": frame.mode_change_count, "sha256": sha256_hex(&pixels),
                });
            }
            // A host stop in the first moments of the boot: the guest has not drawn anything yet.
            // That is no failure of the run (the frame file is simply not written), and the
            // NVRAM and TPM state below must still be published.
            Err(
                od_machine::DisplayReadError::NoActiveMode | od_machine::DisplayReadError::NoFrame,
            ) if first.report["host_stop"] == true => {
                first.report["framebuffer"] = Value::Null;
            }
            Err(error) => {
                return Err((
                    failure("run_error", "framebuffer_out", format!("{error:?}")),
                    5,
                ));
            }
        }
    }
    if let Some(path) = options
        .nvram_out
        .as_ref()
        .filter(|_| !bundle_publication_blocked(options, &mut first.report))
    {
        if let Err(error) = validate_nvram_paths(options) {
            return Err((failure("invalid_input", "paths", error), 3));
        }
        let Some(snapshot) = first.board.nvram_snapshot() else {
            return Err((
                failure("run_error", "nvram_out", "NVRAM was not bound".to_owned()),
                5,
            ));
        };
        if let Err(error) = replace_private_file(path, &snapshot) {
            return Err((failure("run_error", "nvram_out", error.to_string()), 5));
        }
        first.report["nvram_snapshot_sha256"] = json!(sha256_hex(&snapshot));
        // The new snapshot path now has an inode. A previously absent reboot
        // output can resolve to it on a case-insensitive filesystem.
        if options.nvram_reboot_out.is_some()
            && let Err(error) = validate_nvram_paths(&options)
        {
            return Err((failure("invalid_input", "paths", error), 3));
        }
    }
    Ok(())
}

/// The exit code of a report whose status the runner turned into `error` after the boot: at
/// least 5, as always; the 7 of a `--device-errors log` run that completed with absorbed
/// refusals becomes the 5 of `error`.
fn error_exit_code(code: u8) -> u8 {
    if code == EXIT_COMPLETED_WITH_ABSORBED_DEVICE_ERRORS {
        5
    } else {
        code.max(5)
    }
}

/// Builds a cold-start Secure Boot store through the machine's provisioning API.
pub fn prepare_secure_boot_nvram(args: &[String]) -> ExitCode {
    let (mut report, code) = match prepare_nvram(args) {
        Ok(bytes) => (
            json!({"schema_version": 1, "status": "prepared", "snapshot_sha256": sha256_hex(&bytes)}),
            0,
        ),
        Err(error) => (failure("invalid_input", "secure_boot_nvram", error), 3),
    };
    report["command"] = json!("prepare-secure-boot-nvram");
    emit(report, code)
}

fn prepare_nvram(args: &[String]) -> Result<Vec<u8>, String> {
    let mut out = None;
    let mut input = None;
    let usage = || format!("usage: {PREPARE_NVRAM_USAGE}");
    let (mode, options) = args.split_first().ok_or_else(usage)?;
    let mut pairs = options.chunks_exact(2);
    if !pairs.remainder().is_empty() {
        return Err(usage());
    }
    for pair in &mut pairs {
        match pair[0].as_str() {
            "--out" if out.is_none() => out = Some(Path::new(&pair[1])),
            "--nvram-in" if input.is_none() => input = Some(&pair[1]),
            _ => return Err(usage()),
        }
    }
    let out = out.ok_or_else(usage)?;
    let prior = input
        .map(|path| read_nvram_snapshot(path).map_err(|error| format!("{path}: {error}")))
        .transpose()?;
    let snapshot = match mode.as_str() {
        "setup" => secure_boot_snapshot(prior.as_deref(), None)?,
        "defaults" => {
            secure_boot_snapshot(prior.as_deref(), Some(generate_platform_certificate()?))?
        }
        _ => return Err(usage()),
    };
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(out)
        .map_err(|error| format!("{}: {error}", out.display()))?;
    if let Err(error) = file.write_all(&snapshot) {
        drop(file);
        let _ = fs::remove_file(out);
        return Err(format!("{}: {error}", out.display()));
    }
    Ok(snapshot)
}

fn read_nvram_snapshot(path: &str) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(NVRAM_SNAPSHOT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() != NVRAM_SNAPSHOT_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "NVRAM snapshot has an invalid size",
        ));
    }
    Ok(bytes)
}

struct RebootPath {
    absolute: PathBuf,
    metadata: Option<Metadata>,
}

impl RebootPath {
    /// Like `resolve`, for a directory the run may still create (`create_dir_all`): the part
    /// that does not exist yet is appended to the resolved nearest existing ancestor, so a dump
    /// directory under missing parents is judged the same with and without `--phase-log`.
    fn resolve_creatable_dir(path: &Path) -> io::Result<Self> {
        let mut existing = path;
        let mut missing = Vec::new();
        loop {
            match fs::symlink_metadata(existing) {
                Ok(_) => break,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    let Some(name) = existing.file_name() else {
                        return Err(error);
                    };
                    missing.push(name);
                    existing = existing
                        .parent()
                        .filter(|parent| !parent.as_os_str().is_empty())
                        .unwrap_or(Path::new("."));
                }
                Err(error) => return Err(error),
            }
        }
        let mut resolved = Self::resolve(existing)?;
        if !missing.is_empty() {
            for name in missing.into_iter().rev() {
                resolved.absolute.push(name);
            }
            resolved.metadata = None;
        }
        Ok(resolved)
    }

    fn resolve(path: &Path) -> io::Result<Self> {
        let mut path = path.to_path_buf();
        for _ in 0..40 {
            match fs::canonicalize(&path) {
                Ok(absolute) => {
                    let metadata = fs::metadata(&absolute)?;
                    return Ok(Self {
                        absolute,
                        metadata: Some(metadata),
                    });
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
            let parent = path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            match fs::symlink_metadata(&path) {
                Ok(metadata) if metadata.is_symlink() => {
                    path = parent.join(fs::read_link(&path)?);
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    let name = path.file_name().ok_or(error)?;
                    return Ok(Self {
                        absolute: fs::canonicalize(parent)?.join(name),
                        metadata: None,
                    });
                }
                Err(error) => return Err(error),
                Ok(_) => return Err(io::Error::other("path changed during validation")),
            }
        }
        Err(io::Error::other("too many symbolic links"))
    }

    fn aliases(&self, other: &Self) -> bool {
        if self.absolute == other.absolute {
            return true;
        }
        #[cfg(unix)]
        if let (Some(left), Some(right)) = (&self.metadata, &other.metadata) {
            use std::os::unix::fs::MetadataExt;
            return left.dev() == right.dev() && left.ino() == right.ino();
        }
        false
    }
}

fn validate_reboot_paths(image: &str, first: &str, second: &str) -> Result<(), String> {
    validate_distinct_paths(
        image,
        first,
        second,
        "the image and both COM1 output paths must be distinct",
    )
}

fn validate_output_paths(image: &str, com1: &str, acpi: &str) -> Result<(), String> {
    validate_distinct_paths(
        image,
        com1,
        acpi,
        "the image, COM1 and ACPI output paths must be distinct",
    )
}

fn validate_framebuffer_paths(image: &str, com1: &str, framebuffer: &str) -> Result<(), String> {
    validate_distinct_paths(
        image,
        com1,
        framebuffer,
        "the image, COM1 and framebuffer output paths must be distinct",
    )
}

/// Validate all disk identities and their aliases before opening any backend.
fn validate_all_disk_paths(options: &Options) -> Result<(), String> {
    let disks: Vec<&str> = options
        .disk
        .as_deref()
        .into_iter()
        .chain(options.extra_disks.iter().map(|(path, _)| path.as_str()))
        .collect();
    let resolved = disks
        .iter()
        .map(|path| {
            RebootPath::resolve(Path::new(path)).map_err(|error| format!("{path}: {error}"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    for (index, disk) in resolved.iter().enumerate() {
        if resolved[..index].iter().any(|other| disk.aliases(other)) {
            return Err("disk paths must refer to distinct files".to_owned());
        }
        for path in [
            Some(options.image.as_str()),
            Some(options.com1_out.as_str()),
            options.nvram_in.as_deref(),
            options.nvram_out.as_deref(),
            options.nvram_reboot_out.as_deref(),
            options.acpi_out.as_deref(),
            options.framebuffer_out.as_deref(),
            options.phase_log.as_deref(),
            options.stop_snapshot.as_deref(),
            options.op_histogram_out.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            let other =
                RebootPath::resolve(Path::new(path)).map_err(|error| format!("{path}: {error}"))?;
            if disk.aliases(&other) {
                return Err("all disks must be distinct from other inputs and outputs".to_owned());
            }
        }
        if let Some(frames) = &options.framebuffer {
            let dir = RebootPath::resolve_creatable_dir(Path::new(&frames.dir))
                .map_err(|error| error.to_string())?;
            if disk.absolute.starts_with(&dir.absolute) {
                return Err("disk must be outside framebuffer directory".to_owned());
            }
        }
    }
    Ok(())
}

fn validate_nvme_paths(image: &str, options: &Options) -> Result<(), String> {
    let input =
        RebootPath::resolve(Path::new(image)).map_err(|error| format!("{image}: {error}"))?;
    for output in [
        Some(options.com1_out.as_str()),
        options.nvram_reboot_out.as_deref(),
        options.acpi_out.as_deref(),
        options.framebuffer_out.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        let target =
            RebootPath::resolve(Path::new(output)).map_err(|error| format!("{output}: {error}"))?;
        if input.aliases(&target) {
            return Err("the NVMe input and all output paths must be distinct".to_owned());
        }
    }
    if options.disk.is_some() {
        // A disk can be written by the guest (and a read-only one is not a
        // reason to share a file with the ROM or NVRAM), so it must not be any
        // other file the runner reads or writes (the in-memory `--nvme-image`
        // is only read).
        for other in [
            Some(options.image.as_str()),
            options.nvram_in.as_deref(),
            options.nvram_out.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            let target = RebootPath::resolve(Path::new(other))
                .map_err(|error| format!("{other}: {error}"))?;
            if input.aliases(&target) {
                return Err(
                    "the --disk file must be distinct from the firmware image and NVRAM files"
                        .to_owned(),
                );
            }
        }
    }
    Ok(())
}

fn validate_nvram_paths(options: &Options) -> Result<(), String> {
    let outputs = [
        Some(options.com1_out.as_str()),
        options.nvram_reboot_out.as_deref(),
        options.acpi_out.as_deref(),
        options.framebuffer_out.as_deref(),
    ];
    let resolve = |path: &str| {
        RebootPath::resolve(Path::new(path)).map_err(|error| format!("{path}: {error}"))
    };
    if let Some(input) = options.nvram_in.as_deref() {
        let input = resolve(input)?;
        // `--nvram-out` may name the input itself (bundle mode: the run updates the file it
        // started from, by atomic replacement); every other output must be distinct from it.
        for other in outputs.into_iter().flatten() {
            if input.aliases(&resolve(other)?) {
                return Err("the NVRAM input and all output paths must be distinct".to_owned());
            }
        }
    }
    if let Some(output) = options.nvram_out.as_deref() {
        let output = resolve(output)?;
        for other in outputs
            .into_iter()
            .chain([Some(options.image.as_str()), options.nvme_path()])
            .flatten()
        {
            if output.aliases(&resolve(other)?) {
                return Err("the NVRAM output and all other paths must be distinct".to_owned());
            }
        }
    }
    Ok(())
}

fn validate_tpm_paths(options: &Options) -> Result<(), String> {
    let paths = [
        options.tpm_state_in.as_deref(),
        options.tpm_state_out.as_deref(),
    ];
    if paths.iter().all(Option::is_none) {
        return Ok(());
    }
    let others = [
        Some(options.image.as_str()),
        Some(options.com1_out.as_str()),
        options.nvme_path(),
        options.nvram_in.as_deref(),
        options.nvram_out.as_deref(),
        options.nvram_reboot_out.as_deref(),
        options.phase_log.as_deref(),
        options.stop_snapshot.as_deref(),
        options.op_histogram_out.as_deref(),
        options.acpi_out.as_deref(),
        options.framebuffer_out.as_deref(),
    ]
    .into_iter()
    .flatten()
    .chain(options.extra_disks.iter().map(|(path, _)| path.as_str()))
    .map(|path| {
        RebootPath::resolve(Path::new(path)).map_err(|_| "cannot resolve run paths".to_owned())
    })
    .collect::<Result<Vec<_>, _>>()?;
    // `--tpm-state-out` may name `--tpm-state-in` (bundle mode: the run updates the state it
    // started from, by atomic replacement); the pair then counts as one path.
    let same_state = match (&options.tpm_state_in, &options.tpm_state_out) {
        (Some(input), Some(output)) => {
            let input = RebootPath::resolve(Path::new(input))
                .map_err(|_| "cannot resolve TPM state path".to_owned())?;
            let output = RebootPath::resolve(Path::new(output))
                .map_err(|_| "cannot resolve TPM state path".to_owned())?;
            input.aliases(&output)
        }
        _ => false,
    };
    let mut resolved = Vec::new();
    for path in paths
        .into_iter()
        .flatten()
        .take(if same_state { 1 } else { 2 })
    {
        let state = RebootPath::resolve(Path::new(path))
            .map_err(|_| "cannot resolve TPM state path".to_owned())?;
        if others.iter().any(|other| state.aliases(other))
            || resolved
                .iter()
                .any(|other: &RebootPath| state.aliases(other))
        {
            return Err("TPM state paths must be distinct from all other run paths".into());
        }
        if let Some(frames) = &options.framebuffer {
            let dir = RebootPath::resolve_creatable_dir(Path::new(&frames.dir))
                .map_err(|_| "cannot resolve framebuffer directory".to_owned())?;
            if state.absolute.starts_with(&dir.absolute)
                || dir.absolute.starts_with(&state.absolute)
            {
                return Err("TPM state path overlaps framebuffer directory".into());
            }
        }
        resolved.push(state);
    }
    if let Some(path) = &options.tpm_state_out {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let parent = Path::new(path)
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            let metadata = fs::metadata(parent)
                .map_err(|_| "cannot inspect TPM state directory".to_owned())?;
            if !metadata.is_dir() || metadata.mode() & 0o077 != 0 {
                return Err("TPM state directory must be private".into());
            }
        }
        #[cfg(not(unix))]
        return Err("private TPM state requires Unix file permissions".into());
        match fs::symlink_metadata(path) {
            Ok(_) if same_state => {}
            Ok(_) => return Err("TPM state output already exists".into()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return Err("cannot inspect TPM state output".into()),
        }
    }
    Ok(())
}

fn validate_distinct_paths(
    image: &str,
    first: &str,
    second: &str,
    alias_error: &str,
) -> Result<(), String> {
    let resolve = |path: &str| {
        RebootPath::resolve(Path::new(path)).map_err(|error| format!("{path}: {error}"))
    };
    let image = resolve(image)?;
    let first = resolve(first)?;
    let second = resolve(second)?;
    if image.aliases(&first) || image.aliases(&second) || first.aliases(&second) {
        return Err(alias_error.to_owned());
    }
    Ok(())
}

/// `--stop-snapshot` and `--phase-log` must not alias another file of the run, nor each other,
/// and must not lie inside (or be) the `--framebuffer-dir` directory of the screen dumps.
fn validate_diagnostic_paths(options: &Options) -> Result<(), String> {
    let new = [
        ("--stop-snapshot", options.stop_snapshot.as_deref()),
        ("--phase-log", options.phase_log.as_deref()),
        ("--op-histogram-out", options.op_histogram_out.as_deref()),
    ];
    if new.iter().all(|(_, path)| path.is_none()) {
        return Ok(());
    }
    let all = [
        ("--image", Some(options.image.as_str())),
        ("--com1-out", Some(options.com1_out.as_str())),
        ("the NVMe file", options.nvme_path()),
        ("--nvram-in", options.nvram_in.as_deref()),
        ("--nvram-out", options.nvram_out.as_deref()),
        ("--acpi-out", options.acpi_out.as_deref()),
        ("--framebuffer-out", options.framebuffer_out.as_deref()),
        new[0],
        new[1],
        new[2],
    ];
    let resolved = all
        .iter()
        .filter_map(|(name, path)| path.map(|path| (*name, path)))
        .map(|(name, path)| {
            RebootPath::resolve(Path::new(path))
                .map(|resolved| (name, resolved))
                .map_err(|error| format!("{path}: {error}"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    for (index, (name, path)) in resolved.iter().enumerate() {
        if !matches!(
            *name,
            "--stop-snapshot" | "--phase-log" | "--op-histogram-out"
        ) {
            continue;
        }
        if let Some((other, _)) = resolved
            .iter()
            .enumerate()
            .find(|(other_index, (_, other))| *other_index != index && path.aliases(other))
            .map(|(_, entry)| entry)
        {
            return Err(format!("{name} and {other} must be distinct files"));
        }
    }
    if let Some(dumps) = &options.framebuffer {
        let dir = RebootPath::resolve_creatable_dir(Path::new(&dumps.dir))
            .map_err(|error| format!("{}: {error}", dumps.dir))?;
        for (name, path) in &resolved {
            if matches!(
                *name,
                "--stop-snapshot" | "--phase-log" | "--op-histogram-out"
            ) && path.absolute.starts_with(&dir.absolute)
            {
                return Err(format!(
                    "{name} must not be the --framebuffer-dir directory or a file inside it"
                ));
            }
        }
    }
    Ok(())
}

/// The RIP-hit sidecar is never allowed to replace any file or directory used by this run.
/// The final writer also uses `create_new`, so this validation is backed by an atomic
/// no-overwrite open rather than a check-then-truncate sequence.
fn validate_guest_rip_hit_output_path(
    options: &Options,
    capture: &LoadedGuestRipHitSpec,
) -> Result<(), String> {
    let output = RebootPath::resolve(Path::new(&capture.output_path))
        .map_err(|error| format!("{}: {error}", capture.output_path))?;
    let mut paths = [
        Some(options.image.as_str()),
        Some(options.com1_out.as_str()),
        options.com1_live.as_deref(),
        options.nvram_reboot_out.as_deref(),
        options.nvram_in.as_deref(),
        options.nvram_out.as_deref(),
        options.tpm_state_in.as_deref(),
        options.tpm_state_out.as_deref(),
        options.acpi_out.as_deref(),
        options.framebuffer_out.as_deref(),
        options.nvme_image.as_deref(),
        options.disk.as_deref(),
        options.stop_snapshot.as_deref(),
        options.phase_log.as_deref(),
        options.op_histogram_out.as_deref(),
    ]
    .into_iter()
    .flatten()
    .map(str::to_owned)
    .collect::<Vec<_>>();
    paths.extend(options.extra_disks.iter().map(|(path, _)| path.clone()));
    paths.extend(options.data_disks.iter().cloned());
    paths.push(capture.spec_path.to_string_lossy().into_owned());
    paths.push(capture.elf_path.to_string_lossy().into_owned());
    for path in paths {
        let other =
            RebootPath::resolve(Path::new(&path)).map_err(|error| format!("{path}: {error}"))?;
        if output.aliases(&other) {
            return Err(format!(
                "RIP hit output must not alias any run input or output ({path})"
            ));
        }
    }
    for (label, path) in [(
        "--framebuffer-dir",
        options.framebuffer.as_ref().map(|d| d.dir.as_str()),
    )] {
        if let Some(path) = path {
            let directory = RebootPath::resolve_creatable_dir(Path::new(path))
                .map_err(|error| format!("{path}: {error}"))?;
            if output.absolute.starts_with(&directory.absolute) {
                return Err(format!("RIP hit output must be outside {label}"));
            }
        }
    }
    if let Some(limit) = options.reset_restarts {
        for base in [
            Some(options.com1_out.as_str()),
            options.stop_snapshot.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            let base = Path::new(base);
            let Some(name) = base.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let raw_parent = base
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            let parent = RebootPath::resolve(raw_parent).map_err(|error| error.to_string())?;
            let prefix = format!("{name}.boot.");
            let boot_index = output
                .absolute
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.strip_prefix(&prefix))
                .and_then(|suffix| {
                    suffix
                        .parse::<u32>()
                        .ok()
                        .filter(|index| index.to_string() == suffix)
                });
            if output.absolute.parent() == Some(parent.absolute.as_path())
                && boot_index.is_some_and(|index| index <= limit)
            {
                return Err("RIP hit output aliases a planned per-boot artifact".to_owned());
            }
        }
    }
    Ok(())
}

fn journal_config(options: &Options) -> Option<JournalConfig> {
    if options.phase_log.is_none() && options.framebuffer.is_none() {
        return None;
    }
    Some(JournalConfig {
        phase_log: options.phase_log.as_ref().map(PathBuf::from),
        frames: options.framebuffer.as_ref().map(|dumps| FrameDumpConfig {
            dir: PathBuf::from(&dumps.dir),
            every_ns: dumps.every_ns,
            max_files: dumps.max_files,
            max_bytes: dumps.max_bytes,
        }),
    })
}

/// The optional diagnostics of one boot (S8-10, S8-11). Both only read the machine.
#[derive(Default)]
struct Diagnostics {
    stop_snapshot: Option<String>,
    /// S7-32: the `--peek` reads of the stop snapshot.
    peeks: Vec<stop_snapshot::Peek>,
    /// PERF-20: where the unified loop writes the histogram of retired operations.
    op_histogram_out: Option<String>,
    rip_hit_spec: Option<od_machine::GuestRipHitSpec>,
    rip_hit_out: Option<String>,
    /// The unified loop runs the general interpreter step only (`--no-turbo`).
    no_turbo: bool,
    /// Selects the single- or dual-screen PCI candidate loader for this boot and its ACPI-reset successors.
    #[cfg(feature = "s8-20-nvme-fixture")]
    display_test_pci: bool,
    turbo_compat32: bool,
    parallel: bool,
    page_fault_signature: Option<Vec<u8>>,
    /// ISSUE-836: `--msr-unknown gp`: an MSR outside the Windows MSR file is the architectural
    /// `#GP(0)` instead of a stop. Applies only to the plain unified run (no hook or frame
    /// observer); `false` is the ADR-0013 default.
    msr_windows_unknown_gp: bool,
    /// `--lock-memory`: wire the board RAM into physical memory.
    lock_memory: bool,
    /// M1c-2 diagnostic: generated-code order, fixed when turbo engines are created.
    turbo_order: od_machine::MemoryOrder,
    /// The statistics of the turbo engine go to stderr after the unified run (`--turbo-stats`,
    /// also `--turbo-profile`).
    turbo_stats: bool,
    /// The engine profiles its slow exits (`--turbo-profile`).
    turbo_profile: bool,
    /// What `boot` builds the journal from; taken when the journal is created.
    journal_config: Option<JournalConfig>,
    journal: Option<RunJournal>,
    /// The limit of `--device-errors log` (`None`: stop).
    device_error_limit: Option<u64>,
    /// The limit of `--cr0-log` (`None`: no journal).
    cr0_log: Option<usize>,
    /// `--tpm-log`: the report carries the CRB command log.
    tpm_log: bool,
    reset_mode: bool,
    restart: u32,
    retained_backends: Vec<(Box<dyn od_machine::NvmeBackend + Send>, bool)>,
    display_test_snapshot: Option<Vec<u8>>,
    extra_disks: Vec<(String, bool)>,
    data_disks: Vec<String>,
    disk_write_cache: Vec<usize>,
    scheduled_xhci: Vec<(u64, u8, bool)>,
    /// `--stop-on-sigterm`: the unified loop ends with a guest-like shutdown after SIGTERM.
    stop_on_sigterm: bool,
    /// The live COM1 file of `--com1-live`: one for the whole run, observed on every board.
    com1_live: Option<crate::com1_live::Com1Live>,
    idle_pacing: IdlePacing,
    /// The input channel of `--input-fd`: one for the whole run, rebound to every new board.
    input: Option<std::sync::Arc<std::sync::Mutex<crate::input_channel::InputChannel>>>,
    /// The frame channel of `--frame-shm-fd`: one for the whole run.
    frame: Option<std::sync::Arc<std::sync::Mutex<crate::frame_channel::FrameChannel>>>,
    second_frame: Option<std::sync::Arc<std::sync::Mutex<crate::frame_channel::FrameChannel>>>,
    /// The published epoch shared by input and primary-frame channels; advanced by `boot`.
    epoch: Option<crate::published_epoch::SharedEpoch>,
    usb_storage_fd: Option<i32>,
}

/// Whether a launch is a candidate of the parallel multi-vCPU Windows loop with the install route's
/// disk sets (the medium, the target and the payload: up to two disks besides the first), which is
/// where the phase journal, `--reset-restarts` and the channels are supported. **One definition**
/// for the argument parser and for `boot`.
fn is_parallel_candidate(parallel: bool, vcpus: usize, extra_disks: usize) -> bool {
    cfg!(feature = "s8-20-nvme-fixture") && parallel && (2..=4).contains(&vcpus) && extra_disks <= 3
}

/// `--com1-live` is a file of its own: not the image and not `--com1-out`, by what the paths name
/// (`RebootPath::aliases`: a symbolic link or another spelling of the same file is the same file).
fn com1_live_distinct(live: &str, others: &[(&str, &str)]) -> Result<(), String> {
    let live = RebootPath::resolve(Path::new(live)).map_err(|error| format!("{live}: {error}"))?;
    for (what, other) in others {
        let other =
            RebootPath::resolve(Path::new(other)).map_err(|error| format!("{what}: {error}"))?;
        if live.aliases(&other) {
            return Err(format!("--com1-live must differ from {what}"));
        }
    }
    Ok(())
}

/// The ACPI S5 request (`SLP_TYP = S5` with `SLP_EN`) a SIGTERM turns into: the host writes the
/// same `PM1_CNT` register the guest would, so every loop ends with the machine stop it already
/// honours (`Shutdown`), the clock accounted and the devices serviced.
fn request_host_shutdown(bus: &od_machine::MachineBus) -> bool {
    let value = od_machine::ACPI_PM1_CNT_SLP_EN
        | (u16::from(od_machine::ACPI_SLP_TYP_S5) << od_machine::ACPI_PM1_CNT_SLP_TYP_SHIFT);
    bus.write_port_shared(
        od_machine::PortAddress::new(od_machine::ACPI_PM1A_CNT_BLK),
        od_machine::AccessWidth::Word,
        u32::from(value),
    )
    .is_ok()
}

/// The virtual-time period of the observer of a parallel run that has no frame dumps (the SIGTERM
/// flag, the input pipe, the frame channel). Every period is a quantum boundary of the parallel
/// loop, and a boundary costs: measured with 1 ms the parallel installation of the fixture ran
/// 9 % slower than without an observer, with 4 ms still 3.5 % (minimum of 8 alternating runs), so
/// the release build polls every 16 ms of virtual time (a few tens of milliseconds of real time;
/// the pipe is read every 10 ms and a frame is looked at every 33 ms anyway). A slow
/// (interpreter-only, debug) build keeps 1 ms: a longer period would be seconds of host time.
const HOST_STOP_POLL_NS: u64 = if cfg!(debug_assertions) {
    1_000_000
} else {
    16_000_000
};

/// While nothing is queued the interleaved loop's calls to a channel return at once except every
/// this many quanta.
const QUANTUM_SKIP: u32 = 15;

/// The vCPU the single-processor firmware boot runs on.
const BOOT_VCPU: usize = 0;

/// Writes the snapshot of the stopped machine and says what happened. Never changes the machine:
/// it reads the vCPU registers and guest-virtual memory through the board's diagnostic API.
fn write_stop_snapshot(
    path: &str,
    board: &LoadedFirmwareBoard,
    reason: Value,
    counters: Value,
    inputs: Value,
    peeks: &[stop_snapshot::Peek],
    failure: Option<&od_machine::FirmwareBoardError>,
) -> Value {
    let Some(state) = board.diagnostic_vcpu_state(BOOT_VCPU) else {
        return json!({"path": path, "written": false, "error": "the board has no boot vCPU"});
    };
    let memory = BoardMemory {
        board,
        vcpu: BOOT_VCPU,
    };
    let mut snapshot = stop_snapshot::snapshot(
        &state,
        &memory,
        reason.clone(),
        counters.clone(),
        inputs.clone(),
        peeks,
    );
    attach_lapic_timer(&mut snapshot, board, BOOT_VCPU);
    if board.vcpu_count() > 1 {
        snapshot["vcpus"] = json!(
            (0..board.vcpu_count())
                .map(|vcpu| {
                    let state = board
                        .diagnostic_vcpu_state(vcpu)
                        .expect("board vCPU exists");
                    let memory = BoardMemory { board, vcpu };
                    let mut snapshot = stop_snapshot::snapshot(
                        &state,
                        &memory,
                        reason.clone(),
                        counters.clone(),
                        inputs.clone(),
                        peeks,
                    );
                    attach_lapic_timer(&mut snapshot, board, vcpu);
                    snapshot
                })
                .collect::<Vec<_>>()
        );
    }
    if let Some(trace) = failure.and_then(|error| board.diagnostic_ap_page_fault_walk(error)) {
        snapshot["vcpus"][trace.vcpu]["ap_page_walk"] = stop_snapshot::ap_page_walk_json(&trace);
    }
    let mut text = serde_json::to_string_pretty(&snapshot).expect("a JSON value serializes");
    text.push('\n');
    match fs::write(path, text) {
        Ok(()) => json!({"path": path, "written": true}),
        Err(error) => json!({"path": path, "written": false, "error": error.to_string()}),
    }
}

/// The pair lock makes the LAPIC enable and timer fields one observation.
fn attach_lapic_timer(snapshot: &mut Value, board: &LoadedFirmwareBoard, vcpu: usize) {
    if let Some(lapic) = board.local_apic_of(vcpu) {
        let state = lapic.diagnostic_timer_state();
        snapshot["lapic_timer"] = json!({
            "vcpu": vcpu,
            "global_enabled": state.global_enabled,
            "software_enabled": state.software_enabled,
            "lvt": state.lvt.map(|v| format!("0x{v:08x}")),
            "initial": state.initial,
            "divide": state.divide,
            "queued": state.queued,
            "next_deadline_ns": state.next_deadline_ns,
        });
    }
}

fn attach_display_test_backend(
    board: &LoadedFirmwareBoard,
    ordinal: usize,
    bytes: Vec<u8>,
) -> Result<(), (Value, u8)> {
    let backend = InMemoryBackend::from_bytes(bytes).map_err(|error| {
        (
            failure("invalid_input", "display_test_disk", format!("{error:?}")),
            3,
        )
    })?;
    board
        .nvme_at(ordinal)
        .ok_or_else(|| {
            (
                failure(
                    "loader_error",
                    "nvme_attach",
                    "display test NVMe controller is missing".to_owned(),
                ),
                4,
            )
        })?
        .attach_backend_read_only(Box::new(backend))
        .map_err(|error| {
            (
                failure("loader_error", "nvme_attach", format!("{error:?}")),
                4,
            )
        })
}

/// Read-only LAPIC timer state sampled while assembling the stopped run's vCPU report.
fn lapic_timer_diagnostic(lapic: &od_machine::LocalApicHandle) -> Value {
    let next_deadline_ns = lapic.next_timer_deadline();
    json!({
        "armed": next_deadline_ns.is_some(),
        "next_deadline_ns": next_deadline_ns,
        "vector": lapic.timer_vector(),
    })
}

struct BootRun {
    board: LoadedFirmwareBoard,
    report: Value,
    code: u8,
    fw_stop: Option<(u8, u64)>,
}

impl BootRun {
    fn returned_to_firmware(&self) -> bool {
        self.code == 6 && self.fw_stop == Some((0x21, 0))
    }

    fn finished_app(&self, success_line: &[u8]) -> bool {
        self.returned_to_firmware()
            && self
                .board
                .com1_transcript()
                .windows(success_line.len())
                .any(|line| line == success_line)
    }
}

fn publish_tpm_state(options: &Options, run: &mut BootRun) -> io::Result<()> {
    let Some(path) = &options.tpm_state_out else {
        return Ok(());
    };
    // Bundle mode: the TPM state is published with the NVRAM at the same clean boundaries
    // (`Shutdown` and `Reset`); otherwise it is the end of the guest's run only (`Shutdown`).
    let write = if bundle_state(options) {
        !bundle_publication_blocked(options, &mut run.report)
    } else {
        run.report["exit"] == "stopped" && run.report["stop_reason"] == "Shutdown"
    };
    if !write {
        run.report["tpm_state"] = json!({"written": false, "reason": "not_shutdown"});
        return Ok(());
    }
    let snapshot = run
        .board
        .tpm_state_snapshot()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "TPM was not bound"))?;
    replace_tpm_state(path, &snapshot)?;
    run.report["tpm_state"] = json!({"written": true});
    Ok(())
}

/// With `read_only` (`--disk <path>,ro`) the file is opened read-only under a
/// shared lock (`LOCK_SH`) and the namespace is write protected (NVME_DEVICE.md
/// 14.6): a writer is refused while it lives and the file is never modified.
///
/// Otherwise attaches an existing RAW file through the stage 5 persistent backend: the
/// writer lock (`LOCK_EX`) is held until the backend is dropped, so a second
/// runner (or a second boot in this process while the first board is alive)
/// cannot write the same image, and every guest write is flushed durably
/// before it completes. The file is neither created, resized nor copied into
/// memory.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn attach_disk(
    nvme: &od_machine::NvmeHandle,
    path: &str,
    read_only: bool,
    write_cache: bool,
) -> Result<(), (Value, u8)> {
    use od_host::persistent_nvme::{
        AttachPersistentNvmeError, PersistentNvmeOpenError, attach_persistent_nvme,
        attach_persistent_nvme_with_write_cache, attach_read_only_nvme,
    };
    use od_host::storage_io::{LeaseOpenError, WriterOpenError};
    let attached = if read_only {
        attach_read_only_nvme(nvme, Path::new(path))
    } else if write_cache {
        attach_persistent_nvme_with_write_cache(nvme, Path::new(path))
    } else {
        attach_persistent_nvme(nvme, Path::new(path))
    };
    attached.map_err(|error| match error {
        AttachPersistentNvmeError::Open(PersistentNvmeOpenError::WriterOpen(
            WriterOpenError::WriterBusy,
        )) => (
            failure(
                "invalid_input",
                "disk",
                format!("{path}: the disk image is locked by another writer or by a read-only run"),
            ),
            3,
        ),
        AttachPersistentNvmeError::Open(PersistentNvmeOpenError::ReadLease(
            LeaseOpenError::LeaseBusy,
        )) => (
            failure(
                "invalid_input",
                "disk",
                format!("{path}: the disk image is locked by a writer"),
            ),
            3,
        ),
        AttachPersistentNvmeError::Open(error) => (
            failure("invalid_input", "disk", format!("{path}: {error}")),
            3,
        ),
        AttachPersistentNvmeError::Attach(error) => (
            failure("loader_error", "nvme_attach", format!("{error:?}")),
            4,
        ),
    })
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn attach_data_disk(
    nvme: &od_machine::NvmeHandle,
    path: &str,
    write_cache: bool,
) -> Result<(), (Value, u8)> {
    let file = od_host::storage_io::HostFileStorage::open_bundle_data_disk(Path::new(path))
        .map_err(|e| {
            (
                failure("invalid_input", "data_disk", format!("{path}: {e}")),
                3,
            )
        })?;
    let result = if write_cache {
        od_host::persistent_nvme::attach_persistent_nvme_storage_with_write_cache(nvme, file)
    } else {
        od_host::persistent_nvme::attach_persistent_nvme_storage(nvme, file)
    };
    result.map_err(|e| {
        (
            failure("invalid_input", "data_disk", format!("{path}: {e:?}")),
            3,
        )
    })
}
#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
fn attach_data_disk(
    _nvme: &od_machine::NvmeHandle,
    _path: &str,
    _write_cache: bool,
) -> Result<(), (Value, u8)> {
    Err((
        failure(
            "invalid_input",
            "data_disk",
            "data disks need macOS arm64".to_owned(),
        ),
        3,
    ))
}

#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
fn attach_disk(
    _nvme: &od_machine::NvmeHandle,
    _path: &str,
    _read_only: bool,
    _write_cache: bool,
) -> Result<(), (Value, u8)> {
    Err((
        failure(
            "invalid_input",
            "disk",
            "--disk needs the macOS arm64 host backend (od-host)".to_owned(),
        ),
        3,
    ))
}

fn exit_label(exit: &PagedProbeExit) -> &'static str {
    match exit {
        PagedProbeExit::Halted => "halted",
        PagedProbeExit::Shutdown => "shutdown",
        PagedProbeExit::BudgetExhausted => "budget_exhausted",
        PagedProbeExit::Stopped => "stopped",
        PagedProbeExit::Rejected(_) => "rejected",
        PagedProbeExit::Unsupported { .. } => "unsupported",
        PagedProbeExit::Fault(_) => "fault",
        PagedProbeExit::Backend(_) => "backend_error",
        PagedProbeExit::PortIo(_) => "pio_error",
        PagedProbeExit::IntegrationError(_) => "integration_error",
    }
}

/// Resident set of this process in KiB, from `ps` (the same on macOS and Linux).
fn rss_kib() -> Option<u64> {
    let output = Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .ok()?;
    String::from_utf8_lossy(&output.stdout).trim().parse().ok()
}

/// Physical footprint of this process in KiB, from the macOS `footprint` tool: unlike RSS it
/// counts memory the compressor holds, so it does not shrink when idle pages are compressed.
/// `None` where the tool does not exist.
fn footprint_kib() -> Option<u64> {
    let output = Command::new("footprint")
        .args([
            "-p",
            &std::process::id().to_string(),
            "--format",
            "bytes",
            "--noCategories",
        ])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let rest = &text[text.find("Footprint: ")? + "Footprint: ".len()..];
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    Some(digits.parse::<u64>().ok()? / 1024)
}

/// S7-26: `cycles` boots of one board in one process. Every boot of `--fv-app reboot` ends
/// with `ResetSystem`, which the machine reports as a `Reset` stop; the board is then reset by
/// `LoadedFirmwareBoard::platform_reset` (RAM, CPU and devices; NVRAM and the persistent TPM state
/// stay) and runs again. Nothing is rebuilt, so the memory of this process must stay flat. COM1
/// of all cycles goes to `--com1-out` in order; `boots[i].com1_offset` says where cycle `i`
/// begins. `rss_kib_*` (from `ps`) and `footprint_kib_*` (macOS `footprint`, which also counts
/// compressed memory) are the memory of this process at the start, after each cycle and at the end.
fn run_reboot_cycles(
    options: &Options,
    image: &[u8],
    config: &FirmwareBoardConfig,
    cycles: u64,
) -> ExitCode {
    let mut board = match load_firmware_image(image, config) {
        Ok(board) => board,
        Err(error) => return emit(failure("loader_error", "loader", format!("{error:?}")), 4),
    };
    let rss_start = rss_kib();
    let footprint_start = footprint_kib();
    let started = Instant::now();
    let mut com1: Vec<u8> = Vec::new();
    let mut boots = Vec::new();
    let mut rss_samples = Vec::new();
    let mut footprint_samples = Vec::new();
    let mut failed: Option<(&str, String)> = None;
    for cycle in 1..=cycles {
        let run = match board.run_boot(options.budget) {
            Ok(run) => run,
            Err(error) => {
                failed = Some(("run", format!("cycle {cycle}: {error:?}")));
                break;
            }
        };
        let reset = run.exit == PagedProbeExit::Stopped
            && run.stop_reason == Some(MachineStopReason::Reset);
        boots.push(json!({
            "cycle": cycle,
            "exit": exit_label(&run.exit),
            "stop_reason": run.stop_reason.map(|reason| format!("{reason:?}")),
            "retired": run.retired,
            "quanta": run.quanta,
            "virtual_ns": run.virtual_ns,
            "com1_offset": com1.len(),
            "com1_bytes": run.com1.len(),
        }));
        com1.extend_from_slice(&run.com1);
        if !reset {
            failed = Some((
                "reboot",
                format!(
                    "cycle {cycle} did not end with a Reset stop: {:?}",
                    run.exit
                ),
            ));
            break;
        }
        if let Err(error) = board.platform_reset(options.reboot_kind) {
            failed = Some(("platform_reset", format!("cycle {cycle}: {error:?}")));
            break;
        }
        rss_samples.push(rss_kib());
        footprint_samples.push(footprint_kib());
        // Progress for a long run; the report on stdout is written once, at the end.
        eprintln!(
            "reboot cycle {cycle}/{cycles}: retired {} wall_ms {} rss_kib {:?} footprint_kib {:?}",
            run.retired,
            started.elapsed().as_millis(),
            rss_samples.last().copied().flatten(),
            footprint_samples.last().copied().flatten(),
        );
    }
    let rss_end = rss_kib();
    let footprint_end = footprint_kib();
    if let Err(error) = fs::write(&options.com1_out, &com1) {
        return emit(failure("invalid_input", "com1_out", error.to_string()), 3);
    }
    let mut report = json!({
        "schema_version": 1,
        "command": "boot-firmware",
        "status": if failed.is_none() { "completed" } else { "error" },
        "reboot_cycles": cycles,
        "reboot_kind": format!("{:?}", options.reboot_kind),
        "image_sha256": sha256_hex(image),
        "budget": budget_json(options.budget),
        "com1_bytes": com1.len(),
        "com1_out": options.com1_out,
        "rss_kib_start": rss_start,
        "rss_kib_end": rss_end,
        "rss_kib_after_cycle": rss_samples,
        "footprint_kib_start": footprint_start,
        "footprint_kib_end": footprint_end,
        "footprint_kib_after_cycle": footprint_samples,
        "wall_ms": started.elapsed().as_millis() as u64,
        "boots": boots,
    });
    let code = match failed {
        None => 0,
        Some((kind, detail)) => {
            report["error"] = json!({"kind": kind, "detail": detail});
            5
        }
    };
    emit(report, code)
}

/// First injected key event: after the keyboard is enumerated (the port reset alone takes 50 ms of
/// virtual time, 50e6 instructions) and well before an application waits for input.
const XHCI_KEYS_START: u64 = 60_000_000;
/// Virtual time between two injected events, in instructions (1 ns each): 2 ms.
const XHCI_KEYS_SPACING: u64 = 2_000_000;
/// Diagnostic Windows input: allow the guest time to poll each HID edge.
const XHCI_SCHEDULED_SPACING: u64 = 20_000_000;
const XHCI_DIAGNOSTIC_QUANTUM: u64 = 1_000_000;

/// `--xhci-keys`: comma-separated HID Usage IDs (hex, page 0x07, 0xE0..=0xE7 modifiers). `HH` is a
/// press followed by a release, `HH+` a press only, `HH-` a release only. Example: `e1+,04,e1-`
/// types a capital A with the left Shift key.
fn parse_xhci_keys(value: &str) -> Result<Vec<(u8, bool)>, String> {
    let mut keys = Vec::new();
    for item in value.split(',') {
        let (digits, action) = match item.as_bytes().last() {
            Some(b'+') => (&item[..item.len() - 1], Some(true)),
            Some(b'-') => (&item[..item.len() - 1], Some(false)),
            _ => (item, None),
        };
        let usage = u8::from_str_radix(digits, 16)
            .ok()
            .filter(|usage| matches!(usage, 0x04..=0xdd | 0xe0..=0xe7) && !digits.is_empty())
            .ok_or_else(|| {
                format!("invalid --xhci-keys item '{item}'; expected a hex Usage ID 04..DD or E0..E7 with optional + or -")
            })?;
        match action {
            Some(pressed) => keys.push((usage, pressed)),
            None => keys.extend([(usage, true), (usage, false)]),
        }
    }
    Ok(keys)
}

/// Feeds the `--xhci-keys` events and watches the controller while the run is observed: whether
/// it ran and, at the first quantum boundary after it stopped (the firmware stops it at
/// ExitBootServices, XHCI_DEVICE.md 12.3), how many guest RAM accesses it had made.
struct XhciWatch<'a> {
    keys: &'a [(u8, bool)],
    scheduled: &'a [(u64, u8, bool)],
    arrivals: Vec<(u64, u64, bool)>,
    injected: usize,
    refused: usize,
    last_quanta: u64,
    seen_running: bool,
    ram_accesses_at_stop: Option<u64>,
}

impl<'a> XhciWatch<'a> {
    fn new(keys: &'a [(u8, bool)]) -> Self {
        Self {
            keys,
            scheduled: &[],
            arrivals: Vec::new(),
            injected: 0,
            refused: 0,
            last_quanta: u64::MAX,
            seen_running: false,
            ram_accesses_at_stop: None,
        }
    }

    fn with_schedule(scheduled: &'a [(u64, u8, bool)]) -> Self {
        let mut watch = Self::new(&[]);
        watch.scheduled = scheduled;
        watch
    }

    fn step(&mut self, handle: &od_machine::XhciHandle, retired: u64, quanta: u64) {
        let event = if self.scheduled.is_empty() {
            self.keys.get(self.injected).map(|&(usage, pressed)| {
                (
                    XHCI_KEYS_START + self.injected as u64 * XHCI_KEYS_SPACING,
                    usage,
                    pressed,
                )
            })
        } else {
            self.scheduled.get(self.injected).copied()
        };
        let mut did_inject = false;
        if let Some((due, usage, pressed)) = event
            && retired >= due
        {
            did_inject = true;
            let accepted = handle
                .push_input(od_machine::InputEvent::Key { usage, pressed })
                .is_ok();
            if !accepted {
                self.refused += 1;
            }
            if !self.scheduled.is_empty() {
                self.arrivals.push((due, retired, accepted));
            }
            self.injected += 1;
        }
        if (!self.scheduled.is_empty() && !did_inject) || quanta == self.last_quanta {
            return;
        }
        self.last_quanta = quanta;
        let snapshot = handle.snapshot();
        if snapshot.usbcmd & 1 != 0 {
            self.seen_running = true;
        } else if self.seen_running && self.ram_accesses_at_stop.is_none() {
            self.ram_accesses_at_stop = Some(snapshot.ram_accesses);
        }
    }

    /// The report of the controller: its final registers, the diagnostic of the scheduled input, and
    /// the observed changes of the run ([`od_machine::XhciTraceEvent`]) — the command ring, the port
    /// resets, the controller resets and every transition of `hid_endpoints_configured`, which is what
    /// a run that drops every key press has to be explained from.
    fn report(
        &self,
        last: &od_machine::XhciSnapshot,
        trace: &[od_machine::XhciTraceEvent],
        trace_dropped: u64,
    ) -> Value {
        let mut report = json!({
            "keys_total": if self.scheduled.is_empty() { self.keys.len() } else { self.scheduled.len() },
            "keys_injected": self.injected,
            "keys_refused": self.refused,
            "ran": self.seen_running,
            "ram_accesses_at_stop": self.ram_accesses_at_stop,
            "final": {
                "usbcmd": format!("0x{:08x}", last.usbcmd),
                "usbsts": format!("0x{:08x}", last.usbsts),
                "crcr": format!("0x{:016x}", last.crcr),
                "dcbaap": format!("0x{:016x}", last.dcbaap),
                "iman": format!("0x{:08x}", last.iman),
                "erstba": format!("0x{:016x}", last.erstba),
                "pci_command": format!("0x{:04x}", last.pci_command),
                "bar0": format!("0x{:016x}", last.bar0),
                "ram_accesses": last.ram_accesses,
            },
            "events": trace.iter().map(|event| json!({
                "ns": event.ns,
                "what": event.what,
                "slot": event.slot,
                "port": event.port,
                "code": format!("0x{:08x}", event.code),
                "ready": event.ready,
                "at": format!("0x{:016x}", event.at),
                "words": event.words.map(|word| format!("0x{:08x}", word)),
            })).collect::<Vec<_>>(),
            "events_dropped": trace_dropped,
            "events_capacity": od_machine::TRACE_CAPACITY,
        });
        if !self.scheduled.is_empty() {
            // The diagnostic samples only at input edges, so it cannot establish
            // controller transitions or the first stop after ExitBootServices.
            report["ran"] = Value::Null;
            report["ram_accesses_at_stop"] = Value::Null;
            report["scheduled_input"] = json!({"events": self.arrivals.iter().map(|(due, actual, accepted)| json!({"due_retired": due, "enqueued_retired": actual, "accepted": accepted})).collect::<Vec<_>>(), "guest_delivery": "not_observed", "controller_sampling": "input_edges_only", "quantum_instructions": XHCI_DIAGNOSTIC_QUANTUM, "edge_spacing_instructions": XHCI_SCHEDULED_SPACING});
        }
        report
    }
}

/// Flush every selected controller, including after an earlier failure.
fn flush_cached_disks(
    indices: &[usize],
    mut flush: impl FnMut(usize) -> Result<(), String>,
) -> Vec<(usize, Option<String>)> {
    indices
        .iter()
        .map(|&index| (index, flush(index).err()))
        .collect()
}

fn mark_cache_flush(report: &mut Value, results: &[(usize, Option<String>)]) {
    let entry = |(ordinal, error): &(usize, Option<String>)| {
        let mut value = json!({"ordinal": ordinal, "terminal_flush": if error.is_some() { "error" } else { "ok" }});
        if let Some(error) = error {
            value["error"] = json!(error);
        }
        value
    };
    if let Some(first) = results.first() {
        report["nvme_write_cache"] = entry(first);
    }
    if results.len() > 1 {
        report["nvme_write_cache_extra"] =
            json!(results[1..].iter().map(entry).collect::<Vec<_>>());
    }
}

fn boot(
    image: &[u8],
    config: &FirmwareBoardConfig,
    budget: u64,
    com1_out: &str,
    nvme: Option<NvmeSource<'_>>,
    sample_rips: &[u64],
    diagnostics: &mut Diagnostics,
    unified: Option<od_machine::UnifiedGuest>,
    mark_rip: Option<u64>,
    trace_calls: &[od_machine::CallTraceTarget],
    trace_system_table: Option<u64>,
    xhci_keys: &[(u8, bool)],
) -> Result<BootRun, (Value, u8)> {
    #[cfg(feature = "s8-20-nvme-fixture")]
    let loaded = if diagnostics.display_test_pci {
        od_machine::load_firmware_image_display_pci_candidate(image, config)
    } else if config.nvme.len() <= 1 {
        load_firmware_image(image, config)
    } else {
        od_machine::load_firmware_image_multi_candidate(image, config)
    };
    #[cfg(not(feature = "s8-20-nvme-fixture"))]
    let loaded = load_firmware_image(image, config);
    let mut board =
        loaded.map_err(|error| (failure("loader_error", "loader", format!("{error:?}")), 4))?;
    let guest_cpuid_profile = guest_cpuid_profile(unified, board.cpuid_profile());
    // Install entropy only for a profile that already exposes RDRAND to the guest. The board
    // owns the callback, which keeps this host file alive across all of its vCPU quanta.
    if profile_advertises_rdrand(guest_cpuid_profile) {
        let file = File::open("/dev/urandom").map_err(|error| {
            (
                failure(
                    "loader_error",
                    "rdrand_source",
                    format!("failed to open /dev/urandom: {error}"),
                ),
                4,
            )
        })?;
        board.set_rdrand_source(Some(Box::new(move || {
            let mut reader = &file;
            let mut bytes = [0u8; 8];
            std::io::Read::read_exact(&mut reader, &mut bytes).ok()?;
            Some(u64::from_le_bytes(bytes))
        })));
    }
    // The LF trace is a host diagnostic for the single-vCPU interleaved unified path only.
    let com1_lf_trace_out = std::env::var_os("OD_COM1_LF_TRACE_OUT");
    if com1_lf_trace_out.is_some()
        && (unified.is_none() || diagnostics.parallel || !board.enable_com1_lf_trace())
    {
        return Err((
            failure(
                "invalid_input",
                "com1_lf_trace",
                "requires single-vCPU interleaved unified loop".to_owned(),
            ),
            3,
        ));
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    let mut nat_worker = if let Some(nic) = config.nic {
        let (endpoint, worker) =
            od_host::nat::worker::start(nic.mac, board.host_wake()).map_err(|error| {
                (
                    failure("loader_error", "nat_start", format!("{error:?}")),
                    4,
                )
            })?;
        board
            .nic()
            .ok_or_else(|| {
                (
                    failure("loader_error", "nat_attach", "NIC missing".to_owned()),
                    4,
                )
            })?
            .attach_backend(Box::new(endpoint))
            .map_err(|error| {
                (
                    failure("loader_error", "nat_attach", format!("{error:?}")),
                    4,
                )
            })?;
        Some(worker)
    } else {
        None
    };
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    let mut usb_channel = if let Some(fd) = diagnostics.usb_storage_fd {
        let xhci = board.xhci().ok_or_else(|| {
            (
                failure("loader_error", "usb_storage", "xHCI missing".to_owned()),
                4,
            )
        })?;
        Some(
            crate::usb_storage_channel::UsbStorageChannel::start(fd, xhci)
                .map_err(|error| (failure("loader_error", "usb_storage", error.to_string()), 4))?,
        )
    } else {
        None
    };
    #[cfg(feature = "s8-20-nvme-fixture")]
    if !diagnostics.scheduled_xhci.is_empty() {
        board
            .enable_diagnostic_fixed_interleaved(XHCI_DIAGNOSTIC_QUANTUM)
            .map_err(|error| {
                (
                    failure("invalid_input", "xhci_schedule", format!("{error:?}")),
                    3,
                )
            })?;
    }

    if !diagnostics.retained_backends.is_empty() {
        let expected = config.nvme.len();
        if diagnostics.retained_backends.len() != expected {
            return Err((
                failure(
                    "loader_error",
                    "nvme_attach",
                    "retained backend count mismatch".to_owned(),
                ),
                4,
            ));
        }
        for (index, (backend, read_only)) in std::mem::take(&mut diagnostics.retained_backends)
            .into_iter()
            .enumerate()
        {
            let nvme = board
                .nvme_at(index)
                .expect("runner enabled each NVMe controller");
            let result = if read_only {
                nvme.attach_backend_read_only(backend)
            } else {
                nvme.attach_backend(backend)
            };
            result.map_err(|error| {
                (
                    failure("loader_error", "nvme_attach", format!("{error:?}")),
                    4,
                )
            })?;
        }
    } else {
        if let Some(NvmeSource::Disk { path, read_only }) = nvme {
            attach_disk(
                &board.nvme().expect("runner enabled the NVMe controller"),
                path,
                read_only,
                diagnostics.disk_write_cache.contains(&0),
            )?;
        }
        for (index, (path, read_only)) in diagnostics.extra_disks.iter().enumerate() {
            let handle = board
                .nvme_at(index + 1)
                .expect("runner enabled each NVMe controller");
            if diagnostics.data_disks.get(index).is_some_and(|p| p == path) {
                attach_data_disk(
                    &handle,
                    path,
                    diagnostics.disk_write_cache.contains(&(index + 1)),
                )?;
            } else {
                attach_disk(
                    &handle,
                    path,
                    *read_only,
                    diagnostics.disk_write_cache.contains(&(index + 1)),
                )?;
            }
        }
        if let Some(bytes) = diagnostics.display_test_snapshot.take() {
            attach_display_test_backend(&board, 1 + diagnostics.extra_disks.len(), bytes)?;
        }
    }
    // Hashes of the inputs the stop snapshot records (only computed when it is requested).
    let snapshot_wanted = diagnostics.stop_snapshot.is_some();
    let mut nvme_input = Value::Null;
    if let Some(NvmeSource::Disk { path, read_only }) = nvme
        && snapshot_wanted
    {
        // A writable disk is written by the guest (a read-only one cannot be) and can be tens of
        // GiB: path, read_only and size, no hash.
        nvme_input = json!({
            "kind": "disk", "path": path, "read_only": read_only,
            "bytes": fs::metadata(path).ok().map(|metadata| metadata.len()),
            "sha256": null,
        });
    }
    if let Some(NvmeSource::Memory(path)) = nvme {
        let bytes = fs::read(path)
            .map_err(|error| (failure("invalid_input", "nvme_image", error.to_string()), 3))?;
        if snapshot_wanted {
            nvme_input = json!({
                "kind": "nvme_image", "path": path,
                "bytes": bytes.len(), "sha256": sha256_hex(&bytes),
            });
        }
        let backend = InMemoryBackend::from_bytes(bytes).map_err(|error| {
            (
                failure("invalid_input", "nvme_image", format!("{error:?}")),
                3,
            )
        })?;
        board
            .nvme()
            .expect("runner enabled the NVMe controller")
            .attach_backend(Box::new(backend))
            .map_err(|error| {
                (
                    failure("loader_error", "nvme_attach", format!("{error:?}")),
                    4,
                )
            })?;
    }
    // Every refusal of `boot` is behind us: only now do the journal's files appear.
    if let Some(config) = diagnostics.journal_config.take() {
        diagnostics.journal = Some(
            RunJournal::new(config)
                .map_err(|error| (failure("invalid_input", "diagnostics", error), 3))?,
        );
    }
    if let Some(journal) = diagnostics.journal.as_mut() {
        let parallel_candidate = is_parallel_candidate(
            diagnostics.parallel,
            config.vcpu_count,
            config.nvme.len().saturating_sub(1),
        );
        if parallel_candidate {
            journal.observe_com1_only_at_stop();
        }
        if diagnostics.reset_mode || parallel_candidate {
            journal.start_boot(&board, diagnostics.restart);
        }
    }
    let handoff_sha256 = sha256_hex(board.handoff_block());
    let handoff_bytes = board.handoff_block().len();
    let mut samples = Vec::with_capacity(sample_rips.len());
    let xhci = board.xhci();
    let mut watch = if diagnostics.scheduled_xhci.is_empty() {
        XhciWatch::new(xhci_keys)
    } else {
        XhciWatch::with_schedule(&diagnostics.scheduled_xhci)
    };
    let mut unified_run = None;
    let mut smp_counters = None;
    let stop_flag = if diagnostics.stop_on_sigterm {
        crate::host_stop::installed()
    } else {
        None
    };
    let host_stop_issued = std::sync::atomic::AtomicBool::new(false);
    let input = diagnostics.input.clone();
    let frame = diagnostics.frame.clone();
    let second_frame = diagnostics.second_frame.clone();
    let mut parallel_quantum = None;
    let mut op_histogram_result: Option<Result<Value, String>> = None;
    let mut rip_hit_result: Option<Result<Value, String>> = None;
    let op_histogram_path = diagnostics.op_histogram_out.clone();
    let rip_hit_path = diagnostics.rip_hit_out.clone();
    if diagnostics.lock_memory {
        // SAFETY: the ranges are the live RAM backing of this board, which outlives the run.
        unsafe {
            lock_ranges("RAM", board.bus().atomic_inline_memory().ram_backings());
        }
    }
    let slow_window_path = std::env::var_os("OD_BACKGROUND_SLOW_WINDOW_OUT");
    let slow_window_section = parse_slow_window_section(
        std::env::var_os("OD_BACKGROUND_SLOW_SECTION").as_deref(),
        slow_window_path.is_some(),
        com1_lf_trace_out.is_some(),
    )
    .map_err(|()| {
        (
            failure(
                "invalid_input",
                "background_slow_window",
                "OD_BACKGROUND_SLOW_SECTION must be background, hdr, or object_remover with OD_BACKGROUND_SLOW_WINDOW_OUT; hdr and object_remover exclude OD_COM1_LF_TRACE_OUT".to_owned(),
            ),
            3,
        )
    })?;
    let slow_window_retired = parse_object_remover_slow_retired(
        std::env::var_os("OD_OBJECT_REMOVER_SLOW_RETIRED").as_deref(),
    )
    .map_err(|()| {
        (
            failure(
                "invalid_input",
                "background_slow_window",
                "OD_OBJECT_REMOVER_SLOW_RETIRED must be marker:start:end as ordered ASCII u64 values".to_owned(),
            ),
            3,
        )
    })?;
    if slow_window_retired.is_some() && slow_window_section != SlowWindowSection::ObjectRemover {
        return Err((
            failure(
                "invalid_input",
                "background_slow_window",
                "OD_OBJECT_REMOVER_SLOW_RETIRED requires OD_BACKGROUND_SLOW_SECTION=object_remover and OD_BACKGROUND_SLOW_WINDOW_OUT".to_owned(),
            ),
            3,
        ));
    }
    let pc_snapshot_path = std::env::var_os("OD_BACKGROUND_PC_SNAPSHOT_OUT");
    let retired_trigger = match std::env::var_os("OD_BACKGROUND_PC_TRIGGER") {
        None => false,
        Some(value)
            if value == "retired"
                && pc_snapshot_path.is_some()
                && std::env::var_os("OD_BACKGROUND_PC_DETAIL_TARGET").is_some() =>
        {
            true
        }
        Some(_) => {
            return Err((
                failure(
                    "invalid_input",
                    "background_pc_snapshot",
                    "invalid retired trigger configuration".to_owned(),
                ),
                3,
            ));
        }
    };
    let section = match std::env::var_os("OD_BACKGROUND_PC_SECTION") {
        None => None,
        Some(value)
            if (value == "horizon" || value == "object_remover")
                && pc_snapshot_path.is_some()
                && !retired_trigger
                && std::env::var_os("OD_BACKGROUND_PC_DETAIL_TARGET").is_none()
                && std::env::var_os("OD_TURBO_PC_DETAIL_RIP").is_none() =>
        {
            Some(value)
        }
        Some(_) => {
            return Err((
                failure(
                    "invalid_input",
                    "background_pc_snapshot",
                    "invalid section configuration".to_owned(),
                ),
                3,
            ));
        }
    };
    let wall_offset = match std::env::var_os("OD_BACKGROUND_PC_WALL_OFFSET") {
        Some(value) if value == "60" && section.is_some() => 60,
        _ if section.is_some() => {
            return Err((
                failure(
                    "invalid_input",
                    "background_pc_snapshot",
                    "section requires wall offset 60".to_owned(),
                ),
                3,
            ));
        }
        None => 315,
        Some(value) if value == "180" && pc_snapshot_path.is_some() && !retired_trigger => 180,
        Some(value) if value == "315" && pc_snapshot_path.is_some() && !retired_trigger => 315,
        Some(value) if value == "450" && pc_snapshot_path.is_some() && !retired_trigger => 450,
        Some(_) => {
            return Err((
                failure(
                    "invalid_input",
                    "background_pc_snapshot",
                    "invalid wall offset configuration".to_owned(),
                ),
                3,
            ));
        }
    };
    #[cfg(unix)]
    let mut _pc_snapshot_control: Option<PcSnapshotControl> = None;
    if pc_snapshot_path.is_some()
        && (unified.is_none()
            || diagnostics.parallel
            || diagnostics.no_turbo
            || !diagnostics.turbo_profile
            || slow_window_path.is_some()
            || std::env::var_os("OD_COM1_LF_TRACE_OUT").is_some()
            || std::env::var_os("OD_TURBO_PC_MAP_OUT").is_none()
            || !match (
                std::env::var_os("OD_TURBO_PC_DETAIL_RIP"),
                std::env::var_os("OD_BACKGROUND_PC_DETAIL_TARGET"),
            ) {
                (None, None) => true,
                (Some(detail), Some(expected)) => detail
                    .to_str()
                    .zip(expected.to_str())
                    .is_some_and(|(detail, expected)| {
                        snapshot_detail_targets_match(Some(detail), Some(expected))
                    }),
                _ => false,
            })
    {
        return Err((failure("invalid_input", "background_pc_snapshot", "requires single-vCPU unified profiled turbo with PC map and no conflicting diagnostic".to_owned()), 3));
    }
    if slow_window_path.is_some()
        && (unified.is_none()
            || diagnostics.parallel
            || diagnostics.no_turbo
            || diagnostics.turbo_profile
            || std::env::var_os("OD_TURBO_PC_MAP_OUT").is_some()
            || std::env::var_os("OD_TURBO_PC_DETAIL_RIP").is_some())
    {
        return Err((
            failure(
                "invalid_input",
                "background_slow_window",
                "requires single-vCPU unified turbo without profile or PC map".to_owned(),
            ),
            3,
        ));
    }
    let run = if let Some(guest) = unified {
        if diagnostics.parallel {
            board.set_execution_mode(od_machine::ExecutionMode::Parallel);
        }
        // The unified loop runs through the turbo engine (ADR-0022) unless `--no-turbo` asks for
        // the general step only: the runner owns the process's executable region and gives it to
        // the board. Without a region (another host, the region taken) the loop runs the general
        // step only and the result is the same.
        if diagnostics.no_turbo {
            board.disable_turbo();
        } else {
            match turbo_arenas(board.vcpu_count()) {
                Ok(parts) => {
                    let arenas = parts
                        .into_iter()
                        .map(|part| Box::new(part) as Box<dyn od_jit::exec_arena::ExecutableArena>)
                        .collect();
                    let turbo_enabled = if let Some(spec) = &diagnostics.rip_hit_spec {
                        board.enable_turbo_parts_with_rip_hits(
                            arenas,
                            diagnostics.turbo_order,
                            spec.clone(),
                        )
                    } else {
                        board.enable_turbo_parts_with_order(arenas, diagnostics.turbo_order)
                    };
                    if !turbo_enabled {
                        if diagnostics.rip_hit_spec.is_some() {
                            return Err((
                                failure(
                                    "invalid_input",
                                    "rip_hit_spec",
                                    "RIP hit diagnostic requires available Turbo engines"
                                        .to_owned(),
                                ),
                                3,
                            ));
                        }
                        if diagnostics.turbo_compat32 {
                            return Err((
                                failure(
                                    "invalid_input",
                                    "turbo_compat32",
                                    "turbo unavailable".to_owned(),
                                ),
                                3,
                            ));
                        }
                        eprintln!("turbo: not available on this host; the general step runs alone");
                    } else {
                        if diagnostics.turbo_compat32 && !board.enable_turbo_compatibility32() {
                            return Err((
                                failure(
                                    "invalid_input",
                                    "turbo_compat32",
                                    "turbo unavailable".to_owned(),
                                ),
                                3,
                            ));
                        }
                        if diagnostics.turbo_profile {
                            board.enable_turbo_profile();
                        }
                    }
                }
                Err(error) => {
                    if diagnostics.rip_hit_spec.is_some() {
                        return Err((
                            failure(
                                "invalid_input",
                                "rip_hit_spec",
                                format!(
                                    "RIP hit diagnostic requires executable Turbo arenas: {error:?}"
                                ),
                            ),
                            3,
                        ));
                    }
                    if diagnostics.turbo_compat32 {
                        return Err((
                            failure(
                                "invalid_input",
                                "turbo_compat32",
                                format!("no executable region: {error:?}"),
                            ),
                            3,
                        ));
                    }
                    eprintln!(
                        "turbo: no executable region ({error:?}); the general step runs alone"
                    );
                }
            }
        }
        if let Some(path) = slow_window_path {
            let enabled = match slow_window_section {
                SlowWindowSection::Background => board.enable_background_slow_window(path.into()),
                SlowWindowSection::Hdr => board.enable_hdr_slow_window(path.into()),
                SlowWindowSection::ObjectRemover => match slow_window_retired {
                    Some((marker, start, end)) => board.enable_object_remover_slow_retired_window(
                        path.into(),
                        marker,
                        start,
                        end,
                    ),
                    None => board.enable_object_remover_slow_window(path.into()),
                },
            };
            if !enabled {
                return Err((failure("invalid_input", "background_slow_window", "requires one interleaved vCPU, an unprofiled turbo engine, no conflicting diagnostics and a new output path".to_owned()), 3));
            }
        }
        if let Some(path) = pc_snapshot_path {
            #[cfg(not(unix))]
            return Err((
                failure(
                    "invalid_input",
                    "background_pc_snapshot",
                    "diagnostic control requires Unix".to_owned(),
                ),
                3,
            ));
            #[cfg(unix)]
            {
                let runner_sha = std::env::var("OD_TURBO_PC_MAP_RUNNER_SHA256").unwrap_or_default();
                let source_sha = std::env::var("OD_TURBO_PC_MAP_SOURCE_SHA256").unwrap_or_default();
                let fd = std::env::var("OD_BACKGROUND_PC_REQUEST_FD")
                    .ok()
                    .and_then(|value| value.parse::<i32>().ok())
                    .unwrap_or(-1);
                let control = PcSnapshotControl::new(fd).map_err(|error| {
                    (
                        failure("invalid_input", "background_pc_snapshot", error.to_string()),
                        3,
                    )
                })?;
                let armed = if section.as_deref() == Some(std::ffi::OsStr::new("horizon")) {
                    board.enable_horizon_pc_snapshot(
                        path.into(),
                        runner_sha,
                        source_sha,
                        control.state.clone(),
                    )
                } else if section.as_deref() == Some(std::ffi::OsStr::new("object_remover")) {
                    board.enable_object_remover_pc_snapshot(
                        path.into(),
                        runner_sha,
                        source_sha,
                        control.state.clone(),
                    )
                } else {
                    board.enable_background_pc_snapshot(
                        path.into(),
                        runner_sha,
                        source_sha,
                        control.state.clone(),
                        retired_trigger,
                        wall_offset,
                    )
                };
                if !armed {
                    return Err((failure("invalid_input", "background_pc_snapshot", "requires new outputs, runner/source SHA and one profiled interleaved turbo vCPU with PC map".to_owned()), 3));
                }
                _pc_snapshot_control = Some(control);
            }
        }
        // S7-32 slice R diagnostic: `--cr0-log` journals the `MOV CR0` of the unified loop.
        if let Some(limit) = diagnostics.cr0_log {
            board.enable_cr0_journal(limit);
        }
        // S7-32 diagnostic: `--device-errors log` absorbs and logs refused device accesses.
        if let Some(limit) = diagnostics.device_error_limit {
            board
                .bus_mut()
                .enable_device_error_log(limit, od_machine::DEVICE_ERROR_LOG_GROUP_LIMIT);
        }
        // S7-31c: the ROM and the guest in the CPL0 profile set loop (ADR-0013 variant (b)).
        // `--stop-on-sigterm`: every loop with a boundary callback polls the flag there; the
        // single-vCPU and the parallel loops are reached through the hook or the frame observer.
        // The wake of the realtime idle wait: a stop request ends the wait at once (this runs on the
        // run's own thread at a boundary, never in the signal handler).
        let host_wake = board.host_wake();
        let poll_host_stop = |bus: &od_machine::MachineBus| {
            if let Some(flag) = &stop_flag
                && flag.load(std::sync::atomic::Ordering::Acquire)
                && !host_stop_issued.swap(true, std::sync::atomic::Ordering::AcqRel)
            {
                if !request_host_shutdown(bus) {
                    // The guest cannot be stopped at a boundary (the register is not there): a run that
                    // would go on forever behind a lost stop is ended with a refusal. Nothing is
                    // published (not a clean boundary); the state files keep their last pair.
                    let report = failure(
                        "run_error",
                        "host_stop",
                        "the stop request could not be delivered to the guest".to_owned(),
                    );
                    let _ = emit(report, 5);
                    std::process::exit(5);
                }
                host_wake.notify();
            }
        };
        // The input channel (`--input-fd`) is rebound to this board and read at the same safe
        // points as the SIGTERM flag.
        apply_idle_pacing(&mut board, diagnostics.idle_pacing);
        // The live COM1 file sees every byte of every board.
        if let Some(live) = &diagnostics.com1_live {
            board.set_com1_observer(live.observer());
        }
        // The shared epoch learns about the board first, then the channels are bound to it.
        if let Some(epoch) = &diagnostics.epoch {
            epoch.new_board();
        }
        if let Some(input) = &input {
            input
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .attach(&board);
        }
        // The interleaved loop calls the channels at every quantum (at most 4096 instructions):
        // while nothing is queued most calls return at once. The parallel observer is already
        // sparse.
        let quantum_skip = if diagnostics.parallel {
            0
        } else {
            QUANTUM_SKIP
        };
        if let Some(input) = &input {
            input
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .set_quantum_skip(quantum_skip);
        }
        if let Some(frame) = &frame {
            let mut frame = frame
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            frame.new_board();
            frame.set_quantum_skip(quantum_skip);
        }
        if let Some(frame) = &second_frame {
            let mut frame = frame
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            frame.new_board();
            frame.set_quantum_skip(quantum_skip);
        }
        let step_input = || {
            if let Some(input) = &input {
                input
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .step();
            }
        };
        let step_frame = |bus: &od_machine::MachineBus, display: &od_machine::DisplayHandle| {
            if let Some(frame) = &frame {
                frame
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .step(bus, display);
            }
            if let Some(frame) = &second_frame {
                frame
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .step_second(bus, display);
            }
        };
        let frame_journal = diagnostics.parallel
            && diagnostics
                .journal
                .as_ref()
                .is_some_and(|journal| journal.frame_interval().is_some());
        let frame_observer_path = diagnostics.parallel
            && !frame_journal
            && (stop_flag.is_some()
                || input.is_some()
                || frame.is_some()
                || second_frame.is_some());
        let quantum_hook_path = !diagnostics.parallel
            && (diagnostics.journal.is_some()
                || !diagnostics.scheduled_xhci.is_empty()
                || stop_flag.is_some()
                || input.is_some()
                || frame.is_some()
                || second_frame.is_some());
        let run = if let Some(signature) = diagnostics.page_fault_signature.as_deref() {
            od_machine::run_firmware_unified_guest_with_page_fault_signature(
                &mut board,
                budget,
                guest,
                signature,
                !diagnostics.msr_windows_unknown_gp,
            )
        } else if frame_observer_path {
            let callback = |_now,
                            _retired,
                            bus: &od_machine::MachineBus,
                            display: &od_machine::DisplayHandle| {
                poll_host_stop(bus);
                step_input();
                step_frame(bus, display);
            };
            let observer = od_machine::ParallelFrameObserver::new(HOST_STOP_POLL_NS, &callback)
                .expect("positive interval");
            od_machine::run_firmware_unified_guest_with_parallel_frames(
                &mut board,
                budget,
                mark_rip,
                trace_calls.to_vec(),
                trace_system_table,
                op_histogram_path.is_some(),
                guest,
                &observer,
            )
        } else if frame_journal {
            let journal = diagnostics.journal.as_mut().expect("checked");
            let interval = journal
                .frame_interval()
                .expect("parallel journal only permits frames");
            let journal = std::sync::Mutex::new(journal);
            let callback = |now,
                            retired,
                            bus: &od_machine::MachineBus,
                            display: &od_machine::DisplayHandle| {
                journal
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .parallel_frame(now, retired, bus, display);
                poll_host_stop(bus);
                step_input();
            };
            let observer = od_machine::ParallelFrameObserver::new(interval, &callback)
                .expect("positive interval");
            od_machine::run_firmware_unified_guest_with_parallel_frames(
                &mut board,
                budget,
                mark_rip,
                trace_calls.to_vec(),
                trace_system_table,
                op_histogram_path.is_some(),
                guest,
                &observer,
            )
        } else if quantum_hook_path {
            let journal = &mut diagnostics.journal;
            // In `--idle-pacing realtime` the hook is also called from the idle wait, once per chunk,
            // with the progress of the last quantum again: the stop flag, the input channel and the
            // frame channel are looked at every time (they keep their own rates), but the journal and
            // the xHCI schedule see each quantum boundary once.
            let mut last_quanta = None;
            od_machine::run_firmware_unified_guest_with_quantum_hook(
                &mut board,
                budget,
                mark_rip,
                trace_calls.to_vec(),
                trace_system_table,
                op_histogram_path.is_some(),
                guest,
                |board, progress| {
                    poll_host_stop(board.bus());
                    step_input();
                    if let Some(frame) = &frame {
                        let mut frame = frame
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        if frame.due() {
                            frame.look_now(board.bus(), &board.display());
                        }
                    }
                    if let Some(frame) = &second_frame {
                        let mut frame = frame
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        if frame.due() {
                            frame.look_now_second(board.bus(), &board.display());
                        }
                    }
                    if last_quanta.replace(progress.quanta) == Some(progress.quanta) {
                        return;
                    }
                    if let Some(journal) = journal {
                        journal.at_boundary(board, progress);
                    }
                    if !diagnostics.scheduled_xhci.is_empty()
                        && let Some(handle) = &xhci
                    {
                        watch.step(handle, progress.retired, progress.quanta);
                    }
                },
            )
        } else if diagnostics.msr_windows_unknown_gp {
            od_machine::run_firmware_unified_guest_with_msr_unknown_as_stop(
                &mut board,
                budget,
                mark_rip,
                trace_calls.to_vec(),
                trace_system_table,
                op_histogram_path.is_some(),
                guest,
                false,
            )
        } else {
            od_machine::run_firmware_unified_guest(
                &mut board,
                budget,
                mark_rip,
                trace_calls.to_vec(),
                trace_system_table,
                op_histogram_path.is_some(),
                guest,
            )
        };
        let unified_run = run.map(|run| {
            smp_counters = run.vcpus.clone();
            parallel_quantum = run.parallel_quantum;
            let report = run.run;
            if let (Some(histogram), Some(path)) = (&run.op_histogram, &op_histogram_path) {
                op_histogram_result = Some(write_op_histogram(path, histogram, report.retired));
            }
            if let (Some(path), Some(spec)) = (&rip_hit_path, &diagnostics.rip_hit_spec) {
                rip_hit_result = Some(match run.guest_rip_hits.as_deref() {
                    Some(counts) => write_guest_rip_hits(path, spec, counts),
                    None => Err("board returned no RIP hit observation".to_owned()),
                });
            }
            unified_run = Some(json!({
                "set_exit_detail": run.set_exit_detail,
                "members": run.members,
                "exceptions_delivered": run.exceptions_delivered,
                "page_faults_delivered": run.page_faults_delivered,
                "cr3_changes": run.cr3_changes,
                "cpl3_retired": run.cpl3_retired,
                "cpuid_divergence_leaf": run.cpuid_divergence_leaf,
                // S7-32 slice F: the MSR the run stopped on, if it stopped on one.
                "unsupported_msr": run.unsupported_msr.map(|msr| json!({
                    "index": format!("0x{:x}", msr.index),
                    "write": msr.write,
                })),
                "rip_physical": run.rip_physical.map(|address| format!("0x{address:x}")),
                "rip_fetch_error": run.rip_fetch_error,
                "final_state": {
                    "rflags": format!("0x{:x}", run.final_state.rflags),
                    "rax": format!("0x{:x}", run.final_state.rax),
                    "rsp": format!("0x{:x}", run.final_state.rsp),
                    "gdtr": run.final_state.gdtr.map(|(base, limit)| json!({
                        "base": format!("0x{base:x}"),
                        "limit": format!("0x{limit:x}"),
                    })),
                    "cs_selector": run.final_state.cs_selector.map(|selector| format!("0x{selector:x}")),
                    "ss_selector": run.final_state.ss_selector.map(|selector| format!("0x{selector:x}")),
                    "ss_cache": run.final_state.ss_cache,
                    "sti_shadow": run.final_state.sti_shadow,
                },
                "interrupts": {
                    "interrupt_flag": run.interrupts.interrupt_flag,
                    "activity": run.interrupts.activity,
                    "source": run.interrupts.source,
                    "pic_imr": run.interrupts.pic_imr.map(|value| format!("0x{value:02x}")),
                    "pic_irr": run.interrupts.pic_irr.map(|value| format!("0x{value:02x}")),
                    "pic_isr": run.interrupts.pic_isr.map(|value| format!("0x{value:02x}")),
                    "pic_icw2": run.interrupts.pic_icw2.map(|value| format!("0x{value:02x}")),
                    "pic": run.interrupts.pic,
                    "pit_channel0": run.interrupts.pit_channel0,
                    "pit_channel0_programmed": run.interrupts.pit_channel0_programmed,
                    "halt_stop": run.interrupts.halt_stop,
                    "apic_declared": run.interrupts.apic_declared,
                    "irqs_delivered": run.interrupts.irqs_delivered,
                    "irq0_edges": run.interrupts.irq0_edges,
                    "irq_refused_masked": run.interrupts.irq_refused_masked,
                    "irq_refused_shadow": run.interrupts.irq_refused_shadow,
                    "halt_wakes": run.interrupts.halt_wakes,
                    "halt_idle_ns": run.interrupts.halt_idle_ns,
                },
                "rip_walk": run.rip_walk.iter().map(|entry| json!({
                    "level": entry.level,
                    "entry_gpa": format!("0x{:x}", entry.entry_gpa),
                    "raw": format!("0x{:016x}", entry.raw),
                })).collect::<Vec<_>>(),
                "first_page_fault": run.first_page_fault.as_ref().map(|fault| json!({
                    "cr2": format!("0x{:x}", fault.cr2),
                    "error_code": format!("0x{:x}", fault.error_code),
                    "translation_error": fault.translation_error,
                    "walk": fault.walk.iter().map(|entry| json!({
                        "level": entry.level,
                        "entry_gpa": format!("0x{:x}", entry.entry_gpa),
                        "raw": format!("0x{:016x}", entry.raw),
                    })).collect::<Vec<_>>(),
                })),
                "page_fault_signature_snapshots": run.page_fault_signature_snapshots.iter().map(|snapshot| json!({
                    "vcpu": snapshot.vcpu,
                    "rip": format!("0x{:x}", snapshot.rip),
                    "cr2": format!("0x{:x}", snapshot.cr2),
                    "error_code": format!("0x{:x}", snapshot.error_code),
                    "cr3": format!("0x{:x}", snapshot.cr3),
                    "state_cr3": snapshot.state_cr3.map(|cr3| format!("0x{cr3:x}")),
                    "rflags": format!("0x{:x}", snapshot.rflags),
                    "cs_selector": snapshot.cs_selector,
                    "instruction_bytes": snapshot.instruction_bytes.iter().map(|byte| format!("{byte:02x}")).collect::<String>(),
                    "pointer_windows": snapshot.pointer_windows.iter().map(|window| json!({
                        "address": format!("0x{:x}", window.address),
                        "readable": window.readable,
                        "bytes": window.bytes.iter().map(|byte| format!("{byte:02x}")).collect::<String>(),
                    })).collect::<Vec<_>>(),
                    "gprs": (["rax", "rcx", "rdx", "rbx", "rsp", "rbp", "rsi", "rdi", "r8", "r9", "r10", "r11", "r12", "r13", "r14", "r15"].into_iter().zip(snapshot.gprs)).map(|(name, value)| json!({
                        "name": name,
                        "value": format!("0x{value:x}"),
                    })).collect::<Vec<_>>(),
                    "page_walk": snapshot.page_walk.as_ref().map(|walk| json!({
                        "reason": format!("{:?}", walk.reason),
                        "entries": walk.entries.iter().map(|entry| json!({
                            "level": format!("{:?}", entry.level),
                            "index": entry.index,
                            "entry_gpa": format!("0x{:x}", entry.entry_address.get()),
                            "raw": format!("0x{:016x}", entry.entry_value),
                        })).collect::<Vec<_>>(),
                    })),
                })).collect::<Vec<_>>(),
                "marker_rip": run.marker_rip.map(|rip| format!("0x{rip:x}")),
                "checkpoints": run.checkpoints.iter().map(|record| json!({
                    "id": record.id,
                    "name": record.name,
                    "kind": record.kind,
                    "rip": format!("0x{:x}", record.rip),
                    "retired": record.retired,
                    "quanta": record.quanta,
                    "virtual_ns": record.virtual_ns,
                    "cpl": record.cpl,
                })).collect::<Vec<_>>(),
                "marker": run.marker.map(|marker| json!({
                    "retired": marker.retired,
                    "quanta": marker.quanta,
                    "virtual_ns": marker.virtual_ns,
                })),
                "rip_bytes": run.rip_bytes.iter().map(|byte| format!("{byte:02x}")).collect::<String>(),
                "call_trace": run.call_trace.as_ref().map(|trace| json!({
                    "total": trace.total,
                    "dropped": trace.total - trace.entries.len() as u64,
                    "calls": trace.entries.iter().map(|call| json!({
                        "name": call.name,
                        "retired": call.retired,
                        "cpl": call.cpl,
                        "caller": call.caller.map(|address| format!("0x{address:x}")),
                        "guid": call.guid.map(|bytes| bytes.iter().map(|byte| format!("{byte:02x}")).collect::<String>()),
                        "variable_name": call.variable_name,
                    })).collect::<Vec<_>>(),
                })),
            }));
            report
        });
        if diagnostics.turbo_stats {
            let turbo_report = if board.vcpu_count() > 1 {
                board.turbo_smp_report()
            } else {
                board.turbo_report()
            };
            match turbo_report {
                Some(report) => eprintln!("turbo: {report}"),
                None => eprintln!("turbo: no engine (--no-turbo, or a host without one)"),
            }
        }
        unified_run
    } else if let Some(journal) = &mut diagnostics.journal {
        board.run_boot_with_quantum_hook(budget, |board, progress| {
            journal.at_boundary(board, progress)
        })
    } else if sample_rips.is_empty() && xhci.is_none() {
        board.run_boot(budget)
    } else {
        let start = Instant::now();
        board.run_boot_observed(budget, |rip, retired, quanta| {
            if sample_rips.get(samples.len()) == Some(&rip) {
                samples.push((rip, start.elapsed().as_nanos(), retired, quanta));
            }
            if let Some(handle) = &xhci {
                watch.step(handle, retired, quanta);
            }
        })
    };
    let flush_results = flush_cached_disks(&diagnostics.disk_write_cache, |index| {
        board
            .nvme_at(index)
            .expect("cached NVMe controller exists")
            .flush_backend()
            .map_err(|error| format!("{error:?}"))
    });
    let flush_error = flush_results
        .iter()
        .filter_map(|(ordinal, error)| error.as_ref().map(|e| format!("disk {ordinal}: {e}")))
        .collect::<Vec<_>>();
    let flush_failure = |mut value: Value, code| {
        mark_cache_flush(&mut value, &flush_results);
        if !flush_error.is_empty() {
            value["pre_flush_status"] = value["status"].clone();
            value["pre_flush_exit"] = value["exit"].clone();
            if !value["error"].is_null() {
                value["pre_flush_error"] = value["error"].clone();
            }
            value["status"] = json!("run_error");
            value["exit"] = json!("run_error");
            value["error"] = json!({"kind": "nvme_flush", "detail": flush_error.join("; ")});
            (value, 5)
        } else {
            (value, code)
        }
    };
    let device_error_limit = diagnostics.device_error_limit;
    let cr0_log_limit = diagnostics.cr0_log;
    let tpm_log = diagnostics.tpm_log;
    let inputs = || {
        let mut inputs = json!({
            "image_sha256": sha256_hex(image),
            "handoff_sha256": handoff_sha256,
            "budget": budget_json(budget),
            "fv_app": config.fv_app.map(|app| format!("{app:?}")),
            "tpm": config.tpm.is_some(),
            "nvram_in_sha256": match &config.nvram {
                Some(NvramConfig::Snapshot(bytes)) => json!(sha256_hex(bytes)),
                _ => Value::Null,
            },
            "nvme": nvme_input,
        });
        if !diagnostics.extra_disks.is_empty() {
            inputs["nvme_extra"] = json!(diagnostics.extra_disks.iter().enumerate().map(|(index, (path, read_only))| json!({"ordinal": index + 1, "path": path, "read_only": read_only, "bytes": fs::metadata(path).ok().map(|metadata| metadata.len())})).collect::<Vec<_>>());
        }
        if config.nvme.len() > 1 + diagnostics.extra_disks.len() {
            inputs["nvme_display_test"] = json!({
                "ordinal": 1 + diagnostics.extra_disks.len(),
                "read_only": true,
                "bytes": config.nvme[1 + diagnostics.extra_disks.len()].namespace_sectors * 512,
            });
        }
        // Only a diagnostic `--device-errors log` run names the mode: every other snapshot keeps
        // its fields.
        if let Some(limit) = device_error_limit {
            inputs["device_errors"] = json!(format!("log:{limit}"));
        }
        if let Some(limit) = cr0_log_limit {
            inputs["cr0_log"] = json!(limit);
        }
        inputs
    };
    let report = match run {
        Ok(report) => report,
        Err(error) => {
            // Keep the bytes the guest already wrote (even an empty transcript).
            let mut value = failure("run_error", "run", format!("{error:?}"));
            mark_device_error_diagnostic(&mut value, &board, device_error_limit, tpm_log);
            if !diagnostics.scheduled_xhci.is_empty()
                && let Some(handle) = &xhci
            {
                value["xhci"] =
                    watch.report(&handle.snapshot(), &handle.trace(), handle.trace_dropped());
            }
            // The machine stays as the failed run left it; the diagnostics only read it.
            if let Some(journal) = &mut diagnostics.journal {
                value["journal"] = journal.finish(
                    &board,
                    StopInfo {
                        exit: "run_error".to_owned(),
                        stop_reason: Value::Null,
                        progress: if unified.is_some() {
                            board.unified_progress()
                        } else {
                            None
                        },
                    },
                );
            }
            if let Some(path) = &diagnostics.stop_snapshot {
                value["stop_snapshot"] = write_stop_snapshot(
                    path,
                    &board,
                    json!({"exit": "run_error", "exit_detail": format!("{error:?}")}),
                    Value::Null,
                    inputs(),
                    &diagnostics.peeks,
                    Some(&error),
                );
            }
            if let Err(write_error) = std::fs::write(com1_out, board.com1_transcript()) {
                value["com1_out_error"] = json!(write_error.to_string());
            }
            value["com1_bytes"] = json!(board.com1_transcript().len());
            value["com1_out"] = json!(com1_out);
            return Err(flush_failure(value, 5));
        }
    };
    if let Err(error) = std::fs::write(com1_out, &report.com1) {
        let mut value = failure("invalid_input", "com1_out", error.to_string());
        mark_device_error_diagnostic(&mut value, &board, device_error_limit, tpm_log);
        if let Some(journal) = &mut diagnostics.journal {
            value["journal"] = journal.finish(
                &board,
                StopInfo {
                    exit: "com1_out_error".to_owned(),
                    stop_reason: Value::Null,
                    progress: Some(QuantumProgress {
                        retired: report.retired,
                        quanta: report.quanta,
                    }),
                },
            );
        }
        return Err(flush_failure(value, 3));
    }
    let fw_stop = parse_fw_stop(&report.com1);
    let exit = exit_label(&report.exit);
    let halted = matches!(report.exit, PagedProbeExit::Halted);
    let rt = config.fv_app == Some(FirmwareFvApp::Rt);
    let hardware_stop =
        matches!(report.exit, PagedProbeExit::Stopped) && report.stop_reason.is_some();
    let completed = if rt {
        hardware_stop && report.stop_reason == Some(MachineStopReason::Shutdown)
    } else {
        halted || hardware_stop
    };
    let (status, code) = match (completed, &fw_stop) {
        (true, None) => ("completed", 0),
        (true, Some(_)) => ("firmware_stop", 6),
        (false, _) => ("error", 5),
    };
    // S7-32 diagnostic: a `--device-errors log` run that absorbed a refusal did not complete on
    // the machine the model claims to be, so it never reports `completed` nor exit code 0.
    let (status, code) = if status == "completed"
        && board
            .bus()
            .device_error_log()
            .is_some_and(|log| log.events() > 0)
    {
        (
            STATUS_COMPLETED_WITH_ABSORBED_DEVICE_ERRORS,
            EXIT_COMPLETED_WITH_ABSORBED_DEVICE_ERRORS,
        )
    } else {
        (status, code)
    };
    if let Some(path) = com1_lf_trace_out {
        let trace = board.com1_lf_trace_report().ok_or_else(|| {
            (
                failure(
                    "diagnostic_error",
                    "com1_lf_trace",
                    "trace unavailable".to_owned(),
                ),
                5,
            )
        })?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|error| {
                (
                    failure("diagnostic_error", "com1_lf_trace", error.to_string()),
                    5,
                )
            })?;
        file.write_all(trace.as_bytes()).map_err(|error| {
            (
                failure("diagnostic_error", "com1_lf_trace", error.to_string()),
                5,
            )
        })?;
    }
    let state = board.state();
    let mut result = json!({
        "schema_version": 1,
        "command": "boot-firmware",
        "status": status,
        "exit": exit,
        "exit_detail": if halted || completed { Value::Null } else { json!(format!("{:?}", report.exit)) },
        "retired": report.retired,
        "quanta": report.quanta,
        "rip": format!("0x{:016x}", state.rip),
        "activity": state.activity.map(|activity| format!("{activity:?}")),
        "budget": budget_json(budget),
        "tsc_hz": report.tsc_hz,
        "time_step_ns_per_instruction": FIRMWARE_EXECUTION_CYCLE_NS,
        "virtual_ns": report.virtual_ns,
        "image_sha256": sha256_hex(image),
        "handoff_sha256": handoff_sha256,
        "handoff_bytes": handoff_bytes,
        "com1_bytes": report.com1.len(),
        "com1_out": com1_out,
        "fw_stop": fw_stop.map(|(code, detail)| json!({
            "code": format!("0x{code:02x}"),
            "detail": format!("0x{detail:016x}"),
        })),
        "page_fault": report.page_fault.map(|fault| format!("{fault:?}")),
        "memory_error": report.memory_error.map(|error| format!("{error:?}")),
    });
    mark_cache_flush(&mut result, &flush_results);
    if config.nvme.len() > 1 {
        let mut disks = Vec::new();
        if let Some(NvmeSource::Disk { path, read_only }) = nvme {
            disks.push(json!({"ordinal": 0, "path": path, "read_only": read_only}));
        }
        disks.extend(diagnostics.extra_disks.iter().enumerate().map(|(i, (path, read_only))| json!({"ordinal": i + 1, "path": path, "read_only": read_only})));
        if config.nvme.len() > 1 + diagnostics.extra_disks.len() {
            disks.push(json!({"ordinal": 1 + diagnostics.extra_disks.len(), "kind": "display_test_disk", "read_only": true}));
        }
        result["nvme_candidate"] = json!({"mode": "s8-20-nvme-fixture", "disks": disks});
    }
    if let Some(counters) = smp_counters {
        result["quantum_instructions"] = json!(parallel_quantum.unwrap_or(4096));
        result["vcpus"] = json!(
            counters
                .iter()
                .enumerate()
                .map(|(vcpu, counters)| {
                    let state = board
                        .diagnostic_vcpu_state(vcpu)
                        .expect("board vCPU exists");
                    let lapic = board.local_apic_of(vcpu).expect("board LAPIC exists");
                    let (sent, targeted) = lapic.ipi_counts();
                    let revoke = board.turbo_revoke_diagnostics(vcpu);
            json!({"vcpu": vcpu, "retired": counters.retired, "cpl3_retired": counters.cpl3_retired, "quanta": counters.turns,
                "steps": counters.steps, "wakes": counters.wakes,
                "halts": counters.halts, "halted_ns": counters.halted_ns,
                "lapic_timer": lapic_timer_diagnostic(&lapic),
                "ipi_sent": {"fixed": sent[0], "nmi": sent[1], "init": sent[2], "sipi": sent[3]},
                "ipi_received": {"fixed": targeted[0], "nmi": targeted[1], "init": targeted[2], "sipi": targeted[3]},
                "revocations_drained": board.turbo_revocations_drained(vcpu),
                "revocations_sent": revoke.map(|v| v.0),
                "revocation_wait_ns": {"value": null, "status": if diagnostics.parallel { "not_measured" } else { "not_applicable" }, "reason": if diagnostics.parallel { "parallel wait time is not collected" } else { "interleaved mode does not wait for revocations" }},
                "revoke_ack_sequence": revoke.map(|v| v.1),
                "kick": {"value": null, "status": if diagnostics.parallel { "not_measured" } else { "not_applicable" }, "reason": if diagnostics.parallel { "parallel kicks are not collected" } else { "interleaved mode has no vCPU thread kicks" }},
                "spin": {"value": null, "status": "not_measured", "reason": "scheduler has no spin observation event"},
                "init_applied": counters.init_applied, "sipi_applied": counters.started,
                "first_sipi_ns": counters.first_sipi_ns,
                "first_sipi_vector": counters.first_sipi_vector,
                "first_sipi_retired": counters.first_sipi_retired,
                "first_long_mode_ns": counters.first_long_mode_ns,
                "nmi_delivered": counters.nmi_delivered,
                "activity": state.activity.map(|activity| format!("{activity:?}")),
                "mode": if state.long_mode_model { "long64" } else { "legacy_model" }})
                })
                .collect::<Vec<_>>()
        );
    }
    if rt || report.stop_reason.is_some() {
        result["stop_reason"] = json!(report.stop_reason.map(|reason| match reason {
            MachineStopReason::Reset => "Reset",
            MachineStopReason::Shutdown => "Shutdown",
        }));
    }
    if let Some(input) = &input {
        let mut input = input
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        result["input"] = input.report();
        input.detach();
    }
    if let Some(frame) = &frame {
        let mut frame = frame
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // The last frame of this board is published before the board goes (section 3.2).
        frame.finish_board(board.bus(), &board.display());
        result["frame"] = frame.report();
    }
    if let Some(frame) = &second_frame {
        let mut frame = frame
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        frame.finish_board_second(board.bus(), &board.display());
        result["second_frame"] = frame.report();
    }
    if diagnostics.stop_on_sigterm {
        let stopped = host_stop_issued.load(std::sync::atomic::Ordering::Acquire)
            && report.stop_reason == Some(MachineStopReason::Shutdown);
        result["host_stop"] = json!(stopped);
        if stopped {
            result["host_stop_reason"] = json!(if crate::host_stop::parent_exited() {
                "parent_exit"
            } else {
                "sigterm"
            });
        }
    }
    if let Some(handle) = &xhci {
        result["xhci"] = watch.report(&handle.snapshot(), &handle.trace(), handle.trace_dropped());
    }
    if let Some(unified_run) = unified_run {
        result["cpu_loop"] = json!("unified");
        result["unified"] = unified_run;
        result["guest"] = json!(match unified.expect("a unified run has a guest") {
            od_machine::UnifiedGuest::Linux => "linux",
            od_machine::UnifiedGuest::Windows => "windows",
        });
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    if let Some(worker) = nat_worker.take() {
        worker.stop().map_err(|_| {
            (
                failure("run_error", "nat_worker", "NAT worker panicked".to_owned()),
                5,
            )
        })?;
        if let Some(nic) = board.nic() {
            let device = nic.counters();
            if let Some(net) = nic.backend_counters() {
                result["network"] = json!({"tx_frames": net.tx_frames, "rx_frames": net.rx_frames,
                    "tx_bytes": net.tx_bytes, "rx_bytes": net.rx_bytes, "resets": net.resets,
                    "drop_tx_queue_full": net.drop_tx_queue_full, "drop_rx_queue_full": net.drop_rx_queue_full,
                    "drop_runt": net.drop_runt, "drop_oversize": net.drop_oversize,
                    "arp_replies": net.arp_replies, "dhcp_offers": net.dhcp_offers, "dhcp_acks": net.dhcp_acks,
                    "dns_queries": net.dns_queries, "tcp_opened": net.tcp_opened, "udp_flows_opened": net.udp_flows_opened,
                    "nic_tx_descriptors": device.tx_descriptors, "nic_rx_descriptors": device.rx_descriptors});
            }
        }
    }
    result["ram_bytes"] = json!(config.ram_bytes);
    if config.nvme_pci {
        result["nvme_pci"] = json!(true);
    }
    let io_json = |nvme: &od_machine::NvmeHandle| {
        let io = nvme.io_counts();
        json!({
            "read_commands": io.read_commands, "write_commands": io.write_commands,
            "sectors_read": io.sectors_read, "sectors_written": io.sectors_written,
        })
    };
    // `nvme_io` is the boot disk (handoff ordinal 0); each extra `--disk` has its own
    // controller and counts, reported by ordinal in `nvme_io_extra`.
    if let Some(nvme) = board.nvme() {
        result["nvme_io"] = io_json(&nvme);
    }
    if config.nvme.len() > 1 {
        result["nvme_io_extra"] = json!(
            (1..config.nvme.len())
                .filter_map(|ordinal| board.nvme_at(ordinal).map(|nvme| {
                    let mut entry = io_json(&nvme);
                    entry["ordinal"] = json!(ordinal);
                    if ordinal == 1 + diagnostics.extra_disks.len() && config.nvme.len() > ordinal {
                        entry["kind"] = json!("display_test_disk");
                        entry["read_only"] = json!(true);
                    }
                    entry
                }))
                .collect::<Vec<_>>()
        );
    }
    // S7-32: a `--device-errors log` run is a diagnostic; a `stop` run has neither field.
    mark_device_error_diagnostic(&mut result, &board, device_error_limit, tpm_log);
    match op_histogram_result {
        Some(Ok(summary)) => result["op_histogram"] = summary,
        Some(Err(error)) => {
            let mut value = failure("run_error", "op_histogram", error);
            mark_device_error_diagnostic(&mut value, &board, device_error_limit, tpm_log);
            if let Some(journal) = &mut diagnostics.journal {
                value["journal"] = journal.finish(
                    &board,
                    StopInfo {
                        exit: "op_histogram_error".to_owned(),
                        stop_reason: Value::Null,
                        progress: Some(QuantumProgress {
                            retired: report.retired,
                            quanta: report.quanta,
                        }),
                    },
                );
            }
            return Err(flush_failure(value, 5));
        }
        None => {}
    }
    match rip_hit_result {
        Some(Ok(summary)) => result["guest_rip_hits"] = summary,
        Some(Err(error)) => result["guest_rip_hits_error"] = json!(error),
        None => {}
    }
    if !sample_rips.is_empty() {
        result["rip_samples"] = json!(
            samples
                .into_iter()
                .map(|(rip, host_ns, retired, quanta)| json!({
                    "rip": format!("0x{rip:016x}"),
                    "host_ns": host_ns,
                    "retired": retired,
                    "quanta": quanta,
                }))
                .collect::<Vec<_>>()
        );
    }
    if let Some(journal) = &mut diagnostics.journal {
        result["journal"] = journal.finish(
            &board,
            StopInfo {
                exit: exit.to_owned(),
                stop_reason: result["stop_reason"].clone(),
                progress: Some(QuantumProgress {
                    retired: report.retired,
                    quanta: report.quanta,
                }),
            },
        );
    }
    if let Some(path) = &diagnostics.stop_snapshot {
        // A machine `Shutdown` (ACPI S5) is the clean power-off; every other stop is described.
        result["stop_snapshot"] = if report.stop_reason == Some(MachineStopReason::Shutdown) {
            json!({"path": path, "written": false, "skipped": "stop reason Shutdown"})
        } else {
            let reason = json!({
                "exit": result["exit"],
                "exit_detail": result["exit_detail"],
                "unsupported_opcode": match &report.exit {
                    PagedProbeExit::Unsupported { opcode } => json!(format!("0x{opcode:02x}")),
                    _ => Value::Null,
                },
                "stop_reason": result["stop_reason"],
                "page_fault": result["page_fault"],
                "memory_error": result["memory_error"],
                "fw_stop": result["fw_stop"],
            });
            let counters = json!({
                "retired": report.retired,
                "quanta": report.quanta,
                "virtual_ns": report.virtual_ns,
                "tsc_hz": report.tsc_hz,
                "budget": budget_json(budget),
            });
            write_stop_snapshot(
                path,
                &board,
                reason,
                counters,
                inputs(),
                &diagnostics.peeks,
                None,
            )
        };
    }
    if !flush_error.is_empty() {
        return Err(flush_failure(result, code));
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    if let Some(mut channel) = usb_channel.take() {
        // Only a genuine guest shutdown is safe to return to the host. SIGTERM is injected
        // as ACPI S5 and does not establish that Windows flushed/unmounted the volume.
        let clean = code == 0
            && matches!(report.exit, PagedProbeExit::Stopped)
            && report.stop_reason == Some(MachineStopReason::Shutdown)
            && !host_stop_issued.load(std::sync::atomic::Ordering::Acquire)
            && !stop_flag
                .as_ref()
                .is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Acquire))
            && !crate::host_stop::parent_exited();
        channel
            .stop(clean)
            .map_err(|error| (failure("run_error", "usb_storage", error.to_string()), 5))?;
    }
    Ok(BootRun {
        board,
        report: result,
        code,
        fw_stop,
    })
}

fn profile_advertises_rdrand(profile: od_isa::cpuid::CpuidProfile) -> bool {
    profile.query(1, 0).ecx & (1 << 30) != 0
}

fn guest_cpuid_profile(
    unified: Option<od_machine::UnifiedGuest>,
    board_profile: od_isa::cpuid::CpuidProfile,
) -> od_isa::cpuid::CpuidProfile {
    unified.map_or(board_profile, od_machine::UnifiedGuest::cpuid_profile)
}

const DISPLAY_TEST_DISK_MAX_BYTES: u64 = 64 * 1024 * 1024;

fn valid_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn validate_display_test_output_aliases(options: &Options) -> Result<(), String> {
    let source = RebootPath::resolve(Path::new(
        options
            .display_test_disk
            .as_deref()
            .ok_or("missing display test disk")?,
    ))
    .map_err(|error| format!("--display-test-disk: {error}"))?;
    let mut paths = vec![
        ("--image", options.image.as_str()),
        ("--com1-out", options.com1_out.as_str()),
    ];
    for (name, path) in [
        ("--nvram-reboot-out", options.nvram_reboot_out.as_deref()),
        ("--nvram-in", options.nvram_in.as_deref()),
        ("--nvram-out", options.nvram_out.as_deref()),
        ("--tpm-state-in", options.tpm_state_in.as_deref()),
        ("--tpm-state-out", options.tpm_state_out.as_deref()),
        ("--acpi-out", options.acpi_out.as_deref()),
        ("--framebuffer-out", options.framebuffer_out.as_deref()),
        ("--com1-live", options.com1_live.as_deref()),
        ("--stop-snapshot", options.stop_snapshot.as_deref()),
        ("--phase-log", options.phase_log.as_deref()),
    ] {
        if let Some(path) = path {
            paths.push((name, path));
        }
    }
    for (name, path) in paths {
        let other =
            RebootPath::resolve(Path::new(path)).map_err(|error| format!("{name}: {error}"))?;
        if source.aliases(&other) {
            return Err(format!("--display-test-disk must not alias {name}"));
        }
    }
    Ok(())
}

/// Captures the exact caller-pinned display test image once. The returned vector is the only
/// source used for attach; the input descriptor is dropped before this function returns.
fn capture_display_test_snapshot(
    path: &str,
    expected_sha256: &str,
    system_path: &str,
) -> Result<Vec<u8>, String> {
    use std::os::unix::fs::OpenOptionsExt;

    let source_path = Path::new(path);
    let source_meta = fs::symlink_metadata(source_path)
        .map_err(|error| format!("--display-test-disk: {error}"))?;
    if !source_meta.is_file() {
        return Err("--display-test-disk must be a direct regular non-symlink file".to_owned());
    }
    let source_identity = RebootPath::resolve(source_path)
        .map_err(|error| format!("--display-test-disk: {error}"))?;
    let system_identity = RebootPath::resolve(Path::new(system_path))
        .map_err(|error| format!("system disk: {error}"))?;
    if source_identity.aliases(&system_identity) {
        return Err("--display-test-disk aliases the system disk".to_owned());
    }

    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(source_path)
        .map_err(|error| format!("--display-test-disk: {error}"))?;
    let opened_meta = file
        .metadata()
        .map_err(|error| format!("--display-test-disk: {error}"))?;
    if !opened_meta.is_file() {
        return Err("--display-test-disk must be a regular file".to_owned());
    }
    use std::os::unix::fs::MetadataExt;
    if opened_meta.dev() != source_meta.dev() || opened_meta.ino() != source_meta.ino() {
        return Err("--display-test-disk changed while it was being opened".to_owned());
    }
    let system_meta = fs::metadata(system_path).map_err(|error| format!("system disk: {error}"))?;
    if opened_meta.dev() == system_meta.dev() && opened_meta.ino() == system_meta.ino() {
        return Err("--display-test-disk aliases the system disk".to_owned());
    }
    if opened_meta.len() == 0
        || opened_meta.len() > DISPLAY_TEST_DISK_MAX_BYTES
        || !opened_meta.len().is_multiple_of(512)
    {
        return Err(
            "--display-test-disk size must be 512-byte aligned and between 512 bytes and 64 MiB"
                .to_owned(),
        );
    }
    let expected_len = usize::try_from(opened_meta.len())
        .map_err(|_| "--display-test-disk size does not fit in host memory".to_owned())?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(expected_len)
        .map_err(|_| "could not allocate display test disk snapshot".to_owned())?;
    file.take(DISPLAY_TEST_DISK_MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("--display-test-disk: {error}"))?;
    if bytes.len() != expected_len || bytes.len() as u64 > DISPLAY_TEST_DISK_MAX_BYTES {
        return Err("--display-test-disk changed size while being captured".to_owned());
    }
    let actual_sha256 = sha256_hex(&bytes);
    if !actual_sha256.eq_ignore_ascii_case(expected_sha256) {
        return Err(format!(
            "--display-test-sha256 mismatch: expected {expected_sha256}, got {actual_sha256}"
        ));
    }
    Ok(bytes)
}

#[cfg(test)]
pub(crate) fn display_test_disk_args_valid(args: &[String]) -> bool {
    parse(args).is_ok()
}

fn parse(args: &[String]) -> Result<Options, String> {
    let (mut image, mut com1_out, mut budget) = (None, None, None);
    let mut vcpus = None;
    let mut parallel = false;
    let mut turbo_order = None;
    let mut fv_app = None;
    let mut nvram_reboot_out = None;
    let mut nvram_in = None;
    let mut nvram_out = None;
    let mut tpm_state_in = None;
    let mut tpm_state_out = None;
    let mut acpi_out = None;
    let mut framebuffer_out = None;
    let mut nvme_image = None;
    let mut display_test_disk = None;
    let mut display_test_sha256 = None;
    let mut display_test_pci = false;
    let mut display_pci = false;
    let mut disks: Vec<&String> = Vec::new();
    let mut data_disks: Vec<String> = Vec::new();
    let mut disk_write_cache = Vec::new();
    let mut tpm = false;
    let mut stop_on_sigterm = false;
    let mut stop_on_parent_exit = false;
    let mut com1_live: Option<String> = None;
    let mut idle_pacing: Option<IdlePacing> = None;
    let mut input_fd: Option<i32> = None;
    let mut frame_shm_fd: Option<i32> = None;
    let mut second_frame_shm_fd: Option<i32> = None;
    let mut usb_storage_fd: Option<i32> = None;
    let mut frame_interval_ms: Option<u64> = None;
    let mut xhci = false;
    let mut xhci_keys: Option<Vec<(u8, bool)>> = None;
    let mut scheduled_xhci: Vec<(u64, u8, bool)> = Vec::new();
    let mut schedule_segments = 0usize;
    let mut reboot_cycles = None;
    let mut reset_restarts = None;
    let mut reboot_kind = PlatformResetKind::Cold;
    let mut sample_rips = Vec::new();
    let mut stop_snapshot = None;
    let mut peeks = Vec::new();
    let mut phase_log = None;
    let mut framebuffer_dir = None;
    let mut framebuffer_every = None;
    let mut framebuffer_max_files = None;
    let mut framebuffer_max_bytes = None;
    let mut cpu_loop: Option<bool> = None;
    let mut mark_rip: Option<u64> = None;
    let mut page_fault_signature: Option<Vec<u8>> = None;
    let mut trace_calls: Vec<od_machine::CallTraceTarget> = Vec::new();
    let mut trace_system_table: Option<u64> = None;
    let mut op_histogram_out = None;
    let mut rip_hit_spec = None;
    let mut no_turbo = false;
    let mut lock_memory = false;
    let mut turbo_compat32 = false;
    let mut turbo_stats = false;
    let mut turbo_profile = false;
    let mut guest: Option<od_machine::UnifiedGuest> = None;
    let mut msr_windows_unknown_gp: Option<bool> = None;
    let mut ram_mib: Option<u64> = None;
    let mut nvme_pci = false;
    let mut nat_mac = None;
    let mut nvme_mdts: Option<u8> = None;
    let mut device_errors: Option<Option<u64>> = None;
    let mut cr0_log: Option<usize> = None;
    let mut tpm_log = false;
    let mut index = 0;
    while index < args.len() {
        let name = args[index].as_str();
        if name == "--parallel" && !parallel {
            parallel = true;
            index += 1;
            continue;
        }
        if name == "--stop-on-sigterm" && !stop_on_sigterm {
            stop_on_sigterm = true;
            index += 1;
            continue;
        }
        if name == "--stop-on-parent-exit" && !stop_on_parent_exit {
            stop_on_parent_exit = true;
            index += 1;
            continue;
        }
        if name == "--tpm" && !tpm {
            tpm = true;
            index += 1;
            continue;
        }
        if name == "--tpm-log" && !tpm_log {
            tpm_log = true;
            index += 1;
            continue;
        }
        if name == "--nvme-pci" && !nvme_pci {
            nvme_pci = true;
            index += 1;
            continue;
        }
        if name == "--display-test-pci" && !display_test_pci {
            display_test_pci = true;
            index += 1;
            continue;
        }
        if name == "--display-pci" && !display_pci {
            display_pci = true;
            index += 1;
            continue;
        }
        if name == "--xhci" && !xhci {
            xhci = true;
            index += 1;
            continue;
        }
        if name == "--no-turbo" && !no_turbo {
            no_turbo = true;
            index += 1;
            continue;
        }
        if name == "--lock-memory" && !lock_memory {
            lock_memory = true;
            index += 1;
            continue;
        }
        if name == "--turbo-compat32" && !turbo_compat32 {
            turbo_compat32 = true;
            index += 1;
            continue;
        }
        if name == "--turbo-stats" && !turbo_stats {
            turbo_stats = true;
            index += 1;
            continue;
        }
        if name == "--turbo-profile" && !turbo_profile {
            turbo_profile = true;
            index += 1;
            continue;
        }
        let value = args
            .get(index + 1)
            .ok_or_else(|| format!("missing value for {name}; usage: {USAGE}"))?;
        match name {
            "--vcpus" if vcpus.is_none() => {
                vcpus = Some(
                    value
                        .parse::<usize>()
                        .ok()
                        .filter(|n| (1..=4).contains(n))
                        .ok_or_else(|| format!("invalid --vcpus '{value}'; expected 1..=4"))?,
                );
            }
            "--turbo-order" if turbo_order.is_none() => {
                if value != "tso" {
                    return Err(format!("invalid --turbo-order '{value}'; expected tso"));
                }
                turbo_order = Some(od_machine::MemoryOrder::Tso);
            }
            "--image" if image.is_none() => image = Some(value.clone()),
            "--com1-out" if com1_out.is_none() => com1_out = Some(value.clone()),
            "--acpi-out" if acpi_out.is_none() => acpi_out = Some(value.clone()),
            "--nvme-image" if nvme_image.is_none() => nvme_image = Some(value.clone()),
            "--display-test-disk" if display_test_disk.is_none() => {
                display_test_disk = Some(value.clone())
            }
            "--display-test-sha256" if display_test_sha256.is_none() => {
                display_test_sha256 = Some(value.clone())
            }
            "--disk" => disks.push(value),
            "--disk-write-cache" if disk_write_cache.len() < 4 => {
                disk_write_cache.push(value.clone())
            }
            "--usb-storage-fd" if usb_storage_fd.is_none() => {
                usb_storage_fd = Some(
                    value
                        .parse::<i32>()
                        .ok()
                        .filter(|fd| *fd > 2)
                        .ok_or_else(|| "invalid --usb-storage-fd".to_owned())?,
                );
            }
            "--data-disk" if data_disks.len() < 3 => data_disks.push(value.clone()),
            "--input-fd" if input_fd.is_none() => {
                input_fd = Some(value.parse::<i32>().ok().filter(|fd| *fd > 2).ok_or_else(
                    || format!("invalid --input-fd '{value}'; expected a descriptor above 2"),
                )?);
            }
            "--com1-live" if com1_live.is_none() => com1_live = Some(value.clone()),
            "--idle-pacing" if idle_pacing.is_none() => {
                idle_pacing = Some(match value.as_str() {
                    "instant" => IdlePacing::Instant,
                    "realtime" => IdlePacing::Realtime,
                    other => {
                        return Err(format!(
                            "invalid --idle-pacing '{other}'; expected instant or realtime"
                        ));
                    }
                });
            }
            "--frame-shm-fd" if frame_shm_fd.is_none() => {
                frame_shm_fd = Some(value.parse::<i32>().ok().filter(|fd| *fd > 2).ok_or_else(
                    || format!("invalid --frame-shm-fd '{value}'; expected a descriptor above 2"),
                )?);
            }
            "--second-frame-shm-fd" if second_frame_shm_fd.is_none() => {
                second_frame_shm_fd = Some(value.parse::<i32>().ok().filter(|fd| *fd > 2).ok_or_else(
                    || format!("invalid --second-frame-shm-fd '{value}'; expected a descriptor above 2"),
                )?);
            }
            "--frame-interval-ms" if frame_interval_ms.is_none() => {
                frame_interval_ms = Some(
                    value
                        .parse::<u64>()
                        .ok()
                        .filter(|ms| (1..=60_000).contains(ms))
                        .ok_or_else(|| {
                            format!("invalid --frame-interval-ms '{value}'; expected 1..=60000")
                        })?,
                );
            }
            "--xhci-keys" if xhci_keys.is_none() => xhci_keys = Some(parse_xhci_keys(value)?),
            "--xhci-keys-at" if schedule_segments < 2 => {
                let (at, list) = value
                    .split_once(':')
                    .ok_or("--xhci-keys-at needs <retired>:<keys>")?;
                let start = at
                    .parse::<u64>()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or("invalid --xhci-keys-at retired count")?;
                let keys = parse_xhci_keys(list)?;
                if scheduled_xhci.len() + keys.len() > 512 {
                    return Err("too many scheduled xHCI edges".to_owned());
                }
                for (i, (usage, pressed)) in keys.into_iter().enumerate() {
                    let at = start
                        .checked_add(
                            (i as u64)
                                .checked_mul(XHCI_SCHEDULED_SPACING)
                                .ok_or("xHCI schedule overflow")?,
                        )
                        .ok_or("xHCI schedule overflow")?;
                    if scheduled_xhci.last().is_some_and(|(previous, _, _)| {
                        previous
                            .checked_add(XHCI_SCHEDULED_SPACING)
                            .is_none_or(|next| at < next)
                    }) {
                        return Err("xHCI schedules must be ordered and nonoverlapping".to_owned());
                    }
                    scheduled_xhci.push((at, usage, pressed));
                }
                schedule_segments += 1;
            }
            "--nvram-in" if nvram_in.is_none() => nvram_in = Some(value.clone()),
            "--nvram-out" if nvram_out.is_none() => nvram_out = Some(value.clone()),
            "--tpm-state-in" if tpm_state_in.is_none() => tpm_state_in = Some(value.clone()),
            "--tpm-state-out" if tpm_state_out.is_none() => tpm_state_out = Some(value.clone()),
            "--framebuffer-out" if framebuffer_out.is_none() => {
                framebuffer_out = Some(value.clone())
            }
            "--reset-restarts" if reset_restarts.is_none() => {
                // `unlimited` (an installed system resets as often as an update wants): the
                // largest limit; the per-boot artifacts of a run are then not bounded by it either.
                reset_restarts = Some(if value == "unlimited" {
                    u32::MAX
                } else {
                    value
                        .parse::<u32>()
                        .map_err(|_| format!("invalid --reset-restarts '{value}'"))?
                });
            }
            "--reboot-cycles" if reboot_cycles.is_none() => {
                reboot_cycles = Some(
                    value
                        .parse::<u64>()
                        .ok()
                        .filter(|cycles| *cycles > 0)
                        .ok_or_else(|| format!("invalid --reboot-cycles '{value}'"))?,
                );
            }
            "--reboot-kind" => {
                reboot_kind = match value.as_str() {
                    "cold" => PlatformResetKind::Cold,
                    "warm" => PlatformResetKind::Warm,
                    _ => {
                        return Err(format!(
                            "invalid --reboot-kind '{value}'; expected cold or warm"
                        ));
                    }
                };
            }
            "--nvram-reboot-out" if nvram_reboot_out.is_none() => {
                nvram_reboot_out = Some(value.clone())
            }
            "--guest" if guest.is_none() => {
                guest = Some(match value.as_str() {
                    "linux" => od_machine::UnifiedGuest::Linux,
                    "windows" => od_machine::UnifiedGuest::Windows,
                    _ => {
                        return Err(format!(
                            "invalid --guest '{value}'; expected linux or windows"
                        ));
                    }
                });
            }
            "--msr-unknown" if msr_windows_unknown_gp.is_none() => {
                msr_windows_unknown_gp = Some(match value.as_str() {
                    "gp" => true,
                    "stop" => false,
                    _ => {
                        return Err(format!(
                            "invalid --msr-unknown '{value}'; expected gp or stop"
                        ));
                    }
                });
            }
            "--nvme-mdts" if nvme_mdts.is_none() => {
                nvme_mdts = Some(
                    value
                        .parse::<u8>()
                        .ok()
                        .filter(|mdts| (1..=8).contains(mdts))
                        .ok_or_else(|| format!("invalid --nvme-mdts '{value}'; expected 1 to 8"))?,
                );
            }
            "--ram-mib" if ram_mib.is_none() => {
                ram_mib = Some(
                    value
                        .parse::<u64>()
                        .ok()
                        .filter(|mib| *mib > 0 && mib % 2 == 0)
                        .ok_or_else(|| {
                            format!("invalid --ram-mib '{value}'; expected an even number of MiB")
                        })?,
                );
            }
            "--budget" if budget.is_none() => {
                budget = Some(if value == "unlimited" {
                    UNLIMITED_BUDGET
                } else {
                    value
                        .parse::<u64>()
                        .map_err(|_| format!("invalid --budget '{value}'"))?
                });
            }
            "--fv-app" if fv_app.is_none() => {
                fv_app = Some(parse_app(value)?);
            }
            "--stop-snapshot" if stop_snapshot.is_none() => stop_snapshot = Some(value.clone()),
            "--peek" if peeks.len() < stop_snapshot::MAX_PEEKS => {
                peeks.push(stop_snapshot::parse_peek(value)?)
            }
            "--phase-log" if phase_log.is_none() => phase_log = Some(value.clone()),
            "--framebuffer-dir" if framebuffer_dir.is_none() => {
                framebuffer_dir = Some(value.clone())
            }
            "--framebuffer-every" if framebuffer_every.is_none() => {
                framebuffer_every = Some(parse_virtual_seconds(value)?);
            }
            "--framebuffer-max-files" if framebuffer_max_files.is_none() => {
                framebuffer_max_files = Some(parse_positive(name, value)?);
            }
            "--framebuffer-max-bytes" if framebuffer_max_bytes.is_none() => {
                framebuffer_max_bytes = Some(parse_positive(name, value)?);
            }
            "--nat-mac" if nat_mac.is_none() => {
                nat_mac = Some(
                    od_install::plan::parse_nat_mac(value)
                        .ok_or_else(|| "invalid --nat-mac".to_owned())?,
                );
            }
            "--cpu-loop" if cpu_loop.is_none() => match value.as_str() {
                "unified" => cpu_loop = Some(true),
                "firmware" => cpu_loop = Some(false),
                _ => {
                    return Err(format!(
                        "invalid --cpu-loop '{value}'; expected firmware or unified"
                    ));
                }
            },
            "--trace-system-table" if trace_system_table.is_none() => {
                let hex = value.strip_prefix("0x").unwrap_or(value);
                trace_system_table = Some(
                    u64::from_str_radix(hex, 16)
                        .map_err(|_| format!("invalid --trace-system-table '{value}'"))?,
                );
            }
            "--op-histogram-out" if op_histogram_out.is_none() => {
                op_histogram_out = Some(value.clone())
            }
            "--rip-hit-spec" if rip_hit_spec.is_none() => rip_hit_spec = Some(value.clone()),
            "--trace-call" if trace_calls.len() < MAX_TRACE_CALLS => {
                trace_calls.push(parse_trace_call(value)?)
            }
            "--device-errors" if device_errors.is_none() => {
                device_errors = Some(parse_device_errors(value)?)
            }
            "--cr0-log" if cr0_log.is_none() => {
                cr0_log = Some(
                    value
                        .parse::<usize>()
                        .ok()
                        .filter(|limit| (1..=CR0_LOG_MAX_LIMIT).contains(limit))
                        .ok_or_else(|| {
                            format!(
                                "invalid --cr0-log '{value}'; expected 1 to {CR0_LOG_MAX_LIMIT}"
                            )
                        })?,
                );
            }
            "--mark-rip" if mark_rip.is_none() => {
                let hex = value.strip_prefix("0x").unwrap_or(value);
                mark_rip = Some(
                    u64::from_str_radix(hex, 16)
                        .map_err(|_| format!("invalid --mark-rip '{value}'"))?,
                );
            }
            "--page-fault-signature" if page_fault_signature.is_none() => {
                page_fault_signature = Some(parse_page_fault_signature(value)?);
            }
            "--sample-rip" if sample_rips.len() < MAX_RIP_SAMPLES => {
                let hex = value.strip_prefix("0x").unwrap_or(value);
                let rip = u64::from_str_radix(hex, 16)
                    .map_err(|_| format!("invalid --sample-rip '{value}'"))?;
                sample_rips.push(rip);
            }
            other => {
                return Err(format!(
                    "unexpected or duplicate option {other}; usage: {USAGE}"
                ));
            }
        }
        index += 2;
    }
    let unified = cpu_loop == Some(true);
    if xhci_keys.is_some() && !xhci {
        return Err("--xhci-keys requires --xhci".to_owned());
    }
    if input_fd.is_some() && !xhci {
        return Err("--input-fd requires --xhci".to_owned());
    }
    if input_fd.is_some() && (xhci_keys.is_some() || !scheduled_xhci.is_empty()) {
        return Err("--input-fd cannot be combined with --xhci-keys or --xhci-keys-at".to_owned());
    }
    // The multi-vCPU Windows loops serve the controller themselves (between quanta, on BAR0 writes,
    // while idle), so an installed system keeps its xHCI with no input source behind it; the other
    // unified boards only have the diagnostic schedule to feed the controller. `--xhci-keys` types
    // only in the firmware loop, so in the unified loop it stays refused: its keys would be lost.
    let controller_alone_ok = guest == Some(od_machine::UnifiedGuest::Windows)
        && vcpus.is_some_and(|count| (2..=4).contains(&count))
        && xhci_keys.is_none();
    if unified && xhci && scheduled_xhci.is_empty() && input_fd.is_none() && !controller_alone_ok {
        return Err(
            "--xhci with --cpu-loop unified requires feature-gated scheduled input".to_owned(),
        );
    }
    if unified {
        // The unified loop has no per-instruction RIP observer, and the reboot paths run the
        // firmware profile loop; refuse rather than run another loop or ignore the option.
        if !sample_rips.is_empty() {
            return Err("--cpu-loop unified does not support --sample-rip".to_owned());
        }
        if reboot_cycles.is_some() || nvram_reboot_out.is_some() {
            return Err(
                "--cpu-loop unified does not combine with --reboot-cycles or --nvram-reboot-out"
                    .to_owned(),
            );
        }
    }
    if !peeks.is_empty() && stop_snapshot.is_none() {
        return Err("--peek requires --stop-snapshot".to_owned());
    }
    if mark_rip.is_some() && !unified {
        return Err("--mark-rip requires --cpu-loop unified".to_owned());
    }
    if !trace_calls.is_empty() && !unified {
        return Err("--trace-call requires --cpu-loop unified".to_owned());
    }
    if op_histogram_out.is_some() && !unified {
        return Err("--op-histogram-out requires --cpu-loop unified".to_owned());
    }
    if rip_hit_spec.is_some()
        && (reset_restarts.is_some() || reboot_cycles.is_some() || nvram_reboot_out.is_some())
    {
        return Err(
            "--rip-hit-spec does not combine with reset/reboot modes (one sidecar is written once)"
                .to_owned(),
        );
    }
    if rip_hit_spec.is_some()
        && (!unified
            || guest != Some(od_machine::UnifiedGuest::Windows)
            || !parallel
            || !(2..=4).contains(&vcpus.unwrap_or(1))
            || no_turbo)
    {
        return Err(
            "--rip-hit-spec requires unified parallel Windows with 2..=4 vCPUs and Turbo enabled"
                .to_owned(),
        );
    }
    if no_turbo && !unified {
        return Err("--no-turbo requires --cpu-loop unified".to_owned());
    }
    if turbo_compat32 && (!unified || guest != Some(od_machine::UnifiedGuest::Windows) || no_turbo)
    {
        return Err(
            "--turbo-compat32 requires --cpu-loop unified --guest windows with turbo enabled"
                .to_owned(),
        );
    }
    if turbo_stats && !unified {
        return Err("--turbo-stats requires --cpu-loop unified".to_owned());
    }
    if turbo_profile && !unified {
        return Err("--turbo-profile requires --cpu-loop unified".to_owned());
    }
    let device_error_limit = device_errors.flatten();
    if device_error_limit.is_some() && !unified {
        return Err("--device-errors log requires --cpu-loop unified".to_owned());
    }
    if cr0_log.is_some() && !unified {
        return Err("--cr0-log requires --cpu-loop unified".to_owned());
    }
    if tpm_log && !tpm {
        return Err("--tpm-log requires --tpm".to_owned());
    }
    // The stop is polled at the quantum boundaries of the multi-vCPU Windows loops (interleaved
    // and parallel), where a running guest always has them (timer ticks); the single-vCPU unified
    // loop has no boundary while nothing but the budget bounds a quantum, so it is refused.
    if stop_on_sigterm
        && (!unified
            || guest != Some(od_machine::UnifiedGuest::Windows)
            || !matches!(vcpus, Some(2..=4)))
    {
        return Err(
            "--stop-on-sigterm requires --cpu-loop unified --guest windows --vcpus 2..=4"
                .to_owned(),
        );
    }
    if idle_pacing == Some(IdlePacing::Realtime)
        && (!unified
            || guest != Some(od_machine::UnifiedGuest::Windows)
            || !matches!(vcpus, Some(2..=4)))
    {
        return Err(
            "--idle-pacing requires --cpu-loop unified --guest windows --vcpus 2..=4".to_owned(),
        );
    }
    if idle_pacing == Some(IdlePacing::Realtime) && !stop_on_sigterm {
        // A realtime idle wait has no way out but a host stop or a guest shutdown.
        return Err("--idle-pacing realtime requires --stop-on-sigterm".to_owned());
    }
    if stop_on_parent_exit && !stop_on_sigterm {
        return Err("--stop-on-parent-exit requires --stop-on-sigterm".to_owned());
    }
    if (tpm_state_in.is_some() || tpm_state_out.is_some()) && !tpm {
        return Err("--tpm-state-in and --tpm-state-out require --tpm".to_owned());
    }
    if (tpm_state_in.is_some() || tpm_state_out.is_some())
        && (reboot_cycles.is_some() || nvram_reboot_out.is_some())
    {
        return Err("TPM state handoff does not support legacy reboot modes".to_owned());
    }
    if reboot_cycles.is_some() {
        if fv_app != Some(FirmwareFvApp::Reboot) {
            return Err("--reboot-cycles requires --fv-app reboot".to_owned());
        }
        if nvram_reboot_out.is_some()
            || nvram_in.is_some()
            || nvram_out.is_some()
            || nvme_image.is_some()
            || !sample_rips.is_empty()
        {
            return Err(
                "--reboot-cycles does not combine with the NVRAM, NVMe and sample options"
                    .to_owned(),
            );
        }
    }
    if acpi_out.is_some() && fv_app != Some(FirmwareFvApp::Acpi) && !unified {
        return Err("--acpi-out requires --fv-app acpi or --cpu-loop unified".to_owned());
    }
    if framebuffer_out.is_some() && fv_app != Some(FirmwareFvApp::Gop) && !unified {
        return Err("--framebuffer-out requires --fv-app gop or --cpu-loop unified".to_owned());
    }
    let storage_app = match fv_app {
        Some(FirmwareFvApp::Blk) => Some("blk"),
        Some(FirmwareFvApp::Fs) => Some("fs"),
        _ => None,
    };
    let (first_disks, rest_disks) = if cfg!(feature = "s8-20-nvme-fixture") && disks.len() > 1 {
        if disks.len() > 3 {
            return Err("at most three --disk options".to_owned());
        }
        disks.split_at(1)
    } else {
        (disks.as_slice(), &[][..])
    };
    let mut extra_disks: Vec<(String, bool)> = rest_disks
        .iter()
        .map(|disk| parse_disks(&[*disk]).map(|value| value.expect("one disk")))
        .collect::<Result<_, _>>()?;
    if !data_disks.is_empty() {
        if !cfg!(feature = "s8-20-nvme-fixture") {
            return Err("--data-disk requires the multi-NVMe feature".to_owned());
        }
        if disks.len() != 1 || nvme_image.is_some() {
            return Err("--data-disk requires exactly one system --disk".to_owned());
        }
        for (i, path) in data_disks.iter().enumerate() {
            let p = Path::new(path);
            if !p.is_absolute()
                || p.file_name()
                    .and_then(|n| n.to_str())
                    .is_none_or(|n| !od_install::plan::valid_data_disk_name(n))
                || data_disks[..i].contains(path)
                || path.contains(',')
            {
                return Err("invalid or duplicate --data-disk".to_owned());
            }
            extra_disks.push((path.clone(), false));
        }
    }
    let (disk, disk_read_only) = match parse_disks(first_disks)? {
        Some((path, read_only)) => (Some(path), read_only),
        None => (None, false),
    };
    let display_test_enabled = display_test_disk.is_some() || display_test_sha256.is_some();
    if display_test_pci && !display_test_enabled {
        return Err(
            "--display-test-pci requires --display-test-disk and --display-test-sha256".to_owned(),
        );
    }
    if display_pci && display_test_pci {
        return Err("--display-pci and --display-test-pci are mutually exclusive".to_owned());
    }
    if display_test_enabled {
        let path = display_test_disk.as_deref().ok_or_else(|| {
            "--display-test-disk and --display-test-sha256 must be used together".to_owned()
        })?;
        let digest = display_test_sha256.as_deref().ok_or_else(|| {
            "--display-test-disk and --display-test-sha256 must be used together".to_owned()
        })?;
        if !valid_sha256(digest) {
            return Err("--display-test-sha256 must be 64 hexadecimal digits".to_owned());
        }
        if !cfg!(feature = "s8-20-nvme-fixture")
            || !unified
            || guest != Some(od_machine::UnifiedGuest::Windows)
            || !nvme_pci
            || !matches!(vcpus, Some(2 | 4))
            || disk.is_none()
            || disk_read_only
            || disks.len() != 1
            || nvme_image.is_some()
            || !extra_disks.is_empty()
            || !data_disks.is_empty()
            || reboot_cycles.is_some()
            || nvram_reboot_out.is_some()
            || (display_test_pci && (!no_turbo || parallel))
        {
            return Err("display test disk requires the installed S8-20 unified Windows profile with one writable system disk, --nvme-pci, 2 or 4 vCPUs, and no extra disk or reboot mode; --display-test-pci also requires --no-turbo and forbids --parallel".to_owned());
        }
        let system = Path::new(disk.as_deref().expect("checked above"));
        if !system.is_absolute()
            || system.file_name().and_then(|name| name.to_str()) != Some("system.raw")
        {
            return Err("display test disk requires one absolute system.raw boot disk".to_owned());
        }
        if !Path::new(path).is_absolute() || path.contains(',') {
            return Err("--display-test-disk must be an absolute path without a comma".to_owned());
        }
    }
    if display_pci {
        if !cfg!(feature = "s8-20-nvme-fixture")
            || !unified
            || guest != Some(od_machine::UnifiedGuest::Windows)
            || !nvme_pci
            || !matches!(vcpus, Some(2 | 4))
            || disk.is_none()
            || disk_read_only
            || nvme_image.is_some()
            || disks.len() != 1
            || !parallel
            || no_turbo
            || !xhci
            || data_disks.len() + (if display_test_enabled { 2 } else { 1 }) > 4
            || reboot_cycles.is_some()
            || nvram_reboot_out.is_some()
        {
            return Err("--display-pci requires the installed S8-20 unified Windows profile, one writable system.raw disk, --nvme-pci, 2 or 4 vCPUs, --parallel with Turbo, up to four PCI NVMe namespaces, and no reboot mode".to_owned());
        }
        let system = Path::new(disk.as_deref().expect("checked above"));
        if !system.is_absolute()
            || system.file_name().and_then(|name| name.to_str()) != Some("system.raw")
        {
            return Err("--display-pci requires one absolute system.raw boot disk".to_owned());
        }
    }
    if !data_disks.is_empty() {
        let system = disk
            .as_deref()
            .map(Path::new)
            .ok_or_else(|| "missing system disk".to_owned())?;
        if disk_read_only
            || !system.is_absolute()
            || system.file_name().and_then(|n| n.to_str()) != Some("system.raw")
            || data_disks
                .iter()
                .any(|path| Path::new(path).parent() != system.parent())
        {
            return Err(
                "--data-disk requires a writable system.raw in the same disks directory".to_owned(),
            );
        }
    }
    if !disk_write_cache.is_empty() && (reboot_cycles.is_some() || nvram_reboot_out.is_some()) {
        return Err("--disk-write-cache does not support legacy reboot modes".to_owned());
    }
    let mut cache_ordinals = Vec::new();
    for path in &disk_write_cache {
        let matches: Vec<_> = disk
            .iter()
            .map(|p| (p, disk_read_only))
            .chain(extra_disks.iter().map(|(p, ro)| (p, *ro)))
            .enumerate()
            .filter(|(_, (p, _))| *p == path)
            .collect();
        if matches.len() != 1 || matches[0].1.1 || cache_ordinals.contains(&matches[0].0) {
            return Err("each --disk-write-cache must name one distinct writable disk".to_owned());
        }
        cache_ordinals.push(matches[0].0);
    }
    cache_ordinals.sort_unstable();
    let disk_write_cache = cache_ordinals;
    if disk.is_some() && nvme_image.is_some() {
        return Err("--disk and --nvme-image are mutually exclusive".to_owned());
    }
    if let Some(app) = storage_app
        && nvme_image.is_none()
        && disk.is_none()
    {
        return Err(format!("--fv-app {app} requires --nvme-image or --disk"));
    }
    let image = image.ok_or_else(|| format!("--image is required; usage: {USAGE}"))?;
    let com1_out = com1_out.ok_or_else(|| format!("--com1-out is required; usage: {USAGE}"))?;
    let framebuffer = match (framebuffer_dir, framebuffer_every) {
        (Some(dir), Some(every_ns)) => Some(FramebufferDumps {
            dir,
            every_ns,
            max_files: framebuffer_max_files.unwrap_or(DEFAULT_MAX_FILES),
            max_bytes: framebuffer_max_bytes.unwrap_or(DEFAULT_MAX_BYTES),
        }),
        (None, None) if framebuffer_max_files.is_none() && framebuffer_max_bytes.is_none() => None,
        _ => {
            return Err(
                "--framebuffer-every and --framebuffer-dir go together, and the \
                 --framebuffer-max-* limits need them"
                    .to_owned(),
            );
        }
    };
    if (stop_snapshot.is_some() || phase_log.is_some() || framebuffer.is_some())
        && !sample_rips.is_empty()
    {
        return Err(
            "--sample-rip cannot be combined with --stop-snapshot, --phase-log or --framebuffer-*"
                .to_owned(),
        );
    }
    // Both loops feed the journal at quantum boundaries. xHCI key playback and reboot cycles
    // still cannot be combined with it because those paths do not feed the journal.
    let journal_requested = phase_log.is_some() || framebuffer.is_some();
    if xhci_keys.is_some() && journal_requested {
        return Err(
            "--xhci-keys cannot be combined with --phase-log or --framebuffer-* (the journal loop \
             does not feed the xHCI key watch)"
                .to_owned(),
        );
    }
    if reboot_cycles.is_some() && (stop_snapshot.is_some() || journal_requested) {
        return Err(
            "--reboot-cycles cannot be combined with --stop-snapshot, --phase-log or --framebuffer-* \
             (the cycles run no diagnostics)"
                .to_owned(),
        );
    }
    if nvram_reboot_out.is_some()
        && (stop_snapshot.is_some() || phase_log.is_some() || framebuffer.is_some())
    {
        return Err(
            "--stop-snapshot, --phase-log and --framebuffer-* describe one boot and cannot be \
             combined with --nvram-reboot-out (restarts are S8-23)"
                .to_owned(),
        );
    }
    if let Some(reboot_out) = &nvram_reboot_out {
        if !sample_rips.is_empty() {
            return Err("--sample-rip requires a single boot".to_owned());
        }
        if fv_app != Some(FirmwareFvApp::Vars) {
            return Err("--nvram-reboot-out requires --fv-app vars".to_owned());
        }
        if reboot_out == &com1_out || reboot_out == &image || com1_out == image {
            return Err("the image and both COM1 output paths must be distinct".to_owned());
        }
    }
    if nvme_mdts.is_some() && disk.is_none() && nvme_image.is_none() {
        return Err("--nvme-mdts requires --nvme-image or --disk".to_owned());
    }
    if nat_mac.is_some()
        && (!cfg!(all(target_os = "macos", target_arch = "aarch64"))
            || !unified
            || guest != Some(od_machine::UnifiedGuest::Windows)
            || !nvme_pci
            || !matches!(vcpus, Some(2 | 4)))
    {
        return Err(
            "--nat-mac requires macOS arm64 unified Windows, --nvme-pci and --vcpus 2 or 4"
                .to_owned(),
        );
    }
    if nvme_pci && !(unified && (disk.is_some() || nvme_image.is_some())) {
        return Err("--nvme-pci requires --cpu-loop unified and --nvme-image or --disk".to_owned());
    }
    if guest.is_some() && !unified {
        return Err("--guest requires --cpu-loop unified".to_owned());
    }
    if msr_windows_unknown_gp.is_some() {
        if !unified {
            return Err("--msr-unknown requires --cpu-loop unified".to_owned());
        }
        if guest != Some(od_machine::UnifiedGuest::Windows) {
            return Err(
                "--msr-unknown requires --guest windows: the MSR file belongs to the Windows CPU profile"
                    .to_owned(),
            );
        }
    }
    let vcpus = vcpus.unwrap_or(1);
    if !scheduled_xhci.is_empty()
        && (!cfg!(feature = "s8-20-nvme-fixture")
            || !xhci
            || !unified
            || guest != Some(od_machine::UnifiedGuest::Windows)
            || vcpus != 1
            || !nvme_pci
            || extra_disks.len() != 2
            || parallel
            || reset_restarts.is_some()
            || xhci_keys.is_some())
    {
        return Err("scheduled xHCI input needs feature-gated three-disk unified Windows 1-vCPU PCI, without parallel, reset, or legacy keys".to_owned());
    }
    let parallel_candidate = is_parallel_candidate(parallel, vcpus, extra_disks.len());
    if !extra_disks.is_empty()
        && (!unified
            || guest != Some(od_machine::UnifiedGuest::Windows)
            || !(1..=4).contains(&vcpus)
            || !nvme_pci
            || (parallel && (!parallel_candidate || vcpus < 2))
            || nvram_reboot_out.is_some()
            || reboot_cycles.is_some())
    {
        return Err(
            "multiple --disk requires S8-20 fixture unified Windows with --nvme-pci and 1..=4 interleaved or 2..=4 parallel vCPUs (a disk set of the install route: [target], [media, target] or [media, target, payload])".to_owned(),
        );
    }
    let turbo_order = turbo_order.unwrap_or(if parallel {
        od_machine::MemoryOrder::Tso
    } else {
        od_machine::MemoryOrder::default()
    });
    if reset_restarts.is_some()
        && (!unified
            || guest != Some(od_machine::UnifiedGuest::Windows)
            || !(2..=4).contains(&vcpus)
            || (parallel && !parallel_candidate)
            || nvram_reboot_out.is_some()
            || reboot_cycles.is_some()
            || nvme_image.is_some()
            || op_histogram_out.is_some()
            || cr0_log.is_some()
            || device_error_limit.is_some()
            || mark_rip.is_some()
            || !trace_calls.is_empty()
            || trace_system_table.is_some())
    {
        return Err("--reset-restarts requires unified Windows with 2..=4 interleaved vCPUs and excludes volatile media and unsupported per-boot diagnostics".to_owned());
    }
    if parallel && (vcpus < 2 || !unified || guest != Some(od_machine::UnifiedGuest::Windows)) {
        return Err(
            "--parallel requires --vcpus > 1 --cpu-loop unified --guest windows".to_owned(),
        );
    }
    if page_fault_signature.is_some()
        && (!parallel
            || no_turbo
            || mark_rip.is_some()
            || !trace_calls.is_empty()
            || trace_system_table.is_some()
            || op_histogram_out.is_some()
            || phase_log.is_some()
            || framebuffer.is_some()
            || frame_shm_fd.is_some()
            || second_frame_shm_fd.is_some()
            || stop_on_sigterm
            || stop_on_parent_exit
            || input_fd.is_some()
            || idle_pacing == Some(IdlePacing::Realtime)
            || xhci
            || !scheduled_xhci.is_empty())
    {
        return Err("--page-fault-signature requires parallel unified Turbo Windows and excludes host-stop, input, realtime, xHCI and other run diagnostics".to_owned());
    }
    if parallel && turbo_order != od_machine::MemoryOrder::Tso {
        return Err("--parallel requires --turbo-order tso".to_owned());
    }
    if parallel && (cr0_log.is_some() || (phase_log.is_some() && !parallel_candidate)) {
        return Err("--parallel does not support --cr0-log or --phase-log".to_owned());
    }
    if usb_storage_fd.is_some()
        && (!cfg!(all(target_os = "macos", target_arch = "aarch64"))
            || !unified
            || guest != Some(od_machine::UnifiedGuest::Windows)
            || !matches!(vcpus, 2 | 4)
            || !xhci)
    {
        return Err(
            "--usb-storage-fd requires macOS arm64 unified Windows with xHCI and 2 or 4 vCPUs"
                .to_owned(),
        );
    }
    if usb_storage_fd.is_some()
        && (usb_storage_fd == input_fd
            || usb_storage_fd == frame_shm_fd
            || usb_storage_fd == second_frame_shm_fd)
    {
        return Err("--usb-storage-fd conflicts with another channel".to_owned());
    }
    if input_fd.is_some() && input_fd == frame_shm_fd {
        return Err("--input-fd and --frame-shm-fd name the same descriptor".to_owned());
    }
    if second_frame_shm_fd.is_some()
        && (second_frame_shm_fd == input_fd
            || second_frame_shm_fd == frame_shm_fd
            || second_frame_shm_fd == usb_storage_fd
            || !display_test_pci
            || frame_shm_fd.is_none()
            || input_fd.is_none()
            || parallel
            || !no_turbo
            || !matches!(vcpus, 2 | 4))
    {
        return Err("--second-frame-shm-fd requires display-test PCI, interleaved two/four-vCPU execution, --input-fd and --frame-shm-fd".to_owned());
    }
    if input_fd.is_some() {
        if !cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            return Err("--input-fd needs macOS on arm64".to_owned());
        }
        if !unified || guest != Some(od_machine::UnifiedGuest::Windows) || !(2..=4).contains(&vcpus)
        {
            return Err(
                "--input-fd requires --cpu-loop unified --guest windows --vcpus 2..=4".to_owned(),
            );
        }
    }
    if frame_interval_ms.is_some() && frame_shm_fd.is_none() {
        return Err("--frame-interval-ms requires --frame-shm-fd".to_owned());
    }
    if frame_shm_fd.is_some() {
        if !unified || guest != Some(od_machine::UnifiedGuest::Windows) || !(2..=4).contains(&vcpus)
        {
            return Err(
                "--frame-shm-fd requires --cpu-loop unified --guest windows --vcpus 2..=4"
                    .to_owned(),
            );
        }
    }
    if parallel && framebuffer.is_some() && (input_fd.is_some() || frame_shm_fd.is_some()) {
        // The parallel loop polls the channels at the period of its frame observer, which with
        // frame dumps is the dump period.
        return Err("--input-fd and --frame-shm-fd with --parallel cannot be combined with --framebuffer-every".to_owned());
    }
    if turbo_order == od_machine::MemoryOrder::Tso && vcpus != 1 && !parallel {
        return Err("--turbo-order tso requires --vcpus 1".to_owned());
    }
    if turbo_order == od_machine::MemoryOrder::Tso && !unified {
        return Err("--turbo-order tso requires --cpu-loop unified".to_owned());
    }
    if vcpus > 1 && (!unified || guest != Some(od_machine::UnifiedGuest::Windows)) {
        return Err("--vcpus > 1 requires --cpu-loop unified --guest windows".to_owned());
    }
    let options = Options {
        image,
        vcpus,
        parallel,
        lock_memory,
        turbo_order,
        guest: guest.unwrap_or_default(),
        msr_windows_unknown_gp: msr_windows_unknown_gp.unwrap_or(false),
        ram_mib,
        nvme_pci,
        nat_mac,
        nvme_mdts,
        com1_out,
        budget: budget.ok_or_else(|| format!("--budget is required; usage: {USAGE}"))?,
        stop_on_sigterm,
        stop_on_parent_exit,
        com1_live,
        idle_pacing: idle_pacing.unwrap_or_default(),
        fv_app,
        nvram_reboot_out,
        nvram_in,
        nvram_out,
        tpm_state_in,
        tpm_state_out,
        acpi_out,
        framebuffer_out,
        nvme_image,
        disk,
        display_test_disk,
        display_test_sha256,
        display_test_pci,
        display_pci,
        disk_read_only,
        display_test_snapshot: None,
        extra_disks,
        data_disks,
        disk_write_cache,
        tpm,
        tpm_log,
        xhci,
        xhci_keys: xhci_keys.unwrap_or_default(),
        scheduled_xhci,
        input_fd,
        frame_shm_fd,
        second_frame_shm_fd,
        usb_storage_fd,
        frame_interval: frame_interval_ms.map_or(
            crate::frame_channel::DEFAULT_INTERVAL,
            std::time::Duration::from_millis,
        ),
        reboot_cycles,
        reset_restarts,
        reboot_kind,
        sample_rips,
        stop_snapshot,
        peeks,
        phase_log,
        framebuffer,
        unified,
        mark_rip,
        page_fault_signature,
        trace_calls,
        trace_system_table,
        op_histogram_out,
        rip_hit_spec,
        no_turbo,
        turbo_compat32,
        turbo_stats,
        turbo_profile,
        device_error_limit,
        cr0_log,
    };
    // `--msr-unknown gp` reaches only the plain unified run: the hook and the frame observer
    // entry points keep the Windows default. Refuse the combination here, before `run` creates
    // the journal or any other output file.
    if options.msr_windows_unknown_gp {
        let journal = journal_config(&options);
        let frame_journal = journal
            .as_ref()
            .is_some_and(|config| config.frames.is_some());
        let channels =
            options.stop_on_sigterm || options.input_fd.is_some() || options.frame_shm_fd.is_some();
        let hook_or_observer = (options.parallel && channels)
            || frame_journal
            || (!options.parallel
                && (journal.is_some() || !options.scheduled_xhci.is_empty() || channels));
        if hook_or_observer {
            return Err(
                "--msr-unknown gp is not supported with the diagnostic hook or frame observer of this run"
                    .to_owned(),
            );
        }
    }
    Ok(options)
}

/// `--device-errors stop|log|log:<n>`: `None` for stop, the limit for log.
fn parse_device_errors(value: &str) -> Result<Option<u64>, String> {
    let invalid = || {
        format!(
            "invalid --device-errors '{value}'; expected stop, log or log:<n> \
             (n from 1 to {DEVICE_ERROR_LOG_MAX_LIMIT})"
        )
    };
    match value {
        "stop" => Ok(None),
        "log" => Ok(Some(DEVICE_ERROR_LOG_DEFAULT_LIMIT)),
        _ => {
            let limit = value
                .strip_prefix("log:")
                .filter(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|digits| digits.parse::<u64>().ok())
                .filter(|limit| (1..=DEVICE_ERROR_LOG_MAX_LIMIT).contains(limit))
                .ok_or_else(invalid)?;
            Ok(Some(limit))
        }
    }
}

/// S7-32: every report of a `--device-errors log` run (also a failed one) says that the run is a
/// diagnostic and carries the log; a `stop` run (`limit` = `None`) gets neither field.
fn mark_device_error_diagnostic(
    value: &mut Value,
    board: &LoadedFirmwareBoard,
    limit: Option<u64>,
    tpm_log: bool,
) {
    // S7-32 slice W: the CRB command log (`--tpm-log`) goes into every report of the run; an
    // observation like `cr0_writes`, not a diagnostic mode.
    if tpm_log && let Some(log) = board.tpm_command_log() {
        value["tpm_log"] = tpm_log_report(&log);
    }
    // S7-32 slice R: the journal of `MOV CR0` (`--cr0-log`) goes into every report of the run as
    // well; it is an observation, not a diagnostic mode, so it adds no `diagnostic_run`.
    if let Some(journal) = board.cr0_journal() {
        value["cr0_writes"] = cr0_journal_report(board, journal);
    }
    // S7-32 slice T: the MSR accesses refused with #GP(0) because the virtual CPU lacks the MSR
    // (Windows unified runs install the journal); an observation, not a diagnostic mode.
    if let Some(journal) = board.bus().msr_gp_journal() {
        value["msr_gp"] = msr_gp_journal_report(board, journal);
    }
    if limit.is_some() {
        value["diagnostic_run"] = json!(true);
        value["device_errors"] = device_errors_report(board);
    }
}

/// The `tpm_log` field of a `--tpm-log` run: the commands in the order the guest started them,
/// codes in hexadecimal, `command` null when the CRB had no complete header; then the register
/// access counters (ISSUE-738) in the order of their first access.
fn tpm_log_report(log: &od_machine::TpmCommandLog) -> Value {
    let code = |value: u32| format!("0x{value:08x}");
    let entries: Vec<Value> = log
        .entries()
        .iter()
        .map(|entry| {
            json!({
                "virtual_ns": entry.virtual_ns,
                "command": entry.command_code.map(code),
                "response": code(entry.response_code),
            })
        })
        .collect();
    let accesses: Vec<Value> = log
        .register_accesses()
        .iter()
        .map(|access| {
            json!({
                "locality": access.locality,
                "offset": format!("0x{:03x}", access.offset),
                "op": if access.write { "write" } else { "read" },
                "count": access.count,
                "first_ns": access.first_ns,
                "last_ns": access.last_ns,
            })
        })
        .collect();
    json!({
        "limit": od_machine::TPM_COMMAND_LOG_ENTRIES,
        "count": log.count(),
        "entries": entries,
        "register_accesses": accesses,
    })
}

/// The `msr_gp` field of a Windows unified run: the `RDMSR`/`WRMSR` the set answered with #GP(0)
/// because the virtual CPU lacks the MSR (ADR-0013, addendum «срез T»), each RIP with its image.
fn msr_gp_journal_report(board: &LoadedFirmwareBoard, journal: &od_machine::MsrGpJournal) -> Value {
    let entries: Vec<Value> = journal
        .entries()
        .iter()
        .map(|entry| {
            let memory = BoardMemory {
                board,
                vcpu: entry.vcpu,
            };
            let mut value = json!({
                "index": format!("{:#x}", entry.index),
                "op": if entry.write { "wrmsr" } else { "rdmsr" },
                "rip": format!("0x{:016x}", entry.rip),
                "module": stop_snapshot::module_json(&memory, entry.rip),
                "cpl": entry.cpl,
                "retired": entry.retired,
            });
            if board.vcpu_count() > 1 {
                value["vcpu"] = json!(entry.vcpu);
            }
            value
        })
        .collect();
    json!({"limit": journal.limit(), "count": journal.count(), "entries": entries})
}

/// The `cr0_writes` field of a `--cr0-log` run: the journaled `MOV CR0` in order, each RIP with the
/// image that covers it at the end of the run (as the stop snapshot finds it; an INIT section the
/// guest freed since may not translate any more: then `module` holds the reason).
fn cr0_journal_report(board: &LoadedFirmwareBoard, journal: &od_machine::Cr0Journal) -> Value {
    let hex = |value: u64| format!("0x{value:016x}");
    let entries: Vec<Value> = journal
        .entries()
        .iter()
        .map(|entry| {
            let memory = BoardMemory {
                board,
                vcpu: entry.vcpu,
            };
            let mut value = json!({
                "rip": hex(entry.rip),
                "module": stop_snapshot::module_json(&memory, entry.rip),
                "cpl": entry.cpl,
                "old_cr0": hex(entry.old),
                "rax": hex(entry.rax),
                "rcx": hex(entry.rcx),
                "rdi": hex(entry.rdi),
                "retired": entry.retired,
                "exceptions_delivered": entry.exceptions_delivered,
                "interrupts_delivered": entry.interrupts_delivered,
            });
            if board.vcpu_count() > 1 {
                value["vcpu"] = json!(entry.vcpu);
            }
            match entry.outcome {
                od_machine::Cr0WriteOutcome::Changed { new } => {
                    value["outcome"] = json!("changed");
                    value["new_cr0"] = json!(hex(new));
                }
                od_machine::Cr0WriteOutcome::Fault { vector, error_code } => {
                    value["outcome"] = json!("fault");
                    value["vector"] = json!(vector);
                    value["error_code"] = json!(error_code);
                }
                od_machine::Cr0WriteOutcome::Unsupported { opcode } => {
                    value["outcome"] = json!("unsupported");
                    value["opcode"] = json!(opcode);
                }
            }
            value
        })
        .collect();
    json!({
        "limit": journal.limit(),
        "count": journal.count(),
        "entries": entries,
    })
}

/// The `device_errors` field of a `--device-errors log` run: the groups of absorbed accesses in
/// the order of their first access. The run is a diagnostic, and the field says so.
fn device_errors_report(board: &LoadedFirmwareBoard) -> Value {
    let Some(log) = board.bus().device_error_log() else {
        return Value::Null;
    };
    let report = log.report();
    let hex = |value: u64| format!("0x{value:x}");
    json!({
        "mode": "log",
        "diagnostic": true,
        "compatibility_result": false,
        "note": "refused guest device accesses were completed as an open bus (writes dropped, \
                 reads all ones) and the run went on; from the first absorbed access the guest \
                 may behave differently than on real hardware",
        "event_limit": report.event_limit,
        "group_limit": report.group_limit,
        "events": report.events,
        "stopped": report.stopped.map(|stop| match stop {
            od_machine::DeviceErrorLogStop::EventLimit => "event_limit",
            od_machine::DeviceErrorLogStop::GroupLimit => "group_limit",
        }),
        "groups": report.groups.iter().map(|group| { let mut value = json!({
            "space": match group.key.space {
                od_machine::IoSpace::Pio => "pio",
                od_machine::IoSpace::Mmio => "mmio",
            },
            "device_index": group.key.device_index,
            "region_base": group.region_base.map(hex),
            "address": hex(group.key.address),
            "direction": match group.key.direction {
                od_machine::DeviceErrorDirection::Read => "read",
                od_machine::DeviceErrorDirection::Write => "write",
            },
            "width": group.key.width.bytes(),
            "kind": match &group.key.kind {
                od_machine::DeviceErrorKind::Device(error) => format!("{error:?}"),
                od_machine::DeviceErrorKind::UnmappedPort => "UnmappedPort".to_owned(),
                od_machine::DeviceErrorKind::CrossesRegion => "CrossesRegion".to_owned(),
                od_machine::DeviceErrorKind::SuppressedAfterAbsorbedRead => {
                    "SuppressedAfterAbsorbedRead".to_owned()
                }
            },
            "count": group.count,
            "first_retired": group.first_retired,
            "last_retired": group.last_retired,
            "first_rip": hex(group.first_rip),
            "first_cpl": group.first_cpl,
            "first_value": group.first_value.map(hex),
        }); if board.vcpu_count() > 1 { value["vcpu"] = json!(group.vcpu); } value }).collect::<Vec<_>>(),
    })
}

/// PERF-20: writes the histogram of retired operations as JSON and returns its summary for the
/// run report. The keys come by descending count with their share and the running share; the
/// totals by CPL are given apart; `sum_equals_retired` says whether the counted instructions are
/// those the run retired. A count of executions, not a profile of time.
fn write_op_histogram(
    path: &str,
    histogram: &od_machine::OpHistogramReport,
    retired: u64,
) -> Result<Value, String> {
    let share = |count: u64| {
        if histogram.total == 0 {
            0.0
        } else {
            count as f64 / histogram.total as f64
        }
    };
    let mut running = 0u64;
    let entries = histogram
        .entries
        .iter()
        .map(|entry| {
            running += entry.count;
            json!({
                "key": format!(
                    "{}/{}/{}/cpl{}",
                    entry.operation, entry.operands, entry.operand_bytes, entry.cpl
                ),
                "operation": entry.operation,
                "operands": entry.operands,
                "operand_bytes": entry.operand_bytes,
                "cpl": entry.cpl,
                "count": entry.count,
                "share": share(entry.count),
                "cumulative_share": share(running),
            })
        })
        .collect::<Vec<_>>();
    let by_cpl =
        |cpl: usize| json!({"count": histogram.by_cpl[cpl], "share": share(histogram.by_cpl[cpl])});
    let sum_equals_retired = histogram.total == retired;
    let document = json!({
        "retired": retired,
        "total": histogram.total,
        "sum_equals_retired": sum_equals_retired,
        "keys": histogram.entries.len(),
        "by_cpl": {"cpl0": by_cpl(0), "cpl1": by_cpl(1), "cpl2": by_cpl(2), "cpl3": by_cpl(3)},
        "entries": entries,
    });
    let bytes = serde_json::to_vec_pretty(&document).map_err(|error| error.to_string())?;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|error| format!("{path}: {error}"))?;
    file.write_all(&bytes)
        .map_err(|error| format!("{path}: {error}"))?;
    Ok(json!({
        "path": path,
        "total": histogram.total,
        "retired": retired,
        "sum_equals_retired": sum_equals_retired,
        "keys": histogram.entries.len(),
        "cpl0": histogram.by_cpl[0],
        "cpl3": histogram.by_cpl[3],
    }))
}

fn write_guest_rip_hits(
    path: &str,
    spec: &od_machine::GuestRipHitSpec,
    counts: &[od_machine::GuestRipHitCount],
) -> Result<Value, String> {
    let capture_status = if counts
        .iter()
        .any(|entry| entry.capture_status == "byte_mismatch")
    {
        "byte_mismatch"
    } else if counts
        .iter()
        .any(|entry| entry.capture_status == "captured")
    {
        "captured"
    } else {
        "not_observed"
    };
    let runtime_verified = counts.iter().any(|entry| {
        entry.capture_status == "captured" || entry.capture_status == "validated_not_retired"
    });
    let document = json!({
        "schema_version": 1,
        "diagnostic_only": true,
        "elf_sha256": spec.elf_sha256,
        "load_bias": format!("0x{:x}", spec.load_bias),
        "load_bias_status": if runtime_verified { "runtime_bytes_verified" } else { "explicit_bias_no_candidate_match" },
        "capture_status": capture_status,
        "candidate_count": spec.candidates.len(),
        "vcpus": counts.iter().map(|entry| entry.vcpu).collect::<std::collections::BTreeSet<_>>(),
        "candidates": counts.iter().map(|entry| json!({
            "vcpu": entry.vcpu,
            "elf_vaddr": format!("0x{:x}", entry.elf_vaddr),
            "guest_rip": format!("0x{:x}", entry.guest_rip),
            "expected_bytes": entry.expected_bytes.iter().map(|byte| format!("{byte:02x}")).collect::<String>(),
            "form_tag": entry.form_tag,
            "symbol": entry.symbol,
            "native_retired": entry.native_retired,
            "slow_step_retired": entry.slow_step_retired,
            "overflowed": entry.overflowed,
            "capture_status": entry.capture_status,
        })).collect::<Vec<_>>(),
    });
    let bytes = serde_json::to_vec_pretty(&document).map_err(|error| error.to_string())?;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|error| format!("{path}: {error}"))?;
    file.write_all(&bytes)
        .map_err(|error| format!("{path}: {error}"))?;
    Ok(json!({
        "path": path,
        "capture_status": capture_status,
        "candidate_count": spec.candidates.len(),
        "counts": counts.len(),
    }))
}

/// Virtual seconds (decimals allowed) as nanoseconds; positive and finite.
fn parse_virtual_seconds(value: &str) -> Result<u64, String> {
    let seconds = value
        .parse::<f64>()
        .ok()
        .filter(|seconds| seconds.is_finite() && *seconds > 0.0)
        .ok_or_else(|| {
            format!("invalid --framebuffer-every '{value}': a positive number of seconds")
        })?;
    // At least 1 ns, so the period is never zero.
    Ok(((seconds * 1e9).round() as u64).max(1))
}

fn parse_positive(name: &str, value: &str) -> Result<u64, String> {
    value
        .parse::<u64>()
        .ok()
        .filter(|number| *number > 0)
        .ok_or_else(|| format!("invalid {name} '{value}': a positive integer"))
}

/// `--disk <path>[,ro]`, repeatable; the order is the order of NVMe
/// controllers. The board has one controller (S8-20 adds more), so exactly one
/// disk is accepted; a second one is refused rather than ignored.
fn parse_disks(values: &[&String]) -> Result<Option<(String, bool)>, String> {
    let [value] = values else {
        return if values.is_empty() {
            Ok(None)
        } else {
            Err(format!(
                "{} --disk options given, but the board has one NVMe controller; \
                 several disks need the multi-controller board (S8-20)",
                values.len()
            ))
        };
    };
    let (path, read_only) = match value.strip_suffix(",ro") {
        Some(path) => (path, true),
        None => (value.as_str(), false),
    };
    if path.is_empty() {
        return Err("--disk needs a file path".to_owned());
    }
    if path.contains(',') {
        return Err(format!(
            "--disk '{value}': only the ',ro' option exists and a path must not contain ','"
        ));
    }
    Ok(Some((path.to_owned(), read_only)))
}

/// `(code, detail)` of the `OD-FW STOP code=0xNN detail=0xDDDDDDDDDDDDDDDD`
/// line, but only when it is the LAST non-empty line of the COM1 transcript
/// (FIRMWARE_BOOT.md section 12: the runner parses the last line). A STOP line
/// followed by more text is not a STOP.
fn parse_fw_stop(com1: &[u8]) -> Option<(u8, u64)> {
    let text = String::from_utf8_lossy(com1);
    let line = text.lines().rev().find(|line| !line.is_empty())?;
    let rest = line.strip_prefix("OD-FW STOP code=0x")?;
    let (code, detail) = rest.split_once(" detail=0x")?;
    if code.len() != 2 || detail.len() != 16 {
        return None;
    }
    Some((
        u8::from_str_radix(code, 16).ok()?,
        u64::from_str_radix(detail, 16).ok()?,
    ))
}

fn failure(status: &str, kind: &str, detail: String) -> Value {
    json!({
        "schema_version": 1,
        "command": "boot-firmware",
        "status": status,
        "exit": status,
        "error": {"kind": kind, "detail": detail},
    })
}

/// Prints the report. A reader that is gone (EPIPE: the parent died, which is the very case of
/// `--stop-on-parent-exit`) is no reason to panic with code 101: the exit code stays the run's own.
fn emit(value: Value, code: u8) -> ExitCode {
    use std::io::Write as _;
    let _ = writeln!(io::stdout().lock(), "{value}");
    ExitCode::from(code)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SlowWindowSection {
    Background,
    Hdr,
    ObjectRemover,
}

fn parse_slow_window_section(
    value: Option<&std::ffi::OsStr>,
    has_output: bool,
    lf_trace: bool,
) -> Result<SlowWindowSection, ()> {
    match value {
        None => Ok(SlowWindowSection::Background),
        Some(value) if value == "background" && has_output => Ok(SlowWindowSection::Background),
        Some(value) if value == "hdr" && has_output && !lf_trace => Ok(SlowWindowSection::Hdr),
        Some(value) if value == "object_remover" && has_output && !lf_trace => {
            Ok(SlowWindowSection::ObjectRemover)
        }
        Some(_) => Err(()),
    }
}

fn parse_object_remover_slow_retired(
    value: Option<&std::ffi::OsStr>,
) -> Result<Option<(u64, u64, u64)>, ()> {
    let Some(value) = value else {
        return Ok(None);
    };
    let value = value.to_str().ok_or(())?;
    let mut fields = value.split(':');
    let parse_field = |field: &str| {
        if field.is_empty() || field.len() > 20 || !field.bytes().all(|byte| byte.is_ascii_digit())
        {
            return Err(());
        }
        field.parse::<u64>().map_err(|_| ())
    };
    let marker = parse_field(fields.next().ok_or(())?)?;
    let start = parse_field(fields.next().ok_or(())?)?;
    let end = parse_field(fields.next().ok_or(())?)?;
    if fields.next().is_some() || marker == 0 || marker >= start || start >= end {
        return Err(());
    }
    Ok(Some((marker, start, end)))
}

#[cfg(test)]
mod tests {
    #[test]
    fn rip_hit_spec_checks_hash_bias_elf_bytes_and_candidate_bound() {
        let dir = TempDir::new("od-runner-rip-hit-spec");
        let elf_path = dir.join("target.elf");
        let spec_path = dir.join("spec.json");
        let output_path = dir.join("hits.json");
        let mut elf = vec![0u8; 128];
        elf[..4].copy_from_slice(b"\x7fELF");
        elf[4] = 2;
        elf[5] = 1;
        elf[16..18].copy_from_slice(&3u16.to_le_bytes());
        elf[18..20].copy_from_slice(&62u16.to_le_bytes());
        elf[32..40].copy_from_slice(&64u64.to_le_bytes());
        elf[54..56].copy_from_slice(&56u16.to_le_bytes());
        elf[56..58].copy_from_slice(&1u16.to_le_bytes());
        elf[64..68].copy_from_slice(&1u32.to_le_bytes());
        elf[68..72].copy_from_slice(&5u32.to_le_bytes());
        elf[72..80].copy_from_slice(&120u64.to_le_bytes());
        elf[80..88].copy_from_slice(&0x1000u64.to_le_bytes());
        elf[96..104].copy_from_slice(&8u64.to_le_bytes());
        elf[104..112].copy_from_slice(&8u64.to_le_bytes());
        elf[120..128].copy_from_slice(&[0xc5, 0xf8, 0xc6, 0xc1, 0x1b, 0x90, 0x90, 0x90]);
        fs::write(&elf_path, &elf).unwrap();

        let write_spec = |elf_sha256: String, load_bias: u64, candidates: Value| {
            fs::write(
                &spec_path,
                serde_json::to_vec(&json!({
                    "elf_path": "target.elf",
                    "elf_sha256": elf_sha256,
                    "load_bias": load_bias,
                    "output_path": "hits.json",
                    "candidates": candidates,
                }))
                .unwrap(),
            )
            .unwrap();
        };
        let candidate = || {
            json!([{
                "elf_vaddr": 0x1000,
                "expected_bytes": "c5f8c6c11b",
                "form_tag": "VSHUFPS.128",
                "symbol": "shuffle_kernel",
            }])
        };
        let hash = sha256_hex(&elf);
        write_spec(hash.clone(), 0x7f00_0000_0000, candidate());
        let loaded = load_guest_rip_hit_spec(spec_path.to_str().unwrap()).unwrap();
        assert_eq!(loaded.spec.elf_sha256, hash);
        assert_eq!(loaded.spec.load_bias, 0x7f00_0000_0000);
        assert_eq!(loaded.spec.candidates.len(), 1);
        assert_eq!(loaded.output_path, output_path.to_string_lossy());

        for mode in [
            vec!["--reset-restarts", "1"],
            vec!["--reboot-cycles", "1", "--fv-app", "reboot"],
        ] {
            let com1_path = dir.join("com1.log");
            let mut arguments = vec![
                "--image",
                elf_path.to_str().unwrap(),
                "--com1-out",
                com1_path.to_str().unwrap(),
                "--budget",
                "1",
                "--rip-hit-spec",
                spec_path.to_str().unwrap(),
            ];
            arguments.extend(mode);
            assert!(
                parse(&args(&arguments))
                    .err()
                    .expect("reset/reboot combo is rejected")
                    .contains("does not combine with reset/reboot modes")
            );
        }

        let disk_path = dir.join("guest-disk.raw");
        fs::write(&disk_path, b"disk input").unwrap();
        let options = parse(&args(&[
            "--image",
            elf_path.to_str().unwrap(),
            "--com1-out",
            dir.join("com1.log").to_str().unwrap(),
            "--budget",
            "1",
            "--disk",
            disk_path.to_str().unwrap(),
        ]))
        .unwrap();
        let colliding_output = LoadedGuestRipHitSpec {
            spec: loaded.spec.clone(),
            spec_path: loaded.spec_path.clone(),
            elf_path: loaded.elf_path.clone(),
            output_path: disk_path.to_string_lossy().into_owned(),
        };
        assert!(
            validate_guest_rip_hit_output_path(&options, &colliding_output)
                .unwrap_err()
                .contains("must not alias")
        );

        let option_with = || {
            parse(&args(&[
                "--image",
                elf_path.to_str().unwrap(),
                "--com1-out",
                dir.join("com1.log").to_str().unwrap(),
                "--budget",
                "1",
            ]))
            .unwrap()
        };
        let check_collision = |options: Options, path: &Path| {
            let capture = LoadedGuestRipHitSpec {
                spec: loaded.spec.clone(),
                spec_path: loaded.spec_path.clone(),
                elf_path: loaded.elf_path.clone(),
                output_path: path.to_string_lossy().into_owned(),
            };
            assert!(
                validate_guest_rip_hit_output_path(&options, &capture)
                    .unwrap_err()
                    .contains("must not alias")
            );
        };
        let mut options = option_with();
        options.com1_live = Some(dir.join("com1-live").to_string_lossy().into_owned());
        check_collision(options, &dir.join("com1-live"));
        let mut options = option_with();
        options.nvram_in = Some(dir.join("nvram-in").to_string_lossy().into_owned());
        check_collision(options, &dir.join("nvram-in"));
        let mut options = option_with();
        options.nvram_out = Some(dir.join("nvram-out").to_string_lossy().into_owned());
        check_collision(options, &dir.join("nvram-out"));
        let mut options = option_with();
        options.nvram_reboot_out = Some(dir.join("nvram-reboot").to_string_lossy().into_owned());
        check_collision(options, &dir.join("nvram-reboot"));
        let mut options = option_with();
        options.tpm_state_in = Some(dir.join("tpm-in").to_string_lossy().into_owned());
        check_collision(options, &dir.join("tpm-in"));
        let mut options = option_with();
        options.tpm_state_out = Some(dir.join("tpm-out").to_string_lossy().into_owned());
        check_collision(options, &dir.join("tpm-out"));
        let mut options = option_with();
        options.acpi_out = Some(dir.join("acpi-out").to_string_lossy().into_owned());
        check_collision(options, &dir.join("acpi-out"));
        let mut options = option_with();
        options.framebuffer_out = Some(dir.join("framebuffer-out").to_string_lossy().into_owned());
        check_collision(options, &dir.join("framebuffer-out"));
        let mut options = option_with();
        options.nvme_image = Some(dir.join("nvme-image").to_string_lossy().into_owned());
        check_collision(options, &dir.join("nvme-image"));
        let mut options = option_with();
        options.stop_snapshot = Some(dir.join("stop-snapshot").to_string_lossy().into_owned());
        check_collision(options, &dir.join("stop-snapshot"));
        let mut options = option_with();
        options.phase_log = Some(dir.join("phase-log").to_string_lossy().into_owned());
        check_collision(options, &dir.join("phase-log"));
        let mut options = option_with();
        options.op_histogram_out = Some(dir.join("op-histogram").to_string_lossy().into_owned());
        check_collision(options, &dir.join("op-histogram"));
        let mut options = option_with();
        options
            .extra_disks
            .push((dir.join("extra-disk").to_string_lossy().into_owned(), false));
        check_collision(options, &dir.join("extra-disk"));
        let mut options = option_with();
        options
            .data_disks
            .push(dir.join("data-disk").to_string_lossy().into_owned());
        check_collision(options, &dir.join("data-disk"));
        let framebuffer_dir = dir.join("framebuffer-dir");
        fs::create_dir(&framebuffer_dir).unwrap();
        let mut options = option_with();
        options.framebuffer = Some(FramebufferDumps {
            dir: framebuffer_dir.to_string_lossy().into_owned(),
            every_ns: 1,
            max_files: 1,
            max_bytes: 1,
        });
        let capture = LoadedGuestRipHitSpec {
            spec: loaded.spec.clone(),
            spec_path: loaded.spec_path.clone(),
            elf_path: loaded.elf_path.clone(),
            output_path: framebuffer_dir
                .join("hits.json")
                .to_string_lossy()
                .into_owned(),
        };
        assert!(
            validate_guest_rip_hit_output_path(&options, &capture)
                .unwrap_err()
                .contains("outside --framebuffer-dir")
        );

        fs::write(&output_path, b"keep existing sidecar").unwrap();
        let write_error = write_guest_rip_hits(&loaded.output_path, &loaded.spec, &[])
            .expect_err("sidecar writer must not replace an existing file");
        assert!(write_error.contains("exists"));
        assert_eq!(fs::read(&output_path).unwrap(), b"keep existing sidecar");

        write_spec("00".repeat(32), 0, candidate());
        assert!(
            load_guest_rip_hit_spec(spec_path.to_str().unwrap())
                .unwrap_err()
                .contains("SHA-256 mismatch")
        );

        write_spec(hash.clone(), u64::MAX, candidate());
        assert!(
            load_guest_rip_hit_spec(spec_path.to_str().unwrap())
                .unwrap_err()
                .contains("load-bias plus ELF virtual address overflows")
        );

        write_spec(
            hash.clone(),
            0,
            json!([{
                "elf_vaddr": 0x1000,
                "expected_bytes": "c5f8c6c100",
                "form_tag": "VSHUFPS.128",
            }]),
        );
        assert!(
            load_guest_rip_hit_spec(spec_path.to_str().unwrap())
                .unwrap_err()
                .contains("do not match the hashed ELF")
        );

        write_spec(
            hash,
            0,
            json!(
                (0..17)
                    .map(|_| json!({
                        "elf_vaddr": 0x1000,
                        "expected_bytes": "c5f8c6c11b",
                        "form_tag": "VSHUFPS.128",
                    }))
                    .collect::<Vec<_>>()
            ),
        );
        assert!(
            load_guest_rip_hit_spec(spec_path.to_str().unwrap())
                .unwrap_err()
                .contains("1 to 16 candidates")
        );
    }

    #[test]
    fn rip_hit_hex_parser_rejects_unicode_without_panicking() {
        assert!(parse_hex_bytes("aéa").is_err());
        assert_eq!(parse_hex_bytes("c5F8").unwrap(), [0xc5, 0xf8]);
    }

    #[test]
    fn slow_section_requires_output_and_excludes_conflicting_lf_trace() {
        use super::{SlowWindowSection, parse_slow_window_section as parse};
        use std::ffi::OsStr;
        assert_eq!(parse(None, false, false), Ok(SlowWindowSection::Background));
        assert_eq!(parse(None, true, true), Ok(SlowWindowSection::Background));
        assert_eq!(
            parse(Some(OsStr::new("background")), true, true),
            Ok(SlowWindowSection::Background)
        );
        assert_eq!(
            parse(Some(OsStr::new("hdr")), true, false),
            Ok(SlowWindowSection::Hdr)
        );
        assert_eq!(
            parse(Some(OsStr::new("object_remover")), true, false),
            Ok(SlowWindowSection::ObjectRemover)
        );
        assert!(parse(Some(OsStr::new("hdr")), false, false).is_err());
        assert!(parse(Some(OsStr::new("hdr")), true, true).is_err());
        assert!(parse(Some(OsStr::new("object_remover")), false, false).is_err());
        assert!(parse(Some(OsStr::new("object_remover")), true, true).is_err());
        assert!(parse(Some(OsStr::new("background")), false, false).is_err());
        assert!(parse(Some(OsStr::new("unknown")), true, false).is_err());
    }

    #[test]
    fn object_remover_slow_retired_parser_requires_three_ordered_ascii_u64s() {
        use super::parse_object_remover_slow_retired as parse;
        use std::ffi::OsStr;
        assert_eq!(parse(None), Ok(None));
        assert_eq!(
            parse(Some(OsStr::new("120:500:700"))),
            Ok(Some((120, 500, 700)))
        );
        assert_eq!(
            parse(Some(OsStr::new("00000000000000000011:20:30"))),
            Ok(Some((11, 20, 30)))
        );
        for invalid in [
            "",
            "1:2",
            "1:2:3:4",
            "0:1:2",
            "2:2:3",
            "2:3:3",
            "2:4:3",
            "+1:2:3",
            "1:-2:3",
            "1: 2:3",
            "000000000000000000000:2:3",
            "1:2:18446744073709551616",
            "١:2:3",
        ] {
            assert!(parse(Some(OsStr::new(invalid))).is_err(), "{invalid:?}");
        }
    }

    use super::*;

    /// Unique per-test directory (pid + nanoseconds) removed on drop, also
    /// after a panic; a leftover of an earlier run cannot make creation fail.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir().join(format!("{tag}-{}-{nanos}", std::process::id()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl std::ops::Deref for TempDir {
        type Target = Path;
        fn deref(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn display_test_disk_snapshot_is_pinned_owned_bounded_and_no_follow() {
        let dir = TempDir::new("od-display-test-disk-capture");
        let system = dir.join("system.raw");
        let source = dir.join("oddisplay.raw");
        let original = vec![0x5a; 512];
        fs::write(&system, vec![0; 1024]).unwrap();
        fs::write(&source, &original).unwrap();
        let digest = sha256_hex(&original);
        let captured = capture_display_test_snapshot(
            source.to_str().unwrap(),
            &digest,
            system.to_str().unwrap(),
        )
        .unwrap();
        assert_eq!(captured, original);

        fs::write(&source, vec![0xa5; 512]).unwrap();
        fs::rename(&source, dir.join("renamed.raw")).unwrap();
        assert_eq!(captured, original);
        assert!(
            capture_display_test_snapshot(
                dir.join("renamed.raw").to_str().unwrap(),
                &digest,
                system.to_str().unwrap(),
            )
            .is_err()
        );
        let hardlink = dir.join("system-alias.raw");
        fs::hard_link(&system, &hardlink).unwrap();
        assert!(
            capture_display_test_snapshot(
                hardlink.to_str().unwrap(),
                &sha256_hex(&vec![0; 1024]),
                system.to_str().unwrap(),
            )
            .is_err()
        );

        let unaligned = dir.join("unaligned.raw");
        fs::write(&unaligned, vec![0; 513]).unwrap();
        assert!(
            capture_display_test_snapshot(
                unaligned.to_str().unwrap(),
                &sha256_hex(&vec![0; 513]),
                system.to_str().unwrap(),
            )
            .is_err()
        );
        let oversized = dir.join("oversized.raw");
        File::create(&oversized)
            .unwrap()
            .set_len(DISPLAY_TEST_DISK_MAX_BYTES + 512)
            .unwrap();
        assert!(
            capture_display_test_snapshot(
                oversized.to_str().unwrap(),
                &"00".repeat(32),
                system.to_str().unwrap(),
            )
            .is_err()
        );
        let link = dir.join("display-link.raw");
        let renamed = dir.join("renamed.raw");
        std::os::unix::fs::symlink(&renamed, &link).unwrap();
        assert!(
            capture_display_test_snapshot(
                link.to_str().unwrap(),
                &sha256_hex(&vec![0xa5; 512]),
                system.to_str().unwrap(),
            )
            .is_err()
        );
        assert!(
            capture_display_test_snapshot(
                system.to_str().unwrap(),
                &sha256_hex(&vec![0; 1024]),
                system.to_str().unwrap(),
            )
            .is_err()
        );
    }

    #[cfg(not(feature = "s8-20-nvme-fixture"))]
    #[test]
    fn display_pci_is_rejected_without_the_s8_20_fixture_feature() {
        let args = args(&[
            "--image",
            "rom.bin",
            "--com1-out",
            "c",
            "--budget",
            "1",
            "--cpu-loop",
            "unified",
            "--guest",
            "windows",
            "--nvme-pci",
            "--vcpus",
            "2",
            "--parallel",
            "--xhci",
            "--disk",
            "/tmp/system.raw",
            "--display-pci",
        ]);
        assert!(parse(&args).is_err());
    }

    #[cfg(feature = "s8-20-nvme-fixture")]
    #[test]
    fn display_pci_accepts_single_screen_parallel_installed_profiles_and_data_disks() {
        let base = args(&[
            "--image",
            "rom.bin",
            "--com1-out",
            "c",
            "--budget",
            "1",
            "--cpu-loop",
            "unified",
            "--guest",
            "windows",
            "--nvme-pci",
            "--vcpus",
            "2",
            "--parallel",
            "--xhci",
            "--disk",
            "/tmp/system.raw",
            "--display-pci",
        ]);
        let parsed = parse(&base).unwrap();
        assert!(parsed.display_pci);
        assert!(parsed.parallel && parsed.xhci);
        assert_eq!(parsed.turbo_order, od_machine::MemoryOrder::Tso);

        let mut four_namespaces = base.clone();
        four_namespaces.extend(args(&[
            "--data-disk",
            "/tmp/data-1.raw",
            "--data-disk",
            "/tmp/data-2.raw",
            "--data-disk",
            "/tmp/data-3.raw",
        ]));
        assert_eq!(parse(&four_namespaces).unwrap().data_disks.len(), 3);

        let mut five_namespaces = four_namespaces.clone();
        five_namespaces.extend(args(&["--data-disk", "/tmp/data-4.raw"]));
        assert!(parse(&five_namespaces).is_err());

        let mut no_turbo = base.clone();
        no_turbo.push("--no-turbo".into());
        assert!(parse(&no_turbo).is_err());
        let mut no_xhci = base.clone();
        no_xhci.retain(|argument| argument != "--xhci");
        assert!(parse(&no_xhci).is_err());
        let mut no_parallel = base.clone();
        no_parallel.retain(|argument| argument != "--parallel");
        assert!(parse(&no_parallel).is_err());
    }

    #[cfg(feature = "s8-20-nvme-fixture")]
    #[test]
    fn display_test_pci_is_an_opt_in_for_the_installed_interpreter_profile() {
        let digest = "d550d3b77849d56aa0f15ce5ca4bdd6faa2aed3d1e25f3474f61f9642a3b0c7c";
        let required = args(&["--image", "rom.bin", "--com1-out", "c", "--budget", "1"]);
        let profile = [
            required.clone(),
            args(&[
                "--cpu-loop",
                "unified",
                "--guest",
                "windows",
                "--nvme-pci",
                "--vcpus",
                "2",
                "--no-turbo",
                "--disk",
                "/tmp/system.raw",
                "--display-test-disk",
                "/tmp/oddisplay.raw",
                "--display-test-sha256",
                digest,
            ]),
        ]
        .concat();
        let valid = [
            profile.clone(),
            args(&[
                "--display-test-pci",
                "--framebuffer-out",
                "frame.raw",
                "--framebuffer-every",
                "1",
                "--framebuffer-dir",
                "frames",
            ]),
        ]
        .concat();
        let parsed = parse(&valid).unwrap();
        let preserved = parse(
            &[
                profile.clone(),
                args(&[
                    "--display-test-pci",
                    "--stop-snapshot",
                    "stop.json",
                    "--com1-live",
                    "live.log",
                ]),
            ]
            .concat(),
        )
        .unwrap();
        assert!(parsed.display_test_pci);
        assert!(parsed.no_turbo);
        assert_eq!(preserved.stop_snapshot.as_deref(), Some("stop.json"));
        assert_eq!(preserved.com1_live.as_deref(), Some("live.log"));
        assert!(parsed.framebuffer_out.is_some());
        assert!(parsed.framebuffer.is_some());

        let no_turbo = profile
            .iter()
            .filter(|item| item.as_str() != "--no-turbo")
            .cloned()
            .collect::<Vec<_>>();
        let denied = [
            [required.clone(), args(&["--display-test-pci"])].concat(),
            [no_turbo, args(&["--display-test-pci"])].concat(),
            [
                profile.clone(),
                args(&["--display-test-pci", "--parallel", "--turbo-order", "tso"]),
            ]
            .concat(),
        ];
        for candidate in denied {
            assert!(
                parse(&candidate).is_err(),
                "accepted incompatible args: {candidate:?}"
            );
        }
    }

    #[cfg(feature = "s8-20-nvme-fixture")]
    #[test]
    fn second_frame_channel_is_limited_to_the_interleaved_display_test_profile() {
        let digest = "d550d3b77849d56aa0f15ce5ca4bdd6faa2aed3d1e25f3474f61f9642a3b0c7c";
        let profile = args(&[
            "--image",
            "rom.bin",
            "--com1-out",
            "c",
            "--budget",
            "1",
            "--cpu-loop",
            "unified",
            "--guest",
            "windows",
            "--nvme-pci",
            "--vcpus",
            "2",
            "--no-turbo",
            "--disk",
            "/tmp/system.raw",
            "--display-test-disk",
            "/tmp/oddisplay.raw",
            "--display-test-sha256",
            digest,
        ]);
        let mut valid = profile;
        valid.extend(args(&[
            "--display-test-pci",
            "--xhci",
            "--input-fd",
            "5",
            "--frame-shm-fd",
            "6",
            "--second-frame-shm-fd",
            "7",
        ]));
        assert_eq!(parse(&valid).unwrap().second_frame_shm_fd, Some(7));

        let mut valid_four = valid.clone();
        let vcpu = valid_four.iter().position(|arg| arg == "2").unwrap();
        valid_four[vcpu] = "4".into();
        assert_eq!(parse(&valid_four).unwrap().second_frame_shm_fd, Some(7));

        let mut denied = Vec::new();
        let mut candidate = valid.clone();
        candidate.retain(|arg| arg != "--display-test-pci");
        denied.push(candidate);
        for flag in ["--input-fd", "--frame-shm-fd"] {
            let mut candidate = valid.clone();
            let index = candidate.iter().position(|arg| arg == flag).unwrap();
            candidate.drain(index..=index + 1);
            denied.push(candidate);
        }
        for value in ["5", "6", "2"] {
            let mut candidate = valid.clone();
            let index = candidate
                .iter()
                .position(|arg| arg == "--second-frame-shm-fd")
                .unwrap()
                + 1;
            candidate[index] = value.into();
            denied.push(candidate);
        }
        let mut candidate = valid.clone();
        candidate.push("--second-frame-shm-fd".into());
        candidate.push("8".into());
        denied.push(candidate);
        let mut candidate = valid.clone();
        candidate.retain(|arg| arg != "--no-turbo");
        denied.push(candidate);
        let mut candidate = valid.clone();
        candidate.extend(args(&["--parallel", "--turbo-order", "tso"]));
        denied.push(candidate);
        for candidate in denied {
            assert!(
                parse(&candidate).is_err(),
                "accepted incompatible args: {candidate:?}"
            );
        }
    }

    #[cfg(all(
        target_os = "macos",
        target_arch = "aarch64",
        feature = "s8-20-nvme-fixture"
    ))]
    #[test]
    fn display_test_pci_boots_rom_and_reloads_the_two_disk_board_after_acpi_reset() {
        fn pci_probe_reset_rom() -> Vec<u8> {
            fn compare_pci(
                code: &mut Vec<u8>,
                failures: &mut Vec<usize>,
                address: u32,
                expected: u32,
            ) {
                // Long-mode PIO config read through CF8/CFC, then a near JNE to the shared fail path.
                code.extend_from_slice(&[0x66, 0xba, 0xf8, 0x0c, 0xb8]);
                code.extend_from_slice(&address.to_le_bytes());
                code.extend_from_slice(&[0xef, 0x66, 0xba, 0xfc, 0x0c, 0xed, 0x3d]);
                code.extend_from_slice(&expected.to_le_bytes());
                code.extend_from_slice(&[0x0f, 0x85, 0, 0, 0, 0]);
                failures.push(code.len() - 4);
            }

            let mut code = Vec::new();
            let mut failures = Vec::new();
            compare_pci(&mut code, &mut failures, 0x8000_1800, 0x0001_4f44);
            compare_pci(&mut code, &mut failures, 0x8000_1810, 0xfc00_0000);
            compare_pci(&mut code, &mut failures, 0x8000_1814, 0xf800_0000);
            compare_pci(&mut code, &mut failures, 0x8000_1818, 0xf400_0000);
            compare_pci(&mut code, &mut failures, 0x8000_1804, 0);

            // Enable PCI memory decoding with an ECAM dword store to 00:03.0's command register.
            let ecam_command =
                u32::try_from(od_machine::PCI_ECAM_BASE + 0x18_004).expect("ECAM address fits u32");
            code.push(0xbb); // mov ebx, PCI_ECAM_BASE + 0x18004
            code.extend_from_slice(&ecam_command.to_le_bytes());
            code.extend_from_slice(&[0xc7, 0x03]); // mov dword ptr [rbx], 2 (MSE)
            code.extend_from_slice(&2u32.to_le_bytes());
            compare_pci(&mut code, &mut failures, 0x8000_1804, 2);

            // Read the ODFB ID directly from BAR0 as soon as the MSE readback succeeds.
            code.push(0xbb); // mov ebx, 0xfc00_0000 (zero-extends into RBX)
            code.extend_from_slice(&0xfc00_0000u32.to_le_bytes());
            code.extend_from_slice(&[0x8b, 0x03, 0x3d]); // mov eax, [rbx]; cmp eax, ODFB_ID
            code.extend_from_slice(&0x4246_444fu32.to_le_bytes());
            code.extend_from_slice(&[0x0f, 0x85, 0, 0, 0, 0]);
            failures.push(code.len() - 4);

            // Write both BAR-backed framebuffers before reading either one, so aliasing fails.
            let pixels = [(0xf800_0000u32, 0x1122_3344u32), (0xf400_0000, 0xa1b2_c3d4)];
            for (base, pixel) in pixels {
                code.push(0xbf); // mov edi, base (zero-extends into RDI)
                code.extend_from_slice(&base.to_le_bytes());
                code.extend_from_slice(&[0xc7, 0x07]); // mov dword ptr [rdi], pixel
                code.extend_from_slice(&pixel.to_le_bytes());
            }
            for (base, pixel) in pixels {
                code.push(0xbf); // mov edi, base
                code.extend_from_slice(&base.to_le_bytes());
                code.extend_from_slice(&[0x8b, 0x07, 0x3d]); // mov eax, [rdi]; cmp eax, pixel
                code.extend_from_slice(&pixel.to_le_bytes());
                code.extend_from_slice(&[0x0f, 0x85, 0, 0, 0, 0]);
                failures.push(code.len() - 4);
            }

            code.extend_from_slice(&[0x66, 0xba, 0xf8, 0x03, 0xb0, b'P', 0xee]);
            let reset_port = od_machine::ACPI_RESET_REG.to_le_bytes();
            code.extend_from_slice(&[
                0x66,
                0xba,
                reset_port[0],
                reset_port[1],
                0xb0,
                od_machine::ACPI_RESET_VALUE,
                0xee,
                0xf4,
            ]);
            let failure = code.len();
            code.extend_from_slice(&[0x66, 0xba, 0xf8, 0x03, 0xb0, b'F', 0xee, 0xf4]);
            for displacement in failures {
                let relative = i32::try_from(failure - (displacement + 4)).unwrap();
                code[displacement..displacement + 4].copy_from_slice(&relative.to_le_bytes());
            }
            rom_with_code_and_minor(&code, u16::MAX)
        }

        let dir = TempDir::new("od-display-pci-boot-reset");
        let system = dir.join("system.raw");
        let payload = vec![0x22; 1024];
        fs::write(&system, vec![0x11; 1 << 20]).unwrap();
        let rom = pci_probe_reset_rom();
        let com1 = dir.join("com1");
        let mut config = board_config(None, false, None);
        apply_unified(&mut config);
        config.vcpu_count = 2;
        config.nvme_pci = true;
        config.display_enabled = true;
        config.second_screen = true;
        config.nvme = vec![Default::default(), display_test_nvme_identity(&payload)];
        let mut diagnostics = Diagnostics::default();
        diagnostics.no_turbo = true;
        diagnostics.display_test_pci = true;
        diagnostics.display_test_snapshot = Some(payload);
        let first = boot(
            &rom,
            &config,
            128,
            com1.to_str().unwrap(),
            Some(NvmeSource::Disk {
                path: system.to_str().unwrap(),
                read_only: false,
            }),
            &[],
            &mut diagnostics,
            Some(od_machine::UnifiedGuest::Windows),
            None,
            &[],
            None,
            &[],
        )
        .unwrap_or_else(|(report, _)| panic!("first PCI candidate boot failed: {report}"));
        assert_eq!(first.board.com1_transcript(), b"P");
        assert_eq!(first.report["retired"], 66);
        let retained = first
            .board
            .into_reset_nvme_backends()
            .ok()
            .expect("first board should transfer both backends after ACPI reset");
        assert_eq!(
            retained.iter().map(|(_, ro)| *ro).collect::<Vec<_>>(),
            [false, true]
        );

        let mut after_reset = Diagnostics::default();
        after_reset.no_turbo = true;
        after_reset.display_test_pci = true;
        after_reset.reset_mode = true;
        after_reset.retained_backends = retained;
        let second = boot(
            &rom,
            &config,
            128,
            com1.to_str().unwrap(),
            Some(NvmeSource::Disk {
                path: system.to_str().unwrap(),
                read_only: false,
            }),
            &[],
            &mut after_reset,
            Some(od_machine::UnifiedGuest::Windows),
            None,
            &[],
            None,
            &[],
        )
        .unwrap_or_else(|(report, _)| panic!("post-reset PCI candidate boot failed: {report}"));
        assert_eq!(second.board.com1_transcript(), b"P");
        assert_eq!(second.report["retired"], 66);
        let retained = second
            .board
            .into_reset_nvme_backends()
            .ok()
            .expect("second board should transfer both backends after ACPI reset");
        assert_eq!(
            retained.iter().map(|(_, ro)| *ro).collect::<Vec<_>>(),
            [false, true]
        );
        for (index, (mut backend, _)) in retained.into_iter().enumerate() {
            let mut sector = [0; 512];
            backend.read_sectors(0, &mut sector).unwrap();
            assert_eq!(sector[0], if index == 0 { 0x11 } else { 0x22 });
        }
    }

    #[cfg(all(
        target_os = "macos",
        target_arch = "aarch64",
        feature = "s8-20-nvme-fixture"
    ))]
    #[test]
    fn display_pci_single_screen_guest_enables_and_relocates_bars_in_parallel_turbo() {
        const CHILD: &str = "OD_DISPLAY_PCI_SINGLE_SCREEN_TEST_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let status = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "firmware_boot::tests::display_pci_single_screen_guest_enables_and_relocates_bars_in_parallel_turbo",
                ])
                .env(CHILD, "1")
                .status()
                .unwrap();
            assert!(
                status.success(),
                "isolated display PCI guest test failed: {status}"
            );
            return;
        }

        fn pci_probe_remap_rom() -> Vec<u8> {
            fn compare_pci(
                code: &mut Vec<u8>,
                failures: &mut Vec<usize>,
                address: u32,
                expected: u32,
            ) {
                code.extend_from_slice(&[0x66, 0xba, 0xf8, 0x0c, 0xb8]);
                code.extend_from_slice(&address.to_le_bytes());
                code.extend_from_slice(&[0xef, 0x66, 0xba, 0xfc, 0x0c, 0xed, 0x3d]);
                code.extend_from_slice(&expected.to_le_bytes());
                code.extend_from_slice(&[0x0f, 0x85, 0, 0, 0, 0]);
                failures.push(code.len() - 4);
            }

            fn write_ecam(code: &mut Vec<u8>, offset: u32, value: u32) {
                let address = u32::try_from(od_machine::PCI_ECAM_BASE + u64::from(offset))
                    .expect("ECAM address fits u32");
                code.push(0xbb); // mov ebx, ECAM address
                code.extend_from_slice(&address.to_le_bytes());
                code.extend_from_slice(&[0xc7, 0x03]); // mov dword ptr [rbx], value
                code.extend_from_slice(&value.to_le_bytes());
            }

            fn compare_mmio(
                code: &mut Vec<u8>,
                failures: &mut Vec<usize>,
                address: u32,
                expected: u32,
            ) {
                code.push(0xbb); // mov ebx, address
                code.extend_from_slice(&address.to_le_bytes());
                code.extend_from_slice(&[0x8b, 0x03, 0x3d]); // mov eax, [rbx]; cmp eax, expected
                code.extend_from_slice(&expected.to_le_bytes());
                code.extend_from_slice(&[0x0f, 0x85, 0, 0, 0, 0]);
                failures.push(code.len() - 4);
            }

            fn write_mmio(code: &mut Vec<u8>, address: u32, value: u32) {
                code.push(0xbb); // mov ebx, address
                code.extend_from_slice(&address.to_le_bytes());
                code.extend_from_slice(&[0xc7, 0x03]); // mov dword ptr [rbx], value
                code.extend_from_slice(&value.to_le_bytes());
            }

            let mut code = Vec::new();
            let mut failures = Vec::new();
            // The single-screen PCI function is present, but no BAR decodes before guest MSE.
            compare_pci(&mut code, &mut failures, 0x8000_1800, 0x0001_4f44);
            compare_pci(&mut code, &mut failures, 0x8000_1810, 0xfc00_0000);
            compare_pci(&mut code, &mut failures, 0x8000_1814, 0xf800_0000);
            compare_pci(&mut code, &mut failures, 0x8000_1818, 0);
            compare_pci(&mut code, &mut failures, 0x8000_1804, 0);

            write_ecam(&mut code, 0x18_004, 2); // guest enables memory space, not bus mastering
            compare_pci(&mut code, &mut failures, 0x8000_1804, 2);
            compare_mmio(&mut code, &mut failures, 0xfc00_0000, 0x4246_444f);
            write_mmio(&mut code, 0xf800_0000, 0x1122_3344);
            compare_mmio(&mut code, &mut failures, 0xf800_0000, 0x1122_3344);

            // BAR1 moves into the free single-screen aperture. BAR0 then moves onto BAR1's old
            // identity-mapped page, so guest reads can verify the remapped device registers and
            // the FB_BASE update before both BARs are restored to their original mapped pages.
            const MOVED_FRAMEBUFFER: u32 = 0xf400_0000;
            const MOVED_REGISTERS: u32 = 0xf800_0000;
            write_ecam(&mut code, 0x18_014, MOVED_FRAMEBUFFER);
            write_ecam(&mut code, 0x18_010, MOVED_REGISTERS);
            compare_pci(&mut code, &mut failures, 0x8000_1810, MOVED_REGISTERS);
            compare_pci(&mut code, &mut failures, 0x8000_1814, MOVED_FRAMEBUFFER);
            compare_pci(&mut code, &mut failures, 0x8000_1818, 0);
            compare_mmio(&mut code, &mut failures, MOVED_REGISTERS, 0x4246_444f);
            compare_mmio(
                &mut code,
                &mut failures,
                MOVED_REGISTERS + 0x18,
                MOVED_FRAMEBUFFER,
            );

            write_ecam(&mut code, 0x18_010, 0xfc00_0000);
            write_ecam(&mut code, 0x18_014, 0xf800_0000);
            compare_pci(&mut code, &mut failures, 0x8000_1810, 0xfc00_0000);
            compare_pci(&mut code, &mut failures, 0x8000_1814, 0xf800_0000);
            compare_mmio(&mut code, &mut failures, 0xfc00_0000, 0x4246_444f);
            compare_mmio(&mut code, &mut failures, 0xfc00_0018, 0xf800_0000);
            compare_mmio(&mut code, &mut failures, 0xf800_0000, 0x1122_3344);

            code.extend_from_slice(&[0x66, 0xba, 0xf8, 0x03, 0xb0, b'P', 0xee, 0xf4]);
            let failure = code.len();
            code.extend_from_slice(&[0x66, 0xba, 0xf8, 0x03, 0xb0, b'F', 0xee, 0xf4]);
            for displacement in failures {
                let relative = i32::try_from(failure - (displacement + 4)).unwrap();
                code[displacement..displacement + 4].copy_from_slice(&relative.to_le_bytes());
            }
            rom_with_code_and_minor(&code, u16::MAX)
        }

        let dir = TempDir::new("od-display-pci-single-screen-remap");
        let system = dir.join("system.raw");
        fs::write(&system, vec![0x11; 1 << 20]).unwrap();
        let rom = pci_probe_remap_rom();
        let com1 = dir.join("com1");
        for vcpus in [2, 4] {
            let mut config = board_config(None, false, None);
            apply_unified(&mut config);
            config.vcpu_count = vcpus;
            config.nvme_pci = true;
            config.display_enabled = true;
            config.second_screen = false;
            config.xhci = Some(Default::default());
            config.nvme = vec![Default::default()];

            let mut diagnostics = Diagnostics::default();
            diagnostics.parallel = true;
            diagnostics.turbo_order = od_machine::MemoryOrder::Tso;
            diagnostics.display_test_pci = true;
            let run = boot(
                &rom,
                &config,
                1024,
                com1.to_str().unwrap(),
                Some(NvmeSource::Disk {
                    path: system.to_str().unwrap(),
                    read_only: false,
                }),
                &[],
                &mut diagnostics,
                Some(od_machine::UnifiedGuest::Windows),
                None,
                &[],
                None,
                &[],
            )
            .unwrap_or_else(|(report, _)| panic!("single-screen guest PCI remap failed: {report}"));
            assert_eq!(run.board.com1_transcript(), b"P");
            assert!(
                run.board.turbo_smp_report().is_some(),
                "parallel Turbo engines must be enabled"
            );
            drop(run);
        }
    }

    #[cfg(all(
        target_os = "macos",
        target_arch = "aarch64",
        feature = "s8-20-nvme-fixture"
    ))]
    #[test]
    fn display_test_pci_delivers_odei_mode_request_and_guest_commits_it() {
        fn mode_request_rom() -> Vec<u8> {
            let mut code = Vec::new();
            let mut failures = Vec::new();
            let ecam_command =
                u32::try_from(od_machine::PCI_ECAM_BASE + 0x18_004).expect("ECAM address fits u32");
            code.push(0xbb); // mov ebx, PCI_ECAM_BASE + 00:03.0 command register
            code.extend_from_slice(&ecam_command.to_le_bytes());
            code.extend_from_slice(&[0xc7, 0x03]); // mov dword ptr [rbx], MSE
            code.extend_from_slice(&2u32.to_le_bytes());
            code.push(0xbb); // mov ebx, BAR0
            code.extend_from_slice(&0xfc00_0000u32.to_le_bytes());
            code.extend_from_slice(&[0xc7, 0x83]); // DRIVER_PROTOCOL <- 1
            code.extend_from_slice(&0x104u32.to_le_bytes());
            code.extend_from_slice(&1u32.to_le_bytes());

            // Each RDTSC ends a guest quantum; enough safe points for the input channel's skip cadence.
            code.extend_from_slice(&[0xb9, 48, 0, 0, 0]); // mov ecx, 48
            let loop_start = code.len();
            code.extend_from_slice(&[0x0f, 0x31, 0xff, 0xc9, 0x0f, 0x85]); // rdtsc; dec ecx; jnz
            let loop_displacement = code.len();
            code.extend_from_slice(&[0, 0, 0, 0]);
            let relative = i32::try_from(loop_start as isize - (loop_displacement + 4) as isize)
                .expect("loop displacement fits");
            code[loop_displacement..loop_displacement + 4].copy_from_slice(&relative.to_le_bytes());

            let mut check = |offset: u32, expected: u32, code: &mut Vec<u8>| {
                code.extend_from_slice(&[0x8b, 0x83]); // mov eax, [rbx + offset]
                code.extend_from_slice(&offset.to_le_bytes());
                code.push(0x3d); // cmp eax, expected
                code.extend_from_slice(&expected.to_le_bytes());
                code.extend_from_slice(&[0x0f, 0x85, 0, 0, 0, 0]);
                failures.push(code.len() - 4);
            };
            check(0x140, 1, &mut code); // EVENT_PENDING
            code.extend_from_slice(&[0xc7, 0x83]); // EVENT_POP <- 1
            code.extend_from_slice(&0x148u32.to_le_bytes());
            code.extend_from_slice(&1u32.to_le_bytes());
            check(0x158, 1, &mut code); // EVENT_TYPE = MODE_REQUEST
            check(0x160, 1280, &mut code); // EVENT_ARG0 = width
            check(0x164, 720, &mut code); // EVENT_ARG1 = height

            for (offset, value) in [(0x40u32, 1280u32), (0x44, 720), (0x48, 1)] {
                code.extend_from_slice(&[0xc7, 0x83]);
                code.extend_from_slice(&offset.to_le_bytes());
                code.extend_from_slice(&value.to_le_bytes());
            }
            code.extend_from_slice(&[0xc7, 0x83]); // MODE_COMMIT <- 1
            code.extend_from_slice(&0x4cu32.to_le_bytes());
            code.extend_from_slice(&1u32.to_le_bytes());
            for (event, response) in [(0x150u32, 0x180u32), (0x154, 0x184)] {
                code.extend_from_slice(&[0x8b, 0x83]); // copy request sequence to response sequence
                code.extend_from_slice(&event.to_le_bytes());
                code.extend_from_slice(&[0x89, 0x83]);
                code.extend_from_slice(&response.to_le_bytes());
            }
            code.extend_from_slice(&[0xc7, 0x83]); // REQUEST_RESPONSE <- ACCEPT
            code.extend_from_slice(&0x188u32.to_le_bytes());
            code.extend_from_slice(&1u32.to_le_bytes());
            code.extend_from_slice(&[0x66, 0xba, 0xf8, 0x03, 0xb0, b'P', 0xee, 0xf4]);
            let failure = code.len();
            code.extend_from_slice(&[0x66, 0xba, 0xf8, 0x03, 0xb0, b'F', 0xee, 0xf4]);
            for displacement in failures {
                let relative = i32::try_from(failure - (displacement + 4)).unwrap();
                code[displacement..displacement + 4].copy_from_slice(&relative.to_le_bytes());
            }
            rom_with_code_and_minor(&code, u16::MAX)
        }

        let dir = TempDir::new("od-display-pci-odei-request");
        let system = dir.join("system.raw");
        let payload = vec![0x22; 1024];
        fs::write(&system, vec![0x11; 1 << 20]).unwrap();
        let epoch = crate::published_epoch::shared();
        let (channel, mut writer) =
            crate::input_channel::InputChannel::test_odei_v2_pipe(epoch.clone());
        let mut record = [0u8; crate::input_channel::RECORD_BYTES];
        record[..4].copy_from_slice(b"ODMR");
        record[4..6].copy_from_slice(&1u16.to_le_bytes());
        record[8..12].copy_from_slice(&1280u32.to_le_bytes());
        record[12..16].copy_from_slice(&720u32.to_le_bytes());
        writer.write_all(&record).unwrap();

        let mut config = board_config(None, false, None);
        apply_unified(&mut config);
        config.vcpu_count = 2;
        config.nvme_pci = true;
        config.display_enabled = true;
        config.second_screen = true;
        config.xhci = Some(Default::default());
        config.nvme = vec![Default::default(), display_test_nvme_identity(&payload)];
        let mut diagnostics = Diagnostics::default();
        diagnostics.no_turbo = true;
        diagnostics.display_test_pci = true;
        diagnostics.display_test_snapshot = Some(payload);
        diagnostics.epoch = Some(epoch);
        diagnostics.input = Some(std::sync::Arc::new(std::sync::Mutex::new(channel)));
        let com1 = dir.join("com1");
        let mut run = boot(
            &mode_request_rom(),
            &config,
            256,
            com1.to_str().unwrap(),
            Some(NvmeSource::Disk {
                path: system.to_str().unwrap(),
                read_only: false,
            }),
            &[],
            &mut diagnostics,
            Some(od_machine::UnifiedGuest::Windows),
            None,
            &[],
            None,
            &[],
        )
        .unwrap_or_else(|(report, _)| panic!("ODEI display request boot failed: {report}"));
        assert_eq!(run.board.com1_transcript(), b"P");
        assert!(
            run.report["retired"]
                .as_u64()
                .is_some_and(|retired| retired < 256)
        );
        assert!(run.board.xhci().is_some());
        let state = run
            .board
            .display()
            .mode_request_state()
            .expect("ODEI request reached BAR0");
        assert_eq!((state.width, state.height, state.format), (1280, 720, 1));
        assert_eq!(state.outcome, od_machine::ModeRequestOutcome::Accepted);
        assert_eq!(run.board.display().current_mode().width, 1280);
        assert_eq!(run.board.display().current_mode().height, 720);
        let input = diagnostics.input.as_ref().unwrap().lock().unwrap();
        let report = input.report();
        assert_eq!(report["records_read"], 1);
        assert_eq!(report["invalid"], 0);
        drop(input);
        run.board
            .bus_mut()
            .write_port(
                od_machine::PortAddress::new(od_machine::ACPI_RESET_REG),
                od_machine::AccessWidth::Byte,
                u32::from(od_machine::ACPI_RESET_VALUE),
            )
            .unwrap();
        let retained = run
            .board
            .into_reset_nvme_backends()
            .ok()
            .expect("test reset should expose both disk backend modes");
        assert_eq!(
            retained
                .iter()
                .map(|(_, read_only)| *read_only)
                .collect::<Vec<_>>(),
            [false, true]
        );
        for (index, (mut backend, _)) in retained.into_iter().enumerate() {
            let mut sector = [0; 512];
            backend.read_sectors(0, &mut sector).unwrap();
            assert_eq!(sector[0], if index == 0 { 0x11 } else { 0x22 });
        }
    }

    #[cfg(feature = "s8-20-nvme-fixture")]
    #[test]
    fn display_test_disk_attaches_last_as_read_only_without_running_windows() {
        let rom = rom_with_code_and_minor(&[0xf4], u16::MAX);
        let mut config = board_config(None, false, None);
        apply_unified(&mut config);
        config.vcpu_count = 2;
        config.nvme_pci = true;
        let display_snapshot = vec![0x22; 1024];
        config.nvme = vec![
            Default::default(),
            display_test_nvme_identity(&display_snapshot),
        ];
        let mut board = od_machine::load_firmware_image_multi_candidate(&rom, &config).unwrap();
        board
            .nvme_at(0)
            .unwrap()
            .attach_backend(Box::new(
                InMemoryBackend::from_bytes(vec![0x11; 512]).unwrap(),
            ))
            .unwrap();
        attach_display_test_backend(&board, 1, display_snapshot).unwrap();
        board
            .bus_mut()
            .write_port(
                od_machine::PortAddress::new(od_machine::ACPI_RESET_REG),
                od_machine::AccessWidth::Byte,
                u32::from(od_machine::ACPI_RESET_VALUE),
            )
            .unwrap();
        let retained = board
            .into_reset_nvme_backends()
            .ok()
            .expect("ACPI reset should transfer its NVMe backends");
        assert_eq!(retained.len(), 2);
        assert!(!retained[0].1);
        assert!(retained[1].1);

        let mut fresh = od_machine::load_firmware_image_multi_candidate(&rom, &config).unwrap();
        for (ordinal, (backend, read_only)) in retained.into_iter().enumerate() {
            let handle = fresh.nvme_at(ordinal).unwrap();
            if read_only {
                handle.attach_backend_read_only(backend).unwrap();
            } else {
                handle.attach_backend(backend).unwrap();
            }
        }
        fresh
            .bus_mut()
            .write_port(
                od_machine::PortAddress::new(od_machine::ACPI_RESET_REG),
                od_machine::AccessWidth::Byte,
                u32::from(od_machine::ACPI_RESET_VALUE),
            )
            .unwrap();
        let retained = fresh
            .into_reset_nvme_backends()
            .ok()
            .expect("fresh board should preserve the two reattached controllers");
        assert_eq!(retained.len(), 2);
        assert!(!retained[0].1);
        assert!(retained[1].1);
        for (index, (mut backend, _)) in retained.into_iter().enumerate() {
            let mut bytes = vec![0; 512];
            backend.read_sectors(0, &mut bytes).unwrap();
            assert_eq!(bytes[0], if index == 0 { 0x11 } else { 0x22 });
            assert_eq!(backend.flush(), Ok(()));
        }
    }

    #[cfg(feature = "s8-20-nvme-fixture")]
    #[test]
    #[ignore = "requires OD_NVME_PAYLOAD_IMAGE to point to the pinned lab fixture"]
    fn display_test_disk_real_fixture_is_captured_and_attached_read_only() {
        let path = std::env::var("OD_NVME_PAYLOAD_IMAGE").unwrap();
        let digest = std::env::var("OD_NVME_PAYLOAD_SHA256").unwrap();
        let dir = TempDir::new("od-display-test-disk-real");
        let system = dir.join("system.raw");
        fs::write(&system, vec![0; 512]).unwrap();
        let snapshot =
            capture_display_test_snapshot(&path, &digest, system.to_str().unwrap()).unwrap();
        let snapshot_len = snapshot.len();
        assert_eq!(sha256_hex(&snapshot), digest.to_ascii_lowercase());

        let rom = rom_with_code_and_minor(&[0xf4], u16::MAX);
        let mut config = board_config(None, false, None);
        apply_unified(&mut config);
        config.vcpu_count = 4;
        config.nvme_pci = true;
        config.display_enabled = true;
        config.second_screen = true;
        config.nvme = vec![Default::default(), display_test_nvme_identity(&snapshot)];
        let mut board =
            od_machine::load_firmware_image_display_pci_candidate(&rom, &config).unwrap();
        board
            .nvme_at(0)
            .unwrap()
            .attach_backend(Box::new(
                InMemoryBackend::from_bytes(vec![0x11; 512]).unwrap(),
            ))
            .unwrap();
        attach_display_test_backend(&board, 1, snapshot).unwrap();
        board
            .bus_mut()
            .write_port(
                od_machine::PortAddress::new(od_machine::ACPI_RESET_REG),
                od_machine::AccessWidth::Byte,
                u32::from(od_machine::ACPI_RESET_VALUE),
            )
            .unwrap();
        let mut retained = board
            .into_reset_nvme_backends()
            .ok()
            .expect("reset board should transfer its NVMe backends");
        assert_eq!(retained.len(), 2);
        assert!(retained[1].1);
        let mut after_reset = Vec::with_capacity(snapshot_len);
        for lba in 0..retained[1].0.sector_count() {
            let mut sector = [0u8; 512];
            retained[1].0.read_sectors(lba, &mut sector).unwrap();
            after_reset.extend_from_slice(&sector);
        }
        assert_eq!(sha256_hex(&after_reset), digest.to_ascii_lowercase());
        assert_eq!(retained[1].0.flush(), Ok(()));
    }

    #[test]
    fn stop_snapshot_contains_read_only_lapic_timer_state() {
        let image = rom_with_code_and_minor(&[0xf4], u16::MAX);
        let mut config = board_config(None, false, None);
        apply_unified(&mut config);
        let board = load_firmware_image(&image, &config).unwrap();
        let dir = TempDir::new("od-lapic-stop");
        let path = dir.join("stop.json");
        let report = write_stop_snapshot(
            path.to_str().unwrap(),
            &board,
            json!({}),
            json!({}),
            json!({}),
            &[],
            None,
        );
        assert_eq!(report["written"], true);
        let snapshot: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        let state = board.local_apic_of(0).unwrap().diagnostic_timer_state();
        assert_eq!(snapshot["lapic_timer"]["vcpu"], 0);
        assert_eq!(
            snapshot["lapic_timer"]["global_enabled"],
            state.global_enabled
        );
        assert_eq!(snapshot["lapic_timer"]["queued"], json!(state.queued));
        assert_eq!(
            snapshot["lapic_timer"]["lvt"],
            json!(state.lvt.map(|v| format!("0x{v:08x}")))
        );
    }

    #[cfg(feature = "s8-20-nvme-fixture")]
    #[test]
    fn scheduled_edges_are_enqueued_only_when_due_and_serviced_at_boundaries() {
        let image = rom_with_code_and_minor(&[0xf4], u16::MAX);
        let mut config = board_config(None, false, None);
        apply_unified(&mut config);
        config.xhci = Some(Default::default());
        let mut board = load_firmware_image(&image, &config).unwrap();
        board
            .enable_diagnostic_fixed_interleaved(1_000_000)
            .unwrap();
        let handle = board.xhci().unwrap();
        let schedule = [(100, 0xe1, true), (20_000_100, 0xe1, false)];
        let mut watch = XhciWatch::with_schedule(&schedule);
        watch.step(&handle, 99, 1);
        assert_eq!(watch.injected, 0);
        watch.step(&handle, 100, 2);
        assert_eq!(watch.injected, 1);
        assert!(handle.wakeup_pending());
        handle.service(board.bus_mut(), |_| {});
        assert!(!handle.wakeup_pending());
        watch.step(&handle, 20_000_099, 3);
        assert_eq!(watch.injected, 1);
        watch.step(&handle, 20_000_100, 4);
        assert_eq!(watch.injected, 2);
        assert!(handle.wakeup_pending());
        handle.service(board.bus_mut(), |_| {});
        assert!(!handle.wakeup_pending());
        assert_eq!(watch.refused, 0);
        assert_eq!(
            watch.report(&handle.snapshot(), &handle.trace(), handle.trace_dropped())["scheduled_input"]
                ["guest_delivery"],
            "not_observed"
        );
    }

    #[test]
    fn the_xhci_report_carries_the_observed_changes_of_the_controller() {
        let watch = XhciWatch::new(&[]);
        let snapshot = od_machine::XhciSnapshot {
            usbcmd: 4,
            usbsts: 9,
            crcr: 0,
            dcbaap: 0x1037d6000,
            iman: 2,
            erstba: 0,
            pci_command: 0x400,
            bar0: 0,
            ram_accesses: 379,
        };
        let report = watch.report(&snapshot, &[], 0);
        assert_eq!(report["events"], json!([]));
        assert_eq!(report["events_dropped"], 0);
        assert_eq!(report["events_capacity"], od_machine::TRACE_CAPACITY);
        assert_eq!(report["final"]["usbcmd"], "0x00000004");
    }

    #[cfg(feature = "s8-20-nvme-fixture")]
    #[test]
    fn scheduled_xhci_keys_validate_timing_and_diagnostic_scope() {
        let base = [
            "--image",
            "rom",
            "--com1-out",
            "com1",
            "--budget",
            "1000000000",
            "--vcpus",
            "1",
            "--cpu-loop",
            "unified",
            "--guest",
            "windows",
            "--nvme-pci",
            "--disk",
            "a,ro",
            "--disk",
            "b",
            "--disk",
            "c",
            "--xhci",
        ];
        let checked = |tail: &[&str]| {
            let mut values = args(&base);
            values.extend(args(tail));
            parse(&values)
        };
        let valid = checked(&[
            "--xhci-keys-at",
            "100:e1+,43,e1-",
            "--xhci-keys-at",
            "100000100:04",
        ])
        .unwrap();
        assert_eq!(valid.scheduled_xhci.len(), 6);
        assert_eq!(valid.scheduled_xhci[0], (100, 0xe1, true));
        assert_eq!(valid.scheduled_xhci[1].0, 20_000_100);
        assert_eq!(valid.scheduled_xhci[4].0, 100_000_100);
        for tail in [
            vec!["--xhci-keys-at", "0:04"],
            vec!["--xhci-keys-at", "100:04", "--xhci-keys-at", "20000000:05"],
            vec!["--xhci-keys-at", "18446744073709551615:04"],
            vec!["--xhci-keys-at", "100:04", "--reset-restarts", "0"],
            vec!["--xhci-keys-at", "100:04", "--parallel"],
            vec!["--xhci-keys-at", "100:04", "--xhci-keys", "05"],
            vec![
                "--xhci-keys-at",
                "100:04",
                "--xhci-keys-at",
                "50000000:05",
                "--xhci-keys-at",
                "100000000:06",
            ],
        ] {
            assert!(checked(&tail).is_err(), "{tail:?}");
        }
    }

    #[test]
    fn xhci_keys_expand_to_press_release_pairs_and_explicit_edges() {
        assert_eq!(
            parse_xhci_keys("e1+,04,e1-").unwrap(),
            [(0xe1, true), (0x04, true), (0x04, false), (0xe1, false)]
        );
        assert_eq!(
            parse_xhci_keys("28").unwrap(),
            [(0x28, true), (0x28, false)]
        );
        for bad in ["", "04,", "zz", "03", "de", "e8", "+", "04++", "104"] {
            assert!(parse_xhci_keys(bad).is_err(), "{bad:?} must be refused");
        }
    }

    #[test]
    fn xhci_keys_need_the_controller_and_the_firmware_loop() {
        let base = |extra: &[&str]| {
            let mut values = args(&[
                "--image",
                "rom.bin",
                "--com1-out",
                "com1.txt",
                "--budget",
                "10",
            ]);
            values.extend(extra.iter().map(|value| (*value).to_owned()));
            values
        };
        assert!(parse(&base(&["--xhci-keys", "04"])).is_err());
        let options = parse(&base(&["--xhci", "--xhci-keys", "04"])).unwrap();
        assert_eq!(options.xhci_keys, [(0x04, true), (0x04, false)]);
        assert!(parse(&base(&["--xhci"])).unwrap().xhci_keys.is_empty());
        assert!(parse(&base(&["--xhci", "--xhci-keys", "04", "--xhci-keys", "05"])).is_err());
        assert!(parse(&base(&["--xhci", "--cpu-loop", "unified"])).is_err());
    }

    #[test]
    fn trace_call_is_parsed_and_needs_the_unified_loop() {
        let base = |extra: &[&str]| {
            let mut values: Vec<String> = [
                "--image",
                "rom.bin",
                "--com1-out",
                "com1.txt",
                "--budget",
                "10",
            ]
            .iter()
            .map(|value| (*value).to_owned())
            .collect();
            values.extend(extra.iter().map(|value| (*value).to_owned()));
            values
        };
        assert!(
            parse(&base(&[
                "--trace-call",
                "GetVariable=0x22ff00:guid=1:name=0"
            ]))
            .is_err()
        );
        let options = parse(&base(&[
            "--cpu-loop",
            "unified",
            "--trace-call",
            "GetVariable=0x22ff00:guid=1:name=0",
            "--trace-call",
            "ExitBootServices=0x2223e0",
        ]))
        .unwrap();
        assert_eq!(options.trace_calls.len(), 2);
        assert_eq!(
            (
                options.trace_calls[0].physical,
                options.trace_calls[0].guid_arg,
                options.trace_calls[0].name_arg
            ),
            (0x22ff00, Some(1), Some(0))
        );
        assert_eq!(
            (
                options.trace_calls[1].guid_arg,
                options.trace_calls[1].name_arg
            ),
            (None, None)
        );
        for bad in [
            "x",
            "=0x1",
            "N=zz",
            "N=0x0",
            "N=0x1:slot=x",
            "N=0x1:slot=1:slot=2",
            "N=0x1:guid=4",
            "N=0x1:guid=1:guid=2",
            "N=0x1:other=1",
        ] {
            assert!(parse_trace_call(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn page_fault_signature_is_validated_and_requires_parallel_unified_windows() {
        const CRASH_SITE_SIGNATURE: &str = "410fb64610a8010f85f9feffff";
        assert_eq!(
            parse_page_fault_signature("410fb64610").unwrap(),
            [0x41, 0x0f, 0xb6, 0x46, 0x10]
        );
        assert_eq!(
            parse_page_fault_signature(CRASH_SITE_SIGNATURE)
                .unwrap()
                .len(),
            13
        );
        for invalid in [
            "",
            "41f",
            "zz",
            "+f",
            "☃",
            "€0",
            "00000000000000000000000000000000",
        ] {
            assert!(parse_page_fault_signature(invalid).is_err(), "{invalid:?}");
        }
        let base = |extra: &[&str]| {
            let mut values = args(&[
                "--image",
                "rom.bin",
                "--com1-out",
                "com1.txt",
                "--budget",
                "10",
            ]);
            values.extend(extra.iter().map(|value| (*value).to_owned()));
            values
        };
        assert!(parse(&base(&["--page-fault-signature", "410fb64610"])).is_err());
        assert!(
            parse(&base(&[
                "--cpu-loop",
                "unified",
                "--guest",
                "windows",
                "--parallel",
                "--vcpus",
                "2",
                "--no-turbo",
                "--page-fault-signature",
                "410fb64610",
            ]))
            .is_err()
        );
        assert!(
            parse(&base(&[
                "--cpu-loop",
                "unified",
                "--guest",
                "windows",
                "--parallel",
                "--vcpus",
                "2",
                "--stop-on-sigterm",
                "--page-fault-signature",
                "410fb64610",
            ]))
            .is_err()
        );
        let options = parse(&base(&[
            "--cpu-loop",
            "unified",
            "--guest",
            "windows",
            "--parallel",
            "--vcpus",
            "2",
            "--page-fault-signature",
            CRASH_SITE_SIGNATURE,
        ]))
        .unwrap();
        assert_eq!(options.page_fault_signature.unwrap().len(), 13);
    }

    #[test]
    fn framebuffer_out_needs_the_gop_app_or_the_unified_loop() {
        // S7-31p: the unified loop dumps the display the guest left; no FV application finishes there.
        let base = |extra: &[&str]| {
            let mut values: Vec<String> = [
                "--image",
                "rom.bin",
                "--com1-out",
                "com1.txt",
                "--budget",
                "10",
            ]
            .iter()
            .map(|value| (*value).to_owned())
            .collect();
            values.extend(extra.iter().map(|value| (*value).to_owned()));
            values
        };
        assert!(parse(&base(&["--framebuffer-out", "fb.bin"])).is_err());
        let options = parse(&base(&[
            "--framebuffer-out",
            "fb.bin",
            "--cpu-loop",
            "unified",
        ]))
        .unwrap();
        assert!(options.unified && options.framebuffer_out.as_deref() == Some("fb.bin"));
        assert!(parse(&base(&["--framebuffer-out", "fb.bin", "--fv-app", "gop"])).is_ok());
    }

    #[test]
    fn op_histogram_out_needs_the_unified_loop_and_is_taken_once() {
        let required = args(&[
            "--image",
            "rom.bin",
            "--com1-out",
            "out.com1",
            "--budget",
            "10",
        ]);
        let mut given = required.clone();
        given.extend(args(&["--op-histogram-out", "h.json"]));
        assert!(
            parse(&given)
                .err()
                .unwrap()
                .contains("--op-histogram-out requires --cpu-loop unified")
        );
        given.extend(args(&["--cpu-loop", "unified"]));
        assert_eq!(
            parse(&given).unwrap().op_histogram_out.as_deref(),
            Some("h.json")
        );
        given.extend(args(&["--op-histogram-out", "other.json"]));
        assert!(parse(&given).is_err());
    }

    /// The required arguments of the unified loop, then `extra`.
    fn unified_with(extra: &[&str]) -> Vec<String> {
        let mut given = args(&[
            "--image",
            "rom.bin",
            "--com1-out",
            "out.com1",
            "--budget",
            "10",
            "--cpu-loop",
            "unified",
        ]);
        given.extend(args(extra));
        given
    }

    #[test]
    fn nat_option_requires_the_supported_windows_pci_topology() {
        let base = [
            "--guest",
            "windows",
            "--nvme-pci",
            "--disk",
            "/tmp/disk.raw",
            "--nat-mac",
            "021122334455",
        ];
        let mut valid = unified_with(&base);
        valid.extend(args(&["--vcpus", "2"]));
        assert_eq!(
            parse(&valid).is_ok(),
            cfg!(all(target_os = "macos", target_arch = "aarch64"))
        );
        for count in ["1", "3", "5"] {
            let mut invalid = unified_with(&base);
            invalid.extend(args(&["--vcpus", count]));
            assert!(parse(&invalid).is_err());
        }
        let bad_mac = unified_with(&[
            "--guest",
            "windows",
            "--nvme-pci",
            "--disk",
            "/tmp/disk.raw",
            "--vcpus",
            "2",
            "--nat-mac",
            "02112233445A",
        ]);
        assert!(parse(&bad_mac).is_err());
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[test]
    fn turbo_arena_has_full_capacity_for_each_vcpu() {
        use od_jit::exec_arena::ExecutableArena;

        // MAP_JIT has a process-wide lease; isolate this test from unrelated parallel tests.
        const CHILD: &str = "OD_M1A4_ARENA_TEST_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let status = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "firmware_boot::tests::turbo_arena_has_full_capacity_for_each_vcpu",
                ])
                .env(CHILD, "1")
                .status()
                .unwrap();
            assert!(status.success(), "isolated arena test failed: {status}");
            return;
        }
        for count in [1, 2, 4] {
            let parts = turbo_arenas(count).expect("MAP_JIT arena");
            assert_eq!(parts.len(), count);
            assert!(
                parts
                    .iter()
                    .all(|part| part.len() == od_machine::TURBO_ARENA_BYTES)
            );
            if count == 2 {
                assert_eq!(parts[0].base() + parts[0].len(), parts[1].base());
                assert_ne!(parts[0].base(), parts[1].base());
            }
        }
    }

    #[test]
    fn acpi_output_accepts_unified_windows_but_not_firmware_without_acpi_app() {
        let options = parse(&unified_with(&[
            "--guest",
            "windows",
            "--vcpus",
            "2",
            "--acpi-out",
            "acpi.bin",
        ]))
        .unwrap();
        assert_eq!(options.acpi_out.as_deref(), Some("acpi.bin"));
        let firmware = args(&[
            "--image",
            "rom.bin",
            "--com1-out",
            "com1",
            "--budget",
            "10",
            "--acpi-out",
            "acpi.bin",
        ]);
        assert!(
            parse(&firmware)
                .err()
                .unwrap()
                .contains("--acpi-out requires")
        );
    }

    #[test]
    fn smp_arguments_are_strict_and_parallel_requires_windows_and_tso() {
        assert_eq!(parse(&unified_with(&[])).unwrap().vcpus, 1);
        assert_eq!(
            parse(&unified_with(&[])).unwrap().turbo_order,
            od_machine::MemoryOrder::Relaxed
        );
        assert_eq!(
            parse(&unified_with(&["--turbo-order", "tso"]))
                .unwrap()
                .turbo_order,
            od_machine::MemoryOrder::Tso
        );
        assert!(parse(&unified_with(&["--turbo-order", "relaxed"])).is_err());
        assert!(parse(&unified_with(&["--turbo-order", "tso", "--vcpus", "2"])).is_err());
        let firmware_loop = args(&[
            "--image",
            "rom.bin",
            "--com1-out",
            "out.com1",
            "--budget",
            "10",
            "--turbo-order",
            "tso",
        ]);
        assert!(parse(&firmware_loop).is_err());
        for n in ["1", "2", "3", "4"] {
            assert_eq!(
                parse(&unified_with(&["--guest", "windows", "--vcpus", n]))
                    .unwrap()
                    .vcpus,
                n.parse::<usize>().unwrap()
            );
        }
        for n in ["0", "5", "x"] {
            assert!(parse(&unified_with(&["--guest", "windows", "--vcpus", n])).is_err());
        }
        assert!(parse(&unified_with(&["--vcpus", "2"])).is_err());
        assert!(parse(&unified_with(&["--parallel"])).is_err());
        let parallel = ["--guest", "windows", "--vcpus", "2", "--parallel"];
        let options = parse(&unified_with(&parallel)).unwrap();
        assert!(options.parallel);
        assert_eq!(options.turbo_order, od_machine::MemoryOrder::Tso);
        // `--phase-log` is accepted in the parallel candidate (feature builds): the phase journal is
        // the only journal the parallel loop supports.
        let mut refused_extras = vec![["--cr0-log", "2"]];
        if !cfg!(feature = "s8-20-nvme-fixture") {
            refused_extras.push(["--phase-log", "log"]);
        }
        for extra in refused_extras {
            let mut args = parallel.to_vec();
            args.extend(extra);
            assert!(parse(&unified_with(&args)).is_err());
        }
    }

    #[test]
    fn msr_unknown_is_unified_windows_only_and_defaults_to_stop() {
        assert!(
            !parse(&unified_with(&["--guest", "windows"]))
                .unwrap()
                .msr_windows_unknown_gp
        );
        assert!(
            parse(&unified_with(&[
                "--guest",
                "windows",
                "--msr-unknown",
                "gp"
            ]))
            .unwrap()
            .msr_windows_unknown_gp
        );
        assert!(
            !parse(&unified_with(&[
                "--guest",
                "windows",
                "--msr-unknown",
                "stop"
            ]))
            .unwrap()
            .msr_windows_unknown_gp
        );
        assert!(
            parse(&unified_with(&[
                "--guest",
                "windows",
                "--msr-unknown",
                "fast"
            ]))
            .is_err()
        );
        assert!(parse(&unified_with(&["--guest", "linux", "--msr-unknown", "gp"])).is_err());
        // The hook and frame observer entry points keep the Windows default: refused in parse,
        // before any journal file exists.
        assert!(
            parse(&unified_with(&[
                "--guest",
                "windows",
                "--msr-unknown",
                "gp",
                "--phase-log",
                "phase.jsonl"
            ]))
            .is_err()
        );
        let firmware = args(&[
            "--image",
            "rom.bin",
            "--com1-out",
            "com1",
            "--budget",
            "10",
            "--msr-unknown",
            "gp",
        ]);
        assert!(parse(&firmware).is_err());
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[test]
    fn unified_output_errors_finish_journal_with_completed_progress() {
        let dir = TempDir::new("unified-output-error");
        let rom = rom_with_code_and_minor(&[0xf4], u16::MAX);
        let mut config = board_config(None, false, None);
        apply_unified(&mut config);
        for histogram in [false, true] {
            let log = dir.join(if histogram { "hist.jsonl" } else { "com.jsonl" });
            let mut diagnostics = Diagnostics {
                no_turbo: true,
                op_histogram_out: histogram.then(|| dir.to_string_lossy().into_owned()),
                journal_config: Some(JournalConfig {
                    phase_log: Some(log.clone()),
                    frames: None,
                }),
                ..Diagnostics::default()
            };
            let com = if histogram {
                dir.join("com1")
            } else {
                dir.0.clone()
            };
            let result = boot(
                &rom,
                &config,
                100,
                com.to_str().unwrap(),
                None,
                &[],
                &mut diagnostics,
                Some(od_machine::UnifiedGuest::Windows),
                None,
                &[],
                None,
                &[],
            );
            let Err((value, _)) = result else {
                panic!("output to a directory must fail")
            };
            assert!(value["journal"].is_object());
            let lines: Vec<Value> = fs::read_to_string(log)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            let stop = lines.last().unwrap();
            assert_eq!(stop["event"], "stop");
            assert_eq!(stop["instructions"], 1);
            assert_eq!(
                stop["exit"],
                if histogram {
                    "op_histogram_error"
                } else {
                    "com1_out_error"
                }
            );
        }
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[test]
    fn unified_error_final_frame_uses_accounted_retired_prefix() {
        let dir = TempDir::new("unified-error-frame");
        let frames = dir.join("frames");
        let mut code = vec![0x48, 0xbb]; // movabs rbx, display registers
        code.extend_from_slice(&od_machine::DISPLAY_REGISTERS_BASE.to_le_bytes());
        for (offset, value) in [(0x40, 4u32), (0x44, 4), (0x48, 1), (0x4c, 1)] {
            code.extend_from_slice(&[0xc7, 0x43, offset]);
            code.extend_from_slice(&value.to_le_bytes());
        }
        code.extend_from_slice(&[0x31, 0xc0, 0x89, 0x83, 0x80, 0, 0, 0]); // xor eax; doorbell
        code.extend_from_slice(&[0x0f, 0x31, 0x48, 0xbb]); // rdtsc; framebuffer address
        code.extend_from_slice(&od_machine::DISPLAY_FRAMEBUFFER_BASE.to_le_bytes());
        code.extend_from_slice(&[0xc7, 0x03, 1, 0, 0, 0]); // change pixels without a doorbell
        code.extend_from_slice(&[0xba, 0x34, 0x12, 0, 0, 0xec]); // unmapped IN -> error
        let rom = rom_with_code_and_minor(&code, u16::MAX);
        let mut config = board_config(None, false, None);
        apply_unified(&mut config);
        config.vcpu_count = 2;
        let mut diagnostics = Diagnostics {
            no_turbo: true,
            journal_config: Some(JournalConfig {
                phase_log: None,
                frames: Some(FrameDumpConfig {
                    dir: frames.clone(),
                    every_ns: 1000,
                    max_files: 4,
                    max_bytes: 1 << 20,
                }),
            }),
            ..Diagnostics::default()
        };
        let result = boot(
            &rom,
            &config,
            100,
            dir.join("com1").to_str().unwrap(),
            None,
            &[],
            &mut diagnostics,
            Some(od_machine::UnifiedGuest::Windows),
            None,
            &[],
            None,
            &[],
        );
        let Err((value, _)) = result else {
            panic!("unmapped port must stop the SMP run")
        };
        assert!(value["journal"]["framebuffer_dumps"].is_object());
        let mut files: Vec<_> = fs::read_dir(&frames)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        files.sort();
        assert_eq!(files.len(), 2);
        let first = fs::read(&files[0]).unwrap();
        let last = fs::read(&files[1]).unwrap();
        assert_eq!(u64::from_le_bytes(first[56..64].try_into().unwrap()), 8);
        assert_eq!(u64::from_le_bytes(last[56..64].try_into().unwrap()), 11);
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[test]
    fn parallel_error_final_frame_uses_accounted_retired_prefix() {
        let dir = TempDir::new("parallel-error-frame");
        let frames = dir.join("frames");
        let mut code = vec![0x48, 0xbb]; // movabs rbx, display registers
        code.extend_from_slice(&od_machine::DISPLAY_REGISTERS_BASE.to_le_bytes());
        for (offset, value) in [(0x40, 4u32), (0x44, 4), (0x48, 1), (0x4c, 1)] {
            code.extend_from_slice(&[0xc7, 0x43, offset]);
            code.extend_from_slice(&value.to_le_bytes());
        }
        code.extend_from_slice(&[0x31, 0xc0, 0x89, 0x83, 0x80, 0, 0, 0]); // xor eax; doorbell
        code.extend_from_slice(&[0x0f, 0x31, 0x48, 0xbb]); // rdtsc; framebuffer address
        code.extend_from_slice(&od_machine::DISPLAY_FRAMEBUFFER_BASE.to_le_bytes());
        code.extend_from_slice(&[0xc7, 0x03, 1, 0, 0, 0]); // change pixels without a doorbell
        code.extend_from_slice(&[0xba, 0x34, 0x12, 0, 0, 0xec]); // unmapped IN -> error
        let rom = rom_with_code_and_minor(&code, u16::MAX);
        let mut config = board_config(None, false, None);
        apply_unified(&mut config);
        config.vcpu_count = 2;
        let mut diagnostics = Diagnostics {
            no_turbo: true,
            parallel: true,
            journal_config: Some(JournalConfig {
                phase_log: None,
                frames: Some(FrameDumpConfig {
                    dir: frames.clone(),
                    every_ns: 1000,
                    max_files: 4,
                    max_bytes: 1 << 20,
                }),
            }),
            ..Diagnostics::default()
        };
        let result = boot(
            &rom,
            &config,
            100,
            dir.join("com1").to_str().unwrap(),
            None,
            &[],
            &mut diagnostics,
            Some(od_machine::UnifiedGuest::Windows),
            None,
            &[],
            None,
            &[],
        );
        let Err((value, _)) = result else {
            panic!("unmapped port must stop the SMP run")
        };
        assert!(value["journal"]["framebuffer_dumps"].is_object());
        let mut files: Vec<_> = fs::read_dir(&frames)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        files.sort();
        assert_eq!(files.len(), 2);
        let first = fs::read(&files[0]).unwrap();
        let last = fs::read(&files[1]).unwrap();
        assert_eq!(u64::from_le_bytes(first[56..64].try_into().unwrap()), 8);
        assert_eq!(u64::from_le_bytes(last[56..64].try_into().unwrap()), 11);
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[test]
    fn smp_report_and_snapshot_preserve_single_cpu_keys() {
        let dir = TempDir::new("smp-report");
        let rom = rom_with_code_and_minor(&[0xf4], u16::MAX);
        let mut reports = Vec::new();
        for count in [1, 2, 4] {
            let mut config = board_config(None, false, None);
            apply_unified(&mut config);
            config.vcpu_count = count;
            let snapshot = dir.join(&format!("snapshot-{count}.json"));
            let mut diagnostics = Diagnostics {
                no_turbo: true,
                stop_snapshot: Some(snapshot.to_string_lossy().into_owned()),
                ..Diagnostics::default()
            };
            let run = boot(
                &rom,
                &config,
                100,
                dir.join(&format!("com-{count}")).to_str().unwrap(),
                None,
                &[],
                &mut diagnostics,
                Some(od_machine::UnifiedGuest::Windows),
                None,
                &[],
                None,
                &[],
            )
            .unwrap_or_else(|(value, _)| panic!("{value}"));
            let snap: Value = serde_json::from_slice(&fs::read(snapshot).unwrap()).unwrap();
            if count == 1 {
                assert!(run.report.get("vcpus").is_none());
                assert!(run.report.get("quantum_instructions").is_none());
                assert!(snap.get("vcpus").is_none());
            } else {
                assert_eq!(run.report["vcpus"].as_array().unwrap().len(), count);
                assert_eq!(snap["vcpus"].as_array().unwrap().len(), count);
                assert_eq!(run.report["vcpus"][0]["retired"], 1);
                assert_eq!(run.report["vcpus"][1]["retired"], 0);
                for vcpu in run.report["vcpus"].as_array().unwrap() {
                    assert_eq!(vcpu["lapic_timer"]["armed"], false);
                    assert_eq!(vcpu["lapic_timer"]["next_deadline_ns"], Value::Null);
                    assert_eq!(vcpu["lapic_timer"]["vector"], Value::Null);
                }
                let sum: u64 = run.report["vcpus"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|cpu| cpu["cpl3_retired"].as_u64().unwrap())
                    .sum();
                assert_eq!(run.report["unified"]["cpl3_retired"], sum);
            }
            reports.push(run.report);
        }
        let one: std::collections::BTreeSet<_> = reports[0].as_object().unwrap().keys().collect();
        let expected: std::collections::BTreeSet<_> = [
            "activity",
            "budget",
            "com1_bytes",
            "com1_out",
            "command",
            "cpu_loop",
            "exit",
            "exit_detail",
            "fw_stop",
            "guest",
            "handoff_bytes",
            "handoff_sha256",
            "image_sha256",
            "memory_error",
            "msr_gp",
            "page_fault",
            "quanta",
            "ram_bytes",
            "retired",
            "rip",
            "schema_version",
            "status",
            "stop_snapshot",
            "time_step_ns_per_instruction",
            "tsc_hz",
            "unified",
            "virtual_ns",
        ]
        .into_iter()
        .collect();
        assert_eq!(
            one.iter()
                .map(|s| s.as_str())
                .collect::<std::collections::BTreeSet<_>>(),
            expected
        );
        let two: std::collections::BTreeSet<_> = reports[1].as_object().unwrap().keys().collect();
        assert_eq!(
            two.difference(&one).map(|s| s.as_str()).collect::<Vec<_>>(),
            vec!["quantum_instructions", "vcpus"]
        );
        assert!(one.difference(&two).next().is_none());
    }

    #[test]
    fn lapic_timer_report_distinguishes_armed_and_unarmed_vcpus() {
        use od_machine::{
            AccessWidth, BusDevice, DeviceAccess, IoSpace, LocalApic, VirtualClockHandle,
        };

        let clock = VirtualClockHandle::new(1_000_000_000).unwrap();
        let mut device = LocalApic::with_shared_timers(clock, 1_000_000_000, 2).unwrap();
        let dword = |offset| DeviceAccess {
            space: IoSpace::Mmio,
            offset,
            width: AccessWidth::Dword,
        };
        for vcpu in 0..2 {
            device.write_from_cpu(vcpu, dword(0xf0), 0x1ff).unwrap();
        }
        device.write_from_cpu(1, dword(0x320), 0x40).unwrap();
        device.write_from_cpu(1, dword(0x380), 1).unwrap();

        let unarmed = lapic_timer_diagnostic(&device.handle_for(0).unwrap());
        assert_eq!(unarmed["armed"], false);
        assert_eq!(unarmed["next_deadline_ns"], Value::Null);
        assert_eq!(unarmed["vector"], Value::Null);

        let armed = lapic_timer_diagnostic(&device.handle_for(1).unwrap());
        assert_eq!(armed["armed"], true);
        assert!(armed["next_deadline_ns"].as_u64().is_some());
        assert_eq!(armed["vector"], 0x40);
    }

    /// S7-32 slice W: `--tpm-log` is off by default, needs `--tpm` (also next to `--fv-app tpm`,
    /// which creates a TPM without it) and is given once; both loops take it.
    #[test]
    fn tpm_log_needs_tpm_and_is_off_by_default() {
        let required = args(&[
            "--image",
            "rom.bin",
            "--com1-out",
            "out.com1",
            "--budget",
            "10",
        ]);
        let with = |extra: &[&str]| {
            let mut given = required.clone();
            given.extend(args(extra));
            parse(&given)
        };
        assert!(!with(&[]).unwrap().tpm_log);
        assert!(!with(&["--tpm"]).unwrap().tpm_log);
        for extra in [&["--tpm-log"][..], &["--tpm-log", "--fv-app", "tpm"]] {
            let error = with(extra).err().unwrap();
            assert!(
                error.contains("--tpm-log requires --tpm"),
                "{extra:?}: {error}"
            );
        }
        assert!(with(&["--tpm", "--tpm-log"]).unwrap().tpm_log);
        assert!(with(&["--tpm-log", "--tpm"]).unwrap().tpm_log);
        let unified = parse(&unified_with(&["--tpm", "--tpm-log"])).unwrap();
        assert!(unified.tpm_log && unified.unified);
        assert!(with(&["--tpm", "--tpm-log", "--tpm-log"]).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn private_tpm_state_io_refuses_links_and_large_files() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = TempDir::new("private-tpm-state-io");
        fs::set_permissions(&dir.0, fs::Permissions::from_mode(0o700)).unwrap();
        let state = dir.join("state");
        let path = state.to_str().unwrap();
        replace_tpm_state(path, b"synthetic").unwrap();
        assert_eq!(read_tpm_state(path).unwrap(), b"synthetic");
        let link = dir.join("link");
        symlink(&state, &link).unwrap();
        assert!(read_tpm_state(link.to_str().unwrap()).is_err());
        fs::set_permissions(&state, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(read_tpm_state(path).is_err());
        fs::set_permissions(&state, fs::Permissions::from_mode(0o600)).unwrap();
        OpenOptions::new()
            .write(true)
            .open(&state)
            .unwrap()
            .set_len(TPM_STATE_MAX_BYTES + 1)
            .unwrap();
        assert!(read_tpm_state(path).is_err());
    }

    /// S7-32 slice R: `--cr0-log <n>` belongs to the unified loop, takes 1 to 4096 and is off by
    /// default.
    #[test]
    fn cr0_log_needs_the_unified_loop_and_a_limit_from_1_to_4096() {
        assert_eq!(parse(&unified_with(&[])).unwrap().cr0_log, None);
        assert_eq!(
            parse(&unified_with(&["--cr0-log", "64"])).unwrap().cr0_log,
            Some(64)
        );
        assert_eq!(
            parse(&unified_with(&["--cr0-log", "4096"]))
                .unwrap()
                .cr0_log,
            Some(4096)
        );
        for value in ["0", "4097", "-1", "x", ""] {
            let error = parse(&unified_with(&["--cr0-log", value])).err().unwrap();
            assert!(error.contains("invalid --cr0-log"), "{value}: {error}");
        }
        let error = parse(&args(&[
            "--image",
            "rom.bin",
            "--com1-out",
            "out.com1",
            "--budget",
            "10",
            "--cr0-log",
            "8",
        ]))
        .err()
        .unwrap();
        assert!(
            error.contains("--cr0-log requires --cpu-loop unified"),
            "{error}"
        );
    }

    /// `--no-turbo`, `--turbo-stats` and `--turbo-profile` belong to the unified loop, are off by
    /// default and are taken once each; without `--cpu-loop unified` (the firmware profile loop,
    /// given or by default) each is refused.
    #[test]
    fn turbo_compat32_requires_unified_windows_and_turbo_and_is_not_repeatable() {
        assert!(
            !parse(&unified_with(&["--guest", "windows"]))
                .unwrap()
                .turbo_compat32
        );
        assert!(
            parse(&unified_with(&["--guest", "windows", "--turbo-compat32"]))
                .unwrap()
                .turbo_compat32
        );
        for extra in [
            vec!["--turbo-compat32"],
            vec!["--guest", "linux", "--turbo-compat32"],
            vec!["--guest", "windows", "--turbo-compat32", "--no-turbo"],
            vec!["--guest", "windows", "--turbo-compat32", "--turbo-compat32"],
        ] {
            assert!(parse(&unified_with(&extra)).is_err(), "{extra:?}");
        }
        assert!(
            parse(&args(&[
                "--image",
                "rom.bin",
                "--com1-out",
                "out.com1",
                "--budget",
                "10",
                "--turbo-compat32"
            ]))
            .is_err()
        );
    }

    #[test]
    fn lock_memory_is_a_flag_and_is_off_by_default() {
        let options = parse(&unified_with(&[])).unwrap();
        assert!(!options.lock_memory);
        let options = parse(&unified_with(&["--lock-memory"])).unwrap();
        assert!(options.lock_memory);
        assert!(parse(&unified_with(&["--lock-memory", "--lock-memory"])).is_err());
    }

    #[test]
    fn lock_ranges_wires_a_live_allocation() {
        let mut bytes = vec![0u8; 4096];
        // SAFETY: the vector owns a live mapping of 4096 bytes.
        let (locked, failed) = unsafe { lock_ranges("test", [(bytes.as_mut_ptr(), bytes.len())]) };
        assert_eq!((locked, failed), (4096, 0));
    }

    #[test]
    fn no_turbo_and_turbo_stats_need_the_unified_loop_are_taken_once_and_are_off_by_default() {
        let options = parse(&unified_with(&[])).unwrap();
        assert!(!options.no_turbo && !options.turbo_stats);
        let options = parse(&unified_with(&["--no-turbo"])).unwrap();
        assert!(options.no_turbo && !options.turbo_stats);
        let options = parse(&unified_with(&["--turbo-stats"])).unwrap();
        assert!(!options.no_turbo && options.turbo_stats);
        let options = parse(&unified_with(&["--no-turbo", "--turbo-stats"])).unwrap();
        assert!(options.no_turbo && options.turbo_stats);
        assert!(!options.turbo_profile);
        let options = parse(&unified_with(&["--turbo-profile"])).unwrap();
        assert!(options.turbo_profile && !options.turbo_stats && !options.no_turbo);
        for flag in ["--no-turbo", "--turbo-stats", "--turbo-profile"] {
            assert!(parse(&unified_with(&[flag, flag])).is_err(), "{flag} twice");
            let required = [
                "--image",
                "rom.bin",
                "--com1-out",
                "out.com1",
                "--budget",
                "10",
            ];
            for firmware_loop in [&[][..], &["--cpu-loop", "firmware"][..]] {
                let mut given = args(&required);
                given.extend(args(firmware_loop));
                given.extend(args(&[flag]));
                let error = parse(&given).err().unwrap();
                assert!(
                    error.contains(&format!("{flag} requires --cpu-loop unified")),
                    "{firmware_loop:?} {flag}: {error}"
                );
            }
        }
    }

    /// The flags of the removed acceleration engine of the unified loop (the fast path, the
    /// predecoded block cache, the data translation cache and their checks) are gone: the parser
    /// refuses each like any unknown flag, in both loops.
    #[test]
    fn the_removed_flags_of_the_old_unified_engine_are_refused() {
        for flag in [
            "--fast-path",
            "--fast-path-verify",
            "--no-block-cache",
            "--block-cache-prototype",
            "--block-stats",
            "--block-cache-verify",
            "--block-boundary-verify",
            "--data-cache-prototype",
            "--data-cache-verify",
        ] {
            assert!(parse(&unified_with(&[flag])).is_err(), "{flag}");
            let mut firmware_loop = args(&[
                "--image",
                "rom.bin",
                "--com1-out",
                "out.com1",
                "--budget",
                "10",
            ]);
            firmware_loop.push(flag.to_owned());
            assert!(parse(&firmware_loop).is_err(), "{flag}");
        }
    }

    #[test]
    fn op_histogram_file_lists_keys_by_count_with_running_shares_and_sums() {
        let dir = TempDir::new("op-histogram");
        let path = dir.join("h.json");
        let entry = |operation: &str, operands, cpl, count| od_machine::OpHistogramEntry {
            operation: operation.to_owned(),
            operands,
            operand_bytes: 8,
            cpl,
            count,
        };
        let histogram = od_machine::OpHistogramReport {
            entries: vec![
                entry("Mov", "mem", 0, 6),
                entry("Add", "reg", 3, 3),
                entry("Nop", "none", 0, 1),
            ],
            total: 10,
            by_cpl: [7, 0, 0, 3],
        };
        let summary = write_op_histogram(path.to_str().unwrap(), &histogram, 10).unwrap();
        assert_eq!(summary["sum_equals_retired"], json!(true));
        let document: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(document["total"], json!(10));
        assert_eq!(document["by_cpl"]["cpl0"]["count"], json!(7));
        assert_eq!(document["by_cpl"]["cpl3"]["count"], json!(3));
        assert_eq!(document["entries"][0]["key"], json!("Mov/mem/8/cpl0"));
        assert_eq!(document["entries"][1]["cumulative_share"], json!(0.9));
        assert_eq!(document["entries"][2]["cumulative_share"], json!(1.0));
        let mismatch = write_op_histogram(path.to_str().unwrap(), &histogram, 11).unwrap();
        assert_eq!(mismatch["sum_equals_retired"], json!(false));
    }

    #[test]
    fn the_unified_board_has_an_explicit_rtc_base_and_keeps_a_given_one() {
        // S7-31o: without a base the CMOS ports are absent and the kernel cannot read the time.
        let mut config = board_config(None, false, None);
        assert_eq!(config.rtc_base_unix_seconds, None);
        apply_unified(&mut config);
        assert_eq!(config.rtc_base_unix_seconds, Some(1_704_067_200));
        assert!(config.linux_profile && config.acpi_pm && config.acpi_tables && config.pci_ecam);
        let mut given = board_config(None, false, None);
        given.rtc_base_unix_seconds = Some(7);
        apply_unified(&mut given);
        assert_eq!(given.rtc_base_unix_seconds, Some(7));
    }

    #[test]
    fn cpu_loop_selects_the_unified_loop_and_defaults_to_the_firmware_profile() {
        let required = args(&[
            "--image",
            "rom.bin",
            "--com1-out",
            "out.com1",
            "--budget",
            "10",
        ]);
        assert!(!parse(&required).unwrap().unified);
        for (value, unified) in [("unified", true), ("firmware", false)] {
            let mut given = required.clone();
            given.extend(args(&["--cpu-loop", value]));
            assert_eq!(parse(&given).unwrap().unified, unified);
        }
        let mut invalid = required;
        invalid.extend(args(&["--cpu-loop", "kvm"]));
        assert!(
            parse(&invalid)
                .err()
                .unwrap()
                .contains("invalid --cpu-loop")
        );
    }

    #[test]
    fn rdrand_gate_uses_the_unified_guest_cpuid_profile() {
        let board_profile = od_isa::cpuid::CpuidProfile::DiagnosticV1;
        let guest_profile =
            guest_cpuid_profile(Some(od_machine::UnifiedGuest::Windows), board_profile);
        assert_eq!(guest_profile, od_isa::cpuid::CpuidProfile::OdX8664V2Windows);
        assert!(!profile_advertises_rdrand(guest_profile));
    }

    #[test]
    fn cpu_loop_is_refused_where_it_would_be_ignored_or_run_another_loop() {
        let base = |extra: &[&str]| {
            let mut values = args(&[
                "--image",
                "rom.bin",
                "--com1-out",
                "out.com1",
                "--budget",
                "10",
            ]);
            values.extend(args(extra));
            values
        };
        // A repeated option is refused, as for the other options.
        assert!(
            parse(&base(&["--cpu-loop", "unified", "--cpu-loop", "firmware"]))
                .err()
                .unwrap()
                .contains("unexpected or duplicate option --cpu-loop")
        );
        // RIP samples need the observer of the firmware profile loop.
        assert!(
            parse(&base(&["--cpu-loop", "unified", "--sample-rip", "200040"]))
                .err()
                .unwrap()
                .contains("does not support --sample-rip")
        );
        // The reboot paths run the firmware profile loop.
        for extra in [
            &["--fv-app", "reboot", "--reboot-cycles", "2"][..],
            &["--fv-app", "vars", "--nvram-reboot-out", "second.com1"][..],
        ] {
            let mut values = base(&["--cpu-loop", "unified"]);
            values.extend(args(extra));
            assert!(
                parse(&values)
                    .err()
                    .unwrap()
                    .contains("does not combine with --reboot-cycles"),
                "{extra:?}"
            );
        }
        // A marker belongs to the unified loop, and is taken once.
        assert!(
            parse(&base(&["--mark-rip", "200040"]))
                .err()
                .unwrap()
                .contains("--mark-rip requires --cpu-loop unified")
        );
        assert_eq!(
            parse(&base(&["--cpu-loop", "unified", "--mark-rip", "0x200040"]))
                .unwrap()
                .mark_rip,
            Some(0x200040)
        );
        assert!(
            parse(&base(&[
                "--cpu-loop",
                "unified",
                "--mark-rip",
                "200040",
                "--mark-rip",
                "200041"
            ]))
            .is_err()
        );
        assert!(
            parse(&base(&["--cpu-loop", "unified", "--mark-rip", "zz"]))
                .err()
                .unwrap()
                .contains("invalid --mark-rip")
        );
        // The firmware loop with the same options stays accepted.
        assert!(parse(&base(&["--cpu-loop", "firmware", "--sample-rip", "200040"])).is_ok());
    }

    #[test]
    fn peeks_are_parsed_up_to_the_limit_and_need_a_stop_snapshot() {
        let mut requested = args(&[
            "--image",
            "rom.bin",
            "--com1-out",
            "boot.com1",
            "--budget",
            "4",
            "--stop-snapshot",
            "stop.json",
        ]);
        for _ in 0..stop_snapshot::MAX_PEEKS {
            requested.extend(args(&["--peek", "rip_module+f46be0:40"]));
        }
        let peeks = parse(&requested).unwrap().peeks;
        assert_eq!(peeks.len(), stop_snapshot::MAX_PEEKS);
        assert_eq!(
            peeks[0],
            stop_snapshot::Peek {
                base: stop_snapshot::PeekBase::RipModule,
                offset: 0xf4_6be0,
                len: 40,
            }
        );
        requested.extend(args(&["--peek", "1000"]));
        assert!(
            parse(&requested)
                .err()
                .unwrap()
                .contains("unexpected or duplicate option --peek")
        );
    }

    #[test]
    fn firmware_boot_samples_allow_ordered_repeats_in_one_boot_only() {
        let required = args(&[
            "--image",
            "rom.bin",
            "--com1-out",
            "boot.com1",
            "--budget",
            "4",
        ]);
        let mut requested = required.clone();
        for _ in 0..MAX_RIP_SAMPLES {
            requested.extend(args(&["--sample-rip", "0x200040"]));
        }
        assert_eq!(
            parse(&requested).unwrap().sample_rips,
            [0x200040; MAX_RIP_SAMPLES]
        );
        requested.extend(args(&["--sample-rip", "200041"]));
        assert!(parse(&requested).is_err());

        let mut invalid = required.clone();
        invalid.extend(args(&["--sample-rip", "not-hex"]));
        assert!(
            parse(&invalid)
                .err()
                .unwrap()
                .contains("invalid --sample-rip")
        );

        let mut reboot = required;
        reboot.extend(args(&[
            "--sample-rip",
            "200040",
            "--fv-app",
            "vars",
            "--nvram-reboot-out",
            "second.com1",
        ]));
        assert!(
            parse(&reboot)
                .err()
                .unwrap()
                .contains("requires a single boot")
        );
    }

    #[test]
    fn diagnostics_that_the_chosen_loop_would_silently_drop_are_refused() {
        // Both CPU loops feed the journal; xHCI key playback and reboot cycles do not.
        let base = |extra: &[&str]| {
            let mut values = args(&[
                "--image",
                "rom.bin",
                "--com1-out",
                "com1.txt",
                "--budget",
                "10",
            ]);
            values.extend(args(extra));
            values
        };
        let journal = [
            &["--phase-log", "phase.jsonl"][..],
            &["--framebuffer-dir", "frames", "--framebuffer-every", "1"][..],
        ];
        for extra in journal {
            let mut unified = base(&["--cpu-loop", "unified"]);
            unified.extend(args(extra));
            assert!(parse(&unified).is_ok(), "{extra:?}");
            let mut keys = base(&["--xhci", "--xhci-keys", "04"]);
            keys.extend(args(extra));
            assert!(
                parse(&keys)
                    .err()
                    .unwrap()
                    .contains("--xhci-keys cannot be combined with --phase-log"),
                "{extra:?}"
            );
            // The same options alone stay valid, and so do the key watch and the unified loop without a journal.
            assert!(parse(&base(extra)).is_ok(), "{extra:?}");
            let mut cycles = base(&["--fv-app", "reboot", "--reboot-cycles", "2"]);
            cycles.extend(args(extra));
            assert!(
                parse(&cycles)
                    .err()
                    .unwrap()
                    .contains("--reboot-cycles cannot be combined with --stop-snapshot"),
                "{extra:?}"
            );
        }
        let mut cycles = base(&["--fv-app", "reboot", "--reboot-cycles", "2"]);
        cycles.extend(args(&["--stop-snapshot", "stop.json"]));
        assert!(
            parse(&cycles)
                .err()
                .unwrap()
                .contains("--reboot-cycles cannot be combined with --stop-snapshot")
        );
        assert!(parse(&base(&["--xhci", "--xhci-keys", "04"])).is_ok());
        assert!(parse(&base(&["--cpu-loop", "unified"])).is_ok());
        assert!(
            parse(&base(&[
                "--cpu-loop",
                "unified",
                "--stop-snapshot",
                "stop.json"
            ]))
            .is_ok()
        );
        assert!(
            parse(&base(&[
                "--xhci",
                "--xhci-keys",
                "04",
                "--stop-snapshot",
                "stop.json"
            ]))
            .is_ok()
        );
        assert!(parse(&base(&["--fv-app", "reboot", "--reboot-cycles", "2"])).is_ok());
    }

    #[test]
    fn reboot_cycles_need_the_reboot_app_and_exclude_the_other_modes() {
        let required = [
            "--image",
            "rom.bin",
            "--com1-out",
            "first.com1",
            "--budget",
            "4000000",
        ];
        for (extra, expected) in [
            (
                &["--reboot-cycles", "5"][..],
                Some("requires --fv-app reboot"),
            ),
            (
                &["--reboot-cycles", "5", "--fv-app", "vars"][..],
                Some("requires --fv-app reboot"),
            ),
            (
                &["--reboot-cycles", "0", "--fv-app", "reboot"][..],
                Some("invalid --reboot-cycles"),
            ),
            (
                &["--reboot-cycles", "x", "--fv-app", "reboot"][..],
                Some("invalid --reboot-cycles"),
            ),
            (
                &[
                    "--reboot-cycles",
                    "5",
                    "--reboot-kind",
                    "tepid",
                    "--fv-app",
                    "reboot",
                ][..],
                Some("invalid --reboot-kind"),
            ),
            (
                &[
                    "--reboot-cycles",
                    "5",
                    "--fv-app",
                    "reboot",
                    "--nvram-out",
                    "x.nv",
                ][..],
                Some("does not combine"),
            ),
            (
                &[
                    "--reboot-cycles",
                    "5",
                    "--fv-app",
                    "reboot",
                    "--sample-rip",
                    "0x200040",
                ][..],
                Some("does not combine"),
            ),
            (&["--reboot-cycles", "5", "--fv-app", "reboot"][..], None),
        ] {
            let input = args(&[&required[..], extra].concat());
            match expected {
                Some(error) => assert!(parse(&input).err().unwrap().contains(error)),
                None => {
                    let options = parse(&input).unwrap();
                    assert_eq!(options.reboot_cycles, Some(5));
                    assert_eq!(options.reboot_kind, PlatformResetKind::Cold);
                }
            }
        }
        let warm = args(
            &[
                &required[..],
                &[
                    "--reboot-cycles",
                    "2",
                    "--reboot-kind",
                    "warm",
                    "--fv-app",
                    "reboot",
                ][..],
            ]
            .concat(),
        );
        assert_eq!(parse(&warm).unwrap().reboot_kind, PlatformResetKind::Warm);
        // Without the flag the app runs once and stops on its reset.
        let single = args(&[&required[..], &["--fv-app", "reboot"][..]].concat());
        assert_eq!(parse(&single).unwrap().reboot_cycles, None);
    }

    #[test]
    fn nvram_reboot_requires_vars_and_distinct_output_paths() {
        let required = [
            "--image",
            "rom.bin",
            "--com1-out",
            "first.com1",
            "--budget",
            "4000000",
        ];
        for (extra, expected) in [
            (
                &["--nvram-reboot-out", "second.com1"][..],
                Some("requires --fv-app vars"),
            ),
            (
                &["--nvram-reboot-out", "first.com1", "--fv-app", "vars"][..],
                Some("must be distinct"),
            ),
            (
                &["--nvram-reboot-out", "rom.bin", "--fv-app", "vars"][..],
                Some("must be distinct"),
            ),
            (
                &["--nvram-reboot-out", "second.com1", "--fv-app", "vars"][..],
                None,
            ),
        ] {
            let input = args(&[&required[..], extra].concat());
            match expected {
                Some(error) => assert!(parse(&input).err().unwrap().contains(error)),
                None => assert_eq!(
                    parse(&input).unwrap().nvram_reboot_out.as_deref(),
                    Some("second.com1")
                ),
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn nvram_reboot_resolves_rom_and_output_aliases_before_writing() {
        use std::os::unix::fs::symlink;
        let dir = TempDir::new("od-nvram-reboot-paths");
        let rom = dir.join("rom.bin");
        let first = dir.join("first.com1");
        let second = dir.join("second.com1");
        fs::write(&rom, b"original ROM").unwrap();
        let check = |first: &Path, second: &Path| {
            validate_reboot_paths(
                rom.to_str().unwrap(),
                first.to_str().unwrap(),
                second.to_str().unwrap(),
            )
        };
        assert!(check(&first, &second).is_ok());
        assert!(check(&first, &dir.join("./rom.bin")).is_err());
        assert!(check(&first, &dir.join("./first.com1")).is_err());
        fs::hard_link(&rom, &second).unwrap();
        assert!(check(&first, &second).is_err());
        fs::remove_file(&second).unwrap();
        symlink("first.com1", &second).unwrap();
        assert!(check(&first, &second).is_err());
        fs::write(&first, b"first transcript").unwrap();
        assert!(check(&first, &second).is_err());
        assert_eq!(fs::read(&rom).unwrap(), b"original ROM");
        assert_eq!(fs::read(&first).unwrap(), b"first transcript");
    }

    #[test]
    fn fw_stop_is_recognised_only_as_the_last_non_empty_line() {
        // Earlier STOP lines do not count; only the last line is parsed.
        let transcript = b"boot\r\nOD-FW STOP code=0x02 detail=0x0000000000000000\r\n\
            OD-FW STOP code=0x10 detail=0x000000000000000e\r\n";
        assert_eq!(parse_fw_stop(transcript), Some((0x10, 0xe)));
        // Trailing blank lines are ignored.
        assert_eq!(
            parse_fw_stop(b"OD-FW STOP code=0x10 detail=0x000000000000000e\r\n\r\n\r\n"),
            Some((0x10, 0xe))
        );
        // A STOP followed by more text is NOT a STOP.
        assert_eq!(
            parse_fw_stop(b"OD-FW STOP code=0x10 detail=0x000000000000000e\r\nmore\r\n"),
            None
        );
        assert_eq!(
            parse_fw_stop(
                b"OD-FW STOP code=0x10 detail=0x000000000000000e\r\n\
                  OD-FW STOP code=0x10 detail=0x000000000000000e\r\nx"
            ),
            None
        );
        assert_eq!(parse_fw_stop(b"no stop here\r\n"), None);
        assert_eq!(parse_fw_stop(b""), None);
        // Malformed widths and prefixes are not a STOP line.
        assert_eq!(
            parse_fw_stop(b"OD-FW STOP code=0x1 detail=0x0000000000000000\r\n"),
            None
        );
        assert_eq!(parse_fw_stop(b"OD-FW STOP code=0x10 detail=0x1\r\n"), None);
        assert_eq!(
            parse_fw_stop(b"xOD-FW STOP code=0x10 detail=0x0000000000000000\r\n"),
            None
        );
        // A STOP line without the trailing newline still counts.
        assert_eq!(
            parse_fw_stop(b"OD-FW STOP code=0x30 detail=0xffffffffffffffff"),
            Some((0x30, u64::MAX))
        );
    }

    #[test]
    fn arguments_are_strict() {
        let ok = parse(&args(&["--image", "a", "--com1-out", "b", "--budget", "7"])).unwrap();
        assert_eq!(
            (ok.image.as_str(), ok.com1_out.as_str(), ok.budget),
            ("a", "b", 7)
        );
        for bad in [
            args(&[]),
            args(&["--image", "a", "--com1-out", "b"]),
            args(&["--image", "a", "--com1-out", "b", "--budget", "x"]),
            args(&[
                "--image",
                "a",
                "--image",
                "c",
                "--com1-out",
                "b",
                "--budget",
                "1",
            ]),
            args(&["--image", "a", "--com1-out", "b", "--budget"]),
            args(&[
                "--image",
                "a",
                "--com1-out",
                "b",
                "--budget",
                "1",
                "--extra",
                "2",
            ]),
        ] {
            assert!(parse(&bad).is_err(), "{bad:?}");
        }
    }
    fn disks(values: &[&str]) -> Result<Option<(String, bool)>, String> {
        let owned: Vec<String> = values.iter().map(|value| value.to_string()).collect();
        parse_disks(&owned.iter().collect::<Vec<_>>())
    }

    #[test]
    fn disk_option_accepts_one_file_with_an_optional_ro_and_refuses_everything_else() {
        assert_eq!(disks(&[]), Ok(None));
        assert_eq!(
            disks(&["work/stage8/target.raw"]),
            Ok(Some(("work/stage8/target.raw".to_owned(), false)))
        );
        assert_eq!(
            disks(&["work/stage8/media.raw,ro"]),
            Ok(Some(("work/stage8/media.raw".to_owned(), true)))
        );
        assert!(disks(&["a.raw", "b.raw"]).unwrap_err().contains("S8-20"));
        assert!(disks(&[",ro"]).unwrap_err().contains("file path"));
        assert!(
            disks(&["a,b.raw"])
                .unwrap_err()
                .contains("must not contain")
        );
        assert!(
            disks(&["a.raw,rw"])
                .unwrap_err()
                .contains("must not contain")
        );
    }

    #[test]
    fn disk_and_nvme_image_are_exclusive_and_satisfy_storage_apps() {
        let required = ["--image", "rom.bin", "--com1-out", "c", "--budget", "1"];
        let parsed = |extra: &[&str]| parse(&args(&[&required[..], extra].concat()));
        let both = parsed(&["--nvme-image", "a.raw", "--disk", "b.raw"]);
        assert!(both.err().unwrap().contains("mutually exclusive"));
        let disk = parsed(&["--disk", "b.raw", "--fv-app", "blk"]).unwrap();
        assert_eq!(disk.disk.as_deref(), Some("b.raw"));
        assert_eq!(disk.nvme_image, None);
        assert!(matches!(
            disk.nvme_source(),
            Some(NvmeSource::Disk {
                path: "b.raw",
                read_only: false
            })
        ));
        let read_only = parsed(&["--disk", "b.raw,ro", "--fv-app", "blk"]).unwrap();
        assert!(matches!(
            read_only.nvme_source(),
            Some(NvmeSource::Disk {
                path: "b.raw",
                read_only: true
            })
        ));
        let memory = parsed(&["--nvme-image", "a.raw"]).unwrap();
        assert!(matches!(
            memory.nvme_source(),
            Some(NvmeSource::Memory("a.raw"))
        ));
        let missing = parsed(&["--fv-app", "fs"]).err().unwrap();
        assert!(missing.contains("--fv-app fs requires --nvme-image"));
    }

    #[cfg(feature = "s8-20-nvme-fixture")]
    #[test]
    fn display_test_disk_flags_require_the_supported_installed_profile_and_keep_the_system_cache() {
        let digest = "d550d3b77849d56aa0f15ce5ca4bdd6faa2aed3d1e25f3474f61f9642a3b0c7c";
        let required = ["--image", "rom.bin", "--com1-out", "c", "--budget", "1"];
        let valid = [
            &required[..],
            &[
                "--cpu-loop",
                "unified",
                "--guest",
                "windows",
                "--nvme-pci",
                "--vcpus",
                "4",
                "--disk",
                "/tmp/system.raw",
                "--disk-write-cache",
                "/tmp/system.raw",
                "--display-test-disk",
                "/tmp/oddisplay.raw",
                "--display-test-sha256",
                digest,
            ][..],
        ]
        .concat();
        let parsed = parse(&args(&valid)).unwrap();
        assert_eq!(
            parsed.display_test_disk.as_deref(),
            Some("/tmp/oddisplay.raw")
        );
        assert_eq!(parsed.display_test_sha256.as_deref(), Some(digest));
        assert_eq!(parsed.disk_write_cache, vec![0]);

        let mut missing_digest = valid.clone();
        missing_digest.truncate(missing_digest.len() - 2);
        assert!(parse(&args(&missing_digest)).is_err());
        let no_pci = [
            &required[..],
            &[
                "--cpu-loop",
                "unified",
                "--guest",
                "windows",
                "--vcpus",
                "4",
                "--disk",
                "/tmp/system.raw",
                "--display-test-disk",
                "/tmp/oddisplay.raw",
                "--display-test-sha256",
                digest,
            ][..],
        ]
        .concat();
        assert!(parse(&args(&no_pci)).is_err());
        let one_vcpu = [
            &required[..],
            &[
                "--cpu-loop",
                "unified",
                "--guest",
                "windows",
                "--nvme-pci",
                "--disk",
                "/tmp/system.raw",
                "--display-test-disk",
                "/tmp/oddisplay.raw",
                "--display-test-sha256",
                digest,
            ][..],
        ]
        .concat();
        assert!(parse(&args(&one_vcpu)).is_err());
        let installed_defaults = [
            valid.as_slice(),
            &[
                "--parallel",
                "--turbo-order",
                "tso",
                "--reset-restarts",
                "unlimited",
                "--phase-log",
                "phase.jsonl",
                "--stop-snapshot",
                "stop.json",
                "--framebuffer-out",
                "frame.raw",
                "--xhci",
                "--stop-on-sigterm",
                "--stop-on-parent-exit",
            ][..],
        ]
        .concat();
        assert!(parse(&args(&installed_defaults)).is_ok());
    }

    #[test]
    fn disk_write_cache_requires_exactly_one_writable_disk() {
        let required = ["--image", "rom.bin", "--com1-out", "c", "--budget", "1"];
        let parsed = |extra: &[&str]| parse(&args(&[&required[..], extra].concat()));
        assert_eq!(
            parsed(&["--disk", "target", "--disk-write-cache", "target"])
                .unwrap()
                .disk_write_cache,
            vec![0]
        );
        assert!(parsed(&["--disk", "target,ro", "--disk-write-cache", "target"]).is_err());
        assert!(parsed(&["--disk", "target", "--disk-write-cache", "other"]).is_err());
        assert_eq!(
            parsed(&["--disk", "target"]).unwrap().disk_write_cache,
            Vec::<usize>::new()
        );
    }

    #[test]
    #[cfg(feature = "s8-20-nvme-fixture")]
    fn write_cache_flags_are_bounded_unique_and_match_every_data_disk() {
        let base = [
            "--budget",
            "1",
            "--vcpus",
            "2",
            "--nvme-pci",
            "--parallel",
            "--reset-restarts",
            "unlimited",
            "--disk",
            "/vm/disks/system.raw",
            "--data-disk",
            "/vm/disks/data-a.raw",
            "--data-disk",
            "/vm/disks/data-b.raw",
            "--data-disk",
            "/vm/disks/data-c.raw",
        ];
        let mut all = base.to_vec();
        all.extend([
            "--disk-write-cache",
            "/vm/disks/data-c.raw",
            "--disk-write-cache",
            "/vm/disks/system.raw",
            "--disk-write-cache",
            "/vm/disks/data-b.raw",
            "--disk-write-cache",
            "/vm/disks/data-a.raw",
        ]);
        assert_eq!(
            unified_with_args(&all).unwrap().disk_write_cache,
            vec![0, 1, 2, 3]
        );
        let mut duplicate = base.to_vec();
        duplicate.extend([
            "--disk-write-cache",
            "/vm/disks/data-a.raw",
            "--disk-write-cache",
            "/vm/disks/data-a.raw",
        ]);
        assert!(unified_with_args(&duplicate).is_err());
        let mut unknown = base.to_vec();
        unknown.extend(["--disk-write-cache", "/vm/disks/data-missing.raw"]);
        assert!(unified_with_args(&unknown).is_err());
        let mut too_many = all.clone();
        too_many.extend(["--disk-write-cache", "/vm/disks/system.raw"]);
        assert!(unified_with_args(&too_many).is_err());
        assert!(
            parse(&args(&[
                "--image",
                "r",
                "--com1-out",
                "c",
                "--budget",
                "1",
                "--disk",
                "x,ro",
                "--disk-write-cache",
                "x"
            ]))
            .is_err()
        );
    }

    #[test]
    fn terminal_flush_attempts_all_cached_disks_and_reports_every_result() {
        let mut called = Vec::new();
        let outcomes = flush_cached_disks(&[0, 1, 2, 3], |ordinal| {
            called.push(ordinal);
            if ordinal == 0 || ordinal == 2 {
                Err(format!("failure-{ordinal}"))
            } else {
                Ok(())
            }
        });
        assert_eq!(called, vec![0, 1, 2, 3]);
        let mut report = json!({});
        mark_cache_flush(&mut report, &outcomes);
        assert_eq!(report["nvme_write_cache"]["ordinal"], 0);
        assert_eq!(report["nvme_write_cache"]["terminal_flush"], "error");
        assert_eq!(
            report["nvme_write_cache_extra"].as_array().unwrap().len(),
            3
        );
        assert_eq!(report["nvme_write_cache_extra"][0]["terminal_flush"], "ok");
        assert_eq!(report["nvme_write_cache_extra"][1]["error"], "failure-2");
        assert_eq!(report["nvme_write_cache_extra"][2]["ordinal"], 3);
        let mut empty = json!({});
        mark_cache_flush(&mut empty, &[]);
        assert!(empty.get("nvme_write_cache").is_none());
    }

    #[cfg(all(
        target_os = "macos",
        target_arch = "aarch64",
        feature = "s8-20-nvme-fixture"
    ))]
    #[test]
    fn four_cached_controllers_are_all_flushed_on_terminal_failure() {
        struct FlushProbe {
            index: usize,
            seen: std::sync::Arc<std::sync::Mutex<Vec<usize>>>,
        }
        impl od_machine::NvmeBackend for FlushProbe {
            fn sector_count(&self) -> u64 {
                16
            }
            fn read_sectors(
                &mut self,
                _: u64,
                _: &mut [u8],
            ) -> Result<(), od_machine::BackendError> {
                Ok(())
            }
            fn write_sectors(&mut self, _: u64, _: &[u8]) -> Result<(), od_machine::BackendError> {
                Ok(())
            }
            fn flush(&mut self) -> Result<(), od_machine::BackendError> {
                self.seen.lock().unwrap().push(self.index);
                if self.index == 1 {
                    Err(od_machine::BackendError::Io)
                } else {
                    Ok(())
                }
            }
        }
        let dir = TempDir::new("nvme-four-terminal");
        let rom = rom_with_code_and_minor(&[0xf4], u16::MAX);
        let mut config = board_config(None, false, None);
        apply_unified(&mut config);
        config.nvme_pci = true;
        config.nvme = vec![
            od_machine::NvmeConfig::default(),
            data_disk_identity("data-a.raw"),
            data_disk_identity("data-b.raw"),
            data_disk_identity("data-c.raw"),
        ];
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let backends = (0..4)
            .map(|index| {
                (
                    Box::new(FlushProbe {
                        index,
                        seen: seen.clone(),
                    }) as Box<dyn od_machine::NvmeBackend + Send>,
                    false,
                )
            })
            .collect();
        let mut diagnostics = Diagnostics {
            disk_write_cache: vec![0, 1, 2, 3],
            retained_backends: backends,
            display_test_snapshot: None,
            extra_disks: vec![
                ("a".into(), false),
                ("b".into(), false),
                ("c".into(), false),
            ],
            ..Diagnostics::default()
        };
        let outcome = boot(
            &rom,
            &config,
            100,
            dir.join("com1").to_str().unwrap(),
            Some(NvmeSource::Disk {
                path: "system",
                read_only: false,
            }),
            &[],
            &mut diagnostics,
            None,
            None,
            &[],
            None,
            &[],
        );
        let Err((report, code)) = outcome else {
            panic!("a failed flush must fail the boot");
        };
        assert_eq!(code, 5);
        assert_eq!(report["error"]["kind"], "nvme_flush");
        assert_eq!(*seen.lock().unwrap(), vec![0, 1, 2, 3]);
        assert_eq!(report["nvme_write_cache"]["terminal_flush"], "ok");
        assert_eq!(
            report["nvme_write_cache_extra"][0]["terminal_flush"],
            "error"
        );
        assert_eq!(report["nvme_write_cache_extra"][2]["terminal_flush"], "ok");
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[test]
    fn failed_terminal_cache_flush_refuses_completed_run() {
        struct FailingFlush;
        impl od_machine::NvmeBackend for FailingFlush {
            fn sector_count(&self) -> u64 {
                16
            }
            fn read_sectors(
                &mut self,
                _: u64,
                _: &mut [u8],
            ) -> Result<(), od_machine::BackendError> {
                Ok(())
            }
            fn write_sectors(&mut self, _: u64, _: &[u8]) -> Result<(), od_machine::BackendError> {
                Ok(())
            }
            fn flush(&mut self) -> Result<(), od_machine::BackendError> {
                Err(od_machine::BackendError::Io)
            }
        }
        let dir = TempDir::new("nvme-terminal-flush");
        let rom = rom_with_code_and_minor(&[0xf4], u16::MAX);
        let mut config = board_config(None, false, None);
        config.nvme.push(Default::default());
        let mut diagnostics = Diagnostics {
            disk_write_cache: vec![0],
            retained_backends: vec![(Box::new(FailingFlush), false)],
            stop_snapshot: Some(dir.join("stop.json").to_string_lossy().into_owned()),
            journal_config: Some(JournalConfig {
                phase_log: Some(dir.join("phase.jsonl")),
                frames: None,
            }),
            ..Diagnostics::default()
        };
        let outcome = boot(
            &rom,
            &config,
            100,
            dir.join("com1").to_str().unwrap(),
            Some(NvmeSource::Disk {
                path: "unused",
                read_only: false,
            }),
            &[],
            &mut diagnostics,
            None,
            None,
            &[],
            None,
            &[],
        );
        let Err((report, code)) = outcome else {
            panic!("failed flush must refuse the run")
        };
        assert_eq!(code, 5);
        assert_eq!(report["error"]["kind"], "nvme_flush");
        assert_ne!(report["status"], "completed");
        assert!(report.get("tpm_state").is_none());
        assert_eq!(report["pre_flush_status"], "completed");
        assert_eq!(report["stop_snapshot"]["written"], true);
        assert!(dir.join("com1").is_file());
        assert!(dir.join("stop.json").is_file());
        assert!(dir.join("phase.jsonl").is_file());
    }

    #[test]
    fn disk_must_not_alias_firmware_or_nvram_files() {
        let dir = TempDir::new("od-disk-paths");
        let (rom, nvram, disk) = (dir.join("rom.bin"), dir.join("vars.bin"), dir.join("d.raw"));
        for path in [&rom, &nvram, &disk] {
            fs::write(path, b"x").unwrap();
        }
        let mut options = parse(&args(&[
            "--image",
            rom.to_str().unwrap(),
            "--com1-out",
            dir.join("c").to_str().unwrap(),
            "--budget",
            "1",
            "--disk",
            disk.to_str().unwrap(),
        ]))
        .unwrap();
        assert!(validate_nvme_paths(disk.to_str().unwrap(), &options).is_ok());
        assert!(validate_nvme_paths(rom.to_str().unwrap(), &options).is_err());
        options.nvram_in = Some(nvram.to_str().unwrap().to_owned());
        assert!(validate_nvme_paths(nvram.to_str().unwrap(), &options).is_err());
        // The read-only in-memory input keeps its old rules: only outputs conflict.
        options.disk = None;
        options.nvme_image = Some(rom.to_str().unwrap().to_owned());
        assert!(validate_nvme_paths(rom.to_str().unwrap(), &options).is_ok());
    }

    /// Boots a halting synthetic ROM with the file attached through the same
    /// `boot` path as the CLI, then drives a real NVMe write by MMIO.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    fn boot_with_disk(rom: &[u8], com1: &Path, disk: &str) -> Result<BootRun, (Value, u8)> {
        boot_with_disk_mode(rom, com1, disk, false)
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    fn boot_with_disk_mode(
        rom: &[u8],
        com1: &Path,
        disk: &str,
        read_only: bool,
    ) -> Result<BootRun, (Value, u8)> {
        let config = FirmwareBoardConfig {
            nvme: vec![Default::default()],
            ..board_config(None, false, None)
        };
        boot(
            rom,
            &config,
            4,
            com1.to_str().unwrap(),
            Some(NvmeSource::Disk {
                path: disk,
                read_only,
            }),
            &[],
            &mut Diagnostics::default(),
            None,
            None,
            &[],
            None,
            &[],
        )
    }

    /// S7-32 diagnostic: every failure after the boot leaves through `write_boot_outputs`, which
    /// marks the report of a `--device-errors log` run: the `--framebuffer-out` path that aliases
    /// COM1 (the check after the boot), `NVRAM was not bound` (a board without NVRAM), and an
    /// `--acpi-out` whose application did not complete — a report the runner turns into `error`,
    /// with exit code 5, not the 7 the run had (it absorbed a refusal). `stop` adds nothing.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[test]
    fn every_failure_after_the_boot_keeps_the_mark_and_an_error_has_code_5() {
        // mov dx, 0x1234 (no device); in al, dx; hlt
        let rom = rom_with_code(&[0x66, 0xBA, 0x34, 0x12, 0xEC, 0xF4]);
        let dir = std::env::temp_dir().join(format!("od-runner-outputs-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let com1 = dir.join("com1.txt");
        let com1 = com1.to_str().unwrap();
        let mut config = board_config(None, false, None);
        apply_unified(&mut config);
        assert!(config.nvram.is_none(), "the board binds no NVRAM");
        let outputs: [(&[&str], &str, &str, u8); 3] = [
            (&["--framebuffer-out", com1], "paths", "invalid_input", 3),
            (&["--nvram-out", "nvram.out"], "nvram_out", "run_error", 5),
            (
                &["--fv-app", "acpi", "--acpi-out", "acpi.out"],
                "acpi_out",
                "error",
                5,
            ),
        ];
        for (extra, kind, status, code) in outputs {
            for mode in ["log", "stop"] {
                let mut arguments = args(&[
                    "--image",
                    "rom.bin",
                    "--com1-out",
                    com1,
                    "--budget",
                    "100",
                    "--cpu-loop",
                    "unified",
                    "--device-errors",
                    mode,
                ]);
                arguments.extend(args(extra));
                let options = parse(&arguments).unwrap();
                let mut diagnostics = Diagnostics {
                    device_error_limit: options.device_error_limit,
                    ..Diagnostics::default()
                };
                let mut first = boot(
                    &rom,
                    &config,
                    100,
                    com1,
                    None,
                    &[],
                    &mut diagnostics,
                    Some(od_machine::UnifiedGuest::Linux),
                    None,
                    &[],
                    None,
                    &[],
                )
                .unwrap_or_else(|(value, _)| panic!("{value}"));
                // The boot itself: a refusal absorbed in log mode, a stop on it in stop mode.
                assert_eq!(first.code, if mode == "log" { 7 } else { 5 });
                let (value, got) = write_boot_outputs(&options, &mut first)
                    .expect_err("the output fails after the boot");
                assert_eq!(got, code, "{kind} {mode}: {value}");
                assert_eq!(value["status"], status, "{kind} {mode}: {value}");
                assert_eq!(value["error"]["kind"], kind, "{kind} {mode}: {value}");
                if mode == "log" {
                    assert_eq!(value["diagnostic_run"], true, "{kind}: {value}");
                    assert_eq!(value["device_errors"]["events"], 1, "{kind}: {value}");
                } else {
                    assert!(value.get("diagnostic_run").is_none(), "{kind}: {value}");
                    assert!(value.get("device_errors").is_none(), "{kind}: {value}");
                }
            }
        }
        // The codes of a report turned into `error`: at least 5, a firmware stop keeps its 6.
        assert_eq!(
            [0, 5, 6, 7].map(error_exit_code),
            [5, 5, 6, 5],
            "7 (completed with absorbed refusals) becomes the 5 of error"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    /// Unified capture is raw guest memory, so an uninitialized table remains invalid evidence.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[test]
    fn unified_acpi_output_does_not_invent_uninitialized_tables() {
        let rom = rom_with_code(&[0xf4]);
        let dir = std::env::temp_dir().join(format!("od-runner-empty-acpi-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let com1 = dir.join("com1.txt");
        let acpi = dir.join("acpi.bin");
        let options = parse(&args(&[
            "--image",
            "rom.bin",
            "--com1-out",
            com1.to_str().unwrap(),
            "--budget",
            "100",
            "--cpu-loop",
            "unified",
            "--guest",
            "windows",
            "--acpi-out",
            acpi.to_str().unwrap(),
        ]))
        .unwrap();
        let mut config = board_config(None, false, None);
        apply_unified(&mut config);
        let mut first = boot(
            &rom,
            &config,
            100,
            com1.to_str().unwrap(),
            None,
            &[],
            &mut Diagnostics::default(),
            Some(od_machine::UnifiedGuest::Windows),
            None,
            &[],
            None,
            &[],
        )
        .unwrap_or_else(|(value, _)| panic!("{value}"));
        write_boot_outputs(&options, &mut first).unwrap();
        let bytes = fs::read(acpi).unwrap();
        assert!(!bytes.windows(8).any(|bytes| bytes == b"RSD PTR "));
        fs::remove_dir_all(dir).unwrap();
    }

    /// S7-32 slice R: a `--cr0-log` run carries `cr0_writes` in every report (here the run error
    /// of the unified loop on a board without the Linux profile), and adds no diagnostic mark; a
    /// run without it has no such field.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[test]
    fn a_cr0_log_run_reports_the_journal_and_is_no_diagnostic_run() {
        let rom = halting_rom();
        let dir = std::env::temp_dir().join(format!("od-runner-cr0-log-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let com1 = dir.join("com1.txt");
        let config = board_config(None, false, None);
        for limit in [Some(4), None] {
            let mut diagnostics = Diagnostics {
                cr0_log: limit,
                ..Diagnostics::default()
            };
            let result = boot(
                &rom,
                &config,
                100,
                com1.to_str().unwrap(),
                None,
                &[],
                &mut diagnostics,
                Some(od_machine::UnifiedGuest::Windows),
                None,
                &[],
                None,
                &[],
            );
            let Err((value, _)) = result else {
                panic!("the unified loop refuses a board without the Linux profile");
            };
            assert!(value.get("diagnostic_run").is_none(), "{value}");
            if limit.is_some() {
                assert_eq!(value["cr0_writes"]["limit"], 4, "{value}");
                assert_eq!(value["cr0_writes"]["count"], 0, "{value}");
                assert_eq!(value["cr0_writes"]["entries"], json!([]), "{value}");
            } else {
                assert!(value.get("cr0_writes").is_none(), "{value}");
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }

    /// S7-32 slice W: a `--tpm-log` run carries the CRB command log in every report: the boot of a
    /// ROM that never reaches the CRB reports none, a command the test then starts through the
    /// window is reported with its code and response code; a run without the flag has no field.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[test]
    fn a_tpm_log_run_reports_the_crb_commands_and_a_run_without_it_does_not() {
        use od_machine::{AccessWidth, GuestPhysicalAddress, TPM_CRB_BASE};
        // The TPM device descriptor needs a ROM that declares handoff minor 13.
        let rom = rom_with_code_and_minor(&[0xf4], 13);
        let dir = TempDir::new("od-runner-tpm-log");
        let com1 = dir.join("com1.txt");
        let tpm = TpmConfig {
            entropy: vec![0x5a; 48],
            snapshot: None,
        };
        let config = board_config(None, false, Some(tpm));
        // TPM2_Startup(TPM_SU_CLEAR) in dwords, little endian as the CPU stores them.
        let startup: [u32; 3] = [0x0000_0180, 0x0000_0c00, 0x0000_4401];
        for tpm_log in [true, false] {
            let mut diagnostics = Diagnostics {
                tpm_log,
                ..Diagnostics::default()
            };
            let mut first = boot(
                &rom,
                &config,
                4,
                com1.to_str().unwrap(),
                None,
                &[],
                &mut diagnostics,
                None,
                None,
                &[],
                None,
                &[],
            )
            .unwrap_or_else(|(value, _)| panic!("{value}"));
            assert_eq!(first.code, 0, "{}", first.report);
            if tpm_log {
                assert_eq!(
                    first.report["tpm_log"],
                    json!({"limit": 256, "count": 0, "entries": [], "register_accesses": []})
                );
            } else {
                assert!(first.report.get("tpm_log").is_none(), "{}", first.report);
            }
            let bus = first.board.bus_mut();
            let mut write = |offset: u64, value: u32| {
                bus.write_physical(
                    GuestPhysicalAddress::new(TPM_CRB_BASE + offset),
                    AccessWidth::Dword,
                    u64::from(value),
                    |_| {},
                )
                .unwrap()
            };
            write(0x08, 1); // TPM_LOC_CTRL: requestAccess
            write(0x40, 1); // TPM_CRB_CTRL_REQ: cmdReady
            for (index, word) in startup.iter().enumerate() {
                write(0x80 + 4 * index as u64, *word);
            }
            write(0x4c, 1); // TPM_CRB_CTRL_START
            let mut value = json!({});
            mark_device_error_diagnostic(&mut value, &first.board, None, tpm_log);
            if tpm_log {
                let log = &value["tpm_log"];
                assert_eq!(log["count"], 1, "{value}");
                assert_eq!(log["entries"][0]["command"], "0x00000144", "{value}");
                assert_eq!(log["entries"][0]["response"], "0x00000000", "{value}");
                assert!(log["entries"][0]["virtual_ns"].is_u64(), "{value}");
                let counters: Vec<_> = log["register_accesses"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|access| {
                        (
                            access["locality"].as_u64().unwrap(),
                            access["offset"].as_str().unwrap().to_owned(),
                            access["op"].as_str().unwrap().to_owned(),
                            access["count"].as_u64().unwrap(),
                        )
                    })
                    .collect();
                let expected = [("0x008", 1), ("0x040", 1), ("0x080", 3), ("0x04c", 1)];
                assert_eq!(
                    counters,
                    expected.map(|(offset, count)| (
                        0,
                        offset.to_owned(),
                        "write".to_owned(),
                        count
                    )),
                    "{value}"
                );
            } else {
                assert_eq!(value, json!({}));
            }
        }
    }

    /// S7-32 slice W: `tpm_log` counts every command and lists the first 256 only.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[test]
    fn a_tpm_log_report_counts_every_command_and_lists_the_first_256() {
        use od_machine::{AccessWidth, GuestPhysicalAddress, TPM_CRB_BASE};
        let rom = rom_with_code_and_minor(&[0xf4], 13);
        let dir = TempDir::new("od-runner-tpm-log-limit");
        let com1 = dir.join("com1.txt");
        let tpm = TpmConfig {
            entropy: vec![0x5b; 48],
            snapshot: None,
        };
        let config = board_config(None, false, Some(tpm));
        let mut diagnostics = Diagnostics {
            tpm_log: true,
            ..Diagnostics::default()
        };
        let mut first = boot(
            &rom,
            &config,
            4,
            com1.to_str().unwrap(),
            None,
            &[],
            &mut diagnostics,
            None,
            None,
            &[],
            None,
            &[],
        )
        .unwrap_or_else(|(value, _)| panic!("{value}"));
        // TPM2_Startup(TPM_SU_CLEAR) in dwords; the second and later ones get TPM_RC_INITIALIZE.
        let startup: [u32; 3] = [0x0000_0180, 0x0000_0c00, 0x0000_4401];
        let bus = first.board.bus_mut();
        let mut write = |offset: u64, value: u32| {
            bus.write_physical(
                GuestPhysicalAddress::new(TPM_CRB_BASE + offset),
                AccessWidth::Dword,
                u64::from(value),
                |_| {},
            )
            .unwrap()
        };
        write(0x08, 1);
        for _ in 0..300 {
            write(0x40, 2);
            write(0x40, 1);
            for (index, word) in startup.iter().enumerate() {
                write(0x80 + 4 * index as u64, *word);
            }
            write(0x4c, 1);
        }
        let mut value = json!({});
        mark_device_error_diagnostic(&mut value, &first.board, None, true);
        let log = &value["tpm_log"];
        assert_eq!(
            (log["limit"].as_u64(), log["count"].as_u64()),
            (Some(256), Some(300))
        );
        let entries = log["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 256);
        assert_eq!(entries[0]["response"], "0x00000000");
        assert!(
            entries[1..]
                .iter()
                .all(|entry| entry["command"] == "0x00000144" && entry["response"] == "0x00000100"),
            "{log}"
        );
    }

    /// S7-32 diagnostic: a `--device-errors log` run that fails in the run itself (`run_error`;
    /// here the unified loop refuses a board without the Linux profile) still says that it is a
    /// diagnostic and carries the log; a `stop` run gets neither field.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[test]
    fn a_run_error_of_a_device_errors_log_run_keeps_the_diagnostic_mark() {
        let rom = halting_rom();
        let dir = std::env::temp_dir().join(format!("od-runner-run-error-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let com1 = dir.join("com1.txt");
        let config = board_config(None, false, None);
        for limit in [Some(5), None] {
            let mut diagnostics = Diagnostics {
                device_error_limit: limit,
                ..Diagnostics::default()
            };
            let result = boot(
                &rom,
                &config,
                100,
                com1.to_str().unwrap(),
                None,
                &[],
                &mut diagnostics,
                Some(od_machine::UnifiedGuest::Windows),
                None,
                &[],
                None,
                &[],
            );
            let Err((value, code)) = result else {
                panic!("the unified loop refuses a board without the Linux profile");
            };
            assert_eq!((value["status"].as_str(), code), (Some("run_error"), 5));
            if limit.is_some() {
                assert_eq!(value["diagnostic_run"], true, "{value}");
                assert_eq!(value["device_errors"]["events"], 0, "{value}");
                assert_eq!(value["device_errors"]["event_limit"], 5, "{value}");
            } else {
                assert!(value.get("diagnostic_run").is_none(), "{value}");
                assert!(value.get("device_errors").is_none(), "{value}");
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    fn halting_rom() -> Vec<u8> {
        rom_with_code(&[0xf4]) // hlt
    }

    /// The ROM of [`halting_rom`] with `code` at its entry.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    fn rom_with_code(code: &[u8]) -> Vec<u8> {
        // The NVMe handoff descriptor needs a ROM that declares its minor version.
        rom_with_code_and_minor(code, 12)
    }

    /// [`rom_with_code`] with the handoff minor version the ROM declares.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    fn rom_with_code_and_minor(code: &[u8], handoff_minor_max: u16) -> Vec<u8> {
        const IMAGE_BYTES: usize = 0x40_0000;
        let mut image = vec![0u8; IMAGE_BYTES];
        image[..8].copy_from_slice(b"ODFWIMG1");
        image[0x08..0x0C].copy_from_slice(&1u32.to_le_bytes());
        image[0x0C..0x10].copy_from_slice(&0x40u32.to_le_bytes());
        image[0x10..0x18].copy_from_slice(&(IMAGE_BYTES as u64).to_le_bytes());
        image[0x18..0x20].copy_from_slice(&0x0020_0000u64.to_le_bytes());
        image[0x20..0x28].copy_from_slice(&0x40u64.to_le_bytes());
        image[0x28..0x2A].copy_from_slice(&1u16.to_le_bytes());
        image[0x2a..0x2c].copy_from_slice(&handoff_minor_max.to_le_bytes());
        image[0x40..0x40 + code.len()].copy_from_slice(code);
        let mut crc = 0xFFFF_FFFFu32;
        for &byte in &image {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        image[0x30..0x34].copy_from_slice(&(!crc).to_le_bytes());
        image
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[test]
    fn disk_backend_keeps_guest_writes_across_restart_and_locks_the_file() {
        let dir = TempDir::new("od-disk-restart");
        let (disk_path, com1) = (dir.join("disk.raw"), dir.join("c1"));
        let disk = disk_path.to_str().unwrap();
        let rom = halting_rom();
        // A sparse 1 MiB image: set_len only, no data written.
        let file = File::create(&disk_path).unwrap();
        file.set_len(1 << 20).unwrap();
        drop(file);

        let mut first = boot_with_disk(&rom, &com1, disk)
            .unwrap_or_else(|(value, _)| panic!("first boot: {value}"));
        // A second writer on the same file is refused while the first lives.
        let (busy, code) = boot_with_disk(&rom, &com1, disk)
            .err()
            .expect("second writer");
        assert_eq!(code, 3);
        assert_eq!(busy["error"]["kind"], "disk");
        assert!(busy["error"]["detail"].as_str().unwrap().contains("locked"));
        // The guest-visible write goes through the controller to the file.
        let nvme = first.board.nvme().unwrap();
        crate::s5_nvme_stand::drive_nvme(&mut first.board, &nvme).unwrap();
        drop(nvme);
        drop(first);

        // Restart: the lock is gone and the sector written before is in the file.
        let bytes = fs::read(&disk_path).unwrap();
        assert_eq!(bytes.len(), 1 << 20);
        assert_eq!(
            &bytes[..512],
            crate::s5_nvme_stand::write_pattern().as_slice()
        );
        assert!(bytes[512..].iter().all(|byte| *byte == 0));
        let again = boot_with_disk(&rom, &com1, disk).ok().expect("restart");
        drop(again);
        assert_eq!(fs::read(&disk_path).unwrap(), bytes);
        // The runner never creates the image.
        let missing = dir.join("missing.raw");
        let error = boot_with_disk(&rom, &com1, missing.to_str().unwrap())
            .err()
            .expect("missing image");
        assert_eq!(error.0["error"]["kind"], "disk");
        assert!(!missing.exists());
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[test]
    fn read_only_disk_refuses_guest_writes_and_leaves_the_file_unchanged() {
        let dir = TempDir::new("od-disk-ro");
        let (disk_path, com1) = (dir.join("media.raw"), dir.join("c1"));
        let disk = disk_path.to_str().unwrap();
        let rom = halting_rom();
        // Content that the stand's write pattern at LBA 0 would visibly change.
        let content: Vec<u8> = (0..1usize << 20).map(|index| (index % 251) as u8).collect();
        fs::write(&disk_path, &content).unwrap();
        let hash_before = sha256_hex(&content);

        let mut first = boot_with_disk_mode(&rom, &com1, disk, true)
            .unwrap_or_else(|(value, _)| panic!("read-only boot: {value}"));
        // Readers share the file; a writer is refused while a reader lives.
        let second = boot_with_disk_mode(&rom, &com1, disk, true)
            .ok()
            .expect("a second read-only run shares the file");
        drop(second);
        let (busy, code) = boot_with_disk(&rom, &com1, disk)
            .err()
            .expect("a writer next to a reader");
        assert_eq!(code, 3);
        assert_eq!(busy["error"]["kind"], "disk");
        assert!(busy["error"]["detail"].as_str().unwrap().contains("locked"));
        // The stand writes sector 0: the controller refuses it with Namespace is
        // Write Protected (generic 0x20, DNR = 1).
        let nvme = first.board.nvme().unwrap();
        let error = crate::s5_nvme_stand::drive_nvme(&mut first.board, &nvme)
            .err()
            .expect("the guest write must be refused");
        let status = error
            .strip_prefix("NVMe command completed with status 0x")
            .and_then(|hex| u32::from_str_radix(hex, 16).ok())
            .unwrap_or_else(|| panic!("unexpected error: {error}"));
        assert_eq!(status & 0x07FF, 0x020, "SCT 0, SC 0x20: {error}");
        assert_ne!(status & 0x4000, 0, "DNR is set: {error}");
        drop(nvme);
        drop(first);

        let after = fs::read(&disk_path).unwrap();
        assert_eq!(sha256_hex(&after), hash_before);
        assert_eq!(after, content);
        // Once the reader is gone a writer can lock the file again.
        drop(
            boot_with_disk(&rom, &com1, disk)
                .ok()
                .expect("writer after the reader"),
        );
    }

    fn unified_with_args(extra: &[&str]) -> Result<Options, String> {
        let mut values = vec![
            "--image",
            "rom.bin",
            "--com1-out",
            "c",
            "--cpu-loop",
            "unified",
            "--guest",
            "windows",
        ];
        values.extend_from_slice(extra);
        parse(&args(&values))
    }

    /// The three disk sets of the install route run in `--parallel`, with and without the xHCI and its
    /// channels, together with a phase log and `--reset-restarts` (what `windows-install run` passes).
    #[test]
    #[cfg(feature = "s8-20-nvme-fixture")]
    fn every_disk_set_of_the_install_route_is_accepted_in_parallel() {
        let sets: [&[&str]; 3] = [
            &["--disk", "target"],
            &["--disk", "media,ro", "--disk", "target"],
            &[
                "--disk", "media,ro", "--disk", "target", "--disk", "payload",
            ],
        ];
        for (index, disks) in sets.iter().enumerate() {
            for xhci in [false, true] {
                for restarts in [false, true] {
                    let mut values = vec![
                        "--budget",
                        "unlimited",
                        "--vcpus",
                        "2",
                        "--nvme-pci",
                        "--parallel",
                        "--phase-log",
                        "p.jsonl",
                    ];
                    values.extend_from_slice(disks);
                    if xhci {
                        values.extend(["--xhci", "--input-fd", "6", "--frame-shm-fd", "7"]);
                    }
                    if restarts {
                        values.extend(["--reset-restarts", "unlimited"]);
                    }
                    let options = unified_with_args(&values).unwrap_or_else(|error| {
                        panic!("disk set {index}, xhci {xhci}, restarts {restarts}: {error}")
                    });
                    assert!(options.parallel && options.xhci == xhci);
                }
            }
        }
        // Not accepted: three or more extra disks, or one vCPU in parallel.
        assert!(
            unified_with_args(&[
                "--vcpus",
                "2",
                "--nvme-pci",
                "--parallel",
                "--disk",
                "a",
                "--disk",
                "b",
                "--disk",
                "c",
                "--disk",
                "d",
                "--budget",
                "1"
            ])
            .is_err()
        );
    }

    #[test]
    #[cfg(feature = "s8-20-nvme-fixture")]
    fn windows_data_disks_accept_three_with_restart_and_reject_legacy_four() {
        let base = [
            "--budget",
            "1",
            "--vcpus",
            "2",
            "--nvme-pci",
            "--parallel",
            "--reset-restarts",
            "unlimited",
            "--disk",
            "/vm/disks/system.raw",
        ];
        let mut args = base.to_vec();
        args.extend([
            "--data-disk",
            "/vm/disks/data-a.raw",
            "--data-disk",
            "/vm/disks/data-b.raw",
            "--data-disk",
            "/vm/disks/data-c.raw",
        ]);
        let parsed = unified_with_args(&args).unwrap();
        assert_eq!(parsed.data_disks.len(), 3);
        assert_eq!(parsed.extra_disks.len(), 3);
        for bad in [
            "/vm/disks/system.raw",
            "/vm/disks/data-UP.raw",
            "../data-ok.raw",
        ] {
            let mut invalid = base.to_vec();
            invalid.extend(["--data-disk", bad]);
            assert!(unified_with_args(&invalid).is_err());
        }
        let mut duplicate = base.to_vec();
        duplicate.extend([
            "--data-disk",
            "/vm/disks/data-a.raw",
            "--data-disk",
            "/vm/disks/data-a.raw",
        ]);
        assert!(unified_with_args(&duplicate).is_err());
        let mut cached = base.to_vec();
        cached.extend([
            "--data-disk",
            "/vm/disks/data-a.raw",
            "--disk-write-cache",
            "/vm/disks/data-a.raw",
        ]);
        assert_eq!(
            unified_with_args(&cached).unwrap().disk_write_cache,
            vec![1]
        );
        let mut legacy = base.to_vec();
        legacy.extend(["--disk", "a", "--disk", "b", "--disk", "c"]);
        assert!(unified_with_args(&legacy).is_err());
    }

    #[test]
    fn data_disk_identity_is_stable_independent_of_ordinal() {
        let a = data_disk_identity("data-a.raw");
        let b = data_disk_identity("data-b.raw");
        let again = data_disk_identity("data-a.raw");
        assert_eq!(a.serial, again.serial);
        assert_eq!(a.namespace_uuid, again.namespace_uuid);
        assert_ne!(a.serial, b.serial);
        assert_ne!(a.serial, od_machine::NvmeConfig::default().serial);
        assert_ne!(a.namespace_uuid, b.namespace_uuid);
    }

    #[test]
    fn stop_on_sigterm_and_an_unlimited_budget_are_parsed() {
        let options =
            unified_with_args(&["--budget", "unlimited", "--stop-on-sigterm", "--vcpus", "2"])
                .unwrap();
        assert!(options.stop_on_sigterm);
        assert_eq!(options.budget, UNLIMITED_BUDGET);
        assert_eq!(budget_json(UNLIMITED_BUDGET), json!("unlimited"));
        assert_eq!(budget_json(7), json!(7));
        // A given budget keeps its number; the flag is off unless asked for.
        let options = unified_with_args(&["--budget", "12345"]).unwrap();
        assert!(!options.stop_on_sigterm);
        assert_eq!(options.budget, 12345);
        // Neither a number nor the word.
        assert!(unified_with_args(&["--budget", "Unlimited"]).is_err());
        assert!(unified_with_args(&["--budget", "-1"]).is_err());
        // Twice, and outside the unified loop, is refused.
        assert!(
            unified_with_args(&[
                "--budget",
                "1",
                "--stop-on-sigterm",
                "--stop-on-sigterm",
                "--vcpus",
                "2"
            ])
            .is_err()
        );
        // Multi-vCPU Windows loops poll it; the single-vCPU Windows loop has no periodic boundary.
        assert!(unified_with_args(&["--budget", "1", "--stop-on-sigterm"]).is_err());
        assert!(
            unified_with_args(&["--budget", "1", "--stop-on-sigterm", "--vcpus", "4"])
                .unwrap()
                .stop_on_sigterm
        );
        assert!(
            parse(&args(&[
                "--image",
                "rom.bin",
                "--com1-out",
                "c",
                "--budget",
                "1",
                "--cpu-loop",
                "unified",
                "--guest",
                "linux",
                "--stop-on-sigterm",
            ]))
            .is_err()
        );
        let plain = parse(&args(&[
            "--image",
            "rom.bin",
            "--com1-out",
            "c",
            "--budget",
            "1",
            "--stop-on-sigterm",
        ]));
        assert!(plain.err().unwrap().contains("--cpu-loop unified"));
    }

    #[cfg(unix)]
    #[test]
    fn replacing_a_private_file_is_atomic_private_and_leaves_nothing_behind() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let dir = TempDir::new("replace-private");
        fs::set_permissions(&dir.0, fs::Permissions::from_mode(0o700)).unwrap();
        let target = dir.join("nvram.bin");
        let path = target.to_str().unwrap();
        // Created with mode 0600.
        replace_private_file(path, b"first").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"first");
        assert_eq!(fs::metadata(&target).unwrap().mode() & 0o777, 0o600);
        // Replaced by a new inode (rename), also over a looser file; a reader that had the old
        // file open keeps reading the old bytes whole.
        fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).unwrap();
        let old_inode = fs::metadata(&target).unwrap().ino();
        let mut reader = File::open(&target).unwrap();
        replace_private_file(path, b"second, longer").unwrap();
        let mut seen = Vec::new();
        reader.read_to_end(&mut seen).unwrap();
        assert_eq!(seen, b"first");
        assert_eq!(fs::read(&target).unwrap(), b"second, longer");
        assert_ne!(fs::metadata(&target).unwrap().ino(), old_inode);
        assert_eq!(fs::metadata(&target).unwrap().mode() & 0o777, 0o600);
        // No temporary file stays.
        let names: Vec<_> = fs::read_dir(&dir.0)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from("nvram.bin")]);
        // A missing directory is an error and creates nothing.
        let missing = dir.join("absent").join("x");
        assert!(replace_private_file(missing.to_str().unwrap(), b"x").is_err());
        // The TPM variant keeps the directory and size rules.
        let state = dir.join("tpm-state");
        replace_tpm_state(state.to_str().unwrap(), b"a").unwrap();
        replace_tpm_state(state.to_str().unwrap(), b"b").unwrap();
        assert_eq!(read_tpm_state(state.to_str().unwrap()).unwrap(), b"b");
        let big = vec![0u8; TPM_STATE_MAX_BYTES as usize + 1];
        assert!(replace_tpm_state(state.to_str().unwrap(), &big).is_err());
        assert_eq!(read_tpm_state(state.to_str().unwrap()).unwrap(), b"b");
        fs::set_permissions(&dir.0, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(replace_tpm_state(state.to_str().unwrap(), b"c").is_err());
        fs::set_permissions(&dir.0, fs::Permissions::from_mode(0o700)).unwrap();
    }

    /// Bundle mode: the NVRAM and the TPM state are read from and written to the same paths, at
    /// every reset boundary and at the end of the run.
    #[cfg(unix)]
    #[test]
    fn the_reset_boundary_replaces_the_input_files_in_place() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new("reset-boundary");
        fs::set_permissions(&dir.0, fs::Permissions::from_mode(0o700)).unwrap();
        let nvram = dir.join("nvram.bin");
        let tpm = dir.join("tpm.state");
        let (nvram_path, tpm_path) = (nvram.to_str().unwrap(), tpm.to_str().unwrap());
        fs::write(&nvram, b"old nvram").unwrap();
        fs::write(&tpm, b"old tpm").unwrap();
        fs::set_permissions(&tpm, fs::Permissions::from_mode(0o600)).unwrap();
        let com1 = dir.join("com1.txt");
        let options = parse(&args(&[
            "--image",
            "rom.bin",
            "--com1-out",
            com1.to_str().unwrap(),
            "--budget",
            "1",
            "--cpu-loop",
            "unified",
            "--guest",
            "windows",
            "--nvram-in",
            nvram_path,
            "--nvram-out",
            nvram_path,
            "--tpm",
            "--tpm-state-in",
            tpm_path,
            "--tpm-state-out",
            tpm_path,
        ]))
        .unwrap();
        validate_nvram_paths(&options).expect("the NVRAM output may name its input");
        validate_tpm_paths(&options).expect("the TPM output may name its input");
        publish_reset_boundary(
            &options,
            Some(b"nvram after reset 1"),
            Some(b"tpm after reset 1"),
        )
        .unwrap();
        assert_eq!(fs::read(&nvram).unwrap(), b"nvram after reset 1");
        assert_eq!(read_tpm_state(tpm_path).unwrap(), b"tpm after reset 1");
        publish_reset_boundary(
            &options,
            Some(b"nvram after reset 2"),
            Some(b"tpm after reset 2"),
        )
        .unwrap();
        assert_eq!(fs::read(&nvram).unwrap(), b"nvram after reset 2");
        assert_eq!(read_tpm_state(tpm_path).unwrap(), b"tpm after reset 2");
        // Nothing to write (no TPM bound) leaves the file as it is.
        publish_reset_boundary(&options, None, None).unwrap();
        assert_eq!(read_tpm_state(tpm_path).unwrap(), b"tpm after reset 2");
        // A different output path still refuses an existing TPM file and an aliased image.
        let other = dir.join("other.state");
        fs::write(&other, b"x").unwrap();
        let mut distinct = options;
        distinct.tpm_state_out = Some(other.to_str().unwrap().to_owned());
        assert!(validate_tpm_paths(&distinct).is_err());
        let onto_image = parse(&args(&[
            "--image",
            nvram_path,
            "--com1-out",
            "c",
            "--budget",
            "1",
            "--nvram-out",
            nvram_path,
        ]))
        .unwrap();
        assert!(validate_nvram_paths(&onto_image).is_err());
    }

    /// The source of the cold-start NVRAM for `od-install` builds the defaults-mode store the
    /// `prepare-secure-boot-nvram defaults` command writes (it needs the external `openssl`).
    #[test]
    fn the_runner_implements_the_install_nvram_source() {
        use od_install::nvram::{SecureBootNvramSource, secure_boot_defaults_nvram};
        let source = RunnerNvramSource;
        let snapshot = source.secure_boot_defaults().expect("openssl is installed");
        assert_eq!(snapshot.len(), NVRAM_SNAPSHOT_BYTES);
        // It is a usable `--nvram-in`: the machine accepts it as a snapshot.
        assert!(od_machine::verify_nvram_snapshot(&snapshot).is_ok());
        let dir = TempDir::new("install-nvram-source");
        let out = dir.join("nvram.bin");
        let file = secure_boot_defaults_nvram(&source, &out).unwrap();
        assert_eq!(file.size_bytes as usize, NVRAM_SNAPSHOT_BYTES);
        assert_eq!(
            read_nvram_snapshot(out.to_str().unwrap()).unwrap().len(),
            file.size_bytes as usize
        );
        // Setup mode is the same store without keys and differs from defaults.
        let setup = secure_boot_snapshot(None, None).unwrap();
        assert_ne!(setup, snapshot);
        // A prior snapshot keeps its other variables: resetting the keys of the defaults store
        // into setup mode gives the setup store again.
        assert_eq!(secure_boot_snapshot(Some(&snapshot), None).unwrap(), setup);
    }

    /// SIGTERM during `JMP $` with an unlimited budget: the run ends as a guest shutdown at the
    /// next quantum boundary, with `host_stop: true`, for the interleaved multi-vCPU loop and the
    /// parallel one. The signal is repeated until the run returns, so a
    /// slow start cannot lose it.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[test]
    fn sigterm_ends_a_unified_run_in_every_loop_with_the_outputs_available() {
        unsafe extern "C" {
            fn raise(signum: std::os::raw::c_int) -> std::os::raw::c_int;
        }
        let _guard = crate::host_stop::TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::host_stop::install().expect("installs");
        for (vcpus, parallel) in [(2usize, false), (2, true), (4, false), (4, true)] {
            crate::host_stop::clear_for_test();
            let dir = TempDir::new("sigterm-unified");
            let rom = rom_with_code_and_minor(&[0xeb, 0xfe], u16::MAX);
            let mut config = board_config(None, false, None);
            apply_unified(&mut config);
            config.vcpu_count = vcpus;
            config.nvram = Some(NvramConfig::Empty);
            let mut diagnostics = Diagnostics {
                stop_on_sigterm: true,
                parallel,
                turbo_order: if parallel {
                    od_machine::MemoryOrder::Tso
                } else {
                    od_machine::MemoryOrder::default()
                },
                ..Diagnostics::default()
            };
            let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let done_for_signaller = done.clone();
            let signaller = std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(400));
                while !done_for_signaller.load(std::sync::atomic::Ordering::Acquire) {
                    // SAFETY: `raise` is the C library function; the handler is installed above.
                    assert_eq!(unsafe { raise(15) }, 0);
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
            });
            let started = Instant::now();
            let result = boot(
                &rom,
                &config,
                UNLIMITED_BUDGET,
                dir.join("com1.txt").to_str().unwrap(),
                None,
                &[],
                &mut diagnostics,
                Some(od_machine::UnifiedGuest::Windows),
                None,
                &[],
                None,
                &[],
            );
            done.store(true, std::sync::atomic::Ordering::Release);
            signaller.join().unwrap();
            let run =
                result.unwrap_or_else(|(value, _)| panic!("vcpus {vcpus} {parallel}: {value:#}"));
            let label = format!("vcpus {vcpus} parallel {parallel}: {:#}", run.report);
            assert!(
                started.elapsed() < std::time::Duration::from_secs(300),
                "{label}"
            );
            assert_eq!(run.report["exit"], "stopped", "{label}");
            assert_eq!(run.report["stop_reason"], "Shutdown", "{label}");
            assert_eq!(run.report["host_stop"], true, "{label}");
            assert_eq!(run.report["budget"], "unlimited", "{label}");
            assert_eq!(run.code, 0, "{label}");
            // The state outputs are available from the stopped board.
            assert_eq!(
                run.board.nvram_snapshot().map(|bytes| bytes.len()),
                Some(NVRAM_SNAPSHOT_BYTES)
            );
        }
        crate::host_stop::clear_for_test();
        crate::host_stop::restore_default_for_test();
    }

    /// Without a signal the option changes nothing: the budget ends the run and `host_stop` is
    /// false.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[test]
    fn stop_on_sigterm_without_a_signal_keeps_the_budget_exit() {
        let _guard = crate::host_stop::TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::host_stop::install().expect("installs");
        crate::host_stop::clear_for_test();
        let dir = TempDir::new("sigterm-quiet");
        let rom = rom_with_code_and_minor(&[0xeb, 0xfe], u16::MAX);
        let mut config = board_config(None, false, None);
        apply_unified(&mut config);
        let mut diagnostics = Diagnostics {
            stop_on_sigterm: true,
            ..Diagnostics::default()
        };
        let run = boot(
            &rom,
            &config,
            20_000,
            dir.join("com1.txt").to_str().unwrap(),
            None,
            &[],
            &mut diagnostics,
            Some(od_machine::UnifiedGuest::Windows),
            None,
            &[],
            None,
            &[],
        )
        .unwrap_or_else(|(value, _)| panic!("{value:#}"));
        assert_eq!(run.report["host_stop"], false, "{:#}", run.report);
        assert_eq!(run.report["exit"], "budget_exhausted", "{:#}", run.report);
        assert_eq!(run.report["budget"], 20_000);
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[test]
    fn com1_live_is_a_file_of_its_own_by_identity_not_by_spelling() {
        let dir = std::env::temp_dir().join(format!("od-com1-live-alias-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let out = dir.join("com1.txt");
        fs::write(&out, b"").unwrap();
        let link = dir.join("link.txt");
        std::os::unix::fs::symlink(&out, &link).unwrap();
        let text = |path: &Path| path.to_str().unwrap().to_owned();
        let others = [
            ("--com1-out", text(&out)),
            ("--image", text(&dir.join("rom"))),
        ];
        let others: Vec<(&str, &str)> = others.iter().map(|(a, b)| (*a, b.as_str())).collect();
        // The same file under another spelling (a link; a path with `..`) is refused.
        assert!(com1_live_distinct(&text(&link), &others).is_err());
        let dotted = dir.join("sub/../com1.txt");
        fs::create_dir_all(dir.join("sub")).unwrap();
        assert!(com1_live_distinct(&text(&dotted), &others).is_err());
        // A file of its own is fine.
        assert!(com1_live_distinct(&text(&dir.join("live.txt")), &others).is_ok());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_installed_system_keeps_its_controller_without_an_input_source() {
        // Multi-vCPU Windows: `--xhci` alone is accepted (the loops serve the controller).
        let windows = |extra: &[&str]| {
            let mut values = vec!["--budget", "1", "--xhci"];
            values.extend_from_slice(extra);
            unified_with_args(&values)
        };
        assert!(windows(&["--vcpus", "2"]).unwrap().xhci);
        assert!(windows(&["--vcpus", "4"]).unwrap().xhci);
        // Any other unified board still needs the schedule (or the channel) behind the controller.
        assert!(windows(&[]).is_err());
        assert!(windows(&["--vcpus", "1"]).is_err());
        let linux = parse(&args(&[
            "--image",
            "rom.bin",
            "--com1-out",
            "c",
            "--budget",
            "1",
            "--cpu-loop",
            "unified",
            "--guest",
            "linux",
            "--vcpus",
            "2",
            "--xhci",
        ]));
        assert!(linux.is_err());
        // `--xhci-keys` types only in the firmware loop: with the unified loop it is refused,
        // whatever the board, rather than run and lose its keys.
        assert!(windows(&["--vcpus", "2", "--xhci-keys", "04"]).is_err());
        assert!(
            windows(&[
                "--vcpus",
                "2",
                "--xhci-keys",
                "04",
                "--parallel",
                "--turbo-order",
                "tso"
            ])
            .is_err()
        );
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[test]
    fn usb_storage_channel_needs_no_input_channel() {
        let options = unified_with_args(&[
            "--budget",
            "1",
            "--vcpus",
            "2",
            "--xhci",
            "--usb-storage-fd",
            "8",
        ])
        .unwrap();
        assert_eq!(options.usb_storage_fd, Some(8));
        assert_eq!(options.input_fd, None);
        assert!(
            unified_with_args(&[
                "--budget",
                "1",
                "--vcpus",
                "2",
                "--xhci",
                "--usb-storage-fd",
                "8",
                "--input-fd",
                "8"
            ])
            .is_err()
        );
    }

    #[test]
    fn input_fd_needs_xhci_unified_windows_multiple_vcpus_and_no_schedule() {
        let ok = unified_with_args(&["--budget", "1", "--vcpus", "2", "--xhci", "--input-fd", "5"])
            .unwrap();
        assert_eq!(ok.input_fd, Some(5));
        assert_eq!(
            unified_with_args(&["--budget", "1", "--vcpus", "4", "--xhci", "--input-fd", "5"])
                .unwrap()
                .input_fd,
            Some(5)
        );
        // Interleaved and parallel both, with the xHCI the parallel loop now serves.
        let parallel = unified_with_args(&[
            "--budget",
            "1",
            "--vcpus",
            "2",
            "--xhci",
            "--input-fd",
            "5",
            "--parallel",
            "--turbo-order",
            "tso",
        ])
        .unwrap();
        assert!(parallel.parallel && parallel.xhci);
        // Without the controller, a bad descriptor, twice, wrong shapes: refused.
        let base = ["--budget", "1", "--vcpus", "2", "--xhci"];
        for extra in [
            &["--input-fd", "0"][..],
            &["--input-fd", "2"],
            &["--input-fd", "x"],
            &["--input-fd", "5", "--input-fd", "6"],
            &["--input-fd", "5", "--xhci-keys", "04"],
        ] {
            let mut values = base.to_vec();
            values.extend_from_slice(extra);
            assert!(unified_with_args(&values).is_err(), "{extra:?}");
        }
        assert!(unified_with_args(&["--budget", "1", "--vcpus", "2", "--input-fd", "5"]).is_err());
        assert!(unified_with_args(&["--budget", "1", "--xhci", "--input-fd", "5"]).is_err());
        assert!(
            parse(&args(&[
                "--image",
                "rom.bin",
                "--com1-out",
                "c",
                "--budget",
                "1",
                "--cpu-loop",
                "unified",
                "--guest",
                "linux",
                "--xhci",
                "--input-fd",
                "5",
            ]))
            .is_err()
        );
        // The xHCI alone stays refused on every unified board but the multi-vCPU Windows one.
        assert!(unified_with_args(&["--budget", "1", "--xhci"]).is_err());
        assert!(unified_with_args(&["--budget", "1", "--vcpus", "2", "--xhci"]).is_ok());
        assert!(unified_with_args(&["--budget", "1", "--vcpus", "4", "--xhci"]).is_ok());
        // The parallel poll period is the frame period: frame dumps are refused with the channel.
        assert!(
            unified_with_args(&[
                "--budget",
                "1",
                "--vcpus",
                "2",
                "--xhci",
                "--input-fd",
                "5",
                "--parallel",
                "--turbo-order",
                "tso",
                "--framebuffer-every",
                "1",
                "--framebuffer-dir",
                "d",
            ])
            .is_err()
        );
    }

    #[test]
    fn four_vcpu_windows_channels_stop_and_restart_options_compose() {
        let interleaved = unified_with_args(&[
            "--budget",
            "unlimited",
            "--vcpus",
            "4",
            "--xhci",
            "--input-fd",
            "5",
            "--frame-shm-fd",
            "6",
            "--stop-on-sigterm",
            "--idle-pacing",
            "realtime",
            "--reset-restarts",
            "32",
        ])
        .unwrap();
        assert_eq!(interleaved.vcpus, 4);
        assert_eq!(interleaved.input_fd, Some(5));
        assert_eq!(interleaved.frame_shm_fd, Some(6));
        assert!(interleaved.stop_on_sigterm);
        assert_eq!(interleaved.reset_restarts, Some(32));

        let mut parallel = vec![
            "--budget",
            "unlimited",
            "--vcpus",
            "4",
            "--xhci",
            "--input-fd",
            "5",
            "--frame-shm-fd",
            "6",
            "--stop-on-sigterm",
            "--parallel",
            "--turbo-order",
            "tso",
        ];
        if cfg!(feature = "s8-20-nvme-fixture") {
            parallel.extend(["--reset-restarts", "32"]);
        }
        let parallel = unified_with_args(&parallel).unwrap();
        assert_eq!(parallel.vcpus, 4);
        assert!(parallel.parallel && parallel.xhci && parallel.stop_on_sigterm);
        assert_eq!(parallel.input_fd, Some(5));
        assert_eq!(parallel.frame_shm_fd, Some(6));
    }

    #[test]
    fn the_host_options_of_the_windows_loops_are_parsed_and_their_shapes_checked() {
        let base = ["--budget", "unlimited", "--vcpus", "2"];
        let with = |extra: &[&str]| {
            let mut values = base.to_vec();
            values.extend_from_slice(extra);
            unified_with_args(&values)
        };
        // --frame-shm-fd: interleaved and parallel, with or without the input channel.
        let ok = with(&["--frame-shm-fd", "6", "--frame-interval-ms", "10"]).unwrap();
        assert_eq!(ok.frame_shm_fd, Some(6));
        assert_eq!(ok.frame_interval, std::time::Duration::from_millis(10));
        assert_eq!(
            with(&["--frame-shm-fd", "6"]).unwrap().frame_interval,
            crate::frame_channel::DEFAULT_INTERVAL
        );
        assert!(
            with(&["--frame-shm-fd", "6", "--parallel", "--turbo-order", "tso"])
                .unwrap()
                .parallel
        );
        assert_eq!(
            unified_with_args(&["--budget", "1", "--vcpus", "4", "--frame-shm-fd", "6"])
                .unwrap()
                .frame_shm_fd,
            Some(6)
        );
        assert!(
            unified_with_args(&[
                "--budget",
                "1",
                "--vcpus",
                "4",
                "--frame-shm-fd",
                "6",
                "--parallel",
                "--turbo-order",
                "tso"
            ])
            .unwrap()
            .parallel
        );
        for bad in [
            &["--frame-shm-fd", "2"][..],
            &["--frame-shm-fd", "x"],
            &["--frame-shm-fd", "6", "--frame-shm-fd", "7"],
            &["--frame-interval-ms", "10"],
            &["--frame-shm-fd", "6", "--frame-interval-ms", "0"],
            &["--frame-shm-fd", "6", "--frame-interval-ms", "60001"],
        ] {
            assert!(with(bad).is_err(), "{bad:?}");
        }
        assert!(unified_with_args(&["--budget", "1", "--frame-shm-fd", "6"]).is_err());
        // --stop-on-parent-exit needs --stop-on-sigterm.
        let both = with(&["--stop-on-sigterm", "--stop-on-parent-exit"]).unwrap();
        assert!(both.stop_on_sigterm && both.stop_on_parent_exit);
        assert!(with(&["--stop-on-parent-exit"]).is_err());
        assert!(
            with(&[
                "--stop-on-sigterm",
                "--stop-on-parent-exit",
                "--stop-on-parent-exit"
            ])
            .is_err()
        );
        // --com1-live is a path of its own.
        assert_eq!(
            with(&["--com1-live", "live.txt"])
                .unwrap()
                .com1_live
                .as_deref(),
            Some("live.txt")
        );
        // The comparison with `--com1-out` and `--image` is by file identity at the start of the
        // run (`com1_live_distinct`), not by the spelling of the parser's text.
        // --idle-pacing.
        assert_eq!(with(&[]).unwrap().idle_pacing, IdlePacing::Instant);
        assert_eq!(
            with(&["--idle-pacing", "realtime", "--stop-on-sigterm"])
                .unwrap()
                .idle_pacing,
            IdlePacing::Realtime
        );
        assert_eq!(
            with(&["--idle-pacing", "instant"]).unwrap().idle_pacing,
            IdlePacing::Instant
        );
        assert!(with(&["--idle-pacing", "fast"]).is_err());
        assert!(unified_with_args(&["--budget", "1", "--idle-pacing", "realtime"]).is_err());
        // `realtime` needs `--stop-on-sigterm` (an idle wait has no other way out).
        assert!(
            with(&["--idle-pacing", "realtime"]).is_err(),
            "realtime without --stop-on-sigterm"
        );
        assert!(with(&["--idle-pacing", "realtime", "--stop-on-sigterm"]).is_ok());
        // --reset-restarts takes a number or `unlimited` (an installed system).
        assert_eq!(
            with(&["--reset-restarts", "32"]).unwrap().reset_restarts,
            Some(32)
        );
        assert_eq!(
            with(&["--reset-restarts", "unlimited"])
                .unwrap()
                .reset_restarts,
            Some(u32::MAX)
        );
        assert!(with(&["--reset-restarts", "many"]).is_err());
    }
}
