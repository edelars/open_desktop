//! `windows-install prepare`: converts the ISO (with the answer file and, for the automatic mode,
//! `od8prep.cmd`) into `install/media.raw`, builds the payload disk with a new nonce, the Secure Boot
//! NVRAM, and writes `install/state.json` last (CLI.md 9.3, INSTALL_MESSAGES 2).
//!
//! Order of effects (MUST): the target disk first, then the state. Nothing is changed before the
//! ISO has been read, planned and found acceptable (`media_invalid`, `insufficient_space`, a bad
//! password or name leave the bundle as it was). A failure or a SIGTERM after the effects began
//! leaves no `state.json` and no half-written medium (the converter's `<name>.partial` is removed
//! when it is ours), which is a state the next `prepare` starts from.

use super::lock;
use super::{
    EXIT_FAILED, EXIT_STOPPED, Failure, Options, emit, emit_failure, emit_phase, emit_success,
    is_ours, new_dir_private, read_state, remove_file_if_present, state_failure, sync_dir,
    target_gib,
};
use crate::secret_input::SecretSource;
use crate::state_files::RunnerNvramSource;
use od_host::storage_io::{HostFileStorage, LeaseOpenError, ReadLease, WriterOpenError};
use od_host::storage_policy::{PublishError, discard_partial, publish_no_replace};
use od_install::guest_scripts::{ANSWER_FILE_MEDIA_PATHS, OD8PREP_CMD, OD8PREP_MEDIA_PATH};
use od_install::limits::{LimitError, check_target_pristine};
use od_install::nonce::Nonce;
use od_install::payload::{PayloadSpec, create_payload_disk};
use od_install::retry::{RetryDecision, decide_retry};
use od_install::state::{
    Edition as StateEdition, InstallState, IsoIdentity, TargetDiscard, unix_now,
};
use od_install::{
    AnswerFileParams, BundleLayout, InstallMode, InstallPhase, ManualAnswerOptions, OobeVariant,
    build_answer_file, build_manual_answer_file, recreate_target,
};
use od_storage::install_media::{
    AddedFile, CompositeSource, ImportError, InstallMedia, WritePhase, WriteProgress,
    install_editions,
};
use od_storage::io::{CheckedStorage, StorageBackend};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::ops::ControlFlow;
use std::os::fd::FromRawFd;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const STEP_READING_ISO: u32 = 1;
const STEP_CONVERTING: u32 = 2;
const STEP_VERIFYING: u32 = 3;
const STEP_PAYLOAD: u32 = 4;
const STEP_NVRAM: u32 = 5;
const STEP_FINALIZING: u32 = 6;
const STEP_NAMES: [&str; 6] = [
    "reading_iso",
    "converting_media",
    "verifying_media",
    "payload_disk",
    "nvram",
    "finalizing",
];
/// The disk of the payload (a FAT32 volume of the default spare plus the writer's overhead) needs
/// about this much room next to the medium; an estimate, because the disk is built after the check.
const PAYLOAD_ROOM_BYTES: u64 = 256 * 1024 * 1024;
const HASH_CHUNK: usize = 1024 * 1024;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

pub(super) fn run(args: &[String]) -> ExitCode {
    match execute(args) {
        Ok(attempt) => emit_success(Some("prepared"), &[("attempt", json!(attempt))]),
        Err(failure) => emit_failure(failure),
    }
}

struct Request {
    layout: BundleLayout,
    mode: InstallMode,
    iso: IsoSource,
    account: Option<(String, SecretSource)>,
    discard: Option<TargetDiscard>,
    lock_fd: Option<i32>,
}

enum IsoSource {
    Path(PathBuf),
    Fd(i32),
}

