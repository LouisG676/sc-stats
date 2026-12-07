//! The compact append-only data file, byte-compatible with the Python app:
//! header `SCSTATS\x02`, then records of [u32 LE length][raw LZMA2 of minified JSON].
//! Each record is {"app","saved","sessions":[encoded sessions]}. Sessions are stored
//! column-style with timestamps as milliseconds relative to the session start.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use chrono::{NaiveDateTime, TimeZone};
use serde_json::{json, Map, Value};

use crate::analyse::session_key;
use crate::parser::{contract_re, injury_re, transfer_re, ActorDeath, Commodity, DeadState, Session, ShopBuy, Ts, Vehicle};

pub const DATA_MAGIC: &[u8] = b"SCSTATS\x02";

fn epoch() -> NaiveDateTime {
    NaiveDateTime::default()
}

fn ms(ts: Option<Ts>, base: NaiveDateTime) -> Option<i64> {
    ts.map(|t| (t - base).num_milliseconds())
}

fn dt(v: Option<i64>, base: NaiveDateTime) -> Option<Ts> {
    v.map(|m| base + chrono::Duration::milliseconds(m))
}

// ------------------------------------------------------------ raw LZMA2 --

fn raw_compress(data: &[u8]) -> Result<Vec<u8>, String> {
    use std::os::raw::c_void;
    unsafe {
        let mut options: lzma_sys::lzma_options_lzma = std::mem::zeroed();
        lzma_sys::lzma_lzma_preset(&mut options, 9 | (1 << 31)); // preset 9 | EXTREME, like Python
        let filters = [
            lzma_sys::lzma_filter {
                id: lzma_sys::LZMA_FILTER_LZMA2,
                options: &mut options as *mut _ as *mut c_void,
            },
            lzma_sys::lzma_filter {
                id: lzma_sys::LZMA_VLI_UNKNOWN,
                options: std::ptr::null_mut(),
            },
        ];
        let mut strm: lzma_sys::lzma_stream = std::mem::zeroed();
        if lzma_sys::lzma_raw_encoder(&mut strm, filters.as_ptr()) != lzma_sys::LZMA_OK {
            return Err("lzma encoder init failed".into());
        }
        strm.next_in = data.as_ptr();
        strm.avail_in = data.len();
        let mut out: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            strm.next_out = chunk.as_mut_ptr();
            strm.avail_out = chunk.len();
            let ret = lzma_sys::lzma_code(&mut strm, lzma_sys::LZMA_FINISH);
            let produced = chunk.len() - strm.avail_out;
            out.extend_from_slice(&chunk[..produced]);
            if ret == lzma_sys::LZMA_STREAM_END {
                break;
            }
            if ret != lzma_sys::LZMA_OK {
                lzma_sys::lzma_end(&mut strm);
                return Err(format!("lzma encode failed ({ret})"));
            }
        }
        lzma_sys::lzma_end(&mut strm);
        Ok(out)
    }
}

fn raw_decompress(data: &[u8]) -> Result<Vec<u8>, String> {
    use std::os::raw::c_void;
    unsafe {
        // The raw LZMA2 decoder takes its dictionary size from the filter options
        // (there is no stream header to carry it), so pass a real preset options
        // block rather than NULL.
        let mut options: lzma_sys::lzma_options_lzma = std::mem::zeroed();
        lzma_sys::lzma_lzma_preset(&mut options, 9 | (1 << 31));
        let filters = [
            lzma_sys::lzma_filter {
                id: lzma_sys::LZMA_FILTER_LZMA2,
                options: &mut options as *mut _ as *mut c_void,
            },
            lzma_sys::lzma_filter {
                id: lzma_sys::LZMA_VLI_UNKNOWN,
                options: std::ptr::null_mut(),
            },
        ];
        let mut strm: lzma_sys::lzma_stream = std::mem::zeroed();
        if lzma_sys::lzma_raw_decoder(&mut strm, filters.as_ptr()) != lzma_sys::LZMA_OK {
            return Err("lzma decoder init failed".into());
        }
        strm.next_in = data.as_ptr();
        strm.avail_in = data.len();
        let mut out: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            strm.next_out = chunk.as_mut_ptr();
            strm.avail_out = chunk.len();
            let ret = lzma_sys::lzma_code(&mut strm, lzma_sys::LZMA_RUN);
            let produced = chunk.len() - strm.avail_out;
            out.extend_from_slice(&chunk[..produced]);
            if ret == lzma_sys::LZMA_STREAM_END {
                break;
            }
            if ret != lzma_sys::LZMA_OK {
                lzma_sys::lzma_end(&mut strm);
                return Err(format!("lzma decode failed ({ret})"));
            }
            if produced == 0 && strm.avail_in == 0 {
                lzma_sys::lzma_end(&mut strm);
                return Err("lzma decode: truncated".into());
            }
        }
        lzma_sys::lzma_end(&mut strm);
        Ok(out)
    }
}

