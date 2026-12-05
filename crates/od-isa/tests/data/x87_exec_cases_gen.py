#!/usr/bin/env python3
"""Case generator of the x87 instruction-level cross-check (crates/od-isa/src/x87_exec.rs).

Writes the *inputs* of the cases to stdout, one per line (fixed seed):
    <prog> | <machine code hex> | <state> | <eflags> | <memory 32 bytes hex>
    prog   forms separated by ';', fields by ',' (see FORMS below; the Rust test parses the same text)
    state  fcw fsw ftw r0..r7 (physical registers R0..R7 as 20 hex digits in memory order, '-' for an empty one)
    eflags input arithmetic flags (CF PF AF ZF SF OF bits of RFLAGS, hex)
x87_exec_rosetta_probe.c executes the machine code under Rosetta 2 (FRSTOR the state, run, FNSAVE) and
prints the same line followed by " -> fcw fsw ftw r0..r7 memory ax eflags" (committed as
x87_exec_rosetta.txt). Rosetta 2 is a software x87 model, NOT a physical processor.

Case classes that Rosetta gets wrong against the SDM are not generated (EXCLUDED below, with the reason).
Usage: x87_exec_cases_gen.py [scale] > cases.txt; ./x87_exec_rosetta_probe < cases.txt | x87_exec_cases_gen.py --filter > x87_exec_rosetta.txt
"""
import random
import sys

SCALE = int(sys.argv[1]) if len(sys.argv) > 1 and sys.argv[1].isdigit() else 1
random.seed(20261205)

FCWS = [0x007f, 0x047f, 0x087f, 0x0c7f, 0x027f, 0x067f, 0x0a7f, 0x0e7f, 0x037f, 0x077f, 0x0b7f, 0x0f7f]

# Classes of cases that are adjusted or left out because Rosetta 2 deviates from the SDM or from the
# model (analysed in the report of the phase):
#  1. FILD / FLD ST(i) leave C1 untouched in Rosetta (SDM: C1 = 0 unless overflow): C1 is cleared in the
#     input status word of those two forms.
#  2. Two-register arithmetic and FSCALE/FPREM/FPREM1 with one operand empty and the other a NaN (also a
#     memory NaN operand with ST(0) empty): Rosetta returns the NaN, the SDM (stack underflow, masked) says
#     the real indefinite. Left out.
#  3. FPREM/FPREM1 step with C2 = 1 (exponent distance >= 64): the SDM lets the implementation choose how
#     many quotient bits one step removes (32..63) and leaves C0/C1/C3 undefined; Rosetta's choice differs
#     from the 63 bits of x87_core. Left out by the `--filter` pass over the probe output (the complete
#     remainder, C2 = 0, is compared).
#  4. FFREEP (DF C0+i) and the undocumented aliases (D9 D8+i, DC D0+i, DE D0+i, DD C8+i, DF C8+i, DF D0+i,
#     DF D8+i): Rosetta 2 does not decode them (SIGILL, after which every later case traps). They are
#     covered by the unit tests of tests/x87_exec.rs instead.
#  5. FLDCW that unmasks a pending exception flag: Rosetta leaves ES/B clear, the model sets them (the next
#     waiting instruction then stops with PendingException; see the unit tests). FLDCW that unmasks any
#     exception at all: Rosetta carries on when the exception is raised later, the model refuses.
#  6. FLD m32/m64 of a denormal into an occupied slot (stack overflow): Rosetta adds DE to the
#     stack-fault IE, the model reports IE only (DE is not raised together with an invalid operation).
#  7. FDIVR m32/m64 of a denormal by a zero ST(0): Rosetta reports DE with ZE for a memory operand, the
#     core (as for register operands, where Rosetta agrees) reports ZE only.
#  8. FXTRACT of a zero, denormal or pseudo-denormal onto an occupied slot: Rosetta adds ZE/DE to the
#     stack-fault IE, the model reports the stack fault only.


