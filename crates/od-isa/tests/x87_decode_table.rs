//! Phase 2b review: an independent table of the x87 opcode map (Intel SDM Vol. 2: the `D8`..`DF` escapes, one
//! row per (opcode, ModRM)) against the decoder, in 64-bit and in 32-bit compatibility mode: the form, the
//! operand and the length of the instruction. The table is written from the manual, not from the decoder's own
//! tables, so an error of the decoder (a swapped reversed subtract, a wrong `/r`, a missing alias) shows here and
//! not only in a comparison of the decoder with itself. The undocumented aliases that real code uses are listed
//! with their rows (`D9 D8+i`, `DC D0+i`, `DD C8+i`, `DE D0+i`, `DF C0+i`, `DF C8+i`, `DF D0+i`); every other
//! undefined encoding is refused.

use od_isa::long_decode::{self, DecodeError, Operation, X87ImageKind, x87_form_of, x87_image_of};
use od_isa::memory::{
    AccessContext, AccessOrigin, GuestMemory, InstructionMode, MemoryError, PrivilegeLevel,
};
use od_isa::x87_core::Constant;
use od_isa::x87_exec::{
    X87ArithOp, X87ArithOperand, X87CompareOperand, X87FloatSize, X87Form, X87IntSize,
};

const CODE: u64 = 0x1000;

struct Code(Vec<u8>);

impl GuestMemory for Code {
    fn fetch(&mut self, address: u64, _: AccessContext) -> Result<u8, MemoryError> {
        Ok(*self.0.get((address - CODE) as usize).unwrap_or(&0x90))
    }
    fn read(&mut self, _: u64, _: AccessContext, out: &mut [u8]) -> Result<(), MemoryError> {
        out.fill(0);
        Ok(())
    }
    fn write(&mut self, _: u64, _: AccessContext, _: &[u8]) -> Result<(), MemoryError> {
        Ok(())
    }
    fn mfence(&mut self, _: AccessContext) -> Result<(), MemoryError> {
        Ok(())
    }
}

