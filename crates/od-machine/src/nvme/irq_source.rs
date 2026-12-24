use super::NvmeHandle;
use crate::IoApicHandle;
use crate::irq_source::BoardIrqSource;
use std::cell::Cell;

/// Samples PCI INTA at the existing APIC interrupt boundaries. The controller
/// commits the CQ entry before it is visible here. A failed APIC delivery does
/// not consume the transition, so the source can retry when the route is ready.
pub(crate) struct NvmeIoapicIrqSource {
    inner: Box<dyn BoardIrqSource>,
    nvme: NvmeHandle,
    io_apic: IoApicHandle,
    accepted_level: Cell<bool>,
    pin: usize,
}

impl NvmeIoapicIrqSource {
    pub(crate) fn new(
        inner: Box<dyn BoardIrqSource>,
        nvme: NvmeHandle,
        io_apic: IoApicHandle,
    ) -> Self {
        Self::new_at(inner, nvme, io_apic, crate::apic_pair::NVME_PIN)
            .expect("the original NVMe pin is valid")
    }

    pub(crate) fn new_at(
        inner: Box<dyn BoardIrqSource>,
        nvme: NvmeHandle,
        io_apic: IoApicHandle,
        pin: usize,
    ) -> Result<Self, crate::DeviceError> {
        io_apic.connect_nvme_line(pin)?;
        Ok(Self {
            inner,
            nvme,
            io_apic,
            accepted_level: Cell::new(false),
            pin,
        })
    }

    fn sample(&self) -> bool {
        let Some(level) = self.nvme.try_sample_pci_interrupts() else {
            return false;
        };
        self.publish(level);
        true
    }

    fn publish(&self, level: bool) {
        // Re-present an asserted level even after it was accepted: a masked
        // IOAPIC may have been reset since the last sample.
        if (level || self.accepted_level.get())
            && self.io_apic.set_nvme_line_at(self.pin, level).is_ok()
        {
            self.accepted_level.set(level);
        }
    }
}

impl BoardIrqSource for NvmeIoapicIrqSource {
    fn needs_device_line_refresh(&self) -> bool {
        true
    }

    fn try_refresh_device_lines(&self) -> bool {
        self.sample() && self.inner.try_refresh_device_lines()
    }

    fn refresh_device_lines(&self) {
        self.publish(self.nvme.sample_pci_interrupts());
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

    fn stable_between_device_accesses(&self) -> bool {
        self.inner.stable_between_device_accesses()
    }

    fn wake_ns(&self) -> Option<u64> {
        self.sample();
        self.inner.wake_ns()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{LocalApic, NvmeConfig, NvmeDevice};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    struct Inner(Arc<AtomicUsize>);
    impl BoardIrqSource for Inner {
        fn pending_vector(&self) -> Option<u8> {
            None
        }
        fn acknowledge(&mut self, _: u8) {}
        fn next_deadline_ns(&self) -> Option<u64> {
            None
        }
        fn try_refresh_device_lines(&self) -> bool {
            self.0.fetch_add(1, Ordering::Relaxed);
            true
        }
    }

    #[test]
    fn refresh_reaches_all_chained_sources() {
        let lapic = LocalApic::new().handle();
        let io = crate::IoApic::new(lapic.clone()).handle();
        let (_, a, _) = NvmeDevice::new_pci(NvmeConfig::default(), lapic.clone()).unwrap();
        let (_, b, _) = NvmeDevice::new_pci_at(NvmeConfig::default(), lapic, 0xfc04_0000).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let first = NvmeIoapicIrqSource::new(Box::new(Inner(calls.clone())), a, io.clone());
        let second = NvmeIoapicIrqSource::new_at(Box::new(first), b, io, 20).unwrap();
        assert!(second.try_refresh_device_lines());
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }
}