def b80(sign, e, m):
    return m.to_bytes(8, 'little').hex() + (((sign & 1) << 15) | e).to_bytes(2, 'little').hex()


def tag_of(h):
    b = bytes.fromhex(h)
    m = int.from_bytes(b[:8], 'little')
    e = int.from_bytes(b[8:], 'little') & 0x7fff
    if e == 0x7fff:
        return 2
    if e == 0:
        return 1 if m == 0 else 2
    return 0 if m >> 63 else 2


def rbits(n):
    return random.getrandbits(n)


def ext_value():
    t = random.random()
    s = rbits(1)
    if t < 0.35:
        return b80(s, random.randint(-30, 30) + 16383, rbits(63) | 1 << 63)
    if t < 0.5:
        return random.choice([b80(s, 16383, 1 << 63), b80(s, 16384, 1 << 63), b80(s, 16382, 1 << 63),
                              b80(s, 16384, 0xC000000000000000), b80(s, 16385, 0xA000000000000000)])
    if t < 0.58:
        return b80(s, 0, 0)
    if t < 0.66:
        return b80(s, 0, random.choice([1, rbits(63) or 1, 1 << 63, (1 << 63) - 1]))
    if t < 0.72:
        return b80(s, 0x7fff, 1 << 63)
    if t < 0.8:
        return b80(s, 0x7fff, random.choice([0xC000000000000000, 0xC000000000000001, 0xE000000000000000]))
    if t < 0.87:
        return b80(s, 0x7fff, random.choice([0x8000000000000001, 0xA000000000000000, 0x8000000000000100]))
    if t < 0.92:
        return b80(s, random.choice([0x7fff, 5, 16383, 1]), random.choice([0, 1, rbits(63)]))  # unsupported
    if t < 0.96:
        return b80(s, random.randint(1, 0x7ffe), rbits(63) | 1 << 63)
    return b80(s, random.choice([1, 0x7ffe]), rbits(63) | 1 << 63)


def fcw():
    return random.choice(FCWS)


def gen_state(need_full=0, need_free=0, extra_fcws=None):
    """(fcw, fsw, ftw, regs) with consistent tags; None regs are empty."""
    top = random.randrange(8)
    mode = random.random()
    full = [False] * 8  # by logical index
    if mode < 0.7:
        depth = random.choice([0, 1, 2, 3, 4, 5, 6, 7, 8] + [need_full, need_full + 1] * 4)
        depth = max(0, min(8, depth))
        for i in range(depth):
            full[i] = True
    else:
        full = [random.random() < 0.5 for _ in range(8)]
    if random.random() < 0.8:
        for i in range(min(need_full, 8)):
            full[i] = True
    if need_free and random.random() < 0.85:
        full[7] = False
    regs = [None] * 8
    for i in range(8):
        phys = (top + i) & 7
        if full[i]:
            regs[phys] = ext_value()
    f = random.choice(extra_fcws or FCWS)
    sw = (top << 11) | (random.getrandbits(6) if random.random() < 0.5 else 0)
    if random.random() < 0.3:
        sw |= 0x40
    for bit in (0x100, 0x200, 0x400, 0x4000):
        if random.random() < 0.5:
            sw |= bit
    ftw = 0
    for p in range(8):
        t = 3 if regs[p] is None else tag_of(regs[p])
        ftw |= t << (2 * p)
    return f, sw, ftw, regs


def fmt_state(st):
    f, sw, ftw, regs = st
    return '%04x %04x %04x %s' % (f, sw, ftw, ' '.join('-' if r is None else r for r in regs))


def mem_bytes():
    return bytes(rbits(8) for _ in range(32))


