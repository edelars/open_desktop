#pragma once

#include "odag_v1.hpp"
#include "file_receiver.hpp"

#include <cstdint>
#include <optional>
#include <string>
#include <string_view>
#include <vector>

namespace od::agent {

enum class AgentOperationStatus { ok, privilege_unavailable, os_error };

struct AgentOperationResult {
  AgentOperationStatus status{AgentOperationStatus::ok};
  std::uint32_t os_error{};
};

// All clock and operating-system interactions are injected. Implementations
// must return monotonic nanoseconds from one process-local clock domain.
class AgentPlatform {
 public:
  virtual ~AgentPlatform() = default;
  virtual std::uint64_t monotonic_ns() noexcept = 0;
  virtual std::int64_t utc_ns() noexcept = 0;
  virtual bool can_set_time() const noexcept = 0;
  virtual bool can_shutdown() const noexcept = 0;
  virtual AgentOperationResult set_utc_ns(std::int64_t utc_ns) noexcept = 0;
  virtual AgentOperationResult request_nonforced_shutdown() noexcept = 0;
};

struct ClipboardConnectionSnapshot {
  std::uint64_t epoch{};
  bool active{};
};

// Implementations own the bridge timeout (at most two seconds) and must make
// take_guest_change nonblocking with a bounded latest-value queue.
class ClipboardPort {
 public:
  virtual ~ClipboardPort() = default;
  // Return a coherent snapshot; increment epoch on each attach, detach, or
  // console-session switch, and clear the port's queue on detachment.
  virtual ClipboardConnectionSnapshot connection_snapshot() noexcept = 0;
  virtual std::uint16_t set_from_host(std::uint32_t generation,
                                      std::string_view text) = 0;
  virtual std::optional<std::string> take_guest_change() = 0;
};

struct AgentSessionConfig {
  std::uint32_t max_payload{61'440};
  std::string build;
  // Must outlive the session. A configured sink signals deployment readiness.
  FileSink* file_sink{};
  ClipboardPort* clipboard_port{};
};

class AgentSession final {
 public:
  static constexpr std::uint32_t kClipboardCapability = 1u << 0;
  static constexpr std::uint32_t kFileDropCapability = 1u << 1;
  static constexpr std::uint32_t kShutdownCapability = 1u << 2;
  static constexpr std::uint32_t kTimeSetCapability = 1u << 3;
  static constexpr std::uint32_t kMaxOutputFrames = 8;

  AgentSession(AgentPlatform& platform, AgentSessionConfig config = {});

  // Starts the HELLO exchange. Subsequent HELLO retries are returned by tick.
  std::vector<odag_v1::Frame> start();
  std::vector<odag_v1::Frame> receive(const odag_v1::Frame& frame);
  std::vector<odag_v1::Frame> tick();

  // Called only from the service's OS shutdown control notification. A
  // successful SHUTDOWN_ACK alone never produces SHUTDOWN_DONE.
  std::vector<odag_v1::Frame> notify_os_shutdown();

  bool ready() const noexcept { return ready_; }
  std::uint32_t receive_max_payload() const noexcept { return receive_max_payload_; }
  std::uint32_t peer_max_payload() const noexcept { return peer_max_payload_; }

 private:
  struct CachedShutdownAck {
    bool valid{};
    std::uint32_t seq{};
    std::vector<std::uint8_t> request_payload;
    odag_v1::Frame response;
  };

  odag_v1::Frame make_hello();
  odag_v1::Frame make_error(std::uint32_t seq, std::uint16_t offending_type,
                            std::uint16_t code, std::uint32_t detail = 0,
                            std::uint16_t version = odag_v1::kVersion) const;
  std::vector<odag_v1::Frame> fail(std::uint32_t seq,
                                  std::uint16_t offending_type,
                                  std::uint32_t detail = 0,
                                  std::uint16_t version = odag_v1::kVersion) const;
  void reset_host_session(std::uint64_t now);
  bool sync_clipboard_connection();

  AgentPlatform& platform_;
  AgentSessionConfig config_;
  std::optional<FileReceiver> file_receiver_;
  bool started_{};
  bool ready_{};
  std::uint32_t next_seq_{1};
  std::uint32_t last_hello_seq_{};
  std::uint32_t hello_attempts_{};
  std::uint64_t next_hello_ns_{};
  std::uint64_t last_host_frame_ns_{};
  std::uint32_t negotiated_bits_{};
  std::uint32_t hello_capability_bits_{};
  std::uint32_t receive_max_payload_{1024};
  std::uint32_t peer_max_payload_{};
  std::uint64_t host_session_id_{};
  std::uint64_t last_host_mono_ns_{};
  bool have_host_mono_{};
  bool shutdown_accepted_{};
  bool shutdown_done_sent_{};
  std::uint32_t shutdown_seq_{};
  CachedShutdownAck shutdown_ack_;
  CachedShutdownAck clipboard_ack_;
  std::optional<std::string> clipboard_echo_;
  std::optional<std::string> clipboard_queued_;
  std::uint32_t clipboard_generation_{1};
  std::uint32_t clipboard_pending_seq_{};
  std::uint32_t clipboard_pending_generation_{};
  std::uint64_t clipboard_sent_ns_{};
  std::optional<std::uint64_t> clipboard_connection_epoch_;
};

}  // namespace od::agent
