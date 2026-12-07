"""SC Stats window: settings bar, overview dashboard and a tab for every table."""

import os
import queue
import threading
import time
from datetime import datetime

import tkinter as tk
from tkinter import filedialog, messagebox, ttk

import sc_stats as S
import sc_telemetry as T
import sc_update as U
from sc_watcher import WEB_VIEW, find_game_pid  # web view on hold while False

BG = "#0e131b"
PANEL = "#151c28"
CARD = "#1b2433"
ROW_ALT = "#18202d"
BORDER = "#26324a"
ACCENT = "#3fa9f5"
ACCENT_DARK = "#2b86c9"
TEXT = "#e6edf5"
MUTED = "#8b98ab"
GOOD = "#4cc38a"
BAD = "#ef6b6b"

UI = 1.0  # size multiplier for the monitor the window opens on (1.0 = 100% scaling)


def px(n):
    return int(round(n * UI))


FONT = ("Segoe UI", 10)
MANAGE_WATCHER = True  # tests turn this off
FORMATS = ("Data file + Excel", "Data file only")  # the data file is always kept; Excel is optional
FONT_BOLD = ("Segoe UI Semibold", 10)


def fmt(v):
    if v is None:
        return ""
    if isinstance(v, datetime):
        return v.strftime("%Y-%m-%d %H:%M:%S")
    if isinstance(v, bool):
        return str(v)
    if isinstance(v, int):
        return f"{v:,}"
    if isinstance(v, float):
        return f"{int(v):,}" if v.is_integer() else f"{v:,.2f}"
    return str(v)


def sort_key(v):
    if v is None or v == "":
        return (0, 0)
    if isinstance(v, datetime):
        return (1, v.timestamp())
    if isinstance(v, (int, float)):
        return (1, v)
    return (2, str(v).lower())


# --------------------------------------------------------------- widgets --

class Table(ttk.Frame):
    """Treeview with scrollbars, click-to-sort headings and an optional search filter."""

    def __init__(self, parent, headers, rows, height=None, compact=False):
        super().__init__(parent, style="Panel.TFrame")
        self.headers, self.rows, self.view = headers, list(rows), list(rows)
        self.sort_col, self.sort_rev = None, False

        self.tree = ttk.Treeview(self, columns=list(range(len(headers))), show="headings",
                                 height=height or 10, selectmode="extended")
        ys = ttk.Scrollbar(self, orient="vertical", command=self.tree.yview)
        xs = ttk.Scrollbar(self, orient="horizontal", command=self.tree.xview)
        self.tree.configure(yscrollcommand=ys.set, xscrollcommand=xs.set)
        self.tree.grid(row=0, column=0, sticky="nsew")
        ys.grid(row=0, column=1, sticky="ns")
        xs.grid(row=1, column=0, sticky="ew")
        self.rowconfigure(0, weight=1)
        self.columnconfigure(0, weight=1)
        self.tree.tag_configure("odd", background=ROW_ALT)

        for i, h in enumerate(headers):
            sample = [fmt(r[i]) for r in self.rows[:300] if i < len(r)]
            width = px(min(max([len(h)] + [len(x) for x in sample]) * 8 + 24, 460))
            numeric = sample and all(isinstance(r[i], (int, float)) for r in self.rows[:300] if i < len(r) and r[i] is not None)
            self.tree.heading(i, text=h, command=lambda c=i: self.sort(c))
            if compact:  # small list: name column fills the space, number column stays narrow and visible
                width = px(150) if i == 0 else px(70)
            self.tree.column(i, width=width, minwidth=px(50), anchor="e" if numeric else "w",
                             stretch=compact and i == 0)
        self.tree.bind("<Control-c>", self.copy)
        self.refresh()

    def refresh(self):
        self.tree.delete(*self.tree.get_children())
        for n, r in enumerate(self.view):
            self.tree.insert("", "end", values=[fmt(v) for v in r], tags=("odd",) if n % 2 else ())

    def sort(self, col):
        self.sort_rev = not self.sort_rev if self.sort_col == col else False
        self.sort_col = col
        self.view.sort(key=lambda r: sort_key(r[col] if col < len(r) else None), reverse=self.sort_rev)
        for i, h in enumerate(self.headers):
            arrow = (" ▼" if self.sort_rev else " ▲") if i == col else ""
            self.tree.heading(i, text=h + arrow)
        self.refresh()

    def filter(self, text):
        text = text.strip().lower()
        self.view = [r for r in self.rows if not text or any(text in fmt(v).lower() for v in r)]
        if self.sort_col is not None:
            self.view.sort(key=lambda r: sort_key(r[self.sort_col]), reverse=self.sort_rev)
        self.refresh()
        return len(self.view)

    def copy(self, _=None):
        lines = ["\t".join(self.headers)]
        for item in self.tree.selection():
            lines.append("\t".join(str(v) for v in self.tree.item(item, "values")))
        self.clipboard_clear()
        self.clipboard_append("\n".join(lines))


class TableTab(ttk.Frame):
    def __init__(self, parent, title, headers, rows, extras, scope=""):
        super().__init__(parent, style="Bg.TFrame", padding=px(12))
        top = ttk.Frame(self, style="Bg.TFrame")
        top.pack(fill="x", pady=(px(0), px(8)))
        ttk.Label(top, text=title, style="H2.TLabel").pack(side="left")
        self.count = ttk.Label(top, text="", style="Muted.TLabel")
        self.count.pack(side="left", padx=px(12))
        if scope:  # which time range this tab covers (wipe date or all time)
            ttk.Label(top, text=f"· {scope}", foreground=ACCENT if scope.startswith("since") else MUTED,
                      background=BG).pack(side="left")
        self.search = tk.StringVar()
        entry = ttk.Entry(top, textvariable=self.search, width=32)
        entry.pack(side="right")
        ttk.Label(top, text="🔍 Search", style="Muted.TLabel").pack(side="right", padx=px(6))

        body = ttk.Frame(self, style="Bg.TFrame")
        body.pack(fill="both", expand=True)
        self.table = Table(body, headers, rows)
        if extras:  # side panel is packed first so it always keeps its width
            side = ttk.Frame(body, style="Bg.TFrame", width=px(380))
            side.pack(side="right", fill="y", padx=(px(12), px(0)))
            side.pack_propagate(False)
            for eh, er in extras:
                ttk.Label(side, text=eh[0], style="H3.TLabel").pack(anchor="w", pady=(px(0), px(4)))
                t = Table(side, eh, er, height=8, compact=True)
                t.pack(fill="both", expand=True, pady=(px(0), px(12)))
        self.table.pack(side="left", fill="both", expand=True)
        self.search.trace_add("write", lambda *_: self.update_count(self.table.filter(self.search.get())))
        self.update_count(len(rows))

    def update_count(self, n):
        total = len(self.table.rows)
        self.count.config(text=f"{n:,} rows" if n == total else f"{n:,} of {total:,} rows")



