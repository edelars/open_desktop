#pragma once

#include <cstddef>
#include <cstdint>
#include <functional>
#include <span>
#include <vector>

namespace od::agent::odag_v1 {

inline constexpr std::size_t kHeaderSize = 24;
inline constexpr std::size_t kMaxPayload = 61'440;
inline constexpr std::size_t kMaxFrame = kHeaderSize + kMaxPayload;
inline constexpr std::uint16_t kVersion = 1;

struct Frame {
  std::uint16_t version{kVersion};
  std::uint16_t type{};
  std::uint32_t seq{};
  std::vector<std::uint8_t> payload;
};

struct ParserStats {
  std::uint64_t dropped_bytes{};
  std::uint64_t bad_header_crc{};
  std::uint64_t bad_payload_crc{};
  std::uint64_t invalid_version{};
  std::uint64_t oversized{};
  std::uint64_t byte_timeouts{};
};

enum class EventKind { frame, payload_too_large };

struct ParseEvent {
  EventKind kind{EventKind::frame};
  Frame frame;
  std::uint16_t version{};
  std::uint16_t offending_type{};
  std::uint32_t seq{};
  std::uint32_t payload_length{};
  std::uint32_t detail{};
};

using EventSink = std::function<void(ParseEvent)>;

std::uint32_t crc32(std::span<const std::uint8_t> bytes) noexcept;
std::vector<std::uint8_t> encode(const Frame& frame);

// Feed arbitrary stream fragments. Events are delivered synchronously, keeping
// pending state bounded and allowing the sink to change the receive limit before
// later bytes in the same input span are parsed. Memory use is bounded by one
// maximum frame. The transport must call on_byte_timeout() after T_BYTE without
// a received byte; the parser then resumes scanning after the candidate's first
// byte.
class StreamParser {
 public:
  void feed(std::span<const std::uint8_t> bytes, const EventSink& sink);
  void on_byte_timeout(const EventSink& sink);
  void set_max_payload(std::uint32_t max_payload);
  std::uint32_t max_payload() const noexcept { return max_payload_; }
  const ParserStats& stats() const noexcept { return stats_; }

 private:
  void parse_available(const EventSink& sink);
  void discard(std::size_t count);

  std::vector<std::uint8_t> buffer_;
  ParserStats stats_;
  std::uint32_t max_payload_{1'024};
};

}  // namespace od::agent::odag_v1
