//! The runner's files of machine state: the NVRAM snapshot and the TPM state a run reads and
//! writes (`--nvram-in/--nvram-out`, `--tpm-state-in/--tpm-state-out`), and the Secure Boot
//! defaults store `windows-install prepare` starts a machine with.
//!
//! **Bundle mode** is a run whose output path is its input path. Every file is replaced by a
//! synced temporary file `.<name>.tmp-<pid>-<n>` (mode 0600, same directory) renamed over it, so a
//! reader or a crash sees the old file or the whole new one. The pair is published NVRAM first,
//! then TPM, and only at a clean boundary of the machine (`Shutdown`, `Reset`): between the two
//! `rename`s there is a window in which the pair is mixed (a process killed there leaves the new
//! NVRAM and the old TPM state); every other stop leaves both files as they were.

use crate::firmware_boot::TPM_STATE_MAX_BYTES;
use od_machine::{NvramDevice, SecureBootKeys};
use std::fs;
use std::io;
use std::path::Path;
use std::process::{Command, Stdio};

/// The stops after which the machine state is whole: the guest powered off, or reset the board.
/// Every other stop (a fault, a halt, an unsupported instruction, an exhausted budget, an error of
/// the run) says nothing about the state, and a bundle keeps its last whole pair.
pub(crate) fn is_clean_boundary(exit: &str, stop_reason: Option<&str>) -> bool {
    exit == "stopped" && matches!(stop_reason, Some("Shutdown" | "Reset"))
}

/// Atomically replaces `path` (or creates it) with `bytes`: `od_install::replace_file` (a synced
/// temporary file `.<name>.tmp-<pid>-<n>` of mode 0600 in the same directory is renamed over it, so a
/// reader or a crash sees the old file or the whole new one, also when the run reads the same path as
/// its input in bundle mode). `.<name>.tmp-*` is the name `remove_stale_temporaries` cleans.
pub(crate) fn replace_private_file(path: &str, bytes: &[u8]) -> io::Result<()> {
    od_install::replace_file(Path::new(path), bytes)
}

/// Removes the temporary files a killed run of this runner left next to `path`
/// (`.<name>.tmp-<pid>-<n>` of a process that no longer exists, a regular file of this user).
/// Called once at the start of a run that will publish `path`; returns how many it removed.
pub(crate) fn remove_stale_temporaries(path: &str) -> usize {
    use std::os::unix::fs::MetadataExt;
    let target = Path::new(path);
    let (Some(name), Some(parent)) = (
        target.file_name().and_then(|name| name.to_str()),
        target.parent().map(|p| {
            if p.as_os_str().is_empty() {
                Path::new(".")
            } else {
                p
            }
        }),
    ) else {
        return 0;
    };
    let prefix = format!(".{name}.tmp-");
    let Ok(entries) = fs::read_dir(parent) else {
        return 0;
    };
    // SAFETY: `geteuid` has no preconditions.
    let uid = unsafe { libc::geteuid() };
    let mut removed = 0;
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let Some(suffix) = file_name
            .to_str()
            .and_then(|text| text.strip_prefix(&prefix))
        else {
            continue;
        };
        let Some((pid, counter)) = suffix.split_once('-') else {
            continue;
        };
        let (Ok(pid), Ok(_)) = (pid.parse::<i32>(), counter.parse::<u32>()) else {
            continue;
        };
        // SAFETY: signal 0 only checks that the process exists.
        let alive = unsafe { libc::kill(pid, 0) } == 0
            || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH);
        if alive {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if meta.is_file() && meta.uid() == uid && fs::remove_file(entry.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// [`replace_private_file`] for the private TPM state: the size limit of the state and a private
/// directory; an existing file is replaced.
pub(crate) fn replace_tpm_state(path: &str, bytes: &[u8]) -> io::Result<()> {
    #[cfg(not(unix))]
    return Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "private TPM state requires Unix file permissions",
    ));
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if bytes.len() as u64 > TPM_STATE_MAX_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "TPM state exceeds the size limit",
            ));
        }
        let parent = Path::new(path)
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        if fs::metadata(parent)?.mode() & 0o077 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "TPM state directory must be private",
            ));
        }
        replace_private_file(path, bytes)
    }
}

