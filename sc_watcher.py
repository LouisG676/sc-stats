"""
Tiny background watcher for SC Stats, with an icon in the taskbar's hidden icons.

Standard library + Windows API only, so it stays as light as possible:
  * runs at idle priority
  * a 15-second timer checks whether StarCitizen.exe is running (no extra programs started)
  * when the game closes it launches `sc_stats.py --update` (a separate, low-priority
    process) to rebuild the spreadsheet

Tray icon: double-click opens SC Stats; right-click for Open / Update now /
Auto-update on-off (the icon keeps running either way) / Exit (closes it until Windows next starts).
"""

import ctypes
import json
import os
import struct
import subprocess
import sys
from ctypes import wintypes

GAME_EXE = "starcitizen.exe"
POLL_MS = 15000
FLUSH_DELAY_MS = 15000  # give the game time to finish writing Game.log
VERSION = "1.0.7"  # shown in the window's bottom-right corner and the tray menu
FROZEN = getattr(sys, "frozen", False)  # running as SCStats.exe
WEB_VIEW = True  # web view feature available (each user still switches it on; config "web_enabled" defaults to off)
# settings live next to the program (next to the .exe when built), never inside it
APP_DIR = os.path.dirname(sys.executable) if FROZEN else os.path.dirname(os.path.abspath(__file__))
RES_DIR = getattr(sys, "_MEIPASS", APP_DIR)  # files bundled inside the .exe
ICON_PATH = os.path.join(APP_DIR, "sc_stats.ico")
CONFIG_PATH = os.path.join(APP_DIR, "sc_stats_config.json")
STARTUP_FILE = os.path.join(os.environ.get("APPDATA", ""),
                            r"Microsoft\Windows\Start Menu\Programs\Startup\SC Stats Watcher.vbs")


# --------------------------------------------------------------- settings --

def _load_config():
    try:
        with open(CONFIG_PATH, "r", encoding="utf-8") as f:
            return json.load(f)
    except (OSError, ValueError):
        return {}


def auto_update_on():
    return bool(_load_config().get("auto_update", True))


def set_auto_update(on):
    cfg = _load_config()
    cfg["auto_update"] = bool(on)
    with open(CONFIG_PATH, "w", encoding="utf-8") as f:
        json.dump(cfg, f, indent=2)


# ------------------------------------------------------------------- icon --

