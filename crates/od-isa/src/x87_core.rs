//! Self-contained x87 arithmetic core: pure functions over the 80-bit extended format.
//!
//! Every function maps "operands + control word" to "result + exception flags + C1". There is no machine
//! state here (no register stack, no tag word, no guest memory): the caller loads operands, interprets
//! the answer and updates FSW/TOP/tags itself. Sources: Intel SDM Vol. 1 chapter 4.8-4.9 (IEEE 754
//! formats, rounding, denormals, overflow and underflow), chapter 8.1-8.5 (control word, exceptions and
//! their masked responses, table 8-10 "Rules for handling NaNs") and the instruction pages of Vol. 2.
//! The exact definitions (and every convention the SDM leaves open) are written down once in
//! `tests/data/x87_core_reference_gen.py`; `tests/data/x87_core_reference.txt` is its output.
//!
//! # Unmasked exceptions
//!
//! The core computes the flags an operation raises. When any raised flag has its mask bit clear the
//! function answers [`Outcome::Unmasked`] with all raised flags and **no value**: the caller must stop
//! (the model of unmasked responses - ES/B, deferred #MF, the biased exponent of OE/UE - does not exist
//! yet and is never approximated). SF (stack fault) is the caller's business.
//!
//! # Rounding in one place
//!
//! Addition, subtraction, multiplication, division, square root, FSCALE and the narrowing conversions all
//! end in [`round_wide`]: a non-zero magnitude `m * 2^e` (plus a sticky fraction) is normalised, rounded
//! to the precision `p` of a [`Format`] under the rounding control, and range-checked.
//!
//! * Tininess is detected after rounding: the value rounded to `p` bits with an unbounded exponent is
//!   still below the smallest normal number.
//! * A tiny result is rounded again on the grid of the smallest binade, `2^(emin - p + 1)`; a result
//!   that reaches `2^emin` that way is the smallest normal number. For PC = 64 this is the extended
//!   denormal grid `2^-16445`. For PC < 64 the grid stays that of the smallest *binade at precision p*
//!   (2^-16405 for PC = 24, 2^-16434 for PC = 53), i.e. the number of significant bits of a result never
//!   exceeds `p`; this is the natural extension of IEEE denormalisation to a reduced precision and is
//!   what Rosetta 2 does too. It is not confirmed on a physical processor (open question, see
//!   `docs/KNOWN_ISSUES.md` once phase 2 registers it).
//! * Masked underflow raises UE only for an inexact tiny result; with UM unmasked every tiny result
//!   raises UE (SDM 8.5.5), which makes the call [`Outcome::Unmasked`].
//! * Masked overflow raises OE and PE; the result is infinity or the largest finite number of the
//!   *current precision* (all `p` significand bits set, exponent 0x7FFE) depending on RC (Vol. 1 table 4-10).
//! * C1 is "the magnitude was rounded up" (|result| > |exact|), meaningful with PE; overflow to infinity
//!   sets it, overflow to the largest finite number does not.
//! * The exponent range is always the extended one; PC applies only to FADD/FSUB/FMUL/FDIV/FSQRT
//!   (SDM 8.1.5.2). Everything else uses PC = 64.
//!
//! # Denormal operand (DE)
//!
//! DE is raised for a denormal or pseudo-denormal operand unless the operation raises IE, takes its
//! result from a NaN operand, or divides a finite number by zero (ZE only). FIST/FISTTP, FST m32/m64
//! and FCHS/FABS/FXAM never raise DE; FLD m32/m64 do (FLD m80 is a plain copy and not here).

use std::cmp::Ordering;

// ------------------------------------------------------------------------------------------------
// Public types
// ------------------------------------------------------------------------------------------------

/// A binary80 register image: sign, 15-bit biased exponent, explicit-integer-bit significand.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Ext80 {
    pub sign: bool,
    /// Biased exponent, 15 bits.
    pub exponent: u16,
    pub significand: u64,
}

/// What a register image is, in the architecture's terms. `Empty` is a tag state, not an encoding.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Class {
    Zero,
    /// Exponent 0, significand != 0 (a pseudo-denormal, integer bit set, is also a denormal operand).
    Denormal,
    Normal,
    Infinity,
    QuietNan,
    SignalingNan,
    /// Unnormal (exponent != 0 with the integer bit clear), pseudo-NaN, pseudo-infinity.
    Unsupported,
}

/// The tag a loaded register gets (the Empty tag is never produced here).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Tag {
    Valid,
    Zero,
    Special,
}

impl Ext80 {
    pub const fn new(sign: bool, exponent: u16, significand: u64) -> Self {
        Self {
            sign,
            exponent: exponent & 0x7fff,
            significand,
        }
    }

    pub const fn zero(sign: bool) -> Self {
        Self::new(sign, 0, 0)
    }

    pub const fn infinity(sign: bool) -> Self {
        Self::new(sign, 0x7fff, 1 << 63)
    }

    /// The "real indefinite" QNaN `FFFF C000000000000000`.
    pub const fn indefinite() -> Self {
        Self::new(true, 0x7fff, 0xC000_0000_0000_0000)
    }

    pub const ONE: Self = Self::new(false, 0x3fff, 1 << 63);

    /// Memory order, as in `X87State::registers`: significand little-endian, then sign/exponent.
    pub fn from_bytes(bytes: [u8; 10]) -> Self {
        let mut sig = [0u8; 8];
        sig.copy_from_slice(&bytes[..8]);
        let se = u16::from_le_bytes([bytes[8], bytes[9]]);
        Self {
            sign: se >> 15 != 0,
            exponent: se & 0x7fff,
            significand: u64::from_le_bytes(sig),
        }
    }

    pub fn to_bytes(self) -> [u8; 10] {
        let mut out = [0u8; 10];
        out[..8].copy_from_slice(&self.significand.to_le_bytes());
        let se = (u16::from(self.sign) << 15) | (self.exponent & 0x7fff);
        out[8..].copy_from_slice(&se.to_le_bytes());
        out
    }

    pub fn class(self) -> Class {
        let integer_bit = self.significand >> 63 != 0;
        match self.exponent {
            0x7fff => {
                if !integer_bit {
                    Class::Unsupported
                } else if self.significand << 1 == 0 {
                    Class::Infinity
                } else if self.significand >> 62 & 1 != 0 {
                    Class::QuietNan
                } else {
                    Class::SignalingNan
                }
            }
            0 => {
                if self.significand == 0 {
                    Class::Zero
                } else {
                    Class::Denormal
                }
            }
            _ => {
                if integer_bit {
                    Class::Normal
                } else {
                    Class::Unsupported
                }
            }
        }
    }

