//! The transcendental x87 instructions over their whole architectural domain (Intel SDM Vol. 2A/2B:
//! FSIN, FCOS, FSINCOS, FPTAN, F2XM1, FYL2X, FYL2XP1, FPATAN): zeros, infinities, NaNs, unsupported
//! encodings, denormal operands, results below or above the normal range, any control word.
//!
//! The functions take extended operands ([`Ext80`]) and the control word ([`Control`]) and answer an
//! [`Outcome`] like the arithmetic core ([`crate::x87_core`]): the value, the exception flags the
//! instruction raised (PE, UE, OE, DE, ZE, IE) and C1 (the magnitude was rounded up), or `Unmasked` when
//! a raised flag has its mask bit clear (the caller stops; the unmasked response is not modeled, see
//! `x87_core`). `None` is a refusal of the model for an operand the SDM leaves undefined (see below).
//!
//! * The precision control does not apply (the microcode ignores it); the rounding control does.
//! * Finite non-zero operands, normal or denormal, are evaluated by the 256-bit software float of the
//!   parent module and rounded once, through the rounding routine of the arithmetic core, so a result
//!   below the normal range is denormalised (UE with PE when inexact; UE for every tiny result when UM
//!   is unmasked) and one above it overflows (OE and PE, infinity or the largest finite number by RC).
//! * A denormal operand raises DE unless the instruction raises IE or ZE or answers with a NaN operand.
//! * NaNs follow the rules of the arithmetic core (SDM table 8-10); an unsupported encoding is IE and the
//!   real indefinite. An infinite operand of FSIN, FCOS, FSINCOS and FPTAN is IE and the indefinite.
//! * FSIN, FCOS, FSINCOS and FPTAN: `|x| >= 2^63` is [`X87Trig::OutOfRange`] (C2 = 1, operand unchanged).
//! * F2XM1 is defined for `-1 <= x <= 1`, FYL2XP1 for `|x| <= 1 - sqrt(2)/2` (SDM): outside, and for an
//!   infinite operand, the SDM calls the result undefined and the model refuses (`None`).
//! * FYL2X and FYL2XP1 treat the argument and `y` by the limits of the mathematical function: `log2` of
//!   zero is minus infinity with ZE (IE for `y = 0`), `y` times infinity is IE for `y = 0`; a negative
//!   argument is IE. The zero and infinity combinations of FPATAN are the table of the SDM
//!   (zero arguments give 0 or pi, `y` infinite gives pi/2, pi/4 or 3pi/4).
//! * The hardware quirks of the normal domain the oracle showed (PE on the exact results of FYL2X and
//!   F2XM1 at powers of two, the tiny-argument returns of FSIN, FTAN and FPATAN) are those of the
//!   bounded helpers of the parent module, which these functions call.

use super::{
    Adj, Big, Computed, FLAG_PE, FYL2XP1_LIMIT_MANT, Operand, Reduced, X87Trig, big_ln2, big_pi,
    expm1_series, log2_of, reduce, round_big,
};
use crate::x87_core::{self, Class, Control, Done, Ext80, Flags, Outcome};
use std::cmp::Ordering;

const IE: u8 = 1;
const DE: u8 = 2;
const ZE: u8 = 4;

type Res<T> = Option<Outcome<T>>;

/// The outcome of a finished instruction: unmasked when a raised flag has its mask bit clear.
fn done<T>(value: T, flags: u8, c1: bool, ctl: Control) -> Outcome<T> {
    if flags & !ctl.masks & 0x3f != 0 {
        Outcome::Unmasked(Flags(flags & 0x3f))
    } else {
        Outcome::Done(Done {
            value,
            flags: Flags(flags & 0x3f),
            c1,
        })
    }
}

fn denormal(operands: &[Ext80]) -> u8 {
    if operands.iter().any(|x| x.class() == Class::Denormal) {
        DE
    } else {
        0
    }
}

/// A finite non-zero operand, normalised (a denormal gets the exponent below the normal range).
fn finite(x: Ext80) -> Option<Operand> {
    match x.class() {
        Class::Normal => Some(Operand {
            neg: x.sign,
            exp: i32::from(x.exponent) - 16383,
            mant: x.significand,
        }),
        Class::Denormal => {
            let lz = x.significand.leading_zeros();
            Some(Operand {
                neg: x.sign,
                exp: -16382 - lz as i32,
                mant: x.significand << lz,
            })
        }
        _ => None,
    }
}

