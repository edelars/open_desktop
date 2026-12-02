#include "odag_v1.hpp"

#include <algorithm>
#include <array>
#include <stdexcept>

namespace od::agent::odag_v1 {
namespace {

constexpr std::array<std::uint8_t, 4> kMagic{'O', 'D', 'A', 'G'};

constexpr std::array<std::uint32_t, 256> make_crc_table() {
  std::array<std::uint32_t, 256> table{};
  for (std::uint32_t i = 0; i < table.size(); ++i) {
    auto value = i;
    for (int bit = 0; bit < 8; ++bit) {
      value = (value >> 1) ^ ((value & 1) ? 0xEDB88320u : 0u);
    }
    table[i] = value;
  }
  return table;
}

constexpr auto kCrcTable = make_crc_table();

std::uint16_t read_u16(const std::uint8_t* bytes) {
  return static_cast<std::uint16_t>(bytes[0]) |
         (static_cast<std::uint16_t>(bytes[1]) << 8);
}

std::uint32_t read_u32(const std::uint8_t* bytes) {
  return static_cast<std::uint32_t>(bytes[0]) |
         (static_cast<std::uint32_t>(bytes[1]) << 8) |
         (static_cast<std::uint32_t>(bytes[2]) << 16) |
         (static_cast<std::uint32_t>(bytes[3]) << 24);
}

void write_u16(std::uint8_t* bytes, std::uint16_t value) {
  bytes[0] = static_cast<std::uint8_t>(value);
  bytes[1] = static_cast<std::uint8_t>(value >> 8);
}

void write_u32(std::uint8_t* bytes, std::uint32_t value) {
  for (unsigned i = 0; i < 4; ++i) {
    bytes[i] = static_cast<std::uint8_t>(value >> (i * 8));
  }
}

}  // namespace

std::uint32_t crc32(std::span<const std::uint8_t> bytes) noexcept {
  std::uint32_t value = 0xFFFFFFFFu;
  for (const auto byte : bytes) {
    value = kCrcTable[(value ^ byte) & 0xFFu] ^ (value >> 8);
  }
  return value ^ 0xFFFFFFFFu;
}

std::vector<std::uint8_t> encode(const Frame& frame) {
  if (frame.version == 0) throw std::invalid_argument("ODAG version zero");
  if (frame.type == 0) throw std::invalid_argument("ODAG type zero");
  if (frame.payload.size() > kMaxPayload) {
    throw std::length_error("ODAG payload exceeds v1 maximum");
  }

  std::vector<std::uint8_t> bytes(kHeaderSize + frame.payload.size());
  std::copy(kMagic.begin(), kMagic.end(), bytes.begin());
  write_u16(bytes.data() + 4, frame.version);
  write_u16(bytes.data() + 6, frame.type);
  write_u32(bytes.data() + 8, frame.seq);
  write_u32(bytes.data() + 12,
            static_cast<std::uint32_t>(frame.payload.size()));
  write_u32(bytes.data() + 16, crc32(frame.payload));
  write_u32(bytes.data() + 20,
            crc32(std::span<const std::uint8_t>(bytes.data(), 20)));
  std::copy(frame.payload.begin(), frame.payload.end(),
            bytes.begin() + kHeaderSize);
  return bytes;
}

void StreamParser::set_max_payload(std::uint32_t max_payload) {
  if (max_payload < 1'024 || max_payload > kMaxPayload) {
    throw std::out_of_range("ODAG receive limit outside protocol bounds");
  }
  max_payload_ = max_payload;
}

void StreamParser::discard(std::size_t count) {
  count = std::min(count, buffer_.size());
  stats_.dropped_bytes += count;
  buffer_.erase(buffer_.begin(), buffer_.begin() + count);
}

void StreamParser::feed(std::span<const std::uint8_t> bytes,
                        const EventSink& sink) {
  if (!sink) throw std::invalid_argument("ODAG event sink is required");
  for (const auto byte : bytes) {
    // parse_available always leaves fewer than kMaxFrame bytes buffered.
    // A byte is appended only after prior input has been consumed/scanned.
    buffer_.push_back(byte);
    parse_available(sink);
  }
}

void StreamParser::on_byte_timeout(const EventSink& sink) {
  if (!sink) throw std::invalid_argument("ODAG event sink is required");
  if (buffer_.empty()) return;
  ++stats_.byte_timeouts;
  discard(1);
  parse_available(sink);
}

void StreamParser::parse_available(const EventSink& sink) {
  for (;;) {
    if (buffer_.size() < kMagic.size()) return;

    auto magic = std::search(buffer_.begin(), buffer_.end(), kMagic.begin(),
                             kMagic.end());
    if (magic == buffer_.end()) {
      const auto keep = std::min(kMagic.size() - 1, buffer_.size());
      discard(buffer_.size() - keep);
      return;
    }
    if (magic != buffer_.begin()) {
      discard(static_cast<std::size_t>(magic - buffer_.begin()));
    }
    if (buffer_.size() < kHeaderSize) return;

    const auto header_crc = read_u32(buffer_.data() + 20);
    if (crc32(std::span<const std::uint8_t>(buffer_.data(), 20)) !=
        header_crc) {
      ++stats_.bad_header_crc;
      discard(1);
      continue;
    }

    const auto version = read_u16(buffer_.data() + 4);
    if (version == 0) {
      ++stats_.invalid_version;
      discard(1);
      continue;
    }
    const auto payload_size = read_u32(buffer_.data() + 12);
    if (payload_size > max_payload_) {
      ++stats_.oversized;
      const auto type = read_u16(buffer_.data() + 6);
      const auto seq = read_u32(buffer_.data() + 8);
      discard(1);
      if (type != 0x0005) {
        ParseEvent event;
        event.kind = EventKind::payload_too_large;
        event.version = version;
        event.offending_type = type;
        event.seq = seq;
        event.payload_length = payload_size;
        event.detail = max_payload_;
        sink(std::move(event));
      }
      continue;
    }

    const auto frame_size = kHeaderSize + static_cast<std::size_t>(payload_size);
    if (buffer_.size() < frame_size) return;
    const auto payload = std::span<const std::uint8_t>(
        buffer_.data() + kHeaderSize, static_cast<std::size_t>(payload_size));
    if (crc32(payload) != read_u32(buffer_.data() + 16)) {
      ++stats_.bad_payload_crc;
      discard(1);
      continue;
    }

    Frame frame;
    frame.version = version;
    frame.type = read_u16(buffer_.data() + 6);
    frame.seq = read_u32(buffer_.data() + 8);
    frame.payload.assign(payload.begin(), payload.end());
    buffer_.erase(buffer_.begin(), buffer_.begin() + frame_size);
    ParseEvent event;
    event.kind = EventKind::frame;
    event.version = frame.version;
    event.offending_type = frame.type;
    event.seq = frame.seq;
    event.payload_length = payload_size;
    event.frame = std::move(frame);
    sink(std::move(event));
  }
}

}  // namespace od::agent::odag_v1
