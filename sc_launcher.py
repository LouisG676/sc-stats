"""Entry point for SCStats.exe.

SCStats.exe            the stats window
SCStats.exe --watch    the tray watcher (loads only the small watcher code, so it stays light)
SCStats.exe --update   rebuild the spreadsheet (started by the watcher after Star Citizen closes)
"""
import os
import sys

if getattr(sys, "frozen", False):
    # Every copy this exe starts (tray watcher, after-game update, window, restart after an app update)
    # must unpack its own files. Otherwise it reuses this copy's temp folder, which is deleted when this
    # copy exits -> "Failed to load Python DLL ... python3xx.dll".
    os.environ["PYINSTALLER_RESET_ENVIRONMENT"] = "1"

if __name__ == "__main__":
    if "--watch" in sys.argv:
        import sc_watcher
        sc_watcher.main()
    else:
        import sc_stats
        sc_stats.main()
