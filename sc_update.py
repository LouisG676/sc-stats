"""Checks GitHub for a newer SC Stats release and installs it (standard library only).

The check runs at most once a day, when the window opens, plus whenever the version label is clicked.
"""
import json
import os
import subprocess
import sys
import tempfile
import urllib.request
from datetime import date

from sc_watcher import APP_DIR, FROZEN, VERSION

REPO = "LouisG676/sc-stats"
API = f"https://api.github.com/repos/{REPO}/releases/latest"
PAGE = f"https://github.com/{REPO}/releases/latest"
ASSET = "SCStats.exe"
TOKEN_ENV = "SCSTATS_GITHUB_TOKEN"  # optional, only needed while the repository is private


def _ver(tag):
    try:
        return tuple(int(x) for x in tag.lstrip("vV").split("."))
    except ValueError:
        return ()


def _request(url, accept="application/vnd.github+json"):
    req = urllib.request.Request(url, headers={"Accept": accept, "User-Agent": "SC-Stats-updater"})
    tok = os.environ.get(TOKEN_ENV)
    if tok:
        req.add_header("Authorization", f"Bearer {tok}")
    return urllib.request.urlopen(req, timeout=15)


def latest_release():
    """{'tag', 'page', 'exe_url', 'size', 'notes'} of the newest release, or None when offline."""
    try:
        with _request(API) as r:
            rel = json.load(r)
    except Exception:
        return None
    exe = next((a for a in rel.get("assets", []) if a.get("name") == ASSET), None)
    return {"tag": rel.get("tag_name", ""), "page": rel.get("html_url", PAGE), "notes": rel.get("body") or "",
            "exe_url": (exe["url"] if os.environ.get(TOKEN_ENV) else exe["browser_download_url"]) if exe else None,
            "size": exe.get("size", 0) if exe else 0}


def is_newer(tag, current=None):
    return _ver(tag) > _ver(current or VERSION)


def check(cfg_load, cfg_save, force=False):
    """The newer release, or None. Without force it asks GitHub at most once a day."""
    cfg = cfg_load()
    today = date.today().isoformat()
    if not force and (not cfg.get("check_updates", True) or cfg.get("last_update_check") == today):
        return None
    rel = latest_release()
    if rel is not None:
        cfg_save({"last_update_check": today})
    return rel if rel and is_newer(rel["tag"]) else None


def download(rel, progress=None):
    """Download the new exe next to the app; returns its path. Verifies size and that it is an exe."""
    dest = os.path.join(APP_DIR, "SCStats.update.exe")
    part = dest + ".part"
    with _request(rel["exe_url"], "application/octet-stream") as r, open(part, "wb") as f:
        total, got = rel.get("size") or int(r.headers.get("Content-Length") or 0), 0
        while True:
            chunk = r.read(1 << 16)
            if not chunk:
                break
            f.write(chunk)
            got += len(chunk)
            if progress and total:
                progress(got / total)
    with open(part, "rb") as f:
        ok = f.read(2) == b"MZ"
    if not ok or (rel.get("size") and os.path.getsize(part) != rel["size"]):
        os.remove(part)
        raise ValueError("the download was incomplete")
    os.replace(part, dest)
    return dest


SWAP_SCRIPT = r"""@echo off
set n=0
:retry
ping -n 2 127.0.0.1 >nul
move /y "{new}" "{exe}" >nul 2>&1
if not errorlevel 1 goto ok
set /a n+=1
if %n% lss 60 goto retry
del "{new}" >nul 2>&1
:ok
rem the new exe must unpack its own files, not look for this old copy's (already deleted) temp folder
set PYINSTALLER_RESET_ENVIRONMENT=1
set _MEIPASS2=
set _PYI_APPLICATION_HOME_DIR=
set _PYI_ARCHIVE_FILE=
set _PYI_PARENT_PROCESS_LEVEL=
set _PYI_SPLASH_IPC=
start "" "{exe}"
(goto) 2>nul & del "%~f0"
"""


def apply_update(new_exe, exe=None):
    """Close the tray watcher, then swap in the new exe once this program has exited and start it.
    The caller must exit right after this returns."""
    import ctypes
    u = ctypes.windll.user32
    u.FindWindowW.restype = ctypes.c_void_p
    h = u.FindWindowW("SCStatsWatcherWindow", None)
    if h:
        u.PostMessageW(ctypes.c_void_p(h), 0x0010, 0, 0)  # WM_CLOSE; the new version restarts it
    exe = exe or sys.executable
    script = os.path.join(tempfile.gettempdir(), "scstats_update.cmd")
    with open(script, "w", encoding="ascii", errors="replace") as f:
        f.write(SWAP_SCRIPT.format(new=new_exe, exe=exe))
    subprocess.Popen(["cmd", "/c", script], close_fds=True, cwd=os.path.dirname(exe),
                     creationflags=0x08000000 | 0x00000200)  # CREATE_NO_WINDOW | NEW_PROCESS_GROUP


def can_self_update():
    return FROZEN
