//! S2-56 MOVBE: Long64 m16/m32/m64 transfers in both directions.

use od_isa::execute::{self, StepOutcome};
use od_isa::{
    AccessContext, AccessKind, ArchitecturalFault, GuestMemory, LongModeState, MemoryError,
    PrivilegeLevel, Register,
};

const CODE: u64 = 0x100;
const DATA: u64 = 0x1000;
const FLAGS: u64 = 0x8d5;

struct Ram {
    bytes: Vec<u8>,
    fail_read: bool,
    fail_write: bool,
    fault_read: bool,
    fault_write: bool,
    reads: Vec<(u64, usize)>,
    writes: Vec<(u64, usize)>,
}

impl Ram {
    fn new(code: &[u8]) -> Self {
        let mut bytes = vec![0; 0x10000];
        bytes[CODE as usize..CODE as usize + code.len()].copy_from_slice(code);
        Self {
            bytes,
            fail_read: false,
            fail_write: false,
            fault_read: false,
            fault_write: false,
            reads: Vec::new(),
            writes: Vec::new(),
        }
    }
}

impl GuestMemory for Ram {
    fn fetch(&mut self, address: u64, _: AccessContext) -> Result<u8, MemoryError> {
        self.bytes
            .get(address as usize)
            .copied()
            .ok_or(MemoryError::Unmapped {
                address,
                access: AccessKind::Fetch,
            })
    }

    fn read(&mut self, address: u64, _: AccessContext, out: &mut [u8]) -> Result<(), MemoryError> {
        self.reads.push((address, out.len()));
        if self.fault_read {
            return Err(MemoryError::Architectural(ArchitecturalFault {
                vector: 14,
                error_code: Some(0),
                linear_address: Some(address),
            }));
        }
        if self.fail_read {
            return Err(MemoryError::Unmapped {
                address,
                access: AccessKind::Read,
            });
        }
        let start = address as usize;
        let end = start
            .checked_add(out.len())
            .filter(|end| *end <= self.bytes.len())
            .ok_or(MemoryError::Unmapped {
                address,
                access: AccessKind::Read,
            })?;
        out.copy_from_slice(&self.bytes[start..end]);
        Ok(())
    }

    fn write(&mut self, address: u64, _: AccessContext, data: &[u8]) -> Result<(), MemoryError> {
        self.writes.push((address, data.len()));
        if self.fault_write {
            return Err(MemoryError::Architectural(ArchitecturalFault {
                vector: 14,
                error_code: Some(2),
                linear_address: Some(address),
            }));
        }
        if self.fail_write {
            return Err(MemoryError::Unmapped {
                address,
                access: AccessKind::Write,
            });
        }
        let start = address as usize;
        let end = start
            .checked_add(data.len())
            .filter(|end| *end <= self.bytes.len())
            .ok_or(MemoryError::Unmapped {
                address,
                access: AccessKind::Write,
            })?;
        self.bytes[start..end].copy_from_slice(data);
        Ok(())
    }

    fn mfence(&mut self, _: AccessContext) -> Result<(), MemoryError> {
        Ok(())
    }
}

fn context(privilege: PrivilegeLevel) -> AccessContext {
    AccessContext {
        privilege,
        ..AccessContext::default()
    }
}

fn cpu() -> LongModeState {
    let mut state = LongModeState {
        rip: CODE,
        rflags: FLAGS,
        ..LongModeState::default()
    };
    state.gpr[Register::Rax as usize] = DATA;
    state.gpr[Register::Rcx as usize] = 0x1122_3344_5566_7788;
    state.gpr[Register::R8 as usize] = DATA;
    state.gpr[Register::R9 as usize] = 0x8877_6655_4433_2211;
    state
}

fn run(
    code: &[u8],
    state: &mut LongModeState,
    ram: &mut Ram,
    privilege: PrivilegeLevel,
) -> StepOutcome {
    ram.bytes[CODE as usize..CODE as usize + code.len()].copy_from_slice(code);
    execute::step(state, ram, context(privilege)).expect("MOVBE step")
}

