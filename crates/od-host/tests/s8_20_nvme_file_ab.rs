//! Host-only file-backed S8-20 traversal experiment. Never enabled by default.
#![cfg(unix)]

use od_host::persistent_nvme::{PersistentNvmeBackend, ReadOnlyNvmeBackend};
use od_machine::{NvmeBackend, two_nvme_trial};
use std::path::PathBuf;
use std::time::Duration;

fn pattern(i: usize, commands: u32) -> Vec<u8> {
    (0..commands as usize * 4096)
        .map(|n| {
            let offset = n % 4096;
            if offset < 4 {
                (((n / 4096) as u32 >> (offset * 8)) as u8) ^ (i as u8 * 71)
            } else {
                ((n * 17 + (n / 4096) * 31 + i * 71) & 255) as u8
            }
        })
        .collect()
}

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../work/stage8");
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join(format!(
            "s8-20-file-ab-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

fn trial(scalar: bool, commands: u32, writes: [bool; 2]) -> Duration {
    let scratch = Scratch::new();
    let paths: [PathBuf; 2] = std::array::from_fn(|i| scratch.0.join(format!("disk-{i}.raw")));
    for i in 0..2 {
        let contents = if writes[i] {
            vec![0; commands as usize * 4096]
        } else {
            pattern(i, commands)
        };
        std::fs::write(&paths[i], contents).unwrap();
    }
    let backends: [Box<dyn NvmeBackend + Send>; 2] = std::array::from_fn(|i| {
        if writes[i] {
            Box::new(PersistentNvmeBackend::open(&paths[i]).unwrap()) as Box<dyn NvmeBackend + Send>
        } else {
            Box::new(ReadOnlyNvmeBackend::open(&paths[i]).unwrap())
        }
    });
    let elapsed = two_nvme_trial(scalar, commands, backends, writes);
    for i in 0..2 {
        assert_eq!(std::fs::read(&paths[i]).unwrap(), pattern(i, commands));
    }
    elapsed
}

#[test]
fn file_backed_correctness() {
    for scalar in [false, true] {
        trial(scalar, 8, [true, true]);
        trial(scalar, 8, [false, true]);
    }
}

#[test]
#[ignore = "release benchmark requires actual process UID 501 and nice -5"]
fn file_backed_ab_benchmark() {
    assert!(!cfg!(debug_assertions), "release build required");
    let pid = std::process::id();
    let output = std::process::Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "uid=", "-o", "nice="])
        .output()
        .unwrap();
    assert!(output.status.success());
    let fields = String::from_utf8(output.stdout).unwrap();
    let values: Vec<i32> = fields
        .split_whitespace()
        .map(|v| v.parse().unwrap())
        .collect();
    assert_eq!(
        values,
        [501, -5],
        "benchmark PID {pid} must have UID 501 and NI -5"
    );
    const COMMANDS: u32 = 256;
    println!(
        "pid={pid} uid=501 nice=-5; two persistent RW controllers, {COMMANDS} durable 4KiB writes each"
    );
    for scalar in [false, true] {
        trial(scalar, COMMANDS, [true, true]);
    }
    for pair in 0..7 {
        let order = if pair % 2 == 0 {
            [false, true]
        } else {
            [true, false]
        };
        for scalar in order {
            let elapsed = trial(scalar, COMMANDS, [true, true]);
            println!(
                "pair={pair} variant={} elapsed_ns={} correctness=pass",
                if scalar { "B" } else { "A" },
                elapsed.as_nanos()
            );
        }
    }
}