fn pack(obj: &Value) -> Result<Vec<u8>, String> {
    let raw = serde_json::to_vec(obj).map_err(|e| e.to_string())?;
    raw_compress(&raw)
}

fn unpack(blob: &[u8]) -> Result<Value, String> {
    let raw = raw_decompress(blob)?;
    serde_json::from_slice(&raw).map_err(|e| e.to_string())
}

// ------------------------------------------------------------- sessions --

fn opt_str(v: Option<&Value>) -> Option<String> {
    match v {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    }
}

fn needed_notification(text: &str) -> bool {
    contract_re().is_match(text.trim())
        || injury_re().is_match(text)
        || text.starts_with("Objective Complete")
        || transfer_re().is_match(text.trim())
}

fn dict_rows<T, F: Fn(&T, &str) -> Value>(rows: &[T], fields: &[&str], get: F) -> Value {
    let keys: Vec<Value> = if rows.is_empty() {
        Vec::new()
    } else {
        fields.iter().map(|k| Value::from(*k)).collect()
    };
    let out_rows: Vec<Value> = rows.iter().map(|r| {
        fields.iter().map(|k| get(r, k)).collect::<Vec<_>>().into()
    }).collect();
    json!([keys, out_rows])
}

pub fn encode_session(s: &Session) -> Value {
    let base = s.start.unwrap_or_else(epoch);
    let mut out = Map::new();
    out.insert("f".into(), Value::String(s.file.clone()));
    out.insert("s".into(), ms(s.start, epoch()).map(Value::from).unwrap_or(Value::Null));
    out.insert("e".into(), ms(s.end, base).map(Value::from).unwrap_or(Value::Null));
    let handles: Map<String, Value> = s.handles.iter().map(|(k, v)| (k.clone(), Value::from(*v))).collect();
    out.insert("h".into(), Value::Object(handles));
    let geids: Map<String, Value> = s.geids.iter().map(|(k, v)| (k.clone(), Value::from(*v))).collect();
    out.insert("g".into(), Value::Object(geids));
    out.insert("c".into(), Value::Array(s.corpse_times.iter().map(|t| ms(*t, base).map(Value::from).unwrap_or(Value::Null)).collect()));

    out.insert("actor_deaths".into(), dict_rows(&s.actor_deaths, &["ts", "victim", "killer", "weapon", "dmg", "zone"], |r, k| match k {
        "ts" => ms(r.ts, base).map(Value::from).unwrap_or(Value::Null),
        "victim" => Value::String(r.victim.clone()),
        "killer" => Value::String(r.killer.clone()),
        "weapon" => r.weapon.clone().map(Value::from).unwrap_or(Value::Null),
        "dmg" => r.dmg.clone().map(Value::from).unwrap_or(Value::Null),
        _ => r.zone.clone().map(Value::from).unwrap_or(Value::Null),
    }));
    out.insert("dead_states".into(), dict_rows(&s.dead_states, &["ts", "actor", "zone"], |r, k| match k {
        "ts" => ms(r.ts, base).map(Value::from).unwrap_or(Value::Null),
        "actor" => Value::String(r.actor.clone()),
        _ => r.zone.clone().map(Value::from).unwrap_or(Value::Null),
    }));
    out.insert("vehicles".into(), dict_rows(&s.vehicles, &["ts", "vehicle", "cls", "owner", "driver_name", "to", "reason", "killer", "killer_id"], |r, k| match k {
        "ts" => ms(r.ts, base).map(Value::from).unwrap_or(Value::Null),
        "vehicle" => Value::String(r.vehicle.clone()),
        "cls" => Value::String(r.cls.clone()),
        "owner" => Value::String(r.owner.clone()),
        "driver_name" => Value::String(r.driver_name.clone()),
        "to" => Value::String(r.to.clone()),
        "reason" => Value::String(r.reason.clone()),
        "killer" => Value::String(r.killer.clone()),
        _ => Value::String(r.killer_id.clone()),
    }));
    out.insert("shop".into(), dict_rows(&s.shop, &["ts", "shop", "item", "qty", "price", "status"], |r, k| match k {
        "ts" => ms(r.ts, base).map(Value::from).unwrap_or(Value::Null),
        "shop" => Value::String(r.shop.clone()),
        "item" => Value::String(r.item.clone()),
        "qty" => Value::String(r.qty.clone()),
        "price" => Value::String(r.price.clone()),
        _ => Value::String(r.status.clone()),
    }));
    out.insert("commodities".into(), dict_rows(&s.commodities, &["ts", "kind", "shop", "qty", "unit", "price"], |r, k| match k {
        "ts" => ms(r.ts, base).map(Value::from).unwrap_or(Value::Null),
        "kind" => Value::String(r.kind.clone()),
        "shop" => Value::String(r.shop.clone()),
        "qty" => json!(r.qty),
        "unit" => Value::String(r.unit.clone()),
        _ => Value::String(r.price.clone()),
    }));

    let tup = |rows: Vec<Vec<Value>>| Value::Array(rows.into_iter().map(Value::Array).collect());
    out.insert("notifications".into(), tup(
        s.notifications.iter().filter(|r| needed_notification(&r.1))
            .map(|r| vec![ms(r.0, base).map(Value::from).unwrap_or(Value::Null), Value::String(r.1.clone())]).collect()));
    out.insert("channels".into(), tup(
        s.channels.iter().map(|r| vec![ms(r.0, base).map(Value::from).unwrap_or(Value::Null), Value::String(r.1.clone()), Value::String(r.2.clone())]).collect()));
    out.insert("qt_targets".into(), tup(
        s.qt_targets.iter().map(|r| vec![ms(r.0, base).map(Value::from).unwrap_or(Value::Null), Value::String(r.1.clone()), Value::String(r.2.clone())]).collect()));
    out.insert("qt_arrivals".into(), tup(
        s.qt_arrivals.iter().map(|r| vec![ms(r.0, base).map(Value::from).unwrap_or(Value::Null), Value::String(r.1.clone())]).collect()));
    out.insert("players".into(), tup(
        s.players.iter().map(|r| vec![ms(r.0, base).map(Value::from).unwrap_or(Value::Null), Value::String(r.1.clone()), Value::String(r.2.clone())]).collect()));
    Value::Object(out)
}

