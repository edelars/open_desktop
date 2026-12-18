//! `decode-coverage` for PE32 images (Machine `0x14C`, optional header magic `0x10B`): 32-bit code,
//! walked as compatibility mode at CPL3 (a 32-bit code segment under IA-32e, the mode WOW64 runs
//! in).
//!
//! A PE32 image has no `.pdata`, so the code is found by a recursive descent over the executable
//! sections (`IMAGE_SCN_MEM_EXECUTE` or `IMAGE_SCN_CNT_CODE`). The start points are the entry point,
//! the exports that point into an executable section (not forwarders) and every value a base
//! relocation of type `IMAGE_REL_BASED_HIGHLOW` points at when it lies in an executable section (a
//! taken function address, a vtable or jump-table entry, a pushed callback). Each start is decoded
//! linearly by `od_isa::long_decode::decode` in a Compatibility32 context (the form that decoder
//! refuses is measured by `od_isa::length::compat32_length` and stepped over). The targets of
//! `call rel32`, `jmp rel8/rel32`, `Jcc` and `LOOP*`/`JECXZ` that decoded are queued; a linear run
//! ends at `ret`, an unconditional or indirect `jmp`, a far transfer or `int3`.
//!
//! Every byte is decoded once: the starts of instructions and the bytes inside them are marked. A
//! run that reaches an instruction start already seen joins that code and stops; an instruction
//! that would start inside, or run into, an already decoded one is an `overlap` (counted, not
//! walked).
//!
//! Limits: the descent does not see code reached only by a computed transfer that no relocation
//! names (a table of offsets from the image base, an address built at run time), nor an exception
//! handler or thunk a loader fills in. A relocated value may point at data in an executable
//! section (a constant pool, an import thunk table), and the walk then reads it as code.

use super::exec::ExecCoverage;
use super::{Gap, Image, ImageMemory, hex, signature_in, u16_at, u32_at};
use od_isa::compatibility32::CompatOperation as C;
use od_isa::execute::Cpl0ProfileSetInputError;
use od_isa::length::{compat32_length, is_compat32_only_primary};
use od_isa::long_decode::{DecodeError, Operation, decode};
use od_isa::memory::{AccessContext, AccessOrigin, InstructionMode, PrivilegeLevel};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

const SECTION_MEM_EXECUTE: u32 = 0x2000_0000;
const SECTION_CNT_CODE: u32 = 0x20;
const REL_BASED_HIGHLOW: u16 = 3;
const DIRECTORY_EXPORT: usize = 0;
const DIRECTORY_BASERELOC: usize = 5;

/// Whether `file` is a PE32 image of x86 (`Machine` `0x14C`, `PE32` optional header).
pub(super) fn is_pe32(file: &[u8]) -> bool {
    let Some(pe) = u32_at(file, 0x3c).map(|at| at as usize) else {
        return false;
    };
    file.get(pe..pe + 4) == Some(b"PE\0\0")
        && u16_at(file, pe + 4) == Some(0x14c)
        && u16_at(file, pe + 24) == Some(0x10b)
}

/// A mapped PE32 image and what the descent starts from.
pub(super) struct Image32 {
    pub(super) image: Image,
    /// The entry point RVA (0: none).
    entry: u32,
    /// The executable section ranges (RVA, end), sorted and not overlapping.
    executable: Vec<(u32, u32)>,
    /// Exported functions (not forwarders) that lie in an executable section, by RVA.
    exports: Vec<u32>,
    /// The values of the `HIGHLOW` relocations as RVAs, those that lie in an executable section.
    relocation_targets: Vec<u32>,
    /// The RVAs of all `HIGHLOW` relocation sites (the 4 bytes of a base-dependent address), sorted.
    relocation_sites: Vec<u32>,
}

impl Image32 {
    /// Whether a `HIGHLOW` relocation site straddles the edge of `[rva, rva + length)` or begins at
    /// its first byte. Real code holds a relocated address only as an operand of an instruction
    /// (after the opcode, inside the instruction), so such a site means the bytes are a table of
    /// addresses read as code.
    fn relocation_cuts(&self, rva: u32, length: u32) -> bool {
        let first = self
            .relocation_sites
            .partition_point(|&site| site < rva.saturating_sub(3));
        self.relocation_sites[first..]
            .iter()
            .take_while(|&&site| site < rva + length)
            .any(|&site| site <= rva || site + 4 > rva + length)
    }
}

impl Image32 {
    fn in_code(&self, rva: u32) -> bool {
        let index = self.executable.partition_point(|range| range.0 <= rva);
        index > 0 && self.executable[index - 1].1 > rva
    }
}

/// Map a PE32 file at its image base and read what the descent starts from.
pub(super) fn load_image32(file: &[u8]) -> Result<Image32, String> {
    let pe = u32_at(file, 0x3c).ok_or("no DOS header")? as usize;
    if file.get(pe..pe + 4) != Some(b"PE\0\0") {
        return Err("no PE signature".into());
    }
    let coff = pe + 4;
    let sections = u16_at(file, coff + 2).ok_or("short COFF header")? as usize;
    let optional_size = u16_at(file, coff + 16).ok_or("short COFF header")? as usize;
    let optional = coff + 20;
    if u16_at(file, coff) != Some(0x14c) || u16_at(file, optional) != Some(0x10b) {
        return Err("not PE32 x86".into());
    }
    let entry = u32_at(file, optional + 16).ok_or("short optional header")?;
    let base = u64::from(u32_at(file, optional + 28).ok_or("short optional header")?);
    let size_of_image = u32_at(file, optional + 56).ok_or("short optional header")? as usize;
    let size_of_headers = u32_at(file, optional + 60).ok_or("short optional header")? as usize;
    let subsystem = u16_at(file, optional + 68).ok_or("short optional header")?;
    let directories = u32_at(file, optional + 92).ok_or("short optional header")? as usize;
    let directory = |index: usize| -> (usize, usize) {
        if directories > index {
            (
                u32_at(file, optional + 96 + index * 8).unwrap_or(0) as usize,
                u32_at(file, optional + 96 + index * 8 + 4).unwrap_or(0) as usize,
            )
        } else {
            (0, 0)
        }
    };
    if size_of_image > 1 << 30 {
        return Err("SizeOfImage above 1 GiB".into());
    }
    let table = optional + optional_size;
    let (bytes, mapped) =
        super::map_sections(file, size_of_image, size_of_headers, table, sections)?;
    let mut executable: Vec<(u32, u32)> = mapped
        .iter()
        .filter(|section| {
            section.length != 0
                && section.characteristics & (SECTION_MEM_EXECUTE | SECTION_CNT_CODE) != 0
        })
        .map(|section| (section.rva as u32, (section.rva + section.length) as u32))
        .collect();
    executable.sort_unstable();
    let mut image32 = Image32 {
        image: Image {
            base,
            bytes,
            subsystem,
            functions: Vec::new(),
            runtime_functions: Vec::new(),
            export_directory: directory(DIRECTORY_EXPORT),
            import_directory: directory(1),
        },
        entry,
        executable,
        exports: Vec::new(),
        relocation_targets: Vec::new(),
        relocation_sites: Vec::new(),
    };
    image32.exports = exported_code(&image32);
    (image32.relocation_targets, image32.relocation_sites) =
        relocations(&image32, directory(DIRECTORY_BASERELOC));
    Ok(image32)
}

