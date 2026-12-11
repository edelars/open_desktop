//! `od-runner windows-install prepare|run|finish|status`: the Windows installation of a machine
//! bundle (docs/specs/CLI.md 9.3), a thin wrapper over the `od-install` crate. The routes (what a
//! state allows, what a preparation does and in which order, how a run ends) are crate calls; this
//! module reads the command line, takes the bundle's lock, runs the effects in the order the
//! contract demands and prints the JSON lines VMHost reads.
//!
//! Output (stdout, one object per line, keys sorted): `{"event":"phase"}`, `{"event":"progress"}`,
//! and last `{"event":"result"}` (`status` prints one `{"event":"status"}` object instead).
//! Diagnostics go to stderr. A password and the ISO never appear in argv, output or state.

mod finish_cmd;
mod lock;
mod prepare;
mod run_cmd;
mod snapshot;

use od_install::state::{InstallState, StateError};
use od_install::{BundleLayout, InstallPhase};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::ExitCode;

/// Exit codes of CLI.md 9.3.
pub(crate) const EXIT_FAILED: u8 = 1;
pub(crate) const EXIT_USAGE: u8 = 3;
pub(crate) const EXIT_BUSY_OR_UNSUPPORTED: u8 = 4;
pub(crate) const EXIT_STOPPED: u8 = 5;

pub fn run(args: &[String]) -> ExitCode {
    let Some((verb, rest)) = args.split_first() else {
        return emit_failure(Failure::usage(
            "a subcommand is required: prepare, run, finish or status",
        ));
    };
    match verb.as_str() {
        "prepare" => prepare::run(rest),
        "run" => run_cmd::run(rest),
        "finish" => finish_cmd::finish(rest),
        "status" => finish_cmd::status(rest),
        "snapshot" => snapshot::run(rest),
        _ => emit_failure(Failure::usage(format!("unknown subcommand {verb}"))),
    }
}

