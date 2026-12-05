//! The Rust generator must give, byte for byte, the `Autounattend.xml` of
//! `tools/build/make_windows_unattend.py` for the parameters that script has.
//! The golden files were produced by that script before the port
//! (`tests/data/unattend_golden_gen.py` holds the case table; keep it in step).

mod common;

use od_install::Password;
use od_install::unattend::{
    AnswerFileParams, Autologon, BootTask, DeviceEncryption, ProductKey, UnattendError,
    build_answer_file,
};

fn golden(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/tests/data/unattend_golden/{name}.xml",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&path).unwrap_or_else(|error| panic!("{path}: {error}"))
}

fn params(password: &str) -> AnswerFileParams {
    let mut params = AnswerFileParams::new(Password::new(password.to_owned()).unwrap());
    // The Python generator writes LogonCount=1 and registers the boot task.
    params.autologon = Autologon::Once;
    params.boot_task = BootTask::Register;
    // And its DiskID default is 0; the product's is the target's place, 1.
    params.disk_id = 0;
    params
}

fn assert_golden(name: &str, params: &AnswerFileParams) {
    let generated = build_answer_file(params).unwrap();
    let expected = golden(name);
    assert_eq!(
        String::from_utf8_lossy(generated.as_bytes()),
        String::from_utf8_lossy(&expected),
        "{name}: text differs"
    );
    assert_eq!(generated.as_bytes(), &expected[..], "{name}: bytes differ");
}

#[test]
fn defaults() {
    assert_golden("default", &params("OpenDesktop-test-1"));
}

#[test]
fn product_key_other_user_and_disk() {
    let mut p = params("s3cret pass");
    p.user = "admin_2".to_owned();
    p.disk_id = 1;
    p.product_key = Some(ProductKey::new("AAAAA-BBBBB-CCCCC-DDDDD-EEEEE").unwrap());
    assert_golden("product_key", &p);
}

#[test]
fn compact_os_disabled_size_index_and_no_encryption_guard() {
    let mut p = params("x");
    p.compact_os_disabled = true;
    p.disk_size_gib = 128;
    p.image_index = 1;
    p.disk_id = 2;
    p.device_encryption = DeviceEncryption::Allow;
    assert_golden("compact_disable", &p);
}

#[test]
fn xml_special_characters_and_non_ascii_password_and_image_path() {
    let mut p = params("p<a>&\"x'y\u{fc}\u{2713}\u{1F600}");
    p.image_path = Some("sources\\install.swm".to_owned());
    assert_golden("special_chars", &p);
}

#[test]
fn no_boot_task_adds_the_switch_exactly_as_python_does() {
    let mut p = params("OpenDesktop-test-1");
    p.boot_task = BootTask::None;
    assert_golden("boot_task_none", &p);
    // It is the default file plus ` -NoBootTask`, nothing else.
    let default = String::from_utf8(golden("default")).unwrap();
    let none = String::from_utf8(golden("boot_task_none")).unwrap();
    assert_eq!(
        none,
        default.replace("DriveLetter);exit", "DriveLetter) -NoBootTask;exit")
    );
}

/// What the permanent logon's first command is, character for character.
const KEEP_AUTOLOGON: &str = "$k='HKLM:\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Winlogon';\
Remove-ItemProperty -LiteralPath $k -Name AutoLogonCount -ErrorAction SilentlyContinue;\
Set-ItemProperty -LiteralPath $k -Name AutoAdminLogon -Value '1' -Type String;";

