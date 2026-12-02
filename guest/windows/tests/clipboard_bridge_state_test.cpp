#include "../agent/src/clipboard_bridge_state.hpp"
#include <cassert>
#include <string>
using clipboard_bridge::SetState;
using clipboard_bridge::Token;
using clipboard_bridge::budget;
int main() {
    SetState s;
    Token t{};
    std::string text;
    assert(s.accept(100, 7, 9, "hello"));
    assert(!s.accept(101, 8, 10, "other"));
    assert(budget(100, 2000, 0, 0, s.deadline) == 2000);
    assert(budget(100, 2000, 1600, 1300, s.deadline) == 1200);
    assert(budget(2099, 2000, 0, 0, s.deadline) == 1);
    assert(budget(2100, 2000, 0, 0, s.deadline) == 0);
    assert(!s.begin(2100, t, text));
    s.reset();
    assert(s.text.empty());
    assert(s.accept(3000, 7, 9, "hello"));
    assert(s.begin(4999, t, text) && text == "hello");
    assert(s.can_write(4999, t));
    assert(!s.finish(5000, t, 0));
    s.reset();
    assert(s.accept(6000, 7, 9, "new"));
    Token current{};
    assert(s.begin(6001, current, text) && text == "new");
    assert(!s.finish(6002, t, 0));
    assert(s.finish(6002, current, 0));
    assert(s.status == 0 && s.seq == 7 && s.generation == 9 && text == "new");
    assert(!s.acknowledge(8000, current));
    assert(s.acknowledge(7999, current));
    assert(s.phase == SetState::Phase::idle && s.text.empty());
    assert(s.accept(9000, 8, 10, "discard"));
    s.reset();
    assert(s.text.empty());
    // A transport failure detaches before potentially delayed close; a UI
    // completion arriving during that close cannot publish its old result.
    assert(s.accept(9500, 11, 12, "pending"));
    Token during_close{};
    assert(s.begin(9501, during_close, text));
    s.reset();
    const auto fake_delayed_close = [&] { assert(!s.finish(9502, during_close, 0)); };
    fake_delayed_close();
    assert(s.accept(10000, 8, 10, ""));
    assert(s.begin(10000, current, text) && text.empty());
    assert(s.finish(10001, current, 4) && s.status == 4);
    assert(s.acknowledge(10002, current));
}
