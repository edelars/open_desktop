//! The launch plans must give the argv of `launch_install` and `launch_boot` of
//! `tests/compat/windows_install.py`: `tests/data/launch_argv_reference.json` was
//! captured from those functions (see `windows_install_reference_gen.py`; the
//! runner is not started). `/R` stands for the temporary directory there.

use od_install::BundleLayout;
use od_install::limits::DiskRole;
use od_install::plan::{
    BootPaths, DEFAULT_RESET_RESTARTS, INSTALL_DISK_ORDER, INSTALL_TARGET_DISK_ID, InstallPaths,
    LaunchOptions, MAX_RESET_RESTARTS, ManualInstallPaths, PlanError, RunFiles, Tools, Topology,
    TopologyStatus, plan_install, plan_installed, plan_manual_install,
};
use serde_json::Value;
use std::path::{Path, PathBuf};

fn reference() -> Vec<Value> {
    let text = std::fs::read_to_string(format!(
        "{}/tests/data/launch_argv_reference.json",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    serde_json::from_str(&text).unwrap()
}

fn flag(case: &Value, name: &str) -> bool {
    case["options"][name].as_bool().unwrap_or(false)
}

fn options(case: &Value) -> LaunchOptions {
    let mut options = LaunchOptions::new(case["options"]["budget"].as_u64().unwrap());
    options.reset_restarts = Some(case["options"]["reset_restarts"].as_u64().unwrap() as u32);
    options.turbo_compat32 = flag(case, "turbo_compat32");
    options.target_write_cache = flag(case, "write_cache");
    // `launch_install` keeps 64 frames when it keeps the TPM state, else 16.
    if flag(case, "preserve_state") {
        options.framebuffer_max_files = 64;
    }
    options
}

fn argv(case: &Value) -> Vec<String> {
    case["argv"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap().to_owned())
        .collect()
}

/// The reference argv is the Python pipeline's, which runs interleaved unless
/// asked; the product plan always runs in the parallel loop (one flag, from
/// [`od_install::plan::execution_mode`]). The plan has exactly one
/// `--parallel` and the rest equals the reference without it. The plan also
/// decides the flags of a machine a person uses ([`od_install::plan::idle_pacing`]:
/// `--idle-pacing realtime`; the installed system always has `--xhci`): where
/// the reference lacks them they are not compared.
fn same_argv(plan: &[String], case: &Value, name: &str) {
    assert_eq!(
        plan.iter().filter(|a| *a == "--parallel").count(),
        1,
        "{name}"
    );
    let reference = argv(case);
    if reference.iter().any(|a| a == "--parallel") {
        // Where the reference has it, it stands in the same place. `--lock-memory` is a
        // product-only flag the reference cannot have: it is not compared.
        let plan: Vec<&String> = plan.iter().filter(|a| *a != "--lock-memory").collect();
        let reference: Vec<&String> = reference.iter().collect();
        assert_eq!(plan, reference, "{name}");
    } else {
        let mut stripped: Vec<String> = Vec::new();
        let mut iter = plan.iter().peekable();
        while let Some(argument) = iter.next() {
            let product_only = |flag: &str| {
                argument == flag && !reference.iter().any(|reference| reference == flag)
            };
            if argument == "--parallel" || product_only("--xhci") || product_only("--lock-memory") {
                continue;
            }
            if product_only("--idle-pacing") {
                iter.next();
                continue;
            }
            stripped.push(argument.clone());
        }
        assert_eq!(stripped, reference, "{name}");
    }
}

#[test]
fn install_argv_equals_the_python_argv() {
    let mut seen = 0;
    for case in reference().iter().filter(|c| c["kind"] == "install") {
        let name = case["name"].as_str().unwrap();
        let dir = Path::new("/R/run-1/install-launch");
        let mut files = RunFiles::in_dir(dir);
        if !flag(case, "preserve_state") {
            files.tpm_state_out = None;
        }
        let paths = InstallPaths {
            media: "/R/stage/install.raw".into(),
            target: "/R/run-1/target.raw".into(),
            payload: "/R/run-1/install-payload.raw".into(),
            nvram_in: "/R/run-1/nvram.bin".into(),
        };
        let tools = Tools {
            runner: Path::new("/R/runner"),
            firmware: Path::new("/R/firmware"),
        };
        let plan = plan_install(tools, &paths, &files, &options(case)).unwrap();
        same_argv(&plan.argv, case, name);
        assert_eq!(plan.topology, Topology::Install);
        assert_eq!(plan.topology.status(), TopologyStatus::Pipeline);
        let roles: Vec<(DiskRole, bool)> =
            plan.disks.iter().map(|d| (d.role, d.read_only)).collect();
        assert_eq!(
            roles,
            [
                (DiskRole::InstallMedia, true),
                (DiskRole::Target, false),
                (DiskRole::Payload, false)
            ]
        );
        seen += 1;
    }
    assert_eq!(seen, 6);
}

#[test]
fn installed_argv_equals_the_python_boot_argv() {
    let mut seen = 0;
    for case in reference().iter().filter(|c| c["kind"] == "boot") {
        let name = case["name"].as_str().unwrap();
        let files = RunFiles::in_dir(Path::new("/R/run-1/boot-launch"));
        let paths = BootPaths {
            payload: Some("/R/run-1/boot-payload.raw".into()),
            target: "/R/run-1/target.raw".into(),
            data_disks: Vec::new(),
            nvram_in: "/R/run-1/install-launch/nvram-final.bin".into(),
            tpm_state_in: "/R/run-1/install-launch/tpm-final.bin".into(),
        };
        let tools = Tools {
            runner: Path::new("/R/runner"),
            firmware: Path::new("/R/rom"),
        };
        let plan = plan_installed(tools, &paths, &files, &options(case)).unwrap();
        same_argv(&plan.argv, case, name);
        assert_eq!(plan.topology, Topology::Installed);
        let roles: Vec<DiskRole> = plan.disks.iter().map(|d| d.role).collect();
        assert_eq!(roles, [DiskRole::Payload, DiskRole::Target]);
        seen += 1;
    }
    assert_eq!(seen, 2);
}

#[test]
fn target_only_start_is_a_separate_unverified_state() {
    let layout = BundleLayout::new("/V/Win.odvm");
    let files = RunFiles::in_dir(Path::new("/V/Win.odvm/logs"));
    let tools = Tools {
        runner: Path::new("/bin/od-runner"),
        firmware: Path::new("/fw/rom"),
    };
    let with_payload = plan_installed(
        tools,
        &layout.boot_paths(Some(PathBuf::from("/V/payload.raw"))),
        &files,
        &LaunchOptions::new(10),
    )
    .unwrap();
    let alone = plan_installed(
        tools,
        &layout.boot_paths(None),
        &files,
        &LaunchOptions::new(10),
    )
    .unwrap();
    assert_eq!(with_payload.topology, Topology::Installed);
    assert_eq!(alone.topology, Topology::InstalledTargetOnly);
    assert_eq!(
        alone.topology.status(),
        TopologyStatus::Unverified("ISSUE-782")
    );
    assert_eq!(alone.disks.len(), 1);
    assert_eq!(alone.disks[0].path, layout.system_disk());
    // Product startup omits the payload and enables the target cache; the legacy fixture does neither.
    let mut expected = with_payload.argv.clone();
    let at = expected.iter().position(|a| a == "/V/payload.raw").unwrap();
    expected.drain(at - 1..=at);
    expected.extend([
        "--disk-write-cache".to_owned(),
        "/V/Win.odvm/disks/system.raw".to_owned(),
    ]);
    assert_eq!(alone.argv, expected);
    assert!(
        alone
            .argv
            .windows(2)
            .any(|w| w == ["--disk", "/V/Win.odvm/disks/system.raw"])
    );
    assert_eq!(alone.argv.iter().filter(|a| *a == "--disk").count(), 1);
}

#[test]
fn bundle_layout_gives_the_product_paths() {
    let layout = BundleLayout::new("/V/Win.odvm");
    let files = RunFiles::in_dir(Path::new("/V/Win.odvm/logs"));
    let tools = Tools {
        runner: Path::new("/bin/od-runner"),
        firmware: Path::new("/fw/rom"),
    };
    let plan = plan_install(
        tools,
        &layout.install_paths(),
        &files,
        &LaunchOptions::new(5),
    )
    .unwrap();
    let joined = plan.argv.join(" ");
    for expected in [
        "--disk /V/Win.odvm/install/media.raw,ro",
        "--disk /V/Win.odvm/disks/system.raw",
        "--disk /V/Win.odvm/install/payload.raw",
        "--nvram-in /V/Win.odvm/firmware/nvram.bin",
        "--tpm-state-out /V/Win.odvm/logs/tpm-final.bin",
    ] {
        assert!(joined.contains(expected), "{expected}");
    }
    // Media, target and payload keep this order (NVMe controller order).
    let at = |needle: &str| joined.find(needle).unwrap();
    assert!(at("media.raw") < at("system.raw") && at("system.raw") < at("payload.raw"));
}

#[test]
fn invalid_launches_are_refused() {
    let layout = BundleLayout::new("/V/Win.odvm");
    let files = RunFiles::in_dir(Path::new("/V/logs"));
    let tools = Tools {
        runner: Path::new("/bin/od-runner"),
        firmware: Path::new("/fw/rom"),
    };
    let install =
        |options: &LaunchOptions| plan_install(tools, &layout.install_paths(), &files, options);
    assert_eq!(
        install(&LaunchOptions::new(0)).err(),
        Some(PlanError::ZeroBudget)
    );
    let mut o = LaunchOptions::new(1);
    o.ram_mib = 0;
    assert_eq!(install(&o).err(), Some(PlanError::ZeroRam));
    for count in [1, 3, 5] {
        let mut options = LaunchOptions::new(1);
        options.vcpus = count;
        assert_eq!(
            install(&options).err(),
            Some(PlanError::InvalidVcpuCount(count))
        );
    }
    let mut o = LaunchOptions::new(1);
    o.reset_restarts = Some(33);
    assert_eq!(install(&o).err(), Some(PlanError::TooManyRestarts));
    let comma = BundleLayout::new("/V/a,b.odvm");
    assert!(matches!(
        plan_install(
            tools,
            &comma.install_paths(),
            &files,
            &LaunchOptions::new(1)
        ),
        Err(PlanError::PathHasComma(_))
    ));
    let mut o = LaunchOptions::new(1);
    o.target_write_cache = true;
    assert_eq!(
        plan_installed(tools, &layout.boot_paths(None), &files, &o).err(),
        Some(PlanError::OptionNotForInstalled("--disk-write-cache"))
    );
    let mut no_tpm = files.clone();
    no_tpm.tpm_state_out = None;
    assert_eq!(
        plan_installed(
            tools,
            &layout.boot_paths(None),
            &no_tpm,
            &LaunchOptions::new(1)
        )
        .err(),
        Some(PlanError::MissingTpmStateOut)
    );
}

#[test]
fn four_vcpus_are_passed_for_every_windows_launch_topology() {
    let files = RunFiles::in_dir(Path::new("/R/run"));
    let layout = BundleLayout::new("/R/Win.odvm");
    let tools = Tools {
        runner: Path::new("/bin/od-runner"),
        firmware: Path::new("/fw/rom"),
    };
    let mut options = LaunchOptions::new(100);
    options.vcpus = 4;
    let unattended = plan_install(tools, &layout.install_paths(), &files, &options).unwrap();
    assert!(
        unattended
            .argv
            .windows(2)
            .any(|pair| pair == ["--vcpus", "4"])
    );
    assert!(unattended.argv.iter().any(|arg| arg == "--parallel"));

    let mut interactive = options.clone();
    interactive.input_fd = Some(5);
    interactive.frame_shm_fd = Some(6);
    let manual = plan_manual_install(
        tools,
        &ManualInstallPaths {
            media: "/R/media.raw".into(),
            target: "/R/target.raw".into(),
            nvram_in: "/R/nvram.bin".into(),
            tpm_state_in: None,
        },
        &files,
        &interactive,
    )
    .unwrap();
    let installed = plan_installed(
        tools,
        &layout.boot_paths(Some("/R/payload.raw".into())),
        &files,
        &interactive,
    )
    .unwrap();
    for plan in [manual, installed] {
        assert!(plan.argv.windows(2).any(|pair| pair == ["--vcpus", "4"]));
        assert!(plan.argv.iter().any(|arg| arg == "--parallel"));
        assert!(plan.argv.iter().any(|arg| arg == "--xhci"));
        assert!(plan.argv.windows(2).any(|pair| pair == ["--input-fd", "5"]));
        assert!(
            plan.argv
                .windows(2)
                .any(|pair| pair == ["--frame-shm-fd", "6"])
        );
    }
}

#[test]
fn the_windows_machine_wires_its_memory_by_default() {
    let files = RunFiles::in_dir(Path::new("/R/run"));
    let layout = BundleLayout::new("/R/Win.odvm");
    let options = LaunchOptions::new(100);
    let interactive = LaunchOptions {
        input_fd: Some(5),
        frame_shm_fd: Some(6),
        ..options.clone()
    };
    let install = plan_install(tools(), &layout.install_paths(), &files, &options).unwrap();
    let manual = plan_manual_install(
        tools(),
        &ManualInstallPaths {
            media: "/R/media.raw".into(),
            target: "/R/target.raw".into(),
            nvram_in: "/R/nvram.bin".into(),
            tpm_state_in: None,
        },
        &files,
        &interactive,
    )
    .unwrap();
    let installed = plan_installed(
        tools(),
        &layout.boot_paths(Some("/R/payload.raw".into())),
        &files,
        &interactive,
    )
    .unwrap();
    for plan in [install, manual, installed] {
        assert_eq!(
            plan.argv
                .iter()
                .filter(|arg| *arg == "--lock-memory")
                .count(),
            1,
            "every Windows topology wires its memory once"
        );
    }

    let unwired = LaunchOptions {
        lock_memory: false,
        ..options
    };
    let install = plan_install(tools(), &layout.install_paths(), &files, &unwired).unwrap();
    assert!(!install.argv.iter().any(|arg| arg == "--lock-memory"));
}

fn tools() -> Tools<'static> {
    Tools {
        runner: Path::new("/bin/od-runner"),
        firmware: Path::new("/fw/rom"),
    }
}

fn value_of<'a>(argv: &'a [String], flag: &str) -> Option<&'a str> {
    let at = argv.iter().position(|arg| arg == flag)?;
    argv.get(at + 1).map(String::as_str)
}

