//! AVX2 VEX gather decoding and lane restart semantics.

use od_isa::execute::{self, StepOutcome};
use od_isa::long_decode::{self, DecodeError, Operation, VexGatherKind};
use od_isa::memory::ArchitecturalFault;
use od_isa::state::SseState;
use od_isa::{AccessContext, GuestMemory, LongModeState, MemoryError, Register};

const CODE: u64 = 0x10000;
const DATA: u64 = 0x20000;

struct TraceMemory {
    code: Vec<u8>,
    data: Vec<u8>,
    data_base: u64,
    reads: Vec<(u64, usize)>,
    fault_at: Option<u64>,
}

impl TraceMemory {
    fn new(code: &[u8], fault_at: Option<u64>) -> Self {
        Self {
            code: code.to_vec(),
            data: vec![0; 0x4000],
            data_base: DATA,
            reads: Vec::new(),
            fault_at,
        }
    }

    fn at_data_base(code: &[u8], fault_at: Option<u64>, data_base: u64) -> Self {
        Self {
            code: code.to_vec(),
            data: vec![0; 0x4000],
            data_base,
            reads: Vec::new(),
            fault_at,
        }
    }
}

impl GuestMemory for TraceMemory {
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
        let offset = address
            .checked_sub(self.data_base)
            .ok_or_else(|| MemoryError::Backend("read below data".into()))?
            as usize;
        out.copy_from_slice(
            self.data
                .get(offset..offset + out.len())
                .ok_or_else(|| MemoryError::Backend("read past data".into()))?,
        );
        Ok(())
    }
    fn write(&mut self, _: u64, _: AccessContext, _: &[u8]) -> Result<(), MemoryError> {
        Err(MemoryError::Backend("unexpected gather write".into()))
    }
    fn mfence(&mut self, _: AccessContext) -> Result<(), MemoryError> {
        Ok(())
    }
}

fn state() -> LongModeState {
    let mut state = LongModeState::default();
    state.rip = CODE;
    state.gpr[Register::Rax as usize] = DATA;
    state.sse = Some(SseState {
        xmm: [[0; 16]; 16],
        ymm_hi: [[0; 16]; 16],
        mxcsr: 0x1f80,
    });
    state
}

fn gather(opcode: u8, wide: bool, w: bool, mask: u8) -> Vec<u8> {
    gather_scaled(opcode, wide, w, mask, 1, false)
}

fn gather_scaled(opcode: u8, wide: bool, w: bool, mask: u8, scale: u8, addr32: bool) -> Vec<u8> {
    let p1 =
        (if w { 0x80 } else { 0 }) | (if wide { 0x04 } else { 0 }) | ((!mask & 0x0f) << 3) | 0x01;
    let mut code = Vec::with_capacity(7);
    if addr32 {
        code.push(0x67);
    }
    code.extend_from_slice(&[
        0xc4,
        0xe2,
        p1,
        opcode,
        0x04,
        ((scale.trailing_zeros() as u8) << 6) | 0x10,
    ]);
    code
}

