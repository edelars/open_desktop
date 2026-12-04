//! Exercise the real runner path with tiny project-owned firmware instructions.
use serde_json::Value;
use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

static NEXT_PATH: AtomicU64 = AtomicU64::new(0);
fn nonce() -> String {
    format!(
        "{}-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        NEXT_PATH.fetch_add(1, Ordering::Relaxed)
    )
}

fn fixture(code: &[u8]) -> Vec<u8> {
    fixture_minor(code, 19)
}

fn fixture_minor(code: &[u8], minor: u16) -> Vec<u8> {
    let mut b = vec![0u8; 0x400000];
    b[..8].copy_from_slice(b"ODFWIMG1");
    b[8..12].copy_from_slice(&1u32.to_le_bytes());
    b[12..16].copy_from_slice(&0x40u32.to_le_bytes());
    b[16..24].copy_from_slice(&0x400000u64.to_le_bytes());
    b[24..32].copy_from_slice(&0x200000u64.to_le_bytes());
    b[32..40].copy_from_slice(&0x40u64.to_le_bytes());
    b[40..42].copy_from_slice(&1u16.to_le_bytes());
    b[42..44].copy_from_slice(&minor.to_le_bytes());
    b[64..64 + code.len()].copy_from_slice(code);
    let mut crc = !0u32;
    for byte in &b {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb88320 & (0u32.wrapping_sub(crc & 1)));
        }
    }
    b[48..52].copy_from_slice(&(!crc).to_le_bytes());
    b
}

fn run(code: &[u8], limit: &str, budget: &str) -> (Value, Vec<Value>, i32) {
    let path: PathBuf = std::env::temp_dir().join(format!(
        "od-runner-reset-{}-{}",
        std::process::id(),
        nonce()
    ));
    fs::create_dir(&path).unwrap();
    let image = path.join("rom.bin");
    let com1 = path.join("com1");
    let phases = path.join("phase.jsonl");
    fs::write(&image, fixture(code)).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_od-runner"))
        .args(["boot-firmware", "--image"])
        .arg(&image)
        .arg("--com1-out")
        .arg(&com1)
        .args([
            "--budget",
            budget,
            "--vcpus",
            "2",
            "--cpu-loop",
            "unified",
            "--guest",
            "windows",
            "--no-turbo",
            "--reset-restarts",
            limit,
            "--phase-log",
        ])
        .arg(&phases)
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    let events = fs::read_to_string(&phases)
        .unwrap()
        .lines()
        .map(|x| serde_json::from_str(x).unwrap())
        .collect();
    let status = out.status.code().unwrap();
    fs::remove_dir_all(&path).unwrap();
    (report, events, status)
}

#[test]
fn guest_reset_restarts_exactly_to_bound_with_fresh_progress() {
    let (report, events, status) = run(&[0xb0, 6, 0x66, 0xba, 0x0c, 0x06, 0xee, 0xf4], "2", "100");
    assert_eq!(status, 5);
    assert_eq!(report["status"], "reset_limit_exhausted");
    assert_eq!(report["reset_restarts"], 2);
    assert_eq!(report["previous_boots"].as_array().unwrap().len(), 2);
    assert_eq!(report["total_retired"], 9);
    assert_eq!(events.len(), 6);
    for (i, pair) in events.chunks_exact(2).enumerate() {
        assert_eq!(pair[0]["event"], "start");
        assert_eq!(pair[0]["restart"], i);
        assert_eq!(pair[0]["virtual_ns"], 0);
        assert_eq!(pair[1]["event"], "stop");
        assert_eq!(pair[1]["stop_reason"], "Reset");
        assert_eq!(pair[1]["instructions"], 3);
    }
}

#[test]
fn shutdown_and_budget_do_not_restart_and_zero_limit_is_distinct() {
    // PM1_CNT high byte: S5 + SLP_EN, then HLT.
    let (shutdown, events, code) = run(
        &[0xb0, 0x34, 0x66, 0xba, 0x05, 0x06, 0xee, 0xf4],
        "2",
        "100",
    );
    assert_eq!(code, 0);
    assert_eq!(shutdown["stop_reason"], "Shutdown");
    assert_eq!(events.len(), 2);
    let (budget, events, code) = run(&[0xeb, 0xfe], "2", "10");
    assert_ne!(code, 0);
    assert_eq!(budget["exit"], "budget_exhausted");
    assert_eq!(events.len(), 2);
    let (reset, events, code) = run(&[0xb0, 6, 0x66, 0xba, 0x0c, 0x06, 0xee, 0xf4], "0", "100");
    assert_ne!(code, 0);
    assert_eq!(reset["status"], "reset_limit_exhausted");
    assert_eq!(events.len(), 2);
}

