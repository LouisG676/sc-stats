//! Small Windows helpers: find the game process, single-instance mutexes, focusing an
//! existing window, and locating the Star Citizen LIVE folder.

use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{GetLastError, HANDLE, HINSTANCE, HWND, POINT};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcess, OpenProcess, QueryFullProcessImageNameW, SetPriorityClass,
    IDLE_PRIORITY_CLASS, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, IsIconic, SetForegroundWindow, ShowWindow, SW_RESTORE,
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

pub fn set_idle_priority() {
    unsafe {
        let _ = SetPriorityClass(GetCurrentProcess(), IDLE_PRIORITY_CLASS);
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
    let mut out = Vec::new();
    for letter in b'A'..=b'Z' {
        let root = PathBuf::from(format!("{}:\\", letter as char));
        if root.is_dir() {
            out.push(root);
        }
    }
    out
}

fn is_live(path: &Path) -> bool {
    crate::parser::is_live_folder(path)
}

/// First sweep at most 3 folders deep from each drive root (skipping system folders),
/// mirroring the Python app's auto-find: running game, usual installs, then the sweep.
pub fn find_live_folder() -> Option<PathBuf> {
    if let Some(f) = running_game_folder() {
        if is_live(&f) {
            return Some(f);
        }
    }
    for d in DEFAULT_DIRS {
        let p = PathBuf::from(d);
        if is_live(&p) {
            return Some(p);
        }
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    for root in drives() {
        for sub in LIVE_SUBPATHS {
            let p = root.join(sub);
            if is_live(&p) {
                return Some(p);
            }
        }
        // Breadth-first, depth <= 3 below the root.
        let skip = ["Windows", "ProgramData", "System Volume Information", "$Recycle.Bin", "Recovery", "Users"];
        let mut frontier = vec![root.clone()];
        for _depth in 0..3 {
            let mut next = Vec::new();
            for dir in &frontier {
                if let Ok(entries) = std::fs::read_dir(dir) {
                    for e in entries.flatten() {
                        let p = e.path();
                        let name = e.file_name().to_string_lossy().to_string();
                        if skip.iter().any(|s| name.eq_ignore_ascii_case(s)) || name.starts_with('.') {
                            continue;
                        }
                        if p.is_dir() {
                            if name.eq_ignore_ascii_case("LIVE") && is_live(&p) {
                                candidates.push(p.clone());
                            }
                            next.push(p);
                        }
                    }
                }
            }
            frontier = next;
        }
    }
    candidates.sort_by_key(|p| {
        let log = p.join("Game.log");
        std::fs::metadata(&log).and_then(|m| m.modified()).unwrap_or(std::time::SystemTime::UNIX_EPOCH)
    });
    candidates.pop()
}

#[allow(dead_code)]
fn _unused(_h: HINSTANCE, _p: POINT, _handle: HANDLE) {}
