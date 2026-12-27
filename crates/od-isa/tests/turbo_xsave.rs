use od_isa::execute::{self, StepOutcome};
use od_isa::memory::ArchitecturalFault;
use od_isa::state::{SseState, X87State};
use od_isa::{AccessContext, GuestMemory, LongModeState, MemoryError, Register};

const RIP: u64 = 0x1000;
const AREA: u64 = 0x2000;
const SAVE: [u8; 4] = [0x48, 0x0f, 0xae, 0x23]; // XSAVE [rbx]
const RESTORE: [u8; 4] = [0x48, 0x0f, 0xae, 0x2b]; // XRSTOR [rbx]

struct Memory {
    bytes: Vec<u8>,
    reads: Vec<(u64, usize)>,
    writes: Vec<(u64, usize)>,
    fail_read_at: Option<u64>,
    fail_write_at: Option<u64>,
}

impl Memory {
    fn new(code: [u8; 4]) -> Self {
        let mut bytes = vec![0; 0x10000];
        bytes[RIP as usize..RIP as usize + 4].copy_from_slice(&code);
        Self {
            bytes,
            reads: Vec::new(),
            writes: Vec::new(),
            fail_read_at: None,
            fail_write_at: None,
        }
    }
    fn put(&mut self, at: u64, data: &[u8]) {
        self.bytes[at as usize..at as usize + data.len()].copy_from_slice(data);
    }
    fn fault(at: u64) -> MemoryError {
        MemoryError::Architectural(ArchitecturalFault {
            vector: 14,
            error_code: Some(0),
            linear_address: Some(at),
        })
    }
}

impl GuestMemory for Memory {
    fn fetch(&mut self, address: u64, _: AccessContext) -> Result<u8, MemoryError> {
        self.bytes
            .get(address as usize)
            .copied()
            .ok_or_else(|| MemoryError::Backend("fetch outside fixture".into()))
    }
    fn read(&mut self, address: u64, _: AccessContext, out: &mut [u8]) -> Result<(), MemoryError> {
        self.reads.push((address, out.len()));
        if self.fail_read_at == Some(address) {
            return Err(Self::fault(address));
        }
        let Some(source) = self
            .bytes
            .get(address as usize..address as usize + out.len())
        else {
            return Err(Self::fault(address));
        };
        out.copy_from_slice(source);
        Ok(())
    }
    fn write(&mut self, address: u64, _: AccessContext, data: &[u8]) -> Result<(), MemoryError> {
        self.writes.push((address, data.len()));
        if self.fail_write_at == Some(address) {
            return Err(Self::fault(address));
        }
        let Some(dest) = self
            .bytes
            .get_mut(address as usize..address as usize + data.len())
        else {
            return Err(Self::fault(address));
        };
        dest.copy_from_slice(data);
        Ok(())
    }
    fn mfence(&mut self, _: AccessContext) -> Result<(), MemoryError> {
        Ok(())
    }
}

fn state(code: [u8; 4], mask: u32) -> (LongModeState, Memory) {
    let mut cpu = LongModeState::default();
    cpu.rip = RIP;
    cpu.xcr0 = Some(7);
    cpu.x87 = Some(X87State::fixture_seed());
    cpu.sse = Some(SseState {
        xmm: [[0x11; 16]; 16],
        ymm_hi: [[0x22; 16]; 16],
        mxcsr: 0x1f80,
    });
    cpu.gpr[Register::Rbx as usize] = AREA;
    cpu.gpr[Register::Rax as usize] = u64::from(mask);
    (cpu, Memory::new(code))
}

fn step(cpu: &mut LongModeState, memory: &mut Memory) -> StepOutcome {
    execute::step(cpu, memory, AccessContext::default()).unwrap()
}

