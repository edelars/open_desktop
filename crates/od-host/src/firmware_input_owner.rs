//! Rust-only owner and input adapter for one firmware-backed board.
//!
//! This is not a C ABI or a VMHost socket adapter. The registry keeps one
//! `LoadedFirmwareBoard` per machine token; run, display and input all resolve
//! through that entry.

use od_machine::{
    DisplayMode, DisplayReadError, FirmwareBoardConfig, FirmwareBoardError, FirmwareRunReport,
    FrameInfo, InputEvent, InputQueueFull, LoadedFirmwareBoard, load_firmware_image,
};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::thread::ThreadId;

const INPUT_BATCH_CAPACITY: usize = 256;
const MAX_PRIMITIVE_EVENTS_PER_SAFE_POINT: usize = 64;

// Public input tokens live in a numeric domain that cannot be confused with
// the low-valued opaque IDs used by the display ABI or canonical user pointers
// used by the session ABI.
pub(crate) const INPUT_TOKEN_DOMAIN: u64 = 1 << 63;
const INPUT_TOKEN_COUNTER_MASK: u64 = !INPUT_TOKEN_DOMAIN;

static NEXT_OWNER_TOKEN: AtomicU64 = AtomicU64::new(1);

/// Opaque Rust machine-owner token. It is process-local and never reused.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct FirmwareMachineToken(u64);

impl FirmwareMachineToken {
    pub fn value(self) -> u64 {
        self.0
    }

    pub(crate) fn from_abi_value(value: u64) -> Self {
        Self(value)
    }
}

/// Opaque Rust input endpoint token subordinate to one firmware machine.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct FirmwareInputToken(u64);

impl FirmwareInputToken {
    pub fn value(self) -> u64 {
        self.0
    }