def f32_pattern():
    t = random.random()
    s = rbits(1) << 31
    if t < 0.4:
        return s | random.randint(100, 150) << 23 | rbits(23)
    if t < 0.5:
        return s | rbits(23)  # denormal or zero
    if t < 0.58:
        return s | 0xff << 23  # inf
    if t < 0.68:
        return s | 0xff << 23 | rbits(23) | 1  # NaN, quiet or signaling
    if t < 0.75:
        return s | 0x7f << 23  # about 1
    if t < 0.8:
        return s | 0xfe << 23 | rbits(23)  # huge
    return s | rbits(31)


def f64_pattern():
    t = random.random()
    s = rbits(1) << 63
    if t < 0.4:
        return s | random.randint(1000, 1046) << 52 | rbits(52)
    if t < 0.5:
        return s | rbits(52)
    if t < 0.58:
        return s | 0x7ff << 52
    if t < 0.68:
        return s | 0x7ff << 52 | rbits(52) | 1
    if t < 0.75:
        return s | 0x3ff << 52
    if t < 0.8:
        return s | 0x7fe << 52 | rbits(52)
    return s | rbits(63)


def int_pattern(bits):
    t = random.random()
    lim = 1 << (bits - 1)
    if t < 0.2:
        return random.choice([0, 1, lim - 1, lim, (1 << bits) - 1, 3, 10]) & ((1 << bits) - 1)
    return rbits(bits) >> random.randint(0, bits - 1)


def w16():
    """A control word for FLDCW: mostly masked ones (a trap would stop the case), reserved bits now and then."""
    t = random.random()
    if t < 0.1:
        return rbits(16)
    return random.choice(FCWS) | (random.choice([0, 0, 0x40, 0x80, 0xc0, 0xe000, 0x1000]) if t < 0.5 else 0)


def memory_for(kind):
    """32 bytes with the operand of the given kind in slot 0 and (a different) one in slot 1."""
    gen = {'m32': lambda: f32_pattern().to_bytes(4, 'little'), 'm64': lambda: f64_pattern().to_bytes(8, 'little'),
           'm80': lambda: bytes.fromhex(ext_value()), 'i16': lambda: int_pattern(16).to_bytes(2, 'little'),
           'i32': lambda: int_pattern(32).to_bytes(4, 'little'), 'i64': lambda: int_pattern(64).to_bytes(8, 'little'),
           'w16': lambda: w16().to_bytes(2, 'little'), None: lambda: b''}[kind]
    out = bytearray(rbits(8) for _ in range(32))
    for slot in (0, 1):
        v = gen()
        out[16 * slot:16 * slot + len(v)] = v
    return bytes(out)


