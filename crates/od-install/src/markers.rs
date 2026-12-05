//! Guest markers and the two detectors of a finished installation.
//!
//! The guest script appends lines `OD8 <nonce> <phase> <status> <sha256>` to
//! `OD8\markers.txt` of the payload disk. [`verify_markers`] is a port of
//! `verify_markers` of `tests/compat/windows_install.py`, including its error
//! texts (`MarkerError`'s `Display`), so the same bytes give the same findings
//! (`tests/markers.rs` compares against a table made with the Python function).
//!
//! The product recognises "installed" by one of two independent detectors that
//! share [`parse_marker_line`]: the payload disk (primary: the guest writes
//! there) or the COM1 transcript (for the test fixture, whose firmware cannot
//! write FAT, so it prints the same lines on COM1; the caller must switch it on
//! explicitly, see [`completion`]). Both require what `verify` of
//! `tests/compat/windows_install.py` requires for an installation: a
//! `firstlogon ok` marker and then a `shutdown ok` marker whose hash is the
//! SHA-256 of all marker bytes before it, both with the run's nonce.
//!
//! A verdict is meant for a guest that has stopped: the two markers are written
//! one after the other, so a file read between them is `Rejected` (the
//! shutdown marker is missing). The caller judges after the runner reported
//! that the guest powered off (the `Shutdown` stop reason, which is the
//! caller's check together with the NVRAM and TPM export).

use crate::nonce::{Nonce, is_lower_hex, is_nonce};
use crate::unattend::PAYLOAD_DIR;
use od_storage::install_media::{ImportError, find_disk_files};
use od_storage::io::{CheckedStorage, StorageBackend};
use sha2::{Digest, Sha256};
use std::fmt;

/// Markers are a few hundred bytes; anything near this size is not ours.
const MAX_MARKERS_BYTES: u64 = 1024 * 1024;

/// The phase field of a marker.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Phase {
    FirstLogon,
    Boot,
    Build,
    Shutdown,
    Update,
    /// `app:<name>`, the name of 1 to 32 characters `[a-z0-9._-]` starting with `[a-z0-9]`.
    App(String),
}

impl Phase {
    /// The phases an installation must have written, in order.
    pub const INSTALL_REQUIRED: [Phase; 2] = [Phase::FirstLogon, Phase::Shutdown];

    /// The phase named by a marker's third field.
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "firstlogon" => Self::FirstLogon,
            "boot" => Self::Boot,
            "build" => Self::Build,
            "shutdown" => Self::Shutdown,
            "update" => Self::Update,
            _ => {
                let name = text.strip_prefix("app:")?;
                let first = name.bytes().next()?;
                let valid = name.len() <= 32
                    && (first.is_ascii_lowercase() || first.is_ascii_digit())
                    && name.bytes().all(|byte| {
                        byte.is_ascii_lowercase()
                            || byte.is_ascii_digit()
                            || matches!(byte, b'.' | b'_' | b'-')
                    });
                if !valid {
                    return None;
                }
                Self::App(name.to_owned())
            }
        })
    }
}

impl fmt::Display for Phase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FirstLogon => f.write_str("firstlogon"),
            Self::Boot => f.write_str("boot"),
            Self::Build => f.write_str("build"),
            Self::Shutdown => f.write_str("shutdown"),
            Self::Update => f.write_str("update"),
            Self::App(name) => write!(f, "app:{name}"),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Status {
    Ok,
    Fail,
}

impl Status {
    fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Fail => "fail",
        }
    }
}

/// One well-formed marker line.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Marker {
    pub nonce: String,
    pub phase: Phase,
    pub status: Status,
    /// 64 lowercase hex digits; what it is a hash of depends on the phase.
    pub hash: String,
}

/// Parses one line without its terminator. The whole line must match
/// `OD8 <32 hex> <phase> <ok|fail> <64 hex>`.
pub fn parse_marker_line(line: &[u8]) -> Option<Marker> {
    let text = std::str::from_utf8(line).ok()?;
    let mut fields = text.split(' ');
    let (prefix, nonce, phase, status, hash) = (
        fields.next()?,
        fields.next()?,
        fields.next()?,
        fields.next()?,
        fields.next()?,
    );
    if fields.next().is_some()
        || prefix != "OD8"
        || !is_nonce(nonce.as_bytes())
        || hash.len() != 64
        || !hash.bytes().all(|byte| is_lower_hex(&byte))
    {
        return None;
    }
    let status = match status {
        "ok" => Status::Ok,
        "fail" => Status::Fail,
        _ => return None,
    };
    Some(Marker {
        nonce: nonce.to_owned(),
        phase: Phase::parse(phase)?,
        status,
        hash: hash.to_owned(),
    })
}