fn parse(args: &[String]) -> Result<Request, Failure> {
    let options = Options::parse(
        args,
        &[
            "--bundle",
            "--iso",
            "--iso-fd",
            "--mode",
            "--user",
            "--password-file",
            "--password-fd",
            "--edition-index",
            "--lock-fd",
        ],
        &["--discard-target"],
    )?;
    let layout = options.bundle()?;
    options.distinct_fds(&["--iso-fd", "--lock-fd", "--password-fd"])?;
    let mode = match options.get("--mode").unwrap_or("manual") {
        "manual" => InstallMode::Manual,
        "unattended" => InstallMode::Unattended,
        other => {
            return Err(Failure::usage(format!(
                "invalid --mode {other}; expected manual or unattended"
            )));
        }
    };
    let iso = match (options.get("--iso"), options.fd("--iso-fd")?) {
        (Some(path), None) => {
            let path = Path::new(path);
            if !path.is_absolute() {
                return Err(Failure::usage("--iso must be an absolute path"));
            }
            IsoSource::Path(path.to_owned())
        }
        (None, Some(fd)) => IsoSource::Fd(fd),
        _ => {
            return Err(Failure::usage(
                "exactly one of --iso FILE and --iso-fd N is required",
            ));
        }
    };
    // A manual installation lets the user choose in Setup: no edition option at all, `0` included.
    if mode == InstallMode::Manual && options.has_value("--edition-index") {
        return Err(Failure::usage(
            "--edition-index is not for a manual installation",
        ));
    }
    // 0 or no option: the edition is chosen by name. Anything else is reserved.
    if options
        .number("--edition-index", 0..=u64::from(u32::MAX))?
        .is_some_and(|index| index != 0)
    {
        return Err(Failure::usage("--edition-index other than 0 is reserved"));
    }
    let password = match (options.get("--password-file"), options.get("--password-fd")) {
        (Some(_), Some(_)) => {
            return Err(Failure::usage(
                "--password-file and --password-fd exclude each other",
            ));
        }
        (Some(path), None) => Some(SecretSource::File(path.to_owned())),
        (None, Some(fd)) => Some(SecretSource::parse_fd(fd).map_err(Failure::usage)?),
        (None, None) => None,
    };
    let account = match (options.get("--user"), password) {
        (Some(user), Some(source)) => Some((user.to_owned(), source)),
        (None, None) if mode == InstallMode::Manual => None,
        _ => {
            return Err(Failure::usage(match mode {
                InstallMode::Unattended => "the unattended mode needs --user and a password",
                InstallMode::Manual => "--user and a password are given together or not at all",
            }));
        }
    };
    Ok(Request {
        layout,
        mode,
        iso,
        account,
        discard: options
            .has("--discard-target")
            .then_some(TargetDiscard::Confirmed),
        lock_fd: options.fd("--lock-fd")?,
    })
}

fn cancelled() -> Failure {
    Failure::new(
        "install_failed",
        EXIT_STOPPED,
        "the preparation was cancelled",
    )
}

