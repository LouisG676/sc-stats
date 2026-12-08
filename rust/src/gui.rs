//! The window, visually matched to the Python app: same colours, Segoe UI type,
//! header + settings bar + footer, notebook tabs, Treeview-style tables, uniform
//! overview cards, side-panel extras. The Live tab (telemetry) has no Python
//! counterpart beyond the balance chip, so it borrows the same palette/cards.
//! All heavy work (parsing logs, telemetry) runs on background threads.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui;
use egui::{Color32, FontFamily, RichText, Stroke, Vec2};
use egui_extras::{Column, TableBuilder};

use crate::analyse::{fmt_int, scope_text, summary_rows, tab_scope, table_refs, table_titles, wipe_resets, Cell, Data, NOTE_TEXT};
use crate::config::{self, Cfg};
use crate::parser::Session;
use crate::telemetry::{LiveClient, LiveState, SharedState};

// The Python app's palette (sc_stats_gui.py).
pub const BG: Color32 = Color32::from_rgb(0x0E, 0x13, 0x1B);
pub const PANEL: Color32 = Color32::from_rgb(0x15, 0x1C, 0x28);
pub const CARD: Color32 = Color32::from_rgb(0x1B, 0x24, 0x33);
pub const ROW_ALT: Color32 = Color32::from_rgb(0x18, 0x20, 0x2D);
pub const BORDER: Color32 = Color32::from_rgb(0x26, 0x32, 0x4A);
pub const ACCENT: Color32 = Color32::from_rgb(0x3F, 0xA9, 0xF5);
pub const ACCENT_DARK: Color32 = Color32::from_rgb(0x2B, 0x86, 0xC9);
pub const TEXT: Color32 = Color32::from_rgb(0xE6, 0xED, 0xF5);
pub const MUTED: Color32 = Color32::from_rgb(0x8B, 0x98, 0xAB);
pub const GOOD: Color32 = Color32::from_rgb(0x4C, 0xC3, 0x8A);
pub const BAD: Color32 = Color32::from_rgb(0xEF, 0x6B, 0x6B);
const DARK_TEXT: Color32 = Color32::from_rgb(0x06, 0x12, 0x1F); // on the Accent button

fn sb(s: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(s.into())
        .font(egui::FontId::new(size, FontFamily::Name("segoe-sb".into())))
        .color(color)
}

fn txt(s: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(s.into()).size(size).color(color)
}

enum LoadMsg {
    Progress(usize, usize),
    UpdateChecked { fetched: bool, release: Option<crate::update::Release> },
    UpdateProgress(f32),
    UpdateDownloaded(Result<PathBuf, String>),
    Loaded {
        data: Data,
        sessions: Arc<Vec<Session>>,
        n_files: usize,
        history: usize,
        handle: String,
    },
    Found(Option<PathBuf>),
}

struct App {
    cfg: Cfg,
    folder: String,
    folder_shared: Arc<Mutex<String>>,
    handle: String,
    wipe_on: bool,
    wipe_dates: String,
    auto_update: bool,
    startup: bool,
    output_format: String,
    web_on: bool,
    web_out: bool,
    base_ppp: f32,
    zoom: f64,
    data: Option<Data>,
    sessions: Option<Arc<Vec<Session>>>,
    n_files: usize,
    history_sessions: usize,
    status: String,
    status_good: Option<bool>,
    loading: bool,
    finding: bool,
    progress: Option<(usize, usize)>,
    load_rx: Option<std::sync::mpsc::Receiver<LoadMsg>>,
    tab: usize,
    searches: HashMap<String, String>,
    sorts: HashMap<String, (usize, bool)>,
    raw_kind: String,
    raw_selected: Option<usize>,
    live: SharedState,
    _live_client: Option<LiveClient>,
    live_baseline: Option<i64>,
    ctx: egui::Context,
    last_live_sig: (String, Option<i64>),
    tab_state: Arc<std::sync::atomic::AtomicU8>,
    live_history: Vec<(chrono::NaiveDateTime, i64)>,
    last_saved_balance: Option<i64>,
    last_live_save: Option<std::time::Instant>,
    selections: HashMap<String, Vec<usize>>,
    anchors: HashMap<String, usize>,
    pending_refresh: Arc<std::sync::atomic::AtomicBool>,
    update_offer: Option<crate::update::Release>,
    update_downloading: bool,
    update_progress: f32,
    update_forced: bool,
    pending_initial_load: bool,
    pending_autofind: bool,
    frames_seen: u32,
    applied_ppp: f32,
}

const TAB_OVERVIEW: usize = 0;
const TAB_LIVE: usize = 1;
const TAB_FIRST_TABLE: usize = 2;

fn setup_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let load = |path: &str| std::fs::read(path).ok().map(egui::FontData::from_owned);
    if let Some(f) = load(r"C:\Windows\Fonts\segoeui.ttf") {
        fonts.font_data.insert("segoe".into(), f);
        fonts.families.get_mut(&FontFamily::Proportional).unwrap()
            .insert(0, "segoe".to_string());
    }
    // Symbol/emoji fallbacks (loaded first so both families below can list them):
    // glyphs like ◆ and ⟳ are not in Segoe UI proper.
    let mut symbol_fonts: Vec<String> = Vec::new();
    for (name, path) in [("segoesym", r"C:\Windows\Fonts\seguisym.ttf")] {
        if let Some(f) = load(path) {
            symbol_fonts.push(name.to_string());
            fonts.font_data.insert(name.into(), f);
            if let Some(fam) = fonts.families.get_mut(&FontFamily::Proportional) {
                let at = fam.iter().position(|f| f == "segoe").map(|i| i + 1).unwrap_or(fam.len());
                fam.insert(at, name.to_string());
            }
        }
    }
    // The semibold family must be bound in the families map, not just have font data.
    // Fallback is per-family in epaint, so list the symbol fonts here too.
    let mut sb_family = if let Some(f) = load(r"C:\Windows\Fonts\seguisb.ttf") {
        fonts.font_data.insert("segoe-sb".into(), f);
        vec!["segoe-sb".to_string()]
    } else if fonts.font_data.contains_key("segoe") {
        vec!["segoe".to_string()]
    } else {
        vec!["Ubuntu-Light".to_string()]
    };
    sb_family.extend(symbol_fonts.iter().cloned());
    fonts.families.insert(FontFamily::Name("segoe-sb".into()), sb_family);
    if let Some(f) = load(r"C:\Windows\Fonts\consola.ttf") {
        fonts.font_data.insert("consolas".into(), f);
        fonts.families.get_mut(&FontFamily::Monospace).unwrap()
            .insert(0, "consolas".to_string());
    }
    ctx.set_fonts(fonts);
}

