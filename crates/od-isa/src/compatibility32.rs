//! Compatibility mode (32-bit code under IA-32e) at CPL3.
//!
//! Compatibility mode runs through the shared decoder and the shared executor. This module keeps
//! only what differs from 64-bit mode (Intel SDM Vol. 1 §3.3, Vol. 3 §5.3.1, §5.4):
//!
//! - the segment model: a 32-bit effective address is checked against the cached limit and gets the
//!   cached base of its segment (`operand_start`, `operand_range`);
//! - the entry decoder (`decode`): the legacy prefixes, INC/DEC in 40..4F (no REX), the forms whose
//!   meaning depends on the mode (stack, near transfers, strings, `EA` far JMP) and the refusal of
//!   the encodings that are valid in 32-bit code but not modeled;
//! - the 32-bit operations (`CompatOperation`) and the far JMP (`far_jump`).
//!
//! The model admits a flat code segment (base 0, limit 4 GiB - 1, `admitted`) and, for each
//! instruction, the data segments it accesses memory through (`segments_needed`): usable, present,
//! DPL 3, expand-up and writable with a base that fits 32 bits (`window`). Any other shape is an
//! honest `Unsupported` with no state change. Instruction bytes are fetched through the caller's
//! IA-32e `GuestMemory` with CPL3 permissions; the caller owns EFER and page-fault delivery.
use crate::Register;
use crate::execute::{
    REP_ITERATION_WORK_LIMIT, StepOutcome, alignment_check, arithmetic_result,
    read_gdt_raw_descriptor, selector_fault,
};
use crate::long_decode::{
    AddressBase, ArithmeticKind, ConditionCode, DecodeError, Fetch, FlagEffects, Instruction,
    MemoryOperand, MemorySegment, ModrmAccess, Opcode, OpcodeMap, Operand, Operation, Prefixes,
};
use crate::memory::{
    AccessContext, AccessOrigin, ArchitecturalFault, GuestMemory, InstructionMode, MemoryError,
    PrivilegeLevel,
};
use crate::state::{CpuActivity, LongModeState, OperandSize, RegisterView};

const EFER_LMA: u64 = 1 << 10;
const TF: u64 = 1 << 8;
const IF: u64 = 1 << 9;
const DF: u64 = 1 << 10;
const NT: u64 = 1 << 14;
const RF: u64 = 1 << 16;
const VM: u64 = 1 << 17;
const VIF: u64 = 1 << 19;
const VIP: u64 = 1 << 20;
const AC: u64 = 1 << 18;
const ID: u64 = 1 << 21;

/// A segment register of the 32-bit segment model.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Segment {
    Cs,
    Ds,
    Es,
    Ss,
    Fs,
    Gs,
}

impl Segment {
    /// The segment of a compatibility-mode operand: the override it carries, or SS for an
    /// ESP/EBP base and DS otherwise (SDM Vol. 1 §3.7.4). `None` for a 64-bit-mode operand.
    pub fn of_operand(segment: MemorySegment, base: AddressBase) -> Option<Self> {
        Some(match segment {
            MemorySegment::Compat32Default => Self::by_base(base),
            MemorySegment::Compat32Cs => Self::Cs,
            MemorySegment::Compat32Ds => Self::Ds,
            MemorySegment::Compat32Es => Self::Es,
            MemorySegment::Compat32Ss => Self::Ss,
            MemorySegment::Compat32Fs => Self::Fs,
            MemorySegment::Compat32Gs => Self::Gs,
            _ => return None,
        })
    }

    /// The default segment of an addressing form: SS for an ESP/EBP base, DS otherwise.
    pub(crate) const fn by_base(base: AddressBase) -> Self {
        if matches!(base, AddressBase::Register(Register::Rsp | Register::Rbp)) {
            Self::Ss
        } else {
            Self::Ds
        }
    }

    const fn bit(self) -> u8 {
        1 << self as u8
    }

    const fn fault(self) -> ArchitecturalFault {
        ArchitecturalFault {
            vector: if matches!(self, Self::Ss) { 12 } else { 13 },
            error_code: Some(0),
            linear_address: None,
        }
    }
}

const ALL_DATA_SEGMENTS: u8 = (1 << Segment::Ds as u8)
    | (1 << Segment::Es as u8)
    | (1 << Segment::Ss as u8)
    | (1 << Segment::Fs as u8)
    | (1 << Segment::Gs as u8);

/// A cached data segment as the model sees it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Window {
    /// A null selector or an unusable register: every access is #GP(0) (#SS(0) for SS).
    Null,
    Ready {
        base: u32,
        limit: u32,
    },
}

/// A present, DPL 3, expand-up, writable data segment (SDM Vol. 3 §3.4.5.1: S = 1, code = 0,
/// E = 0, W = 1). Other data shapes (expand-down, read-only, other DPL, not present) are not modeled.
const fn data_shape_modeled(access: u8) -> bool {
    access & 0xfe == 0xf2
}

fn window(state: &LongModeState, segment: Segment) -> Option<Window> {
    let null = |selector: u16, unusable: bool| unusable || selector & 0xfffc == 0;
    match segment {
        // The code segment is readable through an override when its R bit is set (SDM Vol. 3
        // §3.4.5.1: a code segment is read as data only if readable); a write through it is #GP(0),
        // which the decoder gives (`Operation::modrm_access`), so the window is a read window. An
        // execute-only segment faults on every access (`Window::Null`).
        Segment::Cs => {
            let cache = state.cs_cache?;
            Some(if cache.access & 2 != 0 {
                Window::Ready {
                    base: u32::try_from(cache.base).ok()?,
                    limit: cache.limit,
                }
            } else {
                Window::Null
            })
        }
        Segment::Ds => {
            if null(state.ds_selector, state.ds_unusable) {
                return Some(Window::Null);
            }
            let cache = state.ds_cache?;
            data_shape_modeled(cache.access).then_some(Window::Ready {
                base: cache.base,
                limit: cache.limit,
            })
        }
        Segment::Es => {
            if null(state.es_selector, state.es_unusable) {
                return Some(Window::Null);
            }
            let cache = state.es_cache?;
            data_shape_modeled(cache.access).then_some(Window::Ready {
                base: cache.base,
                limit: cache.limit,
            })
        }
        Segment::Ss => {
            // CPL3 runs on a loaded SS; a 32-bit stack (B = 1) with RPL 3.
            let selector = state.ss_selector?;
            let cache = state.ss_cache?;
            (!state.ss_unusable
                && selector & 0xfffc != 0
                && selector & 3 == 3
                && cache.flags & 4 != 0
                && data_shape_modeled(cache.access))
            .then_some(Window::Ready {
                base: cache.base,
                limit: cache.limit,
            })
        }
        Segment::Fs | Segment::Gs => {
            let (selector, unusable, cache, base) = if segment == Segment::Fs {
                (
                    state.fs_selector,
                    state.fs_unusable,
                    state.fs_cache,
                    state.fs_base,
                )
            } else {
                (
                    state.gs_selector,
                    state.gs_unusable,
                    state.gs_cache,
                    state.gs_base,
                )
            };
            if null(selector, unusable) {
                return Some(Window::Null);
            }
            let cache = cache?;
            let base = u32::try_from(base).ok()?;
            data_shape_modeled(cache.access).then_some(Window::Ready {
                base,
                limit: cache.limit,
            })
        }
    }
}

/// TURBO_GEEKBENCH T10: the SS limit when the stack segment is modeled with base 0 — the only
/// shape the compat stack templates address flat (any other window leaves the instruction to
/// the general step, which applies the segment checks itself).
pub fn ss_flat_limit(state: &LongModeState) -> Option<u32> {
    flat_window_limit(state, Segment::Ss)
}

/// TURBO_GEEKBENCH T10: the limit of `segment` when it is modeled with base 0 — the only
/// shape the compat memory templates address flat (any other window leaves the instruction
/// to the general step, which applies the segment checks itself).
pub fn flat_window_limit(state: &LongModeState, segment: Segment) -> Option<u32> {
    match window(state, segment) {
        Some(Window::Ready { base: 0, limit }) => Some(limit),
        _ => None,
    }
}

/// TURBO_GEEKBENCH T10 follow-up: the modeled `(base, limit)` window of `segment` —
/// the pair the turbo compat templates address with (their ctx slots carry it, with
/// `u64::MAX` as the not-modeled sentinel in the base slot).
pub fn segment_window(state: &LongModeState, segment: Segment) -> Option<(u32, u32)> {
    match window(state, segment) {
        Some(Window::Ready { base, limit }) => Some((base, limit)),
        _ => None,
    }
}

/// The base of a modeled segment (0 for a segment the model does not hold).
pub(crate) fn segment_base(state: &LongModeState, segment: Segment) -> u64 {
    match window(state, segment) {
        Some(Window::Ready { base, .. }) => u64::from(base),
        _ => 0,
    }
}

/// The linear address of the first byte of an operand at `offset` in `segment`: #GP(0) (#SS(0) for
/// SS) when the segment is null or the offset is beyond the limit (SDM Vol. 3 §5.3.1).
///
/// A segment the model does not hold never reaches this function: `segments_needed` lists the
/// segments of every memory operand of an instruction (the enumeration is exhaustive over
/// `Operation`) and `pre_step` refuses the instruction before it runs. The error type has no room
/// for a refusal, so the arm for it is #GP(0); `operand_range` stops the run instead.
pub(crate) fn operand_start(
    state: &LongModeState,
    segment: Segment,
    offset: u32,
) -> Result<u64, ArchitecturalFault> {
    match window(state, segment) {
        Some(Window::Ready { base, limit }) if offset <= limit => {
            Ok(u64::from(base.wrapping_add(offset)))
        }
        _ => Err(segment.fault()),
    }
}

/// The linear address of an operand of `length` bytes at `offset` in `segment`: every byte must be
/// inside the limit (#GP(0), #SS(0) for SS). An access that crosses the end of the 4 GiB linear
/// space is not modeled (`AddressOverflow`).
pub(crate) fn operand_range(
    state: &LongModeState,
    segment: Segment,
    offset: u32,
    length: usize,
) -> Result<u64, MemoryError> {
    let (base, limit) = match window(state, segment) {
        Some(Window::Ready { base, limit }) => (base, limit),
        Some(Window::Null) => return Err(MemoryError::Architectural(segment.fault())),
        None => {
            return Err(MemoryError::Backend(format!(
                "compatibility mode: the {segment:?} segment is not modeled (its cached descriptor is \
                 not a present, DPL 3, expand-up, writable data segment with a base below 4 GiB)"
            )));
        }
    };
    if offset > limit {
        return Err(MemoryError::Architectural(segment.fault()));
    }
    let start = u64::from(base.wrapping_add(offset));
    let last = u64::from(offset) + length as u64 - 1;
    if last > u64::from(limit) {
        return Err(MemoryError::Architectural(segment.fault()));
    }
    if start + length as u64 - 1 > u64::from(u32::MAX) {
        return Err(MemoryError::AddressOverflow {
            address: start,
            length,
        });
    }
    Ok(start)
}

