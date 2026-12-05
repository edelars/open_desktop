//! Compatibility mode (32-bit code under IA-32e, CPL3) through the shared decoder and executor,
//! against the Intel SDM: the 32-bit stack and near-transfer forms, strings, segment-relative
//! operands, 32-bit register writes, the refusal of the forms that are not modeled, and the far JMP
//! (Vol. 2A "JMP", Vol. 3 §3.4.5, §5.3.1, §5.4).

mod cpl3_sweep;

use cpl3_sweep::{
    Cells, DATA, FS_BASE, GDT, STACK_PAGE, SweepMemory, USER_CODE32, USER_CODE64, machine, set,
};
use od_isa::compatibility32::FarJumpTarget;
use od_isa::execute::{RunConfig, RunExit, run_with_cpl3_profile_set};
use od_isa::long_decode::{DecodeError, Operation};
use od_isa::{
    AccessContext, AccessOrigin, ArchitecturalFault, CodeSegmentDescriptorCache, InstructionMode,
    LongModeState, PrivilegeLevel, Register,
};

const RIP: u64 = cpl3_sweep::RIP;
const ESP: u64 = STACK_PAGE + 0x800;

fn compat_machine() -> (LongModeState, SweepMemory) {
    let (mut state, memory) = machine(3, 0, cpl3_sweep::CR4);
    state.cs_selector = Some(0x23);
    state.cs_cache = Some(CodeSegmentDescriptorCache {
        base: 0,
        limit: u32::MAX,
        access: 0xfb,
        flags: 0xc,
    });
    state.gpr[Register::Rsp as usize] = ESP;
    (state, memory)
}

struct Out {
    state: LongModeState,
    memory: SweepMemory,
    cells: Cells,
    exit: RunExit,
    retired: u64,
    defined: u64,
}

fn context_of(state: &LongModeState) -> AccessContext {
    AccessContext {
        mode: if state.cs_cache.is_some_and(|cs| cs.flags & 2 == 0) {
            InstructionMode::Compatibility32
        } else {
            InstructionMode::Long64
        },
        privilege: PrivilegeLevel::Ring3,
        origin: AccessOrigin::Explicit,
    }
}

/// Runs `budget` instructions of `code` at RIP; a stop at a mode boundary (a far JMP) goes on in
/// the mode of the new code segment, as the machine loop does.
fn run(state: LongModeState, memory: SweepMemory, code: &[u8], budget: u64) -> Out {
    run_with(state, memory, code, budget, Cells::new(), true)
}

/// [`run`] on the given cells, with the `iretq_compatibility32` opt-in of the set on or off.
fn run_with(
    mut state: LongModeState,
    mut memory: SweepMemory,
    code: &[u8],
    budget: u64,
    cells: Cells,
    opt_in: bool,
) -> Out {
    memory.put(state.rip, code);
    let set = set(&cells);
    let set = if opt_in {
        set.with_iretq_compatibility32()
    } else {
        set
    };
    let mut retired = 0;
    let mut defined = od_isa::INTEGER_FLAGS;
    let exit = loop {
        let context = context_of(&state);
        let result = run_with_cpl3_profile_set(
            &mut state,
            &mut memory,
            RunConfig {
                instruction_budget: budget - retired,
                stop_rip: None,
                context,
            },
            defined,
            &set,
            None,
            || false,
        )
        .unwrap();
        retired += result.instructions_executed;
        defined = result.rflags_defined;
        let od_isa::Cpl0ProfileSetExit::Run(exit) = result.exit else {
            panic!("the CPL3 entry returned {:?}", result.exit);
        };
        if exit == RunExit::StopAddress && retired < budget {
            continue;
        }
        break exit;
    };
    Out {
        state,
        memory,
        cells,
        exit,
        retired,
        defined,
    }
}

fn run_default(code: &[u8], budget: u64) -> Out {
    let (state, memory) = compat_machine();
    run(state, memory, code, budget)
}

fn reg(out: &Out, register: Register) -> u64 {
    out.state.gpr[register as usize]
}

fn dword(out: &Out, address: u64) -> u32 {
    u32::from_le_bytes(out.memory.peek(address, 4).unwrap().try_into().unwrap())
}

fn fault(vector: u8, error_code: Option<u32>) -> RunExit {
    RunExit::Fault(ArchitecturalFault {
        vector,
        error_code,
        linear_address: None,
    })
}

fn decode(bytes: &[u8]) -> Result<od_isa::long_decode::Instruction, DecodeError> {
    let (_, mut memory) = compat_machine();
    memory.put(RIP, bytes);
    memory.put(RIP + bytes.len() as u64, &[0x90; 16]);
    od_isa::long_decode::decode(
        &mut memory,
        RIP,
        AccessContext {
            mode: InstructionMode::Compatibility32,
            privilege: PrivilegeLevel::Ring3,
            origin: AccessOrigin::Explicit,
        },
    )
}

// ---- the decoder ------------------------------------------------------------------------------

#[test]
fn bytes_40_to_4f_are_inc_and_dec_not_rex() {
    // SDM Vol. 2A "INC"/"DEC": 40+rd and 48+rd outside 64-bit mode.
    let out = run_default(&[0x41, 0x49, 0x4b], 3);
    assert_eq!(out.retired, 3);
    assert_eq!(out.state.rip, RIP + 3);
    // ECX incremented then decremented, EBX decremented.
    assert_eq!(
        reg(&out, Register::Rcx) as u32,
        cpl3_sweep::gpr_value(1) as u32
    );
    assert_eq!(
        reg(&out, Register::Rbx) as u32,
        (cpl3_sweep::gpr_value(3) as u32).wrapping_sub(1)
    );
    // 66 41: INC CX leaves the upper bits of ECX.
    let (mut state, memory) = compat_machine();
    state.gpr[Register::Rcx as usize] = 0xffff_ffff_1234_ffff;
    let out = run(state, memory, &[0x66, 0x41], 1);
    assert_eq!(reg(&out, Register::Rcx), 0xffff_ffff_1234_0000);
}

#[test]
fn a_32_bit_register_write_zeroes_the_upper_half() {
    // SDM Vol. 1 §3.4.1.1: in 64-bit mode (and its compatibility sub-mode) a 32-bit result clears
    // bits 63:32 of the destination.
    let (mut state, memory) = compat_machine();
    state.gpr[Register::Rax as usize] = 0xaaaa_bbbb_cccc_dddd;
    state.gpr[Register::Rcx as usize] = 0x1111_2222_3333_4444;
    // MOV EAX, ECX
    let out = run(state, memory, &[0x8b, 0xc1], 1);
    assert_eq!(reg(&out, Register::Rax), 0x3333_4444);
}

#[test]
fn address_size_prefix_and_unmodeled_opcodes_are_unsupported_without_change() {
    for code in [
        &[0x67, 0x8b, 0x00][..],            // 16-bit addressing
        &[0x0f, 0x05],                      // SYSCALL is not a compatibility-mode instruction here
        &[0x63, 0xc0],                      // ARPL, not MOVSXD
        &[0x06],                            // PUSH ES
        &[0xce],                            // INTO
        &[0x9a, 0, 0, 0, 0, 0x33, 0],       // far CALL
        &[0xff, 0x1d, 0, 0, 0x50, 0],       // far CALL m16:32
        &[0x64, 0xff, 0x2d, 0, 0, 0x50, 0], // far JMP with a segment override
        &[0xcf],                            // IRETD
        &[0x8e, 0xd8],                      // MOV DS, AX
        &[0xc8, 0x10, 0, 1],                // ENTER with nesting level 1
        &[0x0f, 0x01, 0x00],                // SGDT
    ] {
        let (state, memory) = compat_machine();
        let before = state.clone();
        let out = run(state, memory, code, 1);
        assert!(
            matches!(out.exit, RunExit::Unsupported { .. }),
            "{code:02x?}: {:?}",
            out.exit
        );
        assert_eq!(out.retired, 0, "{code:02x?}");
        assert_eq!(out.state, before, "{code:02x?}");
    }
}

#[test]
fn the_far_jmp_forms_decode_in_both_modes() {
    let direct = decode(&[0xea, 0x09, 0x70, 0xe4, 0x76, 0x33, 0x00]).unwrap();
    assert_eq!(direct.length, 7);
    assert_eq!(
        direct.operation,
        Operation::FarJump(FarJumpTarget::Direct {
            selector: 0x33,
            offset: 0x76e4_7009,
        })
    );
    // FF /5 memory: m16:32 in compatibility mode.
    let memory = decode(&[0xff, 0x2d, 0x00, 0x00, 0x50, 0x00]).unwrap();
    assert!(matches!(
        memory.operation,
        Operation::FarJump(FarJumpTarget::Memory {
            offset_size: od_isa::OperandSize::Dword,
            ..
        })
    ));
    assert_eq!(memory.length, 6);
    // The register form is invalid and is not a far JMP.
    assert!(!matches!(
        decode(&[0xff, 0xe8]).map(|insn| insn.operation),
        Ok(Operation::FarJump(_))
    ));
    // 64-bit mode: m16:32 without REX.W, m16:64 with it; `EA` is invalid there.
    let long = |bytes: &[u8]| {
        let (_, mut memory) = compat_machine();
        memory.put(RIP, bytes);
        memory.put(RIP + bytes.len() as u64, &[0x90; 16]);
        od_isa::long_decode::decode(
            &mut memory,
            RIP,
            AccessContext {
                mode: InstructionMode::Long64,
                privilege: PrivilegeLevel::Ring3,
                origin: AccessOrigin::Explicit,
            },
        )
    };
    for (bytes, size) in [
        (&[0xff, 0x2e][..], od_isa::OperandSize::Dword),
        (&[0x41, 0xff, 0x2e], od_isa::OperandSize::Dword),
        (&[0x48, 0xff, 0x2e], od_isa::OperandSize::Qword),
        (&[0x49, 0xff, 0x6e, 0x08], od_isa::OperandSize::Qword),
    ] {
        let decoded = long(bytes).unwrap();
        assert_eq!(decoded.length as usize, bytes.len(), "{bytes:02x?}");
        assert!(
            matches!(
                decoded.operation,
                Operation::FarJump(FarJumpTarget::Memory { offset_size, .. }) if offset_size == size
            ),
            "{bytes:02x?}: {:?}",
            decoded.operation
        );
    }
    // The register form, and the forms with a prefix the decoder does not take, are not far JMPs.
    for bytes in [
        &[0xff, 0xee][..],
        &[0x66, 0xff, 0x2e],
        &[0x64, 0xff, 0x2e],
        &[0x67, 0xff, 0x2e],
        &[0xf0, 0xff, 0x2e],
    ] {
        assert!(
            !matches!(
                long(bytes).map(|insn| insn.operation),
                Ok(Operation::FarJump(_))
            ),
            "{bytes:02x?}"
        );
    }
}

// ---- the stack and near transfers ---------------------------------------------------------------

#[test]
fn push_pop_and_the_esp_cases() {
    let (mut state, memory) = compat_machine();
    state.gpr[Register::Rax as usize] = 0x1122_3344_5566_7788;
    state.gpr[Register::Rsp as usize] = 0x7777_0000_0000_0000 | ESP;
    // PUSH EAX; PUSH ESP; POP EBX; POP ECX  (ESP in the high half is dropped by 32-bit stack ops)
    let out = run(state, memory, &[0x50, 0x54, 0x5b, 0x59], 4);
    assert_eq!(out.retired, 4);
    assert_eq!(dword(&out, ESP - 4), 0x5566_7788);
    // PUSH ESP pushes the value before the push.
    assert_eq!(reg(&out, Register::Rbx), ESP - 4);
    assert_eq!(reg(&out, Register::Rcx), 0x5566_7788);
    assert_eq!(reg(&out, Register::Rsp), ESP);
}

#[test]
fn pop_esp_leaves_the_popped_value() {
    let (state, mut memory) = compat_machine();
    memory.put(ESP, &0x0060_0f00u32.to_le_bytes());
    let out = run(state, memory, &[0x5c], 1);
    assert_eq!(reg(&out, Register::Rsp), 0x0060_0f00);
}