fn setup_visuals(ctx: &egui::Context) {
    let mut v = egui::Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = PANEL;
    v.extreme_bg_color = CARD; // text fields (Python TEntry fieldbackground)
    v.faint_bg_color = ROW_ALT; // striped rows
    v.code_bg_color = CARD;
    v.selection.bg_fill = ACCENT_DARK;
    v.selection.stroke = Stroke::new(1.0, TEXT);
    v.hyperlink_color = ACCENT;
    let border = Stroke::new(1.0, BORDER);
    v.widgets.noninteractive.bg_fill = PANEL;
    v.widgets.noninteractive.bg_stroke = border;
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    v.widgets.inactive.bg_fill = CARD;
    v.widgets.inactive.bg_stroke = border;
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    v.widgets.hovered.bg_fill = BORDER;
    v.widgets.hovered.bg_stroke = border;
    v.widgets.hovered.fg_stroke = Stroke::new(1.0, TEXT);
    v.widgets.active.bg_fill = ACCENT_DARK;
    v.widgets.active.bg_stroke = border;
    v.widgets.active.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    v.widgets.open.bg_fill = BORDER;
    v.widgets.open.bg_stroke = border;
    v.widgets.open.fg_stroke = Stroke::new(1.0, TEXT);
    ctx.set_visuals(v);
    ctx.style_mut(|s| {
        s.spacing.button_padding = Vec2::new(12.0, 6.0);
        s.spacing.item_spacing = Vec2::new(8.0, 6.0);
    });
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        setup_fonts(&cc.egui_ctx);
        setup_visuals(&cc.egui_ctx);
        let cfg = config::load_config();
        let zoom = clamp_zoom(config::get_f64(&cfg, "zoom"));
        let base_ppp = cc.egui_ctx.pixels_per_point();
        let applied_ppp = base_ppp * zoom as f32;
        cc.egui_ctx.set_pixels_per_point(applied_ppp);

        let folder0 = config::get_str(&cfg, "folder");
        let folder = if folder0.is_empty() {
            crate::platform::DEFAULT_DIRS.iter().find(|d| std::path::Path::new(**d).is_dir())
                .map(|s| s.to_string()).unwrap_or_default()
        } else {
            folder0
        };
        let folder_shared = Arc::new(Mutex::new(folder.clone()));
        let supplier_folder = folder_shared.clone();
        let egui_ctx = cc.egui_ctx.clone();
        let tab_state = Arc::new(std::sync::atomic::AtomicU8::new(0));
        let live_state_pre: SharedState = Arc::new(Mutex::new(LiveState::default()));
        let (live, live_client) = {
            let tab_state2 = tab_state.clone();
            let live_for_wake = live_state_pre.clone();
            let gate = Arc::new(Mutex::new((String::new(), None::<i64>, std::time::Instant::now() - std::time::Duration::from_millis(1000))));
            LiveClient::start_with_wake_in(
                live_state_pre.clone(),
                move || supplier_folder.lock().unwrap().clone(),
                move || {
                    // Repaint only when something on screen would actually change:
                    // the balance/status changed, or we are on the Live tab (gauges
                    // tick at 4Hz there). Telemetry messages arrive ~17x/second while
                    // the game runs; most carry no visible change on other tabs.
                    let (status, balance) = {
                        let st = live_for_wake.lock().unwrap();
                        (st.status.clone(), st.balance)
                    };
                    let live_tab = tab_state2.load(std::sync::atomic::Ordering::SeqCst) == 1;
                    let mut g = gate.lock().unwrap();
                    let changed = g.0 != status || g.1 != balance;
                    if changed || (live_tab && g.2.elapsed() >= std::time::Duration::from_millis(250)) {
                        g.0 = status;
                        g.1 = balance;
                        g.2 = std::time::Instant::now();
                        drop(g);
                        egui_ctx.request_repaint();
                    }
                },
            )
        };
        if !crate::platform::mutex_exists("Local\\SCStatsRustWatcher") {
            crate::platform::spawn_detached(&["--watch"]);
        }
        let pending_refresh = Arc::new(std::sync::atomic::AtomicBool::new(false));
        spawn_event_waiter(cc.egui_ctx.clone(), pending_refresh.clone());

        let handle = config::get_str(&cfg, "handle");
        let pending_initial_load = !folder.is_empty() && !handle.is_empty()
            && crate::parser::is_live_folder(std::path::Path::new(&folder));
        let pending_autofind = folder.is_empty() || !crate::parser::is_live_folder(std::path::Path::new(&folder));
        let live_history = load_live_history();
        let last_saved_balance = live_history.last().map(|(_, b)| *b);
        let app_ctx = cc.egui_ctx.clone();
        let mut app = App {
            startup: startup_file().is_file(),
            cfg,
            folder,
            folder_shared,
            handle,
            wipe_on: false,
            wipe_dates: String::new(),
            auto_update: false,
            output_format: "excel".into(),
            web_on: false,
            web_out: false,
            base_ppp,
            zoom,
            data: None,
            sessions: None,
            n_files: 0,
            history_sessions: 0,
            status: String::new(),
            status_good: None,
            loading: false,
            finding: false,
            progress: None,
            load_rx: None,
            tab: TAB_OVERVIEW,
            searches: HashMap::new(),
            sorts: HashMap::new(),
            raw_kind: "All events".into(),
            raw_selected: None,
            live,
            _live_client: Some(live_client),
            live_baseline: None,
            ctx: app_ctx,
            last_live_sig: ("waiting".into(), None),
            tab_state: tab_state.clone(),
            live_history,
            last_saved_balance,
            last_live_save: None,
            selections: HashMap::new(),
            anchors: HashMap::new(),
            pending_refresh: pending_refresh.clone(),
            update_offer: None,
            update_downloading: false,
            update_progress: 0.0,
            update_forced: false,
            pending_initial_load,
            pending_autofind,
            frames_seen: 0,
            applied_ppp,
        };
        app.hydrate();
        if std::env::var("SCSTATS_RUST_START_TAB").ok().as_deref() == Some("live") {
            app.tab = TAB_LIVE;
        }
        app
    }

    fn hydrate(&mut self) {
        self.wipe_on = config::get_bool(&self.cfg, "wipe_enabled");
        self.wipe_dates = config::get_str(&self.cfg, "wipe_dates");
        self.auto_update = config::get_bool(&self.cfg, "auto_update");
        self.output_format = config::get_str(&self.cfg, "output_format");
        if self.output_format.is_empty() {
            self.output_format = "excel".into();
        }
        self.web_on = config::get_bool(&self.cfg, "web_enabled");
        self.web_out = config::get_bool(&self.cfg, "web_outside");
    }

    fn set_status(&mut self, text: impl Into<String>, good: Option<bool>) {
        self.status = text.into();
        self.status_good = good;
    }

    fn apply_zoom(&self, ctx: &egui::Context) {
        ctx.set_pixels_per_point(self.base_ppp * self.zoom as f32);
    }

    fn set_zoom(&mut self, ctx: &egui::Context, z: f64) {
        let z = clamp_zoom(z);
        if (z - self.zoom).abs() < 0.001 {
            return;
        }
        self.zoom = z;
        self.applied_ppp = self.base_ppp * z as f32;
        self.cfg.insert("zoom".into(), serde_json::json!(z));
        let _ = config::save_config(&self.cfg);
        self.apply_zoom(ctx);
    }

    fn current_resets(&self) -> Vec<(chrono::NaiveDate, String)> {
        let mut c = self.cfg.clone();
        c.insert("wipe_enabled".into(), serde_json::json!(self.wipe_on));
        c.insert("wipe_dates".into(), serde_json::json!(self.wipe_dates.clone()));
        wipe_resets(&c)
    }

    fn recompute(&mut self) {
        if let Some(sessions) = &self.sessions {
            let resets = self.current_resets();
            let data = crate::analyse::analyse(sessions, &self.handle, &resets);
            self.data = Some(data);
            self.raw_selected = None;
        }
    }

    fn do_load(&mut self) {
        if self.loading {
            return;
        }
        let folder = self.folder.trim().to_string();
        let folder_path = PathBuf::from(&folder);
        if crate::parser::find_logs(&folder_path).is_empty() {
            self.set_status(format!("No logs found in {folder} — pick the folder like ...\\StarCitizen\\LIVE"), Some(false));
            return;
        }
        let mut handle = self.handle.trim().to_string();
        if handle.is_empty() {
            let logs = crate::parser::find_logs(&folder_path);
            if let Some(h) = crate::parser::detect_handles(&logs).into_iter().next() {
                handle = h;
                self.handle = handle.clone();
            } else {
                self.set_status("Type your in-game handle.", Some(false));
                return;
            }
        }
        self.cfg.insert("folder".into(), serde_json::json!(folder.clone()));
        self.cfg.insert("handle".into(), serde_json::json!(handle.clone()));
        let _ = config::save_config(&self.cfg);
        self.loading = true;
        self.progress = Some((0, 0));
        self.set_status("Reading logs…", None);
        let (tx, rx) = std::sync::mpsc::channel();
        self.load_rx = Some(rx);
        let cfg_snapshot = self.cfg.clone();
        std::thread::spawn(move || {
            let result = (|| -> Result<LoadMsg, String> {
                let logs = crate::parser::find_logs(&folder_path);
                if logs.is_empty() {
                    return Err("no logs".into());
                }
                let n = logs.len();
                // Parse logs in parallel across cores (order preserved); progress is a
                // shared counter, so the bar still fills monotonically.
                let threads = std::thread::available_parallelism()
                    .map(|v| v.get()).unwrap_or(4).min(n).max(1);
                let chunk_size = (n + threads - 1) / threads;
                let counter = std::sync::atomic::AtomicUsize::new(0);
                let sessions: Vec<Session> = std::thread::scope(|scope| {
                    let mut handles = Vec::new();
                    for chunk in logs.chunks(chunk_size) {
                        let counter = &counter;
                        let tx = &tx;
                        handles.push(scope.spawn(move || {
                            let mut out = Vec::new();
                            for p in chunk {
                                out.push(crate::parser::parse_log(p));
                                let done = counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                                let _ = tx.send(LoadMsg::Progress(done, n));
                            }
                            out
                        }));
                    }
                    handles.into_iter()
                        .flat_map(|h| h.join().unwrap_or_default())
                        .collect()
                });
                let mut history = Vec::new();
                let dpath = config::data_file_path(&cfg_snapshot);
                if dpath.is_file() {
                    if let Ok(all) = crate::datafile::load_datafile(&dpath) {
                        let keys: std::collections::HashSet<String> =
                            sessions.iter().map(crate::analyse::session_key).collect();
                        history = all.into_iter().filter(|x| !keys.contains(&crate::analyse::session_key(x))).collect();
                    }
                }
                if !dpath.is_file() {
                    let game_running = crate::platform::find_game_pid().is_some();
                    let _ = crate::datafile::append_datafile(&sessions, &dpath, game_running);
                }
                let history_len = history.len();
                let mut all = sessions.clone();
                all.extend(history.iter().cloned());
                let data = crate::analyse::analyse(&all, &handle, &wipe_resets(&cfg_snapshot));
                Ok(LoadMsg::Loaded { data, sessions: Arc::new(all), n_files: n, history: history_len, handle })
            })();
            let _ = tx.send(result.unwrap_or(LoadMsg::Found(None)));
        });
    }

    fn do_find(&mut self) {
        if self.finding {
            return;
        }
        self.finding = true;
        self.set_status("Searching for StarCitizen\\LIVE…", None);
        let (tx, rx) = std::sync::mpsc::channel();
        self.load_rx = Some(rx);
        std::thread::spawn(move || {
            let found = crate::platform::find_live_folder();
            let _ = tx.send(LoadMsg::Found(found));
        });
    }

    fn poll_messages(&mut self) {
        let Some(rx) = self.load_rx.take() else { return };
        let mut done = false;
        loop {
            match rx.try_recv() {
                Ok(LoadMsg::Progress(i, n)) => {
                    self.progress = Some((i, n));
                    self.set_status(format!("Reading log {i} of {n}…"), None);
                }
                Ok(LoadMsg::Loaded { data, sessions, n_files, history, handle }) => {
                            if self.web_on {
                        crate::web::write_page(&data, &handle, n_files);
                    }
                    self.data = Some(data);
                    self.sessions = Some(sessions);
                    self.n_files = n_files;
                    self.history_sessions = history;
                    self.raw_selected = None;
                    if !handle.is_empty() {
                        self.handle = handle;
                    }
                    self.loading = false;
                    self.progress = None;
                    done = true;
                    let extra = if history > 0 { format!(" + {history} saved session{}", if history == 1 { "" } else { "s" }) } else { String::new() };
                    self.set_status(format!("✔ {n_files} logs{extra} loaded · {}", chrono::Local::now().format("%H:%M")), Some(true));
                    self.selections.clear();
                    self.anchors.clear();
                    self.do_update_check(false);
                }
                Ok(LoadMsg::UpdateChecked { fetched, release }) => {
                    let forced = self.update_forced;
                    self.update_forced = false;
                    if fetched {
                        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
                        self.cfg.insert("last_update_check".into(), serde_json::json!(today));
                        let _ = config::save_config(&self.cfg);
                    }
                    if let Some(rel) = release {
                        self.update_offer = Some(rel);
                    } else if fetched && forced {
                        self.set_status("✔ You're up to date.", Some(true));
                    }
                    done = true;
                }
                Ok(LoadMsg::UpdateProgress(p)) => {
                    self.update_progress = p;
                }
                Ok(LoadMsg::UpdateDownloaded(result)) => {
                    self.update_downloading = false;
                    done = true;
                    match result {
                        Ok(path) => {
                            self.update_offer = None;
                            self.set_status("Installing update… restarting", Some(true));
                            crate::update::apply_update(&path);
                            std::process::exit(0);
                        }
                        Err(e) => {
                            self.update_offer = None;
                            self.set_status(format!("Update failed: {e}"), Some(false));
                        }
                    }
                }
                Ok(LoadMsg::Found(Some(path))) => {
                    self.folder = path.to_string_lossy().to_string();
                    self.cfg.insert("folder".into(), serde_json::json!(self.folder.clone()));
                    let _ = config::save_config(&self.cfg);
                    self.finding = false;
                    done = true;
                    self.set_status(format!("✔ Found {}", path.display()), Some(true));
                    if !self.handle.trim().is_empty() {
                        self.do_load();
                    }
                }
                Ok(LoadMsg::Found(None)) => {
                    if self.loading {
                        self.loading = false;
                        self.progress = None;
                        self.set_status("Failed to load — check the folder (and that Game.log is readable).", Some(false));
                    } else if self.finding {
                        self.finding = false;
                        self.set_status("Star Citizen not found — pick the folder with Browse…", Some(false));
                    }
                    done = true;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    done = true;
                    break;
                }
            }
        }
        if !done && self.load_rx.is_none() {
            self.load_rx = Some(rx);
        }
    }

    fn enable_telemetry(&mut self) {
        let folder = PathBuf::from(self.folder.trim());
        if crate::platform::find_game_pid().is_some() {
            self.set_status("Star Citizen is running — close it first, then press “Switch on telemetry” again.", Some(false));
            return;
        }
        let (done, failed) = crate::telemetry::enable_telemetry(&folder);
        if !done.is_empty() {
            self.set_status("✔ Telemetry switched on in USER.cfg — restart Star Citizen to take effect.", Some(true));
        } else if !failed.is_empty() {
            self.set_status("Couldn't update USER.cfg — check the folder, or add the telemetry lines by hand.", Some(false));
        } else {
            self.set_status("✔ Telemetry is already switched on in USER.cfg.", Some(true));
        }
    }

    fn toggle_web(&mut self) {
        if self.web_on && config::get_str(&self.cfg, "web_token").is_empty() {
            self.cfg.insert("web_token".into(), serde_json::json!(crate::web::new_token()));
        }
        self.cfg.insert("web_enabled".into(), serde_json::json!(self.web_on));
        let _ = config::save_config(&self.cfg);
        if self.web_on {
            self.set_status("Web view on: open the link at the bottom on your phone. (Served by the Python tray watcher while it runs.)", Some(true));
        } else {
            self.set_status("Web view off.", None);
        }
    }

    /// Centre the window on the monitor the mouse is on (the Python app does the same),
    /// sized to that monitor's work area - but never on a display with a fullscreen
    /// app covering it (e.g. the game); those open on a free display instead.
    fn position_on_cursor_monitor(&self, ctx: &egui::Context, frame: &eframe::Frame, request_size: bool) {
        use windows::Win32::Foundation::HWND;
        use raw_window_handle::HasWindowHandle;
        use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITORINFO};
        use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
        use windows::Win32::UI::WindowsAndMessaging::{SetWindowPos, SWP_NOACTIVATE, SWP_NOZORDER};
        let Ok(handle) = frame.window_handle() else { return };
        let raw_window_handle::RawWindowHandle::Win32(win32) = handle.as_raw() else { return };
        let hwnd = HWND(win32.hwnd.get() as *mut core::ffi::c_void);
        unsafe {
            let mon = crate::platform::pick_open_monitor();
            let mut info: MONITORINFO = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            if !GetMonitorInfoW(mon, &mut info).as_bool() {
                return;
            }
            let work = info.rcWork;
            let ww = (work.right - work.left) as f32;
            let wh = (work.bottom - work.top) as f32;
            let (mut dpi_x, mut dpi_y) = (96u32, 96u32);
            let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
            let scale = (dpi_x as f32 / 96.0) * self.zoom as f32;
            let w = (1200.0 * scale).min(ww * 0.92);
            let h = (780.0 * scale).min(wh * 0.90);
            let x = work.left + ((ww - w) / 2.0) as i32;
            let y = work.top + ((wh - h) / 2.0) as i32;
            // winit keeps the window's logical size when it crosses DPI monitors, which
            // would shrink the physical size right back down; ask for the size we want
            // in egui points at the current scale so the new logical size sticks.
            if request_size {
                let ppp = ctx.pixels_per_point().max(0.1);
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(Vec2::new(w / ppp, h / ppp)));
            }
            let _ = SetWindowPos(hwnd, None, x, y, w as i32, h as i32, SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }

    fn do_update_check(&mut self, force: bool) {
        if self.load_rx.is_some() {
            if force {
                self.set_status("Still working — try again in a moment.", Some(false));
            }
            return;
        }
        if !force {
            if !config::get_bool(&self.cfg, "check_updates") {
                return;
            }
            let today = chrono::Local::now().format("%Y-%m-%d").to_string();
            if config::get_str(&self.cfg, "last_update_check") == today {
                return;
            }
        }
        self.update_forced = force;
        if force {
            self.set_status("Checking for updates…", None);
        }
        let (tx, rx) = std::sync::mpsc::channel();
        self.load_rx = Some(rx);
        let ctx2 = self.ctx.clone();
        std::thread::spawn(move || {
            let rel = crate::update::latest_release();
            let fetched = rel.is_some();
            let newer = rel.filter(|r| crate::update::is_newer(&r.tag) && r.exe_url.is_some());
            let _ = tx.send(LoadMsg::UpdateChecked { fetched, release: newer });
            ctx2.request_repaint();
        });
    }

    fn start_update_download(&mut self) {
        let Some(rel) = self.update_offer.clone() else { return };
        if self.load_rx.is_some() {
            return;
        }
        self.update_downloading = true;
        self.update_progress = 0.0;
        let (tx, rx) = std::sync::mpsc::channel();
        self.load_rx = Some(rx);
        let ctx2 = self.ctx.clone();
        std::thread::spawn(move || {
            let tx2 = tx.clone();
            let ctx3 = ctx2.clone();
            let result = crate::update::download(&rel, move |p| {
                let _ = tx2.send(LoadMsg::UpdateProgress(p));
                ctx3.request_repaint();
            });
            let _ = tx.send(LoadMsg::UpdateDownloaded(result));
            ctx2.request_repaint();
        });
    }

    fn update_dialog(&mut self, ctx: &egui::Context) {
        if self.update_offer.is_none() && !self.update_downloading {
            return;
        }
        let rel = self.update_offer.clone();
        egui::Window::new("SC Stats update")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                if self.update_downloading {
                    ui.label(txt("Downloading update…", 14.0, TEXT));
                    ui.add(egui::ProgressBar::new(self.update_progress).desired_width(280.0).animate(true));
                    return;
                }
                if let Some(rel) = &rel {
                    ui.label(txt(format!("SC Stats {} is available (you have v{}).", rel.tag, env!("CARGO_PKG_VERSION")), 14.0, TEXT));
                    if !rel.notes.trim().is_empty() {
                        egui::ScrollArea::vertical().max_height(120.0).show(ui, |ui| {
                            ui.label(txt(rel.notes.clone(), 13.0, MUTED));
                        });
                    }
                    ui.horizontal(|ui| {
                        if crate::update::can_self_update() {
                            if ui.button(sb("Download and install", 14.0, TEXT)).clicked() {
                                self.start_update_download();
                            }
                        } else if ui.button("Open download page").clicked() {
                            crate::platform::open_url(&rel.page);
                            self.update_offer = None;
                        }
                        if ui.button("Later").clicked() {
                            self.update_offer = None;
                        }
                    });
                }
            });
    }

    fn live_points(&self, latest: Option<i64>) -> Vec<(chrono::NaiveDateTime, i64)> {
        let mut pts = self.live_history.clone();
        if let Some(b) = latest {
            let dup = pts.last().map(|(_, pb)| *pb == b).unwrap_or(false);
            if !dup {
                pts.push((chrono::Local::now().naive_local(), b));
            }
        }
        pts
    }

    /// (delta, label) of the live balance since the current wipe (or since the first
    /// saved live reading when no saved reading falls in this wipe yet).
    fn live_wipe_delta(&self, latest: i64) -> Option<(i64, String)> {
        let pts = self.live_points(Some(latest));
        if pts.len() < 2 {
            return None;
        }
        let resets = self.current_resets();
        if let Some((ws, _)) = resets.last() {
            let ws = ws.and_hms_opt(0, 0, 0).unwrap();
            if let Some((_, b)) = pts.iter().find(|(t, _)| *t >= ws) {
                return Some((latest - b, format!("since wipe {}", ws.date())));
            }
        }
        pts.first().map(|(t, b)| (latest - b, format!("since first live reading {}", t.date())))
    }

    fn live_for_period(
        &self,
        start: Option<chrono::NaiveDateTime>,
        end: Option<chrono::NaiveDateTime>,
        latest: Option<i64>,
    ) -> (Option<i64>, Option<i64>) {
        let pts = self.live_points(latest);
        let in_period: Vec<&(chrono::NaiveDateTime, i64)> = pts.iter()
            .filter(|(t, _)| start.map(|s| *t >= s).unwrap_or(true) && end.map(|e| *t < e).unwrap_or(true))
            .collect();
        let Some(last_bal) = in_period.last().map(|(_, b)| *b) else { return (None, None) };
        let pre: Option<&(chrono::NaiveDateTime, i64)> = pts.iter()
            .filter(|(t, _)| start.map(|s| *t < s).unwrap_or(false))
            .last();
        let net = match pre {
            Some((_, bb)) => Some(last_bal - *bb),
            None if in_period.len() >= 2 => Some(last_bal - in_period[0].1),
            None => None,
        };
        (Some(last_bal), net)
    }

    fn live_snapshot(&self) -> LiveState {
        self.live.lock().unwrap().clone()
    }
}

