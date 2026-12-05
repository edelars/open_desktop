//! Tests of `od_isa::x87_exec`: the instruction level of the x87 over the FPU state.
//!
//! * `data/x87_exec_rosetta.txt`: cases of `data/x87_exec_cases_gen.py` executed by
//!   `data/x87_exec_rosetta_probe.c` under Rosetta 2 (a software x87 model, NOT a physical processor; the
//!   classes where it deviates from the SDM are left out by the generator). Every line is replayed and the
//!   complete state (control word, status word, tag word, registers that are not empty, memory, AX, the
//!   arithmetic flags) is compared. `X87_EXEC_REFERENCE=<file>` replays another file of the same format.
//! * unit tests per form and typical 32-bit (MSVC) code sequences.
//! * a random-state/random-form run that must never panic.

use od_isa::state::{X87State, X87Tag};
use od_isa::x87_core::{Class, Constant, Ext80, Tag};
use od_isa::x87_exec::*;
use std::collections::BTreeMap;

const ROSETTA: &str = include_str!("data/x87_exec_rosetta.txt");

// ------------------------------------------------------------------ text forms of the case files

fn parse_form(text: &str, eflags: u64) -> (X87Form, Option<usize>) {
    let f: Vec<&str> = text.split(',').collect();
    let num = |s: &str| s.parse::<usize>().unwrap();
    let idx = |s: &str| s.parse::<u8>().unwrap();
    let slot = |i: usize| Some(num(f[i]));
    let float_size = |s: &str| match s {
        "m32" => X87FloatSize::F32,
        "m64" => X87FloatSize::F64,
        _ => X87FloatSize::F80,
    };
    let int_size = |s: &str| match s {
        "m16" | "i16" => X87IntSize::I16,
        "m32" | "i32" => X87IntSize::I32,
        _ => X87IntSize::I64,
    };
    let cf = eflags & 1 != 0;
    let pf = eflags & 4 != 0;
    let zf = eflags & 0x40 != 0;
    let arith = |name: &str| match name {
        "add" => Some(X87ArithOp::Add),
        "mul" => Some(X87ArithOp::Mul),
        "sub" => Some(X87ArithOp::Sub),
        "subr" => Some(X87ArithOp::SubR),
        "div" => Some(X87ArithOp::Div),
        "divr" => Some(X87ArithOp::DivR),
        _ => None,
    };
    let name = f[0];
    match name {
        "fld" if f[1] == "st" => (X87Form::FldSt(idx(f[2])), None),
        "fld" => (X87Form::FldMem(float_size(f[1])), slot(2)),
        "fst" | "fstp" if f[1] == "st" => (
            X87Form::FstSt {
                index: idx(f[2]),
                pop: name == "fstp",
            },
            None,
        ),
        "fst" | "fstp" => (
            X87Form::FstMem {
                size: float_size(f[1]),
                pop: name == "fstp",
            },
            slot(2),
        ),
        "fild" => (X87Form::Fild(int_size(f[1])), slot(2)),
        "fist" | "fistp" => (
            X87Form::Fist {
                size: int_size(f[1]),
                pop: name == "fistp",
            },
            slot(2),
        ),
        "fisttp" => (X87Form::Fisttp(int_size(f[1])), slot(2)),
        "fld1" => (X87Form::Const(Constant::One), None),
        "fldl2t" => (X87Form::Const(Constant::Log2Ten), None),
        "fldl2e" => (X87Form::Const(Constant::Log2E), None),
        "fldpi" => (X87Form::Const(Constant::Pi), None),
        "fldlg2" => (X87Form::Const(Constant::Log10Two), None),
        "fldln2" => (X87Form::Const(Constant::LnTwo), None),
        "fldz" => (X87Form::Const(Constant::Zero), None),
        "fcom" | "fcomp" | "ficom" | "ficomp" => {
            let operand = match f[1] {
                "st" => X87CompareOperand::Sti(idx(f[2])),
                "m32" => X87CompareOperand::MemF32,
                "m64" => X87CompareOperand::MemF64,
                "i16" => X87CompareOperand::MemI16,
                _ => X87CompareOperand::MemI32,
            };
            let pops = u8::from(name.ends_with('p'));
            let s = if f[1] == "st" { None } else { slot(2) };
            (
                X87Form::Compare {
                    operand,
                    unordered: false,
                    pops,
                },
                s,
            )
        }
        "fcom_dcd0" => (cmp_sti(idx(f[1]), false, 0), None),
        "fcomp_dcd8" | "fcomp_ded0" => (cmp_sti(idx(f[1]), false, 1), None),
        "fucom" => (cmp_sti(idx(f[1]), true, 0), None),
        "fucomp" => (cmp_sti(idx(f[1]), true, 1), None),
        "fcompp" => (cmp_sti(1, false, 2), None),
        "fucompp" => (cmp_sti(1, true, 2), None),
        "ftst" => (X87Form::Ftst, None),
        "fxam" => (X87Form::Fxam, None),
        "fcomi" | "fcomip" | "fucomi" | "fucomip" => (
            X87Form::Fcomi {
                index: idx(f[1]),
                unordered: name.starts_with("fu"),
                pop: name.ends_with('p'),
            },
            None,
        ),
        "fcmovb" | "fcmove" | "fcmovbe" | "fcmovu" | "fcmovnb" | "fcmovne" | "fcmovnbe"
        | "fcmovnu" => {
            let condition = match &name[5..] {
                "b" => cf,
                "e" => zf,
                "be" => cf || zf,
                "u" => pf,
                "nb" => !cf,
                "ne" => !zf,
                "nbe" => !(cf || zf),
                _ => !pf,
            };
            (
                X87Form::Fcmov {
                    index: idx(f[1]),
                    condition,
                },
                None,
            )
        }
        "fchs" => (X87Form::Fchs, None),
        "fabs" => (X87Form::Fabs, None),
        "fsqrt" => (X87Form::Fsqrt, None),
        "frndint" => (X87Form::Frndint, None),
        "fxtract" => (X87Form::Fxtract, None),
        "fscale" => (X87Form::Fscale, None),
        "fprem" => (X87Form::Fprem, None),
        "fprem1" => (X87Form::Fprem1, None),
        "fxch" | "fxch_ddc8" | "fxch_dfc8" => (X87Form::Fxch(idx(f[1])), None),
        "fstp_d9" | "fstp_dfd0" | "fstp_dfd8" => (
            X87Form::FstSt {
                index: idx(f[1]),
                pop: true,
            },
            None,
        ),
        "fnop" => (X87Form::Fnop, None),
        "fincstp" => (X87Form::Fincstp, None),
        "fdecstp" => (X87Form::Fdecstp, None),
        "ffree" => (X87Form::Ffree(idx(f[1])), None),
        "ffreep" => (X87Form::Ffreep(idx(f[1])), None),
        "fninit" => (X87Form::Fninit, None),
        "fnclex" => (X87Form::Fnclex, None),
        "fldcw" => (X87Form::Fldcw, slot(2)),
        "fnstcw" => (X87Form::Fnstcw, slot(2)),
        "fnstsw" if f[1] == "ax" => (X87Form::FnstswAx, None),
        "fnstsw" => (X87Form::FnstswMem, slot(2)),
        _ => {
            // arithmetic: fadd,m32,s / fadd,st0,sti,i / fadd,sti,st0,i / faddp,i / fiadd,i16,s
            if let Some(op) = name.strip_prefix("fi").and_then(arith) {
                let operand = if f[1] == "i16" {
                    X87ArithOperand::MemI16
                } else {
                    X87ArithOperand::MemI32
                };
                return (X87Form::Arith { op, operand }, slot(2));
            }
            if let Some(op) = name
                .strip_suffix('p')
                .and_then(|n| n.strip_prefix('f'))
                .and_then(arith)
            {
                return (
                    X87Form::Arith {
                        op,
                        operand: X87ArithOperand::StiSt0 {
                            index: idx(f[1]),
                            pop: true,
                        },
                    },
                    None,
                );
            }
            let op = arith(&name[1..]).unwrap_or_else(|| panic!("unknown form {text}"));
            match f[1] {
                "m32" => (
                    X87Form::Arith {
                        op,
                        operand: X87ArithOperand::MemF32,
                    },
                    slot(2),
                ),
                "m64" => (
                    X87Form::Arith {
                        op,
                        operand: X87ArithOperand::MemF64,
                    },
                    slot(2),
                ),
                "st0" => (
                    X87Form::Arith {
                        op,
                        operand: X87ArithOperand::St0Sti(idx(f[3])),
                    },
                    None,
                ),
                _ => (
                    X87Form::Arith {
                        op,
                        operand: X87ArithOperand::StiSt0 {
                            index: idx(f[3]),
                            pop: false,
                        },
                    },
                    None,
                ),
            }
        }
    }
}

fn cmp_sti(i: u8, unordered: bool, pops: u8) -> X87Form {
    X87Form::Compare {
        operand: X87CompareOperand::Sti(i),
        unordered,
        pops,
    }
}

fn hex_bytes(s: &str) -> Vec<u8> {
    (0..s.len() / 2)
        .map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap())
        .collect()
}

