//! Live telemetry from the game's local gRPC feed (see the Python app's sc_telemetry.py
//! for the why). This module funnels the *whole* TelemetryStreamResponse into typed
//! state for the Live tab: actor/vitals, vehicle/flight, weapons, events and game info.
//! Transport is a hand-rolled slice of HTTP/2 + gRPC over a plain TcpStream (standard
//! library only), with literal HPACK pseudo-header names (gRPC's C-core HPACK parser
//! rejects static-indexed :method names). Nothing leaves 127.0.0.1.

use std::collections::{BTreeMap, VecDeque};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const MARKER: &str = "; --- SC Stats: the game's local telemetry feed for the live aUEC view. Remove these lines to switch it off. ---";
pub const ENABLED_LINE: &str = "grpc.client.server.enabled = 1";
pub const ADDRESS_LINE: &str = "grpc.client.server.address = 127.0.0.1:50051";
pub const PORT_LINE: &str = "grpc.client.server.port = 50051";
pub const GAME_TELEMETRY_LINE: &str = "server.game.telemetry.enabled = 1";
pub const TELEMETRY_LINES: [&str; 5] = [MARKER, ENABLED_LINE, ADDRESS_LINE, PORT_LINE, GAME_TELEMETRY_LINE];
const SERVICE_PATH: &str = "/sc.game.telemetry.v1.GameTelemetryService/TelemetryStream";

// ------------------------------------------------------------ USER.cfg --

fn cfg_value(text: &str, key: &str) -> Option<String> {
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            if k.trim() == key {
                return Some(v.trim().trim_matches('"').to_string());
            }
        }
    }
    None
}

pub fn telemetry_missing(text: &str) -> Vec<&'static str> {
    let mut lines = Vec::new();
    if cfg_value(text, "grpc.client.server.enabled").as_deref() != Some("1") {
        lines.push(ENABLED_LINE);
    }
    if cfg_value(text, "grpc.client.server.address").is_none() {
        lines.push(ADDRESS_LINE);
    }
    if cfg_value(text, "grpc.client.server.port").is_none() {
        lines.push(PORT_LINE);
    }
    if cfg_value(text, "server.game.telemetry.enabled").as_deref() != Some("1") {
        lines.push(GAME_TELEMETRY_LINE);
    }
    if lines.is_empty() {
        Vec::new()
    } else {
        let mut out = vec![MARKER];
        out.extend(lines);
        out
    }
}

pub fn telemetry_addresses(text: &str) -> Vec<String> {
    if let Ok(env) = std::env::var("SC_TELEMETRY_ADDR") {
        let v: Vec<String> = env.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        if !v.is_empty() {
            return v;
        }
    }
    if let Some(addr) = cfg_value(text, "grpc.client.server.address") {
        if addr.contains(':') {
            return vec![addr];
        }
        let port = cfg_value(text, "grpc.client.server.port").unwrap_or_else(|| "50051".into());
        return vec![format!("{addr}:{port}")];
    }
    let port = cfg_value(text, "grpc.client.server.port").unwrap_or_else(|| "50051".into());
    let mut v = vec![format!("127.0.0.1:{port}")];
    if port != "2942" {
        v.push("127.0.0.1:2942".into());
    }
    v
}

pub fn user_cfg_path(folder: &std::path::Path) -> std::path::PathBuf {
    folder.join("USER.cfg")
}

pub fn read_user_cfg(folder: &std::path::Path) -> (String, Vec<&'static str>) {
    let text = std::fs::read_to_string(user_cfg_path(folder)).unwrap_or_default();
    let missing = telemetry_missing(&text);
    (text, missing)
}

pub fn enable_telemetry(folder: &std::path::Path) -> (Vec<std::path::PathBuf>, Vec<std::path::PathBuf>) {
    let path = user_cfg_path(folder);
    if !folder.is_dir() {
        return (Vec::new(), vec![path]);
    }
    let raw = std::fs::read(&path).unwrap_or_default();
    let text = String::from_utf8_lossy(&raw).to_string();
    let missing = telemetry_missing(&text);
    if missing.is_empty() {
        return (Vec::new(), Vec::new());
    }
    if !raw.is_empty() {
        let backup = {
            let mut s = path.clone().into_os_string();
            s.push(format!(".before-scstats-{}", chrono::Local::now().format("%Y%m%d-%H%M%S")));
            std::path::PathBuf::from(s)
        };
        if std::fs::write(&backup, &raw).is_err() {
            return (Vec::new(), vec![path]);
        }
    }
    let newline = if raw.windows(2).any(|w| w == b"\r\n") { "\r\n" } else { "\n" };
    let mut out = text;
    if !out.is_empty() && !out.ends_with('\n') {
        out.push_str(newline);
    }
    out.push_str(&missing.join(newline));
    out.push_str(newline);
    match std::fs::write(&path, out) {
        Ok(()) => (vec![path], Vec::new()),
        Err(_) => (Vec::new(), vec![path]),
    }
}

// ------------------------------------------------------- protobuf walk --

#[derive(Debug, Clone)]
pub enum FVal<'a> {
    Varint(u64),
    Fixed32(u32),
    Fixed64(u64),
    Len(&'a [u8]),
}

pub type FMap<'a> = BTreeMap<u32, Vec<FVal<'a>>>;