/// An operand that is not a finite non-zero number: unsupported encodings and NaNs (the screen of the
/// arithmetic core). `Some(value, flags)` is the answer of the instruction.
fn screen(operands: &[Ext80]) -> Option<(Ext80, u8)> {
    x87_core::screen_operands(operands)
}

fn is_inf(x: Ext80) -> bool {
    x.class() == Class::Infinity
}

fn is_zero(x: Ext80) -> bool {
    x.class() == Class::Zero
}

fn computed<T>(c: Computed, extra: u8, ctl: Control, wrap: impl FnOnce(Ext80) -> T) -> Outcome<T> {
    done(wrap(c.value), c.flags | extra, c.c1, ctl)
}

// ---------------------------------------------------------------------------------------------
// FSIN, FCOS, FSINCOS, FPTAN
// ---------------------------------------------------------------------------------------------

/// The reduction of a finite non-zero operand; `None` when the reduction cannot be modelled.
fn reduced(x: Operand) -> Option<X87Trig<Reduced>> {
    reduce(x)
}

fn sin_of(red: &Reduced) -> (Big, Adj) {
    (red.sin_cos_x().0, Adj::Exact)
}

fn cos_of(red: &Reduced) -> (Big, Adj) {
    (red.sin_cos_x().1, Adj::Exact)
}

fn trig(
    x: Ext80,
    ctl: Control,
    at_zero: Ext80,
    pick: fn(&Reduced) -> (Big, Adj),
) -> Res<X87Trig<Ext80>> {
    if let Some((value, flags)) = screen(&[x]) {
        return Some(done(X87Trig::Done(value), flags, false, ctl));
    }
    if is_inf(x) {
        return Some(done(X87Trig::Done(Ext80::indefinite()), IE, false, ctl));
    }
    if is_zero(x) {
        return Some(done(X87Trig::Done(at_zero), 0, false, ctl));
    }
    let operand = finite(x)?;
    Some(match reduced(operand)? {
        X87Trig::OutOfRange => done(X87Trig::OutOfRange, 0, false, ctl),
        X87Trig::Done(red) => {
            let (value, adj) = pick(&red);
            computed(
                red.finish(value, adj, ctl),
                denormal(&[x]),
                ctl,
                X87Trig::Done,
            )
        }
    })
}

/// FSIN.
pub fn sin(x: Ext80, ctl: Control) -> Res<X87Trig<Ext80>> {
    trig(x, ctl, x, sin_of)
}

/// FCOS.
pub fn cos(x: Ext80, ctl: Control) -> Res<X87Trig<Ext80>> {
    trig(x, ctl, Ext80::ONE, cos_of)
}

/// FPTAN's tangent (the 1.0 it pushes is the caller's).
pub fn tan(x: Ext80, ctl: Control) -> Res<X87Trig<Ext80>> {
    trig(x, ctl, x, |red| red.tan_x())
}

/// FSINCOS: `(sine, cosine)`; C1 is the round-up indicator of the cosine.
pub fn sincos(x: Ext80, ctl: Control) -> Res<X87Trig<(Ext80, Ext80)>> {
    if let Some((value, flags)) = screen(&[x]) {
        return Some(done(X87Trig::Done((value, value)), flags, false, ctl));
    }
    if is_inf(x) {
        let both = (Ext80::indefinite(), Ext80::indefinite());
        return Some(done(X87Trig::Done(both), IE, false, ctl));
    }
    if is_zero(x) {
        return Some(done(X87Trig::Done((x, Ext80::ONE)), 0, false, ctl));
    }
    let operand = finite(x)?;
    Some(match reduced(operand)? {
        X87Trig::OutOfRange => done(X87Trig::OutOfRange, 0, false, ctl),
        X87Trig::Done(red) => {
            let (s, c) = red.sin_cos_x();
            let sine = red.finish(s, Adj::Exact, ctl);
            let cosine = red.finish(c, Adj::Exact, ctl);
            done(
                X87Trig::Done((sine.value, cosine.value)),
                sine.flags | cosine.flags | denormal(&[x]),
                cosine.c1,
                ctl,
            )
        }
    })
}

