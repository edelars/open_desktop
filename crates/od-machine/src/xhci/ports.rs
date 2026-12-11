//! Root hub ports of the xHCI model: two USB 2.0 ports with a Full-speed device
//! permanently attached (`docs/specs/XHCI_DEVICE.md` section 6).

const PORTSC_CCS: u32 = 1;
const PORTSC_PED: u32 = 1 << 1;
const PORTSC_PR: u32 = 1 << 4;
const PORTSC_PLS_SHIFT: u32 = 5;
const PORTSC_PP: u32 = 1 << 9;
const PORTSC_SPEED_SHIFT: u32 = 10;
const PORTSC_CSC: u32 = 1 << 17;
const PORTSC_PRC: u32 = 1 << 21;

/// PLS values the model reports: U0 once the port is enabled, Polling otherwise.
const PLS_U0: u32 = 0;
const PLS_POLLING: u32 = 7;
/// Port Speed ID 1: Full-speed (xHCI table 7-13, PSIC = 0).
const SPEED_FULL: u32 = 1;

/// State of one port. CCS is always 1; PEC, WRC, OCC, PLC and CEC are never set.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Port {
    connected: bool,
    high_speed: bool,
    ped: bool,
    pr: bool,
    reset_done_ns: u64,
    csc: bool,
    prc: bool,
    event_reported: bool,
}

impl Port {
    /// Attached, not reset: PED = 0, Polling, connect change not yet reported.
    pub(super) fn new() -> Self {
        Self {
            connected: true,
            high_speed: false,
            ped: false,
            pr: false,
            reset_done_ns: 0,
            csc: true,
            prc: false,
            event_reported: false,
        }
    }

    pub(super) fn storage(connected: bool) -> Self {
        Self {
            connected,
            high_speed: true,
            ped: false,
            pr: false,
            reset_done_ns: 0,
            csc: connected,
            prc: false,
            event_reported: false,
        }
    }

    pub(super) fn set_connected(&mut self, connected: bool) -> bool {
        if self.connected == connected {
            return false;
        }
        self.connected = connected;
        self.ped = false;
        self.pr = false;
        self.csc = true;
        self.event_reported = false;
        true
    }

    pub(super) fn portsc(&self) -> u32 {
        let pls = if self.ped && !self.pr {
            PLS_U0
        } else {
            PLS_POLLING
        };
        (if self.connected { PORTSC_CCS } else { 0 })
            | if self.ped { PORTSC_PED } else { 0 }
            | if self.pr { PORTSC_PR } else { 0 }
            | (pls << PORTSC_PLS_SHIFT)
            | PORTSC_PP
            | (if self.connected {
                if self.high_speed { 3 } else { SPEED_FULL }
            } else {
                0
            } << PORTSC_SPEED_SHIFT)
            | if self.csc { PORTSC_CSC } else { 0 }
            | if self.prc { PORTSC_PRC } else { 0 }
    }

    /// The port is enabled (PED = 1; a reset in progress clears PED).
    pub(super) fn is_enabled(&self) -> bool {
        self.ped
    }

    /// Any change bit (CSC, PRC) is set.
    pub(super) fn has_change(&self) -> bool {
        self.csc || self.prc
    }

    /// A Port Status Change Event is owed: change bits are set and no event was
    /// published since they last went from clear to set (xHCI 4.19.2, PSCEG).
    pub(super) fn event_due(&self) -> bool {
        self.has_change() && !self.event_reported
    }

    pub(super) fn mark_event_reported(&mut self) {
        self.event_reported = true;
    }

    /// The virtual time at which a running reset completes.
    pub(super) fn reset_deadline(&self) -> Option<u64> {
        self.pr.then_some(self.reset_done_ns)
    }

    /// Completes a port reset whose time has come. Returns `Some(newly_changed)` when a reset
    /// completed (the device is back in the Default state), `newly_changed` being `true` when
    /// PRC went from 0 to 1 (USBSTS.PCD).
    pub(super) fn poll(&mut self, now_ns: u64) -> Option<bool> {
        if !self.pr || now_ns < self.reset_done_ns {
            return None;
        }
        self.pr = false;
        self.ped = true;
        let newly_changed = !self.prc;
        self.prc = true;
        Some(newly_changed)
    }

    /// A PORTSC write: change bits are RW1C, PED = 1 disables the port, PR = 1
    /// starts a reset of `reset_ns` virtual nanoseconds. Everything else is
    /// read-only or not implemented. Returns what [`Self::poll`] returns: a zero-length reset
    /// completes at once.
    pub(super) fn write(&mut self, value: u32, now_ns: u64, reset_ns: u64) -> Option<bool> {
        if value & PORTSC_CSC != 0 {
            self.csc = false;
        }
        if value & PORTSC_PRC != 0 {
            self.prc = false;
        }
        if !self.has_change() {
            self.event_reported = false;
        }
        if value & PORTSC_PED != 0 && self.ped && !self.pr {
            self.ped = false;
        }
        if value & PORTSC_PR != 0 && self.connected && !self.pr {
            self.pr = true;
            self.ped = false;
            self.reset_done_ns = now_ns.saturating_add(reset_ns);
        }
        self.poll(now_ns)
    }
}
