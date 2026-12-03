#pragma once

#include <cstdint>
#include <optional>
#include <span>
#include <string>
#include <string_view>
#include <vector>

namespace od::agent {

// The sink owns all path construction beneath the agent-configured inbox.
// commit() must atomically publish without replacing an existing file.
class FileSink {
 public:
  enum class BeginResult { ok, no_space, error };

  virtual ~FileSink() = default;
  virtual bool exists(std::string_view final_name) = 0;
  virtual BeginResult begin(std::string_view temporary_key) = 0;
  virtual bool append(std::string_view temporary_key,
                      std::span<const std::uint8_t> bytes) = 0;
  virtual bool truncate(std::string_view temporary_key,
                        std::uint64_t size) = 0;
  virtual bool commit(std::string_view temporary_key,
                      std::string_view final_name) = 0;
  virtual void remove(std::string_view temporary_key) noexcept = 0;
};

struct FileReceiverConfig {
  std::uint32_t local_max_payload{61'440};
  std::uint32_t peer_max_payload{61'440};
  bool enabled{true};
};

struct FileMessage {
  std::uint16_t type{};
  std::uint32_t seq{};
  std::vector<std::uint8_t> payload;
};

// Pure protocol state machine for host-to-guest FILE_* requests. Time values
// are monotonic nanoseconds from the caller's clock domain.
class FileReceiver final {
 public:
  static constexpr std::uint64_t kMaxFileSize = 16'777'216;
  static constexpr std::uint32_t kMaxChunkSize = 16'384;
  static constexpr std::uint64_t kTransferTimeoutNs = 30'000'000'000ULL;

  static constexpr std::uint16_t kFileOffer = 0x0040;
  static constexpr std::uint16_t kFileOfferReply = 0x0041;
  static constexpr std::uint16_t kFileChunk = 0x0042;
  static constexpr std::uint16_t kFileChunkAck = 0x0043;
  static constexpr std::uint16_t kFileDone = 0x0044;
  static constexpr std::uint16_t kFileResult = 0x0045;
  static constexpr std::uint16_t kFileCancel = 0x0046;
  static constexpr std::uint16_t kError = 0x0005;

  explicit FileReceiver(FileSink& sink, FileReceiverConfig config = {});
  ~FileReceiver();
  FileReceiver(const FileReceiver&) = delete;
  FileReceiver& operator=(const FileReceiver&) = delete;
  FileReceiver(FileReceiver&&) = delete;
  FileReceiver& operator=(FileReceiver&&) = delete;

  // Removes any unfinished temporary file. Call on session reset, host loss,
  // or disconnect; destruction also performs this cleanup.
  void abort() noexcept;
  // Starts a fresh protocol session, dropping both transfer and replay state.
  void reset() noexcept;

  // Returns the response for a valid transfer request. Unknown FILE_CANCEL
  // requests are intentionally ignored and return nullopt.
  std::optional<FileMessage> receive(std::uint16_t type, std::uint32_t seq,
                                     std::span<const std::uint8_t> payload,
                                     std::uint64_t now_ns);

  // Expires an idle transfer and removes its temporary file. Returns true if
  // a transfer was expired.
  bool expire(std::uint64_t now_ns) noexcept;
  bool active() const noexcept { return active_; }
  std::uint64_t next_offset() const noexcept { return next_offset_; }

 private:
  struct CachedResponse {
    bool valid{};
    std::uint32_t seq{};
    std::uint64_t refresh_transfer_id{};
    std::optional<FileMessage> response;
  };

  std::optional<FileMessage> offer(std::uint32_t seq,
                                   std::span<const std::uint8_t> payload,
                                   std::uint64_t now_ns);
  std::optional<FileMessage> chunk(std::uint32_t seq,
                                   std::span<const std::uint8_t> payload,
                                   std::uint64_t now_ns);
  std::optional<FileMessage> done(std::uint32_t seq,
                                  std::span<const std::uint8_t> payload,
                                  std::uint64_t now_ns);
  std::optional<FileMessage> cancel(std::uint32_t seq,
                                   std::span<const std::uint8_t> payload,
                                   std::uint64_t now_ns);
  FileMessage make_error(std::uint32_t seq, std::uint16_t offending_type,
                         std::uint32_t detail) const;
  FileMessage make_offer_reply(std::uint32_t seq, std::uint64_t transfer_id,
                              std::uint16_t status,
                              std::uint32_t chunk_size) const;
  FileMessage make_chunk_ack(std::uint32_t seq, std::uint64_t transfer_id,
                             std::uint64_t next_offset,
                             std::uint16_t status) const;
  FileMessage make_result(std::uint32_t seq, std::uint64_t transfer_id,
                          std::uint16_t status,
                          std::string_view final_name = {}) const;
  std::optional<std::string> select_name(std::string_view requested) const;
  void discard_active() noexcept;
  FileSink& sink_;
  FileReceiverConfig config_;
  std::uint32_t max_chunk_payload_{};
  bool active_{};
  std::uint64_t transfer_id_{};
  std::uint64_t total_size_{};
  std::uint64_t next_offset_{};
  std::uint32_t chunk_size_{};
  std::string temporary_key_;
  std::string final_name_;
  std::uint64_t last_activity_ns_{};
  std::vector<std::uint8_t> content_for_crc_;
  std::uint64_t request_transfer_activity_id_{};
  CachedResponse cache_[4]{};
};

}  // namespace od::agent