fn to_hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn state_from(fields: &[&str]) -> X87State {
    let mut st = X87State::fixture_seed();
    st.control_word = u16::from_str_radix(fields[0], 16).unwrap();
    st.status_word = u16::from_str_radix(fields[1], 16).unwrap();
    st.tag_word = u16::from_str_radix(fields[2], 16).unwrap();
    for (i, r) in fields[3..11].iter().enumerate() {
        st.registers[i] = if *r == "-" {
            [0; 10]
        } else {
            hex_bytes(r).try_into().unwrap()
        };
    }
    st.instruction_pointer = 0;
    st.data_pointer = 0;
    st.last_opcode = 0;
    st
}

fn render_state(st: &X87State) -> String {
    let mut out = format!(
        "{:04x} {:04x} {:04x}",
        st.control_word, st.status_word, st.tag_word
    );
    for p in 0..8u8 {
        out.push(' ');
        if st.tag(p) == Some(X87Tag::Empty) {
            out.push('-');
        } else {
            out.push_str(&to_hex(&st.registers[usize::from(p)]));
        }
    }
    out
}

/// Replays one case line; returns the mismatch description or `None`.
fn replay(line: &str) -> Option<String> {
    let (input, expected) = line.split_once(" -> ")?;
    if expected == "trap" {
        return None;
    }
    let parts: Vec<&str> = input.split(" | ").collect();
    let eflags_in = u64::from_str_radix(parts[3], 16).unwrap() & 0x8d5;
    let mut st = state_from(&parts[2].split(' ').collect::<Vec<_>>());
    let mut mem = hex_bytes(parts[4]);
    let mut eflags = eflags_in;
    let mut ax: Option<u16> = None;
    for text in parts[0].split(';') {
        let (form, slot) = parse_form(text, eflags_in);
        let loaded: Option<Vec<u8>> = match (memory_operand(&form), slot) {
            (Some((kind, X87Access::Read)), Some(s)) => {
                Some(mem[16 * s..16 * s + kind.len()].to_vec())
            }
            _ => None,
        };
        match step(&st, &form, loaded.as_deref()) {
            Ok(step) => {
                st = step.state;
                if let (Some(store), Some(s)) = (step.store, slot) {
                    mem[16 * s..16 * s + store.as_slice().len()].copy_from_slice(store.as_slice());
                }
                if let Some(a) = step.ax {
                    ax = Some(a);
                }
                if let Some(f) = step.eflags {
                    eflags &= !0x8d5;
                    eflags |= u64::from(f.cf) | u64::from(f.pf) << 2 | u64::from(f.zf) << 6;
                }
            }
            Err(stop) => return Some(format!("core stopped: {stop:?}")),
        }
    }
    let exp: Vec<&str> = expected.split(' ').collect();
    let got_state = render_state(&st);
    let exp_state = exp[..11].join(" ");
    let mut problems = Vec::new();
    if got_state != exp_state {
        problems.push(format!(
            "state\n      got {got_state}\n      exp {exp_state}"
        ));
    }
    if to_hex(&mem) != exp[11] {
        problems.push(format!(
            "memory\n      got {}\n      exp {}",
            to_hex(&mem),
            exp[11]
        ));
    }
    if parts[0].contains("fnstsw,ax") {
        let expected_ax = u16::from_str_radix(exp[12], 16).unwrap();
        if ax != Some(expected_ax) {
            problems.push(format!("ax got {ax:?} exp {expected_ax:04x}"));
        }
    }
    if format!("{eflags:x}") != exp[13] {
        problems.push(format!("eflags got {eflags:x} exp {}", exp[13]));
    }
    if problems.is_empty() {
        None
    } else {
        Some(problems.join("\n   "))
    }
}

fn replay_text(text: &str, name: &str) -> usize {
    let mut by_form: BTreeMap<String, (usize, Vec<String>)> = BTreeMap::new();
    let mut count = 0;
    for line in text
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
    {
        count += 1;
        if let Some(problem) = replay(line) {
            let key = line
                .split(" | ")
                .next()
                .unwrap()
                .split(',')
                .next()
                .unwrap()
                .to_string();
            let entry = by_form.entry(key).or_default();
            entry.0 += 1;
            if entry.1.len() < 2 {
                entry.1.push(format!("{line}\n   {problem}"));
            }
        }
    }
    if !by_form.is_empty() {
        let mut report = String::new();
        for (form, (n, samples)) in &by_form {
            report.push_str(&format!("== {form}: {n} mismatches\n"));
            for s in samples {
                report.push_str(&format!("  {s}\n"));
            }
        }
        panic!(
            "{name}: {} of {count} lines differ\n{report}",
            by_form.values().map(|v| v.0).sum::<usize>()
        );
    }
    count
}

#[test]
fn rosetta_cases_match() {
    let n = replay_text(ROSETTA, "x87_exec_rosetta.txt");
    assert!(n > 4000, "{n}");
}

#[test]
fn larger_cases_from_environment() {
    let Ok(path) = std::env::var("X87_EXEC_REFERENCE") else {
        return;
    };
    let text = std::fs::read_to_string(&path).unwrap();
    let n = replay_text(&text, &path);
    eprintln!("{n} lines of {path} match");
}

// ------------------------------------------------------------------ unit tests

const IE: u16 = 0x0001;
const DE: u16 = 0x0002;
const ZE: u16 = 0x0004;
const OE: u16 = 0x0008;
const UE: u16 = 0x0010;
const PE: u16 = 0x0020;
const SF: u16 = 0x0040;
const ES: u16 = 0x0080;
const C0: u16 = 0x0100;
const C1: u16 = 0x0200;
const C2: u16 = 0x0400;
const C3: u16 = 0x4000;
const CC: u16 = C0 | C2 | C3;
const B: u16 = 0x8000;

const NEAREST: u16 = 0x027f;
const DOWN: u16 = 0x067f;
const UP: u16 = 0x0a7f;
const TRUNC: u16 = 0x0e7f;

fn ext_f64(x: f64) -> [u8; 10] {
    if x == 0.0 {
        return Ext80::zero(x.is_sign_negative()).to_bytes();
    }
    let bits = x.to_bits();
    let e = ((bits >> 52) & 0x7ff) as i32;
    assert!(e != 0 && e != 0x7ff, "{x}");
    let frac = bits & ((1 << 52) - 1);
    Ext80::new(
        bits >> 63 != 0,
        (e - 1023 + 16383) as u16,
        (1 << 63) | (frac << 11),
    )
    .to_bytes()
}

/// 2^e as an extended value.
fn pow2(e: i32) -> [u8; 10] {
    Ext80::new(false, (e + 16383) as u16, 1 << 63).to_bytes()
}

fn indefinite() -> [u8; 10] {
    Ext80::indefinite().to_bytes()
}

fn tag_for(value: [u8; 10]) -> X87Tag {
    match Ext80::from_bytes(value).tag() {
        Tag::Valid => X87Tag::Valid,
        Tag::Zero => X87Tag::Zero,
        Tag::Special => X87Tag::Special,
    }
}

struct Fpu {
    st: X87State,
}

impl Fpu {
    fn new(fcw: u16) -> Self {
        let mut st = X87State::fixture_seed();
        st.fninit();
        st.control_word = fcw;
        Fpu { st }
    }

    fn push(&mut self, value: [u8; 10]) -> &mut Self {
        let top = self.st.top().wrapping_sub(1) & 7;
        self.st.status_word = (self.st.status_word & !0x3800) | (u16::from(top) << 11);
        self.st.registers[usize::from(top)] = value;
        self.st.set_tag(top, tag_for(value));
        self
    }

    fn push_f64(&mut self, x: f64) -> &mut Self {
        self.push(ext_f64(x))
    }

    fn st(&self, i: u8) -> [u8; 10] {
        self.st.registers[usize::from((self.st.top() + i) & 7)]
    }

    fn tag(&self, i: u8) -> X87Tag {
        self.st.tag((self.st.top() + i) & 7).unwrap()
    }

    fn depth(&self) -> usize {
        (0..8)
            .filter(|&p| self.st.tag(p) != Some(X87Tag::Empty))
            .count()
    }

    fn sw(&self) -> u16 {
        self.st.status_word
    }

    fn try_exec(&mut self, form: X87Form, mem: &[u8]) -> Result<X87Step, X87Stop> {
        let loaded = match memory_operand(&form) {
            Some((_, X87Access::Read)) => Some(mem),
            _ => None,
        };
        let result = step(&self.st, &form, loaded)?;
        self.st = result.state.clone();
        Ok(result)
    }

    fn exec(&mut self, form: X87Form, mem: &[u8]) -> X87Step {
        self.try_exec(form, mem)
            .unwrap_or_else(|stop| panic!("{form:?}: {stop:?}"))
    }

    fn run(&mut self, form: X87Form) -> X87Step {
        self.exec(form, &[])
    }

    /// The bytes stored by an instruction with a memory destination.
    fn store(&mut self, form: X87Form) -> Vec<u8> {
        self.run(form).store.expect("store").as_slice().to_vec()
    }
}

fn arith(op: X87ArithOp, operand: X87ArithOperand) -> X87Form {
    X87Form::Arith { op, operand }
}

fn f32le(x: f32) -> Vec<u8> {
    x.to_le_bytes().to_vec()
}

fn f64le(x: f64) -> Vec<u8> {
    x.to_le_bytes().to_vec()
}