pub fn decode_fields(buf: &[u8]) -> Option<FMap<'_>> {
    fn varint(buf: &[u8], mut i: usize) -> Option<(u64, usize)> {
        let mut result: u64 = 0;
        let mut shift = 0;
        while i < buf.len() && shift < 70 {
            let b = buf[i];
            i += 1;
            result |= ((b & 0x7F) as u64) << shift;
            if b & 0x80 == 0 {
                return Some((result, i));
            }
            shift += 7;
        }
        None
    }
    let mut map: FMap<'_> = BTreeMap::new();
    let mut i = 0usize;
    while i < buf.len() {
        let (key, ni) = varint(buf, i)?;
        i = ni;
        let (number, wire) = ((key >> 3) as u32, (key & 7) as u8);
        if number == 0 {
            return None;
        }
        let val = match wire {
            0 => {
                let (v, ni) = varint(buf, i)?;
                i = ni;
                FVal::Varint(v)
            }
            1 => {
                if i + 8 > buf.len() { return None; }
                let mut b = [0u8; 8];
                b.copy_from_slice(&buf[i..i + 8]);
                i += 8;
                FVal::Fixed64(u64::from_le_bytes(b))
            }
            2 => {
                let (len, ni) = varint(buf, i)?;
                i = ni;
                let len = len as usize;
                if i + len > buf.len() { return None; }
                let v = FVal::Len(&buf[i..i + len]);
                i += len;
                v
            }
            5 => {
                if i + 4 > buf.len() { return None; }
                let mut b = [0u8; 4];
                b.copy_from_slice(&buf[i..i + 4]);
                i += 4;
                FVal::Fixed32(u32::from_le_bytes(b))
            }
            _ => return None,
        };
        map.entry(number).or_default().push(val);
    }
    Some(map)
}

pub fn last<'m, 'a>(m: &'m FMap<'a>, no: u32) -> Option<&'m FVal<'a>> {
    m.get(&no).and_then(|v| v.last())
}
pub fn sub<'a>(m: &FMap<'a>, no: u32) -> Option<FMap<'a>> {
    match last(m, no) {
        Some(FVal::Len(b)) => decode_fields(b),
        _ => None,
    }
}
pub fn subs<'a>(m: &FMap<'a>, no: u32) -> Vec<FMap<'a>> {
    match m.get(&no) {
        Some(vals) => vals.iter().filter_map(|v| if let FVal::Len(b) = v { decode_fields(b) } else { None }).collect(),
        None => Vec::new(),
    }
}
pub fn varint(m: &FMap<'_>, no: u32) -> Option<u64> {
    match last(m, no) {
        Some(FVal::Varint(v)) => Some(*v),
        _ => None,
    }
}
pub fn i64v(m: &FMap<'_>, no: u32) -> Option<i64> {
    varint(m, no).map(|v| v as i64)
}
pub fn boolv(m: &FMap<'_>, no: u32) -> Option<bool> {
    varint(m, no).map(|v| v != 0)
}
pub fn strv(m: &FMap<'_>, no: u32) -> Option<String> {
    match last(m, no) {
        Some(FVal::Len(b)) => Some(String::from_utf8_lossy(b).to_string()),
        _ => None,
    }
}
pub fn f32v(m: &FMap<'_>, no: u32) -> Option<f32> {
    match last(m, no) {
        Some(FVal::Fixed32(b)) => Some(f32::from_bits(*b)),
        Some(FVal::Fixed64(b)) => Some(f32::from_bits((*b & 0xFFFF_FFFF) as u32)),
        _ => None,
    }
}
pub fn f64v(m: &FMap<'_>, no: u32) -> Option<f64> {
    match last(m, no) {
        Some(FVal::Fixed64(b)) => Some(f64::from_bits(*b)),
        Some(FVal::Fixed32(b)) => Some(f32::from_bits(*b) as f64),
        _ => None,
    }
}
pub fn packed_f32(m: &FMap<'_>, no: u32) -> Vec<f32> {
    let mut out = Vec::new();
    if let Some(vals) = m.get(&no) {
        for v in vals {
            match v {
                FVal::Fixed32(b) => out.push(f32::from_bits(*b)),
                FVal::Len(b) => {
                    for chunk in b.chunks_exact(4) {
                        out.push(f32::from_bits(u32::from_le_bytes(chunk.try_into().unwrap())));
                    }
                }
                _ => {}
            }
        }
    }
    out
}

pub fn gauge(m: &FMap<'_>, no: u32) -> Option<(f32, f32)> {
    let g = sub(m, no)?;
    Some((f32v(&g, 1)?, f32v(&g, 2)?))
}

fn enum_name(v: Option<u64>, table: &[(u64, &str)]) -> Option<String> {
    let v = v?;
    Some(table.iter().find(|(n, _)| *n == v).map(|(_, s)| s.to_string())
        .unwrap_or_else(|| format!("#{v}")))
}

