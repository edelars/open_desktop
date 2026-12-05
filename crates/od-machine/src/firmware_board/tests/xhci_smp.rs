//! The xHCI controller in the shared vCPU quantum of the Windows two-vCPU board (plan I-1): a
//! guest write to BAR0 ends the quantum of either vCPU and is served before anything else runs,
//! host input is accepted at the safe points between quanta, INTx GSI 17 reaches the Local APIC
//! of the vCPU the IOAPIC route names and drops with the guest's acknowledgement, and a board
//! without the controller is unchanged. The driver is the host (rings, slots, contexts through
//! RAM and the bus, as `xhci_board`'s) up to the Interrupt IN endpoints; the guest code rings
//! their doorbells, takes the interrupt and acknowledges it.

use super::xhci_board::{
    CMD_RING, Driver, EVENT_RING, bar, cfg, get, read, service, write, xhci_config,
};
use super::*;
use crate::firmware_board::vcpu_quantum::fixture::{
    self, CODE_0, CODE_1, COUNTER_0, FLAG, STACK_0, STACK_1, TABLES_0, TABLES_1, install,
    long_state, patch, tables,
};
use crate::firmware_board::windows_quantum::{
    WindowsShared, WindowsSmpObservations, run_windows_interleaved_with_hook,
    run_windows_vcpu_quantum,
};
use crate::parallel_run::QuantumCall;
use crate::xhci::{XHCI_PCI_BAR_BASE, XhciConfig};
use crate::{InputEvent, LOCAL_APIC_MMIO_BASE};
use std::sync::Mutex;
use std::sync::atomic::Ordering::SeqCst;

const VECTOR: u8 = 0x63;
const HANDLER: u64 = 0x2_5000;
/// The handler's software event-ring dequeue pointer.
const DEQUEUE: u64 = 0x4_1100;
/// Interrupt IN rings, report buffers and the SET_CONFIGURATION'd devices of the two ports.
const KEYBOARD_RING: u64 = 0x0210_0000;
const KEYBOARD_BUFFERS: u64 = 0x0211_0000;
const POINTER_RING: u64 = 0x0212_0000;
const POINTER_BUFFERS: u64 = 0x0213_0000;
/// A Transfer Event, and the event-ring cycle bit.
const TRB_TRANSFER_EVENT: u32 = 32;
const TRB_COMMAND_COMPLETION_EVENT: u32 = 33;
/// `pause; jmp -4`: the vCPU stays runnable and does nothing.
const SPIN: [u8; 4] = [0xF3, 0x90, 0xEB, 0xFC];

fn board(xhci: bool) -> LoadedFirmwareBoard {
    let config = FirmwareBoardConfig {
        vcpu_count: 2,
        pci_ecam: true,
        acpi_pm: true,
        acpi_tables: true,
        linux_profile: true,
        xhci: xhci.then(XhciConfig::default),
        ..FirmwareBoardConfig::default()
    };
    let mut board = assemble_board(&config, crate::PciEcam::new(), None, None)
        .unwrap()
        .into_linux_board(0x1000, 0x1000)
        .unwrap();
    board.bus_mut().enable_apic_mmio_windows();
    assert!(board.enable_pit_ioapic_irq() && board.enable_uart_ioapic_irq4());
    board.serve_firmware_set_windows();
    board
}

/// Both vCPUs in long mode on their own tables, which map BAR0 (a 2 MiB page) besides the Local
/// APIC; the IDT of both has the gate of `VECTOR`. The scheduler's clock owner is installed
/// last: the host driver of `Driver` advances the board's own clock for the port resets.
fn install_guest(board: &mut LoadedFirmwareBoard, programs: [&[u8]; 2]) {
    install_guest_with(board, programs, &handler());
}

/// [`install_guest`] with the handler of the xHCI vector given (and the timer vector's handler).
fn install_guest_with(board: &mut LoadedFirmwareBoard, programs: [&[u8]; 2], isr: &[u8]) {
    board.enable_clock_owner().unwrap();
    fixture::system(board, false);
    for (vector, at) in [(VECTOR, HANDLER), (TIMER_VECTOR, TIMER_HANDLER)] {
        let mut gate = [0u8; 16];
        gate[0..2].copy_from_slice(&(at as u16).to_le_bytes());
        gate[2..4].copy_from_slice(&8u16.to_le_bytes());
        gate[5] = 0x8E;
        gate[6..8].copy_from_slice(&((at >> 16) as u16).to_le_bytes());
        patch(board, fixture::IDT_AT + u64::from(vector) * 16, &gate);
    }
    patch(board, HANDLER, isr);
    patch(board, TIMER_HANDLER, &timer_handler());
    for (cpu, tables_at, code_at, stack, data_page) in [
        (0, TABLES_0, CODE_0, STACK_0, 0x60_0000),
        (1, TABLES_1, CODE_1, STACK_1, 0x80_0000),
    ] {
        let cr3 = tables(board, tables_at, data_page, 0);
        // PD of the 3 GiB..4 GiB PDPT entry: the 2 MiB page of 0xFC00_0000 holds BAR0.
        let page = (XHCI_PCI_BAR_BASE & !0x1f_ffff) | 0x83;
        patch(
            board,
            tables_at + 0x3000 + ((XHCI_PCI_BAR_BASE >> 21) & 0x1ff) * 8,
            &page.to_le_bytes(),
        );
        // The 2 MiB of the event ring (identity), which the handler reads.
        let ring_page = (EVENT_RING & !0x1f_ffff) | 0x83;
        patch(
            board,
            tables_at + 0x2000 + ((EVENT_RING >> 21) & 0x1ff) * 8,
            &ring_page.to_le_bytes(),
        );
        patch(board, code_at, programs[cpu]);
        install(
            board,
            cpu,
            long_state(code_at, stack, cr3, true),
            FIRMWARE_EFER,
        );
    }
}

fn bar_base() -> u32 {
    XHCI_PCI_BAR_BASE as u32
}

/// The Local APIC is enabled (SVR), then `doorbells` (slot, target) are rung with MMIO stores,
/// then the flag says so and the vCPU spins.
fn guest(doorbells: &[(u32, u32)]) -> Vec<u8> {
    let mut code = fixture::enable_lapic();
    code.extend(fixture::mov_ebx(bar_base()));
    for (slot, target) in doorbells {
        code.extend(fixture::mov_eax(*target));
        code.extend(fixture::store_eax(0x800 + 4 * slot));
    }
    code.extend(fixture::mov_ebx(FLAG as u32));
    code.extend(fixture::mov_eax(1));
    code.extend(fixture::store_eax(0));
    code.extend(SPIN);
    code
}

/// The visits of the handler that found no event to consume (a repeat nobody asked for).
const EMPTY_VISITS: u64 = COUNTER_0 + 0x80;
/// The low dword of the TSC at the entry of the xHCI handler and of the timer handler.
const XHCI_STAMP: u64 = COUNTER_0 + 0x90;
const TIMER_STAMP: u64 = COUNTER_0 + 0x94;
const TIMER_VECTOR: u8 = 0x64;
const TIMER_HANDLER: u64 = 0x2_5800;
/// `sti; hlt; jmp -3`: the vCPU sleeps until an interrupt and goes back to sleep.
const SLEEP: [u8; 4] = [0xFB, 0xF4, 0xEB, 0xFD];

/// The interrupt handler of the Windows xHCI driver, reduced: clear IMAN.IP (keeping IE), walk the
/// event ring from the software dequeue pointer in `DEQUEUE` over the events whose cycle bit is
/// set, write the new pointer to ERDP with the Event Handler Busy bit (the controller raises IP
/// again when the driver leaves events unconsumed), end the interrupt at the Local APIC and
/// count it in the slot of the vCPU's APIC ID. A visit that consumed nothing counts in
/// [`EMPTY_VISITS`].
fn handler() -> Vec<u8> {
    handler_with(true, false)
}

