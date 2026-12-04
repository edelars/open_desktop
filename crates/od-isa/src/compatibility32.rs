//! A bounded CPL3 compatibility-mode instruction step. No Long64 decode or fallback.
//!
//! This slice supports selected integer moves, stack operations, near calls, INC/DEC and NOP.
//! Instruction bytes are fetched through the caller's IA-32e GuestMemory with CPL3 permissions;
//! the caller owns EFER and page-fault delivery.
use crate::execute::{alignment_check, arithmetic_result, logic_result};
use crate::long_decode::{ArithmeticKind, ConditionCode, FlagEffects, LogicKind};
use crate::memory::{
    AccessContext, AccessOrigin, ArchitecturalFault, GuestMemory, InstructionMode, MemoryError,
    PrivilegeLevel,
};
use crate::state::{CpuActivity, LongModeState, OperandSize};

const EFER_LMA: u64 = 1 << 10;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Step {
    Retired,
    Unsupported { opcode: u8 },
    InvalidState,
}

/// Small shared register-only decode for the interpreter and experimental native planner.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CompatInstruction {
    IncDec { register: u8, decrement: bool },
    MovReg { dest: u8, source: u8 },
    MovImm { dest: u8, value: u32 },
    XorReg { dest: u8, source: u8 },
    SubImm { dest: u8, value: u32 },
    Nop,
}

impl CompatInstruction {
    pub const fn length(self) -> u8 {
        match self {
            Self::IncDec { .. } | Self::Nop => 1,
            Self::MovReg { .. } | Self::XorReg { .. } => 2,
            Self::SubImm { .. } => 3,
            Self::MovImm { .. } => 5,
        }
    }
}

/// Decode only the bounded register subset. An unrecognized form remains for the general step.
pub fn decode_register(
    opcode: u8,
    mut fetch: impl FnMut(u32) -> Result<u8, MemoryError>,
) -> Result<Option<CompatInstruction>, MemoryError> {
    Ok(match opcode {
        0x40..=0x4f => Some(CompatInstruction::IncDec {
            register: opcode & 7,
            decrement: opcode & 8 != 0,
        }),
        0x90 => Some(CompatInstruction::Nop),
        0xb8..=0xbf => {
            let mut bytes = [0; 4];
            for (index, byte) in bytes.iter_mut().enumerate() {
                *byte = fetch(index as u32 + 1)?;
            }
            Some(CompatInstruction::MovImm {
                dest: opcode & 7,
                value: u32::from_le_bytes(bytes),
            })
        }
        0x8b => {
            let modrm = fetch(1)?;
            (modrm >> 6 == 3).then_some(CompatInstruction::MovReg {
                dest: (modrm >> 3) & 7,
                source: modrm & 7,
            })
        }
        0x33 => {
            let modrm = fetch(1)?;
            (modrm >> 6 == 3).then_some(CompatInstruction::XorReg {
                dest: (modrm >> 3) & 7,
                source: modrm & 7,
            })
        }
        0x83 => {
            let modrm = fetch(1)?;
            if modrm >> 6 == 3 && (modrm >> 3) & 7 == 5 {
                Some(CompatInstruction::SubImm {
                    dest: modrm & 7,
                    value: fetch(2)? as i8 as i32 as u32,
                })
            } else {
                None
            }
        }
        _ => None,
    })
}

/// Execute at most one instruction. Architectural fetch faults and backend errors are returned
/// unchanged; a fetch or decode failure leaves all CPU state intact. Only a modeled CPL3 32-bit
/// code segment in active IA-32e mode is admitted; this does not deliver IRQs or exceptions.
pub fn step<M: GuestMemory>(
    state: &mut LongModeState,
    memory: &mut M,
    efer: u64,
    context: AccessContext,
) -> Result<Step, MemoryError> {
    step_with_effects(state, memory, efer, context).map(|(result, _)| result)
}

/// As [`step`], also returning the flags newly defined by a retired instruction.
pub fn admitted(state: &LongModeState, efer: u64, context: AccessContext) -> bool {
    let Some(cs) = state.cs_cache else {
        return false;
    };
    context.mode == InstructionMode::Compatibility32
        && context.privilege == PrivilegeLevel::Ring3
        && context.origin == AccessOrigin::Explicit
        && efer & EFER_LMA != 0
        && state.cs_selector.is_some_and(|selector| selector & 3 == 3)
        && cs.flags & 6 == 4
        && cs.access & 0xf8 == 0xf8
        && matches!(state.activity, None | Some(CpuActivity::Running))
        && state.rip <= u64::from(u32::MAX)
        && cs.base <= u64::from(u32::MAX)
}

