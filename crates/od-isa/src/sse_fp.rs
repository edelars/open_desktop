//! General SSE floating-point core (S2-37), shared by the instruction forms that follow it (S2-38).
//!
//! The module is pure: it takes the two raw source vectors and the MXCSR value and returns the raw result
//! vector, the MXCSR flag bits to set and whether the instruction faults. It reads no CPU state, touches no
//! memory and knows no instruction encoding beyond the shape (packed or scalar, binary32 or binary64), so the
//! executor owns operand access, the CR0/CR4 gates and the exception vector. The exact, correctly rounded
//! values for all four rounding modes come from [`crate::binary_float`] (integer arithmetic on the raw
//! encodings; no host floating point, no `libm`, no `fesetround`), so the result never depends on the host.
//!
//! Semantics (Intel SDM edition 325462-093US):
//! - Vol. 1 §10.2.3 (MXCSR: sticky flags bits 0..5, DAZ bit 6, masks bits 7..12, RC bits 13..14, FTZ bit 15),
//!   §11.5.2 (conditions and masked responses), §11.5.3 (pre- and post-computation exceptions, masked and
//!   unmasked handling), §4.8.3.5 Table 4-8 (SSE NaN rules: the first source operand wins, a signaling NaN
//!   is quieted), §4.9.1 and §4.9.2 (exception conditions and priority).
//! - S2-55 adds ROUND* and DPPS/DPPD on the same lane core (Intel SDM Vol. 2B pp. 4-583..4-591, Vol. 2A pp. 3-277..3-281).
//! - Pre-computation exceptions (invalid, divide-by-zero, denormal operand) are detected on the sources
//!   before anything is computed; if one of them is unmasked the instruction faults, the destination is not
//!   written and the detected pre-computation flags are set. Post-computation exceptions (overflow,
//!   underflow, inexact) are detected on the rounded result; if one of them is unmasked the instruction
//!   faults and the destination is not written (§4.9.2: SSE does not update the destination).
//! - DAZ turns a denormal source into a zero of the same sign before the operation and suppresses the
//!   denormal-operand exception. FTZ turns a tiny result into a zero of the sign of the true result and sets
//!   UE and PE, only when the underflow exception is masked.
//! - Underflow is tiny-after-rounding (the result rounded to the destination precision with an unbounded
//!   exponent is nonzero and below the minimum normal); a masked underflow sets UE only if the result is
//!   also inexact, an unmasked one is reported for every nonzero tiny result.

use crate::binary_float::{
    Binary32, Binary64, BinaryClass, BinaryComparisonMode, BinaryComparisonRelation,
    RationalRoundingMode,
};
use crate::long_decode::{FmaForm, FmaKind, SseFpArithKind, SseFpMiscKind, SseFpShape};

/// MXCSR flag bits 0..5 (sticky): invalid, denormal operand, divide-by-zero, overflow, underflow, inexact.
pub(crate) const MXCSR_IE: u32 = 1 << 0;
pub(crate) const MXCSR_DE: u32 = 1 << 1;
pub(crate) const MXCSR_ZE: u32 = 1 << 2;
pub(crate) const MXCSR_OE: u32 = 1 << 3;
pub(crate) const MXCSR_UE: u32 = 1 << 4;
pub(crate) const MXCSR_PE: u32 = 1 << 5;
pub(crate) const MXCSR_DAZ: u32 = 1 << 6;
/// The six mask bits 7..12, in the order of the flag bits shifted left by 7.
const MXCSR_MASK_SHIFT: u32 = 7;
pub(crate) const MXCSR_FTZ: u32 = 1 << 15;
/// Bits 31:16 of MXCSR are reserved: LDMXCSR faults on them, so no architectural MXCSR carries them.
pub(crate) const MXCSR_RESERVED: u32 = 0xffff_0000;

/// The result of one arithmetic instruction on the raw operand vectors.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct FpOutcome {
    /// The destination vector. Equals the first source when `fault` is set (the destination is not written);
    /// for a scalar shape the bits above the element are the first source's.
    pub(crate) result: [u8; 16],
    /// MXCSR flag bits (0..5) to OR into MXCSR. Set also when `fault` is.
    pub(crate) flags: u32,
    /// An unmasked exception was detected: the instruction raises #XM (or #UD without CR4.OSXMMEXCPT).
    pub(crate) fault: bool,
}

/// One element's exact outcome before the MXCSR policy is applied.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Lane {
    bits: u64,
    /// IE, DE and ZE bits detected before the computation.
    pre: u32,
    overflow: bool,
    inexact: bool,
    /// Rounding to the destination precision with an unbounded exponent range lost information: the
    /// inexactness an unmasked overflow or underflow reports (the delivered result does not exist then).
    unbounded_inexact: bool,
    tiny: bool,
}

pub(crate) const fn rounding_mode(mxcsr: u32) -> RationalRoundingMode {
    match (mxcsr >> 13) & 3 {
        0 => RationalRoundingMode::NearestTiesEven,
        1 => RationalRoundingMode::TowardNegative,
        2 => RationalRoundingMode::TowardPositive,
        _ => RationalRoundingMode::TowardZero,
    }
}

/// Decoded finite binary32 operand of the fast lane: a 24-bit significand `A` with the value
/// `A · 2^(e − 23)`, `A ∈ [2^23, 2^24)` for a normal and `A ∈ (0, 2^23)` for a subnormal.
#[derive(Clone, Copy)]
struct FastFinite {
    sign: bool,
    /// The 24-bit significand: the implicit bit included for a normal, the raw fraction of a subnormal.
    significand: u32,
    /// The binary exponent of the value `significand · 2^(e − 23)`: `raw_exp − 127` for a normal
    /// (the raw biased exponent minus the bias), `−126` for a subnormal.
    e: i32,
}

impl FastFinite {
    fn decode(raw: u32) -> Option<Self> {
        let sign = raw >> 31 != 0;
        let biased = (raw >> 23) & 0xff;
        let fraction = raw & 0x007f_ffff;
        match biased {
            0xff => None, // Infinity or NaN: the model path handles the class rules.
            0 => {
                if fraction == 0 {
                    Some(Self {
                        sign,
                        significand: 0,
                        e: -126,
                    })
                } else {
                    Some(Self {
                        sign,
                        significand: fraction,
                        e: -126,
                    })
                }
            }
            biased => Some(Self {
                sign,
                significand: fraction | 0x0080_0000,
                e: i32::try_from(biased).expect("biased exponent fits i32") - 127,
            }),
        }
    }

    fn is_zero(&self) -> bool {
        self.significand == 0
    }
}

/// The exact fast lane of binary32 `Add`, `Sub` and `Mul` under the default MXCSR policy: rounding to
/// nearest ties even, DAZ clear and finite operands. It reproduces [`Binary32`]`::add_raw_result` and
/// siblings bit for bit with integer arithmetic alone; the motivation is the interpreter samples of
/// the Debian Geekbench run (2026-12-09, see docs/reports/S2_37_SSE_FP_FAST_LANE.md): the generic
/// model pipeline dominated the retired time of FP-heavy guests. Everything else (`Div`, `Sqrt`,
/// `Min`, `Max`, other rounding modes, DAZ, non-finite operands) returns `None` and the model path
/// runs.
///
/// The exact result of two binary32 values is representable in u64 arithmetic: an aligned sum has at
/// most 25 significant bits and a product at most 48. The flags follow `round_pack_quotient_bits`:
/// `unbounded_inexact` is the 24-bit precision rounding, the bounded `inexact` of a tiny result comes
/// from the denormal re-round of the exact value (tracked here as the exact numerator `m_num` of
/// `value · 2^149 = m_num / 2^m_den`), and the tie cases round to even.
fn arith_lane32_fast(kind: SseFpArithKind, lhs: u32, rhs: u32, mxcsr: u32) -> Option<Lane> {
    if !matches!(
        kind,
        SseFpArithKind::Add | SseFpArithKind::Sub | SseFpArithKind::Mul
    ) {
        return None;
    }
    if rounding_mode(mxcsr) != RationalRoundingMode::NearestTiesEven || mxcsr & MXCSR_DAZ != 0 {
        return None;
    }
    let left = FastFinite::decode(lhs)?;
    let right = FastFinite::decode(rhs)?;
    // Finite operands cannot be invalid or divide by zero; the denormal-operand flag is the one
    // pre-computation condition of these forms.
    let denormal_operand = left.significand != 0 && left.significand < 0x0080_0000
        || right.significand != 0 && right.significand < 0x0080_0000;
    let pre = if denormal_operand { MXCSR_DE } else { 0 };

    // The exact magnitude as `magnitude · 2^(e − 23)` with the sign of the result, plus the exact
    // numerator of `value · 2^149 = m_num / 2^m_den` for the denormal re-round of a tiny result.
    let (sign, e, magnitude, exact, m) = match kind {
        SseFpArithKind::Mul => {
            if left.is_zero() || right.is_zero() {
                // A product zero: the signed zero of the XOR sign.
                return Some(Lane {
                    bits: u64::from(u32::from(left.sign ^ right.sign) << 31),
                    pre,
                    overflow: false,
                    inexact: false,
                    unbounded_inexact: false,
                    tiny: false,
                });
            }
            let magnitude = u64::from(left.significand) * u64::from(right.significand);
            // `value · 2^149 = magnitude · 2^(ea + eb + 103)`.
            let m = (u128::from(magnitude), -(left.e + right.e + 103));
            (
                left.sign ^ right.sign,
                left.e + right.e - 23,
                magnitude,
                true,
                m,
            )
        }
        _ => {
            if left.is_zero() && right.is_zero() {
                // A zero result: Add keeps the common sign, Sub negates the right operand first.
                let sign = if kind == SseFpArithKind::Sub {
                    left.sign & !right.sign
                } else {
                    left.sign & right.sign
                };
                return Some(Lane {
                    bits: u64::from(u32::from(sign) << 31),
                    pre,
                    overflow: false,
                    inexact: false,
                    unbounded_inexact: false,
                    tiny: false,
                });
            }
            if left.is_zero() {
                // 0 ± x: the right operand with its sign (Sub negates it).
                let sign = if kind == SseFpArithKind::Sub {
                    !right.sign
                } else {
                    right.sign
                };
                return Some(finish_fast_lane_single(
                    sign,
                    right.significand,
                    right.e,
                    pre,
                ));
            }
            if right.is_zero() {
                // x ± 0 is x.
                return Some(finish_fast_lane_single(
                    left.sign,
                    left.significand,
                    left.e,
                    pre,
                ));
            }
            // Both operands are nonzero; `right` carries the Sub negation in its effective sign.
            let right_sign = right.sign ^ (kind == SseFpArithKind::Sub);
            let (large, small, large_sign, small_sign) = if left.e >= right.e {
                (left, right, left.sign, right_sign)
            } else {
                (right, left, right_sign, left.sign)
            };
            let gap = large.e - small.e;
            if gap >= 25 {
                // The small operand is below half an ulp of the large one (`B · 2^−gap < 2^24·2^−25`),
                // so the RN result is the large significand itself, inexact unless the small one is
                // zero; the tie and the carry are impossible. A large operand with a 24-bit
                // significand is a normal, so the result is never tiny and the denormal re-round of
                // this path never runs.
                let exact = small.is_zero();
                // `value · 2^149 = large.significand · 2^(large.e + 126)`; the result is never tiny
                // here (a normal large operand keeps the value at or above the minimum normal), so
                // the numerator is not read.
                let m = (u128::from(large.significand), -(large.e + 126));
                return Some(finish_fast_lane_magnitude(
                    large_sign,
                    large.e,
                    u64::from(large.significand),
                    exact,
                    pre,
                    m,
                ));
            }
            // The aligned sum is exact in one i64 (`A << gap ≤ 2^48`): the large operand shifts up
            // to the small exponent.
            let sum = (i64::from(large.significand) << gap) * if large_sign { -1 } else { 1 }
                + i64::from(small.significand) * if small_sign { -1 } else { 1 };
            if sum == 0 {
                // Exact cancellation: +0 in RN (the model: `mode == TowardNegative`).
                return Some(Lane {
                    bits: 0,
                    pre,
                    overflow: false,
                    inexact: false,
                    unbounded_inexact: false,
                    tiny: false,
                });
            }
            let sign = sum < 0;
            let magnitude = sum.unsigned_abs();
            // `value · 2^149 = magnitude · 2^(small.e + 126)`.
            let m = (u128::from(magnitude), -(small.e + 126));
            (sign, small.e, magnitude, true, m)
        }
    };
    debug_assert!(magnitude != 0);
    Some(finish_fast_lane_magnitude(
        sign, e, magnitude, exact, pre, m,
    ))
}

