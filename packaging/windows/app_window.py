"""CI 시험이 함께 쓰는 것: 어떤 앱이 지금 띄운 창의 제목을 읽는다."""
import ctypes
from ctypes import wintypes

user32 = ctypes.WinDLL("user32")


def windows_of(pid):
    found = []

    @ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    def each(hwnd, _):
        owner = wintypes.DWORD()
        user32.GetWindowThreadProcessId(hwnd, ctypes.byref(owner))
        if owner.value == pid and user32.IsWindowVisible(hwnd):
            text = ctypes.create_unicode_buffer(256)
            user32.GetWindowTextW(hwnd, text, 256)
            # 제목 없는 창은 winit이 이벤트를 받으려고 만드는, 화면에 안 보이는 창이다.
            found.extend([text.value] if text.value else [])
        return True

    user32.EnumWindows(each, 0)
    return found
