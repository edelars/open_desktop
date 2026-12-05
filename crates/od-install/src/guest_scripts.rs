//! The two scripts that run inside the guest during installation, embedded
//! from the files that the verification pipeline uses today. Their move to
//! `guest/windows/setup/` is planned; only the two paths below change then.

/// Where the answer file goes on the installation medium (Setup looks in
/// `sources` for the windowsPE pass; the pipeline also puts it in the root),
/// in the `/`-separated form of `od_storage::install_media::AddedFile`.
pub const ANSWER_FILE_MEDIA_PATHS: [&str; 2] = ["sources/Autounattend.xml", "Autounattend.xml"];

/// Where [`OD8PREP_CMD`] goes on the installation medium; the answer file's
/// `RunSynchronous` command looks for exactly this path.
pub const OD8PREP_MEDIA_PATH: &str = "sources/od8prep.cmd";

/// `sources\od8prep.cmd` of the installation medium: checks the disk layout in
/// WinPE and partitions the target (GPT: EFI 260 MB, MSR 16 MB, Windows).
pub const OD8PREP_CMD: &[u8] = include_bytes!("../../../tools/build/od8prep.cmd");

/// `OD8\firstlogon.ps1` of the payload disk: reads the nonce, registers the
/// `OD8Boot` task (unless it is started with `-NoBootTask`, which the product's
/// answer file does), appends the `firstlogon` and `shutdown` markers and
/// powers off. This is still the verification pipeline's script
/// (`guest/windows/tests/`); the product's `Installed` topologies must not
/// carry the task (ADR-0034, ISSUE-807).
pub const FIRSTLOGON_PS1: &[u8] = include_bytes!("../../../guest/windows/tests/firstlogon.ps1");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_carry_the_contract_the_answer_file_relies_on() {
        let prep = std::str::from_utf8(OD8PREP_CMD).expect("ASCII");
        assert!(prep.contains("wpeutil shutdown"));
        assert!(prep.contains("if not \"!disks!\"==\"3\" goto fail"));
        let logon = std::str::from_utf8(FIRSTLOGON_PS1).expect("ASCII");
        assert!(logon.contains(&format!(
            "$PayloadLabel = '{}'",
            crate::unattend::PAYLOAD_LABEL
        )));
        assert!(logon.contains(&format!("$PayloadDir = '{}'", crate::unattend::PAYLOAD_DIR)));
        assert!(logon.contains(&format!(
            "$ScriptName = '{}'",
            crate::unattend::FIRSTLOGON_SCRIPT
        )));
        // The switch the answer file's `BootTask::None` passes, and the only
        // place the task is registered at first logon.
        assert!(logon.contains("[switch]$NoBootTask"));
        assert!(logon.contains("if (-not $NoBootTask) { Register-BootTask }"));
        // The definition and that one call.
        assert_eq!(logon.matches("Register-BootTask").count(), 2);
    }
}
