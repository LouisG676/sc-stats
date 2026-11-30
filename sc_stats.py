"""
Star Citizen Stats -> Spreadsheet

Run it normally: pick your Star Citizen folder (the ...\\StarCitizen\\LIVE folder),
it reads Game.log plus every log in logbackups and builds an Excel workbook.
It can also set itself up to rebuild the spreadsheet automatically every time
Star Citizen closes.

    python sc_stats.py            normal run (dialogs)
    python sc_stats.py --update   rebuild after the game closes (used by sc_watcher.py)
    python sc_stats.py --once     rebuild using saved settings, no questions
"""

import json
import lzma
import os
import re
import struct
import subprocess
import sys
from collections import Counter, defaultdict
from datetime import datetime, timedelta, timezone

import tkinter as tk
from tkinter import messagebox

try:
    import openpyxl
except ImportError:
    if getattr(sys, "frozen", False):
        raise  # the .exe always includes it
    subprocess.call([sys.executable, "-m", "pip", "install", "--quiet", "openpyxl"])
    import openpyxl

from openpyxl.styles import Alignment, Font, PatternFill
from openpyxl.utils import get_column_letter

from sc_watcher import APP_DIR, VERSION, app_cmd, watcher_cmd  # works both as scripts and as SCStats.exe

CONFIG_PATH = os.path.join(APP_DIR, "sc_stats_config.json")
STARTUP_DIR = os.path.join(os.environ.get("APPDATA", ""), r"Microsoft\Windows\Start Menu\Programs\Startup")
STARTUP_FILE = os.path.join(STARTUP_DIR, "SC Stats Watcher.vbs")

# ---------------------------------------------------------------- patterns --

TS_RE = re.compile(r"^<(\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?)Z?>")
HANDLE_RES = [
    re.compile(r"User Login Success - Handle\[([^\]]+)\]"),
    re.compile(r"<AccountLoginCharacterStatus_Character>.*? - name (\S+) -"),
]
GEID_RE = re.compile(r"<AccountLoginCharacterStatus_Character>.*? - geid (\d+) -")

# Older game versions (kills were logged on your PC)
ACTOR_DEATH_RE = re.compile(
    r"<Actor Death> CActor::Kill: '(?P<victim>[^']*)' \[\d*\]"
    r"(?: in zone '(?P<zone>[^']*)')?"
    r" killed by '(?P<killer>[^']*)' \[\d*\]"
    r"(?: using '(?P<weapon>[^']*)')?"
    r"(?:.*?with damage type '(?P<dmg>[^']*)')?")

# Current game versions
DEAD_STATE_RE = re.compile(
    r"<\[ActorState\] Dead>.*?Actor '(?P<actor>[^']*)' \[\d*\] ejected from zone '(?P<zone>[^']*)'"
    r"(?:.*? to zone '(?P<to>[^']*)')?")
CORPSE_TAG = "CSCActorCorpseUtils::PopulateItemPortForItemRecoveryEntitlement"
VEH_DESTROYED_RE = re.compile(
    r"<Vehicle Destroyed> Vehicle '(?P<vehicle>[^']*)' \[\d*\] class '(?P<cls>[^']*)'"
    r" \(owner player \[(?P<owner>\d*)\], driver \[(?P<driver>\d*)\]\)"
    r" destroyed: reason \[(?P<reason>[^\]]*)\] level \[(?P<from>\d+)\] -> \[(?P<to>\d+)\]"
    r".*?killer '(?P<killer>[^']*)' \[(?P<killer_id>\d*)\]")
OLD_VEH_RE = re.compile(
    r"<Vehicle Destruction>.*?Vehicle '(?P<vehicle>[^']*)' \[\d*\]"
    r".*?driven by '(?P<driver>[^']*)'"
    r".*?from destroy level (?P<from>\d+) to (?P<to>\d+)"
    r" caused by '(?P<killer>[^']*)'"
    r"(?:.*?with '(?P<reason>[^']*)')?")
NOTIFY_RE = re.compile(r'<SHUDEvent_OnNotification> Added notification "([^"]*)')
CHANNEL_RE = re.compile(r"You have joined channel '(?P<ship>.+?) : (?P<owner>[^']+)'")
END_MISSION_RE = re.compile(r"<EndMission> .*?MissionId\[(?P<id>[^\]]*)\] Player\[(?P<player>[^\]]*)\].*?CompletionType\[(?P<type>[^\]]*)\]")
QT_TARGET_RE = re.compile(r"<Player Selected Quantum Target - Local>.*?\| (?P<ship>[^|\[]+)\[\d+\]\|.*?selected point (?P<dest>\S+) as their destination")
QT_ARRIVED_RE = re.compile(r"<Quantum Drive Arrived - Arrived at Final Destination>.*?\| (?P<ship>[^|\[]+)\[\d+\]\|")
SHOP_BUY_RE = re.compile(
    r"<CEntityComponentShop(?:UI|ping)Provider::Send(?:Shop|StandardItem)BuyRequest> .*?shopId\[(?P<shop_id>\d+)\] shopName\[(?P<shop>[^\]]*)\]"
    r".*?client_price\[(?P<price>[\d.]+)\].*?itemName\[(?P<item>[^\]]*)\] quantity\[(?P<qty>[\d.]+)\]")
SHOP_RESP_RE = re.compile(r"<CEntityComponentShop(?:UI|ping)Provider::RmShopFlowResponse>.*?result\[(?P<result>\w+)\]")
SHOP_ID_RE = re.compile(r"shopId\[(\d+)\]")
COMM_BUY_RE = re.compile(
    r"<CEntityComponentCommodityUIProvider::SendCommodityBuyRequest> .*?shopName\[(?P<shop>[^\]]*)\]"
    r".*? price\[(?P<price>[\d.]+)\].*?quantity\[(?P<qty>[\d.]+) cSCU\]")
COMM_SELL_RE = re.compile(
    r"<CEntityComponentCommodityUIProvider::SendCommoditySellRequest> .*?shopName\[(?P<shop>[^\]]*)\]"
    r".*?amount\[(?P<price>[\d.]+)\].*?quantity\[(?P<qty>[\d.]+)")

QT_BY_RE = re.compile(r"Quantum Travel Calibration (?:Started|Complete) By ([\w-]+)")
ATTACH_RE = re.compile(r"ENTITY ATTACHMENT id = \d+ name = ([\w-]+) to unblock")
ID_SUFFIX_RE = re.compile(r"_\d{5,}$")


def clean(name):
    """'ANVL_Hornet_F7CM_Mk2_928330309605' -> 'ANVL_Hornet_F7CM_Mk2'"""
    return ID_SUFFIX_RE.sub("", (name or "").strip())


def clean_text(text):
    text = re.sub(r"~mission\([^)]*\)", "", text or "")
    text = re.sub(r"</?EM\d*>", " ", text)  # in-game colour tags, e.g. <EM4>[200 Rep]</EM4>
    return re.sub(r"\s+", " ", text).strip(" :\n\t\xa0")


def is_npc(name):
    n = (name or "").lower()
    return (not n or n == "unknown" or "npc" in n or n.startswith(("pu_", "ai_", "kopion", "marok", "quasigrazer"))
            or bool(re.search(r"_\d{9,}$", name)))


def parse_ts(s):
    """Log times are UTC; convert to this PC's local time."""
    try:
        return datetime.fromisoformat(s).replace(tzinfo=timezone.utc).astimezone().replace(tzinfo=None)
    except ValueError:
        return None


# ------------------------------------------------------------------ parser --

def find_logs(folder):
    logs = []
    game_log = os.path.join(folder, "Game.log")
    if os.path.isfile(game_log):
        logs.append(game_log)
    backups = os.path.join(folder, "logbackups")
    if os.path.isdir(backups):
        for f in os.listdir(backups):
            if f.lower().endswith(".log"):
                logs.append(os.path.join(backups, f))
    return logs


