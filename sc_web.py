"""Web view: a phone-friendly page of your stats, served on your home network by the tray watcher.

Off by default ("Web view" checkbox in the window). When it's on:
  * the window / after-game update writes sc_stats_web.html next to the program
  * the tray watcher serves that one file at http://<this PC>:<port>/<private key>/
    Anything else gets "not found", so only someone with the full link can see it.

The server part uses only the standard library and sleeps until a request comes in, so the watcher stays light.
"""

import html
import json
import os
import secrets
import socket
import threading
from datetime import datetime

from sc_watcher import APP_DIR

PAGE_FILE = os.path.join(APP_DIR, "sc_stats_web.html")
DEFAULT_PORT = 8765


# ------------------------------------------------------------------ links --

def new_token():
    return secrets.token_urlsafe(9)  # 12 characters, part of the link


def lan_ips():
    """This PC's IPv4 addresses on its networks, the one used for the internet first."""
    ips = []
    try:  # picks the address of the network the PC talks through; nothing is sent
        s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        try:
            s.connect(("10.255.255.255", 1))
            ips.append(s.getsockname()[0])
        finally:
            s.close()
    except OSError:
        pass
    try:
        for ip in socket.gethostbyname_ex(socket.gethostname())[2]:
            if ip not in ips:
                ips.append(ip)
    except OSError:
        pass
    ips = [ip for ip in ips if not ip.startswith(("127.", "169.254.", "0."))]
    return ips or ["127.0.0.1"]


def port_of(cfg):
    try:
        p = int(cfg.get("web_port") or DEFAULT_PORT)
        return p if 1 <= p <= 65535 else DEFAULT_PORT
    except (TypeError, ValueError):
        return DEFAULT_PORT


def links(cfg):
    """Every link to the page (one per network address), main one first."""
    return [f"http://{ip}:{port_of(cfg)}/{cfg.get('web_token', '')}/" for ip in lan_ips()]


def local_link(cfg):
    return f"http://127.0.0.1:{port_of(cfg)}/{cfg.get('web_token', '')}/"


def reachable(cfg, timeout=2.0):
    """True if the watcher is serving the page right now."""
    import urllib.request
    try:
        with urllib.request.urlopen(local_link(cfg), timeout=timeout) as r:
            return r.status == 200
    except Exception:
        return False


# ------------------------------------------------- outside the home network --
# "Allow outside home network" asks your router (UPnP) to forward the web view port to this PC, and asks it
# for your internet address. Nothing outside your router is contacted.

STATUS_FILE = os.path.join(APP_DIR, "sc_stats_web_status.json")  # written by the watcher, read by the window
UPNP_SERVICES = ("urn:schemas-upnp-org:service:WANIPConnection:2", "urn:schemas-upnp-org:service:WANIPConnection:1",
                 "urn:schemas-upnp-org:service:WANPPPConnection:1")
LEASE_SECONDS = 7200  # the router forgets the port after this unless renewed (the watcher renews it hourly)


def is_private_ip(ip):
    import ipaddress
    try:
        a = ipaddress.ip_address(ip)
    except ValueError:
        return True
    return a.is_private or a in ipaddress.ip_network("100.64.0.0/10") or a.is_loopback or a.is_unspecified


def _upnp_router(timeout=3.0):
    """(control URL, service type, router host) of the router's port-forwarding service, or None."""
    import re
    import urllib.parse
    import urllib.request
    msg = ("M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 2\r\n"
           "ST: urn:schemas-upnp-org:device:InternetGatewayDevice:1\r\n\r\n").encode()
    import select
    import time
    socks = []
    for ip in lan_ips():  # ask on every network (virtual adapters can otherwise swallow the search)
        try:
            s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
            s.bind((ip, 0))
            s.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_IF, socket.inet_aton(ip))
            s.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_TTL, 2)
            for _ in range(2):
                s.sendto(msg, ("239.255.255.250", 1900))
            socks.append(s)
        except OSError:
            pass
    locations = []
    end = time.time() + timeout
    try:
        while socks and time.time() < end:
            ready = select.select(socks, [], [], max(0.0, end - time.time()))[0]
            for s in ready:
                try:
                    reply = s.recv(4096).decode("latin-1")
                except OSError:
                    continue
                m = re.search(r"(?im)^location:\s*(\S+)", reply)
                if m and m.group(1) not in locations:
                    locations.append(m.group(1))
            if locations and time.time() > end - timeout / 2:
                break  # got an answer; don't wait the full time
    finally:
        for s in socks:
            s.close()
    for loc in locations:
        try:
            with urllib.request.urlopen(loc, timeout=timeout) as r:
                xml = r.read().decode("utf-8", "replace")
        except Exception:
            continue
        for stype in UPNP_SERVICES:
            m = re.search(r"<serviceType>\s*" + re.escape(stype) + r"\s*</serviceType>.*?<controlURL>\s*([^<]+?)\s*</controlURL>",
                          xml, re.S)
            if m:
                return urllib.parse.urljoin(loc, m.group(1)), stype, urllib.parse.urlparse(loc).hostname
    return None


