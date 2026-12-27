//! AVX-base control and MXCSR forms (SDM Table 14-7).

use od_isa::execute::{
    self, ControlRegisterPolicy, Cpl0ProfileSet, Cpl0ProfileSetExit, GuestFpState, RunExit,
};
use od_isa::long_decode::{self, Operation};
use od_isa::memory::ArchitecturalFault;
use od_isa::state::SseState;
use od_isa::{AccessContext, GuestMemory, LongModeState, MemoryError, Register};
use std::cell::RefCell;

const CODE: u64 = 0x10000;
const DATA: u64 = 0x20000;

#[derive(Clone)]
struct TraceMemory {
    code: Vec<u8>,
    data: Vec<u8>,
    reads: Vec<(u64, usize)>,
    writes: Vec<(u64, Vec<u8>)>,
    read_fault: Option<u64>,
    write_fault: Option<u64>,
}

impl TraceMemory {
    fn new(code: &[u8]) -> Self {
        Self {
            code: code.to_vec(),
            data: vec![0; 0x4000],
            reads: Vec::new(),
            writes: Vec::new(),
            read_fault: None,
            write_fault: None,
        }
    }

    fn fault(address: u64) -> MemoryError {
        MemoryError::Architectural(ArchitecturalFault {
            vector: 14,
            error_code: Some(0),
            linear_address: Some(address),
        })
    }

    fn range(address: u64, len: usize) -> Result<std::ops::Range<usize>, MemoryError> {
        let start = address
            .checked_sub(DATA)
            .ok_or_else(|| MemoryError::Backend("access below test data".into()))?
            as usize;
        let end = start
            .checked_add(len)
            .filter(|end| *end <= 0x4000)
            .ok_or_else(|| MemoryError::Backend("access outside test data".into()))?;
        Ok(start..end)
    }
}

impl GuestMemory for TraceMemory {
    fn fetch(&mut self, address: u64, _: AccessContext) -> Result<u8, MemoryError> {
        let offset = address
            .checked_sub(CODE)
            .ok_or_else(|| MemoryError::Backend("fetch below test code".into()))?
            as usize;
        self.code
            .get(offset)
            .copied()
            .ok_or_else(|| MemoryError::Backend("fetch past test code".into()))
    }

    fn read(&mut self, address: u64, _: AccessContext, out: &mut [u8]) -> Result<(), MemoryError> {
        self.reads.push((address, out.len()));
        if let Some(fault) = self
            .read_fault
            .filter(|fault| address <= *fault && *fault < address.saturating_add(out.len() as u64))
        {
            return Err(Self::fault(fault));
        }
        out.copy_from_slice(&self.data[Self::range(address, out.len())?]);
        Ok(())
    }

    fn write(&mut self, address: u64, _: AccessContext, bytes: &[u8]) -> Result<(), MemoryError> {
        self.writes.push((address, bytes.to_vec()));
        if let Some(fault) = self.write_fault.filter(|fault| {
            address <= *fault && *fault < address.saturating_add(bytes.len() as u64)
        }) {
            return Err(Self::fault(fault));
        }
        self.data[Self::range(address, bytes.len())?].copy_from_slice(bytes);
        Ok(())
    }

    fn mfence(&mut self, _: AccessContext) -> Result<(), MemoryError> {
        Ok(())
    }
}

fn state() -> LongModeState {
    let mut state = LongModeState::default();
    state.rip = CODE;
    state.sse = Some(SseState {
        xmm: [[0; 16]; 16],
        ymm_hi: [[0; 16]; 16],
        mxcsr: 0x1f80,
    });
    state.cr0 = Some(0x8001_0033);
    state.cr4 = Some((1 << 5) | (1 << 9) | (1 << 10) | (1 << 18));
    state.activity = Some(od_isa::CpuActivity::Running);
    state.sti_shadow = Some(od_isa::StiShadow::Clear);
    state.xcr0 = Some(7);
    state.gpr[Register::Rax as usize] = DATA;
    state
}

