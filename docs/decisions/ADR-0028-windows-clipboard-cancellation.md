# ADR-0028 — Bounded clipboard pipe cancellation ownership

**Date:** 2026-12-02  
**Task:** S11-27 / ISSUE-731  
**Status:** chosen for offline implementation; Windows runtime and strict deadline unverified

## Decision

The Windows service remains the only COM2/ODAG agent. Its clipboard port and the separate interactive bridge each own one local named-pipe endpoint. A pipe timeout or stop must return a logical failure within the local two-second budget without freeing an outstanding `OVERLAPPED`, event, pipe handle, or I/O buffer. `CancelIoEx` requests cancellation but is not a completion signal.

Allocate a stable, heap-owned operation context and a single process-wide quarantine slot before starting any asynchronous pipe I/O. The context holds the pipe handle and every operation that may overlap on it, including read-ahead plus a concurrent write. On timeout/disconnect, invalidate the local protocol generation, request cancellation for all pending operations, and poll their completion without an unbounded wait. If every operation is terminal, close the pipe and free the context. Otherwise move the whole context to quarantine and return timeout/stopped; no further I/O, protocol delivery, or second pipe connection is allowed while that slot is occupied. The existing endpoint worker may poll completion nonblocking while the process runs and resume accepting a new connection only after all operations complete and the old pipe closes.

An unresolved context at service/bridge shutdown is deliberately retained in an immortal raw heap allocation until the own-process executable exits. Static smart pointers or containers whose destructors run during CRT shutdown are unsuitable: Windows still may access the `OVERLAPPED` and buffer. Every clipboard worker must exit and join before `SERVICE_STOPPED`; unresolved contexts are transferred to immortal storage before that status, with no subsequent polling, logging, callbacks, or endpoint/shared-state access. No detached cleanup worker runs after `SERVICE_STOPPED`, and no timeout path allocates a new worker or waits for cancellation. The quarantine capacity is one pipe context per process, with at most the endpoint's read-ahead and current transfer operations. Failure to reserve that capacity before I/O prevents the clipboard endpoint from starting. This is a fail-closed availability tradeoff: one cancellation that never completes disables clipboard until process restart, while time, shutdown, and file handling in the service continue.

The two-second bound is on the caller's logical result and stop path, subject to normal Win32 call entry/return and scheduler delays; it does not promise that a peer observes physical pipe closure within two seconds. A late successful completion of quarantined I/O is discarded. Clipboard UI calls remain synchronous on the bridge's UI thread; a blocked call and an already-started SET side effect after detach are separate open parts of ISSUE-731. The ordinary production service must not advertise `CLIPBOARD` until the complete endpoint ownership, bridge behavior, installer, and guest checks are verified. An explicit test-only build may advertise it to collect those guest checks after confirming the installed bridge deployment, without changing production behavior.

## Reason and rejected alternative

`CancelIoEx` does not wait and does not guarantee immediate cancellation. Freeing or reusing a pending `OVERLAPPED` before completion is unsafe. Waiting with `GetOverlappedResult(..., TRUE)` preserves memory safety but has no strict time bound. A detached cleanup thread would leave service work after `SERVICE_STOPPED`; the service lifecycle requires cleanup before that status. Quarantine preserves memory safety and caps retained resources without enlarging the privileged service process into a second IPC service.

## Verification gates

1. Unit or fault-injection checks demonstrate a pending operation whose cancellation completion is delayed: caller returns by deadline, context remains valid, one-slot admission blocks a new pipe, late completion is discarded, and eventual completion permits reconnect. Exercise read-ahead plus write simultaneously and `ERROR_NOT_FOUND` races.
2. Strict MinGW-w64 cross-build and independent code/security review cover both server and bridge client. No broad capability claim follows from compile-only evidence.
3. In Windows guest, test stop, timeout, disconnect, active-console switch, delayed rendering, service restart, and malformed/zero-length pipe records. The owner deferred these guest checks; until they run, ISSUE-731 and S11-27 acceptance remain open.

## Offline context ownership evidence (2026-12-02)

The unchanged server and client context definitions are shared in a private header. A native macOS test compiles those real contexts, the real read-ahead and quarantine slot with test-only Win32 fakes. For each context it exercises simultaneous pending read and write, delayed completion after successful `CancelIoEx` or `ERROR_NOT_FOUND`, both completion orders, admission refusal until both are terminal, retained buffer access, late successful read disposal and exactly-once closure (server disconnect only). It detects blocking `GetOverlappedResult(TRUE)` in these paths. The test passes with ASan/UBSan. Strict ordinary and `--clipboard-test` MinGW cross-builds pass sequentially. This is context-level fault injection, not a public endpoint timeout, authentication, session, Win32 runtime or guest test; the first verification gate remains open for deadline and endpoint behavior. Independent Sol/high review passed with no open P1/P2/P3 findings.

## Offline public endpoint evidence (2026-12-03)

[Native fault injection](../../guest/windows/tests/clipboard_pipe_endpoint_test.cpp) compiles the unchanged server and client as separate translation units against scripted test-only Win32 calls. It exercises the two-second server connect/write requested wait cap, client busy retries in slices of at most 50 ms, PID and service-state mismatch, simultaneous pending read/write with both cancellation outcomes and completion orders, quarantine and late read disposal, exactly-once close and server-only disconnect. Both endpoints reject zero-length records with synchronous and asynchronous completions; valid and `ERROR_MORE_DATA` controls are included. Client timeout is followed by an explicit caller close. All completion polls assert `FALSE` and the retained buffers are accessed under ASan/UBSan. The slots drain between cases. Strict ordinary and test-only MinGW builds also pass. These scripted calls do not establish real Win32 deadlines, SCM, DACL, Session 0, UI, or guest behavior; ISSUE-731 and ISSUE-732 remain open.

## Sources

- [CancelIoEx completion and lifetime requirements](https://learn.microsoft.com/en-us/windows/win32/api/ioapiset/nf-ioapiset-cancelioex)
- [Windows I/O cancellation considerations](https://learn.microsoft.com/en-us/windows/win32/fileio/canceling-pending-i-o-operations)
- [Overlapped named-pipe operations](https://learn.microsoft.com/en-us/windows/win32/ipc/named-pipe-server-using-overlapped-i-o)
- [Service status lifecycle](https://learn.microsoft.com/en-us/windows/win32/api/winsvc/nf-winsvc-setservicestatus)


## Offline UI-operation quarantine (2026-12-03)

The interactive bridge holds one shared-lock-protected UI lease for every synchronous clipboard read, write and snapshot; callbacks re-entering while held are declined. Detach invalidates the protocol immediately without clearing the lease. The existing pipe worker polls admission in stop-aware 25 ms waits and does not connect while the lease remains held. Once the call returns its old epoch result, ACK and notification are discarded, the lease is released, and a newly established session requests its own snapshot. No shared lock is held across a clipboard API call. A SET admitted before detach may enter or complete the clipboard call after detach and still mutate the clipboard: its physical outcome is indeterminate, and no two-second physical stop is claimed.

The portable fake clipboard exercises the production UI dispatcher and admission predicate, including reentrant callbacks, detach during notification read, SET and snapshot, success and failure, stale result rejection, fresh snapshot, queued SET expiry and stop observation while held. It does not execute the actual Windows message loop or prove timing/cancellation of Win32 APIs. See ISSUE-731; Windows verification remains deferred.
