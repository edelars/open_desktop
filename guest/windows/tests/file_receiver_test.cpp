#include "../agent/src/file_receiver.hpp"
#include "../agent/src/odag_v1.hpp"

#include <algorithm>
#include <array>
#include <cstdint>
#include <cstdlib>
#include <iostream>
#include <map>
#include <set>
#include <span>
#include <string>
#include <string_view>
#include <type_traits>
#include <vector>

using od::agent::FileMessage;
using od::agent::FileReceiver;
using od::agent::FileReceiverConfig;
using od::agent::FileSink;

static_assert(!std::is_copy_constructible_v<FileReceiver>);
static_assert(!std::is_copy_assignable_v<FileReceiver>);
static_assert(!std::is_move_constructible_v<FileReceiver>);
static_assert(!std::is_move_assignable_v<FileReceiver>);

namespace {

void require(bool condition, const char* message) {
  if (!condition) {
    std::cerr << "FAIL: " << message << '\n';
    std::exit(1);
  }
}

std::uint16_t u16(const std::vector<std::uint8_t>& p, std::size_t i) {
  return static_cast<std::uint16_t>(p[i]) |
         (static_cast<std::uint16_t>(p[i + 1]) << 8);
}

std::uint32_t u32(const std::vector<std::uint8_t>& p, std::size_t i) {
  return static_cast<std::uint32_t>(p[i]) |
         (static_cast<std::uint32_t>(p[i + 1]) << 8) |
         (static_cast<std::uint32_t>(p[i + 2]) << 16) |
         (static_cast<std::uint32_t>(p[i + 3]) << 24);
}

std::uint64_t u64(const std::vector<std::uint8_t>& p, std::size_t i) {
  return static_cast<std::uint64_t>(u32(p, i)) |
         (static_cast<std::uint64_t>(u32(p, i + 4)) << 32);
}

void put16(std::vector<std::uint8_t>& p, std::size_t i, std::uint16_t v) {
  p[i] = static_cast<std::uint8_t>(v);
  p[i + 1] = static_cast<std::uint8_t>(v >> 8);
}

void put32(std::vector<std::uint8_t>& p, std::size_t i, std::uint32_t v) {
  for (unsigned n = 0; n < 4; ++n) p[i + n] = static_cast<std::uint8_t>(v >> (8 * n));
}

void put64(std::vector<std::uint8_t>& p, std::size_t i, std::uint64_t v) {
  put32(p, i, static_cast<std::uint32_t>(v));
  put32(p, i + 4, static_cast<std::uint32_t>(v >> 32));
}

class FakeSink final : public FileSink {
 public:
  bool exists(std::string_view name) override {
    return finals.contains(std::string(name)) || occupied.contains(std::string(name));
  }
  BeginResult begin(std::string_view key) override {
    if (begin_no_space) return BeginResult::no_space;
    if (begin_error || temps.contains(std::string(key))) return BeginResult::error;
    temps.emplace(std::string(key), std::vector<std::uint8_t>{});
    ++begins;
    return BeginResult::ok;
  }
  bool append(std::string_view key, std::span<const std::uint8_t> data) override {
    ++appends;
    auto it = temps.find(std::string(key));
    if (it == temps.end()) return false;
    if (append_failure) {
      if (partial_append) it->second.insert(it->second.end(), data.begin(),
                                            data.begin() + data.size() / 2);
      return false;
    }
    it->second.insert(it->second.end(), data.begin(), data.end());
    return true;
  }
  bool truncate(std::string_view key, std::uint64_t size) override {
    ++truncates;
    if (truncate_failure) return false;
    auto it = temps.find(std::string(key));
    if (it == temps.end() || size > it->second.size()) return false;
    it->second.resize(static_cast<std::size_t>(size));
    return true;
  }
  bool commit(std::string_view key, std::string_view name) override {
    ++commits;
    auto it = temps.find(std::string(key));
    if (it == temps.end() || exists(name) || commit_failure) return false;
    finals.emplace(std::string(name), std::move(it->second));
    temps.erase(it);
    return true;
  }
  void remove(std::string_view key) noexcept override {
    ++removes;
    temps.erase(std::string(key));
  }

