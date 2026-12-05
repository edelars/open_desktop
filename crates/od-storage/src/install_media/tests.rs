//! One-pass conversion, progress and cancellation, and the edition list, on
//! synthetic ISO volumes.

use super::*;
use crate::testing::memory::MemoryStorage;

const IDENTITY: u64 = 0x5eed_0f1d;
const DISK_START: usize = gpt::PARTITION_START as usize * 512;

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
    if name.len().is_multiple_of(2) {
        row.push(0);
    }
    row[0] = row.len() as u8;
    row
}

/// An ISO 9660 volume whose only directory is `SOURCES`, holding `files`
/// (ISO names such as `SETUP.EXE;1`).
fn iso(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut at = 20;
    let mut rows = vec![record(19, 2048, true, &[0]), record(18, 2048, true, &[1])];
    let mut placed = Vec::new();
    for (name, bytes) in files {
        rows.push(record(at, bytes.len() as u32, false, name.as_bytes()));
        placed.push((at as usize, *bytes));
        at += bytes.len().div_ceil(2048) as u32;
    }
    let blocks = at as usize;
    let mut iso = vec![0u8; blocks * 2048];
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
    iso[16 * 2048..17 * 2048].copy_from_slice(&pvd);
    iso[17 * 2048..17 * 2048 + 7].copy_from_slice(&[255, b'C', b'D', b'0', b'0', b'1', 1]);
    let mut put = |sector: usize, rows: &[Vec<u8>]| {
        let mut offset = sector * 2048;
        for row in rows {
            iso[offset..offset + row.len()].copy_from_slice(row);
            offset += row.len();
        }
    };
    put(
        18,
        &[
            root.clone(),
            record(18, 2048, true, &[1]),
            record(19, 2048, true, b"SOURCES"),
        ],
    );
    put(19, &rows);
    for (sector, bytes) in placed {
        iso[sector * 2048..sector * 2048 + bytes.len()].copy_from_slice(bytes);
    }
    iso
}

fn readable(bytes: &[u8]) -> CheckedStorage<MemoryStorage> {
    CheckedStorage::new(MemoryStorage::new_read_only(bytes)).unwrap()
}

fn destination() -> CheckedStorage<MemoryStorage> {
    let mut capabilities = StorageCapabilities::read_write(u64::MAX >> 1);
    capabilities.file_durability = true;
    let mut backend = MemoryStorage::with_capabilities(&[], capabilities);
    backend.set_flush_file_ok();
    CheckedStorage::new(backend).unwrap()
}

fn written(media: &InstallMedia, source: &CheckedStorage<MemoryStorage>) -> Vec<u8> {
    let mut target = destination();
    media
        .write_and_verify(source, &mut target, IDENTITY)
        .unwrap();
    target.into_backend().ok().unwrap().bytes().to_vec()
}

/// The sequence of steps that one pass replaces: `from_iso`, then one
/// `from_converted_disk` per added file, each over the disk the step before
/// wrote.
fn chain(iso: &[u8], files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut disk = written(
        &InstallMedia::from_iso(&readable(iso)).unwrap(),
        &readable(iso),
    );
    for (path, bytes) in files {
        let mut joined = disk.clone();
        joined.extend_from_slice(bytes);
        let source = readable(&joined);
        let add = [AddedFile {
            path,
            source_offset: disk.len() as u64,
            length: bytes.len() as u64,
        }];
        let media = InstallMedia::from_converted_disk(&source, disk.len() as u64, &add).unwrap();
        disk = written(&media, &source);
    }
    disk
}

fn one_pass(iso: &[u8], files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut joined = iso.to_vec();
    let mut added = Vec::new();
    for (path, bytes) in files {
        added.push(AddedFile {
            path,
            source_offset: joined.len() as u64,
            length: bytes.len() as u64,
        });
        joined.extend_from_slice(bytes);
    }
    let source = readable(&joined);
    let media = InstallMedia::from_iso_with_files(&source, iso.len() as u64, &added).unwrap();
    written(&media, &source)
}

fn setup_iso() -> Vec<u8> {
    iso(&[("SETUP.EXE;1", &[0x4d; 5000])])
}

