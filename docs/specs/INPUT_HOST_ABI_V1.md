# Opt-in host input ABI v1

**Status (2026-11-28):** normative event and operation contract for a future
host ABI; no public C header, exported symbols, Rust adapter, or guest delivery
is implemented. This document intentionally does not choose a Rust target API:
the endpoint must bind to an existing machine, but the host-owned machine
handle that reaches its optional firmware-board xHCI handle has not been
selected (see [ISSUE-721](../KNOWN_ISSUES.md#issue-721)).
S10-16 remains partial/open and `GUEST_DELIVERY = 0`.

This is a separate opt-in ABI. It does not extend or reinterpret
[`display_abi_v1.h`](../../include/open_desktop/display_abi_v1.h),
[`session_abi_v1.h`](../../include/open_desktop/session_abi_v1.h),
[`host_abi.h`](../../include/open_desktop/host_abi.h), or either input socket
protocol. The current absolute HID event semantics are from
[INPUT_TRANSPORT_V2.md](../../protocols/control/INPUT_TRANSPORT_V2.md). The
v1 wire format remains unchanged and is not silently translated or retried as
v2. An adapter from wire v1 to this ABI requires a separate explicit contract.

The words MUST, MUST NOT, SHOULD, and MAY are normative within the scope below.
Function symbol spellings and the machine-handle parameter are deferred until
the target binding blocker is resolved; this specification does not define a
new machine API or Rust function.

## 1. Identification and opt-in

- The exact ABI identifier is `OD_INPUT_ABI_VERSION_V1 = 0x00010000`. It is an
  opaque equality token, not an arithmetic version or a socket protocol
  version. A client MUST require exact equality before binding or submitting.
- Capability bit `OD_INPUT_CAP_HID_EVENT_QUEUE_V1 = UINT64_C(1) << 0` means the
  implementation supports the event layout and single-record queue contract
  in this document. It does not mean a machine has an xHCI controller, that a
  guest has configured a HID endpoint, or that an event reached a guest.
- All other capability bits MUST be zero in v1. A missing required bit, a
  missing query operation, or a different identifier means the client MUST
  treat this opt-in ABI as unavailable. It MUST NOT fall back to display ABI,
  session ABI, host ABI v0, or wire input v1.
- Endpoint device presence is queried separately for each bound machine. A
  present modeled HID device is not evidence of guest enumeration, report
  consumption, or guest input delivery.

## 2. Target binding and lifetime

The ABI binds an endpoint to one already-created machine owned by the caller.
Binding MUST NOT create, reset, run, stop, or destroy that machine. The opaque
input endpoint is subordinate to that exact machine and MUST be invalidated
before its machine or firmware-board owner is destroyed. Normal endpoint
unbind while the machine remains alive follows the graceful-release rule
below. Whole-machine owner teardown is a separate operation: it first stops
and fences further endpoint calls, invalidates all endpoint tokens, and
discards the machine-owned pending input queue together with the machine. It
does not wait for a device queue to drain or require guest `FOCUS_LOST`
delivery; no guest-release claim is made for a machine being destroyed.
Destroying only the input endpoint MUST NOT stop or destroy the machine. At
most one input endpoint may be bound to a machine at a time so one ordered
producer owns its input queue.

The endpoint handle representation is a fixed-width opaque `uint64_t` token;
zero is invalid. Tokens are process-local and MUST be validated through an
owned handle registry, never interpreted as pointers. Zero is
`INVALID_ARGUMENT`; an unknown, fabricated, or already-destroyed nonzero token
is `INVALID_HANDLE`. Tokens MUST NOT be reused during one process lifetime.
The machine-handle C type and Rust adapter are intentionally unspecified:
current `od-host` display and CPU-session handles are separate contracts, and
this specification does not declare either to be a general machine handle.

The only operations specified here are: query ABI identifier/capabilities;
bind/unbind an endpoint to an existing machine; query endpoint device
presence; and try to submit one event. Their exported C symbol names and
machine-handle parameter MUST be assigned together with the Rust target
binding. No symbols are implied to exist by this document.

Unbind MUST release all keys and pointer buttons currently accepted through
the endpoint before invalidating it. It does so by atomically accepting one
`FOCUS_LOST` event after all earlier accepted records. If that release event
cannot be queued, unbind returns `QUEUE_FULL`, leaves the endpoint valid and
leaves its accepted input state unchanged; the owner retains the endpoint and
retries unbind after queue capacity becomes available. A successful unbind
does not stop the machine. Already accepted owned events remain ordered in the
machine queue and may finish at the next device service point.

## 3. C layout and validation

The ABI layout is native C on the supported 64-bit macOS target: 8-bit bytes,
fixed-width integer fields, 64-bit pointers, natural alignment, no packed
structures, and no serialized representation. Every structure starts with
`abi_version` and `struct_size`; both MUST exactly match the constants for the
structure. A larger structure is not an extension mechanism. A new layout
requires a new exact-match ABI version. Input reserved fields MUST be zero;
output reserved fields MUST be written as zero.

### 3.1 `od_input_event_v1`

Size 64 bytes, alignment 8:

| Offset | Size | Field | Meaning |
|---:|---:|---|---|
| 0 | 4 | `abi_version` | `OD_INPUT_ABI_VERSION_V1` |
| 4 | 4 | `struct_size` | `64` |
| 8 | 4 | `kind` | §4 event kind |
| 12 | 4 | `flags` | Kind-specific flags; otherwise zero |
| 16 | 8 | `mode_epoch` | Display mode epoch for an absolute pointer position/button down; otherwise zero |
| 24 | 2 | `usage_page` | HID Usage Page for key/button events; otherwise zero |
| 26 | 2 | `usage` | HID Usage ID for key/button events; otherwise zero |
| 28 | 4 | `value` | Kind-specific scalar: pressed state or button state |
| 32 | 2 | `abs_x` | HID absolute X, `0…32767`; otherwise zero |
| 34 | 2 | `abs_y` | HID absolute Y, `0…32767`; otherwise zero |
| 36 | 4 | `wheel` | Signed relative vertical wheel units |
| 40 | 4 | `pan` | Signed relative horizontal pan units |
| 44 | 20 | `reserved[5]` | MUST be zero |

All offsets are bytes from the start of the structure. The layout has no
implicit padding. Before reading event fields, the implementation MUST check
the pointer is non-null and sufficiently aligned, then exact `abi_version`,
exact `struct_size`, and all reserved fields. Unknown kinds, unknown flag bits,
or nonzero fields not assigned to that kind are `INVALID_ARGUMENT`. A valid
but unsupported event or device feature returns `UNSUPPORTED_EVENT`.

### 3.2 `od_input_endpoint_info_v1`

Size 24 bytes, alignment 8:

| Offset | Size | Field | Meaning |
|---:|---:|---|---|
| 0 | 4 | `abi_version` | `OD_INPUT_ABI_VERSION_V1` |
| 4 | 4 | `struct_size` | `24` |
| 8 | 4 | `flags` | Bit 0 `HID_DEVICE_PRESENT`, bit 1 `DISPLAY_MODE_ACTIVE`; other bits zero |
| 12 | 4 | `reserved` | Zero |
| 16 | 8 | `current_mode_epoch` | Current active display mode epoch; `0` if `DISPLAY_MODE_ACTIVE` is clear |

The caller initializes both header fields before query. If the output header
does not match exactly, the call returns `ABI_MISMATCH` and leaves all output
bytes unchanged. On success the implementation writes the complete structure,
including zero reserved bits. `HID_DEVICE_PRESENT` means the bound machine has
the modeled keyboard and absolute-pointer devices attached to its xHCI
controller; it does not mean their interrupt endpoints are configured or
active. Flag bit 1 is `DISPLAY_MODE_ACTIVE`; other bits are reserved zero. The
mode epoch is sampled from the same bound machine's display-mode owner and is
the authoritative epoch for input validation. The C/Rust binding must tie the
input endpoint to that owner as well as the XHCI input handle; that selection
remains blocked by ISSUE-721.

## 4. Event values

Kind values are fixed: `KEY = 1`, `POINTER_MOTION = 2`, `BUTTON = 3`, and
`FOCUS_LOST = 4`. Event v1 uses the absolute HID coordinate units defined by
the current input v2 wire protocol and XHCI_DEVICE §10.4. It has no `dx`/`dy`
fields and MUST NOT reinterpret legacy wire-v1 guest-pixel coordinates as HID
units.

| Kind | Fields and validity |
|---|---|
| `KEY` | `usage_page = 0x07`; `usage` is one of the keyboard usages admitted by [INPUT_TRANSPORT_V1 §6.1](../../protocols/control/INPUT_TRANSPORT_V1.md#61-допустимые-usage); `value` is exactly 0 (up) or 1 (down). Epoch, flags, absolute coordinates, wheel and pan are zero. |
| `POINTER_MOTION` | `flags` is either 0 or `ABS_VALID = 1`. With `ABS_VALID`, `DISPLAY_MODE_ACTIVE` MUST be set, `mode_epoch` MUST equal `current_mode_epoch`, and both coordinates are HID values `0…32767`; this absolute update may be combined with wheel/pan. Without it, epoch and coordinates are zero and at least one of wheel/pan is nonzero. Relative `dx`/`dy` do not exist. `pan != 0` is unsupported by the current modeled pointer and returns `UNSUPPORTED_EVENT` without side effects. For a combined record, VMHost may remove only `pan` and retry the remaining supported absolute/wheel fields; a pan-only record is dropped. |
| `BUTTON` | `usage_page = 0x09`, `usage` is button 1, 2, or 3, and `value` is 0 (up) or 1 (down). For down, `DISPLAY_MODE_ACTIVE` MUST be set and `mode_epoch` MUST equal `current_mode_epoch`; for up the epoch is zero. Other fields are zero. Wire v2 button `USAGE` has no epoch field: VMHost derives this ABI field from the most recent accepted absolute position, and only if that position still matches the current epoch. The endpoint MUST track the latest accepted absolute epoch; a mode change invalidates that eligibility until another valid absolute event is accepted. A down is accepted only after an absolute position for the same current epoch has already been accepted. Up is permitted outside the viewport and after mode changes so a held button can always be released. |
| `FOCUS_LOST` | `flags`, epoch, usage fields, value, coordinates, wheel and pan are zero. Acceptance releases every held key and pointer button and clears pointer-position eligibility for subsequent downs. The release is one atomic queue operation: partial release batches MUST NOT be reported as accepted. |

The v2 input receiver already rejects pointer buttons outside 1…3. The ABI
preserves that bound; it does not restore v1 wire-v1 five-button semantics.
Keyboard usage meaning follows the project HUT 1.7 table; the ABI takes usage
IDs, never macOS keycodes or PS/2 scancodes.

## 5. Queue result and epoch rules

The submit operation is nonblocking and attempts to transfer exactly one
validated record into the bound machine's bounded input queue. Result values
are fixed:

| Value | Name | Meaning |
|---:|---|---|
| 0 | `OK` | The whole event was copied into machine-owned state exactly once |
| 1 | `INVALID_ARGUMENT` | Null/misaligned pointer, invalid field combination, or invalid output slot |
| 2 | `ABI_MISMATCH` | Exact ABI identifier or structure size mismatch |
| 3 | `INVALID_HANDLE` | Unknown, fabricated, destroyed, or stale endpoint |
| 4 | `DEVICE_NOT_PRESENT` | This bound machine has no supported xHCI HID target |
| 5 | `QUEUE_FULL` | The complete event could not be accepted; no event or state change occurred |
| 6 | `UNSUPPORTED_EVENT` | A valid kind, usage, or feature is unsupported by this target |
| 7 | `STALE_EVENT` | No active display mode for absolute/DOWN, absolute epoch is not current, or button DOWN has no accepted position in that epoch; no state change occurred |
| 8 | `BUSY` | Endpoint is already being used or destroyed by another owner operation |
| 9 | `INTERNAL_ERROR` | A contained host failure; the event was not accepted |

On `QUEUE_FULL`, the call MUST NOT consume, mutate, partially apply, or retain
the record. The VMHost consumer keeps that record at the head of its queue and
retries the same record later. Before every submit attempt, including the
initial call and each retry, VMHost MUST revalidate any `mode_epoch`; it MUST
NOT refresh an old epoch by stamping the new mode onto the old coordinates.
The ABI implementation MUST independently compare absolute positions against
the authoritative current mode epoch at the same machine safe point, so a
mode change racing past VMHost's precheck returns `STALE_EVENT` without queue
mutation. If the absolute component is stale, the consumer drops that
component while retaining wheel if present; an empty motion is then dropped.
A stale button down is dropped. `BUTTON` DOWN with no previously accepted
absolute position from the current epoch also returns `STALE_EVENT` without
mutation. Button up and `FOCUS_LOST` are never discarded solely because the
pointer left the viewport or the mode changed. Queue-full retries preserve
FIFO order and do not permit later records to overtake the head.

`STALE_EVENT`, `DEVICE_NOT_PRESENT`, and `UNSUPPORTED_EVENT` have no side
effects and are not retried unchanged. For `STALE_EVENT`, VMHost removes the
stale absolute component or stale button down as above, preserving a supported
wheel component if present. `UNSUPPORTED_EVENT` for a combined motion permits
VMHost to remove only the unsupported pan field and retry the remaining
supported fields; otherwise it records the condition and drops the unsupported
record rather than pinning the queue head forever. Device absence is not
retryable. Device v1 has no hotplug; this status MUST NOT be used to imply
future hotplug support. The queue remains bounded in every state.
`GUEST_DELIVERY` remains zero until a separately accepted implementation
proves end-to-end device/report delivery.

## 6. Threading, safe points, and failure containment

Version/capability queries MAY be called from any thread. Binding, device
query, submit, and unbind are serialized by the single VMHost machine-owner
thread at a safe point between guest quanta. Calls MUST NOT execute guest
instructions, block waiting for a guest, call back into Swift, or retain
caller-owned pointers. They enqueue owned values; the machine services xHCI
between guest quanta according to its device contract. The ABI endpoint does
not own the machine's run loop or stop policy.

Invalid handles are checked without dereferencing their opaque representation.
A Rust panic MUST NOT unwind through C. An internal panic/error maps to
`INTERNAL_ERROR`; no partially applied event may be reported as accepted.
Recognized validation errors and all non-`OK` results leave machine input
state unchanged. A dangling or inaccessible non-null event/output pointer is
a caller contract violation and is not promised to be safely detectable.

## 7. Explicit boundary and unresolved implementation

- The current app sender selects input transport v2 and the VMHost consumer
  ends at its bounded queue. Wire-v1 remains available to existing callers and
  unchanged; it is not a silent fallback for this ABI.
- `od-machine` has an xHCI `InputEvent` queue and a board accessor for its
  optional `XhciHandle`, but the C ABI has no selected existing machine handle
  that can bind to that board-owned handle or authoritative display epoch.
  Existing `InputEvent` also cannot atomically represent this ABI's combined
  absolute+wide-wheel record or `FOCUS_LOST`; the target adapter must batch,
  split wheel reports, and release held usages atomically. These binding and
  conversion requirements remain open under ISSUE-721.
- No header or Rust implementation is part of this docs slice. No C ABI →
  xHCI → guest report path has been implemented or verified. `GUEST_DELIVERY =
  0`; S10-16 remains partial/open.