#[test]
fn both_directions_reverse_exact_m16_m32_and_m64_for_cpl0_and_cpl3() {
    let cases: &[(&[u8], usize, u64)] = &[
        (&[0x66, 0x0f, 0x38, 0xf0, 0x08], 2, 0x0807),
        (&[0x0f, 0x38, 0xf0, 0x08], 4, 0x0807_0605),
        (&[0x48, 0x0f, 0x38, 0xf0, 0x08], 8, 0x0807_0605_0403_0201),
    ];
    for privilege in [PrivilegeLevel::Ring0, PrivilegeLevel::Ring3] {
        for (load, size, expected) in cases {
            let mut ram = Ram::new(load);
            ram.bytes[DATA as usize..DATA as usize + size]
                .copy_from_slice(&0x0102_0304_0506_0708u64.to_le_bytes()[..*size]);
            let mut state = cpu();
            let flags = state.rflags;
            assert_eq!(
                run(load, &mut state, &mut ram, privilege),
                StepOutcome::Advanced
            );
            let preserved = if *size == 2 { 0x1122_3344_5566_0000 } else { 0 };
            assert_eq!(state.gpr[Register::Rcx as usize], preserved | expected);
            assert_eq!(state.rflags, flags);
            assert_eq!(ram.reads, vec![(DATA, *size)]);
            let mut state = cpu();
            state.gpr[Register::Rcx as usize] = 0x1122_3344_5566_7788;
            let flags = state.rflags;
            let store = match *size {
                2 => &[0x66, 0x0f, 0x38, 0xf1, 0x08][..],
                4 => &[0x0f, 0x38, 0xf1, 0x08][..],
                _ => &[0x48, 0x0f, 0x38, 0xf1, 0x08][..],
            };
            let mut ram = Ram::new(store);
            assert_eq!(
                run(store, &mut state, &mut ram, privilege),
                StepOutcome::Advanced
            );
            assert_eq!(state.rflags, flags);
            let stored: u64 = match *size {
                2 => 0x8877,
                4 => 0x8877_6655,
                _ => 0x8877_6655_4433_2211,
            };
            assert_eq!(
                &ram.bytes[DATA as usize..DATA as usize + *size],
                &stored.to_le_bytes()[..*size]
            );
            assert_eq!(ram.writes, vec![(DATA, *size)]);
        }
    }
}

#[test]
fn rex_r_b_and_fs_gs_segment_bases_are_used_for_loads_and_stores() {
    let rex_b = [0x4d, 0x0f, 0x38, 0xf0, 0x08]; // R9 <- bswap([R8])
    let mut state = cpu();
    state.gpr[Register::Rax as usize] = 0;
    state.gpr[Register::R8 as usize] = DATA;
    let mut ram = Ram::new(&rex_b);
    ram.bytes[DATA as usize..DATA as usize + 8]
        .copy_from_slice(&0x0102_0304_0506_0708u64.to_le_bytes());
    assert_eq!(
        run(&rex_b, &mut state, &mut ram, PrivilegeLevel::Ring0),
        StepOutcome::Advanced
    );
    assert_eq!(state.gpr[Register::R9 as usize], 0x0807_0605_0403_0201);
    assert_eq!(ram.reads, vec![(DATA, 8)]);

    let fs_load = [0x64, 0x48, 0x0f, 0x38, 0xf0, 0x08];
    let mut state = cpu();
    state.gpr[Register::Rax as usize] = 0;
    state.fs_base = 0x5000;
    let mut ram = Ram::new(&fs_load);
    ram.bytes[0x5000..0x5008].copy_from_slice(&0x0102_0304_0506_0708u64.to_le_bytes());
    assert_eq!(
        run(&fs_load, &mut state, &mut ram, PrivilegeLevel::Ring0),
        StepOutcome::Advanced
    );
    assert_eq!(state.gpr[Register::Rcx as usize], 0x0807_0605_0403_0201);
    assert_eq!(ram.reads, vec![(0x5000, 8)]);

    let gs_store = [0x65, 0x48, 0x0f, 0x38, 0xf1, 0x08];
    let mut state = cpu();
    state.gpr[Register::Rax as usize] = 0;
    state.gs_base = 0x6000;
    let mut ram = Ram::new(&gs_store);
    assert_eq!(
        run(&gs_store, &mut state, &mut ram, PrivilegeLevel::Ring0),
        StepOutcome::Advanced
    );
    assert_eq!(ram.writes, vec![(0x6000, 8)]);
    assert_eq!(
        &ram.bytes[0x6000..0x6008],
        &0x8877_6655_4433_2211u64.to_le_bytes()
    );
}

