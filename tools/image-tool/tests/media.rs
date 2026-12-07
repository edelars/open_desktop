//! `make-data-disk` (S8-27) and `add-install-file` (S8-22): the disks are read
//! back through the storage crate's own GPT/FAT32 reader, and on macOS also
//! attached read-only with `hdiutil`.

use od_host::storage_io::ReadLease;
use od_image_tool::{Exit, Run, run};
use od_storage::install_media::{DiskListing, list_disk};
use od_storage::io::CheckedStorage;
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(0);

/// A valid `--nonce`: exactly 32 lowercase hex digits.
const NONCE: &str = "0123456789abcdef0123456789abcdef";

const BASIC_DATA: [u8; 16] = [
    0xa2, 0xa0, 0xd0, 0xeb, 0xe5, 0xb9, 0x33, 0x44, 0x87, 0xc0, 0x68, 0xb6, 0xb7, 0x26, 0x99, 0xc7,
];
const ESP: [u8; 16] = [
    0x28, 0x73, 0x2a, 0xc1, 0x1f, 0xf8, 0xd2, 0x11, 0xba, 0x4b, 0, 0xa0, 0xc9, 0x3e, 0xc9, 0x3b,
];
const MICROSOFT_RESERVED: [u8; 16] = [
    0x16, 0xe3, 0xc9, 0xe3, 0x5c, 0x0b, 0xb8, 0x4d, 0x81, 0x7d, 0xf9, 0x2d, 0xf0, 0x02, 0x15, 0xae,
];

struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "od-image-tool-media-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).expect("temp dir");
        Self(path)
    }

    fn put(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, bytes).expect("write");
        path
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn tool(args: &[&dyn AsRef<std::ffi::OsStr>]) -> Run {
    let args: Vec<OsString> = args.iter().map(|a| a.as_ref().to_os_string()).collect();
    run(&args)
}

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn field<'a>(run: &'a Run, key: &str) -> &'a str {
    run.stdout
        .lines()
        .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
        .unwrap_or_else(|| panic!("no {key} in {}", run.stdout))
}

fn listing(path: &Path) -> (DiskListing, CheckedStorage<ReadLease>) {
    let lease = ReadLease::open(path).expect("lease");
    let source = CheckedStorage::new(lease).expect("checked");
    let length = source.size().expect("size");
    let listing = list_disk(&source, length).expect("the disk reads back through GPT and FAT32");
    (listing, source)
}

fn content(listing: &DiskListing, source: &CheckedStorage<ReadLease>, path: &str) -> Vec<u8> {
    listing
        .files
        .iter()
        .find(|file| file.path == path)
        .unwrap_or_else(|| panic!("{path} is not on the disk"))
        .read_to_vec(source)
        .expect("read file")
}

fn script(n: usize) -> Vec<u8> {
    (0..5000 + n * 777).map(|i| (i * 31 + n) as u8).collect()
}

/// Manifest over two scripts and an empty file, with the right hashes.
fn manifest(dir: &Dir, spare_mib: u64) -> (PathBuf, Vec<Vec<u8>>) {
    let files = [script(1), script(2), Vec::new()];
    let rows: Vec<String> = files
        .iter()
        .enumerate()
        .map(|(i, bytes)| {
            let name = format!("input{i}.ps1");
            dir.put(&name, bytes);
            format!(
                r#"{{"path": "OD8\\{}", "source": "{name}", "sha256": "{}", "origin": "test"}}"#,
                if i == 2 {
                    "sub/empty.ps1".to_owned()
                } else {
                    name.clone()
                },
                sha256(bytes)
            )
        })
        .collect();
    let text = format!(
        r#"{{"version": 1, "comment": "test", "spare_mib": {spare_mib}, "files": [{}]}}"#,
        rows.join(",")
    );
    (dir.put("manifest.json", text.as_bytes()), files.to_vec())
}

fn no_output(dir: &Dir, name: &str) {
    assert!(!dir.path(name).exists(), "{name} must not exist");
    assert!(
        !dir.path(&format!("{name}.partial")).exists(),
        "{name}.partial must not exist"
    );
}

#[test]
fn data_disk_reads_back_with_the_expected_layout() {
    let dir = Dir::new();
    let (manifest, files) = manifest(&dir, 1);
    let out = dir.path("payload.raw");
    let run = tool(&[&"make-data-disk", &manifest, &out, &"--nonce", &NONCE]);
    assert_eq!(run.exit, Exit::Ok, "{}{}", run.stdout, run.stderr);
    assert_eq!(field(&run, "volume_label"), "OD8PAYLOAD");
    assert_eq!(field(&run, "published"), "true");
    assert_eq!(field(&run, "nonce_present"), "true");
    let bytes = std::fs::read(&out).expect("output");
    assert_eq!(field(&run, "output_sha256"), sha256(&bytes));
    assert_eq!(field(&run, "logical_size"), bytes.len().to_string());
    let name: Vec<u16> = bytes[2 * 512 + 56..2 * 512 + 128]
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .take_while(|unit| *unit != 0)
        .collect();
    assert_eq!(String::from_utf16(&name).unwrap(), "OD8 Payload");
    assert!(!dir.path("payload.raw.partial").exists());

    let (listing, source) = listing(&out);
    assert_eq!(listing.label, "OD8PAYLOAD");
    assert_eq!(listing.partition_type, BASIC_DATA, "Basic Data, not ESP");
    assert_ne!(listing.partition_type, ESP);
    assert_eq!(listing.directories, ["OD8", "OD8/sub"]);
    assert_eq!(
        content(&listing, &source, "OD8/nonce.txt"),
        NONCE.as_bytes()
    );
    assert_eq!(content(&listing, &source, "OD8/markers.txt"), b"");
    assert_eq!(content(&listing, &source, "OD8/input0.ps1"), files[0]);
    assert_eq!(content(&listing, &source, "OD8/input1.ps1"), files[1]);
    assert_eq!(content(&listing, &source, "OD8/sub/empty.ps1"), b"");
    assert_eq!(listing.files.len(), 5);
    // Free space is left for the guest: at least the requested spare.
    assert!(bytes.len() > 32 * 1024 * 1024);
}

/// The checked-in example manifest must keep matching the files it names.
#[test]
fn checked_in_example_manifest_builds() {
    let dir = Dir::new();
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/compat/payloads/stage0-fixtures.example.json");
    let out = dir.path("example.raw");
    let run = tool(&[&"make-data-disk", &manifest, &out, &"--nonce", &NONCE]);
    assert_eq!(run.exit, Exit::Ok, "{}", run.stdout);
    assert_eq!(field(&run, "input_files"), "3");
    let (listing, source) = listing(&out);
    assert_eq!(listing.partition_type, BASIC_DATA);
    let script = content(&listing, &source, "OD8/stage0/node_workload.mjs");
    assert_eq!(
        sha256(&script),
        "5610cb9abd28ba9bd357e4e9c6359133184c5d11b8fb0146cf8654c210e8c335"
    );
}

#[test]
fn data_disk_without_nonce_has_an_empty_nonce_file() {
    let dir = Dir::new();
    let (manifest, _) = manifest(&dir, 1);
    let out = dir.path("payload.raw");
    let run = tool(&[&"make-data-disk", &manifest, &out]);
    assert_eq!(run.exit, Exit::Ok, "{}", run.stdout);
    assert_eq!(field(&run, "nonce_present"), "false");
    let (listing, source) = listing(&out);
    assert_eq!(content(&listing, &source, "OD8/nonce.txt"), b"");
}