def parse_log(path):
    s = {
        "file": os.path.basename(path), "start": None, "end": None,
        "handles": Counter(), "geids": Counter(),
        "actor_deaths": [], "dead_states": [], "corpse_times": [],
        "vehicles": [], "notifications": [], "channels": [], "end_missions": [],
        "qt_targets": [], "qt_arrivals": [], "shop": [], "commodities": [],
        "players": [],  # (time, other player's name, where they were seen)
        "raw": [],  # (time, event type, original log line) for every line the stats use
    }
    pending_buys = []
    with open(path, "r", encoding="utf-8", errors="ignore") as fh:
        for line in fh:
            m = TS_RE.match(line)
            ts = parse_ts(m.group(1)) if m else None
            if ts:
                if s["start"] is None:
                    s["start"] = ts
                s["end"] = ts
            if "<" not in line[30:]:
                continue
            text_only = line[m.end():].strip() if m else line.strip()  # the line without its timestamp

            def raw(kind):
                s["raw"].append((ts, kind, text_only))

            login = False
            for rx in HANDLE_RES:
                hm = rx.search(line)
                if hm:
                    s["handles"][hm.group(1).strip()] += 1
                    login = True
            if login:
                raw("Login")
            gm = GEID_RE.search(line)
            if gm:
                s["geids"][gm.group(1)] += 1

            if "<SHUDEvent_OnNotification>" in line:
                nm = NOTIFY_RE.search(line)
                if nm:
                    text = nm.group(1)
                    cm = CHANNEL_RE.search(text)
                    qb = QT_BY_RE.search(text)
                    if qb:
                        s["players"].append((ts, qb.group(1), "Party (quantum)"))
                    if cm:
                        s["channels"].append((ts, cm.group("ship").strip(), cm.group("owner").strip()))
                        s["players"].append((ts, cm.group("owner").strip(), "Ship crew"))
                        raw("Ship boarded")
                    else:
                        s["notifications"].append((ts, text))
                        ct = CONTRACT_RE.match(text.strip())
                        if ct:
                            raw(ct.group(1))
                        elif TRANSFER_RE.match(text.strip()):
                            raw("aUEC transfer offered")
                        elif INJURY_RE.match(text):
                            raw("Injury")
                        elif text.startswith("Objective Complete"):
                            raw("Objective complete")
            elif "ENTITY ATTACHMENT" in line:
                am = ATTACH_RE.search(line)
                if am:
                    s["players"].append((ts, am.group(1), "Nearby (med bed)"))
            elif CORPSE_TAG in line:
                s["corpse_times"].append(ts)
                raw("Death (gear on body)")
            elif "<[ActorState] Dead>" in line:
                dm = DEAD_STATE_RE.search(line)
                if dm:
                    s["dead_states"].append(dict(dm.groupdict(), ts=ts))
                    raw("Death (ship destroyed)")
            elif "<Vehicle Destroyed>" in line:
                vm = VEH_DESTROYED_RE.search(line)
                if vm:
                    s["vehicles"].append(dict(vm.groupdict(), ts=ts))
                    s["players"].append((ts, vm.group("killer"), "Destroyed a ship"))
                    raw("Ship destroyed" if vm.group("to") == "2" else "Ship disabled")
            elif "<Vehicle Destruction>" in line:
                vm = OLD_VEH_RE.search(line)
                if vm:
                    d = vm.groupdict()
                    s["vehicles"].append(dict(d, ts=ts, cls=clean(d["vehicle"]), owner="", driver_name=d["driver"],
                                              driver="", killer_id=""))
                    raw("Ship destroyed" if d["to"] == "2" else "Ship disabled")
            elif "<Actor Death>" in line:
                am = ACTOR_DEATH_RE.search(line)
                if am:
                    s["actor_deaths"].append(dict(am.groupdict(), ts=ts))
                    raw("Kill / death")
            elif "<EndMission>" in line:
                em = END_MISSION_RE.search(line)
                if em:
                    s["end_missions"].append(dict(em.groupdict(), ts=ts))
                    raw("Mission ended")
            elif "<Player Selected Quantum Target - Local>" in line:
                qm = QT_TARGET_RE.search(line)
                if qm:
                    s["qt_targets"].append((ts, clean(qm.group("ship")), clean(qm.group("dest"))))
                    raw("Quantum target set")
            elif "<Quantum Drive Arrived - Arrived at Final Destination>" in line:
                qm = QT_ARRIVED_RE.search(line)
                if qm:
                    s["qt_arrivals"].append((ts, clean(qm.group("ship"))))
                    raw("Quantum arrival")
            elif "BuyRequest>" in line and "SShopBuyRequest" in line:
                bm = SHOP_BUY_RE.search(line)
                if bm:
                    buy = dict(bm.groupdict(), ts=ts, status="No confirmation")
                    s["shop"].append(buy)
                    pending_buys.append(buy)
                    raw("Shop purchase")
            elif "::RmShopFlowResponse>" in line:
                rm = SHOP_RESP_RE.search(line)
                if rm and pending_buys:
                    sid = SHOP_ID_RE.search(line)
                    sid = sid.group(1) if sid else None
                    match = next((b for b in pending_buys if sid and b["shop_id"] == sid), pending_buys[0])
                    match["status"] = rm.group("result")
                    pending_buys.remove(match)
                    raw("Shop response")
            elif "SendCommodityBuyRequest>" in line:
                cm = COMM_BUY_RE.search(line)
                if cm:
                    s["commodities"].append(dict(cm.groupdict(), ts=ts, kind="Buy", unit="SCU",
                                                 qty=float(cm.group("qty")) / 100))
                    raw("Cargo buy")
            elif "SendCommoditySellRequest>" in line:
                cm = COMM_SELL_RE.search(line)
                if cm:
                    s["commodities"].append(dict(cm.groupdict(), ts=ts, kind="Sell", unit="box",
                                                 qty=float(cm.group("qty"))))
                    raw("Cargo sell")
    return s


def cluster_times(times, gap_seconds):
    """Group timestamps that are close together; return the first time of each group."""
    out = []
    for t in sorted(x for x in times if x):
        if not out or (t - out[-1][1]).total_seconds() > gap_seconds:
            out.append([t, t])
        else:
            out[-1][1] = t
    return [a for a, _ in out]


# --------------------------------------------------------------- analysis --

CONTRACT_RE = re.compile(r"^(Contract (?:Accepted|Complete|Failed|Withdrawn|Abandoned|Shared))\s*:\s*(.*)$", re.S)
TRANSFER_RE = re.compile(r"^([\w-]+) wants to send you ([\d,]+) UEC")
INJURY_RE = re.compile(r"^(Minor|Moderate|Severe) Injury Detected - (.*?) - Tier (\d)")


def parse_wipe_dates(text):
    """'2026-10-01, 2026-11-20' -> [datetime, ...] oldest first; raises ValueError naming a bad date."""
    out = []
    for part in re.split(r"[,;\s]+", (text or "").strip()):
        if part:
            try:
                out.append(datetime.strptime(part, "%Y-%m-%d"))
            except ValueError:
                raise ValueError(f"'{part}' isn't a date like 2026-10-01")
    return sorted(set(out))


def wipe_resets(cfg):
    """The wipe dates in use: none while the toggle is off or the dates can't be read."""
    if not cfg.get("wipe_enabled"):
        return []
    try:
        return [(d, f"Wipe {i + 1}") for i, d in enumerate(parse_wipe_dates(cfg.get("wipe_dates")))]
    except ValueError:
        return []


MONEY_KEYS = ("transfers", "cargo_sold", "shop_spent", "cargo_bought")


def money_row(m):
    net = m["transfers"] + m["cargo_sold"] - m["shop_spent"] - m["cargo_bought"]
    return [round(m[k]) for k in MONEY_KEYS] + [round(net)]


