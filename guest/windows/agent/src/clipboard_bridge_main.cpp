#include "clipboard_pipe_v1.hpp"
#include "clipboard_bridge_state.hpp"
#include "clipboard_bridge_ui.hpp"
#include "win32_clipboard.h"
#include "win32_clipboard_pipe_client.h"

#include <windows.h>

#include <cstdint>
#include <limits>
#include <string>
#include <utility>
#include <vector>

namespace {
using clipboard_pipe_v1::Record;
using clipboard_pipe_v1::Type;
using Client = Win32ClipboardPipeClient;
constexpr UINT work_message = WM_APP + 1;
constexpr DWORD io_timeout = 2000;
constexpr DWORD poll_interval = 25;

std::uint32_t next(std::uint32_t value) {
    return value == std::numeric_limits<std::uint32_t>::max() ? 1 : value + 1;
}

struct Shared {
    CRITICAL_SECTION lock;
    HANDLE stop = nullptr;
    HANDLE wake = nullptr;
    DWORD ui_thread = 0;
    bool active = false;
    bool ui_busy = false;
    std::uint64_t epoch = 0;
    std::uint64_t change_revision = 0;
    bool snapshot = false;
    bool changed = false;
    std::string latest;
    clipboard_bridge::SetState set;
};

struct Lock {
    explicit Lock(Shared& shared) : shared_(shared) { EnterCriticalSection(&shared_.lock); }
    ~Lock() { LeaveCriticalSection(&shared_.lock); }
    Shared& shared_;
};

struct UiPlatform {
    static std::uint64_t now() { return GetTickCount64(); }
    static bool stopped(Shared& shared) { return WaitForSingleObject(shared.stop, 0) != WAIT_TIMEOUT; }
    static void wake(Shared& shared) { SetEvent(shared.wake); }
};

struct Ui : clipboard_bridge::Ui<Shared, Lock, open_desktop::Win32Clipboard, UiPlatform> {
    explicit Ui(Shared& state) : clipboard_bridge::Ui<Shared, Lock, open_desktop::Win32Clipboard, UiPlatform>(state) {}
    static void callback(void* context) { static_cast<Ui*>(context)->change(); }
};

bool post_ui(Shared& shared) { return PostThreadMessageW(shared.ui_thread, work_message, 0, 0) != FALSE; }

void reset(Shared& shared) {
    Lock lock(shared);
    ++shared.epoch;
    shared.active = false;
    shared.snapshot = shared.changed = false;
    shared.set.reset();
    shared.latest.clear();
}

bool run_session(Shared& shared, Client& client) {
    Record ready{};
    ready.type = Type::ready;
    ready.seq = 1;
    const ULONGLONG ready_deadline = GetTickCount64() + io_timeout;
    if (client.write(shared.stop, io_timeout, ready).status != Client::Status::ok) return false;
    std::vector<std::uint8_t> storage;
    clipboard_pipe_v1::Decoded decoded;
    bool established = false, pending = false;
    ULONGLONG changed_deadline = 0;
    std::uint32_t sequence = 2, generation = 1;
    const auto budget = [&]() -> DWORD {
        const ULONGLONG now = GetTickCount64();
        Lock lock(shared);
        const auto remaining = clipboard_bridge::budget(now, io_timeout,
            !established ? ready_deadline : 0, pending ? changed_deadline : 0,
            shared.set.phase != clipboard_bridge::SetState::Phase::idle ? shared.set.deadline : 0);
        if (!remaining && established) {
            ++shared.epoch;
            shared.active = false;
            shared.snapshot = shared.changed = false;
            shared.latest.clear();
            shared.set.reset();
        }
        return static_cast<DWORD>(remaining);
    };
    while (WaitForSingleObject(shared.stop, 0) == WAIT_TIMEOUT) {
        if (!budget()) return false;
        bool available = false;
        if (client.has_message(available).status != Client::Status::ok) return false;
        if (available) {
            const DWORD timeout = budget();
            if (!timeout) return false;
            const auto result = client.read(shared.stop, timeout, storage, decoded);
            if (result.status != Client::Status::ok || !budget()) return false;
            const auto& record = decoded.record;
            if (!established) {
                if (record.type != Type::ready_ack) return false;
                established = true;
                {
                    Lock lock(shared);
                    ++shared.epoch;
                    shared.active = true;
                    shared.snapshot = true;
                }
                if (!post_ui(shared)) return false;
            } else if (record.type == Type::changed_ack) {
                pending = false;
            } else if (record.type == Type::set) {
                {
                    Lock lock(shared);
                    std::string text;
                    if (result.outcome == clipboard_pipe_v1::Outcome::valid)
                        text.assign(reinterpret_cast<const char*>(record.text.data()), record.text.size());
                    if (!shared.set.accept(GetTickCount64(), record.seq, record.generation, std::move(text))) return false;
                    if (result.outcome != clipboard_pipe_v1::Outcome::valid) {
                        clipboard_bridge::Token token{};
                        std::string unused;
                        if (!shared.set.begin(GetTickCount64(), token, unused) ||
                            !shared.set.finish(GetTickCount64(), token,
                                result.outcome == clipboard_pipe_v1::Outcome::too_large ? 2 : 3)) return false;
                    }
                }
                if (!post_ui(shared)) return false;
            } else return false;
        }
        if (established) {
            Record outgoing{};
            std::string text;
            {
                Lock lock(shared);
                if (shared.set.phase == clipboard_bridge::SetState::Phase::done) {
                    outgoing.type = Type::set_ack;
                    outgoing.seq = shared.set.seq;
                    outgoing.generation = shared.set.generation;
                    outgoing.status = shared.set.status;
                } else if (!pending && shared.set.phase == clipboard_bridge::SetState::Phase::idle && shared.changed) {
                    outgoing.type = Type::changed;
                    outgoing.seq = sequence;
                    outgoing.generation = generation;
                    text = std::move(shared.latest);
                    shared.changed = false;
                }
            }
            if (outgoing.seq) {
                if (outgoing.type == Type::changed) {
                    outgoing.text = {reinterpret_cast<const std::uint8_t*>(text.data()), text.size()};
                    sequence = next(sequence);
                    generation = next(generation);
                    pending = true;
                    changed_deadline = GetTickCount64() + io_timeout;
                }
                const DWORD timeout = budget();
                if (!timeout || client.write(shared.stop, timeout, outgoing).status != Client::Status::ok) return false;
                if (outgoing.type == Type::set_ack) {
                    Lock lock(shared);
                    const clipboard_bridge::Token token{shared.set.epoch, outgoing.seq, outgoing.generation};
                    if (!shared.set.acknowledge(GetTickCount64(), token)) return false;
                }
            }
        }
        HANDLE events[] = {shared.stop, shared.wake};
        const DWORD remaining = budget();
        if (!remaining) return false;
        const DWORD wait = remaining < poll_interval ? remaining : poll_interval;
        if (WaitForMultipleObjects(2, events, FALSE, wait) == WAIT_FAILED) return false;
    }
    return false;
}

DWORD WINAPI pipe_worker(void* context) {
    auto& shared = *static_cast<Shared*>(context);
    Client client;
    while (WaitForSingleObject(shared.stop, 0) == WAIT_TIMEOUT) {
        if (!clipboard_bridge::reconnect_admitted<Shared, Lock>(shared)) {
            if (WaitForSingleObject(shared.stop, poll_interval) != WAIT_TIMEOUT) break;
            continue;
        }
        if (client.connect(shared.stop, io_timeout).status == Client::Status::ok)
            run_session(shared, client);
        reset(shared);
        client.close();
        if (WaitForSingleObject(shared.stop, 500) != WAIT_TIMEOUT) break;
    }
    return 0;
}

bool unelevated() {
    HANDLE token = nullptr;
    if (!OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &token)) return false;
    TOKEN_ELEVATION elevation{};
    DWORD size = 0;
    const BOOL ok = GetTokenInformation(token, TokenElevation, &elevation, sizeof(elevation), &size);
    CloseHandle(token);
    return ok && !elevation.TokenIsElevated;
}
}

