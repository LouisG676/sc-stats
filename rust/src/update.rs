//! Checks GitHub for a newer SC Stats release and installs it (port of sc_update.py).
//! The check runs at most once a day, when the window opens (or the version label is
//! clicked), and after a game session when no window is open. HTTPS goes through
//! Windows' bundled curl.exe - no TLS stack of our own to carry.

use std::path::{Path, PathBuf};
use std::process::Command;

use sha2::Digest;

use crate::config::{self, Cfg};

pub const REPO: &str = "LouisG676/sc-stats";
const API: &str = "https://api.github.com/repos/LouisG676/sc-stats/releases/latest";
pub const PAGE: &str = "https://github.com/LouisG676/sc-stats/releases/latest";
pub const ASSET: &str = "SCStats.exe";
const TOKEN_ENV: &str = "SCSTATS_GITHUB_TOKEN";

#[derive(Debug, Clone)]
pub struct Release {
    pub tag: String,
    pub page: String,
    pub notes: String,
    pub exe_url: Option<String>,
    pub size: u64,
    pub digest: Option<String>, // "sha256:<hex>" when the API provides it
}

fn ver(tag: &str) -> Vec<u64> {
    tag.trim_start_matches(['v', 'V'])
        .split('.')
        .map(|p| p.parse().unwrap_or(0))
        .collect()
}

pub fn is_newer(tag: &str) -> bool {
    ver(tag) > ver(env!("CARGO_PKG_VERSION"))
}

pub fn can_self_update() -> bool {
    !cfg!(debug_assertions)
}

fn curl_output(url: &str, accept: &str, timeout_secs: u32) -> Option<Vec<u8>> {
    let mut cmd = Command::new("curl");
    cmd.args(["-fsSL", "--max-time", &timeout_secs.to_string(),
              "-H", &format!("Accept: {accept}"),
              "-H", "User-Agent: SC-Stats-updater"]);
    if let Ok(tok) = std::env::var(TOKEN_ENV) {
        if !tok.is_empty() {
            cmd.args(["-H", &format!("Authorization: Bearer {tok}")]);
        }
    }
    cmd.arg(url);
    let out = cmd.output().ok()?;
    if out.status.success() {
        Some(out.stdout)
    } else {
        None
    }
}

/// The newest release, or None when offline / the API didn't answer.
pub fn latest_release() -> Option<Release> {
    let bytes = curl_output(API, "application/vnd.github+json", 15)?;
    let rel: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let token = std::env::var(TOKEN_ENV).unwrap_or_default();
    let asset = rel.get("assets").and_then(|a| a.as_array())
        .and_then(|list| list.iter().find(|a| a.get("name").and_then(|n| n.as_str()) == Some(ASSET)));
    let exe_url = asset.map(|a| {
        if token.is_empty() {
            a.get("browser_download_url").and_then(|u| u.as_str()).unwrap_or("").to_string()
        } else {
            a.get("url").and_then(|u| u.as_str()).unwrap_or("").to_string()
        }
    }).filter(|s| !s.is_empty());
    Some(Release {
        tag: rel.get("tag_name").and_then(|t| t.as_str()).unwrap_or("").to_string(),
        page: rel.get("html_url").and_then(|u| u.as_str()).unwrap_or(PAGE).to_string(),
        notes: rel.get("body").and_then(|b| b.as_str()).unwrap_or("").to_string(),
        exe_url,
        size: asset.and_then(|a| a.get("size")).and_then(|s| s.as_u64()).unwrap_or(0),
        digest: asset.and_then(|a| a.get("digest")).and_then(|d| d.as_str()).map(|s| s.to_string()),
    })
}

/// The newer release within the once-a-day budget, or None. When the check actually
/// reached GitHub, `cfg` gets today's date recorded in `last_update_check`.
pub fn check(cfg: &mut Cfg, force: bool) -> Option<Release> {
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    let enabled = cfg.get("check_updates").and_then(|v| v.as_bool()).unwrap_or(true);
    if !force && (config::get_str(cfg, "check_updates") == "false" || !enabled || config::get_str(cfg, "last_update_check") == today) {
        return None;
    }
    let rel = latest_release()?;
    cfg.insert("last_update_check".into(), serde_json::json!(today));
    if rel.exe_url.is_some() && is_newer(&rel.tag) {
        Some(rel)
    } else {
        None
    }
}