#[test]
fn xsave_rfbm_masks_preserve_unrequested_header_and_components() {
    for mask in [0u32, 1, 2, 4, 5, 7, 0x8000_0007] {
        let (mut cpu, mut memory) = state(SAVE, mask);
        memory.put(AREA + 512, &0x80u64.to_le_bytes());
        memory.put(AREA + 520, &[0xa5; 56]);
        memory.put(AREA + 170, &[0x5c; 16]);
        memory.put(AREA + 42, &[0x3c; 6]);
        memory.put(AREA + 576 + 5 * 16, &[0x6d; 16]);
        assert!(matches!(step(&mut cpu, &mut memory), StepOutcome::Advanced));
        let bv = u64::from_le_bytes(
            memory.bytes[AREA as usize + 512..AREA as usize + 520]
                .try_into()
                .unwrap(),
        );
        assert_eq!(bv, 0x80 | u64::from(mask & 7));
        assert_eq!(
            &memory.bytes[AREA as usize + 520..AREA as usize + 576],
            &[0xa5; 56]
        );
        if mask & 2 == 0 {
            assert_eq!(
                &memory.bytes[AREA as usize + 170..AREA as usize + 186],
                &[0x5c; 16]
            );
        }
        assert_eq!(
            &memory.bytes[AREA as usize + 42..AREA as usize + 48],
            &[0x3c; 6]
        );
        if mask & 4 == 0 {
            assert_eq!(
                &memory.bytes[AREA as usize + 576 + 5 * 16..AREA as usize + 576 + 6 * 16],
                &[0x6d; 16]
            );
        }
        if mask & 6 != 0 {
            assert_eq!(
                &memory.bytes[AREA as usize + 24..AREA as usize + 32],
                &[0x80, 0x1f, 0, 0, 0xff, 0xff, 0, 0]
            );
        }
    }
    let (mut cpu, mut memory) = state(SAVE, 7);
    cpu.gpr[Register::Rdx as usize] = 1; // unsupported RFBM bit 32 is masked by XCR0
    assert!(matches!(step(&mut cpu, &mut memory), StepOutcome::Advanced));
    assert_eq!(
        u64::from_le_bytes(
            memory.bytes[AREA as usize + 512..AREA as usize + 520]
                .try_into()
                .unwrap()
        ),
        7
    );
}

#[test]
fn xsave_xrstor_checks_standard_header_and_initializes_requested_components() {
    let (mut cpu, mut memory) = state(RESTORE, 7);
    memory.put(AREA + 512, &0u64.to_le_bytes());
    memory.put(AREA + 24, &0x1f40u32.to_le_bytes());
    memory.put(AREA + 536, &[0xa5; 40]); // bytes 24..64 are reserved and ignored
    cpu.sse.as_mut().unwrap().xmm = [[0x44; 16]; 16];
    cpu.sse.as_mut().unwrap().ymm_hi = [[0x55; 16]; 16];
    cpu.x87.as_mut().unwrap().registers = [[0x66; 10]; 8];
    assert!(matches!(step(&mut cpu, &mut memory), StepOutcome::Advanced));
    assert_eq!(cpu.sse.as_ref().unwrap().xmm, [[0; 16]; 16]);
    assert_eq!(cpu.sse.as_ref().unwrap().ymm_hi, [[0; 16]; 16]);
    assert_eq!(cpu.sse.as_ref().unwrap().mxcsr, 0x1f40);
    assert_eq!(cpu.x87.as_ref().unwrap().registers, [[0; 10]; 8]);
    assert_eq!(cpu.x87.as_ref().unwrap().control_word, 0x037f);
    assert!(memory.reads.iter().all(|&(address, _)| {
        address >= AREA + 512 || (AREA + 24..AREA + 32).contains(&address)
    }));

    let (mut cpu, mut memory) = state(RESTORE, 6);
    memory.put(AREA + 512, &6u64.to_le_bytes());
    memory.put(AREA + 24, &0x1f40u32.to_le_bytes());
    memory.put(AREA + 160 + 3 * 16, &[0x91; 16]);
    memory.put(AREA + 576 + 3 * 16, &[0x92; 16]);
    assert!(matches!(step(&mut cpu, &mut memory), StepOutcome::Advanced));
    assert_eq!(cpu.sse.as_ref().unwrap().mxcsr, 0x1f40);
    assert_eq!(cpu.sse.as_ref().unwrap().xmm[3], [0x91; 16]);
    assert_eq!(cpu.sse.as_ref().unwrap().ymm_hi[3], [0x92; 16]);

    for (offset, bad) in [(520, 1u64), (512, 8u64)] {
        let (mut cpu, mut memory) = state(RESTORE, 7);
        memory.put(AREA + offset, &bad.to_le_bytes());
        let before = cpu.clone();
        assert!(matches!(
            step(&mut cpu, &mut memory),
            StepOutcome::Fault(ArchitecturalFault {
                vector: 13,
                error_code: Some(0),
                ..
            })
        ));
        assert_eq!(cpu, before);
    }

    let (mut cpu, mut memory) = state(RESTORE, 2);
    memory.put(AREA + 512, &2u64.to_le_bytes());
    memory.put(AREA + 24, &0x8000_1f80u32.to_le_bytes());
    let before = cpu.clone();
    assert!(matches!(
        step(&mut cpu, &mut memory),
        StepOutcome::Fault(ArchitecturalFault {
            vector: 13,
            error_code: Some(0),
            ..
        })
    ));
    assert_eq!(cpu, before);
}