#[test]
fn memory_operand_table() {
    use X87Access::{Read, Write};
    use X87FloatSize::*;
    use X87IntSize::*;
    let table: Vec<(X87Form, Option<(X87Memory, X87Access)>)> = vec![
        (X87Form::FldMem(F32), Some((X87Memory::M32Fp, Read))),
        (X87Form::FldMem(F64), Some((X87Memory::M64Fp, Read))),
        (X87Form::FldMem(F80), Some((X87Memory::M80Fp, Read))),
        (
            X87Form::FstMem {
                size: F32,
                pop: false,
            },
            Some((X87Memory::M32Fp, Write)),
        ),
        (
            X87Form::FstMem {
                size: F80,
                pop: true,
            },
            Some((X87Memory::M80Fp, Write)),
        ),
        (X87Form::Fild(I16), Some((X87Memory::M16Int, Read))),
        (X87Form::Fild(I64), Some((X87Memory::M64Int, Read))),
        (
            X87Form::Fist {
                size: I32,
                pop: true,
            },
            Some((X87Memory::M32Int, Write)),
        ),
        (X87Form::Fisttp(I64), Some((X87Memory::M64Int, Write))),
        (
            arith(X87ArithOp::Add, X87ArithOperand::MemF64),
            Some((X87Memory::M64Fp, Read)),
        ),
        (
            arith(X87ArithOp::Div, X87ArithOperand::MemI16),
            Some((X87Memory::M16Int, Read)),
        ),
        (arith(X87ArithOp::Div, X87ArithOperand::St0Sti(3)), None),
        (
            X87Form::Compare {
                operand: X87CompareOperand::MemI32,
                unordered: false,
                pops: 1,
            },
            Some((X87Memory::M32Int, Read)),
        ),
        (X87Form::Fldcw, Some((X87Memory::M16, Read))),
        (X87Form::Fnstcw, Some((X87Memory::M16, Write))),
        (X87Form::FnstswMem, Some((X87Memory::M16, Write))),
        (X87Form::FnstswAx, None),
        (X87Form::Fxch(1), None),
    ];
    for (form, expected) in table {
        assert_eq!(memory_operand(&form), expected, "{form:?}");
    }
    assert_eq!(X87Memory::M80Fp.len(), 10);
}

#[test]
fn fld_forms_and_conversions() {
    let mut f = Fpu::new(NEAREST);
    f.exec(X87Form::FldMem(X87FloatSize::F32), &f32le(1.5));
    assert_eq!(f.st(0), ext_f64(1.5));
    assert_eq!(f.st.top(), 7);
    assert_eq!(f.sw() & 0x3800, 7 << 11);
    assert_eq!(f.tag(0), X87Tag::Valid);
    f.exec(X87Form::FldMem(X87FloatSize::F64), &f64le(-2.25));
    assert_eq!(f.st(0), ext_f64(-2.25));
    assert_eq!(f.st(1), ext_f64(1.5));
    let value = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x05, 0x40];
    f.exec(X87Form::FldMem(X87FloatSize::F80), &value);
    assert_eq!(f.st(0), value);
    f.run(X87Form::FldSt(2));
    assert_eq!(f.st(0), ext_f64(1.5));
    assert_eq!(f.sw() & (IE | SF | C1), 0);
    // zero and denormal sources
    let mut f = Fpu::new(NEAREST);
    f.exec(X87Form::FldMem(X87FloatSize::F32), &f32le(0.0));
    assert_eq!(f.tag(0), X87Tag::Zero);
    f.exec(X87Form::FldMem(X87FloatSize::F32), &1u32.to_le_bytes());
    assert_eq!(f.st(0), Ext80::new(false, 16383 - 149, 1 << 63).to_bytes());
    assert_eq!(f.sw() & DE, DE);
    // a signaling NaN is quieted with IE (m32), kept as is by m80
    let mut f = Fpu::new(NEAREST);
    f.exec(
        X87Form::FldMem(X87FloatSize::F32),
        &0x7fa0_0000u32.to_le_bytes(),
    );
    assert_eq!(Ext80::from_bytes(f.st(0)).class(), Class::QuietNan);
    assert_eq!(f.sw() & IE, IE);
    let mut f = Fpu::new(NEAREST);
    let snan = Ext80::new(false, 0x7fff, 0xa000_0000_0000_0000).to_bytes();
    f.exec(X87Form::FldMem(X87FloatSize::F80), &snan);
    assert_eq!(f.st(0), snan);
    assert_eq!(f.sw() & IE, 0);
    assert_eq!(f.tag(0), X87Tag::Special);
}

#[test]
fn fld_overflow_and_underflow_faults() {
    let mut f = Fpu::new(NEAREST);
    for i in 0..8 {
        f.push_f64(f64::from(i + 1));
    }
    assert_eq!(f.depth(), 8);
    let before = f.st.clone();
    f.exec(X87Form::FldMem(X87FloatSize::F64), &f64le(5.0));
    assert_eq!(f.sw() & (IE | SF | C1), IE | SF | C1);
    assert_eq!(f.st.top(), 7);
    assert_eq!(f.st(0), indefinite());
    assert_eq!(f.tag(0), X87Tag::Special);
    // unmasked IM refuses and leaves the guest alone
    let mut g = Fpu::new(NEAREST & !1);
    g.st = before;
    g.st.control_word = NEAREST & !1;
    let image = g.st.clone();
    assert_eq!(
        g.try_exec(X87Form::FldMem(X87FloatSize::F64), &f64le(5.0)),
        Err(X87Stop::Unsupported("unmasked x87 exception"))
    );
    assert_eq!(g.st, image);
    // FLD ST(i) of an empty register
    let mut f = Fpu::new(NEAREST);
    f.push_f64(1.0);
    f.run(X87Form::FldSt(3));
    assert_eq!(f.st(0), indefinite());
    assert_eq!(f.sw() & (IE | SF | C1), IE | SF);
    assert_eq!(f.depth(), 2);
}

#[test]
fn fst_forms() {
    let mut f = Fpu::new(NEAREST);
    f.push_f64(1.5);
    assert_eq!(
        f.store(X87Form::FstMem {
            size: X87FloatSize::F32,
            pop: false
        }),
        0x3fc0_0000u32.to_le_bytes()
    );
    assert_eq!(f.depth(), 1);
    assert_eq!(
        f.store(X87Form::FstMem {
            size: X87FloatSize::F64,
            pop: true
        }),
        f64le(1.5)
    );
    assert_eq!(f.depth(), 0);
    f.push_f64(-3.0);
    assert_eq!(
        f.store(X87Form::FstMem {
            size: X87FloatSize::F80,
            pop: true
        }),
        ext_f64(-3.0)
    );
    // 0.1 does not fit a single: PE
    let mut f = Fpu::new(NEAREST);
    f.push_f64(0.1);
    assert_eq!(
        f.store(X87Form::FstMem {
            size: X87FloatSize::F32,
            pop: false
        }),
        0x3dcc_cccdu32.to_le_bytes()
    );
    assert_eq!(f.sw() & (PE | C1), PE | C1);
    // overflow and underflow of the narrow format (masked)
    let mut f = Fpu::new(NEAREST);
    f.push(pow2(200));
    assert_eq!(
        f.store(X87Form::FstMem {
            size: X87FloatSize::F32,
            pop: false
        }),
        0x7f80_0000u32.to_le_bytes()
    );
    assert_eq!(f.sw() & (OE | PE), OE | PE);
    let mut f = Fpu::new(NEAREST);
    f.push(pow2(-160));
    assert_eq!(
        f.store(X87Form::FstMem {
            size: X87FloatSize::F32,
            pop: false
        }),
        0u32.to_le_bytes()
    );
    assert_eq!(f.sw() & (UE | PE), UE | PE);
    // a double that is exact as an extended value but denormal as a single is exact: no UE
    let mut f = Fpu::new(NEAREST);
    f.push(pow2(-140));
    assert_eq!(
        f.store(X87Form::FstMem {
            size: X87FloatSize::F32,
            pop: false
        }),
        (1u32 << 9).to_le_bytes()
    );
    assert_eq!(f.sw() & (UE | PE), 0);
    // register copies
    let mut f = Fpu::new(NEAREST);
    f.push_f64(7.0).push_f64(9.0);
    f.run(X87Form::FstSt {
        index: 1,
        pop: false,
    });
    assert_eq!(f.st(1), ext_f64(9.0));
    assert_eq!(f.depth(), 2);
    f.run(X87Form::FstSt {
        index: 1,
        pop: true,
    });
    assert_eq!(f.depth(), 1);
    assert_eq!(f.st(0), ext_f64(9.0));
}

#[test]
fn fst_of_an_empty_register() {
    let mut f = Fpu::new(NEAREST);
    assert_eq!(
        f.store(X87Form::FstMem {
            size: X87FloatSize::F32,
            pop: false
        }),
        0xffc0_0000u32.to_le_bytes()
    );
    assert_eq!(f.sw() & (IE | SF | C1), IE | SF);
    let mut f = Fpu::new(NEAREST);
    assert_eq!(
        f.store(X87Form::FstMem {
            size: X87FloatSize::F64,
            pop: true
        }),
        0xfff8_0000_0000_0000u64.to_le_bytes()
    );
    assert_eq!(f.st.top(), 1, "the pop still happens");
    let mut f = Fpu::new(NEAREST);
    assert_eq!(
        f.store(X87Form::FstMem {
            size: X87FloatSize::F80,
            pop: true
        }),
        indefinite()
    );
    // ST(i) destination
    let mut f = Fpu::new(NEAREST);
    f.push_f64(1.0);
    f.run(X87Form::FstSt {
        index: 2,
        pop: false,
    });
    assert_eq!(
        f.st(2),
        ext_f64(1.0),
        "storing into an empty register is fine"
    );
    assert_eq!(f.sw() & (IE | SF), 0);
    let mut f = Fpu::new(NEAREST);
    f.run(X87Form::FstSt {
        index: 1,
        pop: true,
    });
    assert_eq!(f.sw() & (IE | SF), IE | SF);
    assert_eq!(f.st(0), indefinite());
}

