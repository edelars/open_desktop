#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>

#include "win32_event_log.h"

#include <array>
#include <cstddef>
#include <cstdint>
#include <string_view>

namespace od::agent::win32_event_log {
namespace {

constexpr wchar_t kEventSource[] = L"OpenDesktopGuestAgent";
constexpr std::uint16_t kInformationType = EVENTLOG_INFORMATION_TYPE;
constexpr std::uint16_t kErrorType = EVENTLOG_ERROR_TYPE;

Status os_error_status() noexcept {
  const auto error = GetLastError();
  return {StatusCode::os_error, static_cast<std::uint32_t>(error)};
}

void report_cleanup_error(std::uint32_t error) noexcept {
  wchar_t message[128]{};
  const auto count = swprintf_s(
      message, std::size(message),
      L"OpenDesktopGuestAgent: DeregisterEventSource failed (%lu)\n",
      static_cast<unsigned long>(error));
  if (count > 0) OutputDebugStringW(message);
}

}  // namespace

EventLogger::EventLogger() noexcept {
  const auto handle = RegisterEventSourceW(nullptr, kEventSource);
  if (handle == nullptr) {
    open_status_ = os_error_status();
    return;
  }

  handle_ = handle;
  open_status_ = {};
}

EventLogger::~EventLogger() noexcept {
  const auto status = close();
  if (!status.succeeded()) report_cleanup_error(status.os_error);
}

bool EventLogger::is_open() const noexcept { return handle_ != nullptr; }

Status EventLogger::open_status() const noexcept { return open_status_; }

Status EventLogger::write_information(std::wstring_view message) noexcept {
  return write(kInformationType, message);
}

Status EventLogger::write_error(std::wstring_view message) noexcept {
  return write(kErrorType, message);
}

Status EventLogger::write(std::uint16_t event_type,
                          std::wstring_view message) noexcept {
  if (handle_ == nullptr) {
    return open_status_.succeeded()
               ? Status{StatusCode::unavailable, ERROR_INVALID_HANDLE}
               : open_status_;
  }

  std::array<wchar_t, kMaxMessageChars + 1> bounded_message{};
  const auto length = message.size() < kMaxMessageChars
                          ? message.size()
                          : kMaxMessageChars;
  if (message.substr(0, length).find(L'\0') != std::wstring_view::npos) {
    return {StatusCode::invalid_argument, ERROR_INVALID_PARAMETER};
  }
  for (std::size_t i = 0; i < length; ++i) bounded_message[i] = message[i];
  bounded_message[length] = L'\0';

  const wchar_t* insertions[] = {bounded_message.data()};
  if (!ReportEventW(static_cast<HANDLE>(handle_), event_type, 0, 0x00000001,
                    nullptr, 1, 0, insertions, nullptr)) {
    return os_error_status();
  }
  return {};
}

Status EventLogger::close() noexcept {
  if (handle_ == nullptr) return {};

  const auto handle = static_cast<HANDLE>(handle_);
  handle_ = nullptr;
  if (!DeregisterEventSource(handle)) {
    const auto status = os_error_status();
    open_status_ = status;
    return status;
  }

  open_status_ = {StatusCode::unavailable, ERROR_INVALID_HANDLE};
  return {};
}

}  // namespace od::agent::win32_event_log
