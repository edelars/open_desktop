//! A bounded, synchronous UART register profile with single-byte RX and TX.
//!
//! This model accepts byte-wide PIO accesses only. Transmission advances only
//! when the caller explicitly invokes [`Uart16550PollingTx::transfer_holding_to_shift`]
//! and [`Uart16550PollingTx::complete_transmission`].
//!
//! S4-24e adds a bounded interrupt model: IER bit 0 (received data available)
//! and bit 1 (transmitter holding register empty), the IIR priority and clear
//! rules, and an MCR OUT2 gate for the interrupt output ([`Uart16550Handle::interrupt_line`]).
//! The line is a pure level; the session owner routes it to the IOAPIC.
//!
//! S4-38L7bq: the line control register (offset 3) stores and returns every
//! written bit, including DLAB (bit 7). With DLAB set, offsets 0 and 1 are the
//! divisor latch LSB and MSB (write and read); with DLAB clear they are
//! THR/RBR and IER. The divisor is only stored: the model has no baud rate
//! and the divisor never affects time. Semantics follow the 16550 datasheet
//! from memory and were not checked against a primary source. A THR write
//! still requires a non-zero divisor and an LCR that selects 8N1: bits 1..0 =
//! 11 (8 bits), bit 2 = 0 (one stop bit), bit 3 PEN = 0 (parity off), bit 6 = 0
//! (break off) and bit 7 DLAB = 0. Bits 4 (EPS) and 5 (stick parity) have no
//! effect while PEN = 0 and are ignored, so `0x13` passes. Otherwise the write
//! is refused with `UnsupportedConfiguration` without mutation.
//!
//! S4-38L9y: IER stores bits 3..0 (RDA, THRE, RLS, MS) and returns them;
//! bits 7..4 are dropped on write and read as 0 (a write of `0xff` reads back
//! `0x0f`). RLS became an interrupt source in S4-24f (IIR 0x06, see
//! `deliver_received_byte`); MS is stored only: the model has no modem-status
//! interrupt source, so it never changes IIR or the line. RDA and THRE behave
//! as before. Semantics follow the 16550 datasheet from memory
//! and were not checked against a primary source.
//!
//! S4-38L9z: the FIFO control register (offset 2, write) accepts any byte and
//! stores it as written except bits 2..1 (RX and TX FIFO reset, self-clearing);
//! [`Uart16550Handle::fcr`] returns the stored value (the guest cannot read
//! it: offset 2 reads IIR). The model has no FIFO queues, so the reset bits are
//! no-ops and FCR never changes IIR or the interrupt line. IIR bits 7..6 stay
//! 0 ("FIFOs not enabled") even after FCR bit 0 = 1: announcing a 16550A would
//! switch the driver to FIFO mode that the one-byte model does not implement,
//! so the driver detects a 16450 (no FIFO) instead. RBR read with an empty
//! receiver returns the last byte received (0 after reset) and has no side
//! effect on RDA or the line. Semantics follow the 16550 datasheet from memory
//! and were not checked against a primary source.
//!
//! S4-24f: the receiver line status interrupt (RLS, IER bit 2, IIR `0x06`) has
//! a source. LSR bits 1..4 hold the receive errors: OE (overrun), PE (parity),
//! FE (framing) and BI (break). OE is raised when a byte is delivered with
//! [`Uart16550Handle::deliver_received_byte`] while the receive register is
//! still full (the old byte is overwritten, as on a 16450 without FIFO); PE,
//! FE and BI are supplied by the host with that call. While any of them is set
//! and IER bit 2 is 1, IIR reads `0x06` with the highest priority (above RDA
//! and THRE) and the interrupt output follows OUT2 as before. An LSR read
//! returns the bits and clears them, which also drops the RLS condition; no
//! other access clears it. The flow-controlled [`Uart16550Handle::inject_received_byte`]
//! is unchanged and still reports `Busy` on a full register. Not modelled:
//! the modem status interrupt (IER bit 3, IIR `0x00`), loopback, FIFO and the
//! FIFO error bit (LSR bit 7). Semantics follow the 16550 datasheet from
//! memory; the register and bit names agree with the Linux `serial_reg.h`
//! header; neither was checked against the primary datasheet.
//!
//! S4-38L7br: the modem control register (offset 4) stores bit 0 (DTR), bit 1
//! (RTS), bit 2 (OUT1) and bit 3 (OUT2) and reads them back. DTR, RTS and OUT1
//! have no effect: the board has no modem and the lines are not wired, so no
//! modem signal is modelled. OUT2 keeps its S4-24e role as the gate of the
//! interrupt line. Bit 4 (LOOP, loopback) and the reserved bits 5..7 are
//! refused with `UnsupportedConfiguration` without mutation: loopback would
//! change transmit and receive behaviour and is not modelled. Semantics
//! follow the 16550 datasheet from memory and were not checked against a
//! primary source.
//!
//! S4-38L9C: the modem status register (offset 6) reads 0 and is read-only.
//! The board has no modem lines, so the CTS, DSR, RI and DCD levels
//! (bits 7..4) and the delta bits (bits 3..0) are 0; the read changes no state
//! (the real clear-on-read of the deltas is a no-op while they are 0). A write
//! is refused with `ReadOnly` without mutation, like LSR. The IER MS bit stays
//! stored only: with no line changes there is no modem-status interrupt
//! source. No loopback is modelled, so the MSR does not follow MCR. Semantics
//! follow the 16550 datasheet from memory and were not checked against a
//! primary source.

use crate::HostWake;
use crate::{AccessWidth, BusDevice, DeviceAccess, DeviceError, IoSpace};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

const UART_REGISTER_COUNT: u64 = 8;
const LCR_DLAB: u8 = 0x80;
const LCR_8N1: u8 = 0x03;
/// LCR bits that matter for an 8N1 transmit gate when PEN = 0: word length
/// (bits 1..0), stop (bit 2), PEN (bit 3), break (bit 6) and DLAB (bit 7).
/// EPS (bit 4) and stick parity (bit 5) are ignored while PEN = 0.
const LCR_TX_GATE_MASK: u8 = 0xcf;
const IIR_NO_INTERRUPT: u8 = 0x01;
const IIR_THRE: u8 = 0x02;
const IIR_RDA: u8 = 0x04;
const IIR_RLS: u8 = 0x06;
const IER_RDA: u8 = 0x01;
const IER_THRE: u8 = 0x02;
const IER_RLS: u8 = 0x04;
/// LSR overrun error (bit 1): a byte arrived while the receive register was full.
const LSR_OE: u8 = 0x02;
/// LSR receive error bits the host may attach to a delivered byte.
pub const UART_RX_ERROR_PARITY: u8 = 0x04;
pub const UART_RX_ERROR_FRAMING: u8 = 0x08;
pub const UART_RX_ERROR_BREAK: u8 = 0x10;
const RX_ERRORS_ACCEPTED: u8 = UART_RX_ERROR_PARITY | UART_RX_ERROR_FRAMING | UART_RX_ERROR_BREAK;
/// IER bits 3..0 (RDA, THRE, RLS, MS) are stored; bits 7..4 read as 0. Only
/// RDA, THRE and (since S4-24f) RLS (bit 2) have interrupt sources; MS (bit 3)
/// is stored only.
const IER_STORED: u8 = 0x0f;
/// MCR bits 0..2 (DTR, RTS, OUT1) are stored and read back only; OUT2
/// (bit 3) additionally gates the interrupt line. LOOP (bit 4) and bits 5..7
/// are refused.
const MCR_STORED_ONLY: u8 = 0x07;
const MCR_OUT2: u8 = 0x08;
const MCR_ACCEPTED: u8 = MCR_STORED_ONLY | MCR_OUT2;
/// FCR bits 2..1 (RX and TX FIFO reset) are self-clearing and not stored.
const FCR_RESET_BITS: u8 = 0x06;
/// MSR value of a board without modem lines: CTS, DSR, RI and DCD levels
/// (bits 7..4) and their deltas (bits 3..0) are all 0.
const MSR_NO_MODEM_LINES: u8 = 0x00;
const LSR_THRE: u8 = 0x20;
const LSR_TEMT: u8 = 0x40;

/// Where one UART sits on the board: the I/O base of its eight registers and the ISA interrupt line
/// its output is wired to (S4-24f). The register model itself is port-independent (it sees offsets
/// relative to its binding); the spec names the placement for the board binding, the interrupt
/// sources and the board manifest entry. COM1 is the diagnostic UART of board v0.1; COM2 is the
/// agent channel (ADR-0007). Every instance is a 16450 profile: no FIFO, see the module text.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UartPortSpec {
    /// First of the eight I/O ports.
    pub base_port: u16,
    /// The ISA IRQ line (the 8259 master input; the IOAPIC input of the identity mapping).
    pub irq_line: u8,
}

impl UartPortSpec {
    /// Ports of one UART binding (the eight 16550 registers).
    pub const PORT_BYTES: u32 = UART_REGISTER_COUNT as u32;
    /// COM1: `0x3F8`, IRQ4 (the diagnostic UART of board v0.1).
    pub const COM1: Self = Self {
        base_port: 0x3f8,
        irq_line: 4,
    };
    /// COM2: `0x2F8`, IRQ3 (the agent channel, ADR-0007).
    pub const COM2: Self = Self {
        base_port: 0x2f8,
        irq_line: 3,
    };
}

/// One synchronous UART polling device with a one-byte RX register and a
/// two-stage bounded TX path.
///
/// The device models a bounded subset of a 16550-style register layout. RX is
/// a single injected byte; there is no FIFO, interrupt delivery, or timing.
#[derive(Clone, Debug)]
pub struct Uart16550PollingTx {
    state: Arc<UartShared>,
    spec: UartPortSpec,
}

/// A safe control handle for the state owned by [`Uart16550PollingTx`].
///
/// Cloning this handle aliases the same device state. It does not create an
/// independent transmitter.
#[derive(Clone, Debug)]
pub struct Uart16550Handle {
    state: Arc<UartShared>,
    spec: UartPortSpec,
}

