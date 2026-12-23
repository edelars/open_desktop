//! Experiment (turbo loop): translation of one guest block (straight-line code on one 4 KiB page)
//! to AArch64. See the module documentation of `turbo` for the register convention.

use super::{
    CTX_PORT_HELPER, CodeMode, EXIT_BUDGET, EXIT_SLOW, MAX_BLOCK, OP_FILL128, OP_MMIO, OP_WRITE,
    TLB_BITS, TurboEngine,
};
use od_isa::Register;
use od_isa::long_decode::{
    self, AddressBase, ArithmeticKind, CarryFlagOp, ConditionCode, Instruction, LogicKind,
    MemoryOperand, OpcodeMap, Operand, Operation, Prefixes, ShiftKind, Sse3PermuteKind, Sse3Source,
    Sse41FpKind, Sse41Kind, Sse41Operand, SseFpArithKind, SseFpMiscKind, SseFpShape,
    SseLogicPermuteKind, Ssse3IntKind,
};
use od_isa::memory::{AccessContext, GuestMemory, MemoryError};
use od_isa::mmx_int::MmxIntKind;
use od_isa::sse2_int::Sse2IntKind;
use od_isa::state::{OperandSize, RegisterView, X87State};
use od_jit::arm64::a64::{self, Asm, Cond, LSL, Label, XZR};

pub(crate) enum Compiled {
    /// Code address, instruction count and contiguous guest byte length of the emitted prefix.
    Block(usize, usize, u64),
    /// The first instruction is not translated (its decode, when it decoded on the page).
    Slow,
    Rdtsc,
    NoSpace,
    /// The first instruction needs bytes of the next page.
    Crossing,
}

/// Instruction fetches from one host page (decode only), and the next page when given.
struct CodePage {
    host: *const u8,
    page: u64,
    next: Option<*const u8>,
    outside: bool,
    crossed: bool,
    detail_fetches: Option<Vec<(u64, u8)>>,
}

impl GuestMemory for CodePage {
    fn fetch(&mut self, address: u64, _: AccessContext) -> Result<u8, MemoryError> {
        if address >> 12 == self.page {
            // SAFETY: `host` is the host address of the 4 KiB guest page `page`.
            let byte = unsafe { *self.host.add((address & 0xfff) as usize) };
            if let Some(fetches) = &mut self.detail_fetches {
                fetches.push((address, byte));
            }
            return Ok(byte);
        }
        if address >> 12 == self.page.wrapping_add(1)
            && let Some(next) = self.next
        {
            self.crossed = true;
            // SAFETY: `next` is the host address of the following guest page.
            let byte = unsafe { *next.add((address & 0xfff) as usize) };
            if let Some(fetches) = &mut self.detail_fetches {
                fetches.push((address, byte));
            }
            return Ok(byte);
        }
        self.outside = true;
        Err(MemoryError::Backend("turbo: outside the page".into()))
    }
    fn read(&mut self, _: u64, _: AccessContext, _: &mut [u8]) -> Result<(), MemoryError> {
        Err(MemoryError::Backend("turbo decode reads no data".into()))
    }
    fn write(&mut self, _: u64, _: AccessContext, _: &[u8]) -> Result<(), MemoryError> {
        Err(MemoryError::Backend("turbo decode writes nothing".into()))
    }
    fn mfence(&mut self, _: AccessContext) -> Result<(), MemoryError> {
        Err(MemoryError::Backend("turbo decode has no fence".into()))
    }
}

fn detail_fetch_bytes(fetches: &[(u64, u8)], rip: u64, end_rip: u64) -> Option<Vec<u8>> {
    let len = usize::try_from(end_rip.checked_sub(rip)?).ok()?;
    let mut bytes = vec![None; len];
    for &(address, byte) in fetches {
        if let Some(index) = address
            .checked_sub(rip)
            .and_then(|v| usize::try_from(v).ok())
            && let Some(slot) = bytes.get_mut(index)
        {
            if slot.is_some_and(|previous| previous != byte) {
                return None;
            }
            *slot = Some(byte);
        }
    }
    bytes.into_iter().collect()
}

#[cfg(test)]
mod detail_fetch_tests {
    use super::{CodePage, detail_fetch_bytes};
    use od_isa::memory::{AccessContext, GuestMemory};
    #[test]
    fn requires_complete_consistent_fetched_bytes() {
        assert_eq!(
            detail_fetch_bytes(&[(4, 1), (5, 2), (4, 1), (6, 9)], 4, 6),
            Some(vec![1, 2])
        );
        assert_eq!(detail_fetch_bytes(&[(4, 1)], 4, 6), None);
        assert_eq!(detail_fetch_bytes(&[(4, 1), (4, 3), (5, 2)], 4, 6), None);
        assert_eq!(detail_fetch_bytes(&[], 6, 4), None);
    }
    #[test]
    fn code_page_records_exact_returned_bytes_only_when_enabled() {
        let bytes = [0x90u8; 4096];
        let mut page = CodePage {
            host: bytes.as_ptr(),
            page: 1,
            next: None,
            outside: false,
            crossed: false,
            detail_fetches: Some(Vec::new()),
        };
        assert_eq!(page.fetch(0x1003, AccessContext::default()).unwrap(), 0x90);
        assert_eq!(page.detail_fetches.as_deref(), Some(&[(0x1003, 0x90)][..]));
        page.detail_fetches = None;
        assert_eq!(page.fetch(0x1004, AccessContext::default()).unwrap(), 0x90);
        assert!(page.detail_fetches.is_none());
    }
}

// Flag liveness bits.
const F_CF: u8 = 1;
const F_PF: u8 = 2;
const F_AF: u8 = 4;
const F_ZF: u8 = 8;
const F_SF: u8 = 16;
const F_OF: u8 = 32;
const F_ALL: u8 = 63;

#[derive(Clone, Copy, PartialEq, Eq)]
enum AluKind {
    Arith(ArithmeticKind),
    Logic(LogicKind),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Straight,
    Terminator,
    Fallback,
}

/// What the translator does with one instruction.
#[derive(Clone, Copy)]
pub(super) struct Plan {
    role: Role,
    reads: u8,
    writes: u8,
    can_exit: bool,
}

impl Plan {
    /// A decoded instruction left to the general step. Keep its bytes for
    /// invalidation but never include it in the prefix passed to the emitter.
    const FALLBACK: Self = Self {
        role: Role::Fallback,
        reads: F_ALL,
        writes: 0,
        can_exit: true,
    };
}

/// REG-PIN stage 10: the exact byte port forms the general step runs (`commit_pio_u8` and
/// `commit_pio_imm8`): the bare `EC`/`EE` (length 1) and the `E4 ib`/`E6 ib` (length 2), no
/// prefix at all. Word and dword forms, any prefix and every other port operation stay the
/// general step's.
fn port_form(insn: &Instruction) -> bool {
    insn.prefixes == Prefixes::default()
        && match insn.operation {
            Operation::InAlDx | Operation::OutDxAl => insn.length == 1,
            Operation::InAlImm8 { .. } | Operation::OutImm8Al { .. } => insn.length == 2,
            _ => false,
        }
}

fn cond_reads(condition: ConditionCode) -> u8 {
    use ConditionCode::*;
    match condition {
        Overflow | NotOverflow => F_OF,
        Below | AboveOrEqual => F_CF,
        Equal | NotEqual => F_ZF,
        BelowOrEqual | Above => F_CF | F_ZF,
        Sign | NotSign => F_SF,
        Parity | NotParity => F_PF,
        Less | GreaterOrEqual => F_SF | F_OF,
        LessOrEqual | Greater => F_ZF | F_SF | F_OF,
    }
}

fn arm_cond(condition: ConditionCode) -> Option<Cond> {
    use ConditionCode::*;
    Some(match condition {
        Overflow => Cond::Vs,
        NotOverflow => Cond::Vc,
        Below => Cond::Lo,
        AboveOrEqual => Cond::Hs,
        Equal => Cond::Eq,
        NotEqual => Cond::Ne,
        BelowOrEqual => Cond::Ls,
        Above => Cond::Hi,
        Sign => Cond::Mi,
        NotSign => Cond::Pl,
        Less => Cond::Lt,
        GreaterOrEqual => Cond::Ge,
        LessOrEqual => Cond::Le,
        Greater => Cond::Gt,
        Parity | NotParity => return None,
    })
}

fn canonical(address: u64) -> bool {
    ((address as i64) >> 47) == 0 || ((address as i64) >> 47) == -1
}

/// [`mem_ok`] for the dedicated GS/FS variant arms and the generic segmented forms: their
/// templates add the segment base (`address` with `gs`, which follows the stamp, or
/// `segmented_address`). The dedicated variants arrive with Flat-stamped operands (the
/// segment lives in the variant); the FS emit arms stamp their copy, and this admits the
/// stamped copy beside the Flat form. 32-bit addressing is admitted on the terms of [`mem_ok`].
fn mem_ok_seg(mem: &MemoryOperand) -> bool {
    matches!(mem.address_size, OperandSize::Qword | OperandSize::Dword)
}

fn mem_ok(mem: &MemoryOperand) -> bool {
    // S7-32 W3: an FS/GS-relative operand needs the segment base the templates do not add: the
    // general step owns it. A null override (zero base) stays with the templates. 32-bit
    // addressing (`67` prefix) is admitted: `address_to` masks the computed sum to 32 bits
    // (immediate forms mask by `address_size`, the register forms `uxtw` the sum).
    matches!(mem.address_size, OperandSize::Qword | OperandSize::Dword)
        && !matches!(
            mem.segment,
            od_isa::long_decode::MemorySegment::Fs | od_isa::long_decode::MemorySegment::Gs
        )
}

fn size_bytes(size: OperandSize) -> u32 {
    size.bytes() as u32
}

/// The profiled MXCSR memory forms. Other prefixes and 32-bit addressing stay general.
fn mxcsr_form(insn: &Instruction) -> Option<(bool, MemoryOperand)> {
    let (load, mem) = match insn.operation {
        Operation::LdmxcsrMemory { source } => (true, source),
        Operation::Stmxcsr(destination) => (false, destination),
        _ => return None,
    };
    if insn.prefixes.group1.is_some()
        || insn.prefixes.operand_override
        || insn.prefixes.address_override
        || insn.prefixes.rex.is_some()
        || !matches!(insn.prefixes.segment, None | Some(0x65))
        || mem.address_size != OperandSize::Qword
        || mem.size != OperandSize::Dword
        || !matches!(
            mem.segment,
            od_isa::long_decode::MemorySegment::Flat | od_isa::long_decode::MemorySegment::Gs
        )
    {
        return None;
    }
    Some((load, mem))
}

/// The plan of `insn`, or `None` when the block ends before it.
pub(super) fn plan_of(insn: &Instruction) -> bool {
    plan(insn).is_some()
}

fn plan(insn: &Instruction) -> Option<Plan> {
    if mxcsr_form(insn).is_some() {
        return Some(Plan {
            role: Role::Straight,
            reads: 0,
            writes: 0,
            can_exit: true,
        });
    }
    // S7-32 W3: an operand stamped with the FS/GS segment needs a base the templates do not add.
    // Only an FS/GS prefix can stamp one, so the walk of the operation runs for those alone.
    if !matches!(insn.operation, Operation::Mov { dst: Operand::Register(_), src: Operand::Memory(m) } if m.size == OperandSize::Byte)
        // CMPXCHG16B admits the segment form: its template routes through `segmented_address`.
        && !matches!(insn.operation, Operation::Cmpxchg16b { .. })
        // The dedicated FS variants: their templates add the FS base exactly like the GS twins
        // (their operands arrive Flat-stamped, so the exemption is belt-and-braces).
        && !matches!(
            insn.operation,
            Operation::AddFsLoad { .. }
                | Operation::CmpFsLoad { .. }
                | Operation::LogicFsLoad { .. }
                | Operation::SubFsMem { .. }
                | Operation::CmpFsMem { .. }
                | Operation::AddFsMem { .. }
                | Operation::CmpFsMemImm { .. }
                | Operation::AddFsMemImm { .. }
                | Operation::SubFsMemImm { .. }
                | Operation::LogicFsMemImm { .. }
                | Operation::TestFsMemByte { .. }
                | Operation::TestFsMemWord { .. }
                | Operation::TestFsMemWide { .. }
                | Operation::MovFsStore { .. }
                | Operation::MovFsMemByteImm { .. }
                | Operation::MovFsMemImm { .. }
                | Operation::MovzxFsLoadB { .. }
                | Operation::MovzxFsLoadW { .. }
                | Operation::MovsxFsLoadB { .. }
                | Operation::MovsxdFsLoad { .. }
                | Operation::IncDecFsMem { .. }
        )
        // The generic GP families whose templates add the stamped base (`alu`/`load_into`/
        // `store_into` through `address` with the segment, Mov/Extend through
        // `segmented_address`, Imul through `source_value`).
        && !matches!(
            insn.operation,
            Operation::Arithmetic { .. }
                | Operation::Logic { .. }
                | Operation::Mov { .. }
                | Operation::MovImmediate { .. }
                | Operation::Extend { .. }
                | Operation::Imul { .. }
        )
        // The dedicated segmented locked/RMW variants: their templates add the stamped base
        // (`segmented_address`, or `alu` for the OR forms). (`LockSubDwordImm8`'s exemption
        // is belt-and-braces: the decoder refuses segment prefixes for the LOCK group.)
        && !matches!(
            insn.operation,
            Operation::CmpxchgFsMem { .. }
                | Operation::CmpxchgGsMem { .. }
                | Operation::XaddFsMem { .. }
                | Operation::XaddGsMem { .. }
                | Operation::OrFsMem { .. }
                | Operation::OrGsMem { .. }
                | Operation::PushFsMem { .. }
                | Operation::PushGsMem { .. }
                | Operation::LockSubDwordImm8 { .. }
        )
        && matches!(insn.prefixes.segment, Some(0x64 | 0x65))
        && matches!(
            insn.operation.memory_segment(),
            od_isa::long_decode::MemorySegment::Fs | od_isa::long_decode::MemorySegment::Gs
        )
    {
        return None;
    }
    // REG-PIN stage 6: PCMPISTRI with both operands in XMM registers through `pcmpistri_helper`:
    // ECX and the six flags (PF and AF cleared) change, and the FP member's gate can end the run.
    // REG-PIN stage 9: the memory form through `pcmpistri_memory_helper` (the same flags; the
    // 16-byte operand is read with the general step's checks). The plan admits exactly the forms
    // `sse_form` has, so an operand the emitter leaves (an FS/GS-stamped memory operand) ends
    // the block before the instruction instead of dropping the whole block as `Compiled::Slow`.
    if matches!(
        sse_form(insn),
        Some(
            SseForm::Pcmpistri { .. } | SseForm::PcmpistriMemory { .. } | SseForm::PcmpStrx { .. }
        )
    ) {
        return Some(Plan {
            role: Role::Straight,
            reads: 0,
            writes: F_ALL,
            can_exit: true,
        });
    }
    // TURBO_SSE S2b: COMISS/UCOMISS write ZF, PF and CF and clear OF, SF and AF, so the plan
    // is PTEST's (every arithmetic flag written).
    if matches!(sse_form(insn), Some(SseForm::FpComi { .. })) {
        return Some(Plan {
            role: Role::Straight,
            reads: 0,
            writes: F_ALL,
            can_exit: true,
        });
    }
    // TURBO_SSE S5: PTEST writes ZF and CF and clears AF, OF, PF and SF (SDM Vol. 2B "PTEST"),
    // so its plan writes every arithmetic flag, unlike the other SSE forms below.
    if matches!(sse_form(insn), Some(SseForm::Ptest { .. })) {
        return Some(Plan {
            role: Role::Straight,
            reads: 0,
            writes: F_ALL,
            can_exit: true,
        });
    }
    // S7-32: the SSE forms of the FP member leave when the member's gate is closed (any of them
    // can exit) and change no flag.
    if sse_form(insn).is_some() {
        return Some(Plan {
            role: Role::Straight,
            reads: 0,
            writes: 0,
            can_exit: true,
        });
    }
    // The former fast-path class, extended to the generic segmented GP families: an FS/GS
    // prefix refuses the class in `fast_handler`, but their templates add the stamped base,
    // so the same no-group1 condition admits them here.
    let fast = od_isa::execute::fast_handler(insn).is_some()
        || (insn.prefixes.group1.is_none()
            && matches!(insn.prefixes.segment, Some(0x64 | 0x65))
            && matches!(
                insn.operation,
                Operation::Arithmetic { .. }
                    | Operation::Logic { .. }
                    | Operation::Mov { .. }
                    | Operation::MovImmediate { .. }
                    | Operation::Extend { .. }
                    | Operation::Imul { .. }
            ));
    let size = insn.operand_size;
    let p = |role, reads, writes, can_exit| {
        Some(Plan {
            role,
            reads,
            writes,
            can_exit,
        })
    };
    match insn.operation {
        Operation::Arithmetic { kind, dst, src } if fast => {
            let mem = matches!(dst, Operand::Memory(_)) || matches!(src, Operand::Memory(_));
            if let Operand::Memory(m) = dst {
                if !mem_ok_seg(&m) {
                    return None;
                }
            }
            if let Operand::Memory(m) = src {
                if !mem_ok_seg(&m) {
                    return None;
                }
            }
            match kind {
                // REG-PIN stage 4: 8- and 16-bit ADC/SBB too (`arith_flags`).
                ArithmeticKind::Adc | ArithmeticKind::Sbb => p(Role::Straight, F_CF, F_ALL, mem),
                ArithmeticKind::Inc | ArithmeticKind::Dec => {
                    p(Role::Straight, F_CF, F_ALL & !F_CF, mem)
                }
                _ => p(Role::Straight, 0, F_ALL, mem),
            }
        }
        Operation::Logic { kind, dst, src } if fast => {
            if let Operand::Memory(m) = dst {
                if !mem_ok_seg(&m) {
                    return None;
                }
            }
            if let Operand::Memory(m) = src {
                if !mem_ok_seg(&m) {
                    return None;
                }
            }
            let mem = matches!(dst, Operand::Memory(_)) || matches!(src, Operand::Memory(_));
            if kind == LogicKind::Not {
                return p(Role::Straight, 0, 0, mem);
            }
            p(Role::Straight, 0, F_ALL & !F_AF, mem)
        }
        Operation::Shift {
            kind: kind @ (ShiftKind::Shld | ShiftKind::Shrd),
            dst: Operand::Register(_),
            source: Some(Operand::Register(_)),
            count: Operand::Immediate(count),
            ..
        } if fast && matches!(size, OperandSize::Dword | OperandSize::Qword) => {
            let _ = kind;
            let width = size_bytes(size) * 8;
            let masked = (count as u32) & if width == 64 { 0x3f } else { 0x1f };
            if masked == 0 {
                return p(Role::Straight, 0, 0, false);
            }
            if masked == 1 {
                p(Role::Straight, 0, F_CF | F_PF | F_ZF | F_SF | F_OF, false)
            } else {
                p(Role::Straight, F_OF, F_CF | F_PF | F_ZF | F_SF, false)
            }
        }
        // REG-PIN stage 4: the shift forms of `shift_any`.
        Operation::Shift { .. } if shift_any_admitted(insn) => {
            let Operation::Shift {
                kind, dst, count, ..
            } = insn.operation
            else {
                unreachable!()
            };
            let memory = matches!(dst, Operand::Memory(_));
            let Operand::Immediate(count) = count else {
                // A count in CL: decided at run time (a count of 0 changes no flag, so everything
                // before stays needed); a narrow SHL/SHR/SAR by the width or more leaves before it.
                return p(Role::Straight, F_ALL, 0, true);
            };
            let masked = (count as u32)
                & if size == OperandSize::Qword {
                    0x3f
                } else {
                    0x1f
                };
            let rotate = matches!(
                kind,
                ShiftKind::Rol | ShiftKind::Ror | ShiftKind::Rcl | ShiftKind::Rcr
            );
            // The through-carry loop reads the incoming CF: declare the read so liveness
            // keeps an in-block producer's carry (as ADC does).
            let reads = if matches!(kind, ShiftKind::Rcl | ShiftKind::Rcr) {
                F_CF
            } else {
                0
            };
            if masked == 0 {
                p(Role::Straight, 0, 0, memory)
            } else if rotate && masked == 1 {
                p(Role::Straight, reads, F_CF | F_OF, memory)
            } else if rotate {
                p(Role::Straight, reads, F_CF, memory)
            } else if masked == 1 {
                p(Role::Straight, 0, F_CF | F_PF | F_ZF | F_SF | F_OF, memory)
            } else {
                p(Role::Straight, F_OF, F_CF | F_PF | F_ZF | F_SF, memory)
            }
        }
        Operation::Shift {
            kind,
            dst: Operand::Register(_),
            source: None,
            count,
            ..
        } if fast => {
            let width = size_bytes(size) * 8;
            let by_cl = |view: RegisterView| {
                view.register() == Register::Rcx
                    && view.size() == OperandSize::Byte
                    && view.shift() == 0
            };
            if width < 32 {
                // S7-32 J1d: 8/16-bit SHL/SHR/SAR by CL (AH..BH too): a count of 0 changes no
                // flag (everything before stays needed); a masked count of the width or more
                // leaves before the instruction (the general step runs it).
                if let Operand::Register(view) = count {
                    return (by_cl(view)
                        && matches!(kind, ShiftKind::Shl | ShiftKind::Shr | ShiftKind::Sar))
                    .then_some(Plan {
                        role: Role::Straight,
                        reads: F_ALL,
                        writes: 0,
                        can_exit: true,
                    });
                }
                // 8/16-bit SHL/SHR/SAR by an immediate below the width.
                let Operand::Immediate(count) = count else {
                    return None;
                };
                let masked = (count as u32) & 0x1f;
                if !matches!(kind, ShiftKind::Shl | ShiftKind::Shr | ShiftKind::Sar)
                    || masked >= width
                {
                    return None;
                }
                if masked == 0 {
                    return p(Role::Straight, 0, 0, false);
                }
                return if masked == 1 {
                    p(Role::Straight, 0, F_CF | F_PF | F_ZF | F_SF | F_OF, false)
                } else {
                    p(Role::Straight, F_OF, F_CF | F_PF | F_ZF | F_SF, false)
                };
            }
            match count {
                Operand::Immediate(count) => {
                    let masked = (count as u32) & if width == 64 { 0x3f } else { 0x1f };
                    match kind {
                        ShiftKind::Shl | ShiftKind::Shr | ShiftKind::Sar => {
                            if masked == 0 {
                                return p(Role::Straight, 0, 0, false);
                            }
                            if masked == 1 {
                                p(Role::Straight, 0, F_CF | F_PF | F_ZF | F_SF | F_OF, false)
                            } else {
                                p(Role::Straight, F_OF, F_CF | F_PF | F_ZF | F_SF, false)
                            }
                        }
                        ShiftKind::Rol | ShiftKind::Ror => {
                            if masked == 0 {
                                return p(Role::Straight, 0, 0, false);
                            }
                            if masked == 1 {
                                p(Role::Straight, 0, F_CF | F_OF, false)
                            } else {
                                p(Role::Straight, 0, F_CF, false)
                            }
                        }
                        _ => None,
                    }
                }
                // SHL/SHR/SAR and (S7-32 J1d) ROL/ROR r32/r64 by CL.
                Operand::Register(view)
                    if by_cl(view)
                        && matches!(
                            kind,
                            ShiftKind::Shl
                                | ShiftKind::Shr
                                | ShiftKind::Sar
                                | ShiftKind::Rol
                                | ShiftKind::Ror
                        ) =>
                {
                    // A count of 0 changes no flag: everything before stays needed.
                    p(Role::Straight, F_ALL, 0, false)
                }
                _ => None,
            }
        }
        Operation::Mov { dst, src } if fast => {
            for operand in [dst, src] {
                if let Operand::Memory(m) = operand {
                    if !mem_ok_seg(&m) {
                        return None;
                    }
                }
            }
            let mem = matches!(dst, Operand::Memory(_)) || matches!(src, Operand::Memory(_));
            p(Role::Straight, 0, 0, mem)
        }
        Operation::MovImmediate { dst, .. } if fast => {
            if let Operand::Memory(m) = dst {
                if !mem_ok_seg(&m) {
                    return None;
                }
            }
            p(Role::Straight, 0, 0, matches!(dst, Operand::Memory(_)))
        }
        Operation::Extend { src, .. } if fast => {
            if let Operand::Memory(m) = src {
                if !mem_ok_seg(&m) {
                    return None;
                }
            }
            p(Role::Straight, 0, 0, matches!(src, Operand::Memory(_)))
        }
        Operation::Lea { src, .. } if fast => {
            if src.address_size != OperandSize::Qword && src.address_size != OperandSize::Dword {
                return None;
            }
            p(Role::Straight, 0, 0, false)
        }
        Operation::Imul { src, .. } if fast => {
            if let Operand::Memory(m) = src {
                if !mem_ok_seg(&m) {
                    return None;
                }
            }
            p(
                Role::Straight,
                0,
                F_CF | F_OF,
                matches!(src, Operand::Memory(_)),
            )
        }
        Operation::StackRegister { .. } if fast => {
            if !matches!(size, OperandSize::Qword | OperandSize::Word) {
                return None;
            }
            p(Role::Straight, 0, 0, true)
        }
        Operation::Branch { condition, .. } if fast => {
            p(Role::Terminator, cond_reads(condition), 0, false)
        }
        // LOOP/JRCXZ: the decoder gives only the bare and `67` forms; the count decrement
        // commits either way, LOOPE/LOOPNE also read ZF.
        Operation::Loop { .. } | Operation::Jrcxz { .. } => p(Role::Terminator, 0, 0, false),
        Operation::Loope { .. } | Operation::Loopne { .. } => p(Role::Terminator, F_ZF, 0, false),
        Operation::Jump { .. } if fast => p(Role::Terminator, 0, 0, false),
        Operation::Call { .. } if fast => p(Role::Terminator, 0, 0, true),
        // REG-PIN stage 4: `2E E8 cd` (a lone CS/DS/ES/SS override, which the general step takes
        // as `E8 cd`, S4-38L7af): the calls of the Linux kernel to its retpoline thunks (GCC
        // `-mindirect-branch-cs-prefix`) are this form.
        Operation::Call { .. }
            if insn.opcode.map == OpcodeMap::Primary
                && insn.opcode.byte == 0xe8
                && matches!(insn.prefixes.segment, Some(0x26 | 0x2e | 0x36 | 0x3e))
                && insn.prefixes
                    == (Prefixes {
                        segment: insn.prefixes.segment,
                        ..Prefixes::default()
                    }) =>
        {
            p(Role::Terminator, 0, 0, true)
        }
        Operation::Return { .. } if fast => p(Role::Terminator, 0, 0, true),
        Operation::Nop | Operation::NopModrm if fast => p(Role::Straight, 0, 0, false),
        Operation::SetCondition { condition, dst, .. }
            if insn.prefixes.group1.is_none()
                && !matches!(insn.prefixes.segment, Some(0x64 | 0x65)) =>
        {
            match dst {
                Operand::Register(_) => p(Role::Straight, cond_reads(condition), 0, false),
                Operand::Memory(m) if mem_ok(&m) => {
                    p(Role::Straight, cond_reads(condition), 0, true)
                }
                _ => None,
            }
        }
        Operation::ConditionalMove {
            condition,
            dst,
            src,
        } if insn.opcode.map == OpcodeMap::Escape0f
            && (0x40..=0x4f).contains(&insn.opcode.byte)
            && insn.prefixes.group1.is_none()
            && !matches!(insn.prefixes.segment, Some(0x64 | 0x65))
            && matches!(
                dst.size(),
                OperandSize::Word | OperandSize::Dword | OperandSize::Qword
            ) =>
        {
            match src {
                Operand::Register(_) => p(Role::Straight, cond_reads(condition), 0, false),
                Operand::Memory(m) if mem_ok(&m) => {
                    p(Role::Straight, cond_reads(condition), 0, true)
                }
                _ => None,
            }
        }
        Operation::IndirectCall { operand }
            if insn.opcode.map == OpcodeMap::Primary
                && insn.opcode.byte == 0xff
                && insn.prefixes.group1.is_none()
                && !insn.prefixes.operand_override =>
        {
            match operand {
                Operand::Register(view)
                    if insn.prefixes.segment.is_none()
                        && !insn.prefixes.address_override
                        && insn
                            .prefixes
                            .rex
                            .is_none_or(|rex| matches!(rex, 0x41 | 0x48 | 0x49))
                        && view.size() == OperandSize::Qword =>
                {
                    p(Role::Terminator, 0, 0, true)
                }
                Operand::Memory(m)
                    if !matches!(insn.prefixes.segment, Some(0x64 | 0x65))
                        && mem_ok(&m)
                        && m.size == OperandSize::Qword =>
                {
                    p(Role::Terminator, 0, 0, true)
                }
                _ => None,
            }
        }
        Operation::IndirectJump { operand }
            if insn.opcode.map == OpcodeMap::Primary
                && insn.opcode.byte == 0xff
                && insn.prefixes.group1.is_none()
                && insn.prefixes.segment.is_none()
                && !insn.prefixes.operand_override =>
        {
            match operand {
                Operand::Register(view) if view.size() == OperandSize::Qword => {
                    p(Role::Terminator, 0, 0, true)
                }
                Operand::Memory(m) if mem_ok(&m) && m.size == OperandSize::Qword => {
                    p(Role::Terminator, 0, 0, true)
                }
                _ => None,
            }
        }
        Operation::Leave => p(Role::Straight, 0, 0, true),
        Operation::Rdtsc if is_rdtsc(insn) => p(Role::Straight, 0, 0, true),
        // S7-32 J1c: MOV r64, CR8 and MOV CR8, r64 (the canonical encodings the decoder gives these
        // variants: a lone REX, mod = 11) where the general step runs them: the set's CR8 member
        // (the code leaves before the instruction without it, and before a write with bits 63:4
        // set: #GP(0)); class `Privileged`, so none at CPL3 (`plan_for`). The six arithmetic flags
        // become undefined with their values kept (`effects_of`).
        Operation::ReadControl { cr: 8, .. } | Operation::WriteControl { cr: 8, .. } => {
            p(Role::Straight, 0, 0, true)
        }
        // REG-PIN stage 4: MOV RAX, CR0 and MOV RAX, CR4 (`ReadCr0`, `ReadCr4`: the decoder gives
        // them for `0F 20 C0` and `0F 20 E0` without a prefix) and MOV r64, CR4 (`ReadCr4Into`)
        // in the exact form the general step runs (`read_cr_into_exact`); class `Privileged`, so
        // none at CPL3 (`plan_for`). They leave before themselves where the general step would
        // not read the register (`ctx.control_reads`); the six arithmetic flags become undefined
        // with their values kept (`effects_of`).
        Operation::ReadCr0 | Operation::ReadCr4 => p(Role::Straight, 0, 0, true),
        Operation::ReadCr4Into(_) if read_cr_into_exact(insn) => p(Role::Straight, 0, 0, true),
        // TURBO_GEEKBENCH T7: MOV r64, CR3/CR2 (RAX and into-register forms) in the exact
        // shapes the general step runs; the cell gates (`cr3_reads`/`cr2_reads`) leave before
        // the instruction where the state does not model the register.
        Operation::ReadCr3 | Operation::ReadCr2 if read_cr_rax_exact(insn) => {
            p(Role::Straight, 0, 0, true)
        }
        Operation::ReadCr3Into(_) | Operation::ReadCr2Into(_) if read_cr_into_exact(insn) => {
            p(Role::Straight, 0, 0, true)
        }
        // TURBO_GEEKBENCH T6/T7/T8: the privileged/system families through `privileged_helper`
        // (CR0/CR3/CR4 writes, SWAPGS, SYSCALL/SYSRET, FXSAVE/XSAVE, LGDT/LIDT/SGDT/SIDT):
        // the exact shapes the general step runs (the write twins of the read shapes above,
        // the bare system forms), class `Privileged`/`CplSpecific`/`Cr4Gated` except the
        // Neutral FX forms, so `plan_for` keeps the CPL3 ones out except SYSCALL and the FX
        // family. The template gates on `ctx.privileged` and the helper's own refusals leave
        // before the instruction; the six arithmetic flags' definedness is the helper's (the
        // step clears it for the CR writes, SYSCALL defines the FMASK bits).
        Operation::WriteCr0 | Operation::WriteCr0Rdi | Operation::WriteCr4 => {
            p(Role::Straight, 0, 0, true)
        }
        Operation::WriteCr4From(_) if write_cr_into_exact(insn) => p(Role::Straight, 0, 0, true),
        Operation::WriteCr3 if write_cr_rax_exact(insn) => p(Role::Straight, 0, 0, true),
        Operation::WriteCr3From(_) if write_cr_into_exact(insn) => p(Role::Straight, 0, 0, true),
        Operation::WriteControl { cr: 0 | 2, .. } => p(Role::Straight, 0, 0, true),
        Operation::Swapgs if insn.length == 3 && insn.prefixes == Prefixes::default() => {
            p(Role::Straight, 0, 0, true)
        }
        // POPFQ (TURBO_GEEKBENCH T9): the exact shapes of the general step's CPL0 arm
        // (`9D` bare, `48 9D`), through `privileged_helper` (`popf_set`); the member
        // gate (`with_popf_cpl0`) and the TF refusals are the helper's. Class
        // `IoplSensitive(Popf)`, so `plan_for` keeps it out at CPL3.
        Operation::PopFlags if popfq_exact(insn) => p(Role::Straight, 0, 0, true),
        Operation::Syscall if insn.length == 2 && insn.prefixes == Prefixes::default() => {
            p(Role::Straight, 0, 0, true)
        }
        Operation::Sysret
            if (insn.operand_size == OperandSize::Qword
                && insn.length == 3
                && insn.prefixes
                    == (Prefixes {
                        rex: Some(0x48),
                        ..Prefixes::default()
                    }))
                || (insn.operand_size == OperandSize::Dword
                    && insn.length == 2
                    && insn.prefixes == Prefixes::default()) =>
        {
            p(Role::Straight, 0, 0, true)
        }
        Operation::LoadGdtr { .. }
        | Operation::LoadIdtr { .. }
        | Operation::StoreGdtr { .. }
        | Operation::StoreIdtr { .. } => p(Role::Straight, 0, 0, true),
        // TURBO_GEEKBENCH T10: the x87 family of the FP member through `privileged_helper`
        // (`turbo_x87_step` runs the set's own executors; the template gates on
        // `ctx.privileged`, the helper refuses without the FP cell).
        Operation::X87 { .. }
        | Operation::X87Image { .. }
        | Operation::F2xm1
        | Operation::Fyl2x
        | Operation::Fptan
        | Operation::Fpatan
        | Operation::Fyl2xp1
        | Operation::Fsincos
        | Operation::Fsin
        | Operation::Fcos
        | Operation::Fwait => p(Role::Straight, 0, 0, true),
        // The narrow x87 variants (FLD1, FADDP ST(i), …): separate `Operation`s on the
        // D8–DF escape bytes, one executor (`x87_form_of`) behind the same helper.
        _ if is_x87_opcode(insn) => p(Role::Straight, 0, 0, true),
        Operation::FxsaveRipRelative(_)
        | Operation::Fxsave64RaxDisp8(_)
        | Operation::Fxsave64R12(_)
        | Operation::Fxrstor64RbxDisp8(_)
        | Operation::Fxrstor64RipRelative(_)
        | Operation::Fxrstor64Rdi(_)
        | Operation::Fxsave { .. }
        | Operation::Fxrstor { .. }
        | Operation::Xsave { .. }
        | Operation::Xrstor { .. } => p(Role::Straight, 0, 0, true),
        Operation::RepMovs { size: _ } | Operation::RepStos { size: _ }
            if insn.opcode.map == OpcodeMap::Primary
                && insn.prefixes.group1 == Some(0xf3)
                && insn.prefixes.segment.is_none()
                && insn.address_size == OperandSize::Qword
                && rep_admitted(insn) =>
        {
            p(Role::Straight, 0, 0, true)
        }
        // LODS: one read, then the accumulator and RSI commit (the general step is atomic
        // the same way). The direction comes from the state's DF at run time.
        Operation::Lods { .. } => p(Role::Straight, 0, 0, true),
        // S7-32: REPE CMPS (64-bit addresses) through `cmps_helper`; a zero count keeps
        // the value of every flag, so all of them stay needed before it (the general step counts
        // the six as defined after it whatever the count: the static effects of the decode).
        Operation::RepCmps { .. } if repe_cmps_admitted(insn) => p(Role::Straight, F_ALL, 0, true),
        // REPNE CMPS at 64-bit addresses (the `F2` twin of REPE CMPS through the same
        // `cmps_helper` with the repeat-while-equal predicate cleared).
        Operation::RepneCmps { .. } if repne_cmps_admitted(insn) => {
            p(Role::Straight, F_ALL, 0, true)
        }
        // REPNE CMPS at 32-bit addresses (`67` spellings) through the same `cmps_helper`
        // with its address32 argument, as REPNE SCAS.
        Operation::RepneCmpsbAddr32 | Operation::RepneCmpsWdqAddr32 { .. }
            if repne_cmps_addr32_admitted(insn) =>
        {
            p(Role::Straight, F_ALL, 0, true)
        }
        // REG-PIN stage 5: REPE SCAS (all widths, 64- and 32-bit addresses) through
        // `scas_helper`; a zero count keeps the value of every flag, so all of them stay needed
        // before it (the general step counts the six as defined after it whatever the count: the
        // static effects of the decode).
        Operation::RepScas { .. } if repe_scas_admitted(insn) => p(Role::Straight, F_ALL, 0, true),
        // REPNE SCAS (the `F2` twin of REPE SCAS, through the same `scas_helper` with the
        // repeat-while-ZF predicate cleared; 64- and 32-bit addresses).
        Operation::RepneScas { .. }
        | Operation::RepneScasbAddr32
        | Operation::RepneScasWdqAddr32 { .. }
            if repne_scas_admitted(insn) =>
        {
            p(Role::Straight, F_ALL, 0, true)
        }
        // REP LODS through `rep_helper`'s LODS mode (direction from DF at run time):
        // the accumulator and RSI commit per completed element, flags untouched.
        Operation::RepLods { .. } if rep_lods_admitted(insn) => p(Role::Straight, 0, 0, true),
        // Long64ProbeConfig rejects CR4.CET and CR4 cannot change inside a turbo run.
        // This is only the exact CET-disabled RDSSPQ RDX encoding, with no state effects.
        Operation::Pause | Operation::Endbr64Nop | Operation::RdsspqRdxNop => {
            p(Role::Straight, 0, 0, false)
        }
        // S7-32 J1a: PREFETCHW (SDM Vol. 2B "PREFETCHW"): a hint; no access, no exception, no
        // state but RIP. The general step admits it in the set at CPL0 and CPL3 (the `0F 0D`
        // decode) and runs it as a no-op.
        Operation::Prefetchw => p(Role::Straight, 0, 0, false),
        Operation::AddGsLoad { dst, src }
        | Operation::CmpGsLoad { dst, src }
        | Operation::AddFsLoad { dst, src }
        | Operation::CmpFsLoad { dst, src }
            if insn.prefixes.group1.is_none()
                && mem_ok_seg(&src)
                && matches!(dst.size(), OperandSize::Dword | OperandSize::Qword) =>
        {
            p(Role::Straight, 0, F_ALL, true)
        }
        Operation::LogicGsLoad { dst, src, .. } | Operation::LogicFsLoad { dst, src, .. }
            if insn.prefixes.group1.is_none()
                && mem_ok_seg(&src)
                && matches!(dst.size(), OperandSize::Dword | OperandSize::Qword) =>
        {
            p(Role::Straight, 0, F_ALL & !F_AF, true)
        }
        Operation::CmpGsMemImm { dst, .. }
        | Operation::AddGsMemImm { dst, .. }
        | Operation::SubGsMemImm { dst, .. }
        | Operation::CmpFsMemImm { dst, .. }
        | Operation::AddFsMemImm { dst, .. }
        | Operation::SubFsMemImm { dst, .. }
            if insn.prefixes.group1.is_none() && mem_ok_seg(&dst) =>
        {
            p(Role::Straight, 0, F_ALL, true)
        }
        Operation::AddGsMem { destination, .. } | Operation::AddFsMem { destination, .. }
            if insn.prefixes.group1.is_none() && mem_ok_seg(&destination) =>
        {
            p(Role::Straight, 0, F_ALL, true)
        }
        // OR m, r with the FS/GS base (no LOCK; one read, one write through `alu` non-atomic).
        Operation::OrGsMem { destination, .. } | Operation::OrFsMem { destination, .. }
            if insn.prefixes.group1.is_none() && mem_ok_seg(&destination) =>
        {
            p(Role::Straight, 0, F_ALL & !F_AF, true)
        }
        Operation::LogicGsMemImm { dst, .. } | Operation::LogicFsMemImm { dst, .. }
            if insn.prefixes.group1.is_none() && mem_ok_seg(&dst) =>
        {
            p(Role::Straight, 0, F_ALL & !F_AF, true)
        }
        Operation::TestGsMemByte { src, .. }
        | Operation::TestGsMemWord { src, .. }
        | Operation::TestGsMemWide { src, .. }
        | Operation::TestFsMemByte { src, .. }
        | Operation::TestFsMemWord { src, .. }
        | Operation::TestFsMemWide { src, .. }
            if insn.prefixes.group1.is_none() && mem_ok_seg(&src) =>
        {
            p(Role::Straight, 0, F_ALL & !F_AF, true)
        }
        Operation::MovGsStore { dst, .. }
        | Operation::MovGsMemByteImm { dst, .. }
        | Operation::MovGsMemImm { dst, .. }
        | Operation::MovFsStore { dst, .. }
        | Operation::MovFsMemByteImm { dst, .. }
        | Operation::MovFsMemImm { dst, .. }
            if insn.prefixes.group1.is_none() && mem_ok_seg(&dst) =>
        {
            p(Role::Straight, 0, 0, true)
        }
        Operation::MovzxGsLoadB { src, .. }
        | Operation::MovzxGsLoadW { src, .. }
        | Operation::MovsxGsLoadB { src, .. }
        | Operation::MovsxdGsLoad { src, .. }
        | Operation::MovzxFsLoadB { src, .. }
        | Operation::MovzxFsLoadW { src, .. }
        | Operation::MovsxFsLoadB { src, .. }
        | Operation::MovsxdFsLoad { src, .. }
            if insn.prefixes.group1.is_none() && mem_ok_seg(&src) =>
        {
            p(Role::Straight, 0, 0, true)
        }
        Operation::LockIncMem { destination } | Operation::LockDecMem { destination }
            if mem_ok(&destination) && !matches!(insn.prefixes.segment, Some(0x64 | 0x65)) =>
        {
            p(Role::Straight, F_CF, F_ALL & !F_CF, true)
        }
        // `LockSubDwordImm8` (`F0 [REX] 83 /5 ib` at dword width; the other selectors of the
        // same group decode as `LockedRmw` below) through `alu` with the locked walk.
        Operation::LockSubDwordImm8 { destination, .. } if mem_ok_seg(&destination) => {
            p(Role::Straight, 0, F_ALL, true)
        }
        Operation::LockAddMem { destination, .. }
        | Operation::LockSubMem { destination, .. }
        | Operation::LockAddMemReg { destination, .. }
        | Operation::LockSubMemReg { destination, .. }
            if mem_ok(&destination) && !matches!(insn.prefixes.segment, Some(0x64 | 0x65)) =>
        {
            p(Role::Straight, 0, F_ALL, true)
        }
        Operation::LockOrMem { destination, .. }
        | Operation::LockAndMem { destination, .. }
        | Operation::LockXorMem { destination, .. }
        | Operation::LockLogicMemReg { destination, .. }
            if mem_ok(&destination) && !matches!(insn.prefixes.segment, Some(0x64 | 0x65)) =>
        {
            p(Role::Straight, 0, F_ALL & !F_AF, true)
        }
        // S7-32 J1b: the LOCK forms of the profile decoder's bit operations (BTS/BTR m64, r64;
        // BTS/BTR m32/m64, imm8; neither decodes with a segment prefix): CF defined, the other
        // flags kept (their definedness is the decoder's static effects).
        Operation::LockBitMem { base: memory, .. }
        | Operation::LockBitMemImm {
            destination: memory,
            ..
        } if mem_ok(&memory) && !matches!(insn.prefixes.segment, Some(0x64 | 0x65)) => {
            p(Role::Straight, 0, F_CF, true)
        }
        // S7-32 J1b: the locked read-modify-write forms of the general decoder at every width
        // (the general step admits every lockable kind in the set at CPL0 and CPL3); the `alu`
        // locked walk computes narrow ADC/SBB like the plain forms.
        Operation::LockedRmw { op, destination }
            if op.is_lockable()
                && mem_ok(&destination)
                && !matches!(insn.prefixes.segment, Some(0x64 | 0x65)) =>
        {
            use od_isa::long_decode::LockedRmwOp;
            match op {
                LockedRmwOp::Arithmetic { kind, .. } => match kind {
                    ArithmeticKind::Adc | ArithmeticKind::Sbb => {
                        p(Role::Straight, F_CF, F_ALL, true)
                    }
                    ArithmeticKind::Inc | ArithmeticKind::Dec => {
                        p(Role::Straight, F_CF, F_ALL & !F_CF, true)
                    }
                    ArithmeticKind::Cmp => None,
                    _ => p(Role::Straight, 0, F_ALL, true),
                },
                LockedRmwOp::Logic {
                    kind: LogicKind::Not,
                    ..
                } => p(Role::Straight, 0, 0, true),
                LockedRmwOp::Logic { .. } => p(Role::Straight, 0, F_ALL & !F_AF, true),
                LockedRmwOp::Xadd { .. } | LockedRmwOp::Cmpxchg { .. } => {
                    p(Role::Straight, 0, F_ALL, true)
                }
                LockedRmwOp::Xchg { .. } => p(Role::Straight, 0, 0, true),
                LockedRmwOp::Bit { .. } => p(Role::Straight, 0, F_CF, true),
            }
        }
        // TURBO_GEEKBENCH T8: XCHG reg, reg (`87 /r` register form and `90+rd`): no flags, no
        // memory; the sizes are equal by construction in the decoder.
        Operation::Xchg { left, right } if left.size() == right.size() => {
            p(Role::Straight, 0, 0, false)
        }
        // S7-32 J1b: XCHG r/m, r with memory (`87`, dword or qword, always locked) exactly where
        // the general step admits it (no 66/67, a REX.W qword or a dword without it).
        Operation::XchgMemory { memory, .. }
            if insn.opcode.map == OpcodeMap::Primary
                && insn.opcode.byte == 0x87
                && matches!(insn.prefixes.group1, None | Some(0xf0))
                && !insn.prefixes.operand_override
                && !insn.prefixes.address_override
                && insn.prefixes.segment.is_none()
                && mem_ok(&memory)
                && match memory.size {
                    OperandSize::Dword => {
                        size == OperandSize::Dword
                            && insn.prefixes.rex.is_none_or(|rex| rex & 8 == 0)
                    }
                    OperandSize::Qword => {
                        size == OperandSize::Qword
                            && insn.prefixes.rex.is_some_and(|rex| rex & 8 != 0)
                    }
                    _ => false,
                } =>
        {
            p(Role::Straight, 0, 0, true)
        }
        // S7-32 J1b: CMPXCHG16B m128 (`[F0] REX.W 0F C7 /1`): ZF only.
        Operation::Cmpxchg16b { destination }
            if insn.opcode.map == OpcodeMap::Escape0f
                && insn.opcode.byte == 0xc7
                && size == OperandSize::Qword
                && matches!(insn.prefixes.segment, None | Some(0x64 | 0x65))
                && destination.address_size == OperandSize::Qword =>
        {
            p(Role::Straight, 0, F_ZF, true)
        }
        Operation::Bswap { dst }
            if matches!(dst.size(), OperandSize::Dword | OperandSize::Qword)
                && insn.prefixes.segment.is_none()
                && insn.prefixes.group1.is_none() =>
        {
            p(Role::Straight, 0, 0, false)
        }
        Operation::Invlpg => p(Role::Straight, 0, 0, false),
        // The fences in the exact form the general step admits (`0F AE E8/F0/F8`, no prefix; REG-PIN
        // stage 4: a prefixed form, if the decoder gives one, is the general step's refusal).
        Operation::Lfence | Operation::Mfence | Operation::Sfence
            if insn.length == 3 && insn.prefixes == Prefixes::default() =>
        {
            p(Role::Straight, 0, 0, false)
        }
        Operation::ClearDirectionFlag | Operation::SetDirectionFlag
            if insn.opcode.map == OpcodeMap::Primary
                && insn.length == 1
                && insn.prefixes == Prefixes::default() =>
        {
            p(Role::Straight, 0, 0, false)
        }
        Operation::Bit { dst, offset, .. }
            if insn.prefixes.group1.is_none()
                && !matches!(insn.prefixes.segment, Some(0x64 | 0x65)) =>
        {
            let ok_size = |size: OperandSize| {
                matches!(
                    size,
                    OperandSize::Word | OperandSize::Dword | OperandSize::Qword
                )
            };
            match (dst, offset) {
                (Operand::Register(view), _) if ok_size(view.size()) => {
                    p(Role::Straight, 0, F_CF, false)
                }
                (Operand::Memory(m), _) if ok_size(m.size) && mem_ok(&m) => {
                    p(Role::Straight, 0, F_CF, true)
                }
                _ => None,
            }
        }
        Operation::Divide { divisor, .. }
            if insn.prefixes.segment.is_none() && insn.prefixes.group1.is_none() =>
        {
            match divisor {
                Operand::Register(_) => p(Role::Straight, 0, 0, true),
                Operand::Memory(m) if mem_ok(&m) => p(Role::Straight, 0, 0, true),
                _ => None,
            }
        }
        Operation::SubGsMem { dst, src } | Operation::SubFsMem { dst, src }
            if insn.prefixes.group1.is_none()
                && mem_ok_seg(&src)
                && dst.size() == OperandSize::Qword =>
        {
            p(Role::Straight, 0, F_ALL, true)
        }
        Operation::CmpGsMem { dst, src } | Operation::CmpFsMem { dst, src }
            if insn.prefixes.group1.is_none()
                && mem_ok_seg(&dst)
                && matches!(dst.size, OperandSize::Dword | OperandSize::Qword)
                && src.size() == dst.size =>
        {
            p(Role::Straight, 0, F_ALL, true)
        }
        Operation::BitScan { dst, src, .. }
            if matches!(dst.size(), OperandSize::Dword | OperandSize::Qword)
                && insn.prefixes.segment.is_none()
                && !matches!(src, Operand::Immediate(_)) =>
        {
            match src {
                Operand::Memory(m) if !mem_ok(&m) => None,
                Operand::Memory(_) => p(Role::Straight, 0, F_ALL, true),
                _ => p(Role::Straight, 0, F_ALL, false),
            }
        }
        // REG-PIN stage 4: POPCNT r16/r32/r64, r/m (`F3 [REX] 0F B8`, no segment prefix): all six
        // arithmetic flags written (ZF from the source, the other five cleared).
        Operation::Popcnt { dst, src }
            if insn.prefixes.group1 == Some(0xf3)
                && insn.prefixes.segment.is_none()
                && matches!(
                    dst.size(),
                    OperandSize::Word | OperandSize::Dword | OperandSize::Qword
                ) =>
        {
            match src {
                Operand::Register(view) if view.size() == dst.size() => {
                    p(Role::Straight, 0, F_ALL, false)
                }
                Operand::Memory(m) if mem_ok(&m) && m.size == dst.size() => {
                    p(Role::Straight, 0, F_ALL, true)
                }
                _ => None,
            }
        }
        // VEX BMI direct subset; BZHI, PDEP and PEXT ride the general step.
        // Flag definedness per SDM below.
        Operation::Bmi {
            kind,
            dst,
            aux,
            src,
            ..
        } if !matches!(
            kind,
            od_isa::long_decode::BmiKind::Pdep
                | od_isa::long_decode::BmiKind::Pext
                | od_isa::long_decode::BmiKind::Bzhi
        ) && insn.prefixes.segment.is_none()
            && matches!(dst.size(), OperandSize::Dword | OperandSize::Qword)
            && aux.is_none_or(|view| view.size() == dst.size()) =>
        {
            // SDM definedness: BLS*/ANDN write CF/ZF/SF/OF, BEXTR writes CF/ZF/OF,
            // the directly admitted BMI2 forms write no flags (BZHI uses the general step).
            let flags = match kind {
                od_isa::long_decode::BmiKind::Blsi
                | od_isa::long_decode::BmiKind::Blsmsk
                | od_isa::long_decode::BmiKind::Blsr
                | od_isa::long_decode::BmiKind::Andn => F_CF | F_ZF | F_SF | F_OF,
                od_isa::long_decode::BmiKind::Bextr => F_CF | F_ZF | F_OF,
                _ => 0,
            };
            match src {
                Operand::Register(view) if view.size() == dst.size() => {
                    p(Role::Straight, 0, flags, false)
                }
                Operand::Memory(m) if mem_ok(&m) && m.size == dst.size() => {
                    p(Role::Straight, 0, flags, true)
                }
                _ => None,
            }
        }
        // CRC32 r32/r64, r/m8/16/32/64 (`F2 [REX.W] 0F 38 F0/F1`, no segment prefix): one scalar
        // CRC32C instruction by the source width; no flag changes (unlike POPCNT above).
        Operation::Crc32 { dst, src }
            if insn.prefixes.group1 == Some(0xf2)
                && insn.prefixes.segment.is_none()
                && matches!(dst.size(), OperandSize::Dword | OperandSize::Qword) =>
        {
            match src {
                Operand::Register(_) => p(Role::Straight, 0, 0, false),
                Operand::Memory(m) if mem_ok(&m) => p(Role::Straight, 0, 0, true),
                _ => None,
            }
        }
        Operation::PushFlags
            if size == OperandSize::Qword
                && insn.prefixes.segment.is_none()
                && insn.prefixes.group1.is_none() =>
        {
            p(Role::Straight, F_ALL, 0, true)
        }
        Operation::PushImmediate { .. }
            if size == OperandSize::Qword
                && insn.prefixes.segment.is_none()
                && insn.prefixes.group1.is_none() =>
        {
            p(Role::Straight, 0, 0, true)
        }
        // REG-PIN stage 4: PUSH m64 (`FF /6`, no group 1 prefix, no FS/GS: `mem_ok`), as the
        // general step's `push_stack_source`: the source (an RSP base: RSP before the push) read
        // first, then the slot below RSP written, then RSP moved.
        Operation::PushMemory { source }
            if insn.opcode.map == OpcodeMap::Primary
                && insn.opcode.byte == 0xff
                && insn.prefixes.group1.is_none()
                && size == OperandSize::Qword
                && source.size == OperandSize::Qword
                && mem_ok(&source) =>
        {
            p(Role::Straight, 0, 0, true)
        }
        // PUSH m64 with the FS/GS base (`65 FF /6` and its FS twin).
        Operation::PushGsMem { source } | Operation::PushFsMem { source }
            if source.size == OperandSize::Qword && mem_ok_seg(&source) =>
        {
            p(Role::Straight, 0, 0, true)
        }
        Operation::SignExtendAccumulator { .. }
            if matches!(size, OperandSize::Dword | OperandSize::Qword)
                && insn.prefixes.segment.is_none()
                && insn.prefixes.group1.is_none() =>
        {
            p(Role::Straight, 0, 0, false)
        }
        Operation::ImulImmediate { src, .. }
            if insn.prefixes.segment.is_none() && insn.prefixes.group1.is_none() =>
        {
            match src {
                Operand::Register(_) => p(Role::Straight, 0, F_CF | F_OF, false),
                Operand::Memory(m) if mem_ok(&m) => p(Role::Straight, 0, F_CF | F_OF, true),
                _ => None,
            }
        }
        Operation::Mul { operand, .. }
            if insn.prefixes.segment.is_none() && insn.prefixes.group1.is_none() =>
        {
            match operand {
                Operand::Register(_) => p(Role::Straight, 0, F_CF | F_OF, false),
                Operand::Memory(m) if mem_ok(&m) => p(Role::Straight, 0, F_CF | F_OF, true),
                _ => None,
            }
        }
        Operation::Cli if insn.prefixes == Prefixes::default() && insn.length == 1 => {
            p(Role::Straight, 0, 0, false)
        }
        // STC/CLC/CMC (bare forms only, by the decoder): CF written; CMC also reads it.
        Operation::CarryFlag { op } => {
            let reads = if matches!(op, CarryFlagOp::Complement) {
                F_CF
            } else {
                0
            };
            p(Role::Straight, reads, F_CF, false)
        }
        Operation::Sti if insn.prefixes == Prefixes::default() && insn.length == 1 => {
            p(Role::Terminator, 0, 0, true)
        }
        // REG-PIN stage 10: the byte port forms of the profile (`IN AL, DX`, `OUT DX, AL`,
        // `IN AL, imm8`, `OUT imm8, AL`) through `port_helper`: one access of the set loop's
        // port view, then AL only for a read; no flag changes. A refusal ends the run before the
        // instruction, and the loop runs it in the general step.
        Operation::InAlDx
        | Operation::OutDxAl
        | Operation::InAlImm8 { .. }
        | Operation::OutImm8Al { .. }
            if port_form(insn) =>
        {
            p(Role::Straight, 0, 0, true)
        }
        Operation::MovSregStore {
            dst: Operand::Register(view),
            sreg,
            ..
        } if sreg <= 5
            && matches!(
                view.size(),
                OperandSize::Dword | OperandSize::Qword | OperandSize::Word
            ) =>
        {
            p(Role::Straight, 0, 0, true)
        }
        // REG-PIN stage 8: the memory form (`[REX] 8C /r`, 16 bits through the flat DS): the
        // visible selector from the context, then the store of `store_mem`; an FS/GS prefix and
        // a non-flat operand stay the general step's.
        Operation::MovSregStore {
            dst: Operand::Memory(mem),
            sreg,
            segment: None,
        } if sreg <= 5 && mem.size == OperandSize::Word && mem_ok(&mem) => {
            p(Role::Straight, 0, 0, true)
        }
        // CMPXCHG with the FS/GS base (no LOCK; `cmpxchg_mem` through `segmented_address`).
        Operation::CmpxchgFsMem {
            destination,
            source,
        }
        | Operation::CmpxchgGsMem {
            destination,
            source,
        } if mem_ok_seg(&destination) && source.size() == destination.size => {
            p(Role::Straight, 0, F_ALL, true)
        }
        Operation::LockCmpxchgMem {
            destination,
            source,
        }
        | Operation::CmpxchgMemory {
            destination,
            source,
        } if mem_ok(&destination)
            && matches!(destination.size, OperandSize::Dword | OperandSize::Qword)
            && source.size() == destination.size
            && !matches!(insn.prefixes.segment, Some(0x64 | 0x65)) =>
        {
            p(Role::Straight, 0, F_ALL, true)
        }
        // XADD with the FS/GS base (no LOCK; `xadd_mem` through `segmented_address`).
        // The decoder refuses the qword forms of these variants; whatever it gives is admitted.
        Operation::XaddFsMem {
            destination,
            source,
        }
        | Operation::XaddGsMem {
            destination,
            source,
        } if mem_ok_seg(&destination) && source.size() == destination.size => {
            p(Role::Straight, 0, F_ALL, true)
        }
        Operation::LockXaddMem {
            destination,
            source,
        }
        | Operation::XaddDsMem {
            destination,
            source,
        }
        | Operation::XaddMemory {
            destination,
            source,
        } if mem_ok(&destination)
            && matches!(destination.size, OperandSize::Dword | OperandSize::Qword)
            && source.size() == destination.size
            && !matches!(insn.prefixes.segment, Some(0x64 | 0x65)) =>
        {
            p(Role::Straight, 0, F_ALL, true)
        }
        Operation::IncDecGsMem { destination, kind }
        | Operation::IncDecFsMem { destination, kind }
            if insn.prefixes.group1.is_none()
                && mem_ok_seg(&destination)
                && matches!(destination.size, OperandSize::Dword | OperandSize::Qword)
                && matches!(kind, ArithmeticKind::Inc | ArithmeticKind::Dec) =>
        {
            p(Role::Straight, F_CF, F_ALL & !F_CF, true)
        }
        Operation::MovFsLoad { src, .. }
        | Operation::MovGsLoad { src, .. }
        | Operation::MovFsLoadD { src, .. }
        | Operation::MovFsLoadQ { src, .. }
        | Operation::MovGsLoadD { src, .. }
        | Operation::MovGsLoadQ { src, .. }
            if insn.prefixes.group1.is_none() && mem_ok(&src) =>
        {
            p(Role::Straight, 0, 0, true)
        }
        _ => None,
    }
}

/// S7-32: a bitwise operation of the SSE templates on two XMM registers (DEST op SRC).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum XmmLogic {
    And,
    /// (NOT DEST) AND SRC.
    Andn,
    Or,
    Xor,
}

/// S7-32: the SSE forms with a template: the ones the FP member of the CPL0 set runs on its XMM
/// registers with the gate of the member (`#UD` for CR0.EM = 1 or CR4.OSFXSR = 0, then `#NM` for
/// CR0.TS = 1) and nothing else that depends on the state: no flag, no MXCSR bit, no SIMD
/// exception. An operand with a segment prefix stays with the general step.
#[derive(Clone, Copy, Debug)]
enum SseForm {
    /// The raw 16-byte moves between XMM `xmm` and memory (`step_sse128_memory_move`, and
    /// MOVNTPS/MOVNTPD/MOVNTDQ of `step_sse2_int`): `aligned` is `#GP(0)` for an address that is
    /// not 16-byte aligned.
    Move128 {
        store: bool,
        aligned: bool,
        xmm: u8,
        mem: MemoryOperand,
    },
    /// REG-PIN stage 6: PCMPISTRI with both operands in XMM registers (`xmm` and `src`), through
    /// `pcmpistri_helper`: ECX and the six flags change (PF and AF cleared).
    Pcmpistri { xmm: u8, src: u8, immediate: u8 },
    /// REG-PIN stage 9: PCMPISTRI with a 16-byte memory operand (no alignment requirement, a
    /// crossing included), through `pcmpistri_memory_helper`: the same ECX and six flags.
    PcmpistriMemory {
        xmm: u8,
        mem: MemoryOperand,
        immediate: u8,
    },
    /// XMM `dst` := XMM `src` (MOVAPS/MOVUPS/MOVAPD/MOVUPD/MOVDQA register forms).
    Copy { dst: u8, src: u8 },
    /// MOVD/MOVQ xmm, r/m32/r/m64: the value zero-extended to 128 bits.
    FromInteger { dst: u8, src: Operand },
    /// PAND/PANDN/POR/PXOR, ANDPS/ANDNPS/ORPS/XORPS and their PD spellings; a memory source is a
    /// 16-byte aligned operand (ANDPS & co.).
    Logic {
        op: XmmLogic,
        dst: u8,
        src: Sse3Source,
    },
    /// PADDQ, qword-wise wrapping addition.
    Paddq { dst: u8, src: u8 },
    /// PUNPCKLDQ: DEST := DEST[31:0], SRC[31:0], DEST[63:32], SRC[63:32] (dwords, low first).
    Punpckldq { dst: u8, src: u8 },
    /// PUNPCKLQDQ: DEST[127:64] := SRC[63:0].
    Punpcklqdq { dst: u8, src: u8 },
    /// PSHUFD: dword `i` of DEST := dword `(control >> 2i) & 3` of SRC.
    Pshufd { dst: u8, src: u8, control: u8 },
    /// S7-32 J1a: one quadword of XMM `src` (the high one with `src_high`) into one quadword of
    /// XMM `dst`, the other quadword kept: MOVLHPS (SDM Vol. 2B "MOVLHPS": DEST[127:64] :=
    /// SRC[63:0]) and MOVHLPS ("MOVHLPS": DEST[63:0] := SRC[127:64]).
    Half {
        dst: u8,
        dst_high: bool,
        src: u8,
        src_high: bool,
    },
    /// S7-32 J1a: MOVD r32, xmm and MOVQ r64, xmm (SDM Vol. 2B "MOVD/MOVQ"): the low dword
    /// (zero-extended to 64 bits: a 32-bit destination) or quadword of XMM `src`.
    ToGpr { src: u8, dst: Register, dword: bool },
    /// S7-32 J1a: a load of `bytes` (4 or 8) at `mem` into the low dword/quadword (the high
    /// quadword with `high`) of XMM `xmm`; `zero_rest` clears the rest of the register, otherwise
    /// it is kept. MOVSS/MOVSD xmm, m32/m64 ("MOVSS", "MOVSD": the rest cleared), MOVQ xmm, m64 and
    /// MOVD xmm, m32 ("MOVQ", "MOVD/MOVQ": the rest cleared), MOVLPS/MOVLPD xmm, m64 ("MOVLPS",
    /// "MOVLPD": DEST[63:0] := m64) and MOVHPS/MOVHPD xmm, m64 ("MOVHPS", "MOVHPD": DEST[127:64]
    /// := m64). No alignment check (none of them has one).
    LoadPart {
        xmm: u8,
        mem: MemoryOperand,
        bytes: u32,
        high: bool,
        zero_rest: bool,
    },
    /// S7-32 J1a: a store of the low `bytes` (4 or 8) of XMM `xmm` (of its high quadword with
    /// `high`) at `mem`: MOVSS/MOVSD m, xmm, MOVQ m64, xmm, MOVD m32, xmm, MOVLPS/MOVLPD m64, xmm
    /// (SRC[63:0]) and MOVHPS/MOVHPD m64, xmm ("MOVHPS", "MOVHPD": SRC[127:64]).
    StorePart {
        xmm: u8,
        mem: MemoryOperand,
        bytes: u32,
        high: bool,
    },
    /// S7-32 J1a: the low `bytes` (4 or 8) of XMM `src` into XMM `dst`; `zero_rest` clears the rest
    /// of `dst` (MOVQ xmm, xmm: "MOVQ", DEST[127:64] := 0), otherwise it is kept (the register
    /// forms of MOVSD and MOVSS: "MOVSD"/"MOVSS", DEST[127:64] / DEST[127:32] unmodified).
    LowMove {
        dst: u8,
        src: u8,
        bytes: u32,
        zero_rest: bool,
    },
    /// S7-32 J1a: the shifts of XMM `dst` by an immediate `count` (SDM Vol. 2B "PSLLW/PSLLD/PSLLQ",
    /// "PSRLW/PSRLD/PSRLQ", "PSRAW/PSRAD/PSRAQ", "PSLLDQ", "PSRLDQ"): a count above 15/31/63 (bytes:
    /// above 15) clears the register, an arithmetic one fills each element with its sign bit.
    ShiftImm { kind: XmmShift, dst: u8, count: u8 },
    /// REG-PIN stage 4: an element-wise operation of XMM `dst` with XMM `src` or a 16-byte aligned
    /// memory operand (`#GP(0)` otherwise), DEST := DEST op SRC, in one NEON instruction: the
    /// packed integer additions and subtractions (wrapping and saturating), compares, minimums
    /// and maximums, PAVGB/PAVGW, PMULLW, the unpacks of low and high halves, the bitwise forms
    /// (SDM Vol. 2B, each instruction).
    Vector {
        op: VecKind,
        dst: u8,
        src: Sse3Source,
    },
    /// REG-PIN stage 4: PMOVMSKB r32, xmm (SDM Vol. 2B "PMOVMSKB"): the most significant bit of
    /// each byte of XMM `src`, byte `i` into bit `i`, the rest of the 64-bit register cleared.
    MoveMask { dst: Register, src: u8 },
    /// MOVMSKPS/MOVMSKPD r32/r64, xmm: the sign bits of the dword lanes (`double` false, bits
    /// 0..3) or the sign bits of the qword lanes (`double` true, bits 0..1) into `dst`.
    MovmskFp {
        double: bool,
        dst: Register,
        src: u8,
    },
    /// MOVSHDUP/MOVSLDUP/MOVDDUP/LDDQU: the duplicated source lane broadcast over each
    /// quadword (both quadwords for MOVDDUP), LDDQU the plain unaligned 16-byte copy.
    Permute128 {
        kind: Sse3PermuteKind,
        dst: u8,
        src: Sse3Source,
    },
    /// SHUFPS/SHUFPD and the UNPCKPS/PD family (legacy 128-bit with `src1 == dst`, and the
    /// VEX 128/256-bit forms): dword/qword picks of the two sources by the immediate,
    /// computed on GP quadword pairs per lane.
    ShuffleFp {
        kind: SseLogicPermuteKind,
        bits: u32,
        vex: bool,
        dst: u8,
        src1: u8,
        src: Sse3Source,
        immediate: u8,
    },
    /// REG-PIN stage 4: PSHUFLW (`high` false) and PSHUFHW (`high` true) xmm, xmm/m128, imm8
    /// (SDM Vol. 2B "PSHUFLW", "PSHUFHW"): word `i` of the shuffled quadword := word
    /// `(control >> 2i) & 3` of the same quadword of SRC, the other quadword copied from SRC; a
    /// memory source is 16-byte aligned.
    ShuffleWords {
        dst: u8,
        src: Sse3Source,
        control: u8,
        high: bool,
    },
    /// REG-PIN stage 4: PEXTRW r32, xmm, imm8 (SDM Vol. 2B "PEXTRW"): word `lane` of XMM `src`
    /// zero-extended into the 64-bit register. Generalized by the SSE4.1 slice below to
    /// PEXTRB/W/D/Q and EXTRACTPS: `bytes` (1, 2, 4 or 8) of XMM `src` at `lane` into a general
    /// register (zero-extended) or memory.
    ExtractLane {
        bytes: u32,
        lane: u8,
        src: u8,
        dst: ExtractDest,
    },
    /// PSHUFB XMM `dst`, source: byte `i` of `dst` becomes byte `src[i] & 0x0F` of the old
    /// `dst`, or zero where `src[i]` has its high bit set (one `TBL` after the index transform).
    Pshufb { dst: u8, src: Sse3Source },
    /// PACKSSWB/PACKUSWB/PACKSSDW XMM `dst`, source: the elements of `dst` then of the source,
    /// saturating-narrowed (signed to signed/unsigned) into the low half of `dst`.
    Pack {
        kind: PackKind,
        dst: u8,
        src: Sse3Source,
    },
    /// PINSRW XMM `dst`, r/m16, imm8: word `lane` (imm8 & 7) of `dst` becomes the low word of
    /// the source operand, the rest kept. Generalized by the SSE4.1 slice below to
    /// PINSRB/D/Q: `bytes` (1, 4 or 8) of the source into element `lane` of `dst`.
    Pinsrw {
        dst: u8,
        src: Operand,
        lane: u8,
        bytes: u32,
    },
    /// The SSE floating-point ADD/SUB/MUL/DIV/MIN/MAX/SQRT in `shape`: XMM `dst` := XMM `dst`
    /// `kind` source (SQRT: the square root of the source alone). One NEON instruction (MIN/MAX
    /// with the equal-operand select) when MXCSR is a configuration the host FP unit mirrors
    /// exactly; the MXCSR gate and the operand checks of the emitter leave everything else to
    /// the general step before the instruction changes anything.
    FpArith {
        kind: SseFpArithKind,
        shape: SseFpShape,
        dst: u8,
        src: Sse3Source,
    },
    /// TURBO_AVX A6: a VEX FP arithmetic form (ADD/SUB/MUL/MIN/MAX/SQRT): packed
    /// shapes run lane-wise (`bits` 128: low lane only, upper zeroed on commit;
    /// 256: low lane in the home file, high lane via scratch v0/v1 against
    /// ctx.ymm_hi); scalar shapes are 128-only by decode.
    VexFpArith128 {
        kind: SseFpArithKind,
        shape: SseFpShape,
        bits: u32,
        dst: u8,
        src1: u8,
        src: Sse3Source,
    },
    /// TURBO_NEON_DIRECT N2: a VEX FMA3 form (fused multiply-add in one NEON fused
    /// instruction; the FN spellings negate the first multiplicand first). Scalar shapes
    /// are 128-only by decode; packed shapes run lane-wise like `VexFpArith128`.
    Fma {
        kind: od_isa::long_decode::FmaKind,
        form: od_isa::long_decode::FmaForm,
        shape: SseFpShape,
        bits: u32,
        dst: u8,
        src1: u8,
        src: Sse3Source,
    },
    /// TURBO_NEON_DIRECT N6: PCLMULQDQ (legacy): the carryless product of the qwords
    /// selected by `immediate`[1:0] via one `PMULL.1Q` (EXT selects the high halves).
    Pclmul {
        dst: u8,
        src: Sse3Source,
        immediate: u8,
    },
    /// TURBO_NEON_DIRECT N4: an AES round form (legacy or VAES; KEYGENASSIST has no
    /// template). The Enc-family runs `AESE/AESD` with a zero key plus the separate
    /// `AESMC/AESIMC` stage and the key XOR (ARM AESE/AESD carry no MixColumns).
    Aes {
        kind: od_isa::long_decode::AesKind,
        bits: u32,
        vex: bool,
        dst: u8,
        src1: Option<u8>,
        src: Sse3Source,
        immediate: u8,
    },
    /// TURBO_NEON_DIRECT N7: VPDPBUSD (unsigned×signed dot product): UDOT (unsigned×
    /// unsigned on hardware) on the sign-flipped second operand minus 128× the
    /// per-group unsigned byte sums of the first operand.
    Vnni {
        bits: u32,
        dst: u8,
        src1: u8,
        src: Sse3Source,
    },
    /// TURBO_NEON_DIRECT N5: a SHA-NI form (legacy only): ARM SHA1C/P/M + shuffles
    /// for SHA1RNDS4, NEON compositions for SHA1NEXTE/MSG1/MSG2, SHA256SU0/SU1 for
    /// the message steps and SHA256H+H2 lane extraction for SHA256RNDS2.
    Sha {
        kind: od_isa::long_decode::ShaKind,
        dst: u8,
        src: Sse3Source,
        immediate: u8,
    },
    /// TURBO_NEON_DIRECT N2b: an AMD FMA4 form (128-bit only); src2/src3 are the
    /// r/m operand and the imm8[7:4] register in the order `imm_is_src2` selects.
    Fma4 {
        kind: od_isa::long_decode::FmaKind,
        shape: SseFpShape,
        dst: u8,
        src1: u8,
        src: Sse3Source,
        imm_reg: u8,
        imm_is_src2: bool,
    },
    /// TURBO_EVEX E2: an unmasked, non-broadcast EVEX form (masked/broadcast
    /// forms stay on the general step): CNT/UADDLP, UDOT chains, SQADD
    /// saturation and PMULL templates per kind.
    Evex {
        kind: od_isa::long_decode::EvexKind,
        bits: u32,
        evex_encoding: bool,
        dst: u8,
        src1: Option<u8>,
        src: Sse3Source,
        immediate: u8,
    },
    /// TURBO_NEON_DIRECT N3: an F16C conversion (legacy or VEX): FCVTL/FCVTL2 widen
    /// halves to singles, FCVTN/FCVTN2 narrow singles to halves under the imm8
    /// rounding mode. NaN inputs and host overflow/underflow bail to the general step.
    F16c {
        to_half: bool,
        wide: bool,
        vex: bool,
        dst: u8,
        src: Sse3Source,
        immediate: u8,
    },
    /// TURBO_AVX A6: a VEX mask-compare (CMPPS/PD packed, CMPSS/SD scalar-128).
    VexFpCmp128 {
        shape: SseFpShape,
        predicate: u8,
        bits: u32,
        dst: u8,
        src1: u8,
        src: Sse3Source,
    },
    /// TURBO_AVX (moves): a VEX packed move load/store (VMOVAPS/UPS/APD/UPD/DQA/DQU):
    /// 256-bit loads keep the low half resident. The high half lives in
    /// `ctx.ymm_hi`. A 128-bit load zeroes the high half.
    VexMove128 {
        bits: u32,
        store: bool,
        aligned: bool,
        xmm: u8,
        mem: MemoryOperand,
    },
    /// TURBO_AVX (moves): VMOVSS/VMOVSD merge (`double`): element 0 of `src`
    /// (register or memory) into element 0 of `dst` := `src1`, the rest from
    /// `src1`; at 128 bits the top half is zeroed, at 256 the upper lane is
    /// copied from `src1`.
    VexMoveScalar {
        double: bool,
        bits: u32,
        dst: u8,
        src1: u8,
        src: Sse3Source,
    },
    /// TURBO_AVX: VMOVSS/VMOVSD store: the low `bytes` of `src` stored to `mem`.
    VexMoveScalarStore {
        src: u8,
        mem: MemoryOperand,
        bytes: u32,
    },
    /// TURBO_AVX: VMOVD/VMOVQ to a general register (`66 0F 7E`): the low dword
    /// (`dword`) or quadword of `src` into `dst` (zero-extended for a dword).
    VexToGpr { src: u8, dst: Register, dword: bool },
    /// TURBO_AVX: VMOVD/VMOVQ to memory (`66 0F 7E`): the low `bytes` of `xmm` stored.
    VexStorePart {
        xmm: u8,
        mem: MemoryOperand,
        bytes: u32,
    },
    /// TURBO_AVX: VMOVQ xmm, xmm/m64 (`F3 0F 7E`): the low quadword of `src` into
    /// `dst`, the rest of the destination and its upper half cleared.
    VexMovqLoad { dst: u8, src: Sse3Source },
    /// TURBO_AVX: VMOVD/VMOVQ xmm, r/m (`66 0F 6E`): the low `bytes` of `src`
    /// zero-extended into `dst`, the rest and the upper half cleared.
    VexFromGpr { dst: u8, src: Operand, bytes: u32 },
    /// TURBO_AVX: a VEX packed-move register copy: `src` copied to `dst`; at
    /// 128 bits the destination's upper half is zeroed.
    VexMoveReg { bits: u32, dst: u8, src: u8 },
    /// TURBO_AVX: VCVTSI2SS/VCVTSI2SD: `src` converted and merged into element 0
    /// of `dst` := `src1` (upper lane from `src1` at 256 bits, zeroed at 128).
    VexCvtFromInt {
        double: bool,
        bits: u32,
        dst: u8,
        src1: u8,
        src: Operand,
    },
    /// TURBO_AVX: VCVTSS2SI/VCVTTSS2SI/VCVTSD2SI/VCVTTSD2SI: element 0 of `src`
    /// converted into the general register `dst`.
    VexCvtToInt {
        double: bool,
        truncate: bool,
        dst: RegisterView,
        src: Sse3Source,
    },
    /// TURBO_AVX: VZEROUPPER (`all` false) / VZEROALL (`all` true).
    VexZeroUpper { all: bool },
    /// TURBO_AVX (shift-imm): a VEX shift by imm8: `dst` (VEX.vvvv) := `src` shifted
    /// by `count`, lane-wise (byte shifts are per-lane too).
    VexShiftImm {
        kind: XmmShift,
        bits: u32,
        dst: u8,
        src: Sse3Source,
        count: u8,
    },
    /// TURBO_AVX (VPABS): unsigned magnitude of `src` lane-wise into `dst`.
    VexPabs {
        kind: Ssse3IntKind,
        bits: u32,
        dst: u8,
        src: Sse3Source,
    },
    /// TURBO_AVX (VPBROADCASTQ): the low qword of `src` (register low half or
    /// m64) replicated into every qword lane of `dst`; 128-bit forms zero the
    /// upper half. The qword is captured into a GP register before the
    /// destination lane is written, so `dst == src` aliases safely.
    VexBroadcastq { bits: u32, dst: u8, src: Sse3Source },
    /// VBROADCASTSS ymm, m32: one unaligned dword fills all eight lanes.
    VexBroadcastss256 { dst: u8, mem: MemoryOperand },
    /// TURBO_AVX (SSE2-int): a VEX lane-local binary integer form (VPADDQ and the
    /// like): `dst` := `src1` op `src` per lane through the NEON `VecKind` word.
    VexVector {
        op: VecKind,
        bits: u32,
        dst: u8,
        src1: u8,
        src: Sse3Source,
    },
    /// TURBO_AVX (SSE2-int): a VEX shift by an XMM count: `dst` := `src1` shifted
    /// by the low quadword of `src` (per lane), `dir`/`elem` as a legacy ShiftCount.
    VexShiftCount {
        dir: ShiftDir,
        elem: u32,
        bits: u32,
        dst: u8,
        src1: u8,
        src: Sse3Source,
    },
    /// TURBO_AVX (SSE2-int): VPACKSSWB/USWB/SSDW at 128 bits only (the 256-bit
    /// layout is cross-lane and stays general): `dst` := pack(`src1`, `src`).
    VexPack {
        kind: PackKind,
        dst: u8,
        src1: u8,
        src: Sse3Source,
    },
    /// TURBO_AVX (SSE2-int): VPSHUFD (unary shuffle of `src` by `control`).
    VexPshufd {
        dst: u8,
        src: Sse3Source,
        control: u8,
        bits: u32,
    },
    /// TURBO_AVX (SSE2-int): VPSHUFLW/PSHUFHW (`high`): one quadword of `src`
    /// word-shuffled, the other copied.
    VexShuffleWords {
        dst: u8,
        src: Sse3Source,
        control: u8,
        high: bool,
        bits: u32,
    },
    /// TURBO_AVX (SSE2-int): the scalar-lane multiplies/sums (PMULHW/HUW, PMADDWD,
    /// PMULUDQ, PSADBW): array-based like the legacy form (not homed).
    VexSse2Scalar {
        kind: Sse2ScalarKind,
        bits: u32,
        dst: u8,
        src1: u8,
        src: Sse3Source,
    },
    /// CMPPS/CMPPD/CMPSS/CMPSD: XMM `dst` := the all-ones/zero mask of `predicate` (imm8 bits
    /// 2:0) on XMM `dst` and the source, under the same MXCSR admission as [`Self::FpArith`].
    FpCmp {
        shape: SseFpShape,
        predicate: u8,
        dst: u8,
        src: Sse3Source,
    },
    /// The XMM-to-XMM conversions CVTPS2PD, CVTPD2PS, CVTSS2SD, CVTSD2SS, CVTDQ2PS, CVTPS2DQ
    /// and CVTTPS2DQ (`kind`), under the same MXCSR admission as [`Self::FpArith`] (CVTPS2DQ
    /// additionally only with MXCSR.RC = nearest: its NEON form is the ties-even conversion).
    FpCvt {
        kind: SseFpMiscKind,
        dst: u8,
        src: Sse3Source,
    },
    /// TURBO_SSE S2b: COMISS/COMISD (`ordered`) and UCOMISS/UCOMISD on the low element of
    /// XMM `dst` and the source: ZF/PF/CF from the relation, OF/SF/AF cleared, and the
    /// MXCSR IE/DE flags of the general step committed (the MXCSR gate admits only the
    /// all-masked configuration, so no exception can fault).
    FpComi {
        ordered: bool,
        double: bool,
        dst: u8,
        src: Sse3Source,
    },
    /// TURBO_AVX: VUCOMISS/VUCOMISD/VCOMISS/VCOMISD: like [`Self::FpComi`] under
    /// the VEX gate.
    VexFpComi {
        ordered: bool,
        double: bool,
        dst: u8,
        src: Sse3Source,
    },
    /// TURBO_SSE S2b: CVTSI2SS (`double` false) / CVTSI2SD: element 0 of XMM `dst` becomes
    /// the source integer converted under MXCSR.RC; the bits above the element are kept.
    /// Only MXCSR.PE can arise.
    CvtFromInt { double: bool, dst: u8, src: Operand },
    /// TURBO_SSE S2b: CVTSS2SI/CVTSD2SI (`truncate` false, MXCSR.RC = nearest only) and
    /// CVTTSS2SI/CVTTSD2SI into the general register `dst` (a 32-bit destination is
    /// zero-extended). An invalid conversion (NaN, out of range) bails through the host
    /// status: the host saturates, x86 delivers the indefinite value.
    CvtToInt {
        double: bool,
        truncate: bool,
        dst: RegisterView,
        src: Sse3Source,
    },
    /// TURBO_SSE S2b: RCPPS/RCPSS (`rsqrt` false) and RSQRTPS/RSQRTSS: the deterministic
    /// reference of `Binary32::reciprocal_sse_raw` / `reciprocal_sqrt_sse_raw`, lane by
    /// lane in scalar registers (the class fixups are not one NEON instruction). No MXCSR
    /// flag exists; the scalar shape keeps the destination above element 0.
    FpApprox {
        rsqrt: bool,
        scalar: bool,
        dst: u8,
        src: Sse3Source,
    },
    /// TURBO_SSE S5: PTEST xmm, xmm/m128 (SDM Vol. 2B "PTEST"): ZF = (dst AND src) is all zero,
    /// CF = (src AND NOT dst) is all zero, the other arithmetic flags cleared; `dst` unchanged.
    /// The only SSE4.1 template that writes flags (its plan writes `F_ALL`).
    Ptest { dst: u8, src: Sse3Source },
    /// TURBO_SSE S5: PMULDQ xmm, xmm/m128 (SDM Vol. 2B "PMULDQ"): the signed 32x32->64 products
    /// of dword lanes 0 and 2 into the two quadwords (two sign-extensions and scalar multiplies;
    /// NEON SMULL takes the even dword pair, PMULDQ the odd one).
    Pmuldq { dst: u8, src: Sse3Source },
    /// TURBO_SSE S5: PMOVSX*/PMOVZX* xmm, xmm/m64|m32|m16 (SDM Vol. 2B): the low `from`-byte
    /// lanes of the source widened to `to` bytes (`from` < `to`, both powers of two), sign- or
    /// zero-extended. The memory operand is the narrow low part only (Type 5, no alignment).
    Widen {
        signed: bool,
        from: u32,
        to: u32,
        dst: u8,
        src: Sse41Operand,
    },
    /// TURBO_SSE S5: PBLENDW (elem 2), BLENDPS (elem 4) and BLENDPD (elem 8) with an imm8 mask:
    /// element `i` of `dst` becomes the source element when bit `i` of `immediate` is set.
    BlendImm {
        elem: u32,
        dst: u8,
        src: Sse3Source,
        immediate: u8,
    },
    /// TURBO_SSE S5: PBLENDVB (elem 1), BLENDVPS (elem 4) and BLENDVPD (elem 8): element `i`
    /// becomes the source element when the sign bit of element `i` of XMM0 is set (SSHR of the
    /// mask by the element width minus one, then BIT).
    Blendv { elem: u32, dst: u8, src: Sse3Source },
    /// TURBO_SSE S5: INSERTPS xmm, xmm/m32, imm8 (SDM Vol. 2A "INSERTPS"): the dword at bit
    /// `immediate >> 6` of a register source (the memory dword itself for m32) into dword lane
    /// `immediate >> 4 & 3` of `dst`, then the lanes selected by `immediate & 0xF` zeroed.
    Insertps {
        dst: u8,
        src: Sse41Operand,
        immediate: u8,
    },
    /// TURBO_SSE S5: PHMINPOSUW xmm, xmm/m128 (SDM Vol. 2B "PHMINPOSUW"): `dst` := the smallest
    /// unsigned word of the source (the lowest index on a tie) in bits 15:0, its index in bits
    /// 18:16, the rest zero. The source alone takes part (the old destination is overwritten).
    Phminposuw { dst: u8, src: Sse3Source },
    /// TURBO_SSE S5: ROUNDPS/ROUNDPD/ROUNDSS/ROUNDSD (`shape`): the source rounded to an
    /// integral value in the imm8 mode (MXCSR.RC when imm8[2] = 1, imm8[3] suppresses the
    /// precision exception), under the FP admission; no DE is committed (the general step
    /// signals none for ROUND).
    FpRound {
        shape: SseFpShape,
        dst: u8,
        src: Sse3Source,
        immediate: u8,
    },
    /// TURBO_SSE S5: DPPS (double false) and DPPD (double true): the selected products summed
    /// pairwise (the general step's order) and broadcast to the selected elements, under the
    /// FP admission with a DE bail (see `fp_dot`).
    FpDot {
        double: bool,
        dst: u8,
        src: Sse3Source,
        immediate: u8,
    },
    /// TURBO_SSE S5: MPSADBW xmm, xmm/m128, imm8 (SDM Vol. 2B "MPSADBW"): word `i` of `dst` is
    /// the sum of the four absolute byte differences of the destination block at byte offset
    /// `4 * (imm8 >> 2 & 1) + i` against the source block at `4 * (imm8 & 3)`. Scalar byte
    /// reloads (the destination stays intact until the result is stored).
    Mpsadbw {
        dst: u8,
        src: Sse3Source,
        immediate: u8,
    },
    /// TURBO_SSE S5: PCMPISTRM (kind 0), PCMPESTRI (kind 1) and PCMPESTRM (kind 2) through
    /// `pcmpstrx_helper`/`pcmpstrx_memory_helper` (the PCMPISTRI shape): ECX or XMM0 and the six
    /// flags change (PF and AF cleared). `rex_w` widens the explicit lengths to 64 bits.
    PcmpStrx {
        kind: u8,
        xmm: u8,
        src: Sse3Source,
        immediate: u8,
        rex_w: bool,
    },
    /// TURBO_SSE S4: the SSE2 integer forms without a one-instruction NEON form (PMULHW,
    /// PMULHUW, PMADDWD, PMULUDQ, PSADBW), computed lane by lane in general registers from
    /// the two loaded quadword pairs (the destination lanes are read before being
    /// overwritten, lane by lane).
    Sse2Scalar {
        kind: Sse2ScalarKind,
        dst: u8,
        src: Sse3Source,
    },
    /// TURBO_SSE S4: the SSE2 shifts by an XMM count (PSLLW/D/Q, PSRLW/D/Q, PSRAW/D): the
    /// count is the low quadword of the source, clamped per element in generated code.
    ShiftCount {
        dir: ShiftDir,
        elem: u32,
        dst: u8,
        src: Sse3Source,
    },
    /// TURBO_SSE S4: MASKMOVDQU xmm (data), xmm (mask) through `maskmov_helper`: the merged
    /// bytes stored at the implicit `[rdi]` operand. No flag or register change.
    Maskmovdqu {
        data: u8,
        mask: u8,
        mem: MemoryOperand,
    },
    /// TURBO_SSE S4: a binary MMX operation with a 64-bit NEON form (`op` of the 64-bit
    /// arrangement, or a general-register logic op): MM `dst` := MM `dst` op source, then
    /// the MMX register-file effect (see `mmx_enter`).
    MmxVec {
        op: VecKind,
        dst: u8,
        src: MmxSource,
    },
    /// TURBO_SSE S4: PACKSSWB/PACKUSWB/PACKSSDW on MM registers (the saturating narrow of
    /// the 64-bit destination then source into the low 64 bits).
    MmxPack {
        kind: PackKind,
        dst: u8,
        src: MmxSource,
    },
    /// TURBO_SSE S4: PMADDWD on MM registers (two signed word products summed per dword).
    MmxMaddwd { dst: u8, src: MmxSource },
    /// TURBO_SSE S4: PMULHW on MM registers (the high halves of the signed word products).
    MmxMulHw { dst: u8, src: MmxSource },
    /// TURBO_SSE S4: the MMX shifts by a count operand (the source quadword), lane by lane
    /// in a general register.
    MmxShiftCount {
        dir: ShiftDir,
        elem: u32,
        dst: u8,
        src: MmxSource,
    },
    /// TURBO_SSE S4: the MMX shifts by an immediate (`0F 71/72/73 /r ib`).
    MmxShiftImm {
        dir: ShiftDir,
        elem: u32,
        dst: u8,
        count: u8,
    },
    /// TURBO_SSE S4: PSHUFW mm, mm/m64, imm8 (word shuffle of the 64-bit source).
    MmxPshufw {
        dst: u8,
        src: MmxSource,
        control: u8,
    },
    /// TURBO_SSE S4: the MMX forms of the SSSE3 integer instructions (PSHUFB through
    /// PALIGNR), computed lane by lane in general registers (PSHUFB through the 128-bit
    /// TBL sequence on the zero-extended operands).
    MmxSsScalar {
        kind: Ssse3IntKind,
        dst: u8,
        src: MmxSource,
        immediate: u8,
    },
    /// TURBO_SSE S4: PMOVMSKB r32, mm (the sign bits of the eight bytes).
    MmxPmovmskb { dst: Register, src: u8 },
    /// TURBO_SSE S4: PINSRW mm, r/m16, imm8 (word `lane` of the MM register).
    MmxPinsrw { dst: u8, src: Operand, lane: u8 },
    /// TURBO_SSE S4: MOVD/MOVQ between an MM register and a general register or memory
    /// (`bytes` 4 or 8; to the MM register the value is zero-extended).
    MmxMove {
        to_mmx: bool,
        mmx: u8,
        operand: Operand,
        bytes: u32,
    },
    /// TURBO_SSE S4: MOVQ between an MM register and an MM register or m64.
    MmxCopy {
        to_mmx: bool,
        mmx: u8,
        other: MmxSource,
    },
    /// TURBO_SSE S4: MOVQ2DQ (mm to XMM, zero-extended) and MOVDQ2Q (XMM low quadword to
    /// MM), each with the MMX register-file effect.
    MmxMoveXmm { to_xmm: bool, xmm: u8, mm: u8 },
    /// TURBO_SSE S4: EMMS (TOP becomes 0, every tag empty).
    Emms,
}

/// TURBO_SSE S4: the SSE2 integer forms of [`SseForm::Sse2Scalar`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sse2ScalarKind {
    MulHw,
    MulHuw,
    Maddwd,
    MulUdq,
    Psadbw,
}

/// TURBO_SSE S4: the direction of the by-count and immediate shifts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ShiftDir {
    Left,
    LogRight,
    ArithRight,
}

/// TURBO_SSE S4: the source of an MMX form: an MM register (the low quadword of the x87
/// register file) or a 64-bit memory operand.
#[derive(Clone, Copy, Debug)]
enum MmxSource {
    Reg(u8),
    Mem(MemoryOperand),
}

/// TURBO_SSE S4: byte offsets of the x87 fields the MMX templates touch, from the register
/// file base (`TurboCtx::x87` points at the whole `X87State`).
const X87_REGISTERS: u32 = std::mem::offset_of!(X87State, registers) as u32;
const X87_STATUS: u32 = std::mem::offset_of!(X87State, status_word) as u32;
const X87_CONTROL: u32 = std::mem::offset_of!(X87State, control_word) as u32;
const X87_TAG: u32 = std::mem::offset_of!(X87State, tag_word) as u32;

/// The destination of [`SseForm::ExtractLane`].
#[derive(Clone, Copy, Debug)]
enum ExtractDest {
    Gpr(Register),
    Mem(MemoryOperand),
}

/// The saturating narrow of [`SseForm::Pack`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PackKind {
    /// PACKSSWB: signed words to signed bytes.
    Sswb,
    /// PACKUSWB: signed words to unsigned bytes.
    Uswb,
    /// PACKSSDW: signed dwords to signed words.
    Ssdw,
    /// PACKUSDW (SSE4.1): signed dwords clamped to unsigned words.
    Usdw,
}

/// REG-PIN stage 4: the operation of [`SseForm::Vector`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VecKind {
    /// A NEON three-register operation on elements of `1 << size` bytes.
    Op(a64::VecOp, u32),
    And,
    /// (NOT DEST) AND SRC.
    Andn,
    Or,
    Xor,
}

/// REG-PIN stage 4: the [`VecKind`] of an integer SSE2 operation, if it has one.
fn vec_kind(kind: Sse2IntKind) -> Option<VecKind> {
    use Sse2IntKind as K;
    use a64::VecOp::*;
    let op = |op, size| Some(VecKind::Op(op, size));
    match kind {
        K::Paddb => op(Add, 0),
        K::Paddw => op(Add, 1),
        K::Paddd => op(Add, 2),
        K::Paddq => op(Add, 3),
        K::Psubb => op(Sub, 0),
        K::Psubw => op(Sub, 1),
        K::Psubd => op(Sub, 2),
        K::Psubq => op(Sub, 3),
        K::Paddsb => op(Sqadd, 0),
        K::Paddsw => op(Sqadd, 1),
        K::Paddusb => op(Uqadd, 0),
        K::Paddusw => op(Uqadd, 1),
        K::Psubsb => op(Sqsub, 0),
        K::Psubsw => op(Sqsub, 1),
        K::Psubusb => op(Uqsub, 0),
        K::Psubusw => op(Uqsub, 1),
        K::Pcmpeqb => op(Cmeq, 0),
        K::Pcmpeqw => op(Cmeq, 1),
        K::Pcmpeqd => op(Cmeq, 2),
        K::Pcmpgtb => op(Cmgt, 0),
        K::Pcmpgtw => op(Cmgt, 1),
        K::Pcmpgtd => op(Cmgt, 2),
        K::Pmullw => op(Mul, 1),
        K::Pavgb => op(Urhadd, 0),
        K::Pavgw => op(Urhadd, 1),
        K::Pmaxub => op(Umax, 0),
        K::Pminub => op(Umin, 0),
        K::Pmaxsw => op(Smax, 1),
        K::Pminsw => op(Smin, 1),
        K::Punpcklbw => op(Zip1, 0),
        K::Punpcklwd => op(Zip1, 1),
        K::Punpckldq => op(Zip1, 2),
        K::Punpcklqdq => op(Zip1, 3),
        K::Punpckhbw => op(Zip2, 0),
        K::Punpckhwd => op(Zip2, 1),
        K::Punpckhdq => op(Zip2, 2),
        K::Punpckhqdq => op(Zip2, 3),
        K::Pand => Some(VecKind::And),
        K::Pandn => Some(VecKind::Andn),
        K::Por => Some(VecKind::Or),
        K::Pxor => Some(VecKind::Xor),
        _ => None,
    }
}

/// TURBO_SSE S5: the [`VecKind`] of an integer SSE4.1/SSE4.2 form whose NEON operation is a
/// `vec3` (the element size is the log2 of the lane width in bytes).
fn vec_kind41(kind: Sse41Kind) -> Option<VecKind> {
    use Sse41Kind as K;
    use a64::VecOp::*;
    let op = |op, size| Some(VecKind::Op(op, size));
    match kind {
        K::Pcmpeqq => op(Cmeq, 3),
        K::Pcmpgtq => op(Cmgt, 3),
        K::Pmulld => op(Mul, 2),
        K::Pminsb => op(Smin, 0),
        K::Pminsd => op(Smin, 2),
        K::Pminuw => op(Umin, 1),
        K::Pminud => op(Umin, 2),
        K::Pmaxsb => op(Smax, 0),
        K::Pmaxsd => op(Smax, 2),
        K::Pmaxuw => op(Umax, 1),
        K::Pmaxud => op(Umax, 2),
        _ => None,
    }
}

/// TURBO_SSE S4: the [`VecKind`] of a binary MMX form (the 64-bit arrangement of the same
/// NEON operation; the shifts, shuffles, packs and multiplies are classified separately).
fn vec_kind_mm(kind: MmxIntKind) -> Option<VecKind> {
    use MmxIntKind as K;
    use a64::VecOp::*;
    let op = |op, size| Some(VecKind::Op(op, size));
    match kind {
        K::Paddb => op(Add, 0),
        K::Paddw => op(Add, 1),
        K::Paddd => op(Add, 2),
        K::Psubb => op(Sub, 0),
        K::Psubw => op(Sub, 1),
        K::Psubd => op(Sub, 2),
        K::Paddsb => op(Sqadd, 0),
        K::Paddsw => op(Sqadd, 1),
        K::Paddusb => op(Uqadd, 0),
        K::Paddusw => op(Uqadd, 1),
        K::Psubsb => op(Sqsub, 0),
        K::Psubsw => op(Sqsub, 1),
        K::Psubusb => op(Uqsub, 0),
        K::Psubusw => op(Uqsub, 1),
        K::Pand => Some(VecKind::And),
        K::Pandn => Some(VecKind::Andn),
        K::Por => Some(VecKind::Or),
        K::Pxor => Some(VecKind::Xor),
        K::Pcmpeqb => op(Cmeq, 0),
        K::Pcmpeqw => op(Cmeq, 1),
        K::Pcmpeqd => op(Cmeq, 2),
        K::Pcmpgtb => op(Cmgt, 0),
        K::Pcmpgtw => op(Cmgt, 1),
        K::Pcmpgtd => op(Cmgt, 2),
        K::Pmullw => op(Mul, 1),
        K::Punpcklbw => op(Zip1, 0),
        K::Punpcklwd => op(Zip1, 1),
        K::Punpckldq => op(Zip1, 2),
        K::Punpckhbw => op(Zip2, 0),
        K::Punpckhwd => op(Zip2, 1),
        K::Punpckhdq => op(Zip2, 2),
        _ => None,
    }
}

/// TURBO_SSE S4: the direction and element width of an MMX shift kind (by count or immediate).
fn mmx_shift_dir_elem(kind: MmxIntKind) -> Option<(ShiftDir, u32)> {
    use MmxIntKind as K;
    Some(match kind {
        K::Psllw => (ShiftDir::Left, 2),
        K::Pslld => (ShiftDir::Left, 4),
        K::Psllq => (ShiftDir::Left, 8),
        K::Psrlw => (ShiftDir::LogRight, 2),
        K::Psrld => (ShiftDir::LogRight, 4),
        K::Psrlq => (ShiftDir::LogRight, 8),
        K::Psraw => (ShiftDir::ArithRight, 2),
        K::Psrad => (ShiftDir::ArithRight, 4),
        _ => return None,
    })
}

/// TURBO_SSE S4: the direction and element width of an SSE2 shift-by-count kind.
fn sse2_shift_dir_elem(kind: Sse2IntKind) -> Option<(ShiftDir, u32)> {
    use Sse2IntKind as K;
    Some(match kind {
        K::Psllw => (ShiftDir::Left, 2),
        K::Pslld => (ShiftDir::Left, 4),
        K::Psllq => (ShiftDir::Left, 8),
        K::Psrlw => (ShiftDir::LogRight, 2),
        K::Psrld => (ShiftDir::LogRight, 4),
        K::Psrlq => (ShiftDir::LogRight, 8),
        K::Psraw => (ShiftDir::ArithRight, 2),
        K::Psrad => (ShiftDir::ArithRight, 4),
        _ => return None,
    })
}

/// TURBO_SSE S4: the widening (source lane bytes, destination lane bytes, sign-extend) of a
/// PMOVSX*/PMOVZX* form.
fn widen41(kind: Sse41Kind) -> Option<(u32, u32, bool)> {
    use Sse41Kind as K;
    Some(match kind {
        K::Pmovsxbw => (1, 2, true),
        K::Pmovsxbd => (1, 4, true),
        K::Pmovsxbq => (1, 8, true),
        K::Pmovsxwd => (2, 4, true),
        K::Pmovsxwq => (2, 8, true),
        K::Pmovsxdq => (4, 8, true),
        K::Pmovzxbw => (1, 2, false),
        K::Pmovzxbd => (1, 4, false),
        K::Pmovzxbq => (1, 8, false),
        K::Pmovzxwd => (2, 4, false),
        K::Pmovzxwq => (2, 8, false),
        K::Pmovzxdq => (4, 8, false),
        _ => return None,
    })
}

/// S7-32 J1a: the immediate shifts of [`SseForm::ShiftImm`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum XmmShift {
    /// Logical left shift of each element of `bits` bits.
    Left { bits: u32 },
    /// Logical right shift of each element of `bits` bits.
    Right { bits: u32 },
    /// Arithmetic right shift of each element of `bits` bits.
    Arith { bits: u32 },
    /// PSLLDQ: the whole register left by `count` bytes.
    LeftBytes,
    /// PSRLDQ: the whole register right by `count` bytes.
    RightBytes,
}

/// S7-32: the SSE floating-point register forms of the narrow profile decoder
/// (`AddpsRegister` and the like): the same arithmetic as [`Operation::SseFpArith`], which the
/// profile decoder's fallback produces for the other operand forms.
fn narrow_sse_fp(operation: &Operation) -> Option<(SseFpArithKind, SseFpShape, u8, u8)> {
    use SseFpArithKind::{Add, Div, Max, Min, Mul, Sqrt, Sub};
    use SseFpShape::{Packed32, Packed64, Scalar32, Scalar64};
    Some(match operation {
        Operation::AddpsRegister {
            destination,
            source,
        } => (Add, Packed32, *destination, *source),
        Operation::AddpdRegister {
            destination,
            source,
        } => (Add, Packed64, *destination, *source),
        Operation::AddssRegister {
            destination,
            source,
        } => (Add, Scalar32, *destination, *source),
        Operation::AddsdRegister {
            destination,
            source,
        } => (Add, Scalar64, *destination, *source),
        Operation::MulpsRegister {
            destination,
            source,
        } => (Mul, Packed32, *destination, *source),
        Operation::MulpdRegister {
            destination,
            source,
        } => (Mul, Packed64, *destination, *source),
        Operation::MulssRegister {
            destination,
            source,
        } => (Mul, Scalar32, *destination, *source),
        Operation::MulsdRegister {
            destination,
            source,
        } => (Mul, Scalar64, *destination, *source),
        Operation::DivpsRegister {
            destination,
            source,
        } => (Div, Packed32, *destination, *source),
        Operation::DivssRegister {
            destination,
            source,
        } => (Div, Scalar32, *destination, *source),
        Operation::SubpsRegister {
            destination,
            source,
        } => (Sub, Packed32, *destination, *source),
        Operation::SubpdRegister {
            destination,
            source,
        } => (Sub, Packed64, *destination, *source),
        Operation::SubssRegister {
            destination,
            source,
        } => (Sub, Scalar32, *destination, *source),
        Operation::SubsdRegister {
            destination,
            source,
        } => (Sub, Scalar64, *destination, *source),
        Operation::MinpsRegisterMasked {
            destination,
            source,
        } => (Min, Packed32, *destination, *source),
        Operation::MinpdRegisterMasked {
            destination,
            source,
        } => (Min, Packed64, *destination, *source),
        Operation::MinssRegisterMasked {
            destination,
            source,
        } => (Min, Scalar32, *destination, *source),
        Operation::MinsdRegisterMasked {
            destination,
            source,
        } => (Min, Scalar64, *destination, *source),
        Operation::MaxpsRegisterMasked {
            destination,
            source,
        } => (Max, Packed32, *destination, *source),
        Operation::MaxpdRegisterMasked {
            destination,
            source,
        } => (Max, Packed64, *destination, *source),
        Operation::MaxssRegisterMasked {
            destination,
            source,
        } => (Max, Scalar32, *destination, *source),
        Operation::MaxsdRegisterMasked {
            destination,
            source,
        } => (Max, Scalar64, *destination, *source),
        Operation::SqrtpsRegister {
            destination,
            source,
        } => (Sqrt, Packed32, *destination, *source),
        Operation::SqrtpdRegister {
            destination,
            source,
        } => (Sqrt, Packed64, *destination, *source),
        Operation::SqrtssRegister {
            destination,
            source,
        } => (Sqrt, Scalar32, *destination, *source),
        Operation::SqrtsdRegister {
            destination,
            source,
        } => (Sqrt, Scalar64, *destination, *source),
        _ => return None,
    })
}

/// S2: the compares of the narrow profile decoder (`CmppsRegister` and the like, rewritten by
/// the executor into [`Operation::SseFpMisc`] with kind Cmp): the shape, the predicate byte
/// and the register pair.
fn narrow_sse_cmp(operation: &Operation) -> Option<(SseFpShape, u8, u8, u8)> {
    use SseFpShape::{Packed32, Packed64, Scalar32, Scalar64};
    Some(match operation {
        Operation::CmppsRegister {
            predicate,
            destination,
            source,
        } => (Packed32, *predicate, *destination, *source),
        Operation::CmppdRegister {
            predicate,
            destination,
            source,
        } => (Packed64, *predicate, *destination, *source),
        Operation::CmpssRegister {
            predicate,
            destination,
            source,
        } => (Scalar32, *predicate, *destination, *source),
        Operation::CmpsdRegister {
            predicate,
            destination,
            source,
        } => (Scalar64, *predicate, *destination, *source),
        _ => return None,
    })
}

/// S2: the XMM conversions of the narrow profile decoder (`Cvtps2pdRegister` and the like,
/// rewritten by the executor into [`Operation::SseFpMisc`]): the kind and the register pair.
fn narrow_sse_cvt(operation: &Operation) -> Option<(SseFpMiscKind, u8, u8)> {
    use SseFpMiscKind::*;
    Some(match operation {
        Operation::Cvtps2pdRegister {
            destination,
            source,
        } => (Cvtps2pd, *destination, *source),
        Operation::Cvtpd2psRegister {
            destination,
            source,
        } => (Cvtpd2ps, *destination, *source),
        Operation::Cvtss2sdRegister {
            destination,
            source,
        } => (Cvtss2sd, *destination, *source),
        Operation::Cvtsd2ssRegister {
            destination,
            source,
        } => (Cvtsd2ss, *destination, *source),
        Operation::Cvtdq2psRegister {
            destination,
            source,
        } => (Cvtdq2ps, *destination, *source),
        Operation::Cvtps2dqRegister {
            destination,
            source,
        } => (Cvtps2dq, *destination, *source),
        Operation::Cvttps2dqRegister {
            destination,
            source,
        } => (Cvttps2dq, *destination, *source),
        // TURBO_SSE S2b: the rest of the mixed conversions (`Cvtpd2ps` above is S2).
        Operation::Cvtdq2pdRegister {
            destination,
            source,
        } => (Cvtdq2pd, *destination, *source),
        Operation::Cvtpd2dqRegister {
            destination,
            source,
        } => (Cvtpd2dq, *destination, *source),
        Operation::Cvttpd2dqRegister {
            destination,
            source,
        } => (Cvttpd2dq, *destination, *source),
        _ => return None,
    })
}

/// TURBO_SSE S2b: the RCP/RSQRT register forms of the narrow profile decoder
/// (`RcppsRegister` and the like, rewritten by the executor into [`Operation::SseFpMisc`]
/// with kind Rcp/Rsqrt): (`rsqrt`, `scalar`, destination, source).
fn narrow_sse_approx(operation: &Operation) -> Option<(bool, bool, u8, u8)> {
    Some(match operation {
        Operation::RcppsRegister {
            destination,
            source,
        } => (false, false, *destination, *source),
        Operation::RcpssRegister {
            destination,
            source,
        } => (false, true, *destination, *source),
        Operation::RsqrtpsRegister {
            destination,
            source,
        } => (true, false, *destination, *source),
        Operation::RsqrtssRegister {
            destination,
            source,
        } => (true, true, *destination, *source),
        _ => return None,
    })
}

/// TURBO_SSE S2b: the implicit `[rax]` memory operand of the narrow profile forms, as
/// `sse_fp_misc_from_narrow` builds it in the executor (a flat Qword-addressed operand of
/// the element `size`).
fn rax_memory(size: OperandSize) -> MemoryOperand {
    MemoryOperand {
        segment: long_decode::MemorySegment::Flat,
        base: AddressBase::Register(Register::Rax),
        index: None,
        scale: 1,
        displacement: 0,
        address_size: OperandSize::Qword,
        size,
    }
}

/// TURBO_SSE S2b: the general-register view of a GP-conversion operand, as the executor's
/// `gpr` helper builds it.
fn gpr_view(index: u8, size: OperandSize) -> RegisterView {
    RegisterView::low(
        Register::from_encoding(index).expect("the decoder gives a general register"),
        size,
    )
}

/// TURBO_SSE S2b: the narrow GP conversions (`Cvtsi2ssR32Register` and the like, rewritten
/// by the executor into [`Operation::SseCvtFromInt`]/[`Operation::SseCvtToInt`]) as a
/// template form. A memory operand is admitted exactly as the general forms are.
fn narrow_sse_int_cvt(operation: &Operation) -> Option<SseForm> {
    use OperandSize::{Dword, Qword};
    Some(match operation {
        Operation::Cvtsi2ssR32Register {
            destination,
            source,
        } => SseForm::CvtFromInt {
            double: false,
            dst: *destination,
            src: Operand::Register(gpr_view(*source, Dword)),
        },
        Operation::Cvtsi2ssR64Register {
            destination,
            source,
        } => SseForm::CvtFromInt {
            double: false,
            dst: *destination,
            src: Operand::Register(gpr_view(*source, Qword)),
        },
        Operation::Cvtsi2sdR32Register {
            destination,
            source,
        } => SseForm::CvtFromInt {
            double: true,
            dst: *destination,
            src: Operand::Register(gpr_view(*source, Dword)),
        },
        Operation::Cvtsi2sdR64Register {
            destination,
            source,
        } => SseForm::CvtFromInt {
            double: true,
            dst: *destination,
            src: Operand::Register(gpr_view(*source, Qword)),
        },
        Operation::Cvtsi2ssR32MemoryRax => SseForm::CvtFromInt {
            double: false,
            dst: 0,
            src: Operand::Memory(rax_memory(Dword)),
        },
        Operation::Cvtsi2ssR64MemoryRax => SseForm::CvtFromInt {
            double: false,
            dst: 0,
            src: Operand::Memory(rax_memory(Qword)),
        },
        Operation::Cvtsi2sdR32MemoryRax => SseForm::CvtFromInt {
            double: true,
            dst: 0,
            src: Operand::Memory(rax_memory(Dword)),
        },
        Operation::Cvtsi2sdR64MemoryRax => SseForm::CvtFromInt {
            double: true,
            dst: 0,
            src: Operand::Memory(rax_memory(Qword)),
        },
        Operation::Cvtss2siR32Register {
            destination,
            source,
        } => SseForm::CvtToInt {
            double: false,
            truncate: false,
            dst: gpr_view(*destination, Dword),
            src: Sse3Source::Register(*source),
        },
        Operation::Cvtss2siR64Register {
            destination,
            source,
        } => SseForm::CvtToInt {
            double: false,
            truncate: false,
            dst: gpr_view(*destination, Qword),
            src: Sse3Source::Register(*source),
        },
        Operation::Cvttss2siR32Register {
            destination,
            source,
        } => SseForm::CvtToInt {
            double: false,
            truncate: true,
            dst: gpr_view(*destination, Dword),
            src: Sse3Source::Register(*source),
        },
        Operation::Cvttss2siR64Register {
            destination,
            source,
        } => SseForm::CvtToInt {
            double: false,
            truncate: true,
            dst: gpr_view(*destination, Qword),
            src: Sse3Source::Register(*source),
        },
        Operation::Cvtsd2siR32Register {
            destination,
            source,
        } => SseForm::CvtToInt {
            double: true,
            truncate: false,
            dst: gpr_view(*destination, Dword),
            src: Sse3Source::Register(*source),
        },
        Operation::Cvtsd2siR64Register {
            destination,
            source,
        } => SseForm::CvtToInt {
            double: true,
            truncate: false,
            dst: gpr_view(*destination, Qword),
            src: Sse3Source::Register(*source),
        },
        Operation::Cvttsd2siR32Register {
            destination,
            source,
        } => SseForm::CvtToInt {
            double: true,
            truncate: true,
            dst: gpr_view(*destination, Dword),
            src: Sse3Source::Register(*source),
        },
        Operation::Cvttsd2siR64Register {
            destination,
            source,
        } => SseForm::CvtToInt {
            double: true,
            truncate: true,
            dst: gpr_view(*destination, Qword),
            src: Sse3Source::Register(*source),
        },
        Operation::Cvtss2siR32MemoryRax => SseForm::CvtToInt {
            double: false,
            truncate: false,
            dst: gpr_view(0, Dword),
            src: Sse3Source::Memory(rax_memory(Dword)),
        },
        Operation::Cvtss2siR64MemoryRax => SseForm::CvtToInt {
            double: false,
            truncate: false,
            dst: gpr_view(0, Qword),
            src: Sse3Source::Memory(rax_memory(Dword)),
        },
        Operation::Cvttss2siR32MemoryRax => SseForm::CvtToInt {
            double: false,
            truncate: true,
            dst: gpr_view(0, Dword),
            src: Sse3Source::Memory(rax_memory(Dword)),
        },
        Operation::Cvttss2siR64MemoryRax => SseForm::CvtToInt {
            double: false,
            truncate: true,
            dst: gpr_view(0, Qword),
            src: Sse3Source::Memory(rax_memory(Dword)),
        },
        Operation::Cvtsd2siR32MemoryRax => SseForm::CvtToInt {
            double: true,
            truncate: false,
            dst: gpr_view(0, Dword),
            src: Sse3Source::Memory(rax_memory(Qword)),
        },
        Operation::Cvtsd2siR64MemoryRax => SseForm::CvtToInt {
            double: true,
            truncate: false,
            dst: gpr_view(0, Qword),
            src: Sse3Source::Memory(rax_memory(Qword)),
        },
        Operation::Cvttsd2siR32MemoryRax => SseForm::CvtToInt {
            double: true,
            truncate: true,
            dst: gpr_view(0, Dword),
            src: Sse3Source::Memory(rax_memory(Qword)),
        },
        Operation::Cvttsd2siR64MemoryRax => SseForm::CvtToInt {
            double: true,
            truncate: true,
            dst: gpr_view(0, Qword),
            src: Sse3Source::Memory(rax_memory(Qword)),
        },
        _ => return None,
    })
}

/// TURBO_SSE S3: the forms whose XMM operands live in the per-block register file
/// (host v16..v31, [`Ctx::xmm_ensure`]); every other SSE form is memory-backed and the
/// file is flushed/invalidated before it runs (see `emit_sse`).
fn sse_form_homed(form: &SseForm) -> bool {
    matches!(
        form,
        SseForm::Copy { .. }
            | SseForm::FromInteger { .. }
            | SseForm::Logic { .. }
            | SseForm::Paddq { .. }
            | SseForm::Punpckldq { .. }
            | SseForm::Punpcklqdq { .. }
            | SseForm::Pshufd { .. }
            | SseForm::Half { .. }
            | SseForm::ToGpr { .. }
            | SseForm::LoadPart { .. }
            | SseForm::StorePart { .. }
            | SseForm::LowMove { .. }
            | SseForm::Pinsrw { .. }
            | SseForm::Vector { .. }
            | SseForm::ShiftImm {
                kind: XmmShift::Arith { bits: 16 | 32 },
                ..
            }
            | SseForm::MoveMask { .. }
            | SseForm::MovmskFp { .. }
            | SseForm::Permute128 { .. }
            | SseForm::ShuffleFp { .. }
            | SseForm::ShuffleWords { .. }
            | SseForm::ExtractLane { .. }
            | SseForm::Pshufb { .. }
            | SseForm::Pack { .. }
            | SseForm::FpArith { .. }
            | SseForm::Fma { .. }
            | SseForm::Pclmul { .. }
            | SseForm::Aes { .. }
            | SseForm::Vnni { .. }
            | SseForm::Sha { .. }
            | SseForm::Fma4 { .. }
            | SseForm::Evex { .. }
            | SseForm::F16c { .. }
            | SseForm::VexFpArith128 { .. }
            | SseForm::VexFpCmp128 { .. }
            | SseForm::VexMove128 {
                bits: 256,
                store: false,
                ..
            }
            | SseForm::VexMoveScalar { .. }
            | SseForm::VexMoveScalarStore { .. }
            | SseForm::VexMoveReg { .. }
            | SseForm::VexCvtFromInt { .. }
            | SseForm::VexCvtToInt { .. }
            | SseForm::VexZeroUpper { .. }
            | SseForm::VexToGpr { .. }
            | SseForm::VexStorePart { .. }
            | SseForm::VexMovqLoad { .. }
            | SseForm::VexFromGpr { .. }
            | SseForm::VexShiftImm { .. }
            | SseForm::VexPabs { .. }
            | SseForm::VexBroadcastq { .. }
            | SseForm::VexBroadcastss256 { .. }
            | SseForm::VexVector { .. }
            | SseForm::VexShiftCount { .. }
            | SseForm::VexPack { .. }
            | SseForm::VexPshufd { .. }
            | SseForm::VexShuffleWords { .. }
            | SseForm::FpCmp { .. }
            | SseForm::FpCvt { .. }
            | SseForm::FpComi { .. }
            | SseForm::VexFpComi { .. }
            | SseForm::CvtFromInt { .. }
            | SseForm::CvtToInt { .. }
            | SseForm::FpApprox { .. }
            | SseForm::FpRound { .. }
            | SseForm::FpDot { .. }
    )
}

/// The SSE template of `insn`, if it has one.
pub(super) fn sse_form_of(insn: &Instruction) -> bool {
    sse_form(insn).is_some()
}

fn sse_form(insn: &Instruction) -> Option<SseForm> {
    if insn.prefixes.segment.is_some() {
        return None;
    }
    let mem128 = |store: bool, aligned: bool, xmm: u8, mem: MemoryOperand| {
        mem_ok(&mem).then_some(SseForm::Move128 {
            store,
            aligned,
            xmm,
            mem,
        })
    };
    let logic = |op: XmmLogic, dst: u8, src: u8| {
        Some(SseForm::Logic {
            op,
            dst,
            src: Sse3Source::Register(src),
        })
    };
    use Sse2IntKind as K;
    let vector = |kind: Sse2IntKind, dst: u8, src: u8| {
        Some(SseForm::Vector {
            op: vec_kind(kind)?,
            dst,
            src: Sse3Source::Register(src),
        })
    };
    let vector_mem = |kind: Sse2IntKind, dst: u8, mem: MemoryOperand| {
        if !mem_ok(&mem) {
            return None;
        }
        Some(SseForm::Vector {
            op: vec_kind(kind)?,
            dst,
            src: Sse3Source::Memory(mem),
        })
    };
    if let Some((kind, shape, dst, src)) = narrow_sse_fp(&insn.operation) {
        return Some(SseForm::FpArith {
            kind,
            shape,
            dst,
            src: Sse3Source::Register(src),
        });
    }
    if let Some((shape, predicate, dst, src)) = narrow_sse_cmp(&insn.operation)
        && predicate < 8
    {
        return Some(SseForm::FpCmp {
            shape,
            predicate,
            dst,
            src: Sse3Source::Register(src),
        });
    }
    if let Some((kind, dst, src)) = narrow_sse_cvt(&insn.operation) {
        return Some(SseForm::FpCvt {
            kind,
            dst,
            src: Sse3Source::Register(src),
        });
    }
    // TURBO_SSE S2b: the narrow RCP/RSQRT register forms, the narrow GP conversions, and
    // the narrow COMISS/UCOMISS register form (the `66` prefix its decoder does not record
    // selects the double shape, as in the executor's rewrite).
    if let Some((rsqrt, scalar, dst, src)) = narrow_sse_approx(&insn.operation) {
        return Some(SseForm::FpApprox {
            rsqrt,
            scalar,
            dst,
            src: Sse3Source::Register(src),
        });
    }
    if let Some(form) = narrow_sse_int_cvt(&insn.operation) {
        return Some(form);
    }
    if let Operation::ComissUcomissRegister {
        unordered_quiet,
        destination,
        source,
    } = insn.operation
    {
        return Some(SseForm::FpComi {
            ordered: !unordered_quiet,
            double: insn.prefixes.operand_override,
            dst: destination,
            src: Sse3Source::Register(source),
        });
    }
    match insn.operation {
        Operation::Sse128MemoryMove {
            kind,
            store,
            xmm,
            memory,
        } => mem128(store, kind.requires_alignment(), xmm, memory),
        Operation::MovupsLoadMemory {
            destination,
            source,
        }
        | Operation::MovupdLoadMemory {
            destination,
            source,
        }
        | Operation::MovdquLoadMemory {
            destination,
            source,
        } => mem128(false, false, destination, source),
        Operation::MovapsLoadMemory {
            destination,
            source,
        }
        | Operation::MovdqaLoadMemory {
            destination,
            source,
        } => mem128(false, true, destination, source),
        Operation::MovupsStoreMemory {
            destination,
            source,
        }
        | Operation::MovupdStoreMemory {
            destination,
            source,
        } => mem128(true, false, source, destination),
        Operation::MovapsStoreMemory {
            destination,
            source,
        } => mem128(true, true, source, destination),
        Operation::Sse2Int {
            kind: Sse2IntKind::Movnt128,
            xmm,
            operand: Sse41Operand::Memory(memory),
            ..
        } => mem128(true, true, xmm, memory),
        Operation::MovapsRegister {
            destination,
            source,
        }
        | Operation::MovupsRegister {
            destination,
            source,
        }
        | Operation::MovdqaRegister {
            destination,
            source,
        }
        | Operation::MovapdRegister {
            destination,
            source,
        }
        | Operation::MovupdRegister {
            destination,
            source,
        }
        | Operation::MovapsReverseRegister {
            destination,
            source,
        }
        | Operation::MovapdReverseRegister {
            destination,
            source,
        }
        | Operation::MovupdReverseRegister {
            destination,
            source,
        } => Some(SseForm::Copy {
            dst: destination,
            src: source,
        }),
        Operation::MoveIntegerToXmm {
            destination,
            source,
        } => match source {
            Operand::Register(view)
                if view.shift() == 0
                    && matches!(view.size(), OperandSize::Dword | OperandSize::Qword) =>
            {
                Some(SseForm::FromInteger {
                    dst: destination,
                    src: source,
                })
            }
            Operand::Memory(mem)
                if mem_ok(&mem) && matches!(mem.size, OperandSize::Dword | OperandSize::Qword) =>
            {
                Some(SseForm::FromInteger {
                    dst: destination,
                    src: source,
                })
            }
            _ => None,
        },
        Operation::PandRegister {
            destination,
            source,
        } => logic(XmmLogic::And, destination, source),
        Operation::PandnRegister {
            destination,
            source,
        } => logic(XmmLogic::Andn, destination, source),
        Operation::PorRegister {
            destination,
            source,
        } => logic(XmmLogic::Or, destination, source),
        Operation::PxorRegister {
            destination,
            source,
        } => logic(XmmLogic::Xor, destination, source),
        Operation::AndpsRegister {
            destination,
            source,
        }
        | Operation::AndpdRegister {
            destination,
            source,
        } => logic(XmmLogic::And, destination, source),
        Operation::AndnpsRegister {
            destination,
            source,
        }
        | Operation::AndnpdRegister {
            destination,
            source,
        } => logic(XmmLogic::Andn, destination, source),
        Operation::OrpsRegister {
            destination,
            source,
        }
        | Operation::OrpdRegister {
            destination,
            source,
        } => logic(XmmLogic::Or, destination, source),
        Operation::XorpsRegister {
            destination,
            source,
        }
        | Operation::XorpdRegister {
            destination,
            source,
        } => logic(XmmLogic::Xor, destination, source),
        Operation::SseLogicPermute {
            kind,
            destination,
            source,
            immediate,
        } => {
            if let Sse3Source::Memory(mem) = source
                && !mem_ok(&mem)
            {
                return None;
            }
            let logic = match kind {
                SseLogicPermuteKind::And => Some(XmmLogic::And),
                SseLogicPermuteKind::Andn => Some(XmmLogic::Andn),
                SseLogicPermuteKind::Or => Some(XmmLogic::Or),
                SseLogicPermuteKind::Xor => Some(XmmLogic::Xor),
                _ => None,
            };
            if let Some(op) = logic {
                return Some(SseForm::Logic {
                    op,
                    dst: destination,
                    src: source,
                });
            }
            Some(SseForm::ShuffleFp {
                kind,
                bits: 128,
                vex: false,
                dst: destination,
                src1: destination,
                src: source,
                immediate,
            })
        }
        Operation::PadddRegister {
            destination,
            source,
        } => Some(SseForm::Vector {
            op: VecKind::Op(a64::VecOp::Add, 2),
            dst: destination,
            src: Sse3Source::Register(source),
        }),
        // TURBO_SSE S4: the narrow register forms of the scalar SSE2 forms (the fallback
        // Sse2Int forms are classified in `sse2_int_form`).
        Operation::PmulhuwRegister {
            destination,
            source,
        } => Some(SseForm::Sse2Scalar {
            kind: Sse2ScalarKind::MulHuw,
            dst: destination,
            src: Sse3Source::Register(source),
        }),
        Operation::PsadbwRegister {
            destination,
            source,
        } => Some(SseForm::Sse2Scalar {
            kind: Sse2ScalarKind::Psadbw,
            dst: destination,
            src: Sse3Source::Register(source),
        }),
        Operation::PmuludqRegister {
            destination,
            source,
        } => Some(SseForm::Sse2Scalar {
            kind: Sse2ScalarKind::MulUdq,
            dst: destination,
            src: Sse3Source::Register(source),
        }),
        Operation::PmaddwdRegister {
            destination,
            source,
        } => Some(SseForm::Sse2Scalar {
            kind: Sse2ScalarKind::Maddwd,
            dst: destination,
            src: Sse3Source::Register(source),
        }),
        // REG-PIN stage 4: the register forms of the integer operations the CPL0 set runs through
        // `sse_cpl0_register_form` (`sse_cpl0_gate`) or `step_xmm_handler_form` (the same gate),
        // and the two memory forms of the latter (16-byte aligned, `#GP(0)` otherwise).
        Operation::PaddbRegister {
            destination,
            source,
        } => vector(K::Paddb, destination, source),
        Operation::PaddwRegister {
            destination,
            source,
        } => vector(K::Paddw, destination, source),
        Operation::PsubbRegister {
            destination,
            source,
        } => vector(K::Psubb, destination, source),
        Operation::PsubwRegister {
            destination,
            source,
        } => vector(K::Psubw, destination, source),
        Operation::PsubdRegister {
            destination,
            source,
        } => vector(K::Psubd, destination, source),
        Operation::PsubqRegister {
            destination,
            source,
        } => vector(K::Psubq, destination, source),
        Operation::PaddsbRegister {
            destination,
            source,
        } => vector(K::Paddsb, destination, source),
        Operation::PaddswRegister {
            destination,
            source,
        } => vector(K::Paddsw, destination, source),
        Operation::PaddusbRegister {
            destination,
            source,
        } => vector(K::Paddusb, destination, source),
        Operation::PadduswRegister {
            destination,
            source,
        } => vector(K::Paddusw, destination, source),
        Operation::PsubsbRegister {
            destination,
            source,
        } => vector(K::Psubsb, destination, source),
        Operation::PsubswRegister {
            destination,
            source,
        } => vector(K::Psubsw, destination, source),
        Operation::PsubusbRegister {
            destination,
            source,
        } => vector(K::Psubusb, destination, source),
        Operation::PsubuswRegister {
            destination,
            source,
        } => vector(K::Psubusw, destination, source),
        Operation::PcmpeqbRegister {
            destination,
            source,
        } => vector(K::Pcmpeqb, destination, source),
        Operation::PcmpeqwRegister {
            destination,
            source,
        } => vector(K::Pcmpeqw, destination, source),
        Operation::PcmpeqdRegister {
            destination,
            source,
        } => vector(K::Pcmpeqd, destination, source),
        Operation::PcmpgtbRegister {
            destination,
            source,
        } => vector(K::Pcmpgtb, destination, source),
        Operation::PcmpgtwRegister {
            destination,
            source,
        } => vector(K::Pcmpgtw, destination, source),
        Operation::PcmpgtdRegister {
            destination,
            source,
        } => vector(K::Pcmpgtd, destination, source),
        Operation::PmullwRegister {
            destination,
            source,
        } => vector(K::Pmullw, destination, source),
        Operation::PavgbRegister {
            destination,
            source,
        } => vector(K::Pavgb, destination, source),
        Operation::PavgwRegister {
            destination,
            source,
        } => vector(K::Pavgw, destination, source),
        Operation::PmaxubRegister {
            destination,
            source,
        } => vector(K::Pmaxub, destination, source),
        Operation::PminubRegister {
            destination,
            source,
        } => vector(K::Pminub, destination, source),
        Operation::PmaxswRegister {
            destination,
            source,
        } => vector(K::Pmaxsw, destination, source),
        Operation::PminswRegister {
            destination,
            source,
        } => vector(K::Pminsw, destination, source),
        Operation::PunpcklbwRegister {
            destination,
            source,
        } => vector(K::Punpcklbw, destination, source),
        Operation::PunpcklwdRegister {
            destination,
            source,
        } => vector(K::Punpcklwd, destination, source),
        Operation::PunpckhbwRegister {
            destination,
            source,
        } => vector(K::Punpckhbw, destination, source),
        Operation::PunpckhwdRegister {
            destination,
            source,
        } => vector(K::Punpckhwd, destination, source),
        Operation::PunpckhdqRegister {
            destination,
            source,
        } => vector(K::Punpckhdq, destination, source),
        Operation::PunpckhqdqRegister {
            destination,
            source,
        } => vector(K::Punpckhqdq, destination, source),
        Operation::PcmpeqbMemory {
            destination,
            source,
        } => vector_mem(K::Pcmpeqb, destination, source),
        Operation::PminubMemory {
            destination,
            source,
        } => vector_mem(K::Pminub, destination, source),
        Operation::PmovmskbXmmToGpr {
            destination,
            source,
        } => Some(SseForm::MoveMask {
            dst: Register::from_encoding(destination)?,
            src: source,
        }),
        Operation::SseMovmsk {
            double,
            destination,
            source,
        } => Some(SseForm::MovmskFp {
            double,
            dst: Register::from_encoding(destination)?,
            src: source,
        }),
        Operation::Sse3Permute {
            kind,
            destination,
            source,
        } => {
            // LDDQU's register form is #UD in the general step; a stamped memory operand
            // stays with it (the templates add no segment base here).
            if kind == Sse3PermuteKind::Lddqu && matches!(source, Sse3Source::Register(_)) {
                return None;
            }
            if let Sse3Source::Memory(mem) = source
                && !mem_ok(&mem)
            {
                return None;
            }
            Some(SseForm::Permute128 {
                kind,
                dst: destination,
                src: source,
            })
        }
        Operation::PshuflwRegister {
            destination,
            source,
            control,
        } => Some(SseForm::ShuffleWords {
            dst: destination,
            src: Sse3Source::Register(source),
            control,
            high: false,
        }),
        Operation::PaddqRegister {
            destination,
            source,
        } => Some(SseForm::Paddq {
            dst: destination,
            src: source,
        }),
        Operation::PunpckldqRegister {
            destination,
            source,
        } => Some(SseForm::Punpckldq {
            dst: destination,
            src: source,
        }),
        Operation::PunpcklqdqRegister {
            destination,
            source,
        } => Some(SseForm::Punpcklqdq {
            dst: destination,
            src: source,
        }),
        Operation::PshufdRegister {
            destination,
            source,
            control,
        } => Some(SseForm::Pshufd {
            dst: destination,
            src: source,
            control,
        }),
        // S7-32 J1a: the moves of halves, scalars and general registers. Each form is executed by
        // the general step behind the same gate as the forms above (the FP member, then `#UD` for
        // CR0.EM = 1 or CR4.OSFXSR = 0, then `#NM` for CR0.TS = 1): `Sse2Int` by `step_sse2_int`
        // (`sse2_gate_fault`), `MovlpdLoadMemory`/`MovhpdLoadMemory`/`MovhpsLoadMemory`/
        // `MovqFromXmm` by `step_xmm_handler_form`, the MOVSS/MOVSD forms and the immediate shifts
        // through `sse_cpl0_form` (`sse_cpl0_gate`), MOVNTDQA by `step_sse41`.
        // TURBO_AVX A6: VEX.128 FP forms (256-bit forms stay general for now).
        Operation::VexFpArith {
            kind,
            shape,
            bits,
            destination,
            src1,
            source,
        } if (bits == 128 || shape.is_packed())
            && matches!(
                kind,
                SseFpArithKind::Add
                    | SseFpArithKind::Sub
                    | SseFpArithKind::Mul
                    | SseFpArithKind::Min
                    | SseFpArithKind::Max
                    | SseFpArithKind::Sqrt
            ) =>
        {
            if let Sse3Source::Memory(mem) = source
                && !mem_ok(&mem)
            {
                return None;
            }
            Some(SseForm::VexFpArith128 {
                kind,
                shape,
                bits,
                dst: destination,
                src1,
                src: source,
            })
        }
        // TURBO_NEON_DIRECT N2: VEX FMA3 forms (packed 128/256 and scalar 128).
        Operation::Fma {
            kind,
            form,
            shape,
            bits,
            destination,
            src1,
            source,
        } => {
            if matches!(
                kind,
                od_isa::long_decode::FmaKind::Fmaddsub | od_isa::long_decode::FmaKind::Fmsubadd
            ) {
                return None;
            }
            if let Sse3Source::Memory(mem) = source
                && !mem_ok(&mem)
            {
                return None;
            }
            Some(SseForm::Fma {
                kind,
                form,
                shape,
                bits,
                dst: destination,
                src1,
                src: source,
            })
        }
        // TURBO_NEON_DIRECT N2b: AMD FMA4 forms (VEX, 128-bit only).
        Operation::Fma4 {
            kind,
            shape,
            destination,
            src1,
            source,
            imm_reg,
            imm_is_src2,
        } => {
            if let Sse3Source::Memory(mem) = source
                && !mem_ok(&mem)
            {
                return None;
            }
            Some(SseForm::Fma4 {
                kind,
                shape,
                dst: destination,
                src1,
                src: source,
                imm_reg,
                imm_is_src2,
            })
        }
        Operation::VexFpMisc {
            kind: SseFpMiscKind::Cmp,
            shape,
            bits,
            destination,
            src1,
            source,
            immediate,
        } if immediate < 8 && (bits == 128 || shape.is_packed()) => {
            if let Sse3Source::Memory(mem) = source
                && !mem_ok(&mem)
            {
                return None;
            }
            Some(SseForm::VexFpCmp128 {
                shape,
                predicate: immediate,
                bits,
                dst: destination,
                src1,
                src: source,
            })
        }
        Operation::VexFpMisc {
            kind: kind @ (SseFpMiscKind::Comi | SseFpMiscKind::Ucomi),
            shape,
            destination,
            source,
            ..
        } => {
            if let Sse3Source::Memory(mem) = source
                && !mem_ok(&mem)
            {
                return None;
            }
            Some(SseForm::VexFpComi {
                ordered: kind == SseFpMiscKind::Comi,
                double: shape == SseFpShape::Scalar64,
                dst: destination,
                src: source,
            })
        }
        Operation::VexMove128 {
            bits,
            store,
            aligned,
            xmm,
            mem,
        } => {
            if !mem_ok(&mem) {
                return None;
            }
            Some(SseForm::VexMove128 {
                bits,
                store,
                aligned,
                xmm,
                mem,
            })
        }
        Operation::VexMoveScalar {
            double,
            bits,
            destination,
            src1,
            source,
        } => {
            if let Sse3Source::Memory(mem) = source
                && !mem_ok(&mem)
            {
                return None;
            }
            Some(SseForm::VexMoveScalar {
                double,
                bits,
                dst: destination,
                src1,
                src: source,
            })
        }
        Operation::VexMoveScalarStore { double, src, mem } => {
            if !mem_ok(&mem) {
                return None;
            }
            Some(SseForm::VexMoveScalarStore {
                src,
                mem,
                bytes: if double { 8 } else { 4 },
            })
        }
        Operation::VexMoveReg {
            bits,
            destination,
            source,
        } => Some(SseForm::VexMoveReg {
            bits,
            dst: destination,
            src: source,
        }),
        Operation::VexCvtFromInt {
            double,
            wide,
            bits,
            destination,
            src1,
            source,
        } => {
            let size = if wide {
                OperandSize::Qword
            } else {
                OperandSize::Dword
            };
            let src = match source {
                Sse3Source::Register(encoding) => {
                    Operand::Register(RegisterView::low(Register::from_encoding(encoding)?, size))
                }
                Sse3Source::Memory(mut mem) => {
                    if !mem_ok(&mem) {
                        return None;
                    }
                    mem.size = size;
                    Operand::Memory(mem)
                }
            };
            Some(SseForm::VexCvtFromInt {
                double,
                bits,
                dst: destination,
                src1,
                src,
            })
        }
        Operation::VexCvtToInt {
            double,
            wide,
            truncate,
            destination,
            source,
        } => {
            if let Sse3Source::Memory(mem) = source
                && !mem_ok(&mem)
            {
                return None;
            }
            Some(SseForm::VexCvtToInt {
                double,
                truncate,
                dst: RegisterView::low(
                    Register::from_encoding(destination)?,
                    if wide {
                        OperandSize::Qword
                    } else {
                        OperandSize::Dword
                    },
                ),
                src: source,
            })
        }
        Operation::VexZeroUpper { all } => Some(SseForm::VexZeroUpper { all }),
        Operation::VexShiftImm {
            kind,
            bits,
            destination,
            source,
            immediate,
        } => {
            if let Sse3Source::Memory(mem) = source
                && !mem_ok(&mem)
            {
                return None;
            }
            use od_isa::long_decode::VexShiftImmKind as SK;
            let kind = match kind {
                SK::Psllw => XmmShift::Left { bits: 16 },
                SK::Pslld => XmmShift::Left { bits: 32 },
                SK::Psllq => XmmShift::Left { bits: 64 },
                SK::Psrlw => XmmShift::Right { bits: 16 },
                SK::Psrld => XmmShift::Right { bits: 32 },
                SK::Psrlq => XmmShift::Right { bits: 64 },
                SK::Psraw => XmmShift::Arith { bits: 16 },
                SK::Psrad => XmmShift::Arith { bits: 32 },
                SK::Psrldq => XmmShift::RightBytes,
                SK::Pslldq => XmmShift::LeftBytes,
            };
            Some(SseForm::VexShiftImm {
                kind,
                bits,
                dst: destination,
                src: source,
                count: immediate,
            })
        }
        Operation::VexCross {
            kind,
            bits,
            destination,
            source,
            ..
        } if matches!(
            kind,
            od_isa::long_decode::VexCrossKind::Pabsb
                | od_isa::long_decode::VexCrossKind::Pabsw
                | od_isa::long_decode::VexCrossKind::Pabsd
        ) =>
        {
            if let Sse3Source::Memory(mem) = source
                && !mem_ok(&mem)
            {
                return None;
            }
            let kind = match kind {
                od_isa::long_decode::VexCrossKind::Pabsb => Ssse3IntKind::Pabsb,
                od_isa::long_decode::VexCrossKind::Pabsw => Ssse3IntKind::Pabsw,
                _ => Ssse3IntKind::Pabsd,
            };
            Some(SseForm::VexPabs {
                kind,
                bits,
                dst: destination,
                src: source,
            })
        }
        Operation::VexCross {
            kind: od_isa::long_decode::VexCrossKind::Broadcastss,
            bits: 256,
            destination,
            source: Sse3Source::Memory(mem),
            ..
        } if mem_ok(&mem) => Some(SseForm::VexBroadcastss256 {
            dst: destination,
            mem,
        }),
        Operation::VexCross {
            kind: od_isa::long_decode::VexCrossKind::Broadcastq,
            bits,
            destination,
            source,
            ..
        } => {
            // The memory operand is the m64 element alone (the general step reads
            // exactly one qword); FS/GS-relative addressing stays general like
            // every other template (`mem_ok`).
            if let Sse3Source::Memory(mem) = source
                && !mem_ok(&mem)
            {
                return None;
            }
            Some(SseForm::VexBroadcastq {
                bits,
                dst: destination,
                src: source,
            })
        }
        Operation::VexLogicPermute {
            kind,
            bits,
            destination,
            src1,
            source,
            immediate,
        } => {
            if let Sse3Source::Memory(mem) = source
                && !mem_ok(&mem)
            {
                return None;
            }
            // The bitwise VEX forms run through the `VexVector` NEON lanes like the
            // integer logic forms; the shuffles/unpacks through the GP lane picks.
            let op = match kind {
                SseLogicPermuteKind::And => Some(VecKind::And),
                SseLogicPermuteKind::Andn => Some(VecKind::Andn),
                SseLogicPermuteKind::Or => Some(VecKind::Or),
                SseLogicPermuteKind::Xor => Some(VecKind::Xor),
                _ => None,
            };
            if let Some(op) = op {
                return Some(SseForm::VexVector {
                    op,
                    bits,
                    dst: destination,
                    src1,
                    src: source,
                });
            }
            Some(SseForm::ShuffleFp {
                kind,
                bits,
                vex: true,
                dst: destination,
                src1,
                src: source,
                immediate,
            })
        }
        Operation::VexSse2Int {
            kind,
            bits,
            destination,
            src1,
            source,
            immediate,
        } => {
            if let Sse3Source::Memory(mem) = source
                && !mem_ok(&mem)
            {
                return None;
            }
            if let Some(op) = vec_kind(kind) {
                return Some(SseForm::VexVector {
                    op,
                    bits,
                    dst: destination,
                    src1,
                    src: source,
                });
            }
            match kind {
                // VMOVD/VMOVQ transfers (128-bit only, decoder-enforced): the
                // ModRM.reg field (`destination`) is the XMM side, the r/m operand
                // (`source`) is the general-register or memory side.
                Sse2IntKind::MovqToGeneral | Sse2IntKind::MovdStore => {
                    if bits == 256 {
                        return None;
                    }
                    let dword = kind == Sse2IntKind::MovdStore;
                    match source {
                        Sse3Source::Register(encoding) => Some(SseForm::VexToGpr {
                            src: destination,
                            dst: Register::from_encoding(encoding)?,
                            dword,
                        }),
                        Sse3Source::Memory(mem) => Some(SseForm::VexStorePart {
                            xmm: destination,
                            mem,
                            bytes: if dword { 4 } else { 8 },
                        }),
                    }
                }
                Sse2IntKind::MovqLoad => {
                    if bits == 256 {
                        return None;
                    }
                    Some(SseForm::VexMovqLoad {
                        dst: destination,
                        src: source,
                    })
                }
                Sse2IntKind::MovdLoad | Sse2IntKind::MovqFromGeneral => {
                    if bits == 256 {
                        return None;
                    }
                    let size = if kind == Sse2IntKind::MovdLoad {
                        OperandSize::Dword
                    } else {
                        OperandSize::Qword
                    };
                    let src = match source {
                        Sse3Source::Register(encoding) => Operand::Register(RegisterView::low(
                            Register::from_encoding(encoding)?,
                            size,
                        )),
                        Sse3Source::Memory(mut mem) => {
                            mem.size = size;
                            Operand::Memory(mem)
                        }
                    };
                    Some(SseForm::VexFromGpr {
                        dst: destination,
                        src,
                        bytes: size.bytes() as u32,
                    })
                }
                Sse2IntKind::Packsswb | Sse2IntKind::Packuswb | Sse2IntKind::Packssdw => {
                    // The 256-bit PACK layout is cross-lane (stays general).
                    if bits == 256 {
                        return None;
                    }
                    let kind = match kind {
                        Sse2IntKind::Packsswb => PackKind::Sswb,
                        Sse2IntKind::Packuswb => PackKind::Uswb,
                        _ => PackKind::Ssdw,
                    };
                    Some(SseForm::VexPack {
                        kind,
                        dst: destination,
                        src1,
                        src: source,
                    })
                }
                Sse2IntKind::Pshufd => Some(SseForm::VexPshufd {
                    dst: destination,
                    src: source,
                    control: immediate,
                    bits,
                }),
                Sse2IntKind::Pshuflw | Sse2IntKind::Pshufhw => Some(SseForm::VexShuffleWords {
                    dst: destination,
                    src: source,
                    control: immediate,
                    high: kind == Sse2IntKind::Pshufhw,
                    bits,
                }),
                Sse2IntKind::Pmulhw
                | Sse2IntKind::Pmulhuw
                | Sse2IntKind::Pmaddwd
                | Sse2IntKind::Pmuludq
                | Sse2IntKind::Psadbw => {
                    let kind = match kind {
                        Sse2IntKind::Pmulhw => Sse2ScalarKind::MulHw,
                        Sse2IntKind::Pmulhuw => Sse2ScalarKind::MulHuw,
                        Sse2IntKind::Pmaddwd => Sse2ScalarKind::Maddwd,
                        Sse2IntKind::Pmuludq => Sse2ScalarKind::MulUdq,
                        _ => Sse2ScalarKind::Psadbw,
                    };
                    Some(SseForm::VexSse2Scalar {
                        kind,
                        bits,
                        dst: destination,
                        src1,
                        src: source,
                    })
                }
                _ => match sse2_shift_dir_elem(kind) {
                    Some((dir, elem)) => Some(SseForm::VexShiftCount {
                        dir,
                        elem,
                        bits,
                        dst: destination,
                        src1,
                        src: source,
                    }),
                    None => None,
                },
            }
        }
        // The SSE floating-point ADD/SUB/MUL/DIV/MIN/MAX/SQRT: one NEON instruction when MXCSR is
        // admitted and the operands and result cannot raise an exception whose x86 response
        // differs from the host's (the emitter's checks). Other DIV and SSE3 forms stay general.
        Operation::MulsdMemory {
            destination,
            source,
        } if mem_ok(&source) => Some(SseForm::FpArith {
            kind: SseFpArithKind::Mul,
            shape: SseFpShape::Scalar64,
            dst: destination,
            src: Sse3Source::Memory(source),
        }),
        Operation::SseFpArith {
            kind,
            shape,
            destination,
            source,
        } if matches!(
            kind,
            SseFpArithKind::Add
                | SseFpArithKind::Sub
                | SseFpArithKind::Mul
                | SseFpArithKind::Min
                | SseFpArithKind::Max
                | SseFpArithKind::Sqrt
        ) =>
        {
            if let Sse3Source::Memory(mem) = source
                && !mem_ok(&mem)
            {
                return None;
            }
            Some(SseForm::FpArith {
                kind,
                shape,
                dst: destination,
                src: source,
            })
        }
        // TURBO_NEON_DIRECT N6: PCLMULQDQ (legacy, 128-bit).
        Operation::Pclmulqdq {
            dst,
            src,
            immediate,
        } => {
            if let Sse3Source::Memory(mem) = src
                && !mem_ok(&mem)
            {
                return None;
            }
            Some(SseForm::Pclmul {
                dst,
                src,
                immediate,
            })
        }
        // TURBO_NEON_DIRECT N4: AES rounds (KEYGENASSIST has no NEON lowering).
        Operation::Aes {
            kind,
            bits,
            vex,
            destination,
            src1,
            source,
            immediate,
        } if kind != od_isa::long_decode::AesKind::Keygenassist => {
            if let Sse3Source::Memory(mem) = source
                && !mem_ok(&mem)
            {
                return None;
            }
            Some(SseForm::Aes {
                kind,
                bits,
                vex,
                dst: destination,
                src1,
                src: source,
                immediate,
            })
        }
        // TURBO_NEON_DIRECT N7: VPDPBUSD (VEX form only).
        Operation::Vpdpbusd {
            bits,
            destination,
            src1,
            source,
        } => {
            if let Sse3Source::Memory(mem) = source
                && !mem_ok(&mem)
            {
                return None;
            }
            Some(SseForm::Vnni {
                bits,
                dst: destination,
                src1,
                src: source,
            })
        }
        // TURBO_NEON_DIRECT N5: SHA-NI forms (legacy only).
        Operation::Sha {
            kind,
            destination,
            source,
            immediate,
        } => {
            if let Sse3Source::Memory(mem) = source
                && !mem_ok(&mem)
            {
                return None;
            }
            Some(SseForm::Sha {
                kind,
                dst: destination,
                src: source,
                immediate,
            })
        }
        // TURBO_EVEX E2: unmasked, non-broadcast EVEX forms get templates;
        // masked or broadcast forms stay on the general step.
        Operation::Evex {
            kind,
            bits,
            destination,
            src1,
            source,
            immediate,
            writemask,
            broadcast,
            ..
        } if writemask == 0 && !broadcast && kind != od_isa::long_decode::EvexKind::Vpdpwssds => {
            if let Sse3Source::Memory(mem) = source
                && !mem_ok(&mem)
            {
                return None;
            }
            Some(SseForm::Evex {
                kind,
                bits,
                evex_encoding: insn.vex.is_none(),
                dst: destination,
                src1,
                src: source,
                immediate,
            })
        }
        // TURBO_NEON_DIRECT N3: F16C conversions (legacy and VEX).
        Operation::F16c {
            to_half,
            wide,
            vex,
            destination,
            source,
            immediate,
        } => {
            if to_half && matches!(source, Sse3Source::Memory(_)) {
                return None;
            }
            if let Sse3Source::Memory(mem) = source
                && !mem_ok(&mem)
            {
                return None;
            }
            Some(SseForm::F16c {
                to_half,
                wide,
                vex,
                dst: destination,
                src: source,
                immediate,
            })
        }
        // CMPPS/CMPPD/CMPSS/CMPSD (the reserved imm8 bits 7:3 stay general: the executor
        // refuses them) and the XMM conversions of S2: the same NEON admission as FpArith.
        Operation::SseFpMisc {
            kind: SseFpMiscKind::Cmp,
            shape,
            destination,
            source,
            immediate,
        } if immediate < 8 => {
            if let Sse3Source::Memory(mem) = source
                && !mem_ok(&mem)
            {
                return None;
            }
            Some(SseForm::FpCmp {
                shape,
                predicate: immediate,
                dst: destination,
                src: source,
            })
        }
        Operation::SseFpMisc {
            kind,
            destination,
            source,
            ..
        } if matches!(
            kind,
            SseFpMiscKind::Cvtps2pd
                | SseFpMiscKind::Cvtpd2ps
                | SseFpMiscKind::Cvtss2sd
                | SseFpMiscKind::Cvtsd2ss
                | SseFpMiscKind::Cvtdq2ps
                | SseFpMiscKind::Cvtps2dq
                | SseFpMiscKind::Cvttps2dq
                // TURBO_SSE S2b: the mixed conversions.
                | SseFpMiscKind::Cvtdq2pd
                | SseFpMiscKind::Cvtpd2dq
                | SseFpMiscKind::Cvttpd2dq
        ) =>
        {
            if let Sse3Source::Memory(mem) = source
                && !mem_ok(&mem)
            {
                return None;
            }
            Some(SseForm::FpCvt {
                kind,
                dst: destination,
                src: source,
            })
        }
        // TURBO_SSE S2b: COMISS/COMISD/UCOMISS/UCOMISD (the general decoder's forms; the
        // narrow register form is admitted above, the narrow `[rax]` forms here).
        Operation::SseFpMisc {
            kind: SseFpMiscKind::Comi,
            shape,
            destination,
            source,
            ..
        }
        | Operation::SseFpMisc {
            kind: SseFpMiscKind::Ucomi,
            shape,
            destination,
            source,
            ..
        } => {
            let double = match shape {
                SseFpShape::Scalar32 => false,
                SseFpShape::Scalar64 => true,
                _ => return None,
            };
            if let Sse3Source::Memory(mem) = source
                && !mem_ok(&mem)
            {
                return None;
            }
            Some(SseForm::FpComi {
                ordered: matches!(
                    insn.operation,
                    Operation::SseFpMisc {
                        kind: SseFpMiscKind::Comi,
                        ..
                    }
                ),
                double,
                dst: destination,
                src: source,
            })
        }
        Operation::ComissMemoryRax => Some(SseForm::FpComi {
            ordered: true,
            double: false,
            dst: 0,
            src: Sse3Source::Memory(rax_memory(OperandSize::Dword)),
        }),
        Operation::UcomissMemoryRax => Some(SseForm::FpComi {
            ordered: false,
            double: false,
            dst: 0,
            src: Sse3Source::Memory(rax_memory(OperandSize::Dword)),
        }),
        Operation::ComisdMemoryRax => Some(SseForm::FpComi {
            ordered: true,
            double: true,
            dst: 0,
            src: Sse3Source::Memory(rax_memory(OperandSize::Qword)),
        }),
        Operation::UcomisdMemoryRax => Some(SseForm::FpComi {
            ordered: false,
            double: true,
            dst: 0,
            src: Sse3Source::Memory(rax_memory(OperandSize::Qword)),
        }),
        // TURBO_SSE S2b: RCPPS/RCPSS/RSQRTPS/RSQRTSS (general forms and the narrow `[rax]`).
        Operation::SseFpMisc {
            kind,
            shape,
            destination,
            source,
            ..
        } if matches!(kind, SseFpMiscKind::Rcp | SseFpMiscKind::Rsqrt) => {
            let scalar = match shape {
                SseFpShape::Packed32 => false,
                SseFpShape::Scalar32 => true,
                _ => return None,
            };
            if let Sse3Source::Memory(mem) = source
                && !mem_ok(&mem)
            {
                return None;
            }
            Some(SseForm::FpApprox {
                rsqrt: kind == SseFpMiscKind::Rsqrt,
                scalar,
                dst: destination,
                src: source,
            })
        }
        Operation::RcppsMemoryRax => Some(SseForm::FpApprox {
            rsqrt: false,
            scalar: false,
            dst: 0,
            src: Sse3Source::Memory(rax_memory(OperandSize::Qword)),
        }),
        Operation::RcpssMemoryRax => Some(SseForm::FpApprox {
            rsqrt: false,
            scalar: true,
            dst: 0,
            src: Sse3Source::Memory(rax_memory(OperandSize::Dword)),
        }),
        Operation::RsqrtpsMemoryRax => Some(SseForm::FpApprox {
            rsqrt: true,
            scalar: false,
            dst: 0,
            src: Sse3Source::Memory(rax_memory(OperandSize::Qword)),
        }),
        Operation::RsqrtssMemoryRax => Some(SseForm::FpApprox {
            rsqrt: true,
            scalar: true,
            dst: 0,
            src: Sse3Source::Memory(rax_memory(OperandSize::Dword)),
        }),
        // TURBO_SSE S2b: the narrow mixed conversions with an `[rax]` source (the register
        // forms ride `narrow_sse_cvt`, the general ones the `FpCvt` arm above).
        Operation::Cvtdq2pdMemoryRax => Some(SseForm::FpCvt {
            kind: SseFpMiscKind::Cvtdq2pd,
            dst: 0,
            src: Sse3Source::Memory(rax_memory(OperandSize::Qword)),
        }),
        Operation::Cvtpd2dqMemoryRax => Some(SseForm::FpCvt {
            kind: SseFpMiscKind::Cvtpd2dq,
            dst: 0,
            src: Sse3Source::Memory(rax_memory(OperandSize::Qword)),
        }),
        Operation::Cvttpd2dqMemoryRax => Some(SseForm::FpCvt {
            kind: SseFpMiscKind::Cvttpd2dq,
            dst: 0,
            src: Sse3Source::Memory(rax_memory(OperandSize::Qword)),
        }),
        // TURBO_SSE S2b: the general GP conversions (the narrow ones ride
        // `narrow_sse_int_cvt` above).
        Operation::SseCvtFromInt {
            double,
            destination,
            source,
        } => {
            if let Operand::Memory(mem) = source
                && !mem_ok(&mem)
            {
                return None;
            }
            Some(SseForm::CvtFromInt {
                double,
                dst: destination,
                src: source,
            })
        }
        Operation::SseCvtToInt {
            double,
            truncate,
            dst,
            source,
        } => {
            if let Sse3Source::Memory(mem) = source
                && !mem_ok(&mem)
            {
                return None;
            }
            Some(SseForm::CvtToInt {
                double,
                truncate,
                dst,
                src: source,
            })
        }
        // PHADDD XMM register pairs are wrapping adjacent dword sums, destination first.
        Operation::Ssse3Int {
            kind: Ssse3IntKind::Phaddd,
            destination,
            source: Sse3Source::Register(source),
            ..
        } => Some(SseForm::Vector {
            op: VecKind::Op(a64::VecOp::Addp, 2),
            dst: destination,
            src: Sse3Source::Register(source),
        }),
        // SSSE3 PSHUFB (the kernel's hottest general-step form in the Geekbench profile): one
        // TBL after masking the index bytes (see the emitter). Other SSSE3 forms except the
        // register PHADDD case above stay general.
        Operation::Ssse3Int {
            kind: Ssse3IntKind::Pshufb,
            destination,
            source,
            ..
        } => {
            if let Sse3Source::Memory(mem) = source
                && !mem_ok(&mem)
            {
                return None;
            }
            Some(SseForm::Pshufb {
                dst: destination,
                src: source,
            })
        }
        // The register forms of the saturating narrows and the memory form of PINSRW come from
        // the narrow profile decoder; the general forms are in `sse2_int_form`.
        Operation::PacksswbRegister {
            destination,
            source,
        } => Some(SseForm::Pack {
            kind: PackKind::Sswb,
            dst: destination,
            src: Sse3Source::Register(source),
        }),
        Operation::PackuswbRegister {
            destination,
            source,
        } => Some(SseForm::Pack {
            kind: PackKind::Uswb,
            dst: destination,
            src: Sse3Source::Register(source),
        }),
        Operation::PackssdwRegister {
            destination,
            source,
        } => Some(SseForm::Pack {
            kind: PackKind::Ssdw,
            dst: destination,
            src: Sse3Source::Register(source),
        }),
        Operation::PinsrwMemory {
            destination,
            source,
            control,
        } if mem_ok(&source) => Some(SseForm::Pinsrw {
            dst: destination,
            src: Operand::Memory(source),
            lane: control & 7,
            bytes: 2,
        }),
        Operation::Sse2Int {
            kind,
            xmm,
            operand,
            immediate,
        } => sse2_int_form(kind, xmm, operand, immediate),
        Operation::MovlpdLoadMemory {
            destination,
            source,
        } => load_part(destination, source, 8, false, false),
        Operation::MovhpdLoadMemory {
            destination,
            source,
        }
        | Operation::MovhpsLoadMemory {
            destination,
            source,
        } => load_part(destination, source, 8, true, false),
        Operation::MovsdLoadMemory {
            destination,
            source,
        } => load_part(destination, source, 8, false, true),
        Operation::MovssLoadMemory {
            destination,
            source,
        } => load_part(destination, source, 4, false, true),
        Operation::MovsdStoreMemory {
            destination,
            source,
        }
        | Operation::MovqFromXmm {
            destination,
            source,
        } => store_part(source, destination, 8, false),
        Operation::MovssStoreMemory {
            destination,
            source,
        } => store_part(source, destination, 4, false),
        Operation::MovsdRegister {
            destination,
            source,
        }
        | Operation::MovsdStoreRegister {
            destination,
            source,
        } => Some(SseForm::LowMove {
            dst: destination,
            src: source,
            bytes: 8,
            zero_rest: false,
        }),
        Operation::MovssRegister {
            destination,
            source,
        } => Some(SseForm::LowMove {
            dst: destination,
            src: source,
            bytes: 4,
            zero_rest: false,
        }),
        // S7-32 J1a: the shifts by an immediate (the general core of the set, `sse_cpl0_form`).
        Operation::PsllwImmediateRegister { destination, count } => {
            shift_imm(XmmShift::Left { bits: 16 }, destination, count)
        }
        Operation::PslldImmediateRegister { destination, count } => {
            shift_imm(XmmShift::Left { bits: 32 }, destination, count)
        }
        Operation::PsllqImmediateRegister { destination, count } => {
            shift_imm(XmmShift::Left { bits: 64 }, destination, count)
        }
        Operation::PsrlwImmediateRegister { destination, count } => {
            shift_imm(XmmShift::Right { bits: 16 }, destination, count)
        }
        Operation::PsrldImmediateRegister { destination, count } => {
            shift_imm(XmmShift::Right { bits: 32 }, destination, count)
        }
        Operation::PsrlqImmediateRegister { destination, count } => {
            shift_imm(XmmShift::Right { bits: 64 }, destination, count)
        }
        Operation::PsrawImmediateRegister { destination, count } => {
            shift_imm(XmmShift::Arith { bits: 16 }, destination, count)
        }
        Operation::PsradImmediateRegister { destination, count } => {
            shift_imm(XmmShift::Arith { bits: 32 }, destination, count)
        }
        Operation::PslldqImmediateRegister { destination, count } => {
            shift_imm(XmmShift::LeftBytes, destination, count)
        }
        Operation::PsrldqImmediateRegister { destination, count } => {
            shift_imm(XmmShift::RightBytes, destination, count)
        }
        // S7-32 J1a: MOVNTDQA xmm, m128 (SDM Vol. 2B "MOVNTDQA": a 16-byte aligned load, `#GP(0)`
        // otherwise; the hint has no effect here): `step_sse41` checks the same gate (CR0.EM,
        // CR4.OSFXSR, then CR0.TS) on a state whose CR0/CR4 are known, which a turbo run needs.
        Operation::Sse41 {
            kind: Sse41Kind::Movntdqa,
            xmm,
            operand: Sse41Operand::Memory(memory),
            ..
        } => mem128(false, true, xmm, memory),
        Operation::Sse41 {
            kind: Sse41Kind::Pcmpistri,
            xmm,
            operand: Sse41Operand::Xmm(src),
            immediate,
        } => Some(SseForm::Pcmpistri {
            xmm,
            src,
            immediate,
        }),
        // REG-PIN stage 9: the memory form (16 bytes, no alignment requirement; the general
        // step's `step_sse41` reads it as one 16-byte operand).
        Operation::Sse41 {
            kind: Sse41Kind::Pcmpistri,
            xmm,
            operand: Sse41Operand::Memory(memory),
            immediate,
        } if mem_ok(&memory) => Some(SseForm::PcmpistriMemory {
            xmm,
            mem: memory,
            immediate,
        }),
        // TURBO_SSE S5: the SSE4.1/SSE4.2 forms with a template (`sse41_form`); MOVNTDQA and
        // PCMPISTRI keep the arms above.
        Operation::Sse41 {
            kind,
            xmm,
            operand,
            immediate,
        } => sse41_form(
            kind,
            xmm,
            operand,
            immediate,
            insn.prefixes.rex.is_some_and(|rex| rex & 8 != 0),
        ),
        Operation::Sse41Fp {
            kind,
            xmm,
            operand,
            immediate,
        } => sse41fp_form(kind, xmm, operand, immediate),
        // TURBO_SSE S4: MASKMOVDQU (implicit [rdi] store through the helper) and the MMX
        // forms (MM registers are the x87 register file's low quadwords).
        Operation::Sse2Maskmov { data, mask, memory } if mem_ok(&memory) => {
            Some(SseForm::Maskmovdqu {
                data,
                mask,
                mem: memory,
            })
        }
        Operation::Sse2MmxMove { to_xmm, xmm, mm } => Some(SseForm::MmxMoveXmm { to_xmm, xmm, mm }),
        Operation::Emms => Some(SseForm::Emms),
        Operation::MmxInt {
            kind,
            destination,
            source,
            immediate,
        } => mmx_int_form(kind, destination, source, immediate),
        Operation::MmxSse2Int {
            kind,
            destination,
            source,
        } => Some(SseForm::MmxVec {
            op: vec_kind(kind)?,
            dst: destination,
            src: mmx_source41(source)?,
        }),
        Operation::MmxSsse3 {
            kind,
            destination,
            source,
            immediate,
        } => Some(SseForm::MmxSsScalar {
            kind,
            dst: destination,
            src: mmx_source41(source)?,
            immediate,
        }),
        Operation::MmxShiftImmediate {
            kind,
            destination,
            immediate,
        } => {
            let (dir, elem) = mmx_shift_dir_elem(kind)?;
            Some(SseForm::MmxShiftImm {
                dir,
                elem,
                dst: destination,
                count: immediate,
            })
        }
        Operation::MmxPinsrw {
            destination,
            source,
            immediate,
        } => {
            let src = match source {
                Operand::Memory(mut mem) if mem_ok(&mem) => {
                    mem.size = OperandSize::Word;
                    Operand::Memory(mem)
                }
                Operand::Register(view) => Operand::Register(view),
                _ => return None,
            };
            Some(SseForm::MmxPinsrw {
                dst: destination,
                src,
                lane: immediate & 3,
            })
        }
        Operation::MmxPmovmskb {
            destination,
            source,
        } => Some(SseForm::MmxPmovmskb {
            dst: Register::from_encoding(destination)?,
            src: source,
        }),
        Operation::MmxMovd {
            to_mmx,
            mmx,
            operand,
        } => {
            let bytes = match operand {
                Operand::Register(view) => size_bytes(view.size()),
                Operand::Memory(mem) if mem_ok(&mem) => size_bytes(mem.size),
                _ => return None,
            };
            Some(SseForm::MmxMove {
                to_mmx,
                mmx,
                operand,
                bytes,
            })
        }
        Operation::MmxMovq { to_mmx, mmx, other } => Some(SseForm::MmxCopy {
            to_mmx,
            mmx,
            other: mmx_source41(other)?,
        }),
        _ => None,
    }
}

/// TURBO_SSE S4: the MMX source of a form, as the templates load it (an MM register's low
/// quadword from the x87 cell, or a 64-bit memory operand).
fn mmx_source41(source: Sse3Source) -> Option<MmxSource> {
    match source {
        Sse3Source::Register(reg) => Some(MmxSource::Reg(reg)),
        Sse3Source::Memory(mem) if mem_ok(&mem) => Some(MmxSource::Mem(mem)),
        _ => None,
    }
}

/// TURBO_SSE S4: the template of a binary MMX form (`Operation::MmxInt`).
fn mmx_int_form(kind: MmxIntKind, dst: u8, source: Sse3Source, immediate: u8) -> Option<SseForm> {
    use MmxIntKind as K;
    let src = mmx_source41(source)?;
    Some(match kind {
        K::Psllw | K::Pslld | K::Psllq | K::Psrlw | K::Psrld | K::Psrlq | K::Psraw | K::Psrad => {
            let (dir, elem) = mmx_shift_dir_elem(kind)?;
            SseForm::MmxShiftCount {
                dir,
                elem,
                dst,
                src,
            }
        }
        K::Pshufw => SseForm::MmxPshufw {
            dst,
            src,
            control: immediate,
        },
        K::Packsswb => SseForm::MmxPack {
            kind: PackKind::Sswb,
            dst,
            src,
        },
        K::Packuswb => SseForm::MmxPack {
            kind: PackKind::Uswb,
            dst,
            src,
        },
        K::Packssdw => SseForm::MmxPack {
            kind: PackKind::Ssdw,
            dst,
            src,
        },
        K::Pmaddwd => SseForm::MmxMaddwd { dst, src },
        K::Pmulhw => SseForm::MmxMulHw { dst, src },
        _ => SseForm::MmxVec {
            op: vec_kind_mm(kind)?,
            dst,
            src,
        },
    })
}

/// TURBO_SSE S5: the operand size of a lane of `bytes` bytes (1, 2, 4 or 8).
fn lane_size(bytes: u32) -> OperandSize {
    match bytes {
        1 => OperandSize::Byte,
        2 => OperandSize::Word,
        4 => OperandSize::Dword,
        _ => OperandSize::Qword,
    }
}

/// TURBO_SSE S5: the full-width (XMM or m128) source of an SSE4.1 form, as the templates
/// address it (a memory source the templates load through `m128_source`).
fn source41(operand: Sse41Operand) -> Option<Sse3Source> {
    match operand {
        Sse41Operand::Xmm(src) => Some(Sse3Source::Register(src)),
        Sse41Operand::Memory(mem) if mem_ok(&mem) => Some(Sse3Source::Memory(mem)),
        _ => None,
    }
}

/// TURBO_SSE S5: the destination of a PEXTR*/EXTRACTPS form (a general register, zero-extended,
/// or memory).
fn extract_dest41(operand: Sse41Operand) -> Option<ExtractDest> {
    match operand {
        Sse41Operand::Gpr(encoding) => Register::from_encoding(encoding).map(ExtractDest::Gpr),
        Sse41Operand::Memory(mem) if mem_ok(&mem) => Some(ExtractDest::Mem(mem)),
        _ => None,
    }
}

/// TURBO_SSE S5: the template of an integer SSE4.1/SSE4.2 form (`Operation::Sse41` forms other
/// than MOVNTDQA and PCMPISTRI, which keep their own arms in `sse_form`). `rex_w` is the REX.W
/// bit (the explicit lengths of PCMPESTR*).
fn sse41_form(
    kind: Sse41Kind,
    xmm: u8,
    operand: Sse41Operand,
    immediate: u8,
    rex_w: bool,
) -> Option<SseForm> {
    use Sse41Kind as K;
    if let Some(op) = vec_kind41(kind) {
        return Some(SseForm::Vector {
            op,
            dst: xmm,
            src: source41(operand)?,
        });
    }
    if let Some((from, to, signed)) = widen41(kind) {
        return match operand {
            Sse41Operand::Xmm(_) => Some(SseForm::Widen {
                signed,
                from,
                to,
                dst: xmm,
                src: operand,
            }),
            Sse41Operand::Memory(mem) if mem_ok(&mem) => Some(SseForm::Widen {
                signed,
                from,
                to,
                dst: xmm,
                src: operand,
            }),
            _ => None,
        };
    }
    match kind {
        K::Ptest => Some(SseForm::Ptest {
            dst: xmm,
            src: source41(operand)?,
        }),
        K::Phminposuw => Some(SseForm::Phminposuw {
            dst: xmm,
            src: source41(operand)?,
        }),
        K::Mpsadbw => Some(SseForm::Mpsadbw {
            dst: xmm,
            src: source41(operand)?,
            immediate,
        }),
        K::Pcmpistrm | K::Pcmpestri | K::Pcmpestrm => {
            let kind = match kind {
                K::Pcmpistrm => 0,
                K::Pcmpestri => 1,
                _ => 2,
            };
            Some(SseForm::PcmpStrx {
                kind,
                xmm,
                src: source41(operand)?,
                immediate,
                rex_w,
            })
        }
        K::Pmuldq => Some(SseForm::Pmuldq {
            dst: xmm,
            src: source41(operand)?,
        }),
        K::Packusdw => Some(SseForm::Pack {
            kind: PackKind::Usdw,
            dst: xmm,
            src: source41(operand)?,
        }),
        K::Pblendw => Some(SseForm::BlendImm {
            elem: 2,
            dst: xmm,
            src: source41(operand)?,
            immediate,
        }),
        K::Pblendvb => Some(SseForm::Blendv {
            elem: 1,
            dst: xmm,
            src: source41(operand)?,
        }),
        K::Pextrb | K::Pextrw | K::Pextrd | K::Pextrq => {
            let bytes = kind.memory_bytes() as u32;
            Some(SseForm::ExtractLane {
                bytes,
                lane: immediate % (16 / bytes as u8),
                src: xmm,
                dst: extract_dest41(operand)?,
            })
        }
        K::Pinsrb | K::Pinsrd | K::Pinsrq => {
            let bytes = kind.memory_bytes() as u32;
            let src = match operand {
                Sse41Operand::Gpr(encoding) => Operand::Register(RegisterView::low(
                    Register::from_encoding(encoding)?,
                    lane_size(bytes),
                )),
                Sse41Operand::Memory(mut mem) if mem_ok(&mem) => {
                    mem.size = lane_size(bytes);
                    Operand::Memory(mem)
                }
                _ => return None,
            };
            Some(SseForm::Pinsrw {
                dst: xmm,
                src,
                lane: immediate % (16 / bytes as u8),
                bytes,
            })
        }
        _ => None,
    }
}

/// TURBO_SSE S5: the template of a floating-point SSE4.1 form. BLENDP*/BLENDVP*, INSERTPS and
/// EXTRACTPS only move bits (no MXCSR, no SIMD exception: the template needs no FP gate);
/// ROUND* and DPPS/DPPD read MXCSR and can raise `#XM`, so they stay with the general step.
fn sse41fp_form(
    kind: Sse41FpKind,
    xmm: u8,
    operand: Sse41Operand,
    immediate: u8,
) -> Option<SseForm> {
    use Sse41FpKind as K;
    match kind {
        K::Blendps => Some(SseForm::BlendImm {
            elem: 4,
            dst: xmm,
            src: source41(operand)?,
            immediate,
        }),
        K::Blendpd => Some(SseForm::BlendImm {
            elem: 8,
            dst: xmm,
            src: source41(operand)?,
            immediate,
        }),
        K::Blendvps => Some(SseForm::Blendv {
            elem: 4,
            dst: xmm,
            src: source41(operand)?,
        }),
        K::Blendvpd => Some(SseForm::Blendv {
            elem: 8,
            dst: xmm,
            src: source41(operand)?,
        }),
        K::Extractps => Some(SseForm::ExtractLane {
            bytes: 4,
            lane: immediate & 3,
            src: xmm,
            dst: extract_dest41(operand)?,
        }),
        K::Insertps => match operand {
            Sse41Operand::Xmm(_) => Some(SseForm::Insertps {
                dst: xmm,
                src: operand,
                immediate,
            }),
            Sse41Operand::Memory(mem) if mem_ok(&mem) => Some(SseForm::Insertps {
                dst: xmm,
                src: operand,
                immediate,
            }),
            _ => None,
        },
        K::Roundps | K::Roundpd | K::Roundss | K::Roundsd => Some(SseForm::FpRound {
            shape: kind.shape().expect("a ROUND form has a shape"),
            dst: xmm,
            src: source41(operand)?,
            immediate,
        }),
        K::Dpps | K::Dppd => Some(SseForm::FpDot {
            double: kind == K::Dppd,
            dst: xmm,
            src: source41(operand)?,
            immediate,
        }),
    }
}

/// S7-32 J1a: [`SseForm::LoadPart`] of an operand the templates address.
fn load_part(
    xmm: u8,
    mem: MemoryOperand,
    bytes: u32,
    high: bool,
    zero_rest: bool,
) -> Option<SseForm> {
    mem_ok(&mem).then_some(SseForm::LoadPart {
        xmm,
        mem,
        bytes,
        high,
        zero_rest,
    })
}

/// S7-32 J1a: [`SseForm::StorePart`] of an operand the templates address.
fn store_part(xmm: u8, mem: MemoryOperand, bytes: u32, high: bool) -> Option<SseForm> {
    mem_ok(&mem).then_some(SseForm::StorePart {
        xmm,
        mem,
        bytes,
        high,
    })
}

fn shift_imm(kind: XmmShift, dst: u8, count: u8) -> Option<SseForm> {
    Some(SseForm::ShiftImm { kind, dst, count })
}

/// S7-32 J1a: the templates of the `Sse2Int` forms besides the non-temporal stores (the integer
/// SSE2 forms of `step_sse2_int`; `xmm` is the ModRM.reg XMM register, `operand` the other one):
/// the moves of halves, of the low quadword/dword into general registers and memory, MOVQ between
/// XMM registers and from m64, and the register forms of MOVDQA/MOVDQU. Every other kind has no
/// template (MOVD/MOVQ xmm, r/m decode as `MoveIntegerToXmm` for every encoding the decoder takes:
/// `FromInteger`).
fn sse2_int_form(
    kind: Sse2IntKind,
    xmm: u8,
    operand: Sse41Operand,
    immediate: u8,
) -> Option<SseForm> {
    let gpr = |encoding: u8| Register::from_encoding(encoding);
    // REG-PIN stage 4: the packed forms with a NEON operation (every one of them is packed: a
    // memory source is 16 bytes, aligned, `#GP(0)` otherwise, `Sse2IntKind::requires_alignment`).
    if let Some(op) = vec_kind(kind) {
        debug_assert!(kind.requires_alignment());
        return match operand {
            Sse41Operand::Xmm(src) => Some(SseForm::Vector {
                op,
                dst: xmm,
                src: Sse3Source::Register(src),
            }),
            Sse41Operand::Memory(mem) if mem_ok(&mem) => Some(SseForm::Vector {
                op,
                dst: xmm,
                src: Sse3Source::Memory(mem),
            }),
            _ => None,
        };
    }
    match (kind, operand) {
        // REG-PIN stage 4: PSHUFLW/PSHUFHW (register or aligned m128 source), PSHUFD of a register
        // and PEXTRW (register source only, the only form the decoder gives).
        (Sse2IntKind::Pshuflw | Sse2IntKind::Pshufhw, Sse41Operand::Xmm(src)) => {
            Some(SseForm::ShuffleWords {
                dst: xmm,
                src: Sse3Source::Register(src),
                control: immediate,
                high: kind == Sse2IntKind::Pshufhw,
            })
        }
        (Sse2IntKind::Pshuflw | Sse2IntKind::Pshufhw, Sse41Operand::Memory(mem))
            if mem_ok(&mem) =>
        {
            Some(SseForm::ShuffleWords {
                dst: xmm,
                src: Sse3Source::Memory(mem),
                control: immediate,
                high: kind == Sse2IntKind::Pshufhw,
            })
        }
        (Sse2IntKind::Pshufd, Sse41Operand::Xmm(src)) => Some(SseForm::Pshufd {
            dst: xmm,
            src,
            control: immediate,
        }),
        (Sse2IntKind::Pextrw, Sse41Operand::Gpr(encoding)) => Some(SseForm::ExtractLane {
            bytes: 2,
            lane: immediate & 7,
            src: xmm,
            dst: ExtractDest::Gpr(gpr(encoding)?),
        }),
        // TURBO_GEEKBENCH T5: the saturating narrows (packed aligned forms) and PINSRW.
        (Sse2IntKind::Packsswb | Sse2IntKind::Packuswb | Sse2IntKind::Packssdw, operand) => {
            let kind = match kind {
                Sse2IntKind::Packsswb => PackKind::Sswb,
                Sse2IntKind::Packuswb => PackKind::Uswb,
                _ => PackKind::Ssdw,
            };
            match operand {
                Sse41Operand::Xmm(src) => Some(SseForm::Pack {
                    kind,
                    dst: xmm,
                    src: Sse3Source::Register(src),
                }),
                Sse41Operand::Memory(mem) if mem_ok(&mem) => Some(SseForm::Pack {
                    kind,
                    dst: xmm,
                    src: Sse3Source::Memory(mem),
                }),
                _ => None,
            }
        }
        (Sse2IntKind::Pinsrw, Sse41Operand::Gpr(encoding)) => Some(SseForm::Pinsrw {
            dst: xmm,
            src: Operand::Register(RegisterView::low(gpr(encoding)?, OperandSize::Word)),
            lane: immediate & 7,
            bytes: 2,
        }),
        (Sse2IntKind::Pinsrw, Sse41Operand::Memory(mem)) if mem_ok(&mem) => {
            // The fallback decoder stamps this operand Qword; PINSRW reads m16, so the template
            // loads exactly the word (the profile form `PinsrwMemory` already stamps Word).
            let mut mem = mem;
            mem.size = OperandSize::Word;
            Some(SseForm::Pinsrw {
                dst: xmm,
                src: Operand::Memory(mem),
                lane: immediate & 7,
                bytes: 2,
            })
        }
        (Sse2IntKind::Movlhps, Sse41Operand::Xmm(src)) => Some(SseForm::Half {
            dst: xmm,
            dst_high: true,
            src,
            src_high: false,
        }),
        (Sse2IntKind::Movhlps, Sse41Operand::Xmm(src)) => Some(SseForm::Half {
            dst: xmm,
            dst_high: false,
            src,
            src_high: true,
        }),
        (Sse2IntKind::MovlLoad, Sse41Operand::Memory(mem)) => load_part(xmm, mem, 8, false, false),
        (Sse2IntKind::MovhLoad, Sse41Operand::Memory(mem)) => load_part(xmm, mem, 8, true, false),
        (Sse2IntKind::MovqLoad, Sse41Operand::Memory(mem)) => load_part(xmm, mem, 8, false, true),
        (Sse2IntKind::MovlStore, Sse41Operand::Memory(mem)) => store_part(xmm, mem, 8, false),
        (Sse2IntKind::MovhStore, Sse41Operand::Memory(mem)) => store_part(xmm, mem, 8, true),
        (Sse2IntKind::MovqStore | Sse2IntKind::MovqToGeneral, Sse41Operand::Memory(mem)) => {
            store_part(xmm, mem, 8, false)
        }
        (Sse2IntKind::MovdStore, Sse41Operand::Memory(mem)) => store_part(xmm, mem, 4, false),
        (Sse2IntKind::MovqToGeneral, Sse41Operand::Gpr(encoding)) => Some(SseForm::ToGpr {
            src: xmm,
            dst: gpr(encoding)?,
            dword: false,
        }),
        (Sse2IntKind::MovdStore, Sse41Operand::Gpr(encoding)) => Some(SseForm::ToGpr {
            src: xmm,
            dst: gpr(encoding)?,
            dword: true,
        }),
        // MOVQ xmm, xmm (`F3 0F 7E` and `66 0F D6`): the low quadword, the high one cleared.
        (Sse2IntKind::MovqLoad, Sse41Operand::Xmm(src)) => Some(SseForm::LowMove {
            dst: xmm,
            src,
            bytes: 8,
            zero_rest: true,
        }),
        (Sse2IntKind::MovqStore, Sse41Operand::Xmm(dst)) => Some(SseForm::LowMove {
            dst,
            src: xmm,
            bytes: 8,
            zero_rest: true,
        }),
        (Sse2IntKind::MovdqRegisterLoad, Sse41Operand::Xmm(src)) => {
            Some(SseForm::Copy { dst: xmm, src })
        }
        (Sse2IntKind::MovdqRegisterStore, Sse41Operand::Xmm(dst)) => {
            Some(SseForm::Copy { dst, src: xmm })
        }
        // TURBO_SSE S4: the packed forms without a one-instruction NEON form (scalar lane
        // templates) and the shifts by an XMM count (also packed, 16-byte aligned).
        (
            Sse2IntKind::Pmulhw
            | Sse2IntKind::Pmulhuw
            | Sse2IntKind::Pmaddwd
            | Sse2IntKind::Pmuludq
            | Sse2IntKind::Psadbw,
            operand,
        ) => {
            let kind = match kind {
                Sse2IntKind::Pmulhw => Sse2ScalarKind::MulHw,
                Sse2IntKind::Pmulhuw => Sse2ScalarKind::MulHuw,
                Sse2IntKind::Pmaddwd => Sse2ScalarKind::Maddwd,
                Sse2IntKind::Pmuludq => Sse2ScalarKind::MulUdq,
                _ => Sse2ScalarKind::Psadbw,
            };
            Some(SseForm::Sse2Scalar {
                kind,
                dst: xmm,
                src: source41(operand)?,
            })
        }
        (
            Sse2IntKind::Psllw
            | Sse2IntKind::Pslld
            | Sse2IntKind::Psllq
            | Sse2IntKind::Psrlw
            | Sse2IntKind::Psrld
            | Sse2IntKind::Psrlq
            | Sse2IntKind::Psraw
            | Sse2IntKind::Psrad,
            operand,
        ) => {
            let (dir, elem) = sse2_shift_dir_elem(kind)?;
            Some(SseForm::ShiftCount {
                dir,
                elem,
                dst: xmm,
                src: source41(operand)?,
            })
        }
        _ => None,
    }
}

/// The plan of `insn` for code of `mode` (ADR-0023 decision 7): every template at CPL0; at CPL3
/// (`User`, slice C5b) only those of class `Neutral` (`od_isa::cpl3_class`: the semantics do not
/// depend on the CPL, explicit accesses take the rights of the context, which are the rights of
/// the CPL3 translation context) — no template with a CPL0 rule (`CLI`, `STI`, `INVLPG`, `RDTSC`)
/// — and none of the REP strings the CPL3 entry runs one iteration per budget unit until slice
/// C2b (`od_isa::execute::cpl3_rep_string_form`, decision 3); none with CR0.AM and RFLAGS.AC
/// (`UserNoCode`: the templates do not check alignment).
fn plan_for(insn: &Instruction, mode: CodeMode, memory_order: super::MemoryOrder) -> Option<Plan> {
    let plan = match mode {
        CodeMode::Supervisor => plan(insn),
        CodeMode::User => plan(insn).filter(|_| {
            od_isa::cpl3_class(&insn.operation) == od_isa::Cpl3Class::Neutral
                // TURBO_GEEKBENCH T8: SYSCALL is `CplSpecific` (its executor carries the CPL
                // rules the helper runs through the same transition); the FXSAVE/XSAVE family
                // is Neutral and already in. Every other non-Neutral form stays out.
                || matches!(insn.operation, Operation::Syscall)
        }),
        CodeMode::UserNoCode => None,
        CodeMode::Compatibility32 => match insn.operation {
            // Far CALL/RET/IRETD (T10): through `privileged_helper` like the privileged
            // family (the template ends the block at its boundary either way).
            Operation::Compat32(op) if compat_far_form(&op) => Some(Plan {
                role: Role::Straight,
                reads: 0,
                writes: 0,
                can_exit: true,
            }),
            // Compat control flow (T10): terminators with 32-bit truncated targets.
            Operation::Compat32(op) if compat_branch_form(&op) => {
                use od_isa::compatibility32::CompatOperation as C;
                let reads = match op {
                    C::Branch { .. } => F_ALL,
                    C::Loop {
                        kind:
                            od_isa::compatibility32::LoopKind::Loope
                            | od_isa::compatibility32::LoopKind::Loopne,
                        ..
                    } => F_ZF,
                    _ => 0,
                };
                Some(Plan {
                    role: Role::Terminator,
                    reads,
                    writes: 0,
                    can_exit: true,
                })
            }
            // Compat strings/XLAT (T10): single forms inline, REP forms through
            // `compat_string_helper`; CMPS/SCAS define the six arithmetic flags.
            Operation::Compat32(op) if compat_string_form(&op) => {
                use od_isa::compatibility32::{CompatOperation as C, StringKind};
                let writes = if matches!(
                    op,
                    C::String {
                        kind: StringKind::Cmps | StringKind::Scas,
                        ..
                    }
                ) {
                    F_ALL
                } else {
                    0
                };
                Some(Plan {
                    role: Role::Straight,
                    reads: 0,
                    writes,
                    can_exit: true,
                })
            }
            // PUSH/POP m32 (T10): the operand segment gate is the template's.
            Operation::Compat32(op) if compat_memory_stack_form(&op) => Some(Plan {
                role: Role::Straight,
                reads: 0,
                writes: 0,
                can_exit: true,
            }),
            // Repeated port I/O (T10 follow-up): only the ECX = 0 advance retires in the
            // template; a nonzero count leaves before the instruction.
            Operation::Compat32(op) if compat_portio_form(insn, &op) => Some(Plan {
                role: Role::Straight,
                reads: 0,
                writes: 0,
                can_exit: true,
            }),
            // The straight-line stack forms (T10): the SS window gate is the
            // template's; POPFD/POPFW define the six arithmetic flags and DF.
            Operation::Compat32(op) if compat_stack_form(&op) => {
                use od_isa::compatibility32::CompatOperation as C;
                let writes = if matches!(op, C::Popfd | C::Popfw) {
                    F_ALL
                } else {
                    0
                };
                Some(Plan {
                    role: Role::Straight,
                    reads: 0,
                    writes,
                    can_exit: true,
                })
            }
            // Exactly the forms of `CompatInstruction`: INC/DEC, MOV r,r, MOV r,imm32, XOR r,r,
            // SUB r,imm8 and NOP of 32-bit registers.
            _ if od_isa::compatibility32::CompatInstruction::of(insn).is_none() => None,
            Operation::Arithmetic {
                kind: ArithmeticKind::Inc | ArithmeticKind::Dec,
                ..
            } => Some(Plan {
                role: Role::Straight,
                reads: F_CF,
                writes: F_ALL & !F_CF,
                can_exit: false,
            }),
            Operation::Arithmetic {
                kind: ArithmeticKind::Sub,
                ..
            }
            | Operation::Logic {
                kind: LogicKind::Xor,
                ..
            } => Some(Plan {
                role: Role::Straight,
                reads: 0,
                writes: F_ALL,
                can_exit: false,
            }),
            Operation::Mov { .. } | Operation::MovImmediate { .. } | Operation::Nop => Some(Plan {
                role: Role::Straight,
                reads: 0,
                writes: 0,
                can_exit: false,
            }),
            _ => None,
        },
    };
    // REG-PIN stage 4: MFENCE and SFENCE are templates in both orders. The Relaxed order runs only
    // with the interleaving mode of the memory (parallel execution requires TSO engines,
    // `FirmwareBoard::thread_parts`), where the general step's fences place no host fence
    // (`PhysicalMemory::fence`): the template emits nothing there, as for LFENCE.
    let _ = memory_order;
    plan
}

/// Whether the translator admits `insn` in code of `mode` (its `plan_for`): the differential tests
/// check that their templates exercise generated code, not only the general path; the slow-exit
/// profile tells a missing template from a refusal at run time.
pub(super) fn admitted(insn: &Instruction, mode: CodeMode) -> bool {
    plan_for(insn, mode, super::MemoryOrder::Relaxed).is_some()
}

/// The REP MOVS/STOS forms the general path admits with 64-bit addresses.
/// REG-PIN stage 4: the shape of `MOV r64, CR4` the general step runs (`ReadCr4Into` in
/// `step_configured_with_profile_mode`): `0F 20 /4` with mod = 11, no prefix but a lone REX
/// without REX.R, a qword operand and address.
fn read_cr_into_exact(insn: &Instruction) -> bool {
    let rex_only = match insn.prefixes.rex {
        Some(rex) => {
            (0x40..=0x4f).contains(&rex)
                && rex & 0x04 == 0
                && insn.length == 4
                && insn.prefixes
                    == (Prefixes {
                        rex: Some(rex),
                        ..Prefixes::default()
                    })
        }
        None => insn.length == 3 && insn.prefixes == Prefixes::default(),
    };
    insn.opcode.map == OpcodeMap::Escape0f
        && insn.opcode.byte == 0x20
        && rex_only
        && insn.operand_size == OperandSize::Qword
        && insn.address_size == OperandSize::Qword
}

/// The RAX shapes of `MOV r64, CR2/CR3` the general step runs (`ReadCr2`/`ReadCr3`):
/// `0F 20 D0/D8` bare or with a lone REX.W, qword operand and address.
fn read_cr_rax_exact(insn: &Instruction) -> bool {
    let rex_w = Prefixes {
        rex: Some(0x48),
        ..Prefixes::default()
    };
    insn.opcode.map == OpcodeMap::Escape0f
        && insn.opcode.byte == 0x20
        && ((insn.length == 3 && insn.prefixes == Prefixes::default())
            || (insn.length == 4 && insn.prefixes == rex_w))
        && insn.operand_size == OperandSize::Qword
        && insn.address_size == OperandSize::Qword
}

/// The RAX shapes of `MOV CR3, r64` the general step runs (`WriteCr3`): `0F 22 D8` bare or
/// with a lone REX.W, qword operand and address (the write twin of `read_cr_rax_exact`).
fn write_cr_rax_exact(insn: &Instruction) -> bool {
    let rex_w = Prefixes {
        rex: Some(0x48),
        ..Prefixes::default()
    };
    insn.opcode.map == OpcodeMap::Escape0f
        && insn.opcode.byte == 0x22
        && ((insn.length == 3 && insn.prefixes == Prefixes::default())
            || (insn.length == 4 && insn.prefixes == rex_w))
        && insn.operand_size == OperandSize::Qword
        && insn.address_size == OperandSize::Qword
}

/// The into-register shapes of `MOV CR4/CR3, r64` the general step runs (`WriteCr4From`/
/// `WriteCr3From`): `0F 22 /4` resp. `0F 22 /3` with mod = 11, no prefix but a lone REX
/// without REX.R, a qword operand and address (the write twin of `read_cr_into_exact`).
fn write_cr_into_exact(insn: &Instruction) -> bool {
    let rex_only = match insn.prefixes.rex {
        Some(rex) => {
            (0x40..=0x4f).contains(&rex)
                && rex & 0x04 == 0
                && insn.length == 4
                && insn.prefixes
                    == (Prefixes {
                        rex: Some(rex),
                        ..Prefixes::default()
                    })
        }
        None => insn.length == 3 && insn.prefixes == Prefixes::default(),
    };
    insn.opcode.map == OpcodeMap::Escape0f
        && insn.opcode.byte == 0x22
        && rex_only
        && insn.operand_size == OperandSize::Qword
        && insn.address_size == OperandSize::Qword
}

fn rep_admitted(insn: &Instruction) -> bool {
    let p = insn.prefixes;
    match insn.operation {
        Operation::RepMovs { size } => {
            (insn.opcode.byte == 0xa4
                && insn.length == 2
                && p == (Prefixes {
                    group1: Some(0xf3),
                    ..Prefixes::default()
                })
                && size == OperandSize::Byte)
                || (insn.opcode.byte == 0xa5
                    && p.rex.map_or(true, |rex| rex & 8 != 0)
                    && ((p.rex.is_some_and(|rex| rex & 8 != 0) && size == OperandSize::Qword)
                        || (p.rex.is_none() && p.operand_override && size == OperandSize::Word)
                        || (p.rex.is_none() && !p.operand_override && size == OperandSize::Dword)))
        }
        Operation::RepStos { size } => {
            (insn.opcode.byte == 0xaa
                && !p.operand_override
                && p.rex.is_none()
                && insn.length == 2
                && size == OperandSize::Byte)
                || (insn.opcode.byte == 0xab
                    && p.rex.map_or(true, |rex| rex & 8 != 0)
                    && ((p.rex.is_some_and(|rex| rex & 8 != 0) && size == OperandSize::Qword)
                        || (p.rex.is_none() && p.operand_override && size == OperandSize::Word)
                        || (p.rex.is_none() && !p.operand_override && size == OperandSize::Dword)))
        }
        _ => false,
    }
}

/// S7-32: the REPE CMPS forms the general CPL0 step admits with 64-bit addresses: `F3 A6`, and
/// `F3 A7` with the size of its 66/REX.W prefixes.
/// The REPNE CMPS forms at 64-bit addresses: the `F2` twin of [`repe_cmps_admitted`].
fn repne_cmps_admitted(insn: &Instruction) -> bool {
    let Operation::RepneCmps { size } = insn.operation else {
        return false;
    };
    let p = insn.prefixes;
    insn.opcode.map == OpcodeMap::Primary
        && p.group1 == Some(0xf2)
        && p.segment.is_none()
        && !p.address_override
        && insn.address_size == OperandSize::Qword
        && match insn.opcode.byte {
            0xa6 => {
                insn.length == 2
                    && p == (Prefixes {
                        group1: Some(0xf2),
                        ..Prefixes::default()
                    })
                    && size == OperandSize::Byte
            }
            0xa7 => {
                p.rex.is_none_or(|rex| rex & 8 != 0)
                    && size
                        == if p.rex.is_some_and(|rex| rex & 8 != 0) {
                            OperandSize::Qword
                        } else if p.operand_override {
                            OperandSize::Word
                        } else {
                            OperandSize::Dword
                        }
            }
            _ => false,
        }
}

/// The REPNE CMPS forms at 32-bit addresses the general continuation admits: the `F2` twin
/// of [`repne_scas_admitted`]'s 32-bit spellings (`F2 67 A6`, and `F2 67 A7` at the size of
/// its 66/REX.W prefixes).
fn repne_cmps_addr32_admitted(insn: &Instruction) -> bool {
    let size = match insn.operation {
        Operation::RepneCmpsWdqAddr32 { size } => size,
        Operation::RepneCmpsbAddr32 => OperandSize::Byte,
        _ => return false,
    };
    let p = insn.prefixes;
    let group1 = Some(0xf2);
    insn.opcode.map == OpcodeMap::Primary
        && p.group1 == group1
        && p.segment.is_none()
        && insn.address_size == OperandSize::Dword
        && if insn.opcode.byte == 0xa6 {
            insn.length == 3
                && p == (Prefixes {
                    group1,
                    address_override: true,
                    ..Prefixes::default()
                })
                && size == OperandSize::Byte
        } else if insn.opcode.byte == 0xa7 {
            p.rex.is_none_or(|rex| rex & 8 != 0)
                && match (insn.length, p.operand_override, p.rex) {
                    (3 | 4, false, None) => size == OperandSize::Dword,
                    (4 | 5, true, None) => size == OperandSize::Word,
                    (4, false, Some(0x48..=0x4f)) | (5, true, Some(0x48..=0x4f)) => {
                        size == OperandSize::Qword
                    }
                    _ => false,
                }
        } else {
            false
        }
}

fn repe_cmps_admitted(insn: &Instruction) -> bool {
    let Operation::RepCmps { size } = insn.operation else {
        return false;
    };
    let p = insn.prefixes;
    insn.opcode.map == OpcodeMap::Primary
        && p.group1 == Some(0xf3)
        && p.segment.is_none()
        && !p.address_override
        && insn.address_size == OperandSize::Qword
        && match insn.opcode.byte {
            0xa6 => {
                insn.length == 2
                    && p == (Prefixes {
                        group1: Some(0xf3),
                        ..Prefixes::default()
                    })
                    && size == OperandSize::Byte
            }
            0xa7 => {
                p.rex.is_none_or(|rex| rex & 8 != 0)
                    && size
                        == if p.rex.is_some_and(|rex| rex & 8 != 0) {
                            OperandSize::Qword
                        } else if p.operand_override {
                            OperandSize::Word
                        } else {
                            OperandSize::Dword
                        }
            }
            _ => false,
        }
}

/// REG-PIN stage 5: the REPE SCAS forms the general CPL0 step admits (`rep_scas_admitted` of
/// `od_isa::execute` with the `F3` prefix): `F3 AE` with 64- or 32-bit addresses, and `F3 A7` with
/// the size of its 66/REX.W prefixes, the `67` spellings included. The helper runs only forward
/// (DF = 1 sends the instruction to the general step), as REPE CMPS does.
fn repe_scas_admitted(insn: &Instruction) -> bool {
    let Operation::RepScas { size } = insn.operation else {
        return false;
    };
    let p = insn.prefixes;
    let group1 = Some(0xf3);
    insn.opcode.map == OpcodeMap::Primary
        && p.group1 == group1
        && p.segment.is_none()
        && if insn.opcode.byte == 0xae {
            ((insn.length == 2
                && p == (Prefixes {
                    group1,
                    ..Prefixes::default()
                })
                && insn.address_size == OperandSize::Qword)
                || (insn.length == 3
                    && p == (Prefixes {
                        group1,
                        address_override: true,
                        ..Prefixes::default()
                    })
                    && insn.address_size == OperandSize::Dword))
                && size == OperandSize::Byte
        } else if insn.opcode.byte == 0xaf {
            p.rex.is_none_or(|rex| rex & 8 != 0)
                && if insn.address_size == OperandSize::Dword {
                    match (insn.length, p.operand_override, p.rex) {
                        (3 | 4, false, None) => size == OperandSize::Dword,
                        (4 | 5, true, None) => size == OperandSize::Word,
                        (4, false, Some(0x48..=0x4f)) | (5, true, Some(0x48..=0x4f)) => {
                            size == OperandSize::Qword
                        }
                        _ => false,
                    }
                } else {
                    !p.address_override
                        && size
                            == if p.rex.is_some_and(|rex| rex & 8 != 0) {
                                OperandSize::Qword
                            } else if p.operand_override {
                                OperandSize::Word
                            } else {
                                OperandSize::Dword
                            }
                }
        } else {
            false
        }
}

/// The REPNE SCAS forms the general CPL0 step admits: the `F2` twin of [`repe_scas_admitted`]
/// (`RepneScas` at 64-bit addresses, `RepneScasbAddr32`/`RepneScasWdqAddr32` at 32-bit).
fn repne_scas_admitted(insn: &Instruction) -> bool {
    let size = match insn.operation {
        Operation::RepneScas { size } | Operation::RepneScasWdqAddr32 { size } => size,
        Operation::RepneScasbAddr32 => OperandSize::Byte,
        _ => return false,
    };
    let p = insn.prefixes;
    let group1 = Some(0xf2);
    insn.opcode.map == OpcodeMap::Primary
        && p.group1 == group1
        && p.segment.is_none()
        && if insn.opcode.byte == 0xae {
            ((insn.length == 2
                && p == (Prefixes {
                    group1,
                    ..Prefixes::default()
                })
                && insn.address_size == OperandSize::Qword)
                || (insn.length == 3
                    && p == (Prefixes {
                        group1,
                        address_override: true,
                        ..Prefixes::default()
                    })
                    && insn.address_size == OperandSize::Dword))
                && size == OperandSize::Byte
        } else if insn.opcode.byte == 0xaf {
            p.rex.is_none_or(|rex| rex & 8 != 0)
                && if insn.address_size == OperandSize::Dword {
                    match (insn.length, p.operand_override, p.rex) {
                        (3 | 4, false, None) => size == OperandSize::Dword,
                        (4 | 5, true, None) => size == OperandSize::Word,
                        (4, false, Some(0x48..=0x4f)) | (5, true, Some(0x48..=0x4f)) => {
                            size == OperandSize::Qword
                        }
                        _ => false,
                    }
                } else {
                    !p.address_override
                        && size
                            == if p.rex.is_some_and(|rex| rex & 8 != 0) {
                                OperandSize::Qword
                            } else if p.operand_override {
                                OperandSize::Word
                            } else {
                                OperandSize::Dword
                            }
                }
        } else {
            false
        }
}

/// The REP LODS forms the general CPL0 step admits: the decoder's `rep_lods` shapes (`F3 AC` at
/// 64- or 32-bit addresses, `F3 AD` at the size of its 66/REX.W prefixes, the `67` spellings
/// included). The direction comes from DF at run time in the helper.
fn rep_lods_admitted(insn: &Instruction) -> bool {
    let Operation::RepLods { size } = insn.operation else {
        return false;
    };
    let p = insn.prefixes;
    let group1 = Some(0xf3);
    insn.opcode.map == OpcodeMap::Primary
        && p.group1 == group1
        && p.segment.is_none()
        && if insn.opcode.byte == 0xac {
            !p.operand_override
                && p.rex.is_none()
                && ((insn.length == 2
                    && p == (Prefixes {
                        group1,
                        ..Prefixes::default()
                    })
                    && insn.address_size == OperandSize::Qword)
                    || (insn.length == 3
                        && p == (Prefixes {
                            group1,
                            address_override: true,
                            ..Prefixes::default()
                        })
                        && insn.address_size == OperandSize::Dword))
                && size == OperandSize::Byte
        } else if insn.opcode.byte == 0xad {
            p.rex.is_none_or(|rex| rex & 8 != 0)
                && if insn.address_size == OperandSize::Dword {
                    match (insn.length, p.operand_override, p.rex) {
                        (3 | 4, false, None) => size == OperandSize::Dword,
                        (4 | 5, true, None) => size == OperandSize::Word,
                        (4, false, Some(0x48..=0x4f)) | (5, true, Some(0x48..=0x4f)) => {
                            size == OperandSize::Qword
                        }
                        _ => false,
                    }
                } else {
                    !p.address_override
                        && size
                            == if p.rex.is_some_and(|rex| rex & 8 != 0) {
                                OperandSize::Qword
                            } else if p.operand_override {
                                OperandSize::Word
                            } else {
                                OperandSize::Dword
                            }
                }
        } else {
            false
        }
}

/// The POPFQ shapes of the general step's CPL0 arm (`popf_cpl0` with a control policy):
/// `9D` bare and `48 9D` (REX.W), qword operand, no operand override (the decoder's
/// `flags_stack_size` word form and the `66 48 9D` spelling stay out).
fn popfq_exact(insn: &Instruction) -> bool {
    insn.opcode.map == OpcodeMap::Primary
        && insn.opcode.byte == 0x9d
        && insn.operand_size == OperandSize::Qword
        && !insn.prefixes.operand_override
        && (insn.prefixes == Prefixes::default() && insn.length == 1
            || insn.prefixes
                == (Prefixes {
                    rex: Some(0x48),
                    ..Prefixes::default()
                })
                && insn.length == 2)
}

/// TURBO_GEEKBENCH T10: the straight-line stack/register forms of compatibility mode beyond
/// the six register forms of `CompatInstruction`: PUSH/POP r32, PUSH imm32, PUSHFD/POPFD,
/// PUSHFW/POPFW, LEAVE, ENTER, PUSHAD, POPAD. Memory-operand forms, control flow, strings,
/// ports and far transfers stay on the general step for later slices.
fn compat_stack_form(operation: &od_isa::compatibility32::CompatOperation) -> bool {
    use od_isa::compatibility32::CompatOperation as C;
    matches!(
        operation,
        C::PushRegister(_)
            | C::PopRegister(_)
            | C::PushImmediate(_)
            | C::Pushfd
            | C::Popfd
            | C::Pushfw
            | C::Popfw
            | C::Leave
            | C::Enter { .. }
            | C::Pushad
            | C::Popad
    )
}

/// TURBO_GEEKBENCH T10: the resolved compat segment of a memory operand when it is one the
/// templates gate flat (DS/ES/SS): the ctx window slot pair for `compat_window_gate`.
fn compat_segment_slots(mem: &MemoryOperand) -> Option<(u32, u32)> {
    use od_isa::compatibility32::Segment;
    if !mem_ok(mem) {
        return None;
    }
    match Segment::of_operand(mem.segment, mem.base)? {
        Segment::Ds => Some((super::CTX_DS_BASE, super::CTX_DS_LIMIT)),
        Segment::Es => Some((super::CTX_ES_BASE, super::CTX_ES_LIMIT)),
        Segment::Ss => Some((super::CTX_SS_BASE, super::CTX_SS_LIMIT)),
        Segment::Cs => Some((super::CTX_CS_BASE, super::CTX_CS_LIMIT)),
        Segment::Fs => Some((super::CTX_FS_BASE, super::CTX_FS_LIMIT)),
        Segment::Gs => Some((super::CTX_GS_BASE, super::CTX_GS_LIMIT)),
    }
}

/// TURBO_GEEKBENCH T10: compat string/XLAT forms over a flat-gated segment (the source
/// segment resolves to DS/ES/SS; CS/FS/GS sources stay general).
fn compat_string_form(operation: &od_isa::compatibility32::CompatOperation) -> bool {
    use od_isa::compatibility32::{CompatOperation as C, Segment};
    match operation {
        C::String { source, .. } | C::Xlat { source } => {
            matches!(
                source,
                Segment::Ds | Segment::Es | Segment::Ss | Segment::Cs | Segment::Fs | Segment::Gs
            )
        }
        _ => false,
    }
}

/// TURBO_GEEKBENCH T10: compat far CALL/RET/IRETD (through `privileged_helper`).
fn compat_far_form(operation: &od_isa::compatibility32::CompatOperation) -> bool {
    use od_isa::compatibility32::CompatOperation as C;
    matches!(operation, C::FarCall(_) | C::FarReturn { .. })
}

/// TURBO_GEEKBENCH T10 follow-up: the repeated port-I/O forms (`REP INS/OUTS`) — the
/// template retires only the zero-count case (the interpreter advances before any
/// IOPL/TSS check, LOCK is refused by the compat decoder itself); a nonzero ECX leaves
/// before the instruction to the general step. A segment prefix keeps the form general
/// (the template has no segment in the zero-count path to mirror).
fn compat_portio_form(
    insn: &Instruction,
    operation: &od_isa::compatibility32::CompatOperation,
) -> bool {
    use od_isa::compatibility32::CompatOperation as C;
    matches!(operation, C::PortIo { repeated: true, .. }) && insn.prefixes.segment.is_none()
}

/// TURBO_GEEKBENCH T10: the compat control-flow forms of this slice: relative branches
/// (target truncated to 32 bits), LOOP/JECXZ, RET and register-indirect CALL/JMP. Memory
/// indirect forms keep the general step (their addressing is a later slice).
fn compat_branch_form(operation: &od_isa::compatibility32::CompatOperation) -> bool {
    use od_isa::compatibility32::CompatOperation as C;
    match operation {
        C::CallRelative(_)
        | C::JumpRelative(_)
        | C::Branch { .. }
        | C::Loop { .. }
        | C::Jecxz { .. }
        | C::Return { .. } => true,
        C::CallIndirect(Operand::Register(_)) | C::JumpIndirect(Operand::Register(_)) => true,
        C::CallIndirect(Operand::Memory(mem)) | C::JumpIndirect(Operand::Memory(mem)) => {
            compat_segment_slots(mem).is_some()
        }
        _ => false,
    }
}

/// TURBO_GEEKBENCH T10: the compat memory stack forms (PUSH/POP m32) over a flat-gated
/// segment (see `compat_segment_slots`).
fn compat_memory_stack_form(operation: &od_isa::compatibility32::CompatOperation) -> bool {
    use od_isa::compatibility32::CompatOperation as C;
    match operation {
        C::PushMemory(mem) => compat_segment_slots(mem).is_some(),
        // A POP store through CS is #GP(0) in the general step (the code segment is not
        // writable); the template's flat store would commit it, so CS destinations stay out.
        C::PopMemory(mem) => {
            compat_segment_slots(mem).is_some()
                && od_isa::compatibility32::Segment::of_operand(mem.segment, mem.base)
                    != Some(od_isa::compatibility32::Segment::Cs)
        }
        _ => false,
    }
}

/// The x87 escape bytes D8..DF (including the narrow per-form operations on them).
fn is_x87_opcode(insn: &Instruction) -> bool {
    insn.opcode.map == OpcodeMap::Primary && (0xd8..=0xdf).contains(&insn.opcode.byte)
}

fn is_rdtsc(insn: &Instruction) -> bool {
    matches!(insn.operation, Operation::Rdtsc)
        && insn.opcode.map == OpcodeMap::Escape0f
        && insn.opcode.byte == 0x31
        && insn.length == 2
        && insn.prefixes == Prefixes::default()
}

/// Composition of flag definedness over the arithmetic bits: x -> (x & keep) | set.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Defined {
    keep: u64,
    set: u64,
}

impl Defined {
    const IDENTITY: Defined = Defined {
        keep: od_isa::ARITHMETIC_FLAGS,
        set: 0,
    };
    fn then(self, effects: long_decode::FlagEffects) -> Defined {
        let arith = od_isa::ARITHMETIC_FLAGS;
        // f2(x) = (x | d) & !u
        let d = effects.defined & arith;
        let u = effects.undefined & arith;
        let keep2 = arith & !(d | u);
        let set2 = d & !u;
        Defined {
            keep: self.keep & keep2,
            set: ((self.set & keep2) | set2) & arith,
        }
    }
}

/// REG-PIN stage 4: the shifts `Ctx::shift_any` makes, which the older templates do not: SHL, SHR,
/// SAR, ROL and ROR of memory (8 to 64 bits, by an immediate below the width for SHL/SHR/SAR or
/// any for ROL/ROR, by 1, or by CL); ROL and ROR of an 8- or 16-bit register (by an immediate or
/// by CL); SHLD and SHRD of a 32- or 64-bit register by CL. No group 1 prefix (a LOCK is #UD, the
/// general step's); a memory operand as `mem_ok` admits.
fn shift_any_admitted(insn: &Instruction) -> bool {
    let Operation::Shift {
        kind,
        dst,
        source,
        count,
        ..
    } = insn.operation
    else {
        return false;
    };
    let size = insn.operand_size;
    let width = size_bytes(size) * 8;
    let by_cl = matches!(count, Operand::Register(view)
        if view.register() == Register::Rcx && view.size() == OperandSize::Byte && view.shift() == 0);
    let masked = match count {
        Operand::Immediate(count) => Some((count as u32) & if width == 64 { 0x3f } else { 0x1f }),
        _ => None,
    };
    if insn.prefixes.group1.is_some() || !(by_cl || masked.is_some()) {
        return false;
    }
    let narrow = width < 32;
    match (kind, dst, source) {
        (ShiftKind::Shl | ShiftKind::Shr | ShiftKind::Sar, Operand::Memory(m), None) => {
            mem_ok(&m) && masked.is_none_or(|c| c < width)
        }
        (ShiftKind::Rol | ShiftKind::Ror, Operand::Memory(m), None) => mem_ok(&m),
        (ShiftKind::Rol | ShiftKind::Ror, Operand::Register(_), None) => narrow,
        // RCL/RCR rotate through the carry: the `shift_any` loop step is width-generic.
        (ShiftKind::Rcl | ShiftKind::Rcr, Operand::Memory(m), None) => mem_ok(&m),
        (ShiftKind::Rcl | ShiftKind::Rcr, Operand::Register(_), None) => true,
        (ShiftKind::Shld | ShiftKind::Shrd, Operand::Register(_), Some(Operand::Register(_))) => {
            by_cl && !narrow
        }
        (ShiftKind::Shld | ShiftKind::Shrd, Operand::Memory(m), Some(Operand::Register(_))) => {
            mem_ok(&m) && by_cl && !narrow
        }
        _ => false,
    }
}

/// SHL/SHR/SAR r32/r64, CL.
fn shift_by_cl_wide(insn: &Instruction) -> bool {
    matches!(
        insn.operation,
        Operation::Shift {
            kind: ShiftKind::Shl | ShiftKind::Shr | ShiftKind::Sar,
            dst: Operand::Register(view),
            source: None,
            count: Operand::Register(_),
            ..
        } if matches!(view.size(), OperandSize::Dword | OperandSize::Qword)
    )
}

fn effects_of(insn: &Instruction) -> long_decode::FlagEffects {
    match insn.operation {
        Operation::BitScan { .. } if insn.prefixes.group1 == Some(0xf3) => {
            long_decode::FlagEffects {
                defined: (1 << 0) | (1 << 6),
                undefined: od_isa::ARITHMETIC_FLAGS & !((1 << 0) | (1 << 6)),
            }
        }
        Operation::Shift {
            count: Operand::Immediate(count),
            ..
        } => insn.flag_effects_for_count(count as u8),
        // A register count: applied by the generated code itself.
        Operation::Shift { .. } => long_decode::FlagEffects::default(),
        // S7-32 J1c: the general step's MOV to and from a control register leaves the six
        // arithmetic flags undefined (`*rflags_defined &= !ARITHMETIC_FLAGS`, SDM Vol. 2B "MOV —
        // Move to/from Control Registers": OF, SF, ZF, AF, PF and CF undefined); the decoder's
        // static effects do not name them.
        Operation::ReadControl { .. }
        | Operation::WriteControl { .. }
        | Operation::ReadCr0
        | Operation::ReadCr4
        | Operation::ReadCr4Into(_)
        | Operation::ReadCr3
        | Operation::ReadCr3Into(_)
        | Operation::ReadCr2
        | Operation::ReadCr2Into(_) => long_decode::FlagEffects {
            defined: 0,
            undefined: od_isa::ARITHMETIC_FLAGS,
        },
        // TURBO_SSE S2b: the narrow COMISS/UCOMISS forms are rewritten by the executor into
        // `SseFpMisc` Comi/Ucomi, whose static effects define all six arithmetic flags; the
        // narrow operations carry no effects of their own, so name the general step's here.
        Operation::ComissUcomissRegister { .. }
        | Operation::ComissMemoryRax
        | Operation::UcomissMemoryRax
        | Operation::ComisdMemoryRax
        | Operation::UcomisdMemoryRax => long_decode::FlagEffects {
            defined: od_isa::ARITHMETIC_FLAGS,
            undefined: 0,
        },
        _ => insn.flag_effects(),
    }
}

/// How a TLB probe establishes that the whole access is on the first page.
enum TlbSpan {
    Scalar(u32),
    /// Alignment or an explicit check already rules out a crossing.
    SinglePage,
    MaySplit128,
}

/// State kept across a narrow load on a TLB hit and refreshed on a fill.
#[derive(Clone, Copy)]
enum LoadPreserve {
    None,
    XmmHomes,
    /// Also keep x14/x15 and w0 live. The raw scalar operand returns in T1.
    ScalarFpChain,
}

struct SlowStub {
    entry: Label,
    resume: Label,
    exit: Label,
    op: u64,
    value: Option<u32>,
    dst: Option<u32>,
    /// Fixed by the instruction template. ADDR and padding depend on the final call site.
    save: &'static [u32],
    rip: u64,
    /// S7-32 (`OP_MMIO`): where the code goes on after an access through a device (status 2).
    mmio: Option<Label>,
    home_valid: u16,
    home_dirty: u16,
    fp_on_miss: FpOnMiss,
    /// Unaligned MOVUPS-style transfer and its continuation after a split.
    cross128: Option<Cross128>,
}

#[derive(Clone, Copy)]
struct Cross128 {
    xmm: u8,
    done: Label,
    /// A successful split load must refill the same XMM home as a TLB hit.
    load_home: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FpOnMiss {
    None,
    /// A returning helper must refresh x14/x15.
    Snapshot,
    /// Restore x14/x15 to FPCR/FPSR before calling out. Re-enter the
    /// scalar environment after a successful fill.
    ScalarChain,
    /// Commit pending IXC using x9/w17 before the call, then refresh the snapshot.
    Commit,
}

/// The first site's operation is the default. Other sites can set x11
/// themselves and call immediately past the default argument load.
#[derive(Clone, Copy, Default)]
struct MemoryCall {
    entry: Option<usize>,
    args: u32,
    explicit_entry: usize,
}

impl SlowStub {
    /// Pair live registers in stack order. Shared helpers already preserve ADDR.
    /// Use x15 for an unused second slot, as on the existing helper path.
    fn spill_pairs(&self, shared: bool) -> impl DoubleEndedIterator<Item = (u32, u32)> + Clone {
        debug_assert!(self.save.iter().all(|r| !PIN.contains(r)));
        debug_assert!(!shared || !self.save.contains(&13));
        let addr = (!shared && !self.save.contains(&ADDR)).then_some(ADDR);
        let pairs = self.save.chunks_exact(2);
        let last = match pairs.remainder() {
            [r] => Some((*r, addr.unwrap_or(XZR))),
            _ => addr.map(|r| (r, XZR)),
        };
        pairs
            .map(|p| (p[0], p[1]))
            .chain(last)
            .map(|(a, b)| (a, if b == XZR { 15 } else { b }))
    }

    /// Save the block-local link and ADDR across a nested host call.
    /// x16 carries guest R8 on both sides of block_call.
    fn begin_shared_helper(asm: &mut Asm, gpr: u32) {
        asm.emit(a64::stp_pre(30, ADDR, a64::SP, -16));
        asm.emit(a64::mov_reg(true, 30, 16));
        asm.emit(a64::mrs_nzcv(16));
        asm.emit(a64::str_imm(8, 16, 21, super::CTX_NZCV));
        emit_pins(asm, gpr, false);
    }

    fn end_shared_helper(asm: &mut Asm, gpr: u32) {
        emit_pins(asm, gpr, true);
        asm.emit(a64::ldr_imm(8, 17, 21, super::CTX_NZCV));
        asm.emit(a64::msr_nzcv(17));
        asm.emit(a64::mov_reg(true, 16, 30));
        asm.emit(a64::ldp_post(30, ADDR, a64::SP, 16));
    }

    /// Plain loads and stores can share the host call even when their
    /// widths, MMIO continuations or live temporaries differ. Keep
    /// locked retries, 128-bit fills and FP chains on their own paths.
    fn plain_memory(&self) -> bool {
        self.fp_on_miss == FpOnMiss::None && self.op & (super::OP_ATOMIC | OP_FILL128) == 0
    }

    /// Truncate before the call, including for a source in the pinned file.
    fn memory_value(&self, asm: &mut Asm, target: u32) {
        match self.value {
            Some(value) => {
                let bits = (self.op & 0xf) as u32 * 8;
                if bits == 8 || bits == 16 || bits == 32 {
                    asm.emit(a64::ubfx(true, target, value, 0, bits));
                } else {
                    asm.emit(a64::mov_reg(true, target, value));
                }
            }
            None => asm.emit(a64::movz(true, target, 0, 0)),
        }
    }

    /// Share the operation/RIP calling convention for integer, scalar FP and 128-bit
    /// misses. The instruction starts in a block share a page, so the caller need
    /// only supply the low halfword of RIP. Complete x17 once in the common body.
    fn memory_block_call(
        &self,
        asm: &mut Asm,
        page: u64,
        slot: &mut MemoryCall,
        body: impl FnOnce(&mut Asm),
    ) {
        debug_assert_eq!(self.rip >> 12, page);
        // A split-capable site packs the XMM index above the operation byte.
        // Both helper ABIs unpack their own argument in place of a register move.
        debug_assert!(self.op <= 0xff);
        let mut args = self.op as u32;
        if let Some(cross) = self.cross128 {
            debug_assert!(cross.xmm < 16);
            debug_assert_eq!(self.home_valid | self.home_dirty, 0);
            args |= u32::from(cross.xmm) << 8;
        }
        let low = self.rip as u32 & 0xffff;
        // Starting with ones avoids patching the sign extension of a kernel RIP.
        let fill = if self.rip >> 48 == 0xffff {
            asm.emit(a64::movn(true, 17, !low & 0xffff, 0));
            0xffff
        } else {
            asm.emit(a64::movz(true, 17, low, 0));
            0
        };
        if slot.entry.is_some() && args != slot.args {
            asm.emit(a64::movz(true, T2, args, 0));
            call_block_entry(asm, 16, slot.explicit_entry);
            return;
        }
        block_call(asm, 16, &mut slot.entry, |asm| {
            slot.args = args;
            asm.emit(a64::movz(true, T2, args, 0));
            slot.explicit_entry = asm.pos();
            for lane in 1..4 {
                let part = (self.rip >> (16 * lane)) as u32 & 0xffff;
                if part != fill {
                    asm.emit(a64::movk(true, 17, part, lane));
                }
            }
            body(asm);
        });
    }

    /// The caller saves its own live temporaries. Capture the store
    /// value before x11/x17 are reused and BL overwrites guest R8 (x30).
    fn plain_memory_call(&self, ctx: &mut Ctx<'_>, slot: &mut MemoryCall) {
        debug_assert!(self.plain_memory());
        let asm = &mut ctx.asm;
        self.memory_value(asm, T1);
        self.memory_block_call(asm, ctx.block_page, slot, |asm| {
            Self::begin_shared_helper(asm, ctx.gpr);
            asm.emit(a64::mov_reg(true, 3, T1));
            self.call_helper(asm, ctx.engine, true);
            // x1 is pinned. x13 is scratch on every TLB check and is
            // independent of x16 (guest R8) and the saved temporaries.
            asm.emit(a64::mov_reg(true, 13, 1));
            Self::end_shared_helper(asm, ctx.gpr);
        });
    }

    /// Each site supplies the operation and optional XMM index (x11)
    /// and RIP (x17). A split transfer retires in Rust.
    /// An ordinary fill returns to the TLB check with ADDR intact.
    fn miss128(&self, ctx: &mut Ctx<'_>, slot: &mut MemoryCall) {
        debug_assert!(self.value.is_none() && self.mmio.is_none() && self.dst.is_none());
        debug_assert!(self.save.is_empty());
        ctx.xmm_flush_mask(self.home_dirty);
        let asm = &mut ctx.asm;
        // Aligned and split-capable sites use separate slots.
        let split_capable = self.cross128.is_some();
        self.memory_block_call(asm, ctx.block_page, slot, |asm| {
            Self::begin_shared_helper(asm, ctx.gpr);
            // T2 returns status. For MOVUPS, w10 also distinguishes a
            // completed split transfer from a fill that needs a retry.
            let returned = asm.label();
            if split_capable {
                emit_restore_deferred_fpsr(asm);
                let fill = asm.label();
                asm.emit(a64::and_imm(true, 13, ADDR, 0xfff).unwrap());
                asm.emit(a64::add_imm(true, 13, 13, 15, false));
                asm.tbz_to(13, 12, fill);
                asm.emit(a64::mov_reg(true, 0, 21));
                asm.emit(a64::ubfx(true, 1, T2, 8, 4));
                asm.emit(a64::ubfx(true, 2, T2, OP_WRITE.trailing_zeros(), 1));
                asm.emit(a64::mov_reg(true, 3, ADDR));
                asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_CROSS128_HELPER));
                asm.emit(a64::blr(16));
                asm.emit(a64::mov_reg(true, T2, 0));
                asm.emit(a64::movz(false, T1, 1, 0));
                asm.b_to(returned);
                asm.bind(fill);
            }
            asm.emit(a64::movz(true, 3, 0, 0));
            self.call_helper(asm, ctx.engine, true);
            asm.emit(a64::mov_reg(true, T2, 1));
            if split_capable {
                asm.emit(a64::mov_reg(false, T1, 31));
            }
            asm.bind(returned);
            Self::end_shared_helper(asm, ctx.gpr);
        });
        self.reload_homes(asm);
        asm.cbnz_to(true, T2, self.exit);
        self.refresh_fp_after_helper(asm);
        if let Some(Cross128 {
            xmm,
            done,
            load_home,
        }) = self.cross128
        {
            asm.cbz_to(false, T1, self.resume);
            if load_home {
                ctx.xmm_reload();
                ctx.asm
                    .emit(a64::ldr_q(Ctx::xmm_home(xmm), 16, 16 * u32::from(xmm)));
            }
            ctx.asm.b_to(done);
        } else {
            asm.b_to(self.resume);
        }
    }

    /// Share the scalar read ABI across the block. The size (x11) and
    /// guest RIP (x17) are dynamic. The home masks and continuations
    /// belong to the individual instruction, outside the shared body.
    fn scalar_load_miss(&self, ctx: &mut Ctx<'_>, slot: &mut MemoryCall) {
        // The helper may fault or leave the block. Publish the earlier
        // results before the call, keeping the guest address in x12.
        debug_assert!(self.value.is_none() && self.mmio.is_none() && self.cross128.is_none());
        debug_assert!(self.save.is_empty() && self.dst == Some(T1));
        debug_assert!(matches!(self.op, 4 | 8));
        ctx.xmm_flush_mask(self.home_dirty);
        let asm = &mut ctx.asm;
        self.memory_block_call(asm, ctx.block_page, slot, |asm| {
            let clean = asm.label();
            asm.tbz_to(0, 31, clean);
            asm.tbnz_to(0, 5, clean);
            asm.emit(a64::mrs_fpsr(13));
            asm.tbz_to(13, 4, clean);
            asm.emit(a64::ldr_imm(8, 9, 21, super::CTX_MXCSR));
            asm.emit(a64::and_imm(false, 10, 0, 0xffff).unwrap());
            asm.emit(a64::orr_imm(false, 10, 10, 0x20).unwrap());
            asm.emit(a64::str_imm(4, 10, 9, 0));
            asm.bind(clean);
            emit_fp_restore(asm);
            Self::begin_shared_helper(asm, ctx.gpr);
            asm.emit(a64::movz(true, 3, 0, 0));
            self.call_helper(asm, ctx.engine, true);
            asm.emit(a64::mov_reg(true, T2, 1));
            Self::end_shared_helper(asm, ctx.gpr);
            // On failure leave the host FP state intact. T2 carries
            // status across the return and the site-specific reload.
            let failed = asm.label();
            asm.cbnz_to(true, T2, failed);
            asm.emit(a64::mov_reg(true, T1, 0));
            self.refresh_fp_after_helper(asm);
            asm.bind(failed);
        });
        self.reload_homes(asm);
        asm.cbnz_to(true, T2, self.exit);
        asm.b_to(self.resume);
    }

    /// x3 already holds the store value (zero for reads). Shared entries
    /// receive the operation and RIP in x11 and x17 from each caller.
    fn call_helper(&self, asm: &mut Asm, _engine: &TurboEngine, shared: bool) {
        asm.emit(a64::mov_reg(true, 0, 21));
        asm.emit(a64::mov_reg(true, 1, ADDR));
        if shared {
            if self.cross128.is_some() {
                asm.emit(a64::ubfx(true, 2, T2, 0, 8));
            } else {
                asm.emit(a64::mov_reg(true, 2, T2));
            }
            asm.emit(a64::mov_reg(true, 4, 17));
        } else {
            asm.mov_imm64(2, self.op);
            asm.mov_imm64(4, self.rip);
        }
        asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_MEM_HELPER));
        // MOVUPS already restored FPSR before the split check.
        if self.cross128.is_none() {
            emit_restore_deferred_fpsr(asm);
        }
        asm.emit(a64::blr(16));
        // The host ABI permits helpers to clobber v16; exercise that case in tests.
        #[cfg(test)]
        if _engine.test_atomic_helper_clobbers_v16 && self.op & super::OP_ATOMIC != 0 {
            asm.emit(a64::veor(16, 16, 16));
        }
        #[cfg(test)]
        if _engine.test_clobber_xmm_homes_on_mem_helper {
            for reg in 16..32 {
                asm.emit(a64::veor(reg, reg, reg));
            }
        }
    }

    fn reload_homes(&self, asm: &mut Asm) {
        if self.home_valid != 0 {
            asm.emit(a64::ldr_imm(8, 17, 21, super::CTX_XMM));
            for i in 0..16u8 {
                if self.home_valid & (1 << i) != 0 {
                    asm.emit(a64::ldr_q(Ctx::xmm_home(i), 17, 16 * u32::from(i)));
                }
            }
        }
    }

    fn refresh_fp_after_helper(&self, asm: &mut Asm) {
        if self.fp_on_miss != FpOnMiss::None {
            emit_fp_snapshot(asm);
            if self.fp_on_miss == FpOnMiss::ScalarChain {
                // The load result is already in x10. Refresh w0 after
                // the call, restore guest rounding and start with no IXC.
                asm.emit(a64::ldr_imm(8, 13, 21, super::CTX_MXCSR));
                asm.emit(a64::ldr_imm(4, 0, 13, 0));
                asm.emit(a64::and_imm(false, 13, 0, 0x6000).unwrap());
                Ctx::emit_masked_rounding(asm);
                asm.emit(a64::msr_fpsr(31));
            } else if self.fp_on_miss == FpOnMiss::Commit {
                // The next bounded operation must reload MXCSR.
                asm.emit(a64::mov_reg(true, 9, 31));
            }
        }
    }
}

/// S7-32: the rest of a plain load or store after its access ([`Ctx::load_end`]): in the main
/// line, and after an access through a device before the end of the run at the boundary after it.
#[derive(Clone, Copy)]
enum MmioRest {
    /// A store: nothing is left.
    Store,
    /// A load into `view` of the value in x9 (T0), zero-extended.
    Load(RegisterView),
    /// A sign-extending load of `size` bytes into `view`.
    Signed(OperandSize, RegisterView),
    /// A load straight into the pinned register of its destination: nothing is left.
    Direct,
}

struct MmioTail {
    label: Label,
    rest: MmioRest,
    next: u64,
    k: usize,
    defined: Defined,
    /// TURBO_SSE S3: the dirty XMM home registers at the tail (flushed when it binds).
    homes: u16,
}

/// TURBO_SSE S3: the dirty-mask of the XMM homes (bit i = guest xmm i differs from the
/// context array). A free function so emission sites holding `&mut self.asm` can snapshot
/// the disjoint `home_dirty` field.
fn xmm_home_mask(dirty: &[bool; 16]) -> u16 {
    dirty
        .iter()
        .enumerate()
        .fold(0u16, |mask, (i, d)| if *d { mask | (1 << i) } else { mask })
}

/// Only the immediately following instruction can consume this state.
/// A legacy move forwards the snapshot, but invalidates both operand proofs.
#[derive(Clone, Copy)]
struct PackedFpNext {
    index: usize,
    rip: u64,
    /// On a hit, x9/w12 and a pending IXC are live through the next operation.
    /// For a packed m128 arithmetic successor this also proves 16-byte alignment.
    /// Full arithmetic and returning memory helpers invalidate x9.
    carry: bool,
    /// For a preserved SSE register source, v6/v0 hold y and -y even after
    /// a full path. Only an adjacent register instruction can reuse them.
    sse_source: Option<u32>,
    /// x16 holds the exact RAM address for the next m128 load. Never the value.
    reuse_m128: bool,
    /// An adjacent ADD/SUB can reuse the range cutoff in w11 on a hit.
    /// For a repeated register pair, x13 also carries the range check.
    reuse_add_sub: bool,
    /// Same destination and same m128 address. A negative x13 allows
    /// reuse only after comparing the newly loaded magnitudes with v6.
    m128_add_sub_pair: bool,
}

struct Ctx<'e> {
    asm: Asm,
    engine: &'e TurboEngine,
    /// Final decoded prefix for packed FP chains and shared FMA factors.
    insns: &'e [(u64, Instruction, Plan)],
    memory_order: super::MemoryOrder,
    mode: CodeMode,
    gpr: u32,
    fs_base: u32,
    gs_base: u32,
    slow: Vec<SlowStub>,
    exits: Vec<(Label, u64, usize, Defined, u16)>,
    /// Exits after an instruction that retired and changed code or tables: (label, next RIP,
    /// index, definedness).
    leaves: Vec<(Label, u64, usize, Defined, u16)>,
    /// Exits of a partial REP (the instruction did not retire).
    partials: Vec<(Label, u64, usize, Defined, u16)>,
    /// S7-32: the ends of plain loads and stores whose access went to a device.
    mmio_tails: Vec<MmioTail>,
    /// After an RDTSC: (boundary exit, short-budget exit, next RIP, index, definedness so far).
    boundaries: Vec<(Label, Label, u64, usize, Defined, u16)>,
    /// S7-32 J1c: the loop's boundary after a CR8 write that made a vector deliverable (its
    /// helper started the segment the write belongs to): (label, next RIP, index, definedness
    /// after the instruction).
    boundaries_after: Vec<(Label, u64, usize, Defined, u16)>,
    /// The loop's boundary before an instruction that did nothing (label, its RIP, its index).
    boundaries_before: Vec<(Label, u64, usize, Defined, u16)>,
    /// The exit before the current instruction.
    exit_here: Option<Label>,
    /// No instruction after the current one needs the definedness of an arithmetic flag as the
    /// current one leaves it: every one of the six is set or cleared before the end of the block
    /// and before every exit.
    defined_dead: bool,
    rip: u64,
    next_rip: u64,
    k: usize,
    len: usize,
    /// Packed arithmetic can forward MXCSR admission and x14/x15 (FPCR/FPSR)
    /// across legacy 128-bit moves. A helper must refresh the host snapshot.
    fp_env_next: Option<PackedFpNext>,
    /// The next scalar operation inherits guest rounding and cumulative
    /// IXC. x14/x15 hold the host snapshot. w0 holds the last committed
    /// MXCSR with bit 31 set if IXC may still need merging into PE.
    scalar_fp_next: Option<(usize, u64)>,
    /// Per-block leaf routines for the full scalar path, indexed by SS/SD.
    scalar_inputs: [Option<usize>; 2],
    scalar_results: [Option<usize>; 2],
    /// Shared DE classification and FP status setup for legacy packed SSE.
    packed_inputs: Option<usize>,
    /// Shared FMA pending status, NaN check and FP environment setup.
    fma_inputs: Option<usize>,
    /// Shared full-path result check for packed SSE and FMA.
    packed_result: Option<usize>,
    /// Per-block re-entry after a helper or full path: MUL/FMA and ADD/SUB.
    packed_env: [Option<usize>; 2],
    /// Next instruction index and the YMM multiplicands summarized in v4/v5.
    fma_range_next: Option<(usize, u16)>,
    /// The first VEX gate dominates subsequent VEX instructions in this block.
    vex_checked: bool,
    /// Conservative per-block state: a predecessor may have left a deferred FPSR.
    /// Conditional helper calls cannot clear this compile-time flag; exits do not rejoin.
    deferred_fpsr_may_be_live: bool,
    defined: Defined,
    /// The linear page of the block (its instructions start on it).
    block_page: u64,
    /// Whether direct jumps to RIPs of `block_page` are link sites (`TurboEngine::link_sites`).
    chain: bool,
    /// The link sites of the block: (word index of the first word of the lookup path, target).
    links: Vec<(usize, u64)>,
    /// TURBO_SSE S3: the per-block XMM register file: guest xmm i is homed in host
    /// v(16+i) when `home_valid[i]`, and its home differs from the context array when
    /// `home_dirty[i]`. Translator-side only (the block is straight-line): validity and
    /// dirtiness at each emission point decide the lazy loads and the flush stores.
    home_valid: [bool; 16],
    home_dirty: [bool; 16],
}

const T0: u32 = 9;
const T1: u32 = 10;
const T2: u32 = 11;
const ADDR: u32 = 12;

/// Pinned guest registers: the host register that holds a guest general register while generated
/// code runs, by the number of the guest register; 0: the register stays in `LongModeState` (x19)
/// and templates load and store it there. RAX..RDI are x1..x8, R8 x30, R9 x29, R10 x28, R11 x25;
/// R12..R15 stay in the state (no host register is free for them while x19..x24 hold the state,
/// budget, context, TLBs and definedness and x26/x27 PF/AF).
///
/// Between the entry and an exit the slots of the pinned registers in `LongModeState` are stale:
/// the entry trampoline loads the registers, `exit_common` stores them, and every call into Rust
/// stores them before its arguments are set and loads them right after the call (helpers read and
/// write the state; x1..x8 and x30 are clobbered by a call). Nothing else may read or write the
/// slots while generated code runs. None of the registers is a temporary of a template or carries
/// an argument across an exit.
#[cfg(not(feature = "turbo-frame-pointer"))]
pub(crate) const PIN: [u32; 16] = [1, 2, 3, 4, 5, 6, 7, 8, 30, 29, 28, 25, 0, 0, 0, 0];
/// With `turbo-frame-pointer` (runner and VMHost default), R9 stays in the state and x29 keeps the
/// frame pointer of the entry trampoline (frame-pointer profilers unwind through generated code).
#[cfg(feature = "turbo-frame-pointer")]
pub(crate) const PIN: [u32; 16] = [1, 2, 3, 4, 5, 6, 7, 8, 30, 0, 28, 25, 0, 0, 0, 0];
/// The register that carries the guest RIP of an exit to `exit_common` (x1 holds guest RAX, see
/// [`PIN`]; x16, the intra-procedure scratch, is free at every exit).
pub(crate) const EXIT_RIP: u32 = 16;

/// Capture the host FP state shared by adjacent arithmetic templates.
fn emit_fp_snapshot(asm: &mut Asm) {
    asm.emit(a64::mrs_fpcr(14));
    asm.emit(a64::mrs_fpsr(15));
}

fn emit_fp_restore(asm: &mut Asm) {
    asm.emit(a64::msr_fpcr(14));
    asm.emit(a64::msr_fpsr(15));
}

/// Share code within this block. Pass guest R8 (x30) in the specified
/// scratch register across BL. The body must preserve it and the link in x30.
/// A nested call must save the link and restore the pinned registers.
/// Local fixups never insert words, so the backward displacement is final.
fn block_call(asm: &mut Asm, scratch: u32, slot: &mut Option<usize>, body: impl FnOnce(&mut Asm)) {
    let entry = *slot.get_or_insert_with(|| {
        let skip = asm.label();
        asm.b_to(skip);
        let entry = asm.pos();
        body(asm);
        asm.emit(a64::ret());
        asm.bind(skip);
        entry
    });
    call_block_entry(asm, scratch, entry);
}

fn call_block_entry(asm: &mut Asm, scratch: u32, entry: usize) {
    asm.emit(a64::mov_reg(true, scratch, 30));
    let distance = asm.pos() - entry;
    debug_assert!(distance < (1 << 25));
    asm.emit(a64::bl(-(distance as i32)));
    asm.emit(a64::mov_reg(true, 30, scratch));
}

/// Restore a deferred thread FPSR before crossing into host code or another FP template.
/// x13 is caller-saved at host calls and scratch at template boundaries; NZCV is unchanged.
pub(crate) fn emit_restore_deferred_fpsr(asm: &mut Asm) {
    let clean = asm.label();
    asm.emit(a64::ldr_imm(8, 13, 21, super::CTX_DEFERRED_FPSR));
    asm.tbz_to(13, 63, clean);
    asm.emit(a64::and_imm(true, 13, 13, 0xffff_ffff).unwrap());
    asm.emit(a64::msr_fpsr(13));
    asm.emit(a64::str_imm(8, 31, 21, super::CTX_DEFERRED_FPSR));
    asm.bind(clean);
}

/// The words of [`pin_words`] into `asm`.
pub(crate) fn emit_pins(asm: &mut Asm, gpr: u32, load: bool) {
    // Every helper call of every block emits the two sequences: built once (the offset of the
    // registers in the state is one value for the process; another one is built as before).
    static WORDS: std::sync::OnceLock<(u32, Vec<u32>, Vec<u32>)> = std::sync::OnceLock::new();
    let (cached, loads, stores) =
        WORDS.get_or_init(|| (gpr, pin_words(gpr, true), pin_words(gpr, false)));
    if *cached == gpr {
        for &word in if load { loads } else { stores } {
            asm.emit(word);
        }
        return;
    }
    for word in pin_words(gpr, load) {
        asm.emit(word);
    }
}

fn pin(register: Register) -> Option<u32> {
    match PIN[register as usize] {
        0 => None,
        host => Some(host),
    }
}

/// The words that store (`load` false) or load the pinned registers at `gpr` of x19: a pair
/// (`STP/LDP`) for two neighbouring pinned registers within the pair's reach, single words
/// otherwise.
pub(crate) fn pin_words(gpr: u32, load: bool) -> Vec<u32> {
    let mut words = Vec::new();
    let mut index = 0;
    while index < 16 {
        let host = PIN[index];
        if host == 0 {
            index += 1;
            continue;
        }
        let offset = gpr + 8 * index as u32;
        let next = if index + 1 < 16 { PIN[index + 1] } else { 0 };
        if next != 0 && offset <= 504 {
            words.push(if load {
                a64::ldp(host, next, 19, offset as i32)
            } else {
                a64::stp(host, next, 19, offset as i32)
            });
            index += 2;
        } else {
            words.push(if load {
                a64::ldr_imm(8, host, 19, offset)
            } else {
                a64::str_imm(8, host, 19, offset)
            });
            index += 1;
        }
    }
    words
}

fn access_size_bits(size: u32) -> u32 {
    match size {
        1 => 0,
        2 => 1,
        4 => 2,
        8 => 3,
        _ => unreachable!("unsupported scalar memory width: {size}"),
    }
}

/// Ordered aligned access through the host address in x13.
#[cfg(not(feature = "turbo-weak-order"))]
fn tso_aligned_load(size: u32, dst: u32) -> u32 {
    0x38BF_C000 | (access_size_bits(size) << 30) | (13 << 5) | dst
}

#[cfg(not(feature = "turbo-weak-order"))]
fn tso_aligned_store(size: u32, value: u32) -> u32 {
    0x089F_FC00 | (access_size_bits(size) << 30) | (13 << 5) | value
}

/// Multi-byte TSO hit with the host address in x13. Each branch skips exactly
/// two words, so neither branch needs a label or a fixup.
#[cfg(not(feature = "turbo-weak-order"))]
fn emit_tso_access(asm: &mut Asm, size: u32, tag: u32, aligned: u32, unaligned: [u32; 2]) {
    // Keep the mask constant at each encoder call.
    let check = match size {
        2 => a64::and_imm(true, tag, 13, 1),
        4 => a64::and_imm(true, tag, 13, 3),
        8 => a64::and_imm(true, tag, 13, 7),
        _ => unreachable!("unsupported multi-byte TSO access: {size}"),
    };
    asm.words.extend_from_slice(&[
        check.unwrap(),
        a64::cbnz(true, tag, 3),
        aligned,
        a64::b(3),
        unaligned[0],
        unaligned[1],
    ]);
}

fn lse_al_word(opcode: u32, size: u32, rs: u32, rt: u32, rn: u32) -> u32 {
    opcode | (access_size_bits(size) << 30) | (1 << 23) | (1 << 22) | (rs << 16) | (rn << 5) | rt
}

fn casal_word(size: u32, expected: u32, replacement: u32, address: u32) -> u32 {
    0x08A0_7C00
        | (access_size_bits(size) << 30)
        | (1 << 22)
        | (1 << 15)
        | (expected << 16)
        | (address << 5)
        | replacement
}

impl<'e> Ctx<'e> {
    fn exit_before(&mut self) -> Label {
        if let Some(label) = self.exit_here {
            return label;
        }
        let label = self.asm.label();
        self.exits.push((
            label,
            self.rip,
            self.k,
            self.defined,
            xmm_home_mask(&self.home_dirty),
        ));
        self.exit_here = Some(label);
        label
    }

    /// TURBO_GEEKBENCH T6/T7/T8: a privileged/system instruction through `privileged_helper`
    /// (the port template's shape): gate on `ctx.privileged`, sync NZCV and the pinned GPRs
    /// into the state, call the helper with (kind, value/next-rip/long-form, rip), then:
    /// status 1 (a refusal) ends the run before the instruction (`EXIT_SLOW`, the general step
    /// answers); status 2 retired falling through and status 3 retired with `state.rip`
    /// final (SYSCALL/SYSRET), both leaving at the boundary after it (`EXIT_PRIVILEGED`) for
    /// the loop's machine effects. The block ends here either way.
    fn privileged_template(&mut self, insn: &Instruction) -> bool {
        use super::{
            PRIV_KIND_CR0, PRIV_KIND_CR2, PRIV_KIND_CR3, PRIV_KIND_CR4, PRIV_KIND_FAR,
            PRIV_KIND_FX, PRIV_KIND_LGDT, PRIV_KIND_LIDT, PRIV_KIND_POPF, PRIV_KIND_SGDT,
            PRIV_KIND_SIDT, PRIV_KIND_SWAPGS, PRIV_KIND_SYSCALL, PRIV_KIND_SYSRET, PRIV_KIND_X87,
            PRIV_KIND_XSAVE,
        };
        self.xmm_flush_invalidate();
        let exit = self.exit_before();
        let asm = &mut self.asm;
        asm.emit(a64::ldr_imm(8, T0, 21, super::CTX_PRIVILEGED));
        asm.cbz_to(true, T0, exit);

        let kind = match &insn.operation {
            Operation::WriteCr0 => PRIV_KIND_CR0,
            Operation::WriteCr0Rdi => super::PRIV_KIND_CR0_RDI,
            Operation::WriteCr4 | Operation::WriteCr4From(_) => PRIV_KIND_CR4,
            Operation::WriteControl { cr: 0, .. } => PRIV_KIND_CR0,
            Operation::WriteControl { cr: 2, .. } => PRIV_KIND_CR2,
            Operation::WriteCr3 | Operation::WriteCr3From(_) => PRIV_KIND_CR3,
            Operation::Swapgs => PRIV_KIND_SWAPGS,
            Operation::Syscall => PRIV_KIND_SYSCALL,
            Operation::Sysret => PRIV_KIND_SYSRET,
            Operation::FxsaveRipRelative(_)
            | Operation::Fxsave64RaxDisp8(_)
            | Operation::Fxsave64R12(_)
            | Operation::Fxrstor64RbxDisp8(_)
            | Operation::Fxrstor64RipRelative(_)
            | Operation::Fxrstor64Rdi(_)
            | Operation::Fxsave { .. }
            | Operation::Fxrstor { .. } => PRIV_KIND_FX,
            Operation::Xsave { .. } | Operation::Xrstor { .. } => PRIV_KIND_XSAVE,
            Operation::LoadGdtr { .. } => PRIV_KIND_LGDT,
            Operation::LoadIdtr { .. } => PRIV_KIND_LIDT,
            Operation::StoreGdtr { .. } => PRIV_KIND_SGDT,
            Operation::StoreIdtr { .. } => PRIV_KIND_SIDT,
            Operation::PopFlags => PRIV_KIND_POPF,
            Operation::Compat32(
                od_isa::compatibility32::CompatOperation::FarCall(_)
                | od_isa::compatibility32::CompatOperation::FarReturn { .. },
            ) => PRIV_KIND_FAR,
            Operation::X87 { .. }
            | Operation::X87Image { .. }
            | Operation::F2xm1
            | Operation::Fyl2x
            | Operation::Fptan
            | Operation::Fpatan
            | Operation::Fyl2xp1
            | Operation::Fsincos
            | Operation::Fsin
            | Operation::Fcos
            | Operation::Fwait => PRIV_KIND_X87,
            _ if is_x87_opcode(insn) => PRIV_KIND_X87,
            _ => unreachable!("privileged_template outside its plan admission"),
        };
        let value_src = match &insn.operation {
            Operation::WriteCr0 | Operation::WriteCr3 | Operation::WriteCr4 => Some(Register::Rax),
            Operation::WriteCr0Rdi => Some(Register::Rdi),
            Operation::WriteCr4From(src) | Operation::WriteCr3From(src) => Some(*src),
            Operation::WriteControl { cr: 0, src } | Operation::WriteControl { cr: 2, src } => {
                Some(*src)
            }
            _ => None,
        };
        let defined = self.defined;
        let here = (self.len - self.k) as u32;
        let rip = self.rip;
        let next = self.next_rip;
        // The value source's state offset (after `emit_pins(false)` the state copy is fresh
        // for pinned registers too).
        let value_off = value_src.map(|src| self.gpr_off(src));
        let exit_common = self.engine.exit_common;
        self.emit_defined(defined);
        let asm = &mut self.asm;
        asm.emit(a64::mrs_nzcv(16));
        asm.emit(a64::str_imm(8, 16, 21, super::CTX_NZCV));
        // PF/AF live in x26/x27 during a run (the ctx slots are stale until an exit stores
        // them): park them in the slots for the helper's flag sync, symmetrically to NZCV.
        asm.emit(a64::str_imm(8, 26, 21, super::CTX_PF));
        asm.emit(a64::str_imm(8, 27, 21, super::CTX_AF));
        // Definedness likewise: `emit_defined` transformed x24 in-register only, and the
        // helper reads its input definedness from the slot (review F1: without the park it
        // would read the run-entry value and the reload after the call would clobber the
        // in-block definedness for every kind, refusals included).
        asm.emit(a64::str_imm(8, 24, 21, super::CTX_DEFINED));
        emit_pins(asm, self.gpr, false);
        asm.emit(a64::mov_reg(true, 0, 21));
        asm.emit(a64::mov_reg(true, 1, 19));
        asm.emit(a64::movz(true, 2, kind as u32, 0));
        match value_off {
            Some(off) => {
                asm.emit(a64::ldr_imm(8, 3, 19, off));
            }
            None => {
                asm.emit(a64::movz(true, 3, 0, 0));
            }
        }
        // arg1: the next RIP (CR3, SYSRET); arg0 carries it for SYSCALL below.
        if kind == PRIV_KIND_CR3 || kind == PRIV_KIND_SYSRET {
            asm.mov_imm64(4, next);
        } else {
            asm.emit(a64::movz(true, 4, 0, 0));
        }
        if kind == PRIV_KIND_SYSCALL {
            asm.mov_imm64(3, next);
        }
        if kind == PRIV_KIND_SYSRET {
            let long_form = insn.operand_size == OperandSize::Qword;
            asm.emit(a64::movz(true, 3, u32::from(long_form), 0));
        }
        asm.mov_imm64(5, rip);
        asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_PRIV_HELPER));
        emit_restore_deferred_fpsr(asm);
        asm.emit(a64::blr(16));
        emit_pins(asm, self.gpr, true);
        asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_NZCV));
        asm.emit(a64::msr_nzcv(16));
        // The helper's definedness (the CR writes clear the arithmetic flags' definedness,
        // SYSCALL defines the FMASK bits) lives in `ctx.defined`; `exit_common` stores x24
        // back over it, so reload x24 from the slot the helper wrote. PF/AF likewise: the
        // helper synced the slots from the new RFLAGS, so reload x26/x27 from them.
        asm.emit(a64::ldr_imm(8, 24, 21, super::CTX_DEFINED));
        asm.emit(a64::ldr_imm(8, 26, 21, super::CTX_PF));
        asm.emit(a64::ldr_imm(8, 27, 21, super::CTX_AF));
        let retire_next = asm.label();
        asm.emit(a64::sub_imm(true, 16, 0, 2, false));
        asm.cbz_to(true, 16, retire_next);
        let retire_rip = asm.label();
        asm.emit(a64::sub_imm(true, 16, 0, 3, false));
        asm.cbz_to(true, 16, retire_rip);
        // Status 1: a refusal — the run ends before the instruction.
        asm.emit(a64::add_imm(true, 20, 20, here, false));
        asm.mov_imm64(EXIT_RIP, rip);
        asm.emit(a64::movz(true, 0, super::EXIT_SLOW as u32, 0));
        asm.b_abs(exit_common);
        asm.bind(retire_next);
        asm.emit(a64::add_imm(true, 20, 20, here - 1, false));
        asm.mov_imm64(EXIT_RIP, next);
        asm.emit(a64::movz(true, 0, super::EXIT_PRIVILEGED as u32, 0));
        asm.b_abs(exit_common);
        asm.bind(retire_rip);
        asm.emit(a64::add_imm(true, 20, 20, here - 1, false));
        asm.emit(a64::ldr_imm(8, 16, 19, self.engine.offsets.rip));
        asm.emit(a64::movz(true, 0, super::EXIT_PRIVILEGED as u32, 0));
        asm.b_abs(exit_common);
        true
    }

    fn gpr_off(&self, register: Register) -> u32 {
        self.gpr + 8 * register as u32
    }

    /// The register that holds the 64 bits of `register`: its pinned host register, or `scratch`
    /// loaded from the state.
    fn gpr_in(&mut self, register: Register, scratch: u32) -> u32 {
        match pin(register) {
            Some(host) => host,
            None => {
                let off = self.gpr_off(register);
                self.asm.emit(a64::ldr_imm(8, scratch, 19, off));
                scratch
            }
        }
    }

    /// The pinned host register of `view` when a write of the view is a write of the whole
    /// register: a qword view, or a dword view (the write zero-extends, in Compatibility32 as in
    /// long mode). The caller writes the zero-extended value into all 64 bits.
    fn full_dst(&self, view: RegisterView) -> Option<u32> {
        let host = pin(view.register())?;
        match view.size() {
            OperandSize::Qword | OperandSize::Dword => Some(host),
            _ => None,
        }
    }

    /// A register whose low `view.size()` bits are the value of a dword or qword view: the pinned
    /// register read in place (the bits above a dword are not specified), or `scratch` loaded
    /// zero-extended. A narrower view is always loaded.
    fn operand_in(&mut self, view: RegisterView, scratch: u32) -> u32 {
        if let Some(host) = pin(view.register())
            && matches!(view.size(), OperandSize::Dword | OperandSize::Qword)
        {
            return host;
        }
        self.load_reg(scratch, view);
        scratch
    }

    /// A register whose low `view.size()` bits are the value of the view, for a store of exactly
    /// those bytes: a pinned register read in place unless the view is a high byte.
    fn low_in(&mut self, view: RegisterView, scratch: u32) -> u32 {
        if let Some(host) = pin(view.register())
            && view.shift() == 0
        {
            return host;
        }
        self.load_reg(scratch, view);
        scratch
    }

    /// `rd` = the low `from` bytes of `rs` sign-extended to `to` (zero above a dword).
    fn sign_extend_into(&mut self, rd: u32, rs: u32, from: OperandSize, to: OperandSize) {
        let bits = size_bytes(from) * 8;
        let x64 = to == OperandSize::Qword;
        if bits == 64 {
            self.asm.emit(a64::mov_reg(true, rd, rs));
        } else {
            self.asm.emit(a64::sbfx(x64, rd, rs, 0, bits));
        }
    }

    /// ADDR = RSP - `bytes`.
    fn addr_below_rsp(&mut self, bytes: u32) {
        let rsp = self.gpr_in(Register::Rsp, ADDR);
        self.asm.emit(a64::sub_imm(true, ADDR, rsp, bytes, false));
    }

    /// The PUSHF/PUSHFD flags image into `rd`: the bits outside the arithmetic ones from the
    /// state slot, those from the host NZCV, PF and AF from x26/x27; VM and RF clear in the
    /// image (the Long64 PushFlags and compat Pushfd/Pushfw templates share it).
    fn flags_image(&mut self, rd: u32) {
        // RFLAGS: the bits outside the arithmetic ones from the state, those from the
        // host flags, PF and AF from x26/x27; VM and RF clear in the image.
        let rflags = self.engine.offsets.rflags;
        let asm = &mut self.asm;
        asm.emit(a64::ldr_imm(8, rd, 19, rflags));
        asm.mov_imm64(13, 0x00fc_ffff & !od_isa::ARITHMETIC_FLAGS);
        asm.emit(a64::and_reg(true, rd, rd, 13));
        asm.emit(a64::mrs_nzcv(15));
        asm.emit(a64::ubfx(false, 16, 15, 31, 1));
        asm.emit(a64::orr_reg_shift(true, rd, rd, 16, LSL, 7));
        asm.emit(a64::ubfx(false, 16, 15, 30, 1));
        asm.emit(a64::orr_reg_shift(true, rd, rd, 16, LSL, 6));
        asm.emit(a64::ubfx(false, 16, 15, 29, 1));
        asm.emit(a64::eor_imm(false, 16, 16, 1).unwrap());
        asm.emit(a64::orr_reg(true, rd, rd, 16));
        asm.emit(a64::ubfx(false, 16, 15, 28, 1));
        asm.emit(a64::orr_reg_shift(true, rd, rd, 16, LSL, 11));
        asm.emit(a64::eor_reg_shift(false, 16, 26, 26, a64::LSR, 4));
        asm.emit(a64::eor_reg_shift(false, 16, 16, 16, a64::LSR, 2));
        asm.emit(a64::eor_reg_shift(false, 16, 16, 16, a64::LSR, 1));
        asm.emit(a64::and_imm(false, 16, 16, 1).unwrap());
        asm.emit(a64::eor_imm(false, 16, 16, 1).unwrap());
        asm.emit(a64::orr_reg_shift(true, rd, rd, 16, LSL, 2));
        asm.emit(a64::and_imm(false, 16, 27, 0x10).unwrap());
        asm.emit(a64::orr_reg(true, rd, rd, 16));
    }

    /// TURBO_GEEKBENCH T10: the compat window gate — `offset_reg` holds the u32 segment
    /// offset (zero-extended); leaves before the instruction unless the run's window is
    /// modeled (not the `u64::MAX` sentinel in the base slot) and the whole `len`-byte
    /// access at that offset is inside its limit (`offset + len - 1 <= limit`, the
    /// interpreter's `operand_range`). On success `offset_reg` becomes the linear address
    /// (`base.wrapping_add(offset)` truncated to 32 bits, the interpreter's
    /// `operand_start`) — callers that still need the offset afterwards (the ESP stores of
    /// the push family) reload it from the register pin. For `len` above 1 it also leaves
    /// on the alignment-check condition (AC set in RFLAGS and CR0.AM set or CR0 unmodeled,
    /// misaligned offset — the interpreter's `alignment_check` after the range check;
    /// `operand_start`-only gates pass `len` 1 and skip it). Clobbers T0/T1/x13/x15; NZCV
    /// is preserved across the compares.
    fn compat_ss_gate(&mut self, offset_reg: u32, len: u32) {
        self.compat_window_gate(offset_reg, len, super::CTX_SS_BASE, super::CTX_SS_LIMIT);
    }

    /// `compat_ss_gate` over an arbitrary compat segment's ctx window slots.
    fn compat_window_gate(
        &mut self,
        mut offset_reg: u32,
        len: u32,
        base_const: u32,
        limit_const: u32,
    ) {
        let exit = self.exit_before();
        let asm = &mut self.asm;
        if offset_reg == T0 {
            // The gate's scratch is T0: park the offset in x13 for the compares (the
            // gate body never writes x13), or the limit check would read the base slot.
            asm.emit(a64::mov_reg(true, 13, T0));
            offset_reg = 13;
        }
        // The not-modeled sentinel in the base slot leaves before the instruction.
        asm.emit(a64::ldr_imm(8, T0, 21, base_const));
        asm.mov_imm64(T1, u64::MAX);
        asm.emit(a64::mrs_nzcv(15));
        asm.emit(a64::subs_reg(true, T0, T0, T1));
        let modeled = asm.label();
        asm.b_cond_to(Cond::Ne, modeled);
        asm.emit(a64::msr_nzcv(15));
        asm.b_to(exit);
        asm.bind(modeled);
        asm.emit(a64::msr_nzcv(15));
        asm.emit(a64::ldr_imm(8, T1, 21, limit_const));
        asm.emit(a64::add_imm(true, T0, offset_reg, len - 1, false));
        asm.emit(a64::mrs_nzcv(15));
        asm.emit(a64::subs_reg(true, T0, T0, T1));
        let pass = asm.label();
        asm.b_cond_to(Cond::Ls, pass);
        asm.emit(a64::msr_nzcv(15));
        asm.b_to(exit);
        asm.bind(pass);
        asm.emit(a64::msr_nzcv(15));
        if len > 1 {
            // #AC: AC from the state slot (the arith bits are not read), AM from the run's
            // CR0 snapshot (`control_reads` 0 conservatively counts as AM, as an unmodeled
            // CR0 does in the interpreter); a misaligned offset then leaves before the
            // instruction so the general step delivers #AC(0) itself.
            let rflags = self.engine.offsets.rflags;
            asm.emit(a64::ldr_imm(8, T0, 19, rflags));
            asm.emit(a64::ubfx(false, T0, T0, 18, 1));
            let aligned = asm.label();
            asm.cbz_to(true, T0, aligned);
            asm.emit(a64::ldr_imm(8, T1, 21, super::CTX_CONTROL_READS));
            asm.cbz_to(true, T1, exit);
            asm.emit(a64::ldr_imm(8, T1, 21, super::CTX_CR0_VALUE));
            asm.emit(a64::ubfx(false, T1, T1, 18, 1));
            asm.cbz_to(true, T1, aligned);
            // AM on: misalignment itself (`and` with len-1, 2 or 4) into T0; nonzero leaves.
            asm.emit(a64::and_imm(true, T0, offset_reg, u64::from(len - 1)).unwrap());
            asm.cbz_to(true, T0, aligned);
            asm.b_to(exit);
            asm.bind(aligned);
        }
        // The access must not cross the end of the 4 GiB linear space (the interpreter's
        // `operand_range` answers AddressOverflow there): base+offset+len-1 as u64
        // against u32::MAX leaves before the instruction.
        let asm = &mut self.asm;
        asm.emit(a64::ldr_imm(8, T0, 21, base_const));
        asm.emit(a64::add_reg(true, T0, T0, offset_reg, LSL, 0));
        asm.emit(a64::add_imm(true, T0, T0, len - 1, false));
        asm.mov_imm64(T1, u64::from(u32::MAX));
        asm.emit(a64::mrs_nzcv(15));
        asm.emit(a64::subs_reg(true, T0, T0, T1));
        let fits = asm.label();
        asm.b_cond_to(Cond::Ls, fits);
        asm.emit(a64::msr_nzcv(15));
        asm.b_to(exit);
        asm.bind(fits);
        asm.emit(a64::msr_nzcv(15));
        // Success: the offset becomes the linear address (32-bit wrap, zero-extended).
        asm.emit(a64::ldr_imm(8, T0, 21, base_const));
        asm.emit(a64::add_reg(true, offset_reg, offset_reg, T0, LSL, 0));
        asm.emit(a64::uxtw(offset_reg, offset_reg));
    }

    /// The signed DF step for a compat string index (`+size` or `-size` by the DF bit of the
    /// state slot) into T1.
    fn compat_df_step(&mut self, size: u32) {
        let rflags = self.engine.offsets.rflags;
        let asm = &mut self.asm;
        asm.emit(a64::ldr_imm(8, T1, 19, rflags));
        asm.emit(a64::ubfx(false, T1, T1, 10, 1));
        asm.emit(a64::lsl_imm(false, T1, T1, 1));
        asm.mov_imm64(13, 1);
        asm.emit(a64::sub_reg(false, T1, 13, T1, LSL, 0));
        asm.mov_imm64(13, u64::from(size));
        asm.emit(a64::mul(true, T1, T1, 13));
    }

    /// A compat string index register (`step_reg` from `compat_df_step`): low 32 bits plus
    /// the step, zero-extended back.
    fn compat_step_index(&mut self, register: Register, step_reg: u32) {
        self.load_gpr64(T0, register);
        self.asm.emit(a64::uxtw(T0, T0));
        self.asm.emit(a64::add_reg(true, T0, T0, step_reg, LSL, 0));
        self.asm.emit(a64::uxtw(T0, T0));
        self.store_gpr64(T0, register);
    }

    /// ESP (the low 32 bits of RSP, zero-extended) into `rd`.
    fn esp_in(&mut self, rd: u32) {
        self.load_gpr64(rd, Register::Rsp);
        self.asm.emit(a64::uxtw(rd, rd));
    }

    /// RSP = ADDR + `delta`, truncated to 32 bits (the compat stack step of `delta` bytes).
    fn esp_from_addr(&mut self, delta: u32) {
        if delta != 0 {
            self.asm.emit(a64::add_imm(true, ADDR, ADDR, delta, false));
            self.asm.emit(a64::uxtw(ADDR, ADDR));
        }
        self.store_gpr64(ADDR, Register::Rsp);
    }

    /// RSP = ADDR + `delta` (x13 is scratch).
    fn rsp_from_addr(&mut self, delta: i64) {
        match pin(Register::Rsp) {
            Some(host) => self.asm.add_any(host, ADDR, delta, 13),
            None => {
                self.asm.add_any(ADDR, ADDR, delta, 13);
                self.store_gpr64(ADDR, Register::Rsp);
            }
        }
    }

    fn load_reg(&mut self, rd: u32, view: RegisterView) {
        if let Some(host) = pin(view.register()) {
            let shift = u32::from(view.shift());
            match view.size() {
                OperandSize::Qword => self.asm.emit(a64::mov_reg(true, rd, host)),
                OperandSize::Dword => self.asm.emit(a64::mov_reg(false, rd, host)),
                OperandSize::Word => self.asm.emit(a64::ubfx(false, rd, host, 0, 16)),
                OperandSize::Byte => self.asm.emit(a64::ubfx(false, rd, host, shift, 8)),
            }
            return;
        }
        let off = self.gpr_off(view.register()) + u32::from(view.shift() / 8);
        let size = size_bytes(view.size());
        self.asm.emit(a64::ldr_imm(size, rd, 19, off));
    }

    /// Store `rs` into `view`; a dword view stores the zero-extended low half.
    fn store_reg(&mut self, rs: u32, view: RegisterView, zext32: bool) {
        if let Some(host) = pin(view.register()) {
            let shift = u32::from(view.shift());
            match view.size() {
                OperandSize::Qword => self.asm.emit(a64::mov_reg(true, host, rs)),
                OperandSize::Dword => {
                    // Already zero-extended: the whole register; otherwise the 32-bit move extends.
                    self.asm.emit(a64::mov_reg(zext32, host, rs));
                }
                OperandSize::Word => self.asm.emit(a64::bfxil(true, host, rs, 0, 16)),
                OperandSize::Byte => self.asm.emit(a64::bfi(true, host, rs, shift, 8)),
            }
            return;
        }
        let off = self.gpr_off(view.register()) + u32::from(view.shift() / 8);
        match view.size() {
            OperandSize::Qword => self.asm.emit(a64::str_imm(8, rs, 19, off)),
            OperandSize::Dword => {
                if !zext32 {
                    self.asm.emit(a64::uxtw(rs, rs));
                }
                self.asm.emit(a64::str_imm(8, rs, 19, off));
            }
            OperandSize::Word => self.asm.emit(a64::str_imm(2, rs, 19, off)),
            OperandSize::Byte => self.asm.emit(a64::str_imm(1, rs, 19, off)),
        }
    }

    fn load_gpr64(&mut self, rd: u32, register: Register) {
        if let Some(host) = pin(register) {
            self.asm.emit(a64::mov_reg(true, rd, host));
            return;
        }
        let off = self.gpr_off(register);
        self.asm.emit(a64::ldr_imm(8, rd, 19, off));
    }

    fn store_gpr64(&mut self, rs: u32, register: Register) {
        if let Some(host) = pin(register) {
            self.asm.emit(a64::mov_reg(true, host, rs));
            return;
        }
        let off = self.gpr_off(register);
        self.asm.emit(a64::str_imm(8, rs, 19, off));
    }

    fn mov_imm(&mut self, rd: u32, value: u64) {
        self.asm.mov_imm64(rd, value);
    }

    /// Effective address of `mem` (+ the GS base when `gs`) into ADDR.
    fn address(&mut self, mem: &MemoryOperand, gs: bool) {
        self.address_to(ADDR, mem, gs);
    }

    /// [`Self::address`] into `rd`. A base that is not pinned goes through ADDR and an index
    /// through x13, so `rd` may be the pinned register of the base or of the index.
    fn address_to(&mut self, rd: u32, mem: &MemoryOperand, gs: bool) {
        let scale_shift = match mem.scale {
            1 => 0,
            2 => 1,
            4 => 2,
            _ => 3,
        };
        match (mem.base, mem.index) {
            (AddressBase::NextRip, None) => {
                let value =
                    self.next_rip.wrapping_add_signed(mem.displacement) & mem.address_size.mask();
                self.mov_imm(rd, value);
            }
            (AddressBase::None, None) => {
                let value = (mem.displacement as u64) & mem.address_size.mask();
                self.mov_imm(rd, value);
            }
            (base, index) => {
                // The register that holds the sum so far (a pinned base is read in place).
                let mut have = None;
                match base {
                    AddressBase::Register(register) => {
                        have = Some(self.gpr_in(register, ADDR));
                    }
                    AddressBase::NextRip => {
                        self.mov_imm(ADDR, self.next_rip);
                        have = Some(ADDR);
                    }
                    AddressBase::None => {}
                }
                if let Some(index) = index {
                    let index = self.gpr_in(index, 13);
                    match have {
                        Some(base) => {
                            self.asm
                                .emit(a64::add_reg(true, rd, base, index, LSL, scale_shift))
                        }
                        None => self.asm.emit(a64::lsl_imm(true, rd, index, scale_shift)),
                    }
                    have = Some(rd);
                }
                let sum = match have {
                    Some(sum) => sum,
                    None => {
                        self.asm.emit(a64::movz(true, rd, 0, 0));
                        rd
                    }
                };
                self.asm.add_any(rd, sum, mem.displacement, 13);
                if mem.address_size == OperandSize::Dword {
                    self.asm.emit(a64::uxtw(rd, rd));
                }
            }
        }
        if gs {
            // The dedicated GS/FS variants stamp the segment in the operand; the base follows
            // it (a Flat stamp keeps the GS base of the original GS-only templates).
            let base = match mem.segment {
                od_isa::long_decode::MemorySegment::Fs => self.fs_base,
                _ => self.gs_base,
            };
            self.asm.emit(a64::ldr_imm(8, 13, 19, base));
            self.asm.emit(a64::add_reg(true, rd, rd, 13, LSL, 0));
        }
    }

    fn segmented_address(
        &mut self,
        mem: &MemoryOperand,
        segment: od_isa::long_decode::MemorySegment,
    ) {
        self.address(mem, false);
        let base = match segment {
            od_isa::long_decode::MemorySegment::Fs => self.fs_base,
            od_isa::long_decode::MemorySegment::Gs => self.gs_base,
            _ => return,
        };
        self.asm.emit(a64::ldr_imm(8, 13, 19, base));
        self.asm.emit(a64::add_reg(true, ADDR, ADDR, 13, LSL, 0));
    }
    /// TLB lookup of an access of `size` bytes at ADDR; on a hit x14 holds the addend. Branches to
    /// a slow stub on a miss.
    fn tlb_check(&mut self, size: u32, write: bool, slow: Label) {
        self.tlb_check_regs(TlbSpan::Scalar(size), write, slow, 14, 15);
    }

    fn tlb_check_regs(&mut self, span: TlbSpan, write: bool, slow: Label, addend: u32, tag: u32) {
        let asm = &mut self.asm;
        // A separate page shift is faster in several integer loops on M3.
        // Vector accesses can fold it into EOR and often skip the ADD too.
        let (size, fold_shift) = match span {
            TlbSpan::Scalar(size) => (size, false),
            TlbSpan::SinglePage => (1, true),
            TlbSpan::MaySplit128 => (16, true),
        };
        // The first byte selects the entry. Compare its tag to the page of
        // the last byte so a crossing still goes through the slow path.
        let last = if size > 1 {
            asm.emit(a64::add_imm(true, 13, ADDR, size - 1, false));
            13
        } else {
            ADDR
        };
        if !fold_shift {
            asm.emit(a64::lsr_imm(true, 13, last, 12));
        }
        asm.emit(a64::ubfx(true, addend, ADDR, 12, TLB_BITS));
        asm.emit(a64::add_reg(
            true,
            addend,
            if write { 23 } else { 22 },
            addend,
            LSL,
            5,
        ));
        asm.emit(a64::ldp(tag, addend, addend, 0));
        asm.emit(if fold_shift {
            a64::eor_reg_shift(true, tag, tag, last, a64::LSR, 12)
        } else {
            a64::eor_reg(true, tag, tag, 13)
        });
        asm.cbnz_to(true, tag, slow);
    }

    /// Load `size` bytes at ADDR into `dst` (zero-extended). `save`: temps live across the access.
    fn load_mem(&mut self, size: u32, dst: u32, save: &'static [u32]) {
        self.load_mem_with(size, dst, save, None);
    }

    fn load_mem_with(&mut self, size: u32, dst: u32, save: &'static [u32], mmio: Option<MmioRest>) {
        self.load_mem_preserving(size, dst, save, mmio, LoadPreserve::None);
    }

    fn load_mem_preserving(
        &mut self,
        size: u32,
        dst: u32,
        save: &'static [u32],
        mmio: Option<MmioRest>,
        preserve: LoadPreserve,
    ) {
        // A hit cannot clobber the homes. On a miss, the stub flushes
        // dirty homes and reloads all valid homes, even on the fault exit.
        let (home_valid, home_dirty) = match preserve {
            LoadPreserve::XmmHomes | LoadPreserve::ScalarFpChain => {
                (xmm_home_mask(&self.home_valid), self.home_dirty_mask())
            }
            LoadPreserve::None => {
                self.xmm_flush_invalidate();
                (0, 0)
            }
        };
        let slow = self.asm.label();
        let resume = self.asm.label();
        // Only scalar SSE loads have x10/x11 free instead of x14/x15.
        let (addend, tag, fp_on_miss) = if matches!(preserve, LoadPreserve::ScalarFpChain) {
            debug_assert!(dst == T1 && save.is_empty() && mmio.is_none());
            (10, 11, FpOnMiss::ScalarChain)
        } else {
            (14, 15, FpOnMiss::None)
        };
        self.tlb_check_regs(TlbSpan::Scalar(size), false, slow, addend, tag);
        self.load_mem_hit(size, dst, addend, tag);
        self.asm.bind(resume);
        let exit = self.exit_before();
        let tail = mmio.map(|rest| self.mmio_tail(rest));
        self.slow.push(SlowStub {
            fp_on_miss,
            cross128: None,
            entry: slow,
            resume,
            exit,
            op: u64::from(size) | if tail.is_some() { OP_MMIO } else { 0 },
            value: None,
            dst: Some(dst),
            save,
            rip: self.rip,
            mmio: tail,
            home_valid,
            home_dirty,
        });
    }

    /// Store the low `size` bytes of `value` at ADDR.
    fn store_mem(&mut self, size: u32, value: u32, save: &'static [u32]) {
        self.store_mem_with(size, value, save, false);
    }

    /// [`Self::store_mem`]; with `mmio` the store is the last effect of the instruction and may
    /// go to a device.
    fn store_mem_with(&mut self, size: u32, value: u32, save: &'static [u32], mmio: bool) {
        // TURBO_SSE S3: a miss calls the memory helper, which clobbers the homes.
        self.xmm_flush_invalidate();
        let slow = self.asm.label();
        let resume = self.asm.label();
        self.tlb_check(size, true, slow);
        self.store_mem_hit(size, value);
        self.asm.bind(resume);
        let exit = self.exit_before();
        let tail = mmio.then(|| self.mmio_tail(MmioRest::Store));
        self.slow.push(SlowStub {
            fp_on_miss: FpOnMiss::None,
            cross128: None,
            entry: slow,
            resume,
            exit,
            op: u64::from(size) | OP_WRITE | if tail.is_some() { OP_MMIO } else { 0 },
            value: Some(value),
            dst: None,
            save,
            rip: self.rip,
            mmio: tail,
            home_valid: 0,
            home_dirty: 0,
        });
    }

    /// Emit the TLB-hit load. The RCpc load requires a single base register, so TSO materializes
    /// the host address in x13; unaligned 2/4/8-byte loads use an ordinary host LDR followed by
    /// ISHLD, preserving x86's permitted split-access behavior. The tag register is free for
    /// the alignment check, which must preserve the guest flags in NZCV.
    fn load_mem_hit(&mut self, size: u32, dst: u32, addend: u32, tag: u32) {
        #[cfg(feature = "turbo-weak-order")]
        {
            // Sensitivity profile only: make ordinary TSO loads Relaxed on the host. Explicit
            // guest fence instructions are emitted by their own instruction handlers.
            let _ = tag;
            self.asm.emit(a64::ldr_reg(size, dst, ADDR, addend));
            return;
        }
        #[cfg(not(feature = "turbo-weak-order"))]
        {
            if self.memory_order == super::MemoryOrder::Relaxed {
                self.asm.emit(a64::ldr_reg(size, dst, ADDR, addend));
                return;
            }

            self.asm.emit(a64::add_reg(true, 13, ADDR, addend, LSL, 0));
            let aligned = tso_aligned_load(size, dst);
            if size == 1 {
                self.asm.emit(aligned);
                return;
            }
            emit_tso_access(
                &mut self.asm,
                size,
                tag,
                aligned,
                [a64::ldr_reg(size, dst, ADDR, addend), 0xD503_39BF], // LDR, DMB ISHLD
            );
        }
    }

    /// Emit the TLB-hit store. Aligned stores use STLR; unaligned stores use ISHST then the
    /// ordinary register-offset STR. Byte accesses cannot cross a 16-byte boundary.
    fn store_mem_hit(&mut self, size: u32, value: u32) {
        #[cfg(feature = "turbo-weak-order")]
        {
            // Sensitivity profile only: make ordinary TSO stores Relaxed on the host. Explicit
            // guest fence instructions are emitted by their own instruction handlers.
            self.asm.emit(a64::str_reg(size, value, ADDR, 14));
            return;
        }
        #[cfg(not(feature = "turbo-weak-order"))]
        {
            if self.memory_order == super::MemoryOrder::Relaxed {
                self.asm.emit(a64::str_reg(size, value, ADDR, 14));
                return;
            }

            self.asm.emit(a64::add_reg(true, 13, ADDR, 14, LSL, 0));
            let aligned = tso_aligned_store(size, value);
            if size == 1 {
                self.asm.emit(aligned);
                return;
            }
            emit_tso_access(
                &mut self.asm,
                size,
                15,
                aligned,
                [0xD503_3ABF, a64::str_reg(size, value, ADDR, 14)], // DMB ISHST, STR
            );
        }
    }

    /// The write of the value of a plain load in T0 into its register (nothing for a store): the
    /// main line and the end after a device access share it.
    fn load_end(&mut self, rest: MmioRest) {
        match rest {
            MmioRest::Store | MmioRest::Direct => {}
            MmioRest::Load(view) => self.store_reg(T0, view, true),
            MmioRest::Signed(size, view) => {
                if let Some(host) = self.full_dst(view) {
                    self.sign_extend_into(host, T0, size, view.size());
                    return;
                }
                match size {
                    OperandSize::Byte => self.asm.emit(a64::sxtb(T0, T0)),
                    OperandSize::Word => self.asm.emit(a64::sxth(T0, T0)),
                    OperandSize::Dword => self.asm.emit(a64::sxtw(T0, T0)),
                    OperandSize::Qword => {}
                }
                self.store_reg(T0, view, false);
            }
        }
    }

    /// S7-32: the out-of-line end of the current instruction after an access through a device.
    fn mmio_tail(&mut self, rest: MmioRest) -> Label {
        let label = self.asm.label();
        self.mmio_tails.push(MmioTail {
            label,
            rest,
            next: self.next_rip,
            k: self.k,
            defined: self.defined,
            homes: xmm_home_mask(&self.home_dirty),
        });
        label
    }

    /// To the block of the RIP in x0. The first way of the lookup table is probed here, so the
    /// indirect branch of a hit belongs to this site (the host predicts it per site, and a direct
    /// target has one answer); anything else goes to the shared stub. `index`: the set of a
    /// target known at translation. With parallel vCPUs the stub's stop check stays in the way.
    fn lookup_jump(&mut self, index: Option<u64>) {
        // The probe addresses a set as the lookup stub does: `index << 5` is the offset of a
        // set, and a set index known at translation is the immediate of one MOVZ.
        const _: () = assert!(
            std::mem::size_of::<super::LookupEntry>() * super::LOOKUP_WAYS == 1 << 5
                && super::LOOKUP_SIZE <= 1 << 16
        );
        let stub = self.engine.lookup_stub;
        if self.engine.guest_rip_hit_diagnostic_enabled() {
            // RIP-hit accounting observes one generated block per trampoline entry. Returning
            // here prevents the lookup stub from chaining into a second translated block before
            // the host records the retired prefix for this entry.
            self.asm.emit(a64::mov_reg(true, EXIT_RIP, 0));
            self.asm
                .emit(a64::movz(true, 0, super::EXIT_LOOKUP as u32, 0));
            self.asm.b_abs(self.engine.exit_common);
            return;
        }
        if self.memory_order == super::MemoryOrder::Tso {
            self.asm.b_abs(stub);
            return;
        }
        let miss = self.asm.label();
        match index {
            Some(index) => self.asm.emit(a64::movz(true, 9, index as u32, 0)),
            None => {
                self.asm
                    .emit(a64::eor_reg_shift(true, 9, 0, 0, a64::LSR, 12));
                self.asm
                    .emit(a64::and_imm(true, 9, 9, (super::LOOKUP_SIZE - 1) as u64).unwrap());
            }
        }
        // The table from the context (no host register holds it).
        self.asm.emit(a64::ldr_imm(8, 10, 21, super::CTX_LOOKUP));
        self.asm.emit(a64::add_reg(true, 9, 10, 9, LSL, 5));
        self.asm.emit(a64::ldp(10, 11, 9, 0));
        self.asm.emit(a64::eor_reg(true, 10, 10, 0));
        self.asm.cbnz_to(true, 10, miss);
        self.asm.emit(a64::br(11));
        self.asm.bind(miss);
        self.asm.b_abs(stub);
    }

    /// Branch to `kicked` when the TSO scheduler's stop byte is set.
    fn tso_stop_check(&mut self, kicked: Label) {
        self.asm.emit(a64::ldr_imm(8, 10, 21, super::CTX_STOP));
        self.asm.emit(0x3940_0000 | (10 << 5) | 11); // LDRB W11, [X10]
        self.asm.cbnz_to(false, 11, kicked);
    }

    /// Keep the fallthrough layout and the taken entry at their original offsets.
    /// Only the final lookup needs no space for a following direct branch.
    fn conditional_jump(&mut self, condition: ConditionCode, next: u64, target: u64) {
        let compact = next >> 12 == self.block_page && matches!(target >> 32, 0 | 0xffff_ffff);
        let taken = self.asm.label();
        self.branch_if(condition, taken);
        self.goto(next);
        self.asm.bind(taken);
        self.goto_with_layout(target, compact);
    }

    /// Jump to the code of guest `target`. A target on the linear page of the block is a link
    /// site: the engine overwrites the first word of its lookup path with a direct branch once
    /// the block of the target on the same physical page exists. The code of the target is then
    /// exactly the code a lookup hit would reach: the block runs from a validated translation of
    /// its linear page, generated code changes neither tables nor translated code without
    /// leaving to the loop, and the blocks of one physical page are dropped together. Any other
    /// target goes through [`Self::lookup_jump`].
    fn goto(&mut self, target: u64) {
        self.goto_with_layout(target, false);
    }

    fn goto_with_layout(&mut self, target: u64, compact: bool) {
        if self.chain && target >> 12 == self.block_page {
            if self.memory_order == super::MemoryOrder::Tso {
                // The scheduler's stop byte, as the lookup stub reads it: a kicked run takes the
                // lookup path, which leaves with `EXIT_KICK`.
                let kicked = self.asm.label();
                self.tso_stop_check(kicked);
                self.links.push((self.asm.words.len(), target));
                if !compact && matches!(target >> 32, 0 | 0xffff_ffff) {
                    // Preserve the spacing of short jumps on M3 when MOVZ
                    // or MOVN plus at most one MOVK can form the target.
                    self.mov_imm(0, target);
                    self.asm.b_abs(self.engine.lookup_stub);
                } else {
                    // Unresolved links fall through to the same lookup as a
                    // kick. Once linked, a kick skips the direct branch.
                    self.asm.emit(a64::nop());
                }
                self.asm.bind(kicked);
            } else {
                self.links.push((self.asm.words.len(), target));
            }
        }
        self.mov_imm(0, target);
        if self.chain && target >> 12 == self.block_page {
            // A link site: patched into a direct branch once the target is translated.
            self.asm.b_abs(self.engine.lookup_stub);
            if !compact && self.memory_order == super::MemoryOrder::Tso {
                // Keep TSO block spacing on M3. This word is after an unconditional branch.
                self.asm.emit(a64::nop());
            }
        } else {
            let index = (target ^ (target >> 12)) & (super::LOOKUP_SIZE as u64 - 1);
            self.lookup_jump(Some(index));
        }
    }

    fn emit_defined(&mut self, defined: Defined) {
        if defined == Defined::IDENTITY {
            return;
        }
        if defined.keep == 0 {
            self.asm.mov_imm32(24, defined.set as u32);
            return;
        }
        if defined.keep != od_isa::ARITHMETIC_FLAGS {
            let clear = od_isa::ARITHMETIC_FLAGS & !defined.keep;
            self.asm.mov_imm32(T2, clear as u32);
            self.asm.emit(a64::bic_reg(true, 24, 24, T2));
        }
        if defined.set != 0 {
            self.asm.mov_imm32(T2, defined.set as u32);
            self.asm.emit(a64::orr_reg(true, 24, 24, T2));
        }
    }

    // ---- flags -------------------------------------------------------------------------------

    /// Flag-setting ADD/SUB family of `a` and `b`; with `live` the flags (the result into x26, AF
    /// into x27) and the result into `out`, without `live` only the result into `out` (nothing
    /// with `out` none). `out` may be `a` or `b` (written after their last read). 8/16-bit
    /// operands are zero-extended values; the bits of a dword operand above bit 31 may be
    /// anything (a pinned register read in place).
    fn arith_flags(
        &mut self,
        kind: ArithmeticKind,
        size: OperandSize,
        a: u32,
        b: u32,
        live: bool,
        out: Option<u32>,
    ) {
        let x64 = size == OperandSize::Qword;
        let asm = &mut self.asm;
        let narrow = matches!(size, OperandSize::Byte | OperandSize::Word);
        let shift = match size {
            OperandSize::Byte => 24,
            OperandSize::Word => 16,
            _ => 0,
        };
        let subtract = matches!(
            kind,
            ArithmeticKind::Sub
                | ArithmeticKind::Cmp
                | ArithmeticKind::Sbb
                | ArithmeticKind::Dec
                | ArithmeticKind::Neg
        );
        if !live {
            // Result only (x26 is not touched: the flags of this instruction are dead).
            let Some(r) = out else {
                return;
            };
            match kind {
                ArithmeticKind::Add => asm.emit(a64::add_reg(x64, r, a, b, LSL, 0)),
                ArithmeticKind::Sub | ArithmeticKind::Cmp => {
                    asm.emit(a64::sub_reg(x64, r, a, b, LSL, 0))
                }
                ArithmeticKind::Inc => asm.emit(a64::add_imm(x64, r, a, 1, false)),
                ArithmeticKind::Dec => asm.emit(a64::sub_imm(x64, r, a, 1, false)),
                ArithmeticKind::Neg => asm.emit(a64::sub_reg(x64, r, XZR, a, LSL, 0)),
                ArithmeticKind::Adc => {
                    asm.emit(a64::cfinv());
                    asm.emit(a64::adc(x64, r, a, b));
                    asm.emit(a64::cfinv());
                }
                ArithmeticKind::Sbb => asm.emit(a64::sbc(x64, r, a, b)),
            }
            return;
        }
        // Old NZCV for INC/DEC (CF kept).
        if matches!(kind, ArithmeticKind::Inc | ArithmeticKind::Dec) {
            asm.emit(a64::mrs_nzcv(16));
        }
        let (la, lb) = if narrow {
            match kind {
                ArithmeticKind::Inc | ArithmeticKind::Dec => {
                    asm.emit(a64::lsl_imm(false, 13, a, shift));
                    asm.emit(a64::movz(false, 14, 1 << (shift - 16), 1));
                    (13, 14)
                }
                ArithmeticKind::Neg => {
                    asm.emit(a64::lsl_imm(false, 14, a, shift));
                    (XZR, 14)
                }
                ArithmeticKind::Adc => {
                    // REG-PIN stage 4: the carry in enters at bit 0, so the bits below the operand
                    // are all ones: a carry in of 1 runs through them into bit `shift` (and leaves
                    // them zero), one of 0 leaves them ones. C, V and N are the narrow ones; Z is
                    // set again from the narrow result below.
                    asm.emit(a64::lsl_imm(false, 13, a, shift));
                    asm.emit(a64::orr_imm(false, 13, 13, (1u64 << shift) - 1).unwrap());
                    asm.emit(a64::lsl_imm(false, 14, b, shift));
                    (13, 14)
                }
                // SBB: a borrow in of 1 runs through the zero bits below the operands into bit
                // `shift` (and leaves them ones): C, V and N are the narrow ones, Z is set again.
                _ => {
                    asm.emit(a64::lsl_imm(false, 13, a, shift));
                    asm.emit(a64::lsl_imm(false, 14, b, shift));
                    (13, 14)
                }
            }
        } else {
            match kind {
                ArithmeticKind::Neg => (XZR, a),
                _ => (a, b),
            }
        };
        let fx = x64; // flag op width
        let dst = if narrow { 15 } else { 26 };
        match kind {
            ArithmeticKind::Add => {
                asm.emit(a64::adds_reg(fx, dst, la, lb));
                asm.emit(a64::cfinv());
            }
            ArithmeticKind::Sub | ArithmeticKind::Cmp | ArithmeticKind::Neg => {
                asm.emit(a64::subs_reg(fx, dst, la, lb));
            }
            ArithmeticKind::Inc => {
                if narrow {
                    asm.emit(a64::adds_reg(false, dst, la, lb));
                } else {
                    asm.emit(a64::adds_imm(fx, dst, la, 1, false));
                }
                asm.emit(a64::rmif(16, 28, 2));
            }
            ArithmeticKind::Dec => {
                if narrow {
                    asm.emit(a64::subs_reg(false, dst, la, lb));
                } else {
                    asm.emit(a64::subs_imm(fx, dst, la, 1, false));
                }
                asm.emit(a64::rmif(16, 28, 2));
            }
            ArithmeticKind::Adc => {
                asm.emit(a64::cfinv());
                asm.emit(a64::adcs(fx, dst, la, lb));
                asm.emit(a64::cfinv());
            }
            ArithmeticKind::Sbb => {
                asm.emit(a64::sbcs(fx, dst, la, lb));
            }
        }
        if narrow {
            asm.emit(a64::lsr_imm(false, 26, 15, shift));
            if matches!(kind, ArithmeticKind::Adc | ArithmeticKind::Sbb) {
                // Z = (narrow result = 0): bit 63 of result - 1 (the result is zero-extended)
                // into Z, C, V and N kept.
                asm.emit(a64::sub_imm(true, 14, 26, 1, false));
                asm.emit(a64::rmif(14, 61, 0b0100));
            }
        }
        let _ = subtract;
        // AF: bit 4 of a ^ b ^ result (b is 1 for INC/DEC, a is 0 for NEG).
        match kind {
            ArithmeticKind::Inc | ArithmeticKind::Dec => {
                asm.emit(a64::eor_imm(true, 27, a, 1).unwrap());
                asm.emit(a64::eor_reg(true, 27, 27, 26));
            }
            ArithmeticKind::Neg => {
                asm.emit(a64::eor_reg(true, 27, a, 26));
            }
            _ => {
                asm.emit(a64::eor_reg(true, 27, a, b));
                asm.emit(a64::eor_reg(true, 27, 27, 26));
            }
        }
        // The result for the write-back (after the last read of `a` and `b`).
        if let Some(out) = out {
            asm.emit(a64::mov_reg(true, out, 26));
        }
    }

    /// AND/OR/XOR/TEST of `a` and `b` into `out` (none: flags only); with `live` the flags
    /// (CF = OF = 0, SZP of the result; ANDS for 32/64-bit AND/TEST). `out` may be `a` or `b`.
    fn logic(
        &mut self,
        kind: LogicKind,
        size: OperandSize,
        a: u32,
        b: u32,
        live: bool,
        out: Option<u32>,
    ) {
        let x64 = size == OperandSize::Qword;
        let asm = &mut self.asm;
        let r = if live {
            26
        } else {
            match out {
                Some(r) => r,
                None => return,
            }
        };
        let wide = matches!(size, OperandSize::Dword | OperandSize::Qword);
        match kind {
            LogicKind::And | LogicKind::Test if live && wide => {
                // ANDS: N and Z of the result, C = V = 0.
                asm.emit(a64::ands_reg(x64, 26, a, b));
                asm.emit(a64::cfinv());
                if let Some(out) = out {
                    asm.emit(a64::mov_reg(true, out, 26));
                }
                return;
            }
            LogicKind::And | LogicKind::Test => asm.emit(a64::and_reg(x64, r, a, b)),
            LogicKind::Or => asm.emit(a64::orr_reg(x64, r, a, b)),
            LogicKind::Xor => asm.emit(a64::eor_reg(x64, r, a, b)),
            LogicKind::Not => {
                asm.emit(a64::mvn(x64, r, a));
                if let Some(mask) = match size {
                    OperandSize::Byte => Some(0xffu64),
                    OperandSize::Word => Some(0xffff),
                    _ => None,
                } {
                    asm.emit(a64::and_imm(false, r, r, mask).unwrap());
                }
                if live && let Some(out) = out {
                    asm.emit(a64::mov_reg(true, out, 26));
                }
                return;
            }
        }
        if live {
            match size {
                OperandSize::Byte => {
                    asm.emit(a64::lsl_imm(false, 13, 26, 24));
                    asm.emit(a64::tst_reg(false, 13, 13));
                }
                OperandSize::Word => {
                    asm.emit(a64::lsl_imm(false, 13, 26, 16));
                    asm.emit(a64::tst_reg(false, 13, 13));
                }
                _ => asm.emit(a64::tst_reg(x64, 26, 26)),
            }
            asm.emit(a64::cfinv());
            if let Some(out) = out {
                asm.emit(a64::mov_reg(true, out, 26));
            }
        }
    }

    /// x`rd` bit 0 = XOR of the low 8 bits of x26 (odd parity of the PF source).
    fn parity_bit(&mut self, rd: u32) {
        let asm = &mut self.asm;
        asm.emit(a64::eor_reg_shift(false, rd, 26, 26, a64::LSR, 4));
        asm.emit(a64::eor_reg_shift(false, rd, rd, rd, a64::LSR, 2));
        asm.emit(a64::eor_reg_shift(false, rd, rd, rd, a64::LSR, 1));
    }

    fn branch_if(&mut self, condition: ConditionCode, taken: Label) {
        match arm_cond(condition) {
            Some(cond) => self.asm.b_cond_to(cond, taken),
            None => {
                self.parity_bit(13);
                if condition == ConditionCode::Parity {
                    self.asm.tbz_to(13, 0, taken);
                } else {
                    self.asm.tbnz_to(13, 0, taken);
                }
            }
        }
    }

    /// `rd` = 1 when `condition` holds on the guest flags, else 0 (host flags kept).
    fn cond_value(&mut self, condition: ConditionCode, rd: u32) {
        match arm_cond(condition) {
            Some(cond) => self.asm.emit(a64::cset(false, rd, cond)),
            None => {
                self.parity_bit(rd);
                self.asm.emit(a64::and_imm(false, rd, rd, 1).unwrap());
                if condition == ConditionCode::Parity {
                    self.asm.emit(a64::eor_imm(false, rd, rd, 1).unwrap());
                }
            }
        }
    }

    /// BT/BTS/BTR/BTC with a register base, or a memory base and an immediate offset; with
    /// `atomic` (S7-32 J1b: the LOCK forms, a memory destination) the access is the locked walk of
    /// [`Self::rmw_check`].
    fn bit(
        &mut self,
        kind: od_isa::long_decode::BitKind,
        dst: Operand,
        offset: od_isa::long_decode::BitOffset,
        live_after: u8,
        atomic: bool,
    ) -> bool {
        use od_isa::long_decode::{BitKind, BitOffset};
        let size = match dst {
            Operand::Register(view) => view.size(),
            Operand::Memory(mem) => mem.size,
            Operand::Immediate(_) => return false,
        };
        let width = size_bytes(size) * 8;
        let x64 = size == OperandSize::Qword;
        if atomic {
            // S7-32 J1b: LOCK BTS/BTR/BTC m, r/imm8 (SDM Vol. 2A "BTS", "BTR", "BTC"): the element
            // the offset selects (a register offset: the signed offset / width elements from the
            // operand, the bit offset mod width; an immediate: the bit imm8 mod width of the
            // operand itself), read, changed and written back through its write-TLB entry (one
            // vCPU runs turbo: a plain load and store are atomic for the guest, plan D4); CF is
            // the old bit. A miss makes the locked walk and starts the instruction again.
            let Operand::Memory(mem) = dst else {
                return false;
            };
            if !mem_ok(&mem) || kind == BitKind::Test {
                return false;
            }
            let bytes = size_bytes(size);
            let start = self.begin_rmw();
            match offset {
                BitOffset::Register(view) => {
                    self.load_reg(17, view);
                    match view.size() {
                        OperandSize::Dword => self.asm.emit(a64::sxtw(17, 17)),
                        OperandSize::Word => self.asm.emit(a64::sxth(17, 17)),
                        _ => {}
                    }
                    self.address(&mem, false);
                    let asm = &mut self.asm;
                    asm.emit(a64::asr_imm(true, 16, 17, width.trailing_zeros()));
                    asm.emit(a64::add_reg(
                        true,
                        ADDR,
                        ADDR,
                        16,
                        LSL,
                        bytes.trailing_zeros(),
                    ));
                    asm.emit(a64::and_imm(true, 17, 17, u64::from(width - 1)).unwrap());
                }
                BitOffset::Immediate(_) => self.address(&mem, false),
            }
            self.rmw_check(bytes, start);
            // ADDR becomes the host address (no slow path after this point).
            let asm = &mut self.asm;
            asm.emit(a64::add_reg(true, ADDR, ADDR, 14, LSL, 0));
            #[cfg(not(feature = "turbo-nonatomic-lock"))]
            if self.memory_order == super::MemoryOrder::Tso {
                if let BitOffset::Immediate(value) = offset {
                    asm.emit(a64::movz(false, 17, u32::from(value) & (width - 1), 0));
                }
                asm.emit(a64::movz(true, 16, 1, 0));
                asm.emit(a64::lslv(true, 16, 16, 17));
                let opcode = match kind {
                    BitKind::Set => 0x3820_3000,   // LDSETAL
                    BitKind::Reset => 0x3820_1000, // LDCLRAL
                    _ => 0x3820_2000,              // LDEORAL
                };
                asm.emit(lse_al_word(opcode, bytes, 16, T0, ADDR));
                asm.emit(a64::lsrv(true, T1, T0, 17));
                asm.emit(a64::and_imm(false, T1, T1, 1).unwrap());
                if live_after & F_CF != 0 {
                    asm.emit(a64::eor_imm(false, T1, T1, 1).unwrap());
                    asm.emit(a64::rmif(T1, 63, 2));
                }
                return true;
            }
            asm.emit(a64::ldr_imm(bytes, T0, ADDR, 0));
            if let BitOffset::Immediate(value) = offset {
                asm.emit(a64::movz(false, 17, u32::from(value) & (width - 1), 0));
            }
            // T1 = old bit, x16 = mask, T2 = the new element.
            asm.emit(a64::lsrv(true, T1, T0, 17));
            asm.emit(a64::and_imm(false, T1, T1, 1).unwrap());
            asm.emit(a64::movz(true, 16, 1, 0));
            asm.emit(a64::lslv(true, 16, 16, 17));
            asm.emit(match kind {
                BitKind::Set => a64::orr_reg(x64, T2, T0, 16),
                BitKind::Reset => a64::bic_reg(x64, T2, T0, 16),
                _ => a64::eor_reg(x64, T2, T0, 16),
            });
            asm.emit(a64::str_imm(bytes, T2, ADDR, 0));
            if live_after & F_CF != 0 {
                // C (ARM sense) = !CF.
                asm.emit(a64::eor_imm(false, T1, T1, 1).unwrap());
                asm.emit(a64::rmif(T1, 63, 2));
            }
            return true;
        }
        if let (Operand::Memory(mem), BitOffset::Register(view)) = (dst, offset) {
            // The signed offset picks the element: floor(offset / width) elements from the
            // operand, the bit is offset mod width (Euclidean, a power of two).
            if !mem_ok(&mem) {
                return false;
            }
            let log_width = width.trailing_zeros();
            let log_bytes = size_bytes(size).trailing_zeros();
            self.load_reg(17, view);
            match view.size() {
                OperandSize::Dword => self.asm.emit(a64::sxtw(17, 17)),
                OperandSize::Word => self.asm.emit(a64::sxth(17, 17)),
                _ => {}
            }
            self.address(&mem, false);
            let asm = &mut self.asm;
            asm.emit(a64::asr_imm(true, 16, 17, log_width));
            asm.emit(a64::add_reg(true, ADDR, ADDR, 16, LSL, log_bytes));
            asm.emit(a64::and_imm(true, 17, 17, u64::from(width - 1)).unwrap());
            self.load_mem(size_bytes(size), T0, &[17]);
            let asm = &mut self.asm;
            asm.emit(a64::lsrv(true, T1, T0, 17));
            asm.emit(a64::and_imm(false, T1, T1, 1).unwrap());
            asm.emit(a64::movz(true, 16, 1, 0));
            asm.emit(a64::lslv(true, 16, 16, 17));
            match kind {
                BitKind::Test => {}
                BitKind::Set => asm.emit(a64::orr_reg(x64, T2, T0, 16)),
                BitKind::Reset => asm.emit(a64::bic_reg(x64, T2, T0, 16)),
                BitKind::Complement => asm.emit(a64::eor_reg(x64, T2, T0, 16)),
            }
            if kind != BitKind::Test {
                self.store_mem(size_bytes(size), T2, &[T1]);
            }
            if live_after & F_CF != 0 {
                let asm = &mut self.asm;
                asm.emit(a64::eor_imm(false, T1, T1, 1).unwrap());
                asm.emit(a64::rmif(T1, 63, 2));
            }
            return true;
        }
        // The base into T0 first (memory: a fault exits before anything changes); the TLB check
        // uses x13-x15, so the offset goes to x17 after it.
        match dst {
            Operand::Register(view) => self.load_reg(T0, view),
            Operand::Memory(mem) => {
                if !mem_ok(&mem) {
                    return false;
                }
                self.address(&mem, false);
                self.load_mem(size_bytes(size), T0, &[]);
            }
            Operand::Immediate(_) => return false,
        }
        match offset {
            BitOffset::Register(view) => {
                self.load_reg(17, view);
                self.asm
                    .emit(a64::and_imm(false, 17, 17, u64::from(width - 1)).unwrap());
            }
            BitOffset::Immediate(value) => {
                self.asm
                    .emit(a64::movz(false, 17, u32::from(value) & (width - 1), 0));
            }
        }
        let asm = &mut self.asm;
        // T1 = old bit, x16 = mask.
        asm.emit(a64::lsrv(true, T1, T0, 17));
        asm.emit(a64::and_imm(false, T1, T1, 1).unwrap());
        asm.emit(a64::movz(true, 16, 1, 0));
        asm.emit(a64::lslv(true, 16, 16, 17));
        let writes = kind != BitKind::Test;
        match kind {
            BitKind::Test => {}
            BitKind::Set => asm.emit(a64::orr_reg(x64, T2, T0, 16)),
            BitKind::Reset => asm.emit(a64::bic_reg(x64, T2, T0, 16)),
            BitKind::Complement => asm.emit(a64::eor_reg(x64, T2, T0, 16)),
        }
        if writes {
            match dst {
                Operand::Register(view) => self.store_reg(T2, view, true),
                Operand::Memory(_) => self.store_mem(size_bytes(size), T2, &[T1]),
                Operand::Immediate(_) => return false,
            }
        }
        if live_after & F_CF != 0 {
            // C (ARM sense) = !CF.
            let asm = &mut self.asm;
            asm.emit(a64::eor_imm(false, T1, T1, 1).unwrap());
            asm.emit(a64::rmif(T1, 63, 2));
        }
        true
    }

    /// T2 = T0 * T1 truncated to `size` (any width); with `live` CF = OF = overflow.
    fn imul_into(&mut self, size: OperandSize, live: bool) {
        let asm = &mut self.asm;
        if size == OperandSize::Qword {
            asm.emit(a64::mul(true, T2, T0, T1));
            if live {
                asm.emit(a64::smulh(13, T0, T1));
                asm.emit(a64::eor_reg_shift(true, 13, 13, T2, a64::ASR, 63));
            }
        } else if matches!(size, OperandSize::Byte | OperandSize::Word) {
            // Narrow IMUL: sign-extend both operands (loaded zero-extended) to 64 bits and
            // multiply; the caller's partial store keeps the low bits, and the overflow
            // test compares the product with its sign-extended low half.
            let bits = size_bytes(size) * 8;
            asm.emit(a64::sbfx(true, T0, T0, 0, bits));
            asm.emit(a64::sbfx(true, T1, T1, 0, bits));
            asm.emit(a64::mul(true, T2, T0, T1));
            if live {
                asm.emit(a64::sbfx(true, 13, T2, 0, bits));
                asm.emit(a64::eor_reg(true, 13, 13, T2));
            }
        } else {
            asm.emit(a64::smull(T2, T0, T1));
            if live {
                asm.emit(a64::sxtw(13, T2));
                asm.emit(a64::eor_reg(true, 13, 13, T2));
            }
            asm.emit(a64::uxtw(T2, T2));
        }
        if live {
            asm.emit(a64::clz(true, 14, 13));
            asm.emit(a64::lsr_imm(true, 14, 14, 6));
            asm.emit(a64::eor_imm(false, 15, 14, 1).unwrap());
            asm.emit(a64::orr_reg_shift(false, 15, 15, 14, LSL, 1));
            asm.emit(a64::rmif(15, 0, 3));
        }
    }

    fn begin_rmw(&mut self) -> Label {
        // A miss may call a helper that clobbers XMM homes. Canonicalize before the retry target,
        // so retries cannot overwrite the saved guest values with clobbered host registers.
        self.xmm_flush_invalidate();
        let start = self.asm.label();
        self.asm.bind(start);
        start
    }

    /// The write TLB for a read-modify-write of `bytes` at ADDR (x14 = addend on a hit). A miss
    /// makes the locked walk of the general path (accessed and dirty bits) and starts the
    /// instruction again at `restart`; a refusal exits before it. The access after it is a plain
    /// load and store through the host address: atomic for the guest because one vCPU runs turbo
    /// (plan J1, contract 4.7 and D4; LSE atomics come with turbo on several vCPUs, S8-24).
    fn rmw_check(&mut self, bytes: u32, restart: Label) {
        let slow = self.asm.label();
        self.tlb_check(bytes, true, slow);
        if self.memory_order == super::MemoryOrder::Tso && bytes > 1 {
            // Locked operations are routed to the general split-lock path when their guest
            // address is unaligned. The TLB hit offset preserves page alignment.
            let exit = self.exit_before();
            self.asm
                .emit(a64::and_imm(true, 15, ADDR, u64::from(bytes - 1)).unwrap());
            self.asm.cbnz_to(true, 15, exit);
        }
        let exit = self.exit_before();
        self.slow.push(SlowStub {
            fp_on_miss: FpOnMiss::None,
            cross128: None,
            entry: slow,
            resume: restart,
            exit,
            op: u64::from(bytes) | OP_WRITE | super::OP_ATOMIC,
            value: None,
            dst: None,
            save: &[],
            rip: self.rip,
            mmio: None,
            home_valid: 0,
            home_dirty: 0,
        });
    }

    /// Emit the fast TSO path for a non-LOCK INC/DEC with an immediate source.
    /// T1 is scratch (the read addend), not an operand: INC/DEC compute ignores it.
    /// On failure the emitted code falls through before any data access; the returned label
    /// joins after the caller's original slow path. ADDR and NZCV remain intact on failure.
    #[cfg(not(feature = "turbo-weak-order"))]
    fn tso_inc_dec_dual_tlb(
        &mut self,
        kind: AluKind,
        size: OperandSize,
        bytes: u32,
        live: bool,
    ) -> Label {
        // Both TLB hits must describe the same aligned host access. All tests
        // preserve ADDR and NZCV; a miss resumes the original path before access.
        self.xmm_flush_invalidate();
        let fallback = self.asm.label();
        let done = self.asm.label();
        self.asm.emit(a64::ubfx(true, 13, ADDR, 12, TLB_BITS));
        self.asm.emit(a64::add_reg(true, 14, 22, 13, LSL, 5));
        self.asm.emit(a64::add_reg(true, 15, 23, 13, LSL, 5));
        self.asm.emit(a64::ldp(T0, T1, 14, 0));
        self.asm.emit(a64::ldp(16, 17, 15, 0));
        self.asm.emit(a64::lsr_imm(true, 13, ADDR, 12));
        self.asm.emit(a64::eor_reg(true, T0, T0, 13));
        self.asm.emit(a64::eor_reg(true, 16, 16, 13));
        self.asm.emit(a64::eor_reg(true, 17, 17, T1));
        self.asm.cbnz_to(true, T0, fallback);
        self.asm.cbnz_to(true, 16, fallback);
        self.asm.cbnz_to(true, 17, fallback);
        if bytes > 1 {
            self.asm
                .emit(a64::and_imm(true, 15, ADDR, u64::from(bytes - 1)).unwrap());
            self.asm.cbnz_to(true, 15, fallback);
        }
        self.asm.emit(a64::add_reg(true, 13, ADDR, T1, LSL, 0));
        if bytes > 1 {
            self.asm
                .emit(a64::and_imm(true, 15, 13, u64::from(bytes - 1)).unwrap());
            self.asm.cbnz_to(true, 15, fallback);
        }
        self.asm.emit(tso_aligned_load(bytes, T0));
        self.compute(kind, size, T0, T1, false, Some(T2));
        self.asm.emit(tso_aligned_store(bytes, T2));
        if live {
            self.compute(kind, size, T0, T1, true, None);
        }
        self.asm.b_to(done);
        self.asm.bind(fallback);
        done
    }

    /// An ALU operation on `dst` and `src` of `size` (memory through the GS base with `gs`; a
    /// memory destination through the locked walk with `atomic`).
    fn alu(
        &mut self,
        kind: AluKind,
        dst: Operand,
        src: Operand,
        size: OperandSize,
        gs: bool,
        atomic: bool,
        live_after: u8,
    ) -> bool {
        let writes = !matches!(
            kind,
            AluKind::Arith(ArithmeticKind::Cmp) | AluKind::Logic(LogicKind::Test)
        );
        let live = match kind {
            AluKind::Arith(_) => live_after != 0,
            AluKind::Logic(_) => live_after & (F_ALL & !F_AF) != 0,
        };
        let not = kind == AluKind::Logic(LogicKind::Not);
        match dst {
            Operand::Register(view) => {
                // A pinned destination of a full write takes the result itself.
                let out = if writes { self.full_dst(view) } else { None };
                let mut b = T1;
                if !not {
                    match src {
                        Operand::Register(view) => b = self.operand_in(view, T1),
                        Operand::Immediate(value) => {
                            let value = value & size.mask();
                            // ADD/SUB of a small constant with dead flags: one instruction.
                            let add = match kind {
                                AluKind::Arith(ArithmeticKind::Add) => Some(true),
                                AluKind::Arith(ArithmeticKind::Sub) => Some(false),
                                _ => None,
                            };
                            let negated = value.wrapping_neg() & size.mask();
                            if let (Some(host), Some(add), false) = (out, add, live)
                                && (value < 4096 || negated < 4096)
                            {
                                let x64 = size == OperandSize::Qword;
                                let (add, imm) = if value < 4096 {
                                    (add, value as u32)
                                } else {
                                    (!add, negated as u32)
                                };
                                self.asm.emit(if add {
                                    a64::add_imm(x64, host, host, imm, false)
                                } else {
                                    a64::sub_imm(x64, host, host, imm, false)
                                });
                                return true;
                            }
                            self.mov_imm(T1, value);
                        }
                        Operand::Memory(mem) => {
                            if !mem_ok_seg(&mem)
                                && !(gs
                                    && matches!(
                                        mem.address_size,
                                        OperandSize::Qword | OperandSize::Dword
                                    ))
                            {
                                return false;
                            }
                            self.address(
                                &mem,
                                gs || matches!(
                                    mem.segment,
                                    od_isa::long_decode::MemorySegment::Fs
                                        | od_isa::long_decode::MemorySegment::Gs
                                ),
                            );
                            self.load_mem(size_bytes(mem.size), T1, &[]);
                        }
                    }
                }
                let a = self.operand_in(view, T0);
                if writes && out.is_none() {
                    self.compute(kind, size, a, b, live && !not, Some(T2));
                    self.store_reg(T2, view, size == OperandSize::Dword);
                } else {
                    self.compute(kind, size, a, b, live && !not, out);
                }
                true
            }
            Operand::Memory(mem) => {
                if !mem_ok_seg(&mem)
                    && !(gs && matches!(mem.address_size, OperandSize::Qword | OperandSize::Dword))
                {
                    return false;
                }
                let bytes = size_bytes(size);
                #[cfg(not(feature = "turbo-weak-order"))]
                let mut fast_done = None;
                if atomic {
                    let start = self.begin_rmw();
                    self.address(
                        &mem,
                        gs || matches!(
                            mem.segment,
                            od_isa::long_decode::MemorySegment::Fs
                                | od_isa::long_decode::MemorySegment::Gs
                        ),
                    );
                    self.rmw_check(bytes, start);
                    // ADDR becomes the host address (no slow path after this point).
                    self.asm.emit(a64::add_reg(true, ADDR, ADDR, 14, LSL, 0));
                    #[cfg(not(feature = "turbo-nonatomic-lock"))]
                    if self.memory_order == super::MemoryOrder::Tso {
                        if !not {
                            match src {
                                Operand::Register(view) => self.load_reg(T1, view),
                                Operand::Immediate(value) => self.mov_imm(T1, value & size.mask()),
                                Operand::Memory(_) => return false,
                            }
                        }
                        self.tso_alu_rmw(kind, size, live, bytes);
                        return true;
                    }
                    self.asm.emit(a64::ldr_imm(bytes, T0, ADDR, 0));
                } else {
                    self.address(
                        &mem,
                        gs || matches!(
                            mem.segment,
                            od_isa::long_decode::MemorySegment::Fs
                                | od_isa::long_decode::MemorySegment::Gs
                        ),
                    );
                    #[cfg(not(feature = "turbo-weak-order"))]
                    if self.memory_order == super::MemoryOrder::Tso
                        && matches!(
                            kind,
                            AluKind::Arith(ArithmeticKind::Inc | ArithmeticKind::Dec)
                        )
                        && matches!(src, Operand::Immediate(_))
                    {
                        fast_done = Some(self.tso_inc_dec_dual_tlb(kind, size, bytes, live));
                    }
                    self.load_mem(bytes, T0, &[]);
                }
                let mut b = T1;
                if !not {
                    match src {
                        Operand::Register(view) => b = self.operand_in(view, T1),
                        Operand::Immediate(value) => self.mov_imm(T1, value & size.mask()),
                        Operand::Memory(_) => return false,
                    }
                }
                if writes {
                    self.compute(kind, size, T0, b, false, Some(T2));
                    if atomic {
                        self.asm.emit(a64::str_imm(bytes, T2, ADDR, 0));
                    } else {
                        self.store_mem(bytes, T2, &[T0, T1]);
                    }
                    if live && !not {
                        self.compute(kind, size, T0, b, true, None);
                    }
                } else if live {
                    self.compute(kind, size, T0, b, true, None);
                }
                #[cfg(not(feature = "turbo-weak-order"))]
                if let Some(done) = fast_done {
                    self.asm.bind(done);
                }
                true
            }
            Operand::Immediate(_) => false,
        }
    }

    /// `kind` of `a` and `b`: the result into `out` (none: flags only), the flags with `live`.
    fn compute(
        &mut self,
        kind: AluKind,
        size: OperandSize,
        a: u32,
        b: u32,
        live: bool,
        out: Option<u32>,
    ) {
        match kind {
            AluKind::Arith(kind) => self.arith_flags(kind, size, a, b, live, out),
            AluKind::Logic(kind) => self.logic(kind, size, a, b, live, out),
        }
    }

    /// TSO atomic ALU update. LSE read-modify-write instructions cover the simple arithmetic and
    /// logical operations; carry-dependent and unary forms use a CASAL retry loop. Branches use
    /// only non-flag-setting operations, keeping NZCV available for the guest result.
    #[cfg(not(feature = "turbo-nonatomic-lock"))]
    fn tso_alu_rmw(&mut self, kind: AluKind, size: OperandSize, live: bool, bytes: u32) {
        let direct = match kind {
            AluKind::Arith(ArithmeticKind::Add) => Some((0x3820_0000, T1)), // LDADDAL
            AluKind::Arith(ArithmeticKind::Sub) => {
                self.asm.emit(a64::sub_reg(true, 14, XZR, T1, LSL, 0));
                Some((0x3820_0000, 14))
            }
            AluKind::Arith(ArithmeticKind::Inc) => {
                self.asm.emit(a64::movz(true, T1, 1, 0));
                Some((0x3820_0000, T1))
            }
            AluKind::Arith(ArithmeticKind::Dec) => {
                self.asm.emit(a64::movz(true, T1, 1, 0));
                self.asm.emit(a64::sub_reg(true, 14, XZR, T1, LSL, 0));
                Some((0x3820_0000, 14))
            }
            AluKind::Logic(LogicKind::Or) => Some((0x3820_3000, T1)), // LDSETAL
            AluKind::Logic(LogicKind::And) => {
                self.asm.emit(a64::orn_reg(true, 14, XZR, T1));
                Some((0x3820_1000, 14)) // LDCLRAL
            }
            AluKind::Logic(LogicKind::Xor) => Some((0x3820_2000, T1)), // LDEORAL
            _ => None,
        };
        if let Some((opcode, operand)) = direct {
            self.asm.emit(lse_al_word(opcode, bytes, operand, T0, ADDR));
            if live {
                self.compute(kind, size, T0, T1, true, None);
            }
            return;
        }
        let retry = self.asm.label();
        self.asm.bind(retry);
        self.asm.emit(a64::ldr_imm(bytes, T0, ADDR, 0));
        self.compute(kind, size, T0, T1, false, Some(T2));
        self.asm.emit(a64::mov_reg(true, 14, T0));
        self.asm.emit(casal_word(bytes, 14, T2, ADDR));
        self.asm.emit(a64::eor_reg(true, 15, 14, T0));
        self.asm.cbnz_to(true, 15, retry);
        if live && kind != AluKind::Logic(LogicKind::Not) {
            self.compute(kind, size, T0, T1, true, None);
        }
    }

    /// A load of `mem` (through the GS base with `gs`) into `dst`, zero- or sign-extended.
    fn load_into(&mut self, dst: RegisterView, mem: MemoryOperand, gs: bool, signed: bool) -> bool {
        if !mem_ok_seg(&mem)
            && !(gs && matches!(mem.address_size, OperandSize::Qword | OperandSize::Dword))
        {
            return false;
        }
        self.address(
            &mem,
            gs || matches!(
                mem.segment,
                od_isa::long_decode::MemorySegment::Fs | od_isa::long_decode::MemorySegment::Gs
            ),
        );
        if let Some(host) = self.full_dst(dst) {
            if signed {
                self.load_mem(size_bytes(mem.size), T0, &[]);
                self.sign_extend_into(host, T0, mem.size, dst.size());
            } else {
                self.load_mem(size_bytes(mem.size), host, &[]);
            }
            return true;
        }
        self.load_mem(size_bytes(mem.size), T0, &[]);
        if signed {
            match mem.size {
                OperandSize::Byte => self.asm.emit(a64::sxtb(T0, T0)),
                OperandSize::Word => self.asm.emit(a64::sxth(T0, T0)),
                OperandSize::Dword => self.asm.emit(a64::sxtw(T0, T0)),
                OperandSize::Qword => {}
            }
            self.store_reg(T0, dst, false);
        } else {
            self.store_reg(T0, dst, true);
        }
        true
    }

    /// A store of `value` (register or immediate) of `mem.size` bytes (GS base with `gs`).
    fn store_into(&mut self, mem: MemoryOperand, value: Operand, gs: bool) -> bool {
        if !mem_ok_seg(&mem)
            && !(gs && matches!(mem.address_size, OperandSize::Qword | OperandSize::Dword))
        {
            return false;
        }
        let value = match value {
            Operand::Register(view) => self.low_in(view, T0),
            Operand::Immediate(value) => {
                self.mov_imm(T0, value & mem.size.mask());
                T0
            }
            Operand::Memory(_) => return false,
        };
        self.address(
            &mem,
            gs || matches!(
                mem.segment,
                od_isa::long_decode::MemorySegment::Fs | od_isa::long_decode::MemorySegment::Gs
            ),
        );
        self.store_mem(size_bytes(mem.size), value, &[]);
        true
    }

    /// LDMXCSR/STMXCSR use the active vCPU's FP cell. Helpers handle misses before effects;
    /// unsupported accesses (including devices) return to the general step before they occur.
    fn emit_mxcsr(&mut self, load: bool, mem: MemoryOperand) -> bool {
        let pointer = if load {
            super::CTX_MXCSR_SSE
        } else {
            super::CTX_MXCSR
        };
        let exit = self.exit_before();
        self.asm.emit(a64::ldr_imm(8, 16, 21, pointer));
        self.asm.cbz_to(true, 16, exit);
        if !load {
            self.asm.emit(a64::ldr_imm(4, T0, 16, 0));
        }
        self.segmented_address(&mem, mem.segment);
        if load {
            self.load_mem(4, T0, &[]);
            self.asm.mov_imm32(13, !od_isa::TARGET_FXSAVE_MXCSR_MASK);
            self.asm.emit(a64::and_reg(false, 14, T0, 13));
            // TURBO_SSE S3: `load_mem` above may have flushed and rotated the exit
            // epoch; branch to the current epoch's record, not the pre-flush capture.
            let exit = self.exit_before();
            self.asm.cbnz_to(false, 14, exit);
            self.asm.emit(a64::ldr_imm(8, 16, 21, pointer));
            self.asm.emit(a64::str_imm(4, T0, 16, 0));
        } else {
            self.store_mem(4, T0, &[]);
        }
        true
    }

    // ---- SSE (S7-32) ---------------------------------------------------------------------------

    /// The XMM registers of the FP member into x16, or the exit before the instruction when the
    /// general step would not run it here (no member, or the member's `#UD`/`#NM` gate is closed;
    /// the run decides it once, see `TurboEngine::run`). Nothing has happened before it.
    fn xmm_gate(&mut self) {
        let exit = self.exit_before();
        self.asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_XMM));
        self.asm.cbz_to(true, 16, exit);
    }

    /// OSXSAVE and XCR0 are fixed for a Turbo run. Check them at the first VEX
    /// instruction, after any preceding effects, even on a warm block entry.
    /// Later instructions can only be reached through that check. EVEX and
    /// mutable MXCSR controls have their own gates.
    fn vex_gate(&mut self) {
        if self.vex_checked {
            return;
        }
        self.vex_checked = true;
        let exit = self.exit_before();
        self.asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_OSXSAVE));
        self.asm.cbz_to(true, 16, exit);
        // Every VEX form also needs XCR0.SSE and XCR0.YMM when XCR0 is modelled
        // (the general step raises #UD otherwise; VEX.128 forms zero bits
        // 255:128, so they state-access YMM like the 256-bit forms).
        self.asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_XCR0_SSE));
        self.asm.cbz_to(true, 16, exit);
        self.asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_XCR0_YUMM));
        self.asm.cbz_to(true, 16, exit);
    }

    /// TURBO_AVX (unary forms): the source lanes of a VEX unary form (shift-imm,
    /// VPABS) as host registers: low in its home (register) or v1 (memory), high
    /// in v1 (register, from ctx.ymm_hi) or v6 (memory). Both memory halves load
    /// under one translation BEFORE any live scratch exists (the FP256 pattern);
    /// the 32-byte alignment gate runs before the load (256-bit forms).
    fn vex_unary_src(&mut self, bits: u32, src: Sse3Source) -> (u32, u32) {
        match src {
            Sse3Source::Register(r) => {
                self.xmm_ensure(r);
                let lo = Self::xmm_home(r);
                let hi = if bits == 256 {
                    self.vex_load_hi(1, r);
                    1
                } else {
                    1
                };
                (lo, hi)
            }
            Sse3Source::Memory(mem) => {
                if bits == 256 {
                    self.address(&mem, false);
                    let exit = self.exit_before();
                    self.asm.emit(a64::and_imm(true, 15, ADDR, 0x1f).unwrap());
                    self.asm.cbnz_to(true, 15, exit);
                }
                self.m128_source(&mem);
                self.asm.emit(a64::ldr_q(1, 13, 0));
                if self.memory_order == super::MemoryOrder::Tso {
                    self.asm.emit(0xD503_39BF); // DMB ISHLD
                }
                if bits == 256 {
                    self.asm.emit(a64::ldr_q(6, 13, 16));
                    if self.memory_order == super::MemoryOrder::Tso {
                        self.asm.emit(0xD503_39BF); // DMB ISHLD
                    }
                }
                (1, 6)
            }
        }
    }

    /// TURBO_AVX (SSE2-int): both binary operands per lane as host registers:
    /// `((first_lo, second_lo), (first_hi, second_hi))`. Register operands live
    /// in their homes (high halves loaded to v1/v2); a memory second operand
    /// loads both lanes up front under one translation (v1 low, v6 high).
    fn vex_bin_lanes(&mut self, bits: u32, src1: u8, src: Sse3Source) -> ((u32, u32), (u32, u32)) {
        match src {
            Sse3Source::Register(r) => {
                self.xmm_ensure(src1);
                self.xmm_ensure(r);
                let (flo, slo) = (Self::xmm_home(src1), Self::xmm_home(r));
                let (fhi, shi) = if bits == 256 {
                    self.vex_load_hi(1, src1);
                    self.vex_load_hi(2, r);
                    (1, 2)
                } else {
                    (1, 2)
                };
                ((flo, slo), (fhi, shi))
            }
            Sse3Source::Memory(mem) => {
                if bits == 256 {
                    self.address(&mem, false);
                    let exit = self.exit_before();
                    self.asm.emit(a64::and_imm(true, 15, ADDR, 0x1f).unwrap());
                    self.asm.cbnz_to(true, 15, exit);
                }
                self.m128_source(&mem);
                self.asm.emit(a64::ldr_q(1, 13, 0));
                if self.memory_order == super::MemoryOrder::Tso {
                    self.asm.emit(0xD503_39BF); // DMB ISHLD
                }
                if bits == 256 {
                    self.asm.emit(a64::ldr_q(6, 13, 16));
                    if self.memory_order == super::MemoryOrder::Tso {
                        self.asm.emit(0xD503_39BF); // DMB ISHLD
                    }
                }
                self.xmm_ensure(src1);
                let fhi = if bits == 256 {
                    self.vex_load_hi(2, src1);
                    2
                } else {
                    2
                };
                ((Self::xmm_home(src1), 1), (fhi, 6))
            }
        }
    }

    /// TURBO_AVX (SSE2-int): the quadwords of host vector register `vreg` into the
    /// GP pair (`lo`, `hi`) (the `xmm_pair_gpr` shape from an arbitrary register).
    fn vex_pair_from_reg(&mut self, lo: u32, hi: u32, vreg: u32) {
        let asm = &mut self.asm;
        asm.emit(a64::fmov_x_d(lo, vreg));
        asm.emit(a64::dup_d(2, vreg, 1));
        asm.emit(a64::fmov_x_d(hi, 2));
    }

    /// TURBO_SSE S3: the host register homing guest xmm `xmm` in the per-block file.
    fn xmm_home(xmm: u8) -> u32 {
        16 + u32::from(xmm)
    }

    /// TURBO_SSE S3: the dirty mask of the homes (see [`xmm_home_mask`]).
    fn home_dirty_mask(&self) -> u16 {
        xmm_home_mask(&self.home_dirty)
    }

    /// TURBO_SSE S3: store the homes set in `mask` to the context array (the base is
    /// reloaded into x16 first: intervening code may have clobbered it). Used at the
    /// block's exit bindings, where the mask is the snapshot of the exit record.
    fn xmm_flush_mask(&mut self, mask: u16) {
        if mask == 0 {
            return;
        }
        let asm = &mut self.asm;
        asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_XMM));
        for i in 0..16u8 {
            if mask & (1 << i) != 0 {
                asm.emit(a64::str_q(Self::xmm_home(i), 16, 16 * u32::from(i)));
            }
        }
    }

    /// TURBO_SSE S3: store every dirty home to the context array and mark it clean (the
    /// homes stay resident). The fallthrough/terminator flush of the block.
    fn xmm_flush(&mut self) {
        let mask = self.home_dirty_mask();
        if mask == 0 {
            return;
        }
        self.xmm_flush_mask(mask);
        self.home_dirty = [false; 16];
    }

    /// TURBO_SSE S3: store every dirty home and invalidate the file. Before every path
    /// that may call a Rust helper (the memory slow stubs, the SSE helpers) or read the
    /// context array directly (the memory-backed forms): the helper clobbers v16..v31
    /// (caller-saved) and the array is canonical again. The exit-before epoch rotates:
    /// bail branches emitted after this point get a fresh exit record whose snapshot is
    /// the post-flush dirty mask (branches emitted before still target the old record,
    /// whose snapshot the binding flushes while the homes are still resident).
    fn xmm_flush_invalidate(&mut self) {
        let flushed = self.home_dirty_mask() != 0;
        self.xmm_flush();
        self.home_valid = [false; 16];
        if flushed {
            self.exit_here = None;
        }
    }

    /// TURBO_SSE S3: make guest xmm `xmm` resident in its home register, loading it from
    /// the context array on first use in the block. The array base is reloaded into x16
    /// first: a memory slow stub on the way here clobbers x16 (it returns the status
    /// there), so the caller's x16 is not trusted.
    fn xmm_ensure(&mut self, xmm: u8) {
        self.xmm_ensure_with_scratch(xmm, 16);
    }

    fn xmm_ensure_with_scratch(&mut self, xmm: u8, base: u32) {
        if !self.home_valid[usize::from(xmm)] {
            let asm = &mut self.asm;
            asm.emit(a64::ldr_imm(8, base, 21, super::CTX_XMM));
            asm.emit(a64::ldr_q(Self::xmm_home(xmm), base, 16 * u32::from(xmm)));
            self.home_valid[usize::from(xmm)] = true;
        }
    }

    /// TURBO_SSE S3: the two quadwords of a resident home into a GPR pair (the low one
    /// straight, the high one through v2, dead at the call sites). The caller ensured
    /// the home.
    fn xmm_pair_gpr(&mut self, lo: u32, hi: u32, xmm: u8) {
        let home = Self::xmm_home(xmm);
        let asm = &mut self.asm;
        asm.emit(a64::fmov_x_d(lo, home));
        asm.emit(a64::dup_d(2, home, 1));
        asm.emit(a64::fmov_x_d(hi, 2));
    }

    /// TURBO_SSE S3: a GPR pair into the home of `xmm` (both quadwords overwritten),
    /// marking it dirty. The GPR pair's high half travels through v2.
    fn xmm_store_pair_home(&mut self, xmm: u8, lo: u32, hi: u32) {
        let home = Self::xmm_home(xmm);
        let asm = &mut self.asm;
        asm.emit(a64::fmov_d_x(home, lo));
        asm.emit(a64::fmov_d_x(2, hi));
        asm.emit(a64::ins_d(home, 2, 1));
        self.xmm_mark_dirty(xmm);
    }

    /// TURBO_SSE S3: record that the home of `xmm` was overwritten in generated code
    /// (the value differs from the context array until flushed).
    fn xmm_mark_dirty(&mut self, xmm: u8) {
        self.home_valid[usize::from(xmm)] = true;
        self.home_dirty[usize::from(xmm)] = true;
    }

    /// The XMM base into x16 again (a helper call clobbers it).
    fn xmm_reload(&mut self) {
        self.asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_XMM));
    }

    /// TURBO_SSE S4: the MMX gate: exit before the instruction unless the x87 cell is there
    /// (x16 := its base, valid for the rest of the template) and no x87 exception is pending
    /// (the `mmx_entry_fault` predicate: ES set with an unmasked flag in the status word;
    /// the general step then delivers #MF or refuses it). The #UD/#NM part of that fault is
    /// already covered by the run's gate (`ctx.x87` is 0 unless it is open).
    fn mmx_gate(&mut self) {
        let exit = self.exit_before();
        let done = self.asm.label();
        let asm = &mut self.asm;
        asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_X87));
        asm.cbz_to(true, 16, exit);
        asm.emit(a64::ldr_imm(2, 13, 16, X87_STATUS));
        asm.emit(a64::ldr_imm(2, 14, 16, X87_CONTROL));
        asm.tbz_to(13, 7, done);
        asm.emit(a64::and_imm(false, 13, 13, 0x3f).unwrap());
        asm.emit(a64::bic_reg(false, 13, 13, 14));
        asm.cbnz_to(false, 13, exit);
        asm.bind(done);
    }

    /// TURBO_SSE S4: the x87 base into x16 again (a memory helper call clobbers it).
    fn mmx_reload(&mut self) {
        self.asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_X87));
    }

    /// TURBO_SSE S4: the register-file effect of an MMX instruction other than EMMS
    /// (`enter_mmx_state`): TOP becomes 0 and the whole tag word valid. x16 is the x87 base.
    fn mmx_enter(&mut self) {
        let asm = &mut self.asm;
        asm.emit(a64::ldr_imm(2, 13, 16, X87_STATUS));
        // The mask goes in x12: several templates carry their result in x14.
        asm.emit(a64::movz(false, 12, 0x3800, 0));
        asm.emit(a64::bic_reg(false, 13, 13, 12));
        asm.emit(a64::str_imm(2, 13, 16, X87_STATUS));
        asm.emit(a64::movz(false, 13, 0, 0));
        asm.emit(a64::str_imm(2, 13, 16, X87_TAG));
    }

    /// TURBO_SSE S4: write `value` to MM register `mm` with the 0xFFFF exponent/sign field
    /// (`write_mmx_register`). x16 is the x87 base.
    fn mmx_write(&mut self, mm: u8, value: u32) {
        // The 10-byte register stride is not 8-aligned: the quadword goes through a
        // register offset (x12, dead at every call site), the FFFF halfword at off+8 is
        // even and scaled.
        let off = X87_REGISTERS + 10 * u32::from(mm);
        let asm = &mut self.asm;
        asm.mov_imm64(12, u64::from(off));
        asm.emit(a64::str_reg(8, value, 16, 12));
        asm.emit(a64::movz(false, 13, 0xffff, 0));
        asm.emit(a64::str_imm(2, 13, 16, off + 8));
    }

    /// TURBO_SSE S4: load MM register `mm`'s low quadword into `reg`. x16 is the x87 base.
    fn mmx_load(&mut self, mm: u8, reg: u32) {
        let asm = &mut self.asm;
        asm.mov_imm64(12, u64::from(X87_REGISTERS + 10 * u32::from(mm)));
        asm.emit(a64::ldr_reg(8, reg, 16, 12));
    }

    /// TURBO_SSE S4: an MMX source quadword into general register `reg` (a register source
    /// from the x87 cell, a memory source through the load helper; the caller gates first
    /// and reloads the x87 base afterwards).
    fn mmx_load_src(&mut self, src: MmxSource, reg: u32) {
        match src {
            MmxSource::Reg(s) => self.mmx_load(s, reg),
            MmxSource::Mem(mem) => {
                self.address(&mem, false);
                self.load_mem(8, reg, &[]);
            }
        }
    }

    /// The host address of a 16-byte access at ADDR into x13: the TLB entry of its page, which
    /// the memory helper fills on a miss (with the accessed/dirty bits of the general path's walk)
    /// before the check runs again; an access the helper does not take (a crossing, not RAM, a
    /// fault, a watched page) leaves before the instruction. x16 is clobbered.
    fn host128(&mut self, write: bool) {
        self.host128_access(write, false, None, None);
    }

    /// Keep the resident XMM file and the host FP snapshot independently.
    /// A hit must not overwrite live x14/x15. A miss can run a helper, which
    /// restores any deferred FPSR and may change the host FP state.
    fn host128_access(
        &mut self,
        write: bool,
        preserve: bool,
        previous: Option<PackedFpNext>,
        cross128: Option<Cross128>,
    ) {
        let (home_valid, home_dirty) = if preserve {
            (xmm_home_mask(&self.home_valid), self.home_dirty_mask())
        } else {
            self.xmm_flush_invalidate();
            (0, 0)
        };
        let restart = self.asm.label();
        let slow = self.asm.label();
        self.asm.bind(restart);
        let (addend, tag) = if previous.is_some() {
            (10, 11)
        } else {
            (14, 15)
        };
        // Without a split handler the caller has proved alignment or
        // checked that both halves of a 256-bit move fit on one page.
        let span = if cross128.is_some() {
            TlbSpan::MaySplit128
        } else {
            TlbSpan::SinglePage
        };
        self.tlb_check_regs(span, write, slow, addend, tag);
        let exit = self.exit_before();
        self.slow.push(SlowStub {
            fp_on_miss: match previous {
                None => FpOnMiss::None,
                Some(prev) if prev.carry => FpOnMiss::Commit,
                Some(_) => FpOnMiss::Snapshot,
            },
            cross128,
            entry: slow,
            resume: restart,
            exit,
            op: OP_FILL128 | if write { OP_WRITE } else { 0 },
            value: None,
            dst: None,
            save: &[],
            rip: self.rip,
            mmio: None,
            home_valid,
            home_dirty,
        });
        self.asm.emit(a64::add_reg(true, 13, ADDR, addend, LSL, 0));
    }

    /// `#GP(0)` of a 16-byte operand at ADDR that is not 16-byte aligned: the general step raises
    /// it (no flag is touched here).
    fn aligned128(&mut self) {
        let exit = self.exit_before();
        self.asm.emit(a64::and_imm(true, 13, ADDR, 0xf).unwrap());
        self.asm.cbnz_to(true, 13, exit);
    }

    /// The 16 bytes of a `Move128` at the host address in x13 (the whole access on one page):
    /// the XMM register of the context and the host memory, in the memory order of the run.
    fn move128(&mut self, store: bool, xmm: u8) {
        let at = |xmm: u8| 16 * i32::from(xmm);
        // Preserve x9, the MXCSR pointer or the full-path sentinel.
        let (lo, hi) = if self.packed_fp_entry().is_some_and(|p| p.carry) {
            (T1, T2)
        } else {
            (T0, T1)
        };
        self.xmm_reload();
        if store {
            self.asm.emit(a64::ldp(lo, hi, 16, at(xmm)));
            if self.memory_order == super::MemoryOrder::Tso {
                self.asm.emit(0xD503_3ABF); // DMB ISHST
            }
            self.asm.emit(a64::stp(lo, hi, 13, 0));
        } else {
            self.asm.emit(a64::ldp(lo, hi, 13, 0));
            if self.memory_order == super::MemoryOrder::Tso {
                self.asm.emit(0xD503_39BF); // DMB ISHLD
            }
            self.asm.emit(a64::stp(lo, hi, 16, at(xmm)));
        }
    }

    /// Both halves use one translation after the alignment or crossing check.
    fn move256(&mut self, store: bool, xmm: u8) {
        if store {
            self.host128(true);
            self.move128(true, xmm);
        } else {
            // A miss must see the old destination and all other dirty homes.
            // Only commit after translation succeeds.
            // Each live home adds a reload on a miss and each dirty one adds
            // two stores (miss and exit). Limit this cost in wide load sequences.
            let preserve = xmm_home_mask(&self.home_valid).count_ones() <= 3;
            self.host128_access(false, preserve, None, None);
            self.asm.emit(a64::ldr_q(Self::xmm_home(xmm), 13, 0));
            if self.memory_order == super::MemoryOrder::Tso {
                self.asm.emit(0xD503_39BF); // DMB ISHLD
            }
            self.xmm_mark_dirty(xmm);
        }
        // The upper half remains memory-backed.
        let at = 16 * i32::from(xmm);
        self.asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_YMM_HI));
        if store {
            self.asm.emit(a64::ldp(T0, T1, 16, at));
            if self.memory_order == super::MemoryOrder::Tso {
                self.asm.emit(0xD503_3ABF); // DMB ISHST
            }
            self.asm.emit(a64::stp(T0, T1, 13, 16));
        } else {
            self.asm.emit(a64::ldp(T0, T1, 13, 16));
            if self.memory_order == super::MemoryOrder::Tso {
                self.asm.emit(0xD503_39BF); // DMB ISHLD
            }
            self.asm.emit(a64::stp(T0, T1, 16, at));
        }
    }

    /// The TLB probe indexes by the first byte but compares the tag of
    /// the last byte. Adjacent pages cannot occupy the same slot, so every
    /// split misses. Classify it only on that edge, before the fill helper.
    fn unaligned_move128(
        &mut self,
        store: bool,
        xmm: u8,
        previous: Option<PackedFpNext>,
        load_home: bool,
    ) {
        const { assert!(TLB_BITS > 0) };
        let done = self.asm.label();
        self.host128_access(
            store,
            false,
            previous,
            Some(Cross128 {
                xmm,
                done,
                load_home,
            }),
        );
        if load_home {
            debug_assert!(!store);
            // Keep just the new operand resident for the following arithmetic.
            // A split reaches done with the same home reloaded from the context.
            self.asm.emit(a64::ldr_q(Self::xmm_home(xmm), 13, 0));
            if self.memory_order == super::MemoryOrder::Tso {
                self.asm.emit(0xD503_39BF); // DMB ISHLD
            }
            self.xmm_mark_dirty(xmm);
        } else {
            self.move128(store, xmm);
        }
        self.asm.bind(done);
    }

    fn bounded_fma(form: SseForm) -> Option<(u8, u8, u8)> {
        match form {
            SseForm::Fma {
                kind: od_isa::long_decode::FmaKind::Fmadd,
                form: od_isa::long_decode::FmaForm::Form231,
                shape: SseFpShape::Packed32,
                bits: 256,
                dst,
                src1,
                src: Sse3Source::Register(r),
            } => Some((dst, src1, r)),
            _ => None,
        }
    }

    fn scalar_add_mul_sub(kind: SseFpArithKind, shape: SseFpShape) -> bool {
        matches!(shape, SseFpShape::Scalar32 | SseFpShape::Scalar64)
            && matches!(
                kind,
                SseFpArithKind::Add | SseFpArithKind::Mul | SseFpArithKind::Sub
            )
    }

    fn bounded_sse(form: SseForm) -> bool {
        matches!(
            form,
            SseForm::FpArith {
                kind: SseFpArithKind::Add | SseFpArithKind::Mul | SseFpArithKind::Sub,
                shape: SseFpShape::Packed32,
                ..
            }
        )
    }

    fn emit_sse(&mut self, form: SseForm) -> bool {
        let bounded_fma = Self::bounded_fma(form);
        let bounded_packed = Self::bounded_sse(form) || bounded_fma.is_some();
        if bounded_packed {
            // The fast path may open the slot; all other paths are conservatively covered.
            self.deferred_fpsr_may_be_live = true;
        } else if !matches!(form, SseForm::Copy { .. } | SseForm::Move128 { .. })
            && self.deferred_fpsr_may_be_live
        {
            emit_restore_deferred_fpsr(&mut self.asm);
            self.deferred_fpsr_may_be_live = false;
        }
        let at = |xmm: u8| 16 * i32::from(xmm);
        // A resident home proves a previous gate on this linear block. These forms reload
        // x16 when needed and never consume the gate's pointer.
        let can_reuse_gate = matches!(
            form,
            SseForm::Vector {
                src: Sse3Source::Register(_),
                ..
            } | SseForm::Copy { .. }
                | SseForm::ShiftImm {
                    kind: XmmShift::Arith { bits: 16 | 32 },
                    ..
                }
                | SseForm::Paddq { .. }
                | SseForm::Punpckldq { .. }
                | SseForm::Punpcklqdq { .. }
                | SseForm::VexMove128 { bits: 256, .. }
        ) || bounded_packed
            || matches!(form, SseForm::FpArith { kind, shape, .. } if Self::scalar_add_mul_sub(kind,shape))
            || matches!(form, SseForm::FromInteger { src: Operand::Memory(mem), .. } if mem.size == OperandSize::Dword);
        let can_reuse_gate = can_reuse_gate && self.home_valid.iter().any(|&valid| valid);
        // Pending chains prove the run-wide XMM gate even with no resident
        // home. Their templates all reload x16 when they need the base.
        if !can_reuse_gate && !self.packed_fp_entry().is_some_and(|p| p.carry) {
            self.xmm_gate();
        }
        // TURBO_SSE S3: the homed forms keep their XMM operands in the per-block file;
        // every other SSE form is memory-backed and reads/writes the context array
        // directly, so the file is flushed and invalidated before it runs.
        if !sse_form_homed(&form) {
            self.xmm_flush_invalidate();
        }
        if let Some((dst, src1, r)) = bounded_fma {
            self.vex_fmadd231ps256(dst, src1, r);
            return true;
        }
        match form {
            SseForm::Pcmpistri {
                xmm,
                src,
                immediate,
            } => {
                let exit = self.exit_before();
                {
                    let asm = &mut self.asm;
                    // The entry flags survive the call through the context (the helper is a Rust
                    // function and does not preserve NZCV): status 1 restores them, and the general
                    // step runs the instruction with them.
                    asm.emit(a64::mrs_nzcv(16));
                    asm.emit(a64::str_imm(8, 16, 21, super::CTX_NZCV));
                    emit_pins(asm, self.gpr, false);
                    asm.emit(a64::mov_reg(true, 0, 21));
                    asm.emit(a64::mov_reg(true, 1, 19));
                    asm.mov_imm64(2, u64::from(xmm));
                    asm.mov_imm64(3, u64::from(src));
                    asm.mov_imm64(4, u64::from(immediate));
                    asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_PCMPISTRI_HELPER));
                    emit_restore_deferred_fpsr(asm);
                    asm.emit(a64::blr(16));
                    emit_pins(asm, self.gpr, true);
                    asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_NZCV));
                    asm.emit(a64::msr_nzcv(16));
                    // 1: the general step (the entry flags and definedness stay as they were).
                    asm.cbnz_to(true, 0, exit);
                    // 0: the computation's flags of the last compare (the helper left them in
                    // `ctx.cmp_a`; `ctx.pf` and `ctx.af` are already the new ones).
                    asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_CMP_A));
                    asm.emit(a64::msr_nzcv(16));
                }
                self.emit_defined(Defined {
                    keep: 0,
                    set: od_isa::ARITHMETIC_FLAGS,
                });
                let asm = &mut self.asm;
                // PF and AF are cleared: a result of odd parity and no AF.
                asm.emit(a64::movz(true, 26, 1, 0));
                asm.emit(a64::movz(true, 27, 0, 0));
            }
            SseForm::PcmpistriMemory {
                xmm,
                mem,
                immediate,
            } => {
                // REG-PIN stage 9: the same shape as the register form, with the memory operand's
                // linear address (ADDR) instead of the second XMM register; the helper reads the
                // 16 bytes itself (no alignment requirement, a crossing included) and refuses
                // (status 1) where the general step's read would take another path.
                self.address(&mem, false);
                let exit = self.exit_before();
                {
                    let asm = &mut self.asm;
                    asm.emit(a64::mrs_nzcv(16));
                    asm.emit(a64::str_imm(8, 16, 21, super::CTX_NZCV));
                    emit_pins(asm, self.gpr, false);
                    asm.emit(a64::mov_reg(true, 0, 21));
                    asm.emit(a64::mov_reg(true, 1, 19));
                    asm.mov_imm64(2, u64::from(xmm));
                    asm.emit(a64::mov_reg(true, 3, ADDR));
                    asm.mov_imm64(4, u64::from(immediate));
                    asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_PCMPISTRI_MEMORY_HELPER));
                    emit_restore_deferred_fpsr(asm);
                    asm.emit(a64::blr(16));
                    emit_pins(asm, self.gpr, true);
                    asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_NZCV));
                    asm.emit(a64::msr_nzcv(16));
                    asm.cbnz_to(true, 0, exit);
                    asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_CMP_A));
                    asm.emit(a64::msr_nzcv(16));
                }
                self.emit_defined(Defined {
                    keep: 0,
                    set: od_isa::ARITHMETIC_FLAGS,
                });
                let asm = &mut self.asm;
                asm.emit(a64::movz(true, 26, 1, 0));
                asm.emit(a64::movz(true, 27, 0, 0));
            }
            SseForm::VexShiftImm {
                kind,
                bits,
                dst,
                src,
                count,
            } => {
                self.vex_gate();
                if matches!(kind, XmmShift::RightBytes | XmmShift::LeftBytes) {
                    // Byte shifts run on the GP pair (the legacy ShiftImm path):
                    // the lane comes in as two quadwords in x14:x15.
                    let right = kind == XmmShift::RightBytes;
                    let (lo, hi) = self.vex_unary_src(bits, src);
                    for (lane_reg, is_hi) in [(lo, false), (hi, true)] {
                        if bits == 128 && is_hi {
                            break;
                        }
                        self.asm.emit(a64::fmov_x_d(14, lane_reg));
                        self.asm.emit(a64::dup_d(2, lane_reg, 1));
                        self.asm.emit(a64::fmov_x_d(15, 2));
                        let asm = &mut self.asm;
                        if count >= 16 {
                            asm.emit(a64::movz(true, 14, 0, 0));
                            asm.emit(a64::movz(true, 15, 0, 0));
                        } else if count >= 8 {
                            let shift = 8 * u32::from(count - 8);
                            if right {
                                if shift != 0 {
                                    asm.emit(a64::lsr_imm(true, 14, 15, shift));
                                } else {
                                    asm.emit(a64::mov_reg(true, 14, 15));
                                }
                                asm.emit(a64::movz(true, 15, 0, 0));
                            } else {
                                if shift != 0 {
                                    asm.emit(a64::lsl_imm(true, 15, 14, shift));
                                } else {
                                    asm.emit(a64::mov_reg(true, 15, 14));
                                }
                                asm.emit(a64::movz(true, 14, 0, 0));
                            }
                        } else if count != 0 {
                            let shift = 8 * u32::from(count);
                            if right {
                                asm.emit(a64::extr(true, 14, 15, 14, shift));
                                asm.emit(a64::lsr_imm(true, 15, 15, shift));
                            } else {
                                asm.emit(a64::extr(true, 15, 15, 14, 64 - shift));
                                asm.emit(a64::lsl_imm(true, 14, 14, shift));
                            }
                        }
                        if is_hi {
                            asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_YMM_HI));
                            asm.emit(a64::stp(14, 15, 16, i32::from(dst) * 16));
                        } else {
                            self.xmm_store_pair_home(dst, 14, 15);
                        }
                    }
                    if bits == 128 {
                        self.vex_zero_upper(dst);
                    }
                } else {
                    let (lo, hi) = self.vex_unary_src(bits, src);
                    let shift_word =
                        |left: bool, arith: bool, bitsz: u32, count: u32, src_reg: u32| -> u32 {
                            match (left, arith, bitsz) {
                                (true, _, 16) => a64::shl8h(0, src_reg, count),
                                (true, _, 32) => a64::shl4s(0, src_reg, count),
                                (true, _, _) => a64::shl2d(0, src_reg, count),
                                (false, true, 16) => a64::sshr8h(0, src_reg, count),
                                (false, true, 32) => a64::sshr4s(0, src_reg, count),
                                (false, true, _) => a64::sshr2d(0, src_reg, count),
                                (false, _, 16) => a64::ushr8h(0, src_reg, count),
                                (false, _, 32) => a64::ushr4s(0, src_reg, count),
                                (false, _, _) => a64::ushr2d(0, src_reg, count),
                            }
                        };
                    let (left, arith, bitsz) = match kind {
                        XmmShift::Left { bits: b } => (true, false, b),
                        XmmShift::Right { bits: b } => (false, false, b),
                        XmmShift::Arith { bits: b } => (false, true, b),
                        _ => unreachable!("byte kinds took the GP path above"),
                    };
                    let count32 = u32::from(count);
                    for (lane_reg, is_hi) in [(lo, false), (hi, true)] {
                        if bits == 128 && is_hi {
                            break;
                        }
                        let asm = &mut self.asm;
                        if arith {
                            if count32 == 0 {
                                asm.emit(a64::vorr(0, lane_reg, lane_reg));
                            } else {
                                asm.emit(shift_word(
                                    left,
                                    arith,
                                    bitsz,
                                    count32.min(bitsz - 1),
                                    lane_reg,
                                ));
                            }
                        } else if count32 == 0 {
                            asm.emit(a64::vorr(0, lane_reg, lane_reg));
                        } else if count32 >= bitsz {
                            asm.emit(a64::veor(0, lane_reg, lane_reg));
                        } else {
                            asm.emit(shift_word(left, arith, bitsz, count32, lane_reg));
                        }
                        if is_hi {
                            self.vex_store_hi(0, dst);
                        } else {
                            asm.emit(a64::vorr(Self::xmm_home(dst), 0, 0));
                            self.xmm_mark_dirty(dst);
                        }
                    }
                    if bits == 128 {
                        self.vex_zero_upper(dst);
                    }
                }
            }
            SseForm::VexPabs {
                kind,
                bits,
                dst,
                src,
            } => {
                self.vex_gate();
                let size = match kind {
                    Ssse3IntKind::Pabsb => 0,
                    Ssse3IntKind::Pabsw => 1,
                    _ => 2,
                };
                let (lo, hi) = self.vex_unary_src(bits, src);
                for (lane_reg, is_hi) in [(lo, false), (hi, true)] {
                    if bits == 128 && is_hi {
                        break;
                    }
                    let asm = &mut self.asm;
                    asm.emit(a64::abs_vec(size, 0, lane_reg));
                    if is_hi {
                        self.vex_store_hi(0, dst);
                    } else {
                        asm.emit(a64::vorr(Self::xmm_home(dst), 0, 0));
                        self.xmm_mark_dirty(dst);
                    }
                }
                if bits == 128 {
                    self.vex_zero_upper(dst);
                }
            }
            SseForm::VexBroadcastss256 { dst, mem } => {
                self.vex_gate();
                self.address(&mem, false);
                // The read and its faults precede both destination halves.
                self.load_mem(4, T0, &[]);
                let home = Self::xmm_home(dst);
                self.asm.emit(a64::fmov_s_w(0, T0));
                self.asm.emit(a64::dup4s(home, 0));
                self.xmm_mark_dirty(dst);
                self.vex_store_hi(home, dst);
            }
            SseForm::VexBroadcastq { bits, dst, src } => {
                self.vex_gate();
                // Capture the source qword first: the destination write below
                // must not feed back into a register source aliasing `dst`,
                // and a memory load's helper call flushes the home file.
                match src {
                    Sse3Source::Register(r) => {
                        self.xmm_ensure(r);
                        self.asm.emit(a64::fmov_x_d(T0, Self::xmm_home(r)));
                    }
                    Sse3Source::Memory(mem) => {
                        self.address(&mem, false);
                        self.load_mem(8, T0, &[]);
                    }
                }
                self.xmm_store_pair_home(dst, T0, T0);
                if bits == 256 {
                    self.asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_YMM_HI));
                    self.asm.emit(a64::stp(T0, T0, 16, i32::from(dst) * 16));
                } else {
                    self.vex_zero_upper(dst);
                }
            }
            SseForm::VexVector {
                op,
                bits,
                dst,
                src1,
                src,
            } => {
                self.vex_gate();
                let ((flo, slo), (fhi, shi)) = self.vex_bin_lanes(bits, src1, src);
                self.xmm_ensure(dst);
                for (f, s, is_hi) in [(flo, slo, false), (fhi, shi, true)] {
                    if bits == 128 && is_hi {
                        break;
                    }
                    self.asm.emit(match op {
                        VecKind::Op(op, size) => a64::vec3(op, size, 0, f, s),
                        VecKind::And => a64::vand(0, f, s),
                        VecKind::Andn => a64::vbic(0, s, f),
                        VecKind::Or => a64::vorr(0, f, s),
                        VecKind::Xor => a64::veor(0, f, s),
                    });
                    if is_hi {
                        self.vex_store_hi(0, dst);
                    } else {
                        let asm = &mut self.asm;
                        asm.emit(a64::vorr(Self::xmm_home(dst), 0, 0));
                        self.xmm_mark_dirty(dst);
                    }
                }
                if bits == 128 {
                    self.vex_zero_upper(dst);
                }
            }
            SseForm::VexShiftCount {
                dir,
                elem,
                bits,
                dst,
                src1,
                src,
            } => {
                self.vex_gate();
                // The count is captured ONCE, before any lane store: the low qword of
                // the count operand (its register home or the first m128 memory lane),
                // clamped here. Both lanes shift by it (Intel VPSLLD and kin); capturing
                // it first also keeps a destination aliasing the count register from
                // feeding the shifted result back as the upper lane's count.
                match src {
                    Sse3Source::Register(r) => {
                        self.xmm_ensure(r);
                        self.asm.emit(a64::fmov_x_d(13, Self::xmm_home(r)));
                    }
                    Sse3Source::Memory(mem) => {
                        self.address(&mem, false);
                        self.m128_source(&mem);
                        self.asm.emit(a64::ldr_q(1, 13, 0));
                        self.asm.emit(a64::fmov_x_d(13, 1));
                    }
                }
                let bitsz = elem * 8;
                let limit = bitsz - 1;
                {
                    let asm = &mut self.asm;
                    asm.emit(a64::mrs_nzcv(11));
                    asm.emit(a64::str_imm(8, 11, 21, super::CTX_NZCV));
                    asm.emit(a64::movz(false, 12, bitsz, 0));
                    asm.emit(a64::subs_reg(true, XZR, 13, 12));
                    asm.emit(a64::movn(true, 14, 0, 0));
                    asm.emit(a64::csel(true, 11, 14, XZR, Cond::Hs));
                    asm.emit(a64::movz(false, 12, limit, 0));
                    asm.emit(a64::subs_reg(true, XZR, 13, 12));
                    asm.emit(a64::csel(true, 13, 12, 13, Cond::Hs));
                    // NZCV stays saved in the ctx slot until after the lane loop: the
                    // clamp's x11 mask must survive the element loop, and the subs
                    // above clobbered NZCV in the meantime. Restored below.
                }
                self.xmm_ensure(src1);
                let flo = Self::xmm_home(src1);
                let fhi = if bits == 256 {
                    self.vex_load_hi(1, src1);
                    1
                } else {
                    1
                };
                for (f, is_hi) in [(flo, false), (fhi, true)] {
                    if bits == 128 && is_hi {
                        break;
                    }
                    let asm = &mut self.asm;
                    // The clamped count sits in x13 from before the loop; the legacy
                    // per-element loop runs on the GP pair T0:T1.
                    // v3 is the dup temp (v1 holds the high-lane data operands
                    // loaded up front).
                    asm.emit(a64::fmov_x_d(T0, f));
                    asm.emit(a64::dup_d(3, f, 1));
                    asm.emit(a64::fmov_x_d(T1, 3));
                    for i in 0..16 / elem {
                        let dq = if i * elem < 8 { T0 } else { T1 };
                        let pos = (i % (8 / elem)) * bitsz;
                        match dir {
                            ShiftDir::Left => {
                                asm.emit(a64::ubfx(true, 12, dq, pos, bitsz));
                                asm.emit(a64::lslv(true, 12, 12, 13));
                                asm.emit(a64::bic_reg(true, 12, 12, 11));
                            }
                            ShiftDir::LogRight => {
                                asm.emit(a64::ubfx(true, 12, dq, pos, bitsz));
                                asm.emit(a64::lsrv(true, 12, 12, 13));
                                asm.emit(a64::bic_reg(true, 12, 12, 11));
                            }
                            ShiftDir::ArithRight => {
                                asm.emit(a64::sbfx(true, 12, dq, pos, bitsz));
                                asm.emit(a64::asrv(true, 12, 12, 13));
                            }
                        }
                        asm.emit(a64::bfi(true, dq, 12, pos, bitsz));
                    }
                    if is_hi {
                        asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_YMM_HI));
                        asm.emit(a64::stp(T0, T1, 16, i32::from(dst) * 16));
                    } else {
                        // Inline pair commit (xmm_store_pair_home would clobber
                        // v2, which holds the high-lane operands loaded above).
                        let dreg = Self::xmm_home(dst);
                        asm.emit(a64::fmov_d_x(dreg, T0));
                        asm.emit(a64::fmov_d_x(3, T1));
                        asm.emit(a64::ins_d(dreg, 3, 1));
                        self.xmm_mark_dirty(dst);
                    }
                }
                self.asm.emit(a64::ldr_imm(8, 11, 21, super::CTX_NZCV));
                self.asm.emit(a64::msr_nzcv(11));
                if bits == 128 {
                    self.vex_zero_upper(dst);
                }
            }
            SseForm::VexPack {
                kind,
                dst,
                src1,
                src,
            } => {
                self.vex_gate();
                let sreg = match src {
                    Sse3Source::Register(r) => {
                        self.xmm_ensure(r);
                        Self::xmm_home(r)
                    }
                    Sse3Source::Memory(mem) => {
                        self.m128_source(&mem);
                        self.asm.emit(a64::ldr_q(1, 13, 0));
                        if self.memory_order == super::MemoryOrder::Tso {
                            self.asm.emit(0xD503_39BF); // DMB ISHLD
                        }
                        1
                    }
                };
                self.xmm_ensure(src1);
                let freg = Self::xmm_home(src1);
                let asm = &mut self.asm;
                match kind {
                    PackKind::Sswb => {
                        asm.emit(a64::sqxtn8b(2, freg));
                        asm.emit(a64::sqxtn8b(3, sreg));
                    }
                    PackKind::Uswb => {
                        asm.emit(a64::sqxtun8b(2, freg));
                        asm.emit(a64::sqxtun8b(3, sreg));
                    }
                    PackKind::Ssdw => {
                        asm.emit(a64::sqxtn4h(2, freg));
                        asm.emit(a64::sqxtn4h(3, sreg));
                    }
                    PackKind::Usdw => {
                        asm.emit(a64::sqxtun4h(2, freg));
                        asm.emit(a64::sqxtun4h(3, sreg));
                    }
                }
                asm.emit(a64::fmov_x_d(14, 2));
                asm.emit(a64::fmov_x_d(15, 3));
                self.xmm_store_pair_home(dst, 14, 15);
                self.vex_zero_upper(dst);
            }
            SseForm::VexPshufd {
                dst,
                src,
                control,
                bits,
            } => {
                self.vex_gate();
                let (lo, hi) = self.vex_unary_src(bits, src);
                for (lane_reg, is_hi) in [(lo, false), (hi, true)] {
                    if bits == 128 && is_hi {
                        break;
                    }
                    self.vex_pair_from_reg(14, 15, lane_reg);
                    let asm = &mut self.asm;
                    let lane = |i: u8| {
                        let select = (control >> (2 * i)) & 3;
                        (if select < 2 { 14 } else { 15 }, 32 * u32::from(select & 1))
                    };
                    for (rd, low, high) in [(T0, 0u8, 1u8), (T1, 2, 3)] {
                        let (lo_reg, lo_shift) = lane(low);
                        let (hi_reg, hi_shift) = lane(high);
                        asm.emit(a64::ubfx(true, rd, lo_reg, lo_shift, 32));
                        asm.emit(a64::ubfx(true, 13, hi_reg, hi_shift, 32));
                        asm.emit(a64::orr_reg_shift(true, rd, rd, 13, LSL, 32));
                    }
                    if is_hi {
                        asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_YMM_HI));
                        asm.emit(a64::stp(T0, T1, 16, i32::from(dst) * 16));
                    } else {
                        self.xmm_store_pair_home(dst, T0, T1);
                    }
                }
                if bits == 128 {
                    self.vex_zero_upper(dst);
                }
            }
            SseForm::VexShuffleWords {
                dst,
                src,
                control,
                high,
                bits,
            } => {
                self.vex_gate();
                let (lo, hi) = self.vex_unary_src(bits, src);
                for (lane_reg, is_hi) in [(lo, false), (hi, true)] {
                    if bits == 128 && is_hi {
                        break;
                    }
                    self.vex_pair_from_reg(14, 15, lane_reg);
                    let quadword = if high { 15 } else { 14 };
                    let asm = &mut self.asm;
                    for word in 0..4u32 {
                        let select = u32::from(control >> (2 * word)) & 3;
                        if word == 0 {
                            asm.emit(a64::ubfx(true, T0, quadword, 16 * select, 16));
                        } else {
                            asm.emit(a64::ubfx(true, 13, quadword, 16 * select, 16));
                            asm.emit(a64::bfi(true, T0, 13, 16 * word, 16));
                        }
                    }
                    if is_hi {
                        asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_YMM_HI));
                        if high {
                            asm.emit(a64::stp(14, T0, 16, i32::from(dst) * 16));
                        } else {
                            asm.emit(a64::stp(T0, 15, 16, i32::from(dst) * 16));
                        }
                    } else if high {
                        self.xmm_store_pair_home(dst, 14, T0);
                    } else {
                        self.xmm_store_pair_home(dst, T0, 15);
                    }
                }
                if bits == 128 {
                    self.vex_zero_upper(dst);
                }
            }
            SseForm::VexSse2Scalar {
                kind,
                bits,
                dst,
                src1,
                src,
            } => {
                // Array-based like the legacy scalar form (the file was flushed
                // at entry): per lane, sq in x14:x15, dq in T0:T1, loops copied
                // from the legacy arm with src1 as the first operand.
                self.vex_gate();
                if bits == 256 {
                    if let Sse3Source::Memory(mem) = src {
                        self.address(&mem, false);
                        let exit = self.exit_before();
                        self.asm.emit(a64::and_imm(true, 15, ADDR, 0x1f).unwrap());
                        self.asm.cbnz_to(true, 15, exit);
                    }
                }
                let lanes = if bits == 256 { 2 } else { 1 };
                for lane in 0..lanes {
                    let is_hi = lane == 1;
                    // sq (second operand) into x14:x15 (x16 = the operand's array base).
                    match src {
                        Sse3Source::Register(r) => {
                            if is_hi {
                                self.asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_YMM_HI));
                            } else {
                                self.xmm_reload();
                            }
                            self.asm.emit(a64::ldp(14, 15, 16, at(r)));
                        }
                        Sse3Source::Memory(mem) => {
                            // The scalar loops clobber x13 (a temp there), so the
                            // high lane re-translates instead of reusing the
                            // low lane's host pointer at [x13+16].
                            let mut mem_lane = mem;
                            if is_hi {
                                mem_lane.displacement = mem_lane.displacement.wrapping_add(16);
                            }
                            self.m128_source(&mem_lane);
                            self.asm.emit(a64::ldp(14, 15, 13, 0));
                            if self.memory_order == super::MemoryOrder::Tso {
                                self.asm.emit(0xD503_39BF); // DMB ISHLD
                            }
                            if is_hi {
                                self.asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_YMM_HI));
                            }
                        }
                    }
                    self.asm.emit(a64::ldp(T0, T1, 16, at(src1)));
                    let asm = &mut self.asm;
                    match kind {
                        Sse2ScalarKind::MulHw | Sse2ScalarKind::MulHuw => {
                            for i in 0..8u32 {
                                let (dq, sq) = if i < 4 { (T0, 14) } else { (T1, 15) };
                                let pos = (i % 4) * 16;
                                if kind == Sse2ScalarKind::MulHw {
                                    asm.emit(a64::sbfx(true, 12, dq, pos, 16));
                                    asm.emit(a64::sbfx(true, 11, sq, pos, 16));
                                    asm.emit(a64::lsl_imm(true, 12, 12, 48));
                                    asm.emit(a64::smulh(12, 12, 11));
                                } else {
                                    asm.emit(a64::ubfx(true, 12, dq, pos, 16));
                                    asm.emit(a64::ubfx(true, 11, sq, pos, 16));
                                    asm.emit(a64::lsl_imm(true, 12, 12, 48));
                                    asm.emit(a64::umulh(12, 12, 11));
                                }
                                asm.emit(a64::bfi(true, dq, 12, pos, 16));
                            }
                        }
                        Sse2ScalarKind::Maddwd => {
                            for i in 0..4u32 {
                                let (dq, sq) = if i < 2 { (T0, 14) } else { (T1, 15) };
                                let pos = (i % 2) * 32;
                                asm.emit(a64::sbfx(true, 12, dq, pos, 16));
                                asm.emit(a64::sbfx(true, 11, sq, pos, 16));
                                asm.emit(a64::mul(true, 12, 12, 11));
                                asm.emit(a64::sbfx(true, 11, dq, pos + 16, 16));
                                asm.emit(a64::sbfx(true, 13, sq, pos + 16, 16));
                                asm.emit(a64::mul(true, 11, 11, 13));
                                asm.emit(a64::add_reg(true, 12, 12, 11, LSL, 0));
                                asm.emit(a64::bfi(true, dq, 12, pos, 32));
                            }
                        }
                        Sse2ScalarKind::MulUdq => {
                            for i in 0..2u32 {
                                let (dq, sq) = if i == 0 { (T0, 14) } else { (T1, 15) };
                                asm.emit(a64::ubfx(true, 12, dq, 0, 32));
                                asm.emit(a64::ubfx(true, 11, sq, 0, 32));
                                asm.emit(a64::mul(true, 12, 12, 11));
                                asm.emit(a64::mov_reg(true, dq, 12));
                            }
                        }
                        Sse2ScalarKind::Psadbw => {
                            for (dq, sq) in [(T0, 14u32), (T1, 15u32)] {
                                asm.emit(a64::movz(true, 11, 0, 0));
                                for j in 0..8u32 {
                                    asm.emit(a64::ubfx(true, 13, dq, j * 8, 8));
                                    asm.emit(a64::ubfx(true, 12, sq, j * 8, 8));
                                    asm.emit(a64::sub_reg(true, 13, 13, 12, LSL, 0));
                                    asm.emit(a64::asr_imm(true, 12, 13, 63));
                                    asm.emit(a64::eor_reg_shift(true, 13, 13, 12, LSL, 0));
                                    asm.emit(a64::sub_reg(true, 13, 13, 12, LSL, 0));
                                    asm.emit(a64::add_reg(true, 11, 11, 13, LSL, 0));
                                }
                                asm.emit(a64::mov_reg(true, dq, 11));
                            }
                        }
                    }
                    asm.emit(a64::stp(T0, T1, 16, at(dst)));
                }
                if bits == 128 {
                    self.vex_zero_upper(dst);
                }
            }
            SseForm::VexMove128 {
                bits,
                store,
                aligned,
                xmm,
                mem,
            } => {
                self.vex_gate();
                self.address(&mem, false);
                if aligned && bits == 256 {
                    // 32-byte aligned: one page, one translation, both lanes.
                    let exit = self.exit_before();
                    self.asm.emit(a64::and_imm(true, 15, ADDR, 0x1f).unwrap());
                    self.asm.cbnz_to(true, 15, exit);
                    self.move256(store, xmm);
                } else if aligned {
                    self.aligned128();
                    self.host128(store);
                    self.move128(store, xmm);
                    if !store {
                        self.vex_zero_upper(xmm);
                    }
                } else if bits == 128 {
                    self.unaligned_move128(store, xmm, None, false);
                    if !store {
                        self.vex_zero_upper(xmm);
                    }
                } else {
                    // Unaligned 32-byte access: a page-crossing operand goes to the
                    // general step; otherwise one translation covers both lanes.
                    let exit = self.exit_before();
                    {
                        let asm = &mut self.asm;
                        asm.emit(a64::and_imm(true, 15, ADDR, 0xfff).unwrap());
                        asm.emit(a64::add_imm(true, 15, 15, 31, false));
                        asm.tbnz_to(15, 12, exit);
                    }
                    self.move256(store, xmm);
                }
            }
            SseForm::VexMoveScalar {
                double,
                bits,
                dst,
                src1,
                src,
            } => {
                self.vex_gate();
                let bytes = if double { 8 } else { 4 };
                match src {
                    Sse3Source::Register(src) => {
                        let s1 = Self::xmm_home(src1);
                        let sreg = Self::xmm_home(src);
                        self.xmm_ensure(src1);
                        self.xmm_ensure(src);
                        let asm = &mut self.asm;
                        asm.emit(a64::vorr(0, s1, s1));
                        if double {
                            asm.emit(a64::ins_d0(0, sreg));
                        } else {
                            asm.emit(a64::ins_s0(0, sreg));
                        }
                    }
                    Sse3Source::Memory(mem) => {
                        self.address(&mem, false);
                        self.load_mem(bytes, T0, &[]);
                        self.xmm_reload();
                        let asm = &mut self.asm;
                        asm.emit(a64::veor(0, 0, 0));
                        if double {
                            asm.emit(a64::fmov_d_x(1, T0));
                            asm.emit(a64::ins_d0(0, 1));
                        } else {
                            asm.emit(a64::fmov_s_w(1, T0));
                            asm.emit(a64::ins_s0(0, 1));
                        }
                    }
                }
                self.asm.emit(a64::vorr(Self::xmm_home(dst), 0, 0));
                self.xmm_mark_dirty(dst);
                if bits == 256 {
                    self.vex_load_hi(0, src1);
                    self.vex_store_hi(0, dst);
                } else {
                    self.vex_zero_upper(dst);
                }
            }
            SseForm::VexMoveScalarStore { src, mem, bytes } => {
                self.vex_gate();
                self.xmm_ensure(src);
                let home = Self::xmm_home(src);
                if bytes == 4 {
                    self.asm.emit(a64::fmov_w_s(T0, home));
                } else {
                    self.asm.emit(a64::fmov_x_d(T0, home));
                }
                self.address(&mem, false);
                self.store_mem(bytes, T0, &[]);
            }
            SseForm::VexMoveReg { bits, dst, src } => {
                self.vex_gate();
                self.xmm_ensure(src);
                let home = Self::xmm_home(src);
                self.asm.emit(a64::vorr(Self::xmm_home(dst), home, home));
                self.xmm_mark_dirty(dst);
                if bits == 256 {
                    self.vex_load_hi(0, src);
                    self.vex_store_hi(0, dst);
                } else {
                    self.vex_zero_upper(dst);
                }
            }
            SseForm::VexCvtFromInt {
                double,
                bits,
                dst,
                src1,
                src,
            } => {
                self.vex_gate();
                self.xmm_gate();
                let exit = self.exit_before();
                self.fp_mxcsr_gate(exit);
                let size = match src {
                    Operand::Register(view) => view.size(),
                    Operand::Memory(mem) => mem.size,
                    Operand::Immediate(_) => {
                        unreachable!("the decoder gives a register or memory source")
                    }
                };
                self.source_value(src, T0, size, &[]);
                if size == OperandSize::Dword {
                    self.asm.emit(a64::sbfx(true, T0, T0, 0, 32));
                }
                self.asm.emit(a64::mrs_fpcr(14));
                self.asm.emit(a64::mrs_fpsr(15));
                self.asm.emit(a64::msr_fpsr(31));
                self.fp_set_rounding();
                self.asm.emit(if double {
                    a64::scvtf_d_x(2, T0)
                } else {
                    a64::scvtf_s_x(2, T0)
                });
                self.fp_finish_cvt();
                self.xmm_ensure(src1);
                let asm = &mut self.asm;
                asm.emit(a64::vorr(0, Self::xmm_home(src1), Self::xmm_home(src1)));
                if double {
                    asm.emit(a64::ins_d0(0, 2));
                } else {
                    asm.emit(a64::ins_s0(0, 2));
                }
                asm.emit(a64::vorr(Self::xmm_home(dst), 0, 0));
                self.xmm_mark_dirty(dst);
                if bits == 256 {
                    self.vex_load_hi(0, src1);
                    self.vex_store_hi(0, dst);
                } else {
                    self.vex_zero_upper(dst);
                }
            }
            SseForm::VexCvtToInt {
                double,
                truncate,
                dst,
                src,
            } => {
                self.vex_gate();
                self.cvt_to_int(double, truncate, dst, src);
            }
            SseForm::VexZeroUpper { all } => {
                self.vex_gate();
                for i in 0..16u8 {
                    if all {
                        self.asm.emit(a64::fmov_d_x(Self::xmm_home(i), XZR));
                    } else {
                        // VZEROUPPER preserves bits 127:0. Load the guest's
                        // low lane before marking this cached register dirty.
                        self.xmm_ensure(i);
                    }
                    self.vex_zero_upper(i);
                    self.xmm_mark_dirty(i);
                }
            }
            SseForm::VexToGpr { src, dst, dword } => {
                self.vex_gate();
                self.xmm_ensure(src);
                if dword {
                    self.asm.emit(a64::fmov_w_s(T0, Self::xmm_home(src)));
                } else {
                    self.asm.emit(a64::fmov_x_d(T0, Self::xmm_home(src)));
                }
                self.store_gpr64(T0, dst);
            }
            SseForm::VexStorePart { xmm, mem, bytes } => {
                self.vex_gate();
                self.xmm_ensure(xmm);
                let home = Self::xmm_home(xmm);
                if bytes == 4 {
                    self.asm.emit(a64::fmov_w_s(T0, home));
                } else {
                    self.asm.emit(a64::fmov_x_d(T0, home));
                }
                self.address(&mem, false);
                self.store_mem(bytes, T0, &[]);
            }
            SseForm::VexMovqLoad { dst, src } => {
                self.vex_gate();
                match src {
                    Sse3Source::Register(src) => {
                        self.xmm_ensure(src);
                        self.asm.emit(a64::fmov_x_d(T0, Self::xmm_home(src)));
                    }
                    Sse3Source::Memory(mem) => {
                        self.address(&mem, false);
                        self.load_mem(8, T0, &[]);
                        self.xmm_reload();
                    }
                }
                self.asm.emit(a64::fmov_d_x(Self::xmm_home(dst), T0));
                self.xmm_mark_dirty(dst);
                self.vex_zero_upper(dst);
            }
            SseForm::VexFromGpr { dst, src, bytes } => {
                self.vex_gate();
                match src {
                    Operand::Register(view) => self.load_reg(T0, view),
                    Operand::Memory(mem) => {
                        self.address(&mem, false);
                        self.load_mem(bytes, T0, &[]);
                        self.xmm_reload();
                    }
                    Operand::Immediate(_) => return false,
                }
                self.asm.emit(a64::fmov_d_x(Self::xmm_home(dst), T0));
                self.xmm_mark_dirty(dst);
                self.vex_zero_upper(dst);
            }
            SseForm::Move128 {
                store,
                aligned,
                xmm,
                mem,
            } => {
                let prev = self.packed_fp_entry();
                let pending = prev.is_some_and(|p| p.carry);
                if pending {
                    debug_assert!(!aligned);
                    // ADDR aliases w12. Keep the admitted MXCSR in w17 across
                    // the TLB hit. A returning helper will invalidate x9.
                    self.asm.emit(a64::mov_reg(false, 17, 12));
                }
                self.address(&mem, false);
                if aligned {
                    // 16-byte aligned: the access stays on the page (the #GP of a misaligned
                    // operand comes first).
                    self.aligned128();
                    self.host128_access(store, false, prev, None);
                    self.move128(store, xmm);
                } else {
                    let load_home = !store && (pending || self.packed_fp_reads_next(xmm));
                    self.unaligned_move128(store, xmm, prev, load_home);
                }
                if pending {
                    self.asm.emit(a64::mov_reg(false, 12, 17));
                }
                self.forward_fp_move();
            }
            SseForm::Copy { dst, src } => {
                self.xmm_ensure(src);
                let home = Self::xmm_home(src);
                self.asm.emit(a64::vorr(Self::xmm_home(dst), home, home));
                self.xmm_mark_dirty(dst);
                self.forward_fp_move();
            }
            SseForm::FromInteger { dst, src } => {
                match src {
                    Operand::Register(view) => self.load_reg(T0, view),
                    Operand::Memory(mem) => {
                        self.address(&mem, false);
                        if mem.size == OperandSize::Dword {
                            self.load_mem_preserving(4, T0, &[], None, LoadPreserve::XmmHomes);
                        } else {
                            self.load_mem(size_bytes(mem.size), T0, &[]);
                            self.xmm_reload();
                        }
                    }
                    Operand::Immediate(_) => return false,
                }
                self.asm.emit(a64::fmov_d_x(Self::xmm_home(dst), T0));
                self.xmm_mark_dirty(dst);
            }
            SseForm::Logic { op, dst, src } => {
                // x9:x10 the destination, x14:x15 the source (TURBO_SSE S3: from the homes).
                match src {
                    Sse3Source::Register(src) => {
                        self.xmm_ensure(src);
                        self.xmm_pair_gpr(14, 15, src);
                    }
                    Sse3Source::Memory(mem) => {
                        self.address(&mem, false);
                        self.aligned128();
                        self.host128(false);
                        self.xmm_reload();
                        self.asm.emit(a64::ldp(14, 15, 13, 0));
                        if self.memory_order == super::MemoryOrder::Tso {
                            self.asm.emit(0xD503_39BF); // DMB ISHLD
                        }
                    }
                }
                self.xmm_ensure(dst);
                self.xmm_pair_gpr(T0, T1, dst);
                for (d, s) in [(T0, 14), (T1, 15)] {
                    self.asm.emit(match op {
                        XmmLogic::And => a64::and_reg(true, d, d, s),
                        XmmLogic::Andn => a64::bic_reg(true, d, s, d),
                        XmmLogic::Or => a64::orr_reg(true, d, d, s),
                        XmmLogic::Xor => a64::eor_reg(true, d, d, s),
                    });
                }
                self.xmm_store_pair_home(dst, T0, T1);
            }
            SseForm::Paddq { dst, src } => {
                self.xmm_ensure(dst);
                self.xmm_pair_gpr(T0, T1, dst);
                self.xmm_ensure(src);
                self.xmm_pair_gpr(14, 15, src);
                self.asm.emit(a64::add_reg(true, T0, T0, 14, LSL, 0));
                self.asm.emit(a64::add_reg(true, T1, T1, 15, LSL, 0));
                self.xmm_store_pair_home(dst, T0, T1);
            }
            SseForm::Punpckldq { dst, src } => {
                // Only the low quadwords take part: d1:d0 in x9, s1:s0 in x14.
                self.xmm_ensure(dst);
                self.xmm_ensure(src);
                let asm = &mut self.asm;
                asm.emit(a64::fmov_x_d(T0, Self::xmm_home(dst)));
                asm.emit(a64::fmov_x_d(14, Self::xmm_home(src)));
                asm.emit(a64::lsr_imm(true, T1, T0, 32));
                asm.emit(a64::lsr_imm(true, 15, 14, 32));
                asm.emit(a64::uxtw(T0, T0));
                asm.emit(a64::orr_reg_shift(true, T0, T0, 14, LSL, 32));
                asm.emit(a64::orr_reg_shift(true, T1, T1, 15, LSL, 32));
                self.xmm_store_pair_home(dst, T0, T1);
            }
            SseForm::Punpcklqdq { dst, src } => {
                self.xmm_ensure(src);
                self.xmm_ensure(dst);
                let asm = &mut self.asm;
                asm.emit(a64::fmov_x_d(T0, Self::xmm_home(src)));
                asm.emit(a64::fmov_d_x(2, T0));
                asm.emit(a64::ins_d(Self::xmm_home(dst), 2, 1));
                self.xmm_mark_dirty(dst);
            }
            SseForm::Pshufd { dst, src, control } => {
                // The source quadwords x14 (dwords 0, 1) and x15 (2, 3); each result dword picks
                // one of them.
                self.xmm_ensure(src);
                self.xmm_pair_gpr(14, 15, src);
                let asm = &mut self.asm;
                let lane = |i: u8| {
                    let select = (control >> (2 * i)) & 3;
                    (if select < 2 { 14 } else { 15 }, 32 * u32::from(select & 1))
                };
                for (rd, low, high) in [(T0, 0u8, 1u8), (T1, 2, 3)] {
                    let (lo_reg, lo_shift) = lane(low);
                    let (hi_reg, hi_shift) = lane(high);
                    asm.emit(a64::ubfx(true, rd, lo_reg, lo_shift, 32));
                    asm.emit(a64::ubfx(true, 13, hi_reg, hi_shift, 32));
                    asm.emit(a64::orr_reg_shift(true, rd, rd, 13, LSL, 32));
                }
                self.xmm_store_pair_home(dst, T0, T1);
            }
            SseForm::Half {
                dst,
                dst_high,
                src,
                src_high,
            } => {
                self.xmm_ensure(src);
                self.xmm_ensure(dst);
                let asm = &mut self.asm;
                if src_high {
                    asm.emit(a64::dup_d(2, Self::xmm_home(src), 1));
                    asm.emit(a64::fmov_x_d(T0, 2));
                } else {
                    asm.emit(a64::fmov_x_d(T0, Self::xmm_home(src)));
                }
                asm.emit(a64::fmov_d_x(2, T0));
                if dst_high {
                    asm.emit(a64::ins_d(Self::xmm_home(dst), 2, 1));
                } else {
                    asm.emit(a64::ins_d0(Self::xmm_home(dst), 2));
                }
                self.xmm_mark_dirty(dst);
            }
            SseForm::ToGpr { src, dst, dword } => {
                // A 32-bit move zero-extends: MOVD r32, xmm clears bits 63:32 of the register.
                self.xmm_ensure(src);
                if dword {
                    self.asm.emit(a64::fmov_w_s(T0, Self::xmm_home(src)));
                } else {
                    self.asm.emit(a64::fmov_x_d(T0, Self::xmm_home(src)));
                }
                self.store_gpr64(T0, dst);
            }
            SseForm::LoadPart {
                xmm,
                mem,
                bytes,
                high,
                zero_rest,
            } => {
                debug_assert!(if zero_rest { !high } else { bytes == 8 });
                self.address(&mem, false);
                self.load_mem(bytes, T0, &[]);
                let home = Self::xmm_home(xmm);
                if zero_rest {
                    // x9 holds the value zero-extended (a 4-byte load included): the low quadword
                    // of the register, the high one cleared (FMOV D clears it).
                    self.asm.emit(a64::fmov_d_x(home, T0));
                } else {
                    self.xmm_ensure(xmm);
                    let asm = &mut self.asm;
                    asm.emit(a64::fmov_d_x(2, T0));
                    if high {
                        asm.emit(a64::ins_d(home, 2, 1));
                    } else {
                        asm.emit(a64::ins_d0(home, 2));
                    }
                }
                self.xmm_mark_dirty(xmm);
            }
            SseForm::StorePart {
                xmm,
                mem,
                bytes,
                high,
            } => {
                // The value first (the store's helper call clobbers the homes; T0 is
                // passed to it on a miss), then the address and the store.
                self.xmm_ensure(xmm);
                let home = Self::xmm_home(xmm);
                if high {
                    self.asm.emit(a64::dup_d(2, home, 1));
                    self.asm.emit(a64::fmov_x_d(T0, 2));
                } else if bytes == 4 {
                    self.asm.emit(a64::fmov_w_s(T0, home));
                } else {
                    self.asm.emit(a64::fmov_x_d(T0, home));
                }
                self.address(&mem, false);
                self.store_mem(bytes, T0, &[]);
            }
            SseForm::LowMove {
                dst,
                src,
                bytes,
                zero_rest,
            } => {
                self.xmm_ensure(src);
                self.asm.emit(a64::fmov_x_d(T0, Self::xmm_home(src)));
                let dreg = Self::xmm_home(dst);
                if zero_rest {
                    debug_assert_eq!(bytes, 8);
                    self.asm.emit(a64::fmov_d_x(dreg, T0));
                } else {
                    self.xmm_ensure(dst);
                    let asm = &mut self.asm;
                    if bytes == 8 {
                        asm.emit(a64::fmov_d_x(2, T0));
                        asm.emit(a64::ins_d0(dreg, 2));
                    } else {
                        asm.emit(a64::fmov_s_w(2, T0));
                        asm.emit(a64::ins_s0(dreg, 2));
                    }
                }
                self.xmm_mark_dirty(dst);
            }
            SseForm::ShiftImm {
                kind:
                    XmmShift::Arith {
                        bits: bits @ (16 | 32),
                    },
                dst,
                count,
            } => {
                if count != 0 {
                    self.xmm_ensure(dst);
                    let home = Self::xmm_home(dst);
                    let shift = u32::from(count).min(bits - 1);
                    self.asm.emit(if bits == 16 {
                        a64::sshr8h(home, home, shift)
                    } else {
                        a64::sshr4s(home, home, shift)
                    });
                    self.xmm_mark_dirty(dst);
                }
            }
            SseForm::ShiftImm { kind, dst, count } => {
                self.xmm_shift(kind, at(dst), u32::from(count));
            }
            SseForm::Vector { op, dst, src } => {
                // TURBO_SSE S3: the operands are the homes (the source in v1 for a memory
                // operand).
                let dreg = Self::xmm_home(dst);
                let sreg = match src {
                    Sse3Source::Register(src) => {
                        self.xmm_ensure(src);
                        Self::xmm_home(src)
                    }
                    Sse3Source::Memory(mem) => {
                        self.m128_source(&mem);
                        self.asm.emit(a64::ldr_q(1, 13, 0));
                        if self.memory_order == super::MemoryOrder::Tso {
                            self.asm.emit(0xD503_39BF); // DMB ISHLD
                        }
                        1
                    }
                };
                self.xmm_ensure(dst);
                self.asm.emit(match op {
                    VecKind::Op(op, size) => a64::vec3(op, size, dreg, dreg, sreg),
                    VecKind::And => a64::vand(dreg, dreg, sreg),
                    VecKind::Andn => a64::vbic(dreg, sreg, dreg),
                    VecKind::Or => a64::vorr(dreg, dreg, sreg),
                    VecKind::Xor => a64::veor(dreg, dreg, sreg),
                });
                self.xmm_mark_dirty(dst);
            }
            SseForm::MoveMask { dst, src } => {
                // Per quadword: the sign bits of its bytes (bits 8i + 7) times 0x0002040810204081
                // land in bits 56..63 in order (no two partial products meet), then down to bit 0.
                self.xmm_ensure(src);
                self.xmm_pair_gpr(14, 15, src);
                let asm = &mut self.asm;
                asm.mov_imm64(T1, 0x0002_0408_1020_4081);
                for r in [14, 15] {
                    asm.emit(a64::and_imm(true, r, r, 0x8080_8080_8080_8080).unwrap());
                    asm.emit(a64::mul(true, r, r, T1));
                    asm.emit(a64::lsr_imm(true, r, r, 56));
                }
                asm.emit(a64::orr_reg_shift(true, T0, 14, 15, LSL, 8));
                self.store_gpr64(T0, dst);
            }
            SseForm::MovmskFp { double, dst, src } => {
                self.xmm_ensure(src);
                self.xmm_pair_gpr(14, 15, src);
                let asm = &mut self.asm;
                if double {
                    // Bit 0 = sign of qword 0, bit 1 = sign of qword 1.
                    asm.emit(a64::lsr_imm(true, T0, 14, 63));
                    asm.emit(a64::lsr_imm(true, 13, 15, 63));
                    asm.emit(a64::orr_reg_shift(true, T0, T0, 13, LSL, 1));
                } else {
                    // Bits 0..3 = signs of dwords 0..3.
                    asm.emit(a64::ubfx(true, T0, 14, 31, 1));
                    asm.emit(a64::ubfx(true, 13, 14, 63, 1));
                    asm.emit(a64::orr_reg_shift(true, T0, T0, 13, LSL, 1));
                    asm.emit(a64::ubfx(true, 13, 15, 31, 1));
                    asm.emit(a64::orr_reg_shift(true, T0, T0, 13, LSL, 2));
                    asm.emit(a64::ubfx(true, 13, 15, 63, 1));
                    asm.emit(a64::orr_reg_shift(true, T0, T0, 13, LSL, 3));
                }
                self.store_gpr64(T0, dst);
            }
            SseForm::Permute128 { kind, dst, src } => {
                match src {
                    Sse3Source::Register(src) => {
                        self.xmm_ensure(src);
                        self.xmm_pair_gpr(14, 15, src);
                    }
                    Sse3Source::Memory(mem) => {
                        if kind == Sse3PermuteKind::Movddup {
                            self.address(&mem, false);
                            self.load_mem(8, 14, &[]);
                        } else if kind == Sse3PermuteKind::Lddqu {
                            // Two scalar spans of the unaligned 16-byte load; the scalar
                            // load stubs split a page crossing like the general step's
                            // tracked read does. The first span rides in T0: the second
                            // load's TLB check overwrites x13..x15.
                            self.address(&mem, false);
                            self.load_mem(8, T0, &[]);
                            self.asm.emit(a64::add_imm(true, ADDR, ADDR, 8, false));
                            // The first span (T0) must survive the second load's miss stub.
                            self.load_mem(8, 14, &[T0]);
                        } else {
                            self.m128_source(&mem);
                            self.asm.emit(a64::ldp(14, 15, 13, 0));
                            if self.memory_order == super::MemoryOrder::Tso {
                                self.asm.emit(0xD503_39BF); // DMB ISHLD
                            }
                        }
                    }
                }
                match kind {
                    Sse3PermuteKind::Movddup => {
                        self.xmm_store_pair_home(dst, 14, 14);
                    }
                    Sse3PermuteKind::Lddqu => {
                        self.xmm_store_pair_home(dst, T0, 14);
                    }
                    Sse3PermuteKind::Movshdup | Sse3PermuteKind::Movsldup => {
                        // Each result quadword broadcasts one source dword over its lanes:
                        // MOVSHDUP takes the high dword of each quadword (SRC[63:32] and
                        // SRC[127:96]), MOVSLDUP the low dword of each quadword (SRC[31:0]
                        // and SRC[95:64]).
                        let (lo_reg, lo_bit, hi_reg, hi_bit) = if kind == Sse3PermuteKind::Movshdup
                        {
                            (14, 32, 15, 32)
                        } else {
                            (14, 0, 15, 0)
                        };
                        let asm = &mut self.asm;
                        asm.emit(a64::ubfx(true, T0, lo_reg, lo_bit, 32));
                        asm.emit(a64::orr_reg_shift(true, T0, T0, T0, LSL, 32));
                        asm.emit(a64::ubfx(true, T1, hi_reg, hi_bit, 32));
                        asm.emit(a64::orr_reg_shift(true, T1, T1, T1, LSL, 32));
                        self.xmm_store_pair_home(dst, T0, T1);
                    }
                }
            }
            SseForm::ShuffleFp {
                kind,
                bits,
                vex,
                dst,
                src1,
                src,
                immediate,
            } => {
                if vex {
                    self.vex_gate();
                }
                // Per lane: src1's pair in x14/x15, src2's in T0/T1, the picks into
                // (T2, ADDR) through x13, then the lane store (the 256-bit second lane
                // goes through the ymm_hi slot like the other VEX forms). Lane 1's
                // aligned/TLB exits after lane 0's store are dynamically unreachable:
                // the 32-byte alignment gate puts both halves on one page and entry.
                for lane in 0..bits / 128 {
                    // Src2 first: its memory load's TLB check overwrites x13..x15, which
                    // would destroy src1's pair if it were loaded before.
                    match src {
                        Sse3Source::Register(r) => {
                            self.xmm_ensure(r);
                            if lane == 0 {
                                self.xmm_pair_gpr(T0, T1, r);
                            } else {
                                self.vex_load_hi(1, r);
                                self.vex_pair_from_reg(T0, T1, 1);
                            }
                        }
                        Sse3Source::Memory(mem) => {
                            self.address(&mem, false);
                            if bits == 256 && lane == 0 {
                                let exit = self.exit_before();
                                self.asm.emit(a64::and_imm(true, 15, ADDR, 0x1f).unwrap());
                                self.asm.cbnz_to(true, 15, exit);
                            }
                            self.m128_source(&mem);
                            self.asm
                                .emit(a64::ldp(T0, T1, 13, if lane == 0 { 0 } else { 16 }));
                            if self.memory_order == super::MemoryOrder::Tso {
                                self.asm.emit(0xD503_39BF); // DMB ISHLD
                            }
                        }
                    }
                    if lane == 0 {
                        self.xmm_ensure(src1);
                        self.xmm_pair_gpr(14, 15, src1);
                    } else {
                        self.vex_load_hi(1, src1);
                        self.vex_pair_from_reg(14, 15, 1);
                    }
                    let asm = &mut self.asm;
                    match kind {
                        SseLogicPermuteKind::Shufps => {
                            for i in 0..4u32 {
                                let sel = u32::from((immediate >> (2 * i)) & 3);
                                let (reg, bit) = if i < 2 {
                                    ([14, 15][(sel / 2) as usize], 32 * (sel % 2))
                                } else {
                                    ([T0, T1][(sel / 2) as usize], 32 * (sel % 2))
                                };
                                let (out, pos) = if i < 2 {
                                    (T2, 32 * i)
                                } else {
                                    (ADDR, 32 * (i - 2))
                                };
                                if i % 2 == 0 {
                                    asm.emit(a64::ubfx(true, out, reg, bit, 32));
                                } else {
                                    asm.emit(a64::ubfx(true, 13, reg, bit, 32));
                                    asm.emit(a64::bfi(true, out, 13, pos, 32));
                                }
                            }
                        }
                        SseLogicPermuteKind::Shufpd => {
                            // The upper lane selects by imm8[3:2] (Intel VSHUFPD); the
                            // legacy 128-bit form has only lane 0 and reads imm8[1:0].
                            let imm = immediate >> (2 * lane);
                            let s1 = if imm & 1 != 0 { 15 } else { 14 };
                            asm.emit(a64::mov_reg(true, T2, s1));
                            let s2 = if imm & 2 != 0 { T1 } else { T0 };
                            asm.emit(a64::mov_reg(true, ADDR, s2));
                        }
                        SseLogicPermuteKind::Unpcklps | SseLogicPermuteKind::Unpckhps => {
                            // [s1.d0, s2.d0] into T2, [s1.d1, s2.d1] into ADDR (low halves);
                            // [s1.d2, s2.d2] / [s1.d3, s2.d3] for the high halves.
                            if kind == SseLogicPermuteKind::Unpcklps {
                                asm.emit(a64::ubfx(true, T2, 14, 0, 32));
                                asm.emit(a64::ubfx(true, 13, T0, 0, 32));
                                asm.emit(a64::bfi(true, T2, 13, 32, 32));
                                asm.emit(a64::ubfx(true, ADDR, 14, 32, 32));
                                asm.emit(a64::ubfx(true, 13, T0, 32, 32));
                                asm.emit(a64::bfi(true, ADDR, 13, 32, 32));
                            } else {
                                asm.emit(a64::ubfx(true, T2, 15, 0, 32));
                                asm.emit(a64::ubfx(true, 13, T1, 0, 32));
                                asm.emit(a64::bfi(true, T2, 13, 32, 32));
                                asm.emit(a64::ubfx(true, ADDR, 15, 32, 32));
                                asm.emit(a64::ubfx(true, 13, T1, 32, 32));
                                asm.emit(a64::bfi(true, ADDR, 13, 32, 32));
                            }
                        }
                        SseLogicPermuteKind::Unpcklpd | SseLogicPermuteKind::Unpckhpd => {
                            let (s1, s2) = if kind == SseLogicPermuteKind::Unpckhpd {
                                (15, T1)
                            } else {
                                (14, T0)
                            };
                            asm.emit(a64::mov_reg(true, T2, s1));
                            asm.emit(a64::mov_reg(true, ADDR, s2));
                        }
                        _ => unreachable!("the sse_form gives ShuffleFp only shuffle/unpack kinds"),
                    }
                    if lane == 0 {
                        self.xmm_store_pair_home(dst, T2, ADDR);
                    } else {
                        self.asm.emit(a64::fmov_d_x(0, T2));
                        self.asm.emit(a64::fmov_d_x(2, ADDR));
                        self.asm.emit(a64::ins_d(0, 2, 1));
                        self.vex_store_hi(0, dst);
                    }
                }
                if vex && bits == 128 {
                    self.vex_zero_upper(dst);
                }
            }
            SseForm::ShuffleWords {
                dst,
                src,
                control,
                high,
            } => {
                // The source quadwords in x14 (low) and x15 (high).
                match src {
                    Sse3Source::Register(src) => {
                        self.xmm_ensure(src);
                        self.xmm_pair_gpr(14, 15, src);
                    }
                    Sse3Source::Memory(mem) => {
                        self.m128_source(&mem);
                        self.asm.emit(a64::ldp(14, 15, 13, 0));
                        if self.memory_order == super::MemoryOrder::Tso {
                            self.asm.emit(0xD503_39BF); // DMB ISHLD
                        }
                    }
                }
                let quadword = if high { 15 } else { 14 };
                let asm = &mut self.asm;
                for word in 0..4u32 {
                    let select = u32::from(control >> (2 * word)) & 3;
                    if word == 0 {
                        asm.emit(a64::ubfx(true, T0, quadword, 16 * select, 16));
                    } else {
                        asm.emit(a64::ubfx(true, 13, quadword, 16 * select, 16));
                        asm.emit(a64::bfi(true, T0, 13, 16 * word, 16));
                    }
                }
                if high {
                    self.xmm_store_pair_home(dst, 14, T0);
                } else {
                    self.xmm_store_pair_home(dst, T0, 15);
                }
            }
            SseForm::ExtractLane {
                bytes,
                lane,
                src,
                dst,
            } => {
                // The lane out of the home, zero-extended into T0 (a 32-bit destination's
                // upper bits clear): through v2 for the high quadword.
                self.xmm_ensure(src);
                let home = Self::xmm_home(src);
                let byte_off = bytes * u32::from(lane);
                let asm = &mut self.asm;
                if byte_off >= 8 {
                    asm.emit(a64::dup_d(2, home, 1));
                } else {
                    asm.emit(a64::vorr(2, home, home));
                }
                asm.emit(a64::fmov_x_d(T0, 2));
                if byte_off % 8 != 0 {
                    asm.emit(a64::lsr_imm(true, T0, T0, (byte_off % 8) * 8));
                }
                if bytes < 8 {
                    asm.emit(a64::ubfx(true, T0, T0, 0, bytes * 8));
                }
                match dst {
                    ExtractDest::Gpr(reg) => self.store_gpr64(T0, reg),
                    ExtractDest::Mem(mem) => {
                        self.address(&mem, false);
                        self.store_mem(bytes, T0, &[]);
                    }
                }
            }
            SseForm::Pshufb { dst, src } => {
                // TURBO_SSE S3: the table is the destination home, the index source its
                // home (v1 for a memory operand), v2 the transformed index:
                // `(src & 0x0F) | ((src >> 7) << 4)` per byte, so a set high bit makes
                // the index 16..31 and TBL yields zero, exactly PSHUFB's rule (indices
                // 16..127 wrap by & 0x0F instead of zeroing, which TBL alone would not do).
                let dreg = Self::xmm_home(dst);
                let sreg = match src {
                    Sse3Source::Register(src) => {
                        self.xmm_ensure(src);
                        Self::xmm_home(src)
                    }
                    Sse3Source::Memory(mem) => {
                        self.m128_source(&mem);
                        self.asm.emit(a64::ldr_q(1, 13, 0));
                        if self.memory_order == super::MemoryOrder::Tso {
                            self.asm.emit(0xD503_39BF); // DMB ISHLD
                        }
                        1
                    }
                };
                self.xmm_ensure(dst);
                let asm = &mut self.asm;
                asm.emit(a64::movi0f16b(4));
                asm.emit(a64::vand(2, sreg, 4));
                asm.emit(a64::ushr16b(3, sreg, 7));
                asm.emit(a64::shl16b(3, 3, 4));
                asm.emit(a64::vorr(2, 2, 3));
                asm.emit(a64::vorr(3, dreg, dreg));
                asm.emit(a64::tbl16b(dreg, 3, 2));
                self.xmm_mark_dirty(dst);
            }
            SseForm::Pack { kind, dst, src } => {
                // TURBO_SSE S3: the narrowed halves (v2/v3, low quadword each) come from
                // the homes (the source in v1 for a memory operand) and are stored back
                // as the two quadwords of the destination home.
                let dreg = Self::xmm_home(dst);
                let sreg = match src {
                    Sse3Source::Register(src) => {
                        self.xmm_ensure(src);
                        Self::xmm_home(src)
                    }
                    Sse3Source::Memory(mem) => {
                        self.m128_source(&mem);
                        self.asm.emit(a64::ldr_q(1, 13, 0));
                        if self.memory_order == super::MemoryOrder::Tso {
                            self.asm.emit(0xD503_39BF); // DMB ISHLD
                        }
                        1
                    }
                };
                self.xmm_ensure(dst);
                let asm = &mut self.asm;
                match kind {
                    PackKind::Sswb => {
                        asm.emit(a64::sqxtn8b(2, dreg));
                        asm.emit(a64::sqxtn8b(3, sreg));
                    }
                    PackKind::Uswb => {
                        asm.emit(a64::sqxtun8b(2, dreg));
                        asm.emit(a64::sqxtun8b(3, sreg));
                    }
                    PackKind::Ssdw => {
                        asm.emit(a64::sqxtn4h(2, dreg));
                        asm.emit(a64::sqxtn4h(3, sreg));
                    }
                    PackKind::Usdw => {
                        asm.emit(a64::sqxtun4h(2, dreg));
                        asm.emit(a64::sqxtun4h(3, sreg));
                    }
                }
                asm.emit(a64::fmov_x_d(14, 2));
                asm.emit(a64::fmov_x_d(15, 3));
                self.xmm_store_pair_home(dst, 14, 15);
            }
            SseForm::Pinsrw {
                dst,
                src,
                lane,
                bytes,
            } => {
                // The source lane first (a memory helper may clobber the SIMD registers and
                // x16), then the destination quadwords in x14/x15 with the lane inserted.
                self.source_value(src, T0, lane_size(bytes), &[]);
                self.xmm_ensure(dst);
                self.xmm_pair_gpr(14, 15, dst);
                let asm = &mut self.asm;
                let bytepos = bytes * u32::from(lane);
                let quad = if bytepos < 8 { 14 } else { 15 };
                if bytes == 8 {
                    asm.emit(a64::mov_reg(true, quad, T0));
                } else {
                    asm.emit(a64::bfi(true, quad, T0, (bytepos % 8) * 8, bytes * 8));
                }
                self.xmm_store_pair_home(dst, 14, 15);
            }
            SseForm::FpArith {
                kind,
                shape,
                dst,
                src,
            } => {
                if kind == SseFpArithKind::Sqrt {
                    self.fp_sqrt(shape, dst, src);
                } else {
                    self.fp_arith(kind, shape, dst, src, bounded_packed);
                }
            }
            SseForm::FpCmp {
                shape,
                predicate,
                dst,
                src,
            } => {
                self.fp_cmp(shape, predicate, dst, src);
            }
            SseForm::Pclmul {
                dst,
                src,
                immediate,
            } => {
                self.pclmul(dst, src, immediate);
            }
            SseForm::Aes {
                kind,
                bits,
                vex,
                dst,
                src1,
                src,
                immediate,
            } => {
                if vex {
                    self.vex_gate();
                }
                self.aes(kind, bits, dst, src1, src, immediate);
                if vex && bits == 128 {
                    self.vex_zero_upper(dst);
                }
            }
            SseForm::Vnni {
                bits,
                dst,
                src1,
                src,
            } => {
                self.vex_gate();
                if bits == 256 {
                    self.vex_vnni256(dst, src1, src);
                } else {
                    self.vnni128(dst, src1, src);
                    self.vex_zero_upper(dst);
                }
            }
            SseForm::Sha {
                kind,
                dst,
                src,
                immediate,
            } => {
                self.sha(kind, dst, src, immediate);
            }
            SseForm::Evex {
                kind,
                bits,
                evex_encoding,
                dst,
                src1,
                src,
                immediate,
            } => {
                self.vex_gate();
                if evex_encoding {
                    let exit = self.exit_before();
                    self.asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_XCR0_EVEX));
                    self.asm.cbz_to(true, 16, exit);
                }
                if bits == 256 {
                    self.evex256(kind, dst, src1, src, immediate);
                } else {
                    self.evex128(kind, dst, src1, src, immediate);
                    self.vex_zero_upper(dst);
                }
            }
            SseForm::F16c {
                to_half,
                wide,
                vex,
                dst,
                src,
                immediate,
            } => {
                if vex {
                    self.vex_gate();
                }
                self.f16c(to_half, wide, vex, dst, src, immediate);
            }
            SseForm::VexFpArith128 {
                kind,
                shape,
                bits,
                dst,
                src1,
                src,
            } => {
                self.vex_gate();
                if bits == 256 {
                    if kind == SseFpArithKind::Sqrt {
                        self.vex_sqrt256(shape, dst, src);
                    } else {
                        self.vex_arith256(kind, shape, dst, src1, src);
                    }
                } else if kind == SseFpArithKind::Sqrt {
                    self.fp_sqrt_base(shape, dst, Some(src1), src);
                } else {
                    self.fp_arith_src1(kind, shape, dst, src1, src);
                }
                if bits == 128 {
                    self.vex_zero_upper(dst);
                }
            }
            SseForm::Fma {
                kind,
                form,
                shape,
                bits,
                dst,
                src1,
                src,
            } => {
                self.vex_gate();
                if bits == 256 {
                    self.vex_fma256(kind, form, shape, dst, src1, src);
                } else {
                    self.fp_fma(kind, form, shape, dst, src1, src);
                    self.vex_zero_upper(dst);
                }
            }
            SseForm::Fma4 {
                kind,
                shape,
                dst,
                src1,
                src,
                imm_reg,
                imm_is_src2,
            } => {
                self.vex_gate();
                self.fp_fma4(kind, shape, dst, src1, src, imm_reg, imm_is_src2);
                self.vex_zero_upper(dst);
            }
            SseForm::VexFpCmp128 {
                shape,
                predicate,
                bits,
                dst,
                src1,
                src,
            } => {
                self.vex_gate();
                if bits == 256 {
                    self.vex_cmp256(shape, predicate, dst, src1, src);
                } else {
                    self.fp_cmp_src1(shape, predicate, dst, src1, src);
                    self.vex_zero_upper(dst);
                }
            }
            SseForm::FpCvt { kind, dst, src } => {
                self.fp_cvt(kind, dst, src);
            }
            SseForm::FpComi {
                ordered,
                double,
                dst,
                src,
            } => {
                self.fp_comi(ordered, double, dst, src);
            }
            SseForm::VexFpComi {
                ordered,
                double,
                dst,
                src,
            } => {
                self.vex_gate();
                self.fp_comi(ordered, double, dst, src);
            }
            SseForm::CvtFromInt { double, dst, src } => {
                self.cvt_from_int(double, dst, src);
            }
            SseForm::CvtToInt {
                double,
                truncate,
                dst,
                src,
            } => {
                self.cvt_to_int(double, truncate, dst, src);
            }
            SseForm::FpApprox {
                rsqrt,
                scalar,
                dst,
                src,
            } => {
                self.fp_approx(rsqrt, scalar, dst, src);
            }
            SseForm::FpRound {
                shape,
                dst,
                src,
                immediate,
            } => {
                self.fp_round(shape, dst, src, immediate);
            }
            SseForm::FpDot {
                double,
                dst,
                src,
                immediate,
            } => {
                self.fp_dot(double, dst, src, immediate);
            }
            SseForm::Mpsadbw {
                dst,
                src,
                immediate,
            } => {
                // TURBO_SSE S5: a memory source is taken first — one snapshot load of the
                // four source bytes into x13 (the aligned host address from `m128_source`;
                // an exit there leaves the guest destination untouched), so every lane sums
                // the same source bytes even under a concurrent write, with the TSO barrier
                // after the load like the other templates. The sums are then computed in
                // T0/T1 from byte reloads of the ctx XMM registers (the destination register
                // itself is only written by the final store).
                let source_block = u32::from(immediate & 3) * 4;
                let dest_block = u32::from(immediate >> 2 & 1) * 4;
                if let Sse3Source::Memory(mem) = src {
                    self.m128_source(&mem);
                    self.asm.emit(a64::ldr_imm(4, 13, 13, source_block));
                    if self.memory_order == super::MemoryOrder::Tso {
                        self.asm.emit(0xD503_39BF); // DMB ISHLD
                    }
                }
                let asm = &mut self.asm;
                asm.emit(a64::movz(true, T0, 0, 0));
                asm.emit(a64::movz(true, T1, 0, 0));
                for i in 0..8u32 {
                    asm.emit(a64::movz(true, 11, 0, 0));
                    for j in 0..4u32 {
                        match src {
                            Sse3Source::Register(s) => {
                                asm.emit(a64::ldr_imm(
                                    1,
                                    15,
                                    16,
                                    at(dst) as u32 + dest_block + i + j,
                                ));
                                asm.emit(a64::ldr_imm(1, 14, 16, at(s) as u32 + source_block + j));
                            }
                            Sse3Source::Memory(_) => {
                                asm.emit(a64::ldr_imm(
                                    1,
                                    15,
                                    16,
                                    at(dst) as u32 + dest_block + i + j,
                                ));
                                // The snapshot in x13 (see above), byte `j` of it.
                                asm.emit(a64::ubfx(true, 14, 13, j * 8, 8));
                            }
                        }
                        asm.emit(a64::sub_reg(true, 14, 15, 14, LSL, 0));
                        asm.emit(a64::asr_imm(true, 12, 14, 63));
                        asm.emit(a64::eor_reg_shift(true, 14, 14, 12, LSL, 0));
                        asm.emit(a64::sub_reg(true, 14, 14, 12, LSL, 0));
                        asm.emit(a64::add_reg(true, 11, 11, 14, LSL, 0));
                    }
                    let pos = i * 16;
                    if pos < 64 {
                        asm.emit(a64::bfi(true, T0, 11, pos, 16));
                    } else {
                        asm.emit(a64::bfi(true, T1, 11, pos - 64, 16));
                    }
                }
                asm.emit(a64::stp(T0, T1, 16, at(dst)));
            }
            SseForm::Ptest { dst, src } => {
                // TURBO_SSE S5: x14:x15 the source, T0:T1 the destination. ZF = (dst AND src)
                // all zero, CF = (src AND NOT dst) all zero (SDM Vol. 2B "PTEST"); the other
                // arithmetic flags clear. The host NZCV carries ZF in Z and CF inverted in C
                // (the POPCNT convention).
                match src {
                    Sse3Source::Register(src) => self.asm.emit(a64::ldp(14, 15, 16, at(src))),
                    Sse3Source::Memory(mem) => {
                        self.m128_source(&mem);
                        self.asm.emit(a64::ldp(14, 15, 13, 0));
                        if self.memory_order == super::MemoryOrder::Tso {
                            self.asm.emit(0xD503_39BF); // DMB ISHLD
                        }
                    }
                }
                {
                    let asm = &mut self.asm;
                    asm.emit(a64::ldp(T0, T1, 16, at(dst)));
                    // x13 = (src & !dst) over both quadwords (the high half into x12: x15 must
                    // stay the intact source for the AND below); T0 = (dst & src) over both.
                    asm.emit(a64::bic_reg(true, 13, 14, T0));
                    asm.emit(a64::bic_reg(true, 12, 15, T1));
                    asm.emit(a64::orr_reg(true, 13, 13, 12));
                    asm.emit(a64::and_reg(true, T0, T0, 14));
                    asm.emit(a64::and_reg(true, T1, T1, 15));
                    asm.emit(a64::orr_reg(true, T0, T0, T1));
                    asm.emit(a64::subs_imm(true, XZR, T0, 0, false));
                    asm.emit(a64::cset(true, 14, Cond::Eq)); // ZF
                    asm.emit(a64::subs_imm(true, XZR, 13, 0, false));
                    asm.emit(a64::cset(true, 15, Cond::Eq)); // CF
                    // NZCV = ZF<<30 | (1-CF)<<29 (N and V clear) in x13.
                    asm.emit(a64::movz(true, 13, 0, 0));
                    asm.emit(a64::orr_reg_shift(true, 13, 13, 14, LSL, 30));
                    asm.emit(a64::movz(true, 14, 1, 0));
                    asm.emit(a64::sub_reg(true, 14, 14, 15, LSL, 0));
                    asm.emit(a64::orr_reg_shift(true, 13, 13, 14, LSL, 29));
                    asm.emit(a64::msr_nzcv(13));
                }
                self.emit_defined(Defined {
                    keep: 0,
                    set: od_isa::ARITHMETIC_FLAGS,
                });
                let asm = &mut self.asm;
                // PF cleared (odd parity in the low byte of x26), AF clear.
                asm.emit(a64::movz(true, 26, 1, 0));
                asm.emit(a64::movz(true, 27, 0, 0));
            }
            SseForm::Pmuldq { dst, src } => {
                // TURBO_SSE S5: the signed products of dword lanes 0 and 2 (the low dword of
                // each quadword), sign-extended, then multiplied as quadwords.
                match src {
                    Sse3Source::Register(src) => self.asm.emit(a64::ldp(14, 15, 16, at(src))),
                    Sse3Source::Memory(mem) => {
                        self.m128_source(&mem);
                        self.asm.emit(a64::ldp(14, 15, 13, 0));
                        if self.memory_order == super::MemoryOrder::Tso {
                            self.asm.emit(0xD503_39BF); // DMB ISHLD
                        }
                    }
                }
                let asm = &mut self.asm;
                asm.emit(a64::ldp(T0, T1, 16, at(dst)));
                // x12/x13 the sign-extended lanes (x14/x15 keep the source quadwords).
                asm.emit(a64::sbfx(true, 13, T0, 0, 32));
                asm.emit(a64::sbfx(true, 12, 14, 0, 32));
                asm.emit(a64::mul(true, T0, 13, 12));
                asm.emit(a64::sbfx(true, 13, T1, 0, 32));
                asm.emit(a64::sbfx(true, 12, 15, 0, 32));
                asm.emit(a64::mul(true, T1, 13, 12));
                asm.emit(a64::stp(T0, T1, 16, at(dst)));
            }
            SseForm::Widen {
                signed,
                from,
                to,
                dst,
                src,
            } => {
                // TURBO_SSE S5: the low `from * lanes` source bytes in x14, widened lane by lane
                // into T0/T1 (the first lane of each quadword moves the whole register, so the
                // sign/zero fill above the lane is overwritten by the following inserts).
                match src {
                    Sse41Operand::Xmm(s) => self.asm.emit(a64::ldr_imm(8, 14, 16, at(s) as u32)),
                    Sse41Operand::Memory(mem) => {
                        self.address(&mem, false);
                        self.load_mem(from * (16 / to), 14, &[]);
                        self.xmm_reload();
                    }
                    Sse41Operand::Gpr(_) => {
                        unreachable!("sse41_form admits only xmm/memory sources")
                    }
                }
                let asm = &mut self.asm;
                for i in 0..16 / to {
                    let dq = if i * to < 8 { T0 } else { T1 };
                    let pos = (i % (8 / to)) * to * 8;
                    asm.emit(if signed {
                        a64::sbfx(true, 13, 14, i * from * 8, from * 8)
                    } else {
                        a64::ubfx(true, 13, 14, i * from * 8, from * 8)
                    });
                    if pos == 0 {
                        asm.emit(a64::mov_reg(true, dq, 13));
                    } else {
                        asm.emit(a64::bfi(true, dq, 13, pos, to * 8));
                    }
                }
                asm.emit(a64::stp(T0, T1, 16, at(dst)));
            }
            SseForm::BlendImm {
                elem,
                dst,
                src,
                immediate,
            } => {
                // TURBO_SSE S5: the source quadwords in x14/x15, element-by-element inserts
                // into the destination quadwords T0/T1 where the immediate bit is set.
                match src {
                    Sse3Source::Register(src) => self.asm.emit(a64::ldp(14, 15, 16, at(src))),
                    Sse3Source::Memory(mem) => {
                        self.m128_source(&mem);
                        self.asm.emit(a64::ldp(14, 15, 13, 0));
                        if self.memory_order == super::MemoryOrder::Tso {
                            self.asm.emit(0xD503_39BF); // DMB ISHLD
                        }
                    }
                }
                let asm = &mut self.asm;
                asm.emit(a64::ldp(T0, T1, 16, at(dst)));
                for i in 0..16 / elem {
                    if immediate >> i & 1 == 0 {
                        continue;
                    }
                    let pos = i * elem * 8;
                    let (dq, sq) = if pos < 64 { (T0, 14) } else { (T1, 15) };
                    let p = pos % 64;
                    asm.emit(a64::ubfx(true, 13, sq, p, elem * 8));
                    asm.emit(a64::bfi(true, dq, 13, p, elem * 8));
                }
                asm.emit(a64::stp(T0, T1, 16, at(dst)));
            }
            SseForm::Blendv { elem, dst, src } => {
                // TURBO_SSE S5: v1 the source, v0 the destination, v2 the XMM0 mask expanded by
                // an arithmetic shift right (all ones where the element's sign bit is set),
                // then BIT selects per bit.
                match src {
                    Sse3Source::Register(src) => self.asm.emit(a64::ldr_q(1, 16, at(src) as u32)),
                    Sse3Source::Memory(mem) => {
                        self.m128_source(&mem);
                        self.asm.emit(a64::ldr_q(1, 13, 0));
                        if self.memory_order == super::MemoryOrder::Tso {
                            self.asm.emit(0xD503_39BF); // DMB ISHLD
                        }
                    }
                }
                let asm = &mut self.asm;
                asm.emit(a64::ldr_q(0, 16, at(dst) as u32));
                asm.emit(a64::ldr_q(2, 16, 0));
                asm.emit(match elem {
                    1 => a64::sshr16b(2, 2, 7),
                    4 => a64::sshr4s(2, 2, 31),
                    _ => a64::sshr2d(2, 2, 63),
                });
                asm.emit(a64::vbit16b(0, 1, 2));
                asm.emit(a64::str_q(0, 16, at(dst) as u32));
            }
            SseForm::Insertps {
                dst,
                src,
                immediate,
            } => {
                // TURBO_SSE S5: the dword first (a register source's dword is selected by
                // imm8[7:6], a memory source is the dword itself), then the insert, then the
                // zeroing of the lanes imm8[3:0] select (the general step's order).
                match src {
                    Sse41Operand::Xmm(s) => self.asm.emit(a64::ldr_imm(
                        4,
                        14,
                        16,
                        at(s) as u32 + u32::from(immediate >> 6) * 4,
                    )),
                    Sse41Operand::Memory(mem) => {
                        self.address(&mem, false);
                        self.load_mem(4, 14, &[]);
                        self.xmm_reload();
                    }
                    Sse41Operand::Gpr(_) => {
                        unreachable!("sse41fp_form admits only xmm/memory sources")
                    }
                }
                let asm = &mut self.asm;
                asm.emit(a64::ldp(T0, T1, 16, at(dst)));
                let lane = |i: u32| if i < 2 { T0 } else { T1 };
                let dest = u32::from(immediate >> 4 & 3);
                asm.emit(a64::bfi(true, lane(dest), 14, (dest % 2) * 32, 32));
                for i in 0..4u32 {
                    if immediate >> i & 1 != 0 {
                        asm.emit(a64::bfi(true, lane(i), XZR, (i % 2) * 32, 32));
                    }
                }
                asm.emit(a64::stp(T0, T1, 16, at(dst)));
            }
            SseForm::Phminposuw { dst, src } => {
                // TURBO_SSE S5: x14:x15 the source; x13 the running minimum, x12 its index
                // (the lowest on a tie: the compare is unsigned strictly-below). T1 is the
                // index scratch, then the zero high quadword of the result.
                match src {
                    Sse3Source::Register(src) => self.asm.emit(a64::ldp(14, 15, 16, at(src))),
                    Sse3Source::Memory(mem) => {
                        self.m128_source(&mem);
                        self.asm.emit(a64::ldp(14, 15, 13, 0));
                        if self.memory_order == super::MemoryOrder::Tso {
                            self.asm.emit(0xD503_39BF); // DMB ISHLD
                        }
                    }
                }
                // The compares below set the host NZCV; the guest flags are untouched by
                // PHMINPOSUW, so the entry NZCV goes through the context and back.
                self.asm.emit(a64::mrs_nzcv(16));
                self.asm.emit(a64::str_imm(8, 16, 21, super::CTX_NZCV));
                self.xmm_reload();
                let asm = &mut self.asm;
                asm.emit(a64::ubfx(true, 13, 14, 0, 16));
                asm.emit(a64::movz(true, 12, 0, 0));
                for i in 1..8u32 {
                    let (sq, pos) = if i < 4 {
                        (14, i * 16)
                    } else {
                        (15, (i - 4) * 16)
                    };
                    asm.emit(a64::ubfx(true, 11, sq, pos, 16));
                    asm.emit(a64::subs_reg(true, XZR, 11, 13));
                    asm.emit(a64::csel(true, 13, 11, 13, Cond::Lo));
                    asm.emit(a64::movz(true, T1, i, 0));
                    asm.emit(a64::csel(true, 12, T1, 12, Cond::Lo));
                }
                asm.emit(a64::mov_reg(true, T0, 13));
                asm.emit(a64::orr_reg_shift(true, T0, T0, 12, LSL, 16));
                asm.emit(a64::movz(true, T1, 0, 0));
                asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_NZCV));
                asm.emit(a64::msr_nzcv(16));
                asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_XMM));
                asm.emit(a64::stp(T0, T1, 16, at(dst)));
            }
            SseForm::PcmpStrx {
                kind,
                xmm,
                src,
                immediate,
                rex_w,
            } => {
                // TURBO_SSE S5: the PCMPISTRI shape (entry NZCV through the context, status 1
                // leaves to the general step with it restored, status 0 takes the helper's
                // flags from `ctx.cmp_a`); the register form passes the XMM number, the memory
                // form the linear address in ADDR.
                if let Sse3Source::Memory(mem) = src {
                    self.address(&mem, false);
                }
                let exit = self.exit_before();
                {
                    let asm = &mut self.asm;
                    asm.emit(a64::mrs_nzcv(16));
                    asm.emit(a64::str_imm(8, 16, 21, super::CTX_NZCV));
                    emit_pins(asm, self.gpr, false);
                    asm.emit(a64::mov_reg(true, 0, 21));
                    asm.emit(a64::mov_reg(true, 1, 19));
                    asm.mov_imm64(2, u64::from(xmm));
                    match src {
                        Sse3Source::Register(s) => asm.mov_imm64(3, u64::from(s)),
                        Sse3Source::Memory(_) => asm.emit(a64::mov_reg(true, 3, ADDR)),
                    }
                    asm.mov_imm64(4, u64::from(immediate));
                    asm.mov_imm64(5, u64::from(kind));
                    asm.mov_imm64(6, u64::from(rex_w));
                    asm.emit(a64::ldr_imm(
                        8,
                        16,
                        21,
                        if matches!(src, Sse3Source::Memory(_)) {
                            super::CTX_PCMPSTRX_MEMORY_HELPER
                        } else {
                            super::CTX_PCMPSTRX_HELPER
                        },
                    ));
                    emit_restore_deferred_fpsr(asm);
                    asm.emit(a64::blr(16));
                    emit_pins(asm, self.gpr, true);
                    asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_NZCV));
                    asm.emit(a64::msr_nzcv(16));
                    asm.cbnz_to(true, 0, exit);
                    asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_CMP_A));
                    asm.emit(a64::msr_nzcv(16));
                }
                self.emit_defined(Defined {
                    keep: 0,
                    set: od_isa::ARITHMETIC_FLAGS,
                });
                let asm = &mut self.asm;
                // PF and AF are cleared: a result of odd parity and no AF.
                asm.emit(a64::movz(true, 26, 1, 0));
                asm.emit(a64::movz(true, 27, 0, 0));
            }
            SseForm::Sse2Scalar { kind, dst, src } => {
                // TURBO_SSE S4: the source quadwords in x14/x15, the destination in T0/T1;
                // every lane is read before it is overwritten.
                match src {
                    Sse3Source::Register(src) => self.asm.emit(a64::ldp(14, 15, 16, at(src))),
                    Sse3Source::Memory(mem) => {
                        self.m128_source(&mem);
                        self.asm.emit(a64::ldp(14, 15, 13, 0));
                        if self.memory_order == super::MemoryOrder::Tso {
                            self.asm.emit(0xD503_39BF); // DMB ISHLD
                        }
                    }
                }
                let asm = &mut self.asm;
                asm.emit(a64::ldp(T0, T1, 16, at(dst)));
                match kind {
                    Sse2ScalarKind::MulHw | Sse2ScalarKind::MulHuw => {
                        // SMULH/UMULH return bits 127:64 of the 64x64 product: the first
                        // operand shifted left 48 makes that the 16x16 product's bits 31:16.
                        for i in 0..8u32 {
                            let (dq, sq) = if i < 4 { (T0, 14) } else { (T1, 15) };
                            let pos = (i % 4) * 16;
                            if kind == Sse2ScalarKind::MulHw {
                                asm.emit(a64::sbfx(true, 12, dq, pos, 16));
                                asm.emit(a64::sbfx(true, 11, sq, pos, 16));
                                asm.emit(a64::lsl_imm(true, 12, 12, 48));
                                asm.emit(a64::smulh(12, 12, 11));
                            } else {
                                asm.emit(a64::ubfx(true, 12, dq, pos, 16));
                                asm.emit(a64::ubfx(true, 11, sq, pos, 16));
                                asm.emit(a64::lsl_imm(true, 12, 12, 48));
                                asm.emit(a64::umulh(12, 12, 11));
                            }
                            asm.emit(a64::bfi(true, dq, 12, pos, 16));
                        }
                    }
                    Sse2ScalarKind::Maddwd => {
                        for i in 0..4u32 {
                            let (dq, sq) = if i < 2 { (T0, 14) } else { (T1, 15) };
                            let pos = (i % 2) * 32;
                            asm.emit(a64::sbfx(true, 12, dq, pos, 16));
                            asm.emit(a64::sbfx(true, 11, sq, pos, 16));
                            asm.emit(a64::mul(true, 12, 12, 11));
                            asm.emit(a64::sbfx(true, 11, dq, pos + 16, 16));
                            asm.emit(a64::sbfx(true, 13, sq, pos + 16, 16));
                            asm.emit(a64::mul(true, 11, 11, 13));
                            asm.emit(a64::add_reg(true, 12, 12, 11, LSL, 0));
                            asm.emit(a64::bfi(true, dq, 12, pos, 32));
                        }
                    }
                    Sse2ScalarKind::MulUdq => {
                        for i in 0..2u32 {
                            let (dq, sq) = if i == 0 { (T0, 14) } else { (T1, 15) };
                            asm.emit(a64::ubfx(true, 12, dq, 0, 32));
                            asm.emit(a64::ubfx(true, 11, sq, 0, 32));
                            asm.emit(a64::mul(true, 12, 12, 11));
                            asm.emit(a64::mov_reg(true, dq, 12));
                        }
                    }
                    Sse2ScalarKind::Psadbw => {
                        // Both halves from the loaded quadwords (x11 the running sum; the
                        // destination half is overwritten only after its sum is complete).
                        for (dq, sq) in [(T0, 14u32), (T1, 15u32)] {
                            asm.emit(a64::movz(true, 11, 0, 0));
                            for j in 0..8u32 {
                                asm.emit(a64::ubfx(true, 13, dq, j * 8, 8));
                                asm.emit(a64::ubfx(true, 12, sq, j * 8, 8));
                                asm.emit(a64::sub_reg(true, 13, 13, 12, LSL, 0));
                                asm.emit(a64::asr_imm(true, 12, 13, 63));
                                asm.emit(a64::eor_reg_shift(true, 13, 13, 12, LSL, 0));
                                asm.emit(a64::sub_reg(true, 13, 13, 12, LSL, 0));
                                asm.emit(a64::add_reg(true, 11, 11, 13, LSL, 0));
                            }
                            asm.emit(a64::mov_reg(true, dq, 11));
                        }
                    }
                }
                asm.emit(a64::stp(T0, T1, 16, at(dst)));
            }
            SseForm::ShiftCount {
                dir,
                elem,
                dst,
                src,
            } => {
                // TURBO_SSE S4: the count (low quadword of the source) in x13, clamped to
                // the element width (logical) or width-1 (arithmetic), then each element
                // shifted by the register count and inserted back.
                match src {
                    Sse3Source::Register(s) => self.asm.emit(a64::ldr_imm(8, 13, 16, at(s) as u32)),
                    Sse3Source::Memory(mem) => {
                        self.m128_source(&mem);
                        self.asm.emit(a64::ldr_imm(8, 13, 13, 0));
                        if self.memory_order == super::MemoryOrder::Tso {
                            self.asm.emit(0xD503_39BF); // DMB ISHLD
                        }
                    }
                }
                let bits = elem * 8;
                let limit = bits - 1;
                let asm = &mut self.asm;
                // Unsigned clamp of the count (the count is a full quadword, so signed
                // tricks overflow): subs+csel, with the guest NZCV saved through the
                // context and restored after the loop (the compares set host flags).
                // Shift-by-register masks the count to 6 bits, so for logical shifts a
                // count of `bits` must never reach it: x11 becomes the all-ones zeroing
                // mask for count >= bits (applied by the logical arms below; unused for
                // arithmetic shifts, whose clamp to bits-1 already sign-fills).
                asm.emit(a64::mrs_nzcv(11));
                asm.emit(a64::str_imm(8, 11, 21, super::CTX_NZCV));
                asm.emit(a64::movz(false, 12, bits, 0));
                asm.emit(a64::subs_reg(true, XZR, 13, 12));
                asm.emit(a64::movn(true, 14, 0, 0));
                asm.emit(a64::csel(true, 11, 14, XZR, Cond::Hs));
                asm.emit(a64::movz(false, 12, limit, 0));
                asm.emit(a64::subs_reg(true, XZR, 13, 12));
                asm.emit(a64::csel(true, 13, 12, 13, Cond::Hs));
                asm.emit(a64::ldp(T0, T1, 16, at(dst)));
                for i in 0..16 / elem {
                    let dq = if i * elem < 8 { T0 } else { T1 };
                    let pos = (i % (8 / elem)) * bits;
                    match dir {
                        ShiftDir::Left => {
                            asm.emit(a64::ubfx(true, 12, dq, pos, bits));
                            asm.emit(a64::lslv(true, 12, 12, 13));
                            asm.emit(a64::bic_reg(true, 12, 12, 11));
                        }
                        ShiftDir::LogRight => {
                            asm.emit(a64::ubfx(true, 12, dq, pos, bits));
                            asm.emit(a64::lsrv(true, 12, 12, 13));
                            asm.emit(a64::bic_reg(true, 12, 12, 11));
                        }
                        ShiftDir::ArithRight => {
                            asm.emit(a64::sbfx(true, 12, dq, pos, bits));
                            asm.emit(a64::asrv(true, 12, 12, 13));
                        }
                    }
                    asm.emit(a64::bfi(true, dq, 12, pos, bits));
                }
                asm.emit(a64::ldr_imm(8, 11, 21, super::CTX_NZCV));
                asm.emit(a64::msr_nzcv(11));
                asm.emit(a64::stp(T0, T1, 16, at(dst)));
            }
            SseForm::Maskmovdqu { data, mask, mem } => {
                // TURBO_SSE S4: the PCMPISTRI shape (entry NZCV through the context, status 1
                // leaves to the general step with it restored); the helper stores the merged
                // bytes and touches no flag, so no definedness change follows.
                self.address(&mem, false);
                let exit = self.exit_before();
                {
                    let asm = &mut self.asm;
                    asm.emit(a64::mrs_nzcv(16));
                    asm.emit(a64::str_imm(8, 16, 21, super::CTX_NZCV));
                    emit_pins(asm, self.gpr, false);
                    asm.emit(a64::mov_reg(true, 0, 21));
                    asm.emit(a64::mov_reg(true, 1, 19));
                    asm.mov_imm64(2, u64::from(data));
                    asm.mov_imm64(3, u64::from(mask));
                    asm.emit(a64::mov_reg(true, 4, ADDR));
                    asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_MASKMOV_HELPER));
                    emit_restore_deferred_fpsr(asm);
                    asm.emit(a64::blr(16));
                    emit_pins(asm, self.gpr, true);
                    asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_NZCV));
                    asm.emit(a64::msr_nzcv(16));
                    asm.cbnz_to(true, 0, exit);
                }
            }
            SseForm::MmxVec { op, dst, src } => {
                self.mmx_gate();
                self.mmx_load_src(src, 15);
                self.mmx_reload();
                self.mmx_load(dst, 14);
                match op {
                    VecKind::Op(op, size) => {
                        let asm = &mut self.asm;
                        asm.emit(a64::fmov_d_x(1, 15));
                        asm.emit(a64::fmov_d_x(0, 14));
                        asm.emit(a64::vec3q(op, false, size, 0, 0, 1));
                        asm.emit(a64::fmov_x_d(14, 0));
                    }
                    VecKind::And => self.asm.emit(a64::and_reg(true, 14, 14, 15)),
                    VecKind::Andn => self.asm.emit(a64::bic_reg(true, 14, 15, 14)),
                    VecKind::Or => self.asm.emit(a64::orr_reg(true, 14, 14, 15)),
                    VecKind::Xor => self.asm.emit(a64::eor_reg(true, 14, 14, 15)),
                }
                self.mmx_enter();
                self.mmx_write(dst, 14);
            }
            SseForm::MmxPack { kind, dst, src } => {
                self.mmx_gate();
                self.mmx_load_src(src, 15);
                self.mmx_reload();
                self.mmx_load(dst, 14);
                {
                    let asm = &mut self.asm;
                    asm.emit(a64::fmov_d_x(0, 14));
                    asm.emit(a64::fmov_d_x(1, 15));
                    match kind {
                        PackKind::Sswb => {
                            asm.emit(a64::sqxtn8b(2, 0));
                            asm.emit(a64::sqxtn8b(3, 1));
                        }
                        PackKind::Uswb => {
                            asm.emit(a64::sqxtun8b(2, 0));
                            asm.emit(a64::sqxtun8b(3, 1));
                        }
                        PackKind::Ssdw => {
                            asm.emit(a64::sqxtn4h(2, 0));
                            asm.emit(a64::sqxtn4h(3, 1));
                        }
                        PackKind::Usdw => unreachable!("PACKUSDW has no MMX form"),
                    }
                    asm.emit(a64::fmov_x_d(14, 2));
                    asm.emit(a64::fmov_x_d(15, 3));
                    asm.emit(a64::ubfx(true, 15, 15, 0, 32));
                    asm.emit(a64::orr_reg_shift(true, 14, 14, 15, LSL, 32));
                }
                self.mmx_enter();
                self.mmx_write(dst, 14);
            }
            SseForm::MmxMaddwd { dst, src } => {
                self.mmx_gate();
                self.mmx_load_src(src, 15);
                self.mmx_reload();
                self.mmx_load(dst, 14);
                let asm = &mut self.asm;
                asm.emit(a64::movz(true, T0, 0, 0));
                for i in 0..2u32 {
                    let pos = i * 32;
                    asm.emit(a64::sbfx(true, 12, 14, pos, 16));
                    asm.emit(a64::sbfx(true, 11, 15, pos, 16));
                    asm.emit(a64::mul(true, 12, 12, 11));
                    asm.emit(a64::sbfx(true, 11, 14, pos + 16, 16));
                    asm.emit(a64::sbfx(true, 13, 15, pos + 16, 16));
                    asm.emit(a64::mul(true, 11, 11, 13));
                    asm.emit(a64::add_reg(true, 12, 12, 11, LSL, 0));
                    asm.emit(a64::bfi(true, T0, 12, pos, 32));
                }
                self.mmx_enter();
                self.mmx_write(dst, T0);
            }
            SseForm::MmxMulHw { dst, src } => {
                self.mmx_gate();
                self.mmx_load_src(src, 15);
                self.mmx_reload();
                self.mmx_load(dst, 14);
                let asm = &mut self.asm;
                asm.emit(a64::movz(true, T0, 0, 0));
                for i in 0..4u32 {
                    // SMULH with the first operand shifted left 48 (as in the SSE2 form).
                    asm.emit(a64::sbfx(true, 12, 14, i * 16, 16));
                    asm.emit(a64::sbfx(true, 11, 15, i * 16, 16));
                    asm.emit(a64::lsl_imm(true, 12, 12, 48));
                    asm.emit(a64::smulh(12, 12, 11));
                    asm.emit(a64::bfi(true, T0, 12, i * 16, 16));
                }
                self.mmx_enter();
                self.mmx_write(dst, T0);
            }
            SseForm::MmxShiftCount {
                dir,
                elem,
                dst,
                src,
            } => {
                self.mmx_gate();
                self.mmx_load_src(src, 13);
                self.mmx_reload();
                let bits = elem * 8;
                let limit = bits - 1;
                // Unsigned clamp of the count (subs+csel) with the guest NZCV saved
                // through the context and restored after the loop; x11 becomes the
                // all-ones zeroing mask for count >= bits (see the XMM shift form).
                {
                    let asm = &mut self.asm;
                    asm.emit(a64::mrs_nzcv(11));
                    asm.emit(a64::str_imm(8, 11, 21, super::CTX_NZCV));
                    asm.emit(a64::movz(false, 12, bits, 0));
                    asm.emit(a64::subs_reg(true, XZR, 13, 12));
                    asm.emit(a64::movn(true, 14, 0, 0));
                    asm.emit(a64::csel(true, 11, 14, XZR, Cond::Hs));
                    asm.emit(a64::movz(false, 12, limit, 0));
                    asm.emit(a64::subs_reg(true, XZR, 13, 12));
                    asm.emit(a64::csel(true, 13, 12, 13, Cond::Hs));
                }
                self.mmx_load(dst, 14);
                let asm = &mut self.asm;
                for i in 0..8 / elem {
                    let pos = i * bits;
                    match dir {
                        ShiftDir::Left => {
                            asm.emit(a64::ubfx(true, 12, 14, pos, bits));
                            asm.emit(a64::lslv(true, 12, 12, 13));
                            asm.emit(a64::bic_reg(true, 12, 12, 11));
                        }
                        ShiftDir::LogRight => {
                            asm.emit(a64::ubfx(true, 12, 14, pos, bits));
                            asm.emit(a64::lsrv(true, 12, 12, 13));
                            asm.emit(a64::bic_reg(true, 12, 12, 11));
                        }
                        ShiftDir::ArithRight => {
                            asm.emit(a64::sbfx(true, 12, 14, pos, bits));
                            asm.emit(a64::asrv(true, 12, 12, 13));
                        }
                    }
                    asm.emit(a64::bfi(true, 14, 12, pos, bits));
                }
                asm.emit(a64::ldr_imm(8, 11, 21, super::CTX_NZCV));
                asm.emit(a64::msr_nzcv(11));
                self.mmx_enter();
                self.mmx_write(dst, 14);
            }
            SseForm::MmxShiftImm {
                dir,
                elem,
                dst,
                count,
            } => {
                self.mmx_gate();
                self.mmx_load(dst, 14);
                let bits = elem * 8;
                // The count is compile-time here: a logical shift at or past the width
                // inserts zeros (a shift amount of `bits` has no encoding), an arithmetic
                // one clamps to bits-1 (sign fill).
                let count = u32::from(count);
                let asm = &mut self.asm;
                for i in 0..8 / elem {
                    let pos = i * bits;
                    match dir {
                        ShiftDir::Left if count >= bits => {
                            asm.emit(a64::bfi(true, 14, XZR, pos, bits));
                        }
                        ShiftDir::LogRight if count >= bits => {
                            asm.emit(a64::bfi(true, 14, XZR, pos, bits));
                        }
                        ShiftDir::Left => {
                            asm.emit(a64::ubfx(true, 12, 14, pos, bits));
                            asm.emit(a64::lsl_imm(true, 12, 12, count));
                            asm.emit(a64::bfi(true, 14, 12, pos, bits));
                        }
                        ShiftDir::LogRight => {
                            asm.emit(a64::ubfx(true, 12, 14, pos, bits));
                            asm.emit(a64::lsr_imm(true, 12, 12, count));
                            asm.emit(a64::bfi(true, 14, 12, pos, bits));
                        }
                        ShiftDir::ArithRight => {
                            asm.emit(a64::sbfx(true, 12, 14, pos, bits));
                            asm.emit(a64::asr_imm(true, 12, 12, count.min(bits - 1)));
                            asm.emit(a64::bfi(true, 14, 12, pos, bits));
                        }
                    }
                }
                self.mmx_enter();
                self.mmx_write(dst, 14);
            }
            SseForm::MmxPshufw { dst, src, control } => {
                self.mmx_gate();
                self.mmx_load_src(src, 15);
                self.mmx_reload();
                let asm = &mut self.asm;
                asm.emit(a64::movz(true, T0, 0, 0));
                for i in 0..4u32 {
                    let select = u32::from(control >> (2 * i)) & 3;
                    asm.emit(a64::ubfx(true, 12, 15, select * 16, 16));
                    asm.emit(a64::bfi(true, T0, 12, i * 16, 16));
                }
                self.mmx_enter();
                self.mmx_write(dst, T0);
            }
            SseForm::MmxSsScalar {
                kind,
                dst,
                src,
                immediate,
            } => {
                self.mmx_gate();
                self.mmx_load_src(src, 15);
                self.mmx_reload();
                self.mmx_load(dst, 14);
                self.emit_mmx_ssse3(kind, dst, immediate);
            }
            SseForm::MmxPmovmskb { dst, src } => {
                self.mmx_gate();
                self.mmx_load(src, 14);
                {
                    let asm = &mut self.asm;
                    asm.emit(a64::and_imm(true, 14, 14, 0x8080_8080_8080_8080).unwrap());
                    asm.mov_imm64(T1, 0x0002_0408_1020_4081);
                    asm.emit(a64::mul(true, 14, 14, T1));
                    asm.emit(a64::lsr_imm(true, 14, 14, 56));
                }
                self.mmx_enter();
                self.store_gpr64(14, dst);
            }
            SseForm::MmxPinsrw { dst, src, lane } => {
                self.mmx_gate();
                self.source_value(src, T0, OperandSize::Word, &[]);
                self.mmx_reload();
                self.mmx_load(dst, 14);
                let asm = &mut self.asm;
                asm.emit(a64::bfi(true, 14, T0, u32::from(lane) * 16, 16));
                self.mmx_enter();
                self.mmx_write(dst, 14);
            }
            SseForm::MmxMove {
                to_mmx,
                mmx,
                operand,
                bytes,
            } => {
                if to_mmx {
                    // Gate first (the MmxCopy pattern): the pending-exception exit must
                    // precede any memory walk (its accessed-bit side effect would diverge
                    // from the general step's fault-before-touch order).
                    self.mmx_gate();
                    match operand {
                        Operand::Register(view) => self.load_reg(T0, view),
                        Operand::Memory(mem) => {
                            self.address(&mem, false);
                            self.load_mem(bytes, T0, &[]);
                            self.mmx_reload();
                        }
                        Operand::Immediate(_) => return false,
                    }
                    self.mmx_enter();
                    self.mmx_write(mmx, T0);
                } else {
                    self.mmx_gate();
                    self.mmx_load(mmx, T0);
                    match operand {
                        // T0 holds the whole quadword: a dword destination zero-extends
                        // (zext32 = false: the store itself extracts the low half).
                        Operand::Register(view) => self.store_reg(T0, view, false),
                        Operand::Memory(mem) => {
                            self.address(&mem, false);
                            self.store_mem(bytes, T0, &[]);
                            // The store's slow stub clobbers x16 (the x87 base).
                            self.mmx_reload();
                        }
                        Operand::Immediate(_) => return false,
                    }
                    self.mmx_enter();
                }
            }
            SseForm::MmxCopy { to_mmx, mmx, other } => {
                if to_mmx {
                    self.mmx_gate();
                    self.mmx_load_src(other, T0);
                    self.mmx_reload();
                    self.mmx_enter();
                    self.mmx_write(mmx, T0);
                } else {
                    self.mmx_gate();
                    self.mmx_load(mmx, T0);
                    match other {
                        MmxSource::Reg(s) => {
                            self.mmx_enter();
                            self.mmx_write(s, T0);
                        }
                        MmxSource::Mem(mem) => {
                            self.address(&mem, false);
                            self.store_mem(8, T0, &[]);
                            self.mmx_reload();
                            self.mmx_enter();
                        }
                    }
                }
            }
            SseForm::MmxMoveXmm { to_xmm, xmm, mm } => {
                if to_xmm {
                    self.mmx_gate();
                    self.mmx_load(mm, T0);
                    self.mmx_enter();
                    self.xmm_reload();
                    let asm = &mut self.asm;
                    asm.emit(a64::stp(T0, XZR, 16, at(xmm)));
                } else {
                    // The XMM value first (x16 is the XMM base from the entry gate), then
                    // the MMX gate takes x16 over for the cell stores.
                    self.asm.emit(a64::ldr_imm(8, T0, 16, at(xmm) as u32));
                    self.mmx_gate();
                    self.mmx_enter();
                    self.mmx_write(mm, T0);
                }
            }
            SseForm::Emms => {
                self.mmx_gate();
                let asm = &mut self.asm;
                asm.emit(a64::ldr_imm(2, 13, 16, X87_STATUS));
                asm.emit(a64::movz(false, 14, 0x3800, 0));
                asm.emit(a64::bic_reg(false, 13, 13, 14));
                asm.emit(a64::str_imm(2, 13, 16, X87_STATUS));
                asm.emit(a64::movz(false, 13, 0xffff, 0));
                asm.emit(a64::str_imm(2, 13, 16, X87_TAG));
            }
        }
        true
    }

    /// TURBO_SSE S4: the MMX SSSE3 forms on the quadwords in x14 (destination) and x15
    /// (source), x16 the x87 base: the result in T0, then the register-file effect and the
    /// destination write. Lane arithmetic follows `ssse3_int_result` (the saturated forms
    /// clamp to i16, PABSW/D and PMULHRSW truncate as there).
    fn emit_mmx_ssse3(&mut self, kind: Ssse3IntKind, dst: u8, immediate: u8) {
        use Ssse3IntKind as K;
        let asm = &mut self.asm;
        // Clamp the i16 in x12 to [-32768, 32767], branchless (no flag-setting
        // instruction: the guest NZCV must survive the template).
        macro_rules! clamp16 {
            () => {{
                // High side: keep val where val <= 32767 (mask from val - 32767), else 32767.
                asm.emit(a64::movz(true, 13, 32767, 0));
                asm.emit(a64::sub_reg(true, 11, 12, 13, LSL, 0));
                asm.emit(a64::asr_imm(true, 11, 11, 63));
                asm.emit(a64::and_reg(true, 12, 12, 11));
                asm.emit(a64::bic_reg(true, 13, 13, 11));
                asm.emit(a64::orr_reg(true, 12, 12, 13));
                // Low side: keep val where val >= -32768 (mask from val + 32768), else -32768.
                asm.emit(a64::movn(true, 13, 32767, 0));
                asm.emit(a64::sub_reg(true, 11, 12, 13, LSL, 0));
                asm.emit(a64::asr_imm(true, 11, 11, 63));
                asm.emit(a64::bic_reg(true, 12, 12, 11));
                asm.emit(a64::and_reg(true, 13, 13, 11));
                asm.emit(a64::orr_reg(true, 12, 12, 13));
            }};
        }
        match kind {
            K::Pshufb => {
                // The 128-bit TBL sequence on the zero-extended operands: the low eight
                // lanes are exactly the 64-bit shuffle (upper lanes never reach the result).
                asm.emit(a64::fmov_d_x(0, 14));
                asm.emit(a64::fmov_d_x(1, 15));
                // The MMX shuffle indexes three bits (the 64-bit table), not four.
                asm.emit(a64::movi07_16b(4));
                asm.emit(a64::vand(2, 1, 4));
                asm.emit(a64::ushr16b(3, 1, 7));
                asm.emit(a64::shl16b(3, 3, 4));
                asm.emit(a64::vorr(2, 2, 3));
                asm.emit(a64::vorr(3, 0, 0));
                asm.emit(a64::tbl16b(0, 3, 2));
                asm.emit(a64::fmov_x_d(T0, 0));
            }
            K::Palignr => {
                let shift = u32::from(immediate);
                if shift == 0 {
                    asm.emit(a64::mov_reg(true, T0, 15));
                } else if shift < 8 {
                    asm.emit(a64::lsr_imm(true, T0, 15, shift * 8));
                    asm.emit(a64::lsl_imm(true, 12, 14, 64 - shift * 8));
                    asm.emit(a64::orr_reg(true, T0, T0, 12));
                } else if shift < 16 {
                    asm.emit(a64::lsr_imm(true, T0, 14, (shift - 8) * 8));
                } else {
                    asm.emit(a64::movz(true, T0, 0, 0));
                }
            }
            K::Pmaddubsw => {
                asm.emit(a64::movz(true, T0, 0, 0));
                for i in 0..4u32 {
                    asm.emit(a64::ubfx(true, 12, 14, i * 16, 8));
                    asm.emit(a64::sbfx(true, 11, 15, i * 16, 8));
                    asm.emit(a64::mul(true, 12, 12, 11));
                    asm.emit(a64::ubfx(true, 11, 14, i * 16 + 8, 8));
                    asm.emit(a64::sbfx(true, 13, 15, i * 16 + 8, 8));
                    asm.emit(a64::mul(true, 11, 11, 13));
                    asm.emit(a64::add_reg(true, 12, 12, 11, LSL, 0));
                    clamp16!();
                    asm.emit(a64::bfi(true, T0, 12, i * 16, 16));
                }
            }
            K::Pmulhrsw => {
                asm.emit(a64::movz(true, T0, 0, 0));
                for i in 0..4u32 {
                    asm.emit(a64::sbfx(true, 12, 14, i * 16, 16));
                    asm.emit(a64::sbfx(true, 11, 15, i * 16, 16));
                    asm.emit(a64::mul(true, 12, 12, 11));
                    asm.emit(a64::add_imm(true, 12, 12, 4, true));
                    asm.emit(a64::asr_imm(true, 12, 12, 15));
                    asm.emit(a64::bfi(true, T0, 12, i * 16, 16));
                }
            }
            K::Phaddw | K::Phsubw | K::Phaddsw | K::Phsubsw => {
                asm.emit(a64::movz(true, T0, 0, 0));
                for lane in 0..4u32 {
                    let reg = if lane < 2 { 14 } else { 15 };
                    let pos = (lane % 2) * 32;
                    asm.emit(a64::sbfx(true, 12, reg, pos, 16));
                    asm.emit(a64::sbfx(true, 11, reg, pos + 16, 16));
                    if matches!(kind, K::Phaddw | K::Phaddsw) {
                        asm.emit(a64::add_reg(true, 12, 12, 11, LSL, 0));
                    } else {
                        asm.emit(a64::sub_reg(true, 12, 12, 11, LSL, 0));
                    }
                    if matches!(kind, K::Phaddsw | K::Phsubsw) {
                        clamp16!();
                    }
                    asm.emit(a64::bfi(true, T0, 12, lane * 16, 16));
                }
            }
            K::Phaddd | K::Phsubd => {
                asm.emit(a64::movz(true, T0, 0, 0));
                for lane in 0..2u32 {
                    let reg = if lane == 0 { 14 } else { 15 };
                    asm.emit(a64::sbfx(true, 12, reg, 0, 32));
                    asm.emit(a64::sbfx(true, 11, reg, 32, 32));
                    if kind == K::Phaddd {
                        asm.emit(a64::add_reg(true, 12, 12, 11, LSL, 0));
                    } else {
                        asm.emit(a64::sub_reg(true, 12, 12, 11, LSL, 0));
                    }
                    asm.emit(a64::bfi(true, T0, 12, lane * 32, 32));
                }
            }
            K::Pabsb | K::Pabsw | K::Pabsd => {
                let elem = match kind {
                    K::Pabsb => 1,
                    K::Pabsw => 2,
                    _ => 4,
                };
                asm.emit(a64::movz(true, T0, 0, 0));
                for i in 0..8 / elem {
                    let pos = i * elem * 8;
                    asm.emit(a64::sbfx(true, 12, 15, pos, elem * 8));
                    asm.emit(a64::asr_imm(true, 13, 12, 63));
                    asm.emit(a64::eor_reg_shift(true, 12, 12, 13, LSL, 0));
                    asm.emit(a64::sub_reg(true, 12, 12, 13, LSL, 0));
                    asm.emit(a64::bfi(true, T0, 12, pos, elem * 8));
                }
            }
            K::Psignb | K::Psignw | K::Psignd => {
                let elem = match kind {
                    K::Psignb => 1,
                    K::Psignw => 2,
                    _ => 4,
                };
                // The sign compares set flags; the guest NZCV survives through the context
                // (the PHMINPOSUW pattern).
                asm.emit(a64::mrs_nzcv(13));
                asm.emit(a64::str_imm(8, 13, 21, super::CTX_NZCV));
                asm.emit(a64::movz(true, T0, 0, 0));
                for i in 0..8 / elem {
                    let pos = i * elem * 8;
                    asm.emit(a64::sbfx(true, 12, 14, pos, elem * 8));
                    asm.emit(a64::sbfx(true, 13, 15, pos, elem * 8));
                    asm.emit(a64::sub_reg(true, 11, XZR, 12, LSL, 0));
                    asm.emit(a64::subs_reg(true, XZR, 13, XZR));
                    asm.emit(a64::csel(true, 12, 12, XZR, Cond::Gt));
                    asm.emit(a64::csel(true, 12, 11, 12, Cond::Lt));
                    asm.emit(a64::bfi(true, T0, 12, pos, elem * 8));
                }
                asm.emit(a64::ldr_imm(8, 13, 21, super::CTX_NZCV));
                asm.emit(a64::msr_nzcv(13));
            }
        }
        self.mmx_enter();
        self.mmx_write(dst, T0);
    }

    /// The MXCSR admission of [`SseForm::FpArith`]: `exit` unless every exception is masked and
    /// neither FTZ nor DAZ is set (the rounding control is free: it maps to FPCR.RMode). An
    /// unmasked exception, FTZ and DAZ have x86 responses the host FP unit does not reproduce, so
    /// the general step runs the instruction.
    fn fp_mxcsr_gate(&mut self, exit: Label) {
        self.fp_mxcsr_gate_impl(exit, false);
    }

    fn fp_mxcsr_gate_impl(&mut self, exit: Label, allow_both: bool) {
        let asm = &mut self.asm;
        asm.emit(a64::ldr_imm(8, 14, 21, super::CTX_MXCSR));
        asm.emit(a64::ldr_imm(4, 14, 14, 0));
        // Ignore sticky flags and rounding control. Require all six exception masks,
        // zero reserved bits, and DAZ = FTZ = 0 (or matching DAZ/FTZ for scalar ops).
        if allow_both {
            asm.emit(a64::eor_reg_shift(false, 15, 14, 14, a64::LSR, 9));
            asm.tbnz_to(15, 6, exit);
        }
        let mask = if allow_both { 0xffff_1fff } else { 0xffff_9fff };
        asm.emit(a64::eor_imm(false, 15, 14, 0x1f80).unwrap());
        asm.emit(a64::and_imm(false, 15, 15, mask).unwrap());
        asm.emit(a64::lsr_imm(false, 15, 15, if allow_both { 7 } else { 6 }));
        asm.cbnz_to(false, 15, exit);
    }

    /// DIV admits normal finite operands in active lanes only: four for DIVPS, one for DIVSS.
    /// Special operands replay through the general step before any guest commit.
    fn fp_div_normal_gate(&mut self, shape: SseFpShape, left: u32, right: u32, exit: Label) {
        let asm = &mut self.asm;
        for vector in [left, right] {
            // Exponent = (bits << 1) >> 24. Zero or 255 is not a normal finite input.
            asm.emit(a64::shl4s(2, vector, 1));
            asm.emit(a64::ushr4s(2, 2, 24));
            asm.emit(a64::cmeq_zero4s(3, 2));
            asm.emit(a64::shl4s(4, 2, 24));
            asm.emit(a64::mvn16b(4, 4));
            asm.emit(a64::ushr4s(4, 4, 24));
            asm.emit(a64::cmeq_zero4s(4, 4));
            asm.emit(a64::vorr(3, 3, 4));
            if matches!(shape, SseFpShape::Packed32) {
                asm.emit(a64::umaxv4s(3, 3));
            }
            asm.emit(a64::fmov_w_s(9, 3));
            asm.cbnz_to(false, 9, exit);
        }
    }

    /// The guest rounding mode of MXCSR into FPCR.RMode: x86 00 nearest, 01 down, 10 up, 11 zero;
    /// AArch64 00 nearest, 01 +inf, 10 -inf, 11 zero (the two middle ones swap).
    fn fp_set_rounding(&mut self) {
        let asm = &mut self.asm;
        asm.emit(a64::ldr_imm(8, 13, 21, super::CTX_MXCSR));
        asm.emit(a64::ldr_imm(4, 13, 13, 0));
        asm.emit(a64::ubfx(false, 13, 13, 13, 2));
        asm.emit(a64::rbit(false, 13, 13));
        asm.emit(a64::lsr_imm(false, 13, 13, 30));
        asm.emit(a64::lsl_imm(false, 13, 13, 22));
        asm.emit(a64::msr_fpcr(13));
    }

    /// Collects, for a `vector` operand (v0 or v1), the x86 pre-computation conditions the host
    /// does not raise itself: v4 gets the denormal elements (the denormal-operand exception, with
    /// DAZ clear as the MXCSR gate requires), v5 the NaN elements (a NaN operand element
    /// suppresses the denormal one of its lane, SDM Vol. 1 §4.9.2). `first` starts the
    /// accumulators, otherwise the masks are ORed into them. For a scalar shape only element 0
    /// takes part in the operation, so only it is kept. The caller clears FPSR after the last call
    /// (FCMEQ on a signaling NaN).
    fn fp_operand_flags(&mut self, shape: SseFpShape, vector: u32, first: bool) {
        let asm = &mut self.asm;
        if shape.is_double() {
            asm.emit(a64::shl2d(2, vector, 1));
            // A zero of either sign has the zero bit pattern once the sign is shifted out.
            asm.emit(a64::cmeq_zero2d(3, 2));
            asm.emit(a64::ushr2d(2, 2, 53));
            asm.emit(a64::cmeq_zero2d(2, 2));
            // Denormal: exponent zero, not a zero.
            asm.emit(a64::vbic(2, 2, 3));
            // NaN: the lane is not equal to itself.
            asm.emit(a64::fcmeq2d(3, vector, vector));
            asm.emit(a64::mvn16b(3, 3));
        } else {
            asm.emit(a64::shl4s(2, vector, 1));
            asm.emit(a64::cmeq_zero4s(3, 2));
            asm.emit(a64::ushr4s(2, 2, 24));
            asm.emit(a64::cmeq_zero4s(2, 2));
            asm.emit(a64::vbic(2, 2, 3));
            asm.emit(a64::fcmeq4s(3, vector, vector));
            asm.emit(a64::mvn16b(3, 3));
        }
        if matches!(shape, SseFpShape::Scalar32 | SseFpShape::Scalar64) {
            // Element 0 alone (the other elements are neither computed nor checked): the masks
            // into x11 (denormal) and x12 (NaN) as 64-bit accumulators.
            if shape.is_double() {
                asm.emit(a64::fmov_x_d(9, 2));
                asm.emit(a64::fmov_x_d(10, 3));
            } else {
                asm.emit(a64::fmov_w_s(9, 2));
                asm.emit(a64::fmov_w_s(10, 3));
            }
            if first {
                asm.emit(a64::mov_reg(true, 11, 9));
                asm.emit(a64::mov_reg(true, 12, 10));
            } else {
                asm.emit(a64::orr_reg(true, 11, 11, 9));
                asm.emit(a64::orr_reg(true, 12, 12, 10));
            }
        } else if first {
            asm.emit(a64::vorr(4, 2, 2));
            asm.emit(a64::vorr(5, 3, 3));
        } else {
            asm.emit(a64::vorr(4, 4, 2));
            asm.emit(a64::vorr(5, 5, 3));
        }
    }

    /// The NEON word of one [`SseForm::FpArith`]: `v0 := v0 op v1` for a packed shape, `v2 := v0 op
    /// v1` for a scalar one (a scalar operation clears the rest of its destination register, while
    /// the x86 scalar forms keep it: the caller inserts the element back into v0).
    fn fp_arith_word(kind: SseFpArithKind, shape: SseFpShape, rd: u32, rn: u32, rm: u32) -> u32 {
        use SseFpArithKind::{Add, Div, Mul, Sub};
        match (kind, shape) {
            (Add, SseFpShape::Packed32) => a64::fadd4s(rd, rn, rm),
            (Sub, SseFpShape::Packed32) => a64::fsub4s(rd, rn, rm),
            (Mul, SseFpShape::Packed32) => a64::fmul4s(rd, rn, rm),
            (Div, SseFpShape::Packed32) => a64::fdiv4s(rd, rn, rm),
            (Div, SseFpShape::Scalar32) => a64::fdiv_s(rd, rn, rm),
            (Add, SseFpShape::Packed64) => a64::fadd2d(rd, rn, rm),
            (Sub, SseFpShape::Packed64) => a64::fsub2d(rd, rn, rm),
            (Mul, SseFpShape::Packed64) => a64::fmul2d(rd, rn, rm),
            (Add, SseFpShape::Scalar32) => a64::fadd_s(rd, rn, rm),
            (Sub, SseFpShape::Scalar32) => a64::fsub_s(rd, rn, rm),
            (Mul, SseFpShape::Scalar32) => a64::fmul_s(rd, rn, rm),
            (Add, SseFpShape::Scalar64) => a64::fadd_d(rd, rn, rm),
            (Sub, SseFpShape::Scalar64) => a64::fsub_d(rd, rn, rm),
            (Mul, SseFpShape::Scalar64) => a64::fmul_d(rd, rn, rm),
            _ => unreachable!("sse_form admits only supported FP arithmetic"),
        }
    }

    /// TURBO_AVX A6: like `fp_load_binary` but the first operand is the VEX src1
    /// register (ensured), the result goes to the destination home `dst`.
    fn fp_load_binary_src1(
        &mut self,
        shape: SseFpShape,
        dst: u8,
        src1: u8,
        src: Sse3Source,
    ) -> (u32, u32, u32) {
        let dreg = Self::xmm_home(dst);
        self.xmm_ensure(src1);
        let freg = Self::xmm_home(src1);
        let sreg = match src {
            Sse3Source::Register(src) => {
                self.xmm_ensure(src);
                Self::xmm_home(src)
            }
            Sse3Source::Memory(mem) => {
                if shape.is_packed() {
                    self.m128_source(&mem);
                    self.asm.emit(a64::ldr_q(1, 13, 0));
                    if self.memory_order == super::MemoryOrder::Tso {
                        self.asm.emit(0xD503_39BF); // DMB ISHLD
                    }
                } else {
                    self.address(&mem, false);
                    self.load_mem(shape.memory_bytes() as u32, T0, &[]);
                    let asm = &mut self.asm;
                    if shape.is_double() {
                        asm.emit(a64::fmov_d_x(1, T0));
                    } else {
                        asm.emit(a64::fmov_s_w(1, T0));
                    }
                }
                1
            }
        };
        // A memory helper call above flushed the file: re-ensure src1 as well.
        self.xmm_ensure(src1);
        self.xmm_ensure(dst);
        (dreg, freg, sreg)
    }

    /// TURBO_AVX A6 (256-bit): load the upper half of guest register `r` from
    /// ctx.ymm_hi into host vector `v` (v0/v1 scratch; the home file holds lows).
    fn vex_load_hi(&mut self, v: u32, r: u8) {
        let asm = &mut self.asm;
        asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_YMM_HI));
        asm.emit(a64::ldr_q(v, 16, 16 * u32::from(r)));
    }

    /// TURBO_AVX A6 (256-bit): store host vector `v` to the upper half of guest
    /// register `r` in ctx.ymm_hi.
    fn vex_store_hi(&mut self, v: u32, r: u8) {
        let asm = &mut self.asm;
        asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_YMM_HI));
        asm.emit(a64::str_q(v, 16, 16 * u32::from(r)));
    }

    /// TURBO_AVX A6: zero the upper half of guest register `dst` in ctx.ymm_hi.
    fn vex_zero_upper(&mut self, dst: u8) {
        let asm = &mut self.asm;
        asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_YMM_HI));
        asm.emit(a64::stp(XZR, XZR, 16, i32::from(dst) * 16));
    }

    /// The two operands of a binary SSE FP template as host registers (TURBO_SSE S3):
    /// `(home(dst), home(src))` for a register source (both ensured in the file), or
    /// `(home(dst), v1)` for a memory source (the packed operand through the aligned
    /// 16-byte path into v1, a scalar one in element 0). The destination is ensured
    /// after any memory helper call.
    fn fp_load_binary(&mut self, shape: SseFpShape, dst: u8, src: Sse3Source) -> (u32, u32) {
        self.fp_load_binary_impl(shape, dst, src, LoadPreserve::None)
    }

    fn fp_load_binary_impl(
        &mut self,
        shape: SseFpShape,
        dst: u8,
        src: Sse3Source,
        preserve: LoadPreserve,
    ) -> (u32, u32) {
        let dreg = Self::xmm_home(dst);
        match src {
            Sse3Source::Register(src) => {
                self.xmm_ensure(src);
                self.xmm_ensure(dst);
                (dreg, Self::xmm_home(src))
            }
            Sse3Source::Memory(mem) => {
                if shape.is_packed() {
                    self.address(&mem, false);
                    self.aligned128();
                    self.host128(false);
                    self.asm.emit(a64::ldr_q(1, 13, 0));
                    if self.memory_order == super::MemoryOrder::Tso {
                        self.asm.emit(0xD503_39BF); // DMB ISHLD
                    }
                } else {
                    self.address(&mem, false);
                    // T1 doubles as the TLB addend until the hit load.
                    // Keep the raw bits for the next scalar range check.
                    let operand = if matches!(preserve, LoadPreserve::ScalarFpChain) {
                        T1
                    } else {
                        T0
                    };
                    self.load_mem_preserving(
                        shape.memory_bytes() as u32,
                        operand,
                        &[],
                        None,
                        preserve,
                    );
                    let asm = &mut self.asm;
                    if shape.is_double() {
                        asm.emit(a64::fmov_d_x(1, operand));
                    } else {
                        asm.emit(a64::fmov_s_w(1, operand));
                    }
                }
                // The memory access may have called a helper, which clobbers the SIMD
                // registers (caller-saved): the destination is ensured after it.
                self.xmm_ensure(dst);
                (dreg, 1)
            }
        }
    }

    /// One source operand as a host register (TURBO_SSE S3): its home register for a
    /// register source (ensured), v1 for a memory source (`mem_bytes` from memory into
    /// the low bytes, 16-byte aligned for a packed operand).
    fn fp_load_source(&mut self, src: Sse3Source, mem_bytes: u32) -> u32 {
        match src {
            Sse3Source::Register(src) => {
                self.xmm_ensure(src);
                Self::xmm_home(src)
            }
            Sse3Source::Memory(mem) => {
                if mem_bytes == 16 {
                    self.m128_source(&mem);
                    self.asm.emit(a64::ldr_q(1, 13, 0));
                    if self.memory_order == super::MemoryOrder::Tso {
                        self.asm.emit(0xD503_39BF); // DMB ISHLD
                    }
                } else {
                    self.address(&mem, false);
                    self.load_mem(mem_bytes, T0, &[]);
                    let asm = &mut self.asm;
                    if mem_bytes == 8 {
                        asm.emit(a64::fmov_d_x(1, T0));
                    } else {
                        asm.emit(a64::fmov_s_w(1, T0));
                    }
                }
                1
            }
        }
    }

    /// After [`Self::fp_operand_flags`]: x17 := the denormal-operand flag bit (value 2) the
    /// general step would set into MXCSR, x10 := 1 when any participating operand element is a
    /// NaN (the templates that cannot mirror the host NaN rules bail on it).
    fn fp_reduce_flags(&mut self, shape: SseFpShape) {
        let asm = &mut self.asm;
        match shape {
            SseFpShape::Packed32 => {
                asm.emit(a64::vbic(4, 4, 5));
                asm.emit(a64::umaxv4s(4, 4));
                asm.emit(a64::fmov_w_s(17, 4));
                asm.emit(a64::umaxv4s(5, 5));
                asm.emit(a64::fmov_w_s(10, 5));
            }
            SseFpShape::Packed64 => {
                asm.emit(a64::vbic(4, 4, 5));
                asm.emit(a64::addp2d(4, 4));
                asm.emit(a64::fmov_x_d(17, 4));
                asm.emit(a64::addp2d(5, 5));
                asm.emit(a64::fmov_x_d(10, 5));
            }
            SseFpShape::Scalar32 | SseFpShape::Scalar64 => {
                asm.emit(a64::bic_reg(true, 17, 11, 12));
                // No flag-setting test here: the host NZCV pair survives the template (the
                // block exit would sync it into the guest flags), so x10 keeps the raw NaN
                // accumulator and the bail tests it for zero.
                asm.emit(a64::mov_reg(true, 10, 12));
            }
        }
        asm.emit(a64::and_imm(false, 17, 17, 0x2).unwrap());
    }

    /// TURBO_SSE S3: snapshot the home of `dst` into v7 before an in-place template
    /// overwrites it, so the bail trampolines of [`Self::fp_finish`] can restore the
    /// pre-instruction value (which may be dirty in the home, not yet in the array).
    /// v7 is free in every in-place FP template (their scratch is v2..v5).
    fn fp_preserve_home(&mut self, dst: u8) {
        self.xmm_ensure(dst);
        let home = Self::xmm_home(dst);
        self.asm.emit(a64::vorr(7, home, home));
    }

    /// The shared tail of the SSE FP templates (TURBO_SSE S3): the result is in v0
    /// (`in_place` false: it is moved into the home of `dst` on commit) or already in
    /// the home of `dst` (`in_place` true, restored from v7 on a bail);
    /// the saved FPCR/FPSR (x14, x15) go back first, then the host exceptions are
    /// judged. Only an inexact result commits (as MXCSR.PE, plus the DE of x17); any
    /// other host exception — or, with `nan_bail`, a NaN operand the host propagates
    /// differently — exits before the instruction with the XMM register and MXCSR
    /// untouched (the bail trampolines restore an in-place home). `zero_high` commits
    /// the low quadword of v0 into the home and zeroes its high quadword (CVTPD2PS).
    /// The exit label is the current epoch's (see `xmm_flush_invalidate`).
    fn fp_finish(&mut self, dst: u8, nan_bail: bool, zero_high: bool, in_place: bool) {
        let exit = self.exit_before();
        let home = Self::xmm_home(dst);
        let asm = &mut self.asm;
        asm.emit(a64::mrs_fpsr(13));
        emit_fp_restore(asm);
        // The exceptions the host detected: only inexact is committed (as MXCSR.PE). Any other
        // one has an x86 response the host does not reproduce (unmasked delivery, underflow
        // tininess, invalid): the general step decides it. IOC covers signaling NaNs; IDC
        // indicates an input denormal. Both are checked below.
        let bad = if in_place { asm.label() } else { exit };
        asm.emit(a64::and_imm(false, 12, 13, 0xf).unwrap());
        asm.cbnz_to(false, 12, bad);
        if nan_bail {
            asm.cbnz_to(true, 10, bad);
        }
        if in_place {
            let cont = asm.label();
            asm.tbz_to(13, 7, cont); // IDC
            asm.bind(bad);
            // Restore the pre-instruction snapshot. The context can be stale for a dirty home.
            asm.emit(a64::vorr(home, 7, 7));
            asm.b_to(exit);
            asm.bind(cont);
        } else {
            asm.tbnz_to(13, 7, exit);
        }
        // MXCSR gets the flags the general step would set: PE for an inexact result and DE for a
        // denormal operand (x17; the host raised no exception for it).
        let unchanged = asm.label();
        asm.emit(a64::and_imm(false, 13, 13, 0x10).unwrap());
        asm.emit(a64::lsl_imm(false, 13, 13, 1));
        asm.emit(a64::and_imm(false, 17, 17, 0x2).unwrap());
        asm.emit(a64::orr_reg(false, 13, 13, 17));
        asm.cbz_to(false, 13, unchanged);
        asm.emit(a64::ldr_imm(8, 14, 21, super::CTX_MXCSR));
        asm.emit(a64::ldr_imm(4, 17, 14, 0));
        asm.emit(a64::orr_reg(false, 17, 17, 13));
        asm.emit(a64::str_imm(4, 17, 14, 0));
        asm.bind(unchanged);
        if !in_place {
            if zero_high {
                // The low quadword of v0 into the home; FMOV D clears the high quadword.
                asm.emit(a64::fmov_x_d(9, 0));
                asm.emit(a64::fmov_d_x(home, 9));
            } else {
                asm.emit(a64::vorr(home, 0, 0));
            }
        }
        self.xmm_mark_dirty(dst);
    }

    /// TURBO_AVX A6: one packed compare (the predicate table of `fp_cmp`) writing
    /// the mask into `r` from operands `a`/`b` (no flags/FPCR handling here).
    fn fp_cmp_words(&mut self, shape: SseFpShape, predicate: u8, r: u32, a: u32, b: u32) {
        let eq = |rd: u32, rn: u32, rm: u32| match shape {
            SseFpShape::Packed32 => a64::fcmeq4s(rd, rn, rm),
            _ => a64::fcmeq2d(rd, rn, rm),
        };
        let gt = |rd: u32, rn: u32, rm: u32| match shape {
            SseFpShape::Packed32 => a64::fcmgt4s(rd, rn, rm),
            _ => a64::fcmgt2d(rd, rn, rm),
        };
        let asm = &mut self.asm;
        match predicate & 7 {
            0 => asm.emit(eq(r, a, b)),
            1 => asm.emit(gt(r, b, a)),
            2 => {
                asm.emit(gt(4, b, a));
                asm.emit(eq(3, a, b));
                asm.emit(a64::vorr(r, 3, 4));
            }
            3 => {
                asm.emit(eq(3, a, a));
                asm.emit(a64::mvn16b(3, 3));
                asm.emit(eq(4, b, b));
                asm.emit(a64::mvn16b(4, 4));
                asm.emit(a64::vorr(r, 3, 4));
            }
            4 => {
                asm.emit(eq(r, a, b));
                asm.emit(a64::mvn16b(r, r));
            }
            5 => {
                asm.emit(gt(r, b, a));
                asm.emit(a64::mvn16b(r, r));
            }
            6 => {
                asm.emit(gt(4, b, a));
                asm.emit(eq(3, a, b));
                asm.emit(a64::vorr(r, 3, 4));
                asm.emit(a64::mvn16b(r, r));
            }
            _ => {
                asm.emit(eq(3, a, a));
                asm.emit(eq(4, b, b));
                asm.emit(a64::vand(r, 3, 4));
            }
        }
    }

    /// TURBO_AVX A6 (256-bit): two-lane FP arith under one preserve/finish pair. Low
    /// lane in the home file; high lane in scratch v0/v1 loaded from ctx.ymm_hi
    /// (register src1/src hi halves) or memory[16..32]. Operand flag checks run for
    /// both lanes before any commit (accumulated into the same v4/v5 masks), the
    /// arithmetic runs per lane, and the shared tail judges the accumulated host
    /// status once — bail restores the low home from its v7 snapshot; the high
    /// half needs no restore (ctx.ymm_hi[dst] is untouched until the commit
    /// store after the tail), so v6 is free for the memory high operand.
    /// Scratch v6/v7 are free in these templates (fp_arith uses v2..v5); v8+
    /// would be callee-saved and are never touched.
    fn vex_arith256(
        &mut self,
        kind: SseFpArithKind,
        shape: SseFpShape,
        dst: u8,
        src1: u8,
        src: Sse3Source,
    ) {
        self.xmm_gate();
        let exit = self.exit_before();
        self.fp_mxcsr_gate(exit);
        // Load both operands before any preserve/flags state exists live in
        // scratch: the only helper-calling path (a memory TLB miss) then runs
        // with just the homes live (flushed and re-ensured, the standard
        // pattern). A 256-bit memory operand must be 32-byte aligned (the
        // general step raises #GP otherwise): the gate runs before the load,
        // and with it both halves share one page and one host128 translation.
        let (dreg, freg, sreg) = match src {
            Sse3Source::Register(_) => self.fp_load_binary_src1(shape, dst, src1, src),
            Sse3Source::Memory(mem) => {
                self.address(&mem, false);
                let exit = self.exit_before();
                self.asm.emit(a64::and_imm(true, 15, ADDR, 0x1f).unwrap());
                self.asm.cbnz_to(true, 15, exit);
                self.m128_source(&mem);
                self.asm.emit(a64::ldr_q(1, 13, 0));
                if self.memory_order == super::MemoryOrder::Tso {
                    self.asm.emit(0xD503_39BF); // DMB ISHLD
                }
                self.asm.emit(a64::ldr_q(6, 13, 16));
                if self.memory_order == super::MemoryOrder::Tso {
                    self.asm.emit(0xD503_39BF); // DMB ISHLD
                }
                self.xmm_ensure(src1);
                self.xmm_ensure(dst);
                (Self::xmm_home(dst), Self::xmm_home(src1), 1)
            }
        };
        // The high second operand: v1 for a register source (loaded from
        // ctx.ymm_hi below), v6 for a memory source (loaded above; the low
        // half sits in v1 and v4/v5 are the flag accumulators).
        let hi_src = if matches!(src, Sse3Source::Memory(_)) {
            6
        } else {
            1
        };
        self.fp_preserve_home(dst);
        self.asm.emit(a64::mrs_fpcr(14));
        self.asm.emit(a64::mrs_fpsr(15));
        self.asm.emit(a64::msr_fpsr(31));
        self.fp_operand_flags(shape, freg, true);
        self.fp_operand_flags(shape, sreg, false);
        self.vex_load_hi(0, src1);
        if let Sse3Source::Register(r) = src {
            self.vex_load_hi(1, r);
        }
        self.fp_operand_flags(shape, 0, false);
        self.fp_operand_flags(shape, hi_src, false);
        self.fp_reduce_flags(shape);
        self.asm.emit(a64::msr_fpsr(31));
        self.fp_set_rounding();
        // 256-bit forms are packed only (decoder guarantees).
        // Low lane (in-place into dreg), scratch-commit style for packed: compute
        // into dreg directly (preserve snapshot in v7 guards the bail).
        if matches!(kind, SseFpArithKind::Min | SseFpArithKind::Max) {
            let (eq_lo, op_lo) = match shape {
                SseFpShape::Packed32 => (
                    a64::fcmeq4s(3, freg, sreg),
                    if kind == SseFpArithKind::Min {
                        a64::fmin4s(2, freg, sreg)
                    } else {
                        a64::fmax4s(2, freg, sreg)
                    },
                ),
                _ => (
                    a64::fcmeq2d(3, freg, sreg),
                    if kind == SseFpArithKind::Min {
                        a64::fmin2d(2, freg, sreg)
                    } else {
                        a64::fmax2d(2, freg, sreg)
                    },
                ),
            };
            let asm = &mut self.asm;
            asm.emit(eq_lo);
            asm.emit(op_lo);
            asm.emit(a64::vand(4, 3, sreg));
            asm.emit(a64::vbic(dreg, 2, 3));
            asm.emit(a64::vorr(dreg, dreg, 4));
            // Hi lane in v0/hi_src -> v2 result, select by equality mask in v3.
            let (eq_hi, op_hi) = match shape {
                SseFpShape::Packed32 => (
                    a64::fcmeq4s(3, 0, hi_src),
                    if kind == SseFpArithKind::Min {
                        a64::fmin4s(2, 0, hi_src)
                    } else {
                        a64::fmax4s(2, 0, hi_src)
                    },
                ),
                _ => (
                    a64::fcmeq2d(3, 0, hi_src),
                    if kind == SseFpArithKind::Min {
                        a64::fmin2d(2, 0, hi_src)
                    } else {
                        a64::fmax2d(2, 0, hi_src)
                    },
                ),
            };
            asm.emit(eq_hi);
            asm.emit(op_hi);
            asm.emit(a64::vand(4, 3, hi_src));
            asm.emit(a64::vbic(0, 2, 3));
            asm.emit(a64::vorr(0, 0, 4));
        } else {
            self.asm
                .emit(Self::fp_arith_word(kind, shape, dreg, freg, sreg));
            self.asm
                .emit(Self::fp_arith_word(kind, shape, 0, 0, hi_src));
        }
        let nan_bail = matches!(kind, SseFpArithKind::Min | SseFpArithKind::Max);
        self.fp_finish256(dst, nan_bail);
        // Commit hi lane (v0) to ctx.ymm_hi[dst] after the shared tail passed.
        self.vex_store_hi(0, dst);
    }

    /// TURBO_AVX A6 (256-bit): two-lane compare under one preserve/finish pair.
    fn vex_cmp256(&mut self, shape: SseFpShape, predicate: u8, dst: u8, src1: u8, src: Sse3Source) {
        self.xmm_gate();
        let exit = self.exit_before();
        self.fp_mxcsr_gate(exit);
        // Load both operands up front under one translation: see vex_arith256.
        let (dreg, freg, sreg) = match src {
            Sse3Source::Register(_) => self.fp_load_binary_src1(shape, dst, src1, src),
            Sse3Source::Memory(mem) => {
                self.address(&mem, false);
                let exit = self.exit_before();
                self.asm.emit(a64::and_imm(true, 15, ADDR, 0x1f).unwrap());
                self.asm.cbnz_to(true, 15, exit);
                self.m128_source(&mem);
                self.asm.emit(a64::ldr_q(1, 13, 0));
                if self.memory_order == super::MemoryOrder::Tso {
                    self.asm.emit(0xD503_39BF); // DMB ISHLD
                }
                self.asm.emit(a64::ldr_q(6, 13, 16));
                if self.memory_order == super::MemoryOrder::Tso {
                    self.asm.emit(0xD503_39BF); // DMB ISHLD
                }
                self.xmm_ensure(src1);
                self.xmm_ensure(dst);
                (Self::xmm_home(dst), Self::xmm_home(src1), 1)
            }
        };
        let hi_src = if matches!(src, Sse3Source::Memory(_)) {
            6
        } else {
            1
        };
        self.fp_preserve_home(dst);
        self.asm.emit(a64::mrs_fpcr(14));
        self.asm.emit(a64::mrs_fpsr(15));
        self.asm.emit(a64::msr_fpsr(31));
        self.fp_operand_flags(shape, freg, true);
        self.fp_operand_flags(shape, sreg, false);
        self.vex_load_hi(0, src1);
        if let Sse3Source::Register(r) = src {
            self.vex_load_hi(1, r);
        }
        self.fp_operand_flags(shape, 0, false);
        self.fp_operand_flags(shape, hi_src, false);
        self.fp_reduce_flags(shape);
        self.asm.emit(a64::msr_fpsr(31));
        self.fp_set_rounding();
        // Low lane compare into dreg, hi lane compare into v0 (same predicate code).
        self.fp_cmp_words(shape, predicate, dreg, freg, sreg);
        self.fp_cmp_words(shape, predicate, 0, 0, hi_src);
        let signaling = matches!(predicate & 7, 1 | 2 | 5 | 6);
        self.fp_finish256(dst, signaling);
        self.vex_store_hi(0, dst);
    }

    /// TURBO_AVX A6 (256-bit): two-lane SQRT of the source under one tail.
    fn vex_sqrt256(&mut self, shape: SseFpShape, dst: u8, src: Sse3Source) {
        self.xmm_gate();
        let exit = self.exit_before();
        self.fp_mxcsr_gate(exit);
        // Load both lanes up front under one translation: see vex_arith256.
        let sreg = match src {
            Sse3Source::Register(_) => self.fp_load_source(src, shape.memory_bytes() as u32),
            Sse3Source::Memory(mem) => {
                self.address(&mem, false);
                let exit = self.exit_before();
                self.asm.emit(a64::and_imm(true, 15, ADDR, 0x1f).unwrap());
                self.asm.cbnz_to(true, 15, exit);
                self.m128_source(&mem);
                self.asm.emit(a64::ldr_q(1, 13, 0));
                if self.memory_order == super::MemoryOrder::Tso {
                    self.asm.emit(0xD503_39BF); // DMB ISHLD
                }
                self.asm.emit(a64::ldr_q(6, 13, 16));
                if self.memory_order == super::MemoryOrder::Tso {
                    self.asm.emit(0xD503_39BF); // DMB ISHLD
                }
                self.xmm_ensure(dst);
                1
            }
        };
        let dreg = Self::xmm_home(dst);
        let hi_src = if matches!(src, Sse3Source::Memory(_)) {
            6
        } else {
            1
        };
        self.fp_preserve_home(dst);
        if let Sse3Source::Register(r) = src {
            self.vex_load_hi(1, r);
        }
        self.asm.emit(a64::mrs_fpcr(14));
        self.asm.emit(a64::mrs_fpsr(15));
        self.asm.emit(a64::msr_fpsr(31));
        self.fp_operand_flags(shape, sreg, true);
        self.fp_operand_flags(shape, hi_src, false);
        self.fp_reduce_flags(shape);
        self.asm.emit(a64::msr_fpsr(31));
        self.fp_set_rounding();
        match shape {
            SseFpShape::Packed32 => {
                self.asm.emit(a64::fsqrt4s(dreg, sreg));
                self.asm.emit(a64::fsqrt4s(0, hi_src));
            }
            _ => {
                self.asm.emit(a64::fsqrt2d(dreg, sreg));
                self.asm.emit(a64::fsqrt2d(0, hi_src));
            }
        }
        self.fp_finish256(dst, true);
        self.vex_store_hi(0, dst);
    }

    /// TURBO_AVX A6 (256-bit): the shared tail for two-lane forms: like
    /// `fp_finish` in-place (the high half needs no restore: ctx.ymm_hi[dst]
    /// still holds the pre-instruction value until the commit store).
    fn fp_finish256(&mut self, dst: u8, nan_bail: bool) {
        self.fp_finish(dst, nan_bail, false, true);
    }

    fn packed_fp_entry(&self) -> Option<PackedFpNext> {
        self.fp_env_next
            .filter(|next| next.index == self.k && next.rip == self.rip)
    }

    /// Return the cold admission entry and its return point for a chain. A live x9 implies w12 and guest rounding
    /// are current. Only memory helpers and full arithmetic clear x9.
    fn bounded_fp_env(
        &mut self,
        slow: Label,
        carry: bool,
        add_sub: bool,
    ) -> Option<(Label, Label)> {
        if !carry {
            Self::admit_packed(&mut self.asm, false, add_sub, slow);
            return None;
        }
        let fresh = self.asm.label();
        let ready = self.asm.label();
        self.asm.cbz_to(true, 9, fresh);
        self.asm.bind(ready);
        Some((fresh, ready))
    }

    /// Keep the RAM or YMM pointer in x16 by saving R8 in x0. MUL/FMA
    /// must also preserve x10 and x17 (the FMA input bounds). Only ADD/SUB
    /// re-entry can inspect v4 and overwrite x10 for the upper-bound test.
    fn readmit_packed(&mut self, fresh: Label, ready: Label, add_sub: bool) {
        self.asm.bind(fresh);
        block_call(
            &mut self.asm,
            0,
            &mut self.packed_env[add_sub as usize],
            |asm| {
                let reject = asm.label();
                Self::admit_packed(asm, true, add_sub, reject);
                // Exception masks make an admitted MXCSR nonzero.
                asm.emit(a64::mov_reg(false, 13, 12));
                asm.emit(a64::ret());
                asm.bind(reject);
                asm.emit(a64::mov_reg(false, 13, 31));
            },
        );
        self.asm.cbnz_to(false, 13, ready);
    }

    fn admit_packed(asm: &mut Asm, carry: bool, allow_sticky_de: bool, slow: Label) {
        // Only IXC can change in FPSR. With PE clear, host IXC would hide a
        // new inexact result. Use the full save/clear/restore path in that case.
        // Keep the MXCSR pointer and value in x9/w12 through defer_fp_inexact.
        asm.emit(a64::ldr_imm(8, 9, 21, super::CTX_MXCSR));
        asm.emit(a64::ldr_imm(4, 12, 9, 0));
        if allow_sticky_de && carry {
            // Re-entry must restore the cutoff even when PE skips the upper test.
            asm.emit(a64::movz(false, 11, 0xfe00, 1));
        }
        let admitted = asm.label();
        asm.tbnz_to(12, 5, admitted);
        // With PE clear, skip speculation on likely denormal streams for
        // MUL and FMA. ADD/SUB can admit them when DE is already set.
        if !allow_sticky_de {
            asm.tbnz_to(12, 1, slow);
        } else if carry {
            // A fresh MXCSR read means there is no pending IXC. Reject
            // large ADD/SUB operands here to avoid reading FPSR just to
            // discover this on every consecutive range miss with PE clear.
            Self::packed_add_sub_upper_bound(asm);
            asm.tbz_to(10, 63, slow);
        }
        asm.tbnz_to(15, 4, slow);
        asm.bind(admitted);
        asm.cbnz_to(true, 14, slow);
        asm.emit(a64::and_imm(false, 13, 12, 0x6000).unwrap());
        let configured = asm.label();
        asm.cbz_to(false, 13, configured);
        Self::emit_masked_rounding(asm);
        asm.bind(configured);
    }

    fn fp_snapshot_next(&self) -> PackedFpNext {
        PackedFpNext {
            index: self.k + 1,
            rip: self.next_rip,
            carry: false,
            sse_source: None,
            reuse_m128: false,
            reuse_add_sub: false,
            m128_add_sub_pair: false,
        }
    }

    fn forward_fp_move(&mut self) {
        self.fp_env_next = self.packed_fp_entry().map(|prev| PackedFpNext {
            carry: prev.carry,
            ..self.fp_snapshot_next()
        });
    }

    // The first MOVUPS in a chain can also bypass the XMM array if the
    // next register operation will use the loaded value immediately.
    fn packed_fp_reads_next(&self, xmm: u8) -> bool {
        let Some((ip, insn, plan)) = self.insns.get(self.k + 1) else {
            return false;
        };
        if *ip != self.next_rip || plan.role != Role::Straight {
            return false;
        }
        matches!(
            sse_form(insn),
            Some(form @ SseForm::FpArith {dst, src: Sse3Source::Register(src), ..})
                if (dst == xmm || src == xmm) && Self::bounded_sse(form)
        )
    }

    // The budget covers the whole decoded prefix. Carry IXC through moves
    // only if a bounded register operation will consume it. Aligned moves
    // can exit on #GP without visiting the memory stub, so they end a chain.
    fn packed_fp_successor(
        &self,
        source: Option<Sse3Source>,
        add_sub_dst: Option<u8>,
    ) -> PackedFpNext {
        let mut next = self.fp_snapshot_next();
        let mut rip = next.rip;
        for (distance, (ip, insn, plan)) in self.insns[next.index..].iter().enumerate() {
            if *ip != rip || plan.role != Role::Straight {
                break;
            }
            let Some(form) = sse_form(insn) else {
                break;
            };
            match form {
                SseForm::Copy { .. } | SseForm::Move128 { aligned: false, .. } => {
                    rip = rip.wrapping_add(u64::from(insn.length));
                    continue;
                }
                SseForm::FpArith {
                    dst,
                    kind,
                    src: Sse3Source::Register(src),
                    ..
                } if Self::bounded_sse(form) => {
                    next.carry = true;
                    if distance == 0
                        && let Some(Sse3Source::Register(reg)) = source
                    {
                        next.sse_source = Some(Self::xmm_home(reg));
                        next.reuse_add_sub =
                            kind != SseFpArithKind::Mul && add_sub_dst == Some(dst) && src == reg;
                    }
                }
                SseForm::FpArith {
                    dst,
                    kind,
                    src: Sse3Source::Memory(mem),
                    ..
                } if distance == 0 && Self::bounded_sse(form) => {
                    // Two adjacent m128 reads with the same address expression
                    // modulo 16 have the same alignment, even on address wrap.
                    // A different displacement still requires its own translation.
                    if let Some(Sse3Source::Memory(prev)) = source
                        && mem.base != AddressBase::NextRip
                        && (mem.displacement ^ prev.displacement) & 15 == 0
                    {
                        let same_offset = MemoryOperand {
                            displacement: prev.displacement,
                            ..mem
                        };
                        if same_offset == prev {
                            next.reuse_m128 = mem.displacement == prev.displacement;
                            next.reuse_add_sub = kind != SseFpArithKind::Mul
                                && add_sub_dst.is_some()
                                && next.reuse_m128;
                            next.m128_add_sub_pair = next.reuse_add_sub && add_sub_dst == Some(dst);
                            next.carry = true;
                        }
                    }
                }
                _ => {
                    next.carry =
                        distance == 0 && self.vex_checked && Self::bounded_fma(form).is_some()
                }
            }
            break;
        }
        next
    }

    fn finish_bounded_fp(&mut self, done: Label, next: PackedFpNext) {
        self.fp_env_next = Some(next);
        if next.carry {
            // Forward guest rounding and let IXC accumulate in FPSR.
            self.asm.b_to(done);
        } else {
            // Only FPSR may be deferred beyond a packed chain.
            let normal = self.asm.label();
            self.asm.emit(a64::and_imm(false, 13, 12, 0x6000).unwrap());
            self.asm.cbz_to(false, 13, normal);
            self.asm.emit(a64::msr_fpcr(14));
            self.asm.bind(normal);
            self.defer_fp_inexact(done);
        }
    }

    /// An environment miss or an unchained operation cannot owe a PE
    /// update. Mark it by clearing x9. Only a range miss in a chain may
    /// enter with x9 live, including a failed ADD/SUB lower-bound retry.
    fn enter_full_fp(&mut self, outside: Label, slow: Label) {
        self.asm.bind(slow);
        self.asm.emit(a64::mov_reg(true, 9, 31));
        if outside != slow {
            self.asm.bind(outside);
        }
    }

    /// Merge an earlier IXC before FPSR reset or replay. FMA can miss
    /// its range check before admission, so w12 may also need refreshing.
    fn packed_commit_pending(asm: &mut Asm, reload_mxcsr: bool) {
        let committed = asm.label();
        let reload = asm.label();
        asm.cbz_to(true, 9, reload);
        asm.tbnz_to(12, 5, committed);
        Self::commit_fp_inexact(asm, committed);
        asm.b_to(committed);
        asm.bind(reload);
        asm.emit(a64::ldr_imm(8, 9, 21, super::CTX_MXCSR));
        if reload_mxcsr {
            asm.emit(a64::ldr_imm(4, 12, 9, 0));
        }
        asm.bind(committed);
    }

    /// The full SSE/FMA path has saved the old XMM home in v7. Keep the
    /// replay target local to this instruction, sharing only the status work.
    fn finish_packed_slow(&mut self, dst: u8, done: Label) {
        let exit = self.exit_before();
        let home = Self::xmm_home(dst);
        let asm = &mut self.asm;
        // x11 is zero only if packed_fp_status reused the host environment.
        // In that case a matching FPSR means there is nothing to restore.
        block_call(asm, 0, &mut self.packed_result, |asm| {
            asm.emit(a64::mrs_fpsr(13));
            let same = asm.label();
            asm.emit(a64::eor_reg(true, 10, 13, 15));
            asm.emit(a64::orr_reg(true, 11, 11, 10));
            asm.cbz_to(true, 11, same);
            emit_fp_restore(asm);
            asm.bind(same);
            // Keep the non-null MXCSR pointer in x9 on replay. On success
            // invalidate it here so the next operation reloads guest flags
            // and sets up rounding again, even when no flags changed.
            let bad = asm.label();
            asm.emit(a64::and_imm(false, 11, 13, 0xf).unwrap());
            asm.cbnz_to(false, 11, bad);
            asm.tbnz_to(13, 7, bad);
            // commit_fp_sticky leaves a zero-extended MXCSR in x13, so
            // this path cannot forward a successful ADD/SUB range check.
            Self::commit_fp_sticky(asm);
            asm.emit(a64::mov_reg(true, 9, 31));
            asm.bind(bad);
        });
        let next = asm.label();
        asm.cbz_to(true, 9, next);
        asm.emit(a64::vorr(home, 7, 7));
        asm.b_to(exit);
        asm.bind(next);
        self.xmm_mark_dirty(dst);

        self.asm.bind(done);
    }

    fn commit_fp_inexact(asm: &mut Asm, done: Label) {
        asm.emit(a64::mrs_fpsr(13));
        asm.tbz_to(13, 4, done);
        asm.emit(a64::orr_imm(false, 12, 12, 0x20).unwrap());
        asm.emit(a64::str_imm(4, 12, 9, 0));
    }

    fn defer_fp_inexact(&mut self, done: Label) {
        self.asm.tbnz_to(15, 4, done);
        // With PE clear, exact results leave both environments untouched.
        let record = self.asm.label();
        self.asm.tbnz_to(12, 5, record);
        Self::commit_fp_inexact(&mut self.asm, done);
        self.asm.bind(record);
        // Record the original status once; later bounded operations may retain IXC.
        self.asm
            .emit(a64::ldr_imm(8, 13, 21, super::CTX_DEFERRED_FPSR));
        self.asm.cbnz_to(true, 13, done);
        self.asm
            .emit(a64::orr_imm(true, 13, 15, 1u64 << 63).unwrap());
        self.asm
            .emit(a64::str_imm(8, 13, 21, super::CTX_DEFERRED_FPSR));
        self.asm.b_to(done);
    }

    /// Legacy packed arithmetic uses v1 for the memory operand. A repeated
    /// address still needs a new load and TSO barrier, even on the fast path.
    fn packed_fp_load(
        &mut self,
        dst: u8,
        mem: &MemoryOperand,
        previous: Option<PackedFpNext>,
        next: PackedFpNext,
    ) {
        let repeated = previous.is_some_and(|prior| prior.reuse_m128);
        if !repeated {
            let aligned = previous.is_some_and(|p| p.carry);
            if aligned {
                // As for MOVUPS, w17 survives the address calculation and TLB hit.
                self.asm.emit(a64::mov_reg(false, 17, 12));
            }
            self.address(mem, false);
            if !aligned {
                self.aligned128();
            }
            self.host128_access(false, true, previous, None);
            if aligned {
                self.asm.emit(a64::mov_reg(false, 12, 17));
            }
        }
        self.asm
            .emit(a64::ldr_q(1, if repeated { 16 } else { 13 }, 0));
        if self.memory_order == super::MemoryOrder::Tso {
            self.asm.emit(0xD503_39BF); // DMB ISHLD
        }
        // A new XMM home needs a scratch base. Keep the RAM pointer
        // in x16 across repeated loads, even when the destination changes.
        self.xmm_ensure_with_scratch(dst, if repeated { 13 } else { 16 });
        if next.reuse_m128 && !repeated {
            self.asm.emit(a64::mov_reg(true, 16, 13));
        }
    }

    /// Per-lane unsigned maxima of y = bits << 1 (v4) and wrapping -y
    /// (v5) over both operands. Either sign of zero contributes zero.
    /// Keep both vectors live through the integer guards for the DE check.
    /// MOVI avoids a dependency on the preceding instruction's v5.
    fn packed_fp_bounds(&mut self, dreg: u32, sreg: u32, reuse: bool) {
        let asm = &mut self.asm;
        if dreg == sreg {
            asm.emit(a64::shl4s(4, dreg, 1));
            asm.emit(a64::movi16b(5, 0));
            asm.emit(a64::vec3(a64::VecOp::Sub, 2, 5, 5, 4));
        } else {
            asm.emit(a64::shl4s(2, dreg, 1));
            asm.emit(a64::movi16b(5, 0));
            if !reuse {
                asm.emit(a64::shl4s(6, sreg, 1));
                asm.emit(a64::vec3(a64::VecOp::Sub, 2, 0, 5, 6));
            }
            asm.emit(a64::vec3(a64::VecOp::Umax, 2, 4, 2, 6));
            asm.emit(a64::vec3(a64::VecOp::Sub, 2, 3, 5, 2));
            asm.emit(a64::vec3(a64::VecOp::Umax, 2, 5, 3, 0));
        }
    }

    /// With w11 = 0xfe000000, x10 is negative iff every exponent in v4 is <= 253.
    /// Preserve x13 for the lower-bound check on a range miss.
    fn packed_add_sub_upper_bound(asm: &mut Asm) {
        asm.emit(a64::umaxv4s(2, 4));
        asm.emit(a64::fmov_w_s(10, 2));
        asm.emit(a64::sub_reg(true, 10, 10, 11, LSL, 0));
    }

    /// Adding one eighth of the cutoff to max(y) - 0xfe000000 tests
    /// max(y) < 0xde400000. Apply the same bound to -y unless DE is sticky.
    /// Then nonzero inputs have biased exponents 33..=222, are multiples
    /// of 2^-117 and have magnitude below 2^96. With the same source
    /// magnitudes, at most 64 rounded sums stay below 2^104 and on that
    /// grid. With sticky DE only the upper bound matters: tiny results
    /// are exact, and subnormal operands cannot change DE again.
    fn packed_run_bound(asm: &mut Asm, excess: u32) {
        asm.emit(a64::add_reg(true, 13, excess, 11, a64::LSR, 3));
    }

    /// The preceding instruction left y in v6. Check all four lanes of
    /// the fresh v1, ignoring only signs. A hit preserves x13 and v6 and
    /// uses the new signed operand for arithmetic. A miss rebuilds both.
    fn packed_m128_hit(asm: &mut Asm, hit: Label) {
        let check = asm.label();
        asm.tbz_to(13, 63, check);
        asm.emit(a64::shl4s(2, 1, 1));
        asm.emit(a64::veor(2, 2, 6));
        asm.emit(a64::umaxv4s(2, 2));
        asm.emit(a64::fmov_w_s(10, 2));
        asm.cbz_to(false, 10, hit);
        asm.bind(check);
    }

    /// Check the two bounds separately for a run with a memory source.
    /// For the current operation require y < 0xfe000000 and, with DE
    /// clear, -y <= 0xff000000. Only the tighter bounds may set bit 63
    /// in x13 for the next operation. Neither check consumes v4/v5.
    fn packed_m128_range_gate(asm: &mut Asm, outside: Label, reuse_cutoff: bool, forward: bool) {
        let ready = asm.label();
        if !reuse_cutoff {
            asm.emit(a64::movz(false, 11, 0xfe00, 1));
        }
        Self::packed_add_sub_upper_bound(asm);
        asm.tbz_to(10, 63, outside);
        if forward {
            Self::packed_run_bound(asm, 10);
        }
        asm.tbnz_to(12, 1, ready);
        asm.emit(a64::umaxv4s(3, 5));
        asm.emit(a64::fmov_w_s(17, 3));
        asm.emit(a64::movz(false, 10, 0xff00, 1));
        asm.emit(a64::sub_reg(true, 10, 10, 17, LSL, 0));
        asm.tbnz_to(10, 63, outside);
        if forward {
            asm.emit(a64::movz(false, 10, 0xde40, 1));
            asm.emit(a64::sub_reg(true, 10, 17, 10, LSL, 0));
            asm.emit(a64::and_reg(true, 13, 13, 10));
        }
        asm.bind(ready);
    }

    /// Use the bounds in v4/v5 without destroying them or changing NZCV.
    /// For any admitted pair, the only possible new FP exception is inexact.
    /// ADD/SUB return the cold retry and the arithmetic entry labels.
    fn packed_fp_range_gate(
        &mut self,
        kind: SseFpArithKind,
        outside: Label,
        reuse_cutoff: bool,
    ) -> Option<(Label, Label)> {
        if kind == SseFpArithKind::Mul {
            // For nonzero lanes, y < 0xbf000000 and -y <= 0xc0000000
            // give biased exponents 64..=190. A nonzero product stays normal.
            self.asm.emit(a64::umaxv4s(2, 4));
            self.asm.emit(a64::umaxv4s(3, 5));
            self.asm.emit(a64::fmov_w_s(13, 2));
            self.asm.emit(a64::fmov_w_s(11, 3));
            self.asm.emit(a64::movz(false, 10, 0xbf00, 1));
            self.asm.emit(a64::sub_reg(true, 13, 13, 10, LSL, 0));
            self.asm.tbz_to(13, 63, outside);
            self.asm.emit(a64::movz(false, 10, 0xc000, 1));
            self.asm.emit(a64::sub_reg(true, 11, 10, 11, LSL, 0));
            self.asm.tbnz_to(11, 63, outside);
            None
        } else {
            // max(y, -y) < 0xfe000000 admits zero and normal operands with
            // biased exponents at most 253. Two such magnitudes sum to at
            // most f32::MAX. Even with subnormal inputs any tiny ADD/SUB
            // result is exact (a multiple of 2^-149). Both flush modes are
            // off and underflow is masked, so this cannot set UE or UFC.
            let asm = &mut self.asm;
            let check = asm.label();
            let ready = asm.label();
            asm.emit(a64::vec3(a64::VecOp::Umax, 2, 2, 4, 5));
            asm.emit(a64::umaxv4s(2, 2));
            asm.emit(a64::fmov_w_s(13, 2));
            if !reuse_cutoff {
                asm.emit(a64::movz(false, 11, 0xfe00, 1));
            }
            asm.emit(a64::sub_reg(true, 13, 13, 11, LSL, 0));
            asm.tbz_to(13, 63, check);
            asm.bind(ready);
            Some((check, ready))
        }
    }

    /// Full path for legacy ADDPS, SUBPS and MULPS. w12 still holds MXCSR.
    /// y > 0xff000000 means NaN and -y above that threshold means
    /// subnormal. A NaN suppresses DE only in its own lane.
    fn packed_fp_slow_env(&mut self) {
        // x16 may hold the address for a repeated m128 access. x0 is
        // free here because a scalar chain cannot cross this instruction.
        block_call(&mut self.asm, 0, &mut self.packed_inputs, |asm| {
            Self::packed_commit_pending(asm, false);
            // Keep max(-y) only where max(y) is at most infinity.
            asm.emit(a64::movi16b(3, 0xff));
            asm.emit(a64::shl4s(3, 3, 24));
            asm.emit(a64::vec3(a64::VecOp::Umax, 2, 2, 4, 3));
            asm.emit(a64::vec3(a64::VecOp::Cmeq, 2, 2, 2, 3));
            asm.emit(a64::vand(5, 5, 2));
            asm.emit(a64::umaxv4s(5, 5));
            asm.emit(a64::fmov_w_s(17, 5));
            asm.emit(a64::movz(false, 11, 0xff00, 1));
            asm.emit(a64::sub_reg(true, 17, 11, 17, LSL, 0));
            Self::packed_fp_status(asm);
        });
    }

    /// Prepare the full arithmetic path after integer classification. x14/x15
    /// hold the host snapshot. Preserve x9/w12 for the guest status update.
    /// x11 stays live until finish_packed_slow. Every path to reset has
    /// x11 != 0, and every path skipping reset has x11 == 0.
    fn packed_fp_status(asm: &mut Asm) {
        let ready = asm.label();
        let reset = asm.label();
        asm.emit(a64::and_imm(false, 13, 12, 0x6000).unwrap());
        asm.emit(a64::orr_reg(true, 11, 13, 14));
        asm.cbnz_to(true, 11, reset);
        // With default rounding, ignore QC. The only other reusable flag is
        // IXC, and only when guest PE is already sticky. A pending IXC from
        // this chain has already been reflected in w12 on the range miss.
        asm.emit(a64::and_imm(true, 11, 15, !(1u64 << 27)).unwrap());
        asm.cbz_to(true, 11, ready);
        asm.emit(a64::and_imm(false, 10, 12, 0x20).unwrap());
        asm.emit(a64::eor_reg_shift(true, 11, 11, 10, a64::LSR, 1));
        asm.cbz_to(true, 11, ready);
        asm.bind(reset);
        asm.emit(a64::msr_fpsr(31));
        Self::emit_masked_rounding(asm);
        asm.bind(ready);
    }

    /// w13 contains only MXCSR bits 13/14. Reverse them into bits 18/17,
    /// then shift to FPCR bits 23/22 to swap round-down and round-up.
    fn emit_masked_rounding(asm: &mut Asm) {
        asm.emit(a64::rbit(false, 13, 13));
        asm.emit(a64::lsl_imm(false, 13, 13, 5));
        asm.emit(a64::msr_fpcr(13));
    }

    /// Merge the subnormal indication (x17 bit 63) and FPSR.IXC (x13 bit 4)
    /// into MXCSR.DE/PE. x9/w12 hold the current guest pointer and value.
    fn commit_fp_sticky(asm: &mut Asm) {
        let unchanged = asm.label();
        asm.emit(a64::and_imm(false, 13, 13, 0x10).unwrap());
        asm.emit(a64::orr_reg_shift(true, 13, 13, 17, a64::LSR, 63));
        asm.emit(a64::orr_reg_shift(false, 13, 12, 13, LSL, 1));
        asm.emit(a64::eor_reg(false, 11, 13, 12));
        asm.cbz_to(false, 11, unchanged);
        asm.emit(a64::str_imm(4, 13, 9, 0));
        asm.bind(unchanged);
    }

    /// Classify the active operands in x9/x10 without touching FPSR or
    /// NZCV. Leave DE in x17 bit 63, NaN in the sign bit of w10/x10,
    /// and the current MXCSR pointer/value in x9/w12. x16 holds guest R8
    /// when called from the shared leaf.
    fn scalar_operand_flags(asm: &mut Asm, wide: bool) {
        let (sign, shift, min, inf) = if wide {
            (63, 3, 0x10, 0x7ff0)
        } else {
            (31, 1, 0x80, 0x7f80)
        };
        for rd in [9, 10] {
            asm.emit(a64::and_imm(wide, rd, rd, (1u64 << sign) - 1).unwrap());
        }
        // With the sign removed, -a and a - MIN_NORMAL are both negative
        // precisely for a nonzero subnormal. INF - a is negative only for NaN.
        asm.emit(a64::movz(wide, 11, min, shift));
        asm.emit(a64::movz(wide, 12, inf, shift));
        asm.emit(a64::sub_reg(wide, 13, 9, 11, LSL, 0));
        asm.emit(a64::sub_reg(wide, 11, 10, 11, LSL, 0));
        asm.emit(a64::sub_reg(wide, 17, 31, 9, LSL, 0));
        asm.emit(a64::and_reg(wide, 13, 13, 17));
        asm.emit(a64::sub_reg(wide, 17, 31, 10, LSL, 0));
        asm.emit(a64::and_reg(wide, 11, 11, 17));
        asm.emit(a64::orr_reg(wide, 17, 13, 11));
        asm.emit(a64::sub_reg(wide, 13, 12, 9, LSL, 0));
        asm.emit(a64::sub_reg(wide, 10, 12, 10, LSL, 0));
        asm.emit(a64::orr_reg(wide, 10, 10, 13));
        asm.emit(a64::bic_reg(wide, 17, 17, 10));
        if !wide {
            asm.emit(a64::lsl_imm(true, 17, 17, 32));
        }
        asm.emit(a64::ldr_imm(8, 9, 21, super::CTX_MXCSR));
        asm.emit(a64::ldr_imm(4, 12, 9, 0));
    }

    /// Only interior operations can defer IXC. A range miss falls through
    /// with both raw operands available to the full scalar path.
    fn scalar_range_gate(
        asm: &mut Asm,
        kind: SseFpArithKind,
        shape: SseFpShape,
        dreg: u32,
        sreg: u32,
        commit: Label,
    ) {
        let wide = shape.is_double();
        let sign = if wide { 63 } else { 31 };
        let full = asm.label();
        let hot = asm.label();
        if kind == SseFpArithKind::Mul {
            // Ignore the sign. Subtracting 0x3000... and checking the
            // next two bits admits biased exponents 96..159 or 768..1279.
            // Even the smallest product stays normal with FTZ enabled.
            let high = if wide { 3 } else { 1 };
            let mask = if wide {
                0x6000_0000_0000_0000
            } else {
                0x6000_0000
            };
            asm.emit(a64::movz(wide, 11, 0x3000, high));
            asm.emit(a64::sub_reg(wide, 13, 9, 11, LSL, 0));
            asm.emit(a64::sub_reg(wide, 16, 10, 11, LSL, 0));
            asm.emit(a64::and_imm(wide, 13, 13, mask).unwrap());
            asm.cbnz_to(wide, 13, full);
            asm.emit(a64::and_imm(wide, 16, 16, mask).unwrap());
            asm.cbnz_to(wide, 16, full);
        } else {
            // Once DE is sticky and DAZ/FTZ are off, ADD/SUB of two
            // magnitudes below 2 cannot add an exception except IXC.
            // Tiny sums are exact multiples of the minimum subnormal.
            let regular = asm.label();
            asm.tbz_to(0, 1, regular);
            asm.tbnz_to(0, 6, regular);
            asm.emit(a64::orr_reg(wide, 11, 9, 10));
            asm.tbz_to(11, sign - 1, hot);
            asm.bind(regular);
            // Add two to the biased exponent, ignoring the sign and
            // wrapping at the exponent width. The masked bits are nonzero
            // for 30..=253 (SS) or 62..=2045 (SD). The sum cannot overflow
            // and any nonzero difference is a multiple of 2^-120 or 2^-1013,
            // above the FTZ replay boundary even after cancellation.
            let (bias, mask) = if wide {
                (0x0020, 0x7c00_0000_0000_0000)
            } else {
                (0x0100, 0x7000_0000)
            };
            asm.emit(a64::movz(wide, 11, bias, if wide { 3 } else { 1 }));
            asm.emit(a64::add_reg(wide, 13, 9, 11, LSL, 0));
            asm.emit(a64::add_reg(wide, 16, 10, 11, LSL, 0));
            asm.emit(a64::and_imm(wide, 13, 13, mask).unwrap());
            asm.cbz_to(wide, 13, full);
            // The left operand is normal, so a +0 right operand is safe.
            asm.cbz_to(wide, 10, hot);
            asm.emit(a64::and_imm(wide, 16, 16, mask).unwrap());
            asm.cbz_to(wide, 16, full);
            // Exact cancellation still needs the full FTZ check.
            asm.emit(a64::eor_reg(wide, 11, 9, 10));
            if kind == SseFpArithKind::Add {
                asm.emit(a64::eor_imm(wide, 11, 11, 1u64 << sign).unwrap());
            }
            asm.cbz_to(wide, 11, full);
        }
        asm.bind(hot);
        asm.emit(Self::fp_arith_word(kind, shape, 2, dreg, sreg));
        asm.emit(a64::orr_imm(false, 0, 0, 1 << 31).unwrap());
        asm.b_to(commit);
        asm.bind(full);
    }

    /// Check an unbounded result before modifying the home. The merged
    /// MXCSR is returned in w13 even if no store was needed.
    fn scalar_result_flags(asm: &mut Asm, wide: bool, bad: Label) {
        // Replay any host exception except IXC before publishing either result.
        asm.emit(a64::and_imm(false, 11, 13, 0xf).unwrap());
        asm.cbnz_to(false, 11, bad);
        let safe = asm.label();
        asm.tbz_to(12, 15, safe);
        // With DAZ and FTZ enabled reject denormals, NaNs (which suppress
        // DE), and exponents 0/1 at the x86 tininess boundary.
        asm.tbnz_to(17, 63, bad);
        asm.tbnz_to(10, if wide { 63 } else { 31 }, bad);
        if wide {
            asm.emit(a64::fmov_x_d(11, 2));
            asm.emit(a64::ubfx(true, 11, 11, 53, 10));
        } else {
            asm.emit(a64::fmov_w_s(11, 2));
            asm.emit(a64::ubfx(false, 11, 11, 24, 7));
        }
        asm.cbz_to(false, 11, bad);
        asm.bind(safe);
        asm.tbnz_to(13, 7, bad);
        Self::commit_fp_sticky(asm);
    }

    // Only the next instruction of this budgeted linear prefix can
    // inherit FPCR/FPSR. It also inherits a resident home proving XMM
    // access, so the only call before arithmetic can be a load miss.
    fn scalar_fp_successor(&self) -> bool {
        let Some((ip, insn, plan)) = self.insns.get(self.k + 1) else {
            return false;
        };
        *ip == self.next_rip
            && plan.role == Role::Straight
            && matches!(
                sse_form(insn),
                Some(SseForm::FpArith { kind, shape, .. }) if Self::scalar_add_mul_sub(kind, shape)
            )
    }

    /// Legacy ADD/SUB/MUL SS/SD. Leave the home untouched until all replay
    /// checks have passed, even when the source aliases the destination.
    fn scalar_fp_arith(
        &mut self,
        kind: SseFpArithKind,
        shape: SseFpShape,
        dst: u8,
        src: Sse3Source,
    ) {
        // Only an immediately preceding scalar success proves the guest
        // controls. A memory operand keeps x14/x15 on a hit and refreshes
        // them after a returning helper. w0 survives a hit and is reloaded on a miss.
        let adjacent = self.scalar_fp_next == Some((self.k, self.rip));
        let forward = self.scalar_fp_successor();
        let preserve = if adjacent {
            LoadPreserve::ScalarFpChain
        } else {
            let exit = self.exit_before();
            self.fp_mxcsr_gate_impl(exit, true);
            LoadPreserve::None
        };
        let (dreg, sreg) = self.fp_load_binary_impl(shape, dst, src, preserve);
        if !adjacent {
            emit_fp_snapshot(&mut self.asm);
        }
        let exit = self.exit_before();
        let wide = shape.is_double();
        let asm = &mut self.asm;
        asm.emit(if wide {
            a64::fmov_x_d(9, dreg)
        } else {
            a64::fmov_w_s(9, dreg)
        });
        // A ScalarFpChain load already provided the raw operand in T1.
        if !adjacent || !matches!(src, Sse3Source::Memory(_)) {
            asm.emit(if wide {
                a64::fmov_x_d(10, sreg)
            } else {
                a64::fmov_w_s(10, sreg)
            });
        }
        let fast = (adjacent && forward).then(|| asm.label());
        if let Some(commit) = fast {
            Self::scalar_range_gate(asm, kind, shape, dreg, sreg, commit);
        }
        if adjacent {
            block_call(asm, 16, &mut self.scalar_inputs[wide as usize], |asm| {
                Self::scalar_operand_flags(asm, wide);
                // Commit older IXC before this operation can raise its own
                // exceptions and force replay. PE is sticky until the chain ends.
                let done = asm.label();
                asm.tbz_to(0, 31, done);
                asm.tbnz_to(12, 5, done);
                asm.emit(a64::mrs_fpsr(13));
                asm.tbz_to(13, 4, done);
                asm.emit(a64::orr_imm(false, 12, 12, 0x20).unwrap());
                asm.emit(a64::str_imm(4, 12, 9, 0));
                asm.bind(done);
            });
        } else {
            Self::scalar_operand_flags(asm, wide);
            let status_ready = asm.label();
            let control_ready = asm.label();
            asm.emit(a64::and_imm(false, 13, 12, 0x6000).unwrap());
            asm.emit(a64::orr_reg(true, 11, 13, 14));
            asm.cbz_to(true, 11, control_ready);
            Self::emit_masked_rounding(asm);
            asm.bind(control_ready);
            asm.emit(a64::and_imm(true, 13, 15, !(1u64 << 27)).unwrap());
            asm.cbz_to(true, 13, status_ready);
            asm.emit(a64::msr_fpsr(31));
            asm.bind(status_ready);
        }
        asm.emit(Self::fp_arith_word(kind, shape, 2, dreg, sreg));
        asm.emit(a64::mrs_fpsr(13));
        if !forward {
            if adjacent {
                // A standalone operation still has this predicate in x11.
                asm.emit(a64::and_imm(false, 11, 12, 0x6000).unwrap());
                asm.emit(a64::orr_reg(true, 11, 11, 14));
            }
            let control_done = asm.label();
            let status_done = asm.label();
            asm.cbz_to(true, 11, control_done);
            asm.emit(a64::msr_fpcr(14));
            asm.bind(control_done);
            asm.emit(a64::eor_reg(true, 11, 13, 15));
            asm.cbz_to(true, 11, status_done);
            asm.emit(a64::msr_fpsr(15));
            asm.bind(status_done);
            Self::scalar_result_flags(asm, wide, exit);
        } else if !adjacent {
            // The first result always needs checking. Keep the common
            // path inline, especially for sequences of just two operations.
            let bad = asm.label();
            let checked = asm.label();
            Self::scalar_result_flags(asm, wide, bad);
            asm.emit(a64::mov_reg(false, 0, 13));
            asm.b_to(checked);
            asm.bind(bad);
            emit_fp_restore(asm);
            asm.b_to(exit);
            asm.bind(checked);
        } else {
            block_call(asm, 16, &mut self.scalar_results[wide as usize], |asm| {
                let bad = asm.label();
                Self::scalar_result_flags(asm, wide, bad);
                // The gate requires nonzero exception masks. Return zero
                // only on replay, with the original host environment restored.
                asm.emit(a64::mov_reg(false, 0, 13));
                asm.emit(a64::ret());
                asm.bind(bad);
                emit_fp_restore(asm);
                asm.emit(a64::mov_reg(false, 0, 31));
            });
            asm.cbz_to(false, 0, exit);
        }
        if let Some(commit) = fast {
            asm.bind(commit);
        }
        asm.emit(if wide {
            a64::ins_d0(dreg, 2)
        } else {
            a64::ins_s0(dreg, 2)
        });
        self.xmm_mark_dirty(dst);
        self.scalar_fp_next = forward.then_some((self.k + 1, self.next_rip));
    }

    /// [`SseForm::FpArith`] of ADD/SUB/MUL/DIV/MIN/MAX (SQRT goes through [`Self::fp_sqrt`]): the
    /// operands, the MXCSR gate and the exact host FP unit mirror of the general step.
    ///
    /// Committed are only operations where the host's IEEE result and exception flags are the
    /// x86 ones and the flags map exactly: MXCSR admitted by the gate, no exception but inexact
    /// (the host status is read and anything else exits), inexact mapped to MXCSR.PE and the
    /// denormal-operand flag (computed here, bit for bit) mapped to MXCSR.DE. MIN/MAX
    /// additionally bail on any NaN operand (the host propagates its own operand, x86 the
    /// second source) and select the second source where the operands compare equal (the host
    /// keeps the sign of its own zero, x86 always the second source). Everything else leaves
    /// before the instruction with the XMM register and MXCSR untouched; the general step
    /// then runs it with its exact semantics.
    fn fp_arith(
        &mut self,
        kind: SseFpArithKind,
        shape: SseFpShape,
        dst: u8,
        src: Sse3Source,
        bounded_packed: bool,
    ) {
        // emit_sse has already checked XMM access or proved it via a resident home.
        if Self::scalar_add_mul_sub(kind, shape) {
            self.fp_env_next = None;
            self.scalar_fp_arith(kind, shape, dst, src);
            return;
        }
        let exit = self.exit_before();
        let previous = self.packed_fp_entry();
        let reuse_admission = bounded_packed && previous.is_some();
        self.fp_env_next = None;
        if !reuse_admission {
            self.fp_mxcsr_gate(exit);
        }
        let next = bounded_packed.then(|| {
            let preserved = !matches!(src, Sse3Source::Register(reg) if reg == dst);
            self.packed_fp_successor(
                preserved.then_some(src),
                (kind != SseFpArithKind::Mul).then_some(dst),
            )
        });
        let (dreg, sreg) = match (src, next) {
            (Sse3Source::Memory(mem), Some(next)) => {
                self.packed_fp_load(dst, &mem, previous, next);
                (Self::xmm_home(dst), 1)
            }
            _ => self.fp_load_binary(shape, dst, src),
        };
        if kind == SseFpArithKind::Div {
            self.fp_div_normal_gate(shape, dreg, sreg, exit);
        }
        if !bounded_packed {
            self.fp_preserve_home(dst);
        }
        // Memory hits keep x14/x15. Returning helpers refresh both registers.
        if !reuse_admission {
            emit_fp_snapshot(&mut self.asm);
        }
        let bounded_done = if let Some(next) = next {
            let slow = self.asm.label();
            let done = self.asm.label();
            let reuse = previous.is_some_and(|prior| prior.sse_source == Some(sreg));
            let reuse_cutoff = previous.is_some_and(|prior| prior.reuse_add_sub);
            let memory_pair = previous.is_some_and(|prior| prior.m128_add_sub_pair);
            let hit = (memory_pair || (reuse && reuse_cutoff)).then(|| self.asm.label());
            if let Some(hit) = hit {
                if memory_pair {
                    Self::packed_m128_hit(&mut self.asm, hit);
                } else {
                    self.asm.tbnz_to(13, 63, hit);
                }
            }
            self.packed_fp_bounds(dreg, sreg, reuse);
            let carry = previous.is_some_and(|prior| prior.carry);
            let add_sub = kind != SseFpArithKind::Mul;
            let reenter = self.bounded_fp_env(slow, carry, add_sub);
            let outside = if carry { self.asm.label() } else { slow };
            let retry = if memory_pair || next.m128_add_sub_pair {
                Self::packed_m128_range_gate(
                    &mut self.asm,
                    outside,
                    reuse_cutoff,
                    next.m128_add_sub_pair,
                );
                None
            } else {
                self.packed_fp_range_gate(kind, outside, reuse_cutoff)
            };
            if next.reuse_add_sub && next.sse_source.is_some() {
                // The common gate leaves x13 = max(y, -y) - 0xfe000000.
                // A successful retry leaves x13 nonnegative.
                Self::packed_run_bound(&mut self.asm, 13);
            }
            if let Some(hit) = hit {
                self.asm.bind(hit);
            }
            self.asm
                .emit(Self::fp_arith_word(kind, shape, dreg, dreg, sreg));
            self.finish_bounded_fp(done, next);
            if let Some((fresh, ready)) = reenter {
                self.readmit_packed(fresh, ready, add_sub);
                self.asm.b_to(slow);
            }
            if let Some((check, ready)) = retry {
                // Sticky DE removes the lower bound. The upper bound still
                // applies to every lane, including when MXCSR was forwarded.
                self.asm.bind(check);
                // w11 still holds 0xfe000000, x13 the excess over that cutoff.
                Self::packed_add_sub_upper_bound(&mut self.asm);
                self.asm.tbz_to(10, 63, outside);
                self.asm.tbnz_to(12, 1, ready);
                // max(y) is below the cutoff, so the excess came from -y.
                // Only a nonzero subnormal has -y > 0xff000000, i.e.
                // excess > 0x01000000. The minimum normal needs no DE.
                // Preserve the cutoff in w11 for the next operation.
                self.asm.emit(a64::movz(false, 10, 0x0100, 1));
                self.asm.emit(a64::sub_reg(true, 13, 10, 13, LSL, 0));
                // Do not fall through to the fresh entry and lose IXC.
                self.asm.tbz_to(13, 63, ready);
                self.asm.b_to(outside);
            }
            self.enter_full_fp(outside, slow);
            self.fp_preserve_home(dst);
            self.packed_fp_slow_env();
            Some(done)
        } else {
            self.asm.emit(a64::msr_fpsr(31));
            self.fp_operand_flags(shape, dreg, true);
            self.fp_operand_flags(shape, sreg, false);
            self.fp_reduce_flags(shape);
            self.asm.emit(a64::msr_fpsr(31));
            self.fp_set_rounding();
            None
        };
        let scalar = matches!(shape, SseFpShape::Scalar32 | SseFpShape::Scalar64);
        if matches!(kind, SseFpArithKind::Min | SseFpArithKind::Max) {
            // The equal-operand select (x86 MIN/MAX take the second source where the operands
            // compare equal, the host its own signed zero): v3 the equality mask, v2 the host
            // result, then `(v3 & src) | (~v3 & v2)`.
            let asm = &mut self.asm;
            let (eq, op) = match (kind, shape) {
                (SseFpArithKind::Min, SseFpShape::Packed32) => {
                    (a64::fcmeq4s(3, dreg, sreg), a64::fmin4s(2, dreg, sreg))
                }
                (SseFpArithKind::Min, SseFpShape::Packed64) => {
                    (a64::fcmeq2d(3, dreg, sreg), a64::fmin2d(2, dreg, sreg))
                }
                (SseFpArithKind::Min, SseFpShape::Scalar32) => {
                    (a64::fcmeq_s(3, dreg, sreg), a64::fmin_s(2, dreg, sreg))
                }
                (SseFpArithKind::Min, SseFpShape::Scalar64) => {
                    (a64::fcmeq_d(3, dreg, sreg), a64::fmin_d(2, dreg, sreg))
                }
                (SseFpArithKind::Max, SseFpShape::Packed32) => {
                    (a64::fcmeq4s(3, dreg, sreg), a64::fmax4s(2, dreg, sreg))
                }
                (SseFpArithKind::Max, SseFpShape::Packed64) => {
                    (a64::fcmeq2d(3, dreg, sreg), a64::fmax2d(2, dreg, sreg))
                }
                (SseFpArithKind::Max, SseFpShape::Scalar32) => {
                    (a64::fcmeq_s(3, dreg, sreg), a64::fmax_s(2, dreg, sreg))
                }
                _ => (a64::fcmeq_d(3, dreg, sreg), a64::fmax_d(2, dreg, sreg)),
            };
            asm.emit(eq);
            asm.emit(op);
            asm.emit(a64::vand(4, 3, sreg));
            if scalar {
                asm.emit(a64::vbic(2, 2, 3));
                asm.emit(a64::vorr(2, 2, 4));
                if matches!(shape, SseFpShape::Scalar32) {
                    asm.emit(a64::ins_s0(dreg, 2));
                } else {
                    asm.emit(a64::ins_d0(dreg, 2));
                }
            } else {
                asm.emit(a64::vbic(dreg, 2, 3));
                asm.emit(a64::vorr(dreg, dreg, 4));
            }
        } else {
            if scalar {
                self.asm
                    .emit(Self::fp_arith_word(kind, shape, 2, dreg, sreg));
                if matches!(shape, SseFpShape::Scalar32) {
                    self.asm.emit(a64::ins_s0(dreg, 2));
                } else {
                    self.asm.emit(a64::ins_d0(dreg, 2));
                }
            } else {
                self.asm
                    .emit(Self::fp_arith_word(kind, shape, dreg, dreg, sreg));
            }
        }
        let nan_bail = matches!(
            kind,
            SseFpArithKind::Min | SseFpArithKind::Max | SseFpArithKind::Div
        );
        if let Some(done) = bounded_done {
            self.finish_packed_slow(dst, done);
        } else {
            self.fp_finish(dst, nan_bail, false, true);
        }
    }

    fn fp_arith_src1(
        &mut self,
        kind: SseFpArithKind,
        shape: SseFpShape,
        dst: u8,
        src1: u8,
        src: Sse3Source,
    ) {
        self.xmm_gate();
        let exit = self.exit_before();
        self.fp_mxcsr_gate(exit);
        let (dreg, freg, sreg) = self.fp_load_binary_src1(shape, dst, src1, src);
        self.fp_preserve_home(dst);
        // FPCR and FPSR are the thread's: saved for the one operation, which runs with the guest
        // rounding and a cleared status, and restored before any exit or the commit.
        self.asm.emit(a64::mrs_fpcr(14));
        self.asm.emit(a64::mrs_fpsr(15));
        self.asm.emit(a64::msr_fpsr(31));
        // The pre-computation flags: v4 the denormal elements of the two operands, v5 the NaN
        // ones (which suppress the denormal flag of their lane). FCMEQ may have raised invalid on
        // a signaling NaN: that case exits on the operation's own flags, and the status starts
        // clean here.
        self.fp_operand_flags(shape, freg, true);
        self.fp_operand_flags(shape, sreg, false);
        self.fp_reduce_flags(shape);
        self.asm.emit(a64::msr_fpsr(31));
        self.fp_set_rounding();
        let scalar = matches!(shape, SseFpShape::Scalar32 | SseFpShape::Scalar64);
        if matches!(kind, SseFpArithKind::Min | SseFpArithKind::Max) {
            // The equal-operand select (x86 MIN/MAX take the second source where the operands
            // compare equal, the host its own signed zero): v3 the equality mask, v2 the host
            // result, then `(v3 & src) | (~v3 & v2)`.
            let asm = &mut self.asm;
            let (eq, op) = match (kind, shape) {
                (SseFpArithKind::Min, SseFpShape::Packed32) => {
                    (a64::fcmeq4s(3, freg, sreg), a64::fmin4s(2, freg, sreg))
                }
                (SseFpArithKind::Min, SseFpShape::Packed64) => {
                    (a64::fcmeq2d(3, freg, sreg), a64::fmin2d(2, freg, sreg))
                }
                (SseFpArithKind::Min, SseFpShape::Scalar32) => {
                    (a64::fcmeq_s(3, freg, sreg), a64::fmin_s(2, freg, sreg))
                }
                (SseFpArithKind::Min, SseFpShape::Scalar64) => {
                    (a64::fcmeq_d(3, freg, sreg), a64::fmin_d(2, freg, sreg))
                }
                (SseFpArithKind::Max, SseFpShape::Packed32) => {
                    (a64::fcmeq4s(3, freg, sreg), a64::fmax4s(2, freg, sreg))
                }
                (SseFpArithKind::Max, SseFpShape::Packed64) => {
                    (a64::fcmeq2d(3, freg, sreg), a64::fmax2d(2, freg, sreg))
                }
                (SseFpArithKind::Max, SseFpShape::Scalar32) => {
                    (a64::fcmeq_s(3, freg, sreg), a64::fmax_s(2, freg, sreg))
                }
                _ => (a64::fcmeq_d(3, freg, sreg), a64::fmax_d(2, freg, sreg)),
            };
            asm.emit(eq);
            asm.emit(op);
            asm.emit(a64::vand(4, 3, sreg));
            if scalar {
                asm.emit(a64::vbic(2, 2, 3));
                asm.emit(a64::vorr(2, 2, 4));
                if dreg != freg {
                    asm.emit(a64::vorr(dreg, freg, freg));
                }
                if matches!(shape, SseFpShape::Scalar32) {
                    asm.emit(a64::ins_s0(dreg, 2));
                } else {
                    asm.emit(a64::ins_d0(dreg, 2));
                }
            } else {
                asm.emit(a64::vbic(dreg, 2, 3));
                asm.emit(a64::vorr(dreg, dreg, 4));
            }
        } else {
            if scalar {
                self.asm
                    .emit(Self::fp_arith_word(kind, shape, 2, freg, sreg));
                // VEX scalar: lanes above element 0 come from src1 (freg), not dst.
                // The copy comes after the operation: dst may alias the source.
                if dreg != freg {
                    self.asm.emit(a64::vorr(dreg, freg, freg));
                }
                if matches!(shape, SseFpShape::Scalar32) {
                    self.asm.emit(a64::ins_s0(dreg, 2));
                } else {
                    self.asm.emit(a64::ins_d0(dreg, 2));
                }
            } else {
                self.asm
                    .emit(Self::fp_arith_word(kind, shape, dreg, freg, sreg));
            }
        }
        let nan_bail = matches!(kind, SseFpArithKind::Min | SseFpArithKind::Max);
        self.fp_finish(dst, nan_bail, false, true);
    }

    /// TURBO_NEON_DIRECT N2: one fused word for the 128-bit FMA template: the scalar
    /// spellings go to v2 (the caller inserts element 0 into the destination home, whose
    /// upper elements the x86 scalar form preserves), the packed ones name `rd` directly.
    /// The FN spellings negate the first multiplicand into v3 first (packed only; the
    /// scalar forms have direct FN encodings).
    fn fp_fma_word(
        asm: &mut Asm,
        kind: od_isa::long_decode::FmaKind,
        shape: SseFpShape,
        rd: u32,
        a: u32,
        b: u32,
        c: u32,
    ) {
        use od_isa::long_decode::FmaKind as FK;
        let neg = matches!(kind, FK::Fnmadd | FK::Fnmsub);
        // Packed vector FMA accumulates into Rd itself: seed Rd with the addend first —
        // but a multiplicand may itself live in Rd (Form132's a, Form213's b), so aliased
        // multiplicands are copied to scratch (v2/v4; the flag accumulators are already
        // reduced into x17/x10 by now) before the seed copy overwrites Rd.
        let (a, b) = if shape.is_packed() {
            // Aliased multiplicands copy to v4/v5 (free after the flag reduction; the
            // 256-bit template's high operands live in v0/v1|v2/v6 and its result in v6).
            let a = if a == rd {
                asm.emit(a64::vorr(4, a, a));
                4
            } else {
                a
            };
            let b = if b == rd {
                asm.emit(a64::vorr(5, b, b));
                5
            } else {
                b
            };
            (a, b)
        } else {
            (a, b)
        };
        let a_src = if neg && shape.is_packed() {
            asm.emit(match shape {
                SseFpShape::Packed32 => a64::fneg4s(3, a),
                _ => a64::fneg2d(3, a),
            });
            3
        } else {
            a
        };
        // Packed vector FMA always accumulates into Rd itself — seed Rd with the addend
        // (negated for the SUB spellings, whose FMLS form would compute acc-a*b instead
        // of a*b-acc), then FMLA. The scalar spellings below have direct encodings.
        if shape.is_packed() {
            if matches!(kind, FK::Fmsub | FK::Fnmsub) {
                asm.emit(match shape {
                    SseFpShape::Packed32 => a64::fneg4s(rd, c),
                    _ => a64::fneg2d(rd, c),
                });
            } else if rd != c {
                asm.emit(a64::vorr(rd, c, c));
            }
        }
        asm.emit(match (kind, shape) {
            (FK::Fmadd, SseFpShape::Packed32) => a64::fmla4s(rd, a_src, b),
            (FK::Fmadd, SseFpShape::Packed64) => a64::fmla2d(rd, a_src, b),
            (FK::Fmsub, SseFpShape::Packed32) => a64::fmla4s(rd, a_src, b),
            (FK::Fmsub, SseFpShape::Packed64) => a64::fmla2d(rd, a_src, b),
            (FK::Fnmadd, SseFpShape::Packed32) => a64::fmla4s(rd, a_src, b),
            (FK::Fnmadd, SseFpShape::Packed64) => a64::fmla2d(rd, a_src, b),
            (FK::Fnmsub, SseFpShape::Packed32) => a64::fmla4s(rd, a_src, b),
            (FK::Fnmsub, SseFpShape::Packed64) => a64::fmla2d(rd, a_src, b),
            // ARM scalar spellings negate around the accumulator: FMSUB = Ra−Rn*Rm,
            // FNMADD = −(Ra+Rn*Rm), FNMSUB = −(Ra−Rn*Rm) (verified on hardware), so the
            // x86 SUB spellings map permuted: Fmsub->FNMSUB, Fnmadd->FMSUB, Fnmsub->FNMADD
            // (all with Ra = the addend c).
            (FK::Fmadd, SseFpShape::Scalar32) => a64::fmadd_s(rd, a, b, c),
            (FK::Fmadd, SseFpShape::Scalar64) => a64::fmadd_d(rd, a, b, c),
            (FK::Fmsub, SseFpShape::Scalar32) => a64::fnmsub_s(rd, a, b, c),
            (FK::Fmsub, SseFpShape::Scalar64) => a64::fnmsub_d(rd, a, b, c),
            (FK::Fnmadd, SseFpShape::Scalar32) => a64::fmsub_s(rd, a, b, c),
            (FK::Fnmadd, SseFpShape::Scalar64) => a64::fmsub_d(rd, a, b, c),
            (FK::Fnmsub, SseFpShape::Scalar32) => a64::fnmadd_s(rd, a, b, c),
            _ => a64::fnmadd_d(rd, a, b, c),
        });
    }

    /// TURBO_NEON_DIRECT N2: the 128-bit FMA3 template (packed in-place into the
    /// destination home, scalar through v2 with the destination's upper elements kept).
    /// A NaN in any lane bails to the general step (payload priority is not trusted).
    fn fp_fma(
        &mut self,
        kind: od_isa::long_decode::FmaKind,
        form: od_isa::long_decode::FmaForm,
        shape: SseFpShape,
        dst: u8,
        src1: u8,
        src: Sse3Source,
    ) {
        self.xmm_gate();
        let exit = self.exit_before();
        self.fp_mxcsr_gate(exit);
        let (dreg, freg, sreg) = self.fp_load_binary_src1(shape, dst, src1, src);
        self.fp_preserve_home(dst);
        self.asm.emit(a64::mrs_fpcr(14));
        self.asm.emit(a64::mrs_fpsr(15));
        self.asm.emit(a64::msr_fpsr(31));
        self.fp_operand_flags(shape, dreg, true);
        self.fp_operand_flags(shape, freg, false);
        self.fp_operand_flags(shape, sreg, false);
        self.fp_reduce_flags(shape);
        self.asm.emit(a64::msr_fpsr(31));
        self.fp_set_rounding();
        let (a, b, c) = match form {
            od_isa::long_decode::FmaForm::Form132 => (dreg, sreg, freg),
            od_isa::long_decode::FmaForm::Form213 => (freg, dreg, sreg),
            od_isa::long_decode::FmaForm::Form231 => (freg, sreg, dreg),
        };
        let scalar = matches!(shape, SseFpShape::Scalar32 | SseFpShape::Scalar64);
        if scalar {
            Self::fp_fma_word(&mut self.asm, kind, shape, 2, a, b, c);
            if matches!(shape, SseFpShape::Scalar32) {
                self.asm.emit(a64::ins_s0(dreg, 2));
            } else {
                self.asm.emit(a64::ins_d0(dreg, 2));
            }
        } else {
            Self::fp_fma_word(&mut self.asm, kind, shape, dreg, a, b, c);
        }
        self.fp_finish(dst, true, false, true);
    }

    /// TURBO_NEON_DIRECT N2b: the 128-bit FMA4 template: like `fp_fma` but the
    /// destination is a pure output (seeded from the addend operand by
    /// `fp_fma_word`); scalar upper bits are zero.
    /// A NaN in any lane bails to the general step (payload priority not trusted).
    #[allow(clippy::too_many_arguments)]
    fn fp_fma4(
        &mut self,
        kind: od_isa::long_decode::FmaKind,
        shape: SseFpShape,
        dst: u8,
        src1: u8,
        src: Sse3Source,
        imm_reg: u8,
        imm_is_src2: bool,
    ) {
        self.xmm_gate();
        let exit = self.exit_before();
        self.fp_mxcsr_gate(exit);
        // Scalar memory operands read only their element.
        let (dreg, freg, sreg) = self.fp_load_binary_src1(shape, dst, src1, src);
        self.xmm_ensure(imm_reg);
        let ireg = Self::xmm_home(imm_reg);
        let (src2reg, src3reg) = if imm_is_src2 {
            (ireg, sreg)
        } else {
            (sreg, ireg)
        };
        self.fp_preserve_home(dst);
        self.asm.emit(a64::mrs_fpcr(14));
        self.asm.emit(a64::mrs_fpsr(15));
        self.asm.emit(a64::msr_fpsr(31));
        self.fp_operand_flags(shape, freg, true);
        self.fp_operand_flags(shape, src2reg, false);
        self.fp_operand_flags(shape, src3reg, false);
        self.fp_reduce_flags(shape);
        self.asm.emit(a64::msr_fpsr(31));
        self.fp_set_rounding();
        let scalar = matches!(shape, SseFpShape::Scalar32 | SseFpShape::Scalar64);
        if scalar {
            Self::fp_fma_word(&mut self.asm, kind, shape, 2, freg, src2reg, src3reg);
            // Scalar FMA4 clears the remaining XMM elements.
            self.asm.emit(a64::fmov_d_x(dreg, 31));
            if matches!(shape, SseFpShape::Scalar32) {
                self.asm.emit(a64::ins_s0(dreg, 2));
            } else {
                self.asm.emit(a64::ins_d0(dreg, 2));
            }
        } else {
            Self::fp_fma_word(&mut self.asm, kind, shape, dreg, freg, src2reg, src3reg);
        }
        self.fp_finish(dst, true, false, true);
    }

    /// For y = bits << 1, max(y) bounds the largest magnitude and max(-y)
    /// bounds the smallest nonzero magnitude. Both signs of zero give zero.
    /// Keep a partial reduction only for unchanged factors of the next FMA.
    /// v4/v5 survive the fast and full paths, including an MXCSR update. An
    /// exception leaves the block, and the accumulator is never cached.
    fn fma_input_bounds(&mut self, dst: u8, src1: u8, src2: u8) {
        let factors = (1u16 << src1) | (1u16 << src2);
        let cached = self
            .fma_range_next
            .take()
            .filter(|&(k, mask)| k == self.k && mask & factors == mask)
            .map_or(0, |(_, mask)| mask);
        let next = match self
            .insns
            .get(self.k + 1)
            .map(|(_, insn, _)| &insn.operation)
        {
            Some(Operation::Fma {
                src1: a,
                source: Sse3Source::Register(b),
                ..
            }) => (1u16 << a) | (1u16 << b),
            _ => 0,
        };
        // A cached pair cannot be split. Stop carrying it if either input changes.
        let unchanged = factors & next & !(1 << dst);
        let shared = if cached != 0 { cached } else { unchanged };
        if shared != 0 && shared & unchanged == shared {
            self.fma_range_next = Some((self.k + 1, shared));
        }

        let asm = &mut self.asm;
        asm.emit(a64::veor(7, 7, 7));
        // v4/v5 hold the shared reduction on both successful paths. Fold the
        // remaining operands into v2/v3, using v0 until the last load.
        let mut bounds = (cached != 0).then_some(4);
        let mut fold = |input, out| {
            if let Some(prev) = bounds {
                asm.emit(a64::shl4s(0, input, 1));
                asm.emit(a64::vec3(a64::VecOp::Umax, 2, out, prev, 0));
                asm.emit(a64::vec3(a64::VecOp::Sub, 2, 0, 7, 0));
                asm.emit(a64::vec3(a64::VecOp::Umax, 2, out + 1, prev + 1, 0));
            } else {
                asm.emit(a64::shl4s(out, input, 1));
                asm.emit(a64::vec3(a64::VecOp::Sub, 2, out + 1, 7, out));
            }
            bounds = Some(out);
        };
        for (mask, out) in [(shared & !cached, 4), (factors & !shared, 2)] {
            for (reg, hi) in [(src1, 1), (src2, 6)] {
                if mask & (1 << reg) != 0 {
                    fold(Self::xmm_home(reg), out);
                    fold(hi, out);
                }
            }
        }
        fold(Self::xmm_home(dst), 2);
        // Only v7 is free once v0 holds the upper accumulator. Negating before
        // shifting gives the same wrapping -y and consumes the last use of zero.
        asm.emit(a64::ldr_q(0, 16, 16 * u32::from(dst)));
        asm.emit(a64::vec3(a64::VecOp::Sub, 2, 7, 7, 0));
        asm.emit(a64::shl4s(7, 7, 1));
        asm.emit(a64::vec3(a64::VecOp::Umax, 2, 3, 3, 7));
        asm.emit(a64::shl4s(7, 0, 1));
        asm.emit(a64::vec3(a64::VecOp::Umax, 2, 2, 2, 7));
        asm.emit(a64::umaxv4s(2, 2));
        asm.emit(a64::fmov_w_s(10, 2));
        asm.emit(a64::umaxv4s(3, 3));
        asm.emit(a64::fmov_w_s(17, 3));
    }

    /// Bounded VFMADD231PS register form with shared classification for fast and fallback paths.
    fn vex_fmadd231ps256(&mut self, dst: u8, src1: u8, r: u8) {
        let exit = self.exit_before();
        self.vex_gate();
        let previous = self.packed_fp_entry();
        let reuse = previous.is_some();
        let carry = previous.is_some_and(|next| next.carry);
        if !reuse {
            self.fp_mxcsr_gate(exit);
        }
        self.xmm_ensure(dst);
        self.xmm_ensure(src1);
        self.xmm_ensure(r);
        let dreg = Self::xmm_home(dst);
        let freg = Self::xmm_home(src1);
        let sreg = Self::xmm_home(r);
        self.asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_YMM_HI));
        self.asm.emit(a64::ldr_q(1, 16, 16 * u32::from(src1)));
        self.asm.emit(a64::ldr_q(6, 16, 16 * u32::from(r)));
        if !reuse {
            emit_fp_snapshot(&mut self.asm);
        }
        self.fma_input_bounds(dst, src1, r);
        let slow = self.asm.label();
        let done = self.asm.label();
        // Reject out-of-range operands before configuring rounding. On
        // a fresh miss the full path reloads MXCSR as well as its pointer.
        let outside = if carry { self.asm.label() } else { slow };
        // This interval is exactly zero or biased exponent 96..=158 for every
        // lane: max(y) < 159 << 24 and max(-y) <= (256 - 96) << 24.
        self.asm.emit(a64::movz(false, 11, 159 << 8, 1));
        self.asm.emit(a64::sub_reg(true, 13, 10, 11, LSL, 0));
        self.asm.tbz_to(13, 63, outside);
        self.asm.emit(a64::movz(false, 11, 160 << 8, 1));
        self.asm.emit(a64::sub_reg(true, 13, 11, 17, LSL, 0));
        self.asm.tbnz_to(13, 63, outside);
        let reenter = self.bounded_fp_env(slow, carry, false);
        // Each nonzero input is a multiple of 2^-54 with magnitude below 2^32.
        // Their exact fused result is a multiple of 2^-108 and has magnitude below
        // 2^65, so cancellation cannot underflow. Only inexact may be raised.
        self.asm.emit(a64::fmla4s(0, 1, 6));
        self.asm.emit(a64::fmla4s(dreg, freg, sreg));
        self.finish_bounded_fp(done, self.packed_fp_successor(None, None));
        if let Some((fresh, ready)) = reenter {
            self.readmit_packed(fresh, ready, false);
        }
        self.enter_full_fp(outside, slow);
        // Reject NaNs before touching the destination. A negative x13
        // survives host restore on replay. Otherwise packed_fp_status
        // writes w13, clearing the sign, and x17 carries DE in bit 63.
        block_call(&mut self.asm, 0, &mut self.fma_inputs, |asm| {
            Self::packed_commit_pending(asm, true);
            let nan = asm.label();
            asm.emit(a64::movz(false, 11, 0xff00, 1));
            asm.emit(a64::sub_reg(true, 13, 11, 10, LSL, 0));
            asm.tbnz_to(13, 63, nan);
            asm.emit(a64::sub_reg(true, 17, 11, 17, LSL, 0));
            Self::packed_fp_status(asm);
            asm.emit(a64::ret());
            asm.bind(nan);
            emit_fp_restore(asm);
        });
        let ok = self.asm.label();
        self.asm.tbz_to(13, 63, ok);
        self.asm.b_to(exit);
        self.asm.bind(ok);
        self.fp_preserve_home(dst);
        self.asm.emit(a64::fmla4s(0, 1, 6));
        self.asm.emit(a64::fmla4s(dreg, freg, sreg));
        // As in fp_finish256 the high half is committed only on success.
        // Preserve x14 as well as x15 for the next packed operation.
        self.finish_packed_slow(dst, done);
        // Neither successful path clobbers the YMM base in x16. All three
        // XMM homes are already resident before fp_preserve_home runs.
        self.asm.emit(a64::str_q(0, 16, 16 * u32::from(dst)));
    }

    /// TURBO_NEON_DIRECT N2: the 256-bit FMA3 template (packed only), mirroring
    /// `vex_arith256`: low lane in the home file, high lane roles in v0 (dst hi),
    /// v1 (src1 hi) and v2/v6 (rm hi, register/memory); one preserve/finish pair.
    fn vex_fma256(
        &mut self,
        kind: od_isa::long_decode::FmaKind,
        form: od_isa::long_decode::FmaForm,
        shape: SseFpShape,
        dst: u8,
        src1: u8,
        src: Sse3Source,
    ) {
        self.xmm_gate();
        let exit = self.exit_before();
        self.fp_mxcsr_gate(exit);
        let (dreg, freg, sreg) = match src {
            Sse3Source::Register(_) => self.fp_load_binary_src1(shape, dst, src1, src),
            Sse3Source::Memory(mem) => {
                self.address(&mem, false);
                let exit = self.exit_before();
                self.asm.emit(a64::and_imm(true, 15, ADDR, 0x1f).unwrap());
                self.asm.cbnz_to(true, 15, exit);
                self.m128_source(&mem);
                self.asm.emit(a64::ldr_q(1, 13, 0));
                if self.memory_order == super::MemoryOrder::Tso {
                    self.asm.emit(0xD503_39BF); // DMB ISHLD
                }
                self.asm.emit(a64::ldr_q(6, 13, 16));
                if self.memory_order == super::MemoryOrder::Tso {
                    self.asm.emit(0xD503_39BF); // DMB ISHLD
                }
                self.xmm_ensure(src1);
                self.xmm_ensure(dst);
                (Self::xmm_home(dst), Self::xmm_home(src1), 1)
            }
        };
        // High-lane operand flags run through v0 (like `vex_arith256`): v2/v3 are the
        // flag temps and v4/v5 the packed accumulators, so live hi operands sit in
        // v0 (dst hi), v1 (src1 hi, register rm) or v2 (src1 hi, memory rm — v1 then
        // holds rm low), and v6 (rm hi). The hi lane computes first into v0 and moves
        // to v6, freeing the alias-copy scratches v4/v5 for the low lane.
        let hi_rm = 6;
        let hi_src1 = if matches!(src, Sse3Source::Memory(_)) {
            2
        } else {
            1
        };
        self.fp_preserve_home(dst);
        self.asm.emit(a64::mrs_fpcr(14));
        self.asm.emit(a64::mrs_fpsr(15));
        self.asm.emit(a64::msr_fpsr(31));
        self.fp_operand_flags(shape, dreg, true);
        self.fp_operand_flags(shape, freg, false);
        self.fp_operand_flags(shape, sreg, false);
        self.vex_load_hi(0, src1);
        self.fp_operand_flags(shape, 0, false);
        if let Sse3Source::Register(r) = src {
            self.vex_load_hi(hi_rm, r);
        }
        self.fp_operand_flags(shape, hi_rm, false);
        self.vex_load_hi(0, dst);
        self.fp_operand_flags(shape, 0, false);
        self.vex_load_hi(hi_src1, src1);
        self.fp_reduce_flags(shape);
        self.asm.emit(a64::msr_fpsr(31));
        self.fp_set_rounding();
        let (a_hi, b_hi, c_hi) = match form {
            od_isa::long_decode::FmaForm::Form132 => (0, hi_rm, hi_src1),
            od_isa::long_decode::FmaForm::Form213 => (hi_src1, 0, hi_rm),
            od_isa::long_decode::FmaForm::Form231 => (hi_src1, hi_rm, 0),
        };
        Self::fp_fma_word(&mut self.asm, kind, shape, 0, a_hi, b_hi, c_hi);
        self.asm.emit(a64::vorr(hi_rm, 0, 0));
        let (a_lo, b_lo, c_lo) = match form {
            od_isa::long_decode::FmaForm::Form132 => (dreg, sreg, freg),
            od_isa::long_decode::FmaForm::Form213 => (freg, dreg, sreg),
            od_isa::long_decode::FmaForm::Form231 => (freg, sreg, dreg),
        };
        Self::fp_fma_word(&mut self.asm, kind, shape, dreg, a_lo, b_lo, c_lo);
        self.fp_finish256(dst, true);
        self.vex_store_hi(hi_rm, dst);
    }

    /// TURBO_NEON_DIRECT N6: PCLMULQDQ via one `PMULL.1Q` on the selected qwords
    /// (EXT brings a high qword to the low lane PMULL reads; no flags, no FP state).
    fn pclmul(&mut self, dst: u8, src: Sse3Source, immediate: u8) {
        self.xmm_gate();
        let (dreg, sreg) = self.fp_load_binary(SseFpShape::Packed32, dst, src);
        let asm = &mut self.asm;
        let a_reg = if immediate & 1 != 0 {
            asm.emit(a64::ext16b(2, dreg, dreg, 8));
            2
        } else {
            dreg
        };
        let b_reg = if immediate & 16 != 0 {
            asm.emit(a64::ext16b(3, sreg, sreg, 8));
            3
        } else {
            sreg
        };
        asm.emit(a64::pmull1q(dreg, a_reg, b_reg));
        self.xmm_mark_dirty(dst);
    }

    /// TURBO_NEON_DIRECT N4: one AES lane in place: `state_reg` holds the state and is
    /// overwritten with the round result; `key_reg` is the round key; `zero_reg` is a
    /// zeroed scratch (ARM AESE/AESD carry no MixColumns stage, so the Enc/Dec forms
    /// run them with a zero key and add the MC/IMC stage explicitly).
    fn aes_lane_words(
        asm: &mut Asm,
        kind: od_isa::long_decode::AesKind,
        state_reg: u32,
        key_reg: u32,
        zero_reg: u32,
    ) {
        use od_isa::long_decode::AesKind as AK;
        match kind {
            AK::Enc => {
                asm.emit(a64::aese(state_reg, zero_reg));
                asm.emit(a64::aesmc(state_reg, state_reg));
                asm.emit(a64::veor(state_reg, state_reg, key_reg));
            }
            AK::Enclast => {
                asm.emit(a64::aese(state_reg, zero_reg));
                asm.emit(a64::veor(state_reg, state_reg, key_reg));
            }
            AK::Dec => {
                asm.emit(a64::aesd(state_reg, zero_reg));
                asm.emit(a64::aesimc(state_reg, state_reg));
                asm.emit(a64::veor(state_reg, state_reg, key_reg));
            }
            AK::Declast => {
                asm.emit(a64::aesd(state_reg, zero_reg));
                asm.emit(a64::veor(state_reg, state_reg, key_reg));
            }
            AK::Imc => unreachable!("IMC is emitted directly by aes(), not via lanes"),
            AK::Keygenassist => unreachable!("KEYGENASSIST is not admitted"),
        }
    }

    /// TURBO_NEON_DIRECT N4: the AES template (128-bit lanes in the home file;
    /// 256-bit VAES lanes mirror `vex_arith256`'s load pattern without FP flags).
    fn aes(
        &mut self,
        kind: od_isa::long_decode::AesKind,
        bits: u32,
        dst: u8,
        src1: Option<u8>,
        src: Sse3Source,
        _immediate: u8,
    ) {
        use od_isa::long_decode::AesKind as AK;
        self.xmm_gate();
        if bits == 256 {
            // VAES Enc-family only (IMC/KEYGENASSIST are 128-bit by decode).
            let state_reg = src1.expect("VAES state operand");
            let (dreg, freg, sreg) = match src {
                Sse3Source::Register(_) => {
                    self.fp_load_binary_src1(SseFpShape::Packed32, dst, state_reg, src)
                }
                Sse3Source::Memory(mem) => {
                    self.address(&mem, false);
                    let exit = self.exit_before();
                    self.asm.emit(a64::and_imm(true, 15, ADDR, 0x1f).unwrap());
                    self.asm.cbnz_to(true, 15, exit);
                    self.m128_source(&mem);
                    self.asm.emit(a64::ldr_q(1, 13, 0));
                    if self.memory_order == super::MemoryOrder::Tso {
                        self.asm.emit(0xD503_39BF); // DMB ISHLD
                    }
                    self.asm.emit(a64::ldr_q(6, 13, 16));
                    if self.memory_order == super::MemoryOrder::Tso {
                        self.asm.emit(0xD503_39BF); // DMB ISHLD
                    }
                    self.xmm_ensure(state_reg);
                    self.xmm_ensure(dst);
                    (Self::xmm_home(dst), Self::xmm_home(state_reg), 1)
                }
            };
            let hi_key = if matches!(src, Sse3Source::Memory(_)) {
                6
            } else {
                1
            };
            self.vex_load_hi(0, state_reg);
            if let Sse3Source::Register(r) = src {
                self.vex_load_hi(hi_key, r);
            }
            self.asm.emit(a64::veor(2, 2, 2));
            Self::aes_lane_words(&mut self.asm, kind, 0, hi_key, 2);
            // The key is read last (the final XOR): when it lives in the destination
            // home (rm == dst), copy it aside before the state copy overwrites dst.
            let key_lo = if sreg == dreg {
                self.asm.emit(a64::vorr(3, sreg, sreg));
                3
            } else {
                sreg
            };
            if dreg != freg {
                self.asm.emit(a64::vorr(dreg, freg, freg));
            }
            Self::aes_lane_words(&mut self.asm, kind, dreg, key_lo, 2);
            self.vex_store_hi(0, dst);
            self.xmm_mark_dirty(dst);
            return;
        }
        let (dreg, sreg) = match (kind, src1) {
            (AK::Imc, _) => self.fp_load_binary(SseFpShape::Packed32, dst, src),
            (_, None) => {
                let (d, s) = self.fp_load_binary(SseFpShape::Packed32, dst, src);
                // The key is read last (the final XOR) but the state round overwrites
                // dreg in place: an aliased key (rm == dst) copies aside first.
                let s = if s == d {
                    self.asm.emit(a64::vorr(3, s, s));
                    3
                } else {
                    s
                };
                (d, s)
            }
            (_, Some(state_reg)) => {
                let (d, f, s) = self.fp_load_binary_src1(SseFpShape::Packed32, dst, state_reg, src);
                // Preserve an aliased key (rm == dst) before the state copy (see the
                // 256-bit path).
                let s = if s == d {
                    self.asm.emit(a64::vorr(3, s, s));
                    3
                } else {
                    s
                };
                if d != f {
                    self.asm.emit(a64::vorr(d, f, f));
                }
                (d, s)
            }
        };
        if kind == AK::Imc {
            self.asm.emit(a64::aesimc(dreg, sreg));
        } else {
            self.asm.emit(a64::veor(2, 2, 2));
            Self::aes_lane_words(&mut self.asm, kind, dreg, sreg, 2);
        }
        self.xmm_mark_dirty(dst);
    }

    /// TURBO_NEON_DIRECT N7: one VPDPBUSD lane: `acc += Σ unsigned(a) * signed(b)` over
    /// groups of four bytes, via UDOT on the sign-flipped second operand minus
    /// 128× the per-group unsigned sums of `a` (b_signed = (b^0x80) − 128). `sign_reg`
    /// holds the broadcast 0x80 vector; scratch v4 carries the flipped operand and
    /// then the correction sums.
    fn vnni_lane(asm: &mut Asm, acc: u32, a: u32, b: u32, sign_reg: u32) {
        // The correction sums of `a` are computed before UDOT overwrites the
        // accumulator (which may alias `a` or `b`); the flipped `b` first.
        asm.emit(a64::uaddlp8h(5, a));
        asm.emit(a64::uaddlp4s(5, 5));
        asm.emit(a64::shl4s(5, 5, 7));
        asm.emit(a64::veor(4, b, sign_reg));
        asm.emit(a64::udot4s(acc, a, 4));
        asm.emit(a64::vec3(a64::VecOp::Sub, 2, acc, acc, 5));
    }

    /// TURBO_NEON_DIRECT N7: the 128-bit VPDPBUSD template.
    fn vnni128(&mut self, dst: u8, src1: u8, src: Sse3Source) {
        self.xmm_gate();
        let (dreg, freg, sreg) = self.fp_load_binary_src1(SseFpShape::Packed32, dst, src1, src);
        self.asm.emit(a64::movi16b(2, 0x80));
        Self::vnni_lane(&mut self.asm, dreg, freg, sreg, 2);
        self.xmm_mark_dirty(dst);
    }

    /// TURBO_NEON_DIRECT N7: the 256-bit VPDPBUSD template (low lane in the home file,
    /// high lane in v0/v3/v6 scratch; the 0x80 broadcast in v2 spans both lanes).
    fn vex_vnni256(&mut self, dst: u8, src1: u8, src: Sse3Source) {
        self.xmm_gate();
        let (dreg, freg, sreg) = match src {
            Sse3Source::Register(_) => {
                self.fp_load_binary_src1(SseFpShape::Packed32, dst, src1, src)
            }
            Sse3Source::Memory(mem) => {
                self.address(&mem, false);
                let exit = self.exit_before();
                self.asm.emit(a64::and_imm(true, 15, ADDR, 0x1f).unwrap());
                self.asm.cbnz_to(true, 15, exit);
                self.m128_source(&mem);
                self.asm.emit(a64::ldr_q(1, 13, 0));
                if self.memory_order == super::MemoryOrder::Tso {
                    self.asm.emit(0xD503_39BF); // DMB ISHLD
                }
                self.asm.emit(a64::ldr_q(6, 13, 16));
                if self.memory_order == super::MemoryOrder::Tso {
                    self.asm.emit(0xD503_39BF); // DMB ISHLD
                }
                self.xmm_ensure(src1);
                self.xmm_ensure(dst);
                (Self::xmm_home(dst), Self::xmm_home(src1), 1)
            }
        };
        self.vex_load_hi(0, dst);
        self.vex_load_hi(3, src1);
        if let Sse3Source::Register(r) = src {
            self.vex_load_hi(6, r);
        }
        self.asm.emit(a64::movi16b(2, 0x80));
        Self::vnni_lane(&mut self.asm, dreg, freg, sreg, 2);
        Self::vnni_lane(&mut self.asm, 0, 3, 6, 2);
        self.vex_store_hi(0, dst);
        self.xmm_mark_dirty(dst);
    }

    /// TURBO_EVEX E2: one 128-bit lane of VPOPCNTQ in place on `reg`
    /// (CNT + UADDLP chain; prototype verified on hardware in N8).
    fn evex_popcnt_lane(asm: &mut Asm, reg: u32) {
        asm.emit(a64::cnt16b(reg, reg));
        asm.emit(a64::uaddlp8h(reg, reg));
        asm.emit(a64::uaddlp4s(reg, reg));
        asm.emit(a64::uaddlp2d(reg, reg));
    }

    /// TURBO_EVEX E2: the 128-bit EVEX templates (unmasked, non-broadcast forms
    /// only — admission keeps the rest on the general step).
    fn evex128(
        &mut self,
        kind: od_isa::long_decode::EvexKind,
        dst: u8,
        src1: Option<u8>,
        src: Sse3Source,
        immediate: u8,
    ) {
        use od_isa::long_decode::EvexKind as K;
        match kind {
            K::Vpopcntq => {
                self.xmm_gate();
                let sreg = self.fp_load_source(src, 16);
                self.xmm_ensure(dst);
                self.asm.emit(a64::vorr(0, sreg, sreg));
                Self::evex_popcnt_lane(&mut self.asm, 0);
                self.asm.emit(a64::vorr(Self::xmm_home(dst), 0, 0));
                self.xmm_mark_dirty(dst);
            }
            K::Vpdpbusd => self.vnni128(dst, src1.unwrap(), src),
            K::Vpdpbusds => {
                self.xmm_gate();
                let (dreg, freg, sreg) =
                    self.fp_load_binary_src1(SseFpShape::Packed32, dst, src1.unwrap(), src);
                self.asm.emit(a64::movi16b(2, 0x80));
                self.asm.emit(a64::veor(0, 0, 0));
                Self::vnni_lane(&mut self.asm, 0, freg, sreg, 2);
                self.asm.emit(a64::sqadd4s(dreg, dreg, 0));
                self.xmm_mark_dirty(dst);
            }
            K::Vpdpwssd => {
                self.xmm_gate();
                let (dreg, freg, sreg) =
                    self.fp_load_binary_src1(SseFpShape::Packed32, dst, src1.unwrap(), src);
                let asm = &mut self.asm;
                // Products p0..p3 in v0, p4..p7 in v5; t = p + ext(p,4) folds
                // adjacent pairs, UZP1 then packs the even lanes [t0,t2,u0,u2].
                asm.emit(a64::smull4s(0, freg, sreg));
                asm.emit(a64::ext16b(3, freg, freg, 8));
                asm.emit(a64::ext16b(4, sreg, sreg, 8));
                asm.emit(a64::smull4s(5, 3, 4));
                asm.emit(a64::ext16b(6, 0, 0, 4));
                asm.emit(a64::vec3(a64::VecOp::Add, 2, 6, 6, 0));
                asm.emit(a64::ext16b(7, 5, 5, 4));
                asm.emit(a64::vec3(a64::VecOp::Add, 2, 7, 7, 5));
                asm.emit(a64::uzp1_4s(4, 6, 7));
                asm.emit(a64::vec3(a64::VecOp::Add, 2, dreg, dreg, 4));
                self.xmm_mark_dirty(dst);
            }
            K::Vpdpwssds => unreachable!("saturating word dot product uses the general step"),
            K::Vpclmulqdq => {
                self.xmm_gate();
                let (dreg, freg, sreg) =
                    self.fp_load_binary_src1(SseFpShape::Packed32, dst, src1.unwrap(), src);
                let asm = &mut self.asm;
                let a_reg = if immediate & 1 != 0 {
                    asm.emit(a64::ext16b(2, freg, freg, 8));
                    2
                } else {
                    freg
                };
                let b_reg = if immediate & 16 != 0 {
                    asm.emit(a64::ext16b(3, sreg, sreg, 8));
                    3
                } else {
                    sreg
                };
                asm.emit(a64::pmull1q(dreg, a_reg, b_reg));
                self.xmm_mark_dirty(dst);
            }
        }
    }

    /// TURBO_EVEX E2: the 256-bit EVEX templates (two 128-bit lanes; the high
    /// lane runs in scratch like `vex_vnni256`).
    fn evex256(
        &mut self,
        kind: od_isa::long_decode::EvexKind,
        dst: u8,
        src1: Option<u8>,
        src: Sse3Source,
        immediate: u8,
    ) {
        use od_isa::long_decode::EvexKind as K;
        match kind {
            K::Vpdpbusd => self.vex_vnni256(dst, src1.unwrap(), src),
            K::Vpopcntq => {
                self.xmm_gate();
                let (dreg, sreg) = match src {
                    Sse3Source::Register(r) => {
                        self.xmm_ensure(r);
                        self.xmm_ensure(dst);
                        (Self::xmm_home(dst), Self::xmm_home(r))
                    }
                    Sse3Source::Memory(mem) => {
                        self.address(&mem, false);
                        let exit = self.exit_before();
                        self.asm.emit(a64::and_imm(true, 15, ADDR, 0x1f).unwrap());
                        self.asm.cbnz_to(true, 15, exit);
                        self.m128_source(&mem);
                        self.asm.emit(a64::ldr_q(1, 13, 0));
                        if self.memory_order == super::MemoryOrder::Tso {
                            self.asm.emit(0xD503_39BF); // DMB ISHLD
                        }
                        self.asm.emit(a64::ldr_q(6, 13, 16));
                        if self.memory_order == super::MemoryOrder::Tso {
                            self.asm.emit(0xD503_39BF); // DMB ISHLD
                        }
                        self.xmm_ensure(dst);
                        (Self::xmm_home(dst), 1)
                    }
                };
                if let Sse3Source::Register(r) = src {
                    self.vex_load_hi(6, r);
                }
                self.asm.emit(a64::vorr(0, sreg, sreg));
                Self::evex_popcnt_lane(&mut self.asm, 0);
                self.asm.emit(a64::vorr(dreg, 0, 0));
                Self::evex_popcnt_lane(&mut self.asm, 6);
                self.vex_store_hi(6, dst);
                self.xmm_mark_dirty(dst);
            }
            K::Vpdpbusds => {
                self.xmm_gate();
                let (dreg, freg, sreg) = match src {
                    Sse3Source::Register(_) => {
                        self.fp_load_binary_src1(SseFpShape::Packed32, dst, src1.unwrap(), src)
                    }
                    Sse3Source::Memory(mem) => {
                        self.address(&mem, false);
                        let exit = self.exit_before();
                        self.asm.emit(a64::and_imm(true, 15, ADDR, 0x1f).unwrap());
                        self.asm.cbnz_to(true, 15, exit);
                        self.m128_source(&mem);
                        self.asm.emit(a64::ldr_q(1, 13, 0));
                        if self.memory_order == super::MemoryOrder::Tso {
                            self.asm.emit(0xD503_39BF); // DMB ISHLD
                        }
                        self.asm.emit(a64::ldr_q(6, 13, 16));
                        if self.memory_order == super::MemoryOrder::Tso {
                            self.asm.emit(0xD503_39BF); // DMB ISHLD
                        }
                        self.xmm_ensure(src1.unwrap());
                        self.xmm_ensure(dst);
                        (Self::xmm_home(dst), Self::xmm_home(src1.unwrap()), 1)
                    }
                };
                self.vex_load_hi(0, dst);
                self.vex_load_hi(3, src1.unwrap());
                if let Sse3Source::Register(r) = src {
                    self.vex_load_hi(6, r);
                }
                self.asm.emit(a64::movi16b(2, 0x80));
                // Dot accumulator in v7 (v1 may hold the low memory operand).
                self.asm.emit(a64::veor(7, 7, 7));
                Self::vnni_lane(&mut self.asm, 7, freg, sreg, 2);
                self.asm.emit(a64::sqadd4s(dreg, dreg, 7));
                self.asm.emit(a64::veor(7, 7, 7));
                Self::vnni_lane(&mut self.asm, 7, 3, 6, 2);
                self.asm.emit(a64::sqadd4s(0, 0, 7));
                self.vex_store_hi(0, dst);
                self.xmm_mark_dirty(dst);
            }
            K::Vpdpwssd => {
                self.xmm_gate();
                let (dreg, freg, sreg) = match src {
                    Sse3Source::Register(_) => {
                        self.fp_load_binary_src1(SseFpShape::Packed32, dst, src1.unwrap(), src)
                    }
                    Sse3Source::Memory(mem) => {
                        self.address(&mem, false);
                        let exit = self.exit_before();
                        self.asm.emit(a64::and_imm(true, 15, ADDR, 0x1f).unwrap());
                        self.asm.cbnz_to(true, 15, exit);
                        self.m128_source(&mem);
                        self.asm.emit(a64::ldr_q(1, 13, 0));
                        if self.memory_order == super::MemoryOrder::Tso {
                            self.asm.emit(0xD503_39BF); // DMB ISHLD
                        }
                        self.asm.emit(a64::ldr_q(6, 13, 16));
                        if self.memory_order == super::MemoryOrder::Tso {
                            self.asm.emit(0xD503_39BF); // DMB ISHLD
                        }
                        self.xmm_ensure(src1.unwrap());
                        self.xmm_ensure(dst);
                        (Self::xmm_home(dst), Self::xmm_home(src1.unwrap()), 1)
                    }
                };
                self.vex_load_hi(0, src1.unwrap());
                if let Sse3Source::Register(r) = src {
                    self.vex_load_hi(6, r);
                }
                self.vex_load_hi(7, dst);
                let asm = &mut self.asm;
                // High lane first (v0/v6 operands): products folded into v5,
                // accumulated into v7 (the hi accumulator).
                asm.emit(a64::smull4s(5, 0, 6));
                asm.emit(a64::ext16b(3, 0, 0, 8));
                asm.emit(a64::ext16b(4, 6, 6, 8));
                asm.emit(a64::smull4s(2, 3, 4));
                asm.emit(a64::ext16b(3, 5, 5, 4));
                asm.emit(a64::vec3(a64::VecOp::Add, 2, 3, 3, 5));
                asm.emit(a64::ext16b(4, 2, 2, 4));
                asm.emit(a64::vec3(a64::VecOp::Add, 2, 4, 4, 2));
                asm.emit(a64::uzp1_4s(5, 3, 4));
                asm.emit(a64::vec3(a64::VecOp::Add, 2, 7, 7, 5));
                // Low lane into the home.
                asm.emit(a64::smull4s(0, freg, sreg));
                asm.emit(a64::ext16b(3, freg, freg, 8));
                asm.emit(a64::ext16b(4, sreg, sreg, 8));
                asm.emit(a64::smull4s(5, 3, 4));
                asm.emit(a64::ext16b(6, 0, 0, 4));
                asm.emit(a64::vec3(a64::VecOp::Add, 2, 6, 6, 0));
                asm.emit(a64::ext16b(1, 5, 5, 4));
                asm.emit(a64::vec3(a64::VecOp::Add, 2, 1, 1, 5));
                asm.emit(a64::uzp1_4s(0, 6, 1));
                asm.emit(a64::vec3(a64::VecOp::Add, 2, dreg, dreg, 0));
                let _ = asm;
                self.vex_store_hi(7, dst);
                self.xmm_mark_dirty(dst);
            }
            K::Vpdpwssds => unreachable!("saturating word dot product uses the general step"),
            K::Vpclmulqdq => {
                self.xmm_gate();
                let (dreg, freg, sreg) = match src {
                    Sse3Source::Register(_) => {
                        self.fp_load_binary_src1(SseFpShape::Packed32, dst, src1.unwrap(), src)
                    }
                    Sse3Source::Memory(mem) => {
                        self.address(&mem, false);
                        let exit = self.exit_before();
                        self.asm.emit(a64::and_imm(true, 15, ADDR, 0x1f).unwrap());
                        self.asm.cbnz_to(true, 15, exit);
                        self.m128_source(&mem);
                        self.asm.emit(a64::ldr_q(1, 13, 0));
                        if self.memory_order == super::MemoryOrder::Tso {
                            self.asm.emit(0xD503_39BF); // DMB ISHLD
                        }
                        self.asm.emit(a64::ldr_q(6, 13, 16));
                        if self.memory_order == super::MemoryOrder::Tso {
                            self.asm.emit(0xD503_39BF); // DMB ISHLD
                        }
                        self.xmm_ensure(src1.unwrap());
                        self.xmm_ensure(dst);
                        (Self::xmm_home(dst), Self::xmm_home(src1.unwrap()), 1)
                    }
                };
                self.vex_load_hi(0, src1.unwrap());
                if let Sse3Source::Register(r) = src {
                    self.vex_load_hi(6, r);
                }
                let asm = &mut self.asm;
                let a_lo = if immediate & 1 != 0 {
                    asm.emit(a64::ext16b(2, freg, freg, 8));
                    2
                } else {
                    freg
                };
                let b_lo = if immediate & 16 != 0 {
                    asm.emit(a64::ext16b(3, sreg, sreg, 8));
                    3
                } else {
                    sreg
                };
                asm.emit(a64::pmull1q(dreg, a_lo, b_lo));
                let a_hi = if immediate & 1 != 0 {
                    asm.emit(a64::ext16b(2, 0, 0, 8));
                    2
                } else {
                    0
                };
                let b_hi = if immediate & 16 != 0 {
                    asm.emit(a64::ext16b(3, 6, 6, 8));
                    3
                } else {
                    6
                };
                asm.emit(a64::pmull1q(1, a_hi, b_hi));
                self.vex_store_hi(1, dst);
                self.xmm_mark_dirty(dst);
            }
        }
    }

    /// TURBO_NEON_DIRECT N5: reverse the dwords of `rn` into `rd` (rd != rn;
    /// v7 is the dup temporary).
    fn sha_reverse4s(asm: &mut Asm, rd: u32, rn: u32) {
        for (dst_lane, src_lane) in [(0u32, 3u32), (1, 2), (2, 1), (3, 0)] {
            asm.emit(a64::dup_elem4s(7, rn, src_lane));
            asm.emit(a64::ins_s(rd, 7, dst_lane));
        }
    }

    /// TURBO_NEON_DIRECT N5: [`SseForm::Sha`]. Every operand is copied into scratch
    /// (v0..v6) before the destination home is written, so dst==src and
    /// dst==xmm0 (SHA256RNDS2's implicit operand) alias safely. The compositions
    /// were verified against the SDM pseudocode models on random data.
    fn sha(&mut self, kind: od_isa::long_decode::ShaKind, dst: u8, src: Sse3Source, immediate: u8) {
        use od_isa::long_decode::ShaKind as K;
        self.xmm_gate();
        let home = Self::xmm_home(dst);
        let sreg = self.fp_load_source(src, 16);
        self.xmm_ensure(dst);
        if kind == K::Sha256Rnds2 {
            self.xmm_ensure(0);
        }
        let asm = &mut self.asm;
        match kind {
            K::Sha1Rnds4 => {
                // ARM x = reversed ABCD; Rn = 0 (E travels inside w); w = reversed
                // source + K broadcast; result reversed back into the home.
                Self::sha_reverse4s(asm, 0, home);
                Self::sha_reverse4s(asm, 6, sreg);
                let k = [0x5a82_7999u32, 0x6ed9_eba1, 0x8f1b_bcdc, 0xca62_c1d6]
                    [usize::from(immediate & 3)];
                asm.emit(a64::movz(false, 9, k & 0xffff, 0));
                asm.emit(a64::movk(false, 9, k >> 16, 1));
                asm.emit(a64::fmov_s_w(3, 9));
                asm.emit(a64::dup4s(3, 3));
                asm.emit(a64::vec3(a64::VecOp::Add, 2, 6, 6, 3));
                asm.emit(a64::veor(2, 2, 2));
                let opc = [0u32, 1, 2, 1][usize::from(immediate & 3)];
                asm.emit(a64::sha3reg(opc, 0, 2, 6));
                Self::sha_reverse4s(asm, 4, 0);
                asm.emit(a64::vorr(home, 4, 4));
            }
            K::Sha1Nexte => {
                // v0 = src with lane3 += rol30(dst lane3).
                asm.emit(a64::vorr(0, sreg, sreg));
                asm.emit(a64::dup_elem4s(3, home, 3));
                asm.emit(a64::shl4s(4, 3, 30));
                asm.emit(a64::ushr4s(5, 3, 2));
                asm.emit(a64::vorr(3, 4, 5));
                asm.emit(a64::vec3(a64::VecOp::Add, 2, 6, sreg, 3));
                asm.emit(a64::dup_elem4s(4, 6, 3));
                asm.emit(a64::ins_s(0, 4, 3));
                asm.emit(a64::vorr(home, 0, 0));
            }
            K::Sha1Msg1 => {
                // tmpA = dst ^ ext(dst,8); tmpB = dst ^ ext(src,8); low64 from tmpB.
                asm.emit(a64::vorr(0, home, home));
                asm.emit(a64::ext16b(4, 0, 0, 8));
                asm.emit(a64::veor(0, 0, 4));
                asm.emit(a64::vorr(5, home, home));
                asm.emit(a64::ext16b(6, sreg, sreg, 8));
                asm.emit(a64::veor(5, 5, 6));
                asm.emit(a64::ins_d(0, 5, 0));
                asm.emit(a64::vorr(home, 0, 0));
            }
            K::Sha1Msg2 => {
                // tmp = dst ^ ext(src,12); W16 = rol1(tmp lane3) broadcast;
                // V = ext(W16vec, src, 12); result = rol1(dst ^ V).
                asm.emit(a64::vorr(0, home, home));
                asm.emit(a64::ext16b(4, sreg, sreg, 12));
                asm.emit(a64::veor(0, 0, 4));
                asm.emit(a64::ext16b(5, 0, 0, 12));
                asm.emit(a64::dup_elem4s(5, 5, 0));
                asm.emit(a64::shl4s(6, 5, 1));
                asm.emit(a64::ushr4s(7, 5, 31));
                asm.emit(a64::vorr(5, 6, 7));
                asm.emit(a64::ext16b(6, 5, sreg, 12));
                asm.emit(a64::vorr(0, home, home));
                asm.emit(a64::veor(0, 0, 6));
                asm.emit(a64::shl4s(4, 0, 1));
                asm.emit(a64::ushr4s(7, 0, 31));
                asm.emit(a64::vorr(0, 4, 7));
                asm.emit(a64::vorr(home, 0, 0));
            }
            K::Sha256Rnds2 => {
                // w = [WK0, WK1, 0, 0] from the implicit XMM0 (snapshotted first).
                asm.emit(a64::vorr(2, Self::xmm_home(0), Self::xmm_home(0)));
                asm.emit(a64::fmov_x_d(9, 2));
                asm.emit(a64::fmov_d_x(2, 9));
                // xin (v0) = [S3,S2,D3,D2]; yin (v1) = [S1,S0,D1,D0].
                asm.emit(a64::vorr(0, sreg, sreg));
                asm.emit(a64::dup_elem4s(3, sreg, 3));
                asm.emit(a64::ins_s(0, 3, 0));
                asm.emit(a64::dup_elem4s(3, sreg, 2));
                asm.emit(a64::ins_s(0, 3, 1));
                asm.emit(a64::dup_elem4s(3, home, 3));
                asm.emit(a64::ins_s(0, 3, 2));
                asm.emit(a64::dup_elem4s(3, home, 2));
                asm.emit(a64::ins_s(0, 3, 3));
                // yin is built in v6 (not v1: a memory source lives in v1 and its
                // lanes are read throughout the build).
                asm.emit(a64::vorr(6, sreg, sreg));
                asm.emit(a64::dup_elem4s(3, sreg, 1));
                asm.emit(a64::ins_s(6, 3, 0));
                asm.emit(a64::dup_elem4s(3, sreg, 0));
                asm.emit(a64::ins_s(6, 3, 1));
                asm.emit(a64::dup_elem4s(3, home, 1));
                asm.emit(a64::ins_s(6, 3, 2));
                asm.emit(a64::dup_elem4s(3, home, 0));
                asm.emit(a64::ins_s(6, 3, 3));
                // SHA256H: v0 = x after 4 rounds; SHA256H2 (Vd=yin copy v5,
                // Vn=xin copy v4): v5 = y after 4 rounds.
                asm.emit(a64::vorr(4, 0, 0));
                asm.emit(a64::vorr(5, 6, 6));
                asm.emit(a64::sha3reg(4, 0, 6, 2));
                asm.emit(a64::sha3reg(5, 5, 4, 2));
                // ABEF2 guest layout: [F2=y4.l3, E2=y4.l2, B2=x4.l3, A2=x4.l2].
                asm.emit(a64::vorr(6, 5, 5));
                asm.emit(a64::dup_elem4s(3, 5, 3));
                asm.emit(a64::ins_s(6, 3, 0));
                asm.emit(a64::dup_elem4s(3, 5, 2));
                asm.emit(a64::ins_s(6, 3, 1));
                asm.emit(a64::dup_elem4s(3, 0, 3));
                asm.emit(a64::ins_s(6, 3, 2));
                asm.emit(a64::dup_elem4s(3, 0, 2));
                asm.emit(a64::ins_s(6, 3, 3));
                asm.emit(a64::vorr(home, 6, 6));
            }
            K::Sha256Msg1 => {
                asm.emit(a64::vorr(0, home, home));
                asm.emit(a64::sha256su0(0, sreg));
                asm.emit(a64::vorr(home, 0, 0));
            }
            K::Sha256Msg2 => {
                // SU1(dest=copy of dst, Vn=zero, Vm=src with lane0 zeroed).
                asm.emit(a64::vorr(0, home, home));
                asm.emit(a64::vorr(1, sreg, sreg));
                asm.emit(a64::veor(3, 3, 3));
                asm.emit(a64::ins_s(1, 3, 0));
                asm.emit(a64::veor(2, 2, 2));
                asm.emit(a64::sha3reg(6, 0, 2, 1));
                asm.emit(a64::vorr(home, 0, 0));
            }
        }
        self.xmm_mark_dirty(dst);
    }

    /// TURBO_NEON_DIRECT N3: the half-precision operand conditions for CVTPH2PS in the
    /// `fp_operand_flags` convention: x17 := OR of the denormal-half mask words (the
    /// finish maps its bit 1 to MXCSR.DE), x10 := OR of the NaN-half mask words (the
    /// nan_bail). A half is denormal when `0 < |h| < 0x0400`, NaN when `|h| > 0x7c00`;
    /// a NaN lane suppresses its denormal bit. v2..v5 are scratch; the caller has
    /// already zeroed the non-participating lanes of `vector`.
    fn f16c_half_flags(&mut self, vector: u32) {
        let asm = &mut self.asm;
        let broadcast = |asm: &mut Asm, rd: u32, value: u32| {
            asm.emit(a64::movz(false, 9, value, 0));
            asm.emit(a64::dup8h(rd, 9));
        };
        broadcast(asm, 3, 0x7fff);
        asm.emit(a64::vand(2, vector, 3)); // v2 = |h| per half
        asm.emit(a64::veor(3, 3, 3));
        asm.emit(a64::cmhi8h(4, 2, 3)); // |h| != 0
        broadcast(asm, 3, 0x0400);
        asm.emit(a64::cmhi8h(3, 3, 2)); // 0x0400 > |h|
        asm.emit(a64::vand(4, 4, 3)); // denormal mask
        broadcast(asm, 3, 0x7c00);
        asm.emit(a64::cmhi8h(5, 2, 3)); // NaN mask
        asm.emit(a64::vbic(4, 4, 5));
        // Reduce each 8H mask to a GP word: OR in the low word after each 2-byte
        // EXT step, so every half reaches bits 15:0 of the accumulator.
        let reduce = |asm: &mut Asm, target: u32, vector: u32| {
            asm.emit(a64::fmov_w_s(target, vector));
            for _ in 0..7 {
                asm.emit(a64::ext16b(vector, vector, vector, 2));
                asm.emit(a64::fmov_w_s(9, vector));
                asm.emit(a64::orr_reg(false, target, target, 9));
            }
        };
        reduce(asm, 17, 4);
        reduce(asm, 10, 5);
    }

    /// TURBO_NEON_DIRECT N3: the CVTPS2PH tail (the `fp_finish` in-place shape with an
    /// overflow commit): the host delivers the overflow result x86 delivers (infinity
    /// or the maximum finite half by rounding mode) and raises OFC together with IXC
    /// (verified on hardware for exact and inexact overflow, RN and RZ), which map to
    /// MXCSR.OE|PE exactly as the general step's masked overflow lane does. Underflow
    /// (UFC), an sNaN (IDC) and any NaN operand (x10) bail to the general step: the
    /// tininess definition and the NaN payload rules stay with the interpreter. The
    /// result is already in the home; v7 holds its snapshot for the bail trampolines.
    fn f16c_ps_finish(&mut self, dst: u8) {
        let exit = self.exit_before();
        let home = Self::xmm_home(dst);
        let asm = &mut self.asm;
        asm.emit(a64::mrs_fpsr(13));
        asm.emit(a64::msr_fpcr(14));
        asm.emit(a64::msr_fpsr(15));
        // Bail on IOC/DZC/UFC (bits 0,1,3), IDC (bit 7) or a NaN operand: restore the
        // home from the v7 snapshot and exit before the instruction.
        asm.emit(a64::and_imm(false, 12, 13, 0x3).unwrap());
        let bad = asm.label();
        let cont = asm.label();
        asm.cbnz_to(false, 12, bad);
        asm.b_to(cont);
        asm.bind(bad);
        asm.emit(a64::vorr(home, 7, 7));
        asm.b_to(exit);
        asm.bind(cont);
        let bad = asm.label();
        let cont = asm.label();
        asm.tbnz_to(13, 3, bad); // UFC
        asm.b_to(cont);
        asm.bind(bad);
        asm.emit(a64::vorr(home, 7, 7));
        asm.b_to(exit);
        asm.bind(cont);
        let bad = asm.label();
        let cont = asm.label();
        asm.tbnz_to(13, 7, bad); // IDC
        asm.b_to(cont);
        asm.bind(bad);
        asm.emit(a64::vorr(home, 7, 7));
        asm.b_to(exit);
        asm.bind(cont);
        let bad = asm.label();
        let cont = asm.label();
        asm.cbnz_to(true, 10, bad);
        asm.b_to(cont);
        asm.bind(bad);
        asm.emit(a64::vorr(home, 7, 7));
        asm.b_to(exit);
        asm.bind(cont);
        // MXCSR |= OE|PE from OFC|IXC (bits 2,4 -> 3,5; UFC is excluded by the
        // bail above), plus DE from x17.
        asm.emit(a64::and_imm(false, 13, 13, 0x1c).unwrap());
        asm.emit(a64::lsl_imm(false, 13, 13, 1));
        asm.emit(a64::and_imm(false, 17, 17, 0x2).unwrap());
        asm.emit(a64::orr_reg(false, 13, 13, 17));
        let done = asm.label();
        asm.cbz_to(false, 13, done);
        asm.emit(a64::ldr_imm(8, 14, 21, super::CTX_MXCSR));
        asm.emit(a64::ldr_imm(4, 17, 14, 0));
        asm.emit(a64::orr_reg(false, 17, 17, 13));
        asm.emit(a64::str_imm(4, 17, 14, 0));
        asm.bind(done);
        self.xmm_mark_dirty(dst);
    }

    /// TURBO_NEON_DIRECT N3: [`SseForm::F16c`]. FPCR/FPSR save, operand flags, rounding
    /// and the finish mirror `(fp_cvt)`: a NaN input or a host overflow/underflow
    /// (CVTPS2PH) bails through `fp_finish` to the general step, which owns the exact
    /// payload/exception rules; an inexact narrowing commits as MXCSR.PE and a
    /// denormal operand as MXCSR.DE. CVTPS2PH's imm8 rounding (not MXCSR.RC) drives
    /// FPCR.RMode, or MXCSR.RC when immediate bit 2 is set.
    fn f16c(
        &mut self,
        to_half: bool,
        wide: bool,
        vex: bool,
        dst: u8,
        src: Sse3Source,
        immediate: u8,
    ) {
        self.xmm_gate();
        let exit = self.exit_before();
        self.fp_mxcsr_gate(exit);
        let home = Self::xmm_home(dst);
        // Source registers: `lo`/`hi` are the 128-bit lanes the conversion reads
        // (hi only for the 256-bit forms' second source lane).
        let (lo, hi): (u32, Option<u32>) = match src {
            Sse3Source::Register(r) => {
                self.xmm_ensure(r);
                if to_half {
                    if wide {
                        self.vex_load_hi(6, r);
                    }
                    (Self::xmm_home(r), if wide { Some(6) } else { None })
                } else if wide {
                    // The eight source halves are all in the XMM register.
                    (Self::xmm_home(r), None)
                } else {
                    (Self::xmm_home(r), None)
                }
            }
            Sse3Source::Memory(_) => {
                debug_assert!(!to_half);
                (self.fp_load_source(src, if wide { 16 } else { 8 }), None)
            }
        };
        self.fp_preserve_home(dst);
        // CVTPH2PS at 128 bits reads only the low four halves: zero-extend them into
        // v6 so the upper source lanes take no part in flags or conversion.
        let lo = if !to_half && !wide {
            self.asm.emit(a64::fmov_x_d(9, lo));
            self.asm.emit(a64::fmov_d_x(6, 9));
            6
        } else {
            lo
        };
        self.asm.emit(a64::mrs_fpcr(14));
        self.asm.emit(a64::mrs_fpsr(15));
        self.asm.emit(a64::msr_fpsr(31));
        if to_half {
            self.fp_operand_flags(SseFpShape::Packed32, lo, true);
            if let Some(hi) = hi {
                self.fp_operand_flags(SseFpShape::Packed32, hi, false);
            }
            self.fp_reduce_flags(SseFpShape::Packed32);
        } else {
            self.f16c_half_flags(lo);
            // Half subnormals are exact inputs and do not raise x86 DE.
            self.asm.emit(a64::movz(false, 17, 0, 0));
        }
        self.asm.emit(a64::msr_fpsr(31));
        if to_half && immediate & 4 != 0 {
            self.fp_set_rounding();
        } else if to_half {
            let arm_mode = [0u32, 2, 1, 3][usize::from(immediate & 3)];
            self.asm.emit(a64::movz(true, 13, arm_mode << 6, 1));
            self.asm.emit(a64::msr_fpcr(13));
        } else {
            self.fp_set_rounding();
        }
        if to_half {
            self.asm.emit(a64::fcvtn4h(home, lo));
            if let Some(hi) = hi {
                // FCVTN2 writes the converted halves into bits 127:64 of its
                // destination, preserving the low FCVTN result (verified on HW).
                self.asm.emit(a64::fcvtn2_8h(home, hi));
            }
        } else {
            // The source may be the destination home. Widen the upper halves
            // before the low conversion overwrites that register.
            if wide {
                self.asm.emit(a64::fcvtl2_4s(0, lo));
            }
            self.asm.emit(a64::fcvtl4s(home, lo));
        }
        if to_half {
            self.f16c_ps_finish(dst);
        } else {
            self.fp_finish(dst, true, false, true);
        }
        if !to_half && wide {
            self.vex_store_hi(0, dst);
        } else if vex && (!wide || to_half) {
            self.vex_zero_upper(dst);
        }
    }

    /// [`SseForm::FpArith`] of SQRT: the square root of the source alone (the destination takes
    /// no part in any exception, so only the source's denormal flag counts), under the same
    /// admission as [`Self::fp_arith`]. A NaN source bails (the host's propagation is not
    /// trusted bit for bit); a negative one sets IDC on the host and bails on that.
    fn fp_sqrt(&mut self, shape: SseFpShape, dst: u8, src: Sse3Source) {
        self.fp_sqrt_base(shape, dst, None, src)
    }

    /// TURBO_AVX A6: `fp_sqrt` with an explicit scalar base register (`src1` for VEX:
    /// lanes above element 0 come from it, copied after the sqrt is computed).
    fn fp_sqrt_base(&mut self, shape: SseFpShape, dst: u8, base: Option<u8>, src: Sse3Source) {
        self.xmm_gate();
        let exit = self.exit_before();
        self.fp_mxcsr_gate(exit);
        let sreg = self.fp_load_source(src, shape.memory_bytes() as u32);
        let dreg = Self::xmm_home(dst);
        // A scalar SQRT keeps the destination above element 0: ensure it after the source
        // load (a memory helper may have clobbered the SIMD registers).
        if matches!(shape, SseFpShape::Scalar32 | SseFpShape::Scalar64) {
            self.xmm_ensure(dst);
            if let Some(b) = base {
                self.xmm_ensure(b);
            }
        }
        self.fp_preserve_home(dst);
        self.asm.emit(a64::mrs_fpcr(14));
        self.asm.emit(a64::mrs_fpsr(15));
        self.asm.emit(a64::msr_fpsr(31));
        self.fp_operand_flags(shape, sreg, true);
        self.fp_reduce_flags(shape);
        self.asm.emit(a64::msr_fpsr(31));
        self.fp_set_rounding();
        match shape {
            SseFpShape::Packed32 => {
                self.asm.emit(a64::fsqrt4s(dreg, sreg));
            }
            SseFpShape::Packed64 => {
                self.asm.emit(a64::fsqrt2d(dreg, sreg));
            }
            SseFpShape::Scalar32 => {
                self.asm.emit(a64::fsqrt_s(2, sreg));
                if let Some(b) = base {
                    let breg = Self::xmm_home(b);
                    if dreg != breg {
                        self.asm.emit(a64::vorr(dreg, breg, breg));
                    }
                }
                self.asm.emit(a64::ins_s0(dreg, 2));
            }
            SseFpShape::Scalar64 => {
                self.asm.emit(a64::fsqrt_d(2, sreg));
                if let Some(b) = base {
                    let breg = Self::xmm_home(b);
                    if dreg != breg {
                        self.asm.emit(a64::vorr(dreg, breg, breg));
                    }
                }
                self.asm.emit(a64::ins_d0(dreg, 2));
            }
        }
        self.fp_finish(dst, true, false, true);
    }

    /// [`SseForm::FpRound`]: ROUNDPS/ROUNDPD/ROUNDSS/ROUNDSD (SDM Vol. 2B): the source rounded
    /// to an integral value. The mode is imm8[1:0] (FRINTN/Z/P/M) or MXCSR.RC (imm8[2] = 1:
    /// FRINTI under `fp_set_rounding`); imm8[3] clears the host inexact bit before the shared
    /// tail, suppressing MXCSR.PE. No DE is committed (`x17` zeroed: the general step signals
    /// none for ROUND) and a NaN operand bails there; the only other exception ROUND can signal
    /// is IE (a signaling NaN: IDC on the host, bailed in `fp_finish`).
    fn fp_round(&mut self, shape: SseFpShape, dst: u8, src: Sse3Source, immediate: u8) {
        self.xmm_gate();
        let exit = self.exit_before();
        self.fp_mxcsr_gate(exit);
        let (dreg, sreg) = self.fp_load_binary(shape, dst, src);
        self.fp_preserve_home(dst);
        self.asm.emit(a64::mrs_fpcr(14));
        self.asm.emit(a64::mrs_fpsr(15));
        self.asm.emit(a64::msr_fpsr(31));
        self.fp_operand_flags(shape, sreg, true);
        self.fp_reduce_flags(shape);
        self.asm.emit(a64::msr_fpsr(31));
        let mode = if immediate & 4 != 0 {
            self.fp_set_rounding();
            4
        } else {
            // imm8[1:0] is MXCSR.RC encoding: 00 nearest-even (FRINTN), 01 toward -inf
            // (FRINTM), 10 toward +inf (FRINTP), 11 toward zero (FRINTZ).
            [0, 2, 1, 3][(immediate & 3) as usize]
        };
        // The packed result goes to the scratch v0: the inexactness compare below reads
        // the result against the source, which the destination may alias (dst == src).
        match shape {
            SseFpShape::Packed32 => self.asm.emit(a64::frint4s(mode, 0, sreg)),
            SseFpShape::Packed64 => self.asm.emit(a64::frint2d(mode, 0, sreg)),
            SseFpShape::Scalar32 => {
                self.asm.emit(a64::frint_s(mode, 2, sreg));
            }
            SseFpShape::Scalar64 => {
                self.asm.emit(a64::frint_d(mode, 2, sreg));
            }
        }
        // FRINT* never sets the host IXC (verified on the host: 0.5 -> 0 leaves FPSR clear,
        // FCVTZS does not): MXCSR.PE is the inexactness of the rounding, which is exactly the
        // result bits differing from the source bits (a NaN bails in `fp_finish` either way).
        // Set FPSR.IXC here when they differ; imm8[3] clears it again below.
        {
            let asm = &mut self.asm;
            let exact = asm.label();
            match shape {
                SseFpShape::Packed32 => {
                    asm.emit(a64::vec3(a64::VecOp::Cmeq, 2, 3, 0, sreg));
                    asm.emit(a64::mvn16b(3, 3));
                    asm.emit(a64::umaxv4s(4, 3));
                    asm.emit(a64::fmov_w_s(13, 4));
                    asm.cbz_to(false, 13, exact);
                }
                SseFpShape::Packed64 => {
                    asm.emit(a64::vec3(a64::VecOp::Cmeq, 3, 3, 0, sreg));
                    asm.emit(a64::mvn16b(3, 3));
                    asm.emit(a64::addp2d(4, 3));
                    asm.emit(a64::fmov_x_d(13, 4));
                    asm.cbz_to(true, 13, exact);
                }
                SseFpShape::Scalar32 => {
                    asm.emit(a64::fmov_w_s(12, 2));
                    asm.emit(a64::fmov_w_s(13, sreg));
                    asm.emit(a64::eor_reg(false, 12, 12, 13));
                    asm.cbz_to(false, 12, exact);
                }
                SseFpShape::Scalar64 => {
                    asm.emit(a64::fmov_x_d(12, 2));
                    asm.emit(a64::fmov_x_d(13, sreg));
                    asm.emit(a64::eor_reg(true, 12, 12, 13));
                    asm.cbz_to(true, 12, exact);
                }
            }
            asm.emit(a64::mrs_fpsr(12));
            asm.emit(a64::movz(false, 13, 0x10, 0));
            asm.emit(a64::orr_reg(false, 12, 12, 13));
            asm.emit(a64::msr_fpsr(12));
            asm.bind(exact);
        }
        if immediate & 8 != 0 {
            // imm8[3] suppresses the precision exception: clear IXC in the live FPSR (the
            // shared tail reads it into MXCSR.PE); IDC (IE) is untouched and still bails there.
            let asm = &mut self.asm;
            asm.emit(a64::mrs_fpsr(13));
            asm.emit(a64::movz(false, 12, 0x10, 0));
            asm.emit(a64::bic_reg(false, 13, 13, 12));
            asm.emit(a64::msr_fpsr(13));
        }
        if matches!(shape, SseFpShape::Scalar32) {
            self.asm.emit(a64::ins_s0(dreg, 2));
        } else if matches!(shape, SseFpShape::Scalar64) {
            self.asm.emit(a64::ins_d0(dreg, 2));
        }
        self.asm.emit(a64::movz(true, 17, 0, 0));
        // Packed results commit from the scratch; scalar ones are already in the home.
        self.fp_finish(dst, true, false, !shape.is_packed());
    }

    /// [`SseForm::FpDot`]: DPPS/DPPD (SDM Vol. 2A): the selected products (imm8[7:4] for DPPS,
    /// imm8[5:4] for DPPD) summed pairwise — DPPS: (p1+p0) and (p3+p2), then the two totals in
    /// the general step's orders (equal for every non-NaN input; a NaN product bails through
    /// the saved host invalid or the NaN operand check) — and broadcast to the elements
    /// imm8[3:0] (DPPS) or imm8[1:0] (DPPD) selects, the others +0.0. The unselected input
    /// lanes are zeroed before the packed multiply, so an unselected product is the exact
    /// +0.0 of the general step and raises nothing. The host FPSR of every arithmetic stage is ORed into x13
    /// (the operand checks clear it between stages) and DE/NaN are accumulated over the stage
    /// operands into x11/x9 (the multiply operands, the products and, for DPPS, the pair sums
    /// — every operand of every stage), so the shared tail commits the DE of x17 exactly.
    fn fp_dot(&mut self, double: bool, dst: u8, src: Sse3Source, immediate: u8) {
        let shape = if double {
            SseFpShape::Packed64
        } else {
            SseFpShape::Packed32
        };
        self.xmm_gate();
        let exit = self.exit_before();
        self.fp_mxcsr_gate(exit);
        let (dreg, sreg) = self.fp_load_binary(shape, dst, src);
        // The stages below zero lanes in v0/v1: work on copies of the homes in the
        // scratch registers (the homes stay intact until the tail commits v0).
        {
            let asm = &mut self.asm;
            if sreg != 1 {
                asm.emit(a64::vorr(1, sreg, sreg));
            }
            asm.emit(a64::vorr(0, dreg, dreg));
        }
        // Zero the unselected input lanes first: an unselected product is the constant +0.0
        // in the general step, so its operands must neither raise host exceptions in the
        // packed multiply nor count into the DE/NaN operand checks below.
        {
            let asm = &mut self.asm;
            asm.emit(a64::veor(4, 4, 4));
            if double {
                if immediate >> 4 & 1 == 0 {
                    asm.emit(a64::ins_d(0, 4, 0));
                    asm.emit(a64::ins_d(1, 4, 0));
                }
                if immediate >> 5 & 1 == 0 {
                    asm.emit(a64::ins_d(0, 4, 1));
                    asm.emit(a64::ins_d(1, 4, 1));
                }
            } else {
                for i in 0..4u32 {
                    if immediate >> (4 + i) & 1 == 0 {
                        asm.emit(a64::ins_s(0, 4, i));
                        asm.emit(a64::ins_s(1, 4, i));
                    }
                }
            }
        }
        self.asm.emit(a64::mrs_fpcr(14));
        self.asm.emit(a64::mrs_fpsr(15));
        self.asm.emit(a64::msr_fpsr(31));
        // The stage operands are the v0/v1 copies (with the unselected lanes zeroed).
        self.fp_operand_flags(shape, 0, true);
        self.fp_operand_flags(shape, 1, false);
        self.fp_reduce_flags(shape);
        self.asm.emit(a64::msr_fpsr(31));
        self.fp_set_rounding();
        // x11 = DE accumulator, x9 = NaN accumulator, x13 = FPSR accumulator.
        self.asm.emit(a64::mov_reg(true, 11, 17));
        self.asm.emit(a64::mov_reg(true, 9, 10));
        self.asm.emit(a64::movz(true, 13, 0, 0));
        // One stage tail: fold the live FPSR into x13. Called between the stages (the operand
        // checks clear the FPSR, the arithmetic stages set it).
        macro_rules! save_fpsr {
            () => {{
                self.asm.emit(a64::mrs_fpsr(12));
                self.asm.emit(a64::orr_reg(false, 13, 13, 12));
            }};
        }
        macro_rules! fold_flags {
            () => {{
                self.asm.emit(a64::orr_reg(true, 11, 11, 17));
                self.asm.emit(a64::orr_reg(true, 9, 9, 10));
            }};
        }
        if double {
            self.asm.emit(a64::fmul2d(2, 0, 1));
            save_fpsr!();
            self.asm.emit(a64::vorr(6, 2, 2));
            self.fp_operand_flags(shape, 6, true);
            self.fp_reduce_flags(shape);
            self.asm.emit(a64::msr_fpsr(31));
            fold_flags!();
            {
                let asm = &mut self.asm;
                asm.emit(a64::dup_d(5, 6, 0));
                asm.emit(a64::dup_d(6, 6, 1));
                asm.emit(a64::fadd_d(5, 5, 6));
            }
            save_fpsr!();
            {
                let asm = &mut self.asm;
                asm.emit(a64::dup2d(0, 5));
                // The operand checks clobbered v4: the zero vector again.
                asm.emit(a64::veor(4, 4, 4));
                if immediate & 1 == 0 {
                    asm.emit(a64::ins_d(0, 4, 0));
                }
                if immediate >> 1 & 1 == 0 {
                    asm.emit(a64::ins_d(0, 4, 1));
                }
            }
        } else {
            self.asm.emit(a64::fmul4s(2, 0, 1));
            save_fpsr!();
            self.asm.emit(a64::vorr(6, 2, 2));
            self.fp_operand_flags(shape, 6, true);
            self.fp_reduce_flags(shape);
            self.asm.emit(a64::msr_fpsr(31));
            fold_flags!();
            {
                let asm = &mut self.asm;
                // The products (in v6) into scalar registers first: a scalar DUP into a
                // register clears its upper lanes, so none of them may be v6 here; and the
                // pair sums live in s1/s7, which the operand checks below do not touch
                // (they use v2..v5). s1 = p1 + p0, s7 = p3 + p2 (the general step's orders).
                asm.emit(a64::dup_elem4s(0, 6, 0));
                asm.emit(a64::dup_elem4s(1, 6, 1));
                asm.emit(a64::dup_elem4s(5, 6, 2));
                asm.emit(a64::dup_elem4s(7, 6, 3));
                asm.emit(a64::fadd_s(1, 1, 0));
                asm.emit(a64::fadd_s(7, 7, 5));
            }
            save_fpsr!();
            {
                // v6 = [pair01, pair23, pair01, pair23] for the pair sums' operand flags.
                let asm = &mut self.asm;
                asm.emit(a64::ins_s(6, 1, 0));
                asm.emit(a64::ins_s(6, 7, 1));
                asm.emit(a64::ins_s(6, 1, 2));
                asm.emit(a64::ins_s(6, 7, 3));
            }
            self.fp_operand_flags(shape, 6, true);
            self.fp_reduce_flags(shape);
            self.asm.emit(a64::msr_fpsr(31));
            fold_flags!();
            {
                let asm = &mut self.asm;
                // s1 = pair01 + pair23 (low), s7 = pair23 + pair01 (high), via a copy in s3.
                asm.emit(a64::dup_elem4s(3, 1, 0));
                asm.emit(a64::fadd_s(1, 1, 7));
                asm.emit(a64::fadd_s(7, 7, 3));
                asm.emit(a64::dup4s(0, 1));
                asm.emit(a64::ins_s(0, 7, 2));
                asm.emit(a64::ins_s(0, 7, 3));
                // The operand checks clobbered v4: the zero vector again (in v2, dead now).
                asm.emit(a64::veor(2, 2, 2));
                for i in 0..4u32 {
                    if immediate >> i & 1 == 0 {
                        asm.emit(a64::ins_s(0, 2, i));
                    }
                }
            }
            save_fpsr!();
        }
        {
            let asm = &mut self.asm;
            asm.emit(a64::mrs_fpsr(12));
            asm.emit(a64::orr_reg(false, 12, 12, 13));
            asm.emit(a64::msr_fpsr(12));
            asm.emit(a64::mov_reg(true, 10, 9));
            asm.emit(a64::mov_reg(true, 17, 11));
        }
        self.fp_finish(dst, true, false, false);
    }

    /// [`SseForm::FpCmp`]: the mask of `predicate` (imm8 bits 2:0) on the two operands, either
    /// FCMEQ or FCMGT (`v0` against `v1`, and swapped) combined with ORR/MVN — every predicate
    /// of the x86 table, NaN lanes included. A signaling predicate (LT/LE/NLT/NLE) bails on a
    /// NaN operand: x86 raises IE for a quiet NaN there, the host compares do not. A signaling
    /// NaN sets IDC on the host and bails in [`Self::fp_finish`].
    fn fp_cmp(&mut self, shape: SseFpShape, predicate: u8, dst: u8, src: Sse3Source) {
        self.xmm_gate();
        let exit = self.exit_before();
        self.fp_mxcsr_gate(exit);
        let (dreg, sreg) = self.fp_load_binary(shape, dst, src);
        self.fp_preserve_home(dst);
        self.asm.emit(a64::mrs_fpcr(14));
        self.asm.emit(a64::mrs_fpsr(15));
        self.asm.emit(a64::msr_fpsr(31));
        self.fp_operand_flags(shape, dreg, true);
        self.fp_operand_flags(shape, sreg, false);
        self.fp_reduce_flags(shape);
        self.asm.emit(a64::msr_fpsr(31));
        self.fp_set_rounding();
        // The result register: the home packed, v2 scalar (inserted into the home below,
        // which still holds the destination for the lanes above element 0).
        let r = if shape.is_packed() { dreg } else { 2 };
        let eq = |rd: u32, rn: u32, rm: u32| match shape {
            SseFpShape::Packed32 => a64::fcmeq4s(rd, rn, rm),
            SseFpShape::Packed64 => a64::fcmeq2d(rd, rn, rm),
            SseFpShape::Scalar32 => a64::fcmeq_s(rd, rn, rm),
            SseFpShape::Scalar64 => a64::fcmeq_d(rd, rn, rm),
        };
        let gt = |rd: u32, rn: u32, rm: u32| match shape {
            SseFpShape::Packed32 => a64::fcmgt4s(rd, rn, rm),
            SseFpShape::Packed64 => a64::fcmgt2d(rd, rn, rm),
            SseFpShape::Scalar32 => a64::fcmgt_s(rd, rn, rm),
            SseFpShape::Scalar64 => a64::fcmgt_d(rd, rn, rm),
        };
        let asm = &mut self.asm;
        // v3/v4 are the second compare results; the masks of a scalar compare sit in element 0
        // with the rest cleared, so the vector ORR/MVN below stays exact in that element.
        match predicate & 7 {
            0 => asm.emit(eq(r, dreg, sreg)),
            1 => asm.emit(gt(r, sreg, dreg)),
            2 => {
                asm.emit(gt(4, sreg, dreg));
                asm.emit(eq(3, dreg, sreg));
                asm.emit(a64::vorr(r, 3, 4));
            }
            3 => {
                // UNORD without FCMGT (a signaling compare on the host: it raises IDC on a
                // quiet NaN): a lane is unordered when it differs from itself.
                asm.emit(eq(3, dreg, dreg));
                asm.emit(a64::mvn16b(3, 3));
                asm.emit(eq(4, sreg, sreg));
                asm.emit(a64::mvn16b(4, 4));
                asm.emit(a64::vorr(r, 3, 4));
            }
            4 => {
                asm.emit(eq(r, dreg, sreg));
                asm.emit(a64::mvn16b(r, r));
            }
            5 => {
                asm.emit(gt(r, sreg, dreg));
                asm.emit(a64::mvn16b(r, r));
            }
            6 => {
                asm.emit(gt(4, sreg, dreg));
                asm.emit(eq(3, dreg, sreg));
                asm.emit(a64::vorr(r, 3, 4));
                asm.emit(a64::mvn16b(r, r));
            }
            _ => {
                // ORD: both operands equal themselves (see UNORD above).
                asm.emit(eq(3, dreg, dreg));
                asm.emit(eq(4, sreg, sreg));
                asm.emit(a64::vand(r, 3, 4));
            }
        }
        if r == 2 {
            if matches!(shape, SseFpShape::Scalar32) {
                asm.emit(a64::ins_s0(dreg, 2));
            } else {
                asm.emit(a64::ins_d0(dreg, 2));
            }
        }
        let signaling = matches!(predicate & 7, 1 | 2 | 5 | 6);
        self.fp_finish(dst, signaling, false, true);
    }

    fn fp_cmp_src1(
        &mut self,
        shape: SseFpShape,
        predicate: u8,
        dst: u8,
        src1: u8,
        src: Sse3Source,
    ) {
        self.xmm_gate();
        let exit = self.exit_before();
        self.fp_mxcsr_gate(exit);
        let (dreg, freg, sreg) = self.fp_load_binary_src1(shape, dst, src1, src);
        self.fp_preserve_home(dst);
        self.asm.emit(a64::mrs_fpcr(14));
        self.asm.emit(a64::mrs_fpsr(15));
        self.asm.emit(a64::msr_fpsr(31));
        self.fp_operand_flags(shape, freg, true);
        self.fp_operand_flags(shape, sreg, false);
        self.fp_reduce_flags(shape);
        self.asm.emit(a64::msr_fpsr(31));
        self.fp_set_rounding();
        // The result register: the home packed, v2 scalar (inserted into the home below,
        // which still holds the destination for the lanes above element 0).
        let r = if shape.is_packed() { dreg } else { 2 };
        let eq = |rd: u32, rn: u32, rm: u32| match shape {
            SseFpShape::Packed32 => a64::fcmeq4s(rd, rn, rm),
            SseFpShape::Packed64 => a64::fcmeq2d(rd, rn, rm),
            SseFpShape::Scalar32 => a64::fcmeq_s(rd, rn, rm),
            SseFpShape::Scalar64 => a64::fcmeq_d(rd, rn, rm),
        };
        let gt = |rd: u32, rn: u32, rm: u32| match shape {
            SseFpShape::Packed32 => a64::fcmgt4s(rd, rn, rm),
            SseFpShape::Packed64 => a64::fcmgt2d(rd, rn, rm),
            SseFpShape::Scalar32 => a64::fcmgt_s(rd, rn, rm),
            SseFpShape::Scalar64 => a64::fcmgt_d(rd, rn, rm),
        };
        let asm = &mut self.asm;
        // v3/v4 are the second compare results; the masks of a scalar compare sit in element 0
        // with the rest cleared, so the vector ORR/MVN below stays exact in that element.
        match predicate & 7 {
            0 => asm.emit(eq(r, freg, sreg)),
            1 => asm.emit(gt(r, sreg, freg)),
            2 => {
                asm.emit(gt(4, sreg, freg));
                asm.emit(eq(3, freg, sreg));
                asm.emit(a64::vorr(r, 3, 4));
            }
            3 => {
                // UNORD without FCMGT (a signaling compare on the host: it raises IDC on a
                // quiet NaN): a lane is unordered when it differs from itself.
                asm.emit(eq(3, freg, freg));
                asm.emit(a64::mvn16b(3, 3));
                asm.emit(eq(4, sreg, sreg));
                asm.emit(a64::mvn16b(4, 4));
                asm.emit(a64::vorr(r, 3, 4));
            }
            4 => {
                asm.emit(eq(r, freg, sreg));
                asm.emit(a64::mvn16b(r, r));
            }
            5 => {
                asm.emit(gt(r, sreg, freg));
                asm.emit(a64::mvn16b(r, r));
            }
            6 => {
                asm.emit(gt(4, sreg, freg));
                asm.emit(eq(3, freg, sreg));
                asm.emit(a64::vorr(r, 3, 4));
                asm.emit(a64::mvn16b(r, r));
            }
            _ => {
                // ORD: both operands equal themselves (see UNORD above).
                asm.emit(eq(3, freg, freg));
                asm.emit(eq(4, sreg, sreg));
                asm.emit(a64::vand(r, 3, 4));
            }
        }
        if r == 2 {
            // VEX scalar compare: lanes above element 0 come from src1.
            if dreg != freg {
                asm.emit(a64::vorr(dreg, freg, freg));
            }
            if matches!(shape, SseFpShape::Scalar32) {
                asm.emit(a64::ins_s0(dreg, 2));
            } else {
                asm.emit(a64::ins_d0(dreg, 2));
            }
        }
        let signaling = matches!(predicate & 7, 1 | 2 | 5 | 6);
        self.fp_finish(dst, signaling, false, true);
    }

    /// [`SseForm::FpCvt`]: one NEON conversion of the source (v1), the destination in v0 for
    /// the scalar forms CVTSS2SD/CVTSD2SS whose upper bits are kept. The widening CVTPS2PD reads
    /// only the low two words, so its register source is zero-extended there first (the other
    /// lanes must not raise the denormal flag). CVTPS2DQ admits only MXCSR.RC = nearest (its
    /// NEON form rounds ties to even whatever FPCR says) and bails on a NaN or out-of-range
    /// source through the host's IDC (the host saturates, x86 delivers the indefinite value).
    fn fp_cvt(&mut self, kind: SseFpMiscKind, dst: u8, src: Sse3Source) {
        use SseFpMiscKind::*;
        self.xmm_gate();
        let exit = self.exit_before();
        self.fp_mxcsr_gate(exit);
        if matches!(kind, Cvtps2dq | Cvtpd2dq) {
            // MXCSR.RC must be nearest (00) for the ties-to-even FCVTNS to mirror CVTPS2DQ
            // (TURBO_SSE S2b: and CVTPD2DQ, whose scalar FCVTNS lanes round the same way).
            let asm = &mut self.asm;
            asm.emit(a64::ldr_imm(8, 9, 21, super::CTX_MXCSR));
            asm.emit(a64::ldr_imm(4, 9, 9, 0));
            asm.emit(a64::ubfx(false, 9, 9, 13, 2));
            asm.cbnz_to(false, 9, exit);
        }
        // The memory operand width of the general step (`source_access`): CVTPS2PD reads 8
        // unaligned bytes, the scalar forms their element, the packed ones a 16-byte operand.
        let mem_bytes: u32 = match kind {
            // TURBO_SSE S2b: CVTDQ2PD reads the two low doublewords (m64).
            Cvtps2pd | Cvtdq2pd => 8,
            Cvtss2sd => 4,
            Cvtsd2ss => 8,
            _ => 16,
        };
        let mut sreg = self.fp_load_source(src, mem_bytes);
        let dreg = Self::xmm_home(dst);
        if kind == Cvtps2pd && matches!(src, Sse3Source::Register(_)) {
            // Only the low two words participate: copy the home into v1 and clear the
            // rest there (the home itself must stay intact).
            self.asm.emit(a64::vorr(1, sreg, sreg));
            self.asm.emit(a64::fmov_x_d(9, 1));
            self.asm.emit(a64::fmov_d_x(1, 9));
            sreg = 1;
        }
        let scalar = matches!(kind, Cvtss2sd | Cvtsd2ss);
        if scalar {
            // The kept upper bits of the destination, ensured after any memory helper call.
            self.xmm_ensure(dst);
        }
        if !matches!(kind, Cvtpd2ps | Cvtpd2dq | Cvttpd2dq) {
            // The in-place kinds write the home directly; snapshot it for the tail.
            self.fp_preserve_home(dst);
        }
        self.asm.emit(a64::mrs_fpcr(14));
        self.asm.emit(a64::mrs_fpsr(15));
        self.asm.emit(a64::msr_fpsr(31));
        // The denormal-operand flag exists only on the widening/narrowing forms (the packed
        // integer conversions report Invalid and Precision only).
        let (flags_shape, nan_bail) = match kind {
            Cvtps2pd => (Some(SseFpShape::Packed32), true),
            Cvtpd2ps => (Some(SseFpShape::Packed64), true),
            Cvtss2sd => (Some(SseFpShape::Scalar32), true),
            Cvtsd2ss => (Some(SseFpShape::Scalar64), true),
            _ => (None, false),
        };
        match flags_shape {
            Some(shape) => {
                self.fp_operand_flags(shape, sreg, true);
                self.fp_reduce_flags(shape);
            }
            None => {
                self.asm.emit(a64::mov_reg(false, 17, XZR));
                self.asm.emit(a64::mov_reg(false, 10, XZR));
            }
        }
        self.asm.emit(a64::msr_fpsr(31));
        self.fp_set_rounding();
        match kind {
            Cvtps2pd => {
                self.asm.emit(a64::fcvtl2d(dreg, sreg));
            }
            Cvtpd2ps => {
                // Into the scratch (the finish zeroes the home's high quadword).
                self.asm.emit(a64::fcvtn2s(0, sreg));
            }
            Cvtss2sd => {
                self.asm.emit(a64::fcvt_d_s(2, sreg));
                self.asm.emit(a64::ins_d0(dreg, 2));
            }
            Cvtsd2ss => {
                self.asm.emit(a64::fcvt_s_d(2, sreg));
                self.asm.emit(a64::ins_s0(dreg, 2));
            }
            Cvtdq2ps => {
                self.asm.emit(a64::scvtf4s(dreg, sreg));
            }
            Cvtps2dq => {
                self.asm.emit(a64::fcvtns4s(dreg, sreg));
            }
            Cvttps2dq => {
                self.asm.emit(a64::fcvtzs4s(dreg, sreg));
            }
            // TURBO_SSE S2b: CVTDQ2PD is exact (a 32-bit integer in a binary64), so the
            // scalar SCVTF lanes set no flag; the two low doublewords leave v1.
            Cvtdq2pd => {
                let asm = &mut self.asm;
                asm.emit(a64::fmov_w_s(9, sreg));
                asm.emit(a64::dup_elem4s(2, sreg, 1));
                asm.emit(a64::fmov_w_s(10, 2));
                asm.emit(a64::scvtf_d_w(2, 9));
                asm.emit(a64::ins_d0(dreg, 2));
                asm.emit(a64::scvtf_d_w(2, 10));
                asm.emit(a64::ins_d(dreg, 2, 1));
            }
            // TURBO_SSE S2b: CVTPD2DQ/CVTTPD2DQ through the scalar converters (an invalid
            // lane sets the host status and `fp_finish` bails: the host saturates, x86
            // delivers the indefinite value). The high half zeroes in the finish.
            Cvtpd2dq | Cvttpd2dq => {
                let asm = &mut self.asm;
                let convert = |asm: &mut Asm, rd: u32, rn: u32| {
                    asm.emit(if kind == Cvtpd2dq {
                        a64::fcvtns_w_d(rd, rn)
                    } else {
                        a64::fcvtzs_w_d(rd, rn)
                    });
                };
                convert(asm, 9, sreg);
                asm.emit(a64::dup_d(2, sreg, 1));
                convert(asm, 10, 2);
                asm.emit(a64::fmov_s_w(0, 9));
                asm.emit(a64::fmov_s_w(2, 10));
                asm.emit(a64::ins_s(0, 2, 1));
            }
            _ => unreachable!("sse_form admits only the XMM conversions of the slice"),
        }
        self.fp_finish(
            dst,
            nan_bail,
            matches!(kind, Cvtpd2ps | Cvtpd2dq | Cvttpd2dq),
            !matches!(kind, Cvtpd2ps | Cvtpd2dq | Cvttpd2dq),
        );
    }

    /// The shared tail of the GP-conversion templates ([`Self::cvt_from_int`] /
    /// [`Self::cvt_to_int`]): the conversion ran in a cleared FPSR with the saved pair in
    /// x14/x15. Only the inexact bit (bit 4) commits, as MXCSR.PE; any other host status
    /// (an invalid conversion: the host saturates where x86 delivers the indefinite
    /// value) exits before the instruction with MXCSR and the destination untouched, and
    /// the general step decides it. The result is in T0.
    fn fp_finish_cvt(&mut self) {
        let exit = self.exit_before();
        let asm = &mut self.asm;
        asm.emit(a64::mrs_fpsr(13));
        asm.emit(a64::msr_fpcr(14));
        asm.emit(a64::msr_fpsr(15));
        asm.emit(a64::movz(false, 12, 0x10, 0));
        asm.emit(a64::and_reg(false, 11, 13, 12)); // IXC
        asm.emit(a64::bic_reg(false, 13, 13, 12));
        asm.cbnz_to(false, 13, exit);
        let skip = asm.label();
        asm.cbz_to(false, 11, skip);
        asm.emit(a64::ldr_imm(8, 14, 21, super::CTX_MXCSR));
        asm.emit(a64::ldr_imm(4, 13, 14, 0));
        asm.emit(a64::movz(false, 12, 0x20, 0));
        asm.emit(a64::orr_reg(false, 13, 13, 12));
        asm.emit(a64::str_imm(4, 13, 14, 0));
        asm.bind(skip);
    }

    /// TURBO_SSE S2b: `[`SseForm::FpComi`]` COMISS/UCOMISS/COMISD/UCOMISD. The MXCSR gate
    /// admits only the all-masked configuration, so the IE/DE the general step would
    /// commit cannot fault it: DE comes from [`Self::fp_operand_flags`] (a denormal
    /// operand with no NaN, as `compare_lane` reports), IE is a signaling NaN in either
    /// operand and, for the ordered COMI, any NaN. The relation is the host FCMP's NZCV
    /// (less: N; equal: Z; unordered: V; greater: none of them), remapped into the guest
    /// flags (SF/OF/AF cleared, PF set exactly when unordered).
    fn fp_comi(&mut self, ordered: bool, double: bool, dst: u8, src: Sse3Source) {
        let shape = if double {
            SseFpShape::Scalar64
        } else {
            SseFpShape::Scalar32
        };
        self.xmm_gate();
        let exit = self.exit_before();
        self.fp_mxcsr_gate(exit);
        let (dreg, sreg) = self.fp_load_binary(shape, dst, src);
        self.asm.emit(a64::mrs_fpcr(14));
        self.asm.emit(a64::mrs_fpsr(15));
        self.asm.emit(a64::msr_fpsr(31));
        self.fp_operand_flags(shape, dreg, true);
        self.fp_operand_flags(shape, sreg, false);
        self.fp_reduce_flags(shape);
        self.asm.emit(a64::msr_fpsr(31));
        {
            let asm = &mut self.asm;
            // x16 := the NaN mask (the XMM base is dead: both operands are in v0/v1 and
            // no helper call follows until the commit), x17 the DE bit. (x18 is the macOS
            // platform register and is never touched.)
            asm.emit(a64::mov_reg(true, 16, 10));
            if double {
                asm.emit(a64::fmov_x_d(9, dreg));
                asm.emit(a64::fmov_x_d(10, sreg));
            } else {
                asm.emit(a64::fmov_w_s(9, dreg));
                asm.emit(a64::fmov_w_s(10, sreg));
            }
            // x13 := any signaling NaN (magnitude past the infinity encoding, quiet bit clear).
            asm.emit(a64::movz(true, 13, 0, 0));
            let (mag_mask, inf, quiet): (u64, u64, u64) = if double {
                (
                    0x7fff_ffff_ffff_ffff,
                    0x7ff0_0000_0000_0000,
                    0x0008_0000_0000_0000,
                )
            } else {
                (0x7fff_ffff, 0x7f80_0000, 0x0040_0000)
            };
            for bits in [9u32, 10] {
                asm.mov_imm64(11, mag_mask);
                asm.emit(a64::and_reg(true, 11, bits, 11));
                asm.mov_imm64(12, inf);
                asm.emit(a64::subs_reg(true, XZR, 11, 12));
                asm.emit(a64::cset(true, 11, Cond::Gt));
                asm.mov_imm64(12, quiet);
                asm.emit(a64::tst_reg(true, bits, 12));
                asm.emit(a64::cset(true, 12, Cond::Eq));
                asm.emit(a64::and_reg(true, 11, 11, 12));
                asm.emit(a64::orr_reg(true, 13, 13, 11));
            }
            // x11 := the IE bit: any NaN for COMI, a signaling one for UCOMI.
            if ordered {
                asm.emit(a64::tst_reg(true, 16, 16));
            } else {
                asm.emit(a64::tst_reg(true, 13, 13));
            }
            asm.emit(a64::cset(true, 11, Cond::Ne));
            // x17 := MXCSR flags (DE | IE); the saved FPCR/FPSR go back.
            asm.emit(a64::orr_reg(false, 17, 17, 11));
            asm.emit(a64::msr_fpcr(14));
            asm.emit(a64::msr_fpsr(15));
            // The compare runs under a zeroed FPCR, not the restored one: FZ would flush
            // denormal inputs and corrupt the relation (verified on the host), and
            // FCMP ignores rounding, so zero is exact here. The restore above is
            // repeated after the compare for its FPSR side effects.
            asm.emit(a64::movz(true, 13, 0, 0));
            asm.emit(a64::msr_fpcr(13));
            asm.emit(if double {
                a64::fcmp_d(dreg, sreg)
            } else {
                a64::fcmp_s(dreg, sreg)
            });
            asm.emit(a64::mrs_nzcv(13));
            // x11 := unordered (V), x12 := ZF, x9 := CF, from the FCMP NZCV.
            asm.emit(a64::ubfx(false, 11, 13, 28, 1));
            asm.emit(a64::ubfx(false, 12, 13, 30, 1));
            asm.emit(a64::orr_reg(false, 12, 12, 11));
            asm.emit(a64::ubfx(false, 9, 13, 31, 1));
            asm.emit(a64::ubfx(false, 10, 13, 30, 1));
            asm.emit(a64::bic_reg(false, 9, 9, 10));
            asm.emit(a64::bic_reg(false, 9, 9, 11));
            asm.emit(a64::orr_reg(false, 9, 9, 11));
            // The FCMP's own host status (a signaling NaN sets IDC) does not leak.
            asm.emit(a64::msr_fpcr(14));
            asm.emit(a64::msr_fpsr(15));
            // Commit the MXCSR flags when there are any.
            let skip = asm.label();
            asm.cbz_to(false, 17, skip);
            asm.emit(a64::ldr_imm(8, 14, 21, super::CTX_MXCSR));
            asm.emit(a64::ldr_imm(4, 13, 14, 0));
            asm.emit(a64::orr_reg(false, 13, 13, 17));
            asm.emit(a64::str_imm(4, 13, 14, 0));
            asm.bind(skip);
            // The guest NZCV: ZF in Z, !CF in C, SF and OF clear.
            asm.emit(a64::movz(true, 13, 0, 0));
            asm.emit(a64::orr_reg_shift(true, 13, 13, 12, LSL, 30));
            asm.emit(a64::eor_imm(false, 10, 9, 1).unwrap());
            asm.emit(a64::orr_reg_shift(true, 13, 13, 10, LSL, 29));
            asm.emit(a64::msr_nzcv(13));
            // PF set exactly when unordered (even parity of x26's low byte), AF clear.
            asm.emit(a64::eor_imm(false, 26, 11, 1).unwrap());
            asm.emit(a64::movz(true, 27, 0, 0));
        }
        self.emit_defined(Defined {
            keep: 0,
            set: od_isa::ARITHMETIC_FLAGS,
        });
    }

    /// TURBO_SSE S2b: [`SseForm::CvtFromInt`] CVTSI2SS/CVTSI2SD: the operand (sign-extended
    /// from 32 bits) converted by SCVTF under the guest rounding (`fp_set_rounding`); only
    /// MXCSR.PE can arise, through [`Self::fp_finish_cvt`]. Element 0 of the destination
    /// is replaced, the bits above it kept.
    fn cvt_from_int(&mut self, double: bool, dst: u8, src: Operand) {
        self.xmm_gate();
        let exit = self.exit_before();
        self.fp_mxcsr_gate(exit);
        let size = match src {
            Operand::Register(view) => view.size(),
            Operand::Memory(mem) => mem.size,
            Operand::Immediate(_) => unreachable!("the decoder gives a register or memory source"),
        };
        self.source_value(src, T0, size, &[]);
        if size == OperandSize::Dword {
            self.asm.emit(a64::sbfx(true, T0, T0, 0, 32));
        }
        let exact = !double && matches!(src, Operand::Register(_)) && size == OperandSize::Dword;
        let done = exact.then(|| {
            let slow = self.asm.label();
            let done = self.asm.label();
            // Signed 25-bit integers are exactly representable as binary32. Neither
            // the range check nor SCVTF changes guest flags or host FP state.
            self.asm.emit(a64::sbfx(true, 13, T0, 0, 25));
            self.asm.emit(a64::eor_reg(true, 13, 13, T0));
            self.asm.cbnz_to(true, 13, slow);
            self.asm.emit(a64::scvtf_s_x(2, T0));
            self.asm.b_to(done);
            self.asm.bind(slow);
            done
        });
        self.asm.emit(a64::mrs_fpcr(14));
        self.asm.emit(a64::mrs_fpsr(15));
        self.asm.emit(a64::msr_fpsr(31));
        self.fp_set_rounding();
        self.asm.emit(if double {
            a64::scvtf_d_x(2, T0)
        } else {
            a64::scvtf_s_x(2, T0)
        });
        self.fp_finish_cvt();
        if let Some(done) = done {
            self.asm.bind(done);
        }
        // The destination was not ensured yet (the conversion above reads nothing of
        // it): ensure it now and insert element 0 into its home.
        self.xmm_ensure(dst);
        let dreg = Self::xmm_home(dst);
        if double {
            self.asm.emit(a64::ins_d0(dreg, 2));
        } else {
            self.asm.emit(a64::ins_s0(dreg, 2));
        }
        self.xmm_mark_dirty(dst);
    }

    /// TURBO_SSE S2b: [`SseForm::CvtToInt`] CVTSS2SI/CVTTSS2SI/CVTSD2SI/CVTTSD2SI. The
    /// rounded forms admit only MXCSR.RC = nearest (their FCVTNS lanes round ties to even
    /// whatever FPCR says); an invalid conversion bails in [`Self::fp_finish_cvt`] to the
    /// indefinite value of the general step. A 32-bit destination is zero-extended.
    fn cvt_to_int(&mut self, double: bool, truncate: bool, dst: RegisterView, src: Sse3Source) {
        self.xmm_gate();
        let exit = self.exit_before();
        self.fp_mxcsr_gate(exit);
        if !truncate {
            let asm = &mut self.asm;
            asm.emit(a64::ldr_imm(8, 15, 21, super::CTX_MXCSR));
            asm.emit(a64::ldr_imm(4, 15, 15, 0));
            asm.emit(a64::ubfx(false, 15, 15, 13, 2));
            asm.cbnz_to(false, 15, exit);
        }
        let sreg = self.fp_load_source(src, if double { 8 } else { 4 });
        self.asm.emit(a64::mrs_fpcr(14));
        self.asm.emit(a64::mrs_fpsr(15));
        self.asm.emit(a64::msr_fpsr(31));
        // A zeroed FPCR (FCVTNS/ZS ignore rounding; this only clears FZ, whose flush
        // would set FPSR bit 7 and bail in the tail — correct either way, but the
        // conversion then commits in generated code).
        self.asm.emit(a64::movz(true, 13, 0, 0));
        self.asm.emit(a64::msr_fpcr(13));
        let wide = dst.size() == OperandSize::Qword;
        self.asm.emit(match (double, wide, truncate) {
            (false, false, false) => a64::fcvtns_w_s(T0, sreg),
            (false, false, true) => a64::fcvtzs_w_s(T0, sreg),
            (false, true, false) => a64::fcvtns_x_s(T0, sreg),
            (false, true, true) => a64::fcvtzs_x_s(T0, sreg),
            (true, false, false) => a64::fcvtns_w_d(T0, sreg),
            (true, false, true) => a64::fcvtzs_w_d(T0, sreg),
            (true, true, false) => a64::fcvtns_x_d(T0, sreg),
            (true, true, true) => a64::fcvtzs_x_d(T0, sreg),
        });
        self.fp_finish_cvt();
        self.store_reg(T0, dst, true);
    }

    /// TURBO_SSE S2b: [`SseForm::FpApprox`] RCP/RSQRT, lane by lane in scalar registers:
    /// the class fixups of `reciprocal_sse_raw` / `reciprocal_sqrt_sse_raw` (zero and
    /// subnormal to same-sign infinity, infinity to same-sign zero resp. the indefinite
    /// QNaN resp. zero, a NaN preserved resp. quieted, a magnitude at or above 2^126 to
    /// same-sign zero for RCP, a negative normal to the indefinite QNaN for RSQRT), and
    /// the exact IEEE `1/x` (resp. `1/sqrt(x)`, the reference composition) for a normal
    /// operand, under a nearest FPCR. No FDIV/FSQRT here can raise: each runs only on a
    /// positive normal (RSQRT) or a nonzero normal below the threshold (RCP) whose
    /// reciprocal is a normal. No MXCSR flag exists for these forms.
    fn fp_approx(&mut self, rsqrt: bool, scalar: bool, dst: u8, src: Sse3Source) {
        self.xmm_gate();
        let exit = self.exit_before();
        self.fp_mxcsr_gate(exit);
        let sreg = self.fp_load_source(src, if scalar { 4 } else { 16 });
        let dreg = Self::xmm_home(dst);
        if scalar {
            // The destination above element 0 is kept: ensure it after the source load.
            self.xmm_ensure(dst);
        }
        // The packed form overwrites all four lanes below, so the home needs no load.
        self.asm.emit(a64::mrs_fpcr(14));
        self.asm.emit(a64::mrs_fpsr(15));
        self.asm.emit(a64::msr_fpsr(31));
        self.asm.emit(a64::movz(true, 13, 0, 0));
        self.asm.emit(a64::msr_fpcr(13));
        // s3 := 1.0f, the FDIV numerator of every lane.
        self.asm.mov_imm32(13, 0x3f80_0000);
        self.asm.emit(a64::fmov_s_w(3, 13));
        // The lane classification compares with flag-setting instructions: the guest
        // NZCV (in the host register) is saved in x16 and restored at the end (the XMM
        // base in x16 is dead by then and reloaded for the store).
        self.asm.emit(a64::mrs_nzcv(16));
        let count = if scalar { 1 } else { 4 };
        for lane in 0..count {
            let done = self.asm.label();
            let inf_nan = self.asm.label();
            let inf_case = self.asm.label();
            let pos_inf_zero = self.asm.label();
            let zero_sub = self.asm.label();
            let normal = self.asm.label();
            let sqrt_fdiv = self.asm.label();
            let sign_zero = self.asm.label();
            let asm = &mut self.asm;
            asm.emit(a64::dup_elem4s(2, sreg, lane));
            asm.emit(a64::fmov_w_s(9, 2));
            asm.emit(a64::lsr_imm(false, 10, 9, 23));
            asm.emit(a64::and_imm(false, 10, 10, 0xff).unwrap());
            asm.emit(a64::subs_imm(false, XZR, 10, 255, false));
            asm.b_cond_to(Cond::Eq, inf_nan);
            asm.emit(a64::subs_imm(false, XZR, 10, 0, false));
            asm.b_cond_to(Cond::Eq, zero_sub);
            asm.b_to(normal);
            // Infinity (fraction zero) or NaN.
            asm.bind(inf_nan);
            asm.mov_imm32(11, 0x007f_ffff);
            asm.emit(a64::tst_reg(false, 9, 11));
            asm.b_cond_to(Cond::Eq, inf_case);
            // NaN: a quiet one is itself, a signaling one is quieted (payload kept).
            asm.tbnz_to(9, 22, done);
            asm.emit(a64::orr_imm(false, 9, 9, 0x0040_0000).unwrap());
            asm.b_to(done);
            // Infinity: RCP gives same-sign zero; RSQRT positive zero resp. the
            // indefinite QNaN.
            asm.bind(inf_case);
            if rsqrt {
                asm.tbz_to(9, 31, pos_inf_zero);
                asm.mov_imm32(9, 0xffc0_0000);
                asm.b_to(done);
                asm.bind(pos_inf_zero);
                asm.emit(a64::movz(true, 9, 0, 0));
                asm.b_to(done);
            } else {
                asm.emit(a64::lsr_imm(false, 9, 9, 31));
                asm.emit(a64::lsl_imm(false, 9, 9, 31));
                asm.b_to(done);
            }
            // Zero or subnormal: same-sign infinity.
            asm.bind(zero_sub);
            asm.emit(a64::lsr_imm(false, 11, 9, 31));
            asm.emit(a64::lsl_imm(false, 11, 11, 31));
            asm.mov_imm32(12, 0x7f80_0000);
            asm.emit(a64::orr_reg(false, 9, 11, 12));
            asm.b_to(done);
            // Normal:
            asm.bind(normal);
            if rsqrt {
                // A negative normal is the indefinite QNaN; a positive one composes
                // FSQRT then the exact reciprocal.
                asm.tbz_to(9, 31, sqrt_fdiv);
                asm.mov_imm32(9, 0xffc0_0000);
                asm.b_to(done);
                asm.bind(sqrt_fdiv);
            } else {
                // |x| >= 2^126: same-sign zero (the reference's measured threshold).
                asm.mov_imm32(11, 0x7fff_ffff);
                asm.emit(a64::and_reg(false, 11, 9, 11));
                asm.mov_imm32(12, 0x7e80_0000);
                asm.emit(a64::subs_reg(false, XZR, 11, 12));
                asm.b_cond_to(Cond::Hs, sign_zero);
            }
            if rsqrt {
                asm.emit(a64::fsqrt_s(2, 2));
            }
            asm.emit(a64::fdiv_s(2, 3, 2));
            asm.emit(a64::fmov_w_s(9, 2));
            asm.b_to(done);
            asm.bind(sign_zero);
            asm.emit(a64::lsr_imm(false, 9, 9, 31));
            asm.emit(a64::lsl_imm(false, 9, 9, 31));
            asm.bind(done);
            asm.emit(a64::fmov_s_w(2, 9));
            asm.emit(a64::ins_s(dreg, 2, lane));
        }
        self.asm.emit(a64::msr_fpcr(14));
        self.asm.emit(a64::msr_fpsr(15));
        self.asm.emit(a64::msr_nzcv(16));
        self.xmm_mark_dirty(dst);
    }

    /// REG-PIN stage 4: the host address of a 16-byte aligned source operand into x13 (`#GP(0)`
    /// for an unaligned one and every access the memory helper does not take leave before the
    /// instruction), and the XMM base into x16 again.
    fn m128_source(&mut self, mem: &MemoryOperand) {
        self.address(mem, false);
        self.aligned128();
        self.host128(false);
        self.xmm_reload();
    }

    /// S7-32 J1a: the shift of [`SseForm::ShiftImm`] of the XMM register at `at` (from x16) by
    /// `count`, known at translation: on its two quadwords (x9 low, x10 high), each element
    /// independently.
    fn xmm_shift(&mut self, kind: XmmShift, at: i32, count: u32) {
        let asm = &mut self.asm;
        match kind {
            XmmShift::Left { bits } | XmmShift::Right { bits } => {
                if count >= bits {
                    asm.emit(a64::stp(XZR, XZR, 16, at));
                    return;
                }
                if count == 0 {
                    return;
                }
                let left = matches!(kind, XmmShift::Left { .. });
                // The bits of each element that stay its own after the shift (the ones a shift of
                // the whole quadword brings in from the next element are cleared).
                let element = if bits == 64 {
                    u64::MAX
                } else {
                    (1u64 << bits) - 1
                };
                let kept = if left {
                    (element << count) & element
                } else {
                    element >> count
                };
                let mask = (0..64 / bits).fold(0u64, |mask, lane| mask | kept << (bits * lane));
                asm.emit(a64::ldp(T0, T1, 16, at));
                for r in [T0, T1] {
                    asm.emit(if left {
                        a64::lsl_imm(true, r, r, count)
                    } else {
                        a64::lsr_imm(true, r, r, count)
                    });
                    if bits != 64 {
                        match a64::and_imm(true, r, r, mask) {
                            Some(word) => asm.emit(word),
                            None => {
                                asm.mov_imm64(13, mask);
                                asm.emit(a64::and_reg(true, r, r, 13));
                            }
                        }
                    }
                }
                asm.emit(a64::stp(T0, T1, 16, at));
            }
            XmmShift::Arith { bits } => {
                if count == 0 {
                    return;
                }
                // A count of the width or more fills each element with its sign bit, as a shift by
                // width - 1 does.
                let c = count.min(bits - 1);
                asm.emit(a64::ldp(T0, T1, 16, at));
                for (source, result) in [(T0, 14), (T1, 15)] {
                    for lane in 0..64 / bits {
                        asm.emit(a64::sbfx(true, 13, source, bits * lane + c, bits - c));
                        asm.emit(a64::bfi(true, result, 13, bits * lane, bits));
                    }
                }
                asm.emit(a64::stp(14, 15, 16, at));
            }
            XmmShift::RightBytes | XmmShift::LeftBytes => {
                if count >= 16 {
                    asm.emit(a64::stp(XZR, XZR, 16, at));
                    return;
                }
                if count == 0 {
                    return;
                }
                let right = kind == XmmShift::RightBytes;
                if count >= 8 {
                    // One quadword moves into the other, the vacated one is cleared.
                    let shift = 8 * (count - 8);
                    let from = if right { at + 8 } else { at };
                    asm.emit(a64::ldr_imm(8, T0, 16, from as u32));
                    if shift != 0 {
                        asm.emit(if right {
                            a64::lsr_imm(true, T0, T0, shift)
                        } else {
                            a64::lsl_imm(true, T0, T0, shift)
                        });
                    }
                    asm.emit(if right {
                        a64::stp(T0, XZR, 16, at)
                    } else {
                        a64::stp(XZR, T0, 16, at)
                    });
                    return;
                }
                let shift = 8 * count;
                asm.emit(a64::ldp(T0, T1, 16, at));
                if right {
                    // low = (high:low) >> shift, high >>= shift.
                    asm.emit(a64::extr(true, T0, T1, T0, shift));
                    asm.emit(a64::lsr_imm(true, T1, T1, shift));
                } else {
                    // high = (high:low) >> (64 - shift), low <<= shift.
                    asm.emit(a64::extr(true, T1, T1, T0, 64 - shift));
                    asm.emit(a64::lsl_imm(true, T0, T0, shift));
                }
                asm.emit(a64::stp(T0, T1, 16, at));
            }
        }
    }

    // ---- instructions -----------------------------------------------------------------------

    fn source_value(&mut self, operand: Operand, rd: u32, size: OperandSize, save: &'static [u32]) {
        match operand {
            Operand::Register(view) => self.load_reg(rd, view),
            Operand::Immediate(value) => self.mov_imm(rd, value & size.mask()),
            Operand::Memory(mem) => {
                self.segmented_address(&mem, mem.segment);
                self.load_mem(size_bytes(mem.size), rd, save);
            }
        }
    }

    fn emit_insn(&mut self, insn: &Instruction, live_after: u8) -> bool {
        if let Some((load, mem)) = mxcsr_form(insn) {
            return self.emit_mxcsr(load, mem);
        }
        if let Some(form) = sse_form(insn) {
            return self.emit_sse(form);
        }
        // TURBO_SSE S3: these forms call a Rust helper (the port, divide, REP and system
        // helpers), which clobbers the XMM homes: flush and invalidate first.
        if matches!(
            insn.operation,
            Operation::Rdtsc
                | Operation::Divide { .. }
                | Operation::RepMovs { .. }
                | Operation::RepStos { .. }
                | Operation::RepCmps { .. }
                | Operation::RepneCmps { .. }
                | Operation::RepneCmpsbAddr32
                | Operation::RepneCmpsWdqAddr32 { .. }
                | Operation::RepScas { .. }
                | Operation::RepneScas { .. }
                | Operation::RepneScasbAddr32
                | Operation::RepneScasWdqAddr32 { .. }
                | Operation::RepLods { .. }
                | Operation::WriteControl { cr: 8, .. }
                | Operation::Sti
                | Operation::InAlDx
                | Operation::OutDxAl
                | Operation::InAlImm8 { .. }
                | Operation::OutImm8Al { .. }
        ) {
            self.xmm_flush_invalidate();
        }
        let size = insn.operand_size;
        match insn.operation {
            Operation::Arithmetic { kind, dst, src } => self.alu(
                AluKind::Arith(kind),
                dst,
                src,
                size,
                false,
                false,
                live_after,
            ),
            Operation::Logic { kind, dst, src } => self.alu(
                AluKind::Logic(kind),
                dst,
                src,
                size,
                false,
                false,
                live_after,
            ),
            Operation::Shift {
                kind,
                dst,
                source,
                count,
                ..
            } if shift_any_admitted(insn) => {
                let source = match source {
                    Some(Operand::Register(view)) => Some(view),
                    _ => None,
                };
                self.shift_any(kind, dst, source, count, size);
                true
            }
            Operation::Shift {
                kind: kind @ (ShiftKind::Shld | ShiftKind::Shrd),
                dst: Operand::Register(view),
                source: Some(Operand::Register(source)),
                count: Operand::Immediate(count),
                ..
            } => {
                let x64 = size == OperandSize::Qword;
                let width = size_bytes(size) * 8;
                let c = (count as u32) & if width == 64 { 0x3f } else { 0x1f };
                if c == 0 {
                    if size == OperandSize::Dword {
                        self.load_reg(T0, view);
                        self.store_reg(T0, view, true);
                    }
                    return true;
                }
                let live = live_after & (F_CF | F_PF | F_ZF | F_SF | F_OF) != 0;
                self.load_reg(T0, view);
                self.load_reg(T1, source);
                let asm = &mut self.asm;
                let r = if live { 26 } else { T2 };
                if kind == ShiftKind::Shld {
                    asm.emit(a64::extr(x64, r, T0, T1, width - c));
                } else {
                    asm.emit(a64::extr(x64, r, T1, T0, c));
                }
                if live {
                    if kind == ShiftKind::Shld {
                        asm.emit(a64::ubfx(x64, 13, T0, width - c, 1));
                    } else {
                        asm.emit(a64::ubfx(x64, 13, T0, c - 1, 1));
                    }
                    if c != 1 {
                        asm.emit(a64::mrs_nzcv(17));
                    }
                    asm.emit(a64::tst_reg(x64, 26, 26));
                    asm.emit(a64::eor_imm(false, 14, 13, 1).unwrap());
                    if c == 1 {
                        if kind == ShiftKind::Shld {
                            asm.emit(a64::lsr_imm(x64, 15, 26, width - 1));
                            asm.emit(a64::eor_reg(false, 15, 15, 13));
                        } else {
                            asm.emit(a64::lsr_imm(x64, 15, T0, width - 1));
                            asm.emit(a64::lsr_imm(x64, 16, 26, width - 1));
                            asm.emit(a64::eor_reg(false, 15, 15, 16));
                        }
                        asm.emit(a64::orr_reg_shift(false, 14, 15, 14, LSL, 1));
                        asm.emit(a64::rmif(14, 0, 3));
                    } else {
                        asm.emit(a64::rmif(14, 63, 2));
                        asm.emit(a64::rmif(17, 28, 1));
                    }
                    asm.emit(a64::mov_reg(true, T2, 26));
                }
                self.store_reg(T2, view, size == OperandSize::Dword);
                true
            }
            Operation::Shift {
                kind,
                dst: Operand::Register(view),
                count: Operand::Immediate(count),
                ..
            } if matches!(size, OperandSize::Byte | OperandSize::Word) => {
                // 8/16-bit SHL/SHR/SAR by 1..width-1 (the plan admits nothing else).
                let width = size_bytes(size) * 8;
                let c = (count as u32) & 0x1f;
                if c == 0 {
                    return true;
                }
                let live = live_after & (F_CF | F_PF | F_ZF | F_SF | F_OF) != 0;
                self.load_reg(T0, view);
                let asm = &mut self.asm;
                let r = if live { 26 } else { T2 };
                match kind {
                    ShiftKind::Shl => {
                        asm.emit(a64::lsl_imm(false, r, T0, c));
                        asm.emit(a64::and_imm(false, r, r, (1u64 << width) - 1).unwrap());
                    }
                    ShiftKind::Shr => asm.emit(a64::lsr_imm(false, r, T0, c)),
                    _ => {
                        // Arithmetic: sign-extend the narrow value first.
                        asm.emit(a64::sbfx(false, r, T0, 0, width));
                        asm.emit(a64::asr_imm(false, r, r, c));
                        asm.emit(a64::and_imm(false, r, r, (1u64 << width) - 1).unwrap());
                    }
                }
                if live {
                    match kind {
                        ShiftKind::Shl => asm.emit(a64::ubfx(false, 13, T0, width - c, 1)),
                        ShiftKind::Shr => asm.emit(a64::ubfx(false, 13, T0, c - 1, 1)),
                        _ => {
                            asm.emit(a64::sbfx(false, 13, T0, 0, width));
                            asm.emit(a64::asr_imm(false, 13, 13, c - 1));
                            asm.emit(a64::and_imm(false, 13, 13, 1).unwrap());
                        }
                    }
                    if c != 1 {
                        asm.emit(a64::mrs_nzcv(17));
                    }
                    asm.emit(a64::lsl_imm(false, 14, 26, 32 - width));
                    asm.emit(a64::tst_reg(false, 14, 14));
                    asm.emit(a64::eor_imm(false, 14, 13, 1).unwrap());
                    if c == 1 {
                        match kind {
                            ShiftKind::Shl => {
                                asm.emit(a64::lsr_imm(false, 15, 26, width - 1));
                                asm.emit(a64::eor_reg(false, 15, 15, 13));
                            }
                            ShiftKind::Shr => asm.emit(a64::ubfx(false, 15, T0, width - 1, 1)),
                            _ => asm.emit(a64::movz(false, 15, 0, 0)),
                        }
                        asm.emit(a64::orr_reg_shift(false, 14, 15, 14, LSL, 1));
                        asm.emit(a64::rmif(14, 0, 3));
                    } else {
                        asm.emit(a64::rmif(14, 63, 2));
                        asm.emit(a64::rmif(17, 28, 1));
                    }
                    asm.emit(a64::mov_reg(true, T2, 26));
                }
                self.store_reg(T2, view, true);
                true
            }
            Operation::Shift {
                kind,
                dst: Operand::Register(view),
                count: Operand::Immediate(count),
                ..
            } => {
                let x64 = size == OperandSize::Qword;
                let width = size_bytes(size) * 8;
                let c = (count as u32) & if width == 64 { 0x3f } else { 0x1f };
                if c == 0 {
                    // No flag, but the destination is written (a dword one zero-extends).
                    if size == OperandSize::Dword {
                        self.load_reg(T0, view);
                        self.store_reg(T0, view, true);
                    }
                    return true;
                }
                if matches!(kind, ShiftKind::Rol | ShiftKind::Ror) {
                    let live = live_after & (F_CF | F_OF) != 0;
                    let out = self.full_dst(view);
                    let source = self.operand_in(view, T0);
                    let target = out.unwrap_or(T2);
                    let asm = &mut self.asm;
                    let rotate = if kind == ShiftKind::Rol { width - c } else { c };
                    asm.emit(a64::ror_imm(x64, target, source, rotate));
                    if live {
                        // CF: ROL the low bit of the result, ROR its high bit.
                        if kind == ShiftKind::Rol {
                            asm.emit(a64::and_imm(false, 13, target, 1).unwrap());
                        } else {
                            asm.emit(a64::lsr_imm(x64, 13, target, width - 1));
                        }
                        asm.emit(a64::eor_imm(false, 14, 13, 1).unwrap());
                        if c == 1 {
                            if kind == ShiftKind::Rol {
                                asm.emit(a64::lsr_imm(x64, 15, target, width - 1));
                                asm.emit(a64::eor_reg(false, 15, 15, 13));
                            } else {
                                asm.emit(a64::lsr_imm(x64, 15, target, width - 1));
                                asm.emit(a64::ubfx(x64, 16, target, width - 2, 1));
                                asm.emit(a64::eor_reg(false, 15, 15, 16));
                            }
                            asm.emit(a64::orr_reg_shift(false, 14, 15, 14, LSL, 1));
                            asm.emit(a64::rmif(14, 0, 3));
                        } else {
                            asm.emit(a64::rmif(14, 63, 2));
                        }
                    }
                    if out.is_none() {
                        self.store_reg(T2, view, size == OperandSize::Dword);
                    }
                    return true;
                }
                let live = live_after & (F_CF | F_PF | F_ZF | F_SF | F_OF) != 0;
                let out = self.full_dst(view);
                let source = self.operand_in(view, T0);
                let target = out.unwrap_or(T2);
                let asm = &mut self.asm;
                let r = if live { 26 } else { target };
                match kind {
                    ShiftKind::Shl => asm.emit(a64::lsl_imm(x64, r, source, c)),
                    ShiftKind::Shr => asm.emit(a64::lsr_imm(x64, r, source, c)),
                    _ => asm.emit(a64::asr_imm(x64, r, source, c)),
                }
                if live {
                    // CF: the last bit out.
                    match kind {
                        ShiftKind::Shl => asm.emit(a64::ubfx(x64, 13, source, width - c, 1)),
                        _ => asm.emit(a64::ubfx(x64, 13, source, c - 1, 1)),
                    }
                    if c != 1 {
                        asm.emit(a64::mrs_nzcv(17));
                    }
                    asm.emit(a64::tst_reg(x64, 26, 26));
                    // C (ARM sense) = !CF: bit 1 of x14.
                    asm.emit(a64::eor_imm(false, 14, 13, 1).unwrap());
                    if c == 1 {
                        // OF into bit 0.
                        match kind {
                            ShiftKind::Shl => {
                                // MSB(result) ^ CF
                                asm.emit(a64::lsr_imm(x64, 15, 26, width - 1));
                                asm.emit(a64::eor_reg(false, 15, 15, 13));
                            }
                            ShiftKind::Shr => asm.emit(a64::lsr_imm(x64, 15, source, width - 1)),
                            _ => asm.emit(a64::movz(false, 15, 0, 0)),
                        }
                        asm.emit(a64::orr_reg_shift(false, 14, 15, 14, LSL, 1));
                        asm.emit(a64::rmif(14, 0, 3));
                    } else {
                        asm.emit(a64::rmif(14, 63, 2));
                        asm.emit(a64::rmif(17, 28, 1));
                    }
                    asm.emit(a64::mov_reg(true, target, 26));
                }
                if out.is_none() {
                    self.store_reg(T2, view, size == OperandSize::Dword);
                }
                true
            }
            Operation::Shift {
                kind: kind @ (ShiftKind::Rol | ShiftKind::Ror),
                dst: Operand::Register(view),
                count: Operand::Register(count_view),
                ..
            } => {
                self.rotate_by_cl(kind, view, count_view, size);
                true
            }
            Operation::Shift {
                kind,
                dst: Operand::Register(view),
                count: Operand::Register(count_view),
                ..
            } if matches!(size, OperandSize::Byte | OperandSize::Word) => {
                self.narrow_shift_by_cl(kind, view, count_view, size);
                true
            }
            Operation::Shift {
                kind,
                dst: Operand::Register(view),
                count: Operand::Register(count_view),
                ..
            } => {
                let x64 = size == OperandSize::Qword;
                let width = size_bytes(size) * 8;
                if self.defined_dead && live_after & (F_CF | F_PF | F_ZF | F_SF | F_OF) == 0 {
                    // Nothing reads the flags this shift writes or their definedness (AF keeps
                    // its value): the result only. The host shift takes the count modulo the
                    // width, as the masked count of the instruction; a count of 0 writes the
                    // destination unchanged (a dword one zero-extended).
                    self.load_reg(T0, view);
                    self.load_reg(13, count_view);
                    self.asm.emit(match kind {
                        ShiftKind::Shl => a64::lslv(x64, T2, T0, 13),
                        ShiftKind::Shr => a64::lsrv(x64, T2, T0, 13),
                        _ => a64::asrv(x64, T2, T0, 13),
                    });
                    self.store_reg(T2, view, size == OperandSize::Dword);
                    return true;
                }
                // The composition so far is applied first: this one is decided at run time.
                let defined = self.defined;
                self.emit_defined(defined);
                self.defined = Defined::IDENTITY;
                self.load_reg(T0, view);
                self.load_reg(13, count_view);
                let zero = self.asm.label();
                let done = self.asm.label();
                let asm = &mut self.asm;
                asm.emit(a64::and_imm(false, 13, 13, u64::from(width - 1)).unwrap());
                asm.cbz_to(false, 13, zero);
                asm.emit(a64::mrs_nzcv(17));
                match kind {
                    ShiftKind::Shl => {
                        asm.emit(a64::lslv(x64, 26, T0, 13));
                        // CF = bit (width - c): shift right by (width - c) mod width.
                        asm.emit(a64::sub_reg(false, 14, XZR, 13, LSL, 0));
                        asm.emit(a64::lsrv(x64, 15, T0, 14));
                    }
                    ShiftKind::Shr => {
                        asm.emit(a64::lsrv(x64, 26, T0, 13));
                        asm.emit(a64::sub_imm(false, 14, 13, 1, false));
                        asm.emit(a64::lsrv(x64, 15, T0, 14));
                    }
                    _ => {
                        asm.emit(a64::asrv(x64, 26, T0, 13));
                        asm.emit(a64::sub_imm(false, 14, 13, 1, false));
                        asm.emit(a64::lsrv(x64, 15, T0, 14));
                    }
                }
                asm.emit(a64::and_imm(false, 15, 15, 1).unwrap());
                // OF of a count of 1 (x16), the old OF (x17).
                match kind {
                    ShiftKind::Shl => {
                        asm.emit(a64::lsr_imm(x64, 16, 26, width - 1));
                        asm.emit(a64::eor_reg(false, 16, 16, 15));
                    }
                    ShiftKind::Shr => asm.emit(a64::lsr_imm(x64, 16, T0, width - 1)),
                    _ => asm.emit(a64::movz(false, 16, 0, 0)),
                }
                asm.emit(a64::ubfx(false, 17, 17, 28, 1));
                asm.emit(a64::subs_imm(false, XZR, 13, 1, false));
                asm.emit(a64::csel(false, 16, 16, 17, Cond::Eq));
                // Definedness: a count of 1 defines OF, a larger one makes it undefined; AF is
                // undefined either way.
                let arith = od_isa::ARITHMETIC_FLAGS;
                let one = ((0x80u64 | 0x40 | 0x4 | 0x1 | 0x800) & arith) as u32; // SF ZF PF CF OF
                let many = ((0x80u64 | 0x40 | 0x4 | 0x1) & arith) as u32; // SF ZF PF CF
                asm.mov_imm32(T1, one);
                asm.emit(a64::orr_reg(false, T1, 24, T1));
                asm.mov_imm32(T2, 0x10);
                asm.emit(a64::bic_reg(false, T1, T1, T2));
                asm.mov_imm32(T2, many);
                asm.emit(a64::orr_reg(false, T2, 24, T2));
                asm.mov_imm32(12, 0x10 | 0x800);
                asm.emit(a64::bic_reg(false, T2, T2, 12));
                asm.emit(a64::csel(false, 24, T1, T2, Cond::Eq));
                // N, Z from the result; C = !CF, V = OF.
                asm.emit(a64::tst_reg(x64, 26, 26));
                asm.emit(a64::eor_imm(false, 14, 15, 1).unwrap());
                asm.emit(a64::orr_reg_shift(false, 14, 16, 14, LSL, 1));
                asm.emit(a64::rmif(14, 0, 3));
                asm.emit(a64::mov_reg(true, T2, 26));
                asm.b_to(done);
                asm.bind(zero);
                asm.emit(a64::mov_reg(true, T2, T0));
                asm.bind(done);
                self.store_reg(T2, view, size == OperandSize::Dword);
                true
            }
            _ => self.emit_rest(insn, live_after, size),
        }
    }

    /// S7-32 J1d (plan J1d-1, D8): ROL/ROR r32/r64, CL (SDM Vol. 2B "RCL/RCR/ROL/ROR — Rotate",
    /// Operation and Flags Affected; the general step's `shift_result`). The count is masked to 5
    /// bits (6 with REX.W). A count of 0 changes no flag and writes the destination unchanged (a
    /// dword one zero-extended, as the general step's write). Otherwise CF is the low (ROL) or the
    /// high (ROR) bit of the result; OF only for a count of 1 (ROL: the high bit of the result
    /// XOR CF; ROR: the XOR of its two high bits), for another count OF keeps its value and becomes
    /// undefined; SF, ZF, AF and PF keep their values and definedness. The definedness is decided at
    /// run time (as SHL by CL): the composition so far is applied first. NZCV is not touched before
    /// the flags are set (the compares are `cbz`/`cbnz`): only C and V are inserted.
    fn rotate_by_cl(
        &mut self,
        kind: ShiftKind,
        view: RegisterView,
        count_view: RegisterView,
        size: OperandSize,
    ) {
        const CF: u32 = 0x1;
        const OF: u32 = 0x800;
        debug_assert!(
            matches!(kind, ShiftKind::Rol | ShiftKind::Ror)
                && matches!(size, OperandSize::Dword | OperandSize::Qword),
            "the plan admits ROL/ROR by CL at 32 and 64 bits only"
        );
        let x64 = size == OperandSize::Qword;
        let width = size_bytes(size) * 8;
        let defined = self.defined;
        self.emit_defined(defined);
        self.defined = Defined::IDENTITY;
        self.load_reg(T0, view);
        self.load_reg(13, count_view);
        let zero = self.asm.label();
        let many = self.asm.label();
        let done = self.asm.label();
        let asm = &mut self.asm;
        asm.emit(a64::and_imm(false, 13, 13, u64::from(width - 1)).unwrap());
        asm.cbz_to(false, 13, zero);
        if kind == ShiftKind::Rol {
            // RORV takes the count modulo the width: ROL by c is ROR by -c.
            asm.emit(a64::sub_reg(false, 14, XZR, 13, LSL, 0));
            asm.emit(a64::rorv(x64, T2, T0, 14));
            asm.emit(a64::and_imm(false, 15, T2, 1).unwrap());
        } else {
            asm.emit(a64::rorv(x64, T2, T0, 13));
            asm.emit(a64::lsr_imm(x64, 15, T2, width - 1));
        }
        // C (the AArch64 sense) = !CF, in bit 0.
        asm.emit(a64::eor_imm(false, 14, 15, 1).unwrap());
        asm.emit(a64::sub_imm(false, 16, 13, 1, false));
        asm.cbnz_to(false, 16, many);
        // A count of 1: OF in bit 0, !CF in bit 1; C and V inserted, CF and OF defined.
        asm.emit(a64::lsr_imm(x64, 16, T2, width - 1));
        if kind == ShiftKind::Rol {
            asm.emit(a64::eor_reg(false, 16, 16, 15));
        } else {
            asm.emit(a64::ubfx(x64, 17, T2, width - 2, 1));
            asm.emit(a64::eor_reg(false, 16, 16, 17));
        }
        asm.emit(a64::orr_reg_shift(false, 14, 16, 14, LSL, 1));
        asm.emit(a64::rmif(14, 0, 3));
        asm.mov_imm32(T1, CF | OF);
        asm.emit(a64::orr_reg(false, 24, 24, T1));
        asm.b_to(done);
        // A larger count: C inserted, CF defined, OF undefined (its value kept in V).
        asm.bind(many);
        asm.emit(a64::rmif(14, 63, 2));
        asm.emit(a64::orr_imm(false, 24, 24, u64::from(CF)).unwrap());
        asm.emit(a64::and_imm(false, 24, 24, u64::from(!OF)).unwrap());
        asm.b_to(done);
        asm.bind(zero);
        asm.emit(a64::mov_reg(true, T2, T0));
        asm.bind(done);
        self.store_reg(T2, view, size == OperandSize::Dword);
    }

    /// REG-PIN stage 4: the shifts of `shift_any_admitted` (SDM Vol. 2B "SAL/SAR/SHL/SHR",
    /// "RCL/RCR/ROL/ROR", "SHLD", "SHRD"; the general step's `exec_shift` and `shift_result`, and
    /// `flag_effects_for_count` for the definedness).
    ///
    /// The count is masked to 5 bits (6 at 64 bits); a rotate of 8 or 16 bits by more than the
    /// width rotates by the count modulo the width (a 32-bit rotate of the value repeated). The
    /// destination is read, the result computed, and the destination written even for a count
    /// of 0 (the general step writes a memory destination back unchanged, which can fault, and
    /// zero-extends a dword register); only then the flags change, so that every exit (a refused
    /// load or store, a narrow SHL/SHR/SAR by CL of the width or more) leaves before the
    /// instruction with the flags as they were. A count of 0 changes no flag. Otherwise: SHL, SHR,
    /// SAR, SHLD and SHRD set SF, ZF and PF from the result and CF to the last bit shifted out,
    /// OF only for a count of 1 (SHL, SHLD: the high bit of the result XOR CF; SHR: the high bit of
    /// the source; SAR: 0; SHRD: the high bits of the source and the result XORed), for another
    /// count OF keeps its value and becomes undefined; AF keeps its value and becomes undefined.
    /// ROL and ROR set CF (the low, or the high, bit of the result) and OF for a count of 1 (ROL:
    /// the high bit of the result XOR CF; ROR: the XOR of its two high bits), for another count OF
    /// keeps its value and becomes undefined; SF, ZF, AF and PF stay as they are. RCL and RCR
    /// rotate through the carry by a single-step loop (the CF out is saved across the
    /// destination store); their OF for a count of 1 is ROL's and ROR's formulas
    /// respectively, and a dynamic narrow count that is a nonzero multiple of width + 1
    /// leaves before the instruction (CF's definedness is the general step's there). With a
    /// count in CL the definedness is decided at run time (the composition so far applied
    /// first, as SHL
    /// r32 by CL); with an immediate `effects_of` gives it.
    fn shift_any(
        &mut self,
        kind: ShiftKind,
        dst: Operand,
        source: Option<RegisterView>,
        count: Operand,
        size: OperandSize,
    ) {
        const CF: u32 = 0x1;
        const PF: u32 = 0x4;
        const AF: u32 = 0x10;
        const ZF: u32 = 0x40;
        const SF: u32 = 0x80;
        const OF: u32 = 0x800;
        let x64 = size == OperandSize::Qword;
        let bytes = size_bytes(size);
        let width = bytes * 8;
        let narrow = width < 32;
        let mask = if x64 { u64::MAX } else { (1u64 << width) - 1 };
        let count_mask = if x64 { 0x3f } else { 0x1f };
        let rotate = matches!(kind, ShiftKind::Rol | ShiftKind::Ror);
        let through_carry = matches!(kind, ShiftKind::Rcl | ShiftKind::Rcr);
        let dynamic = matches!(count, Operand::Register(_));
        if dynamic {
            let defined = self.defined;
            self.emit_defined(defined);
            self.defined = Defined::IDENTITY;
        }
        let load_count = |this: &mut Self| match count {
            Operand::Register(view) => {
                this.load_reg(13, view);
                this.asm
                    .emit(a64::and_imm(false, 13, 13, count_mask).unwrap());
            }
            Operand::Immediate(value) => {
                let masked = (value as u32) & count_mask as u32;
                this.asm.emit(a64::movz(false, 13, masked, 0));
            }
            _ => unreachable!("a shift count is an immediate or CL"),
        };
        // The destination into T0 (zero-extended), the count into x13 (after the access, which
        // uses x13 to x15), the second operand of SHLD/SHRD into T1.
        match dst {
            Operand::Memory(mem) => {
                self.address(&mem, false);
                self.load_mem(bytes, T0, &[]);
            }
            Operand::Register(view) => self.load_reg(T0, view),
            _ => unreachable!("a shift destination is a register or memory"),
        }
        load_count(self);
        if dynamic && narrow && !rotate && !through_carry {
            // count - width >= 0: the general step.
            let exit = self.exit_before();
            self.asm.emit(a64::sub_imm(false, 14, 13, width, false));
            self.asm.tbz_to(14, 31, exit);
        }
        if through_carry && dynamic && narrow {
            // A masked count that is a nonzero multiple of width + 1 rotates the ring a
            // whole number of turns: CF keeps its value and its definedness, which only
            // the general step's effects name. Leave before the instruction then.
            let nonzero = self.asm.label();
            self.asm.cbz_to(false, 13, nonzero);
            let exit = self.exit_before();
            self.asm.emit(a64::movz(false, 15, width + 1, 0));
            self.asm.emit(a64::udiv(false, 14, 13, 15));
            self.asm.emit(a64::mul(false, 14, 14, 15));
            self.asm.emit(a64::sub_reg(false, 14, 13, 14, LSL, 0));
            self.asm.cbz_to(false, 14, exit);
            self.asm.bind(nonzero);
        }
        if let Some(view) = source {
            self.load_reg(T1, view);
        }
        let zero = self.asm.label();
        let result = self.asm.label();
        let asm = &mut self.asm;
        asm.cbz_to(false, 13, zero);
        match kind {
            ShiftKind::Shl => asm.emit(a64::lslv(x64, T2, T0, 13)),
            ShiftKind::Shr => asm.emit(a64::lsrv(x64, T2, T0, 13)),
            ShiftKind::Sar if narrow => {
                asm.emit(a64::sbfx(false, T2, T0, 0, width));
                asm.emit(a64::asrv(false, T2, T2, 13));
            }
            ShiftKind::Sar => asm.emit(a64::asrv(x64, T2, T0, 13)),
            ShiftKind::Rol | ShiftKind::Ror => {
                // RORV takes the count modulo its width: ROL by c is ROR by -c. A narrow value is
                // repeated over 32 bits first, so that the 32-bit rotate is its rotate.
                let value = if narrow {
                    if width == 8 {
                        asm.emit(a64::orr_reg_shift(false, 15, T0, T0, LSL, 8));
                        asm.emit(a64::orr_reg_shift(false, 15, 15, 15, LSL, 16));
                    } else {
                        asm.emit(a64::orr_reg_shift(false, 15, T0, T0, LSL, 16));
                    }
                    15
                } else {
                    T0
                };
                if kind == ShiftKind::Rol {
                    asm.emit(a64::sub_reg(false, 14, XZR, 13, LSL, 0));
                    asm.emit(a64::rorv(x64, T2, value, 14));
                } else {
                    asm.emit(a64::rorv(x64, T2, value, 13));
                }
            }
            ShiftKind::Shld => {
                // The count is 1 to width - 1: the low bits come from the top of the source.
                asm.emit(a64::lslv(x64, T2, T0, 13));
                asm.emit(a64::sub_reg(false, 14, XZR, 13, LSL, 0));
                asm.emit(a64::lsrv(x64, 15, T1, 14));
                asm.emit(a64::orr_reg(x64, T2, T2, 15));
            }
            ShiftKind::Shrd => {
                asm.emit(a64::lsrv(x64, T2, T0, 13));
                asm.emit(a64::sub_reg(false, 14, XZR, 13, LSL, 0));
                asm.emit(a64::lslv(x64, 15, T1, 14));
                asm.emit(a64::orr_reg(x64, T2, T2, 15));
            }
            ShiftKind::Rcl | ShiftKind::Rcr => {
                // Rotate through the carry by repeated single steps (the masked count in
                // x13): x14 = CF in/out, x15 = the new CF of each step (moved to x17 at the
                // loop's end, across the destination store), x16 = steps left.
                // The host NZCV read below precedes every flag-setting instruction here
                // (all forms used are non-setting) and follows any helper call, whose stub
                // restored NZCV.
                asm.emit(a64::mrs_nzcv(14));
                asm.emit(a64::ubfx(false, 14, 14, 29, 1));
                asm.emit(a64::eor_imm(false, 14, 14, 1).unwrap());
                asm.emit(a64::mov_reg(false, 16, 13));
                let again = asm.label();
                let done_steps = asm.label();
                asm.bind(again);
                asm.cbz_to(false, 16, done_steps);
                if kind == ShiftKind::Rcl {
                    asm.emit(a64::lsr_imm(x64, 15, T0, width - 1));
                    asm.emit(a64::and_imm(false, 15, 15, 1).unwrap());
                    asm.emit(a64::lsl_imm(x64, T0, T0, 1));
                    asm.emit(a64::orr_reg(x64, T0, T0, 14));
                } else {
                    asm.emit(a64::and_imm(false, 15, T0, 1).unwrap());
                    asm.emit(a64::lsr_imm(x64, T0, T0, 1));
                    asm.emit(a64::lsl_imm(x64, 17, 14, width - 1));
                    asm.emit(a64::orr_reg(x64, T0, T0, 17));
                }
                if narrow {
                    asm.emit(a64::and_imm(false, T0, T0, mask).unwrap());
                }
                asm.emit(a64::mov_reg(false, 14, 15));
                asm.emit(a64::sub_imm(false, 16, 16, 1, false));
                asm.b_to(again);
                asm.bind(done_steps);
                // The CF out rides in x17 from here: the destination store's TLB check
                // overwrites x13..x15 on the mainline (the save list only covers the
                // helper call), and x17 is free until the flag block reads it.
                asm.emit(a64::mov_reg(false, 17, 15));
                asm.emit(a64::mov_reg(true, T2, T0));
            }
        }
        if narrow {
            asm.emit(a64::and_imm(false, T2, T2, mask).unwrap());
        }
        asm.b_to(result);
        asm.bind(zero);
        asm.emit(a64::mov_reg(true, T2, T0));
        asm.bind(result);
        match dst {
            Operand::Memory(_) => {
                // The through-carry CF out (x17) must survive the store's helper call.
                let save: &'static [u32] = if through_carry {
                    &[T0, T2, 17]
                } else {
                    &[T0, T2]
                };
                self.store_mem(bytes, T2, save);
                load_count(self);
            }
            Operand::Register(view) => self.store_reg(T2, view, true),
            _ => unreachable!(),
        }
        // The flags (a count of 0: none).
        let done = self.asm.label();
        let asm = &mut self.asm;
        asm.cbz_to(false, 13, done);
        if rotate || through_carry {
            let many = asm.label();
            // CF into x15, !CF (the C of AArch64) into x14. The through-carry forms take
            // the loop's CF out from x17; the rotates derive it from the result.
            if through_carry {
                asm.emit(a64::mov_reg(false, 15, 17));
            } else if kind == ShiftKind::Rol {
                asm.emit(a64::and_imm(false, 15, T2, 1).unwrap());
            } else {
                asm.emit(a64::lsr_imm(x64, 15, T2, width - 1));
            }
            asm.emit(a64::eor_imm(false, 14, 15, 1).unwrap());
            asm.emit(a64::sub_imm(false, 16, 13, 1, false));
            asm.cbnz_to(false, 16, many);
            // A count of 1: OF in bit 0, !CF in bit 1; C and V inserted. RCL shares ROL's
            // formula (MSB of the result XOR CF), RCR shares ROR's (the two top bits XORed).
            asm.emit(a64::lsr_imm(x64, 16, T2, width - 1));
            if matches!(kind, ShiftKind::Rol | ShiftKind::Rcl) {
                asm.emit(a64::eor_reg(false, 16, 16, 15));
            } else {
                asm.emit(a64::ubfx(x64, 17, T2, width - 2, 1));
                asm.emit(a64::eor_reg(false, 16, 16, 17));
            }
            asm.emit(a64::orr_reg_shift(false, 14, 16, 14, LSL, 1));
            asm.emit(a64::rmif(14, 0, 3));
            if dynamic {
                asm.mov_imm32(T1, CF | OF);
                asm.emit(a64::orr_reg(false, 24, 24, T1));
            }
            asm.b_to(done);
            // Another count: C inserted, OF kept (undefined).
            asm.bind(many);
            asm.emit(a64::rmif(14, 63, 2));
            if dynamic {
                asm.emit(a64::orr_imm(false, 24, 24, u64::from(CF)).unwrap());
                asm.emit(a64::and_imm(false, 24, 24, u64::from(!OF)).unwrap());
            }
        } else {
            // CF (the last bit out) into x15: bit width - count (left) or count - 1 (right) of
            // the source; the count is 1 to width - 1.
            if matches!(kind, ShiftKind::Shl | ShiftKind::Shld) {
                asm.emit(a64::movz(false, 14, width, 0));
                asm.emit(a64::sub_reg(false, 14, 14, 13, LSL, 0));
            } else {
                asm.emit(a64::sub_imm(false, 14, 13, 1, false));
            }
            asm.emit(a64::lsrv(x64, 15, T0, 14));
            asm.emit(a64::and_imm(false, 15, 15, 1).unwrap());
            // OF of a count of 1 into x16.
            match kind {
                ShiftKind::Shl | ShiftKind::Shld => {
                    asm.emit(a64::lsr_imm(x64, 16, T2, width - 1));
                    asm.emit(a64::eor_reg(false, 16, 16, 15));
                }
                ShiftKind::Shr => asm.emit(a64::lsr_imm(x64, 16, T0, width - 1)),
                ShiftKind::Shrd => {
                    asm.emit(a64::lsr_imm(x64, 16, T0, width - 1));
                    asm.emit(a64::lsr_imm(x64, 17, T2, width - 1));
                    asm.emit(a64::eor_reg(false, 16, 16, 17));
                }
                _ => asm.emit(a64::movz(false, 16, 0, 0)),
            }
            // Another count keeps the old OF (x17).
            asm.emit(a64::mrs_nzcv(17));
            asm.emit(a64::ubfx(false, 17, 17, 28, 1));
            asm.emit(a64::subs_imm(false, XZR, 13, 1, false));
            asm.emit(a64::csel(false, 16, 16, 17, Cond::Eq));
            // The result is the PF source; AF (x27) keeps its value.
            asm.emit(a64::mov_reg(true, 26, T2));
            if dynamic {
                // SF ZF PF CF defined, OF only for a count of 1, AF undefined.
                asm.mov_imm32(T1, SF | ZF | PF | CF | OF);
                asm.emit(a64::orr_reg(false, T1, 24, T1));
                asm.mov_imm32(T2, AF);
                asm.emit(a64::bic_reg(false, T1, T1, T2));
                asm.mov_imm32(T2, SF | ZF | PF | CF);
                asm.emit(a64::orr_reg(false, T2, 24, T2));
                asm.mov_imm32(ADDR, AF | OF);
                asm.emit(a64::bic_reg(false, T2, T2, ADDR));
                asm.emit(a64::csel(false, 24, T1, T2, Cond::Eq));
            }
            // N, Z from the result at its width; C = !CF, V = OF.
            if narrow {
                asm.emit(a64::lsl_imm(false, 14, 26, 32 - width));
                asm.emit(a64::tst_reg(false, 14, 14));
            } else {
                asm.emit(a64::tst_reg(x64, 26, 26));
            }
            asm.emit(a64::eor_imm(false, 14, 15, 1).unwrap());
            asm.emit(a64::orr_reg_shift(false, 14, 16, 14, LSL, 1));
            asm.emit(a64::rmif(14, 0, 3));
        }
        asm.bind(done);
    }

    /// S7-32 J1d (plan J1d-2, D8): SHL/SHR/SAR r8/r16, CL, AH..BH included (SDM Vol. 2B "SAL/SAR/
    /// SHL/SHR — Shift", Operation and Flags Affected; the general step's `shift_result` and
    /// `flag_effects_for_count`). The count is masked to 5 bits. A count of 0 changes nothing (the
    /// general step writes the destination back unchanged). A masked count of the width or more
    /// leaves before the instruction: the general step runs it (nothing done here yet but the
    /// definedness of the instructions before, which the exit then does not apply again).
    /// Otherwise, at the narrow width: CF the last bit shifted out, OF only for a count of 1 (SHL:
    /// the high bit of the result XOR CF; SHR: the high bit of the source; SAR: 0), for another
    /// count OF keeps its value and becomes undefined; SF, ZF and PF from the result; AF keeps its
    /// value and becomes undefined. The definedness is decided at run time (as SHL r32/r64 by CL).
    fn narrow_shift_by_cl(
        &mut self,
        kind: ShiftKind,
        view: RegisterView,
        count_view: RegisterView,
        size: OperandSize,
    ) {
        debug_assert!(
            matches!(kind, ShiftKind::Shl | ShiftKind::Shr | ShiftKind::Sar)
                && matches!(size, OperandSize::Byte | OperandSize::Word),
            "the plan admits SHL/SHR/SAR by CL at 8 and 16 bits only"
        );
        let width = size_bytes(size) * 8;
        let mask = (1u64 << width) - 1;
        let defined = self.defined;
        self.emit_defined(defined);
        self.defined = Defined::IDENTITY;
        // After the definedness so far is applied: the exit must not apply it again.
        let exit = self.exit_before();
        self.load_reg(T0, view);
        self.load_reg(13, count_view);
        let done = self.asm.label();
        let asm = &mut self.asm;
        asm.emit(a64::and_imm(false, 13, 13, 31).unwrap());
        asm.cbz_to(false, 13, done);
        // count - width >= 0: the general step.
        asm.emit(a64::sub_imm(false, 14, 13, width, false));
        asm.tbz_to(14, 31, exit);
        asm.emit(a64::mrs_nzcv(17));
        // The result into x26 (masked to the width), the last bit out into x15.
        match kind {
            ShiftKind::Shl => {
                asm.emit(a64::lslv(false, 26, T0, 13));
                asm.emit(a64::and_imm(false, 26, 26, mask).unwrap());
                // CF = bit (width - count) of the source.
                asm.emit(a64::sub_reg(false, 14, XZR, 14, LSL, 0));
                asm.emit(a64::lsrv(false, 15, T0, 14));
            }
            ShiftKind::Shr => {
                asm.emit(a64::lsrv(false, 26, T0, 13));
                asm.emit(a64::sub_imm(false, 14, 13, 1, false));
                asm.emit(a64::lsrv(false, 15, T0, 14));
            }
            _ => {
                // Arithmetic: on the sign-extended narrow value.
                asm.emit(a64::sbfx(false, 16, T0, 0, width));
                asm.emit(a64::asrv(false, 26, 16, 13));
                asm.emit(a64::and_imm(false, 26, 26, mask).unwrap());
                asm.emit(a64::sub_imm(false, 14, 13, 1, false));
                asm.emit(a64::asrv(false, 15, 16, 14));
            }
        }
        asm.emit(a64::and_imm(false, 15, 15, 1).unwrap());
        // OF of a count of 1 (x16), the old OF (x17).
        match kind {
            ShiftKind::Shl => {
                asm.emit(a64::lsr_imm(false, 16, 26, width - 1));
                asm.emit(a64::eor_reg(false, 16, 16, 15));
            }
            ShiftKind::Shr => asm.emit(a64::ubfx(false, 16, T0, width - 1, 1)),
            _ => asm.emit(a64::movz(false, 16, 0, 0)),
        }
        asm.emit(a64::ubfx(false, 17, 17, 28, 1));
        asm.emit(a64::subs_imm(false, XZR, 13, 1, false));
        asm.emit(a64::csel(false, 16, 16, 17, Cond::Eq));
        // Definedness: SF ZF PF CF, OF only for a count of 1; AF undefined either way.
        let arith = od_isa::ARITHMETIC_FLAGS;
        let one = ((0x80u64 | 0x40 | 0x4 | 0x1 | 0x800) & arith) as u32; // SF ZF PF CF OF
        let many = ((0x80u64 | 0x40 | 0x4 | 0x1) & arith) as u32; // SF ZF PF CF
        asm.mov_imm32(T1, one);
        asm.emit(a64::orr_reg(false, T1, 24, T1));
        asm.mov_imm32(T2, 0x10);
        asm.emit(a64::bic_reg(false, T1, T1, T2));
        asm.mov_imm32(T2, many);
        asm.emit(a64::orr_reg(false, T2, 24, T2));
        asm.mov_imm32(12, 0x10 | 0x800);
        asm.emit(a64::bic_reg(false, T2, T2, 12));
        asm.emit(a64::csel(false, 24, T1, T2, Cond::Eq));
        // N, Z from the narrow result; C = !CF, V = OF.
        asm.emit(a64::lsl_imm(false, 14, 26, 32 - width));
        asm.emit(a64::tst_reg(false, 14, 14));
        asm.emit(a64::eor_imm(false, 14, 15, 1).unwrap());
        asm.emit(a64::orr_reg_shift(false, 14, 16, 14, LSL, 1));
        asm.emit(a64::rmif(14, 0, 3));
        self.store_reg(26, view, true);
        self.asm.bind(done);
    }

    fn mov_store_imm(&mut self, mem: &MemoryOperand, value: u64) {
        let value = value & mem.size.mask();
        // STLR, the unaligned STR and the miss stub all read XZR as zero.
        // Keep the shorter byte and Relaxed templates at their existing spacing (BG213).
        let src = if value == 0
            && mem.size != OperandSize::Byte
            && self.memory_order == super::MemoryOrder::Tso
            && !cfg!(feature = "turbo-weak-order")
        {
            XZR
        } else {
            self.mov_imm(T0, value);
            T0
        };
        self.segmented_address(mem, mem.segment);
        self.store_mem_with(size_bytes(mem.size), src, &[], true);
    }

    fn emit_rest(&mut self, insn: &Instruction, live_after: u8, size: OperandSize) -> bool {
        match insn.operation {
            Operation::Mov { dst, src } => {
                match (dst, src) {
                    (Operand::Register(d), Operand::Register(s)) => match self.full_dst(d) {
                        // The read zero-extends into the whole destination.
                        Some(host) => self.load_reg(host, s),
                        None => {
                            self.load_reg(T0, s);
                            self.store_reg(T0, d, true);
                        }
                    },
                    (Operand::Register(d), Operand::Immediate(value)) => match self.full_dst(d) {
                        Some(host) => self.mov_imm(host, value & d.size().mask()),
                        None => {
                            self.mov_imm(T0, value & d.size().mask());
                            self.store_reg(T0, d, true);
                        }
                    },
                    (Operand::Register(d), Operand::Memory(mem)) => {
                        self.segmented_address(&mem, mem.segment);
                        match self.full_dst(d) {
                            Some(host) => {
                                let end = Some(MmioRest::Direct);
                                self.load_mem_with(size_bytes(mem.size), host, &[], end);
                            }
                            None => {
                                let end = MmioRest::Load(d);
                                self.load_mem_with(size_bytes(mem.size), T0, &[], Some(end));
                                self.load_end(end);
                            }
                        }
                    }
                    (Operand::Memory(mem), Operand::Register(s)) => {
                        let value = self.low_in(s, T0);
                        self.segmented_address(&mem, mem.segment);
                        self.store_mem_with(size_bytes(mem.size), value, &[], true);
                    }
                    (Operand::Memory(mem), Operand::Immediate(value)) => {
                        self.mov_store_imm(&mem, value);
                    }
                    _ => return false,
                }
                true
            }
            Operation::MovImmediate { dst, value } => {
                match dst {
                    Operand::Register(d) => match self.full_dst(d) {
                        Some(host) => self.mov_imm(host, value & d.size().mask()),
                        None => {
                            self.mov_imm(T0, value & d.size().mask());
                            self.store_reg(T0, d, true);
                        }
                    },
                    Operand::Memory(mem) => {
                        self.mov_store_imm(&mem, value);
                    }
                    Operand::Immediate(_) => return false,
                }
                true
            }
            Operation::Extend { dst, src, signed } => {
                if let Some(host) = self.full_dst(dst) {
                    match src {
                        Operand::Register(view) => {
                            if signed {
                                let source = self.low_in(view, T0);
                                self.sign_extend_into(host, source, view.size(), dst.size());
                            } else {
                                self.load_reg(host, view);
                            }
                            return true;
                        }
                        Operand::Memory(mem) if !signed => {
                            self.segmented_address(&mem, mem.segment);
                            let end = Some(MmioRest::Direct);
                            self.load_mem_with(size_bytes(mem.size), host, &[], end);
                            return true;
                        }
                        _ => {}
                    }
                }
                let end = |source_size| {
                    if signed {
                        MmioRest::Signed(source_size, dst)
                    } else {
                        MmioRest::Load(dst)
                    }
                };
                let end = match src {
                    Operand::Register(view) => {
                        self.load_reg(T0, view);
                        end(view.size())
                    }
                    Operand::Memory(mem) => {
                        self.segmented_address(&mem, mem.segment);
                        let end = end(mem.size);
                        self.load_mem_with(size_bytes(mem.size), T0, &[], Some(end));
                        end
                    }
                    Operand::Immediate(_) => return false,
                };
                self.load_end(end);
                true
            }
            Operation::Lea { dst, src } => {
                match self.full_dst(dst) {
                    Some(host) => {
                        self.address_to(host, &src, false);
                        if dst.size() == OperandSize::Dword
                            && src.address_size != OperandSize::Dword
                        {
                            self.asm.emit(a64::uxtw(host, host));
                        }
                    }
                    None => {
                        self.address(&src, false);
                        self.store_reg(ADDR, dst, src.address_size == OperandSize::Dword);
                    }
                }
                true
            }
            Operation::Imul { dst, src } => {
                let live = live_after & (F_CF | F_OF) != 0;
                let b = match src {
                    Operand::Register(view) => self.operand_in(view, T1),
                    other => {
                        self.source_value(other, T1, size, &[]);
                        T1
                    }
                };
                let a = self.operand_in(dst, T0);
                if let (Some(host), false, OperandSize::Qword) = (self.full_dst(dst), live, size) {
                    self.asm.emit(a64::mul(true, host, a, b));
                    return true;
                }
                let asm = &mut self.asm;
                if size == OperandSize::Qword {
                    asm.emit(a64::mul(true, T2, a, b));
                    if live {
                        asm.emit(a64::smulh(13, a, b));
                        asm.emit(a64::eor_reg_shift(true, 13, 13, T2, a64::ASR, 63));
                    }
                } else if matches!(size, OperandSize::Byte | OperandSize::Word) {
                    // Narrow two-operand IMUL (`imul_into`'s shape): `a`/`b` are the scratch
                    // registers (narrow views always load there).
                    let bits = size_bytes(size) * 8;
                    asm.emit(a64::sbfx(true, a, a, 0, bits));
                    asm.emit(a64::sbfx(true, b, b, 0, bits));
                    asm.emit(a64::mul(true, T2, a, b));
                    if live {
                        asm.emit(a64::sbfx(true, 13, T2, 0, bits));
                        asm.emit(a64::eor_reg(true, 13, 13, T2));
                    }
                } else {
                    asm.emit(a64::smull(T2, a, b));
                    if live {
                        asm.emit(a64::sxtw(13, T2));
                        asm.emit(a64::eor_reg(true, 13, 13, T2));
                    }
                    asm.emit(a64::uxtw(T2, T2));
                }
                if live {
                    // x14 = 1 when no overflow (C, ARM sense), x15 = overflow (V).
                    asm.emit(a64::clz(true, 14, 13));
                    asm.emit(a64::lsr_imm(true, 14, 14, 6));
                    asm.emit(a64::eor_imm(false, 15, 14, 1).unwrap());
                    asm.emit(a64::orr_reg_shift(false, 15, 15, 14, LSL, 1));
                    asm.emit(a64::rmif(15, 0, 3));
                }
                self.store_reg(T2, dst, true);
                true
            }
            Operation::StackRegister { push, register } => {
                let bytes = size_bytes(size);
                if push {
                    let view = RegisterView::low(register, size);
                    let value = self.low_in(view, T0);
                    self.addr_below_rsp(bytes);
                    self.store_mem(bytes, value, &[]);
                    self.store_gpr64(ADDR, Register::Rsp);
                } else {
                    self.load_gpr64(ADDR, Register::Rsp);
                    let view = RegisterView::low(register, size);
                    match self.full_dst(view) {
                        // POP RSP writes the loaded value after the increment: the general way.
                        Some(host) if register != Register::Rsp => {
                            self.load_mem(bytes, host, &[]);
                            self.rsp_from_addr(i64::from(bytes));
                        }
                        _ => {
                            self.load_mem(bytes, T0, &[]);
                            self.rsp_from_addr(i64::from(bytes));
                            self.store_reg(T0, view, true);
                        }
                    }
                }
                true
            }
            // TURBO_GEEKBENCH T10: compatibility-mode stack forms (flat SS only, the
            // `compat_ss_gate`): ESP is the low 32 bits of RSP zero-extended, accesses are
            // dword/word at SS:[ESP] through the scalar memory path (a fault exits before
            // the instruction, registers untouched, as the general step's own reads do).
            Operation::Compat32(op) => {
                use od_isa::compatibility32::CompatOperation as C;
                match op {
                    C::PushRegister(register) => {
                        self.load_reg(T2, RegisterView::low(register, OperandSize::Dword));
                        self.esp_in(ADDR);
                        self.asm.emit(a64::sub_imm(true, ADDR, ADDR, 4, false));
                        self.asm.emit(a64::uxtw(ADDR, ADDR));
                        self.compat_ss_gate(ADDR, 4);
                        self.store_mem(4, T2, &[]);
                        // ADDR is linear now; the new ESP offset reloads from the pin.
                        self.esp_in(ADDR);
                        self.asm.emit(a64::sub_imm(true, ADDR, ADDR, 4, false));
                        self.asm.emit(a64::uxtw(ADDR, ADDR));
                        self.store_gpr64(ADDR, Register::Rsp);
                    }
                    C::PushImmediate(value) => {
                        self.mov_imm(T2, u64::from(value));
                        self.esp_in(ADDR);
                        self.asm.emit(a64::sub_imm(true, ADDR, ADDR, 4, false));
                        self.asm.emit(a64::uxtw(ADDR, ADDR));
                        self.compat_ss_gate(ADDR, 4);
                        self.store_mem(4, T2, &[]);
                        self.esp_in(ADDR);
                        self.asm.emit(a64::sub_imm(true, ADDR, ADDR, 4, false));
                        self.asm.emit(a64::uxtw(ADDR, ADDR));
                        self.store_gpr64(ADDR, Register::Rsp);
                    }
                    C::Pushfd => {
                        self.flags_image(T2);
                        self.esp_in(ADDR);
                        self.asm.emit(a64::sub_imm(true, ADDR, ADDR, 4, false));
                        self.asm.emit(a64::uxtw(ADDR, ADDR));
                        self.compat_ss_gate(ADDR, 4);
                        self.store_mem(4, T2, &[]);
                        self.esp_in(ADDR);
                        self.asm.emit(a64::sub_imm(true, ADDR, ADDR, 4, false));
                        self.asm.emit(a64::uxtw(ADDR, ADDR));
                        self.store_gpr64(ADDR, Register::Rsp);
                    }
                    C::Pushfw => {
                        self.flags_image(T2);
                        self.esp_in(ADDR);
                        self.asm.emit(a64::sub_imm(true, ADDR, ADDR, 2, false));
                        self.asm.emit(a64::uxtw(ADDR, ADDR));
                        self.compat_ss_gate(ADDR, 2);
                        self.store_mem(2, T2, &[]);
                        self.esp_in(ADDR);
                        self.asm.emit(a64::sub_imm(true, ADDR, ADDR, 2, false));
                        self.asm.emit(a64::uxtw(ADDR, ADDR));
                        self.store_gpr64(ADDR, Register::Rsp);
                    }
                    C::PopRegister(register) => {
                        self.esp_in(ADDR);
                        self.compat_ss_gate(ADDR, 4);
                        self.load_mem(4, T0, &[]);
                        self.esp_in(ADDR);
                        self.esp_from_addr(4);
                        self.store_reg(T0, RegisterView::low(register, OperandSize::Dword), true);
                    }
                    C::Popfd | C::Popfw => {
                        let word = matches!(op, C::Popfw);
                        let len = if word { 2u32 } else { 4u32 };
                        let after = self.defined.then(effects_of(insn));
                        self.esp_in(ADDR);
                        self.compat_ss_gate(ADDR, len);
                        self.load_mem(len, T1, &[]);
                        // TF in the image traps after the next instruction: a block must
                        // not load it (the trap timing is the set loop's per-instruction
                        // boundary), so refuse before any write and let the general
                        // step run this POPF/D/W.
                        let exit = self.exit_before();
                        let asm = &mut self.asm;
                        asm.emit(a64::ubfx(false, T2, T1, 8, 1));
                        asm.cbnz_to(true, T2, exit);
                        // Definedness applies only once the instruction is committed to
                        // retire (past the gate, the load and the TF refusal): a fault
                        // or refusal above replays on the general step with the entry
                        // definedness untouched.
                        self.emit_defined(after);
                        // The loaded mask by IOPL: POPFQ_INTEGER_FLAGS | TF | NT (and AC/ID
                        // for the dword form), plus IF only at IOPL = 3.
                        let rflags = self.engine.offsets.rflags;
                        let asm = &mut self.asm;
                        asm.emit(a64::ldr_imm(8, T0, 19, rflags));
                        asm.emit(a64::ubfx(false, T2, T0, 12, 2));
                        asm.mov_imm64(13, 3);
                        asm.emit(a64::subs_reg(true, T2, T2, 13));
                        asm.mov_imm64(13, 1 << 9);
                        asm.emit(a64::csel(true, T2, 13, XZR, Cond::Eq));
                        let loaded_base = od_isa::POPFQ_INTEGER_FLAGS
                            | (1 << 8)
                            | (1 << 14)
                            | if word { 0 } else { (1 << 18) | (1 << 21) };
                        asm.mov_imm64(13, loaded_base);
                        asm.emit(a64::orr_reg(true, 13, 13, T2));
                        // New slot: (old & !loaded) | (image & loaded), RF clear.
                        asm.emit(a64::mov_reg(true, T2, T1));
                        asm.emit(a64::and_reg(true, T1, T1, 13));
                        asm.emit(a64::bic_reg(true, T0, T0, 13));
                        asm.emit(a64::orr_reg(true, T0, T0, T1));
                        asm.mov_imm64(13, !(1u64 << 16));
                        asm.emit(a64::and_reg(true, T0, T0, 13));
                        asm.emit(a64::str_imm(8, T0, 19, rflags));
                        // NZCV/PF/AF from the image's arithmetic bits.
                        asm.emit(a64::ubfx(false, T1, T2, 7, 1));
                        asm.emit(a64::lsl_imm(false, T1, T1, 31));
                        asm.emit(a64::ubfx(false, 13, T2, 6, 1));
                        asm.emit(a64::lsl_imm(false, 13, 13, 30));
                        asm.emit(a64::orr_reg(true, T1, T1, 13));
                        asm.emit(a64::ubfx(false, 13, T2, 0, 1));
                        asm.emit(a64::eor_imm(false, 13, 13, 1).unwrap());
                        asm.emit(a64::lsl_imm(false, 13, 13, 29));
                        asm.emit(a64::orr_reg(true, T1, T1, 13));
                        asm.emit(a64::ubfx(false, 13, T2, 11, 1));
                        asm.emit(a64::lsl_imm(false, 13, 13, 28));
                        asm.emit(a64::orr_reg(true, T1, T1, 13));
                        asm.emit(a64::msr_nzcv(T1));
                        asm.emit(a64::ubfx(false, T1, T2, 2, 1));
                        asm.emit(a64::eor_imm(false, T1, T1, 1).unwrap());
                        asm.emit(a64::mov_reg(true, 26, T1));
                        asm.emit(a64::ubfx(false, T1, T2, 4, 1));
                        asm.emit(a64::lsl_imm(false, T1, T1, 4));
                        asm.emit(a64::mov_reg(true, 27, T1));
                        self.esp_in(ADDR);
                        self.esp_from_addr(len);
                    }
                    C::Leave => {
                        self.load_gpr64(ADDR, Register::Rbp);
                        self.asm.emit(a64::uxtw(ADDR, ADDR));
                        self.compat_ss_gate(ADDR, 4);
                        self.load_mem(4, T0, &[]);
                        // ADDR is linear now; the new ESP offset is EBP+4 again.
                        self.load_gpr64(ADDR, Register::Rbp);
                        self.asm.emit(a64::uxtw(ADDR, ADDR));
                        self.esp_from_addr(4);
                        self.store_reg(
                            T0,
                            RegisterView::low(Register::Rbp, OperandSize::Dword),
                            true,
                        );
                    }
                    C::Enter { size } => {
                        self.load_gpr64(T2, Register::Rbp);
                        self.asm.emit(a64::uxtw(T2, T2));
                        self.esp_in(ADDR);
                        self.asm.emit(a64::sub_imm(true, ADDR, ADDR, 4, false));
                        self.asm.emit(a64::uxtw(ADDR, ADDR));
                        // The frame slot (gate 1) and the new ESP inside the limit (gate 2,
                        // the interpreter's operand_start check) before any store/register.
                        self.asm.emit(a64::mov_reg(true, T0, ADDR));
                        // The frame size is a u16: sub_imm would keep only its low 12 bits.
                        self.asm.mov_imm64(13, u64::from(size));
                        self.asm.emit(a64::sub_reg(true, T0, T0, 13, LSL, 0));
                        self.asm.emit(a64::uxtw(T0, T0));
                        self.compat_ss_gate(T0, 1);
                        self.compat_ss_gate(ADDR, 4);
                        self.store_mem(4, T2, &[]);
                        // The gates left linear addresses in T0/ADDR; the frame pointer
                        // and the new ESP are offsets, recomputed from the ESP pin.
                        self.esp_in(T0);
                        self.asm.emit(a64::sub_imm(true, T0, T0, 4, false));
                        self.asm.emit(a64::uxtw(T0, T0));
                        self.store_gpr64(T0, Register::Rbp);
                        self.asm.mov_imm64(13, u64::from(size));
                        self.asm.emit(a64::sub_reg(true, T0, T0, 13, LSL, 0));
                        self.asm.emit(a64::uxtw(T0, T0));
                        self.store_gpr64(T0, Register::Rsp);
                    }
                    C::Pushad => {
                        self.esp_in(T2);
                        self.esp_in(ADDR);
                        self.asm.emit(a64::sub_imm(true, ADDR, ADDR, 32, false));
                        self.asm.emit(a64::uxtw(ADDR, ADDR));
                        self.compat_ss_gate(ADDR, 32);
                        self.asm.emit(a64::add_imm(true, ADDR, ADDR, 28, false));
                        for (index, register) in [
                            Register::Rax,
                            Register::Rcx,
                            Register::Rdx,
                            Register::Rbx,
                            Register::Rsp,
                            Register::Rbp,
                            Register::Rsi,
                            Register::Rdi,
                        ]
                        .into_iter()
                        .enumerate()
                        {
                            if register == Register::Rsp {
                                // The value register joins the save list: the slow stub
                                // must not clobber the saved ESP for the final store.
                                self.store_mem(4, T2, &[T2]);
                            } else {
                                self.load_reg(T0, RegisterView::low(register, OperandSize::Dword));
                                // T2 (the saved ESP) survives the slow path for the final store.
                                self.store_mem(4, T0, &[T2]);
                            }
                            if index < 7 {
                                self.asm.emit(a64::sub_imm(true, ADDR, ADDR, 4, false));
                            }
                        }
                        // ADDR walked the linear slots; the new ESP is the saved ESP - 32.
                        self.asm.emit(a64::mov_reg(true, ADDR, T2));
                        self.asm.emit(a64::sub_imm(true, ADDR, ADDR, 32, false));
                        self.asm.emit(a64::uxtw(ADDR, ADDR));
                        self.store_gpr64(ADDR, Register::Rsp);
                    }
                    C::Popad => {
                        self.esp_in(ADDR);
                        self.compat_ss_gate(ADDR, 32);
                        // Two phases, as the interpreter reads all eight slots before
                        // writing any register: a fault on a later slot must leave every
                        // register untouched (the general replay faults identically).
                        for index in 0..8 {
                            self.load_mem(4, T0, &[]);
                            if index < 7 {
                                self.asm.emit(a64::add_imm(true, ADDR, ADDR, 4, false));
                            }
                        }
                        self.asm.emit(a64::sub_imm(true, ADDR, ADDR, 28, false));
                        for (index, register) in [
                            Register::Rdi,
                            Register::Rsi,
                            Register::Rbp,
                            Register::Rsp,
                            Register::Rbx,
                            Register::Rdx,
                            Register::Rcx,
                            Register::Rax,
                        ]
                        .into_iter()
                        .enumerate()
                        {
                            self.load_mem(4, T0, &[]);
                            if register != Register::Rsp {
                                self.store_reg(
                                    T0,
                                    RegisterView::low(register, OperandSize::Dword),
                                    true,
                                );
                            }
                            if index < 7 {
                                self.asm.emit(a64::add_imm(true, ADDR, ADDR, 4, false));
                            }
                        }
                        // ADDR walked the linear slots; reload the ESP offset (+32).
                        self.esp_in(ADDR);
                        self.esp_from_addr(32);
                    }
                    C::PushMemory(source) => {
                        let (base_const, limit_const) = compat_segment_slots(&source)
                            .expect("plan admission gates the segment");
                        self.address(&source, false);
                        self.compat_window_gate(ADDR, 4, base_const, limit_const);
                        self.load_mem(4, T2, &[]);
                        self.esp_in(ADDR);
                        self.asm.emit(a64::sub_imm(true, ADDR, ADDR, 4, false));
                        self.asm.emit(a64::uxtw(ADDR, ADDR));
                        self.compat_ss_gate(ADDR, 4);
                        self.store_mem(4, T2, &[]);
                        self.esp_in(ADDR);
                        self.asm.emit(a64::sub_imm(true, ADDR, ADDR, 4, false));
                        self.asm.emit(a64::uxtw(ADDR, ADDR));
                        self.store_gpr64(ADDR, Register::Rsp);
                    }
                    C::PopMemory(destination) => {
                        let (base_const, limit_const) = compat_segment_slots(&destination)
                            .expect("plan admission gates the segment");
                        // The destination EA is computed with the incremented ESP (an
                        // ESP-based destination sees the new ESP, as the interpreter),
                        // but ESP itself commits only after the destination store: a
                        // fault there must replay from the pre-instruction ESP. The
                        // temporary +4 adjustment below is restored before any
                        // exit-capable operation.
                        match destination.base {
                            AddressBase::Register(Register::Rsp) => match pin(Register::Rsp) {
                                Some(host) => {
                                    self.asm.emit(a64::add_imm(true, host, host, 4, false));
                                    self.address(&destination, false);
                                    self.asm.emit(a64::sub_imm(true, host, host, 4, false));
                                }
                                None => {
                                    self.load_gpr64(T1, Register::Rsp);
                                    self.asm.emit(a64::add_imm(true, T1, T1, 4, false));
                                    self.store_gpr64(T1, Register::Rsp);
                                    self.address(&destination, false);
                                    self.load_gpr64(T1, Register::Rsp);
                                    self.asm.emit(a64::sub_imm(true, T1, T1, 4, false));
                                    self.store_gpr64(T1, Register::Rsp);
                                }
                            },
                            _ => self.address(&destination, false),
                        }
                        self.compat_window_gate(ADDR, 4, base_const, limit_const);
                        self.asm.emit(a64::mov_reg(true, T2, ADDR));
                        self.esp_in(ADDR);
                        self.compat_ss_gate(ADDR, 4);
                        self.load_mem(4, T0, &[T2]);
                        self.asm.emit(a64::mov_reg(true, ADDR, T2));
                        self.store_mem(4, T0, &[]);
                        self.esp_in(ADDR);
                        self.esp_from_addr(4);
                    }
                    C::String {
                        kind,
                        size: op_size,
                        rep,
                        source,
                    } => {
                        use od_isa::compatibility32::{RepKind, Segment, StringKind};
                        let size = size_bytes(op_size);
                        let (src_base_const, src_limit_const) = match source {
                            Segment::Ds => (super::CTX_DS_BASE, super::CTX_DS_LIMIT),
                            Segment::Es => (super::CTX_ES_BASE, super::CTX_ES_LIMIT),
                            Segment::Cs => (super::CTX_CS_BASE, super::CTX_CS_LIMIT),
                            Segment::Fs => (super::CTX_FS_BASE, super::CTX_FS_LIMIT),
                            Segment::Gs => (super::CTX_GS_BASE, super::CTX_GS_LIMIT),
                            _ => (super::CTX_SS_BASE, super::CTX_SS_LIMIT),
                        };
                        if rep == RepKind::None {
                            match kind {
                                StringKind::Movs => {
                                    self.load_reg(
                                        ADDR,
                                        RegisterView::low(Register::Rsi, OperandSize::Dword),
                                    );
                                    self.compat_window_gate(
                                        ADDR,
                                        size,
                                        src_base_const,
                                        src_limit_const,
                                    );
                                    self.load_mem(size, T2, &[]);
                                    self.load_reg(
                                        ADDR,
                                        RegisterView::low(Register::Rdi, OperandSize::Dword),
                                    );
                                    self.compat_window_gate(
                                        ADDR,
                                        size,
                                        super::CTX_ES_BASE,
                                        super::CTX_ES_LIMIT,
                                    );
                                    self.store_mem(size, T2, &[]);
                                    self.compat_df_step(size);
                                    self.compat_step_index(Register::Rsi, T1);
                                    self.compat_step_index(Register::Rdi, T1);
                                }
                                StringKind::Stos => {
                                    self.load_reg(
                                        ADDR,
                                        RegisterView::low(Register::Rdi, OperandSize::Dword),
                                    );
                                    self.compat_window_gate(
                                        ADDR,
                                        size,
                                        super::CTX_ES_BASE,
                                        super::CTX_ES_LIMIT,
                                    );
                                    self.load_reg(T0, RegisterView::low(Register::Rax, op_size));
                                    self.store_mem(size, T0, &[]);
                                    self.compat_df_step(size);
                                    self.compat_step_index(Register::Rdi, T1);
                                }
                                StringKind::Lods => {
                                    self.load_reg(
                                        ADDR,
                                        RegisterView::low(Register::Rsi, OperandSize::Dword),
                                    );
                                    self.compat_window_gate(
                                        ADDR,
                                        size,
                                        src_base_const,
                                        src_limit_const,
                                    );
                                    self.load_mem(size, T0, &[]);
                                    self.store_reg(
                                        T0,
                                        RegisterView::low(Register::Rax, op_size),
                                        op_size == OperandSize::Dword,
                                    );
                                    self.compat_df_step(size);
                                    self.compat_step_index(Register::Rsi, T1);
                                }
                                StringKind::Scas => {
                                    self.load_reg(
                                        ADDR,
                                        RegisterView::low(Register::Rdi, OperandSize::Dword),
                                    );
                                    self.compat_window_gate(
                                        ADDR,
                                        size,
                                        super::CTX_ES_BASE,
                                        super::CTX_ES_LIMIT,
                                    );
                                    self.load_mem(size, T1, &[]);
                                    self.load_reg(T0, RegisterView::low(Register::Rax, op_size));
                                    let after = self.defined.then(effects_of(insn));
                                    self.emit_defined(after);
                                    self.arith_flags(
                                        ArithmeticKind::Cmp,
                                        op_size,
                                        T0,
                                        T1,
                                        true,
                                        Some(T2),
                                    );
                                    self.compat_df_step(size);
                                    self.compat_step_index(Register::Rdi, T1);
                                }
                                StringKind::Cmps => {
                                    self.load_reg(
                                        ADDR,
                                        RegisterView::low(Register::Rsi, OperandSize::Dword),
                                    );
                                    self.compat_window_gate(
                                        ADDR,
                                        size,
                                        src_base_const,
                                        src_limit_const,
                                    );
                                    self.load_mem(size, T2, &[]);
                                    self.load_reg(
                                        ADDR,
                                        RegisterView::low(Register::Rdi, OperandSize::Dword),
                                    );
                                    self.compat_window_gate(
                                        ADDR,
                                        size,
                                        super::CTX_ES_BASE,
                                        super::CTX_ES_LIMIT,
                                    );
                                    self.load_mem(size, T1, &[T2]);
                                    let after = self.defined.then(effects_of(insn));
                                    // emit_defined writes T2 on partial definedness: park
                                    // the source in x13 across it (x13 is dead here) and
                                    // restore before the compare reads it.
                                    self.asm.emit(a64::mov_reg(true, 13, T2));
                                    self.emit_defined(after);
                                    self.asm.emit(a64::mov_reg(true, T2, 13));
                                    self.arith_flags(
                                        ArithmeticKind::Cmp,
                                        op_size,
                                        T2,
                                        T1,
                                        true,
                                        Some(T2),
                                    );
                                    self.compat_df_step(size);
                                    self.compat_step_index(Register::Rsi, T1);
                                    self.compat_step_index(Register::Rdi, T1);
                                }
                            }
                        } else {
                            let kind_code = match kind {
                                StringKind::Movs => 0u64,
                                StringKind::Stos => 1,
                                StringKind::Lods => 2,
                                StringKind::Cmps => 3,
                                StringKind::Scas => 4,
                            };
                            let repeat_while_equal = u64::from(
                                matches!(kind, StringKind::Cmps | StringKind::Scas)
                                    && rep == RepKind::Repe,
                            );
                            let src_seg_code = match source {
                                Segment::Ds => 0u64,
                                Segment::Es => 1,
                                Segment::Cs => 3,
                                Segment::Fs => 4,
                                Segment::Gs => 5,
                                _ => 2,
                            };
                            let params = u64::from(size)
                                | kind_code << 4
                                | repeat_while_equal << 7
                                | src_seg_code << 8;
                            if matches!(kind, StringKind::Cmps | StringKind::Scas) {
                                let defined = self.defined;
                                self.emit_defined(defined);
                                self.defined = Defined::IDENTITY;
                                let exit = self.exit_before();
                                let partial = self.asm.label();
                                self.partials.push((
                                    partial,
                                    self.rip,
                                    self.k,
                                    Defined::IDENTITY,
                                    xmm_home_mask(&self.home_dirty),
                                ));
                                let no_compare = self.asm.label();
                                let asm = &mut self.asm;
                                asm.emit(a64::mrs_nzcv(16));
                                asm.emit(a64::str_imm(8, 16, 21, super::CTX_NZCV));
                                emit_pins(asm, self.gpr, false);
                                asm.emit(a64::mov_reg(true, 0, 21));
                                asm.emit(a64::mov_reg(true, 1, 19));
                                asm.mov_imm64(2, u64::from(size));
                                asm.mov_imm64(3, u64::from(insn.length));
                                asm.mov_imm64(4, self.rip);
                                asm.mov_imm64(5, params);
                                asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_COMPAT_STRING_HELPER));
                                emit_restore_deferred_fpsr(asm);
                                asm.emit(a64::blr(16));
                                emit_pins(asm, self.gpr, true);
                                asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_NZCV));
                                asm.emit(a64::msr_nzcv(16));
                                asm.tbnz_to(0, 0, exit);
                                asm.emit(a64::mov_reg(true, 17, 0));
                                asm.tbz_to(17, 2, no_compare);
                                asm.emit(a64::ldr_imm(8, T0, 21, super::CTX_CMP_A));
                                asm.emit(a64::ldr_imm(8, T1, 21, super::CTX_CMP_B));
                                self.arith_flags(
                                    ArithmeticKind::Cmp,
                                    op_size,
                                    T0,
                                    T1,
                                    true,
                                    Some(T2),
                                );
                                let asm = &mut self.asm;
                                asm.mov_imm32(T2, od_isa::ARITHMETIC_FLAGS as u32);
                                asm.emit(a64::orr_reg(true, 24, 24, T2));
                                asm.bind(no_compare);
                                asm.tbnz_to(17, 1, partial);
                            } else {
                                let exit = self.exit_before();
                                let partial = self.asm.label();
                                self.partials.push((
                                    partial,
                                    self.rip,
                                    self.k,
                                    self.defined,
                                    xmm_home_mask(&self.home_dirty),
                                ));
                                let done = self.asm.label();
                                let asm = &mut self.asm;
                                asm.emit(a64::mrs_nzcv(16));
                                asm.emit(a64::str_imm(8, 16, 21, super::CTX_NZCV));
                                emit_pins(asm, self.gpr, false);
                                asm.emit(a64::mov_reg(true, 0, 21));
                                asm.emit(a64::mov_reg(true, 1, 19));
                                asm.mov_imm64(2, u64::from(size));
                                asm.mov_imm64(3, u64::from(insn.length));
                                asm.mov_imm64(4, self.rip);
                                asm.mov_imm64(5, params);
                                asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_COMPAT_STRING_HELPER));
                                emit_restore_deferred_fpsr(asm);
                                asm.emit(a64::blr(16));
                                emit_pins(asm, self.gpr, true);
                                asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_NZCV));
                                asm.emit(a64::msr_nzcv(16));
                                asm.cbz_to(true, 0, done);
                                asm.tbnz_to(0, 1, partial);
                                let leave = asm.label();
                                asm.tbnz_to(0, 2, leave);
                                asm.b_to(exit);
                                self.leaves.push((
                                    leave,
                                    self.next_rip,
                                    self.k,
                                    self.defined,
                                    xmm_home_mask(&self.home_dirty),
                                ));
                                self.asm.bind(done);
                            }
                        }
                    }
                    C::Xlat { source } => {
                        use od_isa::compatibility32::Segment;
                        let (base_const, limit_const) = match source {
                            Segment::Ds => (super::CTX_DS_BASE, super::CTX_DS_LIMIT),
                            Segment::Es => (super::CTX_ES_BASE, super::CTX_ES_LIMIT),
                            Segment::Cs => (super::CTX_CS_BASE, super::CTX_CS_LIMIT),
                            Segment::Fs => (super::CTX_FS_BASE, super::CTX_FS_LIMIT),
                            Segment::Gs => (super::CTX_GS_BASE, super::CTX_GS_LIMIT),
                            _ => (super::CTX_SS_BASE, super::CTX_SS_LIMIT),
                        };
                        self.load_reg(T1, RegisterView::low(Register::Rbx, OperandSize::Dword));
                        self.load_reg(T0, RegisterView::low(Register::Rax, OperandSize::Byte));
                        self.asm.emit(a64::add_reg(true, ADDR, T1, T0, LSL, 0));
                        self.asm.emit(a64::uxtw(ADDR, ADDR));
                        self.compat_window_gate(ADDR, 1, base_const, limit_const);
                        self.load_mem(1, T0, &[]);
                        self.store_reg(
                            T0,
                            RegisterView::low(Register::Rax, OperandSize::Byte),
                            false,
                        );
                    }
                    // Repeated port I/O: ECX = 0 advances with no access (the
                    // interpreter's first PortIo check); anything else leaves before
                    // the instruction to the general step.
                    C::PortIo { repeated: true, .. } => {
                        let exit = self.exit_before();
                        self.load_reg(T0, RegisterView::low(Register::Rcx, OperandSize::Dword));
                        let done = self.asm.label();
                        let asm = &mut self.asm;
                        asm.cbz_to(true, T0, done);
                        asm.b_to(exit);
                        asm.bind(done);
                    }
                    // Far transfers retire through the privileged helper (their own
                    // boundary), not inline.
                    C::FarCall(_) | C::FarReturn { .. } => return self.privileged_template(insn),
                    _ => return false,
                }
                true
            }
            Operation::Nop
            | Operation::NopModrm
            | Operation::Pause
            | Operation::Endbr64Nop
            | Operation::RdsspqRdxNop
            | Operation::Prefetchw => true,
            Operation::SetCondition { condition, dst, .. } => {
                self.cond_value(condition, T0);
                match dst {
                    Operand::Register(view) => self.store_reg(T0, view, true),
                    Operand::Memory(mem) => {
                        self.address(&mem, false);
                        self.store_mem(1, T0, &[]);
                    }
                    Operand::Immediate(_) => return false,
                }
                true
            }
            Operation::ConditionalMove {
                condition,
                dst,
                src,
            } => {
                // The source is read whatever the condition.
                let size = dst.size();
                if let (Some(host), Some(cond)) = (self.full_dst(dst), arm_cond(condition)) {
                    let source = match src {
                        Operand::Register(view) => self.operand_in(view, T1),
                        other => {
                            self.source_value(other, T1, size, &[]);
                            T1
                        }
                    };
                    let x64 = size == OperandSize::Qword;
                    self.asm.emit(a64::csel(x64, host, source, host, cond));
                    return true;
                }
                self.source_value(src, T1, size, &[]);
                self.load_reg(T0, dst);
                match arm_cond(condition) {
                    Some(cond) => self.asm.emit(a64::csel(true, T2, T1, T0, cond)),
                    None => {
                        self.parity_bit(13);
                        // x13 bit 0 = odd parity; PF = even.
                        let keep = if condition == ConditionCode::Parity {
                            Cond::Ne
                        } else {
                            Cond::Eq
                        };
                        self.asm.emit(a64::and_imm(false, 13, 13, 1).unwrap());
                        self.asm.emit(a64::mrs_nzcv(14));
                        self.asm.emit(a64::tst_reg(false, 13, 13));
                        self.asm.emit(a64::csel(true, T2, T0, T1, keep));
                        self.asm.emit(a64::msr_nzcv(14));
                    }
                }
                self.store_reg(T2, dst, size != OperandSize::Dword);
                true
            }
            Operation::Rdtsc => {
                let exit = self.exit_before();
                let boundary = self.asm.label();
                let short = self.asm.label();
                self.boundaries.push((
                    boundary,
                    short,
                    self.next_rip,
                    self.k,
                    self.defined,
                    xmm_home_mask(&self.home_dirty),
                ));
                let before = self.asm.label();
                self.boundaries_before.push((
                    before,
                    self.rip,
                    self.k,
                    self.defined,
                    xmm_home_mask(&self.home_dirty),
                ));
                let rest = (self.len - self.k - 1) as u32;
                let here = (self.len - self.k) as u32;
                let asm = &mut self.asm;
                asm.emit(a64::mrs_nzcv(16));
                asm.emit(a64::str_imm(8, 16, 21, super::CTX_NZCV));
                emit_pins(asm, self.gpr, false);
                asm.emit(a64::mov_reg(true, 0, 21));
                asm.emit(a64::mov_reg(true, 1, 19));
                asm.mov_imm64(2, self.rip);
                asm.emit(a64::add_imm(true, 3, 20, here, false));
                asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_RDTSC_HELPER));
                emit_restore_deferred_fpsr(asm);
                asm.emit(a64::blr(16));
                emit_pins(asm, self.gpr, true);
                asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_NZCV));
                asm.emit(a64::msr_nzcv(16));
                let negative = asm.label();
                asm.tbnz_to(0, 63, negative);
                asm.emit(a64::sub_imm(true, 20, 0, rest, false));
                asm.tbnz_to(20, 63, short);
                let done = asm.label();
                asm.b_to(done);
                asm.bind(negative);
                // -3: nothing happened, the general path runs it.
                asm.emit(a64::add_imm(true, 9, 0, 3, false));
                asm.cbz_to(true, 9, exit);
                // -4: nothing happened, the loop's boundary before it (the shadow of an STI).
                asm.emit(a64::add_imm(true, 9, 0, 4, false));
                asm.cbz_to(true, 9, before);
                asm.b_to(boundary);
                asm.bind(done);
                true
            }
            // S7-32 J1c (plan J1c-2, D6): MOV r64, CR8 — the cell's low four bits (bit 7 of the
            // cell stands for TPR[3:0] != 0 after a TPR write through the device, `Cr8TprLink`),
            // zero-extended, as the general step reads `cell & 0xf`.
            // REG-PIN stage 4: MOV r64, CR0 / CR4 (`plan`): the value of the run.
            Operation::ReadCr0
            | Operation::ReadCr4
            | Operation::ReadCr4Into(_)
            | Operation::ReadCr3
            | Operation::ReadCr3Into(_)
            | Operation::ReadCr2
            | Operation::ReadCr2Into(_) => {
                let (dst, value, gate) = match insn.operation {
                    Operation::ReadCr0 => (
                        Register::Rax,
                        super::CTX_CR0_VALUE,
                        super::CTX_CONTROL_READS,
                    ),
                    Operation::ReadCr4 => (
                        Register::Rax,
                        super::CTX_CR4_VALUE,
                        super::CTX_CONTROL_READS,
                    ),
                    Operation::ReadCr4Into(dst) => {
                        (dst, super::CTX_CR4_VALUE, super::CTX_CONTROL_READS)
                    }
                    Operation::ReadCr3 => {
                        (Register::Rax, super::CTX_CR3_VALUE, super::CTX_CR3_READS)
                    }
                    Operation::ReadCr3Into(dst) => {
                        (dst, super::CTX_CR3_VALUE, super::CTX_CR3_READS)
                    }
                    Operation::ReadCr2 => {
                        (Register::Rax, super::CTX_CR2_VALUE, super::CTX_CR2_READS)
                    }
                    Operation::ReadCr2Into(dst) => {
                        (dst, super::CTX_CR2_VALUE, super::CTX_CR2_READS)
                    }
                    _ => unreachable!(),
                };
                let exit = self.exit_before();
                let asm = &mut self.asm;
                asm.emit(a64::ldr_imm(8, T0, 21, gate));
                asm.cbz_to(true, T0, exit);
                asm.emit(a64::ldr_imm(8, T0, 21, value));
                self.store_gpr64(T0, dst);
                true
            }
            Operation::ReadControl { cr: 8, dst } => {
                let exit = self.exit_before();
                let asm = &mut self.asm;
                asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_CR8));
                asm.cbz_to(true, 16, exit);
                asm.emit(a64::ldr_imm(1, T0, 16, 0));
                asm.emit(a64::and_imm(false, T0, T0, 0xf).unwrap());
                self.store_gpr64(T0, dst);
                true
            }
            // S7-32 J1c (plan J1c-3, D7): MOV CR8, r64. NZCV is not touched before the call (the
            // compares are `cbz`/`cbnz`): a value with bits 63:4 set (#GP(0)) and a set without
            // the member leave before it; a write of the value the cell holds changes nothing
            // (the cell and the link already agree: the loop's `sync` would do nothing at the
            // boundary after it); a change goes through `cr8_helper`, which retires it and does
            // the loop's boundary after it; when that boundary has a vector to deliver, the code
            // leaves there.
            Operation::WriteControl { cr: 8, src } => {
                let exit = self.exit_before();
                let boundary = self.asm.label();
                let after = self.defined.then(effects_of(insn));
                self.boundaries_after.push((
                    boundary,
                    self.next_rip,
                    self.k,
                    after,
                    xmm_home_mask(&self.home_dirty),
                ));
                let here = (self.len - self.k) as u32;
                self.load_gpr64(T0, src);
                let done = self.asm.label();
                let asm = &mut self.asm;
                asm.emit(a64::lsr_imm(true, T1, T0, 4));
                asm.cbnz_to(true, T1, exit);
                asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_CR8));
                asm.cbz_to(true, 16, exit);
                asm.emit(a64::ldr_imm(1, T2, 16, 0));
                asm.emit(a64::eor_reg(false, T2, T2, T0));
                asm.cbz_to(false, T2, done);
                asm.emit(a64::mrs_nzcv(16));
                asm.emit(a64::str_imm(8, 16, 21, super::CTX_NZCV));
                emit_pins(asm, self.gpr, false);
                asm.emit(a64::mov_reg(true, 0, 21));
                asm.emit(a64::mov_reg(true, 1, 19));
                asm.emit(a64::mov_reg(true, 2, T0));
                asm.emit(a64::add_imm(true, 3, 20, here, false));
                asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_CR8_HELPER));
                emit_restore_deferred_fpsr(asm);
                asm.emit(a64::blr(16));
                emit_pins(asm, self.gpr, true);
                asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_NZCV));
                asm.emit(a64::msr_nzcv(16));
                asm.cbnz_to(true, 0, boundary);
                asm.bind(done);
                true
            }
            Operation::Lods { size } => {
                // The read first (a fault leaves accumulator and RSI atomic, as the
                // general step's), then the accumulator and the index commit; the
                // direction is the state's DF, read after the load.
                self.load_gpr64(ADDR, Register::Rsi);
                if insn.address_size == OperandSize::Dword {
                    self.asm.emit(a64::uxtw(ADDR, ADDR));
                }
                self.load_mem(size_bytes(size), T0, &[]);
                self.store_reg(
                    T0,
                    RegisterView::low(Register::Rax, size),
                    size == OperandSize::Dword,
                );
                let rflags = self.engine.offsets.rflags;
                self.asm.emit(a64::ldr_imm(8, T1, 19, rflags));
                let forward = self.asm.label();
                let done = self.asm.label();
                self.asm.tbz_to(T1, 10, forward);
                self.asm
                    .emit(a64::sub_imm(true, T2, ADDR, size_bytes(size), false));
                self.asm.b_to(done);
                self.asm.bind(forward);
                self.asm
                    .emit(a64::add_imm(true, T2, ADDR, size_bytes(size), false));
                self.asm.bind(done);
                if insn.address_size == OperandSize::Dword {
                    self.asm.emit(a64::uxtw(T2, T2));
                }
                self.store_gpr64(T2, Register::Rsi);
                true
            }
            Operation::RepMovs { size }
            | Operation::RepStos { size }
            | Operation::RepLods { size } => {
                let movs = matches!(insn.operation, Operation::RepMovs { .. });
                let lods = matches!(insn.operation, Operation::RepLods { .. });
                let exit = self.exit_before();
                let partial = self.asm.label();
                self.partials.push((
                    partial,
                    self.rip,
                    self.k,
                    self.defined,
                    xmm_home_mask(&self.home_dirty),
                ));
                let done = self.asm.label();
                let asm = &mut self.asm;
                asm.emit(a64::mrs_nzcv(16));
                asm.emit(a64::str_imm(8, 16, 21, super::CTX_NZCV));
                emit_pins(asm, self.gpr, false);
                asm.emit(a64::mov_reg(true, 0, 21));
                asm.emit(a64::mov_reg(true, 1, 19));
                let address32 = u64::from(matches!(insn.address_size, OperandSize::Dword));
                asm.mov_imm64(
                    2,
                    size.bytes() as u64
                        | if movs { 0x10 } else { 0 }
                        | address32 << 5
                        | if lods { 0x40 } else { 0 },
                );
                asm.mov_imm64(3, u64::from(insn.length));
                asm.mov_imm64(4, self.rip);
                // ADR-0023 C2b/T1: a traced CPL3 REP MOVS/STOS form charges one budget
                // unit per iteration — the helper gets the units left in the run at this
                // instruction (x20 after the block charge, plus this instruction and the
                // block tail) and reports what it consumed in `ctx.rep_consumed`, folded
                // into x20 on the done/partial/leave paths below (1 when unaccounted).
                if self.mode == CodeMode::User && od_isa::execute::cpl3_rep_string_form(insn) {
                    asm.emit(a64::mov_reg(true, 5, 20));
                    asm.emit(a64::add_imm(true, 5, 5, (self.len - self.k) as u32, false));
                } else {
                    asm.mov_imm64(5, 0);
                }
                asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_REP_HELPER));
                emit_restore_deferred_fpsr(asm);
                asm.emit(a64::blr(16));
                emit_pins(asm, self.gpr, true);
                asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_NZCV));
                asm.emit(a64::msr_nzcv(16));
                let done_adj = asm.label();
                let partial_adj = asm.label();
                asm.cbz_to(true, 0, done_adj);
                asm.tbnz_to(0, 1, partial_adj);
                let leave = asm.label();
                let leave_adj = asm.label();
                asm.tbnz_to(0, 2, leave_adj);
                asm.b_to(exit);
                self.leaves.push((
                    leave,
                    self.next_rip,
                    self.k,
                    self.defined,
                    xmm_home_mask(&self.home_dirty),
                ));
                // A budgeted form that completed exactly at the run's budget end must not
                // fall through into the block tail: leave at the next RIP instead (the
                // leave add-back then yields the true remaining budget, 0).
                let budget_leave = asm.label();
                self.leaves.push((
                    budget_leave,
                    self.next_rip,
                    self.k,
                    self.defined,
                    xmm_home_mask(&self.home_dirty),
                ));
                // Retired: the block already charged this instruction 1; fold the rest.
                let asm = &mut self.asm;
                asm.bind(done_adj);
                asm.emit(a64::ldr_imm(8, T0, 21, super::CTX_REP_CONSUMED));
                asm.emit(a64::sub_reg(true, 20, 20, T0, LSL, 0));
                asm.emit(a64::add_imm(true, 20, 20, 1, false));
                asm.tbnz_to(20, 63, budget_leave);
                asm.b_to(done);
                // Partial: the partial boundary credits this instruction and the tail
                // back, so fold the whole consumed count here.
                asm.bind(partial_adj);
                asm.emit(a64::ldr_imm(8, T0, 21, super::CTX_REP_CONSUMED));
                asm.emit(a64::sub_reg(true, 20, 20, T0, LSL, 0));
                asm.b_to(partial);
                asm.bind(leave_adj);
                asm.emit(a64::ldr_imm(8, T0, 21, super::CTX_REP_CONSUMED));
                asm.emit(a64::sub_reg(true, 20, 20, T0, LSL, 0));
                asm.emit(a64::add_imm(true, 20, 20, 1, false));
                asm.tbnz_to(20, 63, budget_leave);
                asm.b_to(leave);
                self.asm.bind(done);
                true
            }
            Operation::RepCmps { .. }
            | Operation::RepneCmps { .. }
            | Operation::RepneCmpsWdqAddr32 { .. }
            | Operation::RepneCmpsbAddr32 => {
                let size = match insn.operation {
                    Operation::RepCmps { size }
                    | Operation::RepneCmps { size }
                    | Operation::RepneCmpsWdqAddr32 { size } => size,
                    Operation::RepneCmpsbAddr32 => OperandSize::Byte,
                    _ => unreachable!("CMPS arm outside its operations"),
                };
                let repeat_while_equal =
                    u64::from(matches!(insn.operation, Operation::RepCmps { .. }));
                // The composition so far first: this one is decided at run time.
                let defined = self.defined;
                self.emit_defined(defined);
                self.defined = Defined::IDENTITY;
                let exit = self.exit_before();
                let partial = self.asm.label();
                self.partials.push((
                    partial,
                    self.rip,
                    self.k,
                    Defined::IDENTITY,
                    xmm_home_mask(&self.home_dirty),
                ));
                let no_compare = self.asm.label();
                let asm = &mut self.asm;
                asm.emit(a64::mrs_nzcv(16));
                asm.emit(a64::str_imm(8, 16, 21, super::CTX_NZCV));
                emit_pins(asm, self.gpr, false);
                asm.emit(a64::mov_reg(true, 0, 21));
                asm.emit(a64::mov_reg(true, 1, 19));
                asm.mov_imm64(2, size.bytes() as u64);
                asm.mov_imm64(3, u64::from(insn.length));
                asm.mov_imm64(4, self.rip);
                asm.mov_imm64(5, repeat_while_equal);
                let address32 = u64::from(matches!(insn.address_size, OperandSize::Dword));
                asm.mov_imm64(6, address32);
                asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_CMPS_HELPER));
                emit_restore_deferred_fpsr(asm);
                asm.emit(a64::blr(16));
                emit_pins(asm, self.gpr, true);
                asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_NZCV));
                asm.emit(a64::msr_nzcv(16));
                asm.tbnz_to(0, 0, exit);
                asm.emit(a64::mov_reg(true, 17, 0));
                asm.tbz_to(17, 2, no_compare);
                // The flags of the last compare (CMP of the RSI element with the RDI one), all six
                // defined from here (also at a partial exit, where the general step's iterations
                // made them so; a retired one gets the static effects of the decode).
                asm.emit(a64::ldr_imm(8, T0, 21, super::CTX_CMP_A));
                asm.emit(a64::ldr_imm(8, T1, 21, super::CTX_CMP_B));
                self.arith_flags(ArithmeticKind::Cmp, size, T0, T1, true, Some(T2));
                let asm = &mut self.asm;
                asm.mov_imm32(T2, od_isa::ARITHMETIC_FLAGS as u32);
                asm.emit(a64::orr_reg(true, 24, 24, T2));
                asm.bind(no_compare);
                asm.tbnz_to(17, 1, partial);
                true
            }
            // REG-PIN stage 5: REPE SCAS through `scas_helper`, the same composition as REPE CMPS
            // (a zero count keeps every flag; the flags of the last compare come from
            // `ctx.cmp_a`/`ctx.cmp_b`; the limit is the loop's partial boundary at this RIP).
            // REPNE SCAS shares the arm with the repeat-while-ZF predicate cleared.
            Operation::RepScas { .. }
            | Operation::RepneScas { .. }
            | Operation::RepneScasWdqAddr32 { .. }
            | Operation::RepneScasbAddr32 => {
                let (size, repeat_while_zf) = match insn.operation {
                    Operation::RepScas { size } => (size, 1u64),
                    Operation::RepneScas { size } | Operation::RepneScasWdqAddr32 { size } => {
                        (size, 0)
                    }
                    Operation::RepneScasbAddr32 => (OperandSize::Byte, 0),
                    _ => unreachable!("SCAS arm outside its operations"),
                };
                let defined = self.defined;
                self.emit_defined(defined);
                self.defined = Defined::IDENTITY;
                let exit = self.exit_before();
                let partial = self.asm.label();
                self.partials.push((
                    partial,
                    self.rip,
                    self.k,
                    Defined::IDENTITY,
                    xmm_home_mask(&self.home_dirty),
                ));
                let no_compare = self.asm.label();
                let address32 = u64::from(matches!(insn.address_size, OperandSize::Dword));
                let asm = &mut self.asm;
                asm.emit(a64::mrs_nzcv(16));
                asm.emit(a64::str_imm(8, 16, 21, super::CTX_NZCV));
                emit_pins(asm, self.gpr, false);
                asm.emit(a64::mov_reg(true, 0, 21));
                asm.emit(a64::mov_reg(true, 1, 19));
                asm.mov_imm64(2, size.bytes() as u64);
                asm.mov_imm64(3, u64::from(insn.length));
                asm.mov_imm64(4, self.rip);
                asm.mov_imm64(5, address32);
                asm.mov_imm64(6, repeat_while_zf);
                asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_SCAS_HELPER));
                emit_restore_deferred_fpsr(asm);
                asm.emit(a64::blr(16));
                emit_pins(asm, self.gpr, true);
                asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_NZCV));
                asm.emit(a64::msr_nzcv(16));
                asm.tbnz_to(0, 0, exit);
                asm.emit(a64::mov_reg(true, 17, 0));
                asm.tbz_to(17, 2, no_compare);
                // The flags of the last compare (CMP of the accumulator with the element read),
                // all six defined from here (also at a partial exit, where the general step's
                // iterations made them so; a zero count keeps their values).
                asm.emit(a64::ldr_imm(8, T0, 21, super::CTX_CMP_A));
                asm.emit(a64::ldr_imm(8, T1, 21, super::CTX_CMP_B));
                self.arith_flags(ArithmeticKind::Cmp, size, T0, T1, true, Some(T2));
                let asm = &mut self.asm;
                asm.mov_imm32(T2, od_isa::ARITHMETIC_FLAGS as u32);
                asm.emit(a64::orr_reg(true, 24, 24, T2));
                asm.bind(no_compare);
                asm.tbnz_to(17, 1, partial);
                true
            }
            Operation::Leave => {
                self.load_gpr64(ADDR, Register::Rbp);
                match pin(Register::Rbp) {
                    Some(host) => {
                        self.load_mem(8, host, &[]);
                        self.rsp_from_addr(8);
                    }
                    None => {
                        self.load_mem(8, T0, &[]);
                        self.rsp_from_addr(8);
                        self.store_gpr64(T0, Register::Rbp);
                    }
                }
                true
            }
            Operation::AddGsLoad { dst, src } => self.alu(
                AluKind::Arith(ArithmeticKind::Add),
                Operand::Register(dst),
                Operand::Memory(src),
                dst.size(),
                true,
                false,
                live_after,
            ),
            Operation::AddFsLoad { dst, src } => {
                let mut src = src;
                src.segment = od_isa::long_decode::MemorySegment::Fs;
                self.alu(
                    AluKind::Arith(ArithmeticKind::Add),
                    Operand::Register(dst),
                    Operand::Memory(src),
                    dst.size(),
                    true,
                    false,
                    live_after,
                )
            }

            Operation::CmpGsLoad { dst, src } => self.alu(
                AluKind::Arith(ArithmeticKind::Cmp),
                Operand::Register(dst),
                Operand::Memory(src),
                dst.size(),
                true,
                false,
                live_after,
            ),
            Operation::CmpFsLoad { dst, src } => {
                let mut src = src;
                src.segment = od_isa::long_decode::MemorySegment::Fs;
                self.alu(
                    AluKind::Arith(ArithmeticKind::Cmp),
                    Operand::Register(dst),
                    Operand::Memory(src),
                    dst.size(),
                    true,
                    false,
                    live_after,
                )
            }

            Operation::LogicGsLoad { kind, dst, src } => self.alu(
                AluKind::Logic(kind),
                Operand::Register(dst),
                Operand::Memory(src),
                dst.size(),
                true,
                false,
                live_after,
            ),
            Operation::LogicFsLoad { kind, dst, src } => {
                let mut src = src;
                src.segment = od_isa::long_decode::MemorySegment::Fs;
                self.alu(
                    AluKind::Logic(kind),
                    Operand::Register(dst),
                    Operand::Memory(src),
                    dst.size(),
                    true,
                    false,
                    live_after,
                )
            }

            Operation::CmpGsMemImm { dst, immediate } => self.alu(
                AluKind::Arith(ArithmeticKind::Cmp),
                Operand::Memory(dst),
                Operand::Immediate(immediate),
                dst.size,
                true,
                false,
                live_after,
            ),
            Operation::CmpFsMemImm { dst, immediate } => {
                let mut dst = dst;
                dst.segment = od_isa::long_decode::MemorySegment::Fs;
                self.alu(
                    AluKind::Arith(ArithmeticKind::Cmp),
                    Operand::Memory(dst),
                    Operand::Immediate(immediate),
                    dst.size,
                    true,
                    false,
                    live_after,
                )
            }

            Operation::AddGsMemImm { dst, immediate } => self.alu(
                AluKind::Arith(ArithmeticKind::Add),
                Operand::Memory(dst),
                Operand::Immediate(immediate),
                dst.size,
                true,
                false,
                live_after,
            ),
            Operation::AddFsMemImm { dst, immediate } => {
                let mut dst = dst;
                dst.segment = od_isa::long_decode::MemorySegment::Fs;
                self.alu(
                    AluKind::Arith(ArithmeticKind::Add),
                    Operand::Memory(dst),
                    Operand::Immediate(immediate),
                    dst.size,
                    true,
                    false,
                    live_after,
                )
            }

            Operation::SubGsMemImm { dst, immediate } => self.alu(
                AluKind::Arith(ArithmeticKind::Sub),
                Operand::Memory(dst),
                Operand::Immediate(immediate),
                dst.size,
                true,
                false,
                live_after,
            ),
            Operation::SubFsMemImm { dst, immediate } => {
                let mut dst = dst;
                dst.segment = od_isa::long_decode::MemorySegment::Fs;
                self.alu(
                    AluKind::Arith(ArithmeticKind::Sub),
                    Operand::Memory(dst),
                    Operand::Immediate(immediate),
                    dst.size,
                    true,
                    false,
                    live_after,
                )
            }

            Operation::LogicGsMemImm {
                kind,
                dst,
                immediate,
            } => self.alu(
                AluKind::Logic(kind),
                Operand::Memory(dst),
                Operand::Immediate(immediate),
                dst.size,
                true,
                false,
                live_after,
            ),
            Operation::LogicFsMemImm {
                kind,
                dst,
                immediate,
            } => {
                let mut dst = dst;
                dst.segment = od_isa::long_decode::MemorySegment::Fs;
                self.alu(
                    AluKind::Logic(kind),
                    Operand::Memory(dst),
                    Operand::Immediate(immediate),
                    dst.size,
                    true,
                    false,
                    live_after,
                )
            }

            Operation::AddGsMem {
                destination,
                source,
            } => self.alu(
                AluKind::Arith(ArithmeticKind::Add),
                Operand::Memory(destination),
                Operand::Register(source),
                destination.size,
                true,
                false,
                live_after,
            ),
            Operation::AddFsMem {
                destination,
                source,
            } => {
                let mut destination = destination;
                destination.segment = od_isa::long_decode::MemorySegment::Fs;
                self.alu(
                    AluKind::Arith(ArithmeticKind::Add),
                    Operand::Memory(destination),
                    Operand::Register(source),
                    destination.size,
                    true,
                    false,
                    live_after,
                )
            }

            Operation::OrGsMem {
                destination,
                source,
            } => self.alu(
                AluKind::Logic(LogicKind::Or),
                Operand::Memory(destination),
                Operand::Register(source),
                destination.size,
                true,
                false,
                live_after,
            ),
            Operation::OrFsMem {
                destination,
                source,
            } => {
                let mut destination = destination;
                destination.segment = od_isa::long_decode::MemorySegment::Fs;
                self.alu(
                    AluKind::Logic(LogicKind::Or),
                    Operand::Memory(destination),
                    Operand::Register(source),
                    destination.size,
                    true,
                    false,
                    live_after,
                )
            }

            Operation::TestGsMemByte { src, immediate } => self.alu(
                AluKind::Logic(LogicKind::Test),
                Operand::Memory(src),
                Operand::Immediate(u64::from(immediate)),
                OperandSize::Byte,
                true,
                false,
                live_after,
            ),
            Operation::TestFsMemByte { src, immediate } => {
                let mut src = src;
                src.segment = od_isa::long_decode::MemorySegment::Fs;
                self.alu(
                    AluKind::Logic(LogicKind::Test),
                    Operand::Memory(src),
                    Operand::Immediate(u64::from(immediate)),
                    OperandSize::Byte,
                    true,
                    false,
                    live_after,
                )
            }

            Operation::TestGsMemWord { src, immediate } => self.alu(
                AluKind::Logic(LogicKind::Test),
                Operand::Memory(src),
                Operand::Immediate(u64::from(immediate)),
                OperandSize::Word,
                true,
                false,
                live_after,
            ),
            Operation::TestFsMemWord { src, immediate } => {
                let mut src = src;
                src.segment = od_isa::long_decode::MemorySegment::Fs;
                self.alu(
                    AluKind::Logic(LogicKind::Test),
                    Operand::Memory(src),
                    Operand::Immediate(u64::from(immediate)),
                    OperandSize::Word,
                    true,
                    false,
                    live_after,
                )
            }

            Operation::TestGsMemWide { src, immediate } => self.alu(
                AluKind::Logic(LogicKind::Test),
                Operand::Memory(src),
                Operand::Immediate(immediate),
                src.size,
                true,
                false,
                live_after,
            ),
            Operation::TestFsMemWide { src, immediate } => {
                let mut src = src;
                src.segment = od_isa::long_decode::MemorySegment::Fs;
                self.alu(
                    AluKind::Logic(LogicKind::Test),
                    Operand::Memory(src),
                    Operand::Immediate(immediate),
                    src.size,
                    true,
                    false,
                    live_after,
                )
            }

            Operation::MovGsStore { dst, src } => {
                self.store_into(dst, Operand::Register(src), true)
            }
            Operation::MovFsStore { dst, src } => {
                let mut dst = dst;
                dst.segment = od_isa::long_decode::MemorySegment::Fs;
                self.store_into(dst, Operand::Register(src), true)
            }

            Operation::MovGsMemByteImm { dst, immediate } => {
                self.store_into(dst, Operand::Immediate(u64::from(immediate)), true)
            }
            Operation::MovFsMemByteImm { dst, immediate } => {
                let mut dst = dst;
                dst.segment = od_isa::long_decode::MemorySegment::Fs;
                self.store_into(dst, Operand::Immediate(u64::from(immediate)), true)
            }

            Operation::MovGsMemImm { dst, immediate } => {
                self.store_into(dst, Operand::Immediate(immediate), true)
            }
            Operation::MovFsMemImm { dst, immediate } => {
                let mut dst = dst;
                dst.segment = od_isa::long_decode::MemorySegment::Fs;
                self.store_into(dst, Operand::Immediate(immediate), true)
            }

            Operation::MovzxGsLoadB { dst, src } | Operation::MovzxGsLoadW { dst, src } => {
                self.load_into(dst, src, true, false)
            }
            Operation::MovzxFsLoadB { dst, src } | Operation::MovzxFsLoadW { dst, src } => {
                let mut src = src;
                src.segment = od_isa::long_decode::MemorySegment::Fs;
                self.load_into(dst, src, true, false)
            }

            Operation::MovsxGsLoadB { dst, src } | Operation::MovsxdGsLoad { dst, src } => {
                self.load_into(dst, src, true, true)
            }
            Operation::MovsxFsLoadB { dst, src } | Operation::MovsxdFsLoad { dst, src } => {
                let mut src = src;
                src.segment = od_isa::long_decode::MemorySegment::Fs;
                self.load_into(dst, src, true, true)
            }

            Operation::LockIncMem { destination } => self.alu(
                AluKind::Arith(ArithmeticKind::Inc),
                Operand::Memory(destination),
                Operand::Immediate(1),
                destination.size,
                false,
                true,
                live_after,
            ),
            Operation::LockDecMem { destination } => self.alu(
                AluKind::Arith(ArithmeticKind::Dec),
                Operand::Memory(destination),
                Operand::Immediate(1),
                destination.size,
                false,
                true,
                live_after,
            ),
            Operation::LockAddMem {
                destination,
                immediate,
            } => self.alu(
                AluKind::Arith(ArithmeticKind::Add),
                Operand::Memory(destination),
                Operand::Immediate(immediate),
                destination.size,
                false,
                true,
                live_after,
            ),
            Operation::LockSubMem {
                destination,
                immediate,
            } => self.alu(
                AluKind::Arith(ArithmeticKind::Sub),
                Operand::Memory(destination),
                Operand::Immediate(immediate),
                destination.size,
                false,
                true,
                live_after,
            ),
            Operation::LockSubDwordImm8 {
                destination,
                immediate,
            } => self.alu(
                AluKind::Arith(ArithmeticKind::Sub),
                Operand::Memory(destination),
                Operand::Immediate(immediate),
                destination.size,
                false,
                true,
                live_after,
            ),

            Operation::LockAddMemReg {
                destination,
                source,
            } => self.alu(
                AluKind::Arith(ArithmeticKind::Add),
                Operand::Memory(destination),
                Operand::Register(source),
                destination.size,
                false,
                true,
                live_after,
            ),
            Operation::LockSubMemReg {
                destination,
                source,
            } => self.alu(
                AluKind::Arith(ArithmeticKind::Sub),
                Operand::Memory(destination),
                Operand::Register(source),
                destination.size,
                false,
                true,
                live_after,
            ),
            Operation::LockOrMem {
                destination,
                immediate,
            } => self.alu(
                AluKind::Logic(LogicKind::Or),
                Operand::Memory(destination),
                Operand::Immediate(immediate),
                destination.size,
                false,
                true,
                live_after,
            ),
            Operation::LockAndMem {
                destination,
                immediate,
            } => self.alu(
                AluKind::Logic(LogicKind::And),
                Operand::Memory(destination),
                Operand::Immediate(immediate),
                destination.size,
                false,
                true,
                live_after,
            ),
            Operation::LockXorMem {
                destination,
                immediate,
            } => self.alu(
                AluKind::Logic(LogicKind::Xor),
                Operand::Memory(destination),
                Operand::Immediate(immediate),
                destination.size,
                false,
                true,
                live_after,
            ),
            Operation::LockLogicMemReg {
                kind,
                destination,
                source,
            } => self.alu(
                AluKind::Logic(kind),
                Operand::Memory(destination),
                Operand::Register(source),
                destination.size,
                false,
                true,
                live_after,
            ),
            Operation::Bswap { dst } => {
                self.load_reg(T0, dst);
                self.asm
                    .emit(a64::rev(dst.size() == OperandSize::Qword, T0, T0));
                self.store_reg(T0, dst, true);
                true
            }
            Operation::Invlpg => {
                // A sibling may have committed a watched write while this engine was running.
                // Retire INVLPG first, then leave at its architectural boundary so the set loop
                // can drain this engine's journal before executing the next instruction.
                let boundary = self.asm.label();
                let after = self.defined.then(effects_of(insn));
                self.boundaries_after.push((
                    boundary,
                    self.next_rip,
                    self.k,
                    after,
                    xmm_home_mask(&self.home_dirty),
                ));
                let exit = self.exit_before();
                let asm = &mut self.asm;
                asm.emit(a64::ldr_imm(8, T0, 21, super::CTX_WATCH_PENDING));
                asm.cbz_to(true, T0, exit);
                asm.emit(a64::ldr_imm(1, T1, T0, 0));
                asm.cbnz_to(true, T1, boundary);
                true
            }
            Operation::Lfence => {
                if self.memory_order == super::MemoryOrder::Tso {
                    self.asm.emit(0xD503_39BF); // DMB ISHLD
                }
                true
            }
            Operation::Mfence | Operation::Sfence => {
                if self.memory_order == super::MemoryOrder::Tso {
                    self.asm.emit(0xD503_3BBF); // DMB ISH
                }
                true
            }
            Operation::ClearDirectionFlag | Operation::SetDirectionFlag => {
                let rflags = self.engine.offsets.rflags;
                let asm = &mut self.asm;
                asm.emit(a64::ldr_imm(8, T0, 19, rflags));
                if matches!(insn.operation, Operation::ClearDirectionFlag) {
                    asm.emit(a64::and_imm(true, T0, T0, !(1u64 << 10)).unwrap());
                } else {
                    asm.emit(a64::orr_imm(true, T0, T0, 1u64 << 10).unwrap());
                }
                asm.emit(a64::str_imm(8, T0, 19, rflags));
                true
            }
            Operation::Bit { kind, dst, offset } => self.bit(kind, dst, offset, live_after, false),
            // S7-32 J1b: the LOCK bit forms of the profile decoder (BTS/BTR m64, r64 and m32/m64,
            // imm8).
            Operation::LockBitMem { kind, base, source } => self.bit(
                kind,
                Operand::Memory(base),
                od_isa::long_decode::BitOffset::Register(source),
                live_after,
                true,
            ),
            Operation::LockBitMemImm {
                kind,
                destination,
                bit,
            } => self.bit(
                kind,
                Operand::Memory(destination),
                od_isa::long_decode::BitOffset::Immediate(bit),
                live_after,
                true,
            ),
            Operation::LockedRmw { op, destination } => {
                self.locked_rmw(op, destination, live_after)
            }
            Operation::XchgMemory { register, memory } => self.xchg_mem(memory, register),
            // TURBO_GEEKBENCH T8: register XCHG — both operands snapshotted first (the same
            // register twice is a no-op), then stored back swapped; no flags change.
            Operation::Xchg { left, right } => {
                self.load_reg(T0, left);
                self.load_reg(T1, right);
                self.store_reg(T0, right, true);
                self.store_reg(T1, left, true);
                true
            }
            Operation::Cmpxchg16b { destination } => self.cmpxchg16b(destination),
            Operation::Divide { signed, divisor } => {
                // The source first (an exit happens before anything changes), then the helper.
                self.source_value(divisor, T1, size, &[]);
                let exit = self.exit_before();
                let asm = &mut self.asm;
                asm.emit(a64::mrs_nzcv(16));
                asm.emit(a64::str_imm(8, 16, 21, super::CTX_NZCV));
                emit_pins(asm, self.gpr, false);
                asm.emit(a64::mov_reg(true, 0, 19));
                asm.emit(a64::mov_reg(true, 1, T1));
                asm.mov_imm64(
                    2,
                    u64::from(size_bytes(size)) | if signed { 0x100 } else { 0 },
                );
                asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_DIV_HELPER));
                emit_restore_deferred_fpsr(asm);
                asm.emit(a64::blr(16));
                emit_pins(asm, self.gpr, true);
                asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_NZCV));
                asm.emit(a64::msr_nzcv(16));
                asm.cbnz_to(true, 0, exit);
                true
            }
            Operation::SubGsMem { dst, src } => {
                self.address(&src, true);
                self.load_mem(8, T1, &[]);
                self.load_reg(T0, dst);
                self.arith_flags(
                    ArithmeticKind::Sub,
                    OperandSize::Qword,
                    T0,
                    T1,
                    live_after != 0,
                    Some(T2),
                );
                self.store_reg(T2, dst, false);
                true
            }
            Operation::SubFsMem { dst, src } => {
                let mut src = src;
                src.segment = od_isa::long_decode::MemorySegment::Fs;
                self.address(&src, true);
                self.load_mem(8, T1, &[]);
                self.load_reg(T0, dst);
                self.arith_flags(
                    ArithmeticKind::Sub,
                    OperandSize::Qword,
                    T0,
                    T1,
                    live_after != 0,
                    Some(T2),
                );
                self.store_reg(T2, dst, false);
                true
            }

            Operation::CmpGsMem { dst, src } => {
                self.address(&dst, true);
                self.load_mem(size_bytes(dst.size), T0, &[]);
                self.load_reg(T1, src);
                if live_after != 0 {
                    self.arith_flags(ArithmeticKind::Cmp, dst.size, T0, T1, true, Some(T2));
                }
                true
            }
            Operation::CmpFsMem { dst, src } => {
                let mut dst = dst;
                dst.segment = od_isa::long_decode::MemorySegment::Fs;
                self.address(&dst, true);
                self.load_mem(size_bytes(dst.size), T0, &[]);
                self.load_reg(T1, src);
                if live_after != 0 {
                    self.arith_flags(ArithmeticKind::Cmp, dst.size, T0, T1, true, Some(T2));
                }
                true
            }

            // REG-PIN stage 4: POPCNT (SDM Vol. 2B "POPCNT"): the count of the source's set bits
            // by the NEON CNT/ADDV of its eight bytes (the source zero-extended to 64 bits); ZF =
            // (source = 0), CF, OF, SF, AF and PF cleared, as the general step's
            // `step_popcnt_crc32` does.
            Operation::Popcnt { dst, src } => {
                self.source_value(src, T1, dst.size(), &[]);
                let asm = &mut self.asm;
                asm.emit(a64::fmov_d_x(0, T1));
                asm.emit(a64::cnt8b(0, 0));
                asm.emit(a64::addv8b(0, 0));
                asm.emit(a64::fmov_w_s(T0, 0));
                // N = 0, Z = (count = 0), C = 1 (CF = 0), V = 0: a compare of the count with 0.
                asm.emit(a64::subs_imm(false, XZR, T0, 0, false));
                // PF = 0 (the low byte of x26 has odd parity), AF = 0.
                asm.emit(a64::movz(true, 26, 1, 0));
                asm.emit(a64::movz(true, 27, 0, 0));
                self.store_reg(T0, dst, true);
                true
            }
            // CRC32 (SDM Vol. 2B "CRC32"): the accumulator (low 32 bits of `dst`) extended by
            // the source chunk through the scalar CRC32C of the chunk width; the result is
            // zero-extended into `dst` by the W-register write and the store. No flags change.
            Operation::Crc32 { dst, src } => {
                let size = match src {
                    Operand::Register(view) => view.size(),
                    Operand::Memory(m) => m.size,
                    Operand::Immediate(_) => {
                        unreachable!("the decoder gives no immediate CRC32 source")
                    }
                };
                self.source_value(src, T1, size, &[]);
                self.load_gpr64(T0, dst.register());
                let asm = &mut self.asm;
                asm.emit(match size {
                    OperandSize::Byte => a64::crc32cb(T0, T0, T1),
                    OperandSize::Word => a64::crc32ch(T0, T0, T1),
                    OperandSize::Dword => a64::crc32cw(T0, T0, T1),
                    _ => a64::crc32cx(T0, T0, T1),
                });
                self.store_reg(T0, dst, true);
                true
            }
            // TURBO_NEON_DIRECT N1: VEX BMI GPR forms do not require AVX state. The
            // source lands in T1, aux (count/control/src1; low-dest for MULX, where the load
            // is dead) in T0.
            Operation::Bmi {
                kind,
                dst,
                aux,
                src,
                immediate,
            } => {
                use od_isa::long_decode::BmiKind as BK;
                let x64 = dst.size() == OperandSize::Qword;
                self.source_value(src, T1, dst.size(), &[]);
                if let Some(view) = aux {
                    self.load_gpr64(T0, view.register());
                }
                if kind == BK::Mulx {
                    // Implicit EDX/RDX multiplicand into x14 (snapshot before any write).
                    self.load_gpr64(14, Register::Rdx);
                }
                let bextr_exit = if kind == BK::Bextr {
                    Some(self.exit_before())
                } else {
                    None
                };
                let asm = &mut self.asm;
                match kind {
                    BK::Andn => {
                        // SDM: dst = (!SRC1) & SRC2 where SRC1 = vvvv (T0), SRC2 = r/m (T1):
                        // BIC T0, T1, T0. Flags: SF/ZF from the result, CF/OF clear.
                        asm.emit(a64::bic_reg(x64, T0, T1, T0));
                        if x64 {
                            asm.emit(a64::tst_reg(true, T0, T0));
                        } else {
                            asm.emit(a64::lsl_imm(true, 12, T0, 32));
                            asm.emit(a64::tst_reg(true, 12, 12));
                        }
                        asm.emit(a64::movz(false, 26, 1, 0));
                        asm.emit(a64::movz(true, 27, 0, 0));
                        asm.emit(a64::movz(false, 14, 2, 0));
                        asm.emit(a64::rmif(14, 0, 0b0011));
                        self.store_reg(T0, dst, true);
                    }
                    BK::Sarx => {
                        asm.emit(a64::asrv(x64, T0, T1, T0));
                        self.store_reg(T0, dst, true);
                    }
                    BK::Shlx => {
                        asm.emit(a64::lslv(x64, T0, T1, T0));
                        self.store_reg(T0, dst, true);
                    }
                    BK::Shrx => {
                        asm.emit(a64::lsrv(x64, T0, T1, T0));
                        self.store_reg(T0, dst, true);
                    }
                    BK::Rorx => {
                        asm.emit(a64::movz(false, T0, u32::from(immediate), 0));
                        asm.emit(a64::rorv(x64, T0, T1, T0));
                        self.store_reg(T0, dst, true);
                    }
                    BK::Mulx => {
                        // SDM: multiplicands are implicit EDX/RDX (x14, loaded above) and
                        // the r/m operand (T1); the low half goes to VEX.vvvv (aux), the
                        // high half to ModRM.reg (dst) — aliased dst==aux keeps the high
                        // half, so the low store comes first.
                        if x64 {
                            asm.emit(a64::umulh(13, 14, T1));
                            asm.emit(a64::mul(true, T0, 14, T1));
                        } else {
                            // Zero-extend both operands, take the full 64-bit product:
                            // low32 -> aux, bits [63:32] -> dst. (UMULH would give [127:64].)
                            asm.emit(a64::mov_reg(false, T1, T1));
                            asm.emit(a64::mov_reg(false, 14, 14));
                            asm.emit(a64::mul(true, T0, 14, T1));
                            asm.emit(a64::mov_reg(true, 13, T0));
                            asm.emit(a64::lsr_imm(true, 13, 13, 32));
                        }
                        if let Some(view) = aux {
                            // The dword low half is not zero-extended in T0 (full product).
                            self.store_reg(T0, view, false);
                        }
                        self.store_reg(13, dst, true);
                    }
                    BK::Blsi | BK::Blsr | BK::Blsmsk => {
                        // t in x13. SDM flags: CF = (src != 0) for BLSI, (src == 0) for
                        // BLSR/BLSMSK; ZF = (t == 0) except BLSMSK (always clear); SF = t
                        // MSB; OF clear; AF/PF undefined (written 0: x26 = 1, x27 = 0).
                        match kind {
                            BK::Blsi => {
                                asm.emit(a64::sub_reg(x64, 13, 31, T1, LSL, 0));
                                asm.emit(a64::and_reg(x64, 13, T1, 13));
                            }
                            BK::Blsr => {
                                asm.emit(a64::sub_imm(x64, 13, T1, 1, false));
                                asm.emit(a64::and_reg(x64, 13, T1, 13));
                            }
                            _ => {
                                asm.emit(a64::sub_imm(x64, 13, T1, 1, false));
                                asm.emit(a64::eor_reg(x64, 13, T1, 13));
                            }
                        }
                        // Host C (inverted by `flags_image`) from the tst of the source:
                        // BLSI needs host C = (src == 0), the others host C = (src != 0).
                        asm.emit(a64::tst_reg(true, T1, T1));
                        asm.emit(a64::cset(true, 14, Cond::Eq));
                        if kind != BK::Blsi {
                            asm.emit(a64::eor_imm(false, 14, 14, 1).unwrap());
                        }
                        asm.emit(a64::lsl_imm(false, 14, 14, 1));
                        if x64 {
                            asm.emit(a64::tst_reg(true, 13, 13));
                        } else {
                            asm.emit(a64::lsl_imm(true, 12, 13, 32));
                            asm.emit(a64::tst_reg(true, 12, 12));
                        }
                        asm.emit(a64::movz(false, 26, 1, 0));
                        asm.emit(a64::movz(true, 27, 0, 0));
                        // N/Z from the tst (BLSMSK writes Z=0 via the mask), C from r14, V = 0.
                        let mask = if kind == BK::Blsmsk { 0b0111 } else { 0b0011 };
                        asm.emit(a64::rmif(14, 0, mask));
                        self.store_reg(13, dst, true);
                    }
                    BK::Bextr => {
                        // Out-of-range control (idx >= width, len > width, len == 64) bails
                        // to the general step before the instruction. The checks use only
                        // arithmetic and cbz/cbnz on computed values — no flag-setting
                        // instruction — so the checks themselves never touch guest flags
                        // (the template writes BEXTR's own flags at the end).
                        let width: u32 = if x64 { 64 } else { 32 };
                        let exit = bextr_exit.expect("BEXTR exit label");
                        // len > width: (width - len) sign-extends negative.
                        asm.emit(a64::ubfx(false, 14, T0, 8, 8));
                        asm.emit(a64::movz(false, 12, width, 0));
                        asm.emit(a64::sub_reg(false, 13, 12, 14, LSL, 0));
                        asm.emit(a64::asr_imm(false, 13, 13, 31));
                        asm.cbnz_to(true, 13, exit);
                        if x64 {
                            // len == 64: the mask shift would wrap modulo 64.
                            asm.emit(a64::movz(false, 12, 64, 0));
                            asm.emit(a64::sub_reg(false, 13, 14, 12, LSL, 0));
                            asm.cbz_to(true, 13, exit);
                        }
                        // idx >= width: (idx - width) is non-negative.
                        asm.emit(a64::movz(false, 12, width, 0));
                        asm.emit(a64::ubfx(false, 13, T0, 0, 8));
                        asm.emit(a64::sub_reg(false, 13, 13, 12, LSL, 0));
                        asm.emit(a64::asr_imm(false, 13, 13, 31));
                        asm.cbz_to(true, 13, exit);
                        // Reload idx/len for the computation.
                        asm.emit(a64::ubfx(false, 13, T0, 0, 8));
                        asm.emit(a64::ubfx(false, 14, T0, 8, 8));
                        asm.emit(a64::lsrv(x64, T1, T1, 13));
                        asm.emit(a64::movz(false, 12, 1, 0));
                        asm.emit(a64::lslv(true, 12, 12, 14));
                        asm.emit(a64::sub_imm(true, 12, 12, 1, false));
                        asm.emit(a64::and_reg(x64, T1, T1, 12));
                        // SDM flags: ZF = (result == 0), CF/OF clear; AF/SF/PF undefined
                        // (written 0). Z comes from this tst; the rmif preserves it.
                        asm.emit(a64::tst_reg(true, T1, T1));
                        asm.emit(a64::movz(false, 26, 1, 0));
                        asm.emit(a64::movz(true, 27, 0, 0));
                        asm.emit(a64::movz(false, 14, 2, 0));
                        asm.emit(a64::rmif(14, 0, 0b0011));
                        self.store_reg(T1, dst, true);
                    }
                    BK::Pdep | BK::Pext | BK::Bzhi => {
                        unreachable!("general-step BMI forms are not admitted")
                    }
                }
                true
            }
            Operation::BitScan { kind, dst, src } => {
                // The F3 direct path uses count semantics only when the matching CPUID bit is
                // set; otherwise the general step executes the legacy BSF/BSR interpretation.
                let count = insn.prefixes.group1 == Some(0xf3);
                if count {
                    // Unsupported count features retain BSF/BSR semantics in the general step.
                    let exit = self.exit_before();
                    self.asm
                        .emit(a64::ldr_imm(8, 16, 21, super::CTX_COUNT_FEATURES));
                    let mask = match kind {
                        od_isa::long_decode::BitScanKind::Forward => 1,
                        od_isa::long_decode::BitScanKind::Reverse => 2,
                    };
                    self.asm.emit(a64::and_imm(false, 16, 16, mask).unwrap());
                    self.asm.cbz_to(true, 16, exit);
                }
                self.source_value(src, T1, dst.size(), &[]);
                self.load_gpr64(T0, dst.register());
                let asm = &mut self.asm;
                match kind {
                    od_isa::long_decode::BitScanKind::Forward => {
                        asm.emit(a64::rbit(true, 13, T1));
                        asm.emit(a64::clz(true, 13, 13));
                        if count {
                            // CLZ of a zero source is 64; TZCNT wants the operand width.
                            // (Admission admits only Dword/Qword; Word is the general step.)
                            let (x64, width) = match dst.size() {
                                OperandSize::Dword => (false, 32),
                                OperandSize::Qword => (true, 64),
                                _ => unreachable!("BitScan admission is Dword/Qword only"),
                            };
                            asm.emit(a64::tst_reg(true, T1, T1));
                            asm.emit(a64::movz(x64, 14, width, 0));
                            asm.emit(a64::csel(true, 13, 14, 13, Cond::Eq));
                        }
                    }
                    od_isa::long_decode::BitScanKind::Reverse => {
                        if count {
                            // LZCNT: CLZ at the operand width (zero -> width directly).
                            debug_assert!(matches!(
                                dst.size(),
                                OperandSize::Dword | OperandSize::Qword
                            ));
                            asm.emit(a64::clz(dst.size() == OperandSize::Qword, 13, T1));
                        } else {
                            asm.emit(a64::clz(true, 13, T1));
                            asm.emit(a64::movz(false, 14, 63, 0));
                            asm.emit(a64::sub_reg(false, 13, 14, 13, LSL, 0));
                        }
                    }
                }
                asm.emit(a64::tst_reg(true, T1, T1));
                if count {
                    asm.emit(a64::mov_reg(true, T2, 13));
                    // PF convention of `flags_image`: x26 = 1 (odd) clears PF.
                    asm.emit(a64::movz(false, 26, 1, 0));
                } else {
                    // The destination only for a nonzero source (a zero one leaves all 64 bits).
                    asm.emit(a64::csel(true, T2, T0, 13, Cond::Eq));
                    // PF: parity of the whole source folded into the low byte of x26; AF clear.
                    asm.emit(a64::eor_reg_shift(true, 26, T1, T1, a64::LSR, 32));
                    asm.emit(a64::eor_reg_shift(false, 26, 26, 26, a64::LSR, 16));
                    asm.emit(a64::eor_reg_shift(false, 26, 26, 26, a64::LSR, 8));
                    asm.emit(a64::and_imm(false, 26, 26, 0xff).unwrap());
                }
                asm.emit(a64::movz(true, 27, 0, 0));
                if count {
                    // SDM: CF is set when the source is zero. Host C (inverted by
                    // `flags_image`) must be !zero, from the tst Z above; the cset/eor/lsl
                    // chain sets no flags. Set Z from the result before merging C.
                    asm.emit(a64::cset(true, 14, Cond::Eq));
                    asm.emit(a64::eor_imm(false, 14, 14, 1).unwrap());
                    asm.emit(a64::lsl_imm(false, 14, 14, 1));
                    asm.emit(a64::tst_reg(true, 13, 13));
                } else {
                    // N = 0, C = 1 (CF = 0), V = 0; Z from the tst above.
                    asm.emit(a64::movz(false, 14, 2, 0));
                }
                asm.emit(a64::rmif(14, 0, 0b1011));
                match dst.size() {
                    OperandSize::Word => self.store_reg(
                        T2,
                        RegisterView::low(dst.register(), OperandSize::Word),
                        true,
                    ),
                    _ => self.store_gpr64(T2, dst.register()),
                }
                true
            }
            Operation::PushFlags => {
                self.flags_image(T0);
                self.addr_below_rsp(8);
                self.store_mem(8, T0, &[]);
                self.store_gpr64(ADDR, Register::Rsp);
                true
            }
            Operation::PushMemory { source } => {
                self.segmented_address(&source, source.segment);
                self.load_mem(8, T0, &[]);
                self.addr_below_rsp(8);
                self.store_mem(8, T0, &[]);
                self.store_gpr64(ADDR, Register::Rsp);
                true
            }
            Operation::PushGsMem { source } => {
                let mut source = source;
                source.segment = od_isa::long_decode::MemorySegment::Gs;
                self.segmented_address(&source, source.segment);
                self.load_mem(8, T0, &[]);
                self.addr_below_rsp(8);
                self.store_mem(8, T0, &[]);
                self.store_gpr64(ADDR, Register::Rsp);
                true
            }
            Operation::PushFsMem { source } => {
                let mut source = source;
                source.segment = od_isa::long_decode::MemorySegment::Fs;
                self.segmented_address(&source, source.segment);
                self.load_mem(8, T0, &[]);
                self.addr_below_rsp(8);
                self.store_mem(8, T0, &[]);
                self.store_gpr64(ADDR, Register::Rsp);
                true
            }
            Operation::PushImmediate { value } => {
                self.mov_imm(T0, value);
                self.addr_below_rsp(8);
                self.store_mem(8, T0, &[]);
                self.store_gpr64(ADDR, Register::Rsp);
                true
            }
            Operation::SignExtendAccumulator { double_width } => {
                self.load_gpr64(T0, Register::Rax);
                match (size, double_width) {
                    (OperandSize::Qword, true) => {
                        self.asm.emit(a64::asr_imm(true, T0, T0, 63));
                        self.store_gpr64(T0, Register::Rdx);
                    }
                    (OperandSize::Dword, true) => {
                        self.asm.emit(a64::asr_imm(false, T0, T0, 31));
                        self.store_gpr64(T0, Register::Rdx);
                    }
                    (OperandSize::Qword, false) => {
                        self.asm.emit(a64::sxtw(T0, T0));
                        self.store_gpr64(T0, Register::Rax);
                    }
                    _ => {
                        // CWDE: EAX = sign-extended AX, upper half of RAX clear.
                        self.asm.emit(a64::sbfx(false, T0, T0, 0, 16));
                        self.store_gpr64(T0, Register::Rax);
                    }
                }
                true
            }
            Operation::ImulImmediate {
                dst,
                src,
                immediate,
            } => {
                let live = live_after & (F_CF | F_OF) != 0;
                self.source_value(src, T0, dst.size(), &[]);
                self.mov_imm(T1, immediate & dst.size().mask());
                self.imul_into(dst.size(), live);
                self.store_reg(T2, dst, true);
                true
            }
            Operation::Mul { signed, operand } => {
                let live = live_after & (F_CF | F_OF) != 0;
                if size == OperandSize::Qword {
                    let b = match operand {
                        Operand::Register(view) => self.operand_in(view, T1),
                        other => {
                            self.source_value(other, T1, size, &[]);
                            T1
                        }
                    };
                    let a = self.gpr_in(Register::Rax, T0);
                    // The high half first: the low one goes straight into a pinned RAX, and the
                    // operand may be RAX or RDX.
                    let low = pin(Register::Rax).unwrap_or(T2);
                    let asm = &mut self.asm;
                    if signed {
                        asm.emit(a64::smulh(13, a, b));
                    } else {
                        asm.emit(a64::umulh(13, a, b));
                    }
                    asm.emit(a64::mul(true, low, a, b));
                    if low == T2 {
                        self.store_gpr64(T2, Register::Rax);
                    }
                    self.store_gpr64(13, Register::Rdx);
                    if live {
                        if signed {
                            self.asm
                                .emit(a64::eor_reg_shift(true, 13, 13, low, a64::ASR, 63));
                        }
                    }
                } else if matches!(size, OperandSize::Byte | OperandSize::Word) {
                    // Narrow MUL/IMUL: the full product at 64 bits (operands sign-extended
                    // when signed), stored partial to AX/AH (byte) or AX/DX (word); the
                    // shared tail below reads the overflow marker in x13.
                    let bits = size_bytes(size) * 8;
                    self.source_value(operand, T1, size, &[]);
                    self.load_reg(T0, RegisterView::low(Register::Rax, size));
                    if signed {
                        self.asm.emit(a64::sbfx(true, T0, T0, 0, bits));
                        self.asm.emit(a64::sbfx(true, T1, T1, 0, bits));
                    }
                    self.asm.emit(a64::mul(true, T2, T0, T1));
                    self.store_reg(T2, RegisterView::low(Register::Rax, size), false);
                    self.asm.emit(a64::lsr_imm(true, 14, T2, bits));
                    if size == OperandSize::Byte {
                        self.store_reg(
                            14,
                            RegisterView::high_byte(Register::Rax, false)
                                .expect("legacy AH alias is valid"),
                            false,
                        );
                    } else {
                        self.store_reg(14, RegisterView::low(Register::Rdx, size), false);
                    }
                    if live {
                        if signed {
                            self.asm.emit(a64::sbfx(true, 13, T2, 0, bits));
                            self.asm.emit(a64::eor_reg(true, 13, 13, T2));
                        } else {
                            self.asm.emit(a64::lsr_imm(true, 13, T2, bits));
                        }
                    }
                } else {
                    self.source_value(operand, T1, size, &[]);
                    self.load_reg(T0, RegisterView::low(Register::Rax, OperandSize::Dword));
                    let asm = &mut self.asm;
                    if signed {
                        asm.emit(a64::smull(T2, T0, T1));
                    } else {
                        asm.emit(a64::mul(true, T2, T0, T1));
                    }
                    asm.emit(a64::lsr_imm(true, 13, T2, 32));
                    asm.emit(a64::uxtw(14, T2));
                    self.store_gpr64(14, Register::Rax);
                    self.asm.emit(a64::uxtw(13, 13));
                    self.store_gpr64(13, Register::Rdx);
                    if live && signed {
                        self.asm.emit(a64::sxtw(13, T2));
                        self.asm.emit(a64::eor_reg(true, 13, 13, T2));
                    }
                }
                let asm = &mut self.asm;
                if live {
                    // x13 != 0: overflow.
                    asm.emit(a64::clz(true, 14, 13));
                    asm.emit(a64::lsr_imm(true, 14, 14, 6));
                    asm.emit(a64::eor_imm(false, 15, 14, 1).unwrap());
                    asm.emit(a64::orr_reg_shift(false, 15, 15, 14, LSL, 1));
                    asm.emit(a64::rmif(15, 0, 3));
                }
                true
            }
            Operation::Cli => {
                let rflags = self.engine.offsets.rflags;
                let asm = &mut self.asm;
                asm.emit(a64::ldr_imm(8, T0, 19, rflags));
                asm.emit(a64::and_imm(true, T0, T0, !(1u64 << 9)).unwrap());
                asm.emit(a64::str_imm(8, T0, 19, rflags));
                true
            }
            Operation::CarryFlag { op } => {
                // The guest CF lives inverted in the host C flag, inserted by `rmif` from
                // bit 1 of the source: STC clears C, CLC sets it, CMC flips it.
                let asm = &mut self.asm;
                match op {
                    CarryFlagOp::Clear => {
                        asm.emit(a64::movz(false, 14, 2, 0));
                        asm.emit(a64::rmif(14, 0, 2));
                    }
                    CarryFlagOp::Set => {
                        asm.emit(a64::movz(false, 14, 0, 0));
                        asm.emit(a64::rmif(14, 0, 2));
                    }
                    CarryFlagOp::Complement => {
                        asm.emit(a64::mrs_nzcv(14));
                        asm.emit(a64::ubfx(false, 15, 14, 29, 1));
                        asm.emit(a64::eor_imm(false, 15, 15, 1).unwrap());
                        asm.emit(a64::lsl_imm(false, 14, 15, 1));
                        asm.emit(a64::rmif(14, 0, 2));
                    }
                }
                true
            }
            // TURBO_GEEKBENCH T6/T7/T8: the privileged/system families through
            // `privileged_template` (see its doc): CR writes, SWAPGS, SYSCALL/SYSRET,
            // FXSAVE/XSAVE and the descriptor-table family.
            Operation::WriteCr0
            | Operation::WriteCr0Rdi
            | Operation::WriteCr4
            | Operation::WriteCr4From(_)
            | Operation::WriteCr3
            | Operation::WriteCr3From(_)
            | (Operation::WriteControl { cr: 0 | 2, .. })
            | Operation::Swapgs
            | Operation::Syscall
            | Operation::Sysret
            | Operation::LoadGdtr { .. }
            | Operation::LoadIdtr { .. }
            | Operation::StoreGdtr { .. }
            | Operation::StoreIdtr { .. }
            | Operation::PopFlags
            | Operation::Compat32(
                od_isa::compatibility32::CompatOperation::FarCall(_)
                | od_isa::compatibility32::CompatOperation::FarReturn { .. },
            )
            | Operation::X87 { .. }
            | Operation::X87Image { .. }
            | Operation::F2xm1
            | Operation::Fyl2x
            | Operation::Fptan
            | Operation::Fpatan
            | Operation::Fyl2xp1
            | Operation::Fsincos
            | Operation::Fsin
            | Operation::Fcos
            | Operation::Fwait
            | Operation::FxsaveRipRelative(_)
            | Operation::Fxsave64RaxDisp8(_)
            | Operation::Fxsave64R12(_)
            | Operation::Fxrstor64RbxDisp8(_)
            | Operation::Fxrstor64RipRelative(_)
            | Operation::Fxrstor64Rdi(_)
            | Operation::Fxsave { .. }
            | Operation::Fxrstor { .. }
            | Operation::Xsave { .. }
            | Operation::Xrstor { .. } => self.privileged_template(insn),
            _ if is_x87_opcode(insn) => self.privileged_template(insn),
            Operation::InAlDx
            | Operation::OutDxAl
            | Operation::InAlImm8 { .. }
            | Operation::OutImm8Al { .. }
                if port_form(insn) =>
            {
                // REG-PIN stage 10: the port access (the helper). The port is the immediate for
                // `E4 ib`/`E6 ib`, DX[15:0] for `EC`/`EE`; the byte of an `OUT` is AL in the
                // state. The helper reaches the set loop's port view once and writes AL for a
                // read. A refusal (status 1) ends the run before the instruction: the error is in
                // the engine and the loop runs the instruction in the general step, which reaches
                // the device only once. A retired access (status 2) leaves the boundary after the
                // instruction to the loop (`EXIT_PORT_BOUNDARY`), as the general step's loop polls
                // its stop conditions after every instruction.
                let write = matches!(
                    insn.operation,
                    Operation::OutDxAl | Operation::OutImm8Al { .. }
                );
                let immediate = match insn.operation {
                    Operation::InAlImm8 { port } | Operation::OutImm8Al { port } => {
                        Some(u32::from(port))
                    }
                    _ => None,
                };
                let dx = self.gpr_off(Register::Rdx);
                let defined = self.defined;
                let here = (self.len - self.k) as u32;
                let rip = self.rip;
                let exit_common = self.engine.exit_common;
                self.emit_defined(defined);
                let asm = &mut self.asm;
                asm.emit(a64::mrs_nzcv(16));
                asm.emit(a64::str_imm(8, 16, 21, super::CTX_NZCV));
                emit_pins(asm, self.gpr, false);
                asm.emit(a64::mov_reg(true, 0, 21));
                asm.emit(a64::mov_reg(true, 1, 19));
                asm.emit(a64::movz(true, 2, u32::from(write), 0));
                match immediate {
                    Some(port) => asm.emit(a64::movz(true, 3, port, 0)),
                    None => {
                        // DX of the state: the port is its low 16 bits.
                        asm.emit(a64::ldr_imm(8, 3, 19, dx));
                        asm.emit(a64::ubfx(false, 3, 3, 0, 16));
                    }
                }
                asm.emit(a64::ldr_imm(8, 16, 21, CTX_PORT_HELPER));
                emit_restore_deferred_fpsr(asm);
                asm.emit(a64::blr(16));
                emit_pins(asm, self.gpr, true);
                asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_NZCV));
                asm.emit(a64::msr_nzcv(16));
                let next = self.next_rip;
                // Status 0: nothing to do after the access, the block goes on. Status 2: the
                // access retired and the loop owns the boundary after the instruction (x16 is
                // free here). Anything else (status 1): the view refused it.
                let ok = asm.label();
                asm.cbz_to(true, 0, ok);
                let retire = asm.label();
                asm.emit(a64::sub_imm(true, 16, 0, 2, false));
                asm.cbz_to(true, 16, retire);
                // The view refused the access: the run ends before the instruction
                // (`EXIT_SLOW`, the error kept in the engine).
                asm.emit(a64::add_imm(true, 20, 20, here, false));
                asm.mov_imm64(EXIT_RIP, rip);
                asm.emit(a64::movz(true, 0, super::EXIT_SLOW as u32, 0));
                asm.b_abs(exit_common);
                asm.bind(retire);
                asm.emit(a64::add_imm(
                    true,
                    20,
                    20,
                    (self.len - self.k - 1) as u32,
                    false,
                ));
                asm.mov_imm64(EXIT_RIP, next);
                asm.emit(a64::movz(true, 0, super::EXIT_PORT_BOUNDARY as u32, 0));
                asm.b_abs(exit_common);
                asm.bind(ok);
                let next = self.next_rip;
                self.goto(next);
                true
            }
            Operation::MovSregStore {
                dst: Operand::Register(view),
                sreg,
                ..
            } => {
                // The visible selector from the context (copied at the start of the run; bit 16
                // says it is modelled).
                let exit = self.exit_before();
                let slot = super::CTX_SELECTORS + 4 * u32::from(sreg);
                self.asm.emit(a64::ldr_imm(4, T0, 21, slot));
                self.asm.tbz_to(T0, 16, exit);
                self.asm.emit(a64::and_imm(false, T0, T0, 0xffff).unwrap());
                self.store_reg(T0, view, true);
                true
            }
            Operation::MovSregStore {
                dst: Operand::Memory(mem),
                sreg,
                ..
            } => {
                // REG-PIN stage 8: the same visible selector (bit 16: modelled), then the
                // 16-bit store through the flat DS the general step writes. Flags are not
                // affected; the address is resolved before the store.
                let exit = self.exit_before();
                let slot = super::CTX_SELECTORS + 4 * u32::from(sreg);
                self.asm.emit(a64::ldr_imm(4, T0, 21, slot));
                self.asm.tbz_to(T0, 16, exit);
                self.asm.emit(a64::and_imm(false, T0, T0, 0xffff).unwrap());
                self.address(&mem, false);
                self.store_mem(2, T0, &[]);
                true
            }
            Operation::LockCmpxchgMem {
                destination,
                source,
            }
            | Operation::CmpxchgMemory {
                destination,
                source,
            } => self.cmpxchg_mem(destination, source),
            // The dedicated variants arrive Flat-stamped (the segment lives in the variant):
            // stamp the copy so `cmpxchg_mem` adds the base.
            Operation::CmpxchgFsMem {
                destination,
                source,
            } => {
                let mut destination = destination;
                destination.segment = od_isa::long_decode::MemorySegment::Fs;
                self.cmpxchg_mem(destination, source)
            }
            Operation::CmpxchgGsMem {
                destination,
                source,
            } => {
                let mut destination = destination;
                destination.segment = od_isa::long_decode::MemorySegment::Gs;
                self.cmpxchg_mem(destination, source)
            }
            Operation::LockXaddMem {
                destination,
                source,
            }
            | Operation::XaddDsMem {
                destination,
                source,
            }
            | Operation::XaddMemory {
                destination,
                source,
            } => self.xadd_mem(destination, source),
            Operation::XaddFsMem {
                destination,
                source,
            } => {
                let mut destination = destination;
                destination.segment = od_isa::long_decode::MemorySegment::Fs;
                self.xadd_mem(destination, source)
            }
            Operation::XaddGsMem {
                destination,
                source,
            } => {
                let mut destination = destination;
                destination.segment = od_isa::long_decode::MemorySegment::Gs;
                self.xadd_mem(destination, source)
            }
            Operation::IncDecGsMem { destination, kind } => {
                let live = live_after & (F_ALL & !F_CF) != 0;
                let bytes = size_bytes(destination.size);
                self.address(&destination, true);
                self.load_mem(bytes, T0, &[]);
                self.arith_flags(kind, destination.size, T0, T1, false, Some(T2));
                self.store_mem(bytes, T2, &[T0]);
                if live {
                    self.arith_flags(kind, destination.size, T0, T1, true, Some(T2));
                }
                true
            }
            Operation::IncDecFsMem { destination, kind } => {
                let mut destination = destination;
                destination.segment = od_isa::long_decode::MemorySegment::Fs;
                let live = live_after & (F_ALL & !F_CF) != 0;
                let bytes = size_bytes(destination.size);
                self.address(&destination, true);
                self.load_mem(bytes, T0, &[]);
                self.arith_flags(kind, destination.size, T0, T1, false, Some(T2));
                self.store_mem(bytes, T2, &[T0]);
                if live {
                    self.arith_flags(kind, destination.size, T0, T1, true, Some(T2));
                }
                true
            }

            Operation::MovFsLoad { dst, src }
            | Operation::MovFsLoadD { dst, src }
            | Operation::MovFsLoadQ { dst, src }
            | Operation::MovGsLoad { dst, src }
            | Operation::MovGsLoadD { dst, src }
            | Operation::MovGsLoadQ { dst, src } => {
                let segment = if matches!(
                    insn.operation,
                    Operation::MovFsLoad { .. }
                        | Operation::MovFsLoadD { .. }
                        | Operation::MovFsLoadQ { .. }
                ) {
                    od_isa::long_decode::MemorySegment::Fs
                } else {
                    od_isa::long_decode::MemorySegment::Gs
                };
                self.segmented_address(&src, segment);
                self.load_mem(size_bytes(src.size), T0, &[]);
                self.store_reg(T0, dst, true);
                true
            }
            _ => false,
        }
    }

    /// CMPXCHG m, r (LOCK or not) of any width through the locked walk (SDM Vol. 2A "CMPXCHG"):
    /// the accumulator of the operand width (AL, AX, EAX, RAX) is compared with the destination;
    /// equal: the destination takes the source, else the accumulator takes the destination, which
    /// is written back unchanged; the flags are those of CMP accumulator, destination.
    fn cmpxchg_mem(&mut self, destination: MemoryOperand, source: RegisterView) -> bool {
        let bytes = size_bytes(destination.size);
        let start = self.begin_rmw();
        self.segmented_address(&destination, destination.segment);
        self.rmw_check(bytes, start);
        // x9 = expected (accumulator), x10 = replacement (both zero-extended from the width, so
        // that a 32-bit compare of narrow values is their equality).
        let accumulator = RegisterView::low(Register::Rax, destination.size);
        self.load_reg(T0, accumulator);
        self.load_reg(T1, source);
        #[cfg(not(feature = "turbo-nonatomic-lock"))]
        if self.memory_order == super::MemoryOrder::Tso {
            self.asm.emit(a64::add_reg(true, ADDR, ADDR, 14, LSL, 0));
            self.asm.emit(a64::mov_reg(true, 14, T0));
            self.asm.emit(casal_word(bytes, 14, T1, ADDR));
            self.asm.emit(a64::mov_reg(true, T1, 14));
            self.arith_flags(
                ArithmeticKind::Cmp,
                destination.size,
                T0,
                T1,
                true,
                Some(T2),
            );
            let equal = self.asm.label();
            self.asm.b_cond_to(Cond::Eq, equal);
            self.store_reg(T1, accumulator, true);
            self.asm.bind(equal);
            return true;
        }
        let asm = &mut self.asm;
        asm.emit(a64::add_reg(true, ADDR, ADDR, 14, LSL, 0));
        asm.emit(a64::ldr_imm(bytes, T2, ADDR, 0));
        asm.emit(a64::subs_reg(
            destination.size == OperandSize::Qword,
            XZR,
            T0,
            T2,
        ));
        asm.emit(a64::csel(true, 13, T1, T2, Cond::Eq));
        asm.emit(a64::str_imm(bytes, 13, ADDR, 0));
        // The old memory value into T1 (the replacement is stored): `arith_flags` leaves its
        // operands and writes its result to T2.
        asm.emit(a64::mov_reg(true, T1, T2));
        self.arith_flags(
            ArithmeticKind::Cmp,
            destination.size,
            T0,
            T1,
            true,
            Some(T2),
        );
        // The accumulator takes the old memory value only on inequality (a dword write
        // zero-extends RAX; AL and AX keep the rest of RAX).
        let equal = self.asm.label();
        self.asm.b_cond_to(Cond::Eq, equal);
        self.store_reg(T1, accumulator, true);
        self.asm.bind(equal);
        true
    }

    /// XADD m, r (LOCK or not) of any width through the locked walk (SDM Vol. 2A "XADD"): the
    /// destination takes the sum, the source register the old destination; the flags of the ADD.
    fn xadd_mem(&mut self, destination: MemoryOperand, source: RegisterView) -> bool {
        let bytes = size_bytes(destination.size);
        let start = self.begin_rmw();
        self.segmented_address(&destination, destination.segment);
        self.rmw_check(bytes, start);
        self.load_reg(T1, source);
        #[cfg(not(feature = "turbo-nonatomic-lock"))]
        if self.memory_order == super::MemoryOrder::Tso {
            self.asm.emit(a64::add_reg(true, ADDR, ADDR, 14, LSL, 0));
            self.asm.emit(lse_al_word(0x3820_0000, bytes, T1, T0, ADDR)); // LDADDAL
            self.store_reg(T0, source, true);
            self.arith_flags(
                ArithmeticKind::Add,
                destination.size,
                T0,
                T1,
                true,
                Some(T2),
            );
            return true;
        }
        self.asm.emit(a64::add_reg(true, ADDR, ADDR, 14, LSL, 0));
        self.asm.emit(a64::ldr_imm(bytes, T0, ADDR, 0));
        self.arith_flags(
            ArithmeticKind::Add,
            destination.size,
            T0,
            T1,
            true,
            Some(T2),
        );
        self.asm.emit(a64::str_imm(bytes, T2, ADDR, 0));
        self.store_reg(T0, source, true);
        true
    }

    /// S7-32 J1b: XCHG m, r (always locked; SDM Vol. 2A "XCHG") of any width through the locked
    /// walk: the destination takes the register, the register the old destination (a dword one
    /// zero-extended); no flag.
    fn xchg_mem(&mut self, memory: MemoryOperand, register: RegisterView) -> bool {
        if !mem_ok(&memory) {
            return false;
        }
        let bytes = size_bytes(memory.size);
        let start = self.begin_rmw();
        self.address(&memory, false);
        self.rmw_check(bytes, start);
        self.load_reg(T1, register);
        #[cfg(not(feature = "turbo-nonatomic-lock"))]
        if self.memory_order == super::MemoryOrder::Tso {
            self.asm.emit(a64::add_reg(true, ADDR, ADDR, 14, LSL, 0));
            self.asm.emit(lse_al_word(0x3820_8000, bytes, T1, T0, ADDR)); // SWPAL
            self.store_reg(T0, register, true);
            return true;
        }
        let asm = &mut self.asm;
        asm.emit(a64::add_reg(true, ADDR, ADDR, 14, LSL, 0));
        asm.emit(a64::ldr_imm(bytes, T0, ADDR, 0));
        asm.emit(a64::str_imm(bytes, T1, ADDR, 0));
        self.store_reg(T0, register, true);
        true
    }

    /// S7-32 J1b: the locked read-modify-write forms of the general decoder (`LockedRmw`, any
    /// width): ADD/ADC/SUB/SBB/INC/DEC/NEG and AND/OR/XOR/NOT through [`Self::alu`] with the
    /// locked walk, XADD, CMPXCHG, XCHG and BTS/BTR/BTC. Atomicity: one vCPU runs turbo (see [`Self::rmw_check`];
    /// contract 4.7).
    fn locked_rmw(
        &mut self,
        op: od_isa::long_decode::LockedRmwOp,
        destination: MemoryOperand,
        live_after: u8,
    ) -> bool {
        use od_isa::long_decode::LockedRmwOp;
        let size = destination.size;
        match op {
            LockedRmwOp::Arithmetic { kind, source } => self.alu(
                AluKind::Arith(kind),
                Operand::Memory(destination),
                source,
                size,
                false,
                true,
                live_after,
            ),
            LockedRmwOp::Logic { kind, source } => self.alu(
                AluKind::Logic(kind),
                Operand::Memory(destination),
                source,
                size,
                false,
                true,
                live_after,
            ),
            LockedRmwOp::Xadd { register } => self.xadd_mem(destination, register),
            LockedRmwOp::Cmpxchg { register } => self.cmpxchg_mem(destination, register),
            LockedRmwOp::Xchg { register } => self.xchg_mem(destination, register),
            LockedRmwOp::Bit { kind, offset } => {
                self.bit(kind, Operand::Memory(destination), offset, live_after, true)
            }
        }
    }

    /// S7-32 J1b: CMPXCHG16B m128 (SDM Vol. 2A "CMPXCHG8B/CMPXCHG16B"): `#GP(0)` for an operand
    /// that is not 16-byte aligned (the general step raises it); the 16 bytes through the write
    /// TLB (`host128`: the walk with accessed and dirty bits, a watched or crossing page leaves
    /// before the instruction); RDX:RAX equal to the operand: the operand takes RCX:RBX, ZF = 1;
    /// otherwise the operand is written back unchanged, RDX:RAX take it, ZF = 0. No other flag
    /// changes (Z alone is inserted into NZCV). The pair of `ldp`/`stp` is atomic for the guest
    /// because one vCPU runs turbo (contract 4.7, as [`Self::rmw_check`]).
    fn cmpxchg16b(&mut self, destination: MemoryOperand) -> bool {
        if destination.address_size != OperandSize::Qword {
            return false;
        }
        self.segmented_address(&destination, destination.segment);
        self.aligned128();
        self.host128(true);
        if self.memory_order == super::MemoryOrder::Tso {
            let retry = self.asm.label();
            let unequal = self.asm.label();
            let done = self.asm.label();
            self.load_gpr64(14, Register::Rax);
            self.load_gpr64(15, Register::Rdx);
            self.asm.bind(retry);
            self.asm.emit(0xC87F_8000 | (T1 << 10) | (13 << 5) | T0); // LDAXP X9, X10, [X13]
            self.asm.emit(a64::eor_reg(true, 12, 14, T0));
            self.asm.emit(a64::eor_reg(true, 17, 15, T1));
            self.asm.emit(a64::orr_reg(true, 12, 12, 17));
            self.asm.cbnz_to(true, 12, unequal);
            self.load_gpr64(11, Register::Rbx);
            self.load_gpr64(17, Register::Rcx);
            self.asm
                .emit(0xC820_8000 | (16 << 16) | (17 << 10) | (13 << 5) | 11); // STLXP W16, X11, X17, [X13]
            self.asm.cbnz_to(false, 16, retry);
            self.asm.emit(0xD503_3BBF); // DMB ISH
            self.asm.emit(a64::movz(false, 14, 1, 0));
            self.asm.b_to(done);
            self.asm.bind(unequal);
            self.asm
                .emit(0xC820_8000 | (16 << 16) | (T1 << 10) | (13 << 5) | T0); // write back old pair
            self.asm.cbnz_to(false, 16, retry);
            self.asm.emit(0xD503_3BBF); // DMB ISH
            self.store_gpr64(T0, Register::Rax);
            self.store_gpr64(T1, Register::Rdx);
            self.asm.emit(a64::movz(false, 14, 0, 0));
            self.asm.bind(done);
            self.asm.emit(a64::rmif(14, 62, 4));
            return true;
        }
        self.load_gpr64(14, Register::Rax);
        self.load_gpr64(15, Register::Rdx);
        let unequal = self.asm.label();
        let done = self.asm.label();
        let asm = &mut self.asm;
        asm.emit(a64::ldp(T0, T1, 13, 0));
        asm.emit(a64::eor_reg(true, 14, 14, T0));
        asm.emit(a64::eor_reg(true, 15, 15, T1));
        asm.emit(a64::orr_reg(true, 14, 14, 15));
        asm.cbnz_to(true, 14, unequal);
        self.load_gpr64(T0, Register::Rbx);
        self.load_gpr64(T1, Register::Rcx);
        let asm = &mut self.asm;
        asm.emit(a64::stp(T0, T1, 13, 0));
        asm.emit(a64::movz(false, 14, 1, 0));
        asm.b_to(done);
        asm.bind(unequal);
        asm.emit(a64::stp(T0, T1, 13, 0));
        self.store_gpr64(T0, Register::Rax);
        self.store_gpr64(T1, Register::Rdx);
        let asm = &mut self.asm;
        asm.emit(a64::movz(false, 14, 0, 0));
        asm.bind(done);
        // Z := x14 bit 0 (bit 2 of the inserted nibble N Z C V).
        asm.emit(a64::rmif(14, 62, 4));
        true
    }

    /// The terminator `insn` (it retires; the block ends).
    fn emit_terminator(&mut self, insn: &Instruction) -> bool {
        match insn.operation {
            // TURBO_GEEKBENCH T10: compat control flow (targets truncate to 32 bits; the
            // SS gate guards the call push and the return load).
            Operation::Compat32(op) => {
                use od_isa::compatibility32::CompatOperation as C;
                let target32 = |d: i32| u64::from((self.next_rip as u32).wrapping_add(d as u32));
                match op {
                    C::JumpRelative(displacement) => {
                        let target = target32(displacement);
                        let defined = self.defined;
                        self.emit_defined(defined);
                        self.goto(target);
                        true
                    }
                    C::Branch {
                        condition,
                        displacement,
                    } => {
                        let target = target32(displacement);
                        let next = self.next_rip;
                        let defined = self.defined;
                        self.emit_defined(defined);
                        self.conditional_jump(condition, next, target);
                        true
                    }
                    C::Loop { kind, displacement } => {
                        let target = target32(i32::from(displacement));
                        let next = self.next_rip;
                        let defined = self.defined;
                        self.emit_defined(defined);
                        self.load_gpr64(T0, Register::Rcx);
                        self.asm.emit(a64::uxtw(T0, T0));
                        self.asm.emit(a64::sub_imm(true, T1, T0, 1, false));
                        self.asm.emit(a64::uxtw(T1, T1));
                        self.store_gpr64(T1, Register::Rcx);
                        let not_taken = self.asm.label();
                        self.asm.cbz_to(true, T1, not_taken);
                        match kind {
                            od_isa::compatibility32::LoopKind::Loope => {
                                self.asm.b_cond_to(Cond::Ne, not_taken)
                            }
                            od_isa::compatibility32::LoopKind::Loopne => {
                                self.asm.b_cond_to(Cond::Eq, not_taken)
                            }
                            od_isa::compatibility32::LoopKind::Loop => {}
                        }
                        self.goto(target);
                        self.asm.bind(not_taken);
                        self.goto(next);
                        true
                    }
                    C::Jecxz { displacement } => {
                        let target = target32(i32::from(displacement));
                        let next = self.next_rip;
                        let defined = self.defined;
                        self.emit_defined(defined);
                        self.load_gpr64(T0, Register::Rcx);
                        self.asm.emit(a64::uxtw(T0, T0));
                        let taken = self.asm.label();
                        self.asm.cbz_to(true, T0, taken);
                        self.goto(next);
                        self.asm.bind(taken);
                        self.goto(target);
                        true
                    }
                    C::CallRelative(displacement) => {
                        let target = target32(displacement);
                        self.mov_imm(T2, self.next_rip);
                        self.esp_in(ADDR);
                        self.asm.emit(a64::sub_imm(true, ADDR, ADDR, 4, false));
                        self.asm.emit(a64::uxtw(ADDR, ADDR));
                        self.compat_ss_gate(ADDR, 4);
                        self.store_mem(4, T2, &[]);
                        self.esp_in(ADDR);
                        self.asm.emit(a64::sub_imm(true, ADDR, ADDR, 4, false));
                        self.asm.emit(a64::uxtw(ADDR, ADDR));
                        self.store_gpr64(ADDR, Register::Rsp);
                        let defined = self.defined;
                        self.emit_defined(defined);
                        self.goto(target);
                        true
                    }
                    C::Return { adjust } => {
                        self.esp_in(ADDR);
                        self.compat_ss_gate(ADDR, 4);
                        self.load_mem(4, T0, &[]);
                        // ADDR is linear now; reload the ESP offset before the adjust.
                        self.esp_in(ADDR);
                        self.asm.emit(a64::add_imm(true, ADDR, ADDR, 4, false));
                        if adjust != 0 {
                            self.asm.mov_imm64(13, u64::from(adjust));
                            self.asm.emit(a64::add_reg(true, ADDR, ADDR, 13, LSL, 0));
                        }
                        self.asm.emit(a64::uxtw(ADDR, ADDR));
                        self.store_gpr64(ADDR, Register::Rsp);
                        let defined = self.defined;
                        self.emit_defined(defined);
                        self.asm.emit(a64::mov_reg(true, 0, T0));
                        self.lookup_jump(None);
                        true
                    }
                    C::CallIndirect(Operand::Register(view)) => {
                        // The target is read before the push (a CALL ESP reads the old ESP);
                        // the return address materializes after the gate (it clobbers T0).
                        self.load_reg(T2, view);
                        self.esp_in(ADDR);
                        self.asm.emit(a64::sub_imm(true, ADDR, ADDR, 4, false));
                        self.asm.emit(a64::uxtw(ADDR, ADDR));
                        self.compat_ss_gate(ADDR, 4);
                        self.mov_imm(T0, self.next_rip);
                        self.store_mem(4, T0, &[T2]);
                        self.esp_in(ADDR);
                        self.asm.emit(a64::sub_imm(true, ADDR, ADDR, 4, false));
                        self.asm.emit(a64::uxtw(ADDR, ADDR));
                        self.store_gpr64(ADDR, Register::Rsp);
                        // x0 first: emit_defined clobbers T2 on partial definedness.
                        self.asm.emit(a64::mov_reg(true, 0, T2));
                        let defined = self.defined;
                        self.emit_defined(defined);
                        self.lookup_jump(None);
                        true
                    }
                    C::JumpIndirect(Operand::Register(view)) => {
                        self.load_reg(T1, view);
                        let defined = self.defined;
                        self.emit_defined(defined);
                        self.asm.emit(a64::mov_reg(true, 0, T1));
                        self.lookup_jump(None);
                        true
                    }
                    C::CallIndirect(Operand::Memory(mem)) => {
                        let (base_const, limit_const) =
                            compat_segment_slots(&mem).expect("plan admission gates the segment");
                        self.address(&mem, false);
                        self.compat_window_gate(ADDR, 4, base_const, limit_const);
                        self.load_mem(4, T2, &[]);
                        self.esp_in(ADDR);
                        self.asm.emit(a64::sub_imm(true, ADDR, ADDR, 4, false));
                        self.asm.emit(a64::uxtw(ADDR, ADDR));
                        self.compat_ss_gate(ADDR, 4);
                        self.mov_imm(T0, self.next_rip);
                        self.store_mem(4, T0, &[T2]);
                        self.esp_in(ADDR);
                        self.asm.emit(a64::sub_imm(true, ADDR, ADDR, 4, false));
                        self.asm.emit(a64::uxtw(ADDR, ADDR));
                        self.store_gpr64(ADDR, Register::Rsp);
                        self.asm.emit(a64::mov_reg(true, 0, T2));
                        let defined = self.defined;
                        self.emit_defined(defined);
                        self.lookup_jump(None);
                        true
                    }
                    C::JumpIndirect(Operand::Memory(mem)) => {
                        let (base_const, limit_const) =
                            compat_segment_slots(&mem).expect("plan admission gates the segment");
                        self.address(&mem, false);
                        self.compat_window_gate(ADDR, 4, base_const, limit_const);
                        self.load_mem(4, T1, &[]);
                        let defined = self.defined;
                        self.emit_defined(defined);
                        self.asm.emit(a64::mov_reg(true, 0, T1));
                        self.lookup_jump(None);
                        true
                    }
                    _ => false,
                }
            }
            Operation::Branch {
                condition,
                displacement,
            } => {
                let target = self.next_rip.wrapping_add_signed(i64::from(displacement));
                if !canonical(target) {
                    return false;
                }
                let next = self.next_rip;
                let defined = self.defined;
                self.emit_defined(defined);
                self.conditional_jump(condition, next, target);
                true
            }
            Operation::Loop { displacement }
            | Operation::Loope { displacement }
            | Operation::Loopne { displacement }
            | Operation::Jrcxz { displacement } => {
                let target = self.next_rip.wrapping_add_signed(i64::from(displacement));
                if !canonical(target) {
                    return false;
                }
                let next = self.next_rip;
                let defined = self.defined;
                self.emit_defined(defined);
                // The count: RCX, or the zero-extended ECX at address size 32.
                self.load_gpr64(T0, Register::Rcx);
                if insn.address_size == OperandSize::Dword {
                    self.asm.emit(a64::uxtw(T0, T0));
                }
                if matches!(insn.operation, Operation::Jrcxz { .. }) {
                    let taken = self.asm.label();
                    self.asm.cbz_to(true, T0, taken);
                    self.goto(next);
                    self.asm.bind(taken);
                    self.goto(target);
                    return true;
                }
                // The decremented count commits either way (the general step writes it
                // before the branch decision is observable); at address size 32 the
                // decrement wraps in ECX and zero-extends (0 -> 0xFFFF_FFFF).
                self.asm.emit(a64::sub_imm(true, T1, T0, 1, false));
                if insn.address_size == OperandSize::Dword {
                    self.asm.emit(a64::uxtw(T1, T1));
                }
                self.store_gpr64(T1, Register::Rcx);
                let not_taken = self.asm.label();
                self.asm.cbz_to(true, T1, not_taken);
                match insn.operation {
                    Operation::Loope { .. } => self.asm.b_cond_to(Cond::Ne, not_taken),
                    Operation::Loopne { .. } => self.asm.b_cond_to(Cond::Eq, not_taken),
                    _ => {}
                }
                self.goto(target);
                self.asm.bind(not_taken);
                self.goto(next);
                true
            }
            Operation::Jump { displacement } => {
                let target = self.next_rip.wrapping_add_signed(i64::from(displacement));
                if !canonical(target) {
                    return false;
                }
                let defined = self.defined;
                self.emit_defined(defined);
                self.goto(target);
                true
            }
            Operation::Call { displacement } => {
                let target = self.next_rip.wrapping_add_signed(i64::from(displacement));
                if !canonical(target) {
                    return false;
                }
                self.mov_imm(T0, self.next_rip);
                self.addr_below_rsp(8);
                self.store_mem(8, T0, &[]);
                self.store_gpr64(ADDR, Register::Rsp);
                let defined = self.defined;
                self.emit_defined(defined);
                self.goto(target);
                true
            }
            Operation::IndirectCall { operand } | Operation::IndirectJump { operand } => {
                let call = matches!(insn.operation, Operation::IndirectCall { .. });
                match operand {
                    Operand::Register(view) => self.load_reg(T1, view),
                    Operand::Memory(mem) => {
                        self.address(&mem, false);
                        self.load_mem(8, T1, &[]);
                    }
                    Operand::Immediate(_) => return false,
                }
                // A non-canonical target is #GP(0) before the push.
                let exit = self.exit_before();
                self.asm.emit(a64::sbfx(true, 13, T1, 0, 48));
                self.asm.emit(a64::eor_reg(true, 13, 13, T1));
                self.asm.cbnz_to(true, 13, exit);
                if call {
                    self.mov_imm(T0, self.next_rip);
                    self.addr_below_rsp(8);
                    self.store_mem(8, T0, &[T1]);
                    self.store_gpr64(ADDR, Register::Rsp);
                }
                let defined = self.defined;
                self.emit_defined(defined);
                self.asm.emit(a64::mov_reg(true, 0, T1));
                self.lookup_jump(None);
                true
            }
            Operation::Sti => {
                // IF = 1 and the shadow (the helper). The code goes on at the next RIP when IF
                // was 1 already or when the source has no vector at the boundary after the STI
                // (the helper settles the shadow later, `sti_shadow_settle`); otherwise the
                // boundary after it is the loop's. An STI in the shadow of another one is the
                // general step's (it refuses it): the helper changes nothing and the block leaves
                // before the STI.
                let exit = self.exit_before();
                let defined = self.defined;
                self.emit_defined(defined);
                let asm = &mut self.asm;
                let here = (self.len - self.k) as u32;
                asm.emit(a64::mrs_nzcv(16));
                asm.emit(a64::str_imm(8, 16, 21, super::CTX_NZCV));
                emit_pins(asm, self.gpr, false);
                asm.emit(a64::mov_reg(true, 0, 21));
                asm.emit(a64::mov_reg(true, 1, 19));
                // The budget before the STI (the block took its instructions at its start).
                asm.emit(a64::add_imm(true, 2, 20, here, false));
                asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_STI_HELPER));
                emit_restore_deferred_fpsr(asm);
                asm.emit(a64::blr(16));
                emit_pins(asm, self.gpr, true);
                asm.emit(a64::ldr_imm(8, 16, 21, super::CTX_NZCV));
                asm.emit(a64::msr_nzcv(16));
                // 0: the run goes on; 1: the general step runs the STI; 2: the loop's boundary.
                let on = asm.label();
                asm.cbz_to(true, 0, on);
                asm.emit(a64::sub_imm(true, 16, 0, 1, false));
                asm.cbz_to(true, 16, exit);
                asm.mov_imm64(EXIT_RIP, self.next_rip);
                asm.emit(a64::movz(true, 0, super::EXIT_BOUNDARY as u32, 0));
                let exit_common = self.engine.exit_common;
                self.asm.b_abs(exit_common);
                self.asm.bind(on);
                let next = self.next_rip;
                self.goto(next);
                true
            }
            Operation::Return { stack_adjust } => {
                self.load_gpr64(ADDR, Register::Rsp);
                self.load_mem(8, 0, &[]);
                // A non-canonical return address is #GP(0) with nothing committed.
                let exit = self.exit_before();
                self.asm.emit(a64::sbfx(true, 13, 0, 0, 48));
                self.asm.emit(a64::eor_reg(true, 13, 13, 0));
                self.asm.cbnz_to(true, 13, exit);
                self.rsp_from_addr(8 + i64::from(stack_adjust));
                let defined = self.defined;
                self.emit_defined(defined);
                self.lookup_jump(None);
                true
            }
            _ => false,
        }
    }
}

fn form(operand: &Operand) -> &'static str {
    match operand {
        Operand::Register(_) => "r",
        Operand::Memory(_) => "m",
        Operand::Immediate(_) => "i",
    }
}

pub(crate) fn compile(
    engine: &mut TurboEngine,
    rip: u64,
    page: u64,
    host_page: *const u8,
    context: AccessContext,
    mode: CodeMode,
) -> Compiled {
    compile_limited(engine, rip, page, host_page, context, mode, MAX_BLOCK, None)
}

/// [`compile`] with a possibly tighter instruction limit than [`MAX_BLOCK`].
#[allow(clippy::too_many_arguments)]
pub(crate) fn compile_limited(
    engine: &mut TurboEngine,
    rip: u64,
    page: u64,
    host_page: *const u8,
    context: AccessContext,
    mode: CodeMode,
    max: usize,
    next_host: Option<*const u8>,
) -> Compiled {
    let capture_detail = engine
        .pc_map
        .as_deref()
        .is_some_and(|map| map.wants_detail(rip));
    let mut fetch = CodePage {
        host: host_page,
        page: rip >> 12,
        next: next_host,
        outside: false,
        crossed: false,
        detail_fetches: capture_detail.then(Vec::new),
    };
    let max = if next_host.is_some() {
        1
    } else {
        max.min(MAX_BLOCK)
    };
    let _ = page;
    engine.chain_sites.clear();
    engine.pending_decodes.clear();
    let insns = &mut engine.pending_decodes;
    let mut at = rip;
    while insns.len() < max && (at >> 12 == rip >> 12 || (next_host.is_some() && insns.is_empty()))
    {
        fetch.outside = false;
        // Compatibility mode decodes with the shared decoder (the context carries the mode); the
        // engine keeps only the register forms of `CompatInstruction` and the stack forms of
        // `compat_stack_form`, and no instruction that reaches past the 32-bit address space.
        let decoded = if mode == CodeMode::Compatibility32 {
            let context = AccessContext {
                mode: od_isa::memory::InstructionMode::Compatibility32,
                ..context
            };
            long_decode::decode(&mut fetch, at, context).ok().filter(|insn| {
                od_isa::compatibility32::CompatInstruction::of(insn).is_some()
                    || matches!(&insn.operation, Operation::Compat32(op) if compat_stack_form(op) || compat_branch_form(op) || compat_memory_stack_form(op) || compat_string_form(op) || compat_far_form(op) || compat_portio_form(insn, op))
            })
        } else {
            long_decode::decode(&mut fetch, at, context).ok()
        };
        if fetch.outside {
            if insns.is_empty() && next_host.is_none() {
                return Compiled::Crossing;
            }
            break;
        }
        let Some(insn) = decoded else {
            break;
        };
        if mode == CodeMode::Compatibility32 && at + u64::from(insn.length) > u64::from(u32::MAX) {
            break;
        }
        if fetch.crossed && !insns.is_empty() {
            break;
        }
        let Some(plan) = plan_for(&insn, mode, engine.memory_order) else {
            if mode != CodeMode::Compatibility32 {
                insns.push((at, insn, Plan::FALLBACK));
            }
            break;
        };
        insns.push((at, insn, plan));
        at = at.wrapping_add(u64::from(insn.length));
        if plan.role == Role::Terminator {
            break;
        }
    }
    let mut prefix_len = insns.len();
    if insns
        .last()
        .is_some_and(|(_, _, plan)| plan.role == Role::Fallback)
    {
        prefix_len -= 1;
    }
    if prefix_len == 0 {
        return Compiled::Slow;
    }
    // Decode and plan once. A failed fixup never commits the arena or publishes a block;
    // retry with a prefix of the same immutable decoded instructions.
    // Lend the buffer to the emitter while it mutates the rest of the engine.
    let mut insns = std::mem::take(insns);
    let compiled = loop {
        match emit_decoded_prefix(
            engine,
            rip,
            page,
            mode,
            &insns[..prefix_len],
            capture_detail,
            fetch.detail_fetches.as_deref(),
            next_host.is_none() && !engine.guest_rip_hit_diagnostic_enabled(),
        ) {
            Ok(result) => break result,
            Err(()) if prefix_len > 1 => prefix_len /= 2,
            Err(()) => break Compiled::Slow,
        }
    };
    if mode == CodeMode::Compatibility32 {
        // The mode-independent slow cache accepts only long-mode decodes.
        insns.clear();
    }
    engine.pending_decodes = insns;
    compiled
}

/// XMM homes may survive a self-loop only when every template keeps them resident.
fn resident_xmm_loop(
    rip: u64,
    mode: CodeMode,
    chain: bool,
    insns: &[(u64, Instruction, Plan)],
) -> Option<(u16, u16)> {
    if !chain
        || !canonical(rip)
        || !matches!(mode, CodeMode::User | CodeMode::Supervisor)
        || insns.len() < 2
    {
        return None;
    }
    let (last_rip, last, plan) = insns.last()?;
    let Operation::Branch { displacement, .. } = last.operation else {
        return None;
    };
    if plan.role != Role::Terminator
        || last_rip
            .wrapping_add(u64::from(last.length))
            .wrapping_add_signed(i64::from(displacement))
            != rip
        || insns.iter().any(|(at, insn, _)| {
            *at >> 12 != rip >> 12 || at.wrapping_add(u64::from(insn.length) - 1) >> 12 != rip >> 12
        })
        || sse_form(&insns[0].1).is_none()
    {
        return None;
    }
    let (mut valid, mut dirty) = (0u16, 0u16);
    for (_, insn, plan) in &insns[..insns.len() - 1] {
        if plan.role != Role::Straight || insn.vex.is_some() {
            return None;
        }
        match sse_form(insn) {
            Some(SseForm::FromInteger {
                dst,
                src: Operand::Memory(mem),
            }) if mem.size == OperandSize::Dword && mem_ok(&mem) => {
                valid |= 1 << dst;
                dirty |= 1 << dst;
            }
            Some(SseForm::Vector {
                dst,
                src: Sse3Source::Register(src),
                ..
            }) => {
                valid |= (1 << dst) | (1 << src);
                dirty |= 1 << dst;
            }
            Some(SseForm::ShiftImm {
                kind: XmmShift::Arith { bits: 16 | 32 },
                dst,
                ..
            }) => {
                valid |= 1 << dst;
                dirty |= 1 << dst;
            }
            None if matches!(
                insn.operation,
                Operation::Arithmetic {
                    kind: ArithmeticKind::Inc | ArithmeticKind::Cmp,
                    dst: Operand::Register(_),
                    src: Operand::Register(_) | Operand::Immediate(_)
                }
            ) => {}
            _ => return None,
        }
    }
    Some((valid, dirty))
}

/// Emit one prefix without fetching or decoding guest memory again.
/// `Err(())` is reserved for the recoverable local B14 range failure.
#[allow(clippy::too_many_arguments)]
fn emit_decoded_prefix(
    engine: &mut TurboEngine,
    rip: u64,
    page: u64,
    mode: CodeMode,
    insns: &[(u64, Instruction, Plan)],
    capture_detail: bool,
    detail_fetches: Option<&[(u64, u8)]>,
    chain: bool,
) -> Result<Compiled, ()> {
    let resident_loop = resident_xmm_loop(rip, mode, chain, insns);
    let terminated = insns
        .last()
        .is_some_and(|(_, _, plan)| plan.role == Role::Terminator);
    let (last_rip, last_insn, _) = insns.last().expect("nonempty decoded prefix");
    let end_rip = last_rip.wrapping_add(u64::from(last_insn.length));
    // Flag liveness (backward): everything is live at the end and at every possible exit.
    // The same for the definedness of the flags: needed after an instruction until the static
    // effects of the instructions after it set or clear every one of them.
    let mut live_after = [F_ALL; MAX_BLOCK];
    let mut defined_dead_after = [false; MAX_BLOCK];
    let mut live = F_ALL;
    let mut defined_live = od_isa::ARITHMETIC_FLAGS;
    // Only the state after each instruction is consumed. The last slot already
    // describes the block exit. Propagate each successor's input to its predecessor.
    for (index, (_, insn, plan)) in insns[1..].iter().enumerate().rev() {
        if plan.can_exit {
            live = F_ALL;
            defined_live = od_isa::ARITHMETIC_FLAGS;
        } else {
            // A variable count can be zero, so a shift by CL retains the live mask.
            if !shift_by_cl_wide(insn) {
                live = (live & !plan.writes) | plan.reads;
            }
            if defined_live != 0 {
                let effects = effects_of(insn);
                defined_live &= !(effects.defined | effects.undefined);
            }
        }
        live_after[index] = live;
        defined_dead_after[index] = defined_live == 0;
    }
    let len = insns.len();
    let detail_guest_bytes =
        detail_fetches.and_then(|fetches| detail_fetch_bytes(fetches, rip, end_rip));
    let mut detail_regions = Vec::new();
    let offsets = engine.offsets;
    let links = std::mem::take(&mut engine.chain_sites);
    let mut ctx = Ctx {
        asm: engine.assembly.take().unwrap_or_else(Asm::new),
        engine: &*engine,
        insns: &insns,
        memory_order: engine.memory_order,
        mode,
        gpr: offsets.gpr,
        fs_base: offsets.fs_base,
        gs_base: offsets.gs_base,
        slow: Vec::new(),
        exits: Vec::new(),
        leaves: Vec::new(),
        partials: Vec::new(),
        mmio_tails: Vec::new(),
        boundaries: Vec::new(),
        boundaries_after: Vec::new(),
        boundaries_before: Vec::new(),
        exit_here: None,
        defined_dead: false,
        rip,
        next_rip: rip,
        k: 0,
        len,
        fp_env_next: None,
        scalar_fp_next: None,
        scalar_inputs: [None; 2],
        scalar_results: [None; 2],
        packed_inputs: None,
        fma_inputs: None,
        packed_result: None,
        packed_env: [None; 2],
        fma_range_next: None,
        vex_checked: false,
        deferred_fpsr_may_be_live: true,
        defined: Defined::IDENTITY,
        block_page: rip >> 12,
        // A crossing instruction depends on the translation of the next page as well.
        chain,
        links,
        home_valid: [false; 16],
        home_dirty: [false; 16],
    };
    // Prologue: the budget.
    let budget_exit = ctx.asm.label();
    ctx.asm.emit(a64::sub_imm(true, 20, 20, len as u32, false));
    ctx.asm.tbnz_to(20, 63, budget_exit);
    let resident_entry = resident_loop.map(|(valid, dirty)| {
        // The first gate fails before any homes are live or marked dirty.
        ctx.xmm_gate();
        ctx.exit_here = None;
        for xmm in 0..16u8 {
            if valid & (1 << xmm) != 0 {
                ctx.asm
                    .emit(a64::ldr_q(Ctx::xmm_home(xmm), 16, 16 * u32::from(xmm)));
                ctx.home_valid[usize::from(xmm)] = true;
                ctx.home_dirty[usize::from(xmm)] = dirty & (1 << xmm) != 0;
            }
        }
        let entry = ctx.asm.label();
        ctx.asm.bind(entry);
        entry
    });
    for (index, (insn_rip, insn, plan)) in insns.iter().enumerate() {
        let detail_start = ctx.asm.words.len();
        ctx.rip = *insn_rip;
        ctx.next_rip = insn_rip.wrapping_add(u64::from(insn.length));
        ctx.k = index;
        ctx.exit_here = None;
        let ok = if let Some(entry) = resident_entry.filter(|_| plan.role == Role::Terminator) {
            let Operation::Branch { condition, .. } = insn.operation else {
                unreachable!()
            };
            ctx.defined = ctx.defined.then(effects_of(insn));
            let defined = ctx.defined;
            ctx.emit_defined(defined);
            let taken = ctx.asm.label();
            ctx.branch_if(condition, taken);
            let dirty = ctx.home_dirty_mask();
            ctx.xmm_flush_mask(dirty);
            ctx.goto(ctx.next_rip);
            ctx.asm.bind(taken);
            // Match goto's TSO stop check before re-entering the already validated block.
            let kicked = (ctx.memory_order == super::MemoryOrder::Tso).then(|| ctx.asm.label());
            if let Some(kicked) = kicked {
                #[cfg(test)]
                if ctx.engine.test_force_resident_loop_kick {
                    let no_stop = ctx.asm.label();
                    ctx.asm.emit(a64::ldr_imm(8, 10, 21, super::CTX_STOP));
                    // Inject a kick only into a real scheduler byte.
                    ctx.asm.mov_imm64(11, &super::NO_STOP as *const _ as u64);
                    ctx.asm.emit(a64::eor_reg(true, 11, 10, 11));
                    ctx.asm.cbz_to(true, 11, no_stop);
                    ctx.asm.emit(a64::movz(false, 11, 1, 0));
                    ctx.asm.emit(0x3900_014b); // STRB W11, [X10]
                    ctx.asm.bind(no_stop);
                }
                ctx.tso_stop_check(kicked);
            }
            let retry_budget = ctx.asm.label();
            ctx.asm.emit(a64::sub_imm(true, 20, 20, len as u32, false));
            ctx.asm.tbnz_to(20, 63, retry_budget);
            ctx.asm.b_to(entry);
            ctx.asm.bind(retry_budget);
            ctx.asm.emit(a64::add_imm(true, 20, 20, len as u32, false));
            ctx.xmm_flush_mask(dirty);
            ctx.asm.mov_imm64(EXIT_RIP, rip);
            ctx.asm.emit(a64::movz(true, 0, EXIT_BUDGET as u32, 0));
            ctx.asm.b_abs(ctx.engine.exit_common);
            if let Some(kicked) = kicked {
                ctx.asm.bind(kicked);
                ctx.xmm_flush_mask(dirty);
                ctx.mov_imm(0, rip);
                ctx.asm.b_abs(ctx.engine.lookup_stub);
            }
            true
        } else if plan.role == Role::Terminator {
            // TURBO_SSE S3: the block ends at the terminator; its homes are flushed.
            ctx.xmm_flush();
            // The terminator's definedness is applied before it (none of them change it).
            ctx.defined = ctx.defined.then(effects_of(insn));
            ctx.emit_terminator(insn)
        } else {
            ctx.defined_dead = defined_dead_after[index];
            let ok = ctx.emit_insn(insn, live_after[index]);
            ctx.defined = ctx.defined.then(effects_of(insn));
            ok
        };
        if capture_detail {
            detail_regions.push((*insn_rip, detail_start, ctx.asm.words.len()));
        }
        if !ok {
            // Should not happen (plan and emitter agree); give the block up.
            return Ok(Compiled::Slow);
        }
    }
    if !terminated {
        // TURBO_SSE S3: the fallthrough leaves the block; its homes are flushed.
        ctx.xmm_flush();
        let defined = ctx.defined;
        ctx.emit_defined(defined);
        ctx.goto(end_rip);
    }
    // Budget exit: nothing ran.
    ctx.asm.bind(budget_exit);
    ctx.asm.emit(a64::add_imm(true, 20, 20, len as u32, false));
    ctx.asm.mov_imm64(EXIT_RIP, rip);
    ctx.asm.emit(a64::movz(true, 0, EXIT_BUDGET as u32, 0));
    let exit_common = ctx.engine.exit_common;
    ctx.asm.b_abs(exit_common);
    // Slow stubs.
    let slow = std::mem::take(&mut ctx.slow);
    let mut scalar_miss = MemoryCall::default();
    // MOVUPS shares the prologue even for one site (fill or split).
    // A single aligned fill needs no local call at all.
    let share_aligned = slow.len() > 1
        && slow
            .iter()
            .filter(|s| s.op & OP_FILL128 != 0 && s.cross128.is_none())
            .nth(1)
            .is_some();
    let mut miss128 = [MemoryCall::default(); 2];
    let share_plain = slow.len() > 1 && slow.iter().filter(|s| s.plain_memory()).nth(1).is_some();
    let mut plain_miss = MemoryCall::default();
    for stub in slow {
        ctx.asm.bind(stub.entry);
        if stub.fp_on_miss == FpOnMiss::ScalarChain {
            stub.scalar_load_miss(&mut ctx, &mut scalar_miss);
            continue;
        }
        let pending = stub.fp_on_miss == FpOnMiss::Commit;
        if pending {
            // Before either helper can fault, make guest PE precise and
            // restore the host FP state. x9 == 0 means neither is owed.
            // If entry IXC was set, guest PE was already sticky.
            let asm = &mut ctx.asm;
            let clean = asm.label();
            asm.cbz_to(true, 9, clean);
            asm.emit(a64::mrs_fpsr(13));
            asm.emit(a64::and_imm(false, 13, 13, 0x10).unwrap());
            asm.emit(a64::orr_reg_shift(false, 17, 17, 13, LSL, 1));
            asm.emit(a64::str_imm(4, 17, 9, 0));
            emit_fp_restore(asm);
            asm.bind(clean);
        }
        if stub.op & OP_FILL128 != 0 && (stub.cross128.is_some() || share_aligned) {
            stub.miss128(&mut ctx, &mut miss128[usize::from(stub.cross128.is_some())]);
            continue;
        }
        ctx.xmm_flush_mask(stub.home_dirty);
        let asm = &mut ctx.asm;
        let shared = share_plain && stub.plain_memory();
        if !shared {
            asm.emit(a64::mrs_nzcv(16));
            asm.emit(a64::str_imm(8, 16, 21, super::CTX_NZCV));
        }
        let pairs = stub.spill_pairs(shared);
        for (first, second) in pairs.clone() {
            asm.emit(a64::stp_pre(first, second, a64::SP, -16));
        }
        if shared {
            stub.plain_memory_call(&mut ctx, &mut plain_miss);
            stub.reload_homes(&mut ctx.asm);
        } else {
            emit_pins(asm, ctx.gpr, false);
            stub.memory_value(asm, 3);
            stub.call_helper(asm, ctx.engine, false);
            stub.reload_homes(asm);
            // Move status out of pinned x1 before reloading the guest registers.
            asm.emit(a64::mov_reg(true, 16, 1));
            emit_pins(asm, ctx.gpr, true);
            asm.emit(a64::ldr_imm(8, 17, 21, super::CTX_NZCV));
            asm.emit(a64::msr_nzcv(17));
        }
        let asm = &mut ctx.asm;
        for (first, second) in pairs.rev() {
            asm.emit(a64::ldp_post(first, second, a64::SP, 16));
        }
        let status = if shared { 13 } else { 16 };
        let via_device = stub.mmio.map(|tail| {
            // Status 2: the access went to a device (x17 is free here).
            let label = asm.label();
            asm.emit(a64::eor_imm(true, 17, status, 2).unwrap());
            asm.cbz_to(true, 17, label);
            (label, tail)
        });
        asm.cbnz_to(true, status, stub.exit);
        if let Some(dst) = stub.dst {
            if dst != 0 {
                asm.emit(a64::mov_reg(true, dst, 0));
            }
        }
        stub.refresh_fp_after_helper(asm);
        asm.b_to(stub.resume);
        if let Some((label, tail)) = via_device {
            asm.bind(label);
            if let Some(dst) = stub.dst {
                if dst != 0 {
                    asm.emit(a64::mov_reg(true, dst, 0));
                }
            }
            asm.b_to(tail);
        }
    }
    // S7-32: the ends of the loads and stores that went to a device: the rest of the instruction,
    // then the boundary after it belongs to the loop (it asks the interrupt source again).
    let tails = std::mem::take(&mut ctx.mmio_tails);
    for tail in tails {
        ctx.asm.bind(tail.label);
        ctx.xmm_flush_mask(tail.homes);
        ctx.load_end(tail.rest);
        ctx.emit_defined(tail.defined);
        ctx.asm
            .emit(a64::add_imm(true, 20, 20, (len - tail.k - 1) as u32, false));
        ctx.asm.mov_imm64(EXIT_RIP, tail.next);
        ctx.asm
            .emit(a64::movz(true, 0, super::EXIT_BOUNDARY as u32, 0));
        ctx.asm.b_abs(exit_common);
    }
    // Exits before an instruction.
    let exits = std::mem::take(&mut ctx.exits);
    for (label, exit_rip, k, defined, homes) in exits {
        ctx.asm.bind(label);
        ctx.xmm_flush_mask(homes);
        ctx.emit_defined(defined);
        ctx.asm
            .emit(a64::add_imm(true, 20, 20, (len - k) as u32, false));
        ctx.asm.mov_imm64(EXIT_RIP, exit_rip);
        ctx.asm.emit(a64::movz(true, 0, EXIT_SLOW as u32, 0));
        ctx.asm.b_abs(exit_common);
    }
    let boundaries = std::mem::take(&mut ctx.boundaries);
    for (boundary, short, next, k, defined, homes) in boundaries {
        // The loop owns the boundary after the RDTSC: the budget after it, one below the budget
        // before it the helper left in the context (the RDTSC starts the segment, ISSUE-741).
        ctx.asm.bind(boundary);
        ctx.xmm_flush_mask(homes);
        ctx.emit_defined(defined);
        ctx.asm.emit(a64::ldr_imm(8, 20, 21, super::CTX_SEG_START));
        ctx.asm.emit(a64::sub_imm(true, 20, 20, 1, false));
        ctx.asm.mov_imm64(EXIT_RIP, next);
        ctx.asm
            .emit(a64::movz(true, 0, super::EXIT_BOUNDARY as u32, 0));
        ctx.asm.b_abs(exit_common);
        // The new quantum is shorter than the rest of the block: one instruction at a time.
        ctx.asm.bind(short);
        ctx.xmm_flush_mask(homes);
        ctx.emit_defined(defined);
        ctx.asm
            .emit(a64::add_imm(true, 20, 20, (len - k - 1) as u32, false));
        ctx.asm.mov_imm64(EXIT_RIP, next);
        ctx.asm.emit(a64::movz(true, 0, EXIT_BUDGET as u32, 0));
        ctx.asm.b_abs(exit_common);
    }
    // S7-32 J1c: the loop's boundary after a CR8 write that made a vector deliverable: the
    // budget after the write (the write retired).
    let after = std::mem::take(&mut ctx.boundaries_after);
    for (label, next, k, defined, homes) in after {
        ctx.asm.bind(label);
        ctx.xmm_flush_mask(homes);
        ctx.emit_defined(defined);
        ctx.asm
            .emit(a64::add_imm(true, 20, 20, (len - k - 1) as u32, false));
        ctx.asm.mov_imm64(EXIT_RIP, next);
        ctx.asm
            .emit(a64::movz(true, 0, super::EXIT_BOUNDARY as u32, 0));
        ctx.asm.b_abs(exit_common);
    }
    let before = std::mem::take(&mut ctx.boundaries_before);
    for (label, rip, k, defined, homes) in before {
        ctx.asm.bind(label);
        ctx.xmm_flush_mask(homes);
        ctx.emit_defined(defined);
        ctx.asm
            .emit(a64::add_imm(true, 20, 20, (len - k) as u32, false));
        ctx.asm.mov_imm64(EXIT_RIP, rip);
        ctx.asm
            .emit(a64::movz(true, 0, super::EXIT_BOUNDARY as u32, 0));
        ctx.asm.b_abs(exit_common);
    }
    let leaves = std::mem::take(&mut ctx.leaves);
    for (label, next, k, defined, homes) in leaves {
        ctx.asm.bind(label);
        ctx.xmm_flush_mask(homes);
        ctx.emit_defined(defined);
        ctx.asm
            .emit(a64::add_imm(true, 20, 20, (len - k - 1) as u32, false));
        ctx.asm.mov_imm64(EXIT_RIP, next);
        ctx.asm
            .emit(a64::movz(true, 0, super::EXIT_LOOKUP as u32, 0));
        ctx.asm.b_abs(exit_common);
    }
    let partials = std::mem::take(&mut ctx.partials);
    for (label, exit_rip, k, defined, homes) in partials {
        ctx.asm.bind(label);
        ctx.xmm_flush_mask(homes);
        ctx.emit_defined(defined);
        ctx.asm
            .emit(a64::add_imm(true, 20, 20, (len - k) as u32, false));
        ctx.asm.mov_imm64(EXIT_RIP, exit_rip);
        ctx.asm
            .emit(a64::movz(true, 0, super::EXIT_REP_PARTIAL as u32, 0));
        ctx.asm.b_abs(exit_common);
    }
    let words = ctx.asm.words.len();
    let Some(base) = ctx.engine.arena.reserve(words) else {
        return Ok(Compiled::NoSpace);
    };
    match ctx.asm.finish(base) {
        Ok(()) => {}
        Err("b14 out of range") => return Err(()),
        Err(_) => return Ok(Compiled::Slow),
    }
    let mut asm = ctx.asm;
    let mut links = ctx.links;
    engine.arena.commit(base, &asm.words);
    if let Some(map) = engine.pc_map.as_deref_mut() {
        map.block(base, words, rip, end_rip, page, mode, engine.memory_order);
        if capture_detail {
            map.detail(
                base,
                rip,
                &asm.words,
                detail_regions,
                links.iter().map(|(word, _)| *word).collect(),
                detail_guest_bytes,
            );
        }
    }
    asm.clear();
    engine.assembly = Some(asm);
    // PC detail uses word indices. Publish absolute patch sites only after it has copied them.
    for (word, _) in &mut links {
        *word = base + *word * 4;
    }
    engine.chain_sites = links;
    Ok(Compiled::Block(base, len, end_rip.wrapping_sub(rip)))
}
