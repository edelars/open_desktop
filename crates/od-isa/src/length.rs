//! S7-32: the length of one instruction from its bytes alone, in 64-bit mode and in 32-bit code.
//!
//! The semantic decoder ([`crate::long_decode::decode`]) admits a growing set of forms and reports
//! no length for the forms it does not admit. Diagnostics that walk code (the decode coverage of a
//! PE image, `od-runner decode-coverage`) need to step over such a form, so this module computes the
//! length from the opcode tables of the Intel SDM (Vol. 2, Appendix A "Opcode Map", and Vol. 2 §2.1
//! "Instruction Format", §2.2.1 REX, §2.3 VEX, §2.7 EVEX) without deciding what the instruction does.
//! Both modes share the opcode tables; the mode changes only what the SDM makes mode-dependent.
//!
//! It is not an admission rule and not used by execution: an instruction the decoder admits is
//! measured by the decoder.
//!
//! 64-bit mode (IA-32e, CS.L = 1; [`long64_length`]): `0x40..=0x4F` are REX prefixes, `C4`/`C5` are
//! always VEX and `62` is always EVEX, the default address size is 64 bits and `67` selects 32-bit
//! addressing (same ModRM format). Near branches with a `z` displacement are always `rel32` (the
//! `66` prefix does not shorten them in 64-bit mode on Intel processors).
//!
//! 32-bit code with a 32-bit code segment (compatibility mode, or protected mode with CS.D = 1;
//! [`compat32_length`]): there is no REX (`40..=4F` are one-byte INC/DEC), the default operand and
//! address size is 32 bits, `66` selects 16-bit operands (`Iz`, `Jz` and `B8..=BF` shorten to 2
//! bytes) and `67` selects 16-bit addressing (a ModRM byte without SIB, `mod = 0 rm = 6` is
//! `disp16`, `mod = 2` takes `disp16`; `A0..=A3` carry a 2-byte offset). `9A`/`EA` are `ptr16:32`
//! (`ptr16:16` with `66`). `C4`/`C5`/`62` are LES/LDS/BOUND (a ModRM form) unless the next byte has
//! `mod = 3`, which is VEX/EVEX. The opcodes that exist only outside 64-bit mode (`06 07 0E 16 17 1E
//! 1F 27 2F 37 3F 60 61 62 82 9A C4 C5 CE D4 D5 D6 EA`) have their 32-bit forms (`D4`/`D5` take an
//! imm8, `82` is `80`).
//!
//! The tables follow the SDM. Two vendor extensions that the SDM does not list and that change a
//! length are not modelled: VIA PadLock (`0F A6 /r` and `0F A7 /r` with a ModRM byte of `C0` and
//! above, the `xstore`/`xcrypt` forms, are measured as the two opcode bytes only, where the SDM
//! has no such opcode) and AMD SSE4a (`66 0F 78 /r ib ib` and `F2 0F 78 /r ib ib` take two
//! immediates, where the SDM has the VMREAD form without one).

/// Why no length could be given.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LengthError {
    /// The bytes end before the instruction does.
    Truncated,
    /// More than 15 bytes, or more than 14 prefix bytes.
    TooLong,
}

/// The architectural maximum instruction length.
pub const MAX_INSTRUCTION_BYTES: usize = 15;

/// What follows the opcode byte.
#[derive(Clone, Copy)]
enum Tail {
    /// Nothing.
    None,
    /// A ModRM byte (with SIB and displacement as it encodes) and `imm` immediate bytes.
    ModRm { imm: Imm },
    /// Only an immediate.
    Imm(Imm),
}

#[derive(Clone, Copy)]
enum Imm {
    None,
    Byte,
    Word,
    /// 2 bytes with the `66` prefix, else 4 (`Iz`, `Jz`-free forms).
    Z,
    /// `B8..=BF`: 8 bytes with REX.W, else `Z`.
    V,
    /// `C8` (ENTER): imm16 then imm8.
    Enter,
    /// `A0..=A3`: an address-size offset (64-bit mode: 8 bytes, 4 with `67`; 32-bit code: 4 bytes,
    /// 2 with `67`).
    Moffs,
    /// `Jz`: a relative displacement. 64-bit mode: always 4 bytes; 32-bit code: 2 bytes with `66`,
    /// else 4.
    Rel32,
    /// `9A`/`EA` (32-bit code only): `ptr16:32`, or `ptr16:16` with `66`.
    FarPointer,
    /// `F6 /0../1`: imm8; `F7 /0../1`: `Z`. Resolved from ModRM.reg.
    Group3Byte,
    Group3Z,
    /// XOP map 0x0A: imm32.
    Dword,
}

/// Which instruction set the bytes are read as.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Mode {
    /// 64-bit mode (IA-32e, CS.L = 1).
    Long64,
    /// 32-bit code with a 32-bit code segment (CS.D = 1).
    Compat32,
}

/// The measured layout of one instruction.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Layout {
    /// The whole instruction, prefixes to the last immediate byte.
    pub length: usize,
    /// The offset of the ModRM byte, for forms that have one.
    pub modrm: Option<usize>,
}

/// The measured layout of an instruction in 64-bit mode.
pub type Long64Layout = Layout;

