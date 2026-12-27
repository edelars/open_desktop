//! The UART interrupt line through the IOAPIC INTIN4 (S4-38 "UART -> INTIN4"), on top of the PIT ->
//! IOAPIC INTIN2 source of the APIC profile (`X8664V1Stage4AApic`).
//!
//! The UART interrupt output ([`Uart16550Handle::interrupt_line`], a pure level: OUT2 and an
//! enabled pending condition, RDA or THRE) is sampled on every question the loop asks and is
//! presented to the IOAPIC as the level of INTIN4 ([`IoApicHandle::set_intin4`]), as the 8259
//! variant (`uart_pic_irq_source`, S4-39i) presents it to master IR4. Nothing of the IOAPIC and
//! the Local APIC semantics is new: the existing INTIN4 rules of `apic_pair` decide what the
//! level does. With the redirection entry 4 in the level form the request is IRR and TMR with a
//! Remote IRR until the guest's EOI, and the EOI redelivers it while the line stays high; with the
//! edge form a rising level is one edge on the vector (an edge on a set IRR bit coalesces); a
//! masked entry takes no request (the level is only recorded, unmasking a level entry whose line
//! is high delivers it). The Local APIC decides what is deliverable (`eligible`); the vector
//! delivery, the INTA-like `acknowledge` and the wake of a halted CPU are the ones of
//! [`PitIoapicIrqSource`], which this source wraps.
//!
//! The 8259 pair gets nothing from this source; the two UART sources (this one and
//! `UartPicIrqSource`) are exclusive because they wrap the two exclusive PIT sources.
//!
//! # A refused request
//!
//! `set_intin4(true)` is refused (nothing changes, the transition is not consumed) when the Local
//! APIC is disabled, or the level vector is still in IRR or ISR. The source keeps the level it
//! last presented, so the next sample tries again; the refusals are counted once per rising
//! level. The line falling is always accepted.
//!
//! # Sampling
//!
//! The sampling happens at each instruction boundary (`pending_vector`) and before a halted CPU is
//! woken (`wake_ns`), so a level that rises (IER write, an injected receive byte, the THR pump) is
//! seen between two guest instructions, and the wake of a halted CPU sees the request in IRR. The
//! board loop also samples right before and right after it pumps a THR byte to COM1, as for the
//! 8259 variant. Semantics follow the 16550 datasheet from memory and were not checked against a
//! primary source.

use crate::irq_source::BoardIrqSource;
use crate::pit_ioapic_irq_source::PitIoapicIrqSource;
use crate::{IoApicHandle, Uart16550Handle};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

struct Inner {
    pit_ioapic: PitIoapicIrqSource,
    uart: Uart16550Handle,
    io_apic: IoApicHandle,
    /// The sample state. Its lock is taken before the UART and APIC locks (MACHINE_CONTRACT.md,
    /// S6-33 lock order) and is held across the sample.
    line: Mutex<Line>,
    accepted_generation: AtomicU64,
    com2_accepted_generation: AtomicU64,
    /// The COM2 agent channel UART on INTIN3 (S11-21), with its own sample state.
    com2: Option<Com2>,
}

struct Com2 {
    uart: Uart16550Handle,
    line: Mutex<Line>,
}

#[derive(Default)]
struct Line {
    /// The UART interrupt level the IOAPIC accepted last.
    level: bool,
    /// Rising levels accepted by INTIN4 (a masked one included).
    edges: u64,
    /// Rising levels the IOAPIC refused (counted once per rise).
    refused: u64,
    /// A rise was refused and is being retried.
    refusing: bool,
}

/// The board source with the PIT on INTIN2 and the UART on INTIN4. Cloning gives a second handle
/// on the same source (the board owns one, a test keeps another to read the counters).
#[derive(Clone)]
pub(crate) struct UartIoapicIrqSource(Arc<Inner>);

impl UartIoapicIrqSource {
    /// Wraps the PIT -> INTIN2 source; `uart` and `io_apic` are the handles of the same board.
    ///
    /// `uart` is COM1 and drives INTIN4, so it must be placed on IRQ4; another line is a
    /// programming error. The COM2 line (IRQ3, INTIN3, S11-21) is added by [`Self::new_with_com2`].
    pub(crate) fn new(
        pit_ioapic: PitIoapicIrqSource,
        uart: Uart16550Handle,
        io_apic: IoApicHandle,
    ) -> Self {
        Self::build(pit_ioapic, uart, io_apic, None)
    }

