#!/usr/bin/env python3
"""Exact reference for the transcendental x87 instructions over their whole domain
(crates/od-isa/src/x87_transcend/domain.rs): FSIN, FCOS, FPTAN, FSINCOS, F2XM1, FYL2X, FYL2XP1, FPATAN.

Writes x87_transcend_domain_reference.txt (stdout): one line per case,
    op fcw operands -> results flags c1        (or `-> unmasked FL`, or `-> refused`)
 * the notation is that of x87_core_reference.txt (binary80 as 20 hex digits in memory order, flags IE DE ZE OE UE PE
   in bits 0..5), operands in stack order: fsin/fcos/fptan/fsincos/f2xm1 `x`; fyl2x/fyl2xp1 `x y` (x = ST(0),
   y = ST(1)); fpatan `x y` (x = ST(0), y = ST(1), the result is atan2(y, x)).
 * results: one value; fsincos prints `sine cosine`, fptan prints only the tangent (the 1.0 it pushes is the
   instruction's); an operand with |x| >= 2^63 in a trigonometric form prints `range` (C2 = 1, no flag).
 * `-> refused`: the SDM calls the result undefined (F2XM1 outside [-1, 1] and for infinities, FYL2XP1 beyond
   |x| <= 1 - sqrt(2)/2 and for infinities); the model refuses and these lines pin the refusal.
Run: x87_transcend_domain_gen.py [scale] > x87_transcend_domain_reference.txt  (scale multiplies the random sections).

Independent specification, not a translation of the Rust code. The finite values are the mathematical functions
evaluated at 420 bits (integer fixed point, own series: Machin pi, atanh for ln, Taylor for sin, cos, exp, atan; no
library) and rounded once from the exact rational by the rounding routine of x87_core_reference_gen.py (the core
conventions: extended exponent range, tininess after rounding, UE with PE, C1 = rounded up). The precision control is
ignored (the microcode does, SDM 8.1.5.2 lists only FADD/FSUB/FMUL/FDIV/FSQRT), the rounding control is honoured.
The special operands are the tables of the SDM instruction pages (Vol. 2A/2B) plus the core conventions
(DE for a denormal operand unless the instruction raises IE or ZE or answers with a NaN operand).
Hardware facts the SDM does not state, taken from the physical oracle data/x87_oracle_i5_3210m.txt (Ivy Bridge) and
marked [hw]:
 * [hw] the trigonometric reduction uses the 66-bit approximation of pi (SDM Vol. 1 8.3.8) and the quadrant of
   the nearest multiple of pi/2: sin(x) is computed from r = x - n*(pi_66/2) as if pi_66 were pi;
 * [hw] a reduced argument below 2^-68 in magnitude gives sin = tan = r and cos = 1.0 with PE and C1 clear, in
   every rounding mode (so denormal operands give a denormal result with UE too);
 * [hw] FYL2X at a power of two raises PE although log2 is exact when y*log2 fits; F2XM1 at +-1 likewise;
 * FPATAN is the correctly rounded arctangent at every quotient. The oracle has no row that tells the arctangent
   from the rounded quotient |y/x| (below 2^-32 the two agree on every x > 0 row of the oracle, and the rows
   between 2^-32 and 2^-20 are the arctangent), so no "quotient instead of arctangent" rule is modelled;
 * the tangent at a reduced argument between 2^-68 and 2^-33 is checked in round-to-nearest only (the hardware
   sits just below r there, which only a directed rounding shows).
Open conventions of this file [open] (no oracle, SDM silent): C1 of FSINCOS is that of the cosine; FPATAN, FYL2X
with an infinity, zero or one never raise DE if they raise IE/ZE, otherwise DE for a denormal operand even when the
other operand decides the result (the early returns of FYL2X, FYL2XP1 and FPATAN are pinned by directed rows).
"""
import os
import random
import sys
from fractions import Fraction

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import x87_core_reference_gen as core  # noqa: E402  (helpers only: its main is guarded)
from x87_core_reference_gen import (  # noqa: E402
    FCWS, IE, DE, ZE, OE, UE, PE, EMIN, Ctl, Res, V, enc_ext, finish_round, floor_log2, fmt_res, indef80, inf80,
    pack, pow2, pre, rand_fcw_unmasked, rbits, rnorm, round_format, SPECIALS,
)

