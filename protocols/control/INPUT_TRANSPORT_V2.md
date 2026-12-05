# Input Transport v2

Status: host-side protocol contract for S10-16. Version 2 is a separate protocol generation. A v2 endpoint rejects a frame whose version is not `2` before reading its kind, length, or payload; it never retries the frame as v1. Version 1 remains defined by [INPUT_TRANSPORT_V1.md](INPUT_TRANSPORT_V1.md) and retains its guest-pixel absolute coordinates and relative-motion fields unchanged.

This transport ends at the VMHost input queue. `ACCEPT.GUEST_DELIVERY` is `0` except for machine profile 128, where it states that the executor route exists, whatever the install mode (§2); this document does not claim delivery through the public C ABI or to the modeled xHCI device. For profile 128 the continuation of the path (VMHost to the executor and to xHCI) is the contract [EXECUTOR_CHANNELS_V1.md](EXECUTOR_CHANNELS_V1.md) and [ADR-0034](../../docs/decisions/ADR-0034-windows-install-from-iso-route.md), section "Ввод в гостя"; it is a contract in progress (slices I-1 to I-5 of the input plan), not an implemented or tested path.

## 1. Framing and connection

The channel uses a dedicated inherited Unix socketpair, not control-protocol messages. Each message has the same 16-byte framing prefix as v1:

| Offset | Size | Field | Value |
|---:|---:|---|---|
| 0 | 4 | `magic` | ASCII `ODIT` |
| 4 | 2 | `version` | `2` |
| 6 | 2 | `kind` | §2 |
| 8 | 4 | `reserved` | `0` |
| 12 | 4 | `payload_length` | Exact kind length |

All integers use little-endian fixed-width encoding. There is no padding. The endpoint checks magic, then version, then kind, direction, reserved, and length. On a foreign version, the VMHost receiver sends one `VERSION` frame with its own supported version in the header, then closes. The UI initiator marks the channel incompatible and closes it; it does not reply to a VMHost `VERSION`. Neither role decodes a foreign payload or downgrades.

The first UI message is `HELLO`; the VMHost responds with `ACCEPT`, after which UI events are permitted. **Deferred `ACCEPT`.** The VMHost MAY defer `ACCEPT` until it has processed the first control `CONFIGURE` (profile and device presence are unknown before it). A VMHost that answers `HELLO` immediately MUST send `GUEST_DELIVERY=0`. If the control connection ends before a `CONFIGURE`, the VMHost closes the input channel without `ACCEPT`. Because of the deferral the UI initiator waits for `ACCEPT` for up to 15 s (the first implementation used 5 s: `acceptTimeoutMs` in `apps/macos/Sources/InputChannel.swift`); events are still not sent before `ACCEPT`, and the UI treats the channel as unavailable (not as an incompatibility) when the wait expires. A second `HELLO`, wrong-direction message, malformed field, or EOF before handshake closes the channel. The v2 socket is selected explicitly by the launcher on both sides; it is not negotiated by falling back to v1.

## 2. Kinds