def _soap(ctrl, stype, action, args=(), timeout=5.0):
    """Call a router action; returns the reply text. Raises RuntimeError with the router's error text."""
    import re
    import urllib.error
    import urllib.request
    body = "".join(f"<{k}>{html.escape(str(v))}</{k}>" for k, v in args)
    envelope = ('<?xml version="1.0"?><s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/" '
                's:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><s:Body>'
                f'<u:{action} xmlns:u="{stype}">{body}</u:{action}></s:Body></s:Envelope>').encode()
    req = urllib.request.Request(ctrl, data=envelope, headers={
        "Content-Type": 'text/xml; charset="utf-8"', "SOAPAction": f'"{stype}#{action}"'})
    try:
        with urllib.request.urlopen(req, timeout=timeout) as r:
            return r.read().decode("utf-8", "replace")
    except urllib.error.HTTPError as e:
        text = e.read().decode("utf-8", "replace")
        code = re.search(r"<errorCode>(\d+)</errorCode>", text)
        desc = re.search(r"<errorDescription>([^<]*)</errorDescription>", text)
        raise RuntimeError(f"router said {code.group(1) if code else e.code}"
                           f"{': ' + desc.group(1) if desc else ''}") from None


def _ip_toward(host):
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    try:
        s.connect((host, 1900))
        return s.getsockname()[0]
    finally:
        s.close()


def open_router_port(port):
    """Forward `port` on the router to this PC. Returns your internet address. Raises RuntimeError with a
    plain explanation when it can't be done."""
    import re
    found = _upnp_router()
    if not found:
        raise RuntimeError("No router answered. Turn on UPnP in your router's settings, or forward the port by hand.")
    ctrl, stype, host = found
    args = [("NewRemoteHost", ""), ("NewExternalPort", port), ("NewProtocol", "TCP"), ("NewInternalPort", port),
            ("NewInternalClient", _ip_toward(host)), ("NewEnabled", 1),
            ("NewPortMappingDescription", "SC Stats web view"), ("NewLeaseDuration", LEASE_SECONDS)]
    try:
        _soap(ctrl, stype, "AddPortMapping", args)
    except RuntimeError as e:
        if "725" not in str(e):  # 725 = the router only accepts permanent forwards
            raise RuntimeError(f"The router refused to forward port {port} ({e}).") from None
        args[-1] = ("NewLeaseDuration", 0)
        _soap(ctrl, stype, "AddPortMapping", args)
    m = re.search(r"<NewExternalIPAddress>\s*([^<\s]+)", _soap(ctrl, stype, "GetExternalIPAddress"))
    ip = m.group(1) if m else ""
    if not ip:
        raise RuntimeError("The router didn't say what your internet address is.")
    if is_private_ip(ip):
        raise RuntimeError(f"Your router's internet address ({ip}) is shared by your internet provider "
                           "(CGNAT), so it can't be reached from outside. Use Tailscale instead (see the README).")
    return ip


def close_router_port(port):
    try:
        found = _upnp_router(timeout=2.0)
        if found:
            ctrl, stype, _ = found
            _soap(ctrl, stype, "DeletePortMapping",
                  [("NewRemoteHost", ""), ("NewExternalPort", port), ("NewProtocol", "TCP")], timeout=3.0)
    except Exception:
        pass


def write_status(**status):
    try:
        tmp = STATUS_FILE + ".tmp"
        with open(tmp, "w", encoding="utf-8") as f:
            json.dump(status, f)
        os.replace(tmp, STATUS_FILE)
    except OSError:
        pass


