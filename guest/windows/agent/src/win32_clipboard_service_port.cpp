#include "win32_clipboard_service_port.h"

#include "clipboard_pipe_v1.hpp"
#include "win32_clipboard_pipe_server.h"

#include <chrono>
#include <algorithm>
#include <limits>
#include <stdexcept>
#include <utility>
#include <vector>

namespace cp = clipboard_pipe_v1;
using Clock = std::chrono::steady_clock;
using namespace std::chrono_literals;

struct Win32ClipboardServicePort::Command {
    std::uint32_t generation;
    std::string text;
    Clock::time_point deadline;
    bool done{};
    std::uint16_t status{4};
};

Win32ClipboardServicePort::Win32ClipboardServicePort() {
    stop_event_ = CreateEventW(nullptr, TRUE, FALSE, nullptr);
    if (!stop_event_) throw std::runtime_error("clipboard stop event creation failed");
    try { worker_ = std::thread(&Win32ClipboardServicePort::run, this); }
    catch (...) { CloseHandle(stop_event_); stop_event_ = nullptr; throw; }
}

Win32ClipboardServicePort::~Win32ClipboardServicePort() {
    SetEvent(stop_event_);
    worker_.join();
    CloseHandle(stop_event_);
}

od::agent::ClipboardConnectionSnapshot Win32ClipboardServicePort::connection_snapshot() noexcept {
    std::lock_guard lock(mutex_);
    validate_console_locked();
    return connection_;
}

void Win32ClipboardServicePort::validate_console_locked() noexcept {
    if (connection_.active && WTSGetActiveConsoleSessionId() != attached_console_) {
        connection_.active = false;
        ++connection_.epoch;
        guest_change_.reset();
    }
}

std::optional<std::string> Win32ClipboardServicePort::take_guest_change() {
    std::lock_guard lock(mutex_);
    validate_console_locked();
    return std::exchange(guest_change_, std::nullopt);
}

std::uint16_t Win32ClipboardServicePort::set_from_host(std::uint32_t generation, std::string_view text) {
    if (text.size() > cp::max_text) return 2;
    const auto bytes = std::span(reinterpret_cast<const std::uint8_t*>(text.data()), text.size());
    if (cp::encode({cp::Type::set, 1, generation, 0, bytes}, cp::Side::service).empty()) return 3;
    const auto deadline = Clock::now() + 2s;
    std::unique_lock lock(mutex_);
    validate_console_locked();
    if (!connection_.active) return 1;
    if (command_) return 4;
    auto command = std::make_shared<Command>(Command{generation, std::string(text), deadline});
    command_ = command;
    changed_.wait_until(lock, deadline, [&] { return command->done; });
    return command->done ? command->status : 4;
}

