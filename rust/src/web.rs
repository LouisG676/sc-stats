//! Web view: a phone-friendly page of your stats, served on your home network by the
//! tray watcher (off by default). A port of sc_web.py: same page, same token links,
//! same UPnP outside-home-network handling and status file, so the Python and Rust
//! watchers can serve interchangeably.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

use crate::analyse::{summary_rows, table_defs, top_lists, Cell, Data};
use crate::config::{self, Cfg};

pub const DEFAULT_PORT: u32 = 8765;
const LEASE_SECONDS: u32 = 7200;
const UPNP_SERVICES: [&str; 3] = [
    "urn:schemas-upnp-org:service:WANIPConnection:2",
    "urn:schemas-upnp-org:service:WANIPConnection:1",
    "urn:schemas-upnp-org:service:WANPPPConnection:1",
];

pub fn page_file() -> PathBuf {
    config::app_dir().join("sc_stats_web.html")
}

pub fn status_file() -> PathBuf {
    config::app_dir().join("sc_stats_web_status.json")
}

// ------------------------------------------------------------------ links --

pub fn lan_ips() -> Vec<String> {
    let mut ips: Vec<String> = Vec::new();
    // The address of the network this PC talks through (nothing is sent).
    if let Ok(s) = UdpSocket::bind("0.0.0.0:0") {
        if s.connect("10.255.255.255:1").is_ok() {
            if let Ok(addr) = s.local_addr() {
                ips.push(addr.ip().to_string());
            }
        }
    }
    if let Ok(name) = std::env::var("COMPUTERNAME") {
        use std::net::ToSocketAddrs;
        if let Ok(addrs) = (name.as_str(), 0u16).to_socket_addrs() {
            for a in addrs {
                let ip = a.ip().to_string();
                if !ips.contains(&ip) {
                    ips.push(ip);
                }
            }
        }
    }
    ips.retain(|ip| !ip.starts_with("127.") && !ip.starts_with("169.254.") && !ip.starts_with("0."));
    if ips.is_empty() {
        ips.push("127.0.0.1".to_string());
    }
    ips
}

pub fn port_of(cfg: &Cfg) -> u32 {
    let p = cfg.get("web_port").and_then(|v| v.as_u64()).unwrap_or(DEFAULT_PORT as u64);
    if (1..=65535).contains(&p) {
        p as u32
    } else {
        DEFAULT_PORT
    }
}

pub fn links(cfg: &Cfg) -> Vec<String> {
    let token = config::get_str(cfg, "web_token");
    lan_ips().iter().map(|ip| format!("http://{ip}:{}/{token}/", port_of(cfg))).collect()
}

pub fn local_link(cfg: &Cfg) -> String {
    format!("http://127.0.0.1:{}/{}/", port_of(cfg), config::get_str(cfg, "web_token"))
}

/// True when something is serving the page at the local link right now.
pub fn reachable(cfg: &Cfg) -> bool {
    match http_request("GET", &local_link(cfg), &[], None, Duration::from_secs(2)) {
        Ok((status, _)) => status == 200,
        Err(_) => false,
    }
}

pub fn new_token() -> String {
    // 12 url-safe characters (like Python's secrets.token_urlsafe(9)).
    let mut seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0x1234_5678)
        ^ (std::process::id() as u64).wrapping_mul(0x9E37_79B9);
    const CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789_-";
    let mut out = String::new();
    for _ in 0..12 {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        out.push(CHARS[(seed % CHARS.len() as u64) as usize] as char);
    }
    out
}

// ------------------------------------------------- outside the home network --

pub fn is_private_ip(ip: &str) -> bool {
    let parts: Vec<u32> = ip.split('.').filter_map(|p| p.parse().ok()).collect();
    if parts.len() != 4 {
        return true; // unparseable: treat as not publicly usable, like Python's fallback
    }
    let (a, b) = (parts[0], parts[1]);
    a == 10
        || (a == 172 && (16..=31).contains(&b))
        || (a == 192 && b == 168)
        || (a == 100 && (64..=127).contains(&b)) // CGNAT shared space
        || a == 127 || a == 0
        || (a == 169 && b == 254)
}

