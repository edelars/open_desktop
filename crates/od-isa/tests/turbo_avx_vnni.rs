//! Directed VEX AVX-VNNI byte and word dot-product contract checks.

use od_isa::execute::{self, StepOutcome};
use od_isa::long_decode::{self, DecodeError, Operation, Sse3Source};
use od_isa::memory::ArchitecturalFault;
use od_isa::state::SseState;
use od_isa::{AccessContext, GuestMemory, LongModeState, MemoryError, Register};

const CODE: u64 = 0x1000;
const DATA: u64 = 0x8000;

struct TraceMemory {
    code: Vec<u8>,
    data: Vec<u8>,
    reads: Vec<(u64, usize)>,
    fail_at: Option<u64>,
}

impl TraceMemory {
    fn new(code: &[u8], data: &[u8]) -> Self {
        Self {
            code: code.to_vec(),
            data: data.to_vec(),
            reads: Vec::new(),
            fail_at: None,
        }
    }
}

impl GuestMemory for TraceMemory {
    fn fetch(&mut self, address: u64, _: AccessContext) -> Result<u8, MemoryError> {
        self.code
            .get(address.wrapping_sub(CODE) as usize)
            .copied()
            .ok_or_else(|| MemoryError::Backend("fetch outside test code".into()))
    }

    fn read(&mut self, address: u64, _: AccessContext, out: &mut [u8]) -> Result<(), MemoryError> {
        self.reads.push((address, out.len()));
        if self.fail_at == Some(address) {
            return Err(MemoryError::Architectural(ArchitecturalFault {
                vector: 14,
                error_code: Some(0),
                linear_address: Some(address),
            }));
        }
        let offset = address.wrapping_sub(DATA) as usize;
        let source = self
            .data
            .get(offset..offset + out.len())
            .ok_or_else(|| MemoryError::Backend("read outside test data".into()))?;
        out.copy_from_slice(source);
        Ok(())
    }

    fn write(&mut self, _: u64, _: AccessContext, _: &[u8]) -> Result<(), MemoryError> {
        Err(MemoryError::Backend("unexpected write".into()))
    }

    fn mfence(&mut self, _: AccessContext) -> Result<(), MemoryError> {
        Ok(())
    }
}

fn create_state() -> LongModeState {
    let mut state = LongModeState::default();
    state.rip = CODE;
    state.xcr0 = Some(0b110);
    state.sse = Some(SseState {
        xmm: [[0; 16]; 16],
        ymm_hi: [[0; 16]; 16],
        mxcsr: 0x1f80,
    });
    state
}

fn vex(opcode: u8, bits: u32, modrm: u8) -> Vec<u8> {
    let p1 = if bits == 256 { 0x75 } else { 0x71 }; // pp=66, vvvv=1, L selects width
    vec![0xc4, 0xe2, p1, opcode, modrm]
}

fn dword(bytes: &[u8], lane: usize) -> i32 {
    i32::from_le_bytes(bytes[lane * 4..lane * 4 + 4].try_into().unwrap())
}

fn put_dword(bytes: &mut [u8; 16], lane: usize, value: i32) {
    bytes[lane * 4..lane * 4 + 4].copy_from_slice(&value.to_le_bytes());
}

fn oracle(opcode: u8, acc: i32, a: &[u8], b: &[u8], lane: usize) -> i32 {
    let sum = if opcode < 0x52 {
        let start = lane * 4;
        i64::from(acc)
            + (0..4)
                .map(|j| i64::from(a[start + j]) * i64::from(b[start + j] as i8))
                .sum::<i64>()
    } else {
        let start = lane * 4;
        i64::from(acc)
            + (0..2)
                .map(|j| {
                    let at = start + j * 2;
                    let lhs = i16::from_le_bytes([a[at], a[at + 1]]);
                    let rhs = i16::from_le_bytes([b[at], b[at + 1]]);
                    i64::from(lhs) * i64::from(rhs)
                })
                .sum::<i64>()
    };
    if matches!(opcode, 0x51 | 0x53) {
        sum.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
    } else {
        sum as i32
    }
}

