//! Per-vCPU Windows CPL0 quantum on the shared firmware-board services.
#![cfg_attr(not(test), allow(dead_code))]

use super::vcpu_quantum::run_shared_set_quantum;
use crate::FirmwareBoardError;
use crate::irq_source::Cr8TprLink;
use crate::linux_direct::UnifiedGuest;
use crate::linux_direct::profile::{LinuxCpl0Profile, LinuxVcpuCells};
use crate::parallel_run::QuantumCall;
use crate::smp_scheduler::{
    BoardSmpHost, Executed, Finished, QuantumPolicy, RunFailure, SmpScheduler, StopRequest,
    VcpuCounters,
};
use std::cell::{Cell, RefCell};
use std::ffi::OsStr;
use std::sync::Mutex;
use std::time::Duration;

fn windows_parallel_spin_duration(value: Option<&OsStr>) -> Result<Duration, FirmwareBoardError> {
    let micros = match value.and_then(OsStr::to_str) {
        None if value.is_none() => {
            return Ok(crate::parallel_run::ParallelConfig::default().spin_duration);
        }
        Some("0") => 0,
        Some("20") => 20,
        Some("50") => 50,
        Some("200") => 200,
        _ => {
            return Err(FirmwareBoardError::Config(
                "OD_WINDOWS_2P_SPIN_US must be one of 0, 20, 50, 200",
            ));
        }
    };
    Ok(Duration::from_micros(micros))
}

/// The `2P` override name is historical; it applies to every parallel Windows launch.
fn windows_parallel_quantum(
    count: usize,
    value: Option<&OsStr>,
) -> Result<u64, FirmwareBoardError> {
    match value.and_then(OsStr::to_str) {
        None if value.is_none() => Ok(if count == 4 { 65_536 } else { 4096 }),
        Some("4096") => Ok(4096),
        Some("65536") => Ok(65536),
        _ => Err(FirmwareBoardError::Config(
            "OD_WINDOWS_2P_QUANTUM must be one of 4096, 65536",
        )),
    }
}

/// Thread-local observations are protected separately so a quantum never serializes its peers.
#[derive(Default)]
pub(crate) struct WindowsParallelObservation {
    pub(crate) cpl3_retired: u64,
    pub(crate) smp: WindowsSmpObservations,
}

/// Per-worker state of one parallel Windows run: the observation of this vCPU and the vCPU
/// quantum context that persists across its quanta.
struct WindowsVcpuParallelState {
    observation: WindowsParallelObservation,
    context: WindowsVcpuContext,
}

fn parallel_observation(page_fault_signature: Option<&[u8]>) -> WindowsParallelObservation {
    WindowsParallelObservation {
        smp: WindowsSmpObservations {
            page_fault_signature: page_fault_signature.map(<[u8]>::to_vec),
            ..WindowsSmpObservations::default()
        },
        ..WindowsParallelObservation::default()
    }
}

thread_local! {
    /// State of the current worker thread of a parallel Windows run. `run_threads` gives each
    /// vCPU its own scoped thread, and `on_thread_exit` takes the observation out before that
    /// thread ends, so the hot quantum path needs no shared lock and no per-quantum allocation.
    static WINDOWS_PARALLEL_STATE: RefCell<Option<WindowsVcpuParallelState>> = const { RefCell::new(None) };
}

pub(crate) fn run_windows_parallel(
    board: &mut crate::LoadedFirmwareBoard,
    budget: u64,
    frame_observer: Option<&crate::ParallelFrameObserver<'_>>,
) -> Result<
    (
        crate::parallel_run::ParallelReport,
        Vec<WindowsParallelObservation>,
    ),
    FirmwareBoardError,
> {
    run_windows_parallel_with_msr_unknown_as_stop(board, budget, frame_observer, true, None)
}

/// [`run_windows_parallel`] with the unknown-MSR policy of the Windows MSR file (`false`: the
/// architectural `#GP(0)`, the unified loop's `--msr-unknown gp`, ISSUE-836).
pub(crate) fn run_windows_parallel_with_msr_unknown_as_stop(
    board: &mut crate::LoadedFirmwareBoard,
    budget: u64,
    frame_observer: Option<&crate::ParallelFrameObserver<'_>>,
    msr_windows_unknown_as_stop: bool,
    page_fault_signature: Option<&[u8]>,
) -> Result<
    (
        crate::parallel_run::ParallelReport,
        Vec<WindowsParallelObservation>,
    ),
    FirmwareBoardError,
> {
    use crate::parallel_run::{
        NmiPaging, ParallelConfig, QuantumCall, ThreadRunOptions, run_threads_rooted,
    };
    if board.cr0_journal().is_some() {
        return Err(FirmwareBoardError::Config(
            "parallel Windows does not support the CR0 journal",
        ));
    }
    let spin_duration =
        windows_parallel_spin_duration(std::env::var_os("OD_WINDOWS_2P_SPIN_US").as_deref())?;
    let quantum_size = windows_parallel_quantum(
        board.vcpu_count(),
        std::env::var_os("OD_WINDOWS_2P_QUANTUM").as_deref(),
    )?;
    let shared = WindowsShared::interleaved_with_msr_unknown_as_stop(
        board.efer(),
        board.vcpu_count(),
        msr_windows_unknown_as_stop,
    );
    let observed: Vec<Mutex<Option<WindowsParallelObservation>>> =
        (0..board.vcpu_count()).map(|_| Mutex::new(None)).collect();
    let quantum = |call: QuantumCall<'_, '_>| {
        WINDOWS_PARALLEL_STATE.with(|slot| {
            let mut slot = slot.borrow_mut();
            let state = slot.get_or_insert_with(|| WindowsVcpuParallelState {
                observation: parallel_observation(page_fault_signature),
                context: WindowsVcpuContext::new(),
            });
            run_windows_vcpu_quantum_with_context(
                call,
                &shared,
                &mut state.context,
                &mut state.observation.cpl3_retired,
                None,
                &mut state.observation.smp,
                None,
            )
        })
    };
    let on_thread_exit = |cpu: usize| {
        WINDOWS_PARALLEL_STATE.with(|slot| {
            if let Some(state) = slot.borrow_mut().take() {
                *observed[cpu].lock().expect("Windows vCPU observation") = Some(state.observation);
            }
        });
    };
    let (report, finished) = run_threads_rooted(
        board,
        ParallelConfig {
            quantum: quantum_size,
            budget,
            spin_duration,
            ..ParallelConfig::default()
        },
        &quantum,
        Some(&on_thread_exit),
        ThreadRunOptions {
            source_free: true,
            windows: true,
            nmi_paging: NmiPaging::Board,
            discard_startup_port_ticks: true,
            fetch_cache: true,
            frame_observer,
            #[cfg(any(test, feature = "s8-20-nvme-fixture"))]
            nvme_scalar: false,
        },
        |control| control.wait_finished(Duration::from_secs(24 * 60 * 60)),
    )?;
    if !finished {
        return Err(FirmwareBoardError::Config("parallel Windows run timed out"));
    }
    let observed = observed
        .into_iter()
        .map(|slot| {
            slot.into_inner()
                .expect("Windows vCPU observation")
                .unwrap_or_else(|| parallel_observation(page_fault_signature))
        })
        .collect();
    Ok((report, observed))
}

#[derive(Default)]
pub(crate) struct WindowsSmpObservations {
    pub exceptions: u64,
    pub page_faults: u64,
    pub general_protection_faults: u64,
    pub irq: crate::irq_source::IrqCounters,
    pub cr3_changes: Vec<od_isa::execute::TranslationContextChange>,
    pub page_fault_signature: Option<Vec<u8>>,
    pub page_fault_signature_snapshot: Option<crate::PageFaultSignatureSnapshot>,
}

impl WindowsSmpObservations {
    fn record_page_fault_signature_snapshot(
        &mut self,
        snapshot: Option<crate::PageFaultSignatureSnapshot>,
    ) {
        if self.page_fault_signature_snapshot.is_none() {
            self.page_fault_signature_snapshot = snapshot;
        }
    }
}

/// The immutable Windows CPL0 profile shared by Windows vCPU quantum calls.
pub(crate) struct WindowsShared {
    profile: LinuxCpl0Profile,
}

impl WindowsShared {
    pub(crate) fn new(board_efer: u64) -> Self {
        Self {
            profile: LinuxCpl0Profile::new(
                UnifiedGuest::Windows.cpl0_set_members(),
                true,
                board_efer,
            )
            .with_compatibility32(UnifiedGuest::Windows.compatibility32()),
        }
    }

    pub(crate) fn interleaved(board_efer: u64, vcpu_count: usize) -> Self {
        Self::interleaved_with_msr_unknown_as_stop(board_efer, vcpu_count, true)
    }

    /// [`Self::interleaved`] with the unknown-MSR policy of the Windows MSR file (`false`: the
    /// architectural `#GP(0)`, the unified loop's `--msr-unknown gp`, ISSUE-836).
    pub(crate) fn interleaved_with_msr_unknown_as_stop(
        board_efer: u64,
        vcpu_count: usize,
        msr_windows_unknown_as_stop: bool,
    ) -> Self {
        let profile = LinuxCpl0Profile::new(
            UnifiedGuest::Windows
                .cpl0_set_members_with_msr_unknown_as_stop(msr_windows_unknown_as_stop),
            true,
            board_efer,
        )
        .with_compatibility32(UnifiedGuest::Windows.compatibility32());
        Self {
            profile: if vcpu_count > 1 {
                profile.with_windows_interleaved_tsc_write()
            } else {
                profile
            },
        }
    }
}

/// State of one vCPU kept across the quanta of a parallel Windows run: the ISA profile cells
/// (MSR/FP state) and the CR8 cell. The cells are reloaded from the vCPU only when an external
/// change (INIT, a host write while the machine is stopped) is observed, and are written back
/// after every quantum so the vCPU remains the observable copy.
pub(crate) struct WindowsVcpuContext {
    cells: Option<LinuxVcpuCells>,
    cr8: Cell<u8>,
}

impl WindowsVcpuContext {
    pub(crate) fn new() -> Self {
        Self {
            cells: None,
            cr8: Cell::new(0),
        }
    }

    fn prepare(&mut self, vcpu: &crate::vcpu::Vcpu) {
        match &self.cells {
            Some(cells) => cells.sync_from_vcpu(vcpu),
            None => self.cells = Some(LinuxVcpuCells::from_vcpu(vcpu)),
        }
    }

    fn cells(&self) -> &LinuxVcpuCells {
        self.cells.as_ref().expect("Windows vCPU context prepared")
    }

    fn write_back(&self, vcpu: &mut crate::vcpu::Vcpu) {
        self.cells().write_back(vcpu);
    }
}

/// Run one Windows CPL0 quantum for the addressed vCPU, using its own APIC, CR8 link, CPUID
/// topology, and turbo engine. Clock/device services remain the shared-board implementation used
/// by Linux threads, so each report carries only this quantum's retired and device time.
pub(crate) fn run_windows_vcpu_quantum(
    call: QuantumCall<'_, '_>,
    shared: &WindowsShared,
    cpl3_retired: &mut u64,
    cr0_journal: Option<&crate::cr0_journal::Cr0Journal>,
    observations: &mut WindowsSmpObservations,
    instruction_stop: Option<&mut dyn FnMut() -> bool>,
) -> Result<Executed, RunFailure<FirmwareBoardError>> {
    let mut context = WindowsVcpuContext::new();
    run_windows_vcpu_quantum_with_context(
        call,
        shared,
        &mut context,
        cpl3_retired,
        cr0_journal,
        observations,
        instruction_stop,
    )
}

/// [`run_windows_vcpu_quantum`] with the caller-owned context that persists between quanta.
pub(crate) fn run_windows_vcpu_quantum_with_context(
    call: QuantumCall<'_, '_>,
    shared: &WindowsShared,
    context: &mut WindowsVcpuContext,
    cpl3_retired: &mut u64,
    cr0_journal: Option<&crate::cr0_journal::Cr0Journal>,
    observations: &mut WindowsSmpObservations,
    instruction_stop: Option<&mut dyn FnMut() -> bool>,
) -> Result<Executed, RunFailure<FirmwareBoardError>> {
    let QuantumCall {
        env,
        vcpu,
        mut engine,
        cpu,
        lapic,
        source,
        gate,
        budget,
        consecutive_faults,
        stop,
        machine_stop,
        nvme_pending,
        fetch_cache,
        native_stop,
        kick_peer,
        irq_epoch,
        ..
    } = call;
    context.prepare(vcpu);
    let cells = context.cells();
    let cr8_link = Cr8TprLink::new(&context.cr8, lapic.clone());
    let cr8_link = if env.bus.execution_mode() == crate::ExecutionMode::Interleaved {
        cr8_link.with_uncached_tpr()
    } else {
        cr8_link
    };
    let pci_config = Cell::new(0);
    let set = shared
        .profile
        .bind(cells, &pci_config, |_| {})
        .with_cr8_tpr(&context.cr8);
    let mut stop_at_tsc_write = || stop() || cells.tsc_write_pending();
    let exact_irq_poll = cpu == 0
        && env.bus.physical_memory().execution_mode() == crate::ExecutionMode::Parallel
        && engine
            .as_deref()
            .is_some_and(|engine| engine.memory_order() == crate::turbo::MemoryOrder::Tso);
    // The parallel worker returns what a quantum did not use to the machine's budget.
    let short_quantum =
        env.bus.physical_memory().execution_mode() == crate::ExecutionMode::Parallel;
    let turbo = engine.as_deref_mut().map(|engine| crate::turbo::TurboHook {
        engine,
        exact_irq_poll,
        short_quantum,
        native_stop,
        kick_peer,
        tick: None,
        fast_quantum: None,
    });
    if let Some(journal) = cr0_journal {
        journal.set_exceptions_base(observations.exceptions);
        journal.set_interrupts_base(observations.irq.irqs_delivered);
    }
    let page_fault_signature = observations
        .page_fault_signature_snapshot
        .is_none()
        .then(|| observations.page_fault_signature.clone())
        .flatten();
    let mut outcome = run_shared_set_quantum(
        env,
        vcpu,
        cpu,
        lapic,
        source,
        Some(gate),
        budget,
        &mut stop_at_tsc_write,
        instruction_stop,
        &set,
        consecutive_faults,
        machine_stop,
        nvme_pending,
        fetch_cache,
        None,
        Some(&cr8_link),
        turbo,
        cr0_journal,
        irq_epoch,
        true,
        page_fault_signature.as_deref(),
        |report, irq, device_ns, _rdtsc_cpl, vcpu| {
            *cpl3_retired += report.cpl3_retired;
            observations.exceptions += report.delivered_exceptions;
            observations.page_faults += report.delivered_page_faults;
            observations.general_protection_faults += report.delivered_general_protection_faults;
            observations.irq.irqs_delivered += irq.irqs_delivered;
            observations.irq.irq_refused_masked += irq.irq_refused_masked;
            observations.irq.irq_refused_shadow += irq.irq_refused_shadow;
            observations
                .cr3_changes
                .append(&mut report.translation_context_changes);
            observations
                .record_page_fault_signature_snapshot(report.page_fault_signature_snapshot.take());
            super::vcpu_quantum::quantum_result(report, cpu, vcpu, device_ns)
        },
    );
    if let Some(detail) = engine
        .as_deref_mut()
        .and_then(crate::turbo::TurboEngine::take_revocation_wait_error)
    {
        let error = FirmwareBoardError::CodeWatchRevocationTimeout { cpu, detail };
        outcome = match outcome {
            Ok(executed) => Err(RunFailure::after(executed, error)),
            Err(failure) => Err(failure),
        };
    }
    cr8_link.flush();
    context.write_back(vcpu);
    outcome
}

