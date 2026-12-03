# Windows agent clipboard pipe, version 1

**Status:** S11-27 design for the Windows service and its interactive-session bridge. Portable record codec/session state and isolated Win32 pipe transports/bridge executable are implemented and cross-built; production service wiring, installation/runtime validation, strict deadline and guest validation remain open; an explicit test-only service build wires the port for later validation. This local IPC is distinct from [ODAG v1](AGENT_PROTOCOL_V1.md) on COM2. No message on this pipe can request time changes, shutdown, file writes, or a serial operation.

## Endpoints and trust boundary

The Session 0 service creates one `\\.\pipe\OpenDesktopAgentClipboardV1` instance with `PIPE_REJECT_REMOTE_CLIENTS`, message mode, `FILE_FLAG_FIRST_PIPE_INSTANCE`, and an explicit DACL granting the service and interactive users only the access each needs. The bridge starts as the logged-on user's unelevated process and opens the pipe with `SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION`, preventing the server from gaining an impersonation-level token. **Before sending READY or any clipboard content**, the bridge requires `GetNamedPipeServerProcessId` to match the `SERVICE_RUNNING` process ID returned by `QueryServiceStatusEx` for the installed `OpenDesktopGuestAgent` service; the installer grants the bridge account `SERVICE_QUERY_STATUS`. A missing/mismatched/stopping service closes the pipe. This rejects an unprivileged server that squats the fixed pipe name while the service is stopped. After connection and before every clipboard delivery, the service obtains `GetNamedPipeClientSessionId` and requires it to equal `WTSGetActiveConsoleSessionId()`; `0xFFFFFFFF`, an API failure, or a changed session disconnects the client and discards pending clipboard work. The service does not impersonate a client. Only one bridge is active. Other sessions, including RDP-only sessions in v1, cannot bind to the service.

The bridge uses a real hidden window in its session, registers for `WM_CLIPBOARDUPDATE`, and uses `CF_UNICODETEXT`. It owns the window passed to `OpenClipboard` before `EmptyClipboard`/`SetClipboardData`; clipboard access is always paired with `CloseClipboard`. The service never calls Win32 clipboard APIs. The executable and task registration must be protected from modification by an unprivileged user. The bridge is registered for the selected user at logon and runs without elevation; service installation remains an administrator operation.

## Framing

Each pipe message is one complete message-mode record. Integers are unsigned little-endian. The 16-byte header is `magic[4] = "ODCB"`, `version:u16 = 1`, `type:u16`, `seq:u32 != 0`, `payload_length:u32`. The record contains exactly `16 + payload_length` bytes. `payload_length <= 60 008`, so the largest record is 60 024 bytes. A read yielding `ERROR_MORE_DATA`, short or extra bytes, invalid header, unsupported version/type, or oversized payload closes the connection; neither endpoint attempts byte-stream resynchronization. A new connection starts a new local session and clears local pending messages and local sequence counters. The service retains its last host-origin text echo marker across a bridge reconnect until a distinct clipboard value or a new ODAG host session clears it. Pipe closure is not a VM shutdown or a COM2 disconnect.

| Type | Direction | Payload | Reply |
|---:|---|---|---|
| 1 `READY` | bridge → service | empty | type 2, same seq, empty; service sends it only after client-session validation |
| 2 `READY_ACK` | service → bridge | empty | none |
| 3 `SET` | service → bridge | `generation:u32 >= 1`, `text_len:u32`, `text[text_len]` | type 4 `SET_ACK`, same seq |
| 4 `SET_ACK` | bridge → service | `generation:u32`, `status:u16`, `reserved:u16 = 0` | none |
| 5 `CHANGED` | bridge → service | same payload as `SET` | type 6 `CHANGED_ACK`, same seq |
| 6 `CHANGED_ACK` | service → bridge | same payload as `SET_ACK` | none |

