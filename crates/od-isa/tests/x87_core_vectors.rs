//! Vectors and properties of the x87 arithmetic core (`od_isa::x87_core`).
//!
//! `data/x87_core_reference.txt` is written by `data/x87_core_reference_gen.py`, an independent exact
//! (rational-arithmetic) specification; every line is replayed here and compared as text. The same
//! lines were replayed on Rosetta 2 (`data/x87_core_rosetta_probe.c`, a software x87 model, not a physical
//! processor; its known deviations are listed in the report of the work, not hidden here).
//! `data/x87_oracle_i5_3210m.txt` (a physical Core i5-3210M) supplies the only physical rows: FSCALE and
//! FXTRACT. Set `X87_CORE_REFERENCE=<file>` to replay a larger file made with `x87_core_reference_gen.py <scale>`.

use od_isa::x87_core::*;

const REFERENCE: &str = include_str!("data/x87_core_reference.txt");
const PHYSICAL: &str = include_str!("data/x87_oracle_i5_3210m.txt");

fn hex80(x: Ext80) -> String {
    x.to_bytes().iter().map(|b| format!("{b:02x}")).collect()
}

fn parse80(s: &str) -> Ext80 {
    let mut bytes = [0u8; 10];
    for (i, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap();
    }
    Ext80::from_bytes(bytes)
}

fn control(fcw: u16) -> Control {
    Control::from_fcw(fcw).expect("reference control words have a valid precision")
}

/// `results flags last` in the reference notation, or `unmasked FL`.
fn render<T>(
    outcome: Outcome<T>,
    results: impl Fn(&T) -> Vec<String>,
    last: impl Fn(&Done<T>) -> u8,
) -> String {
    match outcome {
        Outcome::Unmasked(flags) => format!("unmasked {:02x}", flags.bits()),
        Outcome::Done(done) => {
            let mut parts = results(&done.value);
            parts.push(format!("{:02x}", done.flags.bits()));
            parts.push(format!("{:x}", last(&done)));
            parts.join(" ")
        }
    }
}

fn render_ext(outcome: Outcome<Ext80>) -> String {
    render(outcome, |v| vec![hex80(*v)], |d| u8::from(d.c1))
}

fn relation_cc(r: Relation) -> u8 {
    match r {
        Relation::Greater => 0,
        Relation::Less => 1,
        Relation::Equal => 8,
        Relation::Unordered => 0xd,
    }
}

fn remainder_cc(r: &Remainder) -> u8 {
    let q = r.quotient_low;
    (u8::from(r.incomplete) << 2) | ((q & 1) << 1) | (((q >> 1) & 1) << 3) | ((q >> 2) & 1)
}

fn integer_result(width: IntWidth, mode: IntegerRounding, a: Ext80, c: Control) -> String {
    let digits = match width {
        IntWidth::W16 => 4,
        IntWidth::W32 => 8,
        IntWidth::W64 => 16,
    };
    let mask: u64 = match width {
        IntWidth::W16 => 0xffff,
        IntWidth::W32 => 0xffff_ffff,
        IntWidth::W64 => u64::MAX,
    };
    render(
        to_integer(a, width, mode, c),
        |v| vec![format!("{:0digits$x}", (*v as u64) & mask)],
        |d| u8::from(d.c1),
    )
}