#[test]
fn data_disk_with_a_600_mib_spare_gives_a_large_volume() {
    let dir = Dir::new();
    let (manifest, files) = manifest(&dir, 600);
    let out = dir.path("payload.raw");
    let run = tool(&[&"make-data-disk", &manifest, &out]);
    assert_eq!(run.exit, Exit::Ok, "{}", run.stdout);
    let size: u64 = field(&run, "logical_size").parse().expect("number");
    assert!(size > 600 * 1024 * 1024);
    let (listing, source) = listing(&out);
    assert_eq!(content(&listing, &source, "OD8/input1.ps1"), files[1]);
}

#[test]
fn hash_mismatch_refuses_without_an_output_file() {
    let dir = Dir::new();
    let (manifest, _) = manifest(&dir, 1);
    // The second input changed after the manifest was written.
    dir.put("input1.ps1", b"tampered");
    let out = dir.path("payload.raw");
    let run = tool(&[&"make-data-disk", &manifest, &out]);
    assert_eq!(run.exit, Exit::Corrupt, "{}", run.stdout);
    assert_eq!(field(&run, "reason"), "input_hash_mismatch");
    assert_eq!(field(&run, "detail"), "1");
    assert_eq!(field(&run, "actual_sha256"), sha256(b"tampered"));
    assert_eq!(field(&run, "published"), "false");
    assert_eq!(field(&run, "partial_left"), "false");
    no_output(&dir, "payload.raw");
}

#[test]
fn existing_output_is_refused_and_left_alone() {
    let dir = Dir::new();
    let (manifest, _) = manifest(&dir, 1);
    let out = dir.put("payload.raw", b"keep me");
    let run = tool(&[&"make-data-disk", &manifest, &out]);
    assert_eq!(run.exit, Exit::Io, "{}", run.stdout);
    assert_eq!(field(&run, "reason"), "target_exists");
    assert_eq!(std::fs::read(&out).expect("read"), b"keep me");
    assert!(!dir.path("payload.raw.partial").exists());

    // A second run over a disk the tool made is refused the same way.
    let fresh = dir.path("second.raw");
    assert_eq!(tool(&[&"make-data-disk", &manifest, &fresh]).exit, Exit::Ok);
    let before = std::fs::read(&fresh).expect("read");
    let again = tool(&[&"make-data-disk", &manifest, &fresh]);
    assert_eq!(again.exit, Exit::Io);
    assert_eq!(field(&again, "reason"), "target_exists");
    assert_eq!(std::fs::read(&fresh).expect("read"), before);

    // A leftover .partial is refused as well.
    dir.put("third.raw.partial", b"x");
    let third = tool(&[&"make-data-disk", &manifest, &dir.path("third.raw")]);
    assert_eq!(third.exit, Exit::Io);
    assert_eq!(field(&third, "reason"), "partial_exists");
    assert!(!dir.path("third.raw").exists());
}