const LOCOMOTION: [(u64, &str); 4] = [(0, "Unspecified"), (1, "On foot"), (2, "EVA"), (3, "Seated")];
const CREW_ROLE: [(u64, &str); 4] = [(0, "Unspecified"), (1, "Pilot"), (2, "Gunner"), (3, "Crew")];
const OPERATOR_MODE: [(u64, &str); 10] = [(0, "Inactive"), (1, "Flight"), (2, "Combat"), (3, "Turret"), (4, "Missile"), (5, "Scanning"), (6, "Mining"), (7, "Quantum navigation"), (8, "Refuel"), (11, "Salvage")];
const VEHICLE_TYPE: [(u64, &str); 5] = [(0, "Unspecified"), (1, "Spaceship"), (2, "Ground"), (3, "Gravlev"), (4, "Boat")];
const MASTER_MODE: [(u64, &str); 4] = [(0, "Unspecified"), (1, "Navigation"), (2, "SCM"), (3, "Stealth")];
const COMPONENT_STATE: [(u64, &str); 5] = [(0, "Unspecified"), (1, "Retracted"), (2, "Deploying"), (3, "Deployed"), (4, "Retracting")];
const QT_STATE: [(u64, &str); 6] = [(0, "Unspecified"), (1, "Off"), (2, "Idle"), (3, "Aligning"), (4, "Traveling"), (5, "Cooldown")];
const GAME_STATE: [(u64, &str); 4] = [(0, "Unspecified"), (1, "Front end"), (2, "Loading"), (3, "In game")];
const GAME_EVENT: [(u64, &str); 7] = [(0, "Unspecified"), (1, "Actor spawned"), (2, "Actor died"), (3, "Entered seat"), (4, "Left seat"), (5, "Respawned"), (6, "Downed")];
const ANNUNCIATOR: [(u64, &str); 7] = [(0, "Unspecified"), (1, "Nominal"), (2, "Off"), (3, "Minor flashing"), (4, "Minor on"), (5, "Major flashing"), (6, "Major on")];
const DOOR_OPEN: [(u64, &str); 3] = [(0, "Unspecified"), (1, "Opened"), (2, "Closed")];
const DOOR_LOCK: [(u64, &str); 3] = [(0, "Unspecified"), (1, "Locked"), (2, "Unlocked")];
const COUNTERMEASURE: [(u64, &str); 3] = [(0, "Unspecified"), (1, "Decoy"), (2, "Noise")];

const FLIGHT_SETTINGS: [(u32, &str); 19] = [
    (1, "IFCS coupled"), (2, "ESP"), (3, "Gravity compensation"), (4, "G-safe"),
    (5, "Cruise mode"), (6, "Spacebreak boost"), (7, "Speed limiter"), (8, "Proximity assist"),
    (9, "Proximity assist landing"), (10, "Stability"), (11, "IFCS core"), (12, "Advanced HUD SCM"),
    (13, "Advanced HUD nav"), (14, "Advanced HUD labels"), (15, "Course prediction"),
    (16, "Wind compensation"), (17, "G-safe disabled by boost"), (18, "Command behaviour"),
    (19, "Flight light amplification"),
];

#[derive(Debug, Clone, Default)]
pub struct Weapon {
    pub name: String,
    pub powered: bool,
    pub ready: bool,
    pub contained: bool,
}

#[derive(Debug, Clone)]
pub struct LiveState {
    pub status: String, // nofolder | off | waiting | connected | live
    pub addr: Option<String>,
    pub frames: u64,
    pub balance: Option<i64>,
    pub header_seq: Option<u64>,
    // actor
    pub player_name: Option<String>,
    pub locomotion: Option<String>,
    pub crew_role: Option<String>,
    pub seat_name: Option<String>,
    pub operator_mode: Option<String>,
    pub crime_stat: Option<u64>,
    pub location_path: Vec<String>,
    pub jurisdiction: Option<String>,
    pub armistice: Option<bool>,
    pub contract_title: Option<String>,
    pub contract_giver: Option<String>,
    pub contract_objective: Option<String>,
    pub contract_done: Option<u64>,
    pub contract_total: Option<u64>,
    pub contract_ends_ms: Option<i64>,
    pub health: Option<(f32, f32)>,
    pub oxygen: Option<(f32, f32)>,
    pub hunger: Option<(f32, f32)>,
    pub thirst: Option<(f32, f32)>,
    pub body_temp: Option<(f32, f32)>,
    pub heart_rate: Option<f32>,
    pub gravity: Option<f32>,
    pub pressure: Option<f32>,
    pub intoxication: Option<i64>,
    pub env_temp: Option<f32>,
    pub env_radiation: Option<f32>,
    pub env_breathable: Option<bool>,
    // vehicle
    pub ship_name: Option<String>,
    pub ship_class: Option<String>,
    pub ship_manufacturer: Option<String>,
    pub ship_type: Option<String>,
    pub ship_health: Option<f32>,
    pub master_mode: Option<String>,
    pub spooled: Option<bool>,
    pub lights: Option<bool>,
    pub is_landed: Option<bool>,
    pub gear: Option<String>,
    pub vtol: Option<String>,
    pub transformation: Option<String>,
    pub flight_settings: Vec<(String, bool, bool)>,
    pub speed: Option<f32>,
    pub hydrogen: Option<(f32, f32)>,
    pub quantum_fuel: Option<(f32, f32)>,
    pub g_meter: Option<(f32, f32)>,
    pub boost_engaged: Option<bool>,
    pub boost_output: Option<f32>,
    pub boost_reserves: Option<f32>,
    pub altitude: Option<f32>,
    pub radar_altitude: Option<f32>,
    pub vertical_speed: Option<f32>,
    pub density: Option<f32>,
    pub heading: Option<f32>,
    pub power: Vec<(String, bool)>,
    pub shields_level: Option<f32>,
    pub shield_faces: Vec<f32>,
    pub door_open: Option<String>,
    pub door_lock: Option<String>,
    pub annunciators: Vec<(String, String)>,
    pub qt_state: Option<String>,
    pub qt_spool: Option<f32>,
    pub qt_calibration: Option<f32>,
    pub qt_destination: Option<String>,
    pub qt_eta: Option<f32>,
    pub qt_remaining_m: Option<f64>,
    // weapons
    pub preset_name: Option<String>,
    pub preset_index: Option<u64>,
    pub weapons: Vec<Weapon>,
    pub countermeasures: Vec<(String, u64)>,
    pub gimbals_locked: Option<bool>,
    // events / game
    pub events: VecDeque<(String, String)>,
    pub game_state: Option<String>,
    pub menu_open: Option<bool>,
    pub game_mode: Option<String>,
    pub fps: Option<f32>,
    pub frame_ms: Option<f32>,
    pub ping_ms: Option<f32>,
    pub packet_loss: Option<f32>,
    pub shard_name: Option<String>,
    pub shard_id: Option<String>,
    pub turret_light: Option<bool>,
    pub gunfire: Option<f32>,
    pub stick_shaker: Option<f32>,
}