def analyse(sessions, me, resets=None):
    me_l = me.lower()
    if resets is None:
        resets = wipe_resets(load_config())
    money_events = []  # (time, kind, aUEC, session)
    # With a wipe date ticked, every stat starts at the latest wipe, except Players Met and the
    # aUEC tab (which compares wipes), which keep all time.
    since = resets[-1][0] if resets else None
    in_wipe = lambda ts: since is None or (ts is not None and ts >= since)
    stat_sessions = [s for s in sessions if in_wipe(s["start"])]
    my_ids = set()
    for s in sessions:
        my_ids.update(s["geids"])

    T = Counter()
    deaths_rows, kill_rows, vehicle_rows, contract_rows = [], [], [], []
    shop_rows, commodity_rows, qt_rows, session_rows = [], [], [], []
    ships_flown = Counter()          # ship -> times you boarded
    ship_hours = Counter()
    crew_with = Counter()            # other players whose ships you crewed
    dest_counter = Counter()
    contract_names = Counter()
    killed_ships = Counter()
    lost_ships = Counter()
    death_causes = Counter()
    weapons = Counter()
    victims = Counter()
    killers = Counter()
    items_bought = Counter()
    per_day = defaultdict(Counter)

    for s in sorted(stat_sessions, key=lambda x: x["start"] or datetime.min):
        sc = Counter()

        # --- deaths (current versions): ActorState Dead + corpse creation
        my_dead = [d for d in s["dead_states"] if d["actor"].lower() == me_l]
        corpse_starts = cluster_times(s["corpse_times"], 60)
        death_events = [(d["ts"], "Died in destroyed ship", clean(d["zone"])) for d in my_dead]
        for t in corpse_starts:
            if not any(abs((t - d[0]).total_seconds()) < 180 for d in death_events if d[0]):
                death_events.append((t, "Died (gear left on body)", ""))
        # --- deaths/kills (older versions)
        for ev in s["actor_deaths"]:
            victim, killer = ev["victim"], ev["killer"]
            weapon, dmg = clean(ev.get("weapon")), ev.get("dmg") or ""
            if victim.lower() == me_l:
                if killer.lower() == me_l or dmg.lower() == "suicide":
                    cause = "Suicide"
                elif is_npc(killer):
                    cause = f"Killed by NPC/environment ({weapon or dmg})"
                else:
                    cause = f"Killed by {killer} ({weapon or dmg})"
                    killers[killer] += 1
                    sc["pvp_deaths"] += 1
                if not any(d[0] and ev["ts"] and abs((ev["ts"] - d[0]).total_seconds()) < 180 for d in death_events):
                    death_events.append((ev["ts"], cause, clean(ev.get("zone"))))
            elif killer.lower() == me_l:
                kind = "NPC" if is_npc(victim) else "Player"
                sc["kills"] += 1
                sc["pvp_kills" if kind == "Player" else "npc_kills"] += 1
                if kind == "Player":
                    victims[victim] += 1
                weapons[weapon or dmg or "Unknown"] += 1
                kill_rows.append([ev["ts"], kind, clean(victim) if kind == "NPC" else victim, weapon, dmg,
                                  clean(ev.get("zone")), s["file"]])
                if ev["ts"]:
                    per_day[ev["ts"].date()]["kills"] += 1

        for ts, cause, where in sorted(death_events, key=lambda d: d[0] or datetime.min):
            sc["deaths"] += 1
            death_causes[cause.split(" (")[0]] += 1
            deaths_rows.append([ts, cause, where, s["file"]])
            if ts:
                per_day[ts.date()]["deaths"] += 1

        # --- vehicles destroyed
        for v in s["vehicles"]:
            to = v["to"]
            level = "Destroyed" if to == "2" else ("Disabled" if to == "1" else f"Level {to}")
            by_me = v["killer"].lower() == me_l or (v["killer_id"] and v["killer_id"] in my_ids)
            mine = (v["owner"] and v["owner"] in my_ids) or (v.get("driver_name", "").lower() == me_l)
            ship = clean(v["cls"] or v["vehicle"])
            if mine and by_me:
                who = "Your ship (your own fault)"
            elif mine:
                who = "Your ship"
            elif by_me:
                who = "Destroyed by you"
            else:
                continue
            if to == "2":
                if mine:
                    sc["ships_lost"] += 1
                    lost_ships[ship] += 1
                elif by_me:
                    sc["ships_destroyed"] += 1
                    killed_ships[ship] += 1
            vehicle_rows.append([v["ts"], who, level, ship, v.get("reason") or "", v["killer"], s["file"]])

        # --- ships flown / crewed (each boarding counted once per 5 min)
        last_board = {}
        for ts, ship, owner in s["channels"]:
            key = (ship, owner)
            if key in last_board and ts and last_board[key] and (ts - last_board[key]).total_seconds() < 300:
                continue
            last_board[key] = ts
            ships_flown[ship] += 1
            if owner.lower() != me_l:
                crew_with[owner] += 1
        if s["channels"]:
            main_ship = Counter(c[1] for c in s["channels"]).most_common(1)[0][0]
        else:
            main_ship = ""

        # --- contracts / notifications
        last_seen = {}
        for ts, text in s["notifications"]:
            cm = CONTRACT_RE.match(text.strip())
            if cm:
                status, name = cm.group(1).replace("Contract ", ""), clean_text(cm.group(2))
                key = (status, name)
                if key in last_seen and ts and last_seen[key] and (ts - last_seen[key]).total_seconds() < 10:
                    continue
                last_seen[key] = ts
                contract_rows.append([ts, status, name, s["file"]])
                sc["contracts_" + status.lower()] += 1
                if status == "Complete":
                    contract_names[name or "Unknown"] += 1
                    if ts:
                        per_day[ts.date()]["contracts"] += 1
                continue
            tm = TRANSFER_RE.match(text.strip())
            if tm:
                money_events.append((ts, "transfers", float(tm.group(2).replace(",", "")), s))
            elif INJURY_RE.match(text):
                sc["injuries"] += 1
            elif text.startswith("Objective Complete"):
                sc["objectives"] += 1

        # --- quantum travel
        sc["qt_jumps"] = len(cluster_times([a[0] for a in s["qt_arrivals"]], 5))
        for ts, ship, dest in s["qt_targets"]:
            label = dest if not dest.startswith(("MISSION_", "PartyMemberMarker")) else (
                "Mission marker" if dest.startswith("MISSION_") else "Party member")
            dest_counter[label] += 1
            qt_rows.append([ts, ship, label, dest, s["file"]])

        # --- money
        for b in s["shop"]:
            price = float(b["price"])
            shop_rows.append([b["ts"], b["shop"].replace("SCShop_", ""), clean(b["item"]), float(b["qty"]),
                              round(price), b["status"], s["file"]])
            if b["status"] == "Success":
                sc["spent_shops"] += price
                money_events.append((b["ts"], "shop_spent", price, s))
                items_bought[clean(b["item"])] += int(float(b["qty"]))
        for c in s["commodities"]:
            price = float(c["price"])
            commodity_rows.append([c["ts"], c["kind"], c["shop"].replace("SCShop_", ""), round(c["qty"], 2),
                                   c["unit"], round(price), s["file"]])
            sc["commodity_bought" if c["kind"] == "Buy" else "commodity_sold"] += price
            money_events.append((c["ts"], "cargo_bought" if c["kind"] == "Buy" else "cargo_sold", price, s))

        hours = (s["end"] - s["start"]).total_seconds() / 3600 if s["start"] and s["end"] else 0
        if main_ship:
            ship_hours[main_ship] += hours
        sc["hours"] = hours
        T.update(sc)
        T["sessions"] += 1
        if s["start"]:
            per_day[s["start"].date()]["hours"] += hours
        session_rows.append([
            s["start"], s["end"], round(hours, 2), main_ship, sc["deaths"], sc["ships_lost"],
            sc["ships_destroyed"], sc["contracts_accepted"], sc["contracts_complete"], sc["contracts_failed"],
            sc["qt_jumps"], round(sc["spent_shops"]), round(sc["commodity_sold"]), s["file"]])

    # --- aUEC per wipe
    all_money = list(money_events)
    for s in sessions:  # the aUEC tab compares every wipe, so it also needs sessions before the wipe
        if in_wipe(s["start"]):
            continue
        for b in s["shop"]:
            if b["status"] == "Success":
                all_money.append((b["ts"], "shop_spent", float(b["price"]), s))
        for c in s["commodities"]:
            all_money.append((c["ts"], "cargo_bought" if c["kind"] == "Buy" else "cargo_sold", float(c["price"]), s))
        for ts, text in s["notifications"]:
            tm = TRANSFER_RE.match(text.strip())
            if tm:
                all_money.append((ts, "transfers", float(tm.group(2).replace(",", "")), s))
    money_events = all_money

    def group(key_of):
        g = {}
        for s in sessions:
            k = key_of(s["start"], s)
            e = g.setdefault(k, {"sessions": 0, "first": s["start"], "last": s["end"], **dict.fromkeys(MONEY_KEYS, 0.0)})
            e["sessions"] += 1
            if s["start"] and (e["first"] is None or s["start"] < e["first"]):
                e["first"] = s["start"]
            if s["end"] and (e["last"] is None or s["end"] > e["last"]):
                e["last"] = s["end"]
        for ts, kind, amount, s in money_events:
            g[key_of(ts or s["start"], s)][kind] += amount
        return g

    def period_of(ts, s=None):
        idx = -1
        for i, (d, _) in enumerate(resets):
            if ts and ts >= d:
                idx = i
        return idx

    def period_name(i):
        if i < 0:
            return f"Before {resets[0][0]:%Y-%m-%d}" if resets else "All time"
        d, label = resets[i]
        return f"{label + ' · ' if label else ''}since {d:%Y-%m-%d}"

    by_period = group(lambda ts, s: period_of(ts))
    period_rows = [[period_name(i), e["sessions"], e["first"], e["last"], *money_row(e)]
                   for i, e in sorted(by_period.items())]
    current = by_period.get(len(resets) - 1 if resets else -1)
    T["auec_net_current"] = money_row(current)[-1] if current else 0
    T["auec_transfers"] = sum(a for _, k, a, _ in money_events if k == "transfers")
    auec_since = resets[-1][0] if resets else None

    met = {}
    for s in sessions:
        for ts, name, how in s.get("players", []):
            if not name or name.lower() in (me_l, "none", "unknown") or is_npc(name) or not ts:
                continue
            p = met.setdefault(name, {"sessions": set(), "first": ts, "last": ts, "how": set()})
            p["sessions"].add(session_key(s))
            p["first"], p["last"] = min(p["first"], ts), max(p["last"], ts)
            p["how"].add(how)
    players_rows = sorted(([n, len(p["sessions"]), p["first"], p["last"], ", ".join(sorted(p["how"]))]
                           for n, p in met.items()), key=lambda r: (-r[1], r[0].lower()))

    return dict(
        since=since,
        auec_periods=period_rows, auec_since=auec_since,
        auec_log=sorted(([ts, kind.replace("_", " ").title(), round(a),
                          period_name(period_of(ts or s["start"])), s["file"]] for ts, kind, a, s in money_events),
                        key=lambda r: r[0] or datetime.min),
        players=players_rows,
        totals=T, deaths=deaths_rows, kills=kill_rows, vehicles=vehicle_rows, contracts=contract_rows,
        shop=shop_rows, commodities=commodity_rows, qt=qt_rows, sessions=session_rows,
        ships_flown=ships_flown, ship_hours=ship_hours, crew_with=crew_with, destinations=dest_counter,
        contract_names=contract_names, killed_ships=killed_ships, lost_ships=lost_ships,
        death_causes=death_causes, weapons=weapons, victims=victims, killers=killers,
        items_bought=items_bought, per_day=per_day,
        raw=sorted(([ts, kind, line, s["file"]] for s in stat_sessions for ts, kind, line in s["raw"]),
                   key=lambda r: r[0] or datetime.min))


