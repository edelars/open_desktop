//! Atomic state transitions for the Local APICs (one per vCPU, S6-11) and the IOAPIC routes.
//!
//! The IOAPIC route and every Local APIC sit behind one lock, because a level request couples
//! them: delivery sets IRR/TMR in the destination LAPIC and Remote IRR in the route, and the
//! destination's EOI clears Remote IRR. That lock is the APIC lock of the lock order of
//! MACHINE_CONTRACT.md (S6-33): an ICR write is decoded and delivered under it, so there is never a
//! second Local APIC lock to take while holding one, and nothing under it takes the device-table
//! lock of the bus or the lock of an interrupt source. Operations that name no processor (`level`,
//! `set_line`, `set_line2`, `set_low`, `set_low2`) act on the LAPIC the route's destination field
//! selects; the others take the index of the LAPIC they act on.
use crate::{DeviceError, EventQueue, VirtualClock, VirtualClockHandle, local_apic::State};

pub(crate) const MASK: u32 = 1 << 16;
pub(crate) const PERIODIC: u32 = 1 << 17;
pub(crate) const LEVEL: u32 = 1 << 15;
pub(crate) const REMOTE_IRR: u32 = 1 << 14;
pub(crate) const POLARITY_LOW: u32 = 1 << 13;
/// S7-32: redirection entry destination mode (bit 11): logical (SDM Vol. 3A 13.6.2.2).
pub(crate) const DEST_LOGICAL: u32 = 1 << 11;
/// S7-32: redirection entry delivery mode lowest priority (bits 10:8 = 001).
pub(crate) const DELIVERY_LOWEST_PRIORITY: u32 = 1 << 8;
/// The input the MADT interrupt source override (S4-31f) describes as level, active low: the SCI
/// (ISA IRQ 9 -> GSI 9, flags 0x000F).
pub(crate) const SCI_PIN: usize = 9;
/// Entry bits of the SCI form: trigger level (bit 15) and polarity active low (bit 13).
pub(crate) const SCI_LEVEL_LOW: u32 = LEVEL | POLARITY_LOW;
/// The Linux PCI NVMe INTA route consumes a dedicated level, active-low input outside ISA space.
pub(crate) const NVME_PIN: usize = 16;
pub(crate) const EXTRA_NVME_PINS: [usize; 3] = [20, 21, 22];
/// The xHCI INTA route (XHCI_DEVICE.md section 2): level, active low, GSI 17.
pub(crate) const XHCI_PIN: usize = 17;
/// The NIC INTA route (NIC_DEVICE.md section 3): level, active low, GSI 18.
pub(crate) const NIC_PIN: usize = 18;
/// The audio controller INTA route (AUDIO_DEVICE.md section 11): level, active low, GSI 19. Like
/// INTIN3 it has these rules only while the board has connected the line
/// (`PairState::audio_wired`, the opt-in `audio` option); otherwise it is an input like any other.
pub(crate) const AUDIO_PIN: usize = 19;
/// The COM2 UART interrupt (ISA IRQ 3 -> GSI 3, S11-21 agent channel). Like INTIN4 it is an ISA
/// UART line: active high, edge or level as the guest programs the entry. These rules apply only
/// while the board has connected the line (`PairState::com2_wired`, the `agent_channel` option);
/// otherwise INTIN3 is an input without a line, as on a board without the channel.
pub(crate) const COM2_PIN: usize = 3;
/// Inputs with Remote IRR and EOI-driven redelivery.
const LEVEL_PINS: [usize; 10] = [
    4, COM2_PIN, SCI_PIN, NVME_PIN, XHCI_PIN, NIC_PIN, AUDIO_PIN, 20, 21, 22,
];
/// Number of IOAPIC inputs (MRE = 23); MADT (S4-31f) declares the same count.
pub(crate) const IO_APIC_PINS: usize = 24;
/// IOAPIC ID loaded at reset on a single-vCPU board.
pub(crate) const IO_APIC_RESET_ID: u8 = 1;

#[derive(Debug, Clone, Eq, PartialEq)]
pub(crate) struct Route {
    pub selector: u8,
    pub low: u32,
    pub high_line: bool,
    /// Input level of INTIN2 (S4-29e); edge only, no Remote IRR.
    pub intin2_high: bool,
    pub remote_irr: bool,
    /// The SCI source (S4-38L8e) drives its input (GSI 9): `true` while the line is asserted,
    /// the physical level being low as the MADT declares. Meaningful for the level/active-low
    /// entry form (`SCI_LEVEL_LOW`) only.
    pub sci_asserted: bool,
    /// Remote IRR of the SCI entry: set by a level delivery, cleared by the destination's EOI.
    pub sci_remote_irr: bool,
    pub nvme_asserted: bool,
    pub nvme_remote_irr: bool,
    pub extra_nvme_asserted: [bool; 3],
    pub extra_nvme_remote_irr: [bool; 3],
    pub xhci_asserted: bool,
    pub xhci_remote_irr: bool,
    pub nic_asserted: bool,
    pub nic_remote_irr: bool,
    pub audio_asserted: bool,
    pub audio_remote_irr: bool,
    /// The COM2 UART drives its input (INTIN3, active high): `true` while the line is high.
    pub com2_asserted: bool,
    /// Remote IRR of the INTIN3 entry: set by a level delivery, cleared by the destination's EOI.
    pub com2_remote_irr: bool,
    /// IOAPIC ID register bits 27:24 (4 bits); Arbitration ID mirrors it.
    pub id: u8,
    /// Stored low dwords of entries other than INTIN4. INTIN2 is an edge input; the
    /// SCI and the NVMe INTA route are level, active low.
    pub pins: [u32; IO_APIC_PINS],
    /// First resolved vCPU, retained for single-destination interfaces.
    pub dest: [u8; IO_APIC_PINS],
    /// Resolved set of destination vCPUs for each entry.
    pub dest_mask: [u8; IO_APIC_PINS],
    /// vCPUs still owing EOI for each level delivery.
    pub remote_targets: [u8; IO_APIC_PINS],
    /// S7-32: the destination field (high dword bits 31:24) as the guest wrote it: a physical APIC
    /// ID or, with the logical destination mode, a message destination address.
    pub dest_raw: [u8; IO_APIC_PINS],
}
impl Default for Route {
    fn default() -> Self {
        Self {
            selector: 0,
            low: MASK,
            high_line: false,
            intin2_high: false,
            remote_irr: false,
            sci_asserted: false,
            sci_remote_irr: false,
            nvme_asserted: false,
            nvme_remote_irr: false,
            extra_nvme_asserted: [false; 3],
            extra_nvme_remote_irr: [false; 3],
            xhci_asserted: false,
            xhci_remote_irr: false,
            nic_asserted: false,
            nic_remote_irr: false,
            audio_asserted: false,
            audio_remote_irr: false,
            com2_asserted: false,
            com2_remote_irr: false,
            id: IO_APIC_RESET_ID,
            pins: [MASK; IO_APIC_PINS],
            dest: [0; IO_APIC_PINS],
            dest_mask: [1; IO_APIC_PINS],
            remote_targets: [0; IO_APIC_PINS],
            dest_raw: [0; IO_APIC_PINS],
        }
    }
}

