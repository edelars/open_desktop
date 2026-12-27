use od_isa::execute::{self, StepOutcome};
use od_isa::long_decode::{self, Operation};
use od_isa::state::SseState;
use od_isa::{AccessContext, GuestMemory, LongModeState, MemoryError, Register};

const CODE: u64 = 0x10000;
const DATA: u64 = 0x20000;

struct Ram {
    bytes: Vec<u8>,
    reads: Vec<(u64, usize)>,
    writes: Vec<(u64, usize)>,
    fault_at: Option<u64>,
}
impl Ram {
    fn new(code: &[u8]) -> Self {
        let mut bytes = vec![0; 0x22000];
        bytes[CODE as usize..CODE as usize + code.len()].copy_from_slice(code);
        Self {
            bytes,
            reads: vec![],
            writes: vec![],
            fault_at: None,
        }
    }
    fn fault(&self, a: u64, n: usize) -> Result<(), MemoryError> {
        if self.fault_at.is_some_and(|f| a <= f && f < a + n as u64) {
            Err(MemoryError::Architectural(
                od_isa::memory::ArchitecturalFault {
                    vector: 14,
                    error_code: Some(0),
                    linear_address: self.fault_at,
                },
            ))
        } else {
            Ok(())
        }
    }
}
impl GuestMemory for Ram {
    fn fetch(&mut self, a: u64, _: AccessContext) -> Result<u8, MemoryError> {
        self.bytes
            .get(a as usize)
            .copied()
            .ok_or_else(|| MemoryError::Backend("fetch".into()))
    }
    fn read(&mut self, a: u64, _: AccessContext, o: &mut [u8]) -> Result<(), MemoryError> {
        self.reads.push((a, o.len()));
        self.fault(a, o.len())?;
        o.copy_from_slice(&self.bytes[a as usize..a as usize + o.len()]);
        Ok(())
    }
    fn write(&mut self, a: u64, _: AccessContext, b: &[u8]) -> Result<(), MemoryError> {
        self.writes.push((a, b.len()));
        self.fault(a, b.len())?;
        self.bytes[a as usize..a as usize + b.len()].copy_from_slice(b);
        Ok(())
    }
    fn mfence(&mut self, _: AccessContext) -> Result<(), MemoryError> {
        Ok(())
    }
}
fn state() -> LongModeState {
    let mut s = LongModeState::default();
    s.rip = CODE;
    s.xcr0 = Some(6);
    s.sse = Some(SseState {
        xmm: [[0; 16]; 16],
        ymm_hi: [[0; 16]; 16],
        mxcsr: 0x1f80,
    });
    s
}
fn step(code: &[u8], s: &mut LongModeState, m: &mut Ram) {
    assert!(matches!(
        execute::step(s, m, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(s.rip, CODE + code.len() as u64);
}
fn decode(code: &[u8]) -> Operation {
    long_decode::decode(&mut Ram::new(code), CODE, AccessContext::default())
        .unwrap_or_else(|e| panic!("{code:02x?}: {e:?}"))
        .operation
}

#[test]
fn byte_word_dword_qword_insert_extract_decode_and_execute() {
    let pinsrb = [0xc4, 0xe3, 0x71, 0x20, 0xc1, 0x03];
    assert!(matches!(
        decode(&pinsrb),
        Operation::VexInsertElement {
            element_bytes: 1,
            ..
        }
    ));
    let mut s = state();
    s.gpr[Register::Rcx as usize] = 0xfeed_face_1234_5678;
    s.sse.as_mut().unwrap().xmm[1] = [0x11; 16];
    s.sse.as_mut().unwrap().ymm_hi[0] = [0xff; 16];
    let flags = s.rflags;
    step(&pinsrb, &mut s, &mut Ram::new(&pinsrb));
    assert_eq!(&s.sse.as_ref().unwrap().xmm[0][..3], &[0x11; 3]);
    assert_eq!(s.sse.as_ref().unwrap().xmm[0][3], 0x78);
    assert_eq!(s.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
    assert_eq!(s.rflags, flags);

    let pinsrw = [0xc5, 0xf1, 0xc4, 0xc1, 0x03];
    assert!(matches!(
        decode(&pinsrw),
        Operation::VexInsertElement {
            element_bytes: 2,
            ..
        }
    ));
    let mut s = state();
    s.gpr[Register::Rcx as usize] = 0xfeed_face_1234_5678;
    s.sse.as_mut().unwrap().xmm[1] = [0x22; 16];
    step(&pinsrw, &mut s, &mut Ram::new(&pinsrw));
    assert_eq!(
        &s.sse.as_ref().unwrap().xmm[0][6..8],
        &0x5678u16.to_le_bytes()
    );

    for (code, width) in [
        ([0xc4, 0xe3, 0x71, 0x22, 0xc1, 0x03], 4),
        ([0xc4, 0xe3, 0xf1, 0x22, 0xc1, 0x03], 8),
    ] {
        let operation = decode(&code);
        match width {
            4 => assert!(
                matches!(operation, Operation::VexPinsrd { .. }),
                "{operation:?}"
            ),
            8 => assert!(
                matches!(
                    operation,
                    Operation::VexInsertElement {
                        element_bytes: 8,
                        ..
                    }
                ),
                "{operation:?}"
            ),
            _ => unreachable!(),
        }
    }
    let pinsrq = [0xc4, 0xe3, 0xf1, 0x22, 0xc1, 0x01];
    let mut s = state();
    s.gpr[Register::Rcx as usize] = 0xfeed_face_1234_5678;
    s.sse.as_mut().unwrap().xmm[1] = [0x33; 16];
    step(&pinsrq, &mut s, &mut Ram::new(&pinsrq));
    assert_eq!(
        &s.sse.as_ref().unwrap().xmm[0][8..16],
        &0xfeed_face_1234_5678u64.to_le_bytes()
    );

    let pextrb = [0xc4, 0xe3, 0x79, 0x14, 0xc1, 0x06];
    let mut s = state();
    s.sse.as_mut().unwrap().xmm[0][6] = 0xa5;
    s.gpr[Register::Rcx as usize] = u64::MAX;
    step(&pextrb, &mut s, &mut Ram::new(&pextrb));
    assert_eq!(s.gpr[Register::Rcx as usize], 0xa5);
    let pextrw = [0xc4, 0xe3, 0x79, 0x15, 0xc1, 0x03];
    let mut s = state();
    s.sse.as_mut().unwrap().xmm[0][6..8].copy_from_slice(&0xbeefu16.to_le_bytes());
    step(&pextrw, &mut s, &mut Ram::new(&pextrw));
    assert_eq!(s.gpr[Register::Rcx as usize], 0xbeef);
    let pextrw_alias = [0xc5, 0xf9, 0xc5, 0xc1, 0x03];
    let mut s = state();
    s.sse.as_mut().unwrap().xmm[1][6..8].copy_from_slice(&0xfaceu16.to_le_bytes());
    step(&pextrw_alias, &mut s, &mut Ram::new(&pextrw_alias));
    assert_eq!(s.gpr[Register::Rax as usize], 0xface);
    let pextrw_alias_ext = [0xc4, 0x41, 0x79, 0xc5, 0xc1, 0x03];
    let mut s = state();
    s.sse.as_mut().unwrap().xmm[9][6..8].copy_from_slice(&0xbeefu16.to_le_bytes());
    step(&pextrw_alias_ext, &mut s, &mut Ram::new(&pextrw_alias_ext));
    assert_eq!(s.gpr[Register::R8 as usize], 0xbeef);
    let pextrq = [0xc4, 0xe3, 0xf9, 0x16, 0xc1, 0x01];
    let mut s = state();
    s.sse.as_mut().unwrap().xmm[0][8..16].copy_from_slice(&0x8877_6655_4433_2211u64.to_le_bytes());
    step(&pextrq, &mut s, &mut Ram::new(&pextrq));
    assert_eq!(s.gpr[Register::Rcx as usize], 0x8877_6655_4433_2211);
}

#[test]
fn insertps_memory_ignores_source_selector_and_applies_zero_mask() {
    let mut code = [0xc4, 0xe3, 0x71, 0x21, 0x05, 0, 0, 0, 0, 0x91]; // [rip+disp32] m32
    let disp = (DATA as i64 - (CODE as i64 + code.len() as i64)) as i32;
    code[5..9].copy_from_slice(&disp.to_le_bytes());
    let mut mem = Ram::new(&code);
    mem.bytes[DATA as usize..DATA as usize + 4].copy_from_slice(&0x1234_5678u32.to_le_bytes());
    let mut s = state();
    s.sse.as_mut().unwrap().xmm[1] = [0x77; 16];
    step(&code, &mut s, &mut mem);
    assert_eq!(&s.sse.as_ref().unwrap().xmm[0][..4], &[0; 4]);
    assert_eq!(
        &s.sse.as_ref().unwrap().xmm[0][4..8],
        &0x1234_5678u32.to_le_bytes()
    );
    assert_eq!(&s.sse.as_ref().unwrap().xmm[0][8..], &[0x77; 8]);
    assert_eq!(mem.reads, vec![(DATA, 4)]);
}

#[test]
fn insertps_register_and_extractps_zero_extend_and_clear_upper() {
    let insert = [0xc4, 0xe3, 0x71, 0x21, 0xc2, 0xd1];
    let mut s = state();
    s.sse.as_mut().unwrap().xmm[1] = [0x11; 16];
    s.sse.as_mut().unwrap().xmm[2][12..16].copy_from_slice(&0xcafe_babeu32.to_le_bytes());
    step(&insert, &mut s, &mut Ram::new(&insert));
    assert_eq!(
        &s.sse.as_ref().unwrap().xmm[0][4..8],
        &0xcafe_babeu32.to_le_bytes()
    );
    assert_eq!(s.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
    let extract = [0xc4, 0xe3, 0x79, 0x17, 0xc1, 0x02];
    let mut s = state();
    s.sse.as_mut().unwrap().xmm[0][8..12].copy_from_slice(&0xdead_beefu32.to_le_bytes());
    s.gpr[Register::Rcx as usize] = u64::MAX;
    step(&extract, &mut s, &mut Ram::new(&extract));
    assert_eq!(s.gpr[Register::Rcx as usize], 0xdead_beef);
}

#[test]
fn extract_memory_widths_and_vex_reserved_gates() {
    let code = [0xc4, 0xe3, 0x79, 0x14, 0x05, 0xf6, 0xff, 0x00, 0x00, 0x02];
    let mut m = Ram::new(&code);
    let mut s = state();
    s.sse.as_mut().unwrap().xmm[0][2] = 0x66;
    step(&code, &mut s, &mut m);
    assert_eq!(m.writes, vec![(DATA, 1)]);
    for bytes in [
        &[0xc4, 0xe3, 0x75, 0x14, 0xc1, 0x00][..],
        &[0xc4, 0xe3, 0x78, 0x15, 0xc1, 0x00][..],
        &[0xc4, 0xe3, 0x7d, 0x15, 0xc1, 0x00],
    ] {
        assert!(long_decode::decode(&mut Ram::new(bytes), CODE, AccessContext::default()).is_err());
    }
    assert!(matches!(
        decode(&[0xc4, 0xe3, 0x71, 0x20, 0xc1, 0x00]),
        Operation::VexInsertElement {
            element_bytes: 1,
            ..
        }
    ));
    assert!(matches!(
        decode(&[0xc4, 0xe3, 0x79, 0x14, 0xc1, 0x00]),
        Operation::VexExtractElement {
            element_bytes: 1,
            ..
        }
    ));
    assert!(matches!(
        decode(&[0xc5, 0xf1, 0xc4, 0xc1, 0x00]),
        Operation::VexInsertElement {
            element_bytes: 2,
            ..
        }
    ));
    assert!(matches!(
        decode(&[0xc5, 0xf9, 0xc5, 0xc1, 0x00]),
        Operation::VexExtractElement {
            element_bytes: 2,
            ..
        }
    ));
    assert!(matches!(
        decode(&[0xc4, 0xe3, 0xf9, 0x17, 0xc1, 0x00]),
        Operation::VexExtractps { .. }
    ));
}

#[test]
fn memory_faults_leave_vector_gpr_flags_and_rip_uncommitted() {
    let insert = [0xc4, 0xe3, 0x71, 0x20, 0x00, 0x03];
    let mut s = state();
    s.gpr[Register::Rax as usize] = DATA;
    s.sse.as_mut().unwrap().xmm[0] = [0x44; 16];
    s.sse.as_mut().unwrap().ymm_hi[0] = [0x55; 16];
    let before = s.clone();
    let mut m = Ram::new(&insert);
    m.fault_at = Some(DATA);
    let out = execute::step(&mut s, &mut m, AccessContext::default()).unwrap();
    assert!(matches!(out, StepOutcome::Fault(_)));
    assert_eq!(s, before);
    assert_eq!(m.reads, vec![(DATA, 1)]);
    let extract = [0xc4, 0xe3, 0x79, 0x15, 0x00, 0x03];
    let mut s = state();
    s.gpr[Register::Rax as usize] = DATA;
    s.sse.as_mut().unwrap().xmm[0][6..8].copy_from_slice(&0xbeefu16.to_le_bytes());
    let before = s.clone();
    let mut m = Ram::new(&extract);
    m.fault_at = Some(DATA);
    let out = execute::step(&mut s, &mut m, AccessContext::default()).unwrap();
    assert!(matches!(out, StepOutcome::Fault(_)));
    assert_eq!(s, before);
    assert_eq!(m.writes, vec![(DATA, 2)]);
}

#[test]
fn xcr0_gate_precedes_element_memory_access() {
    let code = [0xc4, 0xe3, 0x71, 0x20, 0x00, 0x03];
    let mut s = state();
    s.xcr0 = Some(1);
    s.gpr[Register::Rax as usize] = u64::MAX;
    s.sse.as_mut().unwrap().xmm[0] = [0x44; 16];
    s.sse.as_mut().unwrap().ymm_hi[0] = [0x55; 16];
    let before = s.clone();
    let mut m = Ram::new(&code);
    let out = execute::step(&mut s, &mut m, AccessContext::default()).unwrap();
    assert!(
        matches!(out,StepOutcome::Fault(ref f) if f.vector==6),
        "{out:?}"
    );
    assert_eq!(s, before);
    assert!(m.reads.is_empty());
    assert!(m.writes.is_empty());
}

#[test]
fn cpuid_profile_admits_vpinsrb_and_commits_one_instruction() {
    use od_isa::cpuid::CpuidProfile;
    use od_isa::execute::{RunConfig, RunExit};
    let code = [0xc4, 0xe3, 0x71, 0x20, 0x00, 0x03];
    let mut s = state();
    s.activity = Some(od_isa::CpuActivity::Running);
    s.sti_shadow = Some(od_isa::StiShadow::Clear);
    s.cr4 = Some((1 << 5) | (1 << 9) | (1 << 18));
    s.xcr0 = Some(0b110);
    s.gpr[Register::Rax as usize] = DATA;
    s.sse.as_mut().unwrap().xmm[1] = [0x20; 16];
    let mut memory = Ram::new(&code);
    memory.bytes[DATA as usize] = 0x7a;
    let result = execute::run_with_cpuid_profile(
        &mut s,
        &mut memory,
        RunConfig {
            instruction_budget: 1,
            stop_rip: None,
            context: AccessContext::default(),
        },
        &CpuidProfile::OdX8664V2Windows,
        || false,
    );
    assert!(
        matches!(result.exit, RunExit::InstructionBudgetExhausted),
        "{result:?}"
    );
    assert_eq!(result.instructions_executed, 1);
    assert_eq!(s.sse.as_ref().unwrap().xmm[0][3], 0x7a);
    assert_eq!(memory.reads, vec![(DATA, 1)]);
}