#[cfg(unix)]
#[test]
fn tpm_state_handoff_across_processes_and_no_output_without_shutdown() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let path =
        std::env::temp_dir().join(format!("od-tpm-handoff-{}-{}", std::process::id(), nonce()));
    fs::create_dir(&path).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    let image = path.join("rom");
    let first = path.join("first.state");
    let second = path.join("second.state");
    let run = |code: &[u8],
               name: &str,
               input: Option<&std::path::Path>,
               output: &std::path::Path,
               budget: &str| {
        fs::write(&image, fixture(code)).unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_od-runner"));
        command
            .args(["boot-firmware", "--image"])
            .arg(&image)
            .arg("--com1-out")
            .arg(path.join(format!("{name}.com1")))
            .args([
                "--budget",
                budget,
                "--vcpus",
                "2",
                "--cpu-loop",
                "unified",
                "--guest",
                "windows",
                "--no-turbo",
                "--reset-restarts",
                "0",
                "--tpm",
                "--tpm-state-out",
            ])
            .arg(output);
        if let Some(input) = input {
            command.arg("--tpm-state-in").arg(input);
        }
        let result = command.output().unwrap();
        let report: Value = serde_json::from_slice(&result.stdout).unwrap();
        (result.status.code().unwrap(), report)
    };
    let shutdown = [0xb0, 0x34, 0x66, 0xba, 0x05, 0x06, 0xee, 0xf4];
    let (code, report) = run(&shutdown, "first", None, &first, "100");
    assert_eq!(code, 0, "{report}");
    assert_eq!(report["tpm_state"]["written"], true);
    assert_eq!(fs::metadata(&first).unwrap().mode() & 0o777, 0o600);
    let (code, report) = run(&shutdown, "second", Some(&first), &second, "100");
    assert_eq!(code, 0, "{report}");
    assert_eq!(report["tpm_state"]["written"], true);
    let a = fs::read(&first).unwrap();
    let b = fs::read(&second).unwrap();
    assert!(a.len() >= 112 && b.len() >= 112);
    assert_eq!(
        &a[16..112],
        &b[16..112],
        "persistent primary seeds survive process restart"
    );
    for (name, code, budget) in [
        ("budget", &[0xeb, 0xfe][..], "10"),
        (
            "reset",
            &[0xb0, 6, 0x66, 0xba, 0x0c, 0x06, 0xee, 0xf4][..],
            "100",
        ),
    ] {
        let out = path.join(format!("{name}.state"));
        let (status, report) = run(code, name, Some(&first), &out, budget);
        assert_ne!(status, 0, "{report}");
        assert_eq!(report["tpm_state"]["written"], false);
        assert!(!out.exists());
    }
    let original = fs::read(&first).unwrap();
    let (status, _) = run(&shutdown, "clobber", None, &first, "100");
    assert_ne!(status, 0);
    assert_eq!(fs::read(&first).unwrap(), original);
    fs::remove_dir_all(path).unwrap();
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
fn moved_real_file_backend_retains_exclusive_lock() {
    use od_host::persistent_nvme::PersistentNvmeBackend;
    use od_machine::{FirmwareBoardConfig, MachineStopReason, NvmeConfig, load_firmware_image};
    let path =
        std::env::temp_dir().join(format!("od-reset-disk-{}-{}", std::process::id(), nonce()));
    fs::write(&path, vec![0u8; 4096]).unwrap();
    let image = fixture(&[0xb0, 6, 0x66, 0xba, 0x0c, 0x06, 0xee, 0xf4]);
    let config = FirmwareBoardConfig {
        acpi_pm: true,
        nvme: vec![NvmeConfig::default()],
        ..Default::default()
    };
    let mut board = load_firmware_image(&image, &config).unwrap();
    let backend = PersistentNvmeBackend::open(&path).unwrap();
    board
        .nvme()
        .unwrap()
        .attach_backend(Box::new(backend))
        .unwrap();
    assert!(PersistentNvmeBackend::open(&path).is_err());
    assert_eq!(
        board.run_boot(100).unwrap().stop_reason,
        Some(MachineStopReason::Reset)
    );
    let (backend, read_only) = board.into_reset_nvme_backend().ok().flatten().unwrap();
    assert!(!read_only);
    assert!(PersistentNvmeBackend::open(&path).is_err());
    let next = load_firmware_image(&image, &config).unwrap();
    next.nvme().unwrap().attach_backend(backend).unwrap();
    assert!(PersistentNvmeBackend::open(&path).is_err());
    drop(next);
    assert!(PersistentNvmeBackend::open(&path).is_ok());
    fs::remove_file(path).unwrap();
}

