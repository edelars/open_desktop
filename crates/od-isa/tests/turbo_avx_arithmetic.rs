//! Directed VEX floating-point arithmetic matrix: exact encodings, lane
//! results, scalar merge behavior, and memory operand transaction boundaries.

use od_isa::execute::{self, StepOutcome};
use od_isa::memory::ArchitecturalFault;
use od_isa::state::SseState;
use od_isa::{AccessContext, GuestMemory, LongModeState, MemoryError, Register};

const CODE: u64 = 0x10000;
const DATA: u64 = 0x20000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Op {
    Add,
    Sub,
    Mul,
    Div,
    Sqrt,
    Min,
    Max,
}

impl Op {
    fn opcode(self) -> u8 {
        match self {
            Self::Add => 0x58,
            Self::Sub => 0x5c,
            Self::Mul => 0x59,
            Self::Div => 0x5e,
            Self::Sqrt => 0x51,
            Self::Min => 0x5d,
            Self::Max => 0x5f,
        }
    }

    fn apply32(self, a: f32, b: f32) -> f32 {
        match self {
            Self::Add => a + b,
            Self::Sub => a - b,
            Self::Mul => a * b,
            Self::Div => a / b,
            Self::Sqrt => b.sqrt(),
            Self::Min => a.min(b),
            Self::Max => a.max(b),
        }
    }

    fn apply64(self, a: f64, b: f64) -> f64 {
        match self {
            Self::Add => a + b,
            Self::Sub => a - b,
            Self::Mul => a * b,
            Self::Div => a / b,
            Self::Sqrt => b.sqrt(),
            Self::Min => a.min(b),
            Self::Max => a.max(b),
        }
    }
}

fn make_state() -> LongModeState {
    let mut state = LongModeState::default();
    state.rip = CODE;
    state.sse = Some(SseState {
        xmm: [[0; 16]; 16],
        ymm_hi: [[0; 16]; 16],
        mxcsr: 0x1f80,
    });
    state
}

fn fp_profile_state() -> LongModeState {
    let mut state = make_state();
    state.activity = Some(od_isa::CpuActivity::Running);
    state.sti_shadow = Some(od_isa::StiShadow::Clear);
    state.cr4 = Some((1 << 5) | (1 << 9) | (1 << 10) | (1 << 18));
    state.xcr0 = Some(0b111);
    state
}

fn run_fp(state: &mut LongModeState, memory: &mut FlatMemory) -> od_isa::execute::RunResult {
    execute::run_with_cpuid_profile(
        state,
        memory,
        execute::RunConfig {
            instruction_budget: 1,
            stop_rip: None,
            context: AccessContext::default(),
        },
        &od_isa::cpuid::CpuidProfile::OdX8664V2Windows,
        || false,
    )
}

fn code(op: Op, pp: u8, l: bool, packed_sqrt_reserved: bool, rm: u8) -> Vec<u8> {
    let vvvv = if packed_sqrt_reserved { 0xf8 } else { 0xf0 };
    vec![0xc5, vvvv | (u8::from(l) << 2) | pp, op.opcode(), 0xc0 | rm]
}

fn c4_code(op: Op, pp: u8, l: bool, w: bool, dst: u8, src1: Option<u8>, rm: u8) -> Vec<u8> {
    let r_inv = if dst & 8 == 0 { 0x80 } else { 0 };
    let x_inv = 0x40;
    let b_inv = if rm & 8 == 0 { 0x20 } else { 0 };
    let vvvv = src1.map_or(0x78, |reg| ((!reg) & 0x0f) << 3);
    vec![
        0xc4,
        r_inv | x_inv | b_inv | 1,
        (u8::from(w) << 7) | vvvv | (u8::from(l) << 2) | pp,
        op.opcode(),
        0xc0 | ((dst & 7) << 3) | (rm & 7),
    ]
}

fn put32(xmm: &mut [u8; 16], lane: usize, value: f32) {
    xmm[lane * 4..lane * 4 + 4].copy_from_slice(&value.to_bits().to_le_bytes());
}

