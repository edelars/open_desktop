use std::collections::BTreeMap;

use od_isa::execute::{self, StepOutcome};
use od_isa::long_decode::{self, Operation, Sse3Source, VexCrossKind};
use od_isa::memory::ArchitecturalFault;
use od_isa::state::SseState;
use od_isa::{AccessContext, GuestMemory, LongModeState, MemoryError};

const CODE: u64 = 0x10000;
const START: u64 = 0xffff_fff0;

struct SparseMemory {
    code: Vec<u8>,
    bytes: BTreeMap<u64, u8>,
    reads: Vec<(u64, usize)>,
    writes: Vec<(u64, usize)>,
    fault_at: Option<u64>,
}

impl SparseMemory {
    fn new(code: &[u8], fault_at: Option<u64>) -> Self {
        Self {
            code: code.to_vec(),
            bytes: BTreeMap::new(),
            reads: Vec::new(),
            writes: Vec::new(),
            fault_at,
        }
    }

    fn fault(&self, address: u64, len: usize) -> Result<(), MemoryError> {
        if let Some(fault_address) = self
            .fault_at
            .filter(|fault| address <= *fault && *fault < address + len as u64)
        {
            return Err(MemoryError::Architectural(ArchitecturalFault {
                vector: 14,
                error_code: Some(0),
                linear_address: Some(fault_address),
            }));
        }
        Ok(())
    }
}

impl GuestMemory for SparseMemory {
    fn fetch(&mut self, address: u64, _: AccessContext) -> Result<u8, MemoryError> {
        let offset = address
            .checked_sub(CODE)
            .ok_or_else(|| MemoryError::Backend("fetch below code".into()))?
            as usize;
        self.code
            .get(offset)
            .copied()
            .ok_or_else(|| MemoryError::Backend("fetch past code".into()))
    }

    fn read(&mut self, address: u64, _: AccessContext, out: &mut [u8]) -> Result<(), MemoryError> {
        self.reads.push((address, out.len()));
        self.fault(address, out.len())?;
        for (offset, byte) in out.iter_mut().enumerate() {
            *byte = self
                .bytes
                .get(&(address + offset as u64))
                .copied()
                .unwrap_or(0);
        }
        Ok(())
    }

    fn write(&mut self, address: u64, _: AccessContext, data: &[u8]) -> Result<(), MemoryError> {
        self.writes.push((address, data.len()));
        self.fault(address, data.len())?;
        for (offset, byte) in data.iter().copied().enumerate() {
            self.bytes.insert(address + offset as u64, byte);
        }
        Ok(())
    }

    fn mfence(&mut self, _: AccessContext) -> Result<(), MemoryError> {
        Ok(())
    }
}

fn state(base: u64) -> LongModeState {
    let mut state = LongModeState::default();
    state.rip = CODE;
    state.gpr[0] = base;
    state.xcr0 = Some(0b110);
    state.sse = Some(SseState {
        xmm: [[0; 16]; 16],
        ymm_hi: [[0; 16]; 16],
        mxcsr: 0x1f80,
    });
    state
}

fn code(opcode: u8, wide_qword: bool, wide: bool, store: bool) -> Vec<u8> {
    // VMASKMOV uses vvvv for the mask; ModRM.reg=0 selects the data or
    // destination register in both directions.
    let p1 = (if wide_qword { 0x80 } else { 0 }) | (if wide { 0x04 } else { 0 }) | 0x71;
    let opcode = if store {
        match opcode {
            0x2c => 0x2e,
            0x2d => 0x2f,
            other => other,
        }
    } else {
        opcode
    };
    vec![0x67, 0xc4, 0xe2, p1, opcode, 0x00]
}

fn lane_bytes(opcode: u8, wide_qword: bool) -> usize {
    if matches!(opcode, 0x2d | 0x2f) || wide_qword {
        8
    } else {
        4
    }
}

