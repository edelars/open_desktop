use od_isa::execute::{self, StepOutcome};
use od_isa::memory::ArchitecturalFault;
use od_isa::state::SseState;
use od_isa::{AccessContext, GuestMemory, LongModeState, MemoryError, long_decode};

const CODE: u64 = 0x10000;
const WRAP: u64 = 0x1_0000_0000;

struct TraceMemory {
    code: Vec<u8>,
    reads: Vec<(u64, usize)>,
    writes: Vec<(u64, usize)>,
    fault_at: Option<u64>,
}

impl TraceMemory {
    fn new(code: &[u8], fault_at: Option<u64>) -> Self {
        Self {
            code: code.to_vec(),
            reads: Vec::new(),
            writes: Vec::new(),
            fault_at,
        }
    }

    fn check(&self, address: u64, length: usize) -> Result<(), MemoryError> {
        if let Some(fault_at) = self
            .fault_at
            .filter(|fault| address <= *fault && *fault < address + length as u64)
        {
            return Err(MemoryError::Architectural(ArchitecturalFault {
                vector: 14,
                error_code: Some(0),
                linear_address: Some(fault_at),
            }));
        }
        Ok(())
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
        self.check(address, out.len())?;
        out.fill(0x5a);
        Ok(())
    }

    fn write(&mut self, address: u64, _: AccessContext, bytes: &[u8]) -> Result<(), MemoryError> {
        self.writes.push((address, bytes.len()));
        self.check(address, bytes.len())
    }

    fn mfence(&mut self, _: AccessContext) -> Result<(), MemoryError> {
        Ok(())
    }
}

fn initial_state() -> LongModeState {
    let mut state = LongModeState {
        rip: CODE,
        xcr0: Some(0b110),
        ..LongModeState::default()
    };
    state.gpr[2] = 0x1234_5678_ffff_fff0;
    state.sse = Some(SseState {
        xmm: [[0x11; 16]; 16],
        ymm_hi: [[0x22; 16]; 16],
        mxcsr: 0x1f80,
    });
    state
}

#[test]
fn gpr_conversions_and_element_transfers_accept_addr32_at_exact_widths() {
    let cases: [(&[u8], usize, bool); 11] = [
        (&[0x67, 0xc4, 0xe1, 0xf2, 0x2a, 0x02], 8, false), // VCVTSI2SS m64
        (&[0x67, 0xc4, 0xe1, 0x7a, 0x2c, 0x02], 4, false), // VCVTTSS2SI m32
        (&[0x67, 0xc4, 0xe3, 0x79, 0x61, 0x02, 0x00], 16, false), // VPCMPESTRI m128
        (&[0x67, 0xc4, 0xe2, 0x79, 0x41, 0x02], 16, false), // VPHMINPOSUW m128
        (&[0x67, 0xc4, 0xe2, 0x79, 0x20, 0x02], 8, false), // VPMOVSXBW m64
        (&[0x67, 0xc4, 0xe3, 0x71, 0x20, 0x02, 0x03], 1, false), // VPINSRB m8
        (&[0x67, 0xc4, 0xe3, 0xf1, 0x22, 0x02, 0x01], 8, false), // VPINSRQ m64
        (&[0x67, 0xc4, 0xe3, 0x79, 0x14, 0x02, 0x03], 1, true), // VPEXTRB m8
        (&[0x67, 0xc4, 0xe3, 0x71, 0x21, 0x02, 0x03], 4, false), // VINSERTPS m32
        (&[0x67, 0xc4, 0xe3, 0x79, 0x16, 0x02, 0x03], 4, true), // VPEXTRD m32
        (&[0x67, 0xc4, 0xe3, 0x79, 0x17, 0x02, 0x03], 4, true), // VEXTRACTPS m32
    ];
    for (code, width, stores) in cases {
        let mut state = initial_state();
        let mut gated = state.clone();
        gated.xcr0 = Some(0);
        let gated_before = gated.clone();
        let mut gated_memory = TraceMemory::new(code, None);
        let gated_outcome =
            execute::step(&mut gated, &mut gated_memory, AccessContext::default()).unwrap();
        assert!(
            matches!(gated_outcome, StepOutcome::Fault(ref fault) if fault.vector == 6),
            "{code:02x?}: {gated_outcome:?}"
        );
        assert!(gated_memory.reads.is_empty() && gated_memory.writes.is_empty());
        assert_eq!(
            gated, gated_before,
            "XCR0 #UD must precede all state changes"
        );

        let mut memory = TraceMemory::new(code, None);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Advanced),
            "{code:02x?}: {outcome:?}"
        );
        assert_eq!(
            memory.reads,
            if stores {
                vec![]
            } else {
                vec![(0xffff_fff0, width)]
            },
            "{code:02x?}"
        );
        assert_eq!(
            memory.writes,
            if stores {
                vec![(0xffff_fff0, width)]
            } else {
                vec![]
            },
            "{code:02x?}"
        );
    }
}

