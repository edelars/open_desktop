#!/usr/bin/env python3
"""Exact reference for the x87 core (crates/od-isa/src/x87_core.rs).

Writes x87_core_reference.txt (stdout): one line per case,
    op fcw operands -> results flags cc
 * binary80 values are 20 hex digits in memory order (significand 8 bytes little endian, then sign/exponent);
   32/64-bit floats and integers are numeric hex (8/16/4/8/16 digits);
 * flags = raised exception flags IE DE ZE OE UE PE in bits 0..5 (two hex digits);
 * cc = C1 (0/1) for arithmetic/conversion ops, or C3<<3|C2<<2|C1<<1|C0 (one hex digit) for
   fcom/fucom/ftst/fxam/fxam_empty/fprem/fprem1 (for the *_full ops: C2 only, always 0);
 * a case whose FCW leaves one of the raised exceptions unmasked prints `-> unmasked FL` (FL = every raised
   flag): the core refuses to produce a value then.
Run: x87_core_reference_gen.py [scale] > x87_core_reference.txt   (scale multiplies the random sections; 1 is committed).

This file is an independent specification, not a translation of the Rust code: every value is the exact
rational (fractions.Fraction, math.isqrt) rounded straight from the definition
   exact value -> round to p bits under RC -> range check
with the conventions below, taken from Intel SDM Vol. 1 (chapter 4.8-4.9, 8.1-8.5, table 8-10) and Vol. 2
(the instruction pages). Conventions that the SDM leaves open are marked [open] and were cross-checked
against Rosetta 2 (data/x87_core_rosetta_probe.c), which is NOT a physical processor.
 * PC (24/53/64) applies to FADD/FSUB/FMUL/FDIV/FSQRT only (SDM 8.1.5.2); the exponent range is always the
   extended one. FST m32/m64 round to the destination format and its range; everything else is exact or 64-bit.
 * Tininess is detected after rounding (the result rounded with an unbounded exponent is still below the
   smallest normal number). Masked underflow raises UE only when the result is also inexact; with UM unmasked UE
   is raised for every tiny result (SDM 8.5.5).
 * [open] Denormal results: the rounding grid is the grid of the smallest binade, 2^(emin-p+1), also for PC < 64
   (so a PC = 24 denormal has at most 24 significant bits counted from the extended denormal exponent).
 * C1 = 1 iff the result was rounded up in magnitude (|result| > |exact|), which includes overflow to infinity.
 * Denormal operand (DE) is raised for every denormal or pseudo-denormal operand unless the operation raises
   IE, produces a NaN from a NaN operand, or divides a finite number by zero (ZE only).
 * [open] Two NaNs: the larger significand; equal significands: the positive one. A QNaN beats an SNaN (IE is raised).
"""
import random
import sys
from fractions import Fraction
from math import isqrt

# Scale 1 is the committed file (the bulk of the random cases is a sixth of scale 6, the directed cases
# are the same); scale 6 gives the large set of about 3 MB.
SCALE = int(sys.argv[1]) if len(sys.argv) > 1 else 1
random.seed(20261204)

IE, DE, ZE, OE, UE, PE = 1, 2, 4, 8, 16, 32
EMIN, EMAX = -16382, 16383
INDEF = (1 << 15 | 0x7fff, 0xC000000000000000)  # (sign/exponent, significand)

FCWS = [0x007f, 0x047f, 0x087f, 0x0c7f, 0x027f, 0x067f, 0x0a7f, 0x0e7f, 0x037f, 0x077f, 0x0b7f, 0x0f7f]


# ---------------------------------------------------------------- encoding ----
def pack(sign, e, m):
    return m.to_bytes(8, 'little').hex() + (((sign & 1) << 15) | e).to_bytes(2, 'little').hex()


def unpack(h):
    b = bytes.fromhex(h)
    m = int.from_bytes(b[:8], 'little')
    se = int.from_bytes(b[8:], 'little')
    return se >> 15, se & 0x7fff, m


class V:
    """Decoded binary80: kind in zero denormal normal inf qnan snan unsupported."""

    def __init__(self, h):
        self.h = h
        self.sign, self.e, self.m = unpack(h)
        s, e, m = self.sign, self.e, self.m
        self.val = None
        if e == 0x7fff:
            if not m >> 63:
                self.kind = 'unsupported'
            elif m << 1 & (2**64 - 1) == 0:
                self.kind = 'inf'
            elif m >> 62 & 1:
                self.kind = 'qnan'
            else:
                self.kind = 'snan'
        elif e == 0:
            self.kind = 'zero' if m == 0 else 'denormal'
        else:
            self.kind = 'normal' if m >> 63 else 'unsupported'
        if self.kind in ('denormal', 'normal'):
            self.val = Fraction(m) * Fraction(2) ** (max(e, 1) - 16383 - 63)
        elif self.kind == 'zero':
            self.val = Fraction(0)

    @property
    def finite(self):
        return self.kind in ('zero', 'denormal', 'normal')

    @property
    def nan(self):
        return self.kind in ('qnan', 'snan')


def floor_log2(v):
    """floor(log2(v)) for a positive Fraction."""
    n, d = v.numerator, v.denominator
    e = n.bit_length() - d.bit_length()
    # v is in [2^(e-1), 2^(e+1)); fix the estimate.
    if e >= 0:
        low = (d << e) <= n
    else:
        low = d <= (n << -e)
    return e if low else e - 1


def pow2(k):
    return Fraction(2) ** k


def enc_ext(sign, r):
    """Exact Fraction magnitude (zero or representable) -> binary80 hex."""
    if r == 0:
        return pack(sign, 0, 0)
    E = floor_log2(r)
    if E >= EMIN:
        m = r / pow2(E - 63)
        assert m.denominator == 1, 'not representable'
        return pack(sign, E + 16383, int(m))
    m = r / pow2(-16445)
    assert m.denominator == 1, 'not representable (denormal)'
    return pack(sign, 0, int(m))


def inf80(sign):
    return pack(sign, 0x7fff, 1 << 63)


def indef80():
    return pack(1, 0x7fff, 0xC000000000000000)


