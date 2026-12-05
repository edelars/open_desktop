//! The input adapter of one machine (plan I-2): logical host input records in, primitive xHCI
//! input events out, with the held-usage bookkeeping, the epoch rules and the counters, and the
//! decoder of the 64-byte `od_input_event_v1` record (`include/open_desktop/input_abi_v1.h`,
//! `docs/specs/INPUT_HOST_ABI_V1.md`).
//!
//! The adapter belongs to whoever owns the board: the in-process registry
//! ([`crate::firmware_input_owner`]) and the executor of a separate process hold one each and
//! call [`InputAdapter::service`] at their safe points. Neither the adapter nor the decoder
//! touches a board, a socket or a pipe.

use crate::input_abi_v1::{STATUS_UNSUPPORTED_EVENT, event_from_bytes, event_to_record};
use od_machine::{HidDevices, InputEvent, InputQueueFull, XhciHandle};
use std::collections::VecDeque;

pub(crate) const INPUT_BATCH_CAPACITY: usize = 256;
const MAX_PRIMITIVE_EVENTS_PER_SAFE_POINT: usize = 64;

/// The largest vertical wheel movement one record may carry, in wheel units (1/120 of a click on
/// the wire): a record beyond it is accepted with the movement saturated to the limit. At most 259
/// safe points of one `Wheel(i8)` chunk each (127 units) drain a record, so a record from an
/// untrusted producer can hold the head of the FIFO for a bounded time.
pub const WHEEL_LIMIT_PER_RECORD: i32 = 32_767;

/// Size of `od_input_event_v1` and the ABI version it carries.
pub const INPUT_EVENT_V1_SIZE: usize = 64;
pub const INPUT_ABI_V1_VERSION: u32 = 0x0001_0000;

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

/// The counters of an adapter, kept across [`InputAdapter::rebind`] (the device-side
/// numbers come from the board's HID devices, see [`InputAdapter::counters`]).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct InputCounters {
    /// Logical records admitted by [`InputAdapter::enqueue`].
    pub accepted: u64,
    /// Times a full queue sent the work back to be retried: a record refused because the logical
    /// queue holds 256 of them, and a push the xHCI input queue (256 events) refused at a safe
    /// point (the record stays at the head of the FIFO).
    pub queue_full_retries: u64,
    /// Records refused as stale at the door, and absolute motions and button presses discarded
    /// at a safe point because the display mode they were made for was gone.
    pub stale: u64,
    /// Reports the HID devices of the current board merged into one (queue full): `0` without
    /// the devices' handle.
    pub coalesced: u64,
    /// Records refused as unsupported or invalid, queued records discarded by [`InputAdapter::
    /// rebind`] and [`InputAdapter::clear`], and the events the HID devices of the current board
    /// dropped (out of range).
    pub dropped: u64,
}

