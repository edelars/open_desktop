use od_isa::execute::{self, StepOutcome};
use od_isa::long_decode::{self, Operation, SseFpArithKind, SseFpMiscKind};
use od_isa::memory::ArchitecturalFault;
use od_isa::state::SseState;
use od_isa::{AccessContext, GuestMemory, LongModeState, MemoryError};

const CODE: u64 = 0x1000;
const DATA: u64 = 0x4000;

struct Mem {
    code: Vec<u8>,
    data: Vec<u8>,
    fault_at: Option<u64>,
    reads: Vec<(u64, usize)>,
}

impl Mem {
    fn new(code: &[u8]) -> Self {
        Self {
            code: code.to_vec(),
            data: vec![0; 0x1000],
            fault_at: None,
            reads: Vec::new(),
        }
    }
}

impl GuestMemory for Mem {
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
        let start = address
            .checked_sub(DATA)
            .ok_or(MemoryError::Backend("read below data".into()))? as usize;
        out.copy_from_slice(
            self.data
                .get(start..start + out.len())
                .ok_or(MemoryError::Backend("read outside data".into()))?,
        );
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
    state.sse = Some(SseState {
        xmm: [[0; 16]; 16],
        ymm_hi: [[0; 16]; 16],
        mxcsr: 0x1f80,
    });
    state
}

fn dwords(values: [f32; 4]) -> [u8; 16] {
    let mut out = [0; 16];
    for (i, value) in values.into_iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&value.to_bits().to_le_bytes());
    }
    out
}

fn get_dwords(bytes: &[u8; 16]) -> [f32; 4] {
    std::array::from_fn(|i| {
        f32::from_bits(u32::from_le_bytes(
            bytes[i * 4..i * 4 + 4].try_into().unwrap(),
        ))
    })
}

fn qwords(values: [f64; 2]) -> [u8; 16] {
    let mut out = [0; 16];
    for (i, value) in values.into_iter().enumerate() {
        out[i * 8..i * 8 + 8].copy_from_slice(&value.to_bits().to_le_bytes());
    }
    out
}

fn get_qwords(bytes: &[u8; 16]) -> [f64; 2] {
    std::array::from_fn(|i| {
        f64::from_bits(u64::from_le_bytes(
            bytes[i * 8..i * 8 + 8].try_into().unwrap(),
        ))
    })
}