#[test]
fn integer_loads_and_stores() {
    let mut f = Fpu::new(NEAREST);
    f.exec(X87Form::Fild(X87IntSize::I16), &(-5i16).to_le_bytes());
    assert_eq!(f.st(0), ext_f64(-5.0));
    f.exec(
        X87Form::Fild(X87IntSize::I32),
        &123_456_789i32.to_le_bytes(),
    );
    assert_eq!(f.st(0), ext_f64(123_456_789.0));
    f.exec(
        X87Form::Fild(X87IntSize::I64),
        &((1i64 << 62) + 1).to_le_bytes(),
    );
    assert_eq!(
        f.st(0),
        Ext80::new(false, 16383 + 62, (1 << 63) | 2).to_bytes()
    );
    f.exec(X87Form::Fild(X87IntSize::I64), &i64::MIN.to_le_bytes());
    assert_eq!(f.st(0), Ext80::new(true, 16383 + 63, 1 << 63).to_bytes());
    f.exec(X87Form::Fild(X87IntSize::I32), &0i32.to_le_bytes());
    assert_eq!(f.tag(0), X87Tag::Zero);
    // rounding by RC
    for (fcw, plus, minus) in [
        (NEAREST, 2i32, -2i32),
        (DOWN, 2, -3),
        (UP, 3, -2),
        (TRUNC, 2, -2),
    ] {
        for (x, expected) in [(2.5, plus), (-2.5, minus)] {
            let mut f = Fpu::new(fcw);
            f.push_f64(x);
            assert_eq!(
                f.store(X87Form::Fist {
                    size: X87IntSize::I32,
                    pop: false
                }),
                expected.to_le_bytes(),
                "{fcw:04x} {x}"
            );
            assert_eq!(f.sw() & PE, PE);
            assert_eq!(f.depth(), 1);
        }
    }
    let mut f = Fpu::new(UP);
    f.push_f64(2.9);
    assert_eq!(
        f.store(X87Form::Fisttp(X87IntSize::I16)),
        2i16.to_le_bytes(),
        "FISTTP truncates under any RC"
    );
    assert_eq!(f.depth(), 0);
    // out of range and NaN give the integer indefinite with IE
    let mut f = Fpu::new(NEAREST);
    f.push_f64(40000.0);
    assert_eq!(
        f.store(X87Form::Fist {
            size: X87IntSize::I16,
            pop: false
        }),
        0x8000u16.to_le_bytes()
    );
    assert_eq!(f.sw() & (IE | PE), IE);
    let mut f = Fpu::new(NEAREST);
    f.push(indefinite());
    assert_eq!(
        f.store(X87Form::Fist {
            size: X87IntSize::I32,
            pop: true
        }),
        0x8000_0000u32.to_le_bytes()
    );
    assert_eq!(f.sw() & IE, IE);
    let mut f = Fpu::new(NEAREST);
    f.push(pow2(63));
    assert_eq!(
        f.store(X87Form::Fist {
            size: X87IntSize::I64,
            pop: true
        }),
        i64::MIN.to_le_bytes()
    );
    assert_eq!(f.sw() & IE, IE);
    let mut f = Fpu::new(NEAREST);
    f.push_f64(-9.5e18);
    assert_eq!(
        f.store(X87Form::Fisttp(X87IntSize::I64)),
        i64::MIN.to_le_bytes()
    );
    // empty stack
    let mut f = Fpu::new(NEAREST);
    assert_eq!(
        f.store(X87Form::Fist {
            size: X87IntSize::I16,
            pop: true
        }),
        0x8000u16.to_le_bytes()
    );
    assert_eq!(f.sw() & (IE | SF | C1), IE | SF);
    assert_eq!(
        Fpu::new(NEAREST).try_exec(
            X87Form::Fist {
                size: X87IntSize::I64,
                pop: false
            },
            &[]
        ),
        Err(X87Stop::Unsupported("there is no FIST m64"))
    );
}

#[test]
fn constants() {
    let one = Ext80::ONE.to_bytes();
    let pi = |last: u8| {
        [
            0x35 - (0x35 - last),
            0xc2,
            0x68,
            0x21,
            0xa2,
            0xda,
            0x0f,
            0xc9,
            0x00,
            0x40,
        ]
    };
    for (rc, last) in [(NEAREST, 0x35), (DOWN, 0x34), (UP, 0x35), (TRUNC, 0x34)] {
        let mut f = Fpu::new(rc);
        f.run(X87Form::Const(Constant::Pi));
        assert_eq!(f.st(0), pi(last), "{rc:04x}");
        assert_eq!(f.sw() & (PE | IE), 0, "a constant raises nothing");
    }
    let mut f = Fpu::new(NEAREST);
    f.run(X87Form::Const(Constant::One));
    assert_eq!(f.st(0), one);
    f.run(X87Form::Const(Constant::Zero));
    assert_eq!(f.tag(0), X87Tag::Zero);
    assert_eq!(f.tag(1), X87Tag::Valid);
    for c in [
        Constant::Log2Ten,
        Constant::Log2E,
        Constant::Log10Two,
        Constant::LnTwo,
    ] {
        f.run(X87Form::Const(c));
    }
    assert_eq!(f.depth(), 6);
    // full stack
    let mut f = Fpu::new(NEAREST);
    for _ in 0..8 {
        f.push_f64(1.0);
    }
    f.run(X87Form::Const(Constant::Pi));
    assert_eq!(f.st(0), indefinite());
    assert_eq!(f.sw() & (IE | SF | C1), IE | SF | C1);
}

#[test]
fn arithmetic_memory_and_register_forms() {
    use X87ArithOp::*;
    let mut f = Fpu::new(NEAREST);
    f.push_f64(1.5);
    f.exec(arith(Add, X87ArithOperand::MemF32), &f32le(2.25));
    assert_eq!(f.st(0), ext_f64(3.75));
    f.exec(arith(Mul, X87ArithOperand::MemF64), &f64le(-2.0));
    assert_eq!(f.st(0), ext_f64(-7.5));
    f.exec(arith(Sub, X87ArithOperand::MemF64), &f64le(0.5));
    assert_eq!(f.st(0), ext_f64(-8.0));
    f.exec(arith(SubR, X87ArithOperand::MemF32), &f32le(2.0));
    assert_eq!(f.st(0), ext_f64(10.0));
    f.exec(arith(Div, X87ArithOperand::MemF64), &f64le(4.0));
    assert_eq!(f.st(0), ext_f64(2.5));
    f.exec(arith(DivR, X87ArithOperand::MemF32), &f32le(5.0));
    assert_eq!(f.st(0), ext_f64(2.0));
    // integer memory operands: ST0 = ST0 op m, FISUBR = m - ST0
    f.exec(arith(Add, X87ArithOperand::MemI16), &(-3i16).to_le_bytes());
    assert_eq!(f.st(0), ext_f64(-1.0));
    f.exec(arith(Mul, X87ArithOperand::MemI32), &10i32.to_le_bytes());
    assert_eq!(f.st(0), ext_f64(-10.0));
    f.exec(arith(Sub, X87ArithOperand::MemI32), &5i32.to_le_bytes());
    assert_eq!(f.st(0), ext_f64(-15.0));
    f.exec(arith(SubR, X87ArithOperand::MemI16), &5i16.to_le_bytes());
    assert_eq!(f.st(0), ext_f64(20.0));
    f.exec(arith(Div, X87ArithOperand::MemI32), &8i32.to_le_bytes());
    assert_eq!(f.st(0), ext_f64(2.5));
    f.exec(arith(DivR, X87ArithOperand::MemI16), &10i16.to_le_bytes());
    assert_eq!(f.st(0), ext_f64(4.0));
    // register forms: ST0 = 10, ST1 = 4
    let setup = || {
        let mut f = Fpu::new(NEAREST);
        f.push_f64(4.0).push_f64(10.0);
        f
    };
    for (op, st0, sti) in [
        (Add, 14.0, 14.0),
        (Mul, 40.0, 40.0),
        (Sub, 6.0, -6.0),
        (SubR, -6.0, 6.0),
        (Div, 2.5, 0.4),
        (DivR, 0.4, 2.5),
    ] {
        let mut f = setup();
        f.run(arith(op, X87ArithOperand::St0Sti(1)));
        assert_eq!(f.st(0), ext_f64(st0), "{op:?} ST0,ST1");
        assert_eq!(f.st(1), ext_f64(4.0));
        let mut f = setup();
        f.run(arith(
            op,
            X87ArithOperand::StiSt0 {
                index: 1,
                pop: false,
            },
        ));
        assert_eq!(f.st(0), ext_f64(10.0));
        assert_eq!(
            f.st(1),
            if sti == 0.4 {
                ext_f64(0.4)
            } else {
                ext_f64(sti)
            },
            "{op:?} ST1,ST0"
        );
        let mut f = setup();
        f.run(arith(
            op,
            X87ArithOperand::StiSt0 {
                index: 1,
                pop: true,
            },
        ));
        assert_eq!(f.depth(), 1);
        assert_eq!(f.st(0), ext_f64(sti), "{op:?}P ST1,ST0");
    }
}

