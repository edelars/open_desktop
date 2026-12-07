//! Bounded observation log of the controller (`docs/specs/XHCI_DEVICE.md`): what the guest asked
//! of it and when the HID devices stopped reporting. It is not guest-visible state, HCRST does not
//! clear it, and nothing reads it to decide anything: it exists to explain a run afterwards, in the
//! report of the runner.

use super::trb::{
    TRB_TYPE_ADDRESS_DEVICE, TRB_TYPE_CONFIGURE_ENDPOINT, TRB_TYPE_DISABLE_SLOT,
    TRB_TYPE_ENABLE_SLOT, TRB_TYPE_EVALUATE_CONTEXT, TRB_TYPE_NO_OP_COMMAND, TRB_TYPE_RESET_DEVICE,
    TRB_TYPE_RESET_ENDPOINT, TRB_TYPE_SET_TR_DEQUEUE_POINTER, TRB_TYPE_STOP_ENDPOINT,
};
use std::collections::VecDeque;

/// Records the log keeps; older ones are dropped (and counted). A run with active input makes
/// 90–100 records a second (a doorbell and an empty ring scan per report), so the bound must
/// cover the whole run: at 1024 the enumeration and the idle window before the input were
/// pushed out of run 23 of ISSUE-808 (2026-12-07).
pub const TRACE_CAPACITY: usize = 8192;

/// What kind of change a record reports: the command TRB type of the ring, or one of the
/// transitions the controller makes on its own.
pub const CONTROLLER_RESET: &str = "controller_reset";
pub const PORT_RESET: &str = "port_reset";
pub const HID_READY: &str = "hid_ready";
/// A doorbell the controller acted on, and one it ignored: `code` is the DCI (or the target of
/// the command ring). A driver that rings a slot and gets nothing done shows here.
pub const DOORBELL: &str = "doorbell";
pub const DOORBELL_IGNORED: &str = "doorbell_ignored";
/// What the transfer ring of an endpoint showed to `service` when it ran no TD: the TRB at the
/// dequeue pointer did not carry the expected cycle bit ([`RING_EMPTY`]), the TD was not fully
/// queued yet ([`TD_INCOMPLETE`]), or the TRB was one the model rejects ([`TRB_INVALID`], which
/// takes the endpoint to Error). A driver whose TD is rejected, or whose ring the model does not
/// see at all, is otherwise silent; `code` is the DCI and `at`/`words` the TRB.
pub const RING_EMPTY: &str = "ring_empty";
pub const TD_INCOMPLETE: &str = "td_incomplete";
pub const TRB_INVALID: &str = "trb_invalid";
/// The TRBs on both sides of the dequeue pointer of a ring the controller could not run
/// ([`TRB_BEFORE_THREE`] to [`TRB_AFTER_THREE`], 16 bytes apart): the record at the pointer says
/// nothing about where the TD the driver meant starts or ends.
pub const TRB_BEFORE_THREE: &str = "trb_before_three";
pub const TRB_BEFORE_TWO: &str = "trb_before_two";
pub const TRB_BEFORE: &str = "trb_before";
pub const TRB_AFTER: &str = "trb_after";
pub const TRB_AFTER_TWO: &str = "trb_after_two";
pub const TRB_AFTER_THREE: &str = "trb_after_three";
/// The Input Context an Address Device command pointed at, as the driver wrote it: twelve records
/// of 16 bytes, the first at the pointer itself (`at` is the address, `words` its two
/// dwords). The Context a slot got its endpoint from cannot be read back from the report.
pub const INPUT_CONTEXT: &str = "input_context";
/// The Input Context a Configure Endpoint command pointed at, as the driver wrote it (twelve
/// records like [`INPUT_CONTEXT`]): the Event Data TRB of an Interrupt IN endpoint cannot be
/// read back from the report, only the ring the model made of it.
pub const CONFIGURE_CONTEXT: &str = "configure_context";
/// The first Interrupt IN ring the controller read from an endpoint (`at` is the dequeue
/// pointer, `words` the DW2:DW3 of the TRB there): a driver that has not queued its TD yet
/// leaves zeros, and a TRB with the other cycle bit is what the model calls an empty ring.
pub const INTERRUPT_RING: &str = "interrupt_ring";
/// A Stop Endpoint of an Interrupt IN endpoint: `at` is the dequeue the model stopped the TD
/// at and `words` the DW2:DW3 of the TRB there (`code` bit 0: the DCS the model expected).
/// A driver that stops a pipe the model reports nothing on shows here: zeros are a ring without
/// a queued TD, a Normal TRB with IOC is the TD the driver is about to cancel.
pub const INTERRUPT_STOP: &str = "interrupt_stop";
/// A control TD that the controller executed: `code` is the number of Transfer Events it planned,
/// `words` the DW3 of its Status Stage and of its last Data Stage TRB (IOC, CH, IDT, type). A
/// driver that waits for an event no TRB asks for shows here, and so does the shape of the TD.
pub const CONTROL_TRANSFER: &str = "control_transfer";
/// An Interrupt IN TD that the controller executed (the first of a slot since its last pipe
/// command — Configure Endpoint, Reset Endpoint, Stop Endpoint, Set TR Dequeue Pointer — so a
/// reporting pipe does not flood the log): `code` is the number of Transfer Events it planned and
/// the completion code of each (eight bits apiece, like [`CONTROL_TRANSFER`]), `at` the parameter
/// of the first event and `words` the DW3 of its last Data TRB. A pipe that delivered a report
/// right before the driver stopped it, and one that delivered nothing, read apart here.
pub const INTERRUPT_REPORT: &str = "interrupt_report";