#[test]
fn all_four_vex_vnni_forms_match_independent_oracle_and_zero_upper() {
    for bits in [128, 256] {
        let lanes = (bits / 32) as usize;
        for opcode in 0x50..=0x53 {
            let code = vex(opcode, bits, 0xc2);
            let mut state = create_state();
            let sse = state.sse.as_mut().unwrap();
            let mut accum = [[0u8; 16]; 2];
            let mut lhs = [[0u8; 16]; 2];
            let mut rhs = [[0u8; 16]; 2];
            for lane in 0..(lanes / 4).max(1) {
                for element in 0..4 {
                    put_dword(
                        &mut accum[lane],
                        element,
                        if element == 0 { 0 } else { i32::MAX - 3 },
                    );
                }
                if opcode < 0x52 {
                    for i in 0..16 {
                        lhs[lane][i] = 0xff - (i as u8);
                        rhs[lane][i] = [0x80, 0x7f, 0xff, 0x03][i % 4];
                    }
                } else {
                    // The first pair yields 2 * (i16::MIN * i16::MIN), exercising
                    // the dword overflow boundary independently of host arithmetic.
                    lhs[lane][..4].copy_from_slice(&[0x00, 0x80, 0x00, 0x80]);
                    rhs[lane][..4].copy_from_slice(&[0x00, 0x80, 0x00, 0x80]);
                    for i in 4..16 {
                        lhs[lane][i] = (i * 7) as u8;
                        rhs[lane][i] = (0xf0u8).wrapping_add(i as u8);
                    }
                }
            }
            sse.xmm[0] = accum[0];
            sse.xmm[1] = lhs[0];
            sse.xmm[2] = rhs[0];
            if bits == 256 {
                sse.ymm_hi[0] = accum[1];
                sse.ymm_hi[1] = lhs[1];
                sse.ymm_hi[2] = rhs[1];
            }
            let mut memory = TraceMemory::new(&code, &[]);
            assert_eq!(
                execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                StepOutcome::Advanced,
                "opcode {opcode:02x} bits {bits}"
            );
            let sse = state.sse.as_ref().unwrap();
            for lane in 0..if bits == 256 { 2 } else { 1 } {
                let dst = if lane == 0 {
                    &sse.xmm[0]
                } else {
                    &sse.ymm_hi[0]
                };
                let a = if lane == 0 { &lhs[0] } else { &lhs[1] };
                let b = if lane == 0 { &rhs[0] } else { &rhs[1] };
                let old = if lane == 0 { &accum[0] } else { &accum[1] };
                for element in 0..4 {
                    assert_eq!(
                        dword(dst, element),
                        oracle(opcode, dword(old, element), a, b, element),
                        "opcode {opcode:02x} bits {bits} vector lane {lane} dword {element}"
                    );
                }
            }
            if bits == 128 {
                assert_eq!(sse.ymm_hi[0], [0; 16]);
            }
        }
    }
}