  bool begin_no_space{};
  bool begin_error{};
  bool append_failure{};
  bool partial_append{};
  bool truncate_failure{};
  bool commit_failure{};
  unsigned begins{};
  unsigned appends{};
  unsigned truncates{};
  unsigned commits{};
  unsigned removes{};
  std::set<std::string> occupied;
  std::map<std::string, std::vector<std::uint8_t>> temps;
  std::map<std::string, std::vector<std::uint8_t>> finals;
};

std::vector<std::uint8_t> offer_payload(std::uint64_t id, std::uint64_t size,
                                        std::uint32_t chunk,
                                        std::string_view name) {
  std::vector<std::uint8_t> p(24 + name.size());
  put64(p, 0, id);
  put64(p, 8, size);
  put32(p, 16, chunk);
  put16(p, 20, static_cast<std::uint16_t>(name.size()));
  std::copy(name.begin(), name.end(), p.begin() + 24);
  return p;
}

std::vector<std::uint8_t> chunk_payload(std::uint64_t id, std::uint64_t offset,
                                       std::span<const std::uint8_t> data) {
  std::vector<std::uint8_t> p(20 + data.size());
  put64(p, 0, id);
  put64(p, 8, offset);
  put32(p, 16, static_cast<std::uint32_t>(data.size()));
  std::copy(data.begin(), data.end(), p.begin() + 20);
  return p;
}

std::vector<std::uint8_t> done_payload(std::uint64_t id, std::uint64_t size,
                                      std::uint32_t crc) {
  std::vector<std::uint8_t> p(24);
  put64(p, 0, id);
  put64(p, 8, size);
  put32(p, 16, crc);
  return p;
}

std::vector<std::uint8_t> cancel_payload(std::uint64_t id,
                                         std::uint16_t reason = 1) {
  std::vector<std::uint8_t> p(16);
  put64(p, 0, id);
  put16(p, 8, reason);
  return p;
}

FileMessage receive(FileReceiver& receiver, std::uint16_t type, std::uint32_t seq,
                    const std::vector<std::uint8_t>& payload,
                    std::uint64_t now = 0) {
  auto response = receiver.receive(type, seq, payload, now);
  require(response.has_value(), "request returned a response");
  return *response;
}

void ordinary_and_zero_file() {
  FakeSink sink;
  FileReceiver receiver(sink);
  const std::vector<std::uint8_t> body{'h', 'e', 'l', 'l', 'o'};
  auto reply = receive(receiver, FileReceiver::kFileOffer, 1,
                       offer_payload(7, body.size(), 4096, "hello.txt"));
  require(reply.type == FileReceiver::kFileOfferReply && u16(reply.payload, 8) == 0 &&
              u16(reply.payload, 10) == 0 && u32(reply.payload, 12) == 4096,
          "offer accepted with agreed chunk size");
  auto ack = receive(receiver, FileReceiver::kFileChunk, 2,
                     chunk_payload(7, 0, body));
  require(u16(ack.payload, 16) == 0 && u64(ack.payload, 8) == body.size() &&
              u32(ack.payload, 20) == 0 && u16(ack.payload, 22) == 0,
          "chunk accepted and offset advanced");
  const auto crc = od::agent::odag_v1::crc32(body);
  auto result = receive(receiver, FileReceiver::kFileDone, 3,
                        done_payload(7, body.size(), crc));
  auto replay = receive(receiver, FileReceiver::kFileDone, 3,
                        done_payload(7, body.size(), crc));
  require(result.type == FileReceiver::kFileResult && u16(result.payload, 8) == 0 &&
              std::string(result.payload.begin() + 16, result.payload.end()) == "hello.txt",
          "file committed with final name");
  require(replay.payload == result.payload && sink.commits == 1 &&
              sink.finals.at("hello.txt") == body && !receiver.active(),
          "done replay does not commit twice and clears state");

  FakeSink zero_sink;
  FileReceiver zero_receiver(zero_sink);
  reply = receive(zero_receiver, FileReceiver::kFileOffer, 1,
                  offer_payload(9, 0, 4096, ".hidden"));
  require(u16(reply.payload, 8) == 0, "zero-size file accepted");
  result = receive(zero_receiver, FileReceiver::kFileDone, 2,
                   done_payload(9, 0, 0));
  require(u16(result.payload, 8) == 0 && zero_sink.finals.at(".hidden").empty(),
          "empty file committed with empty CRC");
}

void names_bounds_and_conflicts() {
  FakeSink empty_sink;
  FileReceiver empty_receiver(empty_sink);
  auto empty_reply = receive(empty_receiver, FileReceiver::kFileOffer, 1,
                             offer_payload(1, 0, 4096, ""));
  require(empty_reply.type == FileReceiver::kFileOfferReply &&
              u16(empty_reply.payload, 8) == 3 && empty_sink.begins == 0,
          "zero name length is rejected as an invalid name");
  const std::array<std::string, 10> invalid_names{
      ".", "..", "a/../b", "a\\b", "a:b", "a?b", "trailing.",
      "trailing ", std::string("bad\x01", 4), std::string("\xC0\xAF", 2)};
  for (const auto& bad : invalid_names) {
    FakeSink sink;
    FileReceiver receiver(sink);
    auto response = receive(receiver, FileReceiver::kFileOffer, 1,
                            offer_payload(2, 0, 4096, bad));
    require(response.type == FileReceiver::kFileOfferReply &&
                u16(response.payload, 8) == 3 && sink.begins == 0,
            "invalid name rejected without touching sink");
  }

  FakeSink sink;
  FileReceiver limited(sink, FileReceiverConfig{1'024, 2'048, true});
  auto response = receive(limited, FileReceiver::kFileOffer, 1,
                          offer_payload(3, 16'777'217, 1004, "big.bin"));
  require(u16(response.payload, 8) == 2, "oversized transfer rejected");
  response = receive(limited, FileReceiver::kFileOffer, 2,
                     offer_payload(4, 0, 1005, "small.bin"));
  require(response.type == FileReceiver::kError && u16(response.payload, 0) == 3,
          "chunk size exceeds negotiated payload budget");
  response = receive(limited, FileReceiver::kFileOffer, 3,
                     offer_payload(5, 0, 1004, "small.bin"));
  require(u16(response.payload, 8) == 0 && u32(response.payload, 12) == 1004,
          "chunk size equals min payload minus header");

  FakeSink conflict_sink;
  conflict_sink.occupied.insert("archive.tar.gz");
  FileReceiver conflict(conflict_sink);
  receive(conflict, FileReceiver::kFileOffer, 1,
          offer_payload(11, 0, 4096, "archive.tar.gz"));
  auto result = receive(conflict, FileReceiver::kFileDone, 2,
                        done_payload(11, 0, 0));
  require(std::string(result.payload.begin() + 16, result.payload.end()) ==
              "archive.tar (1).gz",
          "conflict name inserts ordinal before final extension");
}

void duplicate_bad_offset_and_reserved_fields() {
  FakeSink sink;
  FileReceiver receiver(sink);
  auto error = receive(receiver, FileReceiver::kFileOffer, 0,
                       offer_payload(12, 0, 8, "seq.bin"));
  require(error.type == FileReceiver::kError && u16(error.payload, 0) == 3 &&
              sink.begins == 0,
          "zero sequence is rejected without beginning transfer");
  auto p = offer_payload(13, 6, 6, "dup.bin");
  auto first = receive(receiver, FileReceiver::kFileOffer, 10, p);
  auto replay = receive(receiver, FileReceiver::kFileOffer, 10, p, 4);
  require(first.payload == replay.payload && sink.begins == 1,
          "duplicate offer is replayed without a second begin");
  const std::vector<std::uint8_t> body{'a', 'b', 'c'};
  auto wrong = receive(receiver, FileReceiver::kFileChunk, 11,
                       chunk_payload(13, 1, body));
  require(u16(wrong.payload, 16) == 1 && u64(wrong.payload, 8) == 0 &&
              sink.appends == 0,
          "bad offset does not write and reports current offset");
  auto good_payload = chunk_payload(13, 0, body);
  first = receive(receiver, FileReceiver::kFileChunk, 12, good_payload);
  replay = receive(receiver, FileReceiver::kFileChunk, 12, good_payload, 4);
  require(first.payload == replay.payload && sink.appends == 1,
          "duplicate chunk ack replays without a second write");

  auto reserved_offer = offer_payload(14, 0, 8, "r.bin");
  reserved_offer[22] = 1;
  error = receive(receiver, FileReceiver::kFileOffer, 13, reserved_offer);
  require(error.type == FileReceiver::kError && u16(error.payload, 0) == 3 &&
              u32(error.payload, 4) == 22,
          "nonzero offer reserved field rejected");
  auto reserved_done = done_payload(13, 6, od::agent::odag_v1::crc32(body));
  reserved_done[20] = 1;
  error = receive(receiver, FileReceiver::kFileDone, 14, reserved_done);
  require(error.type == FileReceiver::kError && u32(error.payload, 4) == 20,
          "nonzero done reserved field rejected");
}

void completion_errors_cancel_and_expiry() {
  const std::vector<std::uint8_t> body{'x', 'y'};
  FakeSink crc_sink;
  FileReceiver crc_receiver(crc_sink);
  receive(crc_receiver, FileReceiver::kFileOffer, 1,
          offer_payload(21, 2, 2, "crc.bin"));
  receive(crc_receiver, FileReceiver::kFileChunk, 2, chunk_payload(21, 0, body));
  auto result = receive(crc_receiver, FileReceiver::kFileDone, 3,
                        done_payload(21, 2, 0));
  require(u16(result.payload, 8) == 1 && crc_sink.finals.empty() &&
              crc_sink.temps.empty(),
          "CRC mismatch deletes temp and does not publish");

  FakeSink size_sink;
  FileReceiver size_receiver(size_sink);
  receive(size_receiver, FileReceiver::kFileOffer, 1,
          offer_payload(22, 2, 2, "size.bin"));
  result = receive(size_receiver, FileReceiver::kFileDone, 2,
                   done_payload(22, 1, 0));
  require(u16(result.payload, 8) == 2 && size_sink.temps.empty(),
          "size mismatch deletes temp");

  FakeSink cancel_sink;
  FileReceiver cancel_receiver(cancel_sink);
  receive(cancel_receiver, FileReceiver::kFileOffer, 1,
          offer_payload(23, 2, 2, "cancel.bin"));
  result = receive(cancel_receiver, FileReceiver::kFileCancel, 2,
                   cancel_payload(23));
  require(u16(result.payload, 8) == 4 && cancel_sink.temps.empty() &&
              !cancel_receiver.active(),
          "cancel returns cancelled result and removes temp");
  require(!cancel_receiver.receive(FileReceiver::kFileCancel, 3,
                                  cancel_payload(99), 0).has_value(),
          "unknown cancel is ignored");

  FakeSink expiry_sink;
  FileReceiver expiry_receiver(expiry_sink);
  receive(expiry_receiver, FileReceiver::kFileOffer, 1,
          offer_payload(24, 2, 2, "expire.bin"), 100);
  require(!expiry_receiver.expire(100 + FileReceiver::kTransferTimeoutNs - 1),
          "transfer does not expire before 30 seconds");
  require(expiry_receiver.expire(100 + FileReceiver::kTransferTimeoutNs) &&
              expiry_sink.temps.empty() && !expiry_receiver.active(),
          "idle transfer expires and removes temp");
}

void transfer_activity_refresh_and_reset_cleanup() {
  const std::uint64_t second = 1'000'000'000ULL;
  const std::vector<std::uint8_t> byte{'a'};

  FakeSink duplicate_sink;
  FileReceiver duplicate_receiver(duplicate_sink);
  receive(duplicate_receiver, FileReceiver::kFileOffer, 1,
          offer_payload(41, 2, 1, "duplicate.bin"), 0);
  const auto chunk = chunk_payload(41, 0, byte);
  receive(duplicate_receiver, FileReceiver::kFileChunk, 2, chunk, second);
  receive(duplicate_receiver, FileReceiver::kFileChunk, 2, chunk, 29 * second);
  require(!duplicate_receiver.expire(30 * second),
          "duplicate transfer frame refreshes inactivity deadline");
  require(duplicate_receiver.expire(59 * second),
          "duplicate refresh expires after a further 30 seconds");

  FakeSink offset_sink;
  FileReceiver offset_receiver(offset_sink);
  receive(offset_receiver, FileReceiver::kFileOffer, 1,
          offer_payload(42, 2, 1, "offset.bin"), 0);
  receive(offset_receiver, FileReceiver::kFileChunk, 2,
          chunk_payload(42, 1, byte), 29 * second);
  require(!offset_receiver.expire(30 * second),
          "bad-offset transfer frame refreshes inactivity deadline");

  FakeSink error_sink;
  FileReceiver error_receiver(error_sink);
  receive(error_receiver, FileReceiver::kFileOffer, 1,
          offer_payload(43, 1, 1, "write-error.bin"), 0);
  error_sink.append_failure = true;
  receive(error_receiver, FileReceiver::kFileChunk, 2,
          chunk_payload(43, 0, byte), 29 * second);
  require(!error_receiver.expire(30 * second),
          "recoverable write-error frame refreshes inactivity deadline");

  FakeSink reset_sink;
  {
    FileReceiver reset_receiver(reset_sink);
    receive(reset_receiver, FileReceiver::kFileOffer, 1,
            offer_payload(44, 1, 1, "reset.bin"));
    reset_receiver.reset();
    require(!reset_receiver.active() && reset_sink.temps.empty(),
            "session reset removes unfinished temporary file");
    receive(reset_receiver, FileReceiver::kFileOffer, 1,
            offer_payload(44, 1, 1, "reset.bin"));
  }
  require(reset_sink.temps.empty(),
          "receiver destruction removes unfinished temporary file");
}

void write_failures_rollback_and_abort() {
  FakeSink sink;
  FileReceiver receiver(sink);
  const std::vector<std::uint8_t> first{'a', 'b'};
  receive(receiver, FileReceiver::kFileOffer, 1,
          offer_payload(31, 4, 4, "write.bin"));
  receive(receiver, FileReceiver::kFileChunk, 2, chunk_payload(31, 0, first));
  sink.append_failure = true;
  sink.partial_append = true;
  const std::vector<std::uint8_t> second{'c', 'd'};
  auto ack = receive(receiver, FileReceiver::kFileChunk, 3,
                     chunk_payload(31, 2, second));
  const auto calls_after_failure = sink.appends;
  const auto replay = receive(receiver, FileReceiver::kFileChunk, 3,
                              chunk_payload(31, 2, second));
  require(u16(ack.payload, 16) == 2 && u64(ack.payload, 8) == 2 &&
              replay.payload == ack.payload && sink.appends == calls_after_failure &&
              receiver.active() && receiver.next_offset() == 2 &&
              sink.temps.begin()->second == first,
          "partial write error truncates to acknowledged size");

  FakeSink failed_rollback;
  FileReceiver rollback_receiver(failed_rollback);
  receive(rollback_receiver, FileReceiver::kFileOffer, 1,
          offer_payload(32, 4, 4, "rollback.bin"));
  failed_rollback.append_failure = true;
  failed_rollback.partial_append = true;
  failed_rollback.truncate_failure = true;
  ack = receive(rollback_receiver, FileReceiver::kFileChunk, 2,
                chunk_payload(32, 0, second));
  require(u16(ack.payload, 16) == 2 && u64(ack.payload, 8) == 0 &&
              !rollback_receiver.active() && failed_rollback.temps.empty(),
          "failed rollback aborts transfer and removes temp");

  FakeSink no_space;
  no_space.begin_no_space = true;
  FileReceiver no_space_receiver(no_space);
  auto reply = receive(no_space_receiver, FileReceiver::kFileOffer, 1,
                       offer_payload(33, 0, 8, "full.bin"));
  require(u16(reply.payload, 8) == 4, "no-space begin maps to offer status 4");
}

}  // namespace

int main() {
  ordinary_and_zero_file();
  names_bounds_and_conflicts();
  duplicate_bad_offset_and_reserved_fields();
  completion_errors_cancel_and_expiry();
  transfer_activity_refresh_and_reset_cleanup();
  write_failures_rollback_and_abort();
  std::cout << "file_receiver_test: all tests passed\n";
  return 0;
}