#[test]
fn display_test_pci_is_a_target_only_interleaved_launch_for_two_or_four_vcpus() {
    let layout = BundleLayout::new("/V/Win.odvm");
    let files = RunFiles::in_bundle(&layout);
    let paths = layout.product_boot_paths();
    for vcpus in [2, 4] {
        let mut options = LaunchOptions::new(10);
        options.vcpus = vcpus;
        let sha256 = "aB".repeat(32);
        options.display_test_pci = Some((PathBuf::from("/V/verified/package.raw"), sha256.clone()));
        options.input_fd = Some(5);
        options.frame_shm_fd = Some(6);
        options.second_frame_shm_fd = Some(7);
        let plan = plan_installed(tools(), &paths, &files, &options).unwrap();
        assert_eq!(plan.topology, Topology::InstalledTargetOnly);
        assert_eq!(
            plan.disks
                .iter()
                .map(|disk| (disk.role, disk.path.as_path(), disk.read_only))
                .collect::<Vec<_>>(),
            [
                (
                    DiskRole::Target,
                    Path::new("/V/Win.odvm/disks/system.raw"),
                    false
                ),
                (
                    DiskRole::Payload,
                    Path::new("/V/verified/package.raw"),
                    true
                ),
            ]
        );
        assert_eq!(
            value_of(&plan.argv, "--vcpus"),
            Some(if vcpus == 2 { "2" } else { "4" })
        );
        assert_eq!(plan.argv.iter().filter(|arg| *arg == "--disk").count(), 1);
        assert_eq!(
            value_of(&plan.argv, "--display-test-disk"),
            Some("/V/verified/package.raw")
        );
        assert_eq!(
            value_of(&plan.argv, "--display-test-sha256"),
            Some(sha256.as_str())
        );
        assert!(plan.argv.iter().any(|arg| arg == "--display-test-pci"));
        assert!(plan.argv.iter().any(|arg| arg == "--no-turbo"));
        assert!(!plan.argv.iter().any(|arg| arg == "--parallel"));
        assert!(plan.argv.iter().any(|arg| arg == "--xhci"));
        assert_eq!(value_of(&plan.argv, "--input-fd"), Some("5"));
        assert_eq!(value_of(&plan.argv, "--frame-shm-fd"), Some("6"));
        assert_eq!(value_of(&plan.argv, "--second-frame-shm-fd"), Some("7"));
        assert_eq!(value_of(&plan.argv, "--idle-pacing"), Some("realtime"));
        assert_eq!(
            value_of(&plan.argv, "--nvram-in"),
            Some("/V/Win.odvm/firmware/nvram.bin")
        );
        assert_eq!(
            value_of(&plan.argv, "--nvram-out"),
            Some("/V/Win.odvm/firmware/nvram.bin")
        );
        assert_eq!(
            value_of(&plan.argv, "--tpm-state-in"),
            Some("/V/Win.odvm/tpm/state.bin")
        );
        assert_eq!(
            value_of(&plan.argv, "--tpm-state-out"),
            Some("/V/Win.odvm/tpm/state.bin")
        );
        assert!(plan.argv.iter().any(|arg| arg == "--stop-snapshot"));
        assert_eq!(
            plan.argv
                .windows(2)
                .filter(|pair| pair[0] == "--disk-write-cache")
                .map(|pair| pair[1].as_str())
                .collect::<Vec<_>>(),
            ["/V/Win.odvm/disks/system.raw"]
        );
    }
}

