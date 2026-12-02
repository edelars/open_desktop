#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>

#include "win32_file_sink.h"

#include <algorithm>
#include <atomic>
#include <limits>
#include <string>
#include <utility>
#include <vector>

namespace od::agent {
namespace {

constexpr std::size_t kMaxProtocolNameBytes = 255;
constexpr std::size_t kMaxProtocolNameUnits = 255;
constexpr unsigned kTempNameAttempts = 16;

std::atomic<std::uint64_t> g_temp_counter{0};

bool utf8_to_utf16(std::string_view input, std::wstring& output) {
  if (input.empty() || input.size() > kMaxProtocolNameBytes ||
      input.size() > static_cast<std::size_t>(std::numeric_limits<int>::max()) ||
      input.find('\0') != std::string_view::npos) {
    return false;
  }

  const int input_size = static_cast<int>(input.size());
  const int needed = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS,
                                         input.data(), input_size, nullptr, 0);
  if (needed <= 0 || static_cast<std::size_t>(needed) > kMaxProtocolNameUnits) {
    return false;
  }
  output.resize(static_cast<std::size_t>(needed));
  const int written = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS,
                                          input.data(), input_size,
                                          output.data(), needed);
  return written == needed;
}

wchar_t ascii_lower(wchar_t value) noexcept {
  if (value >= L'A' && value <= L'Z') return value + (L'a' - L'A');
  return value;
}

bool reserved_device_stem(std::wstring_view stem) noexcept {
  while (!stem.empty() && (stem.back() == L' ' || stem.back() == L'.')) {
    stem.remove_suffix(1);
  }
  std::wstring lowered;
  lowered.reserve(stem.size());
  for (const wchar_t ch : stem) lowered.push_back(ascii_lower(ch));

  if (lowered == L"con" || lowered == L"prn" || lowered == L"aux" ||
      lowered == L"nul" || lowered == L"conin$" || lowered == L"conout$") {
    return true;
  }
  if (lowered.size() == 4 &&
      (lowered.compare(0, 3, L"com") == 0 ||
       lowered.compare(0, 3, L"lpt") == 0)) {
    const wchar_t digit = lowered[3];
    if ((digit >= L'1' && digit <= L'9') || digit == 0x00b9 ||
        digit == 0x00b2 || digit == 0x00b3) {
      return true;
    }
  }
  return false;
}

bool valid_leaf_name(std::string_view utf8, std::wstring& wide) {
  if (!utf8_to_utf16(utf8, wide) || wide == L"." || wide == L".." ||
      wide.back() == L' ' || wide.back() == L'.') {
    return false;
  }
  for (const wchar_t ch : wide) {
    if (ch < 0x20 || ch == 0x7f || ch == L'<' || ch == L'>' || ch == L':' ||
        ch == L'"' || ch == L'/' || ch == L'\\' || ch == L'|' ||
        ch == L'?' || ch == L'*') {
      return false;
    }
  }

  const auto dot = wide.find(L'.');
  const auto stem = std::wstring_view(wide).substr(0, dot);
  return !reserved_device_stem(stem);
}

bool is_no_space_error(DWORD error) noexcept {
  return error == ERROR_DISK_FULL || error == ERROR_HANDLE_DISK_FULL ||
         error == ERROR_NOT_ENOUGH_QUOTA;
}

std::wstring join_leaf(std::wstring_view directory,
                       std::wstring_view leaf) {
  std::wstring path(directory);
  if (!path.empty() && path.back() != L'\\' && path.back() != L'/') {
    path.push_back(L'\\');
  }
  path.append(leaf);
  return path;
}

