#include "../agent/src/clipboard_bridge_ui.hpp"
#include <cassert>
#include <functional>
#include <string>
#include <utility>

struct Shared {
    bool active = true, ui_busy = false, snapshot = false, changed = false, stop = false;
    std::uint64_t epoch = 1, change_revision = 0, now = 0;
    std::string latest;
    clipboard_bridge::SetState set;
};
struct Lock { explicit Lock(Shared&) {} };
struct Platform {
    static inline Shared* state;
    static std::uint64_t now() { return state->now; }
    static bool stopped(Shared& s) { return s.stop; }
    static void wake(Shared&) {}
};
struct Clipboard {
    enum class Result { ok, too_large, invalid_text, error };
    std::function<void()> during;
    Result result = Result::ok;
    int reads = 0, writes = 0;
    Result read(std::string& text) { ++reads; if (during) during(); text = "old"; return result; }
    Result write(const std::string&) { ++writes; if (during) during(); return result; }
};
using Ui = clipboard_bridge::Ui<Shared, Lock, Clipboard, Platform>;
static bool admitted(Shared& s) { return clipboard_bridge::reconnect_admitted<Shared, Lock>(s); }
static void detach(Shared& s) { ++s.epoch; s.active = s.snapshot = s.changed = false; s.latest.clear(); s.set.reset(); }

int main() {
    for (int kind = 0; kind != 3; ++kind) for (bool fail : {false, true}) {
        Shared s; Platform::state = &s; Ui ui(s);
        s.snapshot = kind == 2;
        if (kind == 1) assert(s.set.accept(0, 1, 1, "set"));
        ui.clipboard.result = fail ? Clipboard::Result::error : Clipboard::Result::ok;
        ui.clipboard.during = [&] {
            assert(!admitted(s));
            const int reads = ui.clipboard.reads;
            ui.change(); ui.work(); // synchronous reentrant notifications are declined
            assert(ui.clipboard.reads == reads);
            detach(s);
            assert(!admitted(s));
            s.stop = true; // worker polling can observe stop while lease is held
            assert(Platform::stopped(s));
        };
        if (kind == 0) ui.change(); else ui.work();
        assert(admitted(s) && !s.changed && s.latest.empty());
        assert(s.set.phase == clipboard_bridge::SetState::Phase::idle);
        s.stop = false; s.active = true; ++s.epoch; s.snapshot = true;
        ui.clipboard.during = {}; ui.clipboard.result = Clipboard::Result::ok;
        ui.work();
        assert(s.changed && s.latest == "old" && !s.snapshot);
    }
    Shared s; Platform::state = &s; Ui ui(s);
    assert(s.set.accept(0, 1, 1, "expired")); s.now = 2000;
    ui.work(); assert(ui.clipboard.writes == 0 && admitted(s));
}