#[test]
fn permanent_autologon_keeps_the_count_element_and_removes_the_registry_count() {
    let mut p = params("OpenDesktop-test-1");
    p.autologon = Autologon::Permanent;
    p.boot_task = BootTask::Register;
    let xml = String::from_utf8(build_answer_file(&p).unwrap().as_bytes().to_vec()).unwrap();
    // The schema requires LogonCount with AutoLogon: a large reserve.
    assert!(xml.contains(
        "<Enabled>true</Enabled>\n        <LogonCount>999</LogonCount>\n        <Username>od8</Username>"
    ));
    assert!(xml.contains(&format!(
        "<CommandLine>powershell.exe -NoProfile -ExecutionPolicy Bypass -Command \"{KEEP_AUTOLOGON}$v=$null;"
    )));
    assert!(xml.contains("<Description>Keep AutoLogon and run firstlogon.ps1</Description>"));
    // No reg.exe (its delete fails on a missing value), and no extra copy of
    // the credentials in the registry.
    for forbidden in ["reg.exe", "DefaultPassword", "DefaultUserName", "REG_DWORD"] {
        assert!(!xml.contains(forbidden), "{forbidden}");
    }
    // The count reset of the one-logon mode is gone, the rest is the same.
    let once = String::from_utf8(golden("default")).unwrap();
    let strip = |text: &str| {
        text.lines()
            .filter(|line| !line.contains("LogonCount") && !line.contains("<CommandLine>"))
            .filter(|line| !line.contains("<Description>"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert_eq!(strip(&xml), strip(&once));
    // The one-logon mode is the golden file, byte for byte.
    assert_golden("default", &params("OpenDesktop-test-1"));
    // The command still waits for the payload and runs the script after the logon setup.
    assert!(
        xml.contains("-File ('{0}:\\OD8\\firstlogon.ps1' -f $v.DriveLetter);exit $LASTEXITCODE")
    );
}

#[test]
fn the_products_defaults_are_the_permanent_logon_target_disk_one_and_no_boot_task() {
    let fresh = AnswerFileParams::new(Password::new("x".to_owned()).unwrap());
    assert_eq!(fresh.autologon, Autologon::Permanent);
    assert_eq!(fresh.boot_task, BootTask::None);
    assert_eq!(fresh.disk_id, 1);
    let xml = String::from_utf8(build_answer_file(&fresh).unwrap().as_bytes().to_vec()).unwrap();
    assert!(xml.contains("<DiskID>1</DiskID>"));
    assert!(xml.contains("DriveLetter) -NoBootTask;exit"));
    assert!(xml.contains("<LogonCount>999</LogonCount>"));
}

#[test]
fn the_same_parameters_give_the_same_bytes_and_hash() {
    let first = build_answer_file(&params("same")).unwrap();
    let second = build_answer_file(&params("same")).unwrap();
    assert_eq!(first.as_bytes(), second.as_bytes());
    assert_eq!(first.sha256_hex().len(), 64);
}

#[test]
fn invalid_parameters_are_refused_with_typed_errors() {
    let refused = |change: &dyn Fn(&mut AnswerFileParams)| {
        let mut p = params("x");
        change(&mut p);
        build_answer_file(&p).err()
    };
    assert_eq!(refused(&|p| p.disk_id = 32), Some(UnattendError::DiskId));
    assert_eq!(
        refused(&|p| p.disk_size_gib = 0),
        Some(UnattendError::DiskSize)
    );
    assert_eq!(
        refused(&|p| p.disk_size_gib = 1024),
        Some(UnattendError::DiskSize)
    );
    assert_eq!(
        refused(&|p| p.image_index = 0),
        Some(UnattendError::ImageIndex)
    );
    assert_eq!(
        refused(&|p| p.image_index = 100),
        Some(UnattendError::ImageIndex)
    );
    assert_eq!(
        refused(&|p| p.user = String::new()),
        Some(UnattendError::User)
    );
    assert_eq!(
        refused(&|p| p.user = "a".repeat(21)),
        Some(UnattendError::User)
    );
    assert_eq!(
        refused(&|p| p.user = "bad name".to_owned()),
        Some(UnattendError::User)
    );
    assert_eq!(
        refused(&|p| p.image_path = Some("a\"b".to_owned())),
        Some(UnattendError::ImagePath)
    );
    assert_eq!(
        refused(&|p| p.image_path = Some(String::new())),
        Some(UnattendError::ImagePath)
    );
    assert!(refused(&|p| p.user = "a".repeat(20)).is_none());
    assert!(refused(&|p| p.user = "Az09_-".to_owned()).is_none());
    for key in [
        "",
        "AAAAA-BBBBB-CCCCC-DDDDD",
        "aaaaa-bbbbb-ccccc-ddddd-eeeee",
        "AAAAA-BBBBB-CCCCC-DDDDD-EEEEEE",
    ] {
        assert!(ProductKey::new(key).is_err(), "{key:?}");
    }
}

#[test]
fn errors_and_debug_output_never_contain_the_password_or_key() {
    let secret = "very-secret-value";
    let p = params(secret);
    let xml = build_answer_file(&p).unwrap();
    assert!(String::from_utf8_lossy(xml.as_bytes()).contains(secret));
    let key = ProductKey::new("AAAAA-BBBBB-CCCCC-DDDDD-EEEEE").unwrap();
    assert!(!format!("{key:?}").contains("AAAAA"));
    let mut bad = params(secret);
    bad.disk_id = 99;
    let message = build_answer_file(&bad).err().unwrap().to_string();
    assert!(!message.contains(secret));
}

#[test]
fn the_user_name_is_ascii_and_not_a_built_in_account() {
    let refused = |user: &str| {
        let mut p = params("x");
        p.user = user.to_owned();
        build_answer_file(&p).err()
    };
    // `char::is_alphanumeric` accepts these; the Python generator and Windows do not.
    for user in [
        "a\u{93e}", "\u{e9}", "\u{4e2d}", "a b", "a.b", "a\n", "a\u{0}", "\u{ff21}",
    ] {
        assert_eq!(refused(user), Some(UnattendError::User), "{user:?}");
    }
    // The built-in accounts, in any letter case.
    for user in [
        "Administrator",
        "administrator",
        "ADMINISTRATOR",
        "Guest",
        "gUEST",
        "DefaultAccount",
        "defaultaccount",
        "WDAGUtilityAccount",
        "wdagutilityaccount",
    ] {
        assert_eq!(refused(user), Some(UnattendError::UserReserved), "{user}");
    }
    // Names that only start with one are fine.
    for user in ["Guest1", "Administrators", "od8", "A"] {
        assert_eq!(refused(user), None, "{user}");
    }
}

#[test]
fn the_password_limit_is_enforced_before_any_xml_is_built() {
    use od_install::secret::PasswordError;
    assert!(Password::new("p".repeat(127)).is_ok());
    assert_eq!(
        Password::new("p".repeat(128)).err(),
        Some(PasswordError::TooLong)
    );
    // The 127-character password of ampersands makes a valid file.
    let mut p = AnswerFileParams::new(Password::new("&".repeat(127)).unwrap());
    p.image_path = Some("x".repeat(3000));
    let xml = build_answer_file(&p).unwrap();
    assert!(String::from_utf8_lossy(xml.as_bytes()).contains(&"&amp;".repeat(127)));
}

fn write_disk<B: od_storage::io::StorageBackend>(
    media: &od_storage::install_media::InstallMedia,
    source: &od_storage::io::CheckedStorage<B>,
) -> Vec<u8> {
    let dir = common::TempDir::new("answer-media");
    let path = dir.join("media.raw");
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)
        .unwrap();
    let mut destination = od_storage::io::CheckedStorage::new(common::DiskFile(file)).unwrap();
    media.write_and_verify(source, &mut destination, 7).unwrap();
    std::fs::read(&path).unwrap()
}

#[test]
fn the_answer_file_goes_onto_a_medium_without_a_copy() {
    use od_storage::install_media::{AddedFile, CompositeSource, InstallMedia, list_disk};
    use od_storage::io::CheckedStorage;
    let answer = build_answer_file(&AnswerFileParams::new(
        Password::new("OpenDesktop-test-1".to_owned()).unwrap(),
    ))
    .unwrap();
    let length = answer.as_bytes().len() as u64;
    let files = [AddedFile {
        path: "sources/Autounattend.xml",
        source_offset: 0,
        length,
    }];
    // As the one source of a disk ...
    let source = CheckedStorage::new(answer.as_source()).unwrap();
    let alone = InstallMedia::payload_disk(&source, "OD8PAYLOAD", 1 << 20, &files).unwrap();
    // ... and as a borrowed piece of a composite source behind other bytes.
    let mut composite = CompositeSource::<od_install::AnswerFileSource<'_>>::new();
    composite.push_bytes(b"leading bytes".to_vec());
    let offset = composite.push_slice(answer.as_bytes());
    let composite = CheckedStorage::new(composite).unwrap();
    let shifted = [AddedFile {
        path: "sources/Autounattend.xml",
        source_offset: offset,
        length,
    }];
    let behind = InstallMedia::payload_disk(&composite, "OD8PAYLOAD", 1 << 20, &shifted).unwrap();
    assert_eq!(alone.disk_bytes(), behind.disk_bytes());

    let disk = write_disk(&alone, &source);
    assert!(
        disk == write_disk(&behind, &composite),
        "same disk either way"
    );
    let disk_length = disk.len() as u64;
    let listing_source = CheckedStorage::new(common::Bytes(disk)).unwrap();
    let listing = list_disk(&listing_source, disk_length).unwrap();
    let file = listing
        .files
        .iter()
        .find(|file| file.path == "sources/Autounattend.xml")
        .expect("the answer file is on the medium");
    assert_eq!(
        file.read_to_vec(&listing_source).unwrap(),
        answer.as_bytes()
    );
}
