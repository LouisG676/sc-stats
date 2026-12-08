//! Small Windows helpers: find the game process, single-instance mutexes, focusing an
//! existing window, and locating the Star Citizen LIVE folder.

use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{GetLastError, HANDLE, HINSTANCE, HWND, POINT};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use std::os::windows::process::CommandExt;

use windows::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcess, OpenEventW, OpenMutexW, OpenProcess, QueryFullProcessImageNameW,
    SetEvent, SetPriorityClass, IDLE_PRIORITY_CLASS, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, IsIconic, MessageBoxW, SetForegroundWindow, ShowWindow, MB_ICONINFORMATION, MB_OK,
    MB_SETFOREGROUND, MB_YESNO, SW_RESTORE,
};
use windows::core::PCWSTR;

pub const GAME_EXE: &str = "StarCitizen.exe";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn with_process_table<F: FnMut(&PROCESSENTRY32W) -> bool>(mut f: F) -> bool {
    unsafe {
        let snap = match CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) {
            Ok(h) => h,
            Err(_) => return false,
        };
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut found = false;
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                if f(&entry) {
                    found = true;
                    break;
                }
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = windows::Win32::Foundation::CloseHandle(snap);
        found
    }
}

fn exe_name(entry: &PROCESSENTRY32W) -> String {
    let end = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
    String::from_utf16_lossy(&entry.szExeFile[..end])
}

/// PID of the running game, if any.
pub fn find_game_pid() -> Option<u32> {
    let mut pid = None;
    with_process_table(|e| {
        if exe_name(e).eq_ignore_ascii_case(GAME_EXE) {
            pid = Some(e.th32ProcessID);
            true
        } else {
            false
        }
    });
    pid
}

fn process_image_path(pid: u32) -> Option<PathBuf> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = vec![0u16; 1024];
        let mut size = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut size,
        )
        .is_ok();
        let _ = windows::Win32::Foundation::CloseHandle(handle);
        if ok {
            Some(PathBuf::from(String::from_utf16_lossy(&buf[..size as usize])))
        } else {
            None
        }
    }
}

/// The LIVE folder of the running game (...\\LIVE\\Bin64\\StarCitizen.exe -> ...\\LIVE).
pub fn running_game_folder() -> Option<PathBuf> {
    let pid = find_game_pid()?;
    let exe = process_image_path(pid)?;
    let bin64 = exe.parent()?;
    if bin64.file_name().map(|n| n.to_string_lossy().eq_ignore_ascii_case("Bin64")).unwrap_or(false) {
        bin64.parent().map(|p| p.to_path_buf())
    } else {
        Some(bin64.to_path_buf())
    }
}

/// Hold a named mutex for the lifetime of the process. Returns false when another copy
/// already holds it (GetLastError == ERROR_ALREADY_EXISTS, 183). The HANDLE is leaked on
/// purpose: it must stay open while the app lives, and the OS closes it at exit.
pub fn claim_single_instance(name: &str) -> bool {
    let wide_name = wide(name);
    unsafe {
        match CreateMutexW(None, false, PCWSTR(wide_name.as_ptr())) {
            Ok(_handle) => GetLastError().0 != 183,
            Err(_) => true, // could not ask: let the caller proceed rather than block forever
        }
    }
}

/// Bring an existing top-level window to the front (restoring it if minimised).
pub fn focus_window(title: &str) -> bool {
    let wide_title = wide(title);
    unsafe {
        let hwnd: HWND = match FindWindowW(PCWSTR::null(), PCWSTR(wide_title.as_ptr())) {
            Ok(h) if !h.is_invalid() => h,
            _ => return false,
        };
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        // AllowSetForegroundWindow would be needed across processes in some cases; windows
        // from the same desktop usually foreground fine from a fresh process start.
        SetForegroundWindow(hwnd).as_bool()
    }
}

/// True when the process still exists and has not exited (STILL_ACTIVE).
pub fn process_alive(pid: u32) -> bool {
    unsafe {
        let h = match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(h) => h,
            Err(_) => return false,
        };
        let mut code: u32 = 0;
        let ok = windows::Win32::System::Threading::GetExitCodeProcess(h, &mut code).is_ok();
        let _ = windows::Win32::Foundation::CloseHandle(h);
        ok && code == 259 // STILL_ACTIVE
    }
}

pub fn set_idle_priority() {
    unsafe {
        let _ = SetPriorityClass(GetCurrentProcess(), IDLE_PRIORITY_CLASS);
    }
}

/// True when a named mutex already exists (another copy is running), without claiming it.
pub fn mutex_exists(name: &str) -> bool {
    let w = wide(name);
    unsafe {
        match OpenMutexW(windows::Win32::System::Threading::SYNCHRONIZATION_ACCESS_RIGHTS(0x0010_0000), false, PCWSTR(w.as_ptr())) {
            Ok(h) => {
                let _ = windows::Win32::Foundation::CloseHandle(h);
                true
            }
            Err(_) => false,
        }
    }
}

