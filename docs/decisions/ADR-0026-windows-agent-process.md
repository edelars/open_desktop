# ADR-0026 — Windows agent service and interactive clipboard bridge

**Date:** 2026-12-02
**Task:** S11-27
**Status:** chosen for offline implementation; guest validation pending

## Decision

The Windows agent is an automatic-start, own-process Windows service. Its C++20 userspace service owns `\\.\COM2` exclusively, the ODAG v1 session, time setting, non-forced shutdown, and the configured guest file inbox. It runs in Session 0, independent of interactive logon. Installation requires an administrator. The initial service account is LocalSystem, with the service's required-privileges list restricted to `SeSystemtimePrivilege` and `SeShutdownPrivilege` (plus the Windows-retained `SeChangeNotifyPrivilege`) and a dedicated service SID. This privilege list does **not** limit LocalSystem's ordinary access to objects; binary/configuration and inbox ACLs still need hardening. The service does not execute received files or use host-supplied paths.

Clipboard access requires a small, separate per-user bridge in the active interactive console session. The bridge is started at user logon with a least-privilege interactive token, owns a hidden window and that session's clipboard, and exchanges bounded text messages with the service over a local-only named pipe. It never opens COM2, sets time, or requests shutdown. The pipe rejects remote clients, has an explicit DACL, and accepts a client only when the kernel-reported client session ID equals `WTSGetActiveConsoleSessionId()`; the service does not impersonate the client or grant the pipe any privileged operation. Session switching invalidates the bridge and its pending clipboard work. The local IPC framing and maximum length are specified in [WINDOWS_AGENT_CLIPBOARD_PIPE_V1](../../protocols/guest/WINDOWS_AGENT_CLIPBOARD_PIPE_V1.md); implementation and tests are required before enabling sync. The bridge is a component of the Windows service deployment, not a replacement for the service.

The offline installer places the bridge EXE beside the service binary in a protected Program Files directory and records its quoted absolute path in the 64-bit `HKLM\Software\Microsoft\Windows\CurrentVersion\Run` key. This machine-wide Run value starts the bridge in the interactive user's context at logon, without making it a second service or granting it the service token. The Run command is limited to 260 characters. Windows does not guarantee prompt execution of Run entries, so bridge availability is treated as dynamic; the service keeps `CLIPBOARD` negotiation stable and returns the unavailable status until an authenticated active-console bridge connects. The installer refuses an existing Run value and does not enable the service until the bridge deployment entry is written. Installation remains offline until validated in Windows.

The service advertises `CLIPBOARD` in `HELLO` only when the bridge component is installed as part of this deployment, regardless of whether a user is currently logged on. That is a static implementation capability, not a claim that a bridge is connected. With no authenticated active bridge, incoming `CLIPBOARD_SET` receives `CLIPBOARD_ACK status 1` and outgoing changes are suppressed. Attach/detach never mutates the negotiated bits or sends a new `HELLO`, so an active file transfer or shutdown is not aborted for a session switch. Installing/removing the bridge requires a service restart and normal new `HELLO` negotiation. The host can still disable clipboard with its `enabled_bits`.

Until guest validation, the ordinary service build keeps clipboard disabled. An explicitly named test-only service build may construct the clipboard port for future Windows validation only after a startup check finds a non-directory, non-reparse file at the fixed Program Files bridge EXE path and the exact machine-wide 64-bit Run command installed for it. This test-only marker does not independently verify ancestor ACLs or prove that the installer ran; those checks remain part of Windows deployment validation. Missing or mismatched deployment leaves clipboard disabled without changing COM2, time, shutdown, or file capabilities. This test build is an opt-in validation artifact; it does not imply production readiness or relax the service/bridge process boundary.

The v1 file inbox is the fixed `OpenDesktop\AgentInbox` directory under `FOLDERID_ProgramData`, resolved by the service with `SHGetKnownFolderPath`. The installer creates it before starting the service and protects the directory and its `OpenDesktop` ancestor against writes by ordinary users; the service must fail closed on a missing or unsafe inbox and must never create directories from a host request. Users may read received files from the inbox but cannot create, replace, rename, or delete entries there. The service's file capability is static for one process lifetime and is advertised only when the inbox is ready at startup. Installation or ACL changes require a service restart and a new `HELLO` negotiation.

