//! Game.log parsing. A direct port of sc_stats.py's parse_log: same patterns, same
//! branches, same quirks, so both apps produce the same sessions from the same logs.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use chrono::{DateTime, Local, NaiveDateTime, TimeZone, Utc};
use regex::Regex;

pub type Ts = NaiveDateTime;
pub type CountMap = BTreeMap<String, i64>;

#[derive(Debug, Clone, Default)]
pub struct ActorDeath {
    pub ts: Option<Ts>,
    pub victim: String,
    pub killer: String,
    pub weapon: Option<String>,
    pub dmg: Option<String>,
    pub zone: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct DeadState {
    pub ts: Option<Ts>,
    pub actor: String,
    pub zone: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Vehicle {
    pub ts: Option<Ts>,
    pub vehicle: String,
    pub cls: String,
    pub owner: String,
    pub driver_name: String,
    pub driver: String,
    pub to: String,
    pub reason: String,
    pub killer: String,
    pub killer_id: String,
}

#[derive(Debug, Clone, Default)]
pub struct ShopBuy {
    pub ts: Option<Ts>,
    pub shop_id: String,
    pub shop: String,
    pub price: String,
    pub item: String,
    pub qty: String,
    pub status: String,
}

#[derive(Debug, Clone, Default)]
pub struct Commodity {
    pub ts: Option<Ts>,
    pub kind: String, // "Buy" / "Sell"
    pub shop: String,
    pub qty: f64,
    pub unit: String,
    pub price: String,
}

#[derive(Debug, Clone, Default)]
pub struct Session {
    pub file: String,
    pub start: Option<Ts>,
    pub end: Option<Ts>,
    pub handles: CountMap,
    pub geids: CountMap,
    pub actor_deaths: Vec<ActorDeath>,
    pub dead_states: Vec<DeadState>,
    pub corpse_times: Vec<Option<Ts>>,
    pub vehicles: Vec<Vehicle>,
    pub notifications: Vec<(Option<Ts>, String)>,
    pub channels: Vec<(Option<Ts>, String, String)>,
    pub qt_targets: Vec<(Option<Ts>, String, String)>,
    pub qt_arrivals: Vec<(Option<Ts>, String)>,
    pub shop: Vec<ShopBuy>,
    pub commodities: Vec<Commodity>,
    pub players: Vec<(Option<Ts>, String, String)>,
    pub raw: Vec<(Option<Ts>, String, String)>,
}

struct Patterns {
    ts: Regex,
    handles: Vec<Regex>,
    geid: Regex,
    actor_death: Regex,
    dead_state: Regex,
    veh_destroyed: Regex,
    old_veh: Regex,
    notify: Regex,
    channel: Regex,
    qt_target: Regex,
    qt_arrived: Regex,
    shop_buy: Regex,
    shop_resp: Regex,
    shop_id: Regex,
    comm_buy: Regex,
    comm_sell: Regex,
    qt_by: Regex,
    attach: Regex,
    id_suffix: Regex,
}

fn patterns() -> &'static Patterns {
    static P: OnceLock<Patterns> = OnceLock::new();
    P.get_or_init(|| Patterns {
        ts: Regex::new(r"^<(\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?)Z?>").unwrap(),
        handles: vec![
            Regex::new(r"User Login Success - Handle\[([^\]]+)\]").unwrap(),
            Regex::new(r"<AccountLoginCharacterStatus_Character>.*? - name (\S+) -").unwrap(),
        ],
        geid: Regex::new(r"<AccountLoginCharacterStatus_Character>.*? - geid (\d+) -").unwrap(),
        actor_death: Regex::new(r"<Actor Death> CActor::Kill: '(?P<victim>[^']*)' \[\d*\](?: in zone '(?P<zone>[^']*)')? killed by '(?P<killer>[^']*)' \[\d*\](?: using '(?P<weapon>[^']*)')?(?:.*?with damage type '(?P<dmg>[^']*)')?").unwrap(),
        dead_state: Regex::new(r"<\[ActorState\] Dead>.*?Actor '(?P<actor>[^']*)' \[\d*\] ejected from zone '(?P<zone>[^']*)'(?:.*? to zone '(?P<to>[^']*)')?").unwrap(),
        veh_destroyed: Regex::new(r"<Vehicle Destroyed> Vehicle '(?P<vehicle>[^']*)' \[\d*\] class '(?P<cls>[^']*)' \(owner player \[(?P<owner>\d*)\], driver \[(?P<driver>\d*)\]\) destroyed: reason \[(?P<reason>[^\]]*)\] level \[(?P<from>\d+)\] -> \[(?P<to>\d+)\].*?killer '(?P<killer>[^']*)' \[(?P<killer_id>\d*)\]").unwrap(),
        old_veh: Regex::new(r"<Vehicle Destruction>.*?Vehicle '(?P<vehicle>[^']*)' \[\d*\].*?driven by '(?P<driver>[^']*)'.*?from destroy level (?P<from>\d+) to (?P<to>\d+) caused by '(?P<killer>[^']*)'(?:.*?with '(?P<reason>[^']*)')?").unwrap(),
        notify: Regex::new(r#"<SHUDEvent_OnNotification> Added notification "([^"]*)"#).unwrap(),
        channel: Regex::new(r"You have joined channel '(?P<ship>.+?) : (?P<owner>[^']+)'").unwrap(),
        qt_target: Regex::new(r"<Player Selected Quantum Target - Local>.*?\| (?P<ship>[^|\[]+)\[\d+\]\|.*?selected point (?P<dest>\S+) as their destination").unwrap(),
        qt_arrived: Regex::new(r"<Quantum Drive Arrived - Arrived at Final Destination>.*?\| (?P<ship>[^|\[]+)\[\d+\]\|").unwrap(),
        shop_buy: Regex::new(r"<CEntityComponentShop(?:UI|ping)Provider::Send(?:Shop|StandardItem)BuyRequest> .*?shopId\[(?P<shop_id>\d+)\] shopName\[(?P<shop>[^\]]*)\].*?client_price\[(?P<price>[\d.]+)\].*?itemName\[(?P<item>[^\]]*)\] quantity\[(?P<qty>[\d.]+)\]").unwrap(),
        shop_resp: Regex::new(r"<CEntityComponentShop(?:UI|ping)Provider::RmShopFlowResponse>.*?result\[(?P<result>\w+)\]").unwrap(),
        shop_id: Regex::new(r"shopId\[(\d+)\]").unwrap(),
        comm_buy: Regex::new(r"<CEntityComponentCommodityUIProvider::SendCommodityBuyRequest> .*?shopName\[(?P<shop>[^\]]*)\].*? price\[(?P<price>[\d.]+)\].*?quantity\[(?P<qty>[\d.]+) cSCU\]").unwrap(),
        comm_sell: Regex::new(r"<CEntityComponentCommodityUIProvider::SendCommoditySellRequest> .*?shopName\[(?P<shop>[^\]]*)\].*?amount\[(?P<price>[\d.]+)\].*?quantity\[(?P<qty>[\d.]+)").unwrap(),
        qt_by: Regex::new(r"Quantum Travel Calibration (?:Started|Complete) By ([\w-]+)").unwrap(),
        attach: Regex::new(r"ENTITY ATTACHMENT id = \d+ name = ([\w-]+) to unblock").unwrap(),
        id_suffix: Regex::new(r"_\d{5,}$").unwrap(),
    })
}

pub fn contract_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^(Contract (?:Accepted|Complete|Failed|Withdrawn|Abandoned|Shared))\s*:\s*(.*)$").unwrap())
}
pub fn transfer_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^([\w-]+) wants to send you ([\d,]+) UEC").unwrap())
}
pub fn injury_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^(Minor|Moderate|Severe) Injury Detected - (.*?) - Tier (\d)").unwrap())
}