fn get32(xmm: &[u8; 16], lane: usize) -> f32 {
    f32::from_bits(u32::from_le_bytes(
        xmm[lane * 4..lane * 4 + 4].try_into().unwrap(),
    ))
}

fn put64(xmm: &mut [u8; 16], lane: usize, value: f64) {
    xmm[lane * 8..lane * 8 + 8].copy_from_slice(&value.to_bits().to_le_bytes());
}

fn get64(xmm: &[u8; 16], lane: usize) -> f64 {
    f64::from_bits(u64::from_le_bytes(
        xmm[lane * 8..lane * 8 + 8].try_into().unwrap(),
    ))
}

fn put_bits(state: &mut LongModeState, reg: usize, width: usize, lane: usize, bits: u64) {
    let sse = state.sse.as_mut().unwrap();
    let (bytes, local_lane) = if width == 4 {
        if lane < 4 {
            (&mut sse.xmm[reg], lane)
        } else {
            (&mut sse.ymm_hi[reg], lane - 4)
        }
    } else if lane < 2 {
        (&mut sse.xmm[reg], lane)
    } else {
        (&mut sse.ymm_hi[reg], lane - 2)
    };
    let start = local_lane * width;
    bytes[start..start + width].copy_from_slice(&bits.to_le_bytes()[..width]);
}

fn get_bits(state: &LongModeState, reg: usize, width: usize, lane: usize) -> u64 {
    let sse = state.sse.as_ref().unwrap();
    let (bytes, local_lane) = if width == 4 {
        if lane < 4 {
            (&sse.xmm[reg], lane)
        } else {
            (&sse.ymm_hi[reg], lane - 4)
        }
    } else if lane < 2 {
        (&sse.xmm[reg], lane)
    } else {
        (&sse.ymm_hi[reg], lane - 2)
    };
    let start = local_lane * width;
    if width == 4 {
        u32::from_le_bytes(bytes[start..start + 4].try_into().unwrap()) as u64
    } else {
        u64::from_le_bytes(bytes[start..start + 8].try_into().unwrap())
    }
}

