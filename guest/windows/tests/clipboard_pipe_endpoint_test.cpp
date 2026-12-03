// Host-only fault injection against the public endpoints, compiled as separate TUs.
#include "../agent/src/win32_clipboard_pipe_server.h"
#include "../agent/src/win32_clipboard_pipe_client.h"
#include <sddl.h>
#include <algorithm>
#include <cassert>
#include <cstdint>
#include <vector>

namespace {
HANDLE h(std::intptr_t n) { return reinterpret_cast<HANDLE>(n); }
const HANDLE stop = h(1), pipe_handle = h(2), manager = h(3), service = h(4), descriptor = h(5);
DWORD error_code, wait_duration, wait_result;
int next_event, event_closes, pipe_closes, disconnects, cancellations, creates, busy_left;
ULONGLONG ticks;
bool cancel_not_found, connect_pending, read_pending, write_pending, read_done, write_done, complete_read_on_wait;
DWORD read_error, pid, service_pid, service_state;
OVERLAPPED *read_op, *write_op;
std::uint8_t* retained_read;
const std::uint8_t* retained_write;
DWORD retained_write_size;
std::vector<std::uint8_t> input;
void reset() {
    error_code = wait_duration = 0; wait_result = WAIT_TIMEOUT;
    next_event = 10; event_closes = pipe_closes = disconnects = cancellations = creates = busy_left = 0;
    ticks = 0; cancel_not_found = connect_pending = read_pending = write_pending = read_done = write_done = complete_read_on_wait = false;
    read_error = 0; pid = service_pid = 42; service_state = SERVICE_RUNNING;
    read_op = write_op = nullptr; retained_read = nullptr; retained_write = nullptr; retained_write_size = 0; input.clear();
}
void valid_input(clipboard_pipe_v1::Side side) {
    using namespace clipboard_pipe_v1;
    input = encode({side == Side::bridge ? Type::ready : Type::ready_ack, 1, 0, 0, {}}, side);
    assert(!input.empty());
}
}
HANDLE CreateEventW(void*, BOOL, BOOL, const wchar_t*) { return h(next_event++); }
BOOL ResetEvent(HANDLE e) { assert(reinterpret_cast<std::intptr_t>(e) >= 10); return TRUE; }
DWORD GetLastError() { return error_code; }
DWORD WaitForSingleObject(HANDLE e, DWORD timeout) { assert(e == stop && timeout == 0); return WAIT_TIMEOUT; }
DWORD WaitForMultipleObjects(DWORD n, const HANDLE* e, BOOL all, DWORD timeout) {
    assert(n == 2 && e[0] == stop && e[1] && !all); wait_duration = timeout; if (complete_read_on_wait) read_done = true; return wait_result;
}
DWORD WTSGetActiveConsoleSessionId() { return 7; }
BOOL GetNamedPipeClientSessionId(HANDLE p, DWORD* s) { assert(p == pipe_handle); *s = 7; return TRUE; }
BOOL ConvertStringSecurityDescriptorToSecurityDescriptorW(const wchar_t*, DWORD revision, PSECURITY_DESCRIPTOR* out, DWORD*) { assert(revision == SDDL_REVISION_1); *out = descriptor; return TRUE; }
void* LocalFree(void* p) { assert(p == descriptor); return nullptr; }
HANDLE CreateNamedPipeW(const wchar_t*, DWORD, DWORD, DWORD count, DWORD, DWORD, DWORD, SECURITY_ATTRIBUTES* a) { assert(count == 1 && a->lpSecurityDescriptor == descriptor); ++creates; return pipe_handle; }
BOOL ConnectNamedPipe(HANDLE p, OVERLAPPED* op) { assert(p == pipe_handle); if (!connect_pending) return TRUE; write_op = op; error_code = ERROR_IO_PENDING; return FALSE; }
HANDLE CreateFileW(const wchar_t*, DWORD, DWORD, void*, DWORD, DWORD, HANDLE) { ++creates; if (busy_left) { --busy_left; error_code = ERROR_PIPE_BUSY; return INVALID_HANDLE_VALUE; } return pipe_handle; }
ULONGLONG GetTickCount64() { return ticks; }
BOOL WaitNamedPipeW(const wchar_t*, DWORD ms) { assert(ms > 0 && ms <= 50); ticks += ms; error_code = ERROR_SEM_TIMEOUT; return FALSE; }
BOOL GetNamedPipeServerProcessId(HANDLE p, ULONG* out) { assert(p == pipe_handle); *out = pid; return TRUE; }
SC_HANDLE OpenSCManagerW(const wchar_t*, const wchar_t*, DWORD) { return manager; }
SC_HANDLE OpenServiceW(SC_HANDLE m, const wchar_t*, DWORD) { assert(m == manager); return service; }
BOOL QueryServiceStatusEx(SC_HANDLE s, DWORD, BYTE* out, DWORD size, DWORD*) { assert(s == service && size == sizeof(SERVICE_STATUS_PROCESS)); auto* st = reinterpret_cast<SERVICE_STATUS_PROCESS*>(out); st->dwCurrentState = service_state; st->dwProcessId = service_pid; return TRUE; }
BOOL CloseServiceHandle(SC_HANDLE s) { assert(s == service || s == manager); return TRUE; }
BOOL SetNamedPipeHandleState(HANDLE p, DWORD* mode, DWORD*, DWORD*) { assert(p == pipe_handle && *mode == PIPE_READMODE_MESSAGE); return TRUE; }
BOOL ReadFile(HANDLE p, void* b, DWORD cap, DWORD* transferred, OVERLAPPED* op) {
    assert(p == pipe_handle && cap >= input.size());
    if (read_pending) { read_op = op; retained_read = static_cast<std::uint8_t*>(b); error_code = ERROR_IO_PENDING; return FALSE; }
    if (read_error) { error_code = read_error; return FALSE; }
    std::copy(input.begin(), input.end(), static_cast<std::uint8_t*>(b)); *transferred = static_cast<DWORD>(input.size()); return TRUE;
}
BOOL WriteFile(HANDLE p, const void* b, DWORD size, DWORD* transferred, OVERLAPPED* op) {
    assert(p == pipe_handle && size); if (write_pending) { write_op = op; retained_write = static_cast<const std::uint8_t*>(b); retained_write_size = size; error_code = ERROR_IO_PENDING; return FALSE; }
    *transferred = size; return TRUE;
}
BOOL CancelIoEx(HANDLE p, OVERLAPPED* op) { assert(p == pipe_handle && (op == read_op || op == write_op)); ++cancellations; if (cancel_not_found) { error_code = ERROR_NOT_FOUND; return FALSE; } return TRUE; }
BOOL GetOverlappedResult(HANDLE p, OVERLAPPED* op, DWORD* count, BOOL wait) {
    assert(p == pipe_handle && !wait && (op == read_op || op == write_op));
    if (op == read_op && read_done) { if (read_error) { error_code = read_error; return FALSE; } std::copy(input.begin(), input.end(), retained_read); *count = static_cast<DWORD>(input.size()); return TRUE; }
    if (op == write_op && write_done) { *count = retained_write_size; return TRUE; }
    error_code = ERROR_IO_INCOMPLETE; return FALSE;
}
BOOL CloseHandle(HANDLE p) { if (p == pipe_handle) ++pipe_closes; else { assert(reinterpret_cast<std::intptr_t>(p) >= 10); ++event_closes; } return TRUE; }
BOOL DisconnectNamedPipe(HANDLE p) { assert(p == pipe_handle); ++disconnects; return TRUE; }