def ensure_icon(path=ICON_PATH):
    """The app icon (a blue diamond): the one built into the .exe, else create it. Returns its path or None."""
    bundled = os.path.join(RES_DIR, "sc_stats.ico")
    if os.path.isfile(bundled):
        return bundled
    if os.path.isfile(path):
        return path
    accent, dark = (63, 169, 245), (14, 19, 27)
    images = []
    for s in (16, 20, 24, 32, 40, 48, 64, 256):
        c, R = (s - 1) / 2, s * 0.49
        pixels = bytearray()
        for row in range(s):
            for col in range(s):
                d = abs(col - c) + abs(row - c)
                r = g = b = a = 0.0
                for color, radius in ((accent, R), (dark, R * 0.66), (accent, R * 0.36)):
                    k = max(0.0, min(1.0, radius - d + 0.5))  # anti-aliased coverage
                    r, g, b = (color[0] * k + r * (1 - k), color[1] * k + g * (1 - k), color[2] * k + b * (1 - k))
                    a = k + a * (1 - k)
                if a:
                    r, g, b = r / a, g / a, b / a
                pixels += bytes((int(b), int(g), int(r), int(a * 255)))
        mask = bytes(((s + 31) // 32) * 4 * s)
        header = struct.pack("<IiiHHIIiiII", 40, s, s * 2, 1, 32, 0, len(pixels) + len(mask), 0, 0, 0, 0)
        images.append((s, header + bytes(pixels) + mask))
    out = struct.pack("<HHH", 0, 1, len(images))
    offset = 6 + 16 * len(images)
    for s, data in images:
        out += struct.pack("<BBBBHHII", s % 256, s % 256, 0, 0, 1, 32, len(data), offset)
        offset += len(data)
    try:
        with open(path, "wb") as f:
            f.write(out + b"".join(d for _, d in images))
        return path
    except OSError:
        return None


# ---------------------------------------------------------------- Windows --

k32 = ctypes.WinDLL("kernel32", use_last_error=True)
u32 = ctypes.WinDLL("user32", use_last_error=True)
shell32 = ctypes.WinDLL("shell32", use_last_error=True)

LRESULT = ctypes.c_ssize_t
WNDPROC = ctypes.WINFUNCTYPE(LRESULT, wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM)

TH32CS_SNAPPROCESS = 0x2
SYNCHRONIZE = 0x00100000
INVALID_HANDLE = ctypes.c_void_p(-1).value
IDLE_PRIORITY_CLASS = 0x40
BELOW_NORMAL_PRIORITY_CLASS = 0x4000
DETACHED_PROCESS = 0x8
ERROR_ALREADY_EXISTS = 183
WM_DESTROY, WM_COMMAND, WM_TIMER, WM_NULL = 0x0002, 0x0111, 0x0113, 0x0000
WM_LBUTTONDBLCLK, WM_RBUTTONUP, WM_CONTEXTMENU = 0x0203, 0x0205, 0x007B
WM_TRAY = 0x8000 + 1  # WM_APP + 1
WM_SETTINGS = 0x8000 + 2  # the window changed a setting the watcher uses (web view)
NIM_ADD, NIM_MODIFY, NIM_DELETE, NIM_SETVERSION = 0, 1, 2, 4
NIF_MESSAGE, NIF_ICON, NIF_TIP, NIF_SHOWTIP = 0x1, 0x2, 0x4, 0x80
MF_STRING, MF_GRAYED, MF_CHECKED, MF_SEPARATOR = 0x0, 0x1, 0x8, 0x800
TPM_RIGHTBUTTON, TPM_RETURNCMD, TPM_NONOTIFY = 0x2, 0x100, 0x80
TIMER_POLL, TIMER_FLUSH = 1, 2
CMD_OPEN, CMD_UPDATE, CMD_TOGGLE, CMD_EXIT, CMD_WEB = 101, 102, 103, 104, 105


class PROCESSENTRY32W(ctypes.Structure):
    _fields_ = [("dwSize", wintypes.DWORD), ("cntUsage", wintypes.DWORD),
                ("th32ProcessID", wintypes.DWORD), ("th32DefaultHeapID", ctypes.c_size_t),
                ("th32ModuleID", wintypes.DWORD), ("cntThreads", wintypes.DWORD),
                ("th32ParentProcessID", wintypes.DWORD), ("pcPriClassBase", ctypes.c_long),
                ("dwFlags", wintypes.DWORD), ("szExeFile", ctypes.c_wchar * 260)]


class NOTIFYICONDATAW(ctypes.Structure):
    _fields_ = [("cbSize", wintypes.DWORD), ("hWnd", wintypes.HWND), ("uID", wintypes.UINT),
                ("uFlags", wintypes.UINT), ("uCallbackMessage", wintypes.UINT), ("hIcon", wintypes.HICON),
                ("szTip", ctypes.c_wchar * 128), ("dwState", wintypes.DWORD), ("dwStateMask", wintypes.DWORD),
                ("szInfo", ctypes.c_wchar * 256), ("uVersion", wintypes.UINT),
                ("szInfoTitle", ctypes.c_wchar * 64), ("dwInfoFlags", wintypes.DWORD),
                ("guidItem", ctypes.c_byte * 16), ("hBalloonIcon", wintypes.HICON)]


class WNDCLASSW(ctypes.Structure):
    _fields_ = [("style", wintypes.UINT), ("lpfnWndProc", WNDPROC), ("cbClsExtra", ctypes.c_int),
                ("cbWndExtra", ctypes.c_int), ("hInstance", wintypes.HINSTANCE), ("hIcon", wintypes.HICON),
                ("hCursor", wintypes.HANDLE), ("hbrBackground", wintypes.HANDLE),
                ("lpszMenuName", wintypes.LPCWSTR), ("lpszClassName", wintypes.LPCWSTR)]


def _sig(fn, args, res=wintypes.BOOL):
    fn.argtypes, fn.restype = args, res


H, UINT, INT = wintypes.HANDLE, wintypes.UINT, ctypes.c_int
_sig(k32.CreateToolhelp32Snapshot, [wintypes.DWORD, wintypes.DWORD], H)
_sig(k32.Process32FirstW, [H, ctypes.POINTER(PROCESSENTRY32W)])
_sig(k32.Process32NextW, [H, ctypes.POINTER(PROCESSENTRY32W)])
_sig(k32.OpenProcess, [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD], H)
_sig(k32.WaitForSingleObject, [H, wintypes.DWORD], wintypes.DWORD)
_sig(k32.CloseHandle, [H])
_sig(k32.CreateMutexW, [ctypes.c_void_p, wintypes.BOOL, wintypes.LPCWSTR], H)
_sig(k32.SetPriorityClass, [H, wintypes.DWORD])
_sig(k32.GetCurrentProcess, [], H)
_sig(k32.GetModuleHandleW, [wintypes.LPCWSTR], wintypes.HMODULE)
_sig(k32.OpenEventW, [wintypes.DWORD, wintypes.BOOL, wintypes.LPCWSTR], H)
_sig(k32.SetEvent, [H])
_sig(u32.AllowSetForegroundWindow, [wintypes.DWORD])
_sig(u32.RegisterClassW, [ctypes.POINTER(WNDCLASSW)], wintypes.ATOM)
_sig(u32.CreateWindowExW, [wintypes.DWORD, wintypes.LPCWSTR, wintypes.LPCWSTR, wintypes.DWORD, INT, INT, INT, INT,
                           wintypes.HWND, wintypes.HMENU, wintypes.HINSTANCE, ctypes.c_void_p], wintypes.HWND)
_sig(u32.DefWindowProcW, [wintypes.HWND, UINT, wintypes.WPARAM, wintypes.LPARAM], LRESULT)
_sig(u32.DestroyWindow, [wintypes.HWND])
_sig(u32.PostQuitMessage, [INT], None)
_sig(u32.GetMessageW, [ctypes.POINTER(wintypes.MSG), wintypes.HWND, UINT, UINT])
_sig(u32.TranslateMessage, [ctypes.POINTER(wintypes.MSG)])
_sig(u32.DispatchMessageW, [ctypes.POINTER(wintypes.MSG)], LRESULT)
_sig(u32.SetTimer, [wintypes.HWND, ctypes.c_size_t, UINT, ctypes.c_void_p], ctypes.c_size_t)
_sig(u32.KillTimer, [wintypes.HWND, ctypes.c_size_t])
_sig(u32.RegisterWindowMessageW, [wintypes.LPCWSTR], UINT)
_sig(u32.LoadImageW, [wintypes.HINSTANCE, wintypes.LPCWSTR, UINT, INT, INT, UINT], H)
_sig(u32.LoadIconW, [wintypes.HINSTANCE, ctypes.c_void_p], wintypes.HICON)
_sig(u32.GetSystemMetrics, [INT], INT)
_sig(u32.CreatePopupMenu, [], wintypes.HMENU)
_sig(u32.AppendMenuW, [wintypes.HMENU, UINT, ctypes.c_size_t, wintypes.LPCWSTR])
_sig(u32.SetMenuDefaultItem, [wintypes.HMENU, UINT, UINT])
_sig(u32.TrackPopupMenu, [wintypes.HMENU, UINT, INT, INT, INT, wintypes.HWND, ctypes.c_void_p], INT)
_sig(u32.DestroyMenu, [wintypes.HMENU])
_sig(u32.GetCursorPos, [ctypes.POINTER(wintypes.POINT)])
_sig(u32.SetForegroundWindow, [wintypes.HWND])
_sig(u32.PostMessageW, [wintypes.HWND, UINT, wintypes.WPARAM, wintypes.LPARAM])
_sig(shell32.Shell_NotifyIconW, [wintypes.DWORD, ctypes.POINTER(NOTIFYICONDATAW)])
_sig(k32.SetProcessWorkingSetSize, [H, ctypes.c_size_t, ctypes.c_size_t])
_sig(u32.DestroyIcon, [wintypes.HICON])


# ------------------------------------------------------- staying light --

class _POWER_THROTTLING(ctypes.Structure):
    _fields_ = [("Version", wintypes.ULONG), ("ControlMask", wintypes.ULONG), ("StateMask", wintypes.ULONG)]


def run_light():
    """Ask Windows to treat this process as background work: idle CPU priority, efficiency mode (EcoQoS, runs
    slowly on power-saving cores) and very low memory priority (its pages are the first to be trimmed)."""
    me = k32.GetCurrentProcess()
    k32.SetPriorityClass(me, IDLE_PRIORITY_CLASS)
    try:
        spi = k32.SetProcessInformation
        spi.argtypes, spi.restype = [H, ctypes.c_int, ctypes.c_void_p, wintypes.DWORD], wintypes.BOOL
        eco = _POWER_THROTTLING(1, 0x1, 0x1)  # PROCESS_POWER_THROTTLING_EXECUTION_SPEED on
        spi(me, 4, ctypes.byref(eco), ctypes.sizeof(eco))  # ProcessPowerThrottling (Windows 10 1709+)
        prio = wintypes.ULONG(1)  # MEMORY_PRIORITY_VERY_LOW
        spi(me, 0, ctypes.byref(prio), ctypes.sizeof(prio))  # ProcessMemoryPriority (Windows 8+)
    except (AttributeError, OSError):
        pass  # older Windows: idle priority alone


def _launcher_handle():
    """SCStats.exe runs as two processes: a small launcher that unpacks the program and then only waits, and this
    one. Returns a handle to that launcher (our parent, same exe) so its idle memory can be handed back too."""
    if not FROZEN:
        return None
    me = os.getpid()
    snap = k32.CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)
    if not snap or snap == INVALID_HANDLE:
        return None
    parent = None
    try:
        entry = PROCESSENTRY32W()
        entry.dwSize = ctypes.sizeof(PROCESSENTRY32W)
        ok = k32.Process32FirstW(snap, ctypes.byref(entry))
        while ok:
            if entry.th32ProcessID == me:
                parent = entry.th32ParentProcessID
                break
            ok = k32.Process32NextW(snap, ctypes.byref(entry))
    finally:
        k32.CloseHandle(snap)
    if not parent:
        return None
    h = k32.OpenProcess(0x0100 | 0x1000, False, parent)  # PROCESS_SET_QUOTA | PROCESS_QUERY_LIMITED_INFORMATION
    if not h:
        return None
    buf, n = ctypes.create_unicode_buffer(1024), wintypes.DWORD(1024)
    f = k32.QueryFullProcessImageNameW
    f.argtypes, f.restype = [H, wintypes.DWORD, wintypes.LPWSTR, ctypes.POINTER(wintypes.DWORD)], wintypes.BOOL
    if f(h, 0, buf, ctypes.byref(n)) and os.path.normcase(buf.value) == os.path.normcase(sys.executable):
        return h
    k32.CloseHandle(h)  # not our launcher (e.g. started from Python): leave it alone
    return None


_launcher = []  # [handle] once looked up


def release_memory():
    """Free what Python no longer uses and hand the rest of the working set back to Windows (also the waiting
    launcher's). Pages come back from RAM only if they're touched again; between game sessions they aren't."""
    import gc
    gc.collect()
    trim = ctypes.c_size_t(-1).value
    k32.SetProcessWorkingSetSize(k32.GetCurrentProcess(), trim, trim)
    if not _launcher:
        _launcher.append(_launcher_handle())
    if _launcher[0]:
        k32.SetProcessWorkingSetSize(_launcher[0], trim, trim)


def set_poll_timer(hwnd, timer_id, ms, tolerance_ms):
    """A timer Windows may delay by up to `tolerance_ms` so it wakes the CPU together with other timers."""
    try:
        f = u32.SetCoalescableTimer
        f.argtypes, f.restype = [wintypes.HWND, ctypes.c_size_t, UINT, ctypes.c_void_p, wintypes.ULONG], ctypes.c_size_t
        if f(hwnd, timer_id, ms, None, tolerance_ms):
            return
    except AttributeError:
        pass
    u32.SetTimer(hwnd, timer_id, ms, None)


def find_game_pid():
    snap = k32.CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)
    if not snap or snap == INVALID_HANDLE:
        return None
    try:
        entry = PROCESSENTRY32W()
        entry.dwSize = ctypes.sizeof(PROCESSENTRY32W)
        ok = k32.Process32FirstW(snap, ctypes.byref(entry))
        while ok:
            if entry.szExeFile.lower() == GAME_EXE:
                return entry.th32ProcessID
            ok = k32.Process32NextW(snap, ctypes.byref(entry))
    finally:
        k32.CloseHandle(snap)
    return None