/// The [`Lane`] of a result whose exact value is one decoded operand (`x ± 0`, `0 ± x`): the
/// significand and the exponent of `significand · 2^(e − 23)` directly.
fn finish_fast_lane_single(sign: bool, significand: u32, e: i32, pre: u32) -> Lane {
    debug_assert!(significand != 0);
    // `value · 2^149 = significand · 2^(e + 126)`, the shift in `[0, 253]`; only a tiny result
    // (shift ≤ 22, the value below the minimum normal) reads the numerator.
    let shift = e + 126;
    debug_assert!(shift >= 0, "e {e}");
    let m = (u128::from(significand), -shift);
    let (r, e_result) = if significand < 1 << 23 {
        // Normalize the u32 significand to `[2^23, 2^24)`: the shift is its leading zeros minus 8.
        let shift = u32::from(significand.leading_zeros()) - 8;
        (
            u64::from(significand) << shift,
            e - i32::try_from(shift).expect("shift fits i32"),
        )
    } else {
        (u64::from(significand), e)
    };
    finish_fast_lane_at(sign, e_result, r, false, pre, m)
}

/// The [`Lane`] of a result with the exact magnitude `magnitude · 2^(e − 23)` (an add/sub of two
/// nonzero operands or a product). `exact` says the magnitude is the whole exact value; the
/// large-gap add/sub (a tiny operand below half an ulp) passes `false` — the magnitude is then the
/// large operand, the true value is `magnitude ± tiny` below half an ulp of it, the 24-bit rounding
/// lands on the magnitude and is inexact, and the result is never tiny (a normal large operand
/// keeps the value at or above the minimum normal), so `m_num`/`m_den` stay unused.
fn finish_fast_lane_magnitude(
    sign: bool,
    e: i32,
    magnitude: u64,
    exact: bool,
    pre: u32,
    m: (u128, i32),
) -> Lane {
    debug_assert!(magnitude != 0);
    // Round to 24 significant bits. Only an exact magnitude can drop bits: the dropped-operand
    // magnitude of the large-gap add/sub has at most 24.
    let significant_bits = 64 - u32::from(magnitude.leading_zeros());
    let (r, e_result, inexact_precision) = if significant_bits > 24 {
        debug_assert!(exact, "a dropped-operand magnitude has at most 24 bits");
        let drop = significant_bits - 24;
        let dropped = magnitude & ((1 << drop) - 1);
        let mut r = magnitude >> drop;
        if dropped > (1 << (drop - 1)) || (dropped == (1 << (drop - 1)) && r & 1 == 1) {
            r += 1;
        }
        let inexact = dropped != 0;
        if r == 1 << 24 {
            r >>= 1;
            return finish_fast_lane_at(
                sign,
                e + i32::try_from(drop).expect("drop fits i32") + 1,
                r,
                inexact,
                pre,
                m,
            );
        }
        (r, e + i32::try_from(drop).expect("drop fits i32"), inexact)
    } else {
        (magnitude, e, !exact)
    };
    finish_fast_lane_at(sign, e_result, r, inexact_precision, pre, m)
}

/// The [`Lane`] from the rounded significand `r` and the exact numerator `m_num / 2^m_den` of
/// `value · 2^149` (`r · 2^(e_result − 23)` equals the rounded value; the normalization of a
/// subnormal operand's magnitude is exact).
fn finish_fast_lane_at(
    sign: bool,
    e_result: i32,
    r: u64,
    inexact_precision: bool,
    pre: u32,
    m: (u128, i32),
) -> Lane {
    let sign_bits = u64::from(u32::from(sign)) << 31;
    debug_assert!(r != 0, "r = {r}");
    // Normalize to `[2^23, 2^24)` so `e_result` is the binary exponent of the value. The shift is
    // exact and keeps `r · 2^(e_result − 23)`; a magnitude below `2^23` is a subnormal operand's.
    let (r, e_result) = if r < 1 << 23 {
        let shift = 23 - (63 - u32::from(r.leading_zeros()));
        (
            r << shift,
            e_result - i32::try_from(shift).expect("shift fits i32"),
        )
    } else {
        (r, e_result)
    };
    if e_result > 127 {
        // Overflow (round-to-nearest delivers infinity); the bounded result is always inexact.
        // Only an exact magnitude reaches here: the dropped-operand magnitude of a large-gap
        // add/sub belongs to the large operand, whose exponent is in range.
        return Lane {
            bits: sign_bits | 0x7f80_0000,
            pre,
            overflow: true,
            inexact: true,
            unbounded_inexact: inexact_precision,
            tiny: false,
        };
    }
    if e_result < -126 {
        // Tiny: the delivered result is the denormal re-round of the exact value, `m_num / 2^m_den`
        // on the grid `m · 2^−149`, rounded to nearest ties even. A tiny result never comes from
        // the large-gap path, so the numerator is the whole exact value.
        let (m_num, m_den) = m;
        debug_assert!(m_num != 0, "a tiny result has a nonzero exact value");
        // The exact value on the denormal grid is `m_num · 2^(−m_den)`; `m_den ≥ 1` for a tiny
        // result (the exact value is below the minimum normal), so the integer part is a right
        // shift. A denominator of 49 or more drops the whole numerator below the first half-ulp.
        let (m, inexact) = if m_den >= 49 {
            (0u64, m_num != 0)
        } else if m_den <= 0 {
            // The exact value is a whole grid point (an operand passed through, or a product on
            // the grid): no rounding. The invariant: only the single-operand path reaches here,
            // with `m_den = −(e + 126) ≥ −22` for a tiny result (the value below the minimum
            // normal), so the shift is bounded well below the numerator width.
            let shift = u32::try_from(-m_den).expect("the shift fits u32");
            debug_assert!(
                shift <= 64,
                "the numerator shift of a tiny result is {shift}"
            );
            let value = m_num << shift;
            (
                u64::try_from(value).expect("a tiny result is below 2^23"),
                false,
            )
        } else {
            let dropped = m_num & ((1u128 << m_den) - 1);
            let mut m = (m_num >> m_den) as u64;
            let halfway = 1u128 << (m_den - 1);
            if dropped > halfway || (dropped == halfway && m & 1 == 1) {
                m += 1;
            }
            (m, dropped != 0)
        };
        let bits = if m >= 1 << 23 {
            // The re-round reaches the minimum normal.
            sign_bits | (1 << 23)
        } else {
            sign_bits | m
        };
        return Lane {
            bits,
            pre,
            overflow: false,
            inexact,
            unbounded_inexact: inexact_precision,
            tiny: true,
        };
    }
    let biased = u64::try_from(i64::from(e_result) + 127).expect("e_result in the biased range");
    debug_assert!((1 << 23..1 << 24).contains(&r), "r = {r}");
    Lane {
        bits: sign_bits | (biased << 23) | (r & 0x007f_ffff),
        pre,
        overflow: false,
        inexact: inexact_precision,
        unbounded_inexact: inexact_precision,
        tiny: false,
    }
}

/// The 64-bit lanes have no fast path: an aligned sum needs 54 bits and a product 106, past one `u64`.
fn no_fast_lane64(_kind: SseFpArithKind, _lhs: u64, _rhs: u64, _mxcsr: u32) -> Option<Lane> {
    None
}

macro_rules! arith_lane {
    ($name:ident, $slow:ident, $float:ident, $bits:ty, $sign:expr, $fast:ident) => {
        fn $name(kind: SseFpArithKind, lhs: $bits, rhs: $bits, mxcsr: u32) -> Lane {
            if let Some(lane) = $fast(kind, lhs, rhs, mxcsr) {
                return lane;
            }
            $slow(kind, lhs, rhs, mxcsr)
        }
        fn $slow(kind: SseFpArithKind, lhs: $bits, rhs: $bits, mxcsr: u32) -> Lane {
            let mode = rounding_mode(mxcsr);
            // DAZ: a denormal source is a zero of the same sign before anything else happens.
            let source = |bits: $bits| {
                if mxcsr & MXCSR_DAZ != 0
                    && $float::from_bits(bits).class() == BinaryClass::Subnormal
                {
                    bits & $sign
                } else {
                    bits
                }
            };
            let (lhs, rhs) = (source(lhs), source(rhs));
            let (left, right) = ($float::from_bits(lhs), $float::from_bits(rhs));
            let nan = |class| matches!(class, BinaryClass::QuietNaN | BinaryClass::SignalingNaN);
            let (left_class, right_class) = (left.class(), right.class());
            // SQRT works on the second source alone: the first source takes no part in any exception.
            let uses_left = kind != SseFpArithKind::Sqrt;
            let (bits, invalid, divide_by_zero, overflow, inexact, unbounded_inexact, tiny) =
                match kind {
                    SseFpArithKind::Add | SseFpArithKind::Sub | SseFpArithKind::Mul => {
                        let result = match kind {
                            SseFpArithKind::Add => $float::add_raw_result(left, right, mode),
                            SseFpArithKind::Sub => $float::subtract_raw_result(left, right, mode),
                            _ => $float::multiply_raw_result(left, right, mode),
                        };
                        (
                            result.value().to_bits(),
                            result.invalid_operation(),
                            false,
                            result.overflow(),
                            result.inexact(),
                            result.unbounded_inexact(),
                            result.tiny_after_precision_rounding(),
                        )
                    }
                    SseFpArithKind::Sqrt => {
                        let result = $float::sqrt_raw_result(right, mode);
                        (
                            result.value().to_bits(),
                            result.invalid_operation(),
                            false,
                            result.overflow(),
                            result.inexact(),
                            result.unbounded_inexact(),
                            result.tiny_after_precision_rounding(),
                        )
                    }
                    SseFpArithKind::Min | SseFpArithKind::Max => {
                        // The second source is the result when either operand is a NaN (an SNaN is not
                        // quieted) or the operands compare equal; a NaN, quiet or signaling, is invalid.
                        let result = if kind == SseFpArithKind::Min {
                            $float::min_sse_raw_result(left, right)
                        } else {
                            $float::max_sse_raw_result(left, right)
                        };
                        (
                            result.value().to_bits(),
                            result.invalid_operation(),
                            false,
                            false,
                            false,
                            false,
                            false,
                        )
                    }
                    SseFpArithKind::AddSub | SseFpArithKind::HAdd | SseFpArithKind::HSub => {
                        unreachable!("the caller resolves these to Add or Sub for each element")
                    }
                    SseFpArithKind::Div => {
                        let result = $float::divide_raw_result(left, right, mode);
                        (
                            result.value().to_bits(),
                            result.invalid_operation(),
                            result.divide_by_zero(),
                            result.overflow(),
                            result.inexact(),
                            result.unbounded_inexact(),
                            result.tiny_after_precision_rounding(),
                        )
                    }
                };
            // A NaN operand is handled before any lower-priority condition (Vol. 1 §4.9.2), and an invalid
            // operation (priority 3 with divide-by-zero) before the denormal-operand exception (priority 4).
            let denormal = !(uses_left && nan(left_class))
                && !nan(right_class)
                && !invalid
                && !divide_by_zero
                && (uses_left && left_class == BinaryClass::Subnormal
                    || right_class == BinaryClass::Subnormal);
            Lane {
                bits: u64::from(bits),
                pre: if invalid { MXCSR_IE } else { 0 }
                    | if divide_by_zero { MXCSR_ZE } else { 0 }
                    | if denormal { MXCSR_DE } else { 0 },
                overflow,
                inexact,
                unbounded_inexact,
                tiny,
            }
        }
    };
}

/// The post-computation response to one lane (see the module documentation): the delivered bits, the flags it
/// contributes and whether an unmasked overflow or underflow stops the instruction (the unmasked precision
/// exception is decided by the caller from the final flags, as it faults after the masked response).
struct Settled {
    bits: u64,
    flags: u32,
    fault: bool,
}

/// A lane whose overflow or underflow is unmasked reports OE or UE and, as the precision flag, the inexactness
/// of the unbounded-exponent rounding (no bounded result exists). Any other lane gets the masked response:
/// FTZ, the flags and the delivered result.
fn settle(lane: &Lane, masks: u32, mxcsr: u32, sign: u64) -> Settled {
    let overflow_masked = masks & MXCSR_OE != 0;
    let underflow_masked = masks & MXCSR_UE != 0;
    let flush = mxcsr & MXCSR_FTZ != 0 && underflow_masked;
    let mut bits = lane.bits;
    let mut flags = 0;
    if (lane.overflow && !overflow_masked) || (lane.tiny && !underflow_masked) {
        flags |= if lane.overflow { MXCSR_OE } else { MXCSR_UE };
        if lane.unbounded_inexact {
            flags |= MXCSR_PE;
        }
        return Settled {
            bits,
            flags,
            fault: true,
        };
    }
    if lane.overflow {
        flags |= MXCSR_OE;
    }
    if lane.tiny && flush {
        bits &= sign;
        flags |= MXCSR_UE | MXCSR_PE;
    } else if lane.tiny && lane.inexact {
        flags |= MXCSR_UE;
    }
    if lane.inexact {
        flags |= MXCSR_PE;
    }
    Settled {
        bits,
        flags,
        fault: false,
    }
}