/// The exported functions that point into code (a forwarder RVA points into the export directory).
fn exported_code(image: &Image32) -> Vec<u32> {
    let bytes = &image.image.bytes;
    let (directory, size) = image.image.export_directory;
    if size == 0 {
        return Vec::new();
    }
    let count = u32_at(bytes, directory + 20).unwrap_or(0) as usize;
    let functions = u32_at(bytes, directory + 28).unwrap_or(0) as usize;
    let mut found = BTreeSet::new();
    for index in 0..count.min(1 << 20) {
        let Some(rva) = u32_at(bytes, functions + 4 * index) else {
            break;
        };
        let forwarder = (directory..directory + size).contains(&(rva as usize));
        if !forwarder && image.in_code(rva) {
            found.insert(rva);
        }
    }
    found.into_iter().collect()
}

/// The values at the `IMAGE_REL_BASED_HIGHLOW` relocation sites, as RVAs, that point into code, and
/// all the sites.
fn relocations(image: &Image32, (directory, size): (usize, usize)) -> (Vec<u32>, Vec<u32>) {
    let bytes = &image.image.bytes;
    let base = image.image.base as u32;
    let mut found = BTreeSet::new();
    let mut sites = BTreeSet::new();
    let mut at = directory;
    while at + 8 <= directory + size {
        let (Some(page), Some(block)) = (u32_at(bytes, at), u32_at(bytes, at + 4)) else {
            break;
        };
        let block = block as usize;
        if block < 8 {
            break;
        }
        for entry in 0..(block - 8) / 2 {
            let Some(item) = u16_at(bytes, at + 8 + 2 * entry) else {
                break;
            };
            if item >> 12 != REL_BASED_HIGHLOW {
                continue;
            }
            let site = page as usize + usize::from(item & 0xfff);
            sites.insert(site as u32);
            if let Some(value) = u32_at(bytes, site) {
                let target = value.wrapping_sub(base);
                if image.in_code(target) {
                    found.insert(target);
                }
            }
        }
        at += block;
    }
    (found.into_iter().collect(), sites.into_iter().collect())
}

/// What the 64-bit decoder (CPL3) says about the bytes of a form the Compatibility32 decoder
/// refused. The classes are measured facts, not a diagnosis of why the refusal was made.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
enum Reason {
    /// The 64-bit decoder admits the same bytes (as a 64-bit-mode instruction): the form is one the
    /// 32-bit entry decoder does not model, or one whose meaning differs by mode.
    Long64Decodes,
    /// The 64-bit decoder refuses the bytes, and the opcode exists only outside 64-bit mode
    /// ([`is_compat32_only_primary`]): no decoder models it.
    Compat32OnlyOpcode,
    /// The 64-bit decoder refuses the bytes too, and the opcode is not a 32-bit-only one: the
    /// general decoder does not admit the form.
    Long64Refuses,
    /// The 64-bit decoder admits only a narrow profile form of the bytes (an implicit flat operand
    /// such as `[rax]`), which compatibility mode cannot use.
    Long64NarrowOnly,
}

impl Reason {
    const ALL: [Self; 4] = [
        Self::Long64Decodes,
        Self::Compat32OnlyOpcode,
        Self::Long64Refuses,
        Self::Long64NarrowOnly,
    ];

    const fn name(self) -> &'static str {
        match self {
            Self::Long64Decodes => "long64_decodes",
            Self::Compat32OnlyOpcode => "compat32_only_opcode",
            Self::Long64Refuses => "long64_refuses",
            Self::Long64NarrowOnly => "long64_narrow_only",
        }
    }
}

/// The position of the first opcode byte after the legacy prefixes of `bytes`.
fn opcode_at(bytes: &[u8]) -> Option<usize> {
    bytes.iter().position(|byte| {
        !matches!(
            byte,
            0xf0 | 0xf2 | 0xf3 | 0x2e | 0x36 | 0x3e | 0x26 | 0x64 | 0x65 | 0x66 | 0x67
        )
    })
}

/// The first opcode byte after the legacy prefixes.
fn opcode_byte(bytes: &[u8]) -> Option<u8> {
    opcode_at(bytes).map(|at| bytes[at])
}

/// Whether a form the decoder refused ends a linear run because control does not continue after it:
/// `ret`/`retf`/`iret`/`int3`/`jmp` (also with a prefix the decoder does not model), `INT 29h`
/// (`__fastfail`), `HLT`, `UD2`, `FF /4` and `FF /5` (indirect and far `jmp`).
fn refused_ends_run(bytes: &[u8]) -> bool {
    let Some(at) = opcode_at(bytes) else {
        return false;
    };
    match bytes[at] {
        0xc2 | 0xc3 | 0xca | 0xcb | 0xcc | 0xcf | 0xe9 | 0xea | 0xeb | 0xf4 => true,
        0xcd => bytes.get(at + 1) == Some(&0x29),
        0x0f => bytes.get(at + 1) == Some(&0x0b),
        0xff => bytes
            .get(at + 1)
            .is_some_and(|modrm| matches!((modrm >> 3) & 7, 4 | 5)),
        _ => false,
    }
}