#[test]
fn high_registers_aliases_memory_width_fault_atomicity_and_gate_precedence() {
    // VEX.R/B extend the destination/source to 8/10; vvvv names register 9.
    let high = [0xc4, 0x02, 0x31, 0x53, 0xc2];
    let mut state = create_state();
    state.sse.as_mut().unwrap().xmm[8] = [0; 16];
    state.sse.as_mut().unwrap().xmm[9] = [0; 16];
    state.sse.as_mut().unwrap().xmm[10] = [0; 16];
    // Set two signed word pairs to MIN*MIN; saturating result is INT_MAX.
    state.sse.as_mut().unwrap().xmm[9][..4].copy_from_slice(&[0, 0x80, 0, 0x80]);
    state.sse.as_mut().unwrap().xmm[10][..4].copy_from_slice(&[0, 0x80, 0, 0x80]);
    let decoded = long_decode::decode(
        &mut TraceMemory::new(&high, &[]),
        CODE,
        AccessContext::default(),
    )
    .unwrap();
    assert!(matches!(
        decoded.operation,
        Operation::Vpdpwssds {
            destination: 8,
            src1: 9,
            source: Sse3Source::Register(10),
            bits: 128
        }
    ));
    execute::step(
        &mut state,
        &mut TraceMemory::new(&high, &[]),
        AccessContext::default(),
    )
    .unwrap();
    assert_eq!(dword(&state.sse.as_ref().unwrap().xmm[8], 0), i32::MAX);
    assert_eq!(state.sse.as_ref().unwrap().ymm_hi[8], [0; 16]);

    // dst aliases src1: all operands are sampled before commit.
    let alias = [0xc4, 0xe2, 0x79, 0x52, 0xc2]; // dst=xmm0 aliases src1; src2=xmm2
    let mut state = create_state();
    state.sse.as_mut().unwrap().xmm[0] = [0xff; 16];
    state.sse.as_mut().unwrap().xmm[2][..4].copy_from_slice(&[0, 0x80, 0, 0x80]);
    execute::step(
        &mut state,
        &mut TraceMemory::new(&alias, &[]),
        AccessContext::default(),
    )
    .unwrap();
    assert_eq!(dword(&state.sse.as_ref().unwrap().xmm[0], 0), 65_535);

    // Destination also aliases r/m (src2) for representative byte and word forms.
    for opcode in [0x50, 0x52] {
        let alias_src2 = vex(opcode, 128, 0xc0);
        let mut state = create_state();
        let dst_and_src2 = [0x17; 16];
        let src1 = [0xff; 16];
        state.sse.as_mut().unwrap().xmm[0] = dst_and_src2;
        state.sse.as_mut().unwrap().xmm[1] = src1;
        execute::step(
            &mut state,
            &mut TraceMemory::new(&alias_src2, &[]),
            AccessContext::default(),
        )
        .unwrap();
        for element in 0..4 {
            assert_eq!(
                dword(&state.sse.as_ref().unwrap().xmm[0], element),
                oracle(
                    opcode,
                    dword(&dst_and_src2, element),
                    &src1,
                    &dst_and_src2,
                    element
                ),
                "opcode {opcode:02x} destination/src2 alias element {element}"
            );
        }
    }

    for opcode in 0x50..=0x53 {
        for bits in [128, 256] {
            let code = vex(opcode, bits, 0x00); // [rax]
            let lane_count = if bits == 256 { 2 } else { 1 };
            let expected_reads: Vec<_> = (0..lane_count)
                .map(|lane| (DATA + lane as u64 * 16, 16))
                .collect();
            let mut state = create_state();
            state.gpr[Register::Rax as usize] = DATA;
            let data: Vec<u8> = (0..32).map(|i| (i * 13 + 7) as u8).collect();
            let mut lhs = [[0u8; 16]; 2];
            let mut old = [[0u8; 16]; 2];
            for lane in 0..lane_count {
                for i in 0..16 {
                    lhs[lane][i] = (i * 19 + 3) as u8;
                }
                for element in 0..4 {
                    put_dword(
                        &mut old[lane],
                        element,
                        [17, -29, i32::MAX - 9, i32::MIN + 11][element],
                    );
                }
                state.sse.as_mut().unwrap().xmm[1] = lhs[0];
                state.sse.as_mut().unwrap().xmm[0] = old[0];
                if lane_count == 2 {
                    state.sse.as_mut().unwrap().ymm_hi[1] = lhs[1];
                    state.sse.as_mut().unwrap().ymm_hi[0] = old[1];
                }
            }
            let mut memory = TraceMemory::new(&code, &data);
            let result = execute::step(&mut state, &mut memory, AccessContext::default());
            assert!(
                matches!(result, Ok(StepOutcome::Advanced)),
                "opcode {opcode:02x} {bits}: {result:?}"
            );
            assert_eq!(
                memory.reads, expected_reads,
                "opcode {opcode:02x} exact {bits}-bit memory width"
            );
            let sse = state.sse.as_ref().unwrap();
            for lane in 0..lane_count {
                let got = if lane == 0 {
                    &sse.xmm[0]
                } else {
                    &sse.ymm_hi[0]
                };
                let rhs = &data[lane * 16..lane * 16 + 16];
                for element in 0..4 {
                    assert_eq!(
                        dword(got, element),
                        oracle(opcode, dword(&old[lane], element), &lhs[lane], rhs, element),
                        "opcode {opcode:02x} bits {bits} lane {lane} element {element}"
                    );
                }
            }

            let fault_address = DATA + if bits == 256 { 16 } else { 0 };
            let mut fault_state = create_state();
            fault_state.gpr[Register::Rax as usize] = DATA;
            fault_state.sse.as_mut().unwrap().xmm[0] = [0xa5; 16];
            fault_state.sse.as_mut().unwrap().ymm_hi[0] = [0x5a; 16];
            let before = fault_state.clone();
            let mut fault_mem = TraceMemory::new(&code, &data);
            fault_mem.fail_at = Some(fault_address);
            let outcome =
                execute::step(&mut fault_state, &mut fault_mem, AccessContext::default()).unwrap();
            assert!(
                matches!(outcome, StepOutcome::Fault(ref f) if f.vector == 14 && f.linear_address == Some(fault_address)),
                "opcode {opcode:02x} {bits}: {outcome:?}"
            );
            assert_eq!(
                fault_state, before,
                "opcode {opcode:02x} partial memory source cannot commit"
            );
            assert_eq!(
                fault_mem.reads, expected_reads,
                "opcode {opcode:02x} fault read sequence"
            );

            let mut gated = create_state();
            gated.xcr0 = Some(0b010); // missing YMM, checked before source access
            gated.gpr[Register::Rax as usize] = DATA;
            let mut gated_mem = TraceMemory::new(&code, &data);
            assert!(
                matches!(execute::step(&mut gated, &mut gated_mem, AccessContext::default()).unwrap(), StepOutcome::Fault(ref f) if f.vector == 6)
            );
            assert!(gated_mem.reads.is_empty());
        }
    }
}

