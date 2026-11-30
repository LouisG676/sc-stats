"""Entry point for SCStats.exe.

SCStats.exe            the stats window
SCStats.exe --watch    the tray watcher (loads only the small watcher code, so it stays light)
SCStats.exe --update   rebuild the spreadsheet (started by the watcher after Star Citizen closes)
"""
import sys

if __name__ == "__main__":
    if "--watch" in sys.argv:
        import sc_watcher
        sc_watcher.main()
    else:
        import sc_stats
        sc_stats.main()