/// Replays one reference line: returns the text after `-> `.
fn replay(line: &str) -> String {
    let (head, _) = line.split_once(" -> ").expect("arrow");
    let tokens: Vec<&str> = head.split(' ').collect();
    let op = tokens[0];
    let fcw = u16::from_str_radix(tokens[1], 16).unwrap();
    let c = control(fcw);
    let a = tokens.get(2).copied();
    let b = tokens.get(3).copied();
    let x = || parse80(a.unwrap());
    let y = || parse80(b.unwrap());
    match op {
        "fadd" => render_ext(add(x(), y(), c)),
        "fsub" => render_ext(sub(x(), y(), c)),
        "fmul" => render_ext(mul(x(), y(), c)),
        "fdiv" => render_ext(div(x(), y(), c)),
        "fsqrt" => render_ext(sqrt(x(), c)),
        "frndint" => render_ext(round_to_integer(x(), c)),
        "fscale" => render_ext(scale(x(), y(), c)),
        "fchs" => format!("{} 00 0", hex80(chs(x()))),
        "fabs" => format!("{} 00 0", hex80(abs(x()))),
        "fxtract" => render(
            extract(x(), c),
            |(s, e)| vec![hex80(*s), hex80(*e)],
            |d| u8::from(d.c1),
        ),
        "fld32" => render_ext(from_f32(u32::from_str_radix(a.unwrap(), 16).unwrap(), c)),
        "fld64" => render_ext(from_f64(u64::from_str_radix(a.unwrap(), 16).unwrap(), c)),
        "fst32" => render(
            to_f32(x(), c),
            |v| vec![format!("{v:08x}")],
            |d| u8::from(d.c1),
        ),
        "fst64" => render(
            to_f64(x(), c),
            |v| vec![format!("{v:016x}")],
            |d| u8::from(d.c1),
        ),
        "fild16" => {
            let n = u16::from_str_radix(a.unwrap(), 16).unwrap() as i16;
            format!("{} 00 0", hex80(from_i16(n)))
        }
        "fild32" => {
            let n = u32::from_str_radix(a.unwrap(), 16).unwrap() as i32;
            format!("{} 00 0", hex80(from_i32(n)))
        }
        "fild64" => {
            let n = u64::from_str_radix(a.unwrap(), 16).unwrap() as i64;
            format!("{} 00 0", hex80(from_i64(n)))
        }
        "fist16" | "fist32" | "fist64" | "fisttp16" | "fisttp32" | "fisttp64" => {
            let mode = if op.starts_with("fisttp") {
                IntegerRounding::Truncate
            } else {
                IntegerRounding::Control
            };
            let width = match op.trim_start_matches("fisttp").trim_start_matches("fist") {
                "16" => IntWidth::W16,
                "32" => IntWidth::W32,
                _ => IntWidth::W64,
            };
            integer_result(width, mode, x(), c)
        }
        "fcom" | "fucom" => {
            let kind = if op == "fcom" {
                CompareKind::Ordered
            } else {
                CompareKind::Unordered
            };
            render(
                compare(x(), y(), kind, c),
                |_| vec![],
                |d| relation_cc(d.value),
            )
        }
        "ftst" => render(test_zero(x(), c), |_| vec![], |d| relation_cc(d.value)),
        "fxam" | "fxam_empty" => {
            let r = xam(x(), op == "fxam_empty");
            let cc = u8::from(r.c0)
                | (u8::from(r.c1) << 1)
                | (u8::from(r.c2) << 2)
                | (u8::from(r.c3) << 3);
            format!("00 {cc:x}")
        }
        "fprem" | "fprem1" => render(
            if op == "fprem" {
                prem(x(), y(), c)
            } else {
                prem1(x(), y(), c)
            },
            |r| vec![hex80(r.value)],
            remainder_cc_of,
        ),
        "fprem_full" | "fprem1_full" => replay_full(op == "fprem1_full", x(), y(), c),
        "fld1" | "fldl2t" | "fldl2e" | "fldpi" | "fldlg2" | "fldln2" | "fldz" => {
            let k = match op {
                "fld1" => Constant::One,
                "fldl2t" => Constant::Log2Ten,
                "fldl2e" => Constant::Log2E,
                "fldpi" => Constant::Pi,
                "fldlg2" => Constant::Log10Two,
                "fldln2" => Constant::LnTwo,
                _ => Constant::Zero,
            };
            format!("{} 00 0", hex80(load_constant(k, c.rounding)))
        }
        other => panic!("unknown op {other}"),
    }
}