// ---------------------------------------------------------------------------------------------
// F2XM1
// ---------------------------------------------------------------------------------------------

/// F2XM1: `2^x - 1` for `-1 <= x <= 1`.
pub fn exp2m1(x: Ext80, ctl: Control) -> Res<Ext80> {
    if let Some((value, flags)) = screen(&[x]) {
        return Some(done(value, flags, false, ctl));
    }
    if is_zero(x) {
        return Some(done(x, 0, false, ctl));
    }
    let operand = finite(x)?;
    if operand.exp > 0 {
        return None;
    }
    if operand.exp == 0 {
        if operand.mant != 1 << 63 {
            return None;
        }
        // 2^1 - 1 = 1 and 2^-1 - 1 = -1/2, exactly; the hardware still reports PE.
        let value = if operand.neg {
            Ext80::new(true, 0x3ffe, 1 << 63)
        } else {
            Ext80::ONE
        };
        return Some(done(value, FLAG_PE, false, ctl));
    }
    let u = operand.big().mul(big_ln2());
    let c = round_big(expm1_series(u), Adj::Exact, ctl);
    Some(computed(c, denormal(&[x]), ctl, |v| v))
}

// ---------------------------------------------------------------------------------------------
// FYL2X, FYL2XP1
// ---------------------------------------------------------------------------------------------

fn signed_infinity(sign: bool) -> Ext80 {
    Ext80::infinity(sign)
}

/// `y * l` where `l` is a finite non-zero logarithm (`lg`) of the operand and `y` any extended value
/// already screened for NaNs: the infinite, zero and finite combinations.
fn times_log(
    y: Ext80,
    lg_sign: bool,
    lg: Big,
    power_of_two: bool,
    de: u8,
    ctl: Control,
) -> Outcome<Ext80> {
    if is_inf(y) {
        return done(signed_infinity(y.sign != lg_sign), de, false, ctl);
    }
    if is_zero(y) {
        return done(Ext80::zero(y.sign != lg_sign), de, false, ctl);
    }
    let yo = finite(y).expect("finite non-zero y");
    let c = round_big(yo.big().mul(lg), Adj::Exact, ctl);
    // The microcode evaluates log2 approximately even at a power of two: PE is set.
    let extra = if power_of_two { FLAG_PE } else { 0 };
    done(c.value, c.flags | extra | de, c.c1, ctl)
}

/// FYL2X: `y * log2(x)` (`x` is ST(0), `y` is ST(1)).
pub fn y_log2_x(x: Ext80, y: Ext80, ctl: Control) -> Res<Ext80> {
    if let Some((value, flags)) = screen(&[x, y]) {
        return Some(done(value, flags, false, ctl));
    }
    let de = denormal(&[x, y]);
    // log2 of a negative number, and of minus infinity, is invalid; minus zero is zero.
    if x.sign && !is_zero(x) {
        return Some(done(Ext80::indefinite(), IE, false, ctl));
    }
    if is_zero(x) {
        // log2(0) = -infinity: divide by zero for a finite non-zero y, nothing for an infinite y.
        if is_zero(y) {
            return Some(done(Ext80::indefinite(), IE, false, ctl));
        }
        if is_inf(y) {
            return Some(done(signed_infinity(!y.sign), 0, false, ctl));
        }
        return Some(done(signed_infinity(!y.sign), ZE, false, ctl));
    }
    if is_inf(x) {
        if is_zero(y) {
            return Some(done(Ext80::indefinite(), IE, false, ctl));
        }
        return Some(done(signed_infinity(y.sign), de, false, ctl));
    }
    let operand = finite(x)?;
    let (lg, power_of_two) = log2_of(operand.exp, operand.mant);
    if lg.is_zero() {
        // log2(1) = +0.
        if is_inf(y) {
            return Some(done(Ext80::indefinite(), IE, false, ctl));
        }
        return Some(done(Ext80::zero(y.sign), de, false, ctl));
    }
    Some(times_log(y, lg.neg, lg, power_of_two, de, ctl))
}