bool absolute_directory(std::wstring_view configured,
                        std::wstring& absolute) {
  if (configured.empty() || configured.find(L'\0') != std::wstring_view::npos ||
      configured.size() > static_cast<std::size_t>(std::numeric_limits<DWORD>::max())) {
    return false;
  }
  const std::wstring configured_path(configured);
  constexpr std::wstring_view kExtendedPrefix = L"\\\\?\\";
  constexpr std::wstring_view kExtendedUncPrefix = L"\\\\?\\UNC\\";
  constexpr std::wstring_view kDevicePrefix = L"\\\\.\\";

  if (configured.starts_with(kDevicePrefix)) return false;
  if (configured.starts_with(kExtendedPrefix)) {
    const bool extended_unc = configured.starts_with(kExtendedUncPrefix);
    const bool extended_drive = configured.size() >= 7 &&
                                ((configured[4] >= L'A' && configured[4] <= L'Z') ||
                                 (configured[4] >= L'a' && configured[4] <= L'z')) &&
                                configured[5] == L':' &&
                                configured[6] == L'\\';
    if (!extended_unc && !extended_drive) return false;
    // Extended paths bypass Win32 normalization: reject alternate separators
    // and navigation components rather than resolving a different directory.
    if (configured.find(L'/') != std::wstring_view::npos) return false;
    std::size_t component_start = extended_drive ? 7 : 8;
    while (component_start < configured.size()) {
      const auto end = configured.find(L'\\', component_start);
      const auto component = configured.substr(component_start, end - component_start);
      if (component == L"." || component == L"..") return false;
      if (end == std::wstring_view::npos) break;
      component_start = end + 1;
    }
    absolute = configured_path;
  } else {
    const DWORD required =
        GetFullPathNameW(configured_path.c_str(), 0, nullptr, nullptr);
    if (required == 0) return false;
    std::vector<wchar_t> buffer(required);
    const DWORD written = GetFullPathNameW(configured_path.c_str(), required,
                                           buffer.data(), nullptr);
    if (written == 0 || written >= required) return false;
    absolute.assign(buffer.data(), written);
  }

  if (!absolute.starts_with(kExtendedPrefix)) {
    if (absolute.starts_with(L"\\\\")) {
      absolute = L"\\\\?\\UNC\\" + absolute.substr(2);
    } else if (absolute.size() >= 3 && absolute[1] == L':' &&
               (absolute[2] == L'\\' || absolute[2] == L'/')) {
      absolute.insert(0, kExtendedPrefix);
    } else {
      return false;
    }
  }

  // A trailing separator can cause directory opening to traverse a reparse
  // point rather than opening the point itself. Keep only a drive-root slash.
  while (absolute.size() > 7 && absolute.back() == L'\\') absolute.pop_back();

  // Extended paths support the protocol's full 255-code-unit basename without
  // depending on the process-wide long-path policy. Keep room for the NUL.
  constexpr std::size_t kExtendedPathLimit = 32'767;
  return absolute.size() + 1 + kMaxProtocolNameUnits < kExtendedPathLimit;
}

bool validate_directory_path(std::wstring_view directory) noexcept {
  if (directory.empty()) return false;
  const std::wstring path(directory);
  HANDLE handle = CreateFileW(path.c_str(), FILE_READ_ATTRIBUTES,
                              FILE_SHARE_READ | FILE_SHARE_WRITE |
                                  FILE_SHARE_DELETE,
                              nullptr, OPEN_EXISTING,
                              FILE_FLAG_BACKUP_SEMANTICS |
                                  FILE_FLAG_OPEN_REPARSE_POINT,
                              nullptr);
  if (handle == INVALID_HANDLE_VALUE) return false;

  FILE_ATTRIBUTE_TAG_INFO info{};
  const bool queried = GetFileInformationByHandleEx(
      handle, FileAttributeTagInfo, &info, sizeof(info)) != FALSE;
  const DWORD close_error = CloseHandle(handle) ? ERROR_SUCCESS : GetLastError();
  return queried && close_error == ERROR_SUCCESS &&
         (info.FileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0 &&
         (info.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) == 0;
}

}  // namespace

Win32FileSink::Win32FileSink(std::wstring inbox_directory) {
  if (absolute_directory(inbox_directory, inbox_directory_)) {
    inbox_valid_ = validate_directory_path(inbox_directory_);
  }
}

Win32FileSink::~Win32FileSink() { remove(active_key_); }

bool Win32FileSink::validate_inbox() const noexcept {
  return inbox_valid_ && validate_directory_path(inbox_directory_);
}

bool Win32FileSink::key_matches(std::string_view temporary_key) const noexcept {
  return file_handle_ != nullptr && temporary_key == active_key_;
}

bool Win32FileSink::exists(std::string_view final_name) {
  std::wstring leaf;
  if (!validate_inbox() || !valid_leaf_name(final_name, leaf)) return true;
  const auto path = join_leaf(inbox_directory_, leaf);
  const DWORD attributes = GetFileAttributesW(path.c_str());
  if (attributes != INVALID_FILE_ATTRIBUTES) return true;
  const DWORD error = GetLastError();
  return error != ERROR_FILE_NOT_FOUND && error != ERROR_PATH_NOT_FOUND;
}