#[test]
fn cross_lane_addr32_reads_full_width_once_and_never_wraps_the_upper_half() {
    let cases: [(&[u8], usize); 5] = [
        (&[0x67, 0xc4, 0xe2, 0x7d, 0x0e, 0x02], 32), // VTESTPS ymm,m256
        (&[0x67, 0xc4, 0xe2, 0x7d, 0x0f, 0x02], 32), // VTESTPD ymm,m256
        (&[0x67, 0xc4, 0xe2, 0x7d, 0x17, 0x02], 32), // VPTEST ymm,m256
        (&[0x67, 0xc4, 0xe3, 0x75, 0x46, 0x02, 0x00], 32), // VPERM2I128 ymm,m256
        (&[0x67, 0xc4, 0xe3, 0x75, 0x38, 0x02, 0x01], 16), // VINSERTI128 ymm,m128
    ];
    for (code, width) in cases {
        let mut state = initial_state();
        let mut gated = state.clone();
        gated.xcr0 = Some(0b010);
        let gated_before = gated.clone();
        let mut gated_memory = TraceMemory::new(code, None);
        let gated_outcome =
            execute::step(&mut gated, &mut gated_memory, AccessContext::default()).unwrap();
        assert!(
            matches!(gated_outcome, StepOutcome::Fault(ref fault) if fault.vector == 6),
            "{code:02x?}: {gated_outcome:?}"
        );
        assert!(gated_memory.reads.is_empty());
        assert_eq!(
            gated, gated_before,
            "XCR0 #UD must precede the memory source"
        );

        let before = state.clone();
        let mut memory = TraceMemory::new(code, Some(WRAP));
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        if width == 32 {
            assert!(
                matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 14 && fault.linear_address == Some(WRAP)),
                "{code:02x?}: {outcome:?}"
            );
            assert_eq!(
                memory.reads,
                vec![(0xffff_fff0, 16), (WRAP, 16)],
                "{code:02x?}"
            );
            assert_eq!(
                state, before,
                "a second-half fault cannot commit a vector or flags"
            );
        } else {
            assert!(
                matches!(outcome, StepOutcome::Advanced),
                "{code:02x?}: {outcome:?}"
            );
            assert_eq!(memory.reads, vec![(0xffff_fff0, 16)], "{code:02x?}");
        }
    }
}

#[test]
fn extracti128_addr32_writes_m128_without_reading_destination() {
    let code = [0x67, 0xc4, 0xe3, 0x7d, 0x39, 0x02, 0x01];
    let mut state = initial_state();
    let mut memory = TraceMemory::new(&code, None);
    let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Advanced), "{outcome:?}");
    assert!(memory.reads.is_empty());
    assert_eq!(memory.writes, vec![(0xffff_fff0, 16)]);
}

#[test]
fn address_override_is_ignored_for_valid_register_forms_and_invalid_shift_memory_stays_ud() {
    // Register-only VEX forms have no effective address; 67 remains ignored.
    for register in [
        &[0x67, 0xc5, 0xf4, 0x57, 0xc2][..], // VXORPS xmm0,xmm1,xmm2
        &[0x67, 0xc5, 0xf8, 0x28, 0xc1][..], // VMOVAPS xmm0,xmm1
        &[0x67, 0xc5, 0xfa, 0x10, 0xc1][..], // VMOVSS xmm0,xmm0,xmm1
        &[0x67, 0xc5, 0xf0, 0x12, 0xc1][..], // VMOVLPS xmm0,xmm1,xmm1
        &[0x67, 0xc5, 0xf8, 0x77][..],       // VZEROUPPER
        &[0x67, 0xc5, 0xed, 0x71, 0xf2, 0x03][..], // VPSLLW ymm2,ymm2,3
    ] {
        let mut state = initial_state();
        let mut memory = TraceMemory::new(register, None);
        let outcome = execute::step(&mut state, &mut memory, AccessContext::default()).unwrap();
        assert!(
            matches!(outcome, StepOutcome::Advanced),
            "{register:02x?}: {outcome:?}"
        );
        assert!(memory.reads.is_empty(), "{register:02x?}");
    }

    // VEX.256.66.0F 71 /6 is register-only; ModRM memory form is #UD.
    let shift_memory = [0x67, 0xc5, 0xed, 0x71, 0x32, 0x03];
    let mut shift_state = initial_state();
    let before = shift_state.clone();
    let mut memory = TraceMemory::new(&shift_memory, None);
    let outcome = execute::step(&mut shift_state, &mut memory, AccessContext::default()).unwrap();
    assert!(matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 6));
    assert!(memory.reads.is_empty());
    assert_eq!(shift_state, before);

    // Direct decoder check keeps unsupported (non-VEX) and reserved prefix forms closed.
    let unsupported = [0x67, 0xc4, 0xe1, 0xf6, 0x2a, 0x02]; // scalar conversion L=1
    assert!(
        long_decode::decode(
            &mut TraceMemory::new(&unsupported, None),
            CODE,
            AccessContext::default()
        )
        .is_err()
    );
}
