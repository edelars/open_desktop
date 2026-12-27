//! Independent Table 14-1 ordinary and aligned AVX packed move matrix.

use od_isa::execute::{self, StepOutcome};
use od_isa::long_decode::{self, DecodeError, Operation};
use od_isa::memory::ArchitecturalFault;
use od_isa::state::SseState;
use od_isa::{AccessContext, GuestMemory, LongModeState, MemoryError, Register};

const CODE: u64 = 0x10000;
const DATA: u64 = 0x20000;

struct Ram {
    code: Vec<u8>,
    data: [u8; 96],
    reads: Vec<(u64, usize)>,
    writes: Vec<(u64, usize)>,
    fail_read_at: Option<u64>,
    fail_write: bool,
}

impl Ram {
    fn new(code: &[u8]) -> Self {
        Self {
            code: code.to_vec(),
            data: [0; 96],
            reads: Vec::new(),
            writes: Vec::new(),
            fail_read_at: None,
            fail_write: false,
        }
    }
}

impl GuestMemory for Ram {
    fn fetch(&mut self, address: u64, _: AccessContext) -> Result<u8, MemoryError> {
        let i = address
            .checked_sub(CODE)
            .ok_or_else(|| MemoryError::Backend("fetch below code".into()))?
            as usize;
        self.code
            .get(i)
            .copied()
            .ok_or_else(|| MemoryError::Backend("fetch past code".into()))
    }

    fn read(&mut self, address: u64, _: AccessContext, out: &mut [u8]) -> Result<(), MemoryError> {
        self.reads.push((address, out.len()));
        if self.fail_read_at == Some(address) {
            return Err(page_fault(address));
        }
        let i = address
            .checked_sub(DATA)
            .ok_or_else(|| MemoryError::Backend("read below data".into()))?
            as usize;
        out.copy_from_slice(
            self.data
                .get(i..i + out.len())
                .ok_or_else(|| MemoryError::Backend("read past data".into()))?,
        );
        Ok(())
    }