void Win32ClipboardServicePort::run() {
    Win32ClipboardPipeServer server;
    DWORD console = WTSGetActiveConsoleSessionId();
    auto detach = [&] {
        server.close();
        std::lock_guard lock(mutex_);
        if (connection_.active) { connection_.active = false; ++connection_.epoch; }
        guest_change_.reset();
        if (command_) {
            command_->status = 4; command_->done = true; command_.reset();
            changed_.notify_all();
        }
    };
    while (WaitForSingleObject(stop_event_, 0) == WAIT_TIMEOUT) {
        DWORD current = WTSGetActiveConsoleSessionId();
        if (current != console) {
            detach(); console = current;
            std::lock_guard lock(mutex_); ++connection_.epoch;
        }
        auto accepted = server.accept(stop_event_, 100);
        if (accepted != Win32ClipboardPipeServer::Result::ok) {
            if (accepted == Win32ClipboardPipeServer::Result::error)
                WaitForSingleObject(stop_event_, 100);
            continue;
        }
        cp::Session session;
        std::uint32_t next_seq = 1;
        bool ready = false;
        auto ready_deadline = Clock::now() + 2s;
        std::shared_ptr<Command> inflight;
        bool connected = true;
        auto remaining = [](Clock::time_point deadline) -> DWORD {
            const auto now = Clock::now();
            if (now >= deadline) return 0;
            const auto ms = std::chrono::ceil<std::chrono::milliseconds>(deadline - now).count();
            return static_cast<DWORD>(std::min<std::int64_t>(ms, 2000));
        };
        auto send = [&](const cp::Record& record, Clock::time_point deadline) {
            auto encoded = cp::encode(record, cp::Side::service);
            const DWORD budget = remaining(deadline);
            return budget != 0 && !encoded.empty() && session.observe(record, cp::Side::service) &&
                server.write(stop_event_, budget, encoded) == Win32ClipboardPipeServer::Result::ok &&
                Clock::now() < deadline;
        };
        while (connected && WaitForSingleObject(stop_event_, 0) == WAIT_TIMEOUT) {
            if ((!ready && Clock::now() >= ready_deadline) ||
                (inflight && Clock::now() >= inflight->deadline)) break;
            current = WTSGetActiveConsoleSessionId();
            if (current != console) {
                console = current;
                { std::lock_guard lock(mutex_); ++connection_.epoch; }
                break;
            }
            if (ready) {
                std::lock_guard lock(mutex_);
                validate_console_locked();
                if (!connection_.active) break;
            }
            bool available = false;
            if (server.has_message(available) != Win32ClipboardPipeServer::Result::ok) break;
            if (available) {
                std::vector<std::uint8_t> data;
                auto deadline = !ready ? ready_deadline : inflight ? inflight->deadline : Clock::now() + 2s;
                const DWORD budget = remaining(deadline);
                if (!budget || server.read(stop_event_, budget, data) != Win32ClipboardPipeServer::Result::ok ||
                    Clock::now() >= deadline) break;
                auto decoded = cp::decode(data, cp::Side::bridge);
                const auto& record = decoded.record;
                if (decoded.outcome == cp::Outcome::disconnect || !session.observe(record, cp::Side::bridge)) break;
                if (record.type == cp::Type::ready) {
                    if (!send({cp::Type::ready_ack, record.seq}, ready_deadline)) break;
                    ready = true;
                    std::lock_guard lock(mutex_);
                    if (WTSGetActiveConsoleSessionId() != console) break;
                    attached_console_ = console;
                    connection_.active = true; ++connection_.epoch;
                } else if (record.type == cp::Type::changed) {
                    std::uint16_t status = decoded.outcome == cp::Outcome::too_large ? 2 :
                                           decoded.outcome == cp::Outcome::invalid_text ? 3 : 0;
                    if (status == 0) {
                        if (!server.active_console_client()) break;
                        std::lock_guard lock(mutex_);
                        validate_console_locked();
                        if (!connection_.active) break;
                        guest_change_ = std::string(record.text.begin(), record.text.end());
                    }
                    if (!send({cp::Type::changed_ack, record.seq, record.generation, status}, deadline)) break;
                } else if (record.type == cp::Type::set_ack) {
                    if (!inflight || Clock::now() >= inflight->deadline) break;
                    std::lock_guard lock(mutex_);
                    if (record.status == 0) guest_change_.reset();
                    inflight->status = record.status; inflight->done = true;
                    if (command_ == inflight) command_.reset();
                    inflight.reset(); changed_.notify_all();
                } else break;
            }
            if (ready && !inflight) {
                {
                    std::lock_guard lock(mutex_);
                    inflight = command_;
                }
                if (inflight) {
                    if (Clock::now() >= inflight->deadline) break;
                    const auto text = std::span(reinterpret_cast<const std::uint8_t*>(inflight->text.data()), inflight->text.size());
                    if (!send({cp::Type::set, next_seq, inflight->generation, 0, text}, inflight->deadline)) break;
                    next_seq = next_seq == std::numeric_limits<std::uint32_t>::max() ? 1 : next_seq + 1;
                }
            }
            WaitForSingleObject(stop_event_, 25);
        }
        detach();
    }
    detach();
}