# ------------------------------------------------------------ spreadsheet --

HEADER_FILL = PatternFill("solid", fgColor="1F3A5F")
HEADER_FONT = Font(bold=True, color="FFFFFF")


def write_table(ws, headers, rows, start_row=1, start_col=1):
    for i, h in enumerate(headers):
        c = ws.cell(row=start_row, column=start_col + i, value=h)
        c.fill, c.font = HEADER_FILL, HEADER_FONT
        c.alignment = Alignment(horizontal="center")
    for r, row in enumerate(rows, start=start_row + 1):
        for i, val in enumerate(row):
            c = ws.cell(row=r, column=start_col + i, value=val)
            if isinstance(val, datetime):
                c.number_format = "yyyy-mm-dd hh:mm:ss"
            elif isinstance(val, (int, float)) and not isinstance(val, bool) and abs(val) >= 1000:
                c.number_format = "#,##0"


def autosize(ws):
    widths = defaultdict(int)
    for row in ws.iter_rows():
        for c in row:
            if c.value is not None:
                n = 19 if isinstance(c.value, datetime) else len(str(c.value))
                widths[c.column] = max(widths[c.column], min(n, 60))
    for col, w in widths.items():
        ws.column_dimensions[get_column_letter(col)].width = w + 3


def table_sheet(wb, title, headers, rows, filter_=True):
    ws = wb.create_sheet(title)
    write_table(ws, headers, rows)
    ws.freeze_panes = "A2"
    if filter_ and rows:
        ws.auto_filter.ref = ws.dimensions
    autosize(ws)
    return ws


NOTE_TEXT = "Note: current Star Citizen versions do not write kills or mission payouts to Game.log."
ALL_TIME_TABS = ("Players Met", "aUEC", "aUEC Log")  # these ignore the wipe date


def scope_text(data):
    """What time range the stats cover, shown on every tab."""
    if data.get("since"):
        return (f"Stats since wipe {data['since']:%Y-%m-%d} (Wipe date is ticked). "
                "Players Met and the aUEC tabs cover all time.")
    return "Stats cover all time (Wipe date is off)."


def tab_scope(data, title):
    if not data.get("since"):
        return "all time"
    return "all time" if title in ALL_TIME_TABS else f"since wipe {data['since']:%Y-%m-%d}"


def summary_rows(data):
    t = data["totals"]
    hours = t["hours"]
    rows = [
        ["Sessions", t["sessions"]],
        ["Hours played", round(hours, 1)],
        ["Average session (hours)", round(hours / t["sessions"], 2) if t["sessions"] else 0],
        ["Deaths", t["deaths"]],
        ["Your ships destroyed", t["ships_lost"]],
        ["Ships you destroyed", t["ships_destroyed"]],
        ["Contracts accepted", t["contracts_accepted"]],
        ["Contracts completed", t["contracts_complete"]],
        ["Contracts failed", t["contracts_failed"]],
        ["Contracts withdrawn / abandoned", t["contracts_withdrawn"] + t["contracts_abandoned"]],
        ["Objectives completed", t["objectives"]],
        ["Quantum jumps", t["qt_jumps"]],
        ["Injuries", t["injuries"]],
        [f"Net aUEC since wipe ({data['auec_since']:%Y-%m-%d})" if data.get("auec_since") else "Net aUEC (all time)",
         round(t["auec_net_current"])],
        ["aUEC transfers offered to you", round(t["auec_transfers"])],
        ["aUEC spent in shops", round(t["spent_shops"])],
        ["aUEC spent on cargo (requested)", round(t["commodity_bought"])],
        ["aUEC from cargo sales (requested)", round(t["commodity_sold"])],
    ]
    if t["kills"]:
        rows[4:4] = [["Kills (older logs only)", t["kills"]], ["  Player kills", t["pvp_kills"]],
                     ["  NPC kills", t["npc_kills"]]]
    return rows


def top_lists(data):
    return [("Ships you boarded most", data["ships_flown"]),
            ("Contracts completed", data["contract_names"]),
            ("Quantum destinations", data["destinations"]),
            ("Crewed with (ship owners)", data["crew_with"])]


MONEY_HEADERS = ["Transfers In", "Cargo Sales", "Shop Spend", "Cargo Bought", "Net aUEC"]


