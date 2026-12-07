//! Analysis: a port of sc_stats.py's analyse() plus its table definitions, so the Rust
//! app shows the same numbers as the Python app for the same logs.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{NaiveDate, NaiveDateTime};

use crate::parser::{clean, clean_text, cluster_times, contract_re, injury_re, is_npc, transfer_re, Session, Ts};

pub type CellRow = Vec<Cell>;

#[derive(Debug, Clone)]
pub enum Cell {
    Empty,
    Int(i64),
    Float(f64),
    Text(String),
    Date(Option<Ts>),
}

impl Cell {
    pub fn fmt(&self) -> String {
        match self {
            Cell::Empty => String::new(),
            Cell::Int(i) => fmt_int(*i),
            Cell::Float(f) => {
                if f.fract() == 0.0 && f.is_finite() {
                    fmt_int(*f as i64)
                } else {
                    fmt_float2(*f)
                }
            }
            Cell::Text(s) => s.clone(),
            Cell::Date(None) => String::new(),
            Cell::Date(Some(d)) => d.format("%Y-%m-%d %H:%M:%S").to_string(),
        }
    }
    fn sort_rank(&self) -> (i32, f64, String) {
        match self {
            Cell::Empty | Cell::Date(None) => (0, 0.0, String::new()),
            Cell::Int(i) => (1, *i as f64, String::new()),
            Cell::Float(f) => (1, *f, String::new()),
            Cell::Date(Some(d)) => (1, d.and_utc().timestamp() as f64, String::new()),
            Cell::Text(s) => (2, 0.0, s.to_lowercase()),
        }
    }
}

impl PartialEq for Cell {
    fn eq(&self, other: &Cell) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}
impl Eq for Cell {}
impl PartialOrd for Cell {
    fn partial_cmp(&self, other: &Cell) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Cell {
    fn cmp(&self, other: &Cell) -> Ordering {
        let a = self.sort_rank();
        let b = other.sort_rank();
        a.0.cmp(&b.0).then(a.1.partial_cmp(&b.1).unwrap_or(Ordering::Equal)).then(a.2.cmp(&b.2))
    }
}

pub fn fmt_int(i: i64) -> String {
    let neg = i < 0;
    let mut digits = i.unsigned_abs().to_string();
    let mut parts: Vec<String> = Vec::new();
    while digits.len() > 3 {
        let split = digits.len() - 3;
        parts.push(digits[split..].to_string());
        digits.truncate(split);
    }
    parts.push(digits);
    parts.reverse();
    format!("{}{}", if neg { "-" } else { "" }, parts.join(","))
}

fn fmt_float2(f: f64) -> String {
    // Python: f"{v:,.2f}"
    let s = format!("{f:.2}");
    let (neg, s) = if let Some(rest) = s.strip_prefix('-') {
        (true, rest.to_string())
    } else {
        (false, s)
    };
    let (intpart, frac) = s.split_once('.').unwrap_or((&s, "00"));
    let grouped = fmt_int(intpart.parse::<i64>().unwrap_or(0));
    format!("{}{grouped}.{frac}", if neg { "-" } else { "" })
}

/// Ordered counter like Python's Counter.most_common: count descending, ties keep
/// first-encountered order.
pub trait Num: Clone + Default + PartialEq + PartialOrd {
    fn one() -> Self;
    fn add(self, other: Self) -> Self;
}
impl Num for i64 {
    fn one() -> i64 {
        1
    }
    fn add(self, other: i64) -> i64 {
        self + other
    }
}
impl Num for f64 {
    fn one() -> f64 {
        1.0
    }
    fn add(self, other: f64) -> f64 {
        self + other
    }
}

#[derive(Debug, Clone, Default)]
pub struct Counter<T: Num> {
    items: Vec<(String, T)>,
    index: HashMap<String, usize>,
}

impl<T: Num> Counter<T> {
    pub fn add(&mut self, key: &str, value: T) {
        match self.index.get(key) {
            Some(&i) => {
                let cur = self.items[i].1.clone();
                self.items[i].1 = cur.add(value);
            }
            None => {
                self.index.insert(key.to_string(), self.items.len());
                self.items.push((key.to_string(), value));
            }
        }
    }
    pub fn inc(&mut self, key: &str) {
        self.add(key, T::one());
    }
    #[allow(dead_code)]
    pub fn get(&self, key: &str) -> T {
        self.index.get(key).map(|&i| self.items[i].1.clone()).unwrap_or_default()
    }
    pub fn most_common(&self) -> Vec<(String, T)> {
        let mut v = self.items.clone();
        v.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(Ordering::Equal));
        v
    }
}

#[derive(Debug, Clone, Default)]
pub struct DayStats {
    pub hours: f64,
    pub deaths: i64,
    pub contracts: i64,
    pub kills: i64,
}