    fn write(&mut self, address: u64, _: AccessContext, input: &[u8]) -> Result<(), MemoryError> {
        self.writes.push((address, input.len()));
        if self.fail_write {
            return Err(page_fault(address));
        }
        let i = address
            .checked_sub(DATA)
            .ok_or_else(|| MemoryError::Backend("write below data".into()))?
            as usize;
        self.data
            .get_mut(i..i + input.len())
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
    let mut s = LongModeState::default();
    s.rip = CODE;
    s.gpr[Register::Rbx as usize] = DATA;
    s.sse = Some(SseState {
        xmm: [[0; 16]; 16],
        ymm_hi: [[0; 16]; 16],
        mxcsr: 0x1f80,
    });
    s
}

fn encode(op: u8, pp: u8, l: bool, w: bool, p1: u8, modrm: u8) -> Vec<u8> {
    vec![
        0xc4,
        p1,
        (u8::from(w) << 7) | 0x78 | (u8::from(l) << 2) | pp,
        op,
        modrm,
    ]
}

fn step(s: &mut LongModeState, m: &mut impl GuestMemory) -> StepOutcome {
    execute::step(s, m, AccessContext::default()).unwrap()
}

fn set_vec(s: &mut LongModeState, reg: usize, lo: [u8; 16], hi: [u8; 16]) {
    let v = s.sse.as_mut().unwrap();
    v.xmm[reg] = lo;
    v.ymm_hi[reg] = hi;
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
fn packed_move_register_forms_cover_direction_width_wig_extensions_and_upper_zeroing() {
    // (opcode, pp, store, aligned): VMOVUPS/UPD/APS/APD/DQU/DQA.
    let forms = [
        (0x10, 0, false, false),
        (0x10, 1, false, false),
        (0x28, 0, false, true),
        (0x28, 1, false, true),
        (0x6f, 2, false, false),
        (0x6f, 1, false, true),
        (0x11, 0, true, false),
        (0x11, 1, true, false),
        (0x29, 0, true, true),
        (0x29, 1, true, true),
        (0x7f, 2, true, false),
        (0x7f, 1, true, true),
    ];
    for (op, pp, store, _) in forms {
        for l in [false, true] {
            for w in [false, true] {
                // R=1 and B=1 select XMM/YMM 8. vvvv is reserved (encoded 1111).
                let code = encode(op, pp, l, w, 0x41, 0xc1);
                let mut s = state();
                let source_lo = [0x37; 16];
                let source_hi = [0x91; 16];
                let destination: usize = if store { 9 } else { 8 };
                let source: usize = if store { 8 } else { 9 };
                set_vec(&mut s, source, source_lo, source_hi);
                let mut m = Ram::new(&code);
                let decoded =
                    long_decode::decode(&mut Ram::new(&code), CODE, AccessContext::default())
                        .unwrap();
                assert!(
                    matches!(decoded.operation, Operation::VexMoveReg { bits: 128, destination: d, source: r } if !l && usize::from(d) == destination && usize::from(r) == source)
                        || matches!(decoded.operation, Operation::VexMoveReg { bits: 256, destination: d, source: r } if l && usize::from(d) == destination && usize::from(r) == source),
                    "{code:02x?}"
                );
                assert!(matches!(step(&mut s, &mut m), StepOutcome::Advanced));
                assert_eq!(s.sse.as_ref().unwrap().xmm[destination], source_lo);
                assert_eq!(
                    s.sse.as_ref().unwrap().ymm_hi[destination],
                    if l { source_hi } else { [0; 16] }
                );
                assert_eq!(s.rip, CODE + 5);
                assert!(m.reads.is_empty() && m.writes.is_empty());
            }
        }
    }
}

#[test]
fn packed_move_memory_load_store_width_alignment_and_atomic_faults() {
    for (op, pp, aligned) in [
        (0x10, 0, false),
        (0x10, 1, false),
        (0x28, 0, true),
        (0x28, 1, true),
        (0x6f, 2, false),
        (0x6f, 1, true),
        (0x11, 0, false),
        (0x11, 1, false),
        (0x29, 0, true),
        (0x29, 1, true),
        (0x7f, 2, false),
        (0x7f, 1, true),
    ] {
        for l in [false, true] {
            for w in [false, true] {
                let width = if l { 32 } else { 16 };
                // Use an aligned base for the aligned forms, and check both exact operand width and lane behavior.
                let mut s = state();
                let address = if aligned { DATA } else { DATA + 1 };
                s.gpr[Register::Rbx as usize] = address;
                let code = encode(op, pp, l, w, 0xe1, 0x03);
                let mut m = Ram::new(&code);
                m.data.fill(0xa5);
                for i in 0..width {
                    m.data[(address - DATA) as usize + i] = (i as u8).wrapping_add(0x40);
                }
                if op == 0x11 || op == 0x29 || op == 0x7f {
                    let lo = [0x11; 16];
                    let hi = [0x22; 16];
                    set_vec(&mut s, 0, lo, hi);
                    assert!(
                        matches!(step(&mut s, &mut m), StepOutcome::Advanced),
                        "{code:02x?}"
                    );
                    assert_eq!(m.writes, [(address, width)]);
                    assert_eq!(
                        &m.data[(address - DATA) as usize..(address - DATA) as usize + 16],
                        &lo
                    );
                    if l {
                        assert_eq!(
                            &m.data[(address - DATA) as usize + 16..(address - DATA) as usize + 32],
                            &hi
                        );
                    }
                } else {
                    s.sse.as_mut().unwrap().xmm[0] = [0xcc; 16];
                    s.sse.as_mut().unwrap().ymm_hi[0] = [0xdd; 16];
                    assert!(
                        matches!(step(&mut s, &mut m), StepOutcome::Advanced),
                        "{code:02x?}"
                    );
                    assert_eq!(
                        m.reads,
                        if l {
                            vec![(address, 16), (address + 16, 16)]
                        } else {
                            vec![(address, 16)]
                        }
                    );
                    assert_eq!(
                        &s.sse.as_ref().unwrap().xmm[0][..],
                        &m.data[(address - DATA) as usize..(address - DATA) as usize + 16]
                    );
                    assert_eq!(
                        s.sse.as_ref().unwrap().ymm_hi[0],
                        if l {
                            m.data[(address - DATA) as usize + 16..(address - DATA) as usize + 32]
                                .try_into()
                                .unwrap()
                        } else {
                            [0; 16]
                        }
                    );
                }
                assert_eq!(s.rip, CODE + 5);
            }
        }
    }

    // Aligned moves fault before touching memory or architectural state.
    for (op, pp, store) in [
        (0x28, 0, false),
        (0x29, 1, true),
        (0x6f, 1, false),
        (0x7f, 1, true),
    ] {
        for l in [false, true] {
            let code = encode(op, pp, l, false, 0xe1, 0x03);
            let mut s = state();
            s.gpr[Register::Rbx as usize] = DATA + 1;
            let before = s.clone();
            let mut m = Ram::new(&code);
            let old = m.data;
            assert!(matches!(step(&mut s, &mut m), StepOutcome::Fault(f) if f.vector == 13));
            assert_eq!(s, before);
            assert_eq!(m.data, old);
            assert!(
                m.reads.is_empty() && m.writes.is_empty(),
                "store={store} L={l}"
            );
        }
    }

    // A second-lane load fault and a full-width store fault leave CPU/RAM uncommitted.
    for op in [0x10, 0x28, 0x6f] {
        let pp = if op == 0x6f { 1 } else { 0 };
        let code = encode(op, pp, true, false, 0xe1, 0x03);
        let mut s = state();
        s.sse.as_mut().unwrap().xmm[0] = [0xcc; 16];
        s.sse.as_mut().unwrap().ymm_hi[0] = [0xdd; 16];
        let before = s.clone();
        let mut m = Ram::new(&code);
        m.fail_read_at = Some(DATA + 16);
        assert!(matches!(step(&mut s, &mut m), StepOutcome::Fault(f) if f.vector == 14));
        assert_eq!(s, before);
        assert_eq!(m.reads, [(DATA, 16), (DATA + 16, 16)]);
    }
    for (op, pp) in [(0x11, 0), (0x29, 0), (0x7f, 1)] {
        let code = encode(op, pp, true, false, 0xe1, 0x03);
        let mut s = state();
        let before = s.clone();
        let mut m = Ram::new(&code);
        m.data.fill(0xa5);
        let old = m.data;
        m.fail_write = true;
        assert!(matches!(step(&mut s, &mut m), StepOutcome::Fault(f) if f.vector == 14));
        assert_eq!(s, before);
        assert_eq!(m.data, old);
        assert_eq!(m.writes, [(DATA, 32)]);
    }
}

#[test]
fn packed_move_addr32_wrap_width_alignment_gate_and_second_lane_fault() {
    let load = [0x67, 0xc5, 0xfc, 0x10, 0x02]; // vmovups ymm0, [edx]
    let mut initial = state();
    initial.gpr[Register::Rdx as usize] = 0x1234_5678_ffff_fff0;
    initial.sse.as_mut().unwrap().xmm[0] = [0xcc; 16];
    initial.sse.as_mut().unwrap().ymm_hi[0] = [0xdd; 16];
    let before = initial.clone();
    let mut memory = Addr32Ram {
        code: load.to_vec(),
        reads: Vec::new(),
        writes: Vec::new(),
        fail_read_at: Some(0x1_0000_0000),
    };
    let outcome = step(&mut initial, &mut memory);
    assert!(
        matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 14 && fault.linear_address == Some(0x1_0000_0000)),
        "{outcome:?}"
    );
    assert_eq!(memory.reads, [(0xffff_fff0, 16), (0x1_0000_0000, 16)]);
    assert_eq!(
        initial, before,
        "second-lane #PF cannot commit the YMM destination"
    );

    let mut second_page = state();
    second_page.gpr[Register::Rdx as usize] = 0x2ff0;
    second_page.sse.as_mut().unwrap().xmm[0] = [0xcc; 16];
    second_page.sse.as_mut().unwrap().ymm_hi[0] = [0xdd; 16];
    let before = second_page.clone();
    let mut memory = Addr32Ram {
        code: load.to_vec(),
        reads: Vec::new(),
        writes: Vec::new(),
        fail_read_at: Some(0x3000),
    };
    let outcome = step(&mut second_page, &mut memory);
    assert!(
        matches!(outcome, StepOutcome::Fault(ref fault) if fault.vector == 14 && fault.linear_address == Some(0x3000)),
        "{outcome:?}"
    );
    assert_eq!(memory.reads, [(0x2ff0, 16), (0x3000, 16)]);
    assert_eq!(
        second_page, before,
        "second-page #PF cannot commit the YMM destination"
    );

    let mut gated = before.clone();
    gated.xcr0 = Some(0b010);
    let mut memory = Addr32Ram {
        code: load.to_vec(),
        reads: Vec::new(),
        writes: Vec::new(),
        fail_read_at: None,
    };
    assert!(matches!(step(&mut gated, &mut memory), StepOutcome::Fault(ref f) if f.vector == 6));
    assert!(memory.reads.is_empty(), "XCR0 #UD precedes data access");

    let aligned = [0x67, 0xc5, 0xfc, 0x28, 0x02]; // vmovaps ymm0, [edx]
    let mut misaligned = state();
    misaligned.gpr[Register::Rdx as usize] = 0xffff_ffff_0000_0010; // addr32 -> 16, not 32 aligned
    let mut memory = Addr32Ram {
        code: aligned.to_vec(),
        reads: Vec::new(),
        writes: Vec::new(),
        fail_read_at: None,
    };
    assert!(
        matches!(step(&mut misaligned, &mut memory), StepOutcome::Fault(ref f) if f.vector == 13)
    );
    assert!(memory.reads.is_empty(), "aligned move #GP precedes access");

    let store = [0x67, 0xc5, 0xfc, 0x11, 0x02]; // vmovups [edx], ymm0
    let mut store_state = state();
    store_state.gpr[Register::Rdx as usize] = 0xfeed_face_0000_0100;
    let mut memory = Addr32Ram {
        code: store.to_vec(),
        reads: Vec::new(),
        writes: Vec::new(),
        fail_read_at: None,
    };
    assert!(matches!(
        step(&mut store_state, &mut memory),
        StepOutcome::Advanced
    ));
    assert_eq!(memory.writes, [(0x100, 32)]);
}

#[test]
fn packed_moves_reject_reserved_vvvv_and_wrong_pp_as_ud_without_scalar_regression() {
    for (op, pp) in [
        (0x10, 0),
        (0x10, 1),
        (0x11, 0),
        (0x11, 1),
        (0x28, 0),
        (0x28, 1),
        (0x29, 0),
        (0x29, 1),
        (0x6f, 1),
        (0x6f, 2),
        (0x7f, 1),
        (0x7f, 2),
    ] {
        let mut bad_v = encode(op, pp, false, false, 0xe1, 0x03);
        bad_v[2] ^= 0x08;
        let decoded = long_decode::decode(&mut Ram::new(&bad_v), CODE, AccessContext::default());
        assert!(
            matches!(decoded, Err(DecodeError::Invalid { .. })),
            "reserved vvvv: {bad_v:02x?} {decoded:?}"
        );
        if matches!(op, 0x28 | 0x29 | 0x6f | 0x7f) {
            let wrong_pp = if matches!(op, 0x28 | 0x29) { 2 } else { 0 };
            bad_v = encode(op, wrong_pp, false, false, 0xe1, 0x03);
            let decoded =
                long_decode::decode(&mut Ram::new(&bad_v), CODE, AccessContext::default());
            assert!(
                matches!(decoded, Err(DecodeError::Invalid { .. })),
                "wrong pp: {bad_v:02x?} {decoded:?}"
            );
        }
    }

    // Scalar 10/11 F2/F3 encodings retain their merge/store routes.
    for (op, pp) in [(0x10, 2), (0x10, 3), (0x11, 2), (0x11, 3)] {
        let code = encode(op, pp, false, false, 0xe1, 0x03);
        let decoded = long_decode::decode(&mut Ram::new(&code), CODE, AccessContext::default());
        assert!(
            decoded.is_ok(),
            "scalar encoding changed: {code:02x?} {decoded:?}"
        );
    }
}

#[test]
fn packed_moves_obey_xcr0_before_memory_access() {
    for (op, pp) in [
        (0x10, 0),
        (0x28, 0),
        (0x6f, 1),
        (0x11, 1),
        (0x29, 0),
        (0x7f, 2),
    ] {
        for l in [false, true] {
            let code = encode(op, pp, l, false, 0xe1, 0x03);
            let mut s = state();
            s.xcr0 = Some(0b001);
            let before = s.clone();
            let mut m = Ram::new(&code);
            assert!(matches!(step(&mut s, &mut m), StepOutcome::Fault(f) if f.vector == 6));
            assert_eq!(s, before);
            assert!(m.reads.is_empty() && m.writes.is_empty(), "{code:02x?}");
        }
    }
}

#[test]
fn addr32_vmovups_upd_xmm_stores_write_exactly_sixteen_bytes_and_obey_xcr0() {
    let forms = [
        [0x67, 0xc5, 0xf8, 0x11, 0x11], // VMOVUPS [ecx], xmm2
        [0x67, 0xc5, 0xf9, 0x11, 0x11], // VMOVUPD [ecx], xmm2
    ];
    for code in forms {
        let target = DATA + 32;
        let value = [0x3c; 16];

        let mut s = state();
        s.xcr0 = Some(0b110);
        s.gpr[Register::Rcx as usize] = 0xdead_beef_0000_0000 | target;
        set_vec(&mut s, 2, value, [0x7e; 16]);
        let mut m = Ram::new(&code);
        m.data.fill(0xa5);
        assert!(
            matches!(step(&mut s, &mut m), StepOutcome::Advanced),
            "{code:02x?}"
        );
        assert_eq!(m.writes, [(target, 16)], "{code:02x?}");
        assert!(m.reads.is_empty(), "{code:02x?}");
        assert!(m.data[..32].iter().all(|byte| *byte == 0xa5));
        assert_eq!(&m.data[32..48], &value);
        assert!(m.data[48..].iter().all(|byte| *byte == 0xa5));

        let mut gated = state();
        gated.xcr0 = Some(0b010);
        gated.gpr[Register::Rcx as usize] = 0xdead_beef_0000_0000 | target;
        set_vec(&mut gated, 2, value, [0x7e; 16]);
        let before = gated.clone();
        let mut gated_memory = Ram::new(&code);
        gated_memory.data.fill(0xa5);
        let initial_data = gated_memory.data;
        assert!(
            matches!(step(&mut gated, &mut gated_memory), StepOutcome::Fault(ref f) if f.vector == 6),
            "{code:02x?}"
        );
        assert_eq!(gated, before, "{code:02x?}");
        assert!(gated_memory.reads.is_empty() && gated_memory.writes.is_empty());
        assert_eq!(gated_memory.data, initial_data);
    }
}
