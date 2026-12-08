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
mod update;
mod watcher;
mod web;
mod xlsx;

fn run_update() -> i32 {
    let cfg = config::load_config();
    if config::get_str(&cfg, "folder").is_empty() || config::get_str(&cfg, "handle").is_empty() {
        return 0;
    }
    let auto = config::get_bool(&cfg, "auto_update");
    match run_update_inner(&cfg, auto) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{e}");
            if auto {
                crate::platform::popup("SC Stats - error", &format!("Couldn't update your stats:\n{e}"));
            }
            1
        }
    }
}

fn run_update_inner(cfg: &config::Cfg, auto: bool) -> Result<(), String> {
    let folder = std::path::PathBuf::from(config::get_str(cfg, "folder"));
    let handle = config::get_str(cfg, "handle");
    let (sessions, history, n) = datafile::load_sessions(&folder, cfg)?;
    let mut all = sessions.clone();
    all.extend(history.iter().cloned());
    let data = analyse::analyse(&all, &handle, &analyse::wipe_resets(cfg));
    let dpath = config::data_file_path(cfg);
    let game_running = platform::find_game_pid().is_some();
    let added = datafile::append_datafile(&sessions, &dpath, game_running)?;
    println!("data file: +{added} session(s) -> {}", dpath.display());
    let mut outs = vec![dpath];
    if config::get_str(cfg, "output_format") != "data" {
        let out = config::spreadsheet_path(cfg);
        match save_with_fallback(&data, &handle, &out, n) {
            Ok(p) => {
                println!("spreadsheet: {}", p.display());
                outs.push(p);
            }
            Err(e) => eprintln!("spreadsheet: {e}"),
        }
    }
    if config::get_bool(cfg, "web_enabled") {
        web::write_page(&data, &handle, n);
    }
    // An open window refreshes itself (same named event the Python app uses).
    platform::signal_event("Local\\SCStatsNewData");
    if auto {
        let text = summary_text(&data, n, &outs, added);
        if platform::ask_yes_no("SC Stats updated", &format!("{text}\n\nOpen SC Stats now?")) {
            platform::spawn_detached_flags(&[], 0x8);
        }
    }
    offer_app_update(cfg);
    Ok(())
}

fn size_text(path: &std::path::Path) -> String {
    match std::fs::metadata(path) {
        Ok(m) => {
            let b = m.len();
            if b < 1048576 {
                format!(" ({:.0} KB)", b as f64 / 1024.0)
            } else {
                format!(" ({:.1} MB)", b as f64 / 1048576.0)
            }
        }
        Err(_) => String::new(),
    }
}

fn summary_text(data: &analyse::Data, n_files: usize, outs: &[std::path::PathBuf], added: usize) -> String {
    let new = format!("\n{added} new session{} added to the data file.", if added == 1 { "" } else { "s" });
    let saved = outs.iter()
        .map(|o| format!("{}{}", o.display(), size_text(o)))
        .collect::<Vec<_>>()
        .join("\n");
    format!("Read {n_files} log file(s).\n\nHours: {:.1}   Sessions: {}\nDeaths: {}   Ships lost: {}\nContracts completed: {}\n{new}\nSaved:\n{saved}",
        data.tot_f("hours"), data.tot_i("sessions"), data.tot_i("deaths"),
        data.tot_i("ships_lost"), data.tot_i("contracts_complete"))
}

/// After the logs are processed: offer a newer release from GitHub (at most once a
/// day). An open window does its own check, so this only runs when none is open.
fn offer_app_update(cfg: &config::Cfg) {
    if cfg!(debug_assertions) {
        return;
    }
    if platform::mutex_exists("Local\\SCStatsRustWindow") {
        return;
    }
    let mut cfg2 = cfg.clone();
    let Some(rel) = update::check(&mut cfg2, false) else { return };
    let _ = config::save_config(&cfg2);
    let yes = platform::ask_yes_no("SC Stats update",
        &format!("SC Stats {} is available (you have v{}).\n\nDownload and install it now? SC Stats opens when it's done.",
                 rel.tag, env!("CARGO_PKG_VERSION")));
    if yes {
        match update::download(&rel, |_| {}) {
            Ok(path) => {
                update::apply_update(&path);
                std::process::exit(0);
            }
            Err(e) => platform::popup("SC Stats - update failed", &format!("Couldn't download the update:\n{e}")),
        }
    }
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
    } else if args.iter().any(|a| a == "--check-update") {
        match update::latest_release() {
            Some(rel) => {
                println!("latest {} (current v{}) newer={} exe_url={:?} size={} digest={:?}",
                    rel.tag, env!("CARGO_PKG_VERSION"), update::is_newer(&rel.tag),
                    rel.exe_url, rel.size, rel.digest);
                0
            }
            None => {
                println!("could not reach GitHub");
                1
            }
        }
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