fn execute(args: &[String]) -> Result<u32, Failure> {
    let request = parse(args)?;
    let stop = crate::host_stop::install()
        .map_err(|detail| Failure::new("io_error", EXIT_FAILED, detail))?;
    let _lock = lock::take(&request.layout, request.lock_fd)?;
    let layout = &request.layout;
    // The disk image's own size is checked after the state rules: a short file that holds data, with
    // no state, is `install_exists` (nothing is changed), not a size error.
    let gib_of_target = target_gib(layout);

    // What the existing state allows (INSTALL_MESSAGES 2, check 5), before anything is read or changed.
    let prior = read_state(layout)?;
    let attempt = match &prior {
        None => {
            match layout
                .system_disk()
                .is_file()
                .then(|| check_target_pristine(&layout.system_disk()))
                .unwrap_or(Ok(()))
            {
                Ok(()) => {}
                Err(LimitError::TargetNotPristine) => {
                    return Err(Failure::new(
                        "install_exists",
                        EXIT_FAILED,
                        "the target disk already holds data and there is no installation state",
                    )
                    .with("phase", 0));
                }
                Err(error) => return Err(Failure::new("io_error", EXIT_FAILED, error.to_string())),
            }
            1
        }
        Some(state) => allow_new_attempt(layout, state, request.discard)?,
    };
    let gib = gib_of_target?;

    // The password and the name are read now, once, and checked when the answer file is built.
    let password = match &request.account {
        Some((_, source)) => Some(
            source
                .read_password()
                .map_err(|detail| Failure::usage(format!("the password: {detail}")))?,
        ),
        None => None,
    };

    emit_phase(
        "preparing",
        STEP_READING_ISO,
        attempt,
        0,
        &[("step_name", json!(STEP_NAMES[0]))],
    );
    let lease = open_iso(&request.iso)?;
    let iso_len = lease
        .size()
        .map_err(|_| Failure::io("the ISO", &std::io::Error::other("size")))?;
    let editions_source = CheckedStorage::new(lease).map_err(|_| io_failure("the ISO"))?;
    let editions = install_editions(&editions_source).map_err(|error| media_failure(&error))?;
    let lease = editions_source
        .into_backend()
        .map_err(|_| io_failure("the ISO"))?;
    let edition = choose_edition(&editions)?;
    let sha256 = hash_backend(&lease, iso_len, &stop)?;
    let iso = IsoIdentity {
        sha256,
        size_bytes: iso_len,
    };

    // The answer file: for the automatic mode with the account and the chosen edition, for the manual
    // one the minimal file (an account only when the wizard gave one).
    let answer = match (request.mode, &request.account, password) {
        (InstallMode::Unattended, Some((user, _)), Some(password)) => {
            let mut params = AnswerFileParams::new(password);
            params.user = user.clone();
            params.disk_size_gib = gib;
            params.image_index = edition.index;
            build_answer_file(&params)
        }
        (InstallMode::Manual, Some((user, _)), Some(password)) => build_manual_answer_file(
            &OobeVariant::V2 {
                user: user.clone(),
                password,
            },
            &ManualAnswerOptions::default(),
        ),
        _ => build_manual_answer_file(&OobeVariant::NO_ACCOUNT, &ManualAnswerOptions::default()),
    }
    .map_err(|error| Failure::usage(format!("the answer file: {error}")))?;

    let mut composite: CompositeSource<'_, ReadLease> = CompositeSource::new();
    composite.push_backend(lease, iso_len);
    let answer_bytes = answer.as_bytes();
    let mut additions = Vec::new();
    for path in ANSWER_FILE_MEDIA_PATHS {
        let offset = composite.push_slice(answer_bytes);
        additions.push((path, offset, answer_bytes.len() as u64));
    }
    if request.mode == InstallMode::Unattended {
        let offset = composite.push_slice(OD8PREP_CMD);
        additions.push((OD8PREP_MEDIA_PATH, offset, OD8PREP_CMD.len() as u64));
    }
    let source = CheckedStorage::new(composite).map_err(|_| io_failure("the ISO"))?;
    let added: Vec<AddedFile<'_>> = additions
        .iter()
        .map(|(path, source_offset, length)| AddedFile {
            path,
            source_offset: *source_offset,
            length: *length,
        })
        .collect();
    let plan = InstallMedia::from_iso_with_files(&source, iso_len, &added)
        .map_err(|error| media_failure(&error))?;

    // Room for the medium (and the payload disk) next to the bundle, before the disk is touched.
    let required = plan.disk_bytes()
        + if request.mode == InstallMode::Unattended {
            PAYLOAD_ROOM_BYTES
        } else {
            0
        };
    // The medium of an earlier attempt is deleted before the new one is written (step 3 of the
    // order of effects): its room counts, or a retry would be refused for space it is about to free.
    let reusable = fs::symlink_metadata(layout.install_media())
        .ok()
        .filter(|meta| meta.is_file() && is_ours(&layout.install_media()))
        // Allocated blocks, not the length: the medium may be sparse.
        .map_or(0, |meta| {
            std::os::unix::fs::MetadataExt::blocks(&meta).saturating_mul(512)
        });
    let available = free_bytes(layout.root())?.saturating_add(reusable);
    if available < required {
        return Err(Failure::new(
            "insufficient_space",
            EXIT_FAILED,
            "there is not enough free space for the installation medium",
        )
        .with("required", required)
        .with("available", available));
    }

    // The state this preparation will write last (pure: nothing is read or written).
    let nonce = (request.mode == InstallMode::Unattended)
        .then(Nonce::generate)
        .transpose()
        .map_err(|error| Failure::io("the nonce", &error))?;
    let now = unix_now();
    let state_edition = StateEdition {
        index: edition.index,
        name: edition.name.clone(),
    };
    let new_state = next_state(
        prior.as_ref(),
        request.mode,
        nonce.clone(),
        iso,
        state_edition,
        request.discard,
        now,
    )?;
    debug_assert_eq!(new_state.attempt, attempt);
    check_stop(&stop)?;

    // The effects. (1) the disk, (2) the old state, (3) the leftovers of an interrupted attempt.
    recreate_target(&layout.system_disk()).map_err(|error| {
        Failure::new(
            "prepare_failed",
            EXIT_FAILED,
            format!("the target disk: {error}"),
        )
    })?;
    remove_file_if_present(&layout.install_state())
        .map_err(|error| Failure::io("the old state", &error))?;
    clear_leftovers(layout)?;
    check_stop(&stop)?;

    // Steps 2 and 3: the medium, written and verified; published only when whole.
    emit_phase(
        "preparing",
        STEP_CONVERTING,
        attempt,
        0,
        &[("step_name", json!(STEP_NAMES[1]))],
    );
    write_media(layout, &plan, &source, &stop, attempt)?;
    drop(source);
    drop(answer);

    if let Some(nonce) = nonce {
        emit_phase(
            "preparing",
            STEP_PAYLOAD,
            attempt,
            0,
            &[("step_name", json!(STEP_NAMES[3]))],
        );
        let spec =
            PayloadSpec::new(nonce).map_err(|error| Failure::io("the payload disk", &error))?;
        create_payload_disk(&layout.install_payload(), &spec).map_err(|error| {
            Failure::new(
                "prepare_failed",
                EXIT_FAILED,
                format!("the payload disk: {error}"),
            )
        })?;
        check_stop(&stop)?;
    }

    emit_phase(
        "preparing",
        STEP_NVRAM,
        attempt,
        0,
        &[("step_name", json!(STEP_NAMES[4]))],
    );
    od_install::nvram::secure_boot_defaults_nvram(&RunnerNvramSource, &layout.nvram()).map_err(
        |error| Failure::new("prepare_failed", EXIT_FAILED, format!("the NVRAM: {error}")),
    )?;
    check_stop(&stop)?;

    emit_phase(
        "preparing",
        STEP_FINALIZING,
        attempt,
        0,
        &[("step_name", json!(STEP_NAMES[5]))],
    );
    sync_dir(&layout.install_dir());
    if let Some(dir) = layout.nvram().parent() {
        sync_dir(dir);
    }
    new_state
        .write(&layout.install_state())
        .map_err(|error| state_failure(&error))?;
    sync_dir(&layout.install_dir());
    emit_phase("prepared", 0, attempt, 0, &[]);
    Ok(attempt)
}