#[test]
fn addr32_vex_maskmov_checks_only_active_elements_and_wraps_start_once() {
    for (opcode, wide_qword, store) in [
        (0x2c, false, false),
        (0x2e, false, true),
        (0x2d, false, false),
        (0x2f, false, true),
        (0x8c, false, false),
        (0x8c, true, false),
        (0x8e, false, true),
        (0x8e, true, true),
    ] {
        for wide in [false, true] {
            let bytes = code(opcode, wide_qword, wide, store);
            let element_bytes = lane_bytes(opcode, wide_qword);
            let lanes = (if wide { 32 } else { 16 }) / element_bytes;
            let mut cpu = state(0xdead_beef_0000_0000 | START);
            let sse = cpu.sse.as_mut().unwrap();
            for lane in 0..lanes {
                let vector = if lane < 16 / element_bytes {
                    &mut sse.xmm[1]
                } else {
                    &mut sse.ymm_hi[1]
                };
                let offset = lane % (16 / element_bytes) * element_bytes;
                vector[offset + element_bytes - 1] = if lane % 2 == 0 { 0x80 } else { 0 };
                if store {
                    let data = if lane < 16 / element_bytes {
                        &mut sse.xmm[0]
                    } else {
                        &mut sse.ymm_hi[0]
                    };
                    data[offset..offset + element_bytes].fill(0x30 + lane as u8);
                }
            }
            let mut memory = SparseMemory::new(&bytes, None);
            for lane in 0..lanes {
                let address = START + (lane * element_bytes) as u64;
                for offset in 0..element_bytes {
                    memory
                        .bytes
                        .insert(address + offset as u64, 0x80 + lane as u8);
                }
            }
            let result = execute::step(&mut cpu, &mut memory, AccessContext::default()).unwrap();
            assert!(
                matches!(result, StepOutcome::Advanced),
                "{bytes:02x?}: {result:?}"
            );
            let expected: Vec<_> = (0..lanes)
                .filter(|lane| lane % 2 == 0)
                .map(|lane| (START + (lane * element_bytes) as u64, element_bytes))
                .collect();
            assert_eq!(
                if store { &memory.writes } else { &memory.reads },
                &expected,
                "{bytes:02x?}"
            );
            assert_eq!(
                if store { &memory.reads } else { &memory.writes },
                &Vec::new()
            );
            for lane in 0..lanes {
                let vector = if lane < 16 / element_bytes {
                    &cpu.sse.as_ref().unwrap().xmm[0]
                } else {
                    &cpu.sse.as_ref().unwrap().ymm_hi[0]
                };
                let offset = lane % (16 / element_bytes) * element_bytes;
                if store {
                    let address = START + (lane * element_bytes) as u64;
                    for byte in 0..element_bytes {
                        let expected_byte = if lane % 2 == 0 {
                            0x30 + lane as u8
                        } else {
                            0x80 + lane as u8
                        };
                        assert_eq!(
                            memory.bytes.get(&(address + byte as u64)),
                            Some(&expected_byte)
                        );
                    }
                } else {
                    let expected = if lane % 2 == 0 { 0x80 + lane as u8 } else { 0 };
                    assert!(
                        vector[offset..offset + element_bytes]
                            .iter()
                            .all(|byte| *byte == expected),
                        "{bytes:02x?} lane {lane}"
                    );
                }
            }

            let decoded = long_decode::decode(
                &mut SparseMemory::new(&bytes, None),
                CODE,
                AccessContext::default(),
            )
            .unwrap();
            assert!(
                matches!(decoded.operation, Operation::VexCross {
                source: Sse3Source::Memory(operand),
                kind: VexCrossKind::MaskmovpsLoad | VexCrossKind::MaskmovpdLoad
                    | VexCrossKind::MaskmovpsStore | VexCrossKind::MaskmovpdStore
                    | VexCrossKind::MaskmovdLoad | VexCrossKind::MaskmovqLoad
                    | VexCrossKind::MaskmovdStore | VexCrossKind::MaskmovqStore,
                ..
            } if operand.address_size == od_isa::OperandSize::Dword),
                "{bytes:02x?}: {:?}",
                decoded.operation
            );

            let mut gated = state(START);
            gated.xcr0 = Some(0b010);
            let before = gated.clone();
            let mut gate_memory = SparseMemory::new(&bytes, None);
            assert!(
                matches!(execute::step(&mut gated, &mut gate_memory, AccessContext::default()).unwrap(), StepOutcome::Fault(ref fault) if fault.vector == 6)
            );
            assert_eq!(gated, before);
            assert!(gate_memory.reads.is_empty() && gate_memory.writes.is_empty());
        }
    }
}