/// Why an operation ended without success: the `error` object of the result line and the exit code.
#[derive(Debug)]
pub(crate) struct Failure {
    pub code: &'static str,
    pub message: String,
    pub exit: u8,
    /// The phase of the result line (`prepared`, `installing`, ...), when the failure belongs to one.
    pub phase: Option<&'static str>,
    /// More members of `error` (`check`, `phase`, `required`, `available`).
    pub extra: Vec<(&'static str, Value)>,
    /// Members of the `result` line itself (`outcome`, `restarts` of a `run`).
    pub result_extra: Vec<(&'static str, Value)>,
}

impl Failure {
    pub fn new(code: &'static str, exit: u8, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            exit,
            phase: None,
            extra: Vec::new(),
            result_extra: Vec::new(),
        }
    }

    pub fn usage(message: impl Into<String>) -> Self {
        Self::new("invalid_argument", EXIT_USAGE, message)
    }

    pub fn io(what: &str, error: &io::Error) -> Self {
        // `Display` of an `io::Error` names the OS error, never a path.
        Self::new("io_error", EXIT_FAILED, format!("{what}: {error}"))
    }

    pub fn with(mut self, key: &'static str, value: impl Into<Value>) -> Self {
        self.extra.push((key, value.into()));
        self
    }

    /// A member of the `result` line (not of `error`).
    pub fn with_result(mut self, key: &'static str, value: impl Into<Value>) -> Self {
        self.result_extra.push((key, value.into()));
        self
    }

    pub fn in_phase(mut self, phase: &'static str) -> Self {
        self.phase = Some(phase);
        self
    }
}

/// Prints one JSON line. A reader that is gone (EPIPE: VMHost died, which is the very case
/// `--stop-on-parent-exit` is for) is not an error worth a panic: the run goes on and stops itself.
pub(crate) fn emit(value: Value) {
    let _ = writeln!(io::stdout().lock(), "{value}");
}

/// One line of diagnostics on stderr; a closed stderr is ignored like a closed stdout.
pub(crate) fn diag(message: impl std::fmt::Display) {
    let _ = writeln!(io::stderr().lock(), "{message}");
}

pub(crate) fn emit_failure(failure: Failure) -> ExitCode {
    let mut error = Map::new();
    error.insert("code".into(), json!(failure.code));
    error.insert("message".into(), json!(failure.message));
    for (key, value) in failure.extra {
        error.insert(key.into(), value);
    }
    let mut result = json!({
        "event": "result",
        "ok": false,
        "exit_code": failure.exit,
        "error": Value::Object(error),
    });
    if let Some(phase) = failure.phase {
        result["phase"] = json!(phase);
    }
    for (key, value) in failure.result_extra {
        result[key] = value;
    }
    emit(result);
    ExitCode::from(failure.exit)
}

pub(crate) fn emit_success(phase: Option<&str>, extra: &[(&str, Value)]) -> ExitCode {
    let mut result = json!({"event": "result", "ok": true, "exit_code": 0});
    if let Some(phase) = phase {
        result["phase"] = json!(phase);
    }
    for (key, value) in extra {
        result[*key] = value.clone();
    }
    emit(result);
    ExitCode::SUCCESS
}

/// `{"event":"phase"}`: the phase after a change; `step` is 1 to 6 while `preparing`, else 0.
pub(crate) fn emit_phase(
    phase: &str,
    step: u32,
    attempt: u32,
    restarts: u32,
    extra: &[(&str, Value)],
) {
    let mut line = json!({
        "event": "phase", "phase": phase, "step": step,
        "attempt": attempt, "restarts": restarts,
    });
    for (key, value) in extra {
        line[*key] = value.clone();
    }
    emit(line);
}

/// The options of one subcommand: values by name and the switches that were given.
pub(crate) struct Options {
    values: BTreeMap<&'static str, String>,
    repeated: Vec<String>,
    switches: Vec<&'static str>,
}

impl Options {
    /// Parses `args` against the allowed value options and switches; an unknown or repeated option,
    /// or a value option without a value, is a usage error.
    pub fn parse(
        args: &[String],
        values: &[&'static str],
        switches: &[&'static str],
    ) -> Result<Self, Failure> {
        Self::parse_with_repeated(args, values, switches, None)
    }
    pub fn parse_with_repeated(
        args: &[String],
        values: &[&'static str],
        switches: &[&'static str],
        repeated: Option<&str>,
    ) -> Result<Self, Failure> {
        let mut parsed = Self {
            values: BTreeMap::new(),
            repeated: Vec::new(),
            switches: Vec::new(),
        };
        let mut index = 0;
        while index < args.len() {
            let name = args[index].as_str();
            if repeated == Some(name) {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| Failure::usage(format!("{name} needs a value")))?;
                if parsed.repeated.len() >= 3 {
                    return Err(Failure::usage("at most three data disks"));
                }
                parsed.repeated.push(value.clone());
                index += 2;
            } else if let Some(switch) = switches.iter().find(|candidate| **candidate == name) {
                if parsed.switches.contains(switch) {
                    return Err(Failure::usage(format!("{name} is given twice")));
                }
                parsed.switches.push(switch);
                index += 1;
            } else if let Some(option) = values.iter().find(|candidate| **candidate == name) {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| Failure::usage(format!("{name} needs a value")))?;
                if parsed.values.insert(option, value.clone()).is_some() {
                    return Err(Failure::usage(format!("{name} is given twice")));
                }
                index += 2;
            } else {
                return Err(Failure::usage(format!("unknown argument {name}")));
            }
        }
        Ok(parsed)
    }

    pub fn repeated(&self) -> &[String] {
        &self.repeated
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.values.get(name).map(String::as_str)
    }

    pub fn has(&self, name: &str) -> bool {
        self.switches.contains(&name)
    }

    pub fn has_value(&self, name: &str) -> bool {
        self.values.contains_key(name)
    }

    /// A decimal number within `range`.
    pub fn number(
        &self,
        name: &str,
        range: std::ops::RangeInclusive<u64>,
    ) -> Result<Option<u64>, Failure> {
        self.get(name)
            .map(|text| {
                text.parse::<u64>()
                    .ok()
                    .filter(|number| range.contains(number))
                    .ok_or_else(|| {
                        Failure::usage(format!(
                            "{name} must be a number from {} to {}",
                            range.start(),
                            range.end()
                        ))
                    })
            })
            .transpose()
    }

    /// A descriptor number above the standard streams that is open in this process.
    pub fn fd(&self, name: &str) -> Result<Option<i32>, Failure> {
        let Some(number) = self.number(name, 3..=i32::MAX as u64)? else {
            return Ok(None);
        };
        let fd = number as i32;
        // SAFETY: `fcntl(F_GETFD)` only reads the descriptor flags.
        if unsafe { libc::fcntl(fd, libc::F_GETFD) } < 0 {
            return Err(Failure::usage(format!(
                "{name} {fd} is not an open descriptor"
            )));
        }
        Ok(Some(fd))
    }

    /// The descriptor options named in `names` must name different descriptors (the same number
    /// twice would hand one open file to two readers). Checked on the numbers: usage error, code 3.
    pub fn distinct_fds(&self, names: &[&str]) -> Result<(), Failure> {
        let mut seen: Vec<(&str, &str)> = Vec::new();
        for name in names {
            if let Some(value) = self.get(name) {
                if let Some((other, _)) = seen.iter().find(|(_, taken)| *taken == value) {
                    return Err(Failure::usage(format!(
                        "{name} and {other} name the same descriptor"
                    )));
                }
                seen.push((name, value));
            }
        }
        Ok(())
    }

    /// The `--bundle` directory: an absolute path of an existing directory.
    pub fn bundle(&self) -> Result<BundleLayout, Failure> {
        let path = self
            .get("--bundle")
            .ok_or_else(|| Failure::usage("--bundle DIR is required"))?;
        let path = Path::new(path);
        if !path.is_absolute() {
            return Err(Failure::usage("--bundle must be an absolute path"));
        }
        match fs::metadata(path) {
            Ok(meta) if meta.is_dir() => Ok(BundleLayout::new(path)),
            Ok(_) => Err(Failure::usage("--bundle is not a directory")),
            Err(error) => Err(Failure::usage(format!("--bundle: {error}"))),
        }
    }
}

/// Reads `install/state.json`: `None` when there is none, a failure (the file is never touched)
/// when it cannot be read or is of a newer version.
pub(crate) fn read_state(layout: &BundleLayout) -> Result<Option<InstallState>, Failure> {
    let path = layout.install_state();
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(Failure::io("install state", &error)),
        Ok(_) => InstallState::read(&path)
            .map(Some)
            .map_err(|error| state_failure(&error)),
    }
}

pub(crate) fn state_failure(error: &StateError) -> Failure {
    Failure::new("io_error", EXIT_FAILED, format!("install state: {error}"))
}

/// The target disk of the bundle as a whole number of GiB from 64 to 1023.
pub(crate) fn target_gib(layout: &BundleLayout) -> Result<u32, Failure> {
    let path = layout.system_disk();
    let meta = fs::metadata(&path).map_err(|_| {
        Failure::new(
            "disk_image_unavailable",
            EXIT_USAGE,
            "the target disk image is missing",
        )
    })?;
    if !meta.is_file() {
        return Err(Failure::new(
            "disk_image_unavailable",
            EXIT_USAGE,
            "the target disk image is not a regular file",
        ));
    }
    let gib = od_install::limits::GIB;
    if meta.len() % gib != 0 {
        return Err(Failure::usage(
            "the target disk is not a whole number of GiB",
        ));
    }
    let gib = u32::try_from(meta.len() / gib).unwrap_or(u32::MAX);
    od_install::limits::check_target_request(gib)
        .map_err(|error| Failure::usage(error.to_string()))?;
    Ok(gib)
}

/// What `START` needs to know about the target disk: pristine (`Some(true)`), not (`Some(false)`)
/// or not determined (`None`, with the reason in `cause`: no file, no permission, not a file...).
pub(crate) struct TargetLook {
    pub pristine: Option<bool>,
    pub cause: Option<String>,
}

pub(crate) fn look_at_target(layout: &BundleLayout) -> TargetLook {
    use od_install::limits::{LimitError, check_target_pristine};
    match check_target_pristine(&layout.system_disk()) {
        Ok(()) => TargetLook {
            pristine: Some(true),
            cause: None,
        },
        Err(LimitError::TargetNotPristine) => TargetLook {
            pristine: Some(false),
            cause: None,
        },
        Err(error) => TargetLook {
            pristine: None,
            cause: Some(error.to_string()),
        },
    }
}

/// The refusal when the target decides and could not be looked at: never "installed" by default.
pub(crate) fn unknown_target(look: &TargetLook) -> Failure {
    Failure::new(
        "io_error",
        EXIT_FAILED,
        format!(
            "the state of the target disk cannot be determined: {}",
            look.cause.as_deref().unwrap_or("unknown")
        ),
    )
}

/// The names of phases in the lines (`prepared`, ...), from the crate's own.
pub(crate) fn phase_name(phase: InstallPhase) -> &'static str {
    phase.as_str()
}

/// Whether `path` is a directory entry of this uid (used before deleting leftovers).
pub(crate) fn is_ours(path: &Path) -> bool {
    // SAFETY: `geteuid` has no preconditions.
    let uid = unsafe { libc::geteuid() };
    fs::symlink_metadata(path).is_ok_and(|meta| meta.uid() == uid)
}

pub(crate) fn new_dir_private(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    match fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
    {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error),
    }
}