fn io_failure(what: &str) -> Failure {
    Failure::io(what, &std::io::Error::other("storage"))
}

fn check_stop(stop: &Arc<AtomicBool>) -> Result<(), Failure> {
    if stop.load(Ordering::Acquire) {
        Err(cancelled())
    } else {
        Ok(())
    }
}

/// What a state allows (INSTALL_MESSAGES 2, check 5). Returns the number of the new attempt; a
/// state whose installation the payload markers prove complete is written as `completed` here and
/// answered with `install_exists`.
fn allow_new_attempt(
    layout: &BundleLayout,
    state: &InstallState,
    discard: Option<TargetDiscard>,
) -> Result<u32, Failure> {
    let exists = |phase: InstallPhase| {
        Failure::new(
            "install_exists",
            EXIT_FAILED,
            "an installation exists for this machine",
        )
        .in_phase(phase.as_str())
        .with("phase", phase.wire_value())
    };
    // This process holds the lock alone: an `installing` of the automatic mode is the trace of a dead owner.
    let resolved = state.clone().resolved_for_reader(true, unix_now());
    match resolved.phase {
        InstallPhase::Completed => return Err(exists(InstallPhase::Completed)),
        InstallPhase::Prepared => {}
        InstallPhase::Installing | InstallPhase::Failed => {
            if discard != Some(TargetDiscard::Confirmed) {
                // The phase number of the file (an automatic `installing` is 3), nothing else is looked at.
                return Err(exists(state.phase));
            }
            if state.mode == InstallMode::Unattended
                && decide_retry(&resolved, &layout.install_payload(), None)
                    == RetryDecision::InstalledNoRetry
            {
                let mut completed = state.clone();
                completed
                    .complete_lost_run_by_payload(unix_now())
                    .map_err(|error| state_failure(&error))?;
                completed
                    .write(&layout.install_state())
                    .map_err(|error| state_failure(&error))?;
                emit_phase("completed", 0, completed.attempt, completed.restarts, &[]);
                return Err(exists(InstallPhase::Completed));
            }
        }
    }
    resolved
        .attempt
        .checked_add(1)
        .ok_or_else(|| Failure::new("io_error", EXIT_FAILED, "the attempt counter is exhausted"))
}

