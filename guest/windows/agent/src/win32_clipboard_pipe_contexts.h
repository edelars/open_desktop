#pragma once

#include "clipboard_pipe_v1.hpp"
#include "win32_clipboard_pipe_read_ahead.h"

#include <array>
#include <cstdint>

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
        if (pipe == INVALID_HANDLE_VALUE) return true;
        if (pending) {
            CancelIoEx(pipe, &operation);
            if (GetOverlappedResult(pipe, &operation, &transferred, FALSE)) pending = false;
            else if (GetLastError() != ERROR_IO_INCOMPLETE) pending = false;
        }
        const bool read_done = read_ahead.cancel_and_poll(pipe);
        return !pending && read_done;
    }
};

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
        if (pipe == INVALID_HANDLE_VALUE) return true;
        if (pending) {
            CancelIoEx(pipe, &operation);
            if (GetOverlappedResult(pipe, &operation, &transferred, FALSE)) pending = false;
            else if (GetLastError() != ERROR_IO_INCOMPLETE) pending = false;
        }
        const bool read_done = read_ahead.cancel_and_poll(pipe);
        return !pending && read_done;
    }
};