#[test]
fn address_size_rip_relative_and_rex_w_precedence_select_the_right_transfer() {
    let addr32 = [0x67, 0x48, 0x0f, 0x38, 0xf0, 0x08];
    let mut state = cpu();
    state.gpr[Register::Rax as usize] = 0x1_0000_1000;
    let mut ram = Ram::new(&addr32);
    ram.bytes[DATA as usize..DATA as usize + 8]
        .copy_from_slice(&0x0102_0304_0506_0708u64.to_le_bytes());
    assert_eq!(
        run(&addr32, &mut state, &mut ram, PrivilegeLevel::Ring0),
        StepOutcome::Advanced
    );
    assert_eq!(
        ram.reads,
        vec![(DATA, 8)],
        "67 truncates the effective address to 32 bits"
    );
    assert_eq!(state.gpr[Register::Rcx as usize], 0x0807_0605_0403_0201);

    let rex_w_wins = [0x66, 0x48, 0x0f, 0x38, 0xf0, 0x08];
    let mut state = cpu();
    let mut ram = Ram::new(&rex_w_wins);
    ram.bytes[DATA as usize..DATA as usize + 8]
        .copy_from_slice(&0x0102_0304_0506_0708u64.to_le_bytes());
    assert_eq!(
        run(&rex_w_wins, &mut state, &mut ram, PrivilegeLevel::Ring0),
        StepOutcome::Advanced
    );
    assert_eq!(ram.reads, vec![(DATA, 8)], "REX.W takes precedence over 66");
    assert_eq!(state.gpr[Register::Rcx as usize], 0x0807_0605_0403_0201);

    let next_rip = CODE + 9;
    let displacement = (DATA as i64 - next_rip as i64) as i32;
    let mut rip_relative = vec![0x48, 0x0f, 0x38, 0xf0, 0x0d];
    rip_relative.extend_from_slice(&displacement.to_le_bytes());
    let mut state = cpu();
    let mut ram = Ram::new(&rip_relative);
    ram.bytes[DATA as usize..DATA as usize + 8]
        .copy_from_slice(&0x0102_0304_0506_0708u64.to_le_bytes());
    assert_eq!(
        run(&rip_relative, &mut state, &mut ram, PrivilegeLevel::Ring0),
        StepOutcome::Advanced
    );
    assert_eq!(
        ram.reads,
        vec![(DATA, 8)],
        "RIP-relative base uses next RIP"
    );
    assert_eq!(state.gpr[Register::Rcx as usize], 0x0807_0605_0403_0201);
}