#[test]
fn push_immediate_and_memory_forms() {
    // PUSH imm8 (sign-extended), PUSH imm32, PUSH dword [DATA]
    let (state, mut memory) = compat_machine();
    memory.put(DATA, &0xcafe_f00du32.to_le_bytes());
    let code = [
        0x6a, 0xfe, 0x68, 0x78, 0x56, 0x34, 0x12, 0xff, 0x35, 0x00, 0x00, 0x50, 0x00,
    ];
    let out = run(state, memory, &code, 3);
    assert_eq!(out.retired, 3);
    assert_eq!(dword(&out, ESP - 4), 0xffff_fffe);
    assert_eq!(dword(&out, ESP - 8), 0x1234_5678);
    assert_eq!(dword(&out, ESP - 12), 0xcafe_f00d);
    assert_eq!(reg(&out, Register::Rsp), ESP - 12);
}

#[test]
fn pop_to_memory_addresses_with_the_incremented_esp() {
    // POP dword [ESP+4]: SDM Vol. 2B "POP": the destination is computed after ESP is incremented.
    let (state, mut memory) = compat_machine();
    memory.put(ESP, &0xdead_beefu32.to_le_bytes());
    let out = run(state, memory, &[0x8f, 0x44, 0x24, 0x04], 1);
    assert_eq!(dword(&out, ESP + 8), 0xdead_beef);
    assert_eq!(reg(&out, Register::Rsp), ESP + 4);
}

#[test]
fn call_ret_leave_and_enter() {
    // CALL +5 (to RIP+10), at the target: ENTER 8,0; LEAVE; RET
    let (state, memory) = compat_machine();
    let mut code = vec![0xe8, 0x05, 0x00, 0x00, 0x00, 0x90, 0x90, 0x90, 0x90, 0x90];
    code.extend_from_slice(&[0xc8, 0x08, 0x00, 0x00, 0xc9, 0xc3]);
    let out = run(state, memory, &code, 4);
    assert_eq!(out.retired, 4);
    assert_eq!(dword(&out, ESP - 4), (RIP + 5) as u32);
    // After CALL, ENTER and LEAVE the ESP is that of the call; RET pops the return address.
    let out2 = run(compat_machine().0, compat_machine().1, &code, 4);
    assert_eq!(out2.state.rip, RIP + 5);
    assert_eq!(reg(&out2, Register::Rsp), ESP);
}

#[test]
fn ret_imm16_releases_the_arguments() {
    let (state, mut memory) = compat_machine();
    memory.put(ESP, &((RIP + 0x40) as u32).to_le_bytes());
    let out = run(state, memory, &[0xc2, 0x0c, 0x00], 1);
    assert_eq!(out.state.rip, RIP + 0x40);
    assert_eq!(reg(&out, Register::Rsp), ESP + 4 + 12);
}

#[test]
fn pushad_and_popad_are_inverse_and_pop_skips_esp() {
    let (state, memory) = compat_machine();
    let before = state.clone();
    let out = run(state, memory, &[0x60, 0x61], 2);
    assert_eq!(out.retired, 2);
    for register in [
        Register::Rax,
        Register::Rcx,
        Register::Rdx,
        Register::Rbx,
        Register::Rbp,
        Register::Rsi,
        Register::Rdi,
    ] {
        assert_eq!(
            reg(&out, register) as u32,
            before.gpr[register as usize] as u32
        );
    }
    assert_eq!(reg(&out, Register::Rsp), ESP);
    // The image: EAX at the highest address, EDI at the lowest, ESP as it was before PUSHAD.
    assert_eq!(dword(&out, ESP - 4), before.gpr[0] as u32);
    assert_eq!(dword(&out, ESP - 20), ESP as u32);
    assert_eq!(dword(&out, ESP - 32), before.gpr[7] as u32);
}

#[test]
fn pushfd_clears_rf_and_popfd_follows_the_cpl3_rules() {
    // PUSHFD stores EFLAGS with VM and RF clear; POPFD at CPL 3 and IOPL 0 does not load IF or
    // IOPL, does load the status flags, DF, NT, AC and ID, and clears RF (SDM Vol. 2B "POPF").
    let (mut state, memory) = compat_machine();
    state.rflags |= 1 << 16; // RF
    let out = run(state, memory, &[0x9c], 1);
    assert_eq!(dword(&out, ESP - 4) & (1 << 16), 0);
    assert_ne!(dword(&out, ESP - 4) & (1 << 9), 0);

    let (state, mut memory) = compat_machine();
    let image = (1 << 0) | (1 << 6) | (1 << 10) | (1 << 14) | (1 << 21) | (3 << 12) | (1 << 17);
    memory.put(ESP, &(image as u32).to_le_bytes());
    let out = run(state, memory, &[0x9d], 1);
    let flags = out.state.rflags;
    assert_eq!(flags & 0x41, 0x41); // CF, ZF
    assert_ne!(flags & (1 << 10), 0); // DF
    assert_ne!(flags & (1 << 14), 0); // NT
    assert_ne!(flags & (1 << 21), 0); // ID
    assert_ne!(flags & (1 << 9), 0); // IF unchanged (set before, IOPL < 3)
    assert_eq!(flags & (3 << 12), 0); // IOPL unchanged
    assert_eq!(flags & (1 << 17), 0); // VM never
    assert_eq!(reg(&out, Register::Rsp), ESP + 4);
}

#[test]
fn a_pop_below_the_stack_fault_is_ss_and_leaves_the_state() {
    let (mut state, memory) = compat_machine();
    // Limit the stack segment: the byte at ESP is outside.
    state.ss_cache.as_mut().unwrap().limit = (ESP - 1) as u32;
    let before = state.clone();
    let out = run(state, memory, &[0x58], 1);
    assert_eq!(out.exit, fault(12, Some(0)));
    assert_eq!(out.state, before);
    // A push below offset 0.
    let (mut state, memory) = compat_machine();
    state.gpr[Register::Rsp as usize] = 2;
    let before = state.clone();
    let out = run(state, memory, &[0x50], 1);
    assert_eq!(out.exit, fault(12, Some(0)));
    assert_eq!(out.state, before);
}

#[test]
fn jumps_branches_loops_and_jecxz_use_32_bit_targets() {
    // JMP +2 over two bytes; JE not taken (ZF clear), JNE taken; LOOP; JECXZ
    let code = [
        0xeb, 0x02, 0xcc, 0xcc, // JMP $+4
        0x74, 0x7f, // JE +0x7f: not taken
        0x75, 0x02, 0xcc, 0xcc, // JNE $+4: taken
        0xb9, 0x03, 0x00, 0x00, 0x00, // MOV ECX, 3
        0x40, 0xe2, 0xfd, // INC EAX; LOOP back to INC EAX
        0xe3, 0x7f, // JECXZ: taken at ECX = 0
    ];
    let (mut state, memory) = compat_machine();
    state.gpr[Register::Rax as usize] = 0;
    state.rflags &= !ZF;
    let out = run(state, memory, &code, 11);
    assert_eq!(out.exit, RunExit::InstructionBudgetExhausted);
    assert_eq!(reg(&out, Register::Rax), 3);
    assert_eq!(reg(&out, Register::Rcx), 0);
    assert_eq!(out.state.rip, RIP + 0x14 + 0x7f);
}

const ZF: u64 = 1 << 6;

/// EIP is 32 bits wide and the flat code segment has the limit 0xFFFFFFFF: `EIP + rel` wraps modulo
/// 2^32 (SDM Vol. 2, JMP/CALL), the end of an instruction at the top of 4 GiB leaves EIP at 0, and
/// an instruction with bytes on both sides of the boundary is not modeled.
#[test]
fn eip_wraps_modulo_2_pow_32_and_an_instruction_across_the_boundary_is_refused() {
    const TOP: u64 = 0xffff_f000;
    let at_top = |eip: u64, code: &[u8]| {
        let (mut state, mut memory) = compat_machine();
        memory.map(TOP, true, true);
        memory.map(0, true, true);
        // The bytes past 4 GiB are not stored (and a fetch of them never reaches the memory).
        let stored = ((1u64 << 32) - eip).min(code.len() as u64) as usize;
        memory.put(eip, &code[..stored]);
        state.rip = eip;
        (state, memory)
    };
    // JMP rel32 forward through the top: 0xfffffff5 + 0x40 = 0x35.
    let (state, memory) = at_top(0xffff_fff0, &[0xe9, 0x40, 0, 0, 0]);
    let out = run(state, memory, &[], 1);
    assert_eq!(out.retired, 1);
    assert_eq!(out.state.rip, 0x35);
    // CALL forward through the top pushes the wrapped-free return address below 4 GiB.
    let (state, memory) = at_top(0xffff_fff0, &[0xe8, 0x40, 0, 0, 0]);
    let out = run(state, memory, &[], 1);
    assert_eq!(out.retired, 1);
    assert_eq!(out.state.rip, 0x35);
    assert_eq!(reg(&out, Register::Rsp), ESP - 4);
    assert_eq!(dword(&out, ESP - 4), 0xffff_fff5);
    // The return address of a CALL that ends at the top of 4 GiB is 0.
    let (state, memory) = at_top(0xffff_fffb, &[0xe8, 0x10, 0, 0, 0]);
    let out = run(state, memory, &[], 1);
    assert_eq!(out.state.rip, 0x10);
    assert_eq!(dword(&out, ESP - 4), 0);
    // A backward target below 0 wraps to the top: 0x15 - 0x100 = 0xffffff15.
    let (mut low_state, mut low_memory) = compat_machine();
    low_state.rip = 0x10;
    low_memory.map(0, true, true);
    low_memory.put(0x10, &[0xe9, 0x00, 0xff, 0xff, 0xff]);
    let out = run(low_state, low_memory, &[], 1);
    assert_eq!(out.retired, 1);
    assert_eq!(out.state.rip, 0xffff_ff15);
    // A taken conditional branch wraps the same way (JE rel8 backwards from 0x2).
    let (mut state, memory) = at_top(0, &[0x74, 0x80]);
    state.rflags |= ZF;
    let out = run(state, memory, &[], 1);
    assert_eq!(out.state.rip, 0xffff_ff82);
    // An instruction that ends exactly at 4 GiB retires and the next fetch is at 0: the operation
    // of the compatibility executor (MOV EAX, imm32) and a shared one (INC EAX).
    let (state, mut memory) = at_top(0xffff_fffb, &[0xb8, 1, 0, 0, 0]);
    memory.put(0, &[0x90]);
    let out = run(state, memory, &[], 2);
    assert_eq!(out.retired, 2);
    assert_eq!(reg(&out, Register::Rax), 1);
    assert_eq!(out.state.rip, 1);
    let (state, mut memory) = at_top(0xffff_ffff, &[0x40]);
    memory.put(0, &[0x90]);
    let rax = state.gpr[Register::Rax as usize];
    let out = run(state, memory, &[], 2);
    assert_eq!(out.retired, 2);
    assert_eq!(reg(&out, Register::Rax), rax + 1);
    assert_eq!(out.state.rip, 1);
    // An instruction with a byte past 4 GiB is refused and changes nothing.
    let (state, memory) = at_top(0xffff_fffd, &[0xb8, 1, 0, 0, 0]);
    let before = state.clone();
    let out = run(state, memory, &[], 1);
    assert!(
        matches!(out.exit, RunExit::Unsupported { .. }),
        "{:?}",
        out.exit
    );
    assert_eq!(out.retired, 0);
    assert_eq!(out.state, before);
    // A RIP above 4 GiB is not a compatibility-mode state: refused before the fetch.
    let (mut state, memory) = compat_machine();
    state.rip = (1 << 32) + 0x10;
    let before = state.clone();
    let out = run(state, memory, &[], 1);
    assert!(
        matches!(out.exit, RunExit::Unsupported { .. }),
        "{:?}",
        out.exit
    );
    assert_eq!(out.retired, 0);
    assert_eq!(out.state, before);
    assert_eq!(out.memory.fetches, 0);
    // A data access wider than a byte that crosses 0xFFFFFFFF is a limit fault (no wrap).
    let (state, memory) = compat_machine();
    let before = state.clone();
    let out = run(state, memory, &[0xa1, 0xff, 0xff, 0xff, 0xff], 1);
    assert_eq!(out.exit, fault(13, Some(0)));
    assert_eq!(out.state, before);
}