#[test]
fn bad_manifests_and_arguments_create_nothing() {
    let dir = Dir::new();
    let good = dir.put("good.bin", b"data");
    let hash = sha256(b"data");
    let cases: [(&str, String, &str); 7] = [
        ("not json", "{".to_owned(), "manifest_json"),
        (
            "unknown key",
            format!(r#"{{"version":1,"files":[],"extra":1}}"#),
            "manifest_field",
        ),
        (
            "wrong version",
            r#"{"version":2,"files":[]}"#.to_owned(),
            "manifest_field",
        ),
        (
            "outside OD8",
            format!(
                r#"{{"version":1,"files":[{{"path":"other/a.bin","source":"good.bin","sha256":"{hash}"}}]}}"#
            ),
            "manifest_path",
        ),
        (
            "bad sha",
            r#"{"version":1,"files":[{"path":"OD8/a.bin","source":"good.bin","sha256":"zz"}]}"#
                .to_owned(),
            "manifest_sha256",
        ),
        (
            "reserved name",
            format!(
                r#"{{"version":1,"files":[{{"path":"OD8/NONCE.TXT","source":"good.bin","sha256":"{hash}"}}]}}"#
            ),
            "media_file_exists",
        ),
        (
            "bad spare",
            r#"{"version":1,"spare_mib":0,"files":[]}"#.to_owned(),
            "manifest_spare",
        ),
    ];
    assert!(good.exists());
    for (index, (name, text, reason)) in cases.iter().enumerate() {
        let manifest = dir.put("m.json", text.as_bytes());
        let out = format!("out{index}.raw");
        let run = tool(&[&"make-data-disk", &manifest, &dir.path(&out)]);
        assert_eq!(run.exit, Exit::Unsupported, "{name}: {}", run.stdout);
        assert_eq!(field(&run, "reason"), *reason, "{name}");
        no_output(&dir, &out);
    }
    let (manifest, _) = self::manifest(&dir, 1);
    let run = tool(&[
        &"make-data-disk",
        &manifest,
        &dir.path("n.raw"),
        &"--nonce",
        &"bad nonce",
    ]);
    assert_eq!(run.exit, Exit::Unsupported);
    assert_eq!(field(&run, "reason"), "nonce_invalid");
    no_output(&dir, "n.raw");
    let run = tool(&[
        &"make-data-disk",
        &dir.path("missing.json"),
        &dir.path("m.raw"),
    ]);
    assert_eq!(run.exit, Exit::Io);
    no_output(&dir, "m.raw");
    assert_eq!(tool(&[&"make-data-disk", &manifest]).exit, Exit::Usage);
}

#[test]
fn missing_input_file_refuses_without_an_output_file() {
    let dir = Dir::new();
    let (manifest, _) = manifest(&dir, 1);
    std::fs::remove_file(dir.path("input0.ps1")).expect("remove");
    let run = tool(&[&"make-data-disk", &manifest, &dir.path("p.raw")]);
    assert_eq!(run.exit, Exit::Io, "{}", run.stdout);
    assert_eq!(field(&run, "reason"), "not_found");
    assert_eq!(field(&run, "detail"), "0");
    no_output(&dir, "p.raw");
}

/// A small ISO 9660 volume: `SOURCES\SETUP.EXE` and an empty `SOURCES` otherwise.
fn tiny_iso(setup: &[u8]) -> Vec<u8> {
    fn both32(value: u32) -> [u8; 8] {
        let mut out = [0; 8];
        out[..4].copy_from_slice(&value.to_le_bytes());
        out[4..].copy_from_slice(&value.to_be_bytes());
        out
    }
    fn both16(value: u16) -> [u8; 4] {
        let mut out = [0; 4];
        out[..2].copy_from_slice(&value.to_le_bytes());
        out[2..].copy_from_slice(&value.to_be_bytes());
        out
    }
    fn record(lba: u32, length: u32, directory: bool, name: &[u8]) -> Vec<u8> {
        let mut row = vec![0; 33];
        row[2..10].copy_from_slice(&both32(lba));
        row[10..18].copy_from_slice(&both32(length));
        row[25] = if directory { 2 } else { 0 };
        row[28..32].copy_from_slice(&both16(1));
        row[32] = name.len() as u8;
        row.extend_from_slice(name);
        if name.len() % 2 == 0 {
            row.push(0);
        }
        row[0] = row.len() as u8;
        row
    }
    let blocks = 20 + setup.len().div_ceil(2048);
    let mut iso = vec![0u8; blocks * 2048];
    let mut put = |sector: usize, rows: &[Vec<u8>]| {
        let mut at = sector * 2048;
        for row in rows {
            iso[at..at + row.len()].copy_from_slice(row);
            at += row.len();
        }
    };
    let root = record(18, 2048, true, &[0]);
    let mut pvd = vec![0u8; 2048];
    pvd[0] = 1;
    pvd[1..6].copy_from_slice(b"CD001");
    pvd[6] = 1;
    pvd[80..88].copy_from_slice(&both32(blocks as u32));
    pvd[120..124].copy_from_slice(&both16(1));
    pvd[124..128].copy_from_slice(&both16(1));
    pvd[128..132].copy_from_slice(&both16(2048));
    pvd[156..156 + root.len()].copy_from_slice(&root);
    pvd[881] = 1;
    let mut end = vec![0u8; 7];
    end[0] = 255;
    end[1..6].copy_from_slice(b"CD001");
    end[6] = 1;
    put(16, &[pvd]);
    put(17, &[end]);
    put(
        18,
        &[
            root.clone(),
            record(18, 2048, true, &[1]),
            record(19, 2048, true, b"SOURCES"),
        ],
    );
    put(
        19,
        &[
            record(19, 2048, true, &[0]),
            record(18, 2048, true, &[1]),
            record(20, setup.len() as u32, false, b"SETUP.EXE;1"),
        ],
    );
    iso[20 * 2048..20 * 2048 + setup.len()].copy_from_slice(setup);
    iso
}

#[test]
fn answer_file_is_added_to_a_copy_of_the_converted_media() {
    let dir = Dir::new();
    let setup = script(9);
    let iso = dir.put("media.iso", &tiny_iso(&setup));
    let converted = dir.path("media.raw");
    let converted_run = tool(&[&"import-install-media", &iso, &converted]);
    assert_eq!(converted_run.exit, Exit::Ok, "{}", converted_run.stdout);
    let original = std::fs::read(&converted).expect("converted");
    let answer = b"<?xml version=\"1.0\"?><unattend/>".to_vec();
    let answer_path = dir.put("Autounattend.xml", &answer);

    let out = dir.path("with-answer.raw");
    let run = tool(&[
        &"add-install-file",
        &converted,
        &out,
        &"sources\\Autounattend.xml",
        &answer_path,
    ]);
    assert_eq!(run.exit, Exit::Ok, "{}{}", run.stdout, run.stderr);
    assert_eq!(field(&run, "input_sha256"), sha256(&original));
    assert_eq!(field(&run, "added_file_sha256"), sha256(&answer));
    assert_eq!(field(&run, "input_unchanged"), "true");
    let result = std::fs::read(&out).expect("output");
    assert_eq!(field(&run, "output_sha256"), sha256(&result));
    assert_ne!(sha256(&result), sha256(&original));
    // The source medium is untouched.
    assert_eq!(std::fs::read(&converted).expect("converted"), original);
    assert!(!dir.path("with-answer.raw.partial").exists());

    // S7-32 slice V: the converted medium is Microsoft Basic Data, and the copy
    // keeps that type.
    let (listing, source) = listing(&out);
    assert_eq!(listing.label, "OD INSTALL");
    assert_eq!(listing.partition_type, BASIC_DATA);
    assert_eq!(
        content(&listing, &source, "SOURCES/Autounattend.xml"),
        answer
    );
    assert_eq!(content(&listing, &source, "SOURCES/SETUP.EXE"), setup);
    let (before, _) = listing_of(&converted);
    assert_eq!(before.partition_type, BASIC_DATA, "Basic Data, not ESP");
    assert_eq!(before.files.len() + 1, listing.files.len());

    // Adding again to the same name, or over an existing file, or into a
    // missing directory is refused and creates nothing.
    let again = tool(&[
        &"add-install-file",
        &converted,
        &out,
        &"sources/x.xml",
        &answer_path,
    ]);
    assert_eq!(again.exit, Exit::Io);
    assert_eq!(field(&again, "reason"), "target_exists");
    for (path, reason) in [
        ("sources/setup.exe", "media_file_exists"),
        ("nowhere/a.xml", "media_directory_missing"),
        ("sources/bad:name", "media_path"),
    ] {
        let name = format!("refused-{reason}.raw");
        let run = tool(&[
            &"add-install-file",
            &converted,
            &dir.path(&name),
            &path,
            &answer_path,
        ]);
        assert_eq!(run.exit, Exit::Unsupported, "{path}: {}", run.stdout);
        assert_eq!(field(&run, "reason"), reason);
        no_output(&dir, &name);
    }
    // A medium converted before S7-32 slice V has an ESP: it is still extended,
    // and the copy keeps the ESP.
    let mut esp_media = original.clone();
    retype(&mut esp_media, ESP);
    let esp_media = dir.put("esp-media.raw", &esp_media);
    let esp_out = dir.path("esp-with-answer.raw");
    let run = tool(&[
        &"add-install-file",
        &esp_media,
        &esp_out,
        &"sources\\Autounattend.xml",
        &answer_path,
    ]);
    assert_eq!(run.exit, Exit::Ok, "{}{}", run.stdout, run.stderr);
    let (listing, source) = listing_of(&esp_out);
    assert_eq!(listing.partition_type, ESP);
    assert_eq!(
        content(&listing, &source, "SOURCES/Autounattend.xml"),
        answer
    );
    // A disk with another partition type (Microsoft Reserved) is refused.
    let mut foreign = original.clone();
    retype(&mut foreign, MICROSOFT_RESERVED);
    let foreign = dir.put("foreign.raw", &foreign);
    let run = tool(&[
        &"add-install-file",
        &foreign,
        &dir.path("x.raw"),
        &"sources/a.xml",
        &answer_path,
    ]);
    assert_eq!(run.exit, Exit::Unsupported, "{}", run.stdout);
    assert_eq!(field(&run, "reason"), "media_partition_type");
    no_output(&dir, "x.raw");
}

/// Rewrites the type of the only partition in both GPT copies and their CRCs
/// (UEFI 2.11 §5.3).
fn retype(disk: &mut [u8], kind: [u8; 16]) {
    let le32 = |bytes: &[u8], at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let last = disk.len() / 512 - 1;
    for header in [512, last * 512] {
        let table = u64::from_le_bytes(disk[header + 72..header + 80].try_into().unwrap());
        let table = table as usize * 512;
        let table_bytes = le32(disk, header + 80) as usize * le32(disk, header + 84) as usize;
        disk[table..table + 16].copy_from_slice(&kind);
        let table_crc = crc32(&disk[table..table + table_bytes]);
        disk[header + 88..header + 92].copy_from_slice(&table_crc.to_le_bytes());
        disk[header + 16..header + 20].fill(0);
        let header_crc = crc32(&disk[header..header + le32(disk, header + 12) as usize]);
        disk[header + 16..header + 20].copy_from_slice(&header_crc.to_le_bytes());
    }
}

/// CRC-32 of GPT (reflected polynomial 0xEDB88320).
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}

fn listing_of(path: &Path) -> (DiskListing, CheckedStorage<ReadLease>) {
    listing(path)
}

