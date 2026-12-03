#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <reason.h>
#include <winreg.h>

#include "win32_platform.h"

#include <algorithm>
#include <limits>
#include <utility>

namespace od::agent::win32_platform {
namespace {

constexpr std::uint32_t kMaxIoTimeoutMs = 60'000;
constexpr std::uint64_t kUnixEpochFileTimeMs = 11'644'473'600'000ULL;

Status win32_error(DWORD error) noexcept {
  return {StatusCode::os_error, static_cast<std::uint32_t>(error)};
}

Status enable_privilege(LPCWSTR privilege_name) noexcept {
  HANDLE token = nullptr;
  if (!OpenProcessToken(GetCurrentProcess(),
                        TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &token)) {
    return win32_error(GetLastError());
  }

  LUID luid{};
  if (!LookupPrivilegeValueW(nullptr, privilege_name, &luid)) {
    const auto error = GetLastError();
    CloseHandle(token);
    return win32_error(error);
  }

  TOKEN_PRIVILEGES privileges{};
  privileges.PrivilegeCount = 1;
  privileges.Privileges[0].Luid = luid;
  privileges.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;

  SetLastError(ERROR_SUCCESS);
  const BOOL adjusted = AdjustTokenPrivileges(token, FALSE, &privileges,
                                               0, nullptr, nullptr);
  const DWORD error = GetLastError();
  CloseHandle(token);

  if (!adjusted) return win32_error(error);
  if (error == ERROR_NOT_ALL_ASSIGNED) {
    return {StatusCode::privilege_unavailable, error};
  }
  if (error != ERROR_SUCCESS) return win32_error(error);
  return {};
}

PrivilegeCapability capability_for(LPCWSTR privilege_name) noexcept {
  const Status status = enable_privilege(privilege_name);
  return {status.succeeded(), status.os_error};
}

Status set_timeouts(HANDLE handle, COMMTIMEOUTS timeouts) noexcept {
  if (!SetCommTimeouts(handle, &timeouts)) {
    return win32_error(GetLastError());
  }
  return {};
}

}  // namespace

Capabilities probe_capabilities() noexcept {
  return {capability_for(L"SeSystemtimePrivilege"),
          capability_for(L"SeShutdownPrivilege")};
}

Status set_utc_time_ns(std::int64_t unix_utc_ns) noexcept {
  if (unix_utc_ns < 0) return {StatusCode::invalid_argument, ERROR_INVALID_PARAMETER};

  const auto time_privilege = enable_privilege(L"SeSystemtimePrivilege");
  if (!time_privilege.succeeded()) return time_privilege;

  // SYSTEMTIME has millisecond precision. Truncate sub-millisecond input and
  // check every epoch conversion before passing it to the Windows API.
  const auto unix_ms = static_cast<std::uint64_t>(unix_utc_ns) / 1'000'000ULL;
  if (unix_ms > std::numeric_limits<std::uint64_t>::max() -
                    kUnixEpochFileTimeMs) {
    return {StatusCode::invalid_argument, ERROR_ARITHMETIC_OVERFLOW};
  }
  const auto filetime_ms = kUnixEpochFileTimeMs + unix_ms;
  if (filetime_ms > std::numeric_limits<std::uint64_t>::max() / 10'000ULL) {
    return {StatusCode::invalid_argument, ERROR_ARITHMETIC_OVERFLOW};
  }
  const auto filetime_ticks = filetime_ms * 10'000ULL;

  FILETIME file_time{};
  file_time.dwLowDateTime = static_cast<DWORD>(filetime_ticks & 0xFFFFFFFFULL);
  file_time.dwHighDateTime = static_cast<DWORD>(filetime_ticks >> 32);
  SYSTEMTIME system_time{};
  if (!FileTimeToSystemTime(&file_time, &system_time)) {
    return win32_error(GetLastError());
  }
  if (!SetSystemTime(&system_time)) return win32_error(GetLastError());
  return {};
}

Status request_nonforced_shutdown() noexcept {
  const auto shutdown_privilege = enable_privilege(L"SeShutdownPrivilege");
  if (!shutdown_privilege.succeeded()) return shutdown_privilege;

  if (!InitiateSystemShutdownExW(nullptr, nullptr, 0, FALSE, FALSE,
                                 SHTDN_REASON_MAJOR_OTHER |
                                     SHTDN_REASON_FLAG_PLANNED)) {
    return win32_error(GetLastError());
  }
  return {};
}

SerialPort::~SerialPort() { close(); }

SerialPort::SerialPort(SerialPort&& other) noexcept
    : handle_(std::exchange(other.handle_, nullptr)) {}

SerialPort& SerialPort::operator=(SerialPort&& other) noexcept {
  if (this != &other) {
    close();
    handle_ = std::exchange(other.handle_, nullptr);
  }
  return *this;
}

Status SerialPort::open_com2(std::uint32_t baud_rate) noexcept {
  close();
  if (baud_rate == 0) return {StatusCode::invalid_argument, ERROR_INVALID_PARAMETER};

  HANDLE handle = CreateFileW(L"\\\\.\\COM2", GENERIC_READ | GENERIC_WRITE,
                              0, nullptr, OPEN_EXISTING, 0, nullptr);
  if (handle == INVALID_HANDLE_VALUE) return win32_error(GetLastError());

  DCB dcb{};
  dcb.DCBlength = sizeof(dcb);
  if (!GetCommState(handle, &dcb)) {
    const auto error = GetLastError();
    CloseHandle(handle);
    return win32_error(error);
  }
  dcb.BaudRate = baud_rate;
  dcb.fBinary = TRUE;
  dcb.fParity = FALSE;
  dcb.fOutxCtsFlow = FALSE;
  dcb.fOutxDsrFlow = FALSE;
  dcb.fDtrControl = DTR_CONTROL_DISABLE;
  dcb.fDsrSensitivity = FALSE;
  dcb.fTXContinueOnXoff = TRUE;
  dcb.fOutX = FALSE;
  dcb.fInX = FALSE;
  dcb.fErrorChar = FALSE;
  dcb.fNull = FALSE;
  dcb.fRtsControl = RTS_CONTROL_DISABLE;
  dcb.fAbortOnError = FALSE;
  dcb.ByteSize = 8;
  dcb.Parity = NOPARITY;
  dcb.StopBits = ONESTOPBIT;
  if (!SetCommState(handle, &dcb)) {
    const auto error = GetLastError();
    CloseHandle(handle);
    return win32_error(error);
  }

  handle_ = handle;
  return {};
}

void SerialPort::close() noexcept {
  if (handle_ != nullptr) {
    CloseHandle(static_cast<HANDLE>(handle_));
    handle_ = nullptr;
  }
}

bool SerialPort::is_open() const noexcept { return handle_ != nullptr; }

IoResult SerialPort::read_some(std::span<std::uint8_t> buffer,
                               std::uint32_t timeout_ms) noexcept {
  if (handle_ == nullptr || buffer.empty() || timeout_ms == 0 ||
      timeout_ms > kMaxIoTimeoutMs ||
      buffer.size() > std::numeric_limits<DWORD>::max()) {
    return {{StatusCode::invalid_argument, ERROR_INVALID_PARAMETER}, 0};
  }

  COMMTIMEOUTS timeouts{};
  timeouts.ReadIntervalTimeout = MAXDWORD;
  timeouts.ReadTotalTimeoutMultiplier = MAXDWORD;
  timeouts.ReadTotalTimeoutConstant = timeout_ms;
  const auto timeout_status =
      set_timeouts(static_cast<HANDLE>(handle_), timeouts);
  if (!timeout_status.succeeded()) return {timeout_status, 0};

  DWORD transferred = 0;
  if (!ReadFile(static_cast<HANDLE>(handle_), buffer.data(),
                static_cast<DWORD>(buffer.size()), &transferred, nullptr)) {
    return {win32_error(GetLastError()), transferred};
  }
  if (transferred == 0) return {{StatusCode::timeout, ERROR_TIMEOUT}, 0};
  return {{}, transferred};
}

IoResult SerialPort::write_all(std::span<const std::uint8_t> buffer,
                               std::uint32_t timeout_ms) noexcept {
  if (handle_ == nullptr || timeout_ms == 0 || timeout_ms > kMaxIoTimeoutMs) {
    return {{StatusCode::invalid_argument, ERROR_INVALID_PARAMETER}, 0};
  }
  if (buffer.empty()) return {{}, 0};

  const auto start = GetTickCount64();
  std::size_t transferred_total = 0;
  while (transferred_total < buffer.size()) {
    const auto elapsed = GetTickCount64() - start;
    if (elapsed >= timeout_ms) {
      return {{StatusCode::timeout, ERROR_TIMEOUT}, transferred_total};
    }
    const auto remaining = timeout_ms - static_cast<std::uint32_t>(elapsed);

    COMMTIMEOUTS timeouts{};
    timeouts.WriteTotalTimeoutConstant = remaining;
    const auto timeout_status =
        set_timeouts(static_cast<HANDLE>(handle_), timeouts);
    if (!timeout_status.succeeded()) {
      return {timeout_status, transferred_total};
    }

    const auto left = buffer.size() - transferred_total;
    const auto chunk_size = static_cast<DWORD>(std::min<std::size_t>(
        left, std::numeric_limits<DWORD>::max()));
    DWORD written = 0;
    if (!WriteFile(static_cast<HANDLE>(handle_), buffer.data() + transferred_total,
                   chunk_size, &written, nullptr)) {
      return {win32_error(GetLastError()), transferred_total + written};
    }
    transferred_total += written;
    if (written == 0) {
      return {{StatusCode::timeout, ERROR_TIMEOUT}, transferred_total};
    }
  }
  return {{}, transferred_total};
}

}  // namespace od::agent::win32_platform