    pub(crate) fn from_abi_value(value: u64) -> Self {
        Self(value)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AbsolutePointerV1 {
    pub mode_epoch: u64,
    pub x: u16,
    pub y: u16,
}

/// A logical host record. Combined absolute motion and wheel is admitted and
/// serviced as one FIFO record, even though xHCI accepts primitive events.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FirmwareInputRecord {
    Key {
        usage: u8,
        pressed: bool,
    },
    PointerMotion {
        absolute: Option<AbsolutePointerV1>,
        wheel: i32,
        pan: i32,
    },
    Button {
        button: u8,
        pressed: bool,
        mode_epoch: Option<u64>,
    },
    FocusLost,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FirmwareInputError {
    InvalidArgument,
    InvalidHandle,
    Busy,
    DeviceAbsent,
    QueueFull,
    UnsupportedEvent,
    StaleEvent,
}

#[derive(Debug)]
pub enum FirmwareOwnerCreateError {
    Firmware(FirmwareBoardError),
    TokenExhausted,
}

#[derive(Debug)]
pub enum FirmwareOwnerError {
    Input(FirmwareInputError),
    Firmware(FirmwareBoardError),
    Display(DisplayReadError),
    TokenExhausted,
}

impl From<FirmwareInputError> for FirmwareOwnerError {
    fn from(value: FirmwareInputError) -> Self {
        Self::Input(value)
    }
}

impl From<FirmwareBoardError> for FirmwareOwnerError {
    fn from(value: FirmwareBoardError) -> Self {
        Self::Firmware(value)
    }
}

impl From<DisplayReadError> for FirmwareOwnerError {
    fn from(value: DisplayReadError) -> Self {
        Self::Display(value)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FirmwareDisplaySnapshot {
    pub mode: DisplayMode,
    pub mode_epoch: u64,
    pub generation: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FirmwareInputEndpointInfo {
    pub device_present: bool,
    pub display_mode_active: bool,
    pub mode_epoch: u64,
}

/// Owns firmware boards and their subordinate input endpoints.
#[derive(Default)]
pub struct FirmwareMachineRegistry {
    registry: Mutex<RegistryState>,
}

#[derive(Default)]
struct RegistryState {
    owners: HashMap<FirmwareMachineToken, Arc<Mutex<FirmwareMachineEntry>>>,
    endpoints: HashMap<FirmwareInputToken, FirmwareMachineToken>,
}

struct FirmwareMachineEntry {
    board: LoadedFirmwareBoard,
    input: LogicalInputQueue,
    endpoint: Option<FirmwareInputToken>,
    owner_thread: ThreadId,
    destroyed: bool,
}

impl FirmwareMachineRegistry {
    /// Loads exactly one board from the supplied firmware image/config and
    /// registers that object as the machine owner.
    pub fn create_firmware_machine(
        &self,
        image: &[u8],
        config: &FirmwareBoardConfig,
    ) -> Result<FirmwareMachineToken, FirmwareOwnerCreateError> {
        let board =
            load_firmware_image(image, config).map_err(FirmwareOwnerCreateError::Firmware)?;
        let token =
            FirmwareMachineToken(next_token().ok_or(FirmwareOwnerCreateError::TokenExhausted)?);
        let entry = Arc::new(Mutex::new(FirmwareMachineEntry {
            board,
            input: LogicalInputQueue::default(),
            endpoint: None,
            owner_thread: std::thread::current().id(),
            destroyed: false,
        }));
        lock(&self.registry).owners.insert(token, entry);
        Ok(token)
    }

    /// Runs a bounded firmware invocation and services pending host input only
    /// at the board's initial, inter-quantum and final safe points.
    pub fn run_boot(
        &self,
        token: FirmwareMachineToken,
        instruction_budget: u64,
    ) -> Result<FirmwareRunReport, FirmwareOwnerError> {
        let owner = self.owner(token)?;
        let mut owner = try_lock(&owner)?;
        ensure_live(&owner)?;
        let FirmwareMachineEntry { board, input, .. } = &mut *owner;
        input.service(board);
        let report = board.run_boot_with_quantum_hook(instruction_budget, |board, _| {
            input.service(board);
        })?;
        input.service(board);
        Ok(report)
    }

    pub fn display_snapshot(
        &self,
        token: FirmwareMachineToken,
    ) -> Result<FirmwareDisplaySnapshot, FirmwareOwnerError> {
        let owner = self.owner(token)?;
        let owner = try_lock(&owner)?;
        ensure_live(&owner)?;
        let display = owner.board.display();
        Ok(FirmwareDisplaySnapshot {
            mode: display.current_mode(),
            mode_epoch: display.mode_change_count(),
            generation: display.frame_generation(),
        })
    }

    pub fn read_display_frame_into(
        &self,
        token: FirmwareMachineToken,
        output: &mut [u8],
    ) -> Result<FrameInfo, FirmwareOwnerError> {
        let owner = self.owner(token)?;
        let owner = try_lock(&owner)?;
        ensure_live(&owner)?;
        Ok(owner.board.read_display_frame_into(output)?)
    }

    /// Binds the single ordered input producer to this exact board. Binding is
    /// allowed without xHCI; query/submit then report `DeviceAbsent`.
    pub fn bind_input(
        &self,
        machine: FirmwareMachineToken,
    ) -> Result<FirmwareInputToken, FirmwareOwnerError> {
        let owner = self.owner(machine)?;
        let endpoint = FirmwareInputToken(next_token().ok_or(FirmwareOwnerError::TokenExhausted)?);
        {
            let mut entry = try_lock(&owner)?;
            ensure_live(&entry)?;
            if entry.endpoint.is_some() {
                return Err(FirmwareInputError::Busy.into());
            }
            entry.endpoint = Some(endpoint);
        }
        let mut registry = lock(&self.registry);
        if !registry
            .owners
            .get(&machine)
            .is_some_and(|registered| Arc::ptr_eq(registered, &owner))
        {
            return Err(FirmwareInputError::InvalidHandle.into());
        }
        registry.endpoints.insert(endpoint, machine);
        Ok(endpoint)
    }

    pub fn input_endpoint_info(
        &self,
        endpoint: FirmwareInputToken,
    ) -> Result<FirmwareInputEndpointInfo, FirmwareInputError> {
        let owner = self.endpoint_owner(endpoint)?;
        let entry = try_lock(&owner)?;
        ensure_endpoint_live(&entry, endpoint)?;
        let display = entry.board.display();
        let mode = display.current_mode();
        Ok(FirmwareInputEndpointInfo {
            device_present: entry.board.xhci().is_some() && entry.board.hid_devices().is_some(),
            display_mode_active: mode != DisplayMode::NONE,
            mode_epoch: if mode != DisplayMode::NONE {
                display.mode_change_count()
            } else {
                0
            },
        })
    }

    /// Enqueues one complete logical input record. This does not execute any
    /// guest instructions; the board run path services it at a safe point.
    pub fn submit_input(
        &self,
        endpoint: FirmwareInputToken,
        record: FirmwareInputRecord,
    ) -> Result<(), FirmwareInputError> {
        let owner = self.endpoint_owner(endpoint)?;
        let mut entry = try_lock(&owner)?;
        ensure_endpoint_live(&entry, endpoint)?;
        if entry.board.xhci().is_none() || entry.board.hid_devices().is_none() {
            return Err(FirmwareInputError::DeviceAbsent);
        }
        let display = entry.board.display();
        let mode = display.current_mode();
        let epoch = display.mode_change_count();
        entry
            .input
            .enqueue(record, mode != DisplayMode::NONE, epoch)
    }

    /// Gracefully releases accepted usages. A full logical queue leaves the
    /// endpoint live so its owner can retry.
    pub fn unbind_input(&self, endpoint: FirmwareInputToken) -> Result<(), FirmwareInputError> {
        let owner = self.endpoint_owner(endpoint)?;
        {
            let mut entry = try_lock(&owner)?;
            ensure_endpoint_live(&entry, endpoint)?;
            if entry.board.xhci().is_some() && entry.board.hid_devices().is_some() {
                entry.input.enqueue_focus_lost()?;
            } else {
                entry.input.clear();
            }
            entry.endpoint = None;
        }
        let mut registry = lock(&self.registry);
        if registry.endpoints.get(&endpoint).is_some() {
            registry.endpoints.remove(&endpoint);
        }
        Ok(())
    }

    /// Invalidates the owner and all endpoint tokens, dropping queued input
    /// with the board. No guest release is promised during machine teardown.
    pub fn destroy_firmware_machine(
        &self,
        machine: FirmwareMachineToken,
    ) -> Result<(), FirmwareInputError> {
        let owner = self.owner(machine)?;
        let endpoint = {
            let mut entry = try_lock(&owner)?;
            ensure_live(&entry)?;
            entry.destroyed = true;
            entry.input.clear();
            entry.endpoint.take()
        };
        let mut registry = lock(&self.registry);
        registry.owners.remove(&machine);
        if let Some(endpoint) = endpoint {
            registry.endpoints.remove(&endpoint);
        }
        Ok(())
    }

    fn owner(
        &self,
        token: FirmwareMachineToken,
    ) -> Result<Arc<Mutex<FirmwareMachineEntry>>, FirmwareInputError> {
        lock(&self.registry)
            .owners
            .get(&token)
            .cloned()
            .ok_or(FirmwareInputError::InvalidHandle)
    }

    fn endpoint_owner(
        &self,
        endpoint: FirmwareInputToken,
    ) -> Result<Arc<Mutex<FirmwareMachineEntry>>, FirmwareInputError> {
        let registry = lock(&self.registry);
        let machine = registry
            .endpoints
            .get(&endpoint)
            .ok_or(FirmwareInputError::InvalidHandle)?;
        registry
            .owners
            .get(machine)
            .cloned()
            .ok_or(FirmwareInputError::InvalidHandle)
    }
}

fn next_token() -> Option<u64> {
    NEXT_OWNER_TOKEN
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |token| {
            token
                .checked_add(1)
                .filter(|next| *next <= INPUT_TOKEN_COUNTER_MASK)
        })
        .ok()
        .map(|counter| INPUT_TOKEN_DOMAIN | counter)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn try_lock<T>(mutex: &Mutex<T>) -> Result<MutexGuard<'_, T>, FirmwareInputError> {
    match mutex.try_lock() {
        Ok(guard) => Ok(guard),
        Err(TryLockError::WouldBlock) => Err(FirmwareInputError::Busy),
        Err(TryLockError::Poisoned(poisoned)) => Ok(poisoned.into_inner()),
    }
}

fn ensure_live(entry: &FirmwareMachineEntry) -> Result<(), FirmwareInputError> {
    if std::thread::current().id() != entry.owner_thread {
        Err(FirmwareInputError::Busy)
    } else if entry.destroyed {
        Err(FirmwareInputError::InvalidHandle)
    } else {
        Ok(())
    }
}

fn ensure_endpoint_live(
    entry: &FirmwareMachineEntry,
    endpoint: FirmwareInputToken,
) -> Result<(), FirmwareInputError> {
    ensure_live(entry)?;
    if entry.endpoint == Some(endpoint) {
        Ok(())
    } else {
        Err(FirmwareInputError::InvalidHandle)
    }
}

#[derive(Default)]
struct LogicalInputQueue {
    batches: VecDeque<InputBatch>,
    accepted_keys: [u64; 4],
    accepted_buttons: u8,
    accepted_pointer_epoch: Option<u64>,
    materialized_keys: [u64; 4],
    materialized_buttons: u8,
    materialized_pointer_epoch: Option<u64>,
}

#[derive(Clone, Copy, Debug)]
enum InputBatch {
    Key {
        usage: u8,
        pressed: bool,
    },
    Motion {
        absolute: Option<AbsolutePointerV1>,
        wheel_residual: i64,
    },
    Button {
        button: u8,
        pressed: bool,
        mode_epoch: Option<u64>,
    },
    FocusLost {
        accepted_keys: [u64; 4],
        accepted_buttons: u8,
        remaining_keys: [u64; 4],
        buttons_pending: bool,
    },
}

impl LogicalInputQueue {
    fn enqueue(
        &mut self,
        record: FirmwareInputRecord,
        display_active: bool,
        current_epoch: u64,
    ) -> Result<(), FirmwareInputError> {
        let batch = match record {
            FirmwareInputRecord::Key { usage, pressed } => {
                if !valid_keyboard_usage(usage) {
                    return Err(FirmwareInputError::UnsupportedEvent);
                }
                InputBatch::Key { usage, pressed }
            }
            FirmwareInputRecord::PointerMotion {
                absolute,
                wheel,
                pan,
            } => {
                if pan != 0 {
                    return Err(FirmwareInputError::UnsupportedEvent);
                }
                if absolute.is_none() && wheel == 0 {
                    return Err(FirmwareInputError::InvalidArgument);
                }
                if let Some(position) = absolute {
                    if position.x > 32767 || position.y > 32767 {
                        return Err(FirmwareInputError::InvalidArgument);
                    }
                    if !display_active || position.mode_epoch != current_epoch {
                        return Err(FirmwareInputError::StaleEvent);
                    }
                }
                InputBatch::Motion {
                    absolute,
                    wheel_residual: i64::from(wheel),
                }
            }
            FirmwareInputRecord::Button {
                button,
                pressed,
                mode_epoch,
            } => {
                if !(1..=3).contains(&button) {
                    return Err(FirmwareInputError::UnsupportedEvent);
                }
                if pressed {
                    if !display_active
                        || mode_epoch != Some(current_epoch)
                        || self.accepted_pointer_epoch != Some(current_epoch)
                    {
                        return Err(FirmwareInputError::StaleEvent);
                    }
                } else if mode_epoch.is_some() {
                    return Err(FirmwareInputError::InvalidArgument);
                }
                InputBatch::Button {
                    button,
                    pressed,
                    mode_epoch,
                }
            }
            FirmwareInputRecord::FocusLost => InputBatch::FocusLost {
                accepted_keys: self.accepted_keys,
                accepted_buttons: self.accepted_buttons,
                remaining_keys: self.accepted_keys,
                buttons_pending: self.accepted_buttons != 0,
            },
        };

        if self.batches.len() >= INPUT_BATCH_CAPACITY {
            return Err(FirmwareInputError::QueueFull);
        }

        self.batches.push_back(batch);
        match batch {
            InputBatch::Key { usage, pressed } => set_bit(&mut self.accepted_keys, usage, pressed),
            InputBatch::Motion {
                absolute: Some(position),
                ..
            } => self.accepted_pointer_epoch = Some(position.mode_epoch),
            InputBatch::Button {
                button, pressed, ..
            } => set_button(&mut self.accepted_buttons, button, pressed),
            InputBatch::FocusLost { .. } => {
                self.accepted_keys = [0; 4];
                self.accepted_buttons = 0;
                self.accepted_pointer_epoch = None;
            }
            InputBatch::Motion { absolute: None, .. } => {}
        }
        Ok(())
    }

    fn enqueue_focus_lost(&mut self) -> Result<(), FirmwareInputError> {
        let accepted_held =
            self.accepted_keys.iter().any(|word| *word != 0) || self.accepted_buttons != 0;
        let materialized_held =
            self.materialized_keys.iter().any(|word| *word != 0) || self.materialized_buttons != 0;
        if !accepted_held && !materialized_held {
            self.accepted_pointer_epoch = None;
            return Ok(());
        }
        if self.batches.len() >= INPUT_BATCH_CAPACITY {
            return Err(FirmwareInputError::QueueFull);
        }
        let batch = InputBatch::FocusLost {
            accepted_keys: self.accepted_keys,
            accepted_buttons: self.accepted_buttons,
            remaining_keys: self.accepted_keys,
            buttons_pending: self.accepted_buttons != 0,
        };
        self.batches.push_back(batch);
        self.accepted_keys = [0; 4];
        self.accepted_buttons = 0;
        self.accepted_pointer_epoch = None;
        Ok(())
    }

    fn clear(&mut self) {
        self.batches.clear();
        self.accepted_keys = [0; 4];
        self.accepted_buttons = 0;
        self.accepted_pointer_epoch = None;
        self.materialized_keys = [0; 4];
        self.materialized_buttons = 0;
        self.materialized_pointer_epoch = None;
    }

    fn service(&mut self, board: &LoadedFirmwareBoard) {
        let Some(xhci) = board.xhci() else {
            return;
        };
        if board.hid_devices().is_none() {
            return;
        }
        let display = board.display();
        let current_mode = display.current_mode();
        let current_epoch = display.mode_change_count();
        self.service_at(current_mode != DisplayMode::NONE, current_epoch, |events| {
            xhci.push_input_batch(events)
        });
    }

    fn service_at(
        &mut self,
        display_active: bool,
        current_epoch: u64,
        mut push_batch: impl FnMut(&[InputEvent]) -> Result<(), InputQueueFull>,
    ) {
        let mut primitive_budget = MAX_PRIMITIVE_EVENTS_PER_SAFE_POINT;

        while primitive_budget > 0 {
            let Some(batch) = self.batches.front_mut() else {
                break;
            };
            match batch {
                InputBatch::Key { usage, pressed } => {
                    let event = [InputEvent::Key {
                        usage: *usage,
                        pressed: *pressed,
                    }];
                    if push_batch(&event).is_err() {
                        break;
                    }
                    set_bit(&mut self.materialized_keys, *usage, *pressed);
                    self.batches.pop_front();
                    primitive_budget -= 1;
                }
                InputBatch::Motion {
                    absolute,
                    wheel_residual,
                } => {
                    if absolute.is_some_and(|position| {
                        !display_active || position.mode_epoch != current_epoch
                    }) {
                        *absolute = None;
                        self.materialized_pointer_epoch = None;
                    }
                    if absolute.is_none() && *wheel_residual == 0 {
                        self.batches.pop_front();
                        continue;
                    }
                    let mut events = Vec::with_capacity(primitive_budget);
                    if let Some(position) = *absolute {
                        events.push(InputEvent::PointerAbs {
                            x: position.x,
                            y: position.y,
                        });
                    }
                    let mut drained = 0i64;
                    if primitive_budget > events.len() && *wheel_residual != 0 {
                        let delta = wheel_chunk(*wheel_residual - drained);
                        drained += i64::from(delta);
                        events.push(InputEvent::Wheel { delta });
                    }
                    if events.is_empty() {
                        self.batches.pop_front();
                        continue;
                    }
                    if push_batch(&events).is_err() {
                        break;
                    }
                    if absolute.is_some() {
                        self.materialized_pointer_epoch =
                            absolute.map(|position| position.mode_epoch);
                        *absolute = None;
                    }
                    *wheel_residual -= drained;
                    primitive_budget -= events.len();
                    if absolute.is_none() && *wheel_residual == 0 {
                        self.batches.pop_front();
                    } else {
                        // A residual is serviced at most once for this logical
                        // record at this safe point and remains FIFO head.
                        break;
                    }
                }
                InputBatch::Button {
                    button,
                    pressed,
                    mode_epoch,
                } => {
                    if *pressed
                        && (!display_active
                            || *mode_epoch != Some(current_epoch)
                            || self.materialized_pointer_epoch != Some(current_epoch))
                    {
                        self.batches.pop_front();
                        continue;
                    }
                    let bit = 1 << (*button - 1);
                    let next_mask = if *pressed {
                        self.materialized_buttons | bit
                    } else {
                        self.materialized_buttons & !bit
                    };
                    if next_mask != self.materialized_buttons {
                        let event = [InputEvent::Buttons { mask: next_mask }];
                        if push_batch(&event).is_err() {
                            break;
                        }
                        self.materialized_buttons = next_mask;
                    }
                    self.batches.pop_front();
                    primitive_budget -= 1;
                }
                InputBatch::FocusLost {
                    accepted_keys,
                    accepted_buttons,
                    remaining_keys,
                    buttons_pending,
                } => {
                    let mut events = Vec::with_capacity(256);
                    for usage in 0..=u8::MAX {
                        if events.len() == primitive_budget {
                            break;
                        }
                        if bit_is_set(&self.materialized_keys, usage)
                            && bit_is_set(accepted_keys, usage)
                            && bit_is_set(remaining_keys, usage)
                        {
                            events.push(InputEvent::Key {
                                usage,
                                pressed: false,
                            });
                        }
                    }
                    let buttons_to_release = self.materialized_buttons
                        & *accepted_buttons
                        & (u8::from(*buttons_pending) * 0x07);
                    if buttons_to_release != 0 && events.len() < primitive_budget {
                        events.push(InputEvent::Buttons { mask: 0 });
                    }
                    if !events.is_empty() && push_batch(&events).is_err() {
                        break;
                    }
                    for event in &events {
                        match *event {
                            InputEvent::Key {
                                usage,
                                pressed: false,
                            } => {
                                set_bit(&mut self.materialized_keys, usage, false);
                                set_bit(remaining_keys, usage, false);
                            }
                            InputEvent::Buttons { .. } => {
                                self.materialized_buttons = 0;
                                *buttons_pending = false;
                            }
                            _ => unreachable!("FOCUS_LOST only emits releases"),
                        }
                    }
                    primitive_budget = primitive_budget.saturating_sub(events.len());
                    if !remaining_keys.iter().any(|word| *word != 0) && !*buttons_pending {
                        self.materialized_pointer_epoch = None;
                        self.batches.pop_front();
                    } else if events.is_empty() {
                        // A held usage that was accepted but became stale before
                        // device admission is not materialized and needs no HID up.
                        *remaining_keys = [0; 4];
                        *buttons_pending = false;
                        self.materialized_pointer_epoch = None;
                        self.batches.pop_front();
                    }
                }
            }
        }
    }
}

fn valid_keyboard_usage(usage: u8) -> bool {
    (0x04..=0xA4).contains(&usage) || (0xE0..=0xE7).contains(&usage)
}

fn set_bit(bits: &mut [u64; 4], usage: u8, pressed: bool) {
    let word = usize::from(usage) / 64;
    let mask = 1u64 << (usage % 64);
    if pressed {
        bits[word] |= mask;
    } else {
        bits[word] &= !mask;
    }
}

fn bit_is_set(bits: &[u64; 4], usage: u8) -> bool {
    let word = usize::from(usage) / 64;
    let mask = 1u64 << (usage % 64);
    bits[word] & mask != 0
}

fn set_button(buttons: &mut u8, button: u8, pressed: bool) {
    let mask = 1 << (button - 1);
    if pressed {
        *buttons |= mask;
    } else {
        *buttons &= !mask;
    }
}

fn wheel_chunk(residual: i64) -> i8 {
    if residual > 127 {
        127
    } else if residual < -127 {
        -127
    } else {
        residual as i8
    }
}

#[cfg(test)]
#[path = "firmware_input_owner_tests.rs"]
mod tests;
