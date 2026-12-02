#pragma once

#include "agent_session.hpp"

#include <windows.h>

#include <condition_variable>
#include <memory>
#include <mutex>
#include <optional>
#include <string>
#include <thread>

// The worker exclusively owns the pipe and its protocol session. Destruction
// may wait indefinitely for safe cancellation draining (ISSUE-731); this port
// is not yet suitable for wiring into bounded SCM shutdown.
class Win32ClipboardServicePort final : public od::agent::ClipboardPort {
public:
    Win32ClipboardServicePort();
    ~Win32ClipboardServicePort() override;
    Win32ClipboardServicePort(const Win32ClipboardServicePort&) = delete;
    Win32ClipboardServicePort& operator=(const Win32ClipboardServicePort&) = delete;

    od::agent::ClipboardConnectionSnapshot connection_snapshot() noexcept override;
    std::uint16_t set_from_host(std::uint32_t generation, std::string_view text) override;
    std::optional<std::string> take_guest_change() override;

private:
    struct Command;
    void run();
    void validate_console_locked() noexcept;
    HANDLE stop_event_{};
    std::thread worker_;
    std::mutex mutex_;
    std::condition_variable changed_;
    od::agent::ClipboardConnectionSnapshot connection_{};
    DWORD attached_console_{0xffffffffUL};
    std::optional<std::string> guest_change_;
    std::shared_ptr<Command> command_;
};