def _pythonw():
    exe = os.path.join(os.path.dirname(sys.executable), "pythonw.exe")
    return exe if os.path.isfile(exe) else sys.executable


def app_cmd(*args):
    """Command line that runs SC Stats with these arguments (the .exe, or Python + the script)."""
    if FROZEN:
        return [sys.executable, *args]
    return [_pythonw(), os.path.join(APP_DIR, "sc_stats.py"), *args]


def watcher_cmd():
    """Command line that starts this tray watcher."""
    if FROZEN:
        return [sys.executable, "--watch"]
    return [_pythonw(), os.path.join(APP_DIR, "sc_watcher.py")]


def run_update():
    subprocess.Popen(app_cmd("--update"), cwd=APP_DIR,
                     close_fds=True, creationflags=DETACHED_PROCESS | BELOW_NORMAL_PRIORITY_CLASS)


SHOW_EVENT = "Local\\SCStatsShow"  # exists only while an SC Stats window is open


def show_existing_window():
    """If an SC Stats window is open, tell it to come to the front (refreshing if needed) and return True."""
    h = k32.OpenEventW(0x0002, False, SHOW_EVENT)  # EVENT_MODIFY_STATE
    if not h:
        return False
    u32.AllowSetForegroundWindow(0xFFFFFFFF)  # ASFW_ANY: let the window take focus from this click
    k32.SetEvent(h)
    k32.CloseHandle(h)
    return True