fn step(code: &[u8], state: &mut LongModeState, memory: &mut TraceMemory) -> RunExit {
    memory.code = code.to_vec();
    let sse = state.sse.take().expect("fixture SSE state");
    let mut x87 = od_isa::state::X87State::fixture_seed();
    x87.instruction_selector = Some(0);
    x87.data_selector = Some(0);
    let cell = RefCell::new(GuestFpState { x87, sse });
    let set = Cpl0ProfileSet::new(ControlRegisterPolicy::Cpl0BaseLong64V1)
        .with_cpuid(&od_isa::cpuid::CpuidProfile::OdX8664V2Windows)
        .with_fp_state(&cell);
    let result = execute::run_with_cpl0_profile_set(
        state,
        memory,
        execute::RunConfig {
            instruction_budget: 1,
            stop_rip: None,
            context: AccessContext {
                privilege: od_isa::PrivilegeLevel::Ring0,
                ..AccessContext::default()
            },
        },
        od_isa::INTEGER_FLAGS,
        &set,
        None,
        || false,
    )
    .expect("configured CPL0 FP profile");
    state.sse = Some(cell.borrow().sse.clone());
    match result.exit {
        Cpl0ProfileSetExit::Run(exit) => exit,
        other => panic!("unexpected profile exit {other:?}"),
    }
}

#[test]
fn vex_ldstmxcsr_wig_extensions_and_exact_m32_contract() {
    // C4 E1 78 / C4 E1 F8 differ only in W, which is ignored. Both use pp=0,
    // L=0, vvvv=1111. REX.B selects R8 as the base in the extended case.
    for (code, base) in [
        (&[0xc4, 0xe1, 0x78, 0xae, 0x10][..], DATA),
        (&[0xc4, 0xe1, 0xf8, 0xae, 0x18][..], DATA),
        (&[0xc4, 0x81, 0x78, 0xae, 0x10][..], DATA),
        (&[0xc4, 0x81, 0xf8, 0xae, 0x18][..], DATA),
        (&[0xc4, 0xe1, 0x78, 0xae, 0x54, 0x88, 0x10][..], DATA + 0x30),
    ] {
        let decoded =
            long_decode::decode(&mut TraceMemory::new(code), CODE, AccessContext::default())
                .unwrap();
        if (code[4] >> 3) & 7 == 2 {
            assert!(
                matches!(decoded.operation, Operation::LdmxcsrMemory { source } if source.size == od_isa::state::OperandSize::Dword)
            );
        } else {
            assert!(
                matches!(decoded.operation, Operation::Stmxcsr(memory) if memory.size == od_isa::state::OperandSize::Dword)
            );
        }
        let mut cpu = state();
        if code[1] & 0x20 == 0 {
            cpu.gpr[Register::Rax as usize] = DATA + 0x80;
            cpu.gpr[Register::R8 as usize] = base;
        }
        cpu.gpr[Register::Rcx as usize] = 8;
        let mut memory = TraceMemory::new(code);
        if (code[4] >> 3) & 7 == 2 {
            let offset = (base - DATA) as usize;
            memory.data[offset..offset + 4].copy_from_slice(&0x1f40u32.to_le_bytes());
            let outcome = step(code, &mut cpu, &mut memory);
            assert!(
                matches!(outcome, RunExit::InstructionBudgetExhausted),
                "{code:02x?}: {outcome:?}"
            );
            assert_eq!(cpu.sse.as_ref().unwrap().mxcsr, 0x1f40);
            assert_eq!(memory.reads, vec![(base, 4)]);
            assert!(memory.writes.is_empty());
        } else {
            cpu.sse.as_mut().unwrap().mxcsr = 0x1234_5678;
            let outcome = step(code, &mut cpu, &mut memory);
            assert!(
                matches!(outcome, RunExit::InstructionBudgetExhausted),
                "{code:02x?}: {outcome:?}"
            );
            assert_eq!(
                memory.writes,
                vec![(base, 0x1234_5678u32.to_le_bytes().to_vec())]
            );
            assert!(memory.reads.is_empty());
        }
    }
}

#[test]
fn vex_mxcsr_faults_and_reserved_contents_do_not_commit() {
    let load = [0xc4, 0xe1, 0x78, 0xae, 0x10];
    let store = [0xc4, 0xe1, 0x78, 0xae, 0x18];

    let mut cpu = state();
    cpu.sse.as_mut().unwrap().mxcsr = 0x1fa5;
    let before = cpu.clone();
    let mut memory = TraceMemory::new(&load);
    memory.read_fault = Some(DATA + 2);
    let outcome = step(&load, &mut cpu, &mut memory);
    assert!(
        matches!(outcome, RunExit::Fault(ref f) if f.vector == 14 && f.linear_address == Some(DATA + 2)),
        "{outcome:?}"
    );
    assert_eq!(cpu, before);
    assert_eq!(memory.reads, vec![(DATA, 4)]);

    let mut cpu = state();
    memory = TraceMemory::new(&load);
    memory.data[..4].copy_from_slice(&0x8000_0000u32.to_le_bytes());
    let before = cpu.clone();
    assert!(
        matches!(step(&load, &mut cpu, &mut memory), RunExit::Fault(ref f) if f.vector == 13 && f.error_code == Some(0))
    );
    assert_eq!(cpu, before);
    assert_eq!(memory.reads, vec![(DATA, 4)]);

    let mut cpu = state();
    cpu.sse.as_mut().unwrap().mxcsr = 0x1f80;
    let before = cpu.clone();
    memory = TraceMemory::new(&store);
    memory.write_fault = Some(DATA + 3);
    assert!(
        matches!(step(&store, &mut cpu, &mut memory), RunExit::Fault(ref f) if f.vector == 14 && f.linear_address == Some(DATA + 3))
    );
    assert_eq!(cpu, before);
    assert_eq!(
        memory.writes,
        vec![(DATA, 0x1f80u32.to_le_bytes().to_vec())]
    );
}