pub fn write_status(status: &Map<String, Value>) {
    let tmp = {
        let mut s = status_file().into_os_string();
        s.push(".tmp");
        PathBuf::from(s)
    };
    if let Ok(text) = serde_json::to_string(&Value::Object(status.clone())) {
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, status_file());
        }
    }
}

pub fn read_status() -> Map<String, Value> {
    match std::fs::read_to_string(status_file()) {
        Ok(text) => serde_json::from_str::<Value>(&text).ok()
            .and_then(|v| if let Value::Object(m) = v { Some(m) } else { None })
            .unwrap_or_default(),
        Err(_) => Map::new(),
    }
}

/// (link, None) once the router forwards the port, (None, problem) if it couldn't,
/// (None, None) while trying.
pub fn outside_link(cfg: &Cfg) -> (Option<String>, Option<String>) {
    let st = read_status();
    if st.get("port").and_then(|v| v.as_u64()) != Some(port_of(cfg) as u64) {
        return (None, None);
    }
    if let Some(ip) = st.get("public_ip").and_then(|v| v.as_str()) {
        return (Some(format!("http://{ip}:{}/{}/", port_of(cfg), config::get_str(cfg, "web_token"))), None);
    }
    (None, st.get("error").and_then(|v| v.as_str()).map(|s| s.to_string()))
}

// ------------------------------------------------------------------- HTTP --

fn parse_http_url(url: &str) -> Option<(String, u16, String)> {
    let rest = url.strip_prefix("http://")?;
    let (hostport, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    if let Some((h, p)) = hostport.rsplit_once(':') {
        Some((h.to_string(), p.parse().ok()?, path.to_string()))
    } else {
        Some((hostport.to_string(), 80, path.to_string()))
    }
}

/// Minimal plain-HTTP client (LAN/router URLs only - no TLS needed there).
pub fn http_request(method: &str, url: &str, headers: &[(&str, String)], body: Option<&[u8]>, timeout: Duration) -> Result<(u16, String), String> {
    let (host, port, path) = parse_http_url(url).ok_or_else(|| format!("bad url {url}"))?;
    let mut stream = TcpStream::connect((host.as_str(), port))
        .map_err(|e| format!("connect {host}:{port}: {e}"))?;
    stream.set_read_timeout(Some(timeout)).ok();
    stream.set_write_timeout(Some(timeout)).ok();
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\n");
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if let Some(b) = body {
        req.push_str(&format!("Content-Length: {}\r\n", b.len()));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).map_err(|e| e.to_string())?;
    if let Some(b) = body {
        stream.write_all(b).map_err(|e| e.to_string())?;
    }
    let mut raw: Vec<u8> = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                raw.extend_from_slice(&buf[..n]);
                if raw.len() > 1 << 20 {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    let text = String::from_utf8_lossy(&raw).to_string();
    let status: u16 = text.split_whitespace().nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
    let body_text = text.splitn(2, "\r\n\r\n").nth(1).unwrap_or("").to_string();
    // De-chunk if the router answered with chunked encoding.
    let body_text = if text.to_lowercase().contains("transfer-encoding: chunked") {
        dechunk(&body_text)
    } else {
        body_text
    };
    Ok((status, body_text))
}

fn dechunk(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    loop {
        let Some(nl) = rest.find("\r\n") else { break };
        let Ok(size) = usize::from_str_radix(rest[..nl].trim(), 16) else { break };
        if size == 0 {
            break;
        }
        let start = nl + 2;
        let end = (start + size).min(rest.len());
        out.push_str(&rest[start..end]);
        if end + 2 <= rest.len() {
            rest = &rest[end + 2..];
        } else {
            break;
        }
    }
    if out.is_empty() { s.to_string() } else { out }
}

fn xml_tag<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}>");
    let start = xml.find(&open)? + open.len();
    let rest = &xml[start..];
    let end = rest.find(&format!("</{tag}>"))?;
    Some(rest[..end].trim())
}