#[test]
fn a7_3_vex_fp_arithmetic_real_bytes_cover_packed_and_scalar_forms() {
    let ops = [
        Op::Add,
        Op::Sub,
        Op::Mul,
        Op::Div,
        Op::Sqrt,
        Op::Min,
        Op::Max,
    ];
    let a32 = [18.0, 14.0, 30.0, 50.0, 42.0, 36.0, 24.0, 16.0];
    let b32 = [3.0, 2.0, 5.0, 10.0, 6.0, 4.0, 3.0, 2.0];
    let a64 = [18.0, 30.0, 42.0, 24.0];
    let b64 = [3.0, 5.0, 6.0, 3.0];

    for op in ops {
        for (pp, is_double) in [(0, false), (1, true)] {
            for l in [false, true] {
                let bytes = code(op, pp, l, op == Op::Sqrt, 2);
                let mut state = make_state();
                let sse = state.sse.as_mut().unwrap();
                sse.xmm[0] = [0x97; 16];
                sse.ymm_hi[0] = [0x82; 16];
                if is_double {
                    for lane in 0..2 {
                        put64(&mut sse.xmm[1], lane, a64[lane]);
                        put64(&mut sse.xmm[2], lane, b64[lane]);
                    }
                    if l {
                        for lane in 0..2 {
                            put64(&mut sse.ymm_hi[1], lane, a64[lane + 2]);
                            put64(&mut sse.ymm_hi[2], lane, b64[lane + 2]);
                        }
                    }
                } else {
                    for lane in 0..4 {
                        put32(&mut sse.xmm[1], lane, a32[lane]);
                        put32(&mut sse.xmm[2], lane, b32[lane]);
                    }
                    if l {
                        for lane in 0..4 {
                            put32(&mut sse.ymm_hi[1], lane, a32[lane + 4]);
                            put32(&mut sse.ymm_hi[2], lane, b32[lane + 4]);
                        }
                    }
                }
                let mut memory = FlatMemory::new(&bytes, None);
                assert!(
                    matches!(
                        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                        StepOutcome::Advanced
                    ),
                    "{op:?} pp={pp} L={l}: {bytes:02x?}"
                );
                if !l {
                    assert_eq!(
                        state.sse.as_ref().unwrap().ymm_hi[0],
                        [0; 16],
                        "{op:?} packed L=0 must clear a nonzero destination high half"
                    );
                }

                if is_double {
                    let lanes = if l { 4 } else { 2 };
                    for lane in 0..lanes {
                        let lhs = a64[lane];
                        let rhs = b64[lane];
                        let actual = if lane < 2 {
                            get64(&state.sse.as_ref().unwrap().xmm[0], lane)
                        } else {
                            get64(&state.sse.as_ref().unwrap().ymm_hi[0], lane - 2)
                        };
                        assert_eq!(actual, op.apply64(lhs, rhs), "{op:?} PD lane={lane} L={l}");
                    }
                    if l {
                        for lane in 0..2 {
                            assert_eq!(
                                get64(&state.sse.as_ref().unwrap().ymm_hi[0], lane),
                                op.apply64(a64[lane + 2], b64[lane + 2]),
                                "{op:?} YMM PD high lane={lane}"
                            );
                        }
                    } else {
                        assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
                    }
                } else {
                    let lanes = if l { 8 } else { 4 };
                    for lane in 0..lanes {
                        let lhs = a32[lane];
                        let rhs = b32[lane];
                        let actual = if lane < 4 {
                            get32(&state.sse.as_ref().unwrap().xmm[0], lane)
                        } else {
                            get32(&state.sse.as_ref().unwrap().ymm_hi[0], lane - 4)
                        };
                        assert_eq!(actual, op.apply32(lhs, rhs), "{op:?} PS lane={lane} L={l}");
                    }
                    if !l {
                        assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
                    }
                }
            }
        }

        for (pp, is_double) in [(2, false), (3, true)] {
            let bytes = code(op, pp, false, false, 2);
            let mut state = make_state();
            let sse = state.sse.as_mut().unwrap();
            sse.xmm[1] = [0xa5; 16];
            sse.xmm[2] = [0x5a; 16];
            if is_double {
                put64(&mut sse.xmm[1], 0, 18.0);
                put64(&mut sse.xmm[2], 0, 3.0);
                put64(&mut sse.xmm[1], 1, 91.0);
                put64(&mut sse.xmm[2], 1, 7.0);
            } else {
                put32(&mut sse.xmm[1], 0, 18.0);
                put32(&mut sse.xmm[2], 0, 3.0);
                for lane in 1..4 {
                    put32(&mut sse.xmm[1], lane, 80.0 + lane as f32);
                    put32(&mut sse.xmm[2], lane, 7.0 + lane as f32);
                }
            }
            sse.ymm_hi[0] = [0xcc; 16];
            let mut memory = FlatMemory::new(&bytes, None);
            assert!(
                matches!(
                    execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                    StepOutcome::Advanced
                ),
                "{op:?} scalar pp={pp}: {bytes:02x?}"
            );
            let result = state.sse.as_ref().unwrap();
            if is_double {
                assert_eq!(get64(&result.xmm[0], 0), op.apply64(18.0, 3.0), "{op:?} SD");
                assert_eq!(get64(&result.xmm[0], 1), 91.0, "{op:?} SD merge");
            } else {
                assert_eq!(get32(&result.xmm[0], 0), op.apply32(18.0, 3.0), "{op:?} SS");
                for lane in 1..4 {
                    assert_eq!(
                        get32(&result.xmm[0], lane),
                        80.0 + lane as f32,
                        "{op:?} SS merge lane={lane}"
                    );
                }
            }
            assert_eq!(result.ymm_hi[0], [0; 16], "{op:?} scalar upper zero");
        }
    }
}