#[test]
fn addr32_vex_maskmov_load_fault_reports_linear_lane_and_does_not_commit() {
    let bytes = code(0x8c, false, true, false); // VPMASKMOVD ymm0, [eax], ymm1
    let mut cpu = state(START);
    cpu.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
    cpu.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
    cpu.sse.as_mut().unwrap().ymm_hi[1][3] = 0x80; // lane 4 at linear 4 GiB
    let before = cpu.clone();
    let mut memory = SparseMemory::new(&bytes, Some(0x1_0000_0003));
    let outcome = execute::step(&mut cpu, &mut memory, AccessContext::default()).unwrap();
    assert!(
        matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 14 && fault.linear_address == Some(0x1_0000_0003))
    );
    assert_eq!(memory.reads, vec![(0x1_0000_0000, 4)]);
    assert_eq!(
        cpu.sse.as_ref().unwrap().xmm[0],
        before.sse.as_ref().unwrap().xmm[0]
    );
    assert_eq!(
        cpu.sse.as_ref().unwrap().ymm_hi[0],
        before.sse.as_ref().unwrap().ymm_hi[0]
    );
    assert_eq!(cpu.rip, before.rip);
}

#[test]
fn addr32_vex_maskmov_zero_mask_forms_no_address() {
    let bytes = code(0x8c, false, true, false);
    let mut cpu = state(u64::MAX);
    let mut memory = SparseMemory::new(&bytes, Some(0));
    assert!(matches!(
        execute::step(&mut cpu, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert!(memory.reads.is_empty() && memory.writes.is_empty());
    assert_eq!(cpu.sse.as_ref().unwrap().ymm(0), [0; 32]);
}

#[test]
fn addr64_vex_maskmov_lane_address_wraps_without_panicking() {
    let bytes = vec![0xc4, 0xe2, 0x6d, 0x8c, 0x00]; // VPMASKMOVD ymm0, [rax], ymm2
    let mut cpu = state(u64::MAX - 15);
    cpu.sse.as_mut().unwrap().ymm_hi[2][3] = 0x80; // lane 4 wraps to linear zero
    let mut memory = SparseMemory::new(&bytes, None);
    memory.bytes.insert(0, 0x6d);
    assert!(matches!(
        execute::step(&mut cpu, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(memory.reads, vec![(0, 4)]);
    assert_eq!(&cpu.sse.as_ref().unwrap().ymm_hi[0][..4], &[0x6d, 0, 0, 0]);
}

#[test]
fn addr64_vex_maskmov_keeps_stack_segment_fault_class() {
    let bytes = vec![0xc4, 0xe2, 0x71, 0x8c, 0x04, 0x24]; // VPMASKMOVD xmm0, [rsp], xmm1
    let mut cpu = state(0);
    cpu.gpr[4] = 0x0000_8000_0000_0000;
    cpu.sse.as_mut().unwrap().xmm[1][3] = 0x80;
    let mut memory = SparseMemory::new(&bytes, None);
    let outcome = execute::step(&mut cpu, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 12));
    assert!(memory.reads.is_empty());
}