#[test]
fn vaddsub_forms_decode_and_execute_all_widths_with_aliases_and_upper_zero() {
    for pp in [3, 1] {
        for wide in [false, true] {
            for w in [false, true] {
                let byte2 = 0x78 | (u8::from(w) << 7) | (u8::from(wide) << 2) | pp; // src1=xmm0, WIG
                let code = [0xc4, 0xe1, byte2, 0xd0, 0xc2]; // dest=xmm0 aliases src1, src2=xmm2
                let decoded =
                    long_decode::decode(&mut Mem::new(&code), CODE, AccessContext::default())
                        .unwrap();
                assert!(
                    matches!(decoded.operation, Operation::VexFpArith { kind: actual, shape, bits, .. }
                if actual == SseFpArithKind::AddSub && shape.is_packed() && bits == if wide { 256 } else { 128 })
                );
                let mut s = state();
                if pp == 3 {
                    s.sse.as_mut().unwrap().xmm[0] = dwords([10., 20., 30., 40.]);
                    s.sse.as_mut().unwrap().xmm[2] = dwords([1., 2., 3., 4.]);
                    s.sse.as_mut().unwrap().ymm_hi[0] = dwords([10., 20., 30., 40.]);
                    s.sse.as_mut().unwrap().ymm_hi[2] = dwords([1., 2., 3., 4.]);
                } else {
                    s.sse.as_mut().unwrap().xmm[0] = qwords([10., 20.]);
                    s.sse.as_mut().unwrap().xmm[2] = qwords([1., 2.]);
                    s.sse.as_mut().unwrap().ymm_hi[0] = qwords([30., 40.]);
                    s.sse.as_mut().unwrap().ymm_hi[2] = qwords([3., 4.]);
                }
                let mut mem = Mem::new(&code);
                assert!(matches!(
                    execute::step(&mut s, &mut mem, AccessContext::default()).unwrap(),
                    StepOutcome::Advanced
                ));
                if pp == 3 {
                    assert_eq!(
                        get_dwords(&s.sse.as_ref().unwrap().xmm[0]),
                        [9., 22., 27., 44.]
                    );
                    if wide {
                        assert_eq!(
                            get_dwords(&s.sse.as_ref().unwrap().ymm_hi[0]),
                            [9., 22., 27., 44.]
                        );
                    }
                } else {
                    assert_eq!(get_qwords(&s.sse.as_ref().unwrap().xmm[0]), [9., 22.]);
                    if wide {
                        assert_eq!(get_qwords(&s.sse.as_ref().unwrap().ymm_hi[0]), [27., 44.]);
                    }
                }
                if !wide {
                    assert_eq!(s.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
                }
            }
        }
    }

    let code = [0xc4, 0x41, 0x37, 0xd0, 0xc2]; // VADDSUBPS ymm8, ymm9, ymm10
    let mut s = state();
    s.xcr0 = Some(0b111);
    s.sse.as_mut().unwrap().xmm[9] = dwords([1., 2., 3., 4.]);
    s.sse.as_mut().unwrap().xmm[10] = dwords([5., 6., 7., 8.]);
    s.sse.as_mut().unwrap().ymm_hi[9] = dwords([10., 20., 30., 40.]);
    s.sse.as_mut().unwrap().ymm_hi[10] = dwords([1., 2., 3., 4.]);
    let mut mem = Mem::new(&code);
    assert!(matches!(
        execute::step(&mut s, &mut mem, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(
        get_dwords(&s.sse.as_ref().unwrap().xmm[8]),
        [-4., 8., -4., 12.]
    );
    assert_eq!(
        get_dwords(&s.sse.as_ref().unwrap().ymm_hi[8]),
        [9., 22., 27., 44.]
    );
}

#[test]
fn vdpps_128_256_and_high_register_memory_faults_are_atomic() {
    for wide in [false, true] {
        for w in [false, true] {
            let code = [
                0xc4,
                0xe3,
                0x79 | (u8::from(w) << 7) | (u8::from(wide) << 2),
                0x40,
                0xc2,
                0xff,
            ];
            let decoded =
                long_decode::decode(&mut Mem::new(&code), CODE, AccessContext::default()).unwrap();
            assert!(
                matches!(decoded.operation, Operation::VexFpMisc { kind: SseFpMiscKind::Dpps, bits, immediate: 0xff, .. }
            if bits == if wide { 256 } else { 128 })
            );
            let mut s = state();
            s.sse.as_mut().unwrap().xmm[0] = dwords([1., 2., 3., 4.]);
            s.sse.as_mut().unwrap().xmm[2] = dwords([5., 6., 7., 8.]);
            s.sse.as_mut().unwrap().ymm_hi[0] = dwords([1., 2., 3., 4.]);
            s.sse.as_mut().unwrap().ymm_hi[2] = dwords([5., 6., 7., 8.]);
            let mut mem = Mem::new(&code);
            assert!(matches!(
                execute::step(&mut s, &mut mem, AccessContext::default()).unwrap(),
                StepOutcome::Advanced
            ));
            assert_eq!(get_dwords(&s.sse.as_ref().unwrap().xmm[0]), [70.; 4]);
            if wide {
                assert_eq!(get_dwords(&s.sse.as_ref().unwrap().ymm_hi[0]), [70.; 4]);
            } else {
                assert_eq!(s.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
            }
        }
    }

    // YMM8 destination, YMM9 src1 and YMM10 memory source; faulting the high
    // 16-byte chunk must not commit either destination half.
    let code = [0xc4, 0x63, 0x35, 0x40, 0x00, 0xff];
    let mut s = state();
    s.xcr0 = Some(0b111);
    s.sse.as_mut().unwrap().xmm[8] = [0xa5; 16];
    s.sse.as_mut().unwrap().ymm_hi[8] = [0x5a; 16];
    s.gpr[od_isa::Register::Rax as usize] = DATA;
    let before = s.clone();
    let mut mem = Mem::new(&code);
    mem.fault_at = Some(DATA + 16);
    let outcome = execute::step(&mut s, &mut mem, AccessContext::default()).unwrap();
    assert!(
        matches!(outcome, StepOutcome::Fault(ref f) if f.vector == 14),
        "{outcome:?}"
    );
    assert_eq!(
        s.sse.as_ref().unwrap().xmm[8],
        before.sse.as_ref().unwrap().xmm[8]
    );
    assert_eq!(
        s.sse.as_ref().unwrap().ymm_hi[8],
        before.sse.as_ref().unwrap().ymm_hi[8]
    );
    assert_eq!(mem.reads, [(DATA, 16), (DATA + 16, 16)]);
}

#[test]
fn vdpps_imm8_matrix_and_ymm_pre_exception_priority_span_both_halves() {
    let first = [[1., 2., 3., 4.], [17., 19., 23., 29.]];
    let second = [[5., 7., 11., 13.], [31., 37., 41., 43.]];
    for immediate in 0u8..=u8::MAX {
        for wide in [false, true] {
            let code = [
                0xc4,
                0xe3,
                0x79 | (u8::from(wide) << 2),
                0x40,
                0xc2,
                immediate,
            ];
            let mut s = state();
            for half in 0..if wide { 2 } else { 1 } {
                s.sse.as_mut().unwrap().xmm[0] = dwords(first[0]);
                s.sse.as_mut().unwrap().xmm[2] = dwords(second[0]);
                if half == 1 {
                    s.sse.as_mut().unwrap().ymm_hi[0] = dwords(first[1]);
                    s.sse.as_mut().unwrap().ymm_hi[2] = dwords(second[1]);
                }
            }
            let mut mem = Mem::new(&code);
            assert!(matches!(
                execute::step(&mut s, &mut mem, AccessContext::default()).unwrap(),
                StepOutcome::Advanced
            ));
            for half in 0..if wide { 2 } else { 1 } {
                let products: [f32; 4] = std::array::from_fn(|i| {
                    if immediate & (1 << (i + 4)) != 0 {
                        first[half][i] * second[half][i]
                    } else {
                        0.
                    }
                });
                let total = products.into_iter().sum::<f32>();
                let expected: [f32; 4] =
                    std::array::from_fn(|i| if immediate & (1 << i) != 0 { total } else { 0. });
                let actual = if half == 0 {
                    &s.sse.as_ref().unwrap().xmm[0]
                } else {
                    &s.sse.as_ref().unwrap().ymm_hi[0]
                };
                assert_eq!(
                    get_dwords(actual),
                    expected,
                    "imm={immediate:02x} half={half}"
                );
            }
        }
    }

    // The public control-register profile is required to deliver #XM and
    // commit MXCSR sticky flags on a real interpreter step.
    let code = [0xc4, 0xe3, 0x7d, 0x40, 0xc2, 0x11];
    let mut s = state();
    s.activity = Some(od_isa::CpuActivity::Running);
    s.sti_shadow = Some(od_isa::StiShadow::Clear);
    s.cr4 = Some((1 << 5) | (1 << 9) | (1 << 10) | (1 << 18));
    s.xcr0 = Some(0b111);
    s.sse.as_mut().unwrap().mxcsr = 0x1f80 & !((1 << 7) | (1 << 10));
    s.sse.as_mut().unwrap().xmm[0] = dwords([3.0e38, 0., 0., 0.]);
    s.sse.as_mut().unwrap().xmm[2] = dwords([2., 0., 0., 0.]);
    s.sse.as_mut().unwrap().ymm_hi[0] = dwords([f32::from_bits(0x7f80_0001), 0., 0., 0.]);
    s.sse.as_mut().unwrap().ymm_hi[2] = dwords([1., 0., 0., 0.]);
    let before_low = s.sse.as_ref().unwrap().xmm[0];
    let before_high = s.sse.as_ref().unwrap().ymm_hi[0];
    let mut mem = Mem::new(&code);
    let result = execute::run_with_cpuid_profile(
        &mut s,
        &mut mem,
        execute::RunConfig {
            instruction_budget: 1,
            stop_rip: None,
            context: AccessContext::default(),
        },
        &od_isa::cpuid::CpuidProfile::OdX8664V2Windows,
        || false,
    );
    assert!(
        matches!(result.exit, execute::RunExit::Fault(ref f) if f.vector == 19),
        "{result:?}"
    );
    assert_eq!(result.instructions_executed, 0);
    assert_eq!(s.sse.as_ref().unwrap().mxcsr & 0x3f, 1);
    assert_eq!(s.sse.as_ref().unwrap().xmm[0], before_low);
    assert_eq!(s.sse.as_ref().unwrap().ymm_hi[0], before_high);
}

#[test]
fn vaddsub_rejects_wrong_pp_and_vdpps_invalid_pp_before_memory_access() {
    for code in [
        [0xc4, 0xe1, 0x78, 0xd0, 0x05], // VADDSUBPS requires F2 or 66
        [0xc4, 0xe3, 0x7b, 0x40, 0x05], // VDPPS requires 66
    ] {
        assert!(matches!(
            long_decode::decode(&mut Mem::new(&code), CODE, AccessContext::default()),
            Err(long_decode::DecodeError::Invalid { .. })
        ));
    }
}