/// Classify the refusal of the form at `rip` by what the 64-bit decoder says about the same bytes.
fn refusal_reason(
    memory: &mut ImageMemory<'_>,
    rip: u64,
    bytes: &[u8],
    long_context: AccessContext,
) -> Reason {
    match decode(memory, rip, long_context) {
        Ok(instruction) if instruction.operation.is_narrow_profile_form() => {
            Reason::Long64NarrowOnly
        }
        Ok(_) => Reason::Long64Decodes,
        Err(_) => match opcode_byte(bytes) {
            Some(byte) if is_compat32_only_primary(byte) && !is_vex_or_evex(bytes) => {
                Reason::Compat32OnlyOpcode
            }
            _ => Reason::Long64Refuses,
        },
    }
}

/// `C4`/`C5` and `62` with a register ModR/M (`mod = 3`): in 32-bit code too, `LES`/`LDS`/`BOUND` take
/// only a memory operand, so the register form is the VEX or EVEX escape (SDM Vol. 2A §2.3.5, §2.6),
/// which is no 32-bit-only opcode: the 64-bit decoder refuses it for the same reason.
fn is_vex_or_evex(bytes: &[u8]) -> bool {
    let Some(at) = opcode_at(bytes) else {
        return false;
    };
    matches!(bytes[at], 0xc4 | 0xc5 | 0x62)
        && bytes.get(at + 1).is_some_and(|modrm| modrm >> 6 == 3)
}

/// What a decoded instruction does to the flow: its target (an RVA) if it is a direct transfer and
/// whether the next instruction can follow it.
fn flow(operation: &Operation, rva: u32, length: usize) -> (Option<u32>, bool) {
    let next = i64::from(rva) + length as i64;
    let target = |displacement: i64| u32::try_from(next + displacement).ok();
    match operation {
        Operation::Compat32(operation) => match *operation {
            C::CallRelative(displacement) => (target(i64::from(displacement)), true),
            C::JumpRelative(displacement) => (target(i64::from(displacement)), false),
            C::Branch { displacement, .. } => (target(i64::from(displacement)), true),
            C::Loop { displacement, .. } | C::Jecxz { displacement } => {
                (target(i64::from(displacement)), true)
            }
            // `RETF`, `RETF imm16` and `IRETD` (modelled since S8-24) end the flow like `RET`; a
            // far `CALL` comes back, so the next instruction follows it.
            C::Return { .. } | C::FarReturn { .. } | C::JumpIndirect(_) => (None, false),
            _ => (None, true),
        },
        // Control does not continue after a far jump, `int3`, `HLT` and `INT 29h` (`__fastfail`).
        Operation::FarJump(_)
        | Operation::Int3
        | Operation::Hlt
        | Operation::SoftwareInterrupt { vector: 0x29 } => (None, false),
        _ => (None, true),
    }
}

/// Marks of the bytes of the image: nothing, the first byte of a decoded instruction, a later byte.
const NONE: u8 = 0;
const START: u8 = 1;
const INSIDE: u8 = 2;
/// Set on a mark made by a trusted run (see [`walk`]).
const TRUSTED: u8 = 4;

/// A refused form: the shared count, files and example, the occurrences found by trusted runs, and
/// those in plausible runs (see [`walk`]).
#[derive(Default)]
struct Gap32 {
    gap: Gap,
    trusted: u64,
    plausible: u64,
}

/// The refused forms of all PE32 images of a command run, by (reason, signature), and the length
/// mismatches.
#[derive(Default)]
pub(super) struct Pe32Report {
    gaps: HashMap<(Reason, String), Gap32>,
    mismatches: Vec<Value>,
}

impl Pe32Report {
    /// The `gaps`, `distinct_forms` and `length_mismatches` fields of the PE32 section.
    pub(super) fn json(&self, top: usize) -> Value {
        // Forms found by trusted runs first, then by plausible runs, then the rest: data read as
        // code sinks, and `top` cuts the sorted list.
        let mut ranked: Vec<(&(Reason, String), &Gap32)> = self.gaps.iter().collect();
        ranked.sort_by(|a, b| {
            b.1.trusted
                .cmp(&a.1.trusted)
                .then(b.1.plausible.cmp(&a.1.plausible))
                .then(b.1.gap.count.cmp(&a.1.gap.count))
                .then_with(|| a.0.1.cmp(&b.0.1))
                .then_with(|| a.0.0.cmp(&b.0.0))
        });
        let total: u64 = ranked.iter().map(|(_, gap)| gap.gap.count).sum();
        let by_reason = |reason: Reason| -> u64 {
            ranked
                .iter()
                .filter(|((r, _), _)| *r == reason)
                .map(|(_, gap)| gap.gap.count)
                .sum()
        };
        json!({
            "refused_total": total,
            "refused_by_reason": Reason::ALL
                .iter()
                .map(|&reason| (reason.name(), by_reason(reason)))
                .collect::<BTreeMap<_, _>>(),
            "distinct_forms": ranked.len(),
            "gaps": ranked.iter().take(top).map(|((reason, form), entry)| {
                let gap = &entry.gap;
                let mut files: Vec<(&String, &u64)> = gap.files.iter().collect();
                files.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
                let (file, rva, bytes) = gap.example.clone().unwrap_or_default();
                json!({
                    "form": form,
                    "reason": reason.name(),
                    "count": gap.count,
                    "count_trusted": entry.trusted,
                    "count_plausible": entry.plausible,
                    "files": files.len(),
                    "top_files": files.iter().take(6).map(|(name, count)| format!("{name}:{count}")).collect::<Vec<_>>(),
                    "example": format!("{file}+{rva:#x} {bytes}"),
                })
            }).collect::<Vec<_>>(),
            "length_mismatches": self.mismatches,
        })
    }
}

