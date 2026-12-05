//! The transcendental x87 forms at the instruction level (`od_isa::x87_exec::step`): stack effects, status
//! word, control word variants and the stops. The values come from the independent reference
//! `data/x87_transcend_domain_gen.py` (the values of this file are rows of its output); the domain functions
//! themselves are replayed against the whole reference file by `x87_transcend_domain.rs`.

use od_isa::state::{X87State, X87Tag};
use od_isa::x87_core::{Class, Ext80, Tag};
use od_isa::x87_exec::*;

const IE: u16 = 0x0001;
const DE: u16 = 0x0002;
const ZE: u16 = 0x0004;
const UE: u16 = 0x0010;
const PE: u16 = 0x0020;
const SF: u16 = 0x0040;
const C1: u16 = 0x0200;
const C2: u16 = 0x0400;

const NEAREST: u16 = 0x027f;
const DOWN: u16 = 0x067f;
const UP: u16 = 0x0a7f;
const SINGLE: u16 = 0x007f;

fn hex(s: &str) -> [u8; 10] {
    let mut bytes = [0u8; 10];
    for (i, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap();
    }
    bytes
}

const ONE: &str = "0000000000000080ff3f";
const MINUS_ONE: &str = "0000000000000080ffbf";
const HALF: &str = "0000000000000080fe3f";
const TWO: &str = "00000000000000800040";
const EIGHT: &str = "00000000000000800240";
const TEN: &str = "00000000000000a00240";
const TWO_63: &str = "00000000000000803e40";
const INDEFINITE: &str = "00000000000000c0ffff";
const SIN_1: &str = "2170674878a46ad7fe3f";
const COS_1: &str = "925c34a87d40518afe3f";
const TAN_1: &str = "c52d1df7e52259c7ff3f";
const PI_4: &str = "35c26821a2da0fc9fe3f";

struct Fpu {
    st: X87State,
}

fn tag_for(value: [u8; 10]) -> X87Tag {
    match Ext80::from_bytes(value).tag() {
        Tag::Valid => X87Tag::Valid,
        Tag::Zero => X87Tag::Zero,
        Tag::Special => X87Tag::Special,
    }
}

impl Fpu {
    fn new(fcw: u16) -> Self {
        let mut st = X87State::fixture_seed();
        st.fninit();
        st.control_word = fcw;
        Fpu { st }
    }

    fn push(&mut self, value: &str) -> &mut Self {
        let value = hex(value);
        let top = self.st.top().wrapping_sub(1) & 7;
        self.st.status_word = (self.st.status_word & !0x3800) | (u16::from(top) << 11);
        self.st.registers[usize::from(top)] = value;
        self.st.set_tag(top, tag_for(value));
        self
    }

    fn st(&self, i: u8) -> [u8; 10] {
        self.st.registers[usize::from((self.st.top() + i) & 7)]
    }

    fn depth(&self) -> usize {
        (0..8)
            .filter(|&p| self.st.tag(p) != Some(X87Tag::Empty))
            .count()
    }

    fn sw(&self) -> u16 {
        self.st.status_word
    }

    fn try_run(&mut self, form: X87Form) -> Result<(), X87Stop> {
        let result = step(&self.st, &form, None)?;
        self.st = result.state.clone();
        Ok(())
    }

    fn run(&mut self, form: X87Form) {
        self.try_run(form)
            .unwrap_or_else(|stop| panic!("{form:?}: {stop:?}"));
    }
}

const FLAGS: u16 = IE | DE | ZE | UE | PE | SF | C1 | C2;

