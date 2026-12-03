//! PCI MSI-X capability, BAR table, and pending bits for the NVMe endpoint.

use super::controller::QUEUE_SLOTS;
use crate::{AccessWidth, DeviceError, LocalApicHandle};

pub(super) const CAPABILITY_OFFSET: u8 = 0x50;
pub(super) const TABLE_OFFSET: u64 = 0x2000;
const PBA_OFFSET: u64 = 0x3000;
const ENTRY_BYTES: u64 = 16;
const ENTRY_MASKED: u128 = 1 << 96;
const ENTRY_WRITABLE: u128 = ((ENTRY_MASKED << 1) - 1) & !3;
const ENABLE: u32 = 1 << 31;
const FUNCTION_MASK: u32 = 1 << 30;
/// Trigger mode of the message data (SDM Vol. 3A 11.11.2, bit 15): 1 is level, outside the profile.
const DATA_TRIGGER_LEVEL: u32 = 1 << 15;

#[derive(Debug)]
pub(super) struct Msix {
    control: u32,
    table: [u128; QUEUE_SLOTS],
    pending: u64,
    lapic: LocalApicHandle,
}

impl Msix {
    pub(super) fn new(lapic: LocalApicHandle) -> Self {
        Self {
            control: 0,
            table: [ENTRY_MASKED; QUEUE_SLOTS],
            pending: 0,
            lapic,
        }
    }

    pub(super) fn enabled(&self) -> bool {
        self.control & ENABLE != 0
    }

    pub(super) fn config_read(&self, register: u16, width: AccessWidth) -> Option<u32> {
        const CAP: u16 = CAPABILITY_OFFSET as u16;
        const TABLE: u16 = CAP + 4;
        const PBA: u16 = CAP + 8;
        let dword = match register & !3 {
            CAP => self.control | ((QUEUE_SLOTS as u32 - 1) << 16) | 0x11,
            TABLE => TABLE_OFFSET as u32,
            PBA => PBA_OFFSET as u32,
            _ => return None,
        };
        let shift = (register & 3) * 8;
        Some((dword >> shift) & access_mask(width) as u32)
    }

    pub(super) fn write_control(&mut self, register: u16, width: AccessWidth, value: u32) {
        if register & !3 == u16::from(CAPABILITY_OFFSET) {
            let shift = (register & 3) * 8;
            let writable = ((access_mask(width) as u32) << shift) & (ENABLE | FUNCTION_MASK);
            self.control = (self.control & !writable) | ((value << shift) & writable);
        }
    }

    pub(super) fn read_bar(&self, offset: u64, width: AccessWidth) -> Result<u64, DeviceError> {
        check_alignment(offset, width)?;
        let mask = access_mask(width);
        if let Some((index, shift)) = table_location(offset) {
            return Ok((self.table[index] >> shift) as u64 & mask);
        }
        if (PBA_OFFSET..PBA_OFFSET + 8).contains(&offset) {
            return Ok((self.pending >> ((offset - PBA_OFFSET) * 8)) & mask);
        }
        Err(DeviceError::UnknownOffset)
    }

    pub(super) fn write_bar(
        &mut self,
        offset: u64,
        width: AccessWidth,
        value: u64,
    ) -> Result<(), DeviceError> {
        check_alignment(offset, width)?;
        if let Some((index, shift)) = table_location(offset) {
            let mask = u128::from(access_mask(width)) << shift;
            let writable = mask & ENTRY_WRITABLE;
            let entry = &mut self.table[index];
            *entry = (*entry & !writable) | ((u128::from(value) << shift) & writable);
            return Ok(());
        }
        if (PBA_OFFSET..PBA_OFFSET + 8).contains(&offset) {
            return Ok(()); // Pending bits are read-only.
        }
        Err(DeviceError::UnknownOffset)
    }

    pub(super) fn post(&mut self, vector: u16) {
        if self.enabled() {
            let vector = usize::from(vector);
            self.pending |= 1 << vector;
            self.try_deliver(vector);
        }
    }

    pub(super) fn deliver_pending(&mut self) {
        if self.enabled() && self.control & FUNCTION_MASK == 0 {
            let mut pending = self.pending;
            while pending != 0 {
                let vector = pending.trailing_zeros() as usize;
                self.try_deliver(vector);
                pending &= pending - 1;
            }
        }
    }