#[test]
fn second_frame_channel_requires_display_profile_and_distinct_open_style_fd_number() {
    let layout = BundleLayout::new("/V/Win.odvm");
    let files = RunFiles::in_bundle(&layout);
    let paths = layout.product_boot_paths();
    let mut options = LaunchOptions::new(10);
    options.display_test_pci = Some((PathBuf::from("/V/verified/package.raw"), "a".repeat(64)));
    options.input_fd = Some(5);
    options.frame_shm_fd = Some(6);
    options.second_frame_shm_fd = Some(7);
    assert!(plan_installed(tools(), &paths, &files, &options).is_ok());

    for fd in [0, 1, 2, 5, 6] {
        options.second_frame_shm_fd = Some(fd);
        assert_eq!(
            plan_installed(tools(), &paths, &files, &options).unwrap_err(),
            PlanError::BadChannelFd(fd)
        );
    }
    options.second_frame_shm_fd = Some(7);
    options.display_test_pci = None;
    assert_eq!(
        plan_installed(tools(), &paths, &files, &options).unwrap_err(),
        PlanError::SecondFrameRequiresDisplayChannels
    );
    options.display_test_pci = Some((PathBuf::from("/V/verified/package.raw"), "a".repeat(64)));
    options.frame_shm_fd = None;
    assert_eq!(
        plan_installed(tools(), &paths, &files, &options).unwrap_err(),
        PlanError::SecondFrameRequiresDisplayChannels
    );
}