fn remainder_cc_of(d: &Done<Remainder>) -> u8 {
    remainder_cc(&d.value)
}

fn replay_full(nearest: bool, a: Ext80, b: Ext80, c: Control) -> String {
    let mut flags = 0u8;
    let mut cur = a;
    for _ in 0..1000 {
        let step = if nearest {
            prem1(cur, b, c)
        } else {
            prem(cur, b, c)
        };
        match step {
            Outcome::Unmasked(f) => return format!("unmasked {:02x}", f.bits()),
            Outcome::Done(d) => {
                flags |= d.flags.bits();
                if !d.value.incomplete {
                    return format!("{} {:02x} 0", hex80(d.value.value), flags);
                }
                cur = d.value.value;
            }
        }
    }
    panic!("FPREM loop did not finish");
}

fn replay_file(text: &str, name: &str) -> usize {
    let mut count = 0;
    let mut failures = Vec::new();
    for line in text.lines().filter(|l| !l.is_empty()) {
        let (_, expected) = line.split_once(" -> ").unwrap();
        let got = replay(line);
        count += 1;
        if got != expected && failures.len() < 10 {
            failures.push(format!("{line}\n   core: {got}"));
        }
        if got != expected && failures.len() >= 10 {
            break;
        }
    }
    assert!(
        failures.is_empty(),
        "{name}: mismatches\n{}",
        failures.join("\n")
    );
    count
}

#[test]
fn reference_lines_match() {
    let n = replay_file(REFERENCE, "x87_core_reference.txt");
    assert!(n > 15_000, "reference file is unexpectedly small: {n}");
}

#[test]
fn larger_reference_from_environment() {
    let Ok(path) = std::env::var("X87_CORE_REFERENCE") else {
        return;
    };
    let text = std::fs::read_to_string(&path).unwrap();
    let n = replay_file(&text, &path);
    eprintln!("{n} lines of {path} match");
}

/// The Core i5-3210M rows of FSCALE and FXTRACT: results, flags and C1 of a physical processor.
#[test]
fn physical_oracle_fscale_fxtract() {
    let mut rows = 0;
    for line in PHYSICAL.lines() {
        let t: Vec<&str> = line.split(' ').collect();
        let op = t[0];
        if op != "fscale" && op != "fxtract" {
            continue;
        }
        let fcw = u16::from_str_radix(t[1], 16).unwrap();
        let (x, y) = (parse80(t[3]), parse80(t[4]));
        let fsw = u16::from_str_radix(t[7], 16).unwrap();
        let c = control(fcw);
        let (flags, c1) = ((fsw & 0x3f) as u8, fsw >> 9 & 1 != 0);
        if op == "fscale" {
            let Outcome::Done(d) = scale(x, y, c) else {
                panic!("unmasked: {line}")
            };
            assert_eq!(hex80(d.value), t[5], "{line}");
            assert_eq!((d.flags.bits(), d.c1), (flags, c1), "{line}");
        } else {
            let Outcome::Done(d) = extract(x, c) else {
                panic!("unmasked: {line}")
            };
            assert_eq!(hex80(d.value.0), t[5], "{line}");
            assert_eq!(hex80(d.value.1), t[6], "{line}");
            assert_eq!((d.flags.bits(), d.c1), (flags, c1), "{line}");
        }
        rows += 1;
    }
    assert_eq!(rows, 146);
}

