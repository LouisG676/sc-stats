# SC Stats (Rust)

The combined native build of SC Stats — one `SCStats.exe` with the best of both
implementations: the Python app's full feature set (below) on a native Rust core
that parses logs in parallel and idles at near-zero CPU. It reads the same
`sc_stats_config.json` and append-only `sc_stats_data.scstats` data file as the
Python app, so settings and history carry over.

## Why

The Python build is fine, but a native binary is lighter: no interpreter, a smaller
tray watcher, and faster log parsing. The price is a second codebase to maintain,
which is why both builds exist side by side.

## What's in it

- The same stats as the Python app: Overview, Sessions, Daily, Deaths, Ships
  Destroyed, Contracts, Ships Used, aUEC per wipe, aUEC Log, Players Met, Quantum
  Travel, Shopping, Cargo Trading and Raw Data — sortable, searchable, wipe-scoped.
- **Live tab**: the game's local telemetry feed funneled into one screen — wallet
  balance (with the change since the app was opened), actor/vitals, ship hull,
  shields, power and flight data, weapons, tracked contract, event feed and game
  stats. Works while Star Citizen is open; only reads `127.0.0.1:50051`.
  If telemetry is off in `USER.cfg`, a **Switch on telemetry** button adds the lines
  (backing the file up first) — restart the game afterwards.
- Tray watcher (`--watch`): updates the data file (and spreadsheet) when Star
  Citizen closes, at idle priority on a coalesced 15-second timer, with the same
  "SC Stats updated" popup as the Python app.
- Web view: serve your stats page to your phone/LAN (off by default, token link),
  with optional UPnP port forwarding for outside access — served by the watcher
  while the window is closed.
- Self-update: checks GitHub at most once a day (click the version label to check
  now), downloads, verifies (size + SHA-256), swaps in and restarts.
- Excel export in the same layout as the Python app.
- Zoom control (50–300%), per-monitor DPI scaling, and the window opens centred
  on whichever screen the mouse is on (like the Python app), rescaling when dragged
  to a screen with different scaling.

## Remaining cosmetic differences

- The Raw Data view is a tab here instead of a separate window.
- The title-bar icon is egui's default rather than the app icon.
- The footer's web link doesn't turn green when the watcher confirms serving.

## Building

Needs Rust (`rustup`, MSVC target) and the Visual Studio C++ build tools for the
linker:

```
cargo build --release
:: -> target\release\SCStatsRust.exe  (~8 MB)
```

Put the exe in its own folder (or next to the Python exe); its settings and data
file are created next to it on first run.

Modes: no arguments opens the window, `--watch` runs the tray watcher,
`--update` rebuilds the data file/spreadsheet once and exits,
`--dump <LIVE folder> <handle>` prints the stats as JSON (used to check the Rust
numbers match the Python app).

## Telemetry notes

The Live tab reads Star Citizen's own telemetry service
(`/sc.game.telemetry.v1.GameTelemetryService/TelemetryStream` on
`127.0.0.1:50051`), enabled by the `grpc.client.server.*` and
`server.game.telemetry.enabled` lines in `USER.cfg`. The wire format was worked
out from the telemetry schema shipped with another fan-made dashboard
(Spooner Systems); the client and decoder here are original code. Unofficial and
fan-made, like the Python app — not affiliated with Cloud Imperium.
