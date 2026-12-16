use super::*;

// CMP seeds flags; MOVAPS makes the destination dirty before the long row.
fn program(fault: bool) -> Vec<u8> {
    let mut code = vec![0x48, 0x39, 0xc0, 0x0f, 0x28, 0xc1];
    for i in 0..64 {
        let opcode = if i % 2 == 0 { 0x58 } else { 0x59 };
        if fault && i == 40 {
            let end = CODE + code.len() as u64 + 7;
            code.extend_from_slice(&[0x0f, opcode, 0x05]);
            code.extend_from_slice(&((UNMAPPED as i64 - end as i64) as i32).to_le_bytes());
        } else {
            code.extend_from_slice(&[0x0f, opcode, 0x03]);
        }
    }
    code.push(0xf4);
    code
}

fn prepare(machine: &mut Machine, code: &[u8]) {
    machine.code(CODE, code);
    machine.sse(29);
    machine.fp_sse_declared = true;
    machine.idt();
    machine.state.gpr[RBX as usize] = DATA_PTR;
    let one: [u8; 16] = 1.0f32.to_le_bytes().repeat(4).try_into().unwrap();
    put(&machine.bus, DATA_PTR, &one);
    let fp = machine.fp.as_mut().unwrap();
    fp.sse.mxcsr = 0x1f80;
    fp.sse.xmm[0] = [0xa5; 16];
    fp.sse.xmm[1] = one;
    fp.sse.ymm_hi[0] = [0x5a; 16];
}

fn assert_lanes(out: &Outcome, value: f32) {
    let fp = &out.turbo.fp.as_ref().unwrap().sse;
    for lane in 0..4 {
        assert_eq!(&fp.xmm[0][lane * 4..lane * 4 + 4], &value.to_le_bytes());
    }
    assert_eq!(fp.ymm_hi[0], [0x5a; 16]);
    assert_eq!(fp.mxcsr, 0x1f80);
    assert_eq!(get_qword(&out.turbo.bus, DATA_PTR), 0x3f80_0000_3f80_0000);
    assert_eq!(
        get_qword(&out.turbo.bus, DATA_PTR + 8),
        0x3f80_0000_3f80_0000
    );
}

#[test]
fn long_memory_row_is_native_and_precise() {
    let code = program(false);
    for order in [
        super::super::MemoryOrder::Relaxed,
        super::super::MemoryOrder::Tso,
    ] {
        let setup = |machine: &mut Machine| prepare(machine, &code);
        for count in [31u64, 32, 33, 63, 64, 65] {
            let out = Case::new("long memory budget", 0xb27, &setup)
                .program(&code)
                .budget(count + 2)
                .calls(1)
                .fresh()
                .memory_order(order)
                .check();
            assert_lanes(&out, 1.0 + ((count.min(64) + 1) / 2) as f32);
            assert_eq!(out.state.rflags & ARITHMETIC_FLAGS, (1 << 6) | (1 << 2)); // CMP rax,rax
        }
        let out = Case::new("long memory complete", 0xb27, &setup)
            .program(&code)
            .budget(80)
            .calls(1)
            .fresh()
            .memory_order(order)
            .check();
        assert_lanes(&out, 33.0);
        assert_eq!(out.retired, 67);
        assert_eq!(
            out.stats.general_steps, 1,
            "only HLT uses general execution"
        );
        assert_eq!(out.stats.retired, 66);
        assert_eq!(out.state.rflags & ARITHMETIC_FLAGS, (1 << 6) | (1 << 2));
    }
}

#[test]
fn long_memory_row_fault_preserves_prior_state() {
    let code = program(true);
    for order in [
        super::super::MemoryOrder::Relaxed,
        super::super::MemoryOrder::Tso,
    ] {
        let setup = |machine: &mut Machine| prepare(machine, &code);
        let out = Case::new("long memory fault", 0xb27, &setup)
            .program(&code)
            .budget(100)
            .calls(1)
            .fresh()
            .memory_order(order)
            .check();
        assert_eq!(out.report.delivered.1, 1);
        assert_eq!(
            delivered_page_fault(&out),
            (0, CODE + 6 + 40 * 3, Some(UNMAPPED))
        );
        assert_lanes(&out, 21.0);
    }
}
