//! A7.2 AVX-base VMOVD/Q exact-byte and execution coverage.

use od_isa::execute::{self, StepOutcome};
use od_isa::long_decode::{self, DecodeError, Operation, Sse3Source};
use od_isa::memory::ArchitecturalFault;
use od_isa::state::SseState;
use od_isa::{AccessContext, GuestMemory, LongModeState, MemoryError, Register};

const CODE: u64 = 0x10000;
const DATA: u64 = 0x20003;

struct Ram {
    code: Vec<u8>,
    data: [u8; 32],
    reads: Vec<(u64, usize)>,
    writes: Vec<(u64, usize)>,
    fail_read: bool,
    fail_write: bool,
}

impl Ram {
    fn new(code: &[u8]) -> Self {
        Self {
            code: code.to_vec(),
            data: [0; 32],
            reads: Vec::new(),
            writes: Vec::new(),
            fail_read: false,
            fail_write: false,
        }
    }
}

impl GuestMemory for Ram {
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
        if self.fail_read {
            return Err(page_fault(address));
        }
        let offset = address
            .checked_sub(DATA)
            .ok_or_else(|| MemoryError::Backend("read below data".into()))?
            as usize;
        out.copy_from_slice(
            self.data
                .get(offset..offset + out.len())
                .ok_or_else(|| MemoryError::Backend("read past data".into()))?,
        );
        Ok(())
    }

    fn write(&mut self, address: u64, _: AccessContext, input: &[u8]) -> Result<(), MemoryError> {
        self.writes.push((address, input.len()));
        if self.fail_write {
            return Err(page_fault(address));
        }
        let offset = address
            .checked_sub(DATA)
            .ok_or_else(|| MemoryError::Backend("write below data".into()))?
            as usize;
        self.data
            .get_mut(offset..offset + input.len())
            .ok_or_else(|| MemoryError::Backend("write past data".into()))?
            .copy_from_slice(input);
        Ok(())
    }

    fn mfence(&mut self, _: AccessContext) -> Result<(), MemoryError> {
        Ok(())
    }
}

fn page_fault(address: u64) -> MemoryError {
    MemoryError::Architectural(ArchitecturalFault {
        vector: 14,
        error_code: Some(0),
        linear_address: Some(address),
    })
}

fn state() -> LongModeState {
    let mut state = LongModeState::default();
    state.rip = CODE;
    state.gpr[Register::Rbx as usize] = DATA;
    state.sse = Some(SseState {
        xmm: [[0; 16]; 16],
        ymm_hi: [[0; 16]; 16],
        mxcsr: 0x1f80,
    });
    state
}

fn step(state: &mut LongModeState, memory: &mut Ram) -> StepOutcome {
    execute::step(state, memory, AccessContext::default()).unwrap()
}

fn xmm(state: &LongModeState, index: usize) -> [u8; 16] {
    state.sse.as_ref().unwrap().xmm[index]
}

fn ymm_hi(state: &LongModeState, index: usize) -> [u8; 16] {
    state.sse.as_ref().unwrap().ymm_hi[index]
}

struct Addr32Ram {
    code: Vec<u8>,
    reads: Vec<(u64, usize)>,
    writes: Vec<(u64, usize)>,
    fail_read_at: Option<u64>,
}

impl GuestMemory for Addr32Ram {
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
        if self.fail_read_at == Some(address) {
            return Err(page_fault(address));
        }
        out.fill(0x5a);
        Ok(())
    }

    fn write(&mut self, address: u64, _: AccessContext, input: &[u8]) -> Result<(), MemoryError> {
        self.writes.push((address, input.len()));
        Ok(())
    }

    fn mfence(&mut self, _: AccessContext) -> Result<(), MemoryError> {
        Ok(())
    }
}

#[test]
fn vmovd_q_gpr_register_forms_use_w_and_zero_the_xmm_upper_bits() {
    // VMOVD xmm8, r9d; VMOVQ xmm8, r9; both use the R/B extension bits.
    for (code, width, expected) in [
        (&[0xc4, 0x41, 0x79, 0x6e, 0xc1][..], 4, 0x7654_3210u64),
        (
            &[0xc4, 0x41, 0xf9, 0x6e, 0xc1][..],
            8,
            0xaabb_ccdd_7654_3210u64,
        ),
    ] {
        let mut state = state();
        state.gpr[Register::R9 as usize] = 0xaabb_ccdd_7654_3210;
        state.sse.as_mut().unwrap().xmm[8] = [0x5a; 16];
        state.sse.as_mut().unwrap().ymm_hi[8] = [0xa5; 16];
        let mut memory = Ram::new(code);
        assert!(matches!(
            step(&mut state, &mut memory),
            StepOutcome::Advanced
        ));
        let mut expected_xmm = [0; 16];
        expected_xmm[..width].copy_from_slice(&expected.to_le_bytes()[..width]);
        assert_eq!(xmm(&state, 8), expected_xmm);
        assert_eq!(ymm_hi(&state, 8), [0; 16]);
    }
}