/// [`handler`] without the driver part (`consume` false: the interrupt is only ended at the Local
/// APIC and counted, IP stays up, so the level stays up: a held line), and with the TSC stamp at
/// its entry when `stamp`.
fn handler_with(consume: bool, stamp: bool) -> Vec<u8> {
    let mut code = vec![0x50, 0x53, 0x56, 0x57, 0x52]; // push rax, rbx, rsi, rdi, rdx
    if stamp {
        code.extend([0x0F, 0x31]); // rdtsc
        code.extend(fixture::mov_ebx(XHCI_STAMP as u32));
        code.extend([0x89, 0x03]); // mov [rbx], eax
    }
    if consume {
        code.extend(fixture::mov_ebx(bar_base() + 0x1020)); // IMAN
        code.extend(fixture::mov_eax(3));
        code.extend(fixture::store_eax(0));
        code.extend(fixture::mov_ebx(DEQUEUE as u32));
        code.extend([0x8B, 0x33]); // mov esi, [rbx]
        code.extend([0x89, 0xF7]); // mov edi, esi
        #[rustfmt::skip]
        code.extend([
            0xF6, 0x46, 0x0C, 0x01, // L: test byte [rsi+12], 1
            0x74, 0x05,             //    jz done
            0x83, 0xC6, 0x10,       //    add esi, 16
            0xEB, 0xF5,             //    jmp L
            0x89, 0x33,             // done: mov [rbx], esi
            0x39, 0xFE,             //    cmp esi, edi
            0x75, 0x07,             //    jne consumed
        ]);
        code.extend(fixture::mov_ebx(EMPTY_VISITS as u32)); //  mov ebx, EMPTY_VISITS (5 bytes)
        code.extend([0xFF, 0x03]); //                           inc dword [rbx]      (2 bytes)
        code.extend([0x83, 0xCE, 0x08]); // consumed: or esi, 8 (EHB)
        code.extend(fixture::mov_ebx(bar_base() + 0x1038)); // ERDP
        code.extend([0x89, 0x33]); // mov [rbx], esi
    }
    code.extend(fixture::mov_ebx(LOCAL_APIC_MMIO_BASE as u32));
    code.extend(fixture::mov_eax(0));
    code.extend(fixture::store_eax(0xB0)); // EOI
    code.extend([0x8B, 0x43, 0x20, 0xC1, 0xE8, 0x18]); // mov eax, [rbx+0x20]; shr eax, 24
    code.extend(fixture::mov_ebx(COUNTER_0 as u32));
    code.extend([0xFF, 0x04, 0x83]); // inc dword [rbx + rax*4]
    code.extend([0x5A, 0x5F, 0x5E, 0x5B, 0x58, 0x48, 0xCF]); // pop rdx, rdi, rsi, rbx, rax; iretq
    code
}

/// The timer handler: stamp the TSC, end the interrupt, count.
fn timer_handler() -> Vec<u8> {
    let mut code = vec![0x50, 0x53, 0x52]; // push rax, rbx, rdx
    code.extend([0x0F, 0x31]); // rdtsc
    code.extend(fixture::mov_ebx(TIMER_STAMP as u32));
    code.extend([0x89, 0x03]); // mov [rbx], eax
    code.extend(fixture::mov_ebx(LOCAL_APIC_MMIO_BASE as u32));
    code.extend(fixture::mov_eax(0));
    code.extend(fixture::store_eax(0xB0)); // EOI
    code.extend([0x5A, 0x5B, 0x58, 0x48, 0xCF]); // pop rdx, rbx, rax; iretq
    code
}

struct TestGate;

impl crate::bus::SplitLockGate for TestGate {
    fn acquire(&self) -> Result<(), String> {
        Ok(())
    }

    fn release(&self) {}
}

/// One interleaved quantum of `cpu`, as the Windows scheduler calls it.
fn quantum(board: &mut LoadedFirmwareBoard, cpu: usize, budget: u64) -> u64 {
    let parts = board.windows_interleaved_quantum_parts().unwrap();
    let com1 = Mutex::new(parts.com1);
    let env = crate::firmware_board::vcpu_quantum::ThreadQuantumEnv {
        bus: parts.bus,
        uart: parts.uart.clone(),
        acpi_pm: parts.acpi_pm.clone(),
        pit: parts.pit.clone(),
        pit_ioapic_source: parts.pit_ioapic_source.clone(),
        stop_on_pit_write: parts.pit_ioapic_source.is_some(),
        nvme: parts.nvme.clone(),
        xhci: parts.xhci.clone(),
        #[cfg(any(test, feature = "s8-20-nvme-fixture"))]
        nvme_scalar: false,
        uart_irq_source: parts.uart_irq_source,
        uart_ioapic_source: parts.uart_ioapic_source,
        rdtsc_clock: parts.rdtsc_clock,
        parallel_time: None,
        com1: &com1,
    };
    let lapic = parts.lapic.for_cpu(cpu).unwrap();
    let mut faults = 0;
    let mut stop = || false;
    let mut machine_stop = None;
    let mut guest_exit = false;
    run_windows_vcpu_quantum(
        QuantumCall {
            env: &env,
            vcpu: &mut parts.vcpus[cpu],
            engine: None,
            cpu,
            lapic: &lapic,
            source: &mut *parts.irq_source,
            gate: &TestGate,
            budget,
            deadline_cut: false,
            consecutive_faults: &mut faults,
            stop: &mut stop,
            irq_epoch: None,
            native_stop: None,
            kick_peer: None,
            machine_stop: &mut machine_stop,
            guest_exit: &mut guest_exit,
            fetch_cache: None,
            nvme_pending: None,
        },
        &WindowsShared::interleaved(FIRMWARE_EFER, 2),
        &mut 0,
        None,
        &mut WindowsSmpObservations::default(),
    )
    .unwrap()
    .retired
}

fn read_ram(board: &LoadedFirmwareBoard, at: u64, len: usize) -> Vec<u8> {
    let mut bytes = vec![0; len];
    board
        .bus()
        .physical_memory()
        .load_bytes(GuestPhysicalAddress::new(at), &mut bytes)
        .unwrap();
    bytes
}

/// The events the controller wrote from `from` on (the ring does not wrap in these tests).
fn events_from(board: &LoadedFirmwareBoard, from: u32) -> Vec<[u32; 4]> {
    let mut events = Vec::new();
    for index in from..crate::firmware_board::tests::xhci_board::EVENT_RING_TRBS {
        let raw = read_ram(board, EVENT_RING + 16 * u64::from(index), 16);
        let dw: [u32; 4] =
            std::array::from_fn(|i| u32::from_le_bytes(raw[i * 4..i * 4 + 4].try_into().unwrap()));
        if dw[3] & 1 == 0 {
            break;
        }
        events.push(dw);
    }
    events
}

fn dword_at(board: &LoadedFirmwareBoard, at: u64) -> u32 {
    u32::from_le_bytes(read_ram(board, at, 4).try_into().unwrap())
}

/// A started controller with no device enumerated yet.
fn started() -> (LoadedFirmwareBoard, Driver) {
    let mut board = board(true);
    let driver = Driver::start(&mut board);
    service(&mut board); // the driver's last ERDP write left the wake-up flag set
    (board, driver)
}

