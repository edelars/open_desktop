#include "win32_clipboard.h"

#include <algorithm>
#include <cstdint>
#include <cwchar>
#include <utility>

namespace open_desktop {
namespace {

class ClipboardGuard {
public:
    explicit ClipboardGuard(HWND window) : open_(OpenClipboard(window) != FALSE) {}
    ~ClipboardGuard() { if (open_) CloseClipboard(); }
    bool open() const { return open_; }
private:
    bool open_;
};

class GlobalGuard {
public:
    explicit GlobalGuard(HGLOBAL handle) : handle_(handle), data_(GlobalLock(handle)) {}
    ~GlobalGuard() { if (data_) GlobalUnlock(handle_); }
    void* data() const { return data_; }
private:
    HGLOBAL handle_;
    void* data_;
};

} // namespace

Win32Clipboard::~Win32Clipboard() {
    if (window_) {
        RemoveClipboardFormatListener(window_);
        DestroyWindow(window_);
    }
    if (!class_name_.empty()) UnregisterClassW(class_name_.c_str(), instance_);
}

bool Win32Clipboard::start(ChangeCallback callback, void* context) {
    if (window_ || !class_name_.empty() || !callback) return false;
    instance_ = GetModuleHandleW(nullptr);
    if (!instance_) return false;
    wchar_t name[80];
    if (std::swprintf(name, std::size(name), L"OpenDesktopClipboard_%p", static_cast<void*>(this)) < 0) return false;
    class_name_ = name;
    WNDCLASSW wc{};
    wc.lpfnWndProc = &Win32Clipboard::window_proc;
    wc.hInstance = instance_;
    wc.lpszClassName = class_name_.c_str();
    if (!RegisterClassW(&wc)) { class_name_.clear(); return false; }
    callback_ = callback;
    context_ = context;
    window_ = CreateWindowExW(0, class_name_.c_str(), L"", 0, 0, 0, 0, 0,
                              nullptr, nullptr, instance_, this);
    if (!window_ || !AddClipboardFormatListener(window_)) {
        if (window_) DestroyWindow(window_);
        window_ = nullptr;
        UnregisterClassW(class_name_.c_str(), instance_);
        class_name_.clear();
        callback_ = nullptr;
        context_ = nullptr;
        return false;
    }
    return true;
}

LRESULT CALLBACK Win32Clipboard::window_proc(HWND window, UINT message, WPARAM wparam, LPARAM lparam) {
    auto* self = reinterpret_cast<Win32Clipboard*>(GetWindowLongPtrW(window, GWLP_USERDATA));
    if (message == WM_NCCREATE) {
        auto* create = reinterpret_cast<CREATESTRUCTW*>(lparam);
        self = static_cast<Win32Clipboard*>(create->lpCreateParams);
        SetWindowLongPtrW(window, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(self));
    } else if (message == WM_CLIPBOARDUPDATE && self && self->callback_) {
        self->callback_(self->context_);
        return 0;
    } else if (message == WM_CLOSE || (message == WM_ENDSESSION && wparam)) {
        PostQuitMessage(0);
        return 0;
    } else if (message == WM_DESTROY) {
        PostQuitMessage(0);
    } else if (message == WM_NCDESTROY) {
        if (self && self->window_ == window) self->window_ = nullptr;
        SetWindowLongPtrW(window, GWLP_USERDATA, 0);
    }
    return DefWindowProcW(window, message, wparam, lparam);
}

Win32Clipboard::Result Win32Clipboard::read(std::string& text) {
    if (!window_) return Result::clipboard_error;
    ClipboardGuard clipboard(window_);
    if (!clipboard.open()) return Result::clipboard_error;
    HGLOBAL handle = static_cast<HGLOBAL>(GetClipboardData(CF_UNICODETEXT));
    if (!handle) return Result::clipboard_error;
    const SIZE_T bytes = GlobalSize(handle);
    if (bytes < sizeof(wchar_t)) return Result::invalid_text;
    GlobalGuard lock(handle);
    if (!lock.data()) return Result::clipboard_error;
    const auto* data = static_cast<const wchar_t*>(lock.data());
    const std::size_t available = bytes / sizeof(wchar_t);
    // Every UTF-8 byte can expand to at most a CRLF pair in UTF-16.
    const std::size_t bound = std::min(available, max_utf8_bytes * 2 + 1);
    std::size_t length = 0;
    while (length < bound && data[length] != L'\0') ++length;
    if (length == bound) return available > max_utf8_bytes * 2 ? Result::too_large : Result::invalid_text;
    std::wstring normalized;
    normalized.reserve(length);
    for (std::size_t i = 0; i < length; ++i) {
        if (data[i] == L'\r') {
            normalized.push_back(L'\n');
            if (i + 1 < length && data[i + 1] == L'\n') ++i;
        } else {
            normalized.push_back(data[i]);
        }
    }
    if (normalized.empty()) { text.clear(); return Result::ok; }
    const int count = WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, normalized.data(),
                                          static_cast<int>(normalized.size()), nullptr, 0, nullptr, nullptr);
    if (!count) return Result::invalid_text;
    if (static_cast<std::size_t>(count) > max_utf8_bytes) return Result::too_large;
    std::string result(static_cast<std::size_t>(count), '\0');
    if (!WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, normalized.data(),
                             static_cast<int>(normalized.size()), result.data(), count, nullptr, nullptr)) return Result::invalid_text;
    text = std::move(result);
    return Result::ok;
}

Win32Clipboard::Result Win32Clipboard::write(std::string_view text) {
    if (!window_) return Result::clipboard_error;
    if (text.size() > max_utf8_bytes) return Result::too_large;
    if (text.find('\0') != std::string_view::npos || text.find('\r') != std::string_view::npos)
        return Result::invalid_text;
    std::wstring wide;
    if (!text.empty()) {
        const int count = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, text.data(),
                                              static_cast<int>(text.size()), nullptr, 0);
        if (!count) return Result::invalid_text;
        wide.resize(static_cast<std::size_t>(count));
        if (!MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, text.data(),
                                 static_cast<int>(text.size()), wide.data(), count)) return Result::invalid_text;
    }
    std::wstring windows_text;
    windows_text.reserve(wide.size() * 2 + 1);
    for (wchar_t ch : wide) {
        if (ch == L'\n') windows_text.push_back(L'\r');
        windows_text.push_back(ch);
    }
    const SIZE_T bytes = (windows_text.size() + 1) * sizeof(wchar_t);
    HGLOBAL handle = GlobalAlloc(GMEM_MOVEABLE, bytes);
    if (!handle) return Result::clipboard_error;
    {
        GlobalGuard lock(handle);
        if (!lock.data()) { GlobalFree(handle); return Result::clipboard_error; }
        std::copy(windows_text.c_str(), windows_text.c_str() + windows_text.size() + 1,
                  static_cast<wchar_t*>(lock.data()));
    }
    ClipboardGuard clipboard(window_);
    if (!clipboard.open() || !EmptyClipboard() || !SetClipboardData(CF_UNICODETEXT, handle)) {
        GlobalFree(handle);
        return Result::clipboard_error;
    }
    return Result::ok;
}

} // namespace open_desktop