#[test]
fn boot_artifact_alias_is_refused_before_first_boot() {
    let dir =
        std::env::temp_dir().join(format!("od-reset-alias-{}-{}", std::process::id(), nonce()));
    fs::create_dir(&dir).unwrap();
    let image = dir.join("rom");
    let com1 = dir.join("com1");
    let phases = dir.join("com1.boot.0");
    fs::write(
        &image,
        fixture(&[0xb0, 6, 0x66, 0xba, 0x0c, 0x06, 0xee, 0xf4]),
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_od-runner"))
        .arg("boot-firmware")
        .arg("--image")
        .arg(&image)
        .arg("--com1-out")
        .arg(&com1)
        .args([
            "--budget",
            "100",
            "--vcpus",
            "2",
            "--cpu-loop",
            "unified",
            "--guest",
            "windows",
            "--no-turbo",
            "--reset-restarts",
            "2",
            "--phase-log",
        ])
        .arg(&phases)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
    assert!(!phases.exists());
    assert!(!com1.exists());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn stop_snapshot_keeps_each_reset_and_terminal_snapshot() {
    let dir = std::env::temp_dir().join(format!(
        "od-reset-snapshot-{}-{}",
        std::process::id(),
        nonce()
    ));
    fs::create_dir(&dir).unwrap();
    let image = dir.join("rom");
    let com1 = dir.join("com1");
    let snapshot = dir.join("snapshot.json");
    fs::write(
        &image,
        fixture(&[0xb0, 6, 0x66, 0xba, 0x0c, 0x06, 0xee, 0xf4]),
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_od-runner"))
        .arg("boot-firmware")
        .arg("--image")
        .arg(&image)
        .arg("--com1-out")
        .arg(&com1)
        .args([
            "--budget",
            "100",
            "--vcpus",
            "2",
            "--cpu-loop",
            "unified",
            "--guest",
            "windows",
            "--no-turbo",
            "--reset-restarts",
            "1",
            "--stop-snapshot",
        ])
        .arg(&snapshot)
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["status"], "reset_limit_exhausted");
    assert_eq!(report["stop_snapshot"]["written"], true);
    assert!(dir.join("snapshot.json.boot.0").is_file());
    assert!(dir.join("snapshot.json.boot.1").is_file());
    assert_eq!(
        fs::read(&snapshot).unwrap(),
        fs::read(dir.join("snapshot.json.boot.1")).unwrap()
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn run_error_publishes_terminal_snapshot_and_aggregate_com1_path() {
    let dir =
        std::env::temp_dir().join(format!("od-reset-error-{}-{}", std::process::id(), nonce()));
    fs::create_dir(&dir).unwrap();
    let image = dir.join("rom");
    let com1 = dir.join("com1");
    let snapshot = dir.join("snapshot.json");
    fs::write(&image, fixture(&[0xba, 0x34, 0x12, 0, 0, 0xec])).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_od-runner"))
        .arg("boot-firmware")
        .arg("--image")
        .arg(&image)
        .arg("--com1-out")
        .arg(&com1)
        .args([
            "--budget",
            "100",
            "--vcpus",
            "2",
            "--cpu-loop",
            "unified",
            "--guest",
            "windows",
            "--no-turbo",
            "--reset-restarts",
            "1",
            "--stop-snapshot",
        ])
        .arg(&snapshot)
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["status"], "run_error");
    assert_eq!(report["stop_snapshot"]["written"], true);
    assert_eq!(report["com1_out"], com1.to_str().unwrap());
    assert_eq!(report["reset_restarts"], 0);
    assert_eq!(
        fs::read(&snapshot).unwrap(),
        fs::read(dir.join("snapshot.json.boot.0")).unwrap()
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn auxiliary_output_failure_keeps_terminal_snapshot() {
    let dir = std::env::temp_dir().join(format!(
        "od-reset-output-error-{}-{}",
        std::process::id(),
        nonce()
    ));
    fs::create_dir(&dir).unwrap();
    let image = dir.join("rom");
    let com1 = dir.join("com1");
    let snapshot = dir.join("snapshot.json");
    let bad_nvram = dir.join("nvram-dir");
    fs::create_dir(&bad_nvram).unwrap();
    fs::write(
        &image,
        fixture(&[0xb0, 6, 0x66, 0xba, 0x0c, 0x06, 0xee, 0xf4]),
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_od-runner"))
        .arg("boot-firmware")
        .arg("--image")
        .arg(&image)
        .arg("--com1-out")
        .arg(&com1)
        .args([
            "--budget",
            "100",
            "--vcpus",
            "2",
            "--cpu-loop",
            "unified",
            "--guest",
            "windows",
            "--no-turbo",
            "--reset-restarts",
            "0",
            "--stop-snapshot",
        ])
        .arg(&snapshot)
        .arg("--nvram-out")
        .arg(&bad_nvram)
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_ne!(out.status.code(), Some(0));
    assert_eq!(report["terminal_boot"]["stop_snapshot"]["written"], true);
    assert_eq!(
        fs::read(&snapshot).unwrap(),
        fs::read(dir.join("snapshot.json.boot.0")).unwrap()
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn frame_dump_sequence_survives_new_boards_with_shared_limits() {
    let dir =
        std::env::temp_dir().join(format!("od-reset-frame-{}-{}", std::process::id(), nonce()));
    fs::create_dir(&dir).unwrap();
    let image = dir.join("rom");
    let com1 = dir.join("com1");
    let frames = dir.join("frames");
    let mut code = vec![0x48, 0xbb];
    code.extend_from_slice(&od_machine::DISPLAY_REGISTERS_BASE.to_le_bytes());
    for (offset, value) in [(0x40, 4u32), (0x44, 4), (0x48, 1), (0x4c, 1)] {
        code.extend_from_slice(&[0xc7, 0x43, offset]);
        code.extend_from_slice(&value.to_le_bytes());
    }
    code.extend_from_slice(&[0x31, 0xc0, 0x89, 0x83, 0x80, 0, 0, 0]);
    code.extend_from_slice(&[0xb0, 6, 0x66, 0xba, 0x0c, 0x06, 0xee, 0xf4]);
    fs::write(&image, fixture(&code)).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_od-runner"))
        .arg("boot-firmware")
        .arg("--image")
        .arg(&image)
        .arg("--com1-out")
        .arg(&com1)
        .args([
            "--budget",
            "100",
            "--vcpus",
            "2",
            "--cpu-loop",
            "unified",
            "--guest",
            "windows",
            "--no-turbo",
            "--reset-restarts",
            "2",
            "--framebuffer-every",
            "1",
            "--framebuffer-dir",
        ])
        .arg(&frames)
        .args(["--framebuffer-max-files", "2"])
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["status"], "reset_limit_exhausted");
    assert_eq!(report["reset_restarts"], 2);
    assert_eq!(report["journal"]["framebuffer_dumps"]["files"], 2);
    assert!(
        report["journal"]["framebuffer_dumps"]["skipped_by_limit"]
            .as_u64()
            .unwrap()
            >= 1
    );
    let mut names: Vec<_> = fs::read_dir(frames)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    names.sort();
    assert_eq!(names.len(), 2);
    assert_ne!(names[0], names[1]);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn reset_option_refuses_unsupported_execution_modes() {
    for args in [
        vec!["--cpu-loop", "firmware", "--vcpus", "2"],
        vec!["--cpu-loop", "unified", "--guest", "linux", "--vcpus", "2"],
        vec![
            "--cpu-loop",
            "unified",
            "--guest",
            "windows",
            "--vcpus",
            "1",
        ],
        vec![
            "--cpu-loop",
            "unified",
            "--guest",
            "windows",
            "--vcpus",
            "2",
            "--parallel",
        ],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_od-runner"))
            .args([
                "boot-firmware",
                "--image",
                "missing",
                "--com1-out",
                "unused",
                "--budget",
                "10",
                "--reset-restarts",
                "1",
            ])
            .args(args)
            .output()
            .unwrap();
        let report: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(out.status.code(), Some(3));
        assert_eq!(report["error"]["kind"], "arguments");
    }
}

#[test]
fn repeated_reset_restores_nvram_and_tpm_snapshots_in_memory() {
    let dir =
        std::env::temp_dir().join(format!("od-reset-state-{}-{}", std::process::id(), nonce()));
    fs::create_dir(&dir).unwrap();
    let image = dir.join("rom");
    let com1 = dir.join("com1");
    let input = dir.join("nvram-in");
    let output = dir.join("nvram-out");
    fs::write(
        &image,
        fixture(&[0xb0, 6, 0x66, 0xba, 0x0c, 0x06, 0xee, 0xf4]),
    )
    .unwrap();
    let prepare = Command::new(env!("CARGO_BIN_EXE_od-runner"))
        .args(["prepare-secure-boot-nvram", "setup", "--out"])
        .arg(&input)
        .output()
        .unwrap();
    assert!(prepare.status.success());
    let out = Command::new(env!("CARGO_BIN_EXE_od-runner"))
        .arg("boot-firmware")
        .arg("--image")
        .arg(&image)
        .arg("--com1-out")
        .arg(&com1)
        .args([
            "--budget",
            "100",
            "--vcpus",
            "2",
            "--cpu-loop",
            "unified",
            "--guest",
            "windows",
            "--no-turbo",
            "--reset-restarts",
            "2",
            "--tpm",
            "--nvram-in",
        ])
        .arg(&input)
        .arg("--nvram-out")
        .arg(&output)
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["status"], "reset_limit_exhausted");
    assert_eq!(report["reset_restarts"], 2);
    assert_eq!(fs::read(input).unwrap(), fs::read(output).unwrap());
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(all(
    feature = "s8-20-nvme-fixture",
    target_os = "macos",
    target_arch = "aarch64"
))]
#[test]
fn candidate_three_real_disks_survive_fresh_board_reset_in_order() {
    use od_host::persistent_nvme::{PersistentNvmeBackend, ReadOnlyNvmeBackend};
    use od_machine::{
        FirmwareBoardConfig, MachineStopReason, NvmeConfig, UnifiedGuest, load_firmware_image,
        load_firmware_image_multi_candidate, run_firmware_unified_guest,
    };
    let dir =
        std::env::temp_dir().join(format!("od-three-nvme-{}-{}", std::process::id(), nonce()));
    fs::create_dir(&dir).unwrap();
    let paths: Vec<_> = (0..3).map(|i| dir.join(format!("disk{i}"))).collect();
    for (i, path) in paths.iter().enumerate() {
        fs::write(path, vec![i as u8 + 1; 4096]).unwrap();
    }
    let mut ids = Vec::new();
    for i in 0..3 {
        let mut identity = NvmeConfig::default();
        if i > 0 {
            identity.serial[11] = b'1' + i as u8;
            identity.namespace_uuid[0] ^= i as u8;
            identity.subsystem_uuid[0] ^= i as u8;
        }
        ids.push(identity);
    }
    let config = FirmwareBoardConfig {
        nvme: ids,
        nvme_pci: true,
        pci_ecam: true,
        linux_profile: true,
        acpi_pm: true,
        acpi_tables: true,
        vcpu_count: 2,
        ..Default::default()
    };
    let code = [0xb0, 6, 0x66, 0xba, 0x0c, 0x06, 0xee, 0xf4];
    let rom = fixture_minor(&code, 20);
    assert!(load_firmware_image(&rom, &config).is_err());
    assert!(load_firmware_image_multi_candidate(&fixture_minor(&code, 19), &config).is_err());
    let mut board = load_firmware_image_multi_candidate(&rom, &config).unwrap();
    assert!(board.nvme_at(3).is_none());
    for (i, path) in paths.iter().enumerate() {
        let handle = board.nvme_at(i).unwrap();
        if i == 0 {
            handle
                .attach_backend_read_only(Box::new(ReadOnlyNvmeBackend::open(path).unwrap()))
                .unwrap();
        } else {
            handle
                .attach_backend(Box::new(PersistentNvmeBackend::open(path).unwrap()))
                .unwrap();
        }
        assert!(PersistentNvmeBackend::open(path).is_err());
    }
    board.set_execution_mode(od_machine::ExecutionMode::Parallel);
    let run = run_firmware_unified_guest(
        &mut board,
        100,
        None,
        vec![],
        None,
        false,
        UnifiedGuest::Windows,
    )
    .unwrap();
    assert_eq!(run.run.stop_reason, Some(MachineStopReason::Reset));
    let mut moved = board.into_reset_nvme_backends().ok().unwrap();
    assert_eq!(moved.len(), 3);
    for (i, (backend, read_only)) in moved.iter_mut().enumerate() {
        assert_eq!(*read_only, i == 0);
        let mut bytes = [0u8; 512];
        backend.read_sectors(0, &mut bytes).unwrap();
        assert!(bytes.iter().all(|byte| *byte == (i + 1) as u8));
        assert!(PersistentNvmeBackend::open(&paths[i]).is_err());
    }
    let next = load_firmware_image_multi_candidate(&rom, &config).unwrap();
    for (i, (backend, read_only)) in moved.into_iter().enumerate() {
        let handle = next.nvme_at(i).unwrap();
        if read_only {
            handle.attach_backend_read_only(backend).unwrap();
        } else {
            handle.attach_backend(backend).unwrap();
        }
        assert!(PersistentNvmeBackend::open(&paths[i]).is_err());
    }
    drop(next);
    for path in &paths {
        assert!(PersistentNvmeBackend::open(path).is_ok());
    }
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(all(
    feature = "s8-20-nvme-fixture",
    target_os = "macos",
    target_arch = "aarch64"
))]
#[test]
fn candidate_runner_attaches_three_disks_and_reports_order_across_reset() {
    let dir = std::env::temp_dir().join(format!(
        "od-three-runner-{}-{}",
        std::process::id(),
        nonce()
    ));
    fs::create_dir(&dir).unwrap();
    let image = dir.join("rom");
    let com1 = dir.join("com1");
    let paths: Vec<_> = (0..3).map(|i| dir.join(format!("disk{i}"))).collect();
    for (i, path) in paths.iter().enumerate() {
        fs::write(path, vec![i as u8 + 1; 4096]).unwrap();
    }
    fs::write(
        &image,
        fixture_minor(&[0xb0, 6, 0x66, 0xba, 0x0c, 0x06, 0xee, 0xf4], 20),
    )
    .unwrap();
    let readonly = format!("{},ro", paths[0].display());
    let out = Command::new(env!("CARGO_BIN_EXE_od-runner"))
        .arg("boot-firmware")
        .arg("--image")
        .arg(&image)
        .arg("--com1-out")
        .arg(&com1)
        .args([
            "--budget",
            "100",
            "--vcpus",
            "2",
            "--cpu-loop",
            "unified",
            "--guest",
            "windows",
            "--no-turbo",
            "--nvme-pci",
            "--reset-restarts",
            "1",
            "--disk",
        ])
        .arg(readonly)
        .arg("--disk")
        .arg(&paths[1])
        .arg("--disk")
        .arg(&paths[2])
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["status"], "reset_limit_exhausted", "{report}");
    for boot in [&report, &report["previous_boots"][0]] {
        assert_eq!(boot["nvme_candidate"]["mode"], "s8-20-nvme-fixture");
        for (i, path) in paths.iter().enumerate() {
            assert_eq!(boot["nvme_candidate"]["disks"][i]["ordinal"], i);
            assert_eq!(
                boot["nvme_candidate"]["disks"][i]["path"],
                path.to_str().unwrap()
            );
            assert_eq!(boot["nvme_candidate"]["disks"][i]["read_only"], i == 0);
        }
    }
    for (i, path) in paths.iter().enumerate() {
        assert_eq!(fs::read(path).unwrap(), vec![i as u8 + 1; 4096]);
    }
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(all(
    feature = "s8-20-nvme-fixture",
    target_os = "macos",
    target_arch = "aarch64"
))]
#[test]
fn candidate_refuses_disk_aliases_before_opening_or_truncating_outputs() {
    let dir =
        std::env::temp_dir().join(format!("od-three-alias-{}-{}", std::process::id(), nonce()));
    fs::create_dir(&dir).unwrap();
    let image = dir.join("rom");
    let com1 = dir.join("com1");
    let disk0 = dir.join("disk0");
    let disk1 = dir.join("disk1");
    let alias = dir.join("hardlink");
    fs::write(&image, fixture_minor(&[0xf4], 20)).unwrap();
    fs::write(&disk0, vec![1; 4096]).unwrap();
    fs::write(&disk1, vec![2; 4096]).unwrap();
    fs::hard_link(&disk1, &alias).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_od-runner"))
        .arg("boot-firmware")
        .arg("--image")
        .arg(&image)
        .arg("--com1-out")
        .arg(&com1)
        .args([
            "--budget",
            "100",
            "--vcpus",
            "2",
            "--cpu-loop",
            "unified",
            "--guest",
            "windows",
            "--nvme-pci",
            "--disk",
        ])
        .arg(&disk0)
        .arg("--disk")
        .arg(&disk1)
        .arg("--disk")
        .arg(&alias)
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(report["error"]["kind"], "paths");
    assert!(!com1.exists());
    assert_eq!(fs::read(&disk1).unwrap(), vec![2; 4096]);
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(all(
    feature = "s8-20-nvme-fixture",
    target_os = "macos",
    target_arch = "aarch64"
))]
#[test]
fn candidate_preflights_future_sidecars_without_expanding_restart_limit() {
    let dir = std::env::temp_dir().join(format!(
        "od-sidecar-preflight-{}-{}",
        std::process::id(),
        nonce()
    ));
    fs::create_dir(&dir).unwrap();
    let image = dir.join("rom");
    let com1 = dir.join("com1");
    let disk0 = dir.join("disk0");
    let disk1 = dir.join("disk1");
    let disk2 = dir.join("com1.boot.1");
    fs::write(&image, fixture_minor(&[0xf4], 20)).unwrap();
    for path in [&disk0, &disk1, &disk2] {
        fs::write(path, vec![7; 4096]).unwrap();
    }
    let invoke = |third: &std::path::Path,
                  phase: Option<&std::path::Path>,
                  frames: Option<&std::path::Path>| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_od-runner"));
        cmd.arg("boot-firmware")
            .arg("--image")
            .arg(&image)
            .arg("--com1-out")
            .arg(&com1)
            .args([
                "--budget",
                "10",
                "--vcpus",
                "2",
                "--cpu-loop",
                "unified",
                "--guest",
                "windows",
                "--nvme-pci",
                "--reset-restarts",
                "4294967295",
                "--disk",
            ])
            .arg(&disk0)
            .arg("--disk")
            .arg(&disk1)
            .arg("--disk")
            .arg(third);
        if let Some(path) = phase {
            cmd.arg("--phase-log").arg(path);
        }
        if let Some(path) = frames {
            cmd.args(["--framebuffer-every", "1", "--framebuffer-dir"])
                .arg(path);
        }
        cmd.output().unwrap()
    };
    let out = invoke(&disk2, None, None);
    assert_eq!(out.status.code(), Some(3));
    assert!(!dir.join("com1.boot.0").exists());
    assert_eq!(fs::read(&disk2).unwrap(), vec![7; 4096]);
    fs::remove_file(&disk2).unwrap();
    let disk3 = dir.join("disk3");
    fs::write(&disk3, vec![8; 4096]).unwrap();
    let out = invoke(&disk3, Some(&disk2), None);
    assert_eq!(out.status.code(), Some(3));
    assert!(!disk2.exists());
    assert!(!dir.join("com1.boot.0").exists());
    let nested_frames = disk2.join("frames");
    let out = invoke(&disk3, None, Some(&nested_frames));
    assert_eq!(out.status.code(), Some(3));
    assert!(!disk2.exists());
    assert!(!dir.join("com1.boot.0").exists());
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(not(feature = "s8-20-nvme-fixture"))]
#[test]
fn production_runner_still_refuses_multiple_disk_arguments() {
    let out = Command::new(env!("CARGO_BIN_EXE_od-runner"))
        .args([
            "boot-firmware",
            "--image",
            "missing-rom",
            "--com1-out",
            "unused",
            "--budget",
            "10",
            "--vcpus",
            "2",
            "--cpu-loop",
            "unified",
            "--guest",
            "windows",
            "--nvme-pci",
            "--disk",
            "disk0,ro",
            "--disk",
            "disk1",
            "--disk",
            "disk2",
        ])
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(report["error"]["kind"], "arguments");
    assert!(
        report["error"]["detail"]
            .as_str()
            .unwrap()
            .contains("one NVMe controller")
    );
}

#[cfg(all(
    feature = "s8-20-nvme-fixture",
    target_os = "macos",
    target_arch = "aarch64"
))]
#[test]
fn candidate_one_vcpu_is_diagnostic_only_and_requires_v20() {
    let dir =
        std::env::temp_dir().join(format!("od-three-1cpu-{}-{}", std::process::id(), nonce()));
    fs::create_dir(&dir).unwrap();
    let image = dir.join("rom");
    let com1 = dir.join("com1");
    let paths: Vec<_> = (0..3).map(|i| dir.join(format!("disk{i}"))).collect();
    for path in &paths {
        fs::write(path, vec![0u8; 4096]).unwrap();
    }
    let code = [0xb0, 6, 0x66, 0xba, 0x0c, 0x06, 0xee, 0xf4];
    let invoke = |extra: &[&str]| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_od-runner"));
        cmd.arg("boot-firmware")
            .arg("--image")
            .arg(&image)
            .arg("--com1-out")
            .arg(&com1)
            .args([
                "--budget",
                "100",
                "--vcpus",
                "1",
                "--cpu-loop",
                "unified",
                "--guest",
                "windows",
                "--no-turbo",
                "--nvme-pci",
            ]);
        for (i, path) in paths.iter().enumerate() {
            let disk = if i == 0 {
                format!("{},ro", path.display())
            } else {
                path.display().to_string()
            };
            cmd.arg("--disk").arg(disk);
        }
        cmd.args(extra).output().unwrap()
    };
    fs::write(&image, fixture_minor(&code, 19)).unwrap();
    let old = invoke(&[]);
    let old_report: Value = serde_json::from_slice(&old.stdout).unwrap();
    assert_ne!(old.status.code(), Some(0));
    assert_eq!(old_report["error"]["kind"], "loader");
    fs::write(&image, fixture_minor(&code, 20)).unwrap();
    let candidate = invoke(&[]);
    let report: Value = serde_json::from_slice(&candidate.stdout).unwrap();
    assert_eq!(candidate.status.code(), Some(0), "{report}");
    assert_eq!(report["stop_reason"], "Reset");
    assert_eq!(
        report["nvme_candidate"]["disks"].as_array().unwrap().len(),
        3
    );
    let reset = invoke(&["--reset-restarts", "1"]);
    let reset_report: Value = serde_json::from_slice(&reset.stdout).unwrap();
    assert_eq!(reset.status.code(), Some(3));
    assert_eq!(reset_report["error"]["kind"], "arguments");
    let parallel = invoke(&["--parallel"]);
    assert_eq!(parallel.status.code(), Some(3));
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(all(
    feature = "s8-20-nvme-fixture",
    target_os = "macos",
    target_arch = "aarch64"
))]
#[test]
fn scheduled_xhci_uses_unified_quantum_hook_and_keeps_journal() {
    let dir =
        std::env::temp_dir().join(format!("od-xhci-input-{}-{}", std::process::id(), nonce()));
    fs::create_dir(&dir).unwrap();
    let image = dir.join("rom");
    let com1 = dir.join("com1");
    let phase = dir.join("phase");
    let paths: Vec<_> = (0..3).map(|i| dir.join(format!("disk{i}"))).collect();
    for path in &paths {
        fs::write(path, vec![0u8; 4096]).unwrap();
    }
    fs::write(&image, fixture_minor(&[0xeb, 0xfe], 20)).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_od-runner"))
        .arg("boot-firmware")
        .arg("--image")
        .arg(&image)
        .arg("--com1-out")
        .arg(&com1)
        .args([
            "--budget",
            "1100000",
            "--vcpus",
            "1",
            "--cpu-loop",
            "unified",
            "--guest",
            "windows",
            "--nvme-pci",
            "--xhci",
            "--xhci-keys-at",
            "1:e1+",
            "--xhci-keys-at",
            "20000001:e1-",
            "--phase-log",
        ])
        .arg(&phase)
        .arg("--disk")
        .arg(format!("{},ro", paths[0].display()))
        .arg("--disk")
        .arg(&paths[1])
        .arg("--disk")
        .arg(&paths[2])
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["exit"], "budget_exhausted", "{report}");
    assert_eq!(report["xhci"]["keys_total"], 2);
    assert_eq!(report["xhci"]["keys_injected"], 1);
    assert_eq!(report["xhci"]["keys_refused"], 0);
    assert_eq!(
        report["xhci"]["scheduled_input"]["guest_delivery"],
        "not_observed"
    );
    assert_eq!(
        report["xhci"]["scheduled_input"]["events"][0]["due_retired"],
        1
    );
    assert_eq!(
        report["xhci"]["scheduled_input"]["events"][0]["accepted"],
        true
    );
    assert!(
        report["xhci"]["scheduled_input"]["events"][0]["enqueued_retired"]
            .as_u64()
            .unwrap()
            >= 1
    );
    assert!(
        fs::read_to_string(&phase)
            .unwrap()
            .contains("\"event\":\"stop\"")
    );
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(not(feature = "s8-20-nvme-fixture"))]
#[test]
fn scheduled_xhci_is_unavailable_in_normal_build() {
    let out = Command::new(env!("CARGO_BIN_EXE_od-runner"))
        .args([
            "boot-firmware",
            "--image",
            "missing",
            "--com1-out",
            "unused",
            "--budget",
            "10",
            "--vcpus",
            "1",
            "--cpu-loop",
            "unified",
            "--guest",
            "windows",
            "--nvme-pci",
            "--disk",
            "one",
            "--xhci",
            "--xhci-keys-at",
            "1:e1+",
        ])
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(report["error"]["kind"], "arguments");
}