#[derive(Debug, Clone, Default)]
pub struct Data {
    pub since: Option<Ts>,
    pub auec_since: Option<Ts>,
    pub auec_periods: Vec<CellRow>,
    pub auec_log: Vec<CellRow>,
    pub players: Vec<CellRow>,
    pub totals: BTreeMap<String, f64>,
    pub deaths: Vec<CellRow>,
    pub kills: Vec<CellRow>,
    pub vehicles: Vec<CellRow>,
    pub contracts: Vec<CellRow>,
    pub shop: Vec<CellRow>,
    pub commodities: Vec<CellRow>,
    pub qt: Vec<CellRow>,
    pub sessions: Vec<CellRow>,
    pub ships_flown: Vec<(String, i64)>,
    pub ship_hours: Vec<(String, f64)>,
    pub crew_with: Vec<(String, i64)>,
    pub destinations: Vec<(String, i64)>,
    pub contract_names: Vec<(String, i64)>,
    pub items_bought: Vec<(String, i64)>,
    pub per_day: BTreeMap<NaiveDate, DayStats>,
    pub daily: Vec<CellRow>,
    pub ships_used_rows: Vec<CellRow>,
    pub raw: Vec<CellRow>,
}

impl Data {
    pub fn tot_i(&self, key: &str) -> i64 {
        self.totals.get(key).copied().unwrap_or(0.0) as i64
    }
    pub fn tot_f(&self, key: &str) -> f64 {
        self.totals.get(key).copied().unwrap_or(0.0)
    }
}

pub fn parse_wipe_dates(text: &str) -> Result<Vec<NaiveDate>, String> {
    let mut out = Vec::new();
    for part in text.split(|c: char| c == ',' || c == ';' || c.is_whitespace()) {
        if part.is_empty() {
            continue;
        }
        match NaiveDate::parse_from_str(part, "%Y-%m-%d") {
            Ok(d) => out.push(d),
            Err(_) => return Err(format!("'{part}' isn't a date like 2026-10-01")),
        }
    }
    out.sort();
    out.dedup();
    Ok(out)
}

pub fn wipe_resets(cfg: &crate::config::Cfg) -> Vec<(NaiveDate, String)> {
    if !crate::config::get_bool(cfg, "wipe_enabled") {
        return Vec::new();
    }
    match parse_wipe_dates(&crate::config::get_str(cfg, "wipe_dates")) {
        Ok(dates) => dates.into_iter().enumerate().map(|(i, d)| (d, format!("Wipe {}", i + 1))).collect(),
        Err(_) => Vec::new(),
    }
}

const MONEY_KEYS: [&str; 4] = ["transfers", "cargo_sold", "shop_spent", "cargo_bought"];

fn money_row(m: &[f64; 4]) -> Vec<i64> {
    let net = m[0] + m[1] - m[2] - m[3];
    vec![m[0].round() as i64, m[1].round() as i64, m[2].round() as i64, m[3].round() as i64, net.round() as i64]
}

fn kind_index(kind: &str) -> usize {
    MONEY_KEYS.iter().position(|k| *k == kind).unwrap_or(0)
}

pub fn session_key(s: &Session) -> String {
    match s.start {
        Some(t) => t.format("%Y-%m-%d %H:%M:%S%.f").to_string(),
        None => s.file.clone(),
    }
}