# ---------------------------------------------------------------- control ----
class Ctl:
    def __init__(self, fcw):
        self.fcw = fcw
        self.pc = {0: 24, 2: 53, 3: 64}[(fcw >> 8) & 3]
        self.rc = (fcw >> 10) & 3  # 0 nearest 1 down 2 up 3 zero
        self.masks = fcw & 0x3f
        self.um_unmasked = not (fcw & UE)


def round_mag(x, sign, rc):
    """Round a non-negative Fraction to an integer under RC (sign decides the direction of Down/Up)."""
    fl = x.numerator // x.denominator
    rem = x - fl
    if rem == 0:
        return fl
    if rc == 0:
        half = Fraction(1, 2)
        if rem > half:
            return fl + 1
        if rem < half:
            return fl
        return fl + (fl & 1)
    away = (rc == 1 and sign == 1) or (rc == 2 and sign == 0)
    return fl + 1 if away else fl


def round_format(sign, v, p, emin, emax, rc, um_unmasked):
    """Round the positive exact value v to a p-bit format with exponent range [emin, emax].
    Returns (kind, magnitude, flags, up): kind is 'finite' (magnitude may be 0) or 'inf' or 'max'."""
    E = floor_log2(v)
    ulp = pow2(E - p + 1)
    ru = round_mag(v / ulp, sign, rc) * ulp
    if ru >= pow2(emin):  # not tiny
        if ru >= pow2(emax + 1):  # overflow
            to_inf = (rc == 0) or (rc == 1 and sign == 1) or (rc == 2 and sign == 0)
            if to_inf:
                return 'inf', None, OE | PE, True
            return 'max', (pow2(p) - 1) * pow2(emax - p + 1), OE | PE, False
        flags = PE if ru != v else 0
        return 'finite', ru, flags, ru > v
    grid = pow2(emin - p + 1)
    r = round_mag(v / grid, sign, rc) * grid
    inexact = r != v
    flags = (PE | UE) if inexact else (UE if um_unmasked else 0)
    return 'finite', r, flags, r > v


class Res:
    """An operation result before masking."""

    def __init__(self, results, flags, c=0):
        self.results, self.flags, self.c = results, flags, c


def fmt_res(op, fcw, operands, res, ctl):
    unm = res.flags & ~ctl.masks & 0x3f
    head = '%s %04x%s' % (op, fcw, ''.join(' ' + x for x in operands))
    if unm:
        return '%s -> unmasked %02x' % (head, res.flags)
    return '%s -> %s' % (head, ' '.join(res.results + ['%02x' % res.flags, '%x' % res.c]))


def finish_round(sign, kind, mag, flags, up, ctl_flags_extra=0):
    """Turn a round_format answer into (hex, flags, c1)."""
    if kind == 'inf':
        return inf80(sign), flags, 1
    return enc_ext(sign, mag), flags, 1 if (flags & PE and up) else 0


# ------------------------------------------------------------ NaN handling ----
def quiet(v):
    return pack(v.sign, 0x7fff, v.m | (1 << 62))


def pre(*ops):
    """Common operand screening. Returns None, or (hex, flags) when the answer is decided."""
    if any(o.kind == 'unsupported' for o in ops):
        return indef80(), IE
    nans = [o for o in ops if o.nan]
    if not nans:
        return None
    flags = IE if any(o.kind == 'snan' for o in nans) else 0
    if len(nans) == 1:
        pick = nans[0]
    else:
        x, y = nans
        if x.kind != y.kind:
            pick = x if x.kind == 'qnan' else y
        elif x.m != y.m:
            pick = x if x.m > y.m else y
        else:
            pick = x if x.sign == 0 else y
    return quiet(pick), flags


def de_of(*ops):
    return DE if any(o.kind == 'denormal' for o in ops) else 0


# ------------------------------------------------------------- arithmetic ----
def add_res(a, b, ctl, negate_b=False):
    r = pre(a, b)
    if r:
        return Res([r[0]], r[1])
    sb = b.sign ^ (1 if negate_b else 0)
    de = de_of(a, b)
    if a.kind == 'inf' or b.kind == 'inf':
        if a.kind == 'inf' and b.kind == 'inf':
            if a.sign != sb:
                return Res([indef80()], IE)
            return Res([inf80(a.sign)], de)
        return Res([inf80(a.sign if a.kind == 'inf' else sb)], de)
    sa_val = -a.val if a.sign else a.val
    sb_val = -b.val if sb else b.val
    s = sa_val + sb_val
    if s == 0:
        if a.kind == 'zero' and b.kind == 'zero' and a.sign == sb:
            sign = a.sign
        else:
            sign = 1 if ctl.rc == 1 else 0
        return Res([pack(sign, 0, 0)], de)
    sign = 1 if s < 0 else 0
    return round_arith(sign, abs(s), ctl, de)


def round_arith(sign, v, ctl, de):
    kind, mag, flags, up = round_format(sign, v, ctl.pc, EMIN, EMAX, ctl.rc, ctl.um_unmasked)
    h, fl, c1 = finish_round(sign, kind, mag, flags, up)
    return Res([h], fl | de, c1)


def mul_res(a, b, ctl):
    r = pre(a, b)
    if r:
        return Res([r[0]], r[1])
    sign = a.sign ^ b.sign
    de = de_of(a, b)
    if a.kind == 'inf' or b.kind == 'inf':
        if a.kind == 'zero' or b.kind == 'zero':
            return Res([indef80()], IE)
        return Res([inf80(sign)], de)
    if a.kind == 'zero' or b.kind == 'zero':
        return Res([pack(sign, 0, 0)], de)
    return round_arith(sign, a.val * b.val, ctl, de)


def div_res(a, b, ctl):
    r = pre(a, b)
    if r:
        return Res([r[0]], r[1])
    sign = a.sign ^ b.sign
    de = de_of(a, b)
    if a.kind == 'inf':
        if b.kind == 'inf':
            return Res([indef80()], IE)
        return Res([inf80(sign)], de)
    if b.kind == 'inf':
        return Res([pack(sign, 0, 0)], de)
    if b.kind == 'zero':
        if a.kind == 'zero':
            return Res([indef80()], IE)
        return Res([inf80(sign)], ZE)
    if a.kind == 'zero':
        return Res([pack(sign, 0, 0)], de)
    return round_arith(sign, a.val / b.val, ctl, de)