#[test]
fn vmovd_q_gpr_store_register_forms_zero_extend_gpr_destinations() {
    // VMOVD r10d, xmm9; VMOVQ r10, xmm9.
    for (code, expected) in [
        (&[0xc4, 0x41, 0x79, 0x7e, 0xca][..], 0x89ab_cdefu64),
        (
            &[0xc4, 0x41, 0xf9, 0x7e, 0xca][..],
            0x0123_4567_89ab_cdefu64,
        ),
    ] {
        let mut state = state();
        state.gpr[Register::R10 as usize] = u64::MAX;
        state.sse.as_mut().unwrap().xmm[9][..8]
            .copy_from_slice(&0x0123_4567_89ab_cdefu64.to_le_bytes());
        let mut memory = Ram::new(code);
        assert!(matches!(
            step(&mut state, &mut memory),
            StepOutcome::Advanced
        ));
        assert_eq!(state.gpr[Register::R10 as usize], expected);
        assert_eq!(memory.reads, []);
        assert_eq!(memory.writes, []);
        assert_eq!(xmm(&state, 9)[..8], 0x0123_4567_89ab_cdefu64.to_le_bytes());
    }
}

#[test]
fn vmovd_q_memory_forms_access_exact_width_and_preserve_other_bytes() {
    // VEX.128.66.0F 6E r/m32/64 loads from [rbx].
    for (code, width) in [
        (&[0xc4, 0xe1, 0x79, 0x6e, 0x03][..], 4),
        (&[0xc4, 0xe1, 0xf9, 0x6e, 0x03][..], 8),
    ] {
        let mut state = state();
        state.sse.as_mut().unwrap().xmm[0] = [0xcc; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0xdd; 16];
        let mut memory = Ram::new(code);
        memory.data[..8].copy_from_slice(&0x1122_3344_5566_7788u64.to_le_bytes());
        assert!(matches!(
            step(&mut state, &mut memory),
            StepOutcome::Advanced
        ));
        let mut expected = [0; 16];
        expected[..width].copy_from_slice(&memory.data[..width]);
        assert_eq!(xmm(&state, 0), expected);
        assert_eq!(ymm_hi(&state, 0), [0; 16]);
        assert_eq!(memory.reads, [(DATA, width)]);
    }

    // VEX.128.66.0F 7E writes m32/m64; bytes outside the operand stay intact.
    for (code, width) in [
        (&[0xc4, 0xe1, 0x79, 0x7e, 0x03][..], 4),
        (&[0xc4, 0xe1, 0xf9, 0x7e, 0x03][..], 8),
    ] {
        let mut state = state();
        state.sse.as_mut().unwrap().xmm[0][..8]
            .copy_from_slice(&0x8877_6655_4433_2211u64.to_le_bytes());
        let mut memory = Ram::new(code);
        memory.data.fill(0xa5);
        assert!(matches!(
            step(&mut state, &mut memory),
            StepOutcome::Advanced
        ));
        assert_eq!(
            &memory.data[..width],
            &0x8877_6655_4433_2211u64.to_le_bytes()[..width]
        );
        assert!(memory.data[width..].iter().all(|byte| *byte == 0xa5));
        assert_eq!(memory.writes, [(DATA, width)]);
        assert_eq!(memory.reads, []);
    }
}

