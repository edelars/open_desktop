//! `windows-install run`: runs the guest of a bundle in a child `od-runner boot-firmware` process
//! (the plan and its argv are `od-install`'s) and records what happened (CLI.md 9.3).
//!
//! The wrapper owns the bundle's lock (or the descriptor VMHost handed over) and the state file; the
//! child owns the machine. Why a child: the machine runs with the runner's own signal handler and
//! files, and its report is a document that this process turns into the `outcome` and the new state
//! (`od_install::markers::completion` for the automatic mode). SIGTERM, with `--stop-on-sigterm`, is
//! forwarded to the child, which stops at the next boundary and writes NVRAM, TPM state and its
//! report; the death of the wrapper (or of its parent, with `--stop-on-parent-exit`) stops the child
//! the same way, so no guest outlives its owner.

use super::lock;
use super::{
    EXIT_BUSY_OR_UNSUPPORTED, EXIT_FAILED, EXIT_STOPPED, Failure, Options, TargetLook, diag, emit,
    emit_failure, emit_phase, look_at_target, new_dir_private, read_state, state_failure, sync_dir,
    target_gib, unknown_target,
};
use crate::state_files::replace_private_file;
use od_install::BundleLayout;
use od_install::limits::{
    InstallFiles, LimitError, ManualInstallFiles, TargetCondition, check_install_files,
    check_manual_install_files,
};
use od_install::markers::{Completion, Verdict, com1_verdict, completion, payload_image_verdict};
use od_install::plan::{
    LaunchOptions, MAX_RESET_RESTARTS, PlanError, RunFiles, Tools, Topology, plan_install,
    plan_installed, plan_manual_install,
};
use od_install::state::{Failure as StateFailure, FailureCode, InstallState, unix_now};
use od_install::{CompletionSource, InstallMode, StartDecision, decide_start};
use serde_json::{Value, json};
use std::fs;
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, ExitCode, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const DEFAULT_MEMORY_MIB: u64 = 4096;
const PARENT_POLL: Duration = Duration::from_millis(50);
const CHILD_POLL: Duration = Duration::from_millis(10);

pub(super) fn run(args: &[String]) -> ExitCode {
    match execute(args) {
        Ok(code) => code,
        Err(failure) => emit_failure(failure),
    }
}

/// What the state asks `run` to do.
enum Route {
    /// The installation (the medium attached). `resume`: a manual `installing`, the target is not cleaned.
    Install { state: InstallState, resume: bool },
    /// The installed system; `clean_install` removes `install/` first (`completed`).
    Installed { clean_install: bool },
}

struct Request {
    layout: BundleLayout,
    memory_mib: u32,
    vcpus: u32,
    nat_mac: Option<[u8; 6]>,
    data_disks: Vec<String>,
    display_test_disk: Option<PathBuf>,
    display_test_sha256: Option<String>,
    display_test_pci: bool,
    parallel: bool,
    completion_source_com1: bool,
    completion_source_given: bool,
    reset_restarts: Option<u32>,
    budget: Option<u64>,
    lock_fd: Option<i32>,
    input_fd: Option<i32>,
    frame_shm_fd: Option<i32>,
    second_frame_shm_fd: Option<i32>,
    usb_storage_fd: Option<i32>,
    firmware: Option<PathBuf>,
    /// `--com1-live FILE` (a diagnostic, not passed by VMHost): the guest's COM1 streamed into a new file.
    com1_live: Option<PathBuf>,
    stop_on_sigterm: bool,
    stop_on_parent_exit: bool,
    fast_storage: bool,
}

fn parse(args: &[String]) -> Result<Request, Failure> {
    let options = Options::parse_with_repeated(
        args,
        &[
            "--bundle",
            "--memory-mib",
            "--vcpus",
            "--nat-mac",
            "--completion-source",
            "--reset-restarts",
            "--budget",
            "--lock-fd",
            "--input-fd",
            "--frame-shm-fd",
            "--second-frame-shm-fd",
            "--usb-storage-fd",
            "--firmware",
            "--com1-live",
            "--display-test-disk",
            "--display-test-sha256",
        ],
        // `--parallel` is accepted and ignored: VMHost passes it for an unattended installation, but the
        // execution mode is the plan's decision (`od_install::plan::execution_mode`), not the caller's.
        &[
            "--stop-on-sigterm",
            "--stop-on-parent-exit",
            "--display-test-pci",
            "--parallel",
            "--fast-storage",
        ],
        Some("--data-disk"),
    )?;
    let data_disks = options.repeated().to_vec();
    for (index, name) in data_disks.iter().enumerate() {
        if !od_install::plan::valid_data_disk_name(name) || data_disks[..index].contains(name) {
            return Err(Failure::usage("invalid or duplicate --data-disk name"));
        }
    }
    let layout = options.bundle()?;
    options.distinct_fds(&[
        "--lock-fd",
        "--input-fd",
        "--frame-shm-fd",
        "--second-frame-shm-fd",
        "--usb-storage-fd",
    ])?;
    let completion_source_com1 = match options.get("--completion-source") {
        None | Some("payload") => false,
        Some("com1") => true,
        Some(other) => {
            return Err(Failure::usage(format!(
                "invalid --completion-source {other}; expected payload or com1"
            )));
        }
    };
    let memory_mib = options
        .number("--memory-mib", 1..=u64::from(u32::MAX))?
        .unwrap_or(DEFAULT_MEMORY_MIB) as u32;
    let vcpus = options.number("--vcpus", 2..=4)?.unwrap_or(2) as u32;
    if !matches!(vcpus, 2 | 4) {
        return Err(Failure::usage("--vcpus must be 2 or 4"));
    }
    let reset_restarts = options
        .number("--reset-restarts", 0..=u64::from(MAX_RESET_RESTARTS))?
        .map(|limit| limit as u32);
    let budget = options.number("--budget", 1..=u64::MAX)?;
    let stop_on_sigterm = options.has("--stop-on-sigterm");
    let stop_on_parent_exit = options.has("--stop-on-parent-exit");
    if stop_on_parent_exit && !stop_on_sigterm {
        return Err(Failure::usage(
            "--stop-on-parent-exit requires --stop-on-sigterm",
        ));
    }
    let firmware = options
        .get("--firmware")
        .map(|path| {
            let path = PathBuf::from(path);
            path.is_absolute()
                .then_some(path)
                .ok_or_else(|| Failure::usage("--firmware must be an absolute path"))
        })
        .transpose()?;
    let display_test_disk = options
        .get("--display-test-disk")
        .map(|path| {
            let path = PathBuf::from(path);
            path.is_absolute()
                .then_some(path)
                .ok_or_else(|| Failure::usage("--display-test-disk must be an absolute path"))
        })
        .transpose()?;
    let display_test_sha256 = options.get("--display-test-sha256").map(str::to_owned);
    match (&display_test_disk, &display_test_sha256) {
        (Some(_), Some(digest)) if valid_sha256(digest) => {}
        (Some(_), Some(_)) => {
            return Err(Failure::usage(
                "--display-test-sha256 must be 64 hexadecimal digits",
            ));
        }
        (Some(_), None) | (None, Some(_)) => {
            return Err(Failure::usage(
                "--display-test-disk and --display-test-sha256 must be used together",
            ));
        }
        (None, None) => {}
    }
    let display_test_pci = options.has("--display-test-pci");
    if display_test_pci && display_test_disk.is_none() {
        return Err(Failure::usage(
            "--display-test-pci requires --display-test-disk and --display-test-sha256",
        ));
    }
    let lock_fd = options.fd("--lock-fd")?;
    let input_fd = options.fd("--input-fd")?;
    let frame_shm_fd = options.fd("--frame-shm-fd")?;
    let second_frame_shm_fd = options.fd("--second-frame-shm-fd")?;
    let usb_storage_fd = options.fd("--usb-storage-fd")?;
    if let Some(second_fd) = second_frame_shm_fd {
        reject_fd_alias(second_fd, [lock_fd, input_fd, frame_shm_fd, usb_storage_fd])?;
    }
    Ok(Request {
        layout,
        memory_mib,
        vcpus,
        data_disks,
        display_test_disk,
        display_test_sha256,
        display_test_pci,
        parallel: options.has("--parallel"),
        nat_mac: options
            .get("--nat-mac")
            .map(|value| {
                od_install::plan::parse_nat_mac(value)
                    .ok_or_else(|| Failure::usage("invalid --nat-mac"))
            })
            .transpose()?,
        completion_source_com1,
        completion_source_given: options.has_value("--completion-source"),
        reset_restarts,
        budget,
        lock_fd,
        input_fd,
        frame_shm_fd,
        second_frame_shm_fd,
        usb_storage_fd,
        firmware,
        com1_live: options
            .get("--com1-live")
            .map(|path| {
                let path = PathBuf::from(path);
                path.is_absolute()
                    .then_some(path)
                    .ok_or_else(|| Failure::usage("--com1-live must be an absolute path"))
            })
            .transpose()?,
        stop_on_sigterm,
        stop_on_parent_exit,
        fast_storage: options.has("--fast-storage"),
    })
}