#[test]
fn the_same_iso_writes_identical_media_and_another_iso_does_not() {
    // The identity of the converted disk comes from the source ISO, so a rebuilt
    // medium is byte-identical to the stored one (the golden check of the bench
    // media) and two different ISOs do not share bytes.
    let dir = Dir::new();
    let setup = script(3);
    let iso = dir.put("media.iso", &tiny_iso(&setup));
    let first = dir.path("first.raw");
    let run = tool(&[&"import-install-media", &iso, &first]);
    assert_eq!(run.exit, Exit::Ok, "{}", run.stdout);
    let second = dir.path("second.raw");
    let run = tool(&[&"import-install-media", &iso, &second]);
    assert_eq!(run.exit, Exit::Ok, "{}", run.stdout);
    let first_bytes = std::fs::read(&first).expect("first");
    let second_bytes = std::fs::read(&second).expect("second");
    assert_eq!(sha256(&first_bytes), sha256(&second_bytes));
    assert_eq!(first_bytes, second_bytes);
    let (listing, _) = listing_of(&second);
    assert_eq!(listing.label, "OD INSTALL");

    let other_iso = dir.put("other.iso", &tiny_iso(&script(4)));
    let other = dir.path("other.raw");
    let run = tool(&[&"import-install-media", &other_iso, &other]);
    assert_eq!(run.exit, Exit::Ok, "{}", run.stdout);
    let other_bytes = std::fs::read(&other).expect("other");
    assert_ne!(sha256(&other_bytes), sha256(&first_bytes));
}

/// Manifest with one real file at `path` (as written in the manifest) and no
/// `spare_mib` unless `spare` is given.
fn single_file_manifest(dir: &Dir, path: &str, spare: Option<u64>) -> PathBuf {
    let bytes = b"data";
    dir.put("good.bin", bytes);
    let mut manifest = serde_json::json!({"version": 1, "files": [
        {"path": path, "source": "good.bin", "sha256": sha256(bytes)}
    ]});
    if let Some(mib) = spare {
        manifest["spare_mib"] = mib.into();
    }
    dir.put("single.json", manifest.to_string().as_bytes())
}

#[test]
fn data_disk_without_spare_in_the_manifest_leaves_512_mib() {
    let dir = Dir::new();
    let manifest = single_file_manifest(&dir, "OD8/a.bin", None);
    let out = dir.path("payload.raw");
    let run = tool(&[&"make-data-disk", &manifest, &out]);
    assert_eq!(run.exit, Exit::Ok, "{}{}", run.stdout, run.stderr);
    let size: u64 = field(&run, "logical_size").parse().expect("number");
    let mib = 1024 * 1024;
    assert!(
        (512 * mib..520 * mib).contains(&size),
        "the default spare is 512 MiB, got a disk of {size} bytes"
    );
    let (listing, source) = listing(&out);
    assert_eq!(content(&listing, &source, "OD8/a.bin"), b"data");
}

#[test]
fn spare_above_what_the_reader_accepts_is_refused_before_anything_is_written() {
    let dir = Dir::new();
    // The reader accepts a FAT of 64 MiB: 16_777_214 clusters of 4 KiB, so
    // 65536 MiB of spare (16_777_216 clusters) never fits and is refused as
    // a manifest error, whatever the payload.
    for (index, spare) in [64 * 1024, 64 * 1024 + 1].into_iter().enumerate() {
        let manifest = single_file_manifest(&dir, "OD8/a.bin", Some(spare));
        let out = format!("big{index}.raw");
        let run = tool(&[&"make-data-disk", &manifest, &dir.path(&out)]);
        assert_eq!(run.exit, Exit::Unsupported, "{}", run.stdout);
        assert_eq!(field(&run, "reason"), "manifest_spare", "{spare}");
        no_output(&dir, &out);
    }

    // 65535 MiB is the last value that is not refused outright, but a payload
    // of 1.5 MiB (384 clusters) next to it is over the FAT limit.
    let big = vec![7u8; 1536 * 1024];
    dir.put("big.bin", &big);
    let manifest = serde_json::json!({"version": 1, "spare_mib": 64 * 1024 - 1, "files": [
        {"path": "OD8/big.bin", "source": "big.bin", "sha256": sha256(&big)}
    ]});
    let manifest = dir.put("big.json", manifest.to_string().as_bytes());
    let run = tool(&[&"make-data-disk", &manifest, &dir.path("edge.raw")]);
    assert_eq!(run.exit, Exit::Unsupported, "{}", run.stdout);
    assert_eq!(field(&run, "reason"), "fat_capacity");
    assert_eq!(field(&run, "published"), "false");
    assert_eq!(field(&run, "partial_left"), "false");
    no_output(&dir, "edge.raw");
}

/// `OD8` counts as the first directory; the reader accepts 16 of them.
fn nested_path(subdirectories: usize) -> String {
    let mut path = String::from("OD8");
    for index in 1..=subdirectories {
        path.push_str(&format!("/d{index}"));
    }
    path.push_str("/f.bin");
    path
}

#[test]
fn directory_depth_at_the_reader_limit_reads_back_and_one_more_is_refused() {
    let dir = Dir::new();
    // OD8 and 15 subdirectories: 16 levels, the most the reader takes.
    let deepest = nested_path(15);
    let manifest = single_file_manifest(&dir, &deepest, Some(1));
    let out = dir.path("deep.raw");
    let run = tool(&[&"make-data-disk", &manifest, &out]);
    assert_eq!(run.exit, Exit::Ok, "{}{}", run.stdout, run.stderr);
    let (listing, source) = listing(&out);
    assert_eq!(content(&listing, &source, &deepest), b"data");

    // 17 and 18 levels (the second is 18 nested directories) are refused
    // by the manifest before any file is made.
    for (index, subdirectories) in [16, 17].into_iter().enumerate() {
        let manifest = single_file_manifest(&dir, &nested_path(subdirectories), Some(1));
        let out = format!("toodeep{index}.raw");
        let run = tool(&[&"make-data-disk", &manifest, &dir.path(&out)]);
        assert_eq!(run.exit, Exit::Unsupported, "{}", run.stdout);
        assert_eq!(field(&run, "reason"), "manifest_depth", "{subdirectories}");
        assert_eq!(field(&run, "detail"), "0");
        assert_eq!(field(&run, "published"), "false");
        assert_eq!(field(&run, "partial_left"), "false");
        no_output(&dir, &out);
    }
}

#[test]
fn nonce_must_be_32_lowercase_hex_digits() {
    let dir = Dir::new();
    let (manifest, _) = manifest(&dir, 1);
    let cases = [
        ("empty", String::new()),
        ("uppercase", NONCE.to_uppercase()),
        ("31 digits", NONCE[1..].to_owned()),
        ("33 digits", format!("{NONCE}0")),
        ("not hex", "g".repeat(32)),
        ("trailing newline", format!("{}\n", &NONCE[1..])),
        ("old format", "abc-123.X".to_owned()),
        ("64 digits", NONCE.repeat(2)),
    ];
    for (index, (name, nonce)) in cases.iter().enumerate() {
        let out = format!("nonce{index}.raw");
        let run = tool(&[
            &"make-data-disk",
            &manifest,
            &dir.path(&out),
            &"--nonce",
            nonce,
        ]);
        assert_eq!(run.exit, Exit::Unsupported, "{name}: {}", run.stdout);
        assert_eq!(field(&run, "reason"), "nonce_invalid", "{name}");
        no_output(&dir, &out);
    }
    // The valid value is accepted and is the content of the file.
    let out = dir.path("ok.raw");
    let run = tool(&[&"make-data-disk", &manifest, &out, &"--nonce", &NONCE]);
    assert_eq!(run.exit, Exit::Ok, "{}", run.stdout);
    let (listing, source) = listing(&out);
    assert_eq!(
        content(&listing, &source, "OD8/nonce.txt"),
        NONCE.as_bytes()
    );
}

