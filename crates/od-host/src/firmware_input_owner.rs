//! Rust-only owner and input adapter for one firmware-backed board.
//!
//! This is not a C ABI or a VMHost socket adapter. The registry keeps one
//! `LoadedFirmwareBoard` per machine token; run, display and input all resolve
//! through that entry.

use crate::input_adapter::InputAdapter;
pub use crate::input_adapter::{AbsolutePointerV1, FirmwareInputError, FirmwareInputRecord};
use od_machine::{
    DisplayMode, DisplayReadError, FirmwareBoardConfig, FirmwareBoardError, FirmwareRunReport,
    FrameInfo, LoadedFirmwareBoard, load_firmware_image,
};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::thread::ThreadId;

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
    input: InputAdapter,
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
            input: InputAdapter::default(),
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
        service_input(input, board);
        let report = board.run_boot_with_quantum_hook(instruction_budget, |board, _| {
            service_input(input, board);
        })?;
        service_input(input, board);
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

/// A safe point of the board run: the adapter feeds the board's controller with the display
/// state the board has now. Nothing happens without an xHCI and its HID devices.
fn service_input(input: &mut InputAdapter, board: &LoadedFirmwareBoard) {
    let Some(xhci) = board.xhci() else {
        return;
    };
    if board.hid_devices().is_none() {
        return;
    }
    let display = board.display();
    input.service(
        &xhci,
        display.current_mode() != DisplayMode::NONE,
        display.mode_change_count(),
    );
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

#[cfg(test)]
#[path = "firmware_input_owner_tests.rs"]
mod tests;