/// A guest store to the command doorbell ends the quantum of either vCPU, and the command is
/// executed and completed in the event ring before another vCPU or the next call runs.
#[test]
fn a_bar0_write_ends_the_quantum_of_either_vcpu_and_serves_the_controller() {
    for cpu in 0..2 {
        let (mut board, driver) = started();
        assert_eq!(driver.event, 2, "the two connect events were consumed");
        // An Enable Slot command is queued; the guest rings doorbell 0.
        put_command(&mut board, 0, [0, 0, 0, (9 << 10) | 1]);
        let mut program = fixture::mov_ebx(bar_base());
        program.extend(fixture::mov_eax(0));
        program.extend(fixture::store_eax(0x800));
        program.extend(fixture::mov_eax(7)); // never retired in this quantum
        program.extend(SPIN);
        let idle = guest(&[]);
        install_guest(
            &mut board,
            if cpu == 0 {
                [&program, &idle]
            } else {
                [&idle, &program]
            },
        );
        let xhci = board.xhci().unwrap();
        assert!(!xhci.wakeup_pending());
        assert_eq!(
            quantum(&mut board, cpu, 100),
            3,
            "the store to the doorbell is the last instruction of the quantum (vCPU {cpu})"
        );
        assert!(!xhci.wakeup_pending(), "served inside the same call");
        let events = events_from(&board, driver.event as u32);
        assert_eq!(events.len(), 1, "vCPU {cpu}");
        assert_eq!(events[0][3] >> 10 & 0x3F, TRB_COMMAND_COMPLETION_EVENT);
        assert_eq!(events[0][2] >> 24, 1, "Success");
        assert_eq!(events[0][3] >> 24, 1, "slot 1 was enabled");
    }
}

fn put_command(board: &mut LoadedFirmwareBoard, index: u64, dw: [u32; 4]) {
    super::xhci_board::put(board, CMD_RING + 16 * index, &super::xhci_board::trb(dw));
}

/// An idle controller changes nothing the guest or the scheduler can see: the same program on
/// the board with the function and on the board without it retires the same instructions in the
/// same turns and ends at the same virtual time; the board without it has no xHCI parts at all.
#[test]
fn an_idle_controller_and_an_absent_one_leave_the_two_vcpu_run_unchanged() {
    let run = |xhci: bool| {
        let mut board = board(xhci);
        let program = guest(&[]);
        install_guest(&mut board, [&program, &program]);
        if xhci {
            assert!(
                board
                    .windows_interleaved_quantum_parts()
                    .unwrap()
                    .xhci
                    .is_some()
            );
        } else {
            assert!(board.xhci().is_none());
            assert!(
                board
                    .windows_interleaved_quantum_parts()
                    .unwrap()
                    .xhci
                    .is_none()
            );
        }
        let (finished, counters, retired, ..) =
            run_windows_interleaved_with_hook(&mut board, 50_000, None).unwrap();
        let per_cpu: Vec<_> = counters
            .iter()
            .map(|c| (c.turns, c.steps, c.retired))
            .collect();
        (finished, per_cpu, retired, board.clock().now_ns())
    };
    let (without, with) = (run(false), run(true));
    assert_eq!(without.0, crate::smp_scheduler::Finished::BudgetExhausted);
    assert_eq!(without, with);
}

fn route(board: &mut LoadedFirmwareBoard, target: u32) {
    // IOREGSEL/IOWIN of the IOAPIC: INTIN17 to `VECTOR`, level, active low, unmasked, to the
    // physical APIC ID `target`.
    for (select, value) in [
        (0x33u64, u64::from(target) << 24),
        (0x32, (1 << 15) | (1 << 13) | u64::from(VECTOR)),
    ] {
        for (offset, data) in [(0u64, select), (0x10, value)] {
            board
                .bus_mut()
                .write_physical(
                    GuestPhysicalAddress::new(0xFEC0_0000 + offset),
                    AccessWidth::Dword,
                    data,
                    |_| {},
                )
                .unwrap();
        }
    }
}

struct Devices {
    keyboard_slot: u32,
    pointer_slot: u32,
}

/// Both HID devices enumerated and configured with their Interrupt IN endpoints; interrupts
/// enabled at the controller (INTE, IMAN.IE) with no event pending.
fn enumerate(board: &mut LoadedFirmwareBoard, driver: &mut Driver) -> Devices {
    let keyboard_slot = driver.address_device(board, 1);
    driver.enable_interrupt_in(
        board,
        1,
        keyboard_slot,
        (KEYBOARD_RING, KEYBOARD_BUFFERS),
        (4, 8),
    );
    let pointer_slot = driver.address_device(board, 2);
    driver.enable_interrupt_in(
        board,
        2,
        pointer_slot,
        (POINTER_RING, POINTER_BUFFERS),
        (4, 6),
    );
    write(board, bar(0x1020), 1); // IMAN: clear IP, IE off
    write(board, bar(0x20), 0x5); // USBCMD: R/S | INTE
    write(board, bar(0x1020), 2); // IMAN.IE
    assert!(
        !board.xhci().unwrap().sample_pci_interrupts(),
        "no event pending"
    );
    Devices {
        keyboard_slot,
        pointer_slot,
    }
}

const KEYBOARD_REPORTS: [[u8; 8]; 2] = [[0, 0, 4, 0, 0, 0, 0, 0], [0; 8]];
const POINTER_REPORTS: [[u8; 6]; 3] = [
    [0, 0x00, 0x40, 0x00, 0x20, 0],
    [1, 0x00, 0x40, 0x00, 0x20, 0],
    [1, 0x00, 0x40, 0x00, 0x20, 0xFF],
];

