//! Settings: the same sc_stats_config.json next to the program that the Python app uses,
//! so the two apps can share a folder. Unknown keys are preserved on save.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::{Map, Value};

pub fn app_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn config_path() -> PathBuf {
    app_dir().join("sc_stats_config.json")
}

pub fn default_config() -> Map<String, Value> {
    let mut m = Map::new();
    let mut put = |k: &str, v: Value| {
        m.insert(k.to_string(), v);
    };
    put("folder", Value::from(""));
    put("handle", Value::from(""));
    put("zoom", Value::from(1.0));
    put("auto_update", Value::from(false));
    put("output_format", Value::from("excel"));
    put("data_file", Value::from(""));
    put("wipe_enabled", Value::from(true));
    put("wipe_dates", Value::from("2026-05-13"));
    put("check_updates", Value::from(true));
    put("last_update_check", Value::from(""));
    put("web_enabled", Value::from(false));
    put("web_outside", Value::from(false));
    put("web_port", Value::from(8765));
    put("web_token", Value::from(""));
    m
}

pub type Cfg = Map<String, Value>;

pub fn load_config() -> Cfg {
    let mut cfg = match std::fs::read_to_string(config_path()) {
        Ok(text) => serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| if let Value::Object(m) = v { Some(m) } else { None })
            .unwrap_or_else(default_config),
        Err(_) => default_config(),
    };
    let mut missing = false;
    for (k, v) in default_config() {
        if !cfg.contains_key(&k) {
            cfg.insert(k, v);
            missing = true;
        }
    }
    if missing {
        let _ = save_config(&cfg);
    }
    cfg
}

pub fn save_config(cfg: &Cfg) -> std::io::Result<()> {
    let text = serde_json::to_string_pretty(&Value::Object(cfg.clone()))?;
    std::fs::write(config_path(), text)
}

pub fn get_str(cfg: &Cfg, key: &str) -> String {
    cfg.get(key).and_then(|v| v.as_str()).unwrap_or("").to_string()
}

pub fn get_bool(cfg: &Cfg, key: &str) -> bool {
    cfg.get(key).and_then(|v| v.as_bool()).unwrap_or(false)
}

pub fn get_f64(cfg: &Cfg, key: &str) -> f64 {
    cfg.get(key).and_then(|v| v.as_f64()).unwrap_or(0.0)
}

pub fn data_file_path(cfg: &Cfg) -> PathBuf {
    let p = get_str(cfg, "data_file");
    if p.is_empty() {
        app_dir().join("sc_stats_data.scstats")
    } else {
        PathBuf::from(p)
    }
}

pub fn spreadsheet_path(cfg: &Cfg) -> PathBuf {
    let mut handle: String = get_str(cfg, "handle")
        .trim()
        .chars()
        .map(|c| if "\\/:*?\"<>|".contains(c) { '_' } else { c })
        .collect();
    if handle.is_empty() {
        handle = "Pilot".to_string();
    }
    app_dir().join(format!("SC_Stats_{handle}.xlsx"))
}

/// Keys the Python app's save_config protects are not an issue here: this app only
/// writes keys it owns, through merge_cfg.
pub fn merge_cfg(base: &Cfg, updates: &[(&str, Value)]) -> Cfg {
    let mut out = base.clone();
    for (k, v) in updates {
        out.insert(k.to_string(), v.clone());
    }
    out
}

pub type StrMap = BTreeMap<String, String>;