/// The code segment of the model: a flat CS (base 0, limit 4 GiB - 1 with the granularity applied)
/// and an EIP that fits 32 bits (a larger RIP is not a compatibility-mode state). The instruction
/// bytes are fetched at EIP; EIP wraps modulo 2^32.
pub fn admitted(state: &LongModeState, efer: u64, context: AccessContext) -> bool {
    let Some(cs) = state.cs_cache else {
        return false;
    };
    context.mode == InstructionMode::Compatibility32
        && context.privilege == PrivilegeLevel::Ring3
        && context.origin == AccessOrigin::Explicit
        && efer & EFER_LMA != 0
        && state.cs_selector.is_some_and(|selector| selector & 3 == 3)
        && cs.flags & 6 == 4
        && cs.access & 0xf8 == 0xf8
        && matches!(state.activity, None | Some(CpuActivity::Running))
        && cs.base == 0
        && cs.limit == u32::MAX
        && state.rip <= u64::from(u32::MAX)
}

/// Whether every segment `needed` (a bit set of `Segment::bit`) is held by the model.
fn segments_held(state: &LongModeState, needed: u8) -> bool {
    [
        Segment::Ds,
        Segment::Es,
        Segment::Ss,
        Segment::Fs,
        Segment::Gs,
    ]
    .into_iter()
    .all(|segment| needed & segment.bit() == 0 || window(state, segment).is_some())
}

/// The segments an instruction accesses memory through, exactly: the segment of each ModR/M memory
/// operand, and the implicit ones of the operations of this module (the stack, the string source
/// and destination, XLAT). An instruction without a memory access needs no segment, and LEA never
/// uses one.
fn segments_needed(instruction: &Instruction) -> u8 {
    match instruction.operation {
        Operation::Compat32(operation) => operation.segments(),
        Operation::FarJump(FarJumpTarget::Memory { operand, .. }) => operand_segment_bit(operand),
        Operation::FarJump(FarJumpTarget::Direct { .. }) => 0,
        mut operation => {
            let mut needed = 0;
            operation.for_each_modrm_memory_operand(&mut |operand| {
                needed |= operand_segment_bit(*operand);
            });
            needed
        }
    }
}

fn operand_segment_bit(operand: MemoryOperand) -> u8 {
    Segment::of_operand(operand.segment, operand.base).map_or(ALL_DATA_SEGMENTS, Segment::bit)
}

/// The forms of 32-bit code whose meaning depends on the mode. Operand size is 32 bits (a `66`
/// prefix is not modeled for them, except for the string instructions); the stack pointer is ESP and
/// the stack segment is SS (a 32-bit stack).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CompatOperation {
    /// `50+r`: PUSH r32.
    PushRegister(Register),
    /// `58+r`: POP r32.
    PopRegister(Register),
    /// `68 id`, `6A ib` (sign-extended): PUSH imm32.
    PushImmediate(u32),
    /// `FF /6` memory: PUSH m32.
    PushMemory(MemoryOperand),
    /// `8F /0` memory: POP m32. The address is computed after ESP is incremented.
    PopMemory(MemoryOperand),
    /// `9C`: PUSHFD.
    Pushfd,
    /// `9D`: POPFD with the CPL3 flag rules.
    Popfd,
    /// `66 9C`: PUSHFW (the low 16 bits of the flags image, ESP - 2).
    Pushfw,
    /// `66 9D`: POPFW (the low 16 bits, ESP + 2; no AC, ID or upper bits).
    Popfw,
    /// `C9`: LEAVE.
    Leave,
    /// `C8 iw 00`: ENTER with nesting level 0.
    Enter { size: u16 },
    /// `60`: PUSHAD.
    Pushad,
    /// `61`: POPAD.
    Popad,
    /// `E8 cd`: CALL rel32.
    CallRelative(i32),
    /// `E9 cd`, `EB cb`: JMP rel32 / rel8.
    JumpRelative(i32),
    /// `70+cc cb`, `0F 80+cc cd`: Jcc.
    Branch {
        condition: ConditionCode,
        displacement: i32,
    },
    /// `FF /2`: CALL r/m32 (register or memory operand of 4 bytes).
    CallIndirect(Operand),
    /// `FF /4`: JMP r/m32.
    JumpIndirect(Operand),
    /// `C3`, `C2 iw`: near RET.
    Return { adjust: u16 },
    /// `E0`, `E1`, `E2`: LOOPNE, LOOPE, LOOP with ECX.
    Loop { kind: LoopKind, displacement: i8 },
    /// `E3 cb`: JECXZ.
    Jecxz { displacement: i8 },
    /// `A4..A7`, `AA..AF`: a string instruction with 32-bit addressing (ESI, EDI, ECX).
    String {
        kind: StringKind,
        size: OperandSize,
        rep: RepKind,
        /// The segment of the source operand (DS unless overridden).
        source: Segment,
    },
    /// `D7`: XLAT.
    Xlat { source: Segment },
    /// `9A cp`, `FF /3`: far CALL to a code segment of the same privilege level.
    FarCall(FarJumpTarget),
    /// `CB`, `CA iw`: far RET; `CF`: IRETD (`iret`), to the same privilege level.
    FarReturn { adjust: u16, iret: bool },
    /// `6C`..`6F` (INS/OUTS) and `E5`/`E7` (IN/OUT eAX, imm8): port I/O of `width` bytes. The port
    /// is `immediate`, or DX for the string forms. It has no port behind it: the step either
    /// raises #GP(0) (CPL above IOPL and the TSS permission bit map denies the port) or stops.
    PortIo {
        opcode: u8,
        immediate: Option<u8>,
        width: u8,
        repeated: bool,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LoopKind {
    Loopne,
    Loope,
    Loop,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StringKind {
    Movs,
    Stos,
    Lods,
    Cmps,
    Scas,
}

/// The repeat prefix of a string instruction.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RepKind {
    None,
    /// `F3` on MOVS, STOS, LODS.
    Rep,
    /// `F3` on CMPS, SCAS.
    Repe,
    /// `F2` on CMPS, SCAS.
    Repne,
}

/// The target of a far JMP.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FarJumpTarget {
    /// `EA cp` (compatibility mode): selector and 32-bit offset in the instruction.
    Direct { selector: u16, offset: u32 },
    /// `FF /5` memory: an offset of `offset_size` bytes (4, or 8 with REX.W) then a selector.
    Memory {
        operand: MemoryOperand,
        offset_size: OperandSize,
    },
}

impl CompatOperation {
    fn segments(self) -> u8 {
        let stack = Segment::Ss.bit();
        match self {
            Self::PushRegister(_)
            | Self::PopRegister(_)
            | Self::PushImmediate(_)
            | Self::Pushfd
            | Self::Popfd
            | Self::Pushfw
            | Self::Popfw
            | Self::Leave
            | Self::Enter { .. }
            | Self::Pushad
            | Self::Popad
            | Self::CallRelative(_)
            | Self::Return { .. } => stack,
            Self::FarReturn { .. } => stack,
            Self::FarCall(FarJumpTarget::Direct { .. }) => stack,
            Self::FarCall(FarJumpTarget::Memory { operand, .. }) => {
                stack | operand_segment_bit(operand)
            }
            Self::PushMemory(operand) | Self::PopMemory(operand) => {
                stack | operand_segment_bit(operand)
            }
            Self::CallIndirect(operand) | Self::JumpIndirect(operand) => {
                let memory = match operand {
                    Operand::Memory(memory) => operand_segment_bit(memory),
                    _ => 0,
                };
                memory
                    | if matches!(self, Self::CallIndirect(_)) {
                        stack
                    } else {
                        0
                    }
            }
            Self::JumpRelative(_)
            | Self::Branch { .. }
            | Self::Loop { .. }
            | Self::Jecxz { .. } => 0,
            Self::String { kind, source, .. } => {
                let source_bit = match kind {
                    StringKind::Movs | StringKind::Lods | StringKind::Cmps => source.bit(),
                    StringKind::Stos | StringKind::Scas => 0,
                };
                let es = match kind {
                    StringKind::Lods => 0,
                    _ => Segment::Es.bit(),
                };
                source_bit | es
            }
            Self::Xlat { source } => source.bit(),
            Self::PortIo { .. } => 0,
        }
    }

    /// The flag definedness changes of a retired instruction.
    pub fn flag_effects(self) -> FlagEffects {
        match self {
            Self::Popfd | Self::Popfw | Self::FarReturn { iret: true, .. } => FlagEffects {
                defined: crate::POPFQ_INTEGER_FLAGS,
                undefined: 0,
            },
            Self::String {
                kind: StringKind::Cmps | StringKind::Scas,
                ..
            } => FlagEffects {
                defined: crate::ARITHMETIC_FLAGS,
                undefined: 0,
            },
            _ => FlagEffects::default(),
        }
    }
}

/// The exact register forms the Turbo planner knows (INC/DEC r32, MOV r32,r32, MOV r32,imm32,
/// XOR r32,r32, SUB r32,imm8 and NOP), recovered from a decoded instruction.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CompatInstruction {
    IncDec { register: u8, decrement: bool },
    MovReg { dest: u8, source: u8 },
    MovImm { dest: u8, value: u32 },
    XorReg { dest: u8, source: u8 },
    SubImm { dest: u8, value: u32 },
    Nop,
}

impl CompatInstruction {
    pub const fn length(self) -> u8 {
        match self {
            Self::IncDec { .. } | Self::Nop => 1,
            Self::MovReg { .. } | Self::XorReg { .. } => 2,
            Self::SubImm { .. } => 3,
            Self::MovImm { .. } => 5,
        }
    }

    /// The Turbo form of a decoded compatibility-mode instruction, `None` for any other.
    pub fn of(instruction: &Instruction) -> Option<Self> {
        use crate::long_decode::LogicKind;
        let bare = instruction.prefixes == Prefixes::default()
            && instruction.opcode.map == OpcodeMap::Primary
            && instruction.operand_size == OperandSize::Dword;
        if !bare {
            return None;
        }
        let register = |view: RegisterView| {
            (view.size() == OperandSize::Dword && view.shift() == 0)
                .then_some(view.register() as u8)
        };
        let byte = instruction.opcode.byte;
        let result = match (instruction.operation, byte) {
            (Operation::Nop, 0x90) => Self::Nop,
            (
                Operation::Arithmetic {
                    kind: kind @ (ArithmeticKind::Inc | ArithmeticKind::Dec),
                    dst: Operand::Register(dst),
                    src: Operand::Immediate(1),
                },
                0x40..=0x4f,
            ) => Self::IncDec {
                register: register(dst)?,
                decrement: kind == ArithmeticKind::Dec,
            },
            (
                Operation::Mov {
                    dst: Operand::Register(dst),
                    src: Operand::Register(src),
                },
                0x8b,
            ) if instruction.length == 2 => Self::MovReg {
                dest: register(dst)?,
                source: register(src)?,
            },
            (
                Operation::MovImmediate {
                    dst: Operand::Register(dst),
                    value,
                },
                0xb8..=0xbf,
            ) => Self::MovImm {
                dest: register(dst)?,
                value: value as u32,
            },
            (
                Operation::Logic {
                    kind: LogicKind::Xor,
                    dst: Operand::Register(dst),
                    src: Operand::Register(src),
                },
                0x33,
            ) if instruction.length == 2 => Self::XorReg {
                dest: register(dst)?,
                source: register(src)?,
            },
            (
                Operation::Arithmetic {
                    kind: ArithmeticKind::Sub,
                    dst: Operand::Register(dst),
                    src: Operand::Immediate(value),
                },
                0x83,
            ) if instruction.length == 3 => Self::SubImm {
                dest: register(dst)?,
                value: value as u32,
            },
            _ => return None,
        };
        (result.length() == instruction.length).then_some(result)
    }
}

