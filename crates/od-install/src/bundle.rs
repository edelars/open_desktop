//! Where the files of a machine bundle `<Name>.odvm/` are. Only the paths this
//! crate's duties touch; the rest of the bundle belongs to the VM host.
//!
//! ```text
//! disks/system.raw      the target (created by the VM host)
//! install/media.raw     the converted ISO with the answer file
//! install/payload.raw   the payload disk with the nonce
//! install/state.json    the installation state (state.rs)
//! firmware/nvram.bin    UEFI variables
//! tpm/state.bin         TPM state
//! logs/                the runner's own names: com1.txt, phase.jsonl, stop.json,
//!                       runner-report.json, framebuffer.bin
//! ```
//! `install/` exists only while an installation is running and is removed
//! after it succeeded.

use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BundleLayout {
    root: PathBuf,
}

impl BundleLayout {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn system_disk(&self) -> PathBuf {
        self.root.join("disks/system.raw")
    }

    pub fn install_dir(&self) -> PathBuf {
        self.root.join("install")
    }

    pub fn install_media(&self) -> PathBuf {
        self.root.join("install/media.raw")
    }

    pub fn install_payload(&self) -> PathBuf {
        self.root.join("install/payload.raw")
    }

    pub fn install_state(&self) -> PathBuf {
        self.root.join("install/state.json")
    }

    pub fn nvram(&self) -> PathBuf {
        self.root.join("firmware/nvram.bin")
    }

    pub fn tpm_state(&self) -> PathBuf {
        self.root.join("tpm/state.bin")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.root.join("logs")
    }

    /// The guest's serial output (`--com1-out`).
    pub fn com1_log(&self) -> PathBuf {
        self.root.join("logs/com1.txt")
    }

    /// The runner's phase journal (`--phase-log`).
    pub fn phase_log(&self) -> PathBuf {
        self.root.join("logs/phase.jsonl")
    }

    /// The runner's stop snapshot (`--stop-snapshot`).
    pub fn stop_snapshot(&self) -> PathBuf {
        self.root.join("logs/stop.json")
    }

    /// Where the caller keeps the runner's report (its standard output).
    pub fn runner_report(&self) -> PathBuf {
        self.root.join("logs/runner-report.json")
    }

    /// The last frame (`--framebuffer-out`).
    pub fn framebuffer(&self) -> PathBuf {
        self.root.join("logs/framebuffer.bin")
    }
}
