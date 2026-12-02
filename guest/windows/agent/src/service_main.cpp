#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <winsvc.h>

#include "agent_session.hpp"
#include "odag_v1.hpp"
#include "win32_event_log.h"
#include "win32_file_sink.h"
#include "win32_inbox.h"
#include "win32_platform.h"

#ifdef OD_CLIPBOARD_TEST_ONLY
#include "win32_clipboard_service_port.h"
#include <shlobj.h>
#endif

#include <algorithm>
#include <array>
#include <atomic>
#include <chrono>
#include <cstdint>
#include <cwchar>
#include <exception>
#include <iterator>
#include <memory>
#include <optional>
#include <span>
#include <string>
#include <thread>
#include <vector>

namespace od::agent {
namespace {

constexpr wchar_t kServiceName[] = L"OpenDesktopGuestAgent";
constexpr DWORD kReadTimeoutMs = 100;
constexpr DWORD kWriteTimeoutMs = 5'000;
constexpr std::uint64_t kByteTimeoutNs = 2'000'000'000ULL;
constexpr std::uint64_t kDiagnosticsPeriodNs = 60'000'000'000ULL;
constexpr std::uint16_t kTypeError = 0x0005;
constexpr std::uint16_t kTypeShutdownAck = 0x0021;
constexpr std::uint16_t kTypeShutdownDone = 0x0022;
constexpr std::uint16_t kErrorPayloadTooLarge = 4;
using win32_event_log::EventLogger;

#ifdef OD_CLIPBOARD_TEST_ONLY
// This gate only checks the deployment expected for test runs. It does not
// establish the installer, endpoint, or shutdown guarantees needed in production.
bool clipboard_test_bridge_installed() {
  PWSTR raw_path = nullptr;
  const auto result = SHGetKnownFolderPath(FOLDERID_ProgramFiles, 0, nullptr,
                                            &raw_path);
  const std::unique_ptr<wchar_t, decltype(&CoTaskMemFree)> program_files(
      raw_path, &CoTaskMemFree);
  if (FAILED(result) || !program_files) return false;

  const std::wstring path = std::wstring(program_files.get()) +
      L"\\OpenDesktop\\Agent\\OpenDesktopClipboardBridge.exe";
  const DWORD attributes = GetFileAttributesW(path.c_str());
  if (attributes == INVALID_FILE_ATTRIBUTES ||
      (attributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT |
                     FILE_ATTRIBUTE_DEVICE)) != 0) return false;