/// Walk one PE32 image from its start points; the refused forms go into `report`, and with `exec`
/// every decoded instruction also runs one sandbox step. Returns the `images` entry of the image.
pub(super) fn walk(
    name: &str,
    image: &Image32,
    mut exec: Option<&mut ExecCoverage>,
    report: &mut Pe32Report,
) -> Result<Value, Cpl0ProfileSetInputError> {
    let bytes = &image.image.bytes;
    let mut memory = ImageMemory {
        base: image.image.base,
        bytes,
    };
    let context = AccessContext {
        mode: InstructionMode::Compatibility32,
        privilege: PrivilegeLevel::Ring3,
        origin: AccessOrigin::Explicit,
    };
    let long_context = AccessContext {
        mode: InstructionMode::Long64,
        ..context
    };
    // The start points, attributed to the first source in this order.
    // A run is trusted when it starts at the entry point or an export, or is reached by a direct
    // transfer from a trusted run; a run from a relocation value, or reached from such a run, is
    // speculative (the value may be the address of data). Trusted runs go first, so a byte both kinds
    // reach is attributed to the trusted one.
    let mut seen = BTreeSet::new();
    let mut seen_trusted = BTreeSet::new();
    let mut trusted_queue = VecDeque::new();
    let mut speculative_queue = VecDeque::new();
    let mut starts = [0u64; 3];
    if image.in_code(image.entry) && seen.insert(image.entry) {
        starts[0] += 1;
        seen_trusted.insert(image.entry);
        trusted_queue.push_back(image.entry);
    }
    for (source, list) in [(1, &image.exports), (2, &image.relocation_targets)] {
        for &rva in list {
            if seen.insert(rva) {
                starts[source] += 1;
                if source == 1 {
                    seen_trusted.insert(rva);
                    trusted_queue.push_back(rva);
                } else {
                    speculative_queue.push_back(rva);
                }
            }
        }
    }
    let initial = seen.len();
    let mut marks = vec![NONE; bytes.len()];
    let (mut decoded, mut refused, mut invalid, mut faulted, mut unmeasured, mut overlaps) =
        (0u64, 0u64, 0u64, 0u64, 0u64, 0u64);
    let mut branch_targets = 0u64;
    let mut address_tables = 0u64;
    let (mut decoded_trusted, mut refused_trusted) = (0u64, 0u64);
    let (mut decoded_plausible, mut refused_plausible) = (0u64, 0u64);
    loop {
        let (start, trusted) = if let Some(start) = trusted_queue.pop_front() {
            (start, true)
        } else if let Some(start) = speculative_queue.pop_front() {
            (start, false)
        } else {
            break;
        };
        let mark = START | if trusted { TRUSTED } else { 0 };
        let mut rva = start;
        // What the run found, held until its end tells whether it looks like code.
        let mut terminated = false;
        let (mut run_decoded, mut run_refused) = (0u64, 0u64);
        let mut pending_gaps: Vec<(Reason, String)> = Vec::new();
        let mut pending_exec: Vec<(u32, Vec<u8>, usize, od_isa::long_decode::Instruction)> =
            Vec::new();
        loop {
            if !image.in_code(rva) {
                break;
            }
            match marks[rva as usize] & 3 {
                START => {
                    // The run joins code that was already decoded.
                    terminated = true;
                    break;
                }
                INSIDE => {
                    overlaps += 1;
                    break;
                }
                _ => {}
            }
            let at = rva as usize;
            let window = &bytes[at..bytes.len().min(at + 15)];
            let measured = compat32_length(window);
            let rip = image.image.base.wrapping_add(u64::from(rva));
            let ends_run;
            let target;
            let length = match decode(&mut memory, rip, context) {
                Ok(instruction) => {
                    let length = usize::from(instruction.length).max(1);
                    if at + length > bytes.len()
                        || marks[at + 1..at + length].iter().any(|&m| m != NONE)
                    {
                        overlaps += 1;
                        break;
                    }
                    if image.relocation_cuts(rva, length as u32) {
                        address_tables += 1;
                        break;
                    }
                    decoded += 1;
                    run_decoded += 1;
                    decoded_trusted += u64::from(trusted);
                    if measured != Ok(length) && report.mismatches.len() < 50 {
                        report.mismatches.push(json!({
                            "file": name, "rva": format!("{rva:#x}"),
                            "bytes": hex(&window[..window.len().min(length)]),
                            "decoder": length, "measured": format!("{measured:?}"),
                        }));
                    }
                    if exec.is_some() {
                        pending_exec.push((rva, window.to_vec(), length, instruction.clone()));
                    }
                    let (flow_target, falls_through) = flow(&instruction.operation, rva, length);
                    target = flow_target;
                    ends_run = !falls_through;
                    length
                }
                Err(error) => {
                    let Ok(length) = measured else {
                        unmeasured += 1;
                        break;
                    };
                    // The form's label: none for a refusal, `#UD ` for a known invalid form, `#GP ` for
                    // an architectural fault of the decode itself. A host-side fetch error ends the run.
                    let kind = match error {
                        DecodeError::Unsupported { .. } => "",
                        DecodeError::Memory(od_isa::memory::MemoryError::Architectural(_)) => {
                            "#GP "
                        }
                        DecodeError::Memory(_) => {
                            unmeasured += 1;
                            break;
                        }
                        _ => "#UD ",
                    };
                    if at + length > bytes.len()
                        || marks[at + 1..at + length].iter().any(|&m| m != NONE)
                    {
                        overlaps += 1;
                        break;
                    }
                    if image.relocation_cuts(rva, length as u32) {
                        address_tables += 1;
                        break;
                    }
                    let form = &window[..length];
                    let reason = refusal_reason(&mut memory, rip, form, long_context);
                    let key = format!("{kind}{}", signature_in(form, true));
                    match kind {
                        "" => refused += 1,
                        "#UD " => invalid += 1,
                        _ => faulted += 1,
                    }
                    refused_trusted += u64::from(trusted);
                    run_refused += 1;
                    pending_gaps.push((reason, key.clone()));
                    let entry = report.gaps.entry((reason, key)).or_default();
                    entry.trusted += u64::from(trusted);
                    let gap = &mut entry.gap;
                    gap.count += 1;
                    *gap.files.entry(name.to_owned()).or_default() += 1;
                    gap.example
                        .get_or_insert_with(|| (name.to_owned(), u64::from(rva), hex(form)));
                    target = None;
                    ends_run = refused_ends_run(form);
                    length
                }
            };
            marks[at] = mark;
            marks[at + 1..at + length].fill(INSIDE | (mark & TRUSTED));
            if let Some(target) = target
                && image.in_code(target)
            {
                branch_targets += 1;
                if marks[target as usize] == NONE {
                    if trusted {
                        if seen_trusted.insert(target) {
                            seen.insert(target);
                            trusted_queue.push_back(target);
                        }
                    } else if seen.insert(target) {
                        speculative_queue.push_back(target);
                    }
                }
            }
            if ends_run {
                terminated = true;
                break;
            }
            rva += length as u32;
        }
        // A run is plausible code when it ends where code ends (a return, an unconditional
        // transfer, a join with decoded code) and few of its forms are refused; data read as code
        // (strings, tables of non-address values) runs on until it meets other code or the end of
        // the section.
        let plausible = terminated && run_refused * 4 <= run_decoded + 3;
        if plausible {
            decoded_plausible += run_decoded;
            refused_plausible += run_refused;
            for key in pending_gaps {
                if let Some(entry) = report.gaps.get_mut(&key) {
                    entry.plausible += 1;
                }
            }
        }
        if let Some(exec) = exec.as_deref_mut() {
            for (rva, window, length, instruction) in &pending_exec {
                exec.observe(
                    name,
                    *rva,
                    window,
                    &window[..(*length).min(window.len())],
                    instruction,
                    None,
                    false,
                    false,
                    plausible,
                )?;
            }
        }
    }
    let executable_bytes: u64 = image
        .executable
        .iter()
        .map(|&(begin, end)| u64::from(end - begin))
        .sum();
    let count_marks = |wanted: fn(u8) -> bool| -> u64 {
        image
            .executable
            .iter()
            .map(|&(begin, end)| {
                marks[begin as usize..end as usize]
                    .iter()
                    .filter(|&&mark| wanted(mark))
                    .count() as u64
            })
            .sum()
    };
    let covered = count_marks(|mark| mark != NONE);
    let covered_trusted = count_marks(|mark| mark & TRUSTED != 0);
    let fraction = |bytes: u64| {
        if executable_bytes == 0 {
            0.0
        } else {
            (bytes as f64 / executable_bytes as f64 * 10_000.0).round() / 10_000.0
        }
    };
    Ok(json!({
        "file": name,
        "format": "pe32",
        "cpl": 3,
        "mode": "compat32",
        "executable_sections": image.executable.len(),
        "executable_bytes": executable_bytes,
        "starts": {
            "entry": starts[0],
            "exports": starts[1],
            "relocations": starts[2],
            "total": initial,
            "exports_in_code": image.exports.len(),
            "relocation_targets_in_code": image.relocation_targets.len(),
        },
        "branch_targets_followed": branch_targets,
        "targets_discovered": seen.len() - initial,
        "decoded": decoded,
        "decoded_trusted": decoded_trusted,
        "decoded_plausible": decoded_plausible,
        "refused": refused,
        "refused_trusted": refused_trusted,
        "refused_plausible": refused_plausible,
        "decoded_invalid": invalid,
        "decode_faults": faulted,
        "sweeps_stopped_unmeasured": unmeasured,
        "overlaps": overlaps,
        "stopped_at_relocated_address_data": address_tables,
        "covered_bytes": covered,
        "covered_bytes_trusted": covered_trusted,
        "covered_fraction_trusted": fraction(covered_trusted),
        "covered_fraction": fraction(covered),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: u32 = 0x1000_0000;
    const EXPORTS: u32 = 0x1800;
    const RELOCS: u32 = 0x1900;

    /// A PE32 with one executable section at RVA 0x1000 (0x1000 bytes, file offset 0x200) holding
    /// `code`; `exports` are the RVAs of its export table (the export directory is 0x80 bytes at
    /// RVA 0x1800: an RVA inside it is a forwarder), `relocations` are (site RVA, value) pairs of
    /// the HIGHLOW block at RVA 0x1900.
    fn pe32(
        entry: u32,
        code: &[(u32, &[u8])],
        exports: &[u32],
        relocations: &[(u32, u32)],
    ) -> Vec<u8> {
        let mut file = vec![0u8; 0x1200];
        file[0x3c] = 0x80;
        file[0x80..0x84].copy_from_slice(b"PE\0\0");
        file[0x84..0x86].copy_from_slice(&0x14cu16.to_le_bytes());
        file[0x86..0x88].copy_from_slice(&1u16.to_le_bytes());
        file[0x94..0x96].copy_from_slice(&224u16.to_le_bytes());
        let optional = 0x98;
        file[optional..optional + 2].copy_from_slice(&0x10bu16.to_le_bytes());
        file[optional + 16..optional + 20].copy_from_slice(&entry.to_le_bytes());
        file[optional + 28..optional + 32].copy_from_slice(&BASE.to_le_bytes());
        file[optional + 56..optional + 60].copy_from_slice(&0x2000u32.to_le_bytes());
        file[optional + 60..optional + 64].copy_from_slice(&0x200u32.to_le_bytes());
        file[optional + 68..optional + 70].copy_from_slice(&3u16.to_le_bytes());
        file[optional + 92..optional + 96].copy_from_slice(&16u32.to_le_bytes());
        let directory = |file: &mut Vec<u8>, index: usize, rva: u32, size: u32| {
            let at = optional + 96 + index * 8;
            file[at..at + 4].copy_from_slice(&rva.to_le_bytes());
            file[at + 4..at + 8].copy_from_slice(&size.to_le_bytes());
        };
        if !exports.is_empty() {
            directory(&mut file, 0, EXPORTS, 0x80);
        }
        let blocks = 8 + 2 * relocations.len() as u32;
        if !relocations.is_empty() {
            directory(&mut file, 5, RELOCS, blocks);
        }
        let section = optional + 224;
        file[section..section + 5].copy_from_slice(b".text");
        file[section + 8..section + 12].copy_from_slice(&0x1000u32.to_le_bytes());
        file[section + 12..section + 16].copy_from_slice(&0x1000u32.to_le_bytes());
        file[section + 16..section + 20].copy_from_slice(&0x1000u32.to_le_bytes());
        file[section + 20..section + 24].copy_from_slice(&0x200u32.to_le_bytes());
        file[section + 36..section + 40].copy_from_slice(&0x6000_0020u32.to_le_bytes());
        let put = |file: &mut Vec<u8>, rva: u32, bytes: &[u8]| {
            let at = 0x200 + (rva as usize - 0x1000);
            file[at..at + bytes.len()].copy_from_slice(bytes);
        };
        for (rva, bytes) in code {
            put(&mut file, *rva, bytes);
        }
        if !exports.is_empty() {
            put(
                &mut file,
                EXPORTS + 20,
                &(exports.len() as u32).to_le_bytes(),
            );
            put(&mut file, EXPORTS + 28, &(EXPORTS + 0x40).to_le_bytes());
            for (index, rva) in exports.iter().enumerate() {
                put(
                    &mut file,
                    EXPORTS + 0x40 + 4 * index as u32,
                    &rva.to_le_bytes(),
                );
            }
        }
        if !relocations.is_empty() {
            put(&mut file, RELOCS, &0x1000u32.to_le_bytes());
            put(&mut file, RELOCS + 4, &blocks.to_le_bytes());
            for (index, (site, value)) in relocations.iter().enumerate() {
                let entry = (3u16 << 12) | (*site - 0x1000) as u16;
                put(
                    &mut file,
                    RELOCS + 8 + 2 * index as u32,
                    &entry.to_le_bytes(),
                );
                put(&mut file, *site, &value.to_le_bytes());
            }
        }
        file
    }

    /// The `images[0]` entry and the `pe32` section of the report for one PE32 image.
    fn report(name: &str, file: &[u8], exec: bool) -> (Value, Value) {
        let path = std::env::temp_dir().join(format!(
            "od-decode-coverage-pe32-{}-{name}.dll",
            std::process::id()
        ));
        std::fs::write(&path, file).unwrap();
        let report =
            super::super::coverage(&[path.to_string_lossy().into_owned()], None, exec, 50).unwrap();
        std::fs::remove_file(&path).ok();
        (report["images"][0].clone(), report["pe32"].clone())
    }

    #[test]
    fn the_headers_tell_pe32_from_pe32_plus() {
        let file = pe32(0x1000, &[(0x1000, &[0xc3])], &[], &[]);
        assert!(is_pe32(&file));
        let mut x64 = file.clone();
        x64[0x84..0x86].copy_from_slice(&0x8664u16.to_le_bytes());
        x64[0x98..0x9a].copy_from_slice(&0x20bu16.to_le_bytes());
        assert!(!is_pe32(&x64));
        assert!(!is_pe32(&[0; 8]));
        let image = load_image32(&file).unwrap();
        assert_eq!(image.image.base, u64::from(BASE));
        assert_eq!(image.executable, vec![(0x1000, 0x2000)]);
        assert!(load_image32(&x64).is_err());
    }

    #[test]
    fn the_descent_starts_from_the_entry_exports_and_relocation_values_and_follows_direct_transfers()
     {
        let file = pe32(
            0x1000,
            &[
                // call 0x1100; jz 0x100a; inc eax; jmp 0x100b; dec eax; ret
                (
                    0x1000,
                    &[0xe8, 0xfb, 0, 0, 0, 0x74, 3, 0x40, 0xeb, 1, 0x48, 0xc3],
                ),
                // push ebp; mov ebp, esp; ret
                (0x1100, &[0x55, 0x8b, 0xec, 0xc3]),
                // an export: nop; ret
                (0x1200, &[0x90, 0xc3]),
                // a relocated address of code: push eax; ret
                (0x1300, &[0x50, 0xc3]),
            ],
            // 0x1200 is code, 0x1810 a forwarder (inside the export directory), 0x10 is the header.
            &[0x1200, 0x1810, 0x10],
            // The site holds BASE + 0x1300 (code), another BASE + 0x10 (not code); a data site.
            &[(0x1400, BASE + 0x1300), (0x1404, BASE + 0x10)],
        );
        let (image, section) = report("descent", &file, false);
        assert_eq!(image["starts"]["entry"], 1);
        assert_eq!(image["starts"]["exports"], 1);
        assert_eq!(image["starts"]["relocations"], 1);
        assert_eq!(image["starts"]["total"], 3);
        assert_eq!(image["starts"]["exports_in_code"], 1);
        // entry: call, jz, inc, jmp; 0x1100: 3; 0x100a: dec, ret; 0x1200: 2; 0x1300: 2.
        assert_eq!(image["decoded"], 13);
        assert_eq!(image["decoded_trusted"], 11);
        assert_eq!(image["refused"], 0);
        assert_eq!(image["overlaps"], 0);
        assert_eq!(image["targets_discovered"], 3);
        assert_eq!(image["covered_bytes"], 12 + 4 + 2 + 2);
        assert_eq!(image["covered_bytes_trusted"], 12 + 4 + 2);
        assert_eq!(section["refused_total"], 0);
        assert_eq!(section["length_mismatches"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn an_instruction_inside_a_decoded_one_is_an_overlap_and_not_walked() {
        // `mov eax, 0x909090c3` at the entry; an export at its second byte (the `c3`).
        let file = pe32(
            0x1000,
            &[(0x1000, &[0xb8, 0xc3, 0x90, 0x90, 0x90, 0xc3])],
            &[0x1001],
            &[],
        );
        let (image, _) = report("overlap", &file, false);
        assert_eq!(image["decoded"], 2);
        assert_eq!(image["overlaps"], 1);
        assert_eq!(image["covered_bytes"], 6);
    }

    // `INTO` (`CE`) is a 32-bit-only opcode the entry decoder does not model; the fixtures use it as
    // the refused form, so they hold whatever the decoder gains for other opcodes.
    const REFUSED: u8 = 0xce;

    #[test]
    fn the_vex_and_evex_escapes_are_not_compat32_only_opcodes() {
        // `C5 F8 77` (vzeroupper, VEX) and `C4 E1 7C 77` (vzeroall, VEX3) have `mod = 3` and
        // decode in Long64; `62 F1 7C 48 10 C1` (EVEX) is still outside the Long64 decoder;
        // `LDS`, `LES` and `BOUND` with a memory operand (`C5 00`, `C4 00`, `62 00`) are
        // 32-bit-only forms.
        for (code, reason) in [
            (&[0xc5u8, 0xf8, 0x77, 0xc3][..], "long64_decodes"),
            (&[0xc4, 0xe1, 0x7c, 0x77, 0xc3], "long64_decodes"),
            (
                &[0x62, 0xf1, 0x7c, 0x48, 0x10, 0xc1, 0xc3],
                "long64_refuses",
            ),
            (&[0xc5, 0x00, 0xc3], "compat32_only_opcode"),
            (&[0xc4, 0x00, 0xc3], "compat32_only_opcode"),
            (&[0x62, 0x00, 0xc3], "compat32_only_opcode"),
        ] {
            let file = pe32(0x1000, &[(0x1000, code)], &[], &[]);
            let (_, section) = report("vex", &file, false);
            let gaps = section["gaps"].as_array().unwrap();
            assert_eq!(gaps[0]["reason"], reason, "{code:02x?}");
        }
        assert!(is_vex_or_evex(&[0x66, 0xc5, 0xf8]));
        assert!(!is_vex_or_evex(&[0xc5, 0x00]));
        assert!(!is_vex_or_evex(&[0xc5]));
        assert!(!is_vex_or_evex(&[0xce, 0xc0]));
    }

    #[test]
    fn a_refused_form_is_stepped_over_and_the_run_goes_on() {
        // into, nop, into, nop, ret.
        let file = pe32(
            0x1000,
            &[(0x1000, &[REFUSED, 0x90, REFUSED, 0x90, 0xc3])],
            &[],
            &[],
        );
        let (image, section) = report("refused", &file, false);
        assert_eq!(image["decoded"], 3);
        assert_eq!(image["refused"], 2);
        assert_eq!(image["covered_bytes"], 5);
        let gaps = section["gaps"].as_array().unwrap();
        assert_eq!(gaps.len(), 1);
        assert_eq!(gaps[0]["form"], "CE");
        assert_eq!(gaps[0]["reason"], "compat32_only_opcode");
        assert_eq!(gaps[0]["count"], 2);
        assert!(
            gaps[0]["example"]
                .as_str()
                .unwrap()
                .ends_with(".dll+0x1000 ce")
        );
        assert_eq!(section["length_mismatches"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn a_transfer_that_does_not_fall_through_ends_the_run_decoded_or_refused() {
        // Each case: bytes that end the flow, then `nop; nop` that must not be walked. Whether the
        // decoder models the form or refuses it, the run covers exactly the form.
        let cases: [&[u8]; 14] = [
            &[0xcc],
            &[0xcd, 0x29],
            &[0xf4],
            &[0x0f, 0x0b],
            &[0xc3],
            &[0x66, 0xc3],
            &[0x2e, 0xc3],
            &[0xc2, 0x04, 0x00],
            &[0xcb],
            &[0xca, 0x08, 0x00],
            &[0xcf],
            &[0x66, 0xe9, 0xff, 0x7f],
            &[0xff, 0xe0],
            &[0xff, 0x28],
        ];
        for (index, form) in cases.iter().enumerate() {
            let mut code = form.to_vec();
            code.extend([0x90, 0x90]);
            let file = pe32(0x1000, &[(0x1000, &code)], &[], &[]);
            let (image, _) = report(&format!("ends{index}"), &file, false);
            assert_eq!(
                image["covered_bytes"],
                form.len(),
                "the run past {form:02X?}"
            );
        }
        // `INT 3` and `INT 2Dh` are not terminators of the flow in general: `int 2dh` is followed.
        let file = pe32(0x1000, &[(0x1000, &[0xcd, 0x2d, 0x90, 0xc3])], &[], &[]);
        let (image, _) = report("int2d", &file, false);
        assert_eq!(image["covered_bytes"], 4);
    }

    #[test]
    fn a_refusal_is_classified_by_the_64_bit_decoder() {
        // The refused-form terminators with a modelled prefix, and the ModRM check of `FF`.
        assert!(refused_ends_run(&[0x66, 0xc3]));
        assert!(refused_ends_run(&[0x2e, 0xc3]));
        assert!(refused_ends_run(&[0xcd, 0x29]));
        assert!(!refused_ends_run(&[0xcd, 0x21]));
        assert!(refused_ends_run(&[0x0f, 0x0b]));
        assert!(!refused_ends_run(&[0x0f, 0x05]));
        assert!(refused_ends_run(&[0xff, 0x25, 0, 0, 0, 0]));
        assert!(refused_ends_run(&[0xff, 0x28]));
        assert!(!refused_ends_run(&[0xff, 0x15, 0, 0, 0, 0]));
        assert!(!refused_ends_run(&[0xff, 0xd0]));
        assert!(!refused_ends_run(&[0x90]));
        assert!(!refused_ends_run(&[0x66]));
        assert_eq!(Reason::Long64Decodes.name(), "long64_decodes");
        assert_eq!(Reason::Compat32OnlyOpcode.name(), "compat32_only_opcode");
        assert_eq!(Reason::Long64Refuses.name(), "long64_refuses");
        assert_eq!(Reason::Long64NarrowOnly.name(), "long64_narrow_only");
    }

    #[test]
    fn the_gaps_are_ordered_by_trusted_occurrences_before_the_top_cut() {
        // The entry: `into` once (trusted). A relocated target: `into` ... a run of different data-like
        // refusals only speculative runs reach (`into` x3 in a run that never terminates).
        let file = pe32(
            0x1000,
            &[
                (0x1000, &[REFUSED, 0xc3]),
                (0x1100, &[0x8e, 0xd8, 0x8e, 0xd8, 0x8e, 0xd8]),
            ],
            &[],
            &[(0x1400, BASE + 0x1100)],
        );
        let (_, section) = report("order", &file, false);
        let gaps = section["gaps"].as_array().unwrap();
        assert_eq!(gaps[0]["form"], "CE");
        assert_eq!(gaps[0]["count_trusted"], 1);
        for gap in &gaps[1..] {
            assert_eq!(gap["count_trusted"], 0);
        }
    }

    #[test]
    fn a_run_is_plausible_code_only_when_it_ends_like_code() {
        // The entry: into (refused), nop, ret. An export: eight intos run into zero bytes read as
        // `add [eax], al` until the section ends, so the run never terminates.
        let file = pe32(
            0x1000,
            &[(0x1000, &[REFUSED, 0x90, 0xc3]), (0x1100, &[REFUSED; 8])],
            &[0x1100],
            &[],
        );
        let (image, section) = report("plausible", &file, true);
        assert_eq!(image["refused"], 9);
        assert_eq!(image["refused_plausible"], 1);
        assert_eq!(image["decoded_plausible"], 2);
        let gap = &section["gaps"][0];
        assert_eq!(gap["form"], "CE");
        assert_eq!(gap["count"], 9);
        assert_eq!(gap["count_trusted"], 9);
        assert_eq!(gap["count_plausible"], 1);
        let plausible = &section["exec"]["step_outcomes_plausible"];
        assert_eq!(plausible["executed"], 4);
    }

    #[test]
    fn a_relocated_address_is_an_operand_never_the_first_or_a_cut_byte_of_an_instruction() {
        // `call [imm32]` with its relocated address after the opcode is code.
        let call = [0xff, 0x15, 0, 0x20, 0, 0x10, 0xc3];
        let file = pe32(0x1000, &[(0x1000, &call)], &[], &[(0x1002, BASE + 0x2000)]);
        let (image, _) = report("operand", &file, false);
        assert_eq!(image["decoded"], 2);
        assert_eq!(image["stopped_at_relocated_address_data"], 0);
        // An export whose first dword is itself a relocated address is a table, not code.
        let file = pe32(
            0x1000,
            &[(0x1000, &[0xc3])],
            &[0x1300],
            &[(0x1300, BASE + 0x1000)],
        );
        let (image, _) = report("table", &file, false);
        assert_eq!(image["decoded"], 1);
        assert_eq!(image["stopped_at_relocated_address_data"], 1);
        // A site that starts inside the instruction but runs past its end cuts it too.
        let file = pe32(
            0x1000,
            &[(0x1000, &[0x90, 0x90, 0xc3])],
            &[0x1000],
            &[(0x1002, BASE)],
        );
        let (image, _) = report("cut", &file, false);
        assert_eq!(image["stopped_at_relocated_address_data"], 1);
        assert_eq!(image["decoded"], 2);
    }

    #[test]
    fn the_signature_of_32_bit_code_has_no_rex_and_reads_c4_c5_62_by_mod() {
        assert_eq!(signature_in(&[0x48, 0x8b, 0x01], true), "48");
        assert_eq!(signature_in(&[0x48, 0x8b, 0x01], false), "REX.W 8B mem");
        assert_eq!(signature_in(&[0xc4, 0x00], true), "C4 mem");
        assert_eq!(signature_in(&[0x62, 0x00], true), "62 mem");
        assert_eq!(signature_in(&[0xc5, 0xf8, 0x77], true), "C5 (VEX/EVEX)");
        assert_eq!(signature_in(&[0x67, 0x8b, 0x00], true), "67 8B mem");
        assert_eq!(signature_in(&[0x66, 0xe8, 0, 0], true), "66 E8");
        assert_eq!(signature_in(&[0x82, 0xc8, 1], true), "82 /1 reg");
    }

    #[test]
    fn exec_runs_32_bit_forms_in_compatibility_mode_and_reports_the_outcome_kinds() {
        // push eax; mov eax, fs:[0x18] (the TEB self pointer); mov eax, fs:[0x4000] (past the FS
        // limit 0x3c00: #GP); ret.
        let file = pe32(
            0x1000,
            &[(
                0x1000,
                &[
                    0x50, 0x64, 0xa1, 0x18, 0, 0, 0, 0x64, 0xa1, 0, 0x40, 0, 0, 0xc3,
                ],
            )],
            &[],
            &[],
        );
        let (image, section) = report("exec", &file, true);
        assert_eq!(image["decoded"], 4);
        let exec = &section["exec"];
        assert_eq!(exec["mode"], "compat32");
        assert_eq!(exec["cpl"], 3);
        assert_eq!(exec["decoded"], 4);
        let outcomes = &exec["step_outcomes"];
        // Two variants per distinct form; the out-of-limit load faults in both.
        assert_eq!(outcomes["architectural_fault"], 2);
        assert_eq!(outcomes["unsupported"], serde_json::Value::Null);
        assert_eq!(outcomes["executed"], 6);
        let single = exec["exec_single_fault"].as_array().unwrap();
        assert_eq!(single.len(), 1);
        assert_eq!(single[0]["vector"], 13);
    }

    #[test]
    fn a_far_call_is_executed_except_for_an_ldt_selector_or_a_64_bit_target() {
        // The sandbox has a GDT (R3 code32 at 0x23, code64 at 0x33) and no LDT: the verdict "never" of
        // `CALL FAR ptr16:32` in the corpus comes from selectors with TI = 1 (half of the garbage
        // selectors of a static walk) and from the 64-bit segment, not from the form.
        let verdict = |selector: u8| {
            let code = [0x9a, 0x00, 0x10, 0x00, 0x10, selector, 0x00, 0xc3];
            let file = pe32(0x1000, &[(0x1000, &code)], &[], &[]);
            let (_, pe) = report(&format!("farcall{selector:02x}"), &file, true);
            pe["exec"]["forms"]
                .as_array()
                .unwrap()
                .iter()
                .find(|form| form["form"] == "9A")
                .map(|form| form["verdict"].as_str().unwrap().to_string())
        };
        assert_eq!(verdict(0x23), None, "a flat 32-bit target executes");
        assert_eq!(
            verdict(0x99),
            None,
            "a selector beyond the GDT is #GP(selector)"
        );
        assert_eq!(verdict(0x33).as_deref(), Some("never"), "64-bit target");
        assert_eq!(
            verdict(0x0c).as_deref(),
            Some("never"),
            "TI = 1: an LDT selector"
        );
    }
}