impl Route {
    fn for_vcpus(cpu_count: usize) -> Self {
        Self {
            // The MADT assigns Local APIC IDs 0..cpu_count and the next ID to the IOAPIC.
            id: cpu_count as u8,
            ..Self::default()
        }
    }
}
/// The Local APIC of one processor: its registers and its own timer with its own event queue.
#[derive(Debug, Clone, Default, Eq, PartialEq)]
pub(crate) struct CpuApic {
    pub local: State,
    pub timer: Option<Timer>,
    /// Accepted guest writes to the timer registers (LVT Timer `0x320`, Initial Count `0x380`,
    /// Divide Configuration `0x3E0`) since power-on. A counter, not state of the device: nothing
    /// reads it back into the registers. The host of a vCPU quantum ends its call when it moves
    /// (S6-16d, SMP_CONTRACT.md 8), because a new deadline may be nearer than the quantum.
    pub timer_writes: u64,
    /// Accepted ICR commands sent and newly queued, by Fixed, NMI, INIT and SIPI.
    pub ipi_sent: [u64; 4],
    pub ipi_received: [u64; 4],
}

/// INIT and SIPI waiting in the LAPIC of one processor (S6-13). The processor applies them on
/// its own boundary; INIT comes first.
#[derive(Debug, Clone, Copy, Default, Eq, PartialEq)]
pub(crate) struct PendingStartup {
    pub init: bool,
    pub sipi: Option<u8>,
}

/// The wake sink of the vCPU threads (S6-34): called with the index of a Local APIC every time a
/// request is posted to it (a Fixed or timer vector in IRR, an INIT, a SIPI, an NMI), or its
/// global-enable state changes, so that the
/// thread of that vCPU, if it sleeps (`HLT`, waiting for SIPI), looks at its APIC again. It is
/// called under the APIC lock and must take no lock of its own that is above the APIC (the sink of
/// the thread runner sets an atomic flag and unparks a thread: nothing else). `None` in the
/// interleaved mode and whenever no thread runner is active. Not part of the state of the device:
/// it is neither compared nor in a snapshot, and a restore keeps the one the pair has.
#[derive(Clone, Default)]
pub(crate) struct WakeSink(pub(crate) Option<std::sync::Arc<dyn Fn(usize) + Send + Sync>>);

impl std::fmt::Debug for WakeSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "WakeSink(set)"
        } else {
            "WakeSink(none)"
        })
    }
}

impl PartialEq for WakeSink {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for WakeSink {}

impl WakeSink {
    fn notify(&self, cpu: usize) {
        if let Some(sink) = &self.0 {
            sink(cpu);
        }
    }
}

/// Parallel scheduler notification of a newly armed timer deadline. The callback
/// runs under the APIC lock and may only publish atomics and unpark threads.
#[derive(Clone, Default)]
pub(crate) struct TimerDeadlineSink(pub(crate) Option<std::sync::Arc<dyn Fn(u64) + Send + Sync>>);
impl std::fmt::Debug for TimerDeadlineSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TimerDeadlineSink")
    }
}
impl PartialEq for TimerDeadlineSink {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}
impl Eq for TimerDeadlineSink {}
impl TimerDeadlineSink {
    pub(crate) fn notify(&self, deadline: Option<u64>) {
        if let (Some(sink), Some(deadline)) = (&self.0, deadline) {
            sink(deadline);
        }
    }
}

/// Conservative lower bound shared by the live pair and retained by its owner.
/// It is a runtime hint, not part of snapshot equality.
#[derive(Clone, Debug, Default)]
pub(crate) struct TimerDeadlineBound(pub(crate) std::sync::Arc<std::sync::atomic::AtomicU64>);
impl PartialEq for TimerDeadlineBound {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}
impl Eq for TimerDeadlineBound {}

/// All APIC state of the board: one [`CpuApic`] per vCPU (index = APIC ID) and the IOAPIC route.
#[derive(Debug, Clone, Eq, PartialEq)]
pub(crate) struct PairState {
    pub cpus: Vec<CpuApic>,
    pub route: Route,
    /// The COM2 UART line is connected to INTIN3 (the board has the agent channel). A property of
    /// the board, not of the guest-visible route: a reset keeps it.
    pub com2_wired: bool,
    /// The audio controller line is connected to INTIN19 (the board has the `audio` option). A
    /// property of the board like `com2_wired`.
    pub audio_wired: bool,
    /// Additional NVMe lines are board wiring and survive APIC reset.
    pub extra_nvme_wired: [bool; 3],
    /// The wake sink of the vCPU threads (see [`WakeSink`]).
    pub wake: WakeSink,
    pub timer_deadline_sink: TimerDeadlineSink,
    pub timer_deadline_bound: TimerDeadlineBound,
}

