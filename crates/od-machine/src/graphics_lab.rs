//! Opt-in model of the isolated S10B graphics queue. This module is not part of the default board.

pub mod pci;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::bus::{AccessWidth, BusDevice, DeviceAccess, DeviceError, InputRamSnapshot, IoSpace};
use crate::physical_memory::{
    GuestPhysicalAddress, GuestPhysicalRange, MemoryRegionKind, PhysicalMemory,
};

pub const LAB_BASE: u64 = 0xFC40_0000;
pub const LAB_SIZE: u64 = 0x0040_0000;
pub const VERSION: u32 = 0x0001_0000;
const MAGIC: u32 = 0x5847_444f;
const COMMAND_TIMEOUT_MS: u64 = 5_000;
const RESET_TIMEOUT_MS: u64 = 2_000;
const IMAGE_BASE: u64 = 0x20_0000;
static NEXT_INSTANCE_ID: AtomicU64 = AtomicU64::new(1);

/// Copies one S10B shader or vertex input from guest RAM for the isolated graphics lab.
///
/// The caller must own an isolated lab memory map while this executes: no vCPU, DMA engine,
/// host raw alias, or other writer may mutate or remap the source range during validation and
/// copying. This narrow diagnostic helper does not establish an SMP or concurrent-writer
/// synchronization contract. It validates one ordinary RAM region and returns one owned copy.
pub fn snapshot_input(
    bus: &mut crate::bus::MachineBus,
    opcode: u32,
    gpa: u64,
    bytes: u32,
) -> Result<Vec<u8>, GraphicsStatus> {
    snapshot_input_from_memory(bus.physical_memory(), opcode, gpa, bytes)
}

pub(crate) fn snapshot_input_from_memory(
    memory: &PhysicalMemory,
    opcode: u32,
    gpa: u64,
    bytes: u32,
) -> Result<Vec<u8>, GraphicsStatus> {
    let range = validate_input_range(memory, opcode, gpa, bytes)?;
    copy_input(memory, range, bytes)
}

#[cfg(test)]
pub(crate) fn snapshot_input_from_memory_with_test_failure(
    memory: &PhysicalMemory,
    opcode: u32,
    gpa: u64,
    bytes: u32,
    fail_next_allocation: &mut bool,
) -> Result<Vec<u8>, GraphicsStatus> {
    let range = validate_input_range(memory, opcode, gpa, bytes)?;
    if std::mem::take(fail_next_allocation) {
        return Err(GraphicsStatus::NoMemory);
    }
    copy_input(memory, range, bytes)
}

fn validate_input_range(
    memory: &PhysicalMemory,
    opcode: u32,
    gpa: u64,
    bytes: u32,
) -> Result<GuestPhysicalRange, GraphicsStatus> {
    validate_input_size(opcode, bytes)?;

    if gpa & 3 != 0 {
        return Err(GraphicsStatus::BadAddress);
    }
    let end = u128::from(gpa)
        .checked_add(u128::from(bytes))
        .ok_or(GraphicsStatus::BadAddress)?;
    if end > (u128::from(u64::MAX) + 1) {
        return Err(GraphicsStatus::BadAddress);
    }
    let range = GuestPhysicalRange::new(GuestPhysicalAddress::new(gpa), u64::from(bytes))
        .map_err(|_| GraphicsStatus::BadAddress)?;
    if !memory.range_fits_physical_width(range)
        || !memory
            .locate_region_kind(range.start(), range.len())
            .is_ok_and(|kind| kind == MemoryRegionKind::Ram)
    {
        return Err(GraphicsStatus::BadAddress);
    }

    Ok(range)
}

fn copy_input(
    memory: &PhysicalMemory,
    range: GuestPhysicalRange,
    bytes: u32,
) -> Result<Vec<u8>, GraphicsStatus> {
    let mut snapshot = Vec::new();
    snapshot
        .try_reserve_exact(bytes as usize)
        .map_err(|_| GraphicsStatus::NoMemory)?;
    snapshot.resize(bytes as usize, 0);
    memory
        .load_bytes(range.start(), &mut snapshot)
        .map_err(|_| GraphicsStatus::BadAddress)?;
    Ok(snapshot)
}

