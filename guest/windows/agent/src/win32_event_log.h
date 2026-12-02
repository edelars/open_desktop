#pragma once

#include <cstddef>
#include <cstdint>
#include <string_view>

namespace od::agent::win32_event_log {

inline constexpr std::size_t kMaxMessageChars = 384;

enum class StatusCode {
  ok,
  unavailable,
  invalid_argument,
  os_error,
};

struct Status {
  StatusCode code{StatusCode::ok};
  std::uint32_t os_error{};

  constexpr bool succeeded() const noexcept { return code == StatusCode::ok; }
};

// Writes metadata-only messages to the Application event log under the
// OpenDesktopGuestAgent source. The source should be registered by the
// installer; if it is absent, Windows may route the event to Application
// without a formatted description. This class does not install/register it.
//
// Callers must pass preformatted diagnostic text and must not include clipboard
// text, file contents, or other guest payloads. Text is capped at
// kMaxMessageChars UTF-16 code units. On failure, Status carries GetLastError()
// so a caller can report/fallback (for example, to OutputDebugStringW).
class EventLogger final {
 public:
  EventLogger() noexcept;
  ~EventLogger() noexcept;

  EventLogger(const EventLogger&) = delete;
  EventLogger& operator=(const EventLogger&) = delete;
  EventLogger(EventLogger&&) = delete;
  EventLogger& operator=(EventLogger&&) = delete;

  bool is_open() const noexcept;
  Status open_status() const noexcept;

  Status write_information(std::wstring_view message) noexcept;
  Status write_error(std::wstring_view message) noexcept;

  // Explicit close exposes deregistration errors. The destructor also closes
  // an outstanding handle and sends a best-effort debugger diagnostic if that
  // final cleanup fails.
  Status close() noexcept;

 private:
  Status write(std::uint16_t event_type, std::wstring_view message) noexcept;

  void* handle_{};
  Status open_status_{};
};

}  // namespace od::agent::win32_event_log