#[derive(Clone)]
struct FlatMemory {
    code: Vec<u8>,
    data: Vec<u8>,
    reads: Vec<(u64, usize)>,
    fail_at: Option<u64>,
}

impl FlatMemory {
    fn new(code: &[u8], fail_at: Option<u64>) -> Self {
        Self {
            code: code.to_vec(),
            data: vec![0; 64],
            reads: Vec::new(),
            fail_at,
        }
    }
}

impl GuestMemory for FlatMemory {
    fn fetch(&mut self, address: u64, _: AccessContext) -> Result<u8, MemoryError> {
        self.code
            .get(address.wrapping_sub(CODE) as usize)
            .copied()
            .ok_or_else(|| MemoryError::Backend("fetch outside test code".into()))
    }
    fn read(&mut self, address: u64, _: AccessContext, out: &mut [u8]) -> Result<(), MemoryError> {
        self.reads.push((address, out.len()));
        if let Some(fault) = self
            .fail_at
            .filter(|fault| address <= *fault && *fault < address + out.len() as u64)
        {
            return Err(MemoryError::Architectural(ArchitecturalFault {
                vector: 14,
                error_code: Some(0),
                linear_address: Some(fault),
            }));
        }
        let start = address
            .checked_sub(DATA)
            .ok_or_else(|| MemoryError::Backend("read below data".into()))?
            as usize;
        out.copy_from_slice(
            self.data
                .get(start..start + out.len())
                .ok_or_else(|| MemoryError::Backend("read outside data".into()))?,
        );
        Ok(())
    }
    fn write(&mut self, _: u64, _: AccessContext, _: &[u8]) -> Result<(), MemoryError> {
        Err(MemoryError::Backend("unexpected test write".into()))
    }
    fn mfence(&mut self, _: AccessContext) -> Result<(), MemoryError> {
        Ok(())
    }
}

#[test]
fn a7_3_vex_fp_arithmetic_memory_widths_and_page_faults_are_atomic() {
    for op in [
        Op::Add,
        Op::Sub,
        Op::Mul,
        Op::Div,
        Op::Sqrt,
        Op::Min,
        Op::Max,
    ] {
        for (pp, scalar_width) in [(0, 4), (1, 8), (2, 4), (3, 8)] {
            for l in [false, true] {
                if pp >= 2 && l {
                    continue;
                }
                let width = if pp >= 2 {
                    scalar_width
                } else if l {
                    32
                } else {
                    16
                };
                let mut bytes = code(op, pp, l, op == Op::Sqrt && pp < 2, 0);
                *bytes.last_mut().unwrap() = 0x00; // [rax], ModRM.reg = 0
                let mut state = make_state();
                state.gpr[Register::Rax as usize] = DATA;
                state.sse.as_mut().unwrap().xmm[0] = [0x91; 16];
                state.sse.as_mut().unwrap().ymm_hi[0] = [0x82; 16];
                let before_xmm = state.sse.as_ref().unwrap().xmm[0];
                let before_hi = state.sse.as_ref().unwrap().ymm_hi[0];
                let mut memory = FlatMemory::new(&bytes, None);
                assert!(
                    matches!(
                        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                        StepOutcome::Advanced
                    ),
                    "{op:?} pp={pp} L={l}"
                );
                if l {
                    assert_ne!(
                        state.sse.as_ref().unwrap().ymm_hi[0],
                        before_hi,
                        "{op:?} memory L=1 must replace the nonzero destination high half"
                    );
                } else {
                    assert_eq!(
                        state.sse.as_ref().unwrap().ymm_hi[0],
                        [0; 16],
                        "{op:?} memory L=0 must clear a nonzero destination high half"
                    );
                }
                let expected_reads = if width == 32 {
                    vec![(DATA, 16), (DATA + 16, 16)]
                } else {
                    vec![(DATA, width)]
                };
                assert_eq!(
                    memory.reads, expected_reads,
                    "{op:?} pp={pp} L={l} exact read width"
                );

                let mut state = make_state();
                state.gpr[Register::Rax as usize] = DATA;
                state.sse.as_mut().unwrap().xmm[0] = before_xmm;
                state.sse.as_mut().unwrap().ymm_hi[0] = before_hi;
                let snapshot_xmm = state.sse.as_ref().unwrap().xmm[0];
                let snapshot_hi = state.sse.as_ref().unwrap().ymm_hi[0];
                let mut memory = FlatMemory::new(&bytes, Some(DATA + width as u64 - 1));
                let outcome =
                    execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
                assert!(
                    matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 14),
                    "{op:?} pp={pp} L={l} expected #PF, got {outcome:?}"
                );
                assert_eq!(
                    memory.reads, expected_reads,
                    "{op:?} pp={pp} L={l} fault read width"
                );
                assert_eq!(state.rip, CODE, "{op:?} pp={pp} L={l} RIP committed on #PF");
                assert_eq!(
                    state.sse.as_ref().unwrap().xmm[0],
                    snapshot_xmm,
                    "{op:?} pp={pp} L={l} XMM committed on #PF"
                );
                assert_eq!(
                    state.sse.as_ref().unwrap().ymm_hi[0],
                    snapshot_hi,
                    "{op:?} pp={pp} L={l} YMM committed on #PF"
                );
            }
        }
    }
}

