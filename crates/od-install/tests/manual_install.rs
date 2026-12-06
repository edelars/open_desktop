//! The manual installation's answer file, launch plan and limits.

mod common;

use common::TempDir;
use od_install::limits::{
    DiskRole, GIB, LimitError, ManualInstallFiles, TargetCondition, check_manual_install_files,
    check_target_pristine,
};
use od_install::plan::{
    LaunchOptions, MANUAL_INSTALL_DISK_ORDER, ManualInstallPaths, PlanError, RunFiles, Tools,
    Topology, TopologyStatus, plan_install, plan_installed, plan_manual_install,
};
use od_install::unattend::{
    AnswerFileParams, Autologon, BootTask, ManualAnswerOptions, OobeVariant, UnattendError,
    build_answer_file, build_manual_answer_file,
};
use od_install::{BundleLayout, Password};
use std::path::{Path, PathBuf};

const PREAMBLE: &str = concat!(
    "<?xml version='1.0' encoding='utf-8'?>\n",
    "<unattend xmlns=\"urn:schemas-microsoft-com:unattend\" ",
    "xmlns:wcm=\"http://schemas.microsoft.com/WMIConfig/2002/State\">\n"
);

const COMPONENT: &str = "name=\"{}\" processorArchitecture=\"amd64\" \
publicKeyToken=\"31bf3856ad364e35\" language=\"neutral\" versionScope=\"nonSxS\"";

fn component(name: &str) -> String {
    COMPONENT.replace("{}", name)
}

fn specialize() -> String {
    format!(
        "  <settings pass=\"specialize\">\n    <component {}>\n      \
<PreventDeviceEncryption>true</PreventDeviceEncryption>\n    </component>\n  </settings>\n",
        component("Microsoft-Windows-SecureStartup-FilterDriver")
    )
}

const NO_ANCHOR: ManualAnswerOptions = ManualAnswerOptions {
    windows_pe_anchor: false,
};

/// The file without the `windowsPE` anchor (the rest of the file is the subject
/// of most tests).
fn text(variant: &OobeVariant) -> String {
    text_with(variant, &NO_ANCHOR)
}

fn text_with(variant: &OobeVariant, options: &ManualAnswerOptions) -> String {
    String::from_utf8(
        build_manual_answer_file(variant, options)
            .unwrap()
            .as_bytes()
            .to_vec(),
    )
    .unwrap()
}

fn anchor() -> String {
    format!(
        "  <settings pass=\"windowsPE\">\n    <component {}>\n      <Diagnostics>\n        \
<OptIn>false</OptIn>\n      </Diagnostics>\n    </component>\n  </settings>\n",
        component("Microsoft-Windows-Setup")
    )
}

fn account(user: &str, password: &str) -> OobeVariant {
    OobeVariant::V2 {
        user: user.to_owned(),
        password: Password::new(password.to_owned()).unwrap(),
    }
}

#[test]
fn v0_is_only_the_specialize_pass() {
    assert_eq!(
        text(&OobeVariant::V0),
        format!("{PREAMBLE}{}</unattend>\n", specialize())
    );
}

#[test]
fn v1_hides_the_online_account_and_wireless_pages_and_has_no_account() {
    let xml = text(&OobeVariant::V1);
    let expected = format!(
        "{PREAMBLE}{}  <settings pass=\"oobeSystem\">\n    <component {}>\n      <OOBE>\n        \
<HideOnlineAccountScreens>true</HideOnlineAccountScreens>\n        \
<HideWirelessSetupInOOBE>true</HideWirelessSetupInOOBE>\n      </OOBE>\n    </component>\n  \
</settings>\n</unattend>\n",
        specialize(),
        component("Microsoft-Windows-Shell-Setup")
    );
    assert_eq!(xml, expected);
    // The constant the crate uses without an account.
    assert_eq!(text(&OobeVariant::NO_ACCOUNT), xml);
}