Kind numbers and common payloads are retained from v1: `VERSION=0`, `HELLO=1`, `ACCEPT=2`, `FOCUS=3`, `USAGE=4`, `MOTION=5`, and `STATUS=6`. `VERSION` and `HELLO` have no payload; `ACCEPT`, `FOCUS`, and `USAGE` each have 8 bytes; `STATUS` has 32 bytes. Their field semantics and queue limits are the same as v1. **`GUEST_DELIVERY`** (`ACCEPT.flags` bit 0) is set by the VMHost: `1` for profile 128 (`windows-x64`, [INSTALL_MESSAGES §7](INSTALL_MESSAGES.md#7-ввод-в-гостя-и-исполнитель)) **as soon as the route is implemented, whatever the install mode** (`ACCEPT` is sent once per connection, after `CONFIGURE`, and a `PREPARE_INSTALL` in the same session can change the mode; the installed system always has an xHCI). During an `unattended` installation run, which has no xHCI, the VMHost accepts the events and discards them (it counts the discarded ones); the bit is a statement about the route, not about that run; `0` for every other profile and for any `ACCEPT` sent before the profile is known. The bit is a statement about the route, not about the guest: `1` does not mean that a guest driver is enumerated or that a report was consumed (S8-44 is not started). Until the executor route is implemented the VMHost sends `0` for profile 128 as well.

`USAGE` retains v1 encoding for keyboard usages and button usages 1 through 3. Button usages 4 and 5 are invalid in v2 and are rejected by both sender and receiver. V1 retains its five-button behavior.

`MOTION` has a 32-byte payload and carries no relative mouse displacement:

| Offset | Size | Field | Meaning |
|---:|---:|---|---|
| 0 | 8 | `mode_epoch` | Mode-change epoch of the shown frame when `ABS_VALID=1`; otherwise `0` |
| 8 | 4 | `wheel` | Vertical wheel units, same sign and units as v1 |
| 12 | 4 | `pan` | Horizontal wheel units, same sign and units as v1 |
| 16 | 2 | `abs_x` | HID absolute X, `0…32767` |
| 18 | 2 | `abs_y` | HID absolute Y, `0…32767` |
| 20 | 4 | `flags` | Bit 0 `ABS_VALID`; other bits `0` |
| 24 | 8 | `reserved` | `0` |

If `ABS_VALID=0`, epoch and absolute coordinates are zero, and at least one wheel field is nonzero. If `ABS_VALID=1`, the position may be the only content of the message. V2 does not assign meaning to v1 `dx`, `dy`, width, or height fields. A v2 `MOTION` containing any other layout is malformed.

## 3. Pointer mapping

The device contract remains [XHCI_DEVICE.md §10.4](../../docs/specs/XHCI_DEVICE.md): absolute X/Y `0…32767`, three buttons, relative wheel. HID 1.11 distinguishes absolute and relative report fields in the report descriptor; it does not prescribe this host-window mapping. The coordinate mapping below is a project protocol decision.

For every pointer event, the host uses the current view bounds, current drawable size, current shown frame, and its mode epoch. All bounds must be finite and positive; dimensions must be nonzero and within the display transport limits. A stale, unavailable, or non-`SHOWING` frame yields no absolute position.

The full viewport is computed using the display presentation mode, then intersected with drawable bounds to determine whether the event lands on a visible image pixel. The intersection is only a visibility test: coordinates are normalized against the **full** viewport so a cropped image is never stretched to the drawable. Points outside view bounds, in letterbox margins, or outside the visible intersection produce no absolute position. A point on a view edge is clamped to the last physical drawable pixel on that edge.

AppKit view coordinates have a bottom-left origin. The host converts the event point to physical drawable pixel indices, with Y inverted into top-left drawable coordinates. For an axis with guest size `N`, full viewport origin `v`, full viewport length `L`, and physical pixel index `c`:

1. If `N=1`, guest pixel is `0`.
2. Else if `L=1`, guest pixel is `roundHalfUp((N−1)/2)`.
3. Else guest pixel is `roundHalfUp((c−v) × (N−1) / (L−1))`.
4. If `N=1`, HID value is `0`; otherwise `hid = roundHalfUp(guestPixel × 32767 / (N−1))`.

All operations use checked wide integer arithmetic. `roundHalfUp` is defined for nonnegative operands as `(numerator + denominator/2) / denominator` using integer division. The resulting coordinates must remain in `0…32767`.

## 4. Buttons, focus, and epochs

Before a button `DOWN`, the UI queues a v2 `MOTION` with `ABS_VALID=1` for the current shown position and epoch. If no current visible position exists, it does not queue the `DOWN`. A button `UP` is allowed without a current position, so it can release a held button after the pointer leaves the image. `FOCUS LOST` releases every pressed usage, including pointer buttons, and resets pointer remainders.

At VMHost receive and dequeue, the absolute epoch is checked against the current display mode. A stale absolute position is cleared; an otherwise empty motion is dropped. A mode change never rewrites an already queued position with new geometry.

## 5. Standards and design boundary

- USB-IF, [Device Class Definition for Human Interface Devices (HID), Version 1.11](https://www.usb.org/sites/default/files/hid1_11.pdf), §§5–6: report descriptors define field size, logical bounds, and absolute/relative field behavior. This is the basis for describing the device report, not for the AppKit-to-drawable transformation.
- Intel, [Extensible Host Controller Interface for USB (xHCI), Revision 1.2, May 2019](https://www.intel.com/content/dam/www/public/us/en/documents/technical-specifications/extensible-host-controler-interface-usb-xhci.pdf): cited only for the modeled xHCI device context; it does not specify this application transport or coordinate mapper.

No claim is made here that host events traverse `od-host` C ABI into xHCI, or that a guest OS receives pointer input. For profile 128 the executor route is specified in [EXECUTOR_CHANNELS_V1.md](EXECUTOR_CHANNELS_V1.md) and is not implemented; Windows has never run on the modeled xHCI ([ISSUE-808](../../docs/KNOWN_ISSUES.md#issue-808)).