/// A finding of [`verify_markers`]; `Display` is the Python text.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MarkerError {
    Unterminated,
    Malformed,
    ForeignNonce,
    InvalidHash(Phase),
    /// A required phase appears more than once, or the required phases are not in order.
    PhaseOrder,
    /// A required phase is absent, failed, or both ok and failed.
    PhaseNotOk(Phase),
    GuestReportedFailure,
}

impl fmt::Display for MarkerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unterminated => f.write_str("unterminated marker"),
            Self::Malformed => f.write_str("malformed marker"),
            Self::ForeignNonce => f.write_str("foreign nonce"),
            Self::InvalidHash(phase) => write!(f, "invalid {phase} hash"),
            Self::PhaseOrder => f.write_str("required phases are duplicated or out of order"),
            Self::PhaseNotOk(phase) => write!(f, "missing, failed, or ambiguous {phase}"),
            Self::GuestReportedFailure => f.write_str("guest reported failure"),
        }
    }
}

/// Lines as Python's `bytes.splitlines(keepends=True)` cuts them: at `\n`,
/// `\r\n` and a lone `\r`. Yields `(start, line_with_terminator)`.
fn split_lines(data: &[u8]) -> impl Iterator<Item = (usize, &[u8])> {
    let mut start = 0;
    std::iter::from_fn(move || {
        if start >= data.len() {
            return None;
        }
        let begin = start;
        let mut end = begin;
        while end < data.len() && data[end] != b'\n' && data[end] != b'\r' {
            end += 1;
        }
        if end < data.len() {
            end += if data[end] == b'\r' && data.get(end + 1) == Some(&b'\n') {
                2
            } else {
                1
            };
        }
        start = end;
        Some((begin, &data[begin..end]))
    })
}

/// Checks a whole `markers.txt` against the run's nonce.
///
/// `build_hash` is the SHA-256 hex of `<CurrentBuild>.<UBR>` that the
/// `firstlogon` and `boot` markers must carry; `None` skips that check (the
/// product does not know the build in advance). A `shutdown` marker must carry
/// the SHA-256 of all bytes before its line. Every required phase must appear
/// exactly once with status `ok`, in the order of `required`. An empty result
/// is acceptance.
pub fn verify_markers(
    data: &[u8],
    nonce: &Nonce,
    build_hash: Option<&str>,
    required: &[Phase],
) -> Vec<MarkerError> {
    let mut errors = Vec::new();
    let mut seen: Vec<(Phase, Vec<Status>)> = Vec::new();
    let mut relevant_order = Vec::new();
    for (start, line) in split_lines(data) {
        let Some(without_lf) = line.strip_suffix(b"\n") else {
            errors.push(MarkerError::Unterminated);
            continue;
        };
        let body = without_lf.strip_suffix(b"\r").unwrap_or(without_lf);
        let Some(marker) = parse_marker_line(body) else {
            errors.push(MarkerError::Malformed);
            continue;
        };
        if marker.nonce != nonce.as_str() {
            errors.push(MarkerError::ForeignNonce);
            continue;
        }
        match seen.iter_mut().find(|(phase, _)| *phase == marker.phase) {
            Some((_, statuses)) => statuses.push(marker.status),
            None => seen.push((marker.phase.clone(), vec![marker.status])),
        }
        if required.contains(&marker.phase) {
            relevant_order.push(marker.phase.clone());
        }
        let expected = match marker.phase {
            Phase::Shutdown => Some(crate::hex(Sha256::digest(&data[..start]))),
            Phase::FirstLogon | Phase::Boot => build_hash.map(str::to_owned),
            _ => None,
        };
        if let Some(expected) = expected
            && marker.status == Status::Ok
            && marker.hash != expected
        {
            errors.push(MarkerError::InvalidHash(marker.phase));
        }
    }
    if relevant_order != required {
        errors.push(MarkerError::PhaseOrder);
    }
    for phase in required {
        let all_ok = seen
            .iter()
            .find(|(seen_phase, _)| seen_phase == phase)
            .is_some_and(|(_, statuses)| {
                // A set in Python: any mix of ok and fail is not exactly {ok}.
                statuses.iter().all(|status| *status == Status::Ok)
            });
        if !all_ok {
            errors.push(MarkerError::PhaseNotOk(phase.clone()));
        }
    }
    if seen
        .iter()
        .any(|(_, statuses)| statuses.contains(&Status::Fail))
    {
        errors.push(MarkerError::GuestReportedFailure);
    }
    errors
}