/// FYL2XP1: `y * log2(x + 1)` for `|x| <= 1 - sqrt(2)/2`.
pub fn y_log2_x_plus_1(x: Ext80, y: Ext80, ctl: Control) -> Res<Ext80> {
    if let Some((value, flags)) = screen(&[x, y]) {
        return Some(done(value, flags, false, ctl));
    }
    let de = denormal(&[x, y]);
    if is_inf(x) {
        return None;
    }
    if is_zero(x) {
        if is_inf(y) {
            return Some(done(Ext80::indefinite(), IE, false, ctl));
        }
        return Some(done(Ext80::zero(x.sign != y.sign), de, false, ctl));
    }
    let operand = finite(x)?;
    // Exact comparison of |x| with 1 - sqrt(2)/2 = 0x1.95f6..p-2.
    if operand.exp > -2 || (operand.exp == -2 && operand.mant > FYL2XP1_LIMIT_MANT) {
        return None;
    }
    let xb = operand.big();
    let two = Big::from_i64(2);
    let z = xb.div(two.add(xb));
    let ln1p = super::atanh_series(z).scaled(1);
    let lg = ln1p.div(big_ln2());
    Some(times_log(y, lg.neg, lg, false, de, ctl))
}

// ---------------------------------------------------------------------------------------------
// FPATAN
// ---------------------------------------------------------------------------------------------

/// The angle `numerator * pi / 2^shift` of a limit case, rounded (PE) under the rounding control.
fn angle(value: Big, sign: bool, ctl: Control, de: u8) -> Outcome<Ext80> {
    let c = round_big(if sign { value.negated() } else { value }, Adj::Exact, ctl);
    done(c.value, c.flags | de, c.c1, ctl)
}

/// The side of the true value after the Big is subtracted from a constant.
fn flip(adj: Adj) -> Adj {
    match adj {
        Adj::JustBelow => Adj::JustAbove,
        Adj::JustAbove => Adj::JustBelow,
        Adj::Exact => Adj::Exact,
    }
}

/// FPATAN: `atan2(y, x)` (`x` is ST(0), `y` is ST(1)).
pub fn atan2(y: Ext80, x: Ext80, ctl: Control) -> Res<Ext80> {
    if let Some((value, flags)) = screen(&[y, x]) {
        return Some(done(value, flags, false, ctl));
    }
    let de = denormal(&[y, x]);
    let pi = big_pi();
    let half_pi = pi.scaled(-1);
    // y = +-infinity.
    if is_inf(y) {
        let value = match (is_inf(x), x.sign) {
            (false, _) => half_pi,
            (true, false) => pi.scaled(-2),
            (true, true) => pi.sub(pi.scaled(-2)),
        };
        return Some(angle(value, y.sign, ctl, de));
    }
    // y = +-0: zero for a positive x, pi for a negative one.
    if is_zero(y) {
        if x.sign {
            return Some(angle(pi, y.sign, ctl, de));
        }
        return Some(done(Ext80::zero(y.sign), de, false, ctl));
    }
    // y finite non-zero.
    if is_zero(x) {
        return Some(angle(half_pi, y.sign, ctl, de));
    }
    if is_inf(x) {
        if x.sign {
            return Some(angle(pi, y.sign, ctl, de));
        }
        return Some(done(Ext80::zero(y.sign), de, false, ctl));
    }
    let (yo, xo) = (finite(y)?, finite(x)?);
    let (ay, ax) = (yo.big().abs(), xo.big().abs());
    let ratio_swapped = ay.cmp_mag(&ax) == Ordering::Greater;
    let t = if ratio_swapped {
        ax.div(ay)
    } else {
        ay.div(ax)
    };
    // The result is the correctly rounded angle for every quotient: a tiny quotient is the angle
    // itself with the true value just below it (see `atan_unit_adj`).
    let (angle_t, adj) = super::atan_unit_adj(t);
    let (mut value, mut adj) = if ratio_swapped {
        (half_pi.sub(angle_t), flip(adj))
    } else {
        (angle_t, adj)
    };
    if xo.neg {
        value = pi.sub(value);
        adj = flip(adj);
    }
    if yo.neg {
        value = value.negated();
    }
    let c = round_big(value, adj, ctl);
    Some(computed(c, de, ctl, |v| v))
}