#[test]
fn a_code_segment_that_is_not_flat_is_refused_before_any_fetch() {
    // Compatibility mode models a flat CS only: a non-zero base, or a limit below 4 GiB.
    for (base, limit) in [
        (0x1000u64, u32::MAX),
        (0, 0x000f_ffff),
        (0x2000, 0x0fff_ffff),
    ] {
        let (mut state, memory) = compat_machine();
        let cs = state.cs_cache.as_mut().unwrap();
        cs.base = base;
        cs.limit = limit;
        // The code page is not mapped: a fetch would be a page fault, so the refusal comes first.
        state.rip = 0x7000_0000;
        let before = state.clone();
        let out = run(state, memory, &[], 1);
        assert!(
            matches!(out.exit, RunExit::Unsupported { .. }),
            "{base:#x} {limit:#x}: {:?}",
            out.exit
        );
        assert_eq!(out.retired, 0);
        assert_eq!(out.state, before, "{base:#x} {limit:#x}");
        assert_eq!(out.memory.fetches, 0, "{base:#x} {limit:#x}");
    }
}

#[test]
fn indirect_call_and_jmp_through_registers_and_memory() {
    let (mut state, mut memory) = compat_machine();
    state.gpr[Register::Rax as usize] = RIP + 0x40;
    memory.put(DATA, &((RIP + 0x80) as u32).to_le_bytes());
    // CALL EAX; at +0x40: JMP dword [DATA]
    memory.put(RIP + 0x40, &[0xff, 0x25, 0x00, 0x00, 0x50, 0x00]);
    let out = run(state, memory, &[0xff, 0xd0], 2);
    assert_eq!(out.state.rip, RIP + 0x80);
    assert_eq!(dword(&out, ESP - 4), (RIP + 2) as u32);
}

// ---- strings ----------------------------------------------------------------------------------

#[test]
fn rep_movsd_stosb_and_the_direction_flag() {
    let (mut state, mut memory) = compat_machine();
    for index in 0..4u32 {
        memory.put(DATA + 4 * u64::from(index), &(0x1000 + index).to_le_bytes());
    }
    state.gpr[Register::Rsi as usize] = DATA;
    state.gpr[Register::Rdi as usize] = DATA + 0x100;
    state.gpr[Register::Rcx as usize] = 4;
    // REP MOVSD
    let out = run(state, memory, &[0xf3, 0xa5], 1);
    assert_eq!(out.retired, 1);
    for index in 0..4u64 {
        assert_eq!(dword(&out, DATA + 0x100 + 4 * index), 0x1000 + index as u32);
    }
    assert_eq!(reg(&out, Register::Rcx), 0);
    assert_eq!(reg(&out, Register::Rsi), DATA + 16);
    assert_eq!(reg(&out, Register::Rdi), DATA + 0x110);

    // STD; REP STOSB writes downwards.
    let (mut state, memory) = compat_machine();
    state.gpr[Register::Rax as usize] = 0xab;
    state.gpr[Register::Rdi as usize] = DATA + 0x20;
    state.gpr[Register::Rcx as usize] = 3;
    let out = run(state, memory, &[0xfd, 0xf3, 0xaa], 2);
    assert_eq!(out.memory.peek(DATA + 0x1e, 3).unwrap(), vec![0xab; 3]);
    assert_eq!(reg(&out, Register::Rdi), DATA + 0x1d);
}

#[test]
fn repe_cmpsb_and_repne_scasb_stop_on_the_condition() {
    let (mut state, mut memory) = compat_machine();
    memory.put(DATA, b"abcdX");
    memory.put(DATA + 0x100, b"abcdY");
    state.gpr[Register::Rsi as usize] = DATA;
    state.gpr[Register::Rdi as usize] = DATA + 0x100;
    state.gpr[Register::Rcx as usize] = 5;
    let out = run(state, memory, &[0xf3, 0xa6], 1);
    // The fifth comparison differs: ECX counts it, ZF is clear.
    assert_eq!(reg(&out, Register::Rcx), 0);
    assert_eq!(out.state.rflags & ZF, 0);
    assert_eq!(reg(&out, Register::Rsi), DATA + 5);

    let (mut state, mut memory) = compat_machine();
    memory.put(DATA, b"hello\0");
    state.gpr[Register::Rax as usize] = 0;
    state.gpr[Register::Rdi as usize] = DATA;
    state.gpr[Register::Rcx as usize] = 100;
    let out = run(state, memory, &[0xf2, 0xae], 1);
    assert_ne!(out.state.rflags & ZF, 0);
    assert_eq!(reg(&out, Register::Rdi), DATA + 6);
    assert_eq!(reg(&out, Register::Rcx), 94);
}

#[test]
fn a_repeated_string_with_a_zero_count_changes_nothing_but_eip() {
    let (mut state, memory) = compat_machine();
    state.gpr[Register::Rcx as usize] = 0;
    let rflags = state.rflags;
    let out = run(state, memory, &[0xf3, 0xa4], 1);
    assert_eq!(out.state.rip, RIP + 2);
    assert_eq!(out.state.rflags, rflags);
}

#[test]
fn a_string_fault_keeps_the_progress_of_the_completed_iterations() {
    let (mut state, mut memory) = compat_machine();
    memory.put(DATA, &[1, 2, 3, 4]);
    // The destination page after the first two bytes is absent.
    memory.absent(DATA + 0x1000);
    state.gpr[Register::Rsi as usize] = DATA;
    state.gpr[Register::Rdi as usize] = DATA + 0x1000 - 2;
    state.gpr[Register::Rcx as usize] = 4;
    let out = run(state, memory, &[0xf3, 0xa4], 1);
    assert!(matches!(
        out.exit,
        RunExit::Fault(ArchitecturalFault { vector: 14, .. })
    ));
    assert_eq!(out.state.rip, RIP);
    assert_eq!(reg(&out, Register::Rcx), 2);
    assert_eq!(reg(&out, Register::Rsi), DATA + 2);
    assert_eq!(reg(&out, Register::Rdi), DATA + 0x1000);
}

#[test]
fn xlat_uses_ebx_and_al() {
    let (mut state, mut memory) = compat_machine();
    memory.put(DATA + 5, &[0x77]);
    state.gpr[Register::Rbx as usize] = DATA;
    state.gpr[Register::Rax as usize] = 0x1234_5605;
    let out = run(state, memory, &[0xd7], 1);
    assert_eq!(reg(&out, Register::Rax), 0x1234_5677);
}

// ---- segments ---------------------------------------------------------------------------------

#[test]
fn an_fs_relative_load_adds_the_fs_base() {
    // MOV EAX, FS:[0x18] (`64 A1 18 00 00 00`) and MOV EBX, FS:[ECX+4] (`64 8B 59 04`).
    let (mut state, mut memory) = compat_machine();
    memory.map(FS_BASE, true, true);
    memory.put(FS_BASE + 0x18, &0x0bad_cafeu32.to_le_bytes());
    memory.put(FS_BASE + 0x24, &0x1234_5678u32.to_le_bytes());
    state.gpr[Register::Rcx as usize] = 0x20;
    let out = run(
        state,
        memory,
        &[0x64, 0xa1, 0x18, 0, 0, 0, 0x64, 0x8b, 0x59, 0x04],
        2,
    );
    assert_eq!(out.retired, 2);
    assert_eq!(reg(&out, Register::Rax), 0x0bad_cafe);
    assert_eq!(reg(&out, Register::Rbx), 0x1234_5678);
}

#[test]
fn an_fs_relative_indirect_call_is_the_wow64_gate() {
    // CALL DWORD PTR FS:[0xC0] (`64 FF 15 C0 00 00 00`).
    let (state, mut memory) = compat_machine();
    memory.map(FS_BASE, true, true);
    memory.put(FS_BASE + 0xc0, &((RIP + 0x200) as u32).to_le_bytes());
    let out = run(state, memory, &[0x64, 0xff, 0x15, 0xc0, 0, 0, 0], 1);
    assert_eq!(out.state.rip, RIP + 0x200);
    assert_eq!(dword(&out, ESP - 4), (RIP + 7) as u32);
}

#[test]
fn an_access_beyond_the_segment_limit_is_gp0_and_ss_for_the_stack() {
    // FS limit: the offset is beyond it.
    let (state, memory) = compat_machine();
    let before = state.clone();
    let out = run(state, memory, &[0x64, 0xa1, 0x00, 0x00, 0x10, 0x00], 1);
    assert_eq!(out.exit, fault(13, Some(0)));
    assert_eq!(out.state, before);
    // An EBP-based operand uses SS: its fault is #SS(0) (SDM Vol. 1 §3.7.4).
    let (mut state, memory) = compat_machine();
    state.ss_cache.as_mut().unwrap().limit = 0x0fff;
    state.gpr[Register::Rbp as usize] = 0x2000;
    let before = state.clone();
    let out = run(state, memory, &[0x8b, 0x45, 0x00], 1);
    assert_eq!(out.exit, fault(12, Some(0)));
    assert_eq!(out.state, before);
}

#[test]
fn a_null_data_segment_faults_on_use_only() {
    let (mut state, memory) = compat_machine();
    state.ds_selector = 0;
    let before = state.clone();
    // MOV EAX, [DATA] uses DS.
    let out = run(state.clone(), memory, &[0xa1, 0x00, 0x00, 0x50, 0x00], 1);
    assert_eq!(out.exit, fault(13, Some(0)));
    assert_eq!(out.state, before);
    // A register-only instruction does not.
    let memory = compat_machine().1;
    let out = run(state, memory, &[0x40], 1);
    assert_eq!(out.retired, 1);
}

#[test]
fn an_unmodeled_data_segment_is_unsupported_without_change() {
    // Expand-down, read-only and DPL 0 data segments are not modeled.
    for access in [0xf7u8, 0xf1, 0x93] {
        let (mut state, memory) = compat_machine();
        state.ds_cache.as_mut().unwrap().access = access;
        let before = state.clone();
        let out = run(state, memory, &[0xa1, 0x00, 0x00, 0x50, 0x00], 1);
        assert!(
            matches!(out.exit, RunExit::Unsupported { .. }),
            "{access:#x}"
        );
        assert_eq!(out.state, before);
    }
}

/// Every memory form that names a segment the model does not hold is refused before it runs, also
/// the SSE, MMX and SSSE3 forms whose source is a memory operand of their own kind.
#[test]
fn every_modrm_memory_form_with_an_unmodeled_data_segment_stops_without_change() {
    let forms: [&[u8]; 9] = [
        &[0x8b, 0x05],
        &[0x0f, 0x58, 0x05],
        &[0xf2, 0x0f, 0x59, 0x05],
        &[0x0f, 0x54, 0x05],
        &[0xf2, 0x0f, 0x2c, 0x05],
        &[0x0f, 0xfe, 0x05],
        &[0x66, 0x0f, 0x38, 0x00, 0x05],
        &[0x0f, 0x6f, 0x05],
        &[0xf2, 0x0f, 0x12, 0x05],
    ];
    for form in forms {
        let mut code = form.to_vec();
        code.extend_from_slice(&[0x00, 0x00, 0x50, 0x00]);
        assert!(decode(&code).is_ok(), "{code:02x?} does not decode");
        // Read-only DS (access 0xF1) is not modeled.
        let (mut state, memory) = compat_machine();
        state.ds_cache.as_mut().unwrap().access = 0xf1;
        let before = state.clone();
        let out = run(state, memory, &code, 1);
        assert!(
            matches!(out.exit, RunExit::Unsupported { .. }),
            "{code:02x?}: {:?}",
            out.exit
        );
        assert_eq!(out.retired, 0, "{code:02x?}");
        assert_eq!(out.state, before, "{code:02x?}");
    }
}

