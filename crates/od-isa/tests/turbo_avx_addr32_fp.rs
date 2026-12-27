use od_isa::execute::{self, StepOutcome};
use od_isa::long_decode::{self, Operation};
use od_isa::memory::ArchitecturalFault;
use od_isa::state::SseState;
use od_isa::{AccessContext, GuestMemory, LongModeState, MemoryError, Register};

const CODE: u64 = 0x1000;
const START: u64 = 0xffff_fff0;

struct BoundaryMemory {
    code: Vec<u8>,
    reads: Vec<(u64, usize)>,
    fault_at: Option<u64>,
}

impl BoundaryMemory {
    fn new(code: &[u8], fault_at: Option<u64>) -> Self {
        Self {
            code: code.to_vec(),
            reads: Vec::new(),
            fault_at,
        }
    }
}

impl GuestMemory for BoundaryMemory {
    fn fetch(&mut self, address: u64, _: AccessContext) -> Result<u8, MemoryError> {
        self.code
            .get(address.wrapping_sub(CODE) as usize)
            .copied()
            .ok_or(MemoryError::Backend("fetch outside code".into()))
    }

    fn read(&mut self, address: u64, _: AccessContext, out: &mut [u8]) -> Result<(), MemoryError> {
        self.reads.push((address, out.len()));
        if self
            .fault_at
            .is_some_and(|fault| address <= fault && fault < address + out.len() as u64)
        {
            return Err(MemoryError::Architectural(ArchitecturalFault {
                vector: 14,
                error_code: Some(0),
                linear_address: self.fault_at,
            }));
        }
        out.fill(0);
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
    let mut state = LongModeState {
        rip: CODE,
        ..LongModeState::default()
    };
    state.gpr[Register::Rax as usize] = START;
    state.xcr0 = Some(0b111);
    state.sse = Some(SseState {
        xmm: [[0; 16]; 16],
        ymm_hi: [[0; 16]; 16],
        mxcsr: 0x1f80,
    });
    state
}

fn assert_contiguous_reads(code: &[u8]) {
    let mut s = state();
    s.sse.as_mut().unwrap().xmm[0] = [0x21; 16];
    s.sse.as_mut().unwrap().ymm_hi[0] = [0x43; 16];
    let mut memory = BoundaryMemory::new(code, None);
    assert!(matches!(
        execute::step(&mut s, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(memory.reads, [(START, 16), (0x1_0000_0000, 16)]);
}

fn assert_single_read(code: &[u8], bytes: usize) {
    let mut memory = BoundaryMemory::new(code, None);
    let mut s = state();
    assert!(matches!(
        execute::step(&mut s, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(memory.reads, [(START, bytes)]);
}

#[test]
fn addr32_vex_fp_reads_cross_four_gib_contiguously_for_supported_contexts_and_widths() {
    // VADDPS ymm0, ymm1, [eax] and VDPPS ymm0, ymm0, [eax], imm8.
    let vaddps = [0x67, 0xc5, 0xf4, 0x58, 0x00];
    let vdpps = [0x67, 0xc4, 0xe3, 0x7d, 0x40, 0x00, 0xff];
    for code in [&vaddps[..], &vdpps[..]] {
        let decoded = long_decode::decode(
            &mut BoundaryMemory::new(code, None),
            CODE,
            AccessContext::default(),
        )
        .unwrap();
        assert!(matches!(
            decoded.operation,
            Operation::VexFpArith { .. } | Operation::VexFpMisc { .. }
        ));
        assert_contiguous_reads(code);

        // CPL and default-order contexts must preserve the same linear byte stream.
        let mut s = state();
        let mut memory = BoundaryMemory::new(code, None);
        let context = AccessContext {
            privilege: od_isa::PrivilegeLevel::Ring0,
            ..AccessContext::default()
        };
        assert!(matches!(
            execute::step(&mut s, &mut memory, context).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(memory.reads, [(START, 16), (0x1_0000_0000, 16)]);
    }
    assert_single_read(&[0x67, 0xc5, 0xf2, 0x58, 0x00], 4); // VADDSS m32
    assert_single_read(&[0x67, 0xc5, 0xf3, 0x58, 0x00], 8); // VADDSD m64
    assert_single_read(&[0x67, 0xc5, 0xf0, 0x58, 0x00], 16); // VADDPS xmm, m128
}

#[test]
fn addr32_vex_fp_second_half_fault_prevents_destination_commit() {
    let code = [0x67, 0xc5, 0xf4, 0x58, 0x00];
    let mut s = state();
    s.sse.as_mut().unwrap().xmm[0] = [0xa5; 16];
    s.sse.as_mut().unwrap().ymm_hi[0] = [0x5a; 16];
    let before = s.clone();
    let mut memory = BoundaryMemory::new(&code, Some(0x1_0000_0000));
    let outcome = execute::step(&mut s, &mut memory, AccessContext::default()).unwrap();
    assert!(
        matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 14),
        "{outcome:?}"
    );
    assert_eq!(memory.reads, [(START, 16), (0x1_0000_0000, 16)]);
    assert_eq!(
        s.sse.as_ref().unwrap().xmm[0],
        before.sse.as_ref().unwrap().xmm[0]
    );
    assert_eq!(
        s.sse.as_ref().unwrap().ymm_hi[0],
        before.sse.as_ref().unwrap().ymm_hi[0]
    );
    assert_eq!(s.rip, CODE);
}

#[test]
fn addr32_xcr0_rejection_happens_before_the_fp_memory_read() {
    let code = [0x67, 0xc5, 0xf4, 0x58, 0x00];
    let mut s = state();
    s.xcr0 = Some(0b011);
    let mut memory = BoundaryMemory::new(&code, None);
    let outcome = execute::step(&mut s, &mut memory, AccessContext::default()).unwrap();
    assert!(
        matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6),
        "{outcome:?}"
    );
    assert!(memory.reads.is_empty());
}

#[test]
fn addr32_fma_memory_forms_are_admitted_only_after_their_reader_is_audited() {
    // FMA3 packed YMM m256 source is read as a single contiguous address range.
    let code = [0x67, 0xc4, 0xe2, 0x75, 0x98, 0x00];
    let decoded = long_decode::decode(
        &mut BoundaryMemory::new(&code, None),
        CODE,
        AccessContext::default(),
    );
    assert!(
        matches!(
            decoded,
            Ok(long_decode::Instruction {
                operation: Operation::Fma { .. },
                ..
            })
        ),
        "{decoded:?}"
    );
    assert_contiguous_reads(&code);

    // FMA4 is a VEX.128-only form in this interpreter slice; its scalar and
    // packed widths still use the original address-size-truncated start.
    let fma4 = [0x67, 0xc4, 0xe3, 0x69, 0x68, 0x08, 0x40];
    let decoded = long_decode::decode(
        &mut BoundaryMemory::new(&fma4, None),
        CODE,
        AccessContext::default(),
    );
    assert!(
        matches!(
            decoded,
            Ok(long_decode::Instruction {
                operation: Operation::Fma4 { .. },
                ..
            })
        ),
        "{decoded:?}"
    );
    assert_single_read(&fma4, 16);
}