/// The host's wake-up of an idle run loop: a byte from the line is work for a sleeping guest.
/// Not part of the device state: all slots compare equal and a reset keeps it.
#[derive(Clone, Debug, Default)]
struct WakeSlot(Option<Arc<HostWake>>);

impl PartialEq for WakeSlot {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for WakeSlot {}

#[derive(Clone, Debug, Eq, PartialEq)]
struct UartState {
    wake: WakeSlot,
    divisor: u16,
    line_control: u8,
    scratch: u8,
    holding: Option<u8>,
    shift: Option<u8>,
    received: Option<u8>,
    /// Last byte that was received; RBR returns it while the receiver is empty.
    last_received: u8,
    /// FCR as written, without the self-clearing reset bits 2..1.
    fcr: u8,
    ier: u8,
    mcr: u8,
    thre_pending: bool,
    /// LSR bits 4..1 (BI, FE, PE, OE) until an LSR read clears them (S4-24f).
    line_errors: u8,
}

#[derive(Debug)]
struct UartShared {
    state: Mutex<UartState>,
    holding_occupied: AtomicBool,
    irq_generation: AtomicU64,
}

impl UartShared {
    fn new() -> Self {
        Self {
            state: Mutex::new(UartState::new()),
            holding_occupied: AtomicBool::new(false),
            irq_generation: AtomicU64::new(0),
        }
    }

    fn with_state<R>(&self, operation: impl FnOnce(&mut UartState) -> R) -> R {
        self.with_state_notify(|state| (operation(state), false))
    }

    fn with_state_notify<R>(&self, operation: impl FnOnce(&mut UartState) -> (R, bool)) -> R {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let before = state.holding.is_some();
        let irq_before = state.interrupt_line();
        let (result, wake) = operation(&mut state);
        if irq_before != state.interrupt_line() {
            let generation = self.irq_generation.load(Ordering::Relaxed);
            self.irq_generation
                .store(generation.saturating_add(1), Ordering::Release);
        }
        if wake {
            state.notify_host();
        }
        let after = state.holding.is_some();
        if before != after {
            self.holding_occupied.store(after, Ordering::Release);
        }
        result
    }
}

impl Uart16550PollingTx {
    /// Creates a reset transmitter placed at COM1.
    pub fn new() -> Self {
        Self::with_shared_state(UartPortSpec::COM1)
    }

    /// Creates a COM1 transmitter and a handle that aliases its state.
    pub fn new_with_handle() -> (Self, Uart16550Handle) {
        Self::new_with_handle_at(UartPortSpec::COM1)
    }

    /// Creates a transmitter placed at `spec` and a handle that aliases its state (S4-24f). The
    /// register behaviour does not depend on the placement.
    pub fn new_with_handle_at(spec: UartPortSpec) -> (Self, Uart16550Handle) {
        let state = Arc::new(UartShared::new());
        (
            Self {
                state: Arc::clone(&state),
                spec,
            },
            Uart16550Handle { state, spec },
        )
    }

    /// Where this transmitter sits on the board.
    pub const fn port_spec(&self) -> UartPortSpec {
        self.spec
    }

    /// Returns a handle to this transmitter's state.
    pub fn handle(&self) -> Uart16550Handle {
        Uart16550Handle {
            state: Arc::clone(&self.state),
            spec: self.spec,
        }
    }

    fn with_shared_state(spec: UartPortSpec) -> Self {
        Self {
            state: Arc::new(UartShared::new()),
            spec,
        }
    }

    fn snapshot(&self) -> UartState {
        self.state.with_state(|state| state.clone())
    }

    /// Moves the holding byte into an empty shift register.
    ///
    /// Returns `true` only when a byte was moved.
    pub fn transfer_holding_to_shift(&mut self) -> bool {
        self.state.with_state(UartState::transfer_holding_to_shift)
    }

    /// Completes the current shift-register byte and returns it unchanged.
    pub fn complete_transmission(&mut self) -> Option<u8> {
        self.state.with_state(UartState::complete_transmission)
    }

    /// Resets registers and discards any unfinished transmission.
    pub fn reset(&mut self) {
        self.state.with_state(UartState::reset);
    }

    /// Supplies one byte to the receive register. A full register is preserved
    /// and reports `Busy` until the guest reads the current byte.
    pub fn inject_received_byte(&mut self, value: u8) -> Result<(), DeviceError> {
        self.state.with_state_notify(|state| {
            let result = state.inject_received_byte(value);
            let wake = result.is_ok();
            (result, wake)
        })
    }

    /// Delivers one byte from the line with overrun and receive-error semantics;
    /// see [`Uart16550Handle::deliver_received_byte`].
    pub fn deliver_received_byte(&mut self, value: u8, errors: u8) -> Result<bool, DeviceError> {
        self.state.with_state_notify(|state| {
            let result = state.deliver_received_byte(value, errors);
            let wake = result.is_ok();
            (result, wake)
        })
    }
}

impl Default for Uart16550PollingTx {
    fn default() -> Self {
        Self::new()
    }
}

impl PartialEq for Uart16550PollingTx {
    fn eq(&self, other: &Self) -> bool {
        self.spec == other.spec && self.snapshot() == other.snapshot()
    }
}

impl Eq for Uart16550PollingTx {}

impl Uart16550Handle {
    /// Where the shared device sits on the board; the interrupt sources take the line from it.
    pub const fn port_spec(&self) -> UartPortSpec {
        self.spec
    }

    /// Moves the shared device's holding byte into its shift register.
    pub fn transfer_holding_to_shift(&self) -> bool {
        self.state.with_state(UartState::transfer_holding_to_shift)
    }

    /// Whether the transmit holding register is occupied. A caller-side STOP
    /// predicate uses this to end a quantum right after a THR write
    /// (FIRMWARE_BOOT.md section 11).
    pub fn holding_occupied(&self) -> bool {
        self.state.holding_occupied.load(Ordering::Acquire)
    }

    /// Completes and returns the shared device's current byte.
    pub fn complete_transmission(&self) -> Option<u8> {
        self.state.with_state(UartState::complete_transmission)
    }

    /// Resets the shared device and discards unfinished transmission state.
    pub fn reset(&self) {
        self.state.with_state(UartState::reset);
    }

    /// The UART interrupt output after the MCR OUT2 gate: a pending enabled
    /// condition (RDA or THRE) and OUT2 set. It has no side effects.
    pub fn interrupt_line(&self) -> bool {
        self.state.with_state(|state| state.interrupt_line())
    }

    pub(crate) fn irq_generation(&self) -> u64 {
        self.state.irq_generation.load(Ordering::Acquire)
    }

    pub(crate) fn irq_snapshot(&self) -> (bool, u64) {
        let state = self.state.state.lock().unwrap_or_else(|e| e.into_inner());
        (
            state.interrupt_line(),
            self.state.irq_generation.load(Ordering::Relaxed),
        )
    }

    /// LSR error bits (OE, PE, FE, BI) pending until an LSR read, without clearing them.
    pub fn line_errors(&self) -> u8 {
        self.state.with_state(|state| state.line_errors)
    }

    /// The IIR value a guest read would return now, without clearing anything.
    pub fn peek_iir(&self) -> u8 {
        self.state.with_state(|state| state.iir())
    }

    /// The byte waiting in the receive register, without consuming it.
    pub fn received_byte(&self) -> Option<u8> {
        self.state.with_state(|state| state.received)
    }

    /// The FCR value as last written (bits 2..1 are self-clearing and read as
    /// 0). The guest cannot read it: offset 2 reads IIR.
    pub fn fcr(&self) -> u8 {
        self.state.with_state(|state| state.fcr)
    }

    /// Wake `wake` whenever a byte arrives from the line (a host thread feeding a sleeping guest
    /// under [`crate::IdlePacing::Realtime`]). Kept across a reset.
    pub fn set_host_wake(&self, wake: Arc<HostWake>) {
        self.state
            .with_state(|state| state.wake = WakeSlot(Some(wake)));
    }

    /// Supplies one byte to the receive register shared with the bus device.
    pub fn inject_received_byte(&self, value: u8) -> Result<(), DeviceError> {
        self.state.with_state_notify(|state| {
            let result = state.inject_received_byte(value);
            let wake = result.is_ok();
            (result, wake)
        })
    }

    /// Delivers one byte from the line (S4-24f). Unlike
    /// [`Self::inject_received_byte`] it never reports `Busy`: a full register is
    /// overwritten and LSR OE is set. `errors` is a subset of
    /// `UART_RX_ERROR_PARITY | UART_RX_ERROR_FRAMING | UART_RX_ERROR_BREAK`; other
    /// bits are refused with `UnsupportedConfiguration` without mutation.
    /// Returns whether an overrun occurred.
    ///
    /// Limitation (not fixed): a real 16550 puts RBR = 0x00 on BREAK, while the
    /// model stores the supplied `value` as given.
    pub fn deliver_received_byte(&self, value: u8, errors: u8) -> Result<bool, DeviceError> {
        self.state.with_state_notify(|state| {
            let result = state.deliver_received_byte(value, errors);
            let wake = result.is_ok();
            (result, wake)
        })
    }
}

impl UartState {
    const fn new() -> Self {
        Self {
            wake: WakeSlot(None),
            divisor: 0,
            line_control: 0,
            scratch: 0,
            holding: None,
            shift: None,
            received: None,
            last_received: 0,
            fcr: 0,
            ier: 0,
            mcr: 0,
            thre_pending: false,
            line_errors: 0,
        }
    }

    fn transfer_holding_to_shift(&mut self) -> bool {
        if self.shift.is_some() || self.holding.is_none() {
            return false;
        }
        self.shift = self.holding.take();
        // The holding register became empty: a THRE condition arises only
        // while the guest has it enabled.
        if self.ier & IER_THRE != 0 {
            self.thre_pending = true;
        }
        true
    }

    /// Highest-priority enabled condition: RLS over RDA over THRE; independent of OUT2.
    fn iir(&self) -> u8 {
        if self.ier & IER_RLS != 0 && self.line_errors != 0 {
            IIR_RLS
        } else if self.ier & IER_RDA != 0 && self.received.is_some() {
            IIR_RDA
        } else if self.ier & IER_THRE != 0 && self.thre_pending {
            IIR_THRE
        } else {
            IIR_NO_INTERRUPT
        }
    }

