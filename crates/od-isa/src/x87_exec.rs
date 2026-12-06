//! x87 instruction level over the FPU state: "state + instruction form + loaded memory operand" gives
//! "new state + bytes to store + AX + EFLAGS bits" (Intel SDM Vol. 1 chapter 8, Vol. 2 per instruction).
//!
//! The module is a pure function ([`step`]). It has no guest memory, decoder, control registers or
//! instruction pointer: the caller reads the memory operand named by [`memory_operand`], passes the bytes
//! in, and after a successful step writes [`X87Step::store`] and commits [`X87Step::state`]. FIP, FDP, FOP
//! and the selectors are the caller's; only FNINIT clears them (through [`X87State::fninit`]; the
//! selectors are left to the caller, as in `state.rs`).
//!
//! The caller's duty: check [`pending`] **before** reading the memory operand (an operand page fault must
//! not overtake the pending #MF), then call [`step`], write [`X87Step::store`] first (a fault there
//! leaves the guest untouched) and only then commit the new state.
//!
//! Arithmetic comes from [`crate::x87_core`]; this module owns the register stack, the tag word, the
//! status word and the stack faults.
//!
//! # Refusals
//!
//! * [`X87Stop::PendingException`]: FSW.ES = 1 and the instruction waits (everything except FNINIT, FNCLEX,
//!   FNSTCW, FNSTSW m16/AX). The caller delivers #MF. Nothing else happens.
//! * [`X87Stop::Unsupported`]: precision control 01b (for forms that use the control word), a flag raised
//!   with its mask bit clear (this includes the stack fault IE with IM = 0), a missing or mis-sized memory
//!   operand, or an encoding that does not exist. The input state is never changed.
//!
//! # Condition codes
//!
//! C0, C2, C3 of arithmetic, load and store instructions are "undefined" in the SDM; they keep their old
//! values here. C1 is the round-up bit of the arithmetic (or 1 for a stack overflow, 0 otherwise).
//! FCOM/FUCOM/FTST/FXAM/FPREM set C3/C2/C0 as documented; FCOMI/FUCOMI leave C0/C2/C3 and clear C1.
//!
//! # Memory operand conversion
//!
//! A single/double memory operand of an arithmetic or compare instruction is converted exactly. A
//! signaling NaN stays signaling for the operation (so the NaN selection of SDM table 8-10 sees a
//! signaling NaN and raises IE itself); a denormal operand raises DE unless the operation raised IE,
//! ZE or produced a NaN, which is the rule of the core.
//!
//! # Stack faults
//!
//! Stack overflow (push into a non-empty register) sets IE and SF and C1 = 1, underflow (read of an empty
//! register) sets IE, SF and C1 = 0. With IM set the response is the "real indefinite" in the destination
//! (or the indefinite of the destination format for a store, or the integer indefinite for FIST), the
//! condition codes C3 C2 C0 = 111 for compares, and a pop still happens for the popping forms.

use crate::state::{X87State, X87Tag};
use crate::x87_core as fp;
use crate::x87_core::{
    Class, CompareKind, Constant, Control, Ext80, Flags, IntWidth, IntegerRounding, Outcome,
    Relation,
};
use crate::x87_transcend::{X87Trig, domain as tr};

const IE: u16 = 0x0001;
const ES: u16 = 0x0080;
const SF: u16 = 0x0040;
const C0: u16 = 0x0100;
const C1: u16 = 0x0200;
const C2: u16 = 0x0400;
const C3: u16 = 0x4000;
const BUSY: u16 = 0x8000;
const FLAG_BITS: u16 = 0x003f;

/// Reserved control-word bits read back cleared, with bit 6 set.
pub(crate) const fn normalize_control_word(word: u16) -> u16 {
    (word & !0xe0c0) | 0x0040
}

/// ES and B summarize sticky exception flags that remain unmasked.
pub(crate) fn recompute_exception_summary(state: &mut X87State) {
    let pending = state.status_word & FLAG_BITS & !(state.control_word & FLAG_BITS);
    if pending != 0 {
        state.status_word |= ES | BUSY;
    } else {
        state.status_word &= !(ES | BUSY);
    }
}

/// The size of a memory operand.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum X87Memory {
    M16Int,
    M32Int,
    M64Int,
    M32Fp,
    M64Fp,
    M80Fp,
    /// Control or status word.
    M16,
}