impl Default for PairState {
    /// One processor without a timer: the pre-SMP configuration.
    fn default() -> Self {
        Self::new(vec![CpuApic::default()])
    }
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub(crate) struct Timer {
    pub clock: VirtualClockHandle,
    pub can_advance_clock: bool,
    pub hz: u64,
    pub queue: EventQueue,
    pub lvt: u32,
    pub initial: u32,
    pub divide: u32,
    pub start: u64,
    /// Count at `start`; may differ from `initial` after a live divider change.
    pub start_count: u32,
}

impl Timer {
    pub fn new(clock: VirtualClock, hz: u64) -> Result<Self, DeviceError> {
        Self::new_with_clock(VirtualClockHandle::from(clock), hz, true)
    }

    pub fn new_shared(clock: VirtualClockHandle, hz: u64) -> Result<Self, DeviceError> {
        Self::new_with_clock(clock, hz, false)
    }

    fn new_with_clock(
        clock: VirtualClockHandle,
        hz: u64,
        can_advance_clock: bool,
    ) -> Result<Self, DeviceError> {
        if hz == 0 {
            return Err(DeviceError::UnsupportedConfiguration);
        }
        Ok(Self {
            clock,
            can_advance_clock,
            hz,
            queue: EventQueue::new(1),
            lvt: MASK,
            initial: 0,
            divide: 0,
            start: 0,
            start_count: 0,
        })
    }
    fn divisor(&self) -> u128 {
        let n = (self.divide & 3) | ((self.divide >> 1) & 4);
        if n == 7 { 1 } else { 2u128 << n }
    }
    pub fn current(&self) -> u32 {
        self.current_at(self.clock.snapshot().now_ns())
    }
    fn current_at(&self, now: u64) -> u32 {
        let Some(deadline) = self.queue.next_deadline() else {
            return 0;
        };
        if self.lvt & PERIODIC == 0 && deadline <= now {
            return 0;
        }
        let elapsed = u128::from(now - self.start);
        let ticks = elapsed * u128::from(self.hz) / (1_000_000_000u128 * self.divisor());
        let initial = u128::from(self.initial);
        // An active periodic timer converted to one-shot finishes the current period.
        let start_count = u128::from(self.start_count);
        if ticks < start_count {
            (start_count - ticks) as u32
        } else {
            (initial - (ticks - start_count) % initial) as u32
        }
    }
    pub fn due_at(&self, now_ns: u64) -> bool {
        self.queue.next_deadline().is_some_and(|d| d <= now_ns)
    }
    pub fn next_periodic_deadline(&self, now_ns: u64) -> Result<u64, DeviceError> {
        let period = u128::from(self.initial)
            .checked_mul(self.divisor())
            .and_then(|v| v.checked_mul(1_000_000_000))
            .filter(|v| *v != 0)
            .ok_or(DeviceError::UnsupportedConfiguration)?;
        let elapsed = u128::from(now_ns - self.start)
            .checked_mul(u128::from(self.hz))
            .ok_or(DeviceError::UnsupportedConfiguration)?;
        let first_period = u128::from(self.start_count)
            .checked_mul(self.divisor())
            .and_then(|v| v.checked_mul(1_000_000_000))
            .ok_or(DeviceError::UnsupportedConfiguration)?;
        let remaining = if elapsed < first_period {
            first_period - elapsed
        } else {
            period - (elapsed - first_period) % period
        };
        let duration = remaining.div_ceil(u128::from(self.hz));
        let deadline = u128::from(now_ns)
            .checked_add(duration)
            .ok_or(DeviceError::UnsupportedConfiguration)?;
        u64::try_from(deadline).map_err(|_| DeviceError::UnsupportedConfiguration)
    }
    pub fn arm_at(&mut self, now_ns: u64, count: u32) -> Result<(), DeviceError> {
        let deadline = if count == 0 {
            None
        } else {
            let numerator = u128::from(count)
                .checked_mul(self.divisor())
                .and_then(|v| v.checked_mul(1_000_000_000))
                .ok_or(DeviceError::UnsupportedConfiguration)?;
            let hz = u128::from(self.hz);
            let duration = numerator.div_ceil(hz);
            let deadline = u128::from(now_ns)
                .checked_add(duration)
                .ok_or(DeviceError::UnsupportedConfiguration)?;
            Some(u64::try_from(deadline).map_err(|_| DeviceError::UnsupportedConfiguration)?)
        };
        self.queue
            .replace_single(self.queue.generation(), deadline)
            .map_err(|_| DeviceError::UnsupportedConfiguration)?;
        self.initial = count;
        self.start = now_ns;
        self.start_count = count;
        Ok(())
    }
    /// Retain the visible count and restart the fractional tick phase at this write.
    pub fn set_divide_at(&mut self, now_ns: u64, divide: u32) -> Result<(), DeviceError> {
        if self.divide == divide || self.queue.is_empty() {
            self.divide = divide;
            return Ok(());
        }
        let count = self.current_at(now_ns);
        let mut updated = self.clone();
        updated.divide = divide;
        updated.arm_at(now_ns, count)?;
        updated.initial = self.initial;
        *self = updated;
        Ok(())
    }
    pub fn reset(&mut self) -> Result<(), DeviceError> {
        self.queue
            .replace_single(self.queue.generation(), None)
            .map_err(|_| DeviceError::UnsupportedConfiguration)?;
        self.lvt = MASK;
        self.initial = 0;
        self.divide = 0;
        self.start = self.clock.snapshot().now_ns();
        self.start_count = 0;
        Ok(())
    }
}
impl PairState {
    pub fn new(cpus: Vec<CpuApic>) -> Self {
        let route = Route::for_vcpus(cpus.len());
        Self {
            cpus,
            route,
            com2_wired: false,
            audio_wired: false,
            extra_nvme_wired: [false; 3],
            wake: WakeSink::default(),
            timer_deadline_sink: TimerDeadlineSink::default(),
            timer_deadline_bound: TimerDeadlineBound::default(),
        }
    }