pub fn analyse(sessions: &[Session], me: &str, resets: &[(NaiveDate, String)]) -> Data {
    let me_l = me.to_lowercase();
    // (time, kind, amount, session index)
    let mut money_events: Vec<(Option<Ts>, &'static str, f64, usize)> = Vec::new();
    let since_date = resets.last().map(|(d, _)| *d);
    let since: Option<Ts> = since_date.map(|d| d.and_hms_opt(0, 0, 0).unwrap());
    let in_wipe = |ts: Option<Ts>| since.is_none() || ts.map(|t| t >= since.unwrap()).unwrap_or(false);
    let mut stat_idx: Vec<usize> = sessions.iter().enumerate()
        .filter(|(_, s)| in_wipe(s.start))
        .map(|(i, _)| i)
        .collect();
    stat_idx.sort_by_key(|&i| sessions[i].start.unwrap_or(NaiveDateTime::MIN));

    let mut my_ids: HashSet<String> = HashSet::new();
    for s in sessions {
        my_ids.extend(s.geids.keys().cloned());
    }

    let mut totals: BTreeMap<String, f64> = BTreeMap::new();
    let mut t_inc = |totals: &mut BTreeMap<String, f64>, sc: &BTreeMap<String, f64>| {
        for (k, v) in sc {
            *totals.entry(k.clone()).or_default() += v;
        }
    };
    let mut deaths_rows: Vec<CellRow> = Vec::new();
    let mut kill_rows: Vec<CellRow> = Vec::new();
    let mut vehicle_rows: Vec<CellRow> = Vec::new();
    let mut contract_rows: Vec<CellRow> = Vec::new();
    let mut shop_rows: Vec<CellRow> = Vec::new();
    let mut commodity_rows: Vec<CellRow> = Vec::new();
    let mut qt_rows: Vec<CellRow> = Vec::new();
    let mut session_rows: Vec<CellRow> = Vec::new();
    let mut ships_flown: Counter<i64> = Counter::default();
    let mut ship_hours: Counter<f64> = Counter::default();
    let mut crew_with: Counter<i64> = Counter::default();
    let mut destinations: Counter<i64> = Counter::default();
    let mut contract_names: Counter<i64> = Counter::default();
    let mut items_bought: Counter<i64> = Counter::default();
    let mut per_day: BTreeMap<NaiveDate, DayStats> = BTreeMap::new();

    for &si in &stat_idx {
        let s = &sessions[si];
        let mut sc: BTreeMap<String, f64> = BTreeMap::new();
        let mut inc = |sc: &mut BTreeMap<String, f64>, k: &str, v: f64| {
            *sc.entry(k.to_string()).or_default() += v;
        };

        // deaths (current versions)
        let my_dead: Vec<&crate::parser::DeadState> = s.dead_states.iter()
            .filter(|d| d.actor.to_lowercase() == me_l).collect();
        let corpse_starts = cluster_times(&s.corpse_times, 60);
        let mut death_events: Vec<(Option<Ts>, String, String)> = my_dead.iter()
            .map(|d| (d.ts, "Died in destroyed ship".to_string(), clean(d.zone.as_deref().unwrap_or(""))))
            .collect();
        for t in corpse_starts {
            if !death_events.iter().any(|d| d.0.map(|dt| (t - dt).num_seconds().abs() < 180).unwrap_or(false)) {
                death_events.push((Some(t), "Died (gear left on body)".into(), String::new()));
            }
        }
        // deaths/kills (older versions)
        for ev in &s.actor_deaths {
            let weapon = clean(ev.weapon.as_deref().unwrap_or(""));
            let dmg = ev.dmg.clone().unwrap_or_default();
            if ev.victim.to_lowercase() == me_l {
                let cause = if ev.killer.to_lowercase() == me_l || dmg.to_lowercase() == "suicide" {
                    "Suicide".to_string()
                } else if is_npc(&ev.killer) {
                    format!("Killed by NPC/environment ({})", if !weapon.is_empty() { &weapon } else { &dmg })
                } else {
                    inc(&mut sc, "pvp_deaths", 1.0);
                    format!("Killed by {} ({})", ev.killer, if !weapon.is_empty() { &weapon } else { &dmg })
                };
                let dup = death_events.iter().any(|d| {
                    d.0.is_some() && ev.ts.is_some() && (ev.ts.unwrap() - d.0.unwrap()).num_seconds().abs() < 180
                });
                if !dup {
                    death_events.push((ev.ts, cause, clean(ev.zone.as_deref().unwrap_or(""))));
                }
            } else if ev.killer.to_lowercase() == me_l {
                let kind = if is_npc(&ev.victim) { "NPC" } else { "Player" };
                inc(&mut sc, "kills", 1.0);
                inc(&mut sc, if kind == "Player" { "pvp_kills" } else { "npc_kills" }, 1.0);
                kill_rows.push(vec![
                    Cell::Date(ev.ts), Cell::Text(kind.into()),
                    Cell::Text(if kind == "NPC" { clean(&ev.victim) } else { ev.victim.clone() }),
                    Cell::Text(weapon.clone()), Cell::Text(dmg.clone()),
                    Cell::Text(clean(ev.zone.as_deref().unwrap_or(""))), Cell::Text(s.file.clone()),
                ]);
                if let Some(ts) = ev.ts {
                    per_day.entry(ts.date()).or_default().kills += 1;
                }
            }
        }
        death_events.sort_by_key(|d| d.0.unwrap_or(NaiveDateTime::MIN));
        for (ts, cause, where_) in &death_events {
            inc(&mut sc, "deaths", 1.0);
            deaths_rows.push(vec![Cell::Date(*ts), Cell::Text(cause.clone()), Cell::Text(where_.clone()), Cell::Text(s.file.clone())]);
            if let Some(t) = ts {
                per_day.entry(t.date()).or_default().deaths += 1;
            }
        }

        // vehicles destroyed
        for v in &s.vehicles {
            let level = if v.to == "2" { "Destroyed" } else if v.to == "1" { "Disabled" } else { "" };
            let level = if level.is_empty() { format!("Level {}", v.to) } else { level.to_string() };
            let by_me = v.killer.to_lowercase() == me_l || (!v.killer_id.is_empty() && my_ids.contains(&v.killer_id));
            let mine = (!v.owner.is_empty() && my_ids.contains(&v.owner)) || v.driver_name.to_lowercase() == me_l;
            let ship = clean(if !v.cls.is_empty() { &v.cls } else { &v.vehicle });
            let who = if mine && by_me {
                "Your ship (your own fault)"
            } else if mine {
                "Your ship"
            } else if by_me {
                "Destroyed by you"
            } else {
                continue;
            };
            if v.to == "2" {
                if mine {
                    inc(&mut sc, "ships_lost", 1.0);
                } else if by_me {
                    inc(&mut sc, "ships_destroyed", 1.0);
                }
            }
            vehicle_rows.push(vec![
                Cell::Date(v.ts), Cell::Text(who.into()), Cell::Text(level), Cell::Text(ship),
                Cell::Text(v.reason.clone()), Cell::Text(v.killer.clone()), Cell::Text(s.file.clone()),
            ]);
        }

        // ships flown / crewed (each boarding counted once per 5 min)
        let mut last_board: HashMap<(String, String), Option<Ts>> = HashMap::new();
        for (ts, ship, owner) in &s.channels {
            let key = (ship.clone(), owner.clone());
            if let (Some(t), Some(prev)) = (*ts, last_board.get(&key).copied().flatten()) {
                if (t - prev).num_seconds() < 300 {
                    continue;
                }
            }
            last_board.insert(key, *ts);
            ships_flown.inc(ship);
            if owner.to_lowercase() != me_l {
                crew_with.inc(owner);
            }
        }
        let main_ship = if s.channels.is_empty() {
            String::new()
        } else {
            let mut c: Counter<i64> = Counter::default();
            for ch in &s.channels {
                c.inc(&ch.1);
            }
            c.most_common().into_iter().next().map(|(n, _)| n).unwrap_or_default()
        };

        // contracts / notifications
        let mut last_seen: HashMap<(String, String), Option<Ts>> = HashMap::new();
        for (ts, text) in &s.notifications {
            if let Some(cm) = contract_re().captures(text.trim()) {
                let status = cm[1].replace("Contract ", "");
                let name = clean_text(&cm[2]);
                let key = (status.clone(), name.clone());
                if let (Some(t), Some(prev)) = (*ts, last_seen.get(&key).copied().flatten()) {
                    if (t - prev).num_seconds() < 10 {
                        continue;
                    }
                }
                last_seen.insert(key, *ts);
                contract_rows.push(vec![Cell::Date(*ts), Cell::Text(status.clone()), Cell::Text(name.clone()), Cell::Text(s.file.clone())]);
                inc(&mut sc, &format!("contracts_{}", status.to_lowercase()), 1.0);
                if status == "Complete" {
                    contract_names.inc(if name.is_empty() { "Unknown" } else { &name });
                    if let Some(t) = ts {
                        per_day.entry(t.date()).or_default().contracts += 1;
                    }
                }
                continue;
            }
            if let Some(tm) = transfer_re().captures(text.trim()) {
                let amount: f64 = tm[2].replace(',', "").parse().unwrap_or(0.0);
                money_events.push((*ts, "transfers", amount, si));
            } else if injury_re().is_match(text) {
                inc(&mut sc, "injuries", 1.0);
            } else if text.starts_with("Objective Complete") {
                inc(&mut sc, "objectives", 1.0);
            }
        }

        // quantum travel
        let qt_times: Vec<Option<Ts>> = s.qt_arrivals.iter().map(|a| a.0).collect();
        let qt_jumps = cluster_times(&qt_times, 5).len() as f64;
        sc.insert("qt_jumps".into(), qt_jumps);
        for (ts, ship, dest) in &s.qt_targets {
            let label = if dest.starts_with("MISSION_") {
                "Mission marker".to_string()
            } else if dest.starts_with("PartyMemberMarker") {
                "Party member".to_string()
            } else {
                dest.clone()
            };
            destinations.inc(&label);
            qt_rows.push(vec![Cell::Date(*ts), Cell::Text(ship.clone()), Cell::Text(label), Cell::Text(dest.clone()), Cell::Text(s.file.clone())]);
        }

        // money
        for b in &s.shop {
            let price: f64 = b.price.parse().unwrap_or(0.0);
            let qty: f64 = b.qty.parse().unwrap_or(0.0);
            shop_rows.push(vec![
                Cell::Date(b.ts), Cell::Text(b.shop.replace("SCShop_", "")),
                Cell::Text(clean(&b.item)), Cell::Float(qty), Cell::Int(price.round() as i64),
                Cell::Text(b.status.clone()), Cell::Text(s.file.clone()),
            ]);
            if b.status == "Success" {
                inc(&mut sc, "spent_shops", price);
                money_events.push((b.ts, "shop_spent", price, si));
                items_bought.add(&clean(&b.item), qty as i64);
            }
        }
        for c in &s.commodities {
            let price: f64 = c.price.parse().unwrap_or(0.0);
            commodity_rows.push(vec![
                Cell::Date(c.ts), Cell::Text(c.kind.clone()), Cell::Text(c.shop.replace("SCShop_", "")),
                Cell::Float((c.qty * 100.0).round() / 100.0), Cell::Text(c.unit.clone()),
                Cell::Int(price.round() as i64), Cell::Text(s.file.clone()),
            ]);
            inc(&mut sc, if c.kind == "Buy" { "commodity_bought" } else { "commodity_sold" }, price);
            money_events.push((c.ts, if c.kind == "Buy" { "cargo_bought" } else { "cargo_sold" }, price, si));
        }

        let hours = match (s.start, s.end) {
            (Some(a), Some(b)) => (b - a).num_seconds() as f64 / 3600.0,
            _ => 0.0,
        };
        if !main_ship.is_empty() {
            ship_hours.add(&main_ship, hours);
        }
        sc.insert("hours".into(), hours);
        t_inc(&mut totals, &sc);
        *totals.entry("sessions".into()).or_default() += 1.0;
        if let Some(start) = s.start {
            per_day.entry(start.date()).or_default().hours += hours;
        }
        let g = |k: &str| sc.get(k).copied().unwrap_or(0.0);
        session_rows.push(vec![
            Cell::Date(s.start), Cell::Date(s.end),
            Cell::Float((hours * 100.0).round() / 100.0), Cell::Text(main_ship),
            Cell::Int(g("deaths") as i64), Cell::Int(g("ships_lost") as i64),
            Cell::Int(g("ships_destroyed") as i64), Cell::Int(g("contracts_accepted") as i64),
            Cell::Int(g("contracts_complete") as i64), Cell::Int(g("contracts_failed") as i64),
            Cell::Int(g("qt_jumps") as i64), Cell::Int(g("spent_shops").round() as i64),
            Cell::Int(g("commodity_sold").round() as i64), Cell::Text(s.file.clone()),
        ]);
    }

    // aUEC per wipe: also collect money from sessions before the current wipe.
    let mut all_money = money_events.clone();
    for (si, s) in sessions.iter().enumerate() {
        if in_wipe(s.start) {
            continue;
        }
        for b in &s.shop {
            if b.status == "Success" {
                all_money.push((b.ts, "shop_spent", b.price.parse().unwrap_or(0.0), si));
            }
        }
        for c in &s.commodities {
            all_money.push((c.ts, if c.kind == "Buy" { "cargo_bought" } else { "cargo_sold" }, c.price.parse().unwrap_or(0.0), si));
        }
        for (ts, text) in &s.notifications {
            if let Some(tm) = transfer_re().captures(text.trim()) {
                all_money.push((*ts, "transfers", tm[2].replace(',', "").parse().unwrap_or(0.0), si));
            }
        }
    }
    let money_events = all_money;

    #[derive(Default)]
    struct Period {
        sessions: i64,
        first: Option<Ts>,
        last: Option<Ts>,
        money: [f64; 4],
    }
    let period_of = |ts: Option<Ts>| -> i32 {
        let mut idx = -1i32;
        for (i, (d, _)) in resets.iter().enumerate() {
            if let Some(t) = ts {
                if t >= d.and_hms_opt(0, 0, 0).unwrap() {
                    idx = i as i32;
                }
            }
        }
        idx
    };
    let period_name = |i: i32| -> String {
        if i < 0 {
            if let Some((d, _)) = resets.first() {
                format!("Before {d}")
            } else {
                "All time".to_string()
            }
        } else {
            let (d, label) = &resets[i as usize];
            format!("{label} · since {d}")
        }
    };
    let mut by_period: BTreeMap<i32, Period> = BTreeMap::new();
    for s in sessions {
        let k = period_of(s.start);
        let e = by_period.entry(k).or_default();
        e.sessions += 1;
        if s.start.map(|t| e.first.map(|f| t < f).unwrap_or(true)).unwrap_or(false) {
            e.first = s.start;
        }
        if s.end.map(|t| e.last.map(|f| t > f).unwrap_or(true)).unwrap_or(false) {
            e.last = s.end;
        }
    }
    for (ts, kind, amount, si) in &money_events {
        let t = (*ts).or(sessions[*si].start);
        let k = period_of(t);
        by_period.entry(k).or_default().money[kind_index(kind)] += amount;
    }
    let period_rows: Vec<CellRow> = by_period.iter().map(|(i, e)| {
        let mut row = vec![
            Cell::Text(period_name(*i)), Cell::Int(e.sessions),
            Cell::Date(e.first), Cell::Date(e.last),
        ];
        row.extend(money_row(&e.money).into_iter().map(Cell::Int));
        row
    }).collect();
    let current_key = if resets.is_empty() { -1 } else { resets.len() as i32 - 1 };
    let auec_net_current = by_period.get(&current_key).map(|e| money_row(&e.money)[4] as f64).unwrap_or(0.0);
    totals.insert("auec_net_current".into(), auec_net_current);
    totals.insert("auec_transfers".into(),
        money_events.iter().filter(|e| e.1 == "transfers").map(|e| e.2).sum());

    let title_case = |kind: &str| -> String {
        kind.split('_').map(|w| {
            let mut c = w.chars();
            match c.next() {
                Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                None => String::new(),
            }
        }).collect::<Vec<_>>().join(" ")
    };
    let mut auec_log: Vec<CellRow> = money_events.iter().map(|(ts, kind, amount, si)| {
        vec![
            Cell::Date(*ts), Cell::Text(title_case(kind)), Cell::Int(amount.round() as i64),
            Cell::Text(period_name(period_of((*ts).or(sessions[*si].start)))),
            Cell::Text(sessions[*si].file.clone()),
        ]
    }).collect();
    auec_log.sort_by(|a, b| a[0].cmp(&b[0]));

    // players met (all time)
    struct Met {
        sessions: HashSet<String>,
        first: Ts,
        last: Ts,
        how: std::collections::BTreeSet<String>,
    }
    let mut met: BTreeMap<String, Met> = BTreeMap::new();
    for s in sessions {
        for (ts, name, how) in &s.players {
            let Some(ts) = *ts else { continue };
            if name.is_empty() || name.to_lowercase() == me_l || name.to_lowercase() == "none"
                || name.to_lowercase() == "unknown" || is_npc(name) {
                continue;
            }
            let p = met.entry(name.clone()).or_insert_with(|| Met {
                sessions: HashSet::new(), first: ts, last: ts, how: Default::default(),
            });
            p.sessions.insert(session_key(s));
            if ts < p.first { p.first = ts; }
            if ts > p.last { p.last = ts; }
            p.how.insert(how.clone());
        }
    }
    let mut players: Vec<CellRow> = met.iter().map(|(n, p)| vec![
        Cell::Text(n.clone()), Cell::Int(p.sessions.len() as i64),
        Cell::Date(Some(p.first)), Cell::Date(Some(p.last)),
        Cell::Text(p.how.iter().cloned().collect::<Vec<_>>().join(", ")),
    ]).collect();
    players.sort_by(|a, b| {
        let ca = match &a[1] { Cell::Int(i) => *i, _ => 0 };
        let cb = match &b[1] { Cell::Int(i) => *i, _ => 0 };
        cb.cmp(&ca).then(match (&a[0], &b[0]) {
            (Cell::Text(x), Cell::Text(y)) => x.to_lowercase().cmp(&y.to_lowercase()),
            _ => Ordering::Equal,
        })
    });

    let mut raw: Vec<CellRow> = Vec::new();
    for &si in &stat_idx {
        for (ts, kind, line) in &sessions[si].raw {
            raw.push(vec![Cell::Date(*ts), Cell::Text(kind.clone()), Cell::Text(line.clone()), Cell::Text(sessions[si].file.clone())]);
        }
    }
    raw.sort_by(|a, b| a[0].cmp(&b[0]));

    let daily: Vec<CellRow> = per_day.iter().map(|(d, c)| vec![
        Cell::Text(d.format("%Y-%m-%d").to_string()),
        Cell::Float((c.hours * 100.0).round() / 100.0),
        Cell::Int(c.deaths), Cell::Int(c.contracts), Cell::Int(c.kills),
    ]).collect();
    let ships_used_rows = counter_rows_i(&ships_flown.most_common());
    Data {
        since,
        auec_since: since,
        auec_periods: period_rows,
        auec_log,
        players,
        totals,
        deaths: deaths_rows,
        kills: kill_rows,
        vehicles: vehicle_rows,
        contracts: contract_rows,
        shop: shop_rows,
        commodities: commodity_rows,
        qt: qt_rows,
        sessions: session_rows,
        ships_flown: ships_flown.most_common(),
        ship_hours: ship_hours.most_common(),
        crew_with: crew_with.most_common(),
        destinations: destinations.most_common(),
        contract_names: contract_names.most_common(),
        items_bought: items_bought.most_common(),
        per_day,
        daily,
        ships_used_rows,
        raw,
    }
}

pub const NOTE_TEXT: &str = "Note: current Star Citizen versions do not write kills or mission payouts to Game.log.";
pub const ALL_TIME_TABS: [&str; 3] = ["Players Met", "aUEC", "aUEC Log"];

pub fn scope_text(data: &Data) -> String {
    match data.since {
        Some(d) => format!("Stats since wipe {} (Wipe date is ticked). Players Met and the aUEC tabs cover all time.", d.date()),
        None => "Stats cover all time (Wipe date is off).".to_string(),
    }
}

pub fn tab_scope(data: &Data, title: &str) -> String {
    match data.since {
        None => "all time".to_string(),
        Some(d) => {
            if ALL_TIME_TABS.contains(&title) {
                "all time".to_string()
            } else {
                format!("since wipe {}", d.date())
            }
        }
    }
}

pub fn summary_rows(data: &Data) -> Vec<(String, Cell)> {
    let hours = data.tot_f("hours");
    let sessions = data.tot_i("sessions");
    let mut rows: Vec<(String, Cell)> = vec![
        ("Sessions".into(), Cell::Int(sessions)),
        ("Hours played".into(), Cell::Float((hours * 10.0).round() / 10.0)),
        ("Average session (hours)".into(), Cell::Float(if sessions != 0 { (hours / sessions as f64 * 100.0).round() / 100.0 } else { 0.0 })),
        ("Deaths".into(), Cell::Int(data.tot_i("deaths"))),
        ("Your ships destroyed".into(), Cell::Int(data.tot_i("ships_lost"))),
        ("Ships you destroyed".into(), Cell::Int(data.tot_i("ships_destroyed"))),
        ("Contracts accepted".into(), Cell::Int(data.tot_i("contracts_accepted"))),
        ("Contracts completed".into(), Cell::Int(data.tot_i("contracts_complete"))),
        ("Contracts failed".into(), Cell::Int(data.tot_i("contracts_failed"))),
        ("Contracts withdrawn / abandoned".into(), Cell::Int(data.tot_i("contracts_withdrawn") + data.tot_i("contracts_abandoned"))),
        ("Objectives completed".into(), Cell::Int(data.tot_i("objectives"))),
        ("Quantum jumps".into(), Cell::Int(data.tot_i("qt_jumps"))),
        ("Injuries".into(), Cell::Int(data.tot_i("injuries"))),
    ];
    let auec_label = match data.auec_since {
        Some(d) => format!("Net aUEC since wipe ({})", d.date()),
        None => "Net aUEC (all time)".to_string(),
    };
    rows.push((auec_label, Cell::Int(data.tot_f("auec_net_current").round() as i64)));
    rows.push(("aUEC transfers offered to you".into(), Cell::Int(data.tot_f("auec_transfers").round() as i64)));
    rows.push(("aUEC spent in shops".into(), Cell::Int(data.tot_f("spent_shops").round() as i64)));
    rows.push(("aUEC spent on cargo (requested)".into(), Cell::Int(data.tot_f("commodity_bought").round() as i64)));
    rows.push(("aUEC from cargo sales (requested)".into(), Cell::Int(data.tot_f("commodity_sold").round() as i64)));
    if data.tot_i("kills") != 0 {
        let extra = vec![
            ("Kills (older logs only)".to_string(), Cell::Int(data.tot_i("kills"))),
            ("  Player kills".to_string(), Cell::Int(data.tot_i("pvp_kills"))),
            ("  NPC kills".to_string(), Cell::Int(data.tot_i("npc_kills"))),
        ];
        for (i, e) in extra.into_iter().enumerate() {
            rows.insert(4 + i, e);
        }
    }
    rows
}

pub fn top_lists(data: &Data) -> Vec<(&'static str, &Vec<(String, i64)>)> {
    vec![
        ("Ships you boarded most", &data.ships_flown),
        ("Contracts completed", &data.contract_names),
        ("Quantum destinations", &data.destinations),
        ("Crewed with (ship owners)", &data.crew_with),
    ]
}

#[derive(Debug, Clone)]
pub struct TableDef {
    pub title: String,
    pub headers: Vec<String>,
    pub rows: Vec<CellRow>,
    pub extras: Vec<(Vec<String>, Vec<CellRow>)>,
}

fn counter_rows_i(pairs: &[(String, i64)]) -> Vec<CellRow> {
    pairs.iter().map(|(n, c)| vec![Cell::Text(n.clone()), Cell::Int(*c)]).collect()
}

pub fn table_defs(data: &Data) -> Vec<TableDef> {
    let daily: Vec<CellRow> = data.per_day.iter().map(|(d, c)| vec![
        Cell::Text(d.format("%Y-%m-%d").to_string()),
        Cell::Float((c.hours * 100.0).round() / 100.0),
        Cell::Int(c.deaths), Cell::Int(c.contracts), Cell::Int(c.kills),
    ]).collect();
    let txt = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<String>>();
    let mut defs = vec![
        TableDef { title: "Sessions".into(), headers: txt(&["Start", "End", "Hours", "Main Ship", "Deaths", "Ships Lost", "Ships Destroyed", "Contracts Accepted", "Contracts Done", "Contracts Failed", "QT Jumps", "Shop Spend", "Cargo Sales", "Log File"]), rows: data.sessions.clone(), extras: vec![] },
        TableDef { title: "Daily".into(), headers: txt(&["Date", "Hours", "Deaths", "Contracts Done", "Kills"]), rows: daily, extras: vec![] },
        TableDef { title: "Deaths".into(), headers: txt(&["Time", "What Happened", "Where / Ship", "Log File"]), rows: data.deaths.clone(), extras: vec![] },
        TableDef { title: "Ships Destroyed".into(), headers: txt(&["Time", "Whose", "Result", "Ship", "Reason", "Destroyed By", "Log File"]), rows: data.vehicles.clone(), extras: vec![] },
        TableDef { title: "Contracts".into(), headers: txt(&["Time", "Status", "Contract", "Log File"]), rows: data.contracts.clone(),
            extras: vec![(txt(&["Completed Contract", "Times"]), counter_rows_i(&data.contract_names))] },
        TableDef { title: "Ships Used".into(), headers: txt(&["Ship", "Times Boarded"]), rows: counter_rows_i(&data.ships_flown),
            extras: vec![
                (txt(&["Main Ship of Session", "Hours"]), data.ship_hours.iter().map(|(n, h)| vec![Cell::Text(n.clone()), Cell::Float((h * 10.0).round() / 10.0)]).collect()),
                (txt(&["Ship Owner (crewed with)", "Times"]), counter_rows_i(&data.crew_with)),
            ] },
        TableDef { title: "aUEC".into(), headers: txt(&["Wipe", "Sessions", "First", "Last", "Transfers In", "Cargo Sales", "Shop Spend", "Cargo Bought", "Net aUEC"]), rows: data.auec_periods.clone(), extras: vec![] },
        TableDef { title: "aUEC Log".into(), headers: txt(&["Time", "Type", "aUEC", "Wipe", "Log File"]), rows: data.auec_log.clone(), extras: vec![] },
        TableDef { title: "Players Met".into(), headers: txt(&["Player", "Times Met (sessions)", "First Met", "Last Met", "Seen As"]), rows: data.players.clone(), extras: vec![] },
        TableDef { title: "Quantum Travel".into(), headers: txt(&["Time", "Ship", "Destination", "Raw Destination", "Log File"]), rows: data.qt.clone(),
            extras: vec![(txt(&["Destination", "Times"]), counter_rows_i(&data.destinations))] },
        TableDef { title: "Shopping".into(), headers: txt(&["Time", "Shop", "Item", "Qty", "aUEC", "Result", "Log File"]), rows: data.shop.clone(),
            extras: vec![(txt(&["Item", "Total Bought"]), counter_rows_i(&data.items_bought))] },
        TableDef { title: "Cargo Trading".into(), headers: txt(&["Time", "Buy/Sell", "Terminal", "Qty", "Unit", "aUEC", "Log File"]), rows: data.commodities.clone(), extras: vec![] },
    ];
    if data.tot_i("kills") != 0 {
        defs.push(TableDef { title: "Kills".into(), headers: txt(&["Time", "Type", "Victim", "Weapon", "Damage", "Zone", "Log File"]), rows: data.kills.clone(), extras: vec![] });
    }
    defs
}

// ------------------------------------------------- reference-based tables --
// The GUI renders tables from these instead of cloning every row into a
// TableDef cache (the cache duplicated all row strings in memory).

pub struct TableRef<'a> {
    pub title: &'a str,
    pub headers: &'static [&'static str],
    pub rows: &'a [CellRow],
    pub extras: Vec<(&'static [&'static str], Vec<CellRow>)>,
}