pub fn clean(name: &str) -> String {
    patterns().id_suffix.replace(name.trim(), "").to_string()
}

pub fn clean_text(text: &str) -> String {
    static MISSION: OnceLock<Regex> = OnceLock::new();
    static TAG: OnceLock<Regex> = OnceLock::new();
    let mission = MISSION.get_or_init(|| Regex::new(r"~mission\([^)]*\)").unwrap());
    let tag = TAG.get_or_init(|| Regex::new(r"</?EM\d*>").unwrap());
    let a = mission.replace_all(text, "");
    let b = tag.replace_all(&a, " ");
    b.split_whitespace().collect::<Vec<_>>().join(" ").trim_matches(|c| c == ' ' || c == ':' || c == '\n' || c == '\t' || c == '\u{a0}').to_string()
}

pub fn parse_ts(s: &str) -> Option<Ts> {
    let s = s.strip_suffix('Z').unwrap_or(s);
    for fmt in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%dT%H:%M:%S"] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(s, fmt) {
            // Log times are UTC; convert to this PC's local time (naive, like the Python app).
            let utc: DateTime<Utc> = DateTime::from_naive_utc_and_offset(naive, Utc);
            return Some(utc.with_timezone(&Local).naive_local());
        }
    }
    None
}

pub fn is_npc(name: &str) -> bool {
    let n = name.to_lowercase();
    n.is_empty()
        || n == "unknown"
        || n.contains("npc")
        || ["pu_", "ai_", "kopion", "marok", "quasigrazer"].iter().any(|p| n.starts_with(p))
        || patterns().id_suffix.is_match(name) && name.rsplit('_').next().map(|s| s.len() >= 9 && s.chars().all(|c| c.is_ascii_digit())).unwrap_or(false)
}