// ---------------------------------------------------------------------------------- generators

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    /// Any 80-bit pattern, biased toward the interesting classes.
    fn ext(&mut self) -> Ext80 {
        let sign = self.next() & 1 != 0;
        match self.below(9) {
            0 => Ext80::new(sign, self.next() as u16, self.next()),
            1 => Ext80::new(sign, 0, self.next()),
            2 => Ext80::new(sign, 0x7fff, self.next()),
            3 => Ext80::new(sign, 0x7fff, self.next() | 1 << 63),
            4 => Ext80::new(sign, 0, self.next() >> 1),
            5 => Ext80::new(sign, (1 + self.below(0x7ffe)) as u16, self.next() | 1 << 63),
            6 => Ext80::new(
                sign,
                (16383 - 70 + self.below(140)) as u16,
                self.next() | 1 << 63,
            ),
            7 => Ext80::new(sign, 0x7ffe, self.next() | 1 << 63),
            _ => Ext80::new(sign, 1, self.next() | 1 << 63),
        }
    }

    fn control(&mut self) -> Control {
        let pc = [0u16, 2, 3][self.below(3) as usize];
        let fcw = (pc << 8) | ((self.below(4) as u16) << 10) | (self.next() as u16 & 0x3f);
        control(fcw)
    }
}

fn masked(rounding: Rounding, precision: Precision) -> Control {
    Control {
        precision,
        rounding,
        masks: 0x3f,
    }
}

const ROUNDINGS: [Rounding; 4] = [
    Rounding::Nearest,
    Rounding::Down,
    Rounding::Up,
    Rounding::Zero,
];

// ---------------------------------------------------------------------------------- properties

#[test]
fn no_panic_on_arbitrary_encodings() {
    let mut rng = Rng(0x5eed);
    let mut checksum = 0u64;
    for _ in 0..100_000 {
        let (a, b, c) = (rng.ext(), rng.ext(), rng.control());
        let mut note = |o: Option<u64>| checksum = checksum.wrapping_add(o.unwrap_or(7));
        let ext = |o: Outcome<Ext80>| match o {
            Outcome::Done(d) => Some(d.value.significand ^ u64::from(d.value.exponent)),
            Outcome::Unmasked(f) => Some(u64::from(f.bits())),
        };
        note(ext(add(a, b, c)));
        note(ext(sub(a, b, c)));
        note(ext(mul(a, b, c)));
        note(ext(div(a, b, c)));
        note(ext(sqrt(a, c)));
        note(ext(round_to_integer(a, c)));
        note(ext(scale(a, b, c)));
        note(match prem(a, b, c) {
            Outcome::Done(d) => Some(d.value.value.significand),
            Outcome::Unmasked(_) => None,
        });
        note(match prem1(a, b, c) {
            Outcome::Done(d) => Some(d.value.value.significand),
            Outcome::Unmasked(_) => None,
        });
        note(match extract(a, c) {
            Outcome::Done(d) => Some(d.value.0.significand ^ d.value.1.significand),
            Outcome::Unmasked(_) => None,
        });
        note(match to_f32(a, c) {
            Outcome::Done(d) => Some(u64::from(d.value)),
            Outcome::Unmasked(_) => None,
        });
        note(match to_f64(a, c) {
            Outcome::Done(d) => Some(d.value),
            Outcome::Unmasked(_) => None,
        });
        for width in [IntWidth::W16, IntWidth::W32, IntWidth::W64] {
            for mode in [IntegerRounding::Control, IntegerRounding::Truncate] {
                note(match to_integer(a, width, mode, c) {
                    Outcome::Done(d) => Some(d.value as u64),
                    Outcome::Unmasked(_) => None,
                });
            }
        }
        for kind in [CompareKind::Ordered, CompareKind::Unordered] {
            note(match compare(a, b, kind, c) {
                Outcome::Done(d) => Some(d.value as u64),
                Outcome::Unmasked(_) => None,
            });
        }
        note(match test_zero(a, c) {
            Outcome::Done(d) => Some(d.value as u64),
            Outcome::Unmasked(_) => None,
        });
        note(match from_f32(rng.next() as u32, c) {
            Outcome::Done(d) => Some(d.value.significand),
            Outcome::Unmasked(_) => None,
        });
        note(match from_f64(rng.next(), c) {
            Outcome::Done(d) => Some(d.value.significand),
            Outcome::Unmasked(_) => None,
        });
        let _ = (
            xam(a, false),
            xam(a, true),
            chs(a),
            abs(a),
            a.tag(),
            a.class(),
        );
        let _ = from_i64(rng.next() as i64);
        assert_eq!(Ext80::from_bytes(a.to_bytes()), a);
    }
    std::hint::black_box(checksum);
}

