//! S7-32, ADR-0023 slice C1, plan step C1-0: the CPL0 baseline of the set over the reduced encoding
//! sweep (`cpl3_sweep::encodings`). C1 must keep the CPL0 behaviour of the set (plan §4 item 5):
//! every group (map, opcode, prefix set) keeps the digest recorded on G0 (`ad625e3`, before any C1
//! change of `src/`), except the groups of [`INTENTIONAL_GROUPS`], each with its reason.
//!
//! State variants on CPL0: IOPL {0, 3} × CR4 {`0x6f8`, `0x6f8 & !DE`}. One digest per group: the
//! FNV-1a fold of the outcome digests of its encodings (byte order) × the variants.
//!
//! - `write_cpl0_baseline` (ignored; `OD_WRITE_C1_BASELINE=1`): writes `tests/data/c1_cpl0_baseline.txt`
//!   and the expanded outcome of every encoding and variant to `work/s7-32/c1/base/cpl0-outcomes.txt`.
//! - `cpl0_outcomes_match_the_recorded_baseline`: compares and names the differing groups.
//!   `OD_DUMP_C1_GROUP=<group>` (e.g. `OD_DUMP_C1_GROUP='0F 20 []'`) prints the expanded outcomes of
//!   that group on the current code, in the format of the outcome file, for a comparison with it.

mod cpl3_sweep;

use cpl3_sweep::{
    CR4, CR4_DE, changed_fields, digest_fields, encodings_with_groups, fnv1a, initial_fields,
    machine, outcome_fields, parallel_map_with, run_cloned,
};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::PathBuf;

/// (IOPL, CR4) of the CPL0 variants, in digest order.
const VARIANTS: [(u8, u64); 4] = [(0, CR4), (0, CR4 & !CR4_DE), (3, CR4), (3, CR4 & !CR4_DE)];

