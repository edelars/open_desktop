//! The single-step trap of a CPL3 Compat32 guest on the Windows two-vCPU board: a `POPFD` that
//! loads TF = 1 traps after the next instruction, the `#DB` (vector 1) goes through the board's
//! IDT to a CPL0 Long64 handler with DR6.BS, the handler clears TF in the saved flags and
//! returns with `IRETQ`, and the Compat32 code goes on. Before the delivery existed, the run
//! ended with the address stop of the next instruction, which the board never asks for
//! (`FirmwareBoardError::Config`). Every loop of the board is covered: interleaved, parallel,
//! and each with the turbo engine.

use super::*;
use crate::firmware_board::vcpu_quantum::fixture::{
    CODE_0, CODE_1, DATA, GDT_AT, IDT_AT, STACK_0, STACK_1, TABLES_0, TABLES_1, install,
    long_state, patch, tables,
};
use crate::firmware_board::windows_quantum::{
    WindowsSmpObservations, run_windows_interleaved_with_hook, run_windows_parallel,
};
use crate::parallel_run::ParallelFinish;
use crate::smp_scheduler::Finished;
use od_isa::Register;

/// The kernel handler of vector 1.
const HANDLER: u64 = 0x2_5000;
/// The user stack (the 32-bit ESP) and the TSS whose RSP0 is the kernel stack.
const USER_STACK: u64 = DATA + 0x800;
const TSS: u64 = DATA + 0x3000;
/// EFLAGS of the `POPFD`: TF, IF and the reserved bit 1.
const TF_IF: u32 = 0x302;
const EAX_START: u64 = 41;
const EBX_START: u64 = 7;
/// DR6 as the delivery of the trap leaves it: the reset value with BS (bit 14).
const DR6_BS: u64 = 0xffff_0ff0 | (1 << 14);
/// `pause; jmp -4`: the guest stays runnable at the end, so the run ends at its budget.
const SPIN: [u8; 4] = [0xf3, 0x90, 0xeb, 0xfc];
/// `cli; hlt; jmp -3`: vCPU 1 sleeps for good, so the shared budget of a parallel run (whose
/// threads take it as they come) is vCPU 0's alone.
const SLEEP_FOR_GOOD: [u8; 4] = [0xfa, 0xf4, 0xeb, 0xfd];
/// The loop of the 32-bit guest (the iteration count is in ESI).
const ITERATIONS: [u32; 2] = [1, 300];

/// `mov esi, n; L: push TF_IF; popfd; inc eax; inc ebx; dec esi; jnz L`, then the spin. The trap
/// follows the `inc eax` of each iteration (the `POPFD` that sets TF does not trap itself), with
/// the `inc ebx` as the address of the frame; the `inc ebx` and the rest run with TF cleared.
fn compat32_guest(iterations: u32) -> Vec<u8> {
    let mut code = vec![0xbe];
    code.extend(iterations.to_le_bytes());
    code.push(0x68);
    code.extend(TF_IF.to_le_bytes());
    code.extend([0x9d, 0x40, 0x43, 0x4e, 0x75, 0xf5]);
    code.extend(SPIN);
    code
}

/// What the handler records in memory (not in registers, which the guest code reuses): the number
/// of traps and, of the last one, the RIP, CS and RFLAGS of the frame. In the user page, which
/// CPL0 writes as well.
const COUNTER: u64 = DATA + 0x2000;
const LAST_RIP: u64 = DATA + 0x2008;
const LAST_CS: u64 = DATA + 0x2010;
const LAST_RFLAGS: u64 = DATA + 0x2018;
/// The address of the `inc ebx`: `mov esi` (5 bytes), `push imm32` (5), `popfd` (1), `inc eax` (1).
const INC_EBX_AT: u64 = CODE_0 + 12;

