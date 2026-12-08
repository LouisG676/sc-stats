# SC Stats

> **Note:** This app was made using [Claude](https://claude.ai), Anthropic's AI assistant. It is intended for use between my Star Citizen org mates.

A small Windows app that reads your Star Citizen `Game.log` and `logbackups` and turns them into stats tables. It can also run as a tray watcher that updates the stats each time the game closes.

Everything runs locally. Nothing is uploaded anywhere. The optional [web view](#web-view), off by default, is served from your own PC.

![The SC Stats window, Overview tab](docs/images/overview.png)

<sub>Screenshots use real stats with personal details replaced: player names are shown as Pilot_NN, and the folder is an example.</sub>

## Download

Get **SCStats.exe** from the [latest release](../../releases/latest). You don't need to install anything.

Put the exe in its own folder. Its settings, data file and spreadsheet are saved next to it.

## First run

1. Open `SCStats.exe`.
2. Pick your Star Citizen `LIVE` folder, the one that holds `Game.log` and `logbackups`. You can use **Browse**, or **Auto-find** to search for it.
   - Auto-find first checks the running game, the RSI Launcher logs and the usual install folders.
   - Then it scans 3 folders deep, and goes deeper only if that finds nothing.
   - It never searches Windows or other system folders.
3. Enter your in-game handle.
4. Press **Load**.

Your folder and handle are kept in `sc_stats_config.json` next to the exe. They are never stored in the program itself.

## What you get

| Tab | Contents |
|---|---|
| Summary | Totals across all sessions |
| Sessions | Per-session play time, deaths and events |
| Deaths | When and how you died, and who killed you |
| Vehicles | Ships destroyed near you |
| Contracts | Missions accepted, completed and failed |
| Players Met | Every player seen, the number of sessions you met them in, and the first and last time |
| Quantum Travel | Jumps and destinations |
| … | Plus injuries, shops and other events |

Every table can be sorted by clicking a column heading and filtered with the **Search** box.

![Sessions tab](docs/images/sessions.png)

![Players Met tab, with player names replaced](docs/images/players.png)

### aUEC per wipe

The **aUEC** tab totals your money per wipe. **aUEC Log** lists every money event behind those totals.

| Column | Where it comes from in the logs |
|---|---|
| Transfers In | "Player wants to send you N UEC" requests |
| Cargo Sales | Commodity sell requests |
| Shop Spend | Successful shop purchases |
| Cargo Bought | Commodity buy requests |
| Net aUEC | Transfers In + Cargo Sales − Shop Spend − Cargo Bought |

![aUEC tab: one row per wipe](docs/images/auec.png)

The game doesn't write mission payouts or your wallet balance to the log, so these are totals of logged events, not your balance. (The live balance below comes from the game's telemetry feed instead.)

Wipes aren't in the logs either, so you set them in the **Wipe date** box in the top bar. It starts at the last wipe, **2026-05-13**.
- With **Wipe date** ticked, **all stats restart at the latest wipe date**: Overview, Sessions, Daily, Deaths, Ships, Contracts, Quantum Travel, Shopping, Cargo and Raw Data. The exceptions are **Players Met**, **aUEC** and **aUEC Log**, which cover all time; the aUEC tab compares wipes. Every tab shows which range it covers, either "since wipe …" or "all time", and the Overview spells it out.
- Enter several dates separated by commas, such as `2026-05-13, 2026-12-01`, to get one row per wipe. The latest date counts as the current wipe.
- Press Enter in the box to apply. Untick **Wipe date** for all-time totals.

### Live aUEC balance

If the game's telemetry feed is switched on, SC Stats shows your true wallet balance live in the bottom bar (and on the Overview) while Star Citizen is open, with the change since SC Stats was opened. Unlike the aUEC tab above, this includes mission payouts, which never appear in Game.log.

- If the feed is off, a **Switch on telemetry** button appears next to the balance. Pressing it (with the game closed) adds the feed lines to `USER.cfg`, backing the old file up as `USER.cfg.before-scstats-…` first. Restart Star Citizen to take effect.
- Only the balance is read. The connection is to the game on your own PC (`127.0.0.1:50051`) and nothing leaves the machine. It works only while the SC Stats window is open.

**Raw Data** opens a filterable view of every logged event.

Kills are not in the game's log in the current game version, so they can't be counted.

## Top bar

- **Zoom** goes from 50 to 300%. You can also use Ctrl + mouse wheel, Ctrl +/−, or Ctrl 0 to reset.
- The window scales to each monitor's resolution and Windows display scaling. It opens centred on the current screen.
- **Auto-update**: after the game closes, the tray watcher refreshes the data file. When auto-update is on, it also refreshes the spreadsheet and shows a popup.
- **Run on Windows startup** starts the tray watcher with Windows.
- **Save** offers two choices:
  - *Data file + Excel* also writes `SC_Stats_<handle>.xlsx` next to the app.
  - *Data file only* writes just the data file.

## Web view

See your stats on your phone or another computer. It's **off by default**: nothing is served until you tick the box.

<img src="docs/images/web_view_phone.png" alt="The web view on a phone" width="300">

1. Tick **Web view** in the top bar.
2. The link appears at the bottom of the window. Click it to copy it, or click **Open**. The tray menu also has **Open web view**.
3. The first time, Windows asks whether SC Stats may use the network. Click **Allow**; private networks are enough.
4. Open the link on a device on the same Wi-Fi.

The page has the Overview and every tab, with sorting and a filter box, and fits phone screens. It updates whenever SC Stats loads your logs or the tray watcher updates after a game. Reload the page to see the latest.

The tray watcher serves the page, so it works while the SC Stats window is closed. When Web view is off, nothing is served.

**Privacy:** only the exact link works; every other address on the port gets "not found". The link contains a random 12-character key, not your handle or anything personal. Don't share it with anyone you don't want seeing your stats.

### Outside your home network

Tick **Outside home network** as well to open the page from anywhere, such as on mobile data. SC Stats asks first, then:
- asks your router through **UPnP** to forward port **8765** to your PC, and renews that every hour
- shows a second link with your internet address at the bottom of the window
- removes the forward when you untick the box or exit the tray icon

Things to know:
- **UPnP must be on** in your router. If it's off, the window says so. You can turn it on, or forward TCP port 8765 to your PC by hand.
- **Some providers share one internet address between customers (CGNAT).** Then nothing from outside can reach your PC, and the window tells you. Use [Tailscale](https://tailscale.com) instead: install it on your PC and phone, then open the home link using your PC's Tailscale address.
- **Test the outside link on mobile data, not your Wi-Fi.** Many routers don't let devices at home use the home's own internet address.
- **The connection isn't encrypted.** Anyone with the link can see your stats, nothing else.
- If you clicked **Cancel** on the Windows network prompt, Windows blocks SC Stats. To fix it, go to *Windows Security → Firewall & network protection → Allow an app through firewall*, find SCStats, and tick **Private**.

## Tray watcher

Opening the exe also starts a tray watcher. You'll find it under the hidden icons (^) in the taskbar. It is built to use as little CPU as possible:
- It checks every 15 seconds whether `StarCitizen.exe` is running.
- It runs at idle priority.
- It processes the logs only after the game closes.

Its menu has **Open SC Stats**, **Update now**, an **Auto-update** toggle, **Open web view** (when Web view is on) and **Exit**.

If SC Stats is already open, opening it again focuses and refreshes that window instead of opening a second one.

## App updates

SC Stats checks GitHub for a newer release, at most once a day:
- **In the window:** after your logs have finished loading.
- **After a game session:** once the tray watcher's update has processed the logs, if no window is open.

If a newer version exists, SC Stats asks first. It then downloads the new `SCStats.exe`, checks it, swaps it in once the app has closed, and starts it again. Your settings and data are kept.

Click the version number in the bottom-right corner to check right away.

Running from source, it only offers to open the download page.

## Data file

`sc_stats_data.scstats` keeps every finished session, so your history survives after the game deletes old logs.
- **Append-only:** new sessions are added to the end, and existing data is never rewritten.
- **Compact:** sessions are stored as LZMA-compressed columns, usually a few KB in total.
- **Kept in order:** the live `Game.log` is skipped while the game is running.

## Running from source

Requires Python 3.10+ on Windows and `openpyxl`.

```
pip install openpyxl
python sc_launcher.py            # the app
python sc_launcher.py --watch    # the tray watcher only
python sc_launcher.py --update   # update once, then exit
```

`Run SC Stats.bat` starts the app without a console window.

## Building the exe

```
pip install pyinstaller openpyxl
python -m PyInstaller --onefile --noconsole --name SCStats --icon sc_stats.ico --add-data "sc_stats.ico;." --hidden-import sc_stats_gui --hidden-import sc_watcher --hidden-import sc_update --hidden-import sc_web sc_launcher.py
```

The exe is written to `dist\`. No logs, configs or data files are bundled.

## Files

| File | Purpose |
|---|---|
| `sc_launcher.py` | Exe entry point that routes `--watch`, `--update` and the GUI |
| `sc_stats.py` | Log parsing, analysis, config, data file, spreadsheet and auto-find |
| `sc_stats_gui.py` | The tkinter GUI |
| `sc_update.py` | Checks GitHub releases and installs updates |
| `sc_watcher.py` | Tray watcher: lightweight, standard library only |
| `sc_web.py` | Web view: builds the page, serves it, and opens the router port for outside access |
| `sc_telemetry.py` | Live aUEC balance from the game's local telemetry feed (standard library only) |
| `docs/images/` | README screenshots |
| `sc_stats.ico` | App icon |
| `rust/` | Combined native Rust build of the app (see `rust/README.md`) |

## Rust build (one combined exe)

`rust/` builds the combined `SCStats.exe`: the performance-critical parts
(parsing, telemetry, watcher, web server, updater) are native Rust, with every
feature from this Python app — same tabs plus the **Live** telemetry tab, web
view, self-update, tray popup, and the same config/data files. It is lighter (no
Python interpreter, ~8 MB, parallel log parsing) and its UI mirrors this app.
The Python sources remain in the repo as the other implementation. See
[`rust/README.md`](rust/README.md) for building it.