/// What one detector concluded.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Verdict {
    /// `firstlogon ok` and `shutdown ok` of this run, in order, with the
    /// shutdown hash of the preceding bytes.
    Completed,
    /// No marker of this run at all yet.
    Pending,
    /// Markers are there but wrong or incomplete: foreign nonce, malformed,
    /// failed, duplicated, `shutdown` missing, wrong hash...
    Rejected(Vec<MarkerError>),
}

/// `verify_markers` for an installation, as a verdict.
fn install_verdict(data: &[u8], nonce: &Nonce, build_hash: Option<&str>) -> Verdict {
    let errors = verify_markers(data, nonce, build_hash, &Phase::INSTALL_REQUIRED);
    if errors.is_empty() {
        return Verdict::Completed;
    }
    // "Nothing yet" is exactly: no marker of our nonce and no other finding.
    let own_marker = split_lines(data)
        .filter_map(|(_, line)| {
            let body = line.strip_suffix(b"\n")?;
            parse_marker_line(body.strip_suffix(b"\r").unwrap_or(body))
        })
        .any(|marker| marker.nonce == nonce.as_str());
    let only_missing = errors
        .iter()
        .all(|error| matches!(error, MarkerError::PhaseOrder | MarkerError::PhaseNotOk(_)));
    if only_missing && !own_marker {
        Verdict::Pending
    } else {
        Verdict::Rejected(errors)
    }
}

/// The primary detector on the contents of `OD8\markers.txt`.
pub fn markers_file_verdict(data: &[u8], nonce: &Nonce, build_hash: Option<&str>) -> Verdict {
    install_verdict(data, nonce, build_hash)
}

/// The COM1 detector (the test fixture's evidence). A transcript is mostly
/// other text, so lines that are not markers, and markers of other nonces, are
/// ignored; every trailing `\r` of a line is dropped. This run's marker lines
/// are put back together in order as the `markers.txt` they would have been
/// (one `\n`-terminated canonical line each) and judged like the file: the
/// fixture must print the `firstlogon` and the `shutdown` marker on COM1 with
/// the same hashes the guest would write. A `fail` marker is
/// `Rejected(GuestReportedFailure)` alone.
pub fn com1_verdict(transcript: &[u8], nonce: &Nonce, build_hash: Option<&str>) -> Verdict {
    let own: Vec<Marker> = transcript
        .split(|byte| *byte == b'\n')
        .filter_map(|line| {
            let end = line
                .iter()
                .rposition(|byte| *byte != b'\r')
                .map_or(0, |at| at + 1);
            parse_marker_line(&line[..end])
        })
        .filter(|marker| marker.nonce == nonce.as_str())
        .collect();
    if own.iter().any(|marker| marker.status == Status::Fail) {
        return Verdict::Rejected(vec![MarkerError::GuestReportedFailure]);
    }
    let mut rebuilt = Vec::new();
    for marker in &own {
        rebuilt.extend_from_slice(
            format!(
                "OD8 {} {} {} {}\n",
                marker.nonce,
                marker.phase,
                marker.status.as_str(),
                marker.hash
            )
            .as_bytes(),
        );
    }
    install_verdict(&rebuilt, nonce, build_hash)
}

/// Why a payload disk could not be examined (not a verdict about the guest).
#[derive(Debug)]
pub enum DetectError {
    Storage(&'static str),
    Io(std::io::Error),
    /// `OD8\markers.txt` or `OD8\nonce.txt` is not on the disk.
    MissingFile(&'static str),
    /// `OD8\nonce.txt` differs from the run's nonce: this is another run's disk.
    DiskNonceMismatch,
    MarkersTooLarge,
}

impl fmt::Display for DetectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Storage(reason) => write!(f, "payload disk unreadable: {reason}"),
            Self::Io(error) => write!(f, "payload disk I/O: {error}"),
            Self::MissingFile(name) => write!(f, "payload disk has no {name}"),
            Self::DiskNonceMismatch => f.write_str("payload disk carries another run's nonce"),
            Self::MarkersTooLarge => f.write_str("markers.txt is implausibly large"),
        }
    }
}