#[test]
fn addr32_vsib_sign_extends_negative_i32_i64_indices_and_wraps_at_four_gib() {
    let forms = [
        (0x92, false, 4usize, 4usize), // VGATHERDPS
        (0x90, false, 4, 4),           // VPGATHERDD
        (0x93, true, 8, 8),            // VGATHERQPD
        (0x91, true, 8, 8),            // VPGATHERQQ
    ];

    for (opcode, w, index_bytes, element_bytes) in forms {
        for scale in [2u8, 4, 8] {
            let code = gather_scaled(opcode, false, w, 1, scale, false);
            let mut cpu = state();
            let index = if index_bytes == 8 {
                -0x1_0000_0001i64
            } else {
                -1
            };
            let compensation = if index_bytes == 8 {
                0x1_0000_0001u64 * u64::from(scale)
            } else {
                u64::from(scale)
            };
            cpu.gpr[Register::Rax as usize] = DATA + 0x100 + compensation;
            {
                let sse = cpu.sse.as_mut().unwrap();
                sse.xmm[0] = [0xa5; 16];
                sse.xmm[1][element_bytes - 1] = 0x80; // only lane zero is active
                let index_bytes_value = index.to_le_bytes();
                sse.xmm[2][..index_bytes].copy_from_slice(&index_bytes_value[..index_bytes]);
            }
            let expected_address = DATA + 0x100;
            let mut mem = TraceMemory::new(&code, None);
            for (i, byte) in mem.data[0x100..0x100 + element_bytes]
                .iter_mut()
                .enumerate()
            {
                *byte = (0x31 + i) as u8;
            }
            let out = execute::step(&mut cpu, &mut mem, AccessContext::default()).unwrap();
            assert_eq!(out, StepOutcome::Advanced, "{code:02x?}");
            assert_eq!(
                mem.reads,
                [(expected_address, element_bytes)],
                "{code:02x?}"
            );
            let sse = cpu.sse.as_ref().unwrap();
            assert_eq!(
                &sse.xmm[0][..element_bytes],
                &mem.data[0x100..0x100 + element_bytes]
            );
            assert_eq!(&sse.xmm[0][element_bytes..], &[0xa5; 16][element_bytes..]);
            assert!(sse.xmm[1][..element_bytes].iter().all(|byte| *byte == 0));
        }

        // With 67h, a negative scaled VSIB offset is added in the 32-bit EA domain.
        // Base 4 plus (-1 * 8) wraps to 0xffff_fffc; 8-byte reads cross 4 GiB,
        // while 4-byte reads end at the boundary.
        let code = gather_scaled(opcode, false, w, 1, 8, true);
        let mut cpu = state();
        cpu.gpr[Register::Rax as usize] = 4;
        {
            let sse = cpu.sse.as_mut().unwrap();
            sse.xmm[0] = [0x5a; 16];
            sse.xmm[1][element_bytes - 1] = 0x80;
            sse.xmm[2][..index_bytes].fill(0xff);
        }
        let mut mem = TraceMemory::at_data_base(&code, None, 0xffff_fffc);
        for (i, byte) in mem.data[..element_bytes].iter_mut().enumerate() {
            *byte = (0x80 + i) as u8;
        }
        let out = execute::step(&mut cpu, &mut mem, AccessContext::default()).unwrap();
        assert_eq!(out, StepOutcome::Advanced, "{code:02x?}");
        assert_eq!(mem.reads, [(0xffff_fffc, element_bytes)], "{code:02x?}");
        let sse = cpu.sse.as_ref().unwrap();
        assert_eq!(&sse.xmm[0][..element_bytes], &mem.data[..element_bytes]);
        assert_eq!(&sse.xmm[0][element_bytes..], &[0x5a; 16][element_bytes..]);
        assert_eq!(cpu.rip, CODE + code.len() as u64);
    }
}