/// The input adapter of one machine: logical host records in, primitive xHCI input events out.
/// It keeps the FIFO of records, the usages and buttons the guest has been told are down (to
/// release them on `FOCUS_LOST` or at an unbind), the wheel residual and the epoch rules, and
/// moves them into the controller at a safe point of the machine owner with
/// [`Self::service`]. It owns nothing of the board: the owner passes the controller's handle.
#[derive(Default)]
pub struct InputAdapter {
    pub(crate) batches: VecDeque<InputBatch>,
    pub(crate) accepted_keys: [u64; 4],
    pub(crate) accepted_buttons: u8,
    pub(crate) accepted_pointer_epoch: Option<u64>,
    pub(crate) materialized_keys: [u64; 4],
    pub(crate) materialized_buttons: u8,
    pub(crate) materialized_pointer_epoch: Option<u64>,
    counters: InputCounters,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum InputBatch {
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

impl InputAdapter {
    /// Admits one complete logical record against the display state the owner sees now
    /// (`display_active`, `current_epoch`). Nothing is sent to the controller until
    /// [`Self::service`].
    pub fn enqueue(
        &mut self,
        record: FirmwareInputRecord,
        display_active: bool,
        current_epoch: u64,
    ) -> Result<(), FirmwareInputError> {
        let result = self.admit(record, display_active, current_epoch);
        match result {
            Ok(()) => self.counters.accepted += 1,
            Err(FirmwareInputError::QueueFull) => self.counters.queue_full_retries += 1,
            Err(FirmwareInputError::StaleEvent) => self.counters.stale += 1,
            Err(_) => self.counters.dropped += 1,
        }
        result
    }

    fn admit(
        &mut self,
        record: FirmwareInputRecord,
        display_active: bool,
        current_epoch: u64,
    ) -> Result<(), FirmwareInputError> {
        let batch = match record {
            FirmwareInputRecord::Key { usage, pressed } => {
                if classify_keyboard_usage(u16::from(usage)) != KeyboardUsage::Modeled {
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
                    wheel_residual: i64::from(
                        wheel.clamp(-WHEEL_LIMIT_PER_RECORD, WHEEL_LIMIT_PER_RECORD),
                    ),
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

    /// Queues the release of everything the guest was told is down (the end of a producer or an
    /// unbind). Nothing is queued when nothing is held; a full queue refuses and may be retried.
    pub fn enqueue_focus_lost(&mut self) -> Result<(), FirmwareInputError> {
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

    /// Forgets the queue and the held state at once (a machine that goes away), counting the
    /// queued records as dropped.
    pub fn clear(&mut self) {
        self.counters.dropped += self.batches.len() as u64;
        self.batches.clear();
        self.accepted_keys = [0; 4];
        self.accepted_buttons = 0;
        self.accepted_pointer_epoch = None;
        self.materialized_keys = [0; 4];
        self.materialized_buttons = 0;
        self.materialized_pointer_epoch = None;
    }

    /// The board was reset (or replaced): its HID devices are in their power-on state, nothing
    /// is held and nothing queued before the reset may reach the new boot. The counters stay.
    pub fn rebind(&mut self) {
        self.clear();
    }

    /// Moves queued records into the controller at a safe point of the machine owner: at most 64
    /// primitive events per call, in order, each logical record atomically (a refused push keeps
    /// the record at the head and the next call retries). `display_active` and `epoch` are the
    /// display state of the board now; absolute motions and presses made for another epoch are
    /// discarded here.
    pub fn service(&mut self, xhci: &XhciHandle, display_active: bool, epoch: u64) {
        self.service_at(display_active, epoch, |events| {
            xhci.push_input_batch(events)
        });
    }

    /// The counters; `devices` (the HID handles of the current board) adds the device-side
    /// `coalesced` and `dropped` numbers, which restart with the board.
    pub fn counters(&self, devices: Option<&HidDevices>) -> InputCounters {
        let mut counters = self.counters;
        if let Some(devices) = devices {
            counters.coalesced +=
                devices.keyboard.reports_coalesced() + devices.pointer.reports_coalesced();
            counters.dropped +=
                devices.keyboard.dropped_events() + devices.pointer.dropped_events();
        }
        counters
    }

    /// Records waiting for a safe point.
    pub fn pending(&self) -> usize {
        self.batches.len()
    }

    pub(crate) fn service_at(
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
                        self.counters.queue_full_retries += 1;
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
                        self.counters.stale += 1;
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
                        self.counters.queue_full_retries += 1;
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
                        self.counters.stale += 1;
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
                            self.counters.queue_full_retries += 1;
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
                        self.counters.queue_full_retries += 1;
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

/// How this host sees a USB keyboard usage of the `KEY` record (the one rule of both the record
/// decoder and the adapter).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum KeyboardUsage {
    /// The modeled keyboard reports it (`0x04..=0xA4`, modifiers `0xE0..=0xE7`).
    Modeled,
    /// The ABI admits it (`0xB0..=0xDD`, the keypad extras of INPUT_TRANSPORT_V1 section 6.1) but the
    /// modeled keyboard has no such key: `UnsupportedEvent`.
    NotModeled,
    /// Not a keyboard usage of the ABI.
    Invalid,
}

pub(crate) fn classify_keyboard_usage(usage: u16) -> KeyboardUsage {
    match usage {
        0x04..=0xA4 | 0xE0..=0xE7 => KeyboardUsage::Modeled,
        0xB0..=0xDD => KeyboardUsage::NotModeled,
        _ => KeyboardUsage::Invalid,
    }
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

/// Why 64 bytes are not an `od_input_event_v1` record this host accepts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InputRecordError {
    /// The buffer is not exactly 64 bytes.
    Length { actual: usize },
    /// `abi_version` is not `0x0001_0000`.
    Version { found: u32 },
    /// `struct_size` is not 64.
    StructSize { found: u32 },
    /// A reserved word is not zero.
    Reserved,
    /// The record is well-formed but this host cannot deliver it (a horizontal pan).
    Unsupported,
    /// An unknown kind, or a field the kind does not allow (usage page, usage, flags, epoch,
    /// coordinates or value out of their ranges).
    Invalid,
}

/// Decodes one `od_input_event_v1` record from its bytes (the layout of the C header, fields
/// little-endian as on every supported host) into the logical record the adapter takes. The
/// header is checked first and in this order: length, version, struct size, reserved words; the
/// fields of the kind after that, with the rules of the C ABI's `od_input_submit_v1`.
pub fn parse_input_record(bytes: &[u8]) -> Result<FirmwareInputRecord, InputRecordError> {
    let Ok(bytes) = <&[u8; INPUT_EVENT_V1_SIZE]>::try_from(bytes) else {
        return Err(InputRecordError::Length {
            actual: bytes.len(),
        });
    };
    let word = |offset: usize| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
    let (version, struct_size) = (word(0), word(4));
    if version != INPUT_ABI_V1_VERSION {
        return Err(InputRecordError::Version { found: version });
    }
    if struct_size as usize != INPUT_EVENT_V1_SIZE {
        return Err(InputRecordError::StructSize { found: struct_size });
    }
    if (44..INPUT_EVENT_V1_SIZE)
        .step_by(4)
        .any(|offset| word(offset) != 0)
    {
        return Err(InputRecordError::Reserved);
    }
    event_to_record(event_from_bytes(bytes)).map_err(|status| {
        if status == STATUS_UNSUPPORTED_EVENT {
            InputRecordError::Unsupported
        } else {
            InputRecordError::Invalid
        }
    })
}

#[cfg(test)]
#[path = "input_adapter_tests.rs"]
mod tests;