/// The measured layout of an instruction in 32-bit code (see [`compat32_layout`]).
pub type Compat32Layout = Layout;

/// The length of the 64-bit-mode instruction at the start of `bytes`.
pub fn long64_length(bytes: &[u8]) -> Result<usize, LengthError> {
    long64_layout(bytes).map(|layout| layout.length)
}

/// The length and the ModRM position of the 64-bit-mode instruction at the start of `bytes`.
pub fn long64_layout(bytes: &[u8]) -> Result<Long64Layout, LengthError> {
    layout(bytes, Mode::Long64)
}

/// The length of the instruction at the start of `bytes` in 32-bit code with a 32-bit code segment
/// (compatibility mode under IA-32e, or protected mode with CS.D = 1).
pub fn compat32_length(bytes: &[u8]) -> Result<usize, LengthError> {
    compat32_layout(bytes).map(|layout| layout.length)
}

/// The length and the ModRM position of the instruction at the start of `bytes` in 32-bit code with
/// a 32-bit code segment.
pub fn compat32_layout(bytes: &[u8]) -> Result<Compat32Layout, LengthError> {
    layout(bytes, Mode::Compat32)
}

/// Primary opcodes that have no 64-bit-mode form (SDM Vol. 2 Table A-2, "invalid in 64-bit mode"):
/// `PUSH/POP ES/CS/SS/DS`, `DAA/DAS/AAA/AAS`, `PUSHA/POPA`, `BOUND`, `82`, `CALLF`/`JMPF ptr16:32`,
/// `LES/LDS`, `INTO` and `AAM/AAD/SALC`. In 32-bit code they exist; the 64-bit decoder rejects them
/// (or reads `62`, `C4` and `C5` as EVEX/VEX).
pub const fn is_compat32_only_primary(byte: u8) -> bool {
    matches!(
        byte,
        0x06 | 0x07
            | 0x0e
            | 0x16
            | 0x17
            | 0x1e
            | 0x1f
            | 0x27
            | 0x2f
            | 0x37
            | 0x3f
            | 0x60
            | 0x61
            | 0x62
            | 0x82
            | 0x9a
            | 0xc4
            | 0xc5
            | 0xce
            | 0xd4
            | 0xd5
            | 0xd6
            | 0xea
    )
}

fn layout(bytes: &[u8], mode: Mode) -> Result<Layout, LengthError> {
    let byte = |index: usize| bytes.get(index).copied().ok_or(LengthError::Truncated);
    let mut at = 0;
    let mut operand_override = false;
    let mut address_override = false;
    let mut rex_w = false;
    // Legacy prefixes in any order; a REX byte counts only directly before the opcode.
    loop {
        let b = byte(at)?;
        match b {
            0xf0 | 0xf2 | 0xf3 | 0x2e | 0x36 | 0x3e | 0x26 | 0x64 | 0x65 => {}
            0x66 => operand_override = true,
            0x67 => address_override = true,
            0x40..=0x4f if mode == Mode::Long64 => {
                let next = byte(at + 1)?;
                rex_w = b & 8 != 0;
                if !(0x40..=0x4f).contains(&next) && !is_legacy_prefix(next) {
                    at += 1;
                    break;
                }
                // A REX byte followed by another prefix is ignored (SDM §2.2.1).
                rex_w = false;
            }
            _ => break,
        }
        at += 1;
        if at >= MAX_INSTRUCTION_BYTES {
            return Err(LengthError::TooLong);
        }
    }
    let opcode = byte(at)?;
    at += 1;
    let tail = match opcode {
        // VEX (C5: 2-byte, C4: 3-byte). In 32-bit code the same bytes are LDS/LES unless the next
        // byte has mod = 3 (SDM Vol. 2 §2.3.1).
        0xc5 | 0xc4 if mode == Mode::Long64 || byte(at)? >> 6 == 3 => {
            let (map, vex_bytes) = if opcode == 0xc5 {
                (1, 1)
            } else {
                (byte(at)? & 0x1f, 2)
            };
            at += vex_bytes;
            let op = byte(at)?;
            at += 1;
            vex_tail(map, op)
        }
        // EVEX; in 32-bit code BOUND unless the next byte has mod = 3 (SDM Vol. 2 §2.7).
        0x62 if mode == Mode::Long64 || byte(at)? >> 6 == 3 => {
            let map = byte(at)? & 0x07;
            at += 3;
            let op = byte(at)?;
            at += 1;
            vex_tail(map, op)
        }
        // XOP: 8F with map select >= 8; otherwise POP r/m (8F /0).
        0x8f if byte(at)? & 0x1f >= 8 => {
            let map = byte(at)? & 0x1f;
            at += 2;
            at += 1; // opcode
            Tail::ModRm {
                imm: match map {
                    8 => Imm::Byte,
                    0x0a => Imm::Dword,
                    _ => Imm::None,
                },
            }
        }
        0x0f => {
            let second = byte(at)?;
            at += 1;
            match second {
                0x38 => {
                    at += 1;
                    Tail::ModRm { imm: Imm::None }
                }
                0x3a => {
                    at += 1;
                    Tail::ModRm { imm: Imm::Byte }
                }
                // 3DNow!: ModRM, then the opcode suffix byte.
                0x0f => Tail::ModRm { imm: Imm::Byte },
                _ => escape0f_tail(second),
            }
        }
        _ => primary_tail(opcode, mode),
    };
    let (modrm_imm, imm) = match tail {
        Tail::None => (false, Imm::None),
        Tail::Imm(imm) => (false, imm),
        Tail::ModRm { imm } => (true, imm),
    };
    let mut reg = 0;
    let modrm_at = modrm_imm.then_some(at);
    if modrm_imm {
        let modrm = byte(at)?;
        at += 1;
        reg = (modrm >> 3) & 7;
        let mod_bits = modrm >> 6;
        let rm = modrm & 7;
        if mod_bits != 3 && mode == Mode::Compat32 && address_override {
            // 16-bit addressing (SDM Vol. 2 Table 2-1): no SIB; `mod = 0 rm = 6` is a bare disp16.
            at += match (mod_bits, rm) {
                (0, 6) | (2, _) => 2,
                (1, _) => 1,
                _ => 0,
            };
        } else if mod_bits != 3 {
            if rm == 4 {
                let sib = byte(at)?;
                at += 1;
                if mod_bits == 0 && sib & 7 == 5 {
                    at += 4;
                }
            } else if mod_bits == 0 && rm == 5 {
                at += 4;
            }
            at += match mod_bits {
                1 => 1,
                2 => 4,
                _ => 0,
            };
        }
    }
    // `66` selects a 16-bit `Iz` only without REX.W, which takes precedence (SDM Vol. 2 §2.2.1.2).
    let z = if operand_override && !rex_w { 2 } else { 4 };
    at += match imm {
        Imm::None => 0,
        Imm::Byte => 1,
        Imm::Word => 2,
        Imm::Z => z,
        Imm::V => {
            if rex_w {
                8
            } else {
                z
            }
        }
        Imm::Enter => 3,
        Imm::Moffs => match (mode, address_override) {
            (Mode::Long64, false) => 8,
            (Mode::Long64, true) | (Mode::Compat32, false) => 4,
            (Mode::Compat32, true) => 2,
        },
        Imm::Rel32 => match mode {
            Mode::Long64 => 4,
            Mode::Compat32 => z,
        },
        Imm::FarPointer => z + 2,
        Imm::Dword => 4,
        Imm::Group3Byte => usize::from(reg < 2),
        Imm::Group3Z => {
            if reg < 2 {
                z
            } else {
                0
            }
        }
    };
    if at > MAX_INSTRUCTION_BYTES {
        return Err(LengthError::TooLong);
    }
    if at > bytes.len() {
        return Err(LengthError::Truncated);
    }
    Ok(Layout {
        length: at,
        modrm: modrm_at,
    })
}