    fn try_deliver(&mut self, vector: usize) {
        let entry = self.table[vector];
        if self.control & FUNCTION_MASK != 0 || entry & ENTRY_MASKED != 0 {
            return;
        }
        let address = entry as u64;
        let data = (entry >> 64) as u32;
        // xAPIC message address (SDM Vol. 3A 11.11.1): destination ID in bits 19:12, RH (bit 3)
        // and DM (bit 2, logical) accepted since S7-32. Message data (11.11.2): the vector in bits
        // 7:0, delivery mode fixed (000) or lowest priority (001, one target) in bits 10:8, edge
        // trigger (bit 15 = 0); bit 14 is the level field, ignored for edge-triggered messages.
        // Bits 13:11 and 31:16 are reserved and not interpreted (S7-32 slice V): Windows writes
        // bit 11, the destination-mode position of an I/O APIC redirection entry, into the data
        // (0x4990 for vector 0x90). Anything else stays pending.
        let delivery_mode = (data >> 8) & 7;
        if address & !0x000F_F00C != 0xFEE0_0000
            || data & DATA_TRIGGER_LEVEL != 0
            || delivery_mode > 1
        {
            return;
        }
        let destination = (address >> 12) as u8;
        let logical = address & (1 << 2) != 0;
        if self
            .lapic
            .request_msi_edge(destination, logical, data as u8, delivery_mode == 1)
            .is_ok()
        {
            self.pending &= !(1 << vector);
        }
    }
}

fn table_location(offset: u64) -> Option<(usize, u64)> {
    let table_bytes = QUEUE_SLOTS as u64 * ENTRY_BYTES;
    if !(TABLE_OFFSET..TABLE_OFFSET + table_bytes).contains(&offset) {
        return None;
    }
    let offset = offset - TABLE_OFFSET;
    Some(((offset / ENTRY_BYTES) as usize, (offset % ENTRY_BYTES) * 8))
}

fn check_alignment(offset: u64, width: AccessWidth) -> Result<(), DeviceError> {
    if offset % u64::from(width.bytes()) != 0 {
        return Err(DeviceError::Misaligned);
    }
    Ok(())
}