#[test]
fn one_pass_writes_the_bytes_of_the_old_sequence() {
    let iso = setup_iso();
    let files: [(&str, &[u8]); 3] = [
        ("sources/Autounattend.xml", b"<unattend/>"),
        ("sources/payload.bin", &[7; 3000]),
        ("sources/last.txt", b""),
    ];
    let old = chain(&iso, &files);
    let new = one_pass(&iso, &files);
    assert!(old == new, "one pass must write the same disk");
    // Fewer additions are the same as well, including none.
    for count in 0..files.len() {
        assert!(chain(&iso, &files[..count]) == one_pass(&iso, &files[..count]));
    }
}

#[test]
fn one_pass_follows_the_cluster_size_that_each_step_of_the_old_sequence_chose() {
    let iso = setup_iso();
    // The ISO and its first conversion are below 64 MiB (512-byte clusters);
    // the second step's input is above it (4 KiB clusters).
    let big = vec![0x5a; 40 << 20];
    let files: [(&str, &[u8]); 2] = [
        ("sources/big.bin", &big),
        ("sources/after.txt", b"after the big one"),
    ];
    let old = chain(&iso, &files);
    let new = one_pass(&iso, &files);
    assert_eq!(old[DISK_START + 13], 8, "the case must cross the threshold");
    assert!(old == new, "one pass must write the same disk");
}

#[test]
fn one_pass_refuses_what_the_old_sequence_refuses() {
    let iso = setup_iso();
    let check = |path: &'static str, reason: &str| {
        let mut joined = iso.clone();
        joined.extend_from_slice(b"x");
        let source = readable(&joined);
        let add = [AddedFile {
            path,
            source_offset: iso.len() as u64,
            length: 1,
        }];
        let error = InstallMedia::from_iso_with_files(&source, iso.len() as u64, &add)
            .err()
            .expect("refused");
        assert!(
            matches!(error, ImportError::Unsupported(r) if r == reason),
            "{path}: {error:?}"
        );
    };
    check("missing/a.txt", "media_directory_missing");
    check("SOURCES/setup.exe", "media_file_exists");
    check("sources/bad:name", "media_path");
    // The same file twice: the second is refused.
    let mut joined = iso.clone();
    joined.extend_from_slice(b"xy");
    let source = readable(&joined);
    let twice = [
        AddedFile {
            path: "sources/a",
            source_offset: iso.len() as u64,
            length: 1,
        },
        AddedFile {
            path: "SOURCES/A",
            source_offset: iso.len() as u64 + 1,
            length: 1,
        },
    ];
    assert!(matches!(
        InstallMedia::from_iso_with_files(&source, iso.len() as u64, &twice),
        Err(ImportError::Unsupported("media_file_exists"))
    ));
}

#[test]
fn a_file_range_outside_the_source_is_refused() {
    let iso = setup_iso();
    let source = readable(&iso);
    let add = [AddedFile {
        path: "sources/a",
        source_offset: iso.len() as u64,
        length: 10,
    }];
    assert!(InstallMedia::from_iso_with_files(&source, iso.len() as u64, &add).is_err());
    assert!(InstallMedia::from_iso_with_files(&source, iso.len() as u64 + 1, &[]).is_err());
}

#[test]
fn composite_source_reads_across_its_pieces() {
    let mut composite = CompositeSource::<MemoryStorage>::new();
    assert!(composite.is_empty());
    assert_eq!(composite.push_bytes(b"abc".to_vec()), 0);
    assert_eq!(
        composite.push_backend(MemoryStorage::new_read_only(b"0123456789"), 6),
        3
    );
    assert_eq!(composite.push_bytes(Vec::new()), 9);
    assert_eq!(composite.push_bytes(b"xyz".to_vec()), 9);
    let borrowed = *b"!?";
    assert_eq!(composite.push_slice(&borrowed), 12);
    assert_eq!(composite.len(), 14);
    let checked = CheckedStorage::new(composite).unwrap();
    let mut all = [0; 14];
    checked.read_exact_at(0, &mut all).unwrap();
    assert_eq!(&all, b"abc012345xyz!?");
    let mut beyond = [0; 1];
    assert!(checked.read_exact_at(14, &mut beyond).is_err());
}