/// `fsync` of a directory (best effort: a directory entry that is lost on a power cut is a
/// state the contract's order of effects already tolerates).
pub(crate) fn sync_dir(path: &Path) {
    if let Ok(dir) = fs::File::open(path) {
        let _ = dir.sync_all();
    }
}

/// Removes a file; a missing one is fine.
pub(crate) fn remove_file_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|argument| (*argument).to_owned()).collect()
    }

    const VALUES: &[&str] = &["--bundle", "--budget"];
    const SWITCHES: &[&str] = &["--parallel"];

    #[test]
    fn options_take_values_and_switches_once_and_refuse_the_rest() {
        let parsed = Options::parse(
            &args(&["--bundle", "/b", "--parallel", "--budget", "7"]),
            VALUES,
            SWITCHES,
        )
        .unwrap();
        assert_eq!(parsed.get("--bundle"), Some("/b"));
        assert!(parsed.has("--parallel") && !parsed.has("--budget"));
        assert_eq!(parsed.number("--budget", 1..=10).unwrap(), Some(7));
        for bad in [
            &["--bundle"][..],
            &["--bundle", "a", "--bundle", "b"],
            &["--parallel", "--parallel"],
            &["--unknown"],
            &["positional"],
        ] {
            let failure = Options::parse(&args(bad), VALUES, SWITCHES)
                .err()
                .expect("refused");
            assert_eq!(
                (failure.code, failure.exit),
                ("invalid_argument", EXIT_USAGE),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn numbers_outside_their_range_and_descriptors_that_are_not_open_are_usage_errors() {
        let parsed = Options::parse(&args(&["--budget", "0"]), VALUES, SWITCHES).unwrap();
        assert_eq!(
            parsed
                .number("--budget", 1..=10)
                .err()
                .map(|failure| failure.exit),
            Some(EXIT_USAGE)
        );
        let parsed = Options::parse(&args(&["--budget", "-1"]), VALUES, SWITCHES).unwrap();
        assert!(parsed.number("--budget", 0..=10).is_err());
        let parsed = Options::parse(&args(&["--budget", "999"]), &["--budget"], &[]).unwrap();
        assert!(parsed.fd("--budget").is_err(), "descriptor 999 is not open");
        let parsed = Options::parse(&args(&["--budget", "1"]), &["--budget"], &[]).unwrap();
        assert!(
            parsed.fd("--budget").is_err(),
            "the standard streams are not channels"
        );
    }

    #[test]
    fn descriptor_options_must_name_different_descriptors() {
        let names = ["--lock-fd", "--iso-fd", "--password-fd"];
        let parse = |list: &[&str]| {
            Options::parse(&args(list), &names, &[])
                .unwrap()
                .distinct_fds(&names)
        };
        assert!(parse(&["--lock-fd", "4", "--iso-fd", "3", "--password-fd", "5"]).is_ok());
        assert!(parse(&["--lock-fd", "4"]).is_ok());
        assert!(parse(&[]).is_ok());
        for pair in [
            ["--lock-fd", "--iso-fd"],
            ["--iso-fd", "--password-fd"],
            ["--lock-fd", "--password-fd"],
        ] {
            let failure = parse(&[pair[0], "4", pair[1], "4"]).expect_err("the same number twice");
            assert_eq!(
                (failure.code, failure.exit),
                ("invalid_argument", EXIT_USAGE)
            );
        }
    }

    #[test]
    fn the_bundle_is_an_absolute_existing_directory() {
        let dir = std::env::temp_dir();
        let given = dir.to_string_lossy().into_owned();
        let parsed = Options::parse(&args(&["--bundle", &given]), VALUES, SWITCHES).unwrap();
        assert!(parsed.bundle().is_ok());
        for bad in ["relative/path", "/definitely/not/here", "/etc/hosts"] {
            let parsed = Options::parse(&args(&["--bundle", bad]), VALUES, SWITCHES).unwrap();
            assert_eq!(
                parsed.bundle().err().map(|failure| failure.exit),
                Some(EXIT_USAGE),
                "{bad}"
            );
        }
        let none = Options::parse(&[], VALUES, SWITCHES).unwrap();
        assert!(none.bundle().is_err());
    }
}
