#include "../agent/src/win32_clipboard_pipe_read_ahead.h"

#include <cassert>
#include <string>
#include <vector>

int main() {
    const std::wstring name = L"\\\\.\\pipe\\od-read-ahead-test-" + std::to_wstring(GetCurrentProcessId());
    HANDLE server = CreateNamedPipeW(name.c_str(), PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED,
        PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT, 1, 131072, 131072, 0, nullptr);
    assert(server != INVALID_HANDLE_VALUE);
    HANDLE client = CreateFileW(name.c_str(), GENERIC_READ | GENERIC_WRITE, 0, nullptr,
                                OPEN_EXISTING, 0, nullptr);
    assert(client != INVALID_HANDLE_VALUE);
    Win32ClipboardPipeReadAhead ahead;
    bool available = true;
    assert(ahead.poll(server, available) == ERROR_SUCCESS && !available);
    const char byte = 'x';
    DWORD written = 0;
    assert(WriteFile(client, &byte, 0, &written, nullptr) && written == 0);
    assert(WaitForSingleObject(ahead.event(), 5000) == WAIT_OBJECT_0);
    assert(ahead.poll(server, available) == ERROR_SUCCESS && available);
    std::vector<std::uint8_t> record;
    ahead.take(record);
    assert(record.empty());
    assert(clipboard_pipe_v1::decode(record, clipboard_pipe_v1::Side::bridge).outcome ==
           clipboard_pipe_v1::Outcome::disconnect);
    assert(clipboard_pipe_v1::decode(record, clipboard_pipe_v1::Side::service).outcome ==
           clipboard_pipe_v1::Outcome::disconnect);
    assert(ahead.poll(server, available) == ERROR_SUCCESS && !available);
    assert(WriteFile(client, &byte, 1, &written, nullptr) && written == 1);
    assert(WaitForSingleObject(ahead.event(), 5000) == WAIT_OBJECT_0);
    assert(ahead.poll(server, available) == ERROR_SUCCESS && available);
    ahead.take(record);
    assert(record.size() == 1 && record[0] == 'x');
    assert(ahead.poll(server, available) == ERROR_SUCCESS && !available);
    ahead.close(server); // Drain a pending read before releasing its storage.
    assert(ahead.poll(server, available) == ERROR_SUCCESS && !available);
    std::vector<std::uint8_t> oversized(clipboard_pipe_v1::max_record + 1, 0);
    assert(WriteFile(client, oversized.data(), static_cast<DWORD>(oversized.size()), &written, nullptr));
    assert(WaitForSingleObject(ahead.event(), 5000) == WAIT_OBJECT_0);
    assert(ahead.poll(server, available) == ERROR_MORE_DATA);
    ahead.close(server);
    CloseHandle(client);
    DisconnectNamedPipe(server);
    CloseHandle(server);
}
