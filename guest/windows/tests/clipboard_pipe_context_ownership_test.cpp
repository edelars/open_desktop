// Native fault injection for the actual private context and read-ahead owners.
#include "../agent/src/win32_clipboard_pipe_contexts.h"
#include "../agent/src/clipboard_quarantine_slot.hpp"
#include <cassert>
#include <cstdint>

namespace {
HANDLE const pipe_handle = reinterpret_cast<HANDLE>(1);
HANDLE const write_event = reinterpret_cast<HANDLE>(2);
HANDLE const read_event = reinterpret_cast<HANDLE>(3);
DWORD error_code;
OVERLAPPED* read_op;
OVERLAPPED* write_op;
std::uint8_t* read_buffer;
DWORD read_capacity;
bool read_complete, write_complete, cancel_not_found;
int read_closes, write_closes, pipe_closes, disconnects, blocking_waits, cancellations;
}
HANDLE CreateEventW(void*, BOOL, BOOL, const wchar_t*) { return read_event; }
BOOL ResetEvent(HANDLE event) { assert(event == read_event); return TRUE; }
BOOL ReadFile(HANDLE pipe, void* buffer, DWORD size, DWORD*, OVERLAPPED* op) {
    assert(pipe == pipe_handle && !read_op);
    read_op = op; read_buffer = static_cast<std::uint8_t*>(buffer); read_capacity = size;
    error_code = ERROR_IO_PENDING; return FALSE;
}
BOOL CancelIoEx(HANDLE pipe, OVERLAPPED* op) {
    assert(pipe == pipe_handle && (op == read_op || op == write_op));
    ++cancellations;
    if (cancel_not_found) { error_code = ERROR_NOT_FOUND; return FALSE; }
    return TRUE;
}
BOOL GetOverlappedResult(HANDLE pipe, OVERLAPPED* op, DWORD* transferred, BOOL wait) {
    assert(pipe == pipe_handle && (op == read_op || op == write_op));
    if (wait) ++blocking_waits;
    if ((op == read_op && read_complete) || (op == write_op && write_complete)) {
        *transferred = op == read_op ? 1 : 0;
        return TRUE;
    }
    error_code = ERROR_IO_INCOMPLETE; return FALSE;
}
DWORD GetLastError() { return error_code; }
BOOL CloseHandle(HANDLE handle) {
    if (handle == pipe_handle) ++pipe_closes;
    else if (handle == write_event) ++write_closes;
    else if (handle == read_event) ++read_closes;
    else assert(false);
    return TRUE;
}
BOOL DisconnectNamedPipe(HANDLE pipe) { assert(pipe == pipe_handle); ++disconnects; return TRUE; }

template<class Context> void exercise(bool not_found, bool read_first, bool server) {
    read_op = write_op = nullptr; read_buffer = nullptr; read_capacity = 0;
    read_complete = write_complete = false; cancel_not_found = not_found;
    read_closes = write_closes = pipe_closes = disconnects = blocking_waits = cancellations = 0;
    ClipboardQuarantineSlot<Context> slot;
    Context* context = slot.reserve(); assert(context);
    context->pipe = pipe_handle; context->event = write_event;
    context->pending = true; write_op = &context->operation;
    std::uint8_t* write_buffer = context->buffer.data();
    bool available = true;
    assert(context->read_ahead.poll(pipe_handle, available) == ERROR_SUCCESS && !available);
    assert(read_op && read_buffer && read_capacity);
    // Retiring while both I/O requests are incomplete must retain all storage.
    slot.retire(context);
    assert(cancellations == 2 && !read_closes && !write_closes && !pipe_closes && !disconnects);
    assert(!slot.reserve());
    assert(!read_closes && !write_closes && !pipe_closes && !disconnects);
    // The kernel may still write to the original read buffer after cancellation.
    read_buffer[0] = 0x5a;
    write_buffer[0] = 0xa5;
    assert(write_op == &context->operation && read_op->hEvent == read_event);
    if (read_first) read_complete = true; else write_complete = true;
    assert(!slot.reserve());
    assert(!read_closes && !write_closes && !pipe_closes && !disconnects);
    if (read_first) write_complete = true; else read_complete = true;
    Context* next = slot.reserve(); assert(next);
    assert(read_closes == 1 && write_closes == 1 && pipe_closes == 1);
    assert(disconnects == (server ? 1 : 0) && blocking_waits == 0);
    // The late successful read was discarded with the old context, not delivered.
    assert(!next->pending && next->pipe == INVALID_HANDLE_VALUE);
    slot.retire(next);
    assert(read_closes == 1 && write_closes == 1 && pipe_closes == 1);
}
int main() {
    for (bool not_found : {false, true}) for (bool read_first : {false, true}) {
        exercise<ClipboardServerContext>(not_found, read_first, true);
        exercise<ClipboardClientContext>(not_found, read_first, false);
    }
}
