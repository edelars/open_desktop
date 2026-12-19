//! The NIC INTA line (GSI 18, level, active low) as a board interrupt source: it samples the
//! NIC at the existing APIC interrupt boundaries and drives IOAPIC INTIN18, on top of
//! another source (the NVMe, xHCI or UART chain).

use super::NicHandle;
use crate::IoApicHandle;
use crate::irq_source::BoardIrqSource;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

/// Samples PCI INTA of the NIC function. The device has committed its event before the level
/// is visible here. A failed APIC delivery does not consume the transition, so the source can
/// retry when the route is ready.
#[derive(Clone)]
pub(crate) struct NicIntxLine {
    nic: NicHandle,
    io_apic: IoApicHandle,
    accepted_level: Arc<AtomicBool>,
    serial: Arc<Mutex<()>>,
}

impl NicIntxLine {
    pub(crate) fn new(nic: NicHandle, io_apic: IoApicHandle) -> Self {
        Self {
            nic,
            io_apic,
            accepted_level: Arc::new(AtomicBool::new(false)),
            serial: Arc::new(Mutex::new(())),
        }
    }

    pub(crate) fn nic(&self) -> &NicHandle {
        &self.nic
    }

    #[cfg(test)]
    pub(crate) fn accepted(&self) -> bool {
        self.accepted_level.load(Ordering::Relaxed)
    }

    fn publish(&self, level: bool) {
        if (level || self.accepted_level.load(Ordering::Relaxed))
            && self.io_apic.set_nic_line(level).is_ok()
        {
            self.accepted_level.store(level, Ordering::Relaxed);
        }
    }

    fn sample(&self) -> bool {
        let _guard = self.serial.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(level) = self.nic.try_sample_pci_interrupts() else {
            return false;
        };
        self.publish(level);
        true
    }

    pub(crate) fn publish_waiting(&self) {
        let _guard = self.serial.lock().unwrap_or_else(PoisonError::into_inner);
        self.publish(self.nic.sample_pci_interrupts());
    }
}

pub(crate) struct NicIoapicIrqSource {
    inner: Box<dyn BoardIrqSource>,
    line: NicIntxLine,
}

impl NicIoapicIrqSource {
    pub(crate) fn new(inner: Box<dyn BoardIrqSource>, line: NicIntxLine) -> Self {
        Self { inner, line }
    }
    fn sample(&self) -> bool {
        self.line.sample()
    }
}

impl BoardIrqSource for NicIoapicIrqSource {
    fn needs_device_line_refresh(&self) -> bool {
        true
    }

    fn try_refresh_device_lines(&self) -> bool {
        self.sample() && self.inner.try_refresh_device_lines()
    }

    fn refresh_device_lines(&self) {
        self.line.publish_waiting();
        self.inner.refresh_device_lines();
    }

    fn pending_vector(&self) -> Option<u8> {
        self.sample();
        self.inner.pending_vector()
    }

    fn acknowledge(&mut self, vector: u8) {
        self.inner.acknowledge(vector);
    }

    fn next_deadline_ns(&self) -> Option<u64> {
        self.inner.next_deadline_ns()
    }

    fn deadline_reader(&self) -> Option<crate::irq_source::DeadlineReader> {
        self.inner.deadline_reader()
    }

    fn pit_write_ends_quantum(&self) -> bool {
        self.inner.pit_write_ends_quantum()
    }

    fn irq0_edges(&self) -> u64 {
        self.inner.irq0_edges()
    }

    fn wake_ns(&self) -> Option<u64> {
        self.sample();
        self.inner.wake_ns()
    }
}