#[test]
fn addition_commutes_and_subtraction_negates() {
    let mut rng = Rng(11);
    for _ in 0..200_000 {
        let (a, b, c) = (rng.ext(), rng.ext(), rng.control());
        assert_eq!(add(a, b, c), add(b, a, c), "{a:?} {b:?} {c:?}");
        let non_nan = |x: Ext80| !matches!(x.class(), Class::QuietNan | Class::SignalingNan);
        if non_nan(a) && non_nan(b) {
            assert_eq!(sub(a, b, c), add(a, chs(b), c), "{a:?} {b:?} {c:?}");
        }
        assert_eq!(mul(a, b, c), mul(b, a, c), "{a:?} {b:?} {c:?}");
    }
}

#[test]
fn zero_sum_sign_follows_rounding_control() {
    let one = Ext80::ONE;
    for rounding in ROUNDINGS {
        let c = masked(rounding, Precision::Extended64);
        let negative_zero = rounding == Rounding::Down;
        let expect = Ext80::zero(negative_zero);
        let value = |o: Outcome<Ext80>| match o {
            Outcome::Done(d) => d.value,
            Outcome::Unmasked(f) => panic!("unmasked {f:?}"),
        };
        assert_eq!(value(add(one, chs(one), c)), expect);
        assert_eq!(value(sub(one, one, c)), expect);
        assert_eq!(value(add(Ext80::zero(false), Ext80::zero(true), c)), expect);
        assert_eq!(
            value(add(Ext80::zero(true), Ext80::zero(true), c)),
            Ext80::zero(true)
        );
        assert_eq!(
            value(add(Ext80::zero(false), Ext80::zero(false), c)),
            Ext80::zero(false)
        );
        assert_eq!(
            value(sub(Ext80::zero(true), Ext80::zero(false), c)),
            Ext80::zero(true)
        );
    }
}

#[test]
fn float_round_trips() {
    let c = masked(Rounding::Nearest, Precision::Extended64);
    let mut rng = Rng(99);
    let mut patterns64: Vec<u64> = vec![
        0,
        1 << 63,
        0x7ff0_0000_0000_0000,
        0xfff0_0000_0000_0000,
        0x7ff8_0000_0000_0000,
        1,
        0x000f_ffff_ffff_ffff,
        0x0010_0000_0000_0000,
        0x7fef_ffff_ffff_ffff,
    ];
    for _ in 0..50_000 {
        let mut bits = rng.next();
        if rng.below(4) == 0 {
            bits &= !(0x7ffu64 << 52); // denormals and zeros
        }
        patterns64.push(bits);
    }
    for bits in patterns64 {
        let is_snan =
            (bits >> 52) & 0x7ff == 0x7ff && bits & ((1 << 52) - 1) != 0 && bits >> 51 & 1 == 0;
        let Outcome::Done(loaded) = from_f64(bits, c) else {
            panic!()
        };
        let Outcome::Done(stored) = to_f64(loaded.value, c) else {
            panic!()
        };
        let expect = if is_snan { bits | 1 << 51 } else { bits };
        assert_eq!(stored.value, expect, "{bits:016x}");
        assert!(!stored.flags.contains(Flags::PE) && !stored.flags.contains(Flags::UE));
    }
    for _ in 0..50_000 {
        let mut bits = rng.next() as u32;
        if rng.below(4) == 0 {
            bits &= !(0xffu32 << 23);
        }
        let is_snan = (bits >> 23) & 0xff == 0xff && bits & 0x7f_ffff != 0 && bits >> 22 & 1 == 0;
        let Outcome::Done(loaded) = from_f32(bits, c) else {
            panic!()
        };
        let Outcome::Done(stored) = to_f32(loaded.value, c) else {
            panic!()
        };
        let expect = if is_snan { bits | 1 << 22 } else { bits };
        assert_eq!(stored.value, expect, "{bits:08x}");
    }
}

