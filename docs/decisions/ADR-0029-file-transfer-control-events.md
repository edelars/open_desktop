# ADR-0029 — Opt-in host file-transfer status in Control v2

**Status:** selected for the S11-25 host implementation on 2026-12-02; independent implementation review and runtime acceptance are reported separately in the stage report. This ADR does not accept S11-25 or Windows guest behavior.

## Context

[ADR-0027](ADR-0027-file-drop-source.md) establishes descriptor ownership, best-effort source basename and bounded preparation outside the control loop. An attach acknowledgement admits a descriptor to that queue; it cannot tell the app that preparation failed or that the guest saved a file. The UI needs progress, a final guest basename and cancellation, while the original Control v2 client must continue to work with the updated host.

The established Control v2 contract treats unknown message kinds and nonzero reserved fields as fatal errors. Adding unconditional events would break an existing client, and retaining the header version alone cannot establish bidirectional compatibility. File contents and host paths must stay outside the control stream.

## Decision

- Keep header version `2`, with an explicit **asymmetric compatibility** decision. The old client works with the new VMHost because its eight-byte `ATTACH_RESOURCE` has zero options and receives no new file events. A client that uses this extension requires the paired updated VMHost from the same bundle. New-client to old-host interoperability is not promised; no feature negotiation, speculative probe, fallback or automatic retry is introduced.
- Reinterpret only the former four-byte reserved field of `ATTACH_RESOURCE` as role-specific options. Bit 0 opts `drop_file` into progress and one terminal outcome. Zero keeps legacy behavior; unknown bits and options on other roles are semantic `invalid_resource` errors. Keep the payload at eight bytes and transfer the resource by one descriptor.
- Add a distinct cancellation request and a status event keyed by the original attach Request ID in its payload. The event header uses Request ID zero, separating asynchronous transfer lifetime from the already completed attach request. The attach ACK is ordered before every event for that transfer and means queue admission only. Only a successful ODAG `FILE_RESULT` allows a `saved` outcome and final guest basename.
- Keep exactly one chosen terminal outcome per opted-in transfer. The first processed outcome wins, including an already captured guest result before cancellation or agent-session loss. Cancel ACK means the command was processed; a terminal event carries the outcome. Cancellation cannot prove that no guest copy was published.
- Bound the complete outstanding transfer population to eight credits, including legacy requests. Opted-in credits remain occupied until the terminal event is encoded into the bounded control output buffer; legacy credits remain occupied until actual completion. Coalesce progress, preserve partially written frames and never add progress after selecting a terminal outcome. A blocked cancelled worker retains exclusive FD ownership and its worker slot until I/O returns, independently of terminal publication.
- On agent loss or a new accepted guest HELLO, interrupt old transfers unless their terminal result was already captured. Preserve epoch checks for worker completion. STOP/EOF/process exit may omit events; the client locally marks unresolved transfers interrupted and does not retry them. Results are not durable and are not recovered after reconnect.

The sole normative encoding, status enumeration, validation and sequencing rules are in [Control v2 §8](../../protocols/control/CONTROL_PROTOCOL_V2.md#8-attach_resource). This ADR does not duplicate their byte layouts. It extends the reserved-zero assumption of ADR-0027 without changing its FD source/name/preparation decision. The guest ODAG wire format and guest implementation remain outside this host change.

## Why

Opt-in prevents an old client from receiving a kind it cannot parse. Paired client/helper distribution provides an explicit compatibility boundary without inventing negotiation for one consumer. Attach and cancel retain ordinary replay semantics; transfer state provides the asynchronous result independently of the 64-entry completed-request ring. Bounded credits cover prepared data and pending outcomes, so closing an FD cannot accidentally permit unbounded result retention under output backpressure.

The architecture remains application → VMHost control, VMHost → guest-agent ODAG; the app does not inspect guest transport or file contents. File-size/chunk limits are existing correctness bounds, not measured throughput claims. No performance improvement or final COM2 tuning is asserted.

## Verification and remaining work

Review must check exact codec validation, old-client zero-option behavior, ACK/event ordering, one terminal outcome, cancellation races, blocked worker ownership, epoch changes, bounded output under a slow reader and preservation of partial writes. The [S11-25 report](../reports/STAGE_11_REPORT.md#s11-25-drag-and-drop-файлов-контракт-и-host-часть) records actual checks and review results; documenting this contract alone is not their evidence. UI interaction, real COM2 throughput and Windows guest runtime remain separate acceptance work. Guest tests are deferred for this host-only slice.