fn next_state(
    prior: Option<&InstallState>,
    mode: InstallMode,
    nonce: Option<Nonce>,
    iso: IsoIdentity,
    edition: StateEdition,
    discard: Option<TargetDiscard>,
    now: u64,
) -> Result<InstallState, Failure> {
    let state = match (prior, mode, nonce) {
        (None, InstallMode::Manual, _) => InstallState::prepared_manual(iso, now),
        (None, InstallMode::Unattended, Some(nonce)) => {
            InstallState::prepared(nonce, iso, edition, now)
        }
        (Some(prior), InstallMode::Manual, _) => prior.next_attempt_manual(iso, discard, now),
        (Some(prior), InstallMode::Unattended, Some(nonce)) => {
            // `resolved_for_reader` is the file's `installing` read as `failed`: the transition
            // function wants the state it may follow.
            prior
                .clone()
                .resolved_for_reader(true, now)
                .next_attempt(nonce, iso, edition, discard, now)
        }
        (_, InstallMode::Unattended, None) => unreachable!("the automatic mode has a nonce"),
    };
    state.map_err(|error| state_failure(&error))
}

fn open_iso(source: &IsoSource) -> Result<ReadLease, Failure> {
    let file = match source {
        IsoSource::Path(path) => File::open(path).map_err(|error| media_open_failure(&error))?,
        // SAFETY: the option parser checked that the descriptor is open; the caller handed it over.
        IsoSource::Fd(fd) => unsafe { File::from_raw_fd(*fd) },
    };
    ReadLease::from_file(file).map_err(|error| match error {
        LeaseOpenError::LeaseBusy => Failure::new(
            "busy",
            super::EXIT_BUSY_OR_UNSUPPORTED,
            "the ISO is held by a writer",
        ),
        LeaseOpenError::IdentityMismatch => io_failure("the ISO"),
        LeaseOpenError::Io(error) => media_open_failure(&error),
    })
}

fn media_open_failure(error: &std::io::Error) -> Failure {
    Failure::new(
        "media_invalid",
        EXIT_FAILED,
        format!("the ISO cannot be read: {error}"),
    )
}