#[test]
fn arithmetic_exceptions_and_precision() {
    use X87ArithOp::*;
    // division by zero, masked and unmasked
    let mut f = Fpu::new(NEAREST);
    f.push_f64(0.0).push_f64(1.0);
    f.run(arith(Div, X87ArithOperand::St0Sti(1)));
    assert_eq!(f.st(0), Ext80::infinity(false).to_bytes());
    assert_eq!(f.sw() & ZE, ZE);
    let mut g = Fpu::new(NEAREST & !ZE);
    g.push_f64(0.0).push_f64(1.0);
    let before = g.st.clone();
    assert_eq!(
        g.try_exec(arith(Div, X87ArithOperand::St0Sti(1)), &[]),
        Err(X87Stop::Unsupported("unmasked x87 exception"))
    );
    assert_eq!(g.st, before);
    // 0/0 and inf - inf
    let mut f = Fpu::new(NEAREST);
    f.push_f64(0.0).push_f64(0.0);
    f.run(arith(Div, X87ArithOperand::St0Sti(1)));
    assert_eq!(f.st(0), indefinite());
    assert_eq!(f.sw() & (IE | ZE), IE);
    // overflow
    let mut f = Fpu::new(NEAREST);
    f.push(Ext80::new(false, 0x7ffe, 1 << 63).to_bytes());
    f.run(arith(Mul, X87ArithOperand::St0Sti(0)));
    assert_eq!(f.st(0), Ext80::infinity(false).to_bytes());
    assert_eq!(f.sw() & (OE | PE), OE | PE);
    // precision control
    for (fcw, exact) in [(0x007f_u16, false), (0x027f, false), (0x037f, true)] {
        let mut f = Fpu::new(fcw);
        f.push(pow2(-60)).push(pow2(0));
        f.run(arith(Add, X87ArithOperand::St0Sti(1)));
        assert_eq!(f.sw() & PE == 0, exact, "{fcw:04x}");
        if !exact {
            assert_eq!(f.st(0), pow2(0));
        }
    }
    // denormal memory operand raises DE
    let mut f = Fpu::new(NEAREST);
    f.push_f64(1.0);
    f.exec(arith(Add, X87ArithOperand::MemF32), &1u32.to_le_bytes());
    assert_eq!(f.sw() & DE, DE);
    // SNaN memory operand: IE, quieted result (table 8-10)
    let mut f = Fpu::new(NEAREST);
    f.push_f64(1.0);
    f.exec(
        arith(Add, X87ArithOperand::MemF32),
        &0x7fa0_0000u32.to_le_bytes(),
    );
    assert_eq!(Ext80::from_bytes(f.st(0)).class(), Class::QuietNan);
    assert_eq!(f.sw() & IE, IE);
    // an empty operand: indefinite into the destination, IE|SF, C1 = 0
    let mut f = Fpu::new(NEAREST);
    f.push_f64(1.0);
    f.run(arith(Add, X87ArithOperand::St0Sti(1)));
    assert_eq!(f.st(0), indefinite());
    assert_eq!(f.sw() & (IE | SF | C1), IE | SF);
    let mut f = Fpu::new(NEAREST);
    f.push_f64(1.0);
    f.run(arith(
        Sub,
        X87ArithOperand::StiSt0 {
            index: 1,
            pop: true,
        },
    ));
    assert_eq!(f.sw() & (IE | SF), IE | SF);
    assert_eq!(f.depth(), 1, "the pop happens, the indefinite stays");
    assert_eq!(f.st(0), indefinite());
}

fn relation_flags(f: &Fpu) -> u16 {
    f.sw() & CC
}

#[test]
fn compare_family() {
    use X87CompareOperand::*;
    let cmp = |operand, unordered, pops| X87Form::Compare {
        operand,
        unordered,
        pops,
    };
    let mut f = Fpu::new(NEAREST);
    f.push_f64(1.0);
    f.exec(cmp(MemF32, false, 0), &f32le(2.0));
    assert_eq!(relation_flags(&f), C0, "less");
    f.exec(cmp(MemF64, false, 0), &f64le(0.5));
    assert_eq!(relation_flags(&f), 0, "greater");
    f.exec(cmp(MemF64, false, 0), &f64le(1.0));
    assert_eq!(relation_flags(&f), C3, "equal");
    f.exec(cmp(MemI16, false, 0), &(7i16).to_le_bytes());
    assert_eq!(relation_flags(&f), C0);
    f.exec(cmp(MemI32, false, 1), &(1i32).to_le_bytes());
    assert_eq!(relation_flags(&f), C3);
    assert_eq!(f.depth(), 0, "FICOMP pops");
    // unordered: FCOM signals a QNaN, FUCOM does not; both signal an SNaN
    let qnan = Ext80::new(false, 0x7fff, 0xc000_0000_0000_0000).to_bytes();
    let snan = Ext80::new(false, 0x7fff, 0xa000_0000_0000_0000).to_bytes();
    let mut f = Fpu::new(NEAREST);
    f.push(qnan).push_f64(1.0);
    f.run(cmp(Sti(1), false, 0));
    assert_eq!(relation_flags(&f), CC);
    assert_eq!(f.sw() & IE, IE);
    let mut f = Fpu::new(NEAREST);
    f.push(qnan).push_f64(1.0);
    f.run(cmp(Sti(1), true, 0));
    assert_eq!(relation_flags(&f), CC);
    assert_eq!(f.sw() & IE, 0);
    let mut f = Fpu::new(NEAREST);
    f.push(snan).push_f64(1.0);
    f.run(cmp(Sti(1), true, 0));
    assert_eq!(f.sw() & IE, IE);
    // FCOMPP / FUCOMPP pop twice
    let mut f = Fpu::new(NEAREST);
    f.push_f64(2.0).push_f64(3.0);
    f.run(cmp(Sti(1), false, 2));
    assert_eq!(relation_flags(&f), 0);
    assert_eq!(f.depth(), 0);
    let mut f = Fpu::new(NEAREST);
    f.push_f64(3.0).push_f64(3.0);
    f.run(cmp(Sti(1), true, 2));
    assert_eq!(relation_flags(&f), C3);
    assert_eq!(f.depth(), 0);
    // C1 is cleared
    let mut f = Fpu::new(NEAREST);
    f.st.status_word |= C1;
    f.push_f64(3.0);
    f.run(cmp(Sti(0), false, 0));
    assert_eq!(f.sw() & C1, 0);
    // an empty operand: C3 C2 C0 = 111 and the pops happen
    let mut f = Fpu::new(NEAREST);
    f.push_f64(1.0);
    f.run(cmp(Sti(1), false, 1));
    assert_eq!(relation_flags(&f), CC);
    assert_eq!(f.sw() & (IE | SF | C1), IE | SF);
    assert_eq!(f.depth(), 0);
}

#[test]
fn ftst_and_fxam() {
    let mut f = Fpu::new(NEAREST);
    f.push_f64(-2.0);
    f.run(X87Form::Ftst);
    assert_eq!(relation_flags(&f), C0);
    f.st.registers[usize::from(f.st.top())] = ext_f64(2.0);
    f.run(X87Form::Ftst);
    assert_eq!(relation_flags(&f), 0);
    f.push_f64(0.0);
    f.run(X87Form::Ftst);
    assert_eq!(relation_flags(&f), C3);
    f.push(Ext80::new(false, 0x7fff, 0xc000_0000_0000_0000).to_bytes());
    f.run(X87Form::Ftst);
    assert_eq!(relation_flags(&f), CC);
    assert_eq!(f.sw() & IE, IE);
    let mut f = Fpu::new(NEAREST);
    f.run(X87Form::Ftst);
    assert_eq!(relation_flags(&f), CC);
    assert_eq!(f.sw() & (IE | SF), IE | SF);

    // FXAM: C3 C2 C0, C1 = sign
    let classes: Vec<([u8; 10], u16)> = vec![
        (
            Ext80::new(false, 0x7fff, 0xc000_0000_0000_0001).to_bytes(),
            C0,
        ),
        (ext_f64(3.0), C2),
        (Ext80::infinity(false).to_bytes(), C2 | C0),
        (Ext80::zero(false).to_bytes(), C3),
        (Ext80::new(false, 0, 1).to_bytes(), C3 | C2),
        (Ext80::new(false, 0x7fff, 1).to_bytes(), 0),
    ];
    for (value, expected) in classes {
        for negative in [false, true] {
            let mut v = value;
            v[9] |= u8::from(negative) << 7;
            let mut f = Fpu::new(NEAREST);
            f.push(v);
            f.run(X87Form::Fxam);
            assert_eq!(
                f.sw() & (CC | C1),
                expected | if negative { C1 } else { 0 },
                "{v:02x?}"
            );
        }
    }
    let mut f = Fpu::new(NEAREST);
    f.run(X87Form::Fxam);
    assert_eq!(f.sw() & CC, C3 | C0, "empty");
    assert_eq!(f.sw() & (IE | SF), 0, "FXAM never faults");
}

