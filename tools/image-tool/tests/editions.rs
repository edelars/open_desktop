//! `install-editions --iso`: the edition list of `sources/install.wim`, on a
//! synthetic ISO whose only large file is a small WIM with an XML resource.

use od_image_tool::{Exit, Run, run};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "od-image-tool-editions-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).expect("temporary directory");
        Self(path)
    }

    fn put(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, bytes).expect("write");
        path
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

fn editions(iso: &Path) -> Run {
    tool(&[&"install-editions", &"--iso", &iso])
}

fn both32(value: u32) -> [u8; 8] {
    let mut out = [0; 8];
    out[..4].copy_from_slice(&value.to_le_bytes());
    out[4..].copy_from_slice(&value.to_be_bytes());
    out
}

fn record(lba: u32, length: u32, directory: bool, name: &[u8]) -> Vec<u8> {
    let mut row = vec![0; 33];
    row[2..10].copy_from_slice(&both32(lba));
    row[10..18].copy_from_slice(&both32(length));
    row[25] = if directory { 2 } else { 0 };
    row[28..32].copy_from_slice(&[1, 0, 0, 1]);
    row[32] = name.len() as u8;
    row.extend_from_slice(name);
    if name.len().is_multiple_of(2) {
        row.push(0);
    }
    row[0] = row.len() as u8;
    row
}

/// An ISO 9660 volume with `SOURCES\<name>` of the given bytes.
fn iso(name: &[u8], bytes: &[u8]) -> Vec<u8> {
    let blocks = 20 + bytes.len().div_ceil(2048);
    let mut iso = vec![0u8; blocks * 2048];
    let root = record(18, 2048, true, &[0]);
    let mut pvd = vec![0u8; 2048];
    pvd[0] = 1;
    pvd[1..6].copy_from_slice(b"CD001");
    pvd[6] = 1;
    pvd[80..88].copy_from_slice(&both32(blocks as u32));
    pvd[120..124].copy_from_slice(&[1, 0, 0, 1]);
    pvd[124..128].copy_from_slice(&[1, 0, 0, 1]);
    pvd[128..132].copy_from_slice(&[0, 8, 8, 0]);
    pvd[156..156 + root.len()].copy_from_slice(&root);
    pvd[881] = 1;
    iso[16 * 2048..17 * 2048].copy_from_slice(&pvd);
    iso[17 * 2048..17 * 2048 + 7].copy_from_slice(&[255, b'C', b'D', b'0', b'0', b'1', 1]);
    let mut put = |sector: usize, rows: &[Vec<u8>]| {
        let mut at = sector * 2048;
        for row in rows {
            iso[at..at + row.len()].copy_from_slice(row);
            at += row.len();
        }
    };
    put(
        18,
        &[
            root,
            record(18, 2048, true, &[1]),
            record(19, 2048, true, b"SOURCES"),
        ],
    );
    put(
        19,
        &[
            record(19, 2048, true, &[0]),
            record(18, 2048, true, &[1]),
            record(20, bytes.len() as u32, false, name),
        ],
    );
    iso[20 * 2048..20 * 2048 + bytes.len()].copy_from_slice(bytes);
    iso
}

fn wim(xml: &str, images: u32) -> Vec<u8> {
    let mut data = vec![0xff, 0xfe];
    for unit in xml.encode_utf16() {
        data.extend_from_slice(&unit.to_le_bytes());
    }
    let mut bytes = vec![0; 208];
    bytes[..8].copy_from_slice(b"MSWIM\0\0\0");
    bytes[8..12].copy_from_slice(&208u32.to_le_bytes());
    bytes[44..48].copy_from_slice(&images.to_le_bytes());
    let len = data.len() as u64;
    bytes[72..80].copy_from_slice(&len.to_le_bytes());
    bytes[80..88].copy_from_slice(&208u64.to_le_bytes());
    bytes[88..96].copy_from_slice(&len.to_le_bytes());
    bytes.extend_from_slice(&data);
    bytes
}

const XML: &str = "<WIM>\
<IMAGE INDEX=\"1\"><NAME>Windows 11 Home</NAME><WINDOWS><EDITIONID>Core</EDITIONID>\
<VERSION><BUILD>26100</BUILD><SPBUILD>1</SPBUILD></VERSION></WINDOWS></IMAGE>\
<IMAGE INDEX=\"2\"><NAME>Windows 11 Pro&#10;x</NAME><WINDOWS><EDITIONID>Professional</EDITIONID></WINDOWS></IMAGE>\
</WIM>";