#[test]
fn composite_source_converts_like_a_flat_source() {
    let iso = setup_iso();
    let files: [(&str, &[u8]); 1] = [("sources/a.txt", b"hello")];
    let mut composite = CompositeSource::<MemoryStorage>::new();
    composite.push_backend(MemoryStorage::new_read_only(&iso), iso.len() as u64);
    let offset = composite.push_bytes(b"hello".to_vec());
    let source = CheckedStorage::new(composite).unwrap();
    let add = [AddedFile {
        path: files[0].0,
        source_offset: offset,
        length: 5,
    }];
    let media = InstallMedia::from_iso_with_files(&source, iso.len() as u64, &add).unwrap();
    let mut target = destination();
    media
        .write_and_verify(&source, &mut target, IDENTITY)
        .unwrap();
    let bytes = target.into_backend().ok().unwrap().bytes().to_vec();
    assert!(bytes == one_pass(&iso, &files));
}

fn observed(
    media: &InstallMedia,
    source: &CheckedStorage<MemoryStorage>,
    mut observer: impl FnMut(WriteProgress) -> ControlFlow<()>,
) -> (Result<(), ImportError>, CheckedStorage<MemoryStorage>) {
    let mut target = destination();
    let result = media.write_and_verify_observed(source, &mut target, IDENTITY, &mut observer);
    (result, target)
}

fn progress_fixture() -> (InstallMedia, CheckedStorage<MemoryStorage>) {
    let iso = setup_iso();
    let big = vec![9; 3 << 20];
    let mut joined = iso.clone();
    joined.extend_from_slice(&big);
    let source = readable(&joined);
    let add = [AddedFile {
        path: "sources/big.bin",
        source_offset: iso.len() as u64,
        length: big.len() as u64,
    }];
    let media = InstallMedia::from_iso_with_files(&source, iso.len() as u64, &add).unwrap();
    (media, source)
}

#[test]
fn progress_reports_both_phases_in_order_up_to_the_total() {
    let (media, source) = progress_fixture();
    let mut reports = Vec::new();
    let (result, _) = observed(&media, &source, |report| {
        reports.push(report);
        ControlFlow::Continue(())
    });
    result.unwrap();
    let total = reports[0].total;
    assert!(total > 3 << 20 && total <= media.disk_bytes());
    let split = reports
        .iter()
        .position(|report| report.phase == WritePhase::Verify)
        .expect("verify phase");
    for phase in [&reports[..split], &reports[split..]] {
        assert_eq!(phase[0].done, 0, "a phase starts at zero");
        assert_eq!(phase.last().unwrap().done, total, "and ends at the total");
        assert!(phase.iter().all(|report| report.total == total));
        assert!(phase.windows(2).all(|pair| pair[0].done < pair[1].done));
        assert!(phase.len() >= 4, "a report about every MiB: {phase:?}");
    }
    assert!(
        reports[..split]
            .iter()
            .all(|report| report.phase == WritePhase::Write)
    );
}

#[test]
fn cancelling_in_either_phase_stops_without_further_io() {
    let (media, source) = progress_fixture();
    for phase in [WritePhase::Write, WritePhase::Verify] {
        let mut after_cancel = 0;
        let mut cancelled = false;
        let (result, target) = observed(&media, &source, |report| {
            if cancelled {
                after_cancel += 1;
            }
            if report.phase == phase && report.done >= 1 << 20 {
                cancelled = true;
                return ControlFlow::Break(());
            }
            ControlFlow::Continue(())
        });
        let error = result.expect_err("cancelled");
        assert!(error.is_cancelled(), "{error:?}");
        assert_eq!(after_cancel, 0, "the observer is not called again");
        if phase == WritePhase::Write {
            // Nothing past the cancel point was written: the 3 MiB file is
            // not complete in the destination.
            let bytes = target.into_backend().ok().unwrap().bytes().to_vec();
            assert!(bytes.iter().filter(|byte| **byte == 9).count() < 3 << 20);
        }
    }
}