/// Run the Windows vCPU quantum on the deterministic, single-stream SMP scheduler. The board's
/// memory ordering remains Interleaved; the no-op split gate is correct because only one guest
/// instruction stream can hold the gate at a time.
pub(crate) fn run_windows_interleaved(
    board: &mut crate::LoadedFirmwareBoard,
    budget: u64,
) -> Result<
    (
        Finished,
        Vec<VcpuCounters>,
        u64,
        Vec<u64>,
        Vec<Option<u64>>,
        WindowsSmpObservations,
    ),
    FirmwareBoardError,
> {
    run_windows_interleaved_with_hook(board, budget, None)
}

/// The interleaved Windows run. The `hook` runs after every accounted quantum and, under
/// [`crate::IdlePacing::Realtime`], also from the real-time idle wait (repeatedly, about once per
/// idle poll interval, with the progress of the last quantum): "one call = one quantum" is not
/// guaranteed there.
pub(crate) fn run_windows_interleaved_with_hook(
    board: &mut crate::LoadedFirmwareBoard,
    budget: u64,
    hook: Option<&mut dyn FnMut(&crate::LoadedFirmwareBoard, crate::QuantumProgress)>,
) -> Result<
    (
        Finished,
        Vec<VcpuCounters>,
        u64,
        Vec<u64>,
        Vec<Option<u64>>,
        WindowsSmpObservations,
    ),
    FirmwareBoardError,
> {
    run_windows_interleaved_with_hook_and_msr_unknown_as_stop(board, budget, hook, true)
}

/// [`run_windows_interleaved_with_hook`] with the unknown-MSR policy of the Windows MSR file
/// (`false`: the architectural `#GP(0)`, the unified loop's `--msr-unknown gp`, ISSUE-836).
pub(crate) fn run_windows_interleaved_with_hook_and_msr_unknown_as_stop(
    board: &mut crate::LoadedFirmwareBoard,
    budget: u64,
    hook: Option<&mut dyn FnMut(&crate::LoadedFirmwareBoard, crate::QuantumProgress)>,
    msr_windows_unknown_as_stop: bool,
) -> Result<
    (
        Finished,
        Vec<VcpuCounters>,
        u64,
        Vec<u64>,
        Vec<Option<u64>>,
        WindowsSmpObservations,
    ),
    FirmwareBoardError,