/// The handler: count, record the RIP, CS and RFLAGS of the frame, then `mov rcx, dr6; and qword
/// [rsp + 16], ~TF; iretq`.
fn handler_code() -> Vec<u8> {
    let mut code = vec![0xff, 0x04, 0x25]; // inc dword [COUNTER]
    code.extend((COUNTER as u32).to_le_bytes());
    for (load, at) in [
        (&[0x48, 0x8b, 0x14, 0x24][..], LAST_RIP), // mov rdx, [rsp]
        (&[0x48, 0x8b, 0x54, 0x24, 0x08], LAST_CS), // mov rdx, [rsp + 8]
        (&[0x48, 0x8b, 0x54, 0x24, 0x10], LAST_RFLAGS), // mov rdx, [rsp + 16]
    ] {
        code.extend(load);
        code.extend([0x48, 0x89, 0x14, 0x25]); // mov [at], rdx
        code.extend((at as u32).to_le_bytes());
    }
    code.extend([
        0x0f, 0x21, 0xf1, 0x48, 0x81, 0x64, 0x24, 0x10, 0xff, 0xfe, 0xff, 0xff, 0x48, 0xcf,
    ]);
    code
}

fn read_qword(board: &LoadedFirmwareBoard, at: u64) -> u64 {
    let mut bytes = [0u8; 8];
    board
        .bus()
        .physical_memory()
        .load_bytes(GuestPhysicalAddress::new(at), &mut bytes)
        .unwrap();
    u64::from_le_bytes(bytes)
}

/// The Windows two-vCPU board (the settings of the Windows loops, no xHCI).
fn windows_board() -> LoadedFirmwareBoard {
    let config = FirmwareBoardConfig {
        vcpu_count: 2,
        pci_ecam: true,
        acpi_pm: true,
        acpi_tables: true,
        linux_profile: true,
        ..FirmwareBoardConfig::default()
    };
    let mut board = assemble_board(&config, crate::PciEcam::new(), None, None)
        .unwrap()
        .into_linux_board(0x1000, 0x1000)
        .unwrap();
    board.bus_mut().enable_apic_mmio_windows();
    assert!(board.enable_pit_ioapic_irq() && board.enable_uart_ioapic_irq4());
    board.serve_firmware_set_windows();
    board.enable_clock_owner().unwrap();
    board
}

/// vCPU 0 at CPL3 in 32-bit compatibility mode (CS 0x23) on identity tables the user may use,
/// the GDT with the code descriptors 0x23 (L = 0, D = 1) and 0x33 (L = 1), the user data
/// descriptor 0x1b, the IDT gate of vector 1 (a kernel interrupt gate to [`HANDLER`]) and a task
/// register over a TSS with RSP0. vCPU 1 sleeps in long mode at CPL0 on its own tables.
fn install_guest(board: &mut LoadedFirmwareBoard, iterations: u32) {
    let mut gdt = [0u8; 0x38];
    for (selector, descriptor) in [
        (0x08, 0x00af_9b00_0000_ffff_u64),
        (0x10, 0x00cf_9300_0000_ffff),
        (0x18, 0x00cf_f300_0000_ffff),
        (0x20, 0x00cf_fb00_0000_ffff),
        (0x30, 0x00af_fb00_0000_ffff),
    ] {
        gdt[selector..selector + 8].copy_from_slice(&descriptor.to_le_bytes());
    }
    patch(board, GDT_AT, &gdt);
    let mut gate = [0u8; 16];
    gate[0..2].copy_from_slice(&(HANDLER as u16).to_le_bytes());
    gate[2..4].copy_from_slice(&8u16.to_le_bytes());
    gate[5] = 0x8e; // present, DPL 0, 64-bit interrupt gate
    gate[6..8].copy_from_slice(&((HANDLER >> 16) as u16).to_le_bytes());
    patch(board, IDT_AT + 16, &gate);
    patch(board, HANDLER, &handler_code());
    patch(board, TSS + 4, &STACK_0.to_le_bytes());
    patch(board, USER_STACK - 4, &[0; 4]);

    let cr3 = tables(board, TABLES_0, 0x60_0000, 0);
    // The user bit down the walk to the first 2 MiB page (code, stacks, tables and handler).
    patch(board, TABLES_0, &((TABLES_0 + 0x1000) | 7).to_le_bytes());
    patch(
        board,
        TABLES_0 + 0x1000,
        &((TABLES_0 + 0x2000) | 7).to_le_bytes(),
    );
    patch(board, TABLES_0 + 0x2000, &0x87u64.to_le_bytes());
    patch(board, CODE_0, &compat32_guest(iterations));
    let mut state = long_state(CODE_0, USER_STACK, cr3, true);
    state.rflags = 0x202;
    state.cs_selector = Some(0x23);
    state.cs_cache = Some(od_isa::CodeSegmentDescriptorCache {
        base: 0,
        limit: u32::MAX,
        access: 0xfb,
        flags: 0xc,
    });
    let flat = od_isa::DataSegmentDescriptorCache {
        base: 0,
        limit: u32::MAX,
        access: 0xf3,
        flags: 0xc,
    };
    state.ss_selector = Some(0x1b);
    state.ss_cache = Some(flat);
    state.ds_selector = 0x1b;
    state.es_selector = 0x1b;
    state.ds_cache = Some(flat);
    state.es_cache = Some(flat);
    state.gdtr = Some(od_isa::state::Gdtr {
        base: GDT_AT,
        limit: 0x37,
    });
    state.tr = Some(od_isa::TaskRegisterCache {
        selector: 0x40,
        base: TSS,
        limit: 0x67,
        access: 0x8b,
        flags: 0,
    });
    state.gpr[Register::Rax as usize] = EAX_START;
    state.gpr[Register::Rbx as usize] = EBX_START;
    install(board, 0, state, FIRMWARE_EFER);

    let cr3 = tables(board, TABLES_1, 0x80_0000, 0);
    patch(board, CODE_1, &SLEEP_FOR_GOOD);
    install(
        board,
        1,
        long_state(CODE_1, STACK_1, cr3, true),
        FIRMWARE_EFER,
    );
}