/// The whole path on the two-vCPU interleaved scheduler: the guest of one vCPU rings the two
/// Interrupt IN doorbells, the host input (a keyboard press and release, then a pointer move,
/// a button and a wheel step) is queued by the quantum hook while both vCPUs execute, the
/// reports reach the buffers the TRBs name, the Transfer Events are in the ring, and the INTx
/// of GSI 17 is taken once per batch by the vCPU its IOAPIC route names, then lowered by its
/// acknowledgement: nothing is left pending anywhere at the end.
#[test]
fn input_events_become_hid_reports_and_intx_on_the_two_vcpu_scheduler() {
    for (ringer, target) in [(1usize, 0usize), (0, 1), (1, 1), (0, 0)] {
        let (mut board, mut driver) = started();
        let devices = enumerate(&mut board, &mut driver);
        route(&mut board, target as u32);
        patch(
            &mut board,
            DEQUEUE,
            &(EVENT_RING + 16 * driver.event).to_le_bytes(),
        );
        let ring = guest(&[(devices.keyboard_slot, 3), (devices.pointer_slot, 3)]);
        let idle = guest(&[]);
        install_guest(
            &mut board,
            if ringer == 0 {
                [&ring, &idle]
            } else {
                [&idle, &ring]
            },
        );
        let xhci = board.xhci().unwrap();
        let first_transfer = std::cell::Cell::new(None::<u32>);
        let phase = std::cell::Cell::new(0u8);
        let mut hook = |board: &LoadedFirmwareBoard, _progress: crate::QuantumProgress| {
            let ready = dword_at(board, FLAG) == 1;
            let events = events_from(board, 0);
            let transfers = first_transfer.get().map_or(0, |from| {
                events[from as usize..]
                    .iter()
                    .filter(|dw| dw[3] >> 10 & 0x3F == TRB_TRANSFER_EVENT)
                    .count()
            });
            let quiet = !xhci.sample_pci_interrupts()
                && board.lapic.for_cpu(target).unwrap().pending().is_none();
            match phase.get() {
                0 if ready => {
                    first_transfer.set(Some(events.len() as u32));
                    xhci.push_input_batch(&[
                        InputEvent::Key {
                            usage: 4,
                            pressed: true,
                        },
                        InputEvent::Key {
                            usage: 4,
                            pressed: false,
                        },
                    ])
                    .unwrap();
                    phase.set(1);
                }
                // The handler counts last: the batch waits until the previous interrupt is over.
                1 if transfers == 2
                    && quiet
                    && dword_at(board, COUNTER_0 + 4 * target as u64) == 1 =>
                {
                    xhci.push_input_batch(&[
                        InputEvent::PointerAbs { x: 16384, y: 8192 },
                        InputEvent::Buttons { mask: 1 },
                        InputEvent::Wheel { delta: -1 },
                    ])
                    .unwrap();
                    phase.set(2);
                }
                _ => {}
            }
        };
        let (finished, ..) =
            run_windows_interleaved_with_hook(&mut board, 100_000, Some(&mut hook)).unwrap();
        assert_eq!(finished, crate::smp_scheduler::Finished::BudgetExhausted);
        assert_eq!(phase.get(), 2, "both batches were queued");
        let label = format!("ringer vCPU {ringer}, INTx to vCPU {target}");
        for (index, expected) in KEYBOARD_REPORTS.iter().enumerate() {
            assert_eq!(
                read_ram(&board, KEYBOARD_BUFFERS + 0x100 * index as u64, 8),
                expected,
                "keyboard report {index}, {label}"
            );
        }
        for (index, expected) in POINTER_REPORTS.iter().enumerate() {
            assert_eq!(
                read_ram(&board, POINTER_BUFFERS + 0x100 * index as u64, 6),
                expected,
                "pointer report {index}, {label}"
            );
        }
        let events = events_from(&board, first_transfer.get().unwrap());
        let transfers: Vec<_> = events
            .iter()
            .filter(|dw| dw[3] >> 10 & 0x3F == TRB_TRANSFER_EVENT)
            .collect();
        assert_eq!(transfers.len(), 5, "{label}");
        for (index, dw) in transfers.iter().enumerate() {
            let (slot, kind) = if index < 2 {
                (devices.keyboard_slot, "keyboard")
            } else {
                (devices.pointer_slot, "pointer")
            };
            assert_eq!(
                dw[2] >> 24,
                1,
                "{kind} Transfer Event {index}: Success, {label}"
            );
            assert_eq!(dw[3] >> 24, slot, "slot of event {index}, {label}");
            assert_eq!((dw[3] >> 16) & 0x1F, 3, "endpoint DCI 3, {label}");
        }
        let taken = |cpu: u64| dword_at(&board, COUNTER_0 + 4 * cpu);
        assert_eq!(taken(target as u64), 2, "one interrupt per batch, {label}");
        assert_eq!(
            taken(1 - target as u64),
            0,
            "the other vCPU takes none, {label}"
        );
        assert!(!xhci.sample_pci_interrupts(), "INTx lowered, {label}");
        for cpu in 0..2 {
            assert_eq!(
                board.lapic.for_cpu(cpu).unwrap().pending(),
                None,
                "no vector left pending on vCPU {cpu}, {label}"
            );
        }
        assert_eq!(xhci.ignored_doorbells(), 0, "{label}");
        let hid = board.hid_devices().unwrap();
        assert_eq!(hid.keyboard.queued_reports(), 0, "{label}");
        assert_eq!(hid.pointer.queued_reports(), 0, "{label}");
    }
}

/// The scheduler's safe point after the host's quantum hook serves what the hook queued (it is
/// the only service while every vCPU is halted) and presents INTx at once: the Local APIC of the
/// vCPU the route names holds the vector before any vCPU runs again.
#[test]
fn the_hook_safe_point_serves_queued_input_and_presents_intx_to_the_routed_vcpu() {
    for target in 0..2usize {
        let (mut board, mut driver) = started();
        let devices = enumerate(&mut board, &mut driver);
        route(&mut board, target as u32);
        let ringer = guest(&[(devices.keyboard_slot, 3)]);
        install_guest(&mut board, [&guest(&[]), &ringer]);
        // Each vCPU enables its Local APIC; vCPU 1 also rings the keyboard doorbell.
        quantum(&mut board, 0, 10);
        while dword_at_board(&mut board, FLAG) != 1 {
            quantum(&mut board, 1, 50);
        }
        let xhci = board.xhci().unwrap();
        xhci.service(board.bus_mut(), |_| {});
        assert!(!xhci.sample_pci_interrupts());
        xhci.push_input_batch(&[InputEvent::Key {
            usage: 4,
            pressed: true,
        }])
        .unwrap();
        assert!(xhci.wakeup_pending());
        board.service_xhci_between_turns();
        assert!(!xhci.wakeup_pending());
        assert_eq!(
            read_ram(&board, KEYBOARD_BUFFERS, 8),
            KEYBOARD_REPORTS[0],
            "target vCPU {target}"
        );
        assert_eq!(
            board.lapic.for_cpu(target).unwrap().pending(),
            Some(VECTOR),
            "INTx 17 waits in the Local APIC of vCPU {target}"
        );
        assert_eq!(board.lapic.for_cpu(1 - target).unwrap().pending(), None);
    }
}

fn dword_at_board(board: &mut LoadedFirmwareBoard, at: u64) -> u32 {
    fixture::dword(board, at)
}

/// The platform reset between boots returns the controller to power-on and empties its input
/// queue: an event queued for a guest that never read it is not delivered to the next boot.
#[test]
fn a_platform_reset_clears_the_controller_and_the_input_queue() {
    let mut board = load_firmware_image(&test_image(&[0xf4], &[]), &xhci_config()).unwrap();
    let mut driver = Driver::start(&mut board);
    driver.address_device(&mut board, 1);
    let xhci = board.xhci().unwrap();
    xhci.push_input(InputEvent::Key {
        usage: 4,
        pressed: true,
    })
    .unwrap();
    assert!(xhci.wakeup_pending(), "queued input wakes the loop");
    board.platform_reset(PlatformResetKind::Warm).unwrap();
    assert!(!xhci.wakeup_pending());
    assert!(!xhci.service_pending());
    write(&mut board, cfg(4), 0x6);
    assert_eq!(read(&mut board, bar(0x24)), 1, "USBSTS: halted again");
    // The new boot's driver gets the two connect events and an idle keyboard: no stale report.
    let mut driver = Driver::start(&mut board);
    let slot = driver.address_device(&mut board, 1);
    driver.enable_interrupt_in(
        &mut board,
        1,
        slot,
        (KEYBOARD_RING, KEYBOARD_BUFFERS),
        (2, 8),
    );
    let mut ring_doorbell = |board: &mut LoadedFirmwareBoard| {
        write(board, bar(0x800 + 4 * u64::from(slot)), 3);
        service(board);
    };
    ring_doorbell(&mut board);
    assert_eq!(
        get(&mut board, KEYBOARD_BUFFERS, 8),
        [0; 8],
        "no report from before the reset"
    );
    assert_eq!(board.hid_devices().unwrap().keyboard.queued_reports(), 0);
}

// ---- The parallel mode (plan I-1, part 2): one thread per vCPU. ----

/// The board of [`board`] in the parallel execution mode with the guests installed.
fn parallel_board(xhci: bool, programs: [&[u8]; 2]) -> LoadedFirmwareBoard {
    let mut board = board(xhci);
    install_guest(&mut board, programs);
    board.set_execution_mode(crate::ExecutionMode::Parallel);
    board
}

fn run_parallel(
    board: &mut LoadedFirmwareBoard,
    budget: u64,
) -> crate::parallel_run::ParallelReport {
    crate::firmware_board::windows_quantum::run_windows_parallel(board, budget, None)
        .unwrap()
        .0
}