fn clamp_zoom(z: f64) -> f64 {
    if z.is_nan() || z <= 0.0 {
        1.0
    } else {
        z.clamp(0.5, 3.0)
    }
}

fn startup_file() -> PathBuf {
    let appdata = std::env::var("APPDATA").unwrap_or_default();
    PathBuf::from(appdata).join(r"Microsoft\Windows\Start Menu\Programs\Startup").join("SC Stats Rust Watcher.vbs")
}

fn set_run_on_startup(on: bool) {
    let file = startup_file();
    if on {
        if let Some(parent) = file.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let exe = std::env::current_exe().unwrap_or_default();
        let content = format!("CreateObject(\"WScript.Shell\").Run \"\"\"{}\"\" --watch\", 0, False\n", exe.display());
        let _ = std::fs::write(&file, content);
    } else {
        let _ = std::fs::remove_file(&file);
    }
}

fn spawn_event_waiter(ctx: egui::Context, pending: Arc<std::sync::atomic::AtomicBool>) {
    std::thread::spawn(move || unsafe {
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::System::Threading::{CreateEventW, WaitForMultipleObjects};
        let mk = |name: &str| -> HANDLE {
            let w: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
            CreateEventW(None, false, false, windows::core::PCWSTR(w.as_ptr())).unwrap_or_default()
        };
        let h1 = mk("Local\\SCStatsNewData");
        let h2 = mk("Local\\SCStatsShow");
        if h1.is_invalid() && h2.is_invalid() {
            return;
        }
        let handles = [h1, h2];
        loop {
            let r = WaitForMultipleObjects(&handles, false, u32::MAX);
            if r.0 == 0 {
                pending.store(true, std::sync::atomic::Ordering::SeqCst);
                ctx.request_repaint();
            } else if r.0 == 1 {
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                ctx.request_repaint();
            } else {
                break;
            }
        }
    });
}

fn live_history_path() -> PathBuf {
    config::app_dir().join("sc_live_balance.jsonl")
}

fn load_live_history() -> Vec<(chrono::NaiveDateTime, i64)> {
    let mut out = Vec::new();
    if let Ok(text) = std::fs::read_to_string(live_history_path()) {
        for line in text.lines() {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(line) {
                let ts = v.get("ts").and_then(|t| t.as_str())
                    .and_then(|t| chrono::NaiveDateTime::parse_from_str(t, "%Y-%m-%dT%H:%M:%S").ok());
                let bal = v.get("balance").and_then(|b| b.as_i64());
                if let (Some(ts), Some(bal)) = (ts, bal) {
                    out.push((ts, bal));
                }
            }
        }
    }
    out.sort_by_key(|(t, _)| *t);
    out
}

fn append_live_reading(ts: chrono::NaiveDateTime, balance: i64) {
    use std::io::Write;
    let line = format!("{{\"ts\":\"{}\",\"balance\":{}}}\n", ts.format("%Y-%m-%dT%H:%M:%S"), balance);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(live_history_path()) {
        let _ = f.write_all(line.as_bytes());
    }
}