#[test]
fn display_test_pci_rejects_invalid_paths_hashes_and_launch_modes() {
    let layout = BundleLayout::new("/V/Win.odvm");
    let files = RunFiles::in_bundle(&layout);
    let paths = layout.product_boot_paths();
    let test_plan = |disk: &str, hash: &str| {
        let mut options = LaunchOptions::new(10);
        options.display_test_pci = Some((PathBuf::from(disk), hash.to_owned()));
        plan_installed(tools(), &paths, &files, &options)
    };
    assert_eq!(
        test_plan("relative/package.raw", &"a".repeat(64)).err(),
        Some(PlanError::RelativePath(PathBuf::from(
            "relative/package.raw"
        )))
    );
    assert!(matches!(
        test_plan("/V/verified,package.raw", &"a".repeat(64)),
        Err(PlanError::PathHasComma(_))
    ));
    assert_eq!(
        test_plan("/V/Win.odvm/disks/system.raw", &"a".repeat(64)).err(),
        Some(PlanError::DisplayTestDiskIsSystemDisk)
    );
    for hash in ["a".repeat(63), "g".repeat(64)] {
        assert_eq!(
            test_plan("/V/package.raw", &hash).err(),
            Some(PlanError::InvalidDisplayTestSha256)
        );
    }

    let mut legacy = LaunchOptions::new(10);
    legacy.display_test_pci = Some((PathBuf::from("/V/package.raw"), "a".repeat(64)));
    assert_eq!(
        plan_installed(
            tools(),
            &layout.boot_paths(Some(PathBuf::from("/V/legacy.raw"))),
            &files,
            &legacy
        )
        .err(),
        Some(PlanError::DisplayTestPciRequiresTargetOnly)
    );
    let mut with_data = paths.clone();
    with_data
        .data_disks
        .push("/V/Win.odvm/disks/data-extra.raw".into());
    assert_eq!(
        plan_installed(tools(), &with_data, &files, &legacy).err(),
        Some(PlanError::DisplayTestPciRequiresTargetOnly)
    );
    for count in [1, 3, 5] {
        let mut invalid_vcpus = legacy.clone();
        invalid_vcpus.vcpus = count;
        assert_eq!(
            plan_installed(tools(), &paths, &files, &invalid_vcpus).err(),
            Some(PlanError::InvalidVcpuCount(count))
        );
    }
    let mut turbo = legacy.clone();
    turbo.turbo_compat32 = true;
    assert_eq!(
        plan_installed(tools(), &paths, &files, &turbo).err(),
        Some(PlanError::DisplayTestPciIncompatibleOption(
            "--turbo-compat32"
        ))
    );
    let mut usb_storage = legacy.clone();
    usb_storage.usb_storage_fd = Some(7);
    assert_eq!(
        plan_installed(tools(), &paths, &files, &usb_storage).err(),
        Some(PlanError::DisplayTestPciIncompatibleOption(
            "--usb-storage-fd"
        ))
    );
    assert_eq!(
        plan_install(tools(), &layout.install_paths(), &files, &legacy).err(),
        Some(PlanError::DisplayTestPciRequiresTargetOnly)
    );
    assert_eq!(
        plan_manual_install(
            tools(),
            &ManualInstallPaths {
                media: "/V/media.raw".into(),
                target: "/V/system.raw".into(),
                nvram_in: "/V/nvram.bin".into(),
                tpm_state_in: None,
            },
            &files,
            &legacy
        )
        .err(),
        Some(PlanError::DisplayTestPciRequiresTargetOnly)
    );
}

