#pragma once

#include <windows.h>

#include "clipboard_pipe_v1.hpp"

#include <cstdint>
#include <vector>

struct ClipboardClientContext;

// Single-threaded owner. The borrowed manual-reset stop event must remain valid
// throughout each call. Failure detaches the connection and resets its session;
// outstanding I/O can retain the handle and storage in quarantine.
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

    // timeout_ms must be finite and nonzero. It bounds requested waits, not SCM calls.
    Result connect(HANDLE stop_event, DWORD timeout_ms);
    // On read, readiness, or write error the caller must invalidate its session
    // before close(); no further operation is valid until a new connection.
    // decoded.record.text refers into storage and remains valid until it changes.
    Result read(HANDLE stop_event, DWORD timeout_ms, std::vector<std::uint8_t>& storage,
                clipboard_pipe_v1::Decoded& decoded);
    // Nonblocking readiness check; reports oversized or broken pipes as errors.
    Result has_message(bool& available);
    Result write(HANDLE stop_event, DWORD timeout_ms, const clipboard_pipe_v1::Record& record);
    void close();

private:
    Result transfer(HANDLE stop_event, DWORD timeout_ms,
                    const std::uint8_t* bytes, DWORD size);
    ClipboardClientContext* context_{};
    clipboard_pipe_v1::Session session_{};
};
