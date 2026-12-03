#pragma once

#include "clipboard_bridge_state.hpp"
#include <cstdint>
#include <string>
#include <utility>

// Shared is protected by Lock. Clipboard operations run without that lock, but
// retain the lease across callbacks and detach until the synchronous API returns.
namespace clipboard_bridge {
template<class Shared, class Lock>
bool reconnect_admitted(Shared& shared) {
    Lock lock(shared);
    return !shared.ui_busy;
}

template<class Shared, class Lock, class Clipboard, class Platform>
struct Ui {
    explicit Ui(Shared& state) : shared(state) {}
    Shared& shared;
    Clipboard clipboard;
    bool echo = false;
    std::uint64_t echo_epoch = 0;
    std::string echo_text;

    struct Lease {
        Shared& shared;
        bool held = false;
        explicit Lease(Shared& state) : shared(state) {}
        bool acquire() { // caller holds shared lock
            if (shared.ui_busy || !shared.active || Platform::stopped(shared)) return false;
            shared.ui_busy = held = true;
            return true;
        }
        ~Lease() {
            if (held) { Lock lock(shared); shared.ui_busy = false; }
        }
    };

    void change() {
        Lease lease(shared);
        std::uint64_t epoch;
        {
            Lock lock(shared);
            if (!lease.acquire()) return;
            epoch = shared.epoch;
        }
        std::string text;
        if (clipboard.read(text) != Clipboard::Result::ok) return;
        Lock lock(shared);
        if (!shared.active || shared.epoch != epoch || Platform::stopped(shared)) return;
        if (echo && echo_epoch == epoch && text == echo_text) return;
        echo = false;
        echo_text.clear();
        shared.latest = std::move(text);
        shared.changed = true;
        ++shared.change_revision;
        Platform::wake(shared);
    }

    void work() {
        std::uint64_t epoch;
        Token token{};
        std::string set_text;
        {
            Lease lease(shared);
            {
                Lock lock(shared);
                if (!shared.active || shared.ui_busy || Platform::stopped(shared)) return;
                epoch = shared.epoch;
                if (shared.set.begin(Platform::now(), token, set_text)) {
                    if (!lease.acquire() || !shared.set.can_write(Platform::now(), token)) return;
                }
            }
            if (token.seq) {
                const auto result = clipboard.write(set_text);
                Lock lock(shared);
                if (!shared.active || shared.epoch != epoch || Platform::stopped(shared)) return;
                const std::uint16_t status = result == Clipboard::Result::ok ? 0 :
                    result == Clipboard::Result::too_large ? 2 :
                    result == Clipboard::Result::invalid_text ? 3 : 4;
                if (!shared.set.finish(Platform::now(), token, status)) return;
                if (status == 0) {
                    shared.changed = false;
                    shared.latest.clear();
                    ++shared.change_revision;
                    echo = true;
                    echo_epoch = epoch;
                    echo_text = std::move(set_text);
                }
                Platform::wake(shared);
            }
        }
        Lease lease(shared);
        std::uint64_t revision;
        {
            Lock lock(shared);
            if (!shared.active || shared.epoch != epoch || !shared.snapshot || !lease.acquire()) return;
            revision = shared.change_revision;
        }
        std::string text;
        if (clipboard.read(text) != Clipboard::Result::ok) return;
        Lock lock(shared);
        if (!shared.active || shared.epoch != epoch || !shared.snapshot || Platform::stopped(shared)) return;
        shared.snapshot = false;
        if (shared.change_revision == revision) {
            shared.latest = std::move(text);
            shared.changed = true;
            ++shared.change_revision;
            Platform::wake(shared);
        }
    }
};
}