#[test]
fn the_target_disk_id_is_the_targets_place_in_the_installation_topology() {
    let layout = BundleLayout::new("/V/Win.odvm");
    let plan = plan_install(
        tools(),
        &layout.install_paths(),
        &RunFiles::in_bundle(&layout),
        &LaunchOptions::new(1),
    )
    .unwrap();
    let place = plan
        .disks
        .iter()
        .position(|disk| disk.role == DiskRole::Target)
        .unwrap();
    assert_eq!(place as u32, INSTALL_TARGET_DISK_ID);
    assert_eq!(INSTALL_TARGET_DISK_ID, 1);
    // The argv lists the disks in that order, and the order is the constant's.
    let disks: Vec<&str> = plan
        .argv
        .windows(2)
        .filter(|pair| pair[0] == "--disk")
        .map(|pair| pair[1].as_str())
        .collect();
    assert_eq!(disks.len(), INSTALL_DISK_ORDER.len());
    assert!(disks[place].ends_with("disks/system.raw"));
    assert_eq!(
        plan.disks.iter().map(|d| d.role).collect::<Vec<_>>(),
        INSTALL_DISK_ORDER
    );
    // And the answer file's default is that place.
    let params = od_install::AnswerFileParams::new(od_install::Password::new("x".into()).unwrap());
    assert_eq!(params.disk_id, INSTALL_TARGET_DISK_ID);
}