    /// Low dword of entry `pin` as stored (INTIN4 keeps it in `route.low`).
    fn level_low(&self, pin: usize) -> u32 {
        if pin == 4 {
            self.route.low
        } else {
            self.route.pins[pin]
        }
    }
    /// The inputs with Remote IRR and EOI-driven redelivery on this board: INTIN3 only when the
    /// COM2 line is connected.
    fn level_pins(&self) -> impl Iterator<Item = usize> + '_ {
        LEVEL_PINS
            .into_iter()
            .filter(|&pin| (pin != COM2_PIN || self.com2_wired) && self.wired(pin))
    }
    /// Whether an optional level input is wired on this board.
    pub(crate) fn wired(&self, pin: usize) -> bool {
        if let Some(index) = EXTRA_NVME_PINS.iter().position(|&p| p == pin) {
            self.extra_nvme_wired[index]
        } else {
            pin != AUDIO_PIN || self.audio_wired
        }
    }
    pub(crate) fn connect_nvme_line(&mut self, pin: usize) -> Result<(), DeviceError> {
        if pin == NVME_PIN {
            return Ok(());
        }
        let Some(index) = EXTRA_NVME_PINS.iter().position(|&p| p == pin) else {
            return Err(DeviceError::UnsupportedConfiguration);
        };
        self.extra_nvme_wired[index] = true;
        Ok(())
    }
    /// Connects the audio controller line to INTIN19 (once; the board has the `audio` option).
    pub fn connect_audio_line(&mut self) {
        self.audio_wired = true;
    }
    /// Whether a level request on INTIN19 can be delivered now: the line is connected, the entry
    /// unmasked and its Remote IRR clear.
    pub fn audio_route_open(&self) -> bool {
        self.audio_wired && self.route.pins[AUDIO_PIN] & MASK == 0 && !self.route.audio_remote_irr
    }
    /// Connects the COM2 UART line to INTIN3 (once; the board has the agent channel). From then
    /// on INTIN3 follows the INTIN4 rules; the entry already stored is kept.
    pub fn connect_com2_line(&mut self) {
        self.com2_wired = true;
    }

    /// Whether `low` is an entry form with level semantics on `pin`: any level entry on the ISA
    /// UART inputs INTIN4 and INTIN3 (the latter only when it is a level input, see
    /// `level_pins`), only the level/active-low form (as the MADT declares it) on the others.
    fn is_level_form(pin: usize, low: u32) -> bool {
        if pin == 4 || pin == COM2_PIN {
            low & LEVEL != 0
        } else {
            low & SCI_LEVEL_LOW == SCI_LEVEL_LOW
        }
    }
    fn is_level(&self, pin: usize) -> bool {
        Self::is_level_form(pin, self.level_low(pin))
    }
    fn level_asserted(&self, pin: usize) -> bool {
        match pin {
            4 => self.route.high_line,
            COM2_PIN => self.route.com2_asserted,
            SCI_PIN => self.route.sci_asserted,
            NVME_PIN => self.route.nvme_asserted,
            20..=22 => self.route.extra_nvme_asserted[pin - 20],
            XHCI_PIN => self.route.xhci_asserted,
            NIC_PIN => self.route.nic_asserted,
            AUDIO_PIN => self.route.audio_asserted,
            _ => unreachable!("non-level pin"),
        }
    }
    fn level_remote_irr(&self, pin: usize) -> bool {
        match pin {
            4 => self.route.remote_irr,
            COM2_PIN => self.route.com2_remote_irr,
            SCI_PIN => self.route.sci_remote_irr,
            NVME_PIN => self.route.nvme_remote_irr,
            20..=22 => self.route.extra_nvme_remote_irr[pin - 20],
            XHCI_PIN => self.route.xhci_remote_irr,
            NIC_PIN => self.route.nic_remote_irr,
            AUDIO_PIN => self.route.audio_remote_irr,
            _ => unreachable!("non-level pin"),
        }
    }
    fn set_level_remote_irr(&mut self, pin: usize, value: bool) {
        match pin {
            4 => self.route.remote_irr = value,
            COM2_PIN => self.route.com2_remote_irr = value,
            SCI_PIN => self.route.sci_remote_irr = value,
            NVME_PIN => self.route.nvme_remote_irr = value,
            20..=22 => self.route.extra_nvme_remote_irr[pin - 20] = value,
            XHCI_PIN => self.route.xhci_remote_irr = value,
            NIC_PIN => self.route.nic_remote_irr = value,
            AUDIO_PIN => self.route.audio_remote_irr = value,
            _ => unreachable!("non-level pin"),
        }
    }

    /// Whether a level route (INTIN4 or the SCI) awaits an EOI from this very LAPIC.
    pub fn awaits_eoi(&self, cpu: usize) -> bool {
        self.level_pins()
            .any(|pin| self.route.remote_targets[pin] & (1 << cpu) != 0)
    }

    /// Whether the level entry `pin` reserves `vector` in the LAPIC `cpu`.
    fn pin_level_reserves(&self, pin: usize, cpu: usize, vector: u8) -> bool {
        self.is_level(pin)
            && self.level_low(pin) as u8 == vector
            && self.route.dest_mask[pin] & (1 << cpu) != 0
    }

    /// Whether a level entry other than `pin` reserves `vector` in the LAPIC `cpu`.
    fn other_level_reserves(&self, pin: usize, cpu: usize, vector: u8) -> bool {
        self.level_pins()
            .any(|other| other != pin && self.pin_level_reserves(other, cpu, vector))
    }

    /// Whether `vector` is reserved against edges in the LAPIC `cpu` by a level route (S4-26b:
    /// level reserves its vector, even while masked).
    pub fn level_vector_reserved(&self, cpu: usize, vector: u8) -> bool {
        self.level_pins()
            .any(|pin| self.pin_level_reserves(pin, cpu, vector))
    }

    pub fn reset_local(&mut self, cpu: usize) -> Result<(), DeviceError> {
        if self.awaits_eoi(cpu) {
            return Err(DeviceError::UnsupportedConfiguration);
        }
        let apic = &mut self.cpus[cpu];
        if let Some(timer) = &mut apic.timer {
            timer.reset()?;
        }
        apic.local = State::default();
        Ok(())
    }

