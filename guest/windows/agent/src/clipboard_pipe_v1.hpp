#pragma once

#include <cstddef>
#include <cstdint>
#include <span>
#include <vector>

namespace clipboard_pipe_v1 {

constexpr std::size_t max_text = 60000;
constexpr std::size_t max_payload = 60008;
constexpr std::size_t max_record = 60024;

enum class Side { service, bridge };
enum class Type : std::uint16_t { ready = 1, ready_ack, set, set_ack, changed, changed_ack };
enum class Outcome { valid, invalid_text, too_large, disconnect };

// The text view refers to the input record; keep that record alive while using it.
struct Record {
    Type type{};
    std::uint32_t seq{};
    std::uint32_t generation{};
    std::uint16_t status{};
    std::span<const std::uint8_t> text{};
};
struct Decoded { Outcome outcome{Outcome::disconnect}; Record record{}; };

// sender is the actual endpoint that sent the complete message-mode record.
Decoded decode(std::span<const std::uint8_t> bytes, Side sender);
// Encode only values accepted by decode; returns an empty vector on invalid input.
std::vector<std::uint8_t> encode(const Record& record, Side sender);

// Observe every successfully decoded inbound and outbound record, in wire order.
// Invalid text/too-large requests still count and must be acknowledged.
class Session {
public:
    bool observe(const Record& record, Side sender);
private:
    struct Pending { std::uint32_t seq{}; std::uint32_t generation{}; };
    std::uint32_t service_next_{1}, bridge_next_{1};
    Pending ready_{}, set_{}, changed_{};
    bool established_{};
};
}