    fn interrupt_line(&self) -> bool {
        self.mcr & MCR_OUT2 != 0 && self.iir() != IIR_NO_INTERRUPT
    }

    fn complete_transmission(&mut self) -> Option<u8> {
        self.shift.take()
    }

    fn reset(&mut self) {
        let wake = std::mem::take(&mut self.wake);
        *self = Self::new();
        self.wake = wake;
    }

    fn notify_host(&self) {
        if let Some(wake) = &self.wake.0 {
            wake.notify();
        }
    }

    fn inject_received_byte(&mut self, value: u8) -> Result<(), DeviceError> {
        if self.received.is_some() {
            return Err(DeviceError::Busy);
        }
        self.received = Some(value);
        Ok(())
    }

    fn deliver_received_byte(&mut self, value: u8, errors: u8) -> Result<bool, DeviceError> {
        if errors & !RX_ERRORS_ACCEPTED != 0 {
            return Err(DeviceError::UnsupportedConfiguration);
        }
        let overrun = self.received.is_some();
        self.received = Some(value);
        self.line_errors |= errors;
        if overrun {
            self.line_errors |= LSR_OE;
        }
        Ok(overrun)
    }

    fn dlab(&self) -> bool {
        self.line_control & LCR_DLAB != 0
    }

    fn line_configuration_ready(&self) -> bool {
        self.line_control & LCR_TX_GATE_MASK == LCR_8N1 && self.divisor != 0
    }

    fn line_status(&self) -> u8 {
        let mut status = 0;
        if self.received.is_some() {
            status |= 0x01; // data ready
        }
        if self.holding.is_none() {
            status |= LSR_THRE;
        }
        if self.holding.is_none() && self.shift.is_none() {
            status |= LSR_TEMT;
        }
        status
    }

    fn validate_access(access: DeviceAccess) -> Result<u8, DeviceError> {
        if access.space != IoSpace::Pio {
            return Err(DeviceError::UnsupportedSpace);
        }
        if access.width != AccessWidth::Byte {
            return Err(DeviceError::UnsupportedWidth);
        }
        if access.offset >= UART_REGISTER_COUNT {
            return Err(DeviceError::UnknownOffset);
        }
        Ok(access.offset as u8)
    }

    fn read(&mut self, access: DeviceAccess) -> Result<u64, DeviceError> {
        let offset = Self::validate_access(access)?;
        let value = match offset {
            0 if self.dlab() => self.divisor as u8,
            0 => {
                // A full receiver hands over its byte; an empty one keeps
                // showing the last received byte (S4-38L9z), without touching
                // RDA.
                if let Some(byte) = self.received.take() {
                    self.last_received = byte;
                }
                self.last_received
            }
            1 if self.dlab() => (self.divisor >> 8) as u8,
            1 => self.ier,
            2 => {
                let iir = self.iir();
                // Reading IIR acknowledges a THRE interrupt only when THRE is
                // the reported source; RDA is cleared only by reading RBR.
                if iir == IIR_THRE {
                    self.thre_pending = false;
                }
                iir
            }
            3 => self.line_control,
            4 => self.mcr,
            // An LSR read returns the receive error bits and clears them (S4-24f).
            5 => {
                let status = self.line_status() | self.line_errors;
                self.line_errors = 0;
                status
            }
            // S4-38L9C: the modem status register has no input line behind
            // it, so levels (bits 7..4) and deltas (bits 3..0) are all 0.
            // The read has no side effect: reading MSR clears the deltas,
            // which are always 0.
            6 => MSR_NO_MODEM_LINES,
            7 => self.scratch,
            _ => return Err(DeviceError::UnknownOffset),
        };
        Ok(u64::from(value))
    }

    fn write(&mut self, access: DeviceAccess, value: u64) -> Result<(), DeviceError> {
        let offset = Self::validate_access(access)?;
        let value = value as u8;

        match offset {
            0 if self.dlab() => {
                self.divisor = (self.divisor & 0xff00) | u16::from(value);
            }
            0 => {
                if !self.line_configuration_ready() {
                    return Err(DeviceError::UnsupportedConfiguration);
                }
                if self.holding.is_some() {
                    return Err(DeviceError::Busy);
                }
                self.holding = Some(value);
                self.thre_pending = false;
            }
            1 if self.dlab() => {
                self.divisor = (self.divisor & 0x00ff) | (u16::from(value) << 8);
            }
            1 => {
                // S4-38L9y: bits 3..0 (RDA, THRE, RLS, MS) are stored and read
                // back; bits 7..4 are not implemented and are dropped, so
                // they read as 0. RLS reports receive errors (S4-24f); MS is
                // stored only: the model has no modem-status interrupt source.
                let value = value & IER_STORED;
                // Enabling THRE while the holding register is empty raises
                // the condition; disabling it drops any pending condition.
                if value & IER_THRE == 0 {
                    self.thre_pending = false;
                } else if self.ier & IER_THRE == 0 && self.holding.is_none() {
                    self.thre_pending = true;
                }
                self.ier = value;
            }
            // S4-38L9z: FCR is stored (bit 0 enable, bits 7..6 trigger level);
            // the reset bits 2..1 have no queue to clear and do not stick.
            2 => self.fcr = value & !FCR_RESET_BITS,
            // S4-38L7bq: LCR stores all eight bits (word length, stop, parity,
            // break, DLAB) and reads them back. Only the THR path interprets
            // them: a THR write needs 8N1 with parity off and DLAB clear
            // (bits 4 and 5 are ignored while PEN = 0).
            3 => self.line_control = value,
            // S4-38L7br: DTR/RTS/OUT1 are stored only; OUT2 gates the line.
            4 if value & !MCR_ACCEPTED == 0 => self.mcr = value,
            // Loopback (bit 4) and reserved bits 5..7 are not modelled.
            4 => return Err(DeviceError::UnsupportedConfiguration),
            // LSR and MSR are read-only on a 16550; MSR follows the LSR rule.
            5 | 6 => return Err(DeviceError::ReadOnly),
            7 => self.scratch = value,
            _ => return Err(DeviceError::UnknownOffset),
        }
        Ok(())
    }
}

impl BusDevice for Uart16550PollingTx {
    fn read(&mut self, access: DeviceAccess) -> Result<u64, DeviceError> {
        self.state.with_state(|state| state.read(access))
    }