#[test]
fn cancelling_at_the_first_report_writes_no_data() {
    let (media, source) = progress_fixture();
    let (result, target) = observed(&media, &source, |_| ControlFlow::Break(()));
    assert!(result.unwrap_err().is_cancelled());
    let bytes = target.into_backend().ok().unwrap().bytes().to_vec();
    assert!(bytes.iter().all(|byte| *byte == 0));
}

#[test]
fn the_plain_write_and_verify_is_the_observed_one_without_an_observer() {
    let (media, source) = progress_fixture();
    let plain = written(&media, &source);
    let (result, target) = observed(&media, &source, |_| ControlFlow::Continue(()));
    result.unwrap();
    assert!(plain == target.into_backend().ok().unwrap().bytes());
}

fn xml(text: &str) -> Vec<u8> {
    let mut bytes = vec![0xff, 0xfe];
    for unit in text.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes
}

const XML_TWO_IMAGES: &str = "<WIM><TOTALBYTES>42</TOTALBYTES>\
<IMAGE INDEX=\"1\"><NAME>Windows 11 Home</NAME><DESCRIPTION>Windows 11 Home</DESCRIPTION>\
<DISPLAYNAME>Windows 11 Home</DISPLAYNAME><WINDOWS><ARCH>9</ARCH><EDITIONID>Core</EDITIONID>\
<VERSION><MAJOR>10</MAJOR><BUILD>26100</BUILD><SPBUILD>1</SPBUILD></VERSION></WINDOWS></IMAGE>\
<IMAGE INDEX=\"2\"><NAME>Windows 11 Pro</NAME><DESCRIPTION>Pro &amp; more &#x41;</DESCRIPTION>\
<WINDOWS><EDITIONID>Professional</EDITIONID></WINDOWS></IMAGE></WIM>";

/// A WIM that has an XML resource and `images` as the header's image count.
fn wim(xml_bytes: &[u8], images: u32) -> Vec<u8> {
    let mut bytes = vec![0; 208];
    bytes[..8].copy_from_slice(b"MSWIM\0\0\0");
    bytes[8..12].copy_from_slice(&208u32.to_le_bytes());
    bytes[44..48].copy_from_slice(&images.to_le_bytes());
    let len = xml_bytes.len() as u64;
    bytes[72..80].copy_from_slice(&len.to_le_bytes());
    bytes[80..88].copy_from_slice(&208u64.to_le_bytes());
    bytes[88..96].copy_from_slice(&len.to_le_bytes());
    bytes.extend_from_slice(xml_bytes);
    bytes
}

fn editions_of(files: &[(&str, &[u8])]) -> Result<Vec<Edition>, ImportError> {
    install_editions(&readable(&iso(files)))
}

#[test]
fn editions_are_read_from_the_install_wim_without_unpacking() {
    let image = wim(&xml(XML_TWO_IMAGES), 2);
    let editions = editions_of(&[("SETUP.EXE;1", b"x"), ("INSTALL.WIM;1", &image)]).unwrap();
    assert_eq!(
        editions,
        vec![
            Edition {
                index: 1,
                name: "Windows 11 Home".into(),
                display_name: Some("Windows 11 Home".into()),
                description: Some("Windows 11 Home".into()),
                edition_id: Some("Core".into()),
                build: Some("26100.1".into()),
            },
            Edition {
                index: 2,
                name: "Windows 11 Pro".into(),
                display_name: None,
                description: Some("Pro & more A".into()),
                edition_id: Some("Professional".into()),
                build: None,
            },
        ]
    );
    assert_eq!(editions[0].label(), "Windows 11 Home");
    assert_eq!(editions[1].label(), "Windows 11 Pro");
}

#[test]
fn a_missing_or_esd_install_image_is_a_typed_error() {
    assert!(matches!(
        editions_of(&[("SETUP.EXE;1", b"x")]),
        Err(ImportError::Unsupported("install_image_missing"))
    ));
    let image = wim(&xml(XML_TWO_IMAGES), 2);
    assert!(matches!(
        editions_of(&[("INSTALL.ESD;1", &image)]),
        Err(ImportError::Unsupported("install_esd"))
    ));
}

