#include "win32_clipboard_pipe_client.h"
#include "win32_clipboard_pipe_read_ahead.h"

#include <algorithm>
#include <array>
#include <new>

struct ClipboardClientContext {
    HANDLE pipe{INVALID_HANDLE_VALUE};
    Win32ClipboardPipeReadAhead read_ahead;
    OVERLAPPED operation{};
    HANDLE event{};
    DWORD transferred{};
    bool pending{};
    std::array<std::uint8_t, clipboard_pipe_v1::max_record> buffer{};

    ~ClipboardClientContext() {
        if (pipe != INVALID_HANDLE_VALUE) {
            read_ahead.close(pipe); // Only called after both operations are terminal.
            CloseHandle(pipe);
        }
        if (event) CloseHandle(event);
    }
    bool cancel_and_poll() {
        if (pending) {
            CancelIoEx(pipe, &operation);
            if (GetOverlappedResult(pipe, &operation, &transferred, FALSE)) pending = false;
            else if (GetLastError() != ERROR_IO_INCOMPLETE) pending = false;
        }
        const bool read_done = read_ahead.cancel_and_poll(pipe);
        return !pending && read_done;
    }
};

namespace {
constexpr wchar_t pipe_name[] = L"\\\\.\\pipe\\OpenDesktopAgentClipboardV1";
constexpr wchar_t service_name[] = L"OpenDesktopGuestAgent";
// The server grants these specific rights; GENERIC_WRITE includes the pipe
// instance creation right and is deliberately not requested.
constexpr DWORD pipe_access = 0x0012019b;
using Result = Win32ClipboardPipeClient::Result;
using Status = Win32ClipboardPipeClient::Status;

// Static raw storage is never destroyed at CRT shutdown; a pending kernel I/O
// may retain the context until process exit. Only one context may be admitted.
SRWLOCK slot_lock = SRWLOCK_INIT;
ClipboardClientContext* slot = nullptr;
bool quarantined = false;

ClipboardClientContext* reserve_context() {
    AcquireSRWLockExclusive(&slot_lock);
    if (slot && quarantined && slot->cancel_and_poll()) {
        delete slot;
        slot = nullptr;
        quarantined = false;
    }
    ClipboardClientContext* context = nullptr;
    if (!slot) {
        context = new (std::nothrow) ClipboardClientContext;
        if (context) slot = context;
    }
    ReleaseSRWLockExclusive(&slot_lock);
    return context;
}

bool valid_wait(HANDLE stop, DWORD timeout) {
    return stop && stop != INVALID_HANDLE_VALUE && timeout != 0 && timeout != INFINITE;
}

Result stopped_or_error(HANDLE stop) {
    const DWORD state = WaitForSingleObject(stop, 0);
    if (state == WAIT_OBJECT_0) return {Status::stopped};
    if (state == WAIT_FAILED) return {Status::transport_error, GetLastError()};
    return {Status::ok};
}

Result authenticate(HANDLE pipe) {
    ULONG server_pid = 0;
    if (!GetNamedPipeServerProcessId(pipe, &server_pid))
        return {Status::authentication_failed, GetLastError()};
    SC_HANDLE manager = OpenSCManagerW(nullptr, nullptr, SC_MANAGER_CONNECT);
    if (!manager) return {Status::authentication_failed, GetLastError()};
    SC_HANDLE service = OpenServiceW(manager, service_name, SERVICE_QUERY_STATUS);
    if (!service) {
        const DWORD error = GetLastError();
        CloseServiceHandle(manager);
        return {Status::authentication_failed, error};
    }
    SERVICE_STATUS_PROCESS status{};
    DWORD needed = 0;
    const BOOL queried = QueryServiceStatusEx(service, SC_STATUS_PROCESS_INFO,
        reinterpret_cast<BYTE*>(&status), sizeof(status), &needed);
    const DWORD error = queried ? ERROR_SUCCESS : GetLastError();
    CloseServiceHandle(service);
    CloseServiceHandle(manager);
    if (!queried) return {Status::authentication_failed, error};
    if (status.dwCurrentState != SERVICE_RUNNING || !server_pid || status.dwProcessId != server_pid)
        return {Status::authentication_failed, ERROR_ACCESS_DENIED};
    return {Status::ok};
}
}