/// The address helpers do not turn a segment the model does not hold into a guest fault when an
/// instruction reaches them without the refusal of the step: a null segment is #GP(0), the other
/// shapes stop the run with a backend error.
#[test]
fn the_address_helper_stops_the_run_on_an_unmodeled_segment() {
    use od_isa::memory::MemoryError;
    let instruction = decode(&[0xa1, 0x00, 0x00, 0x50, 0x00]).unwrap();
    let Operation::Mov {
        src: od_isa::long_decode::Operand::Memory(operand),
        ..
    } = instruction.operation
    else {
        panic!("{:?}", instruction.operation);
    };
    let next = RIP + u64::from(instruction.length);
    let (mut state, _) = compat_machine();
    assert_eq!(operand.access_range_address_48(&state, next, 4), Ok(DATA));
    state.ds_cache.as_mut().unwrap().access = 0xf1;
    let error = operand
        .access_range_address_48(&state, next, 4)
        .unwrap_err();
    assert!(
        matches!(&error, MemoryError::Backend(text) if text.contains("Ds")),
        "{error:?}"
    );
    state.ds_selector = 0;
    assert_eq!(
        operand.access_range_address_48(&state, next, 4),
        Err(MemoryError::Architectural(ArchitecturalFault {
            vector: 13,
            error_code: Some(0),
            linear_address: None,
        }))
    );
}

/// A repeated operand-size prefix has the effect of one (SDM Vol. 2 §2.1.1); the alignment NOPs of
/// compilers use it.
#[test]
fn a_repeated_operand_size_prefix_is_one_prefix() {
    // `66 66 90` and the 11-byte `66 66 66 0F 1F 84 00 00000000`: NOPs that change only EIP.
    for code in [
        &[0x66u8, 0x66, 0x90][..],
        &[0x66, 0x66, 0x66, 0x0f, 0x1f, 0x84, 0x00, 0, 0, 0, 0][..],
    ] {
        assert_eq!(decode(code).unwrap().length as usize, code.len());
        let (state, memory) = compat_machine();
        let mut expected = state.clone();
        expected.rip += code.len() as u64;
        let out = run(state, memory, code, 1);
        assert_eq!(out.retired, 1, "{code:02x?}");
        assert_eq!(out.state, expected, "{code:02x?}");
    }
    // The multi-byte NOP with a segment override (`nopw %cs:0(%eax,%eax,1)`, the i686 alignment
    // padding) touches no memory: it runs whatever the segments are, also a CS override, a DS
    // that a memory access would be refused for, and with a repeated `66`.
    for code in [
        &[0x66u8, 0x2e, 0x0f, 0x1f, 0x84, 0x00, 0, 0, 0, 0][..],
        &[0x2e, 0x0f, 0x1f, 0x40, 0x00],
        &[0x66, 0x66, 0x2e, 0x0f, 0x1f, 0x84, 0x00, 0, 0, 0, 0],
    ] {
        for ds_access in [0xf3u8, 0xf1] {
            let (mut state, memory) = compat_machine();
            state.ds_cache.as_mut().unwrap().access = ds_access;
            state.ds_cache.as_mut().unwrap().limit = 0;
            let mut expected = state.clone();
            expected.rip += code.len() as u64;
            assert_eq!(decode(code).unwrap().length as usize, code.len());
            let out = run(state, memory, code, 1);
            assert_eq!(out.retired, 1, "{code:02x?} {ds_access:#x}");
            assert_eq!(out.state, expected, "{code:02x?} {ds_access:#x}");
        }
    }
    // `66 66 89 C8` is `66 89 C8` (MOV AX, CX): the upper half of EAX stays.
    let (mut state, memory) = compat_machine();
    state.gpr[Register::Rax as usize] = 0x1234_5678;
    state.gpr[Register::Rcx as usize] = 0xaaaa_bbbb;
    let (single_state, single_memory) = (state.clone(), compat_machine().1);
    let doubled = run(state, memory, &[0x66, 0x66, 0x89, 0xc8], 1);
    let single = run(single_state, single_memory, &[0x66, 0x89, 0xc8], 1);
    assert_eq!(reg(&doubled, Register::Rax), 0x1234_bbbb);
    assert_eq!(reg(&doubled, Register::Rax), reg(&single, Register::Rax));
    assert_eq!(doubled.state.rip, RIP + 4);
    // A repeat inside the shared decoder's forms too, with a segment override between the two.
    let (mut state, memory) = compat_machine();
    state.gpr[Register::Rbx as usize] = 0x1234_5678;
    let out = run(state, memory, &[0x66, 0x64, 0x66, 0x89, 0xd8], 1);
    assert_eq!(out.retired, 1);
    assert_eq!(out.state.rip, RIP + 5);
    // 14 prefixes and the opcode make 15 bytes: it runs. A 16th byte is the length limit.
    let mut fifteen = vec![0x66; 14];
    fifteen.push(0x90);
    let (state, memory) = compat_machine();
    let out = run(state, memory, &fifteen, 1);
    assert_eq!(out.retired, 1);
    assert_eq!(out.state.rip, RIP + 15);
    let mut sixteen = vec![0x66; 15];
    sixteen.push(0x90);
    let (state, memory) = compat_machine();
    let before = state.clone();
    let out = run(state, memory, &sixteen, 1);
    assert_eq!(out.exit, fault(13, Some(0)));
    assert_eq!(out.retired, 0);
    assert_eq!(out.state, before);
    // A shared-decoder form with 14 prefixes is 15 bytes too long by one.
    let mut long = vec![0x66; 14];
    long.extend_from_slice(&[0x89, 0xc8]);
    let (state, memory) = compat_machine();
    let before = state.clone();
    let out = run(state, memory, &long, 1);
    assert_eq!(out.exit, fault(13, Some(0)));
    assert_eq!(out.state, before);
    // The other prefix groups stay refused when repeated.
    for code in [
        &[0xf3u8, 0xf3, 0x90][..],
        &[0xf2, 0xf3, 0x90],
        &[0x64, 0x64, 0x90],
        &[0x67, 0x67, 0x90],
    ] {
        let (state, memory) = compat_machine();
        let before = state.clone();
        let out = run(state, memory, code, 1);
        assert!(
            matches!(out.exit, RunExit::Unsupported { .. }),
            "{code:02x?}: {:?}",
            out.exit
        );
        assert_eq!(out.state, before, "{code:02x?}");
    }
}

/// MOV r/m, Sreg (`8C /r`) stores the visible selector: 32 bits zero-extended into a register, 16
/// bits with `66`, always 16 bits to memory; Sreg 6 and 7 are #UD (SDM Vol. 2 "MOV").
#[test]
fn mov_from_a_segment_register_stores_the_selector() {
    let seed = 0x1234_5678_9abc_def0u64;
    let regs = |ds: u16| {
        let (mut state, memory) = compat_machine();
        state.gpr[Register::Rax as usize] = seed;
        state.ds_selector = ds;
        (state, memory)
    };
    // MOV EAX, DS: the upper half of the 64-bit register is cleared.
    let (state, memory) = regs(0x2b);
    let out = run(state, memory, &[0x8c, 0xd8], 1);
    assert_eq!(reg(&out, Register::Rax), 0x2b);
    assert_eq!(out.state.rip, RIP + 2);
    // MOV AX, DS keeps the rest of EAX.
    let (state, memory) = regs(0x2b);
    let out = run(state, memory, &[0x66, 0x8c, 0xd8], 1);
    assert_eq!(reg(&out, Register::Rax), 0x1234_5678_9abc_002b);
    assert_eq!(out.state.rip, RIP + 3);
    // Every segment register: ES, CS, SS, DS, FS, GS into EAX.
    for (sreg, expected) in [
        (0u8, 0x2bu64),
        (1, 0x23),
        (2, 0x2b),
        (3, 0x2b),
        (4, 0x53),
        (5, 0x2b),
    ] {
        let (state, memory) = regs(0x2b);
        let ss = state.ss_selector;
        let out = run(state, memory, &[0x8c, 0xc0 | (sreg << 3)], 1);
        let expected = if sreg == 2 {
            u64::from(ss.unwrap())
        } else {
            expected
        };
        assert_eq!(reg(&out, Register::Rax), expected, "sreg {sreg}");
    }
    // To memory: two bytes, with and without `66`; the neighbors stay.
    for code in [
        &[0x8c, 0x1d, 0x00, 0x00, 0x50, 0x00][..],
        &[0x66, 0x8c, 0x1d, 0x00, 0x00, 0x50, 0x00],
    ] {
        let (state, mut memory) = regs(0x2b);
        memory.put(DATA, &[0xaa; 8]);
        let before = state.clone();
        let out = run(state, memory, code, 1);
        assert_eq!(
            out.memory.peek(DATA, 8).unwrap(),
            [0x2b, 0, 0xaa, 0xaa, 0xaa, 0xaa, 0xaa, 0xaa]
        );
        assert_eq!(out.state.gpr, before.gpr, "{code:02x?}");
        assert_eq!(out.state.rflags, before.rflags);
        assert_eq!(out.state.rip, RIP + code.len() as u64);
    }
    // An FS override adds the FS base.
    let (mut state, mut memory) = regs(0x2b);
    memory.map(FS_BASE, true, true);
    state.fs_selector = 0x53;
    let out = run(state, memory, &[0x64, 0x8c, 0x25, 0x20, 0, 0, 0], 1);
    assert_eq!(out.memory.peek(FS_BASE + 0x20, 2).unwrap(), [0x53, 0]);
    // A faulting store changes nothing: DS limit.
    let (mut state, memory) = regs(0x2b);
    state.ds_cache.as_mut().unwrap().limit = 0xfff;
    let before = state.clone();
    let out = run(state, memory, &[0x8c, 0x1d, 0x00, 0x00, 0x50, 0x00], 1);
    assert_eq!(out.exit, fault(13, Some(0)));
    assert_eq!(out.state, before);
    // Sreg 6 and 7 are #UD; a REP prefix and a CS override are refused.
    for code in [&[0x8c, 0xf0][..], &[0x8c, 0xf8]] {
        let (state, memory) = regs(0x2b);
        let before = state.clone();
        let out = run(state, memory, code, 1);
        assert_eq!(out.exit, fault(6, None), "{code:02x?}: {:?}", out.exit);
        assert_eq!(out.state, before);
    }
    for code in [&[0xf3, 0x8c, 0xd8][..], &[0x2e, 0x8c, 0x1d, 0, 0, 0x50, 0]] {
        let (state, memory) = regs(0x2b);
        let before = state.clone();
        let out = run(state, memory, code, 1);
        assert!(
            matches!(out.exit, RunExit::Unsupported { .. }),
            "{code:02x?}: {:?}",
            out.exit
        );
        assert_eq!(out.state, before);
    }
}

#[test]
fn int3_and_int_imm8_decode_and_into_and_int1_are_refused() {
    assert_eq!(decode(&[0xcc]).unwrap().operation, Operation::Int3);
    let int = decode(&[0xcd, 0x2e]).unwrap();
    assert_eq!(int.operation, Operation::SoftwareInterrupt { vector: 0x2e });
    assert_eq!(int.length, 2);
    for code in [&[0xce][..], &[0xf1], &[0x66, 0xcc], &[0x2e, 0xcd, 0x2e]] {
        assert!(
            matches!(decode(code), Err(DecodeError::Unsupported { .. })),
            "{code:02x?}"
        );
    }
}