#[test]
fn fcomi_family() {
    let comi = |index, unordered, pop| X87Form::Fcomi {
        index,
        unordered,
        pop,
    };
    let flags = |zf, pf, cf| Some(X87CompareFlags { zf, pf, cf });
    let run = |a: f64, b: f64, form: X87Form| {
        let mut f = Fpu::new(NEAREST);
        f.st.status_word |= C0 | C2 | C3 | C1;
        f.push_f64(b).push_f64(a);
        let step = f.run(form);
        (step, f)
    };
    let (s, f) = run(1.0, 2.0, comi(1, false, false));
    assert_eq!(s.eflags, flags(false, false, true));
    assert_eq!(
        f.sw() & (C0 | C2 | C3 | C1),
        C0 | C2 | C3,
        "C0/C2/C3 stay, C1 is cleared"
    );
    assert_eq!(
        run(2.0, 1.0, comi(1, false, false)).0.eflags,
        flags(false, false, false)
    );
    assert_eq!(
        run(2.0, 2.0, comi(1, true, false)).0.eflags,
        flags(true, false, false)
    );
    let (s, f) = run(1.0, 2.0, comi(1, true, true));
    assert_eq!(s.eflags, flags(false, false, true));
    assert_eq!(f.depth(), 1, "FUCOMIP pops");
    // unordered
    let qnan = Ext80::new(false, 0x7fff, 0xc000_0000_0000_0000).to_bytes();
    let mut f = Fpu::new(NEAREST);
    f.push(qnan).push_f64(1.0);
    assert_eq!(f.run(comi(1, true, false)).eflags, flags(true, true, true));
    assert_eq!(f.sw() & IE, 0);
    assert_eq!(f.run(comi(1, false, false)).eflags, flags(true, true, true));
    assert_eq!(f.sw() & IE, IE);
    // empty
    let mut f = Fpu::new(NEAREST);
    f.push_f64(1.0);
    let s = f.run(comi(2, false, true));
    assert_eq!(s.eflags, flags(true, true, true));
    assert_eq!(f.sw() & (IE | SF), IE | SF);
    assert_eq!(f.depth(), 0);
}

#[test]
fn fcmov_moves_on_a_true_condition_only() {
    let mut f = Fpu::new(NEAREST);
    f.push_f64(5.0).push_f64(1.0);
    f.run(X87Form::Fcmov {
        index: 1,
        condition: false,
    });
    assert_eq!(f.st(0), ext_f64(1.0));
    f.run(X87Form::Fcmov {
        index: 1,
        condition: true,
    });
    assert_eq!(f.st(0), ext_f64(5.0));
    assert_eq!(f.sw() & (IE | SF), 0);
    let mut f = Fpu::new(NEAREST);
    f.push_f64(1.0);
    f.run(X87Form::Fcmov {
        index: 3,
        condition: true,
    });
    assert_eq!(f.st(0), indefinite());
    assert_eq!(f.sw() & (IE | SF), IE | SF);
}

#[test]
fn fcmov_reads_only_the_source() {
    // ST(0) empty, ST(1) valid: a taken move fills ST(0), no fault either way
    for condition in [true, false] {
        let mut f = Fpu::new(NEAREST);
        f.push_f64(5.0).push_f64(1.0);
        f.st.set_tag(f.st.top(), X87Tag::Empty);
        f.run(X87Form::Fcmov {
            index: 1,
            condition,
        });
        assert_eq!(f.sw() & (IE | SF), 0);
        assert_eq!(f.tag(0) == X87Tag::Empty, !condition);
    }
    // an empty source faults even when the condition is false; the indefinite goes to ST(0)
    let mut f = Fpu::new(NEAREST);
    f.push_f64(5.0);
    f.run(X87Form::Fcmov {
        index: 1,
        condition: false,
    });
    assert_eq!(f.sw() & (IE | SF | C1), IE | SF);
    assert_eq!(f.st(0), indefinite());
}

#[test]
fn fxtract_and_fld_st_fault_details() {
    // FXTRACT of an empty ST(0): both results are the indefinite and the push happens
    let mut f = Fpu::new(NEAREST);
    f.run(X87Form::Fxtract);
    assert_eq!(f.depth(), 2);
    assert_eq!(f.st(0), indefinite());
    assert_eq!(f.st(1), indefinite());
    assert_eq!(f.sw() & (IE | SF | C1), IE | SF);
    // FLD ST(i) with an empty source and an occupied destination slot is an overflow
    let mut f = Fpu::new(NEAREST);
    f.push_f64(1.0);
    f.st.set_tag(6, X87Tag::Valid);
    f.run(X87Form::FldSt(3));
    assert_eq!(f.sw() & (IE | SF | C1), IE | SF | C1);
    assert_eq!(f.st(0), indefinite());
}

#[test]
fn sign_operations() {
    let mut f = Fpu::new(NEAREST);
    f.push_f64(2.0);
    f.run(X87Form::Fchs);
    assert_eq!(f.st(0), ext_f64(-2.0));
    f.run(X87Form::Fabs);
    assert_eq!(f.st(0), ext_f64(2.0));
    f.push(Ext80::zero(true).to_bytes());
    f.run(X87Form::Fchs);
    assert_eq!(f.st(0), Ext80::zero(false).to_bytes());
    let snan = Ext80::new(true, 0x7fff, 0xa000_0000_0000_0001).to_bytes();
    f.push(snan);
    f.run(X87Form::Fabs);
    assert_eq!(
        f.st(0),
        Ext80::new(false, 0x7fff, 0xa000_0000_0000_0001).to_bytes()
    );
    assert_eq!(f.sw() & IE, 0, "no exception for a signaling NaN");
    let mut f = Fpu::new(NEAREST);
    f.run(X87Form::Fchs);
    assert_eq!(f.st(0), indefinite());
    assert_eq!(f.sw() & (IE | SF), IE | SF);
}

#[test]
fn sqrt_rndint_extract_scale() {
    let mut f = Fpu::new(NEAREST);
    f.push_f64(4.0);
    f.run(X87Form::Fsqrt);
    assert_eq!(f.st(0), ext_f64(2.0));
    f.st.registers[usize::from(f.st.top())] = ext_f64(-1.0);
    f.run(X87Form::Fsqrt);
    assert_eq!(f.st(0), indefinite());
    assert_eq!(f.sw() & IE, IE);
    for (fcw, expected) in [(NEAREST, 2.0), (DOWN, 2.0), (UP, 3.0), (TRUNC, 2.0)] {
        let mut f = Fpu::new(fcw);
        f.push_f64(2.5);
        f.run(X87Form::Frndint);
        assert_eq!(f.st(0), ext_f64(expected), "{fcw:04x}");
        assert_eq!(f.sw() & PE, PE);
    }
    let mut f = Fpu::new(NEAREST);
    f.push_f64(8.0);
    f.run(X87Form::Fxtract);
    assert_eq!(f.depth(), 2);
    assert_eq!(f.st(0), ext_f64(1.0), "the significand");
    assert_eq!(f.st(1), ext_f64(3.0), "the exponent");
    let mut f = Fpu::new(NEAREST);
    f.push_f64(0.0);
    f.run(X87Form::Fxtract);
    assert_eq!(f.st(1), Ext80::infinity(true).to_bytes());
    assert_eq!(f.st(0), Ext80::zero(false).to_bytes());
    assert_eq!(f.sw() & ZE, ZE);
    // FXTRACT onto a full stack
    let mut f = Fpu::new(NEAREST);
    for _ in 0..8 {
        f.push_f64(8.0);
    }
    f.run(X87Form::Fxtract);
    assert_eq!(f.sw() & (IE | SF | C1), IE | SF | C1);
    assert_eq!(f.st(0), indefinite());
    // FSCALE: ST0 * 2^trunc(ST1)
    let mut f = Fpu::new(NEAREST);
    f.push_f64(2.0).push_f64(3.0);
    f.run(X87Form::Fscale);
    assert_eq!(f.st(0), ext_f64(12.0));
    assert_eq!(f.st(1), ext_f64(2.0));
    assert_eq!(f.depth(), 2);
    let mut f = Fpu::new(NEAREST);
    f.push_f64(3.0);
    f.run(X87Form::Fscale);
    assert_eq!(f.sw() & (IE | SF), IE | SF);
}

#[test]
fn partial_remainders() {
    let mut f = Fpu::new(NEAREST);
    f.push_f64(3.0).push_f64(10.0);
    f.run(X87Form::Fprem);
    assert_eq!(f.st(0), ext_f64(1.0));
    assert_eq!(
        f.sw() & (CC | C1),
        C3 | C1,
        "Q = 3: C0 = Q2, C3 = Q1, C1 = Q0, C2 = 0"
    );
    let mut f = Fpu::new(NEAREST);
    f.push_f64(3.0).push_f64(11.0);
    f.run(X87Form::Fprem1);
    assert_eq!(f.st(0), ext_f64(-1.0), "the quotient 3.67 rounds to 4");
    assert_eq!(f.sw() & (CC | C1), C0, "Q = 4");
    // an incomplete reduction repeats until C2 clears: 2^100 mod 3 = 1
    for op in [X87Form::Fprem, X87Form::Fprem1] {
        let mut f = Fpu::new(NEAREST);
        f.push_f64(3.0).push(pow2(100));
        let mut rounds = 0;
        loop {
            f.run(op);
            rounds += 1;
            if f.sw() & C2 == 0 {
                break;
            }
            assert!(rounds < 10);
        }
        assert!(rounds >= 2);
        let result = f.st(0);
        let expected = ext_f64(1.0);
        assert_eq!(result, expected, "{op:?}");
    }
    // x87 FPREM with a zero divisor
    let mut f = Fpu::new(NEAREST);
    f.push_f64(0.0).push_f64(10.0);
    f.run(X87Form::Fprem);
    assert_eq!(f.st(0), indefinite());
    assert_eq!(f.sw() & IE, IE);
}