Win32ClipboardPipeClient::~Win32ClipboardPipeClient() { close(); }

void Win32ClipboardPipeClient::close() {
    if (context_) {
        AcquireSRWLockExclusive(&slot_lock);
        if (context_->pipe == INVALID_HANDLE_VALUE || context_->cancel_and_poll()) {
            delete context_;
            slot = nullptr;
        } else {
            quarantined = true;
        }
        context_ = nullptr;
        ReleaseSRWLockExclusive(&slot_lock);
    }
    session_ = {};
}

Win32ClipboardPipeClient::Result Win32ClipboardPipeClient::connect(HANDLE stop, DWORD timeout) {
    close();
    if (!valid_wait(stop, timeout)) return {Status::transport_error, ERROR_INVALID_PARAMETER};
    context_ = reserve_context();
    if (!context_) return {Status::transport_error, ERROR_BUSY};
    const ULONGLONG start = GetTickCount64();
    for (;;) {
        Result check = stopped_or_error(stop);
        if (check.status != Status::ok) { close(); return check; }
        context_->pipe = CreateFileW(pipe_name, pipe_access, 0, nullptr, OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION, nullptr);
        if (context_->pipe != INVALID_HANDLE_VALUE) break;
        const DWORD error = GetLastError();
        if (error != ERROR_PIPE_BUSY) { close(); return {Status::transport_error, error}; }
        const ULONGLONG elapsed = GetTickCount64() - start;
        if (elapsed >= timeout) { close(); return {Status::timeout, WAIT_TIMEOUT}; }
        const DWORD slice = static_cast<DWORD>(std::min<ULONGLONG>(timeout - elapsed, 50));
        if (!WaitNamedPipeW(pipe_name, slice)) {
            const DWORD wait_error = GetLastError();
            if (wait_error != ERROR_SEM_TIMEOUT && wait_error != ERROR_PIPE_BUSY) {
                close(); return {Status::transport_error, wait_error};
            }
        }
    }
    Result check = stopped_or_error(stop);
    if (check.status == Status::ok) check = authenticate(context_->pipe);
    if (check.status == Status::ok) {
        DWORD mode = PIPE_READMODE_MESSAGE;
        if (!SetNamedPipeHandleState(context_->pipe, &mode, nullptr, nullptr))
            check = {Status::transport_error, GetLastError()};
    }
    if (check.status == Status::ok) check = stopped_or_error(stop);
    if (check.status != Status::ok) close();
    return check;
}

Win32ClipboardPipeClient::Result Win32ClipboardPipeClient::transfer(
    HANDLE stop, DWORD timeout, const std::uint8_t* bytes, DWORD size) {
    if (!context_ || context_->pipe == INVALID_HANDLE_VALUE || !valid_wait(stop, timeout) ||
        size > context_->buffer.size())
        return {Status::transport_error, ERROR_INVALID_PARAMETER};
    Result check = stopped_or_error(stop);
    if (check.status != Status::ok) return check;
    if (!context_->event) {
        context_->event = CreateEventW(nullptr, TRUE, FALSE, nullptr);
        if (!context_->event) return {Status::transport_error, GetLastError()};
    }
    ResetEvent(context_->event);
    context_->operation = {};
    context_->operation.hEvent = context_->event;
    context_->transferred = 0;
    std::copy(bytes, bytes + size, context_->buffer.begin());
    const BOOL done = WriteFile(context_->pipe, context_->buffer.data(), size,
                                &context_->transferred, &context_->operation);
    DWORD error = done ? ERROR_SUCCESS : GetLastError();
    if (!done && error == ERROR_IO_PENDING) {
        context_->pending = true;
        HANDLE events[] = {stop, context_->event};
        const DWORD waited = WaitForMultipleObjects(2, events, FALSE, timeout);
        if (waited == WAIT_OBJECT_0 + 1) {
            if (GetOverlappedResult(context_->pipe, &context_->operation, &context_->transferred, FALSE)) {
                context_->pending = false;
                error = ERROR_SUCCESS;
            } else {
                error = GetLastError();
                if (error != ERROR_IO_INCOMPLETE) context_->pending = false;
            }
        } else {
            const DWORD wait_error = waited == WAIT_FAILED ? GetLastError() : ERROR_SUCCESS;
            if (waited == WAIT_OBJECT_0) return {Status::stopped};
            if (waited == WAIT_TIMEOUT) return {Status::timeout, WAIT_TIMEOUT};
            return {Status::transport_error, wait_error};
        }
    }
    if (error != ERROR_SUCCESS) return {Status::transport_error, error};
    if (context_->transferred != size) return {Status::transport_error, ERROR_WRITE_FAULT};
    return {Status::ok};
}