arith_lane!(
    arith_lane32,
    arith_lane32_slow,
    Binary32,
    u32,
    1 << 31,
    arith_lane32_fast
);
arith_lane!(
    arith_lane64,
    arith_lane64_slow,
    Binary64,
    u64,
    1 << 63,
    no_fast_lane64
);

/// Executes `kind` on `destination` (first source) and `source` (second source) under `mxcsr`.
///
/// S2-54: the SSE3 packed forms (ADDSUB, HADD, HSUB) run the same lane arithmetic with a different pairing of
/// the source elements (see the loop below); their exceptions, flags and MXCSR policy are those of ADD and SUB.
///
/// For a scalar shape only element 0 is computed and the bits above it are the first source's; the bits of
/// `source` above the element are ignored. `mxcsr` must not carry reserved bits (the caller refuses such a
/// value).
pub(crate) fn arith(
    kind: SseFpArithKind,
    shape: SseFpShape,
    destination: [u8; 16],
    source: [u8; 16],
    mxcsr: u32,
) -> FpOutcome {
    debug_assert_eq!(mxcsr & MXCSR_RESERVED, 0);
    let (width, count) = match shape {
        SseFpShape::Packed32 => (4, 4),
        SseFpShape::Packed64 => (8, 2),
        SseFpShape::Scalar32 => (4, 1),
        SseFpShape::Scalar64 => (8, 1),
    };
    let element = |vector: &[u8; 16], index: usize| {
        let mut raw = [0u8; 8];
        raw[..width].copy_from_slice(&vector[index * width..(index + 1) * width]);
        u64::from_le_bytes(raw)
    };
    let mut lanes = [None; 4];
    for (index, slot) in lanes.iter_mut().enumerate().take(count) {
        // The operands and the operation of each result element. The horizontal forms combine the two
        // elements of an adjacent pair (the pairs of the destination fill the low half of the result, those of
        // the source the high half): HADD is `low + high`, HSUB `low - high`. The SDM pseudocode writes HADD with
        // the high element first (`SRC1[63:32] + SRC1[31:0]`); the order here deliberately differs from that text,
        // because the hardware takes the low element as the first operand (checked on the oracle), and the first
        // operand decides which NaN wins. Precondition: HAdd/HSub only come with a packed shape (count is 2 or 4,
        // so `half` is at least 1); the decoder never builds them with a scalar shape, and `index % half` would
        // divide by zero for a hand-built scalar one.
        // ADDSUB subtracts in the even elements and adds in the odd ones.
        let (kind, lhs, rhs) = match kind {
            SseFpArithKind::HAdd | SseFpArithKind::HSub => {
                let half = count / 2;
                let vector = if index < half { &destination } else { &source };
                let pair = (index % half) * 2;
                let operation = if kind == SseFpArithKind::HAdd {
                    SseFpArithKind::Add
                } else {
                    SseFpArithKind::Sub
                };
                (operation, element(vector, pair), element(vector, pair + 1))
            }
            SseFpArithKind::AddSub => (
                if index % 2 == 0 {
                    SseFpArithKind::Sub
                } else {
                    SseFpArithKind::Add
                },
                element(&destination, index),
                element(&source, index),
            ),
            kind => (kind, element(&destination, index), element(&source, index)),
        };
        *slot = Some(if shape.is_double() {
            arith_lane64(kind, lhs, rhs, mxcsr)
        } else {
            arith_lane32(kind, lhs as u32, rhs as u32, mxcsr)
        });
    }
    commit(lanes, width, shape.is_double(), destination, mxcsr)
}

/// TURBO_NEON_DIRECT N2: one fused lane (`±(a*b) ± c`) to a [`Lane`], mirroring the slow
/// arithmetic lane: DAZ zeroes subnormal operands first, the denormal-operand flag is
/// suppressed by any NaN operand or an invalid operation (Vol. 1 §4.9.2 priorities).
fn fma_lane32(kind: FmaKind, a: u32, b: u32, c: u32, mxcsr: u32) -> Lane {
    let mode = rounding_mode(mxcsr);
    let source = |bits: u32| {
        if mxcsr & MXCSR_DAZ != 0 && Binary32::from_bits(bits).class() == BinaryClass::Subnormal {
            bits & (1 << 31)
        } else {
            bits
        }
    };
    let (a, b, c) = (source(a), source(b), source(c));
    let (fa, fb, fc) = (
        Binary32::from_bits(a),
        Binary32::from_bits(b),
        Binary32::from_bits(c),
    );
    let (neg_product, neg_addend) = match kind {
        FmaKind::Fmadd => (false, false),
        FmaKind::Fmsub => (false, true),
        FmaKind::Fnmadd => (true, false),
        FmaKind::Fnmsub => (true, true),
        FmaKind::Fmaddsub | FmaKind::Fmsubadd => {
            unreachable!("alternating forms are selected per lane")
        }
    };
    let result = Binary32::fma_raw_result(fa, fb, fc, mode, neg_product, neg_addend);
    let nan = |value: Binary32| {
        matches!(
            value.class(),
            BinaryClass::QuietNaN | BinaryClass::SignalingNaN
        )
    };
    let denormal = !nan(fa)
        && !nan(fb)
        && !nan(fc)
        && !result.invalid_operation()
        && [fa, fb, fc]
            .iter()
            .any(|value| value.class() == BinaryClass::Subnormal);
    Lane {
        bits: u64::from(result.value().to_bits()),
        pre: if result.invalid_operation() {
            MXCSR_IE
        } else {
            0
        } | if denormal { MXCSR_DE } else { 0 },
        overflow: result.overflow(),
        inexact: result.inexact(),
        unbounded_inexact: result.unbounded_inexact(),
        tiny: result.tiny_after_precision_rounding(),
    }
}

/// TURBO_NEON_DIRECT N2: the binary64 twin of [`fma_lane32`].
fn fma_lane64(kind: FmaKind, a: u64, b: u64, c: u64, mxcsr: u32) -> Lane {
    let mode = rounding_mode(mxcsr);
    let source = |bits: u64| {
        if mxcsr & MXCSR_DAZ != 0 && Binary64::from_bits(bits).class() == BinaryClass::Subnormal {
            bits & (1 << 63)
        } else {
            bits
        }
    };
    let (a, b, c) = (source(a), source(b), source(c));
    let (fa, fb, fc) = (
        Binary64::from_bits(a),
        Binary64::from_bits(b),
        Binary64::from_bits(c),
    );
    let (neg_product, neg_addend) = match kind {
        FmaKind::Fmadd => (false, false),
        FmaKind::Fmsub => (false, true),
        FmaKind::Fnmadd => (true, false),
        FmaKind::Fnmsub => (true, true),
        FmaKind::Fmaddsub | FmaKind::Fmsubadd => {
            unreachable!("alternating forms are selected per lane")
        }
    };
    let result = Binary64::fma_raw_result(fa, fb, fc, mode, neg_product, neg_addend);
    let nan = |value: Binary64| {
        matches!(
            value.class(),
            BinaryClass::QuietNaN | BinaryClass::SignalingNaN
        )
    };
    let denormal = !nan(fa)
        && !nan(fb)
        && !nan(fc)
        && !result.invalid_operation()
        && [fa, fb, fc]
            .iter()
            .any(|value| value.class() == BinaryClass::Subnormal);
    Lane {
        bits: result.value().to_bits(),
        pre: if result.invalid_operation() {
            MXCSR_IE
        } else {
            0
        } | if denormal { MXCSR_DE } else { 0 },
        overflow: result.overflow(),
        inexact: result.inexact(),
        unbounded_inexact: result.unbounded_inexact(),
        tiny: result.tiny_after_precision_rounding(),
    }
}

/// TURBO_NEON_DIRECT N2: one 128-bit lane of an FMA3 form (`destination` is ModRM.reg,
/// `src1` is VEX.vvvv, `source` is the r/m operand), with the same MXCSR policy as
/// [`arith`]. For a scalar shape only element 0 is computed.
pub(crate) fn fma(
    kind: FmaKind,
    form: FmaForm,
    shape: SseFpShape,
    destination: [u8; 16],
    src1: [u8; 16],
    source: [u8; 16],
    mxcsr: u32,
) -> FpOutcome {
    debug_assert_eq!(mxcsr & MXCSR_RESERVED, 0);
    let (width, count) = match shape {
        SseFpShape::Packed32 => (4, 4),
        SseFpShape::Packed64 => (8, 2),
        SseFpShape::Scalar32 => (4, 1),
        SseFpShape::Scalar64 => (8, 1),
    };
    let element = |vector: &[u8; 16], index: usize| {
        let mut raw = [0u8; 8];
        raw[..width].copy_from_slice(&vector[index * width..(index + 1) * width]);
        u64::from_le_bytes(raw)
    };
    let mut lanes = [None; 4];
    for (index, slot) in lanes.iter_mut().enumerate().take(count) {
        let (dst, s1, src) = (
            element(&destination, index),
            element(&src1, index),
            element(&source, index),
        );
        let (a, b, c) = match form {
            FmaForm::Form132 => (dst, src, s1),
            FmaForm::Form213 => (s1, dst, src),
            FmaForm::Form231 => (s1, src, dst),
        };
        let lane_kind = match kind {
            FmaKind::Fmaddsub if index % 2 == 0 => FmaKind::Fmsub,
            FmaKind::Fmaddsub => FmaKind::Fmadd,
            FmaKind::Fmsubadd if index % 2 == 0 => FmaKind::Fmadd,
            FmaKind::Fmsubadd => FmaKind::Fmsub,
            kind => kind,
        };
        *slot = Some(if shape.is_double() {
            fma_lane64(lane_kind, a, b, c, mxcsr)
        } else {
            fma_lane32(lane_kind, a as u32, b as u32, c as u32, mxcsr)
        });
    }
    commit(lanes, width, shape.is_double(), destination, mxcsr)
}

/// VCVTPH2PS widens half subnormals exactly, ignoring DAZ and without DE;
/// signaling NaNs raise invalid and are quieted.
fn cvt_ph2ps_lane(half: u16, _mxcsr: u32) -> Lane {
    let sign = u32::from(half >> 15) << 31;
    let exp = (half >> 10) & 0x1f;
    let frac = u32::from(half & 0x3ff);
    let is_nan = exp == 31 && frac != 0;
    let pre = if is_nan && frac >> 9 == 0 {
        MXCSR_IE
    } else {
        0
    };
    let bits = if exp == 31 {
        if frac == 0 {
            sign | (0xff << 23)
        } else {
            // NaN with the payload shifted into the single fraction (quieted).
            sign | (0xff << 23) | ((frac << 13) | (1 << 22))
        }
    } else if exp == 0 {
        if frac == 0 {
            sign
        } else {
            let p = 31 - frac.leading_zeros() as i32;
            sign | (((p + 103) as u32) << 23) | ((frac << (23 - p)) & 0x7f_ffff)
        }
    } else {
        sign | (((exp + 112) as u32) << 23) | (frac << 13)
    };
    Lane {
        bits: u64::from(bits),
        pre,
        overflow: false,
        inexact: false,
        unbounded_inexact: false,
        tiny: false,
    }
}