    /// The tag FLD m80 gives to the loaded image (Intel: valid, zero or special).
    pub fn tag(self) -> Tag {
        match self.class() {
            Class::Normal => Tag::Valid,
            Class::Zero => Tag::Zero,
            _ => Tag::Special,
        }
    }

    fn with_sign(self, sign: bool) -> Self {
        Self { sign, ..self }
    }

    fn quieted(self) -> Self {
        Self {
            significand: self.significand | 1 << 62,
            ..self
        }
    }
}

/// Exception flags in FSW bit positions 0-5.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Flags(pub u8);

impl Flags {
    pub const NONE: Flags = Flags(0);
    /// Invalid operation.
    pub const IE: Flags = Flags(1);
    /// Denormal operand.
    pub const DE: Flags = Flags(2);
    /// Divide by zero.
    pub const ZE: Flags = Flags(4);
    /// Overflow.
    pub const OE: Flags = Flags(8);
    /// Underflow.
    pub const UE: Flags = Flags(16);
    /// Precision (inexact).
    pub const PE: Flags = Flags(32);

    pub const fn bits(self) -> u8 {
        self.0
    }

    pub const fn contains(self, other: Flags) -> bool {
        self.0 & other.0 == other.0
    }
}

impl std::ops::BitOr for Flags {
    type Output = Flags;

    fn bitor(self, rhs: Flags) -> Flags {
        Flags(self.0 | rhs.0)
    }
}

const IE: u8 = 1;
const DE: u8 = 2;
const ZE: u8 = 4;
const OE: u8 = 8;
const UE: u8 = 16;
const PE: u8 = 32;
const FLAG_BITS: u8 = 0x3f;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Precision {
    Single24,
    Double53,
    Extended64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Rounding {
    Nearest,
    Down,
    Up,
    Zero,
}

/// The control word fields the arithmetic depends on. Bit 12 (infinity control) and the reserved bits
/// do not matter on any processor since the 80387.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Control {
    pub precision: Precision,
    pub rounding: Rounding,
    /// FCW bits 0-5: IM, DM, ZM, OM, UM, PM (1 = masked), in [`Flags`] positions.
    pub masks: u8,
}

/// FCW precision control 01b is reserved: the caller must stop instead of guessing.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UnsupportedControl;

impl Control {
    pub fn from_fcw(fcw: u16) -> Result<Control, UnsupportedControl> {
        let precision = match (fcw >> 8) & 3 {
            0 => Precision::Single24,
            2 => Precision::Double53,
            3 => Precision::Extended64,
            _ => return Err(UnsupportedControl),
        };
        let rounding = match (fcw >> 10) & 3 {
            0 => Rounding::Nearest,
            1 => Rounding::Down,
            2 => Rounding::Up,
            _ => Rounding::Zero,
        };
        Ok(Control {
            precision,
            rounding,
            masks: (fcw & 0x3f) as u8,
        })
    }

    fn precision_bits(self) -> u32 {
        match self.precision {
            Precision::Single24 => 24,
            Precision::Double53 => 53,
            Precision::Extended64 => 64,
        }
    }

    /// The same control with PC = 64, for instructions the precision control does not apply to.
    fn extended(self) -> Control {
        Control {
            precision: Precision::Extended64,
            ..self
        }
    }

    fn um_unmasked(self) -> bool {
        self.masks & UE == 0
    }
}

/// A value together with the flags the operation raised and the C1 bit (rounded up).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Done<T> {
    pub value: T,
    pub flags: Flags,
    pub c1: bool,
}

/// `Unmasked` carries every raised flag; at least one of them has its mask bit clear and no value exists.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outcome<T> {
    Done(Done<T>),
    Unmasked(Flags),
}

