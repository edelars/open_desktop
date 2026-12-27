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
    LongModeState, PrivilegeLevel, Register, StiShadow,
};

const RIP: u64 = cpl3_sweep::RIP;
const ESP: u64 = STACK_PAGE + 0x800;

fn compat_machine() -> (LongModeState, SweepMemory) {
    // TURBO_AVX A5: OSXSAVE set so XSAVE-family forms reach their memory operand
    // (the VEX/XSAVE #UD gate otherwise stops them before any access).
    let (mut state, memory) = machine(3, 0, cpl3_sweep::CR4 | (1 << 18));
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
fn compatibility32_executes_the_windows_vex_sequence_with_segmented_ymm_state() {
    let code = [
        0xc5, 0xf1, 0xef, 0xc9, // VPXOR xmm1, xmm1, xmm1
        0xc5, 0xf5, 0x75, 0x02, // VPCMPEQW ymm0, ymm1, [edx]
        0xc5, 0xfd, 0xd7, 0xc0, // VPMOVMSKB eax, ymm0
        0x85, 0xc0, // TEST eax, eax
        0xc5, 0xf8, 0x77, // VZEROUPPER
    ];
    let (mut state, mut memory) = compat_machine();
    state.gpr[Register::Rdx as usize] = DATA;
    state.rflags = 0x8d7;
    let mut memory_vector = [0xff; 32];
    memory_vector[..2].fill(0);
    memory_vector[30..].fill(0);
    memory.put(DATA, &memory_vector);
    let cells = Cells::new();
    {
        let mut fp = cells.fp.borrow_mut();
        fp.sse.xmm[1] = [0x55; 16];
        fp.sse.ymm_hi[1] = [0xaa; 16];
        for register in 0..8 {
            if register != 1 {
                fp.sse.ymm_hi[register] = [0x5a; 16];
            }
        }
        fp.sse.ymm_hi[8] = [0x88; 16];
        fp.sse.ymm_hi[15] = [0xff; 16];
    }
    let out = run_with(state, memory, &code, 5, cells, true);
    assert_eq!(out.retired, 5);
    assert_eq!(out.state.rip, RIP + code.len() as u64);
    assert_eq!(reg(&out, Register::Rax), 0xc000_0003);
    assert_eq!(
        out.state.rflags & 0x40,
        0,
        "TEST clears ZF for the mixed mask"
    );
    let fp = out.cells.fp.borrow();
    assert_eq!(fp.sse.xmm[1], [0; 16]);
    assert_eq!(fp.sse.ymm_hi[1], [0; 16]);
    let mut expected_xmm0 = [0; 16];
    expected_xmm0[..2].fill(0xff);
    assert_eq!(fp.sse.xmm[0], expected_xmm0);
    for register in 0..8 {
        assert_eq!(fp.sse.ymm_hi[register], [0; 16], "YMM{register}.hi");
    }
    assert_eq!(fp.sse.ymm_hi[8], [0x88; 16], "hidden YMM8 is untouched");
    assert_eq!(fp.sse.ymm_hi[15], [0xff; 16], "hidden YMM15 is untouched");

    // XCR0.SSE without XCR0.YMM rejects the 256-bit compare before its
    // segmented memory operand is touched or architectural state is committed.
    let (mut state, memory) = compat_machine();
    state.xcr0 = Some(0b11);
    state.gpr[Register::Rdx as usize] = DATA;
    let before = state.clone();
    let out = run(state, memory, &[0xc5, 0xf5, 0x75, 0x02], 1);
    assert_eq!(out.exit, fault(6, None));
    assert_eq!(out.retired, 0);
    assert_eq!(out.state, before);

    let (mut state, memory) = compat_machine();
    let mut ds = state.ds_cache.unwrap();
    ds.limit = 15;
    state.ds_cache = Some(ds);
    state.gpr[Register::Rdx as usize] = 0;
    let before = state.clone();
    let out = run(state, memory, &[0xc5, 0xf5, 0x75, 0x02], 1);
    assert_eq!(out.exit, fault(13, Some(0)));
    assert_eq!(out.retired, 0);
    assert_eq!(out.state, before, "DS limit fault leaves state unchanged");
}

#[test]
fn address_size_prefix_and_unmodeled_opcodes_are_unsupported_without_change() {
    for code in [
        &[0x67, 0x8b, 0x00][..],      // 16-bit addressing
        &[0x0f, 0x05],                // SYSCALL is not a compatibility-mode instruction here
        &[0x63, 0xc0],                // ARPL, not MOVSXD
        &[0x06],                      // PUSH ES
        &[0xce],                      // INTO
        &[0x9a, 0, 0, 0, 0, 0x33, 0], // far CALL
        &[0x66, 0x9a, 0, 0, 0x33, 0], // far CALL with a 16-bit offset
        &[0x66, 0xcf],                // IRETW
        &[0xf3, 0xcb],                // far RET with REP
        &[0x8e, 0xd8],                // MOV DS, AX
        &[0xc8, 0x10, 0, 1],          // ENTER with nesting level 1
        &[0x0f, 0x01, 0x00],          // SGDT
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
    // The other prefix groups stay refused when repeated; a repeated segment override is not
    // refused (the last one acts, see the segment tests).
    for code in [
        &[0xf3u8, 0xf3, 0x90][..],
        &[0xf2, 0xf3, 0x90],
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
    // Sreg 6 and 7 are #UD; a REP prefix is refused.
    for code in [&[0x8c, 0xf0][..], &[0x8c, 0xf8]] {
        let (state, memory) = regs(0x2b);
        let before = state.clone();
        let out = run(state, memory, code, 1);
        assert_eq!(out.exit, fault(6, None), "{code:02x?}: {:?}", out.exit);
        assert_eq!(out.state, before);
    }
    for code in [&[0xf3, 0x8c, 0xd8][..]] {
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
    for code in [&[0xce][..], &[0xf1], &[0x66, 0xcc]] {
        assert!(
            matches!(decode(code), Err(DecodeError::Unsupported { .. })),
            "{code:02x?}"
        );
    }
    // A segment override on INT n has no memory operand to select: it is ignored.
    let int = decode(&[0x2e, 0xcd, 0x2e]).unwrap();
    assert_eq!(int.operation, Operation::SoftwareInterrupt { vector: 0x2e });
    assert_eq!(int.length, 3);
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
        &[0xf3, 0x40],       // INC with a REP prefix
        &[0x66, 0x50],       // PUSH with an operand-size prefix
        &[0x8f, 0x08],       // POP /1 is invalid
        &[0x66, 0xd9, 0x20], // FLDENV with `66`: the 16-bit image
        &[0xf3, 0xff, 0xe0], // REP on a register JMP
        &[0x66, 0xff, 0x25], // operand-size prefix on a memory JMP: before the displacement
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
    // Every other segment prefix on a register form has no operand to select: it is ignored.
    for code in [
        &[0x2e, 0xff, 0xe0][..],
        &[0x26, 0xff, 0xd0],
        &[0x64, 0xff, 0xe0],
    ] {
        let (mut state, memory) = compat_machine();
        state.gpr[Register::Rax as usize] = RIP + 0x40;
        let out = run(state, memory, code, 1);
        assert_eq!(out.retired, 1, "{code:02x?}: {:?}", out.exit);
        assert_eq!(out.state.rip, RIP + 0x40, "{code:02x?}");
    }
    let (state, memory) = compat_machine();
    let out = run(state, memory, &[0x3e, 0xff, 0xf0], 1);
    assert_eq!(out.retired, 1, "PUSH EAX with DS: {:?}", out.exit);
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
    // JMP, CALL and PUSH read the code segment as data (base 0): the dword at the offset.
    for modrm in [0x25u8, 0x15, 0x35] {
        let (state, mut memory) = compat_machine();
        let target = (RIP + 0x80) as u32;
        memory.put(DATA, &target.to_le_bytes());
        let mut code = vec![0x2e, 0xff, modrm];
        code.extend_from_slice(&(DATA as u32).to_le_bytes());
        let out = run(state, memory, &code, 1);
        assert_eq!(out.retired, 1, "{modrm:#x}: {:?}", out.exit);
        if modrm == 0x35 {
            assert_eq!(dword(&out, ESP - 4), target, "push");
        } else {
            assert_eq!(out.state.rip, u64::from(target), "{modrm:#x}");
        }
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
    // A CS override on the source reads the code segment (base 0) as data.
    let (mut state, mut memory) = compat_machine();
    memory.put(DATA + 0x10, &[0x77]);
    state.gpr[Register::Rsi as usize] = DATA + 0x10;
    state.gpr[Register::Rdi as usize] = DATA + 0x20;
    let out = run(state, memory, &[0x2e, 0xa4], 1);
    assert_eq!(out.retired, 1, "{:?}", out.exit);
    assert_eq!(out.memory.peek(DATA + 0x20, 1).unwrap(), [0x77]);
    // STOS has no source to select: an override on it is ignored (ES:[EDI] as without it).
    let (mut state, memory) = compat_machine();
    state.gpr[Register::Rax as usize] = 0x1ee;
    state.gpr[Register::Rdi as usize] = DATA + 0x30;
    let out = run(state, memory, &[0x64, 0xaa], 1);
    assert_eq!(out.retired, 1, "{:?}", out.exit);
    assert_eq!(out.memory.peek(DATA + 0x30, 1).unwrap(), [0xee]);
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

// ---- S8-24: the segment overrides on every form --------------------------------------------------

/// How a form uses its memory operand, which decides what a code-segment override does with it:
/// a read reads the code segment as data, a store is #GP(0) (SDM Vol. 3 §5.3.1).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Use {
    Read,
    Write,
}

/// A form with an absolute `disp32` operand: `code` ends with the ModR/M byte (mod = 00, rm = 101),
/// the test appends the displacement and then `tail` (an immediate).
struct Form {
    name: &'static str,
    code: &'static [u8],
    tail: &'static [u8],
    cs: Use,
}

const fn form(name: &'static str, code: &'static [u8], tail: &'static [u8], cs: Use) -> Form {
    Form {
        name,
        code,
        tail,
        cs,
    }
}

const OPERAND_OFFSET: u32 = 0x0030_0000;

/// The six overrides and the base each one gets in the table tests (CS is flat).
const OVERRIDE_BASES: [(u8, &str, u64); 6] = [
    (0x26, "ES", 0x1000_0000),
    (0x2e, "CS", 0),
    (0x36, "SS", 0x2000_0000),
    (0x3e, "DS", 0x3000_0000),
    (0x64, "FS", 0x4000_0000),
    (0x65, "GS", 0x5000_0000),
];

fn memory_forms() -> Vec<Form> {
    use Use::{Read, Write};
    vec![
        // The integer forms of the shared decoder.
        form("mov eax,[m]", &[0x8b, 0x05], &[], Read),
        form("mov [m],eax", &[0x89, 0x05], &[], Write),
        form(
            "mov [m],imm32",
            &[0xc7, 0x05],
            &[0x78, 0x56, 0x34, 0x12],
            Write,
        ),
        form("mov [m],imm8", &[0xc6, 0x05], &[0x5a], Write),
        form("add eax,[m]", &[0x03, 0x05], &[], Read),
        form("add [m],eax", &[0x01, 0x05], &[], Write),
        form("add [m],imm8", &[0x83, 0x05], &[0x01], Write),
        form("cmp eax,[m]", &[0x3b, 0x05], &[], Read),
        form("cmp [m],eax", &[0x39, 0x05], &[], Read),
        form("cmp [m],imm8", &[0x83, 0x3d], &[0x01], Read),
        form("cmp byte [m],imm8", &[0x80, 0x3d], &[0x01], Read),
        form("test [m],eax", &[0x85, 0x05], &[], Read),
        form("test byte [m],imm8", &[0xf6, 0x05], &[0x01], Read),
        form("and [m],eax", &[0x21, 0x05], &[], Write),
        form("movzx eax,byte [m]", &[0x0f, 0xb6, 0x05], &[], Read),
        form("movsx eax,word [m]", &[0x0f, 0xbf, 0x05], &[], Read),
        form("imul eax,[m]", &[0x0f, 0xaf, 0x05], &[], Read),
        form("imul eax,[m],imm8", &[0x6b, 0x05], &[0x03], Read),
        form("bt [m],imm8", &[0x0f, 0xba, 0x25], &[0x03], Read),
        form("bts [m],imm8", &[0x0f, 0xba, 0x2d], &[0x03], Write),
        form("bsf eax,[m]", &[0x0f, 0xbc, 0x05], &[], Read),
        form("cmove eax,[m]", &[0x0f, 0x44, 0x05], &[], Read),
        form("sete [m]", &[0x0f, 0x94, 0x05], &[], Write),
        form("mul dword [m]", &[0xf7, 0x25], &[], Read),
        form("neg dword [m]", &[0xf7, 0x1d], &[], Write),
        form("not dword [m]", &[0xf7, 0x15], &[], Write),
        form("shl [m],1", &[0xd1, 0x25], &[], Write),
        form("shl [m],imm8", &[0xc1, 0x25], &[0x02], Write),
        form("inc dword [m]", &[0xff, 0x05], &[], Write),
        form("dec word [m]", &[0x66, 0xff, 0x0d], &[], Write),
        form("xchg [m],al", &[0x86, 0x05], &[], Write),
        form("xadd [m],eax", &[0x0f, 0xc1, 0x05], &[], Write),
        form("cmpxchg [m],ecx", &[0x0f, 0xb1, 0x0d], &[], Write),
        form("cmpxchg8b [m]", &[0x0f, 0xc7, 0x0d], &[], Write),
        // The stack and branch forms of the entry decoder.
        form("call dword [m]", &[0xff, 0x15], &[], Read),
        form("jmp dword [m]", &[0xff, 0x25], &[], Read),
        form("push dword [m]", &[0xff, 0x35], &[], Read),
        form("pop dword [m]", &[0x8f, 0x05], &[], Write),
        form("mov [m],ds", &[0x8c, 0x1d], &[], Write),
        // x87.
        form("fadd dword [m]", &[0xd8, 0x05], &[], Read),
        form("fld dword [m]", &[0xd9, 0x05], &[], Read),
        form("fstp dword [m]", &[0xd9, 0x1d], &[], Write),
        form("fld qword [m]", &[0xdd, 0x05], &[], Read),
        form("fstp qword [m]", &[0xdd, 0x1d], &[], Write),
        form("fld tbyte [m]", &[0xdb, 0x2d], &[], Read),
        form("fstp tbyte [m]", &[0xdb, 0x3d], &[], Write),
        form("fild qword [m]", &[0xdf, 0x2d], &[], Read),
        form("fistp qword [m]", &[0xdf, 0x3d], &[], Write),
        form("fldcw [m]", &[0xd9, 0x2d], &[], Read),
        form("fnstcw [m]", &[0xd9, 0x3d], &[], Write),
        form("fnstsw [m]", &[0xdd, 0x3d], &[], Write),
        form("fnstenv [m]", &[0xd9, 0x35], &[], Write),
        // SSE, SSE2, SSE3, SSSE3, SSE4.1 and MMX.
        form("movaps xmm0,[m]", &[0x0f, 0x28, 0x05], &[], Read),
        form("movaps [m],xmm0", &[0x0f, 0x29, 0x05], &[], Write),
        form("movups xmm0,[m]", &[0x0f, 0x10, 0x05], &[], Read),
        form("movups [m],xmm0", &[0x0f, 0x11, 0x05], &[], Write),
        form("movsd xmm0,[m]", &[0xf2, 0x0f, 0x10, 0x05], &[], Read),
        form("movsd [m],xmm0", &[0xf2, 0x0f, 0x11, 0x05], &[], Write),
        form("movss xmm0,[m]", &[0xf3, 0x0f, 0x10, 0x05], &[], Read),
        form("movdqa xmm0,[m]", &[0x66, 0x0f, 0x6f, 0x05], &[], Read),
        form("movdqa [m],xmm0", &[0x66, 0x0f, 0x7f, 0x05], &[], Write),
        form("movdqu xmm0,[m]", &[0xf3, 0x0f, 0x6f, 0x05], &[], Read),
        form("addps xmm0,[m]", &[0x0f, 0x58, 0x05], &[], Read),
        form("addsd xmm0,[m]", &[0xf2, 0x0f, 0x58, 0x05], &[], Read),
        form("andps xmm0,[m]", &[0x0f, 0x54, 0x05], &[], Read),
        form("unpcklps xmm0,[m]", &[0x0f, 0x14, 0x05], &[], Read),
        form("shufps xmm0,[m],imm8", &[0x0f, 0xc6, 0x05], &[0x1b], Read),
        form("pxor xmm0,[m]", &[0x66, 0x0f, 0xef, 0x05], &[], Read),
        form("paddb xmm0,[m]", &[0x66, 0x0f, 0xfc, 0x05], &[], Read),
        form(
            "pshufb xmm0,[m]",
            &[0x66, 0x0f, 0x38, 0x00, 0x05],
            &[],
            Read,
        ),
        form(
            "palignr xmm0,[m],imm8",
            &[0x66, 0x0f, 0x3a, 0x0f, 0x05],
            &[0x04],
            Read,
        ),
        form("ptest xmm0,[m]", &[0x66, 0x0f, 0x38, 0x17, 0x05], &[], Read),
        form(
            "pextrb [m],xmm0,imm8",
            &[0x66, 0x0f, 0x3a, 0x14, 0x05],
            &[0x01],
            Write,
        ),
        form("clflush [m]", &[0x0f, 0xae, 0x3d], &[], Read),
        form("movq mm0,[m]", &[0x0f, 0x6f, 0x05], &[], Read),
        form("movq [m],mm0", &[0x0f, 0x7f, 0x05], &[], Write),
        form("paddb mm0,[m]", &[0x0f, 0xfc, 0x05], &[], Read),
        form("movd mm0,[m]", &[0x0f, 0x6e, 0x05], &[], Read),
        form("movd [m],mm0", &[0x0f, 0x7e, 0x05], &[], Write),
        form("movq xmm0,[m]", &[0xf3, 0x0f, 0x7e, 0x05], &[], Read),
        form("movq [m],xmm0", &[0x66, 0x0f, 0xd6, 0x05], &[], Write),
        form("movhps xmm0,[m]", &[0x0f, 0x16, 0x05], &[], Read),
        form(
            "roundsd xmm0,[m],imm8",
            &[0x66, 0x0f, 0x3a, 0x0b, 0x05],
            &[0x01],
            Read,
        ),
        form("movddup xmm0,[m]", &[0xf2, 0x0f, 0x12, 0x05], &[], Read),
        form("lddqu xmm0,[m]", &[0xf2, 0x0f, 0xf0, 0x05], &[], Read),
        form("ldmxcsr [m]", &[0x0f, 0xae, 0x15], &[], Read),
        form("stmxcsr [m]", &[0x0f, 0xae, 0x1d], &[], Write),
        form("fxsave [m]", &[0x0f, 0xae, 0x05], &[], Write),
        form("cvtsi2ss xmm0,[m]", &[0xf3, 0x0f, 0x2a, 0x05], &[], Read),
        form("cvtss2si eax,[m]", &[0xf3, 0x0f, 0x2d, 0x05], &[], Read),
        form("ucomiss xmm0,[m]", &[0x0f, 0x2e, 0x05], &[], Read),
        form("cmpps xmm0,[m],imm8", &[0x0f, 0xc2, 0x05], &[0x01], Read),
        form("cvtdq2ps xmm0,[m]", &[0x0f, 0x5b, 0x05], &[], Read),
    ]
}

fn form_bytes(form: &Form, prefix: Option<u8>) -> Vec<u8> {
    let mut code = Vec::new();
    // The `66` of a form comes first, as the compilers write it; the override goes before everything.
    code.extend(prefix);
    code.extend_from_slice(form.code);
    code.extend_from_slice(&OPERAND_OFFSET.to_le_bytes());
    code.extend_from_slice(form.tail);
    code
}

/// The machine of the table tests: distinct segment bases (all zero with `zero_bases`), a wide FS
/// limit, and a memory that refuses every access width the machine's adapter refuses.
fn table_machine(zero_bases: bool) -> (LongModeState, SweepMemory, Cells) {
    let (mut state, mut memory) = compat_machine();
    memory.strict_access_widths = true;
    let base = |prefix: u8| {
        if zero_bases {
            0
        } else {
            OVERRIDE_BASES
                .iter()
                .find(|entry| entry.0 == prefix)
                .unwrap()
                .2
        }
    };
    state.es_cache.as_mut().unwrap().base = base(0x26) as u32;
    state.ss_cache.as_mut().unwrap().base = base(0x36) as u32;
    state.ds_cache.as_mut().unwrap().base = base(0x3e) as u32;
    state.fs_cache.as_mut().unwrap().limit = u32::MAX;
    state.fs_base = base(0x64);
    state.gs_base = base(0x65);
    (state, memory, Cells::new())
}

/// The data accesses the instruction made through its operand: the accesses around the top of the
/// stack (at SS base + ESP, which the stack forms push to and pop from) are not the operand.
fn operand_accesses(out: &Out) -> Vec<cpl3_sweep::Access> {
    let stack = u64::from(out.state.ss_cache.unwrap().base) + ESP;
    out.memory
        .accesses
        .iter()
        .copied()
        .filter(|access| {
            access.origin == AccessOrigin::Explicit
                && !(stack - 0x100..stack + 0x100).contains(&access.address)
        })
        .collect()
}

#[test]
fn every_memory_form_takes_each_segment_override_at_the_base_of_that_segment() {
    for form in memory_forms() {
        // Without an override: the DS base.
        let plain = form_bytes(&form, None);
        let (state, memory, cells) = table_machine(false);
        let out = run_with(state, memory, &plain, 1, cells, true);
        assert!(
            out.retired == 1 || matches!(out.exit, RunExit::Fault(_)),
            "{}: {:?}",
            form.name,
            out.exit
        );
        let linear = OVERRIDE_BASES[3].2 + u64::from(OPERAND_OFFSET);
        let accesses = operand_accesses(&out);
        assert!(!accesses.is_empty(), "{} without an override", form.name);
        for access in &accesses {
            assert!(
                (linear..linear + 512).contains(&access.address),
                "{} without an override: {access:?}",
                form.name
            );
        }
        for &(prefix, segment, base) in &OVERRIDE_BASES {
            // An override goes before the `66` of a form that has one.
            let code = form_bytes(&form, Some(prefix));
            let decoded = decode(&code);
            let (state, memory, cells) = table_machine(false);
            let before = state.clone();
            let out = run_with(state, memory, &code, 1, cells, true);
            let label = format!("{} with {segment}", form.name);
            if prefix == 0x2e && form.cs != Use::Read {
                // A store through CS is #GP(0) at decode, before any access.
                assert!(decoded.is_err(), "{label}: {decoded:?}");
                assert_eq!(out.exit, fault(13, Some(0)), "{label}");
                assert_eq!(out.retired, 0, "{label}");
                assert_eq!(out.state, before, "{label}");
                assert!(operand_accesses(&out).is_empty(), "{label}");
                continue;
            }
            let decoded = decoded.unwrap_or_else(|error| panic!("{label}: {error:?}"));
            assert_eq!(decoded.length as usize, code.len(), "{label}");
            assert_eq!(decoded.prefixes.segment, Some(prefix), "{label}");
            assert!(
                out.retired == 1 || matches!(out.exit, RunExit::Fault(_)),
                "{label}: {:?}",
                out.exit
            );
            let accesses = operand_accesses(&out);
            assert!(!accesses.is_empty(), "{label}");
            let linear = base + u64::from(OPERAND_OFFSET);
            for access in &accesses {
                assert!(
                    (linear..linear + 512).contains(&access.address),
                    "{label}: {access:?} is not at {linear:#x}"
                );
            }
        }
    }
}

#[test]
fn every_memory_form_with_a_zero_base_override_equals_the_form_without_it() {
    for form in memory_forms() {
        let plain = form_bytes(&form, None);
        let (state, memory, cells) = table_machine(true);
        let reference = run_with(state, memory, &plain, 1, cells, true);
        for &(prefix, segment, _) in &OVERRIDE_BASES {
            if prefix == 0x2e && form.cs != Use::Read {
                continue;
            }
            let code = form_bytes(&form, Some(prefix));
            let (state, memory, cells) = table_machine(true);
            let mut out = run_with(state, memory, &code, 1, cells, true);
            let label = format!("{} with {segment}", form.name);
            // A transfer lands at the same target; every other form is one byte further.
            let mut expected = reference.state.clone();
            if reference.state.rip == RIP + plain.len() as u64 {
                expected.rip += 1;
            }
            assert_eq!(out.state, expected, "{label}");
            out.state.rip = reference.state.rip;
            assert_eq!(out.state, reference.state, "{label}");
            assert_eq!(out.exit, reference.exit, "{label}");
            assert_eq!(out.retired, reference.retired, "{label}");
            // The return address a CALL pushes is the address of the next instruction, which the
            // override moves by one byte: the stack stores are not compared.
            let stack = |memory: &SweepMemory| {
                memory
                    .writes
                    .iter()
                    .filter(|(address, _)| !(ESP - 0x100..ESP + 0x100).contains(address))
                    .cloned()
                    .collect::<Vec<_>>()
            };
            assert_eq!(stack(&out.memory), stack(&reference.memory), "{label}");
            // The CPL3 entry reads the destination of a few read-modify-write forms with write
            // intent, and only without an override (ISSUE-810): the kind of the read is not compared.
            let kinds = |memory: &SweepMemory| {
                memory
                    .accesses
                    .iter()
                    .map(|access| {
                        let mut access = *access;
                        if access.kind == cpl3_sweep::DataAccess::ReadForWrite {
                            access.kind = cpl3_sweep::DataAccess::Read;
                        }
                        access
                    })
                    .collect::<Vec<_>>()
            };
            assert_eq!(kinds(&out.memory), kinds(&reference.memory), "{label}");
            // FDS is the selector of the segment the operand is read through.
            let mut fp = out.cells.fp.borrow().clone();
            if fp.x87.data_selector != reference.cells.fp.borrow().x87.data_selector {
                let selector = match prefix {
                    0x2e => 0x23,
                    0x64 => 0x53,
                    _ => 0x2b,
                };
                assert_eq!(fp.x87.data_selector, Some(selector), "{label}");
                fp.x87.data_selector = reference.cells.fp.borrow().x87.data_selector;
            }
            assert_eq!(fp, *reference.cells.fp.borrow(), "{label}");
        }
    }
}

#[test]
fn every_segment_override_is_ignored_by_the_forms_without_a_memory_operand() {
    // Jcc (taken and not), the near transfers, RET, the register forms and the stack forms: the
    // override (a branch hint on Jcc) selects nothing.
    let forms: &[&[u8]] = &[
        &[0x74, 0x05],                // je +5
        &[0x75, 0x05],                // jne +5
        &[0x0f, 0x84, 0x05, 0, 0, 0], // je rel32
        &[0x0f, 0x85, 0x05, 0, 0, 0], // jne rel32
        &[0xe8, 0x05, 0, 0, 0],       // call rel32
        &[0xe9, 0x05, 0, 0, 0],       // jmp rel32
        &[0xeb, 0x05],                // jmp rel8
        &[0xe3, 0x05],                // jecxz
        &[0xe2, 0x05],                // loop
        &[0xc3],                      // ret
        &[0xc2, 0x04, 0],             // ret 4
        &[0x90],                      // nop
        &[0x8b, 0xc1],                // mov eax,ecx
        &[0x03, 0xc1],                // add eax,ecx
        &[0x41],                      // inc ecx
        &[0x49],                      // dec ecx
        &[0x50],                      // push eax
        &[0x58],                      // pop eax
        &[0x60],                      // pushad
        &[0x61],                      // popad
        &[0x68, 1, 0, 0, 0],          // push imm32
        &[0x6a, 0x01],                // push imm8
        &[0x9c],                      // pushfd
        &[0x9d],                      // popfd
        &[0xc9],                      // leave
        &[0x9b],                      // fwait
        &[0xff, 0xd0],                // call eax
        &[0xff, 0xe0],                // jmp eax
        &[0xff, 0xf0],                // push eax
        &[0xff, 0xc0],                // inc eax
        &[0x8f, 0xc0],                // pop eax (8F /0 register form)
        &[0x8c, 0xd8],                // mov eax,ds
        &[0x0f, 0x28, 0xc1],          // movaps xmm0,xmm1
        &[0x66, 0x0f, 0xef, 0xc1],    // pxor xmm0,xmm1
        &[0x0f, 0xfc, 0xc1],          // paddb mm0,mm1
        &[0xd9, 0xe8],                // fld1
        &[0xdf, 0xc0],                // ffreep st0
        &[0xcd, 0x2e],                // int 0x2e (the sweep's gate)
        &[0xfc],                      // cld
        &[0xaa],                      // stos
        &[0x0f, 0x1f, 0x00],          // multi-byte nop (no access)
        &[0x8d, 0x41, 0x04],          // lea eax,[ecx+4]
    ];
    for code in forms {
        for case in 0..2 {
            // `case` 1 makes ECX zero, so that JECXZ and LOOP differ in direction.
            let setup = || {
                let (mut state, memory, cells) = table_machine(false);
                state.gpr[Register::Rax as usize] = RIP + 0x80;
                if case == 1 {
                    state.gpr[Register::Rcx as usize] = 0;
                }
                state.gpr[Register::Rdi as usize] = DATA;
                // A real gate for `int 0x2e` is not needed: the vector is either delivered or not.
                (state, memory, cells)
            };
            let (state, memory, cells) = setup();
            let reference = run_with(state, memory, code, 1, cells, true);
            for &(prefix, segment, _) in &OVERRIDE_BASES {
                let mut prefixed = vec![prefix];
                prefixed.extend_from_slice(code);
                let (state, memory, cells) = setup();
                let mut out = run_with(state, memory, &prefixed, 1, cells, true);
                let label = format!("{code:02x?} with {segment}, case {case}");
                assert_eq!(out.exit, reference.exit, "{label}");
                assert_eq!(out.retired, reference.retired, "{label}");
                if matches!(
                    reference.exit,
                    RunExit::Fault(_) | RunExit::Unsupported { .. }
                ) {
                    continue;
                }
                // A relative transfer lands one byte further (the override is part of the
                // instruction); the absolute ones land where they did.
                let delta = out.state.rip.wrapping_sub(reference.state.rip);
                assert!(delta <= 1, "{label}: {delta}");
                out.state.rip = reference.state.rip;
                if code[0] == 0xe8 || code[0] == 0xcd || code[0] == 0xff && code[1] == 0xd0 {
                    // CALL and INT push the address after themselves.
                    assert_eq!(out.state.gpr, reference.state.gpr, "{label}");
                    continue;
                }
                assert_eq!(out.state.gpr, reference.state.gpr, "{label}");
                assert_eq!(out.state.rflags, reference.state.rflags, "{label}");
                assert_eq!(out.memory.writes, reference.memory.writes, "{label}");
            }
        }
    }
}

#[test]
fn a_repeated_or_conflicting_override_leaves_the_last_one_in_force() {
    let operand = |prefixes: &[u8]| {
        let mut code = prefixes.to_vec();
        code.extend_from_slice(&[0x8b, 0x05]);
        code.extend_from_slice(&OPERAND_OFFSET.to_le_bytes());
        let (state, memory, cells) = table_machine(false);
        let out = run_with(state, memory, &code, 1, cells, true);
        assert_eq!(out.retired, 1, "{prefixes:02x?}: {:?}", out.exit);
        assert_eq!(decode(&code).unwrap().length as usize, code.len());
        operand_accesses(&out)[0].address - u64::from(OPERAND_OFFSET)
    };
    let base = |prefix: u8| {
        OVERRIDE_BASES
            .iter()
            .find(|entry| entry.0 == prefix)
            .unwrap()
            .2
    };
    assert_eq!(operand(&[0x64, 0x3e]), base(0x3e));
    assert_eq!(operand(&[0x3e, 0x64]), base(0x64));
    assert_eq!(operand(&[0x64, 0x64]), base(0x64));
    assert_eq!(operand(&[0x2e, 0x26, 0x65]), base(0x65));
    assert_eq!(operand(&[0x65, 0x2e]), 0);
    assert_eq!(operand(&[0x26, 0x36, 0x26]), base(0x26));
    // With a `66` between them, and a byte-wide form with the prefixes repeated.
    assert_eq!(operand(&[0x64, 0x66, 0x65]), base(0x65));
    // Thirteen override bytes, the opcode, ModR/M and disp32 make an instruction of 19 bytes: longer
    // than 15, #GP(0) (the exact 15-byte boundary is in `the_fifteen_byte_limit_holds_...`).
    let mut long = vec![0x64; 13];
    long.extend_from_slice(&[0x8b, 0x05]);
    long.extend_from_slice(&OPERAND_OFFSET.to_le_bytes());
    let (state, memory, cells) = table_machine(false);
    let out = run_with(state, memory, &long, 1, cells, true);
    assert_eq!(out.exit, fault(13, Some(0)));
}

#[test]
fn a_string_source_and_xlat_take_every_override_and_stos_and_scas_ignore_it() {
    for &(prefix, segment, base) in &OVERRIDE_BASES {
        // LODSB reads AL from `override:[ESI]`; XLAT reads `override:[EBX + AL]`.
        for (code, label) in [(&[prefix, 0xac][..], "lodsb"), (&[prefix, 0xd7], "xlat")] {
            let (mut state, memory, cells) = table_machine(false);
            state.gpr[Register::Rsi as usize] = u64::from(OPERAND_OFFSET);
            state.gpr[Register::Rbx as usize] = u64::from(OPERAND_OFFSET);
            state.gpr[Register::Rax as usize] = 0;
            let out = run_with(state, memory, code, 1, cells, true);
            let label = format!("{label} with {segment}");
            assert_eq!(out.retired, 1, "{label}: {:?}", out.exit);
            let accesses = operand_accesses(&out);
            assert_eq!(accesses.len(), 1, "{label}");
            assert_eq!(
                accesses[0].address,
                base + u64::from(OPERAND_OFFSET),
                "{label}"
            );
        }
        // SCASB and STOSB use ES:[EDI] whatever the override says.
        for code in [&[prefix, 0xae][..], &[prefix, 0xaa]] {
            let (mut state, memory, cells) = table_machine(false);
            state.gpr[Register::Rdi as usize] = u64::from(OPERAND_OFFSET);
            let out = run_with(state, memory, code, 1, cells, true);
            let label = format!("{code:02x?} with {segment}");
            assert_eq!(out.retired, 1, "{label}: {:?}", out.exit);
            let accesses = operand_accesses(&out);
            assert_eq!(accesses.len(), 1, "{label}");
            assert_eq!(
                accesses[0].address,
                OVERRIDE_BASES[0].2 + u64::from(OPERAND_OFFSET),
                "{label}"
            );
        }
    }
}

#[test]
fn the_call_through_a_cs_override_is_the_stop_of_the_windows_run() {
    // `2E FF 15 disp32` (rpcrt4 at 0x754961b8, the Installing 42 % stop of the S8-24 run): CALL
    // through CS:[disp32] pushes the address after its seven bytes and jumps to the stored target.
    let (state, mut memory) = compat_machine();
    let target = (RIP + 0x200) as u32;
    memory.put(DATA, &target.to_le_bytes());
    let mut code = vec![0x2e, 0xff, 0x15];
    code.extend_from_slice(&(DATA as u32).to_le_bytes());
    let out = run(state, memory, &code, 1);
    assert_eq!(out.retired, 1, "{:?}", out.exit);
    assert_eq!(code.len(), 7);
    assert_eq!(out.state.rip, u64::from(target));
    assert_eq!(dword(&out, ESP - 4), (RIP + 7) as u32);
    assert_eq!(reg(&out, Register::Rsp), ESP - 4);
    // The same call with the next instruction `call eax` (the MSVC sequence of the stop).
    let (mut state, mut memory) = compat_machine();
    memory.put(DATA, &target.to_le_bytes());
    memory.put(u64::from(target), &[0x90]);
    state.gpr[Register::Rax as usize] = 0;
    let mut sequence = code.clone();
    sequence.extend_from_slice(&[0x8b, 0x45, 0x08, 0xff, 0xd0]);
    let out = run(state, memory, &sequence, 1);
    assert_eq!(out.state.rip, u64::from(target));
}

#[test]
fn a_cs_override_on_a_read_checks_the_readable_bit_and_the_limit_of_the_code_segment() {
    let mut code = vec![0x2e, 0x8b, 0x05];
    code.extend_from_slice(&(DATA as u32).to_le_bytes());
    // An execute-only code segment is not readable as data: #GP(0), nothing changed.
    let (mut state, memory) = compat_machine();
    state.cs_cache.as_mut().unwrap().access = 0xf8;
    let before = state.clone();
    let out = run(state, memory, &code, 1);
    assert_eq!(out.exit, fault(13, Some(0)));
    assert_eq!(out.retired, 0);
    assert_eq!(out.state, before);
    // A readable one reads at base 0 up to the top of the 4 GiB limit.
    let (state, mut memory) = compat_machine();
    memory.put(DATA, &0x1234_5678u32.to_le_bytes());
    let out = run(state, memory, &code, 1);
    assert_eq!(reg(&out, Register::Rax), 0x1234_5678);
    // A page fault on the operand leaves the state alone and names the linear address.
    let (state, mut memory) = compat_machine();
    memory.absent(0x0040_0000_0000 >> 8);
    let page = 0x0070_0000u64;
    memory.absent(page);
    let mut code = vec![0x2e, 0x8b, 0x05];
    code.extend_from_slice(&(page as u32 + 8).to_le_bytes());
    let before = state.clone();
    let out = run(state, memory, &code, 1);
    assert_eq!(
        out.exit,
        RunExit::Fault(ArchitecturalFault {
            vector: 14,
            error_code: Some(0b100),
            linear_address: Some(page + 8),
        })
    );
    assert_eq!(out.state, before);
}

#[test]
fn an_override_beyond_the_segment_limit_is_gp0_and_ss_for_the_stack_segment() {
    for &(prefix, segment, _) in &OVERRIDE_BASES {
        if prefix == 0x2e {
            continue;
        }
        let mut code = vec![prefix, 0x8b, 0x05];
        code.extend_from_slice(&OPERAND_OFFSET.to_le_bytes());
        let (mut state, memory, cells) = table_machine(false);
        match prefix {
            0x26 => state.es_cache.as_mut().unwrap().limit = OPERAND_OFFSET - 1,
            0x36 => state.ss_cache.as_mut().unwrap().limit = OPERAND_OFFSET - 1,
            0x3e => state.ds_cache.as_mut().unwrap().limit = OPERAND_OFFSET - 1,
            0x64 => state.fs_cache.as_mut().unwrap().limit = OPERAND_OFFSET - 1,
            _ => state.gs_cache.as_mut().unwrap().limit = OPERAND_OFFSET - 1,
        }
        let before = state.clone();
        let out = run_with(state, memory, &code, 1, cells, true);
        let vector = if prefix == 0x36 { 12 } else { 13 };
        assert_eq!(out.exit, fault(vector, Some(0)), "{segment}");
        assert_eq!(out.state, before, "{segment}");
        assert!(operand_accesses(&out).is_empty(), "{segment}");
        // The last byte inside the limit reads; the dword that crosses it faults.
        let mut crossing = vec![prefix, 0x8b, 0x05];
        crossing.extend_from_slice(&(OPERAND_OFFSET - 3).to_le_bytes());
        let (mut state, memory, cells) = table_machine(false);
        match prefix {
            0x26 => state.es_cache.as_mut().unwrap().limit = OPERAND_OFFSET - 1,
            0x36 => state.ss_cache.as_mut().unwrap().limit = OPERAND_OFFSET - 1,
            0x3e => state.ds_cache.as_mut().unwrap().limit = OPERAND_OFFSET - 1,
            0x64 => state.fs_cache.as_mut().unwrap().limit = OPERAND_OFFSET - 1,
            _ => state.gs_cache.as_mut().unwrap().limit = OPERAND_OFFSET - 1,
        }
        let out = run_with(state, memory, &crossing, 1, cells, true);
        assert_eq!(out.exit, fault(vector, Some(0)), "{segment} crossing");
    }
}

#[test]
fn a_page_fault_through_an_override_names_the_linear_address_and_changes_nothing() {
    for &(prefix, segment, base) in &OVERRIDE_BASES {
        for store in [false, true] {
            let mut code = vec![prefix, if store { 0x89 } else { 0x8b }, 0x05];
            code.extend_from_slice(&OPERAND_OFFSET.to_le_bytes());
            let (state, mut memory, cells) = table_machine(false);
            let linear = base + u64::from(OPERAND_OFFSET);
            memory.absent(linear);
            let before = state.clone();
            let out = run_with(state, memory, &code, 1, cells, true);
            let label = format!("{segment} store={store}");
            if prefix == 0x2e && store {
                assert_eq!(out.exit, fault(13, Some(0)), "{label}");
            } else {
                assert_eq!(
                    out.exit,
                    RunExit::Fault(ArchitecturalFault {
                        vector: 14,
                        error_code: Some(0b100 | u32::from(store) << 1),
                        linear_address: Some(linear),
                    }),
                    "{label}"
                );
            }
            assert_eq!(out.state, before, "{label}");
            assert_eq!(out.retired, 0, "{label}");
        }
    }
}

#[test]
fn the_mmx_conversions_run_in_32_bit_code_and_put_the_x87_unit_in_mmx_state() {
    // CVTTPS2PI mm0, xmm1 on 1.5f and -2.5f: truncated to 1 and -2; the unit is in MMX state
    // afterwards (TOP 0, valid tags, bits 79:64 of the destination all ones).
    let (state, memory) = compat_machine();
    let cells = Cells::new();
    let mut xmm1 = [0u8; 16];
    xmm1[..4].copy_from_slice(&1.5f32.to_le_bytes());
    xmm1[4..8].copy_from_slice(&(-2.5f32).to_le_bytes());
    cells.fp.borrow_mut().sse.xmm[1] = xmm1;
    let out = run_with(state, memory, &[0x0f, 0x2c, 0xc1], 1, cells, true);
    assert_eq!(out.retired, 1, "{:?}", out.exit);
    let fp = out.cells.fp.borrow();
    assert_eq!(
        fp.x87.registers[0][..8],
        0xffff_fffe_0000_0001u64.to_le_bytes()
    );
    assert_eq!(fp.x87.registers[0][8..], [0xff, 0xff]);
    assert_eq!(fp.x87.tag_word, 0);
    drop(fp);
    // CVTPI2PS xmm0, [CS:m64] (`2E 0F 2A 05 disp32`): two int32 to two binary32, high half kept.
    let (state, mut memory) = compat_machine();
    let mut operand = 7i32.to_le_bytes().to_vec();
    operand.extend_from_slice(&(-3i32).to_le_bytes());
    memory.put(DATA, &operand);
    let mut code = vec![0x2e, 0x0f, 0x2a, 0x05];
    code.extend_from_slice(&(DATA as u32).to_le_bytes());
    let out = run(state, memory, &code, 1);
    assert_eq!(out.retired, 1, "{:?}", out.exit);
    let xmm0 = out.cells.fp.borrow().sse.xmm[0];
    assert_eq!(xmm0[..4], 7.0f32.to_le_bytes());
    assert_eq!(xmm0[4..8], (-3.0f32).to_le_bytes());
}

#[test]
fn string_and_immediate_port_io_follow_the_iopl_and_the_tss_permission_map() {
    // INSB/INSW/INSD, OUTSB/OUTSW/OUTSD (`6C`..`6F`) and `IN eAX, imm8` / `OUT imm8, eAX` (`E5`,
    // `E7`), alone and with REP, an override and `66`. The port is DX (the string forms) or the
    // immediate; the bitmap of the machine allows 0x60..0x64 and 0x3f8..0x400 only.
    let forms: [(u8, bool); 6] = [
        (0x6c, false),
        (0x6d, false),
        (0x6e, false),
        (0x6f, false),
        (0xe5, true),
        (0xe7, true),
    ];
    for (opcode, immediate) in forms {
        for prefixes in [&[][..], &[0xf3], &[0x64], &[0x66], &[0xf2, 0x2e]] {
            let mut code = prefixes.to_vec();
            code.push(opcode);
            if immediate {
                code.push(0x70);
            }
            let setup = |port: u16, iopl: u64, tr: bool| {
                let (mut state, memory) = compat_machine();
                state.gpr[Register::Rdx as usize] = u64::from(port);
                state.gpr[Register::Rcx as usize] = 4;
                state.rflags = (state.rflags & !(3 << 12)) | iopl << 12;
                if !tr {
                    state.tr = None;
                }
                (state, memory)
            };
            let label = format!("{code:02x?}");
            // Closed map at IOPL 0 (port 0x70 for the immediate forms, 0x2f8 through DX): #GP(0),
            // nothing changed.
            let (state, memory) = setup(0x2f8, 0, true);
            let before = state.clone();
            let out = run(state, memory, &code, 1);
            assert_eq!(out.exit, fault(13, Some(0)), "{label}");
            assert_eq!(out.retired, 0, "{label}");
            assert_eq!(out.state, before, "{label}");
            // An open port (DX = 0x3f8; the immediate forms use 0x60 below), IOPL 3, no TR: the
            // access has no port behind it, a refusal and not a fault.
            let mut open = code.clone();
            if immediate {
                *open.last_mut().unwrap() = 0x60;
            }
            let (state, memory) = setup(0x3f8, 0, true);
            let out = run(state, memory, &open, 1);
            assert_eq!(
                out.exit,
                RunExit::Unsupported { opcode },
                "{label} open map"
            );
            let (state, memory) = setup(0x2f8, 3, true);
            let out = run(state, memory, &code, 1);
            assert_eq!(out.exit, RunExit::Unsupported { opcode }, "{label} IOPL 3");
            let (state, memory) = setup(0x2f8, 0, false);
            let out = run(state, memory, &code, 1);
            assert_eq!(out.exit, RunExit::Unsupported { opcode }, "{label} no TR");
        }
    }
    // REP INS with ECX = 0 does nothing and needs no permission.
    let (mut state, memory) = compat_machine();
    state.gpr[Register::Rcx as usize] = 0;
    state.gpr[Register::Rdx as usize] = 0x2f8;
    let out = run(state, memory, &[0xf3, 0x6c], 1);
    assert_eq!(out.retired, 1, "{:?}", out.exit);
    // LOCK is #UD on the hardware: refused.
    let (state, memory) = compat_machine();
    let out = run(state, memory, &[0xf0, 0x6c], 1);
    assert!(
        matches!(out.exit, RunExit::Unsupported { .. }),
        "{:?}",
        out.exit
    );
}

#[test]
fn base_plus_offset_wraps_modulo_2_pow_32_and_a_crossing_operand_stops_the_run() {
    // FS base 0xF000_0000, offset 0x2000_0000: the linear address is 0x1000_0000.
    let mut code = vec![0x64, 0x8b, 0x05];
    code.extend_from_slice(&0x2000_0000u32.to_le_bytes());
    let (mut state, mut memory) = compat_machine();
    state.fs_base = 0xf000_0000;
    state.fs_cache.as_mut().unwrap().limit = u32::MAX;
    memory.map(0x1000_0000, true, true);
    memory.put(0x1000_0000, &0xcafe_f00du32.to_le_bytes());
    let out = run(state, memory, &code, 1);
    assert_eq!(out.retired, 1, "{:?}", out.exit);
    assert_eq!(reg(&out, Register::Rax), 0xcafe_f00d);
    // An operand whose first byte is at 0xFFFF_FFFE after the wrap crosses the top of the 4 GiB
    // space: what the processor does there is not known, so the run stops, nothing changed.
    let mut code = vec![0x64, 0x8b, 0x05];
    code.extend_from_slice(&0x0fff_fffeu32.to_le_bytes());
    let (mut state, memory) = compat_machine();
    state.fs_base = 0xf000_0000;
    state.fs_cache.as_mut().unwrap().limit = u32::MAX;
    let before = state.clone();
    let out = run(state, memory, &code, 1);
    assert_eq!(out.retired, 0, "{:?}", out.exit);
    assert!(
        !matches!(out.exit, RunExit::InstructionBudgetExhausted),
        "{:?}",
        out.exit
    );
    assert_eq!(out.state, before);
}

#[test]
fn the_fifteen_byte_limit_holds_for_the_entry_decoder_and_the_shared_one() {
    // Nine override bytes plus six bytes of the form fit in fifteen; ten do not (#GP(0)).
    // `FF 15 disp32` is the entry decoder's CALL [m], `8B 05 disp32` is the shared decoder's MOV.
    for (form, name) in [
        (&[0xff, 0x15][..], "call [m]"),
        (&[0x8b, 0x05][..], "mov eax,[m]"),
    ] {
        let build = |overrides: usize| {
            let mut code = vec![0x3e; overrides];
            code.extend_from_slice(form);
            code.extend_from_slice(&(DATA as u32).to_le_bytes());
            code
        };
        let (state, mut memory) = compat_machine();
        memory.put(DATA, &((RIP + 0x100) as u32).to_le_bytes());
        let fit = build(9);
        assert_eq!(fit.len(), 15);
        let out = run(state, memory, &fit, 1);
        assert_eq!(out.retired, 1, "{name}: {:?}", out.exit);
        let (state, mut memory) = compat_machine();
        memory.put(DATA, &((RIP + 0x100) as u32).to_le_bytes());
        let long = build(10);
        let out = run(state, memory, &long, 1);
        assert_eq!(out.exit, fault(13, Some(0)), "{name}");
        assert_eq!(out.retired, 0, "{name}");
    }
}

const FLAG_CF: u64 = 1;
const FLAG_TF: u64 = 1 << 8;
const FLAG_IF: u64 = 1 << 9;
const FLAG_DF: u64 = 1 << 10;
const FLAG_NT: u64 = 1 << 14;
const FLAG_RF: u64 = 1 << 16;
const FLAG_VM: u64 = 1 << 17;
const FLAG_AC: u64 = 1 << 18;
const FLAG_VIF: u64 = 1 << 19;
const FLAG_VIP: u64 = 1 << 20;
const FLAG_ID: u64 = 1 << 21;

/// The flags of a machine after `code` (a POPFD/POPFW of `image` pushed by hand, IOPL `iopl`).
fn popf_flags(code: &[u8], image: u32, iopl: u64, before: u64) -> u64 {
    let (mut state, mut memory) = compat_machine();
    state.rflags = (state.rflags & !(0xffff_ffff)) | 2 | FLAG_IF | before | iopl << 12;
    state.gpr[Register::Rsp as usize] = ESP - 4;
    memory.put(ESP - 4, &image.to_le_bytes());
    let out = run(state, memory, code, 1);
    assert_eq!(out.retired, 1, "{code:02x?}: {:?}", out.exit);
    out.state.rflags
}

#[test]
fn popfd_and_popfw_at_cpl3_follow_the_flag_rules_of_the_sdm() {
    let all = 0x00ff_ffffu32;
    // IOPL 0: IF, IOPL, VIF, VIP, VM do not load; RF clears; TF, NT, DF, AC, ID and the status
    // flags do.
    let flags = popf_flags(&[0x9d], all, 0, FLAG_RF);
    assert_eq!(flags & FLAG_IF, FLAG_IF, "IF keeps its (set) value");
    let flags = popf_flags(&[0x9d], all & !(FLAG_IF as u32), 0, 0);
    assert_eq!(flags & FLAG_IF, FLAG_IF, "IF is not cleared at IOPL 0");
    let flags = popf_flags(&[0x9d], all, 0, 0);
    assert_eq!((flags >> 12) & 3, 0, "IOPL does not load");
    assert_eq!(flags & (FLAG_VM | FLAG_VIF | FLAG_VIP | FLAG_RF), 0);
    for flag in [
        FLAG_TF,
        FLAG_NT,
        FLAG_DF,
        FLAG_AC,
        FLAG_ID,
        FLAG_CF,
        1 << 2,
        1 << 4,
        1 << 6,
        1 << 7,
        1 << 11,
    ] {
        assert_eq!(flags & flag, flag, "{flag:#x} loads");
    }
    // The image clears them again.
    let flags = popf_flags(
        &[0x9d],
        0,
        0,
        FLAG_TF | FLAG_NT | FLAG_DF | FLAG_AC | FLAG_ID | FLAG_CF,
    );
    assert_eq!(
        flags & (FLAG_TF | FLAG_NT | FLAG_DF | FLAG_AC | FLAG_ID | FLAG_CF),
        0
    );
    // IOPL 3: IF loads, IOPL still does not.
    let flags = popf_flags(&[0x9d], all & !(FLAG_IF as u32), 3, 0);
    assert_eq!(flags & FLAG_IF, 0);
    assert_eq!((flags >> 12) & 3, 3);
    let flags = popf_flags(&[0x9d], (FLAG_IF as u32) | 0x3000, 1, 0);
    assert_eq!((flags >> 12) & 3, 1, "IOPL is not raised from CPL3");
    // POPFW: 16 bits; AC and ID keep their values; ESP + 2.
    let (mut state, mut memory) = compat_machine();
    state.rflags |= FLAG_AC | FLAG_ID;
    state.gpr[Register::Rsp as usize] = ESP - 2;
    memory.put(ESP - 2, &0xffffu16.to_le_bytes());
    let out = run(state, memory, &[0x66, 0x9d], 1);
    assert_eq!(out.retired, 1, "{:?}", out.exit);
    assert_eq!(reg(&out, Register::Rsp), ESP);
    assert_eq!(out.state.rflags & (FLAG_AC | FLAG_ID), FLAG_AC | FLAG_ID);
    assert_eq!(
        out.state.rflags & (FLAG_TF | FLAG_NT | FLAG_DF),
        FLAG_TF | FLAG_NT | FLAG_DF
    );
    assert_eq!((out.state.rflags >> 12) & 3, 0);
    // PUSHFD and PUSHFW: RF and VM are zero in the image; the 16-bit image is the low half.
    let (mut state, memory) = compat_machine();
    state.rflags |= FLAG_RF | FLAG_AC | FLAG_NT | FLAG_CF;
    let out = run(state, memory, &[0x9c], 1);
    let image = u64::from(dword(&out, ESP - 4));
    assert_eq!(image & (FLAG_RF | FLAG_VM), 0);
    assert_eq!(
        image & (FLAG_AC | FLAG_NT | FLAG_CF),
        FLAG_AC | FLAG_NT | FLAG_CF
    );
    let (mut state, memory) = compat_machine();
    state.rflags |= FLAG_NT | FLAG_CF | FLAG_AC;
    let out = run(state, memory, &[0x66, 0x9c], 1);
    assert_eq!(reg(&out, Register::Rsp), ESP - 2);
    let image = u64::from(u16::from_le_bytes(
        out.memory.peek(ESP - 2, 2).unwrap().try_into().unwrap(),
    ));
    assert_eq!(image & (FLAG_NT | FLAG_CF), FLAG_NT | FLAG_CF);
    assert_eq!(image & FLAG_AC, 0, "bits above 16 are not in the image");
    // REP and LOCK are refused.
    let (state, memory) = compat_machine();
    let out = run(state, memory, &[0xf3, 0x9d], 1);
    assert!(matches!(out.exit, RunExit::Unsupported { .. }));
}

#[test]
fn tf_set_by_popfd_traps_after_the_next_instruction_and_not_after_the_popfd() {
    // POPFD loads TF = 1; `inc eax` then retires with TF set at its start: the `#DB` trap is
    // delivered after it, with the address of the instruction after `inc eax` and TF still set in
    // the image; the gate clears TF and IF.
    let (mut state, mut memory) = compat_machine();
    state.gpr[Register::Rsp as usize] = ESP - 4;
    memory.put(ESP - 4, &(FLAG_TF as u32 | 2).to_le_bytes());
    state.gpr[Register::Rax as usize] = 41;
    let out = run(state, memory, &[0x9d, 0x40, 0x90], 2);
    assert_eq!(out.retired, 2, "{:?}", out.exit);
    assert_eq!(reg(&out, Register::Rax), 42);
    assert_eq!(out.state.rip, cpl3_sweep::handler(1));
    assert_eq!(out.state.cs_selector, Some(0x08));
    assert_eq!(out.state.rflags & (FLAG_TF | FLAG_IF), 0);
    // DR6.BS marks the single step; an unwritten DR6 starts from its reset value, and bits
    // the handler has not cleared stay (here B0).
    assert_eq!(out.state.debug_registers[6], Some(0xffff_0ff0 | (1 << 14)));
    let top = cpl3_sweep::KERNEL_STACK + 0x1000;
    let frame: Vec<u64> = (0..5)
        .map(|index| {
            u64::from_le_bytes(
                out.memory
                    .peek(top - 40 + 8 * index, 8)
                    .unwrap()
                    .try_into()
                    .unwrap(),
            )
        })
        .collect();
    assert_eq!(frame[0], RIP + 2, "the next instruction");
    assert_eq!(frame[1], 0x23);
    assert_eq!(frame[2] & FLAG_TF, FLAG_TF);
    assert_eq!(frame[3], ESP);
    // Without TF: no trap.
    let (mut state, mut memory) = compat_machine();
    state.gpr[Register::Rsp as usize] = ESP - 4;
    memory.put(ESP - 4, &2u32.to_le_bytes());
    let out = run(state, memory, &[0x9d, 0x40, 0x90], 3);
    assert_eq!(out.state.rip, RIP + 3);
    assert_eq!(out.exit, RunExit::InstructionBudgetExhausted);
}

// ---- far CALL, far RET and IRETD at the same privilege level -----------------------------------

fn reg_of(state: &LongModeState, register: Register) -> u64 {
    state.gpr[register as usize]
}

fn far_machine() -> (LongModeState, SweepMemory) {
    let (state, mut memory) = compat_machine();
    memory.put_u64(GDT + 4 * 8, USER_CODE32);
    memory.put_u64(GDT + 6 * 8, USER_CODE64);
    memory.map(RIP + 0x1000, true, false);
    (state, memory)
}

#[test]
fn far_call_through_a_pointer_pushes_cs_and_eip_and_far_ret_comes_back() {
    let target = (RIP + 0x1000) as u32;
    // `FF 1D disp32` (CALL m16:32), `9A ptr16:32`, and the same through a CS override.
    let pointer = |code: &mut Vec<u8>| {
        code.extend_from_slice(&(DATA as u32).to_le_bytes());
    };
    let mut memory_form = vec![0xff, 0x1d];
    pointer(&mut memory_form);
    let mut cs_form = vec![0x2e, 0xff, 0x1d];
    pointer(&mut cs_form);
    let mut direct = vec![0x9a];
    direct.extend_from_slice(&target.to_le_bytes());
    direct.extend_from_slice(&0x23u16.to_le_bytes());
    for code in [memory_form, cs_form, direct] {
        let (state, mut memory) = far_machine();
        memory.put(DATA, &target.to_le_bytes());
        memory.put(DATA + 4, &0x23u16.to_le_bytes());
        // At the target: `inc eax`, `retf`; back at the instruction after the call: `inc ecx`.
        memory.put(u64::from(target), &[0x40, 0xcb]);
        let mut program = code.clone();
        program.push(0x41);
        let (rax0, rcx0) = (reg_of(&state, Register::Rax), reg_of(&state, Register::Rcx));
        let out = run(state, memory, &program, 4);
        let label = format!("{code:02x?}");
        assert_eq!(out.retired, 4, "{label}: {:?}", out.exit);
        assert_eq!(out.state.cs_selector, Some(0x23), "{label}");
        assert_eq!(out.state.rip, RIP + code.len() as u64 + 1, "{label}");
        assert_eq!(
            reg(&out, Register::Rax),
            rax0 as u32 as u64 + 1,
            "{label}: inc eax at the target"
        );
        assert_eq!(
            reg(&out, Register::Rcx),
            rcx0 as u32 as u64 + 1,
            "{label}: inc ecx after the return"
        );
        assert_eq!(reg(&out, Register::Rsp), ESP, "{label}");
        assert_eq!(
            dword(&out, ESP - 8),
            RIP as u32 + code.len() as u32,
            "{label}: EIP"
        );
        assert_eq!(dword(&out, ESP - 4), 0x23, "{label}: CS");
    }
    // One step: the stack and the target.
    let (state, mut memory) = far_machine();
    memory.put(DATA, &target.to_le_bytes());
    memory.put(DATA + 4, &0x23u16.to_le_bytes());
    let out = run(
        state,
        memory,
        &[
            0xff,
            0x1d,
            DATA as u8,
            (DATA >> 8) as u8,
            (DATA >> 16) as u8,
            0,
        ],
        1,
    );
    assert_eq!(out.state.rip, u64::from(target));
    assert_eq!(reg(&out, Register::Rsp), ESP - 8);
}

#[test]
fn far_ret_with_an_adjustment_drops_the_arguments() {
    let (mut state, mut memory) = far_machine();
    // The stack: EIP, CS, then eight bytes of arguments.
    state.gpr[Register::Rsp as usize] = ESP - 16;
    memory.put(ESP - 16, &((RIP + 0x1000) as u32).to_le_bytes());
    memory.put(ESP - 12, &0x23u32.to_le_bytes());
    memory.put(RIP + 0x1000, &[0x90]);
    let out = run(state, memory, &[0xca, 0x08, 0x00], 1);
    assert_eq!(out.retired, 1, "{:?}", out.exit);
    assert_eq!(out.state.rip, RIP + 0x1000);
    assert_eq!(reg(&out, Register::Rsp), ESP);
}

#[test]
fn iretd_to_the_same_level_loads_the_flags_like_popfd_and_cs_and_eip() {
    let image = |flags: u32| {
        let (mut state, mut memory) = far_machine();
        state.gpr[Register::Rsp as usize] = ESP - 12;
        memory.put(ESP - 12, &((RIP + 0x1000) as u32).to_le_bytes());
        memory.put(ESP - 8, &0x23u32.to_le_bytes());
        memory.put(ESP - 4, &flags.to_le_bytes());
        memory.put(RIP + 0x1000, &[0x90]);
        run(state, memory, &[0xcf], 1)
    };
    let out = image(0x0000_4a47 | (1 << 21) | (1 << 18) | (3 << 12) | (1 << 8));
    assert_eq!(out.retired, 1, "{:?}", out.exit);
    assert_eq!(out.state.rip, RIP + 0x1000);
    assert_eq!(reg(&out, Register::Rsp), ESP);
    let flags = out.state.rflags;
    // Status flags, DF, TF, NT, AC and ID load; IOPL does not; IF stays (IOPL 0).
    assert_eq!(flags & 0x8d5, 0x847 & 0x8d5);
    assert_eq!(
        flags & (FLAG_TF | FLAG_NT | FLAG_AC | FLAG_ID),
        FLAG_TF | FLAG_NT | FLAG_AC | FLAG_ID
    );
    assert_eq!((flags >> 12) & 3, 0);
    assert_eq!(flags & FLAG_IF, FLAG_IF);
    // An image with RF, VM, VIF or VIP set is not modeled: refused with nothing changed.
    for bit in [FLAG_RF, FLAG_VM, FLAG_VIF, FLAG_VIP] {
        let out = image(2 | bit as u32);
        assert!(
            matches!(out.exit, RunExit::Unsupported { .. }),
            "{bit:#x}: {:?}",
            out.exit
        );
        assert_eq!(out.retired, 0);
    }
}

#[test]
fn far_transfers_check_the_descriptor_the_rpl_and_the_stack() {
    let call = |selector: u16, descriptor: Option<u64>, mutate: &dyn Fn(&mut LongModeState)| {
        let (mut state, mut memory) = far_machine();
        if let Some(descriptor) = descriptor {
            memory.put_u64(GDT + 7 * 8, descriptor);
        }
        mutate(&mut state);
        let mut code = vec![0x9a];
        code.extend_from_slice(&((RIP + 0x1000) as u32).to_le_bytes());
        code.extend_from_slice(&selector.to_le_bytes());
        let before = state.clone();
        let out = run(state, memory, &code, 1);
        assert_eq!(out.state, before, "selector {selector:#x}: state");
        out.exit
    };
    let nothing = |_: &mut LongModeState| {};
    assert_eq!(call(0, None, &nothing), fault(13, Some(0)));
    assert_eq!(call(0x63, None, &nothing), fault(13, Some(0x60)));
    assert_eq!(
        call(0x3b, Some(cpl3_sweep::USER_DATA), &nothing),
        fault(13, Some(0x38))
    );
    assert_eq!(
        call(0x3b, Some(USER_CODE32 & !(1 << 47)), &nothing),
        fault(11, Some(0x38))
    );
    // A call into a 64-bit code segment is not modeled.
    assert!(matches!(
        call(0x33, None, &nothing),
        RunExit::Unsupported { .. }
    ));
    // The stack segment limit: ESP is beyond it, the push is #SS(0).
    let low_stack = |state: &mut LongModeState| {
        state.ss_cache.as_mut().unwrap().limit = 0x1000;
    };
    assert_eq!(call(0x23, None, &low_stack), fault(12, Some(0)));
    // A far RET to a selector whose RPL is below 3 is #GP(selector); a null one is #GP(0).
    let ret = |selector: u32| {
        let (mut state, mut memory) = far_machine();
        state.gpr[Register::Rsp as usize] = ESP - 8;
        memory.put(ESP - 8, &((RIP + 0x1000) as u32).to_le_bytes());
        memory.put(ESP - 4, &selector.to_le_bytes());
        let before = state.clone();
        let out = run(state, memory, &[0xcb], 1);
        assert_eq!(out.state, before);
        out.exit
    };
    assert_eq!(ret(0x20), fault(13, Some(0x20)));
    assert_eq!(ret(0), fault(13, Some(0)));
    assert!(matches!(ret(0x33), RunExit::Unsupported { .. }));
}

#[test]
fn the_single_step_trap_sets_dr6_bs_and_keeps_the_other_dr6_bits() {
    let (mut state, memory) = compat_machine();
    state.rflags |= FLAG_TF;
    state.debug_registers[6] = Some(0xffff_0ff1);
    let out = run(state, memory, &[0x90], 1);
    assert_eq!(out.state.rip, cpl3_sweep::handler(1), "{:?}", out.exit);
    assert_eq!(out.state.debug_registers[6], Some(0xffff_0ff1 | (1 << 14)));
}

// ---- the single-step trap: more cases, and the far transfers under it ---------------------------

/// The five qwords of the `#DB` frame on the kernel stack: RIP, CS, RFLAGS, RSP, SS.
fn trap_frame(out: &Out) -> Vec<u64> {
    let top = cpl3_sweep::KERNEL_STACK + 0x1000;
    (0..5)
        .map(|index| out.memory.peek_u64(top - 40 + 8 * index).unwrap())
        .collect()
}

fn with_tf() -> (LongModeState, SweepMemory) {
    let (mut state, memory) = compat_machine();
    state.rflags |= FLAG_TF;
    state
        .debug_registers
        .iter_mut()
        .for_each(|register| *register = None);
    (state, memory)
}

#[test]
fn a_popfd_that_clears_tf_traps_after_the_popfd_itself() {
    // TF was set at the start of POPFD: the trap follows it although the image cleared TF, and the
    // frame holds the flags POPFD loaded.
    let (mut state, mut memory) = with_tf();
    state.gpr[Register::Rsp as usize] = ESP - 4;
    memory.put(ESP - 4, &2u32.to_le_bytes());
    let out = run(state, memory, &[0x9d, 0x40], 1);
    assert_eq!(out.retired, 1, "{:?}", out.exit);
    assert_eq!(out.state.rip, cpl3_sweep::handler(1));
    let frame = trap_frame(&out);
    assert_eq!(frame[0], RIP + 1);
    assert_eq!(frame[2] & FLAG_TF, 0);
}

#[test]
fn a_faulting_instruction_under_tf_does_not_trap_and_keeps_tf() {
    // A fault is not a retired instruction: the run returns the fault with the state untouched and
    // TF set (the delivery of the fault is the machine's, its frame holds TF).
    let (state, memory) = with_tf();
    let before = state.clone();
    // mov eax, [DATA] with the page of DATA absent.
    let mut memory = memory;
    memory.absent(DATA & !0xfff);
    let mut code = vec![0xa1];
    code.extend_from_slice(&(DATA as u32).to_le_bytes());
    let out = run(state, memory, &code, 1);
    assert_eq!(out.retired, 0, "{:?}", out.exit);
    assert!(matches!(
        out.exit,
        RunExit::Fault(_) | RunExit::MemoryError(_)
    ));
    assert_eq!(out.state, before);
}

#[test]
fn a_rep_string_under_tf_traps_after_every_iteration_with_the_address_of_the_instruction() {
    for (ecx, expected_rip, expected_ecx) in [(3u64, RIP, 2u64), (1, RIP + 2, 0)] {
        let (mut state, memory) = with_tf();
        state.gpr[Register::Rcx as usize] = ecx;
        state.gpr[Register::Rdi as usize] = DATA;
        state.gpr[Register::Rax as usize] = 0xaa;
        let out = run(state, memory, &[0xf3, 0xaa], 1);
        assert_eq!(out.retired, 1, "ecx {ecx}: {:?}", out.exit);
        assert_eq!(reg(&out, Register::Rcx), expected_ecx, "ecx {ecx}");
        assert_eq!(
            reg(&out, Register::Rdi),
            DATA + 1,
            "ecx {ecx}: one byte stored"
        );
        assert_eq!(out.state.rip, cpl3_sweep::handler(1), "ecx {ecx}");
        assert_eq!(
            trap_frame(&out)[0],
            expected_rip,
            "ecx {ecx}: the return address"
        );
    }
    // A repeated compare stops on its condition: the last iteration traps after the instruction.
    let (mut state, memory) = with_tf();
    state.gpr[Register::Rcx as usize] = 5;
    state.gpr[Register::Rsi as usize] = DATA;
    state.gpr[Register::Rdi as usize] = DATA + 0x10;
    let out = run(state, memory, &[0xf3, 0xa6], 1);
    assert_eq!(out.retired, 1);
    assert_eq!(
        trap_frame(&out)[0],
        RIP + 2,
        "equal bytes would go on; 0 = 0 continues here"
    );
}

#[test]
fn iretd_with_nt_set_is_gp0_before_anything_is_popped() {
    let (mut state, mut memory) = far_machine();
    state.gpr[Register::Rsp as usize] = ESP - 16;
    // POPFD loads NT from the first dword; the IRETD frame follows.
    memory.put(ESP - 16, &(FLAG_NT as u32 | 2).to_le_bytes());
    memory.put(ESP - 12, &((RIP + 0x1000) as u32).to_le_bytes());
    memory.put(ESP - 8, &0x23u32.to_le_bytes());
    memory.put(ESP - 4, &2u32.to_le_bytes());
    let out = run(state, memory, &[0x9d, 0xcf], 2);
    assert_eq!(out.exit, fault(13, Some(0)));
    assert_eq!(out.retired, 1, "the POPFD retired, the IRETD did not");
    assert_eq!(out.state.rip, RIP + 1);
    assert_eq!(
        reg(&out, Register::Rsp),
        ESP - 12,
        "nothing popped by the IRETD"
    );
}

#[test]
fn iretd_to_the_same_level_with_tf_in_the_image_traps_after_the_next_instruction() {
    let (mut state, mut memory) = far_machine();
    state.gpr[Register::Rsp as usize] = ESP - 12;
    memory.put(ESP - 12, &((RIP + 0x1000) as u32).to_le_bytes());
    memory.put(ESP - 8, &0x23u32.to_le_bytes());
    memory.put(ESP - 4, &(FLAG_TF as u32 | 2).to_le_bytes());
    memory.put(RIP + 0x1000, &[0x40]);
    // No trap after the IRETD (TF was clear at its start), one after the `inc eax` it returns to.
    let out = run(state, memory, &[0xcf], 2);
    assert_eq!(out.retired, 2, "{:?}", out.exit);
    assert_eq!(out.state.rip, cpl3_sweep::handler(1));
    assert_eq!(trap_frame(&out)[0], RIP + 0x1001);
    assert_eq!(
        reg(&out, Register::Rax) & 0xff,
        (0x0u64.wrapping_add(1)) & 0xff,
        "inc eax ran"
    );
}

#[test]
fn far_return_and_iretd_to_a_selector_with_rpl_below_3_are_gp_selector() {
    for (iret, selector) in [
        (false, 0x20u32),
        (false, 0x22),
        (true, 0x20),
        (true, 0x22),
        (true, 0x21),
    ] {
        let (mut state, mut memory) = far_machine();
        let size = if iret { 12 } else { 8 };
        state.gpr[Register::Rsp as usize] = ESP - size;
        memory.put(ESP - size, &((RIP + 0x1000) as u32).to_le_bytes());
        memory.put(ESP - size + 4, &selector.to_le_bytes());
        memory.put(ESP - size + 8, &2u32.to_le_bytes());
        let before = state.clone();
        let out = run(state, memory, &[if iret { 0xcf } else { 0xcb }], 1);
        assert_eq!(
            out.exit,
            fault(13, Some(selector & !3)),
            "iret {iret} {selector:#x}"
        );
        assert_eq!(out.state, before, "iret {iret} {selector:#x}");
    }
}

#[test]
fn far_transfers_under_tf_trap_after_the_transfer_with_the_new_cs() {
    let target = (RIP + 0x1000) as u32;
    // CALL FAR ptr16:32 to 0x23: the frame holds CS 0x23 and the target.
    let (mut state, mut memory) = far_machine();
    state.rflags |= FLAG_TF;
    memory.put(u64::from(target), &[0x90]);
    let mut call = vec![0x9a];
    call.extend_from_slice(&target.to_le_bytes());
    call.extend_from_slice(&0x23u16.to_le_bytes());
    let out = run(state, memory, &call, 1);
    assert_eq!(out.retired, 1, "{:?}", out.exit);
    assert_eq!(out.state.rip, cpl3_sweep::handler(1));
    let frame = trap_frame(&out);
    assert_eq!((frame[0], frame[1]), (u64::from(target), 0x23), "far call");
    // RETF with TF set: the frame holds the return address.
    let (mut state, mut memory) = far_machine();
    state.rflags |= FLAG_TF;
    state.gpr[Register::Rsp as usize] = ESP - 8;
    memory.put(ESP - 8, &target.to_le_bytes());
    memory.put(ESP - 4, &0x23u32.to_le_bytes());
    let out = run(state, memory, &[0xcb], 1);
    assert_eq!(out.retired, 1, "{:?}", out.exit);
    assert_eq!(trap_frame(&out)[0], u64::from(target), "far return");
    // JMP FAR to the 64-bit segment 0x33: the trap is delivered from there (CS 0x33 in the frame);
    // the entry of the run does not mistake the kernel CS of the handler for a mode change.
    let (mut state, mut memory) = far_machine();
    state.rflags |= FLAG_TF;
    memory.map(0x76e4_7000, true, false);
    let mut jump = vec![0xea];
    jump.extend_from_slice(&0x76e4_7009u32.to_le_bytes());
    jump.extend_from_slice(&0x33u16.to_le_bytes());
    let out = run(state, memory, &jump, 1);
    assert_eq!(out.state.rip, cpl3_sweep::handler(1), "{:?}", out.exit);
    let frame = trap_frame(&out);
    assert_eq!((frame[0], frame[1]), (0x76e4_7009, 0x33), "far jump");
    assert_eq!(out.state.cs_selector, Some(0x08));
}

#[test]
fn far_call_and_far_return_set_the_accessed_bit_of_the_target() {
    let target = (RIP + 0x1000) as u32;
    let unaccessed = USER_CODE32 & !(1 << 40);
    let (state, mut memory) = far_machine();
    memory.put_u64(GDT + 4 * 8, unaccessed);
    memory.put(u64::from(target), &[0x90]);
    let mut call = vec![0x9a];
    call.extend_from_slice(&target.to_le_bytes());
    call.extend_from_slice(&0x23u16.to_le_bytes());
    let out = run(state, memory, &call, 1);
    assert_eq!(out.retired, 1, "{:?}", out.exit);
    assert_ne!(
        out.memory.peek_u64(GDT + 4 * 8).unwrap() & (1 << 40),
        0,
        "far call"
    );
    let (mut state, mut memory) = far_machine();
    memory.put_u64(GDT + 4 * 8, unaccessed);
    state.gpr[Register::Rsp as usize] = ESP - 8;
    memory.put(ESP - 8, &target.to_le_bytes());
    memory.put(ESP - 4, &0x23u32.to_le_bytes());
    let out = run(state, memory, &[0xcb], 1);
    assert_eq!(out.retired, 1, "{:?}", out.exit);
    assert_ne!(
        out.memory.peek_u64(GDT + 4 * 8).unwrap() & (1 << 40),
        0,
        "far return"
    );
}

#[test]
fn a_far_call_whose_stack_write_faults_changes_no_register() {
    // The stack page below ESP is absent: #PF, with EIP, CS and ESP of the instruction.
    let target = (RIP + 0x1000) as u32;
    let (mut state, memory) = far_machine();
    let page = (ESP - 8) & !0xfff;
    let mut memory = memory;
    memory.absent(page);
    state.gpr[Register::Rsp as usize] = page + 4;
    let before = state.clone();
    let mut call = vec![0x9a];
    call.extend_from_slice(&target.to_le_bytes());
    call.extend_from_slice(&0x23u16.to_le_bytes());
    let out = run(state, memory, &call, 1);
    assert!(
        matches!(out.exit, RunExit::Fault(ref f) if f.vector == 14),
        "{:?}",
        out.exit
    );
    assert_eq!(out.retired, 0);
    assert_eq!(out.state, before);
}

#[test]
fn a_far_transfer_that_wraps_esp_through_zero_is_an_address_overflow_not_a_stack_fault() {
    let target = (RIP + 0x1000) as u32;
    let mut call = vec![0x9a];
    call.extend_from_slice(&target.to_le_bytes());
    call.extend_from_slice(&0x23u16.to_le_bytes());
    let (mut state, memory) = far_machine();
    state.gpr[Register::Rsp as usize] = 4;
    let before = state.clone();
    let out = run(state, memory, &call, 1);
    assert!(
        matches!(
            out.exit,
            RunExit::MemoryError(od_isa::MemoryError::AddressOverflow { .. })
        ),
        "{:?}",
        out.exit
    );
    assert_eq!(out.state, before);
    for (code, esp) in [(vec![0xcb], 0xffff_fffcu64), (vec![0xcf], 0xffff_fff8)] {
        let (mut state, memory) = far_machine();
        state.gpr[Register::Rsp as usize] = esp;
        let before = state.clone();
        let out = run(state, memory, &code, 1);
        assert!(
            matches!(
                out.exit,
                RunExit::MemoryError(od_isa::MemoryError::AddressOverflow { .. })
            ),
            "{code:02x?} esp {esp:#x}: {:?}",
            out.exit
        );
        assert_eq!(out.state, before);
    }
}

#[test]
fn a_gate_the_model_does_not_hold_leaves_the_trap_as_f1_after_the_retired_instruction() {
    let (mut state, mut memory) = with_tf();
    // The gate of vector 1 is not present: the delivery is refused.
    memory.put(cpl3_sweep::IDT + 16, &[0u8; 16]);
    state.gpr[Register::Rax as usize] = 41;
    let out = run(state, memory, &[0x40, 0x90], 2);
    assert_eq!(
        out.exit,
        RunExit::Unsupported { opcode: 0xf1 },
        "{:?}",
        out.exit
    );
    assert_eq!(out.retired, 1, "the instruction retired");
    assert_eq!(reg(&out, Register::Rax), 42);
    assert_eq!(out.state.rip, RIP + 1);
}

#[test]
fn a_mov_ss_shadow_at_entry_ends_with_the_next_instruction_and_its_trap_follows_it() {
    // MOV SS and POP SS are refused in Compat32, so the shadow can only arrive from the caller
    // (a MOV SS retired by another member of the machine): the instruction under it retires with
    // TF set, the shadow is spent, and the trap follows that instruction (SDM Vol. 3 §6.8.3: the
    // trap of the MOV SS itself is delayed to the end of the next instruction).
    let (mut state, memory) = with_tf();
    state.sti_shadow = Some(StiShadow::Blocking);
    let out = run(state, memory, &[0x90, 0x90], 1);
    assert_eq!(out.retired, 1, "{:?}", out.exit);
    assert_eq!(out.state.rip, cpl3_sweep::handler(1));
    assert_eq!(trap_frame(&out)[0], RIP + 1);
    assert_eq!(out.state.sti_shadow, Some(StiShadow::Clear));
    for refused in [[0x8e, 0xd0], [0x17, 0x90]] {
        let (state, memory) = compat_machine();
        let out = run(state, memory, &refused, 1);
        assert!(
            matches!(out.exit, RunExit::Unsupported { .. }),
            "{refused:02x?}"
        );
    }
}

#[test]
fn int_n_under_tf_enters_the_kernel_and_the_trap_is_not_delivered_from_there() {
    // `INT 0x2e` retires into the handler (CPL0); the single-step trap of that instruction is not
    // delivered from kernel mode: the run stops with F1 after the retired instruction, with the
    // INT frame intact (recorded in ISSUE-810 item 8).
    let (state, memory) = with_tf();
    let out = run(state, memory, &[0xcd, 0x2e], 1);
    assert_eq!(out.retired, 1, "{:?}", out.exit);
    assert_eq!(out.exit, RunExit::Unsupported { opcode: 0xf1 });
    assert_eq!(out.state.rip, cpl3_sweep::handler(0x2e));
    assert_eq!(out.state.debug_registers[6], None);
}

// ---- the oracle of the code-segment window: the access a form makes decides what CS does ------------

/// What the decoder decides for `2E <form>`: `Read` (decodes), `Write` (`#GP(0)` at decode, the store
/// through CS) or `Unknown` (a form whose access kind `Operation::modrm_access()` does not name).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Decided {
    Read,
    Write,
    Unknown,
}

/// The operation of an instruction without the register numbers and names (so that `reg` values of the
/// same form compare equal), as text.
fn shape_of(instruction: &od_isa::long_decode::Instruction) -> String {
    let mut text = format!("{:?}", instruction.operation);
    for name in ["Rax", "Rcx", "Rdx", "Rbx", "Rsp", "Rbp", "Rsi", "Rdi"] {
        text = text.replace(name, "R");
    }
    text.retain(|c| !c.is_ascii_digit());
    text
}

/// [`decode`] on a machine built once (the sweep decodes tens of thousands of byte strings).
fn decode_on(
    memory: &mut SweepMemory,
    bytes: &[u8],
) -> Result<od_isa::long_decode::Instruction, DecodeError> {
    memory.put(RIP, bytes);
    memory.put(RIP + bytes.len() as u64, &[0x90; 16]);
    od_isa::long_decode::decode(
        memory,
        RIP,
        AccessContext {
            mode: InstructionMode::Compatibility32,
            privilege: PrivilegeLevel::Ring3,
            origin: AccessOrigin::Explicit,
        },
    )
}

fn decided_by_cs(memory: &mut SweepMemory, bytes_without_segment: &[u8]) -> Decided {
    let mut code = vec![0x2e];
    code.extend_from_slice(bytes_without_segment);
    match decode_on(memory, &code) {
        Ok(_) => Decided::Read,
        Err(DecodeError::Memory(od_isa::MemoryError::Architectural(_))) => Decided::Write,
        Err(_) => Decided::Unknown,
    }
}

/// Every `[mandatory prefix] opcode /r` with `mod = 00, rm = 101` (an absolute `disp32` operand), the
/// eight `reg` values, then `disp32` and four immediate bytes: the opcode space of the primary, `0F`,
/// `0F 38` and `0F 3A` maps under none of `66`, `F2`, `F3`.
fn modrm_sweep() -> Vec<Vec<u8>> {
    let is_prefix = |byte: u8| {
        matches!(
            byte,
            0x26 | 0x2e | 0x36 | 0x3e | 0x64 | 0x65 | 0x66 | 0x67 | 0xf0 | 0xf2 | 0xf3
        )
    };
    let mut opcodes: Vec<Vec<u8>> = Vec::new();
    for byte in 0..=255u8 {
        // `A0`..`A3` take an absolute offset in place of a ModR/M byte (the moffs forms below).
        if !is_prefix(byte) && byte != 0x0f && !(0xa0..=0xa3).contains(&byte) {
            opcodes.push(vec![byte]);
        }
        // `0F 38` and `0F 3A` are the escapes of the three-byte maps, swept below.
        if byte != 0x38 && byte != 0x3a {
            opcodes.push(vec![0x0f, byte]);
        }
    }
    for map in [0x38, 0x3a] {
        for byte in 0..=255u8 {
            opcodes.push(vec![0x0f, map, byte]);
        }
    }
    let mut out = Vec::new();
    // The moffs forms `A0`..`A3` have no ModR/M byte: the absolute offset follows the opcode.
    for mandatory in [None, Some(0x66u8)] {
        for opcode in 0xa0..=0xa3u8 {
            let mut code: Vec<u8> = mandatory.into_iter().collect();
            code.push(opcode);
            code.extend_from_slice(&OPERAND_OFFSET.to_le_bytes());
            code.extend_from_slice(&[0x01, 0x00, 0x00, 0x00]);
            out.push(code);
        }
    }
    for mandatory in [None, Some(0x66u8), Some(0xf2), Some(0xf3)] {
        for opcode in &opcodes {
            for reg in 0..8u8 {
                let mut code: Vec<u8> = mandatory.into_iter().collect();
                code.extend_from_slice(opcode);
                code.push(0x05 | (reg << 3));
                code.extend_from_slice(&OPERAND_OFFSET.to_le_bytes());
                code.extend_from_slice(&[0x01, 0x00, 0x00, 0x00]);
                out.push(code);
            }
        }
    }
    out
}

#[test]
fn the_code_segment_decision_agrees_with_the_accesses_every_decodable_form_makes() {
    let linear = OVERRIDE_BASES[3].2 + u64::from(OPERAND_OFFSET);
    let mut reads = 0;
    let mut writes = 0;
    let mut unknown = std::collections::BTreeSet::new();
    let mut inconclusive_reads = std::collections::BTreeSet::new();
    let mut inconclusive_writes = std::collections::BTreeSet::new();
    let mut violations = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let (_, mut decoder_memory) = compat_machine();
    for body in modrm_sweep() {
        let mut ds = vec![0x3e];
        ds.extend_from_slice(&body);
        let Ok(instruction) = decode_on(&mut decoder_memory, &ds) else {
            continue;
        };
        // Forms that differ only in the register the `reg` field names are one form for this oracle.
        let shape = shape_of(&instruction);
        let has_memory_operand = shape.contains("Memory(");
        if !seen.insert((body[..body.len() - 9].to_vec(), shape)) {
            continue;
        }
        let decided = decided_by_cs(&mut decoder_memory, &body);
        // Every general register is zero: a bit-string form (`BT m,r`) then addresses the first
        // element. A form that reaches no memory with the seed x87 state (`FBSTP` needs a valid
        // ST(0) and no pending exception) runs once more with a clean full stack.
        let mut run = None;
        for full_stack in [false, true] {
            let (mut state, memory, cells) = table_machine(false);
            for (index, register) in state.gpr.iter_mut().enumerate() {
                if index != Register::Rsp as usize {
                    *register = 0;
                }
            }
            // XSAVE is conditional on EDX:EAX. Keep EAX nonzero for this
            // oracle form so the CS decision is compared with its data write.
            if body.starts_with(&[0x0f, 0xae, 0x25]) {
                state.gpr[Register::Rax as usize] = 1;
            }
            if full_stack {
                let mut fp = cells.fp.borrow_mut();
                fp.x87.tag_word = 0;
                fp.x87.status_word &= 0x3800;
                let top = usize::from(fp.x87.top());
                fp.x87.registers[top] = [0, 0, 0, 0, 0, 0, 0, 0x80, 0xff, 0x3f];
            }
            let out = run_with(state, memory, &ds, 1, cells, true);
            let reached = operand_accesses(&out)
                .iter()
                .any(|access| (linear..linear + 512).contains(&access.address));
            run = Some(out);
            if reached {
                break;
            }
        }
        let out = run.unwrap();
        let accesses: Vec<_> = operand_accesses(&out)
            .into_iter()
            .filter(|access| (linear..linear + 512).contains(&access.address))
            .collect();
        let stores = accesses.iter().any(|access| {
            matches!(
                access.kind,
                cpl3_sweep::DataAccess::Write | cpl3_sweep::DataAccess::Atomic
            )
        });
        let intends = accesses
            .iter()
            .any(|access| access.kind == cpl3_sweep::DataAccess::ReadForWrite);
        let label = format!("{ds:02x?}");
        match decided {
            Decided::Read => {
                if !accesses.is_empty() {
                    reads += 1;
                } else if has_memory_operand {
                    inconclusive_reads.insert(label.clone());
                }
                if stores || intends {
                    violations.push(format!(
                        "{label}: CS reads it, the form writes: {accesses:?}"
                    ));
                }
            }
            Decided::Write => {
                if out.retired == 1 && !stores && !intends && !accesses.is_empty() {
                    violations.push(format!(
                        "{label}: CS refuses a store, the form only reads: {accesses:?}"
                    ));
                }
                if stores || intends {
                    writes += 1;
                } else {
                    inconclusive_writes.insert(label.clone());
                }
            }
            Decided::Unknown => {
                unknown.insert(format!("{:02x?}", instruction.opcode));
            }
        }
    }
    // Every form with a memory operand is decided by the decoder and checked against its accesses.
    assert!(
        unknown.is_empty(),
        "forms `modrm_access` does not name: {unknown:?}"
    );
    assert!(
        inconclusive_reads.is_empty() && inconclusive_writes.is_empty(),
        "forms that reached no memory: reads {inconclusive_reads:?}, writes {inconclusive_writes:?}"
    );
    // The size of the checked set is pinned: a decoder that stops decoding a form must be noticed.
    // EAX=1 makes the XSAVE case reach its data write instead of being a no-op.
    // Additional read forms cover the AES, SHA and PCLMULQDQ memory operands.
    assert_eq!((reads, writes), (485, 301));
}