    /// Queue an INIT assert in the LAPIC `cpu` (S6-13). A globally disabled LAPIC refuses, like a
    /// Fixed IPI (SMP_CONTRACT.md 5). The INIT drops a SIPI accepted before it.
    pub fn queue_init(&mut self, cpu: usize) -> Result<(), DeviceError> {
        let local = &mut self.cpus[cpu].local;
        if !local.global_enabled {
            return Err(DeviceError::UnsupportedConfiguration);
        }
        local.pending_init = true;
        local.pending_sipi = None;
        self.wake.notify(cpu);
        Ok(())
    }

    /// Queue a start-up vector in the LAPIC `cpu` (S6-13). A globally disabled LAPIC refuses. A
    /// vector already waiting is kept: the first SIPI starts the processor, later ones are ignored.
    pub fn queue_sipi(&mut self, cpu: usize, vector: u8) -> Result<(), DeviceError> {
        let local = &mut self.cpus[cpu].local;
        if !local.global_enabled {
            return Err(DeviceError::UnsupportedConfiguration);
        }
        local.pending_sipi.get_or_insert(vector);
        self.wake.notify(cpu);
        Ok(())
    }

    /// Remember one NMI in the LAPIC of every target (S6-12b): all or none. A target whose LAPIC
    /// is globally disabled refuses the whole NMI before any LAPIC changes, as for Fixed, INIT and
    /// SIPI. The latch is one bit: an NMI that finds one already waiting is the same event, and
    /// is lost (SMP_CONTRACT.md 7).
    pub fn queue_nmi(&mut self, targets: &[usize]) -> Result<(), DeviceError> {
        if targets
            .iter()
            .any(|&cpu| !self.cpus[cpu].local.global_enabled)
        {
            return Err(DeviceError::UnsupportedConfiguration);
        }
        for &cpu in targets {
            self.cpus[cpu].local.pending_nmi = true;
            self.wake.notify(cpu);
        }
        Ok(())
    }

    /// Take the pending INIT and SIPI of the LAPIC `cpu`. A pending INIT puts the LAPIC into its
    /// INIT-reset state (SMP_CONTRACT.md 4, SDM 13.4.7.3): every register, request and timer
    /// returns to its reset value except that the LAPIC stays globally enabled and keeps its APIC
    /// ID, which is its index. A Remote IRR of a level route to this LAPIC is not touched: as on
    /// hardware, only the EOI clears it (SMP_CONTRACT.md 3, 6). On an error nothing is taken.
    pub fn take_startup(&mut self, cpu: usize) -> Result<PendingStartup, DeviceError> {
        let local = &self.cpus[cpu].local;
        let pending = PendingStartup {
            init: local.pending_init,
            sipi: local.pending_sipi,
        };
        if pending.init {
            if let Some(timer) = &mut self.cpus[cpu].timer {
                timer.reset()?;
            }
            self.cpus[cpu].local = State {
                global_enabled: self.cpus[cpu].local.global_enabled,
                ..State::default()
            };
        } else {
            self.cpus[cpu].local.pending_sipi = None;
        }
        Ok(pending)
    }

    pub fn reset_io(&mut self) -> Result<(), DeviceError> {
        if self.level_pins().any(|pin| self.level_remote_irr(pin)) {
            return Err(DeviceError::UnsupportedConfiguration);
        }
        self.route = Route::for_vcpus(self.cpus.len());
        Ok(())
    }

    /// The power-on state of the whole APIC complex (S6-24, the board reset): every Local APIC
    /// (not only one) returns to its reset state with its pending INIT, SIPI, NMI and requests
    /// dropped and its timer queue emptied, the guest timer-write counters go back to 0, and the
    /// IOAPIC route returns to its reset state, Remote IRR of every level entry included. Unlike
    /// [`Self::reset_io`] and [`Self::reset_local`] it is not vetoed by a Remote IRR: hardware reset
    /// clears it, and a vCPU that an INIT reset keeps the owner's decision that INIT does not
    /// (SMP_CONTRACT.md 3), so nobody could ever send the EOI that clears it. The Local APICs
    /// stay globally enabled and keep their APIC IDs and timer configuration (clock, frequency).
    /// All or nothing: the change is built on a copy.
    pub fn reset_all(&mut self) -> Result<(), DeviceError> {
        let mut next = self.clone();
        for apic in &mut next.cpus {
            if let Some(timer) = &mut apic.timer {
                timer.reset()?;
            }
            apic.local = State::default();
            apic.timer_writes = 0;
        }
        next.route = Route::for_vcpus(next.cpus.len());
        *self = next;
        Ok(())
    }