fn is_legacy_prefix(byte: u8) -> bool {
    matches!(
        byte,
        0xf0 | 0xf2 | 0xf3 | 0x2e | 0x36 | 0x3e | 0x26 | 0x64 | 0x65 | 0x66 | 0x67
    )
}

/// The primary opcode map (SDM Vol. 2 Table A-2). In 64-bit mode the opcodes invalid there
/// ([`is_compat32_only_primary`], except `C4`/`C5`/`62` which are VEX/EVEX) are measured as one
/// opcode byte; in 32-bit code they get their own forms.
fn primary_tail(opcode: u8, mode: Mode) -> Tail {
    if mode == Mode::Compat32 {
        match opcode {
            // BOUND, LES, LDS (the VEX/EVEX reading was excluded by the caller).
            0x62 | 0xc4 | 0xc5 => return Tail::ModRm { imm: Imm::None },
            // `82` is `80` (Group 1 with an imm8).
            0x82 => return Tail::ModRm { imm: Imm::Byte },
            0x9a | 0xea => return Tail::Imm(Imm::FarPointer),
            // AAM, AAD.
            0xd4 | 0xd5 => return Tail::Imm(Imm::Byte),
            _ => {}
        }
    }
    match opcode {
        0x00..=0x3f => match opcode & 7 {
            0..=3 => Tail::ModRm { imm: Imm::None },
            4 => Tail::Imm(Imm::Byte),
            5 => Tail::Imm(Imm::Z),
            _ => Tail::None,
        },
        0x63 => Tail::ModRm { imm: Imm::None },
        0x68 => Tail::Imm(Imm::Z),
        0x69 => Tail::ModRm { imm: Imm::Z },
        0x6a => Tail::Imm(Imm::Byte),
        0x6b => Tail::ModRm { imm: Imm::Byte },
        0x70..=0x7f => Tail::Imm(Imm::Byte),
        0x80 | 0x83 => Tail::ModRm { imm: Imm::Byte },
        0x81 => Tail::ModRm { imm: Imm::Z },
        0x84..=0x8f => Tail::ModRm { imm: Imm::None },
        0xa0..=0xa3 => Tail::Imm(Imm::Moffs),
        0xa8 => Tail::Imm(Imm::Byte),
        0xa9 => Tail::Imm(Imm::Z),
        0xb0..=0xb7 => Tail::Imm(Imm::Byte),
        0xb8..=0xbf => Tail::Imm(Imm::V),
        0xc0 | 0xc1 => Tail::ModRm { imm: Imm::Byte },
        0xc2 | 0xca => Tail::Imm(Imm::Word),
        0xc6 => Tail::ModRm { imm: Imm::Byte },
        // C7 /0 MOV r/m, Iz and C7 F8 XBEGIN rel32 (= Iz without 66) share the shape.
        0xc7 => Tail::ModRm { imm: Imm::Z },
        0xc8 => Tail::Imm(Imm::Enter),
        0xcd => Tail::Imm(Imm::Byte),
        0xd0..=0xd3 | 0xd8..=0xdf => Tail::ModRm { imm: Imm::None },
        0xe0..=0xe7 | 0xeb => Tail::Imm(Imm::Byte),
        0xe8 | 0xe9 => Tail::Imm(Imm::Rel32),
        0xf6 => Tail::ModRm {
            imm: Imm::Group3Byte,
        },
        0xf7 => Tail::ModRm { imm: Imm::Group3Z },
        0xfe | 0xff => Tail::ModRm { imm: Imm::None },
        _ => Tail::None,
    }
}