/// Signal a named event (no-op when nobody opened it), like the Python app's events.
pub fn signal_event(name: &str) {
    let w = wide(name);
    unsafe {
        if let Ok(h) = OpenEventW(windows::Win32::System::Threading::SYNCHRONIZATION_ACCESS_RIGHTS(0x2), false, PCWSTR(w.as_ptr())) { // EVENT_MODIFY_STATE
            let _ = SetEvent(h);
            let _ = windows::Win32::Foundation::CloseHandle(h);
        }
    }
}

/// A simple information popup (the tray watcher's "SC Stats updated" notice).
pub fn popup(title: &str, text: &str) {
    let t = wide(title);
    let x = wide(text);
    unsafe {
        let _ = MessageBoxW(None, PCWSTR(x.as_ptr()), PCWSTR(t.as_ptr()),
                            MB_OK | MB_ICONINFORMATION | MB_SETFOREGROUND);
    }
}

/// A yes/no question popup. Returns true only for Yes.
pub fn ask_yes_no(title: &str, text: &str) -> bool {
    let t = wide(title);
    let x = wide(text);
    unsafe {
        let r = MessageBoxW(None, PCWSTR(x.as_ptr()), PCWSTR(t.as_ptr()),
                            MB_YESNO | MB_ICONINFORMATION | MB_SETFOREGROUND);
        r.0 == 6 // IDYES
    }
}

pub fn open_url(url: &str) {
    let _ = std::process::Command::new("rundll32")
        .args(["url.dll,FileProtocolHandler", url])
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .spawn();
}

/// Start this exe again, detached at below-normal priority (watcher/GUI spawns).
pub fn spawn_detached(args: &[&str]) {
    spawn_detached_flags(args, 0x0000_4008); // DETACHED_PROCESS | BELOW_NORMAL_PRIORITY_CLASS
}

pub fn spawn_detached_flags(args: &[&str], flags: u32) {
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe)
            .args(args)
            .current_dir(crate::config::app_dir())
            .creation_flags(flags)
            .spawn();
    }
}

fn window_class(hwnd: windows::Win32::Foundation::HWND) -> String {
    let mut buf = vec![0u16; 256];
    let len = unsafe { windows::Win32::UI::WindowsAndMessaging::GetClassNameW(hwnd, &mut buf) };
    if len <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..len as usize])
}

/// True when a fullscreen app (a window covering ~the whole display) is on this monitor.
/// Scans the window z-order for any visible top-level window covering >=90% of the
/// monitor (excluding our own just-created window, which winit centres on the
/// primary display and would otherwise mask the game underneath it).
pub fn monitor_has_fullscreen(hmon: windows::Win32::Graphics::Gdi::HMONITOR) -> bool {
    use windows::Win32::Foundation::{BOOL, LPARAM, POINT};
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITORINFO};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindow, GetWindowRect, GetWindowThreadProcessId, IsWindowVisible, GW_OWNER,
    };
    #[repr(C)]
    struct Scan {
        mon_left: i32,
        mon_top: i32,
        mon_right: i32,
        mon_bottom: i32,
        our_pid: u32,
        found: bool,
    }
    unsafe extern "system" fn cb(hwnd: windows::Win32::Foundation::HWND, lparam: LPARAM) -> BOOL {
        let scan = &mut *(lparam.0 as *mut Scan);
        if scan.found {
            return BOOL(0);
        }
        if !IsWindowVisible(hwnd).as_bool() {
            return BOOL(1);
        }
        if GetWindow(hwnd, GW_OWNER).map(|w| !w.is_invalid()).unwrap_or(false) {
            return BOOL(1); // owned popup/dialog window
        }
        let mut wr = windows::Win32::Foundation::RECT::default();
        if GetWindowRect(hwnd, &mut wr).is_err() {
            return BOOL(1);
        }
        let mon_w = (scan.mon_right - scan.mon_left) as f32;
        let mon_h = (scan.mon_bottom - scan.mon_top) as f32;
        let w = (wr.right - wr.left) as f32;
        let h = (wr.bottom - wr.top) as f32;
        if w < mon_w * 0.9 || h < mon_h * 0.9 {
            return BOOL(1);
        }
        let cx = (scan.mon_left + scan.mon_right) / 2;
        let cy = (scan.mon_top + scan.mon_bottom) / 2;
        if cx < wr.left || cx > wr.right || cy < wr.top || cy > wr.bottom {
            return BOOL(1);
        }
        let class = window_class(hwnd);
        if matches!(class.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd") || class.is_empty() {
            return BOOL(1);
        }
        let mut pid: u32 = 0;
        let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == scan.our_pid {
            return BOOL(1);
        }
        scan.found = true;
        BOOL(0)
    }
    unsafe {
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if !GetMonitorInfoW(hmon, &mut info).as_bool() {
            return false;
        }
        let mut scan = Scan {
            mon_left: info.rcMonitor.left,
            mon_top: info.rcMonitor.top,
            mon_right: info.rcMonitor.right,
            mon_bottom: info.rcMonitor.bottom,
            our_pid: std::process::id(),
            found: false,
        };
        let _ = EnumWindows(Some(cb), LPARAM(&mut scan as *mut _ as isize));
        scan.found
    }
}