#[derive(Clone, Copy, Debug)]
enum Engine {
    General,
    /// The turbo engine, with the Compat32 opt-in on or off.
    Turbo {
        compatibility32: bool,
    },
}

const ENGINES: [Engine; 3] = [
    Engine::General,
    Engine::Turbo {
        compatibility32: false,
    },
    Engine::Turbo {
        compatibility32: true,
    },
];

/// The board with the guest, in the execution mode and with the engine asked for. `None` when
/// the host has no executable arena (the caller skips that variant).
fn prepared(iterations: u32, parallel: bool, engine: Engine) -> Option<LoadedFirmwareBoard> {
    let mut board = windows_board();
    install_guest(&mut board, iterations);
    if parallel {
        board.set_execution_mode(crate::ExecutionMode::Parallel);
    }
    if let Engine::Turbo { compatibility32 } = engine {
        let Some(arenas) = crate::turbo::test_arena_parts(2) else {
            assert!(
                !cfg!(all(target_os = "macos", target_arch = "aarch64")),
                "the test host must provide MAP_JIT"
            );
            return None;
        };
        let order = if parallel {
            crate::turbo::MemoryOrder::Tso
        } else {
            crate::turbo::MemoryOrder::Relaxed
        };
        assert!(
            board.enable_turbo_parts_with_order(arenas, order),
            "the turbo engines must be available"
        );
        assert!(!compatibility32 || board.enable_turbo_compatibility32());
    }
    Some(board)
}