impl std::error::Error for DetectError {}

impl From<ImportError> for DetectError {
    fn from(error: ImportError) -> Self {
        match error {
            ImportError::Corrupt(reason)
            | ImportError::Unsupported(reason)
            | ImportError::Output(reason) => Self::Storage(reason),
            ImportError::Storage(_) => Self::Storage("storage_io"),
        }
    }
}

/// Reads `OD8\nonce.txt` and `OD8\markers.txt` from the first `disk_len` bytes
/// of `source` (through its GPT and FAT32 structures only) and judges them.
pub fn payload_disk_verdict<B: StorageBackend>(
    source: &CheckedStorage<B>,
    disk_len: u64,
    nonce: &Nonce,
    build_hash: Option<&str>,
) -> Result<Verdict, DetectError> {
    // The guest wrote this disk: only the two files are looked up, by name,
    // under a bound on the work and memory of the parse (no tree is built).
    let find = |name: &str, limit: u64| {
        find_disk_files(source, disk_len, &[PAYLOAD_DIR], &[(name, limit)])
            .map(|mut found| found.remove(0))
    };
    let nonce_file = match find("nonce.txt", 64) {
        Ok(file) => file.ok_or(DetectError::MissingFile("OD8/nonce.txt"))?,
        Err(ImportError::Unsupported("media_read_size")) => {
            return Err(DetectError::DiskNonceMismatch);
        }
        Err(error) => return Err(error.into()),
    };
    if nonce_file.read_to_vec(source)? != nonce.as_str().as_bytes() {
        return Err(DetectError::DiskNonceMismatch);
    }
    let markers = match find("markers.txt", MAX_MARKERS_BYTES) {
        Ok(file) => file.ok_or(DetectError::MissingFile("OD8/markers.txt"))?,
        Err(ImportError::Unsupported("media_read_size")) => {
            return Err(DetectError::MarkersTooLarge);
        }
        Err(error) => return Err(error.into()),
    };
    let data = markers.read_to_vec(source)?;
    Ok(markers_file_verdict(&data, nonce, build_hash))
}

/// [`payload_disk_verdict`] on a payload disk file.
pub fn payload_image_verdict(
    path: &std::path::Path,
    nonce: &Nonce,
    build_hash: Option<&str>,
) -> Result<Verdict, DetectError> {
    let disk = crate::files::FileDisk::open_read_only(path).map_err(DetectError::Io)?;
    let length = disk
        .size()
        .map_err(|_| DetectError::Storage("storage_io"))?;
    let source = CheckedStorage::new(disk).map_err(|_| DetectError::Storage("storage_io"))?;
    payload_disk_verdict(&source, length, nonce, build_hash)
}

/// Which detector saw the completion.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Evidence {
    /// The guest's markers on the payload disk: the product's evidence.
    PayloadDisk,
    /// The COM1 transcript: the test fixture's evidence, see
    /// [`Evidence::is_test_source`].
    Com1,
}

impl Evidence {
    /// Whether the evidence comes from the test fixture rather than the guest.
    pub fn is_test_source(self) -> bool {
        self == Self::Com1
    }
}

/// The decision over both detectors (either may be absent).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Completion {
    Completed(Evidence),
    NotYet,
    /// A detector found wrong markers; a contradiction is never completion.
    Rejected(Vec<MarkerError>),
}

/// Completed when a detector says so and none rejects. The COM1 detector is
/// the test fixture's: unless the caller passes `allow_com1_test_source`, its
/// verdict is not looked at (not even a rejection), so only the guest's own
/// markers on the payload disk can complete an installation.
pub fn completion(
    payload: Option<&Verdict>,
    com1: Option<&Verdict>,
    allow_com1_test_source: bool,
) -> Completion {
    let com1 = com1.filter(|_| allow_com1_test_source);
    let mut rejected = Vec::new();
    for verdict in [payload, com1].into_iter().flatten() {
        if let Verdict::Rejected(errors) = verdict {
            rejected.extend(errors.iter().cloned());
        }
    }
    if !rejected.is_empty() {
        return Completion::Rejected(rejected);
    }
    if payload == Some(&Verdict::Completed) {
        Completion::Completed(Evidence::PayloadDisk)
    } else if com1 == Some(&Verdict::Completed) {
        Completion::Completed(Evidence::Com1)
    } else {
        Completion::NotYet
    }
}