def table_defs(data):
    """Every table tab: (title, headers, rows, extra side tables [(headers, rows), ...])."""
    daily = [[d.isoformat(), round(c["hours"], 2), c["deaths"], c["contracts"], c["kills"]]
             for d, c in sorted(data["per_day"].items())]
    defs = [
        ("Sessions", ["Start", "End", "Hours", "Main Ship", "Deaths", "Ships Lost", "Ships Destroyed",
                      "Contracts Accepted", "Contracts Done", "Contracts Failed", "QT Jumps",
                      "Shop Spend", "Cargo Sales", "Log File"], data["sessions"], []),
        ("Daily", ["Date", "Hours", "Deaths", "Contracts Done", "Kills"], daily, []),
        ("Deaths", ["Time", "What Happened", "Where / Ship", "Log File"], data["deaths"], []),
        ("Ships Destroyed", ["Time", "Whose", "Result", "Ship", "Reason", "Destroyed By", "Log File"],
         data["vehicles"], []),
        ("Contracts", ["Time", "Status", "Contract", "Log File"], data["contracts"],
         [(["Completed Contract", "Times"], data["contract_names"].most_common())]),
        ("Ships Used", ["Ship", "Times Boarded"], data["ships_flown"].most_common(),
         [(["Main Ship of Session", "Hours"], [[k, round(v, 1)] for k, v in data["ship_hours"].most_common()]),
          (["Ship Owner (crewed with)", "Times"], data["crew_with"].most_common())]),
        ("aUEC", ["Wipe", "Sessions", "First", "Last"] + MONEY_HEADERS, data["auec_periods"], []),
        ("aUEC Log", ["Time", "Type", "aUEC", "Wipe", "Log File"], data["auec_log"], []),
        ("Players Met", ["Player", "Times Met (sessions)", "First Met", "Last Met", "Seen As"],
         data["players"], []),
        ("Quantum Travel", ["Time", "Ship", "Destination", "Raw Destination", "Log File"], data["qt"],
         [(["Destination", "Times"], data["destinations"].most_common())]),
        ("Shopping", ["Time", "Shop", "Item", "Qty", "aUEC", "Result", "Log File"], data["shop"],
         [(["Item", "Total Bought"], data["items_bought"].most_common())]),
        ("Cargo Trading", ["Time", "Buy/Sell", "Terminal", "Qty", "Unit", "aUEC", "Log File"],
         data["commodities"], []),
    ]
    if data["kills"]:
        defs.append(("Kills", ["Time", "Type", "Victim", "Weapon", "Damage", "Zone", "Log File"], data["kills"], []))
    return defs


def build_workbook(data, me, out_path, n_files):
    wb = openpyxl.Workbook()
    ws = wb.active
    ws.title = "Summary"
    ws["A1"] = f"Star Citizen Stats - {me}"
    ws["A1"].font = Font(bold=True, size=16)
    ws["A2"] = f"Updated {datetime.now():%Y-%m-%d %H:%M} from {n_files} log file(s). Times are your local time."
    rows = summary_rows(data)
    write_table(ws, ["Stat", "Value"], rows, start_row=4)
    ws.cell(row=len(rows) + 6, column=1, value=NOTE_TEXT).font = Font(italic=True)
    ws.cell(row=len(rows) + 7, column=1, value=scope_text(data)).font = Font(italic=True, bold=True)
    col = 4
    for title, counter in top_lists(data):
        ws.cell(row=3, column=col, value=title).font = Font(bold=True)
        write_table(ws, ["Name", "Count"], counter.most_common(10), start_row=4, start_col=col)
        col += 3
    autosize(ws)

    for title, headers, rows, extras in table_defs(data):
        ws = table_sheet(wb, title, headers, rows, filter_=not extras)
        col = len(headers) + 2
        for eh, er in extras:
            write_table(ws, eh, er, start_col=col)
            col += len(eh) + 1
        autosize(ws)

    wb.save(out_path)


# -------------------------------------------------------------- settings --

DEFAULT_CONFIG = {
    "folder": "",          # your Star Citizen LIVE folder (chosen in the app)
    "handle": "",          # your in-game handle (detected from the logs)
    "zoom": 1.0,           # your zoom on top of the automatic screen scaling
    "auto_update": False,  # update when Star Citizen closes
    "output_format": "excel",  # what auto-update writes: "excel" spreadsheet or compact "data" file
    "data_file": "",       # where the compact data file goes (blank = next to the program)
    "wipe_enabled": True,      # aUEC totals restart at the wipe date(s)
    "wipe_dates": "2026-05-13",  # "YYYY-MM-DD" or several, comma separated (the latest is the current wipe)
    "check_updates": True,     # look for a new release on GitHub (once a day, when the window opens)
    "last_update_check": "",
    "web_enabled": False,      # web view: the tray watcher serves your stats page on your home network
    "web_outside": False,      # also reachable from outside your home network (router port forward via UPnP)
    "web_port": 8765,
    "web_token": "",           # private part of the web view link (made when web view is first switched on)
}


def load_config():
    """Settings live only in sc_stats_config.json next to the program. It is created with blank
    defaults the first time, and anything missing from an older file is filled in."""
    try:
        with open(CONFIG_PATH, "r", encoding="utf-8") as f:
            cfg = json.load(f)
        if not isinstance(cfg, dict):
            raise ValueError("not a settings object")
    except FileNotFoundError:
        cfg = {}
    except (OSError, ValueError):
        return dict(DEFAULT_CONFIG)  # unreadable: use defaults, leave the file for the user to inspect
    missing = {k: v for k, v in DEFAULT_CONFIG.items() if k not in cfg}
    if missing:
        if "auto_update" in missing and os.path.isfile(STARTUP_FILE):
            missing["auto_update"] = True  # it was already switched on before this setting existed
        cfg.update(missing)
        try:
            with open(CONFIG_PATH, "w", encoding="utf-8") as f:
                json.dump(cfg, f, indent=2)
        except OSError:
            pass
    return cfg


def save_config(cfg):
    """Save settings. The auto-update on/off switch is only changed through set_auto_update(),
    so a window that was open while it was toggled from the tray can't undo that."""
    cur = load_config()
    cur.update({k: v for k, v in cfg.items() if k != "auto_update"})
    with open(CONFIG_PATH, "w", encoding="utf-8") as f:
        json.dump(cur, f, indent=2)


def auto_update_on():
    """True when the tray watcher is installed and its auto-update switch is on."""
    return bool(load_config().get("auto_update", True))


def set_auto_update(on):
    cur = load_config()
    cur["auto_update"] = bool(on)
    with open(CONFIG_PATH, "w", encoding="utf-8") as f:
        json.dump(cur, f, indent=2)


def detect_handles(logs):
    """Handles seen at login (only the first part of each log is needed)."""
    handles = Counter()
    for p in logs:
        with open(p, "r", encoding="utf-8", errors="ignore") as fh:
            for i, line in enumerate(fh):
                if i > 3000:
                    break
                for rx in HANDLE_RES:
                    m = rx.search(line)
                    if m:
                        handles[m.group(1).strip()] += 1
    return handles


# ------------------------------------------------------------- data file --
# SC Stats' own compact format (.scstats): only the events the stats use (plus the lines the
# Raw Data table shows), stored as columns with times as small millisecond offsets from the start
# of each session, as minified JSON packed with xz/LZMA at its strongest setting.
# Every save merges with what the file already holds, so sessions survive after the game deletes
# old logs.

DATA_MAGIC = b"SCSTATS\x02"  # header; records follow, appended over time
EPOCH = datetime(1970, 1, 1)
DICT_LISTS = ("actor_deaths", "dead_states", "vehicles", "shop", "commodities")
TUPLE_LISTS = ("notifications", "channels", "qt_targets", "qt_arrivals", "players")  # first item is a time
# only the fields the stats read (everything else in the logs is left out)
KEEP_FIELDS = {
    "actor_deaths": ("ts", "victim", "killer", "weapon", "dmg", "zone"),
    "dead_states": ("ts", "actor", "zone"),
    "vehicles": ("ts", "vehicle", "cls", "owner", "driver_name", "to", "reason", "killer", "killer_id"),
    "shop": ("ts", "shop", "item", "qty", "price", "status"),
    "commodities": ("ts", "kind", "shop", "qty", "unit", "price"),
}
# Not stored: raw log lines (the Raw Data table reads them from logs still on disk) and mission-end records.


def spreadsheet_path(cfg=None):
    """The spreadsheet always goes next to the program: SC_Stats_<handle>.xlsx."""
    cfg = cfg if cfg is not None else load_config()
    handle = re.sub(r'[\\/:*?"<>|]', "_", (cfg.get("handle") or "").strip()) or "Pilot"
    return os.path.join(APP_DIR, f"SC_Stats_{handle}.xlsx")


def data_file_path(cfg=None):
    cfg = cfg if cfg is not None else load_config()
    return cfg.get("data_file") or os.path.join(APP_DIR, "sc_stats_data.scstats")


