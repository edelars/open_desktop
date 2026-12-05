use super::*;
use od_machine::{VirtualClockHandle, XhciConfig, XhciDevice};

fn controller() -> (XhciDevice, XhciHandle) {
    let clock = VirtualClockHandle::new(1_000_000_000).unwrap();
    let (device, handle, _function) = XhciDevice::new_pci(XhciConfig::default(), clock);
    (device, handle)
}

fn key(usage: u8, pressed: bool) -> FirmwareInputRecord {
    FirmwareInputRecord::Key { usage, pressed }
}

fn collect(adapter: &mut InputAdapter, active: bool, epoch: u64) -> Vec<InputEvent> {
    let mut seen = Vec::new();
    adapter.service_at(active, epoch, |events| {
        seen.extend_from_slice(events);
        Ok(())
    });
    seen
}

/// A well-formed 64-byte record of `kind` with the fields the tests vary.
fn bytes(kind: u32, flags: u32, epoch: u64, page: u16, usage: u16, value: u32) -> [u8; 64] {
    let mut raw = [0u8; 64];
    raw[0..4].copy_from_slice(&INPUT_ABI_V1_VERSION.to_le_bytes());
    raw[4..8].copy_from_slice(&64u32.to_le_bytes());
    raw[8..12].copy_from_slice(&kind.to_le_bytes());
    raw[12..16].copy_from_slice(&flags.to_le_bytes());
    raw[16..24].copy_from_slice(&epoch.to_le_bytes());
    raw[24..26].copy_from_slice(&page.to_le_bytes());
    raw[26..28].copy_from_slice(&usage.to_le_bytes());
    raw[28..32].copy_from_slice(&value.to_le_bytes());
    raw
}

#[test]
fn parse_decodes_every_kind_from_bytes() {
    assert_eq!(
        parse_input_record(&bytes(1, 0, 0, 0x07, 0x04, 1)),
        Ok(key(0x04, true))
    );
    assert_eq!(
        parse_input_record(&bytes(1, 0, 0, 0x07, 0xE1, 0)),
        Ok(key(0xE1, false))
    );
    let mut motion = bytes(2, 1, 9, 0, 0, 0);
    motion[32..34].copy_from_slice(&1234u16.to_le_bytes());
    motion[34..36].copy_from_slice(&32767u16.to_le_bytes());
    motion[36..40].copy_from_slice(&(-3i32).to_le_bytes());
    assert_eq!(
        parse_input_record(&motion),
        Ok(FirmwareInputRecord::PointerMotion {
            absolute: Some(AbsolutePointerV1 {
                mode_epoch: 9,
                x: 1234,
                y: 32767
            }),
            wheel: -3,
            pan: 0
        })
    );
    let mut wheel = bytes(2, 0, 0, 0, 0, 0);
    wheel[36..40].copy_from_slice(&5i32.to_le_bytes());
    assert_eq!(
        parse_input_record(&wheel),
        Ok(FirmwareInputRecord::PointerMotion {
            absolute: None,
            wheel: 5,
            pan: 0
        })
    );
    assert_eq!(
        parse_input_record(&bytes(3, 0, 7, 0x09, 2, 1)),
        Ok(FirmwareInputRecord::Button {
            button: 2,
            pressed: true,
            mode_epoch: Some(7)
        })
    );
    assert_eq!(
        parse_input_record(&bytes(3, 0, 0, 0x09, 2, 0)),
        Ok(FirmwareInputRecord::Button {
            button: 2,
            pressed: false,
            mode_epoch: None
        })
    );
    assert_eq!(
        parse_input_record(&bytes(4, 0, 0, 0, 0, 0)),
        Ok(FirmwareInputRecord::FocusLost)
    );
}