fn period_bounds(
    resets: &[(chrono::NaiveDate, String)],
    row_idx: usize,
) -> (Option<chrono::NaiveDateTime>, Option<chrono::NaiveDateTime>) {
    if resets.is_empty() {
        return (None, None);
    }
    let idx = row_idx as i32 - 1;
    let start = if idx < 0 { None } else { Some(resets[idx as usize].0.and_hms_opt(0, 0, 0).unwrap()) };
    let end = if idx + 1 < resets.len() as i32 {
        Some(resets[(idx + 1) as usize].0.and_hms_opt(0, 0, 0).unwrap())
    } else {
        None
    };
    (start, end)
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.frames_seen += 1;
        if self.frames_seen == 3 {
            // Frame 3, not 1: winit applies its initial size after the first frame,
            // which would undo a frame-1 SetWindowPos (and shrink the window by the
            // primary monitor's scale factor when it lands on a different-DPI screen).
            self.position_on_cursor_monitor(ctx, frame, false);
        }
        if self.frames_seen == 10 {
            // By now the DPI-rescale above has settled on the new monitor's scale, so
            // the requested inner size converts to the physical size we want there.
            self.position_on_cursor_monitor(ctx, frame, true);
        }
        // Dragged to a monitor with different DPI: eframe resets pixels_per_point to the
        // new native scale, so re-apply the user's zoom on top of the new base (like the
        // Python app's rescale on monitor change).
        let ppp = ctx.pixels_per_point();
        if self.applied_ppp > 0.0 && (ppp - self.applied_ppp).abs() / self.applied_ppp > 0.03 && self.zoom > 0.0 {
            self.base_ppp = ppp / self.zoom as f32;
            self.applied_ppp = self.base_ppp * self.zoom as f32;
            ctx.set_pixels_per_point(self.applied_ppp);
        }
        if self.pending_initial_load {
            self.pending_initial_load = false;
            self.do_load();
        } else if self.pending_autofind {
            self.pending_autofind = false;
            self.do_find();
        }
        self.tab_state.store(if self.tab == TAB_LIVE { 1 } else { 0 }, std::sync::atomic::Ordering::SeqCst);
        self.poll_messages();
        if self.pending_refresh.swap(false, std::sync::atomic::Ordering::SeqCst) && !self.loading && self.data.is_some() {
            self.do_load();
        }
        *self.folder_shared.lock().unwrap() = self.folder.clone();
        let mut st = self.live_snapshot();
        if st.balance.is_some() && self.live_baseline.is_none() {
            self.live_baseline = st.balance;
        }
        // Persist live balance readings (append-only, next to the app) so the live
        // net aUEC survives restarts and game closes. Saved on change, at most every 5s.
        if let Some(b) = st.balance {
            let due = match self.last_live_save {
                None => self.last_saved_balance != Some(b),
                Some(t) => t.elapsed() >= Duration::from_secs(5) && self.last_saved_balance != Some(b),
            };
            if due {
                let now = chrono::Local::now().naive_local();
                append_live_reading(now, b);
                self.live_history.push((now, b));
                self.last_saved_balance = Some(b);
                self.last_live_save = Some(std::time::Instant::now());
            }
        }

        let header_frame = egui::Frame::default().fill(PANEL)
            .inner_margin(egui::Margin::symmetric(16.0, 12.0));
        egui::TopBottomPanel::top("top").frame(header_frame).show(ctx, |ui| {
            self.top_bar(ui, ctx, &mut st);
        });
        let footer_frame = egui::Frame::default().fill(BG)
            .inner_margin(egui::Margin::symmetric(12.0, 3.0));
        egui::TopBottomPanel::bottom("bottom").frame(footer_frame).show(ctx, |ui| {
            self.bottom_bar(ui, &st);
        });
        egui::CentralPanel::default().show(ctx, |ui| {
            self.central(ui, &mut st);
        });
        self.update_dialog(ctx);
        // Repaint policy: egui repaints on input by itself, so idle only needs a slow
        // poll (1s) to notice background results; while loading or live telemetry is
        // changing, poll at 4fps. (An unconditional 250ms repaint cost more idle CPU
        // than the whole Python app: measured 3.6s vs 0.75s over 10 idle minutes.)
        let sig = (st.status.clone(), st.balance);
        let changed = sig != self.last_live_sig;
        self.last_live_sig = sig;
        if self.loading || self.finding || changed {
            ctx.request_repaint_after(Duration::from_millis(250));
        } else {
            // Idle: the telemetry thread wakes us via request_repaint on any change;
            // this slow poll is just a safety net (and for load-completion races).
            ctx.request_repaint_after(Duration::from_millis(60000));
        }
    }
}