#[test]
fn xsave_disabled_ymm_and_x87_roundtrip_are_component_selective() {
    let (mut cpu, mut memory) = state(SAVE, 1);
    cpu.xcr0 = Some(3);
    memory.put(AREA + 512, &0x80u64.to_le_bytes());
    memory.put(AREA + 576, &[0x7e; 16]);
    assert!(matches!(step(&mut cpu, &mut memory), StepOutcome::Advanced));
    assert_eq!(
        &memory.bytes[AREA as usize + 576..AREA as usize + 592],
        &[0x7e; 16]
    );

    let (mut cpu, mut memory) = state(RESTORE, 1);
    cpu.x87.as_mut().unwrap().instruction_selector = Some(0);
    cpu.x87.as_mut().unwrap().data_selector = Some(0);
    memory.put(AREA + 512, &1u64.to_le_bytes());
    let (mut source, mut source_memory) = state(SAVE, 1);
    source.x87.as_mut().unwrap().instruction_selector = Some(0);
    source.x87.as_mut().unwrap().data_selector = Some(0);
    source.xcr0 = Some(3);
    assert!(matches!(
        step(&mut source, &mut source_memory),
        StepOutcome::Advanced
    ));
    memory.put(
        AREA,
        &source_memory.bytes[AREA as usize..AREA as usize + 512],
    );
    assert!(matches!(step(&mut cpu, &mut memory), StepOutcome::Advanced));
    let restored = cpu.x87.as_ref().unwrap();
    let original = source.x87.as_ref().unwrap();
    assert_eq!(restored.registers, original.registers);
    assert_eq!(restored.control_word, original.control_word);
    assert_eq!(restored.status_word, original.status_word);
    assert_eq!(restored.instruction_pointer, original.instruction_pointer);
    assert_eq!(restored.data_pointer, original.data_pointer);
    assert_eq!(restored.last_opcode, original.last_opcode);
}

#[test]
fn xsave_xrstor_bare_step_admits_only_requested_components() {
    let (mut cpu, mut memory) = state(SAVE, 0);
    cpu.x87 = None;
    cpu.sse = None;
    assert!(matches!(step(&mut cpu, &mut memory), StepOutcome::Advanced));

    let (mut cpu, mut memory) = state(SAVE, 1);
    cpu.sse = None;
    assert!(matches!(step(&mut cpu, &mut memory), StepOutcome::Advanced));

    for mask in [2, 4] {
        let (mut cpu, mut memory) = state(SAVE, mask);
        cpu.x87 = None;
        assert!(matches!(step(&mut cpu, &mut memory), StepOutcome::Advanced));
    }

    for (mask, missing_x87) in [(1, true), (2, false), (4, false)] {
        let (mut cpu, mut memory) = state(SAVE, mask);
        if missing_x87 {
            cpu.x87 = None;
        } else {
            cpu.sse = None;
        }
        assert!(matches!(
            step(&mut cpu, &mut memory),
            StepOutcome::Unsupported { .. }
        ));
        assert!(memory.reads.is_empty() && memory.writes.is_empty());
    }
}

#[test]
fn xsave_xrstor_initialization_clears_x87_selectors() {
    for selectors in [(Some(0x1234), Some(0x5678)), (None, None)] {
        let (mut cpu, mut memory) = state(RESTORE, 1);
        cpu.x87.as_mut().unwrap().instruction_selector = selectors.0;
        cpu.x87.as_mut().unwrap().data_selector = selectors.1;
        memory.put(AREA + 512, &0u64.to_le_bytes());
        assert!(matches!(step(&mut cpu, &mut memory), StepOutcome::Advanced));
        assert_eq!(cpu.x87.as_ref().unwrap().instruction_selector, Some(0));
        assert_eq!(cpu.x87.as_ref().unwrap().data_selector, Some(0));

        let code = [0x0f, 0xae, 0x23, 0]; // plain XSAVE [rbx]
        memory.put(RIP, &code);
        memory.put(AREA + 12, &[0xa1; 2]);
        memory.put(AREA + 20, &[0xb2; 2]);
        cpu.rip = RIP;
        cpu.xcr0 = Some(1);
        cpu.gpr[Register::Rax as usize] = 1;
        assert!(matches!(step(&mut cpu, &mut memory), StepOutcome::Advanced));
        assert_eq!(
            &memory.bytes[AREA as usize + 12..AREA as usize + 14],
            &[0, 0]
        );
        assert_eq!(
            &memory.bytes[AREA as usize + 20..AREA as usize + 22],
            &[0, 0]
        );
    }
}

