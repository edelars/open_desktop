#include "../agent/src/odag_v1.hpp"

#include <cstdlib>
#include <iostream>
#include <span>
#include <string>
#include <vector>

using namespace od::agent::odag_v1;

namespace {

void require(bool condition, const char* message) {
  if (!condition) {
    std::cerr << "FAIL: " << message << '\n';
    std::exit(1);
  }
}

std::vector<std::uint8_t> bytes(const std::string& text) {
  return {text.begin(), text.end()};
}

std::vector<ParseEvent> feed_events(StreamParser& parser,
                                    std::span<const std::uint8_t> input) {
  std::vector<ParseEvent> events;
  parser.feed(input, [&](ParseEvent event) { events.push_back(std::move(event)); });
  return events;
}

std::vector<Frame> only_frames(const std::vector<ParseEvent>& events) {
  std::vector<Frame> frames;
  for (const auto& event : events) {
    if (event.kind == EventKind::frame) frames.push_back(event.frame);
  }
  return frames;
}

std::vector<Frame> feed_frames(StreamParser& parser,
                              const std::vector<std::uint8_t>& input) {
  return only_frames(feed_events(parser, input));
}

void write_u32(std::uint8_t* p, std::uint32_t value) {
  for (int i = 0; i < 4; ++i) p[i] = static_cast<std::uint8_t>(value >> (i * 8));
}

Frame sample(std::uint32_t seq, std::vector<std::uint8_t> payload = {}) {
  return Frame{1, 3, seq, std::move(payload)};
}

void crc_vector() {
  const auto check = bytes("123456789");
  require(crc32(check) == 0xCBF43926u, "CRC32 IEEE check vector");
  require(crc32({}) == 0, "empty CRC32 is zero");
}

void protocol_wire_fixture() {
  Frame ping{1, 3, 1, {0xEF, 0xCD, 0xAB, 0x89, 0x67, 0x45, 0x23, 0x01}};
  const std::vector<std::uint8_t> expected{
      0x4F, 0x44, 0x41, 0x47, 0x01, 0x00, 0x03, 0x00,
      0x01, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00,
      0x47, 0xE2, 0x3B, 0x44, 0x25, 0x98, 0x36, 0xB1,
      0xEF, 0xCD, 0xAB, 0x89, 0x67, 0x45, 0x23, 0x01};
  require(encode(ping) == expected, "protocol PING wire fixture matches");
}

void noise_partial_and_consecutive_frames() {
  StreamParser parser;
  const auto first = encode(sample(10, bytes("first")));
  const auto second = encode(sample(11, bytes("second")));
  std::vector<std::uint8_t> input{0x00, 0x13, 'O', 'D'};
  input.insert(input.end(), first.begin(), first.end());
  input.insert(input.end(), second.begin(), second.end());

  auto frames = only_frames(feed_events(
      parser, std::span<const std::uint8_t>(input.data(), 9)));
  require(frames.empty(), "partial frame is held");
  frames = only_frames(feed_events(
      parser, std::span<const std::uint8_t>(input.data() + 9,
                                            input.size() - 9)));
  require(frames.size() == 2, "two consecutive frames decoded");
  require(frames[0].seq == 10 && frames[1].seq == 11,
          "frame sequence preserved");
  require(frames[0].payload == bytes("first") &&
              frames[1].payload == bytes("second"),
          "frame payloads preserved");
  require(parser.stats().dropped_bytes >= 2, "leading noise counted");
}

void embedded_magic_and_crc_resynchronization() {
  const auto embedded = encode(sample(22, bytes("inner")));
  StreamParser parser;
  const auto ordinary = encode(sample(21, embedded));
  auto frames = feed_frames(parser, ordinary);
  require(frames.size() == 1 && frames[0].seq == 21,
          "magic inside valid payload is not a frame");

  auto corruptible_payload = embedded;
  corruptible_payload.push_back(0xAA);
  auto damaged = encode(sample(23, corruptible_payload));
  damaged.back() ^= 0x80;
  frames = feed_frames(parser, damaged);
  require(frames.size() == 1 && frames[0].seq == 22,
          "inner frame recovered after bad payload CRC");
  require(parser.stats().bad_payload_crc == 1, "bad payload CRC counted");
}

void timeout_resynchronizes_truncated_candidate() {
  const auto inner = encode(sample(31, bytes("nested")));
  auto outer_header = encode(sample(30, std::vector<std::uint8_t>(inner.size() + 4)));
  outer_header.resize(kHeaderSize);
  std::vector<std::uint8_t> truncated = outer_header;
  truncated.insert(truncated.end(), inner.begin(), inner.end());

  StreamParser parser;
  require(feed_frames(parser, truncated).empty(), "truncated outer candidate waits");
  std::vector<ParseEvent> timeout_events;
  parser.on_byte_timeout([&](ParseEvent event) {
    timeout_events.push_back(std::move(event));
  });
  const auto frames = only_frames(timeout_events);
  require(frames.size() == 1 && frames[0].seq == 31,
          "T_BYTE timeout exposes embedded complete frame");
  require(parser.stats().byte_timeouts == 1, "byte timeout counted");
}

void damaged_length_resynchronizes_without_waiting() {
  const auto inner = encode(sample(41, bytes("after bad length")));
  auto bad = encode(sample(40, inner));
  write_u32(bad.data() + 12, static_cast<std::uint32_t>(kMaxPayload + 1));
  write_u32(bad.data() + 20, crc32(std::span<const std::uint8_t>(bad.data(), 20)));

  StreamParser parser;
  const auto events = feed_events(parser, bad);
  const auto frames = only_frames(events);
  require(frames.size() == 1 && frames[0].seq == 41,
          "oversized header is rejected and inner frame recovered");
  require(parser.stats().oversized == 1, "oversized length counted");
}

void receive_limits_and_oversized_error_metadata() {
  StreamParser parser;
  Frame too_large{1, 0x0040, 0x12345678,
                  std::vector<std::uint8_t>(1'025, 0x6B)};
  auto events = feed_events(parser, encode(too_large));
  require(events.size() == 1 &&
              events[0].kind == EventKind::payload_too_large,
          "default 1024-byte cap rejects at validated header");
  require(events[0].version == 1 && events[0].offending_type == 0x0040 &&
              events[0].seq == 0x12345678 &&
              events[0].payload_length == 1'025 && events[0].detail == 1'024,
          "oversized event preserves header metadata and active limit");

  parser.set_max_payload(2'048);
  Frame accepted{1, 0x0040, 70, std::vector<std::uint8_t>(1'500, 0x3C)};
  events = feed_events(parser, encode(accepted));
  require(events.size() == 1 && events[0].kind == EventKind::frame &&
              events[0].frame.payload.size() == 1'500,
          "negotiated larger receive limit accepts payload");

  Frame rejected{1, 0x0040, 71, std::vector<std::uint8_t>(2'049, 0x4D)};
  events = feed_events(parser, encode(rejected));
  require(events.size() == 1 &&
              events[0].kind == EventKind::payload_too_large &&
              events[0].detail == 2'048,
          "changed receive limit is reported in rejection detail");

  Frame oversized_error{1, 0x0005, 0, std::vector<std::uint8_t>(2'049, 0)};
  events = feed_events(parser, encode(oversized_error));
  require(events.empty(), "oversized ERROR is silently suppressed");

  bool rejected_zero_limit = false;
  try {
    parser.set_max_payload(0);
  } catch (const std::out_of_range&) {
    rejected_zero_limit = true;
  }
  require(rejected_zero_limit, "receive limit below protocol floor rejected");
}

void negotiated_limit_can_change_during_same_input() {
  StreamParser parser;
  const auto hello = encode(sample(80));
  const auto larger = encode(
      Frame{1, 0x0003, 81, std::vector<std::uint8_t>(1'500, 0x21)});
  std::vector<std::uint8_t> joined = hello;
  joined.insert(joined.end(), larger.begin(), larger.end());
  std::vector<ParseEvent> events;
  parser.feed(joined, [&](ParseEvent event) {
    events.push_back(event);
    if (event.kind == EventKind::frame && event.frame.seq == 80) {
      parser.set_max_payload(2'048);
    }
  });
  require(events.size() == 2 && events[0].kind == EventKind::frame &&
              events[1].kind == EventKind::frame &&
              events[1].frame.payload.size() == 1'500,
          "event callback changes receive cap before later bytes in same read");
}

void version_zero_is_discarded_and_scan_continues() {
  auto invalid = encode(sample(90, bytes("bad version")));
  invalid[4] = 0;
  invalid[5] = 0;
  write_u32(invalid.data() + 20,
            crc32(std::span<const std::uint8_t>(invalid.data(), 20)));
  const auto good = encode(sample(91, bytes("valid")));
  invalid.insert(invalid.end(), good.begin(), good.end());
  StreamParser parser;
  const auto events = feed_events(parser, invalid);
  const auto frames = only_frames(events);
  require(frames.size() == 1 && frames[0].seq == 91,
          "version zero candidate is discarded and parser resynchronizes");
  require(parser.stats().invalid_version == 1,
          "version zero candidate counted");
}

void maximum_frame() {
  Frame maximum = sample(50, std::vector<std::uint8_t>(kMaxPayload, 0xA5));
  const auto encoded = encode(maximum);
  require(encoded.size() == kMaxFrame, "maximum frame has protocol size");
  StreamParser parser;
  parser.set_max_payload(static_cast<std::uint32_t>(kMaxPayload));
  const auto frames = feed_frames(parser, encoded);
  require(frames.size() == 1 && frames[0].payload.size() == kMaxPayload,
          "maximum payload is decoded");
  require(frames[0].payload.front() == 0xA5 &&
              frames[0].payload.back() == 0xA5,
          "maximum payload boundaries are preserved");
}

void bad_header_resynchronizes() {
  auto bad = encode(sample(60, bytes("ignored")));
  bad[20] ^= 0x01;
  const auto good = encode(sample(61, bytes("good")));
  bad.insert(bad.end(), good.begin(), good.end());
  StreamParser parser;
  const auto events = feed_events(parser, bad);
  const auto frames = only_frames(events);
  require(frames.size() == 1 && frames[0].seq == 61,
          "bad header CRC advances one byte and recovers");
  require(parser.stats().bad_header_crc > 0, "bad header CRC counted");
}

}  // namespace

int main() {
  crc_vector();
  protocol_wire_fixture();
  noise_partial_and_consecutive_frames();
  embedded_magic_and_crc_resynchronization();
  timeout_resynchronizes_truncated_candidate();
  damaged_length_resynchronizes_without_waiting();
  receive_limits_and_oversized_error_metadata();
  negotiated_limit_can_change_during_same_input();
  version_zero_is_discarded_and_scan_continues();
  maximum_frame();
  bad_header_resynchronizes();
  std::cout << "ODAG v1 codec tests passed\n";
}
