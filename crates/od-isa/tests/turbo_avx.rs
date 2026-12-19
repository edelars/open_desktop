//! TURBO_AVX A1/A2: VEX decoding of the FP forms and their execution through the
//! general step (lane-wise legacy kernels), the VEX.128 upper-zeroing rule, the
//! 256-bit two-lane write, and the CR4.OSXSAVE #UD gate.

use od_isa::execute::{self, StepOutcome};
use od_isa::long_decode::{self, Operation, Sse3Source};
use od_isa::memory::ArchitecturalFault;
use od_isa::state::SseState;
use od_isa::{AccessContext, GuestMemory, LongModeState, MemoryError, Register};

#[derive(Clone)]
struct Ram {
    base: u64,
    bytes: Vec<u8>,
}

impl Ram {
    fn new(base: u64, bytes: &[u8]) -> Self {
        // One flat image from 0 so CODE and DATA are both inside.
        let mut image = vec![0u8; 0x22000];
        let off = base as usize;
        image[off..off + bytes.len()].copy_from_slice(bytes);
        Self {
            base: 0,
            bytes: image,
        }
    }
    fn fill(&mut self, at: u64, data: &[u8]) {
        let off = (at - self.base) as usize;
        self.bytes[off..off + data.len()].copy_from_slice(data);
    }
}

impl GuestMemory for Ram {
    fn fetch(&mut self, address: u64, _: AccessContext) -> Result<u8, MemoryError> {
        let off = address.wrapping_sub(self.base) as usize;
        self.bytes
            .get(off)
            .copied()
            .ok_or(MemoryError::Backend("fetch outside".into()))
    }
    fn read(&mut self, address: u64, _: AccessContext, out: &mut [u8]) -> Result<(), MemoryError> {
        let off = address.wrapping_sub(self.base) as usize;
        let slice = self
            .bytes
            .get(off..off + out.len())
            .ok_or(MemoryError::Backend("read outside".into()))?;
        out.copy_from_slice(slice);
        Ok(())
    }
    fn write(&mut self, address: u64, _: AccessContext, data: &[u8]) -> Result<(), MemoryError> {
        let off = address.wrapping_sub(self.base) as usize;
        let slice = self
            .bytes
            .get_mut(off..off + data.len())
            .ok_or(MemoryError::Backend("write outside".into()))?;
        slice.copy_from_slice(data);
        Ok(())
    }
    fn mfence(&mut self, _: AccessContext) -> Result<(), MemoryError> {
        Ok(())
    }
}

const CODE: u64 = 0x10000;
const DATA: u64 = 0x20000;
const CR4_OSFXSR: u64 = 1 << 9;
const CR4_OSXSAVE: u64 = 1 << 18;

fn state_with(cr4: u64) -> LongModeState {
    // Bare-profile style (like s2_37's `cpu()`): no CR0/CR4 in the state, so the
    // bare step runs; the CR4 value is only consulted by the VEX OSXSAVE gate when
    // present. Tests that need the gate set cr4 explicitly and accept the profile
    // pre-checks by also clearing cr0 (cr4 alone still trips the bare pre-check,
    // so the OSXSAVE #UD test uses the FP-init profile instead).
    let _ = cr4;
    let mut s = LongModeState::default();
    s.rip = CODE;
    s.sse = Some(SseState {
        xmm: [[0; 16]; 16],
        ymm_hi: [[0; 16]; 16],
        mxcsr: 0x1f80,
    });
    s
}

fn f32x4(a: f32, b: f32, c: f32, d: f32) -> [u8; 16] {
    let mut out = [0u8; 16];
    for (i, v) in [a, b, c, d].iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_bits().to_le_bytes());
    }
    out
}

fn get_f32(bytes: &[u8; 16], lane: usize) -> f32 {
    f32::from_bits(u32::from_le_bytes(
        bytes[lane * 4..lane * 4 + 4].try_into().unwrap(),
    ))
}

fn f64x2(a: f64, b: f64) -> [u8; 16] {
    let mut out = [0u8; 16];
    out[..8].copy_from_slice(&a.to_bits().to_le_bytes());
    out[8..].copy_from_slice(&b.to_bits().to_le_bytes());
    out
}

fn get_f64(bytes: &[u8; 16], lane: usize) -> f64 {
    f64::from_bits(u64::from_le_bytes(
        bytes[lane * 8..lane * 8 + 8].try_into().unwrap(),
    ))
}

fn i32x4(a: i32, b: i32, c: i32, d: i32) -> [u8; 16] {
    let mut out = [0u8; 16];
    for (i, v) in [a, b, c, d].iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
    out
}

fn get_i32(bytes: &[u8; 16], lane: usize) -> i32 {
    i32::from_le_bytes(bytes[lane * 4..lane * 4 + 4].try_into().unwrap())
}