fn sha256_hex(path: &Path) -> Option<String> {
    let data = std::fs::read(path).ok()?;
    let mut h = sha2::Sha256::new();
    h.update(&data);
    Some(format!("{:x}", h.finalize()))
}

/// Download the new exe next to the app; returns its path. Verifies size, an MZ
/// header, and the sha256 digest when the release provides one.
pub fn download<F: FnMut(f32)>(rel: &Release, mut progress: F) -> Result<PathBuf, String> {
    let url = rel.exe_url.clone().ok_or("no download link")?;
    let dest = config::app_dir().join("SCStats.update.exe");
    let part = {
        let mut s = dest.clone().into_os_string();
        s.push(".part");
        PathBuf::from(s)
    };
    let mut cmd = Command::new("curl");
    cmd.args(["-fsSL", "--max-time", "600", "-o"])
        .arg(&part)
        .args(["-H", "User-Agent: SC-Stats-updater"]);
    if let Ok(tok) = std::env::var(TOKEN_ENV) {
        if !tok.is_empty() {
            cmd.args(["-H", &format!("Authorization: Bearer {tok}")]);
        }
    }
    cmd.arg(&url);
    let status = cmd.status().map_err(|e| format!("could not start curl: {e}"))?;
    if !status.success() {
        let _ = std::fs::remove_file(&part);
        return Err("the download failed".to_string());
    }
    progress(1.0);
    let bytes = std::fs::read(&part).map_err(|e| e.to_string())?;
    let ok_mz = bytes.len() >= 2 && &bytes[..2] == b"MZ";
    let size_ok = rel.size == 0 || bytes.len() as u64 == rel.size;
    let digest_ok = match &rel.digest {
        Some(d) => {
            let want = d.strip_prefix("sha256:").unwrap_or(d).to_ascii_lowercase();
            sha256_hex(&part).map(|h| h == want).unwrap_or(false)
        }
        None => true,
    };
    if !ok_mz || !size_ok || !digest_ok {
        let _ = std::fs::remove_file(&part);
        return Err("the download was incomplete".to_string());
    }
    std::fs::rename(&part, &dest).map_err(|e| e.to_string())?;
    Ok(dest)
}

const SWAP_SCRIPT: &str = r#"@echo off
set n=0
:retry
ping -n 2 127.0.0.1 >nul
move /y "{new}" "{exe}" >nul 2>&1
if not errorlevel 1 goto ok
set /a n+=1
if %n% lss 60 goto retry
del "{new}" >nul 2>&1
:ok
start "" "{exe}"
(goto) 2>nul & del "%~f0"
"#;

/// Close the tray watcher, then swap in the new exe once this program has exited and
/// start it again. The caller must exit right after this returns.
pub fn apply_update(new_exe: &Path) {
    use std::os::windows::process::CommandExt;
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW};
    let class = wide("SCStatsRustWatcherWindow");
    unsafe {
        if let Ok(h) = FindWindowW(windows::core::PCWSTR::null(), windows::core::PCWSTR(class.as_ptr())) {
            if !h.is_invalid() {
                let _ = PostMessageW(h, 0x0010, WPARAM(0), LPARAM(0)); // WM_CLOSE
            }
        }
    }
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("SCStats.exe"));
    let script = std::env::temp_dir().join("scstats_update.cmd");
    let text = SWAP_SCRIPT
        .replace("{new}", &new_exe.to_string_lossy())
        .replace("{exe}", &exe.to_string_lossy());
    if std::fs::write(&script, text).is_ok() {
        let _ = Command::new("cmd")
            .args(["/c", &script.to_string_lossy()])
            .current_dir(exe.parent().unwrap_or(Path::new(".")))
            .creation_flags(0x0800_0000 | 0x0000_0200) // CREATE_NO_WINDOW | NEW_PROCESS_GROUP
            .spawn();
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}
