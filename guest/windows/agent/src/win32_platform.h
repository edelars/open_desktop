#pragma once

#include <cstddef>
#include <cstdint>
#include <span>

namespace od::agent::win32_platform {

enum class StatusCode {
  ok,
  timeout,
  invalid_argument,
  privilege_unavailable,
  os_error,
};

struct Status {
  StatusCode code{StatusCode::ok};
  std::uint32_t os_error{};

  constexpr bool succeeded() const noexcept { return code == StatusCode::ok; }
};

struct IoResult {
  Status status{};
  std::size_t transferred{};
};

struct PrivilegeCapability {
  bool available{};
  std::uint32_t os_error{};
};

struct Capabilities {
  PrivilegeCapability time_set;
  PrivilegeCapability shutdown;
};

// Enables each narrowly-scoped privilege on the current process token.
// A capability is available only when AdjustTokenPrivileges reports that the
// token already contains and enabled the requested privilege.
Capabilities probe_capabilities() noexcept;

// Applies an absolute Unix UTC timestamp in nanoseconds. Negative and
// unrepresentable timestamps are rejected before calling Windows.
Status set_utc_time_ns(std::int64_t unix_utc_ns) noexcept;

// Requests local shutdown without forcing applications to close. Success
// means Windows accepted the asynchronous request, not that shutdown finished.
Status request_nonforced_shutdown() noexcept;

class SerialPort final {
 public:
  SerialPort() noexcept = default;
  ~SerialPort();

  SerialPort(const SerialPort&) = delete;
  SerialPort& operator=(const SerialPort&) = delete;
  SerialPort(SerialPort&& other) noexcept;
  SerialPort& operator=(SerialPort&& other) noexcept;

  // Opens \\.\COM2 exclusively with OPEN_EXISTING and configures 8N1.
  Status open_com2(std::uint32_t baud_rate = 115200) noexcept;
  void close() noexcept;
  bool is_open() const noexcept;

  // read_some uses one synchronous ReadFile call. write_all may loop over
  // partial writes within one 60-second total deadline. A zero-byte successful
  // read/write is reported as timeout.
  IoResult read_some(std::span<std::uint8_t> buffer,
                     std::uint32_t timeout_ms) noexcept;
  IoResult write_all(std::span<const std::uint8_t> buffer,
                     std::uint32_t timeout_ms) noexcept;

 private:
  void* handle_{};
};

}  // namespace od::agent::win32_platform