#[test]
fn editions_are_listed_with_their_build_when_the_image_states_it() {
    let dir = Dir::new();
    let path = dir.put("a.iso", &iso(b"INSTALL.WIM;1", &wim(XML, 2)));
    let run = editions(&path);
    assert_eq!(run.exit, Exit::Ok, "{}", run.stdout);
    assert_eq!(
        run.stdout,
        "command=install-editions\n\
         editions=2\n\
         edition.1.name=Windows 11 Home\n\
         edition.1.build=26100.1\n\
         edition.2.name=Windows 11 Prox\n"
    );
    assert!(run.stderr.is_empty());
}

#[test]
fn an_iso_without_a_wim_or_with_only_an_esd_is_unsupported() {
    let dir = Dir::new();
    let none = dir.put("none.iso", &iso(b"SETUP.EXE;1", b"x"));
    let run = editions(&none);
    assert_eq!(run.exit, Exit::Unsupported);
    assert!(
        run.stdout.contains("reason=install_image_missing"),
        "{}",
        run.stdout
    );
    let esd = dir.put("esd.iso", &iso(b"INSTALL.ESD;1", &wim(XML, 2)));
    let run = editions(&esd);
    assert_eq!(run.exit, Exit::Unsupported);
    assert!(run.stdout.contains("reason=install_esd"), "{}", run.stdout);
}

#[test]
fn a_damaged_wim_is_corrupt_and_never_a_partial_list() {
    let dir = Dir::new();
    let good = wim(XML, 2);
    for (label, bytes) in [
        ("count", wim(XML, 3)),
        ("cut", good[..good.len() - 20].to_vec()),
        ("short", good[..100].to_vec()),
    ] {
        let path = dir.put(&format!("{label}.iso"), &iso(b"INSTALL.WIM;1", &bytes));
        let run = editions(&path);
        assert_eq!(run.exit, Exit::Corrupt, "{label}: {}", run.stdout);
        assert!(!run.stdout.contains("editions="), "{label}");
    }
}

#[test]
fn missing_or_repeated_arguments_are_usage_errors_and_a_missing_file_is_io() {
    let dir = Dir::new();
    assert_eq!(tool(&[&"install-editions"]).exit, Exit::Usage);
    assert_eq!(
        tool(&[&"install-editions", &"--iso", &"a", &"--iso", &"b"]).exit,
        Exit::Usage
    );
    assert_eq!(tool(&[&"install-editions", &"extra"]).exit, Exit::Usage);
    let run = editions(&dir.0.join("absent.iso"));
    assert_eq!(run.exit, Exit::Io, "{}", run.stdout);
}

fn xml_of(names: &[String]) -> String {
    let mut xml = String::from("<WIM>");
    for (number, name) in names.iter().enumerate() {
        xml.push_str(&format!(
            "<IMAGE INDEX=\"{}\"><NAME>{name}</NAME></IMAGE>",
            number + 1
        ));
    }
    xml.push_str("</WIM>");
    xml
}

#[test]
fn line_and_paragraph_separators_in_an_edition_name_do_not_start_a_report_line() {
    let dir = Dir::new();
    let names = vec!["Home\u{2028}build=1.1\u{2029}x\u{85}y".to_owned()];
    let path = dir.put("sep.iso", &iso(b"INSTALL.WIM;1", &wim(&xml_of(&names), 1)));
    let run = editions(&path);
    assert_eq!(run.exit, Exit::Ok, "{}", run.stdout);
    assert_eq!(
        run.stdout,
        "command=install-editions\neditions=1\nedition.1.name=Home build=1.1 xy\n"
    );
    // Python's `str.splitlines` splits on those characters: nothing may remain.
    assert!(!run.stdout.contains(['\u{2028}', '\u{2029}', '\u{85}']));
}

#[test]
fn a_report_cut_at_the_size_limit_cuts_at_a_character_boundary() {
    let dir = Dir::new();
    // Three-byte characters; different name lengths move the cut across every
    // position inside a character at least once.
    for width in 60..64 {
        let names: Vec<String> = (0..40).map(|_| "\u{20ac}".repeat(width)).collect();
        let path = dir.put(
            &format!("cut{width}.iso"),
            &iso(b"INSTALL.WIM;1", &wim(&xml_of(&names), 40)),
        );
        let run = editions(&path);
        assert_eq!(run.exit, Exit::Ok, "{width}: {}", run.stdout);
        assert!(run.stdout.ends_with("\ntruncated\n"), "{width}");
        assert!(
            run.stdout.len() <= od_image_tool::MAX_REPORT_BYTES,
            "{width}"
        );
    }
}