> {
    const Q_INT: u64 = 4096;
    struct InterleavedGate;
    impl crate::bus::SplitLockGate for InterleavedGate {
        fn acquire(&self) -> Result<(), String> {
            Ok(())
        }

        fn release(&self) {}
    }

    let count = board.vcpu_count();
    let shared = WindowsShared::interleaved_with_msr_unknown_as_stop(
        board.efer(),
        count,
        msr_windows_unknown_as_stop,
    );
    let stop_request = StopRequest::with_wake(board.host_wake());
    if board.acpi_pm().and_then(|pm| pm.stop_request()).is_some() {
        stop_request.request();
    }
    let quantum_stop_request = stop_request.clone();
    let mut nvme_pending = vec![false; count];
    let mut consecutive_faults = vec![0; count];
    let mut cpl3_retired = vec![0; count];
    let mut observations = WindowsSmpObservations::default();
    let mut host = BoardSmpHost::new(
        board,
        |board: &mut crate::LoadedFirmwareBoard,
         cpu: usize,
         budget: u64,
         stop: &mut dyn FnMut() -> bool| {
            let dynamic_display = board.has_interleaved_display_pci_candidate();
            if dynamic_display {
                board
                    .apply_pending_display_pci_update()
                    .map_err(|error| RunFailure::after(Executed::default(), error))?;
            }
            let pending_flag = board.display_pci_pending_flag();
            let execution = (|| {
                let parts = board
                    .windows_interleaved_quantum_parts()
                    .map_err(|error| RunFailure::after(Executed::default(), error))?;
                let com1 = Mutex::new(parts.com1);
                let env = super::vcpu_quantum::ThreadQuantumEnv {
                    bus: parts.bus,
                    uart: parts.uart.clone(),
                    acpi_pm: parts.acpi_pm.clone(),
                    pit: parts.pit.clone(),
                    pit_ioapic_source: parts.pit_ioapic_source.clone(),
                    stop_on_pit_write: parts.pit_ioapic_source.is_some(),
                    nvme: parts.nvme.clone(),
                    xhci: parts.xhci.clone(),
                    nic: parts.nic.clone(),
                    #[cfg(any(test, feature = "s8-20-nvme-fixture"))]
                    nvme_scalar: false,
                    uart_irq_source: parts.uart_irq_source,
                    uart_ioapic_source: parts.uart_ioapic_source,
                    rdtsc_clock: parts.rdtsc_clock,
                    rdrand_source: parts.rdrand_source,
                    parallel_time: None,
                    com1: &com1,
                    uart_pump_active: std::sync::atomic::AtomicBool::new(false),
                };
                let lapic = parts.lapic.for_cpu(cpu).ok_or_else(|| {
                    RunFailure::after(
                        Executed::default(),
                        FirmwareBoardError::Config("Windows quantum: no Local APIC"),
                    )
                })?;
                let engine = parts.turbo.get_mut(cpu).and_then(Option::as_deref_mut);
                let mut machine_stop = None;
                let mut guest_exit = false;
                let nvme_pending = (!parts.nvme.is_empty()).then_some(&mut nvme_pending[cpu]);
                let run_quantum = |instruction_stop: Option<&mut dyn FnMut() -> bool>| {
                    run_windows_vcpu_quantum(
                        QuantumCall {
                            env: &env,
                            vcpu: &mut parts.vcpus[cpu],
                            engine,
                            cpu,
                            lapic: &lapic,
                            source: parts.irq_source,
                            gate: &InterleavedGate,
                            budget,
                            deadline_cut: false,
                            consecutive_faults: &mut consecutive_faults[cpu],
                            stop,
                            irq_epoch: None,
                            native_stop: None,
                            kick_peer: None,
                            machine_stop: &mut machine_stop,
                            guest_exit: &mut guest_exit,
                            fetch_cache: None,
                            nvme_pending,
                        },
                        &shared,
                        &mut cpl3_retired[cpu],
                        parts.cr0_journal,
                        &mut observations,
                        instruction_stop,
                    )
                };
                let executed = if let Some(flag) = pending_flag.as_ref() {
                    let mut display_boundary = || flag.load(std::sync::atomic::Ordering::Acquire);
                    run_quantum(Some(&mut display_boundary))?
                } else {
                    run_quantum(None)?
                };
                if machine_stop.is_some() {
                    quantum_stop_request.request();
                }
                Ok(executed)
            })();
            let applied = if dynamic_display {
                board.apply_pending_display_pci_update()
            } else {
                Ok(())
            };
            match (execution, applied) {
                (Err(failure), _) => Err(failure),
                (Ok(executed), Err(error)) => Err(RunFailure::after(executed, error)),
                (Ok(executed), Ok(())) => Ok(executed),
            }
        },
    )?;
    host.set_compatibility32(UnifiedGuest::Windows.compatibility32());
    host.set_quantum_hook(hook);
    let mut scheduler = SmpScheduler::new(count, QuantumPolicy::Fixed(Q_INT), stop_request)
        .map_err(|_| FirmwareBoardError::Config("Windows SMP scheduler: invalid policy"))?;
    let finished = scheduler
        .run(&mut host, budget)
        .map_err(|error| match error {
            crate::smp_scheduler::SmpError::Host(error) => error,
            crate::smp_scheduler::SmpError::Clock(_) => {
                FirmwareBoardError::Config("Windows SMP scheduler: clock accounting failed")
            }
            _ => FirmwareBoardError::Config("Windows SMP scheduler: invalid scheduler state"),
        })?;
    let long_mode_ns = host.long_mode_ns().to_vec();
    let irq0_edges = host.board().irq_source.irq0_edges();
    drop(host);
    observations.irq.irq0_edges = irq0_edges;
    observations.irq.halt_wakes = scheduler.counters().iter().map(|c| c.wakes).sum();
    observations.irq.halt_idle_ns = scheduler.idle().0;
    Ok((
        finished,
        scheduler.counters().to_vec(),
        scheduler.retired_total(),
        cpl3_retired,
        long_mode_ns,
        observations,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::SplitLockGate;
    use crate::firmware_board::vcpu_quantum::ThreadQuantumEnv;
    use crate::firmware_board::vcpu_quantum::fixture;
    use crate::firmware_board::vcpu_quantum::fixture::{
        CODE_0, CODE_1, STACK_0, STACK_1, TABLES_0, TABLES_1, board, dword, install, long_state,
        patch, tables,
    };
    use crate::firmware_board::{FIRMWARE_EFER, ThreadParts};
    use crate::parallel_run::QuantumCall;
    use crate::smp_scheduler::Executed;
    use crate::{ExecutionMode, MachineStopReason};
    use od_isa::{CpuActivity, Register};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn signature_snapshot(vcpu: usize, rip: u64) -> crate::PageFaultSignatureSnapshot {
        crate::PageFaultSignatureSnapshot {
            vcpu,
            rip,
            cr2: 0x20_0000,
            error_code: 4,
            cr3: 0x1000,
            state_cr3: Some(0x1000),
            rflags: 2,
            cs_selector: Some(0x33),
            gprs: [0; 16],
            instruction_bytes: vec![0x41, 0x0f, 0xb6, 0x46, 0x10],
            pointer_windows: Vec::new(),
            page_walk: None,
        }
    }

    #[test]
    fn page_fault_signature_capture_is_opt_in_and_limited_to_first_quantum() {
        let first = signature_snapshot(2, 0x1234);
        let no_opt_in = WindowsSmpObservations::default();
        assert!(no_opt_in.page_fault_signature_snapshot.is_none());

        let mut opted_in = WindowsSmpObservations::default();
        assert!(opted_in.page_fault_signature_snapshot.is_none());
        opted_in.record_page_fault_signature_snapshot(Some(first.clone()));
        opted_in.record_page_fault_signature_snapshot(Some(signature_snapshot(2, 0x5678)));
        assert_eq!(opted_in.page_fault_signature_snapshot, Some(first));
        assert!(opted_in.page_fault_signature_snapshot.is_some());
    }

    #[test]
    fn persistent_windows_context_reloads_after_an_external_vcpu_change() {
        let mut board = board(2);
        let vcpu = board.vcpu_mut(1).unwrap();
        let mut context = WindowsVcpuContext::new();
        context.prepare(vcpu);
        assert!(context.cells().matches_vcpu(vcpu));

        vcpu.guest_star = 0x0023_0010_0000_0000;
        vcpu.guest_fp.sse.xmm[3][0] = 0x33;
        assert!(!context.cells().matches_vcpu(vcpu));

        context.prepare(vcpu);
        context.write_back(vcpu);
        assert_eq!(vcpu.guest_star, 0x0023_0010_0000_0000);
        assert_eq!(vcpu.guest_fp.sse.xmm[3][0], 0x33);
    }

    struct TestGate;

    #[test]
    fn windows_parallel_spin_duration_accepts_only_measurement_values() {
        assert_eq!(
            windows_parallel_spin_duration(None).unwrap(),
            Duration::from_micros(50)
        );
        for micros in [0, 20, 50, 200] {
            let value = micros.to_string();
            assert_eq!(
                windows_parallel_spin_duration(Some(OsStr::new(&value))).unwrap(),
                Duration::from_micros(micros)
            );
        }
        for value in ["", "1", "020", " 20", "201", "-1"] {
            assert!(windows_parallel_spin_duration(Some(OsStr::new(value))).is_err());
        }
    }

    #[test]
    fn windows_parallel_quantum_accepts_only_measurement_values() {
        for count in [1, 2, 3, 4, 5] {
            assert_eq!(
                windows_parallel_quantum(count, None).unwrap(),
                if count == 4 { 65_536 } else { 4096 }
            );
            for value in ["4096", "65536"] {
                assert_eq!(
                    windows_parallel_quantum(count, Some(OsStr::new(value))).unwrap(),
                    value.parse::<u64>().unwrap()
                );
            }
            for value in ["", "0", "4097", "04096", " 4096", "-1"] {
                assert!(windows_parallel_quantum(count, Some(OsStr::new(value))).is_err());
            }
        }
    }

    #[test]
    fn the_shared_windows_profile_takes_the_msr_unknown_policy() {
        for (unknown_as_stop, expected_member) in [(true, false), (false, true)] {
            let shared = WindowsShared::interleaved_with_msr_unknown_as_stop(
                FIRMWARE_EFER,
                2,
                unknown_as_stop,
            );
            let mut board = board(1);
            let cells =
                crate::linux_direct::profile::LinuxVcpuCells::from_vcpu(board.vcpu(0).unwrap());
            let pci = std::cell::Cell::new(0);
            let mut names = Vec::new();
            let _set = shared
                .profile
                .bind(&cells, &pci, |member| names.push(member.to_string()));
            assert_eq!(
                names.iter().any(|name| name == "msr:windows_unknown_gp"),
                expected_member,
                "unknown_as_stop {unknown_as_stop}"
            );
        }
    }

    #[test]
    fn only_multi_vcpu_windows_interleaving_forces_the_tsc_source() {
        let board_without_linux_profile = |count| {
            let config = crate::FirmwareBoardConfig {
                vcpu_count: count,
                ..crate::FirmwareBoardConfig::default()
            };
            let mut board =
                crate::firmware_board::assemble_board(&config, crate::PciEcam::new(), None, None)
                    .unwrap()
                    .into_linux_board(0x1000, 0x1000)
                    .unwrap();
            board.enable_clock_owner().unwrap();
            board
        };
        let mut single = board_without_linux_profile(1);
        let parts = single.windows_interleaved_quantum_parts().unwrap();
        assert!(
            parts.rdtsc_clock.is_none(),
            "N=1 keeps the old source policy"
        );

        let mut multi = board_without_linux_profile(2);
        let parts = multi.windows_interleaved_quantum_parts().unwrap();
        assert!(
            parts.rdtsc_clock.is_some(),
            "N>1 Windows has a shared TSC source"
        );

        multi.set_execution_mode(ExecutionMode::Parallel);
        let parts = multi.windows_thread_parts().unwrap();
        assert_eq!(parts.vcpus.len(), 2);
        assert!(parts.rdtsc_clock.is_some());
    }

    /// The Windows parallel loop serves the xHCI (plan I-1, part 2); the Linux parallel loop
    /// (`thread_parts`) still refuses the board, its guest does not take the IOAPIC INTx line.
    #[test]
    fn parallel_windows_parts_serve_xhci_and_linux_parts_refuse_it() {
        let config = crate::FirmwareBoardConfig {
            vcpu_count: 2,
            pci_ecam: true,
            xhci: Some(crate::xhci::XhciConfig::default()),
            ..crate::FirmwareBoardConfig::default()
        };
        let mut board =
            crate::firmware_board::assemble_board(&config, crate::PciEcam::new(), None, None)
                .unwrap()
                .into_linux_board(0x1000, 0x1000)
                .unwrap();
        board.set_execution_mode(ExecutionMode::Parallel);
        assert_eq!(
            board.thread_parts().err(),
            Some(FirmwareBoardError::Config(
                "thread_parts: xHCI is not supported by parallel execution"
            ))
        );
        // The INTx chain is part of the parts' contract: without the IOAPIC route there is none.
        assert_eq!(
            board.windows_thread_parts().err(),
            Some(FirmwareBoardError::Config(
                "quantum parts: the xHCI needs the IOAPIC interrupt chain"
            ))
        );
    }

    #[test]
    fn parallel_frame_metadata_follows_clock_charge_order() {
        use crate::parallel_run::{
            NmiPaging, ParallelConfig, ThreadRunOptions, run_threads_rooted,
        };
        use std::sync::Barrier;
        use std::time::Duration;
        let mut board = fixture::board(2);
        let cr3 = tables(&mut board, TABLES_1, 0x80_0000, 0);
        install(
            &mut board,
            1,
            long_state(CODE_1, STACK_1, cr3, false),
            FIRMWARE_EFER,
        );
        let barrier = Barrier::new(2);
        let seen = Mutex::new(Vec::new());
        let callback = |now, retired, _: &crate::MachineBus, _: &crate::DisplayHandle| {
            if now == 1 {
                std::thread::sleep(Duration::from_millis(20));
            }
            seen.lock().unwrap().push((now, retired));
        };
        let frames = crate::ParallelFrameObserver::new(1, &callback).unwrap();
        let (report, finished) = run_threads_rooted(
            &mut board,
            ParallelConfig {
                budget: 2,
                quantum: 1,
                ..ParallelConfig::default()
            },
            &|call| {
                barrier.wait();
                call.vcpu.state.activity = Some(CpuActivity::Halted);
                call.vcpu.state.rflags &= !(1 << 9);
                Ok(Executed {
                    retired: 1,
                    ..Executed::default()
                })
            },
            None,
            ThreadRunOptions {
                windows: true,
                source_free: true,
                nmi_paging: NmiPaging::Board,
                discard_startup_port_ticks: true,
                fetch_cache: false,
                frame_observer: Some(&frames),
                #[cfg(any(test, feature = "s8-20-nvme-fixture"))]
                nvme_scalar: false,
            },
            |control| control.wait_finished(Duration::from_secs(5)),
        )
        .unwrap();
        assert!(finished);
        assert_eq!(
            report.finished,
            crate::parallel_run::ParallelFinish::BudgetExhausted
        );
        assert_eq!(*seen.lock().unwrap(), [(1, 1), (2, 2)]);
    }

    #[test]
    fn parallel_idle_frames_require_a_real_wake_and_coalesce_to_it() {
        use crate::irq_source::BoardIrqSource;
        use crate::parallel_run::{
            NmiPaging, ParallelConfig, ThreadRunOptions, run_threads_rooted,
        };
        use std::time::Duration;
        struct WakeAt {
            clock: crate::virtual_clock::VirtualClockHandle,
            wake: Option<u64>,
        }
        impl BoardIrqSource for WakeAt {
            fn pending_vector(&self) -> Option<u8> {
                None
            }
            fn acknowledge(&mut self, _: u8) {}
            fn next_deadline_ns(&self) -> Option<u64> {
                self.wake_ns()
            }
            fn wake_ns(&self) -> Option<u64> {
                self.wake
                    .filter(|wake| *wake > self.clock.snapshot().now_ns())
            }
        }
        for wake in [None, Some(10)] {
            let mut board = fixture::board(2);
            let clock = board.clock_handle().clone();
            board.set_irq_source(Box::new(WakeAt { clock, wake }));
            let bsp = board.vcpu_mut(0).unwrap();
            bsp.state.activity = Some(CpuActivity::Halted);
            bsp.state.rflags |= 1 << 9;
            let seen = Mutex::new(Vec::new());
            let callback = |now, retired, _: &crate::MachineBus, _: &crate::DisplayHandle| {
                seen.lock().unwrap().push((now, retired));
            };
            let frames = crate::ParallelFrameObserver::new(3, &callback).unwrap();
            let (report, finished) = run_threads_rooted(
                &mut board,
                ParallelConfig {
                    budget: 100,
                    ..ParallelConfig::default()
                },
                &|_| panic!("a halted CPU cannot retire"),
                None,
                ThreadRunOptions {
                    windows: true,
                    source_free: true,
                    nmi_paging: NmiPaging::Board,
                    discard_startup_port_ticks: true,
                    fetch_cache: false,
                    frame_observer: Some(&frames),
                    #[cfg(any(test, feature = "s8-20-nvme-fixture"))]
                    nvme_scalar: false,
                },
                |control| control.wait_finished(Duration::from_secs(5)),
            )
            .unwrap();
            assert!(finished);
            assert_eq!(
                report.finished,
                crate::parallel_run::ParallelFinish::AllIdle
            );
            assert_eq!(
                *seen.lock().unwrap(),
                if wake.is_some() {
                    vec![(3, 0), (10, 0)]
                } else {
                    vec![]
                }
            );
        }
    }

    #[test]
    fn parallel_frames_cut_quantum_and_emit_multiple_deadlines() {
        use crate::parallel_run::{
            NmiPaging, ParallelConfig, ThreadRunOptions, run_threads_rooted,
        };
        use std::time::Duration;
        let mut board = fixture::board(2);
        let seen = Mutex::new(Vec::new());
        let callback =
            |now, _retired, _bus: &crate::MachineBus, _display: &crate::DisplayHandle| {
                seen.lock().unwrap().push(now);
            };
        let frames = crate::ParallelFrameObserver::new(3, &callback).unwrap();
        let (report, finished) = run_threads_rooted(
            &mut board,
            ParallelConfig {
                budget: 10,
                quantum: 100,
                ..ParallelConfig::default()
            },
            &|call| {
                Ok(Executed {
                    retired: call.budget,
                    ..Executed::default()
                })
            },
            None,
            ThreadRunOptions {
                windows: true,
                source_free: true,
                nmi_paging: NmiPaging::Board,
                discard_startup_port_ticks: true,
                fetch_cache: false,
                frame_observer: Some(&frames),
                #[cfg(any(test, feature = "s8-20-nvme-fixture"))]
                nvme_scalar: false,
            },
            |control| control.wait_finished(Duration::from_secs(5)),
        )
        .unwrap();
        assert!(finished);
        assert_eq!(
            report.finished,
            crate::parallel_run::ParallelFinish::BudgetExhausted
        );
        assert_eq!(*seen.lock().unwrap(), [3, 6, 9]);
    }

    #[test]
    fn parallel_tsc_write_is_committed_after_retirement_and_device_time() {
        use crate::parallel_run::{
            NmiPaging, ParallelConfig, ThreadRunOptions, run_threads_rooted,
        };
        use std::time::Duration;

        let mut board = fixture::board(2);
        let requested = 123_456u64;
        let (report, finished) = run_threads_rooted(
            &mut board,
            ParallelConfig {
                budget: 1,
                ..ParallelConfig::default()
            },
            &|call| {
                call.vcpu.pending_tsc_write = Some(requested);
                Ok(Executed {
                    retired: 1,
                    partial_rep: false,
                    device_ns: 20,
                })
            },
            None,
            ThreadRunOptions {
                windows: true,
                source_free: true,
                nmi_paging: NmiPaging::Board,
                discard_startup_port_ticks: true,
                fetch_cache: false,
                frame_observer: None,
                #[cfg(any(test, feature = "s8-20-nvme-fixture"))]
                nvme_scalar: false,
            },
            |control| control.wait_finished(Duration::from_secs(5)),
        )
        .unwrap();
        assert!(finished);
        assert_eq!(
            report.finished,
            crate::parallel_run::ParallelFinish::BudgetExhausted
        );
        let bsp = board.vcpu(0).unwrap();
        assert_eq!(bsp.pending_tsc_write, None);
        assert_eq!(
            bsp.guest_tsc_offset.wrapping_add(board.clock().tsc()),
            requested
        );
        assert_eq!(board.vcpu(1).unwrap().guest_tsc_offset, 0);
    }

    #[test]
    fn parallel_tsc_write_anchors_to_the_shared_floor() {
        use crate::parallel_run::{
            NmiPaging, ParallelConfig, ThreadRunOptions, run_threads_rooted,
        };
        use std::time::Duration;
        let mut board = fixture::board(2);
        let requested = 123_456u64;
        let floor = 9_000_000u64;
        let (report, finished) = run_threads_rooted(
            &mut board,
            ParallelConfig {
                budget: 1,
                ..ParallelConfig::default()
            },
            &|call| {
                assert_eq!(
                    call.env.parallel_time.as_ref().unwrap().base_tsc(floor),
                    Ok(floor)
                );
                call.vcpu.pending_tsc_write = Some(requested);
                Ok(Executed {
                    retired: 1,
                    partial_rep: false,
                    device_ns: 20,
                })
            },
            None,
            ThreadRunOptions {
                windows: true,
                source_free: true,
                nmi_paging: NmiPaging::Board,
                discard_startup_port_ticks: true,
                fetch_cache: false,
                frame_observer: None,
                #[cfg(any(test, feature = "s8-20-nvme-fixture"))]
                nvme_scalar: false,
            },
            |control| control.wait_finished(Duration::from_secs(5)),
        )
        .unwrap();
        assert!(finished);
        assert_eq!(
            report.finished,
            crate::parallel_run::ParallelFinish::BudgetExhausted
        );
        assert_eq!(
            board.vcpu(0).unwrap().guest_tsc_offset.wrapping_add(floor),
            requested
        );
    }

    #[test]
    fn parallel_tsc_write_is_not_committed_when_device_charge_fails() {
        use crate::parallel_run::{
            NmiPaging, ParallelConfig, ThreadRunOptions, run_threads_rooted,
        };
        use std::time::Duration;

        let mut board = fixture::board(2);
        let (report, finished) = run_threads_rooted(
            &mut board,
            ParallelConfig {
                budget: 1,
                ..ParallelConfig::default()
            },
            &|call| {
                call.vcpu.pending_tsc_write = Some(123_456);
                Ok(Executed {
                    retired: 1,
                    partial_rep: false,
                    device_ns: u64::MAX,
                })
            },
            None,
            ThreadRunOptions {
                windows: true,
                source_free: true,
                nmi_paging: NmiPaging::Board,
                discard_startup_port_ticks: true,
                fetch_cache: false,
                frame_observer: None,
                #[cfg(any(test, feature = "s8-20-nvme-fixture"))]
                nvme_scalar: false,
            },
            |control| control.wait_finished(Duration::from_secs(5)),
        )
        .unwrap();
        assert!(finished);
        assert!(matches!(
            report.finished,
            crate::parallel_run::ParallelFinish::Error { .. }
        ));
        assert_eq!(board.vcpu(0).unwrap().pending_tsc_write, Some(123_456));
        assert_eq!(board.vcpu(0).unwrap().guest_tsc_offset, 0);
    }

    impl SplitLockGate for TestGate {
        fn acquire(&self) -> Result<(), String> {
            Ok(())
        }

        fn release(&self) {}
    }

    fn run_ap(board: &mut crate::LoadedFirmwareBoard, budget: u64, expect_turbo: bool) -> Executed {
        run_ap_with_epoch(board, budget, expect_turbo, None)
    }

    fn run_ap_with_epoch(
        board: &mut crate::LoadedFirmwareBoard,
        budget: u64,
        expect_turbo: bool,
        epoch: Option<&std::sync::Arc<std::sync::atomic::AtomicU64>>,
    ) -> Executed {
        run_ap_with_stop(board, budget, expect_turbo, epoch, &mut || false)
    }

    fn run_ap_with_stop(
        board: &mut crate::LoadedFirmwareBoard,
        budget: u64,
        expect_turbo: bool,
        epoch: Option<&std::sync::Arc<std::sync::atomic::AtomicU64>>,
        stop: &mut dyn FnMut() -> bool,
    ) -> Executed {
        try_run_ap_combined(board, budget, expect_turbo, epoch, stop, None, 0, None).unwrap()
    }

    fn run_ap_with_time(
        board: &mut crate::LoadedFirmwareBoard,
        budget: u64,
        expect_turbo: bool,
        parallel_deadline: Option<u64>,
    ) -> Executed {
        try_run_ap_with_time(board, budget, expect_turbo, parallel_deadline, 0, None).unwrap()
    }

    fn try_run_ap_with_time(
        board: &mut crate::LoadedFirmwareBoard,
        budget: u64,
        expect_turbo: bool,
        parallel_deadline: Option<u64>,
        initial_ns: u64,
        native_stop: Option<&std::sync::atomic::AtomicU8>,
    ) -> Result<Executed, RunFailure<FirmwareBoardError>> {
        try_run_ap_combined(
            board,
            budget,
            expect_turbo,
            None,
            &mut || false,
            parallel_deadline,
            initial_ns,
            native_stop,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn try_run_ap_combined(
        board: &mut crate::LoadedFirmwareBoard,
        budget: u64,
        expect_turbo: bool,
        epoch: Option<&std::sync::Arc<std::sync::atomic::AtomicU64>>,
        stop: &mut dyn FnMut() -> bool,
        parallel_deadline: Option<u64>,
        initial_ns: u64,
        native_stop: Option<&std::sync::atomic::AtomicU8>,
    ) -> Result<Executed, RunFailure<FirmwareBoardError>> {
        board.set_execution_mode(ExecutionMode::Parallel);
        let parts = board.thread_parts().unwrap();
        let ThreadParts {
            bus,
            vcpus,
            turbo,
            lapic,
            uart,
            acpi_pm,
            pit,
            pit_ioapic_source,
            nvme,
            xhci,
            nic,
            uart_irq_source,
            uart_ioapic_source,
            rdtsc_clock,
            rdrand_source,
            owner,
            com1,
            ..
        } = parts;
        if initial_ns != 0 {
            owner.account_device_ns(initial_ns).unwrap();
        }
        let com1 = Mutex::new(com1);
        let env = ThreadQuantumEnv {
            bus,
            uart,
            acpi_pm,
            pit,
            pit_ioapic_source,
            stop_on_pit_write: false,
            nvme,
            xhci,
            nic,
            #[cfg(any(test, feature = "s8-20-nvme-fixture"))]
            nvme_scalar: false,
            uart_irq_source,
            uart_ioapic_source,
            rdtsc_clock,
            rdrand_source,
            parallel_time: parallel_deadline.map(|deadline| {
                let domain = owner.enable_parallel_time();
                domain.publish_deadline(Some(deadline));
                domain
            }),
            com1: &com1,
            uart_pump_active: std::sync::atomic::AtomicBool::new(false),
        };
        let apic = lapic.for_cpu(1).unwrap();
        // Parallel thread parts require TSO engines for every vCPU, even when this
        // comparison intentionally exercises the interpreter path.
        let engine = if expect_turbo {
            turbo[1].as_deref_mut()
        } else {
            None
        };
        assert_eq!(engine.is_some(), expect_turbo);
        let mut source = crate::irq_source::NoIrqSource;
        let gate = TestGate;
        let mut faults = 0;
        let mut machine_stop: Option<MachineStopReason> = None;
        let mut guest_exit = false;
        let mut pending = false;
        let nvme_pending = (!env.nvme.is_empty()).then_some(&mut pending);
        let executed = run_windows_vcpu_quantum(
            QuantumCall {
                env: &env,
                vcpu: &mut vcpus[1],
                engine,
                cpu: 1,
                lapic: &apic,
                source: &mut source,
                gate: &gate,
                budget,
                deadline_cut: false,
                consecutive_faults: &mut faults,
                stop,
                irq_epoch: epoch,
                native_stop,
                kick_peer: None,
                machine_stop: &mut machine_stop,
                guest_exit: &mut guest_exit,
                fetch_cache: None,
                nvme_pending,
            },
            &WindowsShared::new(FIRMWARE_EFER),
            &mut 0,
            None,
            &mut WindowsSmpObservations::default(),
            None,
        )?;
        if expect_turbo && executed.retired > 0 {
            let stats = board.turbo_engine_for(1).unwrap().stats;
            assert!(stats.runs > 0, "the AP turbo engine must execute");
            assert!(stats.compiled_blocks > 0, "the AP engine must compile code");
        }
        Ok(executed)
    }

    fn ap_board(code: &[u8], enable_turbo: bool) -> Option<crate::LoadedFirmwareBoard> {
        let mut board = board(2);
        if enable_turbo {
            let Some(arenas) = crate::turbo::test_arena_parts(2) else {
                assert!(
                    !cfg!(all(target_os = "macos", target_arch = "aarch64")),
                    "the test host must provide two MAP_JIT parts"
                );
                return None;
            };
            if !board.enable_turbo_parts(arenas) {
                assert!(
                    !cfg!(all(target_os = "macos", target_arch = "aarch64")),
                    "the test host must construct one turbo engine per vCPU"
                );
                return None;
            }
        }
        let cr3 = tables(&mut board, TABLES_1, 0x80_0000, 0);
        patch(&mut board, CODE_1, code);
        install(
            &mut board,
            1,
            long_state(CODE_1, STACK_1, cr3, false),
            FIRMWARE_EFER,
        );
        board.vcpu_mut(1).unwrap().state.activity = Some(CpuActivity::Running);
        Some(board)
    }

    fn parallel_ap_board(code: &[u8]) -> Option<crate::LoadedFirmwareBoard> {
        // The parallel fixture needs TSO engines to acquire thread parts. The test
        // may still pass `None` to the quantum runner to exercise the interpreter.
        let mut board = ap_board(code, false)?;
        board.set_execution_mode(ExecutionMode::Parallel);
        let Some(arenas) = crate::turbo::test_arena_parts(2) else {
            assert!(
                !cfg!(all(target_os = "macos", target_arch = "aarch64")),
                "the test host must provide two MAP_JIT parts"
            );
            return None;
        };
        if !board.enable_turbo_parts_with_order(arenas, crate::turbo::MemoryOrder::Tso) {
            assert!(
                !cfg!(all(target_os = "macos", target_arch = "aarch64")),
                "the test host must construct two TSO turbo engines"
            );
            return None;
        }
        Some(board)
    }

    #[test]
    fn ap_executes_tpm_crb_startup() {
        use crate::tpm_crb::TPM_CRB_BASE;
        use crate::{AccessWidth, GuestPhysicalAddress, TpmConfig};
        let config = crate::FirmwareBoardConfig {
            vcpu_count: 2,
            pci_ecam: true,
            acpi_pm: true,
            acpi_tables: true,
            linux_profile: true,
            tpm: Some(TpmConfig {
                entropy: vec![1; 48],
                snapshot: None,
            }),
            ..crate::FirmwareBoardConfig::default()
        };
        let mut board =
            crate::firmware_board::assemble_board(&config, crate::PciEcam::new(), None, None)
                .unwrap()
                .into_linux_board(0x1000, 0x1000)
                .unwrap();
        board.bus_mut().enable_apic_mmio_windows();
        board.serve_firmware_set_windows();
        board.enable_clock_owner().unwrap();
        let cr3 = tables(&mut board, TABLES_1, 0x80_0000, 0);
        let pd_entry = TABLES_1 + 0x3000 + ((TPM_CRB_BASE >> 21) & 0x1ff) * 8;
        patch(
            &mut board,
            pd_entry,
            &((TPM_CRB_BASE & !0x1f_ffff) | 0x83).to_le_bytes(),
        );
        let mut code = vec![0x48, 0xb8];
        code.extend_from_slice(&(TPM_CRB_BASE + 0x4c).to_le_bytes());
        code.extend_from_slice(&[0xc7, 0x00, 1, 0, 0, 0, 0xf4]);
        patch(&mut board, CODE_1, &code);
        install(
            &mut board,
            1,
            long_state(CODE_1, STACK_1, cr3, false),
            FIRMWARE_EFER,
        );
        let bus = board.bus_mut();
        let addr = |off| GuestPhysicalAddress::new(TPM_CRB_BASE + off);
        for off in [0x08, 0x40] {
            bus.write_physical(addr(off), AccessWidth::Dword, 1, |_| {})
                .unwrap();
        }
        let startup: [u8; 12] = [0x80, 1, 0, 0, 0, 12, 0, 0, 1, 0x44, 0, 0];
        for (i, byte) in startup.into_iter().enumerate() {
            bus.write_physical(
                addr(0x80 + i as u64),
                AccessWidth::Byte,
                u64::from(byte),
                |_| {},
            )
            .unwrap();
        }
        let Some(arenas) = crate::turbo::test_arena_parts(2) else {
            assert!(
                !cfg!(all(target_os = "macos", target_arch = "aarch64")),
                "MAP_JIT parts required on target host"
            );
            return;
        };
        board.set_execution_mode(ExecutionMode::Parallel);
        assert!(board.enable_turbo_parts_with_order(arenas, crate::turbo::MemoryOrder::Tso));
        run_ap(&mut board, 10, false);
        let log = board.tpm_command_log().unwrap();
        assert_eq!(log.count(), 1);
        assert_eq!(log.entries()[0].command_code, Some(0x144));
        let bus = board.bus_mut();
        assert_eq!(
            bus.read_physical(addr(0x4c), AccessWidth::Dword).unwrap(),
            0
        );
        for off in 0x86..0x8a {
            assert_eq!(bus.read_physical(addr(off), AccessWidth::Byte).unwrap(), 0);
        }
    }

    #[test]
    fn windows_quanta_pump_uart_bytes_from_both_vcpus() {
        let mut board = board(2);
        for (cpu, root, at, stack, byte) in [
            (
                0,
                fixture::TABLES_0,
                fixture::CODE_0,
                fixture::STACK_0,
                b'A',
            ),
            (1, TABLES_1, CODE_1, STACK_1, b'B'),
        ] {
            let cr3 = tables(&mut board, root, 0x80_0000, 0);
            // mov dx, 0x3f8; mov al, byte; out dx, al; hlt
            patch(
                &mut board,
                at,
                &[0x66, 0xba, 0xf8, 0x03, 0xb0, byte, 0xee, 0xf4],
            );
            install(
                &mut board,
                cpu,
                long_state(at, stack, cr3, false),
                FIRMWARE_EFER,
            );
        }
        let Some(arenas) = crate::turbo::test_arena_parts(2) else {
            assert!(
                !cfg!(all(target_os = "macos", target_arch = "aarch64")),
                "MAP_JIT parts required on target host"
            );
            return;
        };
        board.set_execution_mode(ExecutionMode::Parallel);
        assert!(board.enable_turbo_parts_with_order(arenas, crate::turbo::MemoryOrder::Tso));
        run_windows_parallel(&mut board, 100, None).unwrap();
        let mut bytes = board.com1_transcript().to_vec();
        bytes.sort_unstable();
        assert_eq!(bytes, b"AB");
    }

    #[test]
    fn ap_doorbell_services_nvme_on_shared_ram_before_next_quantum() {
        use crate::{AccessWidth, GuestPhysicalAddress, NVME_MMIO_BASE, NvmeConfig};
        const ASQ: u64 = 0x100000;
        const ACQ: u64 = 0x101000;
        const DATA: u64 = 0x102000;
        let config = crate::FirmwareBoardConfig {
            vcpu_count: 2,
            pci_ecam: true,
            acpi_pm: true,
            acpi_tables: true,
            linux_profile: true,
            nvme: vec![NvmeConfig::default()],
            ..crate::FirmwareBoardConfig::default()
        };
        let mut board =
            crate::firmware_board::assemble_board(&config, crate::PciEcam::new(), None, None)
                .unwrap()
                .into_linux_board(0x1000, 0x1000)
                .unwrap();
        board.bus_mut().enable_apic_mmio_windows();
        board.serve_firmware_set_windows();
        board.enable_clock_owner().unwrap();
        let cr3 = tables(&mut board, TABLES_1, 0x80_0000, 0);
        let pd_entry = TABLES_1 + 0x3000 + ((NVME_MMIO_BASE >> 21) & 0x1ff) * 8;
        patch(
            &mut board,
            pd_entry,
            &((NVME_MMIO_BASE & !0x1f_ffff) | 0x83).to_le_bytes(),
        );
        let mut code = vec![0x48, 0xb8]; // mov rax, doorbell
        code.extend_from_slice(&(NVME_MMIO_BASE + 0x1000).to_le_bytes());
        code.extend_from_slice(&[0xc7, 0x00, 1, 0, 0, 0, 0xf4]);
        patch(&mut board, CODE_1, &code);
        install(
            &mut board,
            1,
            long_state(CODE_1, STACK_1, cr3, false),
            FIRMWARE_EFER,
        );
        let bus = board.bus_mut();
        for (offset, width, value) in [
            (0x24, AccessWidth::Dword, 0x000f_000f),
            (0x28, AccessWidth::Qword, ASQ),
            (0x30, AccessWidth::Qword, ACQ),
            (0x14, AccessWidth::Dword, 0x0046_0001),
        ] {
            bus.write_physical(
                GuestPhysicalAddress::new(NVME_MMIO_BASE + offset),
                width,
                value,
                |_| {},
            )
            .unwrap();
        }
        let mut sqe = [0u8; 64];
        sqe[..4].copy_from_slice(&(0x06u32 | (0x42 << 16)).to_le_bytes());
        sqe[24..32].copy_from_slice(&DATA.to_le_bytes());
        sqe[40..44].copy_from_slice(&1u32.to_le_bytes());
        bus.write_flat_bytes(GuestPhysicalAddress::new(ASQ), &sqe, |_| {})
            .unwrap();
        let Some(arenas) = crate::turbo::test_arena_parts(2) else {
            assert!(
                !cfg!(all(target_os = "macos", target_arch = "aarch64")),
                "MAP_JIT parts required on target host"
            );
            return;
        };
        board.set_execution_mode(ExecutionMode::Parallel);
        assert!(board.enable_turbo_parts_with_order(arenas, crate::turbo::MemoryOrder::Tso));
        let executed = run_ap(&mut board, 10, false);
        assert_eq!(executed.retired, 2, "MMIO write ends the AP quantum");
        let mut cqe = [0u8; 16];
        board
            .bus_mut()
            .read_flat_bytes(GuestPhysicalAddress::new(ACQ), &mut cqe)
            .unwrap();
        assert_eq!(
            u32::from_le_bytes(cqe[12..16].try_into().unwrap()),
            0x0001_0042
        );
        assert!(!board.nvme().unwrap().doorbell_pending());
    }

    #[test]
    fn warm_ap_quantum_delivers_peer_ipi_through_idt() {
        use std::sync::atomic::{AtomicU64, Ordering};
        let mut code = fixture::enable_lapic();
        code.extend([0x90; 32]);
        code.push(0xf4);
        let Some(mut board) = parallel_ap_board(&code) else {
            return;
        };
        fixture::system(&mut board, false);
        board.vcpu_mut(1).unwrap().state.idtr = Some(od_isa::state::Idtr {
            base: fixture::IDT_AT,
            limit: 0xfff,
        });
        let sender = board.local_apic_of(0).unwrap();
        sender.set_global_enabled(true).unwrap();
        let epoch = std::sync::Arc::new(AtomicU64::new(0));
        let published = epoch.clone();
        sender.set_wake_sink(Some(std::sync::Arc::new(move |cpu| {
            if cpu == 1 {
                published.fetch_add(1, Ordering::Release);
            }
        })));
        let mut checks = 0;
        let mut inject = || {
            checks += 1;
            if checks == 12 {
                sender.write_icr(0, 1, u32::from(fixture::TO_AP)).unwrap();
            }
            false
        };
        let result = run_ap_with_stop(&mut board, 100, false, Some(&epoch), &mut inject);
        assert!(checks >= 12);
        assert!(result.retired > 12);
        assert_eq!(fixture::dword(&mut board, fixture::COUNTER_1), 1);
        let target = board.local_apic_of(1).unwrap();
        assert_eq!(target.vector_state(fixture::TO_AP), (false, false));
        sender.set_wake_sink(None);
    }

    #[cfg(feature = "lock-wait-metrics")]
    #[test]
    fn ap_quantum_skips_quiet_apic_locks_and_stops_on_timer_mmio() {
        let epoch = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let code = vec![0x90; 128];
        let Some(mut short) = parallel_ap_board(&code) else {
            return;
        };
        let Some(mut long) = parallel_ap_board(&code) else {
            return;
        };
        let short_apic = short.local_apic_of(1).unwrap();
        let long_apic = long.local_apic_of(1).unwrap();
        let short_before = short_apic.0.metrics().acquisition_count;
        let short_run = run_ap_with_epoch(&mut short, 10, false, Some(&epoch));
        let short_locks = short_apic.0.metrics().acquisition_count - short_before;
        let long_before = long_apic.0.metrics().acquisition_count;
        let long_run = run_ap_with_epoch(&mut long, 100, false, Some(&epoch));
        let long_locks = long_apic.0.metrics().acquisition_count - long_before;
        assert_eq!((short_run.retired, long_run.retired), (10, 100));
        assert_eq!(
            long_locks, short_locks,
            "quiet instructions must not add APIC locks"
        );

        let mut code = fixture::enable_lapic();
        code.extend(fixture::mov_eax(0x40));
        code.extend(fixture::store_eax(0x320));
        code.push(0xf4);
        let Some(mut board) = parallel_ap_board(&code) else {
            unreachable!()
        };
        assert_eq!(
            run_ap_with_epoch(&mut board, 100, false, Some(&epoch)).retired,
            5
        );
        assert_eq!(board.local_apic_of(1).unwrap().timer_vector(), Some(0x40));
    }

    #[test]
    fn windows_ap_cr8_updates_its_own_lapic_tpr() {
        let code = [
            0x48, 0xc7, 0xc0, 5, 0, 0, 0, // mov rax, 5
            0x44, 0x0f, 0x22, 0xc0, // mov cr8, rax
            0xf4,
        ];
        let Some(mut turbo_board) = parallel_ap_board(&code) else {
            return;
        };
        let turbo_lapics = turbo_board.lapic.clone();
        turbo_lapics
            .for_cpu(1)
            .unwrap()
            .request_fixed_edge(0x40)
            .unwrap();
        let turbo = run_ap(&mut turbo_board, 8, true);
        let Some(mut interpreter_board) = parallel_ap_board(&code) else {
            unreachable!();
        };
        let interpreter_lapics = interpreter_board.lapic.clone();
        interpreter_lapics
            .for_cpu(1)
            .unwrap()
            .request_fixed_edge(0x40)
            .unwrap();
        let interpreter = run_ap(&mut interpreter_board, 8, false);
        assert_eq!(turbo, interpreter);
        for lapics in [turbo_lapics, interpreter_lapics] {
            assert_eq!(lapics.for_cpu(1).unwrap().tpr(), 0x50);
            assert_eq!(lapics.for_cpu(0).unwrap().tpr(), 0);
        }
    }

    #[test]
    fn windows_interleaved_tags_ap_diagnostic_journals() {
        let cases: &[(&[u8], usize)] = &[
            (&[0xba, 0x34, 0x12, 0, 0, 0xec, 0xf4], 0), // mov edx,0x1234; in al,dx
            (&[0xb9, 0xfa, 0x03, 0, 0, 0x0f, 0x32], 1), // absent MSR -> #GP
            (
                &[0x0f, 0x20, 0xc0, 0x35, 0, 0, 1, 0, 0x0f, 0x22, 0xc0, 0xf4],
                2,
            ), // toggle CR0.WP
        ];
        for (code, kind) in cases {
            for turbo in [false, true] {
                let Some(mut board) = ap_board(code, turbo) else {
                    continue;
                };
                let bsp_cr3 = tables(&mut board, fixture::TABLES_0, 0x60_0000, 0);
                patch(&mut board, fixture::CODE_0, &[0xf4]);
                install(
                    &mut board,
                    0,
                    long_state(fixture::CODE_0, fixture::STACK_0, bsp_cr3, false),
                    FIRMWARE_EFER,
                );
                board.bus_mut().enable_device_error_log(10, 10);
                board.bus_mut().enable_msr_gp_journal(10);
                board.enable_cr0_journal(10);
                let _ = run_windows_interleaved(&mut board, 20);
                match kind {
                    0 => {
                        let report = board.bus().device_error_log().unwrap().report();
                        assert_eq!(
                            (report.groups[0].vcpu, report.groups[0].first_retired),
                            (1, 2)
                        );
                    }
                    1 => {
                        let entries = board.bus().msr_gp_journal().unwrap().entries();
                        assert_eq!((entries[0].vcpu, entries[0].retired), (1, 2));
                    }
                    2 => {
                        let entries = board.cr0_journal().unwrap().entries();
                        assert_eq!((entries[0].vcpu, entries[0].retired), (1, 3));
                    }
                    _ => unreachable!(),
                }
            }
        }
    }

    #[test]
    fn windows_ap_cpuid_reports_its_apic_id() {
        let code = [
            0xb8, 1, 0, 0, 0, // mov eax, 1
            0x0f, 0xa2, // cpuid
            0xf4,
        ];
        let Some(mut turbo_board) = parallel_ap_board(&code) else {
            return;
        };
        run_ap(&mut turbo_board, 8, true);
        let Some(mut interpreter_board) = parallel_ap_board(&code) else {
            unreachable!();
        };
        run_ap(&mut interpreter_board, 8, false);
        for board in [&turbo_board, &interpreter_board] {
            let vcpu = board.vcpu(1).unwrap();
            assert_eq!(vcpu.state.gpr[Register::Rbx as usize] >> 24, 1);
            assert_eq!(vcpu.state.rip, CODE_1 + 8);
        }
    }

    #[test]
    fn windows_ap_rdtsc_charges_its_own_quantum_device_time() {
        let Some(mut turbo_board) = parallel_ap_board(&[0x0f, 0x31, 0xf4]) else {
            return;
        };
        let turbo_executed = run_ap(&mut turbo_board, 4, true);
        let Some(mut interpreter_board) = parallel_ap_board(&[0x0f, 0x31, 0xf4]) else {
            unreachable!();
        };
        let interpreter_executed = run_ap(&mut interpreter_board, 4, false);
        let expected = Executed {
            retired: 1,
            partial_rep: false,
            device_ns: 1_000,
        };
        assert_eq!(turbo_executed, expected);
        assert_eq!(interpreter_executed, expected);
        assert_eq!(turbo_board.vcpu(1).unwrap().state.rip, CODE_1 + 2);
        assert_eq!(interpreter_board.vcpu(1).unwrap().state.rip, CODE_1 + 2);
        assert_eq!(
            turbo_board.vcpu(1).unwrap().state.gpr,
            interpreter_board.vcpu(1).unwrap().state.gpr
        );
        assert_eq!(
            turbo_board.vcpu(1).unwrap().state,
            interpreter_board.vcpu(1).unwrap().state
        );
    }

    #[test]
    fn parallel_time_reads_remain_in_one_quantum_and_charge_every_tick() {
        let code = [0x0f, 0x31, 0x49, 0x89, 0xc0, 0x0f, 0x31, 0xf4];
        for turbo in [false, true] {
            let Some(mut board) = parallel_ap_board(&code) else {
                return;
            };
            let result = run_ap_with_time(&mut board, 8, turbo, Some(u64::MAX));
            assert_eq!(result.retired, 4);
            assert_eq!(result.device_ns, 2_000);
            let state = &board.vcpu(1).unwrap().state;
            assert_eq!(state.gpr[Register::R8 as usize], 0);
            assert_eq!(state.gpr[Register::Rax as usize], 1_002);
        }
    }

    #[test]
    fn parallel_time_applies_vcpu_offset_after_the_floor() {
        let code = [0x0f, 0x31, 0x49, 0x89, 0xc0, 0x0f, 0x31, 0xf4];
        for turbo in [false, true] {
            let Some(mut board) = parallel_ap_board(&code) else {
                return;
            };
            board.vcpu_mut(1).unwrap().guest_tsc_offset = u64::MAX;
            let result = run_ap_with_time(&mut board, 8, turbo, Some(u64::MAX));
            assert_eq!(result.device_ns, 2_000);
            let state = &board.vcpu(1).unwrap().state;
            assert_eq!(state.gpr[Register::R8 as usize], u32::MAX as u64);
            assert_eq!(state.gpr[Register::Rax as usize], 1_001);
        }
    }

    #[test]
    fn parallel_time_read_cuts_after_current_tick_at_deadline() {
        for turbo in [false, true] {
            let Some(mut board) = parallel_ap_board(&[0x90, 0x90, 0x0f, 0x31, 0x90, 0xf4]) else {
                return;
            };
            let result = run_ap_with_time(&mut board, 8, turbo, Some(1_003));
            assert_eq!(result.retired, 3);
            assert_eq!(result.device_ns, 1_000);
            assert_eq!(board.vcpu(1).unwrap().state.rip, CODE_1 + 4);
        }
    }

    #[test]
    fn parallel_time_overflow_stops_before_read_and_preserves_prefix() {
        for turbo in [false, true] {
            let Some(mut board) = parallel_ap_board(&[0x90, 0x0f, 0x31, 0xf4]) else {
                return;
            };
            let result =
                try_run_ap_with_time(&mut board, 8, turbo, Some(u64::MAX), u64::MAX - 500, None);
            let (executed, error) = result.unwrap_err().into_parts();
            assert_eq!(executed.retired, 1);
            assert_eq!(executed.device_ns, 0);
            assert_eq!(
                error,
                FirmwareBoardError::Clock(crate::VirtualClockError::TimeOverflow)
            );
            let state = &board.vcpu(1).unwrap().state;
            assert_eq!(state.rip, CODE_1 + 1);
            assert_eq!(state.gpr[Register::Rax as usize], 0);
            assert_eq!(state.gpr[Register::Rdx as usize], 0);
        }
    }

    #[test]
    fn parallel_native_stop_before_tsc_resumes_with_one_tick() {
        use std::sync::atomic::AtomicU8;
        let Some(mut board) = parallel_ap_board(&[0x0f, 0x31, 0xf4]) else {
            return;
        };
        let stop = AtomicU8::new(1);
        let before = board.vcpu(1).unwrap().state.clone();
        let stopped =
            try_run_ap_with_time(&mut board, 8, true, Some(u64::MAX), 0, Some(&stop)).unwrap();
        assert_eq!(stopped.retired, 0);
        assert_eq!(stopped.device_ns, 0);
        assert_eq!(board.vcpu(1).unwrap().state, before);
        stop.store(0, Ordering::Release);
        let resumed =
            try_run_ap_with_time(&mut board, 8, true, Some(u64::MAX), 0, Some(&stop)).unwrap();
        assert_eq!(resumed.retired, 2);
        assert_eq!(resumed.device_ns, 1_000);
        assert_eq!(board.vcpu(1).unwrap().state.rip, CODE_1 + 3);
    }

    #[test]
    fn parallel_bsp_no_irq_runs_multiple_turbo_instructions() {
        let Some(mut board) = parallel_ap_board(&[0xf4]) else {
            return;
        };
        let cr3 = board.vcpu(1).unwrap().state.cr3.unwrap();
        let mut code = Vec::new();
        for _ in 0..64 {
            code.extend_from_slice(&[0x48, 0xff, 0xc3]); // inc rbx
        }
        code.push(0xf4);
        patch(&mut board, CODE_0, &code);
        install(
            &mut board,
            0,
            long_state(CODE_0, STACK_0, cr3, false),
            FIRMWARE_EFER,
        );
        let (report, _) = run_windows_parallel(&mut board, 1_000, None).unwrap();
        assert_eq!(report.cpus[0].retired, 65);
        assert_eq!(board.vcpu(0).unwrap().state.gpr[Register::Rbx as usize], 64);
        let stats = board.turbo_engine_for(0).unwrap().stats;
        assert!(stats.runs > 0 && stats.retired > stats.runs, "{stats:?}");
    }

    /// Regression: a kick that lands while a privileged instruction (here `MOV CR3`)
    /// retires must not turn the run's exit into `Kick` before the caller applies the
    /// instruction's machine effects. The guest toggles CR3 between two roots that map
    /// the same data VA to different physical pages and increments through the VA after
    /// each toggle: a lost CR3 effect walks the old root for the increment (and the
    /// snapshot/report pair resyncs on the trampoline root), so the two physical
    /// counters diverge. A test thread pulses vCPU 0's native-stop byte for the whole
    /// run, the host-side equivalent of a peer's journal kick.
    #[test]
    fn a_kick_during_a_privileged_boundary_keeps_its_machine_effects() {
        use std::sync::atomic::AtomicBool;
        let Some(mut board) = parallel_ap_board(&[0xf4]) else {
            return;
        };
        let root_b = board.vcpu(1).unwrap().state.cr3.unwrap();
        let root_a = tables(&mut board, TABLES_0, 0x60_0000, 0);
        patch(&mut board, 0x60_0000, &[0; 4]);
        patch(&mut board, 0x80_0000, &[0; 4]);
        const ITERATIONS: u64 = 3_000;
        let mut code = Vec::new();
        code.extend_from_slice(&[0x48, 0xbb, 0x00, 0x00, 0x40, 0x00, 0x00, 0x00, 0x00, 0x00]); // mov rbx, 0x400000
        code.extend_from_slice(&[0x48, 0xb9]);
        code.extend_from_slice(&ITERATIONS.to_le_bytes()); // mov rcx, ITERATIONS
        let loop_start = code.len();
        code.extend_from_slice(&[0x48, 0xb8]);
        code.extend_from_slice(&root_b.to_le_bytes()); // mov rax, root_b
        code.extend_from_slice(&[0x0f, 0x22, 0xd8]); // mov cr3, rax
        code.extend_from_slice(&[0xff, 0x03]); // inc dword [rbx]
        code.extend_from_slice(&[0x48, 0xb8]);
        code.extend_from_slice(&root_a.to_le_bytes()); // mov rax, root_a
        code.extend_from_slice(&[0x0f, 0x22, 0xd8]); // mov cr3, rax
        code.extend_from_slice(&[0xff, 0x03]); // inc dword [rbx]
        code.extend_from_slice(&[0x48, 0xff, 0xc9]); // dec rcx
        let rel = loop_start as i64 - (code.len() as i64 + 2);
        code.extend_from_slice(&[0x75, rel as u8]); // jnz loop
        code.push(0xf4); // hlt
        patch(&mut board, CODE_0, &code);
        install(
            &mut board,
            0,
            long_state(CODE_0, STACK_0, root_a, false),
            FIRMWARE_EFER,
        );
        let stop = board.bus_mut().physical_memory().code_watch_stop_cell(0);
        let done = AtomicBool::new(false);
        // Set `done` even if the parallel run panics, so the hammer thread joins
        // instead of spinning in `thread::scope`'s join forever.
        struct DoneOnDrop<'a>(&'a AtomicBool);
        impl Drop for DoneOnDrop<'_> {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Relaxed);
            }
        }
        let (report, _) = std::thread::scope(|scope| {
            let _done_guard = DoneOnDrop(&done);
            let stop = &stop;
            let done = &done;
            scope.spawn(move || {
                while !done.load(Ordering::Relaxed) {
                    stop.store(1, Ordering::SeqCst);
                    for _ in 0..20 {
                        std::hint::spin_loop();
                    }
                    stop.store(0, Ordering::SeqCst);
                    for _ in 0..200 {
                        std::hint::spin_loop();
                    }
                }
            });
            let outcome = run_windows_parallel(&mut board, 2_000_000, None);
            done.store(true, Ordering::Relaxed);
            outcome.unwrap()
        });
        assert!(report.cpus[0].retired > 0, "{report:?}");
        assert_eq!(
            dword(&mut board, 0x60_0000),
            ITERATIONS as u32,
            "root A counter: every `MOV CR3` effect must land before its increment",
        );
        assert_eq!(
            dword(&mut board, 0x80_0000),
            ITERATIONS as u32,
            "root B counter: every `MOV CR3` effect must land before its increment",
        );
    }

    #[test]
    fn parallel_exact_irq_poll_does_not_count_the_budget_one_branch() {
        let Some(mut board) = parallel_ap_board(&[0xf4]) else {
            return;
        };
        let cr3 = board.vcpu(1).unwrap().state.cr3.unwrap();
        board.vcpu_mut(1).unwrap().state.activity = Some(CpuActivity::WaitForSipi);
        let mut code = Vec::new();
        for _ in 0..64 {
            code.extend_from_slice(&[0x48, 0xff, 0xc3]); // inc rbx
        }
        code.push(0xf4);
        patch(&mut board, CODE_0, &code);
        let mut state = long_state(CODE_0, STACK_0, cr3, false);
        state.rflags &= !(1 << 9);
        install(&mut board, 0, state, FIRMWARE_EFER);
        board.irq_source = Box::new(LateBoardIrq {
            polls: std::sync::Arc::new(AtomicUsize::new(0)),
            acknowledged: std::sync::Arc::new(AtomicUsize::new(0)),
            pending_after: 1,
        });
        let (report, _) = run_windows_parallel(&mut board, 65, None).unwrap();
        assert_eq!(report.cpus[0].retired, 65);
        let stats = board.turbo_engine_for(0).unwrap().stats;
        assert!(stats.runs > 0 && stats.retired > stats.runs, "{stats:?}");
        assert_eq!(stats.irq_observation_unknown_budget_one, 0, "{stats:?}");
        assert_eq!(
            stats.irq_observation_unknown_budget_one_if_clear, 0,
            "{stats:?}"
        );
    }

    #[test]
    fn interleaved_bsp_unstable_irq_batches_and_counts_masked_boundaries() {
        fn run(turbo: bool) -> Option<(u64, u64, u64, crate::turbo::TurboStats)> {
            let mut board = ap_board(&[0xf4], turbo)?;
            let cr3 = board.vcpu(1).unwrap().state.cr3.unwrap();
            board.vcpu_mut(1).unwrap().state.activity = Some(CpuActivity::WaitForSipi);
            let mut code = Vec::new();
            for _ in 0..64 {
                code.extend_from_slice(&[0x48, 0xff, 0xc3]);
            }
            code.push(0xf4);
            patch(&mut board, CODE_0, &code);
            let mut state = long_state(CODE_0, STACK_0, cr3, false);
            state.rflags &= !(1 << 9);
            install(&mut board, 0, state, FIRMWARE_EFER);
            board.irq_source = Box::new(LateBoardIrq {
                polls: std::sync::Arc::new(AtomicUsize::new(0)),
                acknowledged: std::sync::Arc::new(AtomicUsize::new(0)),
                pending_after: 1,
            });
            let (_, _, retired, _, _, observations) =
                run_windows_interleaved(&mut board, 65).unwrap();
            let rbx = board.vcpu(0).unwrap().state.gpr[Register::Rbx as usize];
            let stats = board
                .turbo_engine_for(0)
                .map_or_default(|engine| engine.stats);
            Some((retired, rbx, observations.irq.irq_refused_masked, stats))
        }
        let Some((retired, rbx, masked, stats)) = run(true) else {
            return;
        };
        let (ref_retired, ref_rbx, ref_masked, _) = run(false).unwrap();
        assert_eq!((retired, rbx, masked), (ref_retired, ref_rbx, ref_masked));
        assert_eq!((retired, rbx, masked), (65, 64, 65));
        assert!(stats.runs > 0 && stats.retired > stats.runs, "{stats:?}");
    }

    #[test]
    fn interleaved_bsp_unstable_irq_sti_shadow_matches_interpreter() {
        fn run(turbo: bool) -> Option<(u64, u64, u64, u64, u64, usize)> {
            let mut board = ap_board(&[0xf4], turbo)?;
            let cr3 = board.vcpu(1).unwrap().state.cr3.unwrap();
            board.vcpu_mut(1).unwrap().state.activity = Some(CpuActivity::WaitForSipi);
            fixture::system(&mut board, false);
            let mut code = Vec::new();
            for _ in 0..32 {
                code.extend_from_slice(&[0x48, 0xff, 0xc3]);
            }
            code.extend_from_slice(&[0xfb, 0x48, 0xff, 0xc3, 0xf4]); // STI, shadow INC, HLT
            patch(&mut board, CODE_0, &code);
            let mut state = long_state(CODE_0, STACK_0, cr3, true);
            state.rflags &= !(1 << 9);
            install(&mut board, 0, state, FIRMWARE_EFER);
            let acknowledged = std::sync::Arc::new(AtomicUsize::new(0));
            board.irq_source = Box::new(LateBoardIrq {
                polls: std::sync::Arc::new(AtomicUsize::new(0)),
                acknowledged: acknowledged.clone(),
                pending_after: 1,
            });
            let (_, _, retired, _, _, observations) =
                run_windows_interleaved(&mut board, 35).unwrap();
            let state = &board.vcpu(0).unwrap().state;
            Some((
                retired,
                state.rip,
                state.gpr[Register::Rbx as usize],
                observations.irq.irq_refused_masked,
                observations.irq.irq_refused_shadow,
                acknowledged.load(Ordering::SeqCst),
            ))
        }
        let Some(native) = run(true) else { return };
        assert_eq!(native, run(false).unwrap());
        assert_eq!(native.2, 33, "shadow instruction must precede delivery");
        assert_eq!(native.5, 1, "pending vector must be acknowledged");
    }

    #[test]
    fn interleaved_active_ap_batches_and_matches_interpreter() {
        fn run(turbo: bool) -> Option<(u64, u64, u64, crate::turbo::TurboStats)> {
            let mut code = Vec::new();
            for _ in 0..64 {
                code.extend_from_slice(&[0x48, 0xff, 0xc3]);
            }
            code.push(0xf4);
            let mut board = ap_board(&code, turbo)?;
            board.vcpu_mut(0).unwrap().state.activity = Some(CpuActivity::WaitForSipi);
            let (_, _, retired, _, _, observations) =
                run_windows_interleaved(&mut board, 65).unwrap();
            let rbx = board.vcpu(1).unwrap().state.gpr[Register::Rbx as usize];
            let stats = board
                .turbo_engine_for(1)
                .map_or_default(|engine| engine.stats);
            Some((retired, rbx, observations.irq.irq_refused_masked, stats))
        }
        let Some((retired, rbx, masked, stats)) = run(true) else {
            return;
        };
        let (ref_retired, ref_rbx, ref_masked, _) = run(false).unwrap();
        assert_eq!((retired, rbx, masked), (ref_retired, ref_rbx, ref_masked));
        assert_eq!((retired, rbx), (65, 64));
        assert!(stats.runs > 0 && stats.retired > stats.runs, "{stats:?}");
    }

    #[test]
    fn interleaved_unstable_irq_is_repolled_after_port_access() {
        struct UartChanged(crate::Uart16550Handle);
        impl crate::irq_source::BoardIrqSource for UartChanged {
            fn pending_vector(&self) -> Option<u8> {
                (self.0.fcr() & 1 != 0).then_some(0x30)
            }
            fn acknowledge(&mut self, _: u8) {}
            fn next_deadline_ns(&self) -> Option<u64> {
                None
            }
        }
        let mut code = Vec::new();
        for _ in 0..32 {
            code.extend_from_slice(&[0x48, 0xff, 0xc3]);
        }
        code.extend_from_slice(&[0xba, 0xfa, 3, 0, 0, 0xb0, 1, 0xee]); // enable UART FIFO
        for _ in 0..32 {
            code.extend_from_slice(&[0x48, 0xff, 0xc3]);
        }
        code.push(0xf4);
        let Some(mut board) = ap_board(&[0xf4], true) else {
            return;
        };
        let cr3 = board.vcpu(1).unwrap().state.cr3.unwrap();
        board.vcpu_mut(1).unwrap().state.activity = Some(CpuActivity::WaitForSipi);
        patch(&mut board, CODE_0, &code);
        let mut state = long_state(CODE_0, STACK_0, cr3, false);
        state.rflags &= !(1 << 9);
        install(&mut board, 0, state, FIRMWARE_EFER);
        board.irq_source = Box::new(UartChanged(board.uart()));
        let (_, _, _, _, _, observations) = run_windows_interleaved(&mut board, 68).unwrap();
        assert_eq!(board.uart().fcr() & 1, 1);
        assert!(
            observations.irq.irq_refused_masked > 0,
            "fresh poll must see the changed source"
        );
        assert_eq!(board.vcpu(0).unwrap().state.gpr[Register::Rbx as usize], 64);
    }

    fn four_busy_throughput_fixture(
        iterations: u64,
        quantum_size: u64,
        active: usize,
        two_nvme: bool,
        timed: bool,
    ) {
        use crate::parallel_run::{
            NmiPaging, ParallelConfig, ThreadRunOptions, run_threads_rooted,
        };
        use std::time::{Duration, Instant};
        const DATA: u64 = 0x30_000;
        let mut board = if two_nvme {
            let first = crate::NvmeConfig::default();
            let mut second = first.clone();
            second.serial[0] = b'X';
            second.subsystem_uuid[0] ^= 1;
            second.namespace_uuid[0] ^= 1;
            crate::firmware_board::test_parallel_two_nvme_board_with_vcpus([first, second], 4)
                .unwrap()
        } else {
            board(4)
        };
        if two_nvme {
            assert!(board.enable_pit_ioapic_irq());
            assert!(board.enable_uart_ioapic_irq4());
        }
        let cr3 = tables(&mut board, TABLES_0, 0x20_0000, 0);
        // add rax,3; add qword [rdi],1; dec ecx; jne loop; hlt.
        patch(
            &mut board,
            CODE_0,
            &[
                0x48, 0x83, 0xc0, 3, 0x48, 0x83, 0x07, 1, 0xff, 0xc9, 0x75, 0xf4, 0xf4,
            ],
        );
        for cpu in 0..4 {
            patch(&mut board, DATA + cpu as u64 * 4096, &[0; 8]);
            let mut state = long_state(CODE_0, STACK_1 + cpu as u64 * 0x1000, cr3, false);
            state.gpr[Register::Rcx as usize] = iterations;
            state.gpr[Register::Rax as usize] = 0;
            state.gpr[Register::Rdi as usize] = DATA + cpu as u64 * 4096;
            if cpu >= active {
                state.activity = Some(CpuActivity::Halted);
                state.rflags = 2;
            }
            install(&mut board, cpu, state, FIRMWARE_EFER);
        }
        board.set_execution_mode(ExecutionMode::Parallel);
        let Some(arenas) = crate::turbo::test_arena_parts(4) else {
            assert!(
                !cfg!(all(target_os = "macos", target_arch = "aarch64")),
                "MAP_JIT parts required"
            );
            return;
        };
        assert!(board.enable_turbo_parts_with_order(arenas, crate::turbo::MemoryOrder::Tso));
        if two_nvme {
            let parts = board.windows_thread_parts().unwrap();
            assert_eq!(parts.nvme.len(), 2);
            assert!(parts.irq_source.needs_device_line_refresh());
            assert!(parts.nvme.iter().all(|nvme| !nvme.doorbell_pending()));
        }
        let shared = WindowsShared::interleaved(FIRMWARE_EFER, 4);
        let observations: Vec<_> = (0..4)
            .map(|_| Mutex::new(WindowsParallelObservation::default()))
            .collect();
        let native_seen =
            std::array::from_fn::<_, 4, _>(|_| std::sync::atomic::AtomicBool::new(false));
        let quantum = |call: QuantumCall<'_, '_>| {
            assert_eq!(
                call.nvme_pending.is_some(),
                two_nvme,
                "actual SERVICE_NVME selection"
            );
            assert!(
                call.engine.is_some(),
                "each worker must have its Turbo engine"
            );
            if call.engine.as_ref().unwrap().stats.retired > 0 {
                native_seen[call.cpu].store(true, Ordering::SeqCst);
            }
            let mut local = observations[call.cpu].lock().unwrap();
            let WindowsParallelObservation { cpl3_retired, smp } = &mut *local;
            run_windows_vcpu_quantum(call, &shared, cpl3_retired, None, smp, None)
        };
        let started = timed.then(Instant::now);
        let (report, ()) = run_threads_rooted(
            &mut board,
            ParallelConfig {
                quantum: quantum_size,
                budget: active as u64 * (4 * iterations + 1) + 1,
                ..ParallelConfig::default()
            },
            &quantum,
            None,
            ThreadRunOptions {
                windows: true,
                source_free: true,
                nmi_paging: NmiPaging::Board,
                discard_startup_port_ticks: true,
                fetch_cache: true,
                frame_observer: None,
                #[cfg(any(test, feature = "s8-20-nvme-fixture"))]
                nvme_scalar: false,
            },
            |control| {
                assert!(control.wait_finished(Duration::from_secs(60)));
            },
        )
        .unwrap();
        let elapsed = started.map(|x| x.elapsed());
        assert_eq!(
            report.finished,
            crate::parallel_run::ParallelFinish::AllIdle,
            "{report:?}"
        );
        assert_eq!((report.threads_started, report.threads_exited), (4, 4));
        for cpu in 0..4 {
            let n = if cpu < active { iterations } else { 0 };
            if cpu < active {
                assert!(
                    board.turbo_engine_for(cpu).unwrap().stats.retired > 0,
                    "vCPU {cpu} must execute native instructions"
                );
            }
            assert_eq!(
                report.cpus[cpu].retired,
                if cpu < active { 4 * iterations + 1 } else { 0 }
            );
            if cpu < active {
                assert!(report.cpus[cpu].calls > 0);
            }
            assert_eq!(
                board.vcpu(cpu).unwrap().state.gpr[Register::Rax as usize],
                3 * n
            );
            assert_eq!(
                board.vcpu(cpu).unwrap().state.gpr[Register::Rcx as usize],
                if cpu < active { 0 } else { iterations }
            );
            assert_eq!(dword(&mut board, DATA + cpu as u64 * 4096), n as u32);
        }
        if let Some(elapsed) = elapsed {
            assert!(
                (0..active).all(|cpu| native_seen[cpu].load(Ordering::SeqCst)),
                "each active worker must retire native instructions"
            );
            println!(
                "q={quantum_size} active={active} iterations={iterations} wall_ns={} retired={:?} quanta={:?}",
                elapsed.as_nanos(),
                report.cpus.iter().map(|c| c.retired).collect::<Vec<_>>(),
                report.cpus.iter().map(|c| c.calls).collect::<Vec<_>>()
            );
            if two_nvme {
                println!("nvme=2 source_free=true refresh_device_lines=true service_nvme=true");
            }
        }
    }

    #[test]
    fn four_busy_throughput_smoke() {
        for active in [1, 4] {
            for q in [4096, 65_536] {
                four_busy_throughput_fixture(8, q, active, false, false);
            }
        }
    }

    #[test]
    fn four_busy_two_nvme_throughput_smoke() {
        for active in [1, 4] {
            for q in [4096, 65_536] {
                four_busy_throughput_fixture(8, q, active, true, false);
            }
        }
    }

    #[test]
    #[ignore = "release timing; run as ordinary UID at nice -5"]
    fn four_busy_throughput_benchmark() {
        let quantum_size =
            windows_parallel_quantum(4, std::env::var_os("OD_WINDOWS_2P_QUANTUM").as_deref())
                .unwrap();
        let active = match std::env::var("OD_SMP_BUSY").as_deref() {
            Ok("1") => 1,
            Ok("4") => 4,
            _ => panic!("OD_SMP_BUSY must be 1 or 4"),
        };
        let two_nvme = match std::env::var("OD_SMP_NVME").as_deref() {
            Err(std::env::VarError::NotPresent) | Ok("0") => false,
            Ok("2") => true,
            _ => panic!("OD_SMP_NVME must be 0 or 2"),
        };
        four_busy_throughput_fixture(10_000_000, quantum_size, active, two_nvme, true);
    }

    fn four_busy_ipi_fixture(rounds: u32, quantum_size: u64, timed: bool) {
        use crate::GuestPhysicalAddress;
        use crate::parallel_run::{
            NmiPaging, ParallelConfig, ThreadRunOptions, run_threads_rooted,
        };
        use std::time::{Duration, Instant};
        const DATA: u64 = 0x30_000;
        let mut board = board(4);
        fixture::system(&mut board, false);
        let cr3 = tables(&mut board, TABLES_1, 0x80_0000, 0);
        let mut code = fixture::enable_lapic();
        code.extend_from_slice(&[0x48, 0xff, 0x07, 0xeb, 0xfb]); // inc [rdi]; jmp
        patch(&mut board, CODE_0, &code);
        patch(&mut board, fixture::COUNTER_1, &[0; 4]);
        for cpu in 0..4 {
            patch(&mut board, DATA + cpu as u64 * 4096, &[0; 8]);
            let mut state = long_state(CODE_0, STACK_1 + cpu as u64 * 0x1000, cr3, true);
            state.gpr[Register::Rdi as usize] = DATA + cpu as u64 * 4096;
            install(&mut board, cpu, state, FIRMWARE_EFER);
        }
        let sender = board.local_apic_of(0).unwrap();
        let apics: Vec<_> = (0..4)
            .map(|cpu| board.local_apic_of(cpu).unwrap())
            .collect();
        board.set_execution_mode(ExecutionMode::Parallel);
        let Some(arenas) = crate::turbo::test_arena_parts(4) else {
            assert!(
                !cfg!(all(target_os = "macos", target_arch = "aarch64")),
                "MAP_JIT parts required"
            );
            return;
        };
        assert!(board.enable_turbo_parts_with_order(arenas, crate::turbo::MemoryOrder::Tso));
        let shared = WindowsShared::interleaved(FIRMWARE_EFER, 4);
        let observations: Vec<_> = (0..4)
            .map(|_| Mutex::new(WindowsParallelObservation::default()))
            .collect();
        let native_seen =
            std::array::from_fn::<_, 4, _>(|_| std::sync::atomic::AtomicBool::new(false));
        let quantum = |call: QuantumCall<'_, '_>| {
            assert!(call.engine.is_some());
            if call.engine.as_ref().unwrap().stats.retired > 0 {
                native_seen[call.cpu].store(true, Ordering::SeqCst);
            }
            let mut local = observations[call.cpu].lock().unwrap();
            let WindowsParallelObservation { cpl3_retired, smp } = &mut *local;
            run_windows_vcpu_quantum(call, &shared, cpl3_retired, None, smp, None)
        };
        let (report, (samples, stops)) = run_threads_rooted(
            &mut board,
            ParallelConfig {
                quantum: quantum_size,
                budget: u64::MAX,
                ..ParallelConfig::default()
            },
            &quantum,
            None,
            ThreadRunOptions {
                windows: true,
                source_free: true,
                nmi_paging: NmiPaging::Board,
                discard_startup_port_ticks: true,
                fetch_cache: true,
                frame_observer: None,
                #[cfg(any(test, feature = "s8-20-nvme-fixture"))]
                nvme_scalar: false,
            },
            |control| {
                let read = |at| {
                    control
                        .bus()
                        .physical_memory()
                        .load_u32(GuestPhysicalAddress::new(at))
                        .unwrap()
                };
                assert!(control.wait_until(Duration::from_secs(20), || {
                    (0..4).all(|cpu| read(DATA + cpu * 4096) > 0)
                }));
                let mut samples = Vec::new();
                let mut stops = Vec::new();
                for round in 0..rounds {
                    let cpu = 1 + (round as usize % 3);
                    let start = timed.then(Instant::now);
                    sender
                        .write_icr(0, cpu as u8, fixture::FIXED | u32::from(fixture::TO_AP))
                        .unwrap();
                    // Poll directly: wait_until parks in 500-us increments and would distort latency.
                    let deadline = Instant::now() + Duration::from_secs(20);
                    let mut polls = 0u32;
                    while read(fixture::COUNTER_1) != round + 1
                        || apics[cpu].vector_state(fixture::TO_AP) != (false, false)
                    {
                        polls = polls.wrapping_add(1);
                        if polls % 256 == 0 {
                            assert!(Instant::now() < deadline, "IPI/EOI timeout");
                        }
                        std::hint::spin_loop();
                    }
                    if let Some(start) = start {
                        samples.push(start.elapsed().as_nanos());
                    }
                    let started = timed.then(Instant::now);
                    let proof = control
                        .stop_all(Duration::from_secs(20))
                        .expect("STOP after IPI");
                    if let Some(started) = started {
                        stops.push(started.elapsed().as_nanos());
                    }
                    assert_eq!(proof.acks.len(), 4);
                    let retired = control.retired();
                    assert_eq!(control.retired(), retired);
                    control.resume();
                    assert!(control.wait_until(Duration::from_secs(20), || {
                        (0..4).all(|cpu| control.retired()[cpu] > retired[cpu])
                    }));
                }
                let proof = control
                    .stop_all(Duration::from_secs(20))
                    .expect("final STOP");
                assert_eq!(proof.acks.len(), 4);
                (samples, stops)
            },
        )
        .unwrap();
        assert_eq!(
            report.finished,
            crate::parallel_run::ParallelFinish::Stopped
        );
        assert_eq!((report.threads_started, report.threads_exited), (4, 4));
        assert_eq!(dword(&mut board, fixture::COUNTER_1), rounds);
        for cpu in 0..4 {
            assert!(
                board.turbo_engine_for(cpu).unwrap().stats.retired > 0,
                "vCPU {cpu} must execute native instructions"
            );
        }
        assert!(
            report
                .cpus
                .iter()
                .all(|cpu| cpu.retired > 0 && cpu.calls > 0)
        );
        if timed {
            assert!(
                native_seen.iter().all(|seen| seen.load(Ordering::SeqCst)),
                "all four workers must retire native instructions"
            );
            assert_eq!(samples.len(), rounds as usize);
            assert_eq!(stops.len(), rounds as usize);
            println!(
                "q={quantum_size} ipi_eoi_latency_ns={samples:?} stop_latency_ns={stops:?} retired={:?} quanta={:?}",
                report.cpus.iter().map(|c| c.retired).collect::<Vec<_>>(),
                report.cpus.iter().map(|c| c.calls).collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn four_busy_ipi_smoke() {
        four_busy_ipi_fixture(4, 4096, false);
        four_busy_ipi_fixture(4, 65_536, false);
    }

    #[test]
    #[ignore = "release timing; run as ordinary UID at nice -5"]
    fn four_busy_ipi_benchmark() {
        let quantum_size =
            windows_parallel_quantum(4, std::env::var_os("OD_WINDOWS_2P_QUANTUM").as_deref())
                .unwrap();
        four_busy_ipi_fixture(96, quantum_size, true);
    }

    #[test]
    fn parallel_guest_tsc_ping_pong_100k() {
        use crate::parallel_run::{
            NmiPaging, ParallelConfig, ThreadRunOptions, run_threads_rooted,
        };
        use std::time::Duration;
        const SHARED: u64 = 0x30_000;
        let producer = [
            0x0f, 0x31, // rdtsc
            0x48, 0xc1, 0xe2, 0x20, // shl rdx, 32
            0x48, 0x09, 0xd0, // or rax, rdx
            0x48, 0x89, 0x07, // mov [rdi], rax
            0xc7, 0x47, 8, 1, 0, 0, 0, // mov dword [rdi+8], 1
            0x83, 0x7f, 8, 0, // wait: cmp dword [rdi+8], 0
            0x75, 0xfa, // jne wait
            0xff, 0xc9, // dec ecx
            0x75, 0xe3, // jne rdtsc
            0xf4,
        ];
        let consumer = [
            0x83, 0x7f, 8, 1, // wait: cmp dword [rdi+8], 1
            0x75, 0xfa, // jne wait
            0x48, 0x8b, 0x1f, // mov rbx, [rdi]
            0x0f, 0x31, // rdtsc
            0x48, 0xc1, 0xe2, 0x20, // shl rdx, 32
            0x48, 0x09, 0xd0, // or rax, rdx
            0x48, 0x39, 0xd8, // cmp rax, rbx
            0x72, 0x0c, // jb failure
            0xc7, 0x47, 8, 0, 0, 0, 0, // mov dword [rdi+8], 0
            0xff, 0xc9, // dec ecx
            0x75, 0xde, // jne wait
            0xf4, 0xc7, 0x47, 12, 1, 0, 0, 0, // failure: mov dword [rdi+12], 1
            0xf4,
        ];
        let Some(mut board) = parallel_ap_board(&consumer) else {
            return;
        };
        let cr3 = board.vcpu(1).unwrap().state.cr3.unwrap();
        patch(&mut board, CODE_0, &producer);
        for (cpu, rip, rsp) in [(0, CODE_0, STACK_0), (1, CODE_1, STACK_1)] {
            let mut state = long_state(rip, rsp, cr3, false);
            state.gpr[Register::Rdi as usize] = SHARED;
            state.gpr[Register::Rcx as usize] = 100_000;
            install(&mut board, cpu, state, FIRMWARE_EFER);
        }
        let shared = WindowsShared::interleaved(FIRMWARE_EFER, 2);
        let observations: Vec<_> = (0..2)
            .map(|_| Mutex::new(WindowsParallelObservation::default()))
            .collect();
        let quantum = |call: QuantumCall<'_, '_>| {
            let mut local = observations[call.cpu].lock().unwrap();
            let WindowsParallelObservation { cpl3_retired, smp } = &mut *local;
            run_windows_vcpu_quantum(call, &shared, cpl3_retired, None, smp, None)
        };
        let (report, (finished, halfway)) = run_threads_rooted(
            &mut board,
            ParallelConfig {
                quantum: 4096,
                budget: 10_000_000_000,
                ..ParallelConfig::default()
            },
            &quantum,
            None,
            ThreadRunOptions {
                windows: true,
                source_free: true,
                nmi_paging: NmiPaging::Board,
                discard_startup_port_ticks: true,
                fetch_cache: true,
                frame_observer: None,
                #[cfg(any(test, feature = "s8-20-nvme-fixture"))]
                nvme_scalar: false,
            },
            |control| {
                let early = control.wait_finished(Duration::from_secs(30));
                let halfway = control.retired();
                let finished = early || control.wait_finished(Duration::from_secs(30));
                (finished, halfway)
            },
        )
        .unwrap();
        if !finished {
            let flag = board.bus_mut().read_physical(
                crate::GuestPhysicalAddress::new(SHARED + 8),
                crate::AccessWidth::Dword,
            );
            panic!(
                "guest exchange timed out: halfway retired={halfway:?}; {report:?}; flag={flag:?}; BSP={:?}; AP={:?}",
                board.vcpu(0).unwrap().state,
                board.vcpu(1).unwrap().state,
            );
        }
        assert_eq!(
            report.finished,
            crate::parallel_run::ParallelFinish::AllIdle,
            "{report:?}; BSP={:?}; AP={:?}",
            board.vcpu(0).unwrap().state,
            board.vcpu(1).unwrap().state,
        );
        assert_eq!(board.vcpu(0).unwrap().state.gpr[Register::Rcx as usize], 0);
        assert_eq!(board.vcpu(1).unwrap().state.gpr[Register::Rcx as usize], 0);
        assert_eq!(
            board
                .bus_mut()
                .read_physical(
                    crate::GuestPhysicalAddress::new(SHARED + 12),
                    crate::AccessWidth::Dword
                )
                .unwrap(),
            0
        );
    }

    #[test]
    fn parallel_busy_vcpu_wakes_sleeping_ap_at_timer_deadline() {
        parallel_timer_deadline_with_quantum(2, 4096);
    }

    #[test]
    fn parallel_four_vcpu_large_quantum_wakes_sleeping_ap_at_timer_deadline() {
        parallel_timer_deadline_with_quantum(4, 65_536);
    }

    fn parallel_timer_deadline_with_quantum(count: usize, quantum_size: u64) {
        use crate::firmware_board::vcpu_quantum::fixture::{TO_AP, system};
        use crate::idle_arbiter::SchedActivity;
        use crate::parallel_run::{
            NmiPaging, ParallelConfig, ThreadRunOptions, run_threads_rooted,
        };
        use crate::{AccessWidth, GuestPhysicalAddress, LOCAL_APIC_MMIO_BASE, MachineBus};
        use std::sync::atomic::AtomicU64;
        use std::time::Duration;
        // The busy BSP executes only RDTSC/JMP. An external arm may race a
        // quantum with uncommitted ticks; account for at most one tick per
        // two instructions plus the retired-instruction charge of that quantum.
        let max_late_ns = quantum_size + quantum_size.div_ceil(2) * 1_000;
        let mut board = if count == 2 {
            let Some(board) = parallel_ap_board(&[0xf4]) else {
                return;
            };
            board
        } else {
            let mut board = board(count);
            let cr3 = tables(&mut board, TABLES_1, 0x80_0000, 0);
            patch(&mut board, CODE_1, &[0xf4]);
            for cpu in 1..count {
                let mut state = long_state(CODE_1, STACK_1 + (cpu as u64 - 1) * 0x1000, cr3, false);
                state.activity = Some(CpuActivity::Halted);
                install(&mut board, cpu, state, FIRMWARE_EFER);
            }
            board.set_execution_mode(ExecutionMode::Parallel);
            let Some(arenas) = crate::turbo::test_arena_parts(count) else {
                assert!(
                    !cfg!(all(target_os = "macos", target_arch = "aarch64")),
                    "MAP_JIT parts required"
                );
                return;
            };
            assert!(board.enable_turbo_parts_with_order(arenas, crate::turbo::MemoryOrder::Tso));
            board
        };
        system(&mut board, false);
        let cr3 = board.vcpu(1).unwrap().state.cr3.unwrap();
        patch(&mut board, CODE_0, &[0x0f, 0x31, 0xeb, 0xfc]); // RDTSC; JMP back
        let mut bsp = long_state(CODE_0, STACK_0, cr3, false);
        bsp.rflags = 2;
        install(&mut board, 0, bsp, FIRMWARE_EFER);
        let mut ap = long_state(CODE_1, STACK_1, cr3, true);
        ap.activity = Some(CpuActivity::Halted);
        install(&mut board, 1, ap, FIRMWARE_EFER);
        let write = |bus: &MachineBus, offset, value| {
            bus.write_mmio_shared(
                1,
                GuestPhysicalAddress::new(LOCAL_APIC_MMIO_BASE + offset),
                AccessWidth::Dword,
                value,
            )
            .unwrap();
        };
        write(board.bus(), 0xf0, 0x1ff);
        write(board.bus(), 0x320, u64::from(TO_AP));
        write(board.bus(), 0x3e0, 0xb);
        let armed_time = AtomicU64::new(u64::MAX);
        let wake_time = AtomicU64::new(u64::MAX);
        let host_run_time = AtomicU64::new(u64::MAX);
        let shared = WindowsShared::interleaved(FIRMWARE_EFER, count);
        let observations: Vec<_> = (0..count)
            .map(|_| Mutex::new(WindowsParallelObservation::default()))
            .collect();
        let quantum = |call: QuantumCall<'_, '_>| {
            if call.cpu == 1 {
                armed_time.store(
                    call.env.parallel_time.as_ref().unwrap().last_timer_arm_ns(),
                    Ordering::Release,
                );
                host_run_time
                    .compare_exchange(
                        u64::MAX,
                        call.env.parallel_time.as_ref().unwrap().now_ns(),
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    )
                    .ok();
                wake_time
                    .compare_exchange(
                        u64::MAX,
                        call.env
                            .parallel_time
                            .as_ref()
                            .unwrap()
                            .first_timer_post_ns(),
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    )
                    .ok();
            }
            let mut local = observations[call.cpu].lock().unwrap();
            let WindowsParallelObservation { cpl3_retired, smp } = &mut *local;
            run_windows_vcpu_quantum(call, &shared, cpl3_retired, None, smp, None)
        };
        let (report, (deadline, observed)) = run_threads_rooted(
            &mut board,
            ParallelConfig {
                quantum: quantum_size,
                budget: 100_000_000,
                ..ParallelConfig::default()
            },
            &quantum,
            None,
            ThreadRunOptions {
                windows: true,
                source_free: true,
                nmi_paging: NmiPaging::Board,
                discard_startup_port_ticks: true,
                fetch_cache: true,
                frame_observer: None,
                #[cfg(any(test, feature = "s8-20-nvme-fixture"))]
                nvme_scalar: false,
            },
            |control| {
                assert!(
                    control.wait_until(Duration::from_secs(5), || control.activity(1)
                        == SchedActivity::Halted
                        && control.cpu_report(1).sleeps > 0)
                );
                write(control.bus(), 0x380, 100_000);
                assert!(
                    control
                        .wait_until(Duration::from_secs(5), || wake_time.load(Ordering::Acquire)
                            != u64::MAX)
                );
                (
                    armed_time.load(Ordering::Acquire),
                    wake_time.load(Ordering::Acquire),
                )
            },
        )
        .unwrap();
        assert!(report.cpus[1].wakes > 0, "{report:?}");
        let host_run = host_run_time.load(Ordering::Acquire);
        assert!(host_run >= observed);
        eprintln!("timer deadline={deadline} posted={observed} AP host-run={host_run}");
        assert!(
            observed >= deadline && observed - deadline <= max_late_ns,
            "deadline {deadline}, observed {observed}, max lateness {max_late_ns}"
        );
    }

    #[test]
    fn windows_ap_timer_write_ends_its_quantum() {
        let mut code = vec![0x48, 0xb8]; // movabs rax, LOCAL_APIC_MMIO_BASE + 0x380
        code.extend_from_slice(&(crate::LOCAL_APIC_MMIO_BASE + 0x380).to_le_bytes());
        code.extend_from_slice(&[0xba, 0x78, 0x56, 0x34, 0x12]); // mov edx, 0x12345678
        code.extend_from_slice(&[0x89, 0x10, 0xf4]); // mov [rax], edx; hlt
        let Some(mut turbo_board) = parallel_ap_board(&code) else {
            return;
        };
        let turbo = run_ap(&mut turbo_board, 20, true);
        let Some(mut interpreter_board) = parallel_ap_board(&code) else {
            unreachable!();
        };
        let interpreter = run_ap(&mut interpreter_board, 20, false);
        assert_eq!(turbo, interpreter);
        assert_eq!(turbo.retired, 3);
        assert_eq!(turbo_board.vcpu(1).unwrap().state.rip, CODE_1 + 17);
        assert_eq!(interpreter_board.vcpu(1).unwrap().state.rip, CODE_1 + 17);
    }

    struct LateBoardIrq {
        polls: std::sync::Arc<AtomicUsize>,
        acknowledged: std::sync::Arc<AtomicUsize>,
        pending_after: usize,
    }

    impl crate::irq_source::BoardIrqSource for LateBoardIrq {
        fn pending_vector(&self) -> Option<u8> {
            let polls = self.polls.fetch_add(1, Ordering::SeqCst) + 1;
            (polls >= self.pending_after && self.acknowledged.load(Ordering::SeqCst) == 0)
                .then_some(0x30)
        }

        fn acknowledge(&mut self, _vector: u8) {
            self.acknowledged.fetch_add(1, Ordering::SeqCst);
        }

        fn next_deadline_ns(&self) -> Option<u64> {
            None
        }
    }

    fn run_ap_source_probe() -> (usize, usize, u32) {
        use crate::firmware_board::vcpu_quantum::fixture;

        let mut board = board(2);
        fixture::system(&mut board, false);
        let code = [fixture::enable_lapic(), fixture::HLT_LOOP.to_vec()].concat();
        let cr3 = tables(&mut board, fixture::TABLES_1, 0x80_0000, 0);
        patch(&mut board, fixture::CODE_1, &code);
        install(
            &mut board,
            1,
            long_state(fixture::CODE_1, fixture::STACK_1, cr3, true),
            FIRMWARE_EFER,
        );
        let polls = std::sync::Arc::new(AtomicUsize::new(0));
        let acknowledged = std::sync::Arc::new(AtomicUsize::new(0));
        board.irq_source = Box::new(LateBoardIrq {
            polls: polls.clone(),
            acknowledged: acknowledged.clone(),
            pending_after: 1,
        });
        {
            let parts = board.windows_interleaved_quantum_parts().unwrap();
            let com1 = Mutex::new(parts.com1);
            let env = crate::firmware_board::vcpu_quantum::ThreadQuantumEnv {
                bus: parts.bus,
                uart: parts.uart.clone(),
                acpi_pm: parts.acpi_pm.clone(),
                pit: parts.pit.clone(),
                pit_ioapic_source: parts.pit_ioapic_source.clone(),
                stop_on_pit_write: false,
                nvme: parts.nvme.clone(),
                xhci: parts.xhci.clone(),
                nic: parts.nic.clone(),
                #[cfg(any(test, feature = "s8-20-nvme-fixture"))]
                nvme_scalar: false,
                uart_irq_source: parts.uart_irq_source,
                uart_ioapic_source: parts.uart_ioapic_source,
                rdtsc_clock: parts.rdtsc_clock,
                rdrand_source: parts.rdrand_source,
                parallel_time: None,
                com1: &com1,
                uart_pump_active: std::sync::atomic::AtomicBool::new(false),
            };
            let lapic = parts.lapic.for_cpu(1).unwrap();
            let mut consecutive_faults = 0;
            let mut stop = || false;
            let mut machine_stop = None;
            let mut guest_exit = false;
            let source = parts.irq_source;
            run_windows_vcpu_quantum(
                QuantumCall {
                    env: &env,
                    vcpu: &mut parts.vcpus[1],
                    engine: None,
                    cpu: 1,
                    lapic: &lapic,
                    source: &mut *source,
                    gate: &TestGate,
                    budget: 16,
                    deadline_cut: false,
                    consecutive_faults: &mut consecutive_faults,
                    stop: &mut stop,
                    irq_epoch: None,
                    native_stop: None,
                    kick_peer: None,
                    machine_stop: &mut machine_stop,
                    guest_exit: &mut guest_exit,
                    fetch_cache: None,
                    nvme_pending: None,
                },
                &WindowsShared::new(FIRMWARE_EFER),
                &mut 0,
                None,
                &mut WindowsSmpObservations::default(),
                None,
            )
            .unwrap();
        }
        (
            polls.load(Ordering::SeqCst),
            acknowledged.load(Ordering::SeqCst),
            fixture::dword(&mut board, fixture::COUNTER_1),
        )
    }

    #[test]
    fn windows_interleaved_does_not_offer_bsp_irq_source_to_ap() {
        // The AP has a board source with a vector ready at entry. Its own Local APIC is the only
        // source it may poll; the BSP source must remain untouched.
        let (polls, acknowledged, vectors) = run_ap_source_probe();
        assert_eq!(polls, 0, "AP must not poll the BSP source");
        assert_eq!(acknowledged, 0, "AP must not acknowledge the BSP vector");
        assert_eq!(
            vectors, 0,
            "AP's IDT handler must not receive the BSP source"
        );
    }
}