    /// As [`Self::new`], and the COM2 UART (the agent channel, IRQ3) is presented to INTIN3 by the
    /// same samples. COM1 behaves exactly as without it.
    pub(crate) fn new_with_com2(
        pit_ioapic: PitIoapicIrqSource,
        uart: Uart16550Handle,
        com2: Uart16550Handle,
        io_apic: IoApicHandle,
    ) -> Self {
        assert_eq!(
            com2.port_spec().irq_line,
            3,
            "the second IOAPIC UART drives INTIN3 only"
        );
        let com2 = Com2 {
            uart: com2,
            line: Mutex::new(Line::default()),
        };
        Self::build(pit_ioapic, uart, io_apic, Some(com2))
    }

    fn build(
        pit_ioapic: PitIoapicIrqSource,
        uart: Uart16550Handle,
        io_apic: IoApicHandle,
        com2: Option<Com2>,
    ) -> Self {
        assert_eq!(
            uart.port_spec().irq_line,
            4,
            "the IOAPIC UART source drives INTIN4 with COM1"
        );
        Self(Arc::new(Inner {
            pit_ioapic,
            uart,
            io_apic,
            line: Mutex::new(Line::default()),
            accepted_generation: AtomicU64::new(u64::MAX),
            com2_accepted_generation: AtomicU64::new(u64::MAX),
            com2,
        }))
    }

    fn line(&self) -> MutexGuard<'_, Line> {
        self.0.line.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Rising levels of the UART line presented to INTIN4 and accepted so far.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn uart_edges(&self) -> u64 {
        self.line().edges
    }

    /// Rising levels INTIN4 refused (the Local APIC was disabled or the vector was busy).
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn uart_refused(&self) -> u64 {
        self.line().refused
    }

    /// A second handle on the wrapped PIT -> INTIN2 source (its counters).
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn pit_source(&self) -> PitIoapicIrqSource {
        self.0.pit_ioapic.clone()
    }

    /// Rising levels of the COM2 line accepted by INTIN3 (zero without COM2).
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn com2_edges(&self) -> u64 {
        self.0.com2.as_ref().map_or(0, |com2| {
            com2.line.lock().unwrap_or_else(|e| e.into_inner()).edges
        })
    }

    /// Samples the UART interrupt outputs and presents a change of each to its input: COM1 to
    /// INTIN4, the COM2 agent channel (when present) to INTIN3.
    pub(crate) fn sample(&self) {
        let inner = &*self.0;
        let accepted = inner.accepted_generation.load(Ordering::Acquire);
        let current = inner.uart.irq_generation();
        if accepted == u64::MAX || accepted != current {
            let mut state = self.line();
            let (level, generation) = inner.uart.irq_snapshot();
            Self::sample_line(&mut state, level, |level| inner.io_apic.set_intin4(level));
            if state.level == level {
                inner
                    .accepted_generation
                    .store(generation, Ordering::Release);
            }
        }
        if let Some(com2) = &inner.com2 {
            let mut state = com2.line.lock().unwrap_or_else(|e| e.into_inner());
            // Serialize the snapshot with its application, as for COM1, so concurrent
            // samplers cannot apply an older level after a newer one.
            let (level, generation) = com2.uart.irq_snapshot();
            Self::sample_line(&mut state, level, |level| inner.io_apic.set_intin3(level));
            if state.level == level {
                inner
                    .com2_accepted_generation
                    .store(generation, Ordering::Release);
            }
        }
    }

    fn sample_line(
        state: &mut Line,
        line: bool,
        present: impl FnOnce(bool) -> Result<(), crate::DeviceError>,
    ) {
        if line == state.level {
            if !line {
                state.refusing = false;
            }
            return;
        }
        match present(line) {
            Ok(()) => {
                state.level = line;
                state.refusing = false;
                if line {
                    state.edges += 1;
                }
            }
            Err(_) => {
                // Nothing changed in the IOAPIC; the next sample tries again.
                if !std::mem::replace(&mut state.refusing, true) {
                    state.refused += 1;
                }
            }
        }
    }
}

impl BoardIrqSource for UartIoapicIrqSource {
    fn pending_vector(&self) -> Option<u8> {
        self.sample();
        self.0.pit_ioapic.pending_vector()
    }