fn upnp_router(timeout: Duration) -> Option<(String, String, String)> {
    let msg = "M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 2\r\nST: urn:schemas-upnp-org:device:InternetGatewayDevice:1\r\n\r\n";
    let ip = lan_ips().into_iter().next().unwrap_or_else(|| "127.0.0.1".into());
    let sock = UdpSocket::bind((ip.as_str(), 0)).ok()?;
    sock.set_read_timeout(Some(Duration::from_millis(400))).ok();
    for _ in 0..2 {
        let _ = sock.send_to(msg.as_bytes(), "239.255.255.250:1900");
    }
    let mut locations: Vec<String> = Vec::new();
    let start = Instant::now();
    let mut buf = [0u8; 4096];
    while start.elapsed() < timeout {
        match sock.recv(&mut buf) {
            Ok(n) => {
                let reply = String::from_utf8_lossy(&buf[..n]).to_string();
                for line in reply.lines() {
                    if line.to_lowercase().starts_with("location:") {
                        let loc = line.split_once(':').map(|(_, v)| v.trim().to_string()).unwrap_or_default();
                        // split_once(':') cuts at "location:" - the URL has its own colons;
                        // rejoin everything after the header name properly:
                        let loc = line[line.find(':').unwrap() + 1..].trim().to_string();
                        let _ = loc.clone();
                        if !loc.is_empty() && !locations.contains(&loc) {
                            locations.push(loc);
                        }
                    }
                }
            }
            Err(_) => {}
        }
        if !locations.is_empty() && start.elapsed() > timeout / 2 {
            break;
        }
    }
    for loc in &locations {
        let Ok((status, xml)) = http_request("GET", loc, &[], None, timeout) else { continue };
        if status != 200 {
            continue;
        }
        for stype in UPNP_SERVICES {
            // Find this service, then its controlURL after it (like Python's regex).
            if let Some(at) = xml.find(stype) {
                if let Some(ctrl) = xml_tag(&xml[at..], "controlURL") {
                    return Some((url_join(loc, ctrl), stype.to_string(), host_of(loc)));
                }
            }
        }
    }
    None
}

fn host_of(url: &str) -> String {
    parse_http_url(url).map(|(h, _, _)| h).unwrap_or_default()
}

fn url_join(base: &str, rel: &str) -> String {
    if rel.starts_with("http://") || rel.starts_with("https://") {
        return rel.to_string();
    }
    let (host, port, _path) = parse_http_url(base).unwrap_or_else(|| ("127.0.0.1".into(), 80, "/".into()));
    if let Some(stripped) = rel.strip_prefix('/') {
        format!("http://{host}:{port}/{stripped}")
    } else {
        format!("http://{host}:{port}/{rel}")
    }
}