/// The monitor to open on: the mouse's monitor, unless a fullscreen app covers it -
/// then the primary display, then any other display without one. Falls back to the
/// mouse's monitor when every display has a fullscreen app.
pub fn pick_open_monitor() -> windows::Win32::Graphics::Gdi::HMONITOR {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetCursorPos, GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
        SM_YVIRTUALSCREEN,
    };
    unsafe {
        let mut pt = POINT::default();
        let cursor_mon = if GetCursorPos(&mut pt).is_ok() {
            MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST)
        } else {
            MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY)
        };
        if !monitor_has_fullscreen(cursor_mon) {
            return cursor_mon;
        }
        let primary = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        if !monitor_has_fullscreen(primary) {
            return primary;
        }
        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        let mut y = vy;
        while y < vy + vh {
            let mut x = vx;
            while x < vx + vw {
                let m = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
                if !monitor_has_fullscreen(m) {
                    return m;
                }
                x += 256;
            }
            y += 256;
        }
        cursor_mon
    }
}

pub const DEFAULT_DIRS: [&str; 4] = [
    r"C:\Program Files\Roberts Space Industries\StarCitizen\LIVE",
    r"D:\Program Files\Roberts Space Industries\StarCitizen\LIVE",
    r"C:\Roberts Space Industries\StarCitizen\LIVE",
    r"D:\Roberts Space Industries\StarCitizen\LIVE",
];

const LIVE_SUBPATHS: [&str; 6] = [
    r"Program Files\Roberts Space Industries\StarCitizen\LIVE",
    r"Program Files (x86)\Roberts Space Industries\StarCitizen\LIVE",
    r"Roberts Space Industries\StarCitizen\LIVE",
    r"RSI\StarCitizen\LIVE",
    r"StarCitizen\LIVE",
    r"Games\StarCitizen\LIVE",
];

fn drives() -> Vec<PathBuf> {
    // Fixed drives only (skips network/CD/card readers), like the Python app.
    extern "system" {
        fn GetLogicalDrives() -> u32;
        fn GetDriveTypeW(path: *const u16) -> u32;
    }
    let mut out = Vec::new();
    unsafe {
        let mask = GetLogicalDrives();
        for i in 0..26 {
            if mask & (1u32 << i) != 0 {
                let root = format!("{}:\\", (b'A' + i as u8) as char);
                let wide_root: Vec<u16> = root.encode_utf16().chain(std::iter::once(0)).collect();
                if GetDriveTypeW(wide_root.as_ptr()) == 3 { // DRIVE_FIXED
                    out.push(PathBuf::from(root));
                }
            }
        }
    }
    out
}

const SKIP_DIRS: [&str; 20] = [
    "windows", "windows.old", "boot", "efi", "recovery", "programdata", "perflogs", "msocache",
    "system volume information", "config.msi", "windowsapps", "appdata", "documents and settings",
    "$recycle.bin", "$winreagent", "$windows.~bt", "$windows.~ws", "$sysreset", "onedrivetemp",
    "node_modules",
];

fn last_played(path: &Path) -> std::time::SystemTime {
    let mut best = std::time::SystemTime::UNIX_EPOCH;
    for f in [path.join("Game.log"), path.join("Bin64").join("StarCitizen.exe")] {
        if let Ok(m) = std::fs::metadata(&f) {
            if let Ok(t) = m.modified() {
                if t > best {
                    best = t;
                }
            }
        }
    }
    best
}