def sqrt_res(a, ctl):
    r = pre(a)
    if r:
        return Res([r[0]], r[1])
    de = de_of(a)
    if a.kind == 'zero':
        return Res([a.h], 0)
    if a.sign:
        return Res([indef80()], IE)
    if a.kind == 'inf':
        return Res([inf80(0)], 0)
    # sqrt(v) with v = num / 2^t: scaled integer square root of num * 2^(X - t), X even and X >= t + 400, so the
    # root has more than 200 bits. An inexact root is replaced by the midpoint of (s, s+1): it never lies on a
    # rounding boundary of a 64-bit grid, so it rounds exactly like the irrational root.
    v = a.val
    t = v.denominator.bit_length() - 1
    X = 2 * (200 + (t + 1) // 2)
    scaled = v.numerator << (X - t)
    s = isqrt(scaled)
    if s * s == scaled:
        root = Fraction(s, 1 << (X // 2))
    else:
        root = Fraction(2 * s + 1, 2 << (X // 2))
    return round_arith(0, root, ctl, de)


# ----------------------------------------------------------- conversions ----
def flds_to_h(bits):
    return flt_to_h(bits, 8, 23)


def flt_to_h(bits, eb, mb):
    sign = bits >> (eb + mb) & 1
    e = bits >> mb & ((1 << eb) - 1)
    f = bits & ((1 << mb) - 1)
    bias = (1 << (eb - 1)) - 1
    if e == (1 << eb) - 1:
        if f == 0:
            return inf80(sign), 0
        flags = 0 if f >> (mb - 1) & 1 else IE
        return pack(sign, 0x7fff, (1 << 63) | (1 << 62) | (f << (63 - mb))), flags
    if e == 0:
        if f == 0:
            return pack(sign, 0, 0), 0
        return enc_ext(sign, Fraction(f) * pow2(1 - bias - mb)), DE
    return enc_ext(sign, Fraction((1 << mb) | f) * pow2(e - bias - mb)), 0


def fld_res(bits, eb, mb):
    h, fl = flt_to_h(bits, eb, mb)
    return Res([h], fl)


def to_ieee(a, ctl, eb, mb):
    """FST m32 / m64. Returns (value as int, flags, c1)."""
    bias = (1 << (eb - 1)) - 1
    emin, emax = 1 - bias, bias
    w = eb + mb + 1
    ones = (1 << eb) - 1

    def pk(sign, e, f):
        return (sign << (w - 1)) | (e << mb) | f

    if a.kind == 'unsupported':
        return pk(1, ones, 1 << (mb - 1)), IE, 0
    if a.nan:
        f = (a.m >> (63 - mb)) & ((1 << mb) - 1) | (1 << (mb - 1))
        return pk(a.sign, ones, f), (IE if a.kind == 'snan' else 0), 0
    if a.kind == 'inf':
        return pk(a.sign, ones, 0), 0, 0
    if a.kind == 'zero':
        return pk(a.sign, 0, 0), 0, 0
    kind, mag, flags, up = round_format(a.sign, a.val, mb + 1, emin, emax, ctl.rc, ctl.um_unmasked)
    c1 = 1 if (flags & PE and up) else 0
    if kind == 'inf':
        return pk(a.sign, ones, 0), flags, c1
    if mag == 0:
        return pk(a.sign, 0, 0), flags, c1
    E = floor_log2(mag)
    if E >= emin:
        f = int((mag / pow2(E) - 1) * (1 << mb))
        return pk(a.sign, E + bias, f), flags, c1
    return pk(a.sign, 0, int(mag / pow2(emin - mb))), flags, c1


def to_int(a, ctl, width, trunc):
    """FIST/FISTP/FISTTP -> (hex of the stored integer, flags, c1)."""
    lo, hi = -(1 << (width - 1)), (1 << (width - 1)) - 1
    indef = lo & ((1 << width) - 1)
    if a.kind == 'unsupported' or a.kind in ('inf', 'qnan', 'snan'):
        return indef, IE, 0
    if a.kind == 'zero':
        return 0, 0, 0
    rc = 3 if trunc else ctl.rc
    n = round_mag(a.val, a.sign, rc)
    inexact = Fraction(n) != a.val
    sv = -n if a.sign else n
    if sv < lo or sv > hi:
        return indef, IE, 0
    return sv & ((1 << width) - 1), (PE if inexact else 0), (1 if inexact and n > a.val else 0)


def rndint_res(a, ctl):
    r = pre(a)
    if r:
        return Res([r[0]], r[1])
    if a.kind in ('inf', 'zero'):
        return Res([a.h], 0)
    de = de_of(a)
    n = round_mag(a.val, a.sign, ctl.rc)
    inexact = Fraction(n) != a.val
    return Res([enc_ext(a.sign, Fraction(n))], de | (PE if inexact else 0), 1 if inexact and n > a.val else 0)


# ------------------------------------------------------- compare and xam ----
def compare_res(a, b, ctl, ordered):
    if a.kind == 'unsupported' or b.kind == 'unsupported':
        return Res([], IE, 0b1101)
    if a.nan or b.nan:
        snan = a.kind == 'snan' or b.kind == 'snan'
        return Res([], IE if (ordered or snan) else 0, 0b1101)
    inf_val = lambda x: (1 if x.sign == 0 else -1) * (10 ** 9999) if x.kind == 'inf' else (-x.val if x.sign else x.val)
    # infinities are mapped to +-(huge) which exceeds every binary80 value (< 2^16384 < 10^9999)
    x, y = inf_val(a), inf_val(b)
    de = de_of(a, b)
    if x > y:
        cc = 0
    elif x < y:
        cc = 1
    else:
        cc = 8
    return Res([], de, cc)


def xam_cc(a, empty):
    c1 = a.sign
    if empty:
        cls = 0b101
    else:
        cls = {'unsupported': 0b000, 'qnan': 0b001, 'snan': 0b001, 'normal': 0b010, 'inf': 0b011, 'zero': 0b100,
               'denormal': 0b110}[a.kind]
    c3, c2, c0 = cls >> 2 & 1, cls >> 1 & 1, cls & 1
    return c3 << 3 | c2 << 2 | c1 << 1 | c0


# ------------------------------------------------------ extract and scale ----
def extract_res(a, ctl):
    if a.kind == 'unsupported':
        return Res([indef80(), indef80()], IE)
    if a.nan:
        q = quiet(a)
        return Res([q, q], IE if a.kind == 'snan' else 0)
    if a.kind == 'inf':
        return Res([a.h, inf80(0)], 0)
    if a.kind == 'zero':
        return Res([a.h, inf80(1)], ZE)
    E = floor_log2(a.val)
    sig = enc_ext(a.sign, a.val / pow2(E))
    ex = pack(0, 0, 0) if E == 0 else enc_ext(1 if E < 0 else 0, Fraction(abs(E)))
    return Res([sig, ex], de_of(a))


def scale_res(a, b, ctl):
    """FSCALE: a (ST0) * 2^trunc(b (ST1))."""
    r = pre(a, b)
    if r:
        return Res([r[0]], r[1])
    de = de_of(a, b)
    if b.kind == 'inf':
        if b.sign == 0:
            if a.kind == 'zero':
                return Res([indef80()], IE)
            return Res([inf80(a.sign)], de)
        if a.kind == 'inf':
            return Res([indef80()], IE)
        return Res([pack(a.sign, 0, 0)], de)
    if a.kind in ('zero', 'inf'):
        return Res([a.h], de)
    n = int(b.val) * (-1 if b.sign else 1)  # trunc toward zero
    n = max(-100000, min(100000, n))
    ctl64 = Ctl((ctl.fcw & ~0x300) | 0x300)
    return round_arith(a.sign, a.val * pow2(n), ctl64, de)


def prem_res(a, b, ctl, nearest):
    """One FPREM/FPREM1 step. Returns Res with results [r], c = cc."""
    r = pre(a, b)
    if r:
        return Res([r[0]], r[1], 0)
    if a.kind == 'inf' or b.kind == 'zero':
        return Res([indef80()], IE, 0)
    de = de_of(a, b)
    if b.kind == 'inf' or a.kind == 'zero':
        kept = a.h
        raw = bytes.fromhex(kept)
        if int.from_bytes(raw[8:], 'little') & 0x7fff == 0 and raw[7] >> 7:
            # a pseudo-denormal comes back as the normal number it is (Rosetta 2)
            kept = raw[:8].hex() + (int.from_bytes(raw[8:], 'little') | 1).to_bytes(2, 'little').hex()
        return Res([kept], de, 0)
    va, vb = a.val, b.val
    D = floor_log2(va) - floor_log2(vb)
    if D < 64:
        q = va / vb
        if nearest:
            Q = round_mag(q, 0, 0)
        else:
            Q = q.numerator // q.denominator
        rem = va - Q * vb
        complete, qlow = True, Q & 7
    else:
        N = 63
        qq = (va / vb) / pow2(D - N)
        QQ = qq.numerator // qq.denominator
        rem = va - vb * QQ * pow2(D - N)
        complete, qlow = False, 0
    if rem == 0:
        out, sign = pack(a.sign, 0, 0), a.sign
    else:
        sign = a.sign ^ (1 if rem < 0 else 0)
        out = enc_ext(sign, abs(rem))
        if abs(rem) < pow2(EMIN) and ctl.um_unmasked:
            de |= UE
    cc = (0 if complete else 4) | ((qlow & 1) << 1) | ((qlow >> 1 & 1) << 3) | ((qlow >> 2 & 1))
    return Res([out], de, cc)


def prem_full(a, b, ctl, nearest):
    """Loop FPREM until C2 clears; the flags are the union over all passes. Returns (Res, last hex)."""
    flags = 0
    cur = a
    for _ in range(1000):
        res = prem_res(cur, b, ctl, nearest)
        flags |= res.flags
        if not (res.c & 4):
            return Res(res.results, flags, 0)
        cur = V(res.results[0])
    raise RuntimeError('fprem loop')


# -------------------------------------------------------------- constants ----
def _atan_inv(n, P):
    x = (1 << P) // n
    s = x
    n2 = n * n
    k = 1
    sign = 1
    while x:
        x //= n2
        k += 2
        sign = -sign
        s += sign * (x // k)
    return s


def _atanh_inv(n, P):
    x = (1 << P) // n
    s = x
    n2 = n * n
    k = 1
    while x:
        x //= n2
        k += 2
        s += x // k
    return s


PREC = 400
PI = 4 * (4 * _atan_inv(5, PREC) - _atan_inv(239, PREC))
LN2 = 2 * _atanh_inv(3, PREC)
LN10 = 3 * LN2 + 2 * _atanh_inv(9, PREC)  # ln10 = 3 ln2 + ln(5/4)
FIX = 1 << PREC
CONSTS = {  # name -> Fraction value (to ~2^-390)
    'fld1': Fraction(1),
    'fldz': Fraction(0),
    'fldpi': Fraction(PI, FIX),
    'fldln2': Fraction(LN2, FIX),
    'fldl2e': Fraction(FIX, LN2),
    'fldl2t': Fraction(LN10, LN2),
    'fldlg2': Fraction(LN2, LN10),
}


def const_res(name, ctl):
    """FLDx constants: the correctly rounded 64-bit value of the true constant under RC.
    This equals rounding Intel's internal 66-bit constant when its two extra bits are the truncated bits of the
    true value with the sticky bit jammed into the last one (SDM Vol. 1 8.3.8 does not publish the 66-bit values
    except for pi). Rosetta 2 agrees on all 7 constants and 4 rounding modes; no physical processor was
    available [open]. PC does not apply to constant loads."""
    if name == 'fldz':
        return Res([pack(0, 0, 0)], 0)
    if name == 'fld1':
        return Res([pack(0, 16383, 1 << 63)], 0)
    v = CONSTS[name]
    E = floor_log2(v)
    ulp64 = pow2(E - 63)
    m = round_mag(v / ulp64, 0, ctl.rc)
    return Res([enc_ext(0, m * ulp64)], 0, 0)


# ================================================================= generation
SPEC_NAMES = {}
ONE = pack(0, 16383, 1 << 63)


def rbits(n):
    return random.getrandbits(n)


def rnorm(lo, hi, signs=(0, 1)):
    e = max(-16382, min(16383, random.randint(min(lo, hi), max(lo, hi))))
    return pack(random.choice(signs), e + 16383, rbits(63) | (1 << 63))


def sparse_sig(maxbits=6):
    m = 1 << 63
    for _ in range(random.randint(0, maxbits)):
        m |= 1 << random.randint(0, 62)
    return m


def snorm(lo, hi, signs=(0, 1)):
    e = max(-16382, min(16383, random.randint(min(lo, hi), max(lo, hi))))
    return pack(random.choice(signs), e + 16383, sparse_sig())


def topbits(p, extra=0):
    """Significand with p random top bits (rest zero) -> exact at p bits."""
    m = (rbits(p - 1) | (1 << (p - 1))) << (64 - p)
    return m


def denorm():
    t = random.random()
    if t < 0.2:
        m = 1 << random.randint(0, 62)
    elif t < 0.3:
        m = (1 << 63) - 1
    elif t < 0.4:
        m = 1 << 63 | rbits(63)  # pseudo-denormal
    else:
        m = rbits(random.randint(1, 63)) or 1
    return pack(random.choice((0, 1)), 0, m)


def specials():
    out = []
    for s in (0, 1):
        out += [pack(s, 0, 0), inf80(s), pack(s, 0x7fff, 0xC000000000000000), pack(s, 0x7fff, 0xC000000000000001),
                pack(s, 0x7fff, 0x8000000000000001), pack(s, 0x7fff, 0xA000000000000000),
                pack(s, 0x7fff, 0xBFFFFFFFFFFFFFFF), pack(s, 0x7fff, 0xFFFFFFFFFFFFFFFF),
                pack(s, 1, 1 << 63), pack(s, 0x7ffe, (1 << 64) - 1), pack(s, 0, 1), pack(s, 0, (1 << 63) - 1),
                pack(s, 0, 1 << 63), pack(s, 0, (1 << 64) - 1), pack(s, 16383, 1 << 63), pack(s, 16384, 1 << 63),
                pack(s, 16382, 1 << 63), pack(s, 16384, 0xC000000000000000),
                pack(s, 0x7fff, 0), pack(s, 0x7fff, 1), pack(s, 5, 0), pack(s, 16383, 0x7FFFFFFFFFFFFFFF),
                pack(s, 0x7ffe, 0x4000000000000000), pack(s, 0, 0x8000000000000001)]
    return out


SPECIALS = specials()


def special():
    return random.choice(SPECIALS)


def anyop(near=None):
    """A random operand of any class (weights favour finite numbers)."""
    t = random.random()
    if t < 0.45:
        return rnorm(-30, 30)
    if t < 0.6:
        return snorm(-40, 40)
    if t < 0.72:
        return special()
    if t < 0.82:
        return denorm()
    if t < 0.88:
        return rnorm(-16445, 16383)
    if t < 0.92:  # arbitrary raw bytes, any class
        return pack(rbits(1), rbits(15), rbits(64))
    return rnorm(-70, 70)


def pair_arith(op):
    """A pair of operands aimed at rounding boundaries and range limits."""
    if random.random() < 0.04:
        s1 = random.choice((0, 1))
        if op in ('fadd', 'fsub'):  # sums that overflow, differences that underflow
            top = pack(s1, 0x7ffe, rbits(64) | (1 << 63))
            return top, pack(s1 ^ (op == 'fsub'), 0x7ffe - random.randint(0, 2), rbits(63) | (1 << 63))
        if op == 'fdiv':  # divide by zero, by denormals, huge ratios
            return anyop(), random.choice((pack(random.choice((0, 1)), 0, 0), denorm(), pack(0, 1, 1 << 63)))
        return pack(s1, 0x7ffe - random.randint(0, 3), rbits(63) | (1 << 63)), rnorm(0, 4)
    t = random.random()
    if t < 0.25:
        return anyop(), anyop()
    if t < 0.40:
        a, b = rnorm(-8, 8), rnorm(-8, 8)
        return a, b
    if t < 0.55:  # sparse operands: exact ties and exact results
        return snorm(-40, 40), snorm(-40, 40)
    if t < 0.70 and op in ('fadd', 'fsub'):
        p = random.choice((24, 53, 64))
        E = random.randint(-100, 100)
        s = random.choice((0, 1))
        a = pack(s, E + 16383, topbits(p))
        kind = random.random()
        if kind < 0.5:
            bm = 1 << 63
        elif kind < 0.75:
            bm = (1 << 63) | (1 << random.randint(0, 40))
        else:
            bm = (1 << 63) | 1
        eb = E - p + random.choice((0, 0, 0, 1, -1))
        b = pack(random.choice((0, 1)), eb + 16383, bm)
        return a, b
    if t < 0.70:
        return pack(random.choice((0, 1)), random.randint(1, 0x7ffe), sparse_sig(3)), anyop()
    if t < 0.82:  # range limits
        if op == 'fmul':
            ea = random.randint(-16382, 16383)
            eb = random.choice((-16382 - ea, 16383 - ea, -16382 - ea - 1, 16384 - ea, -16445 - ea, -16400 - ea))
            eb += random.randint(-3, 3)
            eb = max(-16382, min(16383, eb))
            return rnorm(ea, ea), rnorm(eb, eb)
        if op == 'fdiv':
            ea = random.randint(-16382, 16383)
            eb = random.choice((ea - 16383, ea + 16382, ea + 16383, ea - 16382, ea + 16445))
            eb += random.randint(-3, 3)
            eb = max(-16382, min(16383, eb))
            return rnorm(ea, ea), rnorm(eb, eb)
        # add / sub near the extremes
        ex = random.choice((16383, 16383, -16382, -16382, -16381))
        ea = ex - random.randint(0, 3)
        eb = ex - random.randint(0, 70)
        return rnorm(ea, ea), rnorm(eb, eb)
    if t < 0.92 and op in ('fmul', 'fdiv'):  # exact ties through products / quotients of short integers
        p = random.choice((24, 53))
        s1, s2 = random.choice((0, 1)), random.choice((0, 1))
        if op == 'fdiv':
            nb = random.randint(1, 63 - p - 1 if p == 53 else 30)
            b_int = rbits(nb) | (1 << (nb - 1))
            q_int = (rbits(p) | (1 << p) | 1)  # p+1 bits, last bit set: exactly halfway at p bits
            a_int = q_int * b_int
            if a_int.bit_length() > 64:
                a_int = (rbits(40) | (1 << 39))
            ea, eb = random.randint(-200, 200), random.randint(-200, 200)
            return mk(s1, a_int, ea), mk(s2, b_int, eb)
        a_int = rbits(random.randint(10, 40)) | 1
        b_int = rbits(random.randint(10, 40)) | 1
        return mk(s1, a_int, random.randint(-100, 100)), mk(s2, b_int, random.randint(-100, 100))
    # denormal-involved
    return denorm(), random.choice((denorm, anyop, lambda: rnorm(-20, 20)))()


def mk(sign, n, e2):
    """binary80 for n * 2^e2 (n a positive int of at most 64 significant bits)."""
    return enc_ext(sign, Fraction(n) * pow2(e2))


def fcw_cycle(i):
    return FCWS[i % 12]


def rand_fcw_unmasked():
    pc = random.choice((0, 2, 3))
    rc = random.randint(0, 3)
    masks = random.getrandbits(6)
    if masks == 0x3f:
        masks = 0x1f
    return (pc << 8) | (rc << 10) | masks | 0x40


OUT = []


def emit(line):
    OUT.append(line)


def gen_arith(op, fn, n_random, n_directed):
    for i in range(n_random * SCALE // 6):
        a, b = pair_arith(op)
        emit(fmt_res(op, FCWS[i % 12], [a, b], fn(V(a), V(b), Ctl(FCWS[i % 12])), Ctl(FCWS[i % 12])))
    for i in range(n_directed * SCALE):
        a, b = pair_arith(op)
        for f in FCWS:
            emit(fmt_res(op, f, [a, b], fn(V(a), V(b), Ctl(f)), Ctl(f)))
    for i in range(60 * SCALE):  # unmasked-exception control words
        a, b = pair_arith(op)
        f = rand_fcw_unmasked()
        emit(fmt_res(op, f, [a, b], fn(V(a), V(b), Ctl(f)), Ctl(f)))


def gen_unary(op, fn, gen, n_random, n_directed, unmasked=40):
    for i in range(n_random * SCALE // 6):
        a = gen()
        f = FCWS[i % 12]
        emit(fmt_res(op, f, [a], fn(V(a), Ctl(f)), Ctl(f)))
    for i in range(n_directed * SCALE):
        a = gen()
        for f in FCWS:
            emit(fmt_res(op, f, [a], fn(V(a), Ctl(f)), Ctl(f)))
    for i in range(unmasked * SCALE):
        a = gen()
        f = rand_fcw_unmasked()
        emit(fmt_res(op, f, [a], fn(V(a), Ctl(f)), Ctl(f)))


def sqrt_operand():
    t = random.random()
    if t < 0.3:
        return rnorm(-100, 100, (0,))
    if t < 0.5:  # perfect squares and neighbours
        x = rbits(random.randint(1, 32)) | 1
        e2 = random.randint(-60, 60) * 2
        v = x * x
        if random.random() < 0.3:
            v += random.choice((-1, 1))
        return mk(0, v, e2)
    if t < 0.6:
        return snorm(-50, 50, (0,))
    if t < 0.7:
        return rnorm(-16445, 16383, (0,))
    if t < 0.8:
        return denorm()
    if t < 0.9:
        return special()
    return anyop()


def f32_operand():
    t = random.random()
    if t < 0.3:
        return rnorm(-30, 30)
    if t < 0.45:  # around the single range limits
        return rnorm(random.choice((-160, -150, -149, -127, -126, -125, 126, 127, 128, 129)),
                     random.choice((-160, -150, -149, -127, -126, -125, 126, 127, 128, 129)))
    if t < 0.6:  # halfway at 24 bits
        E = random.choice((random.randint(-30, 30), -126, -127, -128, -140, -148, -149, -150, 127))
        s = random.choice((0, 1))
        return pack(s, E + 16383, topbits(24) | (1 << 39) if random.random() < 0.5 else topbits(24) | (1 << 39) | 1)
    if t < 0.7:
        return pack(random.choice((0, 1)), random.randint(-150, -125) + 16383, topbits(24) | random.choice((0, 1 << 39, 1)))
    if t < 0.85:
        return anyop()
    return special()


def f64_operand():
    t = random.random()
    if t < 0.3:
        return rnorm(-30, 30)
    if t < 0.45:
        return rnorm(random.choice((-1080, -1075, -1074, -1023, -1022, -1021, 1022, 1023, 1024, 1025)),
                     random.choice((-1080, -1075, -1074, -1023, -1022, -1021, 1022, 1023, 1024, 1025)))
    if t < 0.6:
        E = random.choice((random.randint(-30, 30), -1022, -1023, -1060, -1074, -1075, 1023))
        return pack(random.choice((0, 1)), E + 16383, topbits(53) | (1 << 10) | random.choice((0, 0, 1)))
    if t < 0.7:
        return pack(random.choice((0, 1)), random.randint(-1076, -1020) + 16383, topbits(53) | random.choice((0, 1 << 10, 1)))
    if t < 0.85:
        return anyop()
    return special()


def int_operand(width):
    t = random.random()
    lim = width - 1
    if t < 0.25:
        return rnorm(-3, lim + 1)
    if t < 0.45:  # x.5 / x.25 / x.75 and exact integers
        E = random.randint(0, lim - 1)
        m = rbits(E + 1) << (63 - E) | (1 << 63) if E < 63 else (1 << 63)
        # fraction bits: top E+1 bits integer part; add .5 pattern
        frac = random.choice((0, 0, 1 << (62 - E), 1 << (63 - E - 1) if E < 63 else 0, (1 << (62 - E)) | 1))
        m = ((rbits(E + 1) | (1 << E)) << (63 - E)) | (frac & ((1 << (63 - E)) - 1))
        return pack(random.choice((0, 1)), E + 16383, m | (1 << 63))
    if t < 0.6:  # boundaries 2^(w-1)
        E = lim
        s = random.choice((0, 1))
        if random.random() < 0.5:
            return pack(s, E + 16383, 1 << 63)
        return pack(s, E - 1 + 16383, ((1 << 64) - 1) ^ rbits(random.choice((0, 1, 2, 20))))
    if t < 0.75:
        return pack(random.choice((0, 1)), random.randint(-70, -1) + 16383, rbits(63) | (1 << 63))
    if t < 0.9:
        return anyop()
    return special()


def fld_bits(eb, mb):
    t = random.random()
    w = eb + mb + 1
    if t < 0.3:
        return rbits(w)
    if t < 0.5:  # denormals
        return (random.choice((0, 1)) << (w - 1)) | (rbits(random.randint(1, mb)))
    if t < 0.65:  # NaNs
        return (random.choice((0, 1)) << (w - 1)) | (((1 << eb) - 1) << mb) | rbits(mb)
    if t < 0.75:
        return (random.choice((0, 1)) << (w - 1)) | (((1 << eb) - 1) << mb)
    if t < 0.8:
        return random.choice((0, 1 << (w - 1)))
    return (random.choice((0, 1)) << (w - 1)) | (random.randint(1, (1 << eb) - 2) << mb) | rbits(mb)


def gen_all():
    for op, fn in (('fadd', lambda a, b, c: add_res(a, b, c)), ('fsub', lambda a, b, c: add_res(a, b, c, True)),
                   ('fmul', mul_res), ('fdiv', div_res)):
        gen_arith(op, fn, 2600, 70)
    gen_unary('fsqrt', sqrt_res, sqrt_operand, 2200, 60)
    gen_unary('frndint', rndint_res, lambda: int_operand(64) if random.random() < 0.7 else anyop(), 700, 20)
    # fld
    for kind, eb, mb in (('fld32', 8, 23), ('fld64', 11, 52)):
        for i in range(500 * SCALE // 6):
            bits = fld_bits(eb, mb)
            f = FCWS[i % 12]
            ctl = Ctl(f)
            res = fld_res(bits, eb, mb)
            emit(fmt_res(kind, f, ['%0*x' % ((eb + mb + 1) // 4, bits)], res, ctl))
        for i in range(30 * SCALE):
            bits = fld_bits(eb, mb)
            f = rand_fcw_unmasked()
            emit(fmt_res(kind, f, ['%0*x' % ((eb + mb + 1) // 4, bits)], fld_res(bits, eb, mb), Ctl(f)))
    # fst
    for kind, eb, mb, gen in (('fst32', 8, 23, f32_operand), ('fst64', 11, 52, f64_operand)):
        digits = (eb + mb + 1) // 4
        for i in range(1500 * SCALE // 6):
            a = gen()
            f = FCWS[i % 12]
            val, fl, c1 = to_ieee(V(a), Ctl(f), eb, mb)
            emit(fmt_res(kind, f, [a], Res(['%0*x' % (digits, val)], fl, c1), Ctl(f)))
        for i in range(120 * SCALE):
            a = gen()
            for f in FCWS:
                val, fl, c1 = to_ieee(V(a), Ctl(f), eb, mb)
                emit(fmt_res(kind, f, [a], Res(['%0*x' % (digits, val)], fl, c1), Ctl(f)))
        for i in range(30 * SCALE):
            a = gen()
            f = rand_fcw_unmasked()
            val, fl, c1 = to_ieee(V(a), Ctl(f), eb, mb)
            emit(fmt_res(kind, f, [a], Res(['%0*x' % (digits, val)], fl, c1), Ctl(f)))
    # fist / fisttp / fild
    for trunc in (False, True):
        for width in (16, 32, 64):
            kind = ('fisttp' if trunc else 'fist') + str(width)
            for i in range(700 * SCALE // 6):
                a = int_operand(width)
                f = FCWS[i % 12]
                val, fl, c1 = to_int(V(a), Ctl(f), width, trunc)
                emit(fmt_res(kind, f, [a], Res(['%0*x' % (width // 4, val)], fl, c1), Ctl(f)))
            for i in range(25 * SCALE):
                a = int_operand(width)
                for f in FCWS:
                    val, fl, c1 = to_int(V(a), Ctl(f), width, trunc)
                    emit(fmt_res(kind, f, [a], Res(['%0*x' % (width // 4, val)], fl, c1), Ctl(f)))
            for i in range(20 * SCALE):
                a = int_operand(width)
                f = rand_fcw_unmasked()
                val, fl, c1 = to_int(V(a), Ctl(f), width, trunc)
                emit(fmt_res(kind, f, [a], Res(['%0*x' % (width // 4, val)], fl, c1), Ctl(f)))
    for width in (16, 32, 64):
        lo, hi = -(1 << (width - 1)), (1 << (width - 1)) - 1
        for i in range(120 * SCALE):
            t = random.random()
            n = random.choice((lo, hi, 0, 1, -1, lo + 1, hi - 1)) if t < 0.3 else random.randint(lo, hi) >> random.randint(0, width - 1)
            f = FCWS[i % 12]
            h = enc_ext(1 if n < 0 else 0, Fraction(abs(n)))
            emit(fmt_res('fild%d' % width, f, ['%0*x' % (width // 4, n & ((1 << width) - 1))], Res([h], 0, 0), Ctl(f)))
    # compare
    for op, ordered in (('fcom', True), ('fucom', False)):
        for i in range(1100 * SCALE // 6):
            t = random.random()
            if t < 0.5:
                a, b = anyop(), anyop()
            elif t < 0.7:
                a = anyop()
                b = a if random.random() < 0.5 else pack(1 - V(a).sign, V(a).e, V(a).m)
            elif t < 0.85:
                a = rnorm(-3, 3)
                b = pack(V(a).sign, V(a).e, V(a).m ^ (1 << random.randint(0, 3)))
            else:
                a, b = special(), special()
            f = FCWS[i % 12]
            emit(fmt_res(op, f, [a, b], compare_res(V(a), V(b), Ctl(f), ordered), Ctl(f)))
        for i in range(40 * SCALE):
            a, b = anyop(), anyop()
            f = rand_fcw_unmasked()
            emit(fmt_res(op, f, [a, b], compare_res(V(a), V(b), Ctl(f), ordered), Ctl(f)))
    for i in range(500 * SCALE // 6):
        a = anyop()
        f = FCWS[i % 12]
        emit(fmt_res('ftst', f, [a], compare_res(V(a), V(pack(0, 0, 0)), Ctl(f), True), Ctl(f)))
    for i in range(40 * SCALE):
        a = anyop()
        f = rand_fcw_unmasked()
        emit(fmt_res('ftst', f, [a], compare_res(V(a), V(pack(0, 0, 0)), Ctl(f), True), Ctl(f)))
    # fxam
    for i in range(600 * SCALE // 6):
        a = anyop() if i >= len(SPECIALS) else SPECIALS[i]
        emit(fmt_res('fxam', 0x037f, [a], Res([], 0, xam_cc(V(a), False)), Ctl(0x037f)))
    for i in range(60 * SCALE):
        a = anyop()
        emit(fmt_res('fxam_empty', 0x037f, [a], Res([], 0, xam_cc(V(a), True)), Ctl(0x037f)))
    # fchs, fabs: only the sign changes, for every encoding
    for op, sgn in (('fchs', None), ('fabs', 0)):
        for i in range(400 * SCALE // 6):
            a = anyop()
            v = V(a)
            s = (1 - v.sign) if sgn is None else 0
            emit(fmt_res(op, 0x037f, [a], Res([pack(s, v.e, v.m)], 0, 0), Ctl(0x037f)))
    # fxtract
    gen_unary('fxtract', extract_res, lambda: anyop() if random.random() < 0.6 else rnorm(-16445, 16383), 900, 25)
    # fscale
    for i in range(1800 * SCALE // 6):
        t = random.random()
        if t < 0.35:
            a, b = rnorm(-60, 60), pack(random.choice((0, 1)), random.randint(-3, 14) + 16383, rbits(63) | (1 << 63))
        elif t < 0.55:  # near the range limits
            ea = random.randint(-16445, 16383)
            sh = random.choice((16383 - ea, -16382 - ea, -16445 - ea, 16384 - ea, -16383 - ea, -16400 - ea)) + random.randint(-2, 2)
            a = rnorm(max(ea, -16382), max(ea, -16382)) if ea >= -16382 else denorm()
            b = enc_ext(1 if sh < 0 else 0, Fraction(abs(sh)) + random.choice((0, 0, Fraction(1, 2), Fraction(3, 4))))
        elif t < 0.7:
            a, b = anyop(), anyop()
        elif t < 0.8:
            a, b = denorm(), rnorm(-3, 14)
        else:
            a, b = rnorm(-16445, 16383), pack(random.choice((0, 1)), random.randint(14, 40) + 16383, rbits(63) | (1 << 63))
        f = FCWS[i % 12]
        emit(fmt_res('fscale', f, [a, b], scale_res(V(a), V(b), Ctl(f)), Ctl(f)))
    for i in range(30 * SCALE):
        a, b = anyop(), anyop()
        f = rand_fcw_unmasked()
        emit(fmt_res('fscale', f, [a, b], scale_res(V(a), V(b), Ctl(f)), Ctl(f)))
    # fprem / fprem1 (single steps) and the full loops
    def prem_pair():
        t = random.random()
        if t < 0.35:
            return rnorm(-5, 70, (0, 1)), rnorm(-5, 12, (0, 1))
        if t < 0.55:
            ea = random.randint(-16445, 16383)
            return rnorm(ea, ea) if ea >= -16382 else denorm(), rnorm(ea - random.randint(0, 70), ea - random.randint(0, 70))
        if t < 0.7:
            return snorm(-3, 6), snorm(-3, 6)
        if t < 0.85:
            return anyop(), anyop()
        return rnorm(-100, 100), special()
    for op, nearest in (('fprem', False), ('fprem1', True)):
        for i in range(1200 * SCALE // 6):
            a, b = prem_pair()
            f = FCWS[i % 12]
            emit(fmt_res(op, f, [a, b], prem_res(V(a), V(b), Ctl(f), nearest), Ctl(f)))
        for i in range(40 * SCALE):
            a, b = prem_pair()
            f = rand_fcw_unmasked()
            emit(fmt_res(op, f, [a, b], prem_res(V(a), V(b), Ctl(f), nearest), Ctl(f)))
        for i in range(300 * SCALE // 6):
            a, b = prem_pair()
            if random.random() < 0.5:
                a = rnorm(-16445, 16383) if random.random() < 0.8 else a
            f = FCWS[i % 12]
            emit(fmt_res(op + '_full', f, [a, b], prem_full(V(a), V(b), Ctl(f), nearest), Ctl(f)))
    # the tininess boundary: products and quotients just below 2^-16382 that round up to it (not tiny after
    # rounding) or stay below it, for every precision and rounding mode
    for i in range(40 * SCALE):
        ones = (1 << 64) - 1
        if i % 2 == 0:
            x = -8192 + random.randint(-3, 3)
            ea, eb = x, -16384 - x + random.randint(-1, 1)
            a, b = pack(random.choice((0, 1)), ea + 16383, ones ^ rbits(random.choice((0, 1, 8, 40)))), \
                pack(random.choice((0, 1)), eb + 16383, ones ^ rbits(random.choice((0, 1, 8, 40))))
            if a[:16] == '0' * 16 or b[:16] == '0' * 16:
                continue
            op, fn = 'fmul', mul_res
        else:
            ea = random.randint(-16382, -8000)
            eb = random.randint(-8000, 16383)
            a = pack(random.choice((0, 1)), ea + 16383, ones ^ rbits(random.choice((0, 1, 8))))
            b = pack(random.choice((0, 1)), eb + 16383, (1 << 63) | rbits(random.choice((0, 1, 5, 20))))
            op, fn = 'fdiv', div_res
        for f in FCWS:
            emit(fmt_res(op, f, [a, b], fn(V(a), V(b), Ctl(f)), Ctl(f)))
    # constants
    for name in ('fld1', 'fldl2t', 'fldl2e', 'fldpi', 'fldlg2', 'fldln2', 'fldz'):
        for f in FCWS:
            emit(fmt_res(name, f, [], const_res(name, Ctl(f)), Ctl(f)))


if __name__ == '__main__':
    gen_all()
    sys.stdout.write('\n'.join(OUT) + '\n')