#[test]
fn all_eight_gather_kinds_decode_and_execute_exact_lane_widths() {
    let cases = [
        (0x92, false, VexGatherKind::Vgatherdps, 4usize, 4usize),
        (0x92, true, VexGatherKind::Vgatherdpd, 4, 8),
        (0x93, false, VexGatherKind::Vgatherqps, 8, 4),
        (0x93, true, VexGatherKind::Vgatherqpd, 8, 8),
        (0x90, false, VexGatherKind::Vpgatherdd, 4, 4),
        (0x90, true, VexGatherKind::Vpgatherdq, 4, 8),
        (0x91, false, VexGatherKind::Vpgatherqd, 8, 4),
        (0x91, true, VexGatherKind::Vpgatherqq, 8, 8),
    ];
    for (opcode, w, kind, index_bytes, element_bytes) in cases {
        for wide in [false, true] {
            let code = gather(opcode, wide, w, 1);
            let decoded = long_decode::decode(
                &mut TraceMemory::new(&code, None),
                CODE,
                AccessContext::default(),
            )
            .unwrap_or_else(|error| panic!("{code:02x?}: {error:?}"));
            let bits = if wide { 256 } else { 128 };
            assert!(
                matches!(decoded.operation, Operation::VexGather { kind: actual, bits: got, destination: 0, mask: 1, .. } if actual == kind && got == bits),
                "{code:02x?}: {:?}",
                decoded.operation
            );

            let lanes = bits as usize / 8 / index_bytes.max(element_bytes);
            let mut cpu = state();
            let vectors = cpu.sse.as_mut().unwrap();
            vectors.xmm[0] = [0xa5; 16];
            vectors.ymm_hi[0] = [0xb6; 16];
            let mut index_vector = [0u8; 32];
            let mut mask_vector = [0u8; 32];
            for lane in 0..lanes {
                let index = lane * index_bytes;
                index_vector[index..index + index_bytes]
                    .copy_from_slice(&0i64.to_le_bytes()[..index_bytes]);
                let mask_start = lane * element_bytes;
                mask_vector[mask_start + element_bytes - 1] = 0x81;
            }
            vectors.xmm[2].copy_from_slice(&index_vector[..16]);
            vectors.ymm_hi[2].copy_from_slice(&index_vector[16..]);
            vectors.xmm[1].copy_from_slice(&mask_vector[..16]);
            vectors.ymm_hi[1].copy_from_slice(&mask_vector[16..]);
            let mut mem = TraceMemory::new(&code, None);
            for i in 0..element_bytes {
                mem.data[i] = (0x50 + i) as u8;
            }
            let out = execute::step(&mut cpu, &mut mem, AccessContext::default()).unwrap();
            assert!(matches!(out, StepOutcome::Advanced), "{code:02x?}: {out:?}");
            assert_eq!(mem.reads, vec![(DATA, element_bytes); lanes], "{code:02x?}");
            assert_eq!(cpu.rip, CODE + code.len() as u64);
            let vectors = cpu.sse.as_ref().unwrap();
            let mut expected = vec![0; bits as usize / 8];
            for lane in 0..lanes {
                let start = lane * element_bytes;
                expected[start..start + element_bytes].copy_from_slice(&mem.data[..element_bytes]);
            }
            assert_eq!(
                &[vectors.xmm[0].as_slice(), vectors.ymm_hi[0].as_slice()].concat()
                    [..expected.len()],
                expected
            );
            assert_eq!(vectors.xmm[1], [0; 16]);
            assert_eq!(vectors.ymm_hi[1], [0; 16]);
            if !wide {
                assert_eq!(vectors.ymm_hi[0], [0; 16]);
            }
        }
    }
}