SCALE = int(sys.argv[1]) if len(sys.argv) > 1 else 1
random.seed(20261205)
P = 420
ONE = 1 << P


# ---------------------------------------------------------------- constants and series ----
def atan_inv(n):
    s, term, k, nn = 0, ONE // n, 0, n * n
    while term:
        s += term // (2 * k + 1) if k % 2 == 0 else -(term // (2 * k + 1))
        term //= nn
        k += 1
    return s


PI_FX = 16 * atan_inv(5) - 4 * atan_inv(239)
PI = Fraction(PI_FX, ONE)


def atanh_inv(n):
    s, term, k, nn = 0, ONE // n, 0, n * n
    while term:
        s += term // (2 * k + 1)
        term //= nn
        k += 1
    return s


LN2 = Fraction(2 * atanh_inv(3), ONE)
MANT66 = (0xc90fdaa22168c234 << 2) | 3
HP66 = Fraction(MANT66, 1 << 65)


def fx(x):
    return (x.numerator << P) // x.denominator


def series(x2, coeff):
    """sum_k coeff(k) * x2^k with x2 an integer fixed-point number in [0, 1)."""
    s, power, k = 0, ONE, 0
    while power:
        s += coeff(power, k)
        power = (power * x2) >> P
        k += 1
    return s


def sin_ratio(r):
    """sin(r) / r for |r| < 1 (a Fraction), as a Fraction."""
    x2 = fx(r * r)
    fact = [1]
    s, power, k, f = 0, ONE, 0, 1
    while power:
        term = power // f
        s += term if k % 2 == 0 else -term
        power = (power * x2) >> P
        k += 1
        f *= (2 * k) * (2 * k + 1)
    return Fraction(s, ONE)


def cos_of(r):
    x2 = fx(r * r)
    s, power, k, f = 0, ONE, 0, 1
    while power:
        term = power // f
        s += term if k % 2 == 0 else -term
        power = (power * x2) >> P
        k += 1
        f *= (2 * k - 1) * (2 * k)
    return Fraction(s, ONE)


def expm1_ratio(u):
    """(e^u - 1) / u for |u| < 1."""
    s, term, k = 0, ONE, 1
    while term:
        s += term
        term = (term * fx(u)) >> P
        k += 1
        term //= k
    return Fraction(s, ONE)


def atan_ratio(t):
    """atan(t) / t for 0 <= t <= 0.2 (series) as a Fraction."""
    x2 = fx(t * t)
    s, power, k = 0, ONE, 0
    while power:
        term = power // (2 * k + 1)
        s += term if k % 2 == 0 else -term
        power = (power * x2) >> P
        k += 1
    return Fraction(s, ONE)


