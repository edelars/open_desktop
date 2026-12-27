use od_isa::execute::{self, StepOutcome};
use od_isa::memory::ArchitecturalFault;
use od_isa::state::SseState;
use od_isa::{AccessContext, GuestMemory, LongModeState, MemoryError};

const CODE: u64 = 0x10000;

#[derive(Default)]
struct TraceMemory {
    code: Vec<u8>,
    fetches: Vec<u64>,
    reads: Vec<(u64, usize)>,
    writes: Vec<(u64, usize)>,
    fault_at: Option<u64>,
}

impl GuestMemory for TraceMemory {
    fn fetch(&mut self, address: u64, _: AccessContext) -> Result<u8, MemoryError> {
        self.fetches.push(address);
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
        if let Some(fault_at) = self
            .fault_at
            .filter(|fault| address <= *fault && *fault < address + out.len() as u64)
        {
            return Err(MemoryError::Architectural(ArchitecturalFault {
                vector: 14,
                error_code: Some(0),
                linear_address: Some(fault_at),
            }));
        }
        out.fill(0);
        Ok(())
    }

    fn write(&mut self, address: u64, _: AccessContext, value: &[u8]) -> Result<(), MemoryError> {
        self.writes.push((address, value.len()));
        Ok(())
    }

    fn mfence(&mut self, _: AccessContext) -> Result<(), MemoryError> {
        Ok(())
    }
}

fn state() -> LongModeState {
    LongModeState {
        rip: CODE,
        xcr0: Some(0b110),
        sse: Some(SseState {
            xmm: [[0x5a; 16]; 16],
            ymm_hi: [[0xa5; 16]; 16],
            mxcsr: 0x1f80,
        }),
        ..LongModeState::default()
    }
}

#[test]
fn vex_memory_families_accept_fs_gs_and_address_size_override() {
    // The cases span packed FP, moves, logic, AVX2, element transfers and AVX-VNNI.
    // 67 truncates the GPR expression first; the selected segment base is added after it.
    let cases: [(&[u8], bool, usize); 11] = [
        (&[0x64, 0x67, 0xc5, 0xf0, 0x58, 0x02], false, 16), // VADDPS xmm0,xmm1,fs:[edx]
        (&[0x65, 0x67, 0xc5, 0xf8, 0x10, 0x02], false, 16), // VMOVUPS xmm0,gs:[edx]
        (&[0x64, 0xc5, 0xfa, 0x10, 0x02], false, 4),        // VMOVSS xmm0,fs:[rdx]
        (&[0x64, 0x67, 0xc5, 0xf0, 0x57, 0x02], false, 16), // VXORPS xmm0,xmm1,fs:[edx]
        (&[0x65, 0x67, 0xc4, 0xe2, 0x71, 0x40, 0x02], false, 16), // VPMULLD xmm0,xmm1,gs:[edx]
        (&[0x64, 0xc4, 0xe3, 0x79, 0x16, 0x02, 0x00], true, 4), // VPEXTRD fs:[rdx],xmm0,0
        (&[0x65, 0x67, 0xc4, 0xe3, 0x71, 0x21, 0x02, 0x00], false, 4), // VINSERTPS xmm0,xmm1,gs:m32,0
        (&[0x64, 0xc4, 0xe2, 0x79, 0x21, 0x02], false, 4),             // VPMOVSXBD xmm0,fs:[rdx]
        (&[0x64, 0x67, 0xc4, 0xe2, 0x71, 0x50, 0x02], false, 16), // VPDPBUSD xmm0,xmm1,fs:[edx]
        (&[0x65, 0x67, 0xc4, 0xe2, 0x71, 0x00, 0x02], false, 16), // VPSHUFB xmm0,xmm1,gs:[edx]
        (&[0x65, 0x67, 0xc4, 0xe2, 0x71, 0x0c, 0x02], false, 16), // VPERMILPS xmm0,xmm1,gs:[edx]
    ];
    for (code, is_store, width) in cases {
        let mut state = state();
        state.gpr[2] = if code[1] == 0x67 {
            0x1234_5678_ffff_fff0
        } else {
            0xffff_fff0
        };
        state.fs_base = 0x2000;
        state.gs_base = 0x4000;
        let before = state.clone();
        let segment_base = if code[0] == 0x64 {
            state.fs_base
        } else {
            state.gs_base
        };
        let address = segment_base + 0xffff_fff0;
        let mut memory = TraceMemory {
            code: code.to_vec(),
            ..TraceMemory::default()
        };
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert_eq!(outcome, StepOutcome::Advanced, "{code:02x?}");
        if is_store {
            assert_eq!(memory.reads, vec![]);
            assert_eq!(memory.writes, vec![(address, 4)], "{code:02x?}");
        } else {
            assert_eq!(memory.reads, vec![(address, width)], "{code:02x?}");
            assert!(memory.writes.is_empty());
        }
        assert_eq!(state.rip, CODE + code.len() as u64, "{code:02x?}");
        assert_eq!(state.fs_base, before.fs_base);
        assert_eq!(state.gs_base, before.gs_base);
    }
}

