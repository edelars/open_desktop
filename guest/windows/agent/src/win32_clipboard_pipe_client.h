#pragma once

#include <windows.h>

#include "win32_clipboard_pipe_read_ahead.h"

#include "clipboard_pipe_v1.hpp"

#include <cstdint>
#include <vector>

// Single-threaded owner. The borrowed manual-reset stop event must remain valid
// throughout each call. Any failure closes the connection and resets its session.
class Win32ClipboardPipeClient {
public:
    enum class Status { ok, timeout, stopped, transport_error, authentication_failed, protocol_error };
    struct Result {
        Status status;
        DWORD error = ERROR_SUCCESS;
        clipboard_pipe_v1::Outcome outcome = clipboard_pipe_v1::Outcome::valid;
    };

    Win32ClipboardPipeClient() = default;
    ~Win32ClipboardPipeClient();
    Win32ClipboardPipeClient(const Win32ClipboardPipeClient&) = delete;
    Win32ClipboardPipeClient& operator=(const Win32ClipboardPipeClient&) = delete;

    // timeout_ms must be finite and nonzero. Timeout bounds requested waits, not
    // SCM calls or the completion drain after cancellation.
    Result connect(HANDLE stop_event, DWORD timeout_ms);
    // decoded.record.text refers into storage and remains valid until it changes.
    Result read(HANDLE stop_event, DWORD timeout_ms, std::vector<std::uint8_t>& storage,
                clipboard_pipe_v1::Decoded& decoded);
    // Nonblocking readiness check; an oversized or broken pipe is closed.
    Result has_message(bool& available);
    Result write(HANDLE stop_event, DWORD timeout_ms, const clipboard_pipe_v1::Record& record);
    void close();

private:
    Result transfer(bool writing, HANDLE stop_event, DWORD timeout_ms,
                    std::uint8_t* bytes, DWORD size, DWORD& transferred);
    HANDLE pipe_{INVALID_HANDLE_VALUE};
    Win32ClipboardPipeReadAhead read_ahead_{};
    clipboard_pipe_v1::Session session_{};
};