/// Reject descriptors that identify the same non-anonymous file. Some macOS
/// shm implementations report (st_dev, st_ino) as (0, 0), which carries no
/// identity information and must not make unrelated shared memories collide.
fn reject_fd_alias(second_fd: i32, other_fds: [Option<i32>; 4]) -> Result<(), Failure> {
    let second = fd_identity(second_fd)?;
    if second != (0, 0) {
        for fd in other_fds.into_iter().flatten() {
            if fd_identity(fd)? == second {
                return Err(Failure::usage(format!(
                    "--second-frame-shm-fd {second_fd} aliases descriptor {fd}"
                )));
            }
        }
    }
    Ok(())
}

fn fd_identity(fd: i32) -> Result<(u64, u64), Failure> {
    let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: fstat writes one stat structure for the open descriptor checked above.
    if unsafe { libc::fstat(fd, stat.as_mut_ptr()) } != 0 {
        return Err(Failure::usage(format!(
            "descriptor {fd} could not be inspected"
        )));
    }
    // SAFETY: fstat returned success and initialized the structure.
    let stat = unsafe { stat.assume_init() };
    Ok((stat.st_dev as u64, stat.st_ino as u64))
}

fn execute(args: &[String]) -> Result<ExitCode, Failure> {
    let request = parse(args)?;
    if !cfg!(feature = "s8-20-nvme-fixture") {
        return Err(Failure::new(
            "unsupported",
            EXIT_BUSY_OR_UNSUPPORTED,
            "this build of od-runner has no Windows machine (feature s8-20-nvme-fixture)",
        ));
    }
    let stop = if request.stop_on_sigterm {
        let flag = crate::host_stop::install()
            .map_err(|detail| Failure::new("io_error", EXIT_FAILED, detail))?;
        if request.stop_on_parent_exit {
            crate::host_stop::watch_parent(Arc::clone(&flag), PARENT_POLL);
        }
        flag
    } else {
        Arc::new(AtomicBool::new(false))
    };
    let layout = request.layout.clone();
    let lock_file = lock::take(&layout, request.lock_fd)?;

    let route = route(&layout)?;
    check_arguments(&request, &route)?;
    let launch = launch(&request, &route)?;
    if let Route::Installed {
        clean_install: true,
    } = route
    {
        // Rule 3 of the protection of an installed disk: `completed` removes `install/` unconditionally.
        remove_install_dir(&layout)?;
    }
    prepare_logs(&layout)?;
    if stop.load(Ordering::Acquire) {
        let phase = match &route {
            Route::Install { state, .. } => state.phase.as_str(),
            Route::Installed { .. } => "none",
        };
        return Ok(emit_failure(host_stop_failure(phase)));
    }

    lock::inherit_across_exec(&lock_file);
    let mut child = spawn(&launch)?;
    let mut state = match route {
        Route::Install { state, .. } => Some(state),
        Route::Installed { .. } => None,
    };
    if let Some(state) = &mut state
        && let Err(failure) = begin_attempt(&layout, state)
    {
        let _ = child.kill();
        let _ = child.wait();
        return Err(failure);
    }
    let (status, stdout) = wait(&mut child, &stop);
    let report = parse_report(&stdout);
    // The report is the child's stdout: kept as the bundle's `runner-report.json` whatever it says.
    if let Some(dir) = layout.runner_report().parent() {
        let _ = new_dir_private(dir);
    }
    let _ = replace_private_file(&layout.runner_report().to_string_lossy(), &stdout);
    let outcome = Outcome::classify(report.as_ref(), status);
    let restarts = report
        .as_ref()
        .and_then(|report| report["reset_restarts"].as_u64())
        .unwrap_or(0);
    finish_run(&request, &layout, state, outcome, restarts, report.as_ref())
}

/// A stop request that came before the machine started: the same `result` as a stop of a running
/// machine (`outcome: sigterm`, no restarts); the phase is the one the state has (`none` without).
fn host_stop_failure(phase: &'static str) -> Failure {
    Failure::new("host_stop", EXIT_STOPPED, "stopped by the host")
        .in_phase(phase)
        .with_result("outcome", "sigterm")
        .with_result("restarts", 0)
}

fn route(layout: &BundleLayout) -> Result<Route, Failure> {
    let state = read_state(layout)?;
    route_from(state, &look_at_target(layout))
}

/// What `run` does, from `od_install::start::decide_start` (the one table, shared with `status` and
/// so with VMHost: `status --boot-media` answers what this function executes). `run` does not know
/// `config.plist`, so it asks as for a machine without the medium key: with no state it is the
/// installed system. Two refusals that table does not make for that case stay here: a target that
/// cannot be looked at is never started as an installed system.
fn route_from(state: Option<InstallState>, look: &TargetLook) -> Result<Route, Failure> {
    if state.is_none() && look.pristine.is_none() {
        return Err(unknown_target(look));
    }
    match decide_start(state.as_ref(), false, look.pristine) {
        StartDecision::Install { resume } => Ok(Route::Install {
            state: state.expect("an installation has a state"),
            resume,
        }),
        StartDecision::Installed {
            clean_install_dir, ..
        } => Ok(Route::Installed {
            clean_install: clean_install_dir,
        }),
        StartDecision::NotPrepared { aux0 } => {
            let (message, phase) = match &state {
                Some(state) => (
                    if aux0 == 2 {
                        "the target disk changed since the preparation"
                    } else {
                        "the installation needs a new preparation"
                    },
                    Some(state.phase.as_str()),
                ),
                None => ("the machine is not prepared", None),
            };
            let failure = Failure::new("install_not_prepared", EXIT_FAILED, message);
            Err(match phase {
                Some(phase) => failure.in_phase(phase).with("phase", aux0),
                None => failure.with("phase", aux0),
            })
        }
        StartDecision::TargetUnknown => Err(unknown_target(look)),
    }
}

/// The options that the route does not allow (code 3), before anything is changed.
fn check_arguments(request: &Request, route: &Route) -> Result<(), Failure> {
    if request.display_test_pci && request.parallel {
        return Err(Failure::usage(
            "--display-test-pci requires interleaved execution; --parallel is not allowed",
        ));
    }
    if request.second_frame_shm_fd.is_some()
        && (!request.display_test_pci
            || request.input_fd.is_none()
            || request.frame_shm_fd.is_none())
    {
        return Err(Failure::usage(
            "--second-frame-shm-fd requires --display-test-pci, --input-fd and --frame-shm-fd",
        ));
    }
    if request.second_frame_shm_fd.is_some() && request.parallel {
        return Err(Failure::usage(
            "--second-frame-shm-fd requires interleaved execution; --parallel is not allowed",
        ));
    }
    if request.display_test_disk.is_some() && !matches!(route, Route::Installed { .. }) {
        return Err(Failure::usage(
            "display test disk is only available for an installed system",
        ));
    }
    if request.second_frame_shm_fd.is_some() && !matches!(route, Route::Installed { .. }) {
        return Err(Failure::usage(
            "--second-frame-shm-fd is only available for an installed system",
        ));
    }
    if matches!(route, Route::Installed { .. })
        && let Some(path) = request.display_test_disk.as_deref()
    {
        validate_display_test_disk_location(path, &request.layout)?;
    }
    match route {
        Route::Install { state, .. } if state.mode == InstallMode::Manual => {
            if request.input_fd.is_none() {
                return Err(Failure::usage("a manual installation needs --input-fd"));
            }
            if request.completion_source_given {
                return Err(Failure::usage(
                    "--completion-source is not for a manual installation",
                ));
            }
        }
        Route::Install { .. } => {
            if request.input_fd.is_some() || request.frame_shm_fd.is_some() {
                return Err(Failure::usage(
                    "the automatic installation takes no input or frame channel",
                ));
            }
            if request.completion_source_com1 {
                diag(
                    "completion source com1: the test fixture's evidence, not an installed Windows",
                );
            }
        }
        Route::Installed { .. } => {
            if request.completion_source_given {
                return Err(Failure::usage(
                    "--completion-source is not for an installed system",
                ));
            }
            if request.reset_restarts.is_some() {
                return Err(Failure::usage(
                    "--reset-restarts is only for the installation modes",
                ));
            }
            if request.fast_storage {
                return Err(Failure::usage(
                    "--fast-storage is only for the installation modes",
                ));
            }
            if request.display_test_disk.is_some()
                && (request.usb_storage_fd.is_some() || !request.data_disks.is_empty())
            {
                return Err(Failure::usage(
                    "display test disk cannot be combined with USB or data disks",
                ));
            }
        }
    }
    if request.frame_shm_fd.is_some() && request.input_fd.is_none() {
        return Err(Failure::usage("--frame-shm-fd needs --input-fd"));
    }
    Ok(())
}

/// The installed route may remove `install/` and rotate `logs/` before the child opens its
/// input. Require a real regular file outside both mutable bundle directories before either step.
fn validate_display_test_disk_location(
    path: &std::path::Path,
    layout: &BundleLayout,
) -> Result<(), Failure> {
    let metadata =
        fs::symlink_metadata(path).map_err(|error| Failure::io("the display test disk", &error))?;
    if !metadata.file_type().is_file() {
        return Err(Failure::usage(
            "--display-test-disk must name a direct regular file",
        ));
    }
    let source =
        fs::canonicalize(path).map_err(|error| Failure::io("the display test disk", &error))?;
    for (what, directory) in [
        ("install/", layout.install_dir()),
        ("logs/", layout.logs_dir()),
    ] {
        match fs::canonicalize(directory) {
            Ok(directory) if source.starts_with(&directory) => {
                return Err(Failure::usage(format!(
                    "--display-test-disk must be outside the bundle's {what} directory",
                )));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(Failure::io(
                    "the display test disk bundle directory",
                    &error,
                ));
            }
        }
    }
    Ok(())
}