# ------------------------------------------------------------------ encodings
ARITH = ['fadd', 'fmul', 'fcom', 'fcomp', 'fsub', 'fsubr', 'fdiv', 'fdivr']
REG_BASE = {  # (opcode byte, second byte base) of the register forms; Intel mnemonics, SDM Vol. 2
    ('fadd', 'st0', 'sti'): (0xD8, 0xC0), ('fmul', 'st0', 'sti'): (0xD8, 0xC8),
    ('fsub', 'st0', 'sti'): (0xD8, 0xE0), ('fsubr', 'st0', 'sti'): (0xD8, 0xE8),
    ('fdiv', 'st0', 'sti'): (0xD8, 0xF0), ('fdivr', 'st0', 'sti'): (0xD8, 0xF8),
    ('fadd', 'sti', 'st0'): (0xDC, 0xC0), ('fmul', 'sti', 'st0'): (0xDC, 0xC8),
    ('fsubr', 'sti', 'st0'): (0xDC, 0xE0), ('fsub', 'sti', 'st0'): (0xDC, 0xE8),
    ('fdivr', 'sti', 'st0'): (0xDC, 0xF0), ('fdiv', 'sti', 'st0'): (0xDC, 0xF8),
    ('faddp',): (0xDE, 0xC0), ('fmulp',): (0xDE, 0xC8),
    ('fsubrp',): (0xDE, 0xE0), ('fsubp',): (0xDE, 0xE8),
    ('fdivrp',): (0xDE, 0xF0), ('fdivp',): (0xDE, 0xF8),
}
FIXED = {
    'fld1': (0xD9, 0xE8), 'fldl2t': (0xD9, 0xE9), 'fldl2e': (0xD9, 0xEA), 'fldpi': (0xD9, 0xEB),
    'fldlg2': (0xD9, 0xEC), 'fldln2': (0xD9, 0xED), 'fldz': (0xD9, 0xEE),
    'fchs': (0xD9, 0xE0), 'fabs': (0xD9, 0xE1), 'ftst': (0xD9, 0xE4), 'fxam': (0xD9, 0xE5),
    'fxtract': (0xD9, 0xF4), 'fprem1': (0xD9, 0xF5), 'fdecstp': (0xD9, 0xF6), 'fincstp': (0xD9, 0xF7),
    'fprem': (0xD9, 0xF8), 'fsqrt': (0xD9, 0xFA), 'frndint': (0xD9, 0xFC), 'fscale': (0xD9, 0xFD),
    'fnop': (0xD9, 0xD0), 'fcompp': (0xDE, 0xD9), 'fucompp': (0xDA, 0xE9),
    'fnclex': (0xDB, 0xE2), 'fninit': (0xDB, 0xE3),
}
REG_I = {  # families taking ST(i) in the low three bits
    'fld,st': (0xD9, 0xC0), 'fxch': (0xD9, 0xC8), 'fst,st': (0xDD, 0xD0), 'fstp,st': (0xDD, 0xD8),
    'ffree': (0xDD, 0xC0), 'ffreep': (0xDF, 0xC0),
    'fcom,st': (0xD8, 0xD0), 'fcomp,st': (0xD8, 0xD8), 'fucom': (0xDD, 0xE0), 'fucomp': (0xDD, 0xE8),
    'fcomi': (0xDB, 0xF0), 'fucomi': (0xDB, 0xE8), 'fcomip': (0xDF, 0xF0), 'fucomip': (0xDF, 0xE8),
    # aliases
    'fstp_d9': (0xD9, 0xD8), 'fstp_dfd0': (0xDF, 0xD0), 'fstp_dfd8': (0xDF, 0xD8), 'fxch_ddc8': (0xDD, 0xC8),
    'fxch_dfc8': (0xDF, 0xC8), 'fcom_dcd0': (0xDC, 0xD0), 'fcomp_dcd8': (0xDC, 0xD8), 'fcomp_ded0': (0xDE, 0xD0),
    'fcmovb': (0xDA, 0xC0), 'fcmove': (0xDA, 0xC8), 'fcmovbe': (0xDA, 0xD0), 'fcmovu': (0xDA, 0xD8),
    'fcmovnb': (0xDB, 0xC0), 'fcmovne': (0xDB, 0xC8), 'fcmovnbe': (0xDB, 0xD0), 'fcmovnu': (0xDB, 0xD8),
}
MEM_OPC = {  # (mnemonic, size) -> (opcode, reg field)
    ('fld', 'm32'): (0xD9, 0), ('fld', 'm64'): (0xDD, 0), ('fld', 'm80'): (0xDB, 5),
    ('fst', 'm32'): (0xD9, 2), ('fstp', 'm32'): (0xD9, 3), ('fst', 'm64'): (0xDD, 2), ('fstp', 'm64'): (0xDD, 3),
    ('fstp', 'm80'): (0xDB, 7),
    ('fild', 'm16'): (0xDF, 0), ('fild', 'm32'): (0xDB, 0), ('fild', 'm64'): (0xDF, 5),
    ('fist', 'm16'): (0xDF, 2), ('fist', 'm32'): (0xDB, 2),
    ('fistp', 'm16'): (0xDF, 3), ('fistp', 'm32'): (0xDB, 3), ('fistp', 'm64'): (0xDF, 7),
    ('fisttp', 'm16'): (0xDF, 1), ('fisttp', 'm32'): (0xDB, 1), ('fisttp', 'm64'): (0xDD, 1),
    ('fldcw', 'm16'): (0xD9, 5), ('fnstcw', 'm16'): (0xD9, 7), ('fnstsw', 'm16'): (0xDD, 7),
}