  const std::wstring expected = L"\"" + path + L"\"";
  std::vector<wchar_t> value(expected.size() + 1);
  HKEY key = nullptr;
  if (RegOpenKeyExW(HKEY_LOCAL_MACHINE,
                    L"SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Run", 0,
                    KEY_QUERY_VALUE | KEY_WOW64_64KEY, &key) != ERROR_SUCCESS) {
    return false;
  }
  DWORD bytes = static_cast<DWORD>(value.size() * sizeof(wchar_t));
  DWORD type = 0;
  const auto status = RegQueryValueExW(key, L"OpenDesktopClipboardBridge",
                                       nullptr, &type,
                                       reinterpret_cast<BYTE*>(value.data()),
                                       &bytes);
  RegCloseKey(key);
  return status == ERROR_SUCCESS && type == REG_SZ &&
         bytes == value.size() * sizeof(wchar_t) &&
         std::equal(value.begin(), value.end(), expected.c_str());
}
#endif

enum class StopReason : LONG { none, stop, shutdown };

struct ServiceState {
  SRWLOCK lifecycle_lock = SRWLOCK_INIT;
  SERVICE_STATUS_HANDLE status_handle{};
  HANDLE stop_event{};
  SERVICE_STATUS current_status{};
  bool finalizing{};
  std::atomic<StopReason> stop_reason{StopReason::none};
  std::atomic<bool> shutdown_request_accepted{false};
  std::atomic<DWORD> failure_error{NO_ERROR};
  std::uint64_t status_failure_count{};
  DWORD last_status_failure{};
  EventLogger event_logger;
};

struct ReceivedErrorSummary {
  std::uint64_t count{};
  std::uint16_t last_code{};
  std::uint32_t last_seq{};
};

void log_event(EventLogger& logger, const wchar_t* message,
               bool error = false) noexcept {
  const auto status = error ? logger.write_error(message)
                            : logger.write_information(message);
  if (status.succeeded()) return;

  wchar_t fallback[512]{};
  std::swprintf(
      fallback, std::size(fallback),
      L"ODAG service: Application Event Log write failed (code=%u error=%lu); "
      L"event: %.*ls\n",
      static_cast<unsigned>(status.code),
      static_cast<unsigned long>(status.os_error),
      static_cast<int>(win32_event_log::kMaxMessageChars), message);
  OutputDebugStringW(fallback);
}

void log_os_error(EventLogger& logger, const wchar_t* operation,
                  DWORD error) noexcept {
  wchar_t message[192]{};
  std::swprintf(message, std::size(message), L"ODAG service: %ls failed (%lu)\n",
                operation, static_cast<unsigned long>(error));
  log_event(logger, message, true);
}

void record_status_failure(ServiceState& state, DWORD error) noexcept {
  ++state.status_failure_count;
  state.last_status_failure = error;
}

void log_pending_status_failures(EventLogger& logger,
                                 ServiceState& state) noexcept {
  AcquireSRWLockExclusive(&state.lifecycle_lock);
  const auto count = state.status_failure_count;
  const auto last_error = state.last_status_failure;
  state.status_failure_count = 0;
  state.last_status_failure = NO_ERROR;
  ReleaseSRWLockExclusive(&state.lifecycle_lock);
  if (count == 0) return;

  wchar_t message[160]{};
  std::swprintf(message, std::size(message),
                L"ODAG service: SetServiceStatus failures=%llu last_error=%lu",
                static_cast<unsigned long long>(count),
                static_cast<unsigned long>(last_error));
  log_event(logger, message, true);
}

void log_diagnostics(EventLogger& logger,
                     const odag_v1::ParserStats& parser_stats,
                     std::uint64_t rx_frames, std::uint64_t tx_frames,
                     std::uint64_t oversized_errors,
                     const ReceivedErrorSummary& errors) noexcept {
  wchar_t message[win32_event_log::kMaxMessageChars + 1]{};
  std::swprintf(
      message, std::size(message),
      L"ODAG service: rx=%llu tx=%llu over_err=%llu dropped=%llu "
      L"hdr_crc=%llu payload_crc=%llu version=%llu oversized=%llu "
      L"timeouts=%llu received_errors=%llu last_error_code=%u "
      L"last_error_seq=%lu",
      static_cast<unsigned long long>(rx_frames),
      static_cast<unsigned long long>(tx_frames),
      static_cast<unsigned long long>(oversized_errors),
      static_cast<unsigned long long>(parser_stats.dropped_bytes),
      static_cast<unsigned long long>(parser_stats.bad_header_crc),
      static_cast<unsigned long long>(parser_stats.bad_payload_crc),
      static_cast<unsigned long long>(parser_stats.invalid_version),
      static_cast<unsigned long long>(parser_stats.oversized),
      static_cast<unsigned long long>(parser_stats.byte_timeouts),
      static_cast<unsigned long long>(errors.count),
      static_cast<unsigned>(errors.last_code),
      static_cast<unsigned long>(errors.last_seq));
  log_event(logger, message, errors.count != 0);
}

std::uint64_t monotonic_now_ns() noexcept {
  const auto elapsed = std::chrono::steady_clock::now().time_since_epoch();
  return static_cast<std::uint64_t>(
      std::chrono::duration_cast<std::chrono::nanoseconds>(elapsed).count());
}

class Win32AgentPlatform final : public AgentPlatform {
 public:
  explicit Win32AgentPlatform(win32_platform::Capabilities capabilities) noexcept
      : capabilities_(capabilities) {}