`text_len` is `0..60 000`; text is valid UTF-8 without NUL, normalized to LF line endings on the pipe. The bridge converts LF to Windows CRLF when writing `CF_UNICODETEXT` and CRLF to LF when reading it. Invalid text is refused with status 3. Status values mirror ODAG `CLIPBOARD_ACK`: 0 accepted, 1 disabled/no authenticated active bridge or host permission, 2 too large, 3 invalid text, 4 clipboard or pipe error. `CHANGED_ACK status 0` means accepted into the service's bounded outgoing queue, not confirmed by VMHost. The service separately tracks the ODAG acknowledgement.

Each side allocates its own `seq` counter starting at 1, increments for each new `READY`, `SET`, or `CHANGED` request and wraps from `0xFFFFFFFF` to 1. An ACK repeats the request's seq and generation; `READY_ACK` repeats `READY`'s seq. `READY` must be the first bridge message; no other operation is valid until `READY_ACK`. A mismatched ACK, repeated or out-of-order request seq, wrong direction, or unexpected response closes the connection. There is no retransmission on one pipe connection. A disconnected sender starts a new connection with new local state; it never reuses an unconfirmed local operation as though it had succeeded. All reads and writes have finite deadlines and are cancelled at disconnect.

`READY` and `READY_ACK` have length 0. `SET` and `CHANGED` have length exactly `8 + text_len`; `generation` is nonzero. `SET_ACK` and `CHANGED_ACK` have length exactly 8, nonzero generation, status in `0..4`, and zero reserved. Their `seq` and generation must match the single outstanding request of that direction. Invalid magic/version/type/direction, invalid field ranges, nonzero reserved, malformed length, or an unexpected ACK closes the connection. A structurally valid text request with invalid UTF-8 or NUL receives status 3 without touching the clipboard. A decoded oversized text request receives status 2; a record exceeding the framing maximum closes the connection before decoding.

There is at most one unacknowledged `SET` and one unacknowledged `CHANGED` per connection. New local clipboard content while a `CHANGED` is outstanding replaces the queued text; after its ACK the latest queued text is sent. A `SET` from VMHost stores its generation and text as an echo marker; the bridge suppresses the resulting `WM_CLIPBOARDUPDATE`, and the service suppresses an exact echo if the event still crosses the pipe. An intervening distinct clipboard value clears the marker. Clipboard content is never logged. An unanswered local request expires logically after 2 seconds (initial hypothesis pending Windows measurement): its pending local text is discarded, no later completion is delivered, and the endpoint requests cancellation. If cancellation completion is still pending, the pipe handle and I/O storage remain quarantined until safe to close; the peer may observe physical closure later. No new connection is admitted while this one remains quarantined. After a new `READY_ACK`, the bridge reads the then-current valid clipboard text and sends it as a fresh `CHANGED`; the service compares it to its retained host-origin marker and ACKs without forwarding an exact echo. An ODAG `CLIPBOARD_SET` awaiting the timed-out local `SET_ACK` receives status 4.

## Capability and compatibility

The service offers ODAG `CLIPBOARD` in `HELLO` only when this bridge component is installed. Bridge attach/detach does not renegotiate `HELLO`, so file and shutdown operations are not reset by user logon. While no authenticated active bridge exists, incoming ODAG `CLIPBOARD_SET` gets `CLIPBOARD_ACK status 1` and no guest-origin text is sent. The host may independently disable clipboard in `CAPABILITIES.enabled_bits`. A changed local pipe format requires a new pipe version and explicit compatibility decision; it does not change ODAG v1.

## Sources

- [CreateNamedPipeW and pipe security](https://learn.microsoft.com/en-us/windows/win32/api/namedpipeapi/nf-namedpipeapi-createnamedpipew)
- [GetNamedPipeClientSessionId](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-getnamedpipeclientsessionid)
- [GetNamedPipeServerProcessId](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-getnamedpipeserverprocessid)
- [QueryServiceStatusEx](https://learn.microsoft.com/en-us/windows/win32/api/winsvc/nf-winsvc-queryservicestatusex)
- [CreateFileW client SQOS flags](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-createfilew)
- [AddClipboardFormatListener](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-addclipboardformatlistener)
- [OpenClipboard](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-openclipboard)
- [SetClipboardData](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setclipboarddata)