#[test]
fn manifest_paths_that_leave_od8_are_refused_and_create_nothing() {
    let dir = Dir::new();
    let cases = [
        ("../x", "manifest_path"),
        ("/x", "manifest_path"),
        ("/OD8/x", "manifest_path"),
        ("C:/x", "manifest_path"),
        ("C:\\OD8\\x", "manifest_path"),
        ("od8/x", "manifest_path"),
        ("OD8", "manifest_path"),
        ("OD8/", "manifest_path"),
        ("OD8//x", "media_path"),
        ("OD8/./x", "media_path"),
        ("OD8/../x", "media_path"),
        ("OD8\\..\\x", "media_path"),
        ("OD8/a/../../x", "media_path"),
    ];
    for (index, (path, reason)) in cases.iter().enumerate() {
        let manifest = single_file_manifest(&dir, path, Some(1));
        let out = format!("path{index}.raw");
        let run = tool(&[&"make-data-disk", &manifest, &dir.path(&out)]);
        assert_eq!(run.exit, Exit::Unsupported, "{path}: {}", run.stdout);
        assert_eq!(field(&run, "reason"), *reason, "{path}");
        no_output(&dir, &out);
    }
}

#[cfg(target_os = "macos")]
#[test]
fn macos_attaches_the_data_disk_read_only() {
    use std::process::Command;
    let dir = Dir::new();
    let (manifest, files) = manifest(&dir, 1);
    let out = dir.path("payload.raw");
    assert_eq!(
        tool(&[&"make-data-disk", &manifest, &out, &"--nonce", &NONCE]).exit,
        Exit::Ok
    );
    let mount = dir.path("mnt");
    std::fs::create_dir(&mount).expect("mount point");
    let attach = Command::new("hdiutil")
        .args(["attach", "-readonly", "-nobrowse", "-noverify", "-plist"])
        .args(["-imagekey", "diskimage-class=CRawDiskImage", "-mountpoint"])
        .arg(&mount)
        .arg(&out)
        .output();
    // Only a missing hdiutil skips the test; a failed attach is a failure.
    let attach = match attach {
        Ok(output) => output,
        Err(error) => {
            eprintln!("hdiutil cannot be started, skipped: {error}");
            return;
        }
    };
    assert!(
        attach.status.success(),
        "hdiutil attach failed with {}: {}{}",
        attach.status,
        String::from_utf8_lossy(&attach.stdout),
        String::from_utf8_lossy(&attach.stderr)
    );
    let text = String::from_utf8_lossy(&attach.stdout).into_owned();
    // Detach on every path out of the checks below.
    struct Detach(PathBuf);
    impl Drop for Detach {
        fn drop(&mut self) {
            let _ = Command::new("hdiutil")
                .arg("detach")
                .arg(&self.0)
                .arg("-force")
                .output();
        }
    }
    let _detach = Detach(mount.clone());
    assert!(
        text.contains("OD8PAYLOAD") || mount.join("OD8").exists(),
        "{text}"
    );
    assert_eq!(
        std::fs::read(mount.join("OD8/nonce.txt")).expect("nonce"),
        NONCE.as_bytes()
    );
    assert_eq!(
        std::fs::read(mount.join("OD8/markers.txt")).expect("markers"),
        b""
    );
    assert_eq!(
        std::fs::read(mount.join("OD8/input0.ps1")).expect("script"),
        files[0]
    );
    assert_eq!(
        std::fs::read(mount.join("OD8/input1.ps1")).expect("script"),
        files[1]
    );
    assert!(
        std::fs::write(mount.join("OD8/new.txt"), b"x").is_err(),
        "mounted read-only"
    );
}

const TOOLS_PATHS: [&str; 3] = [
    "ODTOOLS/WINDOWS/X64/OpenDesktopClipboardBridge.exe",
    "ODTOOLS/WINDOWS/X64/OpenDesktopGuestAgent.exe",
    "ODTOOLS/WINDOWS/X64/install.ps1",
];

fn tools_manifest(dir: &Dir) -> serde_json::Value {
    let rows: Vec<_> = TOOLS_PATHS
        .iter()
        .enumerate()
        .map(|(i, path)| {
            let name = format!("tool{i}");
            let bytes = format!("synthetic tool {i}");
            dir.put(&name, bytes.as_bytes());
            serde_json::json!({"path": path, "source": name, "sha256": sha256(bytes.as_bytes())})
        })
        .collect();
    serde_json::json!({"version": 1, "release": "test-1", "target": "windows-x64", "files": rows})
}

#[test]
fn tools_disk_is_reproducible_and_inventory_is_verified() {
    let dir = Dir::new();
    let manifest = tools_manifest(&dir);
    let path = dir.put("tools.json", &serde_json::to_vec(&manifest).unwrap());
    let a = dir.path("a.raw");
    let b = dir.path("b.raw");
    let result = tool(&[&"make-tools-disk", &path, &a]);
    assert_eq!(result.exit, Exit::Ok, "{}{}", result.stdout, result.stderr);
    let mut reordered = manifest.clone();
    let rows = reordered["files"].as_array_mut().unwrap();
    for (i, row) in rows.iter_mut().enumerate() {
        let alternate = format!("alternate{i}");
        dir.put(&alternate, format!("synthetic tool {i}").as_bytes());
        row["source"] = alternate.into();
    }
    rows.reverse();
    let other = dir.put("other.json", &serde_json::to_vec(&reordered).unwrap());
    let result = tool(&[&"make-tools-disk", &other, &b]);
    assert_eq!(result.exit, Exit::Ok, "{}{}", result.stdout, result.stderr);
    let image = std::fs::read(&a).unwrap();
    assert_eq!(image, std::fs::read(&b).unwrap());
    let name: Vec<u16> = image[2 * 512 + 56..2 * 512 + 128]
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .take_while(|unit| *unit != 0)
        .collect();
    assert_eq!(String::from_utf16(&name).unwrap(), "OpenDesktop Tools");
    let (listing, source) = listing(&a);
    assert_eq!(listing.label, "ODTOOLS");
    assert_eq!(listing.partition_type, BASIC_DATA);
    assert_eq!(listing.files.len(), 4);
    for (i, path) in TOOLS_PATHS.iter().enumerate() {
        assert_eq!(
            content(&listing, &source, path),
            format!("synthetic tool {i}").as_bytes()
        );
    }
    let data = content(&listing, &source, "ODTOOLS/manifest.json");
    let guest: serde_json::Value = serde_json::from_slice(&data).unwrap();
    assert_eq!(guest["release"], "test-1");
    assert_eq!(guest["files"].as_array().unwrap().len(), 3);
    assert!(!String::from_utf8(data).unwrap().contains("source"));
    let original = std::fs::read(&a).unwrap();
    assert_ne!(tool(&[&"make-tools-disk", &path, &a]).exit, Exit::Ok);
    assert_eq!(std::fs::read(&a).unwrap(), original);
}

#[test]
fn tools_manifest_rejects_mismatch_missing_and_collisions() {
    let dir = Dir::new();
    let original = tools_manifest(&dir);
    let mut variants = Vec::new();
    let mut mismatch = original.clone();
    mismatch["files"][0]["sha256"] = "00".repeat(32).into();
    variants.push(mismatch);
    let mut missing = original.clone();
    missing["files"].as_array_mut().unwrap().pop();
    variants.push(missing);
    let mut collision = original.clone();
    collision["files"][1]["path"] = TOOLS_PATHS[0].to_ascii_lowercase().into();
    variants.push(collision);
    let mut reserved = original.clone();
    reserved["files"][0]["path"] = "ODTOOLS/manifest.json".into();
    variants.push(reserved);
    let mut empty = original.clone();
    dir.put("empty", b"");
    empty["files"][0]["source"] = "empty".into();
    empty["files"][0]["sha256"] = sha256(b"").into();
    variants.push(empty);
    for (i, value) in variants.iter().enumerate() {
        let manifest = dir.put(&format!("bad{i}.json"), &serde_json::to_vec(value).unwrap());
        let name = format!("bad{i}.raw");
        let out = dir.path(&name);
        assert_ne!(tool(&[&"make-tools-disk", &manifest, &out]).exit, Exit::Ok);
        no_output(&dir, &name);
    }
}