#[test]
fn the_bundle_mode_uses_the_runners_own_names_and_no_frame_directory() {
    let layout = BundleLayout::new("/V/Win.odvm");
    let files = RunFiles::in_bundle(&layout);
    assert_eq!(files.framebuffer_dir, None);
    let plan = plan_install(
        tools(),
        &layout.install_paths(),
        &files,
        &LaunchOptions::new(5),
    )
    .unwrap();
    let argv = &plan.argv;
    for (flag, value) in [
        ("--com1-out", "/V/Win.odvm/logs/com1.txt"),
        ("--phase-log", "/V/Win.odvm/logs/phase.jsonl"),
        ("--stop-snapshot", "/V/Win.odvm/logs/stop.json"),
        ("--framebuffer-out", "/V/Win.odvm/logs/framebuffer.bin"),
        ("--nvram-in", "/V/Win.odvm/firmware/nvram.bin"),
        ("--nvram-out", "/V/Win.odvm/firmware/nvram.bin"),
        ("--tpm-state-out", "/V/Win.odvm/tpm/state.bin"),
    ] {
        assert_eq!(value_of(argv, flag), Some(value), "{flag}");
    }
    // The three frame-dump options go together or not at all.
    for flag in [
        "--framebuffer-dir",
        "--framebuffer-every",
        "--framebuffer-max-files",
        "--framebuffer-max-bytes",
        "--tpm-state-in",
    ] {
        assert!(!argv.iter().any(|arg| arg == flag), "{flag}");
    }
    assert_eq!(
        layout.runner_report(),
        Path::new("/V/Win.odvm/logs/runner-report.json")
    );

    // The installed system of the product: the target alone, the saved TPM state.
    let installed = plan_installed(
        tools(),
        &layout.product_boot_paths(),
        &files,
        &LaunchOptions::new(5),
    )
    .unwrap();
    assert_eq!(installed.topology, Topology::InstalledTargetOnly);
    assert_eq!(installed.disks.len(), 1);
    assert_eq!(
        value_of(&installed.argv, "--tpm-state-in"),
        Some("/V/Win.odvm/tpm/state.bin")
    );
    assert_eq!(
        value_of(&installed.argv, "--tpm-state-out"),
        Some("/V/Win.odvm/tpm/state.bin")
    );
    assert!(!installed.argv.iter().any(|arg| arg == "--framebuffer-dir"));
}

#[test]
fn the_restart_limit_defaults_to_and_is_capped_at_32() {
    assert_eq!(DEFAULT_RESET_RESTARTS, 32);
    assert_eq!(MAX_RESET_RESTARTS, 32);
    assert_eq!(LaunchOptions::new(1).reset_restarts, Some(32));
    let layout = BundleLayout::new("/V/Win.odvm");
    let files = RunFiles::in_bundle(&layout);
    let plan = |restarts| {
        let mut options = LaunchOptions::new(1);
        options.reset_restarts = Some(restarts);
        plan_install(tools(), &layout.install_paths(), &files, &options)
    };
    assert_eq!(
        value_of(&plan(32).unwrap().argv, "--reset-restarts"),
        Some("32")
    );
    assert_eq!(
        value_of(&plan(0).unwrap().argv, "--reset-restarts"),
        Some("0")
    );
    assert_eq!(plan(33).err(), Some(PlanError::TooManyRestarts));
}

#[test]
fn a_launch_without_a_budget_gives_budget_unlimited() {
    // `boot-firmware --budget <steps>|unlimited`: `None` is the runner's own word.
    let layout = BundleLayout::new("/V/Win.odvm");
    let files = RunFiles::in_bundle(&layout);
    let unlimited = LaunchOptions::unlimited();
    assert_eq!(unlimited.budget, None);
    let installed = |budget: Option<u64>| {
        let mut o = LaunchOptions::new(7);
        o.budget = budget;
        o.reset_restarts = None;
        plan_installed(tools(), &layout.product_boot_paths(), &files, &o).unwrap()
    };
    let install = |options: &LaunchOptions| {
        plan_install(tools(), &layout.install_paths(), &files, options).unwrap()
    };
    for (unlimited_plan, numbered_plan) in [
        (install(&unlimited), install(&LaunchOptions::new(7))),
        (installed(None), installed(Some(7))),
    ] {
        assert_eq!(
            value_of(&unlimited_plan.argv, "--budget"),
            Some("unlimited")
        );
        // Only the budget's value differs.
        let mut same = numbered_plan.argv.clone();
        let at = same.iter().position(|a| a == "--budget").unwrap();
        same[at + 1] = "unlimited".to_owned();
        assert_eq!(unlimited_plan.argv, same);
    }
    // A number is still refused at zero, and passed as it is otherwise.
    assert_eq!(
        plan_install(
            tools(),
            &layout.install_paths(),
            &files,
            &LaunchOptions::new(0)
        )
        .err(),
        Some(PlanError::ZeroBudget)
    );
    let plan = plan_install(
        tools(),
        &layout.install_paths(),
        &files,
        &LaunchOptions::new(7),
    )
    .unwrap();
    assert_eq!(value_of(&plan.argv, "--budget"), Some("7"));
}

#[test]
fn every_path_in_the_argv_is_absolute() {
    let layout = BundleLayout::new("Win.odvm");
    let files = RunFiles::in_bundle(&BundleLayout::new("/V/Win.odvm"));
    assert!(matches!(
        plan_install(
            tools(),
            &layout.install_paths(),
            &files,
            &LaunchOptions::new(1)
        ),
        Err(PlanError::RelativePath(_))
    ));
    let absolute = BundleLayout::new("/V/Win.odvm");
    let relative_runner = Tools {
        runner: Path::new("od-runner"),
        firmware: Path::new("/fw/rom"),
    };
    assert!(matches!(
        plan_install(
            relative_runner,
            &absolute.install_paths(),
            &files,
            &LaunchOptions::new(1)
        ),
        Err(PlanError::RelativePath(p)) if p == Path::new("od-runner")
    ));
    let mut relative_files = files.clone();
    relative_files.phase_log = "phase.jsonl".into();
    assert!(matches!(
        plan_install(
            tools(),
            &absolute.install_paths(),
            &relative_files,
            &LaunchOptions::new(1)
        ),
        Err(PlanError::RelativePath(_))
    ));
}