/// One observed change of the controller.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct XhciTraceEvent {
    /// Virtual time of the change, nanoseconds.
    pub ns: u64,
    /// The command TRB type name, or [`CONTROLLER_RESET`], [`PORT_RESET`], [`HID_READY`].
    pub what: &'static str,
    /// Slot ID of the change (0: none).
    pub slot: u8,
    /// Root port of the change, 1-based (0: none).
    pub port: u16,
    /// Completion code of a command, PORTSC of a port reset, the DCI of a transfer ring
    /// observation, 0 otherwise.
    pub code: u32,
    /// `hid_endpoints_configured()` after the change.
    pub ready: bool,
    /// Address in guest RAM the change is about: the command TRB, or the TRB (or the dequeue
    /// pointer) of a transfer ring. 0 when it is about no memory.
    pub at: u64,
    /// DW2 and DW3 of that TRB, the status and the control fields of the model: type, cycle,
    /// length, flags, slot and DCI. Both 0 when the change is about no TRB.
    pub words: [u32; 2],
}

/// The command TRB type as a name of the log.
pub(super) fn command_name(trb_type: u32) -> &'static str {
    match trb_type {
        TRB_TYPE_ENABLE_SLOT => "enable_slot",
        TRB_TYPE_DISABLE_SLOT => "disable_slot",
        TRB_TYPE_ADDRESS_DEVICE => "address_device",
        TRB_TYPE_CONFIGURE_ENDPOINT => "configure_endpoint",
        TRB_TYPE_EVALUATE_CONTEXT => "evaluate_context",
        TRB_TYPE_STOP_ENDPOINT => "stop_endpoint",
        TRB_TYPE_RESET_ENDPOINT => "reset_endpoint",
        TRB_TYPE_SET_TR_DEQUEUE_POINTER => "set_tr_dequeue_pointer",
        TRB_TYPE_RESET_DEVICE => "reset_device",
        TRB_TYPE_NO_OP_COMMAND => "no_op",
        _ => "command",
    }
}

#[derive(Debug, Default)]
pub(crate) struct XhciTrace {
    events: VecDeque<XhciTraceEvent>,
    dropped: u64,
}

impl XhciTrace {
    pub(crate) fn record(&mut self, event: XhciTraceEvent) {
        if self.events.len() == TRACE_CAPACITY {
            self.events.pop_front();
            self.dropped += 1;
        }
        self.events.push_back(event);
    }

    pub(crate) fn events(&self) -> Vec<XhciTraceEvent> {
        self.events.iter().copied().collect()
    }

    pub(crate) fn dropped(&self) -> u64 {
        self.dropped
    }
}