#[test]
fn verify_tools_disk_checks_trusted_digest_manifest_and_image_content() {
    let dir = Dir::new();
    let mut manifest = tools_manifest(&dir);
    let path = dir.put("tools.json", &serde_json::to_vec(&manifest).unwrap());
    let image = dir.path("tools.raw");
    assert_eq!(tool(&[&"make-tools-disk", &path, &image]).exit, Exit::Ok);
    let original = std::fs::read(&image).unwrap();
    let digest = sha256(&original);
    for i in 0..3 {
        std::fs::remove_file(dir.path(&format!("tool{i}"))).unwrap();
    }
    let result = tool(&[&"verify-tools-disk", &path, &image, &digest]);
    assert_eq!(result.exit, Exit::Ok, "{}{}", result.stdout, result.stderr);
    let missing = tool(&[&"verify-tools-disk", &path, &image]);
    assert_eq!(missing.exit, Exit::Usage);
    let mismatch = tool(&[&"verify-tools-disk", &path, &image, &"00".repeat(32)]);
    assert_eq!(mismatch.exit, Exit::Corrupt);
    assert_eq!(field(&mismatch, "reason"), "image_hash_mismatch");
    let malformed = tool(&[&"verify-tools-disk", &path, &image, &"invalid"]);
    assert_eq!(malformed.exit, Exit::Unsupported);
    assert_eq!(field(&malformed, "reason"), "image_sha256");
    manifest["release"] = "different".into();
    let wrong_manifest = dir.put("wrong.json", &serde_json::to_vec(&manifest).unwrap());
    assert_ne!(
        tool(&[&"verify-tools-disk", &wrong_manifest, &image, &digest]).exit,
        Exit::Ok
    );
    manifest["release"] = "test-1".into();
    manifest["files"][0]["sha256"] = "00".repeat(32).into();
    let wrong_hash = dir.put("wrong-hash.json", &serde_json::to_vec(&manifest).unwrap());
    assert_ne!(
        tool(&[&"verify-tools-disk", &wrong_hash, &image, &digest]).exit,
        Exit::Ok
    );
    // Primary GPT, backup GPT, second FAT, payload and trailing bytes are all
    // covered by the trusted whole-image digest, even if the reader ignores them.
    let fat_sectors = u32::from_le_bytes(
        original[2048 * 512 + 36..2048 * 512 + 40]
            .try_into()
            .unwrap(),
    ) as usize;
    let reserved = u16::from_le_bytes(
        original[2048 * 512 + 14..2048 * 512 + 16]
            .try_into()
            .unwrap(),
    ) as usize;
    let embedded = original
        .windows(b"test-1".len())
        .position(|w| w == b"test-1")
        .unwrap();
    let payload = original
        .windows(b"synthetic tool 0".len())
        .position(|w| w == b"synthetic tool 0")
        .unwrap();
    for offset in [
        512,
        original.len() - 512,
        (2048 + reserved + fat_sectors) * 512,
        payload,
        embedded,
    ] {
        let mut modified = original.clone();
        modified[offset] ^= 1;
        std::fs::write(&image, &modified).unwrap();
        assert_ne!(
            tool(&[&"verify-tools-disk", &path, &image, &digest]).exit,
            Exit::Ok
        );
        // Even with a trusted digest for the modified image, malformed primary
        // GPT and modified payload are independently rejected.
        if offset == 512 || offset == payload || offset == embedded {
            let modified_digest = sha256(&modified);
            let result = tool(&[&"verify-tools-disk", &path, &image, &modified_digest]);
            assert_eq!(result.exit, Exit::Corrupt);
            if offset == payload {
                assert_eq!(field(&result, "reason"), "tools_hash_mismatch");
            }
        }
    }
    std::fs::write(&image, &original).unwrap();
    // Duplicate a short directory entry with a new name to create an extra file.
    let install_entry = original
        .windows(11)
        .position(|w| w == b"INSTALL PS1")
        .unwrap();
    let mut extra_file = original.clone();
    let entry: [u8; 32] = original[install_entry..install_entry + 32]
        .try_into()
        .unwrap();
    let extra_entry = install_entry + 32;
    assert_eq!(original[extra_entry], 0);
    extra_file[extra_entry..extra_entry + 32].copy_from_slice(&entry);
    extra_file[extra_entry..extra_entry + 11].copy_from_slice(b"EXTRA   TXT");
    std::fs::write(&image, &extra_file).unwrap();
    let extra_digest = sha256(&extra_file);
    assert_ne!(
        tool(&[&"verify-tools-disk", &path, &image, &extra_digest]).exit,
        Exit::Ok
    );
    let mut missing_file = original.clone();
    missing_file[install_entry] = 0xe5;
    std::fs::write(&image, &missing_file).unwrap();
    let missing_digest = sha256(&missing_file);
    assert_ne!(
        tool(&[&"verify-tools-disk", &path, &image, &missing_digest]).exit,
        Exit::Ok
    );
    let mut wrong_label = original.clone();
    wrong_label[2048 * 512 + 71] ^= 1;
    std::fs::write(&image, &wrong_label).unwrap();
    let changed_digest = sha256(&wrong_label);
    assert_ne!(
        tool(&[&"verify-tools-disk", &path, &image, &changed_digest]).exit,
        Exit::Ok
    );
    let mut trailing = original.clone();
    trailing.extend_from_slice(&[0; 512]);
    std::fs::write(&image, trailing).unwrap();
    assert_ne!(
        tool(&[&"verify-tools-disk", &path, &image, &digest]).exit,
        Exit::Ok
    );
}

#[test]
fn verify_tools_disk_streams_large_files_and_supports_bounded_reads() {
    let dir = Dir::new();
    let mut manifest = tools_manifest(&dir);
    let payload: Vec<u8> = (0..1024 * 1024 + 123)
        .map(|i| ((i * 37 + i / 251) % 256) as u8)
        .collect();
    dir.put("tool0", &payload);
    manifest["files"][0]["sha256"] = sha256(&payload).into();
    let path = dir.put("manifest.json", &serde_json::to_vec(&manifest).unwrap());
    let image = dir.path("image.raw");
    assert_eq!(tool(&[&"make-tools-disk", &path, &image]).exit, Exit::Ok);
    let digest = sha256(&std::fs::read(&image).unwrap());
    assert_eq!(
        tool(&[&"verify-tools-disk", &path, &image, &digest]).exit,
        Exit::Ok
    );
    let (listing, source) = listing(&image);
    let file = listing
        .files
        .iter()
        .find(|file| file.path == TOOLS_PATHS[0])
        .unwrap();
    let mut bytes = [0; 17];
    file.read_exact_at(&source, 1024 * 1024 - 8, &mut bytes)
        .unwrap();
    assert_eq!(&bytes, &payload[1024 * 1024 - 8..1024 * 1024 + 9]);
    file.read_exact_at(&source, file.length, &mut []).unwrap();
    assert!(file.read_exact_at(&source, file.length, &mut [0]).is_err());
    assert!(file.read_exact_at(&source, u64::MAX, &mut [0]).is_err());
}