#[test]
fn vex_segmented_memory_faults_preserve_state_and_gates_precede_access() {
    let code = [0x64, 0x67, 0xc5, 0xf5, 0xfe, 0x02]; // VPADDD ymm0,ymm1,fs:[edx]
    let mut state = state();
    state.gpr[2] = 0x1234_5678_ffff_fff0;
    state.fs_base = 0x2000;
    let before = state.clone();
    let fault_at = 0x1_0000_2000;
    let mut memory = TraceMemory {
        code: code.to_vec(),
        fault_at: Some(fault_at),
        ..TraceMemory::default()
    };
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(
        matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 14 && fault.linear_address == Some(fault_at))
    );
    assert_eq!(memory.reads, vec![(0x1_0000_1ff0, 16), (fault_at, 16)]);
    assert_eq!(
        state, before,
        "second-half #PF cannot commit the destination"
    );

    let mut state = before.clone();
    state.fs_base = 0x0000_8000_0000_0000;
    let before_gp = state.clone();
    let mut memory = TraceMemory {
        code: code.to_vec(),
        ..TraceMemory::default()
    };
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 13));
    assert!(
        memory.reads.is_empty(),
        "noncanonical range is rejected before access"
    );
    assert_eq!(state, before_gp);

    let mut state = before;
    state.xcr0 = Some(0b010);
    let before_ud = state.clone();
    let mut memory = TraceMemory {
        code: code.to_vec(),
        ..TraceMemory::default()
    };
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
    assert!(
        memory.reads.is_empty(),
        "XCR0 #UD must precede segmented access"
    );
    assert_eq!(state, before_ud);
}

#[test]
fn vex_maskmovdqu_implicit_rdi_honors_fs_gs_and_address_override() {
    let cases: [(&[u8], u64, u64); 4] = [
        (&[0x64, 0xc5, 0xf9, 0xf7, 0xc1], 0x8010, 0xa010),
        (&[0x65, 0xc5, 0xf9, 0xf7, 0xc1], 0x8010, 0xc010),
        (
            &[0x64, 0x67, 0xc5, 0xf9, 0xf7, 0xc1],
            0x1234_5678_ffff_fff0,
            0x1_0000_1ff0,
        ),
        (
            &[0x65, 0x67, 0xc5, 0xf9, 0xf7, 0xc1],
            0x1234_5678_ffff_fff0,
            0x1_0000_3ff0,
        ),
    ];
    for (code, rdi, address) in cases {
        let mut state = state();
        state.gpr[7] = rdi;
        state.fs_base = 0x2000;
        state.gs_base = 0x4000;
        state.sse.as_mut().unwrap().xmm[0] = [0x37; 16];
        state.sse.as_mut().unwrap().xmm[1] = [0; 16];
        state.sse.as_mut().unwrap().xmm[1][1] = 0x80;
        state.sse.as_mut().unwrap().xmm[1][9] = 0x80;
        let mut memory = TraceMemory {
            code: code.to_vec(),
            ..TraceMemory::default()
        };
        assert_eq!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced,
            "{code:02x?}"
        );
        assert_eq!(memory.reads, vec![(address, 16)], "{code:02x?}");
        assert_eq!(memory.writes, vec![(address, 16)], "{code:02x?}");
        assert_eq!(state.rip, CODE + code.len() as u64, "{code:02x?}");
    }
}