#[test]
fn v2_has_the_account_of_the_unattended_file_and_nothing_automatic() {
    let xml = text(&account("alice", "p<a>&ss"));
    for wanted in [
        "<Name>alice</Name>",
        "<Group>Administrators</Group>",
        "<DisplayName>alice</DisplayName>",
        "<Value>p&lt;a&gt;&amp;ss</Value>",
        "<HideEULAPage>true</HideEULAPage>",
        "<HideOnlineAccountScreens>true</HideOnlineAccountScreens>",
        "<HideWirelessSetupInOOBE>true</HideWirelessSetupInOOBE>",
        "<PreventDeviceEncryption>true</PreventDeviceEncryption>",
    ] {
        assert!(xml.contains(wanted), "{wanted}");
    }
    // Only the account step is skipped: no logon, no commands, no partitioning,
    // no language, no privacy answers.
    for forbidden in [
        "windowsPE",
        "ImageInstall",
        "DiskConfiguration",
        "AutoLogon",
        "LogonCount",
        "FirstLogonCommands",
        "ProtectYourPC",
        "RunSynchronous",
        "UILanguage",
        "InputLocale",
        "od8prep",
        "firstlogon",
    ] {
        assert!(!xml.contains(forbidden), "{forbidden}");
    }
    // The account block is the very text the unattended file has.
    let block = |xml: &str| {
        let start = xml.find("      <UserAccounts>").unwrap();
        let end = xml.find("</UserAccounts>\n").unwrap() + "</UserAccounts>\n".len();
        xml[start..end].to_owned()
    };
    let mut params = AnswerFileParams::new(Password::new("p<a>&ss".to_owned()).unwrap());
    params.user = "alice".to_owned();
    params.autologon = Autologon::Once;
    params.boot_task = BootTask::None;
    let unattended =
        String::from_utf8(build_answer_file(&params).unwrap().as_bytes().to_vec()).unwrap();
    assert_eq!(block(&xml), block(&unattended));
}

#[test]
fn the_user_follows_the_rules_of_the_unattended_file_and_the_password_stays_out_of_v0_v1() {
    for bad in ["", "a b", "Administrator", "guest", &"x".repeat(21)] {
        assert!(
            build_manual_answer_file(&account(bad, "pw"), &Default::default()).is_err(),
            "{bad:?}"
        );
    }
    assert_eq!(
        build_manual_answer_file(&account("Guest", "pw"), &Default::default()).err(),
        Some(UnattendError::UserReserved)
    );
    assert_eq!(
        build_manual_answer_file(&account("a b", "pw"), &Default::default()).err(),
        Some(UnattendError::User)
    );
    for variant in [OobeVariant::V0, OobeVariant::V1] {
        let xml = text(&variant);
        assert!(!xml.contains("Password") && !xml.contains("UserAccounts"));
    }
}

#[test]
fn the_buffer_never_moves_for_the_longest_escaped_password() {
    // `build_manual_answer_file` asserts it; this is the worst case.
    let longest = Password::new("&".repeat(127)).unwrap();
    let variant = OobeVariant::V2 {
        user: "a".repeat(20),
        password: longest,
    };
    let xml = text(&variant);
    assert_eq!(xml.matches(&"&amp;".repeat(127)).count(), 1);
    // It is deterministic.
    assert_eq!(xml, text(&variant));
}

fn tools() -> Tools<'static> {
    Tools {
        runner: Path::new("/R/runner"),
        firmware: Path::new("/R/firmware"),
    }
}

fn manual_paths(tpm: bool) -> ManualInstallPaths {
    BundleLayout::new("/V/Win.odvm").manual_install_paths(tpm)
}

fn pairs(argv: &[String], flag: &str) -> Vec<String> {
    argv.windows(2)
        .filter(|pair| pair[0] == flag)
        .map(|pair| pair[1].clone())
        .collect()
}

#[test]
fn the_manual_plan_has_the_medium_and_the_target_and_always_xhci() {
    let layout = BundleLayout::new("/V/Win.odvm");
    let files = RunFiles::in_bundle(&layout);
    let plan = plan_manual_install(
        tools(),
        &manual_paths(false),
        &files,
        &LaunchOptions::new(7),
    )
    .unwrap();
    assert_eq!(plan.topology, Topology::ManualInstall);
    assert_eq!(
        plan.topology.status(),
        TopologyStatus::Unverified("ISSUE-808")
    );
    let roles: Vec<_> = plan.disks.iter().map(|d| (d.role, d.read_only)).collect();
    assert_eq!(
        roles,
        [(DiskRole::InstallMedia, true), (DiskRole::Target, false)]
    );
    assert_eq!(
        MANUAL_INSTALL_DISK_ORDER,
        [DiskRole::InstallMedia, DiskRole::Target]
    );
    let argv = &plan.argv;
    assert_eq!(
        pairs(argv, "--disk"),
        [
            "/V/Win.odvm/install/media.raw,ro",
            "/V/Win.odvm/disks/system.raw"
        ]
    );
    // Without options.xhci the plan still has it; no payload, no channels the
    // caller did not give; the TPM state is kept (the installed system needs it).
    assert_eq!(argv.iter().filter(|a| *a == "--xhci").count(), 1);
    assert!(!argv.iter().any(|a| a.contains("payload")));
    assert!(
        !argv
            .iter()
            .any(|a| a == "--input-fd" || a == "--frame-shm-fd")
    );
    assert_eq!(
        pairs(argv, "--tpm-state-out"),
        ["/V/Win.odvm/tpm/state.bin"]
    );
    assert!(pairs(argv, "--tpm-state-in").is_empty());
    assert_eq!(
        pairs(argv, "--nvram-in"),
        ["/V/Win.odvm/firmware/nvram.bin"]
    );
    assert_eq!(pairs(argv, "--guest"), ["windows"]);
    assert_eq!(pairs(argv, "--vcpus"), ["2"]);
}