def open_app():
    if not show_existing_window():
        subprocess.Popen(app_cmd(), cwd=APP_DIR, close_fds=True, creationflags=DETACHED_PROCESS)


# -------------------------------------------------------------- tray app --

class TrayWatcher:
    def __init__(self):
        self.game = None        # (pid, process handle or None)
        self.updating = False
        self.auto = auto_update_on()
        self.last_tip = ""
        self.web = None         # the web view server while it's switched on
        self.web_key = None     # (port, link key) it serves
        self.outside_port = None  # port the router forwards to this PC ("Allow outside home network")
        self.outside_ok = False
        self.outside_busy = False
        self.outside_at = 0.0
        self.trim_due = True    # hand memory back to Windows at the next check (after start-up and after any work)
        self._proc = WNDPROC(self.wndproc)  # keep a reference so it isn't garbage-collected
        hinst = k32.GetModuleHandleW(None)
        wc = WNDCLASSW(lpfnWndProc=self._proc, hInstance=hinst, lpszClassName="SCStatsWatcherWindow")
        u32.RegisterClassW(ctypes.byref(wc))
        # a hidden (never shown) normal window, so it also hears "taskbar restarted"
        self.hwnd = u32.CreateWindowExW(0, "SCStatsWatcherWindow", "SC Stats Watcher", 0, 0, 0, 0, 0,
                                        None, None, hinst, None)
        self.taskbar_created = u32.RegisterWindowMessageW("TaskbarCreated")
        icon_file = ensure_icon()
        size = u32.GetSystemMetrics(49)  # SM_CXSMICON
        self.hicon = (u32.LoadImageW(None, icon_file, 1, size, size, 0x10) if icon_file else None) \
            or u32.LoadIconW(None, ctypes.c_void_p(32512))  # IDI_APPLICATION
        self.add_icon()
        set_poll_timer(self.hwnd, TIMER_POLL, POLL_MS, 5000)  # every 15-20 s, batched with other wake-ups
        self.check()

    # ---- web view (off unless ticked in the window; the server code is only loaded when it's on)
    def sync_web(self, cfg=None):
        cfg = _load_config() if cfg is None else cfg
        want = None
        if WEB_VIEW and cfg.get("web_enabled") and cfg.get("web_token"):
            try:
                want = (int(cfg.get("web_port") or 8765), str(cfg["web_token"]))
            except (TypeError, ValueError):
                want = (8765, str(cfg["web_token"]))
        if want != self.web_key:
            if self.web:
                self.web.stop()
                self.web = None
            self.web_key = None
            if want:
                try:
                    import sc_web
                    self.web = sc_web.WebServer(*want)
                    self.web_key = want
                except Exception:
                    self.web = None  # port in use etc.; tried again on the next check
            self.trim_due = True
        self.sync_outside(want[0] if want and self.web and cfg.get("web_outside") else None)

    def sync_outside(self, port):
        """Keep the router forwarding `port` to this PC (None = stop). Router calls run in a thread."""
        if port is None:
            if self.outside_port:
                import threading
                import sc_web
                old, self.outside_port, self.outside_ok = self.outside_port, None, False
                threading.Thread(target=lambda: (sc_web.close_router_port(old), sc_web.write_status()),
                                 daemon=True).start()
            return
        import time
        if self.outside_busy:
            return
        renew = 3600 if self.outside_ok else 600  # renew hourly; retry a failure every 10 minutes
        if self.outside_port == port and time.monotonic() - self.outside_at < renew:
            return
        import threading
        import sc_web
        old = self.outside_port if self.outside_port not in (None, port) else None
        first = self.outside_port != port
        self.outside_busy, self.outside_port, self.outside_at = True, port, time.monotonic()

        def work():
            try:
                if old:
                    sc_web.close_router_port(old)
                if first:
                    sc_web.write_status(port=port, state="trying")
                ip = sc_web.open_router_port(port)
                self.outside_ok = True
                sc_web.write_status(port=port, public_ip=ip)
            except Exception as e:
                self.outside_ok = False
                sc_web.write_status(port=port, error=str(e))
            finally:
                self.outside_busy = False
                self.trim_due = True
        threading.Thread(target=work, daemon=True).start()

    def open_web(self):
        cfg = _load_config()
        if self.web and cfg.get("web_token"):
            import sc_web
            os.startfile(sc_web.links(cfg)[0])

    # ---- tray icon
    def _nid(self, flags):
        nid = NOTIFYICONDATAW()
        nid.cbSize = ctypes.sizeof(NOTIFYICONDATAW)
        nid.hWnd, nid.uID, nid.uFlags = self.hwnd, 1, flags
        nid.uCallbackMessage, nid.hIcon = WM_TRAY, self.hicon
        nid.szTip = self.tip_text()
        return nid

    def add_icon(self):
        shell32.Shell_NotifyIconW(NIM_ADD, ctypes.byref(self._nid(NIF_MESSAGE | NIF_ICON | NIF_TIP)))
        nid = self._nid(0)
        nid.uVersion = 4  # NOTIFYICON_VERSION_4
        shell32.Shell_NotifyIconW(NIM_SETVERSION, ctypes.byref(nid))

    def set_tip(self):
        tip = self.tip_text()
        if tip != self.last_tip:
            self.last_tip = tip
            shell32.Shell_NotifyIconW(NIM_MODIFY, ctypes.byref(self._nid(NIF_TIP | NIF_SHOWTIP)))

    def tip_text(self):
        if not self.auto:
            return "SC Stats - auto-update is off"
        if self.updating:
            return "SC Stats - Star Citizen closed, updating spreadsheet…"
        if self.game:
            return "SC Stats - Star Citizen running, will update when it closes"
        return "SC Stats - auto-update on, waiting for Star Citizen"

    # ---- game tracking
    def check(self):
        cfg = _load_config()
        self.auto = bool(cfg.get("auto_update", True))  # may have been changed in the SC Stats window
        self.sync_web(cfg)
        if self.game:
            pid, handle = self.game
            exited = (k32.WaitForSingleObject(handle, 0) == 0) if handle else (find_game_pid() != pid)
            if exited:
                if handle:
                    k32.CloseHandle(handle)
                self.game, self.updating = None, True
                u32.SetTimer(self.hwnd, TIMER_FLUSH, FLUSH_DELAY_MS, None)
                self.set_tip()
        elif not self.updating:
            pid = find_game_pid()
            if pid:
                self.game = (pid, k32.OpenProcess(SYNCHRONIZE, False, pid))
        self.set_tip()
        if self.trim_due:  # something used memory since the last check: give it back
            self.trim_due = False
            release_memory()

    def after_flush(self):
        u32.KillTimer(self.hwnd, TIMER_FLUSH)
        self.updating = False
        self.auto = auto_update_on()
        if find_game_pid() is None:  # the game wasn't restarted straight away
            run_update()  # always records the session in the data file; auto-update adds spreadsheet + popup
        self.trim_due = True
        self.check()
        self.set_tip()

    # ---- menu
    def show_menu(self):
        menu = u32.CreatePopupMenu()
        self.auto = auto_update_on()
        status = "Star Citizen is running" if self.game else "Waiting for Star Citizen"
        u32.AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, f"SC Stats {VERSION}: {status}")
        u32.AppendMenuW(menu, MF_SEPARATOR, 0, None)
        u32.AppendMenuW(menu, MF_STRING, CMD_OPEN, "Open SC Stats")
        u32.AppendMenuW(menu, MF_STRING, CMD_UPDATE, "Update spreadsheet now")
        u32.AppendMenuW(menu, MF_STRING | (MF_CHECKED if self.auto else 0), CMD_TOGGLE,
                        "Auto-update when Star Citizen closes")
        if self.web:
            u32.AppendMenuW(menu, MF_STRING, CMD_WEB, "Open web view")
        u32.AppendMenuW(menu, MF_SEPARATOR, 0, None)
        u32.AppendMenuW(menu, MF_STRING, CMD_EXIT, "Exit")
        u32.SetMenuDefaultItem(menu, CMD_OPEN, 0)
        pt = wintypes.POINT()
        u32.GetCursorPos(ctypes.byref(pt))
        u32.SetForegroundWindow(self.hwnd)
        cmd = u32.TrackPopupMenu(menu, TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY, pt.x, pt.y, 0, self.hwnd, None)
        u32.PostMessageW(self.hwnd, WM_NULL, 0, 0)
        u32.DestroyMenu(menu)
        self.command(cmd)
        self.trim_due = True

    def command(self, cmd):
        if cmd == CMD_OPEN:
            open_app()
        elif cmd == CMD_UPDATE:
            run_update()
        elif cmd == CMD_TOGGLE:  # switch updates on/off; the tray icon keeps running
            self.auto = not auto_update_on()
            set_auto_update(self.auto)
            self.set_tip()
        elif cmd == CMD_WEB:
            self.open_web()
        elif cmd == CMD_EXIT:
            self.quit()

    def quit(self):
        if self.web:
            self.web.stop()
            self.web = None
        if self.outside_port:  # take the router forward away too
            import sc_web
            sc_web.close_router_port(self.outside_port)
            sc_web.write_status()
            self.outside_port = None
        if self.game and self.game[1]:  # stop watching the game
            k32.CloseHandle(self.game[1])
            self.game = None
        u32.KillTimer(self.hwnd, TIMER_POLL)
        u32.KillTimer(self.hwnd, TIMER_FLUSH)
        shell32.Shell_NotifyIconW(NIM_DELETE, ctypes.byref(self._nid(0)))
        if self.hicon:
            u32.DestroyIcon(self.hicon)
        u32.DestroyWindow(self.hwnd)

    # ---- messages
    def wndproc(self, hwnd, msg, wparam, lparam):
        try:
            if msg == WM_TIMER:
                if wparam == TIMER_POLL:
                    self.check()
                elif wparam == TIMER_FLUSH:
                    self.after_flush()
                return 0
            if msg == WM_TRAY:
                event = lparam & 0xFFFF
                if event == WM_LBUTTONDBLCLK:
                    open_app()
                elif event in (WM_RBUTTONUP, WM_CONTEXTMENU):
                    self.show_menu()
                return 0
            if msg == WM_SETTINGS:
                self.sync_web()
                return 0
            if msg == self.taskbar_created:  # Explorer restarted: put the icon back
                self.add_icon()
                return 0
            if msg == 0x0010:  # WM_CLOSE (e.g. asked to close from outside): remove the icon too
                self.quit()
                return 0
            if msg == WM_DESTROY:
                u32.PostQuitMessage(0)
                return 0
        except Exception:
            pass
        return u32.DefWindowProcW(hwnd, msg, wparam, lparam)

    def run(self):
        msg = wintypes.MSG()
        while u32.GetMessageW(ctypes.byref(msg), None, 0, 0) > 0:
            u32.TranslateMessage(ctypes.byref(msg))
            u32.DispatchMessageW(ctypes.byref(msg))


def main():
    mutex = k32.CreateMutexW(None, False, "Local\\SCStatsWatcher")
    if not mutex or ctypes.get_last_error() == ERROR_ALREADY_EXISTS:
        return  # another watcher is already running
    run_light()
    try:  # crisp tray icon on high-DPI screens
        ctypes.windll.shcore.SetProcessDpiAwareness(1)
    except Exception:
        pass
    TrayWatcher().run()


if __name__ == "__main__":
    main()