#[test]
fn gather_rejects_bad_prefix_modrm_and_register_aliases_as_ud() {
    let high_mask = gather(0x92, false, false, 11);
    assert!(matches!(
        long_decode::decode(
            &mut TraceMemory::new(&high_mask, None),
            CODE,
            AccessContext::default()
        )
        .unwrap()
        .operation,
        Operation::VexGather { mask: 11, .. }
    ));
    let invalid = [
        vec![0xc4, 0xe2, 0x70, 0x92, 0x04, 0x10], // pp != 66
        vec![0xc4, 0xe2, 0x79, 0x92, 0xc2],       // register r/m
        vec![0xc4, 0xe2, 0x71, 0x92, 0x00],       // no SIB/VSIB
        vec![0xc4, 0xe2, 0x79, 0x92, 0x04, 0x10], // destination == mask
        vec![0xc4, 0xe2, 0x69, 0x92, 0x14, 0x10], // destination == index
        vec![0xc4, 0xe2, 0x69, 0x92, 0x04, 0x10], // mask == index
    ];
    for code in invalid {
        assert!(
            matches!(
                long_decode::decode(
                    &mut TraceMemory::new(&code, None),
                    CODE,
                    AccessContext::default()
                ),
                Err(DecodeError::Invalid { .. })
            ),
            "{code:02x?}"
        );
        let mut cpu = state();
        let mut mem = TraceMemory::new(&code, None);
        let out = execute::step(&mut cpu, &mut mem, AccessContext::default()).unwrap();
        assert!(
            matches!(out, StepOutcome::Fault(ref f) if f.vector == 6),
            "{code:02x?}: {out:?}"
        );
        assert!(mem.reads.is_empty());
    }
    let index4 = [0xc4, 0xe2, 0x71, 0x92, 0x04, 0x20];
    let decoded = long_decode::decode(
        &mut TraceMemory::new(&index4, None),
        CODE,
        AccessContext::default(),
    )
    .unwrap();
    assert!(
        matches!(decoded.operation, Operation::VexGather { index, memory, .. } if index == Register::Rsp as u8 && memory.index.is_none())
    );
    let index12 = [0xc4, 0xa2, 0x71, 0x92, 0x04, 0x20];
    let decoded = long_decode::decode(
        &mut TraceMemory::new(&index12, None),
        CODE,
        AccessContext::default(),
    )
    .unwrap();
    assert!(
        matches!(decoded.operation, Operation::VexGather { index, memory, .. } if index == Register::R12 as u8 && memory.index.is_none())
    );

    let high_registers = [0xc4, 0x22, 0x31, 0x92, 0x04, 0x60];
    let decoded = long_decode::decode(
        &mut TraceMemory::new(&high_registers, None),
        CODE,
        AccessContext::default(),
    )
    .unwrap();
    assert!(matches!(
        decoded.operation,
        Operation::VexGather {
            destination: 8,
            mask: 9,
            index: 12,
            ..
        }
    ));
    let mut cpu = state();
    cpu.sse.as_mut().unwrap().xmm[9][3] = 0x80;
    let mut memory = TraceMemory::new(&high_registers, None);
    memory.data[..4].copy_from_slice(&[0xde, 0xad, 0xbe, 0xef]);
    assert_eq!(
        execute::step(&mut cpu, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    );
    assert_eq!(
        &cpu.sse.as_ref().unwrap().xmm[8][..4],
        &[0xde, 0xad, 0xbe, 0xef]
    );
}

#[test]
fn gather_fault_keeps_rip_and_only_completed_lanes_are_cleared() {
    let code = gather(0x92, true, false, 1);
    let mut cpu = state();
    let sse = cpu.sse.as_mut().unwrap();
    let mut indices = [0u8; 32];
    let mut masks = [0u8; 32];
    for lane in 0..8 {
        let offset = (lane as i32) * 4;
        indices[lane * 4..lane * 4 + 4].copy_from_slice(&offset.to_le_bytes());
        masks[lane * 4..lane * 4 + 4].fill(0xff);
    }
    sse.xmm[2].copy_from_slice(&indices[..16]);
    sse.ymm_hi[2].copy_from_slice(&indices[16..]);
    sse.xmm[1].copy_from_slice(&masks[..16]);
    sse.ymm_hi[1].copy_from_slice(&masks[16..]);
    let original_rip = cpu.rip;
    let mut mem = TraceMemory::new(&code, Some(DATA + 8));
    for i in 0..32 {
        mem.data[i] = i as u8 + 1;
    }
    let out = execute::step(&mut cpu, &mut mem, AccessContext::default()).unwrap();
    assert!(
        matches!(out, StepOutcome::Fault(ref f) if f.vector == 14),
        "{out:?}"
    );
    assert_eq!(cpu.rip, original_rip);
    assert_eq!(mem.reads, vec![(DATA, 4), (DATA + 4, 4), (DATA + 8, 4)]);
    let sse = cpu.sse.as_ref().unwrap();
    assert_eq!(&sse.xmm[1][..8], &[0; 8]);
    assert_eq!(&sse.xmm[1][8..], &[0xff; 8]);
    assert_eq!(&sse.ymm_hi[1], &[0xff; 16]);
    assert_eq!(&sse.xmm[0][..8], &mem.data[..8]);
    assert_eq!(&sse.xmm[0][8..], &[0; 8]);

    mem.fault_at = None;
    mem.reads.clear();
    let out = execute::step(&mut cpu, &mut mem, AccessContext::default()).unwrap();
    assert!(matches!(out, StepOutcome::Advanced), "{out:?}");
    assert_eq!(
        mem.reads,
        (2..8).map(|lane| (DATA + lane * 4, 4)).collect::<Vec<_>>()
    );
    assert_eq!(cpu.rip, CODE + code.len() as u64);
}

#[test]
fn gather_first_lane_fault_keeps_destination_and_restart_state() {
    let code = gather(0x93, false, true, 1); // VGATHERQPD: two 64-bit lanes
    let mut cpu = state();
    cpu.sse.as_mut().unwrap().xmm[0] = [0xa5; 16];
    cpu.sse.as_mut().unwrap().xmm[1] = [0xff; 16];
    let before_rflags = cpu.rflags;
    let mut memory = TraceMemory::new(&code, Some(DATA));
    let fault = execute::step(&mut cpu, &mut memory, AccessContext::default()).unwrap();
    assert!(
        matches!(fault, StepOutcome::Fault(ref f) if f.vector == 14),
        "{fault:?}"
    );
    assert_eq!(cpu.rip, CODE);
    assert_eq!(cpu.rflags, before_rflags);
    let sse = cpu.sse.as_ref().unwrap();
    assert_eq!(sse.xmm[0], [0xa5; 16]);
    assert_eq!(&sse.xmm[1][..], &[0xff; 16]);
    assert_eq!(memory.reads, vec![(DATA, 8)]);
}

#[test]
fn gather_ignores_inactive_addresses_honors_addr32_fs_gs_and_skips_alignment_check() {
    let code = gather(0x92, false, false, 1);
    let mut cpu = state();
    cpu.gpr[Register::Rax as usize] = 0;
    {
        let sse = cpu.sse.as_mut().unwrap();
        sse.xmm[0] = [0x55; 16];
        sse.ymm_hi[0] = [0x66; 16];
        sse.xmm[2][..4].copy_from_slice(&i32::MIN.to_le_bytes()); // inactive invalid lane
        sse.xmm[2][4..8].copy_from_slice(&(DATA as i32).to_le_bytes());
        sse.xmm[1][0..4].copy_from_slice(&0x7fff_ffffu32.to_le_bytes());
        sse.xmm[1][4..8].copy_from_slice(&0x8000_0000u32.to_le_bytes());
    }
    let mut mem = TraceMemory::new(&code, None);
    mem.data[..4].copy_from_slice(&[1, 2, 3, 4]);
    let out = execute::step(&mut cpu, &mut mem, AccessContext::default()).unwrap();
    assert!(matches!(out, StepOutcome::Advanced), "{out:?}");
    assert_eq!(mem.reads, vec![(DATA, 4)]);
    assert_eq!(
        &cpu.sse.as_ref().unwrap().xmm[0][..4],
        &[0x55; 4],
        "inactive destination lane is preserved"
    );
    assert_eq!(&cpu.sse.as_ref().unwrap().xmm[0][4..8], &[1, 2, 3, 4]);
    assert_eq!(
        cpu.sse.as_ref().unwrap().ymm_hi[0],
        [0; 16],
        "VEX.128 zeroes the YMM upper half"
    );

    // Address-size override truncates the base to 32 bits before the VSIB offset.
    let addr32 = [0x67, 0xc4, 0xe2, 0x71, 0x92, 0x04, 0x10];
    let mut cpu = state();
    cpu.gpr[Register::Rax as usize] = 0x1_0002_0000;
    cpu.sse.as_mut().unwrap().xmm[1][3] = 0x80;
    let mut mem = TraceMemory::new(&addr32, None);
    assert!(
        matches!(long_decode::decode(&mut TraceMemory::new(&addr32, None), CODE, AccessContext::default()).unwrap().operation, Operation::VexGather { memory, .. } if memory.address_size == od_isa::state::OperandSize::Dword)
    );
    let out = execute::step(&mut cpu, &mut mem, AccessContext::default()).unwrap();
    assert!(matches!(out, StepOutcome::Advanced), "{out:?}");
    assert_eq!(mem.reads, vec![(DATA, 4)]);

    for (segment_prefix, fs) in [(0x64u8, true), (0x65u8, false)] {
        let code = [segment_prefix, 0xc4, 0xe2, 0x71, 0x92, 0x04, 0x10];
        let mut cpu = state();
        cpu.gpr[Register::Rax as usize] = 0x100;
        if fs {
            cpu.fs_base = DATA - 0x100;
        } else {
            cpu.gs_base = DATA - 0x100;
        }
        cpu.sse.as_mut().unwrap().xmm[1][3] = 0x80;
        let decoded = long_decode::decode(
            &mut TraceMemory::new(&code, None),
            CODE,
            AccessContext::default(),
        )
        .unwrap();
        assert!(
            matches!(decoded.operation, Operation::VexGather { memory, .. } if memory.segment == if fs { long_decode::MemorySegment::Fs } else { long_decode::MemorySegment::Gs })
        );
        let mut mem = TraceMemory::new(&code, None);
        let out = execute::step(&mut cpu, &mut mem, AccessContext::default()).unwrap();
        assert!(matches!(out, StepOutcome::Advanced), "{out:?}");
        assert_eq!(mem.reads, vec![(DATA, 4)]);

        for prefix_order in [vec![segment_prefix, 0x67], vec![0x67, segment_prefix]] {
            let mut code = prefix_order;
            code.extend_from_slice(&[0xc4, 0xe2, 0x71, 0x92, 0x04, 0x10]);
            let mut cpu = state();
            cpu.gpr[Register::Rax as usize] = 0x1_0000_0100;
            if fs {
                cpu.fs_base = DATA - 0x100;
            } else {
                cpu.gs_base = DATA - 0x100;
            }
            cpu.sse.as_mut().unwrap().xmm[1][3] = 0x80;
            let mut mem = TraceMemory::new(&code, None);
            let out = execute::step(&mut cpu, &mut mem, AccessContext::default()).unwrap();
            assert!(matches!(out, StepOutcome::Advanced), "{code:02x?}: {out:?}");
            assert_eq!(mem.reads, vec![(DATA, 4)], "{code:02x?}");
        }
    }

    // #AC is not generated for a misaligned gather element, even at CPL3 with AC set.
    let mut cpu = state();
    cpu.gpr[Register::Rax as usize] = DATA + 1;
    cpu.rflags |= 1 << 18;
    cpu.xcr0 = Some(0b111);
    cpu.sse.as_mut().unwrap().xmm[1][3] = 0x80;
    let mut mem = TraceMemory::new(&code, None);
    let ring3 = AccessContext {
        privilege: od_isa::PrivilegeLevel::Ring3,
        ..AccessContext::default()
    };
    let out = execute::step(&mut cpu, &mut mem, ring3).unwrap();
    assert!(matches!(out, StepOutcome::Advanced), "{out:?}");
    assert_eq!(mem.reads, vec![(DATA + 1, 4)]);
}

#[test]
fn gather_xcr0_gate_precedes_any_memory_access() {
    for wide in [false, true] {
        let code = gather(0x92, wide, false, 1);
        let mut cpu = state();
        cpu.xcr0 = Some(0b011); // SSE present, YMM state disabled.
        cpu.sse.as_mut().unwrap().xmm[1][3] = 0x80;
        let before = cpu.clone();
        let mut mem = TraceMemory::new(&code, None);
        let out = execute::step(&mut cpu, &mut mem, AccessContext::default()).unwrap();
        assert!(
            matches!(out, StepOutcome::Fault(ref f) if f.vector == 6),
            "{out:?}"
        );
        assert_eq!(cpu, before);
        assert!(mem.reads.is_empty());
    }
}

#[test]
fn gather_restart_clears_only_successful_lanes_for_each_index_data_width_pair() {
    let cases = [
        (0x92, false, 4usize, 4usize),
        (0x92, true, 4, 8),
        (0x93, false, 8, 4),
        (0x93, true, 8, 8),
        (0x90, false, 4, 4),
        (0x90, true, 4, 8),
        (0x91, false, 8, 4),
        (0x91, true, 8, 8),
    ];
    for (opcode, w, index_bytes, element_bytes) in cases {
        for wide in [false, true] {
            let code = gather(opcode, wide, w, 1);
            let vector_bytes = if wide { 32 } else { 16 };
            let lanes = vector_bytes / index_bytes.max(element_bytes);
            let mut cpu = state();
            let sse = cpu.sse.as_mut().unwrap();
            let mut indices = [0u8; 32];
            let mut masks = [0u8; 32];
            for lane in 0..lanes {
                let start = lane * index_bytes;
                let offset = (lane * 16) as i64;
                indices[start..start + index_bytes]
                    .copy_from_slice(&offset.to_le_bytes()[..index_bytes]);
                let mask_start = lane * element_bytes;
                masks[mask_start..mask_start + element_bytes].fill(0xff);
            }
            sse.xmm[2].copy_from_slice(&indices[..16]);
            sse.ymm_hi[2].copy_from_slice(&indices[16..]);
            sse.xmm[1].copy_from_slice(&masks[..16]);
            sse.ymm_hi[1].copy_from_slice(&masks[16..]);
            let mut memory = TraceMemory::new(&code, Some(DATA + 16));
            for i in 0..memory.data.len() {
                memory.data[i] = (i as u8).wrapping_add(3);
            }
            let original_data = memory.data.clone();
            let start_rip = cpu.rip;
            let fault = execute::step(&mut cpu, &mut memory, AccessContext::default()).unwrap();
            assert!(
                matches!(fault, StepOutcome::Fault(ref f) if f.vector == 14),
                "{code:02x?}: {fault:?}"
            );
            assert_eq!(cpu.rip, start_rip, "fault must restart at gather RIP");
            assert_eq!(
                memory.reads,
                vec![(DATA, element_bytes), (DATA + 16, element_bytes)]
            );
            let sse = cpu.sse.as_ref().unwrap();
            let mask_bytes = [sse.xmm[1].as_slice(), sse.ymm_hi[1].as_slice()].concat();
            assert!(mask_bytes[..element_bytes].iter().all(|byte| *byte == 0));
            let used_mask_bytes = lanes * element_bytes;
            assert!(
                mask_bytes[element_bytes..used_mask_bytes]
                    .iter()
                    .all(|byte| *byte == 0xff)
            );
            assert!(
                mask_bytes[used_mask_bytes..vector_bytes]
                    .iter()
                    .all(|byte| *byte == 0)
            );
            let destination = [sse.xmm[0].as_slice(), sse.ymm_hi[0].as_slice()].concat();
            assert_eq!(
                &destination[..element_bytes],
                &original_data[..element_bytes]
            );
            assert!(
                destination[element_bytes..vector_bytes]
                    .iter()
                    .all(|byte| *byte == 0)
            );

            memory.fault_at = None;
            memory.reads.clear();
            let resumed = execute::step(&mut cpu, &mut memory, AccessContext::default()).unwrap();
            assert!(
                matches!(resumed, StepOutcome::Advanced),
                "{code:02x?}: {resumed:?}"
            );
            assert_eq!(
                memory.reads,
                (1..lanes)
                    .map(|lane| (DATA + (lane * 16) as u64, element_bytes))
                    .collect::<Vec<_>>()
            );
            assert_eq!(cpu.rip, CODE + code.len() as u64);
        }
    }
}