/// LIVE folders mentioned in the RSI Launcher's own logs/settings, newest files first.
fn launcher_recorded_folders() -> Vec<PathBuf> {
    use std::sync::OnceLock;
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r#"(?i)([A-Za-z]:(?:\\|/)[^\"'()<>|*?,;\r\n]{0,200}?StarCitizen(?:\\|/)LIVE)"#).unwrap());
    let appdata = std::env::var("APPDATA").unwrap_or_default();
    let base = Path::new(&appdata).join("rsilauncher");
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    for folder in [base.join("logs"), base.clone()] {
        if let Ok(entries) = std::fs::read_dir(&folder) {
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().to_lowercase();
                let path = e.path();
                let Ok(meta) = std::fs::metadata(&path) else { continue };
                if meta.is_file() && (name.contains(".log") || name.ends_with(".json")) && meta.len() < 50 * 1024 * 1024 {
                    let mtime = meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                    files.push((mtime, path));
                }
            }
        }
    }
    files.sort_by(|a, b| b.0.cmp(&a.0));
    let mut out = Vec::new();
    for (_, path) in files {
        let Ok(bytes) = std::fs::read(&path) else { continue };
        let text = String::from_utf8_lossy(&bytes);
        for m in re.find_iter(&text) {
            // Python's lookahead: the next character must not be alphanumeric.
            let next_is_alnum = text[m.end()..].chars().next().map(|c| c.is_ascii_alphanumeric()).unwrap_or(false);
            if !next_is_alnum {
                let cleaned = m.as_str().replace("\\\\", "\\").replace('/', "\\");
                out.push(PathBuf::from(cleaned));
            }
        }
    }
    out
}

fn is_live(path: &Path) -> bool {
    crate::parser::is_live_folder(path)
}

/// Search for StarCitizen\LIVE folders: running game, RSI Launcher records, usual
/// installs, then a BFS sweep 3 folders deep per fixed drive (only if the quick
/// checks found nothing), then deeper (6) only if that also found nothing.
/// Returns [(path, how found)] most recently played first.
pub fn find_live_folders_full() -> Vec<(PathBuf, String)> {
    use std::collections::{HashMap, VecDeque};
    use std::os::windows::fs::MetadataExt;
    let mut found: HashMap<String, (PathBuf, String)> = HashMap::new();
    let mut add = |found: &mut HashMap<String, (PathBuf, String)>, path: PathBuf, how: &str| {
        let key = path.to_string_lossy().to_lowercase();
        if !found.contains_key(&key) && is_live(&path) {
            found.insert(key, (path, how.to_string()));
        }
    };
    if let Some(f) = running_game_folder() {
        add(&mut found, f, "running game");
    }
    for p in launcher_recorded_folders() {
        add(&mut found, p, "RSI Launcher");
    }
    let drive_list = drives();
    for d in &drive_list {
        for sub in LIVE_SUBPATHS {
            add(&mut found, d.join(sub), "usual install folder");
        }
    }
    if found.is_empty() {
        let start = std::time::Instant::now();
        let time_limit = std::time::Duration::from_secs(120);
        let mut frontier: Vec<(PathBuf, usize)> = Vec::new();
        let mut sweep = |queue: &mut VecDeque<(PathBuf, usize)>, max_depth: usize,
                         frontier: &mut Vec<(PathBuf, usize)>, stop_when_found: bool,
                         found: &mut HashMap<String, (PathBuf, String)>| {
            while let Some((folder, depth)) = queue.pop_front() {
                if start.elapsed() > time_limit {
                    return;
                }
                if stop_when_found && !found.is_empty() {
                    return;
                }
                let Ok(entries) = std::fs::read_dir(&folder) else { continue };
                for e in entries.flatten() {
                    let path = e.path();
                    let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
                    if !meta.file_type().is_dir() {
                        continue;
                    }
                    let attrs = meta.file_attributes();
                    let name = e.file_name().to_string_lossy().to_lowercase();
                    if SKIP_DIRS.contains(&name.as_str())
                        || name.starts_with('$') || name.starts_with('.')
                        || attrs & (0x2 | 0x4 | 0x400) != 0 {
                        continue;
                    }
                    let level = depth + 1;
                    if name == "starcitizen" {
                        let drive_letter = path.to_string_lossy().chars().next().unwrap_or('?');
                        add(found, path.join("LIVE"), &format!("found on drive {drive_letter}:"));
                    } else if level < max_depth {
                        queue.push_back((path, level));
                    } else {
                        frontier.push((path, level));
                    }
                }
            }
        };
        for d in &drive_list {
            if !found.is_empty() {
                break;
            }
            let mut q: VecDeque<(PathBuf, usize)> = VecDeque::new();
            q.push_back((d.clone(), 0));
            sweep(&mut q, 3, &mut frontier, false, &mut found);
        }
        if found.is_empty() && !frontier.is_empty() {
            let mut q: VecDeque<(PathBuf, usize)> = frontier.into_iter().collect();
            let mut sink: Vec<(PathBuf, usize)> = Vec::new();
            sweep(&mut q, 6, &mut sink, true, &mut found);
        }
    }
    let mut out: Vec<(PathBuf, String)> = found.into_values().collect();
    out.sort_by(|a, b| last_played(&b.0).cmp(&last_played(&a.0)));
    out
}

pub fn find_live_folder() -> Option<PathBuf> {
    find_live_folders_full().into_iter().next().map(|(p, _)| p)
}

#[allow(dead_code)]
fn _unused(_h: HINSTANCE, _p: POINT, _handle: HANDLE) {}