/// Guest code seen through a 32-bit code segment with base 0: an instruction byte is fetched at
/// its EIP, and a byte past 4 GiB ends the decode (`decode_dyn` refuses the instruction). One byte of the prefix chain may be skipped
/// (the segment override, which the entry decoder takes out of the byte stream).
struct CodeView<'m> {
    memory: &'m mut dyn GuestMemory,
    start: u64,
    skipped: [u64; 15],
    skipped_len: usize,
    /// The first byte fetched (the first byte of the instruction).
    first: Option<u8>,
    /// A fetch went past the top of the code segment.
    crossed: bool,
}

impl GuestMemory for CodeView<'_> {
    fn fetch(&mut self, address: u64, context: AccessContext) -> Result<u8, MemoryError> {
        // The bytes taken out of the stream are skipped, in ascending order of their positions.
        let address = self.skipped[..self.skipped_len]
            .iter()
            .fold(address, |address, &at| {
                if address >= at {
                    address.wrapping_add(1)
                } else {
                    address
                }
            });
        if address < self.start || address - self.start >= 15 {
            return Err(general_protection());
        }
        if address > u64::from(u32::MAX) {
            self.crossed = true;
            return Err(MemoryError::Backend(
                "compatibility mode: the instruction continues past the top of the 4 GiB code segment"
                    .to_owned(),
            ));
        }
        let byte = self.memory.fetch(address, context)?;
        self.first.get_or_insert(byte);
        Ok(byte)
    }

    fn read(
        &mut self,
        address: u64,
        context: AccessContext,
        destination: &mut [u8],
    ) -> Result<(), MemoryError> {
        self.memory.read(address, context, destination)
    }

    fn write(
        &mut self,
        address: u64,
        context: AccessContext,
        source: &[u8],
    ) -> Result<(), MemoryError> {
        self.memory.write(address, context, source)
    }

    fn mfence(&mut self, context: AccessContext) -> Result<(), MemoryError> {
        self.memory.mfence(context)
    }
}

fn general_protection() -> MemoryError {
    MemoryError::Architectural(gp0())
}

const fn gp0() -> ArchitecturalFault {
    ArchitecturalFault {
        vector: 13,
        error_code: Some(0),
        linear_address: None,
    }
}

const fn primary(byte: u8) -> Opcode {
    Opcode {
        map: OpcodeMap::Primary,
        byte,
    }
}

fn unsupported(opcode: Opcode, length: u8) -> DecodeError {
    DecodeError::Unsupported { opcode, length }
}

/// Primary opcodes that are valid in 32-bit code but whose semantics are not modeled here (or that
/// the 64-bit decoder would read as another instruction): segment-register and far-pointer forms,
/// decimal-adjust, BOUND, ARPL, INTO and INT1, far calls and returns, IRETD, SALC, the
/// INS/OUTS, and the invalid-in-64-bit `82`. LES/LDS are discriminated from VEX in `decode_view`.
const fn primary_unmodeled(byte: u8) -> bool {
    matches!(
        byte,
        0x06 | 0x07
            | 0x0e
            | 0x16
            | 0x17
            | 0x1e
            | 0x1f
            | 0x27
            | 0x2f
            | 0x37
            | 0x3f
            | 0x62
            | 0x63
            | 0x6c
            ..=0x6f | 0x82 | 0x8e | 0x9a | 0xca | 0xcb | 0xce | 0xcf | 0xd4 | 0xd5 | 0xd6 | 0xf1
    )
}

/// Two-byte opcodes (`0F xx`) whose semantics depend on the mode and are not modeled: LAR, LSL,
/// SYSCALL, SYSRET, SYSENTER, SYSEXIT, PUSH/POP FS/GS, LSS/LFS/LGS, and the descriptor-table group
/// (`0F 00`, `0F 01`; XGETBV and RDTSCP are the exceptions, see `decode`).
const fn escape_unmodeled(byte: u8) -> bool {
    matches!(
        byte,
        0x00 | 0x01
            | 0x02
            | 0x03
            | 0x05
            | 0x07
            | 0x34
            | 0x35
            | 0xa0
            | 0xa1
            | 0xa8
            | 0xa9
            | 0xb2
            | 0xb4
            | 0xb5
    )
}

/// Decodes the instruction at EIP `rip` of a 32-bit code segment (compatibility mode).
pub(crate) fn decode(
    memory: &mut impl GuestMemory,
    rip: u64,
    context: AccessContext,
) -> Result<Instruction, DecodeError> {
    decode_dyn(&mut *memory, rip, context)
}

#[inline(never)]
fn decode_dyn(
    memory: &mut dyn GuestMemory,
    rip: u64,
    context: AccessContext,
) -> Result<Instruction, DecodeError> {
    let mut view = CodeView {
        memory,
        start: rip,
        skipped: [0; 15],
        skipped_len: 0,
        first: None,
        crossed: false,
    };
    let decoded = decode_view(&mut view, rip, context);
    // An instruction that continues past the top of the 4 GiB code segment: what the processor does
    // with it is not known, so the decode is a refusal and not a fault.
    if view.crossed {
        return Err(unsupported(primary(view.first.unwrap_or(0)), 0));
    }
    decoded
}