#[test]
fn fast_manual_install_writes_the_medium_and_caches_only_the_target() {
    let layout = BundleLayout::new("/V/Win.odvm");
    let files = RunFiles::in_bundle(&layout);
    let mut options = LaunchOptions::new(7);
    options.install_media_write = true;
    options.target_write_cache = true;
    let plan = plan_manual_install(tools(), &manual_paths(false), &files, &options).unwrap();

    assert_eq!(
        plan.disks.iter().map(|disk| disk.role).collect::<Vec<_>>(),
        MANUAL_INSTALL_DISK_ORDER
    );
    assert_eq!(
        plan.disks
            .iter()
            .map(|disk| disk.read_only)
            .collect::<Vec<_>>(),
        [false, false]
    );
    assert_eq!(
        pairs(&plan.argv, "--disk"),
        [
            "/V/Win.odvm/install/media.raw",
            "/V/Win.odvm/disks/system.raw"
        ]
    );
    assert_eq!(
        pairs(&plan.argv, "--disk-write-cache"),
        ["/V/Win.odvm/disks/system.raw"]
    );
}

#[test]
fn a_resumed_manual_run_reads_the_saved_tpm_state_back() {
    let layout = BundleLayout::new("/V/Win.odvm");
    let files = RunFiles::in_bundle(&layout);
    let plan =
        plan_manual_install(tools(), &manual_paths(true), &files, &LaunchOptions::new(7)).unwrap();
    assert_eq!(
        pairs(&plan.argv, "--tpm-state-in"),
        ["/V/Win.odvm/tpm/state.bin"]
    );
    assert_eq!(
        pairs(&plan.argv, "--tpm-state-out"),
        ["/V/Win.odvm/tpm/state.bin"]
    );
}

#[test]
fn channel_flags_are_passed_through_only_when_given_and_checked() {
    let layout = BundleLayout::new("/V/Win.odvm");
    let files = RunFiles::in_bundle(&layout);
    let mut options = LaunchOptions::new(7);
    options.input_fd = Some(5);
    options.frame_shm_fd = Some(6);
    let plan = plan_manual_install(tools(), &manual_paths(false), &files, &options).unwrap();
    assert_eq!(pairs(&plan.argv, "--input-fd"), ["5"]);
    assert_eq!(pairs(&plan.argv, "--frame-shm-fd"), ["6"]);
    // The flags follow `--xhci`.
    let at = |flag: &str| plan.argv.iter().position(|a| a == flag).unwrap();
    assert!(at("--xhci") < at("--input-fd") && at("--input-fd") < at("--frame-shm-fd"));

    for (input, frame) in [(Some(2), None), (Some(5), Some(5)), (None, Some(0))] {
        let mut options = LaunchOptions::new(7);
        options.input_fd = input;
        options.frame_shm_fd = frame;
        assert!(matches!(
            plan_manual_install(tools(), &manual_paths(false), &files, &options),
            Err(PlanError::BadChannelFd(_))
        ));
    }
    // The manual installation runs in the parallel loop together with the xHCI
    // and both channels (the plan decides it, nothing else).
    let mut channels = LaunchOptions::new(7);
    channels.input_fd = Some(4);
    channels.frame_shm_fd = Some(5);
    let plan = plan_manual_install(tools(), &manual_paths(false), &files, &channels).unwrap();
    assert_eq!(plan.argv.iter().filter(|a| *a == "--parallel").count(), 1);
    assert_eq!(plan.argv.iter().filter(|a| *a == "--xhci").count(), 1);
    assert_eq!(pairs(&plan.argv, "--input-fd"), ["4"]);
    assert_eq!(pairs(&plan.argv, "--frame-shm-fd"), ["5"]);
    // No limit on the instructions is `--budget unlimited`; zero is refused.
    let unlimited = plan_manual_install(
        tools(),
        &manual_paths(false),
        &files,
        &LaunchOptions::unlimited(),
    )
    .unwrap();
    assert_eq!(pairs(&unlimited.argv, "--budget"), ["unlimited"]);
    let mut zero = LaunchOptions::new(7);
    zero.budget = Some(0);
    assert_eq!(
        plan_manual_install(tools(), &manual_paths(false), &files, &zero).err(),
        Some(PlanError::ZeroBudget)
    );
}