/// Execute one step and report architectural flag-definedness changes.
pub fn step_with_effects<M: GuestMemory>(
    state: &mut LongModeState,
    memory: &mut M,
    efer: u64,
    context: AccessContext,
) -> Result<(Step, FlagEffects), MemoryError> {
    if !admitted(state, efer, context) {
        return Ok((Step::InvalidState, FlagEffects::default()));
    }
    let cs = state.cs_cache.expect("admitted CS");
    let eip = state.rip as u32;
    let fetch = |memory: &mut M, displacement: u32| -> Result<u8, MemoryError> {
        let offset = eip.checked_add(displacement).ok_or_else(gp)?;
        if offset > cs.limit {
            return Err(gp());
        }
        let linear = (cs.base as u32).wrapping_add(offset);
        memory.fetch(u64::from(linear), context)
    };
    let opcode = fetch(memory, 0)?;
    let mut effects = FlagEffects::default();
    let mut cached_modrm = None;
    let decoded = decode_register(opcode, |index| {
        let byte = fetch(memory, index)?;
        if matches!(opcode, 0x8b | 0x83 | 0x33) && index == 1 {
            cached_modrm = Some(byte);
        }
        Ok(byte)
    })?;
    if let Some(instruction) = decoded {
        match instruction {
            CompatInstruction::IncDec {
                register,
                decrement,
            } => {
                let index = usize::from(register);
                let kind = if decrement {
                    ArithmeticKind::Dec
                } else {
                    ArithmeticKind::Inc
                };
                let old = state.gpr[index];
                let (value, flags) =
                    arithmetic_result(OperandSize::Dword, kind, old, 1, state.rflags);
                state.gpr[index] = (old & !u64::from(u32::MAX)) | value;
                state.rflags = flags;
                effects.defined = crate::ARITHMETIC_FLAGS & !1;
            }
            CompatInstruction::MovReg { dest, source } => {
                let value = state.gpr[usize::from(source)] as u32;
                let dst = &mut state.gpr[usize::from(dest)];
                *dst = (*dst & !u64::from(u32::MAX)) | u64::from(value);
            }
            CompatInstruction::MovImm { dest, value } => {
                let dst = &mut state.gpr[usize::from(dest)];
                *dst = (*dst & !u64::from(u32::MAX)) | u64::from(value);
            }
            CompatInstruction::XorReg { dest, source } => {
                let left = state.gpr[usize::from(dest)];
                let right = state.gpr[usize::from(source)];
                let (value, flags) = logic_result(
                    OperandSize::Dword,
                    LogicKind::Xor,
                    left,
                    right,
                    state.rflags,
                );
                state.gpr[usize::from(dest)] = (left & !u64::from(u32::MAX)) | value;
                state.rflags = flags;
                effects.defined = crate::ARITHMETIC_FLAGS & !crate::AF;
                effects.undefined = crate::AF;
            }
            CompatInstruction::SubImm { dest, value } => {
                let left = state.gpr[usize::from(dest)];
                let (result, flags) = arithmetic_result(
                    OperandSize::Dword,
                    ArithmeticKind::Sub,
                    left,
                    u64::from(value),
                    state.rflags,
                );
                state.gpr[usize::from(dest)] = (left & !u64::from(u32::MAX)) | result;
                state.rflags = flags;
                effects.defined = crate::ARITHMETIC_FLAGS;
            }
            CompatInstruction::Nop => {}
        }
        state.rip = u64::from(eip.wrapping_add(u32::from(instruction.length())));
        if state.sti_shadow == Some(crate::StiShadow::Blocking) {
            state.sti_shadow = Some(crate::StiShadow::Clear);
        }
        return Ok((Step::Retired, effects));
    }
    match opcode {
        0x8b => {
            let modrm = cached_modrm.expect("8B decode fetched ModRM");
            let dest = usize::from((modrm >> 3) & 7);
            let source = usize::from(modrm & 7);
            let mode = modrm >> 6;
            let (value, length) = if mode == 3 {
                (state.gpr[source] as u32, 2)
            } else {
                let Some((offset, stack, length)) = modrm_address(state, memory, modrm, &fetch)?
                else {
                    return Ok((Step::Unsupported { opcode }, FlagEffects::default()));
                };
                let Some(linear) = segment_address(state, stack, offset, 4, false)? else {
                    return Ok((Step::Unsupported { opcode }, FlagEffects::default()));
                };
                alignment_check(state, context, linear, 4)?;
                let mut bytes = [0; 4];
                memory.read(linear, context, &mut bytes)?;
                (u32::from_le_bytes(bytes), length)
            };
            state.gpr[dest] = (state.gpr[dest] & !u64::from(u32::MAX)) | u64::from(value);
            state.rip = u64::from(eip.wrapping_add(length));
        }
        0x50..=0x57 | 0xe8 => {
            let (value, target) = if opcode == 0xe8 {
                let mut displacement = [0; 4];
                for (index, byte) in displacement.iter_mut().enumerate() {
                    *byte = fetch(memory, index as u32 + 1)?;
                }
                let next = eip.wrapping_add(5);
                let target = next.wrapping_add(u32::from_le_bytes(displacement));
                if target > cs.limit {
                    return Err(gp());
                }
                (next, target)
            } else {
                (
                    state.gpr[usize::from(opcode & 7)] as u32,
                    eip.wrapping_add(1),
                )
            };
            let esp = (state.gpr[4] as u32).wrapping_sub(4);
            let Some(linear) = segment_address(state, true, esp, 4, true)? else {
                return Ok((Step::Unsupported { opcode }, FlagEffects::default()));
            };
            alignment_check(state, context, linear, 4)?;
            memory.write(linear, context, &value.to_le_bytes())?;
            state.gpr[4] = (state.gpr[4] & !u64::from(u32::MAX)) | u64::from(esp);
            state.rip = u64::from(target);
        }
        0x58..=0x5f => {
            let esp = state.gpr[4] as u32;
            let Some(linear) = segment_address(state, true, esp, 4, false)? else {
                return Ok((Step::Unsupported { opcode }, FlagEffects::default()));
            };
            alignment_check(state, context, linear, 4)?;
            let mut bytes = [0; 4];
            memory.read(linear, context, &mut bytes)?;
            let dest = usize::from(opcode & 7);
            let value = u32::from_le_bytes(bytes);
            state.gpr[4] = (state.gpr[4] & !u64::from(u32::MAX)) | u64::from(esp.wrapping_add(4));
            state.gpr[dest] = (state.gpr[dest] & !u64::from(u32::MAX)) | u64::from(value);
            state.rip = u64::from(eip.wrapping_add(1));
        }
        0x80 => {
            let modrm = fetch(memory, 1)?;
            if modrm != 0x3d {
                return Ok((Step::Unsupported { opcode }, FlagEffects::default()));
            }
            let Some((offset, stack, length)) = modrm_address(state, memory, modrm, &fetch)? else {
                return Ok((Step::Unsupported { opcode }, FlagEffects::default()));
            };
            let immediate = fetch(memory, length)?;
            let Some(linear) = segment_address(state, stack, offset, 1, false)? else {
                return Ok((Step::Unsupported { opcode }, FlagEffects::default()));
            };
            let mut byte = [0];
            memory.read(linear, context, &mut byte)?;
            let (_, flags) = arithmetic_result(
                OperandSize::Byte,
                ArithmeticKind::Cmp,
                u64::from(byte[0]),
                u64::from(immediate),
                state.rflags,
            );
            state.rflags = flags;
            effects.defined = crate::ARITHMETIC_FLAGS;
            state.rip = u64::from(eip.wrapping_add(length + 1));
        }
        0x64 => {
            let (offset, length, dest) = match fetch(memory, 1)? {
                0xa1 => {
                    let mut bytes = [0; 4];
                    for (index, byte) in bytes.iter_mut().enumerate() {
                        *byte = fetch(memory, 2 + index as u32)?;
                    }
                    (u32::from_le_bytes(bytes), 6, 0)
                }
                0x8b => {
                    let modrm = fetch(memory, 2)?;
                    if modrm >> 6 == 3 {
                        return Ok((Step::Unsupported { opcode }, FlagEffects::default()));
                    }
                    let shifted = |memory: &mut M, index| fetch(memory, index + 1);
                    let Some((offset, _, length)) = modrm_address(state, memory, modrm, &shifted)?
                    else {
                        return Ok((Step::Unsupported { opcode }, FlagEffects::default()));
                    };
                    (offset, length + 1, usize::from((modrm >> 3) & 7))
                }
                _ => return Ok((Step::Unsupported { opcode }, FlagEffects::default())),
            };
            let Some(linear) = fs_address(state, offset, 4)? else {
                return Ok((Step::Unsupported { opcode }, FlagEffects::default()));
            };
            alignment_check(state, context, linear, 4)?;
            let mut bytes = [0; 4];
            memory.read(linear, context, &mut bytes)?;
            state.gpr[dest] =
                (state.gpr[dest] & !u64::from(u32::MAX)) | u64::from(u32::from_le_bytes(bytes));
            state.rip = u64::from(eip.wrapping_add(length));
        }
        0x83 | 0xc6 | 0xc7 => {
            let modrm = if opcode == 0x83 {
                cached_modrm.expect("83 decode fetched ModRM")
            } else {
                fetch(memory, 1)?
            };
            let group = (modrm >> 3) & 7;
            if (opcode == 0x83 && group != 7 && !(group == 1 && modrm >> 6 != 3))
                || (matches!(opcode, 0xc6 | 0xc7) && (group != 0 || modrm >> 6 == 3))
            {
                return Ok((Step::Unsupported { opcode }, FlagEffects::default()));
            }
            let address = if modrm >> 6 == 3 {
                None
            } else {
                let Some(address) = modrm_address(state, memory, modrm, &fetch)? else {
                    return Ok((Step::Unsupported { opcode }, FlagEffects::default()));
                };
                Some(address)
            };
            let length = address.map_or(2, |(_, _, length)| length);
            let mut immediate_bytes = [0; 4];
            let immediate_width = if opcode == 0xc7 { 4 } else { 1 };
            for (index, byte) in immediate_bytes.iter_mut().take(immediate_width).enumerate() {
                *byte = fetch(memory, length + index as u32)?;
            }
            let immediate = immediate_bytes[0];
            if opcode == 0xc7 {
                let (offset, stack, _) = address.unwrap();
                let Some(linear) = segment_address(state, stack, offset, 4, true)? else {
                    return Ok((Step::Unsupported { opcode }, FlagEffects::default()));
                };
                alignment_check(state, context, linear, 4)?;
                memory.write(linear, context, &immediate_bytes)?;
            } else if opcode == 0x83 && group == 1 {
                let (offset, stack, _) = address.unwrap();
                let Some(linear) = segment_address(state, stack, offset, 4, true)? else {
                    return Ok((Step::Unsupported { opcode }, FlagEffects::default()));
                };
                alignment_check(state, context, linear, 4)?;
                let old = memory.read_integer_for_write(linear, context, OperandSize::Dword)?;
                let (value, flags) = logic_result(
                    OperandSize::Dword,
                    LogicKind::Or,
                    old,
                    u64::from(immediate as i8 as i32 as u32),
                    state.rflags,
                );
                memory.write_integer(linear, context, OperandSize::Dword, value)?;
                state.rflags = flags;
                effects.defined = crate::ARITHMETIC_FLAGS & !crate::AF;
                effects.undefined = crate::AF;
            } else if opcode == 0xc6 {
                let (offset, stack, _) = address.unwrap();
                let Some(linear) = segment_address(state, stack, offset, 1, true)? else {
                    return Ok((Step::Unsupported { opcode }, FlagEffects::default()));
                };
                memory.write(linear, context, &[immediate])?;
            } else {
                let value = if let Some((offset, stack, _)) = address {
                    let Some(linear) = segment_address(state, stack, offset, 4, false)? else {
                        return Ok((Step::Unsupported { opcode }, FlagEffects::default()));
                    };
                    alignment_check(state, context, linear, 4)?;
                    let mut bytes = [0; 4];
                    memory.read(linear, context, &mut bytes)?;
                    u32::from_le_bytes(bytes)
                } else {
                    state.gpr[usize::from(modrm & 7)] as u32
                };
                let (_, flags) = arithmetic_result(
                    OperandSize::Dword,
                    ArithmeticKind::Cmp,
                    u64::from(value),
                    u64::from(immediate as i8 as i32 as u32),
                    state.rflags,
                );
                state.rflags = flags;
                effects.defined = crate::ARITHMETIC_FLAGS;
            }
            state.rip = u64::from(eip.wrapping_add(length + immediate_width as u32));
        }
        0xf0 => {
            if fetch(memory, 1)? != 0x0f || fetch(memory, 2)? != 0xc1 {
                return Ok((Step::Unsupported { opcode }, FlagEffects::default()));
            }
            let modrm = fetch(memory, 3)?;
            if modrm >> 6 == 3 {
                return Ok((Step::Unsupported { opcode }, FlagEffects::default()));
            }
            let shifted = |memory: &mut M, index| fetch(memory, index + 2);
            let Some((offset, stack, length)) = modrm_address(state, memory, modrm, &shifted)?
            else {
                return Ok((Step::Unsupported { opcode }, FlagEffects::default()));
            };
            let Some(linear) = segment_address(state, stack, offset, 4, true)? else {
                return Ok((Step::Unsupported { opcode }, FlagEffects::default()));
            };
            alignment_check(state, context, linear, 4)?;
            let index = usize::from((modrm >> 3) & 7);
            let source = state.gpr[index] as u32;
            let flags_before = state.rflags;
            let old =
                memory.atomic_rmw_integer(linear, context, OperandSize::Dword, &mut |old| {
                    arithmetic_result(
                        OperandSize::Dword,
                        ArithmeticKind::Add,
                        old,
                        u64::from(source),
                        flags_before,
                    )
                    .0
                })?;
            let (_, flags) = arithmetic_result(
                OperandSize::Dword,
                ArithmeticKind::Add,
                old,
                u64::from(source),
                flags_before,
            );
            state.gpr[index] =
                (state.gpr[index] & !u64::from(u32::MAX)) | (old & u64::from(u32::MAX));
            state.rflags = flags;
            effects.defined = crate::ARITHMETIC_FLAGS;
            state.rip = u64::from(eip.wrapping_add(length + 2));
        }
        0x85 => {
            let modrm = fetch(memory, 1)?;
            if modrm >> 6 != 3 {
                return Ok((Step::Unsupported { opcode }, FlagEffects::default()));
            }
            let lhs = state.gpr[usize::from(modrm & 7)];
            let rhs = state.gpr[usize::from((modrm >> 3) & 7)];
            let (_, flags) =
                logic_result(OperandSize::Dword, LogicKind::Test, lhs, rhs, state.rflags);
            state.rflags = flags;
            effects.defined = crate::ARITHMETIC_FLAGS & !crate::AF;
            effects.undefined = crate::AF;
            state.rip = u64::from(eip.wrapping_add(2));
        }
        0x6a | 0xff => {
            let (value, length, call) = if opcode == 0x6a {
                (fetch(memory, 1)? as i8 as i32 as u32, 2, false)
            } else {
                let modrm = fetch(memory, 1)?;
                let group = (modrm >> 3) & 7;
                if group == 2 && modrm >> 6 == 3 {
                    (state.gpr[usize::from(modrm & 7)] as u32, 2, true)
                } else if group == 4 && modrm >> 6 != 3 {
                    let Some((offset, stack, _)) = modrm_address(state, memory, modrm, &fetch)?
                    else {
                        return Ok((Step::Unsupported { opcode }, FlagEffects::default()));
                    };
                    let Some(linear) = segment_address(state, stack, offset, 4, false)? else {
                        return Ok((Step::Unsupported { opcode }, FlagEffects::default()));
                    };
                    alignment_check(state, context, linear, 4)?;
                    let mut bytes = [0; 4];
                    memory.read(linear, context, &mut bytes)?;
                    let target = u32::from_le_bytes(bytes);
                    if target > cs.limit {
                        return Err(gp());
                    }
                    state.rip = u64::from(target);
                    if state.sti_shadow == Some(crate::StiShadow::Blocking) {
                        state.sti_shadow = Some(crate::StiShadow::Clear);
                    }
                    return Ok((Step::Retired, effects));
                } else if group == 6 {
                    if modrm >> 6 == 3 {
                        (state.gpr[usize::from(modrm & 7)] as u32, 2, false)
                    } else {
                        let Some((offset, stack, length)) =
                            modrm_address(state, memory, modrm, &fetch)?
                        else {
                            return Ok((Step::Unsupported { opcode }, FlagEffects::default()));
                        };
                        let Some(linear) = segment_address(state, stack, offset, 4, false)? else {
                            return Ok((Step::Unsupported { opcode }, FlagEffects::default()));
                        };
                        alignment_check(state, context, linear, 4)?;
                        let mut bytes = [0; 4];
                        memory.read(linear, context, &mut bytes)?;
                        (u32::from_le_bytes(bytes), length, false)
                    }
                } else {
                    return Ok((Step::Unsupported { opcode }, FlagEffects::default()));
                }
            };
            if call && value > cs.limit {
                return Err(gp());
            }
            let esp = (state.gpr[4] as u32).wrapping_sub(4);
            let Some(linear) = segment_address(state, true, esp, 4, true)? else {
                return Ok((Step::Unsupported { opcode }, FlagEffects::default()));
            };
            alignment_check(state, context, linear, 4)?;
            let next = eip.wrapping_add(length);
            let pushed = if call { next } else { value };
            memory.write(linear, context, &pushed.to_le_bytes())?;
            state.gpr[4] = (state.gpr[4] & !u64::from(u32::MAX)) | u64::from(esp);
            state.rip = u64::from(if call { value } else { next });
        }
        0xc2 | 0xc3 | 0xc9 => {
            let adjust = if opcode == 0xc2 {
                u16::from_le_bytes([fetch(memory, 1)?, fetch(memory, 2)?]) as u32
            } else {
                0
            };
            let offset = if opcode == 0xc9 {
                state.gpr[5] as u32
            } else {
                state.gpr[4] as u32
            };
            let Some(linear) = segment_address(state, true, offset, 4, false)? else {
                return Ok((Step::Unsupported { opcode }, FlagEffects::default()));
            };
            alignment_check(state, context, linear, 4)?;
            let mut bytes = [0; 4];
            memory.read(linear, context, &mut bytes)?;
            let value = u32::from_le_bytes(bytes);
            if opcode != 0xc9 && value > cs.limit {
                return Err(gp());
            }
            let esp = offset.wrapping_add(4).wrapping_add(adjust);
            state.gpr[4] = (state.gpr[4] & !u64::from(u32::MAX)) | u64::from(esp);
            if opcode == 0xc9 {
                state.gpr[5] = (state.gpr[5] & !u64::from(u32::MAX)) | u64::from(value);
                state.rip = u64::from(eip.wrapping_add(1));
            } else {
                state.rip = u64::from(value);
            }
        }
        0x84 => {
            let modrm = fetch(memory, 1)?;
            if modrm >> 6 != 3 {
                return Ok((Step::Unsupported { opcode }, FlagEffects::default()));
            }
            let byte = |encoding: u8| {
                let reg = usize::from(encoding & 3);
                let shift = if encoding & 4 == 0 { 0 } else { 8 };
                (state.gpr[reg] >> shift) & 0xff
            };
            let (_, flags) = logic_result(
                OperandSize::Byte,
                LogicKind::Test,
                byte((modrm >> 3) & 7),
                byte(modrm & 7),
                state.rflags,
            );
            state.rflags = flags;
            effects.defined = crate::ARITHMETIC_FLAGS & !crate::AF;
            effects.undefined = crate::AF;
            state.rip = u64::from(eip.wrapping_add(2));
        }
        0x70..=0x7f | 0xe9 | 0xeb => {
            let (length, displacement, taken) = if opcode == 0xe9 {
                let mut bytes = [0; 4];
                for (index, byte) in bytes.iter_mut().enumerate() {
                    *byte = fetch(memory, index as u32 + 1)?;
                }
                (5, u32::from_le_bytes(bytes), true)
            } else {
                let displacement = fetch(memory, 1)? as i8 as i32 as u32;
                (
                    2,
                    displacement,
                    opcode == 0xeb
                        || ConditionCode::from_encoding(opcode & 15)
                            .unwrap()
                            .evaluate(state.rflags),
                )
            };
            let next = eip.wrapping_add(length);
            let target = if taken {
                next.wrapping_add(displacement)
            } else {
                next
            };
            if taken && target > cs.limit {
                return Err(gp());
            }
            state.rip = u64::from(target);
        }
        _ => return Ok((Step::Unsupported { opcode }, FlagEffects::default())),
    }
    if state.sti_shadow == Some(crate::StiShadow::Blocking) {
        state.sti_shadow = Some(crate::StiShadow::Clear);
    }
    Ok((Step::Retired, effects))
}