#[test]
fn fast_install_storage_changes_only_media_mode_and_target_cache() {
    let layout = BundleLayout::new("/V/Win.odvm");
    let files = RunFiles::in_bundle(&layout);
    let ordinary = plan_install(
        tools(),
        &layout.install_paths(),
        &files,
        &LaunchOptions::new(1),
    )
    .unwrap();
    let mut fast = LaunchOptions::new(1);
    fast.install_media_write = true;
    fast.target_write_cache = true;
    let fast = plan_install(tools(), &layout.install_paths(), &files, &fast).unwrap();

    assert_eq!(
        ordinary.disks.iter().map(|d| d.role).collect::<Vec<_>>(),
        fast.disks.iter().map(|d| d.role).collect::<Vec<_>>()
    );
    assert_eq!(ordinary.disks[0].read_only, true);
    assert_eq!(
        fast.disks.iter().map(|d| d.read_only).collect::<Vec<_>>(),
        [false, false, false]
    );
    assert_eq!(value_of(&ordinary.argv, "--disk-write-cache"), None);
    assert_eq!(
        value_of(&fast.argv, "--disk-write-cache"),
        Some("/V/Win.odvm/disks/system.raw")
    );
    assert!(
        fast.argv
            .windows(2)
            .any(|pair| pair[0] == "--disk" && pair[1] == "/V/Win.odvm/install/media.raw")
    );
    assert!(
        !fast
            .argv
            .iter()
            .any(|arg| arg == "/V/Win.odvm/install/media.raw,ro")
    );
}

#[test]
fn installation_cache_option_is_install_only_and_every_plan_runs_in_the_parallel_loop() {
    let layout = BundleLayout::new("/V/Win.odvm");
    let files = RunFiles::in_bundle(&layout);
    let options = LaunchOptions::new(1);
    let install = plan_install(tools(), &layout.install_paths(), &files, &options).unwrap();
    assert_eq!(
        install
            .argv
            .iter()
            .filter(|arg| *arg == "--parallel")
            .count(),
        1
    );
    let mut installed_options = options.clone();
    installed_options.reset_restarts = None;
    let installed = plan_installed(
        tools(),
        &layout.product_boot_paths(),
        &files,
        &installed_options,
    )
    .unwrap();
    assert_eq!(
        installed
            .argv
            .iter()
            .filter(|arg| *arg == "--parallel")
            .count(),
        1
    );
    let mut cached = options.clone();
    cached.target_write_cache = true;
    assert_eq!(
        plan_installed(tools(), &layout.product_boot_paths(), &files, &cached).err(),
        Some(PlanError::OptionNotForInstalled("--disk-write-cache"))
    );
    cached.target_write_cache = false;
    cached.install_media_write = true;
    assert_eq!(
        plan_installed(tools(), &layout.product_boot_paths(), &files, &cached).err(),
        Some(PlanError::OptionNotForInstalled(
            "writable installation media"
        ))
    );
}

#[test]
fn nat_mac_is_optional_validated_and_passed_in_every_windows_topology() {
    use od_install::plan::parse_nat_mac;
    let mac = parse_nat_mac("021122334455").unwrap();
    for invalid in [
        "011122334455",
        "02112233445A",
        "024f44000002",
        "02112233445",
        "ff1122334455",
    ] {
        assert!(parse_nat_mac(invalid).is_none(), "{invalid}");
    }
    let files = RunFiles::in_dir(Path::new("/R/run"));
    let layout = BundleLayout::new("/R/Win.odvm");
    let mut opts = LaunchOptions::new(100);
    let without = plan_install(tools(), &layout.install_paths(), &files, &opts).unwrap();
    assert!(!without.argv.iter().any(|arg| arg == "--nat-mac"));
    opts.nat_mac = Some(mac);
    let plans = [
        plan_install(tools(), &layout.install_paths(), &files, &opts).unwrap(),
        plan_manual_install(
            tools(),
            &ManualInstallPaths {
                media: "/R/media.raw".into(),
                target: "/R/target.raw".into(),
                nvram_in: "/R/nvram.bin".into(),
                tpm_state_in: None,
            },
            &files,
            &opts,
        )
        .unwrap(),
        plan_installed(
            tools(),
            &layout.boot_paths(Some("/R/payload.raw".into())),
            &files,
            &opts,
        )
        .unwrap(),
    ];
    for plan in plans {
        assert!(
            plan.argv
                .windows(2)
                .any(|pair| pair == ["--nat-mac", "021122334455"])
        );
    }
    opts.nat_mac = Some([1, 0, 0, 0, 0, 0]);
    assert_eq!(
        plan_install(tools(), &layout.install_paths(), &files, &opts).unwrap_err(),
        PlanError::InvalidNatMac
    );
}

