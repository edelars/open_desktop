#include "win32_clipboard_pipe_server.h"

#include "clipboard_pipe_v1.hpp"
#include "win32_clipboard_pipe_read_ahead.h"
#include <array>
#include <new>

#include <sddl.h>

#include <algorithm>

struct ClipboardServerContext {
    HANDLE pipe{INVALID_HANDLE_VALUE};
    Win32ClipboardPipeReadAhead read_ahead;
    OVERLAPPED operation{};
    HANDLE event{};
    DWORD transferred{};
    bool pending{};
    std::array<std::uint8_t, clipboard_pipe_v1::max_record> buffer{};

    ~ClipboardServerContext() {
        if (pipe != INVALID_HANDLE_VALUE) {
            read_ahead.close(pipe); // Only called after both operations are terminal.
            DisconnectNamedPipe(pipe);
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
constexpr DWORD max_wait_ms = 2000;

// BU deliberately lacks FILE_APPEND_DATA (also FILE_CREATE_PIPE_INSTANCE).
// Clients must request the explicit data/attribute rights, not GENERIC_WRITE.
constexpr wchar_t pipe_security[] =
    L"D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x0012019b;;;BU)";

// The slot and lock have no destructor. A context left here at shutdown is
// intentionally never freed; Windows may still reference its operation storage.
SRWLOCK slot_lock = SRWLOCK_INIT;
ClipboardServerContext* slot = nullptr;
bool quarantined = false;
using Result = Win32ClipboardPipeServer::Result;

ClipboardServerContext* reserve_context() {
    AcquireSRWLockExclusive(&slot_lock);
    if (slot && quarantined && slot->cancel_and_poll()) {
        delete slot;
        slot = nullptr;
        quarantined = false;
    }
    ClipboardServerContext* context = nullptr;
    if (!slot) {
        context = new (std::nothrow) ClipboardServerContext;
        if (context) slot = context;
    }
    ReleaseSRWLockExclusive(&slot_lock);
    return context;
}

Result finish(ClipboardServerContext& context, HANDLE stop_event, DWORD timeout_ms) {
    HANDLE events[] = {stop_event, context.event};
    DWORD wait = WaitForMultipleObjects(2, events, FALSE, std::min(timeout_ms, max_wait_ms));
    if (wait == WAIT_OBJECT_0 + 1) {
        if (GetOverlappedResult(context.pipe, &context.operation, &context.transferred, FALSE)) {
            context.pending = false;
            return Result::ok;
        }
        if (GetLastError() != ERROR_IO_INCOMPLETE) context.pending = false;
        return Result::error;
    }
    if (wait == WAIT_OBJECT_0) return Result::stopped;
    if (wait == WAIT_TIMEOUT) return Result::timeout;
    return Result::error;
}
bool stopped(HANDLE event) { return WaitForSingleObject(event, 0) != WAIT_TIMEOUT; }
}

Win32ClipboardPipeServer::~Win32ClipboardPipeServer() { close(); }

void Win32ClipboardPipeServer::close() {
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
    client_session_ = 0xffffffffUL;
}
bool Win32ClipboardPipeServer::active_console_client() {
    DWORD session = 0xffffffffUL;
    DWORD active = WTSGetActiveConsoleSessionId();
    if (!context_ || context_->pipe == INVALID_HANDLE_VALUE || active == 0xffffffffUL ||
        !GetNamedPipeClientSessionId(context_->pipe, &session) || session != active ||
        session != client_session_) {
        close();
        return false;
    }
    return true;
}

Win32ClipboardPipeServer::Result Win32ClipboardPipeServer::has_message(bool& available) {
    available = false;
    if (!active_console_client()) return Result::error;
    if (context_->read_ahead.poll(context_->pipe, available) != ERROR_SUCCESS) {
        close();
        return Result::error;
    }
    return Result::ok;
}

Win32ClipboardPipeServer::Result Win32ClipboardPipeServer::accept(HANDLE stop_event, DWORD timeout_ms) {
    close();
    if (!stop_event || stopped(stop_event)) return Result::stopped;
    context_ = reserve_context();
    if (!context_) return Result::error;
    PSECURITY_DESCRIPTOR descriptor = nullptr;
    if (!ConvertStringSecurityDescriptorToSecurityDescriptorW(pipe_security, SDDL_REVISION_1,
                                                               &descriptor, nullptr)) { close(); return Result::error; }
    SECURITY_ATTRIBUTES attributes{sizeof(attributes), descriptor, FALSE};
    context_->pipe = CreateNamedPipeW(pipe_name, PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
                             PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                             1, static_cast<DWORD>(clipboard_pipe_v1::max_record),
                             static_cast<DWORD>(clipboard_pipe_v1::max_record), 0, &attributes);
    LocalFree(descriptor);
    if (context_->pipe == INVALID_HANDLE_VALUE) { close(); return Result::error; }
    context_->event = CreateEventW(nullptr, TRUE, FALSE, nullptr);
    if (!context_->event) { close(); return Result::error; }
    context_->operation.hEvent = context_->event;
    Result result = Result::ok;
    if (!ConnectNamedPipe(context_->pipe, &context_->operation)) {
        DWORD error = GetLastError();
        if (error == ERROR_IO_PENDING) {
            context_->pending = true;
            result = finish(*context_, stop_event, timeout_ms);
        } else if (error != ERROR_PIPE_CONNECTED) result = Result::error;
    }
    if (result == Result::ok && stopped(stop_event)) result = Result::stopped;
    if (result == Result::ok) {
        DWORD active = WTSGetActiveConsoleSessionId();
        if (active == 0xffffffffUL || !GetNamedPipeClientSessionId(context_->pipe, &client_session_) ||
            client_session_ != active) result = Result::error;
    }
    if (result != Result::ok) close();
    return result;
}

Win32ClipboardPipeServer::Result Win32ClipboardPipeServer::read(
    HANDLE stop_event, DWORD timeout_ms, std::vector<std::uint8_t>& record) {
    record.clear();
    if (!stop_event || stopped(stop_event)) { close(); return Result::stopped; }
    if (!active_console_client()) return Result::error;
    bool available = false;
    Result result = has_message(available);
    if (result == Result::ok && !available) {
        HANDLE events[] = {stop_event, context_->read_ahead.event()};
        const DWORD wait = WaitForMultipleObjects(2, events, FALSE, std::min(timeout_ms, max_wait_ms));
        if (wait == WAIT_OBJECT_0) result = Result::stopped;
        else if (wait == WAIT_TIMEOUT) result = Result::timeout;
        else if (wait != WAIT_OBJECT_0 + 1) result = Result::error;
        else result = has_message(available);
    }
    if (result == Result::ok && !available) result = Result::error;
    if (result == Result::ok && stopped(stop_event)) result = Result::stopped;
    if (result == Result::ok) {
        context_->read_ahead.take(record);
        if (clipboard_pipe_v1::decode(record, clipboard_pipe_v1::Side::bridge).outcome == clipboard_pipe_v1::Outcome::disconnect ||
            !active_console_client()) result = Result::error;
    }
    if (result != Result::ok) { close(); record.clear(); }
    return result;
}

Win32ClipboardPipeServer::Result Win32ClipboardPipeServer::write(
    HANDLE stop_event, DWORD timeout_ms, std::span<const std::uint8_t> record) {
    if (!stop_event || stopped(stop_event)) { close(); return Result::stopped; }
    if (!active_console_client()) return Result::error;
    if (record.size() > clipboard_pipe_v1::max_record ||
        clipboard_pipe_v1::decode(record, clipboard_pipe_v1::Side::service).outcome == clipboard_pipe_v1::Outcome::disconnect) {
        close(); return Result::error;
    }
    ResetEvent(context_->event);
    context_->operation = {};
    context_->operation.hEvent = context_->event;
    context_->transferred = 0;
    std::copy(record.begin(), record.end(), context_->buffer.begin());
    Result result = Result::ok;
    if (!WriteFile(context_->pipe, context_->buffer.data(), static_cast<DWORD>(record.size()),
                   &context_->transferred, &context_->operation)) {
        if (GetLastError() == ERROR_IO_PENDING) {
            context_->pending = true;
            result = finish(*context_, stop_event, timeout_ms);
        } else result = Result::error;
    }
    if (result == Result::ok && stopped(stop_event)) result = Result::stopped;
    if (result == Result::ok && (context_->transferred != record.size() || !active_console_client())) result = Result::error;
    if (result != Result::ok) close();
    return result;
}