class RawDataWindow(tk.Toplevel):
    """Every log line the stats were built from, as a searchable, filterable table."""

    ALL = "All events"

    def __init__(self, app, state=None):
        super().__init__(app)
        self.app = app
        self.title("SC Stats - Raw Data")
        self.configure(bg=BG)
        self.all_rows = app.data["raw"]

        top = ttk.Frame(self, style="Bg.TFrame", padding=(px(14), px(12), px(14), px(6)))
        top.pack(fill="x")
        ttk.Label(top, text="Raw Data", style="H2.TLabel").pack(side="left")
        self.count = ttk.Label(top, text="", style="Muted.TLabel")
        self.count.pack(side="left", padx=px(12))
        self.search = tk.StringVar()
        ttk.Entry(top, textvariable=self.search, width=28).pack(side="right")
        ttk.Label(top, text="Search", style="Muted.TLabel").pack(side="right", padx=(px(14), px(6)))
        self.kind = tk.StringVar(value=self.ALL)
        self.kind_box = ttk.Combobox(top, textvariable=self.kind, state="readonly", width=28)
        self.kind_box.pack(side="right")
        ttk.Label(top, text="Event", style="Muted.TLabel").pack(side="right", padx=(px(14), px(6)))

        body = ttk.Frame(self, style="Bg.TFrame", padding=(px(14), 0, px(14), 0))
        body.pack(fill="both", expand=True)
        self.table = Table(body, ["Time", "Event", "Log Line", "Log File"], self.all_rows[:300], height=18)
        self.table.tree.column(2, width=px(900))
        self.table.tree.heading(2, anchor="w")
        self.table.pack(fill="both", expand=True)
        self.table.tree.bind("<<TreeviewSelect>>", self.show_selected)

        foot = ttk.Frame(self, style="Bg.TFrame", padding=(px(14), px(8), px(14), px(12)))
        foot.pack(fill="x")
        ttk.Label(foot, text="Selected line (Ctrl+C in the table copies the selected rows)",
                  style="H3.TLabel").pack(anchor="w", pady=(0, px(4)))
        self.detail = tk.Text(foot, height=4, wrap="word", bg=CARD, fg=TEXT, insertbackground=TEXT,
                              relief="flat", font=("Consolas", 10), padx=px(8), pady=px(6))
        self.detail.pack(fill="x")
        self.detail.configure(state="disabled")

        self.set_rows(self.all_rows)
        self.kind.trace_add("write", lambda *_: self.apply_filter())
        self.search.trace_add("write", lambda *_: self.apply_filter())
        if state:
            self.kind.set(next((v for v in self.kind_box["values"] if v.split(" (")[0] == state[0]),
                               self.kind_box["values"][0]))
            self.search.set(state[1])
        self.bind("<Escape>", lambda e: self.destroy())
        self.place_over_app()

    def filter_state(self):
        return self.kind.get().split(" (")[0], self.search.get()

    def set_rows(self, rows):
        from collections import Counter
        self.all_rows = rows
        counts = Counter(r[1] for r in rows)
        self.kind_box["values"] = [f"{self.ALL} ({len(rows):,})"] + [f"{k} ({n:,})" for k, n in sorted(counts.items())]
        current = self.kind.get().split(" (")[0]
        self.kind.set(next((v for v in self.kind_box["values"] if v.split(" (")[0] == current),
                           self.kind_box["values"][0]))
        self.apply_filter()

    def apply_filter(self):
        kind = self.kind.get().split(" (")[0]
        self.table.rows = self.all_rows if kind in ("", self.ALL) else [r for r in self.all_rows if r[1] == kind]
        n = self.table.filter(self.search.get())
        total = len(self.all_rows)
        self.count.config(text=f"{n:,} rows" if n == total else f"{n:,} of {total:,} rows")

    def show_selected(self, event=None):
        sel = self.table.tree.selection()
        if not sel:
            return
        row = self.table.view[self.table.tree.index(sel[0])]
        text = f"{fmt(row[0])}  ·  {row[1]}  ·  {row[3]}\n{row[2]}"
        self.detail.configure(state="normal")
        self.detail.delete("1.0", "end")
        self.detail.insert("1.0", text)
        self.detail.configure(state="disabled")

    def place_over_app(self):
        """Same center as the main window, sized to it, title bar kept on screen."""
        self.update_idletasks()
        w, h = int(self.app.winfo_width() * 0.92), int(self.app.winfo_height() * 0.88)
        cx = self.app.winfo_rootx() + self.app.winfo_width() // 2
        cy = self.app.winfo_rooty() + self.app.winfo_height() // 2
        x, y = cx - w // 2, cy - h // 2
        rect = monitor_at(hwnd=self.app.hwnd())[0]
        if rect:
            y = max(rect[1] + px(40), min(y, rect[3] - px(120)))
            x = max(rect[0] - w + px(320), min(x, rect[2] - px(320)))
        self.geometry(f"{w}x{h}+{x}+{y}")
        self.minsize(px(600), px(360))
        self.lift()
        self.focus_force()


# ------------------------------------------------------------------ app --

def monitor_at(point=None, hwnd=None):
    """(work area (left, top, right, bottom), DPI, monitor id) of the screen the window `hwnd` is on,
    else the screen containing `point`, else the one the mouse is on. Real screen pixels."""
    import ctypes
    from ctypes import wintypes

    class MONITORINFO(ctypes.Structure):
        _fields_ = [("cbSize", wintypes.DWORD), ("rcMonitor", wintypes.RECT),
                    ("rcWork", wintypes.RECT), ("dwFlags", wintypes.DWORD)]

    try:
        u = ctypes.windll.user32
        u.MonitorFromPoint.argtypes, u.MonitorFromPoint.restype = [wintypes.POINT, wintypes.DWORD], wintypes.HANDLE
        u.GetMonitorInfoW.argtypes = [wintypes.HANDLE, ctypes.POINTER(MONITORINFO)]
        if hwnd:
            u.MonitorFromWindow.argtypes, u.MonitorFromWindow.restype = [wintypes.HWND, wintypes.DWORD], wintypes.HANDLE
            mon = u.MonitorFromWindow(hwnd, 2)  # MONITOR_DEFAULTTONEAREST
        else:
            pt = wintypes.POINT()
            if point:
                pt.x, pt.y = point
            else:
                u.GetCursorPos(ctypes.byref(pt))
            mon = u.MonitorFromPoint(pt, 2)
        mi = MONITORINFO()
        mi.cbSize = ctypes.sizeof(MONITORINFO)
        u.GetMonitorInfoW(mon, ctypes.byref(mi))
        dpi_x, dpi_y = wintypes.UINT(96), wintypes.UINT(96)
        try:
            ctypes.windll.shcore.GetDpiForMonitor(mon, 0, ctypes.byref(dpi_x), ctypes.byref(dpi_y))
        except Exception:
            pass
        r = mi.rcWork
        return (r.left, r.top, r.right, r.bottom), dpi_x.value or 96, mon
    except Exception:
        return None, 96, None


BASE_W, BASE_H = 1280, 800
ZOOM_MIN, ZOOM_MAX = 0.5, 3.0


def clamp_zoom(z):
    try:
        return round(min(ZOOM_MAX, max(ZOOM_MIN, float(z))), 1)
    except (TypeError, ValueError):
        return 1.0  # window size at 100% on a roomy screen


def ui_scale(rect, dpi):
    """Size multiplier = Windows zoom for that screen x a fit-to-resolution factor
    (shrinks up to 25% on small screens, grows up to 15% on big ones)."""
    zoom = dpi / 96
    if not rect:
        return zoom
    w, h = rect[2] - rect[0], rect[3] - rect[1]
    fit = min(1.15, w * 0.70 / (BASE_W * zoom), h * 0.78 / (BASE_H * zoom))
    return zoom * max(0.75, fit)