#[test]
fn usb_storage_channel_is_passed_only_to_supported_windows_plans() {
    let files = RunFiles::in_dir(Path::new("/R/run"));
    let layout = BundleLayout::new("/R/Win.odvm");
    let manual_paths = ManualInstallPaths {
        media: "/R/media.raw".into(),
        target: "/R/target.raw".into(),
        nvram_in: "/R/nvram.bin".into(),
        tpm_state_in: None,
    };
    let boot_paths = layout.boot_paths(Some("/R/payload.raw".into()));
    let defaults = LaunchOptions::new(100);
    let manual =
        |options: &LaunchOptions| plan_manual_install(tools(), &manual_paths, &files, options);
    let installed = |options: &LaunchOptions| plan_installed(tools(), &boot_paths, &files, options);

    for plan in [manual(&defaults).unwrap(), installed(&defaults).unwrap()] {
        assert!(!plan.argv.iter().any(|arg| arg == "--usb-storage-fd"));
    }
    let connected = LaunchOptions {
        input_fd: Some(5),
        frame_shm_fd: Some(6),
        usb_storage_fd: Some(7),
        ..defaults.clone()
    };
    for plan in [manual(&connected).unwrap(), installed(&connected).unwrap()] {
        assert_eq!(plan.argv.iter().filter(|arg| *arg == "--xhci").count(), 1);
        for (flag, value) in [
            ("--input-fd", "5"),
            ("--frame-shm-fd", "6"),
            ("--usb-storage-fd", "7"),
        ] {
            assert_eq!(plan.argv.iter().filter(|arg| *arg == flag).count(), 1);
            assert_eq!(value_of(&plan.argv, flag), Some(value));
        }
    }
    for fd in [2, 5, 6] {
        let conflict = LaunchOptions {
            usb_storage_fd: Some(fd),
            ..connected.clone()
        };
        assert_eq!(manual(&conflict).unwrap_err(), PlanError::BadChannelFd(fd));
        assert_eq!(
            installed(&conflict).unwrap_err(),
            PlanError::BadChannelFd(fd)
        );
    }
    let unattended = LaunchOptions {
        usb_storage_fd: Some(7),
        ..defaults
    };
    assert_eq!(
        plan_install(tools(), &layout.install_paths(), &files, &unattended).unwrap_err(),
        PlanError::UnattendedHasNoInput
    );
}

#[test]
fn additional_data_disks_follow_the_system_and_are_installed_only() {
    let layout = BundleLayout::new("/R/Win.odvm");
    let files = RunFiles::in_bundle(&layout);
    let options = LaunchOptions::new(100);
    let mut paths = layout.product_boot_paths();
    for count in 0..=3 {
        paths.data_disks = (0..count)
            .map(|n| layout.root().join(format!("disks/data-disk{n}.raw")))
            .collect();
        let plan = plan_installed(tools(), &paths, &files, &options).unwrap();
        assert_eq!(plan.disks.len(), 1 + count);
        assert_eq!(plan.disks[0].role, DiskRole::Target);
        assert_eq!(
            value_of(&plan.argv, "--disk"),
            Some("/R/Win.odvm/disks/system.raw")
        );
        assert_eq!(
            plan.argv.iter().filter(|s| *s == "--data-disk").count(),
            count
        );
        assert!(
            plan.disks[1..]
                .iter()
                .all(|disk| disk.role == DiskRole::Data && !disk.read_only)
        );
        let cached: Vec<&str> = plan
            .argv
            .windows(2)
            .filter(|pair| pair[0] == "--disk-write-cache")
            .map(|pair| pair[1].as_str())
            .collect();
        let expected: Vec<&str> = plan
            .disks
            .iter()
            .map(|disk| disk.path.to_str().unwrap())
            .collect();
        assert_eq!(
            cached, expected,
            "all installed disks are cached in controller order"
        );
    }
    paths
        .data_disks
        .push(layout.root().join("disks/data-fourth.raw"));
    assert_eq!(
        plan_installed(tools(), &paths, &files, &options).unwrap_err(),
        PlanError::InvalidDataDisks
    );
    paths.data_disks = vec![
        layout.root().join("disks/data-ok.raw"),
        layout.root().join("disks/data-ok.raw"),
    ];
    assert_eq!(
        plan_installed(tools(), &paths, &files, &options).unwrap_err(),
        PlanError::InvalidDataDisks
    );
    paths.data_disks = vec![layout.root().join("disks/data-Upper.raw")];
    assert_eq!(
        plan_installed(tools(), &paths, &files, &options).unwrap_err(),
        PlanError::InvalidDataDisks
    );
    paths.data_disks = vec![layout.root().join("disks/data-ok.raw")];
    paths.payload = Some("/R/payload.raw".into());
    assert_eq!(
        plan_installed(tools(), &paths, &files, &options).unwrap_err(),
        PlanError::InvalidDataDisks
    );
}
