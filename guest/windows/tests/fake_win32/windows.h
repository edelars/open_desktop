#pragma once
#include <cstdint>
using DWORD = std::uint32_t;
using BOOL = int;
using HANDLE = void*;
struct OVERLAPPED { HANDLE hEvent{}; };
#define INVALID_HANDLE_VALUE reinterpret_cast<HANDLE>(static_cast<std::intptr_t>(-1))
constexpr BOOL TRUE = 1, FALSE = 0;
constexpr DWORD ERROR_SUCCESS = 0, ERROR_IO_PENDING = 997, ERROR_IO_INCOMPLETE = 996;
constexpr DWORD ERROR_NOT_FOUND = 1168, ERROR_OPERATION_ABORTED = 995;
HANDLE CreateEventW(void*, BOOL, BOOL, const wchar_t*);
BOOL ResetEvent(HANDLE);
BOOL ReadFile(HANDLE, void*, DWORD, DWORD*, OVERLAPPED*);
BOOL CancelIoEx(HANDLE, OVERLAPPED*);
BOOL GetOverlappedResult(HANDLE, OVERLAPPED*, DWORD*, BOOL);
DWORD GetLastError();
BOOL CloseHandle(HANDLE);
BOOL DisconnectNamedPipe(HANDLE);