/// The encodings C1 changes on purpose (plan C1-0 item 6), each with its reason: fixed on G0, excluded
/// from the group digests when the baseline is written and when it is compared (their count is
/// printed). A group that gains or loses an encoding outside these predicates differs.
const INTENTIONAL_ENCODINGS: &[(&str, &str, fn(&[u8]) -> bool)] = &[
    (
        "0F C7 /6 register (RDRAND)",
        "A7.3 RDRAND: the decoder now recognizes the register forms, but these frozen C1 profiles clear CPUID.1.ECX[30], so execution remains Unsupported before retirement; the separately targeted disabled-profile test checks no source call and no state change",
        cpl3_sweep::is_rdrand_sweep_encoding,
    ),
    (
        "0F 00 /3 memory (LTR m16)",
        "S7-32 M1b-i8: `LTR m16` memory forms were not decoded on G0; these newly admitted forms are excluded from the historical baseline",
        |bytes| {
            cpl3_sweep::decode(bytes).is_ok_and(|instruction| {
                matches!(
                    instruction.operation,
                    od_isa::long_decode::Operation::LoadTrMemory { .. }
                )
            })
        },
    ),
    (
        "D9 F0..FF transcendental forms (F2XM1, FYL2X, FPTAN, FPATAN, FYL2XP1, FSINCOS, FSIN, FCOS)",
        "S8-24 (x87 transcendental forms over their whole domain): the forms moved from the bounded S2-32 profile to the general x87 step, so the FP member of the set executes them (a masked exception or an empty stack is the architectural response, an operand outside the domain the SDM defines is still `Unsupported`); the recorded `X87 P D9` groups hold the earlier outcome (`Unsupported`), so the eight encodings are excluded from the group digests",
        |bytes| {
            cpl3_sweep::decode(bytes).is_ok_and(|instruction| {
                use od_isa::long_decode::Operation as Op;
                matches!(
                    instruction.operation,
                    Op::F2xm1
                        | Op::Fyl2x
                        | Op::Fptan
                        | Op::Fpatan
                        | Op::Fyl2xp1
                        | Op::Fsincos
                        | Op::Fsin
                        | Op::Fcos
                )
            })
        },
    ),
    (
        "0F 00 /4, /5 refused on G0 or new",
        "C1-5c: VERR (0F 00 /4) and the VERW forms (0F 00 /5) without VerwGdt/VerwMem decode as \
         DescriptorQuery (not decoded on G0); of the narrow forms only the two G0 refused change: \
         `0F 00 2D disp32` (VerwMem with a TI = 1 selector in the pattern: ZF = 0 now) and \
         `0F 00 E8` (VerwGdt, CPL3-only on G0); the seven VerwMem forms G0 executed are compared",
        |bytes| {
            escape_0f(bytes).is_some_and(|(opcode, modrm, _)| {
                opcode == 0x00 && matches!(modrm.map(|m| (m >> 3) & 7), Some(4 | 5))
            }) && (matches!(
                bytes,
                [0x0f, 0x00, 0x2d, 0x40, 0, 0, 0] | [0x0f, 0x00, 0xe8]
            ) || cpl3_sweep::decode(bytes).is_ok_and(|instruction| {
                format!("{:?}", instruction.operation).starts_with("DescriptorQuery")
            }))
        },
    ),
    (
        "FF /5 memory (JMP m16:32, m16:64)",
        "S7-32 Compat32 unification: the far JMP memory forms were not decoded on G0; at CPL0 they are refused without a state change, so the newly decoded forms are excluded from the historical baseline",
        |bytes| {
            cpl3_sweep::decode(bytes).is_ok_and(|instruction| {
                matches!(
                    instruction.operation,
                    od_isa::long_decode::Operation::FarJump(_)
                )
            })
        },
    ),
    (
        "REX.W / REX.X on the register forms of MOVUPS, MOVUPD, MOVAPS, MOVAPD, MOVSD, MOVSS, PMOVMSKB; any REX on the XMM immediate shifts",
        "REX.W/REX.X register forms: `[F2|F3|66] [REX] 0F 10/11/28/29` and `66 [REX] 0F D7` with mod = 11 and REX.W or REX.X set, and `66 [REX] 0F 71/72/73 /digit ib` with a REX other than `0x41`, were refused (`Unsupported`) on G0; REX.W selects no wider operation of these instructions, REX.X has no memory operand to extend and REX.R is unused by the shifts (SDM Vol. 2A 2.2.1.2), so they decode as the same operation without the bits (docs/specs/CPU_CONTRACT.md, REX.W/REX.X on the register forms). The newly admitted forms are excluded from the historical baseline; the forms with REX.R/REX.B only (shifts: `0x41` only) are still compared",
        |bytes| cpl3_sweep::decode(bytes).is_ok_and(|i| cpl3_sweep::is_rex_wx_register_form(&i)),
    ),
    (
        "0F 02, 0F 03",
        "C1-5c: LAR (0F 02 /r) and LSL (0F 03 /r) are decoded and executed",
        |bytes| escape_0f(bytes).is_some_and(|(opcode, _, _)| matches!(opcode, 0x02 | 0x03)),
    ),
    (
        "0F 20-23 reserved CRn/DRn",
        "C1-2 item 1a: MOV to/from a reserved CRn (CR1, CR5-CR7, CR9-CR15) or DRn with REX.R \
         (DR8-DR15) is DecodeError::Invalid (#UD) at any CPL",
        |bytes| {
            escape_0f(bytes).is_some_and(|(opcode, modrm, rex_r)| {
                let Some(modrm) = modrm else { return false };
                let index = ((modrm >> 3) & 7) | (u8::from(rex_r) << 3);
                match opcode {
                    0x20 | 0x22 => !matches!(index, 0 | 2 | 3 | 4 | 8),
                    0x21 | 0x23 => rex_r,
                    _ => false,
                }
            })
        },
    ),
    (
        "P 70..7F [F2]/[F3] (REP/REPNE Jcc)",
        "ISSUE-841: a lone REP/REPNE on a short Jcc is a branch hint and is ignored (Intel SDM \
         Vol. 2A, Jcc); these encodings were not decoded on G0 and are excluded from the \
         historical baseline",
        |bytes| matches!(bytes, [0xf2 | 0xf3, 0x70..=0x7f, ..]),
    ),
];

