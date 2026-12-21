//! TURBO_AVX A1/A2: VEX decoding of the FP forms and their execution through the
//! general step (lane-wise legacy kernels), the VEX.128 upper-zeroing rule, the
//! 256-bit two-lane write, and the CR4.OSXSAVE #UD gate.

use od_isa::execute::{self, StepOutcome};
use od_isa::long_decode::{self, Operation, Sse3Source};
use od_isa::memory::ArchitecturalFault;
use od_isa::state::{OperandSize, SseState};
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

struct AddressTraceMemory {
    code: Vec<u8>,
    reads: Vec<(u64, usize)>,
    fail_read: bool,
}

struct VexAdmissionMemory {
    code: Vec<u8>,
    reads: Vec<(u64, usize)>,
    writes: Vec<(u64, usize)>,
}

struct FpReadTraceMemory {
    code: Vec<u8>,
    reads: Vec<(u64, usize)>,
    fail_at: Option<u64>,
}

struct FaultingWriteMemory {
    code: Vec<u8>,
    writes: Vec<(u64, usize)>,
    fault_at: u64,
}

struct LogicTraceMemory {
    code: Vec<u8>,
    data_base: u64,
    data: Vec<u8>,
    reads: Vec<(u64, usize)>,
    fail_at: Option<u64>,
}

struct MaskMoveTraceMemory {
    code: Vec<u8>,
    base: u64,
    data: Vec<u8>,
    reads: Vec<(u64, usize)>,
    writes: Vec<(u64, usize)>,
    fault_at: Option<u64>,
}

impl MaskMoveTraceMemory {
    fn new(code: &[u8], base: u64, size: usize, fault_at: Option<u64>) -> Self {
        Self {
            code: code.to_vec(),
            base,
            data: vec![0; size],
            reads: Vec::new(),
            writes: Vec::new(),
            fault_at,
        }
    }

    fn check_fault(&self, address: u64, len: usize) -> Result<(), MemoryError> {
        if let Some(fault_address) = self
            .fault_at
            .filter(|fault| address <= *fault && *fault < address.saturating_add(len as u64))
        {
            return Err(MemoryError::Architectural(ArchitecturalFault {
                vector: 14,
                error_code: Some(0),
                linear_address: Some(fault_address),
            }));
        }
        Ok(())
    }

    fn range(&self, address: u64, len: usize) -> Result<std::ops::Range<usize>, MemoryError> {
        let start = address
            .checked_sub(self.base)
            .ok_or_else(|| MemoryError::Backend("masked access below backing memory".into()))?
            as usize;
        let end = start
            .checked_add(len)
            .filter(|end| *end <= self.data.len())
            .ok_or_else(|| MemoryError::Backend("masked access outside backing memory".into()))?;
        Ok(start..end)
    }
}

impl GuestMemory for MaskMoveTraceMemory {
    fn fetch(&mut self, address: u64, _: AccessContext) -> Result<u8, MemoryError> {
        let offset = address
            .checked_sub(CODE)
            .ok_or_else(|| MemoryError::Backend("fetch below VEX code".into()))?
            as usize;
        self.code
            .get(offset)
            .copied()
            .ok_or_else(|| MemoryError::Backend("fetch past VEX code".into()))
    }

    fn read(&mut self, address: u64, _: AccessContext, out: &mut [u8]) -> Result<(), MemoryError> {
        self.reads.push((address, out.len()));
        self.check_fault(address, out.len())?;
        out.copy_from_slice(&self.data[self.range(address, out.len())?]);
        Ok(())
    }

    fn write(&mut self, address: u64, _: AccessContext, bytes: &[u8]) -> Result<(), MemoryError> {
        self.writes.push((address, bytes.len()));
        self.check_fault(address, bytes.len())?;
        let range = self.range(address, bytes.len())?;
        self.data[range].copy_from_slice(bytes);
        Ok(())
    }

    fn mfence(&mut self, _: AccessContext) -> Result<(), MemoryError> {
        Ok(())
    }
}

impl GuestMemory for LogicTraceMemory {
    fn fetch(&mut self, address: u64, _: AccessContext) -> Result<u8, MemoryError> {
        let offset = address
            .checked_sub(CODE)
            .ok_or_else(|| MemoryError::Backend("fetch below VEX code".into()))?
            as usize;
        self.code
            .get(offset)
            .copied()
            .ok_or_else(|| MemoryError::Backend("fetch past VEX code".into()))
    }

    fn read(&mut self, address: u64, _: AccessContext, out: &mut [u8]) -> Result<(), MemoryError> {
        self.reads.push((address, out.len()));
        let end = address.saturating_add(out.len() as u64);
        if let Some(fault_address) = self
            .fail_at
            .filter(|fault_address| address <= *fault_address && *fault_address < end)
        {
            return Err(MemoryError::Architectural(ArchitecturalFault {
                vector: 14,
                error_code: Some(0),
                linear_address: Some(fault_address),
            }));
        }
        let offset = address
            .checked_sub(self.data_base)
            .ok_or_else(|| MemoryError::Backend("logic read below data".into()))?
            as usize;
        out.copy_from_slice(
            self.data
                .get(offset..offset + out.len())
                .ok_or_else(|| MemoryError::Backend("logic read outside data".into()))?,
        );
        Ok(())
    }

    fn write(&mut self, _: u64, _: AccessContext, _: &[u8]) -> Result<(), MemoryError> {
        Err(MemoryError::Backend("unexpected VEX logic write".into()))
    }

    fn mfence(&mut self, _: AccessContext) -> Result<(), MemoryError> {
        Ok(())
    }
}

impl FpReadTraceMemory {
    fn new(code: &[u8], fail_at: Option<u64>) -> Self {
        Self {
            code: code.to_vec(),
            reads: Vec::new(),
            fail_at,
        }
    }
}

impl GuestMemory for FaultingWriteMemory {
    fn fetch(&mut self, address: u64, _: AccessContext) -> Result<u8, MemoryError> {
        let offset = address
            .checked_sub(CODE)
            .ok_or_else(|| MemoryError::Backend("fetch below VEX code".into()))?
            as usize;
        self.code
            .get(offset)
            .copied()
            .ok_or_else(|| MemoryError::Backend("fetch past VEX code".into()))
    }

    fn read(&mut self, _: u64, _: AccessContext, _: &mut [u8]) -> Result<(), MemoryError> {
        Err(MemoryError::Backend("unexpected read in VEX store".into()))
    }

    fn write(&mut self, address: u64, _: AccessContext, data: &[u8]) -> Result<(), MemoryError> {
        self.writes.push((address, data.len()));
        Err(MemoryError::Architectural(ArchitecturalFault {
            vector: 14,
            error_code: Some(0),
            linear_address: Some(self.fault_at),
        }))
    }

    fn mfence(&mut self, _: AccessContext) -> Result<(), MemoryError> {
        Ok(())
    }
}

impl GuestMemory for FpReadTraceMemory {
    fn fetch(&mut self, address: u64, _: AccessContext) -> Result<u8, MemoryError> {
        let offset = address
            .checked_sub(CODE)
            .ok_or_else(|| MemoryError::Backend("fetch below VEX code".into()))?
            as usize;
        self.code
            .get(offset)
            .copied()
            .ok_or_else(|| MemoryError::Backend("fetch past VEX code".into()))
    }

    fn read(&mut self, address: u64, _: AccessContext, out: &mut [u8]) -> Result<(), MemoryError> {
        self.reads.push((address, out.len()));
        let end = address.saturating_add(out.len() as u64);
        if let Some(fault_address) = self
            .fail_at
            .filter(|fault_address| address <= *fault_address && *fault_address < end)
        {
            return Err(MemoryError::Architectural(ArchitecturalFault {
                vector: 14,
                error_code: Some(0),
                linear_address: Some(fault_address),
            }));
        }
        out.fill(0);
        Ok(())
    }

    fn write(&mut self, _: u64, _: AccessContext, _: &[u8]) -> Result<(), MemoryError> {
        Err(MemoryError::Backend("unexpected VEX FP write".into()))
    }

    fn mfence(&mut self, _: AccessContext) -> Result<(), MemoryError> {
        Ok(())
    }
}

impl VexAdmissionMemory {
    fn new(code: &[u8]) -> Self {
        Self {
            code: code.to_vec(),
            reads: Vec::new(),
            writes: Vec::new(),
        }
    }
}

impl GuestMemory for VexAdmissionMemory {
    fn fetch(&mut self, address: u64, _: AccessContext) -> Result<u8, MemoryError> {
        let offset = address
            .checked_sub(CODE)
            .ok_or_else(|| MemoryError::Backend("fetch below VEX code".into()))?
            as usize;
        self.code
            .get(offset)
            .copied()
            .ok_or_else(|| MemoryError::Backend("fetch past VEX code".into()))
    }

    fn read(&mut self, address: u64, _: AccessContext, out: &mut [u8]) -> Result<(), MemoryError> {
        self.reads.push((address, out.len()));
        Err(MemoryError::Backend("unexpected VEX operand read".into()))
    }

    fn write(&mut self, address: u64, _: AccessContext, data: &[u8]) -> Result<(), MemoryError> {
        self.writes.push((address, data.len()));
        Err(MemoryError::Backend("unexpected VEX operand write".into()))
    }

    fn mfence(&mut self, _: AccessContext) -> Result<(), MemoryError> {
        Ok(())
    }
}

impl GuestMemory for AddressTraceMemory {
    fn fetch(&mut self, address: u64, _: AccessContext) -> Result<u8, MemoryError> {
        let offset = address
            .checked_sub(CODE)
            .ok_or_else(|| MemoryError::Backend("fetch below code".into()))?
            as usize;
        self.code
            .get(offset)
            .copied()
            .ok_or_else(|| MemoryError::Backend("fetch outside code".into()))
    }

    fn read(&mut self, address: u64, _: AccessContext, out: &mut [u8]) -> Result<(), MemoryError> {
        self.reads.push((address, out.len()));
        if out.len() != 16
            || !matches!(address, 0xffff_fff0 | 0x1_0000_0000)
            || (self.fail_read && address == 0x1_0000_0000)
        {
            return Err(MemoryError::Backend(
                "unexpected or faulting memory range".into(),
            ));
        }
        out.copy_from_slice(&[0x7f; 16]);
        Ok(())
    }

    fn write(&mut self, _: u64, _: AccessContext, _: &[u8]) -> Result<(), MemoryError> {
        Err(MemoryError::Backend("unexpected write".into()))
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

#[test]
fn a7_2d_vpcmpistr_i_m_decode_controls_flags_and_outputs() {
    use od_isa::long_decode::Sse41Kind;

    const ARITH_FLAGS: u64 = 0x8d5; // CF, PF, AF, ZF, SF, OF
    let first = [
        b'a', b'b', 0, b'd', b'e', b'f', b'g', b'h', b'i', b'j', b'k', b'l', b'm', b'n', b'o', b'p',
    ];
    let second = [
        b'x', b'b', b'y', b'd', 0, b'f', b'g', b'h', b'i', b'j', b'k', b'l', b'm', b'n', b'o', b'p',
    ];
    let preserved = 1 << 10 | 1 << 9 | 1 << 21;

    for (opcode, kind) in [(0x63, Sse41Kind::Pcmpistri), (0x62, Sse41Kind::Pcmpistrm)] {
        for immediate in 0u8..=u8::MAX {
            let code = [0xc4, 0xe3, 0x79, opcode, 0xd3, immediate];
            let decoded =
                long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                    .unwrap_or_else(|error| panic!("{code:02x?}: {error:?}"));
            assert_eq!(decoded.length, code.len() as u8);
            assert!(
                matches!(
                    decoded.operation,
                    Operation::VexSse42String {
                        kind: actual,
                        first: 2,
                        source: Sse3Source::Register(3),
                        immediate: actual_immediate,
                    wide: false,
                    } if actual == kind && actual_immediate == immediate
                ),
                "{code:02x?}: {:?}",
                decoded.operation
            );

            let (index, mask, flags) = execute::pcmp_string_result(first, second, immediate, None);
            let initial_flags = preserved | ARITH_FLAGS;
            let mut state = state_with(CR4_OSXSAVE);
            state.sse.as_mut().unwrap().xmm[2] = first;
            state.sse.as_mut().unwrap().xmm[3] = second;
            state.sse.as_mut().unwrap().xmm[0] = [0xa5; 16];
            state.sse.as_mut().unwrap().ymm_hi[0] = [0x5a; 16];
            state.gpr[Register::Rcx as usize] = 0xfeed_face_dead_beef;
            state.rflags = initial_flags;
            let mut memory = Ram::new(CODE, &code);
            let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
            assert!(
                matches!(outcome, StepOutcome::Advanced),
                "{code:02x?}: {outcome:?}"
            );
            assert_eq!(state.rflags & ARITH_FLAGS, flags, "{code:02x?}");
            assert_eq!(
                state.rflags & !ARITH_FLAGS,
                initial_flags & !ARITH_FLAGS,
                "{code:02x?}"
            );
            if kind == Sse41Kind::Pcmpistri {
                assert_eq!(
                    state.gpr[Register::Rcx as usize],
                    u64::from(index),
                    "{code:02x?}"
                );
                assert_eq!(state.sse.as_ref().unwrap().xmm[0], [0xa5; 16]);
            } else {
                let sse = state.sse.as_ref().unwrap();
                assert_eq!(sse.xmm[0], mask, "{code:02x?}");
                assert_eq!(
                    sse.ymm_hi[0], [0; 16],
                    "VEX.128 mask output must zero YMM high"
                );
            }
        }

        // W is ignored by both instructions; imm8[7] is also included in the
        // exhaustive matrix above and has no architectural effect.
        let wig_code = [0xc4, 0xe3, 0xf9, opcode, 0xd3, 0x40];
        assert!(
            long_decode::decode(
                &mut Ram::new(CODE, &wig_code),
                CODE,
                AccessContext::default()
            )
            .is_ok()
        );
    }
}

#[test]
fn a7_2d_vpcmpestr_i_m_lengths_w_widths_and_controls() {
    use od_isa::long_decode::Sse41Kind;

    const ARITH_FLAGS: u64 = 0x8d5;
    let first = [
        b'a', b'b', 0, b'd', b'e', b'f', b'g', b'h', b'i', b'j', b'k', b'l', b'm', b'n', b'o', b'p',
    ];
    let second = [
        b'x', b'b', b'y', b'd', 0, b'f', b'g', b'h', b'i', b'j', b'k', b'l', b'm', b'n', b'o', b'p',
    ];
    let preserved = 1 << 10 | 1 << 9 | 1 << 21;

    for (opcode, kind) in [(0x61, Sse41Kind::Pcmpestri), (0x60, Sse41Kind::Pcmpestrm)] {
        for wide in [false, true] {
            for immediate in 0u8..=u8::MAX {
                let p1 = 0x79 | (u8::from(wide) << 7);
                let code = [0xc4, 0xe3, p1, opcode, 0xd3, immediate];
                let decoded =
                    long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                        .unwrap_or_else(|error| panic!("{code:02x?}: {error:?}"));
                assert_eq!(decoded.length, code.len() as u8);
                assert!(
                    matches!(
                        decoded.operation,
                        Operation::VexSse42String {
                            kind: actual,
                            first: 2,
                            source: Sse3Source::Register(3),
                            immediate: actual_immediate,
                            wide: actual_wide,
                        } if actual == kind && actual_immediate == immediate && actual_wide == wide
                    ),
                    "{code:02x?}: {:?}",
                    decoded.operation
                );

                let n = if immediate & 1 != 0 { 8 } else { 16 };
                let pairs = [
                    (0i64, 0i64),
                    (1, -1),
                    (n as i64 - 1, -(n as i64 - 1)),
                    (n as i64, -(n as i64)),
                    (n as i64 + 5, -(n as i64 + 5)),
                    (i32::MIN as i64, i32::MAX as i64),
                    (i64::MIN, i64::MAX),
                ];
                for (length1, length2) in pairs {
                    let raw_length = |length: i64| {
                        if wide {
                            length as u64
                        } else {
                            0xdead_beef_0000_0000 | u64::from(length as i32 as u32)
                        }
                    };
                    let effective = if wide {
                        (length1, length2)
                    } else {
                        (i64::from(length1 as i32), i64::from(length2 as i32))
                    };
                    let (index, mask, flags) =
                        execute::pcmp_string_result(first, second, immediate, Some(effective));
                    let mut state = state_with(CR4_OSXSAVE);
                    state.sse.as_mut().unwrap().xmm[2] = first;
                    state.sse.as_mut().unwrap().xmm[3] = second;
                    state.sse.as_mut().unwrap().xmm[0] = [0xa5; 16];
                    state.sse.as_mut().unwrap().ymm_hi[0] = [0x5a; 16];
                    state.gpr[Register::Rax as usize] = raw_length(length1);
                    state.gpr[Register::Rdx as usize] = raw_length(length2);
                    state.gpr[Register::Rcx as usize] = u64::MAX;
                    state.rflags = preserved | ARITH_FLAGS;
                    let mut memory = Ram::new(CODE, &code);
                    let outcome =
                        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
                    assert!(
                        matches!(outcome, StepOutcome::Advanced),
                        "{code:02x?}: {outcome:?}"
                    );
                    assert_eq!(
                        state.rflags & ARITH_FLAGS,
                        flags,
                        "{code:02x?}, {effective:?}"
                    );
                    assert_eq!(state.rflags & !ARITH_FLAGS, preserved, "{code:02x?}");
                    if kind == Sse41Kind::Pcmpestri {
                        assert_eq!(state.gpr[Register::Rcx as usize], u64::from(index));
                        assert_eq!(state.sse.as_ref().unwrap().xmm[0], [0xa5; 16]);
                    } else {
                        let sse = state.sse.as_ref().unwrap();
                        assert_eq!(sse.xmm[0], mask);
                        assert_eq!(sse.ymm_hi[0], [0; 16]);
                    }
                }
            }
        }
    }
}

#[test]
fn a7_2d_vpcmpistr_memory_alias_and_invalid_admission() {
    const ARITH_FLAGS: u64 = 0x8d5;
    let code = [0xc4, 0xe3, 0x79, 0x62, 0x00, 0x40]; // VPCMPISTRM xmm0,[rax],0x40
    let first = *b"abcdefghijklmnop";
    let second = *b"abcdeFghijklmnop";
    let mut state = state_with(CR4_OSXSAVE);
    state.sse.as_mut().unwrap().xmm[0] = first;
    state.sse.as_mut().unwrap().ymm_hi[0] = [0x5a; 16];
    let expected = execute::pcmp_string_result(first, second, 0x40, None);
    let mut memory = Ram::new(CODE, &code);
    memory.fill(DATA + 3, &second);
    state.gpr[Register::Rax as usize] = DATA + 3;
    state.rflags = (1 << 10) | (1 << 9) | ARITH_FLAGS;
    let before_non_arith = state.rflags & !ARITH_FLAGS;
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    let sse = state.sse.as_ref().unwrap();
    assert_eq!(
        sse.xmm[0], expected.1,
        "first source XMM0 must be read before output commit"
    );
    assert_eq!(sse.ymm_hi[0], [0; 16]);
    assert_eq!(state.rflags & ARITH_FLAGS, expected.2);
    assert_eq!(state.rflags & !ARITH_FLAGS, before_non_arith);

    let full_first = core::array::from_fn(|lane| lane as u8 + 1);
    let full_second = full_first;
    let no_match = core::array::from_fn(|lane| lane as u8 + 0x80);
    for (opcode, expected_index, other) in [
        (0x63, 0, full_second),
        (0x63, 15, full_second),
        (0x63, 16, no_match),
    ] {
        let immediate = if expected_index == 15 { 0x40 } else { 0 };
        let code = [0xc4, 0xe3, 0x79, opcode, 0xd3, immediate];
        let expected = execute::pcmp_string_result(full_first, other, immediate, None);
        let mut state = state_with(CR4_OSXSAVE);
        state.sse.as_mut().unwrap().xmm[2] = full_first;
        state.sse.as_mut().unwrap().xmm[3] = other;
        state.gpr[Register::Rcx as usize] = u64::MAX;
        let mut memory = Ram::new(CODE, &code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(state.gpr[Register::Rcx as usize], u64::from(expected.0));
        if expected_index < 16 {
            assert_eq!(expected.0, expected_index);
            assert_eq!(
                state.rflags & (1 << 6 | 1 << 7),
                0,
                "no nulls in either input"
            );
        } else {
            assert_eq!(expected.0, 16);
            assert_eq!(state.rflags & 1, 0, "no matching result bits");
        }
    }

    let memory_i = [0xc4, 0xe3, 0x79, 0x63, 0x00, 0x00];
    let mut unaligned_state = state_with(CR4_OSXSAVE);
    unaligned_state.gpr[Register::Rax as usize] = DATA + 3;
    unaligned_state.sse.as_mut().unwrap().xmm[0] = first;
    let expected_unaligned = execute::pcmp_string_result(first, [0; 16], 0, None);
    let mut unaligned_memory = FpReadTraceMemory::new(&memory_i, None);
    assert!(matches!(
        execute::step(
            &mut unaligned_state,
            &mut unaligned_memory,
            AccessContext::default()
        )
        .unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(
        unaligned_memory.reads,
        [(DATA + 3, 16)],
        "unaligned exact m128 read"
    );
    assert_eq!(
        unaligned_state.gpr[Register::Rcx as usize],
        u64::from(expected_unaligned.0)
    );

    let mut fault_state = state_with(CR4_OSXSAVE);
    fault_state.gpr[Register::Rax as usize] = DATA + 7;
    fault_state.sse.as_mut().unwrap().xmm[0] = first;
    fault_state.gpr[Register::Rcx as usize] = 0xfeed_face_dead_beef;
    let before = fault_state.clone();
    let mut fault_memory = FpReadTraceMemory::new(&memory_i, Some(DATA + 15));
    let outcome = execute::step(
        &mut fault_state,
        &mut fault_memory,
        AccessContext::default(),
    )
    .unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 14));
    assert_eq!(
        fault_memory.reads,
        [(DATA + 7, 16)],
        "one exact m128 data read"
    );
    assert_eq!(
        fault_state, before,
        "source #PF must not commit output, flags, or RIP"
    );

    for malformed in [
        [0xc4, 0xe3, 0x78, 0x62, 0x00, 0x00], // wrong mandatory pp
        [0xc4, 0xe3, 0x71, 0x62, 0x00, 0x00], // reserved vvvv != 1111
        [0xc4, 0xe3, 0x7d, 0x62, 0x00, 0x00], // L=1 is #UD for PCMPISTRM
        [0xc4, 0xe3, 0x78, 0x60, 0x00, 0x00], // explicit form wrong mandatory pp
        [0xc4, 0xe3, 0x71, 0x61, 0x00, 0x00], // explicit form reserved vvvv != 1111
        [0xc4, 0xe3, 0x7d, 0x60, 0x00, 0x00], // explicit form L=1 is #UD
    ] {
        assert!(
            matches!(
                long_decode::decode(
                    &mut Ram::new(CODE, &malformed),
                    CODE,
                    AccessContext::default()
                ),
                Err(long_decode::DecodeError::Invalid { .. })
            ),
            "{malformed:02x?} must be invalid"
        );
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = DATA;
        let before = state.clone();
        let mut trace = VexAdmissionMemory::new(&malformed);
        let outcome = execute::step(&mut state, &mut trace, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6),
            "{malformed:02x?}: {outcome:?}"
        );
        assert_eq!(
            state, before,
            "{malformed:02x?}: invalid form must not commit"
        );
        assert!(
            trace.reads.is_empty(),
            "{malformed:02x?}: invalid form read data"
        );
    }

    let mut gated = state_with(CR4_OSXSAVE);
    gated.xcr0 = Some(1); // SSE/YMM state disabled
    gated.gpr[Register::Rax as usize] = DATA;
    let before = gated.clone();
    let mut gate_memory = VexAdmissionMemory::new(&memory_i);
    let outcome = execute::step(&mut gated, &mut gate_memory, AccessContext::default()).unwrap();
    assert!(
        matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6),
        "{outcome:?}"
    );
    assert_eq!(gated, before);
    assert!(
        gate_memory.reads.is_empty(),
        "XCR0 #UD must precede m128 read"
    );
}

#[test]
fn a7_2d_vpcmpestr_memory_alias_and_fault_atomicity() {
    const ARITH_FLAGS: u64 = 0x8d5;
    // Zero bytes match the zero-filled test memory, making the selected result
    // nonzero and proving the ModRM.reg source really came from XMM2.
    let first = [0; 16];

    // RBX carries the address so RAX/RDX can retain explicit signed lengths.
    for (opcode, wide) in [(0x61, false), (0x61, true), (0x60, false), (0x60, true)] {
        let p1 = 0x79 | (u8::from(wide) << 7);
        let code = [0xc4, 0xe3, p1, opcode, 0x13, 0x42];
        let len1 = if wide { i64::MIN } else { -3 };
        let len2 = if wide { 5 } else { 0x1234_0000_0000_0005i64 };
        let raw = |length: i64| {
            if wide {
                length as u64
            } else {
                0xface_cafe_0000_0000 | u64::from(length as i32 as u32)
            }
        };
        let effective = if wide {
            (len1, len2)
        } else {
            (i64::from(len1 as i32), i64::from(len2 as i32))
        };
        let expected = execute::pcmp_string_result(first, [0; 16], 0x42, Some(effective));
        assert_ne!(expected.2 & 1, 0, "fixture must produce a selected result");
        let mut state = state_with(CR4_OSXSAVE);
        state.sse.as_mut().unwrap().xmm[2] = first;
        state.sse.as_mut().unwrap().xmm[0] = [0xa5; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0x5a; 16];
        state.gpr[Register::Rax as usize] = raw(len1);
        state.gpr[Register::Rdx as usize] = raw(len2);
        state.gpr[Register::Rbx as usize] = DATA + 3;
        state.gpr[Register::Rcx as usize] = u64::MAX;
        state.rflags = (1 << 10) | (1 << 9) | ARITH_FLAGS;
        let preserved = state.rflags & !ARITH_FLAGS;
        let mut memory = FpReadTraceMemory::new(&code, None);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(memory.reads, [(DATA + 3, 16)]);
        assert_eq!(state.rflags & ARITH_FLAGS, expected.2);
        assert_eq!(state.rflags & !ARITH_FLAGS, preserved);
        if opcode == 0x61 {
            assert_eq!(state.gpr[Register::Rcx as usize], u64::from(expected.0));
            assert_eq!(state.sse.as_ref().unwrap().xmm[0], [0xa5; 16]);
        } else {
            let sse = state.sse.as_ref().unwrap();
            assert_eq!(sse.xmm[0], expected.1);
            assert_eq!(sse.ymm_hi[0], [0; 16]);
        }

        let mut fault_state = state_with(CR4_OSXSAVE);
        fault_state.sse.as_mut().unwrap().xmm[2] = first;
        fault_state.sse.as_mut().unwrap().xmm[0] = [0xa5; 16];
        fault_state.sse.as_mut().unwrap().ymm_hi[0] = [0x5a; 16];
        fault_state.gpr[Register::Rax as usize] = raw(len1);
        fault_state.gpr[Register::Rdx as usize] = raw(len2);
        fault_state.gpr[Register::Rbx as usize] = DATA + 7;
        fault_state.gpr[Register::Rcx as usize] = 0xfeed_face_dead_beef;
        fault_state.rflags = preserved | ARITH_FLAGS;
        let before = fault_state.clone();
        let mut faulting = FpReadTraceMemory::new(&code, Some(DATA + 15));
        let outcome =
            execute::step(&mut fault_state, &mut faulting, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 14));
        assert_eq!(faulting.reads, [(DATA + 7, 16)]);
        assert_eq!(
            fault_state, before,
            "#PF must preserve output, flags, and RIP"
        );
    }

    // Explicit-length mask output aliases its first source in XMM0. It must be
    // captured before the result is written to XMM0.
    let alias_code = [0xc4, 0xe3, 0xf9, 0x60, 0xc1, 0x40];
    let alias_first = *b"abcdefghijklmnop";
    let alias_second = *b"abcdeFghijklmnop";
    let alias_expected =
        execute::pcmp_string_result(alias_first, alias_second, 0x40, Some((16, 16)));
    let mut alias_state = state_with(CR4_OSXSAVE);
    alias_state.sse.as_mut().unwrap().xmm[0] = alias_first;
    alias_state.sse.as_mut().unwrap().xmm[1] = alias_second;
    alias_state.sse.as_mut().unwrap().ymm_hi[0] = [0xff; 16];
    alias_state.gpr[Register::Rax as usize] = 16;
    alias_state.gpr[Register::Rdx as usize] = 16;
    let mut alias_memory = Ram::new(CODE, &alias_code);
    assert!(matches!(
        execute::step(
            &mut alias_state,
            &mut alias_memory,
            AccessContext::default()
        )
        .unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(alias_state.sse.as_ref().unwrap().xmm[0], alias_expected.1);
    assert_eq!(alias_state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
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

fn dword_bytes(values: &[u32]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect()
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

#[test]
fn a7_2b_vex_fp_arithmetic_forms_decode_with_exact_shapes() {
    use od_isa::long_decode::{SseFpArithKind as Kind, SseFpShape as Shape};

    let cases = [
        (
            [0xc5, 0xf0, 0x58, 0xc2],
            Kind::Add,
            Shape::Packed32,
            128,
            1,
            2,
        ),
        (
            [0xc5, 0xf1, 0x5c, 0xc2],
            Kind::Sub,
            Shape::Packed64,
            128,
            1,
            2,
        ),
        (
            [0xc5, 0xf4, 0x59, 0xc2],
            Kind::Mul,
            Shape::Packed32,
            256,
            1,
            2,
        ),
        (
            [0xc5, 0xf3, 0x5e, 0xc2],
            Kind::Div,
            Shape::Scalar64,
            128,
            1,
            2,
        ),
        (
            [0xc5, 0xf8, 0x51, 0xc2],
            Kind::Sqrt,
            Shape::Packed32,
            128,
            0,
            2,
        ),
        (
            [0xc5, 0xf2, 0x51, 0xc2],
            Kind::Sqrt,
            Shape::Scalar32,
            128,
            1,
            2,
        ),
        (
            [0xc5, 0xf2, 0x5d, 0xc2],
            Kind::Min,
            Shape::Scalar32,
            128,
            1,
            2,
        ),
        (
            [0xc5, 0xf3, 0x5f, 0xc2],
            Kind::Max,
            Shape::Scalar64,
            128,
            1,
            2,
        ),
    ];

    for (code, kind, shape, bits, src1, source) in cases {
        let decoded =
            long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                .unwrap_or_else(|error| panic!("{code:02x?}: {error:?}"));
        assert!(
            matches!(decoded.operation,
                Operation::VexFpArith {
                    kind: actual_kind,
                    shape: actual_shape,
                    bits: actual_bits,
                    destination: 0,
                    src1: actual_src1,
                    source: Sse3Source::Register(actual_source),
                } if actual_kind == kind && actual_shape == shape && actual_bits == bits
                    && actual_src1 == src1 && actual_source == source),
            "{code:02x?}: {:?}",
            decoded.operation
        );
    }
}

#[test]
fn a7_2b_vex_reciprocal_packed_forms_decode_and_match_documented_bound() {
    use od_isa::long_decode::{SseFpMiscKind as Kind, SseFpShape as Shape};

    for (opcode, kind, reciprocal) in [(0x53, Kind::Rcp, true), (0x52, Kind::Rsqrt, false)] {
        for bits in [128u32, 256] {
            for w in [false, true] {
                let l = bits == 256;
                let code = if w {
                    vec![0xc4, 0xe1, if l { 0xfc } else { 0xf8 }, opcode, 0xc1]
                } else {
                    vec![0xc5, if l { 0xfc } else { 0xf8 }, opcode, 0xc1]
                };
                let decoded =
                    long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                        .unwrap_or_else(|error| panic!("{code:02x?}: {error:?}"));
                assert_eq!(decoded.length, code.len() as u8);
                assert!(
                    matches!(decoded.operation,
                    Operation::VexFpMisc {
                        kind: actual_kind,
                        shape: Shape::Packed32,
                        bits: actual_bits,
                        destination: 0,
                        src1: 0,
                        source: Sse3Source::Register(1),
                        immediate: 0,
                    } if actual_kind == kind && actual_bits == bits),
                    "{code:02x?}: {:?}",
                    decoded.operation
                );

                let low = [1.0f32, 4.0, 0.25, 9.0];
                let high = [2.0f32, 16.0, 0.125, 25.0];
                let mut state = state_with(CR4_OSXSAVE);
                state.sse.as_mut().unwrap().xmm[1] = f32x4(low[0], low[1], low[2], low[3]);
                state.sse.as_mut().unwrap().ymm_hi[1] = f32x4(high[0], high[1], high[2], high[3]);
                state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
                state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
                state.sse.as_mut().unwrap().mxcsr = 0x8040; // RC, DAZ and FTZ do not affect these forms.
                state.rflags = 0x202 | (1 << 0) | (1 << 6) | (1 << 11);
                let before_flags = state.rflags;
                let before_mxcsr = state.sse.as_ref().unwrap().mxcsr;
                let outcome = execute::step(
                    &mut state,
                    &mut Ram::new(CODE, &code),
                    AccessContext::default(),
                )
                .unwrap();
                assert!(
                    matches!(outcome, StepOutcome::Advanced),
                    "{code:02x?}: {outcome:?}"
                );
                for (actual, input) in [
                    (state.sse.as_ref().unwrap().xmm[0], low),
                    (state.sse.as_ref().unwrap().ymm_hi[0], high),
                ]
                .into_iter()
                .take(if bits == 256 { 2 } else { 1 })
                {
                    for lane in 0..4 {
                        let x = f64::from(input[lane]);
                        let expected = if reciprocal { 1.0 / x } else { 1.0 / x.sqrt() };
                        let result = f64::from(f32::from_bits(u32::from_le_bytes(
                            actual[lane * 4..lane * 4 + 4].try_into().unwrap(),
                        )));
                        let relative_error = ((result - expected) / expected).abs();
                        assert!(
                            relative_error <= 1.5 / 4096.0 + 1e-9,
                            "{code:02x?} lane {lane}: got {result}, expected {expected}, relerr {relative_error}"
                        );
                    }
                }
                if bits == 128 {
                    assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
                }
                assert_eq!(state.rflags, before_flags, "{code:02x?}: RFLAGS unchanged");
                assert_eq!(
                    state.sse.as_ref().unwrap().mxcsr,
                    before_mxcsr,
                    "{code:02x?}: MXCSR unchanged"
                );
            }
        }
    }
}

#[test]
fn a7_2b_vex_reciprocal_packed_memory_width_fault_and_admission() {
    for opcode in [0x53u8, 0x52] {
        for l in [false, true] {
            let code = [0xc5, if l { 0xfc } else { 0xf8 }, opcode, 0x00];
            let mut state = state_with(CR4_OSXSAVE);
            state.gpr[Register::Rax as usize] = DATA + 3; // VEX memory source is unaligned-tolerant.
            state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
            state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
            let mut memory = FpReadTraceMemory::new(&code, None);
            let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
            assert!(
                matches!(outcome, StepOutcome::Advanced),
                "{code:02x?}: {outcome:?}"
            );
            assert_eq!(
                memory.reads,
                if l {
                    vec![(DATA + 3, 16), (DATA + 19, 16)]
                } else {
                    vec![(DATA + 3, 16)]
                },
                "{code:02x?}: exact source width"
            );
            assert_eq!(
                state.sse.as_ref().unwrap().xmm[0],
                [
                    0x00, 0x00, 0x80, 0x7f, 0x00, 0x00, 0x80, 0x7f, 0x00, 0x00, 0x80, 0x7f, 0x00,
                    0x00, 0x80, 0x7f
                ]
            );
            assert_eq!(
                state.sse.as_ref().unwrap().ymm_hi[0],
                if l {
                    [
                        0x00, 0x00, 0x80, 0x7f, 0x00, 0x00, 0x80, 0x7f, 0x00, 0x00, 0x80, 0x7f,
                        0x00, 0x00, 0x80, 0x7f,
                    ]
                } else {
                    [0; 16]
                }
            );

            if l {
                let mut state = state_with(CR4_OSXSAVE);
                state.gpr[Register::Rax as usize] = DATA + 3;
                state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
                state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
                let before = state.clone();
                let mut memory = FpReadTraceMemory::new(&code, Some(DATA + 19));
                let outcome =
                    execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
                assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 14));
                assert_eq!(memory.reads, vec![(DATA + 3, 16), (DATA + 19, 16)]);
                assert_eq!(state, before, "second-half #PF is transactional");
            }
        }
    }

    // Wrong 66/F2 pp and non-reserved vvvv are #UD before the source can be read.
    for code in [
        &[0xc5, 0xf9, 0x53, 0x00][..],
        &[0xc5, 0xfb, 0x52, 0x00],
        &[0xc5, 0xf0, 0x53, 0x00],
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = u64::MAX;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6),
            "{code:02x?}: {outcome:?}"
        );
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());
    }

    // With XCR0 modelled, the VEX state gate must also precede memory reads.
    let code = [0xc5, 0xfc, 0x53, 0x00]; // VRCPPS ymm0,[rax]
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rax as usize] = u64::MAX;
    state.xcr0 = Some(0b010); // XCR0.YMM missing.
    let before = state.clone();
    let mut memory = VexAdmissionMemory::new(&code);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
    assert_eq!(state, before);
    assert!(memory.reads.is_empty());
}

#[test]
fn a7_2b_vex_reciprocal_packed_special_values_are_flagless() {
    fn packed(values: [u32; 4]) -> [u8; 16] {
        let mut bytes = [0u8; 16];
        for (index, value) in values.into_iter().enumerate() {
            bytes[index * 4..index * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        bytes
    }

    for (opcode, reciprocal) in [(0x53u8, true), (0x52, false)] {
        let code = [0xc5, 0xf8, opcode, 0xc1];
        let cases = [
            (
                [0x0000_0000, 0x8000_0000, 0x7f80_0000, 0xff80_0000],
                if reciprocal {
                    [0x7f80_0000, 0xff80_0000, 0x0000_0000, 0x8000_0000]
                } else {
                    [0x7f80_0000, 0xff80_0000, 0x0000_0000, 0xffc0_0000]
                },
            ),
            (
                [0x0000_0001, 0x807f_ffff, 0x7fc1_2345, 0x7fa1_2345],
                [0x7f80_0000, 0xff80_0000, 0x7fc1_2345, 0x7fe1_2345],
            ),
        ];
        for (inputs, expected) in cases {
            let mut state = state_with(CR4_OSXSAVE);
            state.sse.as_mut().unwrap().xmm[1] = packed(inputs);
            state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
            state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
            state.sse.as_mut().unwrap().mxcsr = 0x8040;
            state.rflags = 0x8d7;
            let before_flags = state.rflags;
            let before_mxcsr = state.sse.as_ref().unwrap().mxcsr;
            let outcome = execute::step(
                &mut state,
                &mut Ram::new(CODE, &code),
                AccessContext::default(),
            )
            .unwrap();
            assert!(matches!(outcome, StepOutcome::Advanced));
            assert_eq!(state.sse.as_ref().unwrap().xmm[0], packed(expected));
            assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
            assert_eq!(state.sse.as_ref().unwrap().mxcsr, before_mxcsr);
            assert_eq!(state.rflags, before_flags);
        }

        if reciprocal {
            // The repository's explicitly documented deterministic reference
            // policy flushes these tiny reciprocal results to signed zero.
            let mut state = state_with(CR4_OSXSAVE);
            state.sse.as_mut().unwrap().xmm[1] =
                packed([0x7e80_0000, 0xfe80_0000, 0x3f80_0000, 0xbf80_0000]);
            let outcome = execute::step(
                &mut state,
                &mut Ram::new(CODE, &code),
                AccessContext::default(),
            )
            .unwrap();
            assert!(matches!(outcome, StepOutcome::Advanced));
            assert_eq!(
                state.sse.as_ref().unwrap().xmm[0],
                packed([0, 0x8000_0000, 0x3f80_0000, 0xbf80_0000])
            );
        }
    }
}

#[test]
fn a7_2b_vex_reciprocal_scalar_merge_lig_wig_and_special_values() {
    use od_isa::long_decode::{SseFpMiscKind as Kind, SseFpShape as Shape};

    for (opcode, kind, expected) in [(0x53u8, Kind::Rcp, 0.25f32), (0x52u8, Kind::Rsqrt, 0.5f32)] {
        for l in [false, true] {
            for w in [false, true] {
                let p1 = 0x72 | (u8::from(l) << 2) | (u8::from(w) << 7);
                let code = [0xc4, 0xe1, p1, opcode, 0xc2]; // dst=xmm0, merge=xmm1, src=xmm2
                let decoded =
                    long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                        .unwrap_or_else(|error| panic!("{code:02x?}: {error:?}"));
                assert!(
                    matches!(
                        decoded.operation,
                        Operation::VexFpMisc {
                            kind: actual_kind,
                            shape: Shape::Scalar32,
                            bits: 128,
                            destination: 0,
                            src1: 1,
                            source: Sse3Source::Register(2),
                            immediate: 0,
                        } if actual_kind == kind
                    ),
                    "{code:02x?}: {:?}",
                    decoded.operation
                );

                for controls in [0x1f80, 0x3f80, 0x5f80, 0x7f80, 0x9fc0, 0xdfc0] {
                    let mut state = state_with(CR4_OSXSAVE);
                    let merge = [
                        0x31, 0x32, 0x33, 0x34, 0x41, 0x42, 0x43, 0x44, 0x51, 0x52, 0x53, 0x54,
                        0x61, 0x62, 0x63, 0x64,
                    ];
                    state.sse.as_mut().unwrap().xmm[1] = merge;
                    state.sse.as_mut().unwrap().xmm[2] = 4.0f32
                        .to_le_bytes()
                        .into_iter()
                        .chain([
                            0xde, 0xad, 0xbe, 0xef, 0x70, 0x71, 0x72, 0x73, 0x80, 0x81, 0x82, 0x83,
                        ])
                        .collect::<Vec<_>>()
                        .try_into()
                        .unwrap();
                    state.sse.as_mut().unwrap().xmm[0] = [0xa5; 16];
                    state.sse.as_mut().unwrap().ymm_hi[0] = [0x5a; 16];
                    state.sse.as_mut().unwrap().mxcsr = controls;
                    state.rflags = 0x8d7;
                    let flags_before = state.rflags;
                    let mxcsr_before = controls;
                    assert!(
                        matches!(
                            execute::step(
                                &mut state,
                                &mut Ram::new(CODE, &code),
                                AccessContext::default()
                            )
                            .unwrap(),
                            StepOutcome::Advanced
                        ),
                        "{code:02x?} MXCSR={controls:#x}"
                    );
                    let result = state.sse.as_ref().unwrap().xmm[0];
                    let actual = f32::from_le_bytes(result[..4].try_into().unwrap());
                    assert!(
                        (actual - expected).abs() <= expected.abs() * 1.5 * 2f32.powi(-12),
                        "{code:02x?}: {actual} not within documented reciprocal bound of {expected}"
                    );
                    assert_eq!(&result[4..], &merge[4..]);
                    assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
                    assert_eq!(state.sse.as_ref().unwrap().mxcsr, mxcsr_before);
                    assert_eq!(state.rflags, flags_before);
                }
            }
        }
    }
}

#[test]
fn a7_2b_vex_reciprocal_scalar_memory_alias_gate_and_fault() {
    for opcode in [0x53u8, 0x52] {
        for l in [false, true] {
            for w in [false, true] {
                let p1 = 0x72 | (u8::from(l) << 2) | (u8::from(w) << 7);
                let code = [0xc4, 0xe1, p1, opcode, 0x00]; // scalar xmm0,m32
                let mut state = state_with(CR4_OSXSAVE);
                state.gpr[Register::Rax as usize] = DATA + 3;
                state.sse.as_mut().unwrap().xmm[1] = [0x17; 16];
                state.sse.as_mut().unwrap().xmm[0] = [0xa5; 16];
                state.sse.as_mut().unwrap().ymm_hi[0] = [0x5a; 16];
                let mut memory = FpReadTraceMemory::new(&code, None);
                assert!(
                    matches!(
                        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                        StepOutcome::Advanced
                    ),
                    "{code:02x?}"
                );
                assert_eq!(memory.reads, vec![(DATA + 3, 4)], "exact m32 read");
                let result = state.sse.as_ref().unwrap().xmm[0];
                assert_eq!(
                    u32::from_le_bytes(result[..4].try_into().unwrap()),
                    if opcode == 0x53 {
                        f32::INFINITY.to_bits()
                    } else {
                        f32::INFINITY.to_bits()
                    }
                );
                assert_eq!(&result[4..], &[0x17; 12]);
                assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
            }
        }

        // A memory fault is transactional for the destination and RIP.
        let code = [0xc4, 0xe1, 0x72, opcode, 0x00];
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = DATA + 3;
        state.sse.as_mut().unwrap().xmm[0] = [0xa5; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0x5a; 16];
        let before = state.clone();
        let mut memory = FpReadTraceMemory::new(&code, Some(DATA + 3));
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Fault(ref fault) if fault.vector == 14
        ));
        assert_eq!(memory.reads, vec![(DATA + 3, 4)]);
        assert_eq!(state, before);
    }

    // The SIB X extension selects R12 as an index; its nonzero value is
    // compensated by RAX so the trace proves the decoded address calculation.
    for opcode in [0x53u8, 0x52] {
        let code = [0xc4, 0x21, 0xf2, opcode, 0x04, 0x20];
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = DATA - 1;
        state.gpr[Register::R12 as usize] = 4;
        let mut memory = FpReadTraceMemory::new(&code, None);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(memory.reads, vec![(DATA + 3, 4)]);
    }

    // Aliases capture both source operands before committing the destination.
    for (opcode, expected) in [(0x53u8, 0.25f32), (0x52, 0.5f32)] {
        for (destination, modrm) in [(1usize, 0xcau8), (2, 0xd2)] {
            let code = [0xc5, 0xf2, opcode, modrm];
            let decoded =
                long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                    .unwrap();
            assert!(
                matches!(
                    decoded.operation,
                    Operation::VexFpMisc {
                        destination: actual_dst,
                        src1: 1,
                        source: Sse3Source::Register(2),
                        ..
                    } if usize::from(actual_dst) == destination
                ),
                "{:?}",
                decoded.operation
            );
            let mut state = state_with(CR4_OSXSAVE);
            state.sse.as_mut().unwrap().xmm[1] = [0x37; 16];
            state.sse.as_mut().unwrap().xmm[2] = 4.0f32
                .to_le_bytes()
                .into_iter()
                .chain([0x91; 12])
                .collect::<Vec<_>>()
                .try_into()
                .unwrap();
            let merge = state.sse.as_ref().unwrap().xmm[1];
            assert!(matches!(
                execute::step(
                    &mut state,
                    &mut Ram::new(CODE, &code),
                    AccessContext::default()
                )
                .unwrap(),
                StepOutcome::Advanced
            ));
            let actual = state.sse.as_ref().unwrap().xmm[destination];
            assert_eq!(&actual[4..], &merge[4..]);
            let value = f32::from_le_bytes(actual[..4].try_into().unwrap());
            assert!(
                (value - expected).abs() < 0.001,
                "{code:02x?}: {value} expected {expected}"
            );
        }
    }

    // A malformed pp and a missing YMM state both reject before the m32 read.
    for code in [
        &[0xc5, 0x79, 0x53, 0x00][..], // pp=66
        &[0xc5, 0x7b, 0x52, 0x00],     // pp=F2
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = u64::MAX;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(code);
        assert!(
            matches!(execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(), StepOutcome::Fault(ref fault) if fault.vector == 6)
        );
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());
    }
    let code = [0xc5, 0x76, 0x53, 0x00]; // VRCPSS ymm-shaped LIG bit, m32
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rax as usize] = DATA + 3;
    state.xcr0 = Some(0b110);
    let mut memory = FpReadTraceMemory::new(&code, None);
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(memory.reads, vec![(DATA + 3, 4)]);

    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rax as usize] = DATA + 3;
    state.xcr0 = Some(0b010); // Missing XCR0.YMM must precede the m32 read.
    let before = state.clone();
    let mut memory = VexAdmissionMemory::new(&code);
    assert!(
        matches!(execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(), StepOutcome::Fault(ref fault) if fault.vector == 6)
    );
    assert_eq!(state, before);
    assert!(memory.reads.is_empty());
}

#[test]
fn a7_2b_vex_reciprocal_scalar_high_register_and_vex_prefix_no_read() {
    for opcode in [0x53u8, 0x52] {
        let code = [0xc4, 0x41, 0x32, opcode, 0xc2]; // dst=xmm8, merge=xmm9, src=xmm10
        let decoded =
            long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                .unwrap();
        assert!(
            matches!(decoded.operation, Operation::VexFpMisc { kind, shape: od_isa::long_decode::SseFpShape::Scalar32, bits: 128, destination: 8, src1: 9, source: Sse3Source::Register(10), .. } if kind == if opcode == 0x53 { od_isa::long_decode::SseFpMiscKind::Rcp } else { od_isa::long_decode::SseFpMiscKind::Rsqrt })
        );
        let mut state = state_with(CR4_OSXSAVE);
        state.sse.as_mut().unwrap().xmm[9] = [0x45; 16];
        state.sse.as_mut().unwrap().xmm[10] = 4.0f32
            .to_le_bytes()
            .into_iter()
            .chain([0; 12])
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        assert!(matches!(
            execute::step(
                &mut state,
                &mut Ram::new(CODE, &code),
                AccessContext::default()
            )
            .unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(&state.sse.as_ref().unwrap().xmm[8][4..], &[0x45; 12]);
        assert_eq!(state.sse.as_ref().unwrap().ymm_hi[8], [0; 16]);
    }

    // Map 3 has no VEX opcode 52/53 form, so the known illegal map is #UD
    // before ModRM's memory operand can be touched.
    for opcode in [0x52u8, 0x53] {
        let code = [0xc4, 0xe3, 0x72, opcode, 0x00];
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = u64::MAX;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(&code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Fault(ref fault) if fault.vector == 6
        ));
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());
        assert!(memory.writes.is_empty());
    }
}

#[test]
fn a7_2b_vex_reciprocal_scalar_special_values_are_flagless() {
    for (opcode, reciprocal) in [(0x53u8, true), (0x52, false)] {
        let code = [0xc4, 0xe1, 0xf2, opcode, 0xc2]; // scalar, merge xmm1, source xmm2
        let cases = [
            (
                0x0000_0000u32,
                if reciprocal { 0x7f80_0000 } else { 0x7f80_0000 },
            ),
            (0x8000_0000, 0xff80_0000),
            (0x7f80_0000, 0x0000_0000),
            (
                0xff80_0000,
                if reciprocal { 0x8000_0000 } else { 0xffc0_0000 },
            ),
            (0x0000_0001, 0x7f80_0000), // denormals are treated as signed zero
            (0x8000_0001, 0xff80_0000),
            (
                0xbf80_0000,
                if reciprocal { 0xbf80_0000 } else { 0xffc0_0000 },
            ),
        ];
        for (input, expected) in cases {
            let mut state = state_with(CR4_OSXSAVE);
            let merge = [0x62; 16];
            state.sse.as_mut().unwrap().xmm[1] = merge;
            state.sse.as_mut().unwrap().xmm[2] = input
                .to_le_bytes()
                .into_iter()
                .chain([0x00; 12])
                .collect::<Vec<_>>()
                .try_into()
                .unwrap();
            state.sse.as_mut().unwrap().xmm[0] = [0xa5; 16];
            state.sse.as_mut().unwrap().ymm_hi[0] = [0x5a; 16];
            state.sse.as_mut().unwrap().mxcsr = 0x9fc0; // RC/DAZ/FTZ and masks must not affect these ops.
            state.rflags = 0x8d7;
            let before_flags = state.rflags;
            let before_mxcsr = state.sse.as_ref().unwrap().mxcsr;
            assert!(
                matches!(
                    execute::step(
                        &mut state,
                        &mut Ram::new(CODE, &code),
                        AccessContext::default()
                    )
                    .unwrap(),
                    StepOutcome::Advanced
                ),
                "{code:02x?} input={input:#010x}"
            );
            let result = state.sse.as_ref().unwrap().xmm[0];
            assert_eq!(
                u32::from_le_bytes(result[..4].try_into().unwrap()),
                expected
            );
            assert_eq!(&result[4..], &merge[4..]);
            assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
            assert_eq!(state.sse.as_ref().unwrap().mxcsr, before_mxcsr);
            assert_eq!(state.rflags, before_flags);
        }

        for input in [0x7fc1_2345u32, 0x7fa1_2345, 0xffa1_2345] {
            let mut state = state_with(CR4_OSXSAVE);
            state.sse.as_mut().unwrap().xmm[1] = [0x69; 16];
            state.sse.as_mut().unwrap().xmm[2] = input
                .to_le_bytes()
                .into_iter()
                .chain([0; 12])
                .collect::<Vec<_>>()
                .try_into()
                .unwrap();
            let before_mxcsr = state.sse.as_ref().unwrap().mxcsr;
            assert!(
                matches!(
                    execute::step(
                        &mut state,
                        &mut Ram::new(CODE, &code),
                        AccessContext::default()
                    )
                    .unwrap(),
                    StepOutcome::Advanced
                ),
                "{code:02x?} NaN={input:#010x}"
            );
            assert!(
                f32::from_bits(u32::from_le_bytes(
                    state.sse.as_ref().unwrap().xmm[0][..4].try_into().unwrap()
                ))
                .is_nan()
            );
            assert_eq!(&state.sse.as_ref().unwrap().xmm[0][4..], &[0x69; 12]);
            assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
            assert_eq!(state.sse.as_ref().unwrap().mxcsr, before_mxcsr);
        }
    }
}

#[test]
fn a7_2b_vex_packed_arithmetic_executes_each_kernel_kind() {
    let cases: [(&[u8], f32); 7] = [
        (&[0xc5, 0xf0, 0x58, 0xc2], 12.0),          // VADDPS
        (&[0xc5, 0xf0, 0x5c, 0xc2], 6.0),           // VSUBPS
        (&[0xc5, 0xf0, 0x59, 0xc2], 27.0),          // VMULPS
        (&[0xc5, 0xf0, 0x5e, 0xc2], 3.0),           // VDIVPS
        (&[0xc5, 0xf8, 0x51, 0xc2], 3.0f32.sqrt()), // VSQRTPS, source xmm2
        (&[0xc5, 0xf0, 0x5d, 0xc2], 3.0),           // VMINPS
        (&[0xc5, 0xf0, 0x5f, 0xc2], 9.0),           // VMAXPS
    ];
    for (code, expected_low) in cases {
        let mut state = state_with(CR4_OSXSAVE);
        state.sse.as_mut().unwrap().xmm[1] = f32x4(9.0, 8.0, 7.0, 6.0);
        state.sse.as_mut().unwrap().xmm[2] = f32x4(3.0, 4.0, 5.0, 6.0);
        state.sse.as_mut().unwrap().ymm_hi[0] = [0xcc; 16];
        let mut memory = Ram::new(CODE, code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Advanced),
            "{code:02x?}: {outcome:?}"
        );
        assert_eq!(
            get_f32(&state.sse.as_ref().unwrap().xmm[0], 0),
            expected_low,
            "{code:02x?}"
        );
        assert_eq!(
            state.sse.as_ref().unwrap().ymm_hi[0],
            [0; 16],
            "{code:02x?}"
        );
    }
}

#[test]
fn a7_2b_vex_scalar_merge_zeroing_and_minmax_ties_follow_sdm() {
    let mut state = state_with(CR4_OSXSAVE);
    {
        let sse = state.sse.as_mut().unwrap();
        sse.xmm[1] = f32x4(1.0, 11.0, 12.0, 13.0);
        sse.xmm[2] = f32x4(2.0, 21.0, 22.0, 23.0);
        sse.ymm_hi[0] = [0xa5; 16];
    }
    let code = [0xc5, 0xf2, 0x58, 0xc2]; // VADDSS xmm0,xmm1,xmm2
    let mut memory = Ram::new(CODE, &code);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced));
    let sse = state.sse.as_ref().unwrap();
    assert_eq!(get_f32(&sse.xmm[0], 0), 3.0);
    assert_eq!(&sse.xmm[0][4..], &f32x4(0.0, 11.0, 12.0, 13.0)[4..]);
    assert_eq!(sse.ymm_hi[0], [0; 16]);

    // The binary64 scalar path keeps src1's remaining qword and zeroes YMM high.
    let code = [0xc5, 0xf3, 0x58, 0xc2]; // VADDSD xmm0,xmm1,xmm2
    state.rip = CODE;
    state.sse.as_mut().unwrap().xmm[1] = f64x2(1.5, 11.0);
    state.sse.as_mut().unwrap().xmm[2] = f64x2(2.0, 22.0);
    state.sse.as_mut().unwrap().ymm_hi[0] = [0x3c; 16];
    let mut memory = Ram::new(CODE, &code);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced));
    let sse = state.sse.as_ref().unwrap();
    assert_eq!(get_f64(&sse.xmm[0], 0), 3.5);
    assert_eq!(get_f64(&sse.xmm[0], 1), 11.0);
    assert_eq!(sse.ymm_hi[0], [0; 16]);

    // VSQRTSS gets its scalar operand from r/m and preserves the vvvv source above it.
    let code = [0xc5, 0xf2, 0x51, 0xc2];
    state.rip = CODE;
    state.sse.as_mut().unwrap().xmm[1] = f32x4(9.0, 31.0, 32.0, 33.0);
    state.sse.as_mut().unwrap().xmm[2] = f32x4(4.0, 41.0, 42.0, 43.0);
    let mut memory = Ram::new(CODE, &code);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced));
    let sse = state.sse.as_ref().unwrap();
    assert_eq!(get_f32(&sse.xmm[0], 0), 2.0);
    assert_eq!(&sse.xmm[0][4..], &f32x4(0.0, 31.0, 32.0, 33.0)[4..]);
    assert_eq!(sse.ymm_hi[0], [0; 16]);

    // MINSS returns the second operand for equal values, including signed zero.
    let code = [0xc5, 0xf2, 0x5d, 0xc2];
    state.rip = CODE;
    state.sse.as_mut().unwrap().xmm[1] = f32x4(0.0, 1.0, 2.0, 3.0);
    state.sse.as_mut().unwrap().xmm[2] = f32x4(-0.0, 4.0, 5.0, 6.0);
    let mut memory = Ram::new(CODE, &code);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced));
    assert_eq!(
        state.sse.as_ref().unwrap().xmm[0][..4],
        (-0.0f32).to_bits().to_le_bytes()
    );

    // A quiet NaN in either source also selects the second source and sets IE.
    state.rip = CODE;
    state.sse.as_mut().unwrap().xmm[1] = f32x4(f32::NAN, 1.0, 2.0, 3.0);
    state.sse.as_mut().unwrap().xmm[2] = f32x4(7.0, 4.0, 5.0, 6.0);
    let mut memory = Ram::new(CODE, &code);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced));
    assert_eq!(get_f32(&state.sse.as_ref().unwrap().xmm[0], 0), 7.0);
    assert_ne!(
        state.sse.as_ref().unwrap().mxcsr & 1,
        0,
        "invalid sticky flag"
    );
}

#[test]
fn a7_2b_vex_ss_arithmetic_obeys_mxcsr_rounding_and_exception_flags() {
    let code = [0xc5, 0xf2, 0x58, 0xc2]; // VADDSS xmm0,xmm1,xmm2
    let mut state = state_with(CR4_OSXSAVE);
    {
        let sse = state.sse.as_mut().unwrap();
        sse.xmm[1] = f32x4(1.0, 0.0, 0.0, 0.0);
        sse.xmm[2] = f32x4(2f32.powi(-24), 0.0, 0.0, 0.0);
        sse.mxcsr = 0x1f80 | (2 << 13); // round toward +infinity
    }
    let mut memory = Ram::new(CODE, &code);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced));
    assert_eq!(
        state.sse.as_ref().unwrap().xmm[0][..4],
        (1.0f32.to_bits() + 1).to_le_bytes()
    );
    assert_ne!(
        state.sse.as_ref().unwrap().mxcsr & (1 << 5),
        0,
        "precision sticky flag"
    );

    let code = [0xc5, 0xf2, 0x5e, 0xc2]; // VDIVSS xmm0,xmm1,xmm2
    state.rip = CODE;
    {
        let sse = state.sse.as_mut().unwrap();
        sse.xmm[1] = f32x4(1.0, 0.0, 0.0, 0.0);
        sse.xmm[2] = f32x4(0.0, 0.0, 0.0, 0.0);
        sse.mxcsr = 0x1f80; // masked divide-by-zero
    }
    let mut memory = Ram::new(CODE, &code);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(
        get_f32(&state.sse.as_ref().unwrap().xmm[0], 0),
        f32::INFINITY
    );
    assert_ne!(
        state.sse.as_ref().unwrap().mxcsr & (1 << 2),
        0,
        "ZE sticky flag"
    );
}

#[test]
fn a7_2b_vex_fp_memory_width_and_wide_fault_are_transactional() {
    let cases: [(&[u8], &[(u64, usize)]); 4] = [
        (&[0xc5, 0xf2, 0x58, 0x00], &[(DATA, 4)]),  // VADDSS
        (&[0xc5, 0xf3, 0x58, 0x00], &[(DATA, 8)]),  // VADDSD
        (&[0xc5, 0xf0, 0x58, 0x00], &[(DATA, 16)]), // VADDPS xmm
        (&[0xc5, 0xf4, 0x58, 0x00], &[(DATA, 16), (DATA + 16, 16)]), // VADDPS ymm
    ];
    for (code, expected_reads) in cases {
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = DATA;
        let mut memory = FpReadTraceMemory::new(code, None);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Advanced),
            "{code:02x?}: {outcome:?}"
        );
        assert_eq!(&memory.reads, expected_reads, "{code:02x?}");
    }

    let code = [0xc5, 0xf4, 0x58, 0x00]; // VADDPS ymm0,ymm1,[rax]
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rax as usize] = DATA;
    state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
    state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
    let before = state.clone();
    let mut memory = FpReadTraceMemory::new(&code, Some(DATA + 16));
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(
        matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 14),
        "{outcome:?}"
    );
    assert_eq!(memory.reads, vec![(DATA, 16), (DATA + 16, 16)]);
    assert_eq!(state, before, "second-half #PF must not commit FP state");
}

#[test]
fn a7_2c_vex_horizontal_fp_forms_decode_and_execute_all_widths() {
    use od_isa::long_decode::{SseFpArithKind as Kind, SseFpShape as Shape};

    let cases = [
        (0x03, 0x7c, Kind::HAdd, Shape::Packed32),
        (0x01, 0x7c, Kind::HAdd, Shape::Packed64),
        (0x03, 0x7d, Kind::HSub, Shape::Packed32),
        (0x01, 0x7d, Kind::HSub, Shape::Packed64),
    ];
    for (pp, opcode, kind, shape) in cases {
        for wide in [false, true] {
            for w in [false, true] {
                let vex2 = 0x70 | pp | if wide { 0x04 } else { 0 } | if w { 0x80 } else { 0 };
                let code = [0xc4, 0xe1, vex2, opcode, 0xc2];
                let decoded =
                    long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                        .unwrap_or_else(|error| panic!("{code:02x?}: {error:?}"));
                assert!(
                    matches!(
                        decoded.operation,
                        Operation::VexFpArith {
                            kind: actual_kind,
                            shape: actual_shape,
                            bits,
                            destination: 0,
                            src1: 1,
                            source: Sse3Source::Register(2),
                        } if actual_kind == kind && actual_shape == shape
                            && bits == if wide { 256 } else { 128 }
                    ),
                    "{code:02x?}: {:?}",
                    decoded.operation
                );

                let mut state = state_with(CR4_OSXSAVE);
                state.rflags = 0x8d5;
                if shape == Shape::Packed32 {
                    state.sse.as_mut().unwrap().xmm[1] = f32x4(1.0, 2.0, 4.0, 8.0);
                    state.sse.as_mut().unwrap().xmm[2] = f32x4(10.0, 20.0, 40.0, 80.0);
                    state.sse.as_mut().unwrap().ymm_hi[1] = f32x4(16.0, 32.0, 64.0, 128.0);
                    state.sse.as_mut().unwrap().ymm_hi[2] = f32x4(160.0, 320.0, 640.0, 1280.0);
                } else {
                    state.sse.as_mut().unwrap().xmm[1] = f64x2(1.0, 2.0);
                    state.sse.as_mut().unwrap().xmm[2] = f64x2(10.0, 20.0);
                    state.sse.as_mut().unwrap().ymm_hi[1] = f64x2(4.0, 8.0);
                    state.sse.as_mut().unwrap().ymm_hi[2] = f64x2(40.0, 80.0);
                }
                let mut memory = Ram::new(CODE, &code);
                let outcome =
                    execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
                assert!(
                    matches!(outcome, StepOutcome::Advanced),
                    "{code:02x?}: {outcome:?}"
                );
                let sse = state.sse.as_ref().unwrap();
                if shape == Shape::Packed32 {
                    let (lo, hi) = if kind == Kind::HAdd {
                        ([3.0, 12.0, 30.0, 120.0], [48.0, 192.0, 480.0, 1920.0])
                    } else {
                        ([-1.0, -4.0, -10.0, -40.0], [-16.0, -64.0, -160.0, -640.0])
                    };
                    let actual_lo = std::array::from_fn::<_, 4, _>(|i| get_f32(&sse.xmm[0], i));
                    assert_eq!(actual_lo, lo, "{code:02x?}");
                    if wide {
                        let actual_hi =
                            std::array::from_fn::<_, 4, _>(|i| get_f32(&sse.ymm_hi[0], i));
                        assert_eq!(actual_hi, hi, "{code:02x?}");
                    } else {
                        assert_eq!(sse.ymm_hi[0], [0; 16], "VEX.128 upper YMM must be zero");
                    }
                } else {
                    let actual_lo = std::array::from_fn::<_, 2, _>(|i| get_f64(&sse.xmm[0], i));
                    let lo = if kind == Kind::HAdd {
                        [3.0, 30.0]
                    } else {
                        [-1.0, -10.0]
                    };
                    assert_eq!(actual_lo, lo, "{code:02x?}");
                    if wide {
                        let actual_hi =
                            std::array::from_fn::<_, 2, _>(|i| get_f64(&sse.ymm_hi[0], i));
                        let hi = if kind == Kind::HAdd {
                            [12.0, 120.0]
                        } else {
                            [-4.0, -40.0]
                        };
                        assert_eq!(actual_hi, hi, "{code:02x?}");
                    } else {
                        assert_eq!(sse.ymm_hi[0], [0; 16], "VEX.128 upper YMM must be zero");
                    }
                }
                assert_eq!(state.rflags, 0x8d5, "packed FP arithmetic preserves EFLAGS");
                assert_eq!(
                    sse.mxcsr, 0x1f80,
                    "exact finite arithmetic must not raise flags"
                );
            }
        }
    }
}

#[test]
fn a7_2c_vex_horizontal_fp_memory_width_fault_and_invalid_prefixes() {
    const PAGE_BOUNDARY: u64 = 0x30000;
    let cases = [
        (0x03, 0x7c, 16usize),
        (0x01, 0x7c, 16),
        (0x03, 0x7d, 16),
        (0x01, 0x7d, 16),
    ];
    for (pp, opcode, width) in cases {
        for wide in [false, true] {
            let vex2 = 0x70 | pp | if wide { 0x04 } else { 0 };
            let code = [0xc4, 0xe1, vex2, opcode, 0x00]; // [rax]
            let expected_reads = if wide {
                vec![(DATA + 1, 16), (DATA + 17, 16)]
            } else {
                vec![(DATA + 1, width)]
            };
            let mut state = state_with(CR4_OSXSAVE);
            state.gpr[Register::Rax as usize] = DATA + 1;
            let mut memory = FpReadTraceMemory::new(&code, None);
            let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
            assert!(
                matches!(outcome, StepOutcome::Advanced),
                "{code:02x?}: {outcome:?}"
            );
            assert_eq!(memory.reads, expected_reads, "{code:02x?}");

            if wide {
                let start = PAGE_BOUNDARY - 16;
                let mut state = state_with(CR4_OSXSAVE);
                state.gpr[Register::Rax as usize] = start;
                state.sse.as_mut().unwrap().xmm[0] = [0xa5; 16];
                state.sse.as_mut().unwrap().ymm_hi[0] = [0x5a; 16];
                let before = state.clone();
                let mut memory = FpReadTraceMemory::new(&code, Some(PAGE_BOUNDARY));
                let outcome =
                    execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
                assert!(
                    matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 14 && fault.linear_address == Some(PAGE_BOUNDARY)),
                    "{outcome:?}"
                );
                assert_eq!(memory.reads, vec![(start, 16), (PAGE_BOUNDARY, 16)]);
                assert_eq!(state, before, "second-half #PF must not commit FP state");
            }
        }
    }

    for (pp, opcode) in [(0x00, 0x7c), (0x02, 0x7c), (0x00, 0x7d), (0x02, 0x7d)] {
        let code = [0xc4, 0xe1, 0x70 | pp, opcode, 0x00];
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = DATA;
        let before = state.clone();
        let mut memory = FpReadTraceMemory::new(&code, None);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6),
            "{code:02x?}: {outcome:?}"
        );
        assert!(
            memory.reads.is_empty(),
            "invalid pp must precede data access"
        );
        assert_eq!(state, before, "invalid pp must not mutate guest state");
    }

    let code = [0xc4, 0xe1, 0x77, 0x7c, 0x00]; // valid VHADDPS YMM, XMM1, [rax]
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rax as usize] = DATA;
    state.xcr0 = Some(0b011); // SSE enabled, YMM state disabled
    let before = state.clone();
    let mut memory = FpReadTraceMemory::new(&code, None);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(
        matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6),
        "{outcome:?}"
    );
    assert!(
        memory.reads.is_empty(),
        "XCR0 gate must precede data access"
    );
    assert_eq!(state, before);
}

#[test]
fn a7_2c_vex_horizontal_fp_aliases_extended_registers_and_exception_priority() {
    const CR4_BASE: u64 = 1 << 5;
    const CR4_OSXMMEXCPT: u64 = 1 << 10;
    const CR4_OSXSAVE: u64 = 1 << 18;
    const MXCSR_IE: u32 = 1;
    const MXCSR_OE: u32 = 1 << 3;
    const MXCSR_PE: u32 = 1 << 5;

    // destination aliases src1, then aliases src2. Inputs are sampled before commit.
    for code in [
        [0xc5, 0xfb, 0x7c, 0xc2], // VHADDPS xmm0,xmm0,xmm2
        [0xc5, 0xf3, 0x7c, 0xd2], // VHADDPS xmm2,xmm1,xmm2
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        state.sse.as_mut().unwrap().xmm[0] = f32x4(1.0, 2.0, 4.0, 8.0);
        state.sse.as_mut().unwrap().xmm[1] = f32x4(1.0, 2.0, 4.0, 8.0);
        state.sse.as_mut().unwrap().xmm[2] = f32x4(10.0, 20.0, 40.0, 80.0);
        let mut memory = Ram::new(CODE, &code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Advanced),
            "{code:02x?}: {outcome:?}"
        );
        let dest = if code[3] >> 3 & 7 == 0 { 0 } else { 2 };
        let actual =
            std::array::from_fn::<_, 4, _>(|i| get_f32(&state.sse.as_ref().unwrap().xmm[dest], i));
        assert_eq!(actual, [3.0, 12.0, 30.0, 120.0], "{code:02x?}");
    }

    // C4 R/V/B extensions address YMM8, YMM9, and YMM10 in the high-register form.
    let high_code = [0xc4, 0x01, 0x37, 0x7d, 0xc2]; // VHSUBPS ymm8,ymm9,ymm10
    let mut state = state_with(CR4_OSXSAVE);
    state.sse.as_mut().unwrap().xmm[9] = f32x4(1.0, 3.0, 10.0, 30.0);
    state.sse.as_mut().unwrap().xmm[10] = f32x4(5.0, 9.0, 50.0, 90.0);
    state.sse.as_mut().unwrap().ymm_hi[9] = f32x4(100.0, 300.0, 1000.0, 3000.0);
    state.sse.as_mut().unwrap().ymm_hi[10] = f32x4(500.0, 900.0, 5000.0, 9000.0);
    let mut memory = Ram::new(CODE, &high_code);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let low = std::array::from_fn::<_, 4, _>(|i| get_f32(&state.sse.as_ref().unwrap().xmm[8], i));
    let high =
        std::array::from_fn::<_, 4, _>(|i| get_f32(&state.sse.as_ref().unwrap().ymm_hi[8], i));
    assert_eq!(low, [-2.0, -20.0, -4.0, -40.0]);
    assert_eq!(high, [-200.0, -2000.0, -400.0, -4000.0]);

    // A low-half overflow produces masked OE|PE. A signaling NaN in the high
    // half produces unmasked IE, which has higher priority and suppresses the
    // post-computation flags from the other lane.
    let code = [0xc5, 0xf7, 0x7c, 0xc2]; // VHADDPS ymm0,ymm1,ymm2
    let signaling_nan = f32::from_bits(0x7f80_0001);
    let mut state = state_with(CR4_OSXSAVE);
    state.activity = Some(od_isa::CpuActivity::Running);
    state.sti_shadow = Some(od_isa::StiShadow::Clear);
    state.cr4 = Some(CR4_BASE | CR4_OSFXSR | CR4_OSXSAVE | CR4_OSXMMEXCPT);
    state.xcr0 = Some(0b111);
    state.rflags = 0x8d5;
    state.sse.as_mut().unwrap().xmm[1] = f32x4(3.0e38, 3.0e38, 1.0, 2.0);
    state.sse.as_mut().unwrap().xmm[2] = f32x4(0.0, 0.0, 0.0, 0.0);
    state.sse.as_mut().unwrap().ymm_hi[1] = f32x4(1.0, 2.0, 3.0, 4.0);
    state.sse.as_mut().unwrap().ymm_hi[2] = f32x4(signaling_nan, 1.0, 1.0, 2f32.powi(-24));
    state.sse.as_mut().unwrap().mxcsr = 0x1f80 & !(1 << 7); // unmask IE only
    let before = state.clone();
    let mut memory = Ram::new(CODE, &code);
    let result = execute::run_with_cpuid_profile(
        &mut state,
        &mut memory,
        execute::RunConfig {
            instruction_budget: 1,
            stop_rip: None,
            context: AccessContext::default(),
        },
        &od_isa::cpuid::CpuidProfile::OdX8664V2Windows,
        || false,
    );
    assert!(
        matches!(result.exit, execute::RunExit::Fault(ref fault) if fault.vector == 19),
        "{result:?}"
    );
    assert_eq!(result.instructions_executed, 0);
    assert_eq!(state.rip, before.rip);
    assert_eq!(state.rflags, before.rflags, "FP exceptions preserve EFLAGS");
    assert_eq!(
        state.sse.as_ref().unwrap().xmm[0],
        before.sse.as_ref().unwrap().xmm[0]
    );
    assert_eq!(
        state.sse.as_ref().unwrap().ymm_hi[0],
        before.sse.as_ref().unwrap().ymm_hi[0]
    );
    assert_eq!(state.sse.as_ref().unwrap().mxcsr & 0x3f, MXCSR_IE);

    // With all exceptions masked, all three sticky classes from the same
    // mixed-half operation are retained.
    let mut masked = before.clone();
    masked.sse.as_mut().unwrap().mxcsr = 0x1f80;
    let mut memory = Ram::new(CODE, &code);
    let result = execute::run_with_cpuid_profile(
        &mut masked,
        &mut memory,
        execute::RunConfig {
            instruction_budget: 1,
            stop_rip: None,
            context: AccessContext::default(),
        },
        &od_isa::cpuid::CpuidProfile::OdX8664V2Windows,
        || false,
    );
    assert!(
        matches!(result.exit, execute::RunExit::InstructionBudgetExhausted),
        "{result:?}"
    );
    let sticky = masked.sse.as_ref().unwrap().mxcsr & 0x3f;
    assert_eq!(
        sticky & (MXCSR_IE | MXCSR_OE | MXCSR_PE),
        MXCSR_IE | MXCSR_OE | MXCSR_PE
    );

    // When only PE is unmasked, the low-half overflow still records OE|PE and
    // the high-half signaling NaN records IE; the post exception faults.
    let mut unmasked_pe = before;
    unmasked_pe.sse.as_mut().unwrap().mxcsr = 0x1f80 & !(1 << 12); // IE masked, PE unmasked
    let mut memory = Ram::new(CODE, &code);
    let result = execute::run_with_cpuid_profile(
        &mut unmasked_pe,
        &mut memory,
        execute::RunConfig {
            instruction_budget: 1,
            stop_rip: None,
            context: AccessContext::default(),
        },
        &od_isa::cpuid::CpuidProfile::OdX8664V2Windows,
        || false,
    );
    assert!(
        matches!(result.exit, execute::RunExit::Fault(ref fault) if fault.vector == 19),
        "{result:?}"
    );
    assert_eq!(
        unmasked_pe.sse.as_ref().unwrap().mxcsr & 0x3f,
        MXCSR_IE | MXCSR_OE | MXCSR_PE
    );
}

#[test]
fn a7_2b_public_cpuid_cr4_contract_enables_vex_fault_priority() {
    const CR4_BASE: u64 = 1 << 5;
    const CR4_OSXMMEXCPT: u64 = 1 << 10;
    const CR4_OSXSAVE: u64 = 1 << 18;
    let config = || execute::RunConfig {
        instruction_budget: 1,
        stop_rip: None,
        context: AccessContext::default(),
    };
    let run =
        |state: &mut LongModeState, memory: &mut Ram, profile: &od_isa::cpuid::CpuidProfile| {
            execute::run_with_cpuid_profile(state, memory, config(), profile, || false)
        };

    // XSAVE is declared by the profile, but clear OSXSAVE makes any VEX form #UD.
    let code = [0xc5, 0xf0, 0x58, 0x00]; // VADDPS xmm0,xmm1,[rax]
    let mut state = state_with(CR4_OSXSAVE);
    state.activity = Some(od_isa::CpuActivity::Running);
    state.sti_shadow = Some(od_isa::StiShadow::Clear);
    state.cr4 = Some(CR4_BASE | CR4_OSFXSR);
    state.gpr[Register::Rax as usize] = u64::MAX;
    let before = state.clone();
    let mut memory = Ram::new(CODE, &code);
    let result = run(
        &mut state,
        &mut memory,
        &od_isa::cpuid::CpuidProfile::OdX8664V2Windows,
    );
    assert!(
        matches!(result.exit, execute::RunExit::Fault(ref fault) if fault.vector == 6),
        "{result:?}"
    );
    assert_eq!(state, before);

    // ROUND packed and scalar forms share the same OSXSAVE-first gate. The
    // inaccessible source proves that #UD is raised before the scalar m32 read.
    for code in [
        &[0xc4, 0xe3, 0xf9, 0x08, 0x00, 0x03][..], // VROUNDPS xmm0,[rax],3; W=1
        &[0xc4, 0xe3, 0xf1, 0x0a, 0x00, 0x03][..], // VROUNDSS xmm0,xmm1,[rax],3; W=1
        &[0xc4, 0xe1, 0x70, 0xc2, 0x18, 0x00][..], // VCMPPS xmm3,xmm1,[rax],EQ
        &[0xc4, 0xe1, 0x78, 0x50, 0xc1][..],       // VMOVMSKPS eax,xmm1
        &[0xc4, 0xe1, 0x79, 0x50, 0xc1][..],       // VMOVMSKPD eax,xmm1
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        state.activity = Some(od_isa::CpuActivity::Running);
        state.sti_shadow = Some(od_isa::StiShadow::Clear);
        state.cr4 = Some(CR4_BASE | CR4_OSFXSR);
        state.xcr0 = Some(0b111);
        state.gpr[Register::Rax as usize] = u64::MAX;
        let before = state.clone();
        let mut memory = Ram::new(CODE, code);
        let result = run(
            &mut state,
            &mut memory,
            &od_isa::cpuid::CpuidProfile::OdX8664V2Windows,
        );
        assert!(
            matches!(result.exit, execute::RunExit::Fault(ref fault) if fault.vector == 6),
            "{code:02x?}: {result:?}"
        );
        assert_eq!(state, before, "{code:02x?}");
    }

    // CPUID.1 keeps XSAVE capability bit 26 profile-owned and reflects
    // CR4.OSXSAVE dynamically in bit 27.
    let mut state = state_with(CR4_OSXSAVE);
    state.activity = Some(od_isa::CpuActivity::Running);
    state.sti_shadow = Some(od_isa::StiShadow::Clear);
    state.cr4 = Some(CR4_BASE | CR4_OSFXSR);
    state.gpr[Register::Rax as usize] = 1;
    let mut memory = Ram::new(CODE, &[0x0f, 0xa2]); // CPUID leaf 1
    let result = run(
        &mut state,
        &mut memory,
        &od_isa::cpuid::CpuidProfile::OdX8664V2Windows,
    );
    assert!(
        matches!(result.exit, execute::RunExit::InstructionBudgetExhausted),
        "{result:?}"
    );
    assert_ne!(state.gpr[Register::Rcx as usize] & (1 << 26), 0);
    assert_eq!(state.gpr[Register::Rcx as usize] & (1 << 27), 0);

    state.rip = CODE;
    state.cr4 = Some(CR4_BASE | CR4_OSFXSR | CR4_OSXSAVE);
    state.gpr[Register::Rax as usize] = 1;
    let mut memory = Ram::new(CODE, &[0x0f, 0xa2]);
    let result = run(
        &mut state,
        &mut memory,
        &od_isa::cpuid::CpuidProfile::OdX8664V2Windows,
    );
    assert!(
        matches!(result.exit, execute::RunExit::InstructionBudgetExhausted),
        "{result:?}"
    );
    assert_ne!(state.gpr[Register::Rcx as usize] & (1 << 27), 0);

    // XGETBV is #UD without OSXSAVE and reads XCR0 when it is set.
    let mut state = state_with(CR4_OSXSAVE);
    state.activity = Some(od_isa::CpuActivity::Running);
    state.sti_shadow = Some(od_isa::StiShadow::Clear);
    state.cr4 = Some(CR4_BASE | CR4_OSFXSR);
    state.xcr0 = Some(0b111);
    let before = state.clone();
    let mut memory = Ram::new(CODE, &[0x0f, 0x01, 0xd0]); // XGETBV
    let result = run(
        &mut state,
        &mut memory,
        &od_isa::cpuid::CpuidProfile::OdX8664V2Windows,
    );
    assert!(
        matches!(
            result.exit,
            execute::RunExit::Fault(ref fault) if fault.vector == 6
        ),
        "{result:?}"
    );
    assert_eq!(state, before);

    state.rip = CODE;
    state.cr4 = Some(CR4_BASE | CR4_OSFXSR | CR4_OSXSAVE);
    state.gpr[Register::Rcx as usize] = 0;
    let mut memory = Ram::new(CODE, &[0x0f, 0x01, 0xd0]);
    let result = run(
        &mut state,
        &mut memory,
        &od_isa::cpuid::CpuidProfile::OdX8664V2Windows,
    );
    assert!(
        matches!(result.exit, execute::RunExit::InstructionBudgetExhausted),
        "{result:?}"
    );
    assert_eq!(state.gpr[Register::Rax as usize], 0b111);
    assert_eq!(state.gpr[Register::Rdx as usize], 0);

    // OSXSAVE and OSXMMEXCPT together make an unmasked divide-by-zero #XM.
    let code = [0xc5, 0xf2, 0x5e, 0xc2]; // VDIVSS xmm0,xmm1,xmm2
    let mut state = state_with(CR4_OSXSAVE);
    state.activity = Some(od_isa::CpuActivity::Running);
    state.sti_shadow = Some(od_isa::StiShadow::Clear);
    state.cr4 = Some(CR4_BASE | CR4_OSFXSR | CR4_OSXSAVE | CR4_OSXMMEXCPT);
    state.sse.as_mut().unwrap().xmm[0] = f32x4(99.0, 7.0, 8.0, 9.0);
    state.sse.as_mut().unwrap().xmm[1] = f32x4(1.0, 0.0, 0.0, 0.0);
    state.sse.as_mut().unwrap().xmm[2] = f32x4(0.0, 0.0, 0.0, 0.0);
    state.sse.as_mut().unwrap().mxcsr = 0x1f80 & !(1 << 9);
    let mut memory = Ram::new(CODE, &code);
    let result = run(
        &mut state,
        &mut memory,
        &od_isa::cpuid::CpuidProfile::OdX8664V2Windows,
    );
    assert!(
        matches!(result.exit, execute::RunExit::Fault(ref fault) if fault.vector == 19),
        "{result:?}"
    );
    assert_eq!(result.instructions_executed, 0);
    assert_eq!(state.rip, CODE);
    assert_eq!(
        state.sse.as_ref().unwrap().xmm[0],
        f32x4(99.0, 7.0, 8.0, 9.0)
    );
    assert_eq!(
        state.sse.as_ref().unwrap().mxcsr,
        (0x1f80 & !(1 << 9)) | (1 << 2)
    );

    // Without OSXMMEXCPT, the same unmasked SIMD exception raises #UD.
    state.rip = CODE;
    state.cr4 = Some(CR4_BASE | CR4_OSFXSR | CR4_OSXSAVE);
    let mut memory = Ram::new(CODE, &code);
    let result = run(
        &mut state,
        &mut memory,
        &od_isa::cpuid::CpuidProfile::OdX8664V2Windows,
    );
    assert!(
        matches!(result.exit, execute::RunExit::Fault(ref fault) if fault.vector == 6),
        "{result:?}"
    );

    // The same CR4.OSXSAVE state is refused if CPUID.1:ECX.XSAVE is absent.
    state.rip = CODE;
    state.cr4 = Some(CR4_BASE | CR4_OSFXSR | CR4_OSXSAVE);
    let mut memory = Ram::new(CODE, &[0xc5, 0xf0, 0x58, 0xc2]);
    let result = run(
        &mut state,
        &mut memory,
        &od_isa::cpuid::CpuidProfile::DiagnosticV1,
    );
    assert!(
        matches!(result.exit, execute::RunExit::Unsupported { .. }),
        "{result:?}"
    );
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

/// VEX with CR4.OSXSAVE=0 is #UD(6), before an encoded memory source is read or
/// anything changes (public CPUID-profile path with the narrow CR4 state).
#[test]
fn vex_without_osxsave_is_ud() {
    use od_isa::execute::RunConfig;
    const CR4_BASE: u64 = 1 << 5;
    for code in [
        &[0xc5, 0xf0, 0x58, 0x00][..],             // VADDPS xmm0,xmm1,[rax]
        &[0xc4, 0xe1, 0x70, 0x55, 0x00][..],       // VANDNPS xmm0,xmm1,[rax]
        &[0xc4, 0xe1, 0x70, 0x14, 0x00][..],       // VUNPCKLPS xmm0,xmm1,[rax]
        &[0xc5, 0xf0, 0x12, 0x00][..],             // VMOVLPS xmm0,xmm1,m64
        &[0xc5, 0xf8, 0x13, 0x00][..],             // VMOVLPS m64,xmm0
        &[0xc4, 0x61, 0x7a, 0x2d, 0x00][..],       // VCVTSS2SI r8d,m32
        &[0xc4, 0xe2, 0x79, 0x18, 0x00][..],       // VBROADCASTSS xmm0,m32
        &[0xc4, 0xe2, 0x7d, 0x19, 0x00][..],       // VBROADCASTSD ymm0,m64
        &[0xc4, 0xe2, 0x7d, 0x1a, 0x00][..],       // VBROADCASTF128 ymm0,m128
        &[0xc4, 0xe2, 0x71, 0x0c, 0x00][..],       // VPERMILPS xmm0,xmm1,m128
        &[0xc4, 0xe2, 0x75, 0x0d, 0x00][..],       // VPERMILPD ymm0,ymm1,m256
        &[0xc4, 0xe3, 0x79, 0x04, 0x00, 0x1b][..], // VPERMILPS xmm0,m128,imm
        &[0xc4, 0xe3, 0x7d, 0x05, 0x00, 0x0f][..], // VPERMILPD ymm0,m256,imm
        &[0xc4, 0xe3, 0x75, 0x06, 0x00, 0x21][..], // VPERM2F128 ymm0,ymm1,m256,imm
        &[0xc4, 0xe3, 0x75, 0x18, 0x00, 0x01][..], // VINSERTF128 ymm0,ymm1,m128,imm
        &[0xc4, 0xe3, 0x7d, 0x19, 0x08, 0x01][..], // VEXTRACTF128 m128,ymm1,imm
        &[0xc4, 0xe2, 0x71, 0x2c, 0x00][..],       // VMASKMOVPS xmm0,[rax],xmm1
        &[0xc4, 0xe2, 0x75, 0x2d, 0x00][..],       // VMASKMOVPD ymm0,[rax],ymm1
        &[0xc4, 0xe2, 0x71, 0x2e, 0x00][..],       // VMASKMOVPS [rax],xmm1,xmm0
        &[0xc4, 0xe2, 0x75, 0x2f, 0x00][..],       // VMASKMOVPD [rax],ymm1,xmm0
        &[0xc4, 0xe1, 0xf9, 0xf7, 0xc1][..],       // VMASKMOVDQU xmm0,xmm1 (WIG)
        &[0xc4, 0xe2, 0x71, 0x00, 0x00][..],       // VPSHUFB xmm0,xmm1,[rax]
    ] {
        let mut state = LongModeState::default();
        state.rip = CODE;
        state.activity = Some(od_isa::CpuActivity::Running);
        state.sti_shadow = Some(od_isa::StiShadow::Clear);
        state.cr4 = Some(CR4_BASE | CR4_OSFXSR); // OSXSAVE clear
        state.sse = Some(SseState {
            xmm: [[0; 16]; 16],
            ymm_hi: [[0xff; 16]; 16],
            mxcsr: 0x1f80,
        });
        state.gpr[Register::Rax as usize] = u64::MAX;
        state.gpr[Register::R8 as usize] = 0xdead_beef_cafe_babe;
        let before = state.clone();
        let mut mem = VexAdmissionMemory::new(code);
        let result = execute::run_with_cpuid_profile(
            &mut state,
            &mut mem,
            RunConfig {
                instruction_budget: 1,
                stop_rip: None,
                context: AccessContext::default(),
            },
            &od_isa::cpuid::CpuidProfile::OdX8664V2Windows,
            || false,
        );
        assert!(
            matches!(result.exit, execute::RunExit::Fault(ref fault) if fault.vector == 6),
            "{code:02x?}: {result:?}"
        );
        assert_eq!(result.instructions_executed, 0, "{code:02x?}: {result:?}");
        assert_eq!(state, before, "{code:02x?}: #UD must preserve all state");
        assert!(
            mem.reads.is_empty(),
            "{code:02x?}: OSXSAVE #UD read operand"
        );
        assert!(
            mem.writes.is_empty(),
            "{code:02x?}: OSXSAVE #UD wrote operand"
        );
    }
}

/// A7.2a: a modelled XCR0 with SSE disabled raises #UD before memory access in
/// each selected VEX execution family. Use inaccessible [rax] operands so a
/// missing gate or incorrect ordering becomes a recorded guest read.
#[test]
fn vex_xcr0_gate_precedes_memory_access_across_step_families() {
    let forms: [&[u8]; 52] = [
        &[0xc5, 0xf0, 0x58, 0x00],       // VADDPS xmm0,xmm1,[rax] -> VexFpArith
        &[0xc5, 0xf8, 0x10, 0x00],       // VMOVUPS xmm0,[rax] -> VexMove128
        &[0xc5, 0xf0, 0x57, 0x00],       // VXORPS xmm0,xmm1,[rax] -> VexLogicPermute
        &[0xc4, 0xe1, 0x70, 0x14, 0x00], // VUNPCKLPS xmm0,xmm1,[rax] L=0
        &[0xc4, 0xe1, 0x74, 0x15, 0x00], // VUNPCKHPS ymm0,ymm1,[rax] L=1
        &[0xc5, 0xf1, 0xfe, 0x00],       // VPADDD xmm0,xmm1,[rax] -> VexSse2Int
        &[0xc4, 0xe2, 0x79, 0x18, 0x00], // VBROADCASTSS xmm0,[rax] -> VexCross
        &[0xc4, 0xe2, 0x7d, 0x18, 0x00], // VBROADCASTSS ymm0,[rax]
        &[0xc4, 0xe2, 0x7d, 0x19, 0x00], // VBROADCASTSD ymm0,[rax]
        &[0xc4, 0xe2, 0x7d, 0x1a, 0x00], // VBROADCASTF128 ymm0,[rax]
        &[0xc4, 0xe2, 0x71, 0x0c, 0x00], // VPERMILPS xmm0,xmm1,m128
        &[0xc4, 0xe2, 0x75, 0x0d, 0x00], // VPERMILPD ymm0,ymm1,m256
        &[0xc4, 0xe3, 0x79, 0x04, 0x00, 0x1b], // VPERMILPS xmm0,m128,imm
        &[0xc4, 0xe3, 0x7d, 0x05, 0x00, 0x0f], // VPERMILPD ymm0,m256,imm
        &[0xc4, 0xe3, 0x75, 0x06, 0x00, 0x21], // VPERM2F128 ymm0,ymm1,m256,imm
        &[0xc4, 0xe3, 0x75, 0x18, 0x00, 0x01], // VINSERTF128 ymm0,ymm1,m128,imm
        &[0xc4, 0xe3, 0x7d, 0x19, 0x08, 0x01], // VEXTRACTF128 m128,ymm1,imm
        &[0xc4, 0xe2, 0x71, 0x40, 0x00], // VPMULLD xmm0,xmm1,[rax] -> VexAvx2
        &[0xc4, 0xe3, 0x71, 0x22, 0x00, 0x00], // VPINSRD xmm0,xmm1,[rax],0
        &[0xc4, 0xe2, 0x71, 0x50, 0x00], // VPDPBUSD xmm0,xmm1,[rax] -> VNNI
        &[0xc4, 0x61, 0x7a, 0x2d, 0x00], // VCVTSS2SI r8d,m32 -> VexCvtToInt
        &[0xc4, 0xe3, 0x79, 0x08, 0x00, 0x03], // VROUNDPS xmm0,[rax],imm8
        &[0xc4, 0xe3, 0x71, 0x0a, 0x00, 0x03], // VROUNDSS xmm0,xmm1,[rax],imm8
        &[0xc4, 0xe1, 0x70, 0xc2, 0x18, 0x00], // VCMPPS xmm3,xmm1,[rax],EQ
        &[0xc4, 0xe1, 0x75, 0xc2, 0x18, 0x00], // VCMPPD ymm3,ymm1,[rax],EQ
        &[0xc4, 0xe2, 0x71, 0x2c, 0x00], // VMASKMOVPS xmm0,[rax],xmm1
        &[0xc4, 0xe2, 0x75, 0x2d, 0x00], // VMASKMOVPD ymm0,[rax],ymm1
        &[0xc4, 0xe2, 0x71, 0x2e, 0x00], // VMASKMOVPS [rax],xmm1,xmm0
        &[0xc4, 0xe2, 0x75, 0x2f, 0x00], // VMASKMOVPD [rax],ymm1,xmm0
        &[0xc4, 0xe1, 0xf9, 0xf7, 0xc1], // VMASKMOVDQU xmm0,xmm1 (WIG)
        &[0xc4, 0xe2, 0x79, 0x20, 0x00], // VPMOVSXBW xmm0,m64
        &[0xc4, 0xe2, 0x79, 0x30, 0x00], // VPMOVZXBW xmm0,m64
        &[0xc4, 0xe2, 0x79, 0x23, 0x00], // VPMOVSXWD xmm0,m64
        &[0xc4, 0xe2, 0x79, 0x33, 0x00], // VPMOVZXWD xmm0,m64
        &[0xc4, 0xe2, 0x79, 0x24, 0x00], // VPMOVSXWQ xmm0,m32
        &[0xc4, 0xe2, 0x79, 0x34, 0x00], // VPMOVZXWQ xmm0,m32
        &[0xc4, 0xe2, 0x79, 0x22, 0x00], // VPMOVSXBQ xmm0,m16
        &[0xc4, 0xe2, 0x79, 0x32, 0x00], // VPMOVZXBQ xmm0,m16
        &[0xc4, 0xe2, 0x79, 0x31, 0x00], // VPMOVZXBD xmm0,m32
        &[0xc4, 0xe2, 0x79, 0x35, 0x00], // VPMOVZXDQ xmm0,m64
        &[0xc4, 0xe2, 0x71, 0x29, 0x00], // VPCMPEQQ xmm0,xmm1,m128
        &[0xc4, 0xe2, 0x71, 0x37, 0x00], // VPCMPGTQ xmm0,xmm1,m128
        &[0xc4, 0xe2, 0x71, 0x2b, 0x00], // VPACKUSDW xmm0,xmm1,m128
        &[0xc4, 0xe3, 0x71, 0x0e, 0x00, 0xff], // VPBLENDW xmm0,xmm1,m128,imm8
        &[0xc4, 0xe2, 0x79, 0x41, 0x00], // VPHMINPOSUW xmm0,m128
        &[0xc4, 0xe3, 0x71, 0x4c, 0x00, 0x80], // VPBLENDVB xmm0,xmm1,m128,xmm8
        &[0xc4, 0xe3, 0x71, 0x42, 0x00, 0xff], // VMPSADBW xmm0,xmm1,m128,imm8
        &[0xc4, 0xe3, 0x71, 0x41, 0x00, 0x33], // VDPPD xmm0,xmm1,m128,imm8
        &[0xc4, 0xe3, 0x79, 0x63, 0x00, 0x00], // VPCMPISTRI xmm0,m128,imm8
        &[0xc4, 0xe3, 0x79, 0x62, 0x00, 0x00], // VPCMPISTRM xmm0,m128,imm8
        &[0xc4, 0xe3, 0x79, 0x61, 0x00, 0x00], // VPCMPESTRI xmm0,m128,imm8, W=0
        &[0xc4, 0xe3, 0xf9, 0x60, 0x00, 0x00], // VPCMPESTRM xmm0,m128,imm8, W=1
    ];

    for code in forms {
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b001); // XCR0.SSE and XCR0.YMM are both disabled.
        state.gpr[Register::Rax as usize] = u64::MAX;
        state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(code);

        let outcome = execute::step(&mut state, &mut memory, AccessContext::default())
            .expect("gate rejects before an operand access");
        assert!(
            matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6),
            "{code:02x?}: {outcome:?}"
        );
        assert_eq!(state, before, "{code:02x?}: #UD must not commit state");
        assert!(memory.reads.is_empty(), "{code:02x?}: {:#x?}", memory.reads);
        assert!(
            memory.writes.is_empty(),
            "{code:02x?}: {:#x?}",
            memory.writes
        );
    }
}

/// A7.2a: a known invalid VEX prefix/operand encoding is architectural #UD,
/// not an implementation Unsupported exit, and must be rejected before a
/// memory source is touched or any guest state is committed.
#[test]
fn vex_reserved_vvvv_memory_form_is_ud_before_operand_access() {
    // VPERMPD and VPSHUFD memory forms with VEX.vvvv != 1111b.
    for code in [
        &[0xc4, 0xe3, 0xf5, 0x01, 0x00, 0x93][..],
        &[0xc5, 0x71, 0x70, 0x00, 0x93][..],
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b111);
        state.gpr[Register::Rax as usize] = u64::MAX;
        state.sse.as_mut().unwrap().xmm[0] = [0x12; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0x34; 16];
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(code);

        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6),
            "{code:02x?}: {outcome:?}"
        );
        assert_eq!(state, before, "{code:02x?}");
        assert!(memory.reads.is_empty(), "{code:02x?}: operand read");
        assert!(memory.writes.is_empty(), "{code:02x?}: operand write");
    }
}

#[test]
fn a7_2b_vcvtss2sd_cvtsd2ss_decode_scalar_l_and_wig_contract() {
    use od_isa::long_decode::{SseFpMiscKind as Kind, SseFpShape as Shape};

    let cases: [(&[u8], Kind, Shape); 4] = [
        (&[0xc5, 0xf2, 0x5a, 0xc2], Kind::Cvtss2sd, Shape::Scalar32),
        (
            &[0xc4, 0xe1, 0xf2, 0x5a, 0xc2],
            Kind::Cvtss2sd,
            Shape::Scalar32,
        ), // W=1
        (&[0xc5, 0xf3, 0x5a, 0xc2], Kind::Cvtsd2ss, Shape::Scalar64),
        (
            &[0xc4, 0xe1, 0xf3, 0x5a, 0xc2],
            Kind::Cvtsd2ss,
            Shape::Scalar64,
        ), // W=1
    ];
    for (code, kind, shape) in cases {
        let decoded =
            long_decode::decode(&mut Ram::new(CODE, code), CODE, AccessContext::default())
                .unwrap_or_else(|error| panic!("{code:02x?}: {error:?}"));
        assert!(
            matches!(
                decoded.operation,
                Operation::VexFpMisc {
                    kind: actual_kind,
                    shape: actual_shape,
                    bits: 128,
                    destination: 0,
                    src1: 1,
                    source: Sse3Source::Register(2),
                    ..
                } if actual_kind == kind && actual_shape == shape
            ),
            "{code:02x?}: {:?}",
            decoded.operation
        );
    }

    // Intel marks scalar VEX.L as ignored, but specifically warns that L=1
    // can behave unpredictably across processors. Keep the decoder fail-closed.
    for code in [
        [0xc5, 0xf6, 0x5a, 0xc2], // VCVTSS2SD, L=1
        [0xc5, 0xf7, 0x5a, 0xc2], // VCVTSD2SS, L=1
    ] {
        assert!(
            matches!(
                long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default()),
                Err(long_decode::DecodeError::Unsupported { .. })
            ),
            "{code:02x?} must remain outside the scalar profile"
        );
    }
}

#[test]
fn a7_2b_vcvtss2sd_vcvtsd2ss_merge_rounding_zero_and_nan_semantics() {
    let cvtss2sd = [0xc5, 0xf2, 0x5a, 0xc2]; // xmm0,xmm1,xmm2/m32
    let mut widening = state_with(CR4_OSXSAVE);
    widening.sse.as_mut().unwrap().xmm[1][8..]
        .copy_from_slice(&0x1122_3344_5566_7788u64.to_le_bytes());
    widening.sse.as_mut().unwrap().xmm[2] = f32x4(1.25, 17.0, 18.0, 19.0);
    widening.sse.as_mut().unwrap().xmm[0] = [0xa5; 16];
    widening.sse.as_mut().unwrap().ymm_hi[0] = [0x5a; 16];
    let mut memory = Ram::new(CODE, &cvtss2sd);
    let outcome = execute::step(&mut widening, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(
        get_f64(&widening.sse.as_ref().unwrap().xmm[0], 0).to_bits(),
        1.25f64.to_bits()
    );
    assert_eq!(
        &widening.sse.as_ref().unwrap().xmm[0][8..],
        &0x1122_3344_5566_7788u64.to_le_bytes()
    );
    assert_eq!(widening.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);

    for (bits, daz, expected_flags, expected_result) in [
        (
            1u32,
            false,
            1u32 << 1,
            f64::from(f32::from_bits(1)).to_bits(),
        ),
        (0x8000_0001u32, true, 0, 1u64 << 63),
        (0x7fc0_1234u32, false, 0, 0),
        (0x7f80_0001u32, false, 1, 0),
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        state.sse.as_mut().unwrap().xmm[1][8..]
            .copy_from_slice(&0x8877_6655_4433_2211u64.to_le_bytes());
        state.sse.as_mut().unwrap().xmm[2] = f32x4(f32::from_bits(bits), 2.0, 3.0, 4.0);
        if daz {
            state.sse.as_mut().unwrap().mxcsr |= 1 << 6;
        }
        let mut memory = Ram::new(CODE, &cvtss2sd);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Advanced),
            "{bits:08x}: {outcome:?}"
        );
        assert_eq!(
            state.sse.as_ref().unwrap().mxcsr & 0x3f,
            expected_flags,
            "{bits:08x}"
        );
        if expected_result != 0 {
            assert_eq!(
                get_f64(&state.sse.as_ref().unwrap().xmm[0], 0).to_bits(),
                expected_result
            );
        } else if bits & 0x7f80_0000 == 0x7f80_0000 {
            let result = get_f64(&state.sse.as_ref().unwrap().xmm[0], 0);
            assert!(result.is_nan());
            assert_ne!(result.to_bits() & (1 << 51), 0, "QNaN/SNaN result is quiet");
        }
        assert_eq!(
            &state.sse.as_ref().unwrap().xmm[0][8..],
            &0x8877_6655_4433_2211u64.to_le_bytes()
        );
    }

    let cvtsd2ss = [0xc5, 0xf3, 0x5a, 0xc2]; // xmm0,xmm1,xmm2/m64
    let tie = 1.0 + 2f64.powi(-24);
    let cases = [
        (0, tie, 0x3f80_0000),
        (1, tie, 0x3f80_0000),
        (2, tie, 0x3f80_0001),
        (3, tie, 0x3f80_0000),
        (0, -tie, 0xbf80_0000),
        (1, -tie, 0xbf80_0001),
        (2, -tie, 0xbf80_0000),
        (3, -tie, 0xbf80_0000),
    ];
    for (rc, input, expected_bits) in cases {
        let mut state = state_with(CR4_OSXSAVE);
        state.sse.as_mut().unwrap().xmm[1] = [0; 16];
        state.sse.as_mut().unwrap().xmm[1][4..].copy_from_slice(&[
            0x21, 0x32, 0x43, 0x54, 0x65, 0x76, 0x87, 0x98, 0xa9, 0xba, 0xcb, 0xdc,
        ]);
        state.sse.as_mut().unwrap().xmm[2] = f64x2(input, 99.0);
        state.sse.as_mut().unwrap().xmm[0] = [0xa5; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0x5a; 16];
        state.sse.as_mut().unwrap().mxcsr = 0x1f80 | (rc << 13);
        let mut memory = Ram::new(CODE, &cvtsd2ss);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Advanced),
            "RC={rc}: {outcome:?}"
        );
        let sse = state.sse.as_ref().unwrap();
        assert_eq!(
            u32::from_le_bytes(sse.xmm[0][..4].try_into().unwrap()),
            expected_bits,
            "RC={rc} input={input}"
        );
        assert_eq!(&sse.xmm[0][4..], &sse.xmm[1][4..], "merge source");
        assert_eq!(sse.ymm_hi[0], [0; 16]);
        assert_ne!(sse.mxcsr & (1 << 5), 0, "inexact tie sets PE");
    }

    for (input_bits, expected_bits) in [(0u64, 0u32), (1u64 << 63, 1u32 << 31)] {
        let mut state = state_with(CR4_OSXSAVE);
        state.sse.as_mut().unwrap().xmm[1] = [0x61; 16];
        state.sse.as_mut().unwrap().xmm[2][..8].copy_from_slice(&input_bits.to_le_bytes());
        let mut memory = Ram::new(CODE, &cvtsd2ss);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
        assert_eq!(
            u32::from_le_bytes(state.sse.as_ref().unwrap().xmm[0][..4].try_into().unwrap()),
            expected_bits,
            "signed zero must retain its sign"
        );
    }

    for (bits, invalid) in [
        (0x7ff8_0000_0000_1234u64, false), // QNaN
        (0x7ff0_0000_0000_0001u64, true),  // SNaN
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        state.sse.as_mut().unwrap().xmm[1] = [0x44; 16];
        state.sse.as_mut().unwrap().xmm[2][..8].copy_from_slice(&bits.to_le_bytes());
        let mut memory = Ram::new(CODE, &cvtsd2ss);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
        let result = f32::from_bits(u32::from_le_bytes(
            state.sse.as_ref().unwrap().xmm[0][..4].try_into().unwrap(),
        ));
        assert!(result.is_nan());
        assert_ne!(result.to_bits() & (1 << 22), 0, "NaN result is quiet");
        assert_eq!(state.sse.as_ref().unwrap().mxcsr & 1 != 0, invalid);
    }
}

#[test]
fn a7_2b_vcvt_scalar_memory_width_faults_and_masked_exceptions() {
    const PAGE_BOUNDARY: u64 = 0x30000;
    const MXCSR_DE: u32 = 1 << 1;
    const MXCSR_IE: u32 = 1;
    const MXCSR_OE: u32 = 1 << 3;
    const MXCSR_UE: u32 = 1 << 4;
    const MXCSR_PE: u32 = 1 << 5;
    let forms: [(&[u8], usize); 2] = [
        (&[0xc5, 0xf2, 0x5a, 0x00], 4), // VCVTSS2SD xmm0,xmm1,m32
        (&[0xc5, 0xf3, 0x5a, 0x00], 8), // VCVTSD2SS xmm0,xmm1,m64
    ];
    for (code, width) in forms {
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = DATA + 1;
        state.sse.as_mut().unwrap().xmm[1] = [0x31; 16];
        let mut memory = FpReadTraceMemory::new(code, None);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Advanced),
            "{code:02x?}: {outcome:?}"
        );
        assert_eq!(memory.reads, vec![(DATA + 1, width)], "{code:02x?}");

        let start = PAGE_BOUNDARY - (width as u64 / 2);
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = start;
        state.sse.as_mut().unwrap().xmm[0] = [0xa5; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0x5a; 16];
        state.sse.as_mut().unwrap().mxcsr |= MXCSR_IE;
        let before = state.clone();
        let mut memory = FpReadTraceMemory::new(code, Some(PAGE_BOUNDARY));
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 14 && fault.error_code == Some(0) && fault.linear_address == Some(PAGE_BOUNDARY)),
            "{code:02x?}: {outcome:?}"
        );
        assert_eq!(memory.reads, vec![(start, width)]);
        assert_eq!(state, before, "fault must precede destination/MXCSR commit");
    }

    // Masked conversion exceptions produce the expected result classes and sticky flags.
    let cvtsd2ss = [0xc5, 0xf3, 0x5a, 0xc2];
    let cases = [
        (f64::from_bits(0x7ff0_0000_0000_0001), MXCSR_IE),
        (f64::MAX, MXCSR_OE | MXCSR_PE),
        (2f64.powi(-150), MXCSR_UE | MXCSR_PE),
        (f64::from_bits(1), MXCSR_DE | MXCSR_UE | MXCSR_PE),
        (1.0 + 2f64.powi(-24), MXCSR_PE),
    ];
    for (value, expected_flags) in cases {
        let mut state = state_with(CR4_OSXSAVE);
        state.sse.as_mut().unwrap().xmm[2] = f64x2(value, 0.0);
        let mut memory = Ram::new(CODE, &cvtsd2ss);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Advanced),
            "{value:?}: {outcome:?}"
        );
        assert_eq!(
            state.sse.as_ref().unwrap().mxcsr & 0x3f,
            expected_flags,
            "{value:?}"
        );
        let converted = f32::from_bits(u32::from_le_bytes(
            state.sse.as_ref().unwrap().xmm[0][..4].try_into().unwrap(),
        ));
        match value.to_bits() {
            bits if bits == f64::from_bits(0x7ff0_0000_0000_0001).to_bits() => {
                assert!(converted.is_nan());
                assert_ne!(converted.to_bits() & (1 << 22), 0, "SNaN result is quiet");
            }
            bits if bits == f64::MAX.to_bits() => assert_eq!(converted, f32::INFINITY),
            bits if bits == 2f64.powi(-150).to_bits() || bits == f64::from_bits(1).to_bits() => {
                assert_eq!(converted.to_bits(), 0, "tiny positive value rounds to +0");
            }
            bits if bits == (1.0 + 2f64.powi(-24)).to_bits() => {
                assert_eq!(converted.to_bits(), 1.0f32.to_bits(), "nearest-even tie");
            }
            _ => unreachable!("all masked conversion cases have an expected result"),
        }
    }
}

#[test]
fn a7_2b_vcvt_scalar_unmasked_exceptions_fault_before_commit() {
    const CR4_BASE: u64 = 1 << 5;
    const CR4_OSXMMEXCPT: u64 = 1 << 10;
    const CR4_OSXSAVE: u64 = 1 << 18;
    const MXCSR_IE: u32 = 1;
    const MXCSR_DE: u32 = 1 << 1;
    const MXCSR_OE: u32 = 1 << 3;
    const MXCSR_UE: u32 = 1 << 4;
    const MXCSR_PE: u32 = 1 << 5;
    let code = [0xc5, 0xf3, 0x5a, 0xc2];
    let tie = 1.0 + 2f64.powi(-24);
    let cases = [
        (f64::from_bits(0x7ff0_0000_0000_0001), 7, MXCSR_IE),
        (f64::from_bits(1), 8, MXCSR_DE),
        (f64::MAX, 10, MXCSR_OE | MXCSR_PE),
        (2f64.powi(-150), 11, MXCSR_UE),
        (tie, 12, MXCSR_PE),
    ];
    for (value, unmask_bit, expected_flags) in cases {
        let mut state = state_with(CR4_OSXSAVE);
        state.activity = Some(od_isa::CpuActivity::Running);
        state.sti_shadow = Some(od_isa::StiShadow::Clear);
        state.cr4 = Some(CR4_BASE | CR4_OSFXSR | CR4_OSXSAVE | CR4_OSXMMEXCPT);
        state.xcr0 = Some(0b111);
        state.sse.as_mut().unwrap().xmm[0] = [0xa5; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0x5a; 16];
        state.sse.as_mut().unwrap().xmm[1] = [0x37; 16];
        state.sse.as_mut().unwrap().xmm[2] = f64x2(value, 0.0);
        state.sse.as_mut().unwrap().mxcsr = 0x1f80 & !(1 << unmask_bit);
        let before = state.clone();
        let mut memory = Ram::new(CODE, &code);
        let result = execute::run_with_cpuid_profile(
            &mut state,
            &mut memory,
            execute::RunConfig {
                instruction_budget: 1,
                stop_rip: None,
                context: AccessContext::default(),
            },
            &od_isa::cpuid::CpuidProfile::OdX8664V2Windows,
            || false,
        );
        assert!(
            matches!(result.exit, execute::RunExit::Fault(ref fault) if fault.vector == 19),
            "{value:?}: {result:?}"
        );
        assert_eq!(result.instructions_executed, 0);
        assert_eq!(state.rip, before.rip);
        assert_eq!(
            state.sse.as_ref().unwrap().xmm[0],
            before.sse.as_ref().unwrap().xmm[0]
        );
        assert_eq!(
            state.sse.as_ref().unwrap().ymm_hi[0],
            before.sse.as_ref().unwrap().ymm_hi[0]
        );
        assert_eq!(
            state.sse.as_ref().unwrap().mxcsr & 0x3f,
            expected_flags,
            "{value:?}"
        );
    }

    // The widening scalar has only the pre-computation IE/DE exceptions.
    let widening_code = [0xc5, 0xf2, 0x5a, 0xc2];
    for (source_bits, unmask_bit, expected_flag) in
        [(0x7f80_0001u32, 7, MXCSR_IE), (1u32, 8, MXCSR_DE)]
    {
        let mut state = state_with(CR4_OSXSAVE);
        state.activity = Some(od_isa::CpuActivity::Running);
        state.sti_shadow = Some(od_isa::StiShadow::Clear);
        state.cr4 = Some(CR4_BASE | CR4_OSFXSR | CR4_OSXSAVE | CR4_OSXMMEXCPT);
        state.xcr0 = Some(0b111);
        state.sse.as_mut().unwrap().xmm[0] = [0xa5; 16];
        state.sse.as_mut().unwrap().xmm[1][8..]
            .copy_from_slice(&0x4433_2211_8877_6655u64.to_le_bytes());
        state.sse.as_mut().unwrap().xmm[2] = f32x4(f32::from_bits(source_bits), 2.0, 3.0, 4.0);
        state.sse.as_mut().unwrap().mxcsr = 0x1f80 & !(1 << unmask_bit);
        let before = state.clone();
        let mut memory = Ram::new(CODE, &widening_code);
        let result = execute::run_with_cpuid_profile(
            &mut state,
            &mut memory,
            execute::RunConfig {
                instruction_budget: 1,
                stop_rip: None,
                context: AccessContext::default(),
            },
            &od_isa::cpuid::CpuidProfile::OdX8664V2Windows,
            || false,
        );
        assert!(
            matches!(result.exit, execute::RunExit::Fault(ref fault) if fault.vector == 19),
            "{source_bits:08x}: {result:?}"
        );
        assert_eq!(state.rip, before.rip);
        assert_eq!(
            state.sse.as_ref().unwrap().xmm[0],
            before.sse.as_ref().unwrap().xmm[0]
        );
        assert_eq!(
            state.sse.as_ref().unwrap().ymm_hi[0],
            before.sse.as_ref().unwrap().ymm_hi[0]
        );
        assert_eq!(state.sse.as_ref().unwrap().mxcsr & 0x3f, expected_flag);
    }
}

#[test]
fn a7_2b_vcvtsi2ss_vcvtsi2sd_decode_w_l_and_operand_contract() {
    let forms: [(&[u8], bool, bool, usize); 4] = [
        (&[0xc4, 0xe1, 0x72, 0x2a, 0xc2], false, false, 4), // SS r32
        (&[0xc4, 0xe1, 0xf2, 0x2a, 0xc2], false, true, 8),  // SS r64
        (&[0xc4, 0xe1, 0x73, 0x2a, 0xc2], true, false, 4),  // SD r32
        (&[0xc4, 0xe1, 0xf3, 0x2a, 0xc2], true, true, 8),   // SD r64
    ];
    for (code, double, wide, _) in forms {
        let decoded =
            long_decode::decode(&mut Ram::new(CODE, code), CODE, AccessContext::default())
                .unwrap_or_else(|error| panic!("{code:02x?}: {error:?}"));
        assert!(
            matches!(
                decoded.operation,
                Operation::VexCvtFromInt {
                    double: actual_double,
                    wide: actual_wide,
                    bits: 128,
                    destination: 0,
                    src1: 1,
                    source: Sse3Source::Register(2),
                } if actual_double == double && actual_wide == wide
            ),
            "{code:02x?}: {:?}",
            decoded.operation
        );
    }

    // L=1 is outside the scalar VEX profile; reject before interpreting it as
    // either the 32- or 64-bit source form.
    for code in [
        [0xc4, 0xe1, 0x76, 0x2a, 0xc2],
        [0xc4, 0xe1, 0xf6, 0x2a, 0xc2],
        [0xc4, 0xe1, 0x77, 0x2a, 0xc2],
        [0xc4, 0xe1, 0xf7, 0x2a, 0xc2],
    ] {
        assert!(
            matches!(
                long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default()),
                Err(long_decode::DecodeError::Unsupported { .. })
            ),
            "{code:02x?} must reject scalar L=1"
        );
    }
}

#[test]
fn a7_2b_vcvtsi2ss_vcvtsi2sd_round_merge_and_alias_contract() {
    // VCVTSI2SS xmm0,xmm1,edx/rdx and VCVTSI2SD xmm0,xmm1,edx/rdx.
    let forms: [(&[u8], bool, bool, u64, [u64; 4], bool); 4] = [
        (
            &[0xc4, 0xe1, 0x72, 0x2a, 0xc2],
            false,
            false,
            (1 << 24) + 1,
            [0x4b80_0000, 0x4b80_0000, 0x4b80_0001, 0x4b80_0000],
            true,
        ),
        (
            &[0xc4, 0xe1, 0xf2, 0x2a, 0xc2],
            false,
            true,
            (1 << 24) + 1,
            [0x4b80_0000, 0x4b80_0000, 0x4b80_0001, 0x4b80_0000],
            true,
        ),
        (
            &[0xc4, 0xe1, 0x73, 0x2a, 0xc2],
            true,
            false,
            (1 << 24) + 1,
            [
                0x4170_0000_1000_0000,
                0x4170_0000_1000_0000,
                0x4170_0000_1000_0000,
                0x4170_0000_1000_0000,
            ],
            false,
        ),
        (
            &[0xc4, 0xe1, 0xf3, 0x2a, 0xc2],
            true,
            true,
            (1 << 53) + 1,
            [
                0x4340_0000_0000_0000,
                0x4340_0000_0000_0000,
                0x4340_0000_0000_0001,
                0x4340_0000_0000_0000,
            ],
            true,
        ),
    ];
    for (code, double, _wide, source, expected_by_rc, inexact) in forms {
        for rc in 0..4u32 {
            let mut state = state_with(CR4_OSXSAVE);
            state.gpr[Register::Rdx as usize] = source;
            state.sse.as_mut().unwrap().xmm[1] = [0x6d; 16];
            state.sse.as_mut().unwrap().xmm[0] = [0xa5; 16];
            state.sse.as_mut().unwrap().ymm_hi[0] = [0x5a; 16];
            state.sse.as_mut().unwrap().mxcsr = 0x1f80 | (rc << 13);
            let mut memory = Ram::new(CODE, code);
            let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
            assert!(
                matches!(outcome, StepOutcome::Advanced),
                "{code:02x?}: {outcome:?}"
            );
            let sse = state.sse.as_ref().unwrap();
            if double {
                assert_eq!(
                    u64::from_le_bytes(sse.xmm[0][..8].try_into().unwrap()),
                    expected_by_rc[rc as usize],
                    "{code:02x?}, RC={rc}"
                );
                assert_eq!(&sse.xmm[0][8..], &[0x6d; 8]);
            } else {
                assert_eq!(
                    u32::from_le_bytes(sse.xmm[0][..4].try_into().unwrap()),
                    expected_by_rc[rc as usize] as u32
                );
                assert_eq!(&sse.xmm[0][4..], &[0x6d; 12]);
            }
            assert_eq!(sse.ymm_hi[0], [0; 16]);
            assert_eq!(sse.mxcsr & (1 << 5) != 0, inexact, "{code:02x?}, RC={rc}");
        }

        // Destination may alias the merge source; use a half-way input and
        // preserve every unaffected XMM bit from the pre-instruction value.
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rdx as usize] = source;
        state.sse.as_mut().unwrap().xmm[0] = [0x39; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0x77; 16];
        let before = state.sse.as_ref().unwrap().xmm[0];
        let mut alias_code = code.to_vec();
        // VEX.vvvv is src1; changing its inverted field to the encoded value
        // for XMM0 makes destination and merge source alias.
        alias_code[2] = (alias_code[2] & !0x78) | 0x78;
        let mut memory = Ram::new(CODE, &alias_code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Advanced),
            "{alias_code:02x?}: {outcome:?}"
        );
        let sse = state.sse.as_ref().unwrap();
        let n = if double { 8 } else { 4 };
        assert_eq!(&sse.xmm[0][n..], &before[n..]);
        assert_eq!(sse.ymm_hi[0], [0; 16]);
    }
}

#[test]
fn a7_2b_vcvtsi2ss_vcvtsi2sd_signed_edges_and_unmasked_precision() {
    let cases: [(&[u8], u64, bool, u64, bool); 6] = [
        (
            &[0xc4, 0xe1, 0x72, 0x2a, 0xc2],
            i32::MIN as u32 as u64,
            false,
            (i32::MIN as f32).to_bits() as u64,
            false,
        ),
        (
            &[0xc4, 0xe1, 0x72, 0x2a, 0xc2],
            i32::MAX as u64,
            false,
            (i32::MAX as f32).to_bits() as u64,
            true,
        ),
        (
            &[0xc4, 0xe1, 0xf2, 0x2a, 0xc2],
            i64::MIN as u64,
            false,
            (i64::MIN as f32).to_bits() as u64,
            false,
        ),
        (
            &[0xc4, 0xe1, 0x73, 0x2a, 0xc2],
            0xdead_beef_ffff_ffff,
            true,
            (-1.0f64).to_bits(),
            false,
        ),
        (
            &[0xc4, 0xe1, 0xf3, 0x2a, 0xc2],
            i64::MIN as u64,
            true,
            (i64::MIN as f64).to_bits(),
            false,
        ),
        (
            &[0xc4, 0xe1, 0xf3, 0x2a, 0xc2],
            i64::MAX as u64,
            true,
            (i64::MAX as f64).to_bits(),
            true,
        ),
    ];
    for (code, input, double, expected, inexact) in cases {
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rdx as usize] = input;
        state.sse.as_mut().unwrap().xmm[1] = [0x57; 16];
        let mut memory = Ram::new(CODE, code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Advanced),
            "{code:02x?}: {outcome:?}"
        );
        let sse = state.sse.as_ref().unwrap();
        let actual = if double {
            u64::from_le_bytes(sse.xmm[0][..8].try_into().unwrap())
        } else {
            u64::from(u32::from_le_bytes(sse.xmm[0][..4].try_into().unwrap()))
        };
        assert_eq!(actual, expected, "{code:02x?}, input={input:#x}");
        assert_eq!(sse.mxcsr & (1 << 5) != 0, inexact);
    }

    // The positive precision tie rounds differently only for RC=up; its
    // negative counterpart differs only for RC=down.
    let directed: [(&[u8], u64, bool, [u64; 4]); 2] = [
        (
            &[0xc4, 0xe1, 0x72, 0x2a, 0xc2],
            (-(1 << 24) - 1i64) as u64,
            false,
            [0xcb80_0000, 0xcb80_0001, 0xcb80_0000, 0xcb80_0000],
        ),
        (
            &[0xc4, 0xe1, 0xf3, 0x2a, 0xc2],
            (-(1i64 << 53) - 1) as u64,
            true,
            [
                0xc340_0000_0000_0000,
                0xc340_0000_0000_0001,
                0xc340_0000_0000_0000,
                0xc340_0000_0000_0000,
            ],
        ),
    ];
    for (code, input, double, expected) in directed {
        for rc in 0..4u32 {
            let mut state = state_with(CR4_OSXSAVE);
            state.gpr[Register::Rdx as usize] = input;
            state.sse.as_mut().unwrap().xmm[1] = [0x46; 16];
            state.sse.as_mut().unwrap().mxcsr = 0x1f80 | (rc << 13);
            let mut memory = Ram::new(CODE, code);
            let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
            assert!(
                matches!(outcome, StepOutcome::Advanced),
                "{code:02x?}: {outcome:?}"
            );
            let bytes = if double { 8 } else { 4 };
            let raw = u64::from_le_bytes({
                let mut raw = [0u8; 8];
                raw[..bytes].copy_from_slice(&state.sse.as_ref().unwrap().xmm[0][..bytes]);
                raw
            });
            let expected_raw = if double {
                expected[rc as usize]
            } else {
                expected[rc as usize]
            };
            assert_eq!(raw, expected_raw, "{code:02x?}, RC={rc}");
            assert_ne!(state.sse.as_ref().unwrap().mxcsr & (1 << 5), 0);
        }
    }

    // An unmasked precision exception updates sticky PE and raises #XM before
    // committing the scalar destination or RIP.
    let code = [0xc4, 0xe1, 0xf3, 0x2a, 0xc2]; // VCVTSI2SD xmm0,xmm1,rdx
    let mut state = state_with(CR4_OSXSAVE);
    state.activity = Some(od_isa::CpuActivity::Running);
    state.sti_shadow = Some(od_isa::StiShadow::Clear);
    state.cr4 = Some((1 << 5) | CR4_OSFXSR | CR4_OSXSAVE | (1 << 10));
    state.xcr0 = Some(0b111);
    state.gpr[Register::Rdx as usize] = ((1i64 << 53) + 1) as u64;
    state.sse.as_mut().unwrap().xmm[0] = [0xa5; 16];
    state.sse.as_mut().unwrap().xmm[1] = [0x39; 16];
    state.sse.as_mut().unwrap().ymm_hi[0] = [0x5a; 16];
    state.sse.as_mut().unwrap().mxcsr = 0x1f80 & !(1 << 12); // unmask PE
    let before = state.clone();
    let mut memory = Ram::new(CODE, &code);
    let result = execute::run_with_cpuid_profile(
        &mut state,
        &mut memory,
        execute::RunConfig {
            instruction_budget: 1,
            stop_rip: None,
            context: AccessContext::default(),
        },
        &od_isa::cpuid::CpuidProfile::OdX8664V2Windows,
        || false,
    );
    assert!(matches!(result.exit, execute::RunExit::Fault(ref fault) if fault.vector == 19));
    assert_eq!(result.instructions_executed, 0);
    assert_eq!(state.rip, before.rip);
    assert_eq!(
        state.sse.as_ref().unwrap().xmm[0],
        before.sse.as_ref().unwrap().xmm[0]
    );
    assert_eq!(
        state.sse.as_ref().unwrap().ymm_hi[0],
        before.sse.as_ref().unwrap().ymm_hi[0]
    );
    assert_eq!(state.sse.as_ref().unwrap().mxcsr & 0x3f, 1 << 5);
}

#[test]
fn a7_2b_vcvtsi2ss_vcvtsi2sd_memory_width_fault_and_state_order() {
    const PAGE_BOUNDARY: u64 = 0x30000;
    let forms: [(&[u8], usize); 4] = [
        (&[0xc4, 0xe1, 0x72, 0x2a, 0x00], 4),
        (&[0xc4, 0xe1, 0xf2, 0x2a, 0x00], 8),
        (&[0xc4, 0xe1, 0x73, 0x2a, 0x00], 4),
        (&[0xc4, 0xe1, 0xf3, 0x2a, 0x00], 8),
    ];
    for (code, width) in forms {
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = DATA + 1;
        state.sse.as_mut().unwrap().xmm[1] = [0x28; 16];
        let mut memory = FpReadTraceMemory::new(code, None);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Advanced),
            "{code:02x?}: {outcome:?}"
        );
        assert_eq!(memory.reads, vec![(DATA + 1, width)], "{code:02x?}");

        let start = PAGE_BOUNDARY - width as u64 / 2;
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = start;
        state.sse.as_mut().unwrap().xmm[0] = [0xa5; 16];
        state.sse.as_mut().unwrap().xmm[1] = [0x28; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0x5a; 16];
        state.sse.as_mut().unwrap().mxcsr |= 1 << 2;
        let before = state.clone();
        let mut memory = FpReadTraceMemory::new(code, Some(PAGE_BOUNDARY));
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 14 && fault.error_code == Some(0) && fault.linear_address == Some(PAGE_BOUNDARY)),
            "{code:02x?}: {outcome:?}"
        );
        assert_eq!(memory.reads, vec![(start, width)]);
        assert_eq!(state, before, "fault must precede destination/MXCSR commit");
    }

    let memory_code = [0xc4, 0xe1, 0xf2, 0x2a, 0x00];
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rax as usize] = DATA;
    state.xcr0 = Some(0b011); // SSE present, YMM state absent
    let mut memory = FpReadTraceMemory::new(&memory_code, None);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(
        matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6),
        "missing XCR0.YMM state: {outcome:?}"
    );
    assert!(memory.reads.is_empty(), "XCR0 #UD precedes operand reads");

    // L=1 has unpredictable cross-generation behavior in the SDM. The local
    // decoder therefore rejects it as unsupported without fabricating #UD or
    // touching the memory source.
    let l1_code = [0xc4, 0xe1, 0xf6, 0x2a, 0x00];
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rax as usize] = DATA;
    let before = state.clone();
    let mut memory = FpReadTraceMemory::new(&l1_code, None);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Unsupported { opcode: 0x2a }));
    assert!(
        memory.reads.is_empty(),
        "unsupported L=1 does not read memory"
    );
    assert_eq!(state, before);
}

#[test]
fn a7_2b_vcvt_scalar_float_to_gpr_decode_w_l_and_reserved_vvvv() {
    let cases: [(&[u8], bool, bool, bool); 8] = [
        (&[0xc4, 0x61, 0x7a, 0x2d, 0xc2], false, false, false), // VCVTSS2SI r32
        (&[0xc4, 0x61, 0xfa, 0x2d, 0xc2], false, true, false),  // VCVTSS2SI r64
        (&[0xc4, 0x61, 0x7b, 0x2d, 0xc2], true, false, false),  // VCVTSD2SI r32
        (&[0xc4, 0x61, 0xfb, 0x2d, 0xc2], true, true, false),   // VCVTSD2SI r64
        (&[0xc4, 0x61, 0x7a, 0x2c, 0xc2], false, false, true),  // VCVTTSS2SI r32
        (&[0xc4, 0x61, 0xfa, 0x2c, 0xc2], false, true, true),   // VCVTTSS2SI r64
        (&[0xc4, 0x61, 0x7b, 0x2c, 0xc2], true, false, true),   // VCVTTSD2SI r32
        (&[0xc4, 0x61, 0xfb, 0x2c, 0xc2], true, true, true),    // VCVTTSD2SI r64
    ];
    for (code, double, wide, truncate) in cases {
        let decoded =
            long_decode::decode(&mut Ram::new(CODE, code), CODE, AccessContext::default())
                .unwrap_or_else(|error| panic!("{code:02x?}: {error:?}"));
        assert!(
            matches!(
                decoded.operation,
                Operation::VexCvtToInt {
                    double: actual_double,
                    wide: actual_wide,
                    truncate: actual_truncate,
                    destination: 8,
                    source: Sse3Source::Register(2),
                } if actual_double == double && actual_wide == wide && actual_truncate == truncate
            ),
            "{code:02x?}: {:?}",
            decoded.operation
        );
    }

    // Intel specifies VEX.vvvv=1111b, otherwise #UD. L=1 is unpredictable
    // across processor generations, so it is unsupported rather than #UD.
    for code in [
        [0xc4, 0x61, 0x72, 0x2d, 0x00], // VCVTSS2SI invalid vvvv
        [0xc4, 0x61, 0x73, 0x2c, 0x00], // VCVTTSD2SI invalid vvvv
    ] {
        assert!(
            matches!(
                long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default()),
                Err(long_decode::DecodeError::Invalid { .. })
            ),
            "{code:02x?} must be an architectural invalid encoding"
        );
    }
    for code in [
        [0xc4, 0x61, 0x7e, 0x2d, 0x00],
        [0xc4, 0x61, 0xfe, 0x2c, 0x00],
        [0xc4, 0x61, 0x7f, 0x2d, 0x00],
        [0xc4, 0x61, 0xff, 0x2c, 0x00],
    ] {
        assert!(
            matches!(
                long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default()),
                Err(long_decode::DecodeError::Unsupported { .. })
            ),
            "{code:02x?} L=1 is unpredictable and stays Unsupported"
        );
    }
}

#[test]
fn a7_2b_vcvt_scalar_float_to_gpr_rounding_truncation_and_width() {
    let rounded = [
        (&[0xc4, 0x61, 0x7a, 0x2d, 0xc2][..], false), // VCVTSS2SI r32,r/m32
        (&[0xc4, 0x61, 0xfb, 0x2d, 0xc2][..], true),  // VCVTSD2SI r64,r/m64
    ];
    for (code, double) in rounded {
        let tie_bits = if double {
            1.5f64.to_bits()
        } else {
            u64::from(1.5f32.to_bits())
        };
        for (rc, expected) in [(0, 2i64), (1, 1), (2, 2), (3, 1)] {
            let mut state = state_with(CR4_OSXSAVE);
            state.sse.as_mut().unwrap().xmm[2][..8].copy_from_slice(&tie_bits.to_le_bytes());
            state.sse.as_mut().unwrap().mxcsr = 0x1f80 | (rc << 13);
            state.gpr[Register::R8 as usize] = 0xdead_beef_cafe_babe;
            let mut memory = Ram::new(CODE, code);
            let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
            assert!(
                matches!(outcome, StepOutcome::Advanced),
                "RC={rc}: {outcome:?}"
            );
            assert_eq!(state.gpr[Register::R8 as usize], expected as u64, "RC={rc}");
            assert_ne!(
                state.sse.as_ref().unwrap().mxcsr & (1 << 5),
                0,
                "inexact tie PE"
            );
        }
    }

    // Truncating variants ignore MXCSR.RC and round toward zero.
    for (code, double, wide) in [
        (&[0xc4, 0x61, 0xfa, 0x2c, 0xc2][..], false, true), // VCVTTSS2SI r64
        (&[0xc4, 0x61, 0x7b, 0x2c, 0xc2][..], true, false), // VCVTTSD2SI r32
    ] {
        for (rc, value, expected) in [(0, 1.75, 1), (1, -1.75, -1), (2, -1.75, -1), (3, 1.75, 1)] {
            let mut state = state_with(CR4_OSXSAVE);
            if double {
                state.sse.as_mut().unwrap().xmm[2][..8]
                    .copy_from_slice(&(value as f64).to_bits().to_le_bytes());
            } else {
                state.sse.as_mut().unwrap().xmm[2][..4]
                    .copy_from_slice(&(value as f32).to_bits().to_le_bytes());
            }
            state.sse.as_mut().unwrap().mxcsr = 0x1f80 | (rc << 13);
            let mut memory = Ram::new(CODE, code);
            let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
            assert!(
                matches!(outcome, StepOutcome::Advanced),
                "RC={rc}: {outcome:?}"
            );
            let expected_gpr = if wide {
                expected as u64
            } else {
                expected as i32 as u32 as u64
            };
            assert_eq!(state.gpr[Register::R8 as usize], expected_gpr, "RC={rc}");
            assert_ne!(
                state.sse.as_ref().unwrap().mxcsr & (1 << 5),
                0,
                "truncate is inexact"
            );
        }
    }

    // W0 writes a signed dword result and zero-extends the architectural GPR;
    // W1 retains the full signed qword result.
    let cases: [(&[u8], u64, u64, bool); 4] = [
        (
            &[0xc4, 0x61, 0x7a, 0x2d, 0xc2],
            0xc1f0_0000,
            0xffff_ffe2,
            false,
        ), // -30.0 -> -30, zero-extended
        (
            &[0xc4, 0x61, 0xfa, 0x2d, 0xc2],
            0xc1f0_0000,
            u64::MAX - 29,
            true,
        ),
        (
            &[0xc4, 0x61, 0x7b, 0x2d, 0xc2],
            0xbff0_0000_0000_0000,
            u32::MAX as u64,
            true,
        ),
        (
            &[0xc4, 0x61, 0xfb, 0x2d, 0xc2],
            0xbff0_0000_0000_0000,
            u64::MAX,
            true,
        ),
    ];
    for (code, source_bits, expected, double) in cases {
        let mut state = state_with(CR4_OSXSAVE);
        if double {
            state.sse.as_mut().unwrap().xmm[2][..8].copy_from_slice(&source_bits.to_le_bytes());
        } else {
            state.sse.as_mut().unwrap().xmm[2][..4]
                .copy_from_slice(&(source_bits as u32).to_le_bytes());
        }
        state.gpr[Register::R8 as usize] = 0xdead_beef_cafe_babe;
        let mut memory = Ram::new(CODE, code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Advanced),
            "{code:02x?}: {outcome:?}"
        );
        assert_eq!(state.gpr[Register::R8 as usize], expected, "{code:02x?}");
    }
}

#[test]
fn a7_2b_vcvt_scalar_float_to_gpr_bounds_nan_flags_and_fault_priority() {
    let cases: [(&[u8], bool, u64, u64, bool); 8] = [
        (
            &[0xc4, 0x61, 0x7a, 0x2d, 0xc2],
            false,
            0xcf00_0000,
            0x8000_0000,
            false,
        ), // -2^31 valid
        (
            &[0xc4, 0x61, 0x7a, 0x2d, 0xc2],
            false,
            0x4f00_0000,
            0x8000_0000,
            true,
        ), // +2^31 IE
        (
            &[0xc4, 0x61, 0xfa, 0x2d, 0xc2],
            false,
            0x5f00_0000,
            0x8000_0000_0000_0000,
            true,
        ), // +2^63 IE
        (
            &[0xc4, 0x61, 0xfa, 0x2d, 0xc2],
            false,
            0xdf00_0000,
            0x8000_0000_0000_0000,
            false,
        ), // -2^63 valid
        (
            &[0xc4, 0x61, 0x7b, 0x2d, 0xc2],
            true,
            0xc1e0_0000_0000_0000,
            0x8000_0000,
            false,
        ), // -2^31 exact
        (
            &[0xc4, 0x61, 0x7b, 0x2d, 0xc2],
            true,
            0x41e0_0000_0000_0000,
            0x8000_0000,
            true,
        ), // +2^31 IE
        (
            &[0xc4, 0x61, 0xfb, 0x2d, 0xc2],
            true,
            0x43e0_0000_0000_0000,
            0x8000_0000_0000_0000,
            true,
        ), // +2^63 IE
        (
            &[0xc4, 0x61, 0xfb, 0x2d, 0xc2],
            true,
            0xc3e0_0000_0000_0000,
            0x8000_0000_0000_0000,
            false,
        ), // -2^63 exact
    ];
    for (code, double, source_bits, expected, invalid) in cases {
        for opcode in [0x2d, 0x2c] {
            let mut code = code.to_vec();
            code[3] = opcode;
            let mut state = state_with(CR4_OSXSAVE);
            if double {
                state.sse.as_mut().unwrap().xmm[2][..8].copy_from_slice(&source_bits.to_le_bytes());
            } else {
                state.sse.as_mut().unwrap().xmm[2][..4]
                    .copy_from_slice(&(source_bits as u32).to_le_bytes());
            }
            let mut memory = Ram::new(CODE, &code);
            let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
            assert!(
                matches!(outcome, StepOutcome::Advanced),
                "{code:02x?}: {outcome:?}"
            );
            assert_eq!(state.gpr[Register::R8 as usize], expected, "{code:02x?}");
            assert_eq!(
                state.sse.as_ref().unwrap().mxcsr & 1 != 0,
                invalid,
                "{code:02x?}"
            );
        }
    }

    for (code, double, bits) in [
        (&[0xc4, 0x61, 0x7a, 0x2d, 0xc2][..], false, 0x7fc0_1234u64),
        (&[0xc4, 0x61, 0x7a, 0x2d, 0xc2][..], false, 0x7f80_0000u64),
        (
            &[0xc4, 0x61, 0xfb, 0x2d, 0xc2][..],
            true,
            0x7ff8_0000_0000_1234u64,
        ),
        (
            &[0xc4, 0x61, 0xfb, 0x2d, 0xc2][..],
            true,
            0x7ff0_0000_0000_0000u64,
        ),
    ] {
        for opcode in [0x2d, 0x2c] {
            let mut code = code.to_vec();
            code[3] = opcode;
            let mut state = state_with(CR4_OSXSAVE);
            if double {
                state.sse.as_mut().unwrap().xmm[2][..8].copy_from_slice(&bits.to_le_bytes());
            } else {
                state.sse.as_mut().unwrap().xmm[2][..4]
                    .copy_from_slice(&(bits as u32).to_le_bytes());
            }
            let mut memory = Ram::new(CODE, &code);
            let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
            assert!(
                matches!(outcome, StepOutcome::Advanced),
                "{code:02x?}: {outcome:?}"
            );
            assert_eq!(
                state.gpr[Register::R8 as usize],
                if double {
                    0x8000_0000_0000_0000
                } else {
                    0x8000_0000
                }
            );
            assert_ne!(
                state.sse.as_ref().unwrap().mxcsr & 1,
                0,
                "{code:02x?}: NaN/Inf IE"
            );
        }
    }

    // Unmasked IE and PE are public #XM faults, preserving destination and RIP
    // while setting the exception status flag.
    for (code, source_bits, unmask, expected_flag) in [
        (&[0xc4, 0x61, 0x7a, 0x2d, 0xc2][..], 0x7fc0_1234u64, 7, 1u32), // IE
        (
            &[0xc4, 0x61, 0xfb, 0x2d, 0xc2][..],
            0x3ff8_0000_0000_0000u64,
            12,
            1 << 5,
        ), // PE
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        state.activity = Some(od_isa::CpuActivity::Running);
        state.sti_shadow = Some(od_isa::StiShadow::Clear);
        state.cr4 = Some((1 << 5) | CR4_OSFXSR | CR4_OSXSAVE | (1 << 10));
        state.xcr0 = Some(0b111);
        state.sse.as_mut().unwrap().xmm[2][..8].copy_from_slice(&source_bits.to_le_bytes());
        state.sse.as_mut().unwrap().mxcsr = 0x1f80 & !(1 << unmask);
        state.gpr[Register::R8 as usize] = 0x1234_5678_9abc_def0;
        let before = state.clone();
        let mut memory = Ram::new(CODE, code);
        let result = execute::run_with_cpuid_profile(
            &mut state,
            &mut memory,
            execute::RunConfig {
                instruction_budget: 1,
                stop_rip: None,
                context: AccessContext::default(),
            },
            &od_isa::cpuid::CpuidProfile::OdX8664V2Windows,
            || false,
        );
        assert!(matches!(result.exit, execute::RunExit::Fault(ref fault) if fault.vector == 19));
        assert_eq!(result.instructions_executed, 0);
        assert_eq!(state.rip, before.rip);
        assert_eq!(
            state.gpr[Register::R8 as usize],
            before.gpr[Register::R8 as usize]
        );
        assert_eq!(state.sse.as_ref().unwrap().mxcsr & 0x3f, expected_flag);
    }
}

#[test]
fn a7_2b_vcvt_scalar_float_to_gpr_memory_width_fault_and_xcr0_order() {
    const PAGE_BOUNDARY: u64 = 0x30000;
    let forms: [(&[u8], usize); 8] = [
        (&[0xc4, 0x61, 0x7a, 0x2d, 0x00], 4),
        (&[0xc4, 0x61, 0xfa, 0x2d, 0x00], 4),
        (&[0xc4, 0x61, 0x7b, 0x2d, 0x00], 8),
        (&[0xc4, 0x61, 0xfb, 0x2d, 0x00], 8),
        (&[0xc4, 0x61, 0x7a, 0x2c, 0x00], 4),
        (&[0xc4, 0x61, 0xfa, 0x2c, 0x00], 4),
        (&[0xc4, 0x61, 0x7b, 0x2c, 0x00], 8),
        (&[0xc4, 0x61, 0xfb, 0x2c, 0x00], 8),
    ];
    for (code, width) in forms {
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = DATA + 1;
        state.gpr[Register::R8 as usize] = 0xdead_beef_cafe_babe;
        let mut memory = FpReadTraceMemory::new(code, None);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Advanced),
            "{code:02x?}: {outcome:?}"
        );
        assert_eq!(memory.reads, vec![(DATA + 1, width)], "{code:02x?}");

        let start = PAGE_BOUNDARY - width as u64 / 2;
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = start;
        state.gpr[Register::R8 as usize] = 0xdead_beef_cafe_babe;
        state.sse.as_mut().unwrap().mxcsr |= 1 << 2;
        let before = state.clone();
        let mut memory = FpReadTraceMemory::new(code, Some(PAGE_BOUNDARY));
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 14 && fault.error_code == Some(0) && fault.linear_address == Some(PAGE_BOUNDARY)),
            "{code:02x?}: {outcome:?}"
        );
        assert_eq!(memory.reads, vec![(start, width)]);
        assert_eq!(state, before, "#PF must precede GPR/MXCSR/RIP commit");
    }

    let code = [0xc4, 0x61, 0x7a, 0x2d, 0x00]; // VCVTSS2SI r32,[rax]
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rax as usize] = DATA;
    state.xcr0 = Some(0b011); // SSE state on, YMM state off
    let mut memory = FpReadTraceMemory::new(&code, None);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
    assert!(memory.reads.is_empty(), "XCR0 #UD precedes the source read");

    // Reserved vvvv is a real architectural #UD; unlike L=1 it is not an
    // Unsupported implementation boundary, and it must preempt memory access.
    let invalid_vvvv = [0xc4, 0x61, 0x72, 0x2d, 0x00];
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rax as usize] = DATA;
    state.gpr[Register::R8 as usize] = 0xdead_beef_cafe_babe;
    let before = state.clone();
    let mut memory = VexAdmissionMemory::new(&invalid_vvvv);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
    assert!(memory.reads.is_empty());
    assert_eq!(state, before);

    // L=1 is explicitly documented as unpredictable across generations. Keep
    // it Unsupported and side-effect free rather than manufacturing #UD.
    let unpredictable_l = [0xc4, 0x61, 0x7e, 0x2d, 0x00];
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rax as usize] = DATA;
    state.gpr[Register::R8 as usize] = 0xdead_beef_cafe_babe;
    let before = state.clone();
    let mut memory = FpReadTraceMemory::new(&unpredictable_l, None);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Unsupported { opcode: 0x2d }));
    assert!(memory.reads.is_empty());
    assert_eq!(state, before);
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

    // The 128-bit form requires 16-byte alignment.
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

    // The 256-bit form requires 32-byte alignment.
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
    let code = [0xc5, 0xf9, 0xe7, 0x0b]; // valid VMOVNTDQ xmm1,[rbx]
    let mut memory = Ram::new(CODE, &code);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(
        outcome,
        StepOutcome::Fault(ArchitecturalFault { vector: 6, .. })
    ));
    assert_eq!(state, before);
}

#[test]
fn vex_movntps_pd_store_width_alignment_fault_and_admission_contract() {
    // VMOVNTPS/PD: VEX.128/256, WIG, reserved vvvv, memory-only destination.
    // Verify exact operand-width writes and that no data read is issued.
    for &(pp, opcode) in &[(0u8, 0x2b), (1u8, 0x2b)] {
        for bits in [128u32, 256] {
            for w in [0u8, 0x80] {
                let code = [
                    0xc4,
                    0xe1,
                    0x78 | pp | if bits == 256 { 4 } else { 0 } | w,
                    opcode,
                    0x0b,
                ];
                let width = (bits / 8) as usize;
                let mut state = state_with(0);
                state.gpr[Register::Rbx as usize] = DATA;
                {
                    let sse = state.sse.as_mut().unwrap();
                    sse.xmm[1] = [0xa5; 16];
                    sse.ymm_hi[1] = [0x5a; 16];
                }
                let before = state.clone();
                let mut memory = MaskMoveTraceMemory::new(&code, DATA, 64, None);
                let outcome =
                    execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
                assert!(
                    matches!(outcome, StepOutcome::Advanced),
                    "{code:02x?}: {outcome:?}"
                );
                assert_eq!(memory.reads, [], "NT store must not read data");
                assert_eq!(memory.writes, [(DATA, width)]);
                assert_eq!(&memory.data[..16], &[0xa5; 16]);
                if bits == 256 {
                    assert_eq!(&memory.data[16..32], &[0x5a; 16]);
                }
                assert_eq!(state.rip, CODE + code.len() as u64);
                assert_eq!(state.sse, before.sse);
                assert_eq!(state.rflags, before.rflags);
            }
        }
    }

    // Misalignment raises #GP before an attempted write for both widths.
    for (pp, bits, misalignment) in [(0u8, 128u32, 8u64), (1, 256, 16)] {
        let code = [
            0xc4,
            0xe1,
            0x78 | pp | if bits == 256 { 4 } else { 0 },
            0x2b,
            0x0b,
        ];
        let mut state = state_with(0);
        state.gpr[Register::Rbx as usize] = DATA + misalignment;
        let before = state.clone();
        let mut memory = MaskMoveTraceMemory::new(&code, DATA, 64, None);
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
        assert!(memory.writes.is_empty());
    }

    // A write-side page fault is reported with the operand address and does not
    // retire the instruction. This models the adapter's fault-before-copy path.
    let code = [0xc4, 0xe1, 0x7d, 0x2b, 0x0b]; // VMOVNTPD ymm1,[rbx]
    let mut state = state_with(0);
    state.gpr[Register::Rbx as usize] = DATA;
    let before = state.clone();
    let mut memory = MaskMoveTraceMemory::new(&code, DATA, 64, Some(DATA + 17));
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(
        matches!(outcome, StepOutcome::Fault(ArchitecturalFault { vector: 14, linear_address: Some(a), .. }) if a == DATA + 17)
    );
    assert_eq!(state, before);
    assert_eq!(memory.reads, []);
    assert_eq!(memory.writes, [(DATA, 32)]);
    assert_eq!(memory.data, [0; 64]);

    // VEX.R extends the ModRM.reg source to YMM9; W remains ignored.
    let code = [0xc4, 0x61, 0x7c, 0x2b, 0x0b]; // VMOVNTPS [rbx],ymm9
    let mut state = state_with(0);
    state.gpr[Register::Rbx as usize] = DATA;
    {
        let sse = state.sse.as_mut().unwrap();
        sse.xmm[9] = [0x39; 16];
        sse.ymm_hi[9] = [0x93; 16];
    }
    let mut memory = MaskMoveTraceMemory::new(&code, DATA, 64, None);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(memory.reads, []);
    assert_eq!(memory.writes, [(DATA, 32)]);
    assert_eq!(&memory.data[..16], &[0x39; 16]);
    assert_eq!(&memory.data[16..32], &[0x93; 16]);

    // VMOVNTDQ is WIG for both defined widths.
    let code = [0xc4, 0xe1, 0xf9, 0xe7, 0x0b]; // W=1, L=0
    let mut state = state_with(0);
    state.gpr[Register::Rbx as usize] = DATA;
    state.sse.as_mut().unwrap().xmm[1] = [0x6c; 16];
    let mut memory = MaskMoveTraceMemory::new(&code, DATA, 64, None);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(memory.reads, []);
    assert_eq!(memory.writes, [(DATA, 16)]);
    assert_eq!(&memory.data[..16], &[0x6c; 16]);

    for code in [
        [0xc4, 0xe1, 0x78, 0xe7, 0x0b], // missing 66 pp
        [0xc4, 0xe1, 0x71, 0xe7, 0x0b], // non-reserved vvvv
        [0xc4, 0xe1, 0x79, 0xe7, 0xcb], // register r/m
    ] {
        let mut state = state_with(0);
        let before = state.clone();
        let mut memory = MaskMoveTraceMemory::new(&code, DATA, 64, None);
        assert!(
            matches!(
                long_decode::decode(&mut memory, CODE, AccessContext::default()),
                Err(long_decode::DecodeError::Invalid { .. })
            ),
            "{code:02x?}"
        );
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(
            outcome,
            StepOutcome::Fault(ArchitecturalFault { vector: 6, .. })
        ));
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());
        assert!(memory.writes.is_empty());
    }

    // Invalid mandatory prefix, reserved vvvv, and register destination forms
    // are #UD before the guest store can be attempted.
    for code in [
        [0xc4, 0xe1, 0x7a, 0x2b, 0x0b], // F3 pp
        [0xc4, 0xe1, 0x7b, 0x2b, 0x0b], // F2 pp
        [0xc4, 0xe1, 0x70, 0x2b, 0x0b], // non-reserved vvvv
        [0xc4, 0xe1, 0x78, 0x2b, 0xcb], // ModRM.mod=3
    ] {
        let mut state = state_with(0);
        let before = state.clone();
        let mut memory = MaskMoveTraceMemory::new(&code, DATA, 64, None);
        assert!(
            matches!(
                long_decode::decode(&mut memory, CODE, AccessContext::default()),
                Err(long_decode::DecodeError::Invalid { .. })
            ),
            "{code:02x?}"
        );
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(
                outcome,
                StepOutcome::Fault(ArchitecturalFault { vector: 6, .. })
            ),
            "{code:02x?}: {outcome:?}"
        );
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());
        assert!(memory.writes.is_empty());
    }

    // A legal YMM store with XCR0.YMM clear must fault before the write.
    let code = [0xc4, 0xe1, 0x7c, 0x2b, 0x0b];
    let mut state = state_with(0);
    state.xcr0 = Some(0b010); // SSE state present, YMM state absent
    state.gpr[Register::Rbx as usize] = DATA;
    let before = state.clone();
    let mut memory = MaskMoveTraceMemory::new(&code, DATA, 64, None);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(
        outcome,
        StepOutcome::Fault(ArchitecturalFault { vector: 6, .. })
    ));
    assert_eq!(state, before);
    assert!(memory.reads.is_empty());
    assert!(memory.writes.is_empty());
}

#[test]
fn vex_movntdqa_loads_exact_aligned_width_and_faults_before_commit() {
    // VEX.128 is AVX and VEX.256 is AVX2. W is ignored, source is memory-only,
    // and each actual GuestMemory read is exactly one architectural 128-bit lane.
    for bits in [128u32, 256] {
        for w in [0u8, 0x80] {
            let code = [
                0xc4,
                0xe2,
                0x79 | if bits == 256 { 4 } else { 0 } | w,
                0x2a,
                0x13, // ymm/xmm destination register 2, [rbx]
            ];
            let width = (bits / 8) as usize;
            let mut state = state_with(0);
            state.gpr[Register::Rbx as usize] = DATA;
            state.rflags = 0x8d7;
            {
                let sse = state.sse.as_mut().unwrap();
                sse.xmm[2] = [0xcc; 16];
                sse.ymm_hi[2] = [0xdd; 16];
            }
            let before = state.clone();
            let mut memory = MaskMoveTraceMemory::new(&code, DATA, 64, None);
            memory.data[..32].copy_from_slice(&(0u8..32).collect::<Vec<_>>());
            let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
            assert!(
                matches!(outcome, StepOutcome::Advanced),
                "{code:02x?}: {outcome:?}"
            );
            let expected_reads = if width == 32 {
                vec![(DATA, 16), (DATA + 16, 16)]
            } else {
                vec![(DATA, 16)]
            };
            assert_eq!(memory.reads, expected_reads);
            assert!(memory.writes.is_empty());
            assert_eq!(state.sse.as_ref().unwrap().xmm[2], memory.data[..16]);
            if width == 32 {
                assert_eq!(state.sse.as_ref().unwrap().ymm_hi[2], memory.data[16..32]);
            } else {
                assert_eq!(state.sse.as_ref().unwrap().ymm_hi[2], [0; 16]);
            }
            assert_eq!(state.rflags, before.rflags);
            assert_eq!(state.rip, CODE + code.len() as u64);
        }
    }

    // R extends ModRM.reg: the load destination can be YMM9.
    let code = [0xc4, 0x62, 0x7d, 0x2a, 0x0b];
    let mut state = state_with(0);
    state.gpr[Register::Rbx as usize] = DATA;
    let mut memory = MaskMoveTraceMemory::new(&code, DATA, 64, None);
    memory.data[..32].copy_from_slice(&(0x80u8..0xa0).collect::<Vec<_>>());
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(state.sse.as_ref().unwrap().xmm[9], memory.data[..16]);
    assert_eq!(state.sse.as_ref().unwrap().ymm_hi[9], memory.data[16..32]);
    assert_eq!(memory.reads, [(DATA, 16), (DATA + 16, 16)]);

    // Both lengths require alignment. The check precedes any operand read.
    for (bits, misalignment) in [(128u32, 8u64), (256, 16)] {
        let code = [
            0xc4,
            0xe2,
            0x79 | if bits == 256 { 4 } else { 0 },
            0x2a,
            0x13,
        ];
        let mut state = state_with(0);
        state.gpr[Register::Rbx as usize] = DATA + misalignment;
        let before = state.clone();
        let mut memory = MaskMoveTraceMemory::new(&code, DATA, 64, None);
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
        assert!(memory.reads.is_empty());
    }

    // A fault in the second lane of a 256-bit load leaves the full destination
    // and RIP unchanged despite the successful first-lane read.
    let code = [0xc4, 0xe2, 0x7d, 0x2a, 0x13];
    let mut state = state_with(0);
    state.gpr[Register::Rbx as usize] = DATA;
    state.sse.as_mut().unwrap().xmm[2] = [0xa5; 16];
    state.sse.as_mut().unwrap().ymm_hi[2] = [0x5a; 16];
    let before = state.clone();
    let mut memory = MaskMoveTraceMemory::new(&code, DATA, 64, Some(DATA + 16));
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(
        matches!(outcome, StepOutcome::Fault(ArchitecturalFault { vector: 14, linear_address: Some(a), .. }) if a == DATA + 16)
    );
    assert_eq!(state, before);
    assert_eq!(memory.reads, [(DATA, 16), (DATA + 16, 16)]);
    assert!(memory.writes.is_empty());

    // Invalid pp, reserved-vvvv violations, and register r/m are #UD before read.
    for code in [
        [0xc4, 0xe2, 0x78, 0x2a, 0x13], // pp=00
        [0xc4, 0xe2, 0x7a, 0x2a, 0x13], // pp=F3
        [0xc4, 0xe2, 0x7b, 0x2a, 0x13], // pp=F2
        [0xc4, 0xe2, 0x71, 0x2a, 0x13], // non-reserved vvvv
        [0xc4, 0xe2, 0x79, 0x2a, 0xd3], // ModRM.mod=3
    ] {
        let mut state = state_with(0);
        let before = state.clone();
        let mut memory = MaskMoveTraceMemory::new(&code, DATA, 64, None);
        assert!(
            matches!(
                long_decode::decode(&mut memory, CODE, AccessContext::default()),
                Err(long_decode::DecodeError::Invalid { .. })
            ),
            "{code:02x?}"
        );
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(
            outcome,
            StepOutcome::Fault(ArchitecturalFault { vector: 6, .. })
        ));
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());
    }

    // XCR0.YMM is checked before the source read for a legal 256-bit form.
    let code = [0xc4, 0xe2, 0x7d, 0x2a, 0x13];
    let mut state = state_with(0);
    state.xcr0 = Some(0b010); // XCR0.SSE=1, XCR0.YMM=0
    state.gpr[Register::Rbx as usize] = DATA;
    let before = state.clone();
    let mut memory = MaskMoveTraceMemory::new(&code, DATA, 64, None);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(
        outcome,
        StepOutcome::Fault(ArchitecturalFault { vector: 6, .. })
    ));
    assert_eq!(state, before);
    assert!(memory.reads.is_empty());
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

#[test]
fn vex_fp_unpacks_decode_and_interleave_each_128_bit_lane() {
    for (opcode, pp, high, double) in [
        (0x14, 0, false, false),
        (0x15, 0, true, false),
        (0x14, 1, false, true),
        (0x15, 1, true, true),
    ] {
        for wide in [false, true] {
            for w in [false, true] {
                // VEX.vvvv=1 is src1; ModRM.reg=0 is dst; ModRM.r/m=2 is src2.
                let p1 = 0x70 | (u8::from(wide) << 2) | pp | (u8::from(w) << 7);
                let code = [0xc4, 0xe1, p1, opcode, 0xc2];
                let decoded =
                    long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                        .unwrap();
                let expected_kind = match (opcode, double) {
                    (0x14, false) => long_decode::SseLogicPermuteKind::Unpcklps,
                    (0x15, false) => long_decode::SseLogicPermuteKind::Unpckhps,
                    (0x14, true) => long_decode::SseLogicPermuteKind::Unpcklpd,
                    (0x15, true) => long_decode::SseLogicPermuteKind::Unpckhpd,
                    _ => unreachable!(),
                };
                assert!(
                    matches!(
                        decoded.operation,
                        Operation::VexLogicPermute {
                            kind,
                            bits,
                            destination: 0,
                            src1: 1,
                            source: Sse3Source::Register(2),
                            immediate: 0,
                        } if kind == expected_kind && bits == if wide { 256 } else { 128 }
                    ),
                    "{code:02x?}: {decoded:?}"
                );

                let mut state = state_with(0);
                {
                    let sse = state.sse.as_mut().unwrap();
                    sse.xmm[0] = [0xcc; 16];
                    sse.ymm_hi[0] = [0xdd; 16];
                    sse.xmm[1] = i32x4(11, 12, 13, 14);
                    sse.xmm[2] = i32x4(21, 22, 23, 24);
                    sse.ymm_hi[1] = i32x4(31, 32, 33, 34);
                    sse.ymm_hi[2] = i32x4(41, 42, 43, 44);
                }
                let before_mxcsr = state.sse.as_ref().unwrap().mxcsr;
                let before_flags = state.rflags;
                let mut memory = Ram::new(CODE, &code);
                let outcome =
                    execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
                assert!(
                    matches!(outcome, StepOutcome::Advanced),
                    "{code:02x?}: {outcome:?}"
                );

                let unpack_lane = |left: [u8; 16], right: [u8; 16]| {
                    let mut output = [0u8; 16];
                    if double {
                        let qword = usize::from(high) * 8;
                        output[..8].copy_from_slice(&left[qword..qword + 8]);
                        output[8..].copy_from_slice(&right[qword..qword + 8]);
                    } else {
                        let first_dword = usize::from(high) * 2;
                        for lane in 0..2 {
                            let offset = (first_dword + lane) * 4;
                            output[lane * 8..lane * 8 + 4]
                                .copy_from_slice(&left[offset..offset + 4]);
                            output[lane * 8 + 4..lane * 8 + 8]
                                .copy_from_slice(&right[offset..offset + 4]);
                        }
                    }
                    output
                };
                let sse = state.sse.as_ref().unwrap();
                assert_eq!(
                    sse.xmm[0],
                    unpack_lane(i32x4(11, 12, 13, 14), i32x4(21, 22, 23, 24)),
                    "low 128-bit lane: {code:02x?}"
                );
                assert_eq!(
                    sse.ymm_hi[0],
                    if wide {
                        unpack_lane(i32x4(31, 32, 33, 34), i32x4(41, 42, 43, 44))
                    } else {
                        [0; 16]
                    },
                    "lane-local upper behavior: {code:02x?}"
                );
                assert_eq!(
                    sse.mxcsr, before_mxcsr,
                    "bitwise permute must not touch MXCSR"
                );
                assert_eq!(
                    state.rflags, before_flags,
                    "bitwise permute must not touch flags"
                );
            }
        }
    }

    // Destination aliasing VEX.vvvv reads the original destination before the
    // lane result commits: VUNPCKLPS xmm1,xmm1,xmm2.
    let code = [0xc4, 0xe1, 0x70, 0x14, 0xca];
    let mut state = state_with(0);
    state.sse.as_mut().unwrap().xmm[1] = i32x4(1, 2, 3, 4);
    state.sse.as_mut().unwrap().xmm[2] = i32x4(5, 6, 7, 8);
    let mut memory = Ram::new(CODE, &code);
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(state.sse.as_ref().unwrap().xmm[1], i32x4(1, 5, 2, 6));

    // Only pp=00 (PS) and pp=01 (66/PD) are legal forms. Intel SDM rev. 090
    // Appendix B + §2.3.7 classify F3/F2 op14/15 as #UD before [rax].
    for pp in [2, 3] {
        for opcode in [0x14, 0x15] {
            let code = [0xc4, 0xe1, 0x70 | pp, opcode, 0x00];
            assert!(
                matches!(
                    long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default()),
                    Err(long_decode::DecodeError::Invalid { .. })
                ),
                "{code:02x?}: reserved pp must decode as invalid"
            );

            let mut state = LongModeState::default();
            state.rip = CODE;
            state.activity = Some(od_isa::CpuActivity::Running);
            state.sti_shadow = Some(od_isa::StiShadow::Clear);
            state.cr4 = Some((1 << 5) | CR4_OSFXSR | CR4_OSXSAVE);
            state.xcr0 = Some(0b111);
            state.sse = Some(SseState {
                xmm: [[0x5a; 16]; 16],
                ymm_hi: [[0xa5; 16]; 16],
                mxcsr: 0x1f80,
            });
            state.gpr[Register::Rax as usize] = u64::MAX;
            let before = state.clone();
            let mut memory = VexAdmissionMemory::new(&code);
            let result = execute::run_with_cpuid_profile(
                &mut state,
                &mut memory,
                execute::RunConfig {
                    instruction_budget: 1,
                    stop_rip: None,
                    context: AccessContext::default(),
                },
                &od_isa::cpuid::CpuidProfile::OdX8664V2Windows,
                || false,
            );
            assert!(
                matches!(
                    result.exit,
                    execute::RunExit::Fault(ref fault) if fault.vector == 6
                ),
                "{code:02x?}: {result:?}"
            );
            assert_eq!(result.instructions_executed, 0, "{code:02x?}: {result:?}");
            assert_eq!(state, before, "{code:02x?}: #UD must preserve state");
            assert!(
                memory.reads.is_empty(),
                "{code:02x?}: [rax] must not be read"
            );
        }
    }
}

#[test]
fn vex_fp_unpacks_read_unaligned_memory_exactly_and_fault_atomically() {
    for (opcode, pp, double) in [
        (0x14, 0, false),
        (0x15, 0, false),
        (0x14, 1, true),
        (0x15, 1, true),
    ] {
        for wide in [false, true] {
            let p1 = 0x70 | (u8::from(wide) << 2) | pp;
            // [rax] is deliberately unaligned. All four forms accept the exact
            // 16-byte VEX.128 or 32-byte VEX.256 source without alignment faults.
            let code = [0xc4, 0xe1, p1, opcode, 0x00];
            let address = DATA + 1;
            let mut state = state_with(0);
            state.gpr[Register::Rax as usize] = address;
            state.sse.as_mut().unwrap().xmm[1] = i32x4(101, 102, 103, 104);
            state.sse.as_mut().unwrap().ymm_hi[1] = i32x4(201, 202, 203, 204);
            let before_mxcsr = state.sse.as_ref().unwrap().mxcsr;
            let before_flags = state.rflags;
            let mut ram = Ram::new(CODE, &code);
            ram.fill(address, &i32x4(301, 302, 303, 304));
            if wide {
                ram.fill(address + 16, &i32x4(401, 402, 403, 404));
            }
            let outcome = execute::step(&mut state, &mut ram, AccessContext::default()).unwrap();
            assert!(
                matches!(outcome, StepOutcome::Advanced),
                "{code:02x?}: {outcome:?}"
            );
            let sse = state.sse.as_ref().unwrap();
            let qword = usize::from(opcode == 0x15) * 8;
            if double {
                assert_eq!(
                    &sse.xmm[0][..8],
                    &i32x4(101, 102, 103, 104)[qword..qword + 8]
                );
                assert_eq!(
                    &sse.xmm[0][8..],
                    &i32x4(301, 302, 303, 304)[qword..qword + 8]
                );
            } else {
                let first = usize::from(opcode == 0x15) * 2;
                for lane in 0..2 {
                    let input = i32x4(101, 102, 103, 104);
                    let source = i32x4(301, 302, 303, 304);
                    let offset = (first + lane) * 4;
                    assert_eq!(
                        &sse.xmm[0][lane * 8..lane * 8 + 4],
                        &input[offset..offset + 4]
                    );
                    assert_eq!(
                        &sse.xmm[0][lane * 8 + 4..lane * 8 + 8],
                        &source[offset..offset + 4]
                    );
                }
            }
            if wide {
                let left = i32x4(201, 202, 203, 204);
                let right = i32x4(401, 402, 403, 404);
                if double {
                    assert_eq!(&sse.ymm_hi[0][..8], &left[qword..qword + 8]);
                    assert_eq!(&sse.ymm_hi[0][8..], &right[qword..qword + 8]);
                } else {
                    let first = usize::from(opcode == 0x15) * 2;
                    for lane in 0..2 {
                        let offset = (first + lane) * 4;
                        assert_eq!(
                            &sse.ymm_hi[0][lane * 8..lane * 8 + 4],
                            &left[offset..offset + 4]
                        );
                        assert_eq!(
                            &sse.ymm_hi[0][lane * 8 + 4..lane * 8 + 8],
                            &right[offset..offset + 4]
                        );
                    }
                }
            } else {
                assert_eq!(sse.ymm_hi[0], [0; 16]);
            }
            assert_eq!(sse.mxcsr, before_mxcsr);
            assert_eq!(state.rflags, before_flags);

            let fail_at = if wide { address + 17 } else { address + 7 };
            let mut failed_state = state_with(0);
            failed_state.gpr[Register::Rax as usize] = address;
            failed_state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
            failed_state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
            let before = failed_state.clone();
            let mut traced = FpReadTraceMemory::new(&code, Some(fail_at));
            let outcome =
                execute::step(&mut failed_state, &mut traced, AccessContext::default()).unwrap();
            assert!(
                matches!(outcome, StepOutcome::Fault(ref fault)
                if fault.vector == 14 && fault.error_code == Some(0)
                    && fault.linear_address == Some(fail_at)),
                "{code:02x?}: {outcome:?}"
            );
            assert_eq!(
                failed_state, before,
                "#PF leaves destination and flags unchanged"
            );
            assert_eq!(
                traced.reads,
                if wide {
                    vec![(address, 16), (address + 16, 16)]
                } else {
                    vec![(address, 16)]
                },
                "exact VEX source access width: {code:02x?}"
            );
        }
    }
}

#[test]
fn a7_2c_vmov_sldup_shdup_duplicate_dwords_by_128_bit_lane() {
    let duplicate = |input: [u8; 16], high: bool| {
        let mut output = [0u8; 16];
        let indices = if high {
            [1usize, 1, 3, 3]
        } else {
            [0usize, 0, 2, 2]
        };
        for (lane, source_lane) in indices.into_iter().enumerate() {
            output[lane * 4..lane * 4 + 4]
                .copy_from_slice(&input[source_lane * 4..source_lane * 4 + 4]);
        }
        output
    };

    for (opcode, high) in [(0x12, false), (0x16, true)] {
        for wide in [false, true] {
            for w in [false, true] {
                // VEX.vvvv is reserved (encoded 1111b); /r names XMM/YMM2.
                let p1 = 0x7a | (u8::from(wide) << 2) | (u8::from(w) << 7);
                let code = [0xc4, 0xe1, p1, opcode, 0xc2];
                let decoded =
                    long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                        .unwrap_or_else(|error| panic!("{code:02x?}: {error:?}"));
                assert_eq!(decoded.length, 5);
                assert!(
                    matches!(
                        decoded.operation,
                        Operation::VexSse3Duplicate {
                            high: actual,
                            double: false,
                            bits,
                            destination: 0,
                            source: Sse3Source::Register(2),
                        } if actual == high && bits == if wide { 256 } else { 128 }
                    ),
                    "{code:02x?}: {:?}",
                    decoded.operation
                );

                let low = i32x4(0x101, 0x202, 0x303, 0x404);
                let upper = i32x4(0x505, 0x606, 0x707, 0x808);
                let mut state = state_with(0);
                {
                    let sse = state.sse.as_mut().unwrap();
                    sse.xmm[0] = [0xa5; 16];
                    sse.ymm_hi[0] = [0x5a; 16];
                    sse.xmm[2] = low;
                    sse.ymm_hi[2] = upper;
                }
                let before_mxcsr = state.sse.as_ref().unwrap().mxcsr;
                let before_flags = state.rflags;
                let mut memory = Ram::new(CODE, &code);
                assert!(
                    matches!(
                        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                        StepOutcome::Advanced
                    ),
                    "{code:02x?}"
                );
                let sse = state.sse.as_ref().unwrap();
                assert_eq!(sse.xmm[0], duplicate(low, high), "{code:02x?}");
                assert_eq!(
                    sse.ymm_hi[0],
                    if wide {
                        duplicate(upper, high)
                    } else {
                        [0; 16]
                    },
                    "{code:02x?}: lane 1/upper-zero"
                );
                assert_eq!(sse.mxcsr, before_mxcsr, "{code:02x?}");
                assert_eq!(state.rflags, before_flags, "{code:02x?}");

                // Aliasing destination with the source must use the original lane.
                let alias_code = [0xc4, 0xe1, p1, opcode, 0xc0];
                let mut alias_state = state_with(0);
                alias_state.sse.as_mut().unwrap().xmm[0] = low;
                alias_state.sse.as_mut().unwrap().ymm_hi[0] = upper;
                let mut alias_memory = Ram::new(CODE, &alias_code);
                assert!(matches!(
                    execute::step(
                        &mut alias_state,
                        &mut alias_memory,
                        AccessContext::default()
                    )
                    .unwrap(),
                    StepOutcome::Advanced
                ));
                let alias_sse = alias_state.sse.as_ref().unwrap();
                assert_eq!(alias_sse.xmm[0], duplicate(low, high), "{alias_code:02x?}");
                assert_eq!(
                    alias_sse.ymm_hi[0],
                    if wide {
                        duplicate(upper, high)
                    } else {
                        [0; 16]
                    },
                    "{alias_code:02x?}"
                );
            }
        }
    }

    // VEX.R and VEX.B extend destination and r/m XMM indices independently.
    for (opcode, high) in [(0x12, false), (0x16, true)] {
        let code = [0xc4, 0x01, 0x7e, opcode, 0xca]; // YMM9, YMM10
        let decoded =
            long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                .unwrap();
        assert!(
            matches!(
                decoded.operation,
                Operation::VexSse3Duplicate {
                    high: actual,
                    double: false,
                    bits: 256,
                    destination: 9,
                    source: Sse3Source::Register(10),
                } if actual == high
            ),
            "{code:02x?}: {:?}",
            decoded.operation
        );
        let low = i32x4(1, 2, 3, 4);
        let upper = i32x4(5, 6, 7, 8);
        let mut state = state_with(0);
        state.sse.as_mut().unwrap().xmm[10] = low;
        state.sse.as_mut().unwrap().ymm_hi[10] = upper;
        let mut memory = Ram::new(CODE, &code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        let sse = state.sse.as_ref().unwrap();
        assert_eq!(sse.xmm[9], duplicate(low, high), "{code:02x?}");
        assert_eq!(sse.ymm_hi[9], duplicate(upper, high), "{code:02x?}");
    }

    // Memory sources are unaligned and use exactly 16 or 32 bytes. Distinct
    // dwords in both halves show that L=1 processes each 128-bit lane separately.
    for (opcode, high) in [(0x12, false), (0x16, true)] {
        for wide in [false, true] {
            let p1 = 0x7a | (u8::from(wide) << 2);
            let code = [0xc4, 0xe1, p1, opcode, 0x00]; // destination XMM0, [RAX]
            let address = DATA + 3;
            let low = i32x4(31, 42, 53, 64);
            let upper = i32x4(75, 86, 97, 108);
            let mut data = vec![0xcc; 48];
            data[..16].copy_from_slice(&low);
            data[16..32].copy_from_slice(&upper);
            let mut memory = LogicTraceMemory {
                code: code.to_vec(),
                data_base: address,
                data,
                reads: Vec::new(),
                fail_at: None,
            };
            let mut state = state_with(0);
            state.gpr[Register::Rax as usize] = address;
            state.sse.as_mut().unwrap().xmm[0] = [0xa5; 16];
            state.sse.as_mut().unwrap().ymm_hi[0] = [0x5a; 16];
            assert!(
                matches!(
                    execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                    StepOutcome::Advanced
                ),
                "{code:02x?}"
            );
            assert_eq!(
                memory.reads,
                if wide {
                    vec![(address, 16), (address + 16, 16)]
                } else {
                    vec![(address, 16)]
                },
                "{code:02x?}: exact unaligned source width"
            );
            let sse = state.sse.as_ref().unwrap();
            assert_eq!(sse.xmm[0], duplicate(low, high), "{code:02x?}");
            assert_eq!(
                sse.ymm_hi[0],
                if wide {
                    duplicate(upper, high)
                } else {
                    [0; 16]
                },
                "{code:02x?}"
            );
        }
    }

    // Page-crossing faults at the single L=0 source and at L=1's second lane
    // leave all architectural state unchanged; the first L=1 chunk may be read.
    for (opcode, wide) in [(0x12, false), (0x16, false), (0x12, true), (0x16, true)] {
        let p1 = 0x7a | (u8::from(wide) << 2);
        let code = [0xc4, 0xe1, p1, opcode, 0x00];
        let address = DATA + if wide { 0xff0 } else { 0xff1 };
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: DATA,
            data: vec![0x5a; 0x2000],
            reads: Vec::new(),
            fail_at: Some(DATA + 0x1000),
        };
        let mut state = state_with(0);
        state.rip = CODE;
        state.gpr[Register::Rax as usize] = address;
        state.sse.as_mut().unwrap().xmm[0] = [0xa5; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0x5a; 16];
        let before = state.clone();
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 14),
            "{code:02x?}: {outcome:?}"
        );
        assert_eq!(
            state, before,
            "{code:02x?}: fault must not commit destination/RIP"
        );
        assert_eq!(
            memory.reads,
            if wide {
                vec![(address, 16), (address + 16, 16)]
            } else {
                vec![(address, 16)]
            },
            "{code:02x?}: page fault read sequence"
        );
    }

    // Validate the complete YMM span before reading its first chunk. The low
    // canonical boundary must #GP without a partial read. A range past u64 is
    // still the MemoryOperand contract's diagnostic AddressOverflow, not a
    // guest exception; it likewise must not read or commit state.
    for (opcode, address, overflow) in [
        (0x12, 0x0000_7fff_ffff_fff0, false),
        (0x16, 0x0000_7fff_ffff_fff0, false),
        (0x12, 0xffff_ffff_ffff_fff0, true),
        (0x16, 0xffff_ffff_ffff_fff0, true),
    ] {
        let code = [0xc4, 0xe1, 0x7e, opcode, 0x00];
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: DATA,
            data: vec![0x5a; 64],
            reads: Vec::new(),
            fail_at: None,
        };
        let mut state = state_with(0);
        state.rip = CODE;
        state.gpr[Register::Rax as usize] = address;
        state.sse.as_mut().unwrap().xmm[0] = [0xa5; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0x5a; 16];
        let before = state.clone();
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default());
        if overflow {
            assert!(
                matches!(outcome, Err(MemoryError::AddressOverflow { address: actual, length: 32 }) if actual == address),
                "{code:02x?} RAX={address:#018x}: {outcome:?}"
            );
        } else {
            assert!(
                matches!(outcome, Ok(StepOutcome::Fault(ref fault)) if fault.vector == 13),
                "{code:02x?} RAX={address:#018x}: {outcome:?}"
            );
        }
        assert_eq!(state, before, "{code:02x?} RAX={address:#018x}");
        assert!(
            memory.reads.is_empty(),
            "{code:02x?} RAX={address:#018x}: full-span #GP before data access"
        );
    }

    // Illegal mandatory prefixes and a non-reserved vvvv fail before [RAX] is read.
    for code in [
        [0xc4, 0xe1, 0x7b, 0x16, 0x00], // VMOVSHDUP with F2
        [0xc4, 0xe1, 0x72, 0x16, 0x00], // VMOVSHDUP with vvvv != 1111
    ] {
        assert!(
            matches!(
                long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default()),
                Err(long_decode::DecodeError::Invalid { .. })
            ),
            "{code:02x?}"
        );
        let mut state = state_with(0);
        state.gpr[Register::Rax as usize] = u64::MAX;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(&code);
        let result = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(result, StepOutcome::Fault(ref fault) if fault.vector == 6),
            "{code:02x?}: {result:?}"
        );
        assert_eq!(state, before, "{code:02x?}");
        assert!(memory.reads.is_empty(), "{code:02x?}: no operand read");
        assert!(memory.writes.is_empty(), "{code:02x?}: no operand write");
    }

    // A valid 256-bit encoding is rejected by the XCR0 gate before its source
    // is touched when YMM state is disabled.
    for (code, xcr0) in [
        ([0xc4, 0xe1, 0x7e, 0x12, 0x00], 0b011),
        ([0xc4, 0xe1, 0x7e, 0x16, 0x00], 0b011),
    ] {
        let mut state = state_with(0);
        state.xcr0 = Some(xcr0);
        state.gpr[Register::Rax as usize] = u64::MAX;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(&code);
        let result = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(result, StepOutcome::Fault(ref fault) if fault.vector == 6),
            "{code:02x?}: {result:?}"
        );
        assert_eq!(state, before, "{code:02x?}");
        assert!(
            memory.reads.is_empty(),
            "{code:02x?}: XCR0 must gate before memory"
        );
    }
}

#[test]
fn a7_2c_vmovddup_uses_m64_for_l0_and_m256_for_l1() {
    let qwords = |low: u64, high: u64| {
        let mut bytes = [0u8; 16];
        bytes[..8].copy_from_slice(&low.to_le_bytes());
        bytes[8..].copy_from_slice(&high.to_le_bytes());
        bytes
    };
    let duplicate_low_qword = |input: [u8; 16]| {
        let mut bytes = [0u8; 16];
        bytes[..8].copy_from_slice(&input[..8]);
        bytes[8..].copy_from_slice(&input[..8]);
        bytes
    };

    let source_low = qwords(0x1020_3040_5060_7080, 0x91a2_b3c4_d5e6_f708);
    let source_high = qwords(0x1122_3344_5566_7788, 0x99aa_bbcc_ddee_ff00);
    for wide in [false, true] {
        let bits = if wide { 256 } else { 128 };
        for w in [false, true] {
            // VEX.128/256.F2.0F.WIG 12 /r, destination XMM/YMM0, source XMM/YMM2.
            let p1 = 0x78 | (u8::from(wide) << 2) | (u8::from(w) << 7) | 3;
            let code = [0xc4, 0xe1, p1, 0x12, 0xc2];
            let decoded =
                long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                    .unwrap_or_else(|error| panic!("{code:02x?}: {error:?}"));
            assert_eq!(decoded.length, 5);
            assert!(
                matches!(
                    decoded.operation,
                    Operation::VexSse3Duplicate {
                        high: false,
                        double: true,
                        bits: actual_bits,
                        destination: 0,
                        source: Sse3Source::Register(2),
                    } if actual_bits == bits
                ),
                "{code:02x?}: {:?}",
                decoded.operation
            );

            let mut state = state_with(0);
            state.rflags = 0x8d7;
            {
                let sse = state.sse.as_mut().unwrap();
                sse.xmm[0] = [0xa5; 16];
                sse.ymm_hi[0] = [0x5a; 16];
                sse.xmm[2] = source_low;
                sse.ymm_hi[2] = source_high;
            }
            let before_flags = state.rflags;
            let before_mxcsr = state.sse.as_ref().unwrap().mxcsr;
            let mut memory = Ram::new(CODE, &code);
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
            let sse = state.sse.as_ref().unwrap();
            assert_eq!(sse.xmm[0], duplicate_low_qword(source_low), "{code:02x?}");
            assert_eq!(
                sse.ymm_hi[0],
                if wide {
                    duplicate_low_qword(source_high)
                } else {
                    [0; 16]
                },
                "{code:02x?}: L0 upper-zero/L1 lane-local"
            );
            assert_eq!(state.rflags, before_flags);
            assert_eq!(sse.mxcsr, before_mxcsr);

            // Destination/source aliasing reads the original low qword first.
            let alias_code = [0xc4, 0xe1, p1, 0x12, 0xc0];
            let mut alias_state = state_with(0);
            alias_state.sse.as_mut().unwrap().xmm[0] = source_low;
            alias_state.sse.as_mut().unwrap().ymm_hi[0] = source_high;
            let mut alias_memory = Ram::new(CODE, &alias_code);
            execute::step(
                &mut alias_state,
                &mut alias_memory,
                AccessContext::default(),
            )
            .unwrap();
            let sse = alias_state.sse.as_ref().unwrap();
            assert_eq!(sse.xmm[0], duplicate_low_qword(source_low));
            assert_eq!(
                sse.ymm_hi[0],
                if wide {
                    duplicate_low_qword(source_high)
                } else {
                    [0; 16]
                }
            );
        }
    }

    // Extended YMM destination and r/m source indices are independently decoded
    // and executed; VEX.vvvv stays reserved for VMOVDDUP.
    let high_code = [0xc4, 0x01, 0x7f, 0x12, 0xca]; // YMM9, YMM10
    let decoded = long_decode::decode(
        &mut Ram::new(CODE, &high_code),
        CODE,
        AccessContext::default(),
    )
    .unwrap();
    assert!(matches!(
        decoded.operation,
        Operation::VexSse3Duplicate {
            high: false,
            double: true,
            bits: 256,
            destination: 9,
            source: Sse3Source::Register(10),
        }
    ));
    let mut state = state_with(0);
    state.sse.as_mut().unwrap().xmm[10] = source_low;
    state.sse.as_mut().unwrap().ymm_hi[10] = source_high;
    let mut memory = Ram::new(CODE, &high_code);
    execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert_eq!(
        state.sse.as_ref().unwrap().xmm[9],
        duplicate_low_qword(source_low)
    );
    assert_eq!(
        state.sse.as_ref().unwrap().ymm_hi[9],
        duplicate_low_qword(source_high)
    );

    // L=0 reads exactly m64, including at the last eight bytes of a page;
    // bytes beyond that operand are neither fetched nor needed.
    for (address, wide) in [(DATA + 3, false), (DATA + 0xff8, false), (DATA + 5, true)] {
        let code = [0xc4, 0xe1, 0x7b | (u8::from(wide) << 2), 0x12, 0x00];
        let memory_low = qwords(0x0123_4567_89ab_cdef, 0xfedc_ba98_7654_3210);
        let memory_high = qwords(0x1111_2222_3333_4444, 0xaaaa_bbbb_cccc_dddd);
        let mut data = vec![0xcc; 0x2000];
        let data_offset = (address - DATA) as usize;
        data[data_offset..data_offset + 16].copy_from_slice(&memory_low);
        data[data_offset + 16..data_offset + 32].copy_from_slice(&memory_high);
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: DATA,
            data,
            reads: Vec::new(),
            fail_at: if address == DATA + 0xff8 {
                Some(DATA + 0x1000)
            } else {
                None
            },
        };
        let mut state = state_with(0);
        state.gpr[Register::Rax as usize] = address;
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert_eq!(
            memory.reads,
            if wide {
                vec![(address, 16), (address + 16, 16)]
            } else {
                vec![(address, 8)]
            },
            "{code:02x?}: exact memory width"
        );
        assert_eq!(
            state.sse.as_ref().unwrap().xmm[0],
            duplicate_low_qword(memory_low),
            "{code:02x?}"
        );
        assert_eq!(
            state.sse.as_ref().unwrap().ymm_hi[0],
            if wide {
                duplicate_low_qword(memory_high)
            } else {
                [0; 16]
            },
            "{code:02x?}"
        );
    }

    // Source faults are transactional for the register destination and RIP.
    for (wide, address, fault) in [
        (false, DATA + 0xffc, DATA + 0x1000),
        (true, DATA + 0xff0, DATA + 0x1000),
    ] {
        let code = [0xc4, 0xe1, 0x7b | (u8::from(wide) << 2), 0x12, 0x00];
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: DATA,
            data: vec![0x5a; 0x2000],
            reads: Vec::new(),
            fail_at: Some(fault),
        };
        let mut state = state_with(0);
        state.rip = CODE;
        state.gpr[Register::Rax as usize] = address;
        state.sse.as_mut().unwrap().xmm[0] = [0xa5; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0x5a; 16];
        let before = state.clone();
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Fault(ref f) if f.vector == 14),
            "{code:02x?}: {outcome:?}"
        );
        assert_eq!(state, before, "{code:02x?}");
        assert_eq!(
            memory.reads,
            if wide {
                vec![(address, 16), (address + 16, 16)]
            } else {
                vec![(address, 8)]
            },
            "{code:02x?}: fault read sequence"
        );
    }

    // VEX.vvvv is reserved and the YMM XCR0 state gate precedes any memory read.
    let bad_vvvv = [0xc4, 0xe1, 0x73, 0x12, 0x00];
    let mut bad_state = state_with(0);
    bad_state.gpr[Register::Rax as usize] = u64::MAX;
    let before = bad_state.clone();
    let mut bad_memory = VexAdmissionMemory::new(&bad_vvvv);
    let outcome = execute::step(&mut bad_state, &mut bad_memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref f) if f.vector == 6));
    assert_eq!(bad_state, before);
    assert!(bad_memory.reads.is_empty());

    let gated = [0xc4, 0xe1, 0x7f, 0x12, 0x00];
    let mut gated_state = state_with(0);
    gated_state.xcr0 = Some(0b011);
    gated_state.gpr[Register::Rax as usize] = u64::MAX;
    let before = gated_state.clone();
    let mut gated_memory = VexAdmissionMemory::new(&gated);
    let outcome = execute::step(
        &mut gated_state,
        &mut gated_memory,
        AccessContext::default(),
    )
    .unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref f) if f.vector == 6));
    assert_eq!(gated_state, before);
    assert!(gated_memory.reads.is_empty());

    // L0's 8-byte memory source is an SSE Type 5 access and retains #AC(0)
    // behavior at CPL3 when CR0.AM and RFLAGS.AC are both set.
    let code = [0xc4, 0xe1, 0x7b, 0x12, 0x00];
    let address = DATA + 1;
    let mut ac_state = state_with(0);
    ac_state.xcr0 = Some(0b111);
    ac_state.rflags |= 1 << 18; // RFLAGS.AC; absent CR0 models AM enabled here.
    ac_state.gpr[Register::Rax as usize] = address;
    let before = ac_state.clone();
    let mut ac_memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data: vec![0x37; 0x100],
        reads: Vec::new(),
        fail_at: None,
    };
    let ring3 = AccessContext {
        privilege: od_isa::PrivilegeLevel::Ring3,
        ..AccessContext::default()
    };
    let outcome = execute::step(&mut ac_state, &mut ac_memory, ring3).unwrap();
    assert_eq!(
        outcome,
        StepOutcome::Fault(ArchitecturalFault {
            vector: 17,
            error_code: Some(0),
            linear_address: None,
        })
    );
    assert_eq!(ac_state, before);
    assert!(ac_memory.reads.is_empty(), "#AC precedes the m64 data read");

    let mut ac_disabled_state = state_with(0);
    ac_disabled_state.xcr0 = Some(0b111);
    ac_disabled_state.gpr[Register::Rax as usize] = address;
    let mut ac_disabled_memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data: vec![0x37; 0x100],
        reads: Vec::new(),
        fail_at: None,
    };
    assert_eq!(
        execute::step(&mut ac_disabled_state, &mut ac_disabled_memory, ring3,).unwrap(),
        StepOutcome::Advanced
    );
    assert_eq!(ac_disabled_memory.reads, vec![(address, 8)]);
}

#[test]
fn a7_2c_vshufps_vshufpd_exhaust_immediates_and_memory_contract() {
    let lane = |seed: u32| {
        i32x4(
            seed as i32,
            seed.wrapping_add(0x1111_1111) as i32,
            seed.wrapping_add(0x2222_2222) as i32,
            seed.wrapping_add(0x3333_3333) as i32,
        )
    };
    let shuffle_lane = |is_pd: bool, first: [u8; 16], second: [u8; 16], imm: u8| {
        let mut result = [0u8; 16];
        if is_pd {
            let first_index = usize::from(imm & 1);
            let second_index = usize::from((imm >> 1) & 1);
            result[..8].copy_from_slice(&first[first_index * 8..first_index * 8 + 8]);
            result[8..].copy_from_slice(&second[second_index * 8..second_index * 8 + 8]);
        } else {
            for output in 0..4 {
                let index = usize::from((imm >> (output * 2)) & 3);
                let input = if output < 2 { &first } else { &second };
                result[output * 4..output * 4 + 4]
                    .copy_from_slice(&input[index * 4..index * 4 + 4]);
            }
        }
        result
    };
    let expected = |is_pd: bool,
                    bits: u32,
                    first_low: [u8; 16],
                    first_high: [u8; 16],
                    second_low: [u8; 16],
                    second_high: [u8; 16],
                    imm: u8| {
        let low = shuffle_lane(is_pd, first_low, second_low, imm);
        let high = if bits == 256 {
            // VSHUFPD uses imm[3:2] for the high 128-bit lane; VSHUFPS
            // repeats the same four selectors independently in each lane.
            let lane_imm = if is_pd { imm >> 2 } else { imm };
            shuffle_lane(is_pd, first_high, second_high, lane_imm)
        } else {
            [0; 16]
        };
        (low, high)
    };

    let first_low = lane(0x1020_3040);
    let first_high = lane(0x5060_7080);
    let second_low = lane(0x90a0_b0c0);
    let second_high = lane(0xd0e0_f001);

    // Exhaust every immediate for both mnemonics, both AVX widths, and both
    // WIG values using live nonzero VEX.vvvv=SRC1.
    for (is_pd, pp, kind) in [
        (false, 0u8, long_decode::SseLogicPermuteKind::Shufps),
        (true, 1u8, long_decode::SseLogicPermuteKind::Shufpd),
    ] {
        for wide in [false, true] {
            let bits = if wide { 256 } else { 128 };
            for w in [false, true] {
                for imm in 0u16..=255 {
                    // dst=XMM/YMM0, SRC1=XMM/YMM1, SRC2=XMM/YMM2.
                    let p1 = (0x0e << 3) | (u8::from(wide) << 2) | (u8::from(w) << 7) | pp;
                    let code = [0xc4, 0xe1, p1, 0xc6, 0xc2, imm as u8];
                    let decoded = long_decode::decode(
                        &mut Ram::new(CODE, &code),
                        CODE,
                        AccessContext::default(),
                    )
                    .unwrap_or_else(|error| panic!("{code:02x?}: {error:?}"));
                    assert_eq!(decoded.length, 6, "{code:02x?}");
                    assert!(
                        matches!(
                            decoded.operation,
                            Operation::VexLogicPermute {
                                kind: actual,
                                bits: actual_bits,
                                destination: 0,
                                src1: 1,
                                source: Sse3Source::Register(2),
                                immediate,
                            } if actual == kind && actual_bits == bits && immediate == imm as u8
                        ),
                        "{code:02x?}: {:?}",
                        decoded.operation
                    );

                    let (want_low, want_high) = expected(
                        is_pd,
                        bits,
                        first_low,
                        first_high,
                        second_low,
                        second_high,
                        imm as u8,
                    );
                    let mut state = state_with(0);
                    state.rflags = 0x8d7;
                    {
                        let sse = state.sse.as_mut().unwrap();
                        sse.xmm[0] = [0xa5; 16];
                        sse.ymm_hi[0] = [0x5a; 16];
                        sse.xmm[1] = first_low;
                        sse.ymm_hi[1] = first_high;
                        sse.xmm[2] = second_low;
                        sse.ymm_hi[2] = second_high;
                    }
                    let before_flags = state.rflags;
                    let before_mxcsr = state.sse.as_ref().unwrap().mxcsr;
                    let mut memory = Ram::new(CODE, &code);
                    assert!(
                        matches!(
                            execute::step(&mut state, &mut memory, AccessContext::default())
                                .unwrap(),
                            StepOutcome::Advanced
                        ),
                        "{code:02x?}"
                    );
                    let sse = state.sse.as_ref().unwrap();
                    assert_eq!(sse.xmm[0], want_low, "{code:02x?}: low lane");
                    assert_eq!(sse.ymm_hi[0], want_high, "{code:02x?}: high lane/zero");
                    assert_eq!(state.rflags, before_flags, "{code:02x?}");
                    assert_eq!(sse.mxcsr, before_mxcsr, "{code:02x?}");
                }
            }
        }
    }

    // Distinct aliases pin read-before-write for dst=SRC1, dst=SRC2, and
    // SRC1=SRC2 for each mnemonic and width.
    for (is_pd, pp) in [(false, 0u8), (true, 1u8)] {
        for wide in [false, true] {
            let bits = if wide { 256 } else { 128 };
            for (destination, src1, src2, imm) in [
                (1u8, 1u8, 2u8, 0x9d), // dst=src1
                (2, 1, 2, 0x69),       // dst=src2
                (0, 1, 1, 0x5a),       // src1=src2, distinct destination
                (1, 1, 1, 0xe4),       // all three alias
            ] {
                let p1 = (u8::from(!src1) & 0x0f) << 3 | (u8::from(wide) << 2) | pp;
                let code = [0xc4, 0xe1, p1, 0xc6, 0xc0 | (destination << 3) | src2, imm];
                let src1_low = if src1 == 1 { first_low } else { second_low };
                let src1_high = if src1 == 1 { first_high } else { second_high };
                let src2_low = if src2 == 1 { first_low } else { second_low };
                let src2_high = if src2 == 1 { first_high } else { second_high };
                let (want_low, want_high) =
                    expected(is_pd, bits, src1_low, src1_high, src2_low, src2_high, imm);
                let mut state = state_with(0);
                {
                    let sse = state.sse.as_mut().unwrap();
                    sse.xmm[1] = first_low;
                    sse.ymm_hi[1] = first_high;
                    sse.xmm[2] = second_low;
                    sse.ymm_hi[2] = second_high;
                }
                let mut memory = Ram::new(CODE, &code);
                execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
                let sse = state.sse.as_ref().unwrap();
                assert_eq!(sse.xmm[usize::from(destination)], want_low, "{code:02x?}");
                assert_eq!(
                    sse.ymm_hi[usize::from(destination)],
                    want_high,
                    "{code:02x?}"
                );
            }
        }
    }

    // VEX.R/B extend destination and r/m; vvvv carries SRC1.
    for (pp, kind) in [
        (0u8, long_decode::SseLogicPermuteKind::Shufps),
        (1u8, long_decode::SseLogicPermuteKind::Shufpd),
    ] {
        let code = [0xc4, 0x01, 0x24 | pp, 0xc6, 0xca, 0xe1]; // ymm9, ymm11, ymm10
        let decoded =
            long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                .unwrap();
        assert!(
            matches!(decoded.operation, Operation::VexLogicPermute { kind: actual, bits: 256, destination: 9, src1: 11, source: Sse3Source::Register(10), immediate: 0xe1 } if actual == kind),
            "{code:02x?}: {:?}",
            decoded.operation
        );
        let first_low = lane(0x1010_2020);
        let first_high = lane(0x3030_4040);
        let second_low = lane(0x5050_6060);
        let second_high = lane(0x7070_8080);
        let (want_low, want_high) = expected(
            pp == 1,
            256,
            first_low,
            first_high,
            second_low,
            second_high,
            0xe1,
        );
        let mut state = state_with(0);
        {
            let sse = state.sse.as_mut().unwrap();
            sse.xmm[11] = first_low;
            sse.ymm_hi[11] = first_high;
            sse.xmm[10] = second_low;
            sse.ymm_hi[10] = second_high;
        }
        let mut memory = Ram::new(CODE, &code);
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        let sse = state.sse.as_ref().unwrap();
        assert_eq!(sse.xmm[9], want_low, "{code:02x?}");
        assert_eq!(sse.ymm_hi[9], want_high, "{code:02x?}");
    }

    // The encoded XMM/YMM memory source is unaligned and reads exactly one or
    // two chunks. Different high-lane selectors detect cross-lane mistakes.
    for (is_pd, pp) in [(false, 0u8), (true, 1u8)] {
        for wide in [false, true] {
            let bits = if wide { 256 } else { 128 };
            for w in [false, true] {
                let imm = 0xe1;
                let p1 = 0x70 | (u8::from(wide) << 2) | (u8::from(w) << 7) | pp;
                let code = [0xc4, 0xe1, p1, 0xc6, 0x00, imm]; // XMM/YMM0, XMM/YMM1, [RAX]
                let address = DATA + 5;
                let mem_low = lane(0x0123_4567);
                let mem_high = lane(0x89ab_cdef);
                let mut data = vec![0xcc; 64];
                data[..16].copy_from_slice(&mem_low);
                data[16..32].copy_from_slice(&mem_high);
                let mut memory = LogicTraceMemory {
                    code: code.to_vec(),
                    data_base: address,
                    data,
                    reads: Vec::new(),
                    fail_at: None,
                };
                let mut state = state_with(0);
                state.gpr[Register::Rax as usize] = address;
                {
                    let sse = state.sse.as_mut().unwrap();
                    sse.xmm[1] = first_low;
                    sse.ymm_hi[1] = first_high;
                }
                let (want_low, want_high) =
                    expected(is_pd, bits, first_low, first_high, mem_low, mem_high, imm);
                execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
                assert_eq!(
                    memory.reads,
                    if wide {
                        vec![(address, 16), (address + 16, 16)]
                    } else {
                        vec![(address, 16)]
                    },
                    "{code:02x?}: exact unaligned memory width"
                );
                let sse = state.sse.as_ref().unwrap();
                assert_eq!(sse.xmm[0], want_low, "{code:02x?}");
                assert_eq!(sse.ymm_hi[0], want_high, "{code:02x?}");
            }
        }
    }

    // Page-crossing source faults leave destination/RIP and all other state
    // unchanged; L=1 is allowed to complete its low chunk before high faults.
    for pp in [0u8, 1u8] {
        for wide in [false, true] {
            let p1 = 0x70 | (u8::from(wide) << 2) | pp;
            let code = [0xc4, 0xe1, p1, 0xc6, 0x00, 0xe1];
            let address = DATA + if wide { 0xff0 } else { 0xff1 };
            let mut memory = LogicTraceMemory {
                code: code.to_vec(),
                data_base: DATA,
                data: vec![0x5a; 0x2000],
                reads: Vec::new(),
                fail_at: Some(DATA + 0x1000),
            };
            let mut state = state_with(0);
            state.rip = CODE;
            state.gpr[Register::Rax as usize] = address;
            state.sse.as_mut().unwrap().xmm[0] = [0xa5; 16];
            state.sse.as_mut().unwrap().ymm_hi[0] = [0x5a; 16];
            let before = state.clone();
            let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
            assert!(
                matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 14),
                "{code:02x?}: {outcome:?}"
            );
            assert_eq!(state, before, "{code:02x?}");
            assert_eq!(
                memory.reads,
                if wide {
                    vec![(address, 16), (address + 16, 16)]
                } else {
                    vec![(address, 16)]
                },
                "{code:02x?}: page-fault read sequence"
            );
        }
    }

    // The complete m256 range is checked before its low lane is read. A
    // canonical-hole end is guest #GP; a range past u64 stays the established
    // diagnostic AddressOverflow rather than wrapping to address zero.
    for (pp, address, overflow) in [
        (0u8, 0x0000_7fff_ffff_fff0, false),
        (1u8, 0x0000_7fff_ffff_fff0, false),
        (0u8, 0xffff_ffff_ffff_fff0, true),
        (1u8, 0xffff_ffff_ffff_fff0, true),
    ] {
        let code = [0xc4, 0xe1, 0x74 | pp, 0xc6, 0x00, 0xe1];
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: DATA,
            data: vec![0x5a; 64],
            reads: Vec::new(),
            fail_at: None,
        };
        let mut state = state_with(0);
        state.rip = CODE;
        state.gpr[Register::Rax as usize] = address;
        state.sse.as_mut().unwrap().xmm[0] = [0xa5; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0x5a; 16];
        let before = state.clone();
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default());
        if overflow {
            assert!(
                matches!(outcome, Err(MemoryError::AddressOverflow { address: actual, length: 32 }) if actual == address),
                "{code:02x?} RAX={address:#018x}: {outcome:?}"
            );
        } else {
            assert!(
                matches!(outcome, Ok(StepOutcome::Fault(ref fault)) if fault.vector == 13),
                "{code:02x?} RAX={address:#018x}: {outcome:?}"
            );
        }
        assert_eq!(state, before, "{code:02x?} RAX={address:#018x}");
        assert!(
            memory.reads.is_empty(),
            "{code:02x?} RAX={address:#018x}: full-span rejection before read"
        );
    }

    // Unsupported map/mandatory-prefix combinations fault before operand reads.
    for code in [
        [0xc4, 0xe1, 0x72, 0xc6, 0x00, 0x5a], // F3 map1 C6: no VSHUF form
        [0xc4, 0xe1, 0x73, 0xc6, 0x00, 0x5a], // F2 map1 C6: no VSHUF form
        [0xc4, 0xe0, 0x70, 0xc6, 0x00, 0x5a], // reserved VEX map 0
    ] {
        assert!(
            matches!(
                long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default()),
                Err(long_decode::DecodeError::Invalid { .. })
            ),
            "{code:02x?}"
        );
        let mut state = state_with(0);
        state.gpr[Register::Rax as usize] = u64::MAX;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(&code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6),
            "{code:02x?}: {outcome:?}"
        );
        assert_eq!(state, before, "{code:02x?}");
        assert!(memory.reads.is_empty(), "{code:02x?}: no operand read");
        assert!(memory.writes.is_empty(), "{code:02x?}: no operand write");
    }

    // A valid L=1 memory encoding is rejected by XCR0 before [RAX] is read.
    for (opcode, pp) in [(0xc6, 0u8), (0xc6, 1u8)] {
        let code = [0xc4, 0xe1, 0x74 | pp, opcode, 0x00, 0xff];
        let mut state = state_with(0);
        state.xcr0 = Some(0b011); // SSE enabled, YMM state disabled.
        state.gpr[Register::Rax as usize] = u64::MAX;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(&code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6),
            "{code:02x?}: {outcome:?}"
        );
        assert_eq!(state, before, "{code:02x?}");
        assert!(memory.reads.is_empty(), "{code:02x?}: XCR0 no-read gate");
    }
}

#[test]
fn vex_bitwise_logic_forms_decode_and_execute_ps_pd_wig_and_lane_widths() {
    for (opcode, pp, kind) in [
        (0x54, 0, long_decode::SseLogicPermuteKind::And),
        (0x55, 0, long_decode::SseLogicPermuteKind::Andn),
        (0x56, 0, long_decode::SseLogicPermuteKind::Or),
        (0x57, 0, long_decode::SseLogicPermuteKind::Xor),
        (0x54, 1, long_decode::SseLogicPermuteKind::And),
        (0x55, 1, long_decode::SseLogicPermuteKind::Andn),
        (0x56, 1, long_decode::SseLogicPermuteKind::Or),
        (0x57, 1, long_decode::SseLogicPermuteKind::Xor),
    ] {
        for wide in [false, true] {
            for w in [false, true] {
                let p1 = 0x70 | (u8::from(wide) << 2) | pp | (u8::from(w) << 7);
                let code = [0xc4, 0xe1, p1, opcode, 0xc2]; // dst xmm0, src1 xmm1, src2 xmm2
                let decoded =
                    long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                        .unwrap();
                assert!(
                    matches!(
                        decoded.operation,
                        Operation::VexLogicPermute {
                            kind: decoded_kind,
                            bits,
                            destination: 0,
                            src1: 1,
                            source: Sse3Source::Register(2),
                            immediate: 0,
                        } if decoded_kind == kind && bits == if wide { 256 } else { 128 }
                    ),
                    "{code:02x?}: {decoded:?}"
                );

                let mut state = state_with(CR4_OSXSAVE);
                state.rflags = 0x8d7;
                {
                    let sse = state.sse.as_mut().unwrap();
                    sse.xmm[0] = [0x5a; 16];
                    sse.ymm_hi[0] = [0xa5; 16];
                    sse.xmm[1] = [0xf0; 16];
                    sse.xmm[2] = [0xcc; 16];
                    sse.ymm_hi[1] = [0x0f; 16];
                    sse.ymm_hi[2] = [0xaa; 16];
                }
                let mxcsr_before = state.sse.as_ref().unwrap().mxcsr;
                let flags_before = state.rflags;
                let mut memory = Ram::new(CODE, &code);
                let outcome =
                    execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
                assert!(
                    matches!(outcome, StepOutcome::Advanced),
                    "{code:02x?}: {outcome:?}"
                );
                let expected = match kind {
                    long_decode::SseLogicPermuteKind::And => 0xc0,
                    long_decode::SseLogicPermuteKind::Andn => 0x0c,
                    long_decode::SseLogicPermuteKind::Or => 0xfc,
                    long_decode::SseLogicPermuteKind::Xor => 0x3c,
                    _ => unreachable!(),
                };
                let expected_hi = match kind {
                    long_decode::SseLogicPermuteKind::And => 0x0a,
                    long_decode::SseLogicPermuteKind::Andn => 0xa0,
                    long_decode::SseLogicPermuteKind::Or => 0xaf,
                    long_decode::SseLogicPermuteKind::Xor => 0xa5,
                    _ => unreachable!(),
                };
                let sse = state.sse.as_ref().unwrap();
                assert_eq!(sse.xmm[0], [expected; 16], "{code:02x?}");
                assert_eq!(
                    sse.ymm_hi[0],
                    if wide { [expected_hi; 16] } else { [0; 16] },
                    "{code:02x?}"
                );
                assert_eq!(sse.mxcsr, mxcsr_before, "logic must not touch MXCSR");
                assert_eq!(state.rflags, flags_before, "logic must not touch EFLAGS");
            }
        }
    }

    // Destination aliases src2; ANDN must still compute ~src1 & old-destination.
    let code = [0xc4, 0xe1, 0x70, 0x55, 0xc0];
    let mut alias = state_with(CR4_OSXSAVE);
    alias.sse.as_mut().unwrap().xmm[0] = [0xaa; 16];
    alias.sse.as_mut().unwrap().xmm[1] = [0x0f; 16];
    let mut memory = Ram::new(CODE, &code);
    assert!(matches!(
        execute::step(&mut alias, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(alias.sse.as_ref().unwrap().xmm[0], [0xa0; 16]);
    assert_eq!(alias.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
}

#[test]
fn vex_immediate_blends_exhaust_selectors_and_preserve_operand_order() {
    use long_decode::VexCrossKind as Kind;

    for (opcode, kind, element_bytes) in
        [(0x0c, Kind::Blendps, 4usize), (0x0d, Kind::Blendpd, 8usize)]
    {
        let mut src1 = [0u8; 32];
        let mut src2 = [0u8; 32];
        for lane in 0..32 / element_bytes {
            for byte in 0..element_bytes {
                src1[lane * element_bytes + byte] = 0x10 + lane as u8;
                src2[lane * element_bytes + byte] = 0x80 + lane as u8;
            }
        }
        for wide in [false, true] {
            for w in [false, true] {
                let p1 = 0x70 | (u8::from(wide) << 2) | 1 | (u8::from(w) << 7);
                let mut code = [0xc4, 0xe3, p1, opcode, 0xc2, 0];
                let mut memory = Ram::new(CODE, &code);
                let lane_count = if wide {
                    32 / element_bytes
                } else {
                    16 / element_bytes
                };
                for immediate in 0..=u8::MAX {
                    code[5] = immediate;
                    memory.bytes[CODE as usize..CODE as usize + code.len()].copy_from_slice(&code);
                    let mut state = state_with(CR4_OSXSAVE);
                    state.rflags = 0x8d7;
                    {
                        let sse = state.sse.as_mut().unwrap();
                        sse.xmm[0] = [0xcc; 16];
                        sse.ymm_hi[0] = [0xdd; 16];
                        sse.xmm[1].copy_from_slice(&src1[..16]);
                        sse.xmm[2].copy_from_slice(&src2[..16]);
                        sse.ymm_hi[1].copy_from_slice(&src1[16..]);
                        sse.ymm_hi[2].copy_from_slice(&src2[16..]);
                    }
                    let mxcsr_before = state.sse.as_ref().unwrap().mxcsr;
                    let flags_before = state.rflags;
                    let outcome =
                        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
                    assert!(matches!(outcome, StepOutcome::Advanced), "{code:02x?}");
                    let sse = state.sse.as_ref().unwrap();
                    assert_eq!(sse.mxcsr, mxcsr_before);
                    assert_eq!(state.rflags, flags_before);
                    assert_eq!(
                        sse.ymm_hi[0],
                        if wide {
                            expected_blend_lane_bytes(
                                &src1[16..],
                                &src2[16..],
                                immediate >> (16 / element_bytes),
                                16,
                                element_bytes,
                            )
                        } else {
                            [0; 16]
                        }
                    );
                    assert_eq!(
                        sse.xmm[0],
                        expected_blend_lane_bytes(
                            &src1[..16],
                            &src2[..16],
                            immediate,
                            16,
                            element_bytes
                        ),
                        "opcode={opcode:02x} wide={wide} w={w} imm={immediate:02x}"
                    );

                    let decoded = long_decode::decode(
                        &mut Ram::new(CODE, &code),
                        CODE,
                        AccessContext::default(),
                    )
                    .unwrap();
                    assert!(
                        matches!(decoded.operation, Operation::VexCross { kind: decoded_kind, bits, immediate: imm, src1: 1, destination: 0, source: Sse3Source::Register(2) } if decoded_kind == kind && bits == if wide { 256 } else { 128 } && imm == immediate)
                    );
                    assert_eq!(
                        lane_count,
                        if wide {
                            32 / element_bytes
                        } else {
                            16 / element_bytes
                        }
                    );
                }
            }
        }
    }

    // Both destructive-looking aliases are legal with the three-operand VEX form.
    let alias_src1 = [0x31; 16];
    let alias_src2 = [0x72; 16];
    for (p1, modrm, destination_aliases_src2) in [(0x79, 0xc2, false), (0x71, 0xc0, true)] {
        let code = [0xc4, 0xe3, p1, 0x0c, modrm, 0b1010];
        let mut state = state_with(CR4_OSXSAVE);
        state.sse.as_mut().unwrap().xmm[1].copy_from_slice(&alias_src1);
        if destination_aliases_src2 {
            state.sse.as_mut().unwrap().xmm[0].copy_from_slice(&alias_src2);
        } else {
            state.sse.as_mut().unwrap().xmm[0].copy_from_slice(&alias_src1);
            state.sse.as_mut().unwrap().xmm[2].copy_from_slice(&alias_src2);
        }
        let mut memory = Ram::new(CODE, &code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(
            state.sse.as_ref().unwrap().xmm[0],
            expected_blend_lane_bytes(&alias_src1, &alias_src2, 0b1010, 16, 4)
        );
    }
}

fn expected_blend_lane_bytes(
    src1: &[u8],
    src2: &[u8],
    immediate: u8,
    vector_bytes: usize,
    element_bytes: usize,
) -> [u8; 16] {
    let mut output = [0; 16];
    for lane in 0..vector_bytes / element_bytes {
        let source = if immediate & (1 << lane) != 0 {
            src2
        } else {
            src1
        };
        output[lane * element_bytes..(lane + 1) * element_bytes]
            .copy_from_slice(&source[lane * element_bytes..(lane + 1) * element_bytes]);
    }
    output
}

#[test]
fn vex_immediate_blends_memory_are_unaligned_exact_and_fault_atomic() {
    for (opcode, element_bytes) in [(0x0c, 4usize), (0x0d, 8usize)] {
        for wide in [false, true] {
            let vector_bytes = if wide { 32 } else { 16 };
            let address = DATA + 1;
            let code = [
                0xc4,
                0xe3,
                0x71 | (u8::from(wide) << 2),
                opcode,
                0x00,
                0b1010_0101,
            ];
            let data = (0..vector_bytes)
                .map(|n| 0xa0 + n as u8)
                .collect::<Vec<_>>();
            let mut state = state_with(CR4_OSXSAVE);
            state.gpr[Register::Rax as usize] = address;
            state.sse.as_mut().unwrap().xmm[0] = [0x55; 16];
            state.sse.as_mut().unwrap().xmm[1] = [0x11; 16];
            state.sse.as_mut().unwrap().ymm_hi[1] = [0x22; 16];
            let src1 = [
                state.sse.as_ref().unwrap().xmm[1],
                state.sse.as_ref().unwrap().ymm_hi[1],
            ]
            .concat();
            let flags_before = state.rflags;
            let mxcsr_before = state.sse.as_ref().unwrap().mxcsr;
            let mut memory = LogicTraceMemory {
                code: code.to_vec(),
                data_base: address,
                data: data.clone(),
                reads: Vec::new(),
                fail_at: None,
            };
            assert!(matches!(
                execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                StepOutcome::Advanced
            ));
            assert_eq!(
                memory.reads,
                if wide {
                    vec![(address, 16), (address + 16, 16)]
                } else {
                    vec![(address, 16)]
                }
            );
            assert_eq!(
                state.sse.as_ref().unwrap().xmm[0],
                expected_blend_lane_bytes(&src1[..16], &data[..16], code[5], 16, element_bytes)
            );
            assert_eq!(
                state.sse.as_ref().unwrap().ymm_hi[0],
                if wide {
                    expected_blend_lane_bytes(
                        &src1[16..],
                        &data[16..],
                        code[5] >> (16 / element_bytes),
                        16,
                        element_bytes,
                    )
                } else {
                    [0; 16]
                }
            );
            assert_eq!(state.sse.as_ref().unwrap().mxcsr, mxcsr_before);
            assert_eq!(state.rflags, flags_before);

            let mut fault_state = state_with(CR4_OSXSAVE);
            fault_state.gpr[Register::Rax as usize] = address;
            fault_state.sse.as_mut().unwrap().xmm[0] = [0x33; 16];
            fault_state.sse.as_mut().unwrap().ymm_hi[0] = [0x44; 16];
            let before = fault_state.clone();
            let fault_address = address + vector_bytes as u64 - 1;
            let mut fault_memory = LogicTraceMemory {
                code: code.to_vec(),
                data_base: address,
                data,
                reads: Vec::new(),
                fail_at: Some(fault_address),
            };
            let outcome = execute::step(
                &mut fault_state,
                &mut fault_memory,
                AccessContext::default(),
            )
            .unwrap();
            assert!(
                matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 14 && fault.linear_address == Some(fault_address))
            );
            assert_eq!(
                fault_memory.reads,
                if wide {
                    vec![(address, 16), (address + 16, 16)]
                } else {
                    vec![(address, 16)]
                }
            );
            assert_eq!(fault_state.sse, before.sse);
            assert_eq!(fault_state.rip, before.rip);
        }
    }
}

#[test]
fn vex_immediate_blends_invalid_pp_and_xcr0_gate_before_memory_access() {
    const CR4_BASE: u64 = 1 << 5;
    for opcode in [0x0c, 0x0d] {
        for pp in [0u8, 2, 3] {
            let code = [0xc4, 0xe3, 0x70 | pp, opcode, 0x00, 0xff];
            assert!(
                matches!(
                    long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default()),
                    Err(long_decode::DecodeError::Invalid { .. })
                ),
                "{code:02x?}"
            );
            let mut state = LongModeState::default();
            state.rip = CODE;
            state.activity = Some(od_isa::CpuActivity::Running);
            state.sti_shadow = Some(od_isa::StiShadow::Clear);
            state.cr4 = Some(CR4_BASE | CR4_OSFXSR | CR4_OSXSAVE);
            state.xcr0 = Some(0b111);
            state.sse = Some(SseState {
                xmm: [[0x5a; 16]; 16],
                ymm_hi: [[0xa5; 16]; 16],
                mxcsr: 0x1f80,
            });
            let before = state.clone();
            let mut memory = VexAdmissionMemory::new(&code);
            let result = execute::run_with_cpuid_profile(
                &mut state,
                &mut memory,
                execute::RunConfig {
                    instruction_budget: 1,
                    stop_rip: None,
                    context: AccessContext::default(),
                },
                &od_isa::cpuid::CpuidProfile::OdX8664V2Windows,
                || false,
            );
            assert!(
                matches!(result.exit, execute::RunExit::Fault(ref fault) if fault.vector == 6),
                "{code:02x?}: {result:?}"
            );
            assert_eq!(result.instructions_executed, 0);
            assert_eq!(state, before);
            assert!(memory.reads.is_empty());
            assert!(memory.writes.is_empty());
        }

        let code = [0xc4, 0xe3, 0x75, opcode, 0x00, 0xff];
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b011);
        state.gpr[Register::Rax as usize] = DATA;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(&code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());
        assert!(memory.writes.is_empty());
    }
}

#[test]
fn vex_variable_blends_exhaust_mask_registers_and_ignored_imm_nibble() {
    use long_decode::VexCrossKind as Kind;

    for (opcode, kind, element_bytes) in [
        (0x4a, Kind::Blendvps, 4usize),
        (0x4b, Kind::Blendvpd, 8usize),
    ] {
        for wide in [false, true] {
            let vector_bytes = if wide { 32 } else { 16 };
            for mask_register in 0..16u8 {
                for ignored_low_nibble in 0..16u8 {
                    let immediate = (mask_register << 4) | ignored_low_nibble;
                    let code = [
                        0xc4,
                        0xe3,
                        0x71 | (u8::from(wide) << 2),
                        opcode,
                        0xc2,
                        immediate,
                    ];
                    let mut state = state_with(CR4_OSXSAVE);
                    for byte in 0..32 {
                        state.sse.as_mut().unwrap().xmm[1][byte % 16] = 0x10 + byte as u8;
                        state.sse.as_mut().unwrap().xmm[2][byte % 16] = 0x80 + byte as u8;
                        state.sse.as_mut().unwrap().ymm_hi[1][byte % 16] = 0x10 + byte as u8;
                        state.sse.as_mut().unwrap().ymm_hi[2][byte % 16] = 0x80 + byte as u8;
                    }
                    {
                        let sse = state.sse.as_mut().unwrap();
                        for lane in 0..vector_bytes / element_bytes {
                            let selected = (usize::from(mask_register) + lane) & 1 != 0;
                            let start = lane * element_bytes;
                            let high = start + element_bytes - 1;
                            if wide && start >= 16 {
                                if selected {
                                    sse.ymm_hi[usize::from(mask_register)][high - 16] |= 0x80;
                                }
                            } else if selected {
                                sse.xmm[usize::from(mask_register)][high] |= 0x80;
                            }
                        }
                    }
                    let src1 = [
                        state.sse.as_ref().unwrap().xmm[1],
                        state.sse.as_ref().unwrap().ymm_hi[1],
                    ]
                    .concat();
                    let src2 = [
                        state.sse.as_ref().unwrap().xmm[2],
                        state.sse.as_ref().unwrap().ymm_hi[2],
                    ]
                    .concat();
                    let mask = [
                        state.sse.as_ref().unwrap().xmm[usize::from(mask_register)],
                        state.sse.as_ref().unwrap().ymm_hi[usize::from(mask_register)],
                    ]
                    .concat();
                    let mxcsr_before = state.sse.as_ref().unwrap().mxcsr;
                    let flags_before = state.rflags;
                    let mut memory = Ram::new(CODE, &code);
                    assert!(matches!(
                        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                        StepOutcome::Advanced
                    ));
                    let sse = state.sse.as_ref().unwrap();
                    assert_eq!(
                        sse.xmm[0],
                        expected_variable_blend_lane_bytes(
                            &src1[..16],
                            &src2[..16],
                            &mask[..16],
                            16,
                            element_bytes
                        ),
                        "opcode={opcode:02x} L={wide} imm={immediate:02x}"
                    );
                    assert_eq!(
                        sse.ymm_hi[0],
                        if wide {
                            expected_variable_blend_lane_bytes(
                                &src1[16..],
                                &src2[16..],
                                &mask[16..],
                                16,
                                element_bytes,
                            )
                        } else {
                            [0; 16]
                        },
                        "opcode={opcode:02x} L={wide} imm={immediate:02x}"
                    );
                    assert_eq!(sse.mxcsr, mxcsr_before);
                    assert_eq!(state.rflags, flags_before);
                    let decoded = long_decode::decode(
                        &mut Ram::new(CODE, &code),
                        CODE,
                        AccessContext::default(),
                    )
                    .unwrap();
                    assert!(matches!(
                        decoded.operation,
                        Operation::VexCross {
                            kind: decoded_kind,
                            bits,
                            immediate: imm,
                            src1: 1,
                            destination: 0,
                            source: Sse3Source::Register(2),
                        } if decoded_kind == kind && bits == if wide { 256 } else { 128 } && imm == immediate
                    ));
                }
            }
        }
    }

    // Destination may alias either data source; inputs are sampled before commit.
    for (p1, modrm, dest_is_masked_src2) in [(0x79, 0xc2, false), (0x71, 0xc0, true)] {
        for opcode in [0x4a, 0x4b] {
            let code = [0xc4, 0xe3, p1, opcode, modrm, 0x3f];
            let mut state = state_with(CR4_OSXSAVE);
            let sse = state.sse.as_mut().unwrap();
            sse.xmm[1] = [0x12; 16];
            sse.xmm[2] = [0x84; 16];
            sse.xmm[0] = if dest_is_masked_src2 {
                [0x84; 16]
            } else {
                [0x12; 16]
            };
            sse.xmm[3] = [0x80; 16];
            let (src1, src2) = if dest_is_masked_src2 {
                (sse.xmm[1], sse.xmm[0])
            } else {
                (sse.xmm[0], sse.xmm[2])
            };
            let expected = expected_variable_blend_lane_bytes(
                &src1,
                &src2,
                &sse.xmm[3],
                16,
                if opcode == 0x4a { 4 } else { 8 },
            );
            let mut memory = Ram::new(CODE, &code);
            assert!(matches!(
                execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                StepOutcome::Advanced
            ));
            assert_eq!(state.sse.as_ref().unwrap().xmm[0], expected);
        }
    }
}

fn expected_variable_blend_lane_bytes(
    src1: &[u8],
    src2: &[u8],
    mask: &[u8],
    vector_bytes: usize,
    element_bytes: usize,
) -> [u8; 16] {
    let mut output = [0; 16];
    for lane in 0..vector_bytes / element_bytes {
        let start = lane * element_bytes;
        let source = if mask[start + element_bytes - 1] & 0x80 != 0 {
            src2
        } else {
            src1
        };
        output[start..start + element_bytes].copy_from_slice(&source[start..start + element_bytes]);
    }
    output
}

#[test]
fn vex_variable_blends_memory_are_unaligned_exact_and_fault_atomic() {
    for (opcode, element_bytes) in [(0x4a, 4usize), (0x4b, 8usize)] {
        for wide in [false, true] {
            let vector_bytes = if wide { 32 } else { 16 };
            let address = DATA + 1;
            let code = [0xc4, 0xe3, 0x71 | (u8::from(wide) << 2), opcode, 0x00, 0xaf];
            let data = (0..vector_bytes)
                .map(|n| 0xa0 + n as u8)
                .collect::<Vec<_>>();
            let mut state = state_with(CR4_OSXSAVE);
            state.gpr[Register::Rax as usize] = address;
            state.sse.as_mut().unwrap().xmm[0] = [0x55; 16];
            state.sse.as_mut().unwrap().xmm[1] = [0x11; 16];
            state.sse.as_mut().unwrap().ymm_hi[1] = [0x22; 16];
            state.sse.as_mut().unwrap().xmm[10] = [0; 16];
            state.sse.as_mut().unwrap().ymm_hi[10] = [0; 16];
            for lane in 0..vector_bytes / element_bytes {
                if lane % 2 == 1 {
                    let offset = lane * element_bytes;
                    if offset >= 16 {
                        state.sse.as_mut().unwrap().ymm_hi[10][offset - 16 + element_bytes - 1] =
                            0x80;
                    } else {
                        state.sse.as_mut().unwrap().xmm[10][offset + element_bytes - 1] = 0x80;
                    }
                }
            }
            let src1 = [
                state.sse.as_ref().unwrap().xmm[1],
                state.sse.as_ref().unwrap().ymm_hi[1],
            ]
            .concat();
            let mask = [
                state.sse.as_ref().unwrap().xmm[10],
                state.sse.as_ref().unwrap().ymm_hi[10],
            ]
            .concat();
            let flags_before = state.rflags;
            let mxcsr_before = state.sse.as_ref().unwrap().mxcsr;
            let mut memory = LogicTraceMemory {
                code: code.to_vec(),
                data_base: address,
                data: data.clone(),
                reads: Vec::new(),
                fail_at: None,
            };
            assert!(matches!(
                execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                StepOutcome::Advanced
            ));
            assert_eq!(
                memory.reads,
                if wide {
                    vec![(address, 16), (address + 16, 16)]
                } else {
                    vec![(address, 16)]
                }
            );
            assert_eq!(
                state.sse.as_ref().unwrap().xmm[0],
                expected_variable_blend_lane_bytes(
                    &src1[..16],
                    &data[..16],
                    &mask[..16],
                    16,
                    element_bytes
                )
            );
            assert_eq!(
                state.sse.as_ref().unwrap().ymm_hi[0],
                if wide {
                    expected_variable_blend_lane_bytes(
                        &src1[16..],
                        &data[16..],
                        &mask[16..],
                        16,
                        element_bytes,
                    )
                } else {
                    [0; 16]
                }
            );
            assert_eq!(state.sse.as_ref().unwrap().mxcsr, mxcsr_before);
            assert_eq!(state.rflags, flags_before);

            let mut fault_state = state_with(CR4_OSXSAVE);
            fault_state.gpr[Register::Rax as usize] = address;
            fault_state.sse.as_mut().unwrap().xmm[0] = [0x33; 16];
            fault_state.sse.as_mut().unwrap().ymm_hi[0] = [0x44; 16];
            let before = fault_state.clone();
            let fault_address = address + vector_bytes as u64 - 1;
            let mut fault_memory = LogicTraceMemory {
                code: code.to_vec(),
                data_base: address,
                data,
                reads: Vec::new(),
                fail_at: Some(fault_address),
            };
            let outcome = execute::step(
                &mut fault_state,
                &mut fault_memory,
                AccessContext::default(),
            )
            .unwrap();
            assert!(
                matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 14 && fault.linear_address == Some(fault_address))
            );
            assert_eq!(fault_state.sse, before.sse);
            assert_eq!(fault_state.rip, before.rip);
            assert_eq!(
                fault_memory.reads,
                if wide {
                    vec![(address, 16), (address + 16, 16)]
                } else {
                    vec![(address, 16)]
                }
            );
        }
    }
}

#[test]
fn vex_variable_blends_reject_bad_w_pp_and_gate_xcr0_before_memory() {
    const CR4_BASE: u64 = 1 << 5;
    for opcode in [0x4a, 0x4b] {
        for pp in [0u8, 2, 3] {
            let code = [0xc4, 0xe3, 0x70 | pp, opcode, 0x00, 0xff];
            assert!(
                matches!(
                    long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default()),
                    Err(long_decode::DecodeError::Invalid { .. })
                ),
                "{code:02x?}"
            );
            let mut state = LongModeState::default();
            state.rip = CODE;
            state.activity = Some(od_isa::CpuActivity::Running);
            state.sti_shadow = Some(od_isa::StiShadow::Clear);
            state.cr4 = Some(CR4_BASE | CR4_OSFXSR | CR4_OSXSAVE);
            state.xcr0 = Some(0b111);
            state.sse = Some(SseState {
                xmm: [[0x5a; 16]; 16],
                ymm_hi: [[0xa5; 16]; 16],
                mxcsr: 0x1f80,
            });
            let before = state.clone();
            let mut memory = VexAdmissionMemory::new(&code);
            let result = execute::run_with_cpuid_profile(
                &mut state,
                &mut memory,
                execute::RunConfig {
                    instruction_budget: 1,
                    stop_rip: None,
                    context: AccessContext::default(),
                },
                &od_isa::cpuid::CpuidProfile::OdX8664V2Windows,
                || false,
            );
            assert!(
                matches!(result.exit, execute::RunExit::Fault(ref fault) if fault.vector == 6),
                "{code:02x?}: {result:?}"
            );
            assert_eq!(result.instructions_executed, 0);
            assert_eq!(state, before);
            assert!(memory.reads.is_empty());
            assert!(memory.writes.is_empty());
        }

        let code = [0xc4, 0xe3, 0xf1, opcode, 0x00, 0xff];
        assert!(
            matches!(
                long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default()),
                Err(long_decode::DecodeError::Invalid { .. })
            ),
            "{code:02x?}"
        );
        let mut invalid_w_state = LongModeState::default();
        invalid_w_state.rip = CODE;
        invalid_w_state.activity = Some(od_isa::CpuActivity::Running);
        invalid_w_state.sti_shadow = Some(od_isa::StiShadow::Clear);
        invalid_w_state.cr4 = Some(CR4_BASE | CR4_OSFXSR | CR4_OSXSAVE);
        invalid_w_state.xcr0 = Some(0b111);
        invalid_w_state.sse = Some(SseState {
            xmm: [[0x5a; 16]; 16],
            ymm_hi: [[0xa5; 16]; 16],
            mxcsr: 0x1f80,
        });
        let invalid_w_before = invalid_w_state.clone();
        let mut invalid_w_memory = VexAdmissionMemory::new(&code);
        let invalid_w_result = execute::run_with_cpuid_profile(
            &mut invalid_w_state,
            &mut invalid_w_memory,
            execute::RunConfig {
                instruction_budget: 1,
                stop_rip: None,
                context: AccessContext::default(),
            },
            &od_isa::cpuid::CpuidProfile::OdX8664V2Windows,
            || false,
        );
        assert!(
            matches!(invalid_w_result.exit, execute::RunExit::Fault(ref fault) if fault.vector == 6)
        );
        assert_eq!(invalid_w_result.instructions_executed, 0);
        assert_eq!(invalid_w_state, invalid_w_before);
        assert!(invalid_w_memory.reads.is_empty());
        assert!(invalid_w_memory.writes.is_empty());

        let code = [0xc4, 0xe3, 0x75, opcode, 0x00, 0xff];
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b011);
        state.gpr[Register::Rax as usize] = DATA;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(&code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());
        assert!(memory.writes.is_empty());
    }
}

#[test]
fn vex_vptest_sets_only_cf_zf_for_all_results_and_widths() {
    const STATUS_FLAGS: u64 = (1 << 0) | (1 << 2) | (1 << 4) | (1 << 6) | (1 << 7) | (1 << 11);
    for wide in [false, true] {
        for w in [false, true] {
            for (want_cf, want_zf, src1_byte, src2_byte) in [
                (true, true, 0x00, 0x00),
                (true, false, 0xff, 0xff),
                (false, true, 0x00, 0xff),
                (false, false, 0x55, 0xff),
            ] {
                let p1 = 0x79 | (u8::from(wide) << 2) | (u8::from(w) << 7);
                let code = [0xc4, 0xe2, p1, 0x17, 0xc2]; // vptest xmm/ymm0, xmm/ymm2
                let mut state = state_with(CR4_OSXSAVE);
                state.rflags = 0x8d7;
                state.sse.as_mut().unwrap().xmm[0] = [src1_byte; 16];
                state.sse.as_mut().unwrap().ymm_hi[0] = [src1_byte; 16];
                state.sse.as_mut().unwrap().xmm[2] = [src2_byte; 16];
                state.sse.as_mut().unwrap().ymm_hi[2] = [src2_byte; 16];
                let before_sse = state.sse.clone();
                let unrelated_before = state.rflags & !STATUS_FLAGS;
                let mut memory = Ram::new(CODE, &code);
                assert!(matches!(
                    execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                    StepOutcome::Advanced
                ));
                let expected_status =
                    (if want_cf { 1 } else { 0 }) | (if want_zf { 1 << 6 } else { 0 });
                assert_eq!(state.rflags & STATUS_FLAGS, expected_status);
                assert_eq!(state.rflags & !STATUS_FLAGS, unrelated_before);
                assert_eq!(state.sse, before_sse);
                assert_eq!(state.rip, CODE + code.len() as u64);
                let decoded =
                    long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                        .unwrap();
                assert!(matches!(
                    decoded.operation,
                    Operation::VexCross {
                        kind: long_decode::VexCrossKind::Vptest,
                        bits,
                        src1: 0,
                        destination: 0,
                        source: Sse3Source::Register(2),
                        ..
                    } if bits == if wide { 256 } else { 128 }
                ));
            }
        }

        // r/m may alias ModRM.reg, so both logical inputs are the same vector.
        let p1 = 0x79 | (u8::from(wide) << 2);
        let code = [0xc4, 0xe2, p1, 0x17, 0xc0];
        let mut state = state_with(CR4_OSXSAVE);
        state.rflags = 0x8d7;
        state.sse.as_mut().unwrap().xmm[0] = [0x55; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0xaa; 16];
        let before_sse = state.sse.clone();
        let mut memory = Ram::new(CODE, &code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(state.rflags & STATUS_FLAGS, 1);
        assert_eq!(state.sse, before_sse);
    }

    for (src1_high, src2_high, expected_status) in [(0xff, 0xff, 1), (0x00, 0xff, 1 << 6)] {
        let code = [0xc4, 0xe2, 0x7d, 0x17, 0xc2]; // YMM0,YMM2; low half contributes nothing
        let mut state = state_with(CR4_OSXSAVE);
        state.rflags = 0x8d7;
        state.sse.as_mut().unwrap().xmm[0] = [0; 16];
        state.sse.as_mut().unwrap().xmm[2] = [0; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [src1_high; 16];
        state.sse.as_mut().unwrap().ymm_hi[2] = [src2_high; 16];
        let mut memory = Ram::new(CODE, &code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(state.rflags & STATUS_FLAGS, expected_status);
    }
}

#[test]
fn vex_vptest_memory_fault_gate_and_reserved_vvvv_preserve_state() {
    const CR4_BASE: u64 = 1 << 5;
    const STATUS_FLAGS: u64 = (1 << 0) | (1 << 2) | (1 << 4) | (1 << 6) | (1 << 7) | (1 << 11);
    for wide in [false, true] {
        let vector_bytes = if wide { 32 } else { 16 };
        let address = DATA + 1;
        let p1 = 0x79 | (u8::from(wide) << 2);
        let code = [0xc4, 0xe2, p1, 0x17, 0x00]; // vptest xmm/ymm0, [rax]
        let data = vec![0xff; vector_bytes];
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = address;
        state.rflags = 0x8d7;
        state.sse.as_mut().unwrap().xmm[0] = [0; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0; 16];
        let unrelated_before = state.rflags & !STATUS_FLAGS;
        let mxcsr_before = state.sse.as_ref().unwrap().mxcsr;
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: address,
            data: data.clone(),
            reads: Vec::new(),
            fail_at: None,
        };
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(
            memory.reads,
            if wide {
                vec![(address, 16), (address + 16, 16)]
            } else {
                vec![(address, 16)]
            }
        );
        assert_eq!(state.rflags & STATUS_FLAGS, 1 << 6); // A=0, C=1
        assert_eq!(state.rflags & !STATUS_FLAGS, unrelated_before);
        assert_eq!(state.sse.as_ref().unwrap().mxcsr, mxcsr_before);

        let mut fault_state = state_with(CR4_OSXSAVE);
        fault_state.gpr[Register::Rax as usize] = address;
        fault_state.rflags = 0x8d7;
        fault_state.sse.as_mut().unwrap().xmm[0] = [0x55; 16];
        fault_state.sse.as_mut().unwrap().ymm_hi[0] = [0xaa; 16];
        let before = fault_state.clone();
        let fault_address = address + vector_bytes as u64 - 1;
        let mut fault_memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: address,
            data,
            reads: Vec::new(),
            fail_at: Some(fault_address),
        };
        let outcome = execute::step(
            &mut fault_state,
            &mut fault_memory,
            AccessContext::default(),
        )
        .unwrap();
        assert!(
            matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 14 && fault.linear_address == Some(fault_address))
        );
        assert_eq!(
            fault_memory.reads,
            if wide {
                vec![(address, 16), (address + 16, 16)]
            } else {
                vec![(address, 16)]
            }
        );
        assert_eq!(fault_state, before);

        let bad_vvvv = [0xc4, 0xe2, 0x69 | (u8::from(wide) << 2), 0x17, 0x00];
        assert!(matches!(
            long_decode::decode(
                &mut Ram::new(CODE, &bad_vvvv),
                CODE,
                AccessContext::default()
            ),
            Err(long_decode::DecodeError::Invalid { .. })
        ));
        let mut bad_vvvv_state = state_with(CR4_OSXSAVE);
        bad_vvvv_state.rip = CODE;
        bad_vvvv_state.activity = Some(od_isa::CpuActivity::Running);
        bad_vvvv_state.sti_shadow = Some(od_isa::StiShadow::Clear);
        bad_vvvv_state.gpr[Register::Rax as usize] = address;
        let before = bad_vvvv_state.clone();
        let mut bad_vvvv_memory = VexAdmissionMemory::new(&bad_vvvv);
        let result = execute::run_with_cpuid_profile(
            &mut bad_vvvv_state,
            &mut bad_vvvv_memory,
            execute::RunConfig {
                instruction_budget: 1,
                stop_rip: None,
                context: AccessContext::default(),
            },
            &od_isa::cpuid::CpuidProfile::OdX8664V2Windows,
            || false,
        );
        assert!(matches!(result.exit, execute::RunExit::Fault(ref fault) if fault.vector == 6));
        assert_eq!(result.instructions_executed, 0);
        assert_eq!(bad_vvvv_state, before);
        assert!(bad_vvvv_memory.reads.is_empty());

        let mut gated = state_with(CR4_OSXSAVE);
        gated.gpr[Register::Rax as usize] = address;
        gated.xcr0 = Some(0b011);
        let before = gated.clone();
        let mut gated_memory = VexAdmissionMemory::new(&code);
        let outcome =
            execute::step(&mut gated, &mut gated_memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
        assert_eq!(gated, before);
        assert!(gated_memory.reads.is_empty());

        let mut osxsave_off = LongModeState::default();
        osxsave_off.rip = CODE;
        osxsave_off.activity = Some(od_isa::CpuActivity::Running);
        osxsave_off.sti_shadow = Some(od_isa::StiShadow::Clear);
        osxsave_off.cr4 = Some(CR4_BASE | CR4_OSFXSR);
        osxsave_off.xcr0 = Some(0b111);
        osxsave_off.sse = Some(SseState {
            xmm: [[0x5a; 16]; 16],
            ymm_hi: [[0xa5; 16]; 16],
            mxcsr: 0x1f80,
        });
        osxsave_off.gpr[Register::Rax as usize] = address;
        let osxsave_before = osxsave_off.clone();
        let mut osxsave_memory = VexAdmissionMemory::new(&code);
        let osxsave_result = execute::run_with_cpuid_profile(
            &mut osxsave_off,
            &mut osxsave_memory,
            execute::RunConfig {
                instruction_budget: 1,
                stop_rip: None,
                context: AccessContext::default(),
            },
            &od_isa::cpuid::CpuidProfile::OdX8664V2Windows,
            || false,
        );
        assert!(
            matches!(osxsave_result.exit, execute::RunExit::Fault(ref fault) if fault.vector == 6)
        );
        assert_eq!(osxsave_result.instructions_executed, 0);
        assert_eq!(osxsave_off, osxsave_before);
        assert!(osxsave_memory.reads.is_empty());
        assert!(osxsave_memory.writes.is_empty());
    }

    for pp in [0u8, 2, 3] {
        let code = [0xc4, 0xe2, 0x78 | pp, 0x17, 0x00];
        assert!(matches!(
            long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default()),
            Err(long_decode::DecodeError::Invalid { .. })
        ));
        let mut state = LongModeState::default();
        state.rip = CODE;
        state.activity = Some(od_isa::CpuActivity::Running);
        state.sti_shadow = Some(od_isa::StiShadow::Clear);
        state.cr4 = Some(CR4_BASE | CR4_OSFXSR | CR4_OSXSAVE);
        state.xcr0 = Some(0b110);
        state.sse = Some(SseState {
            xmm: [[0x5a; 16]; 16],
            ymm_hi: [[0xa5; 16]; 16],
            mxcsr: 0x1f80,
        });
        state.gpr[Register::Rax as usize] = DATA;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(&code);
        let result = execute::run_with_cpuid_profile(
            &mut state,
            &mut memory,
            execute::RunConfig {
                instruction_budget: 1,
                stop_rip: None,
                context: AccessContext::default(),
            },
            &od_isa::cpuid::CpuidProfile::OdX8664V2Windows,
            || false,
        );
        assert!(matches!(result.exit, execute::RunExit::Fault(ref fault) if fault.vector == 6));
        assert_eq!(result.instructions_executed, 0);
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());
        assert!(memory.writes.is_empty());
    }
}

#[test]
fn vex_vtestps_pd_uses_only_sign_bits_for_cf_zf() {
    const STATUS_FLAGS: u64 = (1 << 0) | (1 << 2) | (1 << 4) | (1 << 6) | (1 << 7) | (1 << 11);
    for (opcode, element_bytes) in [(0x0e, 4usize), (0x0f, 8)] {
        for wide in [false, true] {
            for (want_cf, want_zf, a_sign_lanes, b_sign_lanes) in [
                (true, true, 0u8, 0u8),
                (true, false, 0b0000_0001, 0b0000_0001),
                (false, true, 0b0000_0001, 0b0000_0010),
                (false, false, 0b0000_0001, 0b0000_0011),
            ] {
                let mut src1 = [0x35; 32];
                let mut src2 = [0x6a; 32];
                let lanes = (if wide { 32 } else { 16 }) / element_bytes;
                for lane in 0..lanes {
                    src1[(lane + 1) * element_bytes - 1] = 0;
                    src2[(lane + 1) * element_bytes - 1] = 0;
                }
                for lane in 0..lanes {
                    if a_sign_lanes & (1 << lane) != 0 {
                        src1[(lane + 1) * element_bytes - 1] = 0x80;
                    }
                    if b_sign_lanes & (1 << lane) != 0 {
                        src2[(lane + 1) * element_bytes - 1] = 0x80;
                    }
                }
                // Preserve arbitrary low bits so the test fails if non-sign bits participate.
                let p1 = 0x79 | (u8::from(wide) << 2);
                let code = [0xc4, 0xe2, p1, opcode, 0xc2];
                let mut state = state_with(CR4_OSXSAVE);
                state.rflags = 0x8d7;
                state.sse.as_mut().unwrap().xmm[0].copy_from_slice(&src1[..16]);
                state.sse.as_mut().unwrap().ymm_hi[0].copy_from_slice(&src1[16..]);
                state.sse.as_mut().unwrap().xmm[2].copy_from_slice(&src2[..16]);
                state.sse.as_mut().unwrap().ymm_hi[2].copy_from_slice(&src2[16..]);
                let before_sse = state.sse.clone();
                let unrelated_before = state.rflags & !STATUS_FLAGS;
                let mut memory = Ram::new(CODE, &code);
                assert!(matches!(
                    execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                    StepOutcome::Advanced
                ));
                let expected_status =
                    (if want_cf { 1 } else { 0 }) | (if want_zf { 1 << 6 } else { 0 });
                assert_eq!(state.rflags & STATUS_FLAGS, expected_status);
                assert_eq!(state.rflags & !STATUS_FLAGS, unrelated_before);
                assert_eq!(state.sse, before_sse);
            }

            // ModRM.r/m may alias ModRM.reg. With no sign bits set, CF=ZF=1.
            // If any identical sign bit is set, CF remains 1 and ZF becomes 0.
            let p1 = 0x79 | (u8::from(wide) << 2);
            let code = [0xc4, 0xe2, p1, opcode, 0xc0];
            let mut state = state_with(CR4_OSXSAVE);
            state.rflags = 0x8d7;
            state.sse.as_mut().unwrap().xmm[0] = [0x20; 16];
            state.sse.as_mut().unwrap().ymm_hi[0] = [0x40; 16];
            let mut memory = Ram::new(CODE, &code);
            assert!(matches!(
                execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                StepOutcome::Advanced
            ));
            assert_eq!(state.rflags & STATUS_FLAGS, 1 | (1 << 6));

            let mut state = state_with(CR4_OSXSAVE);
            state.rflags = 0x8d7;
            state.sse.as_mut().unwrap().xmm[0] = [0x20; 16];
            state.sse.as_mut().unwrap().xmm[0][element_bytes - 1] = 0x80;
            let mut memory = Ram::new(CODE, &code);
            assert!(matches!(
                execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                StepOutcome::Advanced
            ));
            assert_eq!(state.rflags & STATUS_FLAGS, 1);

            if wide {
                // Only the upper 128-bit lane contributes: source B has a
                // high-half sign while A is clear, so CF=0 and ZF=1.
                let p1 = 0x7d;
                let code = [0xc4, 0xe2, p1, opcode, 0xc2];
                let mut state = state_with(CR4_OSXSAVE);
                state.rflags = 0x8d7;
                state.sse.as_mut().unwrap().xmm[0] = [0x35; 16];
                state.sse.as_mut().unwrap().ymm_hi[0] = [0x35; 16];
                state.sse.as_mut().unwrap().ymm_hi[0][element_bytes - 1] = 0;
                state.sse.as_mut().unwrap().xmm[2] = [0x6a; 16];
                state.sse.as_mut().unwrap().ymm_hi[2] = [0x6a; 16];
                state.sse.as_mut().unwrap().ymm_hi[2][element_bytes - 1] = 0x80;
                let mut memory = Ram::new(CODE, &code);
                assert!(matches!(
                    execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                    StepOutcome::Advanced
                ));
                assert_eq!(state.rflags & STATUS_FLAGS, 1 << 6);

                // A shared sign in the high half clears ZF while CF remains 1.
                let mut state = state_with(CR4_OSXSAVE);
                state.rflags = 0x8d7;
                state.sse.as_mut().unwrap().xmm[0] = [0x35; 16];
                state.sse.as_mut().unwrap().ymm_hi[0] = [0x35; 16];
                state.sse.as_mut().unwrap().ymm_hi[0][element_bytes - 1] = 0x80;
                state.sse.as_mut().unwrap().xmm[2] = [0x6a; 16];
                state.sse.as_mut().unwrap().ymm_hi[2] = [0x6a; 16];
                state.sse.as_mut().unwrap().ymm_hi[2][element_bytes - 1] = 0x80;
                let mut memory = Ram::new(CODE, &code);
                assert!(matches!(
                    execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                    StepOutcome::Advanced
                ));
                assert_eq!(state.rflags & STATUS_FLAGS, 1);
            }
        }
    }
}

#[test]
fn vex_vtest_memory_fault_and_invalid_fields_are_side_effect_free() {
    const CR4_BASE: u64 = 1 << 5;
    const STATUS_FLAGS: u64 = (1 << 0) | (1 << 2) | (1 << 4) | (1 << 6) | (1 << 7) | (1 << 11);
    for (opcode, element_bytes) in [(0x0e, 4usize), (0x0f, 8)] {
        for wide in [false, true] {
            let vector_bytes = if wide { 32 } else { 16 };
            let address = DATA + 1;
            let p1 = 0x79 | (u8::from(wide) << 2);
            let code = [0xc4, 0xe2, p1, opcode, 0x00]; // vtestps/pd xmm/ymm0,[rax]
            let mut data = vec![0x55; vector_bytes];
            for lane in 0..(vector_bytes / element_bytes) {
                data[(lane + 1) * element_bytes - 1] = 0;
            }
            data[element_bytes - 1] = 0x80;
            let mut state = state_with(CR4_OSXSAVE);
            state.gpr[Register::Rax as usize] = address;
            state.rflags = 0x8d7;
            state.sse.as_mut().unwrap().xmm[0] = [0; 16];
            state.sse.as_mut().unwrap().ymm_hi[0] = [0; 16];
            let mut memory = LogicTraceMemory {
                code: code.to_vec(),
                data_base: address,
                data: data.clone(),
                reads: Vec::new(),
                fail_at: None,
            };
            assert!(matches!(
                execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                StepOutcome::Advanced
            ));
            assert_eq!(
                memory.reads,
                if wide {
                    vec![(address, 16), (address + 16, 16)]
                } else {
                    vec![(address, 16)]
                }
            );
            assert_eq!(state.rflags & STATUS_FLAGS, 1 << 6);

            let mut fault_state = state_with(CR4_OSXSAVE);
            fault_state.gpr[Register::Rax as usize] = address;
            fault_state.rflags = 0x8d7;
            fault_state.sse.as_mut().unwrap().xmm[0] = [0x80; 16];
            fault_state.sse.as_mut().unwrap().ymm_hi[0] = [0x80; 16];
            let before = fault_state.clone();
            let fault_address = address + vector_bytes as u64 - 1;
            let mut fault_memory = LogicTraceMemory {
                code: code.to_vec(),
                data_base: address,
                data,
                reads: Vec::new(),
                fail_at: Some(fault_address),
            };
            let outcome = execute::step(
                &mut fault_state,
                &mut fault_memory,
                AccessContext::default(),
            )
            .unwrap();
            assert!(matches!(
                outcome,
                StepOutcome::Fault(ref fault)
                    if fault.vector == 14 && fault.linear_address == Some(fault_address)
            ));
            assert_eq!(fault_state, before);
            assert_eq!(
                fault_memory.reads,
                if wide {
                    vec![(address, 16), (address + 16, 16)]
                } else {
                    vec![(address, 16)]
                }
            );
        }

        // Wrong vvvv, W=1, and every non-66 pp value are #UD before access.
        for (p1, expected) in [(0x69, 6), (0xf9, 6), (0x78, 6), (0x7a, 6), (0x7b, 6)] {
            let code = [0xc4, 0xe2, p1, opcode, 0x00];
            assert!(matches!(
                long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default()),
                Err(long_decode::DecodeError::Invalid { .. })
            ));
            let mut state = LongModeState::default();
            state.rip = CODE;
            state.activity = Some(od_isa::CpuActivity::Running);
            state.sti_shadow = Some(od_isa::StiShadow::Clear);
            state.cr4 = Some(CR4_BASE | CR4_OSFXSR | CR4_OSXSAVE);
            state.xcr0 = Some(0b110);
            state.sse = Some(SseState {
                xmm: [[0x5a; 16]; 16],
                ymm_hi: [[0xa5; 16]; 16],
                mxcsr: 0x1f80,
            });
            let before = state.clone();
            let mut memory = VexAdmissionMemory::new(&code);
            let result = execute::run_with_cpuid_profile(
                &mut state,
                &mut memory,
                execute::RunConfig {
                    instruction_budget: 1,
                    stop_rip: None,
                    context: AccessContext::default(),
                },
                &od_isa::cpuid::CpuidProfile::OdX8664V2Windows,
                || false,
            );
            assert!(
                matches!(result.exit, execute::RunExit::Fault(ref fault) if fault.vector == expected)
            );
            assert_eq!(result.instructions_executed, 0);
            assert_eq!(state, before);
            assert!(memory.reads.is_empty());
        }
    }

    let code = [0xc4, 0xe2, 0x79, 0x0e, 0x00];
    let mut gated = state_with(CR4_OSXSAVE);
    gated.xcr0 = Some(0b011);
    gated.gpr[Register::Rax as usize] = DATA;
    let before = gated.clone();
    let mut memory = VexAdmissionMemory::new(&code);
    assert!(matches!(
        execute::step(&mut gated, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Fault(ref fault) if fault.vector == 6
    ));
    assert_eq!(gated, before);
    assert!(memory.reads.is_empty());

    let mut osxsave_off = LongModeState::default();
    osxsave_off.rip = CODE;
    osxsave_off.activity = Some(od_isa::CpuActivity::Running);
    osxsave_off.sti_shadow = Some(od_isa::StiShadow::Clear);
    osxsave_off.cr4 = Some(CR4_BASE | CR4_OSFXSR);
    osxsave_off.xcr0 = Some(0b110);
    osxsave_off.sse = Some(SseState {
        xmm: [[0x5a; 16]; 16],
        ymm_hi: [[0xa5; 16]; 16],
        mxcsr: 0x1f80,
    });
    let before = osxsave_off.clone();
    let mut memory = VexAdmissionMemory::new(&code);
    let result = execute::run_with_cpuid_profile(
        &mut osxsave_off,
        &mut memory,
        execute::RunConfig {
            instruction_budget: 1,
            stop_rip: None,
            context: AccessContext::default(),
        },
        &od_isa::cpuid::CpuidProfile::OdX8664V2Windows,
        || false,
    );
    assert!(matches!(result.exit, execute::RunExit::Fault(ref fault) if fault.vector == 6));
    assert_eq!(result.instructions_executed, 0);
    assert_eq!(osxsave_off, before);
    assert!(memory.reads.is_empty());
}

#[test]
fn vlddqu_loads_unaligned_memory_and_zeroes_upper_128_bits() {
    let cpl0 = AccessContext {
        privilege: od_isa::PrivilegeLevel::Ring0,
        ..AccessContext::default()
    };
    for wide in [false, true] {
        for w in [false, true] {
            for aligned in [false, true] {
                let width = if wide { 32 } else { 16 };
                let address = DATA + if aligned { 0 } else { 1 };
                let p1 = 0x7b | (u8::from(wide) << 2) | (u8::from(w) << 7);
                let code = [0xc4, 0xe1, p1, 0xf0, 0x00]; // vlddqu xmm/ymm0,[rax]
                let data: Vec<u8> = (0..width)
                    .map(|index| (index as u8).wrapping_mul(7) ^ 0x5a)
                    .collect();
                let mut state = state_with(CR4_OSXSAVE);
                state.gpr[Register::Rax as usize] = address;
                state.rflags = 0x8d7;
                state.sse.as_mut().unwrap().mxcsr = 0x1f80 | 0x3f;
                state.sse.as_mut().unwrap().xmm[0] = [0xcc; 16];
                state.sse.as_mut().unwrap().ymm_hi[0] = [0xdd; 16];
                let before_flags = state.rflags;
                let before_mxcsr = state.sse.as_ref().unwrap().mxcsr;
                let mut memory = LogicTraceMemory {
                    code: code.to_vec(),
                    data_base: address,
                    data: data.clone(),
                    reads: Vec::new(),
                    fail_at: None,
                };
                assert!(matches!(
                    execute::step(&mut state, &mut memory, cpl0).unwrap(),
                    StepOutcome::Advanced
                ));
                assert_eq!(state.sse.as_ref().unwrap().xmm[0], data[..16]);
                if wide {
                    assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], data[16..]);
                    assert_eq!(memory.reads, [(address, 16), (address + 16, 16)]);
                } else {
                    assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
                    assert_eq!(memory.reads, [(address, 16)]);
                }
                assert_eq!(state.rflags, before_flags);
                assert_eq!(state.sse.as_ref().unwrap().mxcsr, before_mxcsr);
                assert_eq!(state.rip, CODE + code.len() as u64);
            }
        }
    }
}

#[test]
fn vlddqu_faults_and_invalid_fields_do_not_commit_or_read_data() {
    const CR4_BASE: u64 = 1 << 5;
    let cpl0 = AccessContext {
        privilege: od_isa::PrivilegeLevel::Ring0,
        ..AccessContext::default()
    };
    for wide in [false, true] {
        let width = if wide { 32 } else { 16 };
        let address = DATA + 1;
        let p1 = 0x7b | (u8::from(wide) << 2);
        let code = [0xc4, 0xe1, p1, 0xf0, 0x00];
        let fault_address = address + width as u64 - 1;
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = address;
        state.sse.as_mut().unwrap().xmm[0] = [0x33; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0x44; 16];
        let before = state.clone();
        let mut fault_memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: address,
            data: vec![0x5a; width],
            reads: Vec::new(),
            fail_at: Some(fault_address),
        };
        let outcome = execute::step(&mut state, &mut fault_memory, cpl0).unwrap();
        assert!(matches!(
            outcome,
            StepOutcome::Fault(ref fault)
                if fault.vector == 14 && fault.linear_address == Some(fault_address)
        ));
        assert_eq!(state, before);

        for (bad_p1, modrm) in [
            ((p1 & !0x03) | 0x78, 0x00), // wrong pp
            (p1, 0xc0),                  // register form
            ((p1 & !0x78) | 0x68, 0x00), // non-reserved vvvv
        ] {
            let bad_code = [0xc4, 0xe1, bad_p1, 0xf0, modrm];
            assert!(matches!(
                long_decode::decode(&mut Ram::new(CODE, &bad_code), CODE, cpl0),
                Err(long_decode::DecodeError::Invalid { .. })
            ));
            let mut invalid_state = state_with(CR4_OSXSAVE);
            invalid_state.gpr[Register::Rax as usize] = address;
            let before = invalid_state.clone();
            let mut memory = VexAdmissionMemory::new(&bad_code);
            let result = execute::run_with_cpuid_profile(
                &mut invalid_state,
                &mut memory,
                execute::RunConfig {
                    instruction_budget: 1,
                    stop_rip: None,
                    context: cpl0,
                },
                &od_isa::cpuid::CpuidProfile::OdX8664V2Windows,
                || false,
            );
            assert!(matches!(result.exit, execute::RunExit::Fault(ref fault) if fault.vector == 6));
            assert_eq!(result.instructions_executed, 0);
            assert_eq!(invalid_state, before);
            assert!(memory.reads.is_empty());
        }
    }

    let code = [0xc4, 0xe1, 0x7b, 0xf0, 0x00];
    let mut xcr0_off = state_with(CR4_OSXSAVE);
    xcr0_off.xcr0 = Some(0b011);
    xcr0_off.gpr[Register::Rax as usize] = DATA;
    let before = xcr0_off.clone();
    let mut memory = VexAdmissionMemory::new(&code);
    assert!(matches!(
        execute::step(&mut xcr0_off, &mut memory, cpl0).unwrap(),
        StepOutcome::Fault(ref fault) if fault.vector == 6
    ));
    assert_eq!(xcr0_off, before);
    assert!(memory.reads.is_empty());

    let mut osxsave_off = LongModeState::default();
    osxsave_off.rip = CODE;
    osxsave_off.activity = Some(od_isa::CpuActivity::Running);
    osxsave_off.sti_shadow = Some(od_isa::StiShadow::Clear);
    osxsave_off.cr4 = Some(CR4_BASE | CR4_OSFXSR);
    osxsave_off.xcr0 = Some(0b110);
    osxsave_off.sse = Some(SseState {
        xmm: [[0x5a; 16]; 16],
        ymm_hi: [[0xa5; 16]; 16],
        mxcsr: 0x1f80,
    });
    let before = osxsave_off.clone();
    let mut memory = VexAdmissionMemory::new(&code);
    let result = execute::run_with_cpuid_profile(
        &mut osxsave_off,
        &mut memory,
        execute::RunConfig {
            instruction_budget: 1,
            stop_rip: None,
            context: cpl0,
        },
        &od_isa::cpuid::CpuidProfile::OdX8664V2Windows,
        || false,
    );
    assert!(matches!(result.exit, execute::RunExit::Fault(ref fault) if fault.vector == 6));
    assert_eq!(result.instructions_executed, 0);
    assert_eq!(osxsave_off, before);
    assert!(memory.reads.is_empty());
}

#[test]
fn vex_logic_memory_is_unaligned_exact_and_fault_atomic_before_commit() {
    let narrow_code = [0xc4, 0xe1, 0x71, 0x54, 0x00]; // vandpd xmm0,xmm1,[rax]
    let address = DATA + 1;
    let mut narrow_state = state_with(CR4_OSXSAVE);
    narrow_state.gpr[Register::Rax as usize] = address;
    narrow_state.sse.as_mut().unwrap().xmm[1] = [0xf0; 16];
    let mut narrow_memory = LogicTraceMemory {
        code: narrow_code.to_vec(),
        data_base: address,
        data: vec![0xcc; 16],
        reads: Vec::new(),
        fail_at: None,
    };
    let narrow_outcome = execute::step(
        &mut narrow_state,
        &mut narrow_memory,
        AccessContext::default(),
    )
    .unwrap();
    assert!(matches!(narrow_outcome, StepOutcome::Advanced));
    assert_eq!(narrow_memory.reads, [(address, 16)]);
    assert_eq!(narrow_state.sse.as_ref().unwrap().xmm[0], [0xc0; 16]);
    assert_eq!(narrow_state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);

    let mut narrow_fault_state = state_with(CR4_OSXSAVE);
    narrow_fault_state.gpr[Register::Rax as usize] = address;
    narrow_fault_state.sse.as_mut().unwrap().xmm[0] = [0x33; 16];
    narrow_fault_state.sse.as_mut().unwrap().xmm[1] = [0xf0; 16];
    let narrow_before = narrow_fault_state.clone();
    let mut narrow_fault_memory = LogicTraceMemory {
        code: narrow_code.to_vec(),
        data_base: address,
        data: vec![0xcc; 16],
        reads: Vec::new(),
        fail_at: Some(address + 8),
    };
    let narrow_fault = execute::step(
        &mut narrow_fault_state,
        &mut narrow_fault_memory,
        AccessContext::default(),
    )
    .unwrap();
    assert!(
        matches!(narrow_fault, StepOutcome::Fault(ref fault) if fault.vector == 14 && fault.linear_address == Some(address + 8))
    );
    assert_eq!(narrow_fault_memory.reads, [(address, 16)]);
    assert_eq!(narrow_fault_state.sse, narrow_before.sse);
    assert_eq!(narrow_fault_state.rip, narrow_before.rip);

    let code = [0xc4, 0xe1, 0x75, 0x55, 0x00]; // vandnpd ymm0,ymm1,[rax]
    let data = [0xaa; 16].into_iter().chain([0x55; 16]).collect::<Vec<_>>();
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rax as usize] = address;
    state.sse.as_mut().unwrap().xmm[1] = [0x0f; 16];
    state.sse.as_mut().unwrap().ymm_hi[1] = [0xf0; 16];
    let mxcsr_before = state.sse.as_ref().unwrap().mxcsr;
    let flags_before = state.rflags;
    let mut memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: address,
        data: data.clone(),
        reads: Vec::new(),
        fail_at: None,
    };
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(memory.reads, [(address, 16), (address + 16, 16)]);
    let sse = state.sse.as_ref().unwrap();
    assert_eq!(sse.xmm[0], [0xa0; 16]);
    assert_eq!(sse.ymm_hi[0], [0x05; 16]);
    assert_eq!(sse.mxcsr, mxcsr_before);
    assert_eq!(state.rflags, flags_before);

    let mut fault_state = state_with(CR4_OSXSAVE);
    fault_state.gpr[Register::Rax as usize] = address;
    fault_state.sse.as_mut().unwrap().xmm[0] = [0x33; 16];
    fault_state.sse.as_mut().unwrap().ymm_hi[0] = [0x44; 16];
    fault_state.sse.as_mut().unwrap().xmm[1] = [0x0f; 16];
    fault_state.sse.as_mut().unwrap().ymm_hi[1] = [0xf0; 16];
    let before = fault_state.clone();
    let mut fault_memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: address,
        data,
        reads: Vec::new(),
        fail_at: Some(address + 20),
    };
    let outcome = execute::step(
        &mut fault_state,
        &mut fault_memory,
        AccessContext::default(),
    )
    .unwrap();
    assert!(
        matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 14 && fault.linear_address == Some(address + 20)),
        "{outcome:?}"
    );
    assert_eq!(fault_memory.reads, [(address, 16), (address + 16, 16)]);
    assert_eq!(fault_state.sse, before.sse);
    assert_eq!(fault_state.rip, before.rip);

    let mut gated = state_with(CR4_OSXSAVE);
    gated.xcr0 = Some(0b011);
    gated.gpr[Register::Rax as usize] = address;
    let mut admission = VexAdmissionMemory::new(&code);
    let outcome = execute::step(&mut gated, &mut admission, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
    assert!(admission.reads.is_empty());
    assert!(admission.writes.is_empty());
}

#[test]
fn a7_2e_vex256_integer_logicals_cover_order_aliases_and_exact_memory() {
    use od_isa::sse2_int::Sse2IntKind as K;

    let forms = [(0xdb, K::Pand), (0xdf, K::Pandn), (0xef, K::Pxor)];
    let byte_op = |kind: K, left: u8, right: u8| match kind {
        K::Pand => left & right,
        K::Pandn => !left & right,
        K::Pxor => left ^ right,
        _ => unreachable!(),
    };
    let src1 = [[0xf0; 16].as_slice(), [0x0f; 16].as_slice()].concat();
    let src2 = [[0xcc; 16].as_slice(), [0xaa; 16].as_slice()].concat();

    // L=1 is AVX2. Both W values are accepted (WIG), and integer ANDN is
    // explicitly ~src1 & src2, unlike a commutative lane-wise operation.
    for (opcode, kind) in forms {
        for vex_p1 in [0x75, 0xf5] {
            let code = [0xc4, 0xe1, vex_p1, opcode, 0xc2]; // dst=ymm0, src1=ymm1, src2=ymm2
            let decoded =
                long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                    .expect("VEX.256 integer logical form decodes");
            assert!(
                matches!(
                    decoded.operation,
                    Operation::VexSse2Int {
                        kind: decoded_kind,
                        bits: 256,
                        destination: 0,
                        src1: 1,
                        source: Sse3Source::Register(2),
                        immediate: 0,
                    } if decoded_kind == kind
                ),
                "{code:02x?}: {decoded:?}"
            );

            let mut state = state_with(CR4_OSXSAVE);
            state.xcr0 = Some(0b110);
            state.rflags = 0x8d7;
            state.sse.as_mut().unwrap().mxcsr = 0x1f80;
            state.sse.as_mut().unwrap().xmm[0] = [0x55; 16];
            state.sse.as_mut().unwrap().ymm_hi[0] = [0xaa; 16];
            state.sse.as_mut().unwrap().xmm[1].copy_from_slice(&src1[..16]);
            state.sse.as_mut().unwrap().ymm_hi[1].copy_from_slice(&src1[16..]);
            state.sse.as_mut().unwrap().xmm[2].copy_from_slice(&src2[..16]);
            state.sse.as_mut().unwrap().ymm_hi[2].copy_from_slice(&src2[16..]);
            let flags_before = state.rflags;
            let mxcsr_before = state.sse.as_ref().unwrap().mxcsr;
            let mut memory = Ram::new(CODE, &code);
            assert!(matches!(
                execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                StepOutcome::Advanced
            ));
            let sse = state.sse.as_ref().unwrap();
            for i in 0..16 {
                assert_eq!(
                    sse.xmm[0][i],
                    byte_op(kind, src1[i], src2[i]),
                    "{code:02x?} low byte {i}"
                );
            }
            assert_eq!(
                sse.ymm_hi[0],
                src1[16..]
                    .iter()
                    .zip(&src2[16..])
                    .map(|(a, b)| byte_op(kind, *a, *b))
                    .collect::<Vec<_>>()
                    .as_slice()
            );
            assert_eq!(state.rflags, flags_before);
            assert_eq!(sse.mxcsr, mxcsr_before);
        }

        // Destination may alias either NDS source. Snapshot semantics keep
        // both source operands visible until the whole YMM result is ready.
        for (destination, modrm, expected_src1, expected_src2) in [
            (1u8, 0xca, 1u8, 2u8), // dst=src1
            (2u8, 0xd2, 1u8, 2u8), // dst=src2
        ] {
            let code = [0xc4, 0xe1, 0x75, opcode, modrm];
            let mut state = state_with(CR4_OSXSAVE);
            state.xcr0 = Some(0b110);
            state.sse.as_mut().unwrap().xmm[expected_src1 as usize] = [0x96; 16];
            state.sse.as_mut().unwrap().ymm_hi[expected_src1 as usize] = [0x69; 16];
            state.sse.as_mut().unwrap().xmm[expected_src2 as usize] = [0x3c; 16];
            state.sse.as_mut().unwrap().ymm_hi[expected_src2 as usize] = [0xc3; 16];
            let mut memory = Ram::new(CODE, &code);
            assert!(matches!(
                execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                StepOutcome::Advanced
            ));
            let sse = state.sse.as_ref().unwrap();
            let expected_low = byte_op(kind, 0x96, 0x3c);
            let expected_high = byte_op(kind, 0x69, 0xc3);
            assert_eq!(sse.xmm[destination as usize], [expected_low; 16]);
            assert_eq!(sse.ymm_hi[destination as usize], [expected_high; 16]);
        }

        // Unaligned memory source is exactly m256 (two 16-byte helper reads).
        let code = [0xc4, 0xe1, 0x75, opcode, 0x00]; // r/m=[rax]
        let address = DATA + 3;
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b110);
        state.gpr[Register::Rax as usize] = address;
        state.sse.as_mut().unwrap().xmm[1] = [0xf0; 16];
        state.sse.as_mut().unwrap().ymm_hi[1] = [0x0f; 16];
        state.sse.as_mut().unwrap().xmm[0] = [0x55; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0xaa; 16];
        let mut data = vec![0x3c; 16];
        data.extend_from_slice(&[0xc3; 16]);
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: address,
            data: data.clone(),
            reads: Vec::new(),
            fail_at: None,
        };
        let before_flags = state.rflags;
        let before_mxcsr = state.sse.as_ref().unwrap().mxcsr;
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(memory.reads, [(address, 16), (address + 16, 16)]);
        let result = state.sse.as_ref().unwrap();
        assert_eq!(result.xmm[0], [byte_op(kind, 0xf0, 0x3c); 16]);
        assert_eq!(result.ymm_hi[0], [byte_op(kind, 0x0f, 0xc3); 16]);
        assert_eq!(state.rflags, before_flags);
        assert_eq!(result.mxcsr, before_mxcsr);

        let mut fault_state = state_with(CR4_OSXSAVE);
        fault_state.xcr0 = Some(0b110);
        fault_state.gpr[Register::Rax as usize] = address;
        fault_state.sse.as_mut().unwrap().xmm[0] = [0x55; 16];
        fault_state.sse.as_mut().unwrap().ymm_hi[0] = [0xaa; 16];
        fault_state.sse.as_mut().unwrap().xmm[1] = [0xf0; 16];
        fault_state.sse.as_mut().unwrap().ymm_hi[1] = [0x0f; 16];
        let fault_before = fault_state.clone();
        let mut fault_memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: address,
            data,
            reads: Vec::new(),
            fail_at: Some(address + 31),
        };
        let outcome = execute::step(
            &mut fault_state,
            &mut fault_memory,
            AccessContext::default(),
        )
        .unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 14));
        assert_eq!(fault_memory.reads, [(address, 16), (address + 16, 16)]);
        assert_eq!(fault_state, fault_before);
    }

    // Invalid mandatory-prefix aliases are #UD before memory access. VEX.vvvv
    // is a live source register for these three forms, never a reserved field.
    for (opcode, _) in forms {
        for bad_pp in [0x74, 0x76, 0x77] {
            let malformed = [0xc4, 0xe1, bad_pp, opcode, 0x00]; // pp=none/F3/F2, r/m=[rax]
            assert!(matches!(
                long_decode::decode(
                    &mut Ram::new(CODE, &malformed),
                    CODE,
                    AccessContext::default()
                ),
                Err(long_decode::DecodeError::Invalid { .. })
            ));
            let mut state = state_with(CR4_OSXSAVE);
            state.xcr0 = Some(0b110);
            state.gpr[Register::Rax as usize] = DATA;
            let before = state.clone();
            let mut memory = VexAdmissionMemory::new(&malformed);
            let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
            assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
            assert_eq!(state, before);
            assert!(memory.reads.is_empty());
            assert!(memory.writes.is_empty());
        }

        // The AVX state gate also precedes an m256 operand read. VEX.vvvv
        // remains a live source here; this case tests missing YMM state.
        let gated_code = [0xc4, 0xe1, 0x75, opcode, 0x00]; // ymm0,ymm1,[rax]
        let mut gated = state_with(CR4_OSXSAVE);
        gated.xcr0 = Some(0b010); // SSE enabled, required YMM state disabled
        gated.gpr[Register::Rax as usize] = DATA;
        let gated_before = gated.clone();
        let mut gated_memory = VexAdmissionMemory::new(&gated_code);
        let outcome =
            execute::step(&mut gated, &mut gated_memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
        assert_eq!(gated, gated_before);
        assert!(gated_memory.reads.is_empty());
        assert!(gated_memory.writes.is_empty());
    }

    // High ModRM.reg/RM and VEX.vvvv extensions are active register numbers.
    let high_regs = [0xc4, 0x41, 0x35, 0xef, 0xc2]; // vpxor ymm8,ymm9,ymm10
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b110);
    state.sse.as_mut().unwrap().xmm[9] = [0x55; 16];
    state.sse.as_mut().unwrap().ymm_hi[9] = [0x33; 16];
    state.sse.as_mut().unwrap().xmm[10] = [0x0f; 16];
    state.sse.as_mut().unwrap().ymm_hi[10] = [0xf0; 16];
    let mut memory = Ram::new(CODE, &high_regs);
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(state.sse.as_ref().unwrap().xmm[8], [0x5a; 16]);
    assert_eq!(state.sse.as_ref().unwrap().ymm_hi[8], [0xc3; 16]);
}

#[test]
fn vex_bitwise_logic_reserved_pp_is_ud_before_operand_access() {
    const CR4_BASE: u64 = 1 << 5;
    for opcode in 0x54..=0x57 {
        for pp in [2u8, 3] {
            let code = [0xc4, 0xe1, 0x70 | pp, opcode, 0x00];
            assert!(
                matches!(
                    long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default()),
                    Err(long_decode::DecodeError::Invalid { .. })
                ),
                "{code:02x?}: illegal F2/F3 pp must decode Invalid"
            );

            let mut state = LongModeState::default();
            state.rip = CODE;
            state.activity = Some(od_isa::CpuActivity::Running);
            state.sti_shadow = Some(od_isa::StiShadow::Clear);
            state.cr4 = Some(CR4_BASE | CR4_OSFXSR | CR4_OSXSAVE);
            state.xcr0 = Some(0b111);
            state.sse = Some(SseState {
                xmm: [[0x5a; 16]; 16],
                ymm_hi: [[0xa5; 16]; 16],
                mxcsr: 0x1f80,
            });
            state.gpr[Register::Rax as usize] = u64::MAX;
            let before = state.clone();
            let mut memory = VexAdmissionMemory::new(&code);
            let result = execute::run_with_cpuid_profile(
                &mut state,
                &mut memory,
                execute::RunConfig {
                    instruction_budget: 1,
                    stop_rip: None,
                    context: AccessContext::default(),
                },
                &od_isa::cpuid::CpuidProfile::OdX8664V2Windows,
                || false,
            );
            assert!(
                matches!(result.exit, execute::RunExit::Fault(ref fault) if fault.vector == 6),
                "{code:02x?}: {result:?}"
            );
            assert_eq!(result.instructions_executed, 0, "{code:02x?}");
            assert_eq!(state, before, "{code:02x?}: #UD must preserve state");
            assert!(memory.reads.is_empty(), "{code:02x?}: operand read");
            assert!(memory.writes.is_empty(), "{code:02x?}: operand write");
        }
    }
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
fn a7_2b_vcvtps2dq_and_vcvttps2dq_decode_vex_widths_and_wig() {
    use od_isa::long_decode::{SseFpMiscKind as Kind, SseFpShape as Shape};

    let cases: [(&[u8], Kind, u32); 4] = [
        (&[0xc5, 0xf9, 0x5b, 0xc1], Kind::Cvtps2dq, 128),
        (&[0xc4, 0xe1, 0xfd, 0x5b, 0xc1], Kind::Cvtps2dq, 256), // W=1 is WIG
        (&[0xc5, 0xfa, 0x5b, 0xc1], Kind::Cvttps2dq, 128),
        (&[0xc4, 0xe1, 0xfe, 0x5b, 0xc1], Kind::Cvttps2dq, 256), // W=1 is WIG
    ];
    for (code, kind, bits) in cases {
        let decoded =
            long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                .unwrap_or_else(|error| panic!("{code:02x?}: {error:?}"));
        assert!(
            matches!(
                decoded.operation,
                Operation::VexFpMisc {
                    kind: actual_kind,
                    shape: Shape::Packed32,
                    bits: actual_bits,
                    destination: 0,
                    src1: 0,
                    source: Sse3Source::Register(1),
                    ..
                } if actual_kind == kind && actual_bits == bits
            ),
            "{code:02x?}: {:?}",
            decoded.operation
        );
    }
}

#[test]
fn a7_2b_vcvtps2dq_rounds_mxcsr_and_reports_invalid_precision() {
    // VCVTPS2DQ xmm0,xmm1: MXCSR.RC=nearest-even for the tie cases.
    let cvt = [0xc5, 0xf9, 0x5b, 0xc1];
    let mut state = state_with(CR4_OSXSAVE);
    state.sse.as_mut().unwrap().xmm[1] = f32x4(1.5, 2.5, -1.5, -2.5);
    let mut memory = Ram::new(CODE, &cvt);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(
        [0, 1, 2, 3].map(|lane| get_i32(&state.sse.as_ref().unwrap().xmm[0], lane)),
        [2, 2, -2, -2]
    );
    assert_eq!(state.sse.as_ref().unwrap().mxcsr & 0x3f, 1 << 5, "PE only");
    assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);

    // VCVTTPS2DQ ignores MXCSR.RC and always truncates toward zero.
    let cvtt = [0xc5, 0xfa, 0x5b, 0xc1];
    let mut state = state_with(CR4_OSXSAVE);
    state.sse.as_mut().unwrap().mxcsr = 0x1f80 | (2 << 13); // round toward +infinity
    state.sse.as_mut().unwrap().xmm[1] = f32x4(1.9, -1.9, 2.9, -2.9);
    let mut memory = Ram::new(CODE, &cvtt);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(
        [0, 1, 2, 3].map(|lane| get_i32(&state.sse.as_ref().unwrap().xmm[0], lane)),
        [1, -1, 2, -2]
    );
    assert_ne!(state.sse.as_ref().unwrap().mxcsr & (1 << 5), 0, "PE sticks");

    // +2^31 is outside signed-dword range (masked invalid => indefinite);
    // -2^31 is representable. The inexact lane also sets PE when masked.
    let mut state = state_with(CR4_OSXSAVE);
    state.sse.as_mut().unwrap().xmm[1] = f32x4(2147483648.0, -2147483648.0, 1.5, -0.0);
    let mut memory = Ram::new(CODE, &cvt);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(
        [0, 1, 2, 3].map(|lane| get_i32(&state.sse.as_ref().unwrap().xmm[0], lane)),
        [i32::MIN, i32::MIN, 2, 0]
    );
    assert_eq!(
        state.sse.as_ref().unwrap().mxcsr & 0x3f,
        (1 << 0) | (1 << 5),
        "masked invalid and precision flags are sticky"
    );
}

#[test]
fn a7_2b_vcvtps2dq_vex256_memory_width_fault_and_xcr0_ordering() {
    let forms: [(&[u8], &[(u64, usize)]); 3] = [
        (&[0xc5, 0xf9, 0x5b, 0x00], &[(DATA, 16)]), // VCVTPS2DQ xmm0,m128
        (&[0xc5, 0xfa, 0x5b, 0x00], &[(DATA, 16)]), // VCVTTPS2DQ xmm0,m128
        (&[0xc5, 0xfd, 0x5b, 0x00], &[(DATA, 16), (DATA + 16, 16)]), // VCVTPS2DQ ymm0,m256
    ];
    for (code, expected_reads) in forms {
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b111);
        state.gpr[Register::Rax as usize] = DATA;
        let mut memory = FpReadTraceMemory::new(code, None);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Advanced),
            "{code:02x?}: {outcome:?}"
        );
        assert_eq!(&memory.reads, expected_reads, "{code:02x?}");
    }

    // An XCR0 violation must win before the source read or any destination change.
    let code = [0xc5, 0xfd, 0x5b, 0x00]; // VCVTPS2DQ ymm0,[rax]
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b001);
    state.gpr[Register::Rax as usize] = DATA;
    state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
    state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
    let before = state.clone();
    let mut memory = FpReadTraceMemory::new(&code, None);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
    assert!(memory.reads.is_empty());
    assert_eq!(state, before);

    // A second-half page fault occurs before any conversion result or MXCSR flag commits.
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b111);
    state.gpr[Register::Rax as usize] = DATA;
    state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
    state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
    let before = state.clone();
    let mut memory = FpReadTraceMemory::new(&code, Some(DATA + 16));
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 14));
    assert_eq!(memory.reads, vec![(DATA, 16), (DATA + 16, 16)]);
    assert_eq!(state, before);
}

#[test]
fn a7_2b_vc_double_to_dword_decode_widths_and_wig() {
    use od_isa::long_decode::{SseFpMiscKind as Kind, SseFpShape as Shape};

    let cases: [(&[u8], Kind, u32); 4] = [
        (&[0xc5, 0xfb, 0xe6, 0xc1], Kind::Cvtpd2dq, 128),
        (&[0xc4, 0xe1, 0xff, 0xe6, 0xc1], Kind::Cvtpd2dq, 256), // W=1 is WIG
        (&[0xc5, 0xf9, 0xe6, 0xc1], Kind::Cvttpd2dq, 128),
        (&[0xc4, 0xe1, 0xfd, 0xe6, 0xc1], Kind::Cvttpd2dq, 256), // W=1 is WIG
    ];
    for (code, kind, bits) in cases {
        let decoded =
            long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                .unwrap_or_else(|error| panic!("{code:02x?}: {error:?}"));
        assert!(
            matches!(
                decoded.operation,
                Operation::VexFpMisc {
                    kind: actual_kind,
                    shape: Shape::Packed64,
                    bits: actual_bits,
                    destination: 0,
                    src1: 0,
                    source: Sse3Source::Register(1),
                    ..
                } if actual_kind == kind && actual_bits == bits
            ),
            "{code:02x?}: {:?}",
            decoded.operation
        );
    }
}

#[test]
fn a7_2b_vc_double_to_dword_rounding_truncation_and_masked_bounds() {
    // VCVTPD2DQ xmm0,xmm1: packed source is m128/XMM, result is two dwords,
    // and VEX zeroes both the unused XMM half and upper YMM state.
    let cvt128 = [0xc5, 0xfb, 0xe6, 0xc1];
    let mut state = state_with(CR4_OSXSAVE);
    state.sse.as_mut().unwrap().xmm[1] = f64x2(1.5, 2.5);
    state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
    let mut memory = Ram::new(CODE, &cvt128);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(
        [0, 1].map(|lane| get_i32(&state.sse.as_ref().unwrap().xmm[0], lane)),
        [2, 2],
        "MXCSR nearest-even rounding"
    );
    assert_eq!(&state.sse.as_ref().unwrap().xmm[0][8..], &[0; 8]);
    assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
    assert_ne!(state.sse.as_ref().unwrap().mxcsr & (1 << 5), 0, "PE sticks");

    // VCVTTPD2DQ ignores MXCSR.RC and truncates toward zero.
    let cvtt128 = [0xc5, 0xf9, 0xe6, 0xc1];
    let mut state = state_with(CR4_OSXSAVE);
    state.sse.as_mut().unwrap().mxcsr = 0x1f80 | (2 << 13); // toward +infinity
    state.sse.as_mut().unwrap().xmm[1] = f64x2(1.9, -1.9);
    let mut memory = Ram::new(CODE, &cvtt128);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(
        [0, 1].map(|lane| get_i32(&state.sse.as_ref().unwrap().xmm[0], lane)),
        [1, -1]
    );

    // The signed lower boundary is independently representable. Keep both
    // conversions free of an unrelated invalid lane so IE must remain clear.
    for code in [cvt128, cvtt128] {
        let mut state = state_with(CR4_OSXSAVE);
        state.sse.as_mut().unwrap().xmm[1] = f64x2(-2147483648.0, 2147483647.0);
        let mut memory = Ram::new(CODE, &code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
        assert_eq!(
            [0, 1].map(|lane| get_i32(&state.sse.as_ref().unwrap().xmm[0], lane)),
            [i32::MIN, i32::MAX]
        );
        assert_eq!(state.sse.as_ref().unwrap().mxcsr & 1, 0, "-2^31 is valid");
    }

    // VEX.256 has four binary64 inputs and keeps four signed dwords in XMM.
    // Masked out-of-range values return integer indefinite; -2^31 is valid.
    let cvt256 = [0xc5, 0xff, 0xe6, 0xc1];
    let mut state = state_with(CR4_OSXSAVE);
    state.sse.as_mut().unwrap().xmm[1] = f64x2(2147483648.0, -2147483648.0);
    state.sse.as_mut().unwrap().ymm_hi[1] = f64x2(1.5, -2.5);
    state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
    let mut memory = Ram::new(CODE, &cvt256);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(
        [0, 1, 2, 3].map(|lane| get_i32(&state.sse.as_ref().unwrap().xmm[0], lane)),
        [i32::MIN, i32::MIN, 2, -2]
    );
    assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
    assert_eq!(
        state.sse.as_ref().unwrap().mxcsr & 0x3f,
        (1 << 0) | (1 << 5),
        "masked invalid and precision are sticky"
    );

    // Truncating VEX.256 variant uses the same m256/YMM source width.
    let cvtt256 = [0xc5, 0xfd, 0xe6, 0xc1];
    let mut state = state_with(CR4_OSXSAVE);
    state.sse.as_mut().unwrap().mxcsr = 0x1f80 | (2 << 13); // toward +infinity
    state.sse.as_mut().unwrap().xmm[1] = f64x2(2147483648.0, -2147483649.0);
    state.sse.as_mut().unwrap().ymm_hi[1] = f64x2(1.9, -1.9);
    let mut memory = Ram::new(CODE, &cvtt256);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(
        [0, 1, 2, 3].map(|lane| get_i32(&state.sse.as_ref().unwrap().xmm[0], lane)),
        [i32::MIN, i32::MIN, 1, -1]
    );
    assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
    assert_eq!(
        state.sse.as_ref().unwrap().mxcsr & 0x3f,
        (1 << 0) | (1 << 5),
        "both signed overflows are indefinite and inexact values set PE"
    );
}

#[test]
fn a7_2b_vc_double_to_dword_memory_width_and_fault_atomicity() {
    let forms: [(&[u8], &[(u64, usize)]); 4] = [
        (&[0xc5, 0xfb, 0xe6, 0x00], &[(DATA, 16)]), // VCVTPD2DQ xmm0,m128
        (&[0xc5, 0xf9, 0xe6, 0x00], &[(DATA, 16)]), // VCVTTPD2DQ xmm0,m128
        (&[0xc5, 0xff, 0xe6, 0x00], &[(DATA, 16), (DATA + 16, 16)]), // VCVTPD2DQ xmm0,m256
        (&[0xc5, 0xfd, 0xe6, 0x00], &[(DATA, 16), (DATA + 16, 16)]), // VCVTTPD2DQ xmm0,m256
    ];
    for (code, expected_reads) in forms {
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b111);
        state.gpr[Register::Rax as usize] = DATA;
        let mut memory = FpReadTraceMemory::new(code, None);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Advanced),
            "{code:02x?}: {outcome:?}"
        );
        assert_eq!(&memory.reads, expected_reads, "{code:02x?}");
    }

    // The second 16-byte read faults before destination or MXCSR changes.
    let code = [0xc5, 0xff, 0xe6, 0x00]; // VCVTPD2DQ xmm0,m256
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b111);
    state.gpr[Register::Rax as usize] = DATA;
    state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
    state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
    state.sse.as_mut().unwrap().mxcsr |= 1 << 5;
    let before = state.clone();
    let mut memory = FpReadTraceMemory::new(&code, Some(DATA + 16));
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 14));
    assert_eq!(memory.reads, vec![(DATA, 16), (DATA + 16, 16)]);
    assert_eq!(state, before);
}

#[test]
fn a7_2b_vc_double_to_dword_mixed_half_unmasked_invalid_suppresses_precision() {
    const CR4_BASE: u64 = 1 << 5;
    const CR4_OSXMMEXCPT: u64 = 1 << 10;
    const CR4_OSXSAVE: u64 = 1 << 18;
    for (code, invalid_in_high_half) in [
        ([0xc5, 0xff, 0xe6, 0xc1], false), // VCVTPD2DQ xmm0,ymm1
        ([0xc5, 0xff, 0xe6, 0xc1], true),
        ([0xc5, 0xfd, 0xe6, 0xc1], false), // VCVTTPD2DQ xmm0,ymm1
        ([0xc5, 0xfd, 0xe6, 0xc1], true),
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        state.activity = Some(od_isa::CpuActivity::Running);
        state.sti_shadow = Some(od_isa::StiShadow::Clear);
        state.cr4 = Some(CR4_BASE | CR4_OSFXSR | CR4_OSXSAVE | CR4_OSXMMEXCPT);
        state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
        let low = if invalid_in_high_half {
            f64x2(1.5, 2.5)
        } else {
            f64x2(2147483648.0, 1.5)
        };
        let high = if invalid_in_high_half {
            f64x2(2147483648.0, 3.5)
        } else {
            f64x2(2.5, 4.5)
        };
        state.sse.as_mut().unwrap().xmm[1] = low;
        state.sse.as_mut().unwrap().ymm_hi[1] = high;
        state.sse.as_mut().unwrap().mxcsr = 0x1f80 & !(1 << 7); // unmask invalid
        let before = state.clone();
        let mut memory = Ram::new(CODE, &code);
        let result = execute::run_with_cpuid_profile(
            &mut state,
            &mut memory,
            execute::RunConfig {
                instruction_budget: 1,
                stop_rip: None,
                context: AccessContext::default(),
            },
            &od_isa::cpuid::CpuidProfile::OdX8664V2Windows,
            || false,
        );
        assert!(
            matches!(
                result.exit,
                execute::RunExit::Fault(ref fault) if fault.vector == 19
            ),
            "code={code:02x?}, high_half={invalid_in_high_half}: {result:?}"
        );
        assert_eq!(result.instructions_executed, 0);
        assert_eq!(state.rip, before.rip);
        assert_eq!(
            state.sse.as_ref().unwrap().xmm[0],
            before.sse.as_ref().unwrap().xmm[0]
        );
        assert_eq!(
            state.sse.as_ref().unwrap().ymm_hi[0],
            before.sse.as_ref().unwrap().ymm_hi[0]
        );
        assert_eq!(
            state.sse.as_ref().unwrap().mxcsr,
            (0x1f80 & !(1 << 7)) | 1,
            "masked PE in the opposite half is suppressed on first #XM"
        );
    }
}

#[test]
fn a7_2b_vcvtdq2ps_decode_wig_l_and_reserved_vvvv() {
    use od_isa::long_decode::{SseFpMiscKind as Kind, SseFpShape as Shape};

    let cases: [(&[u8], u32); 4] = [
        (&[0xc5, 0xf8, 0x5b, 0xc1], 128),
        (&[0xc4, 0xe1, 0xf8, 0x5b, 0xc1], 128), // W=1 is WIG
        (&[0xc5, 0xfc, 0x5b, 0xc1], 256),
        (&[0xc4, 0xe1, 0xfc, 0x5b, 0xc1], 256), // W=1 is WIG
    ];
    for (code, bits) in cases {
        let decoded =
            long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                .unwrap_or_else(|error| panic!("{code:02x?}: {error:?}"));
        assert!(
            matches!(
                decoded.operation,
                Operation::VexFpMisc {
                    kind: Kind::Cvtdq2ps,
                    shape: Shape::Packed32,
                    bits: actual_bits,
                    destination: 0,
                    src1: 0,
                    source: Sse3Source::Register(1),
                    ..
                } if actual_bits == bits
            ),
            "{code:02x?}: {:?}",
            decoded.operation
        );
    }
    let bad_vvvv = [0xc5, 0xf0, 0x5b, 0xc1];
    assert!(matches!(
        long_decode::decode(
            &mut Ram::new(CODE, &bad_vvvv),
            CODE,
            AccessContext::default()
        ),
        Err(long_decode::DecodeError::Invalid { .. })
    ));
}

#[test]
fn a7_2b_vcvtdq2ps_rounds_exactly_and_sets_precision_for_all_mxcsr_modes() {
    let code = [0xc5, 0xfc, 0x5b, 0xc1]; // VCVTDQ2PS ymm0,ymm1
    let values = [
        16_777_216,
        16_777_217,
        -16_777_216,
        -16_777_217,
        i32::MAX,
        i32::MIN,
        0,
        -1,
    ];
    let cases: [(u32, [u32; 8]); 4] = [
        (
            0,
            [
                0x4b80_0000,
                0x4b80_0000,
                0xcb80_0000,
                0xcb80_0000,
                0x4f00_0000,
                0xcf00_0000,
                0x0000_0000,
                0xbf80_0000,
            ],
        ),
        (
            1,
            [
                0x4b80_0000,
                0x4b80_0000,
                0xcb80_0000,
                0xcb80_0001,
                0x4eff_ffff,
                0xcf00_0000,
                0x0000_0000,
                0xbf80_0000,
            ],
        ),
        (
            2,
            [
                0x4b80_0000,
                0x4b80_0001,
                0xcb80_0000,
                0xcb80_0000,
                0x4f00_0000,
                0xcf00_0000,
                0x0000_0000,
                0xbf80_0000,
            ],
        ),
        (
            3,
            [
                0x4b80_0000,
                0x4b80_0000,
                0xcb80_0000,
                0xcb80_0000,
                0x4eff_ffff,
                0xcf00_0000,
                0x0000_0000,
                0xbf80_0000,
            ],
        ),
    ];
    for (rc, expected) in cases {
        let mut state = state_with(CR4_OSXSAVE);
        state.sse.as_mut().unwrap().xmm[1] = i32x4(values[0], values[1], values[2], values[3]);
        state.sse.as_mut().unwrap().ymm_hi[1] = i32x4(values[4], values[5], values[6], values[7]);
        state.sse.as_mut().unwrap().mxcsr = 0x1f80 | (rc << 13) | 1; // retain old IE sticky
        let mut memory = Ram::new(CODE, &code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Advanced),
            "RC={rc}: {outcome:?}"
        );
        let sse = state.sse.as_ref().unwrap();
        let actual = [
            [0, 1, 2, 3].map(|lane| get_f32(&sse.xmm[0], lane).to_bits()),
            [0, 1, 2, 3].map(|lane| get_f32(&sse.ymm_hi[0], lane).to_bits()),
        ]
        .concat();
        assert_eq!(actual, expected, "MXCSR.RC={rc}");
        assert_eq!(sse.mxcsr & 0x3f, 1 | (1 << 5), "PE plus prior IE sticks");
    }

    // VEX.128 converts exactly four dwords and zeroes YMM[255:128].
    let code = [0xc5, 0xf8, 0x5b, 0xc1];
    let mut state = state_with(CR4_OSXSAVE);
    state.sse.as_mut().unwrap().xmm[1] = i32x4(16_777_216, -16_777_216, i32::MAX, i32::MIN);
    state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
    let mut memory = Ram::new(CODE, &code);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(
        [0, 1, 2, 3].map(|lane| get_f32(&state.sse.as_ref().unwrap().xmm[0], lane).to_bits()),
        [0x4b80_0000, 0xcb80_0000, 0x4f00_0000, 0xcf00_0000]
    );
    assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
}

#[test]
fn a7_2b_vcvtdq2ps_masked_and_unmasked_precision_crosses_vex256_halves() {
    const CR4_BASE: u64 = 1 << 5;
    const CR4_OSXMMEXCPT: u64 = 1 << 10;
    const CR4_OSXSAVE: u64 = 1 << 18;
    let code = [0xc5, 0xfc, 0x5b, 0xc1]; // VCVTDQ2PS ymm0,ymm1
    for inexact_in_high_half in [false, true] {
        let mut source_low = [0; 4];
        let mut source_high = [0; 4];
        if inexact_in_high_half {
            source_high[2] = 16_777_217;
        } else {
            source_low[2] = 16_777_217;
        }

        // Masked PE is sticky and the conversion commits in either half.
        let mut masked = state_with(CR4_OSXSAVE);
        masked.sse.as_mut().unwrap().xmm[1] =
            i32x4(source_low[0], source_low[1], source_low[2], source_low[3]);
        masked.sse.as_mut().unwrap().ymm_hi[1] = i32x4(
            source_high[0],
            source_high[1],
            source_high[2],
            source_high[3],
        );
        let mut memory = Ram::new(CODE, &code);
        let outcome = execute::step(&mut masked, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
        assert_ne!(masked.sse.as_ref().unwrap().mxcsr & (1 << 5), 0);
        let dest = if inexact_in_high_half {
            &masked.sse.as_ref().unwrap().ymm_hi[0]
        } else {
            &masked.sse.as_ref().unwrap().xmm[0]
        };
        assert_eq!(get_f32(dest, 2).to_bits(), 0x4b80_0000);

        // Unmasked PE from a single half raises #XM before destination/RIP commit.
        let mut unmasked = state_with(CR4_OSXSAVE);
        unmasked.activity = Some(od_isa::CpuActivity::Running);
        unmasked.sti_shadow = Some(od_isa::StiShadow::Clear);
        unmasked.cr4 = Some(CR4_BASE | CR4_OSFXSR | CR4_OSXSAVE | CR4_OSXMMEXCPT);
        unmasked.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
        unmasked.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
        unmasked.sse.as_mut().unwrap().xmm[1] =
            i32x4(source_low[0], source_low[1], source_low[2], source_low[3]);
        unmasked.sse.as_mut().unwrap().ymm_hi[1] = i32x4(
            source_high[0],
            source_high[1],
            source_high[2],
            source_high[3],
        );
        unmasked.sse.as_mut().unwrap().mxcsr = 0x1f80 & !(1 << 12); // unmask PE
        let before = unmasked.clone();
        let mut memory = Ram::new(CODE, &code);
        let result = execute::run_with_cpuid_profile(
            &mut unmasked,
            &mut memory,
            execute::RunConfig {
                instruction_budget: 1,
                stop_rip: None,
                context: AccessContext::default(),
            },
            &od_isa::cpuid::CpuidProfile::OdX8664V2Windows,
            || false,
        );
        assert!(
            matches!(result.exit, execute::RunExit::Fault(ref fault) if fault.vector == 19),
            "high_half={inexact_in_high_half}: {result:?}"
        );
        assert_eq!(result.instructions_executed, 0);
        assert_eq!(unmasked.rip, before.rip);
        assert_eq!(
            unmasked.sse.as_ref().unwrap().xmm[0],
            before.sse.as_ref().unwrap().xmm[0]
        );
        assert_eq!(
            unmasked.sse.as_ref().unwrap().ymm_hi[0],
            before.sse.as_ref().unwrap().ymm_hi[0]
        );
        assert_eq!(unmasked.sse.as_ref().unwrap().mxcsr & 0x3f, 1 << 5);
    }
}

#[test]
fn a7_2b_vcvtdq2ps_memory_width_unaligned_and_page_fault_atomicity() {
    const PAGE_BOUNDARY: u64 = 0x30000;
    let forms: [(&[u8], usize, Vec<(u64, usize)>); 2] = [
        (&[0xc5, 0xf8, 0x5b, 0x00], 16, vec![(DATA + 1, 16)]), // VEX.128 m128
        (
            &[0xc5, 0xfc, 0x5b, 0x00],
            32,
            vec![(DATA + 1, 16), (DATA + 17, 16)],
        ), // VEX.256 m256
    ];
    for (code, bytes, expected_reads) in forms {
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b111);
        state.gpr[Register::Rax as usize] = DATA + 1; // VEX permits unaligned sources
        let mut memory = FpReadTraceMemory::new(code, None);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Advanced),
            "{code:02x?}: {outcome:?}"
        );
        assert_eq!(expected_reads.iter().map(|(_, n)| n).sum::<usize>(), bytes);
        assert_eq!(memory.reads, expected_reads, "{code:02x?}");
    }

    // Both source widths straddle the boundary; the fault is attributed to the
    // exact second page, and no destination or sticky MXCSR bit commits.
    for code in [
        [0xc5, 0xf8, 0x5b, 0x00], // VEX.128 m128
        [0xc5, 0xfc, 0x5b, 0x00], // VEX.256 m256
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b111);
        state.gpr[Register::Rax as usize] = PAGE_BOUNDARY - 8;
        state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
        state.sse.as_mut().unwrap().mxcsr |= 1 << 2;
        let before = state.clone();
        let mut memory = FpReadTraceMemory::new(&code, Some(PAGE_BOUNDARY));
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(
                outcome,
                StepOutcome::Fault(ref fault)
                    if fault.vector == 14
                        && fault.error_code == Some(0)
                        && fault.linear_address == Some(PAGE_BOUNDARY)
            ),
            "{code:02x?}: {outcome:?}"
        );
        assert_eq!(memory.reads, vec![(PAGE_BOUNDARY - 8, 16)]);
        assert_eq!(state, before, "{code:02x?}");
    }
}

#[test]
fn a7_2b_vcvtps2dq_unmasked_invalid_raises_xm_before_commit() {
    const CR4_BASE: u64 = 1 << 5;
    const CR4_OSXMMEXCPT: u64 = 1 << 10;
    const CR4_OSXSAVE: u64 = 1 << 18;
    let code = [0xc5, 0xfd, 0x5b, 0xc1]; // VCVTPS2DQ ymm0,ymm1
    // Intel SDM's FP::Prioritize_Exceptions suppresses post-computation flags
    // when the aggregate SIMD operand has an unmasked pre-computation exception.
    // Exercise an invalid conversion in either 128-bit half alongside masked PE
    // conditions in both halves.
    for invalid_in_high_half in [false, true] {
        let mut state = state_with(CR4_OSXSAVE);
        state.activity = Some(od_isa::CpuActivity::Running);
        state.sti_shadow = Some(od_isa::StiShadow::Clear);
        state.cr4 = Some(CR4_BASE | CR4_OSFXSR | CR4_OSXSAVE | CR4_OSXMMEXCPT);
        state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
        let low = if invalid_in_high_half {
            f32x4(1.5, 2.5, 3.5, 4.5)
        } else {
            f32x4(2147483648.0, 1.5, 2.5, 3.5)
        };
        let high = if invalid_in_high_half {
            f32x4(2147483648.0, 4.5, 5.5, 6.5)
        } else {
            f32x4(-2147483648.0, 4.5, 5.5, 6.5)
        };
        state.sse.as_mut().unwrap().xmm[1] = low;
        state.sse.as_mut().unwrap().ymm_hi[1] = high;
        state.sse.as_mut().unwrap().mxcsr = 0x1f80 & !(1 << 7); // unmask invalid
        let before = state.clone();
        let mut memory = Ram::new(CODE, &code);
        let result = execute::run_with_cpuid_profile(
            &mut state,
            &mut memory,
            execute::RunConfig {
                instruction_budget: 1,
                stop_rip: None,
                context: AccessContext::default(),
            },
            &od_isa::cpuid::CpuidProfile::OdX8664V2Windows,
            || false,
        );
        assert!(
            matches!(
                result.exit,
                execute::RunExit::Fault(ref fault) if fault.vector == 19
            ),
            "high_half={invalid_in_high_half}: {result:?}"
        );
        assert_eq!(result.instructions_executed, 0);
        assert_eq!(state.rip, before.rip);
        assert_eq!(
            state.sse.as_ref().unwrap().xmm[0],
            before.sse.as_ref().unwrap().xmm[0]
        );
        assert_eq!(
            state.sse.as_ref().unwrap().ymm_hi[0],
            before.sse.as_ref().unwrap().ymm_hi[0]
        );
        assert_eq!(
            state.sse.as_ref().unwrap().mxcsr,
            (0x1f80 & !(1 << 7)) | (1 << 0),
            "high_half={invalid_in_high_half}: unmasked IE suppresses masked post PE on this fault"
        );
    }
}

#[test]
fn a7_2b_vex256_addps_unmasked_invalid_suppresses_precision_across_lanes() {
    const CR4_BASE: u64 = 1 << 5;
    const CR4_OSXMMEXCPT: u64 = 1 << 10;
    const CR4_OSXSAVE: u64 = 1 << 18;
    let code = [0xc5, 0xf4, 0x58, 0xc2]; // VADDPS ymm0,ymm1,ymm2
    for invalid_in_high_half in [false, true] {
        let mut state = state_with(CR4_OSXSAVE);
        state.activity = Some(od_isa::CpuActivity::Running);
        state.sti_shadow = Some(od_isa::StiShadow::Clear);
        state.cr4 = Some(CR4_BASE | CR4_OSFXSR | CR4_OSXSAVE | CR4_OSXMMEXCPT);
        let invalid = f32::from_bits(0x7f80_0001); // signaling NaN -> pre-computation IE
        let inexact = f32::from_bits(0x3380_0000); // 2^-24, inexact when added to 1.0
        let low = if invalid_in_high_half {
            f32x4(1.0, 1.0, 1.0, 1.0)
        } else {
            f32x4(invalid, 1.0, 1.0, 1.0)
        };
        let high = if invalid_in_high_half {
            f32x4(invalid, 1.0, 1.0, 1.0)
        } else {
            f32x4(1.0, 1.0, 1.0, 1.0)
        };
        state.sse.as_mut().unwrap().xmm[1] = low;
        state.sse.as_mut().unwrap().ymm_hi[1] = high;
        state.sse.as_mut().unwrap().xmm[2] = f32x4(0.0, inexact, 0.0, 0.0);
        state.sse.as_mut().unwrap().ymm_hi[2] = f32x4(0.0, inexact, 0.0, 0.0);
        state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
        state.sse.as_mut().unwrap().mxcsr = 0x1f80 & !(1 << 7); // unmask IE
        let before = state.clone();
        let mut memory = Ram::new(CODE, &code);
        let result = execute::run_with_cpuid_profile(
            &mut state,
            &mut memory,
            execute::RunConfig {
                instruction_budget: 1,
                stop_rip: None,
                context: AccessContext::default(),
            },
            &od_isa::cpuid::CpuidProfile::OdX8664V2Windows,
            || false,
        );
        assert!(
            matches!(
                result.exit,
                execute::RunExit::Fault(ref fault) if fault.vector == 19
            ),
            "high_half={invalid_in_high_half}: {result:?}"
        );
        assert_eq!(result.instructions_executed, 0);
        assert_eq!(state.rip, before.rip);
        assert_eq!(
            state.sse.as_ref().unwrap().xmm[0],
            before.sse.as_ref().unwrap().xmm[0]
        );
        assert_eq!(
            state.sse.as_ref().unwrap().ymm_hi[0],
            before.sse.as_ref().unwrap().ymm_hi[0]
        );
        assert_eq!(
            state.sse.as_ref().unwrap().mxcsr,
            (0x1f80 & !(1 << 7)) | (1 << 0),
            "high_half={invalid_in_high_half}: VADDPS reports IE before PE"
        );
    }
}

#[test]
fn a7_2b_vcvtps2pd_vcvtpd2ps_decode_wig_width_and_reserved_vvvv() {
    use od_isa::long_decode::{SseFpMiscKind as Kind, SseFpShape as Shape};

    let cases: [(&[u8], Kind, Shape, u32); 8] = [
        (
            &[0xc5, 0xf8, 0x5a, 0xc1],
            Kind::Cvtps2pd,
            Shape::Packed32,
            128,
        ),
        (
            &[0xc4, 0xe1, 0xf8, 0x5a, 0xc1],
            Kind::Cvtps2pd,
            Shape::Packed32,
            128,
        ),
        (
            &[0xc5, 0xfc, 0x5a, 0xc1],
            Kind::Cvtps2pd,
            Shape::Packed32,
            256,
        ),
        (
            &[0xc4, 0xe1, 0xfc, 0x5a, 0xc1],
            Kind::Cvtps2pd,
            Shape::Packed32,
            256,
        ),
        (
            &[0xc5, 0xf9, 0x5a, 0xc1],
            Kind::Cvtpd2ps,
            Shape::Packed64,
            128,
        ),
        (
            &[0xc4, 0xe1, 0xf9, 0x5a, 0xc1],
            Kind::Cvtpd2ps,
            Shape::Packed64,
            128,
        ),
        (
            &[0xc5, 0xfd, 0x5a, 0xc1],
            Kind::Cvtpd2ps,
            Shape::Packed64,
            256,
        ),
        (
            &[0xc4, 0xe1, 0xfd, 0x5a, 0xc1],
            Kind::Cvtpd2ps,
            Shape::Packed64,
            256,
        ),
    ];
    for (code, kind, shape, bits) in cases {
        let decoded =
            long_decode::decode(&mut Ram::new(CODE, code), CODE, AccessContext::default())
                .unwrap_or_else(|error| panic!("{code:02x?}: {error:?}"));
        assert!(
            matches!(
                decoded.operation,
                Operation::VexFpMisc {
                    kind: actual_kind,
                    shape: actual_shape,
                    bits: actual_bits,
                    src1: 0,
                    source: Sse3Source::Register(1),
                    ..
                } if actual_kind == kind && actual_shape == shape && actual_bits == bits
            ),
            "{code:02x?}: {:?}",
            decoded.operation
        );
    }

    for (code, vvvv) in [
        (&[0xc5, 0xf0, 0x5a, 0xc1][..], "VCVTPS2PD"),
        (&[0xc5, 0xf1, 0x5a, 0xc1][..], "VCVTPD2PS"),
    ] {
        assert!(
            matches!(
                long_decode::decode(&mut Ram::new(CODE, code), CODE, AccessContext::default()),
                Err(long_decode::DecodeError::Invalid { .. })
            ),
            "{vvvv}: {code:02x?} must decode as #UD"
        );
    }
}

#[test]
fn a7_2b_vcvtps2pd_widens_exactly_and_honors_daz_denormal_and_signaling_nan() {
    const MXCSR_DE: u32 = 1 << 1;
    const MXCSR_IE: u32 = 1;
    const MXCSR_DAZ: u32 = 1 << 6;

    let code128 = [0xc5, 0xf8, 0x5a, 0xc1];
    let mut narrow_source = state_with(CR4_OSXSAVE);
    narrow_source.sse.as_mut().unwrap().xmm[1] = f32x4(1.25, -2.5, 99.0, -101.0);
    narrow_source.sse.as_mut().unwrap().xmm[0] = [0xa5; 16];
    narrow_source.sse.as_mut().unwrap().ymm_hi[0] = [0x5a; 16];
    let mut memory = Ram::new(CODE, &code128);
    let outcome = execute::step(&mut narrow_source, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(
        [0, 1].map(|i| get_f64(&narrow_source.sse.as_ref().unwrap().xmm[0], i).to_bits()),
        [1.25f64.to_bits(), (-2.5f64).to_bits()]
    );
    assert_eq!(narrow_source.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);

    // L=1 consumes the four binary32 values in XMM and writes four binary64
    // values across YMM. Exact widening sets neither PE nor rounding flags.
    let code = [0xc5, 0xfc, 0x5a, 0xc1];
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b111);
    state.sse.as_mut().unwrap().xmm[1][..4]
        .copy_from_slice(&f32::MIN_POSITIVE.to_bits().to_le_bytes());
    state.sse.as_mut().unwrap().xmm[1][4..8].copy_from_slice(&(-0.0f32).to_bits().to_le_bytes());
    state.sse.as_mut().unwrap().xmm[1][8..12]
        .copy_from_slice(&f32::INFINITY.to_bits().to_le_bytes());
    state.sse.as_mut().unwrap().xmm[1][12..16].copy_from_slice(&1.5f32.to_bits().to_le_bytes());
    state.sse.as_mut().unwrap().xmm[0] = [0xa5; 16];
    state.sse.as_mut().unwrap().ymm_hi[0] = [0x5a; 16];
    let mut memory = Ram::new(CODE, &code);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let sse = state.sse.as_ref().unwrap();
    assert_eq!(
        [0, 1].map(|i| get_f64(&sse.xmm[0], i).to_bits()),
        [f64::from(f32::MIN_POSITIVE).to_bits(), (-0.0f64).to_bits()]
    );
    assert_eq!(
        [0, 1].map(|i| get_f64(&sse.ymm_hi[0], i)),
        [f64::INFINITY, 1.5]
    );
    assert_eq!(
        sse.mxcsr & 0x3f,
        0,
        "normal exact widening does not invent PE/DE"
    );

    // A binary32 subnormal widens exactly and raises DE unless DAZ converts it
    // to a signed zero. The conversion itself never raises PE.
    let mut subnormal = state_with(CR4_OSXSAVE);
    subnormal.xcr0 = Some(0b111);
    subnormal.sse.as_mut().unwrap().xmm[1] = f32x4(f32::from_bits(1), -0.0, 2.0, 3.0);
    let mut memory = Ram::new(CODE, &code);
    let outcome = execute::step(&mut subnormal, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(state.sse.as_ref().unwrap().mxcsr & 0x3f, 0);
    assert_eq!(subnormal.sse.as_ref().unwrap().mxcsr & 0x3f, MXCSR_DE);
    assert_eq!(
        get_f64(&subnormal.sse.as_ref().unwrap().xmm[0], 0),
        f64::from(f32::from_bits(1))
    );

    subnormal.sse.as_mut().unwrap().mxcsr =
        (subnormal.sse.as_ref().unwrap().mxcsr | MXCSR_DAZ) & !MXCSR_DE;
    subnormal.sse.as_mut().unwrap().xmm[0] = [0x77; 16];
    subnormal.sse.as_mut().unwrap().xmm[1][..4]
        .copy_from_slice(&(-f32::from_bits(1)).to_bits().to_le_bytes());
    subnormal.rip = CODE;
    let mut memory = Ram::new(CODE, &code);
    let outcome = execute::step(&mut subnormal, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(
        get_f64(&subnormal.sse.as_ref().unwrap().xmm[0], 0).to_bits(),
        1 << 63,
        "DAZ preserves the sign of a negative subnormal as -0.0"
    );
    assert_eq!(subnormal.sse.as_ref().unwrap().mxcsr & 0x3f, 0);

    let mut signaling = state_with(CR4_OSXSAVE);
    signaling.sse.as_mut().unwrap().xmm[1] = f32x4(f32::from_bits(0x7f80_0001), 2.0, 3.0, 4.0);
    let mut memory = Ram::new(CODE, &code);
    let outcome = execute::step(&mut signaling, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_ne!(signaling.sse.as_ref().unwrap().mxcsr & MXCSR_IE, 0);
    assert_eq!(signaling.sse.as_ref().unwrap().mxcsr & (1 << 5), 0);
    assert!(get_f64(&signaling.sse.as_ref().unwrap().xmm[0], 0).is_nan());
    assert_ne!(
        get_f64(&signaling.sse.as_ref().unwrap().xmm[0], 0).to_bits() & (1 << 51),
        0,
        "signaling NaN is quieted"
    );

    let mut quiet = state_with(CR4_OSXSAVE);
    quiet.sse.as_mut().unwrap().xmm[1] = f32x4(f32::from_bits(0x7fc0_1234), 2.0, 3.0, 4.0);
    let mut memory = Ram::new(CODE, &code);
    let outcome = execute::step(&mut quiet, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(quiet.sse.as_ref().unwrap().mxcsr & 0x3f, 0);
    assert!(get_f64(&quiet.sse.as_ref().unwrap().xmm[0], 0).is_nan());
    assert_ne!(
        get_f64(&quiet.sse.as_ref().unwrap().xmm[0], 0).to_bits() & (1 << 51),
        0
    );
}

#[test]
fn a7_2b_vcvtpd2ps_rounding_and_exception_masks_cover_both_widths() {
    const CR4_BASE: u64 = 1 << 5;
    const CR4_OSXMMEXCPT: u64 = 1 << 10;
    const CR4_OSXSAVE: u64 = 1 << 18;
    const MXCSR_IE: u32 = 1;
    const MXCSR_OE: u32 = 1 << 3;
    const MXCSR_UE: u32 = 1 << 4;
    const MXCSR_PE: u32 = 1 << 5;
    let tie = 1.0 + 2f64.powi(-24);
    let code128 = [0xc5, 0xf9, 0x5a, 0xc1];
    let cases = [
        (0, [0x3f80_0000, 0xbf80_0000]),
        (1, [0x3f80_0000, 0xbf80_0001]),
        (2, [0x3f80_0001, 0xbf80_0000]),
        (3, [0x3f80_0000, 0xbf80_0000]),
    ];
    for (rc, expected) in cases {
        let mut state = state_with(CR4_OSXSAVE);
        state.sse.as_mut().unwrap().xmm[1] = f64x2(tie, -tie);
        state.sse.as_mut().unwrap().xmm[0] = [0xa5; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0x5a; 16];
        state.sse.as_mut().unwrap().mxcsr = 0x1f80 | (rc << 13);
        let mut memory = Ram::new(CODE, &code128);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Advanced),
            "RC={rc}: {outcome:?}"
        );
        let sse = state.sse.as_ref().unwrap();
        assert_eq!(
            [0, 1].map(|i| get_f32(&sse.xmm[0], i).to_bits()),
            expected,
            "RC={rc}"
        );
        assert_eq!(&sse.xmm[0][8..], &[0; 8]);
        assert_eq!(sse.ymm_hi[0], [0; 16]);
        assert_ne!(sse.mxcsr & MXCSR_PE, 0);
    }

    // Masked overflow, underflow/tiny, quiet NaN and signaling NaN flags/results.
    let code256 = [0xc5, 0xfd, 0x5a, 0xc1];
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b111);
    state.sse.as_mut().unwrap().xmm[1] = f64x2(f64::MAX, 2f64.powi(-150));
    state.sse.as_mut().unwrap().ymm_hi[1] = f64x2(
        f64::from_bits(0x7ff8_0000_0000_1234),
        f64::from_bits(0x7ff0_0000_0000_0001),
    );
    state.sse.as_mut().unwrap().ymm_hi[0] = [0xaa; 16];
    let mut memory = Ram::new(CODE, &code256);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let sse = state.sse.as_ref().unwrap();
    assert_eq!(get_f32(&sse.xmm[0], 0).to_bits(), f32::INFINITY.to_bits());
    assert_eq!(get_f32(&sse.xmm[0], 1).to_bits(), 0);
    assert!(get_f32(&sse.xmm[0], 2).is_nan());
    assert!(get_f32(&sse.xmm[0], 3).is_nan());
    assert_eq!(sse.ymm_hi[0], [0; 16]);
    assert_eq!(sse.mxcsr & 0x3f, MXCSR_IE | MXCSR_OE | MXCSR_UE | MXCSR_PE);

    // Every unmasked exception class faults before destination commit; its
    // architectural status bit is recorded, and no unrelated flag is invented.
    for (value, mask_bit, status) in [
        (f64::from_bits(0x7ff0_0000_0000_0001), 7, MXCSR_IE),
        (f64::MAX, 10, MXCSR_OE | MXCSR_PE),
        (2f64.powi(-150), 11, MXCSR_UE),
        (tie, 12, MXCSR_PE),
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        state.activity = Some(od_isa::CpuActivity::Running);
        state.sti_shadow = Some(od_isa::StiShadow::Clear);
        state.cr4 = Some(CR4_BASE | CR4_OSFXSR | CR4_OSXSAVE | CR4_OSXMMEXCPT);
        state.xcr0 = Some(0b111);
        state.sse.as_mut().unwrap().xmm[0] = [0xa5; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0x5a; 16];
        state.sse.as_mut().unwrap().xmm[1] = f64x2(value, 1.0);
        state.sse.as_mut().unwrap().mxcsr = 0x1f80 & !(1 << mask_bit);
        let before = state.clone();
        let mut memory = Ram::new(CODE, &code128);
        let result = execute::run_with_cpuid_profile(
            &mut state,
            &mut memory,
            execute::RunConfig {
                instruction_budget: 1,
                stop_rip: None,
                context: AccessContext::default(),
            },
            &od_isa::cpuid::CpuidProfile::OdX8664V2Windows,
            || false,
        );
        assert!(
            matches!(result.exit, execute::RunExit::Fault(ref fault) if fault.vector == 19),
            "{value:?}: {result:?}"
        );
        assert_eq!(state.rip, before.rip);
        assert_eq!(
            state.sse.as_ref().unwrap().xmm[0],
            before.sse.as_ref().unwrap().xmm[0]
        );
        assert_eq!(
            state.sse.as_ref().unwrap().ymm_hi[0],
            before.sse.as_ref().unwrap().ymm_hi[0]
        );
        assert_eq!(state.sse.as_ref().unwrap().mxcsr & 0x3f, status);
    }
}

#[test]
fn a7_2b_vcvtps2pd_vcvtpd2ps_memory_width_fault_atomicity_and_state_gates() {
    const PAGE_BOUNDARY: u64 = 0x30000;
    let forms: [(&[u8], usize); 4] = [
        (&[0xc5, 0xf8, 0x5a, 0x00], 8),  // VCVTPS2PD xmm,m64
        (&[0xc5, 0xfc, 0x5a, 0x00], 16), // VCVTPS2PD ymm,m128
        (&[0xc5, 0xf9, 0x5a, 0x00], 16), // VCVTPD2PS xmm,m128
        (&[0xc5, 0xfd, 0x5a, 0x00], 32), // VCVTPD2PS xmm,ymm/m256
    ];
    for (code, bytes) in forms {
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b111);
        state.gpr[Register::Rax as usize] = DATA + 1;
        let mut memory = FpReadTraceMemory::new(code, None);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Advanced),
            "{code:02x?}: {outcome:?}"
        );
        let expected_reads = if bytes == 32 {
            vec![(DATA + 1, 16), (DATA + 17, 16)]
        } else {
            vec![(DATA + 1, bytes)]
        };
        assert_eq!(memory.reads, expected_reads, "{code:02x?}");

        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b111);
        let fault_start = if bytes == 32 {
            PAGE_BOUNDARY - 16
        } else {
            PAGE_BOUNDARY - 4
        };
        state.gpr[Register::Rax as usize] = fault_start;
        state.sse.as_mut().unwrap().xmm[0] = [0xa5; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0x5a; 16];
        state.sse.as_mut().unwrap().mxcsr = 0x1f80 | (1 << 2);
        let before = state.clone();
        let mut memory = FpReadTraceMemory::new(code, Some(PAGE_BOUNDARY));
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 14 && fault.error_code == Some(0) && fault.linear_address == Some(PAGE_BOUNDARY)),
            "{code:02x?}: {outcome:?}"
        );
        let expected_fault_reads = if bytes == 32 {
            vec![(PAGE_BOUNDARY - 16, 16), (PAGE_BOUNDARY, 16)]
        } else {
            vec![(fault_start, bytes)]
        };
        assert_eq!(memory.reads, expected_fault_reads, "{code:02x?}");
        assert_eq!(state, before, "{code:02x?}");
    }

    // The shared CR4.OSXSAVE #UD case is covered by `vex_without_osxsave_is_ud`;
    // this instruction-specific check exercises the VEX.256 XCR0.YMM gate.
    let code = [0xc5, 0xfd, 0x5a, 0x00];
    let mut no_ymm = state_with(CR4_OSXSAVE);
    no_ymm.xcr0 = Some(0b011);
    no_ymm.gpr[Register::Rax as usize] = DATA;
    let mut memory = FpReadTraceMemory::new(&code, None);
    let outcome = execute::step(&mut no_ymm, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
    assert!(memory.reads.is_empty());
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

/// VROUND* imm8 is an eight-bit control byte, but only bits 3:0 are defined:
/// RC[1:0], MXCSR.RC select [2], and precision-exception suppression [3].
/// Exercise every imm8 value against all four MXCSR.RC values for each form.
#[test]
fn vex_round_family_exhausts_imm8_controls_and_all_forms() {
    let round_mode = |immediate: u8, mxcsr_rc: u8| {
        if immediate & 4 != 0 {
            mxcsr_rc
        } else {
            immediate & 3
        }
    };
    let rounded = |mode: u8, negative: bool| -> f64 {
        match (mode, negative) {
            (0, false) | (2, false) => 2.0,
            (0, true) | (1, true) => -2.0,
            (1, false) | (3, false) => 1.0,
            (2, true) | (3, true) => -1.0,
            _ => unreachable!(),
        }
    };

    for opcode in 0x08..=0x0b {
        for immediate in 0u8..=u8::MAX {
            for mxcsr_rc in 0u8..4 {
                let scalar = opcode >= 0x0a;
                let double = opcode == 0x09 || opcode == 0x0b;
                // Packed VEX.vvvv is reserved (encoded 1111 => decoded src1=0);
                // scalar forms use XMM0 as their merge source. VROUNDS* are LIG
                // and scalar forms always operate on XMM state.
                let src1 = if scalar { 0 } else { 0 };
                let vex_p1 = 1 | ((!src1 & 0xf) << 3);
                let code = [0xc4, 0xe3, vex_p1, opcode, 0xd1, immediate];
                let mut state = state_with(0);
                {
                    let sse = state.sse.as_mut().unwrap();
                    let mxcsr = (0x1f80 & !(3 << 13)) | (u32::from(mxcsr_rc) << 13);
                    sse.mxcsr = mxcsr;
                    sse.xmm[1] = if double {
                        f64x2(1.75, -1.75)
                    } else {
                        f32x4(1.75, -1.75, 0.0, -0.0)
                    };
                    sse.xmm[0] = if double {
                        f64x2(-13.25, 42.5)
                    } else {
                        f32x4(-13.25, 42.5, 7.5, -8.25)
                    };
                    sse.xmm[2] = [0xa5; 16];
                    sse.ymm_hi[2] = [0x5a; 16];
                }
                let mut memory = Ram::new(CODE, &code);
                let outcome = execute::step(&mut state, &mut memory, AccessContext::default())
                    .expect("VROUND register form");
                assert!(
                    matches!(outcome, StepOutcome::Advanced),
                    "{code:02x?}: {outcome:?}"
                );
                let sse = state.sse.as_ref().unwrap();
                let mode = round_mode(immediate, mxcsr_rc);
                let expected_pos = rounded(mode, false);
                let expected_neg = rounded(mode, true);
                if double {
                    assert_eq!(get_f64(&sse.xmm[2], 0), expected_pos, "{code:02x?}");
                    if scalar {
                        assert_eq!(get_f64(&sse.xmm[2], 1), 42.5, "scalar merge {code:02x?}");
                    } else {
                        assert_eq!(get_f64(&sse.xmm[2], 1), expected_neg, "{code:02x?}");
                    }
                } else {
                    assert_eq!(get_f32(&sse.xmm[2], 0), expected_pos as f32, "{code:02x?}");
                    if scalar {
                        assert_eq!(get_f32(&sse.xmm[2], 1), 42.5, "scalar merge {code:02x?}");
                    } else {
                        assert_eq!(get_f32(&sse.xmm[2], 1), expected_neg as f32, "{code:02x?}");
                        assert_eq!(get_f32(&sse.xmm[2], 2), 0.0, "{code:02x?}");
                        assert_eq!(
                            get_f32(&sse.xmm[2], 3).to_bits(),
                            (-0.0f32).to_bits(),
                            "{code:02x?}"
                        );
                    }
                }
                assert_eq!(
                    sse.ymm_hi[2], [0; 16],
                    "all forms clear upper YMM: {code:02x?}"
                );
                let expected_pe = u32::from(immediate & 8 == 0) << 5;
                assert_eq!(sse.mxcsr & 0x3f, expected_pe, "PE control {code:02x?}");
            }
        }
    }
}

#[test]
fn vex_round_family_256_width_special_values_and_unmasked_exceptions() {
    // VROUNDPS ymm2,ymm1,imm8: both 128-bit halves are rounded and all 256-bit
    // destination state is explicit. Scalar SS/SD also preserve signed zero,
    // leave qNaN quiet, and quiet sNaN with IE even when PE suppression is set.
    let code = [0xc4, 0xe3, 0x7d, 0x08, 0xd1, 0x08];
    let mut state = state_with(0);
    state.sse.as_mut().unwrap().xmm[1] = f32x4(1.25, -1.25, 2.0, -0.0);
    state.sse.as_mut().unwrap().ymm_hi[1] = f32x4(1.75, -1.75, 3.0, -0.0);
    let mut memory = Ram::new(CODE, &code);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced));
    let sse = state.sse.as_ref().unwrap();
    assert_eq!(sse.xmm[2], f32x4(1.0, -1.0, 2.0, -0.0));
    assert_eq!(sse.ymm_hi[2], f32x4(2.0, -2.0, 3.0, -0.0));

    // VROUNDPD.256 executes real nonzero data in both YMM halves too.
    let code = [0xc4, 0xe3, 0x7d, 0x09, 0xd1, 0x03];
    let mut state = state_with(0);
    state.sse.as_mut().unwrap().xmm[1] = f64x2(1.75, -1.75);
    state.sse.as_mut().unwrap().ymm_hi[1] = f64x2(2.25, -2.25);
    let mut memory = Ram::new(CODE, &code);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced));
    let sse = state.sse.as_ref().unwrap();
    assert_eq!(sse.xmm[2], f64x2(1.0, -1.0));
    assert_eq!(sse.ymm_hi[2], f64x2(2.0, -2.0));

    // imm[3] suppresses only PE. It cannot suppress IE from an sNaN, and an
    // unmasked IE faults before destination commit.
    for (opcode, source, immediate, byte_width) in [
        (
            0x08,
            f32x4(f32::from_bits(0x7f80_0001), 1.25, 0.0, -0.0),
            0x08,
            4,
        ),
        (
            0x09,
            f64x2(f64::from_bits(0x7ff0_0000_0000_0001), 1.25),
            0x08,
            8,
        ),
        (
            0x0a,
            f32x4(f32::from_bits(0x7f80_0001), 22.5, 0.0, 0.0),
            0x08,
            4,
        ),
        (
            0x0b,
            f64x2(f64::from_bits(0x7ff0_0000_0000_0001), 22.5),
            0x08,
            8,
        ),
    ] {
        let src1 = opcode >= 0x0a;
        let vex = 1 | ((!u8::from(src1) & 0xf) << 3);
        let code = [0xc4, 0xe3, vex, opcode, 0xd1, immediate];
        let mut state = state_with(0);
        state.activity = Some(od_isa::CpuActivity::Running);
        state.sti_shadow = Some(od_isa::StiShadow::Clear);
        state.cr4 = Some((1 << 5) | CR4_OSXSAVE | CR4_OSFXSR | (1 << 10));
        state.xcr0 = Some(0b111);
        {
            let sse = state.sse.as_mut().unwrap();
            sse.mxcsr = 0x1f80 & !(1 << 7); // IE unmasked, PE masked
            sse.xmm[1] = source;
            sse.xmm[0] = [0x33; 16];
            sse.xmm[2] = [0xa5; 16];
            sse.ymm_hi[2] = [0x5a; 16];
        }
        let before_rip = state.rip;
        let mut memory = Ram::new(CODE, &code);
        let result = execute::run_with_cpuid_profile(
            &mut state,
            &mut memory,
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
            "op {opcode:#x}: {result:?}"
        );
        let sse = state.sse.as_ref().unwrap();
        assert_eq!(
            sse.mxcsr & 0x3f,
            1,
            "bit3 does not suppress IE (w={byte_width})"
        );
        assert_eq!(sse.xmm[2], [0xa5; 16], "destination must not commit");
        assert_eq!(sse.ymm_hi[2], [0x5a; 16]);
        assert_eq!(state.rip, before_rip);
    }
}

#[test]
fn vex_round_family_nan_signed_zero_and_precision_mask_contract() {
    for opcode in 0x08..=0x0b {
        let scalar = opcode >= 0x0a;
        let double = opcode == 0x09 || opcode == 0x0b;
        let encoded_src1 = 0; // scalar merge comes from XMM0; r/m source is XMM1
        let p1 = 1 | ((!encoded_src1 & 0xf) << 3);
        let code = [0xc4, 0xe3, p1, opcode, 0xd1, 0x00];

        // Quiet NaNs remain quiet without IE; signed zero retains its sign.
        let mut state = state_with(0);
        {
            let sse = state.sse.as_mut().unwrap();
            if double {
                sse.xmm[1] = f64x2(f64::from_bits(0x7ff8_0000_0000_1234), -0.0);
                sse.xmm[0] = f64x2(19.5, -17.25);
            } else {
                sse.xmm[1] = f32x4(f32::from_bits(0x7fc0_1234), -0.0, 0.0, 0.0);
                sse.xmm[0] = f32x4(19.5, -17.25, 0.0, 0.0);
            }
        }
        let mut memory = Ram::new(CODE, &code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Advanced),
            "{code:02x?}: {outcome:?}"
        );
        let sse = state.sse.as_ref().unwrap();
        if double {
            assert_eq!(get_f64(&sse.xmm[2], 0).to_bits(), 0x7ff8_0000_0000_1234);
            if !scalar {
                assert_eq!(get_f64(&sse.xmm[2], 1).to_bits(), (-0.0f64).to_bits());
            } else {
                assert_eq!(get_f64(&sse.xmm[2], 1), -17.25);
            }
        } else {
            assert_eq!(get_f32(&sse.xmm[2], 0).to_bits(), 0x7fc0_1234);
            if !scalar {
                assert_eq!(get_f32(&sse.xmm[2], 1).to_bits(), (-0.0f32).to_bits());
            } else {
                assert_eq!(get_f32(&sse.xmm[2], 1), -17.25);
            }
        }
        assert_eq!(
            sse.mxcsr & 0x3f,
            0,
            "quiet NaN and signed zero have no flags"
        );

        // Nearest-even ties are checked in both precisions and for scalar
        // merge forms: ±1.5 and ±2.5 select the even integer ±2.
        let code_tie = [0xc4, 0xe3, p1, opcode, 0xd1, 0x00];
        let mut state = state_with(0);
        if double {
            state.sse.as_mut().unwrap().xmm[1] = f64x2(1.5, -2.5);
            state.sse.as_mut().unwrap().xmm[0] = f64x2(7.5, -8.5);
        } else {
            state.sse.as_mut().unwrap().xmm[1] = f32x4(1.5, 2.5, -1.5, -2.5);
            state.sse.as_mut().unwrap().xmm[0] = f32x4(7.5, -8.5, 0.0, 0.0);
        }
        let mut memory = Ram::new(CODE, &code_tie);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Advanced));
        let sse = state.sse.as_ref().unwrap();
        if double {
            assert_eq!(get_f64(&sse.xmm[2], 0), 2.0);
            assert_eq!(get_f64(&sse.xmm[2], 1), if scalar { -8.5 } else { -2.0 });
        } else {
            assert_eq!(get_f32(&sse.xmm[2], 0), 2.0);
            assert_eq!(get_f32(&sse.xmm[2], 1), if scalar { -8.5 } else { 2.0 });
            if !scalar {
                assert_eq!(get_f32(&sse.xmm[2], 2), -2.0);
                assert_eq!(get_f32(&sse.xmm[2], 3), -2.0);
            }
        }

        // A scalar low-lane -0 stays negative while upper XMM bits merge from
        // VEX.vvvv; packed signed-zero behavior is asserted above.
        if scalar {
            let mut state = state_with(0);
            if double {
                state.sse.as_mut().unwrap().xmm[1] = f64x2(-0.0, 9.0);
                state.sse.as_mut().unwrap().xmm[0] = f64x2(3.0, -17.25);
            } else {
                state.sse.as_mut().unwrap().xmm[1] = f32x4(-0.0, 9.0, 8.0, 7.0);
                state.sse.as_mut().unwrap().xmm[0] = f32x4(3.0, -17.25, 6.0, 5.0);
            }
            let mut memory = Ram::new(CODE, &code);
            let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
            assert!(matches!(outcome, StepOutcome::Advanced));
            let sse = state.sse.as_ref().unwrap();
            if double {
                assert_eq!(get_f64(&sse.xmm[2], 0).to_bits(), (-0.0f64).to_bits());
                assert_eq!(get_f64(&sse.xmm[2], 1), -17.25);
            } else {
                assert_eq!(get_f32(&sse.xmm[2], 0).to_bits(), (-0.0f32).to_bits());
                assert_eq!(get_f32(&sse.xmm[2], 1), -17.25);
            }
        }

        // Masked sNaN is quieted and sets IE even though PE is suppressed.
        let mut state = state_with(0);
        if double {
            state.sse.as_mut().unwrap().xmm[1] = f64x2(f64::from_bits(0x7ff0_0000_0000_0001), -0.0);
        } else {
            state.sse.as_mut().unwrap().xmm[1] = f32x4(f32::from_bits(0x7f80_0001), -0.0, 0.0, 0.0);
        }
        let mut code_snan = code;
        code_snan[5] = 0x08;
        let mut memory = Ram::new(CODE, &code_snan);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Advanced),
            "{code_snan:02x?}: {outcome:?}"
        );
        let sse = state.sse.as_ref().unwrap();
        if double {
            assert_eq!(get_f64(&sse.xmm[2], 0).to_bits(), 0x7ff8_0000_0000_0001);
        } else {
            assert_eq!(get_f32(&sse.xmm[2], 0).to_bits(), 0x7fc0_0001);
        }
        assert_eq!(sse.mxcsr & 0x3f, 1, "PE suppression does not suppress IE");

        // Unmasked PE traps with bit3 clear; bit3 suppresses PE only. Use the
        // public CPUID/CR4 path so OSXMMEXCPT and XCR0 are checked architecturally.
        for (immediate, should_fault) in [(0x00, true), (0x08, false)] {
            let code = [0xc4, 0xe3, p1, opcode, 0xd1, immediate];
            let mut state = state_with(0);
            state.activity = Some(od_isa::CpuActivity::Running);
            state.sti_shadow = Some(od_isa::StiShadow::Clear);
            state.cr4 = Some((1 << 5) | CR4_OSXSAVE | CR4_OSFXSR | (1 << 10));
            state.xcr0 = Some(0b111);
            {
                let sse = state.sse.as_mut().unwrap();
                sse.mxcsr = 0x1f80 & !(1 << 12);
                sse.xmm[1] = if double {
                    f64x2(1.25, 2.0)
                } else {
                    f32x4(1.25, 2.0, 3.0, 4.0)
                };
                sse.xmm[0] = if double {
                    f64x2(9.5, 8.5)
                } else {
                    f32x4(9.5, 8.5, 7.5, 6.5)
                };
                sse.xmm[2] = [0xa5; 16];
                sse.ymm_hi[2] = [0x5a; 16];
            }
            let before_rip = state.rip;
            let mut memory = Ram::new(CODE, &code);
            let result = execute::run_with_cpuid_profile(
                &mut state,
                &mut memory,
                execute::RunConfig {
                    instruction_budget: 1,
                    stop_rip: None,
                    context: AccessContext::default(),
                },
                &od_isa::cpuid::CpuidProfile::OdX8664V2Windows,
                || false,
            );
            if should_fault {
                assert!(
                    matches!(result.exit, execute::RunExit::Fault(ref f) if f.vector == 19),
                    "{code:02x?}: {result:?}"
                );
                assert_eq!(state.sse.as_ref().unwrap().mxcsr & 0x3f, 1 << 5);
                assert_eq!(state.sse.as_ref().unwrap().xmm[2], [0xa5; 16]);
                assert_eq!(state.sse.as_ref().unwrap().ymm_hi[2], [0x5a; 16]);
                assert_eq!(state.rip, before_rip);
            } else {
                assert!(
                    matches!(result.exit, execute::RunExit::InstructionBudgetExhausted),
                    "{code:02x?}: {result:?}"
                );
                assert_eq!(state.sse.as_ref().unwrap().mxcsr & 0x3f, 0);
                assert_eq!(state.rip, before_rip + 6);
                assert_eq!(state.sse.as_ref().unwrap().ymm_hi[2], [0; 16]);
            }
        }
    }
}

#[test]
fn vex_round_memory_widths_fault_atomically_and_reserved_vvvv_is_ud() {
    for (opcode, l, w, expected_width) in [
        (0x08, false, false, 16usize),
        (0x08, true, false, 32),
        (0x09, false, false, 16),
        (0x09, true, false, 32),
        (0x0a, false, false, 4),
        (0x0a, true, false, 4), // scalar LIG, both encodings denote the XMM form
        (0x0b, false, false, 8),
        (0x0b, true, false, 8),
        (0x08, false, true, 16),
        (0x09, true, true, 32),
        (0x0a, true, true, 4),
        (0x0b, false, true, 8),
    ] {
        let scalar = opcode >= 0x0a;
        let p1 = (u8::from(w) << 7) | 1 | ((!u8::from(scalar) & 0xf) << 3) | (u8::from(l) << 2);
        let code = [0xc4, 0xe3, p1, opcode, 0x00, 0x03]; // destination XMM0, [rax]
        let addr = 0x22000 - expected_width as u64 - 3;
        let mut state = state_with(0);
        state.gpr[Register::Rax as usize] = addr;
        state.sse.as_mut().unwrap().xmm[0] = [0xa5; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0x5a; 16];
        let mut memory = FpReadTraceMemory::new(&code, None);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Advanced),
            "{code:02x?}: {outcome:?}"
        );
        let expected_reads = if expected_width == 32 {
            vec![(addr, 16), (addr + 16, 16)]
        } else {
            vec![(addr, expected_width)]
        };
        assert_eq!(memory.reads, expected_reads, "{code:02x?}");
        assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);

        let mut state = state_with(0);
        state.gpr[Register::Rax as usize] = addr;
        state.sse.as_mut().unwrap().xmm[0] = [0xa5; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0x5a; 16];
        let before = state.clone();
        let mut memory = FpReadTraceMemory::new(&code, Some(addr + expected_width as u64 - 1));
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 14),
            "{code:02x?}: {outcome:?}"
        );
        assert_eq!(
            state, before,
            "page fault must leave destination/MXCSR/RIP unchanged: {code:02x?}"
        );
        assert_eq!(memory.reads, expected_reads, "{code:02x?}");
    }

    // Packed vvvv is reserved. Malformed VEX.66.0F3A ROUND encodings are #UD
    // before a memory operand is touched.
    for code in [
        &[0xc4, 0xe3, 0x71, 0x08, 0x00, 0x03][..], // VROUNDPS with vvvv != 1111
        &[0xc4, 0xe3, 0x78, 0x08, 0x00, 0x03][..], // wrong pp
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b111);
        state.gpr[Register::Rax as usize] = u64::MAX;
        let before = state.clone();
        let mut memory = FpReadTraceMemory::new(code, None);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6),
            "{code:02x?}: {outcome:?}"
        );
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());
    }
}

#[test]
fn vex_packed_compare_exhausts_all_32_predicates_and_signaling_modes() {
    const TRUTH: [u8; 32] = [
        0b0010, 0b0001, 0b0011, 0b1000, 0b1101, 0b1110, 0b1100, 0b0111, 0b1010, 0b1001, 0b1011,
        0b0000, 0b0101, 0b0110, 0b0100, 0b1111, 0b0010, 0b0001, 0b0011, 0b1000, 0b1101, 0b1110,
        0b1100, 0b0111, 0b1010, 0b1001, 0b1011, 0b0000, 0b0101, 0b0110, 0b0100, 0b1111,
    ];
    const SIGNALING_QNAN: [u8; 16] = [1, 2, 5, 6, 9, 10, 13, 14, 16, 19, 20, 23, 24, 27, 28, 31];
    assert_eq!(TRUTH[8], 0b1010, "EQ_UQ is true for equal and unordered");
    assert_eq!(TRUTH[24], 0b1010, "EQ_US is true for equal and unordered");
    let pairs32 = [
        (1.0f32.to_bits() as u64, 2.0f32.to_bits() as u64),
        (2.0f32.to_bits() as u64, 2.0f32.to_bits() as u64),
        (3.0f32.to_bits() as u64, 2.0f32.to_bits() as u64),
        (0x7fc0_0001, 1.0f32.to_bits() as u64),
    ];
    let pairs64 = [
        (1.0f64.to_bits(), 2.0f64.to_bits()),
        (2.0f64.to_bits(), 2.0f64.to_bits()),
        (3.0f64.to_bits(), 2.0f64.to_bits()),
        (0x7ff8_0000_0000_0001, 1.0f64.to_bits()),
    ];
    let write_lane = |vector: &mut [u8; 16], double: bool, lane: usize, bits: u64| {
        let width = if double { 8 } else { 4 };
        vector[lane * width..(lane + 1) * width].copy_from_slice(&bits.to_le_bytes()[..width]);
    };
    let check_lane = |vector: &[u8; 16], double: bool, lane: usize, expected: bool| {
        let width = if double { 8 } else { 4 };
        let mut bytes = [0; 8];
        bytes[..width].copy_from_slice(&vector[lane * width..(lane + 1) * width]);
        let actual = u64::from_le_bytes(bytes);
        assert_eq!(
            actual,
            if expected {
                u64::MAX >> (64 - width * 8)
            } else {
                0
            }
        );
    };

    for double in [false, true] {
        for wide in [false, true] {
            for w in [false, true] {
                let pp = u8::from(double);
                let p1 = (u8::from(w) << 7) | (0b1110 << 3) | (u8::from(wide) << 2) | pp;
                let elements = if double { 2 } else { 4 };
                let batches = if double && !wide { 2 } else { 1 };
                let high_base = if double { 2 } else { 0 };
                for predicate in 0u8..32 {
                    for batch in 0..batches {
                        let low_base = if double { batch * 2 } else { 0 };
                        let code = [0xc4, 0xe1, p1, 0xc2, 0xda, predicate];
                        let decoded = long_decode::decode(
                            &mut Ram::new(CODE, &code),
                            CODE,
                            AccessContext::default(),
                        )
                        .expect("VCMPPS/PD valid predicate encoding");
                        assert!(
                            matches!(
                                decoded.operation,
                                Operation::VexFpMisc {
                                    kind: od_isa::long_decode::SseFpMiscKind::Cmp,
                                    shape,
                                    bits,
                                    destination: 3,
                                    src1: 1,
                                    source: Sse3Source::Register(2),
                                    immediate,
                                } if shape == if double { od_isa::long_decode::SseFpShape::Packed64 } else { od_isa::long_decode::SseFpShape::Packed32 }
                                    && bits == if wide { 256 } else { 128 }
                                    && immediate == predicate
                            ),
                            "{code:02x?}: {decoded:?}"
                        );

                        let mut state = state_with(0);
                        {
                            let sse = state.sse.as_mut().unwrap();
                            for lane in 0..elements {
                                let (a, b) = if double {
                                    pairs64[low_base + lane]
                                } else {
                                    pairs32[lane]
                                };
                                write_lane(&mut sse.xmm[1], double, lane, a);
                                write_lane(&mut sse.xmm[2], double, lane, b);
                                if wide {
                                    let (a, b) = if double {
                                        pairs64[high_base + lane]
                                    } else {
                                        pairs32[lane]
                                    };
                                    write_lane(&mut sse.ymm_hi[1], double, lane, a);
                                    write_lane(&mut sse.ymm_hi[2], double, lane, b);
                                }
                            }
                            sse.xmm[3] = [0xa5; 16];
                            sse.ymm_hi[3] = [0x5a; 16];
                        }
                        let mut memory = Ram::new(CODE, &code);
                        let mut snan_state = state.clone();
                        let outcome =
                            execute::step(&mut state, &mut memory, AccessContext::default())
                                .unwrap();
                        assert!(
                            matches!(outcome, StepOutcome::Advanced),
                            "{code:02x?}: {outcome:?}"
                        );
                        let sse = state.sse.as_ref().unwrap();
                        for lane in 0..elements {
                            check_lane(
                                &sse.xmm[3],
                                double,
                                lane,
                                TRUTH[predicate as usize]
                                    & (1 << if double { low_base + lane } else { lane })
                                    != 0,
                            );
                            if wide {
                                check_lane(
                                    &sse.ymm_hi[3],
                                    double,
                                    lane,
                                    TRUTH[predicate as usize]
                                        & (1 << if double { high_base + lane } else { lane })
                                        != 0,
                                );
                            }
                        }
                        let qnan_present = !double || wide || batch == 1;
                        let qnan_signals = qnan_present && SIGNALING_QNAN.contains(&predicate);
                        assert_eq!(
                            sse.mxcsr & 1,
                            u32::from(qnan_signals),
                            "QNaN IE: {code:02x?}"
                        );
                        if !wide {
                            assert_eq!(sse.ymm_hi[3], [0; 16], "VEX.128 zeroes YMM upper state");
                        }

                        // SNaN signals IE for all 32 predicates. Its relation is
                        // unordered, so the result bit follows the table's bit 3.
                        {
                            let sse = snan_state.sse.as_mut().unwrap();
                            let snan = if double {
                                0x7ff0_0000_0000_0001
                            } else {
                                0x7f80_0001
                            };
                            write_lane(&mut sse.xmm[1], double, 0, snan);
                            write_lane(
                                &mut sse.xmm[2],
                                double,
                                0,
                                if double {
                                    1.0f64.to_bits()
                                } else {
                                    1.0f32.to_bits() as u64
                                },
                            );
                            if wide {
                                write_lane(&mut sse.ymm_hi[1], double, 0, snan);
                                write_lane(
                                    &mut sse.ymm_hi[2],
                                    double,
                                    0,
                                    if double {
                                        1.0f64.to_bits()
                                    } else {
                                        1.0f32.to_bits() as u64
                                    },
                                );
                            }
                        }
                        let mut memory = Ram::new(CODE, &code);
                        let outcome =
                            execute::step(&mut snan_state, &mut memory, AccessContext::default())
                                .unwrap();
                        assert!(
                            matches!(outcome, StepOutcome::Advanced),
                            "SNaN {code:02x?}: {outcome:?}"
                        );
                        let sse = snan_state.sse.as_ref().unwrap();
                        assert_eq!(sse.mxcsr & 1, 1, "SNaN always signals: {code:02x?}");
                        check_lane(
                            &sse.xmm[3],
                            double,
                            0,
                            TRUTH[predicate as usize] & 0b1000 != 0,
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn vex_packed_compare_aliases_reserved_immediates_and_memory_widths() {
    // Destination aliases src1: comparison is evaluated from the original
    // register value before the all-ones mask is committed.
    let code = [0xc4, 0xe1, 0x60, 0xc2, 0xda, 0x01]; // VCMPPS xmm3,xmm3,xmm2,LT_OS
    let mut state = state_with(0);
    state.sse.as_mut().unwrap().xmm[3] = f32x4(1.0, 9.0, 8.0, 7.0);
    state.sse.as_mut().unwrap().xmm[2] = f32x4(2.0, 0.0, 0.0, 0.0);
    let mut memory = Ram::new(CODE, &code);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced));
    assert_eq!(
        &state.sse.as_ref().unwrap().xmm[3][..4],
        &u32::MAX.to_le_bytes()
    );

    // Destination aliases src2; operand order is still src1 < src2.
    let code = [0xc4, 0xe1, 0x70, 0xc2, 0xd2, 0x01]; // VCMPPS xmm2,xmm1,xmm2,LT_OS
    let mut state = state_with(0);
    state.sse.as_mut().unwrap().xmm[1] = f32x4(1.0, 0.0, 0.0, 0.0);
    state.sse.as_mut().unwrap().xmm[2] = f32x4(2.0, 0.0, 0.0, 0.0);
    let mut memory = Ram::new(CODE, &code);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced));
    assert_eq!(
        &state.sse.as_ref().unwrap().xmm[2][..4],
        &u32::MAX.to_le_bytes()
    );

    // High predicate bits are reserved in the SDM, but no architectural #UD is
    // specified. Refuse them as Unsupported before touching the memory source.
    for high in [0x20, 0x40, 0x80, 0xe0] {
        let code = [0xc4, 0xe1, 0x70, 0xc2, 0x18, high | 1];
        let mut state = state_with(0);
        state.gpr[Register::Rax as usize] = DATA;
        let before = state.clone();
        let mut memory = FpReadTraceMemory::new(&code, None);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Unsupported { opcode: 0xc2 }),
            "{code:02x?}: {outcome:?}"
        );
        assert_eq!(state, before);
        assert!(memory.reads.is_empty(), "{code:02x?}");
    }

    // The unaligned memory source is exactly m128/m256. The 32-byte helper
    // records two 16-byte fragments but validates and faults the whole span.
    for (double, wide, w, expected_width) in [
        (false, false, false, 16usize),
        (true, false, false, 16),
        (false, true, false, 32),
        (true, true, true, 32),
    ] {
        let pp = u8::from(double);
        let p1 = (u8::from(w) << 7) | 0x70 | (u8::from(wide) << 2) | pp;
        let code = [0xc4, 0xe1, p1, 0xc2, 0x18, 0x00]; // equality against zero-filled memory
        let addr = DATA + 4096 - expected_width as u64 / 2 + 1;
        let mut state = state_with(0);
        state.gpr[Register::Rax as usize] = addr;
        let mut memory = FpReadTraceMemory::new(&code, None);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Advanced),
            "{code:02x?}: {outcome:?}"
        );
        let reads = if expected_width == 32 {
            vec![(addr, 16), (addr + 16, 16)]
        } else {
            vec![(addr, expected_width)]
        };
        assert_eq!(memory.reads, reads, "{code:02x?}");
        let sse = state.sse.as_ref().unwrap();
        assert!(sse.xmm[3].iter().all(|byte| *byte == 0xff));
        if wide {
            assert!(sse.ymm_hi[3].iter().all(|byte| *byte == 0xff));
        } else {
            assert_eq!(sse.ymm_hi[3], [0; 16]);
        }

        let mut state = state_with(0);
        state.gpr[Register::Rax as usize] = addr;
        let before = state.clone();
        let mut memory = FpReadTraceMemory::new(&code, Some(addr + expected_width as u64 - 1));
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Fault(ref fault)
                if fault.vector == 14
                    && fault.error_code == Some(0)
                    && fault.linear_address == Some(addr + expected_width as u64 - 1)),
            "{code:02x?}: {outcome:?}"
        );
        assert_eq!(memory.reads, reads, "{code:02x?}");
        assert_eq!(
            state, before,
            "#PF must not commit compare mask or MXCSR: {code:02x?}"
        );
    }
}

#[test]
fn vex_packed_compare_unmasked_ie_and_mixed_ymm_exception_aggregation() {
    let run = |state: &mut LongModeState, memory: &mut Ram| {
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
    };
    let cr4 = (1 << 5) | CR4_OSXSAVE | CR4_OSFXSR | (1 << 10);

    // QNaN raises IE only for a signaling predicate; SNaN raises IE for every
    // predicate. Unmasked IE raises #XM without committing destination or RIP.
    for (predicate, source_bits, should_fault) in [
        (0x00, 0x7fc0_0001u32, false),
        (0x01, 0x7fc0_0001u32, true),
        (0x00, 0x7f80_0001u32, true),
    ] {
        let code = [0xc4, 0xe1, 0x70, 0xc2, 0xda, predicate];
        let mut state = state_with(0);
        state.activity = Some(od_isa::CpuActivity::Running);
        state.sti_shadow = Some(od_isa::StiShadow::Clear);
        state.cr4 = Some(cr4);
        state.xcr0 = Some(0b111);
        state.sse.as_mut().unwrap().mxcsr = 0x1f80 & !(1 << 7);
        state.sse.as_mut().unwrap().xmm[1] = f32x4(f32::from_bits(source_bits), 0.0, 0.0, 0.0);
        state.sse.as_mut().unwrap().xmm[2] = f32x4(1.0, 0.0, 0.0, 0.0);
        state.sse.as_mut().unwrap().xmm[3] = [0xa5; 16];
        let before_rip = state.rip;
        let mut memory = Ram::new(CODE, &code);
        let result = run(&mut state, &mut memory);
        if should_fault {
            assert!(
                matches!(result.exit, execute::RunExit::Fault(ref f) if f.vector == 19),
                "{code:02x?}: {result:?}"
            );
            assert_eq!(state.sse.as_ref().unwrap().mxcsr & 1, 1);
            assert_eq!(state.sse.as_ref().unwrap().xmm[3], [0xa5; 16]);
            assert_eq!(state.rip, before_rip);
        } else {
            assert!(
                matches!(result.exit, execute::RunExit::InstructionBudgetExhausted),
                "{code:02x?}: {result:?}"
            );
            assert_eq!(state.sse.as_ref().unwrap().mxcsr & 1, 0);
            assert_eq!(state.rip, before_rip + 6);
        }
    }

    // In each orientation, one YMM half contributes IE (SNaN) and the other
    // contributes DE (ordered denormal comparison). Both flags accumulate on
    // #XM and no half of the destination mask is committed.
    for snan_in_high in [false, true] {
        let code = [0xc4, 0xe1, 0x74, 0xc2, 0xda, 0x01]; // VCMPPS ymm3,ymm1,ymm2,LT_OS
        let mut state = state_with(0);
        state.activity = Some(od_isa::CpuActivity::Running);
        state.sti_shadow = Some(od_isa::StiShadow::Clear);
        state.cr4 = Some(cr4);
        state.xcr0 = Some(0b111);
        state.sse.as_mut().unwrap().mxcsr = 0x1f80 & !(1 << 7) & !(1 << 8);
        state.sse.as_mut().unwrap().xmm[3] = [0xa5; 16];
        state.sse.as_mut().unwrap().ymm_hi[3] = [0x5a; 16];
        if snan_in_high {
            state.sse.as_mut().unwrap().xmm[1] = f32x4(f32::from_bits(1), 1.0, 1.0, 1.0);
            state.sse.as_mut().unwrap().xmm[2] = f32x4(2.0, 2.0, 2.0, 2.0);
            state.sse.as_mut().unwrap().ymm_hi[1] =
                f32x4(f32::from_bits(0x7f80_0001), 1.0, 1.0, 1.0);
            state.sse.as_mut().unwrap().ymm_hi[2] = f32x4(2.0, 2.0, 2.0, 2.0);
        } else {
            state.sse.as_mut().unwrap().xmm[1] = f32x4(f32::from_bits(0x7f80_0001), 1.0, 1.0, 1.0);
            state.sse.as_mut().unwrap().xmm[2] = f32x4(2.0, 2.0, 2.0, 2.0);
            state.sse.as_mut().unwrap().ymm_hi[1] = f32x4(f32::from_bits(1), 1.0, 1.0, 1.0);
            state.sse.as_mut().unwrap().ymm_hi[2] = f32x4(2.0, 2.0, 2.0, 2.0);
        }
        let before_rip = state.rip;
        let mut memory = Ram::new(CODE, &code);
        let result = run(&mut state, &mut memory);
        assert!(
            matches!(result.exit, execute::RunExit::Fault(ref f) if f.vector == 19),
            "{code:02x?}: {result:?}"
        );
        assert_eq!(
            state.sse.as_ref().unwrap().mxcsr & 3,
            3,
            "both pre-computation flags survive"
        );
        assert_eq!(state.sse.as_ref().unwrap().xmm[3], [0xa5; 16]);
        assert_eq!(state.sse.as_ref().unwrap().ymm_hi[3], [0x5a; 16]);
        assert_eq!(state.rip, before_rip);
    }
}

#[test]
fn vex_scalar_compare_exhausts_predicates_and_preserves_merge_state() {
    use od_isa::long_decode::{SseFpMiscKind as Kind, SseFpShape as Shape};

    const TRUTH: [u8; 32] = [
        0b0010, 0b0001, 0b0011, 0b1000, 0b1101, 0b1110, 0b1100, 0b0111, 0b1010, 0b1001, 0b1011,
        0b0000, 0b0101, 0b0110, 0b0100, 0b1111, 0b0010, 0b0001, 0b0011, 0b1000, 0b1101, 0b1110,
        0b1100, 0b0111, 0b1010, 0b1001, 0b1011, 0b0000, 0b0101, 0b0110, 0b0100, 0b1111,
    ];
    const SIGNALING_QNAN: [u8; 16] = [1, 2, 5, 6, 9, 10, 13, 14, 16, 19, 20, 23, 24, 27, 28, 31];
    let inputs32 = [
        (1.0f32.to_bits() as u64, 2.0f32.to_bits() as u64, 0b0001),
        (2.0f32.to_bits() as u64, 2.0f32.to_bits() as u64, 0b0010),
        (3.0f32.to_bits() as u64, 2.0f32.to_bits() as u64, 0b0100),
        (0x7fc0_0001, 2.0f32.to_bits() as u64, 0b1000),
    ];
    let inputs64 = [
        (1.0f64.to_bits(), 2.0f64.to_bits(), 0b0001),
        (2.0f64.to_bits(), 2.0f64.to_bits(), 0b0010),
        (3.0f64.to_bits(), 2.0f64.to_bits(), 0b0100),
        (0x7ff8_0000_0000_0001, 2.0f64.to_bits(), 0b1000),
    ];
    let put_low = |vector: &mut [u8; 16], double: bool, bits: u64| {
        let width = if double { 8 } else { 4 };
        vector[..width].copy_from_slice(&bits.to_le_bytes()[..width]);
    };
    let check_low = |vector: &[u8; 16], double: bool, expected: bool| {
        let width = if double { 8 } else { 4 };
        let actual = &vector[..width];
        let expected_bytes = if expected { [0xff; 8] } else { [0; 8] };
        assert_eq!(actual, &expected_bytes[..width]);
    };

    for double in [false, true] {
        for w in [false, true] {
            let width = if double { 8 } else { 4 };
            let pp = if double { 3 } else { 2 }; // F2=SD, F3=SS
            let shape = if double {
                Shape::Scalar64
            } else {
                Shape::Scalar32
            };
            let inputs = if double { &inputs64[..] } else { &inputs32[..] };
            for predicate in 0u8..32 {
                for (lhs, rhs, relation_bit) in inputs {
                    let p1 = (u8::from(w) << 7) | 0x70 | pp;
                    let code = [0xc4, 0xe1, p1, 0xc2, 0xda, predicate];
                    let decoded = long_decode::decode(
                        &mut Ram::new(CODE, &code),
                        CODE,
                        AccessContext::default(),
                    )
                    .expect("scalar VCMP predicate is valid");
                    assert!(matches!(
                        decoded.operation,
                        Operation::VexFpMisc {
                            kind: Kind::Cmp,
                            shape: decoded_shape,
                            bits: 128,
                            destination: 3,
                            src1: 1,
                            source: Sse3Source::Register(2),
                            immediate,
                        } if decoded_shape == shape && immediate == predicate
                    ));

                    let mut state = state_with(0);
                    state.rflags = 0x8d5 | (1 << 10) | (1 << 21);
                    let before_flags = state.rflags;
                    let mut merge = [0xa5; 16];
                    let mut rhs_vector = [0x5a; 16];
                    put_low(&mut merge, double, *lhs);
                    put_low(&mut rhs_vector, double, *rhs);
                    state.sse.as_mut().unwrap().xmm[1] = merge;
                    state.sse.as_mut().unwrap().xmm[2] = rhs_vector;
                    state.sse.as_mut().unwrap().xmm[3] = [0x11; 16];
                    state.sse.as_mut().unwrap().ymm_hi[3] = [0x77; 16];
                    let mut memory = Ram::new(CODE, &code);
                    let outcome =
                        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
                    assert!(matches!(outcome, StepOutcome::Advanced), "{code:02x?}");
                    let sse = state.sse.as_ref().unwrap();
                    let expected = TRUTH[predicate as usize] & relation_bit != 0;
                    check_low(&sse.xmm[3], double, expected);
                    assert_eq!(&sse.xmm[3][width..], &merge[width..]);
                    assert_eq!(sse.ymm_hi[3], [0; 16]);
                    assert_eq!(state.rflags, before_flags, "VCMP never writes EFLAGS");
                    assert_eq!(
                        sse.mxcsr & 1,
                        u32::from(*relation_bit == 0b1000 && SIGNALING_QNAN.contains(&predicate)),
                        "QNaN IE: {code:02x?}"
                    );
                }

                let p1 = (u8::from(w) << 7) | 0x70 | pp;
                let code = [0xc4, 0xe1, p1, 0xc2, 0xda, predicate];
                let mut state = state_with(0);
                let mut merge = [0xa5; 16];
                put_low(
                    &mut merge,
                    double,
                    if double {
                        0x7ff0_0000_0000_0001
                    } else {
                        0x7f80_0001
                    },
                );
                state.sse.as_mut().unwrap().xmm[1] = merge;
                state.sse.as_mut().unwrap().xmm[2] = if double {
                    f64x2(2.0, 0.0)
                } else {
                    f32x4(2.0, 0.0, 0.0, 0.0)
                };
                let mut memory = Ram::new(CODE, &code);
                let outcome =
                    execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
                assert!(matches!(outcome, StepOutcome::Advanced), "SNaN {code:02x?}");
                let sse = state.sse.as_ref().unwrap();
                check_low(&sse.xmm[3], double, TRUTH[predicate as usize] & 0b1000 != 0);
                assert_eq!(&sse.xmm[3][width..], &merge[width..]);
                assert_eq!(sse.ymm_hi[3], [0; 16]);
                assert_eq!(sse.mxcsr & 1, 1, "SNaN always signals: {code:02x?}");
            }
        }
    }
}

#[test]
fn vex_scalar_compare_aliases_reserved_fields_and_exact_memory_faults() {
    // Destination aliases src1; the upper scalar lanes still come from its
    // original value and the destination's YMM upper half is cleared.
    let code = [0xc4, 0xe1, 0x62, 0xc2, 0xda, 0x00]; // VCMPSS xmm3,xmm3,xmm2,EQ_OQ
    let mut state = state_with(0);
    state.sse.as_mut().unwrap().xmm[3] = f32x4(2.0, 3.0, 4.0, 5.0);
    state.sse.as_mut().unwrap().xmm[2] = f32x4(2.0, 0.0, 0.0, 0.0);
    state.sse.as_mut().unwrap().ymm_hi[3] = [0x44; 16];
    let merge = state.sse.as_ref().unwrap().xmm[3];
    let mut memory = Ram::new(CODE, &code);
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(&state.sse.as_ref().unwrap().xmm[3][..4], &[0xff; 4]);
    assert_eq!(&state.sse.as_ref().unwrap().xmm[3][4..], &merge[4..]);
    assert_eq!(state.sse.as_ref().unwrap().ymm_hi[3], [0; 16]);

    // Destination aliases src2: src1 remains the left comparison operand and
    // the upper scalar bytes still merge from src1.
    let code = [0xc4, 0xe1, 0x72, 0xc2, 0xd2, 0x01]; // VCMPSS xmm2,xmm1,xmm2,LT_OS
    let mut state = state_with(0);
    state.sse.as_mut().unwrap().xmm[1] = f32x4(1.0, 3.0, 4.0, 5.0);
    state.sse.as_mut().unwrap().xmm[2] = f32x4(2.0, 0.0, 0.0, 0.0);
    let merge = state.sse.as_ref().unwrap().xmm[1];
    let mut memory = Ram::new(CODE, &code);
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(&state.sse.as_ref().unwrap().xmm[2][..4], &[0xff; 4]);
    assert_eq!(&state.sse.as_ref().unwrap().xmm[2][4..], &merge[4..]);

    for (double, w, expected_width) in [
        (false, false, 4usize),
        (false, true, 4),
        (true, false, 8),
        (true, true, 8),
    ] {
        let p1 = (u8::from(w) << 7) | 0x70 | if double { 3 } else { 2 };
        let code = [0xc4, 0xe1, p1, 0xc2, 0x18, 0x00];
        let addr = DATA + 4096 - expected_width as u64 / 2 + 1;
        let mut state = state_with(0);
        state.gpr[Register::Rax as usize] = addr;
        state.sse.as_mut().unwrap().xmm[1] = if double {
            f64x2(0.0, 1.0)
        } else {
            f32x4(0.0, 1.0, 2.0, 3.0)
        };
        let mut memory = FpReadTraceMemory::new(&code, None);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Advanced), "{code:02x?}");
        assert_eq!(memory.reads, vec![(addr, expected_width)]);
        assert_eq!(
            &state.sse.as_ref().unwrap().xmm[3][..expected_width],
            &vec![0xff; expected_width]
        );

        let mut state = state_with(0);
        state.gpr[Register::Rax as usize] = addr;
        state.sse.as_mut().unwrap().xmm[3] = [0xa5; 16];
        state.sse.as_mut().unwrap().mxcsr = 0x1f80 | (1 << 2);
        state.rflags = 0x8d5 | (1 << 21);
        let before = state.clone();
        let fault_address = addr + expected_width as u64 - 1;
        let mut memory = FpReadTraceMemory::new(&code, Some(fault_address));
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault)
            if fault.vector == 14 && fault.error_code == Some(0) && fault.linear_address == Some(fault_address)));
        assert_eq!(
            state, before,
            "scalar #PF must not commit destination or MXCSR"
        );
    }

    // Reserved high immediate bits and L=1's unpredictable scalar encoding
    // stay fail-closed before a memory operand read.
    for code in [
        &[0xc4, 0xe1, 0x72, 0xc2, 0x18, 0x20][..],
        &[0xc4, 0xe1, 0x76, 0xc2, 0x18, 0x08][..],
        &[0xc4, 0xe1, 0x77, 0xc2, 0x18, 0x08][..],
    ] {
        let mut state = state_with(0);
        state.gpr[Register::Rax as usize] = DATA;
        let before = state.clone();
        let mut memory = FpReadTraceMemory::new(code, None);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Unsupported { opcode: 0xc2 }
        ));
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());
    }
}

#[test]
fn vex_scalar_compare_unmasked_ie_faults_and_gates_precede_access() {
    const CR4_BASE: u64 = 1 << 5;
    let run = |state: &mut LongModeState, memory: &mut Ram| {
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
    };
    let cr4 = CR4_BASE | CR4_OSXSAVE | CR4_OSFXSR | (1 << 10);

    for (code, double, source_bits) in [
        (
            &[0xc4, 0xe1, 0x72, 0xc2, 0xda, 0x01][..],
            false,
            0x7fc0_0001u64,
        ),
        (
            &[0xc4, 0xe1, 0x73, 0xc2, 0xda, 0x00][..],
            true,
            0x7ff0_0000_0000_0001u64,
        ),
    ] {
        let mut state = state_with(0);
        state.activity = Some(od_isa::CpuActivity::Running);
        state.sti_shadow = Some(od_isa::StiShadow::Clear);
        state.cr4 = Some(cr4);
        state.xcr0 = Some(0b111);
        state.sse.as_mut().unwrap().mxcsr = 0x1f80 & !(1 << 7);
        state.rflags = 0x8d5 | (1 << 21);
        state.sse.as_mut().unwrap().xmm[1] = [0xa5; 16];
        state.sse.as_mut().unwrap().xmm[2] = [0x5a; 16];
        state.sse.as_mut().unwrap().xmm[3] = [0x33; 16];
        state.sse.as_mut().unwrap().ymm_hi[3] = [0x77; 16];
        let width = if double { 8 } else { 4 };
        state.sse.as_mut().unwrap().xmm[1][..width]
            .copy_from_slice(&source_bits.to_le_bytes()[..width]);
        let before_rip = state.rip;
        let before_flags = state.rflags;
        let mut memory = Ram::new(CODE, code);
        let result = run(&mut state, &mut memory);
        assert!(
            matches!(result.exit, execute::RunExit::Fault(ref fault) if fault.vector == 19),
            "{code:02x?}: {result:?}"
        );
        assert_eq!(state.sse.as_ref().unwrap().mxcsr & 1, 1);
        assert_eq!(state.sse.as_ref().unwrap().xmm[3], [0x33; 16]);
        assert_eq!(state.sse.as_ref().unwrap().ymm_hi[3], [0x77; 16]);
        assert_eq!(state.rip, before_rip);
        assert_eq!(state.rflags, before_flags);
    }

    // Add SS and SD forms to the public AVX XCR0 admission regression: the
    // gate must raise #UD before reading the inaccessible m32/m64 source.
    for code in [
        &[0xc4, 0xe1, 0x72, 0xc2, 0x18, 0x00][..],
        &[0xc4, 0xe1, 0x73, 0xc2, 0x18, 0x00][..],
    ] {
        let mut state = state_with(0);
        state.xcr0 = Some(0);
        state.gpr[Register::Rax as usize] = u64::MAX;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6),
            "{code:02x?}: {outcome:?}"
        );
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());
    }

    for code in [
        &[0xc4, 0xe1, 0x72, 0xc2, 0x18, 0x00][..],
        &[0xc4, 0xe1, 0x73, 0xc2, 0x18, 0x00][..],
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        state.activity = Some(od_isa::CpuActivity::Running);
        state.sti_shadow = Some(od_isa::StiShadow::Clear);
        state.cr4 = Some(CR4_BASE | CR4_OSFXSR);
        state.xcr0 = Some(0b111);
        state.gpr[Register::Rax as usize] = u64::MAX;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(code);
        let result = execute::run_with_cpuid_profile(
            &mut state,
            &mut memory,
            execute::RunConfig {
                instruction_budget: 1,
                stop_rip: None,
                context: AccessContext::default(),
            },
            &od_isa::cpuid::CpuidProfile::OdX8664V2Windows,
            || false,
        );
        assert!(matches!(result.exit, execute::RunExit::Fault(ref fault) if fault.vector == 6));
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());
    }
}

#[test]
fn vex_comi_family_decodes_and_commits_only_architectural_flags() {
    use od_isa::long_decode::{SseFpMiscKind as Kind, SseFpShape as Shape};

    const ARITH_FLAGS: u64 = 0x8d5; // CF, PF, AF, ZF, SF, OF
    let relations32 = [
        (1.0f32.to_bits() as u64, 2.0f32.to_bits() as u64, 1u64),
        (2.0f32.to_bits() as u64, 2.0f32.to_bits() as u64, 1 << 6),
        (3.0f32.to_bits() as u64, 2.0f32.to_bits() as u64, 0),
        (0x7fc0_0001, 2.0f32.to_bits() as u64, 1 | 1 << 2 | 1 << 6),
    ];
    let relations64 = [
        (1.0f64.to_bits(), 2.0f64.to_bits(), 1u64),
        (2.0f64.to_bits(), 2.0f64.to_bits(), 1 << 6),
        (3.0f64.to_bits(), 2.0f64.to_bits(), 0),
        (0x7ff8_0000_0000_0001, 2.0f64.to_bits(), 1 | 1 << 2 | 1 << 6),
    ];
    for double in [false, true] {
        for ordered in [false, true] {
            for w in [false, true] {
                let kind = if ordered { Kind::Comi } else { Kind::Ucomi };
                let shape = if double {
                    Shape::Scalar64
                } else {
                    Shape::Scalar32
                };
                let opcode = if ordered { 0x2f } else { 0x2e };
                let pp = u8::from(double); // 66 pp selects double precision.
                let p1 = 0x78 | (u8::from(w) << 7) | pp; // inverted vvvv encodes reserved 1111b; L=0.
                let relations = if double {
                    &relations64[..]
                } else {
                    &relations32[..]
                };
                for (lhs, rhs, expected_flags) in relations {
                    let code = [0xc4, 0xe1, p1, opcode, 0xca]; // dest xmm1, source xmm2.
                    let decoded = long_decode::decode(
                        &mut Ram::new(CODE, &code),
                        CODE,
                        AccessContext::default(),
                    )
                    .expect("VCOMI/VUCOMI exact encoding");
                    assert!(matches!(
                        decoded.operation,
                        Operation::VexFpMisc {
                            kind: decoded_kind,
                            shape: decoded_shape,
                            bits: 128,
                            destination: 1,
                            src1: 0,
                            source: Sse3Source::Register(2),
                            immediate: 0,
                        } if decoded_kind == kind && decoded_shape == shape
                    ));

                    let mut state = state_with(0);
                    state.rflags = 0x8d5 | (1 << 9) | (1 << 21);
                    let original = state.clone();
                    let width = if double { 8 } else { 4 };
                    state.sse.as_mut().unwrap().xmm[1][..width]
                        .copy_from_slice(&lhs.to_le_bytes()[..width]);
                    state.sse.as_mut().unwrap().xmm[2][..width]
                        .copy_from_slice(&rhs.to_le_bytes()[..width]);
                    let src1_before = state.sse.as_ref().unwrap().xmm[1];
                    let src2_before = state.sse.as_ref().unwrap().xmm[2];
                    let all_vector_state_before = state.sse.as_ref().unwrap().clone();
                    let mut memory = Ram::new(CODE, &code);
                    let outcome =
                        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
                    assert!(matches!(outcome, StepOutcome::Advanced), "{code:02x?}");
                    let sse = state.sse.as_ref().unwrap();
                    assert_eq!(sse.xmm[1], src1_before, "COMI does not write vector state");
                    assert_eq!(sse.xmm[2], src2_before);
                    assert_eq!(sse.xmm[3..], all_vector_state_before.xmm[3..]);
                    assert_eq!(sse.ymm_hi, all_vector_state_before.ymm_hi);
                    assert_eq!(state.rflags & ARITH_FLAGS, *expected_flags);
                    assert_eq!(
                        state.rflags & !ARITH_FLAGS,
                        original.rflags & !ARITH_FLAGS,
                        "unrelated RFLAGS bits are preserved"
                    );
                    let qnan = *expected_flags == (1 | 1 << 2 | 1 << 6);
                    assert_eq!(
                        sse.mxcsr & 1,
                        u32::from(qnan && ordered),
                        "COMI signals QNaN; UCOMI does not: {code:02x?}"
                    );
                }

                for snan in [false, true] {
                    let code = [0xc4, 0xe1, p1, opcode, 0xca];
                    let mut state = state_with(0);
                    let width = if double { 8 } else { 4 };
                    let bits: u64 = if double {
                        if snan {
                            0x7ff0_0000_0000_0001
                        } else {
                            0x7ff8_0000_0000_0001
                        }
                    } else if snan {
                        0x7f80_0001
                    } else {
                        0x7fc0_0001
                    };
                    state.sse.as_mut().unwrap().xmm[1][..width]
                        .copy_from_slice(&bits.to_le_bytes()[..width]);
                    state.sse.as_mut().unwrap().xmm[2][..width].copy_from_slice(
                        &(if double {
                            1.0f64.to_bits()
                        } else {
                            1.0f32.to_bits() as u64
                        })
                        .to_le_bytes()[..width],
                    );
                    let mut memory = Ram::new(CODE, &code);
                    let outcome =
                        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
                    assert!(matches!(outcome, StepOutcome::Advanced), "{code:02x?}");
                    assert_eq!(
                        state.sse.as_ref().unwrap().mxcsr & 1,
                        u32::from(snan || ordered),
                        "QNaN/SNaN invalid behavior: {code:02x?}"
                    );
                    assert_eq!(state.rflags & ARITH_FLAGS, 1 | 1 << 2 | 1 << 6);
                }
            }
        }
    }
}

#[test]
fn vex_comi_memory_width_fault_priority_and_state_gates() {
    for double in [false, true] {
        for ordered in [false, true] {
            for w in [false, true] {
                let width = if double { 8usize } else { 4 };
                let opcode = if ordered { 0x2f } else { 0x2e };
                let p1 = 0x78 | (u8::from(w) << 7) | u8::from(double);
                let code = [0xc4, 0xe1, p1, opcode, 0x08]; // xmm1, [rax]
                let addr = DATA + 4096 - width as u64 / 2 + 1;
                let mut state = state_with(0);
                state.gpr[Register::Rax as usize] = addr;
                state.rflags = 0x8d5 | (1 << 9) | (1 << 21);
                let before_flags = state.rflags;
                let before_vectors = state.sse.as_ref().unwrap().clone();
                let mut memory = FpReadTraceMemory::new(&code, None);
                let outcome =
                    execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
                assert!(matches!(outcome, StepOutcome::Advanced), "{code:02x?}");
                assert_eq!(memory.reads, vec![(addr, width)]);
                assert_eq!(
                    state.rflags & 0x8d5,
                    1 << 6,
                    "register zero equals memory zero"
                );
                assert_eq!(state.rflags & !0x8d5, before_flags & !0x8d5);
                assert_eq!(state.sse.as_ref().unwrap().xmm, before_vectors.xmm);
                assert_eq!(state.sse.as_ref().unwrap().ymm_hi, before_vectors.ymm_hi);

                let mut state = state_with(0);
                state.gpr[Register::Rax as usize] = addr;
                state.rflags = 0x8d5 | (1 << 9) | (1 << 21);
                state.sse.as_mut().unwrap().mxcsr |= 1 << 2;
                let before = state.clone();
                let fault_address = addr + width as u64 - 1;
                let mut memory = FpReadTraceMemory::new(&code, Some(fault_address));
                let outcome =
                    execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
                assert!(matches!(outcome, StepOutcome::Fault(ref fault)
                    if fault.vector == 14 && fault.error_code == Some(0) && fault.linear_address == Some(fault_address)));
                assert_eq!(state, before, "COMI #PF must not commit flags or MXCSR");
                assert_eq!(memory.reads, vec![(addr, width)]);
            }
        }
    }

    // Wrong vvvv is architecturally #UD; scalar L=1 is unpredictable and
    // therefore remains Unsupported. Neither may read the memory source.
    for code in [
        &[0xc4, 0xe1, 0x70, 0x2f, 0x08][..], // VCOMISS with vvvv != 1111b
        &[0xc4, 0xe1, 0x7c, 0x2f, 0x08][..], // VCOMISS L=1
        &[0xc4, 0xe1, 0x7d, 0x2e, 0x08][..], // VUCOMISD L=1
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = DATA;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(code);
        if code[2] & 0x04 != 0 {
            let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
            assert!(
                matches!(outcome, StepOutcome::Unsupported { .. }),
                "{outcome:?}"
            );
        } else {
            state.activity = Some(od_isa::CpuActivity::Running);
            state.sti_shadow = Some(od_isa::StiShadow::Clear);
            state.cr4 = Some((1 << 5) | CR4_OSFXSR | CR4_OSXSAVE | (1 << 10));
            state.xcr0 = Some(0b111);
            let before = state.clone();
            let result = execute::run_with_cpuid_profile(
                &mut state,
                &mut memory,
                execute::RunConfig {
                    instruction_budget: 1,
                    stop_rip: None,
                    context: AccessContext::default(),
                },
                &od_isa::cpuid::CpuidProfile::OdX8664V2Windows,
                || false,
            );
            assert!(
                matches!(result.exit, execute::RunExit::Fault(ref fault) if fault.vector == 6),
                "{result:?}"
            );
            assert_eq!(state, before);
        }
        if code[2] & 0x04 != 0 {
            assert_eq!(state, before);
        }
        assert!(memory.reads.is_empty());
    }

    for code in [
        &[0xc4, 0xe1, 0x78, 0x2f, 0x08][..], // VCOMISS xmm1,[rax]
        &[0xc4, 0xe1, 0x79, 0x2e, 0x08][..], // VUCOMISD xmm1,[rax]
    ] {
        let mut state = state_with(0);
        state.xcr0 = Some(0);
        state.gpr[Register::Rax as usize] = u64::MAX;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6),
            "XCR0 gate: {outcome:?}"
        );
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());

        let mut state = state_with(0);
        state.activity = Some(od_isa::CpuActivity::Running);
        state.sti_shadow = Some(od_isa::StiShadow::Clear);
        state.cr4 = Some((1 << 5) | CR4_OSFXSR); // OSXSAVE clear
        state.xcr0 = Some(0b111);
        state.gpr[Register::Rax as usize] = u64::MAX;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(code);
        let result = execute::run_with_cpuid_profile(
            &mut state,
            &mut memory,
            execute::RunConfig {
                instruction_budget: 1,
                stop_rip: None,
                context: AccessContext::default(),
            },
            &od_isa::cpuid::CpuidProfile::OdX8664V2Windows,
            || false,
        );
        assert!(
            matches!(result.exit, execute::RunExit::Fault(ref fault) if fault.vector == 6),
            "OSXSAVE gate: {result:?}"
        );
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());
    }
}

#[test]
fn vex_comi_unmasked_nan_and_denormal_daz_contract() {
    const CR4_BASE: u64 = 1 << 5;
    let run = |state: &mut LongModeState, memory: &mut VexAdmissionMemory| {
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
    };

    // COMI QNaN and both COMI/UCOMI SNaN detect IE. OSXMMEXCPT selects #XM
    // versus #UD, but status IE is sticky in MXCSR and EFLAGS/destinations do
    // not commit on the fault.
    for (double, ordered, snan, osxmmexcpt) in [
        (false, true, false, true),
        (true, true, false, false),
        (false, false, true, true),
        (true, false, true, false),
    ] {
        let opcode = if ordered { 0x2f } else { 0x2e };
        let p1 = 0x78 | u8::from(double);
        let code = [0xc4, 0xe1, p1, opcode, 0xca];
        let mut state = state_with(0);
        state.activity = Some(od_isa::CpuActivity::Running);
        state.sti_shadow = Some(od_isa::StiShadow::Clear);
        state.cr4 =
            Some(CR4_BASE | CR4_OSFXSR | CR4_OSXSAVE | if osxmmexcpt { 1 << 10 } else { 0 });
        state.xcr0 = Some(0b111);
        state.sse.as_mut().unwrap().mxcsr = 0x1f80 & !(1 << 7);
        state.rflags = 0x8d5 | (1 << 9) | (1 << 21);
        state.sse.as_mut().unwrap().xmm[1] = [0xa5; 16];
        state.sse.as_mut().unwrap().xmm[2] = [0x5a; 16];
        state.sse.as_mut().unwrap().xmm[3] = [0x33; 16];
        state.sse.as_mut().unwrap().ymm_hi[1] = [0x55; 16];
        let width = if double { 8 } else { 4 };
        let nan: u64 = if double {
            if snan {
                0x7ff0_0000_0000_0001
            } else {
                0x7ff8_0000_0000_0001
            }
        } else if snan {
            0x7f80_0001
        } else {
            0x7fc0_0001
        };
        state.sse.as_mut().unwrap().xmm[1][..width].copy_from_slice(&nan.to_le_bytes()[..width]);
        let before_rflags = state.rflags;
        let before_xmm = state.sse.as_ref().unwrap().xmm.clone();
        let before_ymm = state.sse.as_ref().unwrap().ymm_hi.clone();
        let before_mxcsr = state.sse.as_ref().unwrap().mxcsr;
        let mut memory = VexAdmissionMemory::new(&code);
        let result = run(&mut state, &mut memory);
        assert!(
            matches!(result.exit, execute::RunExit::Fault(ref fault)
                if fault.vector == if osxmmexcpt { 19 } else { 6 }),
            "{code:02x?}: {result:?}"
        );
        assert_eq!(state.rflags, before_rflags);
        assert_eq!(state.sse.as_ref().unwrap().xmm, before_xmm);
        assert_eq!(state.sse.as_ref().unwrap().ymm_hi, before_ymm);
        assert_eq!(
            state.sse.as_ref().unwrap().mxcsr,
            before_mxcsr | 1,
            "unmasked IE status is set; mask/control bits remain unchanged"
        );
        assert!(memory.reads.is_empty());
    }

    for double in [false, true] {
        for ordered in [false, true] {
            let opcode = if ordered { 0x2f } else { 0x2e };
            let p1 = 0x78 | u8::from(double);
            let code = [0xc4, 0xe1, p1, opcode, 0xca];
            let width = if double { 8 } else { 4 };
            for daz in [false, true] {
                let mut state = state_with(0);
                state.sse.as_mut().unwrap().mxcsr = 0x1f80 | if daz { 1 << 6 } else { 0 };
                let subnormal = if double { 1u64 } else { 1u64 };
                state.sse.as_mut().unwrap().xmm[1][..width]
                    .copy_from_slice(&subnormal.to_le_bytes()[..width]);
                state.sse.as_mut().unwrap().xmm[2][..width].fill(0);
                let mut memory = Ram::new(CODE, &code);
                assert!(matches!(
                    execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                    StepOutcome::Advanced
                ));
                assert_eq!(
                    state.rflags & 0x8d5,
                    if daz { 1 << 6 } else { 0 },
                    "DAZ replaces the denormal with zero before comparison"
                );
                assert_eq!(
                    state.sse.as_ref().unwrap().mxcsr & (1 << 1),
                    if daz { 0 } else { 1 << 1 },
                    "DE is suppressed by DAZ"
                );
            }
        }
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

#[test]
fn a7_2e_vpsrld_vpsrad_immediate_widths_counts_and_encoding() {
    use od_isa::long_decode::VexShiftImmKind as SK;

    let encode = |kind: SK, bits: u32, w: bool, destination: u8, source: u8, count: u8| {
        let digit = match kind {
            SK::Psrld => 2,
            SK::Psrad => 4,
            _ => unreachable!("only the paired dword right shifts are encoded here"),
        };
        let vex2 = if source >= 8 { 0xc1 } else { 0xe1 };
        let vex3 =
            (u8::from(w) << 7) | ((!destination & 0x0f) << 3) | (u8::from(bits == 256) << 2) | 1; // pp=66
        [
            0xc4,
            vex2,
            vex3,
            0x72,
            0xc0 | (digit << 3) | (source & 7),
            count,
        ]
    };
    let source_lanes = [
        i32::MIN,
        -0x4000_0001,
        -1,
        0,
        1,
        0x4000_0000,
        i32::MAX,
        i32::MIN + 1,
    ];
    let counts = [0, 1, 31, 32, 33, 63, 255];

    for kind in [SK::Psrld, SK::Psrad] {
        for bits in [128, 256] {
            for w in [false, true] {
                for count in counts {
                    let destination = 12;
                    let source = 10;
                    let code = encode(kind, bits, w, destination, source, count);
                    let decoded = long_decode::decode(
                        &mut Ram::new(CODE, &code),
                        CODE,
                        AccessContext::default(),
                    )
                    .expect("VPSRLD/VPSRAD register-only NDD form decodes");
                    assert!(matches!(
                        decoded.operation,
                        Operation::VexShiftImm {
                            kind: decoded_kind,
                            bits: decoded_bits,
                            destination: decoded_destination,
                            source: Sse3Source::Register(decoded_source),
                            immediate,
                        } if decoded_kind == kind
                            && decoded_bits == bits
                            && decoded_destination == destination
                            && decoded_source == source
                            && immediate == count
                    ));

                    let mut state = state_with(0);
                    state.rflags = 0x8d5;
                    state.sse.as_mut().unwrap().mxcsr = 0x1f80;
                    // Store complete, distinct source lanes rather than a repeated byte pattern.
                    for (lane, value) in source_lanes.iter().take(4).enumerate() {
                        state.sse.as_mut().unwrap().xmm[source as usize][lane * 4..lane * 4 + 4]
                            .copy_from_slice(&value.to_le_bytes());
                    }
                    for (lane, value) in source_lanes.iter().skip(4).enumerate() {
                        state.sse.as_mut().unwrap().ymm_hi[source as usize][lane * 4..lane * 4 + 4]
                            .copy_from_slice(&value.to_le_bytes());
                    }
                    state.sse.as_mut().unwrap().xmm[destination as usize] = [0xa5; 16];
                    state.sse.as_mut().unwrap().ymm_hi[destination as usize] = [0x5a; 16];
                    let before_flags = state.rflags;
                    let before_mxcsr = state.sse.as_ref().unwrap().mxcsr;
                    let mut memory = Ram::new(CODE, &code);
                    assert!(matches!(
                        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                        StepOutcome::Advanced
                    ));

                    let lane_count = (bits / 32) as usize;
                    let expected = |value: i32| match kind {
                        SK::Psrld => {
                            if count >= 32 {
                                0
                            } else {
                                ((value as u32) >> count) as i32
                            }
                        }
                        SK::Psrad => {
                            if count >= 32 {
                                if value < 0 { -1 } else { 0 }
                            } else {
                                value >> count
                            }
                        }
                        _ => unreachable!(),
                    };
                    let sse = state.sse.as_ref().unwrap();
                    for lane in 0..lane_count {
                        let input = source_lanes[lane];
                        let (output, output_lane) = if lane < 4 {
                            (&sse.xmm[destination as usize], lane)
                        } else {
                            (&sse.ymm_hi[destination as usize], lane - 4)
                        };
                        let got = i32::from_le_bytes(
                            output[output_lane * 4..output_lane * 4 + 4]
                                .try_into()
                                .unwrap(),
                        );
                        assert_eq!(
                            got,
                            expected(input),
                            "{kind:?} L={bits} W={w} count={count} lane={lane}"
                        );
                    }
                    if bits == 128 {
                        assert_eq!(sse.ymm_hi[destination as usize], [0; 16]);
                    }
                    assert_eq!(state.rflags, before_flags);
                    assert_eq!(sse.mxcsr, before_mxcsr);
                }
            }
        }
    }

    // Destination aliases the register source for both opcode extensions.
    for kind in [SK::Psrld, SK::Psrad] {
        let code = encode(kind, 256, true, 7, 7, 1);
        let mut state = state_with(0);
        let source = [i32::MIN, -1, 0, i32::MAX, -2, 1, 0, 2];
        for (lane, value) in source.iter().take(4).enumerate() {
            state.sse.as_mut().unwrap().xmm[7][lane * 4..lane * 4 + 4]
                .copy_from_slice(&value.to_le_bytes());
        }
        for (lane, value) in source.iter().skip(4).enumerate() {
            state.sse.as_mut().unwrap().ymm_hi[7][lane * 4..lane * 4 + 4]
                .copy_from_slice(&value.to_le_bytes());
        }
        let mut memory = Ram::new(CODE, &code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        let expected = |value: i32| match kind {
            SK::Psrld => ((value as u32) >> 1) as i32,
            SK::Psrad => value >> 1,
            _ => unreachable!(),
        };
        for (lane, value) in source.iter().enumerate() {
            let bytes = if lane < 4 {
                &state.sse.as_ref().unwrap().xmm[7]
            } else {
                &state.sse.as_ref().unwrap().ymm_hi[7]
            };
            let lane = lane % 4;
            assert_eq!(
                i32::from_le_bytes(bytes[lane * 4..lane * 4 + 4].try_into().unwrap()),
                expected(*value)
            );
        }
    }

    // The operand form is register-only and the ModRM.reg field is an opcode extension.
    for code in [
        [0xc4, 0xe1, 0x61, 0x72, 0xd8, 1], // unassigned /3
        [0xc4, 0xe1, 0x61, 0x72, 0xe8, 1], // unassigned /5
        [0xc4, 0xe1, 0x60, 0x72, 0xd0, 1], // wrong pp
        [0xc4, 0xe1, 0x62, 0x72, 0xd0, 1], // F3 pp
        [0xc4, 0xe1, 0x63, 0x72, 0xd0, 1], // F2 pp
        [0xc4, 0xe1, 0x61, 0x72, 0x10, 1], // ModRM.mod != 11
    ] {
        assert!(
            matches!(
                long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default()),
                Err(long_decode::DecodeError::Invalid { .. })
            ),
            "malformed register-only shift must be rejected: {code:02x?}"
        );
    }

    let bad_memory_code = [0xc4, 0xe1, 0x61, 0x72, 0x10, 1]; // VPSRLD with ModRM.mod=00
    let mut bad_state = state_with(0);
    bad_state.gpr[Register::Rax as usize] = DATA;
    let before_bad = bad_state.clone();
    let mut bad_memory = LogicTraceMemory {
        code: bad_memory_code.to_vec(),
        data_base: DATA,
        data: vec![0x80; 16],
        reads: Vec::new(),
        fail_at: None,
    };
    let outcome = execute::step(&mut bad_state, &mut bad_memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
    assert!(
        bad_memory.reads.is_empty(),
        "invalid memory form must not read data"
    );
    assert_eq!(bad_state, before_bad);

    let code = encode(SK::Psrld, 256, false, 3, 2, 1);
    let mut gated = state_with(CR4_OSXSAVE);
    gated.xcr0 = Some(0b010);
    let before = gated.clone();
    let mut memory = Ram::new(CODE, &code);
    let outcome = execute::step(&mut gated, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
    assert_eq!(
        gated, before,
        "missing YMM state rejects before instruction effects"
    );
}

#[test]
fn a7_2e_vpsrlq_immediate_width_counts_aliases_and_gates() {
    use od_isa::long_decode::VexShiftImmKind as SK;

    let values = [
        u64::MAX,
        0x8000_0000_0000_0001,
        0x0123_4567_89ab_cdef,
        0xfedc_ba98_7654_3210,
    ];
    let qwords = |values: &[u64]| {
        let mut bytes = Vec::with_capacity(values.len() * 8);
        for value in values {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        bytes
    };

    // VEX.NDD.256.66.0F.WIG 73 /2 ib: vvvv is the destination, ModRM.reg
    // is fixed /2, and ModRM.r/m is a YMM register source (not memory).
    for p1 in [0x75, 0xf5] {
        // W=0 and W=1 are both accepted (WIG).
        for count in [0u8, 1, 63, 64, 65, 0xff] {
            let code = [0xc4, 0xe1, p1, 0x73, 0xd2, count]; // ymm1 = ymm2 >> count
            let decoded =
                long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                    .expect("VPSRLQ immediate register form decodes");
            assert!(matches!(
                decoded.operation,
                Operation::VexShiftImm {
                    kind: SK::Psrlq,
                    bits: 256,
                    destination: 1,
                    source: Sse3Source::Register(2),
                    immediate,
                } if immediate == count
            ));

            let mut state = state_with(CR4_OSXSAVE);
            state.xcr0 = Some(0b110);
            state.rflags = 0x8d7;
            state.sse.as_mut().unwrap().mxcsr = 0x1f80;
            state.sse.as_mut().unwrap().xmm[1] = [0x55; 16];
            state.sse.as_mut().unwrap().ymm_hi[1] = [0xaa; 16];
            state.sse.as_mut().unwrap().xmm[2].copy_from_slice(&qwords(&values[..2]));
            state.sse.as_mut().unwrap().ymm_hi[2].copy_from_slice(&qwords(&values[2..]));
            let flags_before = state.rflags;
            let mxcsr_before = state.sse.as_ref().unwrap().mxcsr;
            let mut memory = Ram::new(CODE, &code);
            assert!(matches!(
                execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                StepOutcome::Advanced
            ));
            let actual = state.sse.as_ref().unwrap();
            for lane in 0..4 {
                let bytes = if lane < 2 {
                    &actual.xmm[1]
                } else {
                    &actual.ymm_hi[1]
                };
                let local_lane = lane % 2;
                let got = u64::from_le_bytes(
                    bytes[local_lane * 8..local_lane * 8 + 8]
                        .try_into()
                        .unwrap(),
                );
                let expected = if count >= 64 {
                    0
                } else {
                    values[lane] >> count
                };
                assert_eq!(got, expected, "p1={p1:#04x}, count={count}, lane={lane}");
            }
            assert_eq!(state.rflags, flags_before);
            assert_eq!(actual.mxcsr, mxcsr_before);
        }
    }

    // The destination may alias the ModRM.r/m source; immediate shifts have
    // no separate merge source because VEX.vvvv names the destination.
    let alias = [0xc4, 0xe1, 0x6d, 0x73, 0xd2, 1]; // ymm2 = ymm2 >> 1
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b110);
    state.sse.as_mut().unwrap().xmm[2].copy_from_slice(&qwords(&values[..2]));
    state.sse.as_mut().unwrap().ymm_hi[2].copy_from_slice(&qwords(&values[2..]));
    let mut memory = Ram::new(CODE, &alias);
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    for lane in 0..4 {
        let bytes = if lane < 2 {
            &state.sse.as_ref().unwrap().xmm[2]
        } else {
            &state.sse.as_ref().unwrap().ymm_hi[2]
        };
        let got = u64::from_le_bytes(
            bytes[(lane % 2) * 8..(lane % 2) * 8 + 8]
                .try_into()
                .unwrap(),
        );
        assert_eq!(got, values[lane] >> 1);
    }

    // Extended VEX.vvvv destination and ModRM.r/m source registers.
    let high_regs = [0xc4, 0x41, 0xb5, 0x73, 0xd2, 1]; // ymm9 = ymm10 >> 1, W=1
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b110);
    state.sse.as_mut().unwrap().xmm[10].copy_from_slice(&qwords(&values[..2]));
    state.sse.as_mut().unwrap().ymm_hi[10].copy_from_slice(&qwords(&values[2..]));
    let mut memory = Ram::new(CODE, &high_regs);
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(
        state.sse.as_ref().unwrap().xmm[9],
        qwords(&values[..2])
            .chunks_exact(8)
            .map(|lane| (u64::from_le_bytes(lane.try_into().unwrap()) >> 1).to_le_bytes())
            .flatten()
            .collect::<Vec<_>>()[..]
    );
    assert_eq!(
        state.sse.as_ref().unwrap().ymm_hi[9],
        qwords(&values[2..])
            .chunks_exact(8)
            .map(|lane| (u64::from_le_bytes(lane.try_into().unwrap()) >> 1).to_le_bytes())
            .flatten()
            .collect::<Vec<_>>()[..]
    );

    // The 128-bit sibling is AVX, and clears the destination's YMM-high state.
    let xmm_code = [0xc5, 0xf1, 0x73, 0xd2, 1]; // xmm1 = xmm2 >> 1
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b110);
    state.sse.as_mut().unwrap().xmm[1] = [0xaa; 16];
    state.sse.as_mut().unwrap().ymm_hi[1] = [0xbb; 16];
    state.sse.as_mut().unwrap().xmm[2].copy_from_slice(&qwords(&values[..2]));
    let mut memory = Ram::new(CODE, &xmm_code);
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(
        state.sse.as_ref().unwrap().xmm[1],
        qwords(&values[..2])
            .chunks_exact(8)
            .flat_map(|lane| (u64::from_le_bytes(lane.try_into().unwrap()) >> 1).to_le_bytes())
            .collect::<Vec<_>>()
            .as_slice()
    );
    assert_eq!(state.sse.as_ref().unwrap().ymm_hi[1], [0; 16]);

    // Keep the other 0F 73 extensions admitted: /3=PSRLDQ, /6=PSLLQ and
    // /7=PSLLDQ are siblings, not VPSRLQ. /3 and /7 also execute in
    // vex_shift_imm_forms; exercise /6 here as well.
    for (digit, expected_kind) in [(3, SK::Psrldq), (6, SK::Psllq), (7, SK::Pslldq)] {
        let modrm = 0xc2 | (digit << 3);
        let code = [0xc4, 0xe1, 0x75, 0x73, modrm, 1];
        let decoded =
            long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                .expect("other documented 0F 73 extension remains admitted");
        assert!(matches!(
            decoded.operation,
            Operation::VexShiftImm {
                kind,
                bits: 256,
                destination: 1,
                source: Sse3Source::Register(2),
                immediate: 1,
            } if kind == expected_kind
        ));
    }
    let psllq = [0xc4, 0xe1, 0x75, 0x73, 0xf2, 1]; // ymm1 = ymm2 << 1 (/6)
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b110);
    state.sse.as_mut().unwrap().xmm[2].copy_from_slice(&qwords(&values[..2]));
    state.sse.as_mut().unwrap().ymm_hi[2].copy_from_slice(&qwords(&values[2..]));
    let mut memory = Ram::new(CODE, &psllq);
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    let shifted = [
        &state.sse.as_ref().unwrap().xmm[1],
        &state.sse.as_ref().unwrap().ymm_hi[1],
    ];
    for (half, bytes) in shifted.into_iter().enumerate() {
        for lane in 0..2 {
            let got = u64::from_le_bytes(bytes[lane * 8..lane * 8 + 8].try_into().unwrap());
            assert_eq!(got, values[half * 2 + lane].wrapping_shl(1));
        }
    }

    // Opcode 73 /2 is register-only. Invalid pp, ModRM.mod, or extension
    // combinations become #UD without a data read; W is WIG and both L values
    // are valid widths, so neither is an invalid-field case.
    for malformed in [
        [0xc4, 0xe1, 0x74, 0x73, 0x12, 1], // pp=none, apparent memory operand
        [0xc4, 0xe1, 0x76, 0x73, 0x12, 1], // pp=F3
        [0xc4, 0xe1, 0x77, 0x73, 0x12, 1], // pp=F2
        [0xc4, 0xe1, 0x75, 0x73, 0x12, 1], // mod=00, /2: memory is forbidden
        [0xc4, 0xe1, 0x75, 0x73, 0xc2, 1], // /0 is not an opcode-73 extension
    ] {
        assert!(
            matches!(
                long_decode::decode(
                    &mut Ram::new(CODE, &malformed),
                    CODE,
                    AccessContext::default()
                ),
                Err(long_decode::DecodeError::Invalid { .. })
            ),
            "{malformed:02x?}"
        );
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b110);
        state.gpr[Register::Rdx as usize] = DATA;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(&malformed);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());
        assert!(memory.writes.is_empty());
    }

    // A valid YMM operation is still rejected before execution if XCR0 lacks
    // YMM state; the operand is register-only, so no data-memory access occurs.
    let mut gated = state_with(CR4_OSXSAVE);
    gated.xcr0 = Some(0b010);
    let before = gated.clone();
    let mut memory = Ram::new(CODE, &high_regs);
    let outcome = execute::step(&mut gated, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
    assert_eq!(gated, before);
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

/// A7.2c memory-source floating broadcasts use the architectural m32/m64/m128
/// operand widths, replicate bits without FP effects, and accept unaligned
/// addresses at CPL0. This checks guest-memory request sizes and makes no claim
/// about physical bus access width.
#[test]
fn a7_2c_memory_float_broadcasts_replicate_exact_operands() {
    let cases: [(&[u8], usize, Vec<u8>, usize); 4] = [
        (
            &[0xc4, 0xe2, 0x79, 0x18, 0x00], // VBROADCASTSS xmm0,m32
            4,
            0x4433_2211u32.to_le_bytes().repeat(4),
            16,
        ),
        (
            &[0xc4, 0xe2, 0x7d, 0x18, 0x00], // VBROADCASTSS ymm0,m32
            4,
            0x8877_6655u32.to_le_bytes().repeat(8),
            32,
        ),
        (
            &[0xc4, 0xe2, 0x7d, 0x19, 0x00], // VBROADCASTSD ymm0,m64
            8,
            0x8877_6655_4433_2211u64.to_le_bytes().repeat(4),
            32,
        ),
        (
            &[0xc4, 0xe2, 0x7d, 0x1a, 0x00], // VBROADCASTF128 ymm0,m128
            16,
            (0u8..16).collect::<Vec<_>>().repeat(2),
            32,
        ),
    ];

    for (code, source_width, expected, result_width) in cases {
        for offset in [0, 1] {
            let mut state = state_with(CR4_OSXSAVE);
            state.gpr[Register::Rax as usize] = DATA + offset;
            state.rflags = 0x8d7;
            state.sse.as_mut().unwrap().mxcsr = 0x3f80;
            state.sse.as_mut().unwrap().xmm[0] = [0xa5; 16];
            state.sse.as_mut().unwrap().ymm_hi[0] = [0x5a; 16];

            let source = expected[..source_width].to_vec();
            let mut memory = LogicTraceMemory {
                code: code.to_vec(),
                data_base: DATA,
                data: vec![0; 64],
                reads: Vec::new(),
                fail_at: None,
            };
            memory.data[offset as usize..offset as usize + source.len()].copy_from_slice(&source);

            let outcome = execute::step(
                &mut state,
                &mut memory,
                AccessContext {
                    privilege: od_isa::PrivilegeLevel::Ring0,
                    ..AccessContext::default()
                },
            )
            .unwrap();
            assert!(
                matches!(outcome, StepOutcome::Advanced),
                "{code:02x?}: {outcome:?}"
            );
            assert_eq!(memory.reads, vec![(DATA + offset, source_width)]);
            let sse = state.sse.as_ref().unwrap();
            let result = [sse.xmm[0].as_slice(), sse.ymm_hi[0].as_slice()].concat();
            assert_eq!(&result[..result_width], expected.as_slice(), "{code:02x?}");
            if result_width == 16 {
                assert_eq!(sse.ymm_hi[0], [0; 16], "VEX.128 clears upper YMM");
            }
            assert_eq!(sse.mxcsr, 0x3f80, "broadcast does not affect MXCSR");
            assert_eq!(state.rflags, 0x8d7, "broadcast does not affect flags");
        }
    }
}

#[test]
fn a7_2c_memory_float_broadcast_invalid_encodings_and_faults_are_atomic() {
    let invalid_codes: [&[u8]; 9] = [
        &[0xc4, 0xe2, 0xf9, 0x18, 0x00], // W=1
        &[0xc4, 0xe2, 0x69, 0x18, 0x00], // reserved vvvv != 1111
        &[0xc4, 0xe2, 0x78, 0x18, 0x00], // pp=00
        &[0xc4, 0xe2, 0x7a, 0x19, 0x00], // pp=F3
        &[0xc4, 0xe2, 0x7b, 0x1a, 0x00], // pp=F2
        &[0xc4, 0xe2, 0x79, 0x19, 0x00], // VBROADCASTSD L=0
        &[0xc4, 0xe2, 0x79, 0x1a, 0x00], // VBROADCASTF128 L=0
        &[0xc4, 0xe2, 0x7d, 0x1a, 0xc0], // VBROADCASTF128 register source
        &[0xc4, 0xe2, 0xf9, 0x1a, 0x00], // F128 W=1
    ];
    for code in invalid_codes {
        assert!(
            matches!(
                long_decode::decode(&mut Ram::new(CODE, code), CODE, AccessContext::default()),
                Err(long_decode::DecodeError::Invalid { .. })
            ),
            "{code:02x?} must decode Invalid/#UD"
        );

        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = u64::MAX;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6),
            "{code:02x?}: {outcome:?}"
        );
        assert_eq!(state, before, "{code:02x?}: #UD must preserve state");
        assert!(
            memory.reads.is_empty(),
            "{code:02x?}: invalid form read data"
        );
    }

    for (code, width) in [
        (&[0xc4, 0xe2, 0x79, 0x18, 0x00][..], 4usize),
        (&[0xc4, 0xe2, 0x7d, 0x19, 0x00][..], 8usize),
        (&[0xc4, 0xe2, 0x7d, 0x1a, 0x00][..], 16usize),
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = DATA;
        state.sse.as_mut().unwrap().xmm[0] = [0xa5; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0x5a; 16];
        let before = state.clone();
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: DATA,
            data: vec![0; 32],
            reads: Vec::new(),
            fail_at: Some(DATA + width as u64 - 1),
        };
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 14 && fault.linear_address == Some(DATA + width as u64 - 1)),
            "{code:02x?}: {outcome:?}"
        );
        assert_eq!(memory.reads, vec![(DATA, width)]);
        assert_eq!(state, before, "#PF must not commit vector state or RIP");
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

fn dword(value: u32) -> [u8; 4] {
    value.to_le_bytes()
}

#[test]
fn vpinsrd_register_extends_registers_merges_vvvv_and_zeroes_upper() {
    // vpinsrd xmm9, xmm10, r12d, 3: exercise VEX.R, VEX.B and vvvv.
    let code = [0xc4, 0x43, 0x29, 0x22, 0xcc, 0x03];
    let decoded = long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
        .expect("VPINSRD decodes");
    assert!(matches!(
        decoded.operation,
        Operation::VexPinsrd {
            destination: 9,
            src1: 10,
            source: long_decode::Sse41Operand::Gpr(12),
            immediate: 3,
        }
    ));

    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::R12 as usize] = 0xfeed_beef_1234_5678;
    state.xcr0 = Some(0b110);
    {
        let sse = state.sse.as_mut().unwrap();
        sse.xmm[10] = [0x5a; 16];
        sse.xmm[9] = [0xa5; 16];
        sse.ymm_hi[9] = [0xff; 16];
    }
    let outcome = execute::step(
        &mut state,
        &mut Ram::new(CODE, &code),
        AccessContext::default(),
    )
    .unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let sse = state.sse.as_ref().unwrap();
    assert_eq!(&sse.xmm[9][..12], &[0x5a; 12]);
    assert_eq!(&sse.xmm[9][12..], &0x1234_5678u32.to_le_bytes());
    assert_eq!(sse.ymm_hi[9], [0; 16]);
    assert_eq!(state.rip, CODE + code.len() as u64);
}

#[test]
fn vpinsrd_memory_uses_r13_and_commits_only_after_read() {
    // vpinsrd xmm2, xmm3, dword ptr [r13], 1.
    let code = [0xc4, 0x83, 0x61, 0x22, 0x55, 0x00, 0x05];
    let mut mem = Ram::new(CODE, &code);
    mem.fill(DATA, &dword(0x89ab_cdef));
    let decoded = long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
        .expect("VPINSRD memory form decodes");
    assert!(
        matches!(
            decoded.operation,
            Operation::VexPinsrd {
                destination: 2,
                src1: 3,
                source: long_decode::Sse41Operand::Memory(_),
                immediate: 5
            }
        ),
        "{:?}",
        decoded.operation
    );
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::R13 as usize] = DATA;
    state.xcr0 = Some(0b110);
    if let Operation::VexPinsrd {
        source: long_decode::Sse41Operand::Memory(operand),
        ..
    } = decoded.operation
    {
        assert_eq!(
            operand
                .linear_address_48(&state, CODE + code.len() as u64)
                .unwrap(),
            DATA
        );
    }
    state.sse.as_mut().unwrap().xmm[3] = [0x31; 16];
    state.sse.as_mut().unwrap().ymm_hi[2] = [0xff; 16];
    let outcome = execute::step(&mut state, &mut mem, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let sse = state.sse.as_ref().unwrap();
    assert_eq!(&sse.xmm[2][..4], &[0x31; 4]);
    assert_eq!(&sse.xmm[2][4..8], &0x89ab_cdefu32.to_le_bytes());
    assert_eq!(&sse.xmm[2][8..], &[0x31; 8]);
    assert_eq!(sse.ymm_hi[2], [0; 16]);

    // An unmapped source fails before either half of the destination is committed.
    state.rip = CODE;
    state.gpr[Register::R13 as usize] = 0x22000;
    state.sse.as_mut().unwrap().xmm[2] = [0x77; 16];
    state.sse.as_mut().unwrap().ymm_hi[2] = [0x88; 16];
    let before = state.clone();
    let _ = execute::step(
        &mut state,
        &mut Ram::new(CODE, &code),
        AccessContext::default(),
    );
    assert_eq!(state, before);
}

#[test]
fn vpinsrd_rejects_reserved_l_and_wrong_pp_encodings() {
    for code in [
        &[0xc4, 0x43, 0x2d, 0x22, 0xcc, 0x00][..], // L=1
        &[0xc4, 0x43, 0xab, 0x22, 0xcc, 0x00][..], // wrong pp
    ] {
        assert!(
            matches!(
                long_decode::decode(&mut Ram::new(CODE, code), CODE, AccessContext::default()),
                Err(long_decode::DecodeError::Invalid { .. })
            ),
            "{code:02x?}"
        );
    }
}

#[test]
fn vpinsrq_valid_sibling_remains_unsupported() {
    // 66.0F3A.W1 22 /r ib is VPINSRQ; this slice implements only VPINSRD.
    let code = [0xc4, 0xe3, 0xf1, 0x22, 0xc2, 0x00];
    assert!(matches!(
        long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default()),
        Err(long_decode::DecodeError::Unsupported { .. })
    ));
}

#[test]
fn vpinsrd_checks_xcr0_before_memory_access_or_state_commit() {
    let code = [0xc4, 0x83, 0x61, 0x22, 0x55, 0x00, 0x05];
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b001);
    state.gpr[Register::R13 as usize] = u64::MAX;
    state.sse.as_mut().unwrap().xmm[2] = [0x77; 16];
    state.sse.as_mut().unwrap().ymm_hi[2] = [0x88; 16];
    let before_xmm = state.sse.as_ref().unwrap().xmm;
    let before_hi = state.sse.as_ref().unwrap().ymm_hi;
    let outcome = execute::step(
        &mut state,
        &mut Ram::new(CODE, &code),
        AccessContext::default(),
    )
    .unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
    assert_eq!(state.rip, CODE);
    assert_eq!(state.sse.as_ref().unwrap().xmm, before_xmm);
    assert_eq!(state.sse.as_ref().unwrap().ymm_hi, before_hi);
}

#[test]
fn avx2_broadcastd_and_integer_alias_cross_forms_execute() {
    // vpbroadcastd ymm12, xmm0; vperm2i128 ymm1, ymm1, ymm2, 0x31;
    // vinserti128 ymm3, ymm4, xmm5, 1. Exercise R/B extensions and integer aliases.
    let broadcast = [0xc4, 0x62, 0x7d, 0x58, 0xe0];
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b110);
    state.sse.as_mut().unwrap().xmm[0] = i32x4(3, 4, 5, 6);
    let decoded = long_decode::decode(
        &mut Ram::new(CODE, &broadcast),
        CODE,
        AccessContext::default(),
    )
    .expect("VPBROADCASTD decodes");
    assert!(matches!(
        decoded.operation,
        Operation::VexCross {
            kind: long_decode::VexCrossKind::Broadcastd,
            bits: 256,
            destination: 12,
            source: Sse3Source::Register(0),
            ..
        }
    ));
    let outcome = execute::step(
        &mut state,
        &mut Ram::new(CODE, &broadcast),
        AccessContext::default(),
    )
    .unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(state.sse.as_ref().unwrap().xmm[12], i32x4(3, 3, 3, 3));
    assert_eq!(state.sse.as_ref().unwrap().ymm_hi[12], i32x4(3, 3, 3, 3));

    let permute = [0xc4, 0xe3, 0x75, 0x46, 0xca, 0x21];
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b110);
    state.sse.as_mut().unwrap().xmm[1] = i32x4(10, 11, 12, 13);
    state.sse.as_mut().unwrap().ymm_hi[1] = i32x4(20, 21, 22, 23);
    state.sse.as_mut().unwrap().xmm[2] = i32x4(30, 31, 32, 33);
    state.sse.as_mut().unwrap().ymm_hi[2] = i32x4(40, 41, 42, 43);
    let outcome = execute::step(
        &mut state,
        &mut Ram::new(CODE, &permute),
        AccessContext::default(),
    )
    .unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let sse = state.sse.as_ref().unwrap();
    assert_eq!(sse.xmm[1], i32x4(20, 21, 22, 23));
    assert_eq!(sse.ymm_hi[1], i32x4(30, 31, 32, 33));

    let insert = [0xc4, 0xe3, 0x5d, 0x38, 0xdd, 0x01];
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b110);
    state.sse.as_mut().unwrap().xmm[4] = i32x4(1, 2, 3, 4);
    state.sse.as_mut().unwrap().ymm_hi[4] = i32x4(5, 6, 7, 8);
    state.sse.as_mut().unwrap().xmm[5] = i32x4(9, 10, 11, 12);
    let outcome = execute::step(
        &mut state,
        &mut Ram::new(CODE, &insert),
        AccessContext::default(),
    )
    .unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let sse = state.sse.as_ref().unwrap();
    assert_eq!(sse.xmm[3], i32x4(1, 2, 3, 4));
    assert_eq!(sse.ymm_hi[3], i32x4(9, 10, 11, 12));
}

#[test]
fn a7_2e_vinserti128_memory_selector_and_fault_contract() {
    use long_decode::VexCrossKind;

    let merge_low: [u8; 16] = std::array::from_fn(|index| (0x10 + index) as u8);
    let merge_high: [u8; 16] = std::array::from_fn(|index| (0x40 + index) as u8);
    let inserted: [u8; 16] = std::array::from_fn(|index| (0x80 + index) as u8);
    // All 256 imm8 values prove bit 0 selects the lane and bits 7:1 are ignored.
    for immediate in 0u8..=u8::MAX {
        let code = [0xc4, 0xe3, 0x5d, 0x38, 0xdd, immediate];
        let decoded =
            long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                .expect("VINSERTI128 register form decodes");
        assert!(matches!(
            decoded.operation,
            Operation::VexCross {
                kind: VexCrossKind::Inserti128,
                bits: 256,
                destination: 3,
                src1: 4,
                source: Sse3Source::Register(5),
                immediate: decoded_immediate,
            } if decoded_immediate == immediate
        ));

        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b110);
        state.rflags = 0x8d5;
        {
            let sse = state.sse.as_mut().unwrap();
            sse.xmm[4] = merge_low;
            sse.ymm_hi[4] = merge_high;
            sse.xmm[5] = inserted;
            sse.xmm[3] = [0xa5; 16];
            sse.ymm_hi[3] = [0x5a; 16];
        }
        let before_flags = state.rflags;
        let before_mxcsr = state.sse.as_ref().unwrap().mxcsr;
        let outcome = execute::step(
            &mut state,
            &mut Ram::new(CODE, &code),
            AccessContext::default(),
        )
        .unwrap();
        assert!(
            matches!(outcome, StepOutcome::Advanced),
            "imm={immediate:#04x}: {outcome:?}"
        );
        let sse = state.sse.as_ref().unwrap();
        assert_eq!(
            sse.xmm[3],
            if immediate & 1 == 0 {
                inserted
            } else {
                merge_low
            },
            "imm={immediate:#04x} low half"
        );
        assert_eq!(
            sse.ymm_hi[3],
            if immediate & 1 == 0 {
                merge_high
            } else {
                inserted
            },
            "imm={immediate:#04x} high half"
        );
        assert_eq!(state.rflags, before_flags);
        assert_eq!(sse.mxcsr, before_mxcsr);
    }

    // R/B extensions are independent; vvvv remains the live YMM merge input.
    let extended = [0xc4, 0x43, 0x1d, 0x38, 0xca, 0x01];
    let decoded = long_decode::decode(
        &mut Ram::new(CODE, &extended),
        CODE,
        AccessContext::default(),
    )
    .expect("extended VINSERTI128 register form decodes");
    assert!(matches!(
        decoded.operation,
        Operation::VexCross {
            kind: VexCrossKind::Inserti128,
            destination: 9,
            src1: 12,
            source: Sse3Source::Register(10),
            immediate: 1,
            ..
        }
    ));
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b110);
    state.sse.as_mut().unwrap().xmm[12] = merge_low;
    state.sse.as_mut().unwrap().ymm_hi[12] = merge_high;
    state.sse.as_mut().unwrap().xmm[10] = inserted;
    let outcome = execute::step(
        &mut state,
        &mut Ram::new(CODE, &extended),
        AccessContext::default(),
    )
    .unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced));
    assert_eq!(state.sse.as_ref().unwrap().xmm[9], merge_low);
    assert_eq!(state.sse.as_ref().unwrap().ymm_hi[9], inserted);

    // Destination aliasing the merge source preserves the untouched half.
    let alias_merge = [0xc4, 0xe3, 0x65, 0x38, 0xdd, 0x00]; // dst=vvvv=3, rm=5
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b110);
    state.sse.as_mut().unwrap().xmm[3] = merge_low;
    state.sse.as_mut().unwrap().ymm_hi[3] = merge_high;
    state.sse.as_mut().unwrap().xmm[5] = inserted;
    let outcome = execute::step(
        &mut state,
        &mut Ram::new(CODE, &alias_merge),
        AccessContext::default(),
    )
    .unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced));
    assert_eq!(state.sse.as_ref().unwrap().xmm[3], inserted);
    assert_eq!(state.sse.as_ref().unwrap().ymm_hi[3], merge_high);

    // Destination also aliases the XMM source; the old low half is captured first.
    let alias_source = [0xc4, 0xe3, 0x5d, 0x38, 0xed, 0x01]; // dst=rm=5, merge=4
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b110);
    state.sse.as_mut().unwrap().xmm[4] = merge_low;
    state.sse.as_mut().unwrap().ymm_hi[4] = merge_high;
    state.sse.as_mut().unwrap().xmm[5] = inserted;
    let outcome = execute::step(
        &mut state,
        &mut Ram::new(CODE, &alias_source),
        AccessContext::default(),
    )
    .unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced));
    assert_eq!(state.sse.as_ref().unwrap().xmm[5], merge_low);
    assert_eq!(state.sse.as_ref().unwrap().ymm_hi[5], inserted);

    // Unaligned m128 is read once, exactly 16 bytes, with no guest writes.
    let memory_code = [0xc4, 0xe3, 0x1d, 0x38, 0x18, 0x01]; // dst=3, merge=12, m128=[rax], high half
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b110);
    state.rflags = 0x8d5;
    state.gpr[Register::Rax as usize] = DATA + 1;
    state.sse.as_mut().unwrap().xmm[12] = merge_low;
    state.sse.as_mut().unwrap().ymm_hi[12] = merge_high;
    let before_flags = state.rflags;
    let before_mxcsr = state.sse.as_ref().unwrap().mxcsr;
    let mut memory = MaskMoveTraceMemory::new(&memory_code, DATA + 1, 32, None);
    memory.data[..16].copy_from_slice(&inserted);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(memory.reads, vec![(DATA + 1, 16)]);
    assert!(memory.writes.is_empty());
    assert_eq!(state.sse.as_ref().unwrap().xmm[3], merge_low);
    assert_eq!(state.sse.as_ref().unwrap().ymm_hi[3], inserted);
    assert_eq!(state.rflags, before_flags);
    assert_eq!(state.sse.as_ref().unwrap().mxcsr, before_mxcsr);

    // A fault in the second half of m128 leaves the full vector and RIP unchanged.
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b110);
    state.rflags = 0x8d5;
    state.gpr[Register::Rax as usize] = DATA + 1;
    state.sse.as_mut().unwrap().xmm[12] = merge_low;
    state.sse.as_mut().unwrap().ymm_hi[12] = merge_high;
    state.sse.as_mut().unwrap().xmm[3] = [0xa5; 16];
    state.sse.as_mut().unwrap().ymm_hi[3] = [0x5a; 16];
    let before = state.clone();
    let mut memory = MaskMoveTraceMemory::new(&memory_code, DATA + 1, 32, Some(DATA + 9));
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(
        outcome,
        StepOutcome::Fault(ref fault)
            if fault.vector == 14 && fault.linear_address == Some(DATA + 9)
    ));
    assert_eq!(memory.reads, vec![(DATA + 1, 16)]);
    assert!(memory.writes.is_empty());
    assert_eq!(state, before);

    // Invalid L/W/pp and missing XCR0 reject before reading the m128 source.
    for bad in [
        [0xc4, 0x63, 0x19, 0x38, 0x18, 0x00], // L=0
        [0xc4, 0x63, 0x9d, 0x38, 0x18, 0x00], // W=1
        [0xc4, 0x63, 0x1c, 0x38, 0x18, 0x00], // pp=00
        [0xc4, 0x63, 0x1e, 0x38, 0x18, 0x00], // pp=F3
        [0xc4, 0x63, 0x1f, 0x38, 0x18, 0x00], // pp=F2
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b110);
        state.gpr[Register::Rax as usize] = DATA + 1;
        let before = state.clone();
        let mut memory = MaskMoveTraceMemory::new(&bad, DATA + 1, 32, None);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6),
            "{bad:02x?}: {outcome:?}"
        );
        assert!(memory.reads.is_empty());
        assert!(memory.writes.is_empty());
        assert_eq!(state, before);
    }
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b011); // no YMM state
    state.gpr[Register::Rax as usize] = DATA + 1;
    let before = state.clone();
    let mut memory = MaskMoveTraceMemory::new(&memory_code, DATA + 1, 32, None);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
    assert!(memory.reads.is_empty());
    assert!(memory.writes.is_empty());
    assert_eq!(state, before);
}

#[test]
fn a7_2e_vperm2i128_exhausts_selectors_memory_width_and_faults_atomically() {
    use long_decode::VexCrossKind;

    let src1_low: [u8; 16] = std::array::from_fn(|i| (0x10 + i) as u8);
    let src1_high: [u8; 16] = std::array::from_fn(|i| (0x30 + i) as u8);
    let src2_low: [u8; 16] = std::array::from_fn(|i| (0x50 + i) as u8);
    let src2_high: [u8; 16] = std::array::from_fn(|i| (0x70 + i) as u8);

    // dst=src1=YMM1, src2=YMM2. Exercise every selector, both independent zero
    // overrides, and all ignored immediate bits with real decoded bytes.
    for immediate in 0u8..=u8::MAX {
        let code = [0xc4, 0xe3, 0x75, 0x46, 0xca, immediate];
        let decoded =
            long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                .expect("VPERM2I128 register form decodes");
        assert!(matches!(
            decoded.operation,
            Operation::VexCross {
                kind: VexCrossKind::Perm2i128,
                bits: 256,
                destination: 1,
                src1: 1,
                source: Sse3Source::Register(2),
                immediate: decoded_immediate,
            } if decoded_immediate == immediate
        ));

        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b110);
        state.rflags = 0x8d5;
        {
            let sse = state.sse.as_mut().unwrap();
            sse.xmm[1] = src1_low;
            sse.ymm_hi[1] = src1_high;
            sse.xmm[2] = src2_low;
            sse.ymm_hi[2] = src2_high;
        }
        let before_flags = state.rflags;
        let before_mxcsr = state.sse.as_ref().unwrap().mxcsr;
        let outcome = execute::step(
            &mut state,
            &mut Ram::new(CODE, &code),
            AccessContext::default(),
        )
        .unwrap();
        assert!(
            matches!(outcome, StepOutcome::Advanced),
            "imm={immediate:#04x}: {outcome:?}"
        );
        let selected = |selector: u8| match selector {
            0 => src1_low,
            1 => src1_high,
            2 => src2_low,
            _ => src2_high,
        };
        let expected_low = if immediate & 0x08 != 0 {
            [0; 16]
        } else {
            selected(immediate & 3)
        };
        let expected_high = if immediate & 0x80 != 0 {
            [0; 16]
        } else {
            selected((immediate >> 4) & 3)
        };
        assert_eq!(
            state.sse.as_ref().unwrap().xmm[1],
            expected_low,
            "imm={immediate:#04x} low"
        );
        assert_eq!(
            state.sse.as_ref().unwrap().ymm_hi[1],
            expected_high,
            "imm={immediate:#04x} high"
        );
        assert_eq!(state.rflags, before_flags);
        assert_eq!(state.sse.as_ref().unwrap().mxcsr, before_mxcsr);
    }

    // Independent R/B extensions prove the vvvv and ModRM.r/m inputs remain live.
    let extended = [0xc4, 0x43, 0x1d, 0x46, 0xca, 0x31];
    let decoded = long_decode::decode(
        &mut Ram::new(CODE, &extended),
        CODE,
        AccessContext::default(),
    )
    .expect("extended VPERM2I128 register form decodes");
    assert!(matches!(
        decoded.operation,
        Operation::VexCross {
            kind: VexCrossKind::Perm2i128,
            destination: 9,
            src1: 12,
            source: Sse3Source::Register(10),
            immediate: 0x31,
            ..
        }
    ));
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b110);
    state.sse.as_mut().unwrap().xmm[12] = src1_low;
    state.sse.as_mut().unwrap().ymm_hi[12] = src1_high;
    state.sse.as_mut().unwrap().xmm[10] = src2_low;
    state.sse.as_mut().unwrap().ymm_hi[10] = src2_high;
    let outcome = execute::step(
        &mut state,
        &mut Ram::new(CODE, &extended),
        AccessContext::default(),
    )
    .unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced));
    assert_eq!(state.sse.as_ref().unwrap().xmm[9], src1_high);
    assert_eq!(state.sse.as_ref().unwrap().ymm_hi[9], src2_high);

    // Destination aliases the ModRM.r/m source; both source vectors are captured first.
    let alias_rm = [0xc4, 0xe3, 0x75, 0x46, 0xd2, 0x20]; // dst=rm=2, src1=1
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b110);
    state.sse.as_mut().unwrap().xmm[1] = src1_low;
    state.sse.as_mut().unwrap().ymm_hi[1] = src1_high;
    state.sse.as_mut().unwrap().xmm[2] = src2_low;
    state.sse.as_mut().unwrap().ymm_hi[2] = src2_high;
    let outcome = execute::step(
        &mut state,
        &mut Ram::new(CODE, &alias_rm),
        AccessContext::default(),
    )
    .unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced));
    assert_eq!(state.sse.as_ref().unwrap().xmm[2], src1_low);
    assert_eq!(state.sse.as_ref().unwrap().ymm_hi[2], src2_low);

    // m256 is read as two unaligned 16-byte chunks; both halves are observable.
    let address = DATA + 3;
    let memory_code = [0xc4, 0xe3, 0x5d, 0x46, 0x18, 0x31]; // dst=3, src1=4, m256=[rax]
    let mut source = Vec::new();
    source.extend_from_slice(&src2_low);
    source.extend_from_slice(&src2_high);
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b110);
    state.rflags = 0x8d5;
    state.gpr[Register::Rax as usize] = address;
    state.sse.as_mut().unwrap().xmm[4] = src1_low;
    state.sse.as_mut().unwrap().ymm_hi[4] = src1_high;
    let flags_before = state.rflags;
    let mxcsr_before = state.sse.as_ref().unwrap().mxcsr;
    let mut memory = LogicTraceMemory {
        code: memory_code.to_vec(),
        data_base: address,
        data: source.clone(),
        reads: Vec::new(),
        fail_at: None,
    };
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(memory.reads, vec![(address, 16), (address + 16, 16)]);
    assert_eq!(state.sse.as_ref().unwrap().xmm[3], src1_high);
    assert_eq!(state.sse.as_ref().unwrap().ymm_hi[3], src2_high);
    assert_eq!(state.rflags, flags_before);
    assert_eq!(state.sse.as_ref().unwrap().mxcsr, mxcsr_before);

    // A fault in the second m256 chunk must not commit any destination bytes or RIP.
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b110);
    state.rflags = 0x8d5;
    state.gpr[Register::Rax as usize] = address;
    state.sse.as_mut().unwrap().xmm[4] = src1_low;
    state.sse.as_mut().unwrap().ymm_hi[4] = src1_high;
    state.sse.as_mut().unwrap().xmm[3] = [0xa5; 16];
    state.sse.as_mut().unwrap().ymm_hi[3] = [0x5a; 16];
    let before = state.clone();
    let mut memory = LogicTraceMemory {
        code: memory_code.to_vec(),
        data_base: address,
        data: source,
        reads: Vec::new(),
        fail_at: Some(address + 20),
    };
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(
        outcome,
        StepOutcome::Fault(ref fault)
            if fault.vector == 14 && fault.linear_address == Some(address + 20)
    ));
    assert_eq!(memory.reads, vec![(address, 16), (address + 16, 16)]);
    assert_eq!(state, before);

    // VPERM2I128 has only pp=66/W=0/L=1. Malformed prefixes and missing XCR0
    // are #UD before either m256 chunk is read; vvvv itself is not reserved.
    for bad in [
        [0xc4, 0xe3, 0x59, 0x46, 0x18, 0x00], // L=0
        [0xc4, 0xe3, 0xdd, 0x46, 0x18, 0x00], // W=1
        [0xc4, 0xe3, 0x5c, 0x46, 0x18, 0x00], // pp=00
        [0xc4, 0xe3, 0x5e, 0x46, 0x18, 0x00], // pp=F3
        [0xc4, 0xe3, 0x5f, 0x46, 0x18, 0x00], // pp=F2
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b110);
        state.gpr[Register::Rax as usize] = address;
        let before = state.clone();
        let mut memory = LogicTraceMemory {
            code: bad.to_vec(),
            data_base: address,
            data: vec![0x44; 32],
            reads: Vec::new(),
            fail_at: None,
        };
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
        assert!(memory.reads.is_empty());
        assert_eq!(state, before);
    }
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b011); // no YMM state
    state.gpr[Register::Rax as usize] = address;
    let before = state.clone();
    let mut memory = LogicTraceMemory {
        code: memory_code.to_vec(),
        data_base: address,
        data: vec![0x44; 32],
        reads: Vec::new(),
        fail_at: None,
    };
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
    assert!(memory.reads.is_empty());
    assert_eq!(state, before);
}

#[test]
fn a7_2e_vpbroadcastd_m32_reads_exactly_and_rejects_bad_forms() {
    let scalar = 0x89ab_cdefu32;
    let bytes = scalar.to_le_bytes();
    // VEX.128 and VEX.256, both with unaligned m32 source [rax].
    for (code, width) in [
        (&[0xc4, 0xe2, 0x79, 0x58, 0x00][..], 128),
        (&[0xc4, 0xe2, 0x7d, 0x58, 0x00][..], 256),
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b110);
        state.gpr[Register::Rax as usize] = DATA + 1;
        state.rflags = 0x8d5;
        state.sse.as_mut().unwrap().xmm[0] = [0xa5; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0x5a; 16];
        let mut memory = MaskMoveTraceMemory::new(code, DATA + 1, 32, None);
        memory.data[..4].copy_from_slice(&bytes);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Advanced),
            "{width}: {outcome:?}"
        );
        assert_eq!(memory.reads, vec![(DATA + 1, 4)], "{width}");
        assert!(memory.writes.is_empty(), "{width}");
        let sse = state.sse.as_ref().unwrap();
        for lane in 0..4 {
            assert_eq!(
                &sse.xmm[0][lane * 4..lane * 4 + 4],
                &bytes,
                "{width}, lane {lane}"
            );
        }
        if width == 128 {
            assert_eq!(sse.ymm_hi[0], [0; 16]);
        } else {
            for lane in 0..4 {
                assert_eq!(
                    &sse.ymm_hi[0][lane * 4..lane * 4 + 4],
                    &bytes,
                    "{width}, upper lane {lane}"
                );
            }
        }
        assert_eq!(state.rflags, 0x8d5);
        assert_eq!(sse.mxcsr, 0x1f80);
    }

    // An exact m32 read that faults must preserve both vector halves and RIP.
    let code = [0xc4, 0xe2, 0x7d, 0x58, 0x00];
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b110);
    state.gpr[Register::Rax as usize] = DATA + 1;
    state.rflags = 0x8d5;
    state.sse.as_mut().unwrap().xmm[0] = [0xa5; 16];
    state.sse.as_mut().unwrap().ymm_hi[0] = [0x5a; 16];
    let before_xmm = state.sse.as_ref().unwrap().xmm;
    let before_ymm_hi = state.sse.as_ref().unwrap().ymm_hi;
    let before_mxcsr = state.sse.as_ref().unwrap().mxcsr;
    let mut memory = MaskMoveTraceMemory::new(&code, DATA + 1, 32, Some(DATA + 3));
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 14));
    assert_eq!(memory.reads, vec![(DATA + 1, 4)]);
    assert!(memory.writes.is_empty());
    assert_eq!(state.rip, CODE);
    assert_eq!(state.rflags, 0x8d5);
    assert_eq!(state.sse.as_ref().unwrap().xmm, before_xmm);
    assert_eq!(state.sse.as_ref().unwrap().ymm_hi, before_ymm_hi);
    assert_eq!(state.sse.as_ref().unwrap().mxcsr, before_mxcsr);

    // Invalid mandatory prefixes, W=1, and reserved-vvvv encodings are #UD
    // before a guest-data read. This also checks the exact no-touch boundary.
    for bad in [
        &[0xc4, 0xe2, 0x7c, 0x58, 0x00][..], // pp=00
        &[0xc4, 0xe2, 0x7e, 0x58, 0x00][..], // pp=F3
        &[0xc4, 0xe2, 0x7f, 0x58, 0x00][..], // pp=F2
        &[0xc4, 0xe2, 0xfd, 0x58, 0x00][..], // W=1
        &[0xc4, 0xe2, 0x75, 0x58, 0x00][..], // vvvv != 1111b
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b110);
        state.gpr[Register::Rax as usize] = DATA + 1;
        let mut memory = MaskMoveTraceMemory::new(bad, DATA + 1, 32, None);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6),
            "{bad:02x?}: {outcome:?}"
        );
        assert!(memory.reads.is_empty(), "{bad:02x?}");
        assert!(memory.writes.is_empty(), "{bad:02x?}");
        assert_eq!(state.rip, CODE);
    }

    // AVX state admission precedes the scalar-memory source read.
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b011);
    state.gpr[Register::Rax as usize] = DATA + 1;
    let mut memory = MaskMoveTraceMemory::new(&code, DATA + 1, 32, None);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
    assert!(memory.reads.is_empty());
    assert!(memory.writes.is_empty());
    assert_eq!(state.rip, CODE);
}

#[test]
fn avx2_integer_widen_multiply_and_variable_shift_execute() {
    // AVX2 VEX.256 forms: vpmovsxbd ymm0,xmm2; vpmovsxdq ymm3,xmm4;
    // vpmulld ymm5,ymm6,ymm7; vpmuldq ymm8,ymm9,ymm10; vpsllvd ymm11,ymm12,ymm13.
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b110);
    state.sse.as_mut().unwrap().xmm[2] = [
        0xfe, 0x7f, 0x80, 0x01, 0xff, 0x02, 0x03, 0x04, 0, 0, 0, 0, 0, 0, 0, 0,
    ];
    let code = [0xc4, 0xe2, 0x7d, 0x21, 0xc2];
    let decoded = long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
        .expect("VPMOVSXBD decodes");
    assert!(
        matches!(decoded.operation, Operation::VexAvx2 { .. }),
        "{:?}",
        decoded.operation
    );
    let outcome = execute::step(
        &mut state,
        &mut Ram::new(CODE, &code),
        AccessContext::default(),
    )
    .unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let sse = state.sse.as_ref().unwrap();
    assert_eq!(sse.xmm[0], i32x4(-2, 127, -128, 1));
    assert_eq!(sse.ymm_hi[0], i32x4(-1, 2, 3, 4));

    let code = [0xc4, 0xe2, 0x7d, 0x25, 0xdc];
    state.rip = CODE;
    state.sse.as_mut().unwrap().xmm[4] = i32x4(-1, 2, i32::MIN, 3);
    let outcome = execute::step(
        &mut state,
        &mut Ram::new(CODE, &code),
        AccessContext::default(),
    )
    .unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let sse = state.sse.as_ref().unwrap();
    assert_eq!(i64::from_le_bytes(sse.xmm[3][..8].try_into().unwrap()), -1);
    assert_eq!(i64::from_le_bytes(sse.xmm[3][8..].try_into().unwrap()), 2);
    assert_eq!(
        i64::from_le_bytes(sse.ymm_hi[3][..8].try_into().unwrap()),
        i32::MIN as i64
    );
    assert_eq!(
        i64::from_le_bytes(sse.ymm_hi[3][8..].try_into().unwrap()),
        3
    );

    let code = [0xc4, 0xe2, 0x4d, 0x40, 0xef];
    state.rip = CODE;
    state.sse.as_mut().unwrap().xmm[6] = i32x4(3, -4, 0x4000_0000, 7);
    state.sse.as_mut().unwrap().ymm_hi[6] = i32x4(8, 9, 10, 11);
    state.sse.as_mut().unwrap().xmm[7] = i32x4(5, 6, 2, -3);
    state.sse.as_mut().unwrap().ymm_hi[7] = i32x4(4, 5, -2, 8);
    let outcome = execute::step(
        &mut state,
        &mut Ram::new(CODE, &code),
        AccessContext::default(),
    )
    .unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(
        state.sse.as_ref().unwrap().xmm[5],
        i32x4(15, -24, i32::MIN, -21)
    );

    let code = [0xc4, 0x42, 0x35, 0x28, 0xc2];
    state.rip = CODE;
    state.sse.as_mut().unwrap().xmm[9] = i32x4(2, 3, -4, 5);
    state.sse.as_mut().unwrap().ymm_hi[9] = i32x4(6, 7, 8, 9);
    state.sse.as_mut().unwrap().xmm[10] = i32x4(10, 11, 12, 13);
    state.sse.as_mut().unwrap().ymm_hi[10] = i32x4(14, 15, 16, 17);
    let outcome = execute::step(
        &mut state,
        &mut Ram::new(CODE, &code),
        AccessContext::default(),
    )
    .unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let sse = state.sse.as_ref().unwrap();
    assert_eq!(i64::from_le_bytes(sse.xmm[8][..8].try_into().unwrap()), 20);
    assert_eq!(i64::from_le_bytes(sse.xmm[8][8..].try_into().unwrap()), -48);
    assert_eq!(
        i64::from_le_bytes(sse.ymm_hi[8][..8].try_into().unwrap()),
        84
    );
    assert_eq!(
        i64::from_le_bytes(sse.ymm_hi[8][8..].try_into().unwrap()),
        128
    );

    let code = [0xc4, 0x42, 0x1d, 0x47, 0xdd];
    state.rip = CODE;
    state.sse.as_mut().unwrap().xmm[12] = i32x4(1, 1, 1, 1);
    state.sse.as_mut().unwrap().ymm_hi[12] = i32x4(3, 4, 5, 6);
    state.sse.as_mut().unwrap().xmm[13] = i32x4(0, 1, 31, 32);
    state.sse.as_mut().unwrap().ymm_hi[13] = i32x4(2, 3, 33, 4);
    let outcome = execute::step(
        &mut state,
        &mut Ram::new(CODE, &code),
        AccessContext::default(),
    )
    .unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let sse = state.sse.as_ref().unwrap();
    assert_eq!(sse.xmm[11], i32x4(1, 2, i32::MIN, 0));
    assert_eq!(sse.ymm_hi[11], i32x4(12, 32, 0, 96));
}

#[test]
fn a7_2e_vpsllvd_reads_exact_count_width_and_faults_atomically() {
    let address = DATA + 3; // deliberately unaligned m128/m256 count source
    let data128 = [1u32, 3, 0x1234_5678, 0x8000_0001];
    let counts128 = [0u32, 1, 5, 31];
    let data256 = [
        1u32,
        3,
        0x1234_5678,
        0x8000_0001,
        0x7fff_ffff,
        0x8000_0000,
        u32::MAX,
        0x1020_3040,
    ];
    let counts256 = [0u32, 1, 5, 31, 32, 33, 3, 31];

    for (bits, p1, data, counts, expected, trace) in [
        (
            128u32,
            0x71u8,
            data128.to_vec(),
            counts128.to_vec(),
            vec![1u32, 6, 0x468a_cf00, 0x8000_0000],
            vec![(address, 16)],
        ),
        (
            256u32,
            0x75u8,
            data256.to_vec(),
            counts256.to_vec(),
            vec![1u32, 6, 0x468a_cf00, 0x8000_0000, 0, 0, 0xffff_fff8, 0],
            vec![(address, 16), (address + 16, 16)],
        ),
    ] {
        let code = [0xc4, 0xe2, p1, 0x47, 0x00]; // VPSLLVD xmm/ymm0,xmm/ymm1,[rax]
        let decoded =
            long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                .expect("VPSLLVD count-memory form decodes");
        assert!(matches!(
            decoded.operation,
            Operation::VexAvx2 {
                kind: long_decode::VexAvx2Kind::Psllvd,
                bits: decoded_bits,
                destination: 0,
                src1: 1,
                source: Sse3Source::Memory(_),
            } if decoded_bits == bits
        ));

        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b110);
        state.gpr[Register::Rax as usize] = address;
        state.sse.as_mut().unwrap().ymm_hi[0] = [0xaa; 16];
        state.sse.as_mut().unwrap().xmm[1][..16].copy_from_slice(&dword_bytes(&data[..4]));
        if bits == 256 {
            state.sse.as_mut().unwrap().ymm_hi[1].copy_from_slice(&dword_bytes(&data[4..]));
        }
        state.rflags = 0x8d7;
        let flags_before = state.rflags;
        let mxcsr_before = state.sse.as_ref().unwrap().mxcsr;
        let mut count_bytes = Vec::new();
        for count in counts {
            count_bytes.extend_from_slice(&count.to_le_bytes());
        }
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: address,
            data: count_bytes,
            reads: Vec::new(),
            fail_at: None,
        };
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(memory.reads, trace);
        let mut expected_bytes = Vec::new();
        for lane in expected {
            expected_bytes.extend_from_slice(&lane.to_le_bytes());
        }
        let sse = state.sse.as_ref().unwrap();
        let mut actual = Vec::new();
        actual.extend_from_slice(&sse.xmm[0]);
        if bits == 256 {
            actual.extend_from_slice(&sse.ymm_hi[0]);
        } else {
            assert_eq!(sse.ymm_hi[0], [0; 16]);
        }
        assert_eq!(actual, expected_bytes);
        assert_eq!(state.rflags, flags_before);
        assert_eq!(sse.mxcsr, mxcsr_before);
    }

    // A YMM count-vector fault in its second 128-bit half leaves the entire
    // destination and RIP untouched; the trace exposes both attempted chunks.
    let code = [0xc4, 0xe2, 0x75, 0x47, 0x00];
    let counts = dword_bytes(&counts256);
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b110);
    state.gpr[Register::Rax as usize] = address;
    state.sse.as_mut().unwrap().xmm[1].copy_from_slice(&dword_bytes(&data256[..4]));
    state.sse.as_mut().unwrap().ymm_hi[1].copy_from_slice(&dword_bytes(&data256[4..]));
    state.sse.as_mut().unwrap().xmm[0] = [0x55; 16];
    state.sse.as_mut().unwrap().ymm_hi[0] = [0xaa; 16];
    let before = state.clone();
    let fault_address = address + 24;
    let mut memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: address,
        data: counts,
        reads: Vec::new(),
        fail_at: Some(fault_address),
    };
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(
        outcome,
        StepOutcome::Fault(ref fault)
            if fault.vector == 14 && fault.linear_address == Some(fault_address)
    ));
    assert_eq!(memory.reads, vec![(address, 16), (address + 16, 16)]);
    assert_eq!(state, before);

    // VEX.vvvv is a live data source: destination/source aliasing and extended
    // YMM indices are exercised with the count vector still in memory.
    for (code, destination, data_register) in [
        (&[0xc4, 0xe2, 0x6d, 0x47, 0x10][..], 2usize, 2usize),
        (&[0xc4, 0x62, 0x35, 0x47, 0x00][..], 8usize, 9usize),
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b110);
        state.gpr[Register::Rax as usize] = address;
        state.sse.as_mut().unwrap().xmm[data_register].copy_from_slice(&dword_bytes(&data256[..4]));
        state.sse.as_mut().unwrap().ymm_hi[data_register]
            .copy_from_slice(&dword_bytes(&data256[4..]));
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: address,
            data: dword_bytes(&counts256),
            reads: Vec::new(),
            fail_at: None,
        };
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(memory.reads, vec![(address, 16), (address + 16, 16)]);
        let sse = state.sse.as_ref().unwrap();
        let mut actual = Vec::new();
        actual.extend_from_slice(&sse.xmm[destination]);
        actual.extend_from_slice(&sse.ymm_hi[destination]);
        let expected = [1u32, 6, 0x468a_cf00, 0x8000_0000, 0, 0, 0xffff_fff8, 0];
        assert_eq!(actual, dword_bytes(&expected));
    }

    // W=1 is a valid VPSLLVQ sibling but outside this interpreter route; its
    // refusal must happen before the count vector is read. Wrong pp is #UD.
    for (code, expected_ud) in [
        ([0xc4, 0xe2, 0xf5, 0x47, 0x00], false),
        ([0xc4, 0xe2, 0x74, 0x47, 0x00], true),
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b110);
        state.gpr[Register::Rax as usize] = address;
        let before = state.clone();
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: address,
            data: vec![0; 32],
            reads: Vec::new(),
            fail_at: None,
        };
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        if expected_ud {
            assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
        } else {
            assert!(matches!(outcome, StepOutcome::Unsupported { .. }));
        }
        assert!(memory.reads.is_empty());
        assert_eq!(state, before);
    }

    // Missing XCR0.YMM raises #UD before the count-memory access.
    let code = [0xc4, 0xe2, 0x75, 0x47, 0x00];
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b010);
    state.gpr[Register::Rax as usize] = address;
    let before = state.clone();
    let mut memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: address,
        data: vec![0; 32],
        reads: Vec::new(),
        fail_at: None,
    };
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
    assert!(memory.reads.is_empty());
    assert_eq!(state, before);
}

#[test]
fn a7_2e_vpsravd_shifts_signed_dwords_and_reads_exact_count_width() {
    // VPSRAVD is an AVX2-only form at both widths: VEX.128/256.66.0F38.W0 46 /r.
    // ModRM.reg is the destination, vvvv is data, and r/m supplies counts.
    let code128 = [0xc4, 0xe2, 0x71, 0x46, 0xc2]; // vpsravd xmm0,xmm1,xmm2
    let code256 = [0xc4, 0xe2, 0x75, 0x46, 0xc2]; // vpsravd ymm0,ymm1,ymm2
    let code128_mem = [0xc4, 0xe2, 0x71, 0x46, 0x00]; // vpsravd xmm0,xmm1,[rax]
    let code256_mem = [0xc4, 0xe2, 0x75, 0x46, 0x00]; // vpsravd ymm0,ymm1,[rax]
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b110);
    state.rflags = 0x8d7;
    state.sse.as_mut().unwrap().xmm[1] = i32x4(i32::MIN, -9, i32::MAX, -1);
    state.sse.as_mut().unwrap().xmm[2] = i32x4(0, 1, 31, 32);
    state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
    let flags_before = state.rflags;
    let mut memory = Ram::new(CODE, &code128);
    let decoded = long_decode::decode(&mut memory, CODE, AccessContext::default())
        .expect("VPSRAVD XMM form decodes");
    assert!(matches!(
        decoded.operation,
        Operation::VexAvx2 {
            kind: long_decode::VexAvx2Kind::Psravd,
            bits: 128,
            destination: 0,
            src1: 1,
            source: Sse3Source::Register(2),
        }
    ));
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(
        state.sse.as_ref().unwrap().xmm[0],
        i32x4(i32::MIN, -5, 0, -1)
    );
    assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
    assert_eq!(state.rflags, flags_before);

    // Distinct YMM lanes and per-lane counts cover sign-fill, count 31 and
    // counts >=32 (including a high-bit count), rather than just low-half shifts.
    state.rip = CODE;
    state.sse.as_mut().unwrap().xmm[1] = i32x4(i32::MIN, -9, i32::MAX, -1);
    state.sse.as_mut().unwrap().ymm_hi[1] = i32x4(i32::MIN + 1, 0x4000_0000, -33, 17);
    state.sse.as_mut().unwrap().xmm[2] = i32x4(0, 1, 31, 32);
    state.sse.as_mut().unwrap().ymm_hi[2] = i32x4(u32::MAX as i32, 33, 1, 30);
    state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
    let mut memory = Ram::new(CODE, &code256);
    let decoded = long_decode::decode(&mut memory, CODE, AccessContext::default())
        .expect("VPSRAVD YMM form decodes");
    assert!(matches!(
        decoded.operation,
        Operation::VexAvx2 {
            kind: long_decode::VexAvx2Kind::Psravd,
            bits: 256,
            destination: 0,
            src1: 1,
            source: Sse3Source::Register(2),
        }
    ));
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    let sse = state.sse.as_ref().unwrap();
    assert_eq!(sse.xmm[0], i32x4(i32::MIN, -5, 0, -1));
    assert_eq!(sse.ymm_hi[0], i32x4(-1, 0, -17, 0));
    assert_eq!(state.rflags, flags_before);

    // A destination alias of the vvvv source must use the original data lanes.
    let alias = [0xc4, 0xe2, 0x71, 0x46, 0xca]; // vpsravd xmm1,xmm1,xmm2
    state.rip = CODE;
    state.sse.as_mut().unwrap().xmm[1] = i32x4(-16, 8, -1, i32::MIN);
    state.sse.as_mut().unwrap().xmm[2] = i32x4(2, 1, 32, 31);
    let mut memory = Ram::new(CODE, &alias);
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(state.sse.as_ref().unwrap().xmm[1], i32x4(-4, 4, -1, -1));

    // The r/m count register may also be the destination; counts are captured
    // before the vector result overwrites it.
    let alias_counts = [0xc4, 0xe2, 0x71, 0x46, 0xd2]; // vpsravd xmm2,xmm1,xmm2
    state.rip = CODE;
    state.sse.as_mut().unwrap().xmm[1] = i32x4(-64, 64, i32::MIN, 9);
    state.sse.as_mut().unwrap().xmm[2] = i32x4(2, 1, 31, 33);
    let mut memory = Ram::new(CODE, &alias_counts);
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(state.sse.as_ref().unwrap().xmm[2], i32x4(-16, 32, -1, 0));

    // Memory r/m is an unaligned, full-width count vector (m128 at L=0,
    // m256 at L=1); faults leave the destination and RIP untouched.
    for (code, bits, expected_width) in [
        (&code128_mem[..], 128, 16usize),
        (&code256_mem[..], 256, 32usize),
    ] {
        let mut memory_state = state_with(CR4_OSXSAVE);
        memory_state.xcr0 = Some(0b110);
        memory_state.rip = CODE;
        memory_state.gpr[Register::Rax as usize] = DATA + 3;
        memory_state.sse.as_mut().unwrap().xmm[1] = i32x4(-7, 12, i32::MIN, i32::MAX);
        memory_state.sse.as_mut().unwrap().ymm_hi[1] = i32x4(-33, 17, -1, 1);
        memory_state.sse.as_mut().unwrap().xmm[0] = [0x55; 16];
        memory_state.sse.as_mut().unwrap().ymm_hi[0] = [0xaa; 16];
        let before = memory_state.clone();
        let expected_reads = if bits == 128 {
            vec![(DATA + 3, 16)]
        } else {
            vec![(DATA + 3, 16), (DATA + 19, 16)]
        };
        let mut traced = FpReadTraceMemory::new(code, None);
        let outcome =
            execute::step(&mut memory_state, &mut traced, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Advanced),
            "{bits}: {outcome:?}"
        );
        assert_eq!(traced.reads, expected_reads);
        assert_eq!(
            memory_state.sse.as_ref().unwrap().xmm[0],
            i32x4(-7, 12, i32::MIN, i32::MAX)
        );
        assert_eq!(
            memory_state.sse.as_ref().unwrap().ymm_hi[0],
            if bits == 128 {
                [0; 16]
            } else {
                i32x4(-33, 17, -1, 1)
            }
        );

        let mut fault_state = before.clone();
        let mut fault_memory =
            FpReadTraceMemory::new(code, Some(DATA + 3 + expected_width as u64 - 1));
        let outcome = execute::step(
            &mut fault_state,
            &mut fault_memory,
            AccessContext::default(),
        )
        .unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 14));
        assert_eq!(fault_memory.reads, expected_reads);
        assert_eq!(fault_state, before);
    }

    // W=1 and a non-66 mandatory prefix are architectural #UD, checked before
    // a memory count source can be read. VEX.vvvv is a real data source.
    for malformed in [
        &[0xc4, 0xe2, 0xf1, 0x46, 0x00][..], // W=1
        &[0xc4, 0xe2, 0x70, 0x46, 0x00][..], // pp=none
    ] {
        assert!(matches!(
            long_decode::decode(
                &mut Ram::new(CODE, malformed),
                CODE,
                AccessContext::default()
            ),
            Err(long_decode::DecodeError::Invalid { .. })
        ));
        let mut invalid_state = state_with(CR4_OSXSAVE);
        invalid_state.xcr0 = Some(0b110);
        invalid_state.gpr[Register::Rax as usize] = DATA;
        let before = invalid_state.clone();
        let mut trace = VexAdmissionMemory::new(malformed);
        let outcome =
            execute::step(&mut invalid_state, &mut trace, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
        assert_eq!(invalid_state, before);
        assert!(trace.reads.is_empty());
    }

    // Missing XMM/YMM state also faults before touching the memory count vector.
    for memory_code in [&code128_mem[..], &code256_mem[..]] {
        let mut gated = state_with(CR4_OSXSAVE);
        gated.xcr0 = Some(0b001);
        gated.gpr[Register::Rax as usize] = DATA;
        let before = gated.clone();
        let mut trace = VexAdmissionMemory::new(memory_code);
        let outcome = execute::step(&mut gated, &mut trace, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
        assert_eq!(gated, before);
        assert!(trace.reads.is_empty());
    }
}

#[test]
fn avx2_memory_widen_reads_exact_source_before_commit_and_rejects_reserved_encodings() {
    // vpmovsxbd ymm0, m64 [rax]: YMM elements sign-extend the eight input bytes.
    let address = DATA + 3; // deliberately unaligned
    let code = [0xc4, 0xe2, 0x7d, 0x21, 0x00];
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b110);
    state.gpr[Register::Rax as usize] = address;
    state.sse.as_mut().unwrap().xmm[0] = [0x55; 16];
    state.sse.as_mut().unwrap().ymm_hi[0] = [0xaa; 16];
    let mut mem = LogicTraceMemory {
        code: code.to_vec(),
        data_base: address,
        data: vec![0x80, 0x7f, 0xff, 0x01, 0x02, 0xfd, 0x03, 0x04],
        reads: Vec::new(),
        fail_at: None,
    };
    let decoded = long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
        .expect("VPMOVSXBD m64 decodes");
    assert!(matches!(
        decoded.operation,
        Operation::VexAvx2 {
            kind: long_decode::VexAvx2Kind::Pmovsxbd,
            bits: 256,
            source: Sse3Source::Memory(operand),
            ..
        } if operand.size == OperandSize::Qword
    ));
    let outcome = execute::step(&mut state, &mut mem, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(mem.reads, vec![(address, 8)]);
    let sse = state.sse.as_ref().unwrap();
    assert_eq!(sse.xmm[0], i32x4(-128, 127, -1, 1));
    assert_eq!(sse.ymm_hi[0], i32x4(2, -3, 3, 4));

    // VEX.128 reads only m32 and zeroes the upper destination half.
    let code128 = [0xc4, 0xe2, 0x79, 0x21, 0x00];
    let mut state128 = state_with(CR4_OSXSAVE);
    state128.xcr0 = Some(0b110);
    state128.gpr[Register::Rax as usize] = address;
    state128.sse.as_mut().unwrap().ymm_hi[0] = [0xaa; 16];
    let decoded = long_decode::decode(
        &mut Ram::new(CODE, &code128),
        CODE,
        AccessContext::default(),
    )
    .expect("VPMOVSXBD XMM m32 decodes");
    assert!(matches!(
        decoded.operation,
        Operation::VexAvx2 {
            bits: 128,
            source: Sse3Source::Memory(operand),
            ..
        } if operand.size == OperandSize::Dword
    ));
    let mut mem128 = LogicTraceMemory {
        code: code128.to_vec(),
        data_base: address,
        data: vec![0xff, 0x80, 0x7f, 0x01],
        reads: Vec::new(),
        fail_at: None,
    };
    let outcome = execute::step(&mut state128, &mut mem128, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(mem128.reads, vec![(address, 4)]);
    assert_eq!(
        state128.sse.as_ref().unwrap().xmm[0],
        i32x4(-1, -128, 127, 1)
    );
    assert_eq!(state128.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);

    // A fault in the second half of m64 leaves both destination halves and RIP
    // unchanged, and the trace confirms one exact eight-byte source read.
    let fault_address = address + 4;
    let mut fault_state = state_with(CR4_OSXSAVE);
    fault_state.xcr0 = Some(0b110);
    fault_state.gpr[Register::Rax as usize] = address;
    fault_state.sse.as_mut().unwrap().xmm[0] = [0x66; 16];
    fault_state.sse.as_mut().unwrap().ymm_hi[0] = [0x77; 16];
    let before = fault_state.clone();
    let mut fault_memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: address,
        data: vec![0x80, 0x7f, 0xff, 0x01, 0x02, 0xfd, 0x03, 0x04],
        reads: Vec::new(),
        fail_at: Some(fault_address),
    };
    let outcome = execute::step(
        &mut fault_state,
        &mut fault_memory,
        AccessContext::default(),
    )
    .unwrap();
    assert!(matches!(
        outcome,
        StepOutcome::Fault(ref fault)
            if fault.vector == 14 && fault.linear_address == Some(fault_address)
    ));
    assert_eq!(fault_memory.reads, vec![(address, 8)]);
    assert_eq!(fault_state, before);

    // Register-source forms exercise dst=src and extended VEX.R/B indices.
    for (register_code, destination, source_register) in [
        (&[0xc4, 0xe2, 0x7d, 0x21, 0xd2][..], 2usize, 2usize),
        (&[0xc4, 0x42, 0x7d, 0x21, 0xc2][..], 8usize, 10usize),
    ] {
        let mut register_state = state_with(CR4_OSXSAVE);
        register_state.xcr0 = Some(0b110);
        let source = [0x80, 0x7f, 0xff, 0x01, 0x02, 0xfd, 0x03, 0x04];
        register_state.sse.as_mut().unwrap().xmm[source_register][..8].copy_from_slice(&source);
        if destination != source_register {
            register_state.sse.as_mut().unwrap().xmm[destination] = [0x55; 16];
        }
        register_state.sse.as_mut().unwrap().ymm_hi[destination] = [0xaa; 16];
        let mut register_memory = Ram::new(CODE, register_code);
        assert!(matches!(
            execute::step(
                &mut register_state,
                &mut register_memory,
                AccessContext::default()
            )
            .unwrap(),
            StepOutcome::Advanced
        ));
        let sse = register_state.sse.as_ref().unwrap();
        assert_eq!(sse.xmm[destination], i32x4(-128, 127, -1, 1));
        assert_eq!(sse.ymm_hi[destination], i32x4(2, -3, 3, 4));
    }

    // Reserved vvvv and missing XCR0 both raise #UD before touching the m64.
    for (bad_code, xcr0) in [
        ([0xc4, 0xe2, 0x75, 0x21, 0x00], 0b110),
        ([0xc4, 0xe2, 0x7d, 0x21, 0x00], 0b010),
    ] {
        let mut gated_state = state_with(CR4_OSXSAVE);
        gated_state.xcr0 = Some(xcr0);
        gated_state.gpr[Register::Rax as usize] = address;
        let before = gated_state.clone();
        let mut gated_memory = LogicTraceMemory {
            code: bad_code.to_vec(),
            data_base: address,
            data: vec![0; 8],
            reads: Vec::new(),
            fail_at: None,
        };
        let outcome = execute::step(
            &mut gated_state,
            &mut gated_memory,
            AccessContext::default(),
        )
        .unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
        assert!(gated_memory.reads.is_empty());
        assert_eq!(gated_state, before);
    }

    for (bytes, kind) in [
        (
            &[0xc4, 0xe2, 0xfd, 0x21, 0xc2][..],
            long_decode::VexAvx2Kind::Pmovsxbd,
        ),
        (
            &[0xc4, 0xe2, 0xfd, 0x25, 0xc2][..],
            long_decode::VexAvx2Kind::Pmovsxdq,
        ),
        (
            &[0xc4, 0xe2, 0xf5, 0x28, 0xc2][..],
            long_decode::VexAvx2Kind::Pmuldq,
        ),
        (
            &[0xc4, 0xe2, 0xf5, 0x40, 0xc2][..],
            long_decode::VexAvx2Kind::Pmulld,
        ),
    ] {
        let decoded =
            long_decode::decode(&mut Ram::new(CODE, bytes), CODE, AccessContext::default())
                .expect("WIG AVX2 form accepts W=1");
        assert!(
            matches!(decoded.operation, Operation::VexAvx2 { kind: decoded_kind, .. } if decoded_kind == kind),
            "{bytes:02x?}: {:?}",
            decoded.operation
        );
    }

    for bad in [
        &[0xc4, 0xe2, 0x75, 0x21, 0xc2][..], // unary source with VEX.vvvv != 1111b.
        &[0xc4, 0xe2, 0xf5, 0x47, 0xc2][..], // W=1 selects VPSLLVQ, outside this slice.
        &[0xc4, 0xe3, 0x71, 0x46, 0xca, 0x00][..], // VPERM2I128 L=0.
        &[0xc4, 0xe3, 0xf5, 0x38, 0xc2, 0x00][..], // VINSERTI128 W=1.
    ] {
        assert!(
            matches!(
                long_decode::decode(&mut Ram::new(CODE, bad), CODE, AccessContext::default()),
                Err(long_decode::DecodeError::Unsupported { .. })
                    | Err(long_decode::DecodeError::Invalid { .. })
            ),
            "{bad:02x?}"
        );
    }
}

#[test]
fn a7_2e_vpmovsxdq_ymm_m128_reads_exactly_and_faults_before_commit() {
    // VPMOVSXDQ ymm0, m128 [rax]: four signed dwords become four qwords.
    // W is ignored, and the architectural source width stays exactly 16 bytes.
    let address = DATA + 3; // deliberately unaligned
    let dwords = [i32::MIN, -1, i32::MAX, 0x0102_0304];
    let mut source = Vec::new();
    let mut expected = [0u8; 32];
    for (lane, value) in dwords.into_iter().enumerate() {
        source.extend_from_slice(&value.to_le_bytes());
        expected[lane * 8..lane * 8 + 8].copy_from_slice(&(i64::from(value)).to_le_bytes());
    }

    for p1 in [0x7d, 0xfd] {
        let code = [0xc4, 0xe2, p1, 0x25, 0x00];
        let decoded =
            long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                .expect("VPMOVSXDQ YMM,m128 decodes for both W values");
        assert!(matches!(
            decoded.operation,
            Operation::VexAvx2 {
                kind: long_decode::VexAvx2Kind::Pmovsxdq,
                bits: 256,
                destination: 0,
                source: Sse3Source::Memory(_),
                ..
            }
        ));

        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b110);
        state.gpr[Register::Rax as usize] = address;
        state.rflags = 0x8d7;
        state.sse.as_mut().unwrap().xmm[0] = [0x55; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0xaa; 16];
        let flags_before = state.rflags;
        let mxcsr_before = state.sse.as_ref().unwrap().mxcsr;
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: address,
            data: source.clone(),
            reads: Vec::new(),
            fail_at: None,
        };
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(memory.reads, vec![(address, 16)]);
        let sse = state.sse.as_ref().unwrap();
        let mut actual = [0u8; 32];
        actual[..16].copy_from_slice(&sse.xmm[0]);
        actual[16..].copy_from_slice(&sse.ymm_hi[0]);
        assert_eq!(actual, expected);
        assert_eq!(state.rflags, flags_before);
        assert_eq!(sse.mxcsr, mxcsr_before);
    }

    // The register source is XMM-width even though the destination is YMM.
    // Destination/source aliases and VEX.R/B extensions use the captured source.
    for (code, destination, source_register) in [
        (&[0xc4, 0xe2, 0x7d, 0x25, 0xd2][..], 2usize, 2usize),
        (&[0xc4, 0x42, 0x7d, 0x25, 0xc2][..], 8usize, 10usize),
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b110);
        let sse = state.sse.as_mut().unwrap();
        sse.xmm[source_register].copy_from_slice(&source);
        if destination != source_register {
            sse.xmm[destination] = [0x55; 16];
            sse.ymm_hi[destination] = [0xaa; 16];
        } else {
            sse.ymm_hi[destination] = [0xaa; 16];
        }
        let mut memory = Ram::new(CODE, code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        let sse = state.sse.as_ref().unwrap();
        let mut actual = [0u8; 32];
        actual[..16].copy_from_slice(&sse.xmm[destination]);
        actual[16..].copy_from_slice(&sse.ymm_hi[destination]);
        assert_eq!(actual, expected);
    }

    // A fault in the second half of the architectural m128 read preserves the
    // entire destination and RIP; the interpreter issues one 16-byte read.
    let fault_address = address + 8;
    let code = [0xc4, 0xe2, 0xfd, 0x25, 0x00];
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b110);
    state.gpr[Register::Rax as usize] = address;
    state.sse.as_mut().unwrap().xmm[0] = [0x66; 16];
    state.sse.as_mut().unwrap().ymm_hi[0] = [0x77; 16];
    let before = state.clone();
    let mut memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: address,
        data: source,
        reads: Vec::new(),
        fail_at: Some(fault_address),
    };
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(
        outcome,
        StepOutcome::Fault(ref fault)
            if fault.vector == 14 && fault.linear_address == Some(fault_address)
    ));
    assert_eq!(memory.reads, vec![(address, 16)]);
    assert_eq!(state, before);

    // The reserved-vvvv #UD and missing-XCR0 #UD both precede the m128 read.
    for (bad_code, xcr0) in [
        ([0xc4, 0xe2, 0x75, 0x25, 0x00], 0b110),
        ([0xc4, 0xe2, 0xfd, 0x25, 0x00], 0b010),
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(xcr0);
        state.gpr[Register::Rax as usize] = address;
        let before = state.clone();
        let mut memory = LogicTraceMemory {
            code: bad_code.to_vec(),
            data_base: address,
            data: vec![0; 16],
            reads: Vec::new(),
            fail_at: None,
        };
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
        assert!(memory.reads.is_empty());
        assert_eq!(state, before);
    }
}

#[test]
fn vex256_vpdpbusds_saturates_dword_accumulators_and_obeys_xcr0() {
    // {vex} vpdpbusds ymm0, ymm1, ymm2: signed saturation applies to the
    // accumulator plus each four-byte dot product, independently per dword lane.
    let code = [0xc4, 0xe2, 0x75, 0x51, 0xc2];
    let decoded = long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
        .expect("VPDPBUSDS decodes");
    assert!(matches!(
        decoded.operation,
        Operation::Vpdpbusds {
            bits: 256,
            destination: 0,
            src1: 1,
            source: Sse3Source::Register(2),
        }
    ));

    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b110);
    {
        let sse = state.sse.as_mut().unwrap();
        sse.xmm[0] = i32x4(i32::MAX - 100, i32::MIN + 100, 7, -7);
        sse.ymm_hi[0] = i32x4(i32::MIN + 100, i32::MAX - 100, 9, -9);
        sse.xmm[1] = [0xff; 16];
        sse.ymm_hi[1] = [0xff; 16];
        sse.xmm[2] = [
            0x7f, 0x7f, 0x7f, 0x7f, 0x80, 0x80, 0x80, 0x80, 1, 1, 1, 1, 0xff, 0xff, 0xff, 0xff,
        ];
        sse.ymm_hi[2] = [
            0x80, 0x80, 0x80, 0x80, 0x7f, 0x7f, 0x7f, 0x7f, 1, 1, 1, 1, 0xff, 0xff, 0xff, 0xff,
        ];
    }
    let outcome = execute::step(
        &mut state,
        &mut Ram::new(CODE, &code),
        AccessContext::default(),
    )
    .unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let sse = state.sse.as_ref().unwrap();
    assert_eq!(sse.xmm[0], i32x4(i32::MAX, i32::MIN, 1_027, -1_027));
    assert_eq!(sse.ymm_hi[0], i32x4(i32::MIN, i32::MAX, 1_029, -1_029));

    // VEX memory source is read fully before either destination lane commits.
    let memory_code = [0xc4, 0xe2, 0x75, 0x51, 0x02];
    let mut memory_state = state_with(CR4_OSXSAVE);
    memory_state.xcr0 = Some(0b110);
    memory_state.gpr[Register::Rdx as usize] = 0x21ff0;
    memory_state.sse.as_mut().unwrap().xmm[0] = [0x51; 16];
    memory_state.sse.as_mut().unwrap().ymm_hi[0] = [0xa2; 16];
    let before = memory_state.clone();
    let _ = execute::step(
        &mut memory_state,
        &mut Ram::new(CODE, &memory_code),
        AccessContext::default(),
    );
    assert_eq!(memory_state, before);

    // Missing XCR0.YMM raises #UD before state or RIP changes.
    state.rip = CODE;
    state.xcr0 = Some(0b010);
    let before = state.clone();
    let outcome = execute::step(
        &mut state,
        &mut Ram::new(CODE, &code),
        AccessContext::default(),
    )
    .unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
    assert_eq!(state, before);

    // AVX-VNNI's VEX form is W=0. W=1 is an invalid encoding.
    let invalid = [0xc4, 0xe2, 0xf5, 0x51, 0xc2];
    assert!(matches!(
        long_decode::decode(
            &mut Ram::new(CODE, &invalid),
            CODE,
            AccessContext::default()
        ),
        Err(long_decode::DecodeError::Invalid { .. })
    ));
}

#[test]
fn vex256_vnni_addr32_sib_boundary_reads_full_width_before_commit() {
    // 67 C4 ... VPDPBUSD/S ymm0, ymm1, [edx+ecx+0x10], with EDX=0xffffffe0.
    // The effective address is 0xfffffff0, and the 32-byte read crosses 4 GiB
    // contiguously; the high lane must not recompute a wrapped 32-bit EA.
    for opcode in [0x50, 0x51] {
        let code = [0x67, 0xc4, 0xe2, 0x75, opcode, 0x44, 0x0a, 0x10];
        let decoded = long_decode::decode(
            &mut AddressTraceMemory {
                code: code.to_vec(),
                reads: Vec::new(),
                fail_read: false,
            },
            CODE,
            AccessContext::default(),
        )
        .expect("address-size override before VEX decodes");
        assert!(matches!(
            decoded.operation,
            Operation::Vpdpbusd {
                bits: 256,
                source: Sse3Source::Memory(operand),
                ..
            } | Operation::Vpdpbusds {
                bits: 256,
                source: Sse3Source::Memory(operand),
                ..
            } if operand.address_size == OperandSize::Dword
        ));
        assert!(decoded.prefixes.address_override);
        assert_eq!(decoded.address_size, OperandSize::Dword);
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b110);
        state.gpr[Register::Rdx as usize] = 0xffff_ffe0;
        state.gpr[Register::Rcx as usize] = 0;
        state.sse.as_mut().unwrap().xmm[1] = [1; 16];
        state.sse.as_mut().unwrap().ymm_hi[1] = [1; 16];
        state.sse.as_mut().unwrap().xmm[0] = [0x31; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0x42; 16];
        let before = state.clone();
        let mut memory = AddressTraceMemory {
            code: code.to_vec(),
            reads: Vec::new(),
            fail_read: true,
        };
        let _ = execute::step(&mut state, &mut memory, AccessContext::default());
        assert_eq!(
            memory.reads,
            [(0xffff_fff0, 16), (0x1_0000_0000, 16)],
            "opcode {opcode:02x}"
        );
        assert_eq!(state, before, "a full-width source fault cannot commit");

        let mut state = before;
        let mut memory = AddressTraceMemory {
            code: code.to_vec(),
            reads: Vec::new(),
            fail_read: false,
        };
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Advanced),
            "{opcode:02x}: {outcome:?}"
        );
        assert_eq!(
            memory.reads,
            [(0xffff_fff0, 16), (0x1_0000_0000, 16)],
            "opcode {opcode:02x}"
        );
    }
    for forbidden in [
        &[0x66, 0xc4, 0xe2, 0x75, 0x50, 0xc2][..],
        &[0x67, 0x66, 0xc4, 0xe2, 0x75, 0x50, 0xc2][..],
    ] {
        assert!(
            matches!(
                long_decode::decode(
                    &mut Ram::new(CODE, forbidden),
                    CODE,
                    AccessContext::default()
                ),
                Err(long_decode::DecodeError::Unsupported { .. })
                    | Err(long_decode::DecodeError::Invalid { .. })
            ),
            "{forbidden:02x?}"
        );
    }
    // A leading 67 is not yet admitted for the older VEX logic reader: its split
    // displacement+16 path would wrap the high half back to address zero.
    let old_split_reader = [0x67, 0xc5, 0xf4, 0x57, 0x02]; // vxorps ymm0, ymm1, [edx]
    assert!(matches!(
        long_decode::decode(
            &mut Ram::new(CODE, &old_split_reader),
            CODE,
            AccessContext::default()
        ),
        Err(long_decode::DecodeError::Unsupported { .. })
    ));
}

#[test]
fn vex_vpdpbusds_128_256_memory_forms_saturate_atomically() {
    const DATA: u64 = 0x4803; // deliberately unaligned m128/m256 source

    fn put_dwords(s: &mut LongModeState, reg: usize, values: &[i32]) {
        let sse = s.sse.as_mut().unwrap();
        for (i, value) in values.iter().enumerate() {
            let lane = if i < 4 {
                &mut sse.xmm[reg]
            } else {
                &mut sse.ymm_hi[reg]
            };
            let i = i % 4;
            lane[i * 4..i * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
    }
    fn get_dwords(s: &LongModeState, reg: usize, bits: usize) -> Vec<i32> {
        (0..bits / 32)
            .map(|i| {
                let sse = s.sse.as_ref().unwrap();
                let lane = if i < 4 {
                    &sse.xmm[reg]
                } else {
                    &sse.ymm_hi[reg]
                };
                i32::from_le_bytes(lane[(i % 4) * 4..(i % 4) * 4 + 4].try_into().unwrap())
            })
            .collect()
    }
    fn expected(acc: &[i32], unsigned: &[u8], signed: &[u8]) -> Vec<i32> {
        acc.iter()
            .enumerate()
            .map(|(lane, acc)| {
                let start = lane * 4;
                let dot: i64 = (0..4)
                    .map(|i| i64::from(unsigned[start + i]) * i64::from(signed[start + i] as i8))
                    .sum();
                (i64::from(*acc) + dot).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
            })
            .collect()
    }

    let unsigned = [
        0xff, 0xff, 0xff, 0xff, // positive dot: saturates MAX - 20 upward
        0xff, 0xff, 0xff, 0xff, // negative dot: saturates MIN + 20 downward
        2, 3, 4, 5, 6, 7, 8, 9, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 10, 20, 30, 40, 20,
        30, 40, 50,
    ];
    let signed = [
        0x7f, 0x7f, 0x7f, 0x7f, 0x80, 0x80, 0x80, 0x80, 0xff, 1, 0xfe, 2, 0x7f, 0x7f, 0x7f, 0x7f,
        0x80, 0x80, 0x80, 0x80, 0x7f, 0x7f, 0x7f, 0x7f, 1, 2, 3, 4, 0xff, 0xff, 0xff, 0xff,
    ];
    let accumulators = [
        i32::MAX - 20,
        i32::MIN + 20,
        13,
        -29,
        i32::MAX,
        i32::MIN,
        4,
        -5,
    ];
    let data = signed.to_vec();
    let expected128 = expected(&accumulators[..4], &unsigned[..16], &data[..16]);
    let expected256 = expected(&accumulators, &unsigned, &data);

    for (bits, prefix, expected_result, expected_reads) in [
        (128, 0x71, expected128.clone(), vec![(DATA, 16)]),
        (
            256,
            0x75,
            expected256.clone(),
            vec![(DATA, 16), (DATA + 16, 16)],
        ),
    ] {
        // VPDPBUSDS xmm0/ymm0, xmm1/ymm1, [rax]. SRC1 is unsigned bytes;
        // the memory operand is signed bytes and is consumed at full vector width.
        let code = [0xc4, 0xe2, prefix, 0x51, 0x00];
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b110);
        state.rip = CODE;
        state.gpr[Register::Rax as usize] = DATA;
        state.sse.as_mut().unwrap().xmm[1].copy_from_slice(&unsigned[..16]);
        state.sse.as_mut().unwrap().ymm_hi[1].copy_from_slice(&unsigned[16..]);
        put_dwords(&mut state, 0, &accumulators);
        let flags_before = state.rflags;
        let mxcsr_before = state.sse.as_ref().unwrap().mxcsr;
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: DATA,
            data: data.clone(),
            reads: Vec::new(),
            fail_at: None,
        };
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Advanced),
            "{bits}: {outcome:?}"
        );
        assert_eq!(memory.reads, expected_reads, "{bits}-bit exact source read");
        assert_eq!(
            get_dwords(&state, 0, bits),
            expected_result,
            "{bits}-bit result"
        );
        if bits == 128 {
            assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
        }
        assert_eq!(state.rflags, flags_before);
        assert_eq!(state.sse.as_ref().unwrap().mxcsr, mxcsr_before);
        assert_eq!(state.rip, CODE + code.len() as u64);
    }

    // Extended R/B fields select YMM8 as the accumulator, YMM9 as unsigned
    // SRC1, and YMM10 as signed register SRC2.
    let high_code = [0xc4, 0x02, 0x31, 0x51, 0xc2];
    let decoded = long_decode::decode(
        &mut Ram::new(CODE, &high_code),
        CODE,
        AccessContext::default(),
    )
    .expect("extended VPDPBUSDS registers decode");
    assert!(matches!(
        decoded.operation,
        Operation::Vpdpbusds {
            bits: 128,
            destination: 8,
            src1: 9,
            source: Sse3Source::Register(10),
        }
    ));
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b110);
    state.sse.as_mut().unwrap().xmm[9].copy_from_slice(&unsigned[..16]);
    state.sse.as_mut().unwrap().xmm[10].copy_from_slice(&data[..16]);
    put_dwords(&mut state, 8, &accumulators[..4]);
    let outcome = execute::step(
        &mut state,
        &mut Ram::new(CODE, &high_code),
        AccessContext::default(),
    )
    .unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced));
    assert_eq!(get_dwords(&state, 8, 128), expected128);

    // Destination aliases SRC1: source bytes and accumulator are sampled before
    // the result replaces XMM0.
    let alias_code = [0xc4, 0xe2, 0x79, 0x51, 0xc2];
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b110);
    let src1 = [3, 1, 4, 1, 5, 9, 2, 6, 5, 3, 5, 8, 9, 7, 9, 3];
    let src2 = [
        0xff, 0x80, 0x7f, 0x01, 0x80, 0xff, 0x01, 0x7f, 2, 3, 4, 5, 6, 7, 8, 9,
    ];
    state.sse.as_mut().unwrap().xmm[0] = src1;
    state.sse.as_mut().unwrap().xmm[2] = src2;
    let alias_acc: Vec<i32> = (0..4)
        .map(|i| i32::from_le_bytes(src1[i * 4..i * 4 + 4].try_into().unwrap()))
        .collect();
    let alias_expected = expected(&alias_acc, &src1, &src2);
    let outcome = execute::step(
        &mut state,
        &mut Ram::new(CODE, &alias_code),
        AccessContext::default(),
    )
    .unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced));
    assert_eq!(get_dwords(&state, 0, 128), alias_expected);

    // VEX.X extends a SIB index to R12 on the memory form.
    let sib_code = [0xc4, 0xa2, 0x71, 0x51, 0x04, 0x20];
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b110);
    state.gpr[Register::Rax as usize] = DATA - 0x100;
    state.gpr[Register::R12 as usize] = 0x100;
    state.sse.as_mut().unwrap().xmm[1].copy_from_slice(&unsigned[..16]);
    put_dwords(&mut state, 0, &accumulators[..4]);
    let mut memory = LogicTraceMemory {
        code: sib_code.to_vec(),
        data_base: DATA,
        data: data.clone(),
        reads: Vec::new(),
        fail_at: None,
    };
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced));
    assert_eq!(memory.reads, [(DATA, 16)]);
    assert_eq!(get_dwords(&state, 0, 128), expected128);

    // The second 16-byte read of the YMM source faults. Neither destination half
    // nor RIP may be committed after the first chunk was read successfully.
    let code = [0xc4, 0xe2, 0x75, 0x51, 0x00];
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b110);
    state.rip = CODE;
    state.gpr[Register::Rax as usize] = DATA;
    state.sse.as_mut().unwrap().xmm[1].copy_from_slice(&unsigned[..16]);
    state.sse.as_mut().unwrap().ymm_hi[1].copy_from_slice(&unsigned[16..]);
    put_dwords(&mut state, 0, &accumulators);
    let before = state.clone();
    let mut memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data: data.clone(),
        reads: Vec::new(),
        fail_at: Some(DATA + 20),
    };
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 14));
    assert_eq!(memory.reads, [(DATA, 16), (DATA + 16, 16)]);
    assert_eq!(state, before);

    // Invalid mandatory-prefix and W encodings are classified #UD before the
    // memory source is touched.
    for (map, prefix) in [
        (0xe2, 0x70),
        (0xe2, 0x72),
        (0xe2, 0x73),
        (0xe2, 0xf1),
        (0xe2, 0xf5),
        (0xe3, 0x71),
    ] {
        let bad = [0xc4, map, prefix, 0x51, 0x00];
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b110);
        state.rip = CODE;
        state.gpr[Register::Rax as usize] = DATA;
        let before = state.clone();
        let mut memory = LogicTraceMemory {
            code: bad.to_vec(),
            data_base: DATA,
            data: data.clone(),
            reads: Vec::new(),
            fail_at: None,
        };
        assert!(
            matches!(
                long_decode::decode(&mut memory, CODE, AccessContext::default()),
                Err(long_decode::DecodeError::Invalid { .. })
            ),
            "map/prefix {map:02x}/{prefix:02x}"
        );
        assert!(memory.reads.is_empty());
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
        assert_eq!(memory.reads, []);
        assert_eq!(state, before);
    }

    // XCR0 rejection precedes the source read as well.
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b010);
    state.rip = CODE;
    state.gpr[Register::Rax as usize] = DATA;
    let before = state.clone();
    let mut memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data,
        reads: Vec::new(),
        fail_at: None,
    };
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
    assert_eq!(memory.reads, []);
    assert_eq!(state, before);
}

#[test]
fn a7_2e_vpmulld_pmuldq_cover_l1_memory_faults_aliases_and_fields() {
    const DATA: u64 = 0x5a03;

    fn vector_bytes(values: &[u32]) -> Vec<u8> {
        values
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect()
    }
    fn set_vector(s: &mut LongModeState, reg: usize, bytes: &[u8]) {
        let sse = s.sse.as_mut().unwrap();
        sse.xmm[reg].copy_from_slice(&bytes[..16]);
        if bytes.len() == 32 {
            sse.ymm_hi[reg].copy_from_slice(&bytes[16..]);
        }
    }
    fn dwords(s: &LongModeState, reg: usize, bits: usize) -> Vec<u32> {
        (0..bits / 32)
            .map(|i| {
                let sse = s.sse.as_ref().unwrap();
                let lane = if i < 4 {
                    &sse.xmm[reg]
                } else {
                    &sse.ymm_hi[reg]
                };
                u32::from_le_bytes(lane[(i % 4) * 4..(i % 4) * 4 + 4].try_into().unwrap())
            })
            .collect()
    }
    fn qwords(s: &LongModeState, reg: usize, bits: usize) -> Vec<u64> {
        (0..bits / 64)
            .map(|i| {
                let sse = s.sse.as_ref().unwrap();
                let lane = if i < 2 {
                    &sse.xmm[reg]
                } else {
                    &sse.ymm_hi[reg]
                };
                u64::from_le_bytes(lane[(i % 2) * 8..(i % 2) * 8 + 8].try_into().unwrap())
            })
            .collect()
    }
    fn mulld_result(a: &[u32], b: &[u32]) -> Vec<u32> {
        a.iter().zip(b).map(|(a, b)| a.wrapping_mul(*b)).collect()
    }
    fn muldq_result(a: &[u32], b: &[u32]) -> Vec<u64> {
        (0..a.len() / 2)
            .map(|lane| {
                i64::from(a[lane * 2] as i32).wrapping_mul(i64::from(b[lane * 2] as i32)) as u64
            })
            .collect()
    }

    let src1 = [
        0x7fff_ffff,
        0x8000_0000,
        0xffff_ffff,
        0x1234_5678,
        0x8000_0001,
        0x7fff_fffe,
        0x4000_0001,
        0xc000_0003,
    ];
    let src2 = [
        0x7fff_fffe,
        0x0000_0003,
        0x8000_0000,
        0xffff_fffe,
        0xffff_ffff,
        0x7fff_ffff,
        0x8000_0001,
        0x0000_0005,
    ];
    let src1_bytes = vector_bytes(&src1);
    let src2_bytes = vector_bytes(&src2);

    for (kind, opcode) in [
        (long_decode::VexAvx2Kind::Pmulld, 0x40),
        (long_decode::VexAvx2Kind::Pmuldq, 0x28),
    ] {
        for (bits, l_bit, bytes) in [(128, 0x00, 16), (256, 0x04, 32)] {
            let expected_low = if kind == long_decode::VexAvx2Kind::Pmulld {
                mulld_result(&src1[..bytes / 4], &src2[..bytes / 4])
                    .into_iter()
                    .map(u64::from)
                    .collect::<Vec<_>>()
            } else {
                muldq_result(&src1[..bytes / 4], &src2[..bytes / 4])
            };
            for w_bit in [0x00, 0x80] {
                let code = [0xc4, 0xe2, 0x71 | l_bit | w_bit, opcode, 0x00];
                let decoded =
                    long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                        .expect("VEX AVX2 multiply form decodes");
                assert!(matches!(decoded.operation, Operation::VexAvx2 {
                    kind: decoded_kind, bits: decoded_bits, destination: 0, src1: 1,
                    source: Sse3Source::Memory(_),
                } if decoded_kind == kind && decoded_bits as usize == bits));
                let mut state = state_with(CR4_OSXSAVE);
                state.xcr0 = Some(0b110);
                state.rip = CODE;
                state.gpr[Register::Rax as usize] = DATA;
                set_vector(&mut state, 1, &src1_bytes);
                // Seed the complete destination, including YMM-high for L=0.
                set_vector(&mut state, 0, &[0xa5; 32]);
                let flags = state.rflags;
                let mxcsr = state.sse.as_ref().unwrap().mxcsr;
                let mut memory = LogicTraceMemory {
                    code: code.to_vec(),
                    data_base: DATA,
                    data: src2_bytes.clone(),
                    reads: Vec::new(),
                    fail_at: None,
                };
                let outcome =
                    execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
                assert!(
                    matches!(outcome, StepOutcome::Advanced),
                    "{kind:?} {bits} {w_bit:x}"
                );
                let expected_reads = if bits == 128 {
                    vec![(DATA, 16)]
                } else {
                    vec![(DATA, 16), (DATA + 16, 16)]
                };
                assert_eq!(memory.reads, expected_reads, "{kind:?} exact m{bytes}");
                if kind == long_decode::VexAvx2Kind::Pmulld {
                    assert_eq!(
                        dwords(&state, 0, bits),
                        mulld_result(&src1[..bytes / 4], &src2[..bytes / 4])
                    );
                } else {
                    assert_eq!(
                        qwords(&state, 0, bits),
                        muldq_result(&src1[..bytes / 4], &src2[..bytes / 4])
                    );
                    // Odd dword lanes are ignored by VPMULDQ; the independent qword
                    // oracle is based only on even lanes, including signed extrema.
                    assert_eq!(qwords(&state, 0, bits), expected_low);
                }
                if bits == 128 {
                    assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
                }
                assert_eq!(state.rflags, flags);
                assert_eq!(state.sse.as_ref().unwrap().mxcsr, mxcsr);
            }
        }

        // L=1 source fault in its second chunk cannot commit the destination.
        let code = [0xc4, 0xe2, 0x75, opcode, 0x00];
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b110);
        state.rip = CODE;
        state.gpr[Register::Rax as usize] = DATA;
        set_vector(&mut state, 1, &src1_bytes);
        set_vector(&mut state, 0, &[0x5a; 32]);
        let before = state.clone();
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: DATA,
            data: src2_bytes.clone(),
            reads: Vec::new(),
            fail_at: Some(DATA + 20),
        };
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 14));
        assert_eq!(memory.reads, [(DATA, 16), (DATA + 16, 16)]);
        assert_eq!(state, before);

        // Destination aliases src1. Distinct register values prove both operands
        // are captured before the destination is overwritten.
        let alias_code = [0xc4, 0xe2, 0x79, opcode, 0xc2]; // dst=src1=XMM0, src2=XMM2
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b110);
        set_vector(&mut state, 0, &src1_bytes);
        set_vector(&mut state, 2, &src2_bytes);
        let outcome = execute::step(
            &mut state,
            &mut Ram::new(CODE, &alias_code),
            AccessContext::default(),
        )
        .unwrap();
        assert!(matches!(outcome, StepOutcome::Advanced));
        if kind == long_decode::VexAvx2Kind::Pmulld {
            assert_eq!(dwords(&state, 0, 128), mulld_result(&src1[..4], &src2[..4]));
        } else {
            assert_eq!(qwords(&state, 0, 128), muldq_result(&src1[..4], &src2[..4]));
        }

        // Destination aliases ModRM.r/m (SRC2) in a separate case.
        let alias_rm_code = [0xc4, 0xe2, 0x71, opcode, 0xc0]; // dst=SRC2=XMM0, src1=XMM1
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b110);
        set_vector(&mut state, 0, &src2_bytes);
        set_vector(&mut state, 1, &src1_bytes);
        let outcome = execute::step(
            &mut state,
            &mut Ram::new(CODE, &alias_rm_code),
            AccessContext::default(),
        )
        .unwrap();
        assert!(matches!(outcome, StepOutcome::Advanced));
        if kind == long_decode::VexAvx2Kind::Pmulld {
            assert_eq!(dwords(&state, 0, 128), mulld_result(&src1[..4], &src2[..4]));
        } else {
            assert_eq!(qwords(&state, 0, 128), muldq_result(&src1[..4], &src2[..4]));
        }

        // Extended R/B register numbers and X-extended SIB index are live.
        let high_code = [0xc4, 0x02, 0x31, opcode, 0xc2];
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b110);
        set_vector(&mut state, 9, &src1_bytes);
        set_vector(&mut state, 10, &src2_bytes);
        set_vector(&mut state, 8, &[0x96; 32]);
        let outcome = execute::step(
            &mut state,
            &mut Ram::new(CODE, &high_code),
            AccessContext::default(),
        )
        .unwrap();
        assert!(matches!(outcome, StepOutcome::Advanced));
        if kind == long_decode::VexAvx2Kind::Pmulld {
            assert_eq!(dwords(&state, 8, 128), mulld_result(&src1[..4], &src2[..4]));
        } else {
            assert_eq!(qwords(&state, 8, 128), muldq_result(&src1[..4], &src2[..4]));
        }

        let sib_code = [0xc4, 0xa2, 0x71, opcode, 0x04, 0x20];
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b110);
        state.gpr[Register::Rax as usize] = DATA - 0x100;
        state.gpr[Register::R12 as usize] = 0x100;
        set_vector(&mut state, 1, &src1_bytes);
        let mut memory = LogicTraceMemory {
            code: sib_code.to_vec(),
            data_base: DATA,
            data: src2_bytes.clone(),
            reads: Vec::new(),
            fail_at: None,
        };
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Advanced));
        assert_eq!(memory.reads, [(DATA, 16)], "VEX.X selects R12 index");
        if kind == long_decode::VexAvx2Kind::Pmulld {
            assert_eq!(dwords(&state, 0, 128), mulld_result(&src1[..4], &src2[..4]));
        } else {
            assert_eq!(qwords(&state, 0, 128), muldq_result(&src1[..4], &src2[..4]));
        }

        // XCR0 is checked before a memory source is accessed.
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b010);
        state.rip = CODE;
        state.gpr[Register::Rax as usize] = DATA;
        let before = state.clone();
        let mut memory = LogicTraceMemory {
            code: [0xc4, 0xe2, 0x75, opcode, 0x00].to_vec(),
            data_base: DATA,
            data: src2_bytes.clone(),
            reads: Vec::new(),
            fail_at: None,
        };
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
        assert!(memory.reads.is_empty());
        assert_eq!(state, before);

        for (map, prefix) in [(0xe2, 0x70), (0xe2, 0x72), (0xe2, 0x73)] {
            let bad = [0xc4, map, prefix, opcode, 0x00];
            let mut state = state_with(CR4_OSXSAVE);
            state.xcr0 = Some(0b110);
            state.rip = CODE;
            state.gpr[Register::Rax as usize] = DATA;
            let before = state.clone();
            let mut memory = LogicTraceMemory {
                code: bad.to_vec(),
                data_base: DATA,
                data: src2_bytes.clone(),
                reads: Vec::new(),
                fail_at: None,
            };
            assert!(
                matches!(
                    long_decode::decode(&mut memory, CODE, AccessContext::default()),
                    Err(long_decode::DecodeError::Invalid { .. })
                ),
                "{kind:?} map/prefix {map:02x}/{prefix:02x}"
            );
            assert!(memory.reads.is_empty());
            let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
            assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
            assert!(memory.reads.is_empty());
            assert_eq!(state, before);
        }
    }
}

#[test]
fn vex_dpps_map3_opcode40_keeps_its_own_decode_classification() {
    // These are complete VDPPS encodings (0F3A 40 /r ib), not VPMULLD
    // (0F38 40 /r). Both widths remain unsupported here, never invalid/#UD.
    for prefix in [0x71, 0x75] {
        let code = [0xc4, 0xe3, prefix, 0x40, 0xc2, 0xff];
        assert!(
            matches!(
                long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default()),
                Err(long_decode::DecodeError::Unsupported { .. })
            ),
            "{code:02x?}"
        );
    }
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

    // VPERMILPD xmm0 (128): control bit 1 selects; bit 0 is ignored.
    let s = run(&[0xc4, 0xe2, 0x71, 0x0d, 0xc2], |st| {
        set_qwords(st, 1, false, [10, 11]);
        set_qwords(st, 2, false, [2, 0]);
    });
    assert_eq!(qwords(&s, 0, false), [11, 10]);

    // VPERMILPD ymm0 (256): control = 2 selects the odd qword via bit 1.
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

#[test]
fn a7_2c_vpermil_immediate_exhausts_all_controls_and_widths() {
    let ps_data: Vec<u8> = (100u32..108).flat_map(u32::to_le_bytes).collect();
    let pd_data: Vec<u8> = (10u64..14).flat_map(u64::to_le_bytes).collect();
    for wide in [false, true] {
        let bits = if wide { 0x7d } else { 0x79 };
        for immediate in 0u8..=255 {
            for (opcode, data, element_bytes) in [(0x04, &ps_data, 4usize), (0x05, &pd_data, 8)] {
                let code = [0xc4, 0xe3, bits, opcode, 0xc2, immediate];
                let mut state = state_with(CR4_OSXSAVE);
                state.rflags = 0x8d7;
                state.sse.as_mut().unwrap().mxcsr = 0x3f80;
                state.sse.as_mut().unwrap().xmm[2][..data.len().min(16)]
                    .copy_from_slice(&data[..data.len().min(16)]);
                if data.len() == 32 {
                    state.sse.as_mut().unwrap().ymm_hi[2].copy_from_slice(&data[16..]);
                }
                let mut memory = Ram::new(CODE, &code);
                let outcome =
                    execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
                assert!(
                    matches!(outcome, StepOutcome::Advanced),
                    "{code:02x?}: {outcome:?}"
                );

                let lane_count = if wide {
                    32 / element_bytes
                } else {
                    16 / element_bytes
                };
                let mut expected = vec![0; lane_count * element_bytes];
                for lane in 0..lane_count {
                    let selector = if element_bytes == 4 {
                        usize::from((immediate >> ((lane % 4) * 2)) & 3) + (lane / 4) * 4
                    } else {
                        usize::from((immediate >> lane) & 1) + (lane / 2) * 2
                    };
                    let source = &data[selector * element_bytes..(selector + 1) * element_bytes];
                    expected[lane * element_bytes..(lane + 1) * element_bytes]
                        .copy_from_slice(source);
                }
                let sse = state.sse.as_ref().unwrap();
                let actual = [&sse.xmm[0][..], &sse.ymm_hi[0][..]].concat();
                assert_eq!(&actual[..expected.len()], expected, "{code:02x?}");
                if !wide {
                    assert_eq!(sse.ymm_hi[0], [0; 16], "VEX.128 upper zero");
                }
                assert_eq!(state.rflags, 0x8d7, "permute does not change flags");
                assert_eq!(sse.mxcsr, 0x3f80, "permute does not change MXCSR");
            }
        }
    }

    // In-place data source is legal; the source must be captured before commit.
    let mut state = state_with(CR4_OSXSAVE);
    state.rflags = 0x8d7;
    state.sse.as_mut().unwrap().mxcsr = 0x3f80;
    for (lane, value) in [0u32, 1, 2, 3].into_iter().enumerate() {
        state.sse.as_mut().unwrap().xmm[0][lane * 4..lane * 4 + 4]
            .copy_from_slice(&value.to_le_bytes());
    }
    let code = [0xc4, 0xe3, 0x79, 0x04, 0xc0, 0x1b]; // VPERMILPS xmm0,xmm0,1b
    let mut memory = Ram::new(CODE, &code);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(
        &state.sse.as_ref().unwrap().xmm[0],
        &[3u32, 2, 1, 0].map(u32::to_le_bytes).concat()[..]
    );

    let mut state = state_with(CR4_OSXSAVE);
    state.sse.as_mut().unwrap().xmm[0][..16].copy_from_slice(
        &[10u64, 11]
            .into_iter()
            .flat_map(u64::to_le_bytes)
            .collect::<Vec<_>>(),
    );
    let code = [0xc4, 0xe3, 0x79, 0x05, 0xc0, 0x01]; // VPERMILPD xmm0,xmm0,1
    let mut memory = Ram::new(CODE, &code);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(
        &state.sse.as_ref().unwrap().xmm[0],
        &[11u64, 10]
            .into_iter()
            .flat_map(u64::to_le_bytes)
            .collect::<Vec<_>>()[..]
    );
}

#[test]
fn a7_2c_vpermil_variable_control_uses_architectural_lane_bits() {
    let mut state = state_with(CR4_OSXSAVE);
    state.rflags = 0x8d7;
    state.sse.as_mut().unwrap().mxcsr = 0x3f80;
    let sse = state.sse.as_mut().unwrap();
    for (i, value) in (100u32..108).enumerate() {
        let target = if i < 4 {
            &mut sse.xmm[1]
        } else {
            &mut sse.ymm_hi[1]
        };
        let lane = i % 4;
        target[lane * 4..lane * 4 + 4].copy_from_slice(&value.to_le_bytes());
    }
    let ps_controls = [
        0xffff_fffeu32,
        0xffff_fffd,
        0xffff_fffc,
        0xffff_fffb,
        0xffff_fffc,
        0xffff_fffd,
        0xffff_fffe,
        0xffff_fffb,
    ];
    for (i, value) in ps_controls.into_iter().enumerate() {
        let target = if i < 4 {
            &mut sse.xmm[2]
        } else {
            &mut sse.ymm_hi[2]
        };
        target[(i % 4) * 4..(i % 4) * 4 + 4].copy_from_slice(&value.to_le_bytes());
    }
    let code = [0xc4, 0xe2, 0x75, 0x0c, 0xc2]; // VPERMILPS ymm0,ymm1,ymm2
    let mut memory = Ram::new(CODE, &code);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let sse = state.sse.as_ref().unwrap();
    let got: Vec<u32> = [&sse.xmm[0][..], &sse.ymm_hi[0][..]]
        .concat()
        .chunks_exact(4)
        .map(|bytes| u32::from_le_bytes(bytes.try_into().unwrap()))
        .collect();
    assert_eq!(got, [102, 101, 100, 103, 104, 105, 106, 107]);
    assert_eq!(state.rflags, 0x8d7);
    assert_eq!(sse.mxcsr, 0x3f80);

    // VPERMILPD variable form uses bit 1, while bit 0 and higher control bits are ignored.
    let mut state = state_with(CR4_OSXSAVE);
    state.rflags = 0x8d7;
    state.sse.as_mut().unwrap().mxcsr = 0x3f80;
    let sse = state.sse.as_mut().unwrap();
    sse.xmm[1][..16].copy_from_slice(
        &[10u64, 11]
            .into_iter()
            .flat_map(u64::to_le_bytes)
            .collect::<Vec<_>>(),
    );
    sse.ymm_hi[1][..16].copy_from_slice(
        &[12u64, 13]
            .into_iter()
            .flat_map(u64::to_le_bytes)
            .collect::<Vec<_>>(),
    );
    for (i, control) in [
        0xffff_ffff_ffff_fffeu64,
        0xffff_ffff_ffff_fffd,
        0xffff_ffff_ffff_fffc,
        0xffff_ffff_ffff_ffff,
    ]
    .into_iter()
    .enumerate()
    {
        let target = if i < 2 {
            &mut sse.xmm[2]
        } else {
            &mut sse.ymm_hi[2]
        };
        target[(i % 2) * 8..(i % 2) * 8 + 8].copy_from_slice(&control.to_le_bytes());
    }
    let code = [0xc4, 0xe2, 0x75, 0x0d, 0xc2]; // VPERMILPD ymm0,ymm1,ymm2
    let mut memory = Ram::new(CODE, &code);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    let sse = state.sse.as_ref().unwrap();
    let got: Vec<u64> = [&sse.xmm[0][..], &sse.ymm_hi[0][..]]
        .concat()
        .chunks_exact(8)
        .map(|bytes| u64::from_le_bytes(bytes.try_into().unwrap()))
        .collect();
    assert_eq!(got, [11, 10, 12, 13], "selector comes from bit 1");
    assert_eq!(state.rflags, 0x8d7);
    assert_eq!(sse.mxcsr, 0x3f80);

    // Destination aliases the VEX.vvvv data input for both variable forms.
    for code in [
        &[0xc4, 0xe2, 0x71, 0x0c, 0xca][..], // dest=xmm1, data=xmm1, control=xmm2
        &[0xc4, 0xe2, 0x71, 0x0d, 0xca][..],
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        let sse = state.sse.as_mut().unwrap();
        sse.xmm[1] = [10, 0, 0, 0, 11, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0];
        sse.xmm[2] = [0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0];
        if code[3] == 0x0d {
            sse.xmm[2][8] = 2; // VPERMILPD's selector is control-qword bit 1.
        }
        let before = sse.xmm[1];
        let mut memory = Ram::new(CODE, code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
        let expected = if code[3] == 0x0c {
            [10, 0, 0, 0, 11, 0, 0, 0, 10, 0, 0, 0, 11, 0, 0, 0]
        } else {
            before
        };
        assert_eq!(state.sse.as_ref().unwrap().xmm[1], expected);
        assert_eq!(state.sse.as_ref().unwrap().ymm_hi[1], [0; 16]);
    }
}

#[test]
fn a7_2c_vpermil_memory_width_faults_and_invalid_encodings() {
    for (is_pd, variable) in [(false, false), (true, false), (false, true), (true, true)] {
        for wide in [false, true] {
            let bytes = if wide { 32 } else { 16 };
            let mut code = if variable {
                vec![
                    0xc4,
                    0xe2,
                    if wide { 0x75 } else { 0x71 },
                    if is_pd { 0x0d } else { 0x0c },
                    0x00,
                ]
            } else {
                vec![
                    0xc4,
                    0xe3,
                    if wide { 0x7d } else { 0x79 },
                    if is_pd { 0x05 } else { 0x04 },
                    0x00,
                    0x1b,
                ]
            };
            let mut data = vec![0u8; bytes];
            if is_pd {
                for lane in 0..bytes / 8 {
                    data[lane * 8..lane * 8 + 8]
                        .copy_from_slice(&(10u64 + lane as u64).to_le_bytes());
                }
            } else {
                for lane in 0..bytes / 4 {
                    data[lane * 4..lane * 4 + 4]
                        .copy_from_slice(&(100u32 + lane as u32).to_le_bytes());
                }
            }
            let mut source = data.clone();
            if variable {
                for lane in 0..bytes / if is_pd { 8 } else { 4 } {
                    if is_pd {
                        let control = if lane % 2 == 0 {
                            0xffff_ffff_ffff_fffeu64
                        } else {
                            0xffff_ffff_ffff_fffd
                        };
                        source[lane * 8..lane * 8 + 8].copy_from_slice(&control.to_le_bytes());
                    } else {
                        let control = 0xffff_fffcu32 | (lane as u32 & 3);
                        source[lane * 4..lane * 4 + 4].copy_from_slice(&control.to_le_bytes());
                    }
                }
            }

            for offset in [0, 1] {
                let mut state = state_with(CR4_OSXSAVE);
                state.gpr[Register::Rax as usize] = DATA + offset;
                if variable {
                    let sse = state.sse.as_mut().unwrap();
                    for lane in 0..bytes / if is_pd { 8 } else { 4 } {
                        if is_pd {
                            let value = 10u64 + lane as u64;
                            let target = if lane * 8 < 16 {
                                &mut sse.xmm[1]
                            } else {
                                &mut sse.ymm_hi[1]
                            };
                            let index = lane % 2 * 8;
                            target[index..index + 8].copy_from_slice(&value.to_le_bytes());
                        } else {
                            let value = 100u32 + lane as u32;
                            let target = if lane * 4 < 16 {
                                &mut sse.xmm[1]
                            } else {
                                &mut sse.ymm_hi[1]
                            };
                            let index = lane % 4 * 4;
                            target[index..index + 4].copy_from_slice(&value.to_le_bytes());
                        }
                    }
                }
                let mut memory = LogicTraceMemory {
                    code: code.clone(),
                    data_base: DATA,
                    data: vec![0; 64],
                    reads: Vec::new(),
                    fail_at: None,
                };
                memory.data[offset as usize..offset as usize + bytes].copy_from_slice(&source);
                let outcome =
                    execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
                assert!(
                    matches!(outcome, StepOutcome::Advanced),
                    "{code:02x?}: {outcome:?}"
                );
                let expected_reads = if bytes == 16 {
                    vec![(DATA + offset, 16)]
                } else {
                    vec![(DATA + offset, 16), (DATA + offset + 16, 16)]
                };
                assert_eq!(memory.reads, expected_reads);
                let sse = state.sse.as_ref().unwrap();
                let lane_count = bytes / if is_pd { 8 } else { 4 };
                let mut expected = vec![0u8; bytes];
                for lane in 0..lane_count {
                    let element = if is_pd { 8 } else { 4 };
                    let selector = if variable {
                        if is_pd {
                            ((u64::from_le_bytes(
                                source[lane * 8..lane * 8 + 8].try_into().unwrap(),
                            ) >> 1)
                                & 1) as usize
                        } else {
                            (u32::from_le_bytes(source[lane * 4..lane * 4 + 4].try_into().unwrap())
                                & 3) as usize
                        }
                    } else if is_pd {
                        usize::from((0x1bu8 >> lane) & 1)
                    } else {
                        usize::from((0x1bu8 >> ((lane % 4) * 2)) & 3)
                    };
                    let selector =
                        selector + (lane / if is_pd { 2 } else { 4 }) * if is_pd { 2 } else { 4 };
                    expected[lane * element..(lane + 1) * element]
                        .copy_from_slice(&data[selector * element..(selector + 1) * element]);
                }
                let actual = [&sse.xmm[0][..], &sse.ymm_hi[0][..]].concat();
                assert_eq!(&actual[..bytes], expected, "{code:02x?}");
                if !wide {
                    assert_eq!(sse.ymm_hi[0], [0; 16]);
                }
            }

            let mut state = state_with(CR4_OSXSAVE);
            state.gpr[Register::Rax as usize] = DATA;
            let before = state.clone();
            let mut memory = LogicTraceMemory {
                code: code.clone(),
                data_base: DATA,
                data: vec![0; 64],
                reads: Vec::new(),
                fail_at: Some(DATA + bytes as u64 - 1),
            };
            let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
            assert!(
                matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 14),
                "{code:02x?}: {outcome:?}"
            );
            let expected_reads = if bytes == 16 {
                vec![(DATA, 16)]
            } else {
                vec![(DATA, 16), (DATA + 16, 16)]
            };
            assert_eq!(memory.reads, expected_reads);
            assert_eq!(state, before, "#PF must preserve destination and RIP");
            code.clear();
        }
    }

    let invalid: [&[u8]; 8] = [
        &[0xc4, 0xe2, 0x70, 0x0c, 0x00],       // variable pp=00
        &[0xc4, 0xe2, 0x72, 0x0d, 0x00],       // variable pp=F3
        &[0xc4, 0xe2, 0xf5, 0x0c, 0x00],       // variable W=1
        &[0xc4, 0xe3, 0x78, 0x04, 0x00, 0x01], // immediate pp=00
        &[0xc4, 0xe3, 0x7a, 0x05, 0x00, 0x01], // immediate pp=F3
        &[0xc4, 0xe3, 0xf9, 0x04, 0x00, 0x01], // immediate W=1
        &[0xc4, 0xe3, 0x71, 0x04, 0x00, 0x01], // immediate reserved-vvvv
        &[0xc4, 0xe2, 0x73, 0x0c, 0x00],       // variable pp=F2
    ];
    for code in invalid {
        assert!(
            matches!(
                long_decode::decode(&mut Ram::new(CODE, code), CODE, AccessContext::default()),
                Err(long_decode::DecodeError::Invalid { .. })
            ),
            "{code:02x?} must be Invalid/#UD"
        );
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = u64::MAX;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6),
            "{code:02x?}: {outcome:?}"
        );
        assert_eq!(state, before, "{code:02x?}: invalid prefix state change");
        assert!(
            memory.reads.is_empty(),
            "{code:02x?}: invalid prefix touched data"
        );
    }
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

#[test]
fn a7_2e_vextracti128_decodes_selects_and_stores_exactly() {
    use long_decode::VexCrossKind;

    // VEX.256.66.0F3A.W0 39 /r ib: source YMM0, register destination XMM1.
    let code = [0xc4, 0xe3, 0x7d, 0x39, 0xc1, 0x00];
    let decoded = long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
        .expect("VEXTRACTI128 decodes");
    assert!(matches!(
        decoded.operation,
        Operation::VexCross {
            kind: VexCrossKind::Extracti128,
            bits: 256,
            destination: 0,
            source: Sse3Source::Register(1),
            immediate: 0,
            ..
        }
    ));

    let low: [u8; 16] = std::array::from_fn(|index| (0x20 + index) as u8);
    let high: [u8; 16] = std::array::from_fn(|index| (0x80 + index) as u8);
    for immediate in 0u8..=u8::MAX {
        let code = [0xc4, 0xe3, 0x7d, 0x39, 0xc1, immediate];
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b110);
        state.rflags = 0x8d5;
        {
            let sse = state.sse.as_mut().unwrap();
            sse.xmm[0] = low;
            sse.ymm_hi[0] = high;
            sse.xmm[1] = [0xa5; 16];
            sse.ymm_hi[1] = [0x5a; 16];
        }
        let outcome = execute::step(
            &mut state,
            &mut Ram::new(CODE, &code),
            AccessContext::default(),
        )
        .unwrap();
        assert!(
            matches!(outcome, StepOutcome::Advanced),
            "imm={immediate:#04x}: {outcome:?}"
        );
        let sse = state.sse.as_ref().unwrap();
        assert_eq!(sse.xmm[1], if immediate & 1 == 0 { low } else { high });
        assert_eq!(sse.ymm_hi[1], [0; 16], "imm={immediate:#04x}");
        assert_eq!(state.rflags, 0x8d5, "imm={immediate:#04x}");
        assert_eq!(sse.mxcsr, 0x1f80, "imm={immediate:#04x}");
    }

    // R and B extend the YMM source and XMM destination independently.
    let high_registers = [0xc4, 0x43, 0x7d, 0x39, 0xc1, 0x01];
    let decoded = long_decode::decode(
        &mut Ram::new(CODE, &high_registers),
        CODE,
        AccessContext::default(),
    )
    .expect("extended register form decodes");
    assert!(matches!(
        decoded.operation,
        Operation::VexCross {
            kind: VexCrossKind::Extracti128,
            destination: 8,
            source: Sse3Source::Register(9),
            ..
        }
    ));
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b110);
    state.sse.as_mut().unwrap().xmm[8] = low;
    state.sse.as_mut().unwrap().ymm_hi[8] = high;
    let outcome = execute::step(
        &mut state,
        &mut Ram::new(CODE, &high_registers),
        AccessContext::default(),
    )
    .unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(state.sse.as_ref().unwrap().xmm[9], high);
    assert_eq!(state.sse.as_ref().unwrap().ymm_hi[9], [0; 16]);

    // Aliasing source/destination must capture the YMM source before upper zeroing.
    let alias = [0xc4, 0xe3, 0x7d, 0x39, 0xc0, 0x01];
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b110);
    state.sse.as_mut().unwrap().xmm[0] = low;
    state.sse.as_mut().unwrap().ymm_hi[0] = high;
    let outcome = execute::step(
        &mut state,
        &mut Ram::new(CODE, &alias),
        AccessContext::default(),
    )
    .unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(state.sse.as_ref().unwrap().xmm[0], high);
    assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);

    // The memory form writes exactly 16 unaligned bytes and never reads its destination.
    let memory_code = [0xc4, 0xe3, 0x7d, 0x39, 0x00, 0x01]; // vextracti128 [rax], ymm0, 1
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b110);
    state.gpr[Register::Rax as usize] = DATA + 1;
    state.sse.as_mut().unwrap().xmm[0] = low;
    state.sse.as_mut().unwrap().ymm_hi[0] = high;
    let mut memory = MaskMoveTraceMemory::new(&memory_code, DATA + 1, 32, None);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert!(memory.reads.is_empty());
    assert_eq!(memory.writes, vec![(DATA + 1, 16)]);
    assert_eq!(&memory.data[..16], &high);
    assert_eq!(&memory.data[16..], &[0; 16]);

    // A destination page fault does not retire or alter CPU state.
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b110);
    state.gpr[Register::Rax as usize] = DATA + 1;
    state.rflags = 0x8d5;
    state.sse.as_mut().unwrap().xmm[0] = low;
    state.sse.as_mut().unwrap().ymm_hi[0] = high;
    let before_xmm = state.sse.as_ref().unwrap().xmm;
    let before_ymm_hi = state.sse.as_ref().unwrap().ymm_hi;
    let before_mxcsr = state.sse.as_ref().unwrap().mxcsr;
    let mut memory = MaskMoveTraceMemory::new(&memory_code, DATA + 1, 32, Some(DATA + 9));
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 14));
    assert!(memory.reads.is_empty());
    assert_eq!(memory.writes, vec![(DATA + 1, 16)]);
    assert_eq!(state.rip, CODE);
    assert_eq!(state.rflags, 0x8d5);
    assert_eq!(state.sse.as_ref().unwrap().xmm, before_xmm);
    assert_eq!(state.sse.as_ref().unwrap().ymm_hi, before_ymm_hi);
    assert_eq!(state.sse.as_ref().unwrap().mxcsr, before_mxcsr);

    // Invalid L/W/vvvv and missing XCR0 are rejected before the store is attempted.
    for bad in [
        &[0xc4, 0xe3, 0x79, 0x39, 0x00, 0x00][..], // L=0
        &[0xc4, 0xe3, 0xfd, 0x39, 0x00, 0x00][..], // W=1
        &[0xc4, 0xe3, 0x75, 0x39, 0x00, 0x00][..], // vvvv != 1111b
        &[0xc4, 0xe3, 0x7c, 0x39, 0x00, 0x00][..], // pp=00
        &[0xc4, 0xe3, 0x7e, 0x39, 0x00, 0x00][..], // pp=F3
        &[0xc4, 0xe3, 0x7f, 0x39, 0x00, 0x00][..], // pp=F2
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b110);
        state.gpr[Register::Rax as usize] = DATA + 1;
        let mut memory = MaskMoveTraceMemory::new(bad, DATA + 1, 32, None);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6),
            "{bad:02x?}: {outcome:?}"
        );
        assert!(memory.reads.is_empty());
        assert!(memory.writes.is_empty());
        assert_eq!(state.rip, CODE);
    }
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b011); // missing YMM state
    state.gpr[Register::Rax as usize] = DATA + 1;
    let mut memory = MaskMoveTraceMemory::new(&memory_code, DATA + 1, 32, None);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
    assert!(memory.reads.is_empty());
    assert!(memory.writes.is_empty());
    assert_eq!(state.rip, CODE);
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

#[test]
fn vex_partial_moves_preserve_lanes_use_exact_width_and_zero_ymm_upper() {
    use long_decode::VexMovePartialForm as Form;

    let execute_load = |code: &[u8], merge: [u8; 16], data: [u8; 8]| {
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = DATA + 1; // unaligned m64 is legal
        {
            let sse = state.sse.as_mut().unwrap();
            sse.xmm[1] = merge;
            sse.xmm[0] = [0x77; 16];
            sse.ymm_hi[0] = [0x88; 16];
        }
        let mut memory = Ram::new(CODE, code);
        memory.fill(DATA + 1, &data);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
        state
    };
    let merge = [0x10; 16];
    let data = [0x20; 8];
    for (code, form, expected) in [
        (
            &[0xc5, 0xf0, 0x12, 0x00][..],
            Form::LowLoad,
            [0x20; 8].into_iter().chain([0x10; 8]).collect::<Vec<_>>(),
        ),
        (
            &[0xc5, 0xf1, 0x12, 0x00][..],
            Form::LowLoad,
            [0x20; 8].into_iter().chain([0x10; 8]).collect::<Vec<_>>(),
        ),
        (
            &[0xc5, 0xf0, 0x16, 0x00][..],
            Form::HighLoad,
            [0x10; 8].into_iter().chain([0x20; 8]).collect::<Vec<_>>(),
        ),
        (
            &[0xc5, 0xf1, 0x16, 0x00][..],
            Form::HighLoad,
            [0x10; 8].into_iter().chain([0x20; 8]).collect::<Vec<_>>(),
        ),
    ] {
        let decoded =
            long_decode::decode(&mut Ram::new(CODE, code), CODE, AccessContext::default()).unwrap();
        assert!(
            matches!(decoded.operation, Operation::VexMovePartial { form: f, .. } if f == form)
        );
        let state = execute_load(code, merge, data);
        let sse = state.sse.as_ref().unwrap();
        assert_eq!(sse.xmm[0].as_slice(), expected.as_slice());
        assert_eq!(sse.ymm_hi[0], [0; 16]);
    }

    // Register-only aliases: VMOVHLPS takes source-high to dest-low; VMOVLHPS
    // takes src1-low to dest-low and ModRM.r/m-low to dest-high.
    for (code, expected) in [
        (
            &[0xc5, 0xf0, 0x12, 0xc2][..],
            [0x33; 8].into_iter().chain([0x44; 8]).collect::<Vec<_>>(),
        ),
        (
            &[0xc5, 0xf0, 0x16, 0xc2][..],
            [0x11; 8].into_iter().chain([0x22; 8]).collect::<Vec<_>>(),
        ),
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        {
            let sse = state.sse.as_mut().unwrap();
            sse.xmm[1] = [0x11; 8]
                .into_iter()
                .chain([0x44; 8])
                .collect::<Vec<_>>()
                .try_into()
                .unwrap();
            sse.xmm[2] = [0x22; 8]
                .into_iter()
                .chain([0x33; 8])
                .collect::<Vec<_>>()
                .try_into()
                .unwrap();
            sse.ymm_hi[0] = [0x88; 16];
        }
        let mut memory = Ram::new(CODE, code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
        let sse = state.sse.as_ref().unwrap();
        assert_eq!(sse.xmm[0].as_slice(), expected.as_slice());
        assert_eq!(sse.ymm_hi[0], [0; 16]);
    }
    // destination aliases src1 and ModRM.r/m; both operands are read before commit.
    let code = [0xc5, 0xf0, 0x16, 0xc9];
    let mut alias = state_with(CR4_OSXSAVE);
    alias.sse.as_mut().unwrap().xmm[1] = [0x11; 8]
        .into_iter()
        .chain([0x44; 8])
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    let mut memory = Ram::new(CODE, &code);
    assert!(matches!(
        execute::step(&mut alias, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    let alias_expected: [u8; 16] = [0x11; 8]
        .into_iter()
        .chain([0x11; 8])
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    assert_eq!(alias.sse.as_ref().unwrap().xmm[1], alias_expected);
    assert_eq!(alias.sse.as_ref().unwrap().ymm_hi[1], [0; 16]);

    // VEX.R/B can name extended XMM registers on the NDS register form.
    let extended = [0xc4, 0x41, 0x30, 0x16, 0xc1]; // vmovhps xmm8, xmm9, xmm9
    let decoded = long_decode::decode(
        &mut Ram::new(CODE, &extended),
        CODE,
        AccessContext::default(),
    )
    .unwrap();
    assert!(matches!(
        decoded.operation,
        Operation::VexMovePartial {
            destination: 8,
            src1: 9,
            source: Sse3Source::Register(9),
            ..
        }
    ));

    // Low/high stores transfer exactly eight bytes from the selected source half.
    for (code, expected) in [
        (&[0xc5, 0xf8, 0x13, 0x08][..], [0x31; 8]),
        (&[0xc5, 0xf8, 0x17, 0x08][..], [0x42; 8]),
        (&[0xc5, 0xf9, 0x13, 0x08][..], [0x31; 8]),
        (&[0xc5, 0xf9, 0x17, 0x08][..], [0x42; 8]),
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = DATA + 1;
        {
            let sse = state.sse.as_mut().unwrap();
            sse.xmm[1] = [0x31; 8]
                .into_iter()
                .chain([0x42; 8])
                .collect::<Vec<_>>()
                .try_into()
                .unwrap();
        }
        let mut memory = Ram::new(CODE, code);
        memory.fill(DATA, &[0xcc; 10]);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
        assert_eq!(
            &memory.bytes[DATA as usize + 1..DATA as usize + 9],
            &expected
        );
        assert_eq!(memory.bytes[DATA as usize], 0xcc);
        assert_eq!(memory.bytes[DATA as usize + 9], 0xcc);
    }
}

#[test]
fn vex_partial_move_fault_gate_and_invalid_forms_are_side_effect_free() {
    let code = [0xc5, 0xf0, 0x12, 0x00]; // vmovlps xmm0, xmm1, [rax]
    let mut state = state_with(CR4_OSXSAVE);
    let crossing = DATA + 0xffc;
    state.gpr[Register::Rax as usize] = crossing;
    state.sse.as_mut().unwrap().xmm[0] = [0x55; 16];
    state.sse.as_mut().unwrap().ymm_hi[0] = [0x66; 16];
    let before = state.clone();
    let mut memory = FpReadTraceMemory::new(&code, Some(crossing + 4));
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(
        matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 14 && fault.error_code == Some(0) && fault.linear_address == Some(crossing + 4)),
        "{outcome:?}"
    );
    assert_eq!(memory.reads, [(crossing, 8)]);
    assert_eq!(state.sse, before.sse);
    assert_eq!(state.rip, before.rip);

    let store_code = [0xc5, 0xf8, 0x13, 0x00]; // vmovlps m64, xmm0
    let mut store_state = state_with(CR4_OSXSAVE);
    store_state.gpr[Register::Rax as usize] = crossing;
    store_state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
    let store_before = store_state.clone();
    let mut store_memory = FaultingWriteMemory {
        code: store_code.to_vec(),
        writes: Vec::new(),
        fault_at: crossing + 4,
    };
    let store_outcome = execute::step(
        &mut store_state,
        &mut store_memory,
        AccessContext::default(),
    )
    .unwrap();
    assert!(
        matches!(store_outcome, StepOutcome::Fault(ref fault) if fault.vector == 14 && fault.error_code == Some(0) && fault.linear_address == Some(crossing + 4)),
        "{store_outcome:?}"
    );
    assert_eq!(store_memory.writes, [(crossing, 8)]);
    assert_eq!(store_state.sse, store_before.sse);
    assert_eq!(store_state.rip, store_before.rip);

    // The XCR0 gate is checked before operand access (the shared OSXSAVE gate
    // is already covered by `vex_scalar_merge_xcr0_gate`).
    for xcr0 in [Some(0b001), Some(0b011)] {
        let mut gated = state_with(CR4_OSXSAVE);
        gated.xcr0 = xcr0;
        gated.gpr[Register::Rax as usize] = DATA;
        let mut trace = VexAdmissionMemory::new(&code);
        let outcome = execute::step(&mut gated, &mut trace, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6),
            "{outcome:?}"
        );
        assert!(trace.reads.is_empty());
        assert!(trace.writes.is_empty());
    }

    for invalid in [
        &[0xc5, 0xf1, 0x12, 0xc2][..], // 66-prefixed register VMOVLPD is not a register form
        &[0xc5, 0x80, 0x13, 0x08][..], // store requires reserved vvvv=1111
        &[0xc5, 0xf0, 0x13, 0xc8][..], // stores require a memory destination
        &[0xc5, 0xf4, 0x12, 0xc2][..], // VEX.L=1 is architecturally #UD
        &[0xc5, 0xf2, 0x10, 0x00][..], // VMOVSS m32 load requires reserved vvvv
        &[0xc5, 0xf2, 0x11, 0x08][..], // VMOVSS m32 store requires reserved vvvv
    ] {
        assert!(
            matches!(
                long_decode::decode(&mut Ram::new(CODE, invalid), CODE, AccessContext::default()),
                Err(long_decode::DecodeError::Invalid { .. })
            ),
            "{invalid:02x?}"
        );
    }
    for unpredictable in [
        &[0xc5, 0xfe, 0x10, 0x00][..], // VMOVSS memory load with L=1
        &[0xc5, 0xfe, 0x11, 0x08][..], // VMOVSS memory store with L=1
        &[0xc5, 0xff, 0x10, 0x00][..], // VMOVSD memory load with L=1
    ] {
        assert!(
            matches!(
                long_decode::decode(
                    &mut Ram::new(CODE, unpredictable),
                    CODE,
                    AccessContext::default()
                ),
                Err(long_decode::DecodeError::Unsupported { .. })
            ),
            "unpredictable scalar L=1 must fail closed without a guest #UD: {unpredictable:02x?}"
        );
    }
}

#[test]
fn vex_scalar_memory_moves_use_scalar_width_and_clear_upper_xmm_on_load() {
    for (code, width) in [
        (&[0xc5, 0xfa, 0x10, 0x00][..], 4usize), // vmovss xmm0, m32
        (&[0xc5, 0xfb, 0x10, 0x00][..], 8usize), // vmovsd xmm0, m64
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = DATA;
        state.sse.as_mut().unwrap().xmm[0] = [0xaa; 16];
        let mut memory = FpReadTraceMemory::new(code, None);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
        assert_eq!(memory.reads, [(DATA, width)]);
        assert_eq!(
            &state.sse.as_ref().unwrap().xmm[0][width..],
            &[0; 16][..16 - width]
        );
        assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
    }

    for (code, width) in [
        (&[0xc5, 0xfa, 0x11, 0x08][..], 4usize), // vmovss m32, xmm1
        (&[0xc5, 0xfb, 0x11, 0x08][..], 8usize), // vmovsd m64, xmm1
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = DATA;
        state.sse.as_mut().unwrap().xmm[1] = [0x5a; 16];
        let before_sse = state.sse.clone();
        let mut memory = Ram::new(CODE, code);
        memory.fill(DATA, &[0xcc; 10]);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
        assert_eq!(
            &memory.bytes[DATA as usize..DATA as usize + width],
            &[0x5a; 16][..width]
        );
        assert_eq!(memory.bytes[DATA as usize + width], 0xcc);
        assert_eq!(state.sse, before_sse);
    }

    for (code, width) in [
        (&[0xc5, 0xf2, 0x11, 0xc2][..], 4usize), // vmovss xmm2, xmm1, xmm0
        (&[0xc5, 0xf3, 0x11, 0xc2][..], 8usize), // vmovsd xmm2, xmm1, xmm0
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        {
            let sse = state.sse.as_mut().unwrap();
            sse.xmm[0] = [0x22; 16];
            sse.xmm[1] = [0x11; 16];
        }
        let mut memory = Ram::new(CODE, code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        let result = &state.sse.as_ref().unwrap().xmm[2];
        assert_eq!(&result[..width], &[0x22; 16][..width]);
        assert_eq!(&result[width..], &[0x11; 16][..16 - width]);
        assert_eq!(state.sse.as_ref().unwrap().ymm_hi[2], [0; 16]);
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
            matches!(
                long_decode::decode(&mut Ram::new(CODE, code), CODE, AccessContext::default()),
                Err(long_decode::DecodeError::Invalid { .. })
            ),
            "{code:02x?} must decode as architectural invalid"
        );
    }
    for code in [&[0xc4, 0xe0, 0x00][..], &[0xc4, 0xe4, 0x00][..]] {
        assert!(
            matches!(
                long_decode::decode(&mut Ram::new(CODE, code), CODE, AccessContext::default()),
                Err(long_decode::DecodeError::Invalid { .. })
            ),
            "invalid C4 map {code:02x?} must decode as architectural invalid"
        );
    }
    let valid = [0xc4, 0xe2, 0x7d, 0x18, 0xc2]; // vbroadcastss ymm0, xmm2, reserved vvvv
    assert!(
        long_decode::decode(&mut Ram::new(CODE, &valid), CODE, AccessContext::default()).is_ok()
    );
}

#[test]
fn a7_2c_vmovmskps_pd_extract_lane_signs_for_both_widths_and_wig_values() {
    use od_isa::long_decode::VexCrossKind as Kind;

    // C4 extends ModRM.reg to R9D and ModRM.r/m to YMM10/XMM10. VEX.vvvv is
    // reserved=1111b. WIG, L selects the number of sign bits, and pp selects PS/PD.
    for (kind, pp, element_bytes) in [(Kind::Movmskps, 0u8, 4usize), (Kind::Movmskpd, 1u8, 8usize)]
    {
        for wide in [false, true] {
            for w in [false, true] {
                let p1 = (u8::from(w) << 7) | 0x78 | (u8::from(wide) << 2) | pp;
                let code = [0xc4, 0x41, p1, 0x50, 0xca];
                let decoded =
                    long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                        .unwrap_or_else(|error| panic!("{code:02x?}: {error:?}"));
                assert!(matches!(
                    decoded.operation,
                    Operation::VexCross {
                        kind: actual,
                        bits,
                        destination: 9,
                        source: Sse3Source::Register(10),
                        src1: 0,
                        ..
                    } if actual == kind && bits == if wide { 256 } else { 128 }
                ));

                let lanes = if wide {
                    32 / element_bytes
                } else {
                    16 / element_bytes
                };
                // Distinct sign patterns in the low and high 128-bit lanes catch
                // byte-wise extraction, wrong element width and lost YMM-high data.
                let expected = if element_bytes == 4 {
                    if wide { 0b1010_0101u64 } else { 0b1001u64 }
                } else if wide {
                    0b1010u64
                } else {
                    0b10u64
                };
                let mut state = state_with(0);
                state.xcr0 = Some(0b110);
                state.gpr[Register::R9 as usize] = u64::MAX;
                state.rflags = 0x8d5 | (1 << 21);
                let original_flags = state.rflags;
                let mut source = [0u8; 32];
                for lane in 0..lanes {
                    let sign = ((expected >> lane) & 1) as u8;
                    let element = &mut source[lane * element_bytes..(lane + 1) * element_bytes];
                    // Only the architectural top byte carries the chosen sign;
                    // all earlier bytes deliberately have the opposite MSB.
                    element.fill(if sign == 1 { 0x7f } else { 0x80 });
                    element[element_bytes - 1] = if sign == 1 { 0x80 } else { 0x7f };
                }
                {
                    let sse = state.sse.as_mut().unwrap();
                    sse.xmm[10].copy_from_slice(&source[..16]);
                    sse.ymm_hi[10].copy_from_slice(&source[16..]);
                    sse.mxcsr = 0x1f35;
                }
                let before_sse = state.sse.clone();
                let mut memory = Ram::new(CODE, &code);
                let outcome =
                    execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
                assert!(
                    matches!(outcome, StepOutcome::Advanced),
                    "{code:02x?}: {outcome:?}"
                );
                assert_eq!(state.gpr[Register::R9 as usize], expected, "{code:02x?}");
                assert_eq!(state.rflags, original_flags);
                assert_eq!(
                    state.sse, before_sse,
                    "VMOVMSK must not alter vector/MXCSR state"
                );
                assert_eq!(state.rip, CODE + code.len() as u64);
            }
        }
    }
}

#[test]
fn a7_2c_vmovmsk_invalid_fields_and_missing_xcr0_fault_before_commit() {
    let invalid = [
        &[0xc4, 0xe1, 0x78, 0x50, 0xc1][..], // valid PS encoding; baseline below
        &[0xc4, 0xe1, 0x79, 0x50, 0xc1][..], // valid PD encoding; baseline below
        &[0xc4, 0xe1, 0x70, 0x50, 0xc1][..], // reserved vvvv is not 1111b
        &[0xc4, 0xe1, 0x7a, 0x50, 0xc1][..], // pp=F3 has no VMOVMSK form
        &[0xc4, 0xe1, 0x7b, 0x50, 0xc1][..], // pp=F2 has no VMOVMSK form
        &[0xc4, 0xe1, 0x78, 0x50, 0x01][..], // ModRM.mod!=3 is invalid/no memory form
    ];
    for code in invalid.iter().skip(2) {
        assert!(
            matches!(
                long_decode::decode(&mut Ram::new(CODE, code), CODE, AccessContext::default()),
                Err(long_decode::DecodeError::Invalid { .. })
            ),
            "{code:02x?} must decode as #UD"
        );
    }
    for code in [invalid[0], invalid[1]] {
        assert!(
            long_decode::decode(&mut Ram::new(CODE, code), CODE, AccessContext::default()).is_ok()
        );
    }

    let code = invalid[5];
    let mut state = state_with(0);
    state.xcr0 = Some(0b110);
    state.rip = CODE;
    state.gpr[Register::Rax as usize] = 0xdead_beef_dead_beef;
    let before = state.clone();
    let mut memory = VexAdmissionMemory::new(code);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
    assert!(memory.reads.is_empty());
    assert!(memory.writes.is_empty());
    assert_eq!(state, before);

    // VEX.256 requires both XCR0.SSE and XCR0.YMM. The gate runs before any
    // source access or GPR/RIP commit.
    let gate_code = [0xc4, 0xe1, 0x7c, 0x50, 0xc1]; // VMOVMSKPS rax, ymm1
    for xcr0 in [Some(0b001), Some(0b011)] {
        let mut gated = state_with(0);
        gated.xcr0 = xcr0;
        gated.rip = CODE;
        gated.gpr[Register::Rax as usize] = u64::MAX;
        let before = gated.clone();
        let mut trace = VexAdmissionMemory::new(&gate_code);
        let outcome = execute::step(&mut gated, &mut trace, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
        assert!(trace.reads.is_empty());
        assert!(trace.writes.is_empty());
        assert_eq!(gated, before);
    }
}

#[test]
fn a7_2c_perm2f128_exhausts_selectors_and_zero_overrides() {
    for immediate in 0u8..=255 {
        let code = [0xc4, 0xe3, 0x75, 0x06, 0xc2, immediate];
        let mut state = state_with(CR4_OSXSAVE);
        state.rflags = 0x8d7;
        state.sse.as_mut().unwrap().mxcsr = 0x3f80;
        let sse = state.sse.as_mut().unwrap();
        sse.xmm[1] = [0x11; 16];
        sse.ymm_hi[1] = [0x12; 16];
        sse.xmm[2] = [0x21; 16];
        sse.ymm_hi[2] = [0x22; 16];
        let mut memory = Ram::new(CODE, &code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Advanced),
            "{code:02x?}: {outcome:?}"
        );
        let low = if immediate & 0x08 != 0 {
            [0; 16]
        } else {
            match immediate & 3 {
                0 => [0x11; 16],
                1 => [0x12; 16],
                2 => [0x21; 16],
                _ => [0x22; 16],
            }
        };
        let high = if immediate & 0x80 != 0 {
            [0; 16]
        } else {
            match (immediate >> 4) & 3 {
                0 => [0x11; 16],
                1 => [0x12; 16],
                2 => [0x21; 16],
                _ => [0x22; 16],
            }
        };
        let sse = state.sse.as_ref().unwrap();
        assert_eq!(
            sse.xmm[0], low,
            "low selector/zero override {immediate:02x}"
        );
        assert_eq!(
            sse.ymm_hi[0], high,
            "high selector/zero override {immediate:02x}"
        );
        assert_eq!(state.rflags, 0x8d7);
        assert_eq!(sse.mxcsr, 0x3f80);
    }

    // Alias destination with src1 while the other input stays distinct.
    let code = [0xc4, 0xe3, 0x75, 0x06, 0xca, 0x21];
    let mut state = state_with(CR4_OSXSAVE);
    let sse = state.sse.as_mut().unwrap();
    sse.xmm[1] = [0x11; 16];
    sse.ymm_hi[1] = [0x12; 16];
    sse.xmm[2] = [0x21; 16];
    sse.ymm_hi[2] = [0x22; 16];
    let mut memory = Ram::new(CODE, &code);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(state.sse.as_ref().unwrap().xmm[1], [0x12; 16]);
    assert_eq!(state.sse.as_ref().unwrap().ymm_hi[1], [0x21; 16]);
}

#[test]
fn a7_2c_insert_extract_f128_exhaust_imm_and_preserve_store_semantics() {
    for immediate in 0u8..=255 {
        let insert = [0xc4, 0xe3, 0x75, 0x18, 0xc2, immediate];
        let mut state = state_with(CR4_OSXSAVE);
        let sse = state.sse.as_mut().unwrap();
        sse.xmm[1] = [0x11; 16];
        sse.ymm_hi[1] = [0x12; 16];
        sse.xmm[2] = [0x21; 16];
        let mut memory = Ram::new(CODE, &insert);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Advanced),
            "{insert:02x?}: {outcome:?}"
        );
        let sse = state.sse.as_ref().unwrap();
        if immediate & 1 == 0 {
            assert_eq!(sse.xmm[0], [0x21; 16]);
            assert_eq!(sse.ymm_hi[0], [0x12; 16]);
        } else {
            assert_eq!(sse.xmm[0], [0x11; 16]);
            assert_eq!(sse.ymm_hi[0], [0x21; 16]);
        }

        let extract = [0xc4, 0xe3, 0x7d, 0x19, 0xca, immediate];
        let mut state = state_with(CR4_OSXSAVE);
        state.sse.as_mut().unwrap().xmm[1] = [0x31; 16];
        state.sse.as_mut().unwrap().ymm_hi[1] = [0x32; 16];
        let mut memory = Ram::new(CODE, &extract);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Advanced),
            "{extract:02x?}: {outcome:?}"
        );
        let sse = state.sse.as_ref().unwrap();
        assert_eq!(
            sse.xmm[2],
            if immediate & 1 == 0 {
                [0x31; 16]
            } else {
                [0x32; 16]
            }
        );
        assert_eq!(
            sse.ymm_hi[2], [0; 16],
            "extract register dest zeroes YMM high"
        );
    }

    // VINSERTF128 m128 source is unaligned and has an exact 16-byte read.
    let code = [0xc4, 0xe3, 0x75, 0x18, 0x00, 0x01];
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rax as usize] = DATA + 1;
    state.sse.as_mut().unwrap().xmm[1] = [0x11; 16];
    state.sse.as_mut().unwrap().ymm_hi[1] = [0x12; 16];
    let mut memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data: vec![0; 64],
        reads: Vec::new(),
        fail_at: None,
    };
    memory.data[1..17].fill(0x31);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(memory.reads, vec![(DATA + 1, 16)]);
    assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0x31; 16]);

    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rax as usize] = DATA;
    state.sse.as_mut().unwrap().xmm[1] = [0x11; 16];
    state.sse.as_mut().unwrap().ymm_hi[1] = [0x12; 16];
    let before = state.clone();
    let mut memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data: vec![0; 64],
        reads: Vec::new(),
        fail_at: Some(DATA + 15),
    };
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 14));
    assert_eq!(memory.reads, vec![(DATA, 16)]);
    assert_eq!(
        state, before,
        "m128 INSERT #PF must not commit destination or RIP"
    );

    // VINSERTF128 permits the destination to alias the r/m register source.
    let code = [0xc4, 0xe3, 0x75, 0x18, 0xd2, 0x01];
    let mut state = state_with(CR4_OSXSAVE);
    state.sse.as_mut().unwrap().xmm[1] = [0x11; 16];
    state.sse.as_mut().unwrap().ymm_hi[1] = [0x12; 16];
    state.sse.as_mut().unwrap().xmm[2] = [0x21; 16];
    let mut memory = Ram::new(CODE, &code);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(state.sse.as_ref().unwrap().xmm[2], [0x11; 16]);
    assert_eq!(state.sse.as_ref().unwrap().ymm_hi[2], [0x21; 16]);

    // VPERM2F128 m256 succeeds unaligned with exact operand bytes.
    let code = [0xc4, 0xe3, 0x75, 0x06, 0x00, 0x21];
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rax as usize] = DATA + 1;
    state.sse.as_mut().unwrap().xmm[1] = [0x11; 16];
    state.sse.as_mut().unwrap().ymm_hi[1] = [0x12; 16];
    let mut memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data: vec![0; 64],
        reads: Vec::new(),
        fail_at: None,
    };
    memory.data[1..17].fill(0x31);
    memory.data[17..33].fill(0x32);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(memory.reads, vec![(DATA + 1, 16), (DATA + 17, 16)]);
    assert_eq!(state.sse.as_ref().unwrap().xmm[0], [0x12; 16]);
    assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0x31; 16]);

    // VPERM2F128 m256 source reads exactly the YMM operand, in two 16-byte
    // guest-memory chunks; a second-half #PF commits neither output nor RIP.
    let code = [0xc4, 0xe3, 0x75, 0x06, 0x00, 0x21];
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rax as usize] = DATA + 1;
    state.sse.as_mut().unwrap().xmm[0] = [0xa5; 16];
    state.sse.as_mut().unwrap().ymm_hi[0] = [0x5a; 16];
    let before = state.clone();
    let mut memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data: vec![0; 64],
        reads: Vec::new(),
        fail_at: Some(DATA + 1 + 31),
    };
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 14));
    assert_eq!(memory.reads, vec![(DATA + 1, 16), (DATA + 17, 16)]);
    assert_eq!(state, before, "m256 #PF must not commit destination or RIP");

    // VEXTRACTF128 store never reads and commits exactly m128; a faulting store
    // leaves RIP unchanged and reports the write fault.
    let code = [0xc4, 0xe3, 0x7d, 0x19, 0x08, 0x01];
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rax as usize] = DATA + 1;
    state.sse.as_mut().unwrap().ymm_hi[1] = [0x42; 16];
    let mut memory = WriteOnlyMem(Ram::new(CODE, &code));
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(
        &memory.0.bytes[DATA as usize + 1..DATA as usize + 17],
        &[0x42; 16]
    );

    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rax as usize] = DATA + 1;
    state.sse.as_mut().unwrap().ymm_hi[1] = [0x42; 16];
    let before = state.clone();
    let mut memory = FaultingWriteMemory {
        code: code.to_vec(),
        writes: Vec::new(),
        fault_at: DATA + 1,
    };
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 14));
    assert_eq!(memory.writes, vec![(DATA + 1, 16)]);
    assert_eq!(state, before, "extract store #PF must not advance RIP");
}

#[test]
fn a7_2c_f128_forms_reject_invalid_prefixes_before_data_access() {
    let invalid: [&[u8]; 10] = [
        &[0xc4, 0xe3, 0x71, 0x06, 0x00, 0x21], // PERM2F128 L=0
        &[0xc4, 0xe3, 0xf5, 0x06, 0x00, 0x21], // PERM2F128 W=1
        &[0xc4, 0xe3, 0x71, 0x18, 0x00, 0x01], // INSERTF128 L=0
        &[0xc4, 0xe3, 0xf5, 0x18, 0x00, 0x01], // INSERTF128 W=1
        &[0xc4, 0xe3, 0x79, 0x19, 0x08, 0x01], // EXTRACTF128 L=0
        &[0xc4, 0xe3, 0xfd, 0x19, 0x08, 0x01], // EXTRACTF128 W=1
        &[0xc4, 0xe3, 0x76, 0x06, 0x00, 0x21], // PERM2F128 pp=F3
        &[0xc4, 0xe3, 0x77, 0x18, 0x00, 0x01], // INSERTF128 pp=F2
        &[0xc4, 0xe3, 0x7a, 0x19, 0x08, 0x01], // EXTRACTF128 pp=F3
        &[0xc4, 0xe3, 0x75, 0x19, 0x08, 0x01], // EXTRACTF128 vvvv != 1111
    ];
    for code in invalid {
        assert!(
            matches!(
                long_decode::decode(&mut Ram::new(CODE, code), CODE, AccessContext::default()),
                Err(long_decode::DecodeError::Invalid { .. })
            ),
            "{code:02x?} must be Invalid/#UD"
        );
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = u64::MAX;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6),
            "{code:02x?}: {outcome:?}"
        );
        assert_eq!(state, before, "{code:02x?}: invalid form changed state");
        assert!(
            memory.reads.is_empty(),
            "{code:02x?}: invalid form read data"
        );
        assert!(
            memory.writes.is_empty(),
            "{code:02x?}: invalid form wrote data"
        );
    }
}

#[test]
fn a7_2c_f128_forms_use_vex_r_b_extended_registers() {
    // R and B are both extended: destination/source registers are 8/9/10.
    let perm2 = [0xc4, 0x03, 0x35, 0x06, 0xc2, 0x21];
    let mut state = state_with(CR4_OSXSAVE);
    let sse = state.sse.as_mut().unwrap();
    sse.xmm[9] = [0x11; 16];
    sse.ymm_hi[9] = [0x12; 16];
    sse.xmm[10] = [0x21; 16];
    sse.ymm_hi[10] = [0x22; 16];
    let mut memory = Ram::new(CODE, &perm2);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(state.sse.as_ref().unwrap().xmm[8], [0x12; 16]);
    assert_eq!(state.sse.as_ref().unwrap().ymm_hi[8], [0x21; 16]);

    let insert = [0xc4, 0x03, 0x35, 0x18, 0xc2, 0x01];
    let mut state = state_with(CR4_OSXSAVE);
    let sse = state.sse.as_mut().unwrap();
    sse.xmm[9] = [0x31; 16];
    sse.ymm_hi[9] = [0x32; 16];
    sse.xmm[10] = [0x41; 16];
    let mut memory = Ram::new(CODE, &insert);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(state.sse.as_ref().unwrap().xmm[8], [0x31; 16]);
    assert_eq!(state.sse.as_ref().unwrap().ymm_hi[8], [0x41; 16]);

    let extract = [0xc4, 0x03, 0x7d, 0x19, 0xd1, 0x01];
    let mut state = state_with(CR4_OSXSAVE);
    state.sse.as_mut().unwrap().xmm[10] = [0x51; 16];
    state.sse.as_mut().unwrap().ymm_hi[10] = [0x52; 16];
    let mut memory = Ram::new(CODE, &extract);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(state.sse.as_ref().unwrap().xmm[9], [0x52; 16]);
    assert_eq!(state.sse.as_ref().unwrap().ymm_hi[9], [0; 16]);
}

#[test]
fn a7_2c_vmaskmov_ps_pd_load_store_matrix_is_sparse_and_lane_exact() {
    for (opcode, element_bytes, is_load) in [
        (0x2c, 4usize, true),
        (0x2d, 8usize, true),
        (0x2e, 4usize, false),
        (0x2f, 8usize, false),
    ] {
        for wide in [false, true] {
            let bits = if wide { 256 } else { 128 };
            let lane_count = bits as usize / 8 / element_bytes;
            let p1 = 0x71 | if wide { 0x04 } else { 0 };
            let code = [0xc4, 0xe2, p1, opcode, 0x00]; // mask xmm1/ymm1, [rax]
            let mut state = state_with(CR4_OSXSAVE);
            state.gpr[Register::Rax as usize] = DATA + 1; // deliberately unaligned
            let sse = state.sse.as_mut().unwrap();
            sse.xmm[0] = [0xa5; 16];
            sse.ymm_hi[0] = [0xb6; 16];
            for lane in 0..lane_count {
                let start = lane * element_bytes;
                // Sign controls activity; vary every other mask bit independently.
                let active = lane % 2 == 0;
                let non_sign = (lane as u8).wrapping_mul(19) | 1;
                if start < 16 {
                    sse.xmm[1][start..start + element_bytes].fill(non_sign);
                    sse.xmm[1][start + element_bytes - 1] =
                        (non_sign & 0x7f) | if active { 0x80 } else { 0 };
                    sse.xmm[0][start..start + element_bytes].fill(0x40 + lane as u8);
                } else {
                    let lane_offset = start - 16;
                    sse.ymm_hi[1][lane_offset..lane_offset + element_bytes].fill(non_sign);
                    sse.ymm_hi[1][lane_offset + element_bytes - 1] =
                        (non_sign & 0x7f) | if active { 0x80 } else { 0 };
                    sse.ymm_hi[0][lane_offset..lane_offset + element_bytes].fill(0x60 + lane as u8);
                }
            }
            let mask = if wide {
                [sse.xmm[1], sse.ymm_hi[1]].concat()
            } else {
                sse.xmm[1].to_vec()
            };
            let source = if wide {
                [sse.xmm[0], sse.ymm_hi[0]].concat()
            } else {
                sse.xmm[0].to_vec()
            };
            let mut memory = MaskMoveTraceMemory::new(&code, DATA, 0x2000, None);
            for byte in 0..32 {
                memory.data[1 + byte] = 0x10 + byte as u8;
            }
            let original = memory.data.clone();
            let before_xmm = sse.xmm[0];
            let before_hi = sse.ymm_hi[0];
            let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
            assert!(
                matches!(outcome, StepOutcome::Advanced),
                "{code:02x?}: {outcome:?}"
            );
            let mut expected_accesses = Vec::new();
            let mut expected_data = original.clone();
            let mut expected_loaded = vec![0; bits as usize / 8];
            for lane in 0..lane_count {
                let start = lane * element_bytes;
                let active = mask[start + element_bytes - 1] & 0x80 != 0;
                if !active {
                    continue;
                }
                let address = DATA + 1 + start as u64;
                expected_accesses.push((address, element_bytes));
                if is_load {
                    expected_loaded[start..start + element_bytes]
                        .copy_from_slice(&original[1 + start..1 + start + element_bytes]);
                } else {
                    expected_data[1 + start..1 + start + element_bytes]
                        .copy_from_slice(&source[start..start + element_bytes]);
                }
            }
            if is_load {
                assert_eq!(memory.reads, expected_accesses, "{code:02x?}");
                assert!(memory.writes.is_empty(), "{code:02x?}");
                let sse = state.sse.as_ref().unwrap();
                assert_eq!(&sse.xmm[0][..], &expected_loaded[..16], "{code:02x?}");
                assert_eq!(
                    sse.ymm_hi[0],
                    if wide {
                        expected_loaded[16..32].try_into().unwrap()
                    } else {
                        [0; 16]
                    },
                    "{code:02x?}"
                );
                assert_ne!(
                    sse.xmm[0], before_xmm,
                    "fixture should change loaded result"
                );
                if wide {
                    assert_ne!(sse.ymm_hi[0], before_hi);
                }
            } else {
                assert!(memory.reads.is_empty(), "{code:02x?}");
                assert_eq!(memory.writes, expected_accesses, "{code:02x?}");
                assert_eq!(memory.data, expected_data, "inactive store lanes changed");
                let sse = state.sse.as_ref().unwrap();
                assert_eq!(sse.xmm[0], before_xmm);
                assert_eq!(sse.ymm_hi[0], before_hi);
            }
            assert_eq!(state.rip, CODE + code.len() as u64);
        }
    }
}

#[test]
fn a7_2c_vmaskmov_zero_and_inactive_page_lanes_do_not_access_memory() {
    for (opcode, element_bytes, is_store) in [
        (0x2c, 4usize, false),
        (0x2d, 8usize, false),
        (0x2e, 4usize, true),
        (0x2f, 8usize, true),
    ] {
        for wide in [false, true] {
            let p1 = 0x71 | if wide { 0x04 } else { 0 };
            let code = [0xc4, 0xe2, p1, opcode, 0x00];
            // A canonical address that the backend treats as unmapped must be
            // irrelevant when every mask sign bit is clear.
            let mut state = state_with(CR4_OSXSAVE);
            state.gpr[Register::Rax as usize] = 0xffff_ffff_ffff_f000;
            state.sse.as_mut().unwrap().xmm[1] = [0x01; 16];
            state.sse.as_mut().unwrap().ymm_hi[1] = [0x7f; 16];
            let before = state.clone();
            let mut memory =
                MaskMoveTraceMemory::new(&code, DATA, 0x2000, Some(0xffff_ffff_ffff_f000));
            let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
            assert!(
                matches!(outcome, StepOutcome::Advanced),
                "{code:02x?}: {outcome:?}"
            );
            assert!(memory.reads.is_empty());
            assert!(memory.writes.is_empty());
            if is_store {
                let mut expected = before.clone();
                expected.rip = CODE + code.len() as u64;
                assert_eq!(state, expected, "{code:02x?}");
            } else {
                assert_eq!(state.sse.as_ref().unwrap().xmm[0], [0; 16]);
                assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
            }

            // Lane zero is mapped and selected; the next lane begins at the
            // inaccessible page. The inactive lane must neither fault nor be
            // sent to the memory backend.
            let mut boundary = state_with(CR4_OSXSAVE);
            let base = DATA + 0x1000 - element_bytes as u64;
            boundary.gpr[Register::Rax as usize] = base;
            let sse = boundary.sse.as_mut().unwrap();
            sse.xmm[1] = [0; 16];
            sse.ymm_hi[1] = [0; 16];
            sse.xmm[1][element_bytes - 1] = 0x80;
            let mut memory = MaskMoveTraceMemory::new(&code, DATA, 0x2000, Some(DATA + 0x1000));
            let outcome =
                execute::step(&mut boundary, &mut memory, AccessContext::default()).unwrap();
            assert!(
                matches!(outcome, StepOutcome::Advanced),
                "{code:02x?}: {outcome:?}"
            );
            assert_eq!(memory.reads.len() + memory.writes.len(), 1, "{code:02x?}");
            assert_eq!(
                if is_store {
                    &memory.writes
                } else {
                    &memory.reads
                },
                &[(base, element_bytes)],
                "{code:02x?}"
            );
        }
    }
}

#[test]
fn a7_2c_vmaskmov_active_faults_preserve_load_destination_and_store_offlanes() {
    for (opcode, element_bytes, is_store) in [
        (0x2c, 4usize, false),
        (0x2d, 8usize, false),
        (0x2e, 4usize, true),
        (0x2f, 8usize, true),
    ] {
        for wide in [false, true] {
            let bits = if wide { 256 } else { 128 };
            let lane_count = bits as usize / 8 / element_bytes;
            let target_lane = lane_count - 1;
            let p1 = 0x71 | if wide { 0x04 } else { 0 };
            let code = [0xc4, 0xe2, p1, opcode, 0x00];
            let mut state = state_with(CR4_OSXSAVE);
            state.gpr[Register::Rax as usize] = DATA;
            let sse = state.sse.as_mut().unwrap();
            sse.xmm[0] = [0x55; 16];
            sse.ymm_hi[0] = [0x66; 16];
            sse.xmm[1] = [0; 16];
            sse.ymm_hi[1] = [0; 16];
            if !is_store {
                sse.xmm[1][element_bytes - 1] = 0x80; // an earlier active load succeeds
            }
            let target_start = target_lane * element_bytes;
            if target_start < 16 {
                sse.xmm[1][target_start + element_bytes - 1] = 0x80;
            } else {
                sse.ymm_hi[1][target_start - 16 + element_bytes - 1] = 0x80;
            }
            let before_xmm = sse.xmm[0];
            let before_hi = sse.ymm_hi[0];
            let before_rip = state.rip;
            let before_state = state.clone();
            let fault_at = DATA + target_start as u64;
            let mut memory = MaskMoveTraceMemory::new(&code, DATA, 0x2000, Some(fault_at));
            memory.data.fill(0x31);
            let original = memory.data.clone();
            let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
            assert!(
                matches!(outcome, StepOutcome::Fault(ref fault)
                    if fault.vector == 14 && fault.linear_address == Some(fault_at)),
                "{code:02x?}: {outcome:?}"
            );
            assert_eq!(state.rip, before_rip, "faulting instruction advanced RIP");
            let sse = state.sse.as_ref().unwrap();
            assert_eq!(sse.xmm[0], before_xmm, "fault changed XMM destination/data");
            assert_eq!(
                sse.ymm_hi[0], before_hi,
                "fault changed YMM destination/data"
            );
            if is_store {
                assert_eq!(memory.writes, vec![(fault_at, element_bytes)]);
                assert!(memory.reads.is_empty());
                for lane in 0..lane_count {
                    if lane == target_lane {
                        continue;
                    }
                    let start = lane * element_bytes;
                    assert_eq!(
                        &memory.data[start..start + element_bytes],
                        &original[start..start + element_bytes],
                        "inactive lane {lane} changed"
                    );
                }
            } else {
                assert_eq!(
                    memory.reads,
                    vec![(DATA, element_bytes), (fault_at, element_bytes)]
                );
                assert!(memory.writes.is_empty());
                assert_eq!(
                    state, before_state,
                    "later #PF committed earlier loaded lanes"
                );
            }
        }
    }
}

#[test]
fn a7_2c_vmaskmov_invalid_encodings_are_ud_before_memory_access() {
    for opcode in [0x2c, 0x2d, 0x2e, 0x2f] {
        for p1 in [0x70, 0x72, 0x73, 0xf1] {
            // pp != 66 or W=1
            let code = [0xc4, 0xe2, p1, opcode, 0x00];
            let mut state = state_with(CR4_OSXSAVE);
            state.gpr[Register::Rax as usize] = u64::MAX;
            let before = state.clone();
            let mut memory = VexAdmissionMemory::new(&code);
            let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
            assert!(
                matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6),
                "{code:02x?}: {outcome:?}"
            );
            assert_eq!(state, before, "{code:02x?}");
            assert!(memory.reads.is_empty());
            assert!(memory.writes.is_empty());
        }
        let code = [0xc4, 0xe2, 0x71, opcode, 0xc0]; // ModRM.r/m register, not memory
        let mut state = state_with(CR4_OSXSAVE);
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(&code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6),
            "{code:02x?}: {outcome:?}"
        );
        assert_eq!(state, before, "{code:02x?}");
        assert!(memory.reads.is_empty());
        assert!(memory.writes.is_empty());
    }
}

#[test]
fn a7_2c_vmaskmov_load_aliases_mask_and_uses_extended_registers() {
    let code = [0xc4, 0x42, 0x79, 0x2c, 0x00]; // VMASKMOVPS xmm8,[r8],xmm0
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::R8 as usize] = DATA;
    state.sse.as_mut().unwrap().xmm[0] = [0xff; 16];
    let mut memory = MaskMoveTraceMemory::new(&code, DATA, 0x100, None);
    for (index, byte) in memory.data.iter_mut().enumerate() {
        *byte = index as u8 ^ 0x9b;
    }
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(
        memory.reads,
        vec![(DATA, 4), (DATA + 4, 4), (DATA + 8, 4), (DATA + 12, 4)]
    );
    assert_eq!(&state.sse.as_ref().unwrap().xmm[8][..], &memory.data[..16]);
    assert_eq!(state.sse.as_ref().unwrap().ymm_hi[8], [0; 16]);

    // Destination and mask alias in the architectural encoding: snapshot the
    // old mask before committing the zero-filled/loaded destination.
    let code = [0xc4, 0xe2, 0x79, 0x2c, 0x00]; // xmm0 mask and destination
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rax as usize] = DATA;
    state.sse.as_mut().unwrap().xmm[0] = [0; 16];
    state.sse.as_mut().unwrap().xmm[0][3] = 0x80;
    let mut memory = MaskMoveTraceMemory::new(&code, DATA, 0x100, None);
    memory.data[..16].fill(0x42);
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    let mut expected = [0; 16];
    expected[0..4].fill(0x42);
    assert_eq!(state.sse.as_ref().unwrap().xmm[0], expected);

    // Store data and mask may name the same register. Each lane's sign bit
    // still comes from the original mask snapshot while the same bytes are
    // used as the lane's store data.
    let code = [0xc4, 0xe2, 0x79, 0x2e, 0x00];
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rax as usize] = DATA;
    let mut vector = [0x21; 16];
    for lane in 0..4 {
        vector[lane * 4 + 3] = 0x80 + lane as u8;
    }
    state.sse.as_mut().unwrap().xmm[0] = vector;
    let mut memory = MaskMoveTraceMemory::new(&code, DATA, 0x100, None);
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(
        memory.writes,
        vec![(DATA, 4), (DATA + 4, 4), (DATA + 8, 4), (DATA + 12, 4)]
    );
    assert_eq!(&memory.data[..16], &vector);
}

#[test]
fn a7_2c_vmaskmovdqu_wig_store_mask_and_unaligned_contract() {
    for w in [false, true] {
        let p1 = 0x79 | (u8::from(w) << 7); // pp=66, reserved vvvv, L=0; W is ignored
        let code = [0xc4, 0xe1, p1, 0xf7, 0xca]; // data xmm1, mask xmm2, implicit [rdi]
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rdi as usize] = DATA + 3;
        state.rflags |= 1 << 18; // CPL3 AC must not impose an alignment check for VEX MASKMOVDQU.
        let mut source = [0x20; 16];
        let mut mask = [0x01; 16];
        for lane in [1usize, 5, 15] {
            source[lane] = 0xa0 + lane as u8;
            mask[lane] = if lane & 1 == 0 { 0xff } else { 0x80 };
        }
        for lane in [0usize, 2, 4, 8, 10, 12] {
            mask[lane] = 0x7f; // sign bit clear although low bits are nonzero.
        }
        state.sse.as_mut().unwrap().xmm[1] = source;
        state.sse.as_mut().unwrap().xmm[2] = mask;
        let mut memory = MaskMoveTraceMemory::new(&code, DATA, 0x100, None);
        memory.data[..64].fill(0x55);
        let mut expected = memory.data.clone();
        for lane in 0..16 {
            if mask[lane] & 0x80 != 0 {
                expected[3 + lane] = source[lane];
            }
        }
        let mxcsr_before = state.sse.as_ref().unwrap().mxcsr;
        let flags_before = state.rflags;
        let context = AccessContext {
            privilege: od_isa::PrivilegeLevel::Ring3,
            ..AccessContext::default()
        };
        assert!(matches!(
            execute::step(&mut state, &mut memory, context).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(memory.reads, vec![(DATA + 3, 16)]);
        assert_eq!(memory.writes, vec![(DATA + 3, 16)]);
        assert_eq!(memory.data, expected);
        assert_eq!(state.sse.as_ref().unwrap().mxcsr, mxcsr_before);
        assert_eq!(state.rflags, flags_before);
    }
}

#[test]
fn a7_2c_vmaskmovdqu_zero_mask_writes_nothing_but_keeps_range_fault_model() {
    let code = [0xc4, 0xe1, 0x79, 0xf7, 0xca];
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rdi as usize] = DATA + 7;
    state.sse.as_mut().unwrap().xmm[2] = [0x7f; 16]; // no MSBs, varied low bits
    let mut memory = MaskMoveTraceMemory::new(&code, DATA, 0x100, None);
    memory.data.fill(0x5a);
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(memory.reads, vec![(DATA + 7, 16)]);
    assert!(memory.writes.is_empty());

    // Fault suppression for a zero mask is implementation-dependent. The
    // current full-span page-walk model can still fault but never writes.
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rdi as usize] = DATA;
    state.sse.as_mut().unwrap().xmm[2] = [0; 16];
    let mut memory = MaskMoveTraceMemory::new(&code, DATA, 0x100, Some(DATA + 9));
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault)
        if fault.vector == 14 && fault.error_code == Some(2)));
    assert_eq!(memory.reads, vec![(DATA, 16)]);
    assert!(memory.writes.is_empty());

    // A zero mask does not imply architectural fault suppression. This model
    // still checks the complete 16-byte implicit range before the no-write exit.
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rdi as usize] = 0x0000_7fff_ffff_fff8;
    state.sse.as_mut().unwrap().xmm[2] = [0; 16];
    let before = state.clone();
    let mut memory = VexAdmissionMemory::new(&code);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 13));
    assert_eq!(state, before);
    assert!(memory.reads.is_empty());
    assert!(memory.writes.is_empty());
}

#[test]
fn a7_2c_vmaskmovdqu_uses_edi_and_extended_registers() {
    // Leading 67 selects zero-extended EDI. High RDI bits must not participate.
    let code = [0x67, 0xc4, 0xe1, 0x79, 0xf7, 0xca];
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rdi as usize] = (0xdead_beef_u64 << 32) | (DATA + 3);
    state.sse.as_mut().unwrap().xmm[1] = [0x3c; 16];
    state.sse.as_mut().unwrap().xmm[2] = [0xff; 16];
    let mut memory = MaskMoveTraceMemory::new(&code, DATA, 0x100, None);
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(memory.writes, vec![(DATA + 3, 16)]);
    assert_eq!(&memory.data[3..19], &[0x3c; 16]);

    // R and B extend the two XMM register operands independently.
    let code = [0xc4, 0x41, 0x79, 0xf7, 0xc1]; // data xmm8, mask xmm9
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rdi as usize] = DATA;
    state.sse.as_mut().unwrap().xmm[8] = [0x66; 16];
    state.sse.as_mut().unwrap().xmm[9] = [0x80; 16];
    let mut memory = MaskMoveTraceMemory::new(&code, DATA, 0x100, None);
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(memory.writes, vec![(DATA, 16)]);
    assert_eq!(&memory.data[..16], &[0x66; 16]);
}

#[test]
fn a7_2c_vmaskmovdqu_gates_and_invalid_encodings_precede_memory() {
    let valid = [0xc4, 0xe1, 0xf9, 0xf7, 0xca]; // W=1 is a valid WIG encoding
    // The tracked public runner path supplies CR4.OSXSAVE=0; the shared
    // `vex_without_osxsave_is_ud` matrix also contains this exact valid VEX form.
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b001); // missing XCR0.SSE and XCR0.YMM
    state.gpr[Register::Rdi as usize] = 0x0000_7fff_ffff_fff8;
    let before = state.clone();
    let mut memory = VexAdmissionMemory::new(&valid);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
    assert_eq!(state, before);
    assert!(memory.reads.is_empty());
    assert!(memory.writes.is_empty());

    for code in [
        &[0xc4, 0xe1, 0x78, 0xf7, 0xca][..], // wrong pp=00
        &[0xc4, 0xe1, 0x7a, 0xf7, 0xca][..], // wrong pp=F3
        &[0xc4, 0xe1, 0x7b, 0xf7, 0xca][..], // wrong pp=F2
        &[0xc4, 0xe1, 0x7d, 0xf7, 0xca][..], // L=1
        &[0xc4, 0xe1, 0xfd, 0xf7, 0xca][..], // L=1, W=1, reserved vvvv
        &[0xc4, 0xe1, 0x71, 0xf7, 0xca][..], // reserved vvvv is not 1111b
        &[0xc4, 0xe1, 0x79, 0xf7, 0x08][..], // ModRM memory form is #UD
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rdi as usize] = 0x0000_7fff_ffff_fff8;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6),
            "{code:02x?}: {outcome:?}"
        );
        assert_eq!(state, before, "{code:02x?}");
        assert!(memory.reads.is_empty(), "{code:02x?}");
        assert!(memory.writes.is_empty(), "{code:02x?}");
    }
}

#[test]
fn a7_2d_vpshufb_vex128_controls_bytes_and_zeroes_upper() {
    let expected = |data: &[u8; 16], control: &[u8; 16]| {
        let mut out = [0u8; 16];
        for lane in 0..16 {
            out[lane] = if control[lane] & 0x80 != 0 {
                0
            } else {
                data[usize::from(control[lane] & 0x0f)]
            };
        }
        out
    };
    let mut data = [0u8; 16];
    for (lane, byte) in data.iter_mut().enumerate() {
        *byte = 0x20 + lane as u8;
    }
    // All low-nibble selectors appear with bit 7 clear and varying ignored
    // bits 6:4. The exhaustive byte loop below also tests each bit pattern.
    let control = [
        0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x08, 0x19, 0x2a, 0x3b, 0x4c, 0x5d, 0x6e,
        0x7f,
    ];
    let wanted = expected(&data, &control);

    for (code, expected_w) in [
        ([0xc4, 0xe2, 0x71, 0x00, 0xc2], false),
        ([0xc4, 0xe2, 0xf1, 0x00, 0xc2], true),
    ] {
        let decoded =
            long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                .expect("VPSHUFB VEX.128 decodes");
        assert_eq!(decoded.vex.unwrap().w, expected_w);
        assert!(matches!(
            decoded.operation,
            Operation::VexSsse3Int {
                kind: long_decode::Ssse3IntKind::Pshufb,
                destination: 0,
                src1: 1,
                source: Sse3Source::Register(2),
                ..
            }
        ));

        let mut state = state_with(CR4_OSXSAVE);
        state.sse.as_mut().unwrap().xmm[1] = data;
        state.sse.as_mut().unwrap().xmm[2] = control;
        state.sse.as_mut().unwrap().xmm[0] = [0x55; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0xaa; 16];
        let mut memory = Ram::new(CODE, &code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
        assert_eq!(state.sse.as_ref().unwrap().xmm[0], wanted);
        assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
    }

    // Both legal aliases use the input value before the destination is committed.
    for (code, destination, data_reg, control_reg) in [
        ([0xc4, 0xe2, 0x79, 0x00, 0xc2], 0, 0, 2), // dst aliases vvvv data
        ([0xc4, 0xe2, 0x71, 0x00, 0xc0], 0, 1, 0), // dst aliases r/m control
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        state.sse.as_mut().unwrap().xmm[data_reg] = data;
        state.sse.as_mut().unwrap().xmm[control_reg] = control;
        let mut memory = Ram::new(CODE, &code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
        assert_eq!(state.sse.as_ref().unwrap().xmm[destination], wanted);
    }

    // VEX.R/B extend the destination and the ModRM.r/m control source; vvvv
    // independently addresses the data register.
    let code = [0xc4, 0x42, 0x29, 0x00, 0xc1]; // xmm8,xmm10,xmm9
    let mut state = state_with(CR4_OSXSAVE);
    state.sse.as_mut().unwrap().xmm[10] = data;
    state.sse.as_mut().unwrap().xmm[9] = control;
    let mut memory = Ram::new(CODE, &code);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(state.sse.as_ref().unwrap().xmm[8], wanted);
    assert_eq!(state.sse.as_ref().unwrap().ymm_hi[8], [0; 16]);

    // Sweep every possible control byte independently to cover bit 7, ignored
    // bits 6:4, and all 16 active selectors (with distinct data bytes).
    for byte in 0u8..=u8::MAX {
        let mut state = state_with(CR4_OSXSAVE);
        let mut controls = [0u8; 16];
        controls[0] = byte;
        state.sse.as_mut().unwrap().xmm[1] = data;
        state.sse.as_mut().unwrap().xmm[2] = controls;
        let mut memory = Ram::new(CODE, &[0xc4, 0xe2, 0x71, 0x00, 0xc2]);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Advanced),
            "control={byte:#04x}"
        );
        let expected = if byte & 0x80 != 0 {
            0
        } else {
            data[usize::from(byte & 0x0f)]
        };
        assert_eq!(
            state.sse.as_ref().unwrap().xmm[0][0],
            expected,
            "control={byte:#04x}"
        );
    }
}

#[test]
fn a7_2e_vpshufb_vex256_is_lane_local_with_exact_memory_and_gates() {
    fn expected(data: &[u8; 32], control: &[u8; 32]) -> [u8; 32] {
        std::array::from_fn(|lane| {
            let control = control[lane];
            if control & 0x80 != 0 {
                0
            } else {
                let lane_base = lane & !15;
                data[lane_base + usize::from(control & 0x0f)]
            }
        })
    }

    let mut data = [0u8; 32];
    let mut control = [0u8; 32];
    for half in 0..2 {
        for lane in 0..16 {
            data[half * 16 + lane] = 0x20 + (half as u8) * 0x40 + lane as u8;
            let selector = if half == 0 { lane } else { 15 - lane } as u8;
            let ignored = ((lane * 3 + half * 5) as u8 & 0x07) << 4;
            let zero = if lane == 3 || lane == 12 { 0x80 } else { 0 };
            control[half * 16 + lane] = zero | ignored | selector;
        }
    }
    let wanted = expected(&data, &control);

    // Both W values decode the AVX2-width lane-local byte shuffle. VEX.vvvv
    // is the byte data and r/m is the control vector.
    for (w, p1) in [(false, 0x75), (true, 0xf5)] {
        let code = [0xc4, 0xe2, p1, 0x00, 0xc2]; // ymm0 = pshufb(ymm1, ymm2)
        let decoded =
            long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                .expect("VEX.256 VPSHUFB decodes");
        assert_eq!(decoded.vex.unwrap().w, w);
        assert!(matches!(
            decoded.operation,
            Operation::VexSsse3Int {
                kind: long_decode::Ssse3IntKind::Pshufb,
                destination: 0,
                src1: 1,
                source: Sse3Source::Register(2),
                immediate: 0
            }
        ));
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b111);
        state.rflags = 0x8d7;
        state.sse.as_mut().unwrap().xmm[1].copy_from_slice(&data[..16]);
        state.sse.as_mut().unwrap().ymm_hi[1].copy_from_slice(&data[16..]);
        state.sse.as_mut().unwrap().xmm[2].copy_from_slice(&control[..16]);
        state.sse.as_mut().unwrap().ymm_hi[2].copy_from_slice(&control[16..]);
        let flags = state.rflags;
        let mxcsr = state.sse.as_ref().unwrap().mxcsr;
        let mut memory = Ram::new(CODE, &code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        let mut actual = state.sse.as_ref().unwrap().xmm[0].to_vec();
        actual.extend_from_slice(&state.sse.as_ref().unwrap().ymm_hi[0]);
        assert_eq!(actual, wanted, "W={w}");
        assert_eq!(state.rflags, flags);
        assert_eq!(state.sse.as_ref().unwrap().mxcsr, mxcsr);
    }

    // Clear the zero-control bit once so every selector 0..15 is proven to
    // select a data byte in both 128-bit lanes; the main vector above separately
    // checks bit-7 zeroing in each lane.
    let mut active_control = control;
    active_control.iter_mut().for_each(|byte| *byte &= 0x7f);
    let active_wanted = expected(&data, &active_control);
    let code = [0xc4, 0xe2, 0x75, 0x00, 0xc2];
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b111);
    state.sse.as_mut().unwrap().xmm[1].copy_from_slice(&data[..16]);
    state.sse.as_mut().unwrap().ymm_hi[1].copy_from_slice(&data[16..]);
    state.sse.as_mut().unwrap().xmm[2].copy_from_slice(&active_control[..16]);
    state.sse.as_mut().unwrap().ymm_hi[2].copy_from_slice(&active_control[16..]);
    let mut memory = Ram::new(CODE, &code);
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    let mut actual = state.sse.as_ref().unwrap().xmm[0].to_vec();
    actual.extend_from_slice(&state.sse.as_ref().unwrap().ymm_hi[0]);
    assert_eq!(actual, active_wanted);

    // Aliasing either input still uses its original complete YMM value.
    for (code, destination, data_register, control_register) in [
        ([0xc4, 0xe2, 0x7d, 0x00, 0xc2], 0usize, 0usize, 2usize),
        ([0xc4, 0xe2, 0x75, 0x00, 0xc0], 0usize, 1usize, 0usize),
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b111);
        state.sse.as_mut().unwrap().xmm[data_register].copy_from_slice(&data[..16]);
        state.sse.as_mut().unwrap().ymm_hi[data_register].copy_from_slice(&data[16..]);
        state.sse.as_mut().unwrap().xmm[control_register].copy_from_slice(&control[..16]);
        state.sse.as_mut().unwrap().ymm_hi[control_register].copy_from_slice(&control[16..]);
        let mut memory = Ram::new(CODE, &code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        let mut actual = state.sse.as_ref().unwrap().xmm[destination].to_vec();
        actual.extend_from_slice(&state.sse.as_ref().unwrap().ymm_hi[destination]);
        assert_eq!(actual, wanted);
    }

    // VEX.R extends destination to YMM8; vvvv selects YMM10 data. VEX.X
    // extends the SIB index to R12, while VEX.B=0 selects RAX. The nonzero
    // index participates in the effective address and the read is exactly m256.
    let code = [0xc4, 0x22, 0x2d, 0x00, 0x04, 0x20]; // ymm8 = pshufb(ymm10, [rax+r12])
    let data_address = DATA + 3;
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b111);
    state.gpr[Register::Rax as usize] = data_address - 0x100;
    state.gpr[Register::R12 as usize] = 0x100;
    state.sse.as_mut().unwrap().xmm[10].copy_from_slice(&data[..16]);
    state.sse.as_mut().unwrap().ymm_hi[10].copy_from_slice(&data[16..]);
    let mut memory_data = vec![0; 0x1000];
    memory_data[3..35].copy_from_slice(&control);
    let mut memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data: memory_data,
        reads: Vec::new(),
        fail_at: None,
    };
    let flags = state.rflags;
    let mxcsr = state.sse.as_ref().unwrap().mxcsr;
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(
        memory.reads,
        vec![(data_address, 16), (data_address + 16, 16)]
    );
    let mut actual = state.sse.as_ref().unwrap().xmm[8].to_vec();
    actual.extend_from_slice(&state.sse.as_ref().unwrap().ymm_hi[8]);
    assert_eq!(actual, wanted);
    assert_eq!(state.rflags, flags);
    assert_eq!(state.sse.as_ref().unwrap().mxcsr, mxcsr);

    // A second-chunk fault preserves destination, both halves, and RIP.
    let code = [0xc4, 0xe2, 0x75, 0x00, 0x00]; // ymm0 = pshufb(ymm1, [rax])
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b111);
    state.gpr[Register::Rax as usize] = DATA + 3;
    state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
    state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
    state.sse.as_mut().unwrap().xmm[1].copy_from_slice(&data[..16]);
    state.sse.as_mut().unwrap().ymm_hi[1].copy_from_slice(&data[16..]);
    let before = state.clone();
    let mut memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data: vec![0; 0x100],
        reads: Vec::new(),
        fail_at: Some(DATA + 19),
    };
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault)
        if fault.vector == 14 && fault.error_code == Some(0) && fault.linear_address == Some(DATA + 19)));
    assert_eq!(memory.reads, vec![(DATA + 3, 16), (DATA + 19, 16)]);
    assert_eq!(state, before);

    // Wrong mandatory prefixes and missing SSE/YMM state reject before reading
    // the memory control operand. vvvv is deliberately live, never reserved.
    for code in [
        &[0xc4, 0xe2, 0x74, 0x00, 0x00][..], // pp=00
        &[0xc4, 0xe2, 0x76, 0x00, 0x00][..], // pp=F3
        &[0xc4, 0xe2, 0x77, 0x00, 0x00][..], // pp=F2
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b111);
        state.gpr[Register::Rax as usize] = DATA;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Fault(ref fault) if fault.vector == 6
        ));
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());
        assert!(memory.writes.is_empty());
    }
    for xcr0 in [0b101, 0b011] {
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(xcr0);
        state.gpr[Register::Rax as usize] = DATA;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(&code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Fault(ref fault) if fault.vector == 6
        ));
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());
        assert!(memory.writes.is_empty());
    }
}

#[test]
fn a7_2d_vpshufb_reads_unaligned_m128_once_and_faults_before_commit() {
    let code = [0xc4, 0xe2, 0x71, 0x00, 0x00]; // VPSHUFB xmm0,xmm1,[rax]
    let controls = [
        0x0f, 0x1e, 0x2d, 0x3c, 0x4b, 0x5a, 0x69, 0x78, 0x87, 0x96, 0xa5, 0xb4, 0xc3, 0xd2, 0xe1,
        0xf0,
    ];
    let mut bytes = [0u8; 16];
    for (lane, byte) in bytes.iter_mut().enumerate() {
        *byte = 0x40 + lane as u8;
    }

    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rax as usize] = DATA + 3;
    state.sse.as_mut().unwrap().xmm[1] = bytes;
    state.sse.as_mut().unwrap().xmm[0] = [0xaa; 16];
    state.sse.as_mut().unwrap().ymm_hi[0] = [0xbb; 16];
    let mut memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data: vec![0; 0x100],
        reads: Vec::new(),
        fail_at: None,
    };
    let data_start = (DATA + 3 - DATA) as usize;
    memory.data[data_start..data_start + 16].copy_from_slice(&controls);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(memory.reads, vec![(DATA + 3, 16)]);
    let wanted: [u8; 16] = std::array::from_fn(|lane| {
        if controls[lane] & 0x80 != 0 {
            0
        } else {
            bytes[usize::from(controls[lane] & 0x0f)]
        }
    });
    assert_eq!(state.sse.as_ref().unwrap().xmm[0], wanted);
    assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);

    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rax as usize] = DATA + 3;
    state.sse.as_mut().unwrap().xmm[1] = bytes;
    state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
    state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
    let before = state.clone();
    let mut memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data: vec![0; 0x100],
        reads: Vec::new(),
        fail_at: Some(DATA + 11),
    };
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault)
        if fault.vector == 14 && fault.error_code == Some(0) && fault.linear_address == Some(DATA + 11)));
    assert_eq!(memory.reads, vec![(DATA + 3, 16)]);
    assert_eq!(state, before);
}

#[test]
fn a7_2d_vphadd_vphsub_vex128_all_forms_keep_source_order_and_wig() {
    use long_decode::Ssse3IntKind as Kind;

    fn words(values: [i16; 8]) -> [u8; 16] {
        let mut bytes = [0u8; 16];
        for (index, value) in values.into_iter().enumerate() {
            bytes[index * 2..index * 2 + 2].copy_from_slice(&value.to_le_bytes());
        }
        bytes
    }

    fn dwords(values: [i32; 4]) -> [u8; 16] {
        let mut bytes = [0u8; 16];
        for (index, value) in values.into_iter().enumerate() {
            bytes[index * 4..index * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        bytes
    }

    fn expected(kind: Kind, first: [u8; 16], second: [u8; 16]) -> [u8; 16] {
        let mut out = [0u8; 16];
        match kind {
            Kind::Phaddw | Kind::Phsubw | Kind::Phaddsw | Kind::Phsubsw => {
                let read = |bytes: &[u8; 16], index: usize| {
                    i16::from_le_bytes([bytes[index * 2], bytes[index * 2 + 1]])
                };
                let add = matches!(kind, Kind::Phaddw | Kind::Phaddsw);
                let saturating = matches!(kind, Kind::Phaddsw | Kind::Phsubsw);
                for lane in 0..8 {
                    let operand = if lane < 4 { &first } else { &second };
                    let pair = lane % 4;
                    let a = i32::from(read(operand, pair * 2));
                    let b = i32::from(read(operand, pair * 2 + 1));
                    let value = if add { a + b } else { a - b };
                    let result = if saturating {
                        value.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16
                    } else {
                        value as i16
                    };
                    out[lane * 2..lane * 2 + 2].copy_from_slice(&result.to_le_bytes());
                }
            }
            Kind::Phaddd | Kind::Phsubd => {
                let read = |bytes: &[u8; 16], index: usize| {
                    i32::from_le_bytes(bytes[index * 4..index * 4 + 4].try_into().unwrap())
                };
                let add = kind == Kind::Phaddd;
                for lane in 0..4 {
                    let operand = if lane < 2 { &first } else { &second };
                    let pair = lane % 2;
                    let a = read(operand, pair * 2);
                    let b = read(operand, pair * 2 + 1);
                    let result = if add {
                        a.wrapping_add(b)
                    } else {
                        a.wrapping_sub(b)
                    };
                    out[lane * 4..lane * 4 + 4].copy_from_slice(&result.to_le_bytes());
                }
            }
            _ => unreachable!("only horizontal forms are in this test"),
        }
        out
    }

    let first_words = words([i16::MAX, 1, i16::MIN, -1, 100, 200, -100, -200]);
    let second_words = words([i16::MIN, 1, i16::MAX, -1, 300, 400, -300, -400]);
    let first_dwords = dwords([i32::MAX, 1, i32::MIN, -1]);
    let second_dwords = dwords([101, 102, -201, -202]);
    let first_sub_dwords = dwords([i32::MAX, -1, i32::MIN, 1]);
    let second_sub_dwords = dwords([i32::MIN, 1, i32::MAX, -1]);
    let forms = [
        (0x01, Kind::Phaddw, first_words, second_words),
        (0x02, Kind::Phaddd, first_dwords, second_dwords),
        (0x03, Kind::Phaddsw, first_words, second_words),
        (0x05, Kind::Phsubw, first_words, second_words),
        (0x06, Kind::Phsubd, first_sub_dwords, second_sub_dwords),
        (0x07, Kind::Phsubsw, first_words, second_words),
    ];

    for (opcode, kind, first, second) in forms {
        let wanted = expected(kind, first, second);
        for (w, prefix_w) in [(false, 0x71), (true, 0xf1)] {
            let code = [0xc4, 0xe2, prefix_w, opcode, 0xc2]; // dst xmm0, src1 xmm1, src2 xmm2
            let decoded =
                long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                    .expect("VEX.128 horizontal form decodes");
            assert_eq!(decoded.vex.unwrap().w, w);
            assert!(matches!(
                decoded.operation,
                Operation::VexSsse3Int {
                    kind: decoded_kind,
                    destination: 0,
                    src1: 1,
                    source: Sse3Source::Register(2),
                    ..
                } if decoded_kind == kind
            ));
            let mut state = state_with(CR4_OSXSAVE);
            state.sse.as_mut().unwrap().xmm[1] = first;
            state.sse.as_mut().unwrap().xmm[2] = second;
            let mut memory = Ram::new(CODE, &code);
            let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
            assert!(
                matches!(outcome, StepOutcome::Advanced),
                "{code:02x?}: {outcome:?}"
            );
            assert_eq!(state.sse.as_ref().unwrap().xmm[0], wanted, "{code:02x?}");
            assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
        }

        // Each opcode's memory r/m form is an exact unaligned m128 read; VEX.vvvv
        // remains the first source, so the two result halves cannot be swapped.
        let code = [0xc4, 0xe2, 0x71, opcode, 0x00]; // src1 xmm1, src2 [rax]
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = DATA + 3;
        state.sse.as_mut().unwrap().xmm[1] = first;
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: DATA,
            data: vec![0; 0x100],
            reads: Vec::new(),
            fail_at: None,
        };
        memory.data[3..19].copy_from_slice(&second);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Advanced),
            "{code:02x?}: {outcome:?}"
        );
        assert_eq!(memory.reads, vec![(DATA + 3, 16)]);
        assert_eq!(state.sse.as_ref().unwrap().xmm[0], wanted, "{code:02x?}");
    }

    // Both aliases read their input before committing the destination.
    for (code, first_register, second_register) in [
        ([0xc4, 0xe2, 0x79, 0x01, 0xc2], 0, 2), // dst aliases src1
        ([0xc4, 0xe2, 0x71, 0x01, 0xc0], 1, 0), // dst aliases src2
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        state.sse.as_mut().unwrap().xmm[first_register] = first_words;
        state.sse.as_mut().unwrap().xmm[second_register] = second_words;
        let before_first = state.sse.as_ref().unwrap().xmm[first_register];
        let before_second = state.sse.as_ref().unwrap().xmm[second_register];
        let wanted = expected(Kind::Phaddw, before_first, before_second);
        let mut memory = Ram::new(CODE, &code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(state.sse.as_ref().unwrap().xmm[0], wanted);
    }

    // Extended destination/source and SIB X/B/R bits: xmm8 = PHADDSW
    // (xmm10, [r9 + r12*2 + 5]).
    let code = [0xc4, 0x02, 0x29, 0x03, 0x44, 0x61, 0x05];
    let memory_address = DATA + 0x55;
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::R9 as usize] = DATA + 0x10;
    state.gpr[Register::R12 as usize] = 0x20;
    state.sse.as_mut().unwrap().xmm[10] = first_words;
    let mut memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data: vec![0; 0x100],
        reads: Vec::new(),
        fail_at: None,
    };
    memory.data[0x55..0x65].copy_from_slice(&second_words);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert_eq!(memory.reads, vec![(memory_address, 16)]);
    assert_eq!(
        state.sse.as_ref().unwrap().xmm[8],
        expected(Kind::Phaddsw, first_words, second_words)
    );
}

#[test]
fn a7_2e_vphadd_vex256_is_lane_local_with_memory_and_gates() {
    use long_decode::Ssse3IntKind as Kind;

    fn words(values: [i16; 16]) -> [u8; 32] {
        let mut bytes = [0; 32];
        for (lane, value) in values.into_iter().enumerate() {
            bytes[lane * 2..lane * 2 + 2].copy_from_slice(&value.to_le_bytes());
        }
        bytes
    }

    fn dwords(values: [i32; 8]) -> [u8; 32] {
        let mut bytes = [0; 32];
        for (lane, value) in values.into_iter().enumerate() {
            bytes[lane * 4..lane * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        bytes
    }

    fn expected(kind: Kind, first: &[u8; 32], second: &[u8; 32]) -> [u8; 32] {
        let mut out = [0; 32];
        let add = matches!(kind, Kind::Phaddw | Kind::Phaddd | Kind::Phaddsw);
        let saturating = kind == Kind::Phaddsw;
        if matches!(kind, Kind::Phaddd) {
            for half in 0..2 {
                for pair in 0..2 {
                    for (source_index, source) in [first, second].into_iter().enumerate() {
                        let index = half * 4 + pair * 2;
                        let a = i32::from_le_bytes(
                            source[index * 4..index * 4 + 4].try_into().unwrap(),
                        );
                        let b = i32::from_le_bytes(
                            source[(index + 1) * 4..(index + 1) * 4 + 4]
                                .try_into()
                                .unwrap(),
                        );
                        let result = a.wrapping_add(b);
                        let output_lane = half * 4 + source_index * 2 + pair;
                        out[output_lane * 4..output_lane * 4 + 4]
                            .copy_from_slice(&result.to_le_bytes());
                    }
                }
            }
        } else {
            for half in 0..2 {
                for pair in 0..4 {
                    for (source_index, source) in [first, second].into_iter().enumerate() {
                        let index = half * 8 + pair * 2;
                        let a = i16::from_le_bytes([source[index * 2], source[index * 2 + 1]]);
                        let b = i16::from_le_bytes([
                            source[(index + 1) * 2],
                            source[(index + 1) * 2 + 1],
                        ]);
                        let sum = i32::from(a) + i32::from(b);
                        let result = if saturating {
                            sum.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16
                        } else if add {
                            sum as i16
                        } else {
                            unreachable!("only horizontal add forms are listed")
                        };
                        let output_lane = half * 8 + source_index * 4 + pair;
                        out[output_lane * 2..output_lane * 2 + 2]
                            .copy_from_slice(&result.to_le_bytes());
                    }
                }
            }
        }
        out
    }

    let word_first = words([
        i16::MAX,
        1,
        i16::MIN,
        -1,
        100,
        200,
        -100,
        -200,
        1000,
        2000,
        -1000,
        -2000,
        i16::MAX,
        -100,
        i16::MIN,
        100,
    ]);
    let word_second = words([
        i16::MIN,
        -1,
        i16::MAX,
        1,
        300,
        400,
        -300,
        -400,
        -500,
        500,
        100,
        -100,
        i16::MAX,
        2,
        i16::MIN,
        -2,
    ]);
    let dword_first = dwords([i32::MAX, 1, i32::MIN, -1, 10, 20, -10, -20]);
    let dword_second = dwords([-100, -101, i32::MAX, 2, i32::MIN, -2, 500, -700]);
    let forms = [
        (0x01, Kind::Phaddw, word_first, word_second),
        (0x02, Kind::Phaddd, dword_first, dword_second),
        (0x03, Kind::Phaddsw, word_first, word_second),
    ];

    for (opcode, kind, source1, source2) in forms {
        let wanted = expected(kind, &source1, &source2);
        for (w, p1) in [(false, 0x75), (true, 0xf5)] {
            let code = [0xc4, 0xe2, p1, opcode, 0xc2]; // ymm0 = phadd(ymm1, ymm2)
            let decoded =
                long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                    .expect("VEX.256 VPHADD decodes");
            assert_eq!(decoded.vex.unwrap().w, w);
            assert!(matches!(decoded.operation, Operation::VexSsse3Int {
                kind: decoded_kind, destination: 0, src1: 1,
                source: Sse3Source::Register(2), immediate: 0
            } if decoded_kind == kind));
            let mut state = state_with(CR4_OSXSAVE);
            state.xcr0 = Some(0b111);
            state.rflags = 0x8d7;
            state.sse.as_mut().unwrap().xmm[1].copy_from_slice(&source1[..16]);
            state.sse.as_mut().unwrap().ymm_hi[1].copy_from_slice(&source1[16..]);
            state.sse.as_mut().unwrap().xmm[2].copy_from_slice(&source2[..16]);
            state.sse.as_mut().unwrap().ymm_hi[2].copy_from_slice(&source2[16..]);
            let flags = state.rflags;
            let mxcsr = state.sse.as_ref().unwrap().mxcsr;
            let mut memory = Ram::new(CODE, &code);
            assert!(matches!(
                execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                StepOutcome::Advanced
            ));
            let mut actual = state.sse.as_ref().unwrap().xmm[0].to_vec();
            actual.extend_from_slice(&state.sse.as_ref().unwrap().ymm_hi[0]);
            assert_eq!(actual, wanted, "opcode={opcode:02x}, W={w}");
            assert_eq!(state.rflags, flags);
            assert_eq!(state.sse.as_ref().unwrap().mxcsr, mxcsr);
        }

        // Each destination alias snapshots its YMM source before writing.
        for (code, destination, first_reg, second_reg) in [
            ([0xc4, 0xe2, 0x7d, opcode, 0xc2], 0usize, 0usize, 2usize),
            ([0xc4, 0xe2, 0x75, opcode, 0xc0], 0usize, 1usize, 0usize),
        ] {
            let mut state = state_with(CR4_OSXSAVE);
            state.xcr0 = Some(0b111);
            state.sse.as_mut().unwrap().xmm[first_reg].copy_from_slice(&source1[..16]);
            state.sse.as_mut().unwrap().ymm_hi[first_reg].copy_from_slice(&source1[16..]);
            state.sse.as_mut().unwrap().xmm[second_reg].copy_from_slice(&source2[..16]);
            state.sse.as_mut().unwrap().ymm_hi[second_reg].copy_from_slice(&source2[16..]);
            let mut memory = Ram::new(CODE, &code);
            assert!(matches!(
                execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                StepOutcome::Advanced
            ));
            let mut actual = state.sse.as_ref().unwrap().xmm[destination].to_vec();
            actual.extend_from_slice(&state.sse.as_ref().unwrap().ymm_hi[destination]);
            assert_eq!(actual, wanted, "opcode={opcode:02x}, alias");
        }

        // VEX.R/B/vvvv extend destination/source2/source1 respectively.
        let code = [0xc4, 0x02, 0x2d, opcode, 0xc1]; // ymm8 = phadd(ymm10, ymm9)
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b111);
        state.sse.as_mut().unwrap().xmm[10].copy_from_slice(&source1[..16]);
        state.sse.as_mut().unwrap().ymm_hi[10].copy_from_slice(&source1[16..]);
        state.sse.as_mut().unwrap().xmm[9].copy_from_slice(&source2[..16]);
        state.sse.as_mut().unwrap().ymm_hi[9].copy_from_slice(&source2[16..]);
        let mut memory = Ram::new(CODE, &code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        let mut actual = state.sse.as_ref().unwrap().xmm[8].to_vec();
        actual.extend_from_slice(&state.sse.as_ref().unwrap().ymm_hi[8]);
        assert_eq!(
            actual, wanted,
            "opcode={opcode:02x}, extended register roles"
        );

        // VEX.R and vvvv select destination/source1; SIB.X selects R12 and
        // VEX.B=0 selects the RAX base for this memory source.
        let code = [0xc4, 0x22, 0x2d, opcode, 0x04, 0x20]; // ymm8 = phadd(ymm10, [rax+r12])
        let address = DATA + 3;
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b111);
        state.gpr[Register::Rax as usize] = address - 0x100;
        state.gpr[Register::R12 as usize] = 0x100;
        state.sse.as_mut().unwrap().xmm[10].copy_from_slice(&source1[..16]);
        state.sse.as_mut().unwrap().ymm_hi[10].copy_from_slice(&source1[16..]);
        let mut data = vec![0; 0x1000];
        data[3..35].copy_from_slice(&source2);
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: DATA,
            data,
            reads: Vec::new(),
            fail_at: None,
        };
        let flags = state.rflags;
        let mxcsr = state.sse.as_ref().unwrap().mxcsr;
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(memory.reads, vec![(address, 16), (address + 16, 16)]);
        let mut actual = state.sse.as_ref().unwrap().xmm[8].to_vec();
        actual.extend_from_slice(&state.sse.as_ref().unwrap().ymm_hi[8]);
        assert_eq!(actual, wanted, "opcode={opcode:02x}, m256");
        assert_eq!(state.rflags, flags);
        assert_eq!(state.sse.as_ref().unwrap().mxcsr, mxcsr);

        // A fault in the second m256 chunk preserves destination and RIP.
        let code = [0xc4, 0xe2, 0x75, opcode, 0x00];
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b111);
        state.gpr[Register::Rax as usize] = DATA + 3;
        state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
        state.sse.as_mut().unwrap().xmm[1].copy_from_slice(&source1[..16]);
        state.sse.as_mut().unwrap().ymm_hi[1].copy_from_slice(&source1[16..]);
        let before = state.clone();
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: DATA,
            data: vec![0; 0x100],
            reads: Vec::new(),
            fail_at: Some(DATA + 19),
        };
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault)
            if fault.vector == 14 && fault.error_code == Some(0) && fault.linear_address == Some(DATA + 19)));
        assert_eq!(memory.reads, vec![(DATA + 3, 16), (DATA + 19, 16)]);
        assert_eq!(state, before);
    }

    // Bad mandatory prefixes and missing SSE/YMM state reject before m256 access.
    for opcode in [0x01, 0x02, 0x03] {
        for p1 in [0x74, 0x76, 0x77] {
            let code = [0xc4, 0xe2, p1, opcode, 0x00];
            let mut state = state_with(CR4_OSXSAVE);
            state.xcr0 = Some(0b111);
            state.gpr[Register::Rax as usize] = DATA;
            let before = state.clone();
            let mut memory = VexAdmissionMemory::new(&code);
            assert!(matches!(
                execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                StepOutcome::Fault(ref fault) if fault.vector == 6
            ));
            assert_eq!(state, before);
            assert!(memory.reads.is_empty());
            assert!(memory.writes.is_empty());
        }
        for xcr0 in [0b101, 0b011] {
            let code = [0xc4, 0xe2, 0x75, opcode, 0x00];
            let mut state = state_with(CR4_OSXSAVE);
            state.xcr0 = Some(xcr0);
            state.gpr[Register::Rax as usize] = DATA;
            let before = state.clone();
            let mut memory = VexAdmissionMemory::new(&code);
            assert!(matches!(
                execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                StepOutcome::Fault(ref fault) if fault.vector == 6
            ));
            assert_eq!(state, before);
            assert!(memory.reads.is_empty());
            assert!(memory.writes.is_empty());
        }
    }
}

#[test]
fn a7_2e_vphsub_vex256_is_lane_local_with_memory_and_gates() {
    use long_decode::Ssse3IntKind as Kind;

    fn words(values: [i16; 16]) -> [u8; 32] {
        let mut bytes = [0; 32];
        for (lane, value) in values.into_iter().enumerate() {
            bytes[lane * 2..lane * 2 + 2].copy_from_slice(&value.to_le_bytes());
        }
        bytes
    }

    fn dwords(values: [i32; 8]) -> [u8; 32] {
        let mut bytes = [0; 32];
        for (lane, value) in values.into_iter().enumerate() {
            bytes[lane * 4..lane * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        bytes
    }

    fn expected(kind: Kind, first: &[u8; 32], second: &[u8; 32]) -> [u8; 32] {
        let mut out = [0; 32];
        let saturating = kind == Kind::Phsubsw;
        if kind == Kind::Phsubd {
            for half in 0..2 {
                for pair in 0..2 {
                    for (source_index, source) in [first, second].into_iter().enumerate() {
                        let index = half * 4 + pair * 2;
                        let a = i32::from_le_bytes(
                            source[index * 4..index * 4 + 4].try_into().unwrap(),
                        );
                        let b = i32::from_le_bytes(
                            source[(index + 1) * 4..(index + 1) * 4 + 4]
                                .try_into()
                                .unwrap(),
                        );
                        let result = a.wrapping_sub(b);
                        let output_lane = half * 4 + source_index * 2 + pair;
                        out[output_lane * 4..output_lane * 4 + 4]
                            .copy_from_slice(&result.to_le_bytes());
                    }
                }
            }
        } else {
            for half in 0..2 {
                for pair in 0..4 {
                    for (source_index, source) in [first, second].into_iter().enumerate() {
                        let index = half * 8 + pair * 2;
                        let a = i16::from_le_bytes([source[index * 2], source[index * 2 + 1]]);
                        let b = i16::from_le_bytes([
                            source[(index + 1) * 2],
                            source[(index + 1) * 2 + 1],
                        ]);
                        let difference = i32::from(a) - i32::from(b);
                        let result = if saturating {
                            difference.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16
                        } else {
                            difference as i16
                        };
                        let output_lane = half * 8 + source_index * 4 + pair;
                        out[output_lane * 2..output_lane * 2 + 2]
                            .copy_from_slice(&result.to_le_bytes());
                    }
                }
            }
        }
        out
    }

    let word_first = words([
        i16::MAX,
        -1,
        i16::MIN,
        1,
        100,
        -200,
        -300,
        400,
        1000,
        -2000,
        -3000,
        4000,
        i16::MAX,
        -1,
        i16::MIN,
        1,
    ]);
    let word_second = words([
        i16::MIN,
        1,
        i16::MAX,
        -1,
        300,
        500,
        -700,
        -900,
        -500,
        700,
        900,
        -1100,
        i16::MIN,
        1,
        i16::MAX,
        -1,
    ]);
    let dword_first = dwords([i32::MAX, -1, i32::MIN, 1, 100, -200, -300, 400]);
    let dword_second = dwords([i32::MIN, 1, i32::MAX, -1, -500, 600, 700, -800]);
    let forms = [
        (0x05, Kind::Phsubw, word_first, word_second),
        (0x06, Kind::Phsubd, dword_first, dword_second),
        (0x07, Kind::Phsubsw, word_first, word_second),
    ];

    for (opcode, kind, source1, source2) in forms {
        let wanted = expected(kind, &source1, &source2);
        for (w, p1) in [(false, 0x75), (true, 0xf5)] {
            let code = [0xc4, 0xe2, p1, opcode, 0xc2]; // ymm0 = phsub(ymm1, ymm2)
            let decoded =
                long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                    .expect("VEX.256 VPHSUB decodes");
            assert_eq!(decoded.vex.unwrap().w, w);
            assert!(matches!(decoded.operation, Operation::VexSsse3Int {
                kind: decoded_kind, destination: 0, src1: 1,
                source: Sse3Source::Register(2), immediate: 0
            } if decoded_kind == kind));
            let mut state = state_with(CR4_OSXSAVE);
            state.xcr0 = Some(0b111);
            state.rflags = 0x8d7;
            state.sse.as_mut().unwrap().xmm[1].copy_from_slice(&source1[..16]);
            state.sse.as_mut().unwrap().ymm_hi[1].copy_from_slice(&source1[16..]);
            state.sse.as_mut().unwrap().xmm[2].copy_from_slice(&source2[..16]);
            state.sse.as_mut().unwrap().ymm_hi[2].copy_from_slice(&source2[16..]);
            let flags = state.rflags;
            let mxcsr = state.sse.as_ref().unwrap().mxcsr;
            let mut memory = Ram::new(CODE, &code);
            assert!(matches!(
                execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                StepOutcome::Advanced
            ));
            let mut actual = state.sse.as_ref().unwrap().xmm[0].to_vec();
            actual.extend_from_slice(&state.sse.as_ref().unwrap().ymm_hi[0]);
            assert_eq!(actual, wanted, "opcode={opcode:02x}, W={w}");
            assert_eq!(state.rflags, flags);
            assert_eq!(state.sse.as_ref().unwrap().mxcsr, mxcsr);
        }

        for (code, destination, first_reg, second_reg) in [
            ([0xc4, 0xe2, 0x7d, opcode, 0xc2], 0usize, 0usize, 2usize),
            ([0xc4, 0xe2, 0x75, opcode, 0xc0], 0usize, 1usize, 0usize),
        ] {
            let mut state = state_with(CR4_OSXSAVE);
            state.xcr0 = Some(0b111);
            state.sse.as_mut().unwrap().xmm[first_reg].copy_from_slice(&source1[..16]);
            state.sse.as_mut().unwrap().ymm_hi[first_reg].copy_from_slice(&source1[16..]);
            state.sse.as_mut().unwrap().xmm[second_reg].copy_from_slice(&source2[..16]);
            state.sse.as_mut().unwrap().ymm_hi[second_reg].copy_from_slice(&source2[16..]);
            let mut memory = Ram::new(CODE, &code);
            assert!(matches!(
                execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                StepOutcome::Advanced
            ));
            let mut actual = state.sse.as_ref().unwrap().xmm[destination].to_vec();
            actual.extend_from_slice(&state.sse.as_ref().unwrap().ymm_hi[destination]);
            assert_eq!(actual, wanted, "opcode={opcode:02x}, alias");
        }

        let code = [0xc4, 0x02, 0x2d, opcode, 0xc1]; // ymm8 = phsub(ymm10, ymm9)
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b111);
        state.sse.as_mut().unwrap().xmm[10].copy_from_slice(&source1[..16]);
        state.sse.as_mut().unwrap().ymm_hi[10].copy_from_slice(&source1[16..]);
        state.sse.as_mut().unwrap().xmm[9].copy_from_slice(&source2[..16]);
        state.sse.as_mut().unwrap().ymm_hi[9].copy_from_slice(&source2[16..]);
        let mut memory = Ram::new(CODE, &code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        let mut actual = state.sse.as_ref().unwrap().xmm[8].to_vec();
        actual.extend_from_slice(&state.sse.as_ref().unwrap().ymm_hi[8]);
        assert_eq!(actual, wanted, "opcode={opcode:02x}, extended registers");

        let code = [0xc4, 0x22, 0x2d, opcode, 0x04, 0x20];
        let address = DATA + 3;
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b111);
        state.gpr[Register::Rax as usize] = address - 0x100;
        state.gpr[Register::R12 as usize] = 0x100;
        state.sse.as_mut().unwrap().xmm[10].copy_from_slice(&source1[..16]);
        state.sse.as_mut().unwrap().ymm_hi[10].copy_from_slice(&source1[16..]);
        let mut data = vec![0; 0x1000];
        data[3..35].copy_from_slice(&source2);
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: DATA,
            data,
            reads: Vec::new(),
            fail_at: None,
        };
        let flags = state.rflags;
        let mxcsr = state.sse.as_ref().unwrap().mxcsr;
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(memory.reads, vec![(address, 16), (address + 16, 16)]);
        let mut actual = state.sse.as_ref().unwrap().xmm[8].to_vec();
        actual.extend_from_slice(&state.sse.as_ref().unwrap().ymm_hi[8]);
        assert_eq!(actual, wanted, "opcode={opcode:02x}, m256");
        assert_eq!(state.rflags, flags);
        assert_eq!(state.sse.as_ref().unwrap().mxcsr, mxcsr);

        let code = [0xc4, 0xe2, 0x75, opcode, 0x00];
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b111);
        state.gpr[Register::Rax as usize] = DATA + 3;
        state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
        state.sse.as_mut().unwrap().xmm[1].copy_from_slice(&source1[..16]);
        state.sse.as_mut().unwrap().ymm_hi[1].copy_from_slice(&source1[16..]);
        let before = state.clone();
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: DATA,
            data: vec![0; 0x100],
            reads: Vec::new(),
            fail_at: Some(DATA + 19),
        };
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault)
            if fault.vector == 14 && fault.error_code == Some(0) && fault.linear_address == Some(DATA + 19)));
        assert_eq!(memory.reads, vec![(DATA + 3, 16), (DATA + 19, 16)]);
        assert_eq!(state, before);
    }

    for opcode in [0x05, 0x06, 0x07] {
        for p1 in [0x74, 0x76, 0x77] {
            let code = [0xc4, 0xe2, p1, opcode, 0x00];
            let mut state = state_with(CR4_OSXSAVE);
            state.xcr0 = Some(0b111);
            state.gpr[Register::Rax as usize] = DATA;
            let before = state.clone();
            let mut memory = VexAdmissionMemory::new(&code);
            assert!(matches!(
                execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                StepOutcome::Fault(ref fault) if fault.vector == 6
            ));
            assert_eq!(state, before);
            assert!(memory.reads.is_empty());
            assert!(memory.writes.is_empty());
        }
        for xcr0 in [0b101, 0b011] {
            let code = [0xc4, 0xe2, 0x75, opcode, 0x00];
            let mut state = state_with(CR4_OSXSAVE);
            state.xcr0 = Some(xcr0);
            state.gpr[Register::Rax as usize] = DATA;
            let before = state.clone();
            let mut memory = VexAdmissionMemory::new(&code);
            assert!(matches!(
                execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                StepOutcome::Fault(ref fault) if fault.vector == 6
            ));
            assert_eq!(state, before);
            assert!(memory.reads.is_empty());
            assert!(memory.writes.is_empty());
        }
    }
}

#[test]
fn a7_2d_vphadd_vphsub_bad_pp_is_ud_before_memory_access() {
    for opcode in [0x01, 0x02, 0x03, 0x05, 0x06, 0x07] {
        for pp in [0x70, 0x72, 0x73] {
            let code = [0xc4, 0xe2, pp, opcode, 0x00];
            let mut state = state_with(CR4_OSXSAVE);
            state.gpr[Register::Rax as usize] = 0x0000_7fff_ffff_fff8;
            let before = state.clone();
            let mut memory = VexAdmissionMemory::new(&code);
            let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
            assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
            assert_eq!(state, before);
            assert!(memory.reads.is_empty());
            assert!(memory.writes.is_empty());
        }
    }

    // The second half of the exact m128 operand faults before destination/RIP commit.
    let code = [0xc4, 0xe2, 0x71, 0x03, 0x00]; // VPHADDSW xmm0,xmm1,[rax]
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rax as usize] = DATA + 0xffb;
    state.sse.as_mut().unwrap().xmm[1] = [0x11; 16];
    state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
    state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
    let before = state.clone();
    let mut memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data: vec![0; 0x100],
        reads: Vec::new(),
        fail_at: Some(DATA + 0x1000),
    };
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault)
        if fault.vector == 14 && fault.error_code == Some(0) && fault.linear_address == Some(DATA + 0x1000)));
    assert_eq!(memory.reads, vec![(DATA + 0xffb, 16)]);
    assert_eq!(state, before);
}

#[test]
fn a7_2d_vpsign_vex128_all_widths_use_vvvv_data_and_rm_sign_control() {
    use long_decode::Ssse3IntKind as Kind;

    fn words(values: [i16; 8]) -> [u8; 16] {
        let mut bytes = [0u8; 16];
        for (index, value) in values.into_iter().enumerate() {
            bytes[index * 2..index * 2 + 2].copy_from_slice(&value.to_le_bytes());
        }
        bytes
    }

    fn dwords(values: [i32; 4]) -> [u8; 16] {
        let mut bytes = [0u8; 16];
        for (index, value) in values.into_iter().enumerate() {
            bytes[index * 4..index * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        bytes
    }

    fn expected_bytes(values: [i8; 16], controls: [i8; 16]) -> [u8; 16] {
        std::array::from_fn(|lane| match controls[lane].cmp(&0) {
            std::cmp::Ordering::Less => values[lane].wrapping_neg() as u8,
            std::cmp::Ordering::Equal => 0,
            std::cmp::Ordering::Greater => values[lane] as u8,
        })
    }

    fn expected_words(values: [i16; 8], controls: [i16; 8]) -> [u8; 16] {
        let mut bytes = [0u8; 16];
        for lane in 0..8 {
            let result = match controls[lane].cmp(&0) {
                std::cmp::Ordering::Less => values[lane].wrapping_neg(),
                std::cmp::Ordering::Equal => 0,
                std::cmp::Ordering::Greater => values[lane],
            };
            bytes[lane * 2..lane * 2 + 2].copy_from_slice(&result.to_le_bytes());
        }
        bytes
    }

    fn expected_dwords(values: [i32; 4], controls: [i32; 4]) -> [u8; 16] {
        let mut bytes = [0u8; 16];
        for lane in 0..4 {
            let result = match controls[lane].cmp(&0) {
                std::cmp::Ordering::Less => values[lane].wrapping_neg(),
                std::cmp::Ordering::Equal => 0,
                std::cmp::Ordering::Greater => values[lane],
            };
            bytes[lane * 4..lane * 4 + 4].copy_from_slice(&result.to_le_bytes());
        }
        bytes
    }

    let bytes = [
        i8::MIN,
        -7,
        22,
        i8::MIN,
        99,
        -88,
        0,
        12,
        -99,
        1,
        2,
        3,
        4,
        5,
        6,
        7,
    ];
    let byte_controls = [
        0,
        1,
        i8::MAX,
        -1,
        i8::MIN,
        0,
        4,
        -4,
        1,
        -1,
        0,
        7,
        -9,
        2,
        -2,
        1,
    ];
    let word_values = [i16::MIN, -7, 22, i16::MIN, 999, -888, 0, 120];
    let word_controls = [0, 1, i16::MAX, -1, i16::MIN, 0, 4, -4];
    let dword_values = [i32::MIN, -7, 22, i32::MIN];
    let dword_controls = [0, 1, i32::MAX, i32::MIN];
    let forms = [
        (
            0x08,
            Kind::Psignb,
            bytes.iter().map(|v| *v as u8).collect::<Vec<_>>(),
            byte_controls.iter().map(|v| *v as u8).collect::<Vec<_>>(),
            expected_bytes(bytes, byte_controls),
        ),
        (
            0x09,
            Kind::Psignw,
            words(word_values).to_vec(),
            words(word_controls).to_vec(),
            expected_words(word_values, word_controls),
        ),
        (
            0x0a,
            Kind::Psignd,
            dwords(dword_values).to_vec(),
            dwords(dword_controls).to_vec(),
            expected_dwords(dword_values, dword_controls),
        ),
    ];

    for (opcode, kind, value_bytes, control_bytes, wanted) in forms {
        for (w, prefix_w) in [(false, 0x71), (true, 0xf1)] {
            let code = [0xc4, 0xe2, prefix_w, opcode, 0xc2]; // dst xmm0, data xmm1, sign xmm2
            let decoded =
                long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                    .expect("VEX.128 VPSIGN decodes");
            assert_eq!(decoded.vex.unwrap().w, w);
            assert!(matches!(
                decoded.operation,
                Operation::VexSsse3Int {
                    kind: decoded_kind,
                    destination: 0,
                    src1: 1,
                    source: Sse3Source::Register(2),
                    ..
                } if decoded_kind == kind
            ));
            let mut state = state_with(CR4_OSXSAVE);
            state.sse.as_mut().unwrap().xmm[1] = value_bytes.clone().try_into().unwrap();
            state.sse.as_mut().unwrap().xmm[2] = control_bytes.clone().try_into().unwrap();
            state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
            let mut memory = Ram::new(CODE, &code);
            let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
            assert!(
                matches!(outcome, StepOutcome::Advanced),
                "{code:02x?}: {outcome:?}"
            );
            assert_eq!(state.sse.as_ref().unwrap().xmm[0], wanted, "{code:02x?}");
            assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
        }

        // The r/m source is the sign vector; this unaligned path reads exactly m128.
        let code = [0xc4, 0xe2, 0x71, opcode, 0x00]; // data xmm1, sign [rax]
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = DATA + 3;
        state.sse.as_mut().unwrap().xmm[1] = value_bytes.clone().try_into().unwrap();
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: DATA,
            data: vec![0; 0x100],
            reads: Vec::new(),
            fail_at: None,
        };
        memory.data[3..19].copy_from_slice(&control_bytes);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Advanced),
            "{code:02x?}: {outcome:?}"
        );
        assert_eq!(memory.reads, vec![(DATA + 3, 16)]);
        assert_eq!(state.sse.as_ref().unwrap().xmm[0], wanted, "{code:02x?}");
    }

    // Destination aliases either the value (vvvv) or sign-control (r/m) source.
    for (code, value_register, control_register) in [
        ([0xc4, 0xe2, 0x79, 0x08, 0xc2], 0, 2),
        ([0xc4, 0xe2, 0x71, 0x08, 0xc0], 1, 0),
    ] {
        let values = bytes.iter().map(|v| *v as u8).collect::<Vec<_>>();
        let controls = byte_controls.iter().map(|v| *v as u8).collect::<Vec<_>>();
        let mut state = state_with(CR4_OSXSAVE);
        state.sse.as_mut().unwrap().xmm[value_register] = values.clone().try_into().unwrap();
        state.sse.as_mut().unwrap().xmm[control_register] = controls.clone().try_into().unwrap();
        let before_value = state.sse.as_ref().unwrap().xmm[value_register];
        let before_control = state.sse.as_ref().unwrap().xmm[control_register];
        let value = std::array::from_fn(|i| before_value[i] as i8);
        let control = std::array::from_fn(|i| before_control[i] as i8);
        let wanted = expected_bytes(value, control);
        let mut memory = Ram::new(CODE, &code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(state.sse.as_ref().unwrap().xmm[0], wanted);
    }

    // R and B extend destination and r/m registers; vvvv extends the data input.
    let code = [0xc4, 0x02, 0x29, 0x08, 0xc1]; // xmm8 = xmm10 signed by xmm9
    let mut state = state_with(CR4_OSXSAVE);
    state.sse.as_mut().unwrap().xmm[10] = bytes
        .iter()
        .map(|v| *v as u8)
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    state.sse.as_mut().unwrap().xmm[9] = byte_controls
        .iter()
        .map(|v| *v as u8)
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    let mut memory = Ram::new(CODE, &code);
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(
        state.sse.as_ref().unwrap().xmm[8],
        expected_bytes(bytes, byte_controls)
    );
}

#[test]
fn a7_2d_vpsign_rejects_bad_pp_and_faults_atomically() {
    for opcode in [0x08, 0x09, 0x0a] {
        for pp in [0x70, 0x72, 0x73] {
            let code = [0xc4, 0xe2, pp, opcode, 0x00];
            let mut state = state_with(CR4_OSXSAVE);
            state.gpr[Register::Rax as usize] = 0x0000_7fff_ffff_fff8;
            let before = state.clone();
            let mut memory = VexAdmissionMemory::new(&code);
            let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
            assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
            assert_eq!(state, before);
            assert!(memory.reads.is_empty());
            assert!(memory.writes.is_empty());
        }
    }

    let code = [0xc4, 0xe2, 0x71, 0x08, 0x00]; // VPSIGNB xmm0,xmm1,[rax]
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rax as usize] = DATA + 0xffb;
    state.sse.as_mut().unwrap().xmm[1] = [0x11; 16];
    state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
    state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
    let before = state.clone();
    let mut memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data: vec![0; 0x100],
        reads: Vec::new(),
        fail_at: Some(DATA + 0x1000),
    };
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault)
        if fault.vector == 14 && fault.error_code == Some(0) && fault.linear_address == Some(DATA + 0x1000)));
    assert_eq!(memory.reads, vec![(DATA + 0xffb, 16)]);
    assert_eq!(state, before);
}

#[test]
fn a7_2e_vpsign_vex256_is_lane_local_and_wraps_with_exact_memory_and_gates() {
    use long_decode::Ssse3IntKind as Kind;

    fn encode(values: &[i64], element_bytes: usize) -> Vec<u8> {
        let mut output = Vec::with_capacity(values.len() * element_bytes);
        for &value in values {
            let bytes = value.to_le_bytes();
            output.extend_from_slice(&bytes[..element_bytes]);
        }
        output
    }

    fn expected(values: &[i64], controls: &[i64], element_bytes: usize) -> Vec<u8> {
        let mask = (1i64 << (element_bytes * 8)) - 1;
        let mut output = Vec::with_capacity(values.len() * element_bytes);
        for (&value, &control) in values.iter().zip(controls) {
            let result = match control.cmp(&0) {
                std::cmp::Ordering::Less => value.wrapping_neg() & mask,
                std::cmp::Ordering::Equal => 0,
                std::cmp::Ordering::Greater => value,
            };
            output.extend_from_slice(&result.to_le_bytes()[..element_bytes]);
        }
        output
    }

    let forms = [
        (0x08, Kind::Psignb, 1usize, -128i64, 127i64),
        (0x09, Kind::Psignw, 2usize, -32768i64, 32767i64),
        (0x0a, Kind::Psignd, 4usize, i32::MIN as i64, i32::MAX as i64),
    ];
    for (opcode, kind, element_bytes, minimum, maximum) in forms {
        let lane_count = 32 / element_bytes;
        let value_pattern = [minimum, maximum, 0, -7, 22, minimum, -88, maximum - 1];
        let control_pattern = [minimum, 0, maximum, -1, 1, 0, minimum, 3];
        let values: Vec<_> = (0..lane_count)
            .map(|lane| value_pattern[(lane + (lane / (16 / element_bytes)) * 3) % 8])
            .collect();
        let controls: Vec<_> = (0..lane_count)
            .map(|lane| control_pattern[(lane + (lane / (16 / element_bytes)) * 5) % 8])
            .collect();
        let data = encode(&values, element_bytes);
        let signs = encode(&controls, element_bytes);
        let wanted = expected(&values, &controls, element_bytes);

        // Each width value and WIG encoding uses live vvvv data and r/m signs.
        for (w, prefix_w) in [(false, 0x75), (true, 0xf5)] {
            let code = [0xc4, 0xe2, prefix_w, opcode, 0xc2]; // ymm0 = sign(ymm1,ymm2)
            let decoded =
                long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                    .expect("VEX.256 VPSIGN decodes");
            assert_eq!(decoded.vex.unwrap().w, w);
            assert!(matches!(
                decoded.operation,
                Operation::VexSsse3Int {
                    kind: decoded_kind,
                    destination: 0,
                    src1: 1,
                    source: Sse3Source::Register(2),
                    immediate: 0
                } if decoded_kind == kind
            ));

            let mut state = state_with(CR4_OSXSAVE);
            state.xcr0 = Some(0b111);
            state.rflags = 0x8d7;
            state.sse.as_mut().unwrap().xmm[1].copy_from_slice(&data[..16]);
            state.sse.as_mut().unwrap().ymm_hi[1].copy_from_slice(&data[16..]);
            state.sse.as_mut().unwrap().xmm[2].copy_from_slice(&signs[..16]);
            state.sse.as_mut().unwrap().ymm_hi[2].copy_from_slice(&signs[16..]);
            let flags = state.rflags;
            let mxcsr = state.sse.as_ref().unwrap().mxcsr;
            let mut memory = Ram::new(CODE, &code);
            assert!(matches!(
                execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                StepOutcome::Advanced
            ));
            let mut actual = state.sse.as_ref().unwrap().xmm[0].to_vec();
            actual.extend_from_slice(&state.sse.as_ref().unwrap().ymm_hi[0]);
            assert_eq!(actual, wanted, "opcode {opcode:02x}, W={w}");
            assert_eq!(state.rflags, flags);
            assert_eq!(state.sse.as_ref().unwrap().mxcsr, mxcsr);
        }

        // The two destination aliases consume the original source vectors.
        for (destination, modrm, prefix_vvvv) in [(1, 0xca, 0x75), (2, 0xd2, 0x75)] {
            let code = [0xc4, 0xe2, prefix_vvvv, opcode, modrm];
            let mut state = state_with(CR4_OSXSAVE);
            state.xcr0 = Some(0b111);
            state.sse.as_mut().unwrap().xmm[1].copy_from_slice(&data[..16]);
            state.sse.as_mut().unwrap().ymm_hi[1].copy_from_slice(&data[16..]);
            state.sse.as_mut().unwrap().xmm[2].copy_from_slice(&signs[..16]);
            state.sse.as_mut().unwrap().ymm_hi[2].copy_from_slice(&signs[16..]);
            let mut memory = Ram::new(CODE, &code);
            assert!(matches!(
                execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                StepOutcome::Advanced
            ));
            let mut actual = state.sse.as_ref().unwrap().xmm[destination].to_vec();
            actual.extend_from_slice(&state.sse.as_ref().unwrap().ymm_hi[destination]);
            assert_eq!(
                actual, wanted,
                "opcode {opcode:02x}, dst alias {destination}"
            );
        }

        // Extended destination/source registers are live at VEX.256 width.
        let code = [0xc4, 0x02, 0xad, opcode, 0xc1]; // ymm8 = sign(ymm10,ymm9)
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b111);
        state.sse.as_mut().unwrap().xmm[10].copy_from_slice(&data[..16]);
        state.sse.as_mut().unwrap().ymm_hi[10].copy_from_slice(&data[16..]);
        state.sse.as_mut().unwrap().xmm[9].copy_from_slice(&signs[..16]);
        state.sse.as_mut().unwrap().ymm_hi[9].copy_from_slice(&signs[16..]);
        let mut memory = Ram::new(CODE, &code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        let mut actual = state.sse.as_ref().unwrap().xmm[8].to_vec();
        actual.extend_from_slice(&state.sse.as_ref().unwrap().ymm_hi[8]);
        assert_eq!(actual, wanted, "opcode {opcode:02x}, extended registers");

        // SIB.X extends the index to R12; the unaligned m256 read spans 32 bytes.
        let code = [0xc4, 0x22, 0x2d, opcode, 0x04, 0x20];
        let data_address = DATA + 3;
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b111);
        state.gpr[Register::Rax as usize] = data_address - 0x100;
        state.gpr[Register::R12 as usize] = 0x100;
        state.sse.as_mut().unwrap().xmm[10].copy_from_slice(&data[..16]);
        state.sse.as_mut().unwrap().ymm_hi[10].copy_from_slice(&data[16..]);
        let mut memory_data = vec![0; 0x1000];
        memory_data[3..35].copy_from_slice(&signs);
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: DATA,
            data: memory_data,
            reads: Vec::new(),
            fail_at: None,
        };
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(
            memory.reads,
            vec![(data_address, 16), (data_address + 16, 16)]
        );
        let mut actual = state.sse.as_ref().unwrap().xmm[8].to_vec();
        actual.extend_from_slice(&state.sse.as_ref().unwrap().ymm_hi[8]);
        assert_eq!(actual, wanted, "opcode {opcode:02x}, m256 signs");

        // A second-half fault cannot commit either destination half or RIP.
        let code = [0xc4, 0xe2, 0x75, opcode, 0x00]; // ymm0 = sign(ymm1,[rax])
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b111);
        state.rip = CODE;
        state.gpr[Register::Rax as usize] = DATA + 3;
        state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
        state.sse.as_mut().unwrap().xmm[1].copy_from_slice(&data[..16]);
        state.sse.as_mut().unwrap().ymm_hi[1].copy_from_slice(&data[16..]);
        let before = state.clone();
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: DATA,
            data: vec![0; 0x1000],
            reads: Vec::new(),
            fail_at: Some(DATA + 19),
        };
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault)
            if fault.vector == 14 && fault.error_code == Some(0) && fault.linear_address == Some(DATA + 19)));
        assert_eq!(memory.reads, vec![(DATA + 3, 16), (DATA + 19, 16)]);
        assert_eq!(state, before);

        // Missing AVX2 YMM state and malformed prefixes reject before reading.
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b011);
        state.gpr[Register::Rax as usize] = DATA;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(&code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());
        assert!(memory.writes.is_empty());

        for invalid in [
            [0xc4, 0xe2, 0x74, opcode, 0x00], // wrong pp=00
            [0xc4, 0xe2, 0x76, opcode, 0x00], // wrong pp=F3
            [0xc4, 0xe2, 0x77, opcode, 0x00], // wrong pp=F2
            [0xc4, 0xe0, 0x75, opcode, 0x00], // wrong map
        ] {
            let mut state = state_with(CR4_OSXSAVE);
            state.xcr0 = Some(0b111);
            state.gpr[Register::Rax as usize] = DATA;
            let before = state.clone();
            let mut memory = VexAdmissionMemory::new(&invalid);
            let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
            assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
            assert_eq!(state, before);
            assert!(memory.reads.is_empty());
            assert!(memory.writes.is_empty());
        }
    }
}

#[test]
fn a7_2d_vpmaddubsw_vex128_uses_unsigned_src1_and_signed_rm_pairs() {
    use long_decode::Ssse3IntKind as Kind;

    fn expected(values: [u8; 16], coefficients: [u8; 16]) -> [u8; 16] {
        let mut result = [0u8; 16];
        for pair in 0..8 {
            let low = pair * 2;
            let sum = i32::from(values[low]) * i32::from(coefficients[low] as i8)
                + i32::from(values[low + 1]) * i32::from(coefficients[low + 1] as i8);
            let saturated = sum.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
            result[low..low + 2].copy_from_slice(&saturated.to_le_bytes());
        }
        result
    }

    // Pair 0 saturates positive; pair 1 saturates negative. Remaining pairs
    // distinguish unsigned SRC1 from signed SRC2 and exercise mixed products.
    let values = [
        255, 255, 255, 255, 3, 200, 128, 2, 16, 64, 10, 200, 5, 7, 255, 127,
    ];
    let coefficients = [
        127,
        127,
        0x80,
        0x80,
        (-5i8) as u8,
        10,
        2,
        (-3i8) as u8,
        0xff,
        2,
        3,
        (-2i8) as u8,
        0,
        0x80,
        127,
        0xff,
    ];
    let wanted = expected(values, coefficients);

    for (w, prefix_w) in [(false, 0x71), (true, 0xf1)] {
        let code = [0xc4, 0xe2, prefix_w, 0x04, 0xc2]; // dst xmm0, unsigned xmm1, signed xmm2
        let decoded =
            long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                .expect("VEX.128 VPMADDUBSW decodes");
        assert_eq!(decoded.vex.unwrap().w, w);
        assert!(matches!(
            decoded.operation,
            Operation::VexSsse3Int {
                kind: Kind::Pmaddubsw,
                destination: 0,
                src1: 1,
                source: Sse3Source::Register(2),
                ..
            }
        ));
        let mut state = state_with(CR4_OSXSAVE);
        state.sse.as_mut().unwrap().xmm[1] = values;
        state.sse.as_mut().unwrap().xmm[2] = coefficients;
        state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
        let mut memory = Ram::new(CODE, &code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Advanced),
            "{code:02x?}: {outcome:?}"
        );
        assert_eq!(state.sse.as_ref().unwrap().xmm[0], wanted, "{code:02x?}");
        assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
    }

    let memory_code = [0xc4, 0xe2, 0x71, 0x04, 0x00]; // unsigned xmm1, signed [rax]
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rax as usize] = DATA + 3;
    state.sse.as_mut().unwrap().xmm[1] = values;
    let mut memory = LogicTraceMemory {
        code: memory_code.to_vec(),
        data_base: DATA,
        data: vec![0; 0x100],
        reads: Vec::new(),
        fail_at: None,
    };
    memory.data[3..19].copy_from_slice(&coefficients);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(
        matches!(outcome, StepOutcome::Advanced),
        "{memory_code:02x?}: {outcome:?}"
    );
    assert_eq!(memory.reads, vec![(DATA + 3, 16)]);
    assert_eq!(state.sse.as_ref().unwrap().xmm[0], wanted);

    for (code, value_register, coefficient_register) in [
        ([0xc4, 0xe2, 0x79, 0x04, 0xc2], 0, 2), // dst aliases SRC1/value
        ([0xc4, 0xe2, 0x71, 0x04, 0xc0], 1, 0), // dst aliases SRC2/coefficients
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        state.sse.as_mut().unwrap().xmm[value_register] = values;
        state.sse.as_mut().unwrap().xmm[coefficient_register] = coefficients;
        let value_before = state.sse.as_ref().unwrap().xmm[value_register];
        let coefficient_before = state.sse.as_ref().unwrap().xmm[coefficient_register];
        let expected = expected(value_before, coefficient_before);
        let mut memory = Ram::new(CODE, &code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(state.sse.as_ref().unwrap().xmm[0], expected);
    }

    // R/B extensions select destination xmm8, SRC1 xmm10 and SRC2 xmm9.
    let code = [0xc4, 0x02, 0x29, 0x04, 0xc1];
    let mut state = state_with(CR4_OSXSAVE);
    state.sse.as_mut().unwrap().xmm[10] = values;
    state.sse.as_mut().unwrap().xmm[9] = coefficients;
    let mut memory = Ram::new(CODE, &code);
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(state.sse.as_ref().unwrap().xmm[8], wanted);
}

#[test]
fn a7_2d_vpmaddubsw_bad_pp_and_vex128_fault_before_commit() {
    for pp in [0x70, 0x72, 0x73] {
        let code = [0xc4, 0xe2, pp, 0x04, 0x00];
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = 0x0000_7fff_ffff_fff8;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(&code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());
        assert!(memory.writes.is_empty());
    }

    let code = [0xc4, 0xe2, 0x71, 0x04, 0x00]; // VPMADDUBSW xmm0,xmm1,[rax]
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rax as usize] = DATA + 0xffb;
    state.sse.as_mut().unwrap().xmm[1] = [0x11; 16];
    state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
    state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
    let before = state.clone();
    let mut memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data: vec![0; 0x100],
        reads: Vec::new(),
        fail_at: Some(DATA + 0x1000),
    };
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault)
        if fault.vector == 14 && fault.error_code == Some(0) && fault.linear_address == Some(DATA + 0x1000)));
    assert_eq!(memory.reads, vec![(DATA + 0xffb, 16)]);
    assert_eq!(state, before);
}

#[test]
fn a7_2e_vpmaddubsw_vex256_saturates_pairs_lane_locally_with_memory_and_gates() {
    let src1_lanes = [
        255u8, 255, 255, 255, 3, 5, 255, 0, 128, 2, 10, 20, 1, 1, 255, 255, 2, 3, 200, 255, 50, 7,
        100, 100, 255, 255, 0, 1, 128, 128, 17, 19,
    ];
    let src2_lanes = [
        127i8, 127, -128, -128, 4, -2, -1, 100, 127, -128, -3, 2, -7, 8, 127, 127, 10, -5, 1, 2,
        -128, 127, 3, -4, -128, -128, -9, 12, 127, 127, -2, 3,
    ];
    let expected_words = [
        i16::MAX,
        i16::MIN,
        2,
        -255,
        16_000,
        10,
        1,
        i16::MAX,
        5,
        710,
        -5_511,
        -100,
        i16::MIN,
        12,
        32_512,
        23,
    ];
    let src1 = src1_lanes;
    let src2 = src2_lanes.map(|value| value as u8);
    let mut expected = Vec::with_capacity(32);
    for word in expected_words {
        expected.extend_from_slice(&word.to_le_bytes());
    }

    for (w, prefix_w) in [(false, 0x75), (true, 0xf5)] {
        let code = [0xc4, 0xe2, prefix_w, 0x04, 0xc2]; // ymm0 = maddubs(ymm1,ymm2)
        let decoded =
            long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                .expect("VEX.256 VPMADDUBSW decodes");
        assert_eq!(decoded.vex.unwrap().w, w);
        assert!(matches!(
            decoded.operation,
            Operation::VexSsse3Int {
                kind: long_decode::Ssse3IntKind::Pmaddubsw,
                destination: 0,
                src1: 1,
                source: Sse3Source::Register(2),
                immediate: 0
            }
        ));

        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b111);
        state.rflags = 0x8d7;
        state.sse.as_mut().unwrap().xmm[1].copy_from_slice(&src1[..16]);
        state.sse.as_mut().unwrap().ymm_hi[1].copy_from_slice(&src1[16..]);
        state.sse.as_mut().unwrap().xmm[2].copy_from_slice(&src2[..16]);
        state.sse.as_mut().unwrap().ymm_hi[2].copy_from_slice(&src2[16..]);
        let flags = state.rflags;
        let mxcsr = state.sse.as_ref().unwrap().mxcsr;
        let mut memory = Ram::new(CODE, &code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        let mut actual = state.sse.as_ref().unwrap().xmm[0].to_vec();
        actual.extend_from_slice(&state.sse.as_ref().unwrap().ymm_hi[0]);
        assert_eq!(actual, expected);
        assert_eq!(state.rflags, flags);
        assert_eq!(state.sse.as_ref().unwrap().mxcsr, mxcsr);
    }

    // Both destination aliases still consume the original unsigned/signed inputs.
    for (destination, modrm) in [(1, 0xca), (2, 0xd2)] {
        let code = [0xc4, 0xe2, 0x75, 0x04, modrm];
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b111);
        state.sse.as_mut().unwrap().xmm[1].copy_from_slice(&src1[..16]);
        state.sse.as_mut().unwrap().ymm_hi[1].copy_from_slice(&src1[16..]);
        state.sse.as_mut().unwrap().xmm[2].copy_from_slice(&src2[..16]);
        state.sse.as_mut().unwrap().ymm_hi[2].copy_from_slice(&src2[16..]);
        let mut memory = Ram::new(CODE, &code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        let mut actual = state.sse.as_ref().unwrap().xmm[destination].to_vec();
        actual.extend_from_slice(&state.sse.as_ref().unwrap().ymm_hi[destination]);
        assert_eq!(actual, expected);
    }

    // Extended R/B and vvvv indices are live in the register form.
    let code = [0xc4, 0x02, 0x2d, 0x04, 0xc1]; // ymm8 = maddubs(ymm10,ymm9)
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b111);
    state.sse.as_mut().unwrap().xmm[10].copy_from_slice(&src1[..16]);
    state.sse.as_mut().unwrap().ymm_hi[10].copy_from_slice(&src1[16..]);
    state.sse.as_mut().unwrap().xmm[9].copy_from_slice(&src2[..16]);
    state.sse.as_mut().unwrap().ymm_hi[9].copy_from_slice(&src2[16..]);
    let mut memory = Ram::new(CODE, &code);
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    let mut actual = state.sse.as_ref().unwrap().xmm[8].to_vec();
    actual.extend_from_slice(&state.sse.as_ref().unwrap().ymm_hi[8]);
    assert_eq!(actual, expected);

    // SIB.X extends the index to R12; unaligned m256 is read in exact halves.
    let code = [0xc4, 0x22, 0x2d, 0x04, 0x04, 0x20];
    let data_address = DATA + 3;
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b111);
    state.rflags = 0x8d7;
    state.gpr[Register::Rax as usize] = data_address - 0x100;
    state.gpr[Register::R12 as usize] = 0x100;
    state.sse.as_mut().unwrap().xmm[10].copy_from_slice(&src1[..16]);
    state.sse.as_mut().unwrap().ymm_hi[10].copy_from_slice(&src1[16..]);
    let flags = state.rflags;
    let mxcsr = state.sse.as_ref().unwrap().mxcsr;
    let mut data = vec![0; 0x1000];
    data[3..35].copy_from_slice(&src2);
    let mut memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data,
        reads: Vec::new(),
        fail_at: None,
    };
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(
        memory.reads,
        vec![(data_address, 16), (data_address + 16, 16)]
    );
    let mut actual = state.sse.as_ref().unwrap().xmm[8].to_vec();
    actual.extend_from_slice(&state.sse.as_ref().unwrap().ymm_hi[8]);
    assert_eq!(actual, expected);
    assert_eq!(state.rflags, flags);
    assert_eq!(state.sse.as_ref().unwrap().mxcsr, mxcsr);

    // The second 16-byte fault cannot commit either destination half or RIP.
    let code = [0xc4, 0xe2, 0x75, 0x04, 0x00]; // ymm0 = maddubs(ymm1,[rax])
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b111);
    state.rip = CODE;
    state.gpr[Register::Rax as usize] = DATA + 3;
    state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
    state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
    state.sse.as_mut().unwrap().xmm[1].copy_from_slice(&src1[..16]);
    state.sse.as_mut().unwrap().ymm_hi[1].copy_from_slice(&src1[16..]);
    let before = state.clone();
    let mut memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data: vec![0; 0x1000],
        reads: Vec::new(),
        fail_at: Some(DATA + 19),
    };
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault)
        if fault.vector == 14 && fault.error_code == Some(0) && fault.linear_address == Some(DATA + 19)));
    assert_eq!(memory.reads, vec![(DATA + 3, 16), (DATA + 19, 16)]);
    assert_eq!(state, before);

    // AVX2 XCR0.YMM admission precedes source-memory access.
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b011);
    state.gpr[Register::Rax as usize] = DATA;
    let before = state.clone();
    let mut memory = VexAdmissionMemory::new(&code);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
    assert_eq!(state, before);
    assert!(memory.reads.is_empty());
    assert!(memory.writes.is_empty());

    for invalid in [
        [0xc4, 0xe2, 0x74, 0x04, 0x00], // wrong pp=00
        [0xc4, 0xe2, 0x76, 0x04, 0x00], // wrong pp=F3
        [0xc4, 0xe2, 0x77, 0x04, 0x00], // wrong pp=F2
        [0xc4, 0xe0, 0x75, 0x04, 0x00], // reserved map=0
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b111);
        state.gpr[Register::Rax as usize] = DATA;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(&invalid);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());
        assert!(memory.writes.is_empty());
    }
}

#[test]
fn a7_2d_vpmulhrsw_rounds_high_signed_products_without_saturation() {
    use long_decode::Ssse3IntKind as Kind;

    fn words(values: [i16; 8]) -> [u8; 16] {
        let mut bytes = [0u8; 16];
        for (lane, value) in values.into_iter().enumerate() {
            bytes[lane * 2..lane * 2 + 2].copy_from_slice(&value.to_le_bytes());
        }
        bytes
    }

    fn expected(values: [i16; 8], factors: [i16; 8]) -> [u8; 16] {
        let mut bytes = [0u8; 16];
        for lane in 0..8 {
            let product = i32::from(values[lane]) * i32::from(factors[lane]);
            let rounded_high = ((product + 0x4000) >> 15) as i16;
            bytes[lane * 2..lane * 2 + 2].copy_from_slice(&rounded_high.to_le_bytes());
        }
        bytes
    }

    // Products exercise +16383/+16384, -16384/-16383, a negative half-way
    // case (-49152 rounds to -1), an ordinary exact product and INT16_MIN^2.
    let values = [1, 1, -1, -1, 0, -3, i16::MIN, i16::MAX];
    let factors = [16383, 16384, 16384, 16383, 10923, 16384, i16::MIN, 2];
    let wanted = expected(values, factors);
    assert_eq!(i16::from_le_bytes([wanted[0], wanted[1]]), 0);
    assert_eq!(i16::from_le_bytes([wanted[2], wanted[3]]), 1);
    assert_eq!(i16::from_le_bytes([wanted[4], wanted[5]]), 0);
    assert_eq!(i16::from_le_bytes([wanted[6], wanted[7]]), 0);
    assert_eq!(i16::from_le_bytes([wanted[8], wanted[9]]), 0);
    assert_eq!(i16::from_le_bytes([wanted[10], wanted[11]]), -1);
    assert_eq!(i16::from_le_bytes([wanted[12], wanted[13]]), i16::MIN);

    for (w, prefix_w) in [(false, 0x71), (true, 0xf1)] {
        let code = [0xc4, 0xe2, prefix_w, 0x0b, 0xc2]; // dst xmm0, src1 xmm1, src2 xmm2
        let decoded =
            long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                .expect("VEX.128 VPMULHRSW decodes");
        assert_eq!(decoded.vex.unwrap().w, w);
        assert!(matches!(
            decoded.operation,
            Operation::VexSsse3Int {
                kind: Kind::Pmulhrsw,
                destination: 0,
                src1: 1,
                source: Sse3Source::Register(2),
                ..
            }
        ));
        let mut state = state_with(CR4_OSXSAVE);
        state.rflags = 0x8d7;
        state.sse.as_mut().unwrap().xmm[1] = words(values);
        state.sse.as_mut().unwrap().xmm[2] = words(factors);
        state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
        let flags_before = state.rflags;
        let mut memory = Ram::new(CODE, &code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Advanced),
            "{code:02x?}: {outcome:?}"
        );
        assert_eq!(state.sse.as_ref().unwrap().xmm[0], wanted);
        assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
        assert_eq!(state.rflags, flags_before);
    }

    let memory_code = [0xc4, 0xe2, 0x71, 0x0b, 0x00]; // src1 xmm1, src2 [rax]
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rax as usize] = DATA + 3;
    state.sse.as_mut().unwrap().xmm[1] = words(values);
    let mut memory = LogicTraceMemory {
        code: memory_code.to_vec(),
        data_base: DATA,
        data: vec![0; 0x100],
        reads: Vec::new(),
        fail_at: None,
    };
    memory.data[3..19].copy_from_slice(&words(factors));
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced));
    assert_eq!(memory.reads, vec![(DATA + 3, 16)]);
    assert_eq!(state.sse.as_ref().unwrap().xmm[0], wanted);

    for (code, value_register, factor_register) in [
        ([0xc4, 0xe2, 0x79, 0x0b, 0xc2], 0, 2), // dst aliases SRC1
        ([0xc4, 0xe2, 0x71, 0x0b, 0xc0], 1, 0), // dst aliases SRC2
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        state.sse.as_mut().unwrap().xmm[value_register] = words(values);
        state.sse.as_mut().unwrap().xmm[factor_register] = words(factors);
        let value_before = state.sse.as_ref().unwrap().xmm[value_register];
        let factor_before = state.sse.as_ref().unwrap().xmm[factor_register];
        let read_words = |bytes: [u8; 16]| {
            std::array::from_fn(|lane| i16::from_le_bytes([bytes[2 * lane], bytes[2 * lane + 1]]))
        };
        let expected = expected(read_words(value_before), read_words(factor_before));
        let mut memory = Ram::new(CODE, &code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(state.sse.as_ref().unwrap().xmm[0], expected);
    }

    // R/B extensions select destination xmm8, SRC1 xmm10, SRC2 xmm9.
    let code = [0xc4, 0x02, 0x29, 0x0b, 0xc1];
    let mut state = state_with(CR4_OSXSAVE);
    state.sse.as_mut().unwrap().xmm[10] = words(values);
    state.sse.as_mut().unwrap().xmm[9] = words(factors);
    let mut memory = Ram::new(CODE, &code);
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(state.sse.as_ref().unwrap().xmm[8], wanted);
}

#[test]
fn a7_2d_vpmulhrsw_bad_pp_and_wide_sibling_fault_before_commit() {
    for pp in [0x70, 0x72, 0x73] {
        let code = [0xc4, 0xe2, pp, 0x0b, 0x00];
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = 0x0000_7fff_ffff_fff8;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(&code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());
        assert!(memory.writes.is_empty());
    }

    let wide = [0xc4, 0xe2, 0x75, 0x0b, 0x00]; // valid AVX2 VEX.256 sibling
    let mut state = state_with(CR4_OSXSAVE);
    let before = state.clone();
    let mut memory = VexAdmissionMemory::new(&wide);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Unsupported { opcode: 0x0b }));
    assert_eq!(state, before);
    assert!(memory.reads.is_empty());
    assert!(memory.writes.is_empty());

    let code = [0xc4, 0xe2, 0x71, 0x0b, 0x00]; // VPMULHRSW xmm0,xmm1,[rax]
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rax as usize] = DATA + 0xffb;
    state.sse.as_mut().unwrap().xmm[1] = [0x11; 16];
    state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
    state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
    let before = state.clone();
    let mut memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data: vec![0; 0x100],
        reads: Vec::new(),
        fail_at: Some(DATA + 0x1000),
    };
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault)
        if fault.vector == 14 && fault.error_code == Some(0) && fault.linear_address == Some(DATA + 0x1000)));
    assert_eq!(memory.reads, vec![(DATA + 0xffb, 16)]);
    assert_eq!(state, before);
}

#[test]
fn a7_2d_vpalignr_vex128_exhausts_imm8_and_source_order() {
    use long_decode::Ssse3IntKind as Kind;

    let source1 = std::array::from_fn::<_, 16, _>(|lane| 0x80 + lane as u8);
    let source2 = std::array::from_fn::<_, 16, _>(|lane| 0x10 + lane as u8);

    for (w, prefix_w) in [(false, 0x71), (true, 0xf1)] {
        for immediate in 0..=255u8 {
            let code = [0xc4, 0xe3, prefix_w, 0x0f, 0xc2, immediate];
            let decoded =
                long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                    .expect("VEX.128 PALIGNR decodes");
            assert_eq!(decoded.vex.unwrap().w, w);
            assert!(matches!(
                decoded.operation,
                Operation::VexSsse3Int {
                    kind: Kind::Palignr,
                    destination: 0,
                    src1: 1,
                    source: Sse3Source::Register(2),
                    immediate: encoded,
                } if encoded == immediate
            ));

            let mut concatenated = [0u8; 32];
            concatenated[..16].copy_from_slice(&source2);
            concatenated[16..].copy_from_slice(&source1);
            let expected = std::array::from_fn(|lane| {
                concatenated
                    .get(usize::from(immediate) + lane)
                    .copied()
                    .unwrap_or(0)
            });
            let mut state = state_with(CR4_OSXSAVE);
            state.rflags = 0x8d7;
            state.sse.as_mut().unwrap().xmm[1] = source1;
            state.sse.as_mut().unwrap().xmm[2] = source2;
            state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
            let flags_before = state.rflags;
            let mut memory = Ram::new(CODE, &code);
            let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
            assert!(
                matches!(outcome, StepOutcome::Advanced),
                "imm={immediate}: {outcome:?}"
            );
            assert_eq!(
                state.sse.as_ref().unwrap().xmm[0],
                expected,
                "imm={immediate}"
            );
            assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
            assert_eq!(state.rflags, flags_before);
        }
    }

    // Unaligned exact m128 source2; imm=8 spans the end of SRC2 and start of SRC1.
    let code = [0xc4, 0xe3, 0x71, 0x0f, 0x00, 8];
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rax as usize] = DATA + 3;
    state.sse.as_mut().unwrap().xmm[1] = source1;
    let mut memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data: vec![0; 0x100],
        reads: Vec::new(),
        fail_at: None,
    };
    memory.data[3..19].copy_from_slice(&source2);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced));
    assert_eq!(memory.reads, vec![(DATA + 3, 16)]);
    let expected = std::array::from_fn(|lane| {
        let index = 8 + lane;
        if index < 16 {
            source2[index]
        } else {
            source1[index - 16]
        }
    });
    assert_eq!(state.sse.as_ref().unwrap().xmm[0], expected);

    for (code, src1_register, src2_register, immediate) in [
        ([0xc4, 0xe3, 0x79, 0x0f, 0xc2, 8], 0, 2, 8), // dst aliases SRC1; both contribute
        ([0xc4, 0xe3, 0x71, 0x0f, 0xc0, 8], 1, 0, 8), // dst aliases SRC2; both contribute
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        state.sse.as_mut().unwrap().xmm[src1_register] = source1;
        state.sse.as_mut().unwrap().xmm[src2_register] = source2;
        let mut concat = [0u8; 32];
        concat[..16].copy_from_slice(&source2);
        concat[16..].copy_from_slice(&source1);
        let expected =
            std::array::from_fn(|lane| concat.get(immediate + lane).copied().unwrap_or(0));
        let mut memory = Ram::new(CODE, &code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(state.sse.as_ref().unwrap().xmm[0], expected);
    }

    // R/B extensions select destination xmm8, SRC1 xmm10 and SRC2 xmm9.
    let code = [0xc4, 0x03, 0x29, 0x0f, 0xc1, 17];
    let mut state = state_with(CR4_OSXSAVE);
    state.sse.as_mut().unwrap().xmm[10] = source1;
    state.sse.as_mut().unwrap().xmm[9] = source2;
    let mut memory = Ram::new(CODE, &code);
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    let expected = std::array::from_fn(|lane| source1.get(1 + lane).copied().unwrap_or(0));
    assert_eq!(state.sse.as_ref().unwrap().xmm[8], expected);
}

#[test]
fn a7_2e_vpalignr_vex256_exhausts_imm8_and_memory_contract() {
    fn expected(source1: &[u8; 32], source2: &[u8; 32], immediate: u8) -> [u8; 32] {
        let mut result = [0; 32];
        for half in 0..2 {
            for lane in 0..16 {
                let index = usize::from(immediate) + lane;
                result[half * 16 + lane] = if index < 16 {
                    source2[half * 16 + index]
                } else if index < 32 {
                    source1[half * 16 + index - 16]
                } else {
                    0
                };
            }
        }
        result
    }

    let source1 = std::array::from_fn::<_, 32, _>(|lane| 0x80 + lane as u8);
    let source2 = std::array::from_fn::<_, 32, _>(|lane| 0x10 + lane as u8);
    for (w, p1) in [(false, 0x75), (true, 0xf5)] {
        for immediate in 0..=255u8 {
            let code = [0xc4, 0xe3, p1, 0x0f, 0xc2, immediate];
            let decoded =
                long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                    .expect("VEX.256 VPALIGNR decodes");
            assert_eq!(decoded.length, 6);
            assert_eq!(decoded.vex.unwrap().w, w);
            assert!(matches!(
                decoded.operation,
                Operation::VexSsse3Int {
                    kind: long_decode::Ssse3IntKind::Palignr,
                    destination: 0,
                    src1: 1,
                    source: Sse3Source::Register(2),
                    immediate: encoded,
                } if encoded == immediate
            ));
            let mut state = state_with(CR4_OSXSAVE);
            state.xcr0 = Some(0b111);
            state.rflags = 0x8d7;
            state.sse.as_mut().unwrap().xmm[1].copy_from_slice(&source1[..16]);
            state.sse.as_mut().unwrap().ymm_hi[1].copy_from_slice(&source1[16..]);
            state.sse.as_mut().unwrap().xmm[2].copy_from_slice(&source2[..16]);
            state.sse.as_mut().unwrap().ymm_hi[2].copy_from_slice(&source2[16..]);
            let flags = state.rflags;
            let mxcsr = state.sse.as_ref().unwrap().mxcsr;
            let mut memory = Ram::new(CODE, &code);
            assert!(matches!(
                execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                StepOutcome::Advanced
            ));
            let mut actual = state.sse.as_ref().unwrap().xmm[0].to_vec();
            actual.extend_from_slice(&state.sse.as_ref().unwrap().ymm_hi[0]);
            assert_eq!(
                actual,
                expected(&source1, &source2, immediate),
                "imm={immediate}"
            );
            assert_eq!(state.rflags, flags);
            assert_eq!(state.sse.as_ref().unwrap().mxcsr, mxcsr);
        }
    }

    // Destination aliases each input; immediate 8 consumes both source halves.
    for (code, destination, source1_reg, source2_reg) in [
        ([0xc4, 0xe3, 0x7d, 0x0f, 0xc2, 8], 0usize, 0usize, 2usize),
        ([0xc4, 0xe3, 0x75, 0x0f, 0xc0, 8], 0usize, 1usize, 0usize),
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b111);
        state.sse.as_mut().unwrap().xmm[source1_reg].copy_from_slice(&source1[..16]);
        state.sse.as_mut().unwrap().ymm_hi[source1_reg].copy_from_slice(&source1[16..]);
        state.sse.as_mut().unwrap().xmm[source2_reg].copy_from_slice(&source2[..16]);
        state.sse.as_mut().unwrap().ymm_hi[source2_reg].copy_from_slice(&source2[16..]);
        let mut memory = Ram::new(CODE, &code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        let mut actual = state.sse.as_ref().unwrap().xmm[destination].to_vec();
        actual.extend_from_slice(&state.sse.as_ref().unwrap().ymm_hi[destination]);
        assert_eq!(actual, expected(&source1, &source2, 8));
    }

    // VEX.R/vvvv/B extend destination/source1/source2 respectively. Imm8
    // consumes bytes from both YMM9 (SRC2) and YMM10 (SRC1), making B visible.
    let code = [0xc4, 0x03, 0x2d, 0x0f, 0xc1, 8]; // ymm8 = alignr(ymm10, ymm9, 8)
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b111);
    state.sse.as_mut().unwrap().xmm[10].copy_from_slice(&source1[..16]);
    state.sse.as_mut().unwrap().ymm_hi[10].copy_from_slice(&source1[16..]);
    state.sse.as_mut().unwrap().xmm[9].copy_from_slice(&source2[..16]);
    state.sse.as_mut().unwrap().ymm_hi[9].copy_from_slice(&source2[16..]);
    let mut memory = Ram::new(CODE, &code);
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    let mut actual = state.sse.as_ref().unwrap().xmm[8].to_vec();
    actual.extend_from_slice(&state.sse.as_ref().unwrap().ymm_hi[8]);
    assert_eq!(actual, expected(&source1, &source2, 8));

    // Unaligned SIB.X memory source reads exact m256 as two 16-byte accesses.
    let code = [0xc4, 0x23, 0x2d, 0x0f, 0x04, 0x20, 8];
    let address = DATA + 3;
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b111);
    state.gpr[Register::Rax as usize] = address - 0x100;
    state.gpr[Register::R12 as usize] = 0x100;
    state.sse.as_mut().unwrap().xmm[10].copy_from_slice(&source1[..16]);
    state.sse.as_mut().unwrap().ymm_hi[10].copy_from_slice(&source1[16..]);
    let mut data = vec![0; 0x1000];
    data[3..35].copy_from_slice(&source2);
    let mut memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data,
        reads: Vec::new(),
        fail_at: None,
    };
    let flags = state.rflags;
    let mxcsr = state.sse.as_ref().unwrap().mxcsr;
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(memory.reads, vec![(address, 16), (address + 16, 16)]);
    let mut actual = state.sse.as_ref().unwrap().xmm[8].to_vec();
    actual.extend_from_slice(&state.sse.as_ref().unwrap().ymm_hi[8]);
    assert_eq!(actual, expected(&source1, &source2, 8));
    assert_eq!(state.rflags, flags);
    assert_eq!(state.sse.as_ref().unwrap().mxcsr, mxcsr);

    // A fault in the second m256 chunk does not commit the destination or RIP.
    let code = [0xc4, 0xe3, 0x75, 0x0f, 0x00, 8];
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b111);
    state.gpr[Register::Rax as usize] = DATA + 3;
    state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
    state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
    state.sse.as_mut().unwrap().xmm[1].copy_from_slice(&source1[..16]);
    state.sse.as_mut().unwrap().ymm_hi[1].copy_from_slice(&source1[16..]);
    let before = state.clone();
    let mut memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data: vec![0; 0x100],
        reads: Vec::new(),
        fail_at: Some(DATA + 19),
    };
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault)
        if fault.vector == 14 && fault.error_code == Some(0) && fault.linear_address == Some(DATA + 19)));
    assert_eq!(memory.reads, vec![(DATA + 3, 16), (DATA + 19, 16)]);
    assert_eq!(state, before);

    // Bad pp and missing SSE/YMM state are rejected before reading m256.
    for p1 in [0x74, 0x76, 0x77] {
        let code = [0xc4, 0xe3, p1, 0x0f, 0x00, 8];
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b111);
        state.gpr[Register::Rax as usize] = DATA;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(&code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Fault(ref fault) if fault.vector == 6
        ));
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());
        assert!(memory.writes.is_empty());
    }
    for xcr0 in [0b101, 0b011] {
        let code = [0xc4, 0xe3, 0x75, 0x0f, 0x00, 8];
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(xcr0);
        state.gpr[Register::Rax as usize] = DATA;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(&code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Fault(ref fault) if fault.vector == 6
        ));
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());
        assert!(memory.writes.is_empty());
    }
}

#[test]
fn a7_2d_vpalignr_wrong_pp_and_memory_fault() {
    for pp in [0x70, 0x72, 0x73] {
        let code = [0xc4, 0xe3, pp, 0x0f, 0x00, 8];
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = 0x0000_7fff_ffff_fff8;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(&code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());
        assert!(memory.writes.is_empty());
    }

    let code = [0xc4, 0xe3, 0x71, 0x0f, 0x00, 16]; // PALIGNR xmm0,xmm1,[rax],16
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rax as usize] = DATA + 0xffb;
    state.sse.as_mut().unwrap().xmm[1] = [0x11; 16];
    state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
    state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
    let before = state.clone();
    let mut memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data: vec![0; 0x100],
        reads: Vec::new(),
        fail_at: Some(DATA + 0x1000),
    };
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault)
        if fault.vector == 14 && fault.error_code == Some(0) && fault.linear_address == Some(DATA + 0x1000)));
    assert_eq!(memory.reads, vec![(DATA + 0xffb, 16)]);
    assert_eq!(state, before);
}

#[test]
fn a7_2d_vpshufb_wrong_pp_is_ud_before_memory_access() {
    let valid128 = [0xc4, 0xe2, 0x71, 0x00, 0x00];
    let mut state = state_with(0);
    state.xcr0 = Some(0b001);
    state.gpr[Register::Rax as usize] = 0x0000_7fff_ffff_fff8;
    let before = state.clone();
    let mut memory = VexAdmissionMemory::new(&valid128);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
    assert_eq!(state, before);
    assert!(memory.reads.is_empty());
    assert!(memory.writes.is_empty());

    for code in [
        &[0xc4, 0xe2, 0x70, 0x00, 0x00][..], // pp=00
        &[0xc4, 0xe2, 0x72, 0x00, 0x00][..], // pp=F3
        &[0xc4, 0xe2, 0x73, 0x00, 0x00][..], // pp=F2
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = DATA;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());
        assert!(memory.writes.is_empty());
    }
}

#[test]
fn a7_2d_vex128_sse41_minmax_covers_all_signed_and_unsigned_forms() {
    use long_decode::Sse41Kind as Kind;

    let forms = [
        (0x38, Kind::Pminsb, 1, true, false),
        (0x39, Kind::Pminsd, 4, true, false),
        (0x3a, Kind::Pminuw, 2, false, false),
        (0x3b, Kind::Pminud, 4, false, false),
        (0x3c, Kind::Pmaxsb, 1, true, true),
        (0x3d, Kind::Pmaxsd, 4, true, true),
        (0x3e, Kind::Pmaxuw, 2, false, true),
        (0x3f, Kind::Pmaxud, 4, false, true),
    ];
    let first = [
        0x80, 0x7f, 0x01, 0xff, 0x00, 0x80, 0xfe, 0x02, 0xff, 0x00, 0x80, 0x7f, 0x11, 0xee, 0x44,
        0xbb,
    ];
    let second = [
        0x80, 0x80, 0xff, 0x01, 0x00, 0x80, 0x02, 0xfe, 0x00, 0xff, 0x7f, 0x80, 0x11, 0xee, 0x44,
        0xbb,
    ];
    let expected =
        |kind: Kind, width: usize, signed: bool, maximum: bool, a: &[u8; 16], b: &[u8; 16]| {
            let mut result = [0u8; 16];
            for lane in 0..16 / width {
                let start = lane * width;
                let left_bits = (0..width).fold(0u64, |bits, index| {
                    bits | (u64::from(a[start + index]) << (index * 8))
                });
                let right_bits = (0..width).fold(0u64, |bits, index| {
                    bits | (u64::from(b[start + index]) << (index * 8))
                });
                let sign = 1u64 << (width * 8 - 1);
                let left = if signed {
                    ((left_bits ^ sign) as i64) - sign as i64
                } else {
                    left_bits as i64
                };
                let right = if signed {
                    ((right_bits ^ sign) as i64) - sign as i64
                } else {
                    right_bits as i64
                };
                let choose_left = if maximum {
                    left >= right
                } else {
                    left <= right
                };
                let chosen = if choose_left { left_bits } else { right_bits };
                for index in 0..width {
                    result[start + index] = (chosen >> (index * 8)) as u8;
                }
            }
            let _ = kind;
            result
        };

    for (opcode, kind, width, signed, maximum) in forms {
        let wanted = expected(kind, width, signed, maximum, &first, &second);
        for (w, pp_w) in [(false, 0x71), (true, 0xf1)] {
            let code = [0xc4, 0xe2, pp_w, opcode, 0xc2]; // xmm0 = xmm1 min/max xmm2
            let decoded =
                long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                    .expect("VEX.128 SSE4.1 min/max decodes");
            assert_eq!(decoded.vex.unwrap().w, w);
            assert!(matches!(decoded.operation, Operation::VexSse41Binary {
                kind: decoded_kind, destination: 0, src1: 1, source: Sse3Source::Register(2), immediate: 0
            } if decoded_kind == kind));

            let mut state = state_with(CR4_OSXSAVE);
            state.rflags = 0x8d7;
            state.sse.as_mut().unwrap().xmm[1] = first;
            state.sse.as_mut().unwrap().xmm[2] = second;
            state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
            let flags = state.rflags;
            let mxcsr = state.sse.as_ref().unwrap().mxcsr;
            let mut memory = Ram::new(CODE, &code);
            let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
            assert!(
                matches!(outcome, StepOutcome::Advanced),
                "{code:02x?}: {outcome:?}"
            );
            assert_eq!(state.sse.as_ref().unwrap().xmm[0], wanted, "{code:02x?}");
            assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
            assert_eq!(state.rflags, flags);
            assert_eq!(state.sse.as_ref().unwrap().mxcsr, mxcsr);
        }

        // Memory-source form is unaligned and reads exactly the architectural m128.
        let code = [0xc4, 0xe2, 0x71, opcode, 0x00]; // xmm0 = xmm1 min/max [rax]
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = DATA + 3;
        state.sse.as_mut().unwrap().xmm[1] = first;
        let mut contents = vec![0u8; 0x40];
        contents[3..19].copy_from_slice(&second);
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: DATA,
            data: contents,
            reads: Vec::new(),
            fail_at: None,
        };
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Advanced),
            "{code:02x?}: {outcome:?}"
        );
        assert_eq!(memory.reads, vec![(DATA + 3, 16)]);
        assert_eq!(state.sse.as_ref().unwrap().xmm[0], wanted, "{code:02x?}");
    }

    for (destination, modrm) in [(1, 0xca), (2, 0xd2)] {
        // dst=SRC1, dst=SRC2
        let code = [0xc4, 0xe2, 0x71, 0x38, modrm];
        let mut state = state_with(CR4_OSXSAVE);
        state.sse.as_mut().unwrap().xmm[1] = first;
        state.sse.as_mut().unwrap().xmm[2] = second;
        let mut memory = Ram::new(CODE, &code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(
            state.sse.as_ref().unwrap().xmm[destination],
            expected(Kind::Pminsb, 1, true, false, &first, &second)
        );
    }

    // Extended ModRM.reg and r/m plus VEX.vvvv address three high XMMs.
    let code = [0xc4, 0x02, 0x29, 0x38, 0xc1]; // xmm8 = xmm10 min signed-byte xmm9
    let decoded = long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
        .expect("extended min/max registers decode");
    assert!(matches!(
        decoded.operation,
        Operation::VexSse41Binary {
            kind: Kind::Pminsb,
            destination: 8,
            src1: 10,
            source: Sse3Source::Register(9),
            immediate: 0,
        }
    ));
    let mut state = state_with(CR4_OSXSAVE);
    state.sse.as_mut().unwrap().xmm[10] = first;
    state.sse.as_mut().unwrap().xmm[9] = second;
    let mut memory = Ram::new(CODE, &code);
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(
        state.sse.as_ref().unwrap().xmm[8],
        expected(Kind::Pminsb, 1, true, false, &first, &second)
    );

    // A fault in the second page must not commit destination or RIP.
    let code = [0xc4, 0xe2, 0x71, 0x38, 0x00]; // xmm0 = xmm1 min signed-byte [rax]
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rax as usize] = DATA + 0xffb;
    state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
    state.sse.as_mut().unwrap().xmm[1] = first;
    state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
    let before = state.clone();
    let mut memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data: vec![0; 0x100],
        reads: Vec::new(),
        fail_at: Some(DATA + 0x1000),
    };
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault)
        if fault.vector == 14 && fault.error_code == Some(0) && fault.linear_address == Some(DATA + 0x1000)));
    assert_eq!(memory.reads, vec![(DATA + 0xffb, 16)]);
    assert_eq!(state, before);
}

#[test]
fn a7_2d_vex128_sse41_minmax_rejects_wrong_pp_before_access() {
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rax as usize] = 0x0000_7fff_ffff_fff8;
    let before = state.clone();
    for pp in [0x70, 0x72, 0x73] {
        let code = [0xc4, 0xe2, pp, 0x38, 0x00];
        let mut memory = VexAdmissionMemory::new(&code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());
        assert!(memory.writes.is_empty());
    }
}

#[test]
fn a7_2e_vex256_sse41_minmax_covers_l1_forms_memory_aliases_and_gates() {
    use long_decode::Sse41Kind as Kind;

    let forms = [
        (0x38, Kind::Pminsb, 1, true, false),
        (0x39, Kind::Pminsd, 4, true, false),
        (0x3a, Kind::Pminuw, 2, false, false),
        (0x3b, Kind::Pminud, 4, false, false),
        (0x3c, Kind::Pmaxsb, 1, true, true),
        (0x3d, Kind::Pmaxsd, 4, true, true),
        (0x3e, Kind::Pmaxuw, 2, false, true),
        (0x3f, Kind::Pmaxud, 4, false, true),
    ];
    let expected = |width: usize, signed: bool, maximum: bool, a: &[u8; 32], b: &[u8; 32]| {
        let mut result = [0u8; 32];
        let sign = 1u64 << (width * 8 - 1);
        for lane in 0..32 / width {
            let read = |bytes: &[u8; 32]| {
                (0..width).fold(0u64, |raw, byte| {
                    raw | (u64::from(bytes[lane * width + byte]) << (byte * 8))
                })
            };
            let (left_bits, right_bits) = (read(a), read(b));
            let compare = |raw: u64| {
                if signed {
                    ((raw ^ sign) as i64) - sign as i64
                } else {
                    raw as i64
                }
            };
            let choose_left = if maximum {
                compare(left_bits) >= compare(right_bits)
            } else {
                compare(left_bits) <= compare(right_bits)
            };
            let chosen = if choose_left { left_bits } else { right_bits };
            for byte in 0..width {
                result[lane * width + byte] = (chosen >> (byte * 8)) as u8;
            }
        }
        result
    };

    for (opcode, kind, width, signed, maximum) in forms {
        let mut first = [0u8; 32];
        let mut second = [0u8; 32];
        let lanes_per_half = 16 / width;
        let sign = 1u64 << (width * 8 - 1);
        let max = (1u64 << (width * 8)) - 1;
        let a = [sign, max, 0, sign - 1];
        let b = [sign - 1, sign, 0, max];
        for lane in 0..32 / width {
            // Offset the pattern in the high 128-bit half so accidental lane
            // duplication or cross-lane comparisons cannot match the oracle.
            let pattern = (lane + usize::from(lane >= lanes_per_half)) % 4;
            for byte in 0..width {
                first[lane * width + byte] = (a[pattern] >> (byte * 8)) as u8;
                second[lane * width + byte] = (b[pattern] >> (byte * 8)) as u8;
            }
        }
        let wanted = expected(width, signed, maximum, &first, &second);
        for (w, p1) in [(false, 0x75), (true, 0xf5)] {
            // YMM0 = YMM1 min/max YMM2. W is ignored by all eight forms.
            let code = [0xc4, 0xe2, p1, opcode, 0xc2];
            let decoded =
                long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                    .unwrap_or_else(|error| panic!("{code:02x?}: {error:?}"));
            assert_eq!(decoded.vex.unwrap().w, w, "{code:02x?}");
            assert_eq!(decoded.vex.unwrap().l, true, "{code:02x?}");
            assert!(
                matches!(decoded.operation, Operation::VexSse41Binary {
                kind: decoded_kind, destination: 0, src1: 1,
                source: Sse3Source::Register(2), immediate: 0
            } if decoded_kind == kind),
                "{code:02x?}: {:?}",
                decoded.operation
            );

            let mut state = state_with(CR4_OSXSAVE);
            state.rflags = 0x8d7;
            state.sse.as_mut().unwrap().xmm[1].copy_from_slice(&first[..16]);
            state.sse.as_mut().unwrap().ymm_hi[1].copy_from_slice(&first[16..]);
            state.sse.as_mut().unwrap().xmm[2].copy_from_slice(&second[..16]);
            state.sse.as_mut().unwrap().ymm_hi[2].copy_from_slice(&second[16..]);
            state.sse.as_mut().unwrap().xmm[0] = [0xa5; 16];
            state.sse.as_mut().unwrap().ymm_hi[0] = [0x5a; 16];
            let flags = state.rflags;
            let mxcsr = state.sse.as_ref().unwrap().mxcsr;
            let mut memory = Ram::new(CODE, &code);
            let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
            assert!(
                matches!(outcome, StepOutcome::Advanced),
                "{code:02x?}: {outcome:?}"
            );
            assert_eq!(
                state.sse.as_ref().unwrap().xmm[0],
                wanted[..16],
                "{code:02x?}"
            );
            assert_eq!(
                state.sse.as_ref().unwrap().ymm_hi[0],
                wanted[16..],
                "{code:02x?}"
            );
            assert_eq!(state.rflags, flags);
            assert_eq!(state.sse.as_ref().unwrap().mxcsr, mxcsr);
        }

        // Both destination aliases consume the original input vectors.
        for (destination, modrm, first_index, second_index) in [(1, 0xca, 1, 2), (2, 0xd2, 1, 2)] {
            let code = [0xc4, 0xe2, 0x75, opcode, modrm];
            let mut state = state_with(CR4_OSXSAVE);
            state.sse.as_mut().unwrap().xmm[first_index].copy_from_slice(&first[..16]);
            state.sse.as_mut().unwrap().ymm_hi[first_index].copy_from_slice(&first[16..]);
            state.sse.as_mut().unwrap().xmm[second_index].copy_from_slice(&second[..16]);
            state.sse.as_mut().unwrap().ymm_hi[second_index].copy_from_slice(&second[16..]);
            let mut memory = Ram::new(CODE, &code);
            assert!(matches!(
                execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                StepOutcome::Advanced
            ));
            assert_eq!(state.sse.as_ref().unwrap().xmm[destination], wanted[..16]);
            assert_eq!(
                state.sse.as_ref().unwrap().ymm_hi[destination],
                wanted[16..]
            );
        }

        // Extended destination, vvvv source and ModRM.r/m source exercise R/B
        // plus the high VEX.vvvv register index in the 256-bit path.
        let code = [0xc4, 0x02, 0x2d, opcode, 0xc1]; // ymm8 = ymm10 min/max ymm9
        let mut state = state_with(CR4_OSXSAVE);
        state.sse.as_mut().unwrap().xmm[10].copy_from_slice(&first[..16]);
        state.sse.as_mut().unwrap().ymm_hi[10].copy_from_slice(&first[16..]);
        state.sse.as_mut().unwrap().xmm[9].copy_from_slice(&second[..16]);
        state.sse.as_mut().unwrap().ymm_hi[9].copy_from_slice(&second[16..]);
        let mut memory = Ram::new(CODE, &code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(state.sse.as_ref().unwrap().xmm[8], wanted[..16]);
        assert_eq!(state.sse.as_ref().unwrap().ymm_hi[8], wanted[16..]);

        // Unaligned m256 source is read as two exact 16-byte chunks.
        let code = [0xc4, 0xe2, 0x75, opcode, 0x00]; // ymm0 = ymm1 min/max [rax]
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = DATA + 3;
        state.sse.as_mut().unwrap().xmm[1].copy_from_slice(&first[..16]);
        state.sse.as_mut().unwrap().ymm_hi[1].copy_from_slice(&first[16..]);
        let mut contents = vec![0u8; 0x1040];
        contents[3..35].copy_from_slice(&second);
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: DATA,
            data: contents,
            reads: Vec::new(),
            fail_at: None,
        };
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(memory.reads, vec![(DATA + 3, 16), (DATA + 19, 16)]);
        assert_eq!(state.sse.as_ref().unwrap().xmm[0], wanted[..16]);
        assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], wanted[16..]);

        // A fault in the second chunk leaves all vector state and RIP intact.
        state.rip = CODE;
        state.gpr[Register::Rax as usize] = DATA + 0xff0;
        state.sse.as_mut().unwrap().xmm[0] = [0xa5; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0x5a; 16];
        let before = state.clone();
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: DATA,
            data: vec![0; 0x1000],
            reads: Vec::new(),
            fail_at: Some(DATA + 0x1000),
        };
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault)
            if fault.vector == 14 && fault.error_code == Some(0) && fault.linear_address == Some(DATA + 0x1000)));
        assert_eq!(memory.reads, vec![(DATA + 0xff0, 16), (DATA + 0x1000, 16)]);
        assert_eq!(state, before);
    }

    // Wrong mandatory prefixes are #UD before any source-memory access.
    for opcode in 0x38..=0x3f {
        for p1 in [0x54, 0x56, 0x57] {
            let code = [0xc4, 0xe2, p1, opcode, 0x00];
            let mut state = state_with(CR4_OSXSAVE);
            state.gpr[Register::Rax as usize] = DATA;
            let before = state.clone();
            let mut memory = VexAdmissionMemory::new(&code);
            let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
            assert!(
                matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6),
                "{code:02x?}: {outcome:?}"
            );
            assert_eq!(state, before);
            assert!(memory.reads.is_empty());
            assert!(memory.writes.is_empty());
        }
    }

    // The valid L=1 form requires XCR0.YMM before any data read.
    let code = [0xc4, 0xe2, 0x75, 0x38, 0x00];
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b011);
    state.gpr[Register::Rax as usize] = DATA;
    let before = state.clone();
    let mut memory = VexAdmissionMemory::new(&code);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
    assert_eq!(state, before);
    assert!(memory.reads.is_empty());
    assert!(memory.writes.is_empty());
}

#[test]
fn a7_2d_vex128_pmovsxzx_bw_extend_only_low_m64() {
    let input = [0x00, 0x7f, 0x80, 0xff, 0x01, 0xfe, 0x55, 0xaa];
    let mut signed_expected = [0u8; 16];
    let mut unsigned_expected = [0u8; 16];
    for (lane, byte) in input.into_iter().enumerate() {
        signed_expected[lane * 2..lane * 2 + 2]
            .copy_from_slice(&i16::from(byte as i8).to_le_bytes());
        unsigned_expected[lane * 2..lane * 2 + 2].copy_from_slice(&i16::from(byte).to_le_bytes());
    }

    for (opcode, sign_extend, wanted) in [
        (0x20, true, signed_expected),
        (0x30, false, unsigned_expected),
    ] {
        for (w, prefix_w) in [(false, 0x79), (true, 0xf9)] {
            let code = [0xc4, 0xe2, prefix_w, opcode, 0xc1]; // dst xmm0, source xmm1
            let decoded =
                long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                    .expect("VEX.128 byte-to-word widening decodes");
            assert_eq!(decoded.vex.unwrap().w, w);
            assert!(matches!(decoded.operation, Operation::VexSse41Widen {
                sign_extend: decoded_sign, source_element_bytes: 1, destination_element_bytes: 2,
                destination: 0, source: Sse3Source::Register(1)
            } if decoded_sign == sign_extend));

            let mut state = state_with(CR4_OSXSAVE);
            state.rflags = 0x8d7;
            let xmm = state.sse.as_mut().unwrap().xmm[1].as_mut();
            xmm[..8].copy_from_slice(&input);
            xmm[8..].fill(0x80); // poison unused register bytes
            state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
            let flags = state.rflags;
            let mxcsr = state.sse.as_ref().unwrap().mxcsr;
            let mut memory = Ram::new(CODE, &code);
            let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
            assert!(
                matches!(outcome, StepOutcome::Advanced),
                "{code:02x?}: {outcome:?}"
            );
            assert_eq!(state.sse.as_ref().unwrap().xmm[0], wanted);
            assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
            assert_eq!(state.rflags, flags);
            assert_eq!(state.sse.as_ref().unwrap().mxcsr, mxcsr);
        }

        // Destination aliases the register source; capture the source before commit.
        let code = [0xc4, 0xe2, 0x79, opcode, 0xc0];
        let mut state = state_with(CR4_OSXSAVE);
        state.sse.as_mut().unwrap().xmm[0][..8].copy_from_slice(&input);
        let mut memory = Ram::new(CODE, &code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(state.sse.as_ref().unwrap().xmm[0], wanted);
    }

    // High destination/source indices prove VEX.R/B extension; vvvv remains reserved.
    let code = [0xc4, 0x02, 0x79, 0x20, 0xc1]; // xmm8 = sign-extend low bytes of xmm9
    let decoded = long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
        .expect("extended widening registers decode");
    assert!(matches!(
        decoded.operation,
        Operation::VexSse41Widen {
            sign_extend: true,
            source_element_bytes: 1,
            destination_element_bytes: 2,
            destination: 8,
            source: Sse3Source::Register(9)
        }
    ));
    let mut high_state = state_with(CR4_OSXSAVE);
    high_state.sse.as_mut().unwrap().xmm[9][..8].copy_from_slice(&input);
    let mut high_memory = Ram::new(CODE, &code);
    assert!(matches!(
        execute::step(&mut high_state, &mut high_memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(high_state.sse.as_ref().unwrap().xmm[8], signed_expected);

    for opcode in [0x20, 0x30] {
        // Unaligned source at DATA+3 reads exactly eight bytes.
        let code = [0xc4, 0xe2, 0x79, opcode, 0x00];
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = DATA + 3;
        let mut contents = vec![0x6d; 0x1000];
        contents[3..11].copy_from_slice(&input);
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: DATA,
            data: contents,
            reads: Vec::new(),
            fail_at: None,
        };
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(memory.reads, vec![(DATA + 3, 8)]);
        assert_eq!(
            state.sse.as_ref().unwrap().xmm[0],
            if opcode == 0x20 {
                signed_expected
            } else {
                unsigned_expected
            }
        );

        // A source ending at a page edge still reads exactly m64, with no wider access.
        state.rip = CODE;
        state.gpr[Register::Rax as usize] = DATA + 0xff8;
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: DATA,
            data: vec![0; 0x1000],
            reads: Vec::new(),
            fail_at: None,
        };
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(memory.reads, vec![(DATA + 0xff8, 8)]);

        // Crossing the following page faults without destination/RIP commit.
        state.rip = CODE;
        state.gpr[Register::Rax as usize] = DATA + 0xffd;
        state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
        let before = state.clone();
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: DATA,
            data: vec![0; 0x1000],
            reads: Vec::new(),
            fail_at: Some(DATA + 0x1000),
        };
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault)
            if fault.vector == 14 && fault.error_code == Some(0) && fault.linear_address == Some(DATA + 0x1000)));
        assert_eq!(memory.reads, vec![(DATA + 0xffd, 8)]);
        assert_eq!(state, before);
    }
}

#[test]
fn a7_2e_vex256_pmovsxzx_bw_extend_m128_with_aliases_faults_and_gates() {
    let input = [
        0x00, 0x7f, 0x80, 0xff, 0x01, 0xfe, 0x55, 0xaa, 0x80, 0x7f, 0xff, 0x00, 0xaa, 0x55, 0xfe,
        0x01,
    ];
    let mut signed_expected = [0u8; 32];
    let mut unsigned_expected = [0u8; 32];
    for (lane, byte) in input.into_iter().enumerate() {
        signed_expected[lane * 2..lane * 2 + 2]
            .copy_from_slice(&i16::from(byte as i8).to_le_bytes());
        unsigned_expected[lane * 2..lane * 2 + 2].copy_from_slice(&i16::from(byte).to_le_bytes());
    }

    for (opcode, sign_extend, wanted) in [
        (0x20, true, signed_expected),
        (0x30, false, unsigned_expected),
    ] {
        for (w, prefix_w) in [(false, 0x7d), (true, 0xfd)] {
            let code = [0xc4, 0xe2, prefix_w, opcode, 0xc1]; // dst ymm0, source xmm1
            let decoded =
                long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                    .expect("VEX.256 byte-to-word widening decodes");
            assert_eq!(decoded.vex.unwrap().w, w);
            assert!(matches!(decoded.operation, Operation::VexSse41Widen {
                sign_extend: decoded_sign, source_element_bytes: 1, destination_element_bytes: 2,
                destination: 0, source: Sse3Source::Register(1)
            } if decoded_sign == sign_extend));

            let mut state = state_with(CR4_OSXSAVE);
            state.xcr0 = Some(0b111);
            state.rflags = 0x8d7;
            state.sse.as_mut().unwrap().xmm[1] = input;
            let flags = state.rflags;
            let mxcsr = state.sse.as_ref().unwrap().mxcsr;
            let mut memory = Ram::new(CODE, &code);
            assert!(matches!(
                execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                StepOutcome::Advanced
            ));
            let mut actual = state.sse.as_ref().unwrap().xmm[0].to_vec();
            actual.extend_from_slice(&state.sse.as_ref().unwrap().ymm_hi[0]);
            assert_eq!(actual, wanted, "opcode {opcode:02x}, W={w}");
            assert_eq!(state.rflags, flags);
            assert_eq!(state.sse.as_ref().unwrap().mxcsr, mxcsr);
        }

        // Aliasing destination with the XMM source still reads all 16 source bytes first.
        let code = [0xc4, 0xe2, 0x7d, opcode, 0xc9]; // ymm1 = widen(xmm1)
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b111);
        state.sse.as_mut().unwrap().xmm[1] = input;
        let mut memory = Ram::new(CODE, &code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        let mut actual = state.sse.as_ref().unwrap().xmm[1].to_vec();
        actual.extend_from_slice(&state.sse.as_ref().unwrap().ymm_hi[1]);
        assert_eq!(actual, wanted, "opcode {opcode:02x}, alias");

        // VEX.R and VEX.B extend the destination and XMM source indices.
        let code = [0xc4, 0x02, 0x7d, opcode, 0xc1]; // ymm8 = widen(xmm9)
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b111);
        state.sse.as_mut().unwrap().xmm[9] = input;
        let mut memory = Ram::new(CODE, &code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        let mut actual = state.sse.as_ref().unwrap().xmm[8].to_vec();
        actual.extend_from_slice(&state.sse.as_ref().unwrap().ymm_hi[8]);
        assert_eq!(
            actual, wanted,
            "opcode {opcode:02x}, R/B extended registers"
        );

        // Unaligned m128 at a page edge is read as exactly 16 source bytes.
        let code = [0xc4, 0xe2, 0x7d, opcode, 0x00]; // ymm0 = widen([rax])
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b111);
        state.gpr[Register::Rax as usize] = DATA + 3;
        let mut contents = vec![0x6d; 0x1000];
        contents[3..19].copy_from_slice(&input);
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: DATA,
            data: contents,
            reads: Vec::new(),
            fail_at: None,
        };
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(memory.reads, vec![(DATA + 3, 16)]);
        let mut actual = state.sse.as_ref().unwrap().xmm[0].to_vec();
        actual.extend_from_slice(&state.sse.as_ref().unwrap().ymm_hi[0]);
        assert_eq!(actual, wanted, "opcode {opcode:02x}, m128");

        // A crossing-page source faults without committing either YMM half or RIP.
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b111);
        state.rip = CODE;
        state.gpr[Register::Rax as usize] = DATA + 0xff8;
        state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
        let before = state.clone();
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: DATA,
            data: vec![0; 0x1000],
            reads: Vec::new(),
            fail_at: Some(DATA + 0x1000),
        };
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault)
            if fault.vector == 14 && fault.error_code == Some(0) && fault.linear_address == Some(DATA + 0x1000)));
        assert_eq!(memory.reads, vec![(DATA + 0xff8, 16)]);
        assert_eq!(state, before);

        // Missing AVX2 YMM state is rejected before the m128 read.
        for xcr0 in [0b101, 0b011] {
            let mut state = state_with(CR4_OSXSAVE);
            state.xcr0 = Some(xcr0);
            state.gpr[Register::Rax as usize] = DATA;
            let before = state.clone();
            let mut memory = VexAdmissionMemory::new(&code);
            let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
            assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
            assert_eq!(state, before);
            assert!(memory.reads.is_empty());
            assert!(memory.writes.is_empty());
        }

        for invalid in [
            [0xc4, 0xe2, 0x7c, opcode, 0x00], // wrong pp=00
            [0xc4, 0xe2, 0x7e, opcode, 0x00], // wrong pp=F3
            [0xc4, 0xe2, 0x7f, opcode, 0x00], // wrong pp=F2
            [0xc4, 0xe0, 0x7d, opcode, 0x00], // wrong map
            [0xc4, 0xe2, 0x75, opcode, 0x00], // non-reserved vvvv
        ] {
            let mut state = state_with(CR4_OSXSAVE);
            state.xcr0 = Some(0b111);
            state.gpr[Register::Rax as usize] = DATA;
            let before = state.clone();
            let mut memory = VexAdmissionMemory::new(&invalid);
            let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
            assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
            assert_eq!(state, before);
            assert!(memory.reads.is_empty());
            assert!(memory.writes.is_empty());
        }
    }

    // Extended destination and memory SIB.X prove R/X decoding at AVX2 width.
    let opcode = 0x20;
    let code = [0xc4, 0x22, 0x7d, opcode, 0x04, 0x20]; // ymm8 = sign-extend m128 via R12 index
    let data_address = DATA + 3;
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b111);
    state.gpr[Register::Rax as usize] = data_address - 0x100;
    state.gpr[Register::R12 as usize] = 0x100;
    let mut contents = vec![0; 0x1000];
    contents[3..19].copy_from_slice(&input);
    let mut memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data: contents,
        reads: Vec::new(),
        fail_at: None,
    };
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(memory.reads, vec![(data_address, 16)]);
    let mut actual = state.sse.as_ref().unwrap().xmm[8].to_vec();
    actual.extend_from_slice(&state.sse.as_ref().unwrap().ymm_hi[8]);
    assert_eq!(actual, signed_expected);
}

#[test]
fn a7_2d_pmovsxzx_bw_l0_alignment_check_faults_before_m64_read() {
    let ring3 = AccessContext {
        privilege: od_isa::PrivilegeLevel::Ring3,
        ..AccessContext::default()
    };
    let address = DATA + 1;
    for opcode in [0x20, 0x30] {
        let code = [0xc4, 0xe2, 0x79, opcode, 0x00]; // L0 m64 source [rax]
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = address;
        state.rflags |= 1 << 18; // RFLAGS.AC
        state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
        let before = state.clone();
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: DATA,
            data: vec![0x37; 0x100],
            reads: Vec::new(),
            fail_at: None,
        };
        let outcome = execute::step(&mut state, &mut memory, ring3).unwrap();
        assert_eq!(
            outcome,
            StepOutcome::Fault(ArchitecturalFault {
                vector: 17,
                error_code: Some(0),
                linear_address: None,
            }),
            "opcode {opcode:02x}"
        );
        assert_eq!(state, before, "opcode {opcode:02x}");
        assert!(memory.reads.is_empty(), "#AC precedes the m64 read");

        // Clearing AC disables the fault and performs one exact m64 read.
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = address;
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: DATA,
            data: vec![0x37; 0x100],
            reads: Vec::new(),
            fail_at: None,
        };
        assert_eq!(
            execute::step(&mut state, &mut memory, ring3).unwrap(),
            StepOutcome::Advanced,
            "opcode {opcode:02x}"
        );
        assert_eq!(memory.reads, vec![(address, 8)]);
    }
}

#[test]
fn a7_2d_pmovsxzx_bw_invalid_fields_and_other_wide_siblings_fail_closed() {
    for pp in [0x78, 0x7a, 0x7b] {
        // wrong pp; memory address is deliberately noncanonical
        let code = [0xc4, 0xe2, pp, 0x20, 0x00];
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = 0x0000_7fff_ffff_fff8;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(&code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());
    }

    for code in [
        &[0xc4, 0xe2, 0x71, 0x20, 0x00][..], // non-reserved vvvv
        &[0xc4, 0xe2, 0x71, 0x30, 0x00][..],
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = 0x0000_7fff_ffff_fff8;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());
    }

    for opcode in [0x22, 0x32] {
        let code = [0xc4, 0xe2, 0x7d, opcode, 0x00]; // another valid but unimplemented AVX2 sibling
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = 0x0000_7fff_ffff_fff8;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(&code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Unsupported { opcode: op } if op == opcode));
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());
    }
}

#[test]
fn a7_2d_pmovsxzx_bw_xcr0_gate_precedes_m64_read() {
    let code = [0xc4, 0xe2, 0x79, 0x20, 0x00]; // VPMOVSXBW xmm0,[rax]
    for xcr0 in [0b101, 0b011] {
        // missing SSE, then missing YMM
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(xcr0);
        state.gpr[Register::Rax as usize] = 0x0000_7fff_ffff_fff8;
        state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(&code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());
        assert!(memory.writes.is_empty());
    }
}

#[test]
fn a7_2d_vex128_pmovsxzx_wd_extend_low_four_words() {
    let input_words = [0x0000u16, 0x7fff, 0x8000, 0xffff];
    let mut input = [0u8; 8];
    let mut sign_expected = [0u8; 16];
    let mut zero_expected = [0u8; 16];
    for (lane, word) in input_words.into_iter().enumerate() {
        input[lane * 2..lane * 2 + 2].copy_from_slice(&word.to_le_bytes());
        let signed = i32::from(word as i16);
        let unsigned = i32::from(word);
        sign_expected[lane * 4..lane * 4 + 4].copy_from_slice(&signed.to_le_bytes());
        zero_expected[lane * 4..lane * 4 + 4].copy_from_slice(&unsigned.to_le_bytes());
    }

    for (opcode, sign_extend, expected) in
        [(0x23, true, sign_expected), (0x33, false, zero_expected)]
    {
        for (w, prefix_w) in [(false, 0x79), (true, 0xf9)] {
            let code = [0xc4, 0xe2, prefix_w, opcode, 0xc1]; // dst xmm0, source xmm1
            let decoded =
                long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                    .expect("VEX.128 word-to-dword widening decodes");
            assert_eq!(decoded.vex.unwrap().w, w);
            assert!(matches!(decoded.operation, Operation::VexSse41Widen {
                sign_extend: decoded_sign, source_element_bytes: 2, destination_element_bytes: 4,
                destination: 0,
                source: Sse3Source::Register(1)
            } if decoded_sign == sign_extend));
            let mut state = state_with(CR4_OSXSAVE);
            state.rflags = 0x8d7;
            state.sse.as_mut().unwrap().xmm[1][..8].copy_from_slice(&input);
            state.sse.as_mut().unwrap().xmm[1][8..].fill(0xff); // poison ignored words
            state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
            let flags = state.rflags;
            let mxcsr = state.sse.as_ref().unwrap().mxcsr;
            let mut memory = Ram::new(CODE, &code);
            assert!(matches!(
                execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                StepOutcome::Advanced
            ));
            assert_eq!(state.sse.as_ref().unwrap().xmm[0], expected);
            assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
            assert_eq!(state.rflags, flags);
            assert_eq!(state.sse.as_ref().unwrap().mxcsr, mxcsr);
        }

        // Destination aliases the low-eight-byte XMM source.
        let code = [0xc4, 0xe2, 0x79, opcode, 0xc0];
        let mut state = state_with(CR4_OSXSAVE);
        state.sse.as_mut().unwrap().xmm[0][..8].copy_from_slice(&input);
        let mut memory = Ram::new(CODE, &code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(state.sse.as_ref().unwrap().xmm[0], expected);
    }

    // Extended destination/source XMM indices execute with VEX.R/B.
    let code = [0xc4, 0x02, 0x79, 0x23, 0xc1]; // xmm8 = sign-extend xmm9 words
    let mut state = state_with(CR4_OSXSAVE);
    state.sse.as_mut().unwrap().xmm[9][..8].copy_from_slice(&input);
    let mut memory = Ram::new(CODE, &code);
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(state.sse.as_ref().unwrap().xmm[8], sign_expected);

    for opcode in [0x23, 0x33] {
        // Unaligned exact m64 read.
        let code = [0xc4, 0xe2, 0x79, opcode, 0x00];
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = DATA + 3;
        let mut data = vec![0x55; 0x1000];
        data[3..11].copy_from_slice(&input);
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: DATA,
            data,
            reads: Vec::new(),
            fail_at: None,
        };
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(memory.reads, vec![(DATA + 3, 8)]);
        assert_eq!(
            state.sse.as_ref().unwrap().xmm[0],
            if opcode == 0x23 {
                sign_expected
            } else {
                zero_expected
            }
        );

        // m64 ending at page boundary is accepted with no overread.
        state.rip = CODE;
        state.gpr[Register::Rax as usize] = DATA + 0xff8;
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: DATA,
            data: vec![0; 0x1000],
            reads: Vec::new(),
            fail_at: None,
        };
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(memory.reads, vec![(DATA + 0xff8, 8)]);

        // Crossing-page #PF leaves destination and RIP unchanged.
        state.rip = CODE;
        state.gpr[Register::Rax as usize] = DATA + 0xffd;
        state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
        let before = state.clone();
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: DATA,
            data: vec![0; 0x1000],
            reads: Vec::new(),
            fail_at: Some(DATA + 0x1000),
        };
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault)
            if fault.vector == 14 && fault.error_code == Some(0) && fault.linear_address == Some(DATA + 0x1000)));
        assert_eq!(memory.reads, vec![(DATA + 0xffd, 8)]);
        assert_eq!(state, before);
    }
}

#[test]
fn a7_2d_pmovsxzx_wd_reserved_and_wide_encodings_fail_closed() {
    for opcode in [0x23, 0x33] {
        for pp in [0x78, 0x7a, 0x7b] {
            let code = [0xc4, 0xe2, pp, opcode, 0x00];
            let mut state = state_with(CR4_OSXSAVE);
            state.gpr[Register::Rax as usize] = 0x0000_7fff_ffff_fff8;
            let before = state.clone();
            let mut memory = VexAdmissionMemory::new(&code);
            let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
            assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
            assert_eq!(state, before);
            assert!(memory.reads.is_empty());
        }
        let bad_vvvv = [0xc4, 0xe2, 0x71, opcode, 0x00];
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = 0x0000_7fff_ffff_fff8;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(&bad_vvvv);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());

        let wide = [0xc4, 0xe2, 0x7d, opcode, 0x00];
        let mut state = state_with(CR4_OSXSAVE);
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(&wide);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Unsupported { opcode: value } if value == opcode));
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());
    }
}

#[test]
fn a7_2d_vex128_pmovsxzx_wq_extend_low_two_words() {
    let cases = [[0x0000u16, 0x7fff], [0x8000, 0xffff]];
    for (opcode, sign_extend) in [(0x24, true), (0x34, false)] {
        for words in cases {
            let mut input = [0u8; 4];
            input[..2].copy_from_slice(&words[0].to_le_bytes());
            input[2..].copy_from_slice(&words[1].to_le_bytes());
            let values = words.map(|word| {
                if sign_extend {
                    i64::from(word as i16) as u64
                } else {
                    u64::from(word)
                }
            });
            let mut expected = [0u8; 16];
            for lane in 0..2 {
                expected[lane * 8..lane * 8 + 8].copy_from_slice(&values[lane].to_le_bytes());
            }

            for (w, prefix_w) in [(false, 0x79), (true, 0xf9)] {
                let code = [0xc4, 0xe2, prefix_w, opcode, 0xc1]; // dst xmm0, source xmm1
                let decoded =
                    long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                        .expect("VEX.128 word-to-qword widening decodes");
                assert_eq!(decoded.vex.unwrap().w, w);
                assert!(matches!(decoded.operation, Operation::VexSse41Widen {
                    sign_extend: decoded_sign, source_element_bytes: 2, destination_element_bytes: 8,
                    destination: 0, source: Sse3Source::Register(1)
                } if decoded_sign == sign_extend));
                let mut state = state_with(CR4_OSXSAVE);
                state.rflags = 0x8d7;
                state.sse.as_mut().unwrap().xmm[1][..4].copy_from_slice(&input);
                state.sse.as_mut().unwrap().xmm[1][4..].fill(0xff); // poison unused source bytes
                state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
                let flags = state.rflags;
                let mxcsr = state.sse.as_ref().unwrap().mxcsr;
                let mut memory = Ram::new(CODE, &code);
                assert!(matches!(
                    execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                    StepOutcome::Advanced
                ));
                assert_eq!(state.sse.as_ref().unwrap().xmm[0], expected);
                assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
                assert_eq!(state.rflags, flags);
                assert_eq!(state.sse.as_ref().unwrap().mxcsr, mxcsr);
            }

            // Destination aliases the register source.
            let code = [0xc4, 0xe2, 0x79, opcode, 0xc0];
            let mut state = state_with(CR4_OSXSAVE);
            state.sse.as_mut().unwrap().xmm[0][..4].copy_from_slice(&input);
            let mut memory = Ram::new(CODE, &code);
            assert!(matches!(
                execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                StepOutcome::Advanced
            ));
            assert_eq!(state.sse.as_ref().unwrap().xmm[0], expected);
        }

        // Extended register execution through VEX.R/B.
        let code = [0xc4, 0x02, 0x79, opcode, 0xc1];
        let mut state = state_with(CR4_OSXSAVE);
        state.sse.as_mut().unwrap().xmm[9][..4].copy_from_slice(&[0x00, 0x80, 0xff, 0xff]);
        let mut memory = Ram::new(CODE, &code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        let pair = if sign_extend {
            [-32768i64, -1i64]
        } else {
            [32768, 65535]
        };
        let mut expected = [0u8; 16];
        for lane in 0..2 {
            expected[lane * 8..lane * 8 + 8].copy_from_slice(&pair[lane].to_le_bytes());
        }
        assert_eq!(state.sse.as_ref().unwrap().xmm[8], expected);

        // Memory source is exactly m32, unaligned and not widened to m64.
        let code = [0xc4, 0xe2, 0x79, opcode, 0x00];
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = DATA + 3;
        let mut data = vec![0x5a; 0x1000];
        data[3..7].copy_from_slice(&[0x00, 0x80, 0xff, 0xff]);
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: DATA,
            data,
            reads: Vec::new(),
            fail_at: None,
        };
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(memory.reads, vec![(DATA + 3, 4)]);
        assert_eq!(state.sse.as_ref().unwrap().xmm[0], expected);

        // m32 ending at a page boundary succeeds with an exact-width read.
        state.rip = CODE;
        state.gpr[Register::Rax as usize] = DATA + 0xffc;
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: DATA,
            data: vec![0; 0x1000],
            reads: Vec::new(),
            fail_at: None,
        };
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(memory.reads, vec![(DATA + 0xffc, 4)]);

        // Crossing-page #PF has no partial destination or RIP commit.
        state.rip = CODE;
        state.gpr[Register::Rax as usize] = DATA + 0xffe;
        state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
        let before = state.clone();
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: DATA,
            data: vec![0; 0x1000],
            reads: Vec::new(),
            fail_at: Some(DATA + 0x1000),
        };
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault)
            if fault.vector == 14 && fault.error_code == Some(0) && fault.linear_address == Some(DATA + 0x1000)));
        assert_eq!(memory.reads, vec![(DATA + 0xffe, 4)]);
        assert_eq!(state, before);
    }
}

#[test]
fn a7_2d_pmovsxzx_wq_reserved_and_wide_encodings_fail_closed() {
    for opcode in [0x24, 0x34] {
        for pp in [0x78, 0x7a, 0x7b] {
            let code = [0xc4, 0xe2, pp, opcode, 0x00];
            let mut state = state_with(CR4_OSXSAVE);
            state.gpr[Register::Rax as usize] = 0x0000_7fff_ffff_fff8;
            let before = state.clone();
            let mut memory = VexAdmissionMemory::new(&code);
            let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
            assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
            assert_eq!(state, before);
            assert!(memory.reads.is_empty());
        }
        let bad_vvvv = [0xc4, 0xe2, 0x71, opcode, 0x00];
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = 0x0000_7fff_ffff_fff8;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(&bad_vvvv);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());

        let wide = [0xc4, 0xe2, 0x7d, opcode, 0x00];
        let mut state = state_with(CR4_OSXSAVE);
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(&wide);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Unsupported { opcode: value } if value == opcode));
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());
    }
}

#[test]
fn a7_2d_vex128_pmovsxzx_bq_extend_low_two_bytes() {
    for (opcode, sign_extend) in [(0x22, true), (0x32, false)] {
        for bytes in [[0x00u8, 0x7f], [0x80, 0xff]] {
            let values = bytes.map(|byte| {
                if sign_extend {
                    i64::from(byte as i8) as u64
                } else {
                    u64::from(byte)
                }
            });
            let mut expected = [0u8; 16];
            for lane in 0..2 {
                expected[lane * 8..lane * 8 + 8].copy_from_slice(&values[lane].to_le_bytes());
            }
            for (w, prefix_w) in [(false, 0x79), (true, 0xf9)] {
                let code = [0xc4, 0xe2, prefix_w, opcode, 0xc1]; // dst xmm0, source xmm1
                let decoded =
                    long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                        .expect("VEX.128 byte-to-qword widening decodes");
                assert_eq!(decoded.vex.unwrap().w, w);
                assert!(matches!(decoded.operation, Operation::VexSse41Widen {
                    sign_extend: decoded_sign, source_element_bytes: 1, destination_element_bytes: 8,
                    destination: 0, source: Sse3Source::Register(1)
                } if decoded_sign == sign_extend));
                let mut state = state_with(CR4_OSXSAVE);
                state.rflags = 0x8d7;
                state.sse.as_mut().unwrap().xmm[1][..2].copy_from_slice(&bytes);
                state.sse.as_mut().unwrap().xmm[1][2..].fill(0xff); // poison unused source bytes
                state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
                let flags = state.rflags;
                let mxcsr = state.sse.as_ref().unwrap().mxcsr;
                let mut memory = Ram::new(CODE, &code);
                assert!(matches!(
                    execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                    StepOutcome::Advanced
                ));
                assert_eq!(state.sse.as_ref().unwrap().xmm[0], expected);
                assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
                assert_eq!(state.rflags, flags);
                assert_eq!(state.sse.as_ref().unwrap().mxcsr, mxcsr);
            }

            // Destination aliases the low-two-byte XMM source.
            let code = [0xc4, 0xe2, 0x79, opcode, 0xc0];
            let mut state = state_with(CR4_OSXSAVE);
            state.sse.as_mut().unwrap().xmm[0][..2].copy_from_slice(&bytes);
            let mut memory = Ram::new(CODE, &code);
            assert!(matches!(
                execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                StepOutcome::Advanced
            ));
            assert_eq!(state.sse.as_ref().unwrap().xmm[0], expected);
        }

        // Extended register execution via VEX.R/B.
        let code = [0xc4, 0x02, 0x79, opcode, 0xc1];
        let mut state = state_with(CR4_OSXSAVE);
        state.sse.as_mut().unwrap().xmm[9][..2].copy_from_slice(&[0x80, 0xff]);
        let mut memory = Ram::new(CODE, &code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        let values = if sign_extend {
            [-128i64, -1i64]
        } else {
            [128i64, 255i64]
        };
        let mut expected = [0u8; 16];
        for lane in 0..2 {
            expected[lane * 8..lane * 8 + 8].copy_from_slice(&values[lane].to_le_bytes());
        }
        assert_eq!(state.sse.as_ref().unwrap().xmm[8], expected);

        // Unaligned memory is exact m16.
        let code = [0xc4, 0xe2, 0x79, opcode, 0x00];
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = DATA + 3;
        let mut data = vec![0x5a; 0x1000];
        data[3..5].copy_from_slice(&[0x80, 0xff]);
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: DATA,
            data,
            reads: Vec::new(),
            fail_at: None,
        };
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(memory.reads, vec![(DATA + 3, 2)]);
        assert_eq!(state.sse.as_ref().unwrap().xmm[0], expected);

        // m16 ending at page boundary succeeds without wider access.
        state.rip = CODE;
        state.gpr[Register::Rax as usize] = DATA + 0xffe;
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: DATA,
            data: vec![0; 0x1000],
            reads: Vec::new(),
            fail_at: None,
        };
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(memory.reads, vec![(DATA + 0xffe, 2)]);

        // Cross-page #PF leaves destination and RIP unchanged.
        state.rip = CODE;
        state.gpr[Register::Rax as usize] = DATA + 0xfff;
        state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
        let before = state.clone();
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: DATA,
            data: vec![0; 0x1000],
            reads: Vec::new(),
            fail_at: Some(DATA + 0x1000),
        };
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault)
            if fault.vector == 14 && fault.error_code == Some(0) && fault.linear_address == Some(DATA + 0x1000)));
        assert_eq!(memory.reads, vec![(DATA + 0xfff, 2)]);
        assert_eq!(state, before);
    }
}

#[test]
fn a7_2d_pmovsxzx_bq_reserved_and_wide_encodings_fail_closed() {
    for opcode in [0x22, 0x32] {
        for pp in [0x78, 0x7a, 0x7b] {
            let code = [0xc4, 0xe2, pp, opcode, 0x00];
            let mut state = state_with(CR4_OSXSAVE);
            state.gpr[Register::Rax as usize] = 0x0000_7fff_ffff_fff8;
            let before = state.clone();
            let mut memory = VexAdmissionMemory::new(&code);
            let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
            assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
            assert_eq!(state, before);
            assert!(memory.reads.is_empty());
        }
        let bad_vvvv = [0xc4, 0xe2, 0x71, opcode, 0x00];
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = 0x0000_7fff_ffff_fff8;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(&bad_vvvv);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());

        let wide = [0xc4, 0xe2, 0x7d, opcode, 0x00];
        let mut state = state_with(CR4_OSXSAVE);
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(&wide);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Unsupported { opcode: value } if value == opcode));
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());
    }
}

#[test]
fn a7_2d_vex128_pmovzxbd_zero_extends_low_four_bytes() {
    let input = [0x00u8, 0x7f, 0x80, 0xff];
    let values = [0u32, 127, 128, 255];
    let mut expected = [0u8; 16];
    for lane in 0..4 {
        expected[lane * 4..lane * 4 + 4].copy_from_slice(&values[lane].to_le_bytes());
    }
    for (w, prefix_w) in [(false, 0x79), (true, 0xf9)] {
        let code = [0xc4, 0xe2, prefix_w, 0x31, 0xc1]; // dst xmm0, source xmm1
        let decoded =
            long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                .expect("VEX.128 VPMOVZXBD decodes");
        assert_eq!(decoded.vex.unwrap().w, w);
        assert!(matches!(
            decoded.operation,
            Operation::VexSse41Widen {
                sign_extend: false,
                source_element_bytes: 1,
                destination_element_bytes: 4,
                destination: 0,
                source: Sse3Source::Register(1)
            }
        ));
        let mut state = state_with(CR4_OSXSAVE);
        state.rflags = 0x8d7;
        state.sse.as_mut().unwrap().xmm[1][..4].copy_from_slice(&input);
        state.sse.as_mut().unwrap().xmm[1][4..].fill(0xff);
        state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
        let flags = state.rflags;
        let mxcsr = state.sse.as_ref().unwrap().mxcsr;
        let mut memory = Ram::new(CODE, &code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(state.sse.as_ref().unwrap().xmm[0], expected);
        assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
        assert_eq!(state.rflags, flags);
        assert_eq!(state.sse.as_ref().unwrap().mxcsr, mxcsr);
    }

    // Destination aliases source register.
    let code = [0xc4, 0xe2, 0x79, 0x31, 0xc0];
    let mut state = state_with(CR4_OSXSAVE);
    state.sse.as_mut().unwrap().xmm[0][..4].copy_from_slice(&input);
    let mut memory = Ram::new(CODE, &code);
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(state.sse.as_ref().unwrap().xmm[0], expected);

    // High R/B extensions are executed, not only decoded.
    let code = [0xc4, 0x02, 0x79, 0x31, 0xc1]; // xmm8 = zero-extend xmm9 bytes
    let mut state = state_with(CR4_OSXSAVE);
    state.sse.as_mut().unwrap().xmm[9][..4].copy_from_slice(&input);
    let mut memory = Ram::new(CODE, &code);
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(state.sse.as_ref().unwrap().xmm[8], expected);

    // Unaligned exact m32 memory source.
    let code = [0xc4, 0xe2, 0x79, 0x31, 0x00];
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rax as usize] = DATA + 3;
    let mut data = vec![0x5a; 0x1000];
    data[3..7].copy_from_slice(&input);
    let mut memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data,
        reads: Vec::new(),
        fail_at: None,
    };
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(memory.reads, vec![(DATA + 3, 4)]);
    assert_eq!(state.sse.as_ref().unwrap().xmm[0], expected);

    // Guard-edge m32 and crossing-page #PF.
    state.rip = CODE;
    state.gpr[Register::Rax as usize] = DATA + 0xffc;
    let mut memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data: vec![0; 0x1000],
        reads: Vec::new(),
        fail_at: None,
    };
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(memory.reads, vec![(DATA + 0xffc, 4)]);

    state.rip = CODE;
    state.gpr[Register::Rax as usize] = DATA + 0xffe;
    state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
    state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
    let before = state.clone();
    let mut memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data: vec![0; 0x1000],
        reads: Vec::new(),
        fail_at: Some(DATA + 0x1000),
    };
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault)
        if fault.vector == 14 && fault.error_code == Some(0) && fault.linear_address == Some(DATA + 0x1000)));
    assert_eq!(memory.reads, vec![(DATA + 0xffe, 4)]);
    assert_eq!(state, before);
}

#[test]
fn a7_2d_pmovzxbd_reserved_and_wide_encodings_fail_closed() {
    for pp in [0x78, 0x7a, 0x7b] {
        let code = [0xc4, 0xe2, pp, 0x31, 0x00];
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = 0x0000_7fff_ffff_fff8;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(&code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());
    }
    let bad_vvvv = [0xc4, 0xe2, 0x71, 0x31, 0x00];
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rax as usize] = 0x0000_7fff_ffff_fff8;
    let before = state.clone();
    let mut memory = VexAdmissionMemory::new(&bad_vvvv);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
    assert_eq!(state, before);
    assert!(memory.reads.is_empty());

    let wide = [0xc4, 0xe2, 0x7d, 0x31, 0x00]; // valid VEX.256 AVX2 sibling
    let mut state = state_with(CR4_OSXSAVE);
    let before = state.clone();
    let mut memory = VexAdmissionMemory::new(&wide);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Unsupported { opcode: 0x31 }));
    assert_eq!(state, before);
    assert!(memory.reads.is_empty());
}

#[test]
fn a7_2d_vex128_pmovzxdq_zero_extends_low_two_dwords() {
    let input = [0u32, 0x7fff_ffff, 0x8000_0000, 0xffff_ffff];
    for (w, prefix_w) in [(false, 0x79), (true, 0xf9)] {
        for pair in [0..2, 2..4] {
            let code = [0xc4, 0xe2, prefix_w, 0x35, 0xc1];
            let decoded =
                long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                    .expect("VEX.128 VPMOVZXDQ decodes");
            assert_eq!(decoded.vex.unwrap().w, w);
            assert!(matches!(
                decoded.operation,
                Operation::VexSse41Widen {
                    sign_extend: false,
                    source_element_bytes: 4,
                    destination_element_bytes: 8,
                    destination: 0,
                    source: Sse3Source::Register(1)
                }
            ));
            let mut state = state_with(CR4_OSXSAVE);
            state.rflags = 0x8d7;
            for (lane, value) in input[pair.clone()].iter().enumerate() {
                state.sse.as_mut().unwrap().xmm[1][lane * 4..lane * 4 + 4]
                    .copy_from_slice(&value.to_le_bytes());
            }
            state.sse.as_mut().unwrap().xmm[1][8..].fill(0xff); // ignored source bytes
            state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
            let flags = state.rflags;
            let mxcsr = state.sse.as_ref().unwrap().mxcsr;
            let mut memory = Ram::new(CODE, &code);
            assert!(matches!(
                execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                StepOutcome::Advanced
            ));
            let mut expected_bytes = [0u8; 16];
            for lane in 0..2 {
                expected_bytes[lane * 8..lane * 8 + 8]
                    .copy_from_slice(&(input[pair.start + lane] as u64).to_le_bytes());
            }
            assert_eq!(state.sse.as_ref().unwrap().xmm[0], expected_bytes);
            assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
            assert_eq!(state.rflags, flags);
            assert_eq!(state.sse.as_ref().unwrap().mxcsr, mxcsr);
        }
    }

    // Destination aliases source; only the low m64-sized source tuple is used.
    let code = [0xc4, 0xe2, 0x79, 0x35, 0xc0];
    let mut state = state_with(CR4_OSXSAVE);
    for lane in 0..2 {
        state.sse.as_mut().unwrap().xmm[0][lane * 4..lane * 4 + 4]
            .copy_from_slice(&input[lane].to_le_bytes());
    }
    state.sse.as_mut().unwrap().xmm[0][8..].fill(0xff);
    let mut memory = Ram::new(CODE, &code);
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    let mut expected_alias = [0u8; 16];
    for lane in 0..2 {
        expected_alias[lane * 8..lane * 8 + 8].copy_from_slice(&(input[lane] as u64).to_le_bytes());
    }
    assert_eq!(state.sse.as_ref().unwrap().xmm[0], expected_alias);

    // High destination/source register extensions are exercised by execution.
    let code = [0xc4, 0x02, 0x79, 0x35, 0xc1]; // xmm8 = zero-extend xmm9
    let mut state = state_with(CR4_OSXSAVE);
    for lane in 0..2 {
        state.sse.as_mut().unwrap().xmm[9][lane * 4..lane * 4 + 4]
            .copy_from_slice(&input[lane].to_le_bytes());
    }
    let mut memory = Ram::new(CODE, &code);
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(state.sse.as_ref().unwrap().xmm[8], expected_alias);

    // Unaligned exact m64 source, then the same width ending at a page boundary.
    let code = [0xc4, 0xe2, 0x79, 0x35, 0x00];
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rax as usize] = DATA + 3;
    let mut data = vec![0x5a; 0x1000];
    let mut source = [0u8; 8];
    source[..4].copy_from_slice(&input[0].to_le_bytes());
    source[4..].copy_from_slice(&input[1].to_le_bytes());
    data[3..11].copy_from_slice(&source);
    let mut memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data,
        reads: Vec::new(),
        fail_at: None,
    };
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(memory.reads, vec![(DATA + 3, 8)]);
    assert_eq!(state.sse.as_ref().unwrap().xmm[0], expected_alias);

    state.rip = CODE;
    state.gpr[Register::Rax as usize] = DATA + 0xff8;
    let mut memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data: vec![0; 0x1000],
        reads: Vec::new(),
        fail_at: None,
    };
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(memory.reads, vec![(DATA + 0xff8, 8)]);

    state.rip = CODE;
    state.gpr[Register::Rax as usize] = DATA + 0xffd;
    state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
    state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
    let before = state.clone();
    let mut memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data: vec![0; 0x1000],
        reads: Vec::new(),
        fail_at: Some(DATA + 0x1000),
    };
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault)
        if fault.vector == 14 && fault.error_code == Some(0) && fault.linear_address == Some(DATA + 0x1000)));
    assert_eq!(memory.reads, vec![(DATA + 0xffd, 8)]);
    assert_eq!(state, before);
}

#[test]
fn a7_2d_pmovzxdq_invalid_and_avx2_wide_sibling_fail_closed() {
    for pp in [0x78, 0x7a, 0x7b] {
        let code = [0xc4, 0xe2, pp, 0x35, 0x00];
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = 0x0000_7fff_ffff_fff8;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(&code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());
    }
    let bad_vvvv = [0xc4, 0xe2, 0x71, 0x35, 0x00];
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rax as usize] = 0x0000_7fff_ffff_fff8;
    let before = state.clone();
    let mut memory = VexAdmissionMemory::new(&bad_vvvv);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
    assert_eq!(state, before);
    assert!(memory.reads.is_empty());

    let wide = [0xc4, 0xe2, 0x7d, 0x35, 0x00];
    let mut state = state_with(CR4_OSXSAVE);
    let before = state.clone();
    let mut memory = VexAdmissionMemory::new(&wide);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Unsupported { opcode: 0x35 }));
    assert_eq!(state, before);
    assert!(memory.reads.is_empty());
}

#[test]
fn a7_2d_vex128_qword_compare_forms_are_binary_signed_and_transactional() {
    use long_decode::Sse41Kind as Kind;

    let all_ones = [0xff; 8];
    let zero = [0; 8];
    let forms = [
        (
            0x29,
            Kind::Pcmpeqq,
            [0x8000_0000_0000_0000u64, 0x7fff_ffff_ffff_ffff],
            [0x8000_0000_0000_0000u64, 0x8000_0000_0000_0001],
            [all_ones, zero],
        ),
        (
            0x37,
            Kind::Pcmpgtq,
            [0x7fff_ffff_ffff_ffffu64, 0x8000_0000_0000_0000],
            [0x8000_0000_0000_0000u64, 0x7fff_ffff_ffff_ffff],
            [all_ones, zero],
        ),
    ];

    for (opcode, kind, src1, src2, expected_lanes) in forms {
        let mut first = [0u8; 16];
        let mut second = [0u8; 16];
        for lane in 0..2 {
            first[lane * 8..lane * 8 + 8].copy_from_slice(&src1[lane].to_le_bytes());
            second[lane * 8..lane * 8 + 8].copy_from_slice(&src2[lane].to_le_bytes());
        }
        let mut expected = [0u8; 16];
        expected[..8].copy_from_slice(&expected_lanes[0]);
        expected[8..].copy_from_slice(&expected_lanes[1]);

        for (w, prefix_w) in [(false, 0x71), (true, 0xf1)] {
            let code = [0xc4, 0xe2, prefix_w, opcode, 0xc2]; // xmm0=xmm1 op xmm2
            let decoded =
                long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                    .expect("VEX.128 qword compare decodes");
            assert_eq!(decoded.vex.unwrap().w, w);
            assert!(matches!(decoded.operation, Operation::VexSse41Binary {
                kind: decoded_kind, destination: 0, src1: 1, source: Sse3Source::Register(2), immediate: 0
            } if decoded_kind == kind));

            let mut state = state_with(CR4_OSXSAVE);
            state.rflags = 0x8d7;
            state.sse.as_mut().unwrap().xmm[1] = first;
            state.sse.as_mut().unwrap().xmm[2] = second;
            state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
            let flags = state.rflags;
            let mxcsr = state.sse.as_ref().unwrap().mxcsr;
            let mut memory = Ram::new(CODE, &code);
            assert!(matches!(
                execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                StepOutcome::Advanced
            ));
            assert_eq!(state.sse.as_ref().unwrap().xmm[0], expected);
            assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
            assert_eq!(state.rflags, flags);
            assert_eq!(state.sse.as_ref().unwrap().mxcsr, mxcsr);
        }

        // Both destination aliases still consume the original two inputs.
        for (destination, modrm) in [(1, 0xca), (2, 0xd2)] {
            let code = [0xc4, 0xe2, 0x71, opcode, modrm];
            let mut state = state_with(CR4_OSXSAVE);
            state.sse.as_mut().unwrap().xmm[1] = first;
            state.sse.as_mut().unwrap().xmm[2] = second;
            let mut memory = Ram::new(CODE, &code);
            assert!(matches!(
                execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                StepOutcome::Advanced
            ));
            assert_eq!(state.sse.as_ref().unwrap().xmm[destination], expected);
        }

        // C4 R/B extensions address high XMM registers during execution.
        let code = [0xc4, 0x02, 0x29, opcode, 0xc1]; // xmm8=xmm10 op xmm9
        let mut state = state_with(CR4_OSXSAVE);
        state.sse.as_mut().unwrap().xmm[10] = first;
        state.sse.as_mut().unwrap().xmm[9] = second;
        let mut memory = Ram::new(CODE, &code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(state.sse.as_ref().unwrap().xmm[8], expected);

        // Unaligned memory source is exactly m128; crossing-page #PF is atomic.
        let code = [0xc4, 0xe2, 0x71, opcode, 0x00];
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = DATA + 3;
        state.sse.as_mut().unwrap().xmm[1] = first;
        let mut contents = vec![0u8; 0x40];
        contents[3..19].copy_from_slice(&second);
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: DATA,
            data: contents,
            reads: Vec::new(),
            fail_at: None,
        };
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(memory.reads, vec![(DATA + 3, 16)]);
        assert_eq!(state.sse.as_ref().unwrap().xmm[0], expected);

        state.rip = CODE;
        state.gpr[Register::Rax as usize] = DATA + 0xffb;
        state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
        let before = state.clone();
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: DATA,
            data: vec![0; 0x1000],
            reads: Vec::new(),
            fail_at: Some(DATA + 0x1000),
        };
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault)
            if fault.vector == 14 && fault.error_code == Some(0) && fault.linear_address == Some(DATA + 0x1000)));
        assert_eq!(memory.reads, vec![(DATA + 0xffb, 16)]);
        assert_eq!(state, before);
    }
}

#[test]
fn a7_2e_vex256_qword_compares_cover_signed_lanes_memory_aliases_and_gates() {
    use long_decode::Sse41Kind as Kind;

    let cases = [
        (
            0x29,
            Kind::Pcmpeqq,
            [i64::MIN, -1, 0, i64::MAX],
            [i64::MIN, 0, 0, i64::MAX],
            [u64::MAX, 0, u64::MAX, u64::MAX],
        ),
        (
            0x37,
            Kind::Pcmpgtq,
            [i64::MIN, -1, 0, i64::MAX],
            [i64::MAX, -2, -1, i64::MAX],
            [0, u64::MAX, u64::MAX, 0],
        ),
    ];

    for (opcode, kind, src1, src2, expected_lanes) in cases {
        let bytes = |lanes: [i64; 4]| {
            let mut result = [0; 32];
            for (lane, value) in lanes.into_iter().enumerate() {
                result[lane * 8..lane * 8 + 8].copy_from_slice(&value.to_le_bytes());
            }
            result
        };
        let first = bytes(src1);
        let second = bytes(src2);
        let expected = expected_lanes.map(u64::to_le_bytes).concat();

        // WIG is accepted at either W value. Distinct low/high halves make
        // lane duplication or cross-half source mistakes visible.
        for (w, prefix_w) in [(false, 0x75), (true, 0xf5)] {
            let code = [0xc4, 0xe2, prefix_w, opcode, 0xc2]; // ymm0=ymm1 op ymm2
            let decoded =
                long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                    .expect("VEX.256 qword compare decodes");
            assert_eq!(decoded.vex.unwrap().w, w);
            assert!(matches!(decoded.operation, Operation::VexSse41Binary {
                kind: decoded_kind, destination: 0, src1: 1,
                source: Sse3Source::Register(2), immediate: 0
            } if decoded_kind == kind));

            let mut state = state_with(CR4_OSXSAVE);
            state.rflags = 0x8d7;
            state.xcr0 = Some(0b111);
            state.sse.as_mut().unwrap().xmm[1].copy_from_slice(&first[..16]);
            state.sse.as_mut().unwrap().ymm_hi[1].copy_from_slice(&first[16..]);
            state.sse.as_mut().unwrap().xmm[2].copy_from_slice(&second[..16]);
            state.sse.as_mut().unwrap().ymm_hi[2].copy_from_slice(&second[16..]);
            let flags = state.rflags;
            let mxcsr = state.sse.as_ref().unwrap().mxcsr;
            let mut memory = Ram::new(CODE, &code);
            assert!(matches!(
                execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                StepOutcome::Advanced
            ));
            let mut actual = state.sse.as_ref().unwrap().xmm[0].to_vec();
            actual.extend_from_slice(&state.sse.as_ref().unwrap().ymm_hi[0]);
            assert_eq!(actual, expected);
            assert_eq!(state.rflags, flags);
            assert_eq!(state.sse.as_ref().unwrap().mxcsr, mxcsr);
        }

        // Both destination aliases consume the original source vectors.
        for (destination, modrm) in [(1, 0xca), (2, 0xd2)] {
            let code = [0xc4, 0xe2, 0x75, opcode, modrm];
            let mut state = state_with(CR4_OSXSAVE);
            state.xcr0 = Some(0b111);
            state.sse.as_mut().unwrap().xmm[1].copy_from_slice(&first[..16]);
            state.sse.as_mut().unwrap().ymm_hi[1].copy_from_slice(&first[16..]);
            state.sse.as_mut().unwrap().xmm[2].copy_from_slice(&second[..16]);
            state.sse.as_mut().unwrap().ymm_hi[2].copy_from_slice(&second[16..]);
            let mut memory = Ram::new(CODE, &code);
            assert!(matches!(
                execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                StepOutcome::Advanced
            ));
            let mut actual = state.sse.as_ref().unwrap().xmm[destination].to_vec();
            actual.extend_from_slice(&state.sse.as_ref().unwrap().ymm_hi[destination]);
            assert_eq!(actual, expected);
        }

        // Extended R/B and vvvv indices are visible in the L=1 register form.
        let code = [0xc4, 0x02, 0x2d, opcode, 0xc1]; // ymm8 = ymm10 op ymm9
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b111);
        state.sse.as_mut().unwrap().xmm[10].copy_from_slice(&first[..16]);
        state.sse.as_mut().unwrap().ymm_hi[10].copy_from_slice(&first[16..]);
        state.sse.as_mut().unwrap().xmm[9].copy_from_slice(&second[..16]);
        state.sse.as_mut().unwrap().ymm_hi[9].copy_from_slice(&second[16..]);
        let mut memory = Ram::new(CODE, &code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        let mut actual = state.sse.as_ref().unwrap().xmm[8].to_vec();
        actual.extend_from_slice(&state.sse.as_ref().unwrap().ymm_hi[8]);
        assert_eq!(actual, expected);

        // R/X/B are observable here: dst=xmm8, src1=xmm10, SIB index=r12,
        // base=rax, and r/m reads an unaligned, exact m256.
        let code = [0xc4, 0x22, 0x2d, opcode, 0x04, 0x20];
        let data_address = DATA + 3;
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b111);
        state.rflags = 0x8d7;
        state.gpr[Register::Rax as usize] = data_address - 0x100;
        state.gpr[Register::R12 as usize] = 0x100;
        state.sse.as_mut().unwrap().xmm[10].copy_from_slice(&first[..16]);
        state.sse.as_mut().unwrap().ymm_hi[10].copy_from_slice(&first[16..]);
        let flags = state.rflags;
        let mxcsr = state.sse.as_ref().unwrap().mxcsr;
        let mut contents = vec![0; 0x1000];
        contents[3..35].copy_from_slice(&second);
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: DATA,
            data: contents,
            reads: Vec::new(),
            fail_at: None,
        };
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(
            memory.reads,
            vec![(data_address, 16), (data_address + 16, 16)]
        );
        let mut actual = state.sse.as_ref().unwrap().xmm[8].to_vec();
        actual.extend_from_slice(&state.sse.as_ref().unwrap().ymm_hi[8]);
        assert_eq!(actual, expected);
        assert_eq!(state.rflags, flags);
        assert_eq!(state.sse.as_ref().unwrap().mxcsr, mxcsr);

        // A fault in the second 16-byte chunk cannot commit either half or RIP.
        let code = [0xc4, 0xe2, 0x75, opcode, 0x00]; // ymm0=ymm1 op [rax]
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b111);
        state.rip = CODE;
        state.gpr[Register::Rax as usize] = DATA + 3;
        state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
        state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
        state.sse.as_mut().unwrap().xmm[1].copy_from_slice(&first[..16]);
        state.sse.as_mut().unwrap().ymm_hi[1].copy_from_slice(&first[16..]);
        let before = state.clone();
        let mut memory = LogicTraceMemory {
            code: code.to_vec(),
            data_base: DATA,
            data: vec![0; 0x1000],
            reads: Vec::new(),
            fail_at: Some(DATA + 19),
        };
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault)
            if fault.vector == 14 && fault.error_code == Some(0) && fault.linear_address == Some(DATA + 19)));
        assert_eq!(memory.reads, vec![(DATA + 3, 16), (DATA + 19, 16)]);
        assert_eq!(state, before);

        // Missing YMM state is rejected before the memory operand is read.
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b011);
        state.gpr[Register::Rax as usize] = DATA;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(&code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());
        assert!(memory.writes.is_empty());

        // Unsupported pp encodings are architectural #UD before operand access.
        for invalid in [
            [0xc4, 0xe2, 0x74, opcode, 0x00], // wrong pp=00
            [0xc4, 0xe2, 0x76, opcode, 0x00], // wrong pp=F3
            [0xc4, 0xe2, 0x77, opcode, 0x00], // wrong pp=F2
            [0xc4, 0xe0, 0x75, opcode, 0x00], // reserved map=0
        ] {
            let mut state = state_with(CR4_OSXSAVE);
            state.xcr0 = Some(0b111);
            state.gpr[Register::Rax as usize] = DATA;
            let before = state.clone();
            let mut memory = VexAdmissionMemory::new(&invalid);
            let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
            assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
            assert_eq!(state, before);
            assert!(memory.reads.is_empty());
        }
    }
}

#[test]
fn a7_2d_vpcmpgtq_is_strict_and_compares_full_signed_qwords() {
    let cases = [
        (
            [0x1234_5678_9abc_def0u64, 0xffff_ffff_ffff_ffff],
            [0x1234_5678_9abc_def0u64, 0xffff_ffff_ffff_fffe],
            [0u64, u64::MAX],
        ),
        (
            [0x0000_0002_0000_0000u64, 0x8000_0000_0000_0001],
            [0x0000_0001_0000_0000u64, 0x8000_0000_0000_0000],
            [u64::MAX, u64::MAX],
        ),
    ];
    let code = [0xc4, 0xe2, 0x71, 0x37, 0xc2]; // xmm0=xmm1 signed> xmm2
    for (src1, src2, expected) in cases {
        let mut first = [0u8; 16];
        let mut second = [0u8; 16];
        let mut expected_bytes = [0u8; 16];
        for lane in 0..2 {
            first[lane * 8..lane * 8 + 8].copy_from_slice(&src1[lane].to_le_bytes());
            second[lane * 8..lane * 8 + 8].copy_from_slice(&src2[lane].to_le_bytes());
            expected_bytes[lane * 8..lane * 8 + 8].copy_from_slice(&expected[lane].to_le_bytes());
        }
        let mut state = state_with(CR4_OSXSAVE);
        state.sse.as_mut().unwrap().xmm[1] = first;
        state.sse.as_mut().unwrap().xmm[2] = second;
        let mut memory = Ram::new(CODE, &code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(state.sse.as_ref().unwrap().xmm[0], expected_bytes);
    }
}

#[test]
fn a7_2d_qword_compare_invalid_prefixes_fail_closed() {
    for opcode in [0x29, 0x37] {
        for pp in [0x70, 0x72, 0x73] {
            let code = [0xc4, 0xe2, pp, opcode, 0x00];
            let mut state = state_with(CR4_OSXSAVE);
            state.gpr[Register::Rax as usize] = 0x0000_7fff_ffff_fff8;
            let before = state.clone();
            let mut memory = VexAdmissionMemory::new(&code);
            let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
            assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
            assert_eq!(state, before);
            assert!(memory.reads.is_empty());
        }
    }
}

#[test]
fn a7_2d_vpackusdw_saturates_and_packs_src1_low_src2_high() {
    let first = [i32::MIN, -1, 0, 65_535];
    let second = [65_536, i32::MAX, -2, 32_768];
    let expected_words = [0u16, 0, 0, 65_535, 65_535, 65_535, 0, 32_768];
    let mut src1 = [0u8; 16];
    let mut src2 = [0u8; 16];
    let mut expected = [0u8; 16];
    for lane in 0..4 {
        src1[lane * 4..lane * 4 + 4].copy_from_slice(&first[lane].to_le_bytes());
        src2[lane * 4..lane * 4 + 4].copy_from_slice(&second[lane].to_le_bytes());
        expected[lane * 2..lane * 2 + 2].copy_from_slice(&expected_words[lane].to_le_bytes());
        expected[(lane + 4) * 2..(lane + 5) * 2]
            .copy_from_slice(&expected_words[lane + 4].to_le_bytes());
    }

    for (w, prefix_w) in [(false, 0x71), (true, 0xf1)] {
        let code = [0xc4, 0xe2, prefix_w, 0x2b, 0xc2]; // xmm0=pack(xmm1,xmm2)
        let decoded =
            long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                .expect("VEX.128 VPACKUSDW decodes");
        assert_eq!(decoded.vex.unwrap().w, w);
        assert!(matches!(
            decoded.operation,
            Operation::VexSse41Binary {
                kind: long_decode::Sse41Kind::Packusdw,
                destination: 0,
                src1: 1,
                source: Sse3Source::Register(2),
                immediate: 0
            }
        ));

        let mut state = state_with(CR4_OSXSAVE);
        state.rflags = 0x8d7;
        state.sse.as_mut().unwrap().xmm[1] = src1;
        state.sse.as_mut().unwrap().xmm[2] = src2;
        state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
        let flags = state.rflags;
        let mxcsr = state.sse.as_ref().unwrap().mxcsr;
        let mut memory = Ram::new(CODE, &code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(state.sse.as_ref().unwrap().xmm[0], expected);
        assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
        assert_eq!(state.rflags, flags);
        assert_eq!(state.sse.as_ref().unwrap().mxcsr, mxcsr);
    }

    for (destination, modrm) in [(1, 0xca), (2, 0xd2)] {
        let code = [0xc4, 0xe2, 0x71, 0x2b, modrm]; // dst aliases src1 or src2
        let mut state = state_with(CR4_OSXSAVE);
        state.sse.as_mut().unwrap().xmm[1] = src1;
        state.sse.as_mut().unwrap().xmm[2] = src2;
        let mut memory = Ram::new(CODE, &code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(state.sse.as_ref().unwrap().xmm[destination], expected);
    }

    // High R/B extensions must select the intended XMM registers.
    let code = [0xc4, 0x02, 0x29, 0x2b, 0xc1]; // xmm8=pack(xmm10,xmm9)
    let mut state = state_with(CR4_OSXSAVE);
    state.sse.as_mut().unwrap().xmm[10] = src1;
    state.sse.as_mut().unwrap().xmm[9] = src2;
    let mut memory = Ram::new(CODE, &code);
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(state.sse.as_ref().unwrap().xmm[8], expected);

    // Unaligned exact m128 source and crossing-page #PF no-commit.
    let code = [0xc4, 0xe2, 0x71, 0x2b, 0x00];
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rax as usize] = DATA + 3;
    state.sse.as_mut().unwrap().xmm[1] = src1;
    let mut data = vec![0u8; 0x40];
    data[3..19].copy_from_slice(&src2);
    let mut memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data,
        reads: Vec::new(),
        fail_at: None,
    };
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(memory.reads, vec![(DATA + 3, 16)]);
    assert_eq!(state.sse.as_ref().unwrap().xmm[0], expected);

    state.rip = CODE;
    state.gpr[Register::Rax as usize] = DATA + 0xff8;
    state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
    state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
    let before = state.clone();
    let mut memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data: vec![0; 0x1000],
        reads: Vec::new(),
        fail_at: Some(DATA + 0x1000),
    };
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault)
        if fault.vector == 14 && fault.error_code == Some(0) && fault.linear_address == Some(DATA + 0x1000)));
    assert_eq!(memory.reads, vec![(DATA + 0xff8, 16)]);
    assert_eq!(state, before);
}

#[test]
fn a7_2d_vpackusdw_invalid_prefix_fails_before_memory() {
    for pp in [0x70, 0x72, 0x73] {
        let code = [0xc4, 0xe2, pp, 0x2b, 0x00];
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = 0x0000_7fff_ffff_fff8;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(&code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());
    }

    let invalid_map = [0xc4, 0xe0, 0x71, 0x2b, 0x00];
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rax as usize] = 0x0000_7fff_ffff_fff8;
    let before = state.clone();
    let mut memory = VexAdmissionMemory::new(&invalid_map);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
    assert_eq!(state, before);
    assert!(memory.reads.is_empty());
}

#[test]
fn a7_2e_vpackusdw_vex256_packs_each_lane_with_memory_aliases_and_gates() {
    let src1_lanes = [i32::MIN, -1, 0, 65_535, 65_536, i32::MAX, 1, -2];
    let src2_lanes = [65_536, i32::MIN, i32::MAX, 0, -1, 65_535, 65_536, i32::MIN];
    let expected_words = [
        0u16, 0, 0, 65_535, 65_535, 0, 65_535, 0, 65_535, 65_535, 1, 0, 0, 65_535, 65_535, 0,
    ];
    let encode_dwords = |lanes: [i32; 8]| {
        let mut result = [0; 32];
        for (lane, value) in lanes.into_iter().enumerate() {
            result[lane * 4..lane * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        result
    };
    let src1 = encode_dwords(src1_lanes);
    let src2 = encode_dwords(src2_lanes);
    let expected = expected_words
        .iter()
        .flat_map(|word| word.to_le_bytes())
        .collect::<Vec<_>>();

    for (w, prefix_w) in [(false, 0x75), (true, 0xf5)] {
        let code = [0xc4, 0xe2, prefix_w, 0x2b, 0xc2]; // ymm0=pack(ymm1,ymm2)
        let decoded =
            long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                .expect("VEX.256 VPACKUSDW decodes");
        assert_eq!(decoded.vex.unwrap().w, w);
        assert!(matches!(
            decoded.operation,
            Operation::VexSse41Binary {
                kind: long_decode::Sse41Kind::Packusdw,
                destination: 0,
                src1: 1,
                source: Sse3Source::Register(2),
                immediate: 0
            }
        ));

        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b111);
        state.rflags = 0x8d7;
        state.sse.as_mut().unwrap().xmm[1].copy_from_slice(&src1[..16]);
        state.sse.as_mut().unwrap().ymm_hi[1].copy_from_slice(&src1[16..]);
        state.sse.as_mut().unwrap().xmm[2].copy_from_slice(&src2[..16]);
        state.sse.as_mut().unwrap().ymm_hi[2].copy_from_slice(&src2[16..]);
        let flags = state.rflags;
        let mxcsr = state.sse.as_ref().unwrap().mxcsr;
        let mut memory = Ram::new(CODE, &code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        let mut actual = state.sse.as_ref().unwrap().xmm[0].to_vec();
        actual.extend_from_slice(&state.sse.as_ref().unwrap().ymm_hi[0]);
        assert_eq!(actual, expected);
        assert_eq!(state.rflags, flags);
        assert_eq!(state.sse.as_ref().unwrap().mxcsr, mxcsr);
    }

    // Aliasing either packed input must preserve all original source lanes.
    for (destination, modrm) in [(1, 0xca), (2, 0xd2)] {
        let code = [0xc4, 0xe2, 0x75, 0x2b, modrm];
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b111);
        state.sse.as_mut().unwrap().xmm[1].copy_from_slice(&src1[..16]);
        state.sse.as_mut().unwrap().ymm_hi[1].copy_from_slice(&src1[16..]);
        state.sse.as_mut().unwrap().xmm[2].copy_from_slice(&src2[..16]);
        state.sse.as_mut().unwrap().ymm_hi[2].copy_from_slice(&src2[16..]);
        let mut memory = Ram::new(CODE, &code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        let mut actual = state.sse.as_ref().unwrap().xmm[destination].to_vec();
        actual.extend_from_slice(&state.sse.as_ref().unwrap().ymm_hi[destination]);
        assert_eq!(actual, expected);
    }

    // Extended R/B and vvvv register indices remain live at L=1.
    let code = [0xc4, 0x02, 0x2d, 0x2b, 0xc1]; // ymm8=pack(ymm10,ymm9)
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b111);
    state.sse.as_mut().unwrap().xmm[10].copy_from_slice(&src1[..16]);
    state.sse.as_mut().unwrap().ymm_hi[10].copy_from_slice(&src1[16..]);
    state.sse.as_mut().unwrap().xmm[9].copy_from_slice(&src2[..16]);
    state.sse.as_mut().unwrap().ymm_hi[9].copy_from_slice(&src2[16..]);
    let mut memory = Ram::new(CODE, &code);
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    let mut actual = state.sse.as_ref().unwrap().xmm[8].to_vec();
    actual.extend_from_slice(&state.sse.as_ref().unwrap().ymm_hi[8]);
    assert_eq!(actual, expected);

    // SIB.X selects R12; the unaligned source is an exact two-chunk m256 read.
    let code = [0xc4, 0x22, 0x2d, 0x2b, 0x04, 0x20]; // ymm8=pack(ymm10,[rax+r12])
    let data_address = DATA + 3;
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b111);
    state.rflags = 0x8d7;
    state.gpr[Register::Rax as usize] = data_address - 0x100;
    state.gpr[Register::R12 as usize] = 0x100;
    state.sse.as_mut().unwrap().xmm[10].copy_from_slice(&src1[..16]);
    state.sse.as_mut().unwrap().ymm_hi[10].copy_from_slice(&src1[16..]);
    let flags = state.rflags;
    let mxcsr = state.sse.as_ref().unwrap().mxcsr;
    let mut data = vec![0; 0x1000];
    data[3..35].copy_from_slice(&src2);
    let mut memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data,
        reads: Vec::new(),
        fail_at: None,
    };
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(
        memory.reads,
        vec![(data_address, 16), (data_address + 16, 16)]
    );
    let mut actual = state.sse.as_ref().unwrap().xmm[8].to_vec();
    actual.extend_from_slice(&state.sse.as_ref().unwrap().ymm_hi[8]);
    assert_eq!(actual, expected);
    assert_eq!(state.rflags, flags);
    assert_eq!(state.sse.as_ref().unwrap().mxcsr, mxcsr);

    // A fault in the second chunk leaves both YMM halves and RIP unchanged.
    let code = [0xc4, 0xe2, 0x75, 0x2b, 0x00]; // ymm0=pack(ymm1,[rax])
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b111);
    state.rip = CODE;
    state.gpr[Register::Rax as usize] = DATA + 3;
    state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
    state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
    state.sse.as_mut().unwrap().xmm[1].copy_from_slice(&src1[..16]);
    state.sse.as_mut().unwrap().ymm_hi[1].copy_from_slice(&src1[16..]);
    let before = state.clone();
    let mut memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data: vec![0; 0x1000],
        reads: Vec::new(),
        fail_at: Some(DATA + 19),
    };
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault)
        if fault.vector == 14 && fault.error_code == Some(0) && fault.linear_address == Some(DATA + 19)));
    assert_eq!(memory.reads, vec![(DATA + 3, 16), (DATA + 19, 16)]);
    assert_eq!(state, before);

    // AVX2 state admission must precede the m256 source access.
    let mut state = state_with(CR4_OSXSAVE);
    state.xcr0 = Some(0b011);
    state.gpr[Register::Rax as usize] = DATA;
    let before = state.clone();
    let mut memory = VexAdmissionMemory::new(&code);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
    assert_eq!(state, before);
    assert!(memory.reads.is_empty());

    // Malformed mandatory prefix and reserved map fail before operand access.
    for invalid in [
        [0xc4, 0xe2, 0x74, 0x2b, 0x00],
        [0xc4, 0xe2, 0x76, 0x2b, 0x00],
        [0xc4, 0xe2, 0x77, 0x2b, 0x00],
        [0xc4, 0xe0, 0x75, 0x2b, 0x00],
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        state.xcr0 = Some(0b111);
        state.gpr[Register::Rax as usize] = DATA;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(&invalid);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());
    }
}

#[test]
fn a7_2d_vpblendw_exhausts_imm8_and_uses_src1_src2_word_order() {
    let mut first = [0u8; 16];
    let mut second = [0u8; 16];
    for lane in 0..8 {
        let src1 = 0x1000u16 + lane as u16 * 0x101;
        let src2 = 0x8000u16 + lane as u16 * 0x101;
        first[lane * 2..lane * 2 + 2].copy_from_slice(&src1.to_le_bytes());
        second[lane * 2..lane * 2 + 2].copy_from_slice(&src2.to_le_bytes());
    }

    for (w, prefix_w) in [(false, 0x71), (true, 0xf1)] {
        let mut code = [0xc4, 0xe3, prefix_w, 0x0e, 0xc2, 0]; // xmm0=xmm1 blend xmm2
        let mut memory = Ram::new(CODE, &code);
        for immediate in 0..=u8::MAX {
            code[5] = immediate;
            memory.bytes[CODE as usize..CODE as usize + code.len()].copy_from_slice(&code);
            let decoded =
                long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                    .expect("VEX.128 VPBLENDW decodes");
            assert_eq!(decoded.length, 6);
            assert_eq!(decoded.vex.unwrap().w, w);
            assert!(matches!(decoded.operation, Operation::VexSse41Binary {
                kind: long_decode::Sse41Kind::Pblendw, destination: 0, src1: 1,
                source: Sse3Source::Register(2), immediate: decoded_imm
            } if decoded_imm == immediate));

            let mut expected = [0u8; 16];
            for lane in 0..8 {
                let source = if immediate & (1 << lane) != 0 {
                    &second
                } else {
                    &first
                };
                expected[lane * 2..lane * 2 + 2].copy_from_slice(&source[lane * 2..lane * 2 + 2]);
            }
            let mut state = state_with(CR4_OSXSAVE);
            state.rflags = 0x8d7;
            state.sse.as_mut().unwrap().xmm[1] = first;
            state.sse.as_mut().unwrap().xmm[2] = second;
            state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
            let flags = state.rflags;
            let mxcsr = state.sse.as_ref().unwrap().mxcsr;
            assert!(matches!(
                execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                StepOutcome::Advanced
            ));
            assert_eq!(
                state.sse.as_ref().unwrap().xmm[0],
                expected,
                "imm={immediate:#04x}"
            );
            assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
            assert_eq!(state.rflags, flags);
            assert_eq!(state.sse.as_ref().unwrap().mxcsr, mxcsr);
        }
    }
}

#[test]
fn a7_2d_vpblendw_aliases_extended_memory_and_invalid_forms() {
    let mut first = [0u8; 16];
    let mut second = [0u8; 16];
    for lane in 0..8 {
        first[lane * 2..lane * 2 + 2].copy_from_slice(&(0x1100u16 + lane as u16).to_le_bytes());
        second[lane * 2..lane * 2 + 2].copy_from_slice(&(0x9900u16 + lane as u16).to_le_bytes());
    }
    let immediate = 0xa5;
    let mut expected = [0u8; 16];
    for lane in 0..8 {
        let source = if immediate & (1 << lane) != 0 {
            &second
        } else {
            &first
        };
        expected[lane * 2..lane * 2 + 2].copy_from_slice(&source[lane * 2..lane * 2 + 2]);
    }

    for (destination, modrm) in [(1, 0xca), (2, 0xd2)] {
        let code = [0xc4, 0xe3, 0x71, 0x0e, modrm, immediate];
        let mut state = state_with(CR4_OSXSAVE);
        state.sse.as_mut().unwrap().xmm[1] = first;
        state.sse.as_mut().unwrap().xmm[2] = second;
        let mut memory = Ram::new(CODE, &code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(state.sse.as_ref().unwrap().xmm[destination], expected);
    }

    let code = [0xc4, 0x03, 0x29, 0x0e, 0xc1, immediate]; // xmm8=xmm10 blend xmm9
    let mut state = state_with(CR4_OSXSAVE);
    state.sse.as_mut().unwrap().xmm[10] = first;
    state.sse.as_mut().unwrap().xmm[9] = second;
    let mut memory = Ram::new(CODE, &code);
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(state.sse.as_ref().unwrap().xmm[8], expected);

    // Unaligned exact m128 and a crossing-page source fault must not commit.
    let code = [0xc4, 0xe3, 0x71, 0x0e, 0x00, immediate];
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rax as usize] = DATA + 3;
    state.sse.as_mut().unwrap().xmm[1] = first;
    let mut data = vec![0u8; 0x40];
    data[3..19].copy_from_slice(&second);
    let mut memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data,
        reads: Vec::new(),
        fail_at: None,
    };
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(memory.reads, vec![(DATA + 3, 16)]);
    assert_eq!(state.sse.as_ref().unwrap().xmm[0], expected);

    state.rip = CODE;
    state.gpr[Register::Rax as usize] = DATA + 0xff8;
    state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
    state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
    let before = state.clone();
    let mut memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data: vec![0; 0x1000],
        reads: Vec::new(),
        fail_at: Some(DATA + 0x1000),
    };
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault)
        if fault.vector == 14 && fault.error_code == Some(0) && fault.linear_address == Some(DATA + 0x1000)));
    assert_eq!(memory.reads, vec![(DATA + 0xff8, 16)]);
    assert_eq!(state, before);

    for pp in [0x70, 0x72, 0x73] {
        let code = [0xc4, 0xe3, pp, 0x0e, 0x00, immediate];
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = 0x0000_7fff_ffff_fff8;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(&code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());
    }

    let wide = [0xc4, 0xe3, 0x75, 0x0e, 0x00, immediate];
    let mut state = state_with(CR4_OSXSAVE);
    let before = state.clone();
    let mut memory = VexAdmissionMemory::new(&wide);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Unsupported { opcode: 0x0e }));
    assert_eq!(state, before);
    assert!(memory.reads.is_empty());
}

#[test]
fn a7_2d_vphminposuw_finds_unsigned_minimum_and_lowest_index() {
    for winner in 0..8usize {
        let code = [0xc4, 0xe2, 0x79, 0x41, 0xc1]; // dst xmm0, source xmm1
        let decoded =
            long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                .expect("VEX.128 VPHMINPOSUW decodes");
        assert_eq!(decoded.length, 5);
        assert!(matches!(
            decoded.operation,
            Operation::VexSse41Reduce {
                kind: long_decode::Sse41Kind::Phminposuw,
                destination: 0,
                source: Sse3Source::Register(1)
            }
        ));

        let mut words = [0u16; 8];
        for (lane, word) in words.iter_mut().enumerate() {
            *word = 0x5000 + lane as u16;
        }
        words[winner] = 7;
        let mut source = [0u8; 16];
        for lane in 0..8 {
            source[lane * 2..lane * 2 + 2].copy_from_slice(&words[lane].to_le_bytes());
        }
        for (w, prefix_w) in [(false, 0x79), (true, 0xf9)] {
            let code = [0xc4, 0xe2, prefix_w, 0x41, 0xc1];
            let decoded =
                long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                    .expect("VPHMINPOSUW accepts WIG");
            assert_eq!(decoded.vex.unwrap().w, w);
            let mut expected = [0u8; 16];
            expected[..2].copy_from_slice(&7u16.to_le_bytes());
            expected[2..4].copy_from_slice(&(winner as u16).to_le_bytes());

            let mut state = state_with(CR4_OSXSAVE);
            state.rflags = 0x8d7;
            state.sse.as_mut().unwrap().xmm[1] = source;
            state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
            let flags = state.rflags;
            let mxcsr = state.sse.as_ref().unwrap().mxcsr;
            let mut memory = Ram::new(CODE, &code);
            assert!(matches!(
                execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                StepOutcome::Advanced
            ));
            assert_eq!(state.sse.as_ref().unwrap().xmm[0], expected);
            assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
            assert_eq!(state.rflags, flags);
            assert_eq!(state.sse.as_ref().unwrap().mxcsr, mxcsr);
        }
    }

    for (words, minimum, index) in [
        ([0x4444u16; 8], 0x4444u16, 0u16),
        ([9, 8, 1, 7, 6, 5, 1, 3], 1, 2), // tied minimum: lowest index wins
        (
            [0x8000, 0x7fff, 0xffff, 0, 0x1234, 0x5678, 0x9abc, 0xdef0],
            0,
            3,
        ), // unsigned, not signed order
    ] {
        let code = [0xc4, 0xe2, 0x79, 0x41, 0xc1];
        let mut source = [0u8; 16];
        for lane in 0..8 {
            source[lane * 2..lane * 2 + 2].copy_from_slice(&words[lane].to_le_bytes());
        }
        let mut expected = [0u8; 16];
        expected[..2].copy_from_slice(&minimum.to_le_bytes());
        expected[2..4].copy_from_slice(&index.to_le_bytes());
        let mut state = state_with(CR4_OSXSAVE);
        state.sse.as_mut().unwrap().xmm[1] = source;
        let mut memory = Ram::new(CODE, &code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(state.sse.as_ref().unwrap().xmm[0], expected);
    }
}

#[test]
fn a7_2d_vphminposuw_alias_memory_fault_and_invalid_fields() {
    let code = [0xc4, 0xe2, 0x79, 0x41, 0xc0]; // dst and source both xmm0
    let words = [5u16, 4, 3, 2, 1, 2, 3, 4];
    let mut source = [0u8; 16];
    for lane in 0..8 {
        source[lane * 2..lane * 2 + 2].copy_from_slice(&words[lane].to_le_bytes());
    }
    let mut expected = [0u8; 16];
    expected[..2].copy_from_slice(&1u16.to_le_bytes());
    expected[2..4].copy_from_slice(&4u16.to_le_bytes());
    let mut state = state_with(CR4_OSXSAVE);
    state.sse.as_mut().unwrap().xmm[0] = source;
    let mut memory = Ram::new(CODE, &code);
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(state.sse.as_ref().unwrap().xmm[0], expected);

    let code = [0xc4, 0x02, 0x79, 0x41, 0xc1]; // xmm8 = minpos(xmm9)
    let mut state = state_with(CR4_OSXSAVE);
    state.sse.as_mut().unwrap().xmm[9] = source;
    let mut memory = Ram::new(CODE, &code);
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(state.sse.as_ref().unwrap().xmm[8], expected);

    let code = [0xc4, 0xe2, 0x79, 0x41, 0x00];
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rax as usize] = DATA + 3;
    let mut data = vec![0u8; 0x40];
    data[3..19].copy_from_slice(&source);
    let mut memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data,
        reads: Vec::new(),
        fail_at: None,
    };
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(memory.reads, vec![(DATA + 3, 16)]);
    assert_eq!(state.sse.as_ref().unwrap().xmm[0], expected);

    state.rip = CODE;
    state.gpr[Register::Rax as usize] = DATA + 0xff8;
    state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
    let before = state.clone();
    let mut memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data: vec![0; 0x1000],
        reads: Vec::new(),
        fail_at: Some(DATA + 0x1000),
    };
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault)
        if fault.vector == 14 && fault.error_code == Some(0) && fault.linear_address == Some(DATA + 0x1000)));
    assert_eq!(memory.reads, vec![(DATA + 0xff8, 16)]);
    assert_eq!(state, before);

    for (prefix, code) in [
        (0x70, [0xc4, 0xe2, 0x70, 0x41, 0x00]), // wrong pp
        (0x71, [0xc4, 0xe2, 0x71, 0x41, 0x00]), // non-reserved vvvv
        (0x7d, [0xc4, 0xe2, 0x7d, 0x41, 0x00]), // L=1 is #UD for this form
    ] {
        let _ = prefix;
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = 0x0000_7fff_ffff_fff8;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(&code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());
    }
}

#[test]
fn a7_2d_vpblendvb_exhausts_mask_selector_and_ignored_nibble() {
    let mut src1 = [0u8; 16];
    let mut src2 = [0u8; 16];
    for lane in 0..16 {
        src1[lane] = 0x10 + lane as u8;
        src2[lane] = 0x80 + lane as u8;
    }

    for selector in 0..16u8 {
        for ignored in 0..16u8 {
            let candidates = (1..16u8)
                .filter(|index| *index != selector)
                .collect::<Vec<_>>();
            let src1_index = candidates[0];
            let src2_index = candidates[1];
            let p1 = ((!src1_index) & 0x0f) << 3 | 1;
            let code = [
                0xc4,
                0xe3,
                p1,
                0x4c,
                0xc0 | src2_index,
                (selector << 4) | ignored,
            ];
            let decoded =
                long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                    .expect("VEX.128 VPBLENDVB decodes");
            assert_eq!(decoded.length, 6);
            assert!(matches!(decoded.operation, Operation::VexSse41Binary {
                kind: long_decode::Sse41Kind::Pblendvb,
                destination: 0,
                src1,
                source: Sse3Source::Register(rm),
                immediate
            } if src1 == src1_index && rm == src2_index && immediate == ((selector << 4) | ignored)));

            let mut state = state_with(CR4_OSXSAVE);
            state.rflags = 0x8d7;
            {
                let sse = state.sse.as_mut().unwrap();
                for lane in 0..16 {
                    let sign = ((selector as usize + lane) & 1) != 0;
                    sse.xmm[usize::from(selector)][lane] =
                        (u8::from(sign) << 7) | ((lane as u8 + ignored) & 0x7f);
                }
                sse.xmm[usize::from(src1_index)] = src1;
                sse.xmm[usize::from(src2_index)] = src2;
                sse.ymm_hi[0] = [0xa5; 16];
            }
            let mask_before = state.sse.as_ref().unwrap().xmm[usize::from(selector)];
            let before_flags = state.rflags;
            let before_mxcsr = state.sse.as_ref().unwrap().mxcsr;
            let mut memory = Ram::new(CODE, &code);
            assert!(matches!(
                execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                StepOutcome::Advanced
            ));
            let mut expected = [0; 16];
            for lane in 0..16 {
                expected[lane] = if mask_before[lane] & 0x80 != 0 {
                    src2[lane]
                } else {
                    src1[lane]
                };
            }
            assert_eq!(state.sse.as_ref().unwrap().xmm[0], expected);
            assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
            assert_eq!(state.rflags, before_flags);
            assert_eq!(state.sse.as_ref().unwrap().mxcsr, before_mxcsr);
        }
    }
}

#[test]
fn a7_2d_vpblendvb_alias_extended_memory_fault_and_invalid_forms() {
    let src1: [u8; 16] = std::array::from_fn(|lane| 0x20 + lane as u8);
    let src2: [u8; 16] = std::array::from_fn(|lane| 0xa0 + lane as u8);
    let mask: [u8; 16] =
        std::array::from_fn(|lane| ((u8::from(lane % 2 != 0)) << 7) | (0x31 + lane as u8 & 0x7f));
    let expected = |left: &[u8; 16], right: &[u8; 16], controls: &[u8; 16]| {
        std::array::from_fn(|lane| {
            if controls[lane] & 0x80 != 0 {
                right[lane]
            } else {
                left[lane]
            }
        })
    };

    // Destination may alias either data operand or the selected mask register.
    for (destination, rm, selector) in [(1u8, 2u8, 3u8), (2, 2, 3), (0, 2, 0)] {
        let src1_index = 1usize;
        let rm_index = usize::from(rm);
        let code = [
            0xc4,
            0xe3,
            0x71,
            0x4c,
            0xc0 | (destination << 3) | rm,
            selector << 4 | 0x0f,
        ];
        let mut state = state_with(CR4_OSXSAVE);
        {
            let sse = state.sse.as_mut().unwrap();
            sse.xmm[src1_index] = src1;
            sse.xmm[rm_index] = src2;
            sse.xmm[usize::from(selector)] = mask;
        }
        let mask_before = state.sse.as_ref().unwrap().xmm[usize::from(selector)];
        let mut memory = Ram::new(CODE, &code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(
            state.sse.as_ref().unwrap().xmm[usize::from(destination)],
            expected(&src1, &src2, &mask_before)
        );
    }

    // VEX.R, VEX.B, VEX.vvvv and an immediate-selected high mask register.
    let code = [0xc4, 0x03, 0x31, 0x4c, 0xd3, 0xff]; // xmm10,xmm9,xmm11,xmm15
    let mut state = state_with(CR4_OSXSAVE);
    state.sse.as_mut().unwrap().xmm[9] = src1;
    state.sse.as_mut().unwrap().xmm[11] = src2;
    state.sse.as_mut().unwrap().xmm[15] = mask;
    let mut memory = Ram::new(CODE, &code);
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(
        state.sse.as_ref().unwrap().xmm[10],
        expected(&src1, &src2, &mask)
    );

    let code = [0xc4, 0xe3, 0x71, 0x4c, 0x00, 0x80]; // xmm0,xmm1,[rax],xmm8
    let address = DATA + 3;
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rax as usize] = address;
    state.sse.as_mut().unwrap().xmm[1] = src1;
    state.sse.as_mut().unwrap().xmm[8] = mask;
    let mut data = vec![0; 0x40];
    data[3..19].copy_from_slice(&src2);
    let mut memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data,
        reads: Vec::new(),
        fail_at: None,
    };
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(memory.reads, vec![(address, 16)]);
    assert_eq!(
        state.sse.as_ref().unwrap().xmm[0],
        expected(&src1, &src2, &mask)
    );
    assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);

    let mut fault_state = state_with(CR4_OSXSAVE);
    fault_state.gpr[Register::Rax as usize] = DATA + 0xff8;
    fault_state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
    fault_state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
    fault_state.sse.as_mut().unwrap().xmm[1] = src1;
    fault_state.sse.as_mut().unwrap().xmm[8] = mask;
    let before = fault_state.clone();
    let mut fault_memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data: vec![0; 0x1000],
        reads: Vec::new(),
        fail_at: Some(DATA + 0x1000),
    };
    let outcome = execute::step(
        &mut fault_state,
        &mut fault_memory,
        AccessContext::default(),
    )
    .unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault)
        if fault.vector == 14 && fault.error_code == Some(0) && fault.linear_address == Some(DATA + 0x1000)));
    assert_eq!(fault_memory.reads, vec![(DATA + 0xff8, 16)]);
    assert_eq!(fault_state, before);

    for (bad_code, should_be_ud) in [
        ([0xc4, 0xe3, 0x70, 0x4c, 0x00, 0x80], true), // wrong pp
        ([0xc4, 0xe3, 0xf1, 0x4c, 0x00, 0x80], true), // W=1
        ([0xc4, 0xe3, 0x75, 0x4c, 0x00, 0x80], false), // valid AVX2 L=1
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = 0x0000_7fff_ffff_fff8;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(&bad_code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        if should_be_ud {
            assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
        } else {
            assert!(matches!(outcome, StepOutcome::Unsupported { opcode: 0x4c }));
        }
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());
    }
}

#[test]
fn a7_2d_vmpsadbw_exhausts_controls_and_ignores_high_immediate_bits() {
    let src1: [u8; 16] =
        std::array::from_fn(|index| (index as u8).wrapping_mul(37).wrapping_add(11));
    let src2: [u8; 16] =
        std::array::from_fn(|index| (index as u8).wrapping_mul(29).wrapping_add(43));

    for (w, prefix_w) in [(false, 0x71), (true, 0xf1)] {
        for immediate in 0..=u8::MAX {
            let code = [0xc4, 0xe3, prefix_w, 0x42, 0xc2, immediate];
            let decoded =
                long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                    .expect("VEX.128 VMPSADBW decodes");
            assert_eq!(decoded.length, 6);
            assert!(matches!(decoded.operation, Operation::VexSse41Binary {
                kind: long_decode::Sse41Kind::Mpsadbw,
                destination: 0,
                src1: 1,
                source: Sse3Source::Register(2),
                immediate: decoded_imm
            } if decoded_imm == immediate));
            assert_eq!(decoded.vex.unwrap().w, w);

            let block1 = usize::from((immediate >> 2) & 1) * 4;
            let block2 = usize::from(immediate & 3) * 4;
            let mut expected = [0u8; 16];
            for lane in 0..8 {
                let sum: u16 = (0..4)
                    .map(|byte| src1[block1 + lane + byte].abs_diff(src2[block2 + byte]) as u16)
                    .sum();
                expected[lane * 2..lane * 2 + 2].copy_from_slice(&sum.to_le_bytes());
            }

            let mut state = state_with(CR4_OSXSAVE);
            state.rflags = 0x8d7;
            state.sse.as_mut().unwrap().xmm[1] = src1;
            state.sse.as_mut().unwrap().xmm[2] = src2;
            state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
            let flags_before = state.rflags;
            let mxcsr_before = state.sse.as_ref().unwrap().mxcsr;
            let mut memory = Ram::new(CODE, &code);
            assert!(matches!(
                execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                StepOutcome::Advanced
            ));
            assert_eq!(
                state.sse.as_ref().unwrap().xmm[0],
                expected,
                "imm={immediate:02x}"
            );
            assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
            assert_eq!(state.rflags, flags_before);
            assert_eq!(state.sse.as_ref().unwrap().mxcsr, mxcsr_before);
        }
    }
}

#[test]
fn a7_2d_vmpsadbw_alias_extended_memory_fault_and_invalid_forms() {
    let src1: [u8; 16] = std::array::from_fn(|index| 0xf0u8.wrapping_sub(index as u8 * 7));
    let src2: [u8; 16] = std::array::from_fn(|index| 0x13u8.wrapping_add(index as u8 * 11));
    let immediate = 0xa5;
    let expected = || {
        let block1 = usize::from((immediate >> 2) & 1) * 4;
        let block2 = usize::from(immediate & 3) * 4;
        let mut result = [0; 16];
        for lane in 0..8 {
            let sum: u16 = (0..4)
                .map(|byte| src1[block1 + lane + byte].abs_diff(src2[block2 + byte]) as u16)
                .sum();
            result[lane * 2..lane * 2 + 2].copy_from_slice(&sum.to_le_bytes());
        }
        result
    };

    for (destination, rm) in [(1u8, 2u8), (2, 2)] {
        let code = [
            0xc4,
            0xe3,
            0x71,
            0x42,
            0xc0 | (destination << 3) | rm,
            immediate,
        ];
        let mut state = state_with(CR4_OSXSAVE);
        state.sse.as_mut().unwrap().xmm[1] = src1;
        state.sse.as_mut().unwrap().xmm[2] = src2;
        let mut memory = Ram::new(CODE, &code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(
            state.sse.as_ref().unwrap().xmm[usize::from(destination)],
            expected()
        );
    }

    // Extended destination, VEX.vvvv source, and ModRM.r/m source registers.
    let code = [0xc4, 0x03, 0x31, 0x42, 0xd3, immediate];
    let mut state = state_with(CR4_OSXSAVE);
    state.sse.as_mut().unwrap().xmm[9] = src1;
    state.sse.as_mut().unwrap().xmm[11] = src2;
    let mut memory = Ram::new(CODE, &code);
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(state.sse.as_ref().unwrap().xmm[10], expected());

    let code = [0xc4, 0xe3, 0x71, 0x42, 0x00, immediate];
    let address = DATA + 3;
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rax as usize] = address;
    state.sse.as_mut().unwrap().xmm[1] = src1;
    let mut data = vec![0; 0x40];
    data[3..19].copy_from_slice(&src2);
    let mut memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data,
        reads: Vec::new(),
        fail_at: None,
    };
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(memory.reads, vec![(address, 16)]);
    assert_eq!(state.sse.as_ref().unwrap().xmm[0], expected());

    let mut fault_state = state_with(CR4_OSXSAVE);
    fault_state.gpr[Register::Rax as usize] = DATA + 0xff8;
    fault_state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
    fault_state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
    fault_state.sse.as_mut().unwrap().xmm[1] = src1;
    let before = fault_state.clone();
    let mut fault_memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data: vec![0; 0x1000],
        reads: Vec::new(),
        fail_at: Some(DATA + 0x1000),
    };
    let outcome = execute::step(
        &mut fault_state,
        &mut fault_memory,
        AccessContext::default(),
    )
    .unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault)
        if fault.vector == 14 && fault.error_code == Some(0) && fault.linear_address == Some(DATA + 0x1000)));
    assert_eq!(fault_memory.reads, vec![(DATA + 0xff8, 16)]);
    assert_eq!(fault_state, before);

    for (bad_code, should_be_ud) in [
        ([0xc4, 0xe3, 0x70, 0x42, 0x00, 0xff], true), // wrong pp
        ([0xc4, 0xe3, 0x75, 0x42, 0x00, 0xff], false), // valid AVX2 L=1
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = 0x0000_7fff_ffff_fff8;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(&bad_code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        if should_be_ud {
            assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
        } else {
            assert!(matches!(outcome, StepOutcome::Unsupported { opcode: 0x42 }));
        }
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());
    }
}

#[test]
fn a7_2d_vdppd_exhausts_product_output_and_ignored_controls() {
    let src1 = [2.0f64.to_le_bytes(), 3.0f64.to_le_bytes()].concat();
    let src2 = [4.0f64.to_le_bytes(), 5.0f64.to_le_bytes()].concat();

    for (w, prefix_w) in [(false, 0x71), (true, 0xf1)] {
        for immediate in 0..=u8::MAX {
            let code = [0xc4, 0xe3, prefix_w, 0x41, 0xc2, immediate];
            let decoded =
                long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                    .expect("VEX.128 DPPD decodes");
            assert_eq!(decoded.length, 6);
            assert!(matches!(decoded.operation, Operation::VexFpMisc {
                kind: long_decode::SseFpMiscKind::Dppd,
                shape: long_decode::SseFpShape::Packed64,
                bits: 128,
                destination: 0,
                src1: 1,
                source: Sse3Source::Register(2),
                immediate: decoded_imm
            } if decoded_imm == immediate));
            assert_eq!(decoded.vex.unwrap().w, w);

            let mut dot = 0.0f64;
            if immediate & (1 << 4) != 0 {
                dot += 2.0 * 4.0;
            }
            if immediate & (1 << 5) != 0 {
                dot += 3.0 * 5.0;
            }
            let expected: [u8; 16] = [
                if immediate & 1 != 0 { dot } else { 0.0 }.to_le_bytes(),
                if immediate & 2 != 0 { dot } else { 0.0 }.to_le_bytes(),
            ]
            .concat()
            .try_into()
            .unwrap();

            let mut state = state_with(CR4_OSXSAVE);
            state.rflags = 0x8d7;
            state.sse.as_mut().unwrap().xmm[1] = src1.clone().try_into().unwrap();
            state.sse.as_mut().unwrap().xmm[2] = src2.clone().try_into().unwrap();
            state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
            let flags_before = state.rflags;
            let mxcsr_before = state.sse.as_ref().unwrap().mxcsr;
            let mut memory = Ram::new(CODE, &code);
            assert!(matches!(
                execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
                StepOutcome::Advanced
            ));
            assert_eq!(
                state.sse.as_ref().unwrap().xmm[0],
                expected,
                "imm={immediate:02x}"
            );
            assert_eq!(state.sse.as_ref().unwrap().ymm_hi[0], [0; 16]);
            assert_eq!(state.rflags, flags_before);
            assert_eq!(state.sse.as_ref().unwrap().mxcsr, mxcsr_before);
        }
    }
}

#[test]
fn a7_2d_vdppd_alias_memory_fault_nan_and_invalid_forms() {
    const CR4_BASE: u64 = 1 << 5;
    const CR4_OSXMMEXCPT: u64 = 1 << 10;
    let run_public = |state: &mut LongModeState, code: &[u8]| {
        state.activity = Some(od_isa::CpuActivity::Running);
        state.sti_shadow = Some(od_isa::StiShadow::Clear);
        state.cr4 = Some(CR4_BASE | CR4_OSFXSR | CR4_OSXSAVE | CR4_OSXMMEXCPT);
        state.xcr0 = Some(0b111);
        let mut memory = Ram::new(CODE, code);
        execute::run_with_cpuid_profile(
            state,
            &mut memory,
            execute::RunConfig {
                instruction_budget: 1,
                stop_rip: None,
                context: AccessContext::default(),
            },
            &od_isa::cpuid::CpuidProfile::OdX8664V2Windows,
            || false,
        )
    };
    let src1_values = [2.0f64, 3.0f64];
    let src2_values = [4.0f64, 5.0f64];
    let src1: [u8; 16] = [src1_values[0].to_le_bytes(), src1_values[1].to_le_bytes()]
        .concat()
        .try_into()
        .unwrap();
    let src2: [u8; 16] = [src2_values[0].to_le_bytes(), src2_values[1].to_le_bytes()]
        .concat()
        .try_into()
        .unwrap();
    let expected_for = |imm: u8| {
        let mut dot = 0.0f64;
        if imm & (1 << 4) != 0 {
            dot += src1_values[0] * src2_values[0];
        }
        if imm & (1 << 5) != 0 {
            dot += src1_values[1] * src2_values[1];
        }
        let result: [u8; 16] = [
            if imm & 1 != 0 { dot } else { 0.0 }.to_le_bytes(),
            if imm & 2 != 0 { dot } else { 0.0 }.to_le_bytes(),
        ]
        .concat()
        .try_into()
        .unwrap();
        result
    };

    for (destination, rm) in [(1u8, 2u8), (2, 2)] {
        let code = [0xc4, 0xe3, 0x71, 0x41, 0xc0 | (destination << 3) | rm, 0x33];
        let mut state = state_with(CR4_OSXSAVE);
        state.sse.as_mut().unwrap().xmm[1] = src1;
        state.sse.as_mut().unwrap().xmm[2] = src2;
        let mut memory = Ram::new(CODE, &code);
        assert!(matches!(
            execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
            StepOutcome::Advanced
        ));
        assert_eq!(
            state.sse.as_ref().unwrap().xmm[usize::from(destination)],
            expected_for(0x33)
        );
    }

    // Extended destination, VEX.vvvv SRC1 and ModRM.r/m SRC2.
    let code = [0xc4, 0x03, 0x31, 0x41, 0xd3, 0x33];
    let mut state = state_with(CR4_OSXSAVE);
    state.sse.as_mut().unwrap().xmm[9] = src1;
    state.sse.as_mut().unwrap().xmm[11] = src2;
    let mut memory = Ram::new(CODE, &code);
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(state.sse.as_ref().unwrap().xmm[10], expected_for(0x33));

    let code = [0xc4, 0xe3, 0x71, 0x41, 0x00, 0x33];
    let address = DATA + 3;
    let mut state = state_with(CR4_OSXSAVE);
    state.gpr[Register::Rax as usize] = address;
    state.sse.as_mut().unwrap().xmm[1] = src1;
    let mut data = vec![0; 0x40];
    data[3..19].copy_from_slice(&src2);
    let mut memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data,
        reads: Vec::new(),
        fail_at: None,
    };
    assert!(matches!(
        execute::step(&mut state, &mut memory, AccessContext::default()).unwrap(),
        StepOutcome::Advanced
    ));
    assert_eq!(memory.reads, vec![(address, 16)]);
    assert_eq!(state.sse.as_ref().unwrap().xmm[0], expected_for(0x33));

    let mut fault_state = state_with(CR4_OSXSAVE);
    fault_state.gpr[Register::Rax as usize] = DATA + 0xff8;
    fault_state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
    fault_state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
    fault_state.sse.as_mut().unwrap().xmm[1] = src1;
    let before = fault_state.clone();
    let mut fault_memory = LogicTraceMemory {
        code: code.to_vec(),
        data_base: DATA,
        data: vec![0; 0x1000],
        reads: Vec::new(),
        fail_at: Some(DATA + 0x1000),
    };
    let outcome = execute::step(
        &mut fault_state,
        &mut fault_memory,
        AccessContext::default(),
    )
    .unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault)
        if fault.vector == 14 && fault.error_code == Some(0) && fault.linear_address == Some(DATA + 0x1000)));
    assert_eq!(fault_memory.reads, vec![(DATA + 0xff8, 16)]);
    assert_eq!(fault_state, before);

    // The selected SNaN product raises IE; the unselected SNaN is not evaluated.
    let signaling_nan = 0x7ff0_0000_0000_0001u64.to_le_bytes();
    let mut nan_state = state_with(CR4_OSXSAVE | CR4_OSXMMEXCPT);
    nan_state.sse.as_mut().unwrap().mxcsr &= !(1 << 7); // unmask IE
    nan_state.sse.as_mut().unwrap().xmm[1][..8].copy_from_slice(&signaling_nan);
    nan_state.sse.as_mut().unwrap().xmm[1][8..].copy_from_slice(&3.0f64.to_le_bytes());
    nan_state.sse.as_mut().unwrap().xmm[2] = src2;
    let unmasked_code = [0xc4, 0xe3, 0x71, 0x41, 0xc2, 0x11]; // multiply low, output low
    let before_destination = nan_state.sse.as_ref().unwrap().xmm[0];
    let before_rip = nan_state.rip;
    let outcome = run_public(&mut nan_state, &unmasked_code);
    assert!(
        matches!(outcome.exit, execute::RunExit::Fault(ref fault) if fault.vector == 19),
        "selected SNaN should raise #XM, got {outcome:?}"
    );
    assert_eq!(nan_state.sse.as_ref().unwrap().mxcsr & 1, 1); // sticky IE
    assert_eq!(nan_state.sse.as_ref().unwrap().xmm[0], before_destination);
    assert_eq!(nan_state.rip, before_rip);

    nan_state.sse.as_mut().unwrap().mxcsr &= !1; // clear sticky IE, leave IE unmasked
    let unselected_code = [0xc4, 0xe3, 0x71, 0x41, 0xc2, 0x01]; // no product selected
    let outcome = run_public(&mut nan_state, &unselected_code);
    assert!(matches!(
        outcome.exit,
        execute::RunExit::InstructionBudgetExhausted
    ));
    assert_eq!(nan_state.sse.as_ref().unwrap().mxcsr & 1, 0);

    // Preserve masked multiply-stage OE/PE when the later dot-product add
    // raises an unmasked IE. Generic packed-operation aggregation would erase
    // the already-prioritized flags from the first stage.
    let mut staged_state = state_with(CR4_OSXSAVE | CR4_OSXMMEXCPT);
    staged_state.sse.as_mut().unwrap().mxcsr = 0x1f00; // IE unmasked; OE/PE masked
    staged_state.sse.as_mut().unwrap().xmm[1] =
        [f64::MAX.to_le_bytes(), f64::NEG_INFINITY.to_le_bytes()]
            .concat()
            .try_into()
            .unwrap();
    staged_state.sse.as_mut().unwrap().xmm[2] = [2.0f64.to_le_bytes(), 1.0f64.to_le_bytes()]
        .concat()
        .try_into()
        .unwrap();
    let staged_code = [0xc4, 0xe3, 0x71, 0x41, 0xc2, 0x33];
    let outcome = run_public(&mut staged_state, &staged_code);
    assert!(matches!(
        outcome.exit,
        execute::RunExit::Fault(ref fault) if fault.vector == 19
    ));
    assert_eq!(staged_state.sse.as_ref().unwrap().mxcsr, 0x1f29);

    // With IE masked, the selected SNaN commits and IE becomes sticky; payload is unspecified.
    let mut masked_state = state_with(CR4_OSXSAVE | CR4_OSXMMEXCPT);
    masked_state.sse.as_mut().unwrap().xmm[1][..8].copy_from_slice(&signaling_nan);
    masked_state.sse.as_mut().unwrap().xmm[1][8..].copy_from_slice(&3.0f64.to_le_bytes());
    masked_state.sse.as_mut().unwrap().xmm[2] = src2;
    let outcome = run_public(&mut masked_state, &unmasked_code);
    assert!(matches!(
        outcome.exit,
        execute::RunExit::InstructionBudgetExhausted
    ));
    assert_eq!(masked_state.sse.as_ref().unwrap().mxcsr & 1, 1);

    for (bad_code, should_be_ud) in [
        ([0xc4, 0xe3, 0x70, 0x41, 0x00, 0x33], true), // wrong pp
        ([0xc4, 0xe3, 0x75, 0x41, 0x00, 0x33], true), // L=1 is explicitly #UD
    ] {
        let mut state = state_with(CR4_OSXSAVE);
        state.gpr[Register::Rax as usize] = 0x0000_7fff_ffff_fff8;
        let before = state.clone();
        let mut memory = VexAdmissionMemory::new(&bad_code);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        if should_be_ud {
            assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
        }
        assert_eq!(state, before);
        assert!(memory.reads.is_empty());
    }
}

#[test]
fn a7_2d_vex_sse2_pack_unpack_forms_decode_execute_and_fault_atomically() {
    use od_isa::sse2_int::Sse2IntKind as K;
    const PAGE_BOUNDARY: u64 = 0x30000;

    let forms = [
        (0x60, K::Punpcklbw),
        (0x61, K::Punpcklwd),
        (0x62, K::Punpckldq),
        (0x6c, K::Punpcklqdq),
        (0x68, K::Punpckhbw),
        (0x69, K::Punpckhwd),
        (0x6a, K::Punpckhdq),
        (0x6d, K::Punpckhqdq),
        (0x63, K::Packsswb),
        (0x6b, K::Packssdw),
        (0x67, K::Packuswb),
    ];

    let input_lane = |opcode: u8, lane: usize, source: bool| -> [u8; 16] {
        let mut bytes = [0u8; 16];
        if opcode == 0x63 || opcode == 0x67 {
            let values = if source {
                [300i16, -200, 2, 127, 128, 255, 256, -1]
            } else {
                [-300i16, -128, -1, 0, 1, 127, 128, 400]
            };
            for (i, value) in values.into_iter().enumerate() {
                let lane_value = value.wrapping_add((lane as i16) * 3);
                bytes[i * 2..i * 2 + 2].copy_from_slice(&lane_value.to_le_bytes());
            }
        } else if opcode == 0x6b {
            let values = if source {
                [40_000i32, -40_000, -1, 32_767]
            } else {
                [-50_000i32, -32_768, 32_768, 0]
            };
            for (i, value) in values.into_iter().enumerate() {
                let lane_value = value.wrapping_add((lane as i32) * 11);
                bytes[i * 4..i * 4 + 4].copy_from_slice(&lane_value.to_le_bytes());
            }
        } else {
            for (i, byte) in bytes.iter_mut().enumerate() {
                *byte = (lane as u8)
                    .wrapping_mul(0x40)
                    .wrapping_add((source as u8).wrapping_mul(0x19))
                    .wrapping_add(i as u8);
            }
        }
        bytes
    };

    let expected_lane = |opcode: u8, first: [u8; 16], second: [u8; 16]| -> [u8; 16] {
        let mut out = [0u8; 16];
        match opcode {
            0x63 | 0x67 => {
                for i in 0..8 {
                    let a = i16::from_le_bytes([first[2 * i], first[2 * i + 1]]);
                    let b = i16::from_le_bytes([second[2 * i], second[2 * i + 1]]);
                    let clamp = |value: i16| -> u8 {
                        if opcode == 0x63 {
                            value.clamp(-128, 127) as i8 as u8
                        } else {
                            value.clamp(0, 255) as u8
                        }
                    };
                    out[i] = clamp(a);
                    out[8 + i] = clamp(b);
                }
            }
            0x6b => {
                for i in 0..4 {
                    let a = i32::from_le_bytes(first[4 * i..4 * i + 4].try_into().unwrap());
                    let b = i32::from_le_bytes(second[4 * i..4 * i + 4].try_into().unwrap());
                    let a = a.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
                    let b = b.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
                    out[2 * i..2 * i + 2].copy_from_slice(&a.to_le_bytes());
                    out[8 + 2 * i..8 + 2 * i + 2].copy_from_slice(&b.to_le_bytes());
                }
            }
            _ => {
                let (element, high) = match opcode {
                    0x60 | 0x68 => (1, opcode == 0x68),
                    0x61 | 0x69 => (2, opcode == 0x69),
                    0x62 | 0x6a => (4, opcode == 0x6a),
                    0x6c | 0x6d => (8, opcode == 0x6d),
                    _ => unreachable!("listed PUNPCK/PACK opcode"),
                };
                let elements = 16 / element;
                let start = if high { elements / 2 } else { 0 };
                for i in 0..elements / 2 {
                    let source_element = start + i;
                    let out_element = i * 2;
                    out[out_element * element..(out_element + 1) * element].copy_from_slice(
                        &first[source_element * element..(source_element + 1) * element],
                    );
                    out[(out_element + 1) * element..(out_element + 2) * element].copy_from_slice(
                        &second[source_element * element..(source_element + 1) * element],
                    );
                }
            }
        }
        out
    };

    for (opcode, kind) in forms {
        for bits in [128u32, 256] {
            let wide = bits == 256;
            for w in [false, true] {
                // Use three-byte VEX so WIG is tested independently of L for every form.
                let p1 = (if wide { 0x04 } else { 0 }) | 0x71 | (u8::from(w) << 7);
                let code = [0xc4, 0xe1, p1, opcode, 0xc2];
                let decoded =
                    long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                        .unwrap_or_else(|error| panic!("{code:02x?}: {error:?}"));
                assert!(
                    matches!(decoded.operation,
                    Operation::VexSse2Int {
                        kind: actual_kind,
                        bits: actual_bits,
                        destination: 0,
                        src1: 1,
                        source: Sse3Source::Register(2),
                        ..
                    } if actual_kind == kind && actual_bits == bits),
                    "{code:02x?}: {:?}",
                    decoded.operation
                );

                let mut state = state_with(CR4_OSXSAVE);
                state.rflags = 0x8d7;
                {
                    let sse = state.sse.as_mut().unwrap();
                    sse.xmm[1] = input_lane(opcode, 0, false);
                    sse.xmm[2] = input_lane(opcode, 0, true);
                    sse.ymm_hi[1] = input_lane(opcode, 1, false);
                    sse.ymm_hi[2] = input_lane(opcode, 1, true);
                    sse.ymm_hi[0] = [0xa5; 16];
                }
                let before_flags = state.rflags;
                let before_mxcsr = state.sse.as_ref().unwrap().mxcsr;
                let mut memory = Ram::new(CODE, &code);
                let outcome =
                    execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
                assert!(
                    matches!(outcome, StepOutcome::Advanced),
                    "{code:02x?}: {outcome:?}"
                );
                let sse = state.sse.as_ref().unwrap();
                assert_eq!(
                    sse.xmm[0],
                    expected_lane(
                        opcode,
                        input_lane(opcode, 0, false),
                        input_lane(opcode, 0, true)
                    ),
                    "{code:02x?} low lane"
                );
                assert_eq!(
                    sse.ymm_hi[0],
                    if wide {
                        expected_lane(
                            opcode,
                            input_lane(opcode, 1, false),
                            input_lane(opcode, 1, true),
                        )
                    } else {
                        [0; 16]
                    },
                    "{code:02x?} high lane/zeroing"
                );
                assert_eq!(state.rflags, before_flags, "{code:02x?} flags");
                assert_eq!(sse.mxcsr, before_mxcsr, "{code:02x?} MXCSR");

                // A real memory-source encoding reads exactly m128 for L=0 and m256 as
                // two ordered 16-byte lane reads for L=1, even at an unaligned address.
                let memory_code = [0xc4, 0xe1, p1, opcode, 0x00];
                let mut memory_state = state_with(CR4_OSXSAVE);
                memory_state.gpr[0] = DATA + 3;
                memory_state.sse.as_mut().unwrap().xmm[1] = input_lane(opcode, 0, false);
                memory_state.sse.as_mut().unwrap().ymm_hi[1] = input_lane(opcode, 1, false);
                let mut traced = FpReadTraceMemory::new(&memory_code, None);
                let outcome =
                    execute::step(&mut memory_state, &mut traced, AccessContext::default())
                        .unwrap();
                assert!(
                    matches!(outcome, StepOutcome::Advanced),
                    "{memory_code:02x?}: {outcome:?}"
                );
                assert_eq!(
                    traced.reads,
                    if wide {
                        vec![(DATA + 3, 16), (DATA + 19, 16)]
                    } else {
                        vec![(DATA + 3, 16)]
                    },
                    "{memory_code:02x?} exact unaligned read"
                );
                let memory_sse = memory_state.sse.as_ref().unwrap();
                assert_eq!(
                    memory_sse.xmm[0],
                    expected_lane(opcode, input_lane(opcode, 0, false), [0; 16]),
                    "{memory_code:02x?} memory low lane"
                );
                assert_eq!(
                    memory_sse.ymm_hi[0],
                    if wide {
                        expected_lane(opcode, input_lane(opcode, 1, false), [0; 16])
                    } else {
                        [0; 16]
                    },
                    "{memory_code:02x?} memory high lane/zeroing"
                );

                // Cross a page boundary inside the source operand. For VEX.256,
                // the low-lane read completes and the high-lane read faults; the
                // architectural destination and RIP must still remain unchanged.
                let fault_address = PAGE_BOUNDARY - if wide { 16 } else { 8 };
                let mut fault_state = state_with(CR4_OSXSAVE);
                fault_state.gpr[0] = fault_address;
                fault_state.sse.as_mut().unwrap().xmm[0] = [0x6d; 16];
                fault_state.sse.as_mut().unwrap().ymm_hi[0] = [0xb2; 16];
                fault_state.sse.as_mut().unwrap().xmm[1] = input_lane(opcode, 0, false);
                fault_state.sse.as_mut().unwrap().ymm_hi[1] = input_lane(opcode, 1, false);
                let before = fault_state.clone();
                let mut fault_memory = FpReadTraceMemory::new(&memory_code, Some(PAGE_BOUNDARY));
                let outcome = execute::step(
                    &mut fault_state,
                    &mut fault_memory,
                    AccessContext::default(),
                )
                .unwrap();
                assert!(
                    matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 14 && fault.linear_address == Some(PAGE_BOUNDARY)),
                    "{memory_code:02x?}: {outcome:?}"
                );
                assert_eq!(
                    fault_state, before,
                    "{memory_code:02x?} #PF must not commit destination/RIP"
                );
                assert_eq!(
                    fault_memory.reads,
                    if wide {
                        vec![(fault_address, 16), (PAGE_BOUNDARY, 16)]
                    } else {
                        vec![(fault_address, 16)]
                    },
                    "{memory_code:02x?} fault read sequence"
                );
            }
        }

        // The high-register form uses R/B to select xmm8/xmm10 and vvvv to
        // select xmm9. It is an additional proof of the common VEX field map.
        let extended_code = [0xc4, 0x01, 0x31, opcode, 0xc2];
        let mut extended_state = state_with(CR4_OSXSAVE);
        extended_state.sse.as_mut().unwrap().xmm[9] = input_lane(opcode, 0, false);
        extended_state.sse.as_mut().unwrap().xmm[10] = input_lane(opcode, 0, true);
        let mut extended_memory = Ram::new(CODE, &extended_code);
        let outcome = execute::step(
            &mut extended_state,
            &mut extended_memory,
            AccessContext::default(),
        )
        .unwrap();
        assert!(
            matches!(outcome, StepOutcome::Advanced),
            "{extended_code:02x?}: {outcome:?}"
        );
        assert_eq!(
            extended_state.sse.as_ref().unwrap().xmm[8],
            expected_lane(
                opcode,
                input_lane(opcode, 0, false),
                input_lane(opcode, 0, true),
            ),
            "{extended_code:02x?} R/B/vvvv register extension"
        );

        for (destination, modrm) in [(1usize, 0xca), (2usize, 0xd2)] {
            let alias_code = [0xc4, 0xe1, 0x71, opcode, modrm];
            let mut alias_state = state_with(CR4_OSXSAVE);
            alias_state.sse.as_mut().unwrap().xmm[1] = input_lane(opcode, 0, false);
            alias_state.sse.as_mut().unwrap().xmm[2] = input_lane(opcode, 0, true);
            alias_state.sse.as_mut().unwrap().ymm_hi[destination] = [0xa5; 16];
            let mut alias_memory = Ram::new(CODE, &alias_code);
            let outcome = execute::step(
                &mut alias_state,
                &mut alias_memory,
                AccessContext::default(),
            )
            .unwrap();
            assert!(
                matches!(outcome, StepOutcome::Advanced),
                "{alias_code:02x?}: {outcome:?}"
            );
            let alias_sse = alias_state.sse.as_ref().unwrap();
            assert_eq!(
                alias_sse.xmm[destination],
                expected_lane(
                    opcode,
                    input_lane(opcode, 0, false),
                    input_lane(opcode, 0, true),
                ),
                "{alias_code:02x?} dst alias"
            );
            assert_eq!(
                alias_sse.ymm_hi[destination], [0; 16],
                "{alias_code:02x?} upper zero"
            );
        }

        // Alternate pp values are rejected before a memory source can be read.
        // Opcode 60 has the architecture-confirmed #UD guard; the remaining
        // rows still fail closed internally as Unsupported.
        for pp in [0x00, 0x02, 0x03] {
            let bad_pp = [0xc4, 0xe1, 0x70 | pp, opcode, 0x00];
            let mut bad_state = state_with(CR4_OSXSAVE);
            bad_state.gpr[0] = DATA;
            let before = bad_state.clone();
            let mut bad_memory = FpReadTraceMemory::new(&bad_pp, None);
            let outcome =
                execute::step(&mut bad_state, &mut bad_memory, AccessContext::default()).unwrap();
            if opcode == 0x60 {
                assert!(
                    matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6),
                    "{bad_pp:02x?}: expected #UD, got {outcome:?}"
                );
            } else {
                assert!(
                    matches!(outcome, StepOutcome::Unsupported { opcode: value } if value == opcode),
                    "{bad_pp:02x?}: {outcome:?}"
                );
            }
            assert_eq!(bad_state, before, "{bad_pp:02x?} must not commit");
            assert!(
                bad_memory.reads.is_empty(),
                "{bad_pp:02x?} read operand before refusal"
            );
        }
    }
}

#[test]
fn a7_2d_vex_sse2_integer_compares_decode_execute_and_fault_atomically() {
    use od_isa::sse2_int::Sse2IntKind as K;
    const PAGE_BOUNDARY: u64 = 0x30000;

    let forms = [
        (0x74, K::Pcmpeqb, 1usize, true),
        (0x75, K::Pcmpeqw, 2usize, true),
        (0x76, K::Pcmpeqd, 4usize, true),
        (0x64, K::Pcmpgtb, 1usize, false),
        (0x65, K::Pcmpgtw, 2usize, false),
        (0x66, K::Pcmpgtd, 4usize, false),
    ];

    let source_lane = |element: usize, lane: usize, first: bool, equal_form: bool| {
        let sign = 1u64 << (element * 8 - 1);
        let max = sign - 1;
        let mut bytes = [0u8; 16];
        for i in 0..16 / element {
            let block = i % 4;
            let lane_bias = lane as u64;
            let value = if equal_form {
                match (first, block) {
                    (_, 0) => sign + lane_bias,
                    (true, 1) => 4 + lane_bias,
                    (false, 1) => {
                        4 + lane_bias
                            + if lane == 0 {
                                1u64 << (element * 8 - 8)
                            } else {
                                0
                            }
                    }
                    (_, 2) => 3 + lane_bias,
                    (true, 3) => max.saturating_sub(lane_bias),
                    (false, 3) => lane_bias,
                    _ => unreachable!(),
                }
            } else {
                match (first, block) {
                    (true, 0) => 1 + lane_bias,
                    (false, 0) => lane_bias,
                    (true, 1) => sign + (1u64 << (element * 8 - 8)) + lane_bias,
                    (false, 1) => sign + lane_bias,
                    (true, 2) if lane == 0 => sign + lane_bias,
                    (false, 2) if lane == 0 => lane_bias,
                    (true, 2) => lane_bias,
                    (false, 2) => sign + lane_bias,
                    (true, 3) if lane == 0 => 1 + lane_bias,
                    (false, 3) if lane == 0 => lane_bias,
                    (true, 3) => lane_bias,
                    (false, 3) => 1 + lane_bias,
                    _ => unreachable!(),
                }
            };
            let offset = i * element;
            bytes[offset..offset + element].copy_from_slice(&value.to_le_bytes()[..element]);
        }
        bytes
    };

    let expected_lane = |element: usize, first: [u8; 16], second: [u8; 16], equal_form: bool| {
        let mut expected = [0u8; 16];
        let sign_extend = |value: u64| -> i64 {
            let shift = 64 - element * 8;
            ((value << shift) as i64) >> shift
        };
        for i in 0..16 / element {
            let start = i * element;
            let a = u64::from_le_bytes({
                let mut raw = [0u8; 8];
                raw[..element].copy_from_slice(&first[start..start + element]);
                raw
            });
            let b = u64::from_le_bytes({
                let mut raw = [0u8; 8];
                raw[..element].copy_from_slice(&second[start..start + element]);
                raw
            });
            let predicate = if equal_form {
                a == b
            } else {
                sign_extend(a) > sign_extend(b)
            };
            if predicate {
                expected[start..start + element].fill(0xff);
            }
        }
        expected
    };

    for (opcode, kind, element, equal_form) in forms {
        for bits in [128u32, 256] {
            let wide = bits == 256;
            for w in [false, true] {
                let p1 = (if wide { 0x04 } else { 0 }) | 0x71 | (u8::from(w) << 7);
                let code = [0xc4, 0xe1, p1, opcode, 0xc2]; // dst=xmm0, src1=xmm1, src2=xmm2
                let decoded =
                    long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                        .unwrap_or_else(|error| panic!("{code:02x?}: {error:?}"));
                assert!(
                    matches!(decoded.operation,
                        Operation::VexSse2Int {
                            kind: actual_kind,
                            bits: actual_bits,
                            destination: 0,
                            src1: 1,
                            source: Sse3Source::Register(2),
                            ..
                        } if actual_kind == kind && actual_bits == bits),
                    "{code:02x?}: {:?}",
                    decoded.operation
                );

                let mut state = state_with(CR4_OSXSAVE);
                state.rflags = 0x8d7;
                {
                    let sse = state.sse.as_mut().unwrap();
                    sse.xmm[1] = source_lane(element, 0, true, equal_form);
                    sse.xmm[2] = source_lane(element, 0, false, equal_form);
                    sse.ymm_hi[1] = source_lane(element, 1, true, equal_form);
                    sse.ymm_hi[2] = source_lane(element, 1, false, equal_form);
                    sse.ymm_hi[0] = [0xa5; 16];
                }
                let before_flags = state.rflags;
                let before_mxcsr = state.sse.as_ref().unwrap().mxcsr;
                let mut memory = Ram::new(CODE, &code);
                let outcome =
                    execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
                assert!(
                    matches!(outcome, StepOutcome::Advanced),
                    "{code:02x?}: {outcome:?}"
                );
                let sse = state.sse.as_ref().unwrap();
                assert_eq!(
                    sse.xmm[0],
                    expected_lane(
                        element,
                        source_lane(element, 0, true, equal_form),
                        source_lane(element, 0, false, equal_form),
                        equal_form,
                    ),
                    "{code:02x?} low lane"
                );
                assert_eq!(
                    sse.ymm_hi[0],
                    if wide {
                        expected_lane(
                            element,
                            source_lane(element, 1, true, equal_form),
                            source_lane(element, 1, false, equal_form),
                            equal_form,
                        )
                    } else {
                        [0; 16]
                    },
                    "{code:02x?} high lane/zeroing"
                );
                assert_eq!(state.rflags, before_flags, "{code:02x?} flags");
                assert_eq!(sse.mxcsr, before_mxcsr, "{code:02x?} MXCSR");

                for (destination, modrm) in [(1usize, 0xca), (2usize, 0xd2)] {
                    let alias_code = [0xc4, 0xe1, 0x71, opcode, modrm];
                    let mut alias_state = state_with(CR4_OSXSAVE);
                    alias_state.sse.as_mut().unwrap().xmm[1] =
                        source_lane(element, 0, true, equal_form);
                    alias_state.sse.as_mut().unwrap().xmm[2] =
                        source_lane(element, 0, false, equal_form);
                    let mut alias_memory = Ram::new(CODE, &alias_code);
                    let outcome = execute::step(
                        &mut alias_state,
                        &mut alias_memory,
                        AccessContext::default(),
                    )
                    .unwrap();
                    assert!(
                        matches!(outcome, StepOutcome::Advanced),
                        "{alias_code:02x?}: {outcome:?}"
                    );
                    assert_eq!(
                        alias_state.sse.as_ref().unwrap().xmm[destination],
                        expected_lane(
                            element,
                            source_lane(element, 0, true, equal_form),
                            source_lane(element, 0, false, equal_form),
                            equal_form,
                        ),
                        "{alias_code:02x?} alias"
                    );
                }

                let memory_code = [0xc4, 0xe1, p1, opcode, 0x00];
                let mut memory_state = state_with(CR4_OSXSAVE);
                memory_state.gpr[0] = DATA + 1;
                memory_state.sse.as_mut().unwrap().xmm[1] =
                    source_lane(element, 0, true, equal_form);
                memory_state.sse.as_mut().unwrap().ymm_hi[1] =
                    source_lane(element, 1, true, equal_form);
                memory_state.sse.as_mut().unwrap().ymm_hi[2] =
                    source_lane(element, 1, false, equal_form);
                let mut traced = FpReadTraceMemory::new(&memory_code, None);
                let outcome =
                    execute::step(&mut memory_state, &mut traced, AccessContext::default())
                        .unwrap();
                assert!(
                    matches!(outcome, StepOutcome::Advanced),
                    "{memory_code:02x?}: {outcome:?}"
                );
                assert_eq!(
                    traced.reads,
                    if wide {
                        vec![(DATA + 1, 16), (DATA + 17, 16)]
                    } else {
                        vec![(DATA + 1, 16)]
                    },
                    "{memory_code:02x?} exact unaligned read"
                );
                assert_eq!(
                    memory_state.sse.as_ref().unwrap().xmm[0],
                    expected_lane(
                        element,
                        source_lane(element, 0, true, equal_form),
                        [0; 16],
                        equal_form,
                    ),
                    "{memory_code:02x?} memory result"
                );
                assert_eq!(
                    memory_state.sse.as_ref().unwrap().ymm_hi[0],
                    if wide {
                        expected_lane(
                            element,
                            source_lane(element, 1, true, equal_form),
                            [0; 16],
                            equal_form,
                        )
                    } else {
                        [0; 16]
                    },
                    "{memory_code:02x?} memory high lane/zeroing"
                );

                let fault_address = PAGE_BOUNDARY - if wide { 16 } else { 8 };
                let mut fault_state = state_with(CR4_OSXSAVE);
                fault_state.gpr[0] = fault_address;
                fault_state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
                fault_state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
                fault_state.sse.as_mut().unwrap().xmm[1] =
                    source_lane(element, 0, true, equal_form);
                fault_state.sse.as_mut().unwrap().ymm_hi[1] =
                    source_lane(element, 1, true, equal_form);
                let before = fault_state.clone();
                let mut fault_memory = FpReadTraceMemory::new(&memory_code, Some(PAGE_BOUNDARY));
                let outcome = execute::step(
                    &mut fault_state,
                    &mut fault_memory,
                    AccessContext::default(),
                )
                .unwrap();
                assert!(
                    matches!(outcome, StepOutcome::Fault(ref fault)
                    if fault.vector == 14 && fault.linear_address == Some(PAGE_BOUNDARY)),
                    "{memory_code:02x?}: {outcome:?}"
                );
                assert_eq!(
                    fault_memory.reads,
                    if wide {
                        vec![(fault_address, 16), (PAGE_BOUNDARY, 16)]
                    } else {
                        vec![(fault_address, 16)]
                    },
                    "{memory_code:02x?} fault must follow only the architectural source reads"
                );
                assert_eq!(fault_state, before, "{memory_code:02x?} #PF no commit");
            }
        }

        // Alternate pp is currently refused before the operand read; record the
        // internal Unsupported classification separately from architectural #UD.
        for pp in [0x00, 0x02, 0x03] {
            let bad_code = [0xc4, 0xe1, 0x70 | pp, opcode, 0x00];
            let mut bad_state = state_with(CR4_OSXSAVE);
            bad_state.gpr[0] = DATA;
            let before = bad_state.clone();
            let mut bad_memory = FpReadTraceMemory::new(&bad_code, None);
            let outcome =
                execute::step(&mut bad_state, &mut bad_memory, AccessContext::default()).unwrap();
            assert!(
                matches!(outcome, StepOutcome::Unsupported { opcode: value } if value == opcode),
                "{bad_code:02x?}: {outcome:?}"
            );
            assert_eq!(bad_state, before, "{bad_code:02x?} state");
            assert!(bad_memory.reads.is_empty(), "{bad_code:02x?} no-read");
        }
    }
}

#[test]
fn a7_2d_vex_sse2_wrapping_add_sub_forms_decode_execute_and_fault_atomically() {
    use od_isa::sse2_int::Sse2IntKind as K;
    const PAGE_BOUNDARY: u64 = 0x30000;
    let forms = [
        (0xfc, K::Paddb, 1usize, true),
        (0xfd, K::Paddw, 2usize, true),
        (0xfe, K::Paddd, 4usize, true),
        (0xd4, K::Paddq, 8usize, true),
        (0xf8, K::Psubb, 1usize, false),
        (0xf9, K::Psubw, 2usize, false),
        (0xfa, K::Psubd, 4usize, false),
        (0xfb, K::Psubq, 8usize, false),
    ];
    let operand = |element: usize, lane: usize, first: bool| {
        let mut bytes = [0u8; 16];
        let max = if element == 8 {
            u64::MAX
        } else {
            (1u64 << (element * 8)) - 1
        };
        for i in 0..16 / element {
            let lane_bias = (lane * 3 + i) as u64;
            let value = if first {
                match i % 4 {
                    0 => max,
                    1 => 0,
                    2 => max / 2,
                    _ => 1 + lane_bias,
                }
            } else {
                match i % 4 {
                    0 => 1 + lane_bias,
                    1 => 1,
                    2 => max / 2 + 1,
                    _ => max,
                }
            };
            let start = i * element;
            bytes[start..start + element].copy_from_slice(&value.to_le_bytes()[..element]);
        }
        bytes
    };
    let expected = |element: usize, first: [u8; 16], second: [u8; 16], add: bool| {
        let mut result = [0u8; 16];
        for i in 0..16 / element {
            let start = i * element;
            let mut a = [0u8; 8];
            let mut b = [0u8; 8];
            a[..element].copy_from_slice(&first[start..start + element]);
            b[..element].copy_from_slice(&second[start..start + element]);
            let a = u64::from_le_bytes(a);
            let b = u64::from_le_bytes(b);
            let mask = if element == 8 {
                u64::MAX
            } else {
                (1u64 << (element * 8)) - 1
            };
            let value = if add {
                a.wrapping_add(b) & mask
            } else {
                a.wrapping_sub(b) & mask
            };
            result[start..start + element].copy_from_slice(&value.to_le_bytes()[..element]);
        }
        result
    };

    for (opcode, kind, element, add) in forms {
        for bits in [128u32, 256] {
            let wide = bits == 256;
            for w in [false, true] {
                let p1 = (if wide { 0x04 } else { 0 }) | 0x71 | (u8::from(w) << 7);
                let code = [0xc4, 0xe1, p1, opcode, 0xc2]; // dst=xmm0, src1=xmm1, src2=xmm2
                let decoded =
                    long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                        .unwrap_or_else(|error| panic!("{code:02x?}: {error:?}"));
                assert!(
                    matches!(decoded.operation,
                        Operation::VexSse2Int {
                            kind: actual_kind,
                            bits: actual_bits,
                            destination: 0,
                            src1: 1,
                            source: Sse3Source::Register(2),
                            immediate: 0,
                        } if actual_kind == kind && actual_bits == bits),
                    "{code:02x?}: {:?}",
                    decoded.operation
                );

                let mut state = state_with(CR4_OSXSAVE);
                state.rflags = 0x8d7;
                {
                    let sse = state.sse.as_mut().unwrap();
                    sse.xmm[1] = operand(element, 0, true);
                    sse.xmm[2] = operand(element, 0, false);
                    sse.ymm_hi[1] = operand(element, 1, true);
                    sse.ymm_hi[2] = operand(element, 1, false);
                    sse.ymm_hi[0] = [0xa5; 16];
                }
                let before_flags = state.rflags;
                let before_mxcsr = state.sse.as_ref().unwrap().mxcsr;
                let outcome = execute::step(
                    &mut state,
                    &mut Ram::new(CODE, &code),
                    AccessContext::default(),
                )
                .unwrap();
                assert!(
                    matches!(outcome, StepOutcome::Advanced),
                    "{code:02x?}: {outcome:?}"
                );
                let sse = state.sse.as_ref().unwrap();
                assert_eq!(
                    sse.xmm[0],
                    expected(
                        element,
                        operand(element, 0, true),
                        operand(element, 0, false),
                        add
                    ),
                    "{code:02x?} low result"
                );
                assert_eq!(
                    sse.ymm_hi[0],
                    if wide {
                        expected(
                            element,
                            operand(element, 1, true),
                            operand(element, 1, false),
                            add,
                        )
                    } else {
                        [0; 16]
                    },
                    "{code:02x?} high result/upper zero"
                );
                assert_eq!(state.rflags, before_flags, "{code:02x?} flags");
                assert_eq!(sse.mxcsr, before_mxcsr, "{code:02x?} MXCSR");

                for (destination, modrm) in [(1usize, 0xca), (2usize, 0xd2)] {
                    let alias_code = [0xc4, 0xe1, 0x71, opcode, modrm];
                    let mut alias_state = state_with(CR4_OSXSAVE);
                    alias_state.sse.as_mut().unwrap().xmm[1] = operand(element, 0, true);
                    alias_state.sse.as_mut().unwrap().xmm[2] = operand(element, 0, false);
                    let outcome = execute::step(
                        &mut alias_state,
                        &mut Ram::new(CODE, &alias_code),
                        AccessContext::default(),
                    )
                    .unwrap();
                    assert!(
                        matches!(outcome, StepOutcome::Advanced),
                        "{alias_code:02x?}: {outcome:?}"
                    );
                    assert_eq!(
                        alias_state.sse.as_ref().unwrap().xmm[destination],
                        expected(
                            element,
                            operand(element, 0, true),
                            operand(element, 0, false),
                            add
                        ),
                        "{alias_code:02x?} alias"
                    );
                }

                let memory_code = [0xc4, 0xe1, p1, opcode, 0x00];
                let mut memory_state = state_with(CR4_OSXSAVE);
                memory_state.gpr[0] = DATA + 1;
                memory_state.sse.as_mut().unwrap().xmm[1] = operand(element, 0, true);
                memory_state.sse.as_mut().unwrap().ymm_hi[1] = operand(element, 1, true);
                let mut traced = FpReadTraceMemory::new(&memory_code, None);
                let outcome =
                    execute::step(&mut memory_state, &mut traced, AccessContext::default())
                        .unwrap();
                assert!(
                    matches!(outcome, StepOutcome::Advanced),
                    "{memory_code:02x?}: {outcome:?}"
                );
                assert_eq!(
                    traced.reads,
                    if wide {
                        vec![(DATA + 1, 16), (DATA + 17, 16)]
                    } else {
                        vec![(DATA + 1, 16)]
                    },
                    "{memory_code:02x?} exact unaligned read"
                );
                assert_eq!(
                    memory_state.sse.as_ref().unwrap().xmm[0],
                    expected(element, operand(element, 0, true), [0; 16], add),
                    "{memory_code:02x?} memory low"
                );
                assert_eq!(
                    memory_state.sse.as_ref().unwrap().ymm_hi[0],
                    if wide {
                        expected(element, operand(element, 1, true), [0; 16], add)
                    } else {
                        [0; 16]
                    },
                    "{memory_code:02x?} memory high/upper zero"
                );

                let fault_address = PAGE_BOUNDARY - if wide { 16 } else { 8 };
                let mut fault_state = state_with(CR4_OSXSAVE);
                fault_state.gpr[0] = fault_address;
                fault_state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
                fault_state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
                fault_state.sse.as_mut().unwrap().xmm[1] = operand(element, 0, true);
                fault_state.sse.as_mut().unwrap().ymm_hi[1] = operand(element, 1, true);
                let before = fault_state.clone();
                let mut fault_memory = FpReadTraceMemory::new(&memory_code, Some(PAGE_BOUNDARY));
                let outcome = execute::step(
                    &mut fault_state,
                    &mut fault_memory,
                    AccessContext::default(),
                )
                .unwrap();
                assert!(
                    matches!(outcome, StepOutcome::Fault(ref fault)
                        if fault.vector == 14 && fault.linear_address == Some(PAGE_BOUNDARY)),
                    "{memory_code:02x?}: {outcome:?}"
                );
                assert_eq!(
                    fault_memory.reads,
                    if wide {
                        vec![(fault_address, 16), (PAGE_BOUNDARY, 16)]
                    } else {
                        vec![(fault_address, 16)]
                    },
                    "{memory_code:02x?} fault read trace"
                );
                assert_eq!(fault_state, before, "{memory_code:02x?} #PF no commit");
            }
        }
    }
}

#[test]
fn a7_2d_vex_punpcklbw_rejects_non_66_pp_before_memory_access() {
    for p1 in [0x78, 0x7a, 0x7b] {
        // pp=00, F3, F2; only 66 is defined for VEX.0F60.
        let code = [0xc4, 0xe1, p1, 0x60, 0x00]; // VPUNPCKLBW xmm0,xmm1,[rax] shape.
        let mut state = state_with(CR4_OSXSAVE);
        state.rip = CODE;
        state.gpr[Register::Rax as usize] = u64::MAX;
        let before = state.clone();
        let mut memory = FpReadTraceMemory::new(&code, None);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6),
            "{code:02x?}: {outcome:?}"
        );
        assert_eq!(
            state, before,
            "{code:02x?} invalid pp must not change state"
        );
        assert!(
            memory.reads.is_empty(),
            "{code:02x?} read guest data before #UD"
        );
    }
}

#[test]
fn a7_2d_vex_sse2_saturating_add_sub_forms_decode_execute_and_fault_atomically() {
    use od_isa::sse2_int::Sse2IntKind as K;
    const PAGE_BOUNDARY: u64 = 0x30000;
    let forms = [
        (0xec, K::Paddsb, 1usize, 0u8),
        (0xed, K::Paddsw, 2usize, 0u8),
        (0xdc, K::Paddusb, 1usize, 1u8),
        (0xdd, K::Paddusw, 2usize, 1u8),
        (0xe8, K::Psubsb, 1usize, 2u8),
        (0xe9, K::Psubsw, 2usize, 2u8),
        (0xd8, K::Psubusb, 1usize, 3u8),
        (0xd9, K::Psubusw, 2usize, 3u8),
    ];
    let input = |element: usize, lane: usize, first: bool, mode: u8| {
        let mut bytes = [0u8; 16];
        let signed = mode == 0 || mode == 2;
        let bits = element * 8;
        let signed_min = -(1i64 << (bits - 1));
        let signed_max = (1i64 << (bits - 1)) - 1;
        let unsigned_max = if bits == 16 {
            u16::MAX as i64
        } else {
            u8::MAX as i64
        };
        let signed_a = [
            signed_max, signed_min, -1, signed_min, 0, signed_max, signed_min, 1,
        ];
        let signed_b = [1, 1, 1, 1, signed_min, -1, signed_min, -1];
        let unsigned_a = [unsigned_max, 0, 200, 10, 0, unsigned_max, 1, 100];
        let unsigned_b = [1, 1, 100, 200, unsigned_max, unsigned_max, 200, 100];
        for i in 0..16 / element {
            let index = (i + lane * 2) % 8;
            let value = if signed {
                if first {
                    signed_a[index]
                } else {
                    signed_b[index]
                }
            } else if first {
                unsigned_a[index]
            } else {
                unsigned_b[index]
            };
            let start = i * element;
            bytes[start..start + element].copy_from_slice(&(value as u64).to_le_bytes()[..element]);
        }
        (bytes, signed_min, signed_max, unsigned_max)
    };
    let expected = |element: usize, first: [u8; 16], second: [u8; 16], mode: u8| {
        let mut result = [0u8; 16];
        let signed = mode == 0 || mode == 2;
        let add = mode == 0 || mode == 1;
        let bits = element * 8;
        let min = -(1i64 << (bits - 1));
        let max = (1i64 << (bits - 1)) - 1;
        let unsigned_max = if bits == 16 {
            u16::MAX as i64
        } else {
            u8::MAX as i64
        };
        for i in 0..16 / element {
            let start = i * element;
            let mut a_bytes = [0u8; 8];
            let mut b_bytes = [0u8; 8];
            a_bytes[..element].copy_from_slice(&first[start..start + element]);
            b_bytes[..element].copy_from_slice(&second[start..start + element]);
            let raw_a = u64::from_le_bytes(a_bytes);
            let raw_b = u64::from_le_bytes(b_bytes);
            let value = if signed {
                let shift = 64 - bits;
                let a = ((raw_a << shift) as i64) >> shift;
                let b = ((raw_b << shift) as i64) >> shift;
                if add {
                    a.saturating_add(b).clamp(min, max)
                } else {
                    a.saturating_sub(b).clamp(min, max)
                }
            } else if add {
                (raw_a as i64 + raw_b as i64).min(unsigned_max)
            } else {
                (raw_a as i64 - raw_b as i64).max(0)
            };
            result[start..start + element]
                .copy_from_slice(&(value as u64).to_le_bytes()[..element]);
        }
        result
    };

    for (opcode, kind, element, mode) in forms {
        let (_, signed_min, signed_max, unsigned_max) = input(element, 0, true, mode);
        assert!(signed_min < signed_max && unsigned_max > 0);
        for bits in [128u32, 256] {
            let wide = bits == 256;
            for w in [false, true] {
                let p1 = (if wide { 0x04 } else { 0 }) | 0x71 | (u8::from(w) << 7);
                let code = [0xc4, 0xe1, p1, opcode, 0xc2];
                let decoded =
                    long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                        .unwrap_or_else(|error| panic!("{code:02x?}: {error:?}"));
                assert!(
                    matches!(decoded.operation,
                        Operation::VexSse2Int {
                            kind: actual_kind,
                            bits: actual_bits,
                            destination: 0,
                            src1: 1,
                            source: Sse3Source::Register(2),
                            immediate: 0,
                        } if actual_kind == kind && actual_bits == bits),
                    "{code:02x?}: {:?}",
                    decoded.operation
                );
                let (src1_low, _, _, _) = input(element, 0, true, mode);
                let (src2_low, _, _, _) = input(element, 0, false, mode);
                let (src1_high, _, _, _) = input(element, 1, true, mode);
                let (src2_high, _, _, _) = input(element, 1, false, mode);
                let mut state = state_with(CR4_OSXSAVE);
                state.rflags = 0x8d7;
                {
                    let sse = state.sse.as_mut().unwrap();
                    sse.xmm[1] = src1_low;
                    sse.xmm[2] = src2_low;
                    sse.ymm_hi[1] = src1_high;
                    sse.ymm_hi[2] = src2_high;
                    sse.ymm_hi[0] = [0xa5; 16];
                }
                let flags = state.rflags;
                let mxcsr = state.sse.as_ref().unwrap().mxcsr;
                let outcome = execute::step(
                    &mut state,
                    &mut Ram::new(CODE, &code),
                    AccessContext::default(),
                )
                .unwrap();
                assert!(
                    matches!(outcome, StepOutcome::Advanced),
                    "{code:02x?}: {outcome:?}"
                );
                assert_eq!(
                    state.sse.as_ref().unwrap().xmm[0],
                    expected(element, src1_low, src2_low, mode),
                    "{code:02x?} low saturation"
                );
                assert_eq!(
                    state.sse.as_ref().unwrap().ymm_hi[0],
                    if wide {
                        expected(element, src1_high, src2_high, mode)
                    } else {
                        [0; 16]
                    },
                    "{code:02x?} high saturation/upper zero"
                );
                assert_eq!(state.rflags, flags, "{code:02x?} flags");
                assert_eq!(
                    state.sse.as_ref().unwrap().mxcsr,
                    mxcsr,
                    "{code:02x?} MXCSR"
                );

                for (destination, modrm) in [(1usize, 0xca), (2usize, 0xd2)] {
                    let alias_code = [0xc4, 0xe1, 0x71, opcode, modrm];
                    let mut alias_state = state_with(CR4_OSXSAVE);
                    alias_state.sse.as_mut().unwrap().xmm[1] = src1_low;
                    alias_state.sse.as_mut().unwrap().xmm[2] = src2_low;
                    let outcome = execute::step(
                        &mut alias_state,
                        &mut Ram::new(CODE, &alias_code),
                        AccessContext::default(),
                    )
                    .unwrap();
                    assert!(
                        matches!(outcome, StepOutcome::Advanced),
                        "{alias_code:02x?}"
                    );
                    assert_eq!(
                        alias_state.sse.as_ref().unwrap().xmm[destination],
                        expected(element, src1_low, src2_low, mode),
                        "{alias_code:02x?} alias"
                    );
                }

                let memory_code = [0xc4, 0xe1, p1, opcode, 0x00];
                let mut memory_state = state_with(CR4_OSXSAVE);
                memory_state.gpr[0] = DATA + 1;
                memory_state.sse.as_mut().unwrap().xmm[1] = src1_low;
                memory_state.sse.as_mut().unwrap().ymm_hi[1] = src1_high;
                let mut memory = FpReadTraceMemory::new(&memory_code, None);
                let outcome =
                    execute::step(&mut memory_state, &mut memory, AccessContext::default())
                        .unwrap();
                assert!(
                    matches!(outcome, StepOutcome::Advanced),
                    "{memory_code:02x?}"
                );
                assert_eq!(
                    memory.reads,
                    if wide {
                        vec![(DATA + 1, 16), (DATA + 17, 16)]
                    } else {
                        vec![(DATA + 1, 16)]
                    },
                    "{memory_code:02x?} exact unaligned read"
                );
                assert_eq!(
                    memory_state.sse.as_ref().unwrap().xmm[0],
                    expected(element, src1_low, [0; 16], mode),
                    "{memory_code:02x?} memory low"
                );
                assert_eq!(
                    memory_state.sse.as_ref().unwrap().ymm_hi[0],
                    if wide {
                        expected(element, src1_high, [0; 16], mode)
                    } else {
                        [0; 16]
                    },
                    "{memory_code:02x?} memory high/upper zero"
                );

                let fault_address = PAGE_BOUNDARY - if wide { 16 } else { 8 };
                let mut fault_state = state_with(CR4_OSXSAVE);
                fault_state.gpr[0] = fault_address;
                fault_state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
                fault_state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
                fault_state.sse.as_mut().unwrap().xmm[1] = src1_low;
                fault_state.sse.as_mut().unwrap().ymm_hi[1] = src1_high;
                let before = fault_state.clone();
                let mut fault_memory = FpReadTraceMemory::new(&memory_code, Some(PAGE_BOUNDARY));
                let outcome = execute::step(
                    &mut fault_state,
                    &mut fault_memory,
                    AccessContext::default(),
                )
                .unwrap();
                assert!(
                    matches!(outcome, StepOutcome::Fault(ref fault)
                        if fault.vector == 14 && fault.linear_address == Some(PAGE_BOUNDARY)),
                    "{memory_code:02x?}: {outcome:?}"
                );
                assert_eq!(
                    fault_memory.reads,
                    if wide {
                        vec![(fault_address, 16), (PAGE_BOUNDARY, 16)]
                    } else {
                        vec![(fault_address, 16)]
                    },
                    "{memory_code:02x?} fault read trace"
                );
                assert_eq!(fault_state, before, "{memory_code:02x?} #PF no commit");
            }
        }
    }
}

#[test]
fn a7_2d_vex_unsigned_averages_decode_execute_and_fault_atomically() {
    const PAGE_BOUNDARY: u64 = 0x30000;
    use od_isa::sse2_int::Sse2IntKind as K;
    let forms = [(0xe0, K::Pavgb, 1usize), (0xe3, K::Pavgw, 2usize)];
    let input = |element: usize, lane: usize, first: bool| {
        let byte_a = [
            0u64, 1, 1, 0, 255, 255, 10, 200, 17, 32, 255, 128, 0, 254, 1, 100,
        ];
        let byte_b = [
            0u64, 0, 1, 1, 255, 254, 11, 201, 18, 33, 0, 127, 1, 255, 0, 100,
        ];
        let word_a = [0u64, 1, 1, 0, 65535, 65535, 0x1234, 0x8000];
        let word_b = [0u64, 0, 1, 1, 65535, 65534, 0x4321, 0x7fff];
        let mut bytes = [0u8; 16];
        for i in 0..16 / element {
            let index = (i + lane * 3) % (16 / element);
            let value = if element == 1 {
                if first { byte_a[index] } else { byte_b[index] }
            } else if first {
                word_a[index]
            } else {
                word_b[index]
            };
            let start = i * element;
            bytes[start..start + element].copy_from_slice(&value.to_le_bytes()[..element]);
        }
        bytes
    };
    let average = |element: usize, first: [u8; 16], second: [u8; 16]| {
        let mut result = [0u8; 16];
        for i in 0..16 / element {
            let start = i * element;
            let mut a_bytes = [0u8; 8];
            let mut b_bytes = [0u8; 8];
            a_bytes[..element].copy_from_slice(&first[start..start + element]);
            b_bytes[..element].copy_from_slice(&second[start..start + element]);
            let a = u64::from_le_bytes(a_bytes);
            let b = u64::from_le_bytes(b_bytes);
            let value = (a + b + 1) >> 1;
            result[start..start + element].copy_from_slice(&value.to_le_bytes()[..element]);
        }
        result
    };

    for (opcode, kind, element) in forms {
        for bits in [128u32, 256] {
            let wide = bits == 256;
            for w in [false, true] {
                let p1 = (if wide { 0x04 } else { 0 }) | 0x71 | (u8::from(w) << 7);
                let code = [0xc4, 0xe1, p1, opcode, 0xc2];
                let decoded =
                    long_decode::decode(&mut Ram::new(CODE, &code), CODE, AccessContext::default())
                        .unwrap_or_else(|error| panic!("{code:02x?}: {error:?}"));
                assert!(
                    matches!(decoded.operation,
                        Operation::VexSse2Int {
                            kind: actual_kind,
                            bits: actual_bits,
                            destination: 0,
                            src1: 1,
                            source: Sse3Source::Register(2),
                            immediate: 0,
                        } if actual_kind == kind && actual_bits == bits),
                    "{code:02x?}: {:?}",
                    decoded.operation
                );

                let src1_low = input(element, 0, true);
                let src2_low = input(element, 0, false);
                let src1_high = input(element, 1, true);
                let src2_high = input(element, 1, false);
                let mut state = state_with(CR4_OSXSAVE);
                state.rflags = 0x8d7;
                state.sse.as_mut().unwrap().xmm[1] = src1_low;
                state.sse.as_mut().unwrap().xmm[2] = src2_low;
                state.sse.as_mut().unwrap().ymm_hi[1] = src1_high;
                state.sse.as_mut().unwrap().ymm_hi[2] = src2_high;
                state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
                let flags = state.rflags;
                let mxcsr = state.sse.as_ref().unwrap().mxcsr;
                let outcome = execute::step(
                    &mut state,
                    &mut Ram::new(CODE, &code),
                    AccessContext::default(),
                )
                .unwrap();
                assert!(
                    matches!(outcome, StepOutcome::Advanced),
                    "{code:02x?}: {outcome:?}"
                );
                assert_eq!(
                    state.sse.as_ref().unwrap().xmm[0],
                    average(element, src1_low, src2_low),
                    "{code:02x?} low average"
                );
                assert_eq!(
                    state.sse.as_ref().unwrap().ymm_hi[0],
                    if wide {
                        average(element, src1_high, src2_high)
                    } else {
                        [0; 16]
                    },
                    "{code:02x?} high average/upper zero"
                );
                assert_eq!(state.rflags, flags, "{code:02x?} flags unchanged");
                assert_eq!(
                    state.sse.as_ref().unwrap().mxcsr,
                    mxcsr,
                    "{code:02x?} MXCSR unchanged"
                );

                for destination in [1usize, 2] {
                    let alias_code = [
                        0xc4,
                        0xe1,
                        p1,
                        opcode,
                        if destination == 1 { 0xca } else { 0xd2 },
                    ];
                    let mut alias_state = state_with(CR4_OSXSAVE);
                    alias_state.sse.as_mut().unwrap().xmm[1] = src1_low;
                    alias_state.sse.as_mut().unwrap().xmm[2] = src2_low;
                    alias_state.sse.as_mut().unwrap().ymm_hi[1] = src1_high;
                    alias_state.sse.as_mut().unwrap().ymm_hi[2] = src2_high;
                    let outcome = execute::step(
                        &mut alias_state,
                        &mut Ram::new(CODE, &alias_code),
                        AccessContext::default(),
                    )
                    .unwrap();
                    assert!(
                        matches!(outcome, StepOutcome::Advanced),
                        "{alias_code:02x?}: {outcome:?}"
                    );
                    assert_eq!(
                        alias_state.sse.as_ref().unwrap().xmm[destination],
                        average(element, src1_low, src2_low),
                        "{alias_code:02x?} alias result"
                    );
                }

                let memory_code = [0xc4, 0xe1, p1, opcode, 0x00];
                let mut memory_state = state_with(CR4_OSXSAVE);
                memory_state.gpr[Register::Rax as usize] = DATA + 3;
                memory_state.sse.as_mut().unwrap().xmm[1] = src1_low;
                memory_state.sse.as_mut().unwrap().ymm_hi[1] = src1_high;
                let mut traced = FpReadTraceMemory::new(&memory_code, None);
                let outcome =
                    execute::step(&mut memory_state, &mut traced, AccessContext::default())
                        .unwrap();
                assert!(
                    matches!(outcome, StepOutcome::Advanced),
                    "{memory_code:02x?}: {outcome:?}"
                );
                assert_eq!(
                    traced.reads,
                    if wide {
                        vec![(DATA + 3, 16), (DATA + 19, 16)]
                    } else {
                        vec![(DATA + 3, 16)]
                    },
                    "{memory_code:02x?} exact unaligned read"
                );
                assert_eq!(
                    memory_state.sse.as_ref().unwrap().xmm[0],
                    average(element, src1_low, [0; 16]),
                    "{memory_code:02x?} memory low"
                );
                assert_eq!(
                    memory_state.sse.as_ref().unwrap().ymm_hi[0],
                    if wide {
                        average(element, src1_high, [0; 16])
                    } else {
                        [0; 16]
                    },
                    "{memory_code:02x?} memory high/upper zero"
                );

                let fault_address = PAGE_BOUNDARY - if wide { 16 } else { 8 };
                let mut fault_state = state_with(CR4_OSXSAVE);
                fault_state.gpr[Register::Rax as usize] = fault_address;
                fault_state.sse.as_mut().unwrap().xmm[0] = [0x5a; 16];
                fault_state.sse.as_mut().unwrap().ymm_hi[0] = [0xa5; 16];
                fault_state.sse.as_mut().unwrap().xmm[1] = src1_low;
                fault_state.sse.as_mut().unwrap().ymm_hi[1] = src1_high;
                let before = fault_state.clone();
                let mut fault_memory = FpReadTraceMemory::new(&memory_code, Some(PAGE_BOUNDARY));
                let outcome = execute::step(
                    &mut fault_state,
                    &mut fault_memory,
                    AccessContext::default(),
                )
                .unwrap();
                assert!(
                    matches!(outcome, StepOutcome::Fault(ref fault)
                        if fault.vector == 14 && fault.linear_address == Some(PAGE_BOUNDARY)),
                    "{memory_code:02x?}: {outcome:?}"
                );
                assert_eq!(
                    fault_memory.reads,
                    if wide {
                        vec![(fault_address, 16), (PAGE_BOUNDARY, 16)]
                    } else {
                        vec![(fault_address, 16)]
                    },
                    "{memory_code:02x?} fault read trace"
                );
                assert_eq!(fault_state, before, "{memory_code:02x?} #PF no commit");
            }
        }
    }
}
