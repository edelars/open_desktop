//! The finish check of a manual installation, and the check before a retry,
//! on synthetic disks (no Windows).

mod common;

use common::{Bytes, NONCE, OTHER_NONCE, TempDir, nonce, payload_like_disk};
use od_install::finish::{
    FinishCheck, FinishError, check_manual_install_disk, check_manual_install_target,
};
use od_install::retry::{RetryDecision, decide_retry};
use od_install::state::{Edition, InstallState, IsoIdentity};
use od_storage::install_media::{AddedFile, InstallMedia};
use od_storage::io::CheckedStorage;
use std::fs::{File, OpenOptions};
use std::path::Path;

const ESP: [u8; 16] = [
    0x28, 0x73, 0x2a, 0xc1, 0x1f, 0xf8, 0xd2, 0x11, 0xba, 0x4b, 0x00, 0xa0, 0xc9, 0x3e, 0xc9, 0x3b,
];
const RESERVED: [u8; 16] = [
    0x16, 0xe3, 0xc9, 0xe3, 0x5c, 0x0b, 0xb8, 0x4d, 0x81, 0x7d, 0xf9, 0x2d, 0xf0, 0x02, 0x15, 0xae,
];
const BASIC_DATA: [u8; 16] = [
    0xa2, 0xa0, 0xd0, 0xeb, 0xe5, 0xb9, 0x33, 0x44, 0x87, 0xc0, 0x68, 0xb6, 0xb7, 0x26, 0x99, 0xc7,
];
const BOOT_MANAGER: &str = "EFI/Microsoft/Boot/bootmgfw.efi";
const BCD: &str = "EFI/Microsoft/Boot/BCD";

/// CRC-32 (IEEE), as the GPT uses it.
fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for byte in data {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn fix_crcs(disk: &mut [u8]) {
    let count = u32::from_le_bytes(disk[512 + 80..512 + 84].try_into().unwrap()) as usize;
    let table = crc32(&disk[1024..1024 + count * 128]);
    disk[512 + 88..512 + 92].copy_from_slice(&table.to_le_bytes());
    disk[512 + 16..512 + 20].fill(0);
    let header = crc32(&disk[512..512 + 92]);
    disk[512 + 16..512 + 20].copy_from_slice(&header.to_le_bytes());
}

/// A disk whose volume holds `paths` (each with the same five bytes), made
/// the **second** partition behind a reserved one, with `volume_type`.
fn windows_like(paths: &[&str], volume_type: [u8; 16]) -> Vec<u8> {
    let source = CheckedStorage::new(Bytes(b"hello".to_vec())).unwrap();
    let files: Vec<AddedFile<'_>> = paths
        .iter()
        .map(|path| AddedFile {
            path,
            source_offset: 0,
            length: 5,
        })
        .collect();
    let plan = InstallMedia::payload_disk(&source, "SYSTEM", 1 << 20, &files).unwrap();
    let dir = TempDir::new("finish-build");
    let path = dir.join("disk.raw");
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)
        .unwrap();
    let mut destination = CheckedStorage::new(common::DiskFile(file)).unwrap();
    plan.write_and_verify(&source, &mut destination, 7).unwrap();
    let mut disk = std::fs::read(&path).unwrap();
    let volume: [u8; 128] = disk[1024..1152].try_into().unwrap();
    disk[1024..1152].fill(0);
    disk[1024..1040].copy_from_slice(&RESERVED);
    disk[1024 + 16..1024 + 32].fill(0x11);
    disk[1024 + 32..1024 + 40].copy_from_slice(&64u64.to_le_bytes());
    disk[1024 + 40..1024 + 48].copy_from_slice(&2047u64.to_le_bytes());
    disk[1152..1280].copy_from_slice(&volume);
    disk[1152..1168].copy_from_slice(&volume_type);
    fix_crcs(&mut disk);
    disk
}

fn check(disk: &[u8]) -> Result<(), FinishError> {
    let source = CheckedStorage::new(Bytes(disk.to_vec())).unwrap();
    check_manual_install_disk(&source, disk.len() as u64)
}

fn failed_check(disk: &[u8]) -> FinishCheck {
    match check(disk) {
        Err(FinishError::Incomplete(check)) => check,
        other => panic!("expected a failed check, got {other:?}"),
    }
}

#[test]
fn a_disk_with_the_boot_files_passes_and_the_files_are_matched_ignoring_case() {
    assert!(check(&windows_like(&[BOOT_MANAGER, BCD], ESP)).is_ok());
    // FAT names are case-insensitive: an installed disk may spell them any way.
    assert!(
        check(&windows_like(
            &["EFI/Microsoft/Boot/BOOTMGFW.EFI", "EFI/Microsoft/Boot/bcd"],
            ESP
        ))
        .is_ok()
    );
    // Other files around them do not matter.
    assert!(
        check(&windows_like(
            &[
                BOOT_MANAGER,
                BCD,
                "EFI/Boot/bootx64.efi",
                "EFI/Microsoft/Boot/memtest.efi"
            ],
            ESP
        ))
        .is_ok()
    );
}

