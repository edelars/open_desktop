//! The input limits (E9 of the plan): the rules of the Python pipeline and `od8prep.cmd`.

mod common;

use common::TempDir;
use od_install::limits::{
    DiskRole, DiskSizes, GIB, InstallFiles, LimitError, TargetCondition, check_install_disk_sizes,
    check_install_files, check_target_request,
};
use std::fs::{self, File};
use std::path::Path;

fn sized(path: &Path, bytes: u64) {
    File::create(path).unwrap().set_len(bytes).unwrap();
}

#[test]
fn the_target_is_at_least_64_gib_and_below_the_diskpart_tb_threshold() {
    assert!(check_target_request(64).is_ok());
    assert!(check_target_request(1023).is_ok());
    for gib in [0, 1, 63, 1024, 4096] {
        assert!(matches!(
            check_target_request(gib),
            Err(LimitError::TargetSizeRequest { gib: g }) if g == gib
        ));
    }
}

#[test]
fn the_target_is_exactly_n_gib_and_the_others_are_below_32_gib() {
    let ok = DiskSizes {
        media: 9 * GIB,
        target: 64 * GIB,
        payload: 100 << 20,
    };
    assert!(check_install_disk_sizes(ok, 64).is_ok());
    assert!(
        check_install_disk_sizes(
            DiskSizes {
                target: 128 * GIB,
                ..ok
            },
            128
        )
        .is_ok()
    );
    for target in [64 * GIB - 1, 64 * GIB + 1, 65 * GIB] {
        assert!(matches!(
            check_install_disk_sizes(DiskSizes { target, ..ok }, 64),
            Err(LimitError::TargetSizeMismatch {
                expected_gib: 64,
                ..
            })
        ));
    }
    assert!(matches!(
        check_install_disk_sizes(
            DiskSizes {
                media: 32 * GIB,
                ..ok
            },
            64
        ),
        Err(LimitError::DiskTooLarge {
            role: DiskRole::InstallMedia,
            ..
        })
    ));
    assert!(
        check_install_disk_sizes(
            DiskSizes {
                media: 32 * GIB - 1,
                ..ok
            },
            64
        )
        .is_ok()
    );
    assert!(matches!(
        check_install_disk_sizes(
            DiskSizes {
                payload: 40 * GIB,
                ..ok
            },
            64
        ),
        Err(LimitError::DiskTooLarge {
            role: DiskRole::Payload,
            ..
        })
    ));
    // Below the product minimum even when the file matches.
    assert!(matches!(
        check_install_disk_sizes(
            DiskSizes {
                target: 32 * GIB,
                ..ok
            },
            32
        ),
        Err(LimitError::TargetSizeRequest { gib: 32 })
    ));
}