def _ms(ts, base):
    return None if ts is None else int(round((ts - base).total_seconds() * 1000))


def _dt(ms, base):
    return None if ms is None else base + timedelta(milliseconds=ms)


def _needed_notification(text):
    return bool(CONTRACT_RE.match(text.strip()) or INJURY_RE.match(text) or text.startswith("Objective Complete")
                or TRANSFER_RE.match(text.strip()))


def encode_session(s):
    base = s["start"] or EPOCH
    out = {"f": s["file"], "s": _ms(s["start"], EPOCH), "e": _ms(s["end"], base),
           "h": dict(s["handles"]), "g": dict(s["geids"]), "c": [_ms(t, base) for t in s["corpse_times"]]}
    for name in DICT_LISTS:  # list of dicts -> [keys, rows]: each key name stored once
        rows = s[name]
        keys = [k for k in KEEP_FIELDS[name] if any(k in r for r in rows)]
        out[name] = [keys, [[_ms(r.get(k), base) if k == "ts" else r.get(k) for k in keys] for r in rows]]
    for name in TUPLE_LISTS:
        rows = s[name]
        if name == "notifications":  # only the HUD messages the stats use
            rows = [r for r in rows if _needed_notification(r[1])]
        out[name] = [[_ms(r[0], base), *r[1:]] for r in rows]
    return out


def decode_session(d):
    start = _dt(d["s"], EPOCH)
    base = start or EPOCH
    s = {"file": d["f"], "start": start, "end": _dt(d["e"], base),
         "handles": Counter(d["h"]), "geids": Counter(d["g"]), "corpse_times": [_dt(m, base) for m in d["c"]]}
    for name in DICT_LISTS:
        keys, rows = d[name]
        s[name] = [{k: (_dt(v, base) if k == "ts" else v) for k, v in zip(keys, row)} for row in rows]
    for name in TUPLE_LISTS:
        s[name] = [tuple([_dt(r[0], base), *r[1:]]) for r in d.get(name, [])]
    s["end_missions"], s["raw"] = [], []  # not kept in the data file
    return s


def session_key(s):
    """The same play session, whether it is still Game.log or already renamed into logbackups."""
    return s["start"] or s["file"]


def merge_sessions(primary, secondary):
    keys = {session_key(s) for s in primary}
    merged = list(primary) + [s for s in secondary if session_key(s) not in keys]
    return sorted(merged, key=lambda s: s["start"] or datetime.min)


NEW_DATA_EVENT = "Local\\SCStatsNewData"  # the update signals an open window through this
LZMA_FILTERS = [{"id": lzma.FILTER_LZMA2, "preset": 9 | lzma.PRESET_EXTREME}]


def _pack(obj):
    raw = json.dumps(obj, separators=(",", ":"), ensure_ascii=False).encode("utf-8")
    return lzma.compress(raw, format=lzma.FORMAT_RAW, filters=LZMA_FILTERS)


def _unpack(blob):
    return json.loads(lzma.decompress(blob, format=lzma.FORMAT_RAW, filters=LZMA_FILTERS).decode("utf-8"))


def load_datafile(path):
    """All sessions in the data file. The file is a header followed by records appended over time;
    each record holds the sessions one update added. A cut-off last record (e.g. power loss) is ignored."""
    with open(path, "rb") as f:
        blob = f.read()
    if not blob.startswith(DATA_MAGIC):
        raise ValueError(f"{os.path.basename(path)} is not an SC Stats data file")
    sessions, pos = {}, len(DATA_MAGIC)
    while pos + 4 <= len(blob):
        (length,) = struct.unpack_from("<I", blob, pos)
        chunk = blob[pos + 4:pos + 4 + length]
        if len(chunk) < length:
            break  # incomplete last record
        try:
            record = _unpack(chunk)
        except Exception:
            break
        for d in record["sessions"]:
            x = decode_session(d)
            sessions[session_key(x)] = x
        pos += 4 + length
    return sorted(sessions.values(), key=lambda x: x["start"] or datetime.min)


def finished_sessions(sessions):
    """Sessions that are over. The live Game.log is still being written while the game runs, so it waits."""
    from sc_watcher import find_game_pid
    if find_game_pid():
        return [x for x in sessions if x["file"].lower() != "game.log"]
    return list(sessions)


def append_datafile(sessions, path):
    """Add the finished sessions the data file doesn't have yet, as one record on the end of the file.
    Nothing already in the file is rewritten or copied. Returns (sessions added, file size)."""
    stored = set()
    if os.path.isfile(path):
        try:
            stored = {session_key(x) for x in load_datafile(path)}
        except ValueError:
            raise  # not our file: leave it alone
    new = [x for x in finished_sessions(sessions) if session_key(x) not in stored]
    if new:
        record = _pack({"app": VERSION, "saved": datetime.now().strftime("%Y-%m-%d %H:%M:%S"),
                        "sessions": [encode_session(x) for x in new]})
        exists = os.path.isfile(path)
        with open(path, "ab") as f:
            if not exists:
                f.write(DATA_MAGIC)
            f.write(struct.pack("<I", len(record)) + record)
    return len(new), (os.path.getsize(path) if os.path.isfile(path) else 0)


def signal_new_data():
    """Tell an open SC Stats window that the data file has new sessions (no-op if none is open)."""
    import ctypes
    k = ctypes.windll.kernel32
    k.OpenEventW.restype = ctypes.c_void_p
    h = k.OpenEventW(0x0002, False, NEW_DATA_EVENT)  # EVENT_MODIFY_STATE
    if h:
        k.SetEvent(ctypes.c_void_p(h))
        k.CloseHandle(ctypes.c_void_p(h))


def load_sessions(folder, progress=None):
    """Sessions from the logs, plus older ones kept in the data file whose logs are gone."""
    logs = find_logs(folder)
    if not logs:
        raise FileNotFoundError(f"No Game.log or logbackups folder found in:\n{folder}")
    sessions = []
    for i, p in enumerate(logs, 1):
        sessions.append(parse_log(p))
        if progress:
            progress(i, len(logs))
    history = []
    path = data_file_path()
    if os.path.isfile(path):
        try:
            keys = {session_key(x) for x in sessions}
            history = [x for x in load_datafile(path) if session_key(x) not in keys]
        except Exception:
            history = []
    return sessions, history, len(logs)


def load_data(folder, handle, progress=None):
    """Parse every log (plus saved history) and analyse it. progress(done, total) is called as files are read."""
    sessions, history, n = load_sessions(folder, progress)
    data = analyse(sessions + history, handle)
    data["history_sessions"] = len(history)
    return data, n


def save_workbook(data, handle, out, n_files):
    """Save the workbook; if it's open in Excel, save a timestamped copy instead. Returns the path used."""
    try:
        build_workbook(data, handle, out, n_files)
    except PermissionError:
        base, ext = os.path.splitext(out)
        out = f"{base}_{datetime.now():%Y%m%d_%H%M%S}{ext}"
        build_workbook(data, handle, out, n_files)
    return out


def generate(cfg, spreadsheet=True):
    """Add new sessions to the data file, and save the spreadsheet if chosen.
    Returns (saved file paths, data, n_files, sessions added to the data file)."""
    sessions, history, n = load_sessions(cfg["folder"])
    data = analyse(sessions + history, cfg["handle"])
    data["history_sessions"] = len(history)
    dpath = data_file_path(cfg)
    added, _ = append_datafile(sessions, dpath)
    outs = [dpath]
    if spreadsheet and cfg.get("output_format") != "data":
        outs.insert(0, save_workbook(data, cfg["handle"], spreadsheet_path(cfg), n))
    write_web_page(data, cfg["handle"], n, cfg)
    return outs, data, n, added


def write_web_page(data, handle, n_files, cfg=None):
    """Refresh the web view page, if web view is on. Never stops anything else from working."""
    from sc_watcher import WEB_VIEW
    cfg = load_config() if cfg is None else cfg
    if not (WEB_VIEW and cfg.get("web_enabled")):
        return None
    try:
        import sc_web
        return sc_web.write_page(data, handle, n_files)
    except Exception:
        return None