/// TURBO_NEON_DIRECT N3: one single→half lane (CVTPS2PH) with the imm8 rounding mode
/// (0 nearest-even, 1 toward −∞, 2 toward +∞, 3 toward zero). Overflow follows the
/// mode (infinity or maximum finite); underflow is tiny-and-inexact at half precision.
fn cvt_ps2ph_lane(single: u32, imm: u8, mxcsr: u32) -> Lane {
    let sign = single >> 31;
    let value = if mxcsr & MXCSR_DAZ != 0
        && Binary32::from_bits(single).class() == BinaryClass::Subnormal
    {
        single & (1 << 31)
    } else {
        single
    };
    let f = Binary32::from_bits(value);
    let class = f.class();
    let nan = matches!(class, BinaryClass::QuietNaN | BinaryClass::SignalingNaN);
    let frac = single & 0x7f_ffff;
    if nan {
        let invalid = class == BinaryClass::SignalingNaN;
        return Lane {
            bits: u64::from((sign << 15) | 0x7c00 | ((frac >> 13) | 0x200)),
            pre: if invalid { MXCSR_IE } else { 0 },
            overflow: false,
            inexact: false,
            unbounded_inexact: false,
            tiny: false,
        };
    }
    let pre = if class == BinaryClass::Subnormal {
        MXCSR_DE
    } else {
        0
    };
    if class == BinaryClass::Infinity {
        return Lane {
            bits: u64::from((sign << 15) | 0x7c00),
            pre,
            overflow: false,
            inexact: false,
            unbounded_inexact: false,
            tiny: false,
        };
    }
    if class == BinaryClass::Zero {
        return Lane {
            bits: u64::from(sign << 15),
            pre,
            overflow: false,
            inexact: false,
            unbounded_inexact: false,
            tiny: false,
        };
    }
    let finite = f.normalize_finite().expect("finite operand");
    let sig = u128::from(finite.significand());
    let exp = finite.exponent();
    // Round the normalized 64-bit significand to the half precision at this exponent:
    // normal halves keep 11 bits (drop `shift`), subnormal halves drop more.
    let shift: u32 = if exp >= -14 {
        53
    } else {
        (53 + (-14 - exp)) as u32
    };
    let (kept, rem_nonzero, rem_cmp_half) = if shift >= 128 {
        (0u128, true, core::cmp::Ordering::Less)
    } else {
        let kept = sig >> shift;
        let rem = sig & ((1u128 << shift) - 1);
        let tie = 1u128 << (shift - 1);
        let cmp = rem.cmp(&tie);
        (kept, rem != 0, cmp)
    };
    let imm = if imm & 4 != 0 {
        ((mxcsr >> 13) & 3) as u8
    } else {
        imm & 3
    };
    let increment = match imm {
        0 => {
            rem_cmp_half == core::cmp::Ordering::Greater
                || (rem_cmp_half == core::cmp::Ordering::Equal && kept & 1 == 1)
        }
        1 => sign == 1 && rem_nonzero,
        2 => sign == 0 && rem_nonzero,
        _ => false,
    };
    let kept = kept + u128::from(increment);
    let inexact = rem_nonzero;
    if exp >= -14 {
        // Rounding carry out of the 11-bit significand bumps the exponent.
        let (e, kept) = if kept >= 0x800 {
            (exp + 1, kept >> 1)
        } else {
            (exp, kept)
        };
        if e > 15 {
            let to_inf = match imm {
                0 => true,
                1 => sign == 1,
                2 => sign == 0,
                _ => false,
            };
            return Lane {
                bits: u64::from((sign << 15) | if to_inf { 0x7c00 } else { 0x7bff }),
                pre,
                overflow: true,
                inexact: true,
                unbounded_inexact: inexact,
                tiny: false,
            };
        }
        Lane {
            bits: (u64::from(sign) << 15) | (((e + 15) as u64) << 10) | (kept as u64 & 0x3ff),
            pre,
            overflow: false,
            inexact,
            unbounded_inexact: inexact,
            tiny: false,
        }
    } else {
        // Subnormal (or zero) half result; kept == 0x400 is the smallest normal.
        Lane {
            bits: (u64::from(sign) << 15) | (kept as u64),
            pre,
            overflow: false,
            inexact,
            unbounded_inexact: inexact,
            tiny: kept < 0x400,
        }
    }
}

/// TURBO_NEON_DIRECT N3: `commit` at half element width (sign mask is bit 15).
fn commit16<const N: usize>(
    lanes: [Option<Lane>; N],
    destination: [u8; 16],
    mxcsr: u32,
) -> FpOutcome {
    let masks = mxcsr >> MXCSR_MASK_SHIFT & 0x3f;
    let pre = lanes
        .iter()
        .flatten()
        .fold(0, |flags, lane| flags | lane.pre);
    if pre & !masks != 0 {
        return FpOutcome {
            result: destination,
            flags: pre,
            fault: true,
        };
    }
    let mut flags = pre;
    let mut fault = false;
    let mut result = destination;
    for (index, lane) in lanes.iter().enumerate() {
        let Some(lane) = lane else { break };
        // VCVTPS2PH ignores MXCSR.FTZ, including for inexact subnormals.
        let settled = settle(lane, masks, mxcsr & !MXCSR_FTZ, 1 << 15);
        flags |= settled.flags;
        if settled.fault {
            fault = true;
            continue;
        }
        result[index * 2..(index + 1) * 2].copy_from_slice(&(settled.bits as u16).to_le_bytes());
    }
    let fault = fault || flags & MXCSR_PE != 0 && masks & MXCSR_PE == 0;
    FpOutcome {
        result: if fault { destination } else { result },
        flags,
        fault,
    }
}

/// TURBO_NEON_DIRECT N3: four half→single conversions from the low 64 bits of `source`.
pub(crate) fn cvt_ph2ps(source: [u8; 16], mxcsr: u32) -> FpOutcome {
    debug_assert_eq!(mxcsr & MXCSR_RESERVED, 0);
    let mut lanes = [None; 4];
    for (index, slot) in lanes.iter_mut().enumerate() {
        let half = u16::from_le_bytes(source[index * 2..index * 2 + 2].try_into().unwrap());
        *slot = Some(cvt_ph2ps_lane(half, mxcsr));
    }
    commit(lanes, 4, false, [0; 16], mxcsr)
}

/// TURBO_NEON_DIRECT N3: four single→half conversions from `source` (the low 128 bits
/// become the low 64 bits of the result; the rest is zero) under imm8 rounding `imm`.
pub(crate) fn cvt_ps2ph(source: [u8; 16], imm: u8, mxcsr: u32) -> FpOutcome {
    debug_assert_eq!(mxcsr & MXCSR_RESERVED, 0);
    let mut lanes = [None; 4];
    for (index, slot) in lanes.iter_mut().enumerate() {
        let single = u32::from_le_bytes(source[index * 4..index * 4 + 4].try_into().unwrap());
        *slot = Some(cvt_ps2ph_lane(single, imm, mxcsr));
    }
    commit16(lanes, [0; 16], mxcsr)
}

/// Convert both halves together so unmasked pre-computation exceptions suppress
/// later flags from all eight elements, including the other 128-bit lane.
pub(crate) fn cvt_ps2ph_256(low: [u8; 16], high: [u8; 16], imm: u8, mxcsr: u32) -> FpOutcome {
    let mut lanes = [None; 8];
    for (index, slot) in lanes.iter_mut().enumerate() {
        let source = if index < 4 { &low } else { &high };
        let offset = (index % 4) * 4;
        let single = u32::from_le_bytes(source[offset..offset + 4].try_into().unwrap());
        *slot = Some(cvt_ps2ph_lane(single, imm, mxcsr));
    }
    commit16(lanes, [0; 16], mxcsr)
}

/// Applies the MXCSR policy to the per-element outcomes and assembles the destination (shared by every
/// form of this module). `width` is the element size in bytes; `lanes` holds the computed elements, `None`
/// past the element count.
fn commit(
    lanes: [Option<Lane>; 4],
    width: usize,
    double: bool,
    destination: [u8; 16],
    mxcsr: u32,
) -> FpOutcome {
    let masks = mxcsr >> MXCSR_MASK_SHIFT & 0x3f;
    // Pre-computation exceptions: all detected ones set their flags; an unmasked one stops the instruction.
    let pre = lanes
        .iter()
        .flatten()
        .fold(0, |flags, lane| flags | lane.pre);
    if pre & !masks != 0 {
        return FpOutcome {
            result: destination,
            flags: pre,
            fault: true,
        };
    }
    // Post-computation exceptions on the rounded results, lane by lane. A lane whose overflow or underflow is
    // unmasked stops the instruction and reports OE or UE and, as the precision flag, the inexactness of the
    // unbounded-exponent rounding (no bounded result exists). Any other lane gets the masked response: the
    // flags and the delivered result; the masked precision flag then faults the instruction only if PE is
    // unmasked.
    let sign = if double { 1u64 << 63 } else { 1 << 31 };
    let mut flags = pre;
    let mut fault = false;
    let mut result = destination;
    for (index, lane) in lanes.iter().enumerate() {
        let Some(lane) = lane else { break };
        let settled = settle(lane, masks, mxcsr, sign);
        flags |= settled.flags;
        if settled.fault {
            fault = true;
            continue;
        }
        result[index * width..(index + 1) * width]
            .copy_from_slice(&settled.bits.to_le_bytes()[..width]);
    }
    let fault = fault || flags & MXCSR_PE != 0 && masks & MXCSR_PE == 0;
    FpOutcome {
        result: if fault { destination } else { result },
        flags,
        fault,
    }
}
macro_rules! compare_lane {
    ($name:ident, $float:ident, $bits:ty, $sign:expr) => {
        /// The relation of one pair and its pre-computation flags under DAZ. `signaling`: a quiet NaN is an
        /// invalid operand too (COMISS, and the LT/LE/NLT/NLE predicates), otherwise only a signaling NaN is.
        /// The denormal-operand exception needs two numbers: a NaN operand takes priority over it.
        fn $name(
            signaling: bool,
            lhs: $bits,
            rhs: $bits,
            mxcsr: u32,
        ) -> (BinaryComparisonRelation, u32) {
            let source = |bits: $bits| {
                if mxcsr & MXCSR_DAZ != 0
                    && $float::from_bits(bits).class() == BinaryClass::Subnormal
                {
                    bits & $sign
                } else {
                    bits
                }
            };
            let (left, right) = (
                $float::from_bits(source(lhs)),
                $float::from_bits(source(rhs)),
            );
            let result = $float::compare_raw(
                left,
                right,
                if signaling {
                    BinaryComparisonMode::Signaling
                } else {
                    BinaryComparisonMode::Quiet
                },
            );
            let relation = result.relation();
            let denormal = relation != BinaryComparisonRelation::Unordered
                && (left.class() == BinaryClass::Subnormal
                    || right.class() == BinaryClass::Subnormal);
            (
                relation,
                if result.invalid_operation() {
                    MXCSR_IE
                } else {
                    0
                } | if denormal { MXCSR_DE } else { 0 },
            )
        }
    };
}

compare_lane!(compare_lane32, Binary32, u32, 1 << 31);
compare_lane!(compare_lane64, Binary64, u64, 1 << 63);

/// Whether the VEX CMP predicate (imm8[4:0]) holds for a relation. Legacy SSE callers pass only 0–7.
fn predicate_holds(predicate: u8, relation: BinaryComparisonRelation) -> bool {
    use BinaryComparisonRelation::{Equal, Greater, Less, Unordered};
    match predicate & 0x1f {
        0 | 16 => relation == Equal,
        8 | 24 => matches!(relation, Equal | Unordered),
        1 | 17 => relation == Less,
        2 | 18 => matches!(relation, Less | Equal),
        3 | 19 => relation == Unordered,
        4 | 20 => relation != Equal,
        5 | 21 => relation != Less,
        6 | 22 => !matches!(relation, Less | Equal),
        7 | 23 => relation != Unordered,
        9 | 25 => matches!(relation, Less | Unordered),
        10 | 26 => matches!(relation, Less | Equal | Unordered),
        11 | 27 => false,
        12 | 28 => matches!(relation, Less | Greater),
        13 | 29 => matches!(relation, Greater | Equal),
        14 | 30 => relation == Greater,
        15 | 31 => true,
        _ => unreachable!("predicate is masked to five bits"),
    }
}

/// Whether the VCMP predicate signals invalid for a quiet NaN operand. Every predicate signals for an SNaN;
/// the `_S` forms below also signal for a QNaN.
const fn predicate_signals(predicate: u8) -> bool {
    matches!(
        predicate & 0x1f,
        1 | 2 | 5 | 6 | 9 | 10 | 13 | 14 | 16 | 19 | 20 | 23 | 24 | 27 | 28 | 31
    )
}

