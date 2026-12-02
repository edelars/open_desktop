#include "win32_clipboard_pipe_server.h"

#include "clipboard_pipe_v1.hpp"

#include <sddl.h>

#include <algorithm>

namespace {
constexpr wchar_t pipe_name[] = L"\\\\.\\pipe\\OpenDesktopAgentClipboardV1";
constexpr DWORD max_wait_ms = 2000;

// BU deliberately lacks FILE_APPEND_DATA (also FILE_CREATE_PIPE_INSTANCE).
// Clients must request the explicit data/attribute rights, not GENERIC_WRITE.
constexpr wchar_t pipe_security[] =
    L"D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x0012019b;;;BU)";

class Event {
public:
    Event() : handle_(CreateEventW(nullptr, TRUE, FALSE, nullptr)) {}
    ~Event() { if (handle_) CloseHandle(handle_); }
    HANDLE get() const { return handle_; }
private:
    HANDLE handle_;
};

using Result = Win32ClipboardPipeServer::Result;

Result finish(HANDLE pipe, OVERLAPPED& operation, HANDLE stop_event,
              DWORD timeout_ms, DWORD& transferred) {
    HANDLE events[] = {stop_event, operation.hEvent};
    DWORD wait = WaitForMultipleObjects(2, events, FALSE, std::min(timeout_ms, max_wait_ms));
    if (wait == WAIT_OBJECT_0 + 1) {
        return GetOverlappedResult(pipe, &operation, &transferred, FALSE) ? Result::ok : Result::error;
    }
    // Cancellation is asynchronous. Drain the operation before its OVERLAPPED,
    // event, or data buffer goes out of scope, including ERROR_NOT_FOUND races.
    CancelIoEx(pipe, &operation);
    GetOverlappedResult(pipe, &operation, &transferred, TRUE);
    if (wait == WAIT_OBJECT_0) return Result::stopped;
    if (wait == WAIT_TIMEOUT) return Result::timeout;
    return Result::error;
}

bool stopped(HANDLE event) { return WaitForSingleObject(event, 0) != WAIT_TIMEOUT; }
}

Win32ClipboardPipeServer::~Win32ClipboardPipeServer() { close(); }

void Win32ClipboardPipeServer::close() {
    if (pipe_ != INVALID_HANDLE_VALUE) {
        read_ahead_.close(pipe_);
        DisconnectNamedPipe(pipe_);
        CloseHandle(pipe_);
        pipe_ = INVALID_HANDLE_VALUE;
    }
    client_session_ = 0xffffffffUL;
}

bool Win32ClipboardPipeServer::active_console_client() {
    DWORD session = 0xffffffffUL;
    DWORD active = WTSGetActiveConsoleSessionId();
    if (pipe_ == INVALID_HANDLE_VALUE || active == 0xffffffffUL ||
        !GetNamedPipeClientSessionId(pipe_, &session) || session != active ||
        session != client_session_) {
        close();
        return false;
    }
    return true;
}

Win32ClipboardPipeServer::Result Win32ClipboardPipeServer::has_message(bool& available) {
    available = false;
    if (!active_console_client()) return Result::error;
    if (read_ahead_.poll(pipe_, available) != ERROR_SUCCESS) {
        close();
        return Result::error;
    }
    return Result::ok;
}

Win32ClipboardPipeServer::Result Win32ClipboardPipeServer::accept(HANDLE stop_event, DWORD timeout_ms) {
    close();
    if (!stop_event || stopped(stop_event)) return Result::stopped;
    PSECURITY_DESCRIPTOR descriptor = nullptr;
    if (!ConvertStringSecurityDescriptorToSecurityDescriptorW(pipe_security, SDDL_REVISION_1,
                                                               &descriptor, nullptr)) return Result::error;
    SECURITY_ATTRIBUTES attributes{sizeof(attributes), descriptor, FALSE};
    pipe_ = CreateNamedPipeW(pipe_name, PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
                             PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                             1, static_cast<DWORD>(clipboard_pipe_v1::max_record),
                             static_cast<DWORD>(clipboard_pipe_v1::max_record), 0, &attributes);
    LocalFree(descriptor);
    if (pipe_ == INVALID_HANDLE_VALUE) return Result::error;
    Event event;
    if (!event.get()) { close(); return Result::error; }
    OVERLAPPED op{};
    op.hEvent = event.get();
    DWORD transferred = 0;
    Result result = Result::ok;
    if (!ConnectNamedPipe(pipe_, &op)) {
        DWORD error = GetLastError();
        if (error == ERROR_IO_PENDING) result = finish(pipe_, op, stop_event, timeout_ms, transferred);
        else if (error != ERROR_PIPE_CONNECTED) result = Result::error;
    }
    if (result == Result::ok && stopped(stop_event)) result = Result::stopped;
    if (result == Result::ok) {
        DWORD active = WTSGetActiveConsoleSessionId();
        if (active == 0xffffffffUL || !GetNamedPipeClientSessionId(pipe_, &client_session_) ||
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
        HANDLE events[] = {stop_event, read_ahead_.event()};
        const DWORD wait = WaitForMultipleObjects(2, events, FALSE, std::min(timeout_ms, max_wait_ms));
        if (wait == WAIT_OBJECT_0) result = Result::stopped;
        else if (wait == WAIT_TIMEOUT) result = Result::timeout;
        else if (wait != WAIT_OBJECT_0 + 1) result = Result::error;
        else result = has_message(available);
    }
    if (result == Result::ok && !available) result = Result::error;
    if (result == Result::ok && stopped(stop_event)) result = Result::stopped;
    if (result == Result::ok) {
        read_ahead_.take(record);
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
    Event event;
    if (!event.get()) { close(); return Result::error; }
    OVERLAPPED op{};
    op.hEvent = event.get();
    DWORD transferred = 0;
    Result result = Result::ok;
    if (!WriteFile(pipe_, record.data(), static_cast<DWORD>(record.size()), &transferred, &op)) {
        if (GetLastError() == ERROR_IO_PENDING) result = finish(pipe_, op, stop_event, timeout_ms, transferred);
        else result = Result::error;
    }
    if (result == Result::ok && stopped(stop_event)) result = Result::stopped;
    if (result == Result::ok && (transferred != record.size() || !active_console_client())) result = Result::error;
    if (result != Result::ok) close();
    return result;
}