/// The groups C1 changes on purpose as a whole (plan C1-0 item 6): a group name starts with one of
/// these prefixes; its comparison is skipped and printed. Empty on G0; an entry needs its reason in
/// the slice report.
const INTENTIONAL_GROUPS: &[(&str, &str)] = &[
    (
        // Every encoding of this group is a `67 E8 rel32` (56 of the sweep).
        "P E8 [67]",
        "ADR-0023, решение 1 (C2a): `Neutral` исполняется одинаково на всех CPL набора. `67h` не меняет `CALL rel32` в 64-битном режиме. Адресный размер действует только на операнды памяти и неявные rCX/rSI/rDI; размер стека задаёт режим (SDM Vol. 1 §3.6.1, Vol. 2A CALL). До C2a форма исполнялась только на CPL3 (наследие S6-38, ISSUE-727)",
    ),
    (
        "P C4 []",
        "ISSUE-849: `66 0F38.W0 59` is VPBROADCASTQ (the decoder routed the whole `59` row to the dword broadcast `Broadcastss128` on G0, executing it with the wrong element width at CPL0); the sweep's C4/C5 groups hold only these reclassified/rejected forms, so both groups are excluded from the historical baseline",
    ),
    (
        "P A6 [F2]",
        "REPNE CMPS in the CPL0 set (2026-12-10): the `F2 A6`/`F2 A7` forms (and their `67` spellings, admitted with them) execute in the set instead of refusing `Unsupported` as on G0; the recorded groups hold the earlier refusal",
    ),
    (
        "P A7 [F2]",
        "REPNE CMPS in the CPL0 set (2026-12-10): the `F2 A6`/`F2 A7` forms (and their `67` spellings, admitted with them) execute in the set instead of refusing `Unsupported` as on G0; the recorded groups hold the earlier refusal",
    ),
    (
        "P A7 [F2 48]",
        "REPNE CMPS in the CPL0 set (2026-12-10): the `F2 A6`/`F2 A7` forms (and their `67` spellings, admitted with them) execute in the set instead of refusing `Unsupported` as on G0; the recorded groups hold the earlier refusal",
    ),
    (
        "P C5 []",
        "ISSUE-849: `66 0F38.W0 59` is VPBROADCASTQ (the decoder routed the whole `59` row to the dword broadcast `Broadcastss128` on G0, executing it with the wrong element width at CPL0); the sweep's C4/C5 groups hold only these reclassified/rejected forms, so both groups are excluded from the historical baseline",
    ),
];

/// Encodings changed on purpose inside a group that stays compared: in the fold of the group their
/// digests of G0 (`work/s7-32/c1/base/cpl0-outcomes.txt`, the expanded outcomes written on G0, variants
/// v0..v3) stand in for the digests of the current code, so every other encoding of the group is still
/// compared with G0. ADR-0023 slice C2a: `67 E8 11 11 11 11` of the group `P 67 []` (`67` as the opcode
/// byte of the sweep candidate) — ADR-0023, решение 1 (C2a): `Neutral` исполняется одинаково на всех CPL набора. `67h` не меняет `CALL rel32` в 64-битном режиме. Адресный размер действует только на операнды памяти и неявные rCX/rSI/rDI; размер стека задаёт режим (SDM Vol. 1 §3.6.1, Vol. 2A CALL). До C2a форма исполнялась только на CPL3 (наследие S6-38, ISSUE-727).
const G0_DIGESTS_OF_CHANGED_ENCODINGS: &[(&str, [u64; 4])] = &[(
    "67e811111111",
    [
        0x6fd5_cf51_933f_9391,
        0xdc78_88fc_5f36_0659,
        0xe7ff_3700_0cfd_0bb0,
        0xdb16_6e0d_1e4a_88c8,
    ],
)];

/// `(opcode, ModRM, REX.R)` of a two-byte-map (`0F xx`, not `0F 38`/`0F 3A`) encoding after its
/// legacy prefixes and REX; `None` for any other encoding.
fn escape_0f(bytes: &[u8]) -> Option<(u8, Option<u8>, bool)> {
    let mut index = 0;
    while index < bytes.len()
        && matches!(
            bytes[index],
            0x26 | 0x2e | 0x36 | 0x3e | 0x64 | 0x65 | 0x66 | 0x67 | 0xf0 | 0xf2 | 0xf3
        )
    {
        index += 1;
    }
    let mut rex_r = false;
    if index < bytes.len() && bytes[index] & 0xf0 == 0x40 {
        rex_r = bytes[index] & 4 != 0;
        index += 1;
    }
    if bytes.get(index) != Some(&0x0f) {
        return None;
    }
    let opcode = *bytes.get(index + 1)?;
    if matches!(opcode, 0x38 | 0x3a) {
        return None;
    }
    Some((opcode, bytes.get(index + 2).copied(), rex_r))
}