fn gp() -> MemoryError {
    MemoryError::Architectural(ArchitecturalFault {
        vector: 13,
        error_code: Some(0),
        linear_address: None,
    })
}

/// Decode the bounded 32-bit ModRM memory-address forms shared by MOV and CMP.
fn modrm_address<M: GuestMemory>(
    state: &LongModeState,
    memory: &mut M,
    modrm: u8,
    fetch: &impl Fn(&mut M, u32) -> Result<u8, MemoryError>,
) -> Result<Option<(u32, bool, u32)>, MemoryError> {
    let mode = modrm >> 6;
    let source = usize::from(modrm & 7);
    if mode == 3 || source == 4 {
        return Ok(None);
    }
    let absolute = mode == 0 && source == 5;
    let disp_len = if absolute || mode == 2 {
        4
    } else if mode == 1 {
        1
    } else {
        0
    };
    let mut disp = [0u8; 4];
    for (index, byte) in disp.iter_mut().take(disp_len).enumerate() {
        *byte = fetch(memory, 2 + index as u32)?;
    }
    let displacement = if disp_len == 1 {
        (disp[0] as i8 as i32) as u32
    } else {
        u32::from_le_bytes(disp)
    };
    let offset = if absolute {
        displacement
    } else {
        (state.gpr[source] as u32).wrapping_add(displacement)
    };
    Ok(Some((
        offset,
        !absolute && source == 5,
        2 + disp_len as u32,
    )))
}

