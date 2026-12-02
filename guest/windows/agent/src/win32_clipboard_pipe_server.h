#pragma once

#include <windows.h>

#include "win32_clipboard_pipe_read_ahead.h"

#include <cstdint>
#include <span>
#include <vector>

// Single-threaded owner. stop_event is a borrowed manual-reset event which must
// remain valid for the duration of each call. A non-successful I/O closes the
// connection; callers must discard their per-connection protocol state.
class Win32ClipboardPipeServer {
public:
    enum class Result { ok, timeout, stopped, error };
    Win32ClipboardPipeServer() = default;
    ~Win32ClipboardPipeServer();
    Win32ClipboardPipeServer(const Win32ClipboardPipeServer&) = delete;
    Win32ClipboardPipeServer& operator=(const Win32ClipboardPipeServer&) = delete;

    // timeout_ms (capped at 2 seconds) bounds the initial I/O wait only.
    // Cancellation is asynchronous, so draining the operation safely can make
    // the total call exceed that bound. This provisional transport does not
    // yet guarantee the protocol's strict two-second expiry; that needs a
    // measured and designed cancellation strategy.
    // Creates the sole pipe instance and waits for a client.
    Result accept(HANDLE stop_event, DWORD timeout_ms);
    Result read(HANDLE stop_event, DWORD timeout_ms, std::vector<std::uint8_t>& record);
    Result write(HANDLE stop_event, DWORD timeout_ms, std::span<const std::uint8_t> record);
    // Nonblocking message availability check; errors close the connection.
    Result has_message(bool& available);
    // Revalidate immediately before delivering previously received work.
    bool active_console_client();
    void close();

private:
    HANDLE pipe_{INVALID_HANDLE_VALUE};
    Win32ClipboardPipeReadAhead read_ahead_{};
    DWORD client_session_{0xffffffffUL};
};