#[test]
fn an_installed_system_always_has_xhci_with_or_without_the_channels() {
    let layout = BundleLayout::new("/V/Win.odvm");
    let files = RunFiles::in_bundle(&layout);
    let plain = plan_installed(
        tools(),
        &layout.product_boot_paths(),
        &files,
        &LaunchOptions::new(7),
    )
    .unwrap();
    // The plan, not the caller, decides: the USB controller is there, no channel descriptor is invented.
    assert_eq!(plain.argv.iter().filter(|a| *a == "--xhci").count(), 1);
    assert!(pairs(&plain.argv, "--input-fd").is_empty());
    let mut options = LaunchOptions::new(7);
    options.xhci = true;
    options.input_fd = Some(4);
    let plan = plan_installed(tools(), &layout.product_boot_paths(), &files, &options).unwrap();
    assert_eq!(plan.topology, Topology::InstalledTargetOnly);
    assert_eq!(plan.argv.iter().filter(|a| *a == "--xhci").count(), 1);
    assert_eq!(pairs(&plan.argv, "--input-fd"), ["4"]);
    // The installed system runs in the parallel loop, with or without xHCI.
    for argv in [&plain.argv, &plan.argv] {
        assert_eq!(argv.iter().filter(|a| *a == "--parallel").count(), 1);
    }
    // The controller is the plan's: a channel alone is enough, and a bad descriptor is refused.
    let mut orphan = LaunchOptions::new(7);
    orphan.input_fd = Some(4);
    let alone = plan_installed(tools(), &layout.product_boot_paths(), &files, &orphan).unwrap();
    assert_eq!(alone.argv.iter().filter(|a| *a == "--xhci").count(), 1);
    orphan.input_fd = Some(1);
    assert_eq!(
        plan_installed(tools(), &layout.product_boot_paths(), &files, &orphan).err(),
        Some(PlanError::BadChannelFd(1))
    );
}

fn sparse(dir: &TempDir, name: &str, bytes: u64) -> PathBuf {
    let path = dir.join(name);
    let file = std::fs::File::create(&path).unwrap();
    file.set_len(bytes).unwrap();
    path
}

#[test]
fn manual_limits_do_not_apply_the_three_disk_rules() {
    let dir = TempDir::new("manual-limits");
    let media = sparse(&dir, "media.raw", 40 * GIB); // above 32 GiB: fine here
    let target = sparse(&dir, "target.raw", 64 * GIB);
    let nvram = dir.join("nvram.bin");
    std::fs::write(&nvram, b"x").unwrap();
    let files = ManualInstallFiles {
        media: &media,
        target: &target,
        nvram: &nvram,
    };
    check_manual_install_files(&files, TargetCondition::Pristine).unwrap();
    check_manual_install_files(&files, TargetCondition::Existing).unwrap();

    // A target that is not a whole number of GiB, or outside the range.
    let odd = sparse(&dir, "odd.raw", 64 * GIB + 512);
    let bad = ManualInstallFiles {
        target: &odd,
        ..ManualInstallFiles {
            media: &media,
            target: &odd,
            nvram: &nvram,
        }
    };
    assert!(matches!(
        check_manual_install_files(&bad, TargetCondition::Existing),
        Err(LimitError::TargetSizeMismatch { .. })
    ));
    let small = sparse(&dir, "small.raw", 32 * GIB);
    let bad = ManualInstallFiles {
        media: &media,
        target: &small,
        nvram: &nvram,
    };
    assert!(matches!(
        check_manual_install_files(&bad, TargetCondition::Existing),
        Err(LimitError::TargetSizeRequest { gib: 32 })
    ));
    // The same file twice, a relative path, a comma.
    let bad = ManualInstallFiles {
        media: &target,
        target: &target,
        nvram: &nvram,
    };
    assert!(matches!(
        check_manual_install_files(&bad, TargetCondition::Existing),
        Err(LimitError::SharedFile { .. })
    ));
    let relative = ManualInstallFiles {
        media: Path::new("media.raw"),
        target: &target,
        nvram: &nvram,
    };
    assert!(matches!(
        check_manual_install_files(&relative, TargetCondition::Existing),
        Err(LimitError::RelativePath(DiskRole::InstallMedia))
    ));
    let comma = dir.join("a,b.raw");
    std::fs::write(&comma, b"x").unwrap();
    let bad = ManualInstallFiles {
        media: &comma,
        target: &target,
        nvram: &nvram,
    };
    assert!(matches!(
        check_manual_install_files(&bad, TargetCondition::Existing),
        Err(LimitError::PathHasComma(DiskRole::InstallMedia))
    ));
}

