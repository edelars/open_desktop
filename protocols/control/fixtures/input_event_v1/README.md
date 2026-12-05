# Reference records of `od_input_event_v1`

One file per kind of event: the 64 bytes of the record that the VMHost writes into the input pipe of the executor
(`protocols/control/EXECUTOR_CHANNELS_V1.md` section 2.2) and that `od-host` hands to the adapter of the board
(`docs/specs/INPUT_HOST_ABI_V1.md` sections 3.1 and 4). Both sides check their own bytes against these files, so that
the Swift encoder (`apps/vmhost/Sources/InputEventEncoderV1.swift`) and the Rust decoder agree without
either one comparing with its own constants.

File format: text. Lines that start with `#` are comments (the first one says which event the file holds). The other lines are
hexadecimal bytes separated by spaces; whitespace is not significant; the file holds exactly 64 bytes.

Layout (little-endian, `od_input_event_v1`, 64 bytes; the ABI version is `0x00010000`):

| Offset | Size | Field |
|---:|---:|---|
| 0 | 4 | `abi_version` = `0x00010000` |
| 4 | 4 | `struct_size` = 64 |
| 8 | 4 | `kind`: 1 key, 2 pointer motion, 3 button, 4 focus lost |
| 12 | 4 | `flags`: bit 0 of a pointer motion = `abs_x`, `abs_y` and `mode_epoch` are valid |
| 16 | 8 | `mode_epoch` (of the absolute position; of the position a button press refers to; otherwise 0) |
| 24 | 2 | `usage_page` (key: 0x07, button: 0x09) |
| 26 | 2 | `usage` |
| 28 | 4 | `value` (1 pressed, 0 released) |
| 32 | 2 | `abs_x` (0..32767) |
| 34 | 2 | `abs_y` (0..32767) |
| 36 | 4 | `wheel` (signed) |
| 40 | 4 | `pan` (always 0: PAN is refused before the record is made) |
| 44 | 20 | reserved, zero |

The set: `key-down-a`, `key-up-a`, `pointer-motion-absolute`, `pointer-motion-absolute-max`, `pointer-motion-wheel`,
`pointer-motion-wheel-negative`, `button-down-left`, `button-up-left`, `focus-lost`. The bytes were produced with Python
`struct.pack("<IIIIQHHIHHii20x", ...)`, independently of the Swift and Rust code.

The Swift side: `WindowsExecutorXCTests.testEncoderMatchesTheSharedReferenceRecords`. The Rust side (the decoder of `od-host`, the adapter
`input_adapter.rs`) is to read the same files and check that every record is accepted and means what the file's comment says.