impl App {
    fn top_bar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, _st: &mut LiveState) {
        // Title row (zoom pinned top-right, like the Python app).
        ui.horizontal(|ui| {
            ui.label(sb("◆ SC STATS", 24.0, TEXT));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add(egui::Button::new(sb("+", 14.0, TEXT))).clicked() {
                    self.set_zoom(ctx, (self.zoom * 10.0).round() / 10.0 + 0.1);
                }
                let zlabel = format!("{}%", (self.zoom * 100.0).round() as i64);
                if ui.add(egui::Label::new(sb(zlabel, 14.0, TEXT)).sense(egui::Sense::click())).clicked() {
                    self.set_zoom(ctx, 1.0);
                }
                if ui.add(egui::Button::new(sb("−", 14.0, TEXT))).clicked() {
                    self.set_zoom(ctx, (self.zoom * 10.0).round() / 10.0 - 0.1);
                }
                ui.label(txt("Zoom", 14.0, MUTED));
            });
        });
        ui.add_space(4.0);
        // Controls row: three labelled groups, wrapping as needed.
        ui.horizontal_wrapped(|ui| {
            ui.vertical(|ui| {
                ui.label(txt("Star Citizen folder", 13.0, MUTED));
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.folder).desired_width(230.0));
                    if ui.button("Browse…").clicked() {
                        if let Some(dir) = rfd::FileDialog::new().set_directory(&self.folder).pick_folder() {
                            self.folder = dir.to_string_lossy().to_string();
                        }
                    }
                    if ui.add_enabled(!self.finding, egui::Button::new("Auto-find")).clicked() {
                        self.do_find();
                    }
                });
            });
            ui.vertical(|ui| {
                ui.label(txt("Your handle", 13.0, MUTED));
                ui.add(egui::TextEdit::singleline(&mut self.handle).desired_width(185.0));
            });
            ui.vertical(|ui| {
                ui.label(txt(" ", 13.0, MUTED));
                ui.horizontal(|ui| {
                    let load_btn = egui::Button::new(sb("⟳  Load Stats", 14.0, DARK_TEXT))
                        .fill(ACCENT).stroke(Stroke::NONE);
                    if ui.add_enabled(!self.loading, load_btn).clicked() {
                        self.do_load();
                    }
                    if ui.add_enabled(self.data.is_some(), egui::Button::new("Raw Data")).clicked() {
                        self.tab = TAB_FIRST_TABLE + self.data.as_ref().map(|d| table_titles(d).len()).unwrap_or(0);
                    }
                });
            });
        });
        ui.add_space(6.0);
        // Settings bar (same controls, same order as the Python app).
        ui.horizontal(|ui| {
            if ui.checkbox(&mut self.auto_update, "Auto-update when Star Citizen closes").changed() {
                self.cfg.insert("folder".into(), serde_json::json!(self.folder.trim()));
                self.cfg.insert("handle".into(), serde_json::json!(self.handle.trim()));
                self.cfg.insert("auto_update".into(), serde_json::json!(self.auto_update));
                let _ = config::save_config(&self.cfg);
            }
            if ui.checkbox(&mut self.startup, "Run on Windows startup").changed() {
                set_run_on_startup(self.startup);
            }
            let wipe_before = (self.wipe_on, self.wipe_dates.clone());
            ui.checkbox(&mut self.wipe_on, "Wipe date");
            ui.add(egui::TextEdit::singleline(&mut self.wipe_dates).desired_width(110.0));
            if (self.wipe_on, self.wipe_dates.clone()) != wipe_before {
                self.cfg.insert("wipe_enabled".into(), serde_json::json!(self.wipe_on));
                self.cfg.insert("wipe_dates".into(), serde_json::json!(self.wipe_dates.clone()));
                let _ = config::save_config(&self.cfg);
                self.recompute();
            }
            if ui.checkbox(&mut self.web_on, "Web view").changed() {
                self.toggle_web();
            }
            if ui.add_enabled(self.web_on, egui::Checkbox::new(&mut self.web_out, "Outside home network")).changed() {
                self.cfg.insert("web_outside".into(), serde_json::json!(self.web_out));
                let _ = config::save_config(&self.cfg);
            }
            ui.label(txt("Save", 13.0, MUTED));
            let mut fmt_label = if self.output_format == "data" { "Data file only" } else { "Data file + Excel" };
            egui::ComboBox::from_id_salt("out_fmt")
                .selected_text(fmt_label)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut fmt_label, "Data file + Excel", "Data file + Excel");
                    ui.selectable_value(&mut fmt_label, "Data file only", "Data file only");
                });
            let new_fmt = if fmt_label == "Data file only" { "data" } else { "excel" };
            if new_fmt != self.output_format {
                self.output_format = new_fmt.into();
                self.cfg.insert("output_format".into(), serde_json::json!(new_fmt));
                let _ = config::save_config(&self.cfg);
                let dname = config::data_file_path(&self.cfg).file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                let files = if new_fmt == "excel" {
                    let xname = config::spreadsheet_path(&self.cfg).file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                    format!("{dname} + {xname}")
                } else {
                    dname
                };
                self.set_status(format!("✔ Saves {files} next to the app"), Some(true));
            }
            // Status + progress pinned right, like the Python bar.
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let color = match self.status_good {
                    Some(true) => GOOD,
                    Some(false) => BAD,
                    None => MUTED,
                };
                ui.add(egui::Label::new(txt(self.status.clone(), 13.0, color)).truncate());
                if self.loading && ui.available_width() > 190.0 {
                    let (i, n) = self.progress.unwrap_or((0, 0));
                    let frac = if n > 0 { i as f32 / n as f32 } else { 0.0 };
                    ui.add(egui::ProgressBar::new(frac).desired_width(180.0));
                }
            });
        });
    }

    fn bottom_bar(&mut self, ui: &mut egui::Ui, st: &LiveState) {
        let (chip, chip_color) = live_chip_text(self, st);
        ui.horizontal(|ui| {
            if self.web_on {
                let link = crate::web::links(&self.cfg).into_iter().next().unwrap_or_default();
                let resp = ui.label(txt(format!("Web view (home Wi-Fi): {link}  (click to copy)"), 11.0, MUTED))
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                if resp.clicked() {
                    ui.ctx().copy_text(link.clone());
                    self.set_status("✔ Home Wi-Fi web view link copied", Some(true));
                }
                let open = ui.label(txt("Open", 11.0, ACCENT)).on_hover_cursor(egui::CursorIcon::PointingHand);
                if open.clicked() {
                    crate::platform::open_url(&link);
                }
                if self.web_out {
                    let (out_link, problem) = crate::web::outside_link(&self.cfg);
                    let (text, color) = if let Some(l) = &out_link {
                        (format!("Outside: {l}  (click to copy)"), GOOD)
                    } else if let Some(p) = &problem {
                        (format!("Outside: {p}"), BAD)
                    } else {
                        ("Outside: asking your router to open the port…".to_string(), MUTED)
                    };
                    let resp = ui.label(txt(text, 11.0, color)).on_hover_cursor(egui::CursorIcon::PointingHand);
                    if resp.clicked() {
                        if let Some(l) = out_link {
                            ui.ctx().copy_text(l);
                            self.set_status("✔ Outside web view link copied", Some(true));
                        }
                    }
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let ver = ui.add(egui::Label::new(txt(format!("v{}", env!("CARGO_PKG_VERSION")), 11.0, MUTED)).sense(egui::Sense::click()))
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                if ver.clicked() {
                    self.do_update_check(true);
                }
                ui.label(txt(chip, 13.0, chip_color));
                if st.status == "off" && ui.button("Switch on telemetry").clicked() {
                    self.enable_telemetry();
                }
            });
        });
    }

    fn central(&mut self, ui: &mut egui::Ui, st: &mut LiveState) {
        let titles: Vec<String> = {
            let mut v = vec!["Overview".to_string(), "Live".to_string()];
            if let Some(data) = &self.data {
                v.extend(table_titles(data));
                v.push("Raw Data".to_string());
            }
            v
        };
        if self.tab >= titles.len() {
            self.tab = TAB_OVERVIEW;
        }
        ui.add_space(6.0);
        egui::ScrollArea::horizontal().max_height(36.0).id_salt("tabs").show(ui, |ui| {
            ui.horizontal(|ui| {
            ui.add_space(8.0);
            for (i, t) in titles.iter().enumerate() {
                let selected = self.tab == i;
                let btn = egui::Button::new(txt(t.clone(), 14.0, if selected { TEXT } else { MUTED }))
                    .fill(if selected { CARD } else { PANEL })
                    .stroke(Stroke::NONE)
                    ;
                if ui.add(btn).clicked() {
                    self.tab = i;
                }
            }
            });
        });
        match self.tab {
            TAB_OVERVIEW => self.overview_tab(ui),
            TAB_LIVE => self.live_tab(ui, st),
            i if i >= TAB_FIRST_TABLE => {
                let ti = i - TAB_FIRST_TABLE;
                let n_tables = self.data.as_ref().map(|d| table_titles(d).len()).unwrap_or(0);
                if ti == n_tables && self.data.is_some() {
                    if let Some(data) = &self.data {
                        let raw_rows = &data.raw;
                        Self::raw_tab(ui, raw_rows, &mut self.searches, &mut self.sorts, &mut self.raw_kind, &mut self.raw_selected, &mut self.selections, &mut self.anchors);
                    }
                } else if let Some(data) = &self.data {
                    let refs = table_refs(data);
                    if ti < refs.len() {
                        let tref = &refs[ti];
                        let (title, rows, extras) = (tref.title, tref.rows, &tref.extras);
                        let scope = tab_scope(data, title);
                        if title == "aUEC" {
                            let mut headers2: Vec<String> = tref.headers.iter().map(|s| s.to_string()).collect();
                            headers2.push("Live Balance".into());
                            headers2.push("Live Net".into());
                            let resets = self.current_resets();
                            let latest = self.live_snapshot().balance;
                            let mut rows2: Vec<crate::analyse::CellRow> = Vec::new();
                            for (ri, row) in rows.iter().enumerate() {
                                let (pstart, pend) = period_bounds(&resets, ri);
                                let (bal, net) = self.live_for_period(pstart, pend, latest);
                                let mut r = row.clone();
                                r.push(bal.map(Cell::Int).unwrap_or(Cell::Empty));
                                r.push(net.map(Cell::Int).unwrap_or(Cell::Empty));
                                rows2.push(r);
                            }
                            Self::table_tab(ui, title, &headers2, &rows2, extras, &scope, &mut self.searches, &mut self.sorts, &mut self.selections, &mut self.anchors);
                        } else {
                            let headers_owned: Vec<String> = tref.headers.iter().map(|s| s.to_string()).collect();
                            Self::table_tab(ui, title, &headers_owned, rows, extras, &scope, &mut self.searches, &mut self.sorts, &mut self.selections, &mut self.anchors);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn overview_tab(&mut self, ui: &mut egui::Ui) {
        let st = self.live_snapshot();
        let Some(data) = &self.data else {
            ui.centered_and_justified(|ui| {
                ui.label(txt("Pick your Star Citizen folder and press Load Stats.", 16.0, TEXT));
            });
            return;
        };
        egui::Frame::default().fill(BG).inner_margin(egui::Margin::same(16.0)).show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.label(sb(format!("Pilot  {}", self.handle), 19.0, TEXT));
                let hours = data.tot_f("hours");
                ui.label(txt(format!("{} logs · {hours:.1} hours · times shown in your local time", self.n_files), 13.0, MUTED));
                let scope = scope_text(data);
                let scope_color = if data.since.is_some() { ACCENT } else { MUTED };
                ui.label(txt(scope, 13.0, scope_color));
                let (line, color) = live_overview_line(self, &st);
                ui.label(txt(line, 13.0, color));
                ui.add_space(8.0);
                // Uniform 6-column card grid, like the Python overview.
                let mut rows = summary_rows(data);
                if let Some(bal) = st.balance {
                    if let Some((delta, label)) = self.live_wipe_delta(bal) {
                        let pos = rows.iter().position(|(n, _)| n.starts_with("Net aUEC")).map(|i| i + 1).unwrap_or(rows.len());
                        rows.insert(pos, (format!("Net aUEC (live, {label})"), Cell::Int(delta)));
                    }
                }
                let avail_w = ui.available_width();
                let cols = 6usize;
                let gap = 4.0f32;
                let cell_w = (((avail_w - 36.0) - gap * (cols - 1) as f32) / cols as f32).clamp(60.0, 190.0);
                egui::Grid::new("summary_cards").num_columns(cols).spacing([gap, gap]).show(ui, |ui| {
                    for (i, (name, value)) in rows.iter().enumerate() {
                        egui::Frame::default().fill(CARD)
                            .inner_margin(egui::Margin::symmetric(14.0, 10.0))
                            .show(ui, |ui| {
                                ui.set_width((cell_w - 28.0).max(50.0));
                                ui.vertical(|ui| {
                                    ui.label(sb(value.fmt(), 24.0, TEXT));
                                    ui.label(txt(name.clone(), 12.0, MUTED));
                                });
                            });
                        if (i + 1) % cols == 0 {
                            ui.end_row();
                        }
                    }
                });
                ui.add_space(10.0);
                // Top lists: four uniform columns with compact tables.
                let list_w = (((avail_w - 48.0) - 3.0 * 12.0) / 4.0).clamp(120.0, 260.0);
                egui::Grid::new("top_lists").num_columns(4).spacing([12.0, 4.0]).show(ui, |ui| {
                    for (title, counter) in crate::analyse::top_lists(data) {
                        ui.vertical(|ui| {
                            ui.set_width(list_w);
                            let salt = title.clone();
                            ui.label(sb(title, 14.0, ACCENT));
                            egui::ScrollArea::vertical().max_height(8.0 * 26.0).id_salt(salt).show(ui, |ui| {
                                for (idx, (n, c)) in counter.iter().enumerate() {
                                    let fill = if idx % 2 == 1 { ROW_ALT } else { PANEL };
                                    egui::Frame::default().fill(fill)
                                        .inner_margin(egui::Margin::symmetric(6.0, 3.0))
                                        .show(ui, |ui| {
                                            ui.set_width(list_w - 12.0);
                                            ui.horizontal(|ui| {
                                                ui.add(egui::Label::new(txt(n.clone(), 13.0, TEXT)).truncate());
                                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                    ui.label(txt(fmt_int(*c), 13.0, TEXT));
                                                });
                                            });
                                        });
                                }
                            });
                        });
                    }
                    ui.end_row();
                });
                ui.add_space(8.0);
                ui.label(txt(NOTE_TEXT.to_string(), 13.0, MUTED));
            });
        });
    }

    /// Column widths like the Python Table: sized to the longest sample (first 300 rows).
    fn column_widths(headers: &[String], rows: &[crate::analyse::CellRow]) -> Vec<f32> {
        headers.iter().enumerate().map(|(i, h)| {
            let mut widest = h.chars().count();
            for r in rows.iter().take(300) {
                if let Some(c) = r.get(i) {
                    widest = widest.max(c.fmt().chars().count());
                }
            }
            ((widest as f32) * 8.0 + 24.0).min(460.0)
        }).collect()
    }

    fn numeric_cols(headers_len: usize, rows: &[crate::analyse::CellRow]) -> Vec<bool> {
        (0..headers_len).map(|i| {
            let sample: Vec<&Cell> = rows.iter().take(300).filter_map(|r| r.get(i)).collect();
            !sample.is_empty() && sample.iter().all(|c| matches!(c, Cell::Int(_) | Cell::Float(_)))
        }).collect()
    }

    /// The Treeview-style table over `indices` into `rows`; returns the clicked row's
    /// position within `indices`.
    fn stats_table(
        ui: &mut egui::Ui,
        title: &str,
        headers: &[String],
        rows: &[crate::analyse::CellRow],
        indices: &[usize],
        sorts: &mut HashMap<String, (usize, bool)>,
        selections: &mut HashMap<String, Vec<usize>>,
        anchors: &mut HashMap<String, usize>,
    ) -> Option<usize> {
        let widths = Self::column_widths(headers, rows);
        let numeric = Self::numeric_cols(headers.len(), rows);
        let sort_state = sorts.get(title).copied();
        let sel_set: std::collections::HashSet<usize> = selections.get(title).cloned().unwrap_or_default().into_iter().collect();
        let mods = ui.input(|i| i.modifiers);
        let mut clicked_col: Option<usize> = None;
        let mut clicked_row: Option<usize> = None;
        let mut builder = TableBuilder::new(ui)
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center));
        for w in &widths {
            builder = builder.column(Column::initial(*w).at_least(50.0).resizable(true));
        }
        builder
            .header(26.0, |mut header| {
                for (i, h) in headers.iter().enumerate() {
                    let label = match sort_state {
                        Some((c, rev)) if c == i => format!("{h}{}", if rev { " \u{25bc}" } else { " \u{25b2}" }),
                        _ => h.to_string(),
                    };
                    header.col(|ui| {
                        let resp = ui.add(egui::Label::new(sb(label, 14.0, TEXT))
                            .sense(egui::Sense::click()))
                            .on_hover_cursor(egui::CursorIcon::PointingHand);
                        if resp.clicked() {
                            clicked_col = Some(i);
                        }
                    });
                }
            })
            .body(|body| {
                body.rows(26.0, indices.len(), |mut row| {
                    let pos = row.index();
                    let orig = indices[pos];
                    for (ci, cell) in rows[orig].iter().enumerate() {
                        row.col(|ui| {
                            let cell = cell.clone();
                            let resp = if numeric.get(ci).copied().unwrap_or(false) {
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    ui.label(txt(cell.fmt(), 14.0, TEXT))
                                }).response
                            } else {
                                ui.label(txt(cell.fmt(), 14.0, TEXT))
                            };
                            if resp.clicked() {
                                clicked_row = Some(pos);
                            }
                            if sel_set.contains(&pos) {
                                ui.ctx().layer_painter(egui::LayerId::background()).rect_filled(resp.rect, 2.0, ACCENT_DARK);
                            }
                            let _ = resp.on_hover_text(cell.fmt());
                        });
                    }
                });
            });
        if let Some(col) = clicked_col {
            let rev = match sort_state {
                Some((c, r)) if c == col => !r,
                _ => false,
            };
            sorts.insert(title.to_string(), (col, rev));
        }
        if let Some(pos) = clicked_row {
            let sel = selections.entry(title.to_string()).or_default();
            if mods.ctrl {
                if let Some(i) = sel.iter().position(|&x| x == pos) { sel.remove(i); } else { sel.push(pos); }
            } else if mods.shift {
                let anchor = anchors.get(title).copied().unwrap_or(pos);
                let (a, b) = (anchor.min(pos), anchor.max(pos));
                *sel = (a..=b).collect();
            } else {
                *sel = vec![pos];
                anchors.insert(title.to_string(), pos);
            }
        }
        clicked_row
    }

    #[allow(clippy::too_many_arguments)]
    fn table_tab(
        ui: &mut egui::Ui,
        title: &str,
        headers: &[String],
        rows: &[crate::analyse::CellRow],
        extras: &[(&'static [&'static str], Vec<crate::analyse::CellRow>)],
        scope: &str,
        searches: &mut HashMap<String, String>,
        sorts: &mut HashMap<String, (usize, bool)>,
        selections: &mut HashMap<String, Vec<usize>>,
        anchors: &mut HashMap<String, usize>,
    ) {
        egui::Frame::default().fill(BG).inner_margin(egui::Margin::same(12.0)).show(ui, |ui| {
            let mut search = searches.entry(title.to_string()).or_default().clone();
            let q = search.trim().to_lowercase();
            let mut indices: Vec<usize> = rows.iter().enumerate()
                .filter(|(_, r)| q.is_empty() || r.iter().any(|c| c.fmt().to_lowercase().contains(&q)))
                .map(|(i, _)| i).collect();
            if let Some(&(col, rev)) = sorts.get(title) {
                indices.sort_by(|&a, &b| {
                    let av = rows[a].get(col).cloned().unwrap_or(Cell::Empty);
                    let bv = rows[b].get(col).cloned().unwrap_or(Cell::Empty);
                    if rev { bv.cmp(&av) } else { av.cmp(&bv) }
                });
            }
            let mut search_has_focus = false;
            ui.horizontal(|ui| {
                ui.label(sb(title.to_string(), 19.0, TEXT));
                let total = rows.len();
                let count_text = if indices.len() == total {
                    format!("{} rows", fmt_int(total as i64))
                } else {
                    format!("{} of {} rows", fmt_int(indices.len() as i64), fmt_int(total as i64))
                };
                ui.label(txt(count_text, 13.0, MUTED));
                if !scope.is_empty() {
                    let col = if scope.starts_with("since") { ACCENT } else { MUTED };
                    ui.label(txt(format!("\u{b7} {scope}"), 13.0, col));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let resp = ui.add(egui::TextEdit::singleline(&mut search).desired_width(230.0));
                    if resp.changed() {
                        searches.insert(title.to_string(), search.clone());
                    }
                    search_has_focus = resp.has_focus();
                    ui.label(txt("Search", 13.0, MUTED));
                });
            });
            ui.add_space(8.0);
            let avail_h = ui.available_height();
            if extras.is_empty() {
                Self::stats_table(ui, title, headers, rows, &indices, sorts, selections, anchors);
            } else {
                let side_w = 392.0f32;
                ui.horizontal(|ui| {
                    let main_w = (ui.available_width() - side_w - 12.0).max(200.0);
                    ui.allocate_ui_with_layout(Vec2::new(main_w, avail_h), egui::Layout::top_down(egui::Align::LEFT), |ui| {
                        Self::stats_table(ui, title, headers, rows, &indices, sorts, selections, anchors);
                    });
                    ui.separator();
                    ui.vertical(|ui| {
                        ui.set_width(380.0);
                        let each_h = (avail_h / extras.len() as f32 - 30.0).max(120.0);
                        for (eh, er) in extras {
                            ui.label(sb(eh[0].to_string(), 14.0, ACCENT));
                            egui::ScrollArea::vertical().max_height(each_h).id_salt(eh.join("|")).show(ui, |ui| {
                                for (idx, r) in er.iter().enumerate() {
                                    mini_row(ui, 380.0, idx % 2 == 1, r);
                                }
                            });
                            ui.add_space(12.0);
                        }
                    });
                });
            }
            if !search_has_focus && ui.input(|i| i.key_pressed(egui::Key::C) && i.modifiers.ctrl) {
                if let Some(sel) = selections.get(title) {
                    if !sel.is_empty() {
                        let mut text = headers.join("\t");
                        for &pos in sel {
                            if let Some(&orig) = indices.get(pos) {
                                text.push('\n');
                                text.push_str(&rows[orig].iter().map(|c| c.fmt()).collect::<Vec<_>>().join("\t"));
                            }
                        }
                        ui.ctx().copy_text(text);
                    }
                }
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn raw_tab(
        ui: &mut egui::Ui,
        all_rows: &[crate::analyse::CellRow],
        searches: &mut HashMap<String, String>,
        sorts: &mut HashMap<String, (usize, bool)>,
        raw_kind: &mut String,
        raw_selected: &mut Option<usize>,
        selections: &mut HashMap<String, Vec<usize>>,
        anchors: &mut HashMap<String, usize>,
    ) {
        egui::Frame::default().fill(BG).inner_margin(egui::Margin::same(12.0)).show(ui, |ui| {
            let mut counts: HashMap<String, usize> = HashMap::new();
            for r in all_rows {
                if let Some(Cell::Text(k)) = r.get(1) {
                    *counts.entry(k.clone()).or_default() += 1;
                }
            }
            let mut kinds: Vec<String> = counts.keys().cloned().collect();
            kinds.sort();
            let mut search = searches.entry("Raw Data".to_string()).or_default().clone();
            let q = search.trim().to_lowercase();
            let indices: Vec<usize> = all_rows.iter().enumerate()
                .filter(|(_, r)| raw_kind == "All events" || matches!(r.get(1), Some(Cell::Text(k)) if *k == *raw_kind))
                .filter(|(_, r)| q.is_empty() || r.iter().any(|c| c.fmt().to_lowercase().contains(&q)))
                .map(|(i, _)| i).collect();
            let mut search_has_focus = false;
            ui.horizontal(|ui| {
                ui.label(sb("Raw Data", 19.0, TEXT));
                let count_text = if indices.len() == all_rows.len() {
                    format!("{} rows", fmt_int(indices.len() as i64))
                } else {
                    format!("{} of {} rows", fmt_int(indices.len() as i64), fmt_int(all_rows.len() as i64))
                };
                ui.label(txt(count_text, 13.0, MUTED));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let resp = ui.add(egui::TextEdit::singleline(&mut search).desired_width(200.0));
                    if resp.changed() {
                        searches.insert("Raw Data".into(), search.clone());
                    }
                    search_has_focus = resp.has_focus();
                    ui.label(txt("Search", 13.0, MUTED));
                    ui.add_space(8.0);
                    let mut kind = raw_kind.clone();
                    egui::ComboBox::from_id_salt("raw_kind")
                        .selected_text(format!("{kind} ({})", if kind == "All events" { fmt_int(all_rows.len() as i64) } else { fmt_int(counts.get(&kind).copied().unwrap_or(0) as i64) }))
                        .width(220.0)
                        .show_ui(ui, |ui| {
                            if ui.selectable_value(&mut kind, "All events".to_string(), format!("All events ({})", fmt_int(all_rows.len() as i64))).clicked() {
                                *raw_selected = None;
                            }
                            for k in &kinds {
                                if ui.selectable_value(&mut kind, k.clone(), format!("{k} ({})", fmt_int(counts[k] as i64))).clicked() {
                                    *raw_selected = None;
                                }
                            }
                        });
                    if kind != *raw_kind {
                        *raw_kind = kind;
                    }
                    ui.label(txt("Event", 13.0, MUTED));
                });
            });
            ui.add_space(8.0);
            let headers: Vec<String> = ["Time", "Event", "Log Line", "Log File"].iter().map(|s| s.to_string()).collect();
            let table_h = (ui.available_height() - 110.0).max(150.0);
            let clicked = ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), table_h), egui::Layout::top_down(egui::Align::LEFT), |ui| {
                Self::stats_table(ui, "Raw Data", &headers, all_rows, &indices, sorts, selections, anchors)
            }).inner;
            if let Some(pos) = clicked {
                if let Some(&orig) = indices.get(pos) {
                    *raw_selected = Some(orig);
                }
            }
            if !search_has_focus && ui.input(|i| i.key_pressed(egui::Key::C) && i.modifiers.ctrl) {
                if let Some(sel) = selections.get("Raw Data") {
                    if !sel.is_empty() {
                        let mut text = headers.join("\t");
                        for &pos in sel {
                            if let Some(&orig) = indices.get(pos) {
                                text.push('\n');
                                text.push_str(&all_rows[orig].iter().map(|c| c.fmt()).collect::<Vec<_>>().join("\t"));
                            }
                        }
                        ui.ctx().copy_text(text);
                    }
                }
            }
            ui.add_space(8.0);
            ui.label(sb("Selected line (click a row; Ctrl+C copies it)", 14.0, ACCENT));
            egui::Frame::default().fill(CARD).inner_margin(egui::Margin::symmetric(8.0, 6.0)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                let detail = raw_selected.and_then(|i| all_rows.get(i))
                    .map(|r| format!("{}  \u{b7}  {}  \u{b7}  {}\n{}", r[0].fmt(), r[1].fmt(), r[3].fmt(), r[2].fmt()))
                    .unwrap_or_default();
                if detail.is_empty() {
                    ui.label(txt(" ", 13.0, MUTED));
                } else {
                    ui.label(RichText::new(detail).font(egui::FontId::new(14.0, FontFamily::Monospace)).color(TEXT));
                }
            });
        });
    }

    fn live_tab(&mut self, ui: &mut egui::Ui, st: &mut LiveState) {
        egui::Frame::default().fill(BG).inner_margin(egui::Margin::same(12.0)).show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.horizontal(|ui| {
                    let (dot, label) = match st.status.as_str() {
                        "live" => (GOOD, "LIVE"),
                        "connected" => (Color32::from_rgb(0xE8, 0xB0, 0x2B), "CONNECTED"),
                        "off" => (BAD, "TELEMETRY OFF"),
                        "nofolder" => (MUTED, "NO FOLDER"),
                        _ => (MUTED, "WAITING"),
                    };
                    ui.label(txt("●", 16.0, dot));
                    ui.label(sb(label, 14.0, TEXT));
                    if let Some(addr) = &st.addr {
                        ui.label(txt(addr.clone(), 13.0, MUTED));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(txt(format!("frames {} · seq {}", st.frames, st.header_seq.map(|v| v.to_string()).unwrap_or_else(|| "—".into())), 13.0, MUTED));
                    });
                });
                if st.status == "off" {
                    ui.add_space(10.0);
                    ui.label(txt("The game's telemetry feed is not switched on in USER.cfg. SC Stats can add the lines (your file is backed up first) — close the game, press the button, then restart Star Citizen.", 14.0, TEXT));
                    if ui.button("Switch on telemetry").clicked() {
                        self.enable_telemetry();
                    }
                    return;
                }
                if st.status == "waiting" || st.status == "nofolder" {
                    ui.add_space(10.0);
                    ui.label(txt("Waiting for Star Citizen's telemetry… Start the game (in-game, not just the launcher) and this tab fills in live.", 14.0, TEXT));
                    return;
                }
                if st.status == "connected" {
                    ui.add_space(10.0);
                    ui.label(txt("Connected to the game — waiting for the first frames (spawn in-game for actor/ship data).", 14.0, TEXT));
                }

                ui.add_space(8.0);
                egui::Frame::default().fill(CARD).inner_margin(egui::Margin::same(14.0)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(txt("aUEC BALANCE", 12.0, MUTED));
                    match st.balance {
                        Some(b) => {
                            ui.label(sb(fmt_int(b), 40.0, TEXT));
                            if let Some(base) = self.live_baseline {
                                let delta = b - base;
                                if delta != 0 {
                                    let col = if delta > 0 { GOOD } else { BAD };
                                    ui.label(txt(format!("{} since SC Stats was opened", fmt_delta(delta)), 14.0, col));
                                }
                            }
                            if let Some((wd, label)) = self.live_wipe_delta(b) {
                                if wd != 0 {
                                    let col = if wd > 0 { GOOD } else { BAD };
                                    ui.label(txt(format!("{} {}", fmt_delta(wd), label), 14.0, col));
                                }
                            }
                        }
                        None => {
                            ui.label(sb("—", 40.0, TEXT));
                            ui.label(txt("No balance frame yet.", 13.0, MUTED));
                        }
                    }
                    if let Some(crime) = st.crime_stat {
                        if crime > 0 {
                            ui.label(txt(format!("⚠ Crime stat {crime}"), 13.0, BAD));
                        }
                    }
                });

                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    panel_actor(ui, st, &self.handle);
                    panel_vitals(ui, st);
                    panel_ship(ui, st);
                    panel_flight(ui, st);
                    panel_weapons(ui, st);
                    panel_game(ui, st);
                });

                if st.contract_title.is_some() || st.contract_objective.is_some() {
                    ui.add_space(8.0);
                    card_frame(ui).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(sb("TRACKED CONTRACT", 14.0, TEXT));
                        if let Some(t) = &st.contract_title {
                            ui.label(sb(t.clone(), 17.0, TEXT));
                        }
                        if let Some(g) = &st.contract_giver {
                            ui.label(txt(format!("from {g}"), 14.0, TEXT));
                        }
                        if let Some(o) = &st.contract_objective {
                            ui.label(txt(o.clone(), 14.0, TEXT));
                        }
                        if let (Some(done), Some(total)) = (st.contract_done, st.contract_total) {
                            if total > 0 {
                                ui.add(egui::ProgressBar::new(done as f32 / total as f32).text(format!("{done} / {total} objectives")));
                            }
                        }
                        if let Some(ends) = st.contract_ends_ms {
                            let left_ms = ends - chrono::Utc::now().timestamp_millis();
                            if left_ms > 0 {
                                let mins = left_ms / 60_000;
                                ui.label(txt(format!("ends in {}h {}m", mins / 60, mins % 60), 13.0, MUTED));
                            } else {
                                ui.label(txt("ended", 13.0, MUTED));
                            }
                        }
                    });
                }

                if !st.events.is_empty() {
                    ui.add_space(8.0);
                    card_frame(ui).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(sb("EVENTS", 14.0, TEXT));
                        egui::ScrollArea::vertical().max_height(170.0).id_salt("live_events").stick_to_bottom(true).show(ui, |ui| {
                            for (t, name) in st.events.iter() {
                                ui.label(txt(format!("{t}  {name}"), 13.0, TEXT));
                            }
                        });
                    });
                }
            });
        });
    }
}