#[test]
fn integers_round_trip() {
    let c = masked(Rounding::Nearest, Precision::Extended64);
    let mut rng = Rng(5);
    let mut values: Vec<i64> = vec![
        0,
        1,
        -1,
        i64::MAX,
        i64::MIN,
        i64::MIN + 1,
        1 << 53,
        -(1 << 62),
    ];
    for _ in 0..20_000 {
        values.push((rng.next() as i64) >> rng.below(64));
    }
    for n in values {
        let x = from_i64(n);
        let Outcome::Done(d) = to_integer(x, IntWidth::W64, IntegerRounding::Control, c) else {
            panic!()
        };
        assert_eq!((d.value, d.flags), (n, Flags::NONE), "{n}");
        if let Ok(n32) = i32::try_from(n) {
            assert_eq!(from_i32(n32), x);
            let Outcome::Done(d) = to_integer(x, IntWidth::W32, IntegerRounding::Truncate, c)
            else {
                panic!()
            };
            assert_eq!(d.value, n);
        }
        if let Ok(n16) = i16::try_from(n) {
            assert_eq!(from_i16(n16), x);
            let Outcome::Done(d) = to_integer(x, IntWidth::W16, IntegerRounding::Control, c) else {
                panic!()
            };
            assert_eq!(d.value, n);
        }
    }
}

// ---------------------------------------------------------------------------------- unit tests

fn ext(sign: bool, exponent: i32, significand: u64) -> Ext80 {
    Ext80::new(sign, (exponent + 16383) as u16, significand)
}

fn done<T: Copy>(o: Outcome<T>) -> Done<T> {
    match o {
        Outcome::Done(d) => d,
        Outcome::Unmasked(f) => panic!("unexpectedly unmasked: {f:?}"),
    }
}

#[test]
fn unsupported_control_word() {
    assert_eq!(Control::from_fcw(0x017f), Err(UnsupportedControl));
    assert_eq!(
        Control::from_fcw(0x037f).unwrap().precision,
        Precision::Extended64
    );
    assert_eq!(Control::from_fcw(0x127f).unwrap().masks, 0x3f); // infinity control (bit 12) is ignored
}

#[test]
fn unmasked_exceptions_refuse_a_value() {
    let one = Ext80::ONE;
    let zero = Ext80::zero(false);
    // 0/0 with IM clear, 1/0 with ZM clear, precision with PM clear, denormal with DM clear.
    let fcw = |masks: u16| control(0x0300 | masks);
    assert_eq!(div(zero, zero, fcw(0x3e)), Outcome::Unmasked(Flags::IE));
    assert_eq!(div(one, zero, fcw(0x3b)), Outcome::Unmasked(Flags::ZE));
    let three = ext(false, 1, 0xC000_0000_0000_0000);
    assert_eq!(div(one, three, fcw(0x1f)), Outcome::Unmasked(Flags::PE));
    let denormal = Ext80::new(false, 0, 1);
    assert_eq!(
        add(denormal, one, fcw(0x3d)),
        Outcome::Unmasked(Flags::DE | Flags::PE)
    );
    // With UM clear an exact tiny result is still an underflow; with UM set it is silent.
    let tiny = Ext80::new(false, 1, 1 << 63);
    let half = ext(false, -1, 1 << 63);
    assert_eq!(mul(tiny, half, fcw(0x2f)), Outcome::Unmasked(Flags::UE));
    let silent = done(mul(tiny, half, fcw(0x3f)));
    assert_eq!(
        (silent.flags, silent.value),
        (Flags::NONE, Ext80::new(false, 0, 1 << 62))
    );
    // Overflow.
    let big = Ext80::new(false, 0x7ffe, u64::MAX);
    assert_eq!(
        add(big, big, fcw(0x37)),
        Outcome::Unmasked(Flags::OE | Flags::PE)
    );
}