#[test]
fn a_nonzero_segment_base_is_added_to_the_offset() {
    let (mut state, mut memory) = compat_machine();
    state.ds_cache.as_mut().unwrap().base = 0x1000;
    memory.map(DATA + 0x1000, true, true);
    memory.put(DATA + 0x1000 + 8, &0x600d_f00du32.to_le_bytes());
    // MOV EAX, [DATA+8] with DS.base = 0x1000: the linear address is DATA + 0x1008.
    let code = [0xa1, 0x08, 0x00, 0x50, 0x00];
    let out = run(state, memory, &code, 1);
    assert_eq!(reg(&out, Register::Rax), 0x600d_f00d);
}

#[test]
fn the_absolute_form_has_no_rip_relative_meaning() {
    // MOV EAX, [disp32] (`8B 05 disp32`): in compatibility mode mod 00 / r/m 101 is an absolute
    // 32-bit address, not [RIP+disp32] (SDM Vol. 2A Table 2-2).
    let (state, mut memory) = compat_machine();
    memory.put(DATA + 0x10, &0x0102_0304u32.to_le_bytes());
    let out = run(state, memory, &[0x8b, 0x05, 0x10, 0x00, 0x50, 0x00], 1);
    assert_eq!(reg(&out, Register::Rax), 0x0102_0304);
}

// ---- the far JMP ------------------------------------------------------------------------------

#[test]
fn far_jmp_from_compatibility_mode_to_the_64_bit_code_segment() {
    // ISSUE-795: `EA 09 70 E4 76 33 00` from CS 0x23 with the 64-bit CS 0x33 in the GDT.
    let (mut state, mut memory) = compat_machine();
    memory.put_u64(GDT + 6 * 8, USER_CODE64);
    memory.put_u64(GDT + 4 * 8, USER_CODE32);
    memory.map(0x76e4_7000, true, false);
    memory.map(RIP + 0x1000, true, false);
    // The target: `jmp qword ptr [r15+0xf8]` (`41 FF A7 F8 00 00 00`), then a NOP page.
    memory.put(0x76e4_7009, &[0x41, 0xff, 0xa7, 0xf8, 0, 0, 0]);
    memory.put(RIP + 0x1000, &[0x90]);
    state.gpr[Register::R15 as usize] = DATA;
    memory.put_u64(DATA + 0xf8, RIP + 0x1000);
    let out = run(
        state,
        memory,
        &[0xea, 0x09, 0x70, 0xe4, 0x76, 0x33, 0x00],
        2,
    );
    assert_eq!(out.retired, 2);
    assert_eq!(out.state.cs_selector, Some(0x33));
    assert_eq!(out.state.rip, RIP + 0x1000);
    let cs = out.state.cs_cache.unwrap();
    assert_eq!((cs.flags & 2 != 0, cs.limit, cs.base), (true, u32::MAX, 0));
}

#[test]
fn far_jmp_from_64_bit_mode_back_to_compatibility_mode() {
    // `41 FF 2E`: JMP FAR [R14] with the m16:32 target 0x23:EIP (wow64cpu's return).
    let (mut state, mut memory) = machine(3, 0, cpl3_sweep::CR4);
    memory.put_u64(GDT + 4 * 8, USER_CODE32);
    state.gpr[Register::R14 as usize] = DATA;
    memory.put(DATA, &(RIP as u32 + 0x100).to_le_bytes());
    memory.put(DATA + 4, &0x23u16.to_le_bytes());
    // The NOP at the target runs in compatibility mode (INC EAX is 0x40 there, REX in 64-bit mode).
    memory.put(RIP + 0x100, &[0x40]);
    state.gpr[Register::Rax as usize] = 0xffff_ffff_0000_0001;
    let out = run(state, memory, &[0x41, 0xff, 0x2e], 2);
    assert_eq!(out.retired, 2);
    assert_eq!(out.state.cs_selector, Some(0x23));
    assert_eq!(out.state.cs_cache.unwrap().flags & 6, 4);
    assert_eq!(reg(&out, Register::Rax), 2);
}

#[test]
fn far_jmp_checks_in_the_order_of_the_sdm() {
    let selector_case = |selector: u16, descriptor: u64, offset: u32| {
        let (state, mut memory) = compat_machine();
        memory.put_u64(GDT + 7 * 8, descriptor);
        let mut code = vec![0xea];
        code.extend_from_slice(&offset.to_le_bytes());
        code.extend_from_slice(&selector.to_le_bytes());
        let before = state.clone();
        let out = run(state, memory, &code, 1);
        assert_eq!(out.state, before, "selector {selector:#x} {descriptor:#x}");
        out.exit
    };
    // A null selector is #GP(0).
    assert_eq!(selector_case(0, 0, 0), fault(13, Some(0)));
    assert_eq!(selector_case(3, 0, 0), fault(13, Some(0)));
    // An index beyond the GDT limit is #GP(selector).
    assert_eq!(selector_case(0x63, 0, 0), fault(13, Some(0x60)));
    // A data segment is #GP(selector).
    assert_eq!(
        selector_case(0x3b, cpl3_sweep::USER_DATA, 0),
        fault(13, Some(0x38))
    );
    // L = D = 1 is #GP(selector).
    let both = USER_CODE64 | (1 << 54);
    assert_eq!(selector_case(0x3b, both, 0), fault(13, Some(0x38)));
    // A nonconforming segment of DPL 0 is #GP(selector).
    let dpl0 = USER_CODE64 & !(3 << 45);
    assert_eq!(selector_case(0x3b, dpl0, 0), fault(13, Some(0x38)));
    // Not present is #NP(selector).
    let absent = USER_CODE64 & !(1 << 47);
    assert_eq!(selector_case(0x3b, absent, 0), fault(11, Some(0x38)));
    // A call gate or TSS descriptor is not modeled.
    let gate = 0x0000_ec00_0010_0000u64;
    assert!(matches!(
        selector_case(0x3b, gate, 0),
        RunExit::Unsupported { .. }
    ));
}

#[test]
fn far_jmp_sets_the_accessed_bit_after_the_checks() {
    let (state, mut memory) = compat_machine();
    let descriptor = USER_CODE64 & !(1 << 40);
    memory.put_u64(GDT + 7 * 8, descriptor);
    memory.map(RIP + 0x1000, true, false);
    memory.put(RIP + 0x1000, &[0x90]);
    let mut code = vec![0xea];
    code.extend_from_slice(&((RIP + 0x1000) as u32).to_le_bytes());
    code.extend_from_slice(&0x3bu16.to_le_bytes());
    let out = run(state, memory, &code, 1);
    assert_eq!(out.state.cs_selector, Some(0x3b));
    assert_ne!(out.memory.peek_u64(GDT + 7 * 8).unwrap() & (1 << 40), 0);
}

#[test]
fn far_jmp_memory_operand_faults_come_first() {
    // `FF 2D disp32` with the operand beyond the DS limit: #GP(0) before any descriptor access.
    let (mut state, memory) = compat_machine();
    state.ds_cache.as_mut().unwrap().limit = 0x1000;
    let before = state.clone();
    let out = run(state, memory, &[0xff, 0x2d, 0x00, 0x00, 0x50, 0x00], 1);
    assert_eq!(out.exit, fault(13, Some(0)));
    assert_eq!(out.state, before);
}

// ---- far JMP targets that are not modeled ------------------------------------------------------

#[test]
fn far_jmp_to_a_non_flat_or_16_bit_code_segment_is_unsupported() {
    // The model holds flat 32-bit targets only: other shapes are an honest refusal after the
    // faults the SDM orders before them, with the state and the descriptor untouched.
    let nonzero_base = (USER_CODE32 & !(1 << 40)) | (0x1000 << 16);
    let high_base = (USER_CODE32 & !(1 << 40)) | (0x01 << 56);
    let sixteen_bit = USER_CODE32 & !(1 << 40) & !(1 << 54);
    let small_limit = (USER_CODE32 & !0xffff & !(0xf << 48) & !(1 << 55) & !(1 << 40)) | 0xfff;
    for descriptor in [nonzero_base, high_base, sixteen_bit, small_limit] {
        let (state, mut memory) = compat_machine();
        memory.put_u64(GDT + 7 * 8, descriptor);
        let before = state.clone();
        let out = run(
            state,
            memory,
            &[0xea, 0x00, 0x20, 0x00, 0x00, 0x3b, 0x00],
            1,
        );
        assert!(
            matches!(out.exit, RunExit::Unsupported { .. }),
            "{descriptor:#x}: {:?}",
            out.exit
        );
        assert_eq!(out.state, before, "{descriptor:#x}");
        assert_eq!(out.memory.peek_u64(GDT + 7 * 8).unwrap(), descriptor);
    }
    // The faults ordered before the shape check still win: a not-present segment is #NP.
    let (state, mut memory) = compat_machine();
    memory.put_u64(GDT + 7 * 8, nonzero_base & !(1 << 47));
    let out = run(
        state,
        memory,
        &[0xea, 0x00, 0x20, 0x00, 0x00, 0x3b, 0x00],
        1,
    );
    assert_eq!(out.exit, fault(11, Some(0x38)));
}

// ---- the decoder refuses without reading past the refusal ------------------------------------

/// The decode of `bytes` at the end of a page whose next page is not present: the fetch of any
/// byte past the page is a page fault.
fn decode_at_page_end(bytes: &[u8]) -> Result<od_isa::long_decode::Instruction, DecodeError> {
    const PAGE: u64 = 0x80_0000;
    let (_, mut memory) = compat_machine();
    memory.map(PAGE, true, true);
    memory.absent(PAGE + 0x1000);
    let at = PAGE + 0x1000 - bytes.len() as u64;
    memory.put(at, bytes);
    od_isa::long_decode::decode(
        &mut memory,
        at,
        AccessContext {
            mode: InstructionMode::Compatibility32,
            privilege: PrivilegeLevel::Ring3,
            origin: AccessOrigin::Explicit,
        },
    )
}

#[test]
fn a_refusal_reads_no_byte_beyond_the_one_that_decides_it() {
    for bytes in [
        &[0x0f, 0xa1][..],   // POP FS
        &[0x0f, 0x05],       // SYSCALL
        &[0x67],             // 16-bit addressing
        &[0xf3, 0xf3],       // a repeated REP prefix
        &[0x06],             // PUSH ES
        &[0x2e, 0x40],       // INC with a segment prefix
        &[0x2e, 0x50],       // PUSH with a segment prefix
        &[0xff, 0x1d],       // far CALL m16:32: the ModR/M byte decides
        &[0x8f, 0x08],       // POP /1 is invalid
        &[0x66, 0xd9, 0x20], // FLDENV with `66`: the 16-bit image
        &[0x2e, 0xff, 0xe0], // CS override on a register JMP
        &[0x2e, 0xff, 0x25], // CS override on a memory JMP: before the displacement
        &[0x2e, 0xff, 0x35], // CS override on a memory PUSH
        &[0x2e, 0xff, 0x15], // CS override on a memory CALL
    ] {
        let decoded = decode_at_page_end(bytes);
        assert!(
            matches!(decoded, Err(DecodeError::Unsupported { .. })),
            "{bytes:02x?}: {decoded:?}"
        );
    }
    // The `0F 01` group needs its third byte to be told from XGETBV and RDTSCP: that fetch is a
    // page fault here.
    let decoded = decode_at_page_end(&[0x0f, 0x01]);
    assert!(
        matches!(decoded, Err(DecodeError::Memory(_))),
        "0f 01: {decoded:?}"
    );
}