fn media_failure(error: &ImportError) -> Failure {
    match error {
        ImportError::Corrupt(reason) | ImportError::Unsupported(reason) => Failure::new(
            "media_invalid",
            EXIT_FAILED,
            format!("the ISO is not usable: {reason}"),
        ),
        ImportError::Storage(_) => io_failure("the ISO"),
        ImportError::Output(reason) => Failure::new(
            "prepare_failed",
            EXIT_FAILED,
            format!("the medium: {reason}"),
        ),
    }
}

/// The automatic choice of D5: the image named `... Pro` (the last word), else the first one.
fn choose_edition(
    editions: &[od_storage::install_media::Edition],
) -> Result<&od_storage::install_media::Edition, Failure> {
    editions
        .iter()
        .find(|edition| edition.name.split_whitespace().last() == Some("Pro"))
        .or_else(|| editions.first())
        .ok_or_else(|| {
            Failure::new(
                "media_invalid",
                EXIT_FAILED,
                "the ISO has no Windows edition",
            )
        })
}

fn hash_backend(lease: &ReadLease, len: u64, stop: &Arc<AtomicBool>) -> Result<String, Failure> {
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; HASH_CHUNK];
    let mut offset = 0;
    while offset < len {
        check_stop(stop)?;
        let want = buffer.len().min((len - offset) as usize);
        let got = lease
            .read_at(offset, &mut buffer[..want])
            .map_err(|_| io_failure("the ISO"))?;
        if got == 0 {
            return Err(io_failure("the ISO"));
        }
        hasher.update(&buffer[..got]);
        offset += got as u64;
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

fn free_bytes(path: &Path) -> Result<u64, Failure> {
    use std::os::unix::ffi::OsStrExt;
    let c_path = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| Failure::usage("the bundle path has a NUL byte"))?;
    // SAFETY: `statvfs` writes into the zeroed struct it is given.
    let mut stats: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `c_path` is a valid C string and `stats` a valid destination.
    if unsafe { libc::statvfs(c_path.as_ptr(), &mut stats) } != 0 {
        return Err(Failure::io(
            "the free space",
            &std::io::Error::last_os_error(),
        ));
    }
    Ok(u64::from(stats.f_bavail).saturating_mul(u64::from(stats.f_frsize)))
}

/// Removes what an earlier, interrupted attempt left: the whole of `install/`, the NVRAM and the
/// TPM state of the old attempt, and the stale temporaries of the state files. Only regular files and
/// the one directory are touched, and only if they are ours.
fn clear_leftovers(layout: &BundleLayout) -> Result<(), Failure> {
    let install = layout.install_dir();
    if let Ok(meta) = fs::symlink_metadata(&install) {
        if meta.is_dir() && super::is_ours(&install) {
            fs::remove_dir_all(&install)
                .map_err(|error| Failure::io("the leftovers of install/", &error))?;
        } else {
            return Err(Failure::new(
                "io_error",
                EXIT_FAILED,
                "install/ is not a directory of this user",
            ));
        }
    }
    new_dir_private(&install).map_err(|error| Failure::io("install/", &error))?;
    for path in [layout.nvram(), layout.tpm_state()] {
        remove_file_if_present(&path)
            .map_err(|error| Failure::io("the old firmware state", &error))?;
        if let Some(dir) = path.parent() {
            new_dir_private(dir).map_err(|error| Failure::io("the state directory", &error))?;
        }
    }
    Ok(())
}