class App(tk.Tk):
    def __init__(self, place_point=None):
        super().__init__()
        global UI
        self.title("SC Stats")
        try:
            from sc_watcher import ensure_icon
            icon = ensure_icon()
            if icon:
                self.iconbitmap(default=icon)
        except Exception:
            pass
        rect, dpi, self.monitor = monitor_at(place_point)
        self.zoom = clamp_zoom(S.load_config().get("zoom", 1.0))  # the user's own zoom on top of auto scaling
        self.base_ui = ui_scale(rect, dpi)
        self.apply_scale(self.base_ui * self.zoom, rect)
        w, h = self.fit_size(int(BASE_W * self.base_ui), int(BASE_H * self.base_ui), rect)
        if rect:  # centered on the screen it opens on
            cx, cy = (rect[0] + rect[2]) // 2, (rect[1] + rect[3]) // 2
            self.geometry(f"{w}x{h}+{cx - w // 2}+{cy - h // 2}")
            self.after(1, lambda: self.center_on(cx, cy, rect))  # exact, including the title bar
        else:
            self.geometry(f"{w}x{h}")
        self._configure_after = None
        self.bind("<Configure>", self.on_configure)  # rescale when dragged to another screen
        self.configure(bg=BG)
        self.protocol("WM_DELETE_WINDOW", self.close)
        self.poll_id = None
        self.cfg = S.load_config()
        self.data = None
        self.n_files = 0
        self.jobs = queue.Queue()
        self.loading = False
        self.finding = False
        self.raw_win = None
        self.pending_refresh = False
        self.refresh_reason = None
        self.load_started_at = self.data_loaded_at = None
        self.telemetry = None  # live aUEC client, started after build() makes the widgets
        self.auec_baseline = None
        self._auec_tick_id = None
        self._auec_btn_shown = False
        if MANAGE_WATCHER:  # the tray watcher runs whenever the app is started
            threading.Thread(target=S.ensure_watcher, daemon=True).start()
        threading.Thread(target=self.wait_for_new_data, daemon=True).start()
        self.setup_style()
        self.build()
        if MANAGE_WATCHER:  # follow the wallet balance live while Star Citizen is open
            self.telemetry = T.LiveAuec(lambda: self.folder.get())
            self.telemetry.start()
            self._auec_tick_id = self.after(300, self.tick_auec)
        self.after(150, lambda: self.fit_top_bar(rect))
        if self.cfg.get("folder") and self.cfg.get("handle"):
            self.after(200, self.load)
        elif not S.is_live_folder(self.folder.get()):
            self.after(300, lambda: self.find_folder(auto=True))  # first run: look for the game by itself
        else:
            self.detect_handle()

    # ---- scaling
    def apply_scale(self, ui, rect=None):
        global UI
        UI = ui
        self.tk.call("tk", "scaling", ui * 96 / 72)  # text follows the scale
        from tkinter import font as tkfont
        for name in ("TkDefaultFont", "TkTextFont", "TkMenuFont", "TkHeadingFont"):
            try:
                tkfont.nametofont(name).configure(family="Segoe UI", size=10)
            except tk.TclError:
                pass
        base = getattr(self, "base_ui", ui)  # minimum size follows the screen, not the user's zoom
        mw, mh = int(760 * base), int(480 * base)
        if rect:  # never force the window bigger than the screen
            mw, mh = min(mw, int((rect[2] - rect[0]) * 0.9)), min(mh, int((rect[3] - rect[1]) * 0.85))
        self.minsize(mw, mh)

    @staticmethod
    def fit_size(w, h, rect):
        if rect:
            w = min(w, int((rect[2] - rect[0]) * 0.92))
            h = min(h, int((rect[3] - rect[1]) * 0.90))
        return w, h

    def hwnd(self):
        import ctypes
        from ctypes import wintypes
        u = ctypes.windll.user32
        u.GetAncestor.argtypes, u.GetAncestor.restype = [wintypes.HWND, wintypes.UINT], wintypes.HWND
        return u.GetAncestor(self.winfo_id(), 2)

    def on_configure(self, event):
        if event.widget is not self:
            return
        if self._configure_after:
            self.after_cancel(self._configure_after)
        self._configure_after = self.after(400, self.check_monitor)  # once the window stops moving

    def check_monitor(self):
        self._configure_after = None
        rect, dpi, mon = monitor_at(hwnd=self.hwnd())
        if mon is None or mon == self.monitor:
            return
        if self.loading:  # finish loading first, then rescale
            self._configure_after = self.after(500, self.check_monitor)
            return
        self.monitor = mon
        self.base_ui = ui_scale(rect, dpi)
        new = self.base_ui * self.zoom
        if abs(new - UI) / UI > 0.03:
            self.rescale(new, rect)

    def set_zoom(self, z):
        z = clamp_zoom(z)
        if z == self.zoom or self.loading:
            return
        self.zoom = z
        self.cfg["zoom"] = z
        S.save_config(self.cfg)
        rect, _, _ = monitor_at(hwnd=self.hwnd())
        self.rescale(self.base_ui * z, rect, resize=False)  # content zooms, window keeps its size

    def zoom_step(self, direction):
        self.set_zoom(round(self.zoom + 0.1 * direction, 1) if direction else 1.0)

    def rescale(self, new, rect, resize=True, fit=True):
        """Rebuild the window at a new size: moved to another screen, or zoom changed."""
        old = UI
        folder, handle = self.folder.get(), self.handle.get()
        tab = self.nb.index("current") if self.nb.tabs() else 0
        status = (self.status.cget("text"), str(self.status.cget("foreground")))
        cx, cy = self.visible_center()
        f = new / old if resize else 1.0
        w, h = int(self.winfo_width() * f), int(self.winfo_height() * f)
        raw_state = self.raw_win.filter_state() if self.raw_win is not None and self.raw_win.winfo_exists() else None
        self.raw_win = None
        self.apply_scale(new, rect)
        for child in self.winfo_children():
            child.destroy()
        self.setup_style()
        self.build()
        self.folder.set(folder)
        self.handle.set(handle)
        if self.data:
            self.render_tabs(tab)
            self.raw_btn.state(["!disabled"])
        self.status.config(text=status[0], foreground=status[1])
        w, h = self.fit_size(w, h, rect)
        self.geometry(f"{w}x{h}")
        self.center_on(cx, cy, rect)  # same center as before, top bar kept reachable
        if raw_state is not None:
            self.open_raw(raw_state)
        if fit:
            self.fit_top_bar(rect)

    def fit_top_bar(self, rect=None):
        """If the zoom is too big for every top-bar control to fit the window, step it down until it does."""
        if rect is None:
            rect = monitor_at(hwnd=self.hwnd())[0]
        for _ in range(30):
            self.update_idletasks()
            if self.zoom <= ZOOM_MIN or self.top_bar_min_width() <= self.winfo_width():
                return
            self.zoom = clamp_zoom(self.zoom - 0.1)
            self.cfg["zoom"] = self.zoom
            S.save_config(self.cfg)
            self.rescale(self.base_ui * self.zoom, rect, resize=False, fit=False)

    # ---- styling
    def setup_style(self):
        st = ttk.Style(self)
        st.theme_use("clam")
        st.configure(".", background=BG, foreground=TEXT, font=FONT, bordercolor=BORDER,
                     lightcolor=BORDER, darkcolor=BORDER, troughcolor=PANEL, focuscolor=ACCENT)
        st.configure("Bg.TFrame", background=BG)
        st.configure("Panel.TFrame", background=PANEL)
        st.configure("Card.TFrame", background=CARD)
        st.configure("TLabel", background=BG, foreground=TEXT)
        st.configure("Panel.TLabel", background=PANEL, foreground=TEXT)
        st.configure("PanelMuted.TLabel", background=PANEL, foreground=MUTED)
        st.configure("Muted.TLabel", background=BG, foreground=MUTED)
        st.configure("Title.TLabel", background=PANEL, foreground=TEXT, font=("Segoe UI Semibold", 18))
        st.configure("H2.TLabel", background=BG, foreground=TEXT, font=("Segoe UI Semibold", 14))
        st.configure("H3.TLabel", background=BG, foreground=ACCENT, font=FONT_BOLD)
        st.configure("CardValue.TLabel", background=CARD, foreground=TEXT, font=("Segoe UI Semibold", 20))
        st.configure("CardName.TLabel", background=CARD, foreground=MUTED, font=("Segoe UI", 9))
        st.configure("TButton", background=CARD, foreground=TEXT, padding=(px(12), px(6)), borderwidth=1)
        st.map("TButton", background=[("active", BORDER), ("disabled", PANEL)],
               foreground=[("disabled", MUTED)])
        st.configure("Accent.TButton", background=ACCENT, foreground="#06121f", font=FONT_BOLD)
        st.map("Accent.TButton", background=[("active", ACCENT_DARK), ("disabled", BORDER)])
        st.configure("TEntry", fieldbackground=CARD, foreground=TEXT, insertcolor=TEXT, padding=px(5))
        st.configure("TCombobox", fieldbackground=CARD, background=CARD, foreground=TEXT,
                     arrowcolor=TEXT, padding=px(4))
        st.map("TCombobox", fieldbackground=[("readonly", CARD)], foreground=[("readonly", TEXT)])
        self.option_add("*TCombobox*Listbox.background", CARD)
        self.option_add("*TCombobox*Listbox.foreground", TEXT)
        self.option_add("*TCombobox*Listbox.selectBackground", ACCENT)
        st.configure("TCheckbutton", background=PANEL, foreground=TEXT, indicatorbackground=CARD,
                     indicatorforeground=ACCENT, indicatorsize=px(13), indicatormargin=(px(2), px(2), px(6), px(2)))
        st.configure("Version.TLabel", background=BG, foreground=MUTED, font=("Segoe UI", 8))
        st.configure("Zoom.TButton", padding=(px(6), px(3)), width=2, font=FONT_BOLD)
        st.configure("Zoom.TLabel", background=PANEL, foreground=TEXT, font=FONT_BOLD, anchor="center")
        st.map("TCheckbutton", background=[("active", PANEL)], indicatorbackground=[("selected", ACCENT)])
        st.configure("TNotebook", background=BG, borderwidth=0, tabmargins=(px(8), px(6), px(8), px(0)))
        st.configure("TNotebook.Tab", background=PANEL, foreground=MUTED, padding=(px(14), px(7)), borderwidth=0)
        st.map("TNotebook.Tab", background=[("selected", CARD)], foreground=[("selected", TEXT)])
        st.configure("Treeview", background=PANEL, fieldbackground=PANEL, foreground=TEXT,
                     rowheight=px(26), borderwidth=0)
        st.map("Treeview", background=[("selected", ACCENT_DARK)], foreground=[("selected", "#ffffff")])
        st.configure("Treeview.Heading", background=CARD, foreground=TEXT, font=FONT_BOLD,
                     relief="flat", padding=(px(6), px(5)))
        st.map("Treeview.Heading", background=[("active", BORDER)])
        st.configure("Vertical.TScrollbar", background=CARD, arrowcolor=MUTED)
        st.configure("Horizontal.TScrollbar", background=CARD, arrowcolor=MUTED)
        st.configure("Horizontal.TProgressbar", background=ACCENT, troughcolor=CARD)

    # ---- layout
    def build(self):
        header = self.header = ttk.Frame(self, style="Panel.TFrame", padding=(px(16), px(12)))
        header.pack(fill="x")

        # title row: zoom control pinned top-right (packed first, so it is never squeezed out)
        top = ttk.Frame(header, style="Panel.TFrame")
        top.pack(fill="x")
        zf = ttk.Frame(top, style="Panel.TFrame")
        zf.pack(side="right")
        ttk.Label(zf, text="Zoom", style="PanelMuted.TLabel").pack(side="left", padx=(px(0), px(8)))
        ttk.Button(zf, text="−", style="Zoom.TButton", command=lambda: self.zoom_step(-1)).pack(side="left")
        self.zoom_label = ttk.Label(zf, text=f"{round(self.zoom * 100)}%", style="Zoom.TLabel", width=5,
                                    cursor="hand2")
        self.zoom_label.pack(side="left", padx=px(4))
        self.zoom_label.bind("<Button-1>", lambda e: self.zoom_step(0))  # click the % to reset
        ttk.Button(zf, text="+", style="Zoom.TButton", command=lambda: self.zoom_step(1)).pack(side="left")
        ttk.Label(top, text="◆ SC STATS", style="Title.TLabel").pack(side="left")
        for seq, d in (("<Control-plus>", 1), ("<Control-equal>", 1), ("<Control-KP_Add>", 1),
                       ("<Control-minus>", -1), ("<Control-KP_Subtract>", -1), ("<Control-0>", 0)):
            self.bind_all(seq, lambda e, d=d: self.zoom_step(d))
        self.bind_all("<Control-MouseWheel>", lambda e: self.zoom_step(1 if e.delta > 0 else -1))

        # controls: three groups that wrap onto more rows when the window is narrow
        self.controls = ttk.Frame(header, style="Panel.TFrame")
        self.controls.pack(fill="x", pady=(px(8), px(0)))
        g_folder = ttk.Frame(self.controls, style="Panel.TFrame")
        ttk.Label(g_folder, text="Star Citizen folder", style="PanelMuted.TLabel").grid(row=0, column=0, sticky="w")
        self.folder = tk.StringVar(value=self.cfg.get("folder") or next(
            (d for d in S.DEFAULT_DIRS if os.path.isdir(d)), ""))
        ttk.Entry(g_folder, textvariable=self.folder, width=24).grid(row=1, column=0, sticky="ew")
        ttk.Button(g_folder, text="Browse…", command=self.browse).grid(row=1, column=1, padx=(px(6), px(0)))
        self.find_btn = ttk.Button(g_folder, text="Auto-find", command=self.find_folder)
        self.find_btn.grid(row=1, column=2, padx=(px(6), px(0)))
        if self.finding:
            self.find_btn.state(["disabled"])
        g_folder.columnconfigure(0, weight=1)
        g_handle = ttk.Frame(self.controls, style="Panel.TFrame")
        ttk.Label(g_handle, text="Your handle", style="PanelMuted.TLabel").grid(row=0, column=0, sticky="w")
        self.handle = tk.StringVar(value=self.cfg.get("handle", ""))
        self.handle_box = ttk.Combobox(g_handle, textvariable=self.handle, width=20)
        self.handle_box.grid(row=1, column=0)
        g_buttons = ttk.Frame(self.controls, style="Panel.TFrame")
        ttk.Label(g_buttons, text=" ", style="PanelMuted.TLabel").grid(row=0, column=0)  # lines up with labels
        self.load_btn = ttk.Button(g_buttons, text="⟳  Load Stats", style="Accent.TButton", command=self.load)
        self.load_btn.grid(row=1, column=0)
        self.raw_btn = ttk.Button(g_buttons, text="Raw Data", command=self.open_raw,
                                  state="normal" if self.data else "disabled")
        self.raw_btn.grid(row=1, column=1, padx=(px(6), px(0)))
        self.groups = [g_folder, g_handle, g_buttons]
        self._flow = None
        self.controls.columnconfigure(0, weight=1)
        self.controls.bind("<Configure>", lambda e: self.flow_controls())
        self.flow_controls()

        bar = self.bar = ttk.Frame(self, style="Panel.TFrame", padding=(px(16), px(0), px(16), px(10)))
        bar.pack(fill="x")
        self.auto = tk.BooleanVar(value=S.auto_update_on())
        self.bind("<FocusIn>", self.sync_auto)  # pick up changes made from the tray icon
        # controls first, so a long status message can never squeeze them out
        ttk.Checkbutton(bar, text="Auto-update when Star Citizen closes", variable=self.auto,
                        command=self.toggle_auto).pack(side="left")
        self.startup = tk.BooleanVar(value=os.path.isfile(S.STARTUP_FILE))
        ttk.Checkbutton(bar, text="Run on Windows startup", variable=self.startup,
                        command=lambda: S.set_run_on_startup(self.startup.get())).pack(side="left", padx=(px(18), 0))
        self.wipe_on = tk.BooleanVar(value=bool(self.cfg.get("wipe_enabled")))
        self.wipe_dates = tk.StringVar(value=self.cfg.get("wipe_dates", ""))
        ttk.Checkbutton(bar, text="Wipe date", variable=self.wipe_on,
                        command=self.apply_wipe).pack(side="left", padx=(px(18), px(4)))
        wipe_entry = ttk.Entry(bar, textvariable=self.wipe_dates, width=12)
        wipe_entry.pack(side="left")
        wipe_entry.bind("<Return>", lambda e: self.apply_wipe(turn_on=True))
        wipe_entry.bind("<FocusOut>", lambda e: self.apply_wipe(quiet=True))
        self.wipe_entry = wipe_entry
        if WEB_VIEW:
            self.web_on = tk.BooleanVar(value=bool(self.cfg.get("web_enabled")))
            ttk.Checkbutton(bar, text="Web view", variable=self.web_on,
                            command=self.toggle_web).pack(side="left", padx=(px(18), 0))
            self.web_out = tk.BooleanVar(value=bool(self.cfg.get("web_outside")))
            self.web_out_box = ttk.Checkbutton(bar, text="Outside home network", variable=self.web_out,
                                               command=self.toggle_outside)
            self.web_out_box.pack(side="left", padx=(px(10), 0))
            if not self.web_on.get():
                self.web_out_box.state(["disabled"])
        ttk.Label(bar, text="Save", style="PanelMuted.TLabel").pack(side="left", padx=(px(18), px(6)))
        self.out_fmt = tk.StringVar(value=FORMATS[1] if self.cfg.get("output_format") == "data" else FORMATS[0])
        fmt_box = ttk.Combobox(bar, textvariable=self.out_fmt, values=FORMATS, state="readonly", width=17)
        fmt_box.pack(side="left")
        fmt_box.bind("<<ComboboxSelected>>", lambda e: self.set_format())
        self.status = ttk.Label(bar, text="", style="PanelMuted.TLabel", anchor="e")
        self.status.pack(side="right", padx=(px(12), 0))
        self.progress = ttk.Progressbar(bar, mode="determinate", length=px(180))

        footer = ttk.Frame(self, style="Bg.TFrame", padding=(px(12), px(2), px(12), px(4)))
        footer.pack(side="bottom", fill="x")
        self.ver_label = ttk.Label(footer, text=f"v{S.VERSION}", style="Version.TLabel", cursor="hand2")
        self.ver_label.pack(side="right")
        self.ver_label.bind("<Button-1>", lambda e: self.check_updates(force=True))
        self.auec_label = ttk.Label(footer, text="", style="PanelMuted.TLabel")
        self.auec_label.pack(side="right", padx=(px(12), px(12)))
        self.auec_btn = ttk.Button(footer, text="Switch on telemetry",
                                   command=self.enable_live_telemetry)  # packed by tick_auec while the feed is off
        self.web_check_id = None
        if WEB_VIEW:
            self.web_label = ttk.Label(footer, text="", style="Version.TLabel", cursor="hand2")
            self.web_label.pack(side="left")
            self.web_label.bind("<Button-1>", lambda e: self.copy_web_link())
            self.web_open = ttk.Label(footer, text="Open", style="Version.TLabel", foreground=ACCENT, cursor="hand2")
            self.web_open.bind("<Button-1>", lambda e: self.open_web_link())
            self.out_label = ttk.Label(footer, text="", style="Version.TLabel", cursor="hand2")
            self.out_label.bind("<Button-1>", lambda e: self.copy_web_link(outside=True))
            self.after(300, self.show_web_link)

        self.nb = ttk.Notebook(self)
        self.nb.pack(fill="both", expand=True, pady=(px(8), px(0)))
        self.show_placeholder("Pick your Star Citizen folder and press Load Stats.")

    def show_placeholder(self, text):
        for t in self.nb.tabs():
            self.nb.forget(t)
        f = ttk.Frame(self.nb, style="Bg.TFrame")
        ttk.Label(f, text=text, style="Muted.TLabel", font=("Segoe UI", 13)).pack(expand=True)
        self.nb.add(f, text="Overview")

    def set_status(self, text, color=MUTED):
        self.status.config(text=text, foreground=color)

    # ---- live aUEC balance (the game's local telemetry feed) --

    @staticmethod
    def _set_auec_label(widget, text, color):
        if widget is None:
            return
        try:
            if widget.cget("text") == text and widget.cget("foreground") == color:
                return
            widget.config(text=text, foreground=color)
        except tk.TclError:  # rebuilt by a rescale between ticks
            pass

    def tick_auec(self):
        """Copy the telemetry thread's latest balance onto the footer chip and the Overview
        line. Runs only while this window is open; the thread does the waiting."""
        self._auec_tick_id = None
        if self.telemetry is None:
            return
        snap = self.telemetry.snapshot()
        status, balance = snap["status"], snap["balance"]
        if balance is not None and self.auec_baseline is None:
            self.auec_baseline = balance
        delta = balance - self.auec_baseline if balance is not None and self.auec_baseline is not None else None
        delta_text = f" ({delta:+,})" if delta else ""
        if status == "off":
            foot = ("aUEC live: telemetry off", MUTED)
            line = ("Live aUEC balance: telemetry is not switched on in USER.cfg — "
                    "use “Switch on telemetry” below, then restart Star Citizen.", MUTED)
            show_btn = True
        elif status == "nofolder":
            foot, line, show_btn = ("aUEC live: —", MUTED), ("Live aUEC balance: —", MUTED), False
        elif status == "waiting":
            foot = ("aUEC live: waiting for Star Citizen…", MUTED)
            line = ("Live aUEC balance: waiting for Star Citizen…", MUTED)
            show_btn = False
        elif balance is None:
            foot, line, show_btn = ("aUEC live: connected…", MUTED), ("Live aUEC balance: connected…", MUTED), False
        else:
            color = GOOD if delta and delta > 0 else BAD if delta and delta < 0 else TEXT
            foot = (f"aUEC live: {balance:,}{delta_text}", color)
            since = " since SC Stats was opened" if delta_text else ""
            line = (f"Live aUEC balance: {balance:,}{delta_text}{since}", color)
            show_btn = False
        self._set_auec_label(getattr(self, "auec_label", None), *foot)
        self._set_auec_label(getattr(self, "auec_line", None), *line)
        if show_btn != self._auec_btn_shown:
            self._auec_btn_shown = show_btn
            try:
                if show_btn:
                    self.auec_btn.pack(side="right", padx=(px(12), px(0)))
                else:
                    self.auec_btn.pack_forget()
            except tk.TclError:
                self._auec_btn_shown = False
        self._auec_tick_id = self.after(250, self.tick_auec)

    def enable_live_telemetry(self):
        folder = self.folder.get().strip()
        if find_game_pid():  # the game rewrites USER.cfg as it closes, which would undo the edit
            messagebox.showinfo("Close Star Citizen first",
                                "Star Citizen is running. Close it, then press “Switch on telemetry” again.",
                                parent=self)
            return
        done, failed = T.enable_telemetry(folder)
        if done:
            messagebox.showinfo("Telemetry switched on",
                                "SC Stats added the lines that make Star Citizen serve its local telemetry "
                                "feed to USER.cfg (your old file was backed up next to it as "
                                "USER.cfg.before-scstats-…).\n\n"
                                "Restart Star Citizen: its live aUEC balance will then show in SC Stats "
                                "while the game is open.", parent=self)
        elif failed:
            messagebox.showerror("Couldn't switch telemetry on",
                                 f"Couldn't update:\n{T.user_cfg_path(folder)}\n\n"
                                 "Check the folder in the top bar, or add these lines to USER.cfg by hand:\n"
                                 + "\n".join(T.TELEMETRY_LINES[1:]), parent=self)
        else:
            self.set_status("✔ Telemetry is already switched on in USER.cfg", GOOD)

    # ---- actions
    def browse(self):
        d = filedialog.askdirectory(parent=self, initialdir=self.folder.get() or os.path.expanduser("~"),
                                    title="Select your Star Citizen folder (with Game.log and logbackups)")
        if d:
            self.folder.set(os.path.normpath(d))
            self.detect_handle()

    def find_folder(self, auto=False):
        """Look for the StarCitizen\\LIVE folder in the background. auto=True (first run) skips the slow drive scan."""
        if self.finding:
            return
        self.finding = True
        self.find_btn.state(["disabled"])
        self.set_status("Searching for StarCitizen\\LIVE…")

        def work():
            try:
                res = S.find_live_folders(deep=not auto, progress=lambda t: self.jobs.put(("find_progress", t)))
            except Exception:
                res = []
            self.jobs.put(("find_done", res, auto))

        threading.Thread(target=work, daemon=True).start()
        self.start_poll()

    def finish_find(self, results, auto):
        self.finding = False
        self.find_btn.state(["!disabled"])
        if not results:
            if auto:
                self.set_status("Pick your Star Citizen folder with Browse… or Auto-find")
            else:
                self.set_status("Star Citizen not found", BAD)
                messagebox.showinfo("Not found", "Couldn't find a StarCitizen\\LIVE folder on this PC.\n\n"
                                    "Use Browse… to pick it yourself.", parent=self)
            return
        path, how = results[0]
        self.folder.set(path)
        self.cfg["folder"] = path
        S.save_config(self.cfg)
        self.detect_handle()
        more = f" · {len(results)} installs found, using the most recently played" if len(results) > 1 else ""
        self.set_status(f"✔ Found {path} ({how}){more}", GOOD)
        if self.handle.get().strip() and (auto or self.data is None):
            self.load()

    def detect_handle(self):
        logs = S.find_logs(self.folder.get()) if self.folder.get() else []
        if not logs:
            return
        handles = [h for h, _ in S.detect_handles(logs).most_common()]
        self.handle_box["values"] = handles
        if handles and not self.handle.get():
            self.handle.set(handles[0])

    def load(self):
        if self.loading:
            return
        folder, handle = self.folder.get().strip(), self.handle.get().strip()
        if not S.find_logs(folder):
            messagebox.showerror("No logs found", f"Couldn't find Game.log or a logbackups folder in:\n{folder}\n\n"
                                 "Pick the folder like ...\\StarCitizen\\LIVE", parent=self)
            return
        if not handle:
            self.detect_handle()
            handle = self.handle.get().strip()
            if not handle:
                messagebox.showerror("Handle needed", "Type your in-game handle.", parent=self)
                return
        self.cfg.update(folder=folder, handle=handle)
        S.save_config(self.cfg)
        self.loading = True
        self.load_started_at = time.time()
        self.load_btn.state(["disabled"])
        self.progress.pack(side="right", padx=px(10))
        self.progress["value"] = 0
        self.set_status("Reading logs…")

        def work():
            try:
                sessions, history, n = S.load_sessions(folder, progress=lambda i, t: self.jobs.put(("progress", i, t)))
                self.all_sessions, self.all_n, self.all_history = sessions + history, n, len(history)
                data = S.analyse(sessions + history, handle)
                data["history_sessions"] = len(history)
                created = None
                path = S.data_file_path()
                if not os.path.isfile(path):  # first launch: create the data file from the logs
                    try:
                        created = S.append_datafile(sessions, path)[0]
                    except Exception:
                        created = None
                self.jobs.put(("done", data, n, created))
            except Exception as e:
                self.jobs.put(("error", e))

        threading.Thread(target=work, daemon=True).start()
        self.start_poll()

    def start_poll(self):
        """Watch for results from a background job; only runs while one is going."""
        if not self.poll_id:
            self.poll_id = self.after(100, self.poll)

    def poll(self):
        try:
            while True:
                job = self.jobs.get_nowait()
                if job[0] == "progress":
                    self.progress["maximum"] = job[2]
                    self.progress["value"] = job[1]
                    self.set_status(f"Reading log {job[1]} of {job[2]}…")
                elif job[0] == "done":
                    self.finish_load(job[1], job[2], job[3])
                elif job[0] == "find_progress":
                    self.set_status(job[1])
                elif job[0] == "find_done":
                    self.finish_find(job[1], job[2])
                elif job[0] == "error":
                    self.loading = False
                    self.load_btn.state(["!disabled"])
                    self.progress.pack_forget()
                    self.set_status("Failed to load", BAD)
                    messagebox.showerror("Error", str(job[1]), parent=self)
        except queue.Empty:
            pass
        busy = self.loading or self.finding or not self.jobs.empty()
        self.poll_id = self.after(100, self.poll) if busy else None  # stops once nothing is running

    def _frame(self):
        """(hwnd, outer rect, visible rect) of the real window, in screen pixels."""
        import ctypes
        from ctypes import wintypes
        u = ctypes.windll.user32
        self.update_idletasks()
        hwnd = self.hwnd()
        outer, visible = wintypes.RECT(), wintypes.RECT()
        u.GetWindowRect(hwnd, ctypes.byref(outer))
        if ctypes.windll.dwmapi.DwmGetWindowAttribute(hwnd, 9, ctypes.byref(visible), ctypes.sizeof(visible)) != 0:
            visible = outer
        return hwnd, outer, visible

    def visible_center(self):
        try:
            _, _, v = self._frame()
            return (v.left + v.right) // 2, (v.top + v.bottom) // 2
        except Exception:
            return self.winfo_rootx() + self.winfo_width() // 2, self.winfo_rooty() + self.winfo_height() // 2

    def center_on(self, cx, cy, rect=None):
        """Put the center of the visible window (title bar included) at (cx, cy) in screen pixels.
        If that would leave the title bar / top bar out of reach on `rect` (a screen's work area),
        nudge it just enough: title bar fully on screen vertically, and a good part of it on screen
        horizontally, so the window can always be grabbed and the top bar used."""
        try:
            import ctypes
            from ctypes import wintypes
            u = ctypes.windll.user32
            u.GetAncestor.argtypes, u.GetAncestor.restype = [wintypes.HWND, wintypes.UINT], wintypes.HWND
            u.SetWindowPos.argtypes = [wintypes.HWND, wintypes.HWND, ctypes.c_int, ctypes.c_int,
                                       ctypes.c_int, ctypes.c_int, wintypes.UINT]
            self.update_idletasks()
            hwnd = u.GetAncestor(self.winfo_id(), 2)  # the real top-level window
            outer, visible = wintypes.RECT(), wintypes.RECT()
            u.GetWindowRect(hwnd, ctypes.byref(outer))
            if ctypes.windll.dwmapi.DwmGetWindowAttribute(hwnd, 9, ctypes.byref(visible),
                                                          ctypes.sizeof(visible)) != 0:
                visible = outer
            dx, dy = visible.left - outer.left, visible.top - outer.top  # invisible resize border
            vw, vh = visible.right - visible.left, visible.bottom - visible.top
            left, top = cx - vw // 2, cy - vh // 2
            if rect:
                top_bar = (self.winfo_rooty() - visible.top) + self.header_height()  # title bar + app top bar
                top = max(rect[1], min(top, rect[3] - top_bar))
                grab = min(vw, max(px(320), vw // 3))  # at least this much of the top bar stays on screen
                left = max(rect[0] - (vw - grab), min(left, rect[2] - grab))
            u.SetWindowPos(hwnd, None, left - dx, top - dy, 0, 0,
                           0x0001 | 0x0004 | 0x0010)  # NOSIZE | NOZORDER | NOACTIVATE
        except Exception:
            pass

    def flow_controls(self):
        """Lay the control groups out left to right, wrapping to a new row when they don't fit."""
        width = self.controls.winfo_width()
        if width <= 1:
            width = self.winfo_width() - px(32)
        gap, layout, row, used = px(18), [], 0, 0
        for i, g in enumerate(self.groups):
            w = g.winfo_reqwidth()
            if used and used + gap + w > width:
                row, used = row + 1, 0
            layout.append((row, 0 if not used else None))
            used += (gap if used else 0) + w
        # columns within each row
        cols, last_row, col = [], -1, 0
        for r, _ in layout:
            col = col + 1 if r == last_row else 0
            cols.append((r, col))
            last_row = r
        if cols == self._flow:
            return
        self._flow = cols
        for g, (r, c) in zip(self.groups, cols):
            g.grid_forget()
            g.grid(row=r, column=c, sticky="ew" if g is self.groups[0] else "w",
                   padx=(px(0) if c == 0 else gap, px(0)), pady=(px(0) if r == 0 else px(6), px(0)))

    def top_bar_min_width(self):
        """Narrowest width that still shows every top-bar control (each group on its own row if needed)."""
        self.update_idletasks()
        pieces = [g.winfo_reqwidth() for g in self.groups] + [self.zoom_label.master.winfo_reqwidth()]
        return max(pieces) + px(32)

    def header_height(self):
        try:
            return self.header.winfo_height() + self.bar.winfo_height()
        except (AttributeError, tk.TclError):
            return px(120)

    def wait_for_new_data(self):
        """Sleeps until signalled (no checking in a loop): the tray watcher's update added a session,
        or something asked to open SC Stats while this window is already open."""
        import ctypes
        from sc_watcher import SHOW_EVENT
        k = ctypes.windll.kernel32
        k.CreateEventW.restype = ctypes.c_void_p
        handles = [k.CreateEventW(None, False, False, name) for name in (S.NEW_DATA_EVENT, SHOW_EVENT)]
        if not all(handles):
            return
        arr = (ctypes.c_void_p * 2)(*handles)
        actions = (self.on_new_data, self.on_show)
        while True:
            i = k.WaitForMultipleObjects(2, arr, False, 0xFFFFFFFF)  # sleeps until one fires
            if i in (0, 1):
                try:
                    self.after(0, actions[i])  # handed to the window's own thread
                except (RuntimeError, tk.TclError):
                    return  # window closed

    def on_show(self):
        """Asked to open SC Stats while this window is open: come to the front, refreshing if the data is newer."""
        self.bring_to_front()
        if self.loading or not (self.cfg.get("folder") and self.cfg.get("handle")):
            return
        try:
            changed = os.path.getmtime(S.data_file_path()) > (self.data_loaded_at or 0)
        except OSError:
            changed = False
        if changed or self.data is None:
            self.refresh_reason = "refreshed"
            self.load()

    def bring_to_front(self):
        if self.state() == "iconic":
            self.deiconify()
        self.lift()
        self.attributes("-topmost", True)
        self.after(300, lambda: self.attributes("-topmost", False))
        self.focus_force()
        try:
            import ctypes
            ctypes.windll.user32.SetForegroundWindow(ctypes.c_void_p(self.hwnd()))
        except Exception:
            pass

    def on_new_data(self):
        """The tray watcher added your last session to the data file: show it."""
        if self.loading:
            self.pending_refresh = True
        elif self.cfg.get("folder") and self.cfg.get("handle"):
            self.refresh_reason = "new session added"
            self.load()

    # ---------------------------------------------------------- updates --
    def check_updates(self, force=False):
        """Ask GitHub for a newer release in the background (without force: once a day)."""
        if getattr(self, "updating", False):
            return
        self.updating = True
        if force:
            self.ver_label.config(text=f"v{S.VERSION} · checking…")

        def work():
            rel = U.check(S.load_config, S.save_config, force=force)
            online = rel is not None or not force or U.latest_release() is not None
            self.after(0, lambda: self.update_found(rel, force, online))
        threading.Thread(target=work, daemon=True).start()

    def update_found(self, rel, force, online):
        self.updating = False
        self.ver_label.config(text=f"v{S.VERSION}")
        if not rel:
            if force:
                self.status.config(text="You have the latest version." if online else "Couldn't reach GitHub.")
            return
        if not U.can_self_update():
            if messagebox.askyesno("Update available", f"SC Stats {rel['tag']} is available (you have v{S.VERSION}).\n\n"
                                   "Open the download page?", parent=self):
                import webbrowser
                webbrowser.open(rel["page"])
            return
        if not rel.get("exe_url"):
            return
        if not messagebox.askyesno("Update available", f"SC Stats {rel['tag']} is available (you have v{S.VERSION}).\n\n"
                                   "Download and install it now? SC Stats restarts when it's done.", parent=self):
            return
        self.updating = True
        self.status.config(text=f"Downloading {rel['tag']}…")

        def work():
            try:
                path = U.download(rel, lambda f: self.after(0, lambda: self.status.config(
                    text=f"Downloading {rel['tag']}… {f:.0%}")))
                self.after(0, lambda: self.install_update(path))
            except Exception as e:
                self.after(0, lambda: (setattr(self, "updating", False),
                                       self.status.config(text=f"Update failed: {e}")))
        threading.Thread(target=work, daemon=True).start()

    def install_update(self, path):
        U.apply_update(path)
        self.close()

    def close(self):
        if self.poll_id:
            self.after_cancel(self.poll_id)
        if self._auec_tick_id:
            self.after_cancel(self._auec_tick_id)
            self._auec_tick_id = None
        if self.telemetry:
            self.telemetry.stop()
        self.destroy()

    def finish_load(self, data, n, created=None):
        self.data, self.n_files = data, n
        self.data_loaded_at = self.load_started_at
        self.loading = False
        self.load_btn.state(["!disabled"])
        self.raw_btn.state(["!disabled"])
        self.progress.pack_forget()
        self.render_tabs(self.nb.index("current") if self.nb.tabs() else 0)
        if self.raw_win is not None and self.raw_win.winfo_exists():
            self.raw_win.set_rows(data["raw"])
        hist = data.get("history_sessions", 0)
        extra = f" + {hist} saved session{'s' if hist != 1 else ''}" if hist else ""
        note = ""
        if created is not None:
            note = f" · data file created ({created} sessions)"
        elif self.refresh_reason:
            note = f" · {self.refresh_reason}"
        self.refresh_reason = None
        self.set_status(f"✔ {n} logs{extra} loaded · {datetime.now():%H:%M}{note}", GOOD)
        self.write_web_page()
        if self.pending_refresh:  # a signal arrived while loading: load once more
            self.pending_refresh = False
            self.refresh_reason = "new session added"
            self.after(50, self.load)
        elif MANAGE_WATCHER:
            self.after(500, self.check_updates)  # all processing done; asks GitHub at most once a day

    def render_tabs(self, select=0):
        for t in self.nb.tabs():
            self.nametowidget(t).destroy()
        self.nb.add(self.overview(), text="Overview")
        for title, headers, rows, extras in S.table_defs(self.data):
            self.nb.add(TableTab(self.nb, title, headers, rows, extras, S.tab_scope(self.data, title)), text=title)
        if select < len(self.nb.tabs()):
            self.nb.select(select)

    def overview(self):
        f = ttk.Frame(self.nb, style="Bg.TFrame", padding=px(16))
        t = self.data["totals"]
        ttk.Label(f, text=f"Pilot  {self.cfg['handle']}", style="H2.TLabel").pack(anchor="w")
        ttk.Label(f, text=f"{self.n_files} logs · {t['hours']:.1f} hours · times shown in your local time",
                  style="Muted.TLabel").pack(anchor="w")
        ttk.Label(f, text=S.scope_text(self.data), foreground=ACCENT if self.data.get("since") else MUTED,
                  background=BG).pack(anchor="w", pady=(px(2), px(2)))
        self.auec_line = ttk.Label(f, text="", style="Muted.TLabel")  # live balance, filled by tick_auec
        self.auec_line.pack(anchor="w", pady=(px(0), px(10)))

        grid = ttk.Frame(f, style="Bg.TFrame")
        grid.pack(fill="x")
        cols = 6
        for i, (name, value) in enumerate(S.summary_rows(self.data)):
            card = ttk.Frame(grid, style="Card.TFrame", padding=(px(14), px(10)))
            card.grid(row=i // cols, column=i % cols, sticky="nsew", padx=px(4), pady=px(4))
            ttk.Label(card, text=fmt(value), style="CardValue.TLabel").pack(anchor="w")
            ttk.Label(card, text=name.strip(), style="CardName.TLabel", wraplength=px(170)).pack(anchor="w")
        for c in range(cols):
            grid.columnconfigure(c, weight=1, uniform="cards")

        lists = ttk.Frame(f, style="Bg.TFrame")
        lists.pack(fill="both", expand=True, pady=(px(14), px(0)))
        for i, (title, counter) in enumerate(S.top_lists(self.data)):
            col = ttk.Frame(lists, style="Bg.TFrame")
            col.grid(row=0, column=i, sticky="nsew", padx=px(4))
            ttk.Label(col, text=title, style="H3.TLabel").pack(anchor="w", pady=(px(0), px(4)))
            Table(col, ["Name", "Count"], counter.most_common(), height=8, compact=True).pack(fill="both", expand=True)
            lists.columnconfigure(i, weight=1, uniform="lists")
        lists.rowconfigure(0, weight=1)
        ttk.Label(f, text=S.NOTE_TEXT, style="Muted.TLabel").pack(anchor="w", pady=(px(10), px(0)))
        return f

    def open_raw(self, state=None):
        if not self.data:
            return
        if self.raw_win is not None and self.raw_win.winfo_exists():
            self.raw_win.lift()
            self.raw_win.focus_force()
            return
        self.raw_win = RawDataWindow(self, state)

    def apply_wipe(self, turn_on=False, quiet=False):
        """Wipe date toggle / box: aUEC totals restart at the date (several dates, comma separated, = one row per wipe)."""
        text = self.wipe_dates.get().strip()
        try:
            dates = S.parse_wipe_dates(text)
        except ValueError as e:
            if not quiet:
                self.set_status(f"Wipe date: {e}", BAD)
            return
        if turn_on and dates:
            self.wipe_on.set(True)
        if self.wipe_on.get() and not dates:
            self.wipe_on.set(False)
            if not quiet:
                self.set_status("Type a wipe date like 2026-10-01 first.", BAD)
        on = self.wipe_on.get()
        if on == bool(self.cfg.get("wipe_enabled")) and text == self.cfg.get("wipe_dates", ""):
            return  # nothing changed
        self.cfg.update(wipe_enabled=on, wipe_dates=text)
        S.save_config(self.cfg)
        if getattr(self, "all_sessions", None) is None or self.loading:
            return
        self.loading = True
        handle = self.handle.get().strip()

        def work():
            data = S.analyse(self.all_sessions, handle)
            data["history_sessions"] = self.all_history
            self.jobs.put(("done", data, self.all_n, None))
        self.refresh_reason = f"stats since wipe {dates[-1]:%Y-%m-%d}" if on else "stats for all time"
        threading.Thread(target=work, daemon=True).start()
        self.start_poll()

    # --------------------------------------------------------- web view --
    def toggle_web(self):
        """Web view checkbox: the tray watcher serves your stats page on your home network."""
        on = self.web_on.get()
        self.cfg["web_enabled"] = on
        if on and not self.cfg.get("web_token"):
            import sc_web
            self.cfg["web_token"] = sc_web.new_token()
        S.save_config(self.cfg)
        if on:
            self.write_web_page()
            if MANAGE_WATCHER and not S.watcher_running():
                threading.Thread(target=S.start_watcher, daemon=True).start()  # it serves the page
        S.tell_watcher_settings_changed()
        self.web_out_box.state(["!disabled"] if on else ["disabled"])
        self.show_web_link(check=on)

    def toggle_outside(self):
        """Outside home network: the watcher asks the router (UPnP) to forward the web view port to this PC."""
        on = self.web_out.get()
        if on and not messagebox.askyesno(
                "Allow outside your home network?",
                f"Your router will be asked to open port {self.cfg.get('web_port', 8765)} to this PC, so the web "
                "view link works from anywhere (mobile data, a friend's house).\n\n"
                "Only someone with the full link can see the page, and it only shows your stats, but the "
                "connection isn't encrypted. Untick this to close the port again.\n\nContinue?", parent=self):
            self.web_out.set(False)
            return
        self.cfg["web_outside"] = on
        S.save_config(self.cfg)
        S.tell_watcher_settings_changed()
        self.show_web_link(check=True)

    def write_web_page(self):
        if not (WEB_VIEW and self.cfg.get("web_enabled") and self.data):
            return
        data, handle, n = self.data, self.cfg.get("handle", ""), self.n_files
        threading.Thread(target=lambda: S.write_web_page(data, handle, n, dict(self.cfg)), daemon=True).start()

    def web_link(self):
        import sc_web
        return sc_web.links(self.cfg)[0]

    def show_web_link(self, check=False, tries=0):
        """Footer: the link to the web view (click to copy), or nothing when it's off."""
        if self.web_check_id:
            self.after_cancel(self.web_check_id)
            self.web_check_id = None
        import sc_web
        if not self.cfg.get("web_enabled"):
            self.web_label.config(text="", foreground=MUTED)
            self.web_open.pack_forget()
            self.out_label.pack_forget()
            return
        link = self.web_link()
        self.web_label.config(text=f"Web view (home Wi-Fi): {link}  (click to copy)", foreground=MUTED)
        self.web_open.pack(side="left", padx=(px(10), 0))
        outside_pending = False
        if self.cfg.get("web_outside"):
            out, problem = sc_web.outside_link(self.cfg)
            if out:
                self.out_label.config(text=f"Outside: {out}  (click to copy)", foreground=GOOD)
            elif problem:
                self.out_label.config(text=f"Outside: {problem}", foreground=BAD)
            else:
                outside_pending = True
                self.out_label.config(text="Outside: asking your router to open the port…", foreground=MUTED)
            self.out_label.pack(side="left", padx=(px(18), 0))
        else:
            self.out_label.pack_forget()
        if check:  # confirm the watcher is serving it (it may take a moment to start)
            def work():
                ok = sc_web.reachable(self.cfg)
                self.after(0, lambda: self.web_checked(ok, tries, outside_pending))
            threading.Thread(target=work, daemon=True).start()

    def web_checked(self, ok, tries, outside_pending=False):
        if not self.cfg.get("web_enabled"):
            return
        if ok:
            self.web_label.config(foreground=GOOD)
            self.set_status("✔ Web view on: open the link at the bottom on your phone. "
                            "If Windows asks, allow SC Stats on private networks.", GOOD)
        if (not ok or outside_pending) and tries < 20:
            self.web_check_id = self.after(1500, lambda: self.show_web_link(check=True, tries=tries + 1))
        elif not ok:
            self.web_label.config(foreground=BAD)
            self.set_status(f"Web view isn't answering: is the tray icon running, or is port "
                            f"{self.cfg.get('web_port', 8765)} used by another program?", BAD)

    def copy_web_link(self, outside=False):
        if not self.cfg.get("web_enabled"):
            return
        import sc_web
        link = sc_web.outside_link(self.cfg)[0] if outside else self.web_link()
        if not link:
            return
        self.clipboard_clear()
        self.clipboard_append(link)
        self.set_status(f"✔ {'Outside' if outside else 'Home Wi-Fi'} web view link copied", GOOD)

    def open_web_link(self):
        import webbrowser
        webbrowser.open(self.web_link())

    def set_format(self):
        fmt = "data" if self.out_fmt.get() == FORMATS[1] else "excel"
        self.cfg.update(output_format=fmt, handle=self.handle.get().strip() or self.cfg.get("handle", ""))
        S.save_config(self.cfg)
        files = [os.path.basename(S.data_file_path(self.cfg))]
        if fmt == "excel":
            files.append(os.path.basename(S.spreadsheet_path(self.cfg)))
        self.set_status(f"✔ Saves {' + '.join(files)} next to the app", GOOD)

    def toggle_auto(self):
        if self.auto.get():
            self.cfg.update(folder=self.folder.get().strip(), handle=self.handle.get().strip())
            S.save_config(self.cfg)
            S.install_autorun()
            self.set_status("✔ Auto-update on", GOOD)
        else:
            S.remove_autorun()
            self.set_status("Auto-update off (tray icon stays; right-click it to Exit)")

    def sync_auto(self, event=None):
        if event is None or event.widget is self:
            on = S.auto_update_on()
            if on != self.auto.get():
                self.auto.set(on)


def run():
    try:  # real pixels on every screen, so placement and text are right on multi-monitor setups
        import ctypes
        ctypes.windll.shcore.SetProcessDpiAwareness(2)
    except Exception:
        pass
    from sc_watcher import show_existing_window
    k = S._k32()
    lock = k.CreateMutexW(None, False, "Local\\SCStatsWindow")  # one window, even if started twice at once
    first = bool(lock) and ctypes.get_last_error() != 183
    if not first:  # another copy owns the window (it may still be opening): bring it forward instead
        end = time.time() + 30
        while not show_existing_window() and time.time() < end:
            time.sleep(0.25)
    if not first or show_existing_window():
        if MANAGE_WATCHER:
            S.ensure_watcher()  # and make sure exactly one tray watcher runs
        return
    App().mainloop()


if __name__ == "__main__":
    run()