/// VADDPS xmm0, xmm1, xmm2 (C5 F0 58 C2) decode + execute; upper half zeroed.
#[test]
fn vex128_addps_decodes_and_zeroes_upper() {
    let code = [0xc5, 0xf0, 0x58, 0xc2];
    let decoded = long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
        .expect("VADDPS decodes");
    assert!(decoded.vex.is_some());
    assert_eq!(decoded.vex.unwrap().bits(), 128);
    assert!(matches!(
        decoded.operation,
        Operation::VexFpArith {
            kind: od_isa::long_decode::SseFpArithKind::Add,
            destination: 0,
            src1: 1,
            source: Sse3Source::Register(2),
            ..
        }
    ));

    let mut state = state_with(CR4_OSXSAVE);
    {
        let sse = state.sse.as_mut().unwrap();
        sse.xmm[1] = f32x4(1.0, 2.0, 3.0, 4.0);
        sse.xmm[2] = f32x4(10.0, 20.0, 30.0, 40.0);
        sse.ymm_hi[0] = [0xff; 16];
    }
    let mut mem = Ram::new(CODE, &code);
    mem.fill(DATA, &vec![0u8; 0x1000]);
    let outcome = execute::step(&mut state, &mut mem, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let sse = state.sse.as_ref().unwrap();
    assert_eq!(
        [
            get_f32(&sse.xmm[0], 0),
            get_f32(&sse.xmm[0], 1),
            get_f32(&sse.xmm[0], 2),
            get_f32(&sse.xmm[0], 3)
        ],
        [11.0, 22.0, 33.0, 44.0]
    );
    assert_eq!(sse.ymm_hi[0], [0; 16], "VEX.128 zeroes the upper half");
}

/// VADDPS ymm0, ymm1, ymm2 (C5 FD 58 C2): both lanes written.
#[test]
fn vex256_addps_writes_both_lanes() {
    // C5 second byte: R=1(none), vvvv=~0001=1110? For src1=ymm1: vvvv field = !1 & 0xf = 0xe;
    // L=1, pp=0 (PS). Byte = 0x80 | (0xe<<3) | 0x4 | 0 = 0xF4? compute: R(0x80) no-ext,
    // vvvv 1110<<3 = 0x70, L 0x04, pp 0 -> 0xF4. Wait 0x80|0x70|0x04 = 0xF4.
    let code = [0xc5, 0xf4, 0x58, 0xc2];
    let decoded = long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
        .expect("VADDPS ymm decodes");
    assert_eq!(decoded.vex.unwrap().bits(), 256);

    let mut state = state_with(CR4_OSXSAVE);
    {
        let sse = state.sse.as_mut().unwrap();
        sse.xmm[1] = f32x4(1.0, 2.0, 3.0, 4.0);
        sse.ymm_hi[1] = f32x4(5.0, 6.0, 7.0, 8.0);
        sse.xmm[2] = f32x4(10.0, 20.0, 30.0, 40.0);
        sse.ymm_hi[2] = f32x4(50.0, 60.0, 70.0, 80.0);
    }
    let mut mem = Ram::new(CODE, &code);
    mem.fill(DATA, &vec![0u8; 0x1000]);
    let outcome = execute::step(&mut state, &mut mem, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let sse = state.sse.as_ref().unwrap();
    assert_eq!(
        [get_f32(&sse.xmm[0], 0), get_f32(&sse.xmm[0], 3)],
        [11.0, 44.0]
    );
    assert_eq!(
        [get_f32(&sse.ymm_hi[0], 0), get_f32(&sse.ymm_hi[0], 3)],
        [55.0, 88.0]
    );
}

/// VEX with CR4.OSXSAVE=0 is #UD(6), before anything changes (FP-init profile path,
/// where CR0/CR4 are modelled).
#[test]
fn vex_without_osxsave_is_ud() {
    use od_isa::execute::{Cr4Profile, RunConfig};
    let code = [0xc5, 0xf0, 0x58, 0xc2];
    let mut state = LongModeState::default();
    state.rip = CODE;
    state.activity = Some(od_isa::CpuActivity::Running);
    state.sti_shadow = Some(od_isa::StiShadow::Clear);
    state.cr0 = Some(0x8001_0033);
    state.cr4 = Some(CR4_OSFXSR); // OSXSAVE clear
    state.sse = Some(SseState {
        xmm: [[0; 16]; 16],
        ymm_hi: [[0xff; 16]; 16],
        mxcsr: 0x1f80,
    });
    let before = state.clone();
    let mut mem = Ram::new(CODE, &code);
    let result = execute::run_with_cr4_profile(
        &mut state,
        &mut mem,
        RunConfig {
            instruction_budget: 1,
            stop_rip: None,
            context: AccessContext::default(),
        },
        Cr4Profile::FpInitLong64V1,
        || false,
    );
    assert_eq!(result.instructions_executed, 0, "{result:?}");
    assert_eq!(state.sse, before.sse, "nothing changed");
    assert_eq!(state.rip, CODE);
}

/// A memory operand: VADDPS xmm0, xmm1, [rax] with rax=DATA (32B not needed for 128).
#[test]
fn vex128_addps_memory_source() {
    // C5 F0 58 00 with rax=DATA: modrm 00 = [rax], reg=0 -> dst xmm0, src1 xmm1.
    let code = [0xc5, 0xf0, 0x58, 0x00];
    let mut state = state_with(CR4_OSXSAVE);
    // rax is Rax encoding 0 in state.gpr
    state.gpr[0] = DATA;
    state.sse.as_mut().unwrap().xmm[1] = f32x4(1.0, 1.0, 1.0, 1.0);
    let mut mem = Ram::new(CODE, &code);
    let mut buf = vec![0u8; 0x1010];

    buf[..16].copy_from_slice(&f32x4(2.0, 3.0, 4.0, 5.0));
    mem.fill(DATA, &buf);
    let outcome = execute::step(&mut state, &mut mem, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let sse = state.sse.as_ref().unwrap();
    assert_eq!(
        [get_f32(&sse.xmm[0], 0), get_f32(&sse.xmm[0], 3)],
        [3.0, 6.0]
    );
}

/// VMOVDQA ymm0, [rax] load (C5 FD 6F 00) and VMOVDQU [rax], ymm0 store (C5 FD 7F 00),
/// plus VXORPS/VANDPS 256 lane-wise and VMOVSS merge.
#[test]
fn vex256_moves_and_logic() {
    // VMOVDQA ymm0, [rax]
    let code = [0xc5, 0xfd, 0x6f, 0x00];
    let decoded =
        long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default()).unwrap();
    assert!(
        matches!(
            decoded.operation,
            Operation::VexMove128 {
                bits: 256,
                store: false,
                aligned: true,
                ..
            }
        ),
        "{:?}",
        decoded.operation
    );
    let mut state = state_with(0);
    state.x87 = Some(od_isa::state::X87State::fixture_seed());
    state.gpr[0] = DATA;
    state.sse.as_mut().unwrap().ymm_hi[0] = [0xee; 16];
    let mut mem = Ram::new(CODE, &code);
    let mut buf = vec![0u8; 0x1010];
    for i in 0..32 {
        buf[i] = i as u8;
    }
    mem.fill(DATA, &buf);
    let outcome = execute::step(&mut state, &mut mem, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let sse = state.sse.as_ref().unwrap();
    assert_eq!(sse.xmm[0][0], 0);
    assert_eq!(sse.xmm[0][15], 15);
    assert_eq!(sse.ymm_hi[0][0], 16);
    assert_eq!(sse.ymm_hi[0][15], 31);

    // VXORPS ymm3, ymm1, ymm2 (C5 FC? compute: R=1, vvvv=~1=1110, L=1, pp=0 -> F4 like addps; opcode 57)
    let code2 = [0xc5, 0xf4, 0x57, 0xda];
    let mut state2 = state_with(0);
    {
        let s = state2.sse.as_mut().unwrap();
        s.xmm[1] = [0xff; 16];
        s.ymm_hi[1] = [0x0f; 16];
        s.xmm[2] = [0xaa; 16];
        s.ymm_hi[2] = [0x0f; 16];
    }
    let mut mem2 = Ram::new(CODE, &code2);
    let outcome = execute::step(&mut state2, &mut mem2, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let s2 = state2.sse.as_ref().unwrap();
    assert_eq!(s2.xmm[3], [0x55; 16]);
    assert_eq!(s2.ymm_hi[3], [0x00; 16]);

    // VMOVSS xmm0, xmm1, xmm2 (C5 F2 10 C2: pp=F3 -> second byte: R1 vvvv~1 L0 pp2 = 0xF2)
    let code3 = [0xc5, 0xf2, 0x10, 0xc2];
    let mut state3 = state_with(0);
    {
        let s = state3.sse.as_mut().unwrap();
        s.xmm[1] = f32x4(9.0, 8.0, 7.0, 6.0);
        s.xmm[2] = f32x4(1.0, 0.0, 0.0, 0.0);
        s.ymm_hi[0] = [0xee; 16];
    }
    let mut mem3 = Ram::new(CODE, &code3);
    let outcome = execute::step(&mut state3, &mut mem3, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let s3 = state3.sse.as_ref().unwrap();
    assert_eq!(get_f32(&s3.xmm[0], 0), 1.0);
    assert_eq!(get_f32(&s3.xmm[0], 1), 8.0);
    assert_eq!(get_f32(&s3.xmm[0], 3), 6.0);
    assert_eq!(s3.ymm_hi[0], [0; 16]);
}

#[test]
fn vex_movntdq_stores_aligned_128_and_256_bit_operands() {
    for (code, bits) in [
        (&[0xc5, 0xf9, 0xe7, 0x0b][..], 128usize),
        (&[0xc5, 0xfd, 0xe7, 0x0b][..], 256usize),
    ] {
        let mut state = state_with(0);
        state.gpr[Register::Rbx as usize] = DATA;
        state.rflags = 0x8d7;
        {
            let sse = state.sse.as_mut().unwrap();
            sse.xmm[1] = [0xa5; 16];
            sse.ymm_hi[1] = [0x5a; 16];
        }
        let before_sse = state.sse.clone();
        let mut memory = Ram::new(CODE, code);
        memory.fill(DATA, &[0xcc; 32]);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
        assert_eq!(state.rip, CODE + code.len() as u64);
        assert_eq!(state.rflags, 0x8d7);
        assert_eq!(state.sse, before_sse);
        assert_eq!(
            &memory.bytes[DATA as usize..DATA as usize + 16],
            &[0xa5; 16]
        );
        assert_eq!(
            &memory.bytes[DATA as usize + 16..DATA as usize + 32],
            if bits == 256 {
                &[0x5a; 16]
            } else {
                &[0xcc; 16]
            }
        );
    }

    // The 128-bit form requires only 16-byte alignment.
    let code = [0xc5, 0xf9, 0xe7, 0x0b];
    let mut state = state_with(0);
    state.gpr[Register::Rbx as usize] = DATA + 8;
    let before = state.clone();
    let mut memory = Ram::new(CODE, &code);
    memory.fill(DATA, &[0xcc; 32]);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(
        outcome,
        StepOutcome::Fault(ArchitecturalFault {
            vector: 13,
            error_code: Some(0),
            ..
        })
    ));
    assert_eq!(state, before);
    assert_eq!(
        &memory.bytes[DATA as usize..DATA as usize + 32],
        &[0xcc; 32]
    );

    // A 256-bit non-temporal store requires 32-byte alignment and faults before
    // changing either memory or architectural state.
    let code = [0xc5, 0xfd, 0xe7, 0x0b];
    let mut state = state_with(0);
    state.gpr[Register::Rbx as usize] = DATA + 16;
    let before = state.clone();
    let mut memory = Ram::new(CODE, &code);
    memory.fill(DATA, &[0xcc; 64]);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(
        outcome,
        StepOutcome::Fault(ArchitecturalFault {
            vector: 13,
            error_code: Some(0),
            ..
        })
    ));
    assert_eq!(state, before);
    assert_eq!(
        &memory.bytes[DATA as usize..DATA as usize + 64],
        &[0xcc; 64]
    );

    // The XCR0 YMM gate faults before an otherwise unmapped store address is touched.
    let mut state = state_with(0);
    state.xcr0 = Some(0b010);
    state.gpr[Register::Rbx as usize] = 0x8000_0000;
    let before = state.clone();
    let mut memory = Ram::new(CODE, &code);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(
        outcome,
        StepOutcome::Fault(ArchitecturalFault { vector: 6, .. })
    ));
    assert_eq!(state, before);
}

/// VPADDQ ymm0, ymm1, ymm2 (C4 E1 FD D4 C2-ish, 3-byte VEX with W0) and
/// VPERM* (not yet): VPADDQ is the lane-local AVX2 representative; also VPSHUFD.
#[test]
fn vex256_paddq_and_pshufd() {
    // VPADDQ ymm0, ymm1, ymm2: 66-prefix -> pp=1; C5: R=1, vvvv=~1=1110, L=1, pp=1 -> 0xF5; opcode D4; modrm C2 (dst0, src2)
    let code = [0xc5, 0xf5, 0xd4, 0xc2];
    let decoded =
        long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default()).unwrap();
    assert!(
        matches!(
            decoded.operation,
            Operation::VexSse2Int {
                bits: 256,
                destination: 0,
                src1: 1,
                source: Sse3Source::Register(2),
                ..
            }
        ),
        "{:?}",
        decoded.operation
    );
    let mut state = state_with(0);
    {
        let s = state.sse.as_mut().unwrap();
        s.xmm[1] = [1, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0];
        s.ymm_hi[1] = [3, 0, 0, 0, 0, 0, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0];
        s.xmm[2] = [10, 0, 0, 0, 0, 0, 0, 0, 20, 0, 0, 0, 0, 0, 0, 0];
        s.ymm_hi[2] = [30, 0, 0, 0, 0, 0, 0, 0, 40, 0, 0, 0, 0, 0, 0, 0];
    }
    let mut mem = Ram::new(CODE, &code);
    let outcome = execute::step(&mut state, &mut mem, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let s = state.sse.as_ref().unwrap();
    assert_eq!(u64::from_le_bytes(s.xmm[0][..8].try_into().unwrap()), 11);
    assert_eq!(u64::from_le_bytes(s.xmm[0][8..].try_into().unwrap()), 22);
    assert_eq!(u64::from_le_bytes(s.ymm_hi[0][..8].try_into().unwrap()), 33);
    assert_eq!(u64::from_le_bytes(s.ymm_hi[0][8..].try_into().unwrap()), 44);

    // VPSHUFD ymm0, ymm1, imm 0x1B (66 0F 70): C5 FD 70 C1 1B (dst0, src=ymm1 via modrm;
    // VEX.vvvv is reserved and must be 1111b for this unary form).
    let code2 = [0xc5, 0xfd, 0x70, 0xc1, 0x1b];
    let mut state2 = state_with(0);
    {
        let s = state2.sse.as_mut().unwrap();
        s.xmm[1] = [0, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0];
        s.ymm_hi[1] = [4, 0, 0, 0, 5, 0, 0, 0, 6, 0, 0, 0, 7, 0, 0, 0];
    }
    let mut mem2 = Ram::new(CODE, &code2);
    let outcome = execute::step(&mut state2, &mut mem2, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let s2 = state2.sse.as_ref().unwrap();
    // imm 0x1B: dword selects [3,2,1,0] per lane.
    assert_eq!(u32::from_le_bytes(s2.xmm[0][0..4].try_into().unwrap()), 3);
    assert_eq!(u32::from_le_bytes(s2.xmm[0][4..8].try_into().unwrap()), 2);
    assert_eq!(
        u32::from_le_bytes(s2.ymm_hi[0][0..4].try_into().unwrap()),
        7
    );
}

/// A4b cross-lane: VPERMILPS imm, VBROADCASTSS, VPERM2F128, VINSERTF128, VPADDQ already
/// covered; PACKSSWB 256 layout (quarters dst-lo/src-lo/dst-hi/src-hi).
#[test]
fn vex_cross_lane_forms() {
    // Assembler-verified encodings (clang x86_64): VPERMILPS imm is 0F3A 04 (66),
    // VPERM2F128 is 0F3A 06 (66), VBROADCASTSS is 66 0F38 18.
    // VPERMILPS ymm0, ymm1, 0x1B = c4 e3 7d 04 c1 1b
    let code = [0xc4, 0xe3, 0x7d, 0x04, 0xc1, 0x1b];
    let mut state = state_with(0);
    {
        let s = state.sse.as_mut().unwrap();
        s.xmm[1] = [0, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0];
        s.ymm_hi[1] = [4, 0, 0, 0, 5, 0, 0, 0, 6, 0, 0, 0, 7, 0, 0, 0];
    }
    let mut mem = Ram::new(CODE, &code);
    let outcome = execute::step(&mut state, &mut mem, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let s = state.sse.as_ref().unwrap();
    assert_eq!(u32::from_le_bytes(s.xmm[0][0..4].try_into().unwrap()), 3);
    assert_eq!(u32::from_le_bytes(s.xmm[0][4..8].try_into().unwrap()), 2);
    assert_eq!(u32::from_le_bytes(s.ymm_hi[0][0..4].try_into().unwrap()), 7);

    // VPERMILPS ymm0, [rax], 0x1B = c4 e3 7d 04 00 1b (memory form, 32-byte aligned DATA)
    let code_mem = [0xc4, 0xe3, 0x7d, 0x04, 0x00, 0x1b];
    let mut state_m = state_with(0);
    state_m.gpr[0] = DATA;
    let mut mem_m = Ram::new(CODE, &code_mem);
    let mut buf = vec![0u8; 0x1010];
    for i in 0..8u32 {
        buf[i as usize * 4..i as usize * 4 + 4].copy_from_slice(&i.to_le_bytes());
    }
    mem_m.fill(DATA, &buf);
    let outcome = execute::step(&mut state_m, &mut mem_m, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let sm = state_m.sse.as_ref().unwrap();
    assert_eq!(u32::from_le_bytes(sm.xmm[0][0..4].try_into().unwrap()), 3);
    assert_eq!(
        u32::from_le_bytes(sm.ymm_hi[0][0..4].try_into().unwrap()),
        7
    );

    // VBROADCASTSS ymm0, xmm1 = c4 e2 7d 18 c1
    let code2 = [0xc4, 0xe2, 0x7d, 0x18, 0xc1];
    let mut state2 = state_with(0);
    state2.sse.as_mut().unwrap().xmm[1] = f32x4(2.5, 0.0, 0.0, 0.0);
    let mut mem2 = Ram::new(CODE, &code2);
    let outcome = execute::step(&mut state2, &mut mem2, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let s2 = state2.sse.as_ref().unwrap();
    assert_eq!(get_f32(&s2.xmm[0], 3), 2.5);
    assert_eq!(get_f32(&s2.ymm_hi[0], 2), 2.5);

    // VPERM2F128 ymm0, ymm1, ymm2, 0x21 = c4 e3 75 06 c2 21 (Intel SDM Vol. 2B
    // "VPERM2F128"): imm8[1:0]=01 selects src1[255:128] for dst[127:0];
    // imm8[5:4]=10 selects src2[127:0] for dst[255:128].
    let code3 = [0xc4, 0xe3, 0x75, 0x06, 0xc2, 0x21];
    let mut state3 = state_with(0);
    {
        let s = state3.sse.as_mut().unwrap();
        s.xmm[1] = [1; 16];
        s.ymm_hi[1] = [2; 16];
        s.xmm[2] = [3; 16];
        s.ymm_hi[2] = [4; 16];
    }
    let mut mem3 = Ram::new(CODE, &code3);
    let outcome = execute::step(&mut state3, &mut mem3, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let s3 = state3.sse.as_ref().unwrap();
    assert_eq!(s3.xmm[0], [2; 16], "lo = src1 hi lane (imm[1:0]=01)");
    assert_eq!(s3.ymm_hi[0], [3; 16], "hi = src2 lo lane (imm[5:4]=10)");

    // VPACKSSWB ymm0, ymm1, ymm2 (66 C5 F5 63 C2)
    let code4 = [0xc5, 0xf5, 0x63, 0xc2];
    let mut state4 = state_with(0);
    {
        let s = state4.sse.as_mut().unwrap();
        for i in 0..8 {
            s.xmm[1][2 * i..2 * i + 2].copy_from_slice(&((100 + i) as i16).to_le_bytes());
        }
        for i in 0..8 {
            s.ymm_hi[1][2 * i..2 * i + 2].copy_from_slice(&((300 + i) as i16).to_le_bytes());
        }
        for i in 0..8 {
            s.xmm[2][2 * i..2 * i + 2].copy_from_slice(&((1000 + i) as i16).to_le_bytes());
        }
        for i in 0..8 {
            s.ymm_hi[2][2 * i..2 * i + 2].copy_from_slice(&((2000 + i) as i16).to_le_bytes());
        }
    }
    let mut mem4 = Ram::new(CODE, &code4);
    let outcome = execute::step(&mut state4, &mut mem4, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let s4 = state4.sse.as_ref().unwrap();
    assert_eq!(s4.xmm[0][0], 100);
    assert_eq!(s4.xmm[0][8], 127);
}

/// VCVTPD2PS xmm0, ymm1 (c5 fd 5a c1): narrowing 256->128 composition
/// outs[0][0..8] ++ outs[1][0..8], ymm_hi zeroed.
#[test]
fn vex256_cvtpd2ps_narrows_into_low() {
    let code = [0xc5, 0xfd, 0x5a, 0xc1];
    let mut state = state_with(0);
    {
        let s = state.sse.as_mut().unwrap();
        let mut lo = [0u8; 16];
        lo[..8].copy_from_slice(&1.5f64.to_bits().to_le_bytes());
        lo[8..].copy_from_slice(&2.5f64.to_bits().to_le_bytes());
        let mut hi = [0u8; 16];
        hi[..8].copy_from_slice(&3.5f64.to_bits().to_le_bytes());
        hi[8..].copy_from_slice(&4.5f64.to_bits().to_le_bytes());
        s.xmm[1] = lo;
        s.ymm_hi[1] = hi;
        s.ymm_hi[0] = [0xee; 16];
    }
    let mut mem = Ram::new(CODE, &code);
    let outcome = execute::step(&mut state, &mut mem, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let s = state.sse.as_ref().unwrap();
    assert_eq!(
        [
            get_f32(&s.xmm[0], 0),
            get_f32(&s.xmm[0], 1),
            get_f32(&s.xmm[0], 2),
            get_f32(&s.xmm[0], 3)
        ],
        [1.5, 2.5, 3.5, 4.5]
    );
    assert_eq!(s.ymm_hi[0], [0; 16]);
}

/// VCVTTPD2DQ xmm5, xmm1 (c5 f9 e6 e9): the CPL3 instruction from the Windows
/// 11 boot log (Run(Unsupported { opcode: 230 })). The conversion truncates both
/// doubles toward zero into bits 63:0 and zeroes bits 127:64 and 255:128.
#[test]
fn vex128_cvttpd2dq_truncates_and_zeroes_upper() {
    let code = [0xc5, 0xf9, 0xe6, 0xe9];
    let decoded = long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
        .expect("VCVTTPD2DQ xmm5, xmm1 decodes");
    assert!(matches!(
        decoded.operation,
        Operation::VexFpMisc {
            kind: od_isa::long_decode::SseFpMiscKind::Cvttpd2dq,
            shape: od_isa::long_decode::SseFpShape::Packed64,
            bits: 128,
            destination: 5,
            src1: 0,
            source: Sse3Source::Register(1),
            ..
        }
    ));
    let mut state = state_with(0);
    {
        let sse = state.sse.as_mut().unwrap();
        sse.xmm[1] = f64x2(1.9, -2.9);
        sse.xmm[5] = [0xaa; 16];
        sse.ymm_hi[5] = [0xbb; 16];
    }
    let mut mem = Ram::new(CODE, &code);
    let outcome = execute::step(&mut state, &mut mem, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let sse = state.sse.as_ref().unwrap();
    assert_eq!(get_i32(&sse.xmm[5], 0), 1);
    assert_eq!(get_i32(&sse.xmm[5], 1), -2);
    assert_eq!(&sse.xmm[5][8..], &[0; 8], "bits 127:64 are zero");
    assert_eq!(sse.ymm_hi[5], [0; 16], "VEX.128 zeroes bits 255:128");
    assert_eq!(
        sse.mxcsr,
        0x1f80 | 0x20,
        "the inexact results set PE only (all exceptions are masked)"
    );
    assert_eq!(state.rip, CODE + 4);
}

/// VCVTPD2DQ xmm5, xmm1 (c5 fb e6 e9) rounds by MXCSR.RC; VCVTDQ2PD xmm5, xmm1
/// (c5 fa e6 e9) widens only the low two dwords and zeroes bits 255:128.
#[test]
fn vex128_cvtpd2dq_rounds_and_cvtdq2pd_widens() {
    // VCVTPD2DQ: nearest-even is the default; 1.5 -> 2, 2.5 -> 2 (not truncation).
    let code = [0xc5, 0xfb, 0xe6, 0xe9];
    let mut state = state_with(0);
    {
        let sse = state.sse.as_mut().unwrap();
        sse.xmm[1] = f64x2(1.5, 2.5);
        sse.xmm[5] = [0xaa; 16];
        sse.ymm_hi[5] = [0xbb; 16];
    }
    let mut mem = Ram::new(CODE, &code);
    let outcome = execute::step(&mut state, &mut mem, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let sse = state.sse.as_ref().unwrap();
    assert_eq!(get_i32(&sse.xmm[5], 0), 2);
    assert_eq!(get_i32(&sse.xmm[5], 1), 2);
    assert_eq!(&sse.xmm[5][8..], &[0; 8]);
    assert_eq!(sse.ymm_hi[5], [0; 16]);

    // MXCSR.RC = 11b (toward zero): 1.5 -> 1, 2.5 -> 2.
    let mut state = state_with(0);
    {
        let sse = state.sse.as_mut().unwrap();
        sse.mxcsr = 0x1f80 | (3 << 13);
        sse.xmm[1] = f64x2(1.5, 2.5);
    }
    let mut mem = Ram::new(CODE, &code);
    let outcome = execute::step(&mut state, &mut mem, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let sse = state.sse.as_ref().unwrap();
    assert_eq!(get_i32(&sse.xmm[5], 0), 1);
    assert_eq!(get_i32(&sse.xmm[5], 1), 2);
    assert_eq!(sse.mxcsr, 0x1f80 | (3 << 13) | 0x20, "PE sticks");

    // VCVTDQ2PD xmm5, xmm1: two signed dwords -> two doubles; high source bytes ignored.
    let code = [0xc5, 0xfa, 0xe6, 0xe9];
    let mut state = state_with(0);
    {
        let sse = state.sse.as_mut().unwrap();
        sse.xmm[1] = i32x4(7, -9, 0x7777, -0x7777);
        sse.xmm[5] = [0xaa; 16];
        sse.ymm_hi[5] = [0xbb; 16];
    }
    let mut mem = Ram::new(CODE, &code);
    let outcome = execute::step(&mut state, &mut mem, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let sse = state.sse.as_ref().unwrap();
    assert_eq!(get_f64(&sse.xmm[5], 0), 7.0);
    assert_eq!(get_f64(&sse.xmm[5], 1), -9.0);
    assert_eq!(sse.ymm_hi[5], [0; 16], "VEX.128 zeroes bits 255:128");
}

/// The 256-bit VCVTDQ2PD/VCVTPD2DQ/VCVTTPD2DQ forms: widening reads one 128-bit
/// source into both lanes; narrowing reads both source lanes and zeroes bits 255:128.
#[test]
fn vex256_e6_conversions_match_the_legacy_kernels() {
    // VCVTDQ2PD ymm5, xmm1 (c5 fe e6 e9).
    let code = [0xc5, 0xfe, 0xe6, 0xe9];
    let mut state = state_with(0);
    {
        let sse = state.sse.as_mut().unwrap();
        sse.xmm[1] = i32x4(1, -2, 3, -4);
        sse.xmm[5] = [0xaa; 16];
        sse.ymm_hi[5] = [0xbb; 16];
    }
    let mut mem = Ram::new(CODE, &code);
    let outcome = execute::step(&mut state, &mut mem, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let sse = state.sse.as_ref().unwrap();
    assert_eq!(get_f64(&sse.xmm[5], 0), 1.0);
    assert_eq!(get_f64(&sse.xmm[5], 1), -2.0);
    assert_eq!(get_f64(&sse.ymm_hi[5], 0), 3.0);
    assert_eq!(get_f64(&sse.ymm_hi[5], 1), -4.0);

    // VCVTPD2DQ xmm5, ymm1 (c5 ff e6 e9): round-to-nearest-even per lane.
    let code = [0xc5, 0xff, 0xe6, 0xe9];
    let mut state = state_with(0);
    {
        let sse = state.sse.as_mut().unwrap();
        sse.xmm[1] = f64x2(1.5, 2.5);
        sse.ymm_hi[1] = f64x2(3.5, 4.5);
        sse.xmm[5] = [0xaa; 16];
        sse.ymm_hi[5] = [0xbb; 16];
    }
    let mut mem = Ram::new(CODE, &code);
    let outcome = execute::step(&mut state, &mut mem, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let sse = state.sse.as_ref().unwrap();
    assert_eq!(
        [0, 1, 2, 3].map(|lane| get_i32(&sse.xmm[5], lane)),
        [2, 2, 4, 4]
    );
    assert_eq!(
        sse.ymm_hi[5], [0; 16],
        "the narrowing result zeroes the high lane"
    );

    // VCVTTPD2DQ xmm5, ymm1 (c5 fd e6 e9): truncation per lane.
    let code = [0xc5, 0xfd, 0xe6, 0xe9];
    let mut state = state_with(0);
    {
        let sse = state.sse.as_mut().unwrap();
        sse.xmm[1] = f64x2(1.9, -2.9);
        sse.ymm_hi[1] = f64x2(3.1, -4.1);
        sse.ymm_hi[5] = [0xbb; 16];
    }
    let mut mem = Ram::new(CODE, &code);
    let outcome = execute::step(&mut state, &mut mem, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let sse = state.sse.as_ref().unwrap();
    assert_eq!(
        [0, 1, 2, 3].map(|lane| get_i32(&sse.xmm[5], lane)),
        [1, -2, 3, -4]
    );
    assert_eq!(sse.ymm_hi[5], [0; 16]);
}

#[test]
fn vex_roundsd_uses_src1_for_merge_and_src2_for_rounding() {
    // VROUNDSD xmm2, xmm0, xmm1, 3: the merge source and scalar source differ.
    // imm[1:0]=3 truncates, imm[3]=0 allows masked PE to become sticky.
    let code = [0xc4, 0xe3, 0x79, 0x0b, 0xd1, 0x03];
    let mut state = state_with(0);
    {
        let sse = state.sse.as_mut().unwrap();
        sse.xmm[0] = f64x2(-17.0, 77.25);
        sse.xmm[1] = f64x2(1.9, -33.0);
        sse.xmm[2] = [0xaa; 16];
        sse.ymm_hi[2] = [0xbb; 16];
    }
    let mut memory = Ram::new(CODE, &code);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let sse = state.sse.as_ref().unwrap();
    assert_eq!(get_f64(&sse.xmm[2], 0), 1.0);
    assert_eq!(
        get_f64(&sse.xmm[2], 1),
        77.25,
        "upper qword comes from src1"
    );
    assert_eq!(sse.ymm_hi[2], [0; 16], "VEX.128 zeroes the YMM upper half");
    assert_eq!(sse.mxcsr & 0x3f, 1 << 5, "inexact truncation sets PE");
    assert_eq!(state.rip, CODE + 6);

    // Destination may alias src1: preserve its old upper qword before writing low.
    let code = [0xc4, 0xe3, 0x69, 0x0b, 0xd1, 0x0b]; // VROUNDSD xmm2,xmm2,xmm1,11
    let mut state = state_with(0);
    {
        let sse = state.sse.as_mut().unwrap();
        sse.xmm[2] = f64x2(400.0, -18.5);
        sse.xmm[1] = f64x2(2.9, 90.0);
        sse.mxcsr |= 1 << 5; // previous sticky PE must survive suppression
    }
    let mut memory = Ram::new(CODE, &code);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let sse = state.sse.as_ref().unwrap();
    assert_eq!(
        get_f64(&sse.xmm[2], 0),
        2.0,
        "imm[1:0]=3 truncates toward zero"
    );
    assert_eq!(get_f64(&sse.xmm[2], 1), -18.5);
    assert_eq!(
        sse.mxcsr & 0x3f,
        1 << 5,
        "imm[3] suppresses new PE but preserves sticky PE"
    );

    // Destination may also alias src2; read the scalar source before commit.
    let code = [0xc4, 0xe3, 0x71, 0x0b, 0xd2, 0x03]; // VROUNDSD xmm2,xmm1,xmm2,3
    let mut state = state_with(0);
    {
        let sse = state.sse.as_mut().unwrap();
        sse.xmm[1] = f64x2(-1.0, 64.125);
        sse.xmm[2] = f64x2(-2.9, 88.0);
    }
    let mut memory = Ram::new(CODE, &code);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let sse = state.sse.as_ref().unwrap();
    assert_eq!(get_f64(&sse.xmm[2], 0), -2.0);
    assert_eq!(get_f64(&sse.xmm[2], 1), 64.125);
}

#[test]
fn vex_roundsd_memory_reads_unaligned_m64_and_merges_src1() {
    // VROUNDSD xmm0, xmm1, m64, 3: check a 16-byte-unaligned operand and an
    // exact 8-byte read at the end of the RAM image.
    let code = [0xc4, 0xe3, 0x71, 0x0b, 0x00, 0x03];
    for address in [0x22000 - 9, 0x22000 - 8] {
        let mut state = state_with(0);
        state.gpr[Register::Rax as usize] = address;
        state.sse.as_mut().unwrap().xmm[1] = f64x2(1.0, -9.75);
        let mut memory = Ram::new(CODE, &code);
        memory.fill(address, &1.9f64.to_bits().to_le_bytes());
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Advanced),
            "{outcome:?}, addr={address:#x}"
        );
        let sse = state.sse.as_ref().unwrap();
        assert_eq!(get_f64(&sse.xmm[0], 0), 1.0);
        assert_eq!(get_f64(&sse.xmm[0], 1), -9.75);
        assert_eq!(sse.ymm_hi[0], [0; 16]);
    }
}

/// Memory sources of the E6 conversions read exactly the VEX operand size (m64,
/// m128, m256) at an unaligned address, with no 16-byte alignment requirement.
#[test]
fn vex_e6_conversions_memory_sources_read_the_exact_operand() {
    // VCVTDQ2PD xmm0, m64 (c5 fa e6 00): the last 8 bytes of the RAM image only
    // fit an 8-byte read; a 16-byte read would fail.
    let code = [0xc5, 0xfa, 0xe6, 0x00];
    let addr = 0x22000 - 8;
    let mut state = state_with(0);
    state.gpr[Register::Rax as usize] = addr;
    let mut mem = Ram::new(CODE, &code);
    mem.fill(addr, &i32x4(5, -6, 0, 0)[..8]);
    let outcome = execute::step(&mut state, &mut mem, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let sse = state.sse.as_ref().unwrap();
    assert_eq!(get_f64(&sse.xmm[0], 0), 5.0);
    assert_eq!(get_f64(&sse.xmm[0], 1), -6.0);

    // VCVTTPD2DQ xmm0, m128 (c5 f9 e6 00) at an unaligned address.
    let code = [0xc5, 0xf9, 0xe6, 0x00];
    let addr = 0x22000 - 17;
    let mut state = state_with(0);
    state.gpr[Register::Rax as usize] = addr;
    let mut mem = Ram::new(CODE, &code);
    mem.fill(addr, &f64x2(3.9, -4.9));
    let outcome = execute::step(&mut state, &mut mem, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let sse = state.sse.as_ref().unwrap();
    assert_eq!(get_i32(&sse.xmm[0], 0), 3);
    assert_eq!(get_i32(&sse.xmm[0], 1), -4);
    assert_eq!(&sse.xmm[0][8..], &[0; 8]);

    // VCVTTPD2DQ xmm0, m256 (c5 fd e6 00): the last 32 bytes of the image.
    let code = [0xc5, 0xfd, 0xe6, 0x00];
    let addr = 0x22000 - 32;
    let mut state = state_with(0);
    state.gpr[Register::Rax as usize] = addr;
    let mut mem = Ram::new(CODE, &code);
    let mut src = [0u8; 32];
    src[..16].copy_from_slice(&f64x2(1.9, -2.9));
    src[16..].copy_from_slice(&f64x2(3.9, -4.9));
    mem.fill(addr, &src);
    let outcome = execute::step(&mut state, &mut mem, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let sse = state.sse.as_ref().unwrap();
    assert_eq!(
        [0, 1, 2, 3].map(|lane| get_i32(&sse.xmm[0], lane)),
        [1, -2, 3, -4]
    );
    assert_eq!(sse.ymm_hi[0], [0; 16]);
}

/// A5: XSAVE/XRSTOR round-trip of the YMM upper halves + header, XGETBV result,
/// and the OSXSAVE=0 #UD gate. Bare profile: CR0/CR4 absent except CR4 for the
/// gate test (which uses the FP-init profile runner).
#[test]
fn xsave_family_roundtrip_and_gates() {
    use od_isa::execute::{Cr4Profile, RunConfig};
    // XSAVE [rax] = 0f ae 20 (NP, /4, modrm 00100000: reg=4)
    let code_save = [0x48, 0x0f, 0xae, 0x20];
    let mut state = state_with(0);
    state.x87 = Some(od_isa::state::X87State::fixture_seed());
    state.gpr[0] = DATA;
    state.xcr0 = Some(0b111); // x87|SSE|YMM
    state.sse.as_mut().unwrap().ymm_hi[3] = [0xab; 16];
    let mut mem = Ram::new(CODE, &code_save);
    // Ram image is 0x22000 bytes at base 0; DATA is inside.
    let outcome = execute::step(&mut state, &mut mem, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    // Header XSTATE_BV at DATA+512 = 7; YMM area for reg3 at DATA+576+48.
    let mut hdr = [0u8; 8];
    mem.read(DATA + 512, AccessContext::default(), &mut hdr)
        .unwrap();
    assert_eq!(u64::from_le_bytes(hdr), 7);
    let mut area = [0u8; 16];
    mem.read(DATA + 576 + 48, AccessContext::default(), &mut area)
        .unwrap();
    assert_eq!(area, [0xab; 16]);

    // XRSTOR [rax] = 0f ae 28 (/5)
    let code_load = [0x48, 0x0f, 0xae, 0x28];
    let mut state2 = state_with(0);
    state2.x87 = Some(od_isa::state::X87State::fixture_seed());
    state2.x87 = Some(od_isa::state::X87State::fixture_seed());
    state2.gpr[0] = DATA;
    state2.xcr0 = Some(0b111);
    state2.sse.as_mut().unwrap().ymm_hi[3] = [0; 16];
    let mut mem2 = Ram::new(CODE, &code_load);
    mem2.fill(
        DATA,
        &mem.bytes[DATA as usize..DATA as usize + 0x1000].to_vec(),
    );
    let outcome = execute::step(&mut state2, &mut mem2, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(state2.sse.as_ref().unwrap().ymm_hi[3], [0xab; 16]);

    // XGETBV (0f 01 d0) with ECX=0 -> EDX:EAX = XCR0 = 7
    let code_gbv = [0x0f, 0x01, 0xd0];
    let mut state3 = state_with(0);
    state3.x87 = Some(od_isa::state::X87State::fixture_seed());
    state3.xcr0 = Some(7);
    state3.gpr[od_isa::Register::Rcx as usize] = 0;
    let mut mem3 = Ram::new(CODE, &code_gbv);
    let outcome = execute::step(&mut state3, &mut mem3, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(state3.gpr[od_isa::Register::Rax as usize] & 0xffff_ffff, 7);

    // OSXSAVE=0 under FP-init profile -> #UD, nothing saved.
    let mut state4 = LongModeState::default();
    state4.rip = CODE;
    state4.activity = Some(od_isa::CpuActivity::Running);
    state4.sti_shadow = Some(od_isa::StiShadow::Clear);
    state4.cr0 = Some(0x8001_0033);
    state4.cr4 = Some(CR4_OSFXSR);
    state4.xcr0 = Some(7);
    state4.gpr[0] = DATA;
    state4.sse = Some(SseState {
        xmm: [[0; 16]; 16],
        ymm_hi: [[0x5a; 16]; 16],
        mxcsr: 0x1f80,
    });
    let mut mem4 = Ram::new(CODE, &code_save);
    let result = execute::run_with_cr4_profile(
        &mut state4,
        &mut mem4,
        RunConfig {
            instruction_budget: 1,
            stop_rip: None,
            context: AccessContext::default(),
        },
        Cr4Profile::FpInitLong64V1,
        || false,
    );
    assert_eq!(result.instructions_executed, 0, "{result:?}");
    let _ = &mem4;
}

/// VMOVDQU (F3 0F 6F/7F): unaligned 256-bit load/store (clang: `vmovdqu ymm3, [rax]`
/// = C5 FE 6F 18, `vmovdqu [rbx], ymm3` = C5 FE 7F 1B).
#[test]
fn vex_movdqu_unaligned_load_store() {
    let load = [0xc5, 0xfe, 0x6f, 0x18];
    let decoded = long_decode::decode(&mut Ram::new(CODE, &load), CODE, AccessContext::default())
        .expect("VMOVDQU load decodes");
    assert!(
        matches!(
            decoded.operation,
            Operation::VexMove128 {
                bits: 256,
                store: false,
                aligned: false,
                xmm: 3,
                ..
            }
        ),
        "{:?}",
        decoded.operation
    );
    let mut state = state_with(0);
    state.x87 = Some(od_isa::state::X87State::fixture_seed());
    state.gpr[0] = DATA + 1;
    let mut mem = Ram::new(CODE, &load);
    let mut buf = vec![0u8; 0x1010];
    for i in 0..64 {
        buf[i] = i as u8;
    }
    mem.fill(DATA, &buf);
    let outcome = execute::step(&mut state, &mut mem, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let sse = state.sse.as_ref().unwrap();
    assert_eq!(sse.xmm[3][0], 1);
    assert_eq!(sse.xmm[3][15], 16);
    assert_eq!(sse.ymm_hi[3][0], 17);
    assert_eq!(sse.ymm_hi[3][15], 32);

    let store = [0xc5, 0xfe, 0x7f, 0x1b];
    let mut state = state_with(0);
    state.x87 = Some(od_isa::state::X87State::fixture_seed());
    state.gpr[3] = DATA + 3;
    {
        let sse = state.sse.as_mut().unwrap();
        sse.xmm[3] = [0xa5; 16];
        sse.ymm_hi[3] = [0x5a; 16];
    }
    let mut mem = Ram::new(CODE, &store);
    mem.fill(DATA, &vec![0u8; 0x1010]);
    let outcome = execute::step(&mut state, &mut mem, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(mem.bytes[(DATA + 3) as usize], 0xa5);
    assert_eq!(mem.bytes[(DATA + 18) as usize], 0xa5);
    assert_eq!(mem.bytes[(DATA + 19) as usize], 0x5a);
    assert_eq!(mem.bytes[(DATA + 34) as usize], 0x5a);
}

/// VPABSD ymm7, ymm8 (C4 C2 7D 1E F8) and VPABSB xmm9, xmm10 (C4 42 79 1C CA),
/// assembler-verified: lane-wise unsigned magnitudes, INT_MIN maps to itself.
#[test]
fn vex_pabs_lane_wise() {
    let words = |words: [i32; 4]| {
        let mut bytes = [0u8; 16];
        for (i, w) in words.iter().enumerate() {
            bytes[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        bytes
    };
    let code = [0xc4, 0xc2, 0x7d, 0x1e, 0xf8];
    let decoded = long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
        .expect("VPABSD decodes");
    assert!(matches!(
        decoded.operation,
        Operation::VexCross {
            kind: od_isa::long_decode::VexCrossKind::Pabsd,
            bits: 256,
            destination: 7,
            source: Sse3Source::Register(8),
            ..
        }
    ));
    let mut state = state_with(0);
    {
        let sse = state.sse.as_mut().unwrap();
        sse.xmm[8] = words([i32::MIN, -5, 7, 0]);
        sse.ymm_hi[8] = words([42, -1, i32::MAX, -2147483647]);
    }
    let mut mem = Ram::new(CODE, &code);
    let outcome = execute::step(&mut state, &mut mem, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let sse = state.sse.as_ref().unwrap();
    let get = |bytes: &[u8; 16], lane: usize| {
        u32::from_le_bytes(bytes[lane * 4..lane * 4 + 4].try_into().unwrap())
    };
    assert_eq!(get(&sse.xmm[7], 0), 0x8000_0000);
    assert_eq!(get(&sse.xmm[7], 1), 5);
    assert_eq!(get(&sse.xmm[7], 2), 7);
    assert_eq!(get(&sse.ymm_hi[7], 0), 42);
    assert_eq!(get(&sse.ymm_hi[7], 2), i32::MAX as u32);
    assert_eq!(get(&sse.ymm_hi[7], 3), 2147483647);

    // VPABSB xmm9, xmm10 (128-bit: upper half zeroed).
    let code2 = [0xc4, 0x42, 0x79, 0x1c, 0xca];
    let mut state2 = state_with(0);
    {
        let sse = state2.sse.as_mut().unwrap();
        sse.xmm[10] = [
            (-128i8) as u8,
            (-1i8) as u8,
            0,
            127,
            5,
            (-5i8) as u8,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0xff,
        ];
        sse.ymm_hi[9] = [0xee; 16];
    }
    let mut mem2 = Ram::new(CODE, &code2);
    let outcome = execute::step(&mut state2, &mut mem2, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let s2 = state2.sse.as_ref().unwrap();
    assert_eq!(&s2.xmm[9][..6], &[128u8, 1, 0, 127, 5, 5]);
    assert_eq!(s2.xmm[9][15], 1);
    assert_eq!(s2.ymm_hi[9], [0; 16], "VEX.128 zeroes the upper half");
}

/// VEX shifts by imm8, assembler-verified encodings:
/// `vpsllw xmm0, xmm1, 3` = C5 F9 71 F1 03; `vpsrad ymm3, ymm2, 5` = C5 E5 72 E2 05;
/// `vpsrldq xmm4, xmm5, 2` = C5 D9 73 DD 02; `vpsrlw xmm11, xmm12, 7` =
/// C4 C1 21 71 D4 07; `vpsllw ymm2, [rax], 3` = C5 ED 71 30 03 (VEX form).
#[test]
fn vex_shift_imm_forms() {
    let word = |words: [u16; 8]| {
        let mut bytes = [0u8; 16];
        for (i, w) in words.iter().enumerate() {
            bytes[i * 2..i * 2 + 2].copy_from_slice(&w.to_le_bytes());
        }
        bytes
    };

    // VPSLLW xmm0, xmm1, 3.
    let code = [0xc5, 0xf9, 0x71, 0xf1, 0x03];
    let decoded = long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
        .expect("VPSLLW decodes");
    assert!(matches!(
        decoded.operation,
        Operation::VexShiftImm {
            kind: od_isa::long_decode::VexShiftImmKind::Psllw,
            bits: 128,
            destination: 0,
            source: Sse3Source::Register(1),
            immediate: 3,
        }
    ));
    let mut state = state_with(0);
    {
        let sse = state.sse.as_mut().unwrap();
        sse.xmm[1] = word([0x0001, 0x8000, 0x00ff, 0x1234, 0, 0, 0, 0]);
        sse.ymm_hi[0] = [0xee; 16];
    }
    let mut mem = Ram::new(CODE, &code);
    let outcome = execute::step(&mut state, &mut mem, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let sse = state.sse.as_ref().unwrap();
    let got =
        |bytes: &[u8; 16], lane: usize| u16::from_le_bytes([bytes[lane * 2], bytes[lane * 2 + 1]]);
    assert_eq!(
        [
            got(&sse.xmm[0], 0),
            got(&sse.xmm[0], 1),
            got(&sse.xmm[0], 2),
            got(&sse.xmm[0], 3)
        ],
        [8, 0, 0x7f8, 0x91a0]
    );
    assert_eq!(sse.ymm_hi[0], [0; 16], "VEX.128 zeroes the upper half");

    // VPSRAD ymm3, ymm2, 5 (arithmetic, both lanes).
    let code = [0xc5, 0xe5, 0x72, 0xe2, 0x05];
    let dword = |words: [i32; 4]| {
        let mut bytes = [0u8; 16];
        for (i, w) in words.iter().enumerate() {
            bytes[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        bytes
    };
    let mut state = state_with(0);
    {
        let sse = state.sse.as_mut().unwrap();
        sse.xmm[2] = dword([-32, 64, -1, 100]);
        sse.ymm_hi[2] = dword([31, -64, 0, 1]);
    }
    let mut mem = Ram::new(CODE, &code);
    let outcome = execute::step(&mut state, &mut mem, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let sse = state.sse.as_ref().unwrap();
    let getd = |bytes: &[u8; 16], lane: usize| {
        i32::from_le_bytes(bytes[lane * 4..lane * 4 + 4].try_into().unwrap())
    };
    assert_eq!(
        [
            getd(&sse.xmm[3], 0),
            getd(&sse.xmm[3], 1),
            getd(&sse.xmm[3], 3)
        ],
        [-1, 2, 3]
    );
    assert_eq!([getd(&sse.ymm_hi[3], 1), getd(&sse.ymm_hi[3], 3)], [-2, 0]);

    // VPSRLDQ xmm4, xmm5, 2 (byte shift within the lane).
    let code = [0xc5, 0xd9, 0x73, 0xdd, 0x02];
    let mut state = state_with(0);
    {
        let sse = state.sse.as_mut().unwrap();
        sse.xmm[5] = core::array::from_fn(|i| i as u8);
        sse.ymm_hi[4] = [0xee; 16];
    }
    let mut mem = Ram::new(CODE, &code);
    let outcome = execute::step(&mut state, &mut mem, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let sse = state.sse.as_ref().unwrap();
    assert_eq!(&sse.xmm[4][..4], &[2u8, 3, 4, 5]);
    assert_eq!(&sse.xmm[4][14..], &[0u8, 0]);
    assert_eq!(sse.ymm_hi[4], [0; 16]);

    // VPSRLW xmm11, xmm12, 7 (three-byte VEX; destination in vvvv).
    let code = [0xc4, 0xc1, 0x21, 0x71, 0xd4, 0x07];
    let mut state = state_with(0);
    {
        let sse = state.sse.as_mut().unwrap();
        sse.xmm[12] = word([0x8000, 0x00ff, 0, 0, 0, 0, 0, 0]);
    }
    let mut mem = Ram::new(CODE, &code);
    let outcome = execute::step(&mut state, &mut mem, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let sse = state.sse.as_ref().unwrap();
    assert_eq!([got(&sse.xmm[11], 0), got(&sse.xmm[11], 1)], [0x100, 1]);

    // VPSLLW ymm2, [rax], 3 (32-byte aligned memory source).
    let code = [0xc5, 0xed, 0x71, 0x30, 0x03];
    let decoded = long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
        .expect("VPSLLW mem decodes");
    assert!(matches!(
        decoded.operation,
        Operation::VexShiftImm {
            bits: 256,
            destination: 2,
            ..
        }
    ));
    let mut state = state_with(0);
    state.x87 = Some(od_isa::state::X87State::fixture_seed());
    state.gpr[0] = DATA;
    let mut mem = Ram::new(CODE, &code);
    let mut buf = vec![0u8; 0x1010];
    buf[0..2].copy_from_slice(&0x0002u16.to_le_bytes());
    buf[16..18].copy_from_slice(&0x0004u16.to_le_bytes());
    mem.fill(DATA, &buf);
    let outcome = execute::step(&mut state, &mut mem, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let sse = state.sse.as_ref().unwrap();
    assert_eq!(got(&sse.xmm[2], 0), 16);
    assert_eq!(got(&sse.ymm_hi[2], 0), 32);
}

/// XSETBV (0F 01 D1) writes XCR0 under its gates (TURBO_AVX A5 completion):
/// ECX must select XCR0, unsupported bits #GP(0).
#[test]
fn xsetbv_writes_xcr0_under_gates() {
    let code = [0x0f, 0x01, 0xd1];
    let decoded = long_decode::decode(
        &mut Ram::new(CODE, &code),
        CODE,
        AccessContext {
            privilege: od_isa::PrivilegeLevel::Ring0,
            ..AccessContext::default()
        },
    )
    .expect("XSETBV decodes");
    assert!(matches!(decoded.operation, Operation::Xsetbv));

    let mut state = state_with(0);
    state.x87 = Some(od_isa::state::X87State::fixture_seed());
    state.gpr[Register::Rcx as usize] = 0;
    state.gpr[Register::Rax as usize] = 0b111;
    state.gpr[Register::Rdx as usize] = 0;
    let mut mem = Ram::new(CODE, &code);
    let outcome = execute::step(
        &mut state,
        &mut mem,
        AccessContext {
            privilege: od_isa::PrivilegeLevel::Ring0,
            ..AccessContext::default()
        },
    )
    .unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(state.xcr0, Some(0b111));

    // Unsupported bit 3 -> #GP(0), XCR0 unchanged.
    state.rip = CODE;
    state.gpr[Register::Rax as usize] = 0b1011;
    let outcome = execute::step(
        &mut state,
        &mut mem,
        AccessContext {
            privilege: od_isa::PrivilegeLevel::Ring0,
            ..AccessContext::default()
        },
    )
    .unwrap();
    assert!(
        matches!(outcome, StepOutcome::Fault(ref f) if f.vector == 13),
        "{outcome:?}"
    );
    assert_eq!(state.xcr0, Some(0b111));

    // ECX != 0 -> #GP(0) (SDM XSETBV exception list).
    state.rip = CODE;
    state.gpr[Register::Rax as usize] = 0b111;
    state.gpr[Register::Rcx as usize] = 1;
    let outcome = execute::step(
        &mut state,
        &mut mem,
        AccessContext {
            privilege: od_isa::PrivilegeLevel::Ring0,
            ..AccessContext::default()
        },
    )
    .unwrap();
    assert!(
        matches!(outcome, StepOutcome::Fault(ref f) if f.vector == 13),
        "{outcome:?}"
    );
    assert_eq!(state.xcr0, Some(0b111));

    // Illegal values: x87 bit clear (000/010) and YMM without SSE (100) #GP(0).
    for bad in [0b000u64, 0b010, 0b100] {
        state.rip = CODE;
        state.gpr[Register::Rcx as usize] = 0;
        state.gpr[Register::Rax as usize] = bad;
        let outcome = execute::step(
            &mut state,
            &mut mem,
            AccessContext {
                privilege: od_isa::PrivilegeLevel::Ring0,
                ..AccessContext::default()
            },
        )
        .unwrap();
        assert!(
            matches!(outcome, StepOutcome::Fault(ref f) if f.vector == 13),
            "xcr0 {bad:#b}: {outcome:?}"
        );
        assert_eq!(state.xcr0, Some(0b111));
    }

    // CPL3 -> #GP(0) (the executor's own privilege gate).
    state.rip = CODE;
    state.gpr[Register::Rcx as usize] = 0;
    state.gpr[Register::Rax as usize] = 0b111;
    let outcome = execute::step(
        &mut state,
        &mut mem,
        AccessContext {
            privilege: od_isa::PrivilegeLevel::Ring3,
            ..AccessContext::default()
        },
    )
    .unwrap();
    assert!(
        matches!(outcome, StepOutcome::Fault(ref f) if f.vector == 13),
        "cpl3: {outcome:?}"
    );
    assert_eq!(state.xcr0, Some(0b111));

    // OSXSAVE clear -> #UD before executing (FP-init profile routing, as in
    // `vex_without_osxsave_is_ud`): nothing executes, XCR0 unchanged.
    {
        use od_isa::execute::{Cr4Profile, RunConfig};
        state.rip = CODE;
        state.activity = Some(od_isa::CpuActivity::Running);
        state.sti_shadow = Some(od_isa::StiShadow::Clear);
        state.cr0 = Some(0x8001_0033);
        state.cr4 = Some(1 << 9); // OSFXSR set, OSXSAVE clear
        state.gpr[Register::Rcx as usize] = 0;
        state.gpr[Register::Rax as usize] = 0b111;
        let mut mem = Ram::new(CODE, &code);
        let result = execute::run_with_cr4_profile(
            &mut state,
            &mut mem,
            RunConfig {
                instruction_budget: 1,
                stop_rip: None,
                context: AccessContext {
                    privilege: od_isa::PrivilegeLevel::Ring0,
                    ..AccessContext::default()
                },
            },
            Cr4Profile::FpInitLong64V1,
            || false,
        );
        assert_eq!(result.instructions_executed, 0, "osxsave clear: {result:?}");
        assert_eq!(state.xcr0, Some(0b111));
        state.cr0 = None;
        state.cr4 = None;
        state.activity = None;
        state.sti_shadow = None;
    }

    // XGETBV with ECX != 0 -> #GP(0) (same invalid-XCR rule).
    let xgetbv = [0x0f, 0x01, 0xd0];
    let mut mem = Ram::new(CODE, &xgetbv);
    state.rip = CODE;
    state.gpr[Register::Rcx as usize] = 1;
    let outcome = execute::step(
        &mut state,
        &mut mem,
        AccessContext {
            privilege: od_isa::PrivilegeLevel::Ring0,
            ..AccessContext::default()
        },
    )
    .unwrap();
    assert!(
        matches!(outcome, StepOutcome::Fault(ref f) if f.vector == 13),
        "xgetbv ecx: {outcome:?}"
    );
}

/// A 256-bit VEX form with a modelled XCR0 lacking YMM is #UD(6) before
/// anything changes; an unmodelled XCR0 stays permissive (bare profile).
#[test]
fn vex256_requires_xcr0_yumm_when_modelled() {
    let code = [0xc5, 0xf4, 0x58, 0xc2]; // vaddps ymm0, ymm1, ymm2
    let mut state = state_with(0);
    state.xcr0 = Some(0b011);
    {
        let sse = state.sse.as_mut().unwrap();
        sse.xmm[1] = f32x4(1.0, 2.0, 3.0, 4.0);
        sse.xmm[2] = f32x4(10.0, 20.0, 30.0, 40.0);
        sse.xmm[0] = f32x4(-1.0, -1.0, -1.0, -1.0);
    }
    let mut mem = Ram::new(CODE, &code);
    mem.fill(DATA, &vec![0u8; 0x1000]);
    let outcome = execute::step(
        &mut state,
        &mut mem,
        AccessContext {
            privilege: od_isa::PrivilegeLevel::Ring0,
            ..AccessContext::default()
        },
    )
    .unwrap();
    assert!(
        matches!(outcome, StepOutcome::Fault(ref f) if f.vector == 6),
        "{outcome:?}"
    );
    assert_eq!(
        get_f32(&state.sse.as_ref().unwrap().xmm[0], 0),
        -1.0,
        "destination untouched"
    );

    // SSE disabled in a modelled XCR0 faults every VEX form, 256-bit included
    // (0b101/0b100 have YMM set but SSE clear — states XSETBV itself refuses,
    // constructed here directly): #UD(6), destination untouched.
    for xcr0 in [0b101u64, 0b100, 0b001] {
        state.xcr0 = Some(xcr0);
        state.rip = CODE;
        let outcome = execute::step(
            &mut state,
            &mut mem,
            AccessContext {
                privilege: od_isa::PrivilegeLevel::Ring0,
                ..AccessContext::default()
            },
        )
        .unwrap();
        assert!(
            matches!(outcome, StepOutcome::Fault(ref f) if f.vector == 6),
            "xcr0 {xcr0:#b}: {outcome:?}"
        );
        assert_eq!(
            get_f32(&state.sse.as_ref().unwrap().xmm[0], 0),
            -1.0,
            "xcr0 {xcr0:#b}: destination untouched"
        );
    }

    // With YMM enabled the same form retires and writes both lanes.
    state.xcr0 = Some(0b111);
    let outcome = execute::step(
        &mut state,
        &mut mem,
        AccessContext {
            privilege: od_isa::PrivilegeLevel::Ring0,
            ..AccessContext::default()
        },
    )
    .unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(get_f32(&state.sse.as_ref().unwrap().xmm[0], 0), 11.0);
}

/// Saturation edges of the VEX shift-by-imm8 forms and the invalid digit:
/// counts at/above the element width zero (logical) or sign-fill (arithmetic),
/// byte shifts at/above 16 zero the lane; an unknown ModRM.reg digit refuses.
#[test]
fn vex_shift_imm_saturation_and_invalid_digit() {
    let word = |words: [u16; 8]| {
        let mut bytes = [0u8; 16];
        for (i, w) in words.iter().enumerate() {
            bytes[i * 2..i * 2 + 2].copy_from_slice(&w.to_le_bytes());
        }
        bytes
    };
    let dword = |words: [i32; 4]| {
        let mut bytes = [0u8; 16];
        for (i, w) in words.iter().enumerate() {
            bytes[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        bytes
    };

    // VPSLLW xmm0, xmm1, 16 -> all zero (count == element width).
    let code = [0xc5, 0xf9, 0x71, 0xf1, 16];
    let mut state = state_with(0);
    state.sse.as_mut().unwrap().xmm[1] = word([0xffff; 8]);
    let mut mem = Ram::new(CODE, &code);
    let outcome = execute::step(&mut state, &mut mem, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(state.sse.as_ref().unwrap().xmm[0], [0; 16]);

    // VPSLLW xmm0, xmm1, 255 -> all zero (count above the width).
    let code = [0xc5, 0xf9, 0x71, 0xf1, 0xff];
    let mut state = state_with(0);
    state.sse.as_mut().unwrap().xmm[1] = word([0xffff; 8]);
    let mut mem = Ram::new(CODE, &code);
    let outcome = execute::step(&mut state, &mut mem, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(state.sse.as_ref().unwrap().xmm[0], [0; 16]);

    // VPSRAD xmm0, xmm1, 40 -> sign fill (count above 31 saturates).
    let code = [0xc5, 0xf9, 0x72, 0xe1, 40];
    let mut state = state_with(0);
    state.sse.as_mut().unwrap().xmm[1] = dword([-0x4000_0000, 0x4000_0000, -1, 7]);
    let mut mem = Ram::new(CODE, &code);
    let outcome = execute::step(&mut state, &mut mem, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let got = state.sse.as_ref().unwrap().xmm[0];
    let getd = |lane: usize| i32::from_le_bytes(got[lane * 4..lane * 4 + 4].try_into().unwrap());
    assert_eq!([getd(0), getd(1), getd(2), getd(3)], [-1, 0, -1, 0]);

    // VPSLLDQ xmm0, xmm1, 16 -> zero lane (byte count == lane width).
    let code = [0xc5, 0xf9, 0x73, 0xf9, 16];
    let mut state = state_with(0);
    state.sse.as_mut().unwrap().xmm[1] = [0x7f; 16];
    let mut mem = Ram::new(CODE, &code);
    let outcome = execute::step(&mut state, &mut mem, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(state.sse.as_ref().unwrap().xmm[0], [0; 16]);

    // Invalid digit (ModRM.reg = 0) refuses to decode.
    let bad = [0xc5, 0xf9, 0x71, 0xc1, 1];
    assert!(
        long_decode::decode(&mut Ram::new(CODE, &bad), CODE, AccessContext::default()).is_err()
    );
}

/// VPABSD from memory (C4 E2 79 1E 00 = `vpabsd xmm0, [rax]`): AVX memory operands
/// are unaligned-tolerant; magnitudes execute at misaligned and aligned addresses alike.
#[test]
fn vex_pabsd_memory_alignment() {
    let code = [0xc4, 0xe2, 0x79, 0x1e, 0x00];
    let dword = |words: [i32; 4]| {
        let mut bytes = [0u8; 16];
        for (i, w) in words.iter().enumerate() {
            bytes[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        bytes
    };
    let mut state = state_with(0);
    state.gpr[Register::Rax as usize] = DATA + 1;
    let mut mem = Ram::new(CODE, &code);
    mem.fill(DATA, &vec![0u8; 0x1010]);
    mem.fill(DATA + 1, &dword([i32::MIN, -3, 9, 0]));
    let outcome = execute::step(&mut state, &mut mem, AccessContext::default()).unwrap();
    assert!(
        matches!(outcome, StepOutcome::Advanced),
        "misaligned: {outcome:?}"
    );
    let got = state.sse.as_ref().unwrap().xmm[0];
    let getu = |lane: usize| u32::from_le_bytes(got[lane * 4..lane * 4 + 4].try_into().unwrap());
    assert_eq!([getu(0), getu(1)], [0x8000_0000, 3]);

    // 16-byte aligned but not 32-byte aligned executes at VEX.128.
    state.gpr[Register::Rax as usize] = DATA + 16;
    mem.fill(DATA + 16, &dword([i32::MIN, -3, 9, 0]));
    let outcome = execute::step(&mut state, &mut mem, AccessContext::default()).unwrap();
    assert!(
        matches!(outcome, StepOutcome::Advanced),
        "16-aligned: {outcome:?}"
    );
    let got = state.sse.as_ref().unwrap().xmm[0];
    let getu = |lane: usize| u32::from_le_bytes(got[lane * 4..lane * 4 + 4].try_into().unwrap());
    assert_eq!([getu(0), getu(1)], [0x8000_0000, 3]);

    state.gpr[Register::Rax as usize] = DATA;
    mem.fill(DATA, &dword([i32::MIN, -3, 9, 0]));
    let outcome = execute::step(&mut state, &mut mem, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let got = state.sse.as_ref().unwrap().xmm[0];
    let getu = |lane: usize| u32::from_le_bytes(got[lane * 4..lane * 4 + 4].try_into().unwrap());
    assert_eq!([getu(0), getu(1), getu(2), getu(3)], [0x8000_0000, 3, 9, 0]);
}

/// VMOVDQU at 128 bits (C5 FA 6F 18 = `vmovdqu xmm3, [rax]`): unaligned load,
/// upper half zeroed.
#[test]
fn vex_movdqu_128_load() {
    let code = [0xc5, 0xfa, 0x6f, 0x18];
    let mut state = state_with(0);
    state.x87 = Some(od_isa::state::X87State::fixture_seed());
    state.gpr[Register::Rax as usize] = DATA + 5;
    {
        let sse = state.sse.as_mut().unwrap();
        sse.ymm_hi[3] = [0xee; 16];
    }
    let mut mem = Ram::new(CODE, &code);
    let mut buf = vec![0u8; 0x1010];
    for i in 0..32 {
        buf[i] = 0x80u8.wrapping_add(i as u8);
    }
    mem.fill(DATA, &buf);
    let outcome = execute::step(&mut state, &mut mem, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let sse = state.sse.as_ref().unwrap();
    assert_eq!(sse.xmm[3][0], 0x85);
    assert_eq!(sse.xmm[3][15], 0x94);
    assert_eq!(sse.ymm_hi[3], [0; 16]);
}

/// VBROADCASTSS ymm0, [rax] (C4 E2 7D 18 00, assembler-verified) from an
/// unaligned address: broadcast loads carry no alignment requirement (the
/// PABS alignment rule must not leak into the wide-broadcast path).
#[test]
fn vex_broadcastss_unaligned_memory_executes() {
    let code = [0xc4, 0xe2, 0x7d, 0x18, 0x00];
    let mut state = state_with(0);
    state.gpr[Register::Rax as usize] = DATA + 1;
    let mut mem = Ram::new(CODE, &code);
    mem.fill(DATA, &f32x4(2.5, 0.0, 0.0, 0.0));
    let outcome = execute::step(&mut state, &mut mem, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let sse = state.sse.as_ref().unwrap();
    // The dword at DATA+1 is 0x40200000 >> 8 bytes shifted: bytes are
    // [00 00 20 40] at DATA..DATA+4, so [DATA+1..] starts 00 20 40 00.
    let expect = u32::from_le_bytes([0x00, 0x20, 0x40, 0x00]);
    for lane in 0..4 {
        assert_eq!(
            u32::from_le_bytes(sse.xmm[0][lane * 4..lane * 4 + 4].try_into().unwrap()),
            expect,
            "low lane {lane}"
        );
    }
    for lane in 0..4 {
        assert_eq!(
            u32::from_le_bytes(sse.ymm_hi[0][lane * 4..lane * 4 + 4].try_into().unwrap()),
            expect,
            "high lane {lane}"
        );
    }
}

/// VPBROADCASTQ (`66 0F38.W0 59`) replicates the source low qword across
/// the selected vector width. Register sources use only their low qword;
/// memory sources read exactly one qword.
#[test]
fn vex_pbroadcastq_register_and_memory_forms() {
    for (code, expected_lanes) in [
        (&[0xc4, 0xe2, 0x79, 0x59, 0xc2][..], 2usize),
        (&[0xc4, 0xe2, 0x7d, 0x59, 0xc2][..], 4usize),
    ] {
        let decoded =
            long_decode::decode(&mut Ram::new(CODE, code), CODE, AccessContext::default())
                .expect("VPBROADCASTQ register form decodes");
        assert!(matches!(
            decoded.operation,
            Operation::VexCross {
                kind: od_isa::long_decode::VexCrossKind::Broadcastq,
                destination: 0,
                source: Sse3Source::Register(2),
                ..
            }
        ));

        let source = 0x1122_3344_5566_7788u64;
        let mut state = state_with(0);
        state.sse.as_mut().unwrap().xmm[2][..8].copy_from_slice(&source.to_le_bytes());
        let mut mem = Ram::new(CODE, code);
        let outcome = execute::step(&mut state, &mut mem, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
        let sse = state.sse.as_ref().unwrap();
        for lane in 0..expected_lanes {
            let bytes = if lane < 2 {
                &sse.xmm[0][lane * 8..lane * 8 + 8]
            } else {
                &sse.ymm_hi[0][(lane - 2) * 8..(lane - 2) * 8 + 8]
            };
            assert_eq!(bytes, &source.to_le_bytes(), "register result lane {lane}");
        }
        if expected_lanes == 2 {
            assert_eq!(sse.ymm_hi[0], [0; 16], "VEX.128 zeroes the upper half");
        }
    }

    let source = 0x8877_6655_4433_2211u64;
    for (code, expected_lanes) in [
        (&[0xc4, 0xe2, 0x79, 0x59, 0x00][..], 2usize),
        (&[0xc4, 0xe2, 0x7d, 0x59, 0x00][..], 4usize),
    ] {
        let mut state = state_with(0);
        state.gpr[Register::Rax as usize] = DATA;
        let mut mem = Ram::new(CODE, code);
        mem.fill(DATA, &source.to_le_bytes());
        let outcome = execute::step(&mut state, &mut mem, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
        let sse = state.sse.as_ref().unwrap();
        for lane in 0..expected_lanes {
            let bytes = if lane < 2 {
                &sse.xmm[0][lane * 8..lane * 8 + 8]
            } else {
                &sse.ymm_hi[0][(lane - 2) * 8..(lane - 2) * 8 + 8]
            };
            assert_eq!(bytes, &source.to_le_bytes(), "memory result lane {lane}");
        }
    }
}

/// A VEX.128 form with a modelled XCR0 lacking SSE or YMM is #UD(6): the form
/// zeroes bits 255:128, so it state-accesses YMM like the 256-bit forms (Intel
/// SDM Vol. 2A OSXSAVE table). With both enabled it retires.
#[test]
fn vex128_requires_xcr0_sse_when_modelled() {
    let code = [0xc5, 0xf0, 0x58, 0xc2]; // vaddps xmm0, xmm1, xmm2
    let mut state = state_with(0);
    state.xcr0 = Some(0b001);
    {
        let sse = state.sse.as_mut().unwrap();
        sse.xmm[1] = f32x4(1.0, 2.0, 3.0, 4.0);
        sse.xmm[2] = f32x4(10.0, 20.0, 30.0, 40.0);
        sse.xmm[0] = f32x4(-1.0, -1.0, -1.0, -1.0);
    }
    let mut mem = Ram::new(CODE, &code);
    mem.fill(DATA, &vec![0u8; 0x1000]);
    let outcome = execute::step(
        &mut state,
        &mut mem,
        AccessContext {
            privilege: od_isa::PrivilegeLevel::Ring0,
            ..AccessContext::default()
        },
    )
    .unwrap();
    assert!(
        matches!(outcome, StepOutcome::Fault(ref f) if f.vector == 6),
        "{outcome:?}"
    );
    assert_eq!(get_f32(&state.sse.as_ref().unwrap().xmm[0], 0), -1.0);

    // SSE without YMM is still #UD at 128 bits (the upper zeroing accesses YMM state).
    state.xcr0 = Some(0b011);
    state.rip = CODE;
    let outcome = execute::step(
        &mut state,
        &mut mem,
        AccessContext {
            privilege: od_isa::PrivilegeLevel::Ring0,
            ..AccessContext::default()
        },
    )
    .unwrap();
    assert!(
        matches!(outcome, StepOutcome::Fault(ref f) if f.vector == 6),
        "{outcome:?}"
    );
    assert_eq!(get_f32(&state.sse.as_ref().unwrap().xmm[0], 0), -1.0);

    state.xcr0 = Some(0b111);
    state.rip = CODE;
    let outcome = execute::step(
        &mut state,
        &mut mem,
        AccessContext {
            privilege: od_isa::PrivilegeLevel::Ring0,
            ..AccessContext::default()
        },
    )
    .unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(get_f32(&state.sse.as_ref().unwrap().xmm[0], 0), 11.0);
}

/// Oracle cases for the VEX permute-index forms (Intel SDM Vol. 2B): expected vectors are
/// hand-computed from the lane/element rules, including the VEX.128 register forms that
/// used to panic on out-of-range lane iteration.
#[test]
fn vex_permute_oracle_cases() {
    fn run(code: &[u8], setup: impl Fn(&mut LongModeState)) -> LongModeState {
        let mut state = state_with(0);
        setup(&mut state);
        let mut mem = Ram::new(CODE, code);
        let outcome = execute::step(&mut state, &mut mem, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
        state
    }
    fn dwords(s: &LongModeState, reg: usize, hi: bool) -> [u32; 4] {
        let sse = s.sse.as_ref().unwrap();
        let lane = if hi { &sse.ymm_hi[reg] } else { &sse.xmm[reg] };
        std::array::from_fn(|i| u32::from_le_bytes(lane[i * 4..i * 4 + 4].try_into().unwrap()))
    }
    fn qwords(s: &LongModeState, reg: usize, hi: bool) -> [u64; 2] {
        let sse = s.sse.as_ref().unwrap();
        let lane = if hi { &sse.ymm_hi[reg] } else { &sse.xmm[reg] };
        std::array::from_fn(|i| u64::from_le_bytes(lane[i * 8..i * 8 + 8].try_into().unwrap()))
    }
    fn set_dwords(s: &mut LongModeState, reg: usize, hi: bool, vals: [u32; 4]) {
        let sse = s.sse.as_mut().unwrap();
        let lane = if hi {
            &mut sse.ymm_hi[reg]
        } else {
            &mut sse.xmm[reg]
        };
        for (i, v) in vals.iter().enumerate() {
            lane[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
    }
    fn set_qwords(s: &mut LongModeState, reg: usize, hi: bool, vals: [u64; 2]) {
        let sse = s.sse.as_mut().unwrap();
        let lane = if hi {
            &mut sse.ymm_hi[reg]
        } else {
            &mut sse.xmm[reg]
        };
        for (i, v) in vals.iter().enumerate() {
            lane[i * 8..i * 8 + 8].copy_from_slice(&v.to_le_bytes());
        }
    }

    // VPERMILPS xmm0, xmm1, xmm2 (128-bit): indices &3 per dword, data = src1.
    let s = run(&[0xc4, 0xe2, 0x71, 0x0c, 0xc2], |st| {
        set_dwords(st, 1, false, [10, 11, 12, 13]);
        set_dwords(
            st,
            2,
            false,
            [0xFFFF_FFFE, 0xFFFF_FFFD, 0xFFFF_FFFC, 0xFFFF_FFFB],
        );
    });
    assert_eq!(dwords(&s, 0, false), [12, 11, 10, 13]);
    // The ISSUE-843 repro encoding (same src1 = xmm1) with distinct data must not panic.
    let s = run(&[0xc4, 0xe2, 0x71, 0x0c, 0xc2], |st| {
        set_dwords(st, 1, false, [20, 21, 22, 23]);
        set_dwords(
            st,
            2,
            false,
            [0xFFFF_FFFE, 0xFFFF_FFFD, 0xFFFF_FFFC, 0xFFFF_FFFB],
        );
    });
    assert_eq!(dwords(&s, 0, false), [22, 21, 20, 23]);

    // VPERMILPD xmm0 (128): index bit 1 selects.
    let s = run(&[0xc4, 0xe2, 0x71, 0x0d, 0xc2], |st| {
        set_qwords(st, 1, false, [10, 11]);
        set_qwords(st, 2, false, [2, 0]);
    });
    assert_eq!(qwords(&s, 0, false), [11, 10]);

    // VPERMILPD ymm0 (256): control = 2 (bit 1) picks the odd qwords.
    let s = run(&[0xc4, 0xe2, 0x75, 0x0d, 0xc2], |st| {
        set_qwords(st, 1, false, [10, 11]);
        set_qwords(st, 1, true, [12, 13]);
        set_qwords(st, 2, false, [2, 2]);
        set_qwords(st, 2, true, [2, 2]);
    });
    assert_eq!(qwords(&s, 0, false), [11, 11]);
    assert_eq!(qwords(&s, 0, true), [13, 13]);

    // VPERMPS ymm0, ymm1(idx), ymm2(data): reversed dword indices.
    let s = run(&[0xc4, 0xe2, 0x75, 0x16, 0xc2], |st| {
        set_dwords(st, 2, false, [100, 101, 102, 103]);
        set_dwords(st, 2, true, [104, 105, 106, 107]);
        set_dwords(st, 1, false, [7, 6, 5, 4]);
        set_dwords(st, 1, true, [3, 2, 1, 0]);
    });
    assert_eq!(dwords(&s, 0, false), [107, 106, 105, 104]);
    assert_eq!(dwords(&s, 0, true), [103, 102, 101, 100]);

    // VPERMD ymm0, ymm1(idx), ymm2(data): dword indices &7 (integer twin of VPERMPS).
    let s = run(&[0xc4, 0xe2, 0x75, 0x36, 0xc2], |st| {
        set_dwords(st, 2, false, [100, 101, 102, 103]);
        set_dwords(st, 2, true, [104, 105, 106, 107]);
        set_dwords(st, 1, false, [7, 6, 5, 4]);
        set_dwords(st, 1, true, [3, 2, 1, 0]);
    });
    assert_eq!(dwords(&s, 0, false), [107, 106, 105, 104]);
    assert_eq!(dwords(&s, 0, true), [103, 102, 101, 100]);

    // VPERMPD ymm0, ymm2, 0x93: imm8 fields [3,0,1,2] select the four destination qwords.
    let s = run(&[0xc4, 0xe3, 0xfd, 0x01, 0xc2, 0x93], |st| {
        set_qwords(st, 2, false, [100, 101]);
        set_qwords(st, 2, true, [102, 103]);
    });
    assert_eq!(qwords(&s, 0, false), [103, 100]);
    assert_eq!(qwords(&s, 0, true), [101, 102]);

    // VINSERTF128 ymm0, ymm1, xmm2, 1: imm8[0] replaces the UPPER half.
    let s = run(&[0xc4, 0xe3, 0x75, 0x18, 0xc2, 0x01], |st| {
        set_qwords(st, 1, false, [1, 1]);
        set_qwords(st, 1, true, [1, 1]);
        set_qwords(st, 2, false, [9, 9]);
    });
    assert_eq!(qwords(&s, 0, false), [1, 1]);
    assert_eq!(qwords(&s, 0, true), [9, 9]);

    // VPERM2F128 selector 3 selects src2.hi for both halves (imm 0x33); bits 3/7 zero
    // the respective half instead (imm 0x08 / 0x80). Sources are [1]/[2] and [3]/[4]
    // byte fills per half, so every outcome is distinct.
    let perm2 = |imm: u8| -> LongModeState {
        run(&[0xc4, 0xe3, 0x75, 0x06, 0xc2, imm], |st| {
            let sse = st.sse.as_mut().unwrap();
            sse.xmm[1] = [1; 16];
            sse.ymm_hi[1] = [2; 16];
            sse.xmm[2] = [3; 16];
            sse.ymm_hi[2] = [4; 16];
        })
    };
    let s = perm2(0x33);
    assert_eq!(
        s.sse.as_ref().unwrap().xmm[0],
        [4; 16],
        "imm 0x33 lo = src2.hi"
    );
    assert_eq!(
        s.sse.as_ref().unwrap().ymm_hi[0],
        [4; 16],
        "imm 0x33 hi = src2.hi"
    );
    let s = perm2(0x08);
    assert_eq!(
        s.sse.as_ref().unwrap().xmm[0],
        [0; 16],
        "imm 0x08 lo zeroed by bit 3"
    );
    assert_eq!(
        s.sse.as_ref().unwrap().ymm_hi[0],
        [1; 16],
        "imm 0x08 hi = src1.lo"
    );
    let s = perm2(0x80);
    assert_eq!(
        s.sse.as_ref().unwrap().xmm[0],
        [1; 16],
        "imm 0x80 lo = src1.lo"
    );
    assert_eq!(
        s.sse.as_ref().unwrap().ymm_hi[0],
        [0; 16],
        "imm 0x80 hi zeroed by bit 7"
    );

    // VPMOVMSKB: bit per BYTE (0x80 everywhere -> all ones).
    let s = run(&[0xc5, 0xfd, 0xd7, 0xc2], |st| {
        let sse = st.sse.as_mut().unwrap();
        sse.xmm[2] = [0x80; 16];
        sse.ymm_hi[2] = [0x80; 16];
    });
    assert_eq!(s.gpr[Register::Rax as usize], 0xFFFF_FFFF);
}

/// A memory backend that refuses reads: `VEXTRACTF128 [rax], ymm0, 1` must still store.
struct WriteOnlyMem(Ram);

impl GuestMemory for WriteOnlyMem {
    fn fetch(&mut self, address: u64, context: AccessContext) -> Result<u8, MemoryError> {
        self.0.fetch(address, context)
    }
    fn read(
        &mut self,
        _address: u64,
        _context: AccessContext,
        _out: &mut [u8],
    ) -> Result<(), MemoryError> {
        Err(MemoryError::Backend("read forbidden".into()))
    }
    fn write(
        &mut self,
        address: u64,
        context: AccessContext,
        data: &[u8],
    ) -> Result<(), MemoryError> {
        self.0.write(address, context, data)
    }
    fn mfence(&mut self, _context: AccessContext) -> Result<(), MemoryError> {
        Ok(())
    }
}

#[test]
fn vextractf128_store_needs_no_read() {
    let code = [0xc4, 0xe3, 0x7d, 0x19, 0x00, 0x01]; // vextractf128 [rax], ymm0, 1
    let mut state = state_with(0);
    state.gpr[Register::Rax as usize] = DATA;
    state.sse.as_mut().unwrap().ymm_hi[0] = [7; 16];
    let mut mem = WriteOnlyMem(Ram::new(CODE, &code));
    let outcome = execute::step(&mut state, &mut mem, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(&mem.0.bytes[DATA as usize..DATA as usize + 16], &[7u8; 16]);
}

/// The scalar merge (VMOVSS register form) runs the full XCR0 gate: without modelled
/// SSE or YMM it is #UD(6) even though it writes only XMM (it zeroes bits 255:128).
#[test]
fn vex_scalar_merge_xcr0_gate() {
    let code = [0xc5, 0xf2, 0x10, 0xc2]; // vmovss xmm0, xmm1, xmm2
    for (xcr0, commits) in [
        (None, true),
        (Some(0b001), false),
        (Some(0b011), false),
        (Some(0b111), true),
    ] {
        let mut state = state_with(0);
        state.xcr0 = xcr0;
        {
            let sse = state.sse.as_mut().unwrap();
            sse.xmm[1] = f32x4(1.0, 2.0, 3.0, 4.0);
            sse.xmm[2] = f32x4(10.0, 20.0, 30.0, 40.0);
            sse.xmm[0] = f32x4(-1.0, -1.0, -1.0, -1.0);
        }
        let mut mem = Ram::new(CODE, &code);
        let outcome = execute::step(
            &mut state,
            &mut mem,
            AccessContext {
                privilege: od_isa::PrivilegeLevel::Ring0,
                ..AccessContext::default()
            },
        )
        .unwrap();
        if commits {
            assert!(
                matches!(outcome, StepOutcome::Advanced),
                "{xcr0:?}: {outcome:?}"
            );
            assert_eq!(get_f32(&state.sse.as_ref().unwrap().xmm[0], 0), 10.0);
            assert_eq!(get_f32(&state.sse.as_ref().unwrap().xmm[0], 1), 2.0);
        } else {
            assert!(
                matches!(outcome, StepOutcome::Fault(ref f) if f.vector == 6),
                "{xcr0:?}: {outcome:?}"
            );
            assert_eq!(get_f32(&state.sse.as_ref().unwrap().xmm[0], 0), -1.0);
        }
    }
}

/// Negative decoder cases for the VEX cross forms (Intel SDM Vol. 2B/2C): VPERMPD with
/// VEX.vvvv != 1111b, VPERM2F128 at L=0 or W=1, and VPMOVMSKB with a memory source are
/// all #UD and must not decode to an executable operation.
#[test]
fn vex_cross_invalid_encodings_refused() {
    let refused: [&[u8]; 10] = [
        &[0xc4, 0xe3, 0xf5, 0x01, 0xc2, 0x93], // vpermpd with vvvv != 1111b
        &[0xc4, 0xe3, 0x71, 0x06, 0xc2, 0x00], // vperm2f128 at L=0
        &[0xc4, 0xe3, 0xf5, 0x06, 0xc2, 0x00], // vperm2f128 at W=1 (byte3: W=1, L=1 below is fd; f5 has W=1)
        &[0xc5, 0xfd, 0xd7, 0x00],             // vpmovmskb eax, [rax] (memory source)
        &[0xc5, 0xf5, 0xd7, 0xc2],             // vpmovmskb eax, ymm2 with vvvv != 1111b
        &[0xc4, 0xe3, 0x75, 0x04, 0xc2, 0x00], // vpermilps imm with vvvv != 1111b
        &[0xc4, 0xe3, 0x75, 0x05, 0xc2, 0x00], // vpermilpd imm with vvvv != 1111b
        &[0xc4, 0xe3, 0x75, 0x19, 0xc2, 0x00], // vextractf128 with vvvv != 1111b
        &[0xc4, 0xe2, 0x75, 0x18, 0xc2],       // vbroadcastss with vvvv != 1111b
        &[0xc4, 0xe2, 0x75, 0x1c, 0xc2],       // vpabsb ymm0, ymm2 with vvvv != 1111b
    ];
    for code in refused {
        assert!(
            long_decode::decode(&mut Ram::new(CODE, code), CODE, AccessContext::default()).is_err(),
            "{code:02x?} must not decode"
        );
    }
    let valid = [0xc4, 0xe2, 0x7d, 0x18, 0xc2]; // vbroadcastss ymm0, xmm2, reserved vvvv
    assert!(
        long_decode::decode(&mut Ram::new(CODE, &valid), CODE, AccessContext::default()).is_ok()
    );
}