#[derive(Debug, PartialEq, Clone)]
enum Expected {
    Form(X87Form),
    Image(X87ImageKind),
    Transcendental(&'static str),
    /// FCMOVcc: the condition (0 B, 1 E, 2 BE, 3 U, 4 NB, 5 NE, 6 NBE, 7 NU) and the register.
    Fcmov(u8, u8),
    Refused,
}

fn expected(op: u8, modrm: u8) -> Expected {
    use X87ArithOp::*;
    use X87ArithOperand::*;
    let reg = (modrm >> 3) & 7;
    let i = modrm & 7;
    let f = Expected::Form;
    if modrm < 0xc0 {
        let ar = [Add, Mul, Add, Add, Sub, SubR, Div, DivR][reg as usize];
        return match (op, reg) {
            (0xd8, 2 | 3) => f(X87Form::Compare {
                operand: X87CompareOperand::MemF32,
                unordered: false,
                pops: reg - 2,
            }),
            (0xdc, 2 | 3) => f(X87Form::Compare {
                operand: X87CompareOperand::MemF64,
                unordered: false,
                pops: reg - 2,
            }),
            (0xda, 2 | 3) => f(X87Form::Compare {
                operand: X87CompareOperand::MemI32,
                unordered: false,
                pops: reg - 2,
            }),
            (0xde, 2 | 3) => f(X87Form::Compare {
                operand: X87CompareOperand::MemI16,
                unordered: false,
                pops: reg - 2,
            }),
            (0xd8, _) => f(X87Form::Arith {
                op: ar,
                operand: MemF32,
            }),
            (0xdc, _) => f(X87Form::Arith {
                op: ar,
                operand: MemF64,
            }),
            (0xda, _) => f(X87Form::Arith {
                op: ar,
                operand: MemI32,
            }),
            (0xde, _) => f(X87Form::Arith {
                op: ar,
                operand: MemI16,
            }),
            (0xd9, 0) => f(X87Form::FldMem(X87FloatSize::F32)),
            (0xd9, 2) => f(X87Form::FstMem {
                size: X87FloatSize::F32,
                pop: false,
            }),
            (0xd9, 3) => f(X87Form::FstMem {
                size: X87FloatSize::F32,
                pop: true,
            }),
            (0xd9, 4) => Expected::Image(X87ImageKind::Fldenv),
            (0xd9, 5) => f(X87Form::Fldcw),
            (0xd9, 6) => Expected::Image(X87ImageKind::Fnstenv),
            (0xd9, 7) => f(X87Form::Fnstcw),
            (0xdb, 0) => f(X87Form::Fild(X87IntSize::I32)),
            (0xdb, 1) => f(X87Form::Fisttp(X87IntSize::I32)),
            (0xdb, 2) => f(X87Form::Fist {
                size: X87IntSize::I32,
                pop: false,
            }),
            (0xdb, 3) => f(X87Form::Fist {
                size: X87IntSize::I32,
                pop: true,
            }),
            (0xdb, 5) => f(X87Form::FldMem(X87FloatSize::F80)),
            (0xdb, 7) => f(X87Form::FstMem {
                size: X87FloatSize::F80,
                pop: true,
            }),
            (0xdd, 0) => f(X87Form::FldMem(X87FloatSize::F64)),
            (0xdd, 1) => f(X87Form::Fisttp(X87IntSize::I64)),
            (0xdd, 2) => f(X87Form::FstMem {
                size: X87FloatSize::F64,
                pop: false,
            }),
            (0xdd, 3) => f(X87Form::FstMem {
                size: X87FloatSize::F64,
                pop: true,
            }),
            (0xdd, 4) => Expected::Image(X87ImageKind::Frstor),
            (0xdd, 6) => Expected::Image(X87ImageKind::Fnsave),
            (0xdd, 7) => f(X87Form::FnstswMem),
            (0xdf, 0) => f(X87Form::Fild(X87IntSize::I16)),
            (0xdf, 1) => f(X87Form::Fisttp(X87IntSize::I16)),
            (0xdf, 2) => f(X87Form::Fist {
                size: X87IntSize::I16,
                pop: false,
            }),
            (0xdf, 3) => f(X87Form::Fist {
                size: X87IntSize::I16,
                pop: true,
            }),
            (0xdf, 4) => Expected::Image(X87ImageKind::Fbld),
            (0xdf, 5) => f(X87Form::Fild(X87IntSize::I64)),
            (0xdf, 6) => Expected::Image(X87ImageKind::Fbstp),
            (0xdf, 7) => f(X87Form::Fist {
                size: X87IntSize::I64,
                pop: true,
            }),
            _ => Expected::Refused,
        };
    }
    let cmp = |idx, un, pops| {
        f(X87Form::Compare {
            operand: X87CompareOperand::Sti(idx),
            unordered: un,
            pops,
        })
    };
    // Intel: DC E0+i FSUBR ST(i),ST0 ; DC E8+i FSUB ST(i),ST0 ; DC F0+i FDIVR ; DC F8+i FDIV
    let sti = [Add, Mul, Add, Add, SubR, Sub, DivR, Div][reg as usize];
    let st0 = [Add, Mul, Add, Add, Sub, SubR, Div, DivR][reg as usize];
    match (op, reg) {
        (0xd8, 2) => cmp(i, false, 0),
        (0xd8, 3) => cmp(i, false, 1),
        (0xd8, _) => f(X87Form::Arith {
            op: st0,
            operand: St0Sti(i),
        }),
        (0xd9, 0) => f(X87Form::FldSt(i)),
        (0xd9, 1) => f(X87Form::Fxch(i)),
        (0xd9, 2) => {
            if i == 0 {
                f(X87Form::Fnop)
            } else {
                Expected::Refused
            }
        }
        (0xd9, 3) => f(X87Form::FstSt {
            index: i,
            pop: true,
        }),
        _ if op == 0xd9 => match modrm {
            0xe0 => f(X87Form::Fchs),
            0xe1 => f(X87Form::Fabs),
            0xe4 => f(X87Form::Ftst),
            0xe5 => f(X87Form::Fxam),
            0xe8 => f(X87Form::Const(Constant::One)),
            0xe9 => f(X87Form::Const(Constant::Log2Ten)),
            0xea => f(X87Form::Const(Constant::Log2E)),
            0xeb => f(X87Form::Const(Constant::Pi)),
            0xec => f(X87Form::Const(Constant::Log10Two)),
            0xed => f(X87Form::Const(Constant::LnTwo)),
            0xee => f(X87Form::Const(Constant::Zero)),
            0xf0 => Expected::Transcendental("f2xm1"),
            0xf1 => Expected::Transcendental("fyl2x"),
            0xf2 => Expected::Transcendental("fptan"),
            0xf3 => Expected::Transcendental("fpatan"),
            0xf4 => f(X87Form::Fxtract),
            0xf5 => f(X87Form::Fprem1),
            0xf6 => f(X87Form::Fdecstp),
            0xf7 => f(X87Form::Fincstp),
            0xf8 => f(X87Form::Fprem),
            0xf9 => Expected::Transcendental("fyl2xp1"),
            0xfa => f(X87Form::Fsqrt),
            0xfb => Expected::Transcendental("fsincos"),
            0xfc => f(X87Form::Frndint),
            0xfd => f(X87Form::Fscale),
            0xfe => Expected::Transcendental("fsin"),
            0xff => Expected::Transcendental("fcos"),
            _ => Expected::Refused,
        },
        // FCMOV: (cc id, index). DA: 0 B,1 E,2 BE,3 U ; DB: 4 NB,5 NE,6 NBE,7 NU
        (0xda, 0..=3) => Expected::Fcmov(reg, i),
        (0xda, 5) if i == 1 => cmp(1, true, 2),
        (0xdb, 0..=3) => Expected::Fcmov(reg + 4, i),
        (0xdb, 4) => match i {
            0 | 1 | 4 => f(X87Form::Fnop387),
            2 => f(X87Form::Fnclex),
            3 => f(X87Form::Fninit),
            _ => Expected::Refused,
        },
        (0xdb, 5) => f(X87Form::Fcomi {
            index: i,
            unordered: true,
            pop: false,
        }),
        (0xdb, 6) => f(X87Form::Fcomi {
            index: i,
            unordered: false,
            pop: false,
        }),
        (0xdc, 2) => cmp(i, false, 0),
        (0xdc, 3) => cmp(i, false, 1),
        (0xdc, _) => f(X87Form::Arith {
            op: sti,
            operand: StiSt0 {
                index: i,
                pop: false,
            },
        }),
        (0xdd, 0) => f(X87Form::Ffree(i)),
        (0xdd, 1) => f(X87Form::Fxch(i)),
        (0xdd, 2) => f(X87Form::FstSt {
            index: i,
            pop: false,
        }),
        (0xdd, 3) => f(X87Form::FstSt {
            index: i,
            pop: true,
        }),
        (0xdd, 4) => cmp(i, true, 0),
        (0xdd, 5) => cmp(i, true, 1),
        (0xde, 2) => cmp(i, false, 1),
        (0xde, 3) => {
            if i == 1 {
                cmp(1, false, 2)
            } else {
                Expected::Refused
            }
        }
        (0xde, _) => f(X87Form::Arith {
            op: sti,
            operand: StiSt0 {
                index: i,
                pop: true,
            },
        }),
        (0xdf, 0) => f(X87Form::Ffreep(i)),
        (0xdf, 1) => f(X87Form::Fxch(i)),
        (0xdf, 2 | 3) => f(X87Form::FstSt {
            index: i,
            pop: true,
        }),
        (0xdf, 4) => {
            if i == 0 {
                f(X87Form::FnstswAx)
            } else {
                Expected::Refused
            }
        }
        (0xdf, 5) => f(X87Form::Fcomi {
            index: i,
            unordered: true,
            pop: true,
        }),
        (0xdf, 6) => f(X87Form::Fcomi {
            index: i,
            unordered: false,
            pop: true,
        }),
        _ => Expected::Refused,
    }
}

fn actual(op: &Operation, mode: InstructionMode) -> Expected {
    // FCMOV: probe the condition table using four flag combos.
    if let Some((X87Form::Fcmov { index, .. }, _)) = x87_form_of(op, mode, 0) {
        let mut sig = 0u8;
        for (k, fl) in [0u64, 1, 0x40, 4].iter().enumerate() {
            if let Some((X87Form::Fcmov { condition, .. }, _)) = x87_form_of(op, mode, *fl) {
                if condition {
                    sig |= 1 << k;
                }
            }
        }
        // signature -> cc id: B: CF ->{1}=0b0010 ; E: ZF ->0b0100; BE: CF|ZF -> 0b0110; U: PF -> 0b1000
        let cc = match sig {
            0b0010 => 0,
            0b0100 => 1,
            0b0110 => 2,
            0b1000 => 3,
            0b1101 => 4,
            0b1011 => 5,
            0b1001 => 6,
            0b0111 => 7,
            _ => 99,
        };
        return Expected::Fcmov(cc, index);
    }
    if let Some((form, _)) = x87_form_of(op, mode, 0) {
        return Expected::Form(form);
    }
    if let Some((k, _)) = x87_image_of(op, mode) {
        return Expected::Image(k);
    }
    match op {
        Operation::F2xm1 => Expected::Transcendental("f2xm1"),
        Operation::Fyl2x => Expected::Transcendental("fyl2x"),
        Operation::Fptan => Expected::Transcendental("fptan"),
        Operation::Fpatan => Expected::Transcendental("fpatan"),
        Operation::Fyl2xp1 => Expected::Transcendental("fyl2xp1"),
        Operation::Fsincos => Expected::Transcendental("fsincos"),
        Operation::Fsin => Expected::Transcendental("fsin"),
        Operation::Fcos => Expected::Transcendental("fcos"),
        _ => Expected::Transcendental("unmapped"),
    }
}

fn ctx(mode: InstructionMode) -> AccessContext {
    AccessContext {
        mode,
        privilege: PrivilegeLevel::Ring3,
        origin: AccessOrigin::Explicit,
    }
}

fn decode(bytes: &[u8], mode: InstructionMode) -> Result<long_decode::Instruction, DecodeError> {
    long_decode::decode(&mut Code(bytes.to_vec()), CODE, ctx(mode))
}

#[test]
fn the_decoder_agrees_with_the_independent_opcode_table_in_both_modes() {
    let mut mismatches = Vec::new();
    let mut total = 0;
    let mut decoded = 0;
    for mode in [InstructionMode::Long64, InstructionMode::Compatibility32] {
        for opcode in 0xd8u8..=0xdf {
            for modrm in 0u8..=255 {
                // The bytes after the ModRM are zero: a displacement or SIB of zero.
                let bytes = vec![opcode, modrm, 0, 0, 0, 0, 0, 0];
                let expected = expected(opcode, modrm);
                let result = decode(&bytes, mode);
                let found = match &result {
                    Ok(instruction) => actual(&instruction.operation, mode),
                    Err(_) => Expected::Refused,
                };
                total += 1;
                if found != expected {
                    mismatches.push(format!(
                        "{mode:?} {opcode:02x} {modrm:02x}: expected {expected:?}, found {found:?}"
                    ));
                } else if let Ok(instruction) = &result {
                    decoded += 1;
                    let (mod_bits, rm) = (modrm >> 6, modrm & 7);
                    let mut length = 2u8;
                    if mod_bits != 3 {
                        if rm == 4 {
                            length += 1;
                        }
                        length += match mod_bits {
                            1 => 1,
                            2 => 4,
                            _ if rm == 5 => 4,
                            _ => 0,
                        };
                    }
                    if instruction.length != length {
                        mismatches.push(format!(
                            "{mode:?} {opcode:02x} {modrm:02x}: length {} expected {length}",
                            instruction.length
                        ));
                    }
                }
            }
        }
    }
    assert_eq!(total, 2 * 8 * 256);
    assert!(decoded > 1000, "only {decoded} encodings decoded");
    assert!(
        mismatches.is_empty(),
        "{} mismatches:\n{}",
        mismatches.len(),
        mismatches.join("\n")
    );
}
