//! The xHCI INTA line (GSI 17, level, active low) as a board interrupt source: it samples the
//! controller at the existing APIC interrupt boundaries and drives IOAPIC INTIN17, on top of
//! another source (the NVMe or UART chain).

use super::XhciHandle;
use crate::IoApicHandle;
use crate::irq_source::BoardIrqSource;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

/// The xHCI INTA line (GSI 17) between the controller and the IOAPIC, shared by the board's
/// interrupt source (which samples it at the interrupt boundaries of the boot processor) and by
/// the vCPU quanta (which publish it right after they serviced the controller, on whichever vCPU
/// ran). A failed APIC delivery does not consume the transition, so a later sample retries when
/// the route is ready.
///
/// Sampling the controller and presenting the level to the IOAPIC is one step under `serial`:
/// two vCPU threads that both changed the controller must not present their two samples in the
/// opposite order (an asserted level that the controller already dropped would stay asserted
/// until the next sample).
#[derive(Clone)]
pub(crate) struct XhciIntxLine {
    xhci: XhciHandle,
    io_apic: IoApicHandle,
    accepted_level: Arc<AtomicBool>,
    serial: Arc<Mutex<()>>,
}

impl XhciIntxLine {
    pub(crate) fn new(xhci: XhciHandle, io_apic: IoApicHandle) -> Self {
        Self {
            xhci,
            io_apic,
            accepted_level: Arc::new(AtomicBool::new(false)),
            serial: Arc::new(Mutex::new(())),
        }
    }

    pub(crate) fn xhci(&self) -> &XhciHandle {
        &self.xhci
    }

    /// Nothing can have changed since the last presentation: the level was low then and no
    /// register, input or reset has touched the controller since. One load of two flags.
    fn settled_low(&self) -> bool {
        !self.accepted_level.load(Ordering::Relaxed) && !self.xhci.level_may_have_changed()
    }

    /// Present the current level without waiting for a worker that holds the controller.
    /// `false`: the controller was busy, nothing was published. This is the sampling of the
    /// interrupt chain at the boot processor's boundaries; it costs one atomic load while the
    /// level stands low and the controller is untouched.
    pub(crate) fn publish_now(&self) -> bool {
        if self.settled_low() {
            return true;
        }
        let _serial = self.serial.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(level) = self.xhci.take_level(false) else {
            return false;
        };
        self.publish(level);
        true
    }

    /// Sample (waiting for the controller) and present: what a vCPU quantum does right after it
    /// served the controller, so that the level a guest write dropped or raised is in the IOAPIC
    /// before that guest's next instruction, whoever else holds the controller meanwhile.
    pub(crate) fn publish_waiting(&self) {
        let _serial = self.serial.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(level) = self.xhci.take_level(true) {
            self.publish(level);
        }
    }

    /// The level the IOAPIC was last given (a test's view of the line).
    #[cfg(test)]
    pub(crate) fn accepted(&self) -> bool {
        self.accepted_level.load(Ordering::Relaxed)
    }

    fn publish(&self, level: bool) {
        // Re-present an asserted level even after it was accepted: a masked IOAPIC may have
        // been reset since the last sample.
        if level || self.accepted_level.load(Ordering::Relaxed) {
            if self.io_apic.set_xhci_line(level).is_ok() {
                self.accepted_level.store(level, Ordering::Relaxed);
            } else {
                // The route is not ready: the next sample retries.
                self.xhci.signals_level_retry();
            }
        }
    }
}

/// Samples PCI INTA of the xHCI function. The controller has committed its event before the level
/// is visible here.
pub(crate) struct XhciIoapicIrqSource {
    inner: Box<dyn BoardIrqSource>,
    line: XhciIntxLine,
}

impl XhciIoapicIrqSource {
    pub(crate) fn new(inner: Box<dyn BoardIrqSource>, line: XhciIntxLine) -> Self {
        Self { inner, line }
    }

    fn sample(&self) -> bool {
        self.line.publish_now()
    }
}

impl BoardIrqSource for XhciIoapicIrqSource {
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
        // The completion of a port reset owes the guest an event: an edge of this line.
        [
            self.inner.next_deadline_ns(),
            self.line.xhci.port_deadline_ns(),
        ]
        .into_iter()
        .flatten()
        .min()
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
