#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#include <winternl.h>
#include <d3dkmthk.h>

#include "../../drivers/display/src/resize.h"
#include "display_resize.hpp"

namespace {

struct DisplayContext {
    D3DKMT_HANDLE adapter;
    wchar_t device_name[32];
    uint32_t luid_low;
    uint32_t luid_high;
    uint16_t device_name_identity[32];
};

template <size_t Capacity>
void copy_name(wchar_t (&destination)[Capacity], const wchar_t* source) {
    size_t i = 0;
    while (i + 1 < Capacity && source[i] != L'\0') {
        destination[i] = source[i];
        ++i;
    }
    destination[i] = L'\0';
}

bool escape(DisplayContext* context, OD_RESIZE_ESCAPE* message) {
    D3DKMT_ESCAPE request{};
    request.hAdapter = context->adapter;
    request.hDevice = 0;
    request.Type = D3DKMT_ESCAPE_DRIVERPRIVATE;
    request.Flags.Value = 0;
    request.pPrivateDriverData = message;
    request.PrivateDriverDataSize = sizeof(*message);
    request.hContext = 0;
    return D3DKMTEscape(&request) >= 0;
}

bool query(void* context, OD_RESIZE_ESCAPE* message) {
    return escape(static_cast<DisplayContext*>(context), message);
}

LONG change_mode(DisplayContext* context, uint32_t width, uint32_t height, DWORD flags) {
    DEVMODEW mode{};
    mode.dmSize = sizeof(mode);
    mode.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT;
    mode.dmPelsWidth = width;
    mode.dmPelsHeight = height;
    return ChangeDisplaySettingsExW(context->device_name, &mode, nullptr, flags, nullptr);
}

display_resize::TestModeResult test_mode(void* opaque, uint32_t width, uint32_t height) {
    const LONG result = change_mode(static_cast<DisplayContext*>(opaque), width, height, CDS_TEST);
    if (result == DISP_CHANGE_SUCCESSFUL) return display_resize::TestModeResult::supported;
    if (result == DISP_CHANGE_BADMODE) return display_resize::TestModeResult::unsupported;
    return display_resize::TestModeResult::error;
}

bool apply_mode(void* context, uint32_t width, uint32_t height) {
    return change_mode(static_cast<DisplayContext*>(context), width, height, 0) ==
        DISP_CHANGE_SUCCESSFUL;
}

bool reply(void* context, uint32_t operation, uint64_t sequence,
           OD_RESIZE_ESCAPE* message) {
    message->operation = operation;
    message->sequence = sequence;
    return escape(static_cast<DisplayContext*>(context), message);
}

bool target_pci_device(const wchar_t* device_id) {
    wchar_t normalized[128]{};
    constexpr wchar_t prefix[] = L"pci\\ven_4f44&dev_0001";
    constexpr size_t prefix_length = (sizeof(prefix) / sizeof(prefix[0])) - 1;
    if (device_id == nullptr) return false;
    size_t length = 0;
    while (length < sizeof(normalized) / sizeof(normalized[0]) && device_id[length] != L'\0') {
        wchar_t value = device_id[length];
        normalized[length] = value >= L'A' && value <= L'Z' ? value + (L'a' - L'A') : value;
        ++length;
    }
    if (length == sizeof(normalized) / sizeof(normalized[0]) || length < prefix_length) return false;
    for (size_t i = 0; i < prefix_length; ++i) {
        if (normalized[i] != prefix[i]) return false;
    }
    const wchar_t boundary = normalized[prefix_length];
    return boundary == L'\0' || boundary == L'&' || boundary == L'\\' || boundary == L'#';
}

bool find_adapter(DisplayContext* context) {
    for (DWORD index = 0;; ++index) {
        DISPLAY_DEVICEW display{};
        display.cb = sizeof(display);
        if (!EnumDisplayDevicesW(nullptr, index, &display, 0)) return false;
        if ((display.StateFlags & DISPLAY_DEVICE_ACTIVE) == 0 ||
            !target_pci_device(display.DeviceID)) continue;

        D3DKMT_OPENADAPTERFROMGDIDISPLAYNAME open{};
        copy_name(open.DeviceName, display.DeviceName);
        if (D3DKMTOpenAdapterFromGdiDisplayName(&open) < 0) continue;
        if (open.VidPnSourceId == 0) {
            context->adapter = open.hAdapter;
            context->luid_low = open.AdapterLuid.LowPart;
            context->luid_high = static_cast<uint32_t>(open.AdapterLuid.HighPart);
            copy_name(context->device_name, display.DeviceName);
            for (size_t i = 0; i < 32; ++i) {
                context->device_name_identity[i] =
                    static_cast<uint16_t>(context->device_name[i]);
                if (context->device_name[i] == L'\0') break;
            }
            return true;
        }
        D3DKMT_CLOSEADAPTER close{};
        close.hAdapter = open.hAdapter;
        D3DKMTCloseAdapter(&close);
    }
}

void close_adapter(DisplayContext* context) {
    D3DKMT_CLOSEADAPTER close{};
    close.hAdapter = context->adapter;
    D3DKMTCloseAdapter(&close);
    context->adapter = 0;
}

}

int main() {
    display_resize::State state{};
    for (;;) {
        DisplayContext context{};
        if (find_adapter(&context)) {
            display_resize::Backend backend{
                &context, query, test_mode, apply_mode, reply
            };
            display_resize::poll(&state, &backend, true, context.luid_low,
                                 context.luid_high, context.device_name_identity);
            close_adapter(&context);
        } else {
            state.reset();
        }
        Sleep(100);
    }
}