fn access_mask(width: AccessWidth) -> u64 {
    u64::MAX >> (64 - width.bytes() * 8)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LocalApic;

    fn entry(msix: &mut Msix, address: u32, data: u32) {
        msix.write_bar(TABLE_OFFSET, AccessWidth::Dword, u64::from(address))
            .unwrap();
        msix.write_bar(TABLE_OFFSET + 4, AccessWidth::Dword, 0)
            .unwrap();
        msix.write_bar(TABLE_OFFSET + 8, AccessWidth::Dword, u64::from(data))
            .unwrap();
        msix.write_bar(TABLE_OFFSET + 12, AccessWidth::Dword, 0)
            .unwrap();
    }

    #[test]
    fn m1b1_logical_fixed_reaches_both_and_lowest_only_one() {
        let apic = LocalApic::with_cpus(2).unwrap();
        let cpu0 = apic.handle();
        let cpu1 = apic.handle_for(1).unwrap();
        {
            let mut pair = cpu0.0.lock().unwrap();
            for (cpu, id) in [(0, 1), (1, 2)] {
                pair.cpus[cpu].local.svr = 0x1ff;
                pair.cpus[cpu].local.ldr = id << 24;
            }
        }
        let mut msix = Msix::new(cpu0.clone());
        msix.write_control(u16::from(CAPABILITY_OFFSET) + 2, AccessWidth::Word, 0x8000);
        entry(&mut msix, 0xFEE0_3004, 0x61);
        msix.post(0);
        assert!(cpu0.vector_state(0x61).0);
        assert!(cpu1.vector_state(0x61).0);
        entry(&mut msix, 0xFEE0_3004, 0x0162);
        msix.post(0);
        assert!(cpu0.vector_state(0x62).0);
        assert!(!cpu1.vector_state(0x62).0);
        // A destination containing only the AP routes lowest-priority delivery there.
        entry(&mut msix, 0xFEE0_200C, 0x0164);
        msix.post(0);
        assert!(!cpu0.vector_state(0x64).0);
        assert!(cpu1.vector_state(0x64).0);
        assert_eq!(msix.pending & 1, 0);
        // Preserve the programmed LDR while modeling a target that refuses delivery.
        cpu1.0.lock().unwrap().cpus[1].local.global_enabled = false;
        entry(&mut msix, 0xFEE0_3004, 0x63);
        msix.post(0);
        assert!(!cpu0.vector_state(0x63).0);
        assert_ne!(msix.pending & 1, 0);
    }

    #[test]
    fn separate_instances_hold_and_deliver_pending_vectors_independently() {
        let apic = LocalApic::new();
        let handle = apic.handle();
        handle.set_global_enabled(true).unwrap();
        handle.0.lock().unwrap().cpus[0].local.svr = 0x1ff;
        let mut a = Msix::new(handle.clone());
        let mut b = Msix::new(handle.clone());
        a.write_control(u16::from(CAPABILITY_OFFSET) + 2, AccessWidth::Word, 0x8000);
        b.write_control(u16::from(CAPABILITY_OFFSET) + 2, AccessWidth::Word, 0xc000);
        entry(&mut a, 0xfee0_0000, 0x51);
        entry(&mut b, 0xfee0_0000, 0x61);
        a.post(0);
        b.post(0);
        assert!(handle.vector_state(0x51).0);
        assert!(!handle.vector_state(0x61).0);
        assert_eq!(a.pending, 0);
        assert_eq!(b.pending, 1);
        b.write_control(u16::from(CAPABILITY_OFFSET) + 2, AccessWidth::Word, 0x8000);
        b.deliver_pending();
        assert!(handle.vector_state(0x61).0);
        assert_eq!(b.pending, 0);
    }

    /// S7-32 (SDM Vol. 3A 11.11.1, 11.11.2): an MSI-X message with RH and DM set (logical) and
    /// the lowest-priority delivery mode, as Windows programs it, reaches the vCPU whose LDR the
    /// destination names; a destination naming no vCPU and the NMI delivery mode stay pending.
    #[test]
    fn s7_32_a_logical_lowest_priority_message_reaches_the_vcpu_its_ldr_names() {
        let apic = LocalApic::new();
        let handle = apic.handle();
        handle.set_global_enabled(true).unwrap();
        {
            let mut pair = handle.0.lock().unwrap();
            pair.cpus[0].local.svr = 0x1ff;
            pair.cpus[0].local.ldr = 0x01 << 24;
        }
        let mut msix = Msix::new(handle.clone());
        msix.write_control(u16::from(CAPABILITY_OFFSET) + 2, AccessWidth::Word, 0x8000);
        // Destination 0x01, RH | DM; data: lowest priority (001), vector 0x61.
        entry(&mut msix, 0xFEE0_100C, 0x0161);
        msix.post(0);
        assert_eq!(handle.pending(), Some(0x61));
        assert_eq!(msix.pending & 1, 0);
        // Destination 0x02 names no vCPU: the message stays pending.
        entry(&mut msix, 0xFEE0_200C, 0x0162);
        msix.post(0);
        assert_eq!(msix.pending & 1, 1);
        // RH = 1, DM = 0: the physical destination 0 (SDM Vol. 3A 11.11.1: RH with DM = 0 is the
        // physical form).
        entry(&mut msix, 0xFEE0_0008, 0x0064);
        msix.post(0);
        assert_eq!(msix.pending & 1, 0);
        assert!(handle.vector_state(0x64).0);
        // NMI delivery mode (100) stays pending.
        entry(&mut msix, 0xFEE0_1000, 0x0463);
        msix.post(0);
        assert_eq!(msix.pending & 1, 1);
        assert!(!handle.vector_state(0x63).0);
    }

    /// S7-32 slice V (SDM Vol. 3A 11.11.2): the reserved data bits 13:11 and 31:16 do not stop
    /// delivery. Windows programs the admin vector of `stornvme` as address `0xFEE0_100C`, data
    /// `0x4990` (bit 11 set, level field set, lowest priority, vector 0x90); before the slice the
    /// message stayed pending and the driver shut the controller down. A level-triggered message
    /// (bit 15) stays pending.
    #[test]
    fn s7_32_v_reserved_message_data_bits_are_not_interpreted() {
        let apic = LocalApic::new();
        let handle = apic.handle();
        handle.set_global_enabled(true).unwrap();
        {
            let mut pair = handle.0.lock().unwrap();
            pair.cpus[0].local.svr = 0x1ff;
            pair.cpus[0].local.ldr = 0x01 << 24;
        }
        let mut msix = Msix::new(handle.clone());
        msix.write_control(u16::from(CAPABILITY_OFFSET) + 2, AccessWidth::Word, 0x8000);
        // The entry Windows writes.
        entry(&mut msix, 0xFEE0_100C, 0x4990);
        msix.post(0);
        assert_eq!(msix.pending & 1, 0);
        assert!(handle.vector_state(0x90).0);
        // Bits 13:11 all set and the upper half set, fixed delivery mode, vector 0x91.
        entry(&mut msix, 0xFEE0_100C, 0xABCD_3891);
        msix.post(0);
        assert_eq!(msix.pending & 1, 0);
        assert!(handle.vector_state(0x91).0);
        // Level trigger (bit 15) stays pending, also with the reserved bits clear.
        entry(&mut msix, 0xFEE0_100C, 0xC192);
        msix.post(0);
        assert_eq!(msix.pending & 1, 1);
        assert!(!handle.vector_state(0x92).0);
    }
}