/// Resolve an operand span. Expand-down and 16-bit stacks remain unsupported.
fn segment_address(
    state: &LongModeState,
    stack: bool,
    offset: u32,
    width: u32,
    write: bool,
) -> Result<Option<u64>, MemoryError> {
    let fault = || if stack { ss() } else { gp() };
    let cache = if stack {
        if state.ss_unusable || state.ss_selector.is_none_or(|s| s & !3 == 0) {
            return Err(fault());
        }
        state.ss_cache
    } else {
        if state.ds_unusable || state.ds_selector & !3 == 0 {
            return Err(fault());
        }
        state.ds_cache
    };
    let Some(cache) = cache else { return Ok(None) };
    check_segment(cache, stack, state.ss_selector, offset, width, write)
}

fn fs_address(state: &LongModeState, offset: u32, width: u32) -> Result<Option<u64>, MemoryError> {
    if state.fs_unusable || state.fs_selector & !3 == 0 {
        return Err(gp());
    }
    let Some(cache) = state.fs_cache else {
        return Ok(None);
    };
    let base = state.fs_base as u32;
    check_segment(
        crate::state::DataSegmentDescriptorCache {
            base,
            limit: cache.limit,
            access: cache.access,
            flags: cache.flags,
        },
        false,
        None,
        offset,
        width,
        false,
    )
}

fn check_segment(
    cache: crate::state::DataSegmentDescriptorCache,
    stack: bool,
    ss_selector: Option<u16>,
    offset: u32,
    width: u32,
    write: bool,
) -> Result<Option<u64>, MemoryError> {
    let fault = || if stack { ss() } else { gp() };
    // Only normal data segments are admitted; expand-down requires separate limit rules.
    // Fail closed until privilege-return paths invalidate inaccessible cached data segments.
    if cache.access & 0x1c != 0x10
        || cache.access & 0x60 != 0x60
        || (stack
            && (cache.flags & 4 == 0
                || cache.access & 2 == 0
                || ss_selector.is_none_or(|selector| selector & 3 != 3)))
    {
        return Ok(None);
    }
    if cache.access & 0x80 == 0 || (write && cache.access & 2 == 0) {
        return Err(fault());
    }
    let end = offset.checked_add(width - 1).ok_or_else(fault)?;
    if end > cache.limit {
        return Err(fault());
    }
    let linear = cache.base.wrapping_add(offset);
    if linear.checked_add(width - 1).is_none() {
        return Ok(None);
    }
    Ok(Some(u64::from(linear)))
}

