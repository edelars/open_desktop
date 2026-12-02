#include "clipboard_pipe_v1.hpp"

#include <limits>

namespace clipboard_pipe_v1 {
namespace {
std::uint16_t u16(std::span<const std::uint8_t> b, std::size_t p) {
    return static_cast<std::uint16_t>(static_cast<unsigned>(b[p]) | (static_cast<unsigned>(b[p + 1]) << 8));
}
std::uint32_t u32(std::span<const std::uint8_t> b, std::size_t p) {
    return static_cast<std::uint32_t>(b[p]) | (static_cast<std::uint32_t>(b[p + 1]) << 8) |
           (static_cast<std::uint32_t>(b[p + 2]) << 16) | (static_cast<std::uint32_t>(b[p + 3]) << 24);
}
void put16(std::vector<std::uint8_t>& b, std::uint16_t n) {
    b.push_back(static_cast<std::uint8_t>(n)); b.push_back(static_cast<std::uint8_t>(n >> 8));
}
void put32(std::vector<std::uint8_t>& b, std::uint32_t n) {
    put16(b, static_cast<std::uint16_t>(n)); put16(b, static_cast<std::uint16_t>(n >> 16));
}
bool utf8(std::span<const std::uint8_t> text) {
    for (std::size_t i = 0; i < text.size();) {
        const auto c = text[i++];
        if (c == 0 || c == 13) return false;
        if (c < 0x80) continue;
        unsigned count; std::uint32_t value; std::uint32_t minimum;
        if (c >= 0xc2 && c <= 0xdf) { count = 1; value = c & 0x1f; minimum = 0x80; }
        else if (c >= 0xe0 && c <= 0xef) { count = 2; value = c & 0x0f; minimum = 0x800; }
        else if (c >= 0xf0 && c <= 0xf4) { count = 3; value = c & 7; minimum = 0x10000; }
        else return false;
        if (text.size() - i < count) return false;
        for (unsigned j = 0; j < count; ++j) {
            const auto next = text[i++];
            if ((next & 0xc0) != 0x80) return false;
            value = (value << 6) | (next & 0x3f);
        }
        if (value < minimum || value > 0x10ffff || (value >= 0xd800 && value <= 0xdfff)) return false;
    }
    return true;
}
bool direction(Type t, Side sender) {
    const bool from_bridge = t == Type::ready || t == Type::set_ack || t == Type::changed;
    return from_bridge == (sender == Side::bridge);
}
}
Decoded decode(std::span<const std::uint8_t> b, Side sender) {
    Decoded result;
    if (b.size() < 16 || b.size() > max_record || b[0] != 'O' || b[1] != 'D' || b[2] != 'C' || b[3] != 'B' || u16(b, 4) != 1) return result;
    const auto raw_type = u16(b, 6);
    if (raw_type < 1 || raw_type > 6 || u32(b, 8) == 0) return result;
    const auto length = u32(b, 12);
    if (length > max_payload || b.size() != 16 + static_cast<std::size_t>(length)) return result;
    Record r; r.type = static_cast<Type>(raw_type); r.seq = u32(b, 8);
    if (!direction(r.type, sender)) return result;
    if (r.type == Type::ready || r.type == Type::ready_ack) {
        if (length != 0) return result;
    } else if (r.type == Type::set || r.type == Type::changed) {
        if (length < 8) return result;
        r.generation = u32(b, 16);
        const auto text_length = u32(b, 20);
        if (r.generation == 0 || text_length != length - 8) return result;
        r.text = b.subspan(24, text_length);
        result.record = r;
        if (text_length > max_text) { result.outcome = Outcome::too_large; return result; }
        if (!utf8(r.text)) { result.outcome = Outcome::invalid_text; return result; }
    } else {
        if (length != 8) return result;
        r.generation = u32(b, 16); r.status = u16(b, 20);
        if (r.generation == 0 || r.status > 4 || u16(b, 22) != 0) return result;
    }
    result.record = r; result.outcome = Outcome::valid; return result;
}
std::vector<std::uint8_t> encode(const Record& r, Side sender) {
    const auto raw = static_cast<std::uint16_t>(r.type);
    if (raw < 1 || raw > 6 || !direction(r.type, sender) || r.seq == 0) return {};
    const bool text = r.type == Type::set || r.type == Type::changed;
    const bool ack = r.type == Type::set_ack || r.type == Type::changed_ack;
    if ((text && (r.generation == 0 || r.text.size() > max_text || !utf8(r.text))) ||
        (ack && (r.generation == 0 || r.status > 4))) return {};
    std::vector<std::uint8_t> b;
    b.reserve(16 + (text ? 8 + r.text.size() : (ack ? 8 : 0)));
    b.insert(b.end(), {'O', 'D', 'C', 'B'}); put16(b, 1); put16(b, raw); put32(b, r.seq);
    put32(b, static_cast<std::uint32_t>(text ? 8 + r.text.size() : (ack ? 8 : 0)));
    if (text) { put32(b, r.generation); put32(b, static_cast<std::uint32_t>(r.text.size())); b.insert(b.end(), r.text.begin(), r.text.end()); }
    if (ack) { put32(b, r.generation); put16(b, r.status); put16(b, 0); }
    return b;
}
bool Session::observe(const Record& r, Side sender) {
    const auto raw = static_cast<std::uint16_t>(r.type);
    if (raw < 1 || raw > 6 || !direction(r.type, sender) || r.seq == 0) return false;
    if (r.type == Type::ready) {
        if (established_ || ready_.seq || r.seq != bridge_next_) return false;
        ready_ = {r.seq, 0}; bridge_next_ = r.seq == std::numeric_limits<std::uint32_t>::max() ? 1 : r.seq + 1; return true;
    }
    if (r.type == Type::ready_ack) {
        if (established_ || !ready_.seq || ready_.seq != r.seq) return false;
        ready_ = {}; established_ = true; return true;
    }
    if (!established_) return false;
    if (r.type == Type::set || r.type == Type::changed) {
        auto& pending = r.type == Type::set ? set_ : changed_;
        auto& next = sender == Side::service ? service_next_ : bridge_next_;
        if (pending.seq || r.seq != next || r.generation == 0) return false;
        pending = {r.seq, r.generation}; next = r.seq == std::numeric_limits<std::uint32_t>::max() ? 1 : r.seq + 1; return true;
    }
    auto& pending = r.type == Type::set_ack ? set_ : changed_;
    if (!pending.seq || pending.seq != r.seq || pending.generation != r.generation || r.status > 4) return false;
    pending = {}; return true;
}
}