#[test]
fn a_target_with_data_is_not_pristine_and_the_check_stands_alone() {
    let dir = TempDir::new("pristine");
    let target = sparse(&dir, "target.raw", 64 * GIB);
    // Only the target is looked at: no medium, no payload, no NVRAM needed.
    check_target_pristine(&target).unwrap();
    {
        use std::os::unix::fs::FileExt;
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(&target)
            .unwrap();
        file.write_all_at(&vec![1u8; 1 << 20], 0).unwrap();
    }
    assert!(matches!(
        check_target_pristine(&target),
        Err(LimitError::TargetNotPristine)
    ));
    // What counts is the content of the table areas (first 34 and last 33 sectors), not
    // the allocation: a file that a file system without sparse files holds in
    // full blocks is still blank when it is zero there.
    let dense = dir.join("dense.raw");
    std::fs::write(&dense, vec![0u8; 1 << 20]).unwrap();
    check_target_pristine(&dense).unwrap();
    {
        use std::os::unix::fs::FileExt;
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(&dense)
            .unwrap();
        // The last byte of the 34th sector is inside the area, the first of the
        // 35th is not.
        file.write_all_at(&[1], 34 * 512).unwrap();
        check_target_pristine(&dense).unwrap();
        // The backup GPT: the first byte of the last 33 sectors is inside, the byte
        // before it is not.
        let backup = (1 << 20) - 33 * 512;
        file.write_all_at(&[1], backup - 1).unwrap();
        check_target_pristine(&dense).unwrap();
        file.write_all_at(&[1], backup).unwrap();
        assert!(matches!(
            check_target_pristine(&dense),
            Err(LimitError::TargetNotPristine)
        ));
        file.write_all_at(&[0], backup).unwrap();
        check_target_pristine(&dense).unwrap();
        file.write_all_at(&[1], 34 * 512 - 1).unwrap();
    }
    assert!(matches!(
        check_target_pristine(&dense),
        Err(LimitError::TargetNotPristine)
    ));
    assert!(matches!(
        check_target_pristine(&dir.join("missing.raw")),
        Err(LimitError::Io {
            role: DiskRole::Target,
            ..
        })
    ));
    assert!(matches!(
        check_target_pristine(Path::new("t.raw")),
        Err(LimitError::RelativePath(DiskRole::Target))
    ));
    assert!(matches!(
        check_target_pristine(dir.path()),
        Err(LimitError::NotRegularFile(DiskRole::Target))
    ));
    let linked = dir.join("linked.raw");
    std::fs::hard_link(&target, &linked).unwrap();
    assert!(matches!(
        check_target_pristine(&target),
        Err(LimitError::MultipleLinks(DiskRole::Target))
    ));
}