fn all_rows_len(rows: &[&crate::analyse::CellRow]) -> usize {
    rows.len()
}

fn card_frame(ui: &egui::Ui) -> egui::Frame {
    let _ = ui;
    egui::Frame::default().fill(CARD).inner_margin(egui::Margin::same(12.0))
}

fn mini_row(ui: &mut egui::Ui, width: f32, alt: bool, row: &[Cell]) {
    let fill = if alt { ROW_ALT } else { PANEL };
    egui::Frame::default().fill(fill).inner_margin(egui::Margin::symmetric(6.0, 3.0)).show(ui, |ui| {
        ui.set_width(width - 12.0);
        ui.horizontal(|ui| {
            if let Some(first) = row.first() {
                ui.add(egui::Label::new(txt(first.fmt(), 13.0, TEXT)).truncate());
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                for c in row.iter().skip(1) {
                    ui.label(txt(c.fmt(), 13.0, TEXT));
                }
            });
        });
    });
}

fn fmt_delta(d: i64) -> String {
    format!("{}{}", if d >= 0 { "+" } else { "-" }, fmt_int(d.unsigned_abs() as i64))
}

fn live_chip_text(app: &App, st: &LiveState) -> (String, Color32) {
    match st.status.as_str() {
        "off" => ("aUEC live: telemetry off".into(), MUTED),
        "nofolder" => ("aUEC live: —".into(), MUTED),
        "waiting" => ("aUEC live: waiting for Star Citizen…".into(), MUTED),
        _ => match st.balance {
            Some(b) => {
                let delta = app.live_baseline.map(|base| b - base).unwrap_or(0);
                let col = if delta > 0 { GOOD } else if delta < 0 { BAD } else { TEXT };
                let dtext = if delta != 0 { format!(" ({})", fmt_delta(delta)) } else { String::new() };
                (format!("aUEC live: {}{dtext}", fmt_int(b)), col)
            }
            None => ("aUEC live: connected…".into(), MUTED),
        },
    }
}