def read_status():
    try:
        with open(STATUS_FILE, "r", encoding="utf-8") as f:
            return json.load(f)
    except (OSError, ValueError):
        return {}


def outside_link(cfg):
    """(link, None) once the router forwards the port, (None, problem) if it couldn't, (None, None) while trying."""
    st = read_status()
    if st.get("port") != port_of(cfg):
        return None, None
    if st.get("public_ip"):
        return f"http://{st['public_ip']}:{port_of(cfg)}/{cfg.get('web_token', '')}/", None
    return None, st.get("error")


# ----------------------------------------------------------------- server --

class WebServer:
    """Serves PAGE_FILE at /<token>/ from a background thread (blocks on the socket, no polling)."""

    def __init__(self, port, token, host=""):
        from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
        self.port, self.token = port, token
        page_paths = {f"/{token}", f"/{token}/", f"/{token}/index.html"}

        class Handler(BaseHTTPRequestHandler):
            server_version = "SCStats"
            sys_version = ""

            def do_GET(self):
                if self.path.split("?", 1)[0] not in page_paths:
                    return self.reply(404, b"Not found")
                try:
                    with open(PAGE_FILE, "rb") as f:
                        body = f.read()
                except OSError:
                    body = (b"<!doctype html><meta name=viewport content='width=device-width'>"
                            b"<body style='background:#0e131b;color:#e6edf5;font-family:sans-serif;padding:24px'>"
                            b"<h3>No stats yet</h3><p>Open SC Stats on your PC and press Load Stats.</p>")
                self.reply(200, body, "text/html; charset=utf-8")

            def do_HEAD(self):
                self.do_GET()

            def reply(self, code, body, ctype="text/plain; charset=utf-8"):
                self.send_response(code)
                self.send_header("Content-Type", ctype)
                self.send_header("Content-Length", str(len(body)))
                self.send_header("Cache-Control", "no-store")
                self.send_header("Referrer-Policy", "no-referrer")
                self.send_header("X-Robots-Tag", "noindex")
                self.end_headers()
                if self.command != "HEAD":
                    self.wfile.write(body)

            def log_message(self, *args):  # no console in the .exe
                pass

        class Server(ThreadingHTTPServer):
            daemon_threads = True
            allow_reuse_address = False  # Windows: True would let two programs share the port

        self.httpd = Server((host, port), Handler)
        self.httpd.timeout = None
        self.running = True
        self.thread = threading.Thread(target=self._loop, daemon=True)
        self.thread.start()

    def _loop(self):
        while self.running:
            try:
                self.httpd.handle_request()  # sleeps until a connection arrives
            except Exception:
                pass

    def stop(self):
        self.running = False
        try:  # wake the waiting thread so it sees running = False
            socket.create_connection(("127.0.0.1", self.port), timeout=1).close()
        except OSError:
            pass
        self.thread.join(2)
        self.httpd.server_close()


# ------------------------------------------------------------------- page --

def _cell(v):
    if v is None:
        return ""
    if isinstance(v, datetime):
        return v.strftime("%Y-%m-%d %H:%M")
    if isinstance(v, bool):
        return str(v)
    if isinstance(v, int):
        return f"{v:,}"
    if isinstance(v, float):
        return f"{int(v):,}" if v.is_integer() else f"{v:,.2f}"
    return str(v)


def page_data(data, me, n_files):
    import sc_stats as S
    tabs = []
    for title, headers, rows, extras in S.table_defs(data):
        tabs.append({
            "title": title, "scope": S.tab_scope(data, title),
            "tables": [{"headers": headers, "rows": [[_cell(v) for v in r] for r in rows]}] +
                      [{"headers": eh, "rows": [[_cell(v) for v in r] for r in er]} for eh, er in extras],
        })
    t = data["totals"]
    return {
        "me": me, "updated": f"{datetime.now():%Y-%m-%d %H:%M}", "files": n_files,
        "hours": f"{t['hours']:.1f}", "scope": S.scope_text(data), "wipe": bool(data.get("since")),
        "note": S.NOTE_TEXT, "version": S.VERSION,
        "cards": [[name.strip(), _cell(value)] for name, value in S.summary_rows(data)],
        "lists": [[title, [[k, _cell(v)] for k, v in counter.most_common(10)]] for title, counter in S.top_lists(data)],
        "tabs": tabs,
    }