impl X87Memory {
    #[allow(clippy::len_without_is_empty)]
    pub const fn len(self) -> usize {
        match self {
            X87Memory::M16Int | X87Memory::M16 => 2,
            X87Memory::M32Int | X87Memory::M32Fp => 4,
            X87Memory::M64Int | X87Memory::M64Fp => 8,
            X87Memory::M80Fp => 10,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum X87Access {
    Read,
    Write,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum X87FloatSize {
    F32,
    F64,
    F80,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum X87IntSize {
    I16,
    I32,
    I64,
}

/// `Sub` is `destination - source` and `SubR` is `source - destination` (same for `Div`/`DivR`), where the
/// destination is ST(0) for the memory and `ST0, ST(i)` forms and ST(i) for the `ST(i), ST0` forms. This is
/// the Intel mnemonic meaning of SDM Vol. 2 (FSUB ST(i), ST0 = `DC E8+i`, FSUBR ST(i), ST0 = `DC E0+i`,
/// FSUBP = `DE E8+i`, FSUBRP = `DE E0+i`; FDIV ST(i), ST0 = `DC F8+i`, FDIVR = `DC F0+i`, FDIVP = `DE F8+i`,
/// FDIVRP = `DE F0+i`); AT&T assemblers swap the two for the `ST(i), ST0` register forms.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum X87ArithOp {
    Add,
    Mul,
    Sub,
    SubR,
    Div,
    DivR,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum X87ArithOperand {
    /// `ST0 = ST0 op m32`.
    MemF32,
    /// `ST0 = ST0 op m64`.
    MemF64,
    /// FIADD etc. with a 16-bit integer.
    MemI16,
    /// FIADD etc. with a 32-bit integer.
    MemI32,
    /// `ST0 = ST0 op ST(i)`.
    St0Sti(u8),
    /// `ST(i) = ST(i) op ST0`, followed by a pop for the `...P` forms.
    StiSt0 { index: u8, pop: bool },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum X87CompareOperand {
    MemF32,
    MemF64,
    MemI16,
    MemI32,
    Sti(u8),
}

/// The instruction forms of this module (the destination of the decoder). Aliases the decoder maps to
/// them: `D9 D8+i` and `DD D8+i` are FSTP ST(i), `DF D0+i` and `DF D8+i` are FSTP ST(i), `DD D0+i` is
/// FST ST(i), `DC D0+i` and `DE D0+i` are FCOM ST(i) / FCOMP ST(i) (`DC D0+i` = FCOM, `DC D8+i` = FCOMP,
/// `DE D0+i` = FCOMP), `DD C8+i` and `DF C8+i` are FXCH ST(i), `DF C0+i` is FFREEP ST(i) (undocumented in
/// the SDM but executed by every processor and emitted by real code).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum X87Form {
    /// FLD m32/m64/m80.
    FldMem(X87FloatSize),
    /// FLD ST(i).
    FldSt(u8),
    /// FST/FSTP m32/m64 and FSTP m80 (`pop` must be set for `F80`: there is no FST m80).
    FstMem {
        size: X87FloatSize,
        pop: bool,
    },
    /// FST/FSTP ST(i).
    FstSt {
        index: u8,
        pop: bool,
    },
    Fild(X87IntSize),
    /// FIST/FISTP (`pop` must be set for `I64`: there is no FIST m64).
    Fist {
        size: X87IntSize,
        pop: bool,
    },
    Fisttp(X87IntSize),
    /// FLD1, FLDL2T, FLDL2E, FLDPI, FLDLG2, FLDLN2, FLDZ.
    Const(Constant),
    Arith {
        op: X87ArithOp,
        operand: X87ArithOperand,
    },
    /// FCOM/FCOMP/FCOMPP/FUCOM/FUCOMP/FUCOMPP and FICOM/FICOMP. FCOMPP and FUCOMPP are `Sti(1)` with `pops = 2`.
    Compare {
        operand: X87CompareOperand,
        unordered: bool,
        pops: u8,
    },
    Ftst,
    Fxam,
    /// FCOMI/FUCOMI/FCOMIP/FUCOMIP ST(i).
    Fcomi {
        index: u8,
        unordered: bool,
        pop: bool,
    },
    /// FCMOVcc ST0, ST(i); the caller evaluates the condition on EFLAGS.
    Fcmov {
        index: u8,
        condition: bool,
    },
    Fchs,
    Fabs,
    Fsqrt,
    Frndint,
    Fxtract,
    Fscale,
    Fprem,
    Fprem1,
    /// FSIN, FCOS, F2XM1: ST(0) in, ST(0) out.
    Fsin,
    Fcos,
    F2xm1,
    /// FSINCOS: ST(0) = sine in place, the cosine is pushed. FPTAN: ST(0) = tangent in place, 1.0 is
    /// pushed.
    Fsincos,
    Fptan,
    /// FYL2X, FYL2XP1, FPATAN: ST(1) = result, then pop.
    Fyl2x,
    Fyl2xp1,
    Fpatan,
    Fxch(u8),
    Fnop,
    Fincstp,
    Fdecstp,
    Ffree(u8),
    /// FFREEP ST(i): FFREE followed by a pop.
    Ffreep(u8),
    Fninit,
    Fnclex,
    /// FENI (`DB E0`), FDISI (`DB E1`) and FSETPM (`DB E4`): no-operation instructions on a 387 and later,
    /// without a pending-exception check and without effect on any register, flag or pointer (SDM Vol. 1
    /// §8.1.9: only the instructions listed there update FIP and FDP; Vol. 2 does not document these three).
    Fnop387,
    /// FLDCW m16.
    Fldcw,
    /// FNSTCW m16.
    Fnstcw,
    /// FNSTSW m16.
    FnstswMem,
    /// FNSTSW AX.
    FnstswAx,
}

impl X87Form {
    /// Instructions without the "N" prefix check for a pending exception first.
    pub const fn waits(&self) -> bool {
        !matches!(
            self,
            X87Form::Fninit
                | X87Form::Fnclex
                | X87Form::Fnop387
                | X87Form::Fnstcw
                | X87Form::FnstswMem
                | X87Form::FnstswAx
        )
    }
}

/// Bytes the caller writes to the memory operand.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct X87Store {
    bytes: [u8; 10],
    len: usize,
}

impl X87Store {
    fn new(source: &[u8]) -> Self {
        let mut bytes = [0u8; 10];
        bytes[..source.len()].copy_from_slice(source);
        Self {
            bytes,
            len: source.len(),
        }
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

/// The EFLAGS bits of FCOMI/FUCOMI(P); OF, SF and AF are cleared by the instruction.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct X87CompareFlags {
    pub zf: bool,
    pub pf: bool,
    pub cf: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct X87Step {
    pub state: X87State,
    pub store: Option<X87Store>,
    pub ax: Option<u16>,
    pub eflags: Option<X87CompareFlags>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum X87Stop {
    Unsupported(&'static str),
    PendingException,
}

/// The memory operand of a form (`None` for register-only forms).
pub fn memory_operand(form: &X87Form) -> Option<(X87Memory, X87Access)> {
    use X87Access::{Read, Write};
    let float = |size| match size {
        X87FloatSize::F32 => X87Memory::M32Fp,
        X87FloatSize::F64 => X87Memory::M64Fp,
        X87FloatSize::F80 => X87Memory::M80Fp,
    };
    let int = |size| match size {
        X87IntSize::I16 => X87Memory::M16Int,
        X87IntSize::I32 => X87Memory::M32Int,
        X87IntSize::I64 => X87Memory::M64Int,
    };
    match *form {
        X87Form::FldMem(size) => Some((float(size), Read)),
        X87Form::FstMem { size, .. } => Some((float(size), Write)),
        X87Form::Fild(size) => Some((int(size), Read)),
        X87Form::Fist { size, .. } | X87Form::Fisttp(size) => Some((int(size), Write)),
        X87Form::Arith { operand, .. } => match operand {
            X87ArithOperand::MemF32 => Some((X87Memory::M32Fp, Read)),
            X87ArithOperand::MemF64 => Some((X87Memory::M64Fp, Read)),
            X87ArithOperand::MemI16 => Some((X87Memory::M16Int, Read)),
            X87ArithOperand::MemI32 => Some((X87Memory::M32Int, Read)),
            _ => None,
        },
        X87Form::Compare { operand, .. } => match operand {
            X87CompareOperand::MemF32 => Some((X87Memory::M32Fp, Read)),
            X87CompareOperand::MemF64 => Some((X87Memory::M64Fp, Read)),
            X87CompareOperand::MemI16 => Some((X87Memory::M16Int, Read)),
            X87CompareOperand::MemI32 => Some((X87Memory::M32Int, Read)),
            X87CompareOperand::Sti(_) => None,
        },
        X87Form::Fldcw => Some((X87Memory::M16, Read)),
        X87Form::Fnstcw | X87Form::FnstswMem => Some((X87Memory::M16, Write)),
        _ => None,
    }
}

/// True when the instruction must stop with a pending-exception fault (#MF) before it does anything:
/// FSW.ES = 1 and the instruction waits. **The caller must check this before it reads the memory
/// operand** (a page fault of the operand must not overtake the #MF); [`step`] checks it again.
pub fn pending(state: &X87State, form: &X87Form) -> bool {
    form.waits() && state.status_word & ES != 0
}

/// Execute one instruction. The input state is not modified; on `Err` nothing of the guest changes.
pub fn step(state: &X87State, form: &X87Form, loaded: Option<&[u8]>) -> Result<X87Step, X87Stop> {
    if pending(state, form) {
        return Err(X87Stop::PendingException);
    }
    if let X87Form::Compare { operand, pops, .. } = *form {
        let possible = match operand {
            X87CompareOperand::Sti(1) => pops <= 2,
            X87CompareOperand::Sti(_) => pops <= 1,
            _ => pops <= 1,
        };
        if !possible {
            return Err(X87Stop::Unsupported("impossible compare form"));
        }
    }
    if let Some((memory, X87Access::Read)) = memory_operand(form) {
        match loaded {
            Some(bytes) if bytes.len() == memory.len() => {}
            _ => return Err(X87Stop::Unsupported("memory operand missing or mis-sized")),
        }
    }
    let mut machine = Machine {
        st: state.clone(),
        store: None,
        ax: None,
        eflags: None,
    };
    machine.run(form, loaded.unwrap_or(&[]))?;
    Ok(X87Step {
        state: machine.st,
        store: machine.store,
        ax: machine.ax,
        eflags: machine.eflags,
    })
}

type Res<T = ()> = Result<T, X87Stop>;

fn unmasked() -> X87Stop {
    X87Stop::Unsupported("unmasked x87 exception")
}

fn tag_of(value: Ext80) -> X87Tag {
    match value.tag() {
        fp::Tag::Valid => X87Tag::Valid,
        fp::Tag::Zero => X87Tag::Zero,
        fp::Tag::Special => X87Tag::Special,
    }
}

struct Machine {
    st: X87State,
    store: Option<X87Store>,
    ax: Option<u16>,
    eflags: Option<X87CompareFlags>,
}

impl Machine {
    // ---------------------------------------------------------------- register stack
    fn top(&self) -> u8 {
        self.st.top()
    }

    fn set_top(&mut self, top: u8) {
        self.st.status_word = (self.st.status_word & !0x3800) | (u16::from(top & 7) << 11);
    }

    fn phys(&self, index: u8) -> u8 {
        (self.top() + index) & 7
    }

    fn is_empty(&self, index: u8) -> bool {
        self.st.tag(self.phys(index)) == Some(X87Tag::Empty)
    }

    fn read(&self, index: u8) -> Ext80 {
        Ext80::from_bytes(self.st.registers[usize::from(self.phys(index))])
    }

    /// Write ST(index) and give it the tag of its contents.
    fn write(&mut self, index: u8, value: Ext80) {
        let phys = self.phys(index);
        self.st.registers[usize::from(phys)] = value.to_bytes();
        self.st.set_tag(phys, tag_of(value));
    }

    /// A push reserves the register below TOP; it must be empty (checked by the caller).
    fn push_slot_free(&self) -> bool {
        self.st.tag((self.top().wrapping_sub(1)) & 7) == Some(X87Tag::Empty)
    }

    fn push(&mut self, value: Ext80) {
        let top = self.top().wrapping_sub(1) & 7;
        self.set_top(top);
        self.write(0, value);
    }

    fn pop(&mut self) {
        let top = self.top();
        self.st.set_tag(top, X87Tag::Empty);
        self.set_top((top + 1) & 7);
    }

    // ---------------------------------------------------------------- status word
    fn set_c1(&mut self, on: bool) {
        self.st.status_word = (self.st.status_word & !C1) | if on { C1 } else { 0 };
    }

    /// Set C3, C2, C0 from a three-bit code `c3 c2 c0`; C1 is not touched.
    fn set_cc(&mut self, c3: bool, c2: bool, c0: bool) {
        let mut sw = self.st.status_word & !(C3 | C2 | C0);
        if c3 {
            sw |= C3;
        }
        if c2 {
            sw |= C2;
        }
        if c0 {
            sw |= C0;
        }
        self.st.status_word = sw;
    }

    fn masks(&self) -> u16 {
        self.st.control_word & FLAG_BITS
    }

    /// Record sticky flags; a flag with a clear mask bit refuses the instruction.
    fn raise(&mut self, flags: u16) -> Res {
        if flags & FLAG_BITS & !self.masks() != 0 {
            return Err(unmasked());
        }
        self.st.status_word |= flags & FLAG_BITS;
        Ok(())
    }

    /// IE | SF with C1 for overflow (1) or underflow (0). IM = 0 refuses.
    fn stack_fault(&mut self, overflow: bool) -> Res {
        self.raise(IE)?;
        self.st.status_word |= SF;
        self.set_c1(overflow);
        Ok(())
    }

    /// The control word for operations whose result does not depend on the precision control (everything
    /// but FADD/FSUB/FMUL/FDIV/FSQRT): the reserved PC = 01 is read as 11.
    fn control(&self) -> Res<Control> {
        let fcw = self.st.control_word;
        let fcw = if (fcw >> 8) & 3 == 1 {
            fcw | 0x0300
        } else {
            fcw
        };
        Control::from_fcw(fcw).map_err(|_| X87Stop::Unsupported("reserved precision control"))
    }

    /// The control word for the operations that round to the precision control; PC = 01 is not modelled.
    fn control_strict(&self) -> Res<Control> {
        Control::from_fcw(self.st.control_word)
            .map_err(|_| X87Stop::Unsupported("reserved precision control"))
    }

    /// Commit the result of a core call: sticky flags, C1.
    fn commit<T>(&mut self, outcome: Outcome<T>) -> Res<T> {
        self.commit_with_source(outcome, false, |_| false)
    }

    // ---------------------------------------------------------------- operand helpers
    fn check_index(index: u8) -> Res {
        if index < 8 {
            Ok(())
        } else {
            Err(X87Stop::Unsupported("register index out of range"))
        }
    }

    /// A single/double/integer memory operand as an extended value; `denormal` records a denormal
    /// floating-point source (DE is added after the operation). A signaling NaN source stays signaling.
    fn memory_value(size: MemSource, bytes: &[u8]) -> (Ext80, bool) {
        let all_masked = Control {
            precision: fp::Precision::Extended64,
            rounding: fp::Rounding::Nearest,
            masks: 0x3f,
        };
        let converted = match size {
            MemSource::F32 => {
                let mut b = [0u8; 4];
                b.copy_from_slice(bytes);
                fp::from_f32(u32::from_le_bytes(b), all_masked)
            }
            MemSource::F64 => {
                let mut b = [0u8; 8];
                b.copy_from_slice(bytes);
                fp::from_f64(u64::from_le_bytes(b), all_masked)
            }
            MemSource::I16 => {
                return (
                    fp::from_i16(i16::from_le_bytes([bytes[0], bytes[1]])),
                    false,
                );
            }
            MemSource::I32 => {
                let mut b = [0u8; 4];
                b.copy_from_slice(bytes);
                return (fp::from_i32(i32::from_le_bytes(b)), false);
            }
        };
        match converted {
            Outcome::Done(done) => {
                let mut value = done.value;
                if done.flags.contains(Flags::IE) {
                    value.significand &= !(1 << 62); // keep the NaN signaling
                }
                (value, done.flags.contains(Flags::DE))
            }
            Outcome::Unmasked(_) => (Ext80::indefinite(), false),
        }
    }

    // ---------------------------------------------------------------- dispatch
    fn run(&mut self, form: &X87Form, loaded: &[u8]) -> Res {
        match *form {
            X87Form::FldMem(size) => self.fld_mem(size, loaded),
            X87Form::FldSt(index) => {
                Self::check_index(index)?;
                self.fld_st(index)
            }
            X87Form::FstMem { size, pop } => self.fst_mem(size, pop),
            X87Form::FstSt { index, pop } => {
                Self::check_index(index)?;
                self.fst_st(index, pop)
            }
            X87Form::Fild(size) => self.fild(size, loaded),
            X87Form::Fist { size, pop } => {
                if size == X87IntSize::I64 && !pop {
                    return Err(X87Stop::Unsupported("there is no FIST m64"));
                }
                self.fist(size, IntegerRounding::Control, pop)
            }
            X87Form::Fisttp(size) => self.fist(size, IntegerRounding::Truncate, true),
            X87Form::Const(constant) => self.load_constant(constant),
            X87Form::Arith { op, operand } => self.arith(op, operand, loaded),
            X87Form::Compare {
                operand,
                unordered,
                pops,
            } => self.compare(operand, unordered, pops, loaded),
            X87Form::Ftst => self.ftst(),
            X87Form::Fxam => {
                let empty = self.is_empty(0);
                let value = self.read(0);
                let r = fp::xam(value, empty);
                self.set_cc(r.c3, r.c2, r.c0);
                self.set_c1(r.c1);
                Ok(())
            }
            X87Form::Fcomi {
                index,
                unordered,
                pop,
            } => {
                Self::check_index(index)?;
                self.fcomi(index, unordered, pop)
            }
            X87Form::Fcmov { index, condition } => {
                Self::check_index(index)?;
                self.fcmov(index, condition)
            }
            X87Form::Fchs => self.sign_op(true),
            X87Form::Fabs => self.sign_op(false),
            X87Form::Fsqrt => self.unary(true, fp::sqrt),
            X87Form::Frndint => self.unary(false, fp::round_to_integer),
            X87Form::Fxtract => self.fxtract(),
            X87Form::Fscale => self.binary_st1(fp::scale),
            X87Form::Fprem => self.prem(false),
            X87Form::Fprem1 => self.prem(true),
            X87Form::Fsin => self.trig_unary(tr::sin),
            X87Form::Fcos => self.trig_unary(tr::cos),
            X87Form::F2xm1 => self.f2xm1(),
            X87Form::Fsincos => self.trig_push(true),
            X87Form::Fptan => self.trig_push(false),
            X87Form::Fyl2x => self.binary_pop(tr::y_log2_x),
            X87Form::Fyl2xp1 => self.binary_pop(tr::y_log2_x_plus_1),
            X87Form::Fpatan => self.binary_pop(|st0, st1, ctl| tr::atan2(st1, st0, ctl)),
            X87Form::Fxch(index) => {
                Self::check_index(index)?;
                self.fxch(index)
            }
            X87Form::Fnop | X87Form::Fnop387 => Ok(()),
            X87Form::Fincstp => {
                let top = (self.top() + 1) & 7;
                self.set_top(top);
                self.set_c1(false);
                Ok(())
            }
            X87Form::Fdecstp => {
                let top = self.top().wrapping_sub(1) & 7;
                self.set_top(top);
                self.set_c1(false);
                Ok(())
            }
            X87Form::Ffree(index) => {
                Self::check_index(index)?;
                let phys = self.phys(index);
                self.st.set_tag(phys, X87Tag::Empty);
                Ok(())
            }
            X87Form::Ffreep(index) => {
                Self::check_index(index)?;
                let phys = self.phys(index);
                self.st.set_tag(phys, X87Tag::Empty);
                let top = (self.top() + 1) & 7;
                self.set_top(top);
                Ok(())
            }
            X87Form::Fninit => {
                self.st.fninit();
                Ok(())
            }
            X87Form::Fnclex => {
                // Clears IE..PE, SF, ES and B; TOP and C0-C3 stay.
                self.st.status_word &= !(FLAG_BITS | SF | ES | BUSY);
                Ok(())
            }
            X87Form::Fldcw => {
                // Reserved bits read back as Bochs and Rosetta 2 do: 15:13 and 7 clear, 6 set.
                self.st.control_word =
                    normalize_control_word(u16::from_le_bytes([loaded[0], loaded[1]]));
                recompute_exception_summary(&mut self.st);
                Ok(())
            }
            X87Form::Fnstcw => {
                self.store = Some(X87Store::new(&self.st.control_word.to_le_bytes()));
                Ok(())
            }
            X87Form::FnstswMem => {
                self.store = Some(X87Store::new(&self.st.status_word.to_le_bytes()));
                Ok(())
            }
            X87Form::FnstswAx => {
                self.ax = Some(self.st.status_word);
                Ok(())
            }
        }
    }

    // ---------------------------------------------------------------- loads and stores
    /// Push with the masked overflow response; `value` is computed lazily by the caller only if no fault.
    fn push_or_overflow(&mut self, value: Ext80) -> Res {
        if !self.push_slot_free() {
            self.stack_fault(true)?;
            self.push(Ext80::indefinite());
            return Ok(());
        }
        self.set_c1(false);
        self.push(value);
        Ok(())
    }

    fn fld_mem(&mut self, size: X87FloatSize, loaded: &[u8]) -> Res {
        match size {
            X87FloatSize::F80 => {
                let mut b = [0u8; 10];
                b.copy_from_slice(loaded);
                self.push_or_overflow(Ext80::from_bytes(b))
            }
            _ => {
                let ctl = self.control()?;
                if !self.push_slot_free() {
                    self.stack_fault(true)?;
                    self.push(Ext80::indefinite());
                    return Ok(());
                }
                let outcome = if size == X87FloatSize::F32 {
                    let mut b = [0u8; 4];
                    b.copy_from_slice(loaded);
                    fp::from_f32(u32::from_le_bytes(b), ctl)
                } else {
                    let mut b = [0u8; 8];
                    b.copy_from_slice(loaded);
                    fp::from_f64(u64::from_le_bytes(b), ctl)
                };
                let value = self.commit(outcome)?;
                self.push(value);
                Ok(())
            }
        }
    }

    fn fld_st(&mut self, index: u8) -> Res {
        // A full destination slot is an overflow (C1 = 1) even when the source is empty too (Rosetta 2).
        if self.is_empty(index) && self.push_slot_free() {
            self.stack_fault(false)?;
            self.push(Ext80::indefinite());
            return Ok(());
        }
        let value = self.read(index);
        self.push_or_overflow(value)
    }

    /// FST/FSTP m32/m64/m80; an empty ST(0) stores the indefinite of the destination format.
    fn fst_mem(&mut self, size: X87FloatSize, pop: bool) -> Res {
        if size == X87FloatSize::F80 && !pop {
            return Err(X87Stop::Unsupported("there is no FST m80"));
        }
        let store = if self.is_empty(0) {
            self.stack_fault(false)?;
            match size {
                X87FloatSize::F32 => X87Store::new(&0xFFC0_0000u32.to_le_bytes()),
                X87FloatSize::F64 => X87Store::new(&0xFFF8_0000_0000_0000u64.to_le_bytes()),
                X87FloatSize::F80 => X87Store::new(&Ext80::indefinite().to_bytes()),
            }
        } else {
            let value = self.read(0);
            let ctl = self.control()?;
            match size {
                X87FloatSize::F80 => {
                    self.set_c1(false);
                    X87Store::new(&value.to_bytes())
                }
                X87FloatSize::F32 => {
                    X87Store::new(&self.commit(fp::to_f32(value, ctl))?.to_le_bytes())
                }
                X87FloatSize::F64 => {
                    X87Store::new(&self.commit(fp::to_f64(value, ctl))?.to_le_bytes())
                }
            }
        };
        self.store = Some(store);
        if pop {
            self.pop();
        }
        Ok(())
    }

    fn fst_st(&mut self, index: u8, pop: bool) -> Res {
        if self.is_empty(0) {
            self.stack_fault(false)?;
            self.write(index, Ext80::indefinite());
        } else {
            let value = self.read(0);
            self.set_c1(false);
            self.write(index, value);
        }
        if pop {
            self.pop();
        }
        Ok(())
    }

    fn fild(&mut self, size: X87IntSize, loaded: &[u8]) -> Res {
        let value = match size {
            X87IntSize::I16 => fp::from_i16(i16::from_le_bytes([loaded[0], loaded[1]])),
            X87IntSize::I32 => {
                let mut b = [0u8; 4];
                b.copy_from_slice(loaded);
                fp::from_i32(i32::from_le_bytes(b))
            }
            X87IntSize::I64 => {
                let mut b = [0u8; 8];
                b.copy_from_slice(loaded);
                fp::from_i64(i64::from_le_bytes(b))
            }
        };
        self.push_or_overflow(value)
    }

    fn fist(&mut self, size: X87IntSize, mode: IntegerRounding, pop: bool) -> Res {
        let (width, len) = match size {
            X87IntSize::I16 => (IntWidth::W16, 2),
            X87IntSize::I32 => (IntWidth::W32, 4),
            X87IntSize::I64 => (IntWidth::W64, 8),
        };
        let integer = if self.is_empty(0) {
            self.stack_fault(false)?;
            i64::MIN >> (64 - 8 * len)
        } else {
            let ctl = self.control()?;
            let source = self.read(0);
            self.commit(fp::to_integer(source, width, mode, ctl))?
        };
        self.store = Some(X87Store::new(&integer.to_le_bytes()[..len]));
        if pop {
            self.pop();
        }
        Ok(())
    }

    fn load_constant(&mut self, constant: Constant) -> Res {
        let value = fp::load_constant(constant, self.control()?.rounding);
        self.push_or_overflow(value)
    }

    // ---------------------------------------------------------------- arithmetic
    /// Commit a core result. A denormal memory source (converted exactly, so the core cannot see it)
    /// adds DE unless the operation raised IE or ZE or produced a NaN.
    fn commit_with_source<T>(
        &mut self,
        outcome: Outcome<T>,
        denormal_source: bool,
        is_nan: impl Fn(&T) -> bool,
    ) -> Res<T> {
        match outcome {
            Outcome::Unmasked(_) => Err(unmasked()),
            Outcome::Done(done) => {
                let mut flags = u16::from(done.flags.bits());
                if denormal_source && flags & (IE | ZE) == 0 && !is_nan(&done.value) {
                    flags |= DE;
                }
                self.raise(flags)?;
                self.set_c1(done.c1);
                Ok(done.value)
            }
        }
    }

    fn arithmetic(
        op: X87ArithOp,
        destination: Ext80,
        source: Ext80,
        ctl: Control,
    ) -> Outcome<Ext80> {
        match op {
            X87ArithOp::Add => fp::add(destination, source, ctl),
            X87ArithOp::Mul => fp::mul(destination, source, ctl),
            X87ArithOp::Sub => fp::sub(destination, source, ctl),
            X87ArithOp::SubR => fp::sub(source, destination, ctl),
            X87ArithOp::Div => fp::div(destination, source, ctl),
            X87ArithOp::DivR => fp::div(source, destination, ctl),
        }
    }

    fn arith(&mut self, op: X87ArithOp, operand: X87ArithOperand, loaded: &[u8]) -> Res {
        let ctl = self.control_strict()?;
        let (destination, register_source, memory, pop) = match operand {
            X87ArithOperand::MemF32 => (0, None, Some(MemSource::F32), false),
            X87ArithOperand::MemF64 => (0, None, Some(MemSource::F64), false),
            X87ArithOperand::MemI16 => (0, None, Some(MemSource::I16), false),
            X87ArithOperand::MemI32 => (0, None, Some(MemSource::I32), false),
            X87ArithOperand::St0Sti(i) => (0, Some(i), None, false),
            X87ArithOperand::StiSt0 { index, pop } => (index, Some(0), None, pop),
        };
        for index in [destination, register_source.unwrap_or(0)] {
            Self::check_index(index)?;
        }
        if self.is_empty(0)
            || self.is_empty(destination)
            || register_source.is_some_and(|i| self.is_empty(i))
        {
            self.stack_fault(false)?;
            self.write(destination, Ext80::indefinite());
            if pop {
                self.pop();
            }
            return Ok(());
        }
        let (source, denormal) = match (memory, register_source) {
            (Some(kind), _) => Self::memory_value(kind, loaded),
            (None, Some(i)) => (self.read(i), false),
            (None, None) => (Ext80::indefinite(), false),
        };
        let outcome = Self::arithmetic(op, self.read(destination), source, ctl);
        let result = self.commit_with_source(outcome, denormal, |v| is_nan(*v))?;
        self.write(destination, result);
        if pop {
            self.pop();
        }
        Ok(())
    }

    /// FSQRT and FRNDINT: ST(0) in, ST(0) out; an empty ST(0) is replaced by the indefinite.
    fn unary(&mut self, strict: bool, operation: impl Fn(Ext80, Control) -> Outcome<Ext80>) -> Res {
        let ctl = if strict {
            self.control_strict()?
        } else {
            self.control()?
        };
        if self.is_empty(0) {
            self.stack_fault(false)?;
            self.write(0, Ext80::indefinite());
            return Ok(());
        }
        let outcome = operation(self.read(0), ctl);
        let result = self.commit(outcome)?;
        self.write(0, result);
        Ok(())
    }

    /// FSCALE: ST(0) from ST(0) and ST(1); both must be full.
    fn binary_st1(&mut self, operation: impl Fn(Ext80, Ext80, Control) -> Outcome<Ext80>) -> Res {
        let ctl = self.control()?;
        if self.is_empty(0) || self.is_empty(1) {
            self.stack_fault(false)?;
            self.write(0, Ext80::indefinite());
            return Ok(());
        }
        let outcome = operation(self.read(0), self.read(1), ctl);
        let result = self.commit(outcome)?;
        self.write(0, result);
        Ok(())
    }

    fn prem(&mut self, nearest: bool) -> Res {
        let ctl = self.control()?;
        if self.is_empty(0) || self.is_empty(1) {
            self.stack_fault(false)?;
            self.write(0, Ext80::indefinite());
            self.set_cc(false, false, false);
            return Ok(());
        }
        let (a, b) = (self.read(0), self.read(1));
        let outcome = if nearest {
            fp::prem1(a, b, ctl)
        } else {
            fp::prem(a, b, ctl)
        };
        let c1_before = self.st.status_word & C1 != 0;
        let r = self.commit(outcome)?;
        self.write(0, r.value);
        let q = r.quotient_low;
        if r.incomplete {
            // C0, C1 and C3 are undefined for an incomplete step and stay as they were.
            self.set_c1(c1_before);
            self.set_cc_partial(true);
        } else {
            self.set_cc(q & 2 != 0, false, q & 4 != 0);
            self.set_c1(q & 1 != 0);
        }
        Ok(())
    }

    /// An incomplete FPREM sets C2 and leaves C0, C1, C3 (undefined) alone.
    fn set_cc_partial(&mut self, c2: bool) {
        self.st.status_word = (self.st.status_word & !C2) | if c2 { C2 } else { 0 };
    }

    fn fxtract(&mut self) -> Res {
        let ctl = self.control()?;
        let full = !self.push_slot_free();
        if self.is_empty(0) || full {
            // Both results are the indefinite and the push happens in any case (Rosetta 2); a full
            // destination slot is an overflow (C1 = 1) even when ST(0) is empty as well.
            self.stack_fault(full)?;
            self.write(0, Ext80::indefinite());
            self.push(Ext80::indefinite());
            return Ok(());
        }
        let outcome = fp::extract(self.read(0), ctl);
        let (significand, exponent) = self.commit(outcome)?;
        self.write(0, exponent);
        self.push(significand);
        Ok(())
    }

    /// The refusal of a transcendental operand the SDM leaves undefined.
    fn undefined() -> X87Stop {
        X87Stop::Unsupported("x87 transcendental operand outside the defined domain")
    }

    /// FSIN, FCOS: ST(0) in, ST(0) out. C2 is the range flag of the reduction: 1 and the operand
    /// unchanged for `|x| >= 2^63`, else cleared. An empty ST(0) is the stack underflow response.
    fn trig_unary(
        &mut self,
        operation: impl Fn(Ext80, Control) -> Option<Outcome<X87Trig<Ext80>>>,
    ) -> Res {
        let ctl = self.control()?;
        if self.is_empty(0) {
            self.stack_fault(false)?;
            self.write(0, Ext80::indefinite());
            return Ok(());
        }
        let outcome = operation(self.read(0), ctl).ok_or_else(Self::undefined)?;
        match self.commit(outcome)? {
            X87Trig::OutOfRange => {
                self.set_c1(false);
                self.set_cc_partial(true);
            }
            X87Trig::Done(value) => {
                self.set_cc_partial(false);
                self.write(0, value);
            }
        }
        Ok(())
    }

    /// F2XM1: ST(0) in, ST(0) out; C0, C2 and C3 stay.
    fn f2xm1(&mut self) -> Res {
        let ctl = self.control()?;
        if self.is_empty(0) {
            self.stack_fault(false)?;
            self.write(0, Ext80::indefinite());
            return Ok(());
        }
        let outcome = tr::exp2m1(self.read(0), ctl).ok_or_else(Self::undefined)?;
        let value = self.commit(outcome)?;
        self.write(0, value);
        Ok(())
    }

    /// FSINCOS (`both`) and FPTAN: ST(0) is replaced and one value is pushed (the cosine, or 1.0).
    /// An empty ST(0) or a full register below TOP is the stack fault response of FXTRACT; for
    /// `|x| >= 2^63` nothing else changes (C2 = 1).
    fn trig_push(&mut self, both: bool) -> Res {
        let ctl = self.control()?;
        let full = !self.push_slot_free();
        if self.is_empty(0) || full {
            self.stack_fault(full)?;
            self.write(0, Ext80::indefinite());
            self.push(Ext80::indefinite());
            return Ok(());
        }
        let x = self.read(0);
        let (first, second) = if both {
            let outcome = tr::sincos(x, ctl).ok_or_else(Self::undefined)?;
            match self.commit(outcome)? {
                X87Trig::OutOfRange => return self.out_of_range(),
                X87Trig::Done((sine, cosine)) => (sine, cosine),
            }
        } else {
            let outcome = tr::tan(x, ctl).ok_or_else(Self::undefined)?;
            match self.commit(outcome)? {
                X87Trig::OutOfRange => return self.out_of_range(),
                X87Trig::Done(tangent) => (tangent, Ext80::ONE),
            }
        };
        self.set_cc_partial(false);
        self.write(0, first);
        self.push(second);
        Ok(())
    }

    fn out_of_range(&mut self) -> Res {
        self.set_c1(false);
        self.set_cc_partial(true);
        Ok(())
    }

    /// FYL2X, FYL2XP1, FPATAN: ST(1) = operation(ST(0), ST(1)), then pop; both registers must be full
    /// (otherwise the indefinite is stored in ST(1) and the pop still happens).
    fn binary_pop(
        &mut self,
        operation: impl Fn(Ext80, Ext80, Control) -> Option<Outcome<Ext80>>,
    ) -> Res {
        let ctl = self.control()?;
        if self.is_empty(0) || self.is_empty(1) {
            self.stack_fault(false)?;
            self.write(1, Ext80::indefinite());
            self.pop();
            return Ok(());
        }
        let outcome = operation(self.read(0), self.read(1), ctl).ok_or_else(Self::undefined)?;
        let value = self.commit(outcome)?;
        self.write(1, value);
        self.pop();
        Ok(())
    }

    fn fxch(&mut self, index: u8) -> Res {
        let (e0, ei) = (self.is_empty(0), self.is_empty(index));
        if e0 || ei {
            self.stack_fault(false)?;
            if e0 {
                self.write(0, Ext80::indefinite());
            }
            if ei {
                self.write(index, Ext80::indefinite());
            }
        } else {
            self.set_c1(false);
        }
        let (a, b) = (self.read(0), self.read(index));
        self.write(0, b);
        self.write(index, a);
        Ok(())
    }

    /// FCHS (flip) and FABS (clear): the sign bit of any encoding, no exceptions.
    fn sign_op(&mut self, flip: bool) -> Res {
        if self.is_empty(0) {
            self.stack_fault(false)?;
            self.write(0, Ext80::indefinite());
            return Ok(());
        }
        let value = self.read(0);
        self.set_c1(false);
        self.write(0, if flip { fp::chs(value) } else { fp::abs(value) });
        Ok(())
    }

    // ---------------------------------------------------------------- comparison
    fn set_relation(&mut self, relation: Relation) {
        let (c3, c2, c0) = match relation {
            Relation::Greater => (false, false, false),
            Relation::Less => (false, false, true),
            Relation::Equal => (true, false, false),
            Relation::Unordered => (true, true, true),
        };
        self.set_cc(c3, c2, c0);
    }

    fn pop_times(&mut self, count: u8) {
        for _ in 0..count {
            self.pop();
        }
    }

    fn compare(
        &mut self,
        operand: X87CompareOperand,
        unordered: bool,
        pops: u8,
        loaded: &[u8],
    ) -> Res {
        let ctl = self.control()?;
        let kind = if unordered {
            CompareKind::Unordered
        } else {
            CompareKind::Ordered
        };
        let source_index = match operand {
            X87CompareOperand::Sti(i) => {
                Self::check_index(i)?;
                Some(i)
            }
            _ => None,
        };
        if self.is_empty(0) || source_index.is_some_and(|i| self.is_empty(i)) {
            self.stack_fault(false)?;
            self.set_cc(true, true, true);
            self.pop_times(pops);
            return Ok(());
        }
        let (source, denormal) = match (operand, source_index) {
            (_, Some(i)) => (self.read(i), false),
            (X87CompareOperand::MemF32, _) => Self::memory_value(MemSource::F32, loaded),
            (X87CompareOperand::MemF64, _) => Self::memory_value(MemSource::F64, loaded),
            (X87CompareOperand::MemI16, _) => Self::memory_value(MemSource::I16, loaded),
            (_, _) => Self::memory_value(MemSource::I32, loaded),
        };
        let outcome = fp::compare(self.read(0), source, kind, ctl);
        let relation = self.commit_with_source(outcome, denormal, |r| *r == Relation::Unordered)?;
        self.set_relation(relation);
        self.set_c1(false);
        self.pop_times(pops);
        Ok(())
    }

    fn ftst(&mut self) -> Res {
        let ctl = self.control()?;
        if self.is_empty(0) {
            self.stack_fault(false)?;
            self.set_cc(true, true, true);
            return Ok(());
        }
        let outcome = fp::test_zero(self.read(0), ctl);
        let relation = self.commit(outcome)?;
        self.set_relation(relation);
        self.set_c1(false);
        Ok(())
    }

    fn fcomi(&mut self, index: u8, unordered: bool, pop: bool) -> Res {
        let ctl = self.control()?;
        let kind = if unordered {
            CompareKind::Unordered
        } else {
            CompareKind::Ordered
        };
        let relation = if self.is_empty(0) || self.is_empty(index) {
            self.stack_fault(false)?;
            Relation::Unordered
        } else {
            let outcome = fp::compare(self.read(0), self.read(index), kind, ctl);
            let relation = self.commit(outcome)?;
            self.set_c1(false);
            relation
        };
        self.eflags = Some(match relation {
            Relation::Greater => X87CompareFlags {
                zf: false,
                pf: false,
                cf: false,
            },
            Relation::Less => X87CompareFlags {
                zf: false,
                pf: false,
                cf: true,
            },
            Relation::Equal => X87CompareFlags {
                zf: true,
                pf: false,
                cf: false,
            },
            Relation::Unordered => X87CompareFlags {
                zf: true,
                pf: true,
                cf: true,
            },
        });
        if pop {
            self.pop();
        }
        Ok(())
    }

    fn fcmov(&mut self, index: u8, condition: bool) -> Res {
        // Only the source ST(i) is read: an empty ST(i) is a stack underflow whatever the condition says
        // (the indefinite goes to ST(0)), an empty ST(0) is simply overwritten by a taken move (Rosetta 2;
        // the SDM pseudo-code does not mention the check).
        if self.is_empty(index) {
            self.stack_fault(false)?;
            self.write(0, Ext80::indefinite());
            return Ok(());
        }
        self.set_c1(false);
        if condition {
            let value = self.read(index);
            self.write(0, value);
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum MemSource {
    F32,
    F64,
    I16,
    I32,
}

fn is_nan(value: Ext80) -> bool {
    matches!(value.class(), Class::QuietNan | Class::SignalingNan)
}

const DE: u16 = 0x0002;
const ZE: u16 = 0x0004;