#[test]
fn overflow_results_follow_rounding_and_precision() {
    let big = Ext80::new(false, 0x7ffe, u64::MAX);
    for (rounding, precision, expect_infinity) in [
        (Rounding::Nearest, Precision::Extended64, true),
        (Rounding::Up, Precision::Single24, true),
        (Rounding::Down, Precision::Double53, false),
        (Rounding::Zero, Precision::Single24, false),
    ] {
        let d = done(add(big, big, masked(rounding, precision)));
        assert_eq!(d.flags, Flags::OE | Flags::PE);
        assert_eq!(d.c1, expect_infinity);
        if expect_infinity {
            assert_eq!(d.value, Ext80::infinity(false));
        } else {
            let bits = match precision {
                Precision::Single24 => 24,
                Precision::Double53 => 53,
                Precision::Extended64 => 64,
            };
            assert_eq!(
                d.value,
                Ext80::new(false, 0x7ffe, (u64::MAX >> (64 - bits)) << (64 - bits))
            );
        }
    }
    // A negative overflow rounded down goes to -infinity.
    let neg = Ext80::new(true, 0x7ffe, u64::MAX);
    assert_eq!(
        done(add(neg, neg, masked(Rounding::Down, Precision::Extended64))).value,
        Ext80::infinity(true)
    );
}

#[test]
fn reduced_precision_denormal_grid() {
    // 2^-16390 * (1 + 2^-55 * 2): a denormal that is exact on the 2^-16445 grid (PC = 64) but not on the
    // grid 2^-16405 of the smallest binade at PC = 24 or 2^-16434 at PC = 53.
    let a = ext(false, -16000, 0x8000_0000_0000_0100);
    let scale = ext(false, -390, 1 << 63);
    let exact = done(mul(
        a,
        scale,
        masked(Rounding::Nearest, Precision::Extended64),
    ));
    assert_eq!(exact.flags, Flags::NONE);
    assert_eq!(exact.value, Ext80::new(false, 0, 0x0080_0000_0000_0001));
    for precision in [Precision::Single24, Precision::Double53] {
        let narrow = done(mul(a, scale, masked(Rounding::Nearest, precision)));
        assert_eq!(narrow.flags, Flags::PE | Flags::UE);
        assert_eq!(narrow.value, Ext80::new(false, 0, 0x0080_0000_0000_0000));
        assert!(!narrow.c1);
    }
}

#[test]
fn constants_by_rounding() {
    use Constant::*;
    let sig = |k, r| load_constant(k, r).significand;
    assert_eq!(sig(Pi, Rounding::Nearest), 0xC90F_DAA2_2168_C235);
    assert_eq!(sig(Pi, Rounding::Up), 0xC90F_DAA2_2168_C235);
    assert_eq!(sig(Pi, Rounding::Down), 0xC90F_DAA2_2168_C234);
    assert_eq!(sig(Pi, Rounding::Zero), 0xC90F_DAA2_2168_C234);
    assert_eq!(sig(Log2E, Rounding::Nearest), 0xB8AA_3B29_5C17_F0BC);
    assert_eq!(sig(Log2E, Rounding::Down), 0xB8AA_3B29_5C17_F0BB);
    assert_eq!(sig(Log2Ten, Rounding::Nearest), 0xD49A_784B_CD1B_8AFE);
    assert_eq!(sig(Log2Ten, Rounding::Up), 0xD49A_784B_CD1B_8AFF);
    assert_eq!(sig(LnTwo, Rounding::Nearest), 0xB172_17F7_D1CF_79AC);
    assert_eq!(sig(Log10Two, Rounding::Nearest), 0x9A20_9A84_FBCF_F799);
    assert_eq!(load_constant(One, Rounding::Up), Ext80::ONE);
    assert_eq!(load_constant(Zero, Rounding::Down), Ext80::zero(false));
}

