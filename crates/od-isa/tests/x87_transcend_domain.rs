//! The transcendental x87 instructions over their whole domain (`od_isa::x87_transcend::domain`).
//!
//! `data/x87_transcend_domain_reference.txt` is written by `data/x87_transcend_domain_gen.py`, an independent
//! exact specification (own 420-bit series, rounding by the rules of `x87_core_reference_gen.py`; the header of
//! the generator lists every convention and the hardware facts taken from the physical oracle). Every line is
//! replayed and compared as text: value, flags and C1 must match exactly, `unmasked FL` for a control word that
//! leaves a raised exception unmasked, `refused` where the SDM calls the result undefined.
//! `X87_TRANSCEND_REFERENCE=<file>` replays a larger file made with `x87_transcend_domain_gen.py <scale>`.

use od_isa::x87_core::*;
use od_isa::x87_transcend::X87Trig;
use od_isa::x87_transcend::domain as tr;

const REFERENCE: &str = include_str!("data/x87_transcend_domain_reference.txt");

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

fn render<T>(outcome: Option<Outcome<T>>, results: impl Fn(&T) -> String) -> String {
    match outcome {
        None => "refused".into(),
        Some(Outcome::Unmasked(flags)) => format!("unmasked {:02x}", flags.bits()),
        Some(Outcome::Done(done)) => {
            format!(
                "{} {:02x} {:x}",
                results(&done.value),
                done.flags.bits(),
                u8::from(done.c1)
            )
        }
    }
}

fn trig<T>(outcome: Option<Outcome<X87Trig<T>>>, results: impl Fn(&T) -> String) -> String {
    render(outcome, |v| match v {
        X87Trig::OutOfRange => "range".to_string(),
        X87Trig::Done(value) => results(value),
    })
}

fn replay(text: &str) -> usize {
    let mut failures = Vec::new();
    let mut lines = 0;
    for row in text.lines() {
        let (head, expected) = row.split_once(" -> ").unwrap();
        let mut fields = head.split(' ');
        let op = fields.next().unwrap();
        let ctl =
            Control::from_fcw(u16::from_str_radix(fields.next().unwrap(), 16).unwrap()).unwrap();
        let operands: Vec<Ext80> = fields.map(parse80).collect();
        let got = match op {
            "fsin" => trig(tr::sin(operands[0], ctl), |v| hex80(*v)),
            "fcos" => trig(tr::cos(operands[0], ctl), |v| hex80(*v)),
            "fptan" => trig(tr::tan(operands[0], ctl), |v| hex80(*v)),
            "fsincos" => trig(tr::sincos(operands[0], ctl), |v| {
                format!("{} {}", hex80(v.0), hex80(v.1))
            }),
            "f2xm1" => render(tr::exp2m1(operands[0], ctl), |v| hex80(*v)),
            "fyl2x" => render(tr::y_log2_x(operands[0], operands[1], ctl), |v| hex80(*v)),
            "fyl2xp1" => render(tr::y_log2_x_plus_1(operands[0], operands[1], ctl), |v| {
                hex80(*v)
            }),
            "fpatan" => render(tr::atan2(operands[1], operands[0], ctl), |v| hex80(*v)),
            other => panic!("unknown op {other}"),
        };
        lines += 1;
        if got != expected {
            failures.push(format!("{row}\n    got {got}"));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {lines} rows differ; the first ones:\n{}",
        failures.len(),
        failures
            .iter()
            .take(400)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
    lines
}

#[test]
fn the_domain_functions_match_the_independent_reference() {
    match std::env::var("X87_TRANSCEND_REFERENCE") {
        // A probe file may be any size.
        Ok(path) => assert!(replay(&std::fs::read_to_string(path).unwrap()) > 0),
        Err(_) => assert!(replay(REFERENCE) > 15_000),
    }
}