fn decode_view(
    view: &mut CodeView<'_>,
    rip: u64,
    context: AccessContext,
) -> Result<Instruction, DecodeError> {
    // The prefix chain. The REX bytes of 64-bit mode are INC/DEC here.
    let mut prefixes = Prefixes::default();
    // The prefix bytes the shared decoder must not see: the segment override (the entry decoder takes
    // it out of the byte stream) and the repeats of `66` (a repeated operand-size prefix has the
    // effect of one, SDM Vol. 2 §2.1.1; compilers pad with `66 66 .. 0F 1F` and `66 66 90`).
    let mut removed = [0u64; 15];
    let mut removed_len = 0usize;
    let mut count = 0u8;
    let byte = loop {
        let byte = view.fetch(rip.wrapping_add(u64::from(count)), context)?;
        // A 15th prefix byte leaves no room for the opcode.
        if count >= 14
            && matches!(
                byte,
                0xf0 | 0xf2 | 0xf3 | 0x66 | 0x67 | 0x26 | 0x2e | 0x36 | 0x3e | 0x64 | 0x65
            )
        {
            return Err(general_protection().into());
        }
        match byte {
            0xf0 | 0xf2 | 0xf3 => {
                if prefixes.group1.replace(byte).is_some() {
                    return Err(unsupported(primary(byte), count + 1));
                }
            }
            0x66 => {
                if std::mem::replace(&mut prefixes.operand_override, true) {
                    removed[removed_len] = rip.wrapping_add(u64::from(count));
                    removed_len += 1;
                }
            }
            // The 16-bit address size is not modeled.
            0x67 => return Err(unsupported(primary(byte), count + 1)),
            // Repeated or conflicting overrides: the last one selects the segment (SDM Vol. 2A
            // §2.1.1, group 2); every override byte is taken out of the stream.
            0x26 | 0x2e | 0x36 | 0x3e | 0x64 | 0x65 => {
                prefixes.segment = Some(byte);
                removed[removed_len] = rip.wrapping_add(u64::from(count));
                removed_len += 1;
            }
            _ => break byte,
        }
        count += 1;
    };
    let opcode = primary(byte);
    let after_opcode = count + 1;
    // A reader positioned after the prefixes and the opcode byte.
    fn own<'a, 'm>(
        view: &'a mut CodeView<'m>,
        rip: u64,
        length: u8,
        context: AccessContext,
    ) -> Fetch<'a, CodeView<'m>> {
        Fetch {
            memory: view,
            start: rip,
            length,
            context,
        }
    }
    // The forms without a memory operand of their own take no group 1 prefix and no operand-size
    // prefix; a segment override on them is ignored by the processor (SDM Vol. 2A §2.1.1: the
    // branch hints `2E`/`3E` on Jcc, and the other overrides, which have no operand to select).
    let plain = prefixes.group1.is_none() && !prefixes.operand_override;
    let segment = prefixes
        .segment
        .and_then(MemorySegment::compat32_override)
        .unwrap_or(MemorySegment::Compat32Default);
    let compat = |operation: CompatOperation, length: u8| Instruction {
        length,
        vex: None,
        opcode,
        prefixes,
        operand_size: OperandSize::Dword,
        address_size: OperandSize::Dword,
        operation: Operation::Compat32(operation),
    };
    match byte {
        // C4/C5 are LES/LDS in 32-bit mode when the following ModR/M byte is
        // a memory form. The register form is the unambiguous VEX marker.
        0xc4 | 0xc5 => {
            if after_opcode >= 15 {
                return Err(general_protection().into());
            }
            let modrm_or_vex = view.fetch(rip.wrapping_add(u64::from(after_opcode)), context)?;
            if modrm_or_vex >> 6 != 3 {
                return Err(unsupported(opcode, after_opcode));
            }
            if !plain {
                return Err(DecodeError::Invalid {
                    opcode,
                    length: after_opcode,
                });
            }
            delegate(&mut *view, rip, context, prefixes, &removed[..removed_len])
        }
        // INC/DEC r16/r32.
        0x40..=0x4f => {
            if prefixes.group1.is_some() {
                return Err(unsupported(opcode, after_opcode));
            }
            let size = if prefixes.operand_override {
                OperandSize::Word
            } else {
                OperandSize::Dword
            };
            let kind = if byte & 8 == 0 {
                ArithmeticKind::Inc
            } else {
                ArithmeticKind::Dec
            };
            let register = Register::from_encoding(byte & 7).expect("three-bit register");
            Ok(Instruction {
                vex: None,
                length: after_opcode,
                opcode,
                prefixes,
                operand_size: size,
                address_size: OperandSize::Dword,
                operation: Operation::Arithmetic {
                    kind,
                    dst: Operand::Register(RegisterView::low(register, size)),
                    src: Operand::Immediate(1),
                },
            })
        }
        0x50..=0x5f if plain => {
            let register = Register::from_encoding(byte & 7).expect("three-bit register");
            let operation = if byte < 0x58 {
                CompatOperation::PushRegister(register)
            } else {
                CompatOperation::PopRegister(register)
            };
            Ok(compat(operation, after_opcode))
        }
        0x60 | 0x61 if plain => {
            let operation = if byte == 0x60 {
                CompatOperation::Pushad
            } else {
                CompatOperation::Popad
            };
            Ok(compat(operation, after_opcode))
        }
        0x68 | 0x6a if plain => {
            let mut fetch = own(&mut *view, rip, after_opcode, context);
            let value = if byte == 0x68 {
                fetch.immediate(OperandSize::Dword)? as u32
            } else {
                fetch.byte()? as i8 as i32 as u32
            };
            Ok(compat(CompatOperation::PushImmediate(value), fetch.length))
        }
        0x8f if prefixes.group1.is_none() && !prefixes.operand_override => {
            let mut fetch = own(&mut *view, rip, after_opcode, context);
            let modrm = fetch.byte()?;
            if (modrm >> 3) & 7 != 0 {
                return Err(unsupported(opcode, fetch.length));
            }
            let operation = match fetch.rm_operand(modrm, prefixes, OperandSize::Dword)? {
                Operand::Memory(mut operand) => {
                    // A write through the code segment is #GP(0) (SDM Vol. 3 §5.3.1).
                    if segment == MemorySegment::Compat32Cs {
                        return Err(general_protection().into());
                    }
                    operand.segment = segment;
                    CompatOperation::PopMemory(operand)
                }
                Operand::Register(view) => CompatOperation::PopRegister(view.register()),
                _ => return Err(unsupported(opcode, fetch.length)),
            };
            Ok(compat(operation, fetch.length))
        }
        // INSB/INSW/INSD, OUTSB/OUTSW/OUTSD and `IN eAX, imm8` / `OUT imm8, eAX` (the shared decoder
        // holds only the byte forms of the immediate pair): port I/O, decided by the step with the
        // RFLAGS and the TSS in view, like the other IN/OUT forms (ISSUE-810). LOCK is #UD.
        0x6c..=0x6f | 0xe5 | 0xe7 => {
            if prefixes.group1 == Some(0xf0) {
                return Err(unsupported(opcode, after_opcode));
            }
            let immediate_form = matches!(byte, 0xe5 | 0xe7);
            let width = match byte {
                0x6c | 0x6e => 1,
                _ if prefixes.operand_override => 2,
                _ => 4,
            };
            let mut length = after_opcode;
            let immediate = if immediate_form {
                let mut fetch = own(&mut *view, rip, after_opcode, context);
                let port = fetch.byte()?;
                length = fetch.length;
                Some(port)
            } else {
                None
            };
            Ok(compat(
                CompatOperation::PortIo {
                    opcode: byte,
                    immediate,
                    width,
                    repeated: !immediate_form && prefixes.group1.is_some(),
                },
                length,
            ))
        }
        // MOV r/m, Sreg: the shared executor stores the visible selector. A register destination is
        // 32 bits (zero-extended) or, with `66`, 16 bits; a memory destination is always 16 bits;
        // Sreg 6 and 7 are #UD (SDM Vol. 2 "MOV").
        0x8c => {
            if prefixes.group1.is_some() {
                return Err(unsupported(opcode, after_opcode));
            }
            let mut fetch = own(&mut *view, rip, after_opcode, context);
            let modrm = fetch.byte()?;
            let sreg = (modrm >> 3) & 7;
            if sreg > 5 {
                return Err(DecodeError::Invalid {
                    opcode,
                    length: fetch.length,
                });
            }
            let size = if modrm >> 6 == 3 && !prefixes.operand_override {
                OperandSize::Dword
            } else {
                OperandSize::Word
            };
            let dst = match fetch.rm_operand(modrm, prefixes, size)? {
                Operand::Memory(mut operand) => {
                    // A write through the code segment is #GP(0) (SDM Vol. 3 §5.3.1).
                    if segment == MemorySegment::Compat32Cs {
                        return Err(general_protection().into());
                    }
                    operand.segment = segment;
                    Operand::Memory(operand)
                }
                register => register,
            };
            Ok(Instruction {
                vex: None,
                length: fetch.length,
                opcode,
                prefixes,
                operand_size: size,
                address_size: OperandSize::Dword,
                operation: Operation::MovSregStore {
                    dst,
                    sreg,
                    segment: None,
                },
            })
        }
        // FWAIT is one byte: the shared decoder would read `9B D9 30` / `9B DD 30` as the one-instruction
        // spellings of FSTENV and FSAVE at `[RAX]`, a narrow 64-bit form that has no 32-bit meaning here.
        // The instruction after the `9B` is decoded by its own (general) decode.
        0x9b if plain => Ok(Instruction {
            vex: None,
            length: after_opcode,
            opcode,
            prefixes,
            operand_size: OperandSize::Dword,
            address_size: OperandSize::Dword,
            operation: Operation::Fwait,
        }),
        // With `66` the 16-bit forms (POPFW/PUSHFW); REP and LOCK are refused.
        0x9c | 0x9d if prefixes.group1.is_none() => {
            let operation = match (byte == 0x9c, prefixes.operand_override) {
                (true, false) => CompatOperation::Pushfd,
                (false, false) => CompatOperation::Popfd,
                (true, true) => CompatOperation::Pushfw,
                (false, true) => CompatOperation::Popfw,
            };
            Ok(compat(operation, after_opcode))
        }
        0xc8 if plain => {
            let mut fetch = own(&mut *view, rip, after_opcode, context);
            let size = fetch.immediate(OperandSize::Word)? as u16;
            // Only nesting level 0 is modeled.
            if fetch.byte()? != 0 {
                return Err(unsupported(opcode, fetch.length));
            }
            Ok(compat(CompatOperation::Enter { size }, fetch.length))
        }
        0xc9 if plain => Ok(compat(CompatOperation::Leave, after_opcode)),
        // `F3 C3` is the REP RET spelling, which the processor executes as RET.
        0xc2 | 0xc3
            if !prefixes.operand_override
                && prefixes
                    .group1
                    .is_none_or(|prefix| prefix == 0xf3 && byte == 0xc3) =>
        {
            let mut fetch = own(&mut *view, rip, after_opcode, context);
            let adjust = if byte == 0xc2 {
                fetch.immediate(OperandSize::Word)? as u16
            } else {
                0
            };
            Ok(compat(CompatOperation::Return { adjust }, fetch.length))
        }
        0xe8 | 0xe9 | 0xeb | 0x70..=0x7f | 0xe0..=0xe3 if plain => {
            let mut fetch = own(&mut *view, rip, after_opcode, context);
            let operation = match byte {
                0xe8 | 0xe9 => {
                    let displacement = fetch.immediate(OperandSize::Dword)? as u32 as i32;
                    if byte == 0xe8 {
                        CompatOperation::CallRelative(displacement)
                    } else {
                        CompatOperation::JumpRelative(displacement)
                    }
                }
                _ => {
                    let displacement = fetch.byte()? as i8;
                    match byte {
                        0xeb => CompatOperation::JumpRelative(i32::from(displacement)),
                        0xe0 => CompatOperation::Loop {
                            kind: LoopKind::Loopne,
                            displacement,
                        },
                        0xe1 => CompatOperation::Loop {
                            kind: LoopKind::Loope,
                            displacement,
                        },
                        0xe2 => CompatOperation::Loop {
                            kind: LoopKind::Loop,
                            displacement,
                        },
                        0xe3 => CompatOperation::Jecxz { displacement },
                        _ => CompatOperation::Branch {
                            condition: ConditionCode::from_encoding(byte & 15)
                                .expect("four-bit condition"),
                            displacement: i32::from(displacement),
                        },
                    }
                }
            };
            Ok(compat(operation, fetch.length))
        }
        // Far CALL to a pointer, far RET and IRETD (same privilege level only).
        0x9a if plain => {
            let mut fetch = own(&mut *view, rip, after_opcode, context);
            let offset = fetch.immediate(OperandSize::Dword)? as u32;
            let selector = fetch.immediate(OperandSize::Word)? as u16;
            Ok(compat(
                CompatOperation::FarCall(FarJumpTarget::Direct { selector, offset }),
                fetch.length,
            ))
        }
        0xcb | 0xcf if plain => Ok(compat(
            CompatOperation::FarReturn {
                adjust: 0,
                iret: byte == 0xcf,
            },
            after_opcode,
        )),
        0xca if plain => {
            let mut fetch = own(&mut *view, rip, after_opcode, context);
            let adjust = fetch.immediate(OperandSize::Word)? as u16;
            Ok(compat(
                CompatOperation::FarReturn {
                    adjust,
                    iret: false,
                },
                fetch.length,
            ))
        }
        0xea if plain => {
            let mut fetch = own(&mut *view, rip, after_opcode, context);
            let offset = fetch.immediate(OperandSize::Dword)? as u32;
            let selector = fetch.immediate(OperandSize::Word)? as u16;
            Ok(Instruction {
                vex: None,
                length: fetch.length,
                opcode,
                prefixes,
                operand_size: OperandSize::Dword,
                address_size: OperandSize::Dword,
                operation: Operation::FarJump(FarJumpTarget::Direct { selector, offset }),
            })
        }
        0xff if prefixes.group1.is_none() && !prefixes.operand_override => {
            let mut fetch = own(&mut *view, rip, after_opcode, context);
            let modrm = fetch.byte()?;
            match (modrm >> 3) & 7 {
                // INC/DEC and the far JMP are decoded by the shared decoder.
                0 | 1 | 5 | 7 => {}
                reg @ (2 | 4 | 6) => {
                    // The memory form reads through the override (a CS override reads the code
                    // segment as data); the register form has no operand to select, so an
                    // override on it is ignored (`3E` is NOTRACK on CALL and JMP: no effect
                    // without CET).
                    let operand = match fetch.rm_operand(modrm, prefixes, OperandSize::Dword)? {
                        Operand::Memory(mut operand) => {
                            operand.segment = segment;
                            Operand::Memory(operand)
                        }
                        register => register,
                    };
                    let operation = match (reg, operand) {
                        (2, operand) => CompatOperation::CallIndirect(operand),
                        (4, operand) => CompatOperation::JumpIndirect(operand),
                        (_, Operand::Memory(operand)) => CompatOperation::PushMemory(operand),
                        (_, Operand::Register(view)) => {
                            CompatOperation::PushRegister(view.register())
                        }
                        _ => return Err(unsupported(opcode, fetch.length)),
                    };
                    return Ok(compat(operation, fetch.length));
                }
                // The far CALL, `m16:32` (the register form is invalid).
                _ => {
                    return match fetch.rm_operand(modrm, prefixes, OperandSize::Dword)? {
                        Operand::Memory(mut operand) => {
                            operand.segment = segment;
                            Ok(compat(
                                CompatOperation::FarCall(FarJumpTarget::Memory {
                                    operand,
                                    offset_size: OperandSize::Dword,
                                }),
                                fetch.length,
                            ))
                        }
                        _ => Err(DecodeError::Invalid {
                            opcode,
                            length: fetch.length,
                        }),
                    };
                }
            }
            delegate(&mut *view, rip, context, prefixes, &removed[..removed_len])
        }
        0xa4..=0xa7 | 0xaa..=0xaf => {
            let size = if byte & 1 == 0 {
                OperandSize::Byte
            } else if prefixes.operand_override {
                OperandSize::Word
            } else {
                OperandSize::Dword
            };
            let kind = match byte {
                0xa4 | 0xa5 => StringKind::Movs,
                0xa6 | 0xa7 => StringKind::Cmps,
                0xaa | 0xab => StringKind::Stos,
                0xac | 0xad => StringKind::Lods,
                _ => StringKind::Scas,
            };
            let compares = matches!(kind, StringKind::Cmps | StringKind::Scas);
            let rep = match (prefixes.group1, compares) {
                (None, _) => RepKind::None,
                (Some(0xf3), false) => RepKind::Rep,
                (Some(0xf3), true) => RepKind::Repe,
                (Some(0xf2), true) => RepKind::Repne,
                _ => return Err(unsupported(opcode, after_opcode)),
            };
            // The ES destination cannot be overridden: a prefix is only meaningful on the source
            // (MOVS, LODS, CMPS) and is ignored by STOS and SCAS, which have none.
            let source = match (prefixes.segment, kind) {
                (Some(prefix), StringKind::Movs | StringKind::Lods | StringKind::Cmps) => {
                    match MemorySegment::compat32_override(prefix)
                        .and_then(|segment| Segment::of_operand(segment, AddressBase::None))
                    {
                        Some(segment) => segment,
                        None => return Err(unsupported(opcode, after_opcode)),
                    }
                }
                _ => Segment::Ds,
            };
            let operation = CompatOperation::String {
                kind,
                size,
                rep,
                source,
            };
            let mut instruction = compat(operation, after_opcode);
            instruction.operand_size = size;
            Ok(instruction)
        }
        0xd7 if plain => {
            let source = match prefixes.segment {
                None => Segment::Ds,
                Some(prefix) => match MemorySegment::compat32_override(prefix)
                    .and_then(|segment| Segment::of_operand(segment, AddressBase::None))
                {
                    Some(segment) => segment,
                    None => return Err(unsupported(opcode, after_opcode)),
                },
            };
            Ok(compat(CompatOperation::Xlat { source }, after_opcode))
        }
        // The 32-bit forms that stay with the shared decoder after the checks below.
        0x0f => {
            let second = view.fetch(rip.wrapping_add(u64::from(after_opcode)), context)?;
            let escape = Opcode {
                map: OpcodeMap::Escape0f,
                byte: second,
            };
            if matches!(second, 0x80..=0x8f) {
                if !plain {
                    return Err(unsupported(escape, after_opcode + 1));
                }
                let mut fetch = own(&mut *view, rip, after_opcode, context);
                fetch.length += 1;
                let displacement = fetch.immediate(OperandSize::Dword)? as u32 as i32;
                let mut instruction = compat(
                    CompatOperation::Branch {
                        condition: ConditionCode::from_encoding(second & 15)
                            .expect("four-bit condition"),
                        displacement,
                    },
                    fetch.length,
                );
                instruction.opcode = escape;
                return Ok(instruction);
            }
            // XGETBV and RDTSCP are `0F 01 D0` and `0F 01 F9`; only the `0F 01` group needs its
            // third byte to be refused or not.
            if escape_unmodeled(second)
                && (second != 0x01
                    || !matches!(
                        view.fetch(rip.wrapping_add(u64::from(after_opcode) + 1), context)?,
                        0xd0 | 0xf9
                    ))
            {
                return Err(unsupported(escape, after_opcode + 1));
            }
            delegate(&mut *view, rip, context, prefixes, &removed[..removed_len])
        }
        // The x87 environment images (FLDENV, FNSTENV, FRSTOR, FNSAVE) differ by mode (the 16-bit
        // formats and the real-mode layouts); with a 32-bit operand size, which is the only one
        // decoded here (`66` is refused by the x87 decoder), the layout of protected mode is the
        // 28-byte and 108-byte image of 64-bit mode (SDM Vol. 1 §8.1.10, Figures 8-9 and 8-10),
        // so the shared decoder and executor take them like every other x87 form.
        byte if primary_unmodeled(byte) => Err(unsupported(opcode, after_opcode)),
        // The stack and branch opcodes above with a prefix they do not take.
        0x50..=0x5f
        | 0x60
        | 0x61
        | 0x68
        | 0x6a
        | 0x8f
        | 0x9c
        | 0x9d
        | 0xc2
        | 0xc3
        | 0xc8
        | 0xc9
        | 0xe0..=0xe3
        | 0xe8
        | 0xe9
        | 0xea
        | 0xeb
        | 0x70..=0x7f => Err(unsupported(opcode, after_opcode)),
        _ => delegate(&mut *view, rip, context, prefixes, &removed[..removed_len]),
    }
}

