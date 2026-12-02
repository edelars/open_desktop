#include "agent_session.hpp"

#include <algorithm>
#include <cstring>
#include <limits>
#include <stdexcept>
#include <string_view>
#include <utility>

namespace od::agent {
namespace {

using odag_v1::Frame;

constexpr std::uint16_t kHello = 0x0001;
constexpr std::uint16_t kCapabilities = 0x0002;
constexpr std::uint16_t kPing = 0x0003;
constexpr std::uint16_t kPong = 0x0004;
constexpr std::uint16_t kError = 0x0005;
constexpr std::uint16_t kTimeSync = 0x0010;
constexpr std::uint16_t kTimeSyncAck = 0x0011;
constexpr std::uint16_t kShutdownRequest = 0x0020;
constexpr std::uint16_t kShutdownAck = 0x0021;
constexpr std::uint16_t kShutdownDone = 0x0022;
constexpr std::uint64_t kNsPerSecond = 1'000'000'000ull;
constexpr std::uint64_t kHelloRetryNs = 2 * kNsPerSecond;
constexpr std::uint64_t kHelloSlowRetryNs = 10 * kNsPerSecond;
constexpr std::uint64_t kHostAbsentNs = 60 * kNsPerSecond;
constexpr std::uint64_t kTimeThresholdNs = kNsPerSecond;
constexpr std::uint32_t kErrorUnsupportedVersion = 1;
constexpr std::uint32_t kErrorUnsupportedType = 2;
constexpr std::uint32_t kErrorInvalidPayload = 3;
constexpr std::uint32_t kErrorNotReady = 5;

std::uint16_t read_u16(const std::uint8_t* p) {
  return static_cast<std::uint16_t>(p[0]) |
         (static_cast<std::uint16_t>(p[1]) << 8);
}

std::uint32_t read_u32(const std::uint8_t* p) {
  return static_cast<std::uint32_t>(p[0]) |
         (static_cast<std::uint32_t>(p[1]) << 8) |
         (static_cast<std::uint32_t>(p[2]) << 16) |
         (static_cast<std::uint32_t>(p[3]) << 24);
}

std::uint64_t read_u64(const std::uint8_t* p) {
  return static_cast<std::uint64_t>(read_u32(p)) |
         (static_cast<std::uint64_t>(read_u32(p + 4)) << 32);
}

std::int64_t read_i64(const std::uint8_t* p) {
  const auto bits = read_u64(p);
  std::int64_t value{};
  static_assert(sizeof(value) == sizeof(bits));
  std::memcpy(&value, &bits, sizeof(value));
  return value;
}

void write_u16(std::uint8_t* p, std::uint16_t value) {
  p[0] = static_cast<std::uint8_t>(value);
  p[1] = static_cast<std::uint8_t>(value >> 8);
}

void write_u32(std::uint8_t* p, std::uint32_t value) {
  for (unsigned i = 0; i < 4; ++i) p[i] = static_cast<std::uint8_t>(value >> (8 * i));
}

void write_u64(std::uint8_t* p, std::uint64_t value) {
  for (unsigned i = 0; i < 8; ++i) p[i] = static_cast<std::uint8_t>(value >> (8 * i));
}

void write_i64(std::uint8_t* p, std::int64_t value) {
  std::uint64_t bits{};
  std::memcpy(&bits, &value, sizeof(bits));
  write_u64(p, bits);
}

bool valid_utf8_no_nul(const std::uint8_t* p, std::size_t size) {
  std::size_t i = 0;
  while (i < size) {
    const auto first = p[i++];
    if (first == 0) return false;
    if (first < 0x80) continue;
    std::uint32_t code{};
    unsigned trailing{};
    if ((first & 0xE0) == 0xC0) {
      code = first & 0x1F;
      trailing = 1;
      if (code < 2) return false;
    } else if ((first & 0xF0) == 0xE0) {
      code = first & 0x0F;
      trailing = 2;
    } else if ((first & 0xF8) == 0xF0) {
      code = first & 0x07;
      trailing = 3;
      if (code > 4) return false;
    } else {
      return false;
    }
    if (size - i < trailing) return false;
    for (unsigned j = 0; j < trailing; ++j) {
      const auto next = p[i++];
      if ((next & 0xC0) != 0x80) return false;
      code = (code << 6) | (next & 0x3F);
    }
    if ((trailing == 2 && code < 0x800) ||
        (trailing == 3 && code < 0x10000) || code > 0x10FFFF ||
        (code >= 0xD800 && code <= 0xDFFF)) {
      return false;
    }
  }
  return true;
}

bool add_elapsed(std::int64_t base, std::uint64_t elapsed,
                 std::int64_t& result) {
  if (elapsed > static_cast<std::uint64_t>(std::numeric_limits<std::int64_t>::max()) ||
      base > std::numeric_limits<std::int64_t>::max() -
                 static_cast<std::int64_t>(elapsed)) {
    return false;
  }
  result = base + static_cast<std::int64_t>(elapsed);
  return true;
}

bool difference(std::int64_t left, std::int64_t right, std::int64_t& result) {
  if ((right < 0 && left > std::numeric_limits<std::int64_t>::max() + right) ||
      (right > 0 && left < std::numeric_limits<std::int64_t>::min() + right)) {
    return false;
  }
  result = left - right;
  return true;
}

bool known_type(std::uint16_t type) {
  return type == kHello || type == kCapabilities || type == kPing ||
         type == kPong || type == kError || type == kTimeSync ||
         type == kTimeSyncAck || type == kShutdownRequest ||
         type == kShutdownAck || type == kShutdownDone ||
         (type >= 0x0030 && type <= 0x0031) ||
         (type >= 0x0040 && type <= 0x0046);
}

}  // namespace

AgentSession::AgentSession(AgentPlatform& platform, AgentSessionConfig config)
    : platform_(platform), config_(std::move(config)) {
  if (config_.max_payload < 1024 || config_.max_payload > odag_v1::kMaxPayload ||
      config_.build.size() > 64) {
    throw std::invalid_argument("invalid ODAG agent session configuration");
  }
  if (!valid_utf8_no_nul(
          reinterpret_cast<const std::uint8_t*>(config_.build.data()),
          config_.build.size())) {
    throw std::invalid_argument("agent build must be UTF-8 without NUL");
  }
}

Frame AgentSession::make_hello() {
  Frame frame{odag_v1::kVersion, kHello, next_seq_, {}};
  last_hello_seq_ = next_seq_;
  ++next_seq_;
  if (next_seq_ == 0) next_seq_ = 1;
  frame.payload.resize(16 + config_.build.size(), 0);
  write_u16(frame.payload.data(), 1);
  write_u16(frame.payload.data() + 2, 1);
  std::uint32_t requested = 0;
  if (config_.file_sink != nullptr) requested |= kFileDropCapability;
  if (config_.clipboard_port != nullptr) requested |= kClipboardCapability;
  if (platform_.can_shutdown()) requested |= kShutdownCapability;
  if (platform_.can_set_time()) requested |= kTimeSetCapability;
  hello_capability_bits_ = requested;
  write_u32(frame.payload.data() + 4, requested);
  write_u32(frame.payload.data() + 8, config_.max_payload);
  frame.payload[12] = 1;  // Windows.
  frame.payload[13] = 0;
  write_u16(frame.payload.data() + 14,
            static_cast<std::uint16_t>(config_.build.size()));
  std::copy(config_.build.begin(), config_.build.end(), frame.payload.begin() + 16);
  ++hello_attempts_;
  const auto interval = hello_attempts_ <= 10 ? kHelloRetryNs : kHelloSlowRetryNs;
  const auto now = platform_.monotonic_ns();
  next_hello_ns_ = now > std::numeric_limits<std::uint64_t>::max() - interval
                       ? std::numeric_limits<std::uint64_t>::max()
                       : now + interval;
  started_ = true;
  return frame;
}

std::vector<Frame> AgentSession::start() {
  if (started_) return {};
  return {make_hello()};
}

Frame AgentSession::make_error(std::uint32_t seq, std::uint16_t offending_type,
                               std::uint16_t code, std::uint32_t detail,
                               std::uint16_t version) const {
  Frame frame{version, kError, seq, std::vector<std::uint8_t>(8, 0)};
  write_u16(frame.payload.data(), code);
  write_u16(frame.payload.data() + 2, offending_type);
  write_u32(frame.payload.data() + 4, detail);
  return frame;
}

std::vector<Frame> AgentSession::fail(std::uint32_t seq,
                                      std::uint16_t offending_type,
                                      std::uint32_t detail,
                                      std::uint16_t version) const {
  return {make_error(seq, offending_type,
                     static_cast<std::uint16_t>(kErrorInvalidPayload), detail,
                     version)};
}

void AgentSession::reset_host_session(std::uint64_t now) {
  file_receiver_.reset();
  ready_ = false;
  negotiated_bits_ = 0;
  receive_max_payload_ = 1024;
  peer_max_payload_ = 0;
  host_session_id_ = 0;
  last_host_mono_ns_ = 0;
  have_host_mono_ = false;
  last_host_frame_ns_ = now;
  shutdown_accepted_ = false;
  shutdown_done_sent_ = false;
  shutdown_seq_ = 0;
  shutdown_ack_ = {};
  clipboard_ack_ = {};
  clipboard_echo_.reset();
  clipboard_queued_.reset();
  clipboard_generation_ = 1;
  clipboard_pending_seq_ = 0;
  clipboard_pending_generation_ = 0;
  clipboard_sent_ns_ = 0;
  clipboard_connection_epoch_.reset();
  hello_attempts_ = 0;
  next_hello_ns_ = now;
}

bool AgentSession::sync_clipboard_connection() {
  const auto snapshot = config_.clipboard_port->connection_snapshot();
  if (!clipboard_connection_epoch_ || *clipboard_connection_epoch_ != snapshot.epoch ||
      !snapshot.active) {
    clipboard_pending_seq_ = 0;
    clipboard_pending_generation_ = 0;
    clipboard_queued_.reset();
    clipboard_connection_epoch_ = snapshot.epoch;
  }
  return snapshot.active;
}

std::vector<Frame> AgentSession::receive(const Frame& frame) {
  const auto now = platform_.monotonic_ns();
  if (frame.payload.size() > odag_v1::kMaxPayload) return {};
  // ERROR is terminal and is never answered, even when its own version or
  // payload is malformed.
  if (frame.type == kError) {
    if (frame.version != 1 || frame.payload.size() != 8) return {};
    if (read_u16(frame.payload.data()) == kErrorNotReady) {
      reset_host_session(now);
      return {make_hello()};
    }
    last_host_frame_ns_ = now;
    return {};
  }
  if (frame.version != 1) {
    return {make_error(frame.seq, frame.type,
                       static_cast<std::uint16_t>(kErrorUnsupportedVersion), 1)};
  }
  if (frame.seq == 0 && frame.type != kError) {
    return fail(frame.seq, frame.type, 0);
  }
  if (!known_type(frame.type)) {
    return {make_error(frame.seq, frame.type,
                       static_cast<std::uint16_t>(kErrorUnsupportedType))};
  }
  if (frame.type == kHello || frame.type == kTimeSyncAck ||
      frame.type == kShutdownAck || frame.type == kShutdownDone ||
      frame.type == 0x0041 || frame.type == 0x0043 || frame.type == 0x0045) {
    return {make_error(frame.seq, frame.type,
                       static_cast<std::uint16_t>(kErrorUnsupportedType))};
  }

  if (frame.type == kCapabilities) {
    if (frame.payload.size() != 24) return fail(frame.seq, frame.type, 0);
    if (frame.seq != last_hello_seq_) return {};
    const auto* p = frame.payload.data();
    const auto version = read_u16(p);
    const auto reserved = read_u16(p + 2);
    const auto enabled = read_u32(p + 4);
    const auto max_payload = read_u32(p + 8);
    const auto period = read_u32(p + 12);
    const auto session_id = read_u64(p + 16);
    if (version != 1 || reserved != 0 || (enabled & ~hello_capability_bits_) != 0 ||
        max_payload < 1024 || max_payload > odag_v1::kMaxPayload ||
        period > 86'400 || session_id == 0) {
      return fail(frame.seq, frame.type, version != 1 ? 0 :
                  reserved != 0 ? 2 : (enabled & ~hello_capability_bits_) != 0 ? 4 :
                  max_payload < 1024 || max_payload > odag_v1::kMaxPayload ? 8 :
                  period > 86'400 ? 12 : 16);
    }
    if (ready_ && host_session_id_ == session_id) {
      last_host_frame_ns_ = now;
      return {};
    }
    reset_host_session(now);
    ready_ = true;
    negotiated_bits_ = enabled;
    receive_max_payload_ = config_.max_payload;
    peer_max_payload_ = max_payload;
    if ((enabled & kFileDropCapability) != 0) {
      file_receiver_.emplace(*config_.file_sink,
                             FileReceiverConfig{config_.max_payload, max_payload, true});
    }
    host_session_id_ = session_id;
    last_host_frame_ns_ = now;
    return {};
  }

  if (!ready_) {
    return {make_error(frame.seq, frame.type,
                       static_cast<std::uint16_t>(kErrorNotReady))};
  }

  if (frame.type == kPing) {
    if (frame.payload.size() != 8) return fail(frame.seq, frame.type);
    last_host_frame_ns_ = now;
    return {Frame{1, kPong, frame.seq, frame.payload}};
  }
  if (frame.type == kPong) {
    if (frame.payload.size() != 8) return fail(frame.seq, frame.type);
    last_host_frame_ns_ = now;
    return {};
  }
  if (frame.type == kTimeSync) {
    if (frame.payload.size() != 24) return fail(frame.seq, frame.type);
    const auto* p = frame.payload.data();
    const auto host_utc = read_i64(p);
    const auto host_mono = read_u64(p + 8);
    const auto reason = read_u32(p + 16);
    const auto reserved = read_u32(p + 20);
    if (host_utc < 0 || reason < 1 || reason > 3 || reserved != 0) {
      return fail(frame.seq, frame.type, host_utc < 0 ? 0 : reason < 1 || reason > 3 ? 16 : 20);
    }
    last_host_frame_ns_ = now;
    Frame ack{1, kTimeSyncAck, frame.seq, std::vector<std::uint8_t>(16, 0)};
    std::uint32_t status = 5;
    std::int64_t observed_offset = 0;
    if ((negotiated_bits_ & kTimeSetCapability) != 0) {
      if (have_host_mono_ && host_mono <= last_host_mono_ns_) {
        status = 4;
      } else {
        have_host_mono_ = true;
        last_host_mono_ns_ = host_mono;
        const auto guest_recv_mono = now;
        const auto guest_now_mono = platform_.monotonic_ns();
        const auto elapsed = guest_now_mono >= guest_recv_mono
                                 ? guest_now_mono - guest_recv_mono
                                 : 0;
        std::int64_t estimate{};
        if (!add_elapsed(host_utc, elapsed, estimate) ||
            !difference(estimate, platform_.utc_ns(), observed_offset)) {
          status = 3;
        } else if (observed_offset > -static_cast<std::int64_t>(kTimeThresholdNs) &&
                   observed_offset < static_cast<std::int64_t>(kTimeThresholdNs)) {
          status = 1;
        } else {
          const auto result = platform_.set_utc_ns(estimate);
          status = result.status == AgentOperationStatus::ok ? 0 :
                   result.status == AgentOperationStatus::privilege_unavailable ? 2 : 3;
        }
      }
    }
    write_u32(ack.payload.data(), status);
    write_i64(ack.payload.data() + 8,
              status == 4 || status == 5 ? 0 : observed_offset);
    return {std::move(ack)};
  }
  if (frame.type == 0x0030) {  // CLIPBOARD_SET is valid in both directions.
    if (frame.payload.size() < 8) return fail(frame.seq, frame.type);
    const auto generation = read_u32(frame.payload.data());
    const auto text_size = read_u32(frame.payload.data() + 4);
    if (generation == 0 || text_size != frame.payload.size() - 8) {
      return fail(frame.seq, frame.type, generation == 0 ? 0 : 4);
    }
    if (clipboard_ack_.valid && clipboard_ack_.seq == frame.seq) {
      if (clipboard_ack_.request_payload != frame.payload) return fail(frame.seq, frame.type);
      last_host_frame_ns_ = now;
      return {clipboard_ack_.response};
    }
    last_host_frame_ns_ = now;
    std::uint16_t status = 1;
    if (text_size > 60'000) {
      status = 2;
    } else if (!valid_utf8_no_nul(frame.payload.data() + 8, text_size)) {
      status = 3;
    } else if ((negotiated_bits_ & kClipboardCapability) != 0) {
      const std::string_view text(reinterpret_cast<const char*>(frame.payload.data() + 8), text_size);
      status = config_.clipboard_port->set_from_host(generation, text);
      if (status > 4) status = 4;
      if (status == 0) {
        clipboard_echo_ = std::string(text);
        clipboard_queued_.reset();
      }
    }
    Frame ack{1, 0x0031, frame.seq, std::vector<std::uint8_t>(8, 0)};
    write_u32(ack.payload.data(), generation);
    write_u16(ack.payload.data() + 4, status);
    clipboard_ack_ = CachedShutdownAck{true, frame.seq, frame.payload, ack};
    return {std::move(ack)};
  }
  if (frame.type == 0x0031) {  // CLIPBOARD_ACK is valid in both directions.
    if (frame.payload.size() != 8 || read_u32(frame.payload.data()) == 0 ||
        read_u16(frame.payload.data() + 4) > 4 ||
        read_u16(frame.payload.data() + 6) != 0) {
      return fail(frame.seq, frame.type,
                  frame.payload.size() != 8 ? 0 : 4);
    }
    if (clipboard_pending_seq_ != 0 && frame.seq == clipboard_pending_seq_) {
      if (read_u32(frame.payload.data()) != clipboard_pending_generation_)
        return fail(frame.seq, frame.type, 0);
      clipboard_pending_seq_ = 0;
      clipboard_pending_generation_ = 0;
    }
    last_host_frame_ns_ = now;
    return {};
  }
  if (file_receiver_ && (frame.type == FileReceiver::kFileOffer ||
                         frame.type == FileReceiver::kFileChunk ||
                         frame.type == FileReceiver::kFileDone ||
                         frame.type == FileReceiver::kFileCancel)) {
    auto response = file_receiver_->receive(frame.type, frame.seq, frame.payload, now);
    if (!response || response->type != FileReceiver::kError) last_host_frame_ns_ = now;
    if (!response) return {};
    return {Frame{odag_v1::kVersion, response->type, response->seq,
                  std::move(response->payload)}};
  }
  if (frame.type == 0x0040) {  // FILE_OFFER, declined while FILE_DROP is off.
    if (frame.payload.size() < 24) return fail(frame.seq, frame.type);
    const auto* p = frame.payload.data();
    const auto transfer_id = read_u64(p);
    const auto total_size = read_u64(p + 8);
    const auto chunk_size = read_u32(p + 16);
    const auto name_size = read_u16(p + 20);
    const auto reserved = read_u16(p + 22);
    if (transfer_id == 0) return fail(frame.seq, frame.type, 0);
    if (reserved != 0) return fail(frame.seq, frame.type, 22);
    if (frame.payload.size() != std::size_t{24} +
                                    static_cast<std::size_t>(name_size)) {
      return fail(frame.seq, frame.type, 20);
    }
    if (chunk_size < 1 || chunk_size > 16'384 ||
        chunk_size > std::min(peer_max_payload_, config_.max_payload) - 20) {
      return fail(frame.seq, frame.type, 16);
    }
    std::uint16_t status = 1;
    if (total_size > 16'777'216) {
      status = 2;
    } else if (name_size < 1 || name_size > 255) {
      status = 3;
    } else {
      const auto* name = p + 24;
      const std::string_view text(reinterpret_cast<const char*>(name), name_size);
      const bool bad_name = !valid_utf8_no_nul(name, name_size) ||
          text == "." || text == ".." || text.back() == ' ' || text.back() == '.' ||
          text.find_first_of("/\\:") != std::string_view::npos ||
          std::any_of(name, name + name_size, [](std::uint8_t c) {
            return c < 0x20 || c == 0x7F;
          });
      if (bad_name) status = 3;
    }
    last_host_frame_ns_ = now;
    Frame reply{1, 0x0041, frame.seq, std::vector<std::uint8_t>(16, 0)};
    write_u64(reply.payload.data(), transfer_id);
    write_u16(reply.payload.data() + 8, status);
    return {std::move(reply)};
  }
  if (frame.type == 0x0042) {  // No transfer can be active in this slice.
    if (frame.payload.size() < 20) return fail(frame.seq, frame.type);
    const auto transfer_id = read_u64(frame.payload.data());
    const auto data_size = read_u32(frame.payload.data() + 16);
    if (transfer_id == 0 || data_size < 1 || data_size > 16'384 ||
        frame.payload.size() != 20 + data_size) {
      return fail(frame.seq, frame.type, 16);
    }
    last_host_frame_ns_ = now;
    Frame ack{1, 0x0043, frame.seq, std::vector<std::uint8_t>(24, 0)};
    write_u64(ack.payload.data(), transfer_id);
    write_u16(ack.payload.data() + 16, 3);
    return {std::move(ack)};
  }
  if (frame.type == 0x0044) {  // FILE_DONE without an accepted offer.
    if (frame.payload.size() != 24 || read_u64(frame.payload.data()) == 0 ||
        read_u32(frame.payload.data() + 20) != 0) {
      return fail(frame.seq, frame.type,
                  frame.payload.size() != 24 ? 0 : 20);
    }
    last_host_frame_ns_ = now;
    Frame result{1, 0x0045, frame.seq, std::vector<std::uint8_t>(16, 0)};
    write_u64(result.payload.data(), read_u64(frame.payload.data()));
    write_u16(result.payload.data() + 8, 5);
    return {std::move(result)};
  }
  if (frame.type == 0x0046) {  // Unknown transfer cancellation is ignored.
    if (frame.payload.size() != 16 || read_u64(frame.payload.data()) == 0 ||
        read_u16(frame.payload.data() + 8) < 1 ||
        read_u16(frame.payload.data() + 8) > 3 ||
        std::any_of(frame.payload.begin() + 10, frame.payload.end(),
                    [](std::uint8_t value) { return value != 0; })) {
      return fail(frame.seq, frame.type,
                  frame.payload.size() != 16 ? 0 : 8);
    }
    last_host_frame_ns_ = now;
    return {};
  }
  if (frame.type == kShutdownRequest) {
    if (frame.payload.size() != 8) return fail(frame.seq, frame.type);
    const auto timeout = read_u32(frame.payload.data());
    const auto reserved = read_u32(frame.payload.data() + 4);
    if (timeout < 1000 || timeout > 3'600'000 || reserved != 0) {
      return fail(frame.seq, frame.type, timeout < 1000 || timeout > 3'600'000 ? 0 : 4);
    }
    if (shutdown_ack_.valid && shutdown_ack_.seq == frame.seq) {
      if (shutdown_ack_.request_payload == frame.payload) {
        last_host_frame_ns_ = now;
        return {shutdown_ack_.response};
      }
      return fail(frame.seq, frame.type);
    }
    last_host_frame_ns_ = now;
    Frame ack{1, kShutdownAck, frame.seq, std::vector<std::uint8_t>(8, 0)};
    std::uint16_t status = 0;
    std::uint32_t os_error = 0;
    if ((negotiated_bits_ & kShutdownCapability) == 0) {
      status = 4;
    } else if (shutdown_accepted_) {
      status = 3;
    } else {
      const auto result = platform_.request_nonforced_shutdown();
      os_error = result.os_error;
      status = result.status == AgentOperationStatus::ok ? 0 :
               result.status == AgentOperationStatus::privilege_unavailable ? 1 : 2;
      shutdown_accepted_ = status == 0;
      shutdown_done_sent_ = false;
      shutdown_seq_ = status == 0 ? frame.seq : 0;
    }
    write_u16(ack.payload.data(), status);
    write_u32(ack.payload.data() + 4, os_error);
    shutdown_ack_ = CachedShutdownAck{true, frame.seq, frame.payload, ack};
    return {std::move(ack)};
  }

  return {make_error(frame.seq, frame.type,
                     static_cast<std::uint16_t>(kErrorUnsupportedType))};
}

std::vector<Frame> AgentSession::tick() {
  if (!started_) return start();
  const auto now = platform_.monotonic_ns();
  if (file_receiver_) file_receiver_->expire(now);
  if (ready_ && now >= last_host_frame_ns_ &&
      now - last_host_frame_ns_ >= kHostAbsentNs) {
    reset_host_session(now);
    return {make_hello()};
  }
  if (!ready_ && now >= next_hello_ns_) return {make_hello()};
  if (ready_ && (negotiated_bits_ & kClipboardCapability) != 0) {
    if (!sync_clipboard_connection()) return {};
    if (clipboard_pending_seq_ != 0 && now >= clipboard_sent_ns_ &&
        now - clipboard_sent_ns_ >= 5 * kNsPerSecond) {
      clipboard_pending_seq_ = 0;
      clipboard_pending_generation_ = 0;
    }
    const auto epoch = *clipboard_connection_epoch_;
    auto changed = config_.clipboard_port->take_guest_change();
    if (!sync_clipboard_connection() || *clipboard_connection_epoch_ != epoch) return {};
    if (changed) {
      if (clipboard_echo_ && *changed == *clipboard_echo_) {
        // Keep the marker across bridge reconnects until a distinct value.
      } else {
        clipboard_echo_.reset();
        if (changed->size() <= 60'000 && changed->size() <= peer_max_payload_ - 8 &&
            valid_utf8_no_nul(reinterpret_cast<const std::uint8_t*>(changed->data()), changed->size()))
          clipboard_queued_ = std::move(*changed);
        else
          clipboard_queued_.reset();
      }
    }
    if (clipboard_pending_seq_ == 0 && clipboard_queued_) {
      Frame frame{1, 0x0030, next_seq_, std::vector<std::uint8_t>(8 + clipboard_queued_->size())};
      ++next_seq_;
      if (next_seq_ == 0) next_seq_ = 1;
      write_u32(frame.payload.data(), clipboard_generation_);
      write_u32(frame.payload.data() + 4, static_cast<std::uint32_t>(clipboard_queued_->size()));
      std::copy(clipboard_queued_->begin(), clipboard_queued_->end(), frame.payload.begin() + 8);
      clipboard_pending_seq_ = frame.seq;
      clipboard_pending_generation_ = clipboard_generation_;
      ++clipboard_generation_;
      if (clipboard_generation_ == 0) clipboard_generation_ = 1;
      clipboard_sent_ns_ = now;
      clipboard_queued_.reset();
      return {std::move(frame)};
    }
  }
  return {};
}

std::vector<Frame> AgentSession::notify_os_shutdown() {
  if (!ready_ || !shutdown_accepted_ || shutdown_done_sent_) return {};
  shutdown_done_sent_ = true;
  Frame done{1, kShutdownDone, shutdown_seq_, std::vector<std::uint8_t>(8, 0)};
  write_u32(done.payload.data(), 1);
  return {std::move(done)};
}

}  // namespace od::agent
