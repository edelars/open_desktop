//! The cold-start NVRAM of a new machine: the UEFI variable store with the
//! Secure Boot keys in "defaults" mode.
//!
//! Building that store is the job of the machine model (`od_machine::NvramDevice`)
//! together with a platform key certificate; today both live in the runner
//! (`tools/runner/src/firmware_boot.rs`: `prepare_nvram`,
//! `generate_platform_certificate`, which calls the external `openssl`). This
//! crate must not depend on the machine crate, so it defines only the boundary:
//! whoever links the machine model implements [`SecureBootNvramSource`], and
//! [`secure_boot_defaults_nvram`] writes what it returns as a new file.

use crate::files::write_new_file;
use sha2::{Digest, Sha256};
use std::fmt;
use std::io;
use std::path::Path;

/// Produces a cold-start NVRAM snapshot with Secure Boot keys in defaults mode.
pub trait SecureBootNvramSource {
    /// The complete snapshot, exactly what the runner expects for `--nvram-in`.
    /// The error text must not contain secrets.
    fn secure_boot_defaults(&self) -> Result<Vec<u8>, String>;
}

/// A closure is a source too, so a caller need not name a type.
impl<F: Fn() -> Result<Vec<u8>, String>> SecureBootNvramSource for F {
    fn secure_boot_defaults(&self) -> Result<Vec<u8>, String> {
        self()
    }
}

#[derive(Debug)]
pub enum NvramError {
    /// The source could not build the snapshot.
    Source(String),
    /// The source returned nothing.
    Empty,
    Io(io::Error),
}

impl fmt::Display for NvramError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Source(reason) => write!(f, "NVRAM source failed: {reason}"),
            Self::Empty => f.write_str("NVRAM source returned an empty snapshot"),
            Self::Io(error) => write!(f, "NVRAM file I/O: {error}"),
        }
    }
}

impl std::error::Error for NvramError {}

/// The new NVRAM file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NvramFile {
    pub size_bytes: u64,
    pub sha256: String,
}

/// Writes the snapshot to `out` (which must not exist), whole or not at all.
pub fn secure_boot_defaults_nvram(
    source: &dyn SecureBootNvramSource,
    out: &Path,
) -> Result<NvramFile, NvramError> {
    let snapshot = source.secure_boot_defaults().map_err(NvramError::Source)?;
    if snapshot.is_empty() {
        return Err(NvramError::Empty);
    }
    write_new_file(out, &snapshot).map_err(NvramError::Io)?;
    Ok(NvramFile {
        size_bytes: snapshot.len() as u64,
        sha256: crate::hex(Sha256::digest(&snapshot)),
    })
}