#[test]
fn addr32_vmovss_sd_load_store_use_scalar_width_and_one_address() {
    for (load, store, width) in [
        (
            &[0x67, 0xc5, 0xfa, 0x10, 0x02][..],
            &[0x67, 0xc5, 0xfa, 0x11, 0x02][..],
            4,
        ),
        (
            &[0x67, 0xc5, 0xfb, 0x10, 0x02][..],
            &[0x67, 0xc5, 0xfb, 0x11, 0x02][..],
            8,
        ),
    ] {
        let mut state = state();
        state.gpr[Register::Rdx as usize] = 0xfeed_face_0000_0100;
        state.sse.as_mut().unwrap().xmm[0] = [0xcc; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0xdd; 16];
        let mut memory = Addr32Ram {
            code: load.to_vec(),
            reads: Vec::new(),
            writes: Vec::new(),
            fail_read_at: None,
        };
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        let mut expected = [0; 16];
        expected[..width].fill(0x5a);
        assert_eq!(xmm(&state, 0), expected);
        assert_eq!(ymm_hi(&state, 0), [0; 16]);
        assert_eq!(memory.reads, [(0x100, width)]);

        state.rip = CODE;
        state.sse.as_mut().unwrap().xmm[0] = [0x77; 16];
        let mut memory = Addr32Ram {
            code: store.to_vec(),
            reads: Vec::new(),
            writes: Vec::new(),
            fail_read_at: None,
        };
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(memory.writes, [(0x100, width)]);
    }

    let code = [0x67, 0xc5, 0xfa, 0x10, 0x02]; // vmovss xmm0, [edx]
    let mut state = state();
    state.gpr[Register::Rdx as usize] = 0xfeed_face_0000_0101;
    state.rflags |= 1 << 18;
    let before = state.clone();
    let mut memory = Addr32Ram {
        code: code.to_vec(),
        reads: Vec::new(),
        writes: Vec::new(),
        fail_read_at: None,
    };
    let context = AccessContext {
        privilege: od_isa::PrivilegeLevel::Ring3,
        ..AccessContext::default()
    };
    assert!(
        matches!(execute::step(&mut state, &mut memory, context).unwrap(), StepOutcome::Fault(ref f) if f.vector == 17)
    );
    assert!(memory.reads.is_empty());
    assert_eq!(state, before);
}