/// Result of a comparison; the caller maps it to C3/C2/C0 (FCOM) or ZF/PF/CF (FCOMI).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Relation {
    Less,
    Equal,
    Greater,
    Unordered,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CompareKind {
    /// FCOM, FCOMI, FTST: IE for any NaN.
    Ordered,
    /// FUCOM, FUCOMI: IE only for a signaling NaN.
    Unordered,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IntWidth {
    W16,
    W32,
    W64,
}

impl IntWidth {
    fn bits(self) -> u32 {
        match self {
            IntWidth::W16 => 16,
            IntWidth::W32 => 32,
            IntWidth::W64 => 64,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IntegerRounding {
    /// FIST, FISTP: the rounding control.
    Control,
    /// FISTTP: always toward zero.
    Truncate,
}

/// FXAM answer: the four condition code bits.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Xam {
    pub c0: bool,
    pub c1: bool,
    pub c2: bool,
    pub c3: bool,
}

/// One FPREM/FPREM1 step. When `incomplete` the reduction must be repeated (C2 = 1) and `quotient_low`
/// is 0 (C0/C1/C3 are undefined then). Otherwise Q2 Q1 Q0 = `quotient_low` goes to C0, C3, C1.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Remainder {
    pub value: Ext80,
    pub incomplete: bool,
    pub quotient_low: u8,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Constant {
    One,
    Log2Ten,
    Log2E,
    Pi,
    Log10Two,
    LnTwo,
    Zero,
}

// ------------------------------------------------------------------------------------------------
// Internal plumbing
// ------------------------------------------------------------------------------------------------

struct Step<T> {
    value: T,
    flags: u8,
    c1: bool,
}

impl<T> Step<T> {
    fn new(value: T, flags: u8, c1: bool) -> Self {
        Self { value, flags, c1 }
    }
}

fn finish<T>(step: Step<T>, masks: u8) -> Outcome<T> {
    if step.flags & !masks & FLAG_BITS != 0 {
        Outcome::Unmasked(Flags(step.flags & FLAG_BITS))
    } else {
        Outcome::Done(Done {
            value: step.value,
            flags: Flags(step.flags & FLAG_BITS),
            c1: step.c1,
        })
    }
}

/// A finite non-zero operand: normalised significand (bit 63 set) and the unbiased exponent of that bit.
#[derive(Clone, Copy)]
struct Fin {
    sign: bool,
    exp: i32,
    sig: u64,
}

fn finite_of(x: Ext80) -> Option<Fin> {
    match x.class() {
        Class::Normal => Some(Fin {
            sign: x.sign,
            exp: i32::from(x.exponent) - 16383,
            sig: x.significand,
        }),
        Class::Denormal => {
            // A denormal (and a pseudo-denormal) has the exponent of the smallest normal number.
            let lz = x.significand.leading_zeros();
            Some(Fin {
                sign: x.sign,
                exp: -16382 - lz as i32,
                sig: x.significand << lz,
            })
        }
        _ => None,
    }
}

fn denormal_flag(classes: &[Class]) -> u8 {
    if classes.contains(&Class::Denormal) {
        DE
    } else {
        0
    }
}

/// Unsupported operands and NaNs decide the answer before any arithmetic (SDM table 8-10):
/// unsupported -> IE and the indefinite; otherwise the NaN operand (a quiet one beats a signaling one,
/// of two of the same kind the larger significand wins, equal significands: the positive one); a
/// signaling NaN anywhere raises IE and the result is the quieted NaN.
fn screen(operands: &[Ext80]) -> Option<Step<Ext80>> {
    if operands.iter().any(|x| x.class() == Class::Unsupported) {
        return Some(Step::new(Ext80::indefinite(), IE, false));
    }
    let mut chosen: Option<Ext80> = None;
    let mut signaling = false;
    for &x in operands {
        let class = x.class();
        if class != Class::QuietNan && class != Class::SignalingNan {
            continue;
        }
        signaling |= class == Class::SignalingNan;
        chosen = Some(match chosen {
            None => x,
            Some(c) => {
                let (cc, xc) = (c.class(), class);
                if cc != xc {
                    if xc == Class::QuietNan { x } else { c }
                } else if x.significand != c.significand {
                    if x.significand > c.significand { x } else { c }
                } else if !x.sign && c.sign {
                    x
                } else {
                    c
                }
            }
        });
    }
    chosen.map(|n| Step::new(n.quieted(), if signaling { IE } else { 0 }, false))
}

/// `value = m * 2^e` plus a sticky fraction (strictly between 0 and one unit of `m`) when `sticky`.
struct Wide {
    sign: bool,
    m: u128,
    e: i32,
    sticky: bool,
}

#[derive(Clone, Copy)]
struct Format {
    precision: u32,
    emin: i32,
    emax: i32,
}

fn extended_format(precision: u32) -> Format {
    Format {
        precision,
        emin: -16382,
        emax: 16383,
    }
}

#[derive(Clone, Copy)]
enum Packed {
    Zero,
    /// A rounded finite value: `sig` has `precision` bits (bit `precision - 1` clear for a denormal,
    /// then `exp == emin`); the unbiased exponent is that of bit `precision - 1`.
    Finite {
        exp: i32,
        sig: u64,
    },
    Infinity,
    MaxFinite,
}

struct Rounded {
    packed: Packed,
    flags: u8,
    c1: bool,
}

/// `m >> shift` with the bit below the cut and the OR of all lower bits (and of `sticky`).
fn shift_right_parts(m: u128, sticky: bool, shift: u32) -> (u128, bool, bool) {
    match shift {
        0 => (m, false, sticky),
        1..=127 => (
            m >> shift,
            (m >> (shift - 1)) & 1 != 0,
            m & ((1u128 << (shift - 1)) - 1) != 0 || sticky,
        ),
        128 => (0, m >> 127 != 0, m & ((1u128 << 127) - 1) != 0 || sticky),
        _ => (0, false, m != 0 || sticky),
    }
}

/// Does the rounding add one unit to the magnitude?
fn rounds_away(rc: Rounding, sign: bool, lsb: bool, round: bool, rest: bool) -> bool {
    match rc {
        Rounding::Nearest => round && (rest || lsb),
        Rounding::Up => !sign && (round || rest),
        Rounding::Down => sign && (round || rest),
        Rounding::Zero => false,
    }
}

/// The one rounding routine (see the module documentation).
fn round_wide(w: &Wide, f: Format, rc: Rounding, um_unmasked: bool) -> Rounded {
    if w.m == 0 {
        return Rounded {
            packed: Packed::Zero,
            flags: 0,
            c1: false,
        };
    }
    let lz = w.m.leading_zeros();
    let m = w.m << lz;
    let lead = w.e - lz as i32 + 127;
    let (q0, round0, rest0) = shift_right_parts(m, w.sticky, 128 - f.precision);
    let inexact0 = round0 || rest0;
    let inc0 = rounds_away(rc, w.sign, q0 & 1 != 0, round0, rest0);
    let mut q = q0 + u128::from(inc0);
    let mut exp = lead;
    if q >> f.precision != 0 {
        q >>= 1;
        exp += 1;
    }
    if exp >= f.emin {
        if exp > f.emax {
            let to_infinity = match rc {
                Rounding::Nearest => true,
                Rounding::Zero => false,
                Rounding::Up => !w.sign,
                Rounding::Down => w.sign,
            };
            return Rounded {
                packed: if to_infinity {
                    Packed::Infinity
                } else {
                    Packed::MaxFinite
                },
                flags: OE | PE,
                c1: to_infinity,
            };
        }
        return Rounded {
            packed: Packed::Finite { exp, sig: q as u64 },
            flags: if inexact0 { PE } else { 0 },
            c1: inc0,
        };
    }
    // Tiny after rounding: round again on the grid of the smallest binade.
    let deficit = (f.emin - lead) as u32;
    let (q2, round2, rest2) = shift_right_parts(m, w.sticky, 128 - f.precision + deficit);
    let inexact = round2 || rest2;
    let inc = rounds_away(rc, w.sign, q2 & 1 != 0, round2, rest2);
    let q2 = q2 + u128::from(inc);
    let flags = if inexact {
        PE | UE
    } else if um_unmasked {
        UE
    } else {
        0
    };
    Rounded {
        packed: if q2 == 0 {
            Packed::Zero
        } else {
            Packed::Finite {
                exp: f.emin,
                sig: q2 as u64,
            }
        },
        flags,
        c1: inc,
    }
}

fn pack_extended(sign: bool, packed: Packed, precision: u32) -> Ext80 {
    let shift = 64 - precision;
    match packed {
        Packed::Zero => Ext80::zero(sign),
        Packed::Infinity => Ext80::infinity(sign),
        Packed::MaxFinite => Ext80::new(sign, 0x7ffe, (u64::MAX >> shift) << shift),
        Packed::Finite { exp, sig } => {
            let significand = sig << shift;
            let exponent = if significand >> 63 != 0 {
                (exp + 16383) as u16
            } else {
                0
            };
            Ext80::new(sign, exponent, significand)
        }
    }
}

/// Round a magnitude to the precision of `c` (extended exponent range) and pack it.
fn arithmetic_step(w: &Wide, c: Control, de: u8) -> Step<Ext80> {
    let p = c.precision_bits();
    let r = round_wide(w, extended_format(p), c.rounding, c.um_unmasked());
    Step::new(pack_extended(w.sign, r.packed, p), r.flags | de, r.c1)
}

/// The rounding of the transcendental helpers (`x87_transcend`) through the one routine of this core:
/// the magnitude `m * 2^e` (plus a sticky fraction below one unit of `m`) rounded to the extended
/// precision under the rounding control of `c` (the precision control does not apply to them), with the
/// overflow, tininess and denormal rules of the module documentation. Answers the value, the flags
/// (PE, UE, OE; UE of an exact tiny result only when UM is unmasked) and C1.
pub(crate) fn round_extended(
    sign: bool,
    m: u128,
    e: i32,
    sticky: bool,
    c: Control,
) -> (Ext80, u8, bool) {
    let step = arithmetic_step(&Wide { sign, m, e, sticky }, c.extended(), 0);
    (step.value, step.flags, step.c1)
}

/// The NaN and unsupported-operand screen of the arithmetic (SDM table 8-10) for other instruction
/// families of the crate: the value and the flags (IE for an unsupported operand or a signaling NaN),
/// `None` when every operand is a number.
pub(crate) fn screen_operands(operands: &[Ext80]) -> Option<(Ext80, u8)> {
    screen(operands).map(|step| (step.value, step.flags))
}

/// Pack the non-zero integer `magnitude` exactly (at most 64 bits).
fn pack_integer(sign: bool, magnitude: u64) -> Ext80 {
    if magnitude == 0 {
        return Ext80::zero(sign);
    }
    let lz = magnitude.leading_zeros();
    Ext80::new(sign, (63 - lz as i32 + 16383) as u16, magnitude << lz)
}

/// Pack `r * 2^unit_exp` (an exactly representable value) as an extended number.
fn pack_scaled(sign: bool, r: u64, unit_exp: i32) -> Ext80 {
    if r == 0 {
        return Ext80::zero(sign);
    }
    let lz = r.leading_zeros();
    let sig = r << lz;
    let lead = unit_exp + 63 - lz as i32;
    if lead >= -16382 {
        Ext80::new(sign, (lead + 16383) as u16, sig)
    } else {
        let shift = (-16382 - lead) as u32;
        Ext80::new(sign, 0, if shift >= 64 { 0 } else { sig >> shift })
    }
}

fn is_tiny_nonzero(x: Ext80) -> bool {
    x.exponent == 0 && x.significand != 0 && x.significand >> 63 == 0
}

// ------------------------------------------------------------------------------------------------
// Arithmetic: FADD FSUB FMUL FDIV FSQRT
// ------------------------------------------------------------------------------------------------

/// `a + b` (FADD). PC and RC from `c`.
pub fn add(a: Ext80, b: Ext80, c: Control) -> Outcome<Ext80> {
    finish(add_signed(a, b, false, c), c.masks)
}

/// `a - b` (FSUB; FSUBR is `sub(b, a)`).
pub fn sub(a: Ext80, b: Ext80, c: Control) -> Outcome<Ext80> {
    finish(add_signed(a, b, true, c), c.masks)
}

fn add_signed(a: Ext80, b: Ext80, negate_b: bool, c: Control) -> Step<Ext80> {
    if let Some(step) = screen(&[a, b]) {
        return step;
    }
    let (ca, cb) = (a.class(), b.class());
    let b_sign = b.sign ^ negate_b;
    let de = denormal_flag(&[ca, cb]);
    match (ca, cb) {
        (Class::Infinity, Class::Infinity) => {
            if a.sign != b_sign {
                return Step::new(Ext80::indefinite(), IE, false);
            }
            return Step::new(Ext80::infinity(a.sign), de, false);
        }
        (Class::Infinity, _) => return Step::new(Ext80::infinity(a.sign), de, false),
        (_, Class::Infinity) => return Step::new(Ext80::infinity(b_sign), de, false),
        _ => {}
    }
    let fa = finite_of(a).map(|f| (f.sign, f.exp, f.sig));
    let fb = finite_of(b).map(|f| (b_sign, f.exp, f.sig));
    let (x, y) = match (fa, fb) {
        (None, None) => {
            // Zero + zero: equal signs keep the sign, opposite signs give +0 (-0 for round-down).
            let sign = if a.sign == b_sign {
                a.sign
            } else {
                c.rounding == Rounding::Down
            };
            return Step::new(Ext80::zero(sign), de, false);
        }
        (Some(x), None) => return arithmetic_step(&single(x), c, de),
        (None, Some(y)) => return arithmetic_step(&single(y), c, de),
        (Some(x), Some(y)) => (x, y),
    };
    // Order by magnitude; the larger one keeps 63 low guard bits, the smaller one is shifted down.
    let (big, small) = if (x.1, x.2) >= (y.1, y.2) {
        (x, y)
    } else {
        (y, x)
    };
    let distance = (big.1 - small.1) as u32;
    let big_m = u128::from(big.2) << 63;
    let (small_m, round, rest) = shift_right_parts(u128::from(small.2) << 63, false, distance);
    let small_rest = round || rest; // bits shifted out: a sticky fraction of one unit of `m`
    let e = big.1 - 126;
    if big.0 == small.0 {
        let w = Wide {
            sign: big.0,
            m: big_m + small_m,
            e,
            sticky: small_rest,
        };
        return arithmetic_step(&w, c, de);
    }
    let difference = big_m - small_m - u128::from(small_rest);
    if difference == 0 && !small_rest {
        // Exact cancellation: +0, or -0 when rounding down.
        return Step::new(Ext80::zero(c.rounding == Rounding::Down), de, false);
    }
    let w = Wide {
        sign: big.0,
        m: difference,
        e,
        sticky: small_rest,
    };
    arithmetic_step(&w, c, de)
}

fn single(x: (bool, i32, u64)) -> Wide {
    Wide {
        sign: x.0,
        m: u128::from(x.2),
        e: x.1 - 63,
        sticky: false,
    }
}

/// `a * b` (FMUL).
pub fn mul(a: Ext80, b: Ext80, c: Control) -> Outcome<Ext80> {
    finish(mul_step(a, b, c), c.masks)
}

fn mul_step(a: Ext80, b: Ext80, c: Control) -> Step<Ext80> {
    if let Some(step) = screen(&[a, b]) {
        return step;
    }
    let (ca, cb) = (a.class(), b.class());
    let sign = a.sign ^ b.sign;
    let de = denormal_flag(&[ca, cb]);
    let zero = ca == Class::Zero || cb == Class::Zero;
    if ca == Class::Infinity || cb == Class::Infinity {
        if zero {
            return Step::new(Ext80::indefinite(), IE, false);
        }
        return Step::new(Ext80::infinity(sign), de, false);
    }
    if zero {
        return Step::new(Ext80::zero(sign), de, false);
    }
    match (finite_of(a), finite_of(b)) {
        (Some(x), Some(y)) => {
            let w = Wide {
                sign,
                m: u128::from(x.sig) * u128::from(y.sig),
                e: x.exp + y.exp - 126,
                sticky: false,
            };
            arithmetic_step(&w, c, de)
        }
        _ => Step::new(Ext80::indefinite(), IE, false),
    }
}

/// `a / b` (FDIV; FDIVR is `div(b, a)`).
pub fn div(a: Ext80, b: Ext80, c: Control) -> Outcome<Ext80> {
    finish(div_step(a, b, c), c.masks)
}

fn div_step(a: Ext80, b: Ext80, c: Control) -> Step<Ext80> {
    if let Some(step) = screen(&[a, b]) {
        return step;
    }
    let (ca, cb) = (a.class(), b.class());
    let sign = a.sign ^ b.sign;
    let de = denormal_flag(&[ca, cb]);
    if ca == Class::Infinity {
        if cb == Class::Infinity {
            return Step::new(Ext80::indefinite(), IE, false);
        }
        return Step::new(Ext80::infinity(sign), de, false);
    }
    if cb == Class::Infinity {
        return Step::new(Ext80::zero(sign), de, false);
    }
    if cb == Class::Zero {
        if ca == Class::Zero {
            return Step::new(Ext80::indefinite(), IE, false);
        }
        return Step::new(Ext80::infinity(sign), ZE, false);
    }
    if ca == Class::Zero {
        return Step::new(Ext80::zero(sign), de, false);
    }
    match (finite_of(a), finite_of(b)) {
        (Some(x), Some(y)) => {
            // 127-bit quotient of the significands by two 64-bit long-division steps.
            let numerator = u128::from(x.sig) << 63;
            let divisor = u128::from(y.sig);
            let q1 = numerator / divisor;
            let r1 = numerator % divisor;
            let q2 = (r1 << 64) / divisor;
            let r2 = (r1 << 64) % divisor;
            let w = Wide {
                sign,
                m: (q1 << 64) | q2,
                e: x.exp - y.exp - 127,
                sticky: r2 != 0,
            };
            arithmetic_step(&w, c, de)
        }
        _ => Step::new(Ext80::indefinite(), IE, false),
    }
}

/// Floor square root of a 128-bit integer and the remainder `n - root^2`.
fn isqrt_u128(n: u128) -> (u64, u128) {
    let mut rest = n;
    let mut root: u128 = 0;
    let mut bit: u128 = 1 << 126;
    while bit > rest {
        bit >>= 2;
    }
    while bit != 0 {
        if rest >= root + bit {
            rest -= root + bit;
            root = (root >> 1) + bit;
        } else {
            root >>= 1;
        }
        bit >>= 2;
    }
    (root as u64, rest)
}

/// `sqrt(a)` (FSQRT).
pub fn sqrt(a: Ext80, c: Control) -> Outcome<Ext80> {
    finish(sqrt_step(a, c), c.masks)
}

fn sqrt_step(a: Ext80, c: Control) -> Step<Ext80> {
    if let Some(step) = screen(&[a]) {
        return step;
    }
    let class = a.class();
    if class == Class::Zero {
        return Step::new(a, 0, false);
    }
    if a.sign {
        return Step::new(Ext80::indefinite(), IE, false);
    }
    if class == Class::Infinity {
        return Step::new(a, 0, false);
    }
    let de = denormal_flag(&[class]);
    let Some(x) = finite_of(a) else {
        return Step::new(Ext80::indefinite(), IE, false);
    };
    // value = sig * 2^el; make the exponent of the radicand even.
    let el = x.exp - 63;
    let (radicand, k) = if el % 2 == 0 {
        (u128::from(x.sig) << 64, 64)
    } else {
        (u128::from(x.sig) << 63, 63)
    };
    let (root, rest) = isqrt_u128(radicand);
    // sqrt lies in [root, root + 1); "above one half" is rest > root (the half itself is never hit).
    let above_half = rest > u128::from(root);
    let w = Wide {
        sign: false,
        m: (u128::from(root) << 2) | if above_half { 2 } else { 0 },
        e: (el - k) / 2 - 2,
        sticky: rest != 0,
    };
    arithmetic_step(&w, c, de)
}

// ------------------------------------------------------------------------------------------------
// Conversions between formats
// ------------------------------------------------------------------------------------------------

/// FLD m32: exact; a denormal source raises DE (and is normalised), a signaling NaN raises IE.
pub fn from_f32(bits: u32, c: Control) -> Outcome<Ext80> {
    finish(from_ieee(u64::from(bits), 8, 23), c.masks)
}

/// FLD m64.
pub fn from_f64(bits: u64, c: Control) -> Outcome<Ext80> {
    finish(from_ieee(bits, 11, 52), c.masks)
}

fn from_ieee(bits: u64, exponent_bits: u32, fraction_bits: u32) -> Step<Ext80> {
    let sign = bits >> (exponent_bits + fraction_bits) & 1 != 0;
    let e = (bits >> fraction_bits) & ((1 << exponent_bits) - 1);
    let f = bits & ((1u64 << fraction_bits) - 1);
    let bias = (1i32 << (exponent_bits - 1)) - 1;
    if e == (1 << exponent_bits) - 1 {
        if f == 0 {
            return Step::new(Ext80::infinity(sign), 0, false);
        }
        let quiet = f >> (fraction_bits - 1) & 1 != 0;
        let significand = (3u64 << 62) | (f << (63 - fraction_bits));
        return Step::new(
            Ext80::new(sign, 0x7fff, significand),
            if quiet { 0 } else { IE },
            false,
        );
    }
    if e == 0 {
        if f == 0 {
            return Step::new(Ext80::zero(sign), 0, false);
        }
        let lz = f.leading_zeros();
        let top = 63 - lz as i32;
        let exponent = top + 1 - bias - fraction_bits as i32 + 16383;
        return Step::new(Ext80::new(sign, exponent as u16, f << lz), DE, false);
    }
    let significand = (1u64 << 63) | (f << (63 - fraction_bits));
    Step::new(
        Ext80::new(sign, (e as i32 - bias + 16383) as u16, significand),
        0,
        false,
    )
}

/// FST/FSTP m32: round to single precision (RC; PC does not apply) with the single exponent range.
/// An unsupported source stores the single indefinite `FFC00000` with IE.
pub fn to_f32(a: Ext80, c: Control) -> Outcome<u32> {
    let step = to_ieee(a, c, 8, 23);
    finish(Step::new(step.value as u32, step.flags, step.c1), c.masks)
}

/// FST/FSTP m64.
pub fn to_f64(a: Ext80, c: Control) -> Outcome<u64> {
    finish(to_ieee(a, c, 11, 52), c.masks)
}

fn to_ieee(a: Ext80, c: Control, exponent_bits: u32, fraction_bits: u32) -> Step<u64> {
    let bias = (1i32 << (exponent_bits - 1)) - 1;
    let all_ones = (1u64 << exponent_bits) - 1;
    let build = |sign: bool, e: u64, f: u64| -> u64 {
        (u64::from(sign) << (exponent_bits + fraction_bits)) | (e << fraction_bits) | f
    };
    let quiet_bit = 1u64 << (fraction_bits - 1);
    match a.class() {
        Class::Unsupported => return Step::new(build(true, all_ones, quiet_bit), IE, false),
        Class::QuietNan | Class::SignalingNan => {
            let f = ((a.significand >> (63 - fraction_bits)) & (quiet_bit * 2 - 1)) | quiet_bit;
            let flags = if a.class() == Class::SignalingNan {
                IE
            } else {
                0
            };
            return Step::new(build(a.sign, all_ones, f), flags, false);
        }
        Class::Infinity => return Step::new(build(a.sign, all_ones, 0), 0, false),
        Class::Zero => return Step::new(build(a.sign, 0, 0), 0, false),
        Class::Normal | Class::Denormal => {}
    }
    let Some(x) = finite_of(a) else {
        return Step::new(build(true, all_ones, quiet_bit), IE, false);
    };
    let format = Format {
        precision: fraction_bits + 1,
        emin: 1 - bias,
        emax: bias,
    };
    let w = Wide {
        sign: x.sign,
        m: u128::from(x.sig),
        e: x.exp - 63,
        sticky: false,
    };
    let r = round_wide(&w, format, c.rounding, c.um_unmasked());
    let value = match r.packed {
        Packed::Zero => build(x.sign, 0, 0),
        Packed::Infinity => build(x.sign, all_ones, 0),
        Packed::MaxFinite => build(x.sign, all_ones - 1, quiet_bit * 2 - 1),
        Packed::Finite { exp, sig } => {
            if sig >> fraction_bits & 1 != 0 {
                build(
                    x.sign,
                    (exp - format.emin + 1) as u64,
                    sig & (quiet_bit * 2 - 1),
                )
            } else {
                build(x.sign, 0, sig)
            }
        }
    };
    Step::new(value, r.flags, r.c1)
}

/// FILD m16/m32/m64 (exact, no flags).
pub fn from_i64(value: i64) -> Ext80 {
    pack_integer(value < 0, value.unsigned_abs())
}

pub fn from_i32(value: i32) -> Ext80 {
    from_i64(i64::from(value))
}

pub fn from_i16(value: i16) -> Ext80 {
    from_i64(i64::from(value))
}

/// The integer part of `x` (finite, non-zero) rounded to an integer: magnitude, inexact, rounded away.
fn round_to_integer_parts(x: Fin, rc: Rounding) -> (u128, bool, bool) {
    if x.exp >= 63 {
        return (u128::from(x.sig) << (x.exp - 63).min(64), false, false);
    }
    let (q, round, rest) = shift_right_parts(u128::from(x.sig), false, (63 - x.exp) as u32);
    let inc = rounds_away(rc, x.sign, q & 1 != 0, round, rest);
    (q + u128::from(inc), round || rest, inc)
}

/// FIST/FISTP/FISTTP: the value rounded (or truncated) to a signed integer of `width`.
/// NaN, infinity, unsupported and out-of-range values give IE and the integer indefinite
/// (the most negative number of the width, returned sign-extended).
pub fn to_integer(a: Ext80, width: IntWidth, mode: IntegerRounding, c: Control) -> Outcome<i64> {
    let bits = width.bits();
    let lo = -(1i128 << (bits - 1));
    let hi = (1i128 << (bits - 1)) - 1;
    let indefinite = Step::new(lo as i64, IE, false);
    let step = match a.class() {
        Class::Unsupported | Class::Infinity | Class::QuietNan | Class::SignalingNan => indefinite,
        Class::Zero => Step::new(0, 0, false),
        Class::Normal | Class::Denormal => match finite_of(a) {
            None => indefinite,
            Some(x) if x.exp >= 64 => indefinite,
            Some(x) => {
                let rc = if mode == IntegerRounding::Truncate {
                    Rounding::Zero
                } else {
                    c.rounding
                };
                let (magnitude, inexact, away) = round_to_integer_parts(x, rc);
                let signed = if x.sign {
                    -(magnitude as i128)
                } else {
                    magnitude as i128
                };
                if signed < lo || signed > hi {
                    indefinite
                } else {
                    Step::new(signed as i64, if inexact { PE } else { 0 }, away && inexact)
                }
            }
        },
    };
    finish(step, c.masks)
}

/// FRNDINT: round to an integer by RC (PC does not apply). Exact values and NaN/infinity/zero pass
/// through; a signaling NaN raises IE and comes out quiet.
pub fn round_to_integer(a: Ext80, c: Control) -> Outcome<Ext80> {
    finish(round_to_integer_step(a, c), c.masks)
}

fn round_to_integer_step(a: Ext80, c: Control) -> Step<Ext80> {
    if let Some(step) = screen(&[a]) {
        return step;
    }
    let class = a.class();
    let Some(x) = finite_of(a) else {
        return Step::new(a, 0, false); // zero or infinity
    };
    let de = denormal_flag(&[class]);
    if x.exp >= 63 {
        return Step::new(a, de, false);
    }
    let (magnitude, inexact, away) = round_to_integer_parts(x, c.rounding);
    Step::new(
        pack_integer(x.sign, magnitude as u64),
        de | if inexact { PE } else { 0 },
        away && inexact,
    )
}

// ------------------------------------------------------------------------------------------------
// Comparison, FXAM, sign operations
// ------------------------------------------------------------------------------------------------

/// FCOM/FUCOM (and FCOMI/FUCOMI): `a` is ST(0), `b` the other operand. An unsupported operand, or a NaN
/// for `Ordered` (a signaling NaN for `Unordered`), raises IE; the relation is then `Unordered`.
pub fn compare(a: Ext80, b: Ext80, kind: CompareKind, c: Control) -> Outcome<Relation> {
    let (ca, cb) = (a.class(), b.class());
    let step = if ca == Class::Unsupported || cb == Class::Unsupported {
        Step::new(Relation::Unordered, IE, false)
    } else if ca == Class::QuietNan
        || ca == Class::SignalingNan
        || cb == Class::QuietNan
        || cb == Class::SignalingNan
    {
        let signaling = ca == Class::SignalingNan || cb == Class::SignalingNan;
        let invalid = signaling || kind == CompareKind::Ordered;
        Step::new(Relation::Unordered, if invalid { IE } else { 0 }, false)
    } else {
        let relation = match order_finite_or_infinite(a, b) {
            Ordering::Less => Relation::Less,
            Ordering::Equal => Relation::Equal,
            Ordering::Greater => Relation::Greater,
        };
        Step::new(relation, denormal_flag(&[ca, cb]), false)
    };
    finish(step, c.masks)
}

/// FTST: compare with +0 (an ordered comparison).
pub fn test_zero(a: Ext80, c: Control) -> Outcome<Relation> {
    compare(a, Ext80::zero(false), CompareKind::Ordered, c)
}

/// Order of two non-NaN supported values; +0 and -0 are equal.
fn order_finite_or_infinite(a: Ext80, b: Ext80) -> Ordering {
    fn key(x: Ext80) -> (bool, i64, u64) {
        // (negative, magnitude exponent, magnitude significand); zeros are never negative.
        match x.class() {
            Class::Zero => (false, i64::MIN, 0),
            Class::Infinity => (x.sign, i64::MAX, 0),
            _ => match finite_of(x) {
                Some(f) => (f.sign, i64::from(f.exp), f.sig),
                None => (false, i64::MIN, 0),
            },
        }
    }
    let (sa, ea, ma) = key(a);
    let (sb, eb, mb) = key(b);
    match (sa, sb) {
        (false, true) => Ordering::Greater,
        (true, false) => Ordering::Less,
        (false, false) => (ea, ma).cmp(&(eb, mb)),
        (true, true) => (eb, mb).cmp(&(ea, ma)),
    }
}

/// FXAM (no exceptions). `value` is the register contents; for an empty register the class is "empty"
/// and C1 is still the sign bit of the stored contents (SDM: sign of ST(0), empty or not).
pub fn xam(value: Ext80, empty: bool) -> Xam {
    // C3 C2 C0: unsupported 000, NaN 001, normal 010, infinity 011, zero 100, empty 101, denormal 110.
    let code = if empty {
        0b101
    } else {
        match value.class() {
            Class::Unsupported => 0b000,
            Class::QuietNan | Class::SignalingNan => 0b001,
            Class::Normal => 0b010,
            Class::Infinity => 0b011,
            Class::Zero => 0b100,
            Class::Denormal => 0b110,
        }
    };
    Xam {
        c0: code & 1 != 0,
        c1: value.sign,
        c2: code & 2 != 0,
        c3: code & 4 != 0,
    }
}

/// FCHS: flip the sign bit of any encoding; no flags.
pub fn chs(a: Ext80) -> Ext80 {
    a.with_sign(!a.sign)
}

/// FABS: clear the sign bit of any encoding; no flags.
pub fn abs(a: Ext80) -> Ext80 {
    a.with_sign(false)
}

// ------------------------------------------------------------------------------------------------
// FXTRACT, FSCALE, FPREM, FPREM1
// ------------------------------------------------------------------------------------------------

/// FXTRACT of ST(0): `(significand, exponent)` = the values that end in ST(0) and ST(1).
/// Zero: significand +-0, exponent -infinity and ZE. Infinity: itself and +infinity. A NaN: the quieted
/// NaN twice. Unsupported: the indefinite twice with IE. A denormal operand is normalised and raises DE.
pub fn extract(a: Ext80, c: Control) -> Outcome<(Ext80, Ext80)> {
    finish(extract_step(a), c.masks)
}

fn extract_step(a: Ext80) -> Step<(Ext80, Ext80)> {
    let indefinite = Ext80::indefinite();
    match a.class() {
        Class::Unsupported => Step::new((indefinite, indefinite), IE, false),
        Class::QuietNan | Class::SignalingNan => {
            let q = a.quieted();
            let flags = if a.class() == Class::SignalingNan {
                IE
            } else {
                0
            };
            Step::new((q, q), flags, false)
        }
        Class::Infinity => Step::new((a, Ext80::infinity(false)), 0, false),
        Class::Zero => Step::new((a, Ext80::infinity(true)), ZE, false),
        Class::Normal | Class::Denormal => match finite_of(a) {
            None => Step::new((indefinite, indefinite), IE, false),
            Some(x) => {
                let significand = Ext80::new(x.sign, 0x3fff, x.sig);
                let exponent = pack_integer(x.exp < 0, u64::from(x.exp.unsigned_abs()));
                Step::new((significand, exponent), denormal_flag(&[a.class()]), false)
            }
        },
    }
}

/// FSCALE: `a` (ST(0)) times 2^trunc(`b`) (ST(1)); PC does not apply. Table of SDM Vol. 2 FSCALE:
/// ST(1) = +infinity gives infinity (IE for a zero ST(0)); ST(1) = -infinity gives zero (IE for an
/// infinite ST(0)); a zero or infinite ST(0) with a finite ST(1) is unchanged.
/// A scale outside +-100000 is clamped (the result overflows or underflows exactly the same way).
pub fn scale(a: Ext80, b: Ext80, c: Control) -> Outcome<Ext80> {
    finish(scale_step(a, b, c), c.masks)
}

fn scale_step(a: Ext80, b: Ext80, c: Control) -> Step<Ext80> {
    if let Some(step) = screen(&[a, b]) {
        return step;
    }
    let (ca, cb) = (a.class(), b.class());
    let de = denormal_flag(&[ca, cb]);
    if cb == Class::Infinity {
        if !b.sign {
            if ca == Class::Zero {
                return Step::new(Ext80::indefinite(), IE, false);
            }
            return Step::new(Ext80::infinity(a.sign), de, false);
        }
        if ca == Class::Infinity {
            return Step::new(Ext80::indefinite(), IE, false);
        }
        return Step::new(Ext80::zero(a.sign), de, false);
    }
    if ca == Class::Zero || ca == Class::Infinity {
        return Step::new(a, de, false);
    }
    let n: i64 = match finite_of(b) {
        None => 0,
        Some(y) if y.exp < 0 => 0,
        Some(y) if y.exp >= 17 => {
            if y.sign {
                -100_000
            } else {
                100_000
            }
        }
        Some(y) => {
            let magnitude = (y.sig >> (63 - y.exp)) as i64;
            let n = if y.sign { -magnitude } else { magnitude };
            n.clamp(-100_000, 100_000)
        }
    };
    let Some(x) = finite_of(a) else {
        return Step::new(Ext80::indefinite(), IE, false);
    };
    let w = Wide {
        sign: x.sign,
        m: u128::from(x.sig),
        e: x.exp - 63 + n as i32,
        sticky: false,
    };
    arithmetic_step(&w, c.extended(), de)
}

/// FPREM: partial remainder with the quotient truncated toward zero.
pub fn prem(a: Ext80, b: Ext80, c: Control) -> Outcome<Remainder> {
    finish(prem_step(a, b, c, false), c.masks)
}

/// FPREM1: IEEE partial remainder, the quotient rounded to nearest even.
pub fn prem1(a: Ext80, b: Ext80, c: Control) -> Outcome<Remainder> {
    finish(prem_step(a, b, c, true), c.masks)
}

/// One reduction step. The exponent difference D of the operands decides: D < 64 gives the complete
/// remainder (Q = trunc or nearest of a/b, exact); otherwise the step removes a quotient of 63 bits
/// scaled by 2^(D-63) (SDM FPREM pseudo-code with N = 63; the SDM leaves N implementation-defined
/// between 32 and 63) and reports C2 = 1.
fn prem_step(a: Ext80, b: Ext80, c: Control, nearest: bool) -> Step<Remainder> {
    let done = |value: Ext80, flags: u8, incomplete: bool, q: u8| {
        Step::new(
            Remainder {
                value,
                incomplete,
                quotient_low: q,
            },
            flags,
            q & 1 != 0,
        )
    };
    if let Some(step) = screen(&[a, b]) {
        return done(step.value, step.flags, false, 0);
    }
    let (ca, cb) = (a.class(), b.class());
    if ca == Class::Infinity || cb == Class::Zero {
        return done(Ext80::indefinite(), IE, false, 0);
    }
    let de = denormal_flag(&[ca, cb]);
    if cb == Class::Infinity || ca == Class::Zero {
        // The dividend comes back unchanged, a pseudo-denormal re-encoded as the normal number it is
        // (Rosetta 2; the extended format has no other way to hold it after a computation).
        let kept = if a.exponent == 0 && a.significand >> 63 != 0 {
            Ext80::new(a.sign, 1, a.significand)
        } else {
            a
        };
        return done(kept, de, false, 0);
    }
    let (Some(x), Some(y)) = (finite_of(a), finite_of(b)) else {
        return done(Ext80::indefinite(), IE, false, 0);
    };
    let distance = x.exp - y.exp;
    // Remainder magnitude r in units of 2^unit_exp; `flip` when the nearest quotient overshoots.
    let (r, unit_exp, flip, incomplete, q) = if distance >= 64 {
        let numerator = u128::from(x.sig) << 63;
        let divisor = u128::from(y.sig);
        ((numerator % divisor) as u64, x.exp - 126, false, true, 0u8)
    } else if distance < -63 {
        // |a| < |b| / 2^63: the quotient is 0 and the remainder is a itself.
        (x.sig, x.exp - 63, false, false, 0u8)
    } else {
        let (numerator, divisor, unit_exp) = if distance >= 0 {
            (u128::from(x.sig) << distance, u128::from(y.sig), y.exp - 63)
        } else {
            (
                u128::from(x.sig),
                u128::from(y.sig) << -distance,
                x.exp - 63,
            )
        };
        let mut quotient = numerator / divisor;
        let mut rem = numerator % divisor;
        let mut flip = false;
        if nearest && (2 * rem > divisor || (2 * rem == divisor && quotient & 1 != 0)) {
            quotient += 1;
            rem = divisor - rem;
            flip = true;
        }
        (rem as u64, unit_exp, flip, false, (quotient & 7) as u8)
    };
    let sign = a.sign ^ flip;
    let value = if r == 0 {
        Ext80::zero(a.sign)
    } else {
        pack_scaled(sign, r, unit_exp)
    };
    let mut flags = de;
    if is_tiny_nonzero(value) && c.um_unmasked() {
        flags |= UE;
    }
    done(value, flags, incomplete, q)
}

// ------------------------------------------------------------------------------------------------
// Constants
// ------------------------------------------------------------------------------------------------

/// FLD1, FLDL2T, FLDL2E, FLDPI, FLDLG2, FLDLN2, FLDZ: the correctly rounded constant under `rounding`
/// (PC does not apply, no exception is raised). Intel stores the constants with 66 significant bits;
/// the 64-bit results equal the correctly rounded true value in all four modes (checked against Rosetta 2
/// for all constants; the 66-bit values are not published except for pi).
pub fn load_constant(constant: Constant, rounding: Rounding) -> Ext80 {
    // (biased exponent, 64-bit significand rounded toward zero, the true tail is at least one half).
    let (exponent, floor, tail_at_least_half) = match constant {
        Constant::Zero => return Ext80::zero(false),
        Constant::One => return Ext80::ONE,
        Constant::Log2Ten => (0x4000, 0xD49A_784B_CD1B_8AFE, false),
        Constant::Log2E => (0x3fff, 0xB8AA_3B29_5C17_F0BB, true),
        Constant::Pi => (0x4000, 0xC90F_DAA2_2168_C234, true),
        Constant::Log10Two => (0x3ffd, 0x9A20_9A84_FBCF_F798, true),
        Constant::LnTwo => (0x3ffe, 0xB172_17F7_D1CF_79AB, true),
    };
    let up = match rounding {
        Rounding::Nearest => tail_at_least_half,
        Rounding::Up => true,
        Rounding::Down | Rounding::Zero => false,
    };
    Ext80::new(false, exponent, floor + u64::from(up))
}