fn validate_input_size(opcode: u32, bytes: u32) -> Result<(), GraphicsStatus> {
    match opcode {
        2 if bytes == 36 => Ok(()),
        2 => Err(GraphicsStatus::BadArgument),
        3 | 4 if bytes > 4096 => Err(GraphicsStatus::Limit),
        3 | 4 if bytes < 12 || bytes % 4 != 0 => Err(GraphicsStatus::BadArgument),
        3 | 4 => Ok(()),
        _ => Err(GraphicsStatus::Unsupported),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum GraphicsStatus {
    Ok = 0,
    BadVersion = 1,
    BadState = 2,
    StaleEpoch = 3,
    Busy = 4,
    BadId = 5,
    BadCommand = 6,
    BadArgument = 7,
    BadAddress = 8,
    BadObject = 9,
    Limit = 10,
    Unsupported = 11,
    Malformed = 12,
    Compile = 13,
    NoMemory = 14,
    Timeout = 15,
    DeviceLost = 16,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum GraphicsState {
    Off = 0,
    Ready = 1,
    Lost = 2,
    Resetting = 3,
    Disabled = 4,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum GraphicsSlotState {
    Empty = 0,
    Pending = 1,
    Done = 2,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GraphicsWorkKey {
    /// Distinguishes independent device instances with equal epoch/fence values.
    pub instance_id: u64,
    pub epoch: u32,
    pub fence: u32,
}

#[derive(Debug, Eq, PartialEq)]
pub enum GraphicsOperation {
    Target {
        object: u32,
        width: u32,
        height: u32,
    },
    Clear {
        object: u32,
        rgba: u32,
    },
    Present {
        object: u32,
        width: u32,
        height: u32,
    },
    Destroy {
        object: u32,
    },
    Vertices {
        object: u32,
        input: OwnedGraphicsInput,
    },
    VertexShader {
        object: u32,
        input: OwnedGraphicsInput,
    },
    PixelShader {
        object: u32,
        input: OwnedGraphicsInput,
    },
    Draw {
        object: u32,
        vertices: u32,
        vertex_shader: u32,
        pixel_shader: u32,
    },
    DestroyInput {
        object: u32,
        kind: GraphicsInputKind,
    },
    Reset,
}

#[derive(Debug, Eq, PartialEq)]
pub struct GraphicsWork {
    pub key: GraphicsWorkKey,
    pub operation: GraphicsOperation,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum GraphicsInputKind {
    Vertices = 2,
    VertexShader = 3,
    PixelShader = 4,
}

impl GraphicsInputKind {
    const fn index(self) -> usize {
        match self {
            Self::Vertices => 0,
            Self::VertexShader => 1,
            Self::PixelShader => 2,
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub struct OwnedGraphicsInput(Vec<u8>);

impl OwnedGraphicsInput {
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    fn from_snapshot(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GraphicsImage {
    pub width: u32,
    pub height: u32,
    /// Tightly packed, top-to-bottom B, G, R, X bytes (X is discarded by the v1 queue).
    pub bgrx: Vec<u8>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GraphicsCompletion {
    pub status: GraphicsStatus,
    pub image: Option<GraphicsImage>,
}

impl GraphicsCompletion {
    pub const fn ok() -> Self {
        Self {
            status: GraphicsStatus::Ok,
            image: None,
        }
    }

    pub const fn failed(status: GraphicsStatus) -> Self {
        Self {
            status,
            image: None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GraphicsHandleError {
    TimeWentBackwards { current_ms: u64, requested_ms: u64 },
}

#[derive(Clone)]
pub struct GraphicsHandle {
    inner: Arc<Mutex<Inner>>,
}

impl GraphicsHandle {
    /// Stable for this device instance; useful when a host owns multiple lab buses.
    pub fn instance_id(&self) -> u64 {
        self.inner
            .lock()
            .expect("graphics lab mutex poisoned")
            .instance_id
    }

    /// Extracts pending backend work once. The key is required for every later completion.
    pub fn take_work(&self) -> Option<GraphicsWork> {
        let mut inner = self.inner.lock().expect("graphics lab mutex poisoned");
        if let Some(slot) = inner.reset_work.as_mut() {
            if !slot.taken {
                slot.taken = true;
                return slot.work.take();
            }
        }
        let slot = inner.slot.as_mut()?;
        if slot.taken || slot.state != GraphicsSlotState::Pending {
            return None;
        }
        slot.taken = true;
        slot.work.take()
    }

    /// Completes exactly the current pending key. Returns false for a late or stale callback.
    pub fn complete(&self, key: GraphicsWorkKey, completion: GraphicsCompletion) -> bool {
        let mut inner = self.inner.lock().expect("graphics lab mutex poisoned");
        if let Some(reset) = inner.reset_work.as_ref() {
            if reset.taken && reset.key == key && matches!(reset.accepted, AcceptedOperation::Reset)
            {
                if completion.status == GraphicsStatus::Ok {
                    inner.state = GraphicsState::Off;
                    inner.fault = GraphicsStatus::Ok;
                    inner.last = 0;
                    inner.reset_work = None;
                } else {
                    inner.state = GraphicsState::Disabled;
                    inner.fault = GraphicsStatus::DeviceLost;
                    inner.backend_ready = false;
                    inner.backend_status = GraphicsStatus::DeviceLost;
                    inner.reset_work = None;
                }
                return true;
            }
        }
        let Some(slot) = inner.slot.as_ref() else {
            return false;
        };
        if !slot.taken || slot.state != GraphicsSlotState::Pending || slot.key != key {
            return false;
        }
        let accepted = slot.accepted;
        if completion.status == GraphicsStatus::Ok {
            match accepted {
                AcceptedOperation::Target {
                    object,
                    width,
                    height,
                } => {
                    inner.target = Some(Target {
                        object,
                        width,
                        height,
                    });
                }
                AcceptedOperation::Clear | AcceptedOperation::Draw => {}
                AcceptedOperation::CreateInput { object, kind } => {
                    inner.inputs[kind.index()] = Some(object);
                }
                AcceptedOperation::Present { width, height } => {
                    let expected = (width as usize)
                        .checked_mul(height as usize)
                        .and_then(|n| n.checked_mul(4));
                    match (completion.image, expected) {
                        (Some(mut image), Some(bytes))
                            if image.width == width
                                && image.height == height
                                && image.bgrx.len() == bytes =>
                        {
                            for pixel in image.bgrx.chunks_exact_mut(4) {
                                pixel[3] = 0;
                            }
                            inner.image = image.bgrx;
                        }
                        _ => {
                            inner.mark_lost(GraphicsStatus::DeviceLost);
                            inner.image.clear();
                            inner.finish_pending(GraphicsStatus::DeviceLost);
                            return true;
                        }
                    }
                }
                AcceptedOperation::DestroyTarget => inner.target = None,
                AcceptedOperation::DestroyInput { kind } => inner.inputs[kind.index()] = None,
                AcceptedOperation::Reset => {
                    unreachable!("reset work is separate from the command slot")
                }
            }
        } else if matches!(
            completion.status,
            GraphicsStatus::DeviceLost | GraphicsStatus::Timeout
        ) {
            inner.mark_lost(completion.status);
        }
        inner.finish_pending(completion.status);
        true
    }

    /// Advances caller-owned absolute monotonic milliseconds and fires command/reset deadlines.
    pub fn tick_to(&self, now_ms: u64) -> Result<(), GraphicsHandleError> {
        let mut inner = self.inner.lock().expect("graphics lab mutex poisoned");
        if now_ms < inner.now_ms {
            return Err(GraphicsHandleError::TimeWentBackwards {
                current_ms: inner.now_ms,
                requested_ms: now_ms,
            });
        }
        inner.now_ms = now_ms;
        if inner
            .reset_work
            .as_ref()
            .and_then(|slot| slot.deadline_ms)
            .is_some_and(|deadline| now_ms >= deadline)
        {
            inner.state = GraphicsState::Disabled;
            inner.fault = GraphicsStatus::DeviceLost;
            inner.backend_ready = false;
            inner.backend_status = GraphicsStatus::DeviceLost;
            inner.reset_work = None;
        }
        if let Some(slot) = inner.slot.as_ref() {
            if let Some(deadline) = slot.deadline_ms {
                if now_ms >= deadline {
                    inner.mark_lost(GraphicsStatus::Timeout);
                    inner.image.clear();
                    inner.finish_pending(GraphicsStatus::Timeout);
                }
            }
        }
        Ok(())
    }

    /// Marks the backend lost. A completed result remains readable until ACK.
    pub fn signal_loss(&self) {
        let mut inner = self.inner.lock().expect("graphics lab mutex poisoned");
        if inner.state == GraphicsState::Disabled || inner.state == GraphicsState::Lost {
            return;
        }
        if inner.state == GraphicsState::Resetting {
            inner.state = GraphicsState::Disabled;
            inner.fault = GraphicsStatus::DeviceLost;
            inner.backend_ready = false;
            inner.backend_status = GraphicsStatus::DeviceLost;
            inner.reset_work = None;
            return;
        }
        inner.mark_lost(GraphicsStatus::DeviceLost);
        inner.inputs = [None; 3];
        if inner
            .slot
            .as_ref()
            .is_some_and(|slot| slot.state == GraphicsSlotState::Pending)
        {
            inner.backend_ready = false;
            inner.finish_pending(GraphicsStatus::DeviceLost);
        }
    }

    /// Machine-level reset cancels the visible queue immediately, increments epoch and asks
    /// the backend to release its resources. No OPEN is accepted until that work completes.
    pub fn external_reset(&self) {
        let mut inner = self.inner.lock().expect("graphics lab mutex poisoned");
        if matches!(
            inner.state,
            GraphicsState::Resetting | GraphicsState::Disabled
        ) {
            return;
        }
        inner.begin_reset();
    }

    /// Publishes whether a usable graphics backend exists for OPEN.
    pub fn set_backend_ready(&self, ready: bool) {
        self.set_backend_status(if ready {
            GraphicsStatus::Ok
        } else {
            GraphicsStatus::Unsupported
        });
    }

    /// Records the synchronous backend setup status returned by OPEN.
    pub fn set_backend_status(&self, status: GraphicsStatus) {
        let mut inner = self.inner.lock().expect("graphics lab mutex poisoned");
        if inner.state != GraphicsState::Disabled {
            inner.backend_status = status;
            inner.backend_ready = status == GraphicsStatus::Ok;
        }
    }
}

pub struct GraphicsDevice {
    inner: Arc<Mutex<Inner>>,
}

impl GraphicsDevice {
    pub fn new() -> (Self, GraphicsHandle) {
        Self::new_with_programmable(false)
    }

    pub fn new_programmable() -> (Self, GraphicsHandle) {
        Self::new_with_programmable(true)
    }

    fn new_with_programmable(programmable: bool) -> (Self, GraphicsHandle) {
        let instance_id = NEXT_INSTANCE_ID.fetch_add(1, Ordering::Relaxed);
        let inner = Arc::new(Mutex::new(Inner::new(instance_id, programmable)));
        (
            Self {
                inner: Arc::clone(&inner),
            },
            GraphicsHandle { inner },
        )
    }
}

#[derive(Clone, Copy)]
struct Target {
    object: u32,
    width: u32,
    height: u32,
}

struct Slot {
    state: GraphicsSlotState,
    key: GraphicsWorkKey,
    work: Option<GraphicsWork>,
    accepted: AcceptedOperation,
    taken: bool,
    deadline_ms: Option<u64>,
    status: GraphicsStatus,
}

#[derive(Clone, Copy)]
enum AcceptedOperation {
    Target {
        object: u32,
        width: u32,
        height: u32,
    },
    Clear,
    Present {
        width: u32,
        height: u32,
    },
    DestroyTarget,
    CreateInput {
        object: u32,
        kind: GraphicsInputKind,
    },
    Draw,
    DestroyInput {
        kind: GraphicsInputKind,
    },
    Reset,
}

#[derive(Default)]
struct Registers {
    select: u32,
    expect: u32,
    ack_id: u32,
    id: u32,
    op: u32,
    object: u32,
    a: u32,
    b: u32,
    c: u32,
    gpa_lo: u32,
    gpa_hi: u32,
    bytes: u32,
}

struct Inner {
    instance_id: u64,
    programmable: bool,
    state: GraphicsState,
    epoch: u32,
    last: u32,
    result: GraphicsStatus,
    fault: GraphicsStatus,
    slot: Option<Slot>,
    regs: Registers,
    target: Option<Target>,
    inputs: [Option<u32>; 3],
    image: Vec<u8>,
    now_ms: u64,
    backend_ready: bool,
    backend_status: GraphicsStatus,
    reset_work: Option<Slot>,
    #[cfg(test)]
    fail_next_input_allocation: bool,
}

impl Inner {
    fn new(instance_id: u64, programmable: bool) -> Self {
        Self {
            instance_id,
            programmable,
            state: GraphicsState::Off,
            epoch: 1,
            last: 0,
            result: GraphicsStatus::Ok,
            fault: GraphicsStatus::Ok,
            slot: None,
            regs: Registers::default(),
            target: None,
            inputs: [None; 3],
            image: Vec::new(),
            now_ms: 0,
            backend_ready: false,
            backend_status: GraphicsStatus::Unsupported,
            reset_work: None,
            #[cfg(test)]
            fail_next_input_allocation: false,
        }
    }

    fn finish_pending(&mut self, status: GraphicsStatus) {
        if let Some(slot) = self.slot.as_mut() {
            slot.state = GraphicsSlotState::Done;
            slot.status = status;
            slot.deadline_ms = None;
        }
    }

    fn mark_lost(&mut self, status: GraphicsStatus) {
        self.state = GraphicsState::Lost;
        self.fault = status;
        self.backend_ready = false;
        self.backend_status = status;
        self.target = None;
        self.inputs = [None; 3];
    }

    fn begin_reset(&mut self) {
        #[cfg(test)]
        {
            self.fail_next_input_allocation = false;
        }
        self.image.clear();
        self.target = None;
        self.inputs = [None; 3];
        self.slot = None;
        self.reset_work = None;
        self.last = 0;
        self.regs = Registers::default();
        if self.epoch == u32::MAX {
            self.state = GraphicsState::Disabled;
            self.fault = GraphicsStatus::Limit;
            self.result = GraphicsStatus::Limit;
            return;
        }
        self.epoch += 1;
        self.state = GraphicsState::Resetting;
        self.fault = GraphicsStatus::Ok;
        self.result = GraphicsStatus::Ok;
        let key = GraphicsWorkKey {
            instance_id: self.instance_id,
            epoch: self.epoch,
            fence: 0,
        };
        self.slot = None;
        self.reset_work = Some(Slot {
            state: GraphicsSlotState::Pending,
            key,
            work: Some(GraphicsWork {
                key,
                operation: GraphicsOperation::Reset,
            }),
            accepted: AcceptedOperation::Reset,
            taken: false,
            deadline_ms: Some(self.now_ms.saturating_add(RESET_TIMEOUT_MS)),
            status: GraphicsStatus::Ok,
        });
    }

    fn read_reg(&self, offset: u64) -> u32 {
        match offset {
            0x00 => MAGIC,
            0x04 => VERSION,
            0x08 => self.state as u32,
            0x0c => self.epoch,
            0x1c => self.result as u32,
            0x20 => self
                .slot
                .as_ref()
                .map_or(GraphicsSlotState::Empty as u32, |s| s.state as u32),
            0x24 => self.slot.as_ref().map_or(0, |s| s.key.fence),
            0x28 => self
                .slot
                .as_ref()
                .filter(|s| s.state == GraphicsSlotState::Done)
                .map_or(0, |s| s.status as u32),
            0x2c => self.fault as u32,
            0x30 => self.last,
            0x10 => self.regs.select,
            0x14 => self.regs.expect,
            0x18 => 0,
            0x34 => self.regs.ack_id,
            0x40 => self.regs.id,
            0x44 => self.regs.op,
            0x48 => self.regs.object,
            0x4c => self.regs.a,
            0x50 => self.regs.b,
            0x54 => self.regs.c,
            0x58 => self.regs.gpa_lo,
            0x5c => self.regs.gpa_hi,
            0x60 => self.regs.bytes,
            IMAGE_BASE..=0x3f_fffc => {
                let i = (offset - IMAGE_BASE) as usize;
                self.image.get(i..i + 4).map_or(0, |bytes| {
                    u32::from_le_bytes(bytes.try_into().expect("four-byte image word"))
                })
            }
            _ => 0,
        }
    }

    fn action(&mut self, action: u32, snapshotter: Option<&InputRamSnapshot<'_>>) {
        if matches!(action, 1..=4) {
            if let Err(status) = self.check_epoch() {
                self.result = status;
                return;
            }
            if self.state == GraphicsState::Disabled {
                self.result = self.fault;
                return;
            }
        }
        self.result = match action {
            1 => self.open(),
            2 => self.submit(snapshotter),
            3 => self.ack(),
            4 => self.reset(),
            _ => GraphicsStatus::BadCommand,
        };
    }

    fn check_epoch(&self) -> Result<(), GraphicsStatus> {
        if self.regs.expect != self.epoch {
            Err(GraphicsStatus::StaleEpoch)
        } else {
            Ok(())
        }
    }

    fn open(&mut self) -> GraphicsStatus {
        if let Err(e) = self.check_epoch() {
            return e;
        }
        if self.state != GraphicsState::Off {
            return GraphicsStatus::BadState;
        }
        if self.regs.select != VERSION {
            return GraphicsStatus::BadVersion;
        }
        if self.backend_status != GraphicsStatus::Ok || !self.backend_ready {
            return self.backend_status;
        }
        self.state = GraphicsState::Ready;
        GraphicsStatus::Ok
    }

    fn submit(&mut self, snapshotter: Option<&InputRamSnapshot<'_>>) -> GraphicsStatus {
        if let Err(e) = self.check_epoch() {
            return e;
        }
        if self.state == GraphicsState::Lost {
            return self.fault;
        }
        if self.state == GraphicsState::Disabled {
            return GraphicsStatus::DeviceLost;
        }
        if self.state != GraphicsState::Ready {
            return GraphicsStatus::BadState;
        }
        if self.slot.is_some() {
            return GraphicsStatus::Busy;
        }
        if self.last == u32::MAX {
            return GraphicsStatus::Limit;
        }
        let id = self.regs.id;
        if id == 0 || id != self.last + 1 {
            return GraphicsStatus::BadId;
        }
        let (operation, accepted) = match self.regs.op {
            1 => {
                if self.regs.object != id
                    || self.regs.c != 0
                    || self.regs.gpa_lo != 0
                    || self.regs.gpa_hi != 0
                    || self.regs.bytes != 0
                {
                    return GraphicsStatus::BadArgument;
                }
                if self.regs.a == 0 || self.regs.b == 0 {
                    return GraphicsStatus::BadArgument;
                }
                if self.regs.a > 800 || self.regs.b > 600 {
                    return GraphicsStatus::Limit;
                }
                if self.target.is_some() {
                    return GraphicsStatus::Limit;
                }
                let (width, height) = (self.regs.a, self.regs.b);
                (
                    GraphicsOperation::Target {
                        object: id,
                        width,
                        height,
                    },
                    AcceptedOperation::Target {
                        object: id,
                        width,
                        height,
                    },
                )
            }
            2..=4 => {
                if !self.programmable {
                    return GraphicsStatus::Unsupported;
                }
                if self.regs.object != id {
                    return GraphicsStatus::BadArgument;
                }
                if self.regs.a != 0 || self.regs.b != 0 || self.regs.c != 0 {
                    return GraphicsStatus::BadArgument;
                }
                if let Err(status) = validate_input_size(self.regs.op, self.regs.bytes) {
                    return status;
                }
                let kind = match self.regs.op {
                    2 => GraphicsInputKind::Vertices,
                    3 => GraphicsInputKind::VertexShader,
                    4 => GraphicsInputKind::PixelShader,
                    _ => unreachable!(),
                };
                if self.inputs[kind.index()].is_some() {
                    return GraphicsStatus::Limit;
                }
                let Some(snapshotter) = snapshotter else {
                    return GraphicsStatus::Unsupported;
                };
                let gpa = u64::from(self.regs.gpa_lo) | (u64::from(self.regs.gpa_hi) << 32);
                #[cfg(test)]
                let snapshot = snapshotter.snapshot_with_test_no_memory(
                    self.regs.op,
                    gpa,
                    self.regs.bytes,
                    &mut self.fail_next_input_allocation,
                );
                #[cfg(not(test))]
                let snapshot = snapshotter.snapshot(self.regs.op, gpa, self.regs.bytes);
                let input = match snapshot {
                    Ok(input) => OwnedGraphicsInput::from_snapshot(input),
                    Err(status) => return status,
                };
                let operation = match kind {
                    GraphicsInputKind::Vertices => {
                        GraphicsOperation::Vertices { object: id, input }
                    }
                    GraphicsInputKind::VertexShader => {
                        GraphicsOperation::VertexShader { object: id, input }
                    }
                    GraphicsInputKind::PixelShader => {
                        GraphicsOperation::PixelShader { object: id, input }
                    }
                };
                (
                    operation,
                    AcceptedOperation::CreateInput { object: id, kind },
                )
            }
            5 | 6 | 7 | 8 => {
                if self.regs.op == 6 && !self.programmable {
                    return GraphicsStatus::Unsupported;
                }
                if self.regs.op == 5 && self.regs.b != 0 {
                    return GraphicsStatus::BadArgument;
                }
                if matches!(self.regs.op, 7 | 8) && (self.regs.a != 0 || self.regs.b != 0) {
                    return GraphicsStatus::BadArgument;
                }
                if (self.regs.op != 6 && self.regs.c != 0)
                    || self.regs.gpa_lo != 0
                    || self.regs.gpa_hi != 0
                    || self.regs.bytes != 0
                {
                    return GraphicsStatus::BadArgument;
                }
                match self.regs.op {
                    5 | 7 => {
                        let Some(target) = self.target else {
                            return GraphicsStatus::BadObject;
                        };
                        if self.regs.object != target.object {
                            return GraphicsStatus::BadObject;
                        }
                        if self.regs.op == 5 {
                            (
                                GraphicsOperation::Clear {
                                    object: target.object,
                                    rgba: self.regs.a,
                                },
                                AcceptedOperation::Clear,
                            )
                        } else {
                            (
                                GraphicsOperation::Present {
                                    object: target.object,
                                    width: target.width,
                                    height: target.height,
                                },
                                AcceptedOperation::Present {
                                    width: target.width,
                                    height: target.height,
                                },
                            )
                        }
                    }
                    6 => {
                        let Some(target) = self.target else {
                            return GraphicsStatus::BadObject;
                        };
                        if self.regs.object != target.object {
                            return GraphicsStatus::BadObject;
                        }
                        if self.inputs[0] != Some(self.regs.a) || self.regs.a == 0 {
                            return GraphicsStatus::BadObject;
                        }
                        if self.inputs[1] != Some(self.regs.b) || self.regs.b == 0 {
                            return GraphicsStatus::BadObject;
                        }
                        if self.inputs[2] != Some(self.regs.c) || self.regs.c == 0 {
                            return GraphicsStatus::BadObject;
                        }
                        (
                            GraphicsOperation::Draw {
                                object: target.object,
                                vertices: self.regs.a,
                                vertex_shader: self.regs.b,
                                pixel_shader: self.regs.c,
                            },
                            AcceptedOperation::Draw,
                        )
                    }
                    8 => {
                        if let Some(target) = self
                            .target
                            .filter(|target| target.object == self.regs.object)
                        {
                            (
                                GraphicsOperation::Destroy {
                                    object: target.object,
                                },
                                AcceptedOperation::DestroyTarget,
                            )
                        } else if let Some(kind) = [
                            GraphicsInputKind::Vertices,
                            GraphicsInputKind::VertexShader,
                            GraphicsInputKind::PixelShader,
                        ]
                        .into_iter()
                        .find(|kind| self.inputs[kind.index()] == Some(self.regs.object))
                        {
                            (
                                GraphicsOperation::DestroyInput {
                                    object: self.regs.object,
                                    kind,
                                },
                                AcceptedOperation::DestroyInput { kind },
                            )
                        } else {
                            return GraphicsStatus::BadObject;
                        }
                    }
                    _ => unreachable!(),
                }
            }
            _ => return GraphicsStatus::Unsupported,
        };
        self.last = id;
        let key = GraphicsWorkKey {
            instance_id: self.instance_id,
            epoch: self.epoch,
            fence: id,
        };
        self.slot = Some(Slot {
            state: GraphicsSlotState::Pending,
            key,
            work: Some(GraphicsWork { key, operation }),
            accepted,
            taken: false,
            deadline_ms: Some(self.now_ms.saturating_add(COMMAND_TIMEOUT_MS)),
            status: GraphicsStatus::Ok,
        });
        GraphicsStatus::Ok
    }

    fn ack(&mut self) -> GraphicsStatus {
        if let Err(e) = self.check_epoch() {
            return e;
        }
        if self.state != GraphicsState::Ready && self.state != GraphicsState::Lost {
            return GraphicsStatus::BadState;
        }
        let Some(slot) = self.slot.as_ref() else {
            return GraphicsStatus::BadState;
        };
        if slot.state != GraphicsSlotState::Done {
            return GraphicsStatus::BadState;
        }
        if self.regs.ack_id != slot.key.fence {
            return GraphicsStatus::BadId;
        }
        self.slot = None;
        self.image.clear();
        GraphicsStatus::Ok
    }

    fn reset(&mut self) -> GraphicsStatus {
        if let Err(e) = self.check_epoch() {
            return e;
        }
        if self.state != GraphicsState::Ready && self.state != GraphicsState::Lost {
            return GraphicsStatus::BadState;
        }
        if self.slot.is_some() {
            return GraphicsStatus::Busy;
        }
        self.begin_reset();
        self.result
    }
}

impl BusDevice for GraphicsDevice {
    fn read(&mut self, access: DeviceAccess) -> Result<u64, DeviceError> {
        check_access(access)?;
        let inner = self.inner.lock().expect("graphics lab mutex poisoned");
        Ok(u64::from(inner.read_reg(access.offset)))
    }

    fn write(&mut self, access: DeviceAccess, value: u64) -> Result<(), DeviceError> {
        check_access(access)?;
        let mut inner = self.inner.lock().expect("graphics lab mutex poisoned");
        let value = value as u32;
        match access.offset {
            0x10 => inner.regs.select = value,
            0x14 => inner.regs.expect = value,
            0x18 => inner.action(value, None),
            0x34 => inner.regs.ack_id = value,
            0x40 => inner.regs.id = value,
            0x44 => inner.regs.op = value,
            0x48 => inner.regs.object = value,
            0x4c => inner.regs.a = value,
            0x50 => inner.regs.b = value,
            0x54 => inner.regs.c = value,
            0x58 => inner.regs.gpa_lo = value,
            0x5c => inner.regs.gpa_hi = value,
            0x60 => inner.regs.bytes = value,
            _ => {}
        }
        Ok(())
    }

    fn write_with_input_snapshot(
        &mut self,
        access: DeviceAccess,
        value: u64,
        snapshot: &InputRamSnapshot<'_>,
    ) -> Result<(), DeviceError> {
        check_access(access)?;
        if access.offset != 0x18 {
            return self.write(access, value);
        }
        let mut inner = self.inner.lock().expect("graphics lab mutex poisoned");
        inner.action(value as u32, Some(snapshot));
        Ok(())
    }

    fn write_needs_board_service(&self) -> bool {
        false
    }
}

fn check_access(access: DeviceAccess) -> Result<(), DeviceError> {
    if access.space != IoSpace::Mmio {
        return Err(DeviceError::UnsupportedSpace);
    }
    if access.width != AccessWidth::Dword {
        return Err(DeviceError::UnsupportedWidth);
    }
    if access.offset & 3 != 0 {
        return Err(DeviceError::Misaligned);
    }
    if access.offset >= LAB_SIZE {
        return Err(DeviceError::UnknownOffset);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::{BusAccessError, MachineBus, MmioBinding};
    use crate::physical_memory::{
        GuestPhysicalAddress, GuestPhysicalRange, MachineMemoryMap, MemoryRegionKind,
        MemoryRegionSpec, RamLimits,
    };

    fn bus() -> (MachineBus, GraphicsHandle) {
        bus_for_device(GraphicsDevice::new())
    }

    fn programmable_bus() -> (MachineBus, GraphicsHandle) {
        bus_for_device(GraphicsDevice::new_programmable())
    }

    fn bus_for_device(
        (device, handle): (GraphicsDevice, GraphicsHandle),
    ) -> (MachineBus, GraphicsHandle) {
        let map = MachineMemoryMap::new(
            36,
            vec![
                MemoryRegionSpec::new(
                    GuestPhysicalRange::new(GuestPhysicalAddress::new(0), 0x10_0000).unwrap(),
                    MemoryRegionKind::Ram,
                ),
                MemoryRegionSpec::new(
                    GuestPhysicalRange::new(GuestPhysicalAddress::new(LAB_BASE), LAB_SIZE).unwrap(),
                    MemoryRegionKind::Mmio,
                ),
            ],
        )
        .unwrap();
        let bus = MachineBus::new(
            map,
            RamLimits::new(0x10_0000),
            vec![Box::new(device)],
            vec![MmioBinding {
                region_start: GuestPhysicalAddress::new(LAB_BASE),
                device_index: 0,
            }],
            vec![],
        )
        .unwrap();
        (bus, handle)
    }

    fn write(bus: &mut MachineBus, offset: u64, value: u32) {
        bus.write_physical(
            GuestPhysicalAddress::new(LAB_BASE + offset),
            AccessWidth::Dword,
            u64::from(value),
            |_| {},
        )
        .unwrap();
    }

    fn read(bus: &mut MachineBus, offset: u64) -> u32 {
        bus.read_physical(
            GuestPhysicalAddress::new(LAB_BASE + offset),
            AccessWidth::Dword,
        )
        .unwrap() as u32
    }

    fn open(bus: &mut MachineBus, handle: &GraphicsHandle) {
        handle.set_backend_ready(true);
        write(bus, 0x10, VERSION);
        write(bus, 0x14, 1);
        write(bus, 0x18, 1);
        assert_eq!(read(bus, 0x1c), GraphicsStatus::Ok as u32);
    }

    fn submit_command(
        bus: &mut MachineBus,
        epoch: u32,
        fence: u32,
        opcode: u32,
        object: u32,
        args: [u32; 3],
    ) {
        for (offset, value) in [
            (0x40, fence),
            (0x44, opcode),
            (0x48, object),
            (0x4c, args[0]),
            (0x50, args[1]),
            (0x54, args[2]),
            (0x58, 0),
            (0x5c, 0),
            (0x60, 0),
        ] {
            write(bus, offset, value);
        }
        write(bus, 0x14, epoch);
        write(bus, 0x18, 2);
    }

    fn acknowledge_command(bus: &mut MachineBus, epoch: u32, fence: u32) {
        write(bus, 0x34, fence);
        write(bus, 0x14, epoch);
        write(bus, 0x18, 3);
    }

    fn open_epoch(bus: &mut MachineBus, handle: &GraphicsHandle, epoch: u32) {
        handle.set_backend_ready(true);
        write(bus, 0x10, VERSION);
        write(bus, 0x14, epoch);
        write(bus, 0x18, 1);
        assert_eq!(read(bus, 0x1c), GraphicsStatus::Ok as u32);
        assert_eq!(read(bus, 0x08), GraphicsState::Ready as u32);
        assert_eq!(read(bus, 0x0c), epoch);
    }

    fn write_ram(bus: &mut MachineBus, gpa: u64, input: &[u8]) {
        for (index, byte) in input.iter().copied().enumerate() {
            bus.write_physical(
                GuestPhysicalAddress::new(gpa + index as u64),
                AccessWidth::Byte,
                u64::from(byte),
                |_| {},
            )
            .unwrap();
        }
    }

    fn bus_with_regions(mut regions: Vec<MemoryRegionSpec>) -> MachineBus {
        regions.push(MemoryRegionSpec::new(
            GuestPhysicalRange::new(GuestPhysicalAddress::new(LAB_BASE), LAB_SIZE).unwrap(),
            MemoryRegionKind::Mmio,
        ));
        let map = MachineMemoryMap::new(36, regions).unwrap();
        let (device, _) = GraphicsDevice::new();
        let mmio = map
            .regions()
            .iter()
            .filter(|region| region.kind == MemoryRegionKind::Mmio)
            .map(|region| MmioBinding {
                region_start: region.range.start(),
                device_index: 0,
            })
            .collect();
        MachineBus::new(
            map,
            RamLimits::new(0x10000),
            vec![Box::new(device)],
            mmio,
            vec![],
        )
        .unwrap()
    }

    #[test]
    fn real_bus_runs_target_present_and_ack_with_exact_image_bytes() {
        let (mut bus, handle) = bus();
        open(&mut bus, &handle);
        for (offset, value) in [(0x40, 1), (0x44, 1), (0x48, 1), (0x4c, 2), (0x50, 1)] {
            write(&mut bus, offset, value);
        }
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 2);
        let work = handle.take_work().unwrap();
        write(&mut bus, 0x40, 2);
        write(&mut bus, 0x44, 7);
        write(&mut bus, 0x48, 1);
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 2);
        assert_eq!(read(&mut bus, 0x1c), GraphicsStatus::Busy as u32);
        assert_eq!(read(&mut bus, 0x30), 1);
        assert_eq!(
            work.operation,
            GraphicsOperation::Target {
                object: 1,
                width: 2,
                height: 1
            }
        );
        assert!(handle.complete(work.key, GraphicsCompletion::ok()));
        assert_eq!(read(&mut bus, 0x20), GraphicsSlotState::Done as u32);
        write(&mut bus, 0x34, 2);
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 3);
        assert_eq!(read(&mut bus, 0x1c), GraphicsStatus::BadId as u32);
        write(&mut bus, 0x34, 1);
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 3);

        for (offset, value) in [
            (0x40, 2),
            (0x44, 5),
            (0x48, 1),
            (0x4c, 0xff70_1919),
            (0x50, 0),
        ] {
            write(&mut bus, offset, value);
        }
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 2);
        let clear = handle.take_work().unwrap();
        assert_eq!(
            clear.operation,
            GraphicsOperation::Clear {
                object: 1,
                rgba: 0xff70_1919
            }
        );
        assert!(handle.complete(clear.key, GraphicsCompletion::ok()));
        write(&mut bus, 0x34, 2);
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 3);

        for (offset, value) in [(0x40, 3), (0x44, 7), (0x48, 1), (0x4c, 0), (0x50, 0)] {
            write(&mut bus, offset, value);
        }
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 2);
        let work = handle.take_work().unwrap();
        assert_eq!(
            work.operation,
            GraphicsOperation::Present {
                object: 1,
                width: 2,
                height: 1
            }
        );
        assert!(handle.complete(
            work.key,
            GraphicsCompletion {
                status: GraphicsStatus::Ok,
                image: Some(GraphicsImage {
                    width: 2,
                    height: 1,
                    bgrx: vec![0x70, 0x19, 0x19, 0xff, 4, 3, 2, 0xff]
                }),
            },
        ));
        assert_eq!(read(&mut bus, IMAGE_BASE), 0x0019_1970);
        assert_eq!(read(&mut bus, IMAGE_BASE + 4), 0x0002_0304);
        write(&mut bus, 0x34, 3);
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 3);
        assert_eq!(read(&mut bus, IMAGE_BASE), 0);

        for (offset, value) in [(0x40, 4), (0x44, 8), (0x48, 1)] {
            write(&mut bus, offset, value);
        }
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 2);
        let destroy = handle.take_work().unwrap();
        assert_eq!(destroy.operation, GraphicsOperation::Destroy { object: 1 });
        assert!(handle.complete(destroy.key, GraphicsCompletion::ok()));
        write(&mut bus, 0x34, 4);
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 3);
    }

    #[test]
    fn wrong_width_is_rejected_by_real_bus_before_state_changes() {
        let (mut bus, handle) = bus();
        assert_eq!(
            bus.write_physical(
                GuestPhysicalAddress::new(LAB_BASE + 0x10),
                AccessWidth::Byte,
                1,
                |_| {},
            ),
            Err(BusAccessError::Device {
                device_index: 0,
                source: DeviceError::UnsupportedWidth
            }),
        );
        open(&mut bus, &handle);
        assert_eq!(read(&mut bus, 0x08), GraphicsState::Ready as u32);
    }

    #[test]
    fn open_reports_no_memory_and_can_be_retried_after_backend_recovery() {
        let (mut bus, handle) = bus();
        handle.set_backend_status(GraphicsStatus::NoMemory);
        write(&mut bus, 0x10, VERSION);
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 1);
        assert_eq!(read(&mut bus, 0x1c), GraphicsStatus::NoMemory as u32);
        assert_eq!(read(&mut bus, 0x08), GraphicsState::Off as u32);
        open(&mut bus, &handle);
    }

    #[test]
    fn rw_registers_read_back_and_unknown_action_precedes_epoch_check() {
        let (mut bus, _) = bus();
        for (offset, value) in [
            (0x10, VERSION),
            (0x14, 0x1234),
            (0x34, 0x2345),
            (0x40, 0x3456),
            (0x44, 5),
            (0x48, 0x4567),
            (0x4c, 11),
            (0x50, 12),
            (0x54, 13),
            (0x58, 14),
            (0x5c, 15),
            (0x60, 16),
        ] {
            write(&mut bus, offset, value);
            assert_eq!(read(&mut bus, offset), value);
        }
        write(&mut bus, 0x14, 999);
        write(&mut bus, 0x18, 99);
        assert_eq!(read(&mut bus, 0x1c), GraphicsStatus::BadCommand as u32);
        write(&mut bus, 0x18, 3);
        assert_eq!(read(&mut bus, 0x1c), GraphicsStatus::StaleEpoch as u32);
    }

    #[test]
    fn completion_is_rejected_until_work_was_taken_for_commands_and_reset() {
        let (mut bus, handle) = bus();
        open(&mut bus, &handle);
        for (offset, value) in [(0x40, 1), (0x44, 1), (0x48, 1), (0x4c, 1), (0x50, 1)] {
            write(&mut bus, offset, value);
        }
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 2);
        let command_key = handle.inner.lock().unwrap().slot.as_ref().unwrap().key;
        assert!(!handle.complete(command_key, GraphicsCompletion::ok()));
        let command = handle.take_work().unwrap();
        assert!(handle.complete(command.key, GraphicsCompletion::ok()));
        write(&mut bus, 0x34, 1);
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 3);
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 4);
        let reset_key = handle
            .inner
            .lock()
            .unwrap()
            .reset_work
            .as_ref()
            .unwrap()
            .key;
        assert!(!handle.complete(reset_key, GraphicsCompletion::ok()));
        let reset = handle.take_work().unwrap();
        assert!(handle.complete(reset.key, GraphicsCompletion::ok()));
        assert_eq!(read(&mut bus, 0x08), GraphicsState::Off as u32);
    }

    #[test]
    fn external_reset_at_max_epoch_clears_done_present_before_disabling() {
        let (mut bus, handle) = bus();
        open(&mut bus, &handle);
        for (offset, value) in [(0x40, 1), (0x44, 1), (0x48, 1), (0x4c, 1), (0x50, 1)] {
            write(&mut bus, offset, value);
        }
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 2);
        let target = handle.take_work().unwrap();
        assert!(handle.complete(target.key, GraphicsCompletion::ok()));
        write(&mut bus, 0x34, 1);
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 3);
        for (offset, value) in [(0x40, 2), (0x44, 7), (0x48, 1), (0x4c, 0), (0x50, 0)] {
            write(&mut bus, offset, value);
        }
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 2);
        let present = handle.take_work().unwrap();
        assert!(handle.complete(
            present.key,
            GraphicsCompletion {
                status: GraphicsStatus::Ok,
                image: Some(GraphicsImage {
                    width: 1,
                    height: 1,
                    bgrx: vec![9, 8, 7, 255]
                }),
            },
        ));
        assert_eq!(read(&mut bus, IMAGE_BASE), 0x0007_0809);
        {
            let mut inner = handle.inner.lock().unwrap();
            inner.epoch = u32::MAX;
        }
        handle.external_reset();
        assert_eq!(read(&mut bus, 0x08), GraphicsState::Disabled as u32);
        assert_eq!(read(&mut bus, 0x1c), GraphicsStatus::Limit as u32);
        assert_eq!(read(&mut bus, 0x2c), GraphicsStatus::Limit as u32);
        assert_eq!(read(&mut bus, 0x20), GraphicsSlotState::Empty as u32);
        assert_eq!(read(&mut bus, 0x30), 0);
        assert_eq!(read(&mut bus, IMAGE_BASE), 0);
        assert!(!handle.complete(present.key, GraphicsCompletion::ok()));
    }

    #[test]
    fn last_max_requires_ack_before_reset_and_blocks_next_submit() {
        let (mut bus, handle) = bus();
        open(&mut bus, &handle);
        {
            let mut inner = handle.inner.lock().unwrap();
            inner.last = u32::MAX - 1;
        }
        for (offset, value) in [
            (0x40, u32::MAX),
            (0x44, 1),
            (0x48, u32::MAX),
            (0x4c, 1),
            (0x50, 1),
        ] {
            write(&mut bus, offset, value);
        }
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 2);
        let target = handle.take_work().unwrap();
        assert!(handle.complete(target.key, GraphicsCompletion::ok()));
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 4);
        assert_eq!(read(&mut bus, 0x1c), GraphicsStatus::Busy as u32);
        write(&mut bus, 0x34, u32::MAX);
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 3);
        for (offset, value) in [(0x40, u32::MAX), (0x44, 8), (0x48, u32::MAX)] {
            write(&mut bus, offset, value);
        }
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 2);
        assert_eq!(read(&mut bus, 0x1c), GraphicsStatus::Limit as u32);
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 4);
        assert_eq!(read(&mut bus, 0x08), GraphicsState::Resetting as u32);
    }

    #[test]
    fn loss_is_visible_in_empty_pending_and_done_present_states() {
        let (mut empty_bus, empty) = bus();
        open(&mut empty_bus, &empty);
        empty.signal_loss();
        assert_eq!(read(&mut empty_bus, 0x08), GraphicsState::Lost as u32);
        assert_eq!(
            read(&mut empty_bus, 0x2c),
            GraphicsStatus::DeviceLost as u32
        );
        assert_eq!(read(&mut empty_bus, 0x20), GraphicsSlotState::Empty as u32);

        let (mut pending_bus, pending) = bus();
        open(&mut pending_bus, &pending);
        for (offset, value) in [(0x40, 1), (0x44, 1), (0x48, 1), (0x4c, 1), (0x50, 1)] {
            write(&mut pending_bus, offset, value);
        }
        write(&mut pending_bus, 0x14, 1);
        write(&mut pending_bus, 0x18, 2);
        pending.signal_loss();
        assert_eq!(read(&mut pending_bus, 0x20), GraphicsSlotState::Done as u32);
        assert_eq!(
            read(&mut pending_bus, 0x28),
            GraphicsStatus::DeviceLost as u32
        );
        assert!(pending.take_work().is_none());

        let (mut done_bus, done) = bus();
        open(&mut done_bus, &done);
        for (offset, value) in [(0x40, 1), (0x44, 1), (0x48, 1), (0x4c, 1), (0x50, 1)] {
            write(&mut done_bus, offset, value);
        }
        write(&mut done_bus, 0x14, 1);
        write(&mut done_bus, 0x18, 2);
        let target = done.take_work().unwrap();
        assert!(done.complete(target.key, GraphicsCompletion::ok()));
        write(&mut done_bus, 0x34, 1);
        write(&mut done_bus, 0x14, 1);
        write(&mut done_bus, 0x18, 3);
        for (offset, value) in [(0x40, 2), (0x44, 7), (0x48, 1), (0x4c, 0), (0x50, 0)] {
            write(&mut done_bus, offset, value);
        }
        write(&mut done_bus, 0x14, 1);
        write(&mut done_bus, 0x18, 2);
        let present = done.take_work().unwrap();
        assert!(done.complete(
            present.key,
            GraphicsCompletion {
                status: GraphicsStatus::Ok,
                image: Some(GraphicsImage {
                    width: 1,
                    height: 1,
                    bgrx: vec![1, 2, 3, 255]
                })
            },
        ));
        done.signal_loss();
        assert_eq!(read(&mut done_bus, 0x28), GraphicsStatus::Ok as u32);
        assert_eq!(read(&mut done_bus, IMAGE_BASE), 0x0003_0201);
        write(&mut done_bus, 0x34, 2);
        write(&mut done_bus, 0x14, 1);
        write(&mut done_bus, 0x18, 3);
        assert_eq!(read(&mut done_bus, IMAGE_BASE), 0);
    }

    #[test]
    fn validation_precedence_does_not_consume_an_invalid_target_id() {
        let (mut bus, handle) = bus();
        open(&mut bus, &handle);
        for (offset, value) in [(0x40, 1), (0x44, 1), (0x48, 1), (0x4c, 1), (0x50, 1)] {
            write(&mut bus, offset, value);
        }
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 2);
        let work = handle.take_work().unwrap();
        assert!(handle.complete(work.key, GraphicsCompletion::ok()));
        write(&mut bus, 0x34, 1);
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 3);

        for (offset, value) in [(0x40, 2), (0x44, 1), (0x48, 2), (0x4c, 0), (0x50, 1)] {
            write(&mut bus, offset, value);
        }
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 2);
        assert_eq!(read(&mut bus, 0x1c), GraphicsStatus::BadArgument as u32);
        assert_eq!(read(&mut bus, 0x30), 1);

        for (offset, value) in [(0x40, 2), (0x44, 1), (0x48, 2), (0x4c, 801), (0x50, 1)] {
            write(&mut bus, offset, value);
        }
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 2);
        assert_eq!(read(&mut bus, 0x1c), GraphicsStatus::Limit as u32);
        assert_eq!(read(&mut bus, 0x30), 1);

        for (offset, value) in [(0x40, 2), (0x44, 7), (0x48, 99), (0x4c, 1), (0x50, 0)] {
            write(&mut bus, offset, value);
        }
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 2);
        assert_eq!(read(&mut bus, 0x1c), GraphicsStatus::BadArgument as u32);
        assert_eq!(read(&mut bus, 0x30), 1);

        for (offset, value) in [(0x40, 2), (0x44, 6), (0x48, 1), (0x4c, 0), (0x50, 0)] {
            write(&mut bus, offset, value);
        }
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 2);
        assert_eq!(read(&mut bus, 0x1c), GraphicsStatus::Unsupported as u32);
        assert_eq!(read(&mut bus, 0x30), 1);

        for (offset, value) in [(0x40, 2), (0x44, 5), (0x48, 1), (0x4c, 7), (0x50, 1)] {
            write(&mut bus, offset, value);
        }
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 2);
        assert_eq!(read(&mut bus, 0x1c), GraphicsStatus::BadArgument as u32);
        assert_eq!(read(&mut bus, 0x30), 1);
    }

    #[test]
    fn command_timeout_is_sticky_and_late_completion_cannot_resurrect_work() {
        let (mut bus, handle) = bus();
        open(&mut bus, &handle);
        for (offset, value) in [(0x40, 1), (0x44, 1), (0x48, 1), (0x4c, 1), (0x50, 1)] {
            write(&mut bus, offset, value);
        }
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 2);
        let work = handle.take_work().unwrap();
        handle.tick_to(4_999).unwrap();
        assert_eq!(read(&mut bus, 0x20), GraphicsSlotState::Pending as u32);
        handle.tick_to(5_000).unwrap();
        assert_eq!(read(&mut bus, 0x20), GraphicsSlotState::Done as u32);
        assert_eq!(read(&mut bus, 0x28), GraphicsStatus::Timeout as u32);
        assert_eq!(read(&mut bus, 0x2c), GraphicsStatus::Timeout as u32);
        assert!(handle.take_work().is_none());
        assert!(!handle.complete(work.key, GraphicsCompletion::ok()));
        handle.signal_loss();
        assert_eq!(read(&mut bus, 0x2c), GraphicsStatus::Timeout as u32);
        write(&mut bus, 0x40, 2);
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 2);
        assert_eq!(read(&mut bus, 0x1c), GraphicsStatus::Timeout as u32);
    }

    #[test]
    fn timeout_boundary_with_nonzero_start_keeps_reused_fence_isolated_across_reset() {
        let (mut bus, handle) = bus();
        open(&mut bus, &handle);

        handle.tick_to(1_000).unwrap();
        submit_command(&mut bus, 1, 1, 1, 1, [1, 1, 0]);
        let early = handle.take_work().unwrap();
        handle.tick_to(5_999).unwrap();
        assert_eq!(read(&mut bus, 0x20), GraphicsSlotState::Pending as u32);
        assert!(handle.complete(early.key, GraphicsCompletion::ok()));
        assert_eq!(read(&mut bus, 0x08), GraphicsState::Ready as u32);
        assert_eq!(read(&mut bus, 0x20), GraphicsSlotState::Done as u32);
        assert_eq!(read(&mut bus, 0x24), 1);
        assert_eq!(read(&mut bus, 0x28), GraphicsStatus::Ok as u32);
        assert_eq!(read(&mut bus, 0x2c), GraphicsStatus::Ok as u32);
        acknowledge_command(&mut bus, 1, 1);
        assert_eq!(read(&mut bus, 0x20), GraphicsSlotState::Empty as u32);
        assert_eq!(read(&mut bus, 0x30), 1);

        submit_command(&mut bus, 1, 2, 5, 1, [0x1234_5678, 0, 0]);
        let late = handle.take_work().unwrap();
        assert_eq!(late.key.fence, 2);
        assert_eq!(read(&mut bus, 0x30), 2);
        handle.tick_to(10_998).unwrap();
        assert_eq!(read(&mut bus, 0x08), GraphicsState::Ready as u32);
        assert_eq!(read(&mut bus, 0x20), GraphicsSlotState::Pending as u32);
        handle.tick_to(10_999).unwrap();
        assert_eq!(read(&mut bus, 0x08), GraphicsState::Lost as u32);
        assert_eq!(read(&mut bus, 0x20), GraphicsSlotState::Done as u32);
        assert_eq!(read(&mut bus, 0x24), 2);
        assert_eq!(read(&mut bus, 0x28), GraphicsStatus::Timeout as u32);
        assert_eq!(read(&mut bus, 0x2c), GraphicsStatus::Timeout as u32);
        assert_eq!(read(&mut bus, 0x30), 2);
        assert!(!handle.complete(late.key, GraphicsCompletion::ok()));
        assert_eq!(read(&mut bus, 0x28), GraphicsStatus::Timeout as u32);

        acknowledge_command(&mut bus, 1, 2);
        assert_eq!(read(&mut bus, 0x20), GraphicsSlotState::Empty as u32);
        assert_eq!(read(&mut bus, 0x30), 2);
        assert_eq!(read(&mut bus, 0x2c), GraphicsStatus::Timeout as u32);
        acknowledge_command(&mut bus, 1, 2);
        assert_eq!(read(&mut bus, 0x1c), GraphicsStatus::BadState as u32);
        assert_eq!(read(&mut bus, 0x30), 2);

        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 4);
        let reset = handle.take_work().unwrap();
        assert_eq!(reset.key.fence, 0);
        assert_eq!(read(&mut bus, 0x08), GraphicsState::Resetting as u32);
        assert!(handle.complete(reset.key, GraphicsCompletion::ok()));
        assert_eq!(read(&mut bus, 0x08), GraphicsState::Off as u32);
        assert_eq!(read(&mut bus, 0x0c), 2);

        open_epoch(&mut bus, &handle, 2);
        submit_command(&mut bus, 2, 1, 1, 1, [1, 1, 0]);
        let new_epoch_target = handle.take_work().unwrap();
        assert!(handle.complete(new_epoch_target.key, GraphicsCompletion::ok()));
        acknowledge_command(&mut bus, 2, 1);
        submit_command(&mut bus, 2, 2, 5, 1, [0x1234_5678, 0, 0]);
        let reused_fence = handle.take_work().unwrap();
        assert_eq!(reused_fence.key.epoch, 2);
        assert_eq!(reused_fence.key.fence, late.key.fence);
        assert!(!handle.complete(late.key, GraphicsCompletion::ok()));
        assert_eq!(read(&mut bus, 0x08), GraphicsState::Ready as u32);
        assert_eq!(read(&mut bus, 0x20), GraphicsSlotState::Pending as u32);
        assert_eq!(read(&mut bus, 0x24), 2);
        assert_eq!(read(&mut bus, 0x28), GraphicsStatus::Ok as u32);
        assert_eq!(read(&mut bus, 0x30), 2);
        assert!(handle.complete(reused_fence.key, GraphicsCompletion::ok()));
        assert_eq!(read(&mut bus, 0x20), GraphicsSlotState::Done as u32);
        assert_eq!(read(&mut bus, 0x28), GraphicsStatus::Ok as u32);
        acknowledge_command(&mut bus, 2, 2);
        assert_eq!(read(&mut bus, 0x30), 2);
        assert_eq!(read(&mut bus, 0x20), GraphicsSlotState::Empty as u32);
    }

    #[test]
    fn external_reset_cancels_unread_present_image_and_allows_new_epoch_work() {
        let (mut bus, handle) = bus();
        open(&mut bus, &handle);
        submit_command(&mut bus, 1, 1, 1, 1, [1, 1, 0]);
        let target = handle.take_work().unwrap();
        assert!(handle.complete(target.key, GraphicsCompletion::ok()));
        acknowledge_command(&mut bus, 1, 1);

        submit_command(&mut bus, 1, 2, 7, 1, [0; 3]);
        let present = handle.take_work().unwrap();
        assert!(handle.complete(
            present.key,
            GraphicsCompletion {
                status: GraphicsStatus::Ok,
                image: Some(GraphicsImage {
                    width: 1,
                    height: 1,
                    bgrx: vec![0x33, 0x22, 0x11, 0xff],
                }),
            },
        ));
        assert_eq!(read(&mut bus, 0x08), GraphicsState::Ready as u32);
        assert_eq!(read(&mut bus, 0x20), GraphicsSlotState::Done as u32);
        assert_eq!(read(&mut bus, 0x24), 2);
        assert_eq!(read(&mut bus, 0x28), GraphicsStatus::Ok as u32);
        assert_eq!(read(&mut bus, 0x2c), GraphicsStatus::Ok as u32);
        assert_eq!(read(&mut bus, 0x30), 2);
        assert_eq!(handle.inner.lock().unwrap().image, [0x33, 0x22, 0x11, 0]);

        handle.external_reset();
        assert_eq!(read(&mut bus, 0x08), GraphicsState::Resetting as u32);
        assert_eq!(read(&mut bus, 0x0c), 2);
        assert_eq!(read(&mut bus, 0x20), GraphicsSlotState::Empty as u32);
        assert_eq!(read(&mut bus, 0x24), 0);
        assert_eq!(read(&mut bus, 0x28), GraphicsStatus::Ok as u32);
        assert_eq!(read(&mut bus, 0x2c), GraphicsStatus::Ok as u32);
        assert_eq!(read(&mut bus, 0x30), 0);
        assert_eq!(read(&mut bus, IMAGE_BASE), 0);
        assert!(!handle.complete(present.key, GraphicsCompletion::ok()));

        let reset = handle.take_work().unwrap();
        assert_eq!(reset.operation, GraphicsOperation::Reset);
        assert!(handle.complete(reset.key, GraphicsCompletion::ok()));
        open_epoch(&mut bus, &handle, 2);
        submit_command(&mut bus, 2, 1, 1, 1, [1, 1, 0]);
        let recovered = handle.take_work().unwrap();
        assert!(handle.complete(recovered.key, GraphicsCompletion::ok()));
        assert!(!handle.complete(present.key, GraphicsCompletion::ok()));
        assert_eq!(read(&mut bus, 0x20), GraphicsSlotState::Done as u32);
        assert_eq!(read(&mut bus, 0x24), 1);
        assert_eq!(read(&mut bus, 0x28), GraphicsStatus::Ok as u32);
        acknowledge_command(&mut bus, 2, 1);
        assert_eq!(read(&mut bus, 0x30), 1);
        assert_eq!(read(&mut bus, 0x20), GraphicsSlotState::Empty as u32);
    }

    #[test]
    fn timeout_of_unissued_work_does_not_make_it_available_after_deadline() {
        let (mut bus, handle) = bus();
        open(&mut bus, &handle);
        for (offset, value) in [(0x40, 1), (0x44, 1), (0x48, 1), (0x4c, 1), (0x50, 1)] {
            write(&mut bus, offset, value);
        }
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 2);
        handle.tick_to(5_000).unwrap();
        assert_eq!(read(&mut bus, 0x28), GraphicsStatus::Timeout as u32);
        assert!(handle.take_work().is_none());
    }

    #[test]
    fn reset_has_no_guest_slot_and_cannot_be_restarted_or_revived_after_timeout() {
        let (mut bus, handle) = bus();
        open(&mut bus, &handle);
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 4);
        let reset = handle.take_work().unwrap();
        assert_eq!(reset.operation, GraphicsOperation::Reset);
        assert_eq!(reset.key.fence, 0);
        assert_eq!(read(&mut bus, 0x08), GraphicsState::Resetting as u32);
        assert_eq!(read(&mut bus, 0x20), GraphicsSlotState::Empty as u32);
        assert_eq!(read(&mut bus, 0x24), 0);
        handle.external_reset();
        handle.tick_to(1_999).unwrap();
        assert_eq!(read(&mut bus, 0x08), GraphicsState::Resetting as u32);
        handle.tick_to(2_000).unwrap();
        assert_eq!(read(&mut bus, 0x08), GraphicsState::Disabled as u32);
        assert!(!handle.complete(reset.key, GraphicsCompletion::ok()));
        handle.external_reset();
        assert_eq!(read(&mut bus, 0x08), GraphicsState::Disabled as u32);
        write(&mut bus, 0x10, VERSION);
        write(&mut bus, 0x14, 2);
        write(&mut bus, 0x18, 1);
        assert_eq!(read(&mut bus, 0x1c), GraphicsStatus::DeviceLost as u32);
    }

    #[test]
    fn separate_instances_do_not_share_queue_or_epoch() {
        let (mut first_bus, first) = bus();
        let (mut second_bus, second) = bus();
        open(&mut first_bus, &first);
        open(&mut second_bus, &second);
        for (offset, value) in [(0x40, 1), (0x44, 1), (0x48, 1), (0x4c, 1), (0x50, 1)] {
            write(&mut first_bus, offset, value);
            write(&mut second_bus, offset, value);
        }
        write(&mut first_bus, 0x14, 1);
        write(&mut first_bus, 0x18, 2);
        write(&mut second_bus, 0x14, 1);
        write(&mut second_bus, 0x18, 2);
        let first_work = first.take_work().unwrap();
        let second_work = second.take_work().unwrap();
        assert_eq!(first_work.key.epoch, second_work.key.epoch);
        assert_eq!(first_work.key.fence, second_work.key.fence);
        assert_ne!(first_work.key.instance_id, second_work.key.instance_id);
        assert!(!second.complete(first_work.key, GraphicsCompletion::ok()));
        assert!(second.complete(second_work.key, GraphicsCompletion::ok()));
        assert!(first.complete(first_work.key, GraphicsCompletion::ok()));
        assert_eq!(read(&mut second_bus, 0x20), GraphicsSlotState::Done as u32);
        assert_eq!(read(&mut first_bus, 0x30), 1);
        assert_eq!(read(&mut second_bus, 0x0c), 1);
    }

    #[test]
    fn isolated_window_collision_is_rejected_by_memory_map() {
        let result = MachineMemoryMap::new(
            36,
            vec![
                MemoryRegionSpec::new(
                    GuestPhysicalRange::new(GuestPhysicalAddress::new(LAB_BASE), LAB_SIZE).unwrap(),
                    MemoryRegionKind::Mmio,
                ),
                MemoryRegionSpec::new(
                    GuestPhysicalRange::new(GuestPhysicalAddress::new(LAB_BASE + 0x1000), 0x1000)
                        .unwrap(),
                    MemoryRegionKind::Mmio,
                ),
            ],
        );
        assert!(result.is_err());
    }

    #[test]
    fn snapshot_input_copies_op2_op3_op4_and_survives_guest_rewrite() {
        let (mut bus, _) = bus();
        let vertices: Vec<u8> = (0..36).collect();
        write_ram(&mut bus, 0x2000, &vertices);
        let copy = snapshot_input(&mut bus, 2, 0x2000, 36).unwrap();
        write_ram(&mut bus, 0x2000, &[0xee; 36]);
        assert_eq!(copy, vertices);

        for opcode in [3, 4] {
            let shader: Vec<u8> = (0..16).collect();
            write_ram(&mut bus, 0x3000, &shader);
            assert_eq!(
                snapshot_input(&mut bus, opcode, 0x3000, 16).unwrap(),
                shader
            );
        }
    }

    #[test]
    fn snapshot_input_checks_size_precedence_alignment_overflow_and_width() {
        let (mut bus, _) = bus();
        assert_eq!(
            snapshot_input(&mut bus, 3, u64::MAX, 4097),
            Err(GraphicsStatus::Limit)
        );
        assert_eq!(
            snapshot_input(&mut bus, 3, 0, 8),
            Err(GraphicsStatus::BadArgument)
        );
        assert_eq!(
            snapshot_input(&mut bus, 2, 0, 35),
            Err(GraphicsStatus::BadArgument)
        );
        assert_eq!(
            snapshot_input(&mut bus, 3, 3, 12),
            Err(GraphicsStatus::BadAddress)
        );
        assert_eq!(
            snapshot_input(&mut bus, 3, u64::MAX - 3, 12),
            Err(GraphicsStatus::BadAddress)
        );
        assert_eq!(
            snapshot_input(&mut bus, 3, 1u64 << 36, 12),
            Err(GraphicsStatus::BadAddress)
        );
        assert_eq!(
            snapshot_input(&mut bus, 9, 0, 12),
            Err(GraphicsStatus::Unsupported)
        );
    }

    #[test]
    fn snapshot_input_rejects_non_ram_and_cross_region_inputs() {
        let cases = [
            (0x2000, 0x1000, MemoryRegionKind::Rom),
            (0x2000, 0x1000, MemoryRegionKind::Reserved),
            (0x2000, 0x1000, MemoryRegionKind::Mmio),
        ];
        for (base, len, kind) in cases {
            let mut regions = vec![MemoryRegionSpec::new(
                GuestPhysicalRange::new(GuestPhysicalAddress::new(0x1000), 0x1000).unwrap(),
                MemoryRegionKind::Ram,
            )];
            regions.push(MemoryRegionSpec::new(
                GuestPhysicalRange::new(GuestPhysicalAddress::new(base), len).unwrap(),
                kind,
            ));
            let mut bus = bus_with_regions(regions);
            assert_eq!(
                snapshot_input(&mut bus, 3, base, 12),
                Err(GraphicsStatus::BadAddress)
            );
        }

        let mut adjacent = bus_with_regions(vec![
            MemoryRegionSpec::new(
                GuestPhysicalRange::new(GuestPhysicalAddress::new(0x3000), 8).unwrap(),
                MemoryRegionKind::Ram,
            ),
            MemoryRegionSpec::new(
                GuestPhysicalRange::new(GuestPhysicalAddress::new(0x3008), 8).unwrap(),
                MemoryRegionKind::Ram,
            ),
        ]);
        assert_eq!(
            snapshot_input(&mut adjacent, 3, 0x3000, 12),
            Err(GraphicsStatus::BadAddress)
        );

        let (display, _) = crate::DisplayDevice::new_with_handle();
        let (graphics, _) = GraphicsDevice::new();
        let map = MachineMemoryMap::new(
            36,
            vec![
                MemoryRegionSpec::new(
                    GuestPhysicalRange::new(GuestPhysicalAddress::new(0x1000), 0x1000).unwrap(),
                    MemoryRegionKind::Ram,
                ),
                MemoryRegionSpec::new(
                    GuestPhysicalRange::new(
                        GuestPhysicalAddress::new(crate::DISPLAY_FRAMEBUFFER_BASE),
                        crate::DISPLAY_FRAMEBUFFER_BYTES,
                    )
                    .unwrap(),
                    MemoryRegionKind::Framebuffer,
                ),
                MemoryRegionSpec::new(
                    GuestPhysicalRange::new(
                        GuestPhysicalAddress::new(crate::DISPLAY_REGISTERS_BASE),
                        0x1000,
                    )
                    .unwrap(),
                    MemoryRegionKind::Mmio,
                ),
                MemoryRegionSpec::new(
                    GuestPhysicalRange::new(GuestPhysicalAddress::new(LAB_BASE), LAB_SIZE).unwrap(),
                    MemoryRegionKind::Mmio,
                ),
            ],
        )
        .unwrap();
        let mut display_bus = MachineBus::new(
            map,
            RamLimits::new(0x10000),
            vec![Box::new(display), Box::new(graphics)],
            vec![
                MmioBinding {
                    region_start: GuestPhysicalAddress::new(crate::DISPLAY_REGISTERS_BASE),
                    device_index: 0,
                },
                MmioBinding {
                    region_start: GuestPhysicalAddress::new(LAB_BASE),
                    device_index: 1,
                },
            ],
            vec![],
        )
        .unwrap();
        assert_eq!(
            snapshot_input(&mut display_bus, 3, crate::DISPLAY_FRAMEBUFFER_BASE, 12),
            Err(GraphicsStatus::BadAddress)
        );
    }

    #[test]
    fn programmable_bus_accepts_immutable_inputs_draw_and_typed_destroy() {
        let (mut bus, handle) = programmable_bus();
        open(&mut bus, &handle);
        for (offset, value) in [(0x40, 1), (0x44, 1), (0x48, 1), (0x4c, 2), (0x50, 1)] {
            write(&mut bus, offset, value);
        }
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 2);
        let target = handle.take_work().unwrap();
        assert!(handle.complete(target.key, GraphicsCompletion::ok()));
        write(&mut bus, 0x34, 1);
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 3);

        for (id, op, gpa, bytes, pattern) in [
            (2, 2, 0x2000, 36, vec![0x22; 36]),
            (3, 3, 0x3000, 12, vec![0x33; 12]),
            (4, 4, 0x4000, 16, vec![0x44; 16]),
        ] {
            write_ram(&mut bus, gpa, &pattern);
            for (offset, value) in [
                (0x40, id),
                (0x44, op),
                (0x48, id),
                (0x4c, 0),
                (0x50, 0),
                (0x54, 0),
                (0x58, gpa as u32),
                (0x5c, 0),
                (0x60, bytes),
            ] {
                write(&mut bus, offset, value);
            }
            write(&mut bus, 0x14, 1);
            write(&mut bus, 0x18, 2);
            write_ram(&mut bus, gpa, &[0xee; 36][..bytes as usize]);
            let work = handle.take_work().unwrap();
            let input = match &work.operation {
                GraphicsOperation::Vertices { input, .. }
                | GraphicsOperation::VertexShader { input, .. }
                | GraphicsOperation::PixelShader { input, .. } => input.as_bytes(),
                _ => panic!("programmable create operation expected"),
            };
            assert_eq!(input, pattern);
            assert!(handle.complete(work.key, GraphicsCompletion::ok()));
            write(&mut bus, 0x34, id);
            write(&mut bus, 0x14, 1);
            write(&mut bus, 0x18, 3);
        }

        for (offset, value) in [
            (0x40, 5),
            (0x44, 6),
            (0x48, 1),
            (0x4c, 2),
            (0x50, 3),
            (0x54, 4),
            (0x58, 0),
            (0x5c, 0),
            (0x60, 0),
        ] {
            write(&mut bus, offset, value);
        }
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 2);
        let draw = handle.take_work().unwrap();
        assert_eq!(
            draw.operation,
            GraphicsOperation::Draw {
                object: 1,
                vertices: 2,
                vertex_shader: 3,
                pixel_shader: 4
            }
        );
        assert!(handle.complete(draw.key, GraphicsCompletion::ok()));
        write(&mut bus, 0x34, 5);
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 3);

        for (offset, value) in [
            (0x40, 6),
            (0x44, 8),
            (0x48, 2),
            (0x4c, 0),
            (0x50, 0),
            (0x54, 0),
            (0x58, 0),
            (0x5c, 0),
            (0x60, 0),
        ] {
            write(&mut bus, offset, value);
        }
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 2);
        let destroy = handle.take_work().unwrap();
        assert_eq!(
            destroy.operation,
            GraphicsOperation::DestroyInput {
                object: 2,
                kind: GraphicsInputKind::Vertices
            }
        );
        assert!(handle.complete(destroy.key, GraphicsCompletion::ok()));
    }

    #[test]
    fn programmable_snapshot_preflight_and_type_capacity_precede_acceptance() {
        let (mut bus, handle) = programmable_bus();
        open(&mut bus, &handle);
        for (offset, value) in [
            (0x40, 1),
            (0x44, 2),
            (0x48, 1),
            (0x4c, 0),
            (0x50, 0),
            (0x54, 0),
            (0x58, 0xffff_ffff),
            (0x5c, 0),
            (0x60, 35),
        ] {
            write(&mut bus, offset, value);
        }
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 2);
        assert_eq!(read(&mut bus, 0x1c), GraphicsStatus::BadArgument as u32);
        assert_eq!(read(&mut bus, 0x30), 0);
        write_ram(&mut bus, 0x2000, &[1; 36]);
        for (offset, value) in [(0x40, 1), (0x44, 2), (0x48, 1), (0x58, 0x2000), (0x60, 36)] {
            write(&mut bus, offset, value);
        }
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 2);
        let first = handle.take_work().unwrap();
        assert!(handle.complete(first.key, GraphicsCompletion::ok()));
        write(&mut bus, 0x34, 1);
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 3);
        for (offset, value) in [(0x40, 2), (0x44, 2), (0x48, 2), (0x58, u32::MAX), (0x60, 8)] {
            write(&mut bus, offset, value);
        }
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 2);
        assert_eq!(read(&mut bus, 0x1c), GraphicsStatus::BadArgument as u32);
        assert_eq!(read(&mut bus, 0x30), 1);
        for (offset, value) in [
            (0x40, 2),
            (0x44, 2),
            (0x48, 2),
            (0x58, u32::MAX),
            (0x60, 36),
        ] {
            write(&mut bus, offset, value);
        }
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 2);
        assert_eq!(read(&mut bus, 0x1c), GraphicsStatus::Limit as u32);
        assert_eq!(read(&mut bus, 0x30), 1);
    }

    #[test]
    fn programmable_input_snapshot_no_memory_is_one_shot_after_preflight_per_instance() {
        for (op, kind, bytes) in [
            (2, GraphicsInputKind::Vertices, 36),
            (3, GraphicsInputKind::VertexShader, 12),
            (4, GraphicsInputKind::PixelShader, 16),
        ] {
            let (mut failed_bus, failed_handle) = programmable_bus();
            let (mut other_bus, other_handle) = programmable_bus();
            open(&mut failed_bus, &failed_handle);
            open(&mut other_bus, &other_handle);
            let pattern: Vec<u8> = (0..bytes)
                .map(|value| (value as u8).wrapping_add(op as u8).wrapping_mul(3))
                .collect();
            write_ram(&mut failed_bus, 0x2000, &pattern);
            write_ram(&mut other_bus, 0x2000, &pattern);

            failed_handle
                .inner
                .lock()
                .unwrap()
                .fail_next_input_allocation = true;

            let configure = |bus: &mut MachineBus, length: u32, gpa: u32| {
                for (offset, value) in [
                    (0x40, 1),
                    (0x44, op),
                    (0x48, 1),
                    (0x4c, 0),
                    (0x50, 0),
                    (0x54, 0),
                    (0x58, gpa),
                    (0x5c, 0),
                    (0x60, length),
                ] {
                    write(bus, offset, value);
                }
                write(bus, 0x14, 1);
            };
            let assert_empty_ready = |bus: &mut MachineBus| {
                assert_eq!(read(bus, 0x08), GraphicsState::Ready as u32);
                assert_eq!(read(bus, 0x20), GraphicsSlotState::Empty as u32);
                assert_eq!(read(bus, 0x24), 0);
                assert_eq!(read(bus, 0x30), 0);
            };

            // A second device does not share or consume the armed failure.
            configure(&mut other_bus, bytes, 0x2000);
            write(&mut other_bus, 0x18, 2);
            assert_eq!(read(&mut other_bus, 0x1c), GraphicsStatus::Ok as u32);
            let other_work = other_handle.take_work().unwrap();
            let other_input = match &other_work.operation {
                GraphicsOperation::Vertices { input, .. }
                | GraphicsOperation::VertexShader { input, .. }
                | GraphicsOperation::PixelShader { input, .. } => input.as_bytes(),
                _ => panic!("input create work expected"),
            };
            assert_eq!(other_input, pattern);
            assert!(other_handle.complete(other_work.key, GraphicsCompletion::ok()));
            write(&mut other_bus, 0x34, 1);
            write(&mut other_bus, 0x18, 3);

            let invalid_size = if op == 2 { 35 } else { 8 };
            configure(&mut failed_bus, invalid_size, 0x2000);
            write(&mut failed_bus, 0x18, 2);
            assert_eq!(
                read(&mut failed_bus, 0x1c),
                GraphicsStatus::BadArgument as u32
            );
            assert_empty_ready(&mut failed_bus);
            assert!(
                failed_handle
                    .inner
                    .lock()
                    .unwrap()
                    .fail_next_input_allocation
            );

            configure(&mut failed_bus, bytes, u32::MAX - 3);
            write(&mut failed_bus, 0x18, 2);
            assert_eq!(
                read(&mut failed_bus, 0x1c),
                GraphicsStatus::BadAddress as u32
            );
            assert_empty_ready(&mut failed_bus);
            assert!(
                failed_handle
                    .inner
                    .lock()
                    .unwrap()
                    .fail_next_input_allocation
            );

            configure(&mut failed_bus, bytes, 0x2000);
            write(&mut failed_bus, 0x18, 2);
            assert_eq!(read(&mut failed_bus, 0x1c), GraphicsStatus::NoMemory as u32);
            assert_empty_ready(&mut failed_bus);
            assert!(
                !failed_handle
                    .inner
                    .lock()
                    .unwrap()
                    .fail_next_input_allocation
            );
            assert!(failed_handle.take_work().is_none());

            // The same ID is accepted after the one-shot allocation refusal.
            configure(&mut failed_bus, bytes, 0x2000);
            write(&mut failed_bus, 0x18, 2);
            assert_eq!(read(&mut failed_bus, 0x1c), GraphicsStatus::Ok as u32);
            assert_eq!(read(&mut failed_bus, 0x30), 1);
            assert_eq!(
                read(&mut failed_bus, 0x20),
                GraphicsSlotState::Pending as u32
            );
            let work = failed_handle.take_work().unwrap();
            assert!(matches!(
                &work.operation,
                GraphicsOperation::Vertices { input, .. }
                    | GraphicsOperation::VertexShader { input, .. }
                    | GraphicsOperation::PixelShader { input, .. } if input.as_bytes() == pattern
            ));
            assert!(failed_handle.complete(work.key, GraphicsCompletion::ok()));
            write(&mut failed_bus, 0x34, 1);
            write(&mut failed_bus, 0x18, 3);
            assert_eq!(read(&mut failed_bus, 0x20), GraphicsSlotState::Empty as u32);

            for (offset, value) in [
                (0x40, 2),
                (0x44, 8),
                (0x48, 1),
                (0x4c, 0),
                (0x50, 0),
                (0x54, 0),
                (0x58, 0),
                (0x5c, 0),
                (0x60, 0),
            ] {
                write(&mut failed_bus, offset, value);
            }
            write(&mut failed_bus, 0x14, 1);
            write(&mut failed_bus, 0x18, 2);
            assert_eq!(read(&mut failed_bus, 0x1c), GraphicsStatus::Ok as u32);
            let destroy = failed_handle.take_work().unwrap();
            assert_eq!(
                destroy.operation,
                GraphicsOperation::DestroyInput { object: 1, kind }
            );
            assert!(failed_handle.complete(destroy.key, GraphicsCompletion::ok()));
            write(&mut failed_bus, 0x34, 2);
            write(&mut failed_bus, 0x18, 3);
            write(&mut failed_bus, 0x40, 3);
            write(&mut failed_bus, 0x48, 1);
            write(&mut failed_bus, 0x14, 1);
            write(&mut failed_bus, 0x18, 2);
            assert_eq!(
                read(&mut failed_bus, 0x1c),
                GraphicsStatus::BadObject as u32
            );
            assert_eq!(read(&mut failed_bus, 0x30), 2);

            // Recreate the same resource kind with a fresh ID in the same epoch.
            configure(&mut failed_bus, bytes, 0x2000);
            write(&mut failed_bus, 0x40, 3);
            write(&mut failed_bus, 0x48, 3);
            write(&mut failed_bus, 0x18, 2);
            assert_eq!(read(&mut failed_bus, 0x1c), GraphicsStatus::Ok as u32);
            assert_eq!(read(&mut failed_bus, 0x30), 3);
            assert_eq!(read(&mut failed_bus, 0x24), 3);
            assert_eq!(
                read(&mut failed_bus, 0x20),
                GraphicsSlotState::Pending as u32
            );
            let recreated = failed_handle.take_work().unwrap();
            assert_eq!(recreated.key.epoch, 1);
            assert_eq!(recreated.key.fence, 3);
            match &recreated.operation {
                GraphicsOperation::Vertices { object: 3, input }
                    if kind == GraphicsInputKind::Vertices =>
                {
                    assert_eq!(input.as_bytes(), pattern);
                }
                GraphicsOperation::VertexShader { object: 3, input }
                    if kind == GraphicsInputKind::VertexShader =>
                {
                    assert_eq!(input.as_bytes(), pattern);
                }
                GraphicsOperation::PixelShader { object: 3, input }
                    if kind == GraphicsInputKind::PixelShader =>
                {
                    assert_eq!(input.as_bytes(), pattern);
                }
                _ => panic!("recreated input must retain its kind, object, and snapshot"),
            }
            assert!(failed_handle.complete(recreated.key, GraphicsCompletion::ok()));
            write(&mut failed_bus, 0x34, 3);
            write(&mut failed_bus, 0x18, 3);
            assert_eq!(read(&mut failed_bus, 0x1c), GraphicsStatus::Ok as u32);
            assert_eq!(read(&mut failed_bus, 0x20), GraphicsSlotState::Empty as u32);
        }
    }

    #[test]
    fn programmable_reset_clears_live_inputs_and_reuses_ids_only_in_new_epoch() {
        let (mut bus, handle) = programmable_bus();
        open(&mut bus, &handle);
        write_ram(&mut bus, 0x2000, &[0x5a; 36]);
        for (offset, value) in [
            (0x40, 1),
            (0x44, 2),
            (0x48, 1),
            (0x4c, 0),
            (0x50, 0),
            (0x54, 0),
            (0x58, 0x2000),
            (0x5c, 0),
            (0x60, 36),
        ] {
            write(&mut bus, offset, value);
        }
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 2);
        let old = handle.take_work().unwrap();
        assert!(handle.complete(old.key, GraphicsCompletion::ok()));
        write(&mut bus, 0x34, 1);
        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 3);

        write(&mut bus, 0x14, 1);
        write(&mut bus, 0x18, 4);
        let reset = handle.take_work().unwrap();
        assert!(handle.complete(reset.key, GraphicsCompletion::ok()));
        assert_eq!(read(&mut bus, 0x0c), 2);
        handle.set_backend_ready(true);
        write(&mut bus, 0x10, VERSION);
        write(&mut bus, 0x14, 2);
        write(&mut bus, 0x18, 1);
        assert_eq!(read(&mut bus, 0x1c), GraphicsStatus::Ok as u32);

        write_ram(&mut bus, 0x2000, &[0xa5; 36]);
        for (offset, value) in [
            (0x40, 1),
            (0x44, 2),
            (0x48, 1),
            (0x4c, 0),
            (0x50, 0),
            (0x54, 0),
            (0x58, 0x2000),
            (0x5c, 0),
            (0x60, 36),
        ] {
            write(&mut bus, offset, value);
        }
        write(&mut bus, 0x14, 2);
        write(&mut bus, 0x18, 2);
        assert_eq!(read(&mut bus, 0x1c), GraphicsStatus::Ok as u32);
        let new = handle.take_work().unwrap();
        match new.operation {
            GraphicsOperation::Vertices {
                object: 1,
                ref input,
            } => assert_eq!(input.as_bytes(), &[0xa5; 36]),
            _ => panic!("reset must allow a fresh object ID in the new epoch"),
        }
    }

    #[test]
    fn programmable_input_cannot_be_loaded_through_shared_mmio_path() {
        let (mut bus, handle) = programmable_bus();
        open(&mut bus, &handle);
        for (offset, value) in [
            (0x40, 1),
            (0x44, 2),
            (0x48, 1),
            (0x4c, 0),
            (0x50, 0),
            (0x54, 0),
            (0x58, u32::MAX),
            (0x5c, 0),
            (0x60, 36),
        ] {
            write(&mut bus, offset, value);
        }
        bus.write_mmio_shared(
            0,
            GuestPhysicalAddress::new(LAB_BASE + 0x18),
            AccessWidth::Dword,
            2,
        )
        .unwrap();
        assert_eq!(read(&mut bus, 0x1c), GraphicsStatus::Unsupported as u32);
        assert_eq!(read(&mut bus, 0x30), 0);
        assert!(handle.take_work().is_none());
    }
}