/// The shared decoder reads the instruction (with the segment-override byte removed from the
/// stream); its operation takes the segment, and the forms that are 64-bit operations are refused.
fn delegate(
    view: &mut CodeView<'_>,
    rip: u64,
    context: AccessContext,
    prefixes: Prefixes,
    removed: &[u64],
) -> Result<Instruction, DecodeError> {
    view.skipped[..removed.len()].copy_from_slice(removed);
    view.skipped_len = removed.len();
    let removed = removed.len() as u8;
    let decoded = crate::long_decode::decode_general(view, rip, context);
    let Ok(mut instruction) = decoded else {
        // An architectural fault or refusal of the form without the removed bytes is that of the
        // instruction; the length of a refusal counts them again.
        return decoded.map_err(|error| match error {
            DecodeError::Unsupported { opcode, length } => DecodeError::Unsupported {
                opcode,
                length: length.saturating_add(removed),
            },
            DecodeError::Invalid { opcode, length } => DecodeError::Invalid {
                opcode,
                length: length.saturating_add(removed),
            },
            other => other,
        });
    };
    if long64_only(&instruction.operation)
        || (instruction.prefixes.rex.is_some() && instruction.vex.is_none())
        || instruction.prefixes.segment.is_some()
    {
        return Err(unsupported(instruction.opcode, instruction.length));
    }
    if instruction.vex.is_some() && !vex_compat32_supported(&instruction.operation) {
        return Err(unsupported(instruction.opcode, instruction.length));
    }
    if let Some(prefix) = prefixes.segment {
        let Some(segment) = MemorySegment::compat32_override(prefix) else {
            return Err(unsupported(instruction.opcode, instruction.length));
        };
        // Every ModR/M memory operand of the operation gets the segment. An operation without one
        // (a register form, LEA, which computes an offset, the multi-byte NOP, which accesses
        // nothing) has no operand to select a segment for: the override is ignored, as on the
        // processor.
        let mut operation = instruction.operation;
        if operation.stamp_compat32_segment(segment) > 0 {
            if segment == MemorySegment::Compat32Cs {
                // The code segment is read as data when readable; a store through it is #GP(0)
                // (SDM Vol. 3 §5.3.1). A form whose use of its operand is not settled keeps its
                // refusal.
                match instruction.operation.modrm_access() {
                    Some(ModrmAccess::Read) => {}
                    Some(ModrmAccess::Write) => return Err(general_protection().into()),
                    None => return Err(unsupported(instruction.opcode, instruction.length)),
                }
            }
            instruction.operation = operation;
        }
        instruction.prefixes.segment = Some(prefix);
    }
    // The removed bytes are part of the instruction, which is at most 15 bytes long.
    if instruction.length + removed > 15 {
        return Err(general_protection().into());
    }
    instruction.length += removed;
    instruction.address_size = OperandSize::Dword;
    Ok(instruction)
}

/// VEX forms admitted for the observed compatibility-mode Windows boot path.
/// The shared decoder and executor own their semantics and memory access rules.
fn vex_compat32_supported(operation: &Operation) -> bool {
    matches!(
        operation,
        Operation::VexLogicPermute {
            kind: crate::long_decode::SseLogicPermuteKind::And
                | crate::long_decode::SseLogicPermuteKind::Andn
                | crate::long_decode::SseLogicPermuteKind::Or
                | crate::long_decode::SseLogicPermuteKind::Xor,
            ..
        } | Operation::VexSse2Int {
            kind: crate::sse2_int::Sse2IntKind::Pand
                | crate::sse2_int::Sse2IntKind::Pandn
                | crate::sse2_int::Sse2IntKind::Por
                | crate::sse2_int::Sse2IntKind::Pxor
                | crate::sse2_int::Sse2IntKind::Pcmpeqb
                | crate::sse2_int::Sse2IntKind::Pcmpeqw
                | crate::sse2_int::Sse2IntKind::Pcmpeqd
                | crate::sse2_int::Sse2IntKind::Pcmpgtb
                | crate::sse2_int::Sse2IntKind::Pcmpgtw
                | crate::sse2_int::Sse2IntKind::Pcmpgtd,
            ..
        } | Operation::VexCross {
            kind: crate::long_decode::VexCrossKind::Pmovmskb,
            ..
        } | Operation::VexZeroUpper { all: false }
    )
}

/// The operations whose semantics are those of 64-bit mode (a 64-bit stack, RIP-relative or
/// 64-bit transfers, RSI/RDI/RCX strings, 64-bit selector and system-call forms): none of them
/// is a compatibility-mode operation.
fn long64_only(operation: &Operation) -> bool {
    matches!(
        operation,
        Operation::StackRegister { .. }
            | Operation::PopFlags
            | Operation::PushFlags
            | Operation::Movs { .. }
            | Operation::RepMovs { .. }
            | Operation::Lods { .. }
            | Operation::Stos { .. }
            | Operation::Scas { .. }
            | Operation::Cmps { .. }
            | Operation::RepStos { .. }
            | Operation::RepLods { .. }
            | Operation::RepScas { .. }
            | Operation::RepneScas { .. }
            | Operation::RepneScasbAddr32
            | Operation::RepneScasWdqAddr32 { .. }
            | Operation::RepneCmpsbAddr32
            | Operation::RepneCmpsWdqAddr32 { .. }
            | Operation::RepCmps { .. }
            | Operation::PushImmediate { .. }
            | Operation::PushMemory { .. }
            | Operation::PushFsMem { .. }
            | Operation::PushGsMem { .. }
            | Operation::PopMemory { .. }
            | Operation::Loop { .. }
            | Operation::Loope { .. }
            | Operation::Loopne { .. }
            | Operation::Jrcxz { .. }
            | Operation::Branch { .. }
            | Operation::Jump { .. }
            | Operation::Call { .. }
            | Operation::Return { .. }
            | Operation::Leave
            | Operation::FarReturn
            | Operation::IretQ
            | Operation::IndirectJump { .. }
            | Operation::IndirectCall { .. }
            | Operation::Syscall
            | Operation::Sysret
            | Operation::Sysenter
            | Operation::Sysexit
            | Operation::Swapgs
            | Operation::MovToSreg { .. }
            | Operation::MovSregStore { .. }
            | Operation::StoreSystemSelector { .. }
            | Operation::LoadFsSelector
            | Operation::LoadGsSelector
            | Operation::LoadFsSelectorReg { .. }
            | Operation::LoadGsSelectorReg { .. }
            | Operation::LoadSegmentSelectorReg { .. }
            | Operation::LoadNullDsSelector
            | Operation::LoadNullEsSelector
            | Operation::LoadNullSsSelector
    ) || operation.is_narrow_profile_form()
}

/// The part of a step that belongs to compatibility mode, run by the shared step after its
/// privilege layer. `Ok(None)`: the shared step goes on with the instruction (a mode-independent
/// operation of an admitted state). `Ok(Some(_))`: the outcome of the step; an inadmissible state,
/// a segment the model does not hold and a form it does not model are `Unsupported` with nothing
/// changed. `allow_compat_target` is whether the caller continues in compatibility mode after a
/// far JMP (the `iretq_compatibility32` opt-in of the set).
pub(crate) fn pre_step(
    state: &mut LongModeState,
    memory: &mut impl GuestMemory,
    context: AccessContext,
    instruction: &Instruction,
    efer: Option<u64>,
    allow_compat_target: bool,
    rflags_defined: &mut u64,
) -> Result<Option<StepOutcome>, MemoryError> {
    let unsupported = StepOutcome::Unsupported {
        opcode: instruction.opcode.byte,
    };
    let efer = efer.unwrap_or(0);
    if !admitted(state, efer, context) {
        return Ok(Some(unsupported));
    }
    // The model has no data segment the instruction's own memory accesses cannot use: the
    // operands that carry a segment are checked as they are accessed.
    if !segments_held(state, segments_needed(instruction)) {
        return Ok(Some(unsupported));
    }
    // EIP is 32 bits wide: the end of an instruction at the top of the 4 GiB code segment leaves
    // EIP at 0.
    let next_rip = u64::from((state.rip as u32).wrapping_add(u32::from(instruction.length)));
    let outcome =
        match instruction.operation {
            Operation::Compat32(
                CompatOperation::FarCall(_) | CompatOperation::FarReturn { .. },
            ) if !far_transfer_admitted(state, context, Some(efer)) => Ok(unsupported),
            Operation::Compat32(CompatOperation::FarCall(target)) => report(far_call(
                state,
                memory,
                context,
                target,
                allow_compat_target,
                next_rip,
            ))
            .map(|outcome| match outcome {
                StepOutcome::Advanced => unsupported,
                other => other,
            }),
            Operation::Compat32(CompatOperation::FarReturn { adjust, iret }) => report(far_return(
                state,
                memory,
                context,
                adjust,
                iret,
                allow_compat_target,
            ))
            .map(|outcome| match outcome {
                StepOutcome::Advanced => unsupported,
                other => other,
            }),
            Operation::Compat32(operation) => {
                let outcome = report(execute(
                    state,
                    memory,
                    context,
                    operation,
                    next_rip,
                    rflags_defined,
                ));
                if matches!(outcome, Ok(StepOutcome::Advanced | StepOutcome::Branched)) {
                    *rflags_defined = operation.flag_effects().apply(*rflags_defined);
                }
                outcome
            }
            Operation::FarJump(target) => far_jump_step(
                state,
                memory,
                context,
                target,
                instruction.opcode.byte,
                Some(efer),
                allow_compat_target,
                next_rip,
            ),
            _ => return Ok(None),
        };
    outcome.map(Some)
}