impl Default for LiveState {
    fn default() -> Self {
        LiveState {
            status: "waiting".into(),
            addr: None,
            frames: 0,
            balance: None,
            header_seq: None,
            player_name: None,
            locomotion: None,
            crew_role: None,
            seat_name: None,
            operator_mode: None,
            crime_stat: None,
            location_path: Vec::new(),
            jurisdiction: None,
            armistice: None,
            contract_title: None,
            contract_giver: None,
            contract_objective: None,
            contract_done: None,
            contract_total: None,
            contract_ends_ms: None,
            health: None,
            oxygen: None,
            hunger: None,
            thirst: None,
            body_temp: None,
            heart_rate: None,
            gravity: None,
            pressure: None,
            intoxication: None,
            env_temp: None,
            env_radiation: None,
            env_breathable: None,
            ship_name: None,
            ship_class: None,
            ship_manufacturer: None,
            ship_type: None,
            ship_health: None,
            master_mode: None,
            spooled: None,
            lights: None,
            is_landed: None,
            gear: None,
            vtol: None,
            transformation: None,
            flight_settings: Vec::new(),
            speed: None,
            hydrogen: None,
            quantum_fuel: None,
            g_meter: None,
            boost_engaged: None,
            boost_output: None,
            boost_reserves: None,
            altitude: None,
            radar_altitude: None,
            vertical_speed: None,
            density: None,
            heading: None,
            power: Vec::new(),
            shields_level: None,
            shield_faces: Vec::new(),
            door_open: None,
            door_lock: None,
            annunciators: Vec::new(),
            qt_state: None,
            qt_spool: None,
            qt_calibration: None,
            qt_destination: None,
            qt_eta: None,
            qt_remaining_m: None,
            preset_name: None,
            preset_index: None,
            weapons: Vec::new(),
            countermeasures: Vec::new(),
            gimbals_locked: None,
            events: VecDeque::new(),
            game_state: None,
            menu_open: None,
            game_mode: None,
            fps: None,
            frame_ms: None,
            ping_ms: None,
            packet_loss: None,
            shard_name: None,
            shard_id: None,
            turret_light: None,
            gunfire: None,
            stick_shaker: None,
        }
    }
}

fn sane(f: Option<f32>) -> Option<f32> {
    // The game sends float::MAX for "no reading" (e.g. altitude in space).
    f.filter(|v| v.is_finite() && v.abs() < 1e30)
}