#[test]
fn vex_maskmovdqu_segmented_fault_and_xcr0_gate_do_not_write() {
    let code = [0x64, 0x67, 0xc5, 0xf9, 0xf7, 0xc1];
    let address = 0x1_0000_1ff0;
    let mut state = state();
    state.gpr[7] = 0x1234_5678_ffff_fff0;
    state.fs_base = 0x2000;
    state.sse.as_mut().unwrap().xmm[1] = [0; 16];
    state.sse.as_mut().unwrap().xmm[1][0] = 0x80;
    let before = state.clone();
    let mut memory = TraceMemory {
        code: code.to_vec(),
        fault_at: Some(address + 7),
        ..TraceMemory::default()
    };
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(
        matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 14 && fault.error_code == Some(2))
    );
    assert_eq!(memory.reads, vec![(address, 16)]);
    assert!(memory.writes.is_empty());
    assert_eq!(state, before);

    let mut state = before;
    state.xcr0 = Some(0b010);
    let before = state.clone();
    let mut memory = TraceMemory {
        code: code.to_vec(),
        ..TraceMemory::default()
    };
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
    assert!(memory.reads.is_empty());
    assert!(memory.writes.is_empty());
    assert_eq!(state, before);
}

#[test]
fn legacy_maskmovdqu_segment_override_stays_unsupported() {
    let code = [0x64, 0x66, 0x0f, 0xf7, 0xc1];
    let mut state = state();
    state.gpr[7] = 0x8010;
    state.fs_base = 0x2000;
    let before = state.clone();
    let mut memory = TraceMemory {
        code: code.to_vec(),
        ..TraceMemory::default()
    };
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(
        !matches!(outcome, StepOutcome::Advanced),
        "legacy encoding: {outcome:?}"
    );
    assert!(memory.reads.is_empty());
    assert!(memory.writes.is_empty());
    assert_eq!(state, before);
}

#[test]
fn vex_segmented_invalid_prefixes_are_rejected_before_memory_access() {
    // These currently fail closed without a data access. Legacy-prefix-before-VEX still
    // reports Unsupported instead of architectural #UD; that decoder gap is recorded below.
    for code in [
        &[0xf2, 0xc5, 0xf0, 0x58, 0xc2][..],             // F2 before VEX
        &[0xf3, 0xc4, 0xe1, 0x78, 0x58, 0xc2][..],       // F3 before VEX
        &[0x66, 0xc5, 0xf0, 0x58, 0xc2][..],             // 66 before VEX
        &[0xf0, 0xc5, 0xf0, 0x58, 0xc2][..],             // LOCK before VEX
        &[0x48, 0xc5, 0xf0, 0x58, 0xc2][..],             // REX before VEX
        &[0x64, 0x65, 0x67, 0xc5, 0xf8, 0x10, 0x02][..], // duplicate segment prefix
    ] {
        let mut state = state();
        let before = state.clone();
        let mut memory = TraceMemory {
            code: code.to_vec(),
            ..TraceMemory::default()
        };
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        if matches!(code[0], 0xf2 | 0xf3 | 0x66 | 0xf0 | 0x48) {
            assert!(
                matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6),
                "{code:02x?}: {outcome:?}"
            );
            assert_eq!(
                memory.fetches,
                vec![CODE, CODE + 1],
                "only prefix and VEX introducer are fetched"
            );
        } else {
            assert!(
                !matches!(outcome, StepOutcome::Advanced),
                "{code:02x?}: {outcome:?}"
            );
        }
        assert!(
            memory.reads.is_empty(),
            "invalid prefix cannot access memory"
        );
        assert_eq!(state, before);
    }

    // FS/GS are ignored on explicit VEX register-only forms; there is no memory
    // operand to receive a base, while `67` remains valid before the VEX prefix.
    let code = [0x64, 0x67, 0xc5, 0xf8, 0x10, 0xc2]; // VMOVUPS xmm0,xmm2
    let mut state = state();
    let mut memory = TraceMemory {
        code: code.to_vec(),
        ..TraceMemory::default()
    };
    assert_eq!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    );
    assert!(memory.reads.is_empty());
    assert!(memory.writes.is_empty());
    assert_eq!(state.rip, CODE + code.len() as u64);
}