def encode_form(text):
    f = text.split(',')
    name = f[0]
    if name in FIXED:
        return bytes(FIXED[name])
    if name == 'fnstsw' and f[1] == 'ax':
        return bytes([0xDF, 0xE0])
    def modrm(reg, slot):
        # [rdi] / [rdi+16]: RAX is not usable as the base, FNSTSW AX overwrites it
        return bytes([reg << 3 | 7]) if slot == 0 else bytes([0x40 | reg << 3 | 7, 0x10])
    if len(f) >= 3 and f[1] in ('m32', 'm64', 'm80', 'm16') and (name, f[1]) in MEM_OPC:
        op, reg = MEM_OPC[(name, f[1])]
        return bytes([op]) + modrm(reg, int(f[2]))
    if len(f) == 3 and f[1] in ('m32', 'm64', 'm16') and name in ('fadd', 'fmul', 'fsub', 'fsubr', 'fdiv', 'fdivr', 'fcom', 'fcomp'):
        return bytes([0xD8 if f[1] == 'm32' else 0xDC]) + modrm(ARITH.index(name), int(f[2]))
    if len(f) == 3 and name in ('fiadd', 'fimul', 'fisub', 'fisubr', 'fidiv', 'fidivr', 'ficom', 'ficomp'):
        idx = ['fiadd', 'fimul', 'ficom', 'ficomp', 'fisub', 'fisubr', 'fidiv', 'fidivr'].index(name)
        return bytes([0xDE if f[1] == 'i16' else 0xDA]) + modrm(idx, int(f[2]))
    if name in ('fadd', 'fmul', 'fsub', 'fsubr', 'fdiv', 'fdivr') and len(f) == 4:
        base = REG_BASE[(name, f[1], f[2])]
        return bytes([base[0], base[1] + int(f[3])])
    if name in ('faddp', 'fmulp', 'fsubp', 'fsubrp', 'fdivp', 'fdivrp'):
        base = REG_BASE[(name,)]
        return bytes([base[0], base[1] + int(f[1])])
    key = ','.join(f[:2]) if (name in ('fld', 'fst', 'fstp', 'fcom', 'fcomp') and f[1] == 'st') else name
    if key in REG_I:
        base = REG_I[key]
        return bytes([base[0], base[1] + int(f[-1])])
    raise ValueError(text)


def encode(prog):
    return b''.join(encode_form(t) for t in prog.split(';'))


def is_nan_hex(h):
    if h is None:
        return False
    b = bytes.fromhex(h)
    m = int.from_bytes(b[:8], 'little')
    e = int.from_bytes(b[8:], 'little') & 0x7fff
    return e == 0x7fff and m >> 63 == 1 and m & ((1 << 63) - 1) != 0


def mem_is_nan(mem, size, slot):
    if size == 'm32':
        v = int.from_bytes(mem[16 * slot:16 * slot + 4], 'little')
        return v >> 23 & 0xff == 0xff and v & 0x7fffff != 0
    v = int.from_bytes(mem[16 * slot:16 * slot + 8], 'little')
    return v >> 52 & 0x7ff == 0x7ff and v & ((1 << 52) - 1) != 0


def mem_is_denormal(mem, size, slot):
    if size == 'm32':
        v = int.from_bytes(mem[16 * slot:16 * slot + 4], 'little')
        return v >> 23 & 0xff == 0 and v & 0x7fffff != 0
    v = int.from_bytes(mem[16 * slot:16 * slot + 8], 'little')
    return v >> 52 & 0x7ff == 0 and v & ((1 << 52) - 1) != 0