#[test]
fn verified_snapshot_is_independent_of_source_and_rejects_bad_inputs() {
    use od_host::tools_disk::{ReleaseManifest, SnapshotError, ToolsDiskSnapshot, VerifyError};
    use od_machine::NvmeBackend;
    let dir = Dir::new();
    let json = tools_manifest(&dir);
    let path = dir.put("tools.json", &serde_json::to_vec(&json).unwrap());
    let image = dir.path("tools.raw");
    assert_eq!(tool(&[&"make-tools-disk", &path, &image]).exit, Exit::Ok);
    let original = std::fs::read(&image).unwrap();
    let digest: [u8; 32] = Sha256::digest(&original).into();
    let files = TOOLS_PATHS
        .iter()
        .enumerate()
        .map(|(i, path)| (*path, Sha256::digest(format!("synthetic tool {i}")).into()))
        .collect();
    let mut manifest = ReleaseManifest {
        release: "test-1".into(),
        files,
    };
    assert!(matches!(
        ToolsDiskSnapshot::capture(&image, &[0; 32], &manifest),
        Err(SnapshotError::Verify(VerifyError::Corrupt(
            "image_hash_mismatch"
        )))
    ));
    manifest.files[0].1 = [0; 32];
    assert!(matches!(
        ToolsDiskSnapshot::capture(&image, &digest, &manifest),
        Err(SnapshotError::Verify(VerifyError::Corrupt(
            "tools_hash_mismatch"
        )))
    ));
    manifest.files[0].1 = Sha256::digest(b"synthetic tool 0").into();
    let mut snapshot = ToolsDiskSnapshot::capture(&image, &digest, &manifest).unwrap();
    std::fs::write(&image, vec![0; original.len()]).unwrap();
    let mut sector = [0; 512];
    snapshot.read_sectors(1, &mut sector).unwrap();
    assert_eq!(&sector, &original[512..1024]);
    assert!(snapshot.write_sectors(1, &[0; 512]).is_err());
    assert!(
        snapshot
            .read_sectors(snapshot.sector_count(), &mut sector)
            .is_err()
    );
    let mut extra = original.clone();
    let entry = extra.windows(11).position(|w| w == b"INSTALL PS1").unwrap();
    let saved: [u8; 32] = extra[entry..entry + 32].try_into().unwrap();
    extra[entry + 32..entry + 64].copy_from_slice(&saved);
    extra[entry + 32..entry + 43].copy_from_slice(b"EXTRA   TXT");
    std::fs::write(&image, &extra).unwrap();
    let changed: [u8; 32] = Sha256::digest(&extra).into();
    assert!(ToolsDiskSnapshot::capture(&image, &changed, &manifest).is_err());
}

#[test]
fn snapshot_rejects_nonregular_sources_without_blocking() {
    use od_host::tools_disk::{ReleaseManifest, SnapshotError, ToolsDiskSnapshot};
    use std::time::Duration;
    let dir = Dir::new();
    let fifo = dir.path("pipe");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    let directory = dir.0.clone();
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let manifest = ReleaseManifest {
            release: "test".into(),
            files: vec![],
        };
        let fifo_refused = matches!(
            ToolsDiskSnapshot::capture(&fifo, &[0; 32], &manifest),
            Err(SnapshotError::NotRegularFile)
        );
        let dir_refused = matches!(
            ToolsDiskSnapshot::capture(&directory, &[0; 32], &manifest),
            Err(SnapshotError::NotRegularFile)
        );
        sender.send(fifo_refused && dir_refused).unwrap();
    });
    assert!(
        receiver
            .recv_timeout(Duration::from_secs(2))
            .expect("capture must not block on FIFO")
    );
}

// Host-only integration of the generated tools image with the NVMe MMIO model.
mod tools_nvme {
    use super::*;
    use od_host::tools_disk::{ReleaseManifest, SnapshotError, ToolsDiskSnapshot, VerifyError};
    use od_machine::{
        AccessWidth, GuestPhysicalAddress as Addr, GuestPhysicalRange as Range, MachineBus,
        MachineMemoryMap, MemoryRegionKind, MemoryRegionSpec, MmioBinding, NVME_MMIO_BASE,
        NVME_MMIO_BYTES, NvmeConfig, NvmeDevice, NvmeHandle, RamLimits,
    };

    const RAM: u64 = 0x100000;
    const ASQ: u64 = 0x10000;
    const ACQ: u64 = 0x20000;
    const DATA: u64 = 0x30000;
    const IOSQ: u64 = 0x40000;
    const IOCQ: u64 = 0x50000;