#[test]
fn vex_reserved_fields_and_illegal_pp_are_ud_before_operand_access() {
    for (code, fetched) in [
        (&[0xc5, 0xf5, 0x51, 0xc2][..], 4), // VSQRTPD YMM with reserved vvvv != 1111b
        (&[0xc5, 0xf5, 0x5b, 0xc2], 4),     // VCVTPS2DQ YMM with reserved vvvv != 1111b
        (&[0xc5, 0xf1, 0xe6, 0x02], 4),     // VCVT* E6 memory form with bad vvvv
        (&[0xc5, 0xfb, 0x5b, 0xc2], 3),     // F2 pp has no 5B VEX form
        (&[0xc5, 0xf8, 0xe6, 0xc2], 3),     // no-prefix pp has no E6 VEX form
        (&[0xc5, 0xfa, 0x2f, 0xc2], 3),     // F3 pp has no VCOMI/UCOMI form
        (&[0xc5, 0xfb, 0x2e, 0xc2], 3),     // F2 pp has no VCOMI/UCOMI form
    ] {
        let mut state = state();
        let before = state.clone();
        let mut memory = TraceMemory {
            code: code.to_vec(),
            ..TraceMemory::default()
        };
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6),
            "{code:02x?}: {outcome:?}"
        );
        assert_eq!(
            memory.fetches,
            (0..fetched).map(|offset| CODE + offset).collect::<Vec<_>>(),
            "{code:02x?}"
        );
        assert!(
            memory.reads.is_empty(),
            "invalid VEX fields cannot read an operand"
        );
        assert!(
            memory.writes.is_empty(),
            "invalid VEX fields cannot write an operand"
        );
        assert_eq!(state, before, "invalid VEX fields cannot change state");
    }

    // Legal scalar VSQRT keeps vvvv as its merge source. The packed unary forms
    // require the reserved all-ones field, and legal pp owners stay executable.
    for code in [
        &[0xc5, 0xf2, 0x51, 0xc2][..], // VSQRTSS xmm0,xmm1,xmm2
        &[0xc5, 0xf8, 0x51, 0xc2],     // VSQRTPS xmm0,xmm2
        &[0xc5, 0xf9, 0x5b, 0xc2],     // VCVTPS2DQ xmm0,xmm2
        &[0xc5, 0xf8, 0x5b, 0xc2],     // VCVTDQ2PS xmm0,xmm2
        &[0xc5, 0xf9, 0xe6, 0xc2],     // VCVTTPD2DQ xmm0,xmm2
        &[0xc5, 0xf8, 0x2f, 0xc2],     // VCOMISS xmm0,xmm2
        &[0xc5, 0xf9, 0x2e, 0xc2],     // VUCOMISD xmm0,xmm2
    ] {
        let mut state = state();
        let mut memory = TraceMemory {
            code: code.to_vec(),
            ..TraceMemory::default()
        };
        assert_eq!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced,
            "{code:02x?}"
        );
        assert!(memory.reads.is_empty(), "register form: {code:02x?}");
    }
}