fn apply_message(st: &mut LiveState, m: &FMap<'_>) {
    // (frames counting is done by the caller - see stream_inner's fast path)
    if let Some(h) = sub(m, 1) {
        if let Some(v) = varint(&h, 1) {
            st.header_seq = Some(v);
        }
    }
    // vehicle -> state(2)
    if let Some(vf) = sub(m, 3) {
        if let Some(vs) = sub(&vf, 2) {
            if let Some(v) = strv(&vs, 1) { st.ship_name = Some(v); }
            if let Some(v) = strv(&vs, 2) { st.ship_class = Some(v); }
            if let Some(v) = strv(&vs, 3) { st.ship_manufacturer = Some(v); }
            if let Some(v) = enum_name(varint(&vs, 4), &VEHICLE_TYPE) { st.ship_type = Some(v); }
            if let Some(v) = boolv(&vs, 5) { st.lights = Some(v); }
            if let Some(doors) = sub(&vs, 6) {
                if let Some(v) = enum_name(varint(&doors, 1), &DOOR_OPEN) { st.door_open = Some(v); }
                if let Some(v) = enum_name(varint(&doors, 2), &DOOR_LOCK) { st.door_lock = Some(v); }
            }
            if let Some(ann) = sub(&vs, 7) {
                let names = ["PWR", "WPN", "THR", "SHLD", "COOL", "QDRV", "RADR", "PROX", "HIT", "MISL"];
                st.annunciators = names.iter().enumerate()
                    .filter_map(|(i, n)| enum_name(varint(&ann, (i + 1) as u32), &ANNUNCIATOR).map(|s| (n.to_string(), s)))
                    .collect();
            }
            if let Some(flight) = sub(&vs, 8) {
                if let Some(fst) = sub(&flight, 1) {
                    if let Some(v) = boolv(&fst, 1) { st.is_landed = Some(v); }
                    if let Some(v) = enum_name(varint(&fst, 2), &COMPONENT_STATE) { st.gear = Some(v); }
                    if let Some(v) = enum_name(varint(&fst, 3), &COMPONENT_STATE) { st.vtol = Some(v); }
                    if let Some(v) = enum_name(varint(&fst, 4), &COMPONENT_STATE) { st.transformation = Some(v); }
                }
                if let Some(settings) = sub(&flight, 2) {
                    let mut out = Vec::new();
                    for (no, name) in FLIGHT_SETTINGS {
                        if matches!(no, 6 | 12 | 13 | 14 | 15 | 17 | 19) {
                            // plain bool fields in the schema; the rest are Availability messages
                            if let Some(v) = boolv(&settings, no) {
                                out.push((name.to_string(), v, v));
                                continue;
                            }
                        }
                        if let Some(av) = sub(&settings, no) {
                            out.push((name.to_string(), boolv(&av, 1).unwrap_or(false), boolv(&av, 2).unwrap_or(false)));
                        }
                    }
                    if !out.is_empty() {
                        st.flight_settings = out;
                    }
                }
                if let Some(inst) = sub(&flight, 3) {
                    st.speed = sane(f32v(&inst, 1)).or(st.speed);
                    st.hydrogen = gauge(&inst, 2).or(st.hydrogen);
                    st.quantum_fuel = gauge(&inst, 3).or(st.quantum_fuel);
                    st.g_meter = gauge(&inst, 4).or(st.g_meter);
                    if let Some(boost) = sub(&inst, 5) {
                        if let Some(v) = boolv(&boost, 1) { st.boost_engaged = Some(v); }
                        if let Some(v) = sane(f32v(&boost, 2)) { st.boost_output = Some(v); }
                        if let Some(v) = sane(f32v(&boost, 3)) { st.boost_reserves = Some(v); }
                    }
                    st.altitude = sane(f32v(&inst, 6)).or(st.altitude);
                    st.radar_altitude = sane(f32v(&inst, 7)).or(st.radar_altitude);
                    st.vertical_speed = sane(f32v(&inst, 8)).or(st.vertical_speed);
                    st.density = sane(f32v(&inst, 9)).or(st.density);
                    st.heading = sane(f32v(&inst, 10)).or(st.heading);
                }
            }
            if let Some(power) = sub(&vs, 9) {
                let names = ["Powerplants", "Engines", "Weapons", "Coolers", "Life support", "Gravity generators", "Sensors", "Shield generators", "Shield emitters"];
                st.power = names.iter().enumerate()
                    .filter_map(|(i, n)| boolv(&power, (i + 1) as u32).map(|v| (n.to_string(), v)))
                    .collect();
            }
            if let Some(sh) = sub(&vs, 10) {
                if let Some(v) = sane(f32v(&sh, 1)) { st.shields_level = Some(v); }
                let faces = packed_f32(&sh, 2);
                if !faces.is_empty() {
                    st.shield_faces = faces;
                }
            }
            if let Some(v) = sane(f32v(&vs, 11)) { st.ship_health = Some(v); }
            if let Some(mm) = sub(&vs, 12) {
                if let Some(v) = enum_name(varint(&mm, 1), &MASTER_MODE) { st.master_mode = Some(v); }
                if let Some(v) = boolv(&mm, 2) { st.spooled = Some(v); }
            }
            if let Some(qt) = sub(&vs, 13) {
                if let Some(v) = enum_name(varint(&qt, 1), &QT_STATE) { st.qt_state = Some(v); }
                if let Some(v) = sane(f32v(&qt, 2)) { st.qt_spool = Some(v); }
                if let Some(v) = sane(f32v(&qt, 3)) { st.qt_calibration = Some(v); }
                if let Some(loc) = sub(&qt, 4) {
                    if let Some(v) = strv(&loc, 2) { st.qt_destination = Some(v); }
                }
                if let Some(v) = sane(f32v(&qt, 5)) { st.qt_eta = Some(v); }
                if let Some(v) = f64v(&qt, 6) {
                    if v.is_finite() && v.abs() < 1e30 {
                        st.qt_remaining_m = Some(v);
                    }
                }
            }
        }
    }
    // weapons(4)
    if let Some(wf) = sub(m, 4) {
        if let Some(v) = varint(&wf, 2) { st.preset_index = Some(v); }
        if let Some(v) = strv(&wf, 3) { st.preset_name = Some(v); }
        let ws: Vec<Weapon> = subs(&wf, 4).iter().map(|w| Weapon {
            name: strv(w, 1).unwrap_or_default(),
            powered: boolv(w, 2).unwrap_or(false),
            ready: boolv(w, 3).unwrap_or(false),
            contained: boolv(w, 4).unwrap_or(false),
        }).collect();
        if !ws.is_empty() {
            st.weapons = ws;
        }
        let cms: Vec<(String, u64)> = subs(&wf, 5).iter()
            .filter_map(|c| enum_name(varint(c, 1), &COUNTERMEASURE).map(|n| (n, varint(c, 2).unwrap_or(0))))
            .collect();
        if !cms.is_empty() {
            st.countermeasures = cms;
        }
        if let Some(settings) = sub(&wf, 1) {
            if let Some(v) = boolv(&settings, 8) { st.gimbals_locked = Some(v); }
        }
    }
    // events(5)
    if let Some(ef) = sub(m, 5) {
        let now = chrono::Local::now().format("%H:%M:%S").to_string();
        for ev in subs(&ef, 1) {
            if let Some(name) = enum_name(varint(&ev, 1), &GAME_EVENT) {
                st.events.push_back((now.clone(), name));
            }
        }
        while st.events.len() > 40 {
            st.events.pop_front();
        }
    }
    // actor(6)
    if let Some(af) = sub(m, 6) {
        if let Some(vit) = sub(&af, 1) {
            if let Some(g) = gauge(&vit, 1) { st.health = Some(g); }
            if let Some(g) = gauge(&vit, 2) { st.oxygen = Some(g); }
            if let Some(g) = gauge(&vit, 3) { st.hunger = Some(g); }
            if let Some(g) = gauge(&vit, 4) { st.thirst = Some(g); }
            if let Some(g) = gauge(&vit, 5) { st.body_temp = Some(g); }
            if let Some(v) = sane(f32v(&vit, 7)) { st.heart_rate = Some(v); }
            if let Some(v) = sane(f32v(&vit, 8)) { st.gravity = Some(v); }
            if let Some(v) = sane(f32v(&vit, 9)) { st.pressure = Some(v); }
            if let Some(v) = i64v(&vit, 10) { st.intoxication = Some(v); }
        }
        if let Some(state) = sub(&af, 2) {
            if let Some(v) = enum_name(varint(&state, 1), &LOCOMOTION) { st.locomotion = Some(v); }
            if let Some(v) = enum_name(varint(&state, 2), &CREW_ROLE) { st.crew_role = Some(v); }
            if let Some(v) = strv(&state, 3) { st.seat_name = Some(v); }
            if let Some(v) = i64v(&state, 4) { st.balance = Some(v); }
            if let Some(v) = enum_name(varint(&state, 5), &OPERATOR_MODE) { st.operator_mode = Some(v); }
            if let Some(loc) = sub(&state, 6) {
                let path: Vec<String> = subs(&loc, 1).iter().filter_map(|h| strv(h, 2).or_else(|| strv(h, 1))).collect();
                if !path.is_empty() {
                    st.location_path = path;
                }
                if let Some(j) = sub(&loc, 2) {
                    if let Some(v) = strv(&j, 2) { st.jurisdiction = Some(v); }
                }
                if let Some(v) = boolv(&loc, 3) { st.armistice = Some(v); }
            }
            if let Some(ac) = sub(&state, 7) {
                if let Some(det) = sub(&ac, 2) {
                    if let Some(v) = strv(&det, 2) { st.contract_title = Some(v); }
                    if let Some(v) = strv(&det, 3) { st.contract_giver = Some(v); }
                    if let Some(obj) = sub(&det, 4) {
                        if let Some(v) = strv(&obj, 1) { st.contract_objective = Some(v); }
                    }
                    if let Some(v) = varint(&det, 5) { st.contract_done = Some(v); }
                    if let Some(v) = varint(&det, 6) { st.contract_total = Some(v); }
                    if let Some(v) = i64v(&det, 7) { st.contract_ends_ms = Some(v); }
                }
            }
            if let Some(v) = varint(&state, 8) { st.crime_stat = Some(v); }
            if let Some(v) = strv(&state, 9) { st.player_name = Some(v); }
        }
        if let Some(env) = sub(&af, 3) {
            if let Some(v) = sane(f32v(&env, 1)) { st.env_temp = Some(v); }
            if let Some(v) = sane(f32v(&env, 2)) { st.env_radiation = Some(v); }
            if let Some(v) = boolv(&env, 3) { st.env_breathable = Some(v); }
        }
    }
    // force feedback(7) partial
    if let Some(ff) = sub(m, 7) {
        if let Some(v) = sane(f32v(&ff, 4)) { st.gunfire = Some(v); }
        if let Some(v) = sane(f32v(&ff, 5)) { st.stick_shaker = Some(v); }
    }
    // turret(8)
    if let Some(tu) = sub(m, 8) {
        if let Some(v) = boolv(&tu, 1) { st.turret_light = Some(v); }
    }
    // game(9)
    if let Some(gf) = sub(m, 9) {
        if let Some(v) = enum_name(varint(&gf, 1), &GAME_STATE) { st.game_state = Some(v); }
        if let Some(v) = boolv(&gf, 2) { st.menu_open = Some(v); }
        if let Some(v) = strv(&gf, 3) { st.game_mode = Some(v); }
        if let Some(dbg) = sub(&gf, 5) {
            if let Some(v) = sane(f32v(&dbg, 1)) { st.fps = Some(v); }
            if let Some(v) = sane(f32v(&dbg, 2)) { st.frame_ms = Some(v); }
            if let Some(net) = sub(&dbg, 7) {
                if let Some(v) = sane(f32v(&net, 1)) { st.ping_ms = Some(v); }
                if let Some(v) = sane(f32v(&net, 2)) { st.packet_loss = Some(v); }
            }
            if let Some(v) = strv(&dbg, 10) { st.shard_id = Some(v); }
            if let Some(v) = strv(&dbg, 11) { st.shard_name = Some(v); }
        }
    }
}

