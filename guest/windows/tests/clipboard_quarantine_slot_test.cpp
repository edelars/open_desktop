#include "../agent/src/clipboard_quarantine_slot.hpp"

#include <cassert>

namespace {
struct FakeContext {
    static inline int destroyed = 0;
    bool read_done = false;
    bool write_done = false;
    int polls = 0;
    ~FakeContext() { ++destroyed; }
    bool cancel_and_poll() {
        ++polls;
        return read_done && write_done;
    }
};
}

int main() {
    ClipboardQuarantineSlot<FakeContext> slot;
    auto* first = slot.reserve();
    assert(first && !slot.reserve()); // An active owner excludes a second owner.
    slot.retire(first);
    assert(first->polls == 1 && FakeContext::destroyed == 0);
    assert(!slot.reserve() && first->polls == 2);
    first->read_done = true;
    assert(!slot.reserve() && first->polls == 3); // Write still owns storage.
    assert(FakeContext::destroyed == 0);
    first->write_done = true;
    auto* second = slot.reserve();
    assert(second && FakeContext::destroyed == 1); // Physical retirement precedes admission.
    second->read_done = second->write_done = true;
    slot.retire(second); // Terminal before quarantine: close immediately.
    assert(FakeContext::destroyed == 2);
    auto* third = slot.reserve();
    assert(third);
    third->read_done = third->write_done = true;
    slot.retire(third);
    assert(FakeContext::destroyed == 3);

    FakeContext* retained;
    {
        ClipboardQuarantineSlot<FakeContext> ending_slot;
        retained = ending_slot.reserve();
        assert(retained);
        ending_slot.retire(retained);
    }
    assert(FakeContext::destroyed == 3); // Slot destruction never deletes pending storage.
    // The fake has no kernel owner; release it explicitly for this native test.
    delete retained;
    assert(FakeContext::destroyed == 4);
}