#[test]
fn vex_mxcsr_reserved_fields_raise_ud_and_other_0fae_remains_unsupported() {
    for code in [
        &[0xc4, 0xe1, 0x70, 0xae, 0x10][..], // vvvv != 1111
        &[0xc4, 0xe1, 0x7c, 0xae, 0x10][..], // L=1
        &[0xc4, 0xe1, 0x79, 0xae, 0x10][..], // pp=66
        &[0xc4, 0xe1, 0x7a, 0xae, 0x10][..], // pp=F3
        &[0xc4, 0xe1, 0x7b, 0xae, 0x10][..], // pp=F2
        &[0xc4, 0xe1, 0x78, 0xae, 0xd0][..], // register operand
    ] {
        let decoded =
            long_decode::decode(&mut TraceMemory::new(code), CODE, AccessContext::default());
        assert!(
            matches!(decoded, Err(long_decode::DecodeError::Invalid { .. })),
            "{code:02x?}: {decoded:?}"
        );
        let mut cpu = state();
        let before = cpu.clone();
        let mut memory = TraceMemory::new(code);
        let outcome = step(code, &mut cpu, &mut memory);
        assert!(
            matches!(outcome, RunExit::Fault(ref f) if f.vector == 6),
            "{code:02x?}: {outcome:?}"
        );
        assert_eq!(cpu, before, "{code:02x?}");
        assert!(memory.reads.is_empty());
        assert!(memory.writes.is_empty());
    }

    // /0 is not the MXCSR transfer family and keeps its existing fail-closed
    // classification instead of being swept into a broad VEX 0F AE #UD rule.
    let code = [0xc4, 0xe1, 0x78, 0xae, 0x00];
    let decoded = long_decode::decode(&mut TraceMemory::new(&code), CODE, AccessContext::default());
    assert!(matches!(
        decoded,
        Err(long_decode::DecodeError::Unsupported { .. })
    ));
}

#[test]
fn vex_zero_upper_and_zero_all_update_only_the_architectural_lanes() {
    for (code, all) in [
        (&[0xc5, 0xf8, 0x77][..], false),
        (&[0xc5, 0xfc, 0x77][..], true),
    ] {
        let mut cpu = state();
        {
            let sse = cpu.sse.as_mut().unwrap();
            for i in 0..16 {
                sse.xmm[i] = [0x11 + i as u8; 16];
                sse.ymm_hi[i] = [0x80 + i as u8; 16];
            }
        }
        let xmm_before = cpu.sse.as_ref().unwrap().xmm;
        let mxcsr = cpu.sse.as_ref().unwrap().mxcsr;
        let mut memory = TraceMemory::new(code);
        assert!(matches!(
            step(code, &mut cpu, &mut memory),
            RunExit::InstructionBudgetExhausted
        ));
        let sse = cpu.sse.as_ref().unwrap();
        for i in 0..16 {
            assert_eq!(sse.ymm_hi[i], [0; 16]);
            assert_eq!(sse.xmm[i], if all { [0; 16] } else { xmm_before[i] });
        }
        assert_eq!(sse.mxcsr, mxcsr);
        assert!(memory.reads.is_empty());
        assert!(memory.writes.is_empty());
    }
}

#[test]
fn vex_zero_reserved_fields_are_ud_without_state_changes() {
    for code in [
        &[0xc5, 0xf0, 0x77][..], // vvvv != 1111
        &[0xc5, 0xf9, 0x77][..], // pp=66
        &[0xc5, 0xfa, 0x77][..], // pp=F3
        &[0xc5, 0xfb, 0x77][..], // pp=F2
    ] {
        let mut cpu = state();
        cpu.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
        cpu.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
        let before = cpu.clone();
        let mut memory = TraceMemory::new(code);
        assert!(
            matches!(step(code, &mut cpu, &mut memory), RunExit::Fault(ref f) if f.vector == 6),
            "{code:02x?}"
        );
        assert_eq!(cpu, before, "{code:02x?}");
        assert!(memory.reads.is_empty());
        assert!(memory.writes.is_empty());
    }
}