def tell_watcher_settings_changed():
    """Make the tray watcher pick up the web view setting now instead of on its next 15-second check."""
    import ctypes
    u = ctypes.windll.user32
    u.FindWindowW.restype = ctypes.c_void_p
    h = u.FindWindowW("SCStatsWatcherWindow", None)
    if h:
        u.PostMessageW(ctypes.c_void_p(h), 0x8000 + 2, 0, 0)  # sc_watcher.WM_SETTINGS
    return bool(h)


def _size_text(path):
    try:
        b = os.path.getsize(path)
    except OSError:
        return ""
    return f" ({b / 1024:.0f} KB)" if b < 1048576 else f" ({b / 1048576:.1f} MB)"


def summary_text(totals, n_files, outs, added=None):
    outs = [outs] if isinstance(outs, str) else outs
    new = f"\n{added} new session{'s' if added != 1 else ''} added to the data file." if added is not None else ""
    return (f"Read {n_files} log file(s).\n\n"
            f"Hours: {totals['hours']:.1f}   Sessions: {totals['sessions']}\n"
            f"Deaths: {totals['deaths']}   Ships lost: {totals['ships_lost']}\n"
            f"Contracts completed: {totals['contracts_complete']}\n{new}\n"
            f"Saved:\n" + "\n".join(o + _size_text(o) for o in outs))


def set_run_on_startup(on):
    """Start the tray watcher with Windows (Startup folder entry pointing at this program)."""
    if not on:
        if os.path.isfile(STARTUP_FILE):
            os.remove(STARTUP_FILE)
        return
    os.makedirs(STARTUP_DIR, exist_ok=True)
    cmd = " ".join(f'"{part}"' if " " in part or part.endswith(".exe") else part for part in watcher_cmd())
    with open(STARTUP_FILE, "w", encoding="utf-8") as f:
        f.write('Set sh = CreateObject("WScript.Shell")\n')
        f.write('sh.Run "' + cmd.replace('"', '""') + '", 0, False\n')


def ensure_watcher():
    """Run this program's tray watcher; replaces one left running by another copy of the app."""
    import ctypes, time
    from sc_watcher import FROZEN
    u, k = ctypes.windll.user32, ctypes.windll.kernel32
    u.FindWindowW.restype = k.OpenProcess.restype = ctypes.c_void_p
    if not watcher_running():
        start_watcher()
        return
    h = u.FindWindowW("SCStatsWatcherWindow", None)  # missing while a watcher is still starting up
    if h and FROZEN:
        pid = ctypes.c_ulong()
        u.GetWindowThreadProcessId(ctypes.c_void_p(h), ctypes.byref(pid))
        ph, buf, n = k.OpenProcess(0x1000, False, pid.value), ctypes.create_unicode_buffer(1024), ctypes.c_ulong(1024)
        path = buf.value if ph and k.QueryFullProcessImageNameW(ctypes.c_void_p(ph), 0, buf, ctypes.byref(n)) else ""
        if os.path.normcase(path) == os.path.normcase(sys.executable):
            return  # ours is running
        u.PostMessageW(ctypes.c_void_p(h), 0x0010, 0, 0)  # close the other copy's watcher
        for _ in range(50):
            m = k.OpenMutexW(0x00100000, False, "Local\\SCStatsWatcher")
            if not m:
                break
            k.CloseHandle(ctypes.c_void_p(m))
            time.sleep(0.1)
        start_watcher()


def install_autorun():
    set_auto_update(True)
    import threading  # does nothing if a watcher is running or starting; never blocks the window
    threading.Thread(target=start_watcher, daemon=True).start()


def remove_autorun():
    """Switch auto-update off. The tray icon keeps running; use its Exit to close it."""
    set_auto_update(False)


WATCHER_MUTEX = "Local\\SCStatsWatcher"         # held by the running tray watcher
LAUNCH_MUTEX = "Local\\SCStatsWatcherLaunch"    # held while one copy of the app is starting a watcher


def _k32():
    import ctypes
    k = ctypes.WinDLL("kernel32", use_last_error=True)
    k.OpenMutexW.restype = k.CreateMutexW.restype = ctypes.c_void_p
    k.OpenMutexW.argtypes = [ctypes.c_ulong, ctypes.c_int, ctypes.c_wchar_p]
    k.CreateMutexW.argtypes = [ctypes.c_void_p, ctypes.c_int, ctypes.c_wchar_p]
    k.CloseHandle.argtypes = [ctypes.c_void_p]
    return k


def watcher_running():
    """True while a tray watcher holds its lock (from the moment it starts, before its tray icon shows)."""
    k = _k32()
    m = k.OpenMutexW(0x00100000, False, WATCHER_MUTEX)  # SYNCHRONIZE
    if m:
        k.CloseHandle(m)
    return bool(m)


def start_watcher(wait=20.0):
    """Start the tray watcher, but only if none is running and no other copy is already starting one.
    Returns True if this call started it."""
    import ctypes, time
    if watcher_running():
        return False
    k = _k32()
    claim = k.CreateMutexW(None, False, LAUNCH_MUTEX)
    if not claim or ctypes.get_last_error() == 183:  # ERROR_ALREADY_EXISTS: another copy is starting one
        if claim:
            k.CloseHandle(claim)
        return False
    try:
        if watcher_running():  # it came up while we were claiming
            return False
        flags = 0x00000008 | 0x00000200  # DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP
        subprocess.Popen(watcher_cmd(), close_fds=True, cwd=APP_DIR,
                         creationflags=flags | 0x00000040)  # IDLE_PRIORITY_CLASS
        end = time.time() + wait  # keep the claim until the new watcher holds its own lock
        while time.time() < end and not watcher_running():
            time.sleep(0.1)
        return True
    finally:
        k.CloseHandle(claim)


# ------------------------------------------------------------ auto-update --

def open_app_window():
    """Bring an open SC Stats window to the front (it refreshes if needed), or start one."""
    from sc_watcher import show_existing_window
    if not show_existing_window():
        subprocess.Popen(app_cmd(), cwd=APP_DIR, creationflags=0x00000008 | 0x00000200, close_fds=True)


def popup(title, text, offer_open=False):
    root = tk.Tk()
    root.withdraw()
    root.attributes("-topmost", True)
    if offer_open:
        if messagebox.askyesno(title, text + "\n\nOpen SC Stats now?", parent=root):
            open_app_window()
    else:
        messagebox.showinfo(title, text, parent=root)
    root.destroy()


def update_after_game():
    """Started by sc_watcher.py after Star Citizen closes."""
    cfg = load_config()
    if not (cfg.get("folder") and cfg.get("handle")):
        return
    auto = bool(cfg.get("auto_update"))  # the spreadsheet and the popup belong to auto-update
    try:
        outs, data, n, added = generate(cfg, spreadsheet=auto)
        signal_new_data()  # an open window refreshes itself
        if auto:
            popup("SC Stats updated", summary_text(data["totals"], n, outs, added), offer_open=True)
    except Exception as e:
        if auto:
            popup("SC Stats - error", f"Couldn't update your stats:\n{e}")
    offer_app_update()


def offer_app_update():
    """After the logs are processed: offer a newer release from GitHub (at most once a day).
    An open window does its own check after it refreshes, so this only runs when none is open."""
    import sc_update as U
    from sc_watcher import FROZEN
    import ctypes
    if not FROZEN or ctypes.windll.user32.FindWindowW("TkTopLevel", "SC Stats"):
        return
    rel = U.check(load_config, save_config)
    if not rel or not rel.get("exe_url"):
        return
    root = tk.Tk()
    root.withdraw()
    root.attributes("-topmost", True)
    yes = messagebox.askyesno("SC Stats update", f"SC Stats {rel['tag']} is available (you have v{VERSION}).\n\n"
                              "Download and install it now? SC Stats opens when it's done.", parent=root)
    root.destroy()
    if yes:
        try:
            U.apply_update(U.download(rel))
        except Exception as e:
            popup("SC Stats - update failed", f"Couldn't download the update:\n{e}")


# -------------------------------------------------------------------- main --

DEFAULT_DIRS = [  # common install places, only used to suggest a folder on first run
    r"C:\Program Files\Roberts Space Industries\StarCitizen\LIVE",
    r"D:\Program Files\Roberts Space Industries\StarCitizen\LIVE",
    r"C:\Roberts Space Industries\StarCitizen\LIVE",
    r"D:\Roberts Space Industries\StarCitizen\LIVE",
]