#[test]
fn each_failed_check_has_its_number_in_the_documented_order() {
    // 1: no GPT at all, a damaged GPT.
    let good = windows_like(&[BOOT_MANAGER, BCD], ESP);
    assert_eq!(failed_check(&vec![0; good.len()]), FinishCheck::Gpt);
    let mut damaged = good.clone();
    damaged[512 + 40] ^= 1;
    assert_eq!(failed_check(&damaged), FinishCheck::Gpt);
    // 2: partitions, but none is an ESP.
    assert_eq!(
        failed_check(&windows_like(&[BOOT_MANAGER, BCD], BASIC_DATA)),
        FinishCheck::EspMissing
    );
    // 3: the ESP is not a readable FAT32 volume.
    let mut not_fat = good.clone();
    not_fat[2048 * 512 + 510] = 0;
    assert_eq!(failed_check(&not_fat), FinishCheck::EspNotFat);
    // 4 and 5: the files.
    assert_eq!(
        failed_check(&windows_like(&[BCD], ESP)),
        FinishCheck::BootManager
    );
    assert_eq!(
        failed_check(&windows_like(&[BOOT_MANAGER], ESP)),
        FinishCheck::BootConfiguration
    );
    // Neither: the earlier check (4) is the answer. A file somewhere else does not count.
    assert_eq!(
        failed_check(&windows_like(&["EFI/Boot/bootmgfw.efi", "BCD"], ESP)),
        FinishCheck::BootManager
    );
    let numbers: Vec<_> = FinishCheck::ALL.iter().map(|c| c.aux0()).collect();
    assert_eq!(numbers, [1, 2, 3, 4, 5]);
    let names: Vec<_> = FinishCheck::ALL.iter().map(|c| c.as_str()).collect();
    assert_eq!(
        names,
        [
            "no_gpt",
            "no_esp",
            "esp_unreadable",
            "no_bootmgfw",
            "no_bcd"
        ]
    );
}

#[test]
fn the_check_on_a_file_is_read_only_and_a_missing_file_is_unreadable_not_incomplete() {
    let dir = TempDir::new("finish-file");
    let path = dir.join("system.raw");
    let disk = windows_like(&[BOOT_MANAGER, BCD], ESP);
    std::fs::write(&path, &disk).unwrap();
    let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
    check_manual_install_target(&path).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), disk, "nothing was written");
    assert_eq!(
        std::fs::metadata(&path).unwrap().modified().unwrap(),
        modified
    );

    assert!(matches!(
        check_manual_install_target(&dir.join("absent.raw")),
        Err(FinishError::Unreadable(_))
    ));
    assert!(matches!(
        check_manual_install_target(dir.path()),
        Err(FinishError::Unreadable(_))
    ));
    // A blank disk (what Setup has not touched) is an incomplete installation.
    let blank = dir.join("blank.raw");
    File::create(&blank).unwrap().set_len(1 << 20).unwrap();
    assert!(matches!(
        check_manual_install_target(&blank),
        Err(FinishError::Incomplete(FinishCheck::Gpt))
    ));
    // A disk that ends in the middle of a sector cannot be a GPT disk.
    let odd = dir.join("odd.raw");
    std::fs::write(&odd, &disk[..disk.len() - 1]).unwrap();
    assert!(matches!(
        check_manual_install_target(&odd),
        Err(FinishError::Incomplete(FinishCheck::Gpt))
    ));
}

fn iso() -> IsoIdentity {
    IsoIdentity {
        sha256: "ab".repeat(32),
        size_bytes: 1,
    }
}

fn unattended_state() -> InstallState {
    InstallState::prepared(
        nonce(NONCE),
        iso(),
        Edition {
            index: 1,
            name: "Windows 11 Home".to_owned(),
        },
        1,
    )
    .unwrap()
}

fn marker_lines(nonce_text: &str) -> Vec<u8> {
    // `firstlogon ok`, then `shutdown ok` with the hash of the bytes before it.
    use sha2::{Digest, Sha256};
    let first = format!("OD8 {nonce_text} firstlogon ok {}\n", "0".repeat(64));
    let hash: String = Sha256::digest(first.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("{first}OD8 {nonce_text} shutdown ok {hash}\n").into_bytes()
}

fn retry(state: &InstallState, payload: &Path) -> RetryDecision {
    decide_retry(state, payload, None)
}

#[test]
fn a_finished_installation_is_not_retried_and_nothing_else_stops_a_retry() {
    let dir = TempDir::new("retry");
    let state = unattended_state();

    let done = dir.join("done.raw");
    payload_like_disk(&done, NONCE, &marker_lines(NONCE));
    assert_eq!(retry(&state, &done), RetryDecision::InstalledNoRetry);

    // No markers yet, markers of another run, a damaged hash: nothing proves it.
    let pending = dir.join("pending.raw");
    payload_like_disk(&pending, NONCE, b"");
    assert_eq!(retry(&state, &pending), RetryDecision::RetryAllowed);
    let foreign = dir.join("foreign.raw");
    payload_like_disk(&foreign, OTHER_NONCE, &marker_lines(OTHER_NONCE));
    assert_eq!(retry(&state, &foreign), RetryDecision::RetryAllowed);
    let mut forged = marker_lines(NONCE);
    let last = forged.len() - 2;
    forged[last] = if forged[last] == b'0' { b'1' } else { b'0' };
    let wrong = dir.join("wrong.raw");
    payload_like_disk(&wrong, NONCE, &forged);
    assert_eq!(retry(&state, &wrong), RetryDecision::RetryAllowed);
    // No payload disk, or one that is not a disk.
    assert_eq!(
        retry(&state, &dir.join("absent.raw")),
        RetryDecision::RetryAllowed
    );
    std::fs::write(dir.join("junk.raw"), b"not a disk").unwrap();
    assert_eq!(
        retry(&state, &dir.join("junk.raw")),
        RetryDecision::RetryAllowed
    );

    // A manual installation has no payload disk: its "start over" is the user's call.
    let manual = InstallState::prepared_manual(iso(), 1).unwrap();
    assert_eq!(retry(&manual, &done), RetryDecision::RetryAllowed);
}