    fn bit(vector: u8) -> (usize, u32) {
        (usize::from(vector / 32), 1 << (vector % 32))
    }
    fn busy(&self, cpu: usize, vector: u8) -> bool {
        let (i, bit) = Self::bit(vector);
        let local = &self.cpus[cpu].local;
        (local.irr[i] | local.isr[i]) & bit != 0
    }
    pub fn set_enabled(&mut self, cpu: usize, enabled: bool) -> Result<(), DeviceError> {
        if self.cpus[cpu].local.global_enabled != enabled {
            if !enabled {
                if self.awaits_eoi(cpu) {
                    return Err(DeviceError::UnsupportedConfiguration);
                }
                let apic = &mut self.cpus[cpu];
                if let Some(timer) = &mut apic.timer {
                    timer.reset()?;
                }
                apic.local = State::default();
            }
            self.cpus[cpu].local.global_enabled = enabled;
            // IA32_APIC_BASE writes bypass the bus counter. Publish this eligibility
            // change through the same wake path as a queued interrupt.
            self.wake.notify(cpu);
        }
        Ok(())
    }
    fn edge_refused(&self, cpu: usize, vector: u8) -> bool {
        vector < 16
            || !self.cpus[cpu].local.global_enabled
            || self.level_vector_reserved(cpu, vector)
    }
    fn raise_edge(&mut self, cpu: usize, vector: u8) {
        let (i, bit) = Self::bit(vector);
        let local = &mut self.cpus[cpu].local;
        local.irr[i] |= bit;
        local.tmr[i] &= !bit;
        self.wake.notify(cpu);
    }
    pub fn edge(&mut self, cpu: usize, vector: u8) -> Result<(), DeviceError> {
        if self.edge_refused(cpu, vector) {
            return Err(DeviceError::UnsupportedConfiguration);
        }
        self.raise_edge(cpu, vector);
        Ok(())
    }
    /// One IPI (S6-12): the same edge request in every LAPIC of `targets`, all or none. A target
    /// that would refuse the request refuses the whole IPI before any LAPIC changes.
    pub fn edge_all(&mut self, targets: &[usize], vector: u8) -> Result<(), DeviceError> {
        if targets.iter().any(|&cpu| self.edge_refused(cpu, vector)) {
            return Err(DeviceError::UnsupportedConfiguration);
        }
        for &cpu in targets {
            self.raise_edge(cpu, vector);
        }
        Ok(())
    }
    /// Level delivery of the entry `pin`: IRR and TMR in the destination LAPIC, Remote IRR in the
    /// route. Refused (nothing changes) while the LAPIC is disabled, SVR software-disabled or the
    /// vector is already in IRR/ISR.
    fn level_pin(&mut self, pin: usize) -> Result<(), DeviceError> {
        let vector = self.level_low(pin) as u8;
        let targets = self.route.dest_mask[pin];
        if (0..self.cpus.len())
            .filter(|&cpu| targets & (1 << cpu) != 0)
            .any(|cpu| {
                let local = &self.cpus[cpu].local;
                !local.global_enabled || local.svr & 0x100 == 0 || self.busy(cpu, vector)
            })
        {
            return Err(DeviceError::UnsupportedConfiguration);
        }
        let (i, bit) = Self::bit(vector);
        for cpu in 0..self.cpus.len() {
            if targets & (1 << cpu) != 0 {
                let local = &mut self.cpus[cpu].local;
                local.irr[i] |= bit;
                local.tmr[i] |= bit;
                self.wake.notify(cpu);
            }
        }
        self.route.remote_targets[pin] = targets;
        self.set_level_remote_irr(pin, true);
        Ok(())
    }

    fn route_edge(&mut self, pin: usize, vector: u8) -> Result<(), DeviceError> {
        let targets: Vec<_> = (0..self.cpus.len())
            .filter(|&cpu| self.route.dest_mask[pin] & (1 << cpu) != 0)
            .collect();
        self.edge_all(&targets, vector)
    }
    /// INTIN3 (S11-21): the COM2 UART line, with the INTIN4 rules (edge or level entry, active
    /// high). A refused delivery does not consume the transition.
    pub fn set_line3(&mut self, high: bool) -> Result<(), DeviceError> {
        if !self.com2_wired {
            // No line is connected: INTIN3 never carries a request.
            return Err(DeviceError::UnsupportedConfiguration);
        }
        self.set_level_line(COM2_PIN, high)
    }
    pub fn set_line(&mut self, high: bool) -> Result<(), DeviceError> {
        self.set_level_line(4, high)
    }
    /// The SCI line (S4-38L8e, GSI 9): `asserted` is the source's request, the physical level
    /// being low (MADT flags 0x000F). With the entry in the level/active-low form an unmasked
    /// entry takes a level request (Remote IRR until the destination's EOI, redelivered by the
    /// EOI while the line stays asserted); a masked entry only records the line. An unmasked
    /// entry of any other form is refused before any change.
    pub fn set_sci_line(&mut self, asserted: bool) -> Result<(), DeviceError> {
        self.set_active_low_level_line(SCI_PIN, asserted)
    }

    pub fn set_nvme_line(&mut self, pin: usize, asserted: bool) -> Result<(), DeviceError> {
        if (pin != NVME_PIN && !EXTRA_NVME_PINS.contains(&pin)) || !self.wired(pin) {
            return Err(DeviceError::UnsupportedConfiguration);
        }
        self.set_active_low_level_line(pin, asserted)
    }

    /// The xHCI INTA line (GSI 17), level and active low like the NVMe one.
    pub fn set_xhci_line(&mut self, asserted: bool) -> Result<(), DeviceError> {
        self.set_active_low_level_line(XHCI_PIN, asserted)
    }

    /// The NIC INTA line (GSI 18), level and active low like the NVMe and xHCI ones.
    pub fn set_nic_line(&mut self, asserted: bool) -> Result<(), DeviceError> {
        self.set_active_low_level_line(NIC_PIN, asserted)
    }

    /// The audio controller INTA line (GSI 19), level and active low like the NIC one.
    pub fn set_audio_line(&mut self, asserted: bool) -> Result<(), DeviceError> {
        if !self.audio_wired {
            return Err(DeviceError::UnsupportedConfiguration);
        }
        self.set_active_low_level_line(AUDIO_PIN, asserted)
    }

