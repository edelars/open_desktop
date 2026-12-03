#pragma once
#include <windows.h>
constexpr DWORD SDDL_REVISION_1 = 1;
BOOL ConvertStringSecurityDescriptorToSecurityDescriptorW(const wchar_t*, DWORD, PSECURITY_DESCRIPTOR*, DWORD*);