pub fn find_logs(folder: &Path) -> Vec<PathBuf> {
    let mut logs = Vec::new();
    let game_log = folder.join("Game.log");
    if game_log.is_file() {
        logs.push(game_log);
    }
    let backups = folder.join("logbackups");
    if backups.is_dir() {
        if let Ok(entries) = std::fs::read_dir(&backups) {
            let mut names: Vec<PathBuf> = entries.flatten().map(|e| e.path())
                .filter(|p| p.extension().map(|x| x.to_string_lossy().to_lowercase() == "log").unwrap_or(false))
                .collect();
            names.sort();
            logs.extend(names);
        }
    }
    logs
}

pub fn is_live_folder(path: &Path) -> bool {
    path.is_dir()
        && (path.join("Game.log").is_file()
            || path.join("logbackups").is_dir()
            || path.join("Bin64").join("StarCitizen.exe").is_file())
}

pub fn detect_handles(logs: &[PathBuf]) -> Vec<String> {
    let p = patterns();
    let mut counts: CountMap = BTreeMap::new();
    for path in logs {
        if let Ok(bytes) = std::fs::read(path) {
            let text = String::from_utf8_lossy(&bytes);
            for (i, line) in text.lines().enumerate() {
                if i > 3000 {
                    break;
                }
                for rx in &p.handles {
                    if let Some(c) = rx.captures(line) {
                        *counts.entry(c[1].trim().to_string()).or_default() += 1;
                    }
                }
            }
        }
    }
    let mut v: Vec<(String, i64)> = counts.into_iter().collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    v.into_iter().map(|(h, _)| h).collect()
}

const CORPSE_TAG: &str = "CSCActorCorpseUtils::PopulateItemPortForItemRecoveryEntitlement";