#[test]
fn vex_execution_ignores_legacy_em_osfxsr_gates_but_keeps_ts_and_xcr0() {
    let forms: &[(&[u8], bool)] = &[
        (&[0xc5, 0xf8, 0x77], false),                   // VZEROUPPER
        (&[0xc5, 0xfe, 0x6f, 0x00], true),              // VMOVDQU ymm0, [rax]
        (&[0xc5, 0xf8, 0x58, 0x00], false),             // VADDPS xmm0, xmm0, [rax]
        (&[0xc5, 0xf1, 0xfe, 0xc2], false),             // VPADDD xmm0, xmm1, xmm2
        (&[0xc4, 0xe2, 0x71, 0x50, 0xc2], false),       // VPDPBUSD xmm0, xmm1, xmm2
        (&[0xc4, 0xe3, 0x79, 0x63, 0xc1, 0x00], false), // VPCMPISTRI xmm0, xmm1, 0
    ];
    for &(code, wide) in forms {
        for em in [false, true] {
            for osfxsr in [false, true] {
                let mut cpu = state();
                cpu.cr0 = Some(0x8001_0033 | if em { 1 << 2 } else { 0 });
                cpu.cr4 = Some((1 << 5) | (1 << 18) | if osfxsr { 1 << 9 } else { 0 });
                let mut memory = TraceMemory::new(code);
                assert_eq!(
                    step(code, &mut cpu, &mut memory),
                    RunExit::InstructionBudgetExhausted,
                    "{code:02x?} EM={em} OSFXSR={osfxsr}"
                );
                assert_eq!(
                    !memory.reads.is_empty(),
                    code == [0xc5, 0xfe, 0x6f, 0x00] || code == [0xc5, 0xf8, 0x58, 0x00]
                );
            }
        }
        let mut cpu = state();
        cpu.cr0 = Some(0x8001_003b); // TS set; EM clear
        cpu.cr4 = Some((1 << 5) | (1 << 18)); // OSFXSR clear
        let mut memory = TraceMemory::new(code);
        assert!(
            matches!(step(code, &mut cpu, &mut memory), RunExit::Fault(ref f) if f.vector == 7),
            "{code:02x?}"
        );
        assert!(memory.reads.is_empty());

        if wide {
            let mut cpu = state();
            cpu.xcr0 = Some(3); // SSE enabled, YMM disabled
            let mut memory = TraceMemory::new(code);
            assert!(
                matches!(step(code, &mut cpu, &mut memory), RunExit::Fault(ref f) if f.vector == 6)
            );
            assert!(memory.reads.is_empty());
        } else {
            let mut cpu = state();
            cpu.xcr0 = Some(1); // x87 only: XCR0.SSE disabled
            let mut memory = TraceMemory::new(code);
            assert!(
                matches!(step(code, &mut cpu, &mut memory), RunExit::Fault(ref f) if f.vector == 6)
            );
            assert!(memory.reads.is_empty());
        }
    }
}

#[test]
fn legacy_sse_keeps_em_osfxsr_and_ts_faults_before_memory() {
    let code = [0x0f, 0x58, 0x00]; // ADDPS xmm0, [rax]
    for (em, osfxsr, ts, expected) in [
        (true, true, false, 6),
        (false, false, false, 6),
        (false, true, true, 7),
    ] {
        let mut cpu = state();
        cpu.cr0 = Some(0x8001_0033 | if em { 1 << 2 } else { 0 } | if ts { 1 << 3 } else { 0 });
        cpu.cr4 = Some((1 << 5) | (1 << 18) | if osfxsr { 1 << 9 } else { 0 });
        let mut memory = TraceMemory::new(&code);
        assert!(
            matches!(step(&code, &mut cpu, &mut memory), RunExit::Fault(ref f) if f.vector == expected)
        );
        assert!(memory.reads.is_empty());
    }
    let mut cpu = state();
    let mut memory = TraceMemory::new(&code);
    assert_eq!(
        step(&code, &mut cpu, &mut memory),
        RunExit::InstructionBudgetExhausted
    );
    assert_eq!(memory.reads, vec![(DATA, 16)]);
}