fn ss() -> MemoryError {
    MemoryError::Architectural(ArchitecturalFault {
        vector: 12,
        error_code: Some(0),
        linear_address: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::CodeSegmentDescriptorCache;

    struct Memory {
        base: u64,
        bytes: Vec<u8>,
        fetches: Vec<(u64, AccessContext)>,
    }
    impl GuestMemory for Memory {
        fn fetch(&mut self, addr: u64, context: AccessContext) -> Result<u8, MemoryError> {
            self.fetches.push((addr, context));
            self.bytes
                .get(addr.wrapping_sub(self.base) as usize)
                .copied()
                .ok_or(MemoryError::Architectural(ArchitecturalFault {
                    vector: 14,
                    error_code: Some(0x14),
                    linear_address: Some(addr),
                }))
        }
        fn read(&mut self, _: u64, _: AccessContext, _: &mut [u8]) -> Result<(), MemoryError> {
            unreachable!()
        }
        fn write(&mut self, _: u64, _: AccessContext, _: &[u8]) -> Result<(), MemoryError> {
            unreachable!()
        }
        fn mfence(&mut self, _: AccessContext) -> Result<(), MemoryError> {
            unreachable!()
        }
    }
    fn state(base: u64, limit: u32, rip: u64) -> LongModeState {
        let mut state = LongModeState::default();
        state.cs_selector = Some(0x23);
        state.cs_cache = Some(CodeSegmentDescriptorCache {
            base,
            limit,
            access: 0xfb,
            flags: 0xc,
        });
        state.rip = rip;
        state
    }
    fn context() -> AccessContext {
        AccessContext {
            mode: InstructionMode::Compatibility32,
            privilege: PrivilegeLevel::Ring3,
            origin: AccessOrigin::Explicit,
        }
    }

    struct BlockMemory {
        bytes: Vec<u8>,
        fail_read: bool,
        fail_write: bool,
        fail_store_only: bool,
        reads: Vec<u64>,
        atomic_calls: Vec<(u64, AccessContext)>,
        atomic_value: u32,
    }
    impl GuestMemory for BlockMemory {
        fn fetch(&mut self, addr: u64, _: AccessContext) -> Result<u8, MemoryError> {
            self.bytes
                .get(addr as usize)
                .copied()
                .ok_or_else(|| pf(addr, 0x14))
        }
        fn read(&mut self, addr: u64, _: AccessContext, out: &mut [u8]) -> Result<(), MemoryError> {
            self.reads.push(addr);
            if self.fail_read {
                return Err(pf(addr, 4));
            }
            out.copy_from_slice(&self.bytes[addr as usize..addr as usize + out.len()]);
            Ok(())
        }
        fn write(&mut self, addr: u64, _: AccessContext, value: &[u8]) -> Result<(), MemoryError> {
            if self.fail_write || self.fail_store_only {
                return Err(pf(addr, 6));
            }
            self.bytes[addr as usize..addr as usize + value.len()].copy_from_slice(value);
            Ok(())
        }
        fn mfence(&mut self, _: AccessContext) -> Result<(), MemoryError> {
            unreachable!()
        }
        fn read_integer_for_write(
            &mut self,
            addr: u64,
            context: AccessContext,
            size: OperandSize,
        ) -> Result<u64, MemoryError> {
            if self.fail_write {
                return Err(pf(addr, 6));
            }
            self.read_integer(addr, context, size)
        }
        fn atomic_rmw_integer(
            &mut self,
            addr: u64,
            context: AccessContext,
            size: OperandSize,
            update: &mut dyn FnMut(u64) -> u64,
        ) -> Result<u64, MemoryError> {
            assert_eq!(size, OperandSize::Dword);
            self.atomic_calls.push((addr, context));
            if self.fail_write {
                return Err(pf(addr, 6));
            }
            let old = self.atomic_value;
            self.atomic_value = update(u64::from(old)) as u32;
            Ok(u64::from(old))
        }
    }
    fn pf(addr: u64, code: u32) -> MemoryError {
        MemoryError::Architectural(ArchitecturalFault {
            vector: 14,
            error_code: Some(code),
            linear_address: Some(addr),
        })
    }
    fn block_fixture() -> (LongModeState, BlockMemory) {
        let mut cpu = state(0, 0xffff, 0x100);
        cpu.ss_selector = Some(0x2b);
        cpu.ss_cache = Some(crate::state::DataSegmentDescriptorCache {
            base: 0x2000,
            limit: 0xffff,
            access: 0xf3,
            flags: 0xc,
        });
        cpu.ds_selector = 0x2b;
        cpu.ds_cache = Some(crate::state::DataSegmentDescriptorCache {
            base: 0x5000,
            limit: 0xffff,
            access: 0xf3,
            flags: 0xc,
        });
        cpu.gpr[4] = 0x1000;
        cpu.gpr[5] = 0x8888;
        cpu.gpr[6] = 0x12345678;
        let mut memory = BlockMemory {
            bytes: vec![0; 0x8000],
            fail_read: false,
            fail_write: false,
            fail_store_only: false,
            reads: vec![],
            atomic_calls: vec![],
            atomic_value: 0,
        };
        // E8's final displacement byte is synthetic: the observed snapshot ends before it.
        memory.bytes[0x100..0x111].copy_from_slice(&[
            0x8b, 0xff, 0x55, 0x8b, 0xec, 0x8b, 0x55, 0x0c, 0x8b, 0x4d, 0x08, 0x56, 0xe8, 0x24, 0,
            0, 0,
        ]);
        memory.bytes[0x3004..0x3008].copy_from_slice(&0x11223344u32.to_le_bytes());
        memory.bytes[0x3008..0x300c].copy_from_slice(&0x55667788u32.to_le_bytes());
        (cpu, memory)
    }
    #[test]
    fn observed_prologue_and_synthetic_call_use_ss_and_commit_stack() {
        let (mut cpu, mut memory) = block_fixture();
        for _ in 0..7 {
            assert_eq!(
                step(&mut cpu, &mut memory, EFER_LMA, context()),
                Ok(Step::Retired)
            );
        }
        assert_eq!(cpu.gpr[5] as u32, 0xffc);
        assert_eq!(cpu.gpr[2] as u32, 0x55667788);
        assert_eq!(cpu.gpr[1] as u32, 0x11223344);
        assert_eq!(memory.reads, [0x3008, 0x3004]);
        assert_eq!(cpu.gpr[4] as u32, 0xff4);
        assert_eq!(
            &memory.bytes[0x2ff4..0x3000],
            &[0x11, 1, 0, 0, 0x78, 0x56, 0x34, 0x12, 0x88, 0x88, 0, 0]
        );
        assert_eq!(cpu.rip, 0x135);
    }

    #[test]
    fn observed_xor_sub_inc_locked_xadd_sequence_and_faults() {
        let (mut cpu, mut memory) = block_fixture();
        let code = [
            0x33, 0xc0, 0x83, 0xec, 0x0c, 0x40, 0xf0, 0x0f, 0xc1, 0x05, 0x7c, 0x9d, 0x66, 0x77,
            0x40,
        ];
        memory.bytes[0x100..0x100 + code.len()].copy_from_slice(&code);
        cpu.ds_cache.as_mut().unwrap().base = 0;
        cpu.ds_cache.as_mut().unwrap().limit = u32::MAX;
        cpu.gpr[0] = 0xaaaa_bbbb_ffff_ffff;
        cpu.gpr[4] = 0xcccc_dddd_0000_1000;
        cpu.rflags |= crate::AF;
        memory.atomic_value = 0xffff_ffff;
        let (_, xor_flags) = step_with_effects(&mut cpu, &mut memory, EFER_LMA, context()).unwrap();
        assert_eq!(cpu.gpr[0], 0xaaaa_bbbb_0000_0000);
        assert_eq!(xor_flags.undefined, crate::AF);
        assert_eq!(xor_flags.defined, crate::ARITHMETIC_FLAGS & !crate::AF);
        let (_, sub_flags) = step_with_effects(&mut cpu, &mut memory, EFER_LMA, context()).unwrap();
        assert_eq!(cpu.gpr[4], 0xcccc_dddd_0000_0ff4);
        assert_eq!(sub_flags.defined, crate::ARITHMETIC_FLAGS);
        assert_eq!(
            step(&mut cpu, &mut memory, EFER_LMA, context()),
            Ok(Step::Retired)
        );
        let before = cpu.clone();
        memory.fail_write = true;
        assert_eq!(
            step(&mut cpu, &mut memory, EFER_LMA, context()),
            Err(pf(0x7766_9d7c, 6))
        );
        assert_eq!(cpu, before);
        assert_eq!(memory.atomic_value, u32::MAX);
        memory.fail_write = false;
        let (_, xadd_flags) =
            step_with_effects(&mut cpu, &mut memory, EFER_LMA, context()).unwrap();
        assert_eq!(xadd_flags.defined, crate::ARITHMETIC_FLAGS);
        assert_eq!(memory.atomic_value, 0);
        assert_eq!(cpu.gpr[0], 0xaaaa_bbbb_ffff_ffff);
        assert_ne!(cpu.rflags & crate::CF, 0);
        assert_ne!(cpu.rflags & crate::ZF, 0);
        assert_eq!(
            memory.atomic_calls,
            [(0x7766_9d7c, context()), (0x7766_9d7c, context())]
        );
        assert_eq!(
            step(&mut cpu, &mut memory, EFER_LMA, context()),
            Ok(Step::Retired)
        );
        assert_eq!(cpu.gpr[0], 0xaaaa_bbbb_0000_0000);
        assert_eq!(cpu.rip, 0x10f);
    }

    #[test]
    fn locked_xadd_checks_segments_and_alignment_before_atomic_call() {
        let (mut cpu, mut memory) = block_fixture();
        memory.bytes[0x100..0x105].copy_from_slice(&[0xf0, 0x0f, 0xc1, 0x45, 0]);
        cpu.gpr[5] = 0xfff;
        cpu.ss_cache.as_mut().unwrap().limit = 0x1000;
        let before = cpu.clone();
        assert_eq!(step(&mut cpu, &mut memory, EFER_LMA, context()), Err(ss()));
        assert_eq!(cpu, before);
        assert!(memory.atomic_calls.is_empty());
        memory.bytes[0x100..0x108].copy_from_slice(&[0xf0, 0x0f, 0xc1, 0x05, 0x01, 0x02, 0, 0]);
        cpu.ds_cache.as_mut().unwrap().limit = 0x202;
        let before = cpu.clone();
        assert_eq!(step(&mut cpu, &mut memory, EFER_LMA, context()), Err(gp()));
        assert_eq!(cpu, before);
        assert!(memory.atomic_calls.is_empty());
        cpu.ds_cache.as_mut().unwrap().limit = u32::MAX;
        cpu.cr0 = Some(1 << 18);
        cpu.rflags |= 1 << 18;
        let before = cpu.clone();
        assert_eq!(
            step(&mut cpu, &mut memory, EFER_LMA, context()),
            Err(MemoryError::Architectural(ArchitecturalFault {
                vector: 17,
                error_code: Some(0),
                linear_address: None
            }))
        );
        assert_eq!(cpu, before);
        assert!(memory.atomic_calls.is_empty());
    }

    #[test]
    fn indirect_call_jump_return_leave_and_byte_test_are_restartable() {
        let (mut cpu, mut memory) = block_fixture();
        cpu.gpr[2] = 0xeeee_ffff_0000_0200;
        cpu.gpr[4] = 0xaaaa_bbbb_0000_1000;
        memory.bytes[0x100..0x102].copy_from_slice(&[0xff, 0xd2]);
        memory.bytes[0x200..0x203].copy_from_slice(&[0xc2, 8, 0]);
        assert_eq!(
            step(&mut cpu, &mut memory, EFER_LMA, context()),
            Ok(Step::Retired)
        );
        assert_eq!(cpu.rip, 0x200);
        assert_eq!(cpu.gpr[4], 0xaaaa_bbbb_0000_0ffc);
        assert_eq!(&memory.bytes[0x2ffc..0x3000], &0x102u32.to_le_bytes());
        assert_eq!(
            step(&mut cpu, &mut memory, EFER_LMA, context()),
            Ok(Step::Retired)
        );
        assert_eq!(cpu.rip, 0x102);
        assert_eq!(cpu.gpr[4], 0xaaaa_bbbb_0000_1008);

        // CALL ESP captures the original ESP before the stack write.
        memory.bytes[0x100..0x102].copy_from_slice(&[0xff, 0xd4]);
        cpu.rip = 0x100;
        cpu.gpr[4] = 0xaaaa_bbbb_0000_0400;
        assert_eq!(
            step(&mut cpu, &mut memory, EFER_LMA, context()),
            Ok(Step::Retired)
        );
        assert_eq!(cpu.rip, 0x400);
        assert_eq!(cpu.gpr[4], 0xaaaa_bbbb_0000_03fc);

        memory.bytes[0x100..0x106].copy_from_slice(&[0xff, 0x25, 0, 2, 0, 0]);
        memory.bytes[0x5200..0x5204].copy_from_slice(&0x345u32.to_le_bytes());
        cpu.rip = 0x100;
        assert_eq!(
            step(&mut cpu, &mut memory, EFER_LMA, context()),
            Ok(Step::Retired)
        );
        assert_eq!(cpu.rip, 0x345);

        // TEST AH,AL exercises the legacy high-byte register encoding.
        memory.bytes[0x100..0x102].copy_from_slice(&[0x84, 0xe0]);
        cpu.rip = 0x100;
        cpu.gpr[0] = 0x1122_3344_0000_0101;
        let (_, effects) = step_with_effects(&mut cpu, &mut memory, EFER_LMA, context()).unwrap();
        assert_eq!(effects.undefined, crate::AF);
        assert_eq!(cpu.rflags & crate::ZF, 0);
        assert_eq!(cpu.gpr[0], 0x1122_3344_0000_0101);

        memory.bytes[0x100] = 0xc9;
        cpu.rip = 0x100;
        cpu.gpr[5] = 0xcccc_dddd_0000_0800;
        memory.bytes[0x2800..0x2804].copy_from_slice(&0x12345678u32.to_le_bytes());
        let before = cpu.clone();
        memory.fail_read = true;
        assert_eq!(
            step(&mut cpu, &mut memory, EFER_LMA, context()),
            Err(pf(0x2800, 4))
        );
        assert_eq!(cpu, before);
        memory.fail_read = false;
        assert_eq!(
            step(&mut cpu, &mut memory, EFER_LMA, context()),
            Ok(Step::Retired)
        );
        assert_eq!(cpu.gpr[4], 0xaaaa_bbbb_0000_0804);
        assert_eq!(cpu.gpr[5], 0xcccc_dddd_1234_5678);
    }

    #[test]
    fn near_transfer_faults_leave_cpu_and_stack_unchanged() {
        let (mut cpu, mut memory) = block_fixture();
        memory.bytes[0x100..0x102].copy_from_slice(&[0xff, 0xd2]);
        cpu.gpr[2] = 0x1_0000;
        cpu.cs_cache.as_mut().unwrap().limit = 0x1000;
        cpu.ss_cache.as_mut().unwrap().limit = 0; // Target #GP precedes the stack #SS.
        let before = cpu.clone();
        let bytes = memory.bytes.clone();
        assert_eq!(step(&mut cpu, &mut memory, EFER_LMA, context()), Err(gp()));
        assert_eq!(cpu, before);
        assert_eq!(memory.bytes, bytes);
        cpu.gpr[2] = 0x200;
        let before = cpu.clone();
        assert_eq!(step(&mut cpu, &mut memory, EFER_LMA, context()), Err(ss()));
        assert_eq!(cpu, before);
        assert_eq!(memory.bytes, bytes);
        memory.bytes[0x100] = 0xc3;
        cpu.ss_cache.as_mut().unwrap().limit = u32::MAX;
        memory.bytes[0x3000..0x3004].copy_from_slice(&0x1001u32.to_le_bytes());
        let before = cpu.clone();
        assert_eq!(step(&mut cpu, &mut memory, EFER_LMA, context()), Err(gp()));
        assert_eq!(cpu, before);
        memory.fail_read = true;
        assert_eq!(
            step(&mut cpu, &mut memory, EFER_LMA, context()),
            Err(pf(0x3000, 4))
        );
        assert_eq!(cpu, before);
    }

    #[test]
    fn observed_or_mov_short_jump_and_fs_moffs() {
        let (mut cpu, mut memory) = block_fixture();
        let code = [
            0x83, 0x4d, 0xf8, 0xff, 0xc7, 0x45, 0xf4, 0x78, 0x56, 0x34, 0x12, 0xeb, 0x02, 0x0f,
            0x0f, 0x64, 0xa1, 0x30, 0, 0, 0,
        ];
        memory.bytes[0x100..0x100 + code.len()].copy_from_slice(&code);
        cpu.gpr[5] = 0x1000;
        cpu.gpr[0] = 0xaaaa_bbbb_1234_5678;
        cpu.fs_selector = 0x53;
        cpu.fs_base = 0x1234_0000_6000;
        cpu.fs_cache = Some(crate::state::FsDescriptorCache {
            limit: 0x33,
            access: 0xf3,
            flags: 0xc,
        });
        memory.bytes[0x6030..0x6034].copy_from_slice(&0xdead_beefu32.to_le_bytes());
        let (_, effect) = step_with_effects(&mut cpu, &mut memory, EFER_LMA, context()).unwrap();
        assert_eq!(effect.undefined, crate::AF);
        assert_eq!(effect.defined, crate::ARITHMETIC_FLAGS & !crate::AF);
        assert_eq!(&memory.bytes[0x2ff8..0x2ffc], &u32::MAX.to_le_bytes());
        assert_eq!(
            step(&mut cpu, &mut memory, EFER_LMA, context()),
            Ok(Step::Retired)
        );
        assert_eq!(&memory.bytes[0x2ff4..0x2ff8], &0x12345678u32.to_le_bytes());
        assert_eq!(
            step(&mut cpu, &mut memory, EFER_LMA, context()),
            Ok(Step::Retired)
        );
        assert_eq!(cpu.rip, 0x10f);
        assert_eq!(
            step(&mut cpu, &mut memory, EFER_LMA, context()),
            Ok(Step::Retired)
        );
        assert_eq!(cpu.gpr[0], 0xaaaa_bbbb_dead_beef);
    }

    #[test]
    fn or_and_mov_fetch_before_data_and_roll_back_on_write_fault() {
        let (mut cpu, mut memory) = block_fixture();
        cpu.gpr[5] = 0x1000;
        memory.bytes[0x100..0x10b].copy_from_slice(&[
            0x83, 0x4d, 0xf8, 0xff, 0xc7, 0x45, 0xf4, 0x78, 0x56, 0x34, 0x12,
        ]);
        let before = cpu.clone();
        let bytes = memory.bytes.clone();
        memory.fail_write = true;
        assert_eq!(
            step(&mut cpu, &mut memory, EFER_LMA, context()),
            Err(pf(0x2ff8, 6))
        );
        assert_eq!(cpu, before);
        assert_eq!(memory.bytes, bytes);
        memory.fail_write = false;
        memory.fail_store_only = true;
        assert_eq!(
            step(&mut cpu, &mut memory, EFER_LMA, context()),
            Err(pf(0x2ff8, 6))
        );
        assert_eq!(memory.reads, [0x2ff8]);
        assert_eq!(cpu, before);
        assert_eq!(memory.bytes, bytes);
        memory.reads.clear();
        memory.fail_store_only = false;
        cpu.rip = 0x104;
        cpu.cs_cache.as_mut().unwrap().limit = 0x109;
        let before = cpu.clone();
        assert_eq!(step(&mut cpu, &mut memory, EFER_LMA, context()), Err(gp()));
        assert_eq!(cpu, before);
        assert_eq!(memory.bytes, bytes);
        assert!(memory.reads.is_empty());
        cpu.cs_cache.as_mut().unwrap().limit = 0x10a;
        memory.fail_write = true;
        let before = cpu.clone();
        assert_eq!(
            step(&mut cpu, &mut memory, EFER_LMA, context()),
            Err(pf(0x2ff4, 6))
        );
        assert_eq!(cpu, before);
        assert_eq!(memory.bytes, bytes);
    }

    #[test]
    fn call_cmp_branch_and_pop_follow_both_paths() {
        for (data, taken) in [(0u8, false), (1u8, true)] {
            let (mut cpu, mut memory) = block_fixture();
            // Synthetic target: cmp byte [0x200],0; jne +1; pop eax; pop ecx.
            memory.bytes[0x135..0x140]
                .copy_from_slice(&[0x80, 0x3d, 0, 2, 0, 0, 0, 0x75, 1, 0x58, 0x59]);
            memory.bytes[0x5200] = data;
            for _ in 0..7 {
                assert_eq!(
                    step(&mut cpu, &mut memory, EFER_LMA, context()),
                    Ok(Step::Retired)
                );
            }
            let (_, defined) =
                step_with_effects(&mut cpu, &mut memory, EFER_LMA, context()).unwrap();
            assert_eq!(defined.defined, crate::ARITHMETIC_FLAGS);
            assert_eq!(cpu.rflags & crate::ZF != 0, !taken);
            assert_eq!(
                cpu.rflags & crate::ARITHMETIC_FLAGS,
                if taken { 0 } else { crate::ZF | crate::PF }
            );
            assert_eq!(
                step(&mut cpu, &mut memory, EFER_LMA, context()),
                Ok(Step::Retired)
            );
            assert_eq!(cpu.rip, if taken { 0x13f } else { 0x13e });
            assert_eq!(
                step(&mut cpu, &mut memory, EFER_LMA, context()),
                Ok(Step::Retired)
            );
            assert_eq!(cpu.gpr[if taken { 1 } else { 0 }] as u32, 0x111);
            assert_eq!(cpu.gpr[4] as u32, 0xff8);
        }
    }

    #[test]
    fn branch_limits_signed_offsets_and_pop_faults_are_precise() {
        let (mut cpu, mut memory) = block_fixture();
        // JE -4: taken target 0xfe; untaken next 0x102.
        memory.bytes[0x100..0x102].copy_from_slice(&[0x74, 0xfc]);
        cpu.cs_cache.as_mut().unwrap().limit = 0x101;
        cpu.rflags &= !crate::ZF;
        assert_eq!(
            step(&mut cpu, &mut memory, EFER_LMA, context()),
            Ok(Step::Retired)
        );
        assert_eq!(cpu.rip, 0x102); // Unselected target/future fetch is not checked.
        cpu.rip = 0x100;
        cpu.rflags |= crate::ZF;
        assert_eq!(
            step(&mut cpu, &mut memory, EFER_LMA, context()),
            Ok(Step::Retired)
        );
        assert_eq!(cpu.rip, 0xfe);
        // A non-taken branch must not validate its out-of-limit destination.
        memory.bytes[0x101] = 0x7f;
        cpu.rip = 0x100;
        cpu.rflags &= !crate::ZF;
        assert_eq!(
            step(&mut cpu, &mut memory, EFER_LMA, context()),
            Ok(Step::Retired)
        );
        cpu.rip = 0x100;
        cpu.rflags |= crate::ZF;
        let before = cpu.clone();
        assert_eq!(step(&mut cpu, &mut memory, EFER_LMA, context()), Err(gp()));
        assert_eq!(cpu, before);
        // JMP -6 reaches the previous byte; an out-of-limit target faults before commit.
        memory.bytes[0x100..0x105].copy_from_slice(&[0xe9, 0xfa, 0xff, 0xff, 0xff]);
        cpu.cs_cache.as_mut().unwrap().limit = 0x104;
        cpu.rip = 0x100;
        assert_eq!(
            step(&mut cpu, &mut memory, EFER_LMA, context()),
            Ok(Step::Retired)
        );
        assert_eq!(cpu.rip, 0xff);
        memory.bytes[0x100..0x105].copy_from_slice(&[0xe9, 0, 1, 0, 0]);
        cpu.rip = 0x100;
        let before = cpu.clone();
        assert_eq!(step(&mut cpu, &mut memory, EFER_LMA, context()), Err(gp()));
        assert_eq!(cpu, before);
        memory.bytes[0x100] = 0x5c; // POP ESP uses old stack address and commits the loaded ESP.
        memory.fail_read = true;
        let before = cpu.clone();
        assert_eq!(
            step(&mut cpu, &mut memory, EFER_LMA, context()),
            Err(pf(0x3000, 4))
        );
        assert_eq!(cpu, before);
        memory.fail_read = false;
        memory.bytes[0x3000..0x3004].copy_from_slice(&0x1234u32.to_le_bytes());
        assert_eq!(
            step(&mut cpu, &mut memory, EFER_LMA, context()),
            Ok(Step::Retired)
        );
        assert_eq!(cpu.gpr[4] as u32, 0x1234);
    }

    #[test]
    fn cmp_byte_faults_preserve_flags_and_byte_access_needs_no_alignment() {
        let (mut cpu, mut memory) = block_fixture();
        memory.bytes[0x100..0x107].copy_from_slice(&[0x80, 0x3d, 1, 2, 0, 0, 0]);
        cpu.cr0 = Some(1 << 18);
        cpu.rflags |= 1 << 18;
        memory.fail_read = true;
        let before = cpu.clone();
        assert_eq!(
            step(&mut cpu, &mut memory, EFER_LMA, context()),
            Err(pf(0x5201, 4))
        );
        assert_eq!(cpu, before);
        memory.fail_read = false;
        cpu.ds_cache.as_mut().unwrap().limit = 0x200;
        let before = cpu.clone();
        assert_eq!(step(&mut cpu, &mut memory, EFER_LMA, context()), Err(gp()));
        assert_eq!(cpu, before);
        cpu.ds_cache.as_mut().unwrap().limit = 0x201;
        assert_eq!(
            step(&mut cpu, &mut memory, EFER_LMA, context()),
            Ok(Step::Retired)
        );
        assert_ne!(cpu.rflags & crate::ZF, 0);
    }

    #[test]
    fn fs_cmp_test_push_and_byte_store_use_cached_segments() {
        let (mut cpu, mut memory) = block_fixture();
        cpu.fs_selector = 0x53;
        cpu.fs_base = 0x1234_0000_6000;
        cpu.fs_cache = Some(crate::state::FsDescriptorCache {
            limit: 0x33,
            access: 0xf3,
            flags: 0xc,
        });
        memory.bytes[0x6030..0x6034].copy_from_slice(&0xaabbccddu32.to_le_bytes());
        memory.bytes[0x5200..0x5204].copy_from_slice(&0x44332211u32.to_le_bytes());
        let code = [
            0x64, 0x8b, 0x0d, 0x30, 0, 0, 0, 0x83, 0xf8, 0xff, 0x85, 0xf6, 0x6a, 0xff, 0xff, 0x35,
            0, 2, 0, 0, 0xc6, 0x05, 0x01, 2, 0, 0, 0x7a,
        ];
        memory.bytes[0x100..0x100 + code.len()].copy_from_slice(&code);
        cpu.gpr[0] = u64::from(u32::MAX);
        assert_eq!(
            step(&mut cpu, &mut memory, EFER_LMA, context()),
            Ok(Step::Retired)
        );
        assert_eq!(cpu.gpr[1] as u32, 0xaabbccdd);
        assert_eq!(
            step(&mut cpu, &mut memory, EFER_LMA, context()),
            Ok(Step::Retired)
        );
        assert_ne!(cpu.rflags & crate::ZF, 0);
        let (_, flags) = step_with_effects(&mut cpu, &mut memory, EFER_LMA, context()).unwrap();
        assert_eq!(flags.undefined, crate::AF);
        assert_eq!(flags.defined, crate::ARITHMETIC_FLAGS & !crate::AF);
        assert_eq!(flags.apply(crate::INTEGER_FLAGS) & crate::AF, 0);
        assert_eq!(
            step(&mut cpu, &mut memory, EFER_LMA, context()),
            Ok(Step::Retired)
        );
        assert_eq!(&memory.bytes[0x2ffc..0x3000], &u32::MAX.to_le_bytes());
        assert_eq!(
            step(&mut cpu, &mut memory, EFER_LMA, context()),
            Ok(Step::Retired)
        );
        assert_eq!(&memory.bytes[0x2ff8..0x2ffc], &0x44332211u32.to_le_bytes());
        assert_eq!(
            step(&mut cpu, &mut memory, EFER_LMA, context()),
            Ok(Step::Retired)
        );
        assert_eq!(memory.bytes[0x5201], 0x7a);
    }

    #[test]
    fn fs_limit_and_store_or_push_fault_leave_cpu_and_operand_unchanged() {
        let (mut cpu, mut memory) = block_fixture();
        cpu.fs_selector = 0x53;
        cpu.fs_base = 0x6000;
        cpu.fs_cache = Some(crate::state::FsDescriptorCache {
            limit: 0x32,
            access: 0xf3,
            flags: 0xc,
        });
        memory.bytes[0x100..0x107].copy_from_slice(&[0x64, 0x8b, 0x0d, 0x30, 0, 0, 0]);
        let before = cpu.clone();
        assert_eq!(step(&mut cpu, &mut memory, EFER_LMA, context()), Err(gp()));
        assert_eq!(cpu, before);
        assert!(memory.reads.is_empty());
        memory.bytes[0x100..0x107].copy_from_slice(&[0xc6, 0x05, 0, 2, 0, 0, 1]);
        memory.fail_write = true;
        let before = cpu.clone();
        let bytes = memory.bytes.clone();
        assert_eq!(
            step(&mut cpu, &mut memory, EFER_LMA, context()),
            Err(pf(0x5200, 6))
        );
        assert_eq!(cpu, before);
        assert_eq!(memory.bytes, bytes);
        memory.bytes[0x100..0x102].copy_from_slice(&[0x6a, 0x80]);
        let before = cpu.clone();
        let bytes = memory.bytes.clone();
        assert_eq!(
            step(&mut cpu, &mut memory, EFER_LMA, context()),
            Err(pf(0x2ffc, 6))
        );
        assert_eq!(cpu, before);
        assert_eq!(memory.bytes, bytes);
    }
    #[test]
    fn data_and_stack_faults_and_call_limit_precede_commit() {
        let (mut cpu, mut memory) = block_fixture();
        cpu.rip = 0x105;
        cpu.gpr[5] = 0xffc;
        memory.fail_read = true;
        let before = cpu.clone();
        let bytes = memory.bytes.clone();
        assert_eq!(
            step(&mut cpu, &mut memory, EFER_LMA, context()),
            Err(pf(0x3008, 4))
        );
        assert_eq!(cpu, before);
        assert_eq!(memory.bytes, bytes);
        memory.fail_read = false;
        cpu.ss_cache.as_mut().unwrap().limit = 0xffe;
        let before = cpu.clone();
        assert_eq!(step(&mut cpu, &mut memory, EFER_LMA, context()), Err(ss()));
        assert_eq!(cpu, before);
        assert_eq!(memory.bytes, bytes);
        cpu.rip = 0x102;
        cpu.ss_cache.as_mut().unwrap().limit = 0xffe;
        let before = cpu.clone();
        assert_eq!(step(&mut cpu, &mut memory, EFER_LMA, context()), Err(ss()));
        assert_eq!(cpu, before);
        assert_eq!(memory.bytes, bytes);
        cpu.ss_cache.as_mut().unwrap().limit = u32::MAX;
        memory.fail_write = true;
        let before = cpu.clone();
        assert_eq!(
            step(&mut cpu, &mut memory, EFER_LMA, context()),
            Err(pf(0x2ffc, 6))
        );
        assert_eq!(cpu, before);
        assert_eq!(memory.bytes, bytes);
        cpu.rip = 0x10c;
        cpu.cs_cache.as_mut().unwrap().limit = 0x120;
        let before = cpu.clone();
        assert_eq!(step(&mut cpu, &mut memory, EFER_LMA, context()), Err(gp()));
        assert_eq!(cpu, before);
        assert_eq!(memory.bytes, bytes);
    }

    #[test]
    fn ds_addressing_and_unmodeled_sib_fail_closed() {
        let (mut cpu, mut memory) = block_fixture();
        memory.bytes[0x100..0x103].copy_from_slice(&[0x8b, 0x40, 0x08]);
        cpu.gpr[0] = 0x200;
        memory.bytes[0x5208..0x520c].copy_from_slice(&0xaabbccddu32.to_le_bytes());
        assert_eq!(
            step(&mut cpu, &mut memory, EFER_LMA, context()),
            Ok(Step::Retired)
        );
        assert_eq!(cpu.gpr[0] as u32, 0xaabbccdd);
        assert_eq!(memory.reads, [0x5208]);
        cpu.rip = 0x100;
        cpu.ds_cache.as_mut().unwrap().limit = 0x209;
        let before = cpu.clone();
        assert_eq!(step(&mut cpu, &mut memory, EFER_LMA, context()), Err(gp()));
        assert_eq!(cpu, before);
        memory.bytes[0x101] = 0x04;
        assert_eq!(
            step(&mut cpu, &mut memory, EFER_LMA, context()),
            Ok(Step::Unsupported { opcode: 0x8b })
        );
        assert_eq!(cpu, before);
        memory.bytes[0x101] = 0x40;
        cpu.ds_cache.as_mut().unwrap().access = 0x93; // DPL0 retained across a return.
        let before = cpu.clone();
        assert_eq!(
            step(&mut cpu, &mut memory, EFER_LMA, context()),
            Ok(Step::Unsupported { opcode: 0x8b })
        );
        assert_eq!(cpu, before);
        assert_eq!(memory.reads, [0x5208]);
    }

    #[test]
    fn alignment_fault_precedes_data_access_and_preserves_state() {
        let (mut cpu, mut memory) = block_fixture();
        cpu.cr0 = Some(1 << 18);
        cpu.rflags |= 1 << 18;
        cpu.rip = 0x105;
        cpu.gpr[5] = 0xffd;
        let before = cpu.clone();
        let bytes = memory.bytes.clone();
        let ac = Err(MemoryError::Architectural(ArchitecturalFault {
            vector: 17,
            error_code: Some(0),
            linear_address: None,
        }));
        assert_eq!(step(&mut cpu, &mut memory, EFER_LMA, context()), ac);
        assert_eq!(cpu, before);
        assert!(memory.reads.is_empty());
        assert_eq!(memory.bytes, bytes);
        cpu.rip = 0x102;
        cpu.gpr[4] = 0x1001;
        let before = cpu.clone();
        assert_eq!(step(&mut cpu, &mut memory, EFER_LMA, context()), ac);
        assert_eq!(cpu, before);
        assert_eq!(memory.bytes, bytes);
    }
    #[test]
    fn limit_and_fetch_fault_precede_commit_and_unsupported_does_not_decode_long64() {
        let mut cpu = state(0x1000, 0x20, 0x20);
        let before = cpu.clone();
        let mut memory = Memory {
            base: 0x1020,
            bytes: vec![0xb8],
            fetches: vec![],
        };
        assert_eq!(step(&mut cpu, &mut memory, EFER_LMA, context()), Err(gp()));
        assert_eq!(cpu, before);
        assert_eq!(memory.fetches.len(), 1);
        cpu.cs_cache.as_mut().unwrap().limit += 4;
        let before = cpu.clone();
        assert!(matches!(
            step(&mut cpu, &mut memory, EFER_LMA, context()),
            Err(MemoryError::Architectural(ArchitecturalFault {
                vector: 14,
                error_code: Some(0x14),
                linear_address: Some(0x1021)
            }))
        ));
        assert_eq!(cpu, before);
        memory.bytes = vec![0x48]; // DEC EAX in compatibility mode, never a REX prefix.
        assert_eq!(
            step(&mut cpu, &mut memory, EFER_LMA, context()),
            Ok(Step::Retired)
        );
        assert_eq!(cpu.gpr[0] as u32, u32::MAX);
        cpu.rip = 0x20;
        memory.bytes = vec![0x0f];
        let before = cpu.clone();
        assert_eq!(
            step(&mut cpu, &mut memory, EFER_LMA, context()),
            Ok(Step::Unsupported { opcode: 0x0f })
        );
        assert_eq!(cpu, before);
    }
    #[test]
    fn fetch_wraps_32_bit_segment_linear_address_and_requires_compatibility_context() {
        let mut cpu = state(0xffff_f000, u32::MAX, 0x2000);
        let mut memory = Memory {
            base: 0x1000,
            bytes: vec![0x90],
            fetches: vec![],
        };
        let bad = AccessContext {
            mode: InstructionMode::Long64,
            ..context()
        };
        assert_eq!(
            step(&mut cpu, &mut memory, EFER_LMA, bad),
            Ok(Step::InvalidState)
        );
        assert!(memory.fetches.is_empty());
        assert_eq!(
            step(&mut cpu, &mut memory, EFER_LMA, context()),
            Ok(Step::Retired)
        );
        assert_eq!(memory.fetches, [(0x1000, context())]);
        assert_eq!(cpu.rip, 0x2001);
    }

    #[test]
    fn sti_shadow_ends_only_after_retirement() {
        use crate::StiShadow;

        for bytes in [
            &[0x40][..],
            &[0x48][..],
            &[0x90][..],
            &[0xb8, 1, 2, 3, 4][..],
        ] {
            let mut cpu = state(0x1000, 0x100, 0x20);
            cpu.sti_shadow = Some(StiShadow::Blocking);
            let mut memory = Memory {
                base: 0x1020,
                bytes: bytes.to_vec(),
                fetches: vec![],
            };
            assert_eq!(
                step(&mut cpu, &mut memory, EFER_LMA, context()),
                Ok(Step::Retired)
            );
            assert_eq!(cpu.sti_shadow, Some(StiShadow::Clear));
        }
        for (limit, bytes, expected) in [
            (0x20, &[0xb8][..], Err(gp())),
            (
                0x24,
                &[0xb8][..],
                Err(MemoryError::Architectural(ArchitecturalFault {
                    vector: 14,
                    error_code: Some(0x14),
                    linear_address: Some(0x1021),
                })),
            ),
            (0x24, &[0x0f][..], Ok(Step::Unsupported { opcode: 0x0f })),
        ] {
            let mut cpu = state(0x1000, limit, 0x20);
            cpu.sti_shadow = Some(StiShadow::Blocking);
            let before = cpu.clone();
            let mut memory = Memory {
                base: 0x1020,
                bytes: bytes.to_vec(),
                fetches: vec![],
            };
            let result = step(&mut cpu, &mut memory, EFER_LMA, context());
            assert_eq!(result, expected);
            assert_eq!(cpu, before);
        }
        let mut cpu = state(0x1000, 0x100, 0x20);
        cpu.sti_shadow = Some(StiShadow::Blocking);
        let before = cpu.clone();
        let mut memory = Memory {
            base: 0x1020,
            bytes: vec![0x90],
            fetches: vec![],
        };
        assert_eq!(
            step(&mut cpu, &mut memory, 0, context()),
            Ok(Step::InvalidState)
        );
        assert_eq!(cpu, before);
        assert!(memory.fetches.is_empty());
        for shadow in [None, Some(StiShadow::Clear)] {
            cpu.sti_shadow = shadow;
            assert_eq!(
                step(&mut cpu, &mut memory, EFER_LMA, context()),
                Ok(Step::Retired)
            );
            assert_eq!(cpu.sti_shadow, shadow);
            cpu.rip = 0x20;
        }
    }
}