/// The instruction forms outside the four arithmetic operations that write a vector: CMPPS/CMPPD/CMPSS/CMPSD
/// (legacy `immediate` bits 2:0 or VEX bits 4:0 select the predicate; the caller refuses reserved high bits), CVTDQ2PS, CVTPS2DQ
/// and CVTTPS2DQ (`shape` is the packed binary32 shape: the elements are 32 bits wide in both formats).
/// S2-37 (remainder): CVTPS2PD, CVTPD2PS, CVTSS2SD and CVTSD2SS (`shape` is the one the prefix selects, see
/// [`convert`]) and RCPPS, RCPSS, RSQRTPS and RSQRTSS (see [`reciprocal`]).
pub(crate) fn misc(
    kind: SseFpMiscKind,
    shape: SseFpShape,
    destination: [u8; 16],
    source: [u8; 16],
    immediate: u8,
    mxcsr: u32,
) -> FpOutcome {
    debug_assert_eq!(mxcsr & MXCSR_RESERVED, 0);
    match kind {
        SseFpMiscKind::Roundps
        | SseFpMiscKind::Roundpd
        | SseFpMiscKind::Roundss
        | SseFpMiscKind::Roundsd => return round(shape, destination, source, immediate, mxcsr),
        SseFpMiscKind::Dpps | SseFpMiscKind::Dppd => {
            return dot_product(shape, destination, source, immediate, mxcsr);
        }
        SseFpMiscKind::Cvtps2pd
        | SseFpMiscKind::Cvtpd2ps
        | SseFpMiscKind::Cvtss2sd
        | SseFpMiscKind::Cvtsd2ss
        | SseFpMiscKind::Cvtdq2pd
        | SseFpMiscKind::Cvtpd2dq
        | SseFpMiscKind::Cvttpd2dq
        | SseFpMiscKind::Cvtpi2ps
        | SseFpMiscKind::Cvtpi2pd
        | SseFpMiscKind::Cvtps2pi
        | SseFpMiscKind::Cvttps2pi
        | SseFpMiscKind::Cvtpd2pi
        | SseFpMiscKind::Cvttpd2pi => return convert(kind, destination, source, mxcsr),
        SseFpMiscKind::Rcp | SseFpMiscKind::Rsqrt => {
            return reciprocal(kind, shape, destination, source, mxcsr);
        }
        _ => {}
    }
    let (width, count) = match shape {
        SseFpShape::Packed32 => (4, 4),
        SseFpShape::Packed64 => (8, 2),
        SseFpShape::Scalar32 => (4, 1),
        SseFpShape::Scalar64 => (8, 1),
    };
    let element = |vector: &[u8; 16], index: usize| {
        let mut raw = [0u8; 8];
        raw[..width].copy_from_slice(&vector[index * width..(index + 1) * width]);
        u64::from_le_bytes(raw)
    };
    let mut lanes = [None; 4];
    for (index, slot) in lanes.iter_mut().enumerate().take(count) {
        let (lhs, rhs) = (element(&destination, index), element(&source, index));
        *slot = Some(match kind {
            SseFpMiscKind::Cmp => compare_mask_lane(shape.is_double(), immediate, lhs, rhs, mxcsr),
            SseFpMiscKind::Cvtdq2ps => {
                let converted =
                    Binary32::from_i64(i64::from(rhs as u32 as i32), rounding_mode(mxcsr));
                Lane {
                    bits: u64::from(converted.value().to_bits()),
                    pre: 0,
                    overflow: false,
                    inexact: converted.inexact(),
                    unbounded_inexact: false,
                    tiny: false,
                }
            }
            SseFpMiscKind::Cvtps2dq | SseFpMiscKind::Cvttps2dq => {
                let mode = if kind == SseFpMiscKind::Cvttps2dq {
                    RationalRoundingMode::TowardZero
                } else {
                    rounding_mode(mxcsr)
                };
                float_to_int_lane(rhs, (false, false), mode, mxcsr)
            }
            SseFpMiscKind::Comi | SseFpMiscKind::Ucomi => {
                unreachable!("COMISS and UCOMISS write EFLAGS: see compare_flags")
            }
            SseFpMiscKind::Cvtps2pd
            | SseFpMiscKind::Cvtpd2ps
            | SseFpMiscKind::Cvtss2sd
            | SseFpMiscKind::Cvtsd2ss
            | SseFpMiscKind::Cvtdq2pd
            | SseFpMiscKind::Cvtpd2dq
            | SseFpMiscKind::Cvttpd2dq
            | SseFpMiscKind::Cvtpi2ps
            | SseFpMiscKind::Cvtpi2pd
            | SseFpMiscKind::Cvtps2pi
            | SseFpMiscKind::Cvttps2pi
            | SseFpMiscKind::Cvtpd2pi
            | SseFpMiscKind::Cvttpd2pi
            | SseFpMiscKind::Roundps
            | SseFpMiscKind::Roundpd
            | SseFpMiscKind::Roundss
            | SseFpMiscKind::Roundsd
            | SseFpMiscKind::Dpps
            | SseFpMiscKind::Dppd
            | SseFpMiscKind::Rcp
            | SseFpMiscKind::Rsqrt => unreachable!("handled above"),
        });
    }
    commit(lanes, width, shape.is_double(), destination, mxcsr)
}

/// DAZ: a denormal source is a zero of the same sign (the denormal-operand exception is not reported then).
fn daz32(bits: u32, mxcsr: u32) -> u32 {
    if mxcsr & MXCSR_DAZ != 0 && Binary32::from_bits(bits).class() == BinaryClass::Subnormal {
        bits & (1 << 31)
    } else {
        bits
    }
}

fn daz64(bits: u64, mxcsr: u32) -> u64 {
    if mxcsr & MXCSR_DAZ != 0 && Binary64::from_bits(bits).class() == BinaryClass::Subnormal {
        bits & (1 << 63)
    } else {
        bits
    }
}

/// One CVTPS2PD/CVTSS2SD element: the exact widening of a binary32. A signaling NaN is quieted and invalid, a
/// denormal source (without DAZ) is a denormal operand; nothing rounds.
fn widen_lane(bits: u32, mxcsr: u32) -> Lane {
    let class = Binary32::from_bits(bits).class();
    let widened = Binary64::widen_from_binary32(Binary32::from_bits(daz32(bits, mxcsr)));
    let denormal = class == BinaryClass::Subnormal && mxcsr & MXCSR_DAZ == 0;
    Lane {
        bits: widened.value().to_bits(),
        pre: if widened.invalid_operation() {
            MXCSR_IE
        } else {
            0
        } | if denormal { MXCSR_DE } else { 0 },
        overflow: false,
        inexact: false,
        unbounded_inexact: false,
        tiny: false,
    }
}

/// One CVTPD2PS/CVTSD2SS element: the binary64 rounded to binary32 under MXCSR.RC (overflow, underflow and
/// precision as for the arithmetic forms; a NaN keeps the top 23 bits of its payload, a signaling NaN is quieted
/// and invalid).
fn narrow_lane(bits: u64, mxcsr: u32) -> Lane {
    let class = Binary64::from_bits(bits).class();
    let narrowed = Binary32::narrow_from_binary64(
        Binary64::from_bits(daz64(bits, mxcsr)),
        rounding_mode(mxcsr),
    );
    let denormal = class == BinaryClass::Subnormal && mxcsr & MXCSR_DAZ == 0;
    Lane {
        bits: u64::from(narrowed.value().to_bits()),
        pre: if narrowed.invalid_operation() {
            MXCSR_IE
        } else {
            0
        } | if denormal { MXCSR_DE } else { 0 },
        overflow: narrowed.overflow(),
        inexact: narrowed.inexact(),
        unbounded_inexact: narrowed.unbounded_inexact(),
        tiny: narrowed.tiny_after_precision_rounding(),
    }
}

/// CVTPS2PD (two low binary32 of `source` to a binary64 pair), CVTPD2PS (a binary64 pair to two binary32 in the
/// low half, the high half zero), CVTSS2SD and CVTSD2SS (element 0 only, the bits above the result element are the
/// destination's). Intel SDM Vol. 2A CVTPD2PS pp. 3-219..3-222, CVTPS2PD pp. 3-228..3-230, CVTSD2SS pp. 3-234..3-235,
/// CVTSS2SD pp. 3-240..3-241. Exceptions: CVTPS2PD and CVTSS2SD invalid and denormal only; CVTPD2PS and CVTSD2SS also
/// overflow, underflow and precision.
fn convert(kind: SseFpMiscKind, destination: [u8; 16], source: [u8; 16], mxcsr: u32) -> FpOutcome {
    let low32 = |index: usize| {
        u32::from_le_bytes(
            source[index * 4..index * 4 + 4]
                .try_into()
                .expect("four bytes"),
        )
    };
    let low64 = |index: usize| {
        u64::from_le_bytes(
            source[index * 8..index * 8 + 8]
                .try_into()
                .expect("eight bytes"),
        )
    };
    let mut lanes = [None; 4];
    // `width` and `double` describe the destination elements (the FTZ sign and the lane stride).
    let (width, double) = match kind {
        SseFpMiscKind::Cvtps2pd => {
            lanes[0] = Some(widen_lane(low32(0), mxcsr));
            lanes[1] = Some(widen_lane(low32(1), mxcsr));
            (8, true)
        }
        SseFpMiscKind::Cvtss2sd => {
            lanes[0] = Some(widen_lane(low32(0), mxcsr));
            (8, true)
        }
        SseFpMiscKind::Cvtpd2ps => {
            lanes[0] = Some(narrow_lane(low64(0), mxcsr));
            lanes[1] = Some(narrow_lane(low64(1), mxcsr));
            (4, false)
        }
        SseFpMiscKind::Cvtsd2ss => {
            lanes[0] = Some(narrow_lane(low64(0), mxcsr));
            (4, false)
        }
        // CVTDQ2PD: the two low signed doublewords, converted exactly (no flag exists).
        SseFpMiscKind::Cvtdq2pd => {
            lanes[0] = Some(int_to_float_lane(i64::from(low32(0) as i32), true, mxcsr));
            lanes[1] = Some(int_to_float_lane(i64::from(low32(1) as i32), true, mxcsr));
            (8, true)
        }
        // CVTPD2DQ / CVTTPD2DQ: the two binary64 to signed doublewords in the low half. CVTPD2PI / CVTTPD2PI give the
        // same two doublewords; the executor takes them from the low half of the result for the MMX register.
        SseFpMiscKind::Cvtpd2dq
        | SseFpMiscKind::Cvttpd2dq
        | SseFpMiscKind::Cvtpd2pi
        | SseFpMiscKind::Cvttpd2pi => {
            let mode = if matches!(kind, SseFpMiscKind::Cvttpd2dq | SseFpMiscKind::Cvttpd2pi) {
                RationalRoundingMode::TowardZero
            } else {
                rounding_mode(mxcsr)
            };
            lanes[0] = Some(float_to_int_lane(low64(0), (true, false), mode, mxcsr));
            lanes[1] = Some(float_to_int_lane(low64(1), (true, false), mode, mxcsr));
            (4, false)
        }
        // CVTPS2PI / CVTTPS2PI: the two low binary32 to signed doublewords (the MMX register is the low half).
        SseFpMiscKind::Cvtps2pi | SseFpMiscKind::Cvttps2pi => {
            let mode = if kind == SseFpMiscKind::Cvttps2pi {
                RationalRoundingMode::TowardZero
            } else {
                rounding_mode(mxcsr)
            };
            lanes[0] = Some(float_to_int_lane(
                u64::from(low32(0)),
                (false, false),
                mode,
                mxcsr,
            ));
            lanes[1] = Some(float_to_int_lane(
                u64::from(low32(1)),
                (false, false),
                mode,
                mxcsr,
            ));
            (4, false)
        }
        // CVTPI2PS: the two signed doublewords of the MMX source to two binary32 in the low half; the high half of the
        // destination is kept. CVTPI2PD: to two binary64 (exact).
        SseFpMiscKind::Cvtpi2ps => {
            lanes[0] = Some(int_to_float_lane(i64::from(low32(0) as i32), false, mxcsr));
            lanes[1] = Some(int_to_float_lane(i64::from(low32(1) as i32), false, mxcsr));
            (4, false)
        }
        SseFpMiscKind::Cvtpi2pd => {
            lanes[0] = Some(int_to_float_lane(i64::from(low32(0) as i32), true, mxcsr));
            lanes[1] = Some(int_to_float_lane(i64::from(low32(1) as i32), true, mxcsr));
            (8, true)
        }
        _ => unreachable!("convert handles the precision and the packed integer conversions"),
    };
    // CVTPD2PS, CVTPD2DQ and CVTTPD2DQ write the whole destination: the high quadword becomes zero.
    let mut base = destination;
    if matches!(
        kind,
        SseFpMiscKind::Cvtpd2ps
            | SseFpMiscKind::Cvtpd2dq
            | SseFpMiscKind::Cvttpd2dq
            | SseFpMiscKind::Cvtpd2pi
            | SseFpMiscKind::Cvttpd2pi
    ) {
        base[8..].fill(0);
    }
    let mut outcome = commit(lanes, width, double, base, mxcsr);
    if outcome.fault {
        outcome.result = destination;
    }
    outcome
}