/// The command line of the child, from the crate's plan, and the files it needs to exist.
struct Launch {
    argv: Vec<String>,
}

fn launch(request: &Request, route: &Route) -> Result<Launch, Failure> {
    let layout = &request.layout;
    let runner =
        std::env::current_exe().map_err(|error| Failure::io("the runner executable", &error))?;
    let firmware = firmware_path(request)?;
    let tools = Tools {
        runner: &runner,
        firmware: &firmware,
    };
    let files = RunFiles::in_bundle(layout);
    // No `--budget`: no limit (`budget: None` gives `--budget unlimited`). The execution mode
    // (`--parallel` or not) is the plan's decision (`od_install::plan::execution_mode`).
    let mut options = LaunchOptions::new(1);
    options.budget = request.budget;
    options.ram_mib = request.memory_mib;
    options.vcpus = request.vcpus;
    options.nat_mac = request.nat_mac;
    options.input_fd = request.input_fd;
    options.frame_shm_fd = request.frame_shm_fd;
    options.second_frame_shm_fd = request.second_frame_shm_fd;
    options.usb_storage_fd = request.usb_storage_fd;
    if request.display_test_pci {
        let (disk, sha256) = request
            .display_test_disk
            .clone()
            .zip(request.display_test_sha256.clone())
            .ok_or_else(|| {
                Failure::usage(
                    "--display-test-pci requires --display-test-disk and --display-test-sha256",
                )
            })?;
        options.display_test_pci = Some((disk, sha256));
    }
    let fast_storage = request.fast_storage;
    if fast_storage {
        validate_private_install_media(layout)?;
        options.install_media_write = true;
        options.target_write_cache = true;
    }
    let mut plan = match route {
        Route::Install { state, resume } if state.mode == InstallMode::Unattended => {
            options.reset_restarts = Some(
                request
                    .reset_restarts
                    .unwrap_or(od_install::plan::DEFAULT_RESET_RESTARTS),
            );
            options.input_fd = None;
            options.frame_shm_fd = None;
            check_install_files(
                &InstallFiles {
                    media: &layout.install_media(),
                    target: &layout.system_disk(),
                    payload: &layout.install_payload(),
                    nvram: &layout.nvram(),
                },
                target_gib(layout)?,
                condition(*resume),
            )
            .map_err(limit_failure)?;
            plan_install(tools, &layout.install_paths(), &files, &options)
        }
        Route::Install { resume, .. } => {
            options.reset_restarts = Some(
                request
                    .reset_restarts
                    .unwrap_or(od_install::plan::DEFAULT_RESET_RESTARTS),
            );
            check_manual_install_files(
                &ManualInstallFiles {
                    media: &layout.install_media(),
                    target: &layout.system_disk(),
                    nvram: &layout.nvram(),
                },
                condition(*resume),
            )
            .map_err(limit_failure)?;
            let tpm_exists = layout.tpm_state().is_file();
            plan_manual_install(
                tools,
                &layout.manual_install_paths(tpm_exists),
                &files,
                &options,
            )
        }
        Route::Installed { .. } => {
            options.reset_restarts = None;
            target_gib(layout)?;
            for (path, what) in [
                (layout.nvram(), "the NVRAM"),
                (layout.tpm_state(), "the TPM state"),
            ] {
                if !path.is_file() {
                    return Err(Failure::new(
                        "io_error",
                        EXIT_FAILED,
                        format!("{what} of the installed system is missing"),
                    ));
                }
            }
            for name in &request.data_disks {
                let path = layout.root().join("disks").join(name);
                let checked = od_host::storage_io::HostFileStorage::open_bundle_data_disk(&path)
                    .map_err(|error| {
                        Failure::new("data_disk_invalid", EXIT_FAILED, format!("{name}: {error}"))
                    })?;
                drop(checked);
            }
            let mut paths = layout.product_boot_paths();
            if request.display_test_pci && paths.payload.is_some() {
                return Err(Failure::usage(
                    "--display-test-pci requires the installed system route without a legacy payload",
                ));
            }
            paths.data_disks = request
                .data_disks
                .iter()
                .map(|name| layout.root().join("disks").join(name))
                .collect();
            plan_installed(tools, &paths, &files, &options)
        }
    }
    .map_err(plan_failure)?;
    let installed_target_only = plan.topology == Topology::InstalledTargetOnly;
    let argv = &mut plan.argv;
    if matches!(route, Route::Installed { .. })
        && !argv.iter().any(|argument| argument == "--reset-restarts")
    {
        // The plan gives an installed system no limit (`reset_restarts = None`, no flag); `boot-firmware`
        // needs it said (this is the translation the plan's contract leaves to the runner).
        argv.extend(["--reset-restarts".to_owned(), "unlimited".to_owned()]);
    }
    // The xHCI and the idle pacing of the launch are the plan's (`od_install::plan::idle_pacing`);
    // the runner only adds what is about this process: stop on SIGTERM and with the parent. The
    // plan's `--idle-pacing realtime` needs `--stop-on-sigterm`, which is passed here, always.
    // The child stops on SIGTERM (forwarded) and when this process is gone.
    argv.extend([
        "--stop-on-sigterm".to_owned(),
        "--stop-on-parent-exit".to_owned(),
    ]);
    let installed = matches!(route, Route::Installed { .. });
    append_display_test_args(argv, request, installed);
    if installed_target_only && !request.display_test_pci {
        argv.push("--display-pci".to_owned());
    }
    if let Some(live) = &request.com1_live {
        argv.extend([
            "--com1-live".to_owned(),
            live.to_string_lossy().into_owned(),
        ]);
    }
    Ok(Launch { argv: plan.argv })
}

fn valid_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn append_display_test_args(argv: &mut Vec<String>, request: &Request, installed: bool) {
    if installed && !request.display_test_pci {
        if let (Some(path), Some(sha256)) =
            (&request.display_test_disk, &request.display_test_sha256)
        {
            argv.extend([
                "--display-test-disk".to_owned(),
                path.to_string_lossy().into_owned(),
                "--display-test-sha256".to_owned(),
                sha256.clone(),
            ]);
        }
    }
}

/// The RW install medium is safe only while it is a direct file in a private, owned install dir.
/// The normal install-file checks below additionally prove that it is distinct from target,
/// payload and NVRAM and has one link. VMHost passes `--fast-storage` for installation runs; a
/// bundle whose `install/` is not private is refused rather than silently run read-only.
fn validate_private_install_media(layout: &BundleLayout) -> Result<(), Failure> {
    let uid = unsafe { libc::geteuid() };
    let install = layout.install_dir();
    let install_meta =
        fs::symlink_metadata(&install).map_err(|error| Failure::io("install/", &error))?;
    if !install_meta.is_dir()
        || install_meta.uid() != uid
        || install_meta.permissions().mode() & 0o077 != 0
    {
        return Err(Failure::new(
            "io_error",
            EXIT_FAILED,
            "install/ is not a private directory owned by this user",
        ));
    }

    let media = layout.install_media();
    let media_meta =
        fs::symlink_metadata(&media).map_err(|error| Failure::io("install/media.raw", &error))?;
    if !media_meta.is_file() || media_meta.uid() != uid {
        return Err(Failure::new(
            "io_error",
            EXIT_FAILED,
            "install/media.raw is not a direct regular file owned by this user",
        ));
    }
    if media_meta.nlink() != 1 {
        return Err(Failure::new(
            "io_error",
            EXIT_FAILED,
            "install/media.raw has more than one hard link",
        ));
    }
    Ok(())
}

fn condition(resume: bool) -> TargetCondition {
    if resume {
        TargetCondition::Existing
    } else {
        TargetCondition::Pristine
    }
}

fn limit_failure(error: LimitError) -> Failure {
    match error {
        // Only a start from `prepared` asks for a pristine target (the same answer as `route_from`).
        LimitError::TargetNotPristine => Failure::new(
            "install_not_prepared",
            EXIT_FAILED,
            "the target disk changed since the preparation",
        )
        .in_phase("prepared")
        .with("phase", 2),
        LimitError::Io { .. } => Failure::new("io_error", EXIT_FAILED, error.to_string()),
        other => Failure::usage(other.to_string()),
    }
}

fn plan_failure(error: PlanError) -> Failure {
    Failure::usage(error.to_string())
}

/// `--firmware`, else `OD_FIRMWARE_IMAGE`, else `od-firmware.bin` next to this executable.
fn firmware_path(request: &Request) -> Result<PathBuf, Failure> {
    let path = request
        .firmware
        .clone()
        .or_else(|| std::env::var_os("OD_FIRMWARE_IMAGE").map(PathBuf::from))
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(|dir| dir.join("od-firmware.bin")))
        })
        .ok_or_else(|| Failure::new("io_error", EXIT_FAILED, "the firmware image is unknown"))?;
    if !path.is_absolute() || !path.is_file() {
        return Err(Failure::new(
            "io_error",
            EXIT_FAILED,
            "the firmware image is not found",
        ));
    }
    Ok(path)
}

