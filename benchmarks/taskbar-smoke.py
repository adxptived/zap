"""Check the real GPUI taskbar strip on an interactive Windows desktop.

Run python benchmarks/taskbar-smoke.py path/to/zapg.exe. Sends a synthetic
finished preview over stdin. No worker, selected files or settings changes.
"""
import argparse
import ctypes as ct
from ctypes import wintypes as win
from pathlib import Path
import struct
import subprocess
import time


user = ct.WinDLL("user32", use_last_error=True)
user.SetProcessDpiAwarenessContext(ct.c_void_p(-4))
user.WindowFromPoint.argtypes = [win.POINT]
user.WindowFromPoint.restype = win.HWND
user.GetWindowThreadProcessId.argtypes = [win.HWND, ct.POINTER(win.DWORD)]
user.GetWindowRect.argtypes = [win.HWND, ct.POINTER(win.RECT)]
user.IsWindowVisible.argtypes = [win.HWND]
callback = ct.WINFUNCTYPE(win.BOOL, win.HWND, win.LPARAM)


def visible_strip(pid):
    visible = []

    @callback
    def visit(hwnd, _):
        owner = win.DWORD()
        user.GetWindowThreadProcessId(hwnd, ct.byref(owner))
        if owner.value == pid and user.IsWindowVisible(hwnd):
            rect = win.RECT()
            if user.GetWindowRect(hwnd, ct.byref(rect)):
                width = rect.right - rect.left
                height = rect.bottom - rect.top
                center = win.POINT(rect.left + width // 2, rect.top + height // 2)
                # Exclude the expanded card and the normal popup fallback.
                if height > 0 and width >= 4 * height and user.WindowFromPoint(center) == hwnd:
                    visible.append(hwnd)
        return True

    if not user.EnumWindows(visit, 0):
        raise ct.WinError(ct.get_last_error())
    return bool(visible)


def check(exe):
    # ZHD1 preview, finished, English, taskbar, two-second dwell, primary monitor.
    frame = struct.pack("<4s6Bii8QHH", b"ZHD1", 3, 1, 0, 6, 2, 1, 77, 0, *([0] * 10))
    start = time.monotonic()
    with subprocess.Popen([exe, "--status-window"], stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE) as child:
        try:
            child.stdin.write(frame)
            child.stdin.close()
            first = None
            consecutive = 0
            while child.poll() is None and time.monotonic() - start < 10:
                if visible_strip(child.pid):
                    first = first or time.monotonic()
                    consecutive += 1
                    if consecutive >= 10:
                        break
                else:
                    consecutive = 0
                time.sleep(0.05)
            if consecutive < 10:
                raise RuntimeError("No unobscured strip. Check that the primary taskbar is horizontal and visible.")
            if child.wait(timeout=6) or child.stdout.read(1) != b"A":
                raise RuntimeError("HUD did not acknowledge and exit normally")
            print(f"Strip visible after {first - start:.3f} s")
        finally:
            if child.poll() is None:
                child.kill()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("exe", type=Path)
    check(parser.parse_args().exe.resolve(strict=True))