/// Phase 2b: an encoding whose opcode, after its legacy prefixes and REX bytes (in any order), is an x87 escape
/// `D8`..`DF` (the sweep's artifacts included: a prefix or a REX byte taken as the opcode of the candidate). The
/// general x87 decoder and the FP member of the set run all of them at CPL0 and CPL3, so the baseline records
/// them in groups of their own (`X87 <group>`, recorded on the tree of phase 2b); the groups of every other
/// encoding are those of G0.
fn x87_escape(bytes: &[u8]) -> bool {
    let index = bytes
        .iter()
        .take_while(|byte| {
            matches!(
                **byte,
                0x26 | 0x2e | 0x36 | 0x3e | 0x40
                    ..=0x4f | 0x64 | 0x65 | 0x66 | 0x67 | 0xf0 | 0xf2 | 0xf3
            )
        })
        .count();
    matches!(bytes.get(index), Some(0xd8..=0xdf))
}

/// The group a baseline line is recorded under: the group of the sweep, or `X87 <group>` for an x87 escape.
fn recorded_group(bytes: &[u8], group: String) -> String {
    if x87_escape(bytes) {
        format!("X87 {group}")
    } else {
        group
    }
}

fn intentional_encoding(bytes: &[u8]) -> bool {
    INTENTIONAL_ENCODINGS
        .iter()
        .any(|(_, _, predicate)| predicate(bytes))
}

fn intentional(group: &str) -> Option<&'static str> {
    INTENTIONAL_GROUPS
        .iter()
        .find(|(prefix, _)| group.starts_with(prefix))
        .map(|(_, reason)| *reason)
}