#[test]
fn a7_3_vex_fp_arithmetic_xcr0_gate_precedes_memory_access() {
    let bytes = [0xc5, 0xfc, 0x58, 0x00]; // VADDPS ymm0,[rax], XCR0.YMM absent
    let mut state = make_state();
    state.xcr0 = Some(0b001);
    state.gpr[Register::Rax as usize] = DATA;
    state.sse.as_mut().unwrap().xmm[0] = [0x91; 16];
    state.sse.as_mut().unwrap().ymm_hi[0] = [0x82; 16];
    let before = state.clone();
    let mut memory = FlatMemory::new(&bytes, None);

    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(
        matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6),
        "{outcome:?}"
    );
    assert_eq!(state, before, "#UD must not commit architectural state");
    assert!(
        memory.reads.is_empty(),
        "XCR0 #UD must precede operand reads"
    );
}

#[test]
fn a7_3_vex_fp_arithmetic_c4_wig_high_registers_and_aliases() {
    let ops = [
        Op::Add,
        Op::Sub,
        Op::Mul,
        Op::Div,
        Op::Sqrt,
        Op::Min,
        Op::Max,
    ];
    let aliases = [
        (9usize, 10usize, 11usize),
        (9, 9, 11),
        (9, 10, 9),
        (9, 10, 10),
    ];
    for op in ops {
        for (pp, width) in [(0, 4), (1, 8), (2, 4), (3, 8)] {
            for l in [false, true] {
                if pp >= 2 && l {
                    continue;
                }
                let lanes = if pp >= 2 {
                    1
                } else if width == 4 {
                    if l { 8 } else { 4 }
                } else if l {
                    4
                } else {
                    2
                };
                for w in [false, true] {
                    for &(dst, src1, rm) in &aliases {
                        let bytes = c4_code(
                            op,
                            pp,
                            l,
                            w,
                            dst as u8,
                            (op != Op::Sqrt || pp >= 2).then_some(src1 as u8),
                            rm as u8,
                        );
                        let mut state = make_state();
                        state.sse.as_mut().unwrap().xmm[dst] = [0xa5; 16];
                        state.sse.as_mut().unwrap().ymm_hi[dst] = [0x5a; 16];
                        let mut lhs = Vec::new();
                        let mut rhs = Vec::new();
                        for lane in 0..lanes {
                            let mut a = if width == 4 {
                                (40 + lane) as f64
                            } else {
                                (400 + lane) as f64
                            };
                            let b = if width == 4 {
                                ((lane + 2) * (lane + 2)) as f64
                            } else {
                                ((lane + 3) * (lane + 3)) as f64
                            };
                            if src1 == rm {
                                a = b;
                            }
                            let (a_bits, b_bits) = if width == 4 {
                                ((a as f32).to_bits() as u64, (b as f32).to_bits() as u64)
                            } else {
                                (a.to_bits(), b.to_bits())
                            };
                            lhs.push(a_bits);
                            rhs.push(b_bits);
                            put_bits(&mut state, src1, width, lane, a_bits);
                            put_bits(&mut state, rm, width, lane, b_bits);
                        }
                        if pp >= 2 {
                            let merge_lanes = if width == 4 { 4 } else { 2 };
                            for lane in 1..merge_lanes {
                                let value = if width == 4 {
                                    ((90 + lane) as f32).to_bits() as u64
                                } else {
                                    ((900 + lane) as f64).to_bits()
                                };
                                put_bits(&mut state, src1, width, lane, value);
                            }
                            let source_merge = state.sse.as_ref().unwrap().xmm[src1];
                            let mut memory = FlatMemory::new(&bytes, None);
                            let outcome =
                                execute::step(&mut state, &mut memory, AccessContext::default())
                                    .unwrap();
                            assert!(
                                matches!(outcome, StepOutcome::Advanced),
                                "{op:?} scalar C4 {bytes:02x?}: {outcome:?}"
                            );
                            let expected = if width == 4 {
                                op.apply32(
                                    f32::from_bits(lhs[0] as u32),
                                    f32::from_bits(rhs[0] as u32),
                                )
                                .to_bits() as u64
                            } else {
                                op.apply64(f64::from_bits(lhs[0]), f64::from_bits(rhs[0]))
                                    .to_bits()
                            };
                            assert_eq!(
                                get_bits(&state, dst, width, 0),
                                expected,
                                "{op:?} scalar C4 result W={w} alias=({dst},{src1},{rm})"
                            );
                            let merge_start = width;
                            assert_eq!(
                                &state.sse.as_ref().unwrap().xmm[dst][merge_start..],
                                &source_merge[merge_start..],
                                "{op:?} scalar C4 merge alias=({dst},{src1},{rm})"
                            );
                            assert_eq!(
                                state.sse.as_ref().unwrap().ymm_hi[dst],
                                [0; 16],
                                "{op:?} scalar C4 upper zeroing"
                            );
                            continue;
                        }
                        let mut memory = FlatMemory::new(&bytes, None);
                        let outcome =
                            execute::step(&mut state, &mut memory, AccessContext::default())
                                .unwrap();
                        assert!(
                            matches!(outcome, StepOutcome::Advanced),
                            "{op:?} pp={pp} L={l} W={w} alias=({dst},{src1},{rm}) bytes={bytes:02x?}: {outcome:?}"
                        );
                        for lane in 0..lanes {
                            let expected = if width == 4 {
                                (op.apply32(
                                    f32::from_bits(lhs[lane] as u32),
                                    f32::from_bits(rhs[lane] as u32),
                                ))
                                .to_bits() as u64
                            } else {
                                op.apply64(f64::from_bits(lhs[lane]), f64::from_bits(rhs[lane]))
                                    .to_bits()
                            };
                            assert_eq!(
                                get_bits(&state, dst, width, lane),
                                expected,
                                "{op:?} pp={pp} L={l} W={w} alias=({dst},{src1},{rm}) lane={lane}"
                            );
                        }
                        if !l {
                            assert_eq!(
                                state.sse.as_ref().unwrap().ymm_hi[dst],
                                [0; 16],
                                "{op:?} L=0 high register zeroing"
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn a7_3_vmin_vmax_nan_zero_and_unmasked_ie_cover_every_shape() {
    let special32: [(u32, u32, u32, bool, &str); 6] = [
        (0x0000_0000, 0x8000_0000, 0x8000_0000, false, "+0,-0"),
        (0x8000_0000, 0x0000_0000, 0x0000_0000, false, "-0,+0"),
        (0x7fc0_1234, 0x3f80_0000, 0x3f80_0000, true, "qnan,number"),
        (0x3f80_0000, 0x7fc0_5678, 0x7fc0_5678, true, "number,qnan"),
        (0x7f80_1234, 0x4000_0000, 0x4000_0000, true, "snan,number"),
        (0x4000_0000, 0x7f80_5678, 0x7f80_5678, true, "number,snan"),
    ];
    let special64: [(u64, u64, u64, bool, &str); 6] = [
        (
            0x0000_0000_0000_0000,
            0x8000_0000_0000_0000,
            0x8000_0000_0000_0000,
            false,
            "+0,-0",
        ),
        (
            0x8000_0000_0000_0000,
            0x0000_0000_0000_0000,
            0x0000_0000_0000_0000,
            false,
            "-0,+0",
        ),
        (
            0x7ff8_0000_0000_1234,
            0x3ff0_0000_0000_0000,
            0x3ff0_0000_0000_0000,
            true,
            "qnan,number",
        ),
        (
            0x3ff0_0000_0000_0000,
            0x7ff8_0000_0000_5678,
            0x7ff8_0000_0000_5678,
            true,
            "number,qnan",
        ),
        (
            0x7ff0_0000_0000_1234,
            0x4000_0000_0000_0000,
            0x4000_0000_0000_0000,
            true,
            "snan,number",
        ),
        (
            0x4000_0000_0000_0000,
            0x7ff0_0000_0000_5678,
            0x7ff0_0000_0000_5678,
            true,
            "number,snan",
        ),
    ];

    for op in [Op::Min, Op::Max] {
        for (pp, width) in [(0, 4), (1, 8), (2, 4), (3, 8)] {
            for l in [false, true] {
                if pp >= 2 && l {
                    continue;
                }
                let lanes = if pp >= 2 {
                    1
                } else if width == 4 {
                    if l { 8 } else { 4 }
                } else if l {
                    4
                } else {
                    2
                };
                let cases: Vec<(u64, u64, u64, bool, &str)> = if width == 4 {
                    special32
                        .iter()
                        .map(|&(a, b, c, d, e)| (a as u64, b as u64, c as u64, d, e))
                        .collect()
                } else {
                    special64.iter().copied().collect()
                };
                for &(left, right, expected, invalid, label) in &cases {
                    for masked in [true, false] {
                        let bytes = c4_code(op, pp, l, false, 9, Some(10), 11);
                        let mut state = fp_profile_state();
                        state.sse.as_mut().unwrap().mxcsr =
                            0x1f80 & if masked { u32::MAX } else { !(1 << 7) };
                        state.sse.as_mut().unwrap().xmm[9] = [0xa5; 16];
                        state.sse.as_mut().unwrap().ymm_hi[9] = [0x5a; 16];
                        for lane in 0..lanes {
                            put_bits(&mut state, 10, width, lane, left);
                            put_bits(&mut state, 11, width, lane, right);
                        }
                        let merge = state.sse.as_ref().unwrap().xmm[10];
                        let before_dst = state.sse.as_ref().unwrap().xmm[9];
                        let before_hi = state.sse.as_ref().unwrap().ymm_hi[9];
                        let mut memory = FlatMemory::new(&bytes, None);
                        let result = run_fp(&mut state, &mut memory);
                        let context = format!("{op:?} pp={pp} L={l} masked={masked} case={label}");
                        if invalid && !masked {
                            assert!(
                                matches!(result.exit, execute::RunExit::Fault(ref fault) if fault.vector == 19),
                                "{context}: {result:?}"
                            );
                            assert_eq!(result.instructions_executed, 0, "{context}");
                            assert_eq!(state.rip, CODE, "{context} RIP committed");
                            assert_eq!(
                                state.sse.as_ref().unwrap().xmm[9],
                                before_dst,
                                "{context} XMM committed"
                            );
                            assert_eq!(
                                state.sse.as_ref().unwrap().ymm_hi[9],
                                before_hi,
                                "{context} YMM committed"
                            );
                            assert_eq!(
                                state.sse.as_ref().unwrap().mxcsr & 0x3f,
                                1,
                                "{context} invalid sticky status"
                            );
                        } else {
                            assert!(
                                matches!(result.exit, execute::RunExit::InstructionBudgetExhausted),
                                "{context}: {result:?}"
                            );
                            assert_eq!(state.rip, CODE + 5, "{context}");
                            assert_eq!(
                                state.sse.as_ref().unwrap().mxcsr & 1,
                                u32::from(invalid),
                                "{context} IE status"
                            );
                            for lane in 0..lanes {
                                assert_eq!(
                                    get_bits(&state, 9, width, lane),
                                    expected,
                                    "{context} result lane={lane}"
                                );
                            }
                            if pp >= 2 {
                                let merge_start = width;
                                assert_eq!(
                                    &state.sse.as_ref().unwrap().xmm[9][merge_start..],
                                    &merge[merge_start..],
                                    "{context} scalar src1 merge"
                                );
                            }
                            if !l {
                                assert_eq!(
                                    state.sse.as_ref().unwrap().ymm_hi[9],
                                    [0; 16],
                                    "{context} high zero"
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn a7_3_vmin_vmax_unmasked_priority_aggregates_across_ymm_halves() {
    for op in [Op::Min, Op::Max] {
        for (pp, width) in [(0, 4), (1, 8)] {
            for snan_in_high in [false, true] {
                let lanes = if width == 4 { 8 } else { 4 };
                let bytes = c4_code(op, pp, true, false, 9, Some(10), 11);
                let mut state = fp_profile_state();
                state.sse.as_mut().unwrap().mxcsr = 0x1f80 & !(1 << 7) & !(1 << 8);
                state.sse.as_mut().unwrap().xmm[9] = [0xa5; 16];
                state.sse.as_mut().unwrap().ymm_hi[9] = [0x5a; 16];
                for lane in 0..lanes {
                    put_bits(
                        &mut state,
                        10,
                        width,
                        lane,
                        if width == 4 {
                            0x3f80_0000
                        } else {
                            0x3ff0_0000_0000_0000
                        },
                    );
                    put_bits(
                        &mut state,
                        11,
                        width,
                        lane,
                        if width == 4 {
                            0x4000_0000
                        } else {
                            0x4000_0000_0000_0000
                        },
                    );
                }
                put_bits(&mut state, 10, width, 0, 1); // denormal operand -> DE
                let snan_lane = if snan_in_high { lanes / 2 } else { 1 };
                put_bits(
                    &mut state,
                    10,
                    width,
                    snan_lane,
                    if width == 4 {
                        0x7f80_0001
                    } else {
                        0x7ff0_0000_0000_0001
                    },
                );
                let before_xmm = state.sse.as_ref().unwrap().xmm[9];
                let before_hi = state.sse.as_ref().unwrap().ymm_hi[9];
                let mut memory = FlatMemory::new(&bytes, None);
                let result = run_fp(&mut state, &mut memory);
                assert!(
                    matches!(result.exit, execute::RunExit::Fault(ref fault) if fault.vector == 19),
                    "{op:?} pp={pp} SNaN-high={snan_in_high}: {result:?}"
                );
                assert_eq!(result.instructions_executed, 0);
                assert_eq!(state.rip, CODE);
                assert_eq!(state.sse.as_ref().unwrap().xmm[9], before_xmm);
                assert_eq!(state.sse.as_ref().unwrap().ymm_hi[9], before_hi);
                assert_eq!(
                    state.sse.as_ref().unwrap().mxcsr & 0x3,
                    0x3,
                    "IE and DE status must aggregate across YMM halves"
                );
            }
        }
    }
}