#[test]
fn the_automatic_install_takes_no_input_and_both_installs_need_a_restart_limit() {
    let layout = BundleLayout::new("/V/Win.odvm");
    let files = RunFiles::in_bundle(&layout);
    let install =
        |options: &LaunchOptions| plan_install(tools(), &layout.install_paths(), &files, options);
    // The automatic mode runs in the parallel loop: nothing of xHCI or channels.
    let plan = install(&LaunchOptions::new(7)).unwrap();
    assert!(plan.argv.iter().any(|a| a == "--parallel"));
    assert!(!plan.argv.iter().any(|a| a == "--xhci"));
    for mutate in [
        |o: &mut LaunchOptions| o.xhci = true,
        |o: &mut LaunchOptions| o.input_fd = Some(4),
        |o: &mut LaunchOptions| o.frame_shm_fd = Some(5),
    ] {
        let mut options = LaunchOptions::new(7);
        mutate(&mut options);
        assert_eq!(
            install(&options).err(),
            Some(PlanError::UnattendedHasNoInput)
        );
    }
    // An installation always has a restart limit; the installed system has none.
    let mut options = LaunchOptions::new(7);
    options.reset_restarts = None;
    assert_eq!(
        install(&options).err(),
        Some(PlanError::RestartLimitRequired)
    );
    let manual = layout.manual_install_paths(false);
    assert_eq!(
        plan_manual_install(tools(), &manual, &files, &options).err(),
        Some(PlanError::RestartLimitRequired)
    );
    let installed =
        plan_installed(tools(), &layout.product_boot_paths(), &files, &options).unwrap();
    assert!(!installed.argv.iter().any(|a| a == "--reset-restarts"));
    // With a limit it is passed, as before.
    let with_limit = plan_installed(
        tools(),
        &layout.product_boot_paths(),
        &files,
        &LaunchOptions::new(7),
    )
    .unwrap();
    assert_eq!(pairs(&with_limit.argv, "--reset-restarts"), ["32"]);
}

#[test]
fn the_windows_pe_anchor_is_on_by_default_and_is_one_neutral_setting() {
    assert!(ManualAnswerOptions::default().windows_pe_anchor);
    for variant in [OobeVariant::V0, OobeVariant::V1, account("alice", "pw")] {
        let plain = text(&variant);
        let anchored = text_with(&variant, &ManualAnswerOptions::default());
        // The anchor is the first pass, and without it the file is the old one.
        assert_eq!(
            anchored,
            plain.replacen(&specialize(), &format!("{}{}", anchor(), specialize()), 1)
        );
        assert!(
            anchored.find("pass=\"windowsPE\"").unwrap()
                < anchored.find("pass=\"specialize\"").unwrap()
        );
        // One setting only, the documented default: nothing asked, nothing set
        // that Setup's pages would have shown.
        assert_eq!(anchored.matches("pass=\"windowsPE\"").count(), 1);
        for forbidden in [
            "UserData",
            "ImageInstall",
            "DiskConfiguration",
            "SetupUILanguage",
            "ProductKey",
            "AcceptEula",
        ] {
            assert!(!anchored.contains(forbidden), "{forbidden}");
        }
    }
    // The anchor holds nothing secret and does not change the buffer rules.
    assert!(
        !text_with(&account("alice", "SeCrEt"), &ManualAnswerOptions::default())
            .replace("<Value>SeCrEt</Value>", "")
            .contains("SeCrEt")
    );
}

#[test]
fn a_target_shorter_than_both_table_areas_is_not_pristine() {
    let dir = TempDir::new("short-target");
    for length in [0usize, 512, 34 * 512, 67 * 512 - 1] {
        let path = dir.join(&format!("short{length}.raw"));
        std::fs::write(&path, vec![0u8; length]).unwrap();
        assert!(
            matches!(
                check_target_pristine(&path),
                Err(LimitError::TargetNotPristine)
            ),
            "{length}"
        );
    }
    let exact = dir.join("exact.raw");
    std::fs::write(&exact, vec![0u8; 67 * 512]).unwrap();
    check_target_pristine(&exact).unwrap();
}

#[test]
fn the_idle_pacing_is_realtime_for_a_machine_a_person_uses() {
    use od_install::plan::{IdlePacing, idle_pacing};
    let layout = BundleLayout::new("/V/Win.odvm");
    let files = RunFiles::in_bundle(&layout);
    let pacing = |argv: &[String]| pairs(argv, "--idle-pacing");
    let install = plan_install(
        tools(),
        &layout.install_paths(),
        &files,
        &LaunchOptions::new(7),
    )
    .unwrap();
    assert!(pacing(&install.argv).is_empty());
    assert_eq!(idle_pacing(install.topology), IdlePacing::Instant);
    let manual = plan_manual_install(
        tools(),
        &manual_paths(false),
        &files,
        &LaunchOptions::new(7),
    )
    .unwrap();
    assert_eq!(pacing(&manual.argv), ["realtime"]);
    let installed = plan_installed(
        tools(),
        &layout.product_boot_paths(),
        &files,
        &LaunchOptions::new(7),
    )
    .unwrap();
    assert_eq!(pacing(&installed.argv), ["realtime"]);
    for topology in [
        Topology::ManualInstall,
        Topology::Installed,
        Topology::InstalledTargetOnly,
    ] {
        assert_eq!(idle_pacing(topology), IdlePacing::Realtime);
    }
}