#[test]
fn alignment_canonicality_and_store_faults_report_architectural_exceptions() {
    let unaligned = [0x48, 0x0f, 0x38, 0xf0, 0x48, 0x01];
    let mut state = cpu();
    state.rflags |= 1 << 18; // RFLAGS.AC; the direct step has no CR0 snapshot.
    let before = state.clone();
    let mut ram = Ram::new(&unaligned);
    let ac = execute::step(&mut state, &mut ram, context(PrivilegeLevel::Ring3));
    assert!(
        matches!(&ac, Ok(StepOutcome::Fault(fault)) if fault.vector == 17),
        "{ac:?}"
    );
    assert_eq!(state, before);
    assert!(ram.reads.is_empty());

    let load = [0x48, 0x0f, 0x38, 0xf0, 0x08];
    let mut state = cpu();
    state.gpr[Register::Rax as usize] = 0x0000_8000_0000_0000;
    let before = state.clone();
    let mut ram = Ram::new(&load);
    assert!(matches!(
        execute::step(&mut state, &mut ram, context(PrivilegeLevel::Ring0)),
        Ok(StepOutcome::Fault(fault)) if fault.vector == 13
    ));
    assert_eq!(state, before);
    assert!(ram.reads.is_empty());

    let stack_load = [0x48, 0x0f, 0x38, 0xf0, 0x14, 0x24];
    let mut state = cpu();
    state.gpr[Register::Rsp as usize] = 0x0000_8000_0000_0000;
    let before = state.clone();
    let mut ram = Ram::new(&stack_load);
    assert!(matches!(
        execute::step(&mut state, &mut ram, context(PrivilegeLevel::Ring0)),
        Ok(StepOutcome::Fault(fault)) if fault.vector == 12
    ));
    assert_eq!(state, before);
    assert!(ram.reads.is_empty());

    let store = [0x48, 0x0f, 0x38, 0xf1, 0x08];
    let mut state = cpu();
    let before = state.clone();
    let mut ram = Ram::new(&store);
    ram.fault_write = true;
    assert!(matches!(
        execute::step(&mut state, &mut ram, context(PrivilegeLevel::Ring0)),
        Ok(StepOutcome::Fault(fault)) if fault.vector == 14 && fault.error_code == Some(2)
    ));
    assert_eq!(state, before);
    assert_eq!(ram.writes, vec![(DATA, 8)]);
}

#[test]
fn memory_faults_leave_registers_flags_and_rip_uncommitted() {
    let load = [0x48, 0x0f, 0x38, 0xf0, 0x08];
    let mut state = cpu();
    let before = state.clone();
    let mut ram = Ram::new(&load);
    ram.fault_read = true;
    assert!(
        matches!(execute::step(&mut state, &mut ram, context(PrivilegeLevel::Ring0)), Ok(StepOutcome::Fault(fault)) if fault.vector == 14)
    );
    assert_eq!(state, before);

    let store = [0x48, 0x0f, 0x38, 0xf1, 0x08];
    let mut ram = Ram::new(&store);
    ram.fail_write = true;
    assert!(execute::step(&mut state, &mut ram, context(PrivilegeLevel::Ring3)).is_err());
    assert_eq!(state, before);
}

#[test]
fn crc32_remains_distinct_and_register_forms_of_movbe_are_invalid() {
    let mut ram = Ram::new(&[0xf2, 0x0f, 0x38, 0xf1, 0xc8]);
    let decoded =
        od_isa::long_decode::decode(&mut ram, CODE, context(PrivilegeLevel::Ring0)).unwrap();
    assert!(matches!(
        decoded.operation,
        od_isa::long_decode::Operation::Crc32 { .. }
    ));

    let mut ram = Ram::new(&[0x0f, 0x38, 0xf0, 0xc8]);
    assert!(matches!(
        od_isa::long_decode::decode(&mut ram, CODE, context(PrivilegeLevel::Ring0)),
        Err(od_isa::long_decode::DecodeError::Invalid { .. })
    ));

    let mut ram = Ram::new(&[0xf0, 0x0f, 0x38, 0xf0, 0x00]);
    assert!(matches!(
        od_isa::long_decode::decode(&mut ram, CODE, context(PrivilegeLevel::Ring0)),
        Err(od_isa::long_decode::DecodeError::Invalid { .. })
    ));
}
