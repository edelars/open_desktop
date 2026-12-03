#pragma once

#include <algorithm>
#include <cstdint>
#include <string>
#include <utility>

// All methods are called under the bridge shared lock. Times are monotonic milliseconds.
namespace clipboard_bridge {
struct Token { std::uint64_t epoch; std::uint32_t seq, generation; };
struct SetState {
    enum class Phase { idle, queued, writing, done };
    std::uint64_t epoch = 0, deadline = 0;
    std::uint32_t seq = 0, generation = 0;
    std::uint16_t status = 0;
    Phase phase = Phase::idle;
    std::string text;

    void reset() { ++epoch; deadline = 0; seq = generation = 0; status = 0; phase = Phase::idle; text.clear(); }
    bool expired(std::uint64_t now) const { return phase != Phase::idle && now >= deadline; }
    bool accept(std::uint64_t now, std::uint32_t s, std::uint32_t g, std::string value) {
        if (phase != Phase::idle || !s || !g) return false;
        deadline = now + 2000; seq = s; generation = g; text = std::move(value); phase = Phase::queued; return true;
    }
    bool matches(Token t) const { return t.epoch == epoch && t.seq == seq && t.generation == generation; }
    bool begin(std::uint64_t now, Token& token, std::string& value) {
        if (phase != Phase::queued || expired(now)) return false;
        token = {epoch, seq, generation}; value = std::move(text); phase = Phase::writing; return true;
    }
    bool can_write(std::uint64_t now, Token token) const { return phase == Phase::writing && matches(token) && !expired(now); }
    bool finish(std::uint64_t now, Token token, std::uint16_t result) {
        if (!can_write(now, token)) return false;
        status = result; phase = Phase::done; return true;
    }
    bool acknowledge(std::uint64_t now, Token token) {
        if (phase != Phase::done || !matches(token) || expired(now)) return false;
        deadline = 0; seq = generation = 0; status = 0; text.clear(); phase = Phase::idle; return true;
    }
};
inline std::uint64_t budget(std::uint64_t now, std::uint64_t maximum,
                            std::uint64_t ready, std::uint64_t changed, std::uint64_t set) {
    for (auto deadline : {ready, changed, set}) {
        if (deadline) {
            if (now >= deadline) return 0;
            maximum = std::min(maximum, deadline - now);
        }
    }
    return maximum;
}
}
