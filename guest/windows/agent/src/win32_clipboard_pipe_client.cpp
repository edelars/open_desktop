#include "win32_clipboard_pipe_client.h"

#include <algorithm>

namespace {
constexpr wchar_t pipe_name[] = L"\\\\.\\pipe\\OpenDesktopAgentClipboardV1";
constexpr wchar_t service_name[] = L"OpenDesktopGuestAgent";
// The server grants these specific rights; GENERIC_WRITE includes the pipe
// instance creation right and is deliberately not requested.
constexpr DWORD pipe_access = 0x0012019b;
using Result = Win32ClipboardPipeClient::Result;
using Status = Win32ClipboardPipeClient::Status;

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
    if (pipe_ != INVALID_HANDLE_VALUE) {
        read_ahead_.close(pipe_);
        CloseHandle(pipe_);
    }
    pipe_ = INVALID_HANDLE_VALUE;
    session_ = {};
}

Win32ClipboardPipeClient::Result Win32ClipboardPipeClient::connect(HANDLE stop, DWORD timeout) {
    close();
    if (!valid_wait(stop, timeout)) return {Status::transport_error, ERROR_INVALID_PARAMETER};
    const ULONGLONG start = GetTickCount64();
    for (;;) {
        Result check = stopped_or_error(stop);
        if (check.status != Status::ok) return check;
        pipe_ = CreateFileW(pipe_name, pipe_access, 0, nullptr, OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION, nullptr);
        if (pipe_ != INVALID_HANDLE_VALUE) break;
        const DWORD error = GetLastError();
        if (error != ERROR_PIPE_BUSY) return {Status::transport_error, error};
        const ULONGLONG elapsed = GetTickCount64() - start;
        if (elapsed >= timeout) return {Status::timeout, WAIT_TIMEOUT};
        const DWORD slice = static_cast<DWORD>(std::min<ULONGLONG>(timeout - elapsed, 50));
        if (!WaitNamedPipeW(pipe_name, slice)) {
            const DWORD wait_error = GetLastError();
            if (wait_error != ERROR_SEM_TIMEOUT && wait_error != ERROR_PIPE_BUSY)
                return {Status::transport_error, wait_error};
        }
    }
    Result check = stopped_or_error(stop);
    if (check.status == Status::ok) check = authenticate(pipe_);
    if (check.status == Status::ok) {
        DWORD mode = PIPE_READMODE_MESSAGE;
        if (!SetNamedPipeHandleState(pipe_, &mode, nullptr, nullptr))
            check = {Status::transport_error, GetLastError()};
    }
    if (check.status == Status::ok) check = stopped_or_error(stop);
    if (check.status != Status::ok) close();
    return check;
}

Win32ClipboardPipeClient::Result Win32ClipboardPipeClient::transfer(
    bool writing, HANDLE stop, DWORD timeout, std::uint8_t* bytes, DWORD size, DWORD& transferred) {
    transferred = 0;
    if (pipe_ == INVALID_HANDLE_VALUE || !valid_wait(stop, timeout))
        return {Status::transport_error, ERROR_INVALID_PARAMETER};
    Result check = stopped_or_error(stop);
    if (check.status != Status::ok) return check;
    HANDLE event = CreateEventW(nullptr, TRUE, FALSE, nullptr);
    if (!event) return {Status::transport_error, GetLastError()};
    OVERLAPPED operation{};
    operation.hEvent = event;
    const BOOL done = writing ? WriteFile(pipe_, bytes, size, &transferred, &operation)
                              : ReadFile(pipe_, bytes, size, &transferred, &operation);
    DWORD error = done ? ERROR_SUCCESS : GetLastError();
    Result result{Status::ok};
    if (!done && error == ERROR_IO_PENDING) {
        HANDLE events[] = {stop, event};
        const DWORD waited = WaitForMultipleObjects(2, events, FALSE, timeout);
        if (waited == WAIT_OBJECT_0 + 1) {
            if (!GetOverlappedResult(pipe_, &operation, &transferred, FALSE)) error = GetLastError();
            else error = ERROR_SUCCESS;
        } else {
            const DWORD wait_error = waited == WAIT_FAILED ? GetLastError() : ERROR_SUCCESS;
            CancelIoEx(pipe_, &operation);
            // The operation owns stack storage and the buffer until completion.
            // Windows cancellation is asynchronous, so this drain can exceed timeout.
            DWORD ignored = 0;
            GetOverlappedResult(pipe_, &operation, &ignored, TRUE);
            if (waited == WAIT_OBJECT_0) result = {Status::stopped};
            else if (waited == WAIT_TIMEOUT) result = {Status::timeout, WAIT_TIMEOUT};
            else result = {Status::transport_error, wait_error};
            error = ERROR_SUCCESS;
        }
    }
    CloseHandle(event);
    if (result.status != Status::ok) return result;
    if (error != ERROR_SUCCESS) return {Status::transport_error, error};
    if (writing && transferred != size) return {Status::transport_error, ERROR_WRITE_FAULT};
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
        HANDLE events[] = {stop, read_ahead_.event()};
        const DWORD waited = WaitForMultipleObjects(2, events, FALSE, timeout);
        if (waited == WAIT_OBJECT_0) result = {Status::stopped};
        else if (waited == WAIT_TIMEOUT) result = {Status::timeout, WAIT_TIMEOUT};
        else if (waited != WAIT_OBJECT_0 + 1) result = {Status::transport_error, GetLastError()};
        else result = has_message(available);
    }
    if (result.status == Status::ok && !available) result = {Status::transport_error, ERROR_IO_INCOMPLETE};
    if (result.status == Status::ok) read_ahead_.take(storage);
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
    if (pipe_ == INVALID_HANDLE_VALUE) return {Status::transport_error, ERROR_INVALID_HANDLE};
    const DWORD error = read_ahead_.poll(pipe_, available);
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
    DWORD size = 0;
    Result result = transfer(true, stop, timeout, bytes.data(), static_cast<DWORD>(bytes.size()), size);
    if (result.status != Status::ok) close();
    return result;
}
