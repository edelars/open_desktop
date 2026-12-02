#pragma once

#include <string>
#include <vector>

namespace od::agent {

// Owns the validated namespace handles. Keep this object alive as long as a
// Win32FileSink uses path(); its handles do not share deletion. A failed
// discovery has an empty path. No directories or ACLs are created here.
//
// Installer contract for OpenDesktop and AgentInbox: owner SYSTEM or BUILTIN
// Administrators; protected, non-null DACL containing only ordinary allow ACEs
// for SYSTEM, BUILTIN Administrators, NT SERVICE\OpenDesktopGuestAgent, and
// BUILTIN Users. Only the first three may receive write/delete/ACL rights.
// Each directory must grant Users directory read/traverse. AgentInbox must
// also grant Users file read via an OBJECT_INHERIT_ACE. No deny or other ACE
// types are accepted. The installer must
// preserve these ACLs during the service lifetime. The service SID identifies
// an ACL trustee; it does not confine LocalSystem.
//
// Earlier ProgramData path components must have trusted owners and no ACE
// granting untrusted identities the right to change the directory itself or
// its security. All components must be ordinary directories, not reparse
// points. Only local drive-absolute ProgramData paths are accepted.
class Win32Inbox final {
 public:
  Win32Inbox() = default;
  ~Win32Inbox();
  Win32Inbox(const Win32Inbox&) = delete;
  Win32Inbox& operator=(const Win32Inbox&) = delete;
  Win32Inbox(Win32Inbox&& other) noexcept;
  Win32Inbox& operator=(Win32Inbox&& other) noexcept;

  static Win32Inbox discover();
  bool ready() const noexcept { return !path_.empty(); }
  const std::wstring& path() const noexcept { return path_; }

 private:
  void clear() noexcept;
  std::wstring path_;
  std::vector<void*> handles_;
};

}  // namespace od::agent