#[cfg(all(
    feature = "s8-20-nvme-fixture",
    target_os = "macos",
    target_arch = "aarch64"
))]
#[test]
fn parallel_candidate_reset_has_joined_boots_and_stop_only_com1_evidence() {
    let dir = std::env::temp_dir().join(format!("od-2p-reset-{}-{}", std::process::id(), nonce()));
    fs::create_dir(&dir).unwrap();
    let image = dir.join("rom");
    let com1 = dir.join("com1");
    let phase = dir.join("phase");
    let snapshot = dir.join("stop.json");
    let paths: Vec<_> = (0..3).map(|i| dir.join(format!("disk{i}"))).collect();
    for (i, path) in paths.iter().enumerate() {
        fs::write(path, vec![i as u8 + 1; 4096]).unwrap();
    }
    // Emit one COM1 byte, then request Reset through the ACPI PM register.
    let code = [
        0x66, 0xba, 0xf8, 0x03, 0xb0, b'A', 0xee, // emit COM1
        0xb9, 0x60, 0xea, 0x00, 0x00, // mov ecx,60000
        0xff, 0xc9, 0x75, 0xfc, // dec ecx; jnz loop
        0xb0, 6, 0x66, 0xba, 0x0c, 0x06, 0xee, 0xf4,
    ];
    fs::write(&image, fixture_minor(&code, 20)).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_od-runner"))
        .arg("boot-firmware")
        .arg("--image")
        .arg(&image)
        .arg("--com1-out")
        .arg(&com1)
        .args([
            "--budget",
            "150000",
            "--vcpus",
            "2",
            "--parallel",
            "--cpu-loop",
            "unified",
            "--guest",
            "windows",
            "--turbo-stats",
            "--nvme-pci",
            "--reset-restarts",
            "1",
            "--phase-log",
        ])
        .arg(&phase)
        .arg("--stop-snapshot")
        .arg(&snapshot)
        .arg("--disk")
        .arg(format!("{},ro", paths[0].display()))
        .arg("--disk")
        .arg(&paths[1])
        .arg("--disk")
        .arg(&paths[2])
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["status"], "reset_limit_exhausted", "{report}");
    assert_eq!(report["reset_restarts"], 1);
    assert_eq!(report["previous_boots"].as_array().unwrap().len(), 1);
    assert_eq!(report["stop_snapshot"]["written"], true);
    let events: Vec<Value> = fs::read_to_string(&phase)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(events.iter().filter(|e| e["event"] == "start").count(), 2);
    assert_eq!(
        events
            .iter()
            .filter(|e| e["event"] == "stop" && e["stop_reason"] == "Reset")
            .count(),
        2
    );
    assert!(
        events
            .iter()
            .all(|e| e["event"] != "first_com1_write" && e["event"] != "com1_marker")
    );
    assert_eq!(fs::read(&com1).unwrap(), b"AA");
    assert_eq!(
        events
            .iter()
            .filter(|e| e["event"] == "com1_observed_at_stop" && e["live_timestamp"] == false)
            .count(),
        2
    );
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.matches("vcpu 0:").count() >= 2 && stderr.matches("vcpu 1:").count() >= 2,
        "{stderr}"
    );
    let cpu0_blocks: Vec<u64> = stderr
        .lines()
        .filter(|line| line.contains("vcpu 0:"))
        .map(|line| {
            line.split("compiled_blocks: ")
                .nth(1)
                .unwrap()
                .split(',')
                .next()
                .unwrap()
                .parse()
                .unwrap()
        })
        .collect();
    assert_eq!(cpu0_blocks.len(), 2, "{stderr}");
    assert!(cpu0_blocks.iter().all(|count| *count > 0), "{stderr}");
    let cpu0_native_retired: Vec<u64> = stderr
        .lines()
        .filter(|line| line.contains("vcpu 0:"))
        .map(|line| {
            line.split("retired: ")
                .nth(1)
                .unwrap()
                .split(',')
                .next()
                .unwrap()
                .parse()
                .unwrap()
        })
        .collect();
    assert_eq!(cpu0_native_retired.len(), 2, "{stderr}");
    assert!(
        cpu0_native_retired.iter().all(|count| *count > 0),
        "{stderr}"
    );
    assert!(!stderr.contains("turbo: no engine"), "{stderr}");
    for (i, path) in paths.iter().enumerate() {
        assert_eq!(fs::read(path).unwrap(), vec![i as u8 + 1; 4096]);
    }
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(all(
    feature = "s8-20-nvme-fixture",
    target_os = "macos",
    target_arch = "aarch64"
))]
#[test]
fn parallel_candidate_shutdown_and_budget_never_restart() {
    for (tag, code, expected) in [
        (
            "shutdown",
            vec![0xb0, 0x34, 0x66, 0xba, 0x05, 0x06, 0xee, 0xf4],
            "Shutdown",
        ),
        ("budget", vec![0xeb, 0xfe], "budget_exhausted"),
    ] {
        let dir =
            std::env::temp_dir().join(format!("od-2p-{tag}-{}-{}", std::process::id(), nonce()));
        fs::create_dir(&dir).unwrap();
        let image = dir.join("rom");
        let com1 = dir.join("com1");
        let phase = dir.join("phase");
        let paths: Vec<_> = (0..3).map(|i| dir.join(format!("disk{i}"))).collect();
        for path in &paths {
            fs::write(path, vec![0u8; 4096]).unwrap();
        }
        fs::write(&image, fixture_minor(&code, 20)).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_od-runner"))
            .arg("boot-firmware")
            .arg("--image")
            .arg(&image)
            .arg("--com1-out")
            .arg(&com1)
            .args([
                "--budget",
                "100",
                "--vcpus",
                "2",
                "--parallel",
                "--cpu-loop",
                "unified",
                "--guest",
                "windows",
                "--no-turbo",
                "--nvme-pci",
                "--reset-restarts",
                "2",
                "--phase-log",
            ])
            .arg(&phase)
            .arg("--disk")
            .arg(format!("{},ro", paths[0].display()))
            .arg("--disk")
            .arg(&paths[1])
            .arg("--disk")
            .arg(&paths[2])
            .output()
            .unwrap();
        let report: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(report["reset_restarts"], 0, "{report}");
        if tag == "shutdown" {
            assert_eq!(report["stop_reason"], expected);
        } else {
            assert_eq!(report["exit"], expected);
        }
        let events: Vec<Value> = fs::read_to_string(&phase)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(events.iter().filter(|e| e["event"] == "start").count(), 1);
        assert_eq!(events.iter().filter(|e| e["event"] == "stop").count(), 1);
        fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(all(
    feature = "s8-20-nvme-fixture",
    target_os = "macos",
    target_arch = "aarch64"
))]
#[test]
fn parallel_candidate_phase_and_frame_observer_coexist_across_reset() {
    let dir = std::env::temp_dir().join(format!("od-2p-frame-{}-{}", std::process::id(), nonce()));
    fs::create_dir(&dir).unwrap();
    let image = dir.join("rom");
    let com1 = dir.join("com1");
    let phase = dir.join("phase");
    let frames = dir.join("frames");
    let paths: Vec<_> = (0..3).map(|i| dir.join(format!("disk{i}"))).collect();
    for path in &paths {
        fs::write(path, vec![0u8; 4096]).unwrap();
    }
    let mut code = vec![0x48, 0xbb];
    code.extend_from_slice(&od_machine::DISPLAY_REGISTERS_BASE.to_le_bytes());
    for (offset, value) in [(0x40, 4u32), (0x44, 4), (0x48, 1), (0x4c, 1)] {
        code.extend_from_slice(&[0xc7, 0x43, offset]);
        code.extend_from_slice(&value.to_le_bytes());
    }
    code.extend_from_slice(&[0x31, 0xc0, 0x89, 0x83, 0x80, 0, 0, 0]);
    code.extend_from_slice(&[0xb0, 6, 0x66, 0xba, 0x0c, 0x06, 0xee, 0xf4]);
    fs::write(&image, fixture_minor(&code, 20)).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_od-runner"))
        .arg("boot-firmware")
        .arg("--image")
        .arg(&image)
        .arg("--com1-out")
        .arg(&com1)
        .args([
            "--budget",
            "100",
            "--vcpus",
            "2",
            "--parallel",
            "--cpu-loop",
            "unified",
            "--guest",
            "windows",
            "--no-turbo",
            "--nvme-pci",
            "--reset-restarts",
            "1",
            "--phase-log",
        ])
        .arg(&phase)
        .args(["--framebuffer-every", "1", "--framebuffer-dir"])
        .arg(&frames)
        .args(["--framebuffer-max-files", "2", "--disk"])
        .arg(format!("{},ro", paths[0].display()))
        .arg("--disk")
        .arg(&paths[1])
        .arg("--disk")
        .arg(&paths[2])
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["status"], "reset_limit_exhausted", "{report}");
    assert_eq!(report["journal"]["framebuffer_dumps"]["files"], 2);
    let events: Vec<Value> = fs::read_to_string(&phase)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(events.iter().filter(|e| e["event"] == "start").count(), 2);
    assert_eq!(events.iter().filter(|e| e["event"] == "stop").count(), 2);
    assert_eq!(fs::read_dir(frames).unwrap().count(), 2);
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(all(
    feature = "s8-20-nvme-fixture",
    target_os = "macos",
    target_arch = "aarch64"
))]
#[test]
fn parallel_candidate_phase_only_works_and_non_candidate_is_refused() {
    let dir = std::env::temp_dir().join(format!("od-2p-phase-{}-{}", std::process::id(), nonce()));
    fs::create_dir(&dir).unwrap();
    let image = dir.join("rom");
    let com1 = dir.join("com1");
    let phase = dir.join("phase");
    let paths: Vec<_> = (0..3).map(|i| dir.join(format!("disk{i}"))).collect();
    for path in &paths {
        fs::write(path, vec![0u8; 4096]).unwrap();
    }
    fs::write(
        &image,
        fixture_minor(&[0xb0, 0x34, 0x66, 0xba, 0x05, 0x06, 0xee, 0xf4], 20),
    )
    .unwrap();
    let invoke = |count: usize| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_od-runner"));
        cmd.arg("boot-firmware")
            .arg("--image")
            .arg(&image)
            .arg("--com1-out")
            .arg(&com1)
            .args([
                "--budget",
                "100",
                "--vcpus",
                "2",
                "--parallel",
                "--cpu-loop",
                "unified",
                "--guest",
                "windows",
                "--no-turbo",
                "--nvme-pci",
                "--phase-log",
            ])
            .arg(&phase);
        for path in paths.iter().take(count) {
            cmd.arg("--disk").arg(path);
        }
        cmd.output().unwrap()
    };
    let refused = invoke(2);
    assert_eq!(refused.status.code(), Some(3));
    assert!(!phase.exists());
    let out = invoke(3);
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["stop_reason"], "Shutdown", "{report}");
    let events: Vec<Value> = fs::read_to_string(&phase)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(events.first().unwrap()["event"], "start");
    assert_eq!(events.last().unwrap()["event"], "stop");
    assert_eq!(events.last().unwrap()["stop_reason"], "Shutdown");
    fs::remove_dir_all(dir).unwrap();
}