#[test]
fn a_damaged_wim_is_refused_with_a_reason() {
    let good = wim(&xml(XML_TWO_IMAGES), 2);
    let cases: [(Vec<u8>, &str); 7] = [
        (good[..100].to_vec(), "wim_header"),
        (good[..good.len() - 10].to_vec(), "wim_resource_bounds"),
        (wim(&xml(XML_TWO_IMAGES), 3), "wim_image_count"),
        (
            wim(&xml("<WIM><IMAGE INDEX=\"1\"><NAME>cut"), 1),
            "wim_image_count",
        ),
        (wim(&[0xff], 1), "wim_metadata_length"),
        // Indexes must be exactly 1..=count, each once.
        (
            wim(
                &xml(
                    "<WIM><IMAGE INDEX=\"1\"><NAME>a</NAME></IMAGE><IMAGE INDEX=\"1\"><NAME>b</NAME></IMAGE></WIM>",
                ),
                2,
            ),
            "wim_image_index",
        ),
        (
            wim(
                &xml("<WIM><IMAGE INDEX=\"5\"><NAME>a</NAME></IMAGE></WIM>"),
                1,
            ),
            "wim_image_index",
        ),
    ];
    for (image, reason) in cases {
        let result = editions_of(&[("INSTALL.WIM;1", &image)]);
        let error = result.expect_err(reason);
        assert!(
            matches!(error, ImportError::Corrupt(r) | ImportError::Unsupported(r) if r == reason),
            "{reason}: {error:?}"
        );
    }
    let mut not_wim = good.clone();
    not_wim[0] = b'X';
    assert!(matches!(
        editions_of(&[("INSTALL.WIM;1", &not_wim)]),
        Err(ImportError::Unsupported("wim_profile"))
    ));
    let mut no_bom = wim(b"<\0W\0I\0M\0>\0", 0);
    no_bom[208..].copy_from_slice(b"<\0W\0I\0M\0>\0");
    assert!(matches!(
        editions_of(&[("INSTALL.WIM;1", &no_bom)]),
        Err(ImportError::Unsupported("wim_xml_encoding"))
    ));
}

#[test]
fn the_xml_parser_survives_garbage_and_every_truncation() {
    let full = xml(XML_TWO_IMAGES);
    assert_eq!(parse_editions_xml(&full).len(), 2);
    for end in 0..=full.len() {
        let parsed = parse_editions_xml(&full[..end]);
        assert!(parsed.len() <= 2);
        assert!(parsed.iter().all(|edition| edition.index != 0));
    }
    // Cut inside the second image: only the first, complete one is listed.
    let cut = xml(&XML_TWO_IMAGES[..XML_TWO_IMAGES.len() - 40]);
    let parsed = parse_editions_xml(&cut);
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0].index, 1);

    for garbage in [
        &b""[..],
        &b"\xff"[..],
        &b"\xff\xfe"[..],
        &b"\xff\xfe<"[..],
        &[0xff, 0xfe, 0x00, 0xd8, 0x3c, 0x00][..], // a lone surrogate, then "<"
        &[0u8; 64][..],
        &[0xffu8; 64][..],
    ] {
        let _ = parse_editions_xml(garbage);
    }
    for text in [
        "<IMAGE INDEX=\"1\"",
        "<IMAGE INDEX=\"1\"><NAME><![CDATA[never closed",
        "<IMAGE INDEX=\"x\"><NAME>a</NAME></IMAGE>",
        "<IMAGE INDEX=\"0\"><NAME>a</NAME></IMAGE>",
        "<IMAGE INDEX=\"1\"/>",
        "<IMAGE INDEX='3'><NAME>q &bogus; &#xZZ; &#1114112;</NAME></IMAGE>",
        "<!-- <IMAGE INDEX=\"1\"> --><?x?><IMAGE INDEX=\"4\"><NAME><![CDATA[a<b]]></NAME></IMAGE>",
        "</IMAGE></NAME><<<>>>&&&;;;",
    ] {
        let parsed = parse_editions_xml(&xml(text));
        assert!(parsed.len() <= 1, "{text}: {parsed:?}");
    }
    let odd = parse_editions_xml(&xml(
        "<IMAGE INDEX='3'><NAME>q &bogus; &#xZZ; &#1114112;</NAME></IMAGE>",
    ));
    assert_eq!(odd[0].index, 3);
    assert_eq!(odd[0].name, "q &bogus; &#xZZ; &#1114112;");
    let cdata = parse_editions_xml(&xml(
        "<!-- <IMAGE INDEX=\"1\"> --><IMAGE INDEX=\"4\"><NAME><![CDATA[a<b]]></NAME></IMAGE>",
    ));
    assert_eq!(cdata.len(), 1);
    assert_eq!(cdata[0].name, "a<b");
}