fn live_overview_line(app: &App, st: &LiveState) -> (String, Color32) {
    match st.status.as_str() {
        "off" => ("Live aUEC balance: telemetry is not switched on in USER.cfg — use “Switch on telemetry” below, then restart Star Citizen.".into(), MUTED),
        "nofolder" => ("Live aUEC balance: —".into(), MUTED),
        "waiting" => ("Live aUEC balance: waiting for Star Citizen…".into(), MUTED),
        _ => match st.balance {
            Some(b) => {
                let delta = app.live_baseline.map(|base| b - base).unwrap_or(0);
                let col = if delta > 0 { GOOD } else if delta < 0 { BAD } else { TEXT };
                let dtext = if delta != 0 { format!(" ({})", fmt_delta(delta)) } else { String::new() };
                let wipe_text = match app.live_wipe_delta(b) {
                    Some((wd, label)) if wd != 0 => format!(" ({} {})", fmt_delta(wd), label),
                    _ => String::new(),
                };
                (format!("Live aUEC balance: {}{dtext}{wipe_text}", fmt_int(b)), col)
            }
            None => ("Live aUEC balance: connected…".into(), MUTED),
        },
    }
}

fn kv(ui: &mut egui::Ui, k: &str, v: &str) {
    ui.horizontal(|ui| {
        ui.label(txt(k.to_string(), 13.0, MUTED));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(txt(v.to_string(), 13.0, TEXT));
        });
    });
}

fn gauge_bar(ui: &mut egui::Ui, label: &str, g: Option<(f32, f32)>, unit: &str) {
    match g {
        Some((cur, max)) if max > 0.0 => {
            let frac = (cur / max).clamp(0.0, 1.0);
            let text = format!("{label}: {cur:.0}{unit} / {max:.0}{unit}");
            ui.add(egui::ProgressBar::new(frac).text(text));
        }
        Some((cur, _)) => {
            ui.label(txt(format!("{label}: {cur:.0}{unit}"), 13.0, TEXT));
        }
        None => {}
    }
}

fn clean_seat(s: &str) -> String {
    let trimmed = s.trim();
    let parts: Vec<&str> = trimmed.split('_').collect();
    if parts.len() >= 3 && parts.last().map(|x| x.chars().all(|c| c.is_ascii_digit())).unwrap_or(false) {
        parts[..parts.len() - 1].join("_")
    } else {
        trimmed.to_string()
    }
}

fn panel_frame(ui: &mut egui::Ui) -> egui::Frame {
    let _ = ui;
    egui::Frame::default().fill(CARD).inner_margin(egui::Margin::same(12.0))
}

fn panel_actor(ui: &mut egui::Ui, st: &LiveState, fallback_name: &str) {
    panel_frame(ui).show(ui, |ui| {
        ui.set_width(330.0);
        ui.vertical(|ui| {
            ui.label(sb("ACTOR", 14.0, TEXT));
            match &st.player_name {
                Some(n) => kv(ui, "Player", n),
                None if !fallback_name.is_empty() => kv(ui, "Player", fallback_name),
                None => {}
            }
            if let (Some(l), Some(c)) = (&st.locomotion, &st.crew_role) {
                kv(ui, "State", &format!("{l} · {c}"));
            } else if let Some(l) = &st.locomotion { kv(ui, "State", l); }
            if let Some(s) = &st.seat_name {
                if !s.is_empty() { kv(ui, "Seat", &clean_seat(s)); }
            }
            if let Some(m) = &st.operator_mode { kv(ui, "Mode", m); }
            if !st.location_path.is_empty() {
                kv(ui, "Location", &st.location_path.join(" › "));
            }
            if let Some(j) = &st.jurisdiction { kv(ui, "Jurisdiction", j); }
            if let Some(a) = st.armistice {
                kv(ui, "Armistice zone", if a { "yes" } else { "no" });
            }
            if let Some(c) = st.crime_stat {
                if c > 0 { ui.label(txt(format!("Crime stat {c}"), 13.0, BAD)); }
            }
            if st.player_name.is_none() && fallback_name.is_empty() && st.locomotion.is_none() {
                ui.label(txt("No actor data yet — spawn in-game.", 13.0, MUTED));
            }
        });
    });
}