def fcmov_condition(name, eflags):
    cf, pf, zf = eflags & 1 != 0, eflags & 4 != 0, eflags & 0x40 != 0
    return {'b': cf, 'e': zf, 'be': cf or zf, 'u': pf, 'nb': not cf, 'ne': not zf, 'nbe': not (cf or zf),
            'nu': not pf}[name[5:]]


def adjust(prog, st, mem, eflags):
    """Class 1 (C1 cleared), classes 2, 5, 6, 7, 8 (None: leave the case out)."""
    f, sw, ftw, regs = st
    forms = [t.split(',') for t in prog.split(';')]
    first = forms[0]
    name = first[0]
    top = (sw >> 11) & 7
    if name == 'fild' or (name == 'fld' and first[1] == 'st'):
        sw &= ~0x200
    empty = lambda i: regs[(top + i) & 7] is None
    nan = lambda i: is_nan_hex(regs[(top + i) & 7])
    pair = None
    if name in ('fadd', 'fmul', 'fsub', 'fsubr', 'fdiv', 'fdivr') and first[1] in ('st0', 'sti'):
        pair = (0, int(first[3]))
    elif name in ('faddp', 'fmulp', 'fsubp', 'fsubrp', 'fdivp', 'fdivrp'):
        pair = (0, int(first[1]))
    elif name in ('fscale', 'fprem', 'fprem1'):
        pair = (0, 1)
    if pair and ((empty(pair[0]) and nan(pair[1])) or (empty(pair[1]) and nan(pair[0]))):
        return None
    # class 2 with a memory operand
    if name in ('fadd', 'fmul', 'fsub', 'fsubr', 'fdiv', 'fdivr') and first[1] in ('m32', 'm64'):
        if empty(0) and mem_is_nan(mem, first[1], int(first[2])):
            return None
    # class 6: FLD m32/m64 of a denormal when the push slot is occupied
    valid = [r is not None for r in regs]
    t_top = top
    for t in forms:
        n = t[0]
        pushes = n in ('fld1', 'fldl2t', 'fldl2e', 'fldpi', 'fldlg2', 'fldln2', 'fldz', 'fld', 'fild')
        if n == 'fld' and t[1] in ('m32', 'm64') and mem_is_denormal(mem, t[1], int(t[2])) and valid[(t_top - 1) & 7]:
            return None
        if pushes:
            t_top = (t_top - 1) & 7
            valid[t_top] = True
        elif n in ('fstp', 'fistp', 'fisttp', 'fcomp', 'ficomp', 'fucomp', 'fcomip', 'fucomip') or \
                (n.endswith('p') and n.startswith('f') and n[1:-1] in ('add', 'mul', 'sub', 'subr', 'div', 'divr')):
            valid[t_top] = False
            t_top = (t_top + 1) & 7
        elif n in ('fcompp', 'fucompp'):
            valid[t_top] = False
            valid[(t_top + 1) & 7] = False
            t_top = (t_top + 2) & 7
    # class 7: FDIVR m32/m64 (mem / ST0) of a denormal by a zero ST(0)
    if name == 'fdivr' and first[1] in ('m32', 'm64') and mem_is_denormal(mem, first[1], int(first[2])):
        r0 = regs[top]
        if r0 is not None and bytes.fromhex(r0)[:8] == bytes(8) and int.from_bytes(bytes.fromhex(r0)[8:], 'little') & 0x7fff == 0:
            return None
    # class 8: FXTRACT of a zero onto an occupied slot
    if name == 'fxtract' and regs[top] is not None and regs[(top - 1) & 7] is not None:
        if int.from_bytes(bytes.fromhex(regs[top])[8:], 'little') & 0x7fff == 0:
            return None
    # class 5: FLDCW that unmasks a pending flag
    for t in forms:
        if t[0] == 'fldcw':
            cw = int.from_bytes(mem[16 * int(t[2]):16 * int(t[2]) + 2], 'little')
            if sw & 0x3f & ~cw or cw & 0x3f != 0x3f:
                return None
    return f, sw, ftw, regs