#[test]
fn stack_moves() {
    let mut f = Fpu::new(NEAREST);
    f.push_f64(1.0).push_f64(2.0);
    f.run(X87Form::Fxch(1));
    assert_eq!(f.st(0), ext_f64(1.0));
    assert_eq!(f.st(1), ext_f64(2.0));
    // FXCH with an empty register: the indefinite takes its place, then the swap
    let mut f = Fpu::new(NEAREST);
    f.push_f64(1.0);
    f.run(X87Form::Fxch(2));
    assert_eq!(f.st(2), ext_f64(1.0));
    assert_eq!(f.st(0), indefinite());
    assert_eq!(f.sw() & (IE | SF | C1), IE | SF);
    let mut f = Fpu::new(NEAREST);
    f.push_f64(1.0).push_f64(2.0);
    let before = f.st.clone();
    let step = f.run(X87Form::Fnop);
    assert_eq!(step.state, before);
    f.run(X87Form::Fincstp);
    assert_eq!(f.st.top(), 7);
    assert_eq!(f.tag(7), X87Tag::Valid, "tags do not change");
    assert_eq!(f.depth(), 2);
    f.run(X87Form::Fdecstp);
    assert_eq!(f.st.top(), 6);
    f.st.status_word |= C1;
    f.run(X87Form::Fdecstp);
    assert_eq!(f.sw() & C1, 0);
    let mut f = Fpu::new(NEAREST);
    f.push_f64(1.0).push_f64(2.0);
    f.run(X87Form::Ffree(1));
    assert_eq!(f.tag(1), X87Tag::Empty);
    assert_eq!(f.st.top(), 6);
    f.run(X87Form::Ffreep(0));
    assert_eq!(f.tag(7), X87Tag::Empty);
    assert_eq!(f.st.top(), 7);
    assert_eq!(f.depth(), 0);
}

#[test]
fn control_instructions() {
    let mut f = Fpu::new(NEAREST);
    f.push_f64(1.0);
    f.st.status_word |= IE | PE | SF | C0 | C2;
    f.run(X87Form::Fnclex);
    assert_eq!(f.sw() & (IE | PE | SF | ES | B), 0);
    assert_eq!(f.sw() & (C0 | C2), C0 | C2, "FNCLEX leaves C0-C3");
    assert_eq!(f.st.top(), 7);
    f.run(X87Form::Fninit);
    assert_eq!(f.st.control_word, 0x037f);
    assert_eq!(f.sw(), 0);
    assert_eq!(f.depth(), 0);
    // FNSTCW / FNSTSW
    let mut f = Fpu::new(0x0f7f);
    f.push_f64(1.0);
    assert_eq!(f.store(X87Form::Fnstcw), 0x0f7fu16.to_le_bytes());
    assert_eq!(f.store(X87Form::FnstswMem), 0x3800u16.to_le_bytes());
    assert_eq!(f.run(X87Form::FnstswAx).ax, Some(0x3800));
    // FLDCW reads reserved bits back as Bochs and Rosetta do
    f.exec(X87Form::Fldcw, &0xe0bfu16.to_le_bytes());
    assert_eq!(f.st.control_word, 0x003f | 0x0040);
    f.exec(X87Form::Fldcw, &0x1f3fu16.to_le_bytes());
    assert_eq!(f.st.control_word, 0x1f7f);
    // FLDCW that unmasks a pending exception sets ES and B; masking again clears them
    let mut f = Fpu::new(NEAREST);
    f.st.status_word |= PE;
    f.exec(X87Form::Fldcw, &0x025fu16.to_le_bytes());
    assert_eq!(f.sw() & (ES | B), ES | B);
    assert_eq!(
        f.try_exec(X87Form::Fnop, &[]),
        Err(X87Stop::PendingException)
    );
    assert_eq!(
        f.run(X87Form::FnstswAx).ax,
        Some(PE | ES | B),
        "the non-waiting forms still run"
    );
    f.run(X87Form::Fnclex);
    assert_eq!(f.sw() & (ES | B | PE), 0);
    f.st.status_word = PE | B;
    f.exec(X87Form::Fldcw, &0x027fu16.to_le_bytes());
    assert_eq!(f.sw() & (ES | B), 0, "ES and B follow the new masks");
}

#[test]
fn pending_exception_stops_waiting_forms_only() {
    let mut base = Fpu::new(NEAREST);
    base.push_f64(1.0);
    base.st.status_word |= ES | B | IE;
    let image = base.st.clone();
    let waiting = [
        X87Form::Fnop,
        X87Form::Fchs,
        X87Form::FldSt(0),
        X87Form::Fxam,
        X87Form::Fincstp,
        X87Form::Const(Constant::One),
        X87Form::Fldcw,
    ];
    for form in waiting {
        let mem = [0x7f, 0x02];
        assert_eq!(
            step(&image, &form, Some(&mem[..])),
            Err(X87Stop::PendingException),
            "{form:?}"
        );
    }
    for form in [
        X87Form::Fnclex,
        X87Form::Fninit,
        X87Form::Fnstcw,
        X87Form::FnstswMem,
        X87Form::FnstswAx,
    ] {
        assert!(step(&image, &form, None).is_ok(), "{form:?}");
    }
}

#[test]
fn precision_control_reserved_value() {
    let pc01 = 0x017f;
    let mut f = Fpu::new(pc01);
    f.push_f64(1.0).push_f64(2.0);
    let before = f.st.clone();
    for form in [
        arith(X87ArithOp::Add, X87ArithOperand::St0Sti(1)),
        X87Form::Fsqrt,
    ] {
        assert_eq!(
            f.try_exec(form, &[]),
            Err(X87Stop::Unsupported("reserved precision control")),
            "{form:?}"
        );
        assert_eq!(f.st, before);
    }
    // everything that does not round to the precision control still works
    f.run(X87Form::Frndint);
    f.run(X87Form::Fxch(1));
    f.run(X87Form::Fchs);
    f.store(X87Form::Fist {
        size: X87IntSize::I32,
        pop: false,
    });
    f.exec(X87Form::FldMem(X87FloatSize::F64), &f64le(1.0));
    f.store(X87Form::Fnstcw);
}

#[test]
fn memory_operand_checks() {
    let mut f = Fpu::new(NEAREST);
    let before = f.st.clone();
    assert!(matches!(
        f.try_exec(X87Form::FldMem(X87FloatSize::F32), &[0; 8]),
        Err(X87Stop::Unsupported(_))
    ));
    assert!(matches!(
        step(&f.st, &X87Form::FldMem(X87FloatSize::F64), None),
        Err(X87Stop::Unsupported(_))
    ));
    assert!(matches!(
        f.try_exec(X87Form::Fldcw, &[0; 4]),
        Err(X87Stop::Unsupported(_))
    ));
    assert!(matches!(
        f.try_exec(X87Form::Fxch(9), &[]),
        Err(X87Stop::Unsupported(_))
    ));
    assert_eq!(f.st, before);
}

#[test]
fn msvc_return_double_through_st0() {
    // double f(double x) { return x * 1.5; }: FLD m64; FMUL m64; the caller stores with FSTP m64
    let mut f = Fpu::new(NEAREST);
    f.exec(X87Form::FldMem(X87FloatSize::F64), &f64le(4.0));
    f.exec(arith(X87ArithOp::Mul, X87ArithOperand::MemF64), &f64le(1.5));
    assert_eq!(
        f.store(X87Form::FstMem {
            size: X87FloatSize::F64,
            pop: true
        }),
        f64le(6.0)
    );
    assert_eq!(f.depth(), 0);
    assert_eq!(f.sw() & !0x3800, 0);
}

#[test]
fn msvc_ftol() {
    // _ftol: FNSTCW [m]; FLDCW [m'] with RC = truncate; FISTP m64; FLDCW [m]
    let mut f = Fpu::new(NEAREST);
    f.push_f64(-3.99);
    let saved = f.store(X87Form::Fnstcw);
    let truncating = u16::from_le_bytes([saved[0], saved[1]]) | 0x0c00;
    f.exec(X87Form::Fldcw, &truncating.to_le_bytes());
    assert_eq!(
        f.store(X87Form::Fist {
            size: X87IntSize::I64,
            pop: true
        }),
        (-3i64).to_le_bytes()
    );
    f.exec(X87Form::Fldcw, &saved);
    assert_eq!(f.st.control_word, NEAREST);
    assert_eq!(f.depth(), 0);
    assert_eq!(f.sw() & PE, PE, "inexact, masked");
}

