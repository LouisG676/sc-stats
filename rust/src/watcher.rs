//! Tray watcher (`--watch`): the lightweight half of the Rust app. Hidden window +
//! tray icon + a coalesced 15-second timer; when Star Citizen closes it runs
//! `--update` (the same code path the Python watcher drives) so the data file and
//! spreadsheet stay current. Menu: Open SC Stats, Update now, Auto-update, Exit.

use std::os::windows::process::CommandExt;
use std::sync::{Mutex, OnceLock};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NOTIFYICONDATAW, NIM_ADD, NIM_DELETE, NIF_ICON, NIF_MESSAGE, NIF_TIP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DispatchMessageW,
    GetCursorPos, GetMessageW, LoadIconW, PostMessageW, PostQuitMessage, RegisterClassW,
    SetForegroundWindow, SetTimer, TrackPopupMenu, TranslateMessage, DestroyWindow, HICON,
    MF_CHECKED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    WINDOW_STYLE, WNDCLASSW, WM_COMMAND, WM_CONTEXTMENU, WM_DESTROY, WM_LBUTTONDBLCLK, WM_RBUTTONUP,
    WM_TIMER, WM_USER,
};

const WM_TRAYICON: u32 = WM_USER + 1;
const TIMER_POLL: usize = 1;

#[derive(Debug)]
struct WatcherState {
    game_seen: bool,
    updating: bool,
    hwnd: usize,
}

static STATE: OnceLock<Mutex<WatcherState>> = OnceLock::new();

fn state() -> &'static Mutex<WatcherState> {
    STATE.get_or_init(|| Mutex::new(WatcherState { game_seen: false, updating: false, hwnd: 0 }))
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn spawn_detached(args: &[&str]) {
    let exe = std::env::current_exe().unwrap_or_default();
    let _ = std::process::Command::new(exe)
        .args(args)
        .current_dir(crate::config::app_dir())
        .creation_flags(0x0000_4008) // DETACHED_PROCESS | BELOW_NORMAL_PRIORITY_CLASS
        .spawn();
}

fn run_update_now() {
    {
        let mut st = state().lock().unwrap();
        if st.updating {
            return;
        }
        st.updating = true;
    }
    spawn_detached(&["--update"]);
    // The update runs in its own process; clear the flag on the next timer tick
    // (data file mtime covers dedupe, so an occasional overlap is harmless).
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_secs(20));
        state().lock().unwrap().updating = false;
    });
}

fn check_game() {
    let running = crate::platform::find_game_pid().is_some();
    let mut st = state().lock().unwrap();
    if st.game_seen && !running {
        st.game_seen = false;
        drop(st);
        run_update_now();
    } else if running {
        st.game_seen = true;
    }
}

fn show_menu(hwnd: HWND) {
    unsafe {
        let cfg = crate::config::load_config();
        let menu = match CreatePopupMenu() {
            Ok(m) => m,
            Err(_) => return,
        };
        let item = |id: usize, text: &str, flags: windows::Win32::UI::WindowsAndMessaging::MENU_ITEM_FLAGS| {
            let w = wide(text);
            let _ = AppendMenuW(menu, flags, id, windows::core::PCWSTR(w.as_ptr()));
        };
        item(1, "Open SC Stats", MF_STRING);
        item(2, "Update now", MF_STRING);
        let auto = crate::config::get_bool(&cfg, "auto_update");
        item(3, "Auto-update when Star Citizen closes", if auto { MF_CHECKED } else { MF_UNCHECKED });
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, windows::core::PCWSTR::null());
        item(4, "Exit", MF_STRING);

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, pt.x, pt.y, 0, hwnd, None);
        let _ = PostMessageW(hwnd, WM_COMMAND, WPARAM(WM_STOP), LPARAM(0));
        let _ = DestroyMenu(menu);
        match cmd.0 as usize {
            1 => spawn_detached(&[]),
            2 => run_update_now(),
            3 => {
                let mut c = crate::config::load_config();
                let now = !crate::config::get_bool(&c, "auto_update");
                c.insert("auto_update".into(), serde_json::Value::from(now));
                let _ = crate::config::save_config(&c);
            }
            4 => {
                let _ = PostMessageW(hwnd, WM_COMMAND, WPARAM(WM_STOP), LPARAM(0));
                let _ = DestroyWindow(hwnd);
            }
            _ => {}
        }
    }
}

// Token to reuse WM_COMMAND handling for "dismiss menu" (wparam 0 = no-op there).
const WM_STOP: usize = usize::MAX;

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_TIMER => {
            check_game();
            LRESULT(0)
        }
        WM_TRAYICON => {
            let event = lparam.0 as u32;
            if event == WM_RBUTTONUP || event == WM_CONTEXTMENU {
                show_menu(hwnd);
            } else if event == WM_LBUTTONDBLCLK {
                spawn_detached(&[]);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            if wparam.0 == WM_STOP {
                let _ = unsafe { PostQuitMessage(0) };
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            let mut data: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
            data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            data.hWnd = hwnd;
            data.uID = 1;
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &data);
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

pub fn run() -> i32 {
    if !crate::platform::claim_single_instance("Local\\SCStatsRustWatcher") {
        return 0;
    }
    crate::platform::set_idle_priority();
    unsafe {
        let hinst = GetModuleHandleW(None).map(|h| windows::Win32::Foundation::HINSTANCE(h.0)).unwrap_or_default();
        let class_name = wide("SCStatsRustWatcherWindow");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            lpszClassName: windows::core::PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let hwnd = match CreateWindowExW(
            windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(0),
            windows::core::PCWSTR(class_name.as_ptr()),
            windows::core::PCWSTR(wide("SC Stats Rust Watcher").as_ptr()),
            WINDOW_STYLE(0),
            0, 0, 0, 0,
            None, None, hinst, None,
        ) {
            Ok(h) => h,
            Err(_) => return 1,
        };
        state().lock().unwrap().hwnd = hwnd.0 as usize;

        let icon: HICON = LoadIconW(None, windows::core::PCWSTR(32512usize as *const u16))
            .unwrap_or_default();
        let mut data: NOTIFYICONDATAW = std::mem::zeroed();
        data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        data.hWnd = hwnd;
        data.uID = 1;
        data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        data.uCallbackMessage = WM_TRAYICON;
        data.hIcon = icon;
        for (i, c) in "SC Stats (Rust)".encode_utf16().enumerate() {
            if i < data.szTip.len() {
                data.szTip[i] = c;
            }
        }
        if Shell_NotifyIconW(NIM_ADD, &data).as_bool() {
            // Ask for version-4 callbacks so lparam carries the mouse event.
            let _ = Shell_NotifyIconW(windows::Win32::UI::Shell::NIM_SETVERSION, &data);
        }
        // Coalesced 15s poll (the Python watcher does the same); SetTimer as fallback.
        if windows::Win32::UI::WindowsAndMessaging::SetCoalescableTimer(hwnd, TIMER_POLL, 15_000, None, 5_000) == 0 {
            SetTimer(hwnd, TIMER_POLL, 15_000, None);
        }
        check_game();

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        0
    }
}