/// One signed-integer-to-binary lane (CVTDQ2PD, CVTSI2SS, CVTSI2SD): `value` rounded to binary64 (`double`) or
/// binary32 under MXCSR.RC. Only the precision flag can arise: a binary32 holds every magnitude of a 64-bit
/// integer without overflow, and a binary64 holds every 32-bit one exactly.
fn int_to_float_lane(value: i64, double: bool, mxcsr: u32) -> Lane {
    let (bits, inexact) = if double {
        let converted = Binary64::from_i64(value, rounding_mode(mxcsr));
        (converted.value().to_bits(), converted.inexact())
    } else {
        let converted = Binary32::from_i64(value, rounding_mode(mxcsr));
        (u64::from(converted.value().to_bits()), converted.inexact())
    };
    Lane {
        bits,
        pre: 0,
        overflow: false,
        inexact,
        unbounded_inexact: false,
        tiny: false,
    }
}
/// One floating-point-to-signed-integer lane (CVTPS2DQ, CVTTPS2DQ, CVTPD2DQ, CVTTPD2DQ, CVT[T]SS2SI,
/// CVT[T]SD2SI): `bits` is a binary64 (`double`) or binary32 source; `wide` selects a 64-bit result, else the
/// result is 32 bits (zero-extended in the lane). A NaN or an out-of-range value is the integer indefinite
/// value and invalid. DAZ: a denormal source is a zero of the same sign, and none of these instructions reports
/// a denormal-operand exception (SDM: "Invalid, Precision").
fn float_to_int_lane(
    bits: u64,
    (double, wide): (bool, bool),
    mode: RationalRoundingMode,
    mxcsr: u32,
) -> Lane {
    let (value, invalid, inexact) = match (double, wide) {
        (false, false) => {
            let converted = Binary32::from_bits(daz32(bits as u32, mxcsr)).to_i32(mode);
            (
                u64::from(*converted.value() as u32),
                converted.invalid_operation(),
                converted.inexact(),
            )
        }
        (false, true) => {
            let converted = Binary32::from_bits(daz32(bits as u32, mxcsr)).to_i64(mode);
            (
                *converted.value() as u64,
                converted.invalid_operation(),
                converted.inexact(),
            )
        }
        (true, false) => {
            let converted = Binary64::from_bits(daz64(bits, mxcsr)).to_i32(mode);
            (
                u64::from(*converted.value() as u32),
                converted.invalid_operation(),
                converted.inexact(),
            )
        }
        (true, true) => {
            let converted = Binary64::from_bits(daz64(bits, mxcsr)).to_i64(mode);
            (
                *converted.value() as u64,
                converted.invalid_operation(),
                converted.inexact(),
            )
        }
    };
    Lane {
        bits: value,
        pre: if invalid { MXCSR_IE } else { 0 },
        overflow: false,
        inexact,
        unbounded_inexact: false,
        tiny: false,
    }
}

/// The outcome of CVTSS2SI, CVTTSS2SI, CVTSD2SI or CVTTSD2SI: the integer for the general register (the 32-bit
/// result in the low half, zero above), the MXCSR flag bits to OR in and whether an unmasked exception faults
/// (the register is not written then).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct IntOutcome {
    pub(crate) value: u64,
    pub(crate) flags: u32,
    pub(crate) fault: bool,
}

/// CVTSS2SI, CVTTSS2SI (`double` false) and CVTSD2SI, CVTTSD2SI (`double` true) (Intel SDM Vol. 2A pp. 3-232,
/// 3-242, 3-253, 3-255): element 0 of `source` to a 32-bit (`wide` false) or 64-bit signed integer, rounded by
/// MXCSR.RC or, for `truncate`, toward zero. `mxcsr` must not carry reserved bits.
pub(crate) fn float_to_int(
    (double, wide, truncate): (bool, bool, bool),
    source: [u8; 16],
    mxcsr: u32,
) -> IntOutcome {
    debug_assert_eq!(mxcsr & MXCSR_RESERVED, 0);
    let bits = if double {
        u64::from_le_bytes(source[..8].try_into().expect("eight bytes"))
    } else {
        u64::from(u32::from_le_bytes(
            source[..4].try_into().expect("four bytes"),
        ))
    };
    let mode = if truncate {
        RationalRoundingMode::TowardZero
    } else {
        rounding_mode(mxcsr)
    };
    let lane = float_to_int_lane(bits, (double, wide), mode, mxcsr);
    let outcome = commit(
        [Some(lane), None, None, None],
        if wide { 8 } else { 4 },
        false,
        [0; 16],
        mxcsr,
    );
    IntOutcome {
        value: u64::from_le_bytes(outcome.result[..8].try_into().expect("eight bytes")),
        flags: outcome.flags,
        fault: outcome.fault,
    }
}

/// CVTSI2SS (`double` false) and CVTSI2SD (`double` true) (Intel SDM Vol. 2A pp. 3-236, 3-238): the signed
/// `value` (already sign-extended from 32 or 64 bits) becomes element 0 of `destination`; the bits above the
/// element are kept. Only the precision exception exists. `mxcsr` must not carry reserved bits.
pub(crate) fn int_to_float(
    double: bool,
    destination: [u8; 16],
    value: i64,
    mxcsr: u32,
) -> FpOutcome {
    debug_assert_eq!(mxcsr & MXCSR_RESERVED, 0);
    commit(
        [
            Some(int_to_float_lane(value, double, mxcsr)),
            None,
            None,
            None,
        ],
        if double { 8 } else { 4 },
        double,
        destination,
        mxcsr,
    )
}
/// RCPPS, RCPSS, RSQRTPS and RSQRTSS (Intel SDM Vol. 2B RCPPS pp. 4-538..4-539, RCPSS pp. 4-540..4-541, RSQRTPS
/// pp. 4-594..4-595, RSQRTSS pp. 4-596..4-597): approximations with a relative error of at most 1.5 * 2^-12. The
/// value of each lane is the deterministic reference of [`Binary32::reciprocal_sse_raw`] and
/// [`Binary32::reciprocal_sqrt_sse_raw`] (ISSUE-025: not a claim of bit equality with the hardware table); a
/// denormal source is a zero whatever DAZ says, MXCSR.RC and FTZ do not matter, and no exception or flag exists.
/// For the scalar shape the bits above element 0 are the destination's.
fn reciprocal(
    kind: SseFpMiscKind,
    shape: SseFpShape,
    destination: [u8; 16],
    source: [u8; 16],
    mxcsr: u32,
) -> FpOutcome {
    let count = if shape.is_packed() { 4 } else { 1 };
    let mut lanes = [None; 4];
    for (index, slot) in lanes.iter_mut().enumerate().take(count) {
        let operand = Binary32::from_bits(u32::from_le_bytes(
            source[index * 4..index * 4 + 4]
                .try_into()
                .expect("four bytes"),
        ));
        let result = if kind == SseFpMiscKind::Rcp {
            operand.reciprocal_sse_raw()
        } else {
            operand.reciprocal_sqrt_sse_raw()
        };
        *slot = Some(Lane {
            bits: u64::from(result.to_bits()),
            pre: 0,
            overflow: false,
            inexact: false,
            unbounded_inexact: false,
            tiny: false,
        });
    }
    commit(lanes, 4, false, destination, mxcsr)
}

/// One CMPxx element: an all-ones or all-zero mask of the element width.
fn compare_mask_lane(double: bool, predicate: u8, lhs: u64, rhs: u64, mxcsr: u32) -> Lane {
    let signaling = predicate_signals(predicate);
    let (relation, pre) = if double {
        compare_lane64(signaling, lhs, rhs, mxcsr)
    } else {
        compare_lane32(signaling, lhs as u32, rhs as u32, mxcsr)
    };
    let ones = if double {
        u64::MAX
    } else {
        u64::from(u32::MAX)
    };
    Lane {
        bits: if predicate_holds(predicate, relation) {
            ones
        } else {
            0
        },
        pre,
        overflow: false,
        inexact: false,
        unbounded_inexact: false,
        tiny: false,
    }
}
/// EFLAGS bits CF, PF, ZF (the only ones COMISS/UCOMISS set from the comparison).
pub(crate) const EFLAGS_CF: u64 = 1 << 0;
pub(crate) const EFLAGS_PF: u64 = 1 << 2;
pub(crate) const EFLAGS_ZF: u64 = 1 << 6;
/// The six arithmetic flags COMISS/UCOMISS define: OF, SF, AF are cleared, ZF, PF, CF come from the relation.
pub(crate) const EFLAGS_COMPARE_MASK: u64 = 0x8d5;

/// The result of COMISS/COMISD/UCOMISS/UCOMISD.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct CompareOutcome {
    /// The new value of the six arithmetic flags (EFLAGS bits in [`EFLAGS_COMPARE_MASK`]); only meaningful when
    /// `fault` is not set (EFLAGS is not updated then).
    pub(crate) eflags: u64,
    /// MXCSR flag bits to OR into MXCSR (also when `fault` is set).
    pub(crate) flags: u32,
    /// An unmasked invalid-operation or denormal-operand exception was detected.
    pub(crate) fault: bool,
}

/// COMISS/COMISD (`ordered`: a quiet NaN signals invalid) and UCOMISS/UCOMISD on the low element of
/// `destination` (operand 1) and `source` (operand 2). Unordered sets ZF, PF, CF; greater clears all three;
/// less sets CF; equal sets ZF.
pub(crate) fn compare_flags(
    ordered: bool,
    double: bool,
    destination: [u8; 16],
    source: [u8; 16],
    mxcsr: u32,
) -> CompareOutcome {
    debug_assert_eq!(mxcsr & MXCSR_RESERVED, 0);
    let low = |vector: &[u8; 16]| {
        let mut raw = [0u8; 8];
        raw.copy_from_slice(&vector[..8]);
        u64::from_le_bytes(raw)
    };
    let (lhs, rhs) = (low(&destination), low(&source));
    let (relation, flags) = if double {
        compare_lane64(ordered, lhs, rhs, mxcsr)
    } else {
        compare_lane32(ordered, lhs as u32, rhs as u32, mxcsr)
    };
    let masks = mxcsr >> MXCSR_MASK_SHIFT & 0x3f;
    let eflags = match relation {
        BinaryComparisonRelation::Unordered => EFLAGS_ZF | EFLAGS_PF | EFLAGS_CF,
        BinaryComparisonRelation::Greater => 0,
        BinaryComparisonRelation::Less => EFLAGS_CF,
        BinaryComparisonRelation::Equal => EFLAGS_ZF,
    };
    CompareOutcome {
        eflags,
        flags,
        fault: flags & !masks != 0,
    }
}
/// Intel SDM Vol. 2B ROUNDPS/ROUNDPD/ROUNDSS/ROUNDSD pp. 4-583..4-591 (S2-55): the rounding mode is MXCSR.RC
/// when imm8[2] = 1 and imm8[1:0] otherwise (the same encoding as RC); imm8[3] = 1 suppresses the precision
/// exception whatever the MXCSR precision mask says.
fn round_mode(imm8: u8, mxcsr: u32) -> RationalRoundingMode {
    if imm8 & 4 != 0 {
        rounding_mode(mxcsr)
    } else {
        rounding_mode(u32::from(imm8 & 3) << 13)
    }
}

/// Rounds a finite encoding to an integral value in the given mode: the encoding of the result (a zero keeps
/// the sign of the source) and whether the rounding discarded a nonzero fraction. Integer arithmetic on the
/// raw fields only. `frac_bits` is 23 or 52.
fn round_to_integral(bits: u64, frac_bits: u32, mode: RationalRoundingMode) -> (u64, bool) {
    let exp_bits = if frac_bits == 23 { 8 } else { 11 };
    let bias = (1i32 << (exp_bits - 1)) - 1;
    let sign_mask = 1u64 << (frac_bits + exp_bits);
    let sign = bits & sign_mask != 0;
    let exponent = ((bits >> frac_bits) & ((1 << exp_bits) - 1)) as i32;
    let fraction = bits & ((1 << frac_bits) - 1);
    let (significand, unbiased) = if exponent == 0 {
        (fraction, 1 - bias)
    } else {
        (fraction | (1 << frac_bits), exponent - bias)
    };
    // The value is significand * 2^(unbiased - frac_bits): at or above 2^frac_bits it is integral already.
    if significand == 0 || unbiased >= frac_bits as i32 {
        return (bits, false);
    }
    // At 120 or more discarded bits the value is below one half whatever the exact shift is.
    let shift = (frac_bits as i32 - unbiased).min(120) as u32;
    let significand = u128::from(significand);
    let integral = significand >> shift;
    let remainder = significand & ((1u128 << shift) - 1);
    let half = 1u128 << (shift - 1);
    let inexact = remainder != 0;
    let up = match mode {
        RationalRoundingMode::NearestTiesEven => {
            remainder > half || (remainder == half && integral & 1 == 1)
        }
        RationalRoundingMode::TowardNegative => sign && inexact,
        RationalRoundingMode::TowardPositive => !sign && inexact,
        RationalRoundingMode::TowardZero => false,
    };
    let integral = integral + u128::from(up);
    let sign_bits = if sign { sign_mask } else { 0 };
    if integral == 0 {
        return (sign_bits, inexact);
    }
    // integral <= 2^frac_bits, so the leading bit is at most at frac_bits.
    let leading = 127 - integral.leading_zeros();
    let mantissa = ((integral << (frac_bits - leading)) as u64) & ((1 << frac_bits) - 1);
    let exponent = u64::from(leading) + bias as u64;
    (sign_bits | (exponent << frac_bits) | mantissa, inexact)
}