    struct Rig {
        bus: MachineBus,
        handle: NvmeHandle,
        admin: u16,
        io: u16,
    }
    impl Rig {
        fn new(snapshot: ToolsDiskSnapshot) -> Self {
            Self::with_setup(|handle| snapshot.attach(handle).unwrap())
        }
        fn with_setup(setup: impl FnOnce(&NvmeHandle)) -> Self {
            let (device, handle) = NvmeDevice::new_with_handle(NvmeConfig::default()).unwrap();
            setup(&handle); // Controller is disabled until after setup.
            let range = |start, len| Range::new(Addr::new(start), len).unwrap();
            let map = MachineMemoryMap::new(
                36,
                vec![
                    MemoryRegionSpec::new(range(0, RAM), MemoryRegionKind::Ram),
                    MemoryRegionSpec::new(
                        range(NVME_MMIO_BASE, NVME_MMIO_BYTES),
                        MemoryRegionKind::Mmio,
                    ),
                ],
            )
            .unwrap();
            let bus = MachineBus::new(
                map,
                RamLimits::new(RAM),
                vec![Box::new(device)],
                vec![MmioBinding {
                    region_start: Addr::new(NVME_MMIO_BASE),
                    device_index: 0,
                }],
                vec![],
            )
            .unwrap();
            let mut rig = Self {
                bus,
                handle,
                admin: 0,
                io: 0,
            };
            rig.mmio(0x24, AccessWidth::Dword, 15 | (15 << 16));
            rig.mmio(0x28, AccessWidth::Qword, ASQ);
            rig.mmio(0x30, AccessWidth::Qword, ACQ);
            rig.mmio(0x14, AccessWidth::Dword, 1 | (6 << 16) | (4 << 20));
            assert_eq!(
                rig.bus
                    .read_physical(Addr::new(NVME_MMIO_BASE + 0x1c), AccessWidth::Dword)
                    .unwrap()
                    & 3,
                1
            );
            assert_eq!(rig.command(false, 5, 0, IOCQ, 1 | (15 << 16), 1), 0);
            assert_eq!(
                rig.command(false, 1, 0, IOSQ, 1 | (15 << 16), 1 | (1 << 16)),
                0
            );
            rig
        }
        fn mmio(&mut self, off: u64, width: AccessWidth, value: u64) {
            self.bus
                .write_physical(Addr::new(NVME_MMIO_BASE + off), width, value, |_| {})
                .unwrap();
        }
        fn write(&mut self, addr: u64, bytes: &[u8]) {
            for (i, byte) in bytes.iter().enumerate() {
                self.bus
                    .write_physical(
                        Addr::new(addr + i as u64),
                        AccessWidth::Byte,
                        u64::from(*byte),
                        |_| {},
                    )
                    .unwrap();
            }
        }
        fn read(&mut self, addr: u64, len: usize) -> Vec<u8> {
            (0..len)
                .map(|i| {
                    self.bus
                        .read_physical(Addr::new(addr + i as u64), AccessWidth::Byte)
                        .unwrap() as u8
                })
                .collect()
        }
        fn command(
            &mut self,
            io: bool,
            opcode: u8,
            nsid: u32,
            prp: u64,
            cdw10: u32,
            cdw11: u32,
        ) -> u16 {
            let index = if io { self.io } else { self.admin };
            assert!(index < 15); // This focused test does not wrap queues.
            let cid = index + 1;
            let mut sqe = [0u8; 64];
            sqe[0..4].copy_from_slice(&(u32::from(opcode) | (u32::from(cid) << 16)).to_le_bytes());
            sqe[4..8].copy_from_slice(&nsid.to_le_bytes());
            sqe[24..32].copy_from_slice(&prp.to_le_bytes());
            sqe[40..44].copy_from_slice(&cdw10.to_le_bytes());
            sqe[44..48].copy_from_slice(&cdw11.to_le_bytes());
            self.write((if io { IOSQ } else { ASQ }) + u64::from(index) * 64, &sqe);
            self.mmio(
                if io { 0x1008 } else { 0x1000 },
                AccessWidth::Dword,
                u64::from(index + 1),
            );
            self.handle.service(&mut self.bus, |_| {});
            let cqe = self.read((if io { IOCQ } else { ACQ }) + u64::from(index) * 16, 16);
            assert_eq!(u16::from_le_bytes(cqe[12..14].try_into().unwrap()), cid);
            assert_eq!(
                u16::from_le_bytes(cqe[10..12].try_into().unwrap()),
                u16::from(io)
            );
            let status = u16::from_le_bytes(cqe[14..16].try_into().unwrap());
            assert_eq!(status & 1, 1, "completion phase");
            if io {
                self.io += 1;
            } else {
                self.admin += 1;
            }
            self.mmio(
                if io { 0x100c } else { 0x1004 },
                AccessWidth::Dword,
                u64::from(index + 1),
            );
            status & !1
        }
        fn read_sector(&mut self, lba: usize) -> Vec<u8> {
            assert_eq!(self.command(true, 2, 1, DATA, lba as u32, 0), 0);
            self.read(DATA, 512)
        }
    }
    fn manifest() -> ReleaseManifest<'static> {
        ReleaseManifest {
            release: "test-1".into(),
            files: TOOLS_PATHS
                .iter()
                .enumerate()
                .map(|(i, p)| (*p, Sha256::digest(format!("synthetic tool {i}")).into()))
                .collect(),
        }
    }
    fn fixture(dir: &Dir) -> (PathBuf, Vec<u8>, ToolsDiskSnapshot) {
        let json = tools_manifest(dir);
        let manifest_path = dir.put("tools.json", &serde_json::to_vec(&json).unwrap());
        let image = dir.path("tools.raw");
        assert_eq!(
            tool(&[&"make-tools-disk", &manifest_path, &image]).exit,
            Exit::Ok
        );
        let bytes = std::fs::read(&image).unwrap();
        let digest = Sha256::digest(&bytes).into();
        let snapshot = ToolsDiskSnapshot::capture(&image, &digest, &manifest()).unwrap();
        (image, bytes, snapshot)
    }
    #[test]
    fn generated_tools_disk_is_read_only_through_nvme() {
        let dir = Dir::new();
        let (image, original, snapshot) = fixture(&dir);
        let before = Sha256::digest(&original);
        let mut rig = Rig::new(snapshot);
        assert_eq!(rig.command(false, 6, 1, DATA, 0, 0), 0);
        let namespace = rig.read(DATA, 4096);
        assert_eq!(namespace[99] & 1, 1, "NSATTR write protected");
        for (offset, name) in [(0, "NSZE"), (8, "NCAP"), (16, "NUSE")] {
            let sectors = u64::from_le_bytes(namespace[offset..offset + 8].try_into().unwrap());
            assert_eq!(sectors, (original.len() / 512) as u64, "{name}");
        }
        assert_eq!(namespace[130], 9, "LBAF0 LBADS: 512-byte sectors");
        assert_eq!(rig.read_sector(1), original[512..1024]);
        assert_eq!(&rig.read_sector(1)[..8], b"EFI PART");
        let installer = original
            .windows(b"synthetic tool 2".len())
            .position(|w| w == b"synthetic tool 2")
            .unwrap();
        let lba = installer / 512;
        assert_eq!(rig.read_sector(lba), original[lba * 512..(lba + 1) * 512]);
        rig.write(DATA, &[0x5a; 512]);
        let status = rig.command(true, 1, 1, DATA, lba as u32, 0);
        assert_eq!((status >> 1) & 0x7ff, 0x20, "SCT 0, SC 0x20");
        assert_ne!(status & (1 << 15), 0, "DNR");
        assert_eq!(rig.command(true, 0, 1, 0, 0, 0), 0);
        assert_eq!(rig.read_sector(lba), original[lba * 512..(lba + 1) * 512]);
        assert_eq!(Sha256::digest(std::fs::read(image).unwrap()), before);
    }
    #[test]
    fn nvme_reads_captured_bytes_after_source_changes() {
        let dir = Dir::new();
        let (image, original, snapshot) = fixture(&dir);
        std::fs::write(image, vec![0; original.len()]).unwrap();
        let mut rig = Rig::new(snapshot);
        assert_eq!(rig.read_sector(1), original[512..1024]);
        assert_eq!(&rig.read_sector(1)[..8], b"EFI PART");
    }
    #[test]
    fn descriptor_capture_survives_path_replacement_and_source_mutation() {
        use std::io::{Seek, SeekFrom};
        let dir = Dir::new();
        let (image, original, _) = fixture(&dir);
        let digest = Sha256::digest(&original).into();
        let mut file = std::fs::File::open(&image).unwrap();
        file.seek(SeekFrom::Start(512)).unwrap();
        let old_path = dir.path("original.raw");
        std::fs::rename(&image, &old_path).unwrap();
        std::fs::write(&image, vec![0; original.len()]).unwrap();
        let snapshot = ToolsDiskSnapshot::capture_file(file, &digest, &manifest()).unwrap();
        std::fs::write(old_path, vec![0; original.len()]).unwrap();
        let mut rig = Rig::new(snapshot);
        assert_eq!(rig.read_sector(1), original[512..1024]);
    }

    #[test]
    fn descriptor_capture_failures_leave_controller_unattached() {
        let dir = Dir::new();
        let (image, _, _) = fixture(&dir);
        let mut rig = Rig::with_setup(|handle| {
            let writable = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&image)
                .unwrap();
            let failed = ToolsDiskSnapshot::capture_file(writable, &[0; 32], &manifest());
            assert!(matches!(failed, Err(SnapshotError::NotReadOnly)));
            if let Ok(snapshot) = failed {
                snapshot.attach(handle).unwrap();
            }
            let failed = ToolsDiskSnapshot::capture_file(
                std::fs::File::open(&image).unwrap(),
                &[0; 32],
                &manifest(),
            );
            assert!(matches!(
                failed,
                Err(SnapshotError::Verify(VerifyError::Corrupt(
                    "image_hash_mismatch"
                )))
            ));
            if let Ok(snapshot) = failed {
                snapshot.attach(handle).unwrap();
            }
            let failed = ToolsDiskSnapshot::capture_file(
                std::fs::File::open(&dir.0).unwrap(),
                &[0; 32],
                &manifest(),
            );
            assert!(matches!(failed, Err(SnapshotError::NotRegularFile)));
            if let Ok(snapshot) = failed {
                snapshot.attach(handle).unwrap();
            }
        });
        let status = rig.command(true, 2, 1, DATA, 1, 0);
        assert_eq!((status >> 1) & 0x7ff, 0x82, "Namespace Not Ready");
    }
}