/// An idle controller is invisible to a parallel run as well: the guest retires its budget, the
/// controller stays untouched, and nothing is pending anywhere.
#[test]
fn an_idle_controller_leaves_the_parallel_run_alone() {
    for xhci in [false, true] {
        let program = guest(&[]);
        let mut board = parallel_board(xhci, [&program, &program]);
        let report = run_parallel(&mut board, 200_000);
        assert_eq!(
            report.cpus.iter().map(|cpu| cpu.retired).sum::<u64>(),
            200_000
        );
        assert_eq!(dword_at(&board, FLAG), 1, "xhci {xhci}: both guests ran");
        if xhci {
            let handle = board.xhci().unwrap();
            assert!(!handle.wakeup_pending() && !handle.service_pending());
            assert!(!handle.sample_pci_interrupts());
        }
    }
}

/// A guest store to a doorbell is served by the thread of whichever vCPU wrote it, and the
/// command completes in the event ring while both threads keep running.
#[test]
fn a_bar0_write_in_the_parallel_run_is_served_by_the_writing_vcpu() {
    for cpu in 0..2 {
        let (mut board, driver) = started();
        put_command(&mut board, 0, [0, 0, 0, (9 << 10) | 1]);
        let ringer = guest(&[(0, 0)]);
        let idle = guest(&[]);
        install_guest(
            &mut board,
            if cpu == 0 {
                [&ringer, &idle]
            } else {
                [&idle, &ringer]
            },
        );
        board.set_execution_mode(crate::ExecutionMode::Parallel);
        run_parallel(&mut board, 100_000);
        let xhci = board.xhci().unwrap();
        assert!(!xhci.wakeup_pending(), "vCPU {cpu}");
        let events = events_from(&board, driver.event as u32);
        assert_eq!(events.len(), 1, "vCPU {cpu}");
        assert_eq!(events[0][3] >> 10 & 0x3F, TRB_COMMAND_COMPLETION_EVENT);
        assert_eq!(events[0][2] >> 24, 1, "Success");
        assert_eq!(events[0][3] >> 24, 1, "slot 1 was enabled");
    }
}

/// Host input pushed from another thread while both vCPU threads execute (the race of the input
/// path): the host slices the run as a runner does, a thread of the host pushes the keyboard and
/// pointer events with small random pauses, and after the last slice every report is in the
/// buffer the TRBs name, in order, the Transfer Events are in the ring, the handler of the vCPU
/// the IOAPIC route names took the interrupts, and no level or vector is left. Repeated: the
/// outcome must not depend on who gets to run when.
#[test]
fn input_pushed_while_the_vcpu_threads_run_is_delivered_exactly_once() {
    let repeats: usize = std::env::var("OD_XHCI_PARALLEL_REPEATS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(24);
    for round in 0..repeats {
        let target = round % 2;
        let ringer = round / 2 % 2;
        let (mut board, mut driver) = started();
        let devices = enumerate(&mut board, &mut driver);
        route(&mut board, target as u32);
        patch(
            &mut board,
            DEQUEUE,
            &(EVENT_RING + 16 * driver.event).to_le_bytes(),
        );
        let ring = guest(&[(devices.keyboard_slot, 3), (devices.pointer_slot, 3)]);
        let idle = guest(&[]);
        install_guest(
            &mut board,
            if ringer == 0 {
                [&ring, &idle]
            } else {
                [&idle, &ring]
            },
        );
        board.set_execution_mode(crate::ExecutionMode::Parallel);
        let first_transfer = events_from(&board, 0).len() as u32;
        let xhci = board.xhci().unwrap();
        let pushed = std::sync::atomic::AtomicBool::new(false);
        // Odd while a slice runs (a counter, so that "the same slice" can be told).
        let slice_clock = std::sync::atomic::AtomicU64::new(0);
        let landed_in_slice = std::sync::atomic::AtomicU32::new(0);
        let batches: [&[InputEvent]; 5] = [
            &[InputEvent::Key {
                usage: 4,
                pressed: true,
            }],
            &[InputEvent::Key {
                usage: 4,
                pressed: false,
            }],
            &[InputEvent::PointerAbs { x: 16384, y: 8192 }],
            &[InputEvent::Buttons { mask: 1 }],
            &[InputEvent::Wheel { delta: -1 }],
        ];
        std::thread::scope(|scope| {
            scope.spawn(|| {
                for (index, batch) in batches.iter().enumerate() {
                    // Pauses from nothing to a few hundred microseconds, different per round.
                    let pause = (round * 37 + index * 101) % 400;
                    std::thread::sleep(std::time::Duration::from_micros(pause as u64));
                    if index == 0 {
                        // The first push is made by synchronization, not by luck, inside a
                        // running slice (a slice is thousands of times longer than a push).
                        while slice_clock.load(SeqCst) % 2 == 0 {
                            std::thread::yield_now();
                        }
                    }
                    let slice = slice_clock.load(SeqCst);
                    xhci.push_input_batch(batch).unwrap();
                    if slice % 2 == 1 && slice_clock.load(SeqCst) == slice {
                        landed_in_slice.fetch_add(1, SeqCst);
                    }
                }
                pushed.store(true, SeqCst);
            });
            let mut slices = 0;
            loop {
                slice_clock.fetch_add(1, SeqCst);
                run_parallel(&mut board, 50_000);
                slice_clock.fetch_add(1, SeqCst);
                slices += 1;
                let drained = !xhci.wakeup_pending()
                    && board.hid_devices().is_some_and(|hid| {
                        hid.keyboard.queued_reports() == 0 && hid.pointer.queued_reports() == 0
                    });
                if pushed.load(std::sync::atomic::Ordering::SeqCst) && drained {
                    break;
                }
                assert!(slices < 4000, "round {round}: input never drained");
            }
        });
        let label = format!("round {round}: ringer vCPU {ringer}, INTx to vCPU {target}");
        // A last slice lets the handler of the last interrupt finish.
        run_parallel(&mut board, 50_000);
        for (index, expected) in KEYBOARD_REPORTS.iter().enumerate() {
            assert_eq!(
                read_ram(&board, KEYBOARD_BUFFERS + 0x100 * index as u64, 8),
                expected,
                "keyboard report {index}, {label}"
            );
        }
        for (index, expected) in POINTER_REPORTS.iter().enumerate() {
            assert_eq!(
                read_ram(&board, POINTER_BUFFERS + 0x100 * index as u64, 6),
                expected,
                "pointer report {index}, {label}"
            );
        }
        let transfers = events_from(&board, first_transfer)
            .into_iter()
            .filter(|dw| dw[3] >> 10 & 0x3F == TRB_TRANSFER_EVENT)
            .count();
        assert_eq!(transfers, 5, "{label}");
        let taken = |cpu: u64| dword_at(&board, COUNTER_0 + 4 * cpu);
        assert!(
            taken(target as u64) >= 1,
            "the routed vCPU took an interrupt, {label}"
        );
        assert_eq!(
            taken(1 - target as u64),
            0,
            "the other vCPU takes none, {label}"
        );
        assert!(!xhci.sample_pci_interrupts(), "INTx lowered, {label}");
        for cpu in 0..2 {
            assert_eq!(
                board.lapic.for_cpu(cpu).unwrap().pending(),
                None,
                "no vector left pending on vCPU {cpu}, {label}"
            );
        }
        assert_eq!(xhci.ignored_doorbells(), 0, "{label}");
        // The handler consumed every event: its software dequeue pointer is past the last one.
        let all_events = events_from(&board, 0).len() as u64;
        assert_eq!(
            u64::from(dword_at(&board, DEQUEUE)),
            EVENT_RING + 16 * all_events,
            "DEQUEUE reached the last event, {label}"
        );
        // No interrupt storm: the handler was entered at most once per IP episode.
        assert!(
            u64::from(taken(target as u64)) <= xhci.ip_episodes(),
            "handler entries {} > IP episodes {}, {label}",
            taken(target as u64),
            xhci.ip_episodes()
        );
        assert!(
            landed_in_slice.load(SeqCst) >= 1,
            "no push landed inside a running slice, {label}"
        );
    }
}

// ---- Review follow-ups: the hot path, the level, sleeping vCPUs, held lines. ----

/// `guest`, but the vCPU then sleeps (`sti; hlt`) instead of spinning, and a one-shot Local APIC
/// timer of `timer` counts is armed first when given (the only wake that is not the xHCI).
fn sleeper(doorbells: &[(u32, u32)], timer: Option<u32>) -> Vec<u8> {
    let mut code = fixture::enable_lapic();
    if let Some(count) = timer {
        code.extend(fixture::mov_eax(u32::from(TIMER_VECTOR)));
        code.extend(fixture::store_eax(0x320));
        code.extend(fixture::mov_eax(count));
        code.extend(fixture::store_eax(0x380));
    }
    code.extend(fixture::mov_ebx(bar_base()));
    for (slot, target) in doorbells {
        code.extend(fixture::mov_eax(*target));
        code.extend(fixture::store_eax(0x800 + 4 * slot));
    }
    code.extend(fixture::mov_ebx(FLAG as u32));
    code.extend(fixture::mov_eax(1));
    code.extend(fixture::store_eax(0));
    code.extend(SLEEP);
    code
}

#[derive(Clone, Copy, Debug)]
enum Mode {
    Interleaved,
    Parallel,
}

/// One slice of a run of `mode` (the board must be in that execution mode).
fn run_slice(board: &mut LoadedFirmwareBoard, mode: Mode, budget: u64) {
    match mode {
        Mode::Interleaved => {
            run_windows_interleaved_with_hook(board, budget, None).unwrap();
        }
        Mode::Parallel => {
            run_parallel(board, budget);
        }
    }
}

fn prepare(board: &mut LoadedFirmwareBoard, mode: Mode) {
    if matches!(mode, Mode::Parallel) {
        board.set_execution_mode(crate::ExecutionMode::Parallel);
    }
}

/// While another thread holds the controller, `publish_now` (the chain's sampling) gives up and
/// publishes nothing, but `publish_waiting` (what a quantum does after it served the controller)
/// waits for it and presents the level: the line is never left at the old level because a peer
/// happened to hold the controller at that moment.
#[test]
fn a_quantum_presents_the_level_even_when_a_peer_holds_the_controller() {
    for target in 0..2usize {
        let (mut board, mut driver) = started();
        let devices = enumerate(&mut board, &mut driver);
        route(&mut board, target as u32);
        install_guest(&mut board, [&guest(&[]), &guest(&[])]);
        // Both Local APICs enabled by their guests' first instructions.
        quantum(&mut board, 0, 10);
        quantum(&mut board, 1, 10);
        // A report is made and its Transfer Event written: the level is high at the controller.
        write(
            &mut board,
            bar(0x800 + 4 * u64::from(devices.keyboard_slot)),
            3,
        );
        let xhci = board.xhci().unwrap();
        xhci.push_input(InputEvent::Key {
            usage: 4,
            pressed: true,
        })
        .unwrap();
        service(&mut board);
        assert!(xhci.sample_pci_interrupts());
        let line = board.xhci_intx.clone().unwrap();
        let apic = board.lapic.for_cpu(target).unwrap();
        assert_eq!(apic.pending(), None);
        {
            let _held = xhci.lock_state_for_test();
            assert!(!line.publish_now(), "a busy controller is not waited for");
        }
        assert_eq!(apic.pending(), None, "nothing was published");
        // The holder takes the controller and says so; the main thread presents only after that
        // and the holder lets go only after the main thread is about to present. What is checked
        // is the order of events (the holder released before `publish_waiting` returned), not a
        // duration.
        let (locked_tx, locked_rx) = std::sync::mpsc::channel();
        let about_to_present = std::sync::atomic::AtomicBool::new(false);
        let released = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            let holder = scope.spawn(|| {
                let held = xhci.lock_state_for_test();
                locked_tx.send(()).unwrap();
                while !about_to_present.load(SeqCst) {
                    std::thread::yield_now();
                }
                // Not a condition of the check: gives the main thread time to block on the lock.
                std::thread::sleep(std::time::Duration::from_millis(5));
                released.store(true, SeqCst);
                drop(held);
            });
            locked_rx.recv().unwrap();
            about_to_present.store(true, SeqCst);
            line.publish_waiting();
            assert!(
                released.load(SeqCst),
                "the presentation returned before the holder released the controller"
            );
            holder.join().unwrap();
        });
        assert_eq!(
            apic.pending(),
            Some(VECTOR),
            "the level reached the Local APIC of vCPU {target}"
        );
    }
}