#[test]
fn fsin_and_fcos_replace_st0_clear_c2_and_report_pe_and_c1() {
    for (form, expected) in [(X87Form::Fsin, SIN_1), (X87Form::Fcos, COS_1)] {
        let mut f = Fpu::new(NEAREST);
        f.push(ONE);
        f.st.status_word |= C2;
        f.run(form);
        assert_eq!(f.st(0), hex(expected), "{form:?}");
        assert_eq!(f.depth(), 1);
        assert_eq!(f.sw() & FLAGS, PE | C1, "{form:?}: C2 cleared, rounded up");
    }
    // Round down: the value is one unit lower and C1 is clear. The precision control does not apply.
    let mut f = Fpu::new(DOWN);
    f.push(ONE).run(X87Form::Fsin);
    assert_eq!(f.st(0), hex("2070674878a46ad7fe3f"));
    assert_eq!(f.sw() & FLAGS, PE);
    let mut f = Fpu::new(SINGLE);
    f.push(ONE).run(X87Form::Fsin);
    assert_eq!(f.st(0), hex(SIN_1), "PC = 24 bits is ignored");
}

#[test]
fn an_operand_of_2_pow_63_or_more_is_out_of_range_and_stays() {
    for form in [
        X87Form::Fsin,
        X87Form::Fcos,
        X87Form::Fsincos,
        X87Form::Fptan,
    ] {
        let mut f = Fpu::new(NEAREST);
        f.push(TWO_63);
        f.st.status_word |= C1;
        f.run(form);
        assert_eq!(f.st(0), hex(TWO_63), "{form:?}");
        assert_eq!(f.depth(), 1, "{form:?}: nothing pushed");
        assert_eq!(f.sw() & FLAGS, C2, "{form:?}: C2 set, C1 cleared, no flag");
    }
}

#[test]
fn fptan_pushes_one_and_fsincos_pushes_the_cosine() {
    let mut f = Fpu::new(NEAREST);
    f.push(ONE).run(X87Form::Fptan);
    assert_eq!((f.st(0), f.st(1)), (hex(ONE), hex(TAN_1)));
    assert_eq!(f.depth(), 2);
    assert_eq!(f.sw() & FLAGS, PE);
    let mut f = Fpu::new(NEAREST);
    f.push(ONE).run(X87Form::Fsincos);
    assert_eq!((f.st(0), f.st(1)), (hex(COS_1), hex(SIN_1)));
    assert_eq!(f.sw() & FLAGS, PE | C1, "C1 is the cosine's");
    // Round up the tangent: one unit higher, C1 set.
    let mut f = Fpu::new(UP);
    f.push(ONE).run(X87Form::Fptan);
    assert_eq!(f.st(1), hex("c62d1df7e52259c7ff3f"));
    assert_eq!(f.sw() & FLAGS, PE | C1);
}

#[test]
fn fptan_of_a_nan_an_infinity_or_an_unsupported_operand_still_pushes_one() {
    const QNAN: &str = "01000000000000c0ff7f";
    const SNAN: &str = "0100000000000080ff7f";
    const INF: &str = "0000000000000080ff7f";
    const UNNORMAL: &str = "0000000000000040ff3f";
    // (operand, tangent, flags): the pushed value is 1.0 whatever the answer for the operand is.
    for (operand, tangent, flags) in [
        (QNAN, QNAN, 0),
        (SNAN, QNAN, IE),
        (INF, INDEFINITE, IE),
        (UNNORMAL, INDEFINITE, IE),
    ] {
        let mut f = Fpu::new(NEAREST);
        f.push(operand).run(X87Form::Fptan);
        assert_eq!(f.st(0), hex(ONE), "{operand}");
        assert_eq!(f.st(1), hex(tangent), "{operand}");
        assert_eq!(f.depth(), 2, "{operand}");
        assert_eq!(f.sw() & FLAGS, flags, "{operand}");
        // FSINCOS answers with the same value in both registers.
        let mut f = Fpu::new(NEAREST);
        f.push(operand).run(X87Form::Fsincos);
        assert_eq!(
            (f.st(0), f.st(1)),
            (hex(tangent), hex(tangent)),
            "{operand}"
        );
        assert_eq!(f.sw() & FLAGS, flags, "{operand}");
    }
}