#[test]
fn prefixes_without_a_memory_operand_follow_the_branch_hint_and_notrack_rules() {
    // `2E`/`3E` before Jcc are branch hints.
    for code in [
        &[0x2e, 0x74, 0x02][..],
        &[0x3e, 0x75, 0x02],
        &[0x2e, 0x0f, 0x84, 0x02, 0, 0, 0],
        &[0x3e, 0x0f, 0x85, 0x02, 0, 0, 0],
    ] {
        let decoded = decode(code).unwrap();
        assert_eq!(decoded.length as usize, code.len(), "{code:02x?}");
        assert!(matches!(
            decoded.operation,
            Operation::Compat32(od_isa::compatibility32::CompatOperation::Branch { .. })
        ));
    }
    // NOTRACK (`3E`) before an indirect CALL or JMP through a register has no effect.
    for code in [&[0x3e, 0xff, 0xe0][..], &[0x3e, 0xff, 0xd0]] {
        let (mut state, memory) = compat_machine();
        state.gpr[Register::Rax as usize] = RIP + 0x40;
        let out = run(state, memory, code, 1);
        assert_eq!(out.retired, 1, "{code:02x?}");
        assert_eq!(out.state.rip, RIP + 0x40, "{code:02x?}");
    }
    // Other segment prefixes on a register form, and `3E` on a register PUSH, stay refused.
    for code in [
        &[0x2e, 0xff, 0xe0][..],
        &[0x26, 0xff, 0xd0],
        &[0x64, 0xff, 0xe0],
        &[0x3e, 0xff, 0xf0],
    ] {
        let (state, memory) = compat_machine();
        let before = state.clone();
        let out = run(state, memory, code, 1);
        assert!(
            matches!(out.exit, RunExit::Unsupported { .. }),
            "{code:02x?}: {:?}",
            out.exit
        );
        assert_eq!(out.state, before, "{code:02x?}");
    }
    // LEA takes any segment prefix; the segment is unused and unchecked.
    for prefix in [0x2e, 0x3e, 0x26, 0x36, 0x64, 0x65] {
        let (mut state, memory) = compat_machine();
        state.gpr[Register::Rcx as usize] = 0x1000;
        state.gs_base = 0x7ff0_0000_0000;
        state.ds_selector = 0;
        let out = run(state, memory, &[prefix, 0x8d, 0x41, 0x04], 1);
        assert_eq!(out.retired, 1, "{prefix:#x}: {:?}", out.exit);
        assert_eq!(reg(&out, Register::Rax), 0x1004, "{prefix:#x}");
        assert_eq!(out.state.rip, RIP + 4, "{prefix:#x}");
    }
}

// ---- segment prefixes on the stack and branch forms -------------------------------------------

#[test]
fn segment_prefixes_select_the_segment_of_the_stack_and_branch_forms() {
    // ES, SS and FS bases differ; each operand reads at its own segment.
    let cases: &[(u8, u64)] = &[(0x26, 0x1000), (0x36, 0x2000), (0x64, 0), (0x3e, 0x3000)];
    for &(prefix, base) in cases {
        let (mut state, mut memory) = compat_machine();
        state.es_cache.as_mut().unwrap().base = 0x1000;
        state.ss_cache.as_mut().unwrap().base = 0x2000;
        state.ds_cache.as_mut().unwrap().base = 0x3000;
        // The stack is addressed through SS: keep its linear address where it was.
        state.gpr[Register::Rsp as usize] = ESP - 0x2000;
        // The FS limit is small: its offset is small too.
        let displacement = if prefix == 0x64 { 0x40u32 } else { 0x0004_0000 };
        let linear = match prefix {
            0x64 => FS_BASE + u64::from(displacement),
            _ => base + u64::from(displacement),
        };
        memory.map(linear, true, true);
        let target = (RIP + 0x80) as u32;
        memory.put(linear, &target.to_le_bytes());
        let displacement = displacement.to_le_bytes();
        // JMP, CALL and PUSH through `prefix:[disp32]`.
        for (opcode, modrm) in [(0xff, 0x25u8), (0xff, 0x15), (0xff, 0x35)] {
            let mut code = vec![prefix, opcode, modrm];
            code.extend_from_slice(&displacement);
            let out = run(state.clone(), memory.clone(), &code, 1);
            assert_eq!(out.retired, 1, "{prefix:#x} {modrm:#x}: {:?}", out.exit);
            match modrm {
                0x25 => assert_eq!(out.state.rip, u64::from(target), "{prefix:#x} jmp"),
                0x15 => {
                    assert_eq!(out.state.rip, u64::from(target), "{prefix:#x} call");
                    assert_eq!(
                        dword(&out, ESP - 4),
                        (RIP + code.len() as u64) as u32,
                        "{prefix:#x} call"
                    );
                }
                _ => assert_eq!(dword(&out, ESP - 4), target, "{prefix:#x} push"),
            }
        }
        // POP to `prefix:[disp32]` stores at the segment too.
        let mut code = vec![prefix, 0x8f, 0x05];
        code.extend_from_slice(&displacement);
        let mut popped = memory.clone();
        popped.put(ESP, &0x1357_9bdfu32.to_le_bytes());
        let out = run(state.clone(), popped, &code, 1);
        assert_eq!(out.retired, 1, "{prefix:#x} pop: {:?}", out.exit);
        assert_eq!(dword(&out, linear), 0x1357_9bdf, "{prefix:#x} pop");
    }
}

#[test]
fn a_cs_override_on_the_stack_and_branch_forms() {
    // Reading code as data is not modeled: JMP, CALL and PUSH are refused without a change.
    for modrm in [0x25u8, 0x15, 0x35] {
        let (state, memory) = compat_machine();
        let before = state.clone();
        let out = run(state, memory, &[0x2e, 0xff, modrm, 0, 0, 0x50, 0], 1);
        assert!(
            matches!(out.exit, RunExit::Unsupported { .. }),
            "{modrm:#x}: {:?}",
            out.exit
        );
        assert_eq!(out.state, before, "{modrm:#x}");
    }
    // POP to CS:[disp32] writes through the code segment: #GP(0), and ESP is left alone.
    let (mut state, memory) = compat_machine();
    state.gpr[Register::Rsp as usize] = ESP;
    let before = state.clone();
    let out = run(state, memory, &[0x2e, 0x8f, 0x05, 0, 0, 0x50, 0], 1);
    assert_eq!(out.exit, fault(13, Some(0)));
    assert_eq!(out.state, before);
}

// ---- XCHG, LDMXCSR and STMXCSR ------------------------------------------------------------------

#[test]
fn xchg_with_memory_swaps_through_the_data_segment() {
    // DS.base 0x1000: `[ECX]` with ECX = DATA - 0x1000 names DATA, `[disp32]` with disp32 = DATA
    // names DATA + 0x1000 (the base is added once).
    for (code, at, value) in [
        (&[0x87, 0x01][..], DATA, 0xaabb_ccddu32),
        (&[0xf0, 0x87, 0x01], DATA, 0xaabb_ccdd),
        (
            &[0x87, 0x05, 0x00, 0x00, 0x50, 0x00],
            DATA + 0x1000,
            0x5566_7788,
        ),
        (
            &[0xf0, 0x87, 0x05, 0x00, 0x00, 0x50, 0x00],
            DATA + 0x1000,
            0x5566_7788,
        ),
    ] {
        let (mut state, mut memory) = compat_machine();
        state.ds_cache.as_mut().unwrap().base = 0x1000;
        state.gpr[Register::Rax as usize] = 0xffff_ffff_1111_2222;
        state.gpr[Register::Rcx as usize] = DATA - 0x1000;
        memory.map(DATA + 0x1000, true, true);
        memory.put(DATA, &0xaabb_ccddu32.to_le_bytes());
        memory.put(DATA + 0x1000, &0x5566_7788u32.to_le_bytes());
        let out = run(state, memory, code, 1);
        assert_eq!(out.retired, 1, "{code:02x?}: {:?}", out.exit);
        assert_eq!(reg(&out, Register::Rax), u64::from(value), "{code:02x?}");
        assert_eq!(dword(&out, at), 0x1111_2222, "{code:02x?}");
    }
    // The limit applies to the exchange.
    let (mut state, memory) = compat_machine();
    state.ds_cache.as_mut().unwrap().limit = 0x1000;
    let before = state.clone();
    let out = run(state, memory, &[0xf0, 0x87, 0x05, 0, 0, 0x50, 0], 1);
    assert_eq!(out.exit, fault(13, Some(0)));
    assert_eq!(out.state, before);
}

#[test]
fn ldmxcsr_and_stmxcsr_run_in_compatibility_mode() {
    // LDMXCSR [ECX] (`0F AE 11`), then STMXCSR [EDX] (`0F AE 1A`).
    let (mut state, mut memory) = compat_machine();
    state.gpr[Register::Rcx as usize] = DATA;
    state.gpr[Register::Rdx as usize] = DATA + 0x20;
    memory.put(DATA, &0x1f81u32.to_le_bytes());
    let out = run(state, memory, &[0x0f, 0xae, 0x11, 0x0f, 0xae, 0x1a], 2);
    assert_eq!(out.retired, 2, "{:?}", out.exit);
    assert_eq!(out.cells.fp.borrow().sse.mxcsr, 0x1f81);
    assert_eq!(dword(&out, DATA + 0x20), 0x1f81);
    // The segment base and the limit apply: LDMXCSR FS:[disp] and STMXCSR beyond the DS limit.
    let (state, mut memory) = compat_machine();
    memory.map(FS_BASE, true, true);
    memory.put(FS_BASE + 0x40, &0x1f80u32.to_le_bytes());
    let out = run(state, memory, &[0x64, 0x0f, 0xae, 0x15, 0x40, 0, 0, 0], 1);
    assert_eq!(out.retired, 1, "{:?}", out.exit);
    let (mut state, memory) = compat_machine();
    state.ds_cache.as_mut().unwrap().limit = 0x1000;
    let before = state.clone();
    let out = run(state, memory, &[0x0f, 0xae, 0x1d, 0, 0, 0x50, 0], 1);
    assert_eq!(out.exit, fault(13, Some(0)));
    assert_eq!(out.state, before);
}

// ---- SSE and x87 operands through the segment ----------------------------------------------------

#[test]
fn sse_memory_operands_add_the_fs_base_and_respect_its_limit() {
    // MOVSD XMM0, FS:[0x40] (`64 F2 0F 10 05 disp32`): the load.
    let (state, mut memory) = compat_machine();
    memory.map(FS_BASE, true, true);
    memory.put(FS_BASE + 0x40, &0x0123_4567_89ab_cdefu64.to_le_bytes());
    let out = run(
        state,
        memory,
        &[0x64, 0xf2, 0x0f, 0x10, 0x05, 0x40, 0, 0, 0],
        1,
    );
    assert_eq!(out.retired, 1, "{:?}", out.exit);
    assert_eq!(
        out.cells.fp.borrow().sse.xmm[0][..8],
        0x0123_4567_89ab_cdefu64.to_le_bytes()
    );
    // MOVSD FS:[0x80], XMM1 (`64 F2 0F 11 0D disp32`): the store.
    let (state, mut memory) = compat_machine();
    memory.map(FS_BASE, true, true);
    let out = run(
        state,
        memory,
        &[0x64, 0xf2, 0x0f, 0x11, 0x0d, 0x80, 0, 0, 0],
        1,
    );
    assert_eq!(out.retired, 1, "{:?}", out.exit);
    let xmm1 = out.cells.fp.borrow().sse.xmm[1];
    assert_eq!(out.memory.peek(FS_BASE + 0x80, 8).unwrap(), xmm1[..8]);
    // The FS limit (`PROCESSOR_LIMIT`) is respected by both: the last four bytes do not hold eight.
    let limit = cpl3_sweep::PROCESSOR_LIMIT as u32;
    for modrm in [0x05u8, 0x0d] {
        let opcode = if modrm == 0x05 { 0x10 } else { 0x11 };
        let (state, memory) = compat_machine();
        let before = state.clone();
        let mut code = vec![0x64, 0xf2, 0x0f, opcode, modrm];
        code.extend_from_slice(&(limit - 3).to_le_bytes());
        let out = run(state, memory, &code, 1);
        assert_eq!(out.exit, fault(13, Some(0)), "{opcode:#x}");
        assert_eq!(out.state, before);
    }
}