/// Writes `plan` to `install/media.raw.partial`, verifies it and publishes it without replacing
/// anything. Progress lines are the bytes written (step 2) and compared (step 3), at most ten a second.
fn write_media(
    layout: &BundleLayout,
    plan: &InstallMedia,
    source: &CheckedStorage<CompositeSource<'_, ReadLease>>,
    stop: &Arc<AtomicBool>,
    attempt: u32,
) -> Result<(), Failure> {
    let target = layout.install_media();
    let partial = PathBuf::from(format!("{}.partial", target.display()));
    let writer =
        HostFileStorage::create_new_exclusive(&partial, 0).map_err(|error| match error {
            WriterOpenError::Io(error) => Failure::io("the medium", &error),
            WriterOpenError::WriterBusy | WriterOpenError::IdentityMismatch => {
                io_failure("the medium")
            }
        })?;
    let created = writer.file_identity();
    let abandon = |failure: Failure| {
        if let Some(identity) = created {
            let _ = discard_partial(&partial, identity);
        }
        failure
    };
    let mut destination =
        CheckedStorage::new(writer).map_err(|_| abandon(io_failure("the medium")))?;
    let identity = Nonce::generate()
        .ok()
        .and_then(|nonce| u64::from_str_radix(&nonce.as_str()[..16], 16).ok())
        .unwrap_or(1)
        .max(1);
    let mut step = STEP_CONVERTING;
    let mut last = Instant::now() - PROGRESS_INTERVAL;
    let mut observer = |progress: WriteProgress| {
        let wanted = match progress.phase {
            WritePhase::Write => STEP_CONVERTING,
            WritePhase::Verify => STEP_VERIFYING,
        };
        if wanted != step {
            step = wanted;
            emit_phase(
                "preparing",
                step,
                attempt,
                0,
                &[("step_name", json!(STEP_NAMES[step as usize - 1]))],
            );
            last = Instant::now() - PROGRESS_INTERVAL;
        }
        let done = progress.done >= progress.total;
        if done || last.elapsed() >= PROGRESS_INTERVAL {
            last = Instant::now();
            emit(json!({
                "event": "progress", "step": step,
                "completed": progress.done, "total": progress.total,
            }));
        }
        if stop.load(Ordering::Acquire) {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    };
    if let Err(error) =
        plan.write_and_verify_observed(source, &mut destination, identity, &mut observer)
    {
        return Err(abandon(if error.is_cancelled() {
            cancelled()
        } else {
            Failure::new(
                "prepare_failed",
                EXIT_FAILED,
                "the medium could not be written and verified",
            )
        }));
    }
    let writer = destination
        .into_backend()
        .map_err(|_| abandon(io_failure("the medium")))?;
    publish_no_replace(&partial, &target, &writer).map_err(|error| {
        abandon(Failure::new(
            "prepare_failed",
            EXIT_FAILED,
            match error {
                PublishError::TargetExists => "the medium already exists",
                PublishError::PartialChanged => "the partial medium was replaced",
                PublishError::TargetUnverified(_) => "the published medium could not be verified",
                PublishError::Io(_) => "the medium could not be published",
            },
        ))
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        let bundle = std::env::temp_dir().to_string_lossy().into_owned();
        let mut all = vec!["--bundle".to_owned(), bundle];
        all.extend(list.iter().map(|argument| (*argument).to_owned()));
        all
    }

    #[test]
    fn a_manual_preparation_takes_no_edition_option_even_zero() {
        let base = ["--iso", "/x/windows.iso"];
        assert!(parse(&args(&base)).is_ok());
        for index in ["0", "1", "2"] {
            let mut list = base.to_vec();
            list.extend(["--edition-index", index]);
            let failure = parse(&args(&list)).err().expect("refused");
            assert_eq!(
                (failure.code, failure.exit),
                ("invalid_argument", super::super::EXIT_USAGE),
                "{index}"
            );
        }
        // The automatic mode: `0` is the default, another value is reserved.
        let unattended = [
            "--mode",
            "unattended",
            "--iso",
            "/x/windows.iso",
            "--user",
            "od8",
            "--password-file",
            "/x/pw",
        ];
        let mut list = unattended.to_vec();
        list.extend(["--edition-index", "0"]);
        assert!(parse(&args(&list)).is_ok());
        let mut list = unattended.to_vec();
        list.extend(["--edition-index", "2"]);
        assert!(parse(&args(&list)).is_err());
    }
}