FileSink::BeginResult Win32FileSink::begin(std::string_view temporary_key) {
  if (temporary_key.empty() ||
      temporary_key.find('\0') != std::string_view::npos || !validate_inbox()) {
    return BeginResult::error;
  }
  if (cleanup_pending_ && !active_key_.empty()) remove(active_key_);
  if (file_handle_ != nullptr || !active_key_.empty() ||
      !temporary_path_.empty()) {
    return BeginResult::error;
  }
  std::string key_copy(temporary_key);

  for (unsigned attempt = 0; attempt < kTempNameAttempts; ++attempt) {
    const auto counter = g_temp_counter.fetch_add(1, std::memory_order_relaxed) + 1;
    const std::wstring leaf = L".odagent-" +
                              std::to_wstring(GetCurrentProcessId()) + L"-" +
                              std::to_wstring(GetTickCount64()) + L"-" +
                              std::to_wstring(counter) + L".tmp";
    auto path = join_leaf(inbox_directory_, leaf);
    HANDLE handle = CreateFileW(path.c_str(), GENERIC_READ | GENERIC_WRITE, 0,
                                nullptr, CREATE_NEW, FILE_ATTRIBUTE_NORMAL,
                                nullptr);
    if (handle == INVALID_HANDLE_VALUE) {
      const DWORD error = GetLastError();
      if (error == ERROR_FILE_EXISTS || error == ERROR_ALREADY_EXISTS) continue;
      return is_no_space_error(error) ? BeginResult::no_space
                                      : BeginResult::error;
    }

    active_key_ = std::move(key_copy);
    temporary_path_ = std::move(path);
    file_handle_ = handle;
    cleanup_pending_ = false;
    return BeginResult::ok;
  }
  return BeginResult::error;
}

bool Win32FileSink::append(std::string_view temporary_key,
                           std::span<const std::uint8_t> bytes) {
  if (!key_matches(temporary_key) || !validate_inbox()) return false;
  HANDLE handle = static_cast<HANDLE>(file_handle_);
  std::size_t offset = 0;
  while (offset < bytes.size()) {
    const auto remaining = bytes.size() - offset;
    const DWORD requested = static_cast<DWORD>(std::min<std::size_t>(
        remaining, std::numeric_limits<DWORD>::max()));
    DWORD written = 0;
    if (!WriteFile(handle, bytes.data() + offset, requested, &written, nullptr) ||
        written == 0 || written > requested) {
      return false;
    }
    offset += written;
  }
  return true;
}

bool Win32FileSink::truncate(std::string_view temporary_key,
                             std::uint64_t size) {
  if (!key_matches(temporary_key) || !validate_inbox() ||
      size > static_cast<std::uint64_t>(std::numeric_limits<LONGLONG>::max())) {
    return false;
  }
  LARGE_INTEGER position{};
  position.QuadPart = static_cast<LONGLONG>(size);
  HANDLE handle = static_cast<HANDLE>(file_handle_);
  return SetFilePointerEx(handle, position, nullptr, FILE_BEGIN) != FALSE &&
         SetEndOfFile(handle) != FALSE;
}

bool Win32FileSink::commit(std::string_view temporary_key,
                           std::string_view final_name) {
  std::wstring leaf;
  if (!key_matches(temporary_key) || !validate_inbox() ||
      !valid_leaf_name(final_name, leaf)) {
    return false;
  }

  HANDLE handle = static_cast<HANDLE>(file_handle_);
  if (!FlushFileBuffers(handle)) return false;
  if (!CloseHandle(handle)) return false;
  file_handle_ = nullptr;

  const auto final_path = join_leaf(inbox_directory_, leaf);
  // Omitting MOVEFILE_REPLACE_EXISTING makes publication fail on a name race
  // instead of overwriting another file. Both paths share the inbox volume.
  if (!MoveFileExW(temporary_path_.c_str(), final_path.c_str(),
                   MOVEFILE_WRITE_THROUGH)) {
    return false;
  }
  active_key_.clear();
  temporary_path_.clear();
  cleanup_pending_ = false;
  return true;
}

void Win32FileSink::close_active() noexcept {
  if (file_handle_ != nullptr && CloseHandle(static_cast<HANDLE>(file_handle_))) {
    file_handle_ = nullptr;
  }
}

void Win32FileSink::remove(std::string_view temporary_key) noexcept {
  if (active_key_.empty() || temporary_key != active_key_) return;
  cleanup_pending_ = true;
  close_active();
  if (file_handle_ != nullptr) return;
  if (!temporary_path_.empty() && !DeleteFileW(temporary_path_.c_str())) {
    const DWORD error = GetLastError();
    if (error != ERROR_FILE_NOT_FOUND && error != ERROR_PATH_NOT_FOUND) return;
  }
  active_key_.clear();
  temporary_path_.clear();
  cleanup_pending_ = false;
}

}  // namespace od::agent