fn remove_install_dir(layout: &BundleLayout) -> Result<(), Failure> {
    let install = layout.install_dir();
    match fs::symlink_metadata(&install) {
        Ok(meta) if meta.is_dir() && super::is_ours(&install) => {
            fs::remove_dir_all(&install).map_err(|error| Failure::io("install/", &error))
        }
        Ok(_) => Err(Failure::new(
            "io_error",
            EXIT_FAILED,
            "install/ is not a directory of this user",
        )),
        Err(_) => Ok(()),
    }
}

/// Makes room for this run's logs: the files of the previous run become `<name>.prev`, and the
/// per-boot files of a restarting run (`*.boot.N`, which the runner creates new) are removed.
fn prepare_logs(layout: &BundleLayout) -> Result<(), Failure> {
    let logs = layout.logs_dir();
    new_dir_private(&logs).map_err(|error| Failure::io("logs/", &error))?;
    for path in [
        layout.com1_log(),
        layout.phase_log(),
        layout.stop_snapshot(),
        layout.runner_report(),
        layout.framebuffer(),
    ] {
        if path.is_file() {
            let previous = PathBuf::from(format!("{}.prev", path.display()));
            fs::rename(&path, &previous)
                .map_err(|error| Failure::io("the logs of the previous run", &error))?;
        }
    }
    let entries = fs::read_dir(&logs).map_err(|error| Failure::io("logs/", &error))?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name.to_string_lossy().contains(".boot.")
            && entry.file_type().is_ok_and(|kind| kind.is_file())
            && fs::symlink_metadata(entry.path()).is_ok_and(|meta| meta.nlink() == 1)
        {
            let _ = fs::remove_file(entry.path());
        }
    }
    Ok(())
}

fn spawn(launch: &Launch) -> Result<Child, Failure> {
    let (program, arguments) = launch
        .argv
        .split_first()
        .ok_or_else(|| Failure::new("io_error", EXIT_FAILED, "the plan is empty"))?;
    let mut command = Command::new(program);
    command
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::piped());
    // SIGTERM is blocked in the child until its handler exists (`host_stop::install` unblocks it): a
    // stop request that arrives in the first milliseconds waits instead of killing the process.
    // SAFETY: the hook runs between fork and exec and only calls async-signal-safe functions.
    unsafe {
        command.pre_exec(|| {
            let mut set: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut set);
            libc::sigaddset(&mut set, libc::SIGTERM);
            libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
            Ok(())
        });
    }
    command
        .spawn()
        .map_err(|error| Failure::io("starting the machine", &error))
}

/// `prepared` -> `installing` (or a manual `installing` again), only after the child has started.
fn begin_attempt(layout: &BundleLayout, state: &mut InstallState) -> Result<(), Failure> {
    state
        .begin_attempt(unix_now())
        .map_err(|error| state_failure(&error))?;
    state
        .write(&layout.install_state())
        .map_err(|error| state_failure(&error))?;
    emit_phase("installing", 0, state.attempt, 0, &[]);
    Ok(())
}

/// Waits for the child, forwarding the stop request, and returns its status and its whole stdout.
fn wait(child: &mut Child, stop: &Arc<AtomicBool>) -> (std::process::ExitStatus, Vec<u8>) {
    let mut stdout = child.stdout.take().expect("the child's stdout is piped");
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stdout.read_to_end(&mut bytes);
        bytes
    });
    let mut forwarded = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(_) => {
                let _ = child.kill();
                break child
                    .wait()
                    .expect("a child that was killed can be waited for");
            }
        }
        if stop.load(Ordering::Acquire) && !forwarded {
            forwarded = true;
            // SAFETY: signals a process this one started and has not yet waited for.
            unsafe {
                libc::kill(child.id() as i32, libc::SIGTERM);
            }
        }
        std::thread::sleep(CHILD_POLL);
    };
    let bytes = reader.join().unwrap_or_default();
    (status, bytes)
}

/// The report of `boot-firmware`: the last line of its stdout that is a JSON object.
fn parse_report(stdout: &[u8]) -> Option<Value> {
    String::from_utf8_lossy(stdout)
        .lines()
        .rev()
        .filter(|line| !line.trim().is_empty())
        .find_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(Value::is_object)
}

/// How the run of the machine ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Outcome {
    GuestShutdown,
    Sigterm,
    BudgetExhausted,
    ResetLimitExhausted,
    NvmeFlushFailure,
    /// The machine stopped for another reason, or the child left no report.
    RunnerError {
        report: bool,
    },
}

impl Outcome {
    fn classify(report: Option<&Value>, _status: std::process::ExitStatus) -> Self {
        let Some(report) = report else {
            return Self::RunnerError { report: false };
        };
        // With `--reset-restarts` the report is the last boot's, nested under `terminal_boot`.
        let boot = if report["terminal_boot"].is_object() {
            &report["terminal_boot"]
        } else {
            report
        };
        if report["error"]["kind"] == "nvme_flush" || boot["error"]["kind"] == "nvme_flush" {
            Self::NvmeFlushFailure
        } else if boot["host_stop"] == true || report["host_stop"] == true {
            Self::Sigterm
        } else if report["status"] == "reset_limit_exhausted" {
            Self::ResetLimitExhausted
        } else if boot["exit"] == "budget_exhausted" {
            Self::BudgetExhausted
        } else if report["status"] == "completed"
            && boot["exit"] == "stopped"
            && boot["stop_reason"] == "Shutdown"
        {
            Self::GuestShutdown
        } else {
            Self::RunnerError { report: true }
        }
    }

    /// The name in the `outcome` member of the result (CLI.md 9.3).
    fn name(self) -> &'static str {
        match self {
            Self::GuestShutdown => "guest_shutdown",
            Self::Sigterm => "sigterm",
            Self::BudgetExhausted => "budget_exhausted",
            Self::ResetLimitExhausted => "reset_limit_exhausted",
            Self::NvmeFlushFailure => "nvme_flush_failed",
            Self::RunnerError { .. } => "runner_error",
        }
    }

    /// The `failure.code` of an automatic installation that ended so.
    fn failure_code(self) -> FailureCode {
        match self {
            Self::Sigterm => FailureCode::HostStop,
            Self::BudgetExhausted => FailureCode::BudgetExhausted,
            Self::ResetLimitExhausted => FailureCode::ResetLimitExhausted,
            Self::RunnerError { report: true } | Self::GuestShutdown | Self::NvmeFlushFailure => {
                FailureCode::StopNotShutdown
            }
            Self::RunnerError { report: false } => FailureCode::RunnerExited,
        }
    }
}

/// Records the end of the run in the state and prints the result.
fn finish_run(
    request: &Request,
    layout: &BundleLayout,
    state: Option<InstallState>,
    outcome: Outcome,
    restarts: u64,
    report: Option<&Value>,
) -> Result<ExitCode, Failure> {
    let (result, code) = finish_run_result(request, layout, state, outcome, restarts, report)?;
    emit(result);
    Ok(ExitCode::from(code))
}