/// The selector and offset of a far-transfer operand: immediate, or read from memory (the fault of
/// the operand comes first).
fn read_far_target(
    state: &LongModeState,
    memory: &mut impl GuestMemory,
    context: AccessContext,
    target: FarJumpTarget,
    next_rip: u64,
) -> Result<(u16, u64), MemoryError> {
    Ok(match target {
        FarJumpTarget::Direct { selector, offset } => (selector, u64::from(offset)),
        FarJumpTarget::Memory {
            operand,
            offset_size,
        } => {
            let width = offset_size.bytes();
            let linear = operand.access_range_address_48(state, next_rip, width + 2)?;
            alignment_check(state, context, linear, width)?;
            let offset = memory.read_integer(linear, context, offset_size)?;
            alignment_check(state, context, linear + width as u64, 2)?;
            let selector =
                memory.read_integer(linear + width as u64, context, OperandSize::Word)? as u16;
            (selector, offset)
        }
    })
}

/// A far CALL at CPL3 to a flat 32-bit code segment of the same privilege level (SDM Vol. 2A "CALL",
/// far call, same privilege): the operand, the descriptor checks of [`resolve_far_code`], then the
/// stack (#SS(0) when the eight bytes do not fit), then CS:EIP are pushed (CS in a dword, upper
/// half zero) and the Accessed bit, CS and EIP are committed. A call into a 64-bit code segment is
/// not modeled (`Advanced`, mapped to `Unsupported` by the caller).
fn far_call(
    state: &mut LongModeState,
    memory: &mut impl GuestMemory,
    context: AccessContext,
    target: FarJumpTarget,
    allow_compat_target: bool,
    next_rip: u64,
) -> Result<StepOutcome, MemoryError> {
    const NOT_MODELED: Result<StepOutcome, MemoryError> = Ok(StepOutcome::Advanced);
    let (selector, offset) = read_far_target(state, memory, context, target, next_rip)?;
    let Some(code) = resolve_far_code(
        state,
        memory,
        context,
        selector,
        offset,
        allow_compat_target,
    )?
    else {
        return NOT_MODELED;
    };
    if code.long {
        return NOT_MODELED;
    }
    let old_esp = reg(state, Register::Rsp);
    if old_esp < 8 {
        return Err(MemoryError::AddressOverflow {
            address: u64::from(old_esp),
            length: 8,
        });
    }
    let (esp, linear) = push_slot(state, old_esp, 8)?;
    alignment_check(state, context, linear, 4)?;
    write_dword(state, memory, context, linear, next_rip as u32)?;
    write_dword(
        state,
        memory,
        context,
        linear + 4,
        u32::from(state.cs_selector.unwrap_or(0x23)),
    )?;
    commit_far_code(state, memory, context, &code)?;
    set_reg(state, Register::Rsp, esp);
    Ok(StepOutcome::Branched)
}

/// A far RET (`CB`, `CA iw`) or IRETD (`CF`) at CPL3 back to a flat 32-bit code segment of the same
/// privilege level (SDM Vol. 2A "RET", "IRET/IRETD"): EIP, CS (and EFLAGS) come off the stack
/// (#SS(0) when they do not fit), the selector's RPL must be 3 (#GP(selector)), the descriptor
/// checks are those of [`resolve_far_code`], and the stack, flags, CS and EIP are committed after
/// every check. EFLAGS load as POPFD at CPL3; a set RF, VM, VIF or VIP in the image is not modeled
/// (`Advanced`, mapped to `Unsupported`), and so is a return into a 64-bit code segment.
fn far_return(
    state: &mut LongModeState,
    memory: &mut impl GuestMemory,
    context: AccessContext,
    adjust: u16,
    iret: bool,
    allow_compat_target: bool,
) -> Result<StepOutcome, MemoryError> {
    const NOT_MODELED: Result<StepOutcome, MemoryError> = Ok(StepOutcome::Advanced);
    // IRETD with NT = 1 is a task return (SDM Vol. 2A IRET, IA-32e mode: #GP(0)).
    if iret && state.rflags & NT != 0 {
        return Err(general_protection());
    }
    let esp = reg(state, Register::Rsp);
    let width = if iret { 12 } else { 8 };
    // The slots are checked as the stack segment sees them; a transfer that wraps ESP through 0 is
    // an address overflow (a stop of the model), not a stack fault.
    if u64::from(esp) + width as u64 > 1 << 32 {
        return Err(MemoryError::AddressOverflow {
            address: u64::from(esp),
            length: width,
        });
    }
    let linear = operand_range(state, Segment::Ss, esp, width)?;
    let offset = read_dword(state, memory, context, linear)?;
    let selector = read_dword(state, memory, context, linear + 4)? as u16;
    let image = if iret {
        u64::from(read_dword(state, memory, context, linear + 8)?)
    } else {
        0
    };
    if selector & 0xfffc != 0 && selector & 3 != 3 {
        return Err(selector_fault(13, selector));
    }
    if iret && image & (RF | VM | VIF | VIP) != 0 {
        return NOT_MODELED;
    }
    let Some(code) = resolve_far_code(
        state,
        memory,
        context,
        selector,
        u64::from(offset),
        allow_compat_target,
    )?
    else {
        return NOT_MODELED;
    };
    if code.long {
        return NOT_MODELED;
    }
    commit_far_code(state, memory, context, &code)?;
    if iret {
        let iopl = (state.rflags >> 12) & 3;
        let loaded =
            crate::POPFQ_INTEGER_FLAGS | TF | NT | AC | ID | if iopl == 3 { IF } else { 0 };
        state.rflags = ((state.rflags & !loaded) | (image & loaded)) & !RF;
    }
    set_reg(
        state,
        Register::Rsp,
        esp.wrapping_add(width as u32)
            .wrapping_add(u32::from(adjust)),
    );
    Ok(StepOutcome::Branched)
}

/// Whether a far transfer of the step is at CPL3 in IA-32e mode on a CS with RPL 3.
fn far_transfer_admitted(state: &LongModeState, context: AccessContext, efer: Option<u64>) -> bool {
    context.privilege == PrivilegeLevel::Ring3
        && efer.unwrap_or(0) & EFER_LMA != 0
        && state.cs_selector.is_some_and(|selector| selector & 3 == 3)
}

/// TURBO_GEEKBENCH T10: a far CALL/RET/IRETD of the turbo helper — the `pre_step` far arms
/// themselves (`far_call`/`far_return` under `far_transfer_admitted`). A not-modeled transfer
/// (`Advanced` from the far bodies) is `Unsupported`; an architectural fault is the fault
/// outcome; the caller (the helper) leaves before the instruction on any non-`Branched`
/// outcome so the general step answers identically.
pub fn turbo_far_step(
    state: &mut LongModeState,
    memory: &mut impl GuestMemory,
    context: AccessContext,
    instruction: &Instruction,
    next_rip: u64,
    efer: u64,
    allow_compat_target: bool,
) -> Result<StepOutcome, MemoryError> {
    let unsupported = StepOutcome::Unsupported {
        opcode: instruction.opcode.byte,
    };
    let outcome = match instruction.operation {
        Operation::Compat32(CompatOperation::FarCall(target))
            if far_transfer_admitted(state, context, Some(efer)) =>
        {
            far_call(
                state,
                memory,
                context,
                target,
                allow_compat_target,
                next_rip,
            )
        }
        Operation::Compat32(CompatOperation::FarReturn { adjust, iret })
            if far_transfer_admitted(state, context, Some(efer)) =>
        {
            far_return(state, memory, context, adjust, iret, allow_compat_target)
        }
        _ => return Ok(unsupported),
    };
    match outcome {
        Ok(StepOutcome::Advanced) => Ok(unsupported),
        Ok(other) => Ok(other),
        Err(MemoryError::Architectural(fault)) => Ok(StepOutcome::Fault(fault)),
        Err(error) => Err(error),
    }
}

/// A far JMP (`FarJump`) of the step, in either mode: an architectural fault or a model refusal is
/// an outcome, a committed jump is `Branched` (the caller stops the run so that the machine
/// re-evaluates the instruction mode of the new code segment).
pub(crate) fn far_jump_step(
    state: &mut LongModeState,
    memory: &mut impl GuestMemory,
    context: AccessContext,
    target: FarJumpTarget,
    opcode: u8,
    efer: Option<u64>,
    allow_compat_target: bool,
    next_rip: u64,
) -> Result<StepOutcome, MemoryError> {
    let unsupported = StepOutcome::Unsupported { opcode };
    if context.privilege != PrivilegeLevel::Ring3
        || efer.unwrap_or(0) & EFER_LMA == 0
        || state.cs_selector.is_none_or(|selector| selector & 3 != 3)
    {
        return Ok(unsupported);
    }
    let outcome = report(far_jump(
        state,
        memory,
        context,
        target,
        allow_compat_target,
        next_rip,
    ))?;
    Ok(match outcome {
        StepOutcome::Advanced => unsupported,
        other => other,
    })
}

/// An architectural fault is an outcome of the step; a model error is an error.
fn report(result: Result<StepOutcome, MemoryError>) -> Result<StepOutcome, MemoryError> {
    match result {
        Err(MemoryError::Architectural(fault)) => Ok(StepOutcome::Fault(fault)),
        other => other,
    }
}

fn reg(state: &LongModeState, register: Register) -> u32 {
    state.gpr[register as usize] as u32
}

/// A 32-bit register write: the upper half of the 64-bit register becomes zero.
fn set_reg(state: &mut LongModeState, register: Register, value: u32) {
    state.gpr[register as usize] = u64::from(value);
}

fn read_dword(
    state: &LongModeState,
    memory: &mut impl GuestMemory,
    context: AccessContext,
    linear: u64,
) -> Result<u32, MemoryError> {
    alignment_check(state, context, linear, 4)?;
    Ok(memory.read_integer(linear, context, OperandSize::Dword)? as u32)
}

fn write_dword(
    state: &LongModeState,
    memory: &mut impl GuestMemory,
    context: AccessContext,
    linear: u64,
    value: u32,
) -> Result<(), MemoryError> {
    alignment_check(state, context, linear, 4)?;
    memory.write_integer(linear, context, OperandSize::Dword, u64::from(value))
}