    fn set_active_low_level_line(&mut self, pin: usize, asserted: bool) -> Result<(), DeviceError> {
        if asserted && self.route.pins[pin] & MASK == 0 && !self.is_level(pin) {
            return Err(DeviceError::UnsupportedConfiguration);
        }
        self.set_level_line(pin, asserted)
    }
    fn set_level_line(&mut self, pin: usize, high: bool) -> Result<(), DeviceError> {
        let low = self.level_low(pin);
        if high && low & MASK == 0 {
            if Self::is_level_form(pin, low) {
                if !self.level_remote_irr(pin) {
                    self.level_pin(pin)?;
                }
            } else if !self.level_asserted(pin) {
                self.route_edge(pin, low as u8)?;
            }
        }
        match pin {
            4 => self.route.high_line = high,
            COM2_PIN => self.route.com2_asserted = high,
            SCI_PIN => self.route.sci_asserted = high,
            NVME_PIN => self.route.nvme_asserted = high,
            20..=22 => self.route.extra_nvme_asserted[pin - 20] = high,
            XHCI_PIN => self.route.xhci_asserted = high,
            NIC_PIN => self.route.nic_asserted = high,
            AUDIO_PIN => self.route.audio_asserted = high,
            _ => unreachable!("non-level pin"),
        }
        Ok(())
    }
    /// INTIN2 (S4-29e): rising level with an unmasked entry requests the entry-2 vector as an
    /// edge; a masked edge is lost and unmasking never replays it. A refused delivery does not
    /// consume the transition.
    pub fn set_line2(&mut self, high: bool) -> Result<(), DeviceError> {
        let low = self.route.pins[2];
        if high && !self.route.intin2_high && low & MASK == 0 {
            self.route_edge(2, low as u8)?;
        }
        self.route.intin2_high = high;
        Ok(())
    }
    /// Entry-2 low dword. An unmasked entry must not share its vector with a level INTIN4
    /// route in the same LAPIC (S4-26b: level reserves its vector against edges, even while
    /// masked).
    pub fn set_low2(&mut self, value: u32) -> Result<(), DeviceError> {
        if value & MASK == 0
            && (value & LEVEL != 0
                || (0..self.cpus.len()).any(|cpu| {
                    self.route.dest_mask[2] & (1 << cpu) != 0
                        && self.level_vector_reserved(cpu, value as u8)
                }))
        {
            return Err(DeviceError::UnsupportedConfiguration);
        }
        self.route.pins[2] = value;
        Ok(())
    }
    pub fn set_low(&mut self, value: u32) -> Result<(), DeviceError> {
        self.set_level_low(4, value)
    }
    /// Low dword of the SCI entry (S4-38L8e). Entry forms other than level/active-low are only
    /// stored; the level/active-low form follows the INTIN4 level rules.
    pub fn set_sci_low(&mut self, value: u32) -> Result<(), DeviceError> {
        self.set_level_low(SCI_PIN, value)
    }
    pub(crate) fn set_level_low(&mut self, pin: usize, value: u32) -> Result<(), DeviceError> {
        let old = self.level_low(pin);
        let (was, now) = (
            Self::is_level_form(pin, old),
            Self::is_level_form(pin, value),
        );
        let targets = self.route.dest_mask[pin];
        if now
            && (0..self.cpus.len())
                .filter(|&cpu| targets & (1 << cpu) != 0)
                .any(|cpu| {
                    self.entry2_uses_vector_on(cpu, value as u8)
                        || self.timer_uses_vector(cpu, value as u8)
                        || self.other_level_reserves(pin, cpu, value as u8)
                })
        {
            return Err(DeviceError::UnsupportedConfiguration);
        }
        let changed = was != now || (was && old as u8 != value as u8);
        if changed
            && (self.level_asserted(pin)
                || self.level_remote_irr(pin)
                || (0..self.cpus.len())
                    .filter(|&cpu| targets & (1 << cpu) != 0)
                    .any(|cpu| self.busy(cpu, old as u8) || self.busy(cpu, value as u8)))
        {
            return Err(DeviceError::UnsupportedConfiguration);
        }
        // Validate delivery before publishing any configuration change.
        let needs_delivery =
            now && value & MASK == 0 && self.level_asserted(pin) && !self.level_remote_irr(pin);
        if needs_delivery {
            if (0..self.cpus.len())
                .filter(|&cpu| targets & (1 << cpu) != 0)
                .any(|cpu| {
                    let local = &self.cpus[cpu].local;
                    !local.global_enabled || local.svr & 0x100 == 0 || self.busy(cpu, value as u8)
                })
            {
                return Err(DeviceError::UnsupportedConfiguration);
            }
        }
        if pin == 4 {
            self.route.low = value;
        } else {
            self.route.pins[pin] = value;
        }
        if needs_delivery {
            self.level_pin(pin)?;
        }
        Ok(())
    }

    /// Whether the unmasked entry 2 takes `vector` into the LAPIC `cpu`.
    fn entry2_uses_vector_on(&self, cpu: usize, vector: u8) -> bool {
        self.route.pins[2] & MASK == 0
            && self.route.pins[2] as u8 == vector
            && self.route.dest_mask[2] & (1 << cpu) != 0
    }

    /// Whether the unmasked LVT Timer of the LAPIC `cpu` uses `vector`.
    fn timer_uses_vector(&self, cpu: usize, vector: u8) -> bool {
        self.cpus[cpu]
            .timer
            .as_ref()
            .is_some_and(|t| t.lvt & MASK == 0 && t.lvt as u8 == vector)
    }

    /// Destination dword of redirection entry `pin` (APIC ID in bits 31:24, physical mode).
    /// Refused, before any change, when no vCPU has that APIC ID (SMP_CONTRACT.md 6). Moving
    /// INTIN4 or INTIN2 follows the rules of a vector change: a level INTIN4 entry keeps its
    /// destination while its line is high, a request awaits EOI or either LAPIC holds the vector,
    /// and no move may make a vector collide with an LVT Timer or entry 2 of the new LAPIC.
    /// S7-32: the vCPU a message destination names (an IOAPIC entry, an MSI, an IPI) under the
    /// xAPIC destination modes (SDM Vol. 3A 13.6.2): physical — the APIC ID of an existing vCPU
    /// (the broadcast ID 0xFF is not modelled); logical — the first vCPU whose LDR matches the
    /// message destination address under its DFR model (flat: a bit in common; cluster: the same
    /// cluster and a member bit in common). For lowest-priority delivery the first match is the
    /// target (no arbitration among several vCPUs is modelled). `None`: no vCPU.
    pub(crate) fn resolve_destination(&self, destination: u8, logical: bool) -> Option<usize> {
        if !logical {
            let cpu = usize::from(destination);
            return (cpu < self.cpus.len()).then_some(cpu);
        }
        self.cpus
            .iter()
            .position(|cpu| logical_match(cpu.local.dfr, cpu.local.ldr, destination))
    }

    /// Every vCPU a logical message destination address names (fixed delivery to a logical
    /// destination reaches all of them, SDM Vol. 3A 13.6.2.2).
    pub(crate) fn logical_targets(&self, destination: u8) -> Vec<usize> {
        (0..self.cpus.len())
            .filter(|&cpu| {
                logical_match(
                    self.cpus[cpu].local.dfr,
                    self.cpus[cpu].local.ldr,
                    destination,
                )
            })
            .collect()
    }