/// The two-byte map `0F xx` (SDM Vol. 2 Table A-3).
fn escape0f_tail(second: u8) -> Tail {
    match second {
        0x00..=0x03 | 0x0d => Tail::ModRm { imm: Imm::None },
        0x10..=0x1f | 0x20..=0x23 | 0x28..=0x2f => Tail::ModRm { imm: Imm::None },
        0x40..=0x6f => Tail::ModRm { imm: Imm::None },
        0x70..=0x73 => Tail::ModRm { imm: Imm::Byte },
        0x74..=0x76 | 0x78..=0x7f => Tail::ModRm { imm: Imm::None },
        0x80..=0x8f => Tail::Imm(Imm::Rel32),
        0x90..=0x9f => Tail::ModRm { imm: Imm::None },
        0xa3 | 0xa5 | 0xab | 0xad..=0xaf => Tail::ModRm { imm: Imm::None },
        0xa4 | 0xac => Tail::ModRm { imm: Imm::Byte },
        0xb0..=0xb9 | 0xbb..=0xbf => Tail::ModRm { imm: Imm::None },
        0xba => Tail::ModRm { imm: Imm::Byte },
        0xc0 | 0xc1 | 0xc3 | 0xc7 => Tail::ModRm { imm: Imm::None },
        0xc2 | 0xc4..=0xc6 => Tail::ModRm { imm: Imm::Byte },
        0xd0..=0xff => Tail::ModRm { imm: Imm::None },
        _ => Tail::None,
    }
}