fn as_ms(v: Option<&Value>) -> Option<i64> {
    v.and_then(|x| x.as_i64())
}

fn rows_of<'a>(d: &'a Value, name: &str) -> Vec<HashMap<String, &'a Value>> {
    let mut out = Vec::new();
    if let Some(pair) = d.get(name).and_then(|v| v.as_array()) {
        if pair.len() == 2 {
            if let (Some(keys), Some(rows)) = (pair[0].as_array(), pair[1].as_array()) {
                for row in rows {
                    if let Some(cells) = row.as_array() {
                        let mut m = HashMap::new();
                        for (i, k) in keys.iter().enumerate() {
                            if let Some(ks) = k.as_str() {
                                if let Some(v) = cells.get(i) {
                                    m.insert(ks.to_string(), v);
                                }
                            }
                        }
                        out.push(m);
                    }
                }
            }
        }
    }
    out
}

fn tuples_of(d: &Value, name: &str) -> Vec<Vec<Value>> {
    d.get(name).and_then(|v| v.as_array())
        .map(|rows| rows.iter().filter_map(|r| r.as_array().cloned()).collect())
        .unwrap_or_default()
}

pub fn decode_session(d: &Value) -> Session {
    let start = dt(as_ms(d.get("s")), epoch());
    let base = start.unwrap_or_else(epoch);
    let mut s = Session {
        file: opt_str(d.get("f")).unwrap_or_default(),
        start,
        end: dt(as_ms(d.get("e")), base),
        ..Default::default()
    };
    if let Some(h) = d.get("h").and_then(|v| v.as_object()) {
        s.handles = h.iter().map(|(k, v)| (k.clone(), v.as_i64().unwrap_or(0))).collect();
    }
    if let Some(g) = d.get("g").and_then(|v| v.as_object()) {
        s.geids = g.iter().map(|(k, v)| (k.clone(), v.as_i64().unwrap_or(0))).collect();
    }
    if let Some(c) = d.get("c").and_then(|v| v.as_array()) {
        s.corpse_times = c.iter().map(|v| dt(v.as_i64(), base)).collect();
    }
    for r in rows_of(d, "actor_deaths") {
        s.actor_deaths.push(ActorDeath {
            ts: dt(as_ms(r.get("ts").copied()), base),
            victim: opt_str(r.get("victim").copied()).unwrap_or_default(),
            killer: opt_str(r.get("killer").copied()).unwrap_or_default(),
            weapon: opt_str(r.get("weapon").copied()),
            dmg: opt_str(r.get("dmg").copied()),
            zone: opt_str(r.get("zone").copied()),
        });
    }
    for r in rows_of(d, "dead_states") {
        s.dead_states.push(DeadState {
            ts: dt(as_ms(r.get("ts").copied()), base),
            actor: opt_str(r.get("actor").copied()).unwrap_or_default(),
            zone: opt_str(r.get("zone").copied()),
        });
    }
    for r in rows_of(d, "vehicles") {
        s.vehicles.push(Vehicle {
            ts: dt(as_ms(r.get("ts").copied()), base),
            vehicle: opt_str(r.get("vehicle").copied()).unwrap_or_default(),
            cls: opt_str(r.get("cls").copied()).unwrap_or_default(),
            owner: opt_str(r.get("owner").copied()).unwrap_or_default(),
            driver_name: opt_str(r.get("driver_name").copied()).unwrap_or_default(),
            driver: String::new(),
            to: opt_str(r.get("to").copied()).unwrap_or_default(),
            reason: opt_str(r.get("reason").copied()).unwrap_or_default(),
            killer: opt_str(r.get("killer").copied()).unwrap_or_default(),
            killer_id: opt_str(r.get("killer_id").copied()).unwrap_or_default(),
        });
    }
    for r in rows_of(d, "shop") {
        s.shop.push(ShopBuy {
            ts: dt(as_ms(r.get("ts").copied()), base),
            shop_id: String::new(),
            shop: opt_str(r.get("shop").copied()).unwrap_or_default(),
            price: opt_str(r.get("price").copied()).unwrap_or_default(),
            item: opt_str(r.get("item").copied()).unwrap_or_default(),
            qty: opt_str(r.get("qty").copied()).unwrap_or_default(),
            status: opt_str(r.get("status").copied()).unwrap_or_default(),
        });
    }
    for r in rows_of(d, "commodities") {
        s.commodities.push(Commodity {
            ts: dt(as_ms(r.get("ts").copied()), base),
            kind: opt_str(r.get("kind").copied()).unwrap_or_default(),
            shop: opt_str(r.get("shop").copied()).unwrap_or_default(),
            qty: r.get("qty").and_then(|v| v.as_f64()).unwrap_or(0.0),
            unit: opt_str(r.get("unit").copied()).unwrap_or_default(),
            price: opt_str(r.get("price").copied()).unwrap_or_default(),
        });
    }
    for r in tuples_of(d, "notifications") {
        if r.len() >= 2 {
            s.notifications.push((dt(r[0].as_i64(), base), opt_str(r.get(1)).unwrap_or_default()));
        }
    }
    for r in tuples_of(d, "channels") {
        if r.len() >= 3 {
            s.channels.push((dt(r[0].as_i64(), base), opt_str(r.get(1)).unwrap_or_default(), opt_str(r.get(2)).unwrap_or_default()));
        }
    }
    for r in tuples_of(d, "qt_targets") {
        if r.len() >= 3 {
            s.qt_targets.push((dt(r[0].as_i64(), base), opt_str(r.get(1)).unwrap_or_default(), opt_str(r.get(2)).unwrap_or_default()));
        }
    }
    for r in tuples_of(d, "qt_arrivals") {
        if r.len() >= 2 {
            s.qt_arrivals.push((dt(r[0].as_i64(), base), opt_str(r.get(1)).unwrap_or_default()));
        }
    }
    for r in tuples_of(d, "players") {
        if r.len() >= 3 {
            s.players.push((dt(r[0].as_i64(), base), opt_str(r.get(1)).unwrap_or_default(), opt_str(r.get(2)).unwrap_or_default()));
        }
    }
    s
}

