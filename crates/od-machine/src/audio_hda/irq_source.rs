//! The audio controller's INTA line (GSI 19, level, active low) as a board interrupt source: it
//! samples the controller at the existing APIC interrupt boundaries and drives IOAPIC INTIN19,
//! on top of another source. Unlike the NIC, the controller has work of its own in virtual time:
//! its next stream event cuts the quantum, and its next buffer completion wakes a halted CPU.

use super::HdaHandle;
use crate::IoApicHandle;
use crate::irq_source::BoardIrqSource;
use std::cell::Cell;

/// Samples PCI INTA of the audio function. A failed APIC delivery does not consume the
/// transition, so the source can retry when the route is ready.
pub(crate) struct HdaIoapicIrqSource {
    inner: Box<dyn BoardIrqSource>,
    audio: HdaHandle,
    io_apic: IoApicHandle,
    accepted_level: Cell<bool>,
}

impl HdaIoapicIrqSource {
    pub(crate) fn new(
        inner: Box<dyn BoardIrqSource>,
        audio: HdaHandle,
        io_apic: IoApicHandle,
    ) -> Self {
        Self {
            inner,
            audio,
            io_apic,
            accepted_level: Cell::new(false),
        }
    }

    fn sample(&self) -> bool {
        let Some(level) = self.audio.try_sample_pci_interrupts() else {
            return false;
        };
        self.publish(level);
        true
    }

    fn publish(&self, level: bool) {
        // Re-present an asserted level even after it was accepted: a masked IOAPIC may have
        // been reset since the last sample.
        if (level || self.accepted_level.get()) && self.io_apic.set_audio_line(level).is_ok() {
            self.accepted_level.set(level);
        }
    }
}

fn earliest(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

impl BoardIrqSource for HdaIoapicIrqSource {
    fn needs_device_line_refresh(&self) -> bool {
        true
    }

    fn try_refresh_device_lines(&self) -> bool {
        self.sample() && self.inner.try_refresh_device_lines()
    }

    fn refresh_device_lines(&self) {
        self.publish(self.audio.sample_pci_interrupts());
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
        earliest(self.inner.next_deadline_ns(), self.audio.next_event_ns())
    }

    fn pit_write_ends_quantum(&self) -> bool {
        self.inner.pit_write_ends_quantum()
    }

    fn irq0_edges(&self) -> u64 {
        self.inner.irq0_edges()
    }

    /// A buffer completion wakes the CPU only through an open route: INTIN19 unmasked and its
    /// Remote IRR clear (an asserted line is the inner sources' business after `sample`). The
    /// board services the controller right after the idle skip, so the completion is reported
    /// (BCIS) before the next instruction boundary samples the line.
    fn wake_ns(&self) -> Option<u64> {
        self.sample();
        let completion = if self.io_apic.audio_route_open() {
            self.audio.next_interrupt_ns()
        } else {
            None
        };
        earliest(self.inner.wake_ns(), completion)
    }
}