/// VEX and EVEX: every opcode has a ModRM byte except `VZEROUPPER`/`VZEROALL` (map 1, `77`); map 3
/// and the map-1 forms that take an imm8 in the legacy encoding (`70..=73`, `C2`, `C4..=C6`) have one.
fn vex_tail(map: u8, opcode: u8) -> Tail {
    match (map, opcode) {
        (1, 0x77) => Tail::None,
        (3, _) => Tail::ModRm { imm: Imm::Byte },
        (1, 0x70..=0x73 | 0xc2 | 0xc4..=0xc6) => Tail::ModRm { imm: Imm::Byte },
        _ => Tail::ModRm { imm: Imm::None },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn len(bytes: &[u8]) -> usize {
        long64_length(bytes).unwrap()
    }

    #[test]
    fn plain_forms_and_their_operands() {
        assert_eq!(len(&[0x90]), 1);
        assert_eq!(len(&[0xc3]), 1);
        // mov rax, imm64; mov eax, imm32; mov ax, imm16.
        assert_eq!(len(&[0x48, 0xb8, 1, 2, 3, 4, 5, 6, 7, 8]), 10);
        assert_eq!(len(&[0xb8, 1, 2, 3, 4]), 5);
        assert_eq!(len(&[0x66, 0xb8, 1, 2]), 4);
        // add rax, imm32 (sign-extended): 48 05 id.
        assert_eq!(len(&[0x48, 0x05, 1, 2, 3, 4]), 6);
        // call rel32, jmp rel8, jz rel32.
        assert_eq!(len(&[0xe8, 0, 0, 0, 0]), 5);
        assert_eq!(len(&[0xeb, 0]), 2);
        assert_eq!(len(&[0x0f, 0x84, 0, 0, 0, 0]), 6);
        // enter 0x10, 0; ret 8.
        assert_eq!(len(&[0xc8, 0x10, 0, 0]), 4);
        assert_eq!(len(&[0xc2, 8, 0]), 3);
        // mov al, [moffs64]; with 67: moffs32.
        assert_eq!(len(&[0xa0, 0, 0, 0, 0, 0, 0, 0, 0]), 9);
        assert_eq!(len(&[0x67, 0xa0, 0, 0, 0, 0]), 6);
    }

    #[test]
    fn modrm_sib_and_displacements() {
        // mov rax, [rcx]; mov rax, [rcx+8]; mov rax, [rcx+0x1000].
        assert_eq!(len(&[0x48, 0x8b, 0x01]), 3);
        assert_eq!(len(&[0x48, 0x8b, 0x41, 0x08]), 4);
        assert_eq!(len(&[0x48, 0x8b, 0x81, 0, 0x10, 0, 0]), 7);
        // mov rax, [rip+disp32]; mov rax, [rsp]; mov rax, [disp32] (SIB, no base).
        assert_eq!(len(&[0x48, 0x8b, 0x05, 0, 0, 0, 0]), 7);
        assert_eq!(len(&[0x48, 0x8b, 0x04, 0x24]), 4);
        assert_eq!(len(&[0x48, 0x8b, 0x04, 0x25, 0, 0, 0, 0]), 8);
        // mov qword [rsp+8], imm32: 48 C7 44 24 08 id.
        assert_eq!(len(&[0x48, 0xc7, 0x44, 0x24, 0x08, 1, 2, 3, 4]), 9);
        // test byte [rcx], 1 (F6 /0 ib); not byte [rcx] (F6 /2).
        assert_eq!(len(&[0xf6, 0x01, 0x01]), 3);
        assert_eq!(len(&[0xf6, 0x11]), 2);
        // test eax-form F7 /0 id; with 66: iw; neg (F7 /3) has none.
        assert_eq!(len(&[0xf7, 0xc0, 1, 2, 3, 4]), 6);
        assert_eq!(len(&[0x66, 0xf7, 0xc0, 1, 2]), 5);
        assert_eq!(len(&[0xf7, 0xd8]), 2);
    }

    #[test]
    fn rex_w_takes_precedence_over_66_for_iz() {
        // 66 48 81 C0 id: add rax, imm32 (REX.W wins, SDM Vol. 2 §2.2.1.2); 66 48 05 id; 66 48 B8 io.
        assert_eq!(len(&[0x66, 0x48, 0x81, 0xc0, 1, 0, 0, 0]), 8);
        assert_eq!(len(&[0x66, 0x48, 0x05, 1, 0, 0, 0]), 7);
        assert_eq!(len(&[0x66, 0x48, 0xb8, 1, 2, 3, 4, 5, 6, 7, 8]), 11);
        // Without REX.W the 66 prefix keeps the 16-bit immediate.
        assert_eq!(len(&[0x66, 0x81, 0xc0, 1, 0]), 5);
    }

    #[test]
    fn escape_maps() {
        // sidt [rcx+0xa]: 0F 01 49 0A.
        assert_eq!(len(&[0x0f, 0x01, 0x49, 0x0a]), 4);
        // movups xmm0, [rip+disp32]: 0F 10 05 d32.
        assert_eq!(len(&[0x0f, 0x10, 0x05, 0xf7, 0x20, 0xfd, 0xff]), 7);
        // pshufd xmm0, xmm1, 0x1b: 66 0F 70 C1 1B.
        assert_eq!(len(&[0x66, 0x0f, 0x70, 0xc1, 0x1b]), 5);
        // pshufb xmm0, xmm1: 66 0F 38 00 C1; palignr: 66 0F 3A 0F C1 08.
        assert_eq!(len(&[0x66, 0x0f, 0x38, 0x00, 0xc1]), 5);
        assert_eq!(len(&[0x66, 0x0f, 0x3a, 0x0f, 0xc1, 0x08]), 6);
        // rdmsr, cpuid, bt eax, 3 (0F BA /4 ib).
        assert_eq!(len(&[0x0f, 0x32]), 2);
        assert_eq!(len(&[0x0f, 0xa2]), 2);
        assert_eq!(len(&[0x0f, 0xba, 0xe0, 0x03]), 4);
        // lock cmpxchg16b [rcx]: F0 48 0F C7 09.
        assert_eq!(len(&[0xf0, 0x48, 0x0f, 0xc7, 0x09]), 5);
    }

    #[test]
    fn vex_and_evex() {
        // vzeroupper: C5 F8 77.
        assert_eq!(len(&[0xc5, 0xf8, 0x77]), 3);
        // vmovdqu ymm0, [rcx]: C5 FE 6F 01.
        assert_eq!(len(&[0xc5, 0xfe, 0x6f, 0x01]), 4);
        // vpshufd ymm0, ymm1, 0x1b: C5 FD 70 C1 1B; vpalignr (map 3): C4 E3 7D 0F C1 08.
        assert_eq!(len(&[0xc5, 0xfd, 0x70, 0xc1, 0x1b]), 5);
        assert_eq!(len(&[0xc4, 0xe3, 0x7d, 0x0f, 0xc1, 0x08]), 6);
        // vmovdqu64 zmm0, [rcx+0x40] (disp8*N): 62 F1 FE 48 6F 41 01.
        assert_eq!(len(&[0x62, 0xf1, 0xfe, 0x48, 0x6f, 0x41, 0x01]), 7);
    }

    #[test]
    fn prefixes_and_limits() {
        // A REX byte not directly before the opcode is ignored: 48 66 B8 iw (operand size 16).
        assert_eq!(len(&[0x48, 0x66, 0xb8, 1, 2]), 5);
        // lock add [rax], eax with segment override.
        assert_eq!(len(&[0x65, 0xf0, 0x01, 0x00]), 4);
        assert_eq!(long64_length(&[0x48, 0x8b]), Err(LengthError::Truncated));
        assert_eq!(long64_length(&[0x66; 16]), Err(LengthError::TooLong));
    }

    fn len32(bytes: &[u8]) -> usize {
        compat32_length(bytes).unwrap()
    }

    #[test]
    fn compat32_has_no_rex_and_inc_dec_are_one_byte() {
        // 40..=4F are INC/DEC r32 (SDM Vol. 2 Table A-2); `66` makes them r16, still one opcode byte.
        for opcode in 0x40..=0x4f {
            assert_eq!(len32(&[opcode]), 1);
            assert_eq!(len32(&[0x66, opcode]), 2);
        }
        // 48 8B 01 is `dec eax; mov ...` here and `mov rax, [rcx]` in 64-bit mode.
        assert_eq!(len32(&[0x48, 0x8b, 0x01]), 1);
        assert_eq!(len(&[0x48, 0x8b, 0x01]), 3);
        // A REX-looking byte is not a prefix: `mov eax, imm32` after `inc eax` is a separate form.
        assert_eq!(len32(&[0x40, 0xb8, 1, 2, 3, 4]), 1);
        assert_eq!(len32(&[0x66, 0x48, 0xb8, 1, 2]), 2);
    }

    #[test]
    fn compat32_32_bit_addressing_matches_the_modrm_table() {
        // mov eax, [ecx]; [ecx+8]; [ecx+0x1000]; [disp32]; [esp]; [esp+8]; [disp32+index*4].
        assert_eq!(len32(&[0x8b, 0x01]), 2);
        assert_eq!(len32(&[0x8b, 0x41, 0x08]), 3);
        assert_eq!(len32(&[0x8b, 0x81, 0, 0x10, 0, 0]), 6);
        assert_eq!(len32(&[0x8b, 0x05, 0, 0, 0, 0]), 6);
        assert_eq!(len32(&[0x8b, 0x04, 0x24]), 3);
        assert_eq!(len32(&[0x8b, 0x44, 0x24, 0x08]), 4);
        assert_eq!(len32(&[0x8b, 0x04, 0x8d, 0, 0, 0, 0]), 7);
        // mov dword [ebp-4], imm32.
        assert_eq!(len32(&[0xc7, 0x45, 0xfc, 1, 2, 3, 4]), 7);
    }

    #[test]
    fn compat32_67_selects_16_bit_addressing_without_sib() {
        // mov eax, [bx+si]: mod 0, no displacement.
        assert_eq!(len32(&[0x67, 0x8b, 0x00]), 3);
        // mod 0 rm 6: a bare disp16 (not [bp]).
        assert_eq!(len32(&[0x67, 0x8b, 0x06, 0x34, 0x12]), 5);
        // mod 1: disp8; mod 2: disp16; mod 3: register, nothing.
        assert_eq!(len32(&[0x67, 0x8b, 0x40, 0x05]), 4);
        assert_eq!(len32(&[0x67, 0x8b, 0x80, 0x34, 0x12]), 5);
        assert_eq!(len32(&[0x67, 0x8b, 0xc0]), 3);
        // rm 4 is [si], not a SIB escape; rm 5 with mod 0 is [di], not disp32.
        assert_eq!(len32(&[0x67, 0x8b, 0x04]), 3);
        assert_eq!(len32(&[0x67, 0x8b, 0x05]), 3);
        // The immediate still follows: add word [bx+si+8], 0x1234 (66 67 81 /0 disp8 iw).
        assert_eq!(len32(&[0x66, 0x67, 0x81, 0x40, 0x08, 0x34, 0x12]), 7);
        // The 64-bit reading of the same bytes keeps the SIB byte and the disp32.
        assert_eq!(len(&[0x67, 0x8b, 0x04, 0x24]), 4);
        assert_eq!(len(&[0x67, 0x8b, 0x05, 0, 0, 0, 0]), 7);
        // Group 3 and the ModRM position under 16-bit addressing.
        assert_eq!(len32(&[0x67, 0xf7, 0x86, 0x34, 0x12, 1, 0, 0, 0]), 9);
        assert_eq!(
            compat32_layout(&[0x67, 0x8b, 0x06, 0x34, 0x12])
                .unwrap()
                .modrm,
            Some(2)
        );
    }

    #[test]
    fn compat32_iz_jz_and_moffs_follow_the_operand_and_address_size() {
        // Iz: add eax, imm32 / ax, imm16; add r/m32, imm32 / r/m16, imm16; push imm32 / imm16.
        assert_eq!(len32(&[0x05, 1, 2, 3, 4]), 5);
        assert_eq!(len32(&[0x66, 0x05, 1, 2]), 4);
        assert_eq!(len32(&[0x81, 0xc0, 1, 2, 3, 4]), 6);
        assert_eq!(len32(&[0x66, 0x81, 0xc0, 1, 2]), 5);
        assert_eq!(len32(&[0x68, 1, 2, 3, 4]), 5);
        assert_eq!(len32(&[0x66, 0x68, 1, 2]), 4);
        assert_eq!(len32(&[0x69, 0xc1, 1, 2, 3, 4]), 6);
        assert_eq!(len32(&[0x66, 0x69, 0xc1, 1, 2]), 5);
        assert_eq!(len32(&[0xa9, 1, 2, 3, 4]), 5);
        assert_eq!(len32(&[0xf7, 0xc0, 1, 2, 3, 4]), 6);
        assert_eq!(len32(&[0x66, 0xf7, 0xc0, 1, 2]), 5);
        assert_eq!(len32(&[0xf7, 0xd8]), 2);
        assert_eq!(len32(&[0xc7, 0x00, 1, 2, 3, 4]), 6);
        // B8..=BF: imm32, imm16 with 66, never imm64.
        for opcode in 0xb8..=0xbf {
            assert_eq!(len32(&[opcode, 1, 2, 3, 4]), 5);
            assert_eq!(len32(&[0x66, opcode, 1, 2]), 4);
        }
        // Jz: call/jmp rel32, rel16 with 66 (64-bit mode ignores the prefix); Jcc near likewise.
        assert_eq!(len32(&[0xe8, 0, 0, 0, 0]), 5);
        assert_eq!(len32(&[0x66, 0xe8, 0, 0]), 4);
        assert_eq!(len32(&[0xe9, 0, 0, 0, 0]), 5);
        assert_eq!(len32(&[0x66, 0xe9, 0, 0]), 4);
        assert_eq!(len(&[0x66, 0xe9, 0, 0, 0, 0]), 6);
        assert_eq!(len32(&[0x0f, 0x84, 0, 0, 0, 0]), 6);
        assert_eq!(len32(&[0x66, 0x0f, 0x84, 0, 0]), 5);
        assert_eq!(len32(&[0xeb, 0]), 2);
        // A0..=A3 moffs: 4 bytes, 2 with 67 (64-bit mode: 8 and 4).
        for opcode in 0xa0..=0xa3 {
            assert_eq!(len32(&[opcode, 1, 2, 3, 4]), 5);
            assert_eq!(len32(&[0x67, opcode, 1, 2]), 4);
            assert_eq!(len32(&[0x66, opcode, 1, 2, 3, 4]), 6);
        }
        // enter imm16, imm8.
        assert_eq!(len32(&[0xc8, 0x10, 0, 0]), 4);
    }

    #[test]
    fn compat32_far_pointers_are_ptr16_32() {
        // 9A/EA: offset32 then selector16; with 66 offset16.
        assert_eq!(len32(&[0x9a, 1, 2, 3, 4, 5, 6]), 7);
        assert_eq!(len32(&[0xea, 1, 2, 3, 4, 5, 6]), 7);
        assert_eq!(len32(&[0x66, 0x9a, 1, 2, 3, 4]), 6);
        assert_eq!(len32(&[0x66, 0xea, 1, 2, 3, 4]), 6);
        // 64-bit mode has no such form: one opcode byte.
        assert_eq!(len(&[0x9a]), 1);
        assert_eq!(len(&[0xea]), 1);
        // jmp far [mem] is a ModRM form either way (FF /5).
        assert_eq!(len32(&[0xff, 0x28]), 2);
    }

    #[test]
    fn compat32_c4_c5_62_are_les_lds_bound_unless_mod_is_3() {
        // les eax, [eax]; lds eax, [eax+8]; bound eax, [eax]; with disp32 and SIB.
        assert_eq!(len32(&[0xc4, 0x00]), 2);
        assert_eq!(len32(&[0xc5, 0x40, 0x08]), 3);
        assert_eq!(len32(&[0x62, 0x00]), 2);
        assert_eq!(len32(&[0x62, 0x84, 0x24, 1, 2, 3, 4]), 7);
        assert_eq!(len32(&[0xc4, 0x05, 1, 2, 3, 4]), 6);
        // mod = 3 is VEX/EVEX: vzeroupper, vmovdqu, vpalignr (3-byte), vmovdqu64.
        assert_eq!(len32(&[0xc5, 0xf8, 0x77]), 3);
        assert_eq!(len32(&[0xc5, 0xfe, 0x6f, 0x01]), 4);
        assert_eq!(len32(&[0xc4, 0xe3, 0x7d, 0x0f, 0xc1, 0x08]), 6);
        assert_eq!(len32(&[0x62, 0xf1, 0xfe, 0x48, 0x6f, 0x41, 0x01]), 7);
        // The same bytes are always VEX/EVEX in 64-bit mode.
        assert_eq!(len(&[0xc5, 0x40, 0x6f, 0x01]), 4);
        // The deciding byte is needed.
        assert_eq!(compat32_length(&[0xc4]), Err(LengthError::Truncated));
        assert_eq!(compat32_length(&[0x62]), Err(LengthError::Truncated));
        assert_eq!(
            compat32_length(&[0xc4, 0xe3, 0x7d]),
            Err(LengthError::Truncated)
        );
    }

    #[test]
    fn compat32_keeps_the_opcodes_that_do_not_exist_in_64_bit_mode() {
        // One-byte: push/pop segment, decimal adjust, pushad/popad, into, salc.
        for opcode in [
            0x06, 0x07, 0x0e, 0x16, 0x17, 0x1e, 0x1f, 0x27, 0x2f, 0x37, 0x3f, 0x60, 0x61, 0xce,
            0xd6,
        ] {
            assert_eq!(len32(&[opcode]), 1, "{opcode:#x}");
        }
        // aam/aad take an imm8 (64-bit mode: one byte).
        assert_eq!(len32(&[0xd4, 0x0a]), 2);
        assert_eq!(len32(&[0xd5, 0x0a]), 2);
        assert_eq!(len(&[0xd4, 0x0a]), 1);
        // 82 is 80: Group 1 r/m8, imm8.
        assert_eq!(len32(&[0x82, 0xc0, 1]), 3);
        assert_eq!(len32(&[0x82, 0x41, 4, 1]), 4);
        assert_eq!(len(&[0x82, 0xc0, 1]), 1);
        // The predicate lists the opcodes that exist only outside 64-bit mode (or are read as
        // VEX/EVEX there); the length also differs for `40..=4F` and for `67`, which the predicate
        // does not list.
        assert!(is_compat32_only_primary(0x06) && is_compat32_only_primary(0xea));
        assert!(!is_compat32_only_primary(0x90) && !is_compat32_only_primary(0x63));
    }

    #[test]
    fn compat32_shares_the_tables_of_the_forms_that_do_not_depend_on_the_mode() {
        let shared: &[&[u8]] = &[
            &[0x90],
            &[0xc3],
            &[0xc2, 8, 0],
            &[0x8b, 0x41, 0x08],
            &[0x0f, 0x01, 0x49, 0x0a],
            &[0x0f, 0x10, 0x05, 0xf7, 0x20, 0xfd, 0xff],
            &[0x66, 0x0f, 0x70, 0xc1, 0x1b],
            &[0x66, 0x0f, 0x38, 0x00, 0xc1],
            &[0x66, 0x0f, 0x3a, 0x0f, 0xc1, 0x08],
            &[0x0f, 0xba, 0xe0, 0x03],
            &[0x0f, 0xa2],
            &[0xf0, 0x0f, 0xc7, 0x09],
            &[0x6a, 0x01],
            &[0x83, 0xc0, 0x01],
            &[0xcd, 0x2e],
            &[0xd9, 0x05, 1, 2, 3, 4],
            &[0xf3, 0xa5],
            &[0x8f, 0x00],
        ];
        for bytes in shared {
            assert_eq!(compat32_length(bytes), long64_length(bytes), "{bytes:02x?}");
        }
        // 0F 0F (3DNow!) and 0F 38/3A keep their shape.
        assert_eq!(len32(&[0x0f, 0x0f, 0xc1, 0x9e]), 4);
    }

    #[test]
    fn compat32_limits_truncation_and_the_15_byte_maximum() {
        assert_eq!(compat32_length(&[]), Err(LengthError::Truncated));
        assert_eq!(compat32_length(&[0x8b]), Err(LengthError::Truncated));
        assert_eq!(compat32_length(&[0x67, 0x8b]), Err(LengthError::Truncated));
        assert_eq!(
            compat32_length(&[0x67, 0x8b, 0x06, 0x34]),
            Err(LengthError::Truncated)
        );
        assert_eq!(
            compat32_length(&[0x9a, 1, 2, 3, 4, 5]),
            Err(LengthError::Truncated)
        );
        assert_eq!(
            compat32_length(&[0xe8, 0, 0, 0]),
            Err(LengthError::Truncated)
        );
        assert_eq!(
            compat32_length(&[0x66, 0xe8, 0]),
            Err(LengthError::Truncated)
        );
        assert_eq!(compat32_length(&[0x0f]), Err(LengthError::Truncated));
        // Five segment prefixes plus mov dword [disp32], imm32 (10 bytes) is exactly 15.
        let mut fifteen = vec![0x2e; 5];
        fifteen.extend_from_slice(&[0xc7, 0x05, 1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(len32(&fifteen), 15);
        let mut sixteen = vec![0x2e; 6];
        sixteen.extend_from_slice(&[0xc7, 0x05, 1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(compat32_length(&sixteen), Err(LengthError::TooLong));
        // Fifteen prefix bytes, and 14 prefixes plus a two-byte form, are too long.
        assert_eq!(compat32_length(&[0x66; 16]), Err(LengthError::TooLong));
        let mut long_ud = vec![0x66; 14];
        long_ud.extend_from_slice(&[0x0f, 0x0b]);
        assert_eq!(compat32_length(&long_ud), Err(LengthError::TooLong));
        let mut fits = vec![0x66; 13];
        fits.extend_from_slice(&[0x0f, 0x0b]);
        assert_eq!(len32(&fits), 15);
    }

    #[test]
    fn layout_names_the_modrm_byte() {
        let layout = |bytes: &[u8]| long64_layout(bytes).unwrap();
        assert_eq!(layout(&[0x48, 0x8b, 0x41, 0x08]).modrm, Some(2));
        assert_eq!(layout(&[0x0f, 0x01, 0x49, 0x0a]).modrm, Some(2));
        assert_eq!(layout(&[0x66, 0x0f, 0x3a, 0x0f, 0xc1, 0x08]).modrm, Some(4));
        assert_eq!(layout(&[0xe8, 0, 0, 0, 0]).modrm, None);
        assert_eq!(layout(&[0x0f, 0xa2]).modrm, None);
    }
}