pub fn parse_log(path: &Path) -> Session {
    let p = patterns();
    let mut s = Session {
        file: path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
        ..Default::default()
    };
    // Logs may contain invalid UTF-8; Python reads with errors="ignore". Lossy decode
    // keeps the ASCII event lines (all the patterns are ASCII) intact either way.
    let text: String = std::fs::read(path)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    let mut pending_buys: Vec<usize> = Vec::new();
    for line in text.lines() {
        let caps = p.ts.captures(line);
        let ts = caps.as_ref().and_then(|c| c.get(1)).and_then(|m| parse_ts(m.as_str()));
        if let Some(t) = ts {
            if s.start.is_none() {
                s.start = Some(t);
            }
            s.end = Some(t);
        }
        if !line.get(30..).unwrap_or("").contains('<') {
            continue;
        }
        let text_only: String = match &caps {
            Some(c) => line[c.get(0).unwrap().end()..].trim().to_string(),
            None => line.trim().to_string(),
        };
        let mut login = false;
        for rx in &p.handles {
            if let Some(c) = rx.captures(line) {
                *s.handles.entry(c[1].trim().to_string()).or_default() += 1;
                login = true;
            }
        }
        if login {
            s.raw.push((ts, "Login".into(), text_only.clone()));
        }
        if let Some(c) = p.geid.captures(line) {
            *s.geids.entry(c[1].to_string()).or_default() += 1;
        }

        if line.contains("<SHUDEvent_OnNotification>") {
            if let Some(nm) = p.notify.captures(line) {
                let text = nm[1].to_string();
                let cm = p.channel.captures(&text);
                if let Some(qb) = p.qt_by.captures(&text) {
                    s.players.push((ts, qb[1].to_string(), "Party (quantum)".into()));
                }
                if let Some(cm) = cm {
                    let ship = cm["ship"].trim().to_string();
                    let owner = cm["owner"].trim().to_string();
                    s.channels.push((ts, ship, owner.clone()));
                    s.players.push((ts, owner, "Ship crew".into()));
                    s.raw.push((ts, "Ship boarded".into(), text_only.clone()));
                } else {
                    s.notifications.push((ts, text.clone()));
                    if let Some(ct) = contract_re().captures(text.trim()) {
                        s.raw.push((ts, ct[1].to_string(), text_only.clone()));
                    } else if transfer_re().is_match(text.trim()) {
                        s.raw.push((ts, "aUEC transfer offered".into(), text_only.clone()));
                    } else if injury_re().is_match(&text) {
                        s.raw.push((ts, "Injury".into(), text_only.clone()));
                    } else if text.starts_with("Objective Complete") {
                        s.raw.push((ts, "Objective complete".into(), text_only.clone()));
                    }
                }
            }
        } else if line.contains("ENTITY ATTACHMENT") {
            if let Some(am) = p.attach.captures(line) {
                s.players.push((ts, am[1].to_string(), "Nearby (med bed)".into()));
            }
        } else if line.contains(CORPSE_TAG) {
            s.corpse_times.push(ts);
            s.raw.push((ts, "Death (gear on body)".into(), text_only.clone()));
        } else if line.contains("<[ActorState] Dead>") {
            if let Some(dm) = p.dead_state.captures(line) {
                s.dead_states.push(DeadState {
                    ts,
                    actor: dm["actor"].to_string(),
                    zone: dm.name("zone").map(|m| m.as_str().to_string()),
                });
                s.raw.push((ts, "Death (ship destroyed)".into(), text_only.clone()));
            }
        } else if line.contains("<Vehicle Destroyed>") {
            if let Some(vm) = p.veh_destroyed.captures(line) {
                let g = |n: &str| vm.name(n).map(|m| m.as_str().to_string()).unwrap_or_default();
                s.vehicles.push(Vehicle {
                    ts,
                    vehicle: g("vehicle"), cls: g("cls"), owner: g("owner"),
                    driver_name: g("driver"), driver: g("driver"),
                    to: g("to"), reason: g("reason"), killer: g("killer"), killer_id: g("killer_id"),
                });
                let killer = g("killer");
                s.players.push((ts, killer, "Destroyed a ship".into()));
                let kind = if g("to") == "2" { "Ship destroyed" } else { "Ship disabled" };
                s.raw.push((ts, kind.into(), text_only.clone()));
            }
        } else if line.contains("<Vehicle Destruction>") {
            if let Some(vm) = p.old_veh.captures(line) {
                let g = |n: &str| vm.name(n).map(|m| m.as_str().to_string()).unwrap_or_default();
                s.vehicles.push(Vehicle {
                    ts,
                    cls: clean(&g("vehicle")),
                    vehicle: g("vehicle"),
                    driver_name: g("driver"),
                    to: g("to"), reason: g("reason"), killer: g("killer"),
                    ..Default::default()
                });
                let kind = if g("to") == "2" { "Ship destroyed" } else { "Ship disabled" };
                s.raw.push((ts, kind.into(), text_only.clone()));
            }
        } else if line.contains("<Actor Death>") {
            if let Some(am) = p.actor_death.captures(line) {
                let g = |n: &str| am.name(n).map(|m| m.as_str().to_string());
                s.actor_deaths.push(ActorDeath {
                    ts,
                    victim: g("victim").unwrap_or_default(),
                    killer: g("killer").unwrap_or_default(),
                    weapon: g("weapon"), dmg: g("dmg"), zone: g("zone"),
                });
                s.raw.push((ts, "Kill / death".into(), text_only.clone()));
            }
        } else if line.contains("<EndMission>") {
            s.raw.push((ts, "Mission ended".into(), text_only.clone()));
        } else if line.contains("<Player Selected Quantum Target - Local>") {
            if let Some(qm) = p.qt_target.captures(line) {
                s.qt_targets.push((ts, clean(&qm["ship"]), clean(&qm["dest"])));
                s.raw.push((ts, "Quantum target set".into(), text_only.clone()));
            }
        } else if line.contains("<Quantum Drive Arrived - Arrived at Final Destination>") {
            if let Some(qm) = p.qt_arrived.captures(line) {
                s.qt_arrivals.push((ts, clean(&qm["ship"])));
                s.raw.push((ts, "Quantum arrival".into(), text_only.clone()));
            }
        } else if line.contains("BuyRequest>") && line.contains("SShopBuyRequest") {
            if let Some(bm) = p.shop_buy.captures(line) {
                let g = |n: &str| bm.name(n).map(|m| m.as_str().to_string()).unwrap_or_default();
                s.shop.push(ShopBuy {
                    ts, shop_id: g("shop_id"), shop: g("shop"), price: g("price"),
                    item: g("item"), qty: g("qty"), status: "No confirmation".into(),
                });
                pending_buys.push(s.shop.len() - 1);
                s.raw.push((ts, "Shop purchase".into(), text_only.clone()));
            }
        } else if line.contains("::RmShopFlowResponse>") {
            if let Some(rm) = p.shop_resp.captures(line) {
                if !pending_buys.is_empty() {
                    let sid = p.shop_id.captures(line).map(|c| c[1].to_string());
                    let pos = pending_buys.iter().position(|&i| sid.is_some() && s.shop[i].shop_id == sid.as_deref().unwrap_or(""))
                        .unwrap_or(0);
                    let idx = pending_buys.remove(pos);
                    s.shop[idx].status = rm["result"].to_string();
                    s.raw.push((ts, "Shop response".into(), text_only.clone()));
                }
            }
        } else if line.contains("SendCommodityBuyRequest>") {
            if let Some(cm) = p.comm_buy.captures(line) {
                let g = |n: &str| cm.name(n).map(|m| m.as_str().to_string()).unwrap_or_default();
                s.commodities.push(Commodity {
                    ts, kind: "Buy".into(), shop: g("shop"),
                    qty: g("qty").parse::<f64>().unwrap_or(0.0) / 100.0,
                    unit: "SCU".into(), price: g("price"),
                });
                s.raw.push((ts, "Cargo buy".into(), text_only.clone()));
            }
        } else if line.contains("SendCommoditySellRequest>") {
            if let Some(cm) = p.comm_sell.captures(line) {
                let g = |n: &str| cm.name(n).map(|m| m.as_str().to_string()).unwrap_or_default();
                s.commodities.push(Commodity {
                    ts, kind: "Sell".into(), shop: g("shop"),
                    qty: g("qty").parse::<f64>().unwrap_or(0.0),
                    unit: "box".into(), price: g("price"),
                });
                s.raw.push((ts, "Cargo sell".into(), text_only.clone()));
            }
        }
    }
    s
}

/// Group timestamps that are close together; return the first time of each group.
pub fn cluster_times(times: &[Option<Ts>], gap_seconds: i64) -> Vec<Ts> {
    let mut sorted: Vec<Ts> = times.iter().flatten().copied().collect();
    sorted.sort();
    let mut out: Vec<(Ts, Ts)> = Vec::new();
    for t in sorted {
        match out.last_mut() {
            None => out.push((t, t)),
            Some(last) => {
                if (t - last.1).num_seconds() > gap_seconds {
                    out.push((t, t));
                } else {
                    last.1 = t;
                }
            }
        }
    }
    out.into_iter().map(|(a, _)| a).collect()
}
