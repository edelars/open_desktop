#pragma once

#include <windows.h>

#include <string>
#include <string_view>

namespace open_desktop {

// All methods, destruction, and the message loop must run on the creating
// thread. The callback must not destroy this object. No clipboard text is logged.
class Win32Clipboard {
public:
    enum class Result { ok, too_large, invalid_text, clipboard_error };
    using ChangeCallback = void (*)(void* context);
    static constexpr std::size_t max_utf8_bytes = 60000;

    Win32Clipboard() = default;
    ~Win32Clipboard();
    Win32Clipboard(const Win32Clipboard&) = delete;
    Win32Clipboard& operator=(const Win32Clipboard&) = delete;

    // Creates an invisible window in the caller's interactive desktop. The
    // caller must pump its thread's Windows message queue and run unelevated.
    bool start(ChangeCallback callback, void* context);
    Result read(std::string& text);
    Result write(std::string_view text);

private:
    static LRESULT CALLBACK window_proc(HWND window, UINT message, WPARAM wparam, LPARAM lparam);
    HWND window_ = nullptr;
    HINSTANCE instance_ = nullptr;
    std::wstring class_name_;
    ChangeCallback callback_ = nullptr;
    void* context_ = nullptr;
};

} // namespace open_desktop