int WINAPI wWinMain(HINSTANCE, HINSTANCE, PWSTR, int) {
    if (!unelevated()) return 1;
    Shared shared;
    InitializeCriticalSection(&shared.lock);
    shared.stop = CreateEventW(nullptr, TRUE, FALSE, nullptr);
    shared.wake = CreateEventW(nullptr, FALSE, FALSE, nullptr);
    if (!shared.stop || !shared.wake) {
        if (shared.stop) CloseHandle(shared.stop);
        if (shared.wake) CloseHandle(shared.wake);
        DeleteCriticalSection(&shared.lock);
        return 1;
    }
    int exit_code = 1;
    {
        Ui ui{shared};
        MSG message{};
        PeekMessageW(&message, nullptr, WM_USER, WM_USER, PM_NOREMOVE);
        shared.ui_thread = GetCurrentThreadId();
        const UINT_PTR timer = SetTimer(nullptr, 0, 250, nullptr);
        if (timer && ui.clipboard.start(Ui::callback, &ui)) {
            HANDLE worker = CreateThread(nullptr, 0, pipe_worker, &shared, 0, nullptr);
            if (worker) {
                BOOL status;
                while ((status = GetMessageW(&message, nullptr, 0, 0)) > 0) {
                    if ((message.message == work_message ||
                         (message.message == WM_TIMER && message.wParam == timer)) && !message.hwnd) ui.work();
                    else { TranslateMessage(&message); DispatchMessageW(&message); }
                }
                exit_code = status == 0 ? 0 : 1;
                SetEvent(shared.stop);
                // The pipe worker retains unfinished I/O in quarantine before exiting.
                WaitForSingleObject(worker, INFINITE);
                CloseHandle(worker);
            }
        }
        if (timer) KillTimer(nullptr, timer);
    }
    CloseHandle(shared.wake);
    CloseHandle(shared.stop);
    DeleteCriticalSection(&shared.lock);
    return exit_code;
}
