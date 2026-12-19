//! xHCI controller model for the board's PCI function 00:05.0 (S8-42, slice A:
//! registers, ports, Enable/Disable Slot, No Op, command and event rings).
//! Contract: `docs/specs/XHCI_DEVICE.md`.

mod commands;
mod contexts;
mod controller;
mod device;
mod hid;
mod hid_descriptors;
pub(crate) mod irq_source;
mod ports;
mod regs;
mod ring;
mod slots;
mod storage;
#[cfg(test)]
mod tests;
mod trace;
mod transfers;
mod trb;

pub use controller::{
    HidDevices, HseCause, InvalidPort, XhciConfig, XhciDevice, XhciHandle, XhciPciFunction,
    XhciServiceReport, XhciSnapshot,
};
pub use device::{
    ControlResponse, InputEvent, InputQueueFull, InterruptStatus, UsbBulk, UsbDevice,
};
pub use hid::HidHandle;
pub use storage::{
    USB_STORAGE_MAX_READ, UsbMassStorage, UsbStorageBackend, UsbStorageError, UsbStorageRead,
};
pub use trace::{TRACE_CAPACITY, XhciTraceEvent};

/// BAR0 of PCI function 00:05.0: 64-bit non-prefetchable memory, 16 KiB, programmed at board
/// creation (contract section 2).
pub const XHCI_PCI_BAR_BASE: u64 = 0xFC00_8000;
pub const XHCI_PCI_BAR_BYTES: u64 = 0x4000;
/// PCI device number of the controller on bus 0 (function 0).
pub const XHCI_PCI_SLOT: u8 = 5;
/// Fixed route of INTA to the IO-APIC (the NVMe function uses GSI 16).
pub const XHCI_INTX_GSI: u32 = 17;
/// Duration of a root port reset: USB 2.0 7.1.7.5, TDRSTR of a root port is at least 50 ms.
pub const XHCI_USB_PORT_RESET_NS: u64 = 50_000_000;