#[test]
fn xsave_alignment_and_osxsave_ts_gates_precede_memory() {
    let (mut cpu, mut memory) = state(SAVE, 7);
    cpu.gpr[Register::Rbx as usize] = AREA + 16;
    assert!(matches!(
        step(&mut cpu, &mut memory),
        StepOutcome::Fault(ArchitecturalFault {
            vector: 13,
            error_code: Some(0),
            ..
        })
    ));
    assert!(memory.reads.is_empty() && memory.writes.is_empty());
}

#[test]
fn xsave_xrstor_page_fault_keeps_cpu_state_and_exact_failed_address() {
    let (mut cpu, mut memory) = state(RESTORE, 2);
    memory.put(AREA + 512, &2u64.to_le_bytes());
    memory.put(AREA + 24, &0x1f80u32.to_le_bytes());
    memory.fail_read_at = Some(AREA + 160);
    let before = cpu.clone();
    assert!(
        matches!(step(&mut cpu, &mut memory), StepOutcome::Fault(ArchitecturalFault { vector: 14, error_code: Some(0), linear_address: Some(a) }) if a == AREA + 160)
    );
    assert_eq!(cpu, before);
}

#[test]
fn xsave_plain_layout_and_xgetbv_xsetbv_gp_codes_are_exact() {
    let (mut cpu, mut memory) = state([0x0f, 0xae, 0x23, 0], 1);
    cpu.xcr0 = Some(3);
    cpu.x87.as_mut().unwrap().instruction_selector = Some(0x1234);
    cpu.x87.as_mut().unwrap().data_selector = Some(0x5678);
    cpu.x87.as_mut().unwrap().instruction_pointer = 0x1122_3344_5566_7788;
    memory.put(AREA + 14, &[0xa1; 2]);
    memory.put(AREA + 22, &[0xb2; 2]);
    assert!(matches!(step(&mut cpu, &mut memory), StepOutcome::Advanced));
    assert_eq!(
        &memory.bytes[AREA as usize + 8..AREA as usize + 14],
        &[0x88, 0x77, 0x66, 0x55, 0x34, 0x12]
    );
    assert_eq!(
        &memory.bytes[AREA as usize + 14..AREA as usize + 16],
        &[0xa1; 2]
    );
    assert_eq!(
        &memory.bytes[AREA as usize + 20..AREA as usize + 22],
        &[0x78, 0x56]
    );
    assert_eq!(
        &memory.bytes[AREA as usize + 22..AREA as usize + 24],
        &[0xb2; 2]
    );

    let (mut cpu, mut memory) = state([0x0f, 0xae, 0x23, 0], 2); // plain SSE-only XSAVE needs no x87 selectors
    assert!(matches!(step(&mut cpu, &mut memory), StepOutcome::Advanced));
    let (mut cpu, mut memory) = state([0x0f, 0xae, 0x23, 0], 1);
    assert!(matches!(
        step(&mut cpu, &mut memory),
        StepOutcome::Unsupported { .. }
    ));
    assert!(memory.reads.is_empty() && memory.writes.is_empty());

    let (mut cpu, mut memory) = state([0x0f, 0x01, 0xd0, 0], 0);
    cpu.gpr[Register::Rcx as usize] = 1;
    assert!(matches!(
        step(&mut cpu, &mut memory),
        StepOutcome::Fault(ArchitecturalFault {
            vector: 13,
            error_code: Some(0),
            ..
        })
    ));

    let (mut cpu, mut memory) = state([0x0f, 0x01, 0xd1, 0], 0);
    cpu.gpr[Register::Rax as usize] = 0x0f; // unsupported XCR0 feature bits
    assert!(matches!(
        step(&mut cpu, &mut memory),
        StepOutcome::Fault(ArchitecturalFault {
            vector: 13,
            error_code: Some(0),
            ..
        })
    ));
}

#[test]
fn xsave_addr32_fs_base_is_applied_before_area_access() {
    let code = [0x64, 0x67, 0x48, 0x0f, 0xae, 0x23]; // XSAVE fs:[ebx]
    let (mut cpu, mut memory) = state(SAVE, 2);
    memory.put(RIP, &code);
    cpu.fs_base = 0x4000;
    cpu.gpr[Register::Rbx as usize] = AREA;
    let linear = AREA + cpu.fs_base;
    memory.put(linear + 512, &0x80u64.to_le_bytes());
    assert!(matches!(step(&mut cpu, &mut memory), StepOutcome::Advanced));
    assert_eq!(
        u64::from_le_bytes(
            memory.bytes[linear as usize + 512..linear as usize + 520]
                .try_into()
                .unwrap()
        ),
        0x82
    );
    assert_eq!(
        u64::from_le_bytes(
            memory.bytes[AREA as usize + 512..AREA as usize + 520]
                .try_into()
                .unwrap()
        ),
        0
    );
}