/// A vCPU whose own register write dropped the level presents it although another thread served
/// the controller in between (the server only samples without waiting): `service_xhci` presents
/// whenever the level may have changed, not only after it served.
#[test]
fn a_quantum_presents_a_level_a_peer_already_served() {
    for target in 0..2usize {
        let (mut board, mut driver) = started();
        let devices = enumerate(&mut board, &mut driver);
        route(&mut board, target as u32);
        install_guest(&mut board, [&guest(&[]), &guest(&[])]);
        quantum(&mut board, 0, 10);
        quantum(&mut board, 1, 10);
        write(
            &mut board,
            bar(0x800 + 4 * u64::from(devices.keyboard_slot)),
            3,
        );
        let xhci = board.xhci().unwrap();
        xhci.push_input(InputEvent::Key {
            usage: 4,
            pressed: true,
        })
        .unwrap();
        service(&mut board);
        let line = board.xhci_intx.clone().unwrap();
        assert!(line.publish_now());
        assert!(line.accepted(), "the level is high in the IOAPIC");
        // The guest clears IP (its write drops the level and kicks the controller) ...
        write(&mut board, bar(0x1020), 3);
        // ... and a peer's quantum serves the controller before this vCPU's own does.
        service(&mut board);
        assert!(!xhci.service_due(), "nothing is left to serve");
        assert!(line.accepted(), "nobody presented the low level yet");
        assert!(xhci.level_may_have_changed());
        // The AP's quantum: the board's interrupt chain is the BSP's own and would present the
        // level by itself.
        quantum(&mut board, 1, 10);
        assert!(!line.accepted(), "the quantum presented the dropped level");
        assert!(!xhci.level_may_have_changed());
    }
}

/// Stop Endpoint ends the driver's readiness, and the doorbell that restarts the endpoint
/// restores it (the endpoint is Running again, the device configured).
#[test]
fn hid_endpoints_configured_comes_back_after_stop_endpoint_and_a_doorbell() {
    let (mut board, mut driver) = started();
    let slot = driver.address_device(&mut board, 1);
    driver.enable_interrupt_in(
        &mut board,
        1,
        slot,
        (KEYBOARD_RING, KEYBOARD_BUFFERS),
        (4, 8),
    );
    let xhci = board.xhci().unwrap();
    assert!(xhci.hid_endpoints_configured());
    // Stop Endpoint, DCI 3 (command type 15).
    driver.command(&mut board, [0, 0, 0, (15 << 10) | (3 << 16) | (slot << 24)]);
    assert!(
        !xhci.hid_endpoints_configured(),
        "a stopped endpoint is not ready"
    );
    // The driver rings the endpoint again.
    write(&mut board, bar(0x800 + 4 * u64::from(slot)), 3);
    service(&mut board);
    assert!(
        xhci.hid_endpoints_configured(),
        "Running again after the doorbell"
    );
}

