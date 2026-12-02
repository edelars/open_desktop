#pragma once

#include "file_receiver.hpp"

#include <string>
#include <string_view>

namespace od::agent {

// Win32-backed storage for one in-flight FILE_* transfer. The inbox path is
// supplied by guest configuration and must be protected by its ACL from
// untrusted writers. The directory is checked without following a reparse
// point at construction and before each path operation; protection against a
// post-validation swap of the inbox or an ancestor relies on trusted ACLs for
// the inbox and its ancestor namespace.
class Win32FileSink final : public FileSink {
 public:
  explicit Win32FileSink(std::wstring inbox_directory);
  ~Win32FileSink() override;

  Win32FileSink(const Win32FileSink&) = delete;
  Win32FileSink& operator=(const Win32FileSink&) = delete;
  Win32FileSink(Win32FileSink&&) = delete;
  Win32FileSink& operator=(Win32FileSink&&) = delete;

  bool ready() const noexcept { return validate_inbox(); }

  bool exists(std::string_view final_name) override;
  BeginResult begin(std::string_view temporary_key) override;
  bool append(std::string_view temporary_key,
              std::span<const std::uint8_t> bytes) override;
  bool truncate(std::string_view temporary_key, std::uint64_t size) override;
  bool commit(std::string_view temporary_key,
              std::string_view final_name) override;
  void remove(std::string_view temporary_key) noexcept override;

 private:
  bool validate_inbox() const noexcept;
  bool key_matches(std::string_view temporary_key) const noexcept;
  void close_active() noexcept;

  std::wstring inbox_directory_;
  std::string active_key_;
  std::wstring temporary_path_;
  void* file_handle_{};
  bool inbox_valid_{};
  bool cleanup_pending_{};
};

}  // namespace od::agent
