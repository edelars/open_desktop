#pragma once

#include <mutex>
#include <new>

// One active or quarantined context. Context::cancel_and_poll() requests
// cancellation and returns true only after every operation is terminal.
// Destruction of the slot intentionally does not destroy a retained context.
template<class Context>
class ClipboardQuarantineSlot {
public:
    ClipboardQuarantineSlot() = default;
    ClipboardQuarantineSlot(const ClipboardQuarantineSlot&) = delete;
    ClipboardQuarantineSlot& operator=(const ClipboardQuarantineSlot&) = delete;

    Context* reserve() {
        std::lock_guard lock(mutex_);
        if (context_ && quarantined_ && context_->cancel_and_poll()) {
            delete context_;
            context_ = nullptr;
            quarantined_ = false;
        }
        if (context_) return nullptr;
        context_ = new (std::nothrow) Context;
        return context_;
    }

    // Called once by the current owner; no allocation occurs on this path.
    void retire(Context* context) {
        std::lock_guard lock(mutex_);
        if (context->cancel_and_poll()) {
            delete context;
            context_ = nullptr;
        } else {
            quarantined_ = true;
        }
    }

private:
    std::mutex mutex_;
    Context* context_{};
    bool quarantined_{};
};