    fn acknowledge(&mut self, vector: u8) {
        let mut source = self.0.pit_ioapic.clone();
        source.acknowledge(vector);
    }

    fn next_deadline_ns(&self) -> Option<u64> {
        self.0.pit_ioapic.next_deadline_ns()
    }

    fn deadline_reader(&self) -> Option<crate::irq_source::DeadlineReader> {
        self.0.pit_ioapic.deadline_reader()
    }

    fn pit_write_ends_quantum(&self) -> bool {
        self.0.pit_ioapic.pit_write_ends_quantum()
    }

    fn irq0_edges(&self) -> u64 {
        self.0.pit_ioapic.irq0_edges()
    }

    fn stable_between_device_accesses(&self) -> bool {
        let inner = &*self.0;
        if !inner.pit_ioapic.stable_between_device_accesses() {
            return false;
        }
        let generation = inner.uart.irq_generation();
        let accepted = inner.accepted_generation.load(Ordering::Acquire);
        if accepted == u64::MAX || accepted != generation {
            return false;
        }
        if let Some(com2) = &inner.com2 {
            let current = com2.uart.irq_generation();
            if inner.com2_accepted_generation.load(Ordering::Acquire) != current {
                return false;
            }
        }
        true
    }

    fn wake_ns(&self) -> Option<u64> {
        self.sample();
        self.0.pit_ioapic.wake_ns()
    }
}

#[cfg(test)]
mod irq_generation_tests {
    use super::*;
    use crate::{
        AccessWidth, BusDevice, DeviceAccess, IoApic, IoSpace, LocalApic, Pit8254Devices,
        Uart16550PollingTx, UartPortSpec, VirtualClockHandle,
    };

    fn write(uart: &mut Uart16550PollingTx, offset: u64, value: u64) {
        uart.write(
            DeviceAccess {
                space: IoSpace::Pio,
                offset,
                width: AccessWidth::Byte,
            },
            value,
        )
        .unwrap();
    }