// -------------------------------------------------------------- file io --

pub fn load_datafile(path: &Path) -> Result<Vec<Session>, String> {
    let blob = std::fs::read(path).map_err(|e| e.to_string())?;
    if !blob.starts_with(DATA_MAGIC) {
        return Err(format!("{} is not an SC Stats data file", path.file_name().unwrap_or_default().to_string_lossy()));
    }
    let mut sessions: HashMap<String, Session> = HashMap::new();
    let mut pos = DATA_MAGIC.len();
    while pos + 4 <= blob.len() {
        let length = u32::from_le_bytes(blob[pos..pos + 4].try_into().unwrap()) as usize;
        if pos + 4 + length > blob.len() {
            break; // incomplete last record
        }
        let record = match unpack(&blob[pos + 4..pos + 4 + length]) {
            Ok(v) => v,
            Err(_) => break,
        };
        if let Some(list) = record.get("sessions").and_then(|v| v.as_array()) {
            for d in list {
                let x = decode_session(d);
                sessions.insert(session_key(&x), x);
            }
        }
        pos += 4 + length;
    }
    let mut out: Vec<Session> = sessions.into_values().collect();
    out.sort_by_key(|s| s.start.unwrap_or(NaiveDateTime::MIN));
    Ok(out)
}

/// Sessions that are over. The live Game.log waits while the game runs.
pub fn finished(sessions: &[Session], game_running: bool) -> Vec<&Session> {
    sessions.iter().filter(|x| !(game_running && x.file.to_lowercase() == "game.log")).collect()
}