/// The new ESP of a push of `length` bytes (modulo 2^32) and the linear address of the pushed
/// bytes; a push outside the stack segment limit is #SS(0).
fn push_slot(state: &LongModeState, esp: u32, length: u32) -> Result<(u32, u64), MemoryError> {
    let new = esp.wrapping_sub(length);
    Ok((
        new,
        operand_range(state, Segment::Ss, new, length as usize)?,
    ))
}

/// The target of a relative transfer: `tempEIP := EIP + SignExtend(rel)` in 32 bits (SDM Vol. 2,
/// JMP, CALL, Jcc, LOOP), so a target past either end of the 4 GiB space wraps. The flat code
/// segment has the limit 0xFFFFFFFF, so every 32-bit target passes the limit check.
fn relative_target(next: u64, displacement: i64) -> u64 {
    u64::from((next as u32).wrapping_add(displacement as u32))
}

fn jump(state: &mut LongModeState, target: u64) -> Result<StepOutcome, MemoryError> {
    state.rip = target;
    Ok(StepOutcome::Branched)
}

/// The next instruction follows at `next` (a 32-bit EIP, wrapped by `pre_step`).
fn advance(state: &mut LongModeState, next: u64) -> Result<StepOutcome, MemoryError> {
    state.rip = next;
    Ok(StepOutcome::Advanced)
}

/// The 32-bit value of a source operand (a register, or four bytes of memory).
fn operand_dword(
    state: &LongModeState,
    memory: &mut impl GuestMemory,
    context: AccessContext,
    operand: Operand,
    next: u64,
) -> Result<u32, MemoryError> {
    match operand {
        Operand::Register(view) => Ok(reg(state, view.register())),
        Operand::Memory(operand) => {
            let linear = operand.access_range_address_48(state, next, 4)?;
            read_dword(state, memory, context, linear)
        }
        Operand::Immediate(value) => Ok(value as u32),
    }
}

fn push_dword(
    state: &mut LongModeState,
    memory: &mut impl GuestMemory,
    context: AccessContext,
    value: u32,
) -> Result<(), MemoryError> {
    let (esp, linear) = push_slot(state, reg(state, Register::Rsp), 4)?;
    write_dword(state, memory, context, linear, value)?;
    set_reg(state, Register::Rsp, esp);
    Ok(())
}

fn execute(
    state: &mut LongModeState,
    memory: &mut impl GuestMemory,
    context: AccessContext,
    operation: CompatOperation,
    next: u64,
    rflags_defined: &mut u64,
) -> Result<StepOutcome, MemoryError> {
    let esp = reg(state, Register::Rsp);
    match operation {
        CompatOperation::PushRegister(register) => {
            // PUSH ESP pushes the value ESP had before the push.
            let value = reg(state, register);
            push_dword(state, memory, context, value)?;
            advance(state, next)
        }
        CompatOperation::PushImmediate(value) => {
            push_dword(state, memory, context, value)?;
            advance(state, next)
        }
        CompatOperation::PushMemory(source) => {
            let value = operand_dword(state, memory, context, Operand::Memory(source), next)?;
            push_dword(state, memory, context, value)?;
            advance(state, next)
        }
        CompatOperation::PopRegister(register) => {
            let linear = operand_range(state, Segment::Ss, esp, 4)?;
            let value = read_dword(state, memory, context, linear)?;
            // POP ESP leaves the popped value in ESP.
            set_reg(state, Register::Rsp, esp.wrapping_add(4));
            set_reg(state, register, value);
            advance(state, next)
        }
        CompatOperation::PopMemory(destination) => {
            let linear = operand_range(state, Segment::Ss, esp, 4)?;
            let value = read_dword(state, memory, context, linear)?;
            // An ESP-relative destination is addressed with the ESP after the pop (SDM, POP).
            set_reg(state, Register::Rsp, esp.wrapping_add(4));
            let written = destination
                .access_range_address_48(state, next, 4)
                .and_then(|linear| write_dword(state, memory, context, linear, value));
            if let Err(error) = written {
                set_reg(state, Register::Rsp, esp);
                return Err(error);
            }
            advance(state, next)
        }
        CompatOperation::Pushfd => {
            // The image has VM and RF clear (SDM Vol. 2B, PUSHF).
            let image = (state.rflags & 0x00fc_ffff) as u32;
            push_dword(state, memory, context, image)?;
            advance(state, next)
        }
        CompatOperation::Popfd => {
            let linear = operand_range(state, Segment::Ss, esp, 4)?;
            let image = u64::from(read_dword(state, memory, context, linear)?);
            // CPL3 (SDM Vol. 2B, POPF): the status flags, DF, TF, NT, AC and ID load from the
            // image; IF only when IOPL = 3; IOPL, VIP, VIF and VM never; RF is cleared. A TF the
            // image sets traps after the next instruction (the run loop delivers the `#DB`).
            let iopl = (state.rflags >> 12) & 3;
            let loaded =
                crate::POPFQ_INTEGER_FLAGS | TF | NT | AC | ID | if iopl == 3 { IF } else { 0 };
            state.rflags = ((state.rflags & !loaded) | (image & loaded)) & !RF;
            set_reg(state, Register::Rsp, esp.wrapping_add(4));
            advance(state, next)
        }
        CompatOperation::Pushfw => {
            // The 16-bit image: the low half of the flags with RF and VM (bits 16, 17) out of it.
            let image = (state.rflags & 0xffff) as u16;
            let new = esp.wrapping_sub(2);
            let linear = operand_range(state, Segment::Ss, new, 2)?;
            alignment_check(state, context, linear, 2)?;
            memory.write_integer(linear, context, OperandSize::Word, u64::from(image))?;
            set_reg(state, Register::Rsp, new);
            advance(state, next)
        }
        CompatOperation::Popfw => {
            let linear = operand_range(state, Segment::Ss, esp, 2)?;
            alignment_check(state, context, linear, 2)?;
            let image = memory.read_integer(linear, context, OperandSize::Word)?;
            // As POPFD at CPL3 on the low 16 bits: AC and ID are above them and keep their values.
            let iopl = (state.rflags >> 12) & 3;
            let loaded = crate::POPFQ_INTEGER_FLAGS | TF | NT | if iopl == 3 { IF } else { 0 };
            state.rflags = ((state.rflags & !loaded) | (image & loaded)) & !RF;
            set_reg(state, Register::Rsp, esp.wrapping_add(2));
            advance(state, next)
        }
        CompatOperation::Leave => {
            let ebp = reg(state, Register::Rbp);
            let linear = operand_range(state, Segment::Ss, ebp, 4)?;
            let value = read_dword(state, memory, context, linear)?;
            set_reg(state, Register::Rsp, ebp.wrapping_add(4));
            set_reg(state, Register::Rbp, value);
            advance(state, next)
        }
        CompatOperation::Enter { size } => {
            let ebp = reg(state, Register::Rbp);
            let (frame, linear) = push_slot(state, esp, 4)?;
            write_dword(state, memory, context, linear, ebp)?;
            // ESP - size must stay inside the stack segment.
            let new_esp = frame.wrapping_sub(u32::from(size));
            operand_start(state, Segment::Ss, new_esp).map_err(MemoryError::Architectural)?;
            set_reg(state, Register::Rbp, frame);
            set_reg(state, Register::Rsp, new_esp);
            advance(state, next)
        }
        CompatOperation::Pushad => {
            let (new_esp, linear) = push_slot(state, esp, 32)?;
            let order = [
                Register::Rax,
                Register::Rcx,
                Register::Rdx,
                Register::Rbx,
                Register::Rsp,
                Register::Rbp,
                Register::Rsi,
                Register::Rdi,
            ];
            for (index, register) in order.into_iter().enumerate() {
                // EAX is pushed first, at the highest address; ESP is its value before PUSHAD.
                let address = linear + 28 - 4 * index as u64;
                write_dword(state, memory, context, address, reg(state, register))?;
            }
            set_reg(state, Register::Rsp, new_esp);
            advance(state, next)
        }
        CompatOperation::Popad => {
            let linear = operand_range(state, Segment::Ss, esp, 32)?;
            let mut values = [0u32; 8];
            for (index, value) in values.iter_mut().enumerate() {
                *value = read_dword(state, memory, context, linear + 4 * index as u64)?;
            }
            // EDI, ESI, EBP, (ESP skipped), EBX, EDX, ECX, EAX.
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
                if register != Register::Rsp {
                    set_reg(state, register, values[index]);
                }
            }
            set_reg(state, Register::Rsp, esp.wrapping_add(32));
            advance(state, next)
        }
        CompatOperation::CallRelative(displacement) => {
            let target = relative_target(next, i64::from(displacement));
            push_dword(state, memory, context, next as u32)?;
            state.rip = target;
            Ok(StepOutcome::Branched)
        }
        CompatOperation::JumpRelative(displacement) => {
            jump(state, relative_target(next, i64::from(displacement)))
        }
        CompatOperation::Branch {
            condition,
            displacement,
        } => {
            if condition.evaluate(state.rflags) {
                jump(state, relative_target(next, i64::from(displacement)))
            } else {
                advance(state, next)
            }
        }
        CompatOperation::CallIndirect(operand) => {
            let target = u64::from(operand_dword(state, memory, context, operand, next)?);
            push_dword(state, memory, context, next as u32)?;
            state.rip = target;
            Ok(StepOutcome::Branched)
        }
        CompatOperation::JumpIndirect(operand) => {
            let target = operand_dword(state, memory, context, operand, next)?;
            jump(state, u64::from(target))
        }
        CompatOperation::Return { adjust } => {
            let linear = operand_range(state, Segment::Ss, esp, 4)?;
            let target = read_dword(state, memory, context, linear)?;
            set_reg(
                state,
                Register::Rsp,
                esp.wrapping_add(4).wrapping_add(u32::from(adjust)),
            );
            state.rip = u64::from(target);
            Ok(StepOutcome::Branched)
        }
        CompatOperation::Loop { kind, displacement } => {
            let ecx = reg(state, Register::Rcx).wrapping_sub(1);
            let zero = state.rflags & crate::ZF != 0;
            let taken = ecx != 0
                && match kind {
                    LoopKind::Loop => true,
                    LoopKind::Loope => zero,
                    LoopKind::Loopne => !zero,
                };
            let target = relative_target(next, i64::from(displacement));
            set_reg(state, Register::Rcx, ecx);
            if taken {
                jump(state, target)
            } else {
                advance(state, next)
            }
        }
        CompatOperation::Jecxz { displacement } => {
            if reg(state, Register::Rcx) == 0 {
                jump(state, relative_target(next, i64::from(displacement)))
            } else {
                advance(state, next)
            }
        }
        // Decided by `pre_step`, which holds the EFER and the opt-in.
        CompatOperation::FarCall(_) | CompatOperation::FarReturn { .. } => {
            unreachable!("far transfers are executed by `pre_step`")
        }
        CompatOperation::PortIo {
            opcode,
            immediate,
            width,
            repeated,
        } => {
            if repeated && reg(state, Register::Rcx) == 0 {
                return advance(state, next);
            }
            // At IOPL 3 the access is allowed and there is no port behind it; so for a TR the
            // state does not model and for a map that allows the port.
            let unsupported = Ok(StepOutcome::Unsupported { opcode });
            if (state.rflags >> 12) & 3 >= 3 {
                return unsupported;
            }
            let port = immediate.map_or(reg(state, Register::Rdx) as u16, u16::from);
            match crate::execute::io_permitted_by_tss(state, memory, context, port, width)? {
                Some(false) => Err(general_protection()),
                Some(true) | None => unsupported,
            }
        }
        CompatOperation::Xlat { source } => {
            let offset = reg(state, Register::Rbx).wrapping_add(reg(state, Register::Rax) & 0xff);
            let linear = operand_range(state, source, offset, 1)?;
            let value = memory.read_integer(linear, context, OperandSize::Byte)?;
            state.gpr[Register::Rax as usize] =
                (state.gpr[Register::Rax as usize] & !0xff) | (value & 0xff);
            advance(state, next)
        }
        CompatOperation::String {
            kind,
            size,
            rep,
            source,
        } => string(
            state,
            memory,
            context,
            kind,
            size,
            rep,
            source,
            next,
            rflags_defined,
        ),
    }
}