Win32ClipboardPipeClient::Result Win32ClipboardPipeClient::read(
    HANDLE stop, DWORD timeout, std::vector<std::uint8_t>& storage, clipboard_pipe_v1::Decoded& decoded) {
    decoded = {};
    Result result{Status::ok};
    if (!valid_wait(stop, timeout)) result = {Status::transport_error, ERROR_INVALID_PARAMETER};
    else result = stopped_or_error(stop);
    bool available = false;
    if (result.status == Status::ok) result = has_message(available);
    if (result.status == Status::ok && !available) {
        HANDLE events[] = {stop, context_->read_ahead.event()};
        const DWORD waited = WaitForMultipleObjects(2, events, FALSE, timeout);
        if (waited == WAIT_OBJECT_0) result = {Status::stopped};
        else if (waited == WAIT_TIMEOUT) result = {Status::timeout, WAIT_TIMEOUT};
        else if (waited != WAIT_OBJECT_0 + 1) result = {Status::transport_error, GetLastError()};
        else result = has_message(available);
    }
    if (result.status == Status::ok && !available) result = {Status::transport_error, ERROR_IO_INCOMPLETE};
    if (result.status == Status::ok) context_->read_ahead.take(storage);
    if (result.status == Status::ok) {
        decoded = clipboard_pipe_v1::decode(storage, clipboard_pipe_v1::Side::service);
        if (decoded.outcome == clipboard_pipe_v1::Outcome::disconnect ||
            !session_.observe(decoded.record, clipboard_pipe_v1::Side::service))
            result = {Status::protocol_error, ERROR_INVALID_DATA, decoded.outcome};
        else result.outcome = decoded.outcome;
    }
    if (result.status != Status::ok) { close(); storage.clear(); decoded = {}; }
    return result;
}

Win32ClipboardPipeClient::Result Win32ClipboardPipeClient::has_message(bool& available) {
    available = false;
    if (!context_ || context_->pipe == INVALID_HANDLE_VALUE) return {Status::transport_error, ERROR_INVALID_HANDLE};
    const DWORD error = context_->read_ahead.poll(context_->pipe, available);
    if (error != ERROR_SUCCESS) {
        close();
        if (error == ERROR_MORE_DATA) return {Status::protocol_error, error};
        return {Status::transport_error, error};
    }
    return {Status::ok};
}

Win32ClipboardPipeClient::Result Win32ClipboardPipeClient::write(
    HANDLE stop, DWORD timeout, const clipboard_pipe_v1::Record& record) {
    auto bytes = clipboard_pipe_v1::encode(record, clipboard_pipe_v1::Side::bridge);
    if (bytes.empty() || !session_.observe(record, clipboard_pipe_v1::Side::bridge)) {
        close();
        return {Status::protocol_error, ERROR_INVALID_DATA};
    }
    Result result = transfer(stop, timeout, bytes.data(), static_cast<DWORD>(bytes.size()));
    if (result.status != Status::ok) close();
    return result;
}