def emit(prog, st, mem_kind, flags=None):
    eflags = flags if flags is not None else random.choice([0, 1, 4, 0x40, 5, 0x41, 0x44, 0x45, 0x85, 0x8d5, 0x800, 0x10])
    mem = memory_for(mem_kind)
    st = adjust(prog, st, mem, eflags)
    if st is None:
        return
    print('%s | %s | %s | %x | %s' % (prog, encode(prog).hex(), fmt_state(st), eflags, mem.hex()))


def filter_output():
    """Class 3: drop the lines of programs with FPREM/FPREM1 whose final status word has C2 = 1; add the header.
    A case that trapped in the probe is an error (the generator avoids them), not something to drop."""
    print('# x87_exec cross-check: expectations of Rosetta 2 (a software x87 model, NOT a physical processor).')
    print('# Generated by x87_exec_cases_gen.py (inputs) and x87_exec_rosetta_probe.c (results); see the generator for')
    print('# the case classes that are left out. Line: program | machine code | fcw fsw ftw R0..R7 | eflags | memory')
    print('#   -> fcw fsw ftw R0..R7 (physical order, "-" = empty) memory ax eflags')
    traps = incomplete = kept = 0
    for line in sys.stdin:
        line = line.rstrip('\n')
        prog = line.split(' | ')[0]
        out = line.split(' -> ')[1].split(' ')
        if out[0] == 'trap':
            traps += 1
            continue
        if ('fprem' in prog) and int(out[1], 16) & 0x400:
            incomplete += 1
            continue
        kept += 1
        print(line)
    sys.stderr.write('kept %d, incomplete FPREM steps dropped %d, traps %d\n' % (kept, incomplete, traps))
    if traps:
        sys.exit('%d cases trapped in the probe' % traps)


def many(n, prog_fn, mem_kind=None, need_full=0, need_free=0, fcws=None, flags=None):
    for _ in range(n * SCALE):
        emit(prog_fn(), gen_state(need_full, need_free, fcws), mem_kind, flags)


def idx():
    return random.randrange(8)