def write_page(data, me, n_files):
    """Write the web page (replacing the old one in one step, so a phone never gets half a page)."""
    payload = json.dumps(page_data(data, me, n_files), separators=(",", ":")).replace("</", "<\\/")
    page = PAGE_TEMPLATE.replace("__TITLE__", html.escape(f"SC Stats - {me}")).replace("__DATA__", payload)
    tmp = PAGE_FILE + ".tmp"
    with open(tmp, "w", encoding="utf-8") as f:
        f.write(page)
    os.replace(tmp, PAGE_FILE)
    return PAGE_FILE


PAGE_TEMPLATE = r"""<!doctype html>
<html lang="en"><head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="robots" content="noindex">
<meta name="theme-color" content="#151c28">
<title>__TITLE__</title>
<style>
:root{--bg:#0e131b;--panel:#151c28;--card:#1b2433;--alt:#18202d;--border:#26324a;--accent:#3fa9f5;--text:#e6edf5;--muted:#8b98ab}
*{box-sizing:border-box}
body{margin:0;background:var(--bg);color:var(--text);font:15px/1.4 "Segoe UI",system-ui,-apple-system,Roboto,sans-serif}
header{background:var(--panel);padding:14px 16px 0;position:sticky;top:0;z-index:2;border-bottom:1px solid var(--border)}
h1{margin:0;font-size:19px;letter-spacing:.5px}
h1 b{color:var(--accent)}
.sub{color:var(--muted);font-size:13px;margin-top:2px}
.scope{font-size:13px;margin:6px 0 0;color:var(--muted)}
.scope.wipe{color:var(--accent)}
nav{display:flex;gap:6px;overflow-x:auto;padding:10px 0;scrollbar-width:none}
nav::-webkit-scrollbar{display:none}
nav button{flex:none;background:var(--card);color:var(--text);border:1px solid var(--border);border-radius:16px;padding:6px 13px;font:inherit;font-size:13px;cursor:pointer}
nav button.on{background:var(--accent);border-color:var(--accent);color:#06121e;font-weight:600}
main{padding:14px 16px 40px;max-width:1400px;margin:0 auto}
.cards{display:grid;grid-template-columns:repeat(auto-fill,minmax(150px,1fr));gap:8px}
.card{background:var(--card);border:1px solid var(--border);border-radius:8px;padding:10px 12px}
.card .v{font-size:20px;font-weight:600}
.card .n{color:var(--muted);font-size:12.5px}
.lists{display:grid;grid-template-columns:repeat(auto-fill,minmax(240px,1fr));gap:14px;margin-top:18px}
.card,.lists>div,main>div{min-width:0}  /* wide tables scroll inside their box instead of widening the page */
.card .n{overflow-wrap:anywhere}
h3{font-size:14px;margin:0 0 6px}
.tscope{color:var(--muted);font-size:13px;margin-bottom:8px}
.tscope.wipe{color:var(--accent)}
input[type=search]{width:100%;max-width:360px;background:var(--card);color:var(--text);border:1px solid var(--border);border-radius:6px;padding:7px 10px;font:inherit;margin-bottom:8px}
.wrap{overflow-x:auto;border:1px solid var(--border);border-radius:8px;margin-bottom:16px}
table{border-collapse:collapse;width:100%;font-size:13.5px}
th,td{padding:6px 10px;text-align:left;white-space:nowrap;border-bottom:1px solid var(--border)}
th{background:var(--panel);position:sticky;top:0;cursor:pointer;user-select:none;color:var(--muted);font-weight:600}
th.sorted{color:var(--accent)}
tr:nth-child(even) td{background:var(--alt)}
td.num{text-align:right;font-variant-numeric:tabular-nums}
.more{background:var(--card);color:var(--accent);border:1px solid var(--border);border-radius:6px;padding:7px 14px;font:inherit;cursor:pointer;margin:-8px 0 16px}
.count{color:var(--muted);font-size:12.5px;margin:-10px 0 14px}
.note{color:var(--muted);font-size:12.5px;margin-top:18px}
</style></head>
<body>
<header>
  <h1><b>◆</b> SC STATS <span id="me"></span></h1>
  <div class="sub" id="sub"></div>
  <div class="scope" id="scope"></div>
  <nav id="nav"></nav>
</header>
<main id="main"></main>
<script>
const D = __DATA__;
const $ = (t, c, txt) => { const e = document.createElement(t); if (c) e.className = c; if (txt != null) e.textContent = txt; return e; };
const isNum = s => /^-?[\d,]+(\.\d+)?$/.test(s);
document.getElementById("me").textContent = "· " + D.me;
document.getElementById("sub").textContent = `Updated ${D.updated} · ${D.files} logs · ${D.hours} hours · v${D.version}`;
const sc = document.getElementById("scope"); sc.textContent = D.scope; if (D.wipe) sc.classList.add("wipe");
const nav = document.getElementById("nav"), main = document.getElementById("main");
const pages = [{title: "Overview"}].concat(D.tabs);

function table(t, limit) {
  const box = $("div"), search = $("input"); search.type = "search"; search.placeholder = "Filter…";
  const wrap = $("div", "wrap"), tbl = $("table"), thead = $("thead"), tbody = $("tbody"), info = $("div", "count");
  const more = $("button", "more", "Show all");
  let rows = t.rows, view = rows, shown = limit, sortCol = -1, asc = true;
  const hr = $("tr");
  t.headers.forEach((h, i) => { const th = $("th", "", h); th.onclick = () => sortBy(i, th); hr.appendChild(th); });
  thead.appendChild(hr); tbl.append(thead, tbody); wrap.appendChild(tbl);
  function sortBy(i, th) {
    asc = sortCol === i ? !asc : true; sortCol = i;
    hr.querySelectorAll("th").forEach(x => x.classList.remove("sorted")); th.classList.add("sorted");
    applySort(); draw();
  }
  function applySort() {
    if (sortCol < 0) return;
    const i = sortCol, key = v => isNum(v) ? parseFloat(v.replace(/,/g, "")) : v.toLowerCase();
    view = view.slice().sort((a, b) => { const x = key(a[i] || ""), y = key(b[i] || "");
      const c = (typeof x === typeof y) ? (x < y ? -1 : x > y ? 1 : 0) : (typeof x === "number" ? -1 : 1);
      return asc ? c : -c; });
  }
  function draw() {
    tbody.textContent = "";
    for (const r of view.slice(0, shown)) {
      const tr = $("tr");
      r.forEach(v => tr.appendChild($("td", isNum(v) ? "num" : "", v)));
      tbody.appendChild(tr);
    }
    info.textContent = view.length === rows.length ? `${rows.length} rows` : `${view.length} of ${rows.length} rows`;
    more.style.display = view.length > shown ? "" : "none";
  }
  search.oninput = () => { const q = search.value.toLowerCase();
    view = rows.filter(r => !q || r.some(v => v.toLowerCase().includes(q))); applySort(); draw(); };
  more.onclick = () => { shown = Infinity; draw(); };
  if (rows.length > 12) box.appendChild(search);
  box.append(wrap, more, info); draw();
  return box;
}

function show(i) {
  nav.querySelectorAll("button").forEach((b, j) => b.classList.toggle("on", i === j));
  main.textContent = ""; window.scrollTo(0, 0);
  if (i === 0) {
    const cards = $("div", "cards");
    for (const [n, v] of D.cards) { const c = $("div", "card"); c.append($("div", "v", v), $("div", "n", n)); cards.appendChild(c); }
    const lists = $("div", "lists");
    for (const [title, rows] of D.lists) { const d = $("div"); d.append($("h3", "", title), table({headers: ["Name", "Count"], rows}, 10)); lists.appendChild(d); }
    main.append(cards, lists, $("div", "note", D.note));
  } else {
    const p = pages[i], s = $("div", "tscope" + (p.scope.startsWith("since") ? " wipe" : ""), p.scope === "all time" ? "All time" : "Since " + p.scope.replace("since ", ""));
    main.appendChild(s);
    p.tables.forEach((t, k) => { if (k) main.appendChild($("h3", "", t.headers[0])); main.appendChild(table(t, 200)); });
  }
  history.replaceState(null, "", "#" + encodeURIComponent(pages[i].title));
}
pages.forEach((p, i) => { const b = $("button", "", p.title); b.onclick = () => show(i); nav.appendChild(b); });
const start = pages.findIndex(p => "#" + encodeURIComponent(p.title) === location.hash);
show(start > 0 ? start : 0);
</script>
</body></html>
"""