#[test]
fn trigonometric_stack_faults_are_those_of_fxtract() {
    // Empty ST(0): indefinite in both slots, the push happens, IE and SF, C1 clear (underflow).
    for form in [X87Form::Fsincos, X87Form::Fptan] {
        let mut f = Fpu::new(NEAREST);
        f.run(form);
        assert_eq!(f.depth(), 2, "{form:?}");
        assert_eq!((f.st(0), f.st(1)), (hex(INDEFINITE), hex(INDEFINITE)));
        assert_eq!(f.sw() & FLAGS, IE | SF, "{form:?}");
    }
    // A full stack: the register below TOP is occupied, overflow (C1 set). The indefinite replaces
    // ST(0) and is pushed over the occupied register: TOP moves down, no register is empty, the
    // two registers hold the indefinite (tag special), the other six keep the values (valid).
    for form in [X87Form::Fptan, X87Form::Fsincos] {
        let mut f = Fpu::new(NEAREST);
        for _ in 0..8 {
            f.push(ONE);
        }
        assert_eq!((f.st.top(), f.st.tag_word), (0, 0x0000));
        f.run(form);
        assert_eq!(f.sw() & FLAGS, IE | SF | C1, "{form:?}");
        assert_eq!(f.st.top(), 7, "{form:?}");
        assert_eq!((f.st(0), f.st(1)), (hex(INDEFINITE), hex(INDEFINITE)));
        assert_eq!(
            f.st(2),
            hex(ONE),
            "{form:?}: the registers below are untouched"
        );
        assert_eq!(
            f.st.tag_word, 0x8002,
            "{form:?}: physical 0 and 7 are special"
        );
        assert_eq!(f.depth(), 8, "{form:?}");
    }
    // The empty case, in the same terms: TOP down by one, the indefinite twice.
    for form in [X87Form::Fptan, X87Form::Fsincos] {
        let mut f = Fpu::new(NEAREST);
        f.run(form);
        assert_eq!(f.st.top(), 7, "{form:?}");
        assert_eq!((f.st(0), f.st(1)), (hex(INDEFINITE), hex(INDEFINITE)));
        assert_eq!(f.st.tag_word, 0xbffe, "{form:?}");
    }
    // FSIN of an empty ST(0): the indefinite replaces it.
    let mut f = Fpu::new(NEAREST);
    f.run(X87Form::Fsin);
    assert_eq!(f.st(0), hex(INDEFINITE));
    assert_eq!(f.sw() & FLAGS, IE | SF);
    // The unmasked response is a stop.
    let mut f = Fpu::new(NEAREST & !1);
    assert!(f.try_run(X87Form::Fsin).is_err());
}

#[test]
fn an_unmasked_raised_exception_stops_and_a_masked_one_sets_its_flag() {
    // FSIN of an infinity: IE and the indefinite when masked, a stop when IM is unmasked.
    let inf = "0000000000000080ff7f";
    let mut f = Fpu::new(NEAREST);
    f.push(inf).run(X87Form::Fsin);
    assert_eq!(f.st(0), hex(INDEFINITE));
    assert_eq!(f.sw() & FLAGS, IE);
    let mut f = Fpu::new(NEAREST & !1);
    f.push(inf);
    assert!(f.try_run(X87Form::Fsin).is_err());
    // A denormal operand: DE, and PE with UE for the denormal result of the tiny reduction.
    let denormal = "01000000000000000000";
    let mut f = Fpu::new(NEAREST);
    f.push(denormal).run(X87Form::Fsin);
    assert_eq!(f.st(0), hex(denormal));
    assert_eq!(f.sw() & FLAGS, DE | UE | PE);
    let mut f = Fpu::new(NEAREST & !2);
    f.push(denormal);
    assert!(f.try_run(X87Form::Fsin).is_err(), "DM unmasked");
    // FYL2X of zero: divide by zero (ZE) and minus infinity, popped; ZM unmasked stops.
    let zero = "00000000000000000000";
    let mut f = Fpu::new(NEAREST);
    f.push(ONE).push(zero).run(X87Form::Fyl2x);
    assert_eq!(f.depth(), 1);
    assert_eq!(f.st(0), hex("0000000000000080ffff"));
    assert_eq!(f.sw() & FLAGS, ZE);
    let mut f = Fpu::new(NEAREST & !4);
    f.push(ONE).push(zero);
    assert!(f.try_run(X87Form::Fyl2x).is_err());
}