/// The 3 ways the controller drops a held line (INTE, HCRST, Command.INTx Disable) and the board
/// reset: the guest's handler only ends the interrupt (IP stays up), so the line stays asserted
/// and the vCPU takes the interrupt again and again; the host then lowers the level, and after
/// at most the interrupt already in flight the handler runs no more.
fn held_level_drops(mode: Mode, how: &str) {
    let (mut board, mut driver) = started();
    let devices = enumerate(&mut board, &mut driver);
    let target = 1usize;
    route(&mut board, target as u32);
    let ring = guest(&[(devices.keyboard_slot, 3)]);
    install_guest_with(
        &mut board,
        [&guest(&[]), &ring],
        &handler_with(false, false),
    );
    prepare(&mut board, mode);
    let xhci = board.xhci().unwrap();
    let taken = |board: &LoadedFirmwareBoard| dword_at(board, COUNTER_0 + 4 * target as u64);
    // The guest rings the doorbell; the key press makes the Transfer Event and the level.
    run_slice(&mut board, mode, 20_000);
    xhci.push_input(InputEvent::Key {
        usage: 4,
        pressed: true,
    })
    .unwrap();
    for _ in 0..4 {
        run_slice(&mut board, mode, 20_000);
    }
    assert!(xhci.sample_pci_interrupts(), "{how}: the line is held high");
    let before = taken(&board);
    assert!(
        before >= 3,
        "{how}: a held line interrupts again and again ({before})"
    );
    match how {
        "INTE" => write(&mut board, bar(0x20), 0x1),
        "HCRST" => write(&mut board, bar(0x20), 0x2),
        "INTx Disable" => write(&mut board, cfg(4), 0x6 | (1 << 10)),
        // What the board reset does to the controller (the board's own `platform_reset` is the
        // firmware profile's; the SMP fixture here is the Linux-profile board).
        "board reset" => xhci.platform_reset(),
        other => panic!("{other}"),
    }
    assert!(
        !xhci.sample_pci_interrupts(),
        "{how}: the controller's level is low"
    );
    // The interrupt in flight (if any) may still be taken; after that, no more.
    run_slice(&mut board, mode, 20_000);
    let settled = taken(&board);
    assert!(
        settled <= before + 2,
        "{how}: at most the one in flight ({before} -> {settled})"
    );
    for _ in 0..3 {
        run_slice(&mut board, mode, 20_000);
    }
    assert_eq!(taken(&board), settled, "{how}: the storm is over");
    assert!(!xhci.sample_pci_interrupts(), "{how}");
    for cpu in 0..2 {
        assert_eq!(
            board.lapic.for_cpu(cpu).unwrap().pending(),
            None,
            "{how}, vCPU {cpu}"
        );
    }
}

#[test]
fn a_held_level_drops_with_each_way_the_controller_lowers_it_in_the_interleaved_run() {
    for how in ["INTE", "HCRST", "INTx Disable", "board reset"] {
        held_level_drops(Mode::Interleaved, how);
    }
}

#[test]
fn a_held_level_drops_with_each_way_the_controller_lowers_it_in_the_parallel_run() {
    for how in ["INTE", "HCRST", "INTx Disable", "board reset"] {
        held_level_drops(Mode::Parallel, how);
    }
}

/// With every vCPU asleep (`sti; hlt`) and a one-shot timer far away, host input pushed while the
/// machine idles (from the quantum hook of the interleaved scheduler, from the frame callback of
/// the idle episode of the parallel one) is served at once: the vCPU the IOAPIC route names takes
/// the xHCI interrupt long before the timer fires, in both modes.
fn sleeping_vcpus_wake_for_input(mode: Mode, target: usize) {
    const TIMER_COUNT: u32 = 50_000_000;
    let (mut board, mut driver) = started();
    let devices = enumerate(&mut board, &mut driver);
    route(&mut board, target as u32);
    patch(
        &mut board,
        DEQUEUE,
        &(EVENT_RING + 16 * driver.event).to_le_bytes(),
    );
    let ringer = sleeper(&[(devices.keyboard_slot, 3)], Some(TIMER_COUNT));
    let idle = sleeper(&[], Some(TIMER_COUNT));
    install_guest_with(&mut board, [&ringer, &idle], &handler_with(true, true));
    prepare(&mut board, mode);
    let xhci = board.xhci().unwrap();
    let batch = [InputEvent::Key {
        usage: 4,
        pressed: true,
    }];
    let pushed = std::sync::atomic::AtomicBool::new(false);
    match mode {
        Mode::Interleaved => {
            let mut hook = |board: &LoadedFirmwareBoard, _progress: crate::QuantumProgress| {
                let asleep = (0..2)
                    .all(|cpu| board.vcpu(cpu).unwrap().activity() == od_isa::CpuActivity::Halted);
                if asleep && dword_at(board, FLAG) == 1 && !pushed.swap(true, SeqCst) {
                    xhci.push_input_batch(&batch).unwrap();
                }
            };
            run_windows_interleaved_with_hook(&mut board, 100_000, Some(&mut hook)).unwrap();
        }
        Mode::Parallel => {
            let callback = |now: u64,
                            _retired: u64,
                            bus: &crate::MachineBus,
                            _display: &crate::DisplayHandle| {
                let mut flag = [0u8; 4];
                bus.physical_memory()
                    .load_bytes(GuestPhysicalAddress::new(FLAG), &mut flag)
                    .unwrap();
                if now >= 1_000 && u32::from_le_bytes(flag) == 1 && !pushed.swap(true, SeqCst) {
                    xhci.push_input_batch(&batch).unwrap();
                }
            };
            let frames = crate::ParallelFrameObserver::new(1_000, &callback).unwrap();
            crate::firmware_board::windows_quantum::run_windows_parallel(
                &mut board,
                100_000,
                Some(&frames),
            )
            .unwrap();
        }
    }
    let label = format!("{mode:?}, INTx to vCPU {target}");
    assert!(
        pushed.load(SeqCst),
        "{label}: the input was queued while the machine slept"
    );
    assert_eq!(
        read_ram(&board, KEYBOARD_BUFFERS, 8),
        KEYBOARD_REPORTS[0],
        "{label}: the report reached the buffer"
    );
    assert_eq!(
        dword_at(&board, COUNTER_0 + 4 * target as u64),
        1,
        "{label}"
    );
    assert_eq!(
        dword_at(&board, COUNTER_0 + 4 * (1 - target) as u64),
        0,
        "{label}"
    );
    let (xhci_at, timer_at) = (dword_at(&board, XHCI_STAMP), dword_at(&board, TIMER_STAMP));
    assert_ne!(timer_at, 0, "{label}: the timer fired in the end");
    assert!(
        xhci_at != 0 && xhci_at < timer_at,
        "{label}: the xHCI interrupt came before the timer ({xhci_at} < {timer_at}), not with it"
    );
    assert!(!xhci.sample_pci_interrupts(), "{label}");
}

#[test]
fn sleeping_vcpus_wake_for_input_in_the_interleaved_run() {
    for target in 0..2 {
        sleeping_vcpus_wake_for_input(Mode::Interleaved, target);
    }
}

#[test]
fn sleeping_vcpus_wake_for_input_in_the_parallel_run() {
    for target in 0..2 {
        sleeping_vcpus_wake_for_input(Mode::Parallel, target);
    }
}