#[test]
fn parse_refuses_a_bad_header_in_order() {
    let good = bytes(1, 0, 0, 0x07, 0x04, 1);
    assert_eq!(
        parse_input_record(&good[..63]),
        Err(InputRecordError::Length { actual: 63 })
    );
    assert_eq!(
        parse_input_record(&[0; 65]),
        Err(InputRecordError::Length { actual: 65 })
    );
    let mut bad = good;
    bad[0..4].copy_from_slice(&0x0002_0000u32.to_le_bytes());
    bad[4..8].copy_from_slice(&65u32.to_le_bytes());
    bad[44] = 1;
    // The version is reported first even when the size and the reserved words are wrong too.
    assert_eq!(
        parse_input_record(&bad),
        Err(InputRecordError::Version { found: 0x0002_0000 })
    );
    bad[0..4].copy_from_slice(&INPUT_ABI_V1_VERSION.to_le_bytes());
    assert_eq!(
        parse_input_record(&bad),
        Err(InputRecordError::StructSize { found: 65 })
    );
    bad[4..8].copy_from_slice(&64u32.to_le_bytes());
    assert_eq!(parse_input_record(&bad), Err(InputRecordError::Reserved));
    for last in [44, 47, 60, 63] {
        let mut reserved = good;
        reserved[last] = 0x80;
        assert_eq!(
            parse_input_record(&reserved),
            Err(InputRecordError::Reserved)
        );
    }
}

#[test]
fn parse_refuses_what_the_field_rules_forbid() {
    // Unknown kind, wrong usage page, usage outside the keyboard ranges, a value above 1.
    for raw in [
        bytes(9, 0, 0, 0, 0, 0),
        bytes(1, 0, 0, 0x09, 0x04, 1),
        bytes(1, 0, 0, 0x07, 0x03, 1),
        bytes(1, 0, 0, 0x07, 0x04, 2),
        bytes(3, 0, 0, 0x09, 4, 1),
        bytes(3, 0, 5, 0x09, 1, 0),
        bytes(2, 2, 0, 0, 0, 0),
        bytes(4, 0, 1, 0, 0, 0),
    ] {
        assert_eq!(parse_input_record(&raw), Err(InputRecordError::Invalid));
    }
    // Absolute coordinates are 15-bit; an empty relative record carries nothing.
    let mut far = bytes(2, 1, 1, 0, 0, 0);
    far[32..34].copy_from_slice(&32768u16.to_le_bytes());
    assert_eq!(parse_input_record(&far), Err(InputRecordError::Invalid));
    assert_eq!(
        parse_input_record(&bytes(2, 0, 0, 0, 0, 0)),
        Err(InputRecordError::Invalid)
    );
    // A horizontal pan is well-formed but not deliverable.
    let mut pan = bytes(2, 0, 0, 0, 0, 0);
    pan[36..40].copy_from_slice(&1i32.to_le_bytes());
    pan[40..44].copy_from_slice(&1i32.to_le_bytes());
    assert_eq!(parse_input_record(&pan), Err(InputRecordError::Unsupported));
}

