# ADR-0027 — Host source for Windows file drop

**Status:** accepted for the S11-25 host implementation boundary on 2026-12-02; transfer behavior and performance remain unaccepted until the host path and Windows guest are tested.

**Follow-up:** [ADR-0029](ADR-0029-file-transfer-control-events.md) extends the former reserved-zero field with opt-in host status/cancellation while retaining the eight-byte request, descriptor source and preparation rules below. References below to the original reserved-zero wire boundary describe this decision's initial scope; current encoding is normative in Control v2 §8.

## Context

Control v2 `ATTACH_RESOURCE` already carries one read-only `drop_file` descriptor in an eight-byte request. Its reserved bytes must be zero, and the accepted wire format has no filename. ODAG v1 requires the host to supply a safe basename with `FILE_OFFER`, while the guest chooses the destination directory and reports its final collision-resolved name. The app has the drop URL; VMHost receives the open descriptor, not that URL.

## Decision

- Keep the accepted eight-byte control v2 request and pass file content only by its descriptor. Do not add a path, filename, or file bytes to control v2 for this task.
- VMHost validates the received descriptor as a read-only regular file. It may use macOS `fcntl(F_GETPATH)` with a `MAXPATHLEN` buffer to obtain a **name hint** from that descriptor. It treats the returned bytes as untrusted, checks bounded NUL termination, extracts only the last component, strictly decodes UTF-8 and validates the ODAG v1 byte-length/name rule. It never reopens, logs or persists the returned path. If the call fails or the name is invalid, it uses one stable, safe `Dropped File <request-id>` basename for that transfer. Exact preservation of the name or extension seen at drop time is not promised.
- VMHost prepares a bounded immutable in-memory copy, at most 16 MiB, off the control service loop before `FILE_OFFER`. Read from offset zero with `pread`; handle interruption, short reads, errors, growth and truncation. The offered size and CRC are computed from the completed bytes. This copy is not an atomic filesystem snapshot: concurrent writes during preparation can produce mixed content. The app must not treat `ATTACH_RESOURCE` acknowledgement as delivery to the guest.
- A queued `drop_file` descriptor is closed on cancellation, agent loss or control-connection teardown. Once preparation starts, the worker exclusively owns the FD and closes it after reading or failure; cancellation cannot close an FD still used by `pread`, so release can be delayed until blocking I/O returns or the process exits. A completed immutable copy no longer retains the source FD. One transfer uses one ODAG `transfer_id`; the eventual control result must distinguish queue acceptance from the guest's `FILE_RESULT` and expose the final guest name. Guest → host file transfer is outside v1.

## Why

The existing descriptor identifies the content even if its directory entry changes. A path hint is sufficient for the current plan, which does not promise exact drop-time spelling. Extending `ATTACH_RESOURCE` would change accepted control v2 bytes; adding a second metadata message would add state and compatibility work without a required behavior. Copying before transfer bounds memory and keeps ODAG retransmission and CRC tied to the same bytes. Preparing that copy away from the control service loop keeps slow file I/O from blocking VM commands.

## Verification and remaining work

This decision was checked against [control v2 §8](../../protocols/control/CONTROL_PROTOCOL_V2.md#8-attach_resource), [ODAG v1 §5.6](../../protocols/guest/AGENT_PROTOCOL_V1.md#56-передача-файлов-поля-и-лимиты-v1-реализация--s11-25), the [S11-25 plan](../plans/STAGE_11.md#s11-25-drag-and-drop-файлов-контракт-и-host-часть), and the local macOS `fcntl(2)` manual (`F_GETPATH` requires a buffer of at least `MAXPATHLEN`). An independent architecture review confirmed the wire boundary and identified the content-consistency and responsiveness qualifications above. The control descriptor-lifetime rule, actual asynchronous preparation, UI progress/cancel flow, 1 MiB protocol smoke, COM2 throughput measurement and Windows guest behavior still require implementation or verification; this ADR is not acceptance of S11-25.