/// One string instruction, or up to `REP_ITERATION_WORK_LIMIT` iterations of its repeated form.
/// ESI, EDI and ECX are committed after every iteration, so a fault (or the work limit) leaves
/// the instruction restartable at the same EIP.
fn string(
    state: &mut LongModeState,
    memory: &mut impl GuestMemory,
    context: AccessContext,
    kind: StringKind,
    size: OperandSize,
    rep: RepKind,
    source: Segment,
    next: u64,
    rflags_defined: &mut u64,
) -> Result<StepOutcome, MemoryError> {
    let width = size.bytes();
    let step = if state.rflags & DF == 0 {
        width as u32
    } else {
        (width as u32).wrapping_neg()
    };
    let repeated = rep != RepKind::None;
    if repeated && reg(state, Register::Rcx) == 0 {
        return advance(state, next);
    }
    let accumulator = state.gpr[Register::Rax as usize] & size.mask();
    let mut iterations = 0u64;
    loop {
        let esi = reg(state, Register::Rsi);
        let edi = reg(state, Register::Rdi);
        let mut flags = None;
        match kind {
            StringKind::Movs => {
                let from = operand_range(state, source, esi, width)?;
                alignment_check(state, context, from, width)?;
                let value = memory.read_integer(from, context, size)?;
                let to = operand_range(state, Segment::Es, edi, width)?;
                alignment_check(state, context, to, width)?;
                memory.write_integer(to, context, size, value)?;
            }
            StringKind::Stos => {
                let to = operand_range(state, Segment::Es, edi, width)?;
                alignment_check(state, context, to, width)?;
                memory.write_integer(to, context, size, accumulator)?;
            }
            StringKind::Lods => {
                let from = operand_range(state, source, esi, width)?;
                alignment_check(state, context, from, width)?;
                let value = memory.read_integer(from, context, size)?;
                let rax = &mut state.gpr[Register::Rax as usize];
                *rax = match size {
                    OperandSize::Dword => value,
                    _ => (*rax & !size.mask()) | value,
                };
            }
            StringKind::Cmps => {
                let from = operand_range(state, source, esi, width)?;
                alignment_check(state, context, from, width)?;
                let left = memory.read_integer(from, context, size)?;
                let to = operand_range(state, Segment::Es, edi, width)?;
                alignment_check(state, context, to, width)?;
                let right = memory.read_integer(to, context, size)?;
                flags =
                    Some(arithmetic_result(size, ArithmeticKind::Cmp, left, right, state.rflags).1);
            }
            StringKind::Scas => {
                let from = operand_range(state, Segment::Es, edi, width)?;
                alignment_check(state, context, from, width)?;
                let right = memory.read_integer(from, context, size)?;
                flags = Some(
                    arithmetic_result(size, ArithmeticKind::Cmp, accumulator, right, state.rflags)
                        .1,
                );
            }
        }
        if let Some(flags) = flags {
            state.rflags = flags;
            // The flags of a completed iteration stay defined when a later one stops.
            *rflags_defined = CompatOperation::String {
                kind,
                size,
                rep,
                source,
            }
            .flag_effects()
            .apply(*rflags_defined);
        }
        if matches!(kind, StringKind::Movs | StringKind::Lods | StringKind::Cmps) {
            set_reg(state, Register::Rsi, esi.wrapping_add(step));
        }
        if !matches!(kind, StringKind::Lods) {
            set_reg(state, Register::Rdi, edi.wrapping_add(step));
        }
        if !repeated {
            return advance(state, next);
        }
        let ecx = reg(state, Register::Rcx).wrapping_sub(1);
        set_reg(state, Register::Rcx, ecx);
        let zero = state.rflags & crate::ZF != 0;
        let stop = ecx == 0
            || match rep {
                RepKind::Repe => !zero,
                RepKind::Repne => zero,
                _ => false,
            };
        if stop {
            return advance(state, next);
        }
        // TF: one iteration per trap (SDM Vol. 3 §17.3.1.4: the trap follows each iteration of a
        // repeated string instruction, with the address of the instruction itself while iterations
        // remain). The instruction retires with EIP unchanged; the run loop delivers the `#DB`.
        if state.rflags & TF != 0 {
            return Ok(StepOutcome::Branched);
        }
        iterations += 1;
        if iterations == REP_ITERATION_WORK_LIMIT {
            return Ok(StepOutcome::RepIterationBudgetExhausted);
        }
    }
}

/// The far JMP at CPL3 to a code segment of the GDT (SDM Vol. 2A "JMP", far jump in protected
/// mode and IA-32e mode). Checks, in the order of the pseudocode: the memory operand (a fault of
/// the operand first), a null selector (#GP(0)), the index against the GDT limit (#GP(selector)),
/// the type (a data segment is #GP(selector)), L = D = 1 (#GP(selector)), the privilege rules
/// (#GP(selector)), presence (#NP(selector)), the target against the limit or canonical form
/// (#GP(0)). The Accessed bit, CS and EIP/RIP are written last, after every check.
///
/// Not modeled (`Advanced` is returned for them, the caller maps it to `Unsupported`): a selector
/// in the LDT, a gate or TSS descriptor, a 16-bit code segment, a compatibility-mode code segment
/// that is not flat, one the caller does not continue in (`allow_compat_target`), and a conforming
/// segment of DPL below 3.
fn far_jump(
    state: &mut LongModeState,
    memory: &mut impl GuestMemory,
    context: AccessContext,
    target: FarJumpTarget,
    allow_compat_target: bool,
    next_rip: u64,
) -> Result<StepOutcome, MemoryError> {
    const NOT_MODELED: Result<StepOutcome, MemoryError> = Ok(StepOutcome::Advanced);
    let (selector, offset) = read_far_target(state, memory, context, target, next_rip)?;
    let Some(code) = resolve_far_code(
        state,
        memory,
        context,
        selector,
        offset,
        allow_compat_target,
    )?
    else {
        return NOT_MODELED;
    };
    commit_far_code(state, memory, context, &code)?;
    Ok(StepOutcome::Branched)
}

/// A code segment a far transfer at CPL3 has checked, ready to commit.
struct FarCode {
    selector: u16,
    offset: u64,
    descriptor_address: u64,
    descriptor: [u8; 8],
    long: bool,
}

/// The checks of a far transfer to a code segment of the GDT, shared by far JMP, far CALL, far
/// RET and IRETD at CPL3 (same privilege level), in the order of the pseudocode: a null selector
/// (#GP(0)), the index against the GDT limit (#GP(selector)), the type (a data segment is
/// #GP(selector)), L = D = 1 (#GP(selector)), the privilege rules (#GP(selector)), presence
/// (#NP(selector)), the target against the limit or canonical form (#GP(0)). `Ok(None)`: a form
/// the model does not hold (a selector in the LDT, a gate or TSS descriptor, a 16-bit code
/// segment, a compatibility-mode code segment that is not flat, one the caller does not continue
/// in, a conforming segment of DPL below 3). Nothing is written.
fn resolve_far_code(
    state: &LongModeState,
    memory: &mut impl GuestMemory,
    context: AccessContext,
    selector: u16,
    offset: u64,
    allow_compat_target: bool,
) -> Result<Option<FarCode>, MemoryError> {
    // The CPL is 3: a conforming segment passes `DPL > CPL` always, a nonconforming one needs DPL 3.
    if selector & 0xfffc == 0 {
        return Err(general_protection());
    }
    let (Some(gdtr), false) = (state.gdtr, selector & 4 != 0) else {
        return Ok(None);
    };
    let (address, bytes) = read_gdt_raw_descriptor(gdtr, memory, context, selector)?;
    let access = bytes[5];
    let flags = bytes[6] >> 4;
    if access & 0x10 == 0 {
        return Ok(None);
    }
    if access & 0x08 == 0 || flags & 0x6 == 0x6 {
        return Err(selector_fault(13, selector));
    }
    let conforming = access & 0x04 != 0;
    let dpl = (access >> 5) & 3;
    if !conforming && dpl != 3 {
        return Err(selector_fault(13, selector));
    }
    if access & 0x80 == 0 {
        return Err(selector_fault(11, selector));
    }
    // A conforming segment of DPL below 3 would leave a CS cache the CPL3 entry does not admit.
    if dpl != 3 {
        return Ok(None);
    }
    let long = flags & 0x2 != 0;
    let limit20 =
        u32::from(bytes[0]) | (u32::from(bytes[1]) << 8) | (u32::from(bytes[6] & 0x0f) << 16);
    let limit = if flags & 8 != 0 {
        (limit20 << 12) | 0xfff
    } else {
        limit20
    };
    let base = u32::from(bytes[2])
        | (u32::from(bytes[3]) << 8)
        | (u32::from(bytes[4]) << 16)
        | (u32::from(bytes[7]) << 24);
    if long {
        if !crate::long_decode::canonical(offset) {
            return Err(general_protection());
        }
    } else {
        // Only a flat 32-bit code segment is modeled, and only where the caller continues in
        // compatibility mode (without the opt-in the machine has no loop for it).
        if flags & 0x4 == 0 || base != 0 || limit != u32::MAX || !allow_compat_target {
            return Ok(None);
        }
        if offset > u64::from(limit) {
            return Err(general_protection());
        }
    }
    Ok(Some(FarCode {
        selector,
        offset,
        descriptor_address: address,
        descriptor: bytes,
        long,
    }))
}

/// The commit of a checked far transfer: the Accessed bit, then CS and EIP/RIP together.
fn commit_far_code(
    state: &mut LongModeState,
    memory: &mut impl GuestMemory,
    context: AccessContext,
    code: &FarCode,
) -> Result<(), MemoryError> {
    let bytes = code.descriptor;
    let (access, flags) = (bytes[5], bytes[6] >> 4);
    if access & 1 == 0 {
        let mut accessed = bytes;
        accessed[5] |= 1;
        memory.write_integer(
            code.descriptor_address,
            context.descriptor_table(),
            OperandSize::Qword,
            u64::from_le_bytes(accessed),
        )?;
    }
    let limit20 =
        u32::from(bytes[0]) | (u32::from(bytes[1]) << 8) | (u32::from(bytes[6] & 0x0f) << 16);
    let limit = if flags & 8 != 0 {
        (limit20 << 12) | 0xfff
    } else {
        limit20
    };
    let base = u32::from(bytes[2])
        | (u32::from(bytes[3]) << 8)
        | (u32::from(bytes[4]) << 16)
        | (u32::from(bytes[7]) << 24);
    state.cs_selector = Some((code.selector & 0xfffc) | 3);
    state.cs_cache = Some(crate::state::CodeSegmentDescriptorCache {
        base: if code.long { 0 } else { u64::from(base) },
        limit: if code.long { u32::MAX } else { limit },
        access: access | 1,
        flags,
    });
    state.rip = code.offset;
    Ok(())
}