#[test]
fn addr32_vmovlps_partial_load_and_store_access_exact_m64() {
    let load = [0x67, 0xc5, 0xf0, 0x12, 0x02]; // vmovlps xmm0, xmm1, [edx]
    let mut load_state = state();
    load_state.gpr[Register::Rdx as usize] = 0xbeef_0000_0123_4567;
    load_state.sse.as_mut().unwrap().xmm[1] = [0x33; 16];
    let mut memory = Addr32Ram {
        code: load.to_vec(),
        reads: Vec::new(),
        writes: Vec::new(),
        fail_read_at: None,
    };
    assert!(matches!(
        execute::step(&mut load_state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(&xmm(&load_state, 0)[..8], &[0x5a; 8]);
    assert_eq!(&xmm(&load_state, 0)[8..], &[0x33; 8]);
    assert_eq!(memory.reads, [(0x0123_4567, 8)]);

    let store = [0x67, 0xc5, 0xf8, 0x13, 0x02]; // vmovlps [edx], xmm0
    let mut state = state();
    state.gpr[Register::Rdx as usize] = 0xabcd_0000_0000_0200;
    state.sse.as_mut().unwrap().xmm[0] = [0x44; 16];
    let mut memory = Addr32Ram {
        code: store.to_vec(),
        reads: Vec::new(),
        writes: Vec::new(),
        fail_read_at: None,
    };
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(memory.writes, [(0x200, 8)]);
}

#[test]
fn vmovq_vector_forms_load_and_store_m64_with_zeroing() {
    // F3.0F.WIG 7E xmm9, xmm/m64. W=0 and W=1 are equivalent.
    for code in [
        &[0xc4, 0x41, 0x7a, 0x7e, 0xc8][..],
        &[0xc4, 0x41, 0xfa, 0x7e, 0xc8][..],
    ] {
        let mut state = state();
        state.sse.as_mut().unwrap().xmm[8][..8]
            .copy_from_slice(&0x0102_0304_0506_0708u64.to_le_bytes());
        state.sse.as_mut().unwrap().xmm[9] = [0xcc; 16];
        state.sse.as_mut().unwrap().ymm_hi[9] = [0xdd; 16];
        let mut memory = Ram::new(code);
        assert!(matches!(
            step(&mut state, &mut memory),
            StepOutcome::Advanced
        ));
        let mut expected = [0; 16];
        expected[..8].copy_from_slice(&0x0102_0304_0506_0708u64.to_le_bytes());
        assert_eq!(xmm(&state, 9), expected);
        assert_eq!(ymm_hi(&state, 9), [0; 16]);
        assert_eq!(memory.reads, []);
    }

    // 66.0F.WIG D6 xmm/m64, xmm. Register and unaligned memory destinations.
    for code in [
        &[0xc4, 0x41, 0x79, 0xd6, 0xc8][..],
        &[0xc4, 0x41, 0xf9, 0xd6, 0xc8][..],
    ] {
        let mut state = state();
        state.sse.as_mut().unwrap().xmm[9].copy_from_slice(&[
            0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0,
            1,
        ]);
        state.sse.as_mut().unwrap().ymm_hi[9] = [0xee; 16];
        let mut memory = Ram::new(code);
        assert!(matches!(
            step(&mut state, &mut memory),
            StepOutcome::Advanced
        ));
        let mut expected = [0; 16];
        expected[..8].copy_from_slice(&state.sse.as_ref().unwrap().xmm[9][..8]);
        assert_eq!(xmm(&state, 8), expected);
        assert_eq!(ymm_hi(&state, 8), [0; 16]);
        assert_eq!(memory.reads, []);
    }
    let code = [0xc4, 0xe1, 0x79, 0xd6, 0x0b]; // store xmm1.low64 to [rbx]
    let mut state = state();
    state.sse.as_mut().unwrap().xmm[1][..8]
        .copy_from_slice(&0x1020_3040_5060_7080u64.to_le_bytes());
    let mut memory = Ram::new(&code);
    memory.data.fill(0xa5);
    assert!(matches!(
        step(&mut state, &mut memory),
        StepOutcome::Advanced
    ));
    assert_eq!(&memory.data[..8], &0x1020_3040_5060_7080u64.to_le_bytes());
    assert!(memory.data[8..].iter().all(|byte| *byte == 0xa5));
    assert_eq!(memory.writes, [(DATA, 8)]);
}

#[test]
fn vmovdq_memory_faults_do_not_commit_and_invalid_prefix_fields_reject() {
    let load = [0xc4, 0xe1, 0xf9, 0x6e, 0x03];
    let mut load_state = state();
    load_state.sse.as_mut().unwrap().xmm[0] = [0xcc; 16];
    load_state.sse.as_mut().unwrap().ymm_hi[0] = [0xdd; 16];
    let mut memory = Ram::new(&load);
    memory.fail_read = true;
    assert!(matches!(
        step(&mut load_state, &mut memory),
        StepOutcome::Fault(_)
    ));
    assert_eq!(load_state.rip, CODE);
    assert_eq!(xmm(&load_state, 0), [0xcc; 16]);
    assert_eq!(ymm_hi(&load_state, 0), [0xdd; 16]);
    assert_eq!(memory.reads, [(DATA, 8)]);

    let store = [0xc4, 0xe1, 0xf9, 0xd6, 0x0b];
    let mut store_state = state();
    store_state.sse.as_mut().unwrap().xmm[1][..8].fill(0x5a);
    let mut memory = Ram::new(&store);
    memory.fail_write = true;
    assert!(matches!(
        step(&mut store_state, &mut memory),
        StepOutcome::Fault(_)
    ));
    assert_eq!(store_state.rip, CODE);
    assert_eq!(memory.writes, [(DATA, 8)]);

    for code in [
        &[0xc4, 0xe1, 0xfd, 0x6e, 0x03][..], // L=1
        &[0xc4, 0xe1, 0xf1, 0x6e, 0x03][..], // vvvv is not reserved
        &[0xc4, 0xe1, 0xfb, 0x7e, 0x03][..], // pp=F2
        &[0xc4, 0xe1, 0x7a, 0xd6, 0x0b][..], // D6 with pp=F3
    ] {
        let decoded = long_decode::decode(&mut Ram::new(code), CODE, AccessContext::default());
        assert!(
            matches!(decoded, Err(DecodeError::Invalid { .. })),
            "{code:02x?}: {decoded:?}"
        );
    }

    let decoded = long_decode::decode(
        &mut Ram::new(&[0xc4, 0xe1, 0x79, 0xd6, 0xc8]),
        CODE,
        AccessContext::default(),
    )
    .unwrap();
    assert!(matches!(
        decoded.operation,
        Operation::VexSse2Int {
            kind: od_isa::sse2_int::Sse2IntKind::MovqStore,
            bits: 128,
            destination: 1,
            source: Sse3Source::Register(0),
            ..
        }
    ));
}

#[test]
fn vmovdq_xcr0_gate_precedes_operand_access() {
    let code = [0xc4, 0xe1, 0xf9, 0x6e, 0x03];
    let mut state = state();
    state.xcr0 = Some(2); // SSE enabled, YMM state disabled
    let before = state.clone();
    let mut memory = Ram::new(&code);
    assert!(matches!(
        step(&mut state, &mut memory),
        StepOutcome::Fault(ref fault) if fault.vector == 6
    ));
    assert_eq!(state, before);
    assert_eq!(memory.reads, []);
}