/// A port reset that completes while every vCPU sleeps: the idle jump goes to its end, the
/// controller writes the Port Status Change Event, and the vCPU the route names takes the
/// interrupt (the enumeration of `usbxhci` waits on exactly this).
fn port_reset_completes_while_vcpus_sleep(mode: Mode, target: usize) {
    let (mut board, mut driver) = started();
    enumerate(&mut board, &mut driver);
    route(&mut board, target as u32);
    patch(
        &mut board,
        DEQUEUE,
        &(EVENT_RING + 16 * driver.event).to_le_bytes(),
    );
    let first_event = events_from(&board, 0).len() as u32;
    install_guest(&mut board, [&sleeper(&[], None), &sleeper(&[], None)]);
    prepare(&mut board, mode);
    let portsc = bar(0x420 + 0x10);
    let started_at = board.clock().now_ns();
    write(&mut board, portsc, (1 << 17) | (1 << 21)); // acknowledge the earlier changes
    write(&mut board, portsc, 1 << 4); // PR
    assert_eq!(read(&mut board, portsc) & 0x12, 0x10, "the reset runs");
    let xhci = board.xhci().unwrap();
    assert!(xhci.port_deadline_ns().is_some());
    run_slice(&mut board, mode, 100_000);
    let label = format!("{mode:?}, INTx to vCPU {target}");
    assert!(
        xhci.port_deadline_ns().is_none(),
        "{label}: the reset ended"
    );
    assert_eq!(
        read(&mut board, portsc) & 0x12,
        0x2,
        "{label}: PED, reset done"
    );
    assert!(
        board.clock().now_ns() >= started_at + crate::xhci::XHCI_USB_PORT_RESET_NS,
        "{label}: virtual time reached the end of the reset"
    );
    let events = events_from(&board, first_event);
    assert!(
        events.iter().any(|dw| dw[3] >> 10 & 0x3F == 34),
        "{label}: a Port Status Change Event was written: {events:x?}"
    );
    assert_eq!(
        dword_at(&board, COUNTER_0 + 4 * target as u64),
        1,
        "{label}"
    );
    assert_eq!(dword_at(&board, EMPTY_VISITS), 0, "{label}");
    assert!(!xhci.sample_pci_interrupts(), "{label}");
}

#[test]
fn a_port_reset_completes_while_the_vcpus_sleep_in_both_modes() {
    for mode in [Mode::Interleaved, Mode::Parallel] {
        for target in 0..2 {
            port_reset_completes_while_vcpus_sleep(mode, target);
        }
    }
}

/// The steady state of a loaded HID driver (a TD standing on both Interrupt IN endpoints, no
/// input): the controller is not served again, no guest RAM is scanned, and a run is the same run
/// twice (the counters of every turn and the end time are identical).
#[test]
fn polling_interrupt_in_endpoints_are_not_work_and_the_run_is_deterministic() {
    let run = || {
        let (mut board, mut driver) = started();
        let devices = enumerate(&mut board, &mut driver);
        let ring = guest(&[(devices.keyboard_slot, 3), (devices.pointer_slot, 3)]);
        install_guest(&mut board, [&ring, &guest(&[])]);
        let xhci = board.xhci().unwrap();
        let (_, _, first, ..) =
            run_windows_interleaved_with_hook(&mut board, 20_000, None).unwrap();
        assert!(first > 0);
        assert!(!xhci.wakeup_pending() && !xhci.service_pending());
        assert!(!xhci.service_due(), "the polling endpoints are not work");
        let accesses = xhci.ram_accesses();
        let (finished, counters, retired, ..) =
            run_windows_interleaved_with_hook(&mut board, 200_000, None).unwrap();
        assert_eq!(
            xhci.ram_accesses(),
            accesses,
            "no guest RAM was scanned in steady state"
        );
        let per_cpu: Vec<_> = counters
            .iter()
            .map(|c| (c.turns, c.steps, c.retired))
            .collect();
        (finished, per_cpu, retired, board.clock().now_ns())
    };
    assert_eq!(run(), run());
}

/// `hid_endpoints_configured` (the runner's "the driver is ready for input"): false until the
/// guest has configured a HID Interrupt IN endpoint, true after, and false again after a port
/// reset, a Disable Slot, HCRST and the board reset.
#[test]
fn hid_endpoints_configured_follows_the_guest_driver() {
    let ready = |board: &LoadedFirmwareBoard| board.xhci().unwrap().hid_endpoints_configured();
    let fresh = || {
        let (mut board, mut driver) = started();
        assert!(!ready(&board), "a started controller has no driver yet");
        let slot = driver.address_device(&mut board, 1);
        assert!(!ready(&board), "an addressed device is not configured");
        driver.enable_interrupt_in(
            &mut board,
            1,
            slot,
            (KEYBOARD_RING, KEYBOARD_BUFFERS),
            (4, 8),
        );
        assert!(ready(&board), "after Configure Endpoint");
        (board, driver, slot)
    };
    // Port reset: the device returns to the Default state.
    let (mut board, ..) = fresh();
    write(&mut board, bar(0x420), 1 << 4);
    board.advance_time_ns(50_000_000).unwrap();
    service(&mut board);
    assert!(!ready(&board), "after a port reset");
    // Disable Slot (command type 10).
    let (mut board, mut driver, slot) = fresh();
    driver.command(&mut board, [0, 0, 0, (10 << 10) | (slot << 24)]);
    assert!(!ready(&board), "after Disable Slot");
    // HCRST.
    let (mut board, ..) = fresh();
    write(&mut board, bar(0x20), 0x2);
    assert!(!ready(&board), "after HCRST");
    // Board reset.
    let (board, ..) = fresh();
    board.xhci().unwrap().platform_reset();
    assert!(!ready(&board), "after the board reset");
}

/// Measurement, not a check (AGENTS.md: performance decisions rest on measurements): the
/// two-vCPU hot loop with the idle controller (`OD_XHCI_BENCH=1`), without it (`=0`) and with a
/// configured one (`=2`: both HID devices enumerated, a TD standing on both Interrupt IN
/// endpoints, no input), in the
/// interleaved scheduler or, with `OD_XHCI_BENCH_MODE=parallel`, on one thread per vCPU, for
/// `OD_XHCI_BENCH_BUDGET` guest instructions (default 20 million). Run with
/// `cargo test --release -p od-machine --lib -- --ignored --nocapture xhci_hot_loop_bench`.
#[test]
#[ignore = "measurement"]
fn xhci_hot_loop_bench() {
    let level = std::env::var("OD_XHCI_BENCH")
        .ok()
        .and_then(|value| value.parse::<u8>().ok())
        .unwrap_or(0);
    let xhci = level > 0;
    let parallel = std::env::var("OD_XHCI_BENCH_MODE").is_ok_and(|value| value == "parallel");
    let budget = std::env::var("OD_XHCI_BENCH_BUDGET")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(20_000_000u64);
    let mut board = if level == 2 {
        let (mut board, mut driver) = started();
        let devices = enumerate(&mut board, &mut driver);
        let ring = guest(&[(devices.keyboard_slot, 3), (devices.pointer_slot, 3)]);
        install_guest(&mut board, [&ring, &guest(&[])]);
        board
    } else {
        let program = guest(&[]);
        let mut board = board(xhci);
        install_guest(&mut board, [&program, &program]);
        board
    };
    let start = std::time::Instant::now();
    let retired = if parallel {
        board.set_execution_mode(crate::ExecutionMode::Parallel);
        run_parallel(&mut board, budget)
            .cpus
            .iter()
            .map(|cpu| cpu.retired)
            .sum()
    } else {
        run_windows_interleaved_with_hook(&mut board, budget, None)
            .unwrap()
            .2
    };
    let elapsed = start.elapsed();
    println!(
        "BENCH mode={} xhci={level} retired={retired} ns={} ns_per_instr={:.3}",
        if parallel { "parallel" } else { "interleaved" },
        elapsed.as_nanos(),
        elapsed.as_nanos() as f64 / retired as f64
    );
}