/// One ROUND* lane: the delivered bits, the invalid-operation flag (a signaling NaN, which is quieted) and
/// the precision candidate (the rounding discarded a fraction). Denormal is never signaled; DAZ turns a
/// denormal source into a zero of the same sign before the rounding. Infinities, zeros and quiet NaNs are
/// returned unchanged.
fn round_lane(bits: u64, double: bool, imm8: u8, mxcsr: u32) -> (u64, bool, bool) {
    let (frac_bits, quiet) = if double {
        (52, 1u64 << 51)
    } else {
        (23, 1 << 22)
    };
    let class = if double {
        Binary64::from_bits(bits).class()
    } else {
        Binary32::from_bits(u32::try_from(bits).expect("a binary32 lane")).class()
    };
    match class {
        BinaryClass::SignalingNaN => (bits | quiet, true, false),
        BinaryClass::QuietNaN | BinaryClass::Infinity | BinaryClass::Zero => (bits, false, false),
        BinaryClass::Subnormal if mxcsr & MXCSR_DAZ != 0 => (
            bits & (1 << (frac_bits + if double { 11 } else { 8 })),
            false,
            false,
        ),
        _ => {
            let (rounded, inexact) = round_to_integral(bits, frac_bits, round_mode(imm8, mxcsr));
            (rounded, false, inexact)
        }
    }
}

/// ROUNDPS/ROUNDPD (packed) and ROUNDSS/ROUNDSD (scalar, the bits above the element are the destination's;
/// `source` supplies the element). Invalid (signaling NaN) and precision are the only exceptions; the
/// precision exception exists only when imm8[3] = 0. An unmasked exception leaves the destination unchanged
/// and sets the detected flags.
pub(crate) fn round(
    shape: SseFpShape,
    destination: [u8; 16],
    source: [u8; 16],
    imm8: u8,
    mxcsr: u32,
) -> FpOutcome {
    debug_assert_eq!(mxcsr & MXCSR_RESERVED, 0);
    let width = if shape.is_double() { 8 } else { 4 };
    let count = if shape.is_packed() { 16 / width } else { 1 };
    let masks = mxcsr >> MXCSR_MASK_SHIFT & 0x3f;
    let mut result = destination;
    let mut flags = 0;
    let mut precision = false;
    for index in 0..count {
        let mut raw = [0u8; 8];
        raw[..width].copy_from_slice(&source[index * width..(index + 1) * width]);
        let (bits, invalid, inexact) =
            round_lane(u64::from_le_bytes(raw), shape.is_double(), imm8, mxcsr);
        if invalid {
            flags |= MXCSR_IE;
        }
        precision |= inexact && imm8 & 8 == 0;
        result[index * width..(index + 1) * width].copy_from_slice(&bits.to_le_bytes()[..width]);
    }
    // The invalid operation is a pre-computation exception: unmasked, it stops the instruction before the
    // precision exception is evaluated, so only IE is reported (confirmed against hardware).
    if flags & !masks != 0 {
        return FpOutcome {
            result: destination,
            flags,
            fault: true,
        };
    }
    if precision {
        flags |= MXCSR_PE;
    }
    let fault = flags & !masks != 0;
    FpOutcome {
        result: if fault { destination } else { result },
        flags,
        fault,
    }
}
/// DPPS and DPPD (Intel SDM Vol. 2A pp. 3-277..3-281): the products selected by imm8[7:4] (DPPS) or
/// imm8[5:4] (DPPD) are multiplied, the others are +0.0; the products are summed pairwise (DPPS: (0+1)+(2+3))
/// and the sum is broadcast to the elements selected by imm8[3:0] (DPPD: imm8[1:0]), the others become +0.0.
/// Every multiply and add is one IEEE operation of the general core under the MXCSR (rounding, DAZ, FTZ,
/// masks).
fn fp_dot_stage<const N: usize>(
    operations: &[Option<(SseFpArithKind, u64, u64)>; N],
    double: bool,
    mxcsr: u32,
    sign: u64,
    flags: &mut u32,
    fault: &mut bool,
) -> [u64; N] {
    let masks = mxcsr >> MXCSR_MASK_SHIFT & 0x3f;
    let mut out = [0; N];
    if *fault {
        return out;
    }
    let mut lanes = [None; N];
    let mut pre = 0;
    for (slot, operation) in lanes.iter_mut().zip(operations) {
        if let Some((kind, lhs, rhs)) = *operation {
            let lane = if double {
                arith_lane64(kind, lhs, rhs, mxcsr)
            } else {
                arith_lane32(kind, lhs as u32, rhs as u32, mxcsr)
            };
            pre |= lane.pre;
            *slot = Some(lane);
        }
    }
    *flags |= pre;
    if pre & !masks != 0 {
        *fault = true;
        return out;
    }
    for (index, lane) in lanes.iter().enumerate() {
        if let Some(lane) = lane {
            let settled = settle(lane, masks, mxcsr, sign);
            *flags |= settled.flags;
            *fault |= settled.fault;
            out[index] = settled.bits;
        }
    }
    *fault |= *flags & MXCSR_PE != 0 && masks & MXCSR_PE == 0;
    out
}

pub(crate) fn dot_product(
    shape: SseFpShape,
    destination: [u8; 16],
    source: [u8; 16],
    imm8: u8,
    mxcsr: u32,
) -> FpOutcome {
    debug_assert_eq!(mxcsr & MXCSR_RESERVED, 0);
    debug_assert!(shape.is_packed());
    let double = shape.is_double();
    let width = if double { 8 } else { 4 };
    let count = 16 / width;
    let sign = if double { 1u64 << 63 } else { 1 << 31 };
    let (mut flags, mut fault) = (0, false);
    // One stage of the datapath: the operations of a stage are independent. The pre-computation exceptions of
    // all of them are gathered first and, unmasked, stop the instruction with only those flags; then the
    // masked or unmasked responses of all of them (an unmasked overflow, underflow or precision exception
    // stops the instruction before the next stage, which then reports nothing). Confirmed against hardware.
    let mut stage = |operations: &[Option<(SseFpArithKind, u64, u64)>; 4]| -> [u64; 4] {
        fp_dot_stage(operations, double, mxcsr, sign, &mut flags, &mut fault)
    };
    let element = |vector: &[u8; 16], index: usize| {
        let mut raw = [0u8; 8];
        raw[..width].copy_from_slice(&vector[index * width..(index + 1) * width]);
        u64::from_le_bytes(raw)
    };
    let mut multiplies = [None; 4];
    for (index, operation) in multiplies.iter_mut().enumerate().take(count) {
        if imm8 >> (4 + index) & 1 != 0 {
            *operation = Some((
                SseFpArithKind::Mul,
                element(&destination, index),
                element(&source, index),
            ));
        }
    }
    let products = stage(&multiplies);
    let add = SseFpArithKind::Add;
    // The sum feeding the low half of the destination and the one feeding the high half are separate adders
    // with swapped operands; the results differ only in which NaN wins (the first operand), which is
    // implementation specific in the SDM. Orders confirmed against hardware: DPPD adds (t0, t1) for the low
    // element and (t1, t0) for the high one; DPPS adds the pairs as (p1, p0) and (p3, p2), then (pair01,
    // pair23) for the low elements and (pair23, pair01) for the high ones.
    let (low_total, high_total) = if double {
        let sums = stage(&[
            Some((add, products[0], products[1])),
            Some((add, products[1], products[0])),
            None,
            None,
        ]);
        (sums[0], sums[1])
    } else {
        let pairs = stage(&[
            Some((add, products[1], products[0])),
            Some((add, products[3], products[2])),
            None,
            None,
        ]);
        let sums = stage(&[
            Some((add, pairs[0], pairs[1])),
            Some((add, pairs[1], pairs[0])),
            None,
            None,
        ]);
        (sums[0], sums[1])
    };
    let mut result = [0u8; 16];
    for index in 0..count {
        if imm8 >> index & 1 != 0 {
            let total = if index < count / 2 {
                low_total
            } else {
                high_total
            };
            result[index * width..(index + 1) * width]
                .copy_from_slice(&total.to_le_bytes()[..width]);
        }
    }
    FpOutcome {
        result: if fault { destination } else { result },
        flags,
        fault,
    }
}