#[test]
fn msvc_integer_division_and_continuation_after_pe() {
    // FILD m32; FDIV m64; FISTP m32; then more work after PE = 1
    let mut f = Fpu::new(NEAREST);
    f.exec(X87Form::Fild(X87IntSize::I32), &7i32.to_le_bytes());
    f.exec(arith(X87ArithOp::Div, X87ArithOperand::MemF64), &f64le(2.0));
    assert_eq!(
        f.store(X87Form::Fist {
            size: X87IntSize::I32,
            pop: true
        }),
        4i32.to_le_bytes()
    );
    assert_eq!(f.sw() & PE, PE);
    assert_eq!(f.sw() & (ES | B), 0);
    f.exec(X87Form::FldMem(X87FloatSize::F64), &f64le(0.25));
    f.exec(
        arith(X87ArithOp::Add, X87ArithOperand::MemF64),
        &f64le(0.25),
    );
    assert_eq!(f.st(0), ext_f64(0.5));
    assert_eq!(f.sw() & PE, PE, "sticky");
}

#[test]
fn msvc_compare_and_status() {
    // FLD m64; FCOMP m64; FNSTSW AX; test ah, 0x41
    for (a, b, ah) in [(1.0, 2.0, 0x01u16), (2.0, 1.0, 0x00), (2.0, 2.0, 0x40)] {
        let mut f = Fpu::new(NEAREST);
        f.exec(X87Form::FldMem(X87FloatSize::F64), &f64le(a));
        f.exec(
            X87Form::Compare {
                operand: X87CompareOperand::MemF64,
                unordered: false,
                pops: 1,
            },
            &f64le(b),
        );
        let ax = f.run(X87Form::FnstswAx).ax.unwrap();
        assert_eq!((ax >> 8) & 0x41, ah, "{a} {b}");
        assert_eq!(f.depth(), 0);
    }
}

#[test]
fn msvc_fucomip() {
    // FLDZ; FUCOMIP ST(1): the stack holds x, compare 0 with x
    for (x, flags) in [
        (
            2.0,
            X87CompareFlags {
                zf: false,
                pf: false,
                cf: true,
            },
        ),
        (
            -2.0,
            X87CompareFlags {
                zf: false,
                pf: false,
                cf: false,
            },
        ),
        (
            0.0,
            X87CompareFlags {
                zf: true,
                pf: false,
                cf: false,
            },
        ),
    ] {
        let mut f = Fpu::new(NEAREST);
        f.push_f64(x);
        f.run(X87Form::Const(Constant::Zero));
        let step = f.run(X87Form::Fcomi {
            index: 1,
            unordered: true,
            pop: true,
        });
        assert_eq!(step.eflags, Some(flags), "{x}");
        assert_eq!(f.depth(), 1);
    }
}

// ------------------------------------------------------------------ no panics

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        items[self.below(items.len() as u64) as usize]
    }
}

fn random_form(rng: &mut Rng) -> X87Form {
    use X87ArithOp::*;
    let index = rng.below(10) as u8;
    let flag = rng.below(2) == 0;
    let float = rng.pick(&[X87FloatSize::F32, X87FloatSize::F64, X87FloatSize::F80]);
    let int = rng.pick(&[X87IntSize::I16, X87IntSize::I32, X87IntSize::I64]);
    let op = rng.pick(&[Add, Mul, Sub, SubR, Div, DivR]);
    let operand = match rng.below(6) {
        0 => X87ArithOperand::MemF32,
        1 => X87ArithOperand::MemF64,
        2 => X87ArithOperand::MemI16,
        3 => X87ArithOperand::MemI32,
        4 => X87ArithOperand::St0Sti(index),
        _ => X87ArithOperand::StiSt0 { index, pop: flag },
    };
    let compare = match rng.below(5) {
        0 => X87CompareOperand::MemF32,
        1 => X87CompareOperand::MemF64,
        2 => X87CompareOperand::MemI16,
        3 => X87CompareOperand::MemI32,
        _ => X87CompareOperand::Sti(index),
    };
    let constant = rng.pick(&[
        Constant::One,
        Constant::Log2Ten,
        Constant::Log2E,
        Constant::Pi,
        Constant::Log10Two,
        Constant::LnTwo,
        Constant::Zero,
    ]);
    match rng.below(40) {
        0 => X87Form::FldMem(float),
        1 => X87Form::FldSt(index),
        2 => X87Form::FstMem {
            size: float,
            pop: flag,
        },
        3 => X87Form::FstSt { index, pop: flag },
        4 => X87Form::Fild(int),
        5 => X87Form::Fist {
            size: int,
            pop: flag,
        },
        6 => X87Form::Fisttp(int),
        7 => X87Form::Const(constant),
        8..=12 => X87Form::Arith { op, operand },
        13..=15 => X87Form::Compare {
            operand: compare,
            unordered: flag,
            pops: rng.below(4) as u8,
        },
        16 => X87Form::Ftst,
        17 => X87Form::Fxam,
        18 => X87Form::Fcomi {
            index,
            unordered: flag,
            pop: rng.below(2) == 0,
        },
        19 => X87Form::Fcmov {
            index,
            condition: flag,
        },
        20 => X87Form::Fchs,
        21 => X87Form::Fabs,
        22 => X87Form::Fsqrt,
        23 => X87Form::Frndint,
        24 => X87Form::Fxtract,
        25 => X87Form::Fscale,
        26 => X87Form::Fprem,
        27 => X87Form::Fprem1,
        28 => X87Form::Fxch(index),
        29 => X87Form::Fnop,
        30 => X87Form::Fincstp,
        31 => X87Form::Fdecstp,
        32 => X87Form::Ffree(index),
        33 => X87Form::Ffreep(index),
        34 => X87Form::Fninit,
        35 => X87Form::Fnclex,
        36 => X87Form::Fldcw,
        37 => X87Form::Fnstcw,
        38 => X87Form::FnstswMem,
        _ => X87Form::FnstswAx,
    }
}

#[test]
fn random_states_and_forms_never_panic() {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let mut stopped = 0;
    let mut done = 0;
    for _ in 0..100_000 {
        let mut st = X87State::fixture_seed();
        for r in &mut st.registers {
            for b in r.iter_mut() {
                *b = if rng.below(3) == 0 {
                    rng.pick(&[0x00, 0xff, 0x80, 0x7f, 0x40, 0x3f])
                } else {
                    rng.next() as u8
                };
            }
        }
        st.control_word = rng.next() as u16;
        st.status_word = rng.next() as u16;
        st.tag_word = rng.next() as u16;
        let form = random_form(&mut rng);
        let mut mem = [0u8; 16];
        for b in &mut mem {
            *b = rng.next() as u8;
        }
        let length = memory_operand(&form).map_or(0, |(m, _)| m.len());
        let loaded = match rng.below(8) {
            0 => None,
            1 => Some(&mem[..length.saturating_sub(1)]),
            _ => Some(&mem[..length]),
        };
        let pending = st.status_word & 0x80 != 0;
        match step(&st, &form, loaded) {
            Ok(result) => {
                done += 1;
                assert!(!(pending && form.waits()), "{form:?} ran with ES = 1");
                if form != X87Form::Fninit {
                    assert_eq!(result.state.instruction_pointer, st.instruction_pointer);
                    assert_eq!(result.state.data_pointer, st.data_pointer);
                    assert_eq!(result.state.last_opcode, st.last_opcode);
                }
                if let Some(store) = result.store {
                    assert_eq!(
                        Some(store.as_slice().len()),
                        memory_operand(&form).map(|(m, _)| m.len())
                    );
                }
            }
            Err(X87Stop::PendingException) => {
                assert!(pending && form.waits());
                stopped += 1;
            }
            Err(X87Stop::Unsupported(_)) => stopped += 1,
        }
    }
    assert!(done > 10_000 && stopped > 1_000, "{done} {stopped}");
}

#[test]
fn impossible_compare_forms_are_refused() {
    let f = Fpu::new(NEAREST);
    let cmp = |operand, pops| X87Form::Compare {
        operand,
        unordered: false,
        pops,
    };
    for form in [
        cmp(X87CompareOperand::MemF32, 5),
        cmp(X87CompareOperand::MemF64, 2),
        cmp(X87CompareOperand::Sti(2), 2),
        cmp(X87CompareOperand::Sti(1), 3),
    ] {
        let mem = [0u8; 8];
        let loaded = memory_operand(&form).map(|(m, _)| &mem[..m.len()]);
        assert!(
            matches!(step(&f.st, &form, loaded), Err(X87Stop::Unsupported(_))),
            "{form:?}"
        );
    }
}

#[test]
fn incomplete_remainder_keeps_c0_c1_c3() {
    let mut f = Fpu::new(NEAREST);
    f.push_f64(3.0).push(pow2(100));
    f.st.status_word |= C0 | C1 | C3;
    f.run(X87Form::Fprem);
    assert_eq!(f.sw() & (C0 | C1 | C2 | C3), C0 | C1 | C2 | C3);
    let mut f = Fpu::new(NEAREST);
    f.push_f64(3.0).push(pow2(100));
    f.run(X87Form::Fprem);
    assert_eq!(f.sw() & (C0 | C1 | C2 | C3), C2);
}

#[test]
fn pending_is_a_function_of_the_form() {
    let mut f = Fpu::new(NEAREST);
    f.st.status_word |= ES;
    assert!(pending(&f.st, &X87Form::Fnop));
    assert!(!pending(&f.st, &X87Form::FnstswAx));
}