#[test]
fn files_are_checked_for_sizes_identity_commas_and_a_blank_target() {
    let dir = TempDir::new("limits");
    let media = dir.join("media.raw");
    let target = dir.join("target.raw");
    let payload = dir.join("payload.raw");
    sized(&media, 1 << 20);
    sized(&target, 64 * GIB);
    sized(&payload, 1 << 20);
    let nvram = dir.join("nvram.bin");
    sized(&nvram, 4096);
    let files = InstallFiles {
        media: &media,
        target: &target,
        payload: &payload,
        nvram: &nvram,
    };

    assert!(check_install_files(&files, 64, TargetCondition::Pristine).is_ok());

    // Written to: no longer pristine, still a valid existing target.
    fs::OpenOptions::new().write(true).open(&target).unwrap();
    use std::io::{Seek, Write};
    let mut handle = fs::OpenOptions::new().write(true).open(&target).unwrap();
    handle.seek(std::io::SeekFrom::Start(4096)).unwrap();
    handle.write_all(&[1; 8192]).unwrap();
    handle.sync_all().unwrap();
    assert!(matches!(
        check_install_files(&files, 64, TargetCondition::Pristine),
        Err(LimitError::TargetNotPristine)
    ));
    assert!(check_install_files(&files, 64, TargetCondition::Existing).is_ok());

    // The same file in two roles (here through a symbolic link).
    let link = dir.join("link.raw");
    std::os::unix::fs::symlink(&payload, &link).unwrap();
    let shared = InstallFiles {
        media: &link,
        target: &target,
        payload: &payload,
        nvram: &nvram,
    };
    assert!(matches!(
        check_install_files(&shared, 64, TargetCondition::Existing),
        Err(LimitError::SharedFile {
            first: DiskRole::InstallMedia,
            second: DiskRole::Payload
        })
    ));

    assert!(matches!(
        check_install_files(&files, 128, TargetCondition::Existing),
        Err(LimitError::TargetSizeMismatch {
            expected_gib: 128,
            ..
        })
    ));

    let comma = dir.join("a,b.raw");
    sized(&comma, 1 << 20);
    let with_comma = InstallFiles {
        media: &comma,
        target: &target,
        payload: &payload,
        nvram: &nvram,
    };
    assert!(matches!(
        check_install_files(&with_comma, 64, TargetCondition::Existing),
        Err(LimitError::PathHasComma(DiskRole::InstallMedia))
    ));

    let missing = dir.join("none.raw");
    let absent = InstallFiles {
        media: &media,
        target: &missing,
        payload: &payload,
        nvram: &nvram,
    };
    assert!(matches!(
        check_install_files(&absent, 64, TargetCondition::Existing),
        Err(LimitError::Io {
            role: DiskRole::Target,
            ..
        })
    ));
}

#[test]
fn the_files_must_be_ordinary_single_link_absolute_and_not_the_nvram() {
    let dir = TempDir::new("limits-kinds");
    let media = dir.join("media.raw");
    let target = dir.join("target.raw");
    let payload = dir.join("payload.raw");
    let nvram = dir.join("nvram.bin");
    sized(&media, 1 << 20);
    sized(&target, 64 * GIB);
    sized(&payload, 1 << 20);
    sized(&nvram, 4096);
    let check = |media: &Path, nvram: &Path| {
        check_install_files(
            &InstallFiles {
                media,
                target: &target,
                payload: &payload,
                nvram,
            },
            64,
            TargetCondition::Existing,
        )
    };
    assert!(check(&media, &nvram).is_ok());

    // A directory in the role of a disk or of the NVRAM.
    assert!(matches!(
        check(dir.path(), &nvram),
        Err(LimitError::NotRegularFile(DiskRole::InstallMedia))
    ));
    assert!(matches!(
        check(&media, dir.path()),
        Err(LimitError::NotRegularFile(DiskRole::Nvram))
    ));

    // A second hard link to a disk or to the NVRAM.
    let alias = dir.join("alias");
    fs::hard_link(&media, &alias).unwrap();
    assert!(matches!(
        check(&media, &nvram),
        Err(LimitError::MultipleLinks(DiskRole::InstallMedia))
    ));
    fs::remove_file(&alias).unwrap();
    fs::hard_link(&nvram, &alias).unwrap();
    assert!(matches!(
        check(&media, &nvram),
        Err(LimitError::MultipleLinks(DiskRole::Nvram))
    ));
    fs::remove_file(&alias).unwrap();

    // The NVRAM is not a disk, even by a link.
    let link = dir.join("nvram-link");
    std::os::unix::fs::symlink(&payload, &link).unwrap();
    assert!(matches!(
        check(&media, &link),
        Err(LimitError::SharedFile {
            first: DiskRole::Payload,
            second: DiskRole::Nvram
        })
    ));

    // Relative paths are refused before anything is looked at.
    assert!(matches!(
        check(Path::new("media.raw"), &nvram),
        Err(LimitError::RelativePath(DiskRole::InstallMedia))
    ));
    assert!(matches!(
        check(&media, Path::new("nvram.bin")),
        Err(LimitError::RelativePath(DiskRole::Nvram))
    ));
}
