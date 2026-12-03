#pragma once

#include <windows.h>

#include "clipboard_pipe_v1.hpp"

#include <array>
#include <cstdint>
#include <vector>

// Owned by one endpoint and one thread. A pending read retains its buffer,
// OVERLAPPED and event until completion, including during cancellation.
class Win32ClipboardPipeReadAhead {
public:
    Win32ClipboardPipeReadAhead() = default;
    Win32ClipboardPipeReadAhead(const Win32ClipboardPipeReadAhead&) = delete;
    Win32ClipboardPipeReadAhead& operator=(const Win32ClipboardPipeReadAhead&) = delete;

    DWORD poll(HANDLE pipe, bool& available) {
        available = false;
        if (!started_) {
            if (!event_) {
                event_ = CreateEventW(nullptr, TRUE, FALSE, nullptr);
                if (!event_) return GetLastError();
            }
            operation_ = {};
            operation_.hEvent = event_;
            ResetEvent(event_);
            transferred_ = 0;
            if (ReadFile(pipe, buffer_.data(), static_cast<DWORD>(buffer_.size()),
                         &transferred_, &operation_)) {
                started_ = true;
                ready_ = true;
            } else {
                const DWORD error = GetLastError();
                if (error != ERROR_IO_PENDING) return error;
                started_ = true;
            }
        }
        if (!ready_) {
            if (GetOverlappedResult(pipe, &operation_, &transferred_, FALSE)) ready_ = true;
            else {
                const DWORD error = GetLastError();
                if (error != ERROR_IO_INCOMPLETE) { started_ = false; return error; }
            }
        }
        available = ready_;
        return ERROR_SUCCESS;
    }

    HANDLE event() const { return event_; }
    void take(std::vector<std::uint8_t>& record) {
        record.assign(buffer_.begin(), buffer_.begin() + transferred_);
        started_ = false;
        ready_ = false;
    }
    // Request cancellation and report terminal completion without waiting. The
    // caller must retain this object and the pipe while this returns false.
    bool cancel_and_poll(HANDLE pipe) {
        if (started_ && !ready_) {
            CancelIoEx(pipe, &operation_);
            if (GetOverlappedResult(pipe, &operation_, &transferred_, FALSE)) ready_ = true;
            else if (GetLastError() == ERROR_IO_INCOMPLETE) return false;
            else started_ = false;
        }
        return true;
    }
    void close(HANDLE pipe) {
        if (started_ && !ready_) {
            CancelIoEx(pipe, &operation_);
            DWORD ignored = 0;
            // Cancellation is asynchronous; this drain is not deadline-bounded.
            GetOverlappedResult(pipe, &operation_, &ignored, TRUE);
        }
        if (event_) CloseHandle(event_);
        event_ = nullptr;
        operation_ = {};
        started_ = false;
        ready_ = false;
    }

private:
    std::array<std::uint8_t, clipboard_pipe_v1::max_record> buffer_{};
    OVERLAPPED operation_{};
    HANDLE event_{};
    DWORD transferred_{};
    bool started_{};
    bool ready_{};
};