/// What the guest and the handler left behind: EAX and EBX incremented once per iteration, DR6.BS
/// in RCX (read by the handler), exactly one trap per iteration (the handler's counter), the
/// frame of the last one (RIP at the `inc ebx`: the trap comes after the instruction that follows
/// the `POPFD`, SDM Vol. 3 17.3.1.4; CS 0x23; TF still set in the saved RFLAGS), no page fault
/// and no `#GP` on the way (`delivered_exceptions` does not count the trap, as it does not count
/// a software interrupt, so the counter in memory is the proof), TF clear at the end, the vCPU
/// back in the 32-bit code at CPL3.
fn assert_trap_handled(
    board: &LoadedFirmwareBoard,
    iterations: u32,
    observations: &WindowsSmpObservations,
    label: &str,
) {
    let state = &board.vcpu(0).unwrap().state;
    let n = u64::from(iterations);
    assert_eq!(
        state.gpr[Register::Rax as usize] as u32,
        (EAX_START + n) as u32,
        "{label}: EAX"
    );
    assert_eq!(
        state.gpr[Register::Rbx as usize] as u32,
        (EBX_START + n) as u32,
        "{label}: EBX"
    );
    assert_eq!(
        state.gpr[Register::Rcx as usize],
        DR6_BS,
        "{label}: DR6 read by the handler"
    );
    assert_eq!(
        read_qword(board, COUNTER) & 0xffff_ffff,
        n,
        "{label}: traps"
    );
    assert_eq!(
        read_qword(board, LAST_RIP),
        INC_EBX_AT,
        "{label}: RIP of the frame"
    );
    assert_eq!(read_qword(board, LAST_CS), 0x23, "{label}: CS of the frame");
    assert_eq!(
        read_qword(board, LAST_RFLAGS) & 0x100,
        0x100,
        "{label}: TF in the saved RFLAGS"
    );
    assert_eq!(
        (
            observations.page_faults,
            observations.general_protection_faults
        ),
        (0, 0),
        "{label}: faults"
    );
    assert_eq!(state.rflags & 0x100, 0, "{label}: TF");
    assert_eq!(state.cs_selector, Some(0x23), "{label}: back in Compat32");
    let spin = CODE_0 + (compat32_guest(0).len() - SPIN.len()) as u64;
    assert!(
        (spin..spin + SPIN.len() as u64).contains(&state.rip),
        "{label}: the guest ends in its spin, rip {:#x}",
        state.rip
    );
}

/// The turbo engine of `cpu` was entered (the variant is not the general step in disguise).
fn assert_turbo_ran(board: &LoadedFirmwareBoard, engine: Engine, label: &str) {
    if let Engine::Turbo { .. } = engine {
        let stats = &board.turbo_engine_for(0).unwrap().stats;
        assert!(stats.runs > 0, "{label}: the engine never ran: {stats:?}");
    }
}

/// The interleaved loop: the run ends at its budget (not with the address stop of the next
/// instruction, `FirmwareBoardError::Config`) and the guest state is the handled trap's.
#[test]
fn the_interleaved_loop_delivers_the_single_step_trap_to_the_cpl0_handler() {
    for iterations in ITERATIONS {
        for engine in ENGINES {
            let label = format!("interleaved, {iterations} iterations, {engine:?}");
            let Some(mut board) = prepared(iterations, false, engine) else {
                continue;
            };
            let (finished, _, retired, cpl3, _, observations) =
                run_windows_interleaved_with_hook(&mut board, 40_000, None)
                    .unwrap_or_else(|error| panic!("{label}: {error:?}"));
            assert_eq!(finished, Finished::BudgetExhausted, "{label}");
            assert_eq!(retired, 40_000, "{label}");
            assert!(cpl3[0] >= 5 * u64::from(iterations), "{label}: {cpl3:?}");
            assert_trap_handled(&board, iterations, &observations, &label);
            assert_turbo_ran(&board, engine, &label);
        }
    }
}

/// The parallel loop (one thread per vCPU): the same guest, the same outcome.
#[test]
fn the_parallel_loop_delivers_the_single_step_trap_to_the_cpl0_handler() {
    for iterations in ITERATIONS {
        for engine in ENGINES {
            let label = format!("parallel, {iterations} iterations, {engine:?}");
            let Some(mut board) = prepared(iterations, true, engine) else {
                continue;
            };
            let (report, observations) = run_windows_parallel(&mut board, 200_000, None)
                .unwrap_or_else(|error| panic!("{label}: {error:?}"));
            assert_eq!(report.finished, ParallelFinish::BudgetExhausted, "{label}");
            assert_trap_handled(&board, iterations, &observations[0].smp, &label);
            assert_turbo_ran(&board, engine, &label);
        }
    }
}