#[test]
fn x87_memory_operands_add_the_segment_base_and_respect_its_limit() {
    // FXSAVE FS:[0x100] (`64 0F AE 05 disp32`), then FXRSTOR from the same area: the image lands
    // at the FS base and loads back.
    let (state, mut memory) = compat_machine();
    memory.map(FS_BASE, true, true);
    let code = [
        0x64, 0x0f, 0xae, 0x05, 0x00, 0x01, 0, 0, // FXSAVE
        0x64, 0x0f, 0xae, 0x0d, 0x00, 0x01, 0, 0, // FXRSTOR
    ];
    memory.put(FS_BASE + 0x100, &[0xee; 512]);
    let out = run(state, memory, &code, 2);
    assert_eq!(out.retired, 2, "{:?}", out.exit);
    let image = out.memory.peek(FS_BASE + 0x100, 512).unwrap();
    let fcw = out.cells.fp.borrow().x87.control_word;
    assert_eq!(u16::from_le_bytes([image[0], image[1]]), fcw);
    // FXSAVE past the FS limit is #GP(0): the 512 bytes do not fit.
    let limit = cpl3_sweep::PROCESSOR_LIMIT as u32;
    let (state, memory) = compat_machine();
    let before = state.clone();
    let mut code = vec![0x64, 0x0f, 0xae, 0x05];
    code.extend_from_slice(&(limit - 0x100).to_le_bytes());
    let out = run(state, memory, &code, 1);
    assert_eq!(out.exit, fault(13, Some(0)));
    assert_eq!(out.state, before);
    // FILD m32int and FNSTCW m16 with the default segment use the DS base.
    let cells = Cells::new();
    cells.fp.borrow_mut().x87.tag_word = 0xffff;
    let (mut state, mut memory) = compat_machine();
    state.ds_cache.as_mut().unwrap().base = 0x1000;
    memory.map(DATA + 0x1000, true, true);
    memory.put(DATA + 0x1000 + 0x10, &7u32.to_le_bytes());
    let code = [
        0xdb, 0x05, 0x10, 0x00, 0x50, 0x00, // FILD DWORD PTR [DATA+0x10]
        0xd9, 0x3d, 0x20, 0x00, 0x50, 0x00, // FNSTCW [DATA+0x20]
    ];
    let out = run_with(state, memory, &code, 2, cells, true);
    assert_eq!(out.retired, 2, "{:?}", out.exit);
    let x87 = out.cells.fp.borrow().x87.clone();
    // ST(0) holds 7.0: exponent 0x4001, mantissa 0xE000_0000_0000_0000.
    assert_eq!(
        x87.registers[usize::from((x87.status_word >> 11) & 7)],
        [0, 0, 0, 0, 0, 0, 0, 0xe0, 0x01, 0x40]
    );
    assert_eq!(
        out.memory.peek(DATA + 0x1000 + 0x20, 2).unwrap(),
        x87.control_word.to_le_bytes()
    );
    // The data pointer of the FILD is the offset, not the linear address.
    assert_eq!(x87.data_pointer, DATA + 0x10);
    // Beyond the DS limit both are #GP(0).
    for code in [
        &[0xdb, 0x05, 0x00, 0x00, 0x50, 0x00][..],
        &[0xd9, 0x3d, 0x00, 0x00, 0x50, 0x00],
    ] {
        let cells = Cells::new();
        cells.fp.borrow_mut().x87.tag_word = 0xffff;
        let (mut state, memory) = compat_machine();
        state.ds_cache.as_mut().unwrap().limit = 0x1000;
        let before = state.clone();
        let out = run_with(state, memory, code, 1, cells, true);
        assert_eq!(out.exit, fault(13, Some(0)), "{code:02x?}");
        assert_eq!(out.state, before);
    }
}

// ---- strings: the work limit, 16-bit operands, the source segment, DF and partial progress -----

#[test]
fn a_repeated_string_stops_at_the_work_limit_and_resumes_where_it_was() {
    // REP STOSB with ECX = 2500 stores `REP_ITERATION_WORK_LIMIT` bytes per step.
    let limit = od_isa::execute::REP_ITERATION_WORK_LIMIT;
    let (mut state, memory) = compat_machine();
    state.gpr[Register::Rax as usize] = 0x7e;
    state.gpr[Register::Rdi as usize] = DATA;
    state.gpr[Register::Rcx as usize] = 2500;
    let mut out = run(state, memory, &[0xf3, 0xaa], 1);
    let mut steps = 0;
    while out.exit == RunExit::RepIterationBudgetExhausted {
        steps += 1;
        // Restartable at the same EIP, with the completed iterations committed.
        assert_eq!(out.retired, 0);
        assert_eq!(out.state.rip, RIP);
        assert_eq!(reg(&out, Register::Rcx), 2500 - steps * limit);
        assert_eq!(reg(&out, Register::Rdi), DATA + steps * limit);
        out = run(out.state, out.memory, &[], 1);
    }
    assert_eq!(steps, 2);
    assert_eq!(out.exit, RunExit::InstructionBudgetExhausted);
    assert_eq!(out.retired, 1);
    assert_eq!(out.state.rip, RIP + 2);
    assert_eq!(reg(&out, Register::Rcx), 0);
    assert_eq!(reg(&out, Register::Rdi), DATA + 2500);
    assert_eq!(out.memory.peek(DATA, 2500).unwrap(), vec![0x7e; 2500]);
    assert_eq!(
        out.memory.peek(DATA + 2500, 1).unwrap(),
        vec![pattern_byte(DATA + 2500)]
    );
}

fn pattern_byte(address: u64) -> u8 {
    cpl3_sweep::pattern(address)
}

#[test]
fn string_forms_with_a_16_bit_operand_size() {
    // `66 F3 A5`: REP MOVSW moves two bytes per iteration; `66 AB`: STOSW stores AX; `66 AD`:
    // LODSW loads AX and keeps the upper half of EAX; `66 A7`: CMPSW sets the flags.
    let (mut state, mut memory) = compat_machine();
    memory.put(DATA, &[1, 2, 3, 4, 5, 6]);
    state.gpr[Register::Rsi as usize] = DATA;
    state.gpr[Register::Rdi as usize] = DATA + 0x100;
    state.gpr[Register::Rcx as usize] = 3;
    let out = run(state, memory, &[0x66, 0xf3, 0xa5], 1);
    assert_eq!(
        out.memory.peek(DATA + 0x100, 6).unwrap(),
        [1, 2, 3, 4, 5, 6]
    );
    assert_eq!(reg(&out, Register::Rsi), DATA + 6);
    assert_eq!(reg(&out, Register::Rdi), DATA + 0x106);
    assert_eq!(out.state.rip, RIP + 3);
    let (mut state, memory) = compat_machine();
    state.gpr[Register::Rax as usize] = 0x1234_5678_9abc_def0;
    state.gpr[Register::Rdi as usize] = DATA + 0x20;
    let out = run(state, memory, &[0x66, 0xab], 1);
    assert_eq!(out.memory.peek(DATA + 0x20, 2).unwrap(), [0xf0, 0xde]);
    assert_eq!(reg(&out, Register::Rdi), DATA + 0x22);
    let (mut state, mut memory) = compat_machine();
    memory.put(DATA, &[0x34, 0x12]);
    state.gpr[Register::Rax as usize] = 0xffff_ffff_0000_5555;
    state.gpr[Register::Rsi as usize] = DATA;
    let out = run(state, memory, &[0x66, 0xad], 1);
    assert_eq!(reg(&out, Register::Rax), 0xffff_ffff_0000_1234);
    let (mut state, mut memory) = compat_machine();
    memory.put(DATA, &[0x34, 0x12]);
    memory.put(DATA + 0x10, &[0x34, 0x12]);
    state.gpr[Register::Rsi as usize] = DATA;
    state.gpr[Register::Rdi as usize] = DATA + 0x10;
    let out = run(state, memory, &[0x66, 0xa7], 1);
    assert_ne!(out.state.rflags & ZF, 0);
}

#[test]
fn a_string_source_takes_a_segment_override_and_the_destination_stays_es() {
    // `64 A4`: MOVSB from FS:[ESI] to ES:[EDI].
    let (mut state, mut memory) = compat_machine();
    memory.map(FS_BASE, true, true);
    memory.put(FS_BASE + 0x10, &[0x5a]);
    state.gpr[Register::Rsi as usize] = 0x10;
    state.gpr[Register::Rdi as usize] = DATA;
    state.es_cache.as_mut().unwrap().base = 0x1000;
    memory.map(DATA + 0x1000, true, true);
    let out = run(state, memory, &[0x64, 0xa4], 1);
    assert_eq!(out.memory.peek(DATA + 0x1000, 1).unwrap(), [0x5a]);
    // A CS override on the source, and any override on STOS (no source), are refused.
    for code in [&[0x2e, 0xa4][..], &[0x64, 0xaa], &[0x2e, 0xd7]] {
        let (state, memory) = compat_machine();
        let before = state.clone();
        let out = run(state, memory, code, 1);
        assert!(
            matches!(out.exit, RunExit::Unsupported { .. }),
            "{code:02x?}: {:?}",
            out.exit
        );
        assert_eq!(out.state, before);
    }
}

#[test]
fn compare_and_scan_strings_run_downwards_with_df() {
    // STD; REPE CMPSB from the ends of two strings.
    let (mut state, mut memory) = compat_machine();
    memory.put(DATA, b"xabc");
    memory.put(DATA + 0x100, b"yabc");
    state.gpr[Register::Rsi as usize] = DATA + 3;
    state.gpr[Register::Rdi as usize] = DATA + 0x103;
    state.gpr[Register::Rcx as usize] = 4;
    let out = run(state, memory, &[0xfd, 0xf3, 0xa6], 2);
    // Three equal bytes, then 'x' against 'y': ECX counts the fourth comparison, ZF is clear.
    assert_eq!(reg(&out, Register::Rcx), 0);
    assert_eq!(out.state.rflags & ZF, 0);
    assert_eq!(reg(&out, Register::Rsi), DATA.wrapping_sub(1));
    assert_eq!(reg(&out, Register::Rdi), DATA + 0xff);
    // STD; REPNE SCASB for 'a' backwards.
    let (mut state, mut memory) = compat_machine();
    memory.put(DATA, b"xxaxx");
    state.gpr[Register::Rax as usize] = u64::from(b'a');
    state.gpr[Register::Rdi as usize] = DATA + 4;
    state.gpr[Register::Rcx as usize] = 10;
    let out = run(state, memory, &[0xfd, 0xf2, 0xae], 2);
    assert_ne!(out.state.rflags & ZF, 0);
    assert_eq!(reg(&out, Register::Rdi), DATA + 1);
    assert_eq!(reg(&out, Register::Rcx), 7);
}

#[test]
fn a_failure_in_the_middle_of_repe_cmps_keeps_the_completed_iterations() {
    // Two equal bytes, then the ES operand is on an absent page: ECX, ESI and EDI count the two
    // completed iterations, the flags are those of the second comparison, and they are defined.
    let (mut state, mut memory) = compat_machine();
    memory.put(DATA, &[7, 7, 9, 9]);
    memory.absent(DATA + 0x2000);
    memory.map(DATA + 0x1000, true, true);
    memory.put(DATA + 0x1000 + 0xffe, &[7, 7]);
    state.gpr[Register::Rsi as usize] = DATA;
    state.gpr[Register::Rdi as usize] = DATA + 0x1000 + 0xffe;
    state.gpr[Register::Rcx as usize] = 4;
    // CF, OF and SF are clear after 7 - 7; the flags before are all different.
    state.rflags |= (1 << 0) | (1 << 11) | (1 << 7) | (1 << 2) | (1 << 4);
    let out = run_with_defined(state, memory, &[0xf3, 0xa6], 1, 0);
    assert!(matches!(
        out.exit,
        RunExit::Fault(ArchitecturalFault { vector: 14, .. })
    ));
    assert_eq!(out.state.rip, RIP);
    assert_eq!(reg(&out, Register::Rcx), 2);
    assert_eq!(reg(&out, Register::Rsi), DATA + 2);
    assert_eq!(reg(&out, Register::Rdi), DATA + 0x1000 + 0x1000);
    assert_ne!(out.state.rflags & ZF, 0);
    assert_eq!(out.state.rflags & ((1 << 0) | (1 << 11) | (1 << 7)), 0);
    assert_eq!(
        out.defined & od_isa::ARITHMETIC_FLAGS,
        od_isa::ARITHMETIC_FLAGS
    );
}