def main():
    N = 55
    # loads and stores
    for size in ('m32', 'm64', 'm80'):
        many(N, lambda: 'fld,%s,%d' % (size, random.randrange(2)), size, 0, 1)
    many(N, lambda: 'fld,st,%d' % idx(), None, 1, 1)
    for size in ('m32', 'm64'):
        for m in ('fst', 'fstp'):
            many(N, lambda: '%s,%s,%d' % (m, size, random.randrange(2)), None, 1)
    many(N, lambda: 'fstp,m80,%d' % random.randrange(2), None, 1)
    many(N, lambda: 'fst,st,%d' % idx(), None, 1)
    many(N, lambda: 'fstp,st,%d' % idx(), None, 1)
    for size in ('m16', 'm32', 'm64'):
        many(N, lambda: 'fild,%s,%d' % (size, random.randrange(2)), 'i' + size[1:], 0, 1)
    for size in ('m16', 'm32'):
        many(N, lambda: 'fist,%s,%d' % (size, random.randrange(2)), None, 1)
    for size in ('m16', 'm32', 'm64'):
        many(N, lambda: 'fistp,%s,%d' % (size, random.randrange(2)), None, 1)
        many(N, lambda: 'fisttp,%s,%d' % (size, random.randrange(2)), None, 1)
    for c in ('fld1', 'fldl2t', 'fldl2e', 'fldpi', 'fldlg2', 'fldln2', 'fldz'):
        many(N // 2, lambda: c, None, 0, 1)
    # arithmetic
    for op in ('fadd', 'fmul', 'fsub', 'fsubr', 'fdiv', 'fdivr'):
        for size, kind in (('m32', 'm32'), ('m64', 'm64')):
            many(N, lambda: '%s,%s,%d' % (op, size, random.randrange(2)), kind, 1)
        for size in ('i16', 'i32'):
            many(N // 2, lambda: 'fi%s,%s,%d' % (op[1:], size, random.randrange(2)), size, 1)
        many(N, lambda: '%s,st0,sti,%d' % (op, idx()), None, 2)
        many(N, lambda: '%s,sti,st0,%d' % (op, idx()), None, 2)
        many(N, lambda: '%sp,%d' % (op, idx()), None, 2)
    # comparison
    for m in ('fcom', 'fcomp'):
        for size in ('m32', 'm64'):
            many(N, lambda: '%s,%s,%d' % (m, size, random.randrange(2)), size, 1)
        many(N, lambda: '%s,st,%d' % (m, idx()), None, 2)
    for m in ('ficom', 'ficomp'):
        for size in ('i16', 'i32'):
            many(N // 2, lambda: '%s,%s,%d' % (m, size, random.randrange(2)), size, 1)
    for m in ('fucom', 'fucomp', 'fcomi', 'fcomip', 'fucomi', 'fucomip'):
        many(N, lambda: '%s,%d' % (m, idx()), None, 2)
    for m in ('fcompp', 'fucompp', 'ftst', 'fxam'):
        many(N, lambda: m, None, 2)
    many(N // 2, lambda: 'fxam', None, 0)
    for c in ('b', 'e', 'be', 'u', 'nb', 'ne', 'nbe', 'nu'):
        many(N // 2, lambda: 'fcmov%s,%d' % (c, idx()), None, 2)
    # unary and the rest
    for m in ('fchs', 'fabs', 'fsqrt', 'frndint', 'fxtract', 'fscale', 'fprem', 'fprem1'):
        many(N, lambda: m, None, 2, 1 if m == 'fxtract' else 0)
    many(N, lambda: 'fxch,%d' % idx(), None, 2)
    for m in ('fnop', 'fincstp', 'fdecstp'):
        many(N // 3, lambda: m, None, 0)
    many(N // 2, lambda: 'ffree,%d' % idx(), None, 0)
    # FFREEP and the undocumented aliases are left out (class 4): Rosetta 2 raises SIGILL on them.
    # control
    many(N // 3, lambda: 'fninit', None, 0)
    many(N // 3, lambda: 'fnclex', None, 0)
    many(N, lambda: 'fldcw,m16,%d' % random.randrange(2), 'w16', 0)
    many(N // 3, lambda: 'fnstcw,m16,%d' % random.randrange(2), None, 0)
    many(N // 3, lambda: 'fnstsw,m16,%d' % random.randrange(2), None, 0)
    many(N // 3, lambda: 'fnstsw,ax', None, 0)
    # sequences of typical 32-bit code
    seqs = [
        ('fld,m64,0;fmul,m64,1;fstp,m64,0', 'm64', 0, 1),
        ('fild,m32,0;fdiv,m64,1;fistp,m32,0', 'i32', 0, 1),
        ('fld,m64,0;fcomp,m64,1;fnstsw,ax', 'm64', 0, 1),
        ('fldz;fld,m64,0;fucomip,1;fstp,st,0', 'm64', 0, 2),
        ('fnstcw,m16,0;fldcw,m16,1;fistp,m64,1;fldcw,m16,0', 'w16', 1, 1),
        ('fld,m32,0;fld,m32,1;faddp,1;fsqrt;fstp,m64,0', 'm32', 0, 2),
        ('fld,m80,0;fxch,1;fsubrp,1;fabs', 'm80', 0, 2),
        ('fld1;fldpi;fscale;fprem;fnstsw,ax;fstp,m80,0', None, 0, 2),
    ]
    for prog, kind, need, free in seqs:
        many(N // 2, lambda: prog, kind, 2, 1)


if __name__ == '__main__':
    if '--filter' in sys.argv:
        filter_output()
    else:
        main()