#[test]
fn parse_agrees_with_the_c_abi_decoder_on_every_kind_and_flag_word() {
    // The bytes decoder and the C ABI's `event_to_record` are one rule set: same verdict
    // for a sweep of the fields that select a rule.
    for kind in 0..6u32 {
        for flags in [0u32, 1, 2] {
            for (page, usage) in [(0u16, 0u16), (7, 4), (7, 0xE0), (9, 1), (9, 4)] {
                for value in [0u32, 1, 2] {
                    for epoch in [0u64, 5] {
                        let raw = bytes(kind, flags, epoch, page, usage, value);
                        let direct = event_to_record(event_from_bytes(&raw));
                        let parsed = parse_input_record(&raw);
                        assert_eq!(
                            direct.is_ok(),
                            parsed.is_ok(),
                            "kind {kind} flags {flags} page {page} usage {usage} value {value}"
                        );
                        if let (Ok(direct), Ok(parsed)) = (direct, parsed) {
                            assert_eq!(direct, parsed);
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn counters_follow_the_records_through_admission_and_the_safe_point() {
    let mut adapter = InputAdapter::default();
    assert_eq!(adapter.counters(None), InputCounters::default());
    adapter.enqueue(key(0x04, true), false, 0).unwrap();
    adapter.enqueue(key(0x04, false), false, 0).unwrap();
    // Unsupported event, invalid argument: dropped.
    assert_eq!(
        adapter.enqueue(key(0x01, true), false, 0),
        Err(FirmwareInputError::UnsupportedEvent)
    );
    assert_eq!(
        adapter.enqueue(
            FirmwareInputRecord::PointerMotion {
                absolute: None,
                wheel: 0,
                pan: 0
            },
            false,
            0
        ),
        Err(FirmwareInputError::InvalidArgument)
    );
    // No display mode: an absolute motion is stale at the door.
    let absolute = FirmwareInputRecord::PointerMotion {
        absolute: Some(AbsolutePointerV1 {
            mode_epoch: 1,
            x: 1,
            y: 1,
        }),
        wheel: 0,
        pan: 0,
    };
    assert_eq!(
        adapter.enqueue(absolute, false, 1),
        Err(FirmwareInputError::StaleEvent)
    );
    let counters = adapter.counters(None);
    assert_eq!(
        (counters.accepted, counters.stale, counters.dropped),
        (2, 1, 2)
    );
    // The same motion accepted, then its mode is gone at the safe point: stale again.
    adapter.enqueue(absolute, true, 1).unwrap();
    assert_eq!(adapter.counters(None).accepted, 3);
    let events = collect(&mut adapter, true, 2);
    assert_eq!(
        events,
        [
            InputEvent::Key {
                usage: 0x04,
                pressed: true
            },
            InputEvent::Key {
                usage: 0x04,
                pressed: false
            }
        ]
    );
    assert_eq!(adapter.counters(None).stale, 2);
    assert_eq!(adapter.pending(), 0);
}

#[test]
fn a_full_logical_queue_counts_a_retry_and_keeps_the_records() {
    let mut adapter = InputAdapter::default();
    for _ in 0..INPUT_BATCH_CAPACITY {
        adapter.enqueue(key(0x04, true), false, 0).unwrap();
    }
    assert_eq!(
        adapter.enqueue(key(0x05, true), false, 0),
        Err(FirmwareInputError::QueueFull)
    );
    let counters = adapter.counters(None);
    assert_eq!(counters.accepted, INPUT_BATCH_CAPACITY as u64);
    assert_eq!(counters.queue_full_retries, 1);
    assert_eq!(adapter.pending(), INPUT_BATCH_CAPACITY);
}

#[test]
fn a_full_controller_queue_counts_a_retry_and_the_next_safe_point_finishes() {
    let (_device, xhci) = controller();
    let mut adapter = InputAdapter::default();
    let alternate = |adapter: &mut InputAdapter, count: u16| {
        for index in 0..count {
            let usage = 0x04 + (index % 8) as u8;
            adapter
                .enqueue(key(usage, index % 16 < 8), false, 0)
                .unwrap();
        }
    };
    // 200 events go through in four safe points of at most 64; the controller holds 256.
    alternate(&mut adapter, 200);
    for _ in 0..4 {
        adapter.service(&xhci, false, 0);
    }
    assert_eq!(adapter.pending(), 0);
    assert_eq!(adapter.counters(None).queue_full_retries, 0);
    // Nobody drains the controller: of the next 200 only 56 fit, the 57th is refused at the head.
    alternate(&mut adapter, 200);
    adapter.service(&xhci, false, 0);
    assert_eq!(adapter.pending(), 200 - 56);
    assert_eq!(adapter.counters(None).queue_full_retries, 1);
    adapter.service(&xhci, false, 0);
    assert_eq!(adapter.pending(), 200 - 56, "refused again: the head stays");
    assert_eq!(adapter.counters(None).queue_full_retries, 2);
    assert!(
        xhci.wakeup_pending(),
        "pushed input wakes the owner's service"
    );
}

#[test]
fn one_safe_point_moves_at_most_64_primitive_events_in_order() {
    let mut adapter = InputAdapter::default();
    for index in 0..100u8 {
        adapter
            .enqueue(key(0x04 + index % 8, true), false, 0)
            .unwrap();
        adapter
            .enqueue(key(0x04 + index % 8, false), false, 0)
            .unwrap();
    }
    assert_eq!(collect(&mut adapter, false, 0).len(), 64);
    assert_eq!(adapter.pending(), 200 - 64);
}

#[test]
fn rebind_forgets_held_keys_and_queued_records_but_keeps_the_counters() {
    let mut adapter = InputAdapter::default();
    adapter.enqueue(key(0x04, true), false, 0).unwrap();
    assert_eq!(collect(&mut adapter, false, 0).len(), 1);
    adapter.enqueue(key(0x05, true), false, 0).unwrap();
    adapter.enqueue(key(0x06, true), false, 0).unwrap();
    assert_eq!(adapter.pending(), 2);

    adapter.rebind();
    let counters = adapter.counters(None);
    assert_eq!(adapter.pending(), 0);
    assert_eq!(counters.accepted, 3);
    assert_eq!(counters.dropped, 2, "the two queued records are dropped");

    // The new board holds nothing: releasing "everything held" must send nothing.
    adapter.enqueue_focus_lost().unwrap();
    assert_eq!(adapter.pending(), 0);
    assert!(collect(&mut adapter, false, 0).is_empty());
    // And a press now is tracked from a clean state, not merged with the old one.
    adapter.enqueue(key(0x04, true), false, 0).unwrap();
    adapter
        .enqueue(FirmwareInputRecord::FocusLost, false, 0)
        .unwrap();
    assert_eq!(
        collect(&mut adapter, false, 0),
        [
            InputEvent::Key {
                usage: 0x04,
                pressed: true
            },
            InputEvent::Key {
                usage: 0x04,
                pressed: false
            }
        ]
    );
}

#[test]
fn a_record_with_an_extreme_wheel_is_saturated_and_cannot_pin_the_queue() {
    for wheel in [i32::MAX, i32::MIN] {
        let mut adapter = InputAdapter::default();
        adapter
            .enqueue(
                FirmwareInputRecord::PointerMotion {
                    absolute: None,
                    wheel,
                    pan: 0,
                },
                false,
                0,
            )
            .unwrap();
        adapter.enqueue(key(0x04, true), false, 0).unwrap();
        adapter
            .enqueue(FirmwareInputRecord::FocusLost, false, 0)
            .unwrap();
        let mut total = 0i64;
        let mut safe_points = 0;
        let mut events = Vec::new();
        while adapter.pending() > 0 {
            events.extend(collect(&mut adapter, false, 0));
            safe_points += 1;
            assert!(
                safe_points <= 300,
                "the head is pinned: {} left",
                adapter.pending()
            );
        }
        for event in &events {
            if let InputEvent::Wheel { delta } = event {
                total += i64::from(*delta);
            }
        }
        assert_eq!(
            total.abs(),
            i64::from(WHEEL_LIMIT_PER_RECORD),
            "saturated, not lost"
        );
        assert_eq!(total.signum(), i64::from(wheel.signum()));
        // The key press and its release (focus lost) come after the whole wheel movement.
        let last = events.len();
        assert_eq!(
            events[last - 2..],
            [
                InputEvent::Key {
                    usage: 0x04,
                    pressed: true
                },
                InputEvent::Key {
                    usage: 0x04,
                    pressed: false
                }
            ]
        );
        assert!(
            safe_points <= 260,
            "{safe_points} safe points for the limit"
        );
    }
}

#[test]
fn one_rule_classifies_a_keyboard_usage_for_the_decoder_and_the_adapter() {
    for usage in 0..=0x0FFFu16 {
        let class = classify_keyboard_usage(usage);
        let decoded = parse_input_record(&bytes(1, 0, 0, 0x07, usage, 1));
        let admitted = usage <= 0xFF
            && InputAdapter::default()
                .enqueue(key(usage as u8, true), false, 0)
                .is_ok();
        match class {
            KeyboardUsage::Modeled => assert!(decoded.is_ok() && admitted, "usage {usage:#x}"),
            KeyboardUsage::NotModeled => assert!(decoded.is_ok() && !admitted, "usage {usage:#x}"),
            KeyboardUsage::Invalid => assert!(decoded.is_err() && !admitted, "usage {usage:#x}"),
        }
    }
}

/// A fixed-seed generator (SplitMix64): the fuzz corpus is the same on every run.
struct Splitmix(u64);

impl Splitmix {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

/// Random 64-byte records never panic the decoder or the adapter; every record the decoder
/// accepts is also accepted or refused by the adapter with a typed error, and servicing what it
/// accepted never panics either. Half of the corpus carries a valid header so the field rules
/// are reached, a third of that has fields drawn from the values that select a rule.
#[test]
fn fuzzed_records_never_panic_the_decoder_or_the_adapter() {
    let mut random = Splitmix(0x0D15_EA5E_F00D_CAFE);
    let (_device, xhci) = controller();
    let mut adapter = InputAdapter::default();
    let (mut decoded, mut refused) = (0u32, 0u32);
    for round in 0..200_000u32 {
        let mut raw = [0u8; 64];
        for chunk in raw.chunks_mut(8) {
            chunk.copy_from_slice(&random.next().to_le_bytes());
        }
        if round % 2 == 0 {
            raw[0..4].copy_from_slice(&INPUT_ABI_V1_VERSION.to_le_bytes());
            raw[4..8].copy_from_slice(&64u32.to_le_bytes());
            raw[44..64].fill(0);
            if round % 6 == 0 {
                // A record shaped like each kind, with the values that select a rule, and in a
                // third of the cases one random byte of it replaced.
                raw[8..64].fill(0);
                let bits = random.next();
                let usages: [u16; 9] = [0, 1, 4, 0xA4, 0xA5, 0xB0, 0xDD, 0xE0, 0xE7];
                let epoch = [0u64, 1, 2, 7][(bits >> 8) as usize % 4];
                let wheel = [0i32, 1, 120, -120, i32::MAX, i32::MIN][(bits >> 12) as usize % 6];
                match (bits & 3) as u32 {
                    0 => {
                        raw[8..12].copy_from_slice(&1u32.to_le_bytes());
                        raw[24..26].copy_from_slice(&7u16.to_le_bytes());
                        raw[26..28]
                            .copy_from_slice(&usages[(bits >> 16) as usize % 9].to_le_bytes());
                        raw[28..32].copy_from_slice(&(((bits >> 20) & 1) as u32).to_le_bytes());
                    }
                    1 => {
                        raw[8..12].copy_from_slice(&2u32.to_le_bytes());
                        if bits >> 24 & 1 == 1 {
                            raw[12..16].copy_from_slice(&1u32.to_le_bytes());
                            raw[16..24].copy_from_slice(&epoch.to_le_bytes());
                            raw[32..34]
                                .copy_from_slice(&((bits >> 28) as u16 & 0x7FFF).to_le_bytes());
                            raw[34..36]
                                .copy_from_slice(&((bits >> 40) as u16 & 0x7FFF).to_le_bytes());
                        }
                        raw[36..40].copy_from_slice(&wheel.to_le_bytes());
                    }
                    2 => {
                        raw[8..12].copy_from_slice(&3u32.to_le_bytes());
                        raw[24..26].copy_from_slice(&9u16.to_le_bytes());
                        raw[26..28].copy_from_slice(&(((bits >> 16) % 4) as u16).to_le_bytes());
                        raw[28..32].copy_from_slice(&(((bits >> 20) & 1) as u32).to_le_bytes());
                        raw[16..24].copy_from_slice(&epoch.to_le_bytes());
                    }
                    _ => raw[8..12].copy_from_slice(&4u32.to_le_bytes()),
                }
                if bits >> 50 & 3 == 0 {
                    raw[8 + (random.next() % 56) as usize] = random.next() as u8;
                }
            }
        }
        match parse_input_record(&raw) {
            Ok(record) => {
                decoded += 1;
                let active = round % 3 != 0;
                let _ = adapter.enqueue(record, active, u64::from(round % 3));
            }
            Err(_) => refused += 1,
        }
        if round % 64 == 0 {
            adapter.service(&xhci, round % 5 != 0, u64::from(round % 3));
        }
        if round % 4096 == 0 {
            adapter.rebind();
        }
    }
    assert!(
        decoded > 5_000,
        "the corpus reaches the field rules: {decoded} decoded"
    );
    assert!(refused > 5_000);
}

/// The reference records shared with the VMHost encoder (`protocols/control/fixtures/input_event_v1`,
/// hex text, produced independently of this code): every file holds 64 bytes, the decoder accepts
/// it and the record means what the file's comment says. A new file without an expectation here
/// fails the test, so that the set and the check cannot drift apart.
#[test]
fn the_shared_reference_records_decode_to_what_their_comments_say() {
    let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../protocols/control/fixtures/input_event_v1");
    let absolute = |mode_epoch, x, y| Some(AbsolutePointerV1 { mode_epoch, x, y });
    let motion = |absolute, wheel| FirmwareInputRecord::PointerMotion {
        absolute,
        wheel,
        pan: 0,
    };
    let expected: Vec<(&str, FirmwareInputRecord)> = vec![
        ("key-down-a", key(0x04, true)),
        ("key-up-a", key(0x04, false)),
        ("pointer-motion-absolute", motion(absolute(7, 100, 200), 0)),
        (
            "pointer-motion-absolute-max",
            motion(absolute(1 << 32, 32767, 32767), 0),
        ),
        ("pointer-motion-wheel", motion(None, 3)),
        ("pointer-motion-wheel-negative", motion(None, -2)),
        (
            "button-down-left",
            FirmwareInputRecord::Button {
                button: 1,
                pressed: true,
                mode_epoch: Some(7),
            },
        ),
        (
            "button-up-left",
            FirmwareInputRecord::Button {
                button: 1,
                pressed: false,
                mode_epoch: None,
            },
        ),
        ("focus-lost", FirmwareInputRecord::FocusLost),
    ];
    let mut on_disk: Vec<String> = std::fs::read_dir(&directory)
        .unwrap_or_else(|error| panic!("{}: {error}", directory.display()))
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter_map(|name| name.strip_suffix(".hex").map(str::to_owned))
        .collect();
    on_disk.sort();
    let mut named: Vec<String> = expected
        .iter()
        .map(|(name, _)| (*name).to_owned())
        .collect();
    named.sort();
    assert_eq!(
        on_disk, named,
        "every reference file has an expectation, and vice versa"
    );
    for (name, record) in expected {
        let text = std::fs::read_to_string(directory.join(format!("{name}.hex"))).unwrap();
        let raw: Vec<u8> = text
            .lines()
            .filter(|line| !line.trim_start().starts_with('#'))
            .flat_map(str::split_whitespace)
            .map(|byte| u8::from_str_radix(byte, 16).unwrap())
            .collect();
        assert_eq!(raw.len(), INPUT_EVENT_V1_SIZE, "{name}: 64 bytes");
        assert_eq!(parse_input_record(&raw), Ok(record), "{name}");
    }
}