#[test]
fn vex_mxcsr_addr32_segment_override_uses_wrapped_base_and_m32() {
    // FS/GS + address-size override, [EAX+0x10], with high RAX bits proving
    // 32-bit effective-address calculation. Both operands remain exactly m32.
    for (code, segment_base, load) in [
        (
            &[0x64, 0x67, 0xc5, 0xf8, 0xae, 0x50, 0x10][..],
            DATA - 0x20,
            true,
        ),
        (
            &[0x65, 0x67, 0xc5, 0xf8, 0xae, 0x58, 0x10][..],
            DATA - 0x20,
            false,
        ),
    ] {
        let decoded =
            long_decode::decode(&mut TraceMemory::new(code), CODE, AccessContext::default())
                .unwrap();
        assert!(
            matches!(decoded.operation, Operation::LdmxcsrMemory { source } if source.size == od_isa::state::OperandSize::Dword)
                == load
        );
        assert!(
            matches!(decoded.operation, Operation::Stmxcsr(memory) if memory.size == od_isa::state::OperandSize::Dword)
                == !load
        );
        let mut cpu = state();
        cpu.fs_base = if code[0] == 0x64 { segment_base } else { 0 };
        cpu.gs_base = if code[0] == 0x65 { segment_base } else { 0 };
        cpu.gpr[Register::Rax as usize] = 0xffff_ffff_0000_0010;
        let mut memory = TraceMemory::new(code);
        memory.data[0..4].copy_from_slice(&0x1f40u32.to_le_bytes());
        assert_eq!(
            step(code, &mut cpu, &mut memory),
            RunExit::InstructionBudgetExhausted
        );
        if load {
            assert_eq!(memory.reads, vec![(DATA, 4)]);
            assert_eq!(cpu.sse.as_ref().unwrap().mxcsr, 0x1f40);
        } else {
            assert_eq!(
                memory.writes,
                vec![(DATA, 0x1f80u32.to_le_bytes().to_vec())]
            );
        }
    }
}

#[test]
fn vex_ldstmxcsr_ignore_legacy_controls_but_preserve_avx_gates() {
    let forms: &[(&[u8], bool)] = &[
        (&[0xc5, 0xf8, 0xae, 0x10], true),  // VLDMXCSR [rax]
        (&[0xc5, 0xf8, 0xae, 0x18], false), // VSTMXCSR [rax]
    ];
    for &(code, load) in forms {
        let mut cpu = state();
        cpu.cr0 = Some(0x8001_0037); // EM=1, TS=0
        cpu.cr4 = Some((1 << 5) | (1 << 18)); // OSFXSR=0, OSXSAVE=1
        let mut memory = TraceMemory::new(code);
        memory.data[..4].copy_from_slice(&0x1f40u32.to_le_bytes());
        assert_eq!(
            step(code, &mut cpu, &mut memory),
            RunExit::InstructionBudgetExhausted
        );
        if load {
            assert_eq!(memory.reads, vec![(DATA, 4)]);
        } else {
            assert_eq!(
                memory.writes,
                vec![(DATA, 0x1f80u32.to_le_bytes().to_vec())]
            );
        }

        for (cr0, cr4, xcr0, vector) in [
            (0x8001_003b, (1 << 5) | (1 << 18), 7, 7), // TS -> #NM
            (0x8001_0033, 1 << 5, 7, 6),               // OSXSAVE clear -> #UD
            (0x8001_0033, (1 << 5) | (1 << 18), 1, 6), // SSE state disabled -> #UD
        ] {
            let mut cpu = state();
            cpu.cr0 = Some(cr0);
            cpu.cr4 = Some(cr4);
            cpu.xcr0 = Some(xcr0);
            let mut memory = TraceMemory::new(code);
            assert!(
                matches!(step(code, &mut cpu, &mut memory), RunExit::Fault(ref f) if f.vector == vector)
            );
            assert!(memory.reads.is_empty());
            assert!(memory.writes.is_empty());
        }
    }

    // Legacy STMXCSR retains its CR0.EM and CR4.OSFXSR #UD conditions.
    for (em, osfxsr) in [(true, true), (false, false)] {
        let code = [0x0f, 0xae, 0x18];
        let mut cpu = state();
        cpu.cr0 = Some(0x8001_0033 | if em { 1 << 2 } else { 0 });
        cpu.cr4 = Some((1 << 5) | (1 << 18) | if osfxsr { 1 << 9 } else { 0 });
        let mut memory = TraceMemory::new(&code);
        assert!(
            matches!(step(&code, &mut cpu, &mut memory), RunExit::Fault(ref f) if f.vector == 6)
        );
        assert!(memory.writes.is_empty());
    }
}
