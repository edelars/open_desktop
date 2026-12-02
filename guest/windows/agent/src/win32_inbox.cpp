#include "win32_inbox.h"

#include <windows.h>
#include <aclapi.h>
#include <shlobj.h>

#include <array>
#include <cstddef>
#include <cwctype>
#include <utility>
#include <vector>

namespace od::agent {
namespace {

struct LocalDescriptor {
  PSECURITY_DESCRIPTOR value{};
  ~LocalDescriptor() { LocalFree(value); }
};

struct Trustees {
  std::array<BYTE, SECURITY_MAX_SID_SIZE> system{};
  std::array<BYTE, SECURITY_MAX_SID_SIZE> admins{};
  std::array<BYTE, SECURITY_MAX_SID_SIZE> users{};
  std::vector<BYTE> service;

  bool init() {
    DWORD size = static_cast<DWORD>(system.size());
    if (!CreateWellKnownSid(WinLocalSystemSid, nullptr, system.data(), &size)) return false;
    size = static_cast<DWORD>(admins.size());
    if (!CreateWellKnownSid(WinBuiltinAdministratorsSid, nullptr, admins.data(), &size)) return false;
    size = static_cast<DWORD>(users.size());
    if (!CreateWellKnownSid(WinBuiltinUsersSid, nullptr, users.data(), &size)) return false;
    DWORD sid_size = 0, domain_size = 0;
    SID_NAME_USE use{};
    LookupAccountNameW(nullptr, L"NT SERVICE\\OpenDesktopGuestAgent", nullptr,
                       &sid_size, nullptr, &domain_size, &use);
    if (GetLastError() != ERROR_INSUFFICIENT_BUFFER || sid_size == 0) return false;
    service.resize(sid_size);
    std::vector<wchar_t> domain(domain_size ? domain_size : 1);
    return LookupAccountNameW(nullptr, L"NT SERVICE\\OpenDesktopGuestAgent",
                              service.data(), &sid_size, domain.data(),
                              &domain_size, &use) != FALSE &&
           IsValidSid(service.data());
  }
  bool privileged(PSID sid) const {
    return EqualSid(sid, const_cast<BYTE*>(system.data())) ||
           EqualSid(sid, const_cast<BYTE*>(admins.data())) ||
           EqualSid(sid, const_cast<BYTE*>(service.data()));
  }
};

bool safe_security(HANDLE handle, const Trustees& trustees, bool managed,
                   bool inbox) {
  PSID owner = nullptr;
  PACL dacl = nullptr;
  LocalDescriptor sd;
  if (GetSecurityInfo(handle, SE_FILE_OBJECT,
                      OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                      &owner, nullptr, &dacl, nullptr, &sd.value) != ERROR_SUCCESS ||
      !owner || !IsValidSid(owner) || !dacl || !IsValidAcl(dacl) ||
      !(EqualSid(owner, const_cast<BYTE*>(trustees.system.data())) ||
        EqualSid(owner, const_cast<BYTE*>(trustees.admins.data())))) return false;
  SECURITY_DESCRIPTOR_CONTROL control{};
  DWORD revision = 0;
  if (!GetSecurityDescriptorControl(sd.value, &control, &revision) ||
      !(control & SE_DACL_PRESENT) ||
      (managed && !(control & SE_DACL_PROTECTED))) return false;

  // Generic rights are expanded before inspection; unknown bits are rejected.
  GENERIC_MAPPING mapping{FILE_GENERIC_READ, FILE_GENERIC_WRITE,
                          FILE_GENERIC_EXECUTE, FILE_ALL_ACCESS};
  constexpr DWORD read_rights = FILE_GENERIC_READ | FILE_GENERIC_EXECUTE;
  constexpr DWORD ancestor_safe = read_rights | FILE_ADD_FILE | FILE_ADD_SUBDIRECTORY;
  bool users_directory_read = false;
  bool users_file_read = false;
  for (DWORD i = 0; i < dacl->AceCount; ++i) {
    void* raw = nullptr;
    if (!GetAce(dacl, i, &raw) || !raw) return false;
    const auto* header = static_cast<ACE_HEADER*>(raw);
    if (header->AceType != ACCESS_ALLOWED_ACE_TYPE ||
        header->AceSize < offsetof(ACCESS_ALLOWED_ACE, SidStart) + 8) return false;
    const auto* ace = static_cast<ACCESS_ALLOWED_ACE*>(raw);
    auto* sid = const_cast<DWORD*>(&ace->SidStart);
    const DWORD sid_bytes = header->AceSize - static_cast<DWORD>(offsetof(ACCESS_ALLOWED_ACE, SidStart));
    const auto* sid_header = reinterpret_cast<const SID*>(sid);
    if (sid_bytes < 8 || sid_header->SubAuthorityCount > SID_MAX_SUB_AUTHORITIES ||
        8u + 4u * sid_header->SubAuthorityCount > sid_bytes ||
        !IsValidSid(sid) || GetLengthSid(sid) > sid_bytes) return false;
    if (!managed && (header->AceFlags & INHERIT_ONLY_ACE)) continue;
    DWORD mask = ace->Mask;
    MapGenericMask(&mask, &mapping);
    if (trustees.privileged(sid)) continue;
    const bool is_users = EqualSid(sid, const_cast<BYTE*>(trustees.users.data())) != FALSE;
    if (managed && !is_users) return false;
    if (mask & ~(managed ? read_rights : ancestor_safe)) return false;
    if (managed && is_users && (mask & read_rights) == read_rights) {
      if (!(header->AceFlags & INHERIT_ONLY_ACE)) users_directory_read = true;
      if (header->AceFlags & OBJECT_INHERIT_ACE) users_file_read = true;
    }
  }
  return !managed || (users_directory_read && (!inbox || users_file_read));
}

bool safe_directory(HANDLE handle) {
  BY_HANDLE_FILE_INFORMATION info{};
  return GetFileInformationByHandle(handle, &info) &&
         (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) &&
         !(info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT);
}

}  // namespace

Win32Inbox::~Win32Inbox() { clear(); }
Win32Inbox::Win32Inbox(Win32Inbox&& other) noexcept
    : path_(std::move(other.path_)), handles_(std::move(other.handles_)) {
  other.path_.clear();
  other.handles_.clear();
}
Win32Inbox& Win32Inbox::operator=(Win32Inbox&& other) noexcept {
  if (this != &other) {
    clear();
    path_ = std::move(other.path_);
    handles_ = std::move(other.handles_);
    other.path_.clear();
    other.handles_.clear();
  }
  return *this;
}
void Win32Inbox::clear() noexcept {
  for (void* handle : handles_) CloseHandle(handle);
  handles_.clear();
  path_.clear();
}

Win32Inbox Win32Inbox::discover() {
  Win32Inbox result;
  Trustees trustees;
  if (!trustees.init()) return result;
  PWSTR raw_path = nullptr;
  const HRESULT status = SHGetKnownFolderPath(FOLDERID_ProgramData, 0, nullptr, &raw_path);
  std::wstring path = raw_path ? raw_path : L"";
  CoTaskMemFree(raw_path);
  if (FAILED(status) || path.size() < 4 || !std::iswalpha(path[0]) ||
      path[1] != L':' || path[2] != L'\\' || path.back() == L'\\' ||
      path.find(L'/') != std::wstring::npos) return result;
  path += L"\\OpenDesktop\\AgentInbox";
  const std::size_t inbox_start = path.rfind(L'\\');
  const std::size_t managed_start = path.rfind(L'\\', inbox_start - 1);

  // Open each prefix while retaining all preceding handles. Do not share
  // deletion: otherwise a checked directory can be renamed after validation.
  for (std::size_t end = 3;;) {
    if (end != 3) {
      const auto start = path.rfind(L'\\', end - 1) + 1;
      const auto component = path.substr(start, end - start);
      if (component.empty() || component == L"." || component == L".." ||
          component.find(L':') != std::wstring::npos) return Win32Inbox{};
    }
    const std::wstring prefix = path.substr(0, end);
    HANDLE h = CreateFileW(prefix.c_str(), READ_CONTROL | FILE_READ_ATTRIBUTES,
                           FILE_SHARE_READ | FILE_SHARE_WRITE, nullptr,
                           OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS |
                           FILE_FLAG_OPEN_REPARSE_POINT, nullptr);
    if (h == INVALID_HANDLE_VALUE) return Win32Inbox{};
    result.handles_.push_back(h);
    if (!safe_directory(h) ||
        !safe_security(h, trustees, end > managed_start, end == path.size()))
      return Win32Inbox{};
    if (end == path.size()) break;
    const auto next = path.find(L'\\', end == 3 ? end : end + 1);
    end = next == std::wstring::npos ? path.size() : next;
  }
  result.path_ = std::move(path);
  return result;
}

}  // namespace od::agent