pub fn table_titles(data: &Data) -> Vec<String> {
    let mut v: Vec<String> = ["Sessions", "Daily", "Deaths", "Ships Destroyed", "Contracts",
        "Ships Used", "aUEC", "aUEC Log", "Players Met", "Quantum Travel", "Shopping",
        "Cargo Trading"].iter().map(|s| s.to_string()).collect();
    if data.tot_i("kills") != 0 {
        v.push("Kills".to_string());
    }
    v
}

pub fn table_refs(data: &Data) -> Vec<TableRef<'_>> {
    let mut defs: Vec<TableRef<'_>> = vec![
        TableRef { title: "Sessions", headers: &["Start", "End", "Hours", "Main Ship", "Deaths", "Ships Lost", "Ships Destroyed", "Contracts Accepted", "Contracts Done", "Contracts Failed", "QT Jumps", "Shop Spend", "Cargo Sales", "Log File"], rows: &data.sessions, extras: vec![] },
        TableRef { title: "Daily", headers: &["Date", "Hours", "Deaths", "Contracts Done", "Kills"], rows: &data.daily, extras: vec![] },
        TableRef { title: "Deaths", headers: &["Time", "What Happened", "Where / Ship", "Log File"], rows: &data.deaths, extras: vec![] },
        TableRef { title: "Ships Destroyed", headers: &["Time", "Whose", "Result", "Ship", "Reason", "Destroyed By", "Log File"], rows: &data.vehicles, extras: vec![] },
        TableRef { title: "Contracts", headers: &["Time", "Status", "Contract", "Log File"], rows: &data.contracts,
            extras: vec![(&["Completed Contract", "Times"], counter_rows_i(&data.contract_names))] },
        TableRef { title: "Ships Used", headers: &["Ship", "Times Boarded"], rows: &data.ships_used_rows,
            extras: vec![
                (&["Main Ship of Session", "Hours"][..], data.ship_hours.iter().map(|(n, h)| vec![Cell::Text(n.clone()), Cell::Float((h * 10.0).round() / 10.0)]).collect::<Vec<CellRow>>()),
                (&["Ship Owner (crewed with)", "Times"][..], counter_rows_i(&data.crew_with)),
            ] },
        TableRef { title: "aUEC", headers: &["Wipe", "Sessions", "First", "Last", "Transfers In", "Cargo Sales", "Shop Spend", "Cargo Bought", "Net aUEC"], rows: &data.auec_periods, extras: vec![] },
        TableRef { title: "aUEC Log", headers: &["Time", "Type", "aUEC", "Wipe", "Log File"], rows: &data.auec_log, extras: vec![] },
        TableRef { title: "Players Met", headers: &["Player", "Times Met (sessions)", "First Met", "Last Met", "Seen As"], rows: &data.players, extras: vec![] },
        TableRef { title: "Quantum Travel", headers: &["Time", "Ship", "Destination", "Raw Destination", "Log File"], rows: &data.qt,
            extras: vec![(&["Destination", "Times"], counter_rows_i(&data.destinations))] },
        TableRef { title: "Shopping", headers: &["Time", "Shop", "Item", "Qty", "aUEC", "Result", "Log File"], rows: &data.shop,
            extras: vec![(&["Item", "Total Bought"], counter_rows_i(&data.items_bought))] },
        TableRef { title: "Cargo Trading", headers: &["Time", "Buy/Sell", "Terminal", "Qty", "Unit", "aUEC", "Log File"], rows: &data.commodities, extras: vec![] },
    ];
    if data.tot_i("kills") != 0 {
        defs.push(TableRef { title: "Kills", headers: &["Time", "Type", "Victim", "Weapon", "Damage", "Zone", "Log File"], rows: &data.kills, extras: vec![] });
    }
    defs
}