def isqrt_fx(v):
    """sqrt of a non-negative Fraction as a Fraction (floor at 2^-P)."""
    from math import isqrt
    return Fraction(isqrt((v.numerator << (2 * P)) // v.denominator), ONE)


def atan_pos(t):
    """arctan of a non-negative Fraction."""
    if t == 0:
        return Fraction(0)
    if t > 1:
        return PI / 2 - atan_pos(1 / t)
    if t < Fraction(1, 1 << 20):
        # exact alternating series ending on a negative term: a value just below atan(t), and the
        # fixed-point ratio below would lose t^2 / 3 against its 2^-420 resolution
        t2 = t * t
        return t * (1 - t2 / 3 + t2 * t2 / 5 - t2 * t2 * t2 / 7)
    halvings = 0
    while t > Fraction(1, 8):
        t = t / (1 + isqrt_fx(1 + t * t))
        halvings += 1
    return t * atan_ratio(t) * (1 << halvings)


def log2_pos(x):
    """(log2(x), exact?) for a positive Fraction; exact when x is a power of two."""
    e = floor_log2(x)
    m = x / pow2(e)
    if m > Fraction(1414214, 1000000):
        m, e = m / 2, e + 1
    if m == 1:
        return Fraction(e), True
    z = (m - 1) / (m + 1)
    z2 = fx(z * z)
    s, power, k = 0, ONE, 0
    while power:
        s += power // (2 * k + 1)
        power = (power * z2) >> P
        k += 1
    return e + 2 * z * Fraction(s, ONE) / LN2, False


def log2_1p(x):
    """log2(1 + x) for a Fraction with |x| < 0.3."""
    z = x / (2 + x)
    z2 = fx(z * z)
    s, power, k = 0, ONE, 0
    while power:
        s += power // (2 * k + 1)
        power = (power * z2) >> P
        k += 1
    return 2 * z * Fraction(s, ONE) / LN2


# ---------------------------------------------------------------- results ----
def val(v):
    return -v.val if v.sign else v.val


def rnd(value, ctl, flags=0, c1_force=None):
    """(hex, flags, c1) of a non-zero exact value rounded under the control word."""
    sign = 1 if value < 0 else 0
    kind, mag, fl, up = round_format(sign, abs(value), 64, EMIN, 16383, ctl.rc, ctl.um_unmasked)
    h, fl, c1 = finish_round(sign, kind, mag, fl, up)
    return h, fl | flags, c1


def zero80(sign):
    return pack(sign, 0, 0)


def refused(op, fcw, operands):
    return '%s %04x%s -> refused' % (op, fcw, ''.join(' ' + x for x in operands))


def line(op, fcw, operands, results, flags, c):
    return fmt_res(op, fcw, operands, Res(results, flags, c), Ctl(fcw))


def one(sign=0):
    return pack(sign, 16383, 1 << 63)


# ---------------------------------------------------------------- trigonometry ----
def reduce_trig(x):
    """(n mod 4, r) for a finite non-zero Fraction |x| < 2^63 by the 66-bit pi/2."""
    q = abs(x) / HP66
    n = int(q + Fraction(1, 2))  # floor, q >= 0
    if x < 0:
        n = -n
    return n % 4, x - n * HP66


def trig_values(x):
    """(sin x, cos x, tan x) as Fractions for the quadrant rule; tan as None when cos = 0."""
    quadrant, r = reduce_trig(x)
    s = r * sin_ratio(r)
    c = cos_of(r)
    sx, cx = [(s, c), (c, -s), (-s, -c), (-c, s)][quadrant]
    return sx, cx, sx / cx


TWO63 = Fraction(2) ** 63


def trig_line(op, fcw, a):
    ctl = Ctl(fcw)
    v = V(a)
    pr = pre(v)
    de = DE if v.kind == 'denormal' else 0
    flagsf = 0
    if pr:
        res = [pr[0]] * (2 if op == 'fsincos' else 1)
        return line(op, fcw, [a], res if op != 'fptan' else res[:1], pr[1], 0)
    if v.kind == 'inf':
        res = [indef80()] * (2 if op == 'fsincos' else 1)
        return line(op, fcw, [a], res, IE, 0)
    if v.kind == 'zero':
        sine = a
        out = {'fsin': [a], 'fcos': [one()], 'fptan': [a], 'fsincos': [a, one()]}[op]
        return line(op, fcw, [a], out, 0, 0)
    x = val(v)
    if abs(x) >= TWO63:
        return line(op, fcw, [a], ['range'], 0, 0)
    quadrant, r = reduce_trig(x)
    if abs(r) < pow2(-68):  # [hw] tiny reduced argument (only reachable at quadrant 0)
        assert quadrant == 0
        # the operand itself, normalised (a pseudo-denormal is a number of the normal range); tiny, hence UE, only
        # when it is below 2^-16382
        xh = enc_ext(1 if x < 0 else 0, abs(x))
        ue = UE if abs(x) < pow2(EMIN) else 0
        flags = PE | de | ue
        outs = {'fsin': [xh], 'fcos': [one()], 'fptan': [xh], 'fsincos': [xh, one()]}[op]
        if op == 'fcos':
            flags = PE | de
        return line(op, fcw, [a], outs, flags, 0)
    sx, cx, tx = trig_values(x)
    if quadrant % 2 == 0 and Fraction(1, 2 ** 33) > abs(r) >= pow2(-68):
        # [hw] between 2^-68 and 2^-33 the tangent behaves as if it lay just below r (it lies above)
        tx = r * (1 - Fraction(1, 2 ** 300))
    if op == 'fsin':
        h, fl, c1 = rnd(sx, ctl, de)
        return line(op, fcw, [a], [h], fl, c1)
    if op == 'fcos':
        h, fl, c1 = rnd(cx, ctl, de)
        return line(op, fcw, [a], [h], fl, c1)
    if op == 'fptan':
        h, fl, c1 = rnd(tx, ctl, de)
        return line(op, fcw, [a], [h], fl, c1)
    hs, fs, _ = rnd(sx, ctl)
    hc, fc, c1 = rnd(cx, ctl)
    return line(op, fcw, [a], [hs, hc], fs | fc | de, c1)


def trig_operand():
    t = random.random()
    sign = random.choice((0, 1))
    if t < 0.12:
        return pack(sign, 0, random.getrandbits(64) | 1) if random.random() < 0.5 else pack(sign, 0, rbits(63) or 1)
    if t < 0.2:
        return rnorm(-16382, -69)
    if t < 0.32:
        return rnorm(-68, -30)
    if t < 0.62:
        return rnorm(-12, 6)
    if t < 0.75:
        return rnorm(7, 40)
    if t < 0.85:
        return rnorm(41, 62)
    if t < 0.9:
        return rnorm(60, 70)
    # near a multiple of pi/2: x = nearest binary80 to n * pi/2 (+- a few ulps)
    n = random.randint(1, 1 << random.choice((3, 10, 30, 55)))
    v = n * PI / 2
    e = floor_log2(v)
    m = int(v / pow2(e - 63)) + random.randint(-3, 3)
    return pack(sign, e + 16383, m | (1 << 63)) if 0 < e + 16383 < 0x7fff else rnorm(0, 4)


def trig_boundaries():
    """2^63 and its neighbours, pi/4 (the first reduction step) and the tiny-reduction edge 2^-68."""
    out = []
    for sign in (0, 1):
        out += [pack(sign, 16383 + 62, (1 << 64) - 1), pack(sign, 16383 + 63, 1 << 63),
                pack(sign, 16383 + 63, (1 << 63) + 1), pack(sign, 16382, 0xc90fdaa22168c234),
                pack(sign, 16382, 0xc90fdaa22168c235), pack(sign, 16383, 0xc90fdaa22168c234),
                pack(sign, 16383 - 68, 1 << 63), pack(sign, 16383 - 69, (1 << 64) - 1),
                pack(sign, 16383 - 33, 1 << 63), pack(sign, 16383 - 34, (1 << 64) - 1),
                pack(sign, 16383 + 1, 0xc90fdaa22168c234)]
    return out


def gen_trig(op, out):
    for a in trig_boundaries():
        for f in FCWS:
            out.append(trig_line(op, f, a))
    for i in range(240 * SCALE):
        a = trig_operand()
        f = FCWS[i % 12]
        out.append(trig_line(op, f, a))
    for a in SPECIALS:
        for f in FCWS[:: 3 if op != 'fsin' else 1]:
            out.append(trig_line(op, f, a))
    for i in range(30 * SCALE):
        out.append(trig_line(op, rand_fcw_unmasked(), trig_operand()))


# ---------------------------------------------------------------- F2XM1 ----
def f2xm1_line(fcw, a):
    ctl = Ctl(fcw)
    v = V(a)
    pr = pre(v)
    if pr:
        return line('f2xm1', fcw, [a], [pr[0]], pr[1], 0)
    if v.kind == 'inf':
        return refused('f2xm1', fcw, [a])
    if v.kind == 'zero':
        return line('f2xm1', fcw, [a], [a], 0, 0)
    x = val(v)
    if abs(x) > 1:
        return refused('f2xm1', fcw, [a])
    de = DE if v.kind == 'denormal' else 0
    if abs(x) == 1:  # [hw] exact result, PE anyway
        return line('f2xm1', fcw, [a], [one() if x > 0 else pack(1, 16382, 1 << 63)], PE | de, 0)
    u = x * LN2
    h, fl, c1 = rnd(u * expm1_ratio(u), ctl, de)
    return line('f2xm1', fcw, [a], [h], fl, c1)


def f2xm1_operand():
    t = random.random()
    sign = random.choice((0, 1))
    if t < 0.1:
        return pack(sign, 0, rbits(64) | 1)
    if t < 0.3:
        return rnorm(-16382, -66)
    if t < 0.6:
        return rnorm(-65, -2)
    if t < 0.9:
        return pack(sign, 16382, (1 << 63) | rbits(63))
    return random.choice([pack(sign, 16383, 1 << 63), pack(sign, 16382, 1 << 63), pack(sign, 16383, (1 << 63) | 1),
                          rnorm(0, 5)])


def gen_f2xm1(out):
    for i in range(300 * SCALE):
        out.append(f2xm1_line(FCWS[i % 12], f2xm1_operand()))
    for a in SPECIALS:
        for f in FCWS[::3]:
            out.append(f2xm1_line(f, a))
    for i in range(30 * SCALE):
        out.append(f2xm1_line(rand_fcw_unmasked(), f2xm1_operand()))


# ---------------------------------------------------------------- FYL2X, FYL2XP1 ----
def inf_or_zero_times(y, log_sign, op, fcw, ops, de):
    """The result of y * (+-0 or +-inf stand-in) is handled by the callers."""
    raise NotImplementedError


def fyl2x_line(fcw, a, b):
    ctl = Ctl(fcw)
    vx, vy = V(a), V(b)
    pr = pre(vx, vy)
    ops = [a, b]
    if pr:
        return line('fyl2x', fcw, ops, [pr[0]], pr[1], 0)
    de = DE if (vx.kind == 'denormal' or vy.kind == 'denormal') else 0
    if vx.sign and vx.kind != 'zero':
        return line('fyl2x', fcw, ops, [indef80()], IE, 0)
    if vx.kind == 'zero':
        if vy.kind == 'zero':
            return line('fyl2x', fcw, ops, [indef80()], IE, 0)
        return line('fyl2x', fcw, ops, [inf80(1 - vy.sign)], 0 if vy.kind == 'inf' else ZE, 0)
    if vx.kind == 'inf':
        if vy.kind == 'zero':
            return line('fyl2x', fcw, ops, [indef80()], IE, 0)
        return line('fyl2x', fcw, ops, [inf80(vy.sign)], de, 0)
    x = val(vx)
    lg, exact = log2_pos(x)
    if x == 1:
        if vy.kind == 'inf':
            return line('fyl2x', fcw, ops, [indef80()], IE, 0)
        return line('fyl2x', fcw, ops, [zero80(vy.sign)], de, 0)
    neg = 1 if lg < 0 else 0
    if vy.kind == 'inf':
        return line('fyl2x', fcw, ops, [inf80(vy.sign ^ neg)], de, 0)
    if vy.kind == 'zero':
        return line('fyl2x', fcw, ops, [zero80(vy.sign ^ neg)], de, 0)
    h, fl, c1 = rnd(val(vy) * lg, ctl, de | (PE if exact else 0))
    return line('fyl2x', fcw, ops, [h], fl, c1)


FYL2XP1_LIMIT = 1 - isqrt_fx(Fraction(1, 2))  # 1 - sqrt(2)/2 (floor at 2^-420; the boundary rows pin the ulp)


def fyl2xp1_line(fcw, a, b):
    ctl = Ctl(fcw)
    vx, vy = V(a), V(b)
    pr = pre(vx, vy)
    ops = [a, b]
    if pr:
        return line('fyl2xp1', fcw, ops, [pr[0]], pr[1], 0)
    de = DE if (vx.kind == 'denormal' or vy.kind == 'denormal') else 0
    if vx.kind == 'inf':
        return refused('fyl2xp1', fcw, ops)
    if vx.kind == 'zero':
        if vy.kind == 'inf':
            return line('fyl2xp1', fcw, ops, [indef80()], IE, 0)
        return line('fyl2xp1', fcw, ops, [zero80(vx.sign ^ vy.sign)], de, 0)
    x = val(vx)
    if abs(x) > FYL2XP1_LIMIT:
        return refused('fyl2xp1', fcw, ops)
    lg = log2_1p(x)
    neg = 1 if x < 0 else 0
    if vy.kind == 'inf':
        return line('fyl2xp1', fcw, ops, [inf80(vy.sign ^ neg)], de, 0)
    if vy.kind == 'zero':
        return line('fyl2xp1', fcw, ops, [zero80(vy.sign ^ neg)], de, 0)
    h, fl, c1 = rnd(val(vy) * lg, ctl, de)
    return line('fyl2xp1', fcw, ops, [h], fl, c1)


def y_operand():
    t = random.random()
    sign = random.choice((0, 1))
    if t < 0.1:
        return pack(sign, 0, rbits(64) | 1)
    if t < 0.3:
        return rnorm(-16382, -100)
    if t < 0.45:
        return rnorm(100, 16383)
    return rnorm(-30, 30)


def fyl2x_operand():
    t = random.random()
    if t < 0.1:
        return pack(0, 0, rbits(64) | 1)
    if t < 0.25:  # near one
        k = random.randint(2, 62)
        m = (1 << 63) | (random.getrandbits(1) << (63 - k)) | rbits(max(0, 63 - k - 1)) if False else (1 << 63) | rbits(63 - k + 1 if k < 63 else 1)
        return pack(0, 16383, (1 << 63) | (rbits(63) >> k)) if random.random() < 0.5 else pack(0, 16382, (1 << 64) - 1 - (rbits(63) >> k))
    if t < 0.35:  # powers of two
        return pack(0, random.randint(16383 - 40, 16383 + 40), 1 << 63)
    if t < 0.6:
        return rnorm(-16382, 16383, (0,))
    return rnorm(-20, 20, (0,))


def fyl2xp1_operand():
    t = random.random()
    sign = random.choice((0, 1))
    if t < 0.1:
        return pack(sign, 0, rbits(64) | 1)
    if t < 0.4:
        return rnorm(-16382, -3, (0, 1))
    return rnorm(-12, -2, (0, 1))


def log_boundaries():
    """The edge of the FYL2XP1 domain, 1 - sqrt(2)/2 = 0x95f619980c4336f7 * 2^-65, and its neighbours."""
    out = []
    for sign in (0, 1):
        for d in (-1, 0, 1):
            out.append(pack(sign, 16381, 0x95f619980c4336f7 + d))
    return out


def gen_log(out):
    for a in log_boundaries():
        for b in (one(), pack(1, 16383 + 5, 0xdeadbeefdeadbeef)):
            for f in FCWS[::4]:
                out.append(fyl2xp1_line(f, a, b))
    for i in range(300 * SCALE):
        f = FCWS[i % 12]
        out.append(fyl2x_line(f, fyl2x_operand(), y_operand()))
        out.append(fyl2xp1_line(f, fyl2xp1_operand(), y_operand()))
    for a in SPECIALS:
        for b in SPECIALS:
            f = FCWS[random.randrange(12)]
            out.append(fyl2x_line(f, a, b))
            out.append(fyl2xp1_line(f, a, b))
    for i in range(30 * SCALE):
        f = rand_fcw_unmasked()
        out.append(fyl2x_line(f, fyl2x_operand(), y_operand()))
        out.append(fyl2xp1_line(f, fyl2xp1_operand(), y_operand()))


# ---------------------------------------------------------------- FPATAN ----
def fpatan_line(fcw, a, b):
    """a = ST(0) = x, b = ST(1) = y."""
    ctl = Ctl(fcw)
    vx, vy = V(a), V(b)
    ops = [a, b]
    pr = pre(vx, vy)
    if pr:
        return line('fpatan', fcw, ops, [pr[0]], pr[1], 0)
    de = DE if (vx.kind == 'denormal' or vy.kind == 'denormal') else 0

    def angle(value, sign, flags=0):
        h, fl, c1 = rnd(-value if sign else value, ctl, flags)
        return line('fpatan', fcw, ops, [h], fl, c1)

    if vy.kind == 'inf':
        if vx.kind == 'inf':
            value = PI / 4 if not vx.sign else PI - PI / 4
        else:
            value = PI / 2
        return angle(value, vy.sign, de)
    if vy.kind == 'zero':
        if vx.sign:
            return angle(PI, vy.sign, de)
        return line('fpatan', fcw, ops, [zero80(vy.sign)], de, 0)
    if vx.kind == 'zero':
        return angle(PI / 2, vy.sign, de)
    if vx.kind == 'inf':
        if vx.sign:
            return angle(PI, vy.sign, de)
        return line('fpatan', fcw, ops, [zero80(vy.sign)], de, 0)
    x, y = val(vx), val(vy)
    t = abs(y / x)
    if t > 1:
        base = PI / 2 - atan_pos(1 / t)
    else:
        base = atan_pos(t)
    if x < 0:
        base = PI - base
    return angle(base, 1 if y < 0 else 0, de)


def fpatan_pair():
    t = random.random()
    sy, sx = random.choice((0, 1)), random.choice((0, 1))
    if t < 0.3:  # comparable magnitudes
        e = random.randint(-40, 40)
        return rnorm(e - 3, e + 3, (sx,)), rnorm(e - 3, e + 3, (sy,))
    if t < 0.5:  # quotient near 2^-41 (the border of a rule that no longer exists; kept as coverage)
        e = random.randint(-8000, 8000)
        return rnorm(e, e, (sx,)), rnorm(e - 41 + random.randint(-2, 2), e - 41, (sy,))
    if t < 0.7:  # tiny and huge quotients
        e = random.randint(-8000, 8000)
        d = random.choice((-1, 1)) * random.randint(30, 8000)
        return rnorm(e, e, (sx,)), rnorm(e + d, e + d, (sy,))
    if t < 0.8:  # results in the denormal range
        return rnorm(8000, 16383, (sx,)), rnorm(-16382, -8000, (sy,))
    if t < 0.9:
        return pack(sx, 0, rbits(64) | 1), rnorm(-16382, -10, (sy,))
    return rnorm(-3, 3, (sx,)), rnorm(-3, 3, (sy,))


def directed_pairs(out):
    """Every combination of an infinity, a zero, a denormal and a normal operand, in both operand orders, for
    FYL2X, FYL2XP1 and FPATAN, in the four rounding modes and with DM or ZM unmasked: the DE rule (a denormal
    operand raises DE unless IE, ZE or a NaN answers) is pinned on each early return of the three functions."""
    pool = []
    for sign in (0, 1):
        pool += [pack(sign, 0, 1), pack(sign, 0, (1 << 63) - 1), pack(sign, 0, 0x8000000000000001),
                 inf80(sign), zero80(sign), pack(sign, 16383, 1 << 63), pack(sign, 16384, 1 << 63),
                 pack(sign, 16381, 1 << 63)]
    for a in pool:
        for b in pool:
            for f in (0x037f, 0x077f, 0x0b7f, 0x0f7f, 0x037d, 0x037b, 0x0371):
                out.append(fyl2x_line(f, a, b))
                out.append(fyl2xp1_line(f, a, b))
                out.append(fpatan_line(f, a, b))


def quotient_boundaries(out):
    """FPATAN at exact quotients around 2^-41, 2^-40 and the internal border 2^-110 of the Rust way of computing
    (the result is the correctly rounded arctangent on both sides), in the four rounding modes, both signs of
    x and y, with the quotient on either side of the operands (a tiny x against y = 1 as well)."""
    ones = (1 << 64) - 1
    for k in (41, 40, 109, 110, 111, 150, 8000):
        for m in (1 << 63, 3 << 62, ones, (1 << 63) | 1):
            for sx in (0, 1):
                for sy in (0, 1):
                    q = pack(sy, 16383 - k, m)
                    for f in (0x037f, 0x077f, 0x0b7f, 0x0f7f):
                        out.append(fpatan_line(f, one(sx), q))
                        out.append(fpatan_line(f, pack(sx, 16383 - k, m), one(sy)))
                        out.append(fpatan_line(f, pack(sx, 16384, 3 << 62), pack(sy, 16383 - k, m)))


def gen_atan(out):
    directed_pairs(out)
    quotient_boundaries(out)
    for i in range(400 * SCALE):
        a, b = fpatan_pair()
        out.append(fpatan_line(FCWS[i % 12], a, b))
    for a in SPECIALS:
        for b in SPECIALS:
            out.append(fpatan_line(FCWS[random.randrange(12)], a, b))
    for i in range(30 * SCALE):
        a, b = fpatan_pair()
        out.append(fpatan_line(rand_fcw_unmasked(), a, b))


def main():
    out = []
    for op in ('fsin', 'fcos', 'fptan', 'fsincos'):
        gen_trig(op, out)
    gen_f2xm1(out)
    gen_log(out)
    gen_atan(out)
    out = [x for x in out if x]
    sys.stdout.write('\n'.join(out) + '\n')


if __name__ == '__main__':
    main()
