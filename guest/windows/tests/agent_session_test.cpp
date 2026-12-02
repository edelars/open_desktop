#include "../agent/src/agent_session.hpp"

#include <cstdlib>
#include <cstring>
#include <iostream>
#include <limits>
#include <vector>
#include <utility>

using od::agent::AgentOperationResult;
using od::agent::AgentOperationStatus;
using od::agent::AgentPlatform;
using od::agent::AgentSession;
using od::agent::AgentSessionConfig;
using od::agent::odag_v1::Frame;

namespace {

constexpr std::uint16_t kHello = 1;
constexpr std::uint16_t kCapabilities = 2;
constexpr std::uint16_t kPing = 3;
constexpr std::uint16_t kPong = 4;
constexpr std::uint16_t kError = 5;
constexpr std::uint16_t kTimeSync = 0x10;
constexpr std::uint16_t kTimeSyncAck = 0x11;
constexpr std::uint16_t kShutdownRequest = 0x20;
constexpr std::uint16_t kShutdownAck = 0x21;
constexpr std::uint16_t kShutdownDone = 0x22;

void require(bool condition, const char* message) {
  if (!condition) {
    std::cerr << "FAIL: " << message << '\n';
    std::exit(1);
  }
}

void put16(std::vector<std::uint8_t>& p, std::size_t at, std::uint16_t value) {
  p[at] = static_cast<std::uint8_t>(value);
  p[at + 1] = static_cast<std::uint8_t>(value >> 8);
}

void put32(std::vector<std::uint8_t>& p, std::size_t at, std::uint32_t value) {
  for (unsigned i = 0; i < 4; ++i) p[at + i] = static_cast<std::uint8_t>(value >> (8 * i));
}

void put64(std::vector<std::uint8_t>& p, std::size_t at, std::uint64_t value) {
  for (unsigned i = 0; i < 8; ++i) p[at + i] = static_cast<std::uint8_t>(value >> (8 * i));
}

std::uint16_t get16(const std::vector<std::uint8_t>& p, std::size_t at) {
  return static_cast<std::uint16_t>(p[at]) |
         (static_cast<std::uint16_t>(p[at + 1]) << 8);
}

std::uint32_t get32(const std::vector<std::uint8_t>& p, std::size_t at) {
  return static_cast<std::uint32_t>(p[at]) |
         (static_cast<std::uint32_t>(p[at + 1]) << 8) |
         (static_cast<std::uint32_t>(p[at + 2]) << 16) |
         (static_cast<std::uint32_t>(p[at + 3]) << 24);
}

std::uint64_t get64(const std::vector<std::uint8_t>& p, std::size_t at) {
  std::uint64_t value{};
  for (unsigned i = 0; i < 8; ++i) value |= static_cast<std::uint64_t>(p[at + i]) << (8 * i);
  return value;
}

std::int64_t get_i64(const std::vector<std::uint8_t>& p, std::size_t at) {
  std::uint64_t bits{};
  for (unsigned i = 0; i < 8; ++i) bits |= static_cast<std::uint64_t>(p[at + i]) << (8 * i);
  std::int64_t value{};
  std::memcpy(&value, &bits, sizeof(value));
  return value;
}

class FakePlatform final : public AgentPlatform {
 public:
  std::uint64_t mono{1'000'000'000};
  std::int64_t utc{10'000'000'000};
  bool time_available{true};
  bool shutdown_available{true};
  int set_calls{};
  int shutdown_calls{};
  AgentOperationResult set_result{};
  AgentOperationResult shutdown_result{};
  std::int64_t set_value{};

  std::uint64_t monotonic_ns() noexcept override { return mono; }
  std::int64_t utc_ns() noexcept override { return utc; }
  bool can_set_time() const noexcept override { return time_available; }
  bool can_shutdown() const noexcept override { return shutdown_available; }
  AgentOperationResult set_utc_ns(std::int64_t value) noexcept override {
    ++set_calls;
    set_value = value;
    utc = value;
    return set_result;
  }
  AgentOperationResult request_nonforced_shutdown() noexcept override {
    ++shutdown_calls;
    return shutdown_result;
  }
};

class FakeSink final : public od::agent::FileSink {
 public:
  std::vector<std::uint8_t> bytes;
  int begins{};
  int removes{};
  int commits{};
  bool exists(std::string_view) override { return false; }
  BeginResult begin(std::string_view) override { ++begins; bytes.clear(); return BeginResult::ok; }
  bool append(std::string_view, std::span<const std::uint8_t> data) override {
    bytes.insert(bytes.end(), data.begin(), data.end()); return true;
  }
  bool truncate(std::string_view, std::uint64_t size) override {
    bytes.resize(static_cast<std::size_t>(size)); return true;
  }
  bool commit(std::string_view, std::string_view) override { ++commits; return true; }
  void remove(std::string_view) noexcept override { ++removes; bytes.clear(); }
};

class FakeClipboard final : public od::agent::ClipboardPort {
 public:
  std::uint16_t status{};
  int calls{};
  std::optional<std::string> changed;
  od::agent::ClipboardConnectionSnapshot connection{1, true};
  od::agent::ClipboardConnectionSnapshot connection_snapshot() noexcept override {
    return connection;
  }
  std::uint16_t set_from_host(std::uint32_t, std::string_view) override {
    ++calls;
    return status;
  }
  std::optional<std::string> take_guest_change() override {
    return std::exchange(changed, std::nullopt);
  }
};

Frame host_frame(std::uint16_t type, std::uint32_t seq,
                 std::vector<std::uint8_t> payload, std::uint16_t version = 1) {
  return Frame{version, type, seq, std::move(payload)};
}

Frame capabilities(std::uint32_t hello_seq, std::uint32_t bits = 0x0C,
                   std::uint32_t max_payload = 8192,
                   std::uint64_t session_id = 77) {
  std::vector<std::uint8_t> p(24, 0);
  put16(p, 0, 1);
  put32(p, 4, bits);
  put32(p, 8, max_payload);
  put32(p, 12, 60);
  put64(p, 16, session_id);
  return host_frame(kCapabilities, hello_seq, std::move(p));
}

void begin(AgentSession& session, std::uint32_t bits = 0x0C,
           std::uint32_t local_max = 61'440,
           std::uint32_t peer_max = 8192) {
  auto sent = session.start();
  require(sent.size() == 1 && sent[0].type == kHello, "start emits HELLO");
  require(session.receive_max_payload() == 1024 && session.peer_max_payload() == 0,
          "receive limit remains 1024 before negotiation");
  require(sent[0].payload.size() >= 16, "HELLO has fixed fields");
  require(get32(sent[0].payload, 4) == bits, "HELLO advertises only available operations");
  require(session.receive(capabilities(sent[0].seq, bits, peer_max)).empty(), "CAPABILITIES accepted");
  require(session.ready(), "CAPABILITIES establishes session");
  require(session.receive_max_payload() == local_max, "local receive limit comes from HELLO configuration");
  require(session.peer_max_payload() == peer_max, "host receive limit is tracked separately");
}

void hello_retry_validation_and_host_session_reset() {
  FakePlatform platform;
  AgentSession session(platform, AgentSessionConfig{4096, "test-1"});
  auto first = session.start();
  require(first.size() == 1 && first[0].payload[12] == 1, "Windows os_kind advertised");
  require(get32(first[0].payload, 4) == 0x0C, "clipboard and file bits stay off");
  require(session.tick().empty(), "no retry before deadline");
  platform.mono += 2'000'000'000ull;
  auto retry = session.tick();
  require(retry.size() == 1 && retry[0].type == kHello && retry[0].seq != first[0].seq,
          "HELLO retry uses a new sequence");

  auto invalid = capabilities(retry[0].seq, 0x01);
  auto rejected = session.receive(invalid);
  require(rejected.size() == 1 && rejected[0].type == kError &&
              get16(rejected[0].payload, 0) == 3,
          "CAPABILITIES cannot enable an unadvertised bit");
  require(!session.ready(), "invalid CAPABILITIES does not establish session");
  require(session.receive_max_payload() == 1024,
          "invalid CAPABILITIES leaves pre-handshake receive limit unchanged");

  require(session.receive(capabilities(retry[0].seq)).empty(), "valid CAPABILITIES accepted");
  require(session.ready(), "valid CAPABILITIES establishes session");
  require(session.receive(capabilities(retry[0].seq)).empty(),
          "duplicate valid CAPABILITIES is accepted");
  require(session.ready(), "duplicate CAPABILITIES preserves the session");
  require(session.receive_max_payload() == 4096 && session.peer_max_payload() == 8192,
          "CAPABILITIES changes peer limit but not local receive limit");
  platform.mono += 60'000'000'000ull;
  auto absent = session.tick();
  require(absent.size() == 1 && absent[0].type == kHello,
          "60 seconds without a host frame restarts HELLO");
  require(!session.ready() && session.receive_max_payload() == 1024 &&
              session.peer_max_payload() == 0,
          "host loss resets both negotiated limits to protocol defaults");
}

void protocol_errors_and_ping() {
  FakePlatform platform;
  AgentSession session(platform);
  const auto hello = session.start().front();
  auto result = session.receive(host_frame(kPing, 5, std::vector<std::uint8_t>(8, 0)));
  require(result.size() == 1 && get16(result[0].payload, 0) == 5,
          "pre-handshake PING gets not_ready");
  result = session.receive(host_frame(0x7777, 6, {}));
  require(result.size() == 1 && get16(result[0].payload, 0) == 2,
          "unknown type gets unsupported_type");
  result = session.receive(host_frame(kPing, 0, std::vector<std::uint8_t>(8, 0)));
  require(result.size() == 1 && get16(result[0].payload, 0) == 3,
          "sequence zero is invalid");
  result = session.receive(host_frame(kPing, 8, {}, 7));
  require(result.size() == 1 && get16(result[0].payload, 0) == 1 &&
              get32(result[0].payload, 4) == 1,
          "unsupported version advertises version one");
  result = session.receive(host_frame(kHello, 9, {}));
  require(result.size() == 1 && get16(result[0].payload, 0) == 2,
          "wrong-direction HELLO gets unsupported_type");

  require(session.receive(capabilities(hello.seq)).empty(), "handshake accepted");
  auto ping = session.receive(host_frame(kPing, 10, {1,2,3,4,5,6,7,8}));
  require(ping.size() == 1 && ping[0].type == kPong && ping[0].seq == 10 &&
              ping[0].payload == std::vector<std::uint8_t>({1,2,3,4,5,6,7,8}),
          "PING is answered with matching PONG payload and sequence");
  result = session.receive(host_frame(kPing, 11, {1}));
  require(result.size() == 1 && get16(result[0].payload, 0) == 3,
          "malformed PING gets invalid_payload");
}

Frame time_sync(std::uint32_t seq, std::int64_t utc, std::uint64_t mono,
                std::uint32_t reason = 1) {
  std::vector<std::uint8_t> p(24, 0);
  std::uint64_t bits{};
  std::memcpy(&bits, &utc, sizeof(bits));
  put64(p, 0, bits);
  put64(p, 8, mono);
  put32(p, 16, reason);
  return host_frame(kTimeSync, seq, std::move(p));
}

void time_sync_applied_threshold_stale_and_disabled() {
  FakePlatform platform;
  AgentSession session(platform);
  begin(session);
  auto near = session.receive(time_sync(20, platform.utc + 500'000'000, 100));
  require(near.size() == 1 && near[0].type == kTimeSyncAck &&
              get32(near[0].payload, 0) == 1 && platform.set_calls == 0,
          "sub-second time offset is acknowledged without setting time");
  auto applied = session.receive(time_sync(21, platform.utc + 2'000'000'000, 101));
  require(applied.size() == 1 && get32(applied[0].payload, 0) == 0 &&
              platform.set_calls == 1 && platform.set_value == platform.utc,
          "time offset over threshold is applied through injected operation");
  auto stale = session.receive(time_sync(22, 0, 101));
  require(stale.size() == 1 && get32(stale[0].payload, 0) == 4 &&
              get_i64(stale[0].payload, 8) == 0,
          "non-increasing host monotonic timestamp is stale");
  auto malformed = session.receive(time_sync(23, -1, 102));
  require(malformed.size() == 1 && malformed[0].type == kError &&
              get16(malformed[0].payload, 0) == 3,
          "negative host UTC is invalid");

  FakePlatform no_time;
  no_time.time_available = false;
  AgentSession disabled(no_time);
  begin(disabled, 0x04);
  auto ack = disabled.receive(time_sync(24, 10'000'000'000, 100));
  require(ack.size() == 1 && get32(ack[0].payload, 0) == 5,
          "TIME_SYNC with disabled capability receives status five");
}

void shutdown_duplicate_ack_and_explicit_done() {
  FakePlatform platform;
  AgentSession session(platform);
  begin(session, 0x0C);
  require(session.notify_os_shutdown().empty(), "shutdown notification before request is ignored");
  std::vector<std::uint8_t> request(8, 0);
  put32(request, 0, 90'000);
  auto ack = session.receive(host_frame(kShutdownRequest, 30, request));
  require(ack.size() == 1 && ack[0].type == kShutdownAck &&
              get16(ack[0].payload, 0) == 0 && platform.shutdown_calls == 1,
          "valid shutdown request calls injected non-forced operation");
  auto duplicate = session.receive(host_frame(kShutdownRequest, 30, request));
  require(duplicate.size() == 1 && duplicate[0].payload == ack[0].payload &&
              platform.shutdown_calls == 1,
          "duplicate request replays ACK without repeating OS action");
  auto done = session.notify_os_shutdown();
  require(done.size() == 1 && done[0].type == kShutdownDone && done[0].seq == 30 &&
              get32(done[0].payload, 0) == 1,
          "explicit OS notification emits DONE for accepted request");
  require(session.notify_os_shutdown().empty(), "DONE is emitted once");

  std::vector<std::uint8_t> second(8, 0);
  put32(second, 0, 90'000);
  auto busy = session.receive(host_frame(kShutdownRequest, 31, second));
  require(busy.size() == 1 && get16(busy[0].payload, 0) == 3 &&
              platform.shutdown_calls == 1,
          "second distinct request while shutdown is active returns status three");
}

void disabled_clipboard_and_file_operations_are_declined() {
  FakePlatform platform;
  AgentSession session(platform);
  begin(session);

  std::vector<std::uint8_t> clipboard(11, 0);
  put32(clipboard, 0, 7);
  put32(clipboard, 4, 3);
  clipboard[8] = 'a';
  clipboard[9] = 'b';
  clipboard[10] = 'c';
  auto clip_ack = session.receive(host_frame(0x0030, 40, clipboard));
  require(clip_ack.size() == 1 && clip_ack[0].type == 0x0031 &&
              get32(clip_ack[0].payload, 0) == 7 &&
              get16(clip_ack[0].payload, 4) == 1,
          "clipboard is explicitly declined while its capability is off");

  std::vector<std::uint8_t> offer(25, 0);
  put64(offer, 0, 99);
  put64(offer, 8, 1);
  put32(offer, 16, 1);
  put16(offer, 20, 1);
  offer[24] = 'f';
  auto offer_reply = session.receive(host_frame(0x0040, 41, offer));
  require(offer_reply.size() == 1 && offer_reply[0].type == 0x0041 &&
              get64(offer_reply[0].payload, 0) == 99 &&
              get16(offer_reply[0].payload, 8) == 1,
          "file offer is explicitly declined while its capability is off");

  std::vector<std::uint8_t> chunk(21, 0);
  put64(chunk, 0, 100);
  put32(chunk, 16, 1);
  chunk[20] = 0xA5;
  auto chunk_ack = session.receive(host_frame(0x0042, 43, chunk));
  require(chunk_ack.size() == 1 && chunk_ack[0].type == 0x0043 &&
              get16(chunk_ack[0].payload, 16) == 3,
          "valid FILE_CHUNK without an accepted transfer returns status three");

  std::vector<std::uint8_t> done_payload(24, 0);
  put64(done_payload, 0, 100);
  auto file_result = session.receive(host_frame(0x0044, 44, done_payload));
  require(file_result.size() == 1 && file_result[0].type == 0x0045 &&
              get16(file_result[0].payload, 8) == 5,
          "FILE_DONE without an accepted offer returns status five");

  auto wrong = session.receive(host_frame(kShutdownAck, 42, std::vector<std::uint8_t>(8, 0)));
  require(wrong.size() == 1 && wrong[0].type == kError &&
              get16(wrong[0].payload, 0) == 2,
          "host-to-agent SHUTDOWN_ACK is rejected as wrong direction");
}

void file_offer_chunk_limit_uses_both_receive_limits() {
  FakePlatform platform;
  AgentSession session(platform, AgentSessionConfig{1024, "small"});
  auto hello = session.start().front();
  require(session.receive(capabilities(hello.seq, 0x0C, 2048)).empty(),
          "CAPABILITIES with a distinct peer limit is accepted");
  require(session.receive_max_payload() == 1024 && session.peer_max_payload() == 2048,
          "local and peer limits remain distinct");

  const auto make_offer = [](std::uint32_t chunk_size) {
    std::vector<std::uint8_t> offer(25, 0);
    put64(offer, 0, 501);
    put64(offer, 8, 1);
    put32(offer, 16, chunk_size);
    put16(offer, 20, 1);
    offer[24] = 'x';
    return offer;
  };
  auto too_large = session.receive(host_frame(0x0040, 50, make_offer(1005)));
  require(too_large.size() == 1 && too_large[0].type == kError &&
              get16(too_large[0].payload, 0) == 3 &&
              get32(too_large[0].payload, 4) == 16,
          "FILE_OFFER chunk size above min(max_payload)-20 is invalid");
  auto at_limit = session.receive(host_frame(0x0040, 51, make_offer(1004)));
  require(at_limit.size() == 1 && at_limit[0].type == 0x0041 &&
              get16(at_limit[0].payload, 8) == 1,
          "FILE_OFFER at min(max_payload)-20 reaches the disabled response");
}

void file_receiver_session_integration() {
  FakePlatform platform;
  FakeSink sink;
  {
    AgentSession session(platform, AgentSessionConfig{1024, "file", &sink});
    const auto hello = session.start().front();
    require(get32(hello.payload, 4) == 0x0e, "configured sink advertises file drop");
    auto caps = capabilities(hello.seq, 0x0e, 2048);
    require(session.receive(caps).empty(), "file capability negotiated");
    std::vector<std::uint8_t> offer(25, 0);
    put64(offer, 0, 99); put64(offer, 8, 1); put32(offer, 16, 1);
    put16(offer, 20, 1); offer[24] = 'f';
    auto oversized = offer;
    put32(oversized, 16, 1005);
    auto invalid = session.receive(host_frame(0x40, 9, oversized));
    require(invalid.size() == 1 && invalid[0].type == kError &&
                get32(invalid[0].payload, 4) == 16 && sink.begins == 0,
            "negotiated transfer observes smaller receive limit");
    const auto offer_frame = host_frame(0x40, 10, offer);
    auto response = session.receive(offer_frame);
    require(response.size() == 1 && get16(response[0].payload, 8) == 0 && sink.begins == 1,
            "negotiated offer starts transfer");
    require(session.receive(caps).empty(), "duplicate capabilities preserve transfer");
    response = session.receive(offer_frame);
    require(response.size() == 1 && get16(response[0].payload, 8) == 0 && sink.begins == 1,
            "offer replay does not reopen temporary file");
    std::vector<std::uint8_t> chunk(21, 0);
    put64(chunk, 0, 99); put32(chunk, 16, 1); chunk[20] = 'a';
    const auto chunk_frame = host_frame(0x42, 11, chunk);
    response = session.receive(chunk_frame);
    require(response.size() == 1 && get64(response[0].payload, 8) == 1 && sink.bytes.size() == 1,
            "chunk written and acknowledged");
    session.receive(chunk_frame);
    require(sink.bytes.size() == 1, "chunk replay does not write twice");
    std::vector<std::uint8_t> done(24, 0);
    put64(done, 0, 99); put64(done, 8, 1); put32(done, 16, 0xe8b7be43);
    response = session.receive(host_frame(0x44, 12, done));
    require(response.size() == 1 && get16(response[0].payload, 8) == 0 && sink.commits == 1,
            "completed file is committed");
    session.receive(host_frame(0x44, 12, done));
    require(sink.commits == 1, "done replay does not commit twice");
    session.receive(host_frame(0x40, 13, offer));
    platform.mono += 30'000'000'000ull;
    session.tick();
    require(sink.removes == 1, "idle transfer expires");
    session.receive(host_frame(0x40, 14, offer));
    platform.mono += 60'000'000'000ull;
    response = session.tick();
    require(!session.ready() && response.size() == 1 && sink.removes == 2,
            "host absence clears transfer and restarts handshake");
    auto new_caps = capabilities(response[0].seq, 0x0e, 2048, 78);
    session.receive(new_caps);
    session.receive(host_frame(0x40, 14, offer));
    require(sink.begins == 4, "new session clears replay cache");
    std::vector<std::uint8_t> error(8, 0); put16(error, 0, 5);
    response = session.receive(host_frame(kError, 0, error));
    require(response.size() == 1 && sink.removes == 3, "not_ready aborts transfer");
    session.receive(capabilities(response[0].seq, 0x0e, 2048, 79));
    session.receive(host_frame(0x40, 15, offer));
  }
  require(sink.removes == 4, "destruction aborts unfinished transfer");

  AgentSession declined(platform, AgentSessionConfig{1024, "file", &sink});
  auto hello = declined.start().front();
  declined.receive(capabilities(hello.seq, 0x0c, 2048));
  std::vector<std::uint8_t> offer(25, 0);
  put64(offer, 0, 100); put64(offer, 8, 1); put32(offer, 16, 1);
  put16(offer, 20, 1); offer[24] = 'f';
  const auto response = declined.receive(host_frame(0x40, 21, offer));
  require(response.size() == 1 && get16(response[0].payload, 8) == 1 && sink.begins == 5,
          "advertised but unnegotiated file capability remains declined");
}

void file_receiver_boundaries_and_session_changes() {
  FakePlatform platform;
  FakeSink sink;
  AgentSession session(platform, AgentSessionConfig{1024, "file", &sink});
  const auto hello = session.start().front();
  auto caps = capabilities(hello.seq, 0x0e, 2048, 77);
  session.receive(caps);
  for (const std::size_t length : {std::size_t{0}, std::size_t{256}}) {
    std::vector<std::uint8_t> offer(24 + length, 'x');
    put64(offer, 0, 101); put64(offer, 8, 1); put32(offer, 16, 1);
    put16(offer, 20, static_cast<std::uint16_t>(length)); put16(offer, 22, 0);
    const auto result = session.receive(host_frame(0x40, 30 + static_cast<std::uint32_t>(length), offer));
    require(result.size() == 1 && result[0].type == 0x41 &&
                get16(result[0].payload, 8) == 3 && sink.begins == 0,
            "out-of-range filename length produces invalid-name reply");
  }
  std::vector<std::uint8_t> offer(25, 0);
  put64(offer, 0, 101); put64(offer, 8, 1); put32(offer, 16, 1);
  put16(offer, 20, 1); offer[24] = 'x';
  auto malformed = offer;
  put16(malformed, 20, 2);
  auto result = session.receive(host_frame(0x40, 31, malformed));
  require(result.size() == 1 && result[0].type == kError &&
              get32(result[0].payload, 4) == 20,
          "truncated filename remains invalid payload");
  session.receive(host_frame(0x40, 32, offer));
  std::vector<std::uint8_t> cancel(16, 0);
  put64(cancel, 0, 101); put16(cancel, 8, 1);
  result = session.receive(host_frame(0x46, 33, cancel));
  require(result.size() == 1 && result[0].type == 0x45 &&
              get16(result[0].payload, 8) == 4 && sink.removes == 1,
          "negotiated cancel removes temporary file and reports cancellation");
  session.receive(host_frame(0x40, 34, offer));
  caps = capabilities(hello.seq, 0x0e, 2048, 78);
  require(session.receive(caps).empty() && session.ready() && sink.removes == 2,
          "new host session aborts old transfer");
  result = session.receive(host_frame(0x40, 34, offer));
  require(result.size() == 1 && get16(result[0].payload, 8) == 0 && sink.begins == 3,
          "new host session clears replay cache");
}

void clipboard_integration() {
  FakePlatform platform;
  FakeClipboard port;
  AgentSession session(platform, AgentSessionConfig{61'440, "clipboard", nullptr, &port});
  begin(session, 0x0D);
  auto request = [](std::uint32_t generation, std::string_view text) {
    std::vector<std::uint8_t> payload(8 + text.size());
    put32(payload, 0, generation);
    put32(payload, 4, static_cast<std::uint32_t>(text.size()));
    std::copy(text.begin(), text.end(), payload.begin() + 8);
    return payload;
  };
  for (std::uint16_t status = 0; status <= 4; ++status) {
    port.status = status;
    auto result = session.receive(host_frame(0x30, 20 + status, request(5 + status, "host")));
    require(result.size() == 1 && get16(result[0].payload, 4) == status, "clipboard status maps to ACK");
    auto replay = session.receive(host_frame(0x30, 20 + status, request(5 + status, "host")));
    require(replay.size() == 1 && replay[0].payload == result[0].payload && port.calls == status + 1,
            "clipboard replay returns cached ACK without touching bridge");
  }
  port.status = 0;
  session.receive(host_frame(0x30, 30, request(10, "host")));
  port.changed = "host";
  require(session.tick().empty(), "host echo suppressed");
  port.connection.epoch += 2;  // A bridge detaches and a new one attaches.
  port.changed = "host";  // The new bridge resends the current value.
  require(session.tick().empty(), "host echo suppressed after bridge reconnect");
  port.changed = "guest";
  auto sent = session.tick();
  require(sent.size() == 1 && sent[0].type == 0x30 && get32(sent[0].payload, 0) == 1,
          "distinct guest text sends clipboard SET");
  port.changed = "latest";
  require(session.tick().empty(), "new change waits for ACK");
  std::vector<std::uint8_t> ack(8);
  put32(ack, 0, 2);
  require(session.receive(host_frame(0x31, sent[0].seq, ack))[0].type == kError,
          "wrong generation rejected");
  put32(ack, 0, 1);
  require(session.receive(host_frame(0x31, sent[0].seq, ack)).empty(), "matching ACK accepted");
  auto latest = session.tick();
  require(latest.size() == 1 && get32(latest[0].payload, 0) == 2 &&
          std::string(latest[0].payload.begin() + 8, latest[0].payload.end()) == "latest",
          "latest queued change sent after ACK");
  port.changed = std::string(9000, 'x');
  require(session.tick().empty(), "peer payload limit enforced");
  port.changed = "timeout";
  require(session.tick().empty(), "pending request remains bounded");
  platform.mono += 5'000'000'000ull;
  require(session.tick().size() == 1, "queued change sent on timeout");
  session.receive(host_frame(0x30, 31, request(11, "host")));
  auto reset = session.receive(capabilities(1, 0x0D, 8192, 78));
  require(reset.empty(), "new host session accepted");
  port.changed = "host";
  require(session.tick().size() == 1, "new host session clears echo marker and pending");
  auto invalid = session.receive(host_frame(0x30, 55, request(1, std::string_view("x\0", 2))));
  require(get16(invalid[0].payload, 4) == 3, "invalid UTF-8 or NUL is rejected");
  auto oversized = session.receive(host_frame(0x30, 56, request(1, std::string(60'001, 'x'))));
  require(get16(oversized[0].payload, 4) == 2, "oversized text rejected");

  FakeClipboard disabled_port;
  AgentSession disabled(platform, AgentSessionConfig{61'440, "disabled", nullptr, &disabled_port});
  auto hello = disabled.start();
  require((get32(hello[0].payload, 4) & 1) != 0, "installed port advertises clipboard");
  disabled.receive(capabilities(hello[0].seq, 0x0C));
  auto declined = disabled.receive(host_frame(0x30, 1, request(1, "host")));
  require(get16(declined[0].payload, 4) == 1 && disabled_port.calls == 0,
          "host can disable clipboard without invoking port");
  disabled_port.changed = "guest";
  require(disabled.tick().empty(), "disabled clipboard sends no changes");
}

void clipboard_detach_discards_queued_text() {
  FakePlatform platform;
  FakeClipboard port;
  AgentSession session(platform, AgentSessionConfig{61'440, "clipboard", nullptr, &port});
  auto hello = session.start();
  require((get32(hello[0].payload, 4) & 1) != 0, "clipboard advertised when installed");
  session.receive(capabilities(hello[0].seq, 0x0D));
  port.changed = "A";
  auto sent = session.tick();
  require(sent.size() == 1, "first change pending");
  port.changed = "B";
  require(session.tick().empty(), "second change queued");
  ++port.connection.epoch;
  port.connection.active = false;
  require(session.tick().empty(), "detached bridge sends no queued text");
  std::vector<std::uint8_t> ack(8);
  put32(ack, 0, get32(sent[0].payload, 0));
  session.receive(host_frame(0x31, sent[0].seq, ack));
  platform.mono += 5'000'000'000ull;
  require(session.tick().empty(), "old ACK and timeout cannot send queued text");
  ++port.connection.epoch;
  port.connection.active = true;
  require(session.tick().empty(), "reconnect does not send stale text");
  port.changed = "C";
  auto fresh = session.tick();
  require(fresh.size() == 1 &&
          std::string(fresh[0].payload.begin() + 8, fresh[0].payload.end()) == "C",
          "fresh bridge change is sent");
}

}  // namespace

int main() {
  hello_retry_validation_and_host_session_reset();
  protocol_errors_and_ping();
  time_sync_applied_threshold_stale_and_disabled();
  shutdown_duplicate_ack_and_explicit_done();
  disabled_clipboard_and_file_operations_are_declined();
  file_offer_chunk_limit_uses_both_receive_limits();
  file_receiver_session_integration();
  file_receiver_boundaries_and_session_changes();
  clipboard_integration();
  clipboard_detach_discards_queued_text();
  std::cout << "ODAG agent session tests passed\n";
}