using Server = Win32ClipboardPipeServer;
using Client = Win32ClipboardPipeClient;
using namespace clipboard_pipe_v1;
void server_pending_connect() {
    reset(); connect_pending = true;
    Server s; assert(s.accept(stop, 9000) == Server::Result::timeout); assert(wait_duration == 2000 && cancellations && !pipe_closes);
    Server blocked; assert(blocked.accept(stop, 5) == Server::Result::error && creates == 1);
    write_done = true; connect_pending = false;
    assert(blocked.accept(stop, 5) == Server::Result::ok); assert(pipe_closes == 1 && disconnects == 1);
    blocked.close(); assert(pipe_closes == 2 && disconnects == 2 && event_closes == 2);
}
void server_quarantine(bool not_found, bool first_read) {
    reset(); cancel_not_found = not_found; Server s; assert(s.accept(stop, 1) == Server::Result::ok);
    valid_input(Side::bridge); read_pending = true; bool available = true; assert(s.has_message(available) == Server::Result::ok && !available);
    write_pending = true; auto bytes = encode({Type::ready_ack, 1, 0, 0, {}}, Side::service);
    assert(s.write(stop, 3000, bytes) == Server::Result::timeout && wait_duration == 2000);
    assert(cancellations == 2 && !pipe_closes && retained_read && retained_write && retained_write_size == bytes.size());
    retained_read[0] = 0x5a; assert(retained_write[0] == bytes[0]);
    Server next; assert(next.accept(stop, 1) == Server::Result::error);
    (first_read ? read_done : write_done) = true; assert(next.accept(stop, 1) == Server::Result::error);
    read_done = write_done = true; read_pending = write_pending = false;
    assert(next.accept(stop, 1) == Server::Result::ok); assert(pipe_closes == 1 && disconnects == 1 && event_closes == 2);
    input.clear(); std::vector<std::uint8_t> out; assert(next.read(stop, 10, out) == Server::Result::error && out.empty());
    next.close(); assert(pipe_closes == 2 && disconnects == 2 && event_closes == 4);
}
void client_quarantine(bool not_found, bool first_read) {
    reset(); cancel_not_found = not_found; Client c; assert(c.connect(stop, 100).status == Client::Status::ok);
    valid_input(Side::service); read_pending = true; bool available = true; assert(c.has_message(available).status == Client::Status::ok && !available);
    write_pending = true; assert(c.write(stop, 90, {Type::ready, 1, 0, 0, {}}).status == Client::Status::timeout && wait_duration == 90);
    c.close(); assert(cancellations == 2 && !pipe_closes && retained_read && retained_write);
    retained_read[0] = 0x5a; assert(retained_write[0] != 0 || retained_write_size);
    Client next; assert(next.connect(stop, 100).error == ERROR_BUSY);
    (first_read ? read_done : write_done) = true; assert(next.connect(stop, 100).error == ERROR_BUSY);
    read_done = write_done = true; read_pending = write_pending = false;
    assert(next.connect(stop, 100).status == Client::Status::ok); assert(pipe_closes == 1 && !disconnects && event_closes == 2);
    assert(next.write(stop, 10, {Type::ready, 1, 0, 0, {}}).status == Client::Status::ok);
    input.clear(); std::vector<std::uint8_t> out; Decoded decoded{};
    assert(next.read(stop, 10, out, decoded).status == Client::Status::protocol_error && out.empty());
    next.close(); assert(pipe_closes == 2 && !disconnects && event_closes == 4);
}
void server_records(bool async, DWORD err, bool valid) {
    reset(); Server s; assert(s.accept(stop, 1) == Server::Result::ok);
    if (valid) valid_input(Side::bridge);
    read_pending = async; complete_read_on_wait = async; read_error = err; wait_result = WAIT_OBJECT_0 + 1;
    std::vector<std::uint8_t> out{9}; auto result = s.read(stop, 99, out);
    assert(result == (valid && !err ? Server::Result::ok : Server::Result::error));
    if (valid && !err) assert(out == input); else assert(out.empty());
    s.close(); assert(pipe_closes == 1 && disconnects == 1);
}
void client_records(bool async, DWORD err, bool valid) {
    reset(); Client c; assert(c.connect(stop, 100).status == Client::Status::ok);
    assert(c.write(stop, 100, {Type::ready, 1, 0, 0, {}}).status == Client::Status::ok);
    if (valid) valid_input(Side::service);
    read_pending = async; complete_read_on_wait = async; read_error = err; wait_result = WAIT_OBJECT_0 + 1;
    std::vector<std::uint8_t> out{9}; Decoded decoded{}; auto result = c.read(stop, 100, out, decoded);
    assert(result.status == (valid && !err ? Client::Status::ok : Client::Status::protocol_error));
    if (valid && !err) assert(out == input && decoded.record.type == Type::ready_ack); else assert(out.empty());
    c.close(); assert(pipe_closes == 1 && !disconnects);
}
void client_connect_checks() {
    reset(); busy_left = 10; Client c; assert(c.connect(stop, 120).status == Client::Status::timeout); assert(ticks == 120 && creates == 4 && !pipe_closes);
    reset(); pid = 41; assert(c.connect(stop, 100).status == Client::Status::authentication_failed); assert(pipe_closes == 1);
    reset(); service_state = 1; assert(c.connect(stop, 100).status == Client::Status::authentication_failed); assert(pipe_closes == 1);
}
int main() {
    server_pending_connect(); client_connect_checks();
    for (bool n : {false, true}) for (bool first : {false, true}) { server_quarantine(n, first); client_quarantine(n, first); }
    for (bool async : {false, true}) for (bool valid : {false, true}) { server_records(async, 0, valid); client_records(async, 0, valid); }
    for (bool async : {false, true}) { server_records(async, ERROR_MORE_DATA, true); client_records(async, ERROR_MORE_DATA, true); }
}