fn soap(ctrl: &str, stype: &str, action: &str, args: &[(&str, String)], timeout: Duration) -> Result<String, String> {
    let body_args: String = args.iter().map(|(k, v)| format!("<{k}>{}</{k}>", xml_escape(v))).collect();
    let envelope = format!(
        "<?xml version=\"1.0\"?><s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body><u:{action} xmlns:u=\"{stype}\">{body_args}</u:{action}></s:Body></s:Envelope>"
    );
    let headers = [
        ("Content-Type".to_string(), "text/xml; charset=\"utf-8\"".to_string()),
        ("SOAPAction".to_string(), format!("\"{stype}#{action}\"")),
    ];
    let refs: Vec<(&str, String)> = headers.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
    let (status, text) = http_request("POST", ctrl, &refs, Some(envelope.as_bytes()), timeout)?;
    if status >= 400 {
        let code = xml_tag(&text, "errorCode").unwrap_or(&status.to_string()).to_string();
        let desc = xml_tag(&text, "errorDescription").unwrap_or("").to_string();
        return Err(if desc.is_empty() {
            format!("router said {code}")
        } else {
            format!("router said {code}: {desc}")
        });
    }
    Ok(text)
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn ip_toward(host: &str) -> String {
    if let Ok(s) = UdpSocket::bind("0.0.0.0:0") {
        if s.connect((host, 1900)).is_ok() {
            if let Ok(addr) = s.local_addr() {
                return addr.ip().to_string();
            }
        }
    }
    "127.0.0.1".to_string()
}

/// Forward `port` on the router to this PC. Returns your internet address, or a
/// plain explanation of why it couldn't be done (mirrors the Python app).
pub fn open_router_port(port: u32) -> Result<String, String> {
    let (ctrl, stype, host) = upnp_router(Duration::from_secs(3))
        .ok_or_else(|| "No router answered. Turn on UPnP in your router's settings, or forward the port by hand.".to_string())?;
    let args: Vec<(&str, String)> = vec![
        ("NewRemoteHost", String::new()),
        ("NewExternalPort", port.to_string()),
        ("NewProtocol", "TCP".to_string()),
        ("NewInternalPort", port.to_string()),
        ("NewInternalClient", ip_toward(&host)),
        ("NewEnabled", "1".to_string()),
        ("NewPortMappingDescription", "SC Stats web view".to_string()),
        ("NewLeaseDuration", LEASE_SECONDS.to_string()),
    ];
    match soap(&ctrl, &stype, "AddPortMapping", &args, Duration::from_secs(5)) {
        Ok(_) => {}
        Err(e) => {
            if !e.contains("725") { // 725 = the router only accepts permanent forwards
                return Err(format!("The router refused to forward port {port} ({e})."));
            }
            let mut args2 = args.clone();
            args2.last_mut().unwrap().1 = "0".to_string();
            soap(&ctrl, &stype, "AddPortMapping", &args2, Duration::from_secs(5))
                .map_err(|e2| format!("The router refused to forward port {port} ({e2})."))?;
        }
    }
    let text = soap(&ctrl, &stype, "GetExternalIPAddress", &[], Duration::from_secs(5))?;
    let ip = xml_tag(&text, "NewExternalIPAddress").unwrap_or("").split_whitespace().next().unwrap_or("").to_string();
    if ip.is_empty() {
        return Err("The router didn't say what your internet address is.".to_string());
    }
    if is_private_ip(&ip) {
        return Err(format!("Your router's internet address ({ip}) is shared by your internet provider (CGNAT), so it can't be reached from outside. Use Tailscale instead (see the README)."));
    }
    Ok(ip)
}

pub fn close_router_port(port: u32) {
    if let Some((ctrl, stype, _host)) = upnp_router(Duration::from_secs(2)) {
        let args: Vec<(&str, String)> = vec![
            ("NewRemoteHost", String::new()),
            ("NewExternalPort", port.to_string()),
            ("NewProtocol", "TCP".to_string()),
        ];
        let _ = soap(&ctrl, &stype, "DeletePortMapping", &args, Duration::from_secs(3));
    }
}

// ----------------------------------------------------------------- server --

pub struct WebServer {
    stop_flag: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    pub port: u32,
}

impl WebServer {
    pub fn start(port: u32, token: &str, page: PathBuf) -> Result<Self, String> {
        let listener = TcpListener::bind(("0.0.0.0", port as u16))
            .map_err(|e| format!("port {port} is unavailable ({e})"))?;
        listener.set_nonblocking(true).ok();
        let stop_flag = Arc::new(AtomicBool::new(false));
        let flag = stop_flag.clone();
        let token = token.to_string();
        let thread = std::thread::Builder::new()
            .name("sc-web".into())
            .spawn(move || {
                while !flag.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let token = token.clone();
                            let page = page.clone();
                            std::thread::spawn(move || handle_conn(stream, &token, &page));
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(100));
                        }
                        Err(_) => {
                            std::thread::sleep(Duration::from_millis(100));
                        }
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(WebServer { stop_flag, thread: Some(thread), port })
    }

    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}

impl Drop for WebServer {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
    }
}

const FALLBACK_PAGE: &str = "<!doctype html><meta name=viewport content='width=device-width'><body style='background:#0e131b;color:#e6edf5;font-family:sans-serif;padding:24px'><h3>No stats yet</h3><p>Open SC Stats on your PC and press Load Stats.</p>";