/// [`run`] with an initial `rflags_defined`.
fn run_with_defined(
    mut state: LongModeState,
    mut memory: SweepMemory,
    code: &[u8],
    budget: u64,
    defined: u64,
) -> Out {
    memory.put(state.rip, code);
    let cells = Cells::new();
    let set = set(&cells).with_iretq_compatibility32();
    let context = context_of(&state);
    let result = run_with_cpl3_profile_set(
        &mut state,
        &mut memory,
        RunConfig {
            instruction_budget: budget,
            stop_rip: None,
            context,
        },
        defined,
        &set,
        None,
        || false,
    )
    .unwrap();
    let od_isa::Cpl0ProfileSetExit::Run(exit) = result.exit else {
        panic!("the CPL3 entry returned {:?}", result.exit);
    };
    Out {
        state,
        memory,
        cells,
        exit,
        retired: result.instructions_executed,
        defined: result.rflags_defined,
    }
}

// ---- PUSHAD, POPAD, ENTER and the 32-bit wrap of ESP ----------------------------------------------

#[test]
fn a_partial_failure_of_pushad_and_popad_changes_no_register() {
    const PAGE: u64 = 0x90_0000;
    // PUSHAD: the 32 bytes straddle the bottom of an absent page.
    let (mut state, mut memory) = compat_machine();
    memory.map(PAGE, true, true);
    memory.absent(PAGE - 0x1000);
    state.gpr[Register::Rsp as usize] = PAGE + 0x10;
    let before = state.clone();
    let out = run(state, memory, &[0x60], 1);
    assert!(matches!(
        out.exit,
        RunExit::Fault(ArchitecturalFault { vector: 14, .. })
    ));
    assert_eq!(out.state, before);
    // POPAD: the 32 bytes straddle the top of the page; the next page is absent.
    let (mut state, mut memory) = compat_machine();
    memory.map(PAGE, true, true);
    memory.absent(PAGE + 0x1000);
    state.gpr[Register::Rsp as usize] = PAGE + 0x1000 - 0x10;
    let before = state.clone();
    let out = run(state, memory, &[0x61], 1);
    assert!(matches!(
        out.exit,
        RunExit::Fault(ArchitecturalFault { vector: 14, .. })
    ));
    assert_eq!(out.state, before);
}

#[test]
fn esp_wraps_modulo_2_32_and_the_limit_checks_the_wrapped_offset() {
    const TOP: u64 = 0xffff_f000;
    // PUSH EAX with ESP = 0 stores at SS:FFFFFFFC.
    let (mut state, mut memory) = compat_machine();
    memory.map(TOP, true, true);
    state.gpr[Register::Rsp as usize] = 0;
    state.gpr[Register::Rax as usize] = 0xdead_beef;
    let out = run(state, memory, &[0x50], 1);
    assert_eq!(out.retired, 1, "{:?}", out.exit);
    assert_eq!(reg(&out, Register::Rsp), 0xffff_fffc);
    assert_eq!(dword(&out, 0xffff_fffc), 0xdead_beef);
    // POP EBX with ESP = FFFFFFFC leaves ESP at 0.
    let (mut state, mut memory) = compat_machine();
    memory.map(TOP, true, true);
    memory.put(0xffff_fffc, &0x0bad_f00du32.to_le_bytes());
    state.gpr[Register::Rsp as usize] = 0xffff_fffc;
    let out = run(state, memory, &[0x5b], 1);
    assert_eq!(reg(&out, Register::Rbx), 0x0bad_f00d);
    assert_eq!(reg(&out, Register::Rsp), 0);
    // RET 0xFFFF with ESP = FFFFFFF0: ESP = (FFFFFFF0 + 4 + FFFF) mod 2^32 = 0xFFF3.
    let (mut state, mut memory) = compat_machine();
    memory.map(TOP, true, true);
    memory.put(0xffff_fff0, &((RIP + 0x40) as u32).to_le_bytes());
    state.gpr[Register::Rsp as usize] = 0xffff_fff0;
    let out = run(state, memory, &[0xc2, 0xff, 0xff], 1);
    assert_eq!(out.retired, 1, "{:?}", out.exit);
    assert_eq!(reg(&out, Register::Rsp), 0x0000_fff3);
    assert_eq!(out.state.rip, RIP + 0x40);
    // PUSHAD and POPAD across the wrap are #SS(0): the 32 bytes are not inside the segment.
    for (code, esp) in [(&[0x60][..], 0x10u64), (&[0x61], 0xffff_fff0)] {
        let (mut state, memory) = compat_machine();
        state.gpr[Register::Rsp as usize] = esp;
        let before = state.clone();
        let out = run(state, memory, code, 1);
        assert_eq!(out.exit, fault(12, Some(0)), "{code:02x?}");
        assert_eq!(out.state, before);
    }
}

#[test]
fn enter_leaves_esp_and_ebp_alone_when_it_faults() {
    // #PF on the push of EBP: the slot is on an absent page.
    const PAGE: u64 = 0x90_0000;
    let (mut state, mut memory) = compat_machine();
    memory.map(PAGE, true, true);
    memory.absent(PAGE - 0x1000);
    state.gpr[Register::Rsp as usize] = PAGE + 2;
    state.gpr[Register::Rbp as usize] = 0x1234_5678;
    let before = state.clone();
    let out = run(state, memory, &[0xc8, 0x10, 0x00, 0x00], 1);
    assert!(matches!(
        out.exit,
        RunExit::Fault(ArchitecturalFault { vector: 14, .. })
    ));
    assert_eq!(out.state, before);
    // #SS(0) on ESP - size: the size is larger than the offset of the stack, so the new ESP wraps
    // past the (small) limit. The frame word was stored, the registers are not changed.
    let (mut state, memory) = compat_machine();
    state.ss_cache.as_mut().unwrap().limit = 0x00ff_ffff;
    state.gpr[Register::Rsp as usize] = 0x100;
    state.gpr[Register::Rbp as usize] = 0x1234_5678;
    let before = state.clone();
    let out = run(state, memory, &[0xc8, 0x00, 0xff, 0x00], 1);
    assert_eq!(out.exit, fault(12, Some(0)));
    assert_eq!(out.state, before);
}

// ---- the segments an instruction needs -------------------------------------------------------------

#[test]
fn an_instruction_needs_only_the_segments_it_accesses_memory_through() {
    // GS.base above 4 GiB (a WoW64 thread that came back from 64-bit code) is not modeled.
    let unmodeled = |state: &mut LongModeState| {
        state.gs_base = 0x7ff0_0000_0000;
        state.fs_base = 0x7ff0_0000_0000;
    };
    for code in [
        &[0x90][..],         // NOP
        &[0x0f, 0xa2],       // CPUID
        &[0x0f, 0x57, 0xc0], // XORPS XMM0, XMM0 (register SSE)
        &[0x40],             // INC EAX
        &[0x8b, 0xc1],       // MOV EAX, ECX
        &[0x8b, 0x03],       // MOV EAX, [EBX] (DS)
        &[0x8d, 0x41, 0x04], // LEA
        &[0x50],             // PUSH EAX (SS)
        &[0xeb, 0x00],       // JMP +0
        &[0xf3, 0xaa],       // REP STOSB (ES)
    ] {
        let (mut state, memory) = compat_machine();
        unmodeled(&mut state);
        state.gpr[Register::Rbx as usize] = DATA;
        state.gpr[Register::Rcx as usize] = 0;
        let out = run(state, memory, code, 1);
        assert_eq!(out.retired, 1, "{code:02x?}: {:?}", out.exit);
    }
    // Through the unmodeled segment itself the instruction is an honest refusal.
    for code in [
        &[0x65, 0x8b, 0x05, 0, 0, 0, 0][..], // MOV EAX, GS:[0]
        &[0x64, 0x8b, 0x05, 0, 0, 0, 0],     // MOV EAX, FS:[0]
        &[0x64, 0xff, 0x15, 0xc0, 0, 0, 0],  // CALL DWORD PTR FS:[0xC0]
        &[0x64, 0xa4],                       // MOVSB from FS:[ESI]
    ] {
        let (mut state, memory) = compat_machine();
        unmodeled(&mut state);
        let before = state.clone();
        let out = run(state, memory, code, 1);
        assert!(
            matches!(out.exit, RunExit::Unsupported { .. }),
            "{code:02x?}: {:?}",
            out.exit
        );
        assert_eq!(out.retired, 0);
        assert_eq!(out.state, before, "{code:02x?}");
    }
    // An unmodeled DS refuses a DS access and leaves a SS or register form alone.
    let (mut state, memory) = compat_machine();
    state.ds_cache.as_mut().unwrap().access = 0xf1;
    let before = state.clone();
    let out = run(state.clone(), memory.clone(), &[0x8b, 0x03], 1);
    assert!(matches!(out.exit, RunExit::Unsupported { .. }));
    assert_eq!(out.state, before);
    let out = run(state, memory, &[0x50], 1);
    assert_eq!(out.retired, 1);
}

// ---- the far JMP from 64-bit mode --------------------------------------------------------------

#[test]
fn the_far_jmp_m16_64_from_64_bit_mode() {
    // `48 FF 2E`: JMP FAR [RSI] with an eight-byte offset and a selector (REX.W).
    let long = |target: u64, selector: u16| {
        let (mut state, mut memory) = machine(3, 0, cpl3_sweep::CR4);
        memory.put_u64(GDT + 4 * 8, USER_CODE32);
        state.gpr[Register::Rsi as usize] = DATA;
        memory.put(DATA, &target.to_le_bytes());
        memory.put(DATA + 8, &selector.to_le_bytes());
        (state, memory)
    };
    // A 64-bit target: the offset is canonical.
    let (state, memory) = long(RIP + 0x100, 0x33);
    let out = run(state, memory, &[0x48, 0xff, 0x2e, 0x90], 2);
    assert_eq!((out.retired, out.state.rip), (2, RIP + 0x101));
    // A 32-bit target with an offset of 4 GiB or more: #GP(0), nothing changes.
    let (state, memory) = long(1 << 32, 0x23);
    let before = state.clone();
    let out = run(state, memory, &[0x48, 0xff, 0x2e], 1);
    assert_eq!(out.exit, fault(13, Some(0)));
    assert_eq!(out.state, before);
    // A non-canonical offset to a 64-bit segment is #GP(0) too.
    let (state, memory) = long(0x0000_8000_0000_0000, 0x33);
    let before = state.clone();
    let out = run(state, memory, &[0x48, 0xff, 0x2e], 1);
    assert_eq!(out.exit, fault(13, Some(0)));
    assert_eq!(out.state, before);
    // A 32-bit offset below 4 GiB continues in compatibility mode.
    let (state, mut memory) = long(RIP + 0x100, 0x23);
    memory.put(RIP + 0x100, &[0x40]);
    let out = run(state, memory, &[0x48, 0xff, 0x2e], 2);
    assert_eq!((out.retired, out.state.rip), (2, RIP + 0x101));
    assert_eq!(out.state.cs_selector, Some(0x23));
}

#[test]
fn a_set_without_the_compatibility_opt_in_refuses_a_far_jmp_into_32_bit_code() {
    let (mut state, mut memory) = machine(3, 0, cpl3_sweep::CR4);
    memory.put_u64(GDT + 4 * 8, USER_CODE32);
    state.gpr[Register::Rsi as usize] = DATA;
    memory.put(DATA, &(RIP as u32 + 0x100).to_le_bytes());
    memory.put(DATA + 4, &0x23u16.to_le_bytes());
    let before = state.clone();
    let out = run_with(state, memory, &[0xff, 0x2e], 1, Cells::new(), false);
    assert!(matches!(out.exit, RunExit::Unsupported { opcode: 0xff }));
    assert_eq!(out.retired, 0);
    assert_eq!(out.state, before);
}