#[test]
fn the_undefined_domains_of_f2xm1_and_fyl2xp1_are_a_stop() {
    let mut f = Fpu::new(NEAREST);
    f.push(TWO);
    let stop = f.try_run(X87Form::F2xm1).unwrap_err();
    assert!(matches!(stop, X87Stop::Unsupported(_)));
    let mut f = Fpu::new(NEAREST);
    f.push(ONE).push(HALF); // x = 0.5 is beyond 1 - sqrt(2)/2
    assert!(f.try_run(X87Form::Fyl2xp1).is_err());
    // The stack is untouched by a stop (the caller reports it).
    assert_eq!(f.depth(), 2);
}

#[test]
fn f2xm1_keeps_c0_c2_c3_and_fyl2x_pops_with_the_exact_power_of_two_pe() {
    let mut f = Fpu::new(NEAREST);
    f.push(HALF);
    f.st.status_word |= 0x4500;
    f.run(X87Form::F2xm1);
    assert_eq!(f.st(0), hex("119279e7cfcc13d4fd3f"));
    assert_eq!(f.sw() & 0x4500, 0x4500, "C0, C2 and C3 stay");
    assert_eq!(f.sw() & PE, PE);
    // log2(8) * 1 = 3, exact, PE all the same [hw]; ST(1) = result, ST(0) popped.
    let mut f = Fpu::new(NEAREST);
    f.push(ONE).push(EIGHT).run(X87Form::Fyl2x);
    assert_eq!(f.depth(), 1);
    assert_eq!(f.st(0), hex("00000000000000c00040"));
    assert_eq!(f.sw() & FLAGS, PE);
    // Rounding control: log2(10) down and up.
    for (fcw, last, c1) in [
        (DOWN, "fe8a1bcd4b789ad40040", 0),
        (UP, "ff8a1bcd4b789ad40040", C1),
    ] {
        let mut f = Fpu::new(fcw);
        f.push(ONE).push(TEN).run(X87Form::Fyl2x);
        assert_eq!(f.st(0), hex(last));
        assert_eq!(f.sw() & FLAGS, PE | c1);
    }
    // FYL2XP1 at x = 0.25.
    let mut f = Fpu::new(NEAREST);
    f.push(ONE)
        .push("0000000000000080fd3f")
        .run(X87Form::Fyl2xp1);
    assert_eq!(f.st(0), hex("f257dc685ec2d3a4fd3f"));
}

#[test]
fn fpatan_takes_st1_over_st0_pops_and_signs_the_quadrant() {
    // atan2(1, 1) = pi/4 (ST(1) = y, ST(0) = x), rounding up here.
    let mut f = Fpu::new(NEAREST);
    f.push(ONE).push(ONE).run(X87Form::Fpatan);
    assert_eq!(f.depth(), 1);
    assert_eq!(f.st(0), hex(PI_4));
    assert_eq!(f.sw() & FLAGS, PE | C1);
    let mut f = Fpu::new(DOWN);
    f.push(ONE).push(ONE).run(X87Form::Fpatan);
    assert_eq!(f.st(0), hex("34c26821a2da0fc9fe3f"));
    assert_eq!(f.sw() & FLAGS, PE);
    // atan2(-1, 1) = -pi/4: x = ST(0) = 1, y = ST(1) = -1.
    let mut f = Fpu::new(NEAREST);
    f.push(MINUS_ONE).push(ONE).run(X87Form::Fpatan);
    assert_eq!(f.st(0), hex("35c26821a2da0fc9febf"));
    // An empty ST(1): the indefinite in ST(1), the pop still happens.
    let mut f = Fpu::new(NEAREST);
    f.push(ONE).run(X87Form::Fpatan);
    assert_eq!(f.depth(), 1);
    assert_eq!(f.st(0), hex(INDEFINITE));
    assert_eq!(f.sw() & FLAGS, IE | SF);
    assert_eq!(Ext80::from_bytes(f.st(0)).class(), Class::QuietNan);
}