#[test]
fn invalid_vnni_pp_and_w_forms_fault_before_memory_decode() {
    for opcode in 0x50..=0x53 {
        for p1 in [0x70, 0x72, 0x73, 0xf1] {
            // pp=none/F3/F2, or W=1 with pp=66
            let code = [0xc4, 0xe2, p1, opcode, 0x00];
            let error = long_decode::decode(
                &mut TraceMemory::new(&code, &[]),
                CODE,
                AccessContext::default(),
            )
            .unwrap_err();
            assert!(
                matches!(error, DecodeError::Invalid { .. }),
                "{code:02x?}: {error:?}"
            );
        }
    }
    // Opcode 51 in map 0F3A belongs to a separately rejected encoding family.
    let wrong_map = [0xc4, 0xe3, 0x71, 0x51, 0x00];
    assert!(matches!(
        long_decode::decode(
            &mut TraceMemory::new(&wrong_map, &[]),
            CODE,
            AccessContext::default()
        ),
        Err(DecodeError::Invalid { .. })
    ));
}

#[test]
fn full_width_vnni_memory_ranges_preflight_before_any_read() {
    // This 32-byte operand begins 16 bytes before the canonical hole. Both byte
    // and word VEX paths must reject it
    // before issuing even the first 16-byte read.
    const CROSSING: u64 = 0x0000_7fff_ffff_fff0;
    for opcode in 0x50..=0x53 {
        let code = vex(opcode, 256, 0x00); // ymm0, ymm1, [rax]
        let mut state = create_state();
        state.gpr[Register::Rax as usize] = CROSSING;
        let before = state.clone();
        let mut memory = TraceMemory::new(&code, &[0x5a; 32]);
        memory.fail_at = Some(CROSSING); // would #PF on the first read if range preflight were late
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 13),
            "opcode {opcode:02x}: {outcome:?}"
        );
        assert!(
            memory.reads.is_empty(),
            "opcode {opcode:02x}: {:?}",
            memory.reads
        );
        assert_eq!(
            state, before,
            "opcode {opcode:02x} canonical-range fault is atomic"
        );
    }
}