  std::uint64_t monotonic_ns() noexcept override { return monotonic_now_ns(); }

  std::int64_t utc_ns() noexcept override {
    return std::chrono::duration_cast<std::chrono::nanoseconds>(
               std::chrono::system_clock::now().time_since_epoch())
        .count();
  }

  bool can_set_time() const noexcept override {
    return capabilities_.time_set.available;
  }

  bool can_shutdown() const noexcept override {
    return capabilities_.shutdown.available;
  }

  AgentOperationResult set_utc_ns(std::int64_t utc_ns) noexcept override {
    const auto result = win32_platform::set_utc_time_ns(utc_ns);
    if (result.succeeded()) return {};
    return {result.code == win32_platform::StatusCode::privilege_unavailable
                ? AgentOperationStatus::privilege_unavailable
                : AgentOperationStatus::os_error,
            result.os_error};
  }

  AgentOperationResult request_nonforced_shutdown() noexcept override {
    const auto result = win32_platform::request_nonforced_shutdown();
    if (result.succeeded()) return {};
    return {result.code == win32_platform::StatusCode::privilege_unavailable
                ? AgentOperationStatus::privilege_unavailable
                : AgentOperationStatus::os_error,
            result.os_error};
  }

 private:
  win32_platform::Capabilities capabilities_;
};

bool write_frames(win32_platform::SerialPort& serial,
                  const std::vector<odag_v1::Frame>& frames,
                  ServiceState& state, std::uint64_t& tx_frames) {
  const auto frame_allowed = [](StopReason reason, const odag_v1::Frame& frame) {
    return reason != StopReason::shutdown || frame.type == kTypeShutdownAck ||
           frame.type == kTypeShutdownDone;
  };
  for (const auto& frame : frames) {
    auto stop_reason = state.stop_reason.load(std::memory_order_acquire);
    if (stop_reason == StopReason::stop) return false;
    if (!frame_allowed(stop_reason, frame)) continue;

    const auto bytes = odag_v1::encode(frame);
    stop_reason = state.stop_reason.load(std::memory_order_acquire);
    if (stop_reason == StopReason::stop) return false;
    if (!frame_allowed(stop_reason, frame)) continue;
    const auto result = serial.write_all(bytes, kWriteTimeoutMs);
    if (!result.status.succeeded()) {
      log_os_error(state.event_logger, L"serial write", result.status.os_error);
      state.failure_error.store(result.status.os_error, std::memory_order_release);
      return false;
    }
    ++tx_frames;
    if (frame.type == kTypeShutdownAck && frame.payload.size() == 8 &&
        frame.payload[0] == 0 && frame.payload[1] == 0) {
      state.shutdown_request_accepted.store(true, std::memory_order_release);
    }
  }
  return true;
}

bool emit_oversize_error(const odag_v1::ParseEvent& event,
                         od::agent::odag_v1::StreamParser& parser,
                         win32_platform::SerialPort& serial,
                         ServiceState& state, std::uint64_t& tx_frames,
                         std::uint64_t& oversized_errors) {
  // The parser already suppresses oversized ERROR frames. Keep the guard here
  // as a protocol boundary in case another parser implementation is substituted.
  if (event.offending_type == kTypeError) return true;

  odag_v1::Frame error{odag_v1::kVersion, kTypeError, event.seq,
                       std::vector<std::uint8_t>(8, 0)};
  const auto put_u16 = [&error](std::size_t offset, std::uint16_t value) {
    error.payload[offset] = static_cast<std::uint8_t>(value);
    error.payload[offset + 1] = static_cast<std::uint8_t>(value >> 8);
  };
  const auto put_u32 = [&error](std::size_t offset, std::uint32_t value) {
    for (unsigned i = 0; i < 4; ++i) {
      error.payload[offset + i] = static_cast<std::uint8_t>(value >> (8 * i));
    }
  };
  put_u16(0, kErrorPayloadTooLarge);
  put_u16(2, event.offending_type);
  put_u32(4, parser.max_payload());
  ++oversized_errors;
  return write_frames(serial, {error}, state, tx_frames);
}

bool finish_shutdown_notification(ServiceState& state, AgentSession& session,
                                  win32_platform::SerialPort& serial,
                                  std::uint64_t& tx_frames) {
  if (state.stop_reason.load(std::memory_order_acquire) != StopReason::shutdown) {
    return false;
  }
  if (state.shutdown_request_accepted.load(std::memory_order_acquire)) {
    const auto done = session.notify_os_shutdown();
    (void)write_frames(serial, done, state, tx_frames);
  }
  return true;
}

bool handle_parse_event(const odag_v1::ParseEvent& event,
                        odag_v1::StreamParser& parser, AgentSession& session,
                        win32_platform::SerialPort& serial, ServiceState& state,
                        std::uint64_t& rx_frames, std::uint64_t& tx_frames,
                        std::uint64_t& oversized_errors,
                        ReceivedErrorSummary& received_errors) {
  if (state.stop_reason.load(std::memory_order_acquire) != StopReason::none) {
    return true;
  }
  if (event.kind == odag_v1::EventKind::payload_too_large) {
    return emit_oversize_error(event, parser, serial, state, tx_frames,
                               oversized_errors);
  }

  ++rx_frames;
  if (event.frame.type == kTypeError && event.frame.payload.size() >= 2) {
    ++received_errors.count;
    received_errors.last_code = static_cast<std::uint16_t>(event.frame.payload[0]) |
                                (static_cast<std::uint16_t>(event.frame.payload[1]) << 8);
    received_errors.last_seq = event.frame.seq;
  }

  const auto responses = session.receive(event.frame);
  parser.set_max_payload(session.receive_max_payload());
  return write_frames(serial, responses, state, tx_frames);
}

void run_serial_worker(ServiceState& state) {
  auto& logger = state.event_logger;
  win32_platform::SerialPort serial;
  // One bounded startup attempt; a failed open stops the service so SCM can
  // report failure and an operator can restart it after fixing COM2.
  const auto open_status = serial.open_com2();
  if (!open_status.succeeded()) {
    log_os_error(logger, L"single COM2 startup attempt", open_status.os_error);
    state.failure_error.store(open_status.os_error, std::memory_order_release);
    return;
  }

  const auto capabilities = win32_platform::probe_capabilities();
  if (!capabilities.time_set.available) {
    log_os_error(logger, L"enable SeSystemtimePrivilege",
                 capabilities.time_set.os_error);
  }
  if (!capabilities.shutdown.available) {
    log_os_error(logger, L"enable SeShutdownPrivilege",
                 capabilities.shutdown.os_error);
  }

  // Keep the validated namespace handles alive until after the session and
  // sink are destroyed, including on early worker exit.
  auto inbox = Win32Inbox::discover();
  std::optional<Win32FileSink> file_sink;
  if (inbox.ready()) file_sink.emplace(inbox.path());
  FileSink* ready_sink = file_sink && file_sink->ready() ? &*file_sink : nullptr;
  log_event(logger, ready_sink ? L"ODAG service: file drop ready"
                              : L"ODAG service: file drop unavailable");

  Win32AgentPlatform platform(capabilities);
#ifdef OD_CLIPBOARD_TEST_ONLY
  std::unique_ptr<Win32ClipboardServicePort> clipboard_port;
  try {
    if (clipboard_test_bridge_installed()) {
      clipboard_port = std::make_unique<Win32ClipboardServicePort>();
    }
  } catch (const std::exception&) {
    // Clipboard setup must not disable serial, file, time, or shutdown support.
  }
  log_event(logger, clipboard_port ? L"ODAG service: test clipboard available"
                                  : L"ODAG service: test clipboard unavailable");
#endif
  AgentSession session(platform, AgentSessionConfig{odag_v1::kMaxPayload,
                                                    "open-desktop-agent/1",
                                                    ready_sink
#ifdef OD_CLIPBOARD_TEST_ONLY
                                                    , clipboard_port.get()
#endif
                                                    });
  odag_v1::StreamParser parser;
  parser.set_max_payload(1'024);

  std::uint64_t rx_frames = 0;
  std::uint64_t tx_frames = 0;
  std::uint64_t oversized_errors = 0;
  ReceivedErrorSummary received_errors;
  auto now = monotonic_now_ns();
  auto last_byte_ns = now;
  auto next_diagnostics_ns = now + kDiagnosticsPeriodNs;

  if (!write_frames(serial, session.start(), state, tx_frames)) return;

  std::array<std::uint8_t, 1024> input{};
  bool io_ok = true;
  while (true) {
    if (finish_shutdown_notification(state, session, serial, tx_frames)) break;
    if (WaitForSingleObject(state.stop_event, 0) == WAIT_OBJECT_0 ||
        state.stop_reason.load(std::memory_order_acquire) == StopReason::stop) {
      if (finish_shutdown_notification(state, session, serial, tx_frames)) break;
      break;
    }

    const auto read = serial.read_some(input, kReadTimeoutMs);
    if (read.status.succeeded()) {
      now = monotonic_now_ns();
      if (now >= last_byte_ns && now - last_byte_ns >= kByteTimeoutNs) {
        parser.on_byte_timeout([&](const odag_v1::ParseEvent& event) {
          if (io_ok) {
            io_ok = handle_parse_event(event, parser, session, serial, state,
                                       rx_frames, tx_frames, oversized_errors,
                                       received_errors);
          }
        });
        if (!io_ok) {
          (void)finish_shutdown_notification(state, session, serial, tx_frames);
          break;
        }
        if (finish_shutdown_notification(state, session, serial, tx_frames)) {
          break;
        }
        if (state.stop_reason.load(std::memory_order_acquire) == StopReason::stop) {
          break;
        }
      }
      last_byte_ns = now;
      parser.feed(std::span<const std::uint8_t>(input.data(), read.transferred),
                  [&](const odag_v1::ParseEvent& event) {
                    if (io_ok) {
                      io_ok = handle_parse_event(event, parser, session, serial,
                                                 state, rx_frames, tx_frames,
                                                 oversized_errors,
                                                 received_errors);
                    }
                  });
      if (!io_ok) {
        if (finish_shutdown_notification(state, session, serial, tx_frames)) break;
        break;
      }
    } else if (read.status.code != win32_platform::StatusCode::timeout) {
      log_os_error(logger, L"serial read", read.status.os_error);
      state.failure_error.store(read.status.os_error, std::memory_order_release);
      (void)finish_shutdown_notification(state, session, serial, tx_frames);
      break;
    } else {
      now = monotonic_now_ns();
      if (now >= last_byte_ns && now - last_byte_ns >= kByteTimeoutNs) {
        parser.on_byte_timeout([&](const odag_v1::ParseEvent& event) {
          if (io_ok) {
            io_ok = handle_parse_event(event, parser, session, serial, state,
                                       rx_frames, tx_frames, oversized_errors,
                                       received_errors);
          }
        });
        last_byte_ns = now;
        if (!io_ok) {
          (void)finish_shutdown_notification(state, session, serial, tx_frames);
          break;
        }
      }
    }

    if (finish_shutdown_notification(state, session, serial, tx_frames)) break;

    if (WaitForSingleObject(state.stop_event, 0) == WAIT_OBJECT_0 ||
        state.stop_reason.load(std::memory_order_acquire) != StopReason::none) {
      if (finish_shutdown_notification(state, session, serial, tx_frames)) break;
      break;
    }

    const auto tick_frames = session.tick();
    parser.set_max_payload(session.receive_max_payload());
    if (!write_frames(serial, tick_frames, state, tx_frames)) {
      if (finish_shutdown_notification(state, session, serial, tx_frames)) break;
      break;
    }

    now = monotonic_now_ns();
    if (now >= next_diagnostics_ns) {
      log_diagnostics(logger, parser.stats(), rx_frames, tx_frames,
                      oversized_errors, received_errors);
      log_pending_status_failures(logger, state);
      next_diagnostics_ns = now + kDiagnosticsPeriodNs;
    }
  }
  const auto final_parser_stats = parser.stats();
  if (rx_frames != 0 || tx_frames != 0 || oversized_errors != 0 ||
      received_errors.count != 0 || final_parser_stats.dropped_bytes != 0 ||
      final_parser_stats.bad_header_crc != 0 ||
      final_parser_stats.bad_payload_crc != 0 ||
      final_parser_stats.invalid_version != 0 ||
      final_parser_stats.oversized != 0 ||
      final_parser_stats.byte_timeouts != 0) {
    log_diagnostics(logger, final_parser_stats, rx_frames, tx_frames,
                    oversized_errors, received_errors);
  }
  (void)io_ok;
}

void set_status_locked(ServiceState& state, DWORD current_state, DWORD controls,
                       DWORD win32_exit_code = NO_ERROR,
                       DWORD service_exit_code = 0, DWORD checkpoint = 0,
                       DWORD wait_hint = 0) noexcept {
  SERVICE_STATUS status{};
  status.dwServiceType = SERVICE_WIN32_OWN_PROCESS;
  status.dwCurrentState = current_state;
  status.dwControlsAccepted = controls;
  status.dwWin32ExitCode = win32_exit_code;
  status.dwServiceSpecificExitCode = service_exit_code;
  status.dwCheckPoint = checkpoint;
  status.dwWaitHint = wait_hint;
  state.current_status = status;
  if (!SetServiceStatus(state.status_handle, &status)) {
    record_status_failure(state, GetLastError());
  }
}

void set_status(ServiceState& state, DWORD current_state, DWORD controls,
                DWORD win32_exit_code = NO_ERROR,
                DWORD service_exit_code = 0, DWORD checkpoint = 0,
                DWORD wait_hint = 0) noexcept {
  AcquireSRWLockExclusive(&state.lifecycle_lock);
  if (!state.finalizing) {
    set_status_locked(state, current_state, controls, win32_exit_code,
                      service_exit_code, checkpoint, wait_hint);
  }
  ReleaseSRWLockExclusive(&state.lifecycle_lock);
}

void prepare_to_finish_service(ServiceState& state) noexcept {
  AcquireSRWLockExclusive(&state.lifecycle_lock);
  state.finalizing = true;
  if (state.stop_event != nullptr) {
    CloseHandle(state.stop_event);
    state.stop_event = nullptr;
  }
  ReleaseSRWLockExclusive(&state.lifecycle_lock);
}

void finish_service(ServiceState& state, DWORD win32_exit_code) noexcept {
  SERVICE_STATUS status{};
  status.dwServiceType = SERVICE_WIN32_OWN_PROCESS;
  status.dwCurrentState = SERVICE_STOPPED;
  status.dwWin32ExitCode = win32_exit_code;
  if (!SetServiceStatus(state.status_handle, &status)) {
    log_os_error(state.event_logger, L"SetServiceStatus(STOPPED)",
                 GetLastError());
  }
}

DWORD WINAPI service_control_handler(DWORD control, DWORD, void*,
                                     void* context) noexcept {
  auto& state = *static_cast<ServiceState*>(context);
  AcquireSRWLockExclusive(&state.lifecycle_lock);
  if (state.finalizing) {
    ReleaseSRWLockExclusive(&state.lifecycle_lock);
    return NO_ERROR;
  }

  DWORD result = NO_ERROR;
  switch (control) {
    case SERVICE_CONTROL_STOP: {
      auto expected = StopReason::none;
      state.stop_reason.compare_exchange_strong(
          expected, StopReason::stop, std::memory_order_acq_rel);
      set_status_locked(state, SERVICE_STOP_PENDING, 0, NO_ERROR, 0, 1, 50'000);
      SetEvent(state.stop_event);
      break;
    }
    case SERVICE_CONTROL_SHUTDOWN:
      state.stop_reason.store(StopReason::shutdown, std::memory_order_release);
      set_status_locked(state, SERVICE_STOP_PENDING, 0, NO_ERROR, 0, 1, 50'000);
      SetEvent(state.stop_event);
      break;
    case SERVICE_CONTROL_INTERROGATE:
      if (state.current_status.dwCurrentState != 0 &&
          !SetServiceStatus(state.status_handle, &state.current_status)) {
        record_status_failure(state, GetLastError());
      }
      break;
    default:
      result = ERROR_CALL_NOT_IMPLEMENTED;
      break;
  }
  ReleaseSRWLockExclusive(&state.lifecycle_lock);
  return result;
}

void WINAPI service_main(DWORD, wchar_t**) {
  static ServiceState state;
  log_event(state.event_logger, L"ODAG service starting");
  state.status_handle = RegisterServiceCtrlHandlerExW(
      kServiceName, service_control_handler, &state);
  if (state.status_handle == nullptr) {
    log_os_error(state.event_logger, L"RegisterServiceCtrlHandlerExW",
                 GetLastError());
    return;
  }
  set_status(state, SERVICE_START_PENDING, 0, NO_ERROR, 0, 1, 10'000);
  log_pending_status_failures(state.event_logger, state);

  state.stop_event = CreateEventW(nullptr, TRUE, FALSE, nullptr);
  if (state.stop_event == nullptr) {
    const auto error = GetLastError();
    log_os_error(state.event_logger, L"CreateEvent", error);
    prepare_to_finish_service(state);
    log_pending_status_failures(state.event_logger, state);
    log_event(state.event_logger, L"ODAG service stopping during startup", true);
    finish_service(state, error);
    return;
  }

  set_status(state, SERVICE_RUNNING,
             SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN);
  log_pending_status_failures(state.event_logger, state);
  log_event(state.event_logger, L"ODAG service running");

  std::thread worker([] { run_serial_worker(state); });
  worker.join();

  const auto failure = state.failure_error.load(std::memory_order_acquire);
  prepare_to_finish_service(state);
  log_pending_status_failures(state.event_logger, state);
  wchar_t stop_message[160]{};
  const auto reason = state.stop_reason.load(std::memory_order_acquire);
  const auto* reason_text = reason == StopReason::shutdown
                                ? L"shutdown"
                                : reason == StopReason::stop ? L"stop"
                                                             : L"worker exit";
  std::swprintf(stop_message, std::size(stop_message),
                L"ODAG service stopping: reason=%ls failure=%lu",
                reason_text, static_cast<unsigned long>(failure));
  log_event(state.event_logger, stop_message,
            failure != NO_ERROR || reason == StopReason::none);
  finish_service(state, failure);
}

}  // namespace
}  // namespace od::agent

int wmain() {
  SERVICE_TABLE_ENTRYW service_table[] = {
      {const_cast<LPWSTR>(od::agent::kServiceName), od::agent::service_main},
      {nullptr, nullptr},
  };
  if (!StartServiceCtrlDispatcherW(service_table)) {
    const auto error = GetLastError();
    od::agent::win32_event_log::EventLogger logger;
    od::agent::log_os_error(logger, L"StartServiceCtrlDispatcherW", error);
    return static_cast<int>(error);
  }
  return 0;
}