    #[test]
    fn independent_sources_clones_stale_generation_and_com2() {
        let clock = VirtualClockHandle::new(1_000_000_000).unwrap();
        let pit = Pit8254Devices::new(clock.clone());
        let lapic = LocalApic::with_cpus(2).unwrap().handle();
        let io = IoApic::new(lapic.clone());
        let pit_source = PitIoapicIrqSource::new(pit.handle.clone(), io.handle(), lapic, clock);
        let (mut uart, handle) = Uart16550PollingTx::new_with_handle();
        let (mut com2, com2_handle) = Uart16550PollingTx::new_with_handle_at(UartPortSpec::COM2);
        let first = UartIoapicIrqSource::new_with_com2(
            pit_source.clone(),
            handle.clone(),
            com2_handle.clone(),
            io.handle(),
        );
        let second = UartIoapicIrqSource::new(pit_source, handle.clone(), io.handle());
        let clone = first.clone();
        first.sample();
        assert_eq!(clone.0.accepted_generation.load(Ordering::Acquire), 0);
        assert_eq!(
            second.0.accepted_generation.load(Ordering::Acquire),
            u64::MAX
        );
        second.sample();
        // Hold the source line while the UART changes after a coherent snapshot.
        let mut line = first.line();
        let (old_level, stale) = handle.irq_snapshot();
        write(&mut uart, 4, 8);
        write(&mut uart, 1, 1);
        handle.inject_received_byte(1).unwrap();
        UartIoapicIrqSource::sample_line(&mut line, old_level, |level| {
            io.handle().set_intin4(level)
        });
        first.0.accepted_generation.store(stale, Ordering::Release);
        drop(line);
        assert_ne!(stale, handle.irq_generation());
        first.sample();
        assert!(first.line().level);
        assert_eq!(
            first.0.accepted_generation.load(Ordering::Acquire),
            handle.irq_generation()
        );
        write(&mut com2, 4, 8);
        write(&mut com2, 1, 1);
        com2_handle.inject_received_byte(2).unwrap();
        let before = first.0.com2.as_ref().unwrap().line.lock().unwrap().refused;
        first.sample();
        let state = first.0.com2.as_ref().unwrap().line.lock().unwrap();
        assert!(state.level || state.refused > before);
        drop(state);
        let barrier = Arc::new(std::sync::Barrier::new(3));
        let threads: Vec<_> = [first.clone(), clone]
            .into_iter()
            .map(|source| {
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    source.sample();
                })
            })
            .collect();
        barrier.wait();
        for thread in threads {
            thread.join().unwrap();
        }
        assert_eq!(second.0.accepted_generation.load(Ordering::Acquire), 0);
    }

    #[test]
    fn asynchronous_host_receive_clears_the_stable_answer_until_sampled() {
        let clock = VirtualClockHandle::new(1_000_000_000).unwrap();
        let pit = Pit8254Devices::new(clock.clone());
        let lapic = LocalApic::with_cpus(1).unwrap().handle();
        let io = IoApic::new(lapic.clone());
        let pit_source = PitIoapicIrqSource::new(pit.handle.clone(), io.handle(), lapic, clock);
        assert_eq!(pit_source.next_deadline_ns(), None);
        let (mut uart, handle) = Uart16550PollingTx::new_with_handle();
        let source = UartIoapicIrqSource::new(pit_source, handle.clone(), io.handle());
        source.sample();
        assert!(source.stable_between_device_accesses());
        write(&mut uart, 4, 8);
        write(&mut uart, 1, 1);
        handle.inject_received_byte(1).unwrap();
        assert!(
            !source.stable_between_device_accesses(),
            "a host receive byte must invalidate the cached answer"
        );
        source.sample();
        assert!(source.stable_between_device_accesses());
    }

    #[test]
    fn source_retries_refused_rise_at_same_generation() {
        let clock = VirtualClockHandle::new(1_000_000_000).unwrap();
        let pit = Pit8254Devices::new(clock.clone());
        let mut lapic_device = LocalApic::with_cpus(1).unwrap();
        let lapic = lapic_device.handle();
        let mut io = IoApic::new(lapic.clone());
        let mmio = |offset| DeviceAccess {
            space: IoSpace::Mmio,
            offset,
            width: AccessWidth::Dword,
        };
        lapic_device.write(mmio(0xf0), 0x1ff).unwrap();
        io.write(mmio(0), 0x18).unwrap();
        io.write(mmio(0x10), 0x51).unwrap();
        let pit_source =
            PitIoapicIrqSource::new(pit.handle.clone(), io.handle(), lapic.clone(), clock);
        let (mut uart, handle) = Uart16550PollingTx::new_with_handle();
        let source = UartIoapicIrqSource::new(pit_source, handle.clone(), io.handle());
        source.sample();
        assert_eq!(source.0.accepted_generation.load(Ordering::Acquire), 0);
        lapic.set_global_enabled(false).unwrap();
        write(&mut uart, 4, 8);
        write(&mut uart, 1, 1);
        handle.inject_received_byte(1).unwrap();
        let generation = handle.irq_generation();
        assert_ne!(generation, 0);
        source.sample();
        assert_eq!(source.uart_refused(), 1);
        assert!(!source.line().level);
        assert_ne!(
            source.0.accepted_generation.load(Ordering::Acquire),
            generation
        );
        source.sample();
        assert_eq!(source.uart_refused(), 1);
        assert_ne!(
            source.0.accepted_generation.load(Ordering::Acquire),
            generation
        );
        lapic.set_global_enabled(true).unwrap();
        lapic_device.write(mmio(0xf0), 0x1ff).unwrap();
        source.sample();
        assert_eq!(handle.irq_generation(), generation);
        assert!(source.line().level);
        assert_eq!(source.uart_edges(), 1);
        assert_eq!(source.uart_refused(), 1);
        assert_eq!(
            source.0.accepted_generation.load(Ordering::Acquire),
            generation
        );
        assert_eq!(lapic.eligible(), Some(0x51));
        source.sample();
        assert_eq!(source.uart_edges(), 1);
        assert_eq!(source.uart_refused(), 1);
    }

    #[test]
    fn rejected_level_retries_without_recounting() {
        let mut state = Line::default();
        UartIoapicIrqSource::sample_line(&mut state, true, |_| Err(crate::DeviceError::Busy));
        UartIoapicIrqSource::sample_line(&mut state, true, |_| Err(crate::DeviceError::Busy));
        assert_eq!(state.refused, 1);
        assert!(!state.level);
        UartIoapicIrqSource::sample_line(&mut state, true, |_| Ok(()));
        assert!(state.level);
        assert_eq!(state.edges, 1);
        assert_eq!(state.refused, 1);
    }
}