At startup the service tests whether its token can enable each required privilege. It advertises `TIME_SET` and `SHUTDOWN` only for privileges actually present; successful `AdjustTokenPrivileges` must be followed by `GetLastError() == ERROR_SUCCESS`. Unexpected privilege loss returns the protocol's refusal status. `InitiateSystemShutdownExW` is called for local shutdown with `bForceAppsClosed = FALSE`. A successful API return sends `SHUTDOWN_ACK`, but it does not justify `SHUTDOWN_DONE`: Windows shutdown is asynchronous and can be cancelled. On `SERVICE_CONTROL_SHUTDOWN`, the control handler signals the serial worker and returns promptly; the worker sends `DONE` with a bounded write before the service reports stopped. If that late notification or write fails, the host times out; it must not infer clean guest storage solely from `DONE`.

## Reason

The owner specified a Windows service for S11-27. A service runs in Session 0 and can keep COM2 and control operations available before logon. Session 0 is separate from the interactive clipboard, so a per-user bridge is necessary for that feature. The service owns all host-facing protocol state and privileged operations; the bridge has no privileged host-facing role. This division follows the existing Windows agent userspace boundary in [ARCHITECTURE](../ARCHITECTURE.md) and the v1 capability rules in [AGENT_PROTOCOL_V1](../../protocols/guest/AGENT_PROTOCOL_V1.md).

## Limits and review points

- The user's 2026-12-02 instruction authorizes offline S11-27 implementation before S8-25 and defers checks inside the guest. The task remains unaccepted until the service, bridge, S11-22/24/25 flows, COM2 behavior, and agent log are checked in the project's Windows VM.
- LocalSystem is a broad account even after SCM privilege filtering. The service SID is an ACL identity, not a confinement boundary. Strict binary/configuration and inbox ACLs, a bounded parser, and the restricted-purpose pipe are required before deployment; a later dedicated account may further reduce access after guest validation.
- An active console session is the v1 clipboard target. Multi-user, RDP, and fast user switching need an explicit tested policy before acceptance. No active bridge yields clipboard status 1, while time/shutdown/file operations remain service-owned.
- A late `DONE` still precedes possible final filesystem writes. Host VM stop and persistent-storage semantics require a separate lifecycle decision and real guest test; synthetic S11-23 messages do not prove them.
- The Windows inbox serial driver's behavior with the project's 16450 COM2 and IRQ3 remains unverified (ADR-0007).
- Neither clipboard text nor received file contents may appear in diagnostics.

## Architecture review

Independent `gpt-6.1-sol/high` review on 2026-12-02 passed after two corrections: LocalSystem's remaining object authority is explicit, and the `CLIPBOARD` support bit is stable across bridge attachment. The review also confirmed `SERVICE_CONTROL_SHUTDOWN` as a defensible late `DONE` boundary, conditional on a pending host request and ordered `ACK`, while persistent-storage shutdown remains unaccepted without a host lifecycle fix and guest evidence.

The fixed ProgramData inbox addition passed a separate `gpt-6.1-sol/high` architecture review on 2026-12-02. Implementation must check existing inbox and ancestor directories, ownership, write/delete/ACL-changing access, and reparse points before enabling `FILE_DROP`. `Win32FileSink::ready()` alone checks only the final directory's attributes and is not an ACL or ancestor check. Received files must inherit user read access; Windows deployment and runtime validation remain pending.

## Sources

- [Windows service Session 0](https://learn.microsoft.com/en-us/windows/win32/api/wtsapi32/nf-wtsapi32-wtsqueryusertoken)
- [Run key logon behavior and command limit](https://learn.microsoft.com/en-us/windows/win32/setupapi/run-and-runonce-registry-keys)
- [Explicit 64-bit registry view](https://learn.microsoft.com/en-us/dotnet/api/microsoft.win32.registryview?view=netframework-4.8)
- [Windows service control handler and shutdown limits](https://learn.microsoft.com/en-us/windows/win32/api/winsvc/nc-winsvc-lphandler_function_ex)
- [Service required privilege list](https://learn.microsoft.com/en-us/windows/win32/api/winsvc/ns-winsvc-service_required_privileges_infoa)
- [Service SID](https://learn.microsoft.com/en-us/windows/win32/api/winsvc/ns-winsvc-service_sid_info)
- [InitiateSystemShutdownExW asynchronous semantics](https://learn.microsoft.com/en-us/windows/win32/api/winreg/nf-winreg-initiatesystemshutdownexw)
- [Named-pipe client session ID](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-getnamedpipeclientsessionid)
- [OpenClipboard ownership](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-openclipboard)
- [ProgramData known-folder path](https://learn.microsoft.com/en-us/windows/win32/api/shlobj_core/nf-shlobj_core-shgetknownfolderpath)