fn manifest() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The directory of the data file: `tests/data`, or `OD_C1_BASELINE_DIR` (the G0 checkout writes the
/// file of the working tree).
fn data_dir() -> PathBuf {
    std::env::var_os("OD_C1_BASELINE_DIR")
        .map_or_else(|| manifest().join("tests/data"), PathBuf::from)
}

fn baseline_path() -> PathBuf {
    data_dir().join("c1_cpl0_baseline.txt")
}

fn outcomes_path() -> PathBuf {
    data_dir().join("../../../../work/s7-32/c1/base/cpl0-outcomes.txt")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// One encoding: the outcome digest per variant and, when `expanded`, the dump lines.
struct EncodingOutcome {
    digests: [u64; 4],
    lines: Option<String>,
}

/// Every group with its encodings (byte order) and, per encoding, the outcomes.
struct Sweep {
    groups: BTreeMap<String, Vec<(Vec<u8>, EncodingOutcome)>>,
    encodings: usize,
}

fn sweep(expanded: impl Fn(&str) -> bool + Sync) -> Sweep {
    let encodings: Vec<(Vec<u8>, String)> = encodings_with_groups().into_iter().collect();
    let initial: Vec<_> = VARIANTS
        .iter()
        .map(|&(iopl, cr4)| initial_fields(0, iopl, cr4))
        .collect();
    let outcomes = parallel_map_with(
        &encodings,
        || {
            VARIANTS
                .iter()
                .map(|&(iopl, cr4)| machine(0, iopl, cr4))
                .collect::<Vec<_>>()
        },
        |bases, (bytes, group)| {
            let expand = expanded(group);
            let mut digests = [0u64; 4];
            let mut lines = expand.then(String::new);
            for (variant, base) in bases.iter().enumerate() {
                let run = run_cloned(base, bytes, 1);
                let fields = outcome_fields(&run);
                digests[variant] = digest_fields(&fields);
                if let Some(lines) = &mut lines {
                    let _ = writeln!(
                        lines,
                        "{} v{variant} {:016x}{}",
                        hex(bytes),
                        digests[variant],
                        changed_fields(&initial[variant], &fields)
                    );
                }
            }
            EncodingOutcome { digests, lines }
        },
    );
    let count = encodings.len();
    let mut groups: BTreeMap<String, Vec<(Vec<u8>, EncodingOutcome)>> = BTreeMap::new();
    for ((bytes, group), outcome) in encodings.into_iter().zip(outcomes) {
        let group = recorded_group(&bytes, group);
        groups.entry(group).or_default().push((bytes, outcome));
    }
    Sweep {
        groups,
        encodings: count,
    }
}

/// The digest of a group over its encodings outside [`INTENTIONAL_ENCODINGS`], and their count.
fn group_digest(outcomes: &[(Vec<u8>, EncodingOutcome)]) -> (usize, u64) {
    let mut hash = cpl3_sweep::FNV_OFFSET;
    let mut count = 0;
    for (bytes, outcome) in outcomes {
        if intentional_encoding(bytes) {
            continue;
        }
        count += 1;
        let digests = G0_DIGESTS_OF_CHANGED_ENCODINGS
            .iter()
            .find(|(encoding, _)| *encoding == hex(bytes))
            .map_or(outcome.digests, |(_, g0)| *g0);
        for digest in digests {
            hash = fnv1a(hash, &digest.to_le_bytes());
        }
    }
    (count, hash)
}

fn intentional_count(sweep: &Sweep) -> usize {
    sweep
        .groups
        .values()
        .flatten()
        .filter(|(bytes, _)| intentional_encoding(bytes))
        .count()
}

const HEADER: &str = "\
# S7-32 ADR-0023 C1-0: the CPL0 baseline of the set over the reduced sweep (crates/od-isa/tests/cpl3_sweep).
# Written on G0 = ad625e3 (before any C1 change of src/) by `write_cpl0_baseline`; the machine of the sweep
# has on-demand mapping ON (part of the frozen `machine()`). Variants: CPL0 x IOPL {0, 3} x CR4 {0x6f8, 0x6f8 & !DE}.
# Line: group (map opcode [prefix set]) | encodings | FNV-1a 64 fold of the outcome digests; the encodings of
# INTENTIONAL_ENCODINGS (c1_cpl0_baseline.rs) are excluded from both and counted in `# intentional`.
";

#[test]
#[ignore = "writes the C1-0 baseline; run on G0 only with OD_WRITE_C1_BASELINE=1"]
fn write_cpl0_baseline() {
    if std::env::var("OD_WRITE_C1_BASELINE").as_deref() != Ok("1") {
        eprintln!("OD_WRITE_C1_BASELINE=1 not set: nothing written");
        return;
    }
    let sweep = sweep(|_| true);
    let mut baseline = String::from(HEADER);
    let mut outcomes = String::from(HEADER);
    let _ = writeln!(baseline, "# encodings {}", sweep.encodings);
    let _ = writeln!(baseline, "# intentional {}", intentional_count(&sweep));
    for (group, members) in &sweep.groups {
        let (count, digest) = group_digest(members);
        if count > 0 {
            let _ = writeln!(baseline, "{group}|{count}|{digest:016x}");
        }
        let _ = writeln!(outcomes, "## {group}");
        for (_, outcome) in members {
            outcomes.push_str(outcome.lines.as_deref().unwrap_or(""));
        }
    }
    std::fs::write(baseline_path(), baseline).expect("write the baseline");
    std::fs::create_dir_all(outcomes_path().parent().unwrap()).expect("outcome directory");
    std::fs::write(outcomes_path(), outcomes).expect("write the outcomes");
}

#[test]
fn cpl0_outcomes_match_the_recorded_baseline() {
    let recorded = std::fs::read_to_string(baseline_path()).expect("the C1-0 baseline");
    let mut expected: BTreeMap<String, (usize, u64)> = BTreeMap::new();
    let mut recorded_encodings = None;
    let mut recorded_intentional = None;
    for line in recorded.lines() {
        if let Some(count) = line.strip_prefix("# intentional ") {
            recorded_intentional = Some(count.parse::<usize>().unwrap());
            continue;
        }
        if let Some(count) = line.strip_prefix("# encodings ") {
            recorded_encodings = Some(count.parse::<usize>().unwrap());
            continue;
        }
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        let mut fields = line.split('|');
        let group = fields.next().unwrap().to_string();
        let count = fields.next().unwrap().parse().unwrap();
        let digest = u64::from_str_radix(fields.next().unwrap(), 16).unwrap();
        expected.insert(group, (count, digest));
    }
    let dump = std::env::var("OD_DUMP_C1_GROUP").ok();
    let sweep = sweep(|group| dump.as_deref() == Some(group));
    if let Some(group) = &dump {
        match sweep.groups.get(group) {
            Some(members) => {
                for (_, outcome) in members {
                    print!("{}", outcome.lines.as_deref().unwrap_or(""));
                }
            }
            None => println!("no group {group:?} on the current code"),
        }
    }
    let mut differing = Vec::new();
    let mut skipped = Vec::new();
    let mut groups: Vec<&String> = expected.keys().chain(sweep.groups.keys()).collect();
    groups.sort();
    groups.dedup();
    for group in groups {
        // A group of intentional encodings only (e.g. a new LAR group) has nothing to compare.
        let now = sweep
            .groups
            .get(group)
            .map(|members| group_digest(members))
            .filter(|(count, _)| *count > 0);
        let then = expected.get(group).copied();
        if now == then {
            continue;
        }
        match intentional(group) {
            Some(reason) => skipped.push(format!("{group}: {then:?} -> {now:?} ({reason})")),
            None => differing.push(format!("{group}: recorded {then:?}, now {now:?}")),
        }
    }
    for line in &skipped {
        println!("intentional: {line}");
    }
    println!(
        "encodings: recorded {recorded_encodings:?}, now {}; intentional encodings: recorded \
         {recorded_intentional:?}, now {}; groups differing outside the lists: {}",
        sweep.encodings,
        intentional_count(&sweep),
        differing.len()
    );
    assert!(
        differing.is_empty(),
        "CPL0 outcomes differ from the C1-0 baseline in {} groups:\n{}",
        differing.len(),
        differing.join("\n")
    );
}

#[test]
fn rdrand_decodes_are_exactly_the_c1_allowlist() {
    use od_isa::{Register, long_decode::Operation};

    let actual: std::collections::BTreeSet<Vec<u8>> = cpl3_sweep::encodings_with_groups()
        .into_iter()
        .filter_map(|(bytes, _)| {
            cpl3_sweep::decode(&bytes)
                .is_ok_and(|instruction| matches!(instruction.operation, Operation::Rdrand { .. }))
                .then_some(bytes)
        })
        .collect();
    let expected: std::collections::BTreeSet<Vec<u8>> = cpl3_sweep::RDRAND_SWEEP_ENCODINGS
        .iter()
        .map(|bytes| bytes.to_vec())
        .collect();
    assert_eq!(actual, expected);
    assert_eq!(actual.len(), 18);

    for bytes in cpl3_sweep::RDRAND_SWEEP_ENCODINGS {
        let instruction = cpl3_sweep::decode(bytes).expect("allowlisted RDRAND decodes");
        let Operation::Rdrand { destination } = instruction.operation else {
            panic!("{bytes:02x?}: {instruction:?}");
        };
        let reg = bytes[bytes.len() - 1] & 7;
        let rex_b = bytes
            .iter()
            .any(|byte| (0x40..=0x4f).contains(byte) && byte & 1 != 0);
        let register = match (reg, rex_b) {
            (0, false) => Register::Rax,
            (1, false) => Register::Rcx,
            (7, false) => Register::Rdi,
            (0, true) => Register::R8,
            (1, true) => Register::R9,
            (7, true) => Register::R15,
            _ => unreachable!(),
        };
        let expected_size = if bytes.contains(&0x66) && !bytes.contains(&0x48) {
            od_isa::OperandSize::Word
        } else if bytes
            .iter()
            .any(|byte| byte & 8 != 0 && (0x40..=0x4f).contains(byte))
        {
            od_isa::OperandSize::Qword
        } else {
            od_isa::OperandSize::Dword
        };
        assert_eq!(destination.register(), register, "{bytes:02x?}");
        assert_eq!(destination.size(), expected_size, "{bytes:02x?}");
    }
}