/// The balance out of one TelemetryStreamResponse (actor 6 -> state 2 -> uec_balance 4).
pub fn balance_from_message(msg: &[u8]) -> Option<i64> {
    let m = decode_fields(msg)?;
    let actor = sub(&m, 6)?;
    let state = sub(&actor, 2)?;
    i64v(&state, 4)
}

// --------------------------------------------------------------- HTTP/2 --

const PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";
const FT_DATA: u8 = 0x0;
const FT_HEADERS: u8 = 0x1;
const FT_SETTINGS: u8 = 0x4;
const FT_PING: u8 = 0x6;
const FT_GOAWAY: u8 = 0x7;

fn frame(ftype: u8, flags: u8, stream_id: u32, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(9 + payload.len());
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes()[1..]);
    out.push(ftype);
    out.push(flags);
    out.extend_from_slice(&(stream_id & 0x7FFF_FFFF).to_be_bytes());
    out.extend_from_slice(payload);
    out
}

fn hpack_int(value: usize, prefix_bits: u32) -> Vec<u8> {
    let mask = (1usize << prefix_bits) - 1;
    if value < mask {
        return vec![value as u8];
    }
    let mut out = vec![mask as u8];
    let mut v = value - mask;
    while v >= 0x80 {
        out.push(((v & 0x7F) as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
    out
}

fn hpack_str(s: &str) -> Vec<u8> {
    let mut out = hpack_int(s.len(), 7);
    out.extend_from_slice(s.as_bytes());
    out
}

fn hpack_literal(name: &str, value: &str) -> Vec<u8> {
    let mut out = vec![0u8];
    out.extend(hpack_str(name));
    out.extend(hpack_str(value));
    out
}

fn request_head(authority: &str) -> Vec<u8> {
    let mut block = Vec::new();
    for (n, v) in [
        (":method", "POST"),
        (":scheme", "http"),
        (":path", SERVICE_PATH),
        (":authority", authority),
        ("content-type", "application/grpc"),
        ("user-agent", "sc-stats-rust"),
        ("te", "trailers"),
    ] {
        block.extend(hpack_literal(n, v));
    }
    frame(FT_HEADERS, 0x4, 1, &block)
}

// -------------------------------------------------------------- client --

pub type SharedState = Arc<Mutex<LiveState>>;

pub struct LiveClient {
    state: SharedState,
    stop: Arc<Mutex<Option<Arc<std::sync::atomic::AtomicBool>>>>,
    handle: Option<std::thread::JoinHandle<()>>,
    sock: Arc<Mutex<Option<TcpStream>>>,
}

impl LiveClient {
    pub fn start<F>(folder_supplier: F) -> (SharedState, Self)
    where
        F: Fn() -> String + Send + 'static,
    {
        Self::start_with_wake(folder_supplier, || {})
    }

    /// Like start(), plus a callback invoked whenever the state changes (used by the
    /// GUI to wake egui immediately instead of polling).
    pub fn start_with_wake<F, W>(folder_supplier: F, wake: W) -> (SharedState, Self)
    where
        F: Fn() -> String + Send + 'static,
        W: Fn() + Send + Sync + 'static,
    {
        Self::start_with_wake_in(Arc::new(Mutex::new(LiveState::default())), folder_supplier, wake)
    }

    /// Like start_with_wake, but using a caller-provided shared state (so the wake
    /// callback can read the current live state before deciding to repaint).
    pub fn start_with_wake_in<F, W>(state: SharedState, folder_supplier: F, wake: W) -> (SharedState, Self)
    where
        F: Fn() -> String + Send + 'static,
        W: Fn() + Send + Sync + 'static,
    {
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let stop_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let sock: Arc<Mutex<Option<TcpStream>>> = Arc::new(Mutex::new(None));
        let (st, sf, sk) = (state.clone(), stop_flag.clone(), sock.clone());
        let handle = std::thread::Builder::new()
            .name("sc-telemetry".into())
            .spawn(move || run_loop(st, sf, sk, Box::new(folder_supplier), wake))
            .ok();
        let client = LiveClient {
            state: state.clone(),
            stop: Arc::new(Mutex::new(Some(stop_flag))),
            handle,
            sock,
        };
        (state, client)
    }

    pub fn stop(&mut self) {
        if let Some(flag) = self.stop.lock().unwrap().as_ref() {
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        if let Some(s) = self.sock.lock().unwrap().take() {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn stopped(flag: &std::sync::atomic::AtomicBool) -> bool {
    flag.load(std::sync::atomic::Ordering::SeqCst)
}

fn run_loop(
    state: SharedState,
    stop_flag: Arc<std::sync::atomic::AtomicBool>,
    sock_slot: Arc<Mutex<Option<TcpStream>>>,
    folder_supplier: Box<dyn Fn() -> String + Send>,
    wake: Arc<dyn Fn() + Send + Sync>,
) {
    let is_stopped = |f: &std::sync::atomic::AtomicBool| stopped(f);
    let mut sleep_or_stop = |secs: u64, f: &std::sync::atomic::AtomicBool| {
        let end = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < end {
            if is_stopped(f) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    while !is_stopped(&stop_flag) {
        let folder_str = folder_supplier();
        let folder = std::path::Path::new(&folder_str);
        if folder_str.trim().is_empty() || !folder.is_dir() {
            if set_status(&state, "nofolder", None) { wake(); }
            sleep_or_stop(3, &stop_flag);
            continue;
        }
        let (text, missing) = read_user_cfg(folder);
        if !missing.is_empty() {
            if set_status(&state, "off", None) { wake(); }
            sleep_or_stop(3, &stop_flag);
            continue;
        }
        let mut established_any = false;
        for addr in telemetry_addresses(&text) {
            if is_stopped(&stop_flag) {
                break;
            }
            match stream_once(&state, &stop_flag, &sock_slot, &addr, &wake) {
                Ok(true) => {
                    established_any = true;
                    break;
                }
                _ => continue,
            }
        }
        let changed = {
            let mut st = state.lock().unwrap();
            if st.status != "waiting" && st.status != "off" && st.status != "nofolder" {
                st.status = "waiting".into();
                st.addr = None;
                true
            } else {
                false
            }
        };
        if changed { wake(); }
        sleep_or_stop(if established_any { 1 } else { 3 }, &stop_flag);
    }
}

fn set_status(state: &SharedState, status: &str, addr: Option<String>) -> bool {
    let mut st = state.lock().unwrap();
    let changed = st.status != status
        || (addr.is_some() && st.addr != addr)
        || (addr.is_none() && matches!(status, "waiting" | "off" | "nofolder") && st.addr.is_some());
    st.status = status.into();
    if addr.is_some() {
        st.addr = addr;
    } else if status == "waiting" || status == "off" || status == "nofolder" {
        st.addr = None;
    }
    changed
}

fn recv_exact(stream: &mut TcpStream, n: usize, tick: bool) -> std::io::Result<Option<Vec<u8>>> {
    let mut out = vec![0u8; n];
    let mut filled = 0usize;
    loop {
        match stream.read(&mut out[filled..]) {
            Ok(0) => return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "stream closed")),
            Ok(m) => {
                filled += m;
                if filled == n {
                    return Ok(Some(out));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut => {
                if tick && filled == 0 {
                    return Ok(None);
                }
                continue;
            }
            Err(e) => return Err(e),
        }
    }
}

fn stream_once(
    state: &SharedState,
    stop_flag: &std::sync::atomic::AtomicBool,
    sock_slot: &Arc<Mutex<Option<TcpStream>>>,
    addr: &str,
    wake: &Arc<dyn Fn() + Send + Sync>,
) -> std::io::Result<bool> {
    let socket_addr: SocketAddr = addr
        .to_socket_addrs()
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?
        .next()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::Other, "no address"))?;
    let mut stream = TcpStream::connect_timeout(&socket_addr, Duration::from_secs(2))?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_nodelay(true)?;
    *sock_slot.lock().unwrap() = Some(stream.try_clone()?);
    let result = stream_inner(&mut stream, state, stop_flag, addr, wake);
    if let Some(s) = sock_slot.lock().unwrap().take() {
        drop(s);
    }
    let _ = stream.shutdown(std::net::Shutdown::Both);
    result
}

fn stream_inner(
    stream: &mut TcpStream,
    state: &SharedState,
    stop_flag: &std::sync::atomic::AtomicBool,
    addr: &str,
    wake: &Arc<dyn Fn() + Send + Sync>,
) -> std::io::Result<bool> {
    let mut hello = Vec::new();
    hello.extend_from_slice(PREFACE);
    hello.extend(frame(FT_SETTINGS, 0, 0, &0x0003_0010_0000u64.to_be_bytes()[2..]));
    hello.extend(request_head(addr));
    hello.extend(frame(FT_DATA, 0x1, 1, &[0, 0, 0, 0, 0])); // gRPC frame: uncompressed, empty request
    let window = (8u32 << 20).to_be_bytes();
    hello.extend(frame(0x8, 0, 0, &window));
    hello.extend(frame(0x8, 0, 1, &window));
    stream.write_all(&hello)?;
    if set_status(state, "connected", Some(addr.to_string())) { wake(); }

    let mut established = false;
    let mut buf: Vec<u8> = Vec::new();
    let mut last_frame = Instant::now();
    let mut last_wake = Instant::now() - Duration::from_millis(300);
    let mut last_apply = Instant::now() - Duration::from_millis(300);
    while !stopped(stop_flag) {
        let head = match recv_exact(stream, 9, true)? {
            Some(h) => h,
            None => {
                if last_frame.elapsed() > Duration::from_secs(30) {
                    return Ok(established);
                }
                continue;
            }
        };
        let length = ((head[0] as usize) << 16) | ((head[1] as usize) << 8) | head[2] as usize;
        let ftype = head[3];
        let flags = head[4];
        let stream_id = u32::from_be_bytes([head[5], head[6], head[7], head[8]]) & 0x7FFF_FFFF;
        if length > 16 * 1024 * 1024 {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "frame too large"));
        }
        let payload = if length > 0 {
            recv_exact(stream, length, false)?.unwrap_or_default()
        } else {
            Vec::new()
        };
        last_frame = Instant::now();
        match ftype {
            FT_SETTINGS if flags & 0x1 == 0 => {
                stream.write_all(&frame(FT_SETTINGS, 0x1, 0, &[]))?;
            }
            FT_PING if flags & 0x1 == 0 => {
                stream.write_all(&frame(FT_PING, 0x1, 0, &payload))?;
            }
            FT_DATA if stream_id == 1 => {
                established = true;
                buf.extend_from_slice(&payload);
                while buf.len() >= 5 {
                    let mlen = u32::from_be_bytes([buf[1], buf[2], buf[3], buf[4]]) as usize;
                    if buf.len() < 5 + mlen {
                        break;
                    }
                    let msg: Vec<u8> = buf.drain(..5 + mlen).collect();
                    if let Some(fields) = decode_fields(&msg[5..]) {
                        // Fast path for every message: the balance is two levels down
                        // and cheap to reach. Full apply (all submessage decoding) is
                        // throttled to 4Hz - intermediate states are superseded by the
                        // next message anyway. Event messages are always applied so
                        // no spawn/despawn event is lost.
                        let balance = sub(&fields, 6)
                            .and_then(|a| sub(&a, 2))
                            .and_then(|s| i64v(&s, 4));
                        let has_events = fields.contains_key(&5);
                        {
                            let mut st = state.lock().unwrap();
                            st.frames += 1;
                            if let Some(b) = balance {
                                st.balance = Some(b);
                            }
                            st.status = "live".into();
                        }
                        if has_events || last_apply.elapsed() >= Duration::from_millis(250) {
                            {
                                let mut st = state.lock().unwrap();
                                apply_message(&mut st, &fields);
                                st.status = "live".into();
                            }
                            last_apply = Instant::now();
                        }
                        if last_wake.elapsed() >= Duration::from_millis(250) {
                            wake();
                            last_wake = Instant::now();
                        }
                    }
                }
            }
            FT_HEADERS if stream_id == 1 => {
                established = true;
                if flags & 0x1 != 0 {
                    return Ok(established);
                }
            }
            FT_GOAWAY => return Ok(established),
            _ => {}
        }
    }
    Ok(established)
}