#[test]
fn nan_rules() {
    let c = masked(Rounding::Nearest, Precision::Extended64);
    let snan = Ext80::new(false, 0x7fff, 0x8000_0000_0000_0001);
    let qnan = Ext80::new(false, 0x7fff, 0xC000_0000_0000_0000);
    let one = Ext80::ONE;
    let d = done(add(snan, one, c));
    assert_eq!((d.value, d.flags), (snan.quieted_for_test(), Flags::IE));
    let d = done(add(snan, qnan, c));
    assert_eq!((d.value, d.flags), (qnan, Flags::IE));
    let d = done(add(qnan, one, c));
    assert_eq!((d.value, d.flags), (qnan, Flags::NONE));
    // Equal significands: the positive NaN wins in both orders.
    let nqnan = Ext80::new(true, 0x7fff, 0xC000_0000_0000_0000);
    assert_eq!(done(add(nqnan, qnan, c)).value, qnan);
    assert_eq!(done(add(qnan, nqnan, c)).value, qnan);
    // Unsupported beats a NaN.
    let unnormal = Ext80::new(false, 5, 0);
    assert_eq!(done(add(unnormal, qnan, c)).value, Ext80::indefinite());
}

trait QuietForTest {
    fn quieted_for_test(self) -> Ext80;
}

impl QuietForTest for Ext80 {
    fn quieted_for_test(self) -> Ext80 {
        Ext80::new(self.sign, self.exponent, self.significand | 1 << 62)
    }
}

#[test]
fn partial_remainder_steps() {
    let c = masked(Rounding::Nearest, Precision::Extended64);
    let five = ext(false, 2, 0xA000_0000_0000_0000);
    let three = ext(false, 1, 0xC000_0000_0000_0000);
    let r = done(prem(five, three, c)).value;
    assert_eq!(
        (r.value, r.incomplete, r.quotient_low),
        (ext(false, 1, 1 << 63), false, 1)
    );
    let r = done(prem1(five, three, c)).value;
    assert_eq!(
        (r.value, r.incomplete, r.quotient_low),
        (ext(true, 0, 1 << 63), false, 2)
    );
    // A large exponent difference needs several steps and still ends with the exact remainder.
    let huge = ext(false, 200, 0xD555_5555_5555_5555);
    let mut cur = huge;
    let mut steps = 0;
    loop {
        let r = done(prem(cur, three, c)).value;
        steps += 1;
        cur = r.value;
        if !r.incomplete {
            break;
        }
    }
    assert!(steps >= 4);
}

#[test]
fn fxam_classes() {
    let cc = |x: Xam| (x.c3, x.c2, x.c1, x.c0);
    assert_eq!(
        cc(xam(Ext80::zero(true), false)),
        (true, false, true, false)
    );
    assert_eq!(cc(xam(Ext80::ONE, false)), (false, true, false, false));
    assert_eq!(
        cc(xam(Ext80::new(false, 0, 5), false)),
        (true, true, false, false)
    );
    assert_eq!(
        cc(xam(Ext80::new(false, 0, 1 << 63), false)),
        (true, true, false, false)
    ); // pseudo-denormal
    assert_eq!(
        cc(xam(Ext80::infinity(false), false)),
        (false, true, false, true)
    );
    assert_eq!(
        cc(xam(Ext80::indefinite(), false)),
        (false, false, true, true)
    );
    assert_eq!(
        cc(xam(Ext80::new(false, 9, 0), false)),
        (false, false, false, false)
    );
    assert_eq!(cc(xam(Ext80::ONE, true)), (true, false, false, true));
}