fn finish_run_result(
    request: &Request,
    layout: &BundleLayout,
    state: Option<InstallState>,
    outcome: Outcome,
    restarts: u64,
    _report: Option<&Value>,
) -> Result<(Value, u8), Failure> {
    let mut phase_name = "none";
    let mut failure: Option<(&'static str, String)> = None;
    if let Some(mut state) = state {
        let mut recorded = true;
        for _ in 0..restarts.min(u64::from(MAX_RESET_RESTARTS)) {
            if state.record_restart(unix_now()).is_err() {
                break;
            }
        }
        match state.mode {
            InstallMode::Unattended => {
                match settle_unattended(request, layout, &mut state, outcome) {
                    Settled::Completed => phase_name = "completed",
                    Settled::Failed(code, message) => {
                        phase_name = "failed";
                        failure = Some((code, message));
                    }
                    Settled::Unrecorded(message) => {
                        // A failed atomic replacement may have taken effect; do not assert a phase.
                        phase_name = "unknown";
                        recorded = false;
                        failure = Some(("io_error", message));
                    }
                }
            }
            InstallMode::Manual => {
                // The phase stays `installing`: the user may continue (or finish).
                phase_name = "installing";
                if let Err(error) = state.write(&layout.install_state()) {
                    if outcome != Outcome::NvmeFlushFailure {
                        return Err(state_failure(&error));
                    }
                    diag(format_args!(
                        "the installation state could not be written after NVMe flush failure: {error}"
                    ));
                    phase_name = "unknown";
                    recorded = false;
                }
            }
        }
        if recorded {
            emit_phase(phase_name, 0, state.attempt, state.restarts, &[]);
            sync_dir(&layout.install_dir());
        }
    }
    Ok(result_line(outcome, failure, phase_name, restarts))
}

/// The `result` line of a `run` that started the machine and its exit code: 0 for a guest `Shutdown`
/// (and a completed automatic installation), 5 for a stop by the host, 1 for the rest.
fn result_line(
    outcome: Outcome,
    failure: Option<(&'static str, String)>,
    phase_name: &str,
    restarts: u64,
) -> (Value, u8) {
    let (ok, code, error) = match (outcome, failure) {
        (Outcome::NvmeFlushFailure, _) => (
            false,
            EXIT_FAILED,
            Some((
                "nvme_flush",
                "a cached disk could not be synchronized".to_owned(),
            )),
        ),
        (Outcome::Sigterm, _) => (
            false,
            EXIT_STOPPED,
            Some(("host_stop", "stopped by the host".to_owned())),
        ),
        (_, Some((code, message))) => (false, EXIT_FAILED, Some((code, message))),
        (Outcome::GuestShutdown, None) => (true, 0, None),
        (other, None) => (
            false,
            EXIT_FAILED,
            Some(match other {
                Outcome::BudgetExhausted => (
                    "budget_exhausted",
                    "the instruction budget ended before the guest shut down".to_owned(),
                ),
                Outcome::ResetLimitExhausted => (
                    "reset_limit_exhausted",
                    "the guest reset more often than allowed".to_owned(),
                ),
                Outcome::RunnerError { report: true } => (
                    "stop_not_shutdown",
                    "the machine stopped for a reason other than a shutdown".to_owned(),
                ),
                _ => (
                    "io_error",
                    "the machine process ended without a report".to_owned(),
                ),
            }),
        ),
    };
    let mut result = json!({
        "event": "result", "ok": ok, "exit_code": code, "phase": phase_name,
        "outcome": outcome.name(), "restarts": restarts,
    });
    if let Some((code_name, message)) = error {
        result["error"] = json!({"code": code_name, "message": message});
    }
    (result, code)
}

enum Settled {
    Completed,
    Failed(&'static str, String),
    /// The state transition could not be recorded; the persisted phase is unknown.
    Unrecorded(String),
}

/// The automatic installation after the run: `completed` on the evidence of the guest, else `failed`
/// with the code of the reason (`od_install::markers::completion` decides about the markers).
fn settle_unattended(
    request: &Request,
    layout: &BundleLayout,
    state: &mut InstallState,
    outcome: Outcome,
) -> Settled {
    let now = unix_now();
    let mut verdict_failure = None;
    if outcome == Outcome::GuestShutdown {
        match completion_of(request, layout, state) {
            Completion::Completed(evidence) => {
                let source = CompletionSource::from(evidence);
                let recorded = state
                    .complete(source, now)
                    .map_err(|error| error.to_string())
                    .and_then(|()| {
                        state
                            .write(&layout.install_state())
                            .map_err(|error| error.to_string())
                    });
                return match recorded {
                    Ok(()) => Settled::Completed,
                    Err(error) => {
                        diag(format_args!(
                            "the completed installation could not be recorded: {error}"
                        ));
                        Settled::Unrecorded(
                            "the completed installation could not be recorded".to_owned(),
                        )
                    }
                };
            }
            Completion::NotYet => {
                verdict_failure =
                    Some("the guest shut down without the completion markers".to_owned());
            }
            Completion::Rejected(_) => {
                verdict_failure = Some("the guest's completion markers are wrong".to_owned());
            }
        }
    }
    let (code, message) = match verdict_failure {
        Some(message) => (FailureCode::MarkerInvalid, message),
        None => (outcome.failure_code(), failure_message(outcome).to_owned()),
    };
    let record = StateFailure::new(code, &message);
    if let Err(error) = state.fail(record, now) {
        diag(format_args!(
            "the failed state could not be recorded: {error}"
        ));
        return Settled::Unrecorded(format!("the failed state could not be recorded: {error}"));
    }
    if let Err(error) = state.write(&layout.install_state()) {
        diag(format_args!(
            "the failed state could not be written: {error}"
        ));
        return Settled::Unrecorded(format!("the failed state could not be written: {error}"));
    }
    Settled::Failed(code.as_str(), message)
}

fn failure_message(outcome: Outcome) -> &'static str {
    match outcome {
        Outcome::Sigterm => "stopped by the host",
        Outcome::BudgetExhausted => "the instruction budget ended before the guest shut down",
        Outcome::ResetLimitExhausted => "the guest reset more often than allowed",
        Outcome::NvmeFlushFailure => "a cached disk could not be synchronized",
        Outcome::RunnerError { report: true } | Outcome::GuestShutdown => {
            "the machine stopped for a reason other than a shutdown"
        }
        Outcome::RunnerError { report: false } => "the machine process ended without a report",
    }
}

fn completion_of(request: &Request, layout: &BundleLayout, state: &InstallState) -> Completion {
    let Some(nonce) = state.nonce.as_ref() else {
        return Completion::NotYet;
    };
    let payload = payload_image_verdict(&layout.install_payload(), nonce, None).ok();
    if request.completion_source_com1 {
        let transcript = fs::read(layout.com1_log()).unwrap_or_default();
        let com1: Verdict = com1_verdict(&transcript, nonce, None);
        completion(None, Some(&com1), true)
    } else {
        completion(payload.as_ref(), None, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::os::unix::process::ExitStatusExt;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "od-fast-storage-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn private_bundle(scratch: &Scratch) -> BundleLayout {
        let layout = BundleLayout::new(scratch.0.join("machine.odvm"));
        let install = layout.install_dir();
        fs::create_dir_all(install.parent().unwrap()).unwrap();
        fs::create_dir(&install).unwrap();
        fs::set_permissions(&install, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(layout.install_media(), b"prepared media").unwrap();
        layout
    }

    fn status() -> std::process::ExitStatus {
        std::process::ExitStatus::from_raw(0)
    }

    #[test]
    fn data_disk_arguments_are_bounded_unique_basenames() {
        let scratch = Scratch::new();
        let layout = private_bundle(&scratch);
        let bundle = layout.root().to_string_lossy().into_owned();
        let parse_names = |names: &[&str]| {
            let mut args = vec!["--bundle".to_owned(), bundle.clone()];
            for name in names {
                args.push("--data-disk".into());
                args.push((*name).into());
            }
            parse(&args)
        };
        assert_eq!(
            parse_names(&["data-a.raw", "data-b.raw", "data-c.raw"])
                .unwrap()
                .data_disks
                .len(),
            3
        );
        for bad in [
            &["data-a.raw", "data-a.raw"][..],
            &["data-a.raw", "data-b.raw", "data-c.raw", "data-d.raw"],
            &["../data-a.raw"],
            &["data-.raw"],
            &["data-A.raw"],
            &["system.raw"],
        ] {
            assert!(parse_names(bad).is_err(), "{bad:?}");
        }
        assert!(parse_names(&[&format!("data-{}.raw", "a".repeat(64))]).is_ok());
        assert!(parse_names(&[&format!("data-{}.raw", "a".repeat(65))]).is_err());
    }

    #[test]
    fn vcpu_count_defaults_to_two_and_accepts_only_two_or_four() {
        let scratch = Scratch::new();
        let _layout = private_bundle(&scratch);
        let bundle = scratch
            .0
            .join("machine.odvm")
            .to_string_lossy()
            .into_owned();
        let request = parse(&["--bundle".into(), bundle.clone()]).unwrap();
        assert_eq!(request.vcpus, 2);
        let request = parse(&[
            "--bundle".into(),
            bundle.clone(),
            "--vcpus".into(),
            "4".into(),
        ])
        .unwrap();
        assert_eq!(request.vcpus, 4);
        for value in ["1", "3", "5"] {
            let result = parse(&[
                "--bundle".into(),
                bundle.clone(),
                "--vcpus".into(),
                value.into(),
            ]);
            assert!(result.is_err(), "accepted --vcpus {value}");
        }
    }

    #[test]
    fn nat_mac_is_optional_and_strictly_validated() {
        let scratch = Scratch::new();
        let _layout = private_bundle(&scratch);
        let bundle = scratch
            .0
            .join("machine.odvm")
            .to_string_lossy()
            .into_owned();
        assert!(
            parse(&["--bundle".into(), bundle.clone()])
                .unwrap()
                .nat_mac
                .is_none()
        );
        assert_eq!(
            parse(&[
                "--bundle".into(),
                bundle.clone(),
                "--nat-mac".into(),
                "021122334455".into()
            ])
            .unwrap()
            .nat_mac,
            Some([2, 17, 34, 51, 68, 85])
        );
        for mac in ["02112233445A", "011122334455", "024f44000002", "0200"] {
            assert!(
                parse(&[
                    "--bundle".into(),
                    bundle.clone(),
                    "--nat-mac".into(),
                    mac.into()
                ])
                .is_err()
            );
        }
    }

    #[test]
    fn display_test_disk_location_is_checked_before_install_or_logs_cleanup() {
        let scratch = Scratch::new();
        let layout = private_bundle(&scratch);
        let digest = "d550d3b77849d56aa0f15ce5ca4bdd6faa2aed3d1e25f3474f61f9642a3b0c7c";
        let request_for = |path: &std::path::Path| {
            parse(&[
                "--bundle".into(),
                layout.root().to_string_lossy().into_owned(),
                "--display-test-disk".into(),
                path.to_string_lossy().into_owned(),
                "--display-test-sha256".into(),
                digest.into(),
            ])
            .unwrap()
        };
        let installed = Route::Installed {
            clean_install: true,
        };

        let outside = scratch.0.join("display.raw");
        fs::write(&outside, vec![0; 512]).unwrap();
        assert!(check_arguments(&request_for(&outside), &installed).is_ok());

        let install_source = layout.install_dir().join("display.raw");
        fs::write(&install_source, vec![0; 512]).unwrap();
        assert!(check_arguments(&request_for(&install_source), &installed).is_err());

        let actual_logs = scratch.0.join("actual-logs");
        fs::create_dir(&actual_logs).unwrap();
        let aliased_logs = layout.logs_dir();
        std::os::unix::fs::symlink(&actual_logs, &aliased_logs).unwrap();
        let logs_source = aliased_logs.join("display.raw");
        fs::write(&logs_source, vec![0; 512]).unwrap();
        assert!(check_arguments(&request_for(&logs_source), &installed).is_err());

        let symlink_source = scratch.0.join("display-link.raw");
        std::os::unix::fs::symlink(&outside, &symlink_source).unwrap();
        assert!(check_arguments(&request_for(&symlink_source), &installed).is_err());
    }

    #[cfg(feature = "s8-20-nvme-fixture")]
    #[test]
    fn display_test_pci_uses_the_real_installed_launch_for_two_and_four_vcpus() {
        let scratch = Scratch::new();
        let layout = private_bundle(&scratch);
        let firmware = scratch.0.join("firmware.rom");
        fs::write(&firmware, b"fixture firmware").unwrap();
        fs::create_dir_all(layout.nvram().parent().unwrap()).unwrap();
        fs::write(layout.nvram(), b"nvram fixture").unwrap();
        fs::create_dir_all(layout.tpm_state().parent().unwrap()).unwrap();
        fs::write(layout.tpm_state(), b"tpm fixture").unwrap();
        fs::create_dir_all(layout.system_disk().parent().unwrap()).unwrap();
        let target = fs::File::create(layout.system_disk()).unwrap();
        target.set_len(64 * od_install::limits::GIB).unwrap();
        let disk = scratch.0.join("oddisplay.raw");
        fs::write(&disk, b"display fixture").unwrap();
        let digest = "d550d3b77849d56aa0f15ce5ca4bdd6faa2aed3d1e25f3474f61f9642a3b0c7c";
        let input = fs::File::open("/dev/null").unwrap();
        let frame = fs::File::open("/dev/null").unwrap();
        let second_frame_path = scratch.0.join("second-frame.shm");
        fs::write(&second_frame_path, b"independent frame memory").unwrap();
        let second_frame = fs::File::open(&second_frame_path).unwrap();
        for vcpus in [2, 4] {
            let request = parse(&[
                "--bundle".into(),
                layout.root().to_string_lossy().into_owned(),
                "--firmware".into(),
                firmware.to_string_lossy().into_owned(),
                "--vcpus".into(),
                vcpus.to_string(),
                "--input-fd".into(),
                input.as_raw_fd().to_string(),
                "--frame-shm-fd".into(),
                frame.as_raw_fd().to_string(),
                "--second-frame-shm-fd".into(),
                second_frame.as_raw_fd().to_string(),
                "--display-test-disk".into(),
                disk.to_string_lossy().into_owned(),
                "--display-test-sha256".into(),
                digest.into(),
                "--display-test-pci".into(),
            ])
            .unwrap();
            let route = Route::Installed {
                clean_install: true,
            };
            check_arguments(&request, &route).unwrap();
            let signed_launch = launch(&request, &route).unwrap();
            let argv = &signed_launch.argv;
            assert!(argv.iter().any(|arg| arg == "--display-test-pci"));
            assert!(
                argv.windows(2)
                    .any(|pair| pair == ["--display-test-disk", disk.to_str().unwrap()])
            );
            assert!(
                argv.windows(2)
                    .any(|pair| pair == ["--display-test-sha256", digest])
            );
            assert!(
                argv.windows(2)
                    .any(|pair| pair[0] == "--vcpus" && pair[1] == vcpus.to_string())
            );
            assert!(
                argv.windows(2)
                    .any(|pair| pair == ["--reset-restarts", "unlimited"])
            );
            assert!(
                argv.windows(2)
                    .any(|pair| pair == ["--idle-pacing", "realtime"])
            );
            assert!(argv.iter().any(|arg| arg == "--xhci"));
            assert!(argv.windows(2).any(|pair| {
                pair[0] == "--input-fd" && pair[1] == input.as_raw_fd().to_string()
            }));
            assert!(argv.windows(2).any(|pair| {
                pair[0] == "--frame-shm-fd" && pair[1] == frame.as_raw_fd().to_string()
            }));
            assert!(argv.windows(2).any(|pair| {
                pair[0] == "--second-frame-shm-fd"
                    && pair[1] == second_frame.as_raw_fd().to_string()
            }));
            assert!(argv.iter().any(|arg| arg == "--stop-on-sigterm"));
            assert!(argv.iter().any(|arg| arg == "--stop-on-parent-exit"));
            assert!(!argv.iter().any(|arg| arg == "--turbo-compat32"));
            assert!(argv.iter().any(|arg| arg == "--no-turbo"));
            assert!(!argv.iter().any(|arg| arg == "--parallel"));
            assert!(crate::firmware_boot::display_test_disk_args_valid(
                &argv[2..]
            ));
            assert_eq!(
                argv.windows(2)
                    .filter(|pair| pair[0] == "--disk-write-cache")
                    .count(),
                1
            );
            assert!(
                argv.windows(2)
                    .any(|pair| pair
                        == ["--disk-write-cache", layout.system_disk().to_str().unwrap()])
            );
            assert!(!argv.iter().any(|arg| arg == "--data-disk"));
        }

        let request = parse(&[
            "--bundle".into(),
            layout.root().to_string_lossy().into_owned(),
            "--firmware".into(),
            firmware.to_string_lossy().into_owned(),
            "--input-fd".into(),
            input.as_raw_fd().to_string(),
            "--frame-shm-fd".into(),
            frame.as_raw_fd().to_string(),
            "--display-test-disk".into(),
            disk.to_string_lossy().into_owned(),
            "--display-test-sha256".into(),
            digest.into(),
        ])
        .unwrap();
        let route = Route::Installed {
            clean_install: true,
        };
        check_arguments(&request, &route).unwrap();
        let signed_launch = launch(&request, &route).unwrap();
        assert!(signed_launch.argv.iter().any(|arg| arg == "--parallel"));
        assert!(signed_launch.argv.iter().any(|arg| arg == "--display-pci"));
        assert!(
            !signed_launch
                .argv
                .iter()
                .any(|arg| arg == "--display-test-pci")
        );
        assert!(
            signed_launch
                .argv
                .windows(2)
                .any(|pair| { pair == ["--display-test-disk", disk.to_str().unwrap()] })
        );

        let ordinary = parse(&[
            "--bundle".into(),
            layout.root().to_string_lossy().into_owned(),
            "--firmware".into(),
            firmware.to_string_lossy().into_owned(),
        ])
        .unwrap();
        let ordinary_launch = launch(&ordinary, &route).unwrap();
        assert!(
            ordinary_launch
                .argv
                .iter()
                .any(|arg| arg == "--display-pci")
        );
        assert!(ordinary_launch.argv.iter().any(|arg| arg == "--parallel"));
        assert!(ordinary_launch.argv.iter().any(|arg| arg == "--xhci"));
        assert!(
            !ordinary_launch
                .argv
                .iter()
                .any(|arg| arg == "--display-test-pci")
        );
    }

    #[test]
    fn display_test_pci_rejects_invalid_combinations_before_mutation() {
        let scratch = Scratch::new();
        let layout = private_bundle(&scratch);
        let disk = scratch.0.join("oddisplay.raw");
        fs::write(&disk, b"display fixture").unwrap();
        let digest = "d550d3b77849d56aa0f15ce5ca4bdd6faa2aed3d1e25f3474f61f9642a3b0c7c";
        let args = || {
            vec![
                "--bundle".into(),
                layout.root().to_string_lossy().into_owned(),
                "--display-test-disk".into(),
                disk.to_string_lossy().into_owned(),
                "--display-test-sha256".into(),
                digest.into(),
                "--display-test-pci".into(),
            ]
        };
        let installed = Route::Installed {
            clean_install: true,
        };
        let request = parse(&args()).unwrap();
        assert!(
            check_arguments(
                &request,
                &Route::Install {
                    state: unattended_state(),
                    resume: false,
                }
            )
            .is_err()
        );

        let usb = fs::File::open("/dev/null").unwrap();
        for extra in [
            vec!["--parallel".into()],
            vec!["--fast-storage".into()],
            vec!["--data-disk".into(), "data-test.raw".into()],
            vec!["--usb-storage-fd".into(), usb.as_raw_fd().to_string()],
        ] {
            let request = parse(&[args(), extra].concat()).unwrap();
            assert!(check_arguments(&request, &installed).is_err());
        }

        let missing_pair = parse(&[
            "--bundle".into(),
            layout.root().to_string_lossy().into_owned(),
            "--display-test-pci".into(),
        ]);
        assert!(missing_pair.is_err());
    }

    #[test]
    fn second_frame_fd_rejects_missing_channels_duplicate_bad_and_aliased_descriptors() {
        let scratch = Scratch::new();
        let layout = private_bundle(&scratch);
        let base = vec![
            "--bundle".into(),
            layout.root().to_string_lossy().into_owned(),
        ];
        let parse_second = |second: i32| {
            parse(
                &[
                    base.clone(),
                    vec!["--second-frame-shm-fd".into(), second.to_string()],
                ]
                .concat(),
            )
        };
        assert!(parse_second(2).is_err());
        assert!(parse_second(i32::MAX).is_err());
        assert!(
            parse(
                &[
                    base.clone(),
                    vec![
                        "--second-frame-shm-fd".into(),
                        "3".into(),
                        "--second-frame-shm-fd".into(),
                        "4".into(),
                    ],
                ]
                .concat()
            )
            .is_err()
        );

        let frame_path = scratch.0.join("same-frame.shm");
        fs::write(&frame_path, b"frame").unwrap();
        let frame = fs::File::open(&frame_path).unwrap();
        let alias = fs::File::open(&frame_path).unwrap();
        let alias_request = parse(
            &[
                base.clone(),
                vec![
                    "--frame-shm-fd".into(),
                    frame.as_raw_fd().to_string(),
                    "--second-frame-shm-fd".into(),
                    alias.as_raw_fd().to_string(),
                ],
            ]
            .concat(),
        );
        assert!(alias_request.is_err());
        let numeric_collision = parse(
            &[
                base.clone(),
                vec![
                    "--frame-shm-fd".into(),
                    frame.as_raw_fd().to_string(),
                    "--second-frame-shm-fd".into(),
                    frame.as_raw_fd().to_string(),
                ],
            ]
            .concat(),
        );
        assert!(numeric_collision.is_err());

        let incomplete_frame_path = scratch.0.join("incomplete-second-frame.shm");
        fs::write(&incomplete_frame_path, b"second frame").unwrap();
        let incomplete_frame = fs::File::open(incomplete_frame_path).unwrap();
        let incomplete = parse(
            &[
                base.clone(),
                vec![
                    "--display-test-pci".into(),
                    "--display-test-disk".into(),
                    scratch.0.join("display.raw").to_string_lossy().into_owned(),
                    "--display-test-sha256".into(),
                    "a".repeat(64),
                    "--second-frame-shm-fd".into(),
                    incomplete_frame.as_raw_fd().to_string(),
                ],
            ]
            .concat(),
        );
        let incomplete = incomplete.unwrap();
        assert!(
            check_arguments(
                &incomplete,
                &Route::Installed {
                    clean_install: true,
                }
            )
            .is_err()
        );

        let input = fs::File::open("/dev/null").unwrap();
        let frame = fs::File::open("/dev/null").unwrap();
        let second_path = scratch.0.join("second-frame.shm");
        fs::write(&second_path, b"second frame").unwrap();
        let second = fs::File::open(second_path).unwrap();
        let mut install_args = base;
        install_args.extend([
            "--display-test-pci".into(),
            "--display-test-disk".into(),
            scratch.0.join("display.raw").to_string_lossy().into_owned(),
            "--display-test-sha256".into(),
            "a".repeat(64),
            "--input-fd".into(),
            input.as_raw_fd().to_string(),
            "--frame-shm-fd".into(),
            frame.as_raw_fd().to_string(),
            "--second-frame-shm-fd".into(),
            second.as_raw_fd().to_string(),
        ]);
        let request = parse(&install_args).unwrap();
        assert!(
            check_arguments(
                &request,
                &Route::Install {
                    state: unattended_state(),
                    resume: false,
                }
            )
            .is_err()
        );
    }

    #[test]
    fn fast_storage_is_an_explicit_flag() {
        let scratch = Scratch::new();
        let _layout = private_bundle(&scratch);
        let bundle = scratch
            .0
            .join("machine.odvm")
            .to_string_lossy()
            .into_owned();
        let request = parse(&["--bundle".into(), bundle.clone()]).unwrap();
        assert!(!request.fast_storage, "the default stays read-only");
        let request = parse(&["--bundle".into(), bundle, "--fast-storage".into()]).unwrap();
        assert!(request.fast_storage);
    }

    #[test]
    fn display_test_disk_flags_are_paired_and_forwarded_only_for_installed_runs() {
        let scratch = Scratch::new();
        let layout = private_bundle(&scratch);
        let bundle = layout.root().to_string_lossy().into_owned();
        let image = scratch.0.join("display.raw");
        let digest = "d550d3b77849d56aa0f15ce5ca4bdd6faa2aed3d1e25f3474f61f9642a3b0c7c";
        let base = vec!["--bundle".into(), bundle.clone()];
        assert!(
            parse(
                &[
                    base.clone(),
                    vec![
                        "--display-test-disk".into(),
                        image.to_string_lossy().into_owned()
                    ]
                ]
                .concat()
            )
            .is_err()
        );
        assert!(
            parse(
                &[
                    base.clone(),
                    vec!["--display-test-sha256".into(), digest.into()]
                ]
                .concat()
            )
            .is_err()
        );
        assert!(
            parse(
                &[
                    base.clone(),
                    vec![
                        "--display-test-disk".into(),
                        "relative.raw".into(),
                        "--display-test-sha256".into(),
                        digest.into()
                    ]
                ]
                .concat()
            )
            .is_err()
        );
        assert!(
            parse(
                &[
                    base.clone(),
                    vec![
                        "--display-test-disk".into(),
                        image.to_string_lossy().into_owned(),
                        "--display-test-sha256".into(),
                        "z".repeat(64),
                    ],
                ]
                .concat()
            )
            .is_err()
        );

        let args = [
            base,
            vec![
                "--display-test-disk".into(),
                image.to_string_lossy().into_owned(),
                "--display-test-sha256".into(),
                digest.into(),
            ],
        ]
        .concat();
        let request = parse(&args).unwrap();
        let mut installed_argv = Vec::new();
        append_display_test_args(&mut installed_argv, &request, true);
        assert_eq!(
            installed_argv,
            [
                "--display-test-disk",
                image.to_string_lossy().as_ref(),
                "--display-test-sha256",
                digest,
            ]
        );
        let mut install_argv = Vec::new();
        append_display_test_args(&mut install_argv, &request, false);
        assert!(install_argv.is_empty());
        assert!(
            check_arguments(
                &request,
                &Route::Install {
                    state: unattended_state(),
                    resume: false
                }
            )
            .is_err()
        );
        assert!(
            check_arguments(
                &request,
                &Route::Install {
                    state: manual_state(),
                    resume: false
                }
            )
            .is_err()
        );
    }

    #[test]
    fn fast_storage_is_for_installations_only() {
        let scratch = Scratch::new();
        let _layout = private_bundle(&scratch);
        let bundle = scratch
            .0
            .join("machine.odvm")
            .to_string_lossy()
            .into_owned();
        let mut request = parse(&["--bundle".into(), bundle, "--fast-storage".into()]).unwrap();
        let install = Route::Install {
            state: unattended_state(),
            resume: false,
        };
        check_arguments(&request, &install).unwrap();
        let installed = Route::Installed {
            clean_install: false,
        };
        let failure = check_arguments(&request, &installed).unwrap_err();
        assert_eq!(
            (failure.code, failure.exit),
            ("invalid_argument", crate::windows_install::EXIT_USAGE)
        );
        request.fast_storage = false;
        check_arguments(&request, &installed).unwrap();
    }

    #[test]
    fn fast_storage_accepts_only_direct_private_install_media() {
        let scratch = Scratch::new();
        let layout = private_bundle(&scratch);
        validate_private_install_media(&layout).unwrap();

        let external_media = scratch.0.join("external.raw");
        fs::write(&external_media, b"external").unwrap();
        fs::remove_file(layout.install_media()).unwrap();
        symlink(&external_media, layout.install_media()).unwrap();
        assert!(validate_private_install_media(&layout).is_err());

        fs::remove_file(layout.install_media()).unwrap();
        fs::remove_dir(layout.install_dir()).unwrap();
        let external_install = scratch.0.join("external-install");
        fs::create_dir(&external_install).unwrap();
        fs::set_permissions(&external_install, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(external_install.join("media.raw"), b"external").unwrap();
        symlink(&external_install, layout.install_dir()).unwrap();
        assert!(validate_private_install_media(&layout).is_err());
    }

    #[test]
    fn fast_storage_rejects_nonprivate_directory_and_hardlinked_media() {
        let scratch = Scratch::new();
        let layout = private_bundle(&scratch);
        fs::set_permissions(layout.install_dir(), fs::Permissions::from_mode(0o755)).unwrap();
        assert!(validate_private_install_media(&layout).is_err());

        fs::set_permissions(layout.install_dir(), fs::Permissions::from_mode(0o700)).unwrap();
        fs::hard_link(layout.install_media(), scratch.0.join("media-alias.raw")).unwrap();
        assert!(validate_private_install_media(&layout).is_err());
    }

    #[test]
    fn nvme_flush_failure_takes_priority_over_host_stop() {
        for report in [
            json!({"host_stop": true, "error": {"kind":"nvme_flush"}}),
            json!({"host_stop": true, "terminal_boot": {"host_stop":true, "error":{"kind":"nvme_flush"}}}),
        ] {
            let outcome = Outcome::classify(Some(&report), status());
            assert_eq!(outcome, Outcome::NvmeFlushFailure);
            let (result, code) = result_line(outcome, None, "none", 0);
            assert_eq!(code, EXIT_FAILED);
            assert_eq!(result["error"]["code"], "nvme_flush");
        }
    }

    #[test]
    fn the_report_decides_the_outcome() {
        let outcome = |report: Value| Outcome::classify(Some(&report), status());
        assert_eq!(
            outcome(json!({"exit": "stopped", "stop_reason": "Shutdown", "status": "completed"})),
            Outcome::GuestShutdown
        );
        assert_eq!(
            outcome(
                json!({"exit": "stopped", "stop_reason": "Shutdown", "status": "completed", "host_stop": true})
            ),
            Outcome::Sigterm
        );
        assert_eq!(
            outcome(
                json!({"exit": "stopped", "stop_reason": "Reset", "status": "reset_limit_exhausted"})
            ),
            Outcome::ResetLimitExhausted
        );
        assert_eq!(
            outcome(json!({"exit": "budget_exhausted", "status": "error"})),
            Outcome::BudgetExhausted
        );
        assert_eq!(
            outcome(json!({"exit": "fault", "status": "error"})),
            Outcome::RunnerError { report: true }
        );
        // The report of a run with `--reset-restarts` is the last boot's, nested; an early host stop
        // whose frame could not be dumped still is a host stop.
        assert_eq!(
            outcome(
                json!({"status": "run_error", "exit": "run_error", "terminal_boot": {"host_stop": true, "exit": "stopped"}})
            ),
            Outcome::Sigterm
        );
        assert_eq!(
            outcome(
                json!({"status": "completed", "terminal_boot": {"exit": "stopped", "stop_reason": "Shutdown"}})
            ),
            Outcome::GuestShutdown
        );
        assert_eq!(
            Outcome::classify(None, status()),
            Outcome::RunnerError { report: false }
        );
    }

    fn iso() -> od_install::state::IsoIdentity {
        od_install::state::IsoIdentity {
            sha256: "cd".repeat(32),
            size_bytes: 1 << 30,
        }
    }

    fn manual_state() -> InstallState {
        InstallState::prepared_manual(iso(), 1_000).unwrap()
    }

    fn unattended_state() -> InstallState {
        let nonce = od_install::Nonce::generate().unwrap();
        let edition = od_install::state::Edition {
            index: 2,
            name: "Windows 11 Pro".to_owned(),
        };
        InstallState::prepared(nonce, iso(), edition, 1_000).unwrap()
    }

    fn look(pristine: Option<bool>) -> TargetLook {
        TargetLook {
            pristine,
            cause: pristine.is_none().then(|| "no such file".to_owned()),
        }
    }

    fn refusal(route: Result<Route, Failure>) -> Failure {
        match route {
            Err(failure) => failure,
            Ok(_) => panic!("expected a refusal"),
        }
    }

    #[test]
    fn the_route_is_the_start_decision_of_the_crate() {
        // No state: the installed system whatever the target is, except one that cannot be looked at.
        for pristine in [Some(true), Some(false)] {
            assert!(matches!(
                route_from(None, &look(pristine)),
                Ok(Route::Installed {
                    clean_install: false
                })
            ));
        }
        let failure = refusal(route_from(None, &look(None)));
        assert_eq!((failure.code, failure.exit), ("io_error", EXIT_FAILED));
        // `prepared` installs on a pristine target, any mode.
        for state in [manual_state(), unattended_state()] {
            assert!(matches!(
                route_from(Some(state.clone()), &look(Some(true))),
                Ok(Route::Install { resume: false, .. })
            ));
            // A target that is not pristine any more: `install_not_prepared`, phase 2 in the error.
            let failure = refusal(route_from(Some(state.clone()), &look(Some(false))));
            assert_eq!(failure.code, "install_not_prepared");
            assert_eq!(failure.phase, Some("prepared"));
            assert_eq!(failure.extra, vec![("phase", json!(2))]);
            // One that cannot be looked at: `io_error`.
            let failure = refusal(route_from(Some(state), &look(None)));
            assert_eq!(failure.code, "io_error");
        }
        // A manual `installing` resumes whatever the target says.
        let mut manual_installing = manual_state();
        manual_installing.begin_attempt(2).unwrap();
        for pristine in [Some(true), Some(false), None] {
            assert!(matches!(
                route_from(Some(manual_installing.clone()), &look(pristine)),
                Ok(Route::Install { resume: true, .. })
            ));
        }
        // An unattended `installing` and a `failed` need a new preparation (phase 3 and 5).
        let mut unattended_installing = unattended_state();
        unattended_installing.begin_attempt(2).unwrap();
        let failure = refusal(route_from(
            Some(unattended_installing.clone()),
            &look(Some(true)),
        ));
        assert_eq!(failure.extra, vec![("phase", json!(3))]);
        assert_eq!(failure.phase, Some("installing"));
        let mut failed = unattended_installing;
        failed
            .fail(StateFailure::new(FailureCode::HostStop, "stopped"), 3)
            .unwrap();
        let failure = refusal(route_from(Some(failed), &look(None)));
        assert_eq!(failure.extra, vec![("phase", json!(5))]);
        assert_eq!(failure.phase, Some("failed"));
        // `completed` runs the installed system and cleans `install/`, even if the target is unreadable.
        let mut completed = manual_installing;
        completed.complete_by_user(3).unwrap();
        assert!(matches!(
            route_from(Some(completed), &look(None)),
            Ok(Route::Installed {
                clean_install: true
            })
        ));
    }

    #[test]
    fn nvme_flush_failure_survives_state_write_failure_in_both_install_modes() {
        for mut state in [manual_state(), unattended_state()] {
            let scratch = Scratch::new();
            let layout = private_bundle(&scratch);
            // A directory at the state-file path makes atomic replacement fail even as root.
            fs::create_dir(layout.install_state()).unwrap();
            state.begin_attempt(1_001).unwrap();
            let bundle = layout.root().to_string_lossy().into_owned();
            let request = parse(&["--bundle".into(), bundle]).unwrap();
            let (result, code) = finish_run_result(
                &request,
                &layout,
                Some(state),
                Outcome::NvmeFlushFailure,
                1,
                None,
            )
            .unwrap();
            assert_eq!(code, EXIT_FAILED);
            assert_eq!(result["error"]["code"], "nvme_flush");
            assert_eq!(result["outcome"], "nvme_flush_failed");
            assert_eq!(result["phase"], "unknown");
            assert!(layout.install_state().is_dir());
        }
    }

    #[test]
    fn the_result_line_has_the_outcome_the_code_and_the_error_of_each_end() {
        let line = |outcome, failure: Option<(&'static str, &str)>, phase| {
            let failure = failure.map(|(code, message)| (code, message.to_owned()));
            result_line(outcome, failure, phase, 2)
        };
        let (result, code) = line(Outcome::GuestShutdown, None, "none");
        assert_eq!(code, 0);
        assert_eq!(
            result,
            json!({"event": "result", "ok": true, "exit_code": 0, "phase": "none",
                   "outcome": "guest_shutdown", "restarts": 2})
        );
        let (result, code) = line(Outcome::Sigterm, None, "installing");
        assert_eq!(
            (code, result["error"]["code"].clone()),
            (5, json!("host_stop"))
        );
        assert_eq!(
            (result["ok"].clone(), result["outcome"].clone()),
            (json!(false), json!("sigterm"))
        );
        for (outcome, name, text) in [
            (
                Outcome::BudgetExhausted,
                "budget_exhausted",
                "budget_exhausted",
            ),
            (
                Outcome::ResetLimitExhausted,
                "reset_limit_exhausted",
                "reset_limit_exhausted",
            ),
            (
                Outcome::RunnerError { report: true },
                "stop_not_shutdown",
                "runner_error",
            ),
            // A machine process without a report: `io_error` in a manual run (no state to say more).
            (
                Outcome::RunnerError { report: false },
                "io_error",
                "runner_error",
            ),
        ] {
            let (result, code) = line(outcome, None, "installing");
            assert_eq!(code, 1, "{name}");
            assert_eq!(result["error"]["code"], name);
            assert_eq!(result["outcome"], text);
            assert_eq!(result["phase"], "installing");
        }
        // The failure the state recorded wins over the outcome's own text, with code 1.
        let (result, code) = line(
            Outcome::GuestShutdown,
            Some(("marker_invalid", "the guest's completion markers are wrong")),
            "failed",
        );
        assert_eq!(
            (code, result["error"]["code"].clone()),
            (1, json!("marker_invalid"))
        );
        assert_eq!(result["outcome"], "guest_shutdown");
        // A stop request before the machine started carries the same members.
        let early = host_stop_failure("prepared");
        assert_eq!(
            (early.code, early.exit, early.phase),
            ("host_stop", EXIT_STOPPED, Some("prepared"))
        );
        assert_eq!(
            early.result_extra,
            vec![("outcome", json!("sigterm")), ("restarts", json!(0))]
        );
    }

    #[test]
    fn the_last_json_object_of_the_output_is_the_report() {
        assert!(parse_report(b"").is_none());
        assert!(parse_report(b"not json\n").is_none());
        assert_eq!(parse_report(b"{\"a\":1}\n{\"b\":2}\n").unwrap()["b"], 2);
        assert!(parse_report(b"[1]\n").is_none());
    }
}