    fn write(&mut self, access: DeviceAccess, value: u64) -> Result<(), DeviceError> {
        self.state.with_state(|state| state.write(access, value))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn irq_generation_tracks_levels_and_saturates() {
        let (mut dev, handle) = Uart16550PollingTx::new_with_handle();
        assert_eq!(handle.irq_snapshot(), (false, 0));
        write(&mut dev, 4, 8);
        write(&mut dev, 1, 1);
        assert_eq!(handle.irq_generation(), 0);
        let wake = Arc::new(HostWake::new());
        handle.set_host_wake(wake.clone());
        let epoch = wake.epoch();
        handle.inject_received_byte(42).unwrap();
        assert!(wake.epoch() > epoch);
        assert_eq!(handle.irq_snapshot(), (true, 1));
        let epoch = wake.epoch();
        assert!(handle.inject_received_byte(43).is_err());
        assert!(handle.deliver_received_byte(43, 0x80).is_err());
        assert_eq!(wake.epoch(), epoch);
        assert_eq!(handle.irq_generation(), 1);
        assert!(handle.deliver_received_byte(44, 0).unwrap());
        assert!(wake.epoch() > epoch);
        assert_eq!(handle.irq_generation(), 1);
        dev.read(access(0)).unwrap();
        assert_eq!(handle.irq_snapshot(), (false, 2));
        write(&mut dev, 1, 2);
        assert_eq!(handle.irq_snapshot(), (true, 3));
        dev.read(access(2)).unwrap();
        assert_eq!(handle.irq_snapshot(), (false, 4));
        setup_8n1_divisor(&mut dev);
        write(&mut dev, 0, 55);
        assert_eq!(handle.irq_generation(), 4);
        assert!(handle.transfer_holding_to_shift());
        assert_eq!(handle.irq_snapshot(), (true, 5));
        assert_eq!(handle.complete_transmission(), Some(55));
        assert_eq!(handle.irq_generation(), 5);
        handle.reset();
        assert_eq!(handle.irq_snapshot(), (false, 6));
        handle
            .state
            .irq_generation
            .store(u64::MAX - 1, Ordering::Release);
        write(&mut dev, 4, 8);
        write(&mut dev, 1, 2);
        assert_eq!(handle.irq_generation(), u64::MAX);
        handle.reset();
        assert_eq!(handle.irq_generation(), u64::MAX);
    }

    fn access(offset: u64) -> DeviceAccess {
        DeviceAccess {
            space: IoSpace::Pio,
            offset,
            width: AccessWidth::Byte,
        }
    }

    fn write(device: &mut Uart16550PollingTx, offset: u64, value: u8) {
        device.write(access(offset), u64::from(value)).unwrap();
    }

    /// A byte from the line is work for a sleeping guest from a host thread: it wakes the
    /// real-time idle wait, also after a reset of the device.
    #[test]
    fn a_received_byte_wakes_the_host_wait() {
        let (mut device, handle) = Uart16550PollingTx::new_with_handle();
        let wake = Arc::new(HostWake::new());
        handle.set_host_wake(wake.clone());
        let seen = wake.epoch();
        handle.inject_received_byte(b'a').unwrap();
        assert!(wake.epoch() > seen, "inject_received_byte");
        let seen = wake.epoch();
        handle.deliver_received_byte(b'b', 0).unwrap();
        assert!(wake.epoch() > seen, "deliver_received_byte");
        device.reset();
        let seen = wake.epoch();
        device.inject_received_byte(b'c').unwrap();
        assert!(wake.epoch() > seen, "after a reset");
    }

    fn setup_8n1_divisor(device: &mut Uart16550PollingTx) {
        write(device, 3, 0x83);
        write(device, 0, 0x34);
        write(device, 1, 0x12);
        write(device, 3, 0x03);
    }

    #[test]
    fn holding_poll_follows_clones_transfer_and_both_reset_paths() {
        let (mut device, handle) = Uart16550PollingTx::new_with_handle();
        let other = handle.clone();
        setup_8n1_divisor(&mut device);
        assert!(!other.holding_occupied());
        write(&mut device, 0, b'a');
        assert!(handle.holding_occupied());
        assert!(other.transfer_holding_to_shift());
        assert!(!handle.holding_occupied());
        assert_eq!(other.complete_transmission(), Some(b'a'));
        write(&mut device, 0, b'b');
        assert!(other.holding_occupied());
        device.reset();
        assert!(!handle.holding_occupied());
        setup_8n1_divisor(&mut device);
        write(&mut device, 0, b'c');
        assert!(other.holding_occupied());
        handle.reset();
        assert!(!other.holding_occupied());
        setup_8n1_divisor(&mut device);
        write(&mut device, 0, b'd');
        assert!(device.transfer_holding_to_shift());
        assert!(!other.holding_occupied());
    }

    #[test]
    fn reset_status_is_empty_and_instance_state_is_isolated() {
        let mut first = Uart16550PollingTx::new();
        let mut second = Uart16550PollingTx::new();

        assert_eq!(first.read(access(5)), Ok(0x60));
        assert_eq!(second.read(access(5)), Ok(0x60));
        setup_8n1_divisor(&mut first);
        write(&mut first, 0, 0xff);
        assert_eq!(first.read(access(5)), Ok(0x00));
        assert_eq!(second.read(access(5)), Ok(0x60));
        assert_eq!(first.complete_transmission(), None);
        assert_eq!(second.complete_transmission(), None);
    }

    #[test]
    fn cloned_device_aliases_state_instead_of_copying_transmitter() {
        let mut device = Uart16550PollingTx::new();
        let mut alias = device.clone();
        setup_8n1_divisor(&mut device);
        write(&mut device, 0, 0xff);
        assert_eq!(alias.read(access(5)), Ok(0x00));
        alias.reset();
        assert_eq!(device.read(access(5)), Ok(0x60));
    }

    #[test]
    fn divisor_writes_do_not_emit_bytes_and_dlab_selects_registers() {
        let mut device = Uart16550PollingTx::new();
        write(&mut device, 3, 0x83);
        write(&mut device, 0, 0x34);
        write(&mut device, 1, 0x12);

        assert_eq!(device.read(access(0)), Ok(0x34));
        assert_eq!(device.read(access(1)), Ok(0x12));
        assert_eq!(device.complete_transmission(), None);
        assert_eq!(device.read(access(5)), Ok(0x60));

        write(&mut device, 3, 0x03);
        write(&mut device, 1, 0x00);
        write(&mut device, 2, 0x00);
        assert_eq!(device.read(access(1)), Ok(0));
        assert_eq!(device.read(access(2)), Ok(0x01));
        assert_eq!(device.read(access(3)), Ok(0x03));
    }

    #[test]
    fn holding_and_shift_registers_preserve_literal_bytes_and_status() {
        let mut device = Uart16550PollingTx::new();
        setup_8n1_divisor(&mut device);

        for (byte, status_during_shift) in [(0x00, 0x20), (0x0a, 0x20), (0xff, 0x20)] {
            write(&mut device, 0, byte);
            assert_eq!(device.read(access(5)), Ok(0x00));
            assert!(device.transfer_holding_to_shift());
            assert_eq!(device.read(access(5)), Ok(status_during_shift));
            assert!(!device.transfer_holding_to_shift());
            assert_eq!(device.complete_transmission(), Some(byte));
            assert_eq!(device.read(access(5)), Ok(0x60));
        }
    }

    #[test]
    fn busy_write_and_unsupported_configuration_are_atomic() {
        let mut device = Uart16550PollingTx::new();
        assert_eq!(
            device.write(access(0), 0x41),
            Err(DeviceError::UnsupportedConfiguration)
        );
        setup_8n1_divisor(&mut device);
        write(&mut device, 0, 0x41);
        assert_eq!(device.write(access(0), 0x42), Err(DeviceError::Busy));
        assert_eq!(device.read(access(5)), Ok(0x00));
        assert!(device.transfer_holding_to_shift());
        write(&mut device, 0, 0x42);
        assert_eq!(device.read(access(5)), Ok(0x00));
        assert_eq!(device.complete_transmission(), Some(0x41));
        assert_eq!(device.read(access(5)), Ok(0x00));
        assert!(device.transfer_holding_to_shift());
        assert_eq!(device.complete_transmission(), Some(0x42));
        assert_eq!(device.read(access(5)), Ok(0x60));

        // FCR = 1 (FIFO enable) is accepted since S4-38L9z (the IER = 0x04
        // refusal became execution in S4-38L9y); neither touches TX state.
        write(&mut device, 2, 1);
        assert_eq!(device.read(access(5)), Ok(0x60));
        assert_eq!(device.complete_transmission(), None);
    }

    #[test]
    fn reads_do_not_advance_transmission_and_reset_discards_pending_bytes() {
        let mut device = Uart16550PollingTx::new();
        setup_8n1_divisor(&mut device);
        write(&mut device, 0, 0x00);
        assert_eq!(device.read(access(5)), Ok(0x00));
        assert_eq!(device.read(access(2)), Ok(0x01));
        assert_eq!(device.read(access(3)), Ok(0x03));
        assert_eq!(device.read(access(7)), Ok(0));
        assert_eq!(device.read(access(5)), Ok(0x00));
        assert!(device.transfer_holding_to_shift());
        assert_eq!(device.read(access(5)), Ok(0x20));
        write(&mut device, 0, 0xff);
        assert_eq!(device.read(access(5)), Ok(0x00));
        assert_eq!(device.read(access(2)), Ok(0x01));
        device.reset();
        assert_eq!(device.read(access(5)), Ok(0x60));
        assert_eq!(device.complete_transmission(), None);
        assert_eq!(device.read(access(3)), Ok(0));
        assert_eq!(device.read(access(7)), Ok(0));
        assert_eq!(device.read(access(0)), Ok(0));
    }

    #[test]
    fn unsupported_spaces_widths_and_register_directions_are_explicit() {
        let mut device = Uart16550PollingTx::new();
        let mut unsupported_space = access(5);
        unsupported_space.space = IoSpace::Mmio;
        assert_eq!(
            device.read(unsupported_space),
            Err(DeviceError::UnsupportedSpace)
        );
        let mut unsupported_width = access(5);
        unsupported_width.width = AccessWidth::Word;
        assert_eq!(
            device.read(unsupported_width),
            Err(DeviceError::UnsupportedWidth)
        );
        assert_eq!(device.read(access(8)), Err(DeviceError::UnknownOffset));
        assert_eq!(device.read(access(4)), Ok(0));
        assert_eq!(
            device.write(access(4), 0x10),
            Err(DeviceError::UnsupportedConfiguration)
        );
        assert_eq!(device.write(access(5), 0x20), Err(DeviceError::ReadOnly));
        assert_eq!(device.read(access(0)), Ok(0));
        // S4-38L9C: offset 6 is the modem status register and reads 0.
        assert_eq!(device.read(access(6)), Ok(0));
        assert_eq!(device.read(access(5)), Ok(0x60));
    }

    fn read(device: &mut Uart16550PollingTx, offset: u64) -> u8 {
        device.read(access(offset)).unwrap() as u8
    }

    #[test]
    fn ier_stores_bits_0_to_3_and_mcr_accepts_only_bits_0_to_3() {
        let mut device = Uart16550PollingTx::new();
        for value in 0x00..=0x0f_u8 {
            write(&mut device, 1, value);
            assert_eq!(read(&mut device, 1), value);
        }
        write(&mut device, 1, 0x03);
        write(&mut device, 4, 0x08);
        assert_eq!(read(&mut device, 4), 0x08);
        for value in [0x10_u8, 0x18, 0x20, 0x40, 0x80, 0xff] {
            assert_eq!(
                device.write(access(4), u64::from(value)),
                Err(DeviceError::UnsupportedConfiguration)
            );
            assert_eq!(read(&mut device, 4), 0x08);
        }
        // With DLAB set offset 1 is DLM and does not touch IER.
        write(&mut device, 3, 0x83);
        write(&mut device, 1, 0x00);
        write(&mut device, 3, 0x03);
        assert_eq!(read(&mut device, 1), 0x03);
    }

    #[test]
    fn rda_interrupt_requires_ier_and_clears_only_by_rbr_read() {
        let handle_owner = Uart16550PollingTx::new();
        let handle = handle_owner.handle();
        let mut device = handle_owner;
        write(&mut device, 4, 0x08);
        device.inject_received_byte(0x5a).unwrap();
        // IER = 0: the condition exists but is not reported or signalled.
        assert_eq!(read(&mut device, 2), 0x01);
        assert!(!handle.interrupt_line());
        write(&mut device, 1, 0x01);
        assert_eq!(handle.peek_iir(), 0x04);
        assert!(handle.interrupt_line());
        // Reading IIR is repeatable and does not clear RDA.
        assert_eq!(read(&mut device, 2), 0x04);
        assert_eq!(read(&mut device, 2), 0x04);
        assert!(handle.interrupt_line());
        assert_eq!(read(&mut device, 0), 0x5a);
        assert_eq!(read(&mut device, 2), 0x01);
        assert!(!handle.interrupt_line());
        // Disabling IER drops the line for a newly pending byte as well.
        device.inject_received_byte(0x11).unwrap();
        assert!(handle.interrupt_line());
        write(&mut device, 1, 0x00);
        assert!(!handle.interrupt_line());
        assert_eq!(read(&mut device, 2), 0x01);
    }

    #[test]
    fn out2_gates_only_the_line_not_the_iir() {
        let mut device = Uart16550PollingTx::new();
        let handle = device.handle();
        write(&mut device, 1, 0x01);
        device.inject_received_byte(0x01).unwrap();
        assert_eq!(read(&mut device, 2), 0x04);
        assert!(!handle.interrupt_line());
        write(&mut device, 4, 0x08);
        assert!(handle.interrupt_line());
        write(&mut device, 4, 0x00);
        assert!(!handle.interrupt_line());
        assert_eq!(handle.peek_iir(), 0x04);
    }

    #[test]
    fn thre_interrupt_raises_on_enable_and_after_transfer_and_clears_by_iir_or_thr() {
        let mut device = Uart16550PollingTx::new();
        let handle = device.handle();
        setup_8n1_divisor(&mut device);
        write(&mut device, 4, 0x08);
        assert!(!handle.interrupt_line());
        // Enabling THRE with an empty holding register raises it.
        write(&mut device, 1, 0x02);
        assert!(handle.interrupt_line());
        assert_eq!(read(&mut device, 2), 0x02);
        // IIR read acknowledged the THRE source.
        assert_eq!(read(&mut device, 2), 0x01);
        assert!(!handle.interrupt_line());
        // THR write clears nothing pending but arms the next empty edge.
        write(&mut device, 0, 0x41);
        assert!(!handle.interrupt_line());
        assert!(device.transfer_holding_to_shift());
        assert!(handle.interrupt_line());
        // A THR write also acknowledges a pending THRE condition.
        write(&mut device, 0, 0x42);
        assert!(!handle.interrupt_line());
        assert_eq!(read(&mut device, 2), 0x01);
        // Disabling THRE drops a pending condition.
        assert_eq!(device.complete_transmission(), Some(0x41));
        assert!(device.transfer_holding_to_shift());
        assert!(handle.interrupt_line());
        write(&mut device, 1, 0x00);
        assert!(!handle.interrupt_line());
    }

    #[test]
    fn rda_has_priority_over_thre_and_iir_read_keeps_rda() {
        let mut device = Uart16550PollingTx::new();
        let handle = device.handle();
        write(&mut device, 4, 0x08);
        write(&mut device, 1, 0x03);
        device.inject_received_byte(0x77).unwrap();
        assert_eq!(read(&mut device, 2), 0x04);
        // RDA reported, so the IIR read must not have acknowledged THRE.
        assert_eq!(read(&mut device, 0), 0x77);
        assert_eq!(read(&mut device, 2), 0x02);
        assert_eq!(read(&mut device, 2), 0x01);
        assert!(!handle.interrupt_line());
        device.reset();
        assert_eq!(read(&mut device, 1), 0);
        assert_eq!(read(&mut device, 4), 0);
        assert!(!handle.interrupt_line());
    }

    // S4-38L9y. Oracles are hand-computed 16550 values (datasheet from
    // memory): IER bits 3..0 = RDA, THRE, RLS, MS are stored; bits 7..4 read 0.

    #[test]
    fn ier_0x0f_is_stored_and_read_back_and_bits_7_to_4_read_as_zero() {
        let mut device = Uart16550PollingTx::new();
        // The kernel UART existence test: IER = 0, read, IER = 0x0f, read.
        write(&mut device, 1, 0x00);
        assert_eq!(read(&mut device, 1), 0x00);
        write(&mut device, 1, 0x0f);
        assert_eq!(read(&mut device, 1), 0x0f);
        write(&mut device, 1, 0x00);
        assert_eq!(read(&mut device, 1), 0x00);
        for (written, stored) in [
            (0xff_u8, 0x0f_u8),
            (0xf0, 0x00),
            (0x10, 0x00),
            (0x80, 0x00),
            (0xfd, 0x0d),
            (0x85, 0x05),
            (0x4a, 0x0a),
        ] {
            device.write(access(1), u64::from(written)).unwrap();
            assert_eq!(read(&mut device, 1), stored);
        }
    }

    #[test]
    fn ier_rls_and_ms_bits_are_stored_and_raise_nothing_without_a_condition() {
        let mut device = Uart16550PollingTx::new();
        let handle = device.handle();
        setup_8n1_divisor(&mut device);
        write(&mut device, 4, 0x08);
        write(&mut device, 1, 0x0c);
        assert_eq!(read(&mut device, 1), 0x0c);
        assert_eq!(handle.peek_iir(), 0x01);
        assert!(!handle.interrupt_line());
        // inject_received_byte sets no error bits, so RLS has no condition to
        // report here (RLS with real errors: the S4-24f tests below); MS has
        // no source at all.
        device.inject_received_byte(0x33).unwrap();
        assert_eq!(handle.peek_iir(), 0x01);
        assert!(!handle.interrupt_line());
        assert_eq!(read(&mut device, 2), 0x01);
        assert_eq!(read(&mut device, 0), 0x33);
        write(&mut device, 0, 0x41);
        assert!(device.transfer_holding_to_shift());
        assert_eq!(handle.peek_iir(), 0x01);
        assert!(!handle.interrupt_line());
        assert_eq!(device.complete_transmission(), Some(0x41));
    }

    #[test]
    fn ier_0x0f_keeps_rda_and_thre_behaviour_of_bits_0_and_1() {
        let mut device = Uart16550PollingTx::new();
        let handle = device.handle();
        setup_8n1_divisor(&mut device);
        write(&mut device, 4, 0x08);
        // THRE enable edge with 0x0f raises exactly as with 0x02.
        write(&mut device, 1, 0x0f);
        assert_eq!(handle.peek_iir(), 0x02);
        assert!(handle.interrupt_line());
        assert_eq!(read(&mut device, 2), 0x02);
        assert_eq!(read(&mut device, 2), 0x01);
        // Rewriting 0x0f does not raise THRE again (no enable edge).
        write(&mut device, 1, 0x0f);
        assert_eq!(handle.peek_iir(), 0x01);
        // RDA has priority and is cleared only by an RBR read.
        device.inject_received_byte(0x5a).unwrap();
        assert_eq!(read(&mut device, 2), 0x04);
        assert_eq!(read(&mut device, 2), 0x04);
        assert_eq!(read(&mut device, 0), 0x5a);
        assert_eq!(read(&mut device, 2), 0x01);
        // Dropping bits 0 and 1 while keeping RLS and MS silences the line.
        write(&mut device, 0, 0x41);
        assert!(device.transfer_holding_to_shift());
        assert!(handle.interrupt_line());
        write(&mut device, 1, 0x0c);
        assert_eq!(handle.peek_iir(), 0x01);
        assert!(!handle.interrupt_line());
        // 0xff behaves as 0x0f for the enable edge.
        write(&mut device, 1, 0x00);
        assert_eq!(device.complete_transmission(), Some(0x41));
        write(&mut device, 1, 0xff);
        assert_eq!(read(&mut device, 1), 0x0f);
        assert_eq!(handle.peek_iir(), 0x02);
    }

    #[test]
    fn ier_write_does_not_touch_other_registers_and_dlab_redirects_offset_1() {
        let mut device = Uart16550PollingTx::new();
        write(&mut device, 3, 0x13);
        write(&mut device, 4, 0x0b);
        write(&mut device, 7, 0xa5);
        write(&mut device, 1, 0x0f);
        assert_eq!(read(&mut device, 3), 0x13);
        assert_eq!(read(&mut device, 4), 0x0b);
        assert_eq!(read(&mut device, 7), 0xa5);
        assert_eq!(read(&mut device, 5), 0x60);
        // Other writes do not change IER either.
        write(&mut device, 3, 0x1b);
        write(&mut device, 4, 0x01);
        write(&mut device, 7, 0x5a);
        assert_eq!(read(&mut device, 1), 0x0f);
        // With DLAB set offset 1 is DLM: a 0x0f / 0xff write there is a
        // divisor byte (not masked to 4 bits) and IER keeps 0x0f.
        write(&mut device, 3, 0x83);
        write(&mut device, 1, 0xff);
        assert_eq!(read(&mut device, 1), 0xff);
        write(&mut device, 1, 0x00);
        assert_eq!(read(&mut device, 1), 0x00);
        write(&mut device, 3, 0x03);
        assert_eq!(read(&mut device, 1), 0x0f);
        // DLAB set: a DLM write of 0x00 does not clear a stored IER, and an
        // IER write with DLAB clear does not touch the divisor.
        write(&mut device, 3, 0x83);
        write(&mut device, 0, 0x0c);
        write(&mut device, 1, 0x12);
        write(&mut device, 3, 0x03);
        write(&mut device, 1, 0x05);
        write(&mut device, 3, 0x83);
        assert_eq!(read(&mut device, 0), 0x0c);
        assert_eq!(read(&mut device, 1), 0x12);
        write(&mut device, 3, 0x03);
        assert_eq!(read(&mut device, 1), 0x05);
        // Reset clears the IER.
        device.reset();
        assert_eq!(read(&mut device, 1), 0x00);
    }

    // S4-38L7bq. Oracles are hand-computed 16550 values (datasheet from
    // memory): DLAB is LCR bit 7 (0x80); 0x93 = DLAB | 0x13; divisor 0x000c.

    #[test]
    fn lcr_stores_all_bits_and_dlab_is_bit_7() {
        let mut device = Uart16550PollingTx::new();
        assert_eq!(read(&mut device, 3), 0x00);
        for value in [0x80_u8, 0x93, 0x13, 0x07, 0x3f, 0x7f, 0xff, 0x03, 0x00] {
            write(&mut device, 3, value);
            assert_eq!(read(&mut device, 3), value);
        }
        // 0x80 alone sets DLAB: offset 1 is then DLM, not IER.
        let mut device = Uart16550PollingTx::new();
        write(&mut device, 1, 0x01);
        write(&mut device, 3, 0x80);
        assert_eq!(read(&mut device, 1), 0x00);
        write(&mut device, 3, 0x00);
        assert_eq!(read(&mut device, 1), 0x01);
    }

    #[test]
    fn dlab_divisor_latch_lsb_and_msb_round_trip() {
        let mut device = Uart16550PollingTx::new();
        // The Linux 0x93 write: DLAB | 0x13.
        write(&mut device, 3, 0x93);
        assert_eq!(read(&mut device, 3), 0x93);
        write(&mut device, 0, 0x0c);
        assert_eq!(read(&mut device, 0), 0x0c);
        assert_eq!(read(&mut device, 1), 0x00);
        write(&mut device, 1, 0x00);
        assert_eq!(read(&mut device, 1), 0x00);
        assert_eq!(read(&mut device, 0), 0x0c);
        write(&mut device, 1, 0xa5);
        assert_eq!(read(&mut device, 1), 0xa5);
        assert_eq!(read(&mut device, 0), 0x0c);
        write(&mut device, 0, 0xff);
        assert_eq!(read(&mut device, 0), 0xff);
        assert_eq!(read(&mut device, 1), 0xa5);
        // The latch is only stored: nothing is transmitted or received and
        // the line status is unchanged.
        assert_eq!(device.complete_transmission(), None);
        assert_eq!(read(&mut device, 5), 0x60);
    }

    #[test]
    fn dlab_clear_offsets_0_and_1_are_thr_rbr_and_ier() {
        let mut device = Uart16550PollingTx::new();
        write(&mut device, 3, 0x93);
        write(&mut device, 0, 0x0c);
        write(&mut device, 1, 0x00);
        write(&mut device, 3, 0x13);
        // IER is independent of the divisor MSB; RBR is empty (write-only
        // THR path unchanged).
        assert_eq!(read(&mut device, 1), 0x00);
        write(&mut device, 1, 0x03);
        assert_eq!(read(&mut device, 1), 0x03);
        assert_eq!(device.read(access(0)), Ok(0));
        device.inject_received_byte(0x5a).unwrap();
        assert_eq!(read(&mut device, 0), 0x5a);
        // The divisor survived the DLAB-clear accesses.
        write(&mut device, 3, 0x93);
        assert_eq!(read(&mut device, 0), 0x0c);
        assert_eq!(read(&mut device, 1), 0x00);
        // IER was not overwritten by DLM writes.
        write(&mut device, 3, 0x03);
        assert_eq!(read(&mut device, 1), 0x03);
    }

    #[test]
    fn thr_write_refuses_non_8n1_lcr_and_zero_divisor_without_mutation() {
        let mut device = Uart16550PollingTx::new();
        write(&mut device, 3, 0x93);
        write(&mut device, 0, 0x0c);
        write(&mut device, 1, 0x00);
        // 0x07: two stop bits; 0x0b/0x1b/0x2b: parity enabled; 0x43: break;
        // 0x02/0x01/0x00: not 8 data bits.
        for lcr in [0x07_u8, 0x0b, 0x1b, 0x2b, 0x43, 0x02, 0x01, 0x00] {
            write(&mut device, 3, lcr);
            let before = device.snapshot();
            assert_eq!(
                device.write(access(0), 0x41),
                Err(DeviceError::UnsupportedConfiguration)
            );
            assert_eq!(device.snapshot(), before);
            assert_eq!(read(&mut device, 5), 0x60);
            assert_eq!(read(&mut device, 3), lcr);
        }
        // Zero divisor with a valid LCR is refused too.
        let mut zero = Uart16550PollingTx::new();
        write(&mut zero, 3, 0x03);
        let before = zero.snapshot();
        assert_eq!(
            zero.write(access(0), 0x41),
            Err(DeviceError::UnsupportedConfiguration)
        );
        assert_eq!(zero.snapshot(), before);
    }

    #[test]
    fn thr_write_accepts_lcr_0x13_and_ignores_eps_and_stick_bits_when_pen_is_clear() {
        // 0x03 reference: THR write fills holding, LSR goes 0x60 -> 0x00.
        let mut reference = Uart16550PollingTx::new();
        write(&mut reference, 3, 0x83);
        write(&mut reference, 0, 0x0c);
        write(&mut reference, 1, 0x00);
        write(&mut reference, 3, 0x03);
        write(&mut reference, 0, 0x41);
        assert_eq!(read(&mut reference, 5), 0x00);

        // 0x13: EPS set, PEN clear. 0x23: stick set, PEN clear. 0x33: both.
        for lcr in [0x13_u8, 0x23, 0x33] {
            let mut device = Uart16550PollingTx::new();
            write(&mut device, 3, 0x80 | lcr);
            write(&mut device, 0, 0x0c);
            write(&mut device, 1, 0x00);
            write(&mut device, 3, lcr);
            assert_eq!(read(&mut device, 5), 0x60);
            write(&mut device, 0, 0x41);
            assert_eq!(read(&mut device, 5), 0x00);
            assert_eq!(read(&mut device, 3), lcr);
            assert!(device.transfer_holding_to_shift());
            assert_eq!(read(&mut device, 5), 0x20);
            assert_eq!(device.complete_transmission(), Some(0x41));
            assert_eq!(read(&mut device, 5), 0x60);
        }
    }

    #[test]
    fn dlab_set_never_reaches_thr_even_with_an_8n1_word() {
        let mut device = Uart16550PollingTx::new();
        write(&mut device, 3, 0x93);
        write(&mut device, 0, 0x41); // divisor LSB, not THR
        write(&mut device, 1, 0x00);
        assert_eq!(read(&mut device, 5), 0x60);
        assert_eq!(device.complete_transmission(), None);
        assert!(!device.transfer_holding_to_shift());
    }

    #[test]
    fn dlab_write_to_unknown_offsets_and_other_refusals_do_not_mutate() {
        let mut device = Uart16550PollingTx::new();
        write(&mut device, 3, 0x93);
        write(&mut device, 0, 0x0c);
        write(&mut device, 1, 0x34);
        let before = device.snapshot();
        // S4-38L9C: offset 6 is the read-only MSR; offset 8 stays unknown.
        assert_eq!(device.write(access(6), 1), Err(DeviceError::ReadOnly));
        assert_eq!(device.write(access(8), 1), Err(DeviceError::UnknownOffset));
        assert_eq!(device.read(access(6)), Ok(0));
        assert_eq!(device.read(access(8)), Err(DeviceError::UnknownOffset));
        // The MCR refusal is unchanged by the DLAB bit (FCR = 0x07 is
        // accepted since S4-38L9z and moved to the FCR tests).
        assert_eq!(
            device.write(access(4), 0x10),
            Err(DeviceError::UnsupportedConfiguration)
        );
        assert_eq!(device.write(access(5), 0x00), Err(DeviceError::ReadOnly));
        assert_eq!(device.snapshot(), before);
    }

    // S4-38L7br. Oracles are hand-computed 16550 values (datasheet from
    // memory): MCR bit 0 DTR = 0x01, bit 1 RTS = 0x02, bit 2 OUT1 = 0x04,
    // bit 3 OUT2 = 0x08, bit 4 LOOP = 0x10, bits 5..7 reserved.

    #[test]
    fn mcr_stores_and_reads_back_dtr_rts_out1_out2() {
        let mut device = Uart16550PollingTx::new();
        assert_eq!(read(&mut device, 4), 0x00);
        // 0x01 is the Linux 0xffffffff81fee68f write (DTR).
        for value in [
            0x01_u8, 0x02, 0x03, 0x04, 0x07, 0x08, 0x09, 0x0b, 0x0f, 0x00,
        ] {
            write(&mut device, 4, value);
            assert_eq!(read(&mut device, 4), value);
        }
    }

    #[test]
    fn mcr_loopback_and_reserved_bits_are_refused_without_mutation() {
        for stored in [0x00_u8, 0x01, 0x0f] {
            let mut device = Uart16550PollingTx::new();
            write(&mut device, 4, stored);
            let before = device.snapshot();
            for value in [0x10_u8, 0x11, 0x1f, 0x20, 0x40, 0x80, 0x81, 0xff] {
                assert_eq!(
                    device.write(access(4), u64::from(value)),
                    Err(DeviceError::UnsupportedConfiguration)
                );
                assert_eq!(device.snapshot(), before);
                assert_eq!(read(&mut device, 4), stored);
            }
        }
    }

    #[test]
    fn mcr_dtr_rts_out1_do_not_gate_the_line_or_touch_other_registers() {
        let mut device = Uart16550PollingTx::new();
        let handle = device.handle();
        write(&mut device, 3, 0x93);
        write(&mut device, 0, 0x0c);
        write(&mut device, 1, 0x00);
        write(&mut device, 3, 0x03);
        write(&mut device, 1, 0x01);
        device.inject_received_byte(0x5a).unwrap();
        assert!(!handle.interrupt_line());
        // Without OUT2 the line stays low; the whole state changes only in
        // the mcr field.
        for value in [0x01_u8, 0x02, 0x04, 0x07] {
            let before = device.snapshot();
            write(&mut device, 4, value);
            let mut expected = before.clone();
            expected.mcr = value;
            assert_eq!(device.snapshot(), expected);
            assert!(!handle.interrupt_line());
            assert_eq!(handle.peek_iir(), 0x04);
            assert_eq!(read(&mut device, 4), value);
        }
        // OUT2 together with DTR/RTS/OUT1 raises the line as OUT2 alone did.
        write(&mut device, 4, 0x0f);
        assert!(handle.interrupt_line());
        write(&mut device, 4, 0x07);
        assert!(!handle.interrupt_line());
        // The divisor and THR path are intact.
        write(&mut device, 3, 0x83);
        assert_eq!(read(&mut device, 0), 0x0c);
        write(&mut device, 3, 0x03);
        assert_eq!(read(&mut device, 0), 0x5a);
        write(&mut device, 0, 0x41);
        assert!(device.transfer_holding_to_shift());
        assert_eq!(device.complete_transmission(), Some(0x41));
    }

    #[test]
    fn mcr_bits_0_to_2_do_not_gate_a_pending_thre_but_out2_does() {
        let mut device = Uart16550PollingTx::new();
        let handle = device.handle();
        setup_8n1_divisor(&mut device);
        // Enabling THRE with an empty holding register raises the condition.
        write(&mut device, 1, 0x02);
        assert!(device.snapshot().thre_pending);
        assert_eq!(handle.peek_iir(), 0x02);
        for value in [0x01_u8, 0x02, 0x04, 0x07] {
            write(&mut device, 4, value);
            assert!(!handle.interrupt_line());
            assert!(device.snapshot().thre_pending);
        }
        // OUT2 raises the line as before, alone or with the stored bits.
        for value in [0x08_u8, 0x09, 0x0f] {
            write(&mut device, 4, 0x00);
            assert!(!handle.interrupt_line());
            write(&mut device, 4, value);
            assert!(handle.interrupt_line());
        }
        write(&mut device, 4, 0x07);
        assert!(!handle.interrupt_line());
    }

    #[test]
    fn mcr_is_the_same_register_with_dlab_set() {
        let mut device = Uart16550PollingTx::new();
        write(&mut device, 3, 0x93);
        for value in 0x01_u8..=0x07 {
            let before = device.snapshot();
            write(&mut device, 4, value);
            let mut expected = before.clone();
            expected.mcr = value;
            assert_eq!(device.snapshot(), expected);
            assert_eq!(read(&mut device, 4), value);
        }
        let before = device.snapshot();
        assert_eq!(
            device.write(access(4), 0x10),
            Err(DeviceError::UnsupportedConfiguration)
        );
        assert_eq!(device.snapshot(), before);
        assert_eq!(read(&mut device, 4), 0x07);
        assert_eq!(read(&mut device, 3), 0x93);
    }

    // S4-38L9z. Oracles are hand-computed 16550 values (datasheet from memory).
    #[test]
    fn fcr_accepts_any_byte_and_stores_it_without_the_reset_bits() {
        let (mut device, handle) = Uart16550PollingTx::new_with_handle();
        assert_eq!(handle.fcr(), 0);
        write(&mut device, 2, 0x01);
        assert_eq!(handle.fcr(), 0x01);
        write(&mut device, 2, 0xc7);
        assert_eq!(handle.fcr(), 0xc1);
        for value in 0..=0xff_u8 {
            write(&mut device, 2, value);
            assert_eq!(handle.fcr(), value & !0x06);
        }
        write(&mut device, 2, 0x00);
        assert_eq!(handle.fcr(), 0);
        // FCR is the same under DLAB.
        write(&mut device, 3, 0x80);
        write(&mut device, 2, 0x01);
        assert_eq!(handle.fcr(), 0x01);
    }

    #[test]
    fn fcr_does_not_change_iir_or_the_interrupt_line() {
        let (mut device, handle) = Uart16550PollingTx::new_with_handle();
        write(&mut device, 4, 0x08);
        write(&mut device, 2, 0x01);
        assert_eq!(read(&mut device, 2), 0x01);
        assert_eq!(read(&mut device, 2) & 0xc0, 0);
        assert!(!handle.interrupt_line());
        // RDA pending: FCR leaves IIR, the line and the received byte alone.
        write(&mut device, 1, 0x01);
        device.inject_received_byte(0x41).unwrap();
        assert!(handle.interrupt_line());
        write(&mut device, 2, 0xc7);
        assert_eq!(read(&mut device, 2), 0x04);
        assert!(handle.interrupt_line());
        assert_eq!(handle.received_byte(), Some(0x41));
        assert_eq!(read(&mut device, 5) & 0x01, 0x01);
        // THRE pending: reading IIR after FCR still acknowledges it once.
        assert_eq!(read(&mut device, 0), 0x41);
        write(&mut device, 1, 0x02);
        assert_eq!(read(&mut device, 2), 0x02);
        write(&mut device, 2, 0x01);
        assert_eq!(read(&mut device, 2), 0x01);
        assert!(!handle.interrupt_line());
    }

    #[test]
    fn fcr_reset_bits_leave_lcr_mcr_ier_scratch_and_rx_alone() {
        let (mut device, handle) = Uart16550PollingTx::new_with_handle();
        write(&mut device, 3, 0x13);
        write(&mut device, 4, 0x0b);
        write(&mut device, 1, 0x05);
        write(&mut device, 7, 0xa5);
        device.inject_received_byte(0x33).unwrap();
        let before = device.snapshot();
        write(&mut device, 2, 0x07);
        assert_eq!(read(&mut device, 3), 0x13);
        assert_eq!(read(&mut device, 4), 0x0b);
        assert_eq!(read(&mut device, 1), 0x05);
        assert_eq!(read(&mut device, 7), 0xa5);
        assert_eq!(handle.received_byte(), Some(0x33));
        let mut after = device.snapshot();
        assert_eq!(after.fcr, 0x01);
        after.fcr = before.fcr;
        assert_eq!(after, before);
    }

    #[test]
    fn kernel_probe_sequence_after_fcr_reads_as_a_16450() {
        // autoconfig: LCR = 0xbf, offset 2 = 0 (EFR absent: FCR), LCR = 0,
        // FCR = 1, IIR[7:6] = 0, SCR test, RBR read, IER clear.
        let (mut device, handle) = Uart16550PollingTx::new_with_handle();
        write(&mut device, 3, 0xbf);
        write(&mut device, 2, 0x00);
        write(&mut device, 3, 0x00);
        write(&mut device, 2, 0x01);
        assert_eq!(read(&mut device, 2) & 0xc0, 0);
        write(&mut device, 7, 0xa5);
        assert_eq!(read(&mut device, 7), 0xa5);
        write(&mut device, 7, 0x5a);
        assert_eq!(read(&mut device, 7), 0x5a);
        write(&mut device, 7, 0);
        assert_eq!(read(&mut device, 0), 0);
        write(&mut device, 1, 0);
        assert_eq!(read(&mut device, 1), 0);
        assert_eq!(read(&mut device, 5), 0x60);
        assert!(!handle.interrupt_line());
    }

    #[test]
    fn rbr_on_empty_receiver_returns_last_byte_without_touching_rda() {
        let (mut device, handle) = Uart16550PollingTx::new_with_handle();
        assert_eq!(read(&mut device, 0), 0);
        assert_eq!(read(&mut device, 5), 0x60);
        device.inject_received_byte(0x7e).unwrap();
        assert_eq!(read(&mut device, 5), 0x61);
        // A full receiver still returns the byte once and clears RDA.
        assert_eq!(read(&mut device, 0), 0x7e);
        assert_eq!(read(&mut device, 5), 0x60);
        // Empty again: the last byte repeats, no RDA, injection still works.
        assert_eq!(read(&mut device, 0), 0x7e);
        assert_eq!(read(&mut device, 0), 0x7e);
        assert_eq!(read(&mut device, 5), 0x60);
        assert_eq!(handle.received_byte(), None);
        write(&mut device, 4, 0x08);
        write(&mut device, 1, 0x01);
        assert!(!handle.interrupt_line());
        assert_eq!(read(&mut device, 2), 0x01);
        device.inject_received_byte(0x01).unwrap();
        assert_eq!(read(&mut device, 2), 0x04);
        assert_eq!(read(&mut device, 0), 0x01);
        // Reset forgets the last byte.
        device.reset();
        assert_eq!(read(&mut device, 0), 0);
        assert_eq!(handle.fcr(), 0);
    }

    // S4-38L9C. Oracles are hand-computed 16550 values (datasheet from
    // memory): the board has no modem lines, so the MSR (offset 6) reads 0
    // (levels CTS/DSR/RI/DCD in bits 7..4 and deltas in bits 3..0 all 0).

    #[test]
    fn msr_reads_zero_in_every_register_state_and_changes_nothing() {
        let (mut device, handle) = Uart16550PollingTx::new_with_handle();
        assert_eq!(read(&mut device, 6), 0x00);
        setup_8n1_divisor(&mut device);
        write(&mut device, 7, 0xa5);
        write(&mut device, 2, 0x01);
        write(&mut device, 4, 0x0f);
        write(&mut device, 1, 0x0f);
        device.inject_received_byte(0x33).unwrap();
        write(&mut device, 0, 0x41);
        assert!(device.transfer_holding_to_shift());
        let before = device.snapshot();
        let iir = handle.peek_iir();
        let line = handle.interrupt_line();
        for _ in 0..3 {
            assert_eq!(read(&mut device, 6), 0x00);
            assert_eq!(device.snapshot(), before);
            assert_eq!(handle.peek_iir(), iir);
            assert_eq!(handle.interrupt_line(), line);
        }
        // The neighbours read as before: RBR byte is still there, LSR shows
        // data ready and a busy shifter, SCR is intact.
        assert_eq!(handle.received_byte(), Some(0x33));
        assert_eq!(read(&mut device, 5), 0x21);
        assert_eq!(read(&mut device, 7), 0xa5);
        assert_eq!(read(&mut device, 0), 0x33);
        // After RBR was read, MSR is still 0 and RBR repeats the last byte.
        assert_eq!(read(&mut device, 6), 0x00);
        assert_eq!(read(&mut device, 0), 0x33);
    }

    #[test]
    fn msr_ignores_mcr_and_does_not_model_loopback() {
        let mut device = Uart16550PollingTx::new();
        for value in [0x00_u8, 0x01, 0x02, 0x03, 0x04, 0x08, 0x0f] {
            write(&mut device, 4, value);
            assert_eq!(read(&mut device, 6), 0x00);
        }
        // The autoconfig loopback value (MCR = 0x1a, MSR = 0x90) is not
        // modelled: loopback stays refused and MSR stays 0.
        assert_eq!(
            device.write(access(4), 0x1a),
            Err(DeviceError::UnsupportedConfiguration)
        );
        assert_eq!(read(&mut device, 6), 0x00);
    }

    #[test]
    fn msr_write_is_read_only_and_does_not_mutate_in_any_dlab_state() {
        for lcr in [0x03_u8, 0x83, 0x93] {
            let mut device = Uart16550PollingTx::new();
            write(&mut device, 3, lcr);
            write(&mut device, 7, 0x5a);
            let before = device.snapshot();
            for value in [0x00_u64, 0x01, 0x90, 0xff, 0x1_0000] {
                assert_eq!(device.write(access(6), value), Err(DeviceError::ReadOnly));
                assert_eq!(device.snapshot(), before);
            }
            // DLAB does not redirect offset 6.
            assert_eq!(read(&mut device, 6), 0x00);
            assert_eq!(device.snapshot(), before);
        }
    }

    #[test]
    fn msr_validates_space_and_width_like_other_registers() {
        let mut device = Uart16550PollingTx::new();
        let mut mmio = access(6);
        mmio.space = IoSpace::Mmio;
        assert_eq!(device.read(mmio), Err(DeviceError::UnsupportedSpace));
        assert_eq!(device.write(mmio, 0), Err(DeviceError::UnsupportedSpace));
        let mut word = access(6);
        word.width = AccessWidth::Word;
        assert_eq!(device.read(word), Err(DeviceError::UnsupportedWidth));
        assert_eq!(device.write(word, 0), Err(DeviceError::UnsupportedWidth));
    }

    #[test]
    fn ier_ms_bit_with_msr_reads_does_not_change_iir_or_the_line() {
        let (mut device, handle) = Uart16550PollingTx::new_with_handle();
        setup_8n1_divisor(&mut device);
        write(&mut device, 4, 0x08);
        write(&mut device, 1, 0x08);
        assert_eq!(handle.peek_iir(), 0x01);
        assert!(!handle.interrupt_line());
        let before = device.snapshot();
        // The kernel polls MSR on every UART interrupt and in clear_interrupts;
        // with no line events nothing changes.
        for _ in 0..4 {
            assert_eq!(read(&mut device, 6), 0x00);
            assert_eq!(read(&mut device, 2), 0x01);
            assert_eq!(handle.peek_iir(), 0x01);
            assert!(!handle.interrupt_line());
        }
        assert_eq!(device.snapshot(), before);
        // RDA and THRE keep their own behaviour with MS enabled and MSR reads
        // in between.
        write(&mut device, 1, 0x0b);
        assert_eq!(handle.peek_iir(), 0x02);
        assert!(handle.interrupt_line());
        assert_eq!(read(&mut device, 6), 0x00);
        assert_eq!(handle.peek_iir(), 0x02);
        assert!(handle.interrupt_line());
        assert_eq!(read(&mut device, 2), 0x02);
        assert!(!handle.interrupt_line());
        device.inject_received_byte(0x61).unwrap();
        assert_eq!(read(&mut device, 6), 0x00);
        assert_eq!(handle.peek_iir(), 0x04);
        assert!(handle.interrupt_line());
        assert_eq!(read(&mut device, 0), 0x61);
        assert_eq!(handle.peek_iir(), 0x01);
    }

    #[test]
    fn kernel_clear_interrupts_sequence_reads_lsr_rbr_iir_msr() {
        // serial8250_clear_interrupts (do_startup): LSR, RBR, IIR, MSR; the
        // sequence that stopped the S4-38L9B diagnostic at COM1 + 6.
        let (mut device, handle) = Uart16550PollingTx::new_with_handle();
        write(&mut device, 3, 0x03);
        assert_eq!(read(&mut device, 5), 0x60);
        assert_eq!(read(&mut device, 0), 0x00);
        assert_eq!(read(&mut device, 2), 0x01);
        assert_eq!(read(&mut device, 6), 0x00);
        assert_eq!(read(&mut device, 5), 0x60);
        assert!(!handle.interrupt_line());
    }

    // S4-24f: receiver line status (RLS) interrupt from OE, PE, FE and BI.
    fn rls_device() -> (Uart16550PollingTx, Uart16550Handle) {
        let (mut device, handle) = Uart16550PollingTx::new_with_handle();
        write(&mut device, 4, 0x08);
        (device, handle)
    }

    #[test]
    fn overrun_sets_oe_overwrites_the_byte_and_reports_rls_with_priority() {
        let (mut device, handle) = rls_device();
        write(&mut device, 1, 0x07);
        assert_eq!(device.deliver_received_byte(0x11, 0), Ok(false));
        assert_eq!(handle.line_errors(), 0);
        assert_eq!(handle.peek_iir(), 0x04);
        // The second byte arrives before the first was read: OE, new byte wins.
        assert_eq!(device.deliver_received_byte(0x22, 0), Ok(true));
        assert_eq!(handle.line_errors(), 0x02);
        assert_eq!(handle.received_byte(), Some(0x22));
        assert_eq!(handle.peek_iir(), 0x06, "RLS beats RDA and THRE");
        assert!(handle.interrupt_line());
        // IIR reads and RBR reads leave RLS alone.
        assert_eq!(read(&mut device, 2), 0x06);
        assert_eq!(read(&mut device, 0), 0x22);
        assert_eq!(read(&mut device, 2), 0x06);
        assert!(handle.interrupt_line());
        // The LSR read returns DR=0, OE=1, THRE, TEMT and clears the condition.
        assert_eq!(read(&mut device, 5), 0x62);
        assert_eq!(handle.line_errors(), 0);
        assert_eq!(read(&mut device, 5), 0x60);
        assert_eq!(handle.peek_iir(), 0x02, "THRE remains once RLS is gone");
        assert!(handle.interrupt_line());
        assert_eq!(read(&mut device, 2), 0x02);
        assert!(!handle.interrupt_line());
    }

    #[test]
    fn rls_needs_ier_bit_2_and_out2_and_lsr_keeps_the_bits_without_them() {
        let (mut device, handle) = rls_device();
        write(&mut device, 1, 0x01);
        device.deliver_received_byte(0x01, 0).unwrap();
        device.deliver_received_byte(0x02, 0).unwrap();
        // IER bit 2 = 0: OE is visible in LSR only, IIR shows RDA.
        assert_eq!(handle.line_errors(), 0x02);
        assert_eq!(handle.peek_iir(), 0x04);
        write(&mut device, 1, 0x05);
        assert_eq!(handle.peek_iir(), 0x06);
        assert!(handle.interrupt_line());
        // Dropping IER bit 2 removes the report but not the LSR bit.
        write(&mut device, 1, 0x01);
        assert_eq!(handle.peek_iir(), 0x04);
        assert_eq!(handle.line_errors(), 0x02);
        write(&mut device, 1, 0x05);
        // OUT2 gates the line, not the IIR.
        write(&mut device, 4, 0x00);
        assert_eq!(handle.peek_iir(), 0x06);
        assert!(!handle.interrupt_line());
        write(&mut device, 4, 0x08);
        assert!(handle.interrupt_line());
        assert_eq!(read(&mut device, 5) & 0x1e, 0x02);
        assert_eq!(handle.peek_iir(), 0x04);
    }

    #[test]
    fn parity_framing_and_break_bits_are_reported_and_clear_on_lsr_read() {
        let (mut device, handle) = rls_device();
        write(&mut device, 1, 0x04);
        for (errors, lsr_bits) in [
            (UART_RX_ERROR_PARITY, 0x04),
            (UART_RX_ERROR_FRAMING, 0x08),
            (UART_RX_ERROR_BREAK, 0x10),
            (
                UART_RX_ERROR_PARITY | UART_RX_ERROR_FRAMING | UART_RX_ERROR_BREAK,
                0x1c,
            ),
        ] {
            assert_eq!(device.deliver_received_byte(0x00, errors), Ok(false));
            assert_eq!(handle.peek_iir(), 0x06);
            assert!(handle.interrupt_line());
            // DR (bit 0) and THRE/TEMT (bits 5..6) around the error bits.
            assert_eq!(read(&mut device, 5), 0x61 | lsr_bits);
            assert_eq!(handle.line_errors(), 0);
            assert_eq!(handle.peek_iir(), 0x01);
            assert!(!handle.interrupt_line());
            assert_eq!(read(&mut device, 0), 0x00);
        }
    }

    #[test]
    fn error_bits_accumulate_until_one_lsr_read() {
        let (mut device, handle) = rls_device();
        write(&mut device, 1, 0x04);
        device
            .deliver_received_byte(0x31, UART_RX_ERROR_PARITY)
            .unwrap();
        device
            .deliver_received_byte(0x32, UART_RX_ERROR_FRAMING)
            .unwrap();
        assert_eq!(handle.line_errors(), 0x0e, "PE, FE and OE");
        assert_eq!(read(&mut device, 5), 0x61 | 0x0e);
        assert_eq!(handle.peek_iir(), 0x01);
    }

    #[test]
    fn unknown_error_bits_are_refused_without_mutation() {
        let (mut device, handle) = rls_device();
        write(&mut device, 1, 0x04);
        for errors in [0x01_u8, 0x02, 0x20, 0x40, 0x80, 0xff] {
            assert_eq!(
                device.deliver_received_byte(0x55, errors),
                Err(DeviceError::UnsupportedConfiguration)
            );
            assert_eq!(handle.received_byte(), None);
            assert_eq!(handle.line_errors(), 0);
            assert_eq!(handle.peek_iir(), 0x01);
        }
    }

    #[test]
    fn flow_controlled_inject_still_reports_busy_and_raises_no_oe() {
        let (mut device, handle) = rls_device();
        write(&mut device, 1, 0x04);
        device.inject_received_byte(0x41).unwrap();
        assert_eq!(device.inject_received_byte(0x42), Err(DeviceError::Busy));
        assert_eq!(handle.received_byte(), Some(0x41));
        assert_eq!(handle.line_errors(), 0);
        assert_eq!(handle.peek_iir(), 0x01);
        assert_eq!(read(&mut device, 5), 0x61);
    }

    #[test]
    fn handle_and_device_deliver_into_the_same_state_and_reset_clears_errors() {
        let (mut device, handle) = rls_device();
        write(&mut device, 1, 0x04);
        assert_eq!(handle.deliver_received_byte(0x01, 0), Ok(false));
        assert_eq!(device.deliver_received_byte(0x02, 0), Ok(true));
        assert_eq!(handle.line_errors(), 0x02);
        assert_eq!(handle.deliver_received_byte(0x03, 0), Ok(true));
        handle.reset();
        assert_eq!(handle.line_errors(), 0);
        assert_eq!(handle.received_byte(), None);
        assert_eq!(handle.peek_iir(), 0x01);
        assert_eq!(read(&mut device, 5), 0x60);
    }

    #[test]
    fn lsr_is_still_read_only_and_ier_bit_2_never_clears_through_other_registers() {
        let (mut device, handle) = rls_device();
        write(&mut device, 1, 0x04);
        device
            .deliver_received_byte(0x09, UART_RX_ERROR_BREAK)
            .unwrap();
        assert_eq!(device.write(access(5), 0), Err(DeviceError::ReadOnly));
        write(&mut device, 7, 0x5a);
        write(&mut device, 3, 0x03);
        assert_eq!(read(&mut device, 6), 0x00);
        assert_eq!(handle.line_errors(), 0x10);
        assert_eq!(handle.peek_iir(), 0x06);
    }
}