/// VDPPS ymm: both 128-bit dot products share each exception-priority stage.
/// Products in both halves are settled before either half's pairwise sums run.
pub(crate) fn dot_product_ymm(
    destination: [[u8; 16]; 2],
    source: [[u8; 16]; 2],
    imm8: u8,
    mxcsr: u32,
) -> ([u8; 16], [u8; 16], u32, bool) {
    debug_assert_eq!(mxcsr & MXCSR_RESERVED, 0);
    let sign = 1u64 << 31;
    let mut flags = 0;
    let mut fault = false;
    let element = |vector: &[u8; 16], index: usize| {
        u32::from_le_bytes(vector[index * 4..index * 4 + 4].try_into().unwrap()) as u64
    };
    let mut products = [None; 8];
    for half in 0..2 {
        for i in 0..4 {
            if imm8 >> (4 + i) & 1 != 0 {
                products[half * 4 + i] = Some((
                    SseFpArithKind::Mul,
                    element(&destination[half], i),
                    element(&source[half], i),
                ));
            }
        }
    }
    let products = fp_dot_stage(&products, false, mxcsr, sign, &mut flags, &mut fault);
    let mut pair_ops = [None; 4];
    for half in 0..2 {
        let base = half * 4;
        pair_ops[half * 2] = Some((SseFpArithKind::Add, products[base + 1], products[base]));
        pair_ops[half * 2 + 1] =
            Some((SseFpArithKind::Add, products[base + 3], products[base + 2]));
    }
    let pairs = fp_dot_stage(&pair_ops, false, mxcsr, sign, &mut flags, &mut fault);
    let sums = fp_dot_stage(
        &[
            Some((SseFpArithKind::Add, pairs[0], pairs[1])),
            Some((SseFpArithKind::Add, pairs[1], pairs[0])),
            Some((SseFpArithKind::Add, pairs[2], pairs[3])),
            Some((SseFpArithKind::Add, pairs[3], pairs[2])),
        ],
        false,
        mxcsr,
        sign,
        &mut flags,
        &mut fault,
    );
    let mut result = [[0u8; 16]; 2];
    for half in 0..2 {
        for i in 0..4 {
            if imm8 >> i & 1 != 0 {
                result[half][i * 4..i * 4 + 4]
                    .copy_from_slice(&sums[half * 2 + i / 2].to_le_bytes()[..4]);
            }
        }
    }
    if fault {
        result = destination;
    }
    (result[0], result[1], flags, fault)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::binary_float::{Binary32, BinaryClass, RationalRoundingMode};

    #[test]
    fn vdpps_ymm_prioritizes_high_half_pre_exception_over_low_half_product_post_exception() {
        let pack = |values: [f32; 4]| {
            let mut bytes = [0; 16];
            for (i, value) in values.into_iter().enumerate() {
                bytes[i * 4..i * 4 + 4].copy_from_slice(&value.to_bits().to_le_bytes());
            }
            bytes
        };
        let destination = [
            pack([3.0e38, 0.0, 0.0, 0.0]),
            pack([f32::from_bits(0x7f80_0001), 0.0, 0.0, 0.0]),
        ];
        let source = [pack([2.0, 0.0, 0.0, 0.0]), pack([1.0, 0.0, 0.0, 0.0])];
        let mxcsr = 0x1f80 & !((1 << 7) | (1 << 10));
        let (low, high, flags, fault) = dot_product_ymm(destination, source, 0x11, mxcsr);
        assert!(fault);
        assert_eq!(flags, MXCSR_IE);
        assert_eq!(low, destination[0]);
        assert_eq!(high, destination[1]);
    }

    #[test]
    fn f16c_rounding_and_subnormal_inputs() {
        let input = [0x3f80_0001u32.to_le_bytes(); 4]
            .concat()
            .try_into()
            .unwrap();
        let toward_positive = 0x1f80 | (2 << 13);
        let expected = [0x3c01u16.to_le_bytes(); 4].concat();
        for imm in [4, 7, 0xfc, 0xff] {
            let result = cvt_ps2ph(input, imm, toward_positive);
            assert_eq!(&result.result[..8], &expected);
        }
        let tiny = [0x3380_0001u32.to_le_bytes(); 4]
            .concat()
            .try_into()
            .unwrap();
        let result = cvt_ps2ph(tiny, 0, 0x1f80 | MXCSR_FTZ);
        assert_eq!(&result.result[..2], &1u16.to_le_bytes());
        assert_eq!(result.flags & (MXCSR_UE | MXCSR_PE), MXCSR_UE | MXCSR_PE);
        let exact_tiny = [0x3380_0000u32.to_le_bytes(); 4]
            .concat()
            .try_into()
            .unwrap();
        let result = cvt_ps2ph(exact_tiny, 0, 0x1f80 & !(MXCSR_UE << MXCSR_MASK_SHIFT));
        assert!(result.fault);
        assert_eq!(result.flags & MXCSR_UE, MXCSR_UE);
        let mut half = [0u8; 16];
        half[..2].copy_from_slice(&1u16.to_le_bytes());
        for mxcsr in [0x1f80, 0x1fc0, 0x1e80] {
            let result = cvt_ph2ps(half, mxcsr);
            assert!(!result.fault);
            assert_eq!(result.flags, 0);
            assert_eq!(&result.result[..4], &0x3380_0000u32.to_le_bytes());
        }
    }

    #[test]
    fn f16c_wide_pre_exception_suppresses_other_lane_post_flags() {
        let mut low = [0u8; 16];
        let mut high = [0u8; 16];
        low[..4].copy_from_slice(&0x7f80_0001u32.to_le_bytes()); // signaling NaN
        high[..4].copy_from_slice(&0x4788_b800u32.to_le_bytes()); // overflow
        let result = cvt_ps2ph_256(low, high, 0, 0x1f00); // invalid unmasked
        assert!(result.fault);
        assert_eq!(result.flags, MXCSR_IE);
    }

    #[test]
    fn fma_nan_payload_priority_all_forms_and_signs() {
        use crate::long_decode::{FmaForm as F, FmaKind as K};
        for shape in [SseFpShape::Scalar32, SseFpShape::Scalar64] {
            let width = if shape.is_double() { 8 } else { 4 };
            let (q, sn, inf, quiet) = if width == 8 {
                (
                    0x7ff8_0000_0000_0011u64,
                    0x7ff0_0000_0000_0022,
                    0x7ff0_0000_0000_0000,
                    1u64 << 51,
                )
            } else {
                (0x7fc0_0011u64, 0x7f80_0022, 0x7f80_0000, 1u64 << 22)
            };
            let lane = |value: u64| {
                let mut out = [0u8; 16];
                out[..width].copy_from_slice(&value.to_le_bytes()[..width]);
                out
            };
            for form in [F::Form132, F::Form213, F::Form231] {
                for kind in [K::Fmadd, K::Fmsub, K::Fnmadd, K::Fnmsub] {
                    // Arithmetic operands x, y, z in SDM Table 14-17 order.
                    for (x, y, z, expected, flags) in [
                        (q, sn, 0, q, MXCSR_IE),
                        (sn, q, 0, sn | quiet, MXCSR_IE),
                        (0, q, sn, q, MXCSR_IE),
                        (0, 0, q, q, 0),
                        (inf, 0, q, q, 0),
                    ] {
                        let (d, s1, rm) = match form {
                            F::Form132 => (x, z, y),
                            F::Form213 => (y, x, z),
                            F::Form231 => (z, x, y),
                        };
                        let result = fma(kind, form, shape, lane(d), lane(s1), lane(rm), 0x1f80);
                        let mut bits = [0u8; 8];
                        bits[..width].copy_from_slice(&result.result[..width]);
                        assert_eq!(
                            u64::from_le_bytes(bits),
                            expected,
                            "{shape:?} {form:?} {kind:?}"
                        );
                        assert_eq!(result.flags, flags, "{shape:?} {form:?} {kind:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn fma_alternating_lanes() {
        let pack = |v: f32| [v.to_bits().to_le_bytes(); 4].concat().try_into().unwrap();
        for (kind, expected) in [
            (FmaKind::Fmaddsub, [5.0f32, 7.0, 5.0, 7.0]),
            (FmaKind::Fmsubadd, [7.0f32, 5.0, 7.0, 5.0]),
        ] {
            let result = fma(
                kind,
                FmaForm::Form132,
                SseFpShape::Packed32,
                pack(2.0),
                pack(1.0),
                pack(3.0),
                0x1f80,
            );
            let words: [f32; 4] = std::array::from_fn(|i| {
                f32::from_le_bytes(result.result[i * 4..i * 4 + 4].try_into().unwrap())
            });
            assert_eq!(words, expected);
        }
    }

    /// Rebuilds the lane the model path produces (the body of `arith_lane32_slow` without the
    /// fast shortcut) for the differential comparison.
    /// The differential oracle is the generated model path itself (`arith_lane32_slow`): the fast
    /// shortcut must reproduce it bit for bit, and the S2-37/S2-38 suites pin the model path against
    /// the recorded reference data. The fast shortcut refuses `Div`, `Sqrt`, `Min`, `Max`, other
    /// rounding modes, DAZ and non-finite operands, so for them the comparison is the model path
    /// against itself by construction.
    fn assert_lane(kind: SseFpArithKind, lhs: u32, rhs: u32, mxcsr: u32) {
        let fast = arith_lane32(kind, lhs, rhs, mxcsr);
        let model = arith_lane32_slow(kind, lhs, rhs, mxcsr);
        assert_eq!(
            fast, model,
            "{kind:?} {lhs:#010x} {rhs:#010x} mxcsr {mxcsr:#010x}"
        );
    }

    #[test]
    fn fast_lane32_matches_the_model_on_boundary_operands() {
        let boundaries: &[u32] = &[
            0x0000_0000,
            0x8000_0000,
            0x0000_0001,
            0x8000_0001,
            0x0000_0002,
            0x0000_0003,
            0x007f_ffff,
            0x807f_ffff,
            0x0080_0000,
            0x8080_0000,
            0x0080_0001,
            0x00ff_ffff,
            0x3f00_0000,
            0x3f80_0000,
            0xbf80_0000,
            0x4000_0000,
            0x0040_0000,
            0x7f00_0000,
            0xff00_0000,
            0x7f7f_fffe,
            0x7f7f_ffff,
            0xff7f_ffff,
            0x7e80_0000,
            0x7f80_0000,
        ];
        for kind in [
            SseFpArithKind::Add,
            SseFpArithKind::Sub,
            SseFpArithKind::Mul,
        ] {
            for &a in boundaries {
                for &b in boundaries {
                    assert_lane(kind, a, b, 0);
                }
            }
        }
    }

    #[test]
    fn fast_lane32_matches_the_model_on_random_finite_operands() {
        // A deterministic LCG over the whole bit space, finite operands only.
        let mut state = 0x243f_6a88_85a3_08d3u64;
        let mut next = |mask: u32| -> u32 {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) as u32 & mask
        };
        let mut checked = 0;
        while checked < 60_000 {
            let a = next(!0);
            let b = next(!0);
            let fa = f32::from_bits(a);
            let fb = f32::from_bits(b);
            if !fa.is_finite() || !fb.is_finite() {
                continue;
            }
            for kind in [
                SseFpArithKind::Add,
                SseFpArithKind::Sub,
                SseFpArithKind::Mul,
            ] {
                assert_lane(kind, a, b, 0);
            }
            checked += 1;
        }
    }

    #[test]
    fn fast_lane32_bails_on_other_policies_and_keeps_the_model_result() {
        // Rounding modes other than RN and DAZ route to the model path; the lane is the model's.
        for mxcsr in [1 << 13, 2 << 13, 3 << 13, MXCSR_DAZ, MXCSR_DAZ | (3 << 13)] {
            for kind in [
                SseFpArithKind::Add,
                SseFpArithKind::Sub,
                SseFpArithKind::Mul,
            ] {
                assert!(arith_lane32_fast(kind, 0x3f80_0000, 0x7f7f_ffff, mxcsr).is_none());
                assert_lane(kind, 0x3f80_0000, 0x7f7f_ffff, mxcsr);
            }
        }
        // Non-finite operands route to the model path.
        for pair in [
            (0x7f80_0000u32, 0x3f80_0000u32),
            (0x7fc0_0000u32, 0x0000_0000u32),
        ] {
            for kind in [
                SseFpArithKind::Add,
                SseFpArithKind::Sub,
                SseFpArithKind::Mul,
            ] {
                assert!(arith_lane32_fast(kind, pair.0, pair.1, 0).is_none());
            }
        }
        // Div, Sqrt, Min and Max always take the model path.
        for kind in [
            SseFpArithKind::Div,
            SseFpArithKind::Sqrt,
            SseFpArithKind::Min,
            SseFpArithKind::Max,
        ] {
            assert!(arith_lane32_fast(kind, 0x3f80_0000, 0x4000_0000, 0).is_none());
        }
    }

    #[test]
    fn fast_lane32_matches_the_model_on_random_non_default_policies() {
        let mut state = 0x4528_21e6_38d0_1377u64;
        let mut next = |mask: u32| -> u32 {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) as u32 & mask
        };
        for _ in 0..8_000 {
            let a = next(!0);
            let b = next(!0);
            let (fa, fb) = (f32::from_bits(a), f32::from_bits(b));
            if !fa.is_finite() || !fb.is_finite() {
                continue;
            }
            let mxcsr = next(0x3ff); // flags 0..5, DAZ and the rounding modes, masks clear.
            for kind in [
                SseFpArithKind::Add,
                SseFpArithKind::Sub,
                SseFpArithKind::Mul,
            ] {
                assert_lane(kind, a, b, mxcsr);
            }
        }
    }

    #[test]
    fn fast_lane32_rn_policy_and_daz_gate_the_shortcut() {
        // The shortcut runs only under RN with DAZ clear and finite operands.
        assert!(arith_lane32_fast(SseFpArithKind::Add, 0x3f80_0000, 0x4000_0000, 0).is_some());
        assert!(
            arith_lane32_fast(SseFpArithKind::Add, 0x3f80_0000, 0x4000_0000, 1 << 13).is_none(),
            "RC = toward negative"
        );
        assert!(
            arith_lane32_fast(SseFpArithKind::Add, 0x3f80_0000, 0x4000_0000, MXCSR_DAZ).is_none(),
            "DAZ set"
        );
    }
}

#[cfg(test)]
mod bench {
    use super::*;

    /// The lane-level measurement of the fast shortcut against the model path (ignored by default;
    /// run with `cargo test --release -p od-isa --lib bench -- --ignored --nocapture`). Rotates a
    /// fixed operand set through `Add`/`Sub`/`Mul` and prints the nanoseconds per call of each path.
    #[test]
    #[ignore]
    fn bench_fast_lane32_against_the_model_path() {
        let operands: [u32; 16] = [
            0x3f80_0000,
            0xbf80_0000,
            0x4000_0000,
            0x0080_0001,
            0x7f7f_ffff,
            0x0057_4ca4,
            0x0039_2e0e,
            0x7f00_0000,
            0x0000_0003,
            0x3f00_0000,
            0x4049_0fdb,
            0x3e80_0000,
            0x4b00_0000,
            0x3583_7d00,
            0x3fc0_0000,
            0x3727_6aa8,
        ];
        let kinds = [
            SseFpArithKind::Add,
            SseFpArithKind::Sub,
            SseFpArithKind::Mul,
        ];
        let mut sink = 0u64;
        for (name, run) in [("fast", 0u8), ("slow", 1u8)] {
            let began = std::time::Instant::now();
            let mut iterations = 0u64;
            while began.elapsed() < std::time::Duration::from_secs(2) {
                for &a in &operands {
                    for &b in &operands {
                        for &kind in &kinds {
                            let lane = if run == 0 {
                                arith_lane32_fast(kind, a, b, 0)
                                    .map_or_else(|| arith_lane32_slow(kind, a, b, 0), |lane| lane)
                            } else {
                                arith_lane32_slow(kind, a, b, 0)
                            };
                            sink = sink.wrapping_add(lane.bits);
                            iterations += 1;
                        }
                    }
                }
            }
            let elapsed = began.elapsed();
            eprintln!(
                "BENCH {name}: {iterations} lanes in {elapsed:.3?} = {:.1} ns/lane (sink {sink})",
                elapsed.as_nanos() as f64 / f64::from(iterations as u32)
            );
        }
    }
}