    /// S7-32: a guest write of the destination field of entry `pin`. The raw value is kept for
    /// reads. While the entry is masked any value is stored and nothing is resolved: the HAL may
    /// write the destination before the low dword that names its mode, and an unmasking low
    /// write resolves it then ([`Self::resolve_entry`]). Unmasked, the entry moves to the vCPU the
    /// value names under the entry's destination mode ([`Self::set_dest`] checks the move); a
    /// value that names no vCPU is refused. The caller makes a refused write leave no change.
    pub fn set_dest_raw(&mut self, pin: usize, raw: u8) -> Result<(), DeviceError> {
        let low = self.level_low(pin);
        if low & MASK == 0 {
            self.resolve_entry(pin, raw, low)?;
        }
        self.route.dest_raw[pin] = raw;
        Ok(())
    }

    /// S7-32: move entry `pin` to the vCPU `raw` names under the destination mode of `low` (the
    /// entry's low dword, current or about to be written). A masked `low` that names no vCPU keeps
    /// the entry where it is (it delivers nothing); an unmasked one is refused. The caller makes a
    /// refused write leave no change.
    pub(crate) fn resolve_entry(
        &mut self,
        pin: usize,
        raw: u8,
        low: u32,
    ) -> Result<(), DeviceError> {
        let logical = low & DEST_LOGICAL != 0;
        let targets = if logical && low & DELIVERY_LOWEST_PRIORITY == 0 {
            self.logical_targets(raw)
        } else {
            self.resolve_destination(raw, logical).into_iter().collect()
        };
        if targets.is_empty() {
            return if low & MASK != 0 {
                Ok(())
            } else {
                Err(DeviceError::UnsupportedConfiguration)
            };
        }
        self.set_dest_mask(pin, targets.iter().fold(0, |mask, &cpu| mask | (1 << cpu)))
    }

    pub fn set_dest(&mut self, pin: usize, apic_id: u8) -> Result<(), DeviceError> {
        let new = usize::from(apic_id);
        if new >= self.cpus.len() {
            return Err(DeviceError::UnsupportedConfiguration);
        }
        self.set_dest_mask(pin, 1 << new)
    }

    fn set_dest_mask(&mut self, pin: usize, targets: u8) -> Result<(), DeviceError> {
        let old_mask = self.route.dest_mask[pin];
        if targets != old_mask {
            match pin {
                4 | COM2_PIN | SCI_PIN | NVME_PIN | XHCI_PIN | NIC_PIN | AUDIO_PIN | 20..=22
                    if (pin != COM2_PIN || self.com2_wired)
                        && self.wired(pin)
                        && self.is_level(pin) =>
                {
                    let vector = self.level_low(pin) as u8;
                    if self.level_asserted(pin)
                        || self.level_remote_irr(pin)
                        || (0..self.cpus.len()).any(|cpu| {
                            ((old_mask | targets) & (1 << cpu) != 0 && self.busy(cpu, vector))
                                || (targets & (1 << cpu) != 0
                                    && (self.timer_uses_vector(cpu, vector)
                                        || self.entry2_uses_vector_on(cpu, vector)
                                        || self.other_level_reserves(pin, cpu, vector)))
                        })
                    {
                        return Err(DeviceError::UnsupportedConfiguration);
                    }
                }
                2 if self.route.pins[2] & MASK == 0
                    && (0..self.cpus.len()).any(|cpu| {
                        targets & (1 << cpu) != 0
                            && self.level_vector_reserved(cpu, self.route.pins[2] as u8)
                    }) =>
                {
                    return Err(DeviceError::UnsupportedConfiguration);
                }
                _ => {}
            }
        }
        self.route.dest[pin] = targets.trailing_zeros() as u8;
        self.route.dest_mask[pin] = targets;
        Ok(())
    }

    /// EOI of the LAPIC `cpu`.
    pub fn eoi(&mut self, cpu: usize) -> Result<(), DeviceError> {
        let local = &self.cpus[cpu].local;
        let Some(v) = State::highest(&local.isr) else {
            return Ok(());
        };
        let (i, bit) = Self::bit(v);
        let matching = self.level_pins().find(|&pin| {
            local.tmr[i] & bit != 0
                && self.level_remote_irr(pin)
                && self.route.remote_targets[pin] & (1 << cpu) != 0
                && self.level_low(pin) as u8 == v
        });
        let retry = matching.filter(|&pin| {
            self.route.remote_targets[pin] == 1 << cpu
                && self.level_asserted(pin)
                && self.level_low(pin) & MASK == 0
        });
        if let Some(pin) = retry {
            for target in 0..self.cpus.len() {
                if self.route.dest_mask[pin] & (1 << target) == 0 {
                    continue;
                }
                let state = &self.cpus[target].local;
                let busy = if target == cpu {
                    state.irr[i] & bit != 0
                } else {
                    self.busy(target, v)
                };
                if !state.global_enabled || state.svr & 0x100 == 0 || busy {
                    return Err(DeviceError::UnsupportedConfiguration);
                }
            }
        }
        self.cpus[cpu].local.isr[i] &= !bit;
        if let Some(pin) = matching {
            self.route.remote_targets[pin] &= !(1 << cpu);
            if self.route.remote_targets[pin] == 0 {
                self.set_level_remote_irr(pin, false);
                if retry.is_some() {
                    self.level_pin(pin)?;
                }
            }
        }
        Ok(())
    }
}

/// S7-32: whether a logical message destination address `mda` names the LAPIC with `dfr` and
/// `ldr` (SDM Vol. 3A 13.6.2.2): the flat model (DFR[31:28] = 1111b) matches a bit in common with
/// LDR[31:24]; the cluster model (0000b) matches the same cluster (bits 7:4) and a member bit in
/// common (bits 3:0). Other models match nothing.
pub(crate) fn logical_match(dfr: u32, ldr: u32, mda: u8) -> bool {
    let id = (ldr >> 24) as u8;
    match dfr >> 28 {
        0xf => id & mda != 0,
        0x0 => id >> 4 == mda >> 4 && id & mda & 0x0f != 0,
        _ => false,
    }
}