pub fn append_datafile(sessions: &[Session], path: &Path, game_running: bool) -> Result<usize, String> {
    let mut stored: std::collections::HashSet<String> = std::collections::HashSet::new();
    let exists = path.is_file();
    if exists {
        stored = load_datafile(path)?.iter().map(session_key).collect();
    }
    let new_sessions: Vec<&Session> = finished(sessions, game_running)
        .into_iter().filter(|x| !stored.contains(&session_key(x))).collect();
    if !new_sessions.is_empty() {
        let record_obj = json!({
            "app": concat!("SCStatsRust ", env!("CARGO_PKG_VERSION")),
            "saved": chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
            "sessions": new_sessions.iter().map(|x| encode_session(x)).collect::<Vec<_>>(),
        });
        let record = pack(&record_obj)?;
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path)
            .map_err(|e| e.to_string())?;
        if !exists {
            f.write_all(DATA_MAGIC).map_err(|e| e.to_string())?;
        }
        f.write_all(&(record.len() as u32).to_le_bytes()).map_err(|e| e.to_string())?;
        f.write_all(&record).map_err(|e| e.to_string())?;
    }
    Ok(new_sessions.len())
}

pub fn load_sessions(folder: &Path, cfg: &crate::config::Cfg) -> Result<(Vec<Session>, Vec<Session>, usize), String> {
    let logs = crate::parser::find_logs(folder);
    if logs.is_empty() {
        return Err(format!("No Game.log or logbackups folder found in:\n{}", folder.display()));
    }
    let n = logs.len();
    let sessions: Vec<Session> = logs.iter().map(|p| crate::parser::parse_log(p)).collect();
    let mut history = Vec::new();
    let path: PathBuf = crate::config::data_file_path(cfg);
    if path.is_file() {
        if let Ok(all) = load_datafile(&path) {
            let keys: std::collections::HashSet<String> = sessions.iter().map(session_key).collect();
            history = all.into_iter().filter(|x| !keys.contains(&session_key(x))).collect();
        }
    }
    // Keep the epoch helper referenced for the naive-UTC conversion in parser conversions.
    let _ = chrono::Utc.timestamp_opt(0, 0);
    Ok((sessions, history, n))
}