#[test]
fn field_text_is_bounded_and_nested_names_are_not_taken() {
    let long = "n".repeat(5000);
    let text = format!(
        "<IMAGE INDEX=\"1\"><NAME>{long}</NAME><WINDOWS><NAME>inner</NAME><EDITIONID>A</EDITIONID>\
         <EDITIONID>B</EDITIONID></WINDOWS></IMAGE>"
    );
    let parsed = parse_editions_xml(&xml(&text));
    assert_eq!(parsed[0].name.len(), 256);
    assert_eq!(parsed[0].edition_id.as_deref(), Some("A"));
}

#[test]
fn control_characters_are_cut_out_of_field_text_even_when_written_as_references() {
    let text =
        "<IMAGE INDEX=\"1\"><NAME>Win&#7;dows&#10; 11&#x9;&#133;&#127; Pro\u{85}</NAME></IMAGE>";
    let parsed = parse_editions_xml(&xml(text));
    assert_eq!(parsed[0].name, "Windows 11 Pro");
    // The limit cuts at a character boundary, whatever the characters are.
    let euros = "\u{20ac}".repeat(200);
    let text = format!("<IMAGE INDEX=\"1\"><NAME>{euros}</NAME></IMAGE>");
    let name = parse_editions_xml(&xml(&text)).remove(0).name;
    assert!(name.len() <= 256 && name.len() > 250, "{}", name.len());
    assert!(name.chars().all(|ch| ch == '\u{20ac}'));
}

#[test]
fn a_million_ampersands_are_read_in_linear_time() {
    // Without a `;` in reach each `&` used to scan the rest of the field.
    let amps = "&".repeat(1_000_000);
    let text = format!("<IMAGE INDEX=\"1\"><NAME>{amps}</NAME></IMAGE>");
    let started = std::time::Instant::now();
    let parsed = parse_editions_xml(&xml(&text));
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(parsed[0].name.len(), 256);
    assert!(parsed[0].name.bytes().all(|byte| byte == b'&'));
}

#[test]
fn the_build_needs_both_numbers_inside_windows_version() {
    let image = |inner: &str| {
        parse_editions_xml(&xml(&format!(
            "<IMAGE INDEX=\"1\"><NAME>n</NAME><WINDOWS>{inner}</WINDOWS></IMAGE>"
        )))
        .remove(0)
        .build
    };
    let both = "<VERSION><BUILD>22631</BUILD><SPBUILD>2861</SPBUILD></VERSION>";
    assert_eq!(image(both).as_deref(), Some("22631.2861"));
    assert_eq!(image("<VERSION><BUILD>22631</BUILD></VERSION>"), None);
    assert_eq!(image("<VERSION><SPBUILD>1</SPBUILD></VERSION>"), None);
    assert_eq!(image("<BUILD>1</BUILD><SPBUILD>2</SPBUILD>"), None);
    assert_eq!(
        image("<VERSION><BUILD>x1</BUILD><SPBUILD>1</SPBUILD></VERSION>"),
        None
    );
    assert_eq!(
        image("<VERSION><BUILD></BUILD><SPBUILD>1</SPBUILD></VERSION>"),
        None
    );
    // One image's numbers never leak into the next image.
    let two = parse_editions_xml(&xml(&format!(
        "<IMAGE INDEX=\"1\"><WINDOWS>{both}</WINDOWS></IMAGE>\
         <IMAGE INDEX=\"2\"><WINDOWS><VERSION><BUILD>5</BUILD></VERSION></WINDOWS></IMAGE>"
    )));
    assert_eq!(two[0].build.as_deref(), Some("22631.2861"));
    assert_eq!(two[1].build, None);
}
