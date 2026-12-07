//! SC Stats (Rust): a separate native build of the app — use either this or the Python
//! SCStats.exe. They share the config file and data file format, so both can live in
//! the same folder and pick up where the other left off.
//!
//!   SCStatsRust.exe            the stats window (with the Live telemetry tab)
//!   SCStatsRust.exe --watch    tray watcher: update after Star Citizen closes
//!   SCStatsRust.exe --update   rebuild data file (+ spreadsheet), then exit
//!   SCStatsRust.exe --dump <LIVE folder> <handle>   print stats JSON (for checks)

mod analyse;
mod config;
mod datafile;
mod gui;
mod parser;
mod platform;
mod telemetry;
mod watcher;
mod xlsx;

fn run_update() -> i32 {
    let cfg = config::load_config();
    let folder = std::path::PathBuf::from(config::get_str(&cfg, "folder"));
    let handle = config::get_str(&cfg, "handle");
    let (sessions, history, n) = match datafile::load_sessions(&folder, &cfg) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let mut all = sessions.clone();
    all.extend(history.iter().cloned());
    let data = analyse::analyse(&all, &handle, &analyse::wipe_resets(&cfg));
    let dpath = config::data_file_path(&cfg);
    let game_running = platform::find_game_pid().is_some();
    match datafile::append_datafile(&sessions, &dpath, game_running) {
        Ok(added) => println!("data file: +{added} session(s) -> {}", dpath.display()),
        Err(e) => {
            eprintln!("data file: {e}");
            return 1;
        }
    }
    if config::get_str(&cfg, "output_format") != "data" {
        let out = config::spreadsheet_path(&cfg);
        match save_with_fallback(&data, &handle, &out, n) {
            Ok(p) => println!("spreadsheet: {}", p.display()),
            Err(e) => eprintln!("spreadsheet: {e}"),
        }
    }
    0
}

fn save_with_fallback(data: &analyse::Data, handle: &str, out: &std::path::Path, n: usize) -> Result<std::path::PathBuf, String> {
    match xlsx::save_workbook(data, handle, out, n) {
        Ok(()) => Ok(out.to_path_buf()),
        Err(_) => {
            // Probably open in Excel: write a timestamped copy, like the Python app.
            let stamp = chrono::Local::now().format("%Y%m%d_%H%M%S");
            let stem = out.file_stem().unwrap_or_default().to_string_lossy();
            let alt = out.with_file_name(format!("{stem}_{stamp}.xlsx"));
            xlsx::save_workbook(data, handle, &alt, n)?;
            Ok(alt)
        }
    }
}

fn run_dump(folder: &std::path::Path, handle: &str) -> i32 {
    let cfg = config::load_config();
    let (sessions, history, n) = match datafile::load_sessions(folder, &cfg) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let mut all = sessions.clone();
    all.extend(history.iter().cloned());
    let data = analyse::analyse(&all, handle, &analyse::wipe_resets(&cfg));
    let summary: Vec<serde_json::Value> = analyse::summary_rows(&data)
        .iter().map(|(name, v)| serde_json::json!([name, v.fmt()])).collect();
    let tables: serde_json::Map<String, serde_json::Value> = analyse::table_defs(&data)
        .iter().map(|t| (t.title.clone(), serde_json::json!(t.rows.len()))).collect();
    let out = serde_json::json!({
        "logs": n,
        "history_sessions": history.len(),
        "summary": summary,
        "table_rows": tables,
        "players_met": data.players.len(),
        "raw_events": data.raw.len(),
        "auec_periods": data.auec_periods.iter().map(|r| r.iter().map(|c| c.fmt()).collect::<Vec<_>>()).collect::<Vec<_>>(),
    });
    println!("{}", serde_json::to_string_pretty(&out).unwrap());
    0
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let code = if args.iter().any(|a| a == "--watch") {
        watcher::run()
    } else if args.iter().any(|a| a == "--update") {
        run_update()
    } else if args.iter().any(|a| a == "--live-test") {
        // --live-test [seconds] [folder]: stream telemetry and print state per second.
        let at = args.iter().position(|a| a == "--live-test").unwrap_or(0);
        let secs: u64 = args.get(at + 1).and_then(|s| s.parse().ok()).unwrap_or(10);
        let folder = args.get(at + 2).cloned().unwrap_or_else(|| config::get_str(&config::load_config(), "folder"));
        let shared_folder = std::sync::Arc::new(std::sync::Mutex::new(folder));
        let supplier = shared_folder.clone();
        let (state, mut client) = telemetry::LiveClient::start(move || supplier.lock().unwrap().clone());
        for i in 0..secs {
            std::thread::sleep(std::time::Duration::from_secs(1));
            let st = state.lock().unwrap().clone();
            println!("[{i}s] status={} balance={:?} frames={} ship={:?} mode={:?}",
                st.status, st.balance, st.frames, st.ship_class, st.operator_mode);
        }
        client.stop();
        let st = state.lock().unwrap().clone();
        println!("FINAL status={} balance={:?} frames={} player={:?} ship={:?} health={:?} loc={:?}",
            st.status, st.balance, st.frames, st.player_name, st.ship_class, st.ship_health,
            st.location_path.join(" › "));
        0
    } else if args.iter().any(|a| a == "--dump") {
        let pos: Vec<&String> = args.iter().filter(|a| !a.starts_with("--")).collect();
        // args[0] is the exe; --dump consumes the next two positionals.
        let dump_at = args.iter().position(|a| a == "--dump").unwrap_or(0);
        let folder = args.get(dump_at + 1).cloned().unwrap_or_else(|| pos.get(1).map(|s| s.to_string()).unwrap_or_default());
        let handle = args.get(dump_at + 2).cloned().unwrap_or_default();
        run_dump(std::path::Path::new(&folder), &handle)
    } else {
        gui::run()
    };
    std::process::exit(code);
}
