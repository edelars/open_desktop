# Opt-in host input ABI v1

**Status (2026-11-28):** normative contract for the opt-in public input C ABI.
The header and exported symbols are implemented in
`include/open_desktop/input_abi_v1.h` and `od-host::input_abi_v1`, over the
internal Rust owner registry and batch adapter in
`od-host::firmware_input_owner`. A test-only headless VMHost smoke now routes a
v2 socket, same-owner frame copy and input through this ABI. A separate opt-in
firmware probe runs under a C-created xHCI-enabled owner: the real firmware
keyboard driver consumes successful raw DMA Interrupt IN reports, the probe
checks exact DOWN/UP bytes, and same-owner C frame copy verifies the resulting
READY/DOWN/UP frames. The production app/control/display lifecycle is not
integrated, and no guest OS delivery is provided. The owner entry MUST retain
the exact
`LoadedFirmwareBoard` returned by `load_firmware_image(image, &config)` and
delegate run, display and input operations to that same entry. Input binding
uses a distinct opaque machine-owner token, not a display or CPU-session
handle. Logical batch queuing and conversion to the existing xHCI primitive
queue are implemented and tested for the internal Rust and public C ABI paths.
Production VMHost integration remains open under [ISSUE-761](../KNOWN_ISSUES.md#issue-761).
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
The separate C declarations are in
[`input_abi_v1.h`](../../include/open_desktop/input_abi_v1.h); they do not alter
existing ABI headers.

## 1. Identification and opt-in

- The exact ABI identifier is `OD_INPUT_ABI_VERSION_V1 = 0x00010000`. It is an
  opaque equality token, not an arithmetic version or a socket protocol
  version. A client MUST require exact equality before binding or submitting.
- Capability bit `OD_INPUT_CAP_HID_EVENT_QUEUE_V1 = UINT64_C(1) << 0` means the
  implementation supports the event layout and atomic logical-record batch
  admission contract
  in this document. It does not mean a machine has an xHCI controller, that a
  guest has configured a HID endpoint, or that an event reached a guest.
- Capability bit `OD_INPUT_CAP_DISPLAY_FRAME_COPY_V1 = UINT64_C(1) << 1`
  means the implementation exports the same-owner active-frame copy operation
  in §3.3. It does not imply an app/display-session binding or window publish.
- All other capability bits MUST be zero in v1. A missing required bit, a
  missing query operation, or a different identifier means the client MUST
  treat this opt-in ABI as unavailable. It MUST NOT fall back to display ABI,
  session ABI, host ABI v0, or wire input v1.
- Endpoint device presence is queried separately for each bound machine. A
  present modeled HID device is not evidence of guest enumeration, report
  consumption, or guest input delivery.

## 2. Target binding and lifetime

The machine-owner entry is created by the machine creation path after
`od_machine::load_firmware_image(image, &FirmwareBoardConfig)` returns one
`LoadedFirmwareBoard`. The entry exclusively owns that exact board for its
lifetime. The run loop, display reads/state and input endpoint MUST all resolve
through that one owner entry; an operation MUST NOT reload or clone a second
board. The entry uses the board's existing run operations, `display()` /
`read_display_frame_into()` surface, and optional `xhci()` handle. The
authoritative display mode and `mode_change_count` MUST be read from that same
board. The public wrapper uses that same registry entry and never reloads or
clones the board. Its C ABI types are described in §3 and exported symbol names
are declared in `input_abi_v1.h`.

The C-facing machine-owner token is a process-local opaque registry token
distinct from every display ABI handle, CPU-session ABI handle, and input
endpoint token. A caller MUST NOT cast, reinterpret, or reuse a display/session
handle as a machine-owner token. Display and input capabilities used together
for this firmware-backed machine MUST be derived from the same owner entry;
standalone display/session ABI objects remain separate machines and cannot be
used as this input target.

Binding an input endpoint MUST NOT create, reset, run, stop, or destroy the
machine. It attaches a subordinate endpoint to that exact owner entry. The
board's xHCI/HID device is optional: binding may succeed when it is absent,
endpoint query reports absence, and submission returns `DEVICE_NOT_PRESENT`
without queue or held-state mutation. The endpoint MUST be invalidated before
its owner board is destroyed. Normal endpoint unbind while the machine remains
alive follows the graceful-release rule below. Whole-machine teardown is a
separate owner operation: it first fences run and endpoint calls, invalidates
all subordinate tokens, and discards owner and device pending input with the
machine. It MUST NOT wait for xHCI queue drain or guest `FOCUS_LOST` delivery;
no guest-release claim is made for a machine being destroyed. Destroying only
the endpoint MUST NOT stop or destroy the machine. At most one input endpoint
may be bound to one owner entry at a time, so it remains the single ordered
producer for that machine.

The input endpoint handle representation is a fixed-width opaque `uint64_t`
token; zero is invalid. The machine-owner token is a separate opaque registry
token. Both are process-local and MUST be validated through their owning
registries, never interpreted as pointers. Implementations reserve bit 63 for
this input-token domain and monotonically allocate the remaining token bits;
clients MUST treat the complete value as opaque. This separates them from the
low-valued display-session IDs and canonical user-space pointers used by other
host ABIs on the supported macOS target. Zero is
`INVALID_ARGUMENT`; an unknown, fabricated, or already-destroyed nonzero token
is `INVALID_HANDLE`. Tokens MUST NOT be reused during one process lifetime.
The C type spellings are `od_input_machine_handle_v1` and
`od_input_endpoint_handle_v1`; the Rust registry adapter validates them against
the unique owner entry for one `LoadedFirmwareBoard`, never against a display
or CPU-session handle.

The operations are query ABI identifier/capabilities; create, bounded-run,
query display snapshot, copy the active frame and destroy one machine owner;
bind/unbind an endpoint; query endpoint device presence; and submit one logical event. Their exact C
symbol names and layouts are in `input_abi_v1.h`; the public wrappers resolve
through the same Rust registry entry used for run/display/input. A test-only
headless VMHost path uses this owner for probe run, frame copy and v2 input
socket consumption; the production app/control/display socket lifecycle is not
bound to this owner.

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
output reserved fields MUST be supplied as zero by the caller and are written
as zero on success.

### 3.0 Machine creation and result structures

`od_input_machine_config_v1` is 16 bytes, alignment 4, with four `uint32_t`
fields at offsets 0 (`abi_version`), 4 (`struct_size`), 8 (`flags`), and 12
(`reserved`). The only supported flag is bit 0, `OD_INPUT_MACHINE_FLAG_XHCI_V1`;
other bits and `reserved` MUST be zero. The wrapper uses
`FirmwareBoardConfig::default()` (including the primary display and default
RAM); the XHCI flag also enables PCI ECAM and attaches the default modeled xHCI
HID devices. Firmware image length MUST be exactly
`OD_INPUT_FIRMWARE_IMAGE_BYTES_V1` (4 MiB). Creation writes the nonzero
machine token only on success and requires the caller's output token slot to
contain zero.

`od_input_run_result_v1` is 32 bytes, alignment 8. Its fields are
`abi_version@0`, `struct_size@4`, `outcome@8`, `reserved@12`, `retired@16`,
and `quanta@24`. Caller initializes the header and zero `reserved`; on
success, output `reserved` is zero. Run outcome values are fixed: 1 budget
exhausted, 2 stopped, 3 halted, 4 shutdown, 5 rejected, 6 integration error,
7 unsupported instruction, 8 architectural fault, 9 backend error, and 10 port
I/O error. These are run outcomes, not host-call statuses.

`od_input_display_info_v1` is 48 bytes, alignment 8, with fields
`abi_version@0`, `struct_size@4`, `flags@8`, `width@12`, `height@16`,
`stride@20`, `format@24`, `reserved@28`, `mode_epoch@32`, and
`frame_generation@40`. Flag bit 0 means active mode; all other flags are zero.
The wrapper returns the dimensions, epoch, and frame generation sampled in the
owner display snapshot; the active flag indicates whether the current mode is
active.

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

The caller initializes both header fields and zeroes the output `reserved`
field before query. If the output header
does not match exactly, the call returns `ABI_MISMATCH` and leaves all output
bytes unchanged. On success the implementation writes the complete structure,
including zero reserved bits. `HID_DEVICE_PRESENT` means the bound machine has
the modeled keyboard and absolute-pointer devices attached to its xHCI
controller; it does not mean their interrupt endpoints are configured or
active. Flag bit 1 is `DISPLAY_MODE_ACTIVE`; other bits are reserved zero. The
mode epoch is sampled from the same bound machine-owner entry's
`LoadedFirmwareBoard` display and is the authoritative epoch for input
validation. The internal Rust registry resolves both this display source and
the optional XHCI input handle through that same owner token. Public C ABI
binding is implemented by `od_input_bind_v1` and `od_input_endpoint_get_info_v1`;
the headless smoke consumes socket input through that C endpoint, while
production VMHost app/control/display binding remains open under ISSUE-761.

### 3.3 Exported operations and failure behavior

The header declares `od_input_abi_version`, `od_input_abi_capabilities`,
`od_input_machine_create_v1`, `od_input_machine_run_v1`,
`od_input_machine_display_v1`, `od_input_machine_read_frame_v1`,
`od_input_machine_destroy_v1`,
`od_input_bind_v1`, `od_input_endpoint_get_info_v1`,
`od_input_submit_v1`, and `od_input_unbind_v1`. Each operation resolves
through one process-global `FirmwareMachineRegistry`; machine tokens own one
board and endpoint tokens are subordinate registry entries. No second board
is created for display or input.

`od_input_machine_read_frame_v1(machine, frame_buffer, frame_capacity,
out_display)` copies the active frame from the same owner token. The caller
MUST provide a non-null byte buffer whose capacity is exactly the active
`stride * height`, plus a valid writable `od_input_display_info_v1` whose
version, size and reserved fields pass the normal exact checks. The buffer and
metadata ranges MUST NOT overlap. The operation returns `STALE_EVENT` when no
active mode/frame exists or the mode changes during the copy, and
`INVALID_ARGUMENT` for a capacity mismatch. It stages the frame and metadata;
on every non-`OK` status it MUST leave both caller outputs unchanged. On
success it writes the complete pixel frame and matching active mode epoch and
frame generation. The operation is serialized by the same owner-thread gate
and does not execute guest instructions.

All pointer arguments MUST be non-null and naturally aligned for their C type.
The caller remains responsible for making the indicated memory readable or
writable; inaccessible memory cannot be portably validated. Structure headers
MUST exactly match version and size, reserved input fields MUST be zero, and
output fields are written only when the call returns `OK`. Creation rejects
overlapping image/config/output ranges, malformed config, nonzero output
slot, or an unsupported image length before loading the firmware. Token zero
returns `INVALID_ARGUMENT`; unknown, stale, cross-kind, or destroyed nonzero
tokens return `INVALID_HANDLE`. The ABI functions contain Rust unwinding and
return `INTERNAL_ERROR` if an unwind is caught; no panic crosses the C boundary.

The machine owner is bound to its creating thread. Calls made from another
thread or while the owner is busy return `BUSY`. Submit only validates and
queues; it does not run guest instructions. Accepted input is serviced at the
existing board run safe points. `DEVICE_NOT_PRESENT`, `STALE_EVENT`,
`QUEUE_FULL`, and `UNSUPPORTED_EVENT` preserve the no-mutation rules in §5.
Whole-machine destroy fences and invalidates all subordinate tokens and drops
machine-owned input; it does not promise guest-side release. Normal unbind
remains retryable while the machine is alive, as specified in §2.

## 4. Event values

Kind values are fixed: `KEY = 1`, `POINTER_MOTION = 2`, `BUTTON = 3`, and
`FOCUS_LOST = 4`. Event v1 uses the absolute HID coordinate units defined by
the current input v2 wire protocol and XHCI_DEVICE §10.4. It has no `dx`/`dy`
fields and MUST NOT reinterpret legacy wire-v1 guest-pixel coordinates as HID
units.

| Kind | Fields and validity |
|---|---|
| `KEY` | `usage_page = 0x07`; `usage` is one of the keyboard usages admitted by [INPUT_TRANSPORT_V1 §6.1](../../protocols/control/INPUT_TRANSPORT_V1.md#61-допустимые-usage); `value` is exactly 0 (up) or 1 (down). Epoch, flags, absolute coordinates, wheel and pan are zero. |
| `POINTER_MOTION` | `flags` is either 0 or `ABS_VALID = 1`. With `ABS_VALID`, `DISPLAY_MODE_ACTIVE` MUST be set, `mode_epoch` MUST equal `current_mode_epoch`, and both coordinates are HID values `0…32767`; this absolute update may be combined with vertical wheel. Without it, epoch and coordinates are zero and vertical wheel is nonzero. Relative `dx`/`dy` do not exist. Any `pan != 0` is unsupported by the current modeled pointer and returns `UNSUPPORTED_EVENT` for the whole record without accepting its absolute or wheel components. |
| `BUTTON` | `usage_page = 0x09`, `usage` is button 1, 2, or 3, and `value` is 0 (up) or 1 (down). For down, `DISPLAY_MODE_ACTIVE` MUST be set and `mode_epoch` MUST equal `current_mode_epoch`; for up the epoch is zero. Other fields are zero. Wire v2 button `USAGE` has no epoch field: VMHost derives this ABI field from the most recent accepted absolute position, and only if that position still matches the current epoch. The endpoint MUST track the latest accepted absolute epoch; a mode change invalidates that eligibility until another valid absolute event is accepted. A down is accepted only after an absolute position for the same current epoch has already been accepted. Up is permitted outside the viewport and after mode changes so a held button can always be released. |
| `FOCUS_LOST` | `flags`, epoch, usage fields, value, coordinates, wheel and pan are zero. Acceptance releases every held key and pointer button and clears pointer-position eligibility for subsequent downs. The release is one atomic queue operation: partial release batches MUST NOT be reported as accepted. |

The v2 input receiver already rejects pointer buttons outside 1…3. The ABI
preserves that bound; it does not restore v1 wire-v1 five-button semantics.
Keyboard usage meaning follows the project HUT 1.7 table; the ABI takes usage
IDs, never macOS keycodes or PS/2 scancodes.

## 5. Queue result and epoch rules

The submit operation is nonblocking and attempts to transfer exactly one
validated logical record into the bound owner's bounded FIFO of input batches.
The logical record is the atomic admission unit; it may later expand into
multiple primitive `InputEvent` values. Result values are fixed:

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
NOT refresh an old epoch by stamping the new mode onto old coordinates. The
ABI implementation MUST independently compare absolute positions against the
authoritative current mode epoch at the same machine safe point, so a mode
change racing past VMHost's precheck returns `STALE_EVENT` without queue
mutation. If the absolute component is stale, the consumer drops that
component while retaining a supported wheel component; an empty motion is
then dropped. A stale button down is dropped. `BUTTON` DOWN with no previously
accepted absolute position from the current epoch also returns `STALE_EVENT`
without mutation. Button up and `FOCUS_LOST` are never discarded solely
because the pointer left the viewport or the mode changed. Queue-full retries
preserve FIFO order and do not permit later records to overtake the head.
The owner adapter MUST repeat the mode/epoch check at each safe-point service
attempt for already accepted batches too: discard a now-stale absolute
component (retaining supported vertical wheel), discard a stale button down,
and never restamp old coordinates. It MUST preserve FIFO order for all
remaining components and release batches.

The owner adapter MUST stage a complete logical batch before accepting it. A
combined absolute-position plus wheel record is one batch; it MUST NOT report
`OK` after queueing only the position or only the wheel component. `FOCUS_LOST`
captures the complete set of currently accepted held key/button usages at its
FIFO position and enqueues the matching releases as one batch. If the bounded
owner batch queue cannot own the entire batch, return `QUEUE_FULL` with no
partial queue insertion and no change to accepted held-state or pointer
eligibility. The owner batch queue MUST be finite. The implementation MUST
reserve all required staging capacity before committing a batch, even though
its later service into the xHCI primitive queue may span several safe points.

The owner MUST keep separate logical accepted-held state and primitive-admitted
HID state. The former follows ABI acceptance order and supplies the immutable
`FOCUS_LOST` snapshot, including accepted downs that have not reached xHCI yet.
For the pointer, the latter is the button mask built only from button edges
that passed service-time epoch validation and were successfully admitted to
the primitive xHCI queue. The adapter MUST derive each `Buttons { mask }` value
from this primitive-admitted state, not from the logical accepted-held set.
A `DOWN` dropped as stale MUST NOT enter the primitive mask or be revived by a
later button edge in another mode epoch. At the queued `FOCUS_LOST` position,
the adapter releases only usages effectively admitted before it, clears the
primitive-admitted keys/buttons and pointer eligibility, and then services
later records. This keeps full-mask button events from resurrecting a stale
press while preserving the accepted-order focus-loss snapshot.

Wheel is signed `int32_t` in this ABI and `i8` in the current primitive
`InputEvent`. The adapter MUST saturate the wheel delta of one record to
`-32767…32767` (wheel units; the pointer's own range, so a saturated record is
still accepted, not rejected: the producer cannot know the owner's chunk size
and the clamp loses no click of any real device), retain the accepted delta as
a residual owned by its logical batch and emit only nonzero `Wheel(i8)` chunks
in the range `-127…127` at bounded service points. A record therefore needs at
most 259 safe points and cannot hold the head of the finite queue for an
unbounded time (`INT32_MIN` would otherwise take about 17 million). It MUST emit at most one wheel
chunk for a batch at one safe point; subtract only after the primitive event is
accepted, and retain the signed remainder at the FIFO head on backpressure.
Later batches MUST NOT overtake a wheel residual. The temporary residual does
not expand into an unbounded number of queued primitive events and MUST stay
within the finite owner batch queue. A combined absolute position precedes its
wheel chunks. Unsupported nonzero pan returns `UNSUPPORTED_EVENT` for the
whole logical record without accepting its supported components. No partial
acceptance is permitted.

`FOCUS_LOST` releases all usages accepted before its FIFO position, including
usages whose DOWN records are still in the owner queue. It snapshots those
usages once, stages the release batch atomically, then clears logical held
state and pointer-position eligibility only when that batch is accepted. If
capacity is unavailable it returns `QUEUE_FULL` and leaves state unchanged.
Normal unbind uses the same atomic release rule; whole-owner destruction uses
the separate invalidation path in §2.

`STALE_EVENT`, `DEVICE_NOT_PRESENT`, and `UNSUPPORTED_EVENT` have no side
effects and are not retried unchanged. For `STALE_EVENT`, VMHost removes the
stale absolute component or stale button down as above, preserving a supported
vertical-wheel component if present. `UNSUPPORTED_EVENT` for any record with
nonzero pan rejects the complete logical record; VMHost records and drops it
rather than partially applying it or pinning the queue head forever. Device
absence is not retryable. Device v1 has no hotplug; this status MUST NOT be
used to imply future hotplug support. The queue remains bounded in every
state.
`GUEST_DELIVERY` remains zero until a separately accepted implementation
proves end-to-end device/report delivery.

## 6. Threading, safe points, and failure containment

Version/capability queries MAY be called from any thread. Machine creation
loads one board from its firmware image/config, registers that `LoadedFirmwareBoard`
under the distinct owner token; the creating thread is its owner thread and is
given exclusive mutable access. The same owner thread runs bounded guest quanta, reads display state,
validates mode epochs, and services input batches at safe points between
quanta. Binding, device query, submit, normal unbind, display operations, and
run operations are serialized through that entry. Concurrent or out-of-owner
operations return `BUSY` without state mutation; they MUST NOT touch cloned
device handles around the owner ordering. Calls MUST NOT execute guest
instructions beyond the caller's scheduled bounded run, wait for guest
progress, call back into Swift, or retain caller-owned pointers. The owner
services the optional xHCI controller between guest quanta. Input endpoints do
not own the board's run loop or stop policy.

Invalid handles are checked without dereferencing their opaque representation.
A Rust panic MUST NOT unwind through C. An internal panic/error maps to
`INTERNAL_ERROR`; no partially applied event may be reported as accepted.
Recognized validation errors and all non-`OK` results leave machine input
state unchanged. A dangling or inaccessible non-null event/output pointer is
a caller contract violation and is not promised to be safely detectable.

## 7. Explicit boundary and unresolved implementation

- **Executor route for profile 128 (contract in progress, not implemented).** The same 64-byte `od_input_event_v1` record (§3.1) is the record of the pipe between VMHost and the child `od-runner`: the stream layout, atomic writes, backpressure, EOF as `FOCUS_LOST` and the epoch domain are defined in [EXECUTOR_CHANNELS_V1.md](../../protocols/control/EXECUTOR_CHANNELS_V1.md) without duplicating this layout. When execution moves into the VMHost process, the same record goes to `od_input_submit_v1`. This changes no C layout and no ABI constant; `GUEST_DELIVERY` stays tied to an implemented and tested route (ISSUE-761, ISSUE-808).

- The current app sender selects input transport v2 and the regular
  production/control VMHost consumer remains separate from this owner. A
  test-only headless smoke sends v2 socket input to the C ABI owner, copies
  that owner's frame through the new operation, and optionally publishes that
  same frame through the existing `FRAME_TRANSPORT_V1` writer. The owner
  display-info/status types are explicitly converted to frame-transport
  mode/frame-info types: `OK` maps to display `OK`, input `STALE_EVENT` maps to
  display `MODE_CHANGED`, and input `INVALID_ARGUMENT` maps to display
  `BUFFER_LENGTH`; other input failures are reported as input failures, never
  passed through as display status numbers. Wire-v1 remains available to
  existing callers and unchanged; it is not a silent fallback for this ABI.
- The internal Rust registry owns the exact `LoadedFirmwareBoard` returned by
  `load_firmware_image`; run, display state and optional xHCI resolve through
  that same board. It implements a bounded atomic logical-batch FIFO, safe-point
  service, epoch revalidation, wide-wheel residuals, focus release and token
  lifetime. The public C wrapper exposes that owner registry, including
  same-owner active-frame copy. The test-only socket smoke exercises run, frame
  copy and input with that one token; the production app/control/display route
  is not bound to it. `XhciHandle::push_input_batch` provides all-or-none
  primitive queue admission without changing the existing single-event API or
  guest-visible reports.
- Owner tests and the existing xHCI HID test driver verify queue behavior and
  unchanged keyboard report bytes. Rust tests and linked C smokes call the
  public header/symbols; opt-in headless smokes verify a 64x48 frame copied
  from the same owner and one smoke publishes it through FRAME_TRANSPORT before
  exercising input. A separate feature-gated ODFWIMG1 probe is built only by
  `tools/build/build_firmware.py --xhci-input-probe`: its app reads a bounded
  raw-report capture written after actual successful xHCI DMA Interrupt IN
  completions and accepts only exact keyboard usage-4 DOWN/UP records. The C
  client starts that firmware through the public input ABI on one owner, submits
  those edges separately, and verifies READY/DOWN/UP framebuffer bytes and
  generations using same-owner frame copy. The app also reads the standard UEFI
  `EFI_SIMPLE_TEXT_INPUT_PROTOCOL`: it records a real `EFI_SUCCESS` with scan
  code 0 and Unicode `0x0061` for DOWN, then makes a distinct read after the
  actual UP transfer and requires fresh `EFI_NOT_READY` without another
  success. A separate no-input owner requires four actual `EFI_NOT_READY`
  polls and publishes a fresh negative frame. The C oracle decodes these values
  from framebuffer bytes and compares the complete reconstructed frame. The
  ordinary ROM build omits the capture hook and probe app. This proves
  firmware-driver raw reports and UEFI ConIn key translation only; it does not
  prove guest OS delivery or a generic UEFI raw-HID API. Production
  app/control/display lifecycle binding and guest delivery remain absent and
  unclaimed. `GUEST_DELIVERY = 0`; S10-16 remains partial/open under ISSUE-761.
  Evidence and hashes are recorded in the [Stage 10 report](../reports/STAGE_10_REPORT.md#s10-16-uefi-conin-translation-probe-2026-11-28).