fn handle_conn(mut stream: TcpStream, token: &str, page: &Path) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let mut raw: Vec<u8> = Vec::new();
    let mut buf = [0u8; 2048];
    while raw.len() < 8192 && !raw.windows(4).any(|w| w == b"\r\n\r\n") {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => raw.extend_from_slice(&buf[..n]),
            Err(_) => break,
        }
    }
    let text = String::from_utf8_lossy(&raw).to_string();
    let first = text.lines().next().unwrap_or("");
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path_full = parts.next().unwrap_or("");
    let path = path_full.split('?').next().unwrap_or("");
    let valid = path == format!("/{token}") || path == format!("/{token}/") || path == format!("/{token}/index.html");
    let (code, reason, ctype, body): (u16, &str, &str, Vec<u8>) = if (method == "GET" || method == "HEAD") && valid {
        let body = std::fs::read(page).unwrap_or_else(|_| FALLBACK_PAGE.as_bytes().to_vec());
        (200, "OK", "text/html; charset=utf-8", body)
    } else {
        (404, "Not Found", "text/plain; charset=utf-8", b"Not found".to_vec())
    };
    let head = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Robots-Tag: noindex\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    if method != "HEAD" {
        let _ = stream.write_all(&body);
    }
}

// ------------------------------------------------------------------- page --

fn web_cell(cell: &Cell) -> String {
    match cell {
        Cell::Empty | Cell::Date(None) => String::new(),
        Cell::Date(Some(d)) => d.format("%Y-%m-%d %H:%M").to_string(),
        Cell::Text(s) => s.clone(),
        Cell::Int(i) => crate::analyse::fmt_int(*i),
        Cell::Float(f) => {
            if f.fract() == 0.0 && f.is_finite() {
                crate::analyse::fmt_int(*f as i64)
            } else {
                let s = format!("{f:.2}");
                let (neg, s) = if let Some(rest) = s.strip_prefix('-') { (true, rest.to_string()) } else { (false, s) };
                let (intpart, frac) = s.split_once('.').unwrap_or((&s, "00"));
                format!("{}{}.{}", if neg { "-" } else { "" }, crate::analyse::fmt_int(intpart.parse::<i64>().unwrap_or(0)), frac)
            }
        }
    }
}

pub fn page_data(data: &Data, me: &str, n_files: usize) -> Value {
    let tabs: Vec<Value> = table_defs(data).iter().map(|def| {
        let mut tables: Vec<Value> = vec![json!({"headers": def.headers, "rows": def.rows.iter().map(|r| r.iter().map(web_cell).collect::<Vec<_>>()).collect::<Vec<_>>()})];
        for (eh, er) in &def.extras {
            tables.push(json!({"headers": eh, "rows": er.iter().map(|r| r.iter().map(web_cell).collect::<Vec<_>>()).collect::<Vec<_>>()}));
        }
        json!({"title": def.title, "scope": crate::analyse::tab_scope(data, &def.title), "tables": tables})
    }).collect();
    json!({
        "me": me,
        "updated": chrono::Local::now().format("%Y-%m-%d %H:%M").to_string(),
        "files": n_files,
        "hours": format!("{:.1}", data.tot_f("hours")),
        "scope": crate::analyse::scope_text(data),
        "wipe": data.since.is_some(),
        "note": crate::analyse::NOTE_TEXT,
        "version": env!("CARGO_PKG_VERSION"),
        "cards": summary_rows(data).iter().map(|(name, v)| json!([name.trim(), web_cell(v)])).collect::<Vec<_>>(),
        "lists": top_lists(data).iter().map(|(title, counter)| {
            json!([title, counter.iter().take(10).map(|(k, v)| json!([k, web_cell(&Cell::Int(*v))])).collect::<Vec<_>>()])
        }).collect::<Vec<_>>(),
        "tabs": tabs,
    })
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

pub fn write_page(data: &Data, me: &str, n_files: usize) -> PathBuf {
    let payload = serde_json::to_string(&page_data(data, me, n_files)).unwrap_or_default().replace("</", "<\\/");
    let page = PAGE_TEMPLATE
        .replace("__TITLE__", &html_escape(&format!("SC Stats - {me}")))
        .replace("__DATA__", &payload);
    let file = page_file();
    let tmp = {
        let mut s = file.clone().into_os_string();
        s.push(".tmp");
        PathBuf::from(s)
    };
    if std::fs::write(&tmp, page).is_ok() {
        let _ = std::fs::rename(&tmp, &file);
    }
    file
}

const PAGE_TEMPLATE: &str = r##"<!doctype html>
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
.card,.lists>div,main>div{min-width:0}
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
"##;