/// The NVRAM and the TPM state at a clean boundary of the machine, to `--nvram-out` and
/// `--tpm-state-out` (atomic replacement; either path may be the input of the run), NVRAM first.
/// `Err` names the output that failed.
pub(crate) fn publish_state_pair(
    nvram_out: Option<&str>,
    tpm_out: Option<&str>,
    nvram: Option<&[u8]>,
    tpm: Option<&[u8]>,
) -> Result<(), (&'static str, io::Error)> {
    if let (Some(path), Some(bytes)) = (nvram_out, nvram) {
        replace_private_file(path, bytes).map_err(|error| ("nvram_out", error))?;
    }
    if let (Some(path), Some(bytes)) = (tpm_out, tpm) {
        replace_tpm_state(path, bytes).map_err(|error| ("tpm_state_out", error))?;
    }
    Ok(())
}

/// The NVRAM snapshot with the Secure Boot keys in setup mode (`platform_certificate` is `None`)
/// or in defaults mode (the DER certificate becomes the public platform key). With `prior`
/// the other variables of that snapshot are kept and only the keys are reset.
pub(crate) fn secure_boot_snapshot(
    prior: Option<&[u8]>,
    platform_certificate: Option<Vec<u8>>,
) -> Result<Vec<u8>, String> {
    let keys = match &platform_certificate {
        Some(certificate) => SecureBootKeys::Defaults {
            public_platform_key: certificate,
        },
        None => SecureBootKeys::SetupMode,
    };
    let device = match prior {
        Some(bytes) => NvramDevice::reset_secure_boot_keys(bytes, keys),
        None => NvramDevice::with_secure_boot_keys(keys),
    }
    .map_err(|error| error.to_string())?;
    Ok(device.nvram_snapshot())
}

pub(crate) fn generate_platform_certificate() -> Result<Vec<u8>, String> {
    let output = Command::new("openssl")
        .args([
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-batch",
            "-sha256",
            "-days",
            "365",
            "-subj",
            "/CN=Open Desktop VM Platform Key",
            "-keyout",
            "/dev/null",
            "-outform",
            "DER",
        ])
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("openssl: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "openssl: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(output.stdout)
}

/// The runner's implementation of the `od-install` boundary for the cold-start NVRAM of a
/// Windows installation: the same defaults-mode store `prepare-secure-boot-nvram defaults`
/// writes (a fresh platform certificate from the external `openssl`, no prior snapshot).
#[derive(Clone, Copy, Debug, Default)]
#[allow(dead_code)] // used by `windows-install prepare` and the test
pub struct RunnerNvramSource;

impl od_install::nvram::SecureBootNvramSource for RunnerNvramSource {
    fn secure_boot_defaults(&self) -> Result<Vec<u8>, String> {
        secure_boot_snapshot(None, Some(generate_platform_certificate()?))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn only_shutdown_and_reset_are_clean_boundaries() {
        assert!(is_clean_boundary("stopped", Some("Shutdown")));
        assert!(is_clean_boundary("stopped", Some("Reset")));
        assert!(!is_clean_boundary("stopped", None));
        assert!(!is_clean_boundary("budget_exhausted", Some("Shutdown")));
        assert!(!is_clean_boundary("fault", None));
        assert!(!is_clean_boundary("stopped", Some("Other")));
    }

    #[test]
    fn stale_temporaries_of_dead_processes_are_removed_and_nothing_else() {
        let dir = std::env::temp_dir().join(format!("od-state-files-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        let state = dir.join("nvram.bin");
        let state_path = state.to_str().unwrap();
        // pid 2147483646 does not exist; ours does; other names and shapes are not touched.
        let dead = dir.join(".nvram.bin.tmp-2147483646-3");
        let alive = dir.join(format!(".nvram.bin.tmp-{}-0", std::process::id()));
        let unrelated = dir.join(".other.bin.tmp-2147483646-3");
        let malformed = dir.join(".nvram.bin.tmp-x-3");
        for path in [&dead, &alive, &unrelated, &malformed, &state] {
            fs::write(path, b"x").unwrap();
        }
        assert_eq!(remove_stale_temporaries(state_path), 1);
        assert!(!dead.exists());
        for path in [&alive, &unrelated, &malformed, &state] {
            assert!(path.exists(), "{path:?}");
        }
        // The replacement leaves no temporary file and uses the shared name pattern.
        replace_private_file(state_path, b"new").unwrap();
        assert_eq!(fs::read(&state).unwrap(), b"new");
        let temporaries = fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".nvram.bin.tmp-")
            })
            .count();
        assert_eq!(
            temporaries, 2,
            "the live process's file and the malformed name stay, the replacement leaves none"
        );
        fs::remove_dir_all(&dir).unwrap();
    }
}