fn panel_vitals(ui: &mut egui::Ui, st: &LiveState) {
    panel_frame(ui).show(ui, |ui| {
        ui.set_width(330.0);
        ui.vertical(|ui| {
            ui.label(sb("VITALS", 14.0, TEXT));
            gauge_bar(ui, "Health", st.health, "");
            gauge_bar(ui, "Oxygen", st.oxygen, "");
            gauge_bar(ui, "Hunger", st.hunger, "");
            gauge_bar(ui, "Thirst", st.thirst, "");
            if let Some((c, m)) = st.body_temp {
                ui.label(txt(format!("Body temperature: {c:.1} / {m:.0}"), 13.0, TEXT));
            }
            if let Some(v) = st.heart_rate { kv(ui, "Heart rate", &format!("{v:.0} bpm")); }
            if let Some(v) = st.gravity { kv(ui, "Gravity", &format!("{v:.2} g")); }
            if let Some(v) = st.pressure { kv(ui, "Pressure", &format!("{v:.1}")); }
            if let Some(t) = st.env_temp { kv(ui, "Outside temp", &format!("{t:.1} °C")); }
            if let Some(r) = st.env_radiation {
                if r > 0.0 { kv(ui, "Radiation", &format!("{r:.2}")); }
            }
            if let Some(b) = st.env_breathable { kv(ui, "Breathable", if b { "yes" } else { "no" }); }
            if let Some(i) = st.intoxication {
                if i > 0 { kv(ui, "Intoxication", &i.to_string()); }
            }
            if st.health.is_none() {
                ui.label(txt("No vitals yet.", 13.0, MUTED));
            }
        });
    });
}

fn panel_ship(ui: &mut egui::Ui, st: &LiveState) {
    panel_frame(ui).show(ui, |ui| {
        ui.set_width(330.0);
        ui.vertical(|ui| {
            ui.label(sb("SHIP", 14.0, TEXT));
            if let Some(n) = &st.ship_name {
                ui.label(sb(n.clone(), 17.0, TEXT));
            }
            if let Some(c) = &st.ship_class {
                let mfr = st.ship_manufacturer.clone().unwrap_or_default();
                let class_text = if mfr.is_empty() { c.clone() } else { format!("{mfr} {c}") };
                kv(ui, "Class", &class_text);
            }
            if let Some(t) = &st.ship_type { kv(ui, "Type", t); }
            if let Some(h) = st.ship_health {
                let (val, text) = if h <= 1.0 { (h, format!("{:.0}%", h * 100.0)) } else { ((h / 100.0).clamp(0.0, 1.0), format!("{h:.0}%")) };
                ui.add(egui::ProgressBar::new(val.clamp(0.0, 1.0)).text(format!("Hull {text}")));
            }
            if let Some(lv) = st.shields_level {
                let (val, text) = if lv <= 1.0 { (lv, format!("{:.0}%", lv * 100.0)) } else { ((lv / 100.0).clamp(0.0, 1.0), format!("{lv:.0}%")) };
                ui.add(egui::ProgressBar::new(val.clamp(0.0, 1.0)).text(format!("Shields {text}")));
            }
            if let Some(m) = &st.master_mode {
                let sp = if st.spooled.unwrap_or(false) { " · spooled" } else { "" };
                kv(ui, "Master mode", &format!("{m}{sp}"));
            }
            if let Some(l) = st.is_landed { kv(ui, "Landed", if l { "yes" } else { "no" }); }
            if let Some(g) = &st.gear { kv(ui, "Gear", g); }
            if let Some(v) = &st.vtol { kv(ui, "VTOL", v); }
            if let Some(d) = &st.door_open { kv(ui, "Doors", d); }
            if let Some(d) = &st.door_lock { kv(ui, "Locks", d); }
            if let Some(l) = st.lights { kv(ui, "Lights", if l { "on" } else { "off" }); }
            if !st.annunciators.is_empty() {
                let warn: Vec<&(String, String)> = st.annunciators.iter().filter(|(_, s)| s != "Nominal" && s != "Off").collect();
                if !warn.is_empty() {
                    ui.separator();
                    for (n, s) in warn {
                        let col = if s.contains("Major") { BAD } else { Color32::from_rgb(0xE8, 0xB0, 0x2B) };
                        ui.label(txt(format!("{n}: {s}"), 13.0, col));
                    }
                }
            }
            if !st.power.is_empty() {
                ui.separator();
                ui.label(sb("Power", 13.0, TEXT));
                for (name, on) in &st.power {
                    let col = if *on { GOOD } else { MUTED };
                    ui.label(txt(format!("{} {}", if *on { "●" } else { "○" }, name), 13.0, col));
                }
            }
            if st.ship_name.is_none() {
                ui.label(txt("No ship — get in a seat.", 13.0, MUTED));
            }
        });
    });
}

fn compass(deg: f32) -> String {
    const DIRS: [&str; 16] = ["N", "NNE", "NE", "ENE", "E", "ESE", "SE", "SSE", "S", "SSW", "SW", "WSW", "W", "WNW", "NW", "NNW"];
    let d = deg.rem_euclid(360.0);
    DIRS[((d / 22.5).round() as usize) % 16].to_string()
}

fn panel_flight(ui: &mut egui::Ui, st: &LiveState) {
    panel_frame(ui).show(ui, |ui| {
        ui.set_width(330.0);
        ui.vertical(|ui| {
            ui.label(sb("FLIGHT", 14.0, TEXT));
            if let Some(v) = st.speed { kv(ui, "Speed", &format!("{v:.0} m/s · {:.0} km/h", v * 3.6)); }
            if let Some(v) = st.heading {
                let deg = v.to_degrees();
                kv(ui, "Heading", &format!("{:.0}° {}", deg.rem_euclid(360.0), compass(deg)));
            }
            if let Some(v) = st.altitude { kv(ui, "Altitude", &format!("{v:.0} m")); }
            if let Some(v) = st.radar_altitude { kv(ui, "Radar alt", &format!("{v:.0} m")); }
            if let Some(v) = st.vertical_speed { kv(ui, "Vert speed", &format!("{v:+.1} m/s")); }
            if let Some(v) = st.density { kv(ui, "Atmo density", &format!("{v:.2}")); }
            gauge_bar(ui, "Hydrogen fuel", st.hydrogen, "%");
            gauge_bar(ui, "Quantum fuel", st.quantum_fuel, "%");
            if let Some(r) = st.boost_reserves {
                ui.add(egui::ProgressBar::new(r.clamp(0.0, 1.0)).text(format!("Boost reserves {:.0}%{}", r * 100.0, if st.boost_engaged.unwrap_or(false) { " · ENGAGED" } else { "" })));
            }
            if let Some(g) = st.g_meter {
                ui.label(txt(format!("G-force: {:.2}", g.0), 13.0, TEXT));
            }
            if let Some(q) = &st.qt_state {
                ui.separator();
                ui.label(sb("QUANTUM", 13.0, TEXT));
                kv(ui, "State", q);
                if let Some(d) = &st.qt_destination { kv(ui, "To", d); }
                if let Some(v) = st.qt_spool { ui.add(egui::ProgressBar::new(v.clamp(0.0, 1.0)).text("Spool")); }
                if let Some(v) = st.qt_calibration { ui.add(egui::ProgressBar::new(v.clamp(0.0, 1.0)).text("Calibration")); }
                if let Some(e) = st.qt_eta { if e > 0.0 { kv(ui, "ETA", &format!("{e:.0} s")); } }
                if let Some(r) = st.qt_remaining_m {
                    if r >= 1000.0 {
                        kv(ui, "Remaining", &format!("{:.1} km", r / 1000.0));
                    } else if r > 0.0 {
                        kv(ui, "Remaining", &format!("{r:.0} m"));
                    }
                }
            }
            if st.speed.is_none() && st.heading.is_none() && st.altitude.is_none() {
                ui.label(txt("No flight data yet.", 13.0, MUTED));
            }
        });
    });
}

fn panel_weapons(ui: &mut egui::Ui, st: &LiveState) {
    panel_frame(ui).show(ui, |ui| {
        ui.set_width(330.0);
        ui.vertical(|ui| {
            ui.label(sb("WEAPONS", 14.0, TEXT));
            if let Some(p) = &st.preset_name {
                kv(ui, "Preset", p);
            }
            if let Some(g) = st.gimbals_locked {
                kv(ui, "Gimbals locked", if g { "yes" } else { "no" });
            }
            for w in &st.weapons {
                ui.horizontal(|ui| {
                    ui.label(txt(w.name.clone(), 13.0, TEXT));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if w.ready {
                            ui.label(txt("READY", 13.0, GOOD));
                        }
                        if w.powered {
                            ui.label(txt("PWR", 13.0, ACCENT));
                        }
                    });
                });
            }
            if !st.countermeasures.is_empty() {
                ui.separator();
                for (name, amt) in &st.countermeasures {
                    kv(ui, name, &amt.to_string());
                }
            }
            if st.weapons.is_empty() {
                ui.label(txt("No weapons read yet.", 13.0, MUTED));
            }
        });
    });
}

fn panel_game(ui: &mut egui::Ui, st: &LiveState) {
    panel_frame(ui).show(ui, |ui| {
        ui.set_width(330.0);
        ui.vertical(|ui| {
            ui.label(sb("GAME", 14.0, TEXT));
            if let Some(s) = &st.game_state { kv(ui, "State", s); }
            if let Some(m) = &st.game_mode {
                if !m.is_empty() { kv(ui, "Mode", m); }
            }
            if let Some(m) = st.menu_open { kv(ui, "Menu open", if m { "yes" } else { "no" }); }
            if let Some(f) = st.fps { kv(ui, "FPS", &format!("{f:.0}")); }
            if let Some(f) = st.frame_ms { kv(ui, "Frame", &format!("{f:.1} ms")); }
            if let Some(p) = st.ping_ms { kv(ui, "Ping", &format!("{p:.0} ms")); }
            if let Some(p) = st.packet_loss {
                if p > 0.0 { kv(ui, "Packet loss", &format!("{p:.1}%")); }
            }
            if let Some(s) = &st.shard_name {
                if !s.is_empty() { kv(ui, "Shard", s); }
            }
            if let Some(v) = st.turret_light {
                if v { kv(ui, "Turret light amp", "on"); }
            }
            if st.game_state.is_none() {
                ui.label(txt("No game data yet.", 13.0, MUTED));
            }
        });
    });
}

pub fn run() -> i32 {
    if !crate::platform::claim_single_instance("Local\\SCStatsRustWindow") {
        crate::platform::focus_window("SC Stats");
        return 0;
    }
    // Open in the background while Star Citizen is running so the window never
    // steals focus from the game; a normal desktop launch still focuses as usual.
    let game_open = crate::platform::find_game_pid().is_some();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("SC Stats")
            .with_inner_size([1200.0, 780.0])
            .with_min_inner_size([760.0, 520.0])
            .with_active(!game_open),
        ..Default::default()
    };
    match eframe::run_native(
        "SC Stats",
        options,
        Box::new(|cc| Ok(Box::new(App::new(cc)))),
    ) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("SC Stats (Rust) failed to start: {e}");
            1
        }
    }
}
