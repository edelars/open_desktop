use od_isa::execute::{self, StepOutcome};
use od_isa::memory::ArchitecturalFault;
use od_isa::state::SseState;
use od_isa::{AccessContext, GuestMemory, LongModeState, MemoryError};

const CODE: u64 = 0x10000;

struct TraceMemory {
    code: Vec<u8>,
    reads: Vec<(u64, usize)>,
    fault_at: Option<u64>,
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
        out.fill(0x04);
        Ok(())
    }

    fn write(&mut self, _: u64, _: AccessContext, _: &[u8]) -> Result<(), MemoryError> {
        Err(MemoryError::Backend("unexpected write".into()))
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
            xmm: [[0; 16]; 16],
            ymm_hi: [[0; 16]; 16],
            mxcsr: 0x1f80,
        }),
        ..LongModeState::default()
    }
}

#[test]
fn vex_addr32_integer_vectors_read_one_contiguous_source_before_commit() {
    // VPADDD xmm/ymm, [edx]; VPSLLW ymm, xmm2, [edx]; VPSRLD xmm, xmm1, [edx].
    let cases: [(&[u8], usize); 4] = [
        (&[0x67, 0xc5, 0xf1, 0xfe, 0x02], 16),
        (&[0x67, 0xc5, 0xf5, 0xfe, 0x02], 32),
        (&[0x67, 0xc5, 0xed, 0xf1, 0x02], 16),
        (&[0x67, 0xc5, 0xf1, 0xd2, 0x02], 16),
    ];
    for (code, width) in cases {
        let mut state = state();
        state.gpr[2] = 0x1234_5678_ffff_fff0;
        state.sse.as_mut().unwrap().xmm[0] = [0xaa; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0xbb; 16];
        let before = state.clone();
        let fault_at = if width == 32 {
            0x1_0000_0000
        } else {
            0xffff_ffff
        };
        let mut memory = TraceMemory {
            code: code.to_vec(),
            reads: Vec::new(),
            fault_at: Some(fault_at),
        };
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 14 && fault.linear_address == Some(fault_at)),
            "{code:02x?}: {outcome:?}"
        );
        let expected = if width == 32 {
            vec![(0xffff_fff0, 16), (0x1_0000_0000, 16)]
        } else {
            vec![(0xffff_fff0, 16)]
        };
        assert_eq!(memory.reads, expected, "{code:02x?}");
        assert_eq!(state, before, "fault cannot commit any destination lane");

        let mut gated = before.clone();
        gated.xcr0 = Some(0b010);
        let mut memory = TraceMemory {
            code: code.to_vec(),
            reads: Vec::new(),
            fault_at: None,
        };
        assert!(matches!(
            execute::step(&mut gated, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Fault(ref fault) if fault.vector == 6
        ));
        assert!(
            memory.reads.is_empty(),
            "XCR0 #UD must precede operand access"
        );

        let mut state = before;
        let mut memory = TraceMemory {
            code: code.to_vec(),
            reads: Vec::new(),
            fault_at: None,
        };
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(memory.reads, expected);
    }
}

#[test]
fn vex_addr32_immediate_word_shift_memory_form_is_invalid_before_read() {
    // VEX.256.66.0F 71 /6 is register-only; memory is #UD before any operand access.
    let code = [0x67, 0xc5, 0xed, 0x71, 0x32, 0x03];
    let mut state = state();
    state.gpr[2] = 0x1234_5678_0002_0000;
    let before = state.clone();
    let mut memory = TraceMemory {
        code: code.to_vec(),
        reads: Vec::new(),
        fault_at: None,
    };
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(
        matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6),
        "{outcome:?}"
    );
    assert!(
        memory.reads.is_empty(),
        "invalid encoding cannot read an operand"
    );
    assert_eq!(state, before);
}

#[test]
fn vex_shift_immediate_reserved_pp_values_are_invalid_before_operand_access() {
    for opcode in [0x71, 0x72, 0x73] {
        for p1 in [0xf8, 0xfa, 0xfb] {
            // VEX.pp = 00, F3, F2; all require 66.
            let code = [0x67, 0xc5, p1, opcode, 0xd1, 0x03]; // valid /2, xmm1 source
            let mut state = state();
            state.gpr[2] = 0xfeed_face_0002_0000;
            let before = state.clone();
            let mut memory = TraceMemory {
                code: code.to_vec(),
                reads: Vec::new(),
                fault_at: None,
            };
            let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
            assert!(
                matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6),
                "{code:02x?}: {outcome:?}"
            );
            assert!(
                memory.reads.is_empty(),
                "invalid pp cannot access the operand: {code:02x?}"
            );
            assert_eq!(state, before, "invalid pp cannot commit state: {code:02x?}");
        }
    }
}

#[test]
fn vex_addr32_movd_checks_alignment_before_memory_read() {
    use od_isa::long_decode::{self, Operation, Sse3Source};
    let code = [0x67, 0xc5, 0xf9, 0x6e, 0x02]; // vmovd xmm0, [edx]
    let mut state = state();
    state.gpr[2] = 0xfeed_face_0002_0001; // addr32 -> unaligned DATA+1
    state.rflags |= 1 << 18; // RFLAGS.AC
    let before = state.clone();
    let mut memory = TraceMemory {
        code: code.to_vec(),
        reads: Vec::new(),
        fault_at: None,
    };
    let context = AccessContext {
        privilege: od_isa::PrivilegeLevel::Ring3,
        ..AccessContext::default()
    };
    let mut decode_memory = TraceMemory {
        code: code.to_vec(),
        reads: Vec::new(),
        fault_at: None,
    };
    let decoded = long_decode::decode(&mut decode_memory, CODE, context).unwrap();
    assert!(
        matches!(
            decoded.operation,
            Operation::VexSse2Int {
                kind: od_isa::sse2_int::Sse2IntKind::MovdLoad,
                bits: 128,
                source: Sse3Source::Memory(_),
                ..
            }
        ),
        "unexpected VMOVD operation: {:?}",
        decoded.operation
    );
    let outcome = execute::step(&mut state, &mut memory, context).unwrap();
    assert!(
        matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 17),
        "{outcome:?}"
    );
    assert!(memory.reads.is_empty(), "#AC must precede the data read");
    assert_eq!(state, before);
}

#[test]
fn vex_addr32_register_immediate_shift_is_allowed_without_memory_access() {
    use od_isa::long_decode::{self, Operation, Sse3Source, VexShiftImmKind};
    let code = [0x67, 0xc5, 0xf9, 0x71, 0xf1, 0x03]; // vpsllw xmm0, xmm1, 3
    let mut state = state();
    state.sse.as_mut().unwrap().xmm[1] = [2; 16];
    let before = state.clone();
    let context = AccessContext::default();
    let mut decode_memory = TraceMemory {
        code: code.to_vec(),
        reads: Vec::new(),
        fault_at: None,
    };
    let decoded = long_decode::decode(&mut decode_memory, CODE, context).unwrap();
    assert!(matches!(
        decoded.operation,
        Operation::VexShiftImm {
            kind: VexShiftImmKind::Psllw,
            bits: 128,
            source: Sse3Source::Register(1),
            ..
        }
    ));

    let mut memory = TraceMemory {
        code: code.to_vec(),
        reads: Vec::new(),
        fault_at: None,
    };
    let outcome = execute::step(&mut state, &mut memory, context).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(state.sse.as_ref().unwrap().xmm[0], [16; 16]);
    assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
    assert_eq!(memory.reads, []);
    assert_eq!(before.gpr, state.gpr);
}