# ------------------------------------------------------- find the game --

LIVE_SUBPATHS = [  # where Star Citizen usually ends up, tried on every local drive
    r"Program Files\Roberts Space Industries\StarCitizen\LIVE",
    r"Program Files (x86)\Roberts Space Industries\StarCitizen\LIVE",
    r"Roberts Space Industries\StarCitizen\LIVE",
    r"RSI\StarCitizen\LIVE",
    r"StarCitizen\LIVE",
    r"Games\Roberts Space Industries\StarCitizen\LIVE",
    r"Games\RSI\StarCitizen\LIVE",
    r"Games\StarCitizen\LIVE",
]
SCAN_DEPTH = 3       # first sweep: at most 3 folders deep (e.g. D:\Games\RSI\StarCitizen)
DEEP_SCAN_DEPTH = 6  # second sweep, only if the first found nothing
# operating-system and system-managed folders the scan never goes into
SKIP_DIRS = {"windows", "windows.old", "boot", "efi", "recovery", "programdata", "perflogs", "msocache",
             "system volume information", "config.msi", "windowsapps", "appdata", "documents and settings",
             "$recycle.bin", "$winreagent", "$windows.~bt", "$windows.~ws", "$sysreset", "onedrivetemp",
             "node_modules", ".git"}
FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_SYSTEM, FILE_ATTRIBUTE_REPARSE_POINT = 0x2, 0x4, 0x400
LIVE_PATH_RE = re.compile(r"([A-Za-z]:(?:\\\\|\\|/)[^\"'()<>|*?,;\r\n]{0,200}?StarCitizen(?:\\\\|\\|/)LIVE)(?![A-Za-z0-9])",
                          re.I)


def is_live_folder(path):
    """A real Star Citizen LIVE folder: has Game.log, logbackups or the game itself."""
    return os.path.isdir(path) and (os.path.isfile(os.path.join(path, "Game.log"))
                                    or os.path.isdir(os.path.join(path, "logbackups"))
                                    or os.path.isfile(os.path.join(path, "Bin64", "StarCitizen.exe")))


def _last_played(path):
    times = [0.0]
    for f in (os.path.join(path, "Game.log"), os.path.join(path, "Bin64", "StarCitizen.exe")):
        try:
            times.append(os.path.getmtime(f))
        except OSError:
            pass
    return max(times)


def local_drives():
    import ctypes
    k = ctypes.windll.kernel32
    mask = k.GetLogicalDrives()
    drives = []
    for i in range(26):
        if mask & (1 << i):
            root = f"{chr(65 + i)}:\\"
            if k.GetDriveTypeW(root) == 3:  # DRIVE_FIXED: skips network, CD and card-reader drives
                drives.append(root)
    return drives


def running_game_folder():
    """LIVE folder of Star Citizen if it is running right now."""
    import ctypes
    from ctypes import wintypes
    from sc_watcher import find_game_pid
    pid = find_game_pid()
    if not pid:
        return None
    k = ctypes.windll.kernel32
    k.OpenProcess.restype = wintypes.HANDLE
    h = k.OpenProcess(0x1000, False, pid)  # PROCESS_QUERY_LIMITED_INFORMATION
    if not h:
        return None
    try:
        buf, size = ctypes.create_unicode_buffer(1024), wintypes.DWORD(1024)
        if k.QueryFullProcessImageNameW(wintypes.HANDLE(h), 0, buf, ctypes.byref(size)):
            return os.path.dirname(os.path.dirname(buf.value))  # ...\LIVE\Bin64\StarCitizen.exe -> ...\LIVE
    finally:
        k.CloseHandle(wintypes.HANDLE(h))
    return None


def launcher_recorded_folders():
    """LIVE folders mentioned in the RSI Launcher's own logs and settings, newest files first."""
    base = os.path.join(os.environ.get("APPDATA", ""), "rsilauncher")
    files = []
    for folder in (os.path.join(base, "logs"), base):
        try:
            for e in os.scandir(folder):
                if e.is_file() and (".log" in e.name.lower() or e.name.lower().endswith(".json")) \
                        and e.stat().st_size < 50 * 1024 * 1024:
                    files.append((e.stat().st_mtime, e.path))
        except OSError:
            pass
    for _, path in sorted(files, reverse=True):
        try:
            with open(path, "r", encoding="utf-8", errors="ignore") as f:
                text = f.read()
        except OSError:
            continue
        for m in LIVE_PATH_RE.finditer(text):
            yield m.group(1).replace("\\\\", "\\").replace("/", "\\")


def find_live_folders(deep=True, progress=None, time_limit=120):
    """Search for StarCitizen\\LIVE folders. Returns [(path, how it was found)], most recently played first.
    Quick checks first; the drive scan only runs (if `deep`) when they found nothing. Its first sweep goes
    SCAN_DEPTH (3) folders deep on every drive; only if that finds nothing does a second sweep continue to
    DEEP_SCAN_DEPTH. It skips OS / hidden / system folders and links, and only reads folder names."""
    import time
    from collections import deque
    found = {}

    def add(path, how):
        path = os.path.normpath(path)
        if path.lower() not in found and is_live_folder(path):
            found[path.lower()] = (path, how)

    def say(text):
        if progress:
            progress(text)

    say("Checking for a running Star Citizen…")
    p = running_game_folder()
    if p:
        add(p, "running game")
    say("Checking the RSI Launcher's records…")
    for p in launcher_recorded_folders():
        add(p, "RSI Launcher")
    drives = local_drives()
    say("Checking the usual install folders…")
    for d in drives:
        for sub in LIVE_SUBPATHS:
            add(os.path.join(d, sub), "usual install folder")

    if deep and not found:
        start = time.time()

        def sweep(queue, max_depth, frontier=None, stop_when_found=False):
            """Breadth-first walk. Folders at max_depth are not opened; they go to `frontier` for a later sweep."""
            while queue and time.time() - start < time_limit:
                if stop_when_found and found:
                    return
                folder, depth = queue.popleft()
                try:
                    entries = list(os.scandir(folder))
                except OSError:
                    continue
                for e in entries:  # only folder names are listed; no file is ever opened or changed
                    try:
                        if not e.is_dir(follow_symlinks=False):
                            continue
                        attrs = e.stat(follow_symlinks=False).st_file_attributes
                    except OSError:
                        continue
                    name = e.name.lower()
                    if (name in SKIP_DIRS or name.startswith(("$", "."))
                            or attrs & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM | FILE_ATTRIBUTE_REPARSE_POINT)):
                        continue  # OS / hidden / system folders and links are never entered
                    level = depth + 1  # how many folders deep this one is
                    if name == "starcitizen":
                        add(os.path.join(e.path, "LIVE"), f"found on drive {e.path[0]}:")
                    elif level < max_depth:
                        queue.append((e.path, level))
                    elif frontier is not None:
                        frontier.append((e.path, level))

        # first sweep: every drive, only SCAN_DEPTH (3) folders deep
        frontier = []
        for d in drives:
            if found:  # stop once a drive turned it up
                break
            say(f"Searching drive {d[0]}: (first sweep, up to {SCAN_DEPTH} folders deep)…")
            sweep(deque([(d, 0)]), SCAN_DEPTH, frontier)
        # second sweep, only if the first found nothing: carry on deeper from where it stopped
        if not found and frontier:
            say(f"Not in the first {SCAN_DEPTH} folders; searching deeper (up to {DEEP_SCAN_DEPTH})…")
            sweep(deque(frontier), DEEP_SCAN_DEPTH, stop_when_found=True)
    return sorted(found.values(), key=lambda x: _last_played(x[0]), reverse=True)


def main():
    if "--update" in sys.argv:
        update_after_game()
    elif "--watch" in sys.argv:
        import sc_watcher
        sc_watcher.main()
    elif "--once" in sys.argv:
        outs, data, n, added = generate(load_config())
        print(summary_text(data["totals"], n, outs, added))
    else:
        import sc_stats_gui
        sc_stats_gui.run()


if __name__ == "__main__":
    main()
