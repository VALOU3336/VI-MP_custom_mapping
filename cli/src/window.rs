//! The VI:MP window: `launcher/` in a frameless WebView2 (wry + tao). It lists the saved servers, the ones
//! running on this PC and on the local network, and starts the game on one through `vimp play`.
//! The page talks to us with `window.ipc.postMessage(json)`; we answer with `window.vimp.state(...)`,
//! `window.vimp.notice(...)` (docs/IDENTITY.md).

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::platform::windows::{IconExtWindows, WindowBuilderExtWindows};
use tao::window::{Icon, WindowBuilder};
use wry::http::{header::CONTENT_TYPE, Request, Response};
use wry::{WebContext, WebViewBuilder};

use crate::hostcfg::{self, HostCfg};
use crate::ini::Ini;
use crate::masterlist;
use crate::update::{self, Release};
use crate::{exe_dir, game_exe, host_cfg_path, jstr, now_ms, resolve, Ctx};
use vimp_proto::{
    info_request, ServerInfo, DEFAULT_PORT, DEFAULT_RANGE, DEFAULT_TICK_HZ, MAX_RANGE, MAX_TICK_HZ, MIN_RANGE, MIN_TICK_HZ, VERSION,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// The community links in the page's footer. The page asks for one by name (`{cmd:'open', link}`); it cannot
/// make us open any other address.
const LINKS: [(&str, &str); 3] = [
    ("discord", "https://discord.gg/PAAVfqVw6M"),
    ("fluxer", "https://fluxer.gg/d1mOVKb1"),
    ("github", "https://github.com/VALOU3336/VI-MP_custom_mapping"),
];

fn link_url(name: &str) -> Option<&'static str> {
    LINKS.iter().find(|(k, _)| *k == name).map(|(_, url)| *url)
}

/// Ports we look at on this PC: the default one and the ones around it, and the test range.
const LOCAL_PORTS: [std::ops::RangeInclusive<u16>; 2] = [7700..=7999, 17900..=17999];

// ---- the page's files, inside vimp.exe ---------------------------------------------------------

macro_rules! files {
    ($($path:literal),* $(,)?) => { &[$(($path, include_bytes!(concat!("../../", $path)) as &[u8])),*] };
}

static FILES: &[(&str, &[u8])] = files!(
    "launcher/index.html",
    "launcher/launcher.css",
    "launcher/app.js",
    "design/vimp.css",
    "assets/fonts/Barlow-Regular.ttf",
    "assets/fonts/Barlow-Medium.ttf",
    "assets/fonts/Barlow-SemiBold.ttf",
    "assets/fonts/Barlow-Bold.ttf",
    "assets/fonts/BarlowCondensed-Medium.ttf",
    "assets/fonts/BarlowCondensed-SemiBold.ttf",
    "assets/fonts/BarlowCondensed-Bold.ttf",
    "assets/fonts/BarlowCondensed-ExtraBold.ttf",
    "assets/fonts/BarlowCondensed-ExtraBoldItalic.ttf",
    "assets/fonts/BarlowCondensed-Black.ttf",
    "assets/fonts/BarlowCondensed-BlackItalic.ttf",
    "assets/fonts/MrDafoe-Regular.ttf",
);

fn mime(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "ttf" => "font/ttf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "svg" => "image/svg+xml",
        _ => "application/octet-stream",
    }
}

/// A file of the page. VIMP_UI_DIR (the repo's root) serves them from disk instead, to work on the design.
fn page_file(path: &str) -> Option<Cow<'static, [u8]>> {
    let path = path.trim_start_matches('/');
    if path.contains("..") {
        return None;
    }
    if let Some(dir) = std::env::var_os("VIMP_UI_DIR") {
        return std::fs::read(PathBuf::from(dir).join(path)).ok().map(Cow::Owned);
    }
    FILES.iter().find(|(p, _)| *p == path).map(|(_, b)| Cow::Borrowed(*b))
}

fn serve(req: Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
    let path = req.uri().path().to_string();
    match page_file(&path) {
        // no-store: a newer vimp.exe must not get the page files an older one left in WebView2's cache.
        Some(body) => Response::builder().header(CONTENT_TYPE, mime(&path)).header("Cache-Control", "no-store").body(body),
        None => Response::builder().status(404).body(Cow::Borrowed(&b"not found"[..])),
    }
    .unwrap()
}

// ---- servers ------------------------------------------------------------------------------------

#[derive(Default)]
struct Found {
    info: Option<(ServerInfo, u64)>,
}

/// Asks the given servers, every port of LOCAL_PORTS on this PC and the local network (broadcast), all at
/// once. The answers that come within `wait`.
fn probe(known: &[SocketAddr], wait: Duration) -> BTreeMap<SocketAddr, (ServerInfo, u64)> {
    let mut got = BTreeMap::new();
    let Ok(sock) = UdpSocket::bind("0.0.0.0:0") else { return got };
    let _ = sock.set_broadcast(true);
    let _ = sock.set_read_timeout(Some(Duration::from_millis(15)));
    let local: Vec<SocketAddr> =
        LOCAL_PORTS.iter().flat_map(|r| r.clone()).map(|p| SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, p))).collect();
    let lan = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::BROADCAST, DEFAULT_PORT));
    let start = Instant::now();
    let mut sent = 0;
    let mut buf = [0u8; 512];
    while start.elapsed() < wait {
        // Twice for the ones we know of (a datagram may be lost), once for the scan.
        let round = start.elapsed().as_millis() as u32 / 250;
        if round >= sent && sent < 2 {
            let req = info_request(now_ms());
            for a in known.iter().filter(|a| !got.contains_key(*a)) {
                let _ = sock.send_to(&req, a);
            }
            if sent == 0 {
                for a in local.iter().chain(std::iter::once(&lan)) {
                    let _ = sock.send_to(&req, a);
                }
            }
            sent += 1;
        }
        // A closed local port answers with an error here (connection reset): just go on.
        if let Ok((n, from)) = sock.recv_from(&mut buf) {
            if let Some(info) = ServerInfo::decode(&buf[..n]) {
                let rtt = now_ms().saturating_sub(info.t);
                got.entry(from).or_insert((info, rtt));
            }
        }
    }
    got
}

/// `GET path` of a server's HTTP info (over TCP, on the same port as the game), 400 ms per step at most:
/// the body of a 200 answer, or None.
fn http_get(a: &SocketAddr, path: &str) -> Option<String> {
    use std::io::{Read, Write};
    let mut s = std::net::TcpStream::connect_timeout(a, Duration::from_millis(400)).ok()?;
    s.set_read_timeout(Some(Duration::from_millis(400))).ok()?;
    s.set_write_timeout(Some(Duration::from_millis(400))).ok()?;
    s.write_all(format!("GET {path} HTTP/1.0\r\nHost: vimp\r\nConnection: close\r\n\r\n").as_bytes()).ok()?;
    let mut buf = Vec::new();
    let _ = s.take(64 * 1024).read_to_end(&mut buf);
    let text = String::from_utf8_lossy(&buf);
    let (head, body) = text.split_once("\r\n\r\n")?;
    (head.split_whitespace().nth(1) == Some("200")).then(|| body.to_string())
}

/// A server's text for the page: no control characters, `max` characters at most, trimmed.
fn clean(s: &str, max: usize) -> String {
    s.chars().filter(|c| !c.is_control()).take(max).collect::<String>().trim().to_string()
}

/// What a server says of itself in its info.json, beyond its UDP answer.
#[derive(Debug, Clone, Default, PartialEq)]
struct HttpInfo {
    /// Its VI:MP version (`"server":"VI:MP 0.2.7"`), "" when it did not say.
    version: String,
    /// The resources it runs.
    resources: Vec<String>,
}

fn parse_info(body: &str) -> HttpInfo {
    let Some(j) = update::Json::parse(body.trim()) else { return HttpInfo::default() };
    let version = j.str("server").and_then(|s| s.strip_prefix("VI:MP ")).map(|v| clean(v, 24)).unwrap_or_default();
    let resources = match j.get("resources") {
        Some(update::Json::Arr(a)) => a
            .iter()
            .filter_map(|r| match r {
                update::Json::Str(s) => Some(clean(s, 48)),
                _ => None,
            })
            .filter(|r| !r.is_empty())
            .take(200)
            .collect(),
        _ => Vec::new(),
    };
    HttpInfo { version, resources }
}

/// The info.json of the servers that answered, asked in parallel, and remembered (10 minutes; 1 minute when it
/// did not say its version).
fn server_infos(addrs: &[SocketAddr]) -> BTreeMap<SocketAddr, HttpInfo> {
    use std::collections::HashMap;
    use std::sync::OnceLock;
    static CACHE: OnceLock<Mutex<HashMap<SocketAddr, (Instant, HttpInfo)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    let fresh = |at: &Instant, i: &HttpInfo| at.elapsed() < Duration::from_secs(if i.version.is_empty() { 60 } else { 600 });
    let todo: Vec<SocketAddr> = {
        let c = cache.lock().unwrap_or_else(|e| e.into_inner());
        addrs.iter().filter(|a| !c.get(*a).is_some_and(|(at, i)| fresh(at, i))).copied().collect()
    };
    let asked: Vec<(SocketAddr, HttpInfo)> = std::thread::scope(|sc| {
        let hs: Vec<_> =
            todo.iter().map(|a| sc.spawn(move || (*a, http_get(a, "/info.json").map(|b| parse_info(&b)).unwrap_or_default()))).collect();
        hs.into_iter().filter_map(|h| h.join().ok()).collect()
    });
    let mut c = cache.lock().unwrap_or_else(|e| e.into_inner());
    for (a, i) in asked {
        c.insert(a, (Instant::now(), i));
    }
    addrs.iter().filter_map(|a| c.get(a).map(|(_, i)| (*a, i.clone()))).collect()
}

/// Who is playing, for the page: the name, and the ping when the server gives one (VI:MP's says 0: none).
type Who = Vec<(String, Option<u32>)>;

/// players.json into who is playing (None: not a list).
fn parse_players(body: &str) -> Option<Who> {
    let update::Json::Arr(a) = update::Json::parse(body.trim())? else { return None };
    Some(
        a.iter()
            .filter_map(|p| {
                let name = clean(p.str("name")?, 32);
                let ping = p.num("ping").filter(|n| n.is_finite() && *n >= 1.0 && *n < 10_000.0).map(|n| n as u32);
                (!name.is_empty()).then_some((name, ping))
            })
            .take(256)
            .collect(),
    )
}

/// Who is playing on each of these servers (their players.json), asked in parallel. Remembered 3 seconds, so
/// the list stays live without asking on every redraw; 30 seconds when it did not answer (a closed TCP port
/// would otherwise hold every list for the timeout).
fn server_players(addrs: &[SocketAddr]) -> BTreeMap<SocketAddr, Who> {
    use std::collections::HashMap;
    use std::sync::OnceLock;
    static CACHE: OnceLock<Mutex<HashMap<SocketAddr, (Instant, Option<Who>)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    let fresh = |at: &Instant, w: &Option<Who>| at.elapsed() < Duration::from_secs(if w.is_some() { 3 } else { 30 });
    let todo: Vec<SocketAddr> = {
        let c = cache.lock().unwrap_or_else(|e| e.into_inner());
        addrs.iter().filter(|a| !c.get(*a).is_some_and(|(at, w)| fresh(at, w))).copied().collect()
    };
    let asked: Vec<(SocketAddr, Option<Who>)> = std::thread::scope(|sc| {
        let hs: Vec<_> = todo.iter().map(|a| sc.spawn(move || (*a, http_get(a, "/players.json").and_then(|b| parse_players(&b))))).collect();
        hs.into_iter().filter_map(|h| h.join().ok()).collect()
    });
    let mut c = cache.lock().unwrap_or_else(|e| e.into_inner());
    for (a, w) in asked {
        c.insert(a, (Instant::now(), w));
    }
    addrs.iter().filter_map(|a| c.get(a).and_then(|(_, w)| w.clone()).map(|w| (*a, w))).collect()
}

fn is_this_pc(a: &SocketAddr) -> bool {
    a.ip().is_loopback()
}

/// config.ini's section of the servers added by hand.
const MANUAL: &str = "manual";
/// config.ini's section of the servers played on (address = when, in ms).
const RECENT: &str = "recent";

/// resolve(), remembered for 5 minutes: the masterlist's host names would otherwise wait on DNS every few
/// seconds, for each one.
fn resolve_cached(addr: &str) -> Option<SocketAddr> {
    use std::collections::HashMap;
    use std::sync::OnceLock;
    if let Ok(sa) = addr.parse::<SocketAddr>() {
        return Some(sa).filter(|s| s.is_ipv4());
    }
    static CACHE: OnceLock<Mutex<HashMap<String, (Instant, Option<SocketAddr>)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some((at, sa)) = cache.lock().ok()?.get(addr) {
        if at.elapsed() < Duration::from_secs(300) {
            return *sa;
        }
    }
    let sa = resolve(addr);
    if let Ok(mut c) = cache.lock() {
        c.insert(addr.to_string(), (Instant::now(), sa));
    }
    sa
}

/// An address typed into Add server: host or IP, and the port (DEFAULT_PORT when there is none).
/// Err, for the page, when it is not one (no spaces, nothing config.ini cannot keep in a key).
fn manual_addr(host: &str, port: &str) -> Result<String, String> {
    let host = host.trim();
    let (host, port) = match (host.rsplit_once(':'), port.trim()) {
        // "1.2.3.4:7790" in the host field wins over the port field.
        (Some((h, p)), _) if !h.contains(':') => (h, p.to_string()),
        (_, "") => (host, DEFAULT_PORT.to_string()),
        (_, p) => (host, p.to_string()),
    };
    if host.is_empty() {
        return Err("Type the server's IP or host name.".into());
    }
    if !host.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)) {
        return Err(format!("\"{host}\" is not an IP or host name."));
    }
    match port.parse::<u32>() {
        Ok(p) if (1..=65535).contains(&p) => Ok(format!("{host}:{p}")),
        _ => Err(format!("Port \"{port}\": a whole number from 1 to 65535.")),
    }
}

/// The page's `state`: who we are, whether the game and the client are found, the servers, and the
/// server this window hosts (`hosting`, from Host::hosting_json).
///
/// Each server says where it comes from, for the page's tabs: `public` (on the masterlist), `manual` (added by
/// hand: the address it was added as), `local`/`lan` (this PC / the local network), `fav`, `recent`, and
/// `from`, the first of fav, manual, public, scan (found by asking this PC and the network) and recent.
///
/// The masterlist's servers are only listed (and asked) while the Public tab is open (`public_open`); else
/// only how many there were last time is sent, for the tab.
fn state_json(ctx: &Ctx, hosting: &str, public: &masterlist::Public, public_open: bool) -> String {
    let saved = ctx.cfg.pairs("servers");
    // Added by hand (Add server): address = name, the name may be empty.
    let manual = ctx.cfg.pairs(MANUAL);
    let recent: Vec<String> = ctx.cfg.pairs(RECENT).into_iter().map(|(k, _)| k).collect();
    let mut known: Vec<SocketAddr> = saved.iter().filter_map(|(_, v)| resolve(v)).collect();
    known.extend(manual.iter().filter_map(|(a, _)| resolve(a)));
    known.extend(recent.iter().filter_map(|r| resolve(r)));
    // The masterlist's (host names resolved once every few minutes, not on every list).
    let listed: Vec<(&masterlist::Listed, Option<SocketAddr>)> =
        public.servers.iter().filter(|_| public_open).map(|l| (l, resolve_cached(&l.addr))).collect();
    known.extend(listed.iter().filter_map(|(_, s)| *s));
    let got = probe(&known, Duration::from_millis(700));
    // Over TCP, both at once: info.json (version, resources) of every one that answered, and who is playing
    // on the ones that are not empty.
    let busy: Vec<SocketAddr> = got.iter().filter(|(_, (i, _))| i.players > 0).map(|(a, _)| *a).collect();
    let (infos, playing) = std::thread::scope(|sc| {
        let p = sc.spawn(|| server_players(&busy));
        (server_infos(&got.keys().copied().collect::<Vec<_>>()), p.join().unwrap_or_default())
    });

    struct Row<'a> {
        addr: String,
        label: Option<String>,
        found: Found,
        fav: bool,
        /// The address as it was added by hand, for Remove.
        manual: Option<String>,
        /// The masterlist's entry.
        public: Option<&'a masterlist::Listed>,
        from: &'static str,
    }
    let mut rows: Vec<Row> = Vec::new();
    let mut seen: Vec<SocketAddr> = Vec::new();
    for (label, addr) in &saved {
        let sa = resolve(addr);
        if sa.is_some_and(|s| seen.contains(&s)) {
            continue;
        }
        seen.extend(sa);
        rows.push(Row {
            addr: addr.clone(),
            label: Some(label.clone()),
            found: Found { info: sa.and_then(|s| got.get(&s).cloned()) },
            fav: true,
            manual: None,
            public: None,
            from: "fav",
        });
    }
    for (addr, label) in &manual {
        let sa = resolve(addr);
        // Also a favourite: the same row, marked manual.
        if let Some(r) = rows.iter_mut().find(|r| r.addr == *addr || (sa.is_some() && resolve(&r.addr) == sa)) {
            r.manual = Some(addr.clone());
            continue;
        }
        seen.extend(sa);
        let label = Some(label.clone()).filter(|l| !l.is_empty());
        rows.push(Row {
            addr: addr.clone(),
            label,
            found: Found { info: sa.and_then(|s| got.get(&s).cloned()) },
            fav: false,
            manual: Some(addr.clone()),
            public: None,
            from: "manual",
        });
    }
    for (l, sa) in &listed {
        // Already a favourite or added by hand: the same row, marked public.
        if let Some(r) = rows.iter_mut().find(|r| r.addr.eq_ignore_ascii_case(&l.addr) || (sa.is_some() && resolve_cached(&r.addr) == *sa)) {
            r.public = Some(l);
            continue;
        }
        seen.extend(*sa);
        rows.push(Row {
            addr: l.addr.clone(),
            label: None,
            found: Found { info: sa.and_then(|s| got.get(&s).cloned()) },
            fav: false,
            manual: None,
            public: Some(l),
            from: "public",
        });
    }
    for (sa, r) in &got {
        if seen.contains(sa) {
            continue;
        }
        // A server listening on every address answers on 127.0.0.1 and on the broadcast: keep one.
        if !is_this_pc(sa) && got.iter().any(|(o, x)| is_this_pc(o) && o.port() == sa.port() && x.0.name == r.0.name) {
            continue;
        }
        seen.push(*sa);
        rows.push(Row { addr: sa.to_string(), label: None, found: Found { info: Some(r.clone()) }, fav: false, manual: None, public: None, from: "scan" });
    }
    for addr in &recent {
        let sa = resolve(addr);
        if sa.is_some_and(|s| seen.contains(&s)) || rows.iter().any(|r| r.addr == *addr) {
            continue;
        }
        seen.extend(sa);
        rows.push(Row { addr: addr.clone(), label: None, found: Found::default(), fav: false, manual: None, public: None, from: "recent" });
    }

    let servers: Vec<String> = rows
        .iter()
        .map(|r| {
            let sa = resolve_cached(&r.addr);
            let here = sa.is_some_and(|s| is_this_pc(&s));
            let lan = !here
                && sa.is_some_and(|s| match s.ip() {
                    std::net::IpAddr::V4(ip) => ip.is_private() || ip.is_link_local(),
                    _ => false,
                });
            let place = if here { "this PC" } else if lan { "local network" } else { "internet" };
            let pl = r.public;
            let locked = r.found.info.as_ref().map_or(pl.is_some_and(|l| l.locked), |(i, _)| i.locked);
            let (name, players, slots, ping, desc) = match &r.found.info {
                Some((i, rtt)) => {
                    let d = if i.version != VERSION {
                        format!("This server speaks protocol version {}, this client {VERSION}: update one of them.", i.version)
                    } else if i.spawn.is_some() {
                        "Freeroam: you start at the server's spawn point, with no save game and no police.".to_string()
                    } else {
                        "Freeroam, from where the game puts you.".to_string()
                    };
                    (i.name.clone(), i.players as u32, i.max as u32, rtt.to_string(), d)
                }
                // Not answering: what the masterlist says of it, if it is there.
                None => match pl {
                    Some(l) => (l.name.clone(), 0, l.max, "null".into(), String::new()),
                    None => (r.label.clone().unwrap_or_else(|| r.addr.clone()), 0, 0, "null".into(), String::new()),
                },
            };
            let http = sa.and_then(|s| infos.get(&s));
            // Its own word (info.json) first, else what it told the masterlist.
            let version = http
                .map(|i| i.version.clone())
                .filter(|v| !v.is_empty())
                .or_else(|| pl.map(|l| l.version.clone()).filter(|v| !v.is_empty()))
                .unwrap_or_default();
            let resources = http.map(|i| i.resources.iter().map(|r| jstr(r)).collect::<Vec<_>>().join(",")).unwrap_or_default();
            // Who is playing: only of a server that answered now and is not empty.
            let who = match (&r.found.info, sa.and_then(|s| playing.get(&s))) {
                (Some((i, _)), Some(w)) if i.players > 0 => w
                    .iter()
                    .map(|(n, p)| format!("{{\"name\":{},\"ping\":{}}}", jstr(n), p.map_or("null".to_string(), |p| p.to_string())))
                    .collect::<Vec<_>>()
                    .join(","),
                _ => String::new(),
            };
            let other_version = !version.is_empty() && version != update::current();
            let name = match &r.label {
                Some(l) if r.found.info.is_some() && !l.eq_ignore_ascii_case(&name) => format!("{name} ({l})"),
                _ => name,
            };
            format!(
                "{{\"id\":{a},\"addr\":{a},\"name\":{},\"sub\":{},\"mode\":\"free\",\"players\":{players},\"slots\":{slots},\"ping\":{ping},\
                 \"fav\":{},\"manual\":{},\"recent\":{},\"public\":{},\"from\":\"{}\",\"local\":{here},\"lan\":{lan},\"locked\":{locked},\
                 \"version\":{},\"otherVersion\":{other_version},\"description\":{},\"resources\":[{resources}],\"who\":[{who}]}}",
                jstr(&name),
                jstr(&format!("{} · {place}", r.addr)),
                r.fav,
                r.manual.as_deref().map(jstr).unwrap_or_else(|| "null".into()),
                recent.iter().any(|x| x == &r.addr),
                pl.is_some(),
                r.from,
                jstr(&version),
                jstr(&desc),
                a = jstr(&r.addr),
            )
        })
        .collect();
    // How the masterlist went, for the Public tab's empty state.
    let public_json = format!(
        "{{\"open\":{public_open},\"tried\":{},\"count\":{},\"error\":{}}}",
        public.at.is_some(),
        public.servers.len(),
        public.error.as_deref().map(jstr).unwrap_or_else(|| "null".into())
    );

    let profile = profile_name(ctx);
    let rt = ctx.runtime(None, None);
    let game = match &rt {
        Ok(rt) => match game_exe(ctx, rt, None) {
            Ok(_) => Some(rt.label()),
            Err(_) => Some(format!("{} · game exe not found", rt.label())),
        },
        Err(_) => None,
    };
    // The client in the layer's mods, as Connect will find it.
    let (client, vicehook) = match &rt {
        Ok(rt) => {
            let st = crate::client_state(ctx, rt);
            let word = |i: usize| -> String {
                let (_, w, fixable) = st[i];
                match (w, fixable) {
                    ("other version", _) => "other version, updates on Connect".into(),
                    ("not from this release", _) => "changed, not from this release (Update or restore the zip)".into(),
                    ("missing", true) => "missing, installs on Connect".into(),
                    ("missing", false) => "missing: not beside vimp.exe".into(),
                    (w, _) => w.into(),
                }
            };
            // ViceHook's loader, when the layer needs one, is part of ViceHook's line.
            let vh = if st.len() > 2 { format!("{} · loader {}", word(0), word(2)) } else { word(0) };
            (Some(format!("vimp.asi {}", word(1))), Some(vh))
        }
        Err(_) => (None, None),
    };
    let opt = |o: Option<String>| o.map(|s| jstr(&s)).unwrap_or_else(|| "null".into());
    format!(
        "{{\"profile\":{},\"profiles\":[{}],\"settings\":{},\"host\":{},\"hosting\":{hosting},\"game\":{},\"client\":{},\"vicehook\":{},\"publicList\":{public_json},\"clientVersion\":{},\"setup\":{},\"servers\":[{}]}}",
        jstr(&profile),
        profiles(ctx).iter().map(|p| jstr(p)).collect::<Vec<_>>().join(","),
        settings_json(ctx),
        host_json(ctx),
        opt(game),
        opt(client),
        opt(vicehook),
        jstr(&update::current()),
        needs_setup(ctx, rt.is_ok()),
        servers.join(",")
    )
}

// ---- the hosted server's settings ------------------------------------------------------------------

/// The Host server screen's settings: server.cfg if there is one, else defaults named after the profile.
fn host_cfg(ctx: &Ctx) -> HostCfg {
    let defaults = HostCfg::new(&format!("{}'s server", profile_name(ctx)));
    match std::fs::read_to_string(host_cfg_path()) {
        Ok(text) => HostCfg::parse(&text, defaults),
        Err(_) => defaults,
    }
}

fn host_json(ctx: &Ctx) -> String {
    let c = host_cfg(ctx);
    let path = host_cfg_path();
    let list = |v: &[String]| v.iter().map(|s| jstr(s)).collect::<Vec<_>>().join(",");
    let resdir = c.resources_dir(&path);
    format!(
        "{{\"name\":{},\"port\":{},\"lan\":{},\"max\":{},\"password\":{},\"spawn\":{},\"defaultSpawn\":{},\"resources\":{},\"ensure\":[{}],\
         \"convars\":[{}],\"path\":{},\"saved\":{},\"resdir\":{},\"available\":[{}],\
         \"mappingFolder\":{},\"mappingKit\":{},\"mappingFacades\":{},\
         \"tickHz\":{},\"range\":{},\"advanced\":{{\"tickHz\":[{},{},{}],\"range\":[{},{},{}]}}}}",
        jstr(&c.name),
        c.port,
        c.lan,
        c.max,
        jstr(&c.password),
        jstr(&c.spawn),
        jstr(hostcfg::DEFAULT_SPAWN),
        jstr(&c.resources),
        list(&c.ensure),
        c.convars.iter().map(|(k, v)| format!("[{},{}]", jstr(k), jstr(v))).collect::<Vec<_>>().join(","),
        jstr(&path.display().to_string()),
        path.is_file(),
        jstr(&resdir.display().to_string()),
        list(&hostcfg::available(&resdir)),
        jstr(&c.mapping),
        jstr(&ctx.get("host_mapping_kit").unwrap_or_default()),
        c.mapping_facades,
        c.tick_hz,
        c.range,
        MIN_TICK_HZ,
        DEFAULT_TICK_HZ,
        MAX_TICK_HZ,
        MIN_RANGE,
        DEFAULT_RANGE,
        MAX_RANGE,
    )
}

/// The Host server screen's fields, from the page: ensure and convars come as lines ("name", "key=value").
fn host_cfg_from(msg: &str, base: HostCfg) -> (HostCfg, Vec<String>) {
    let mut bad = Vec::new();
    let mut c = base;
    let f = |k: &str| field(msg, k).unwrap_or_default();
    c.name = f("name").trim().to_string();
    match f("port").trim().parse::<u32>() {
        Ok(p) if (1..=65535).contains(&p) => c.port = p as u16,
        _ => bad.push("Port: 1 to 65535".to_string()),
    }
    match f("max").trim().parse::<u32>() {
        Ok(m) => c.max = m,
        Err(_) => bad.push(format!("Max players: 1 to {}", hostcfg::MAX_PLAYERS)),
    }
    c.lan = f("lan") == "true";
    // Advanced; an older page does not send them.
    if let Some(h) = field(msg, "tickHz") {
        match h.trim().parse::<u16>() {
            Ok(h) => c.tick_hz = h,
            Err(_) => bad.push(format!("Tick rate: {MIN_TICK_HZ} to {MAX_TICK_HZ} Hz")),
        }
    }
    if let Some(r) = field(msg, "range") {
        match r.trim().parse::<u32>() {
            Ok(r) => c.range = r,
            Err(_) => bad.push(format!("Range: {MIN_RANGE} to {MAX_RANGE} m")),
        }
    }
    c.password = f("password");
    c.spawn = f("spawn").trim().to_string();
    c.resources = f("resources").trim().to_string();
    if let Some(folder) = field(msg, "mappingFolder") {
        c.mapping = folder.trim().to_string();
        c.mapping_facades = f("mappingFacades") == "true";
    }
    c.ensure = Vec::new();
    for r in f("ensure").lines().map(str::trim).filter(|r| !r.is_empty()) {
        if !c.ensure.iter().any(|x| x == r) {
            c.ensure.push(r.to_string());
        }
    }
    c.convars = f("convars")
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| match l.split_once('=') {
            Some((k, v)) => (k.trim().to_string(), v.trim().to_string()),
            None => (l.trim().to_string(), String::new()),
        })
        .collect();
    for e in c.check() {
        if !bad.contains(&e) {
            bad.push(e);
        }
    }
    (c, bad)
}

// ---- settings and profiles ------------------------------------------------------------------------

/// The keys of config.ini the Settings screen edits. The graphics ones are passed to `vimp play`.
const SETTINGS: [&str; 12] =
    ["name", "larp", "runtime", "game", "resolution", "upscaler", "quality", "fg", "controls", "skip_intro", "auto_update", "update_channel"];
const PLAY_OPTIONS: [(&str, &str); 5] =
    [("resolution", "--resolution"), ("upscaler", "--upscaler"), ("quality", "--quality"), ("fg", "--fg"), ("controls", "--controls")];

fn settings_json(ctx: &Ctx) -> String {
    let mut fields: Vec<String> = SETTINGS.iter().map(|k| format!("{}:{}", jstr(k), jstr(&ctx.get(k).unwrap_or_default()))).collect();
    // The in-game ones, from the client's vimp.ini; null when there is no larp folder yet.
    match game_ini(ctx) {
        Some(path) => {
            let ini = Ini::load(&path);
            let g: Vec<String> = GAME_SETTINGS.iter().map(|(k, d)| format!("{}:{}", jstr(k), jstr(&ini.get("vimp", k).unwrap_or_else(|| d.to_string())))).collect();
            fields.push(format!("\"ingame\":{{{}}}", g.join(",")));
        }
        None => fields.push("\"ingame\":null".into()),
    }
    format!("{{{}}}", fields.join(","))
}

/// The client's settings the in-game menu (F2) has too, with the client's defaults. The launcher writes them
/// to larp\mods\vimp.ini, and a running game picks the change up within a second.
const GAME_SETTINGS: [(&str, &str); 13] = [
    ("debug", "0"),
    ("tags", "1"),
    ("tag_range", "150"),
    ("players_list", "1"),
    ("notices", "1"),
    ("chat", "1"),
    ("ui_scale", "1"),
    ("voice", "1"),
    ("voice_mode", "ptt"),
    ("voice_volume", "1"),
    ("mic_gain", "1"),
    ("voice_input_device", ""),
    ("voice_output_device", ""),
];

/// The client's vimp.ini: in the mods folder of the game layer the launcher plays with.
fn game_ini(ctx: &Ctx) -> Option<std::path::PathBuf> {
    ctx.runtime(None, None).ok().map(|rt| rt.mods.join("vimp.ini"))
}

/// Checks one in-game setting; the value as it goes in vimp.ini.
fn check_game_setting(key: &str, value: &str) -> Result<String, String> {
    let v = value.trim();
    let range = |lo: f32, hi: f32| match v.parse::<f32>() {
        Ok(x) if (lo..=hi).contains(&x) => Ok(v.to_string()),
        _ => Err(format!("{key}: {v} is not a number from {lo} to {hi}")),
    };
    match key {
        "debug" | "tags" | "players_list" | "notices" | "chat" | "voice" if v == "0" || v == "1" => Ok(v.to_string()),
        "debug" | "tags" | "players_list" | "notices" | "chat" | "voice" => Err(format!("{key}: {v} is not 0 or 1")),
        "voice_mode" if v == "ptt" || v == "open" => Ok(v.to_string()),
        "voice_mode" => Err(format!("voice_mode: {v} is not ptt or open")),
        "tag_range" => range(10.0, 2000.0),
        "ui_scale" => range(0.5, 3.0),
        "voice_volume" => range(0.0, 2.0),
        "mic_gain" => range(0.0, 4.0),
        // Windows' endpoint ids ("{0.0.1.00000000}.{guid}"); "" is the default device.
        "voice_input_device" | "voice_output_device" if v.len() <= 300 && !v.chars().any(|c| c.is_control() || c == '[' || c == ']') => Ok(v.to_string()),
        "voice_input_device" | "voice_output_device" => Err(format!("{key}: not a device id")),
        _ => Err(format!("unknown setting {key}")),
    }
}

/// The profiles: the names in [profiles], with the one in use first if it is not there.
fn profiles(ctx: &Ctx) -> Vec<String> {
    let mut list: Vec<String> = ctx.cfg.pairs("profiles").into_iter().map(|(k, _)| k).collect();
    let me = profile_name(ctx);
    if !list.iter().any(|p| p == &me) {
        list.insert(0, me);
    }
    list
}

fn clean_name(s: &str) -> String {
    s.chars().filter(|c| !c.is_control() && !"=[];#\"".contains(*c)).collect::<String>().trim().chars().take(24).collect()
}

/// Checks one setting from the page; Ok(None) means "use the default" (the key is removed).
fn check_setting(key: &str, value: &str) -> Result<Option<String>, String> {
    let v = value.trim();
    if v.is_empty() {
        return Ok(None);
    }
    let one_of = |opts: &[&str]| if opts.contains(&v) { Ok(Some(v.to_string())) } else { Err(format!("{key}: {v} is not one of {}", opts.join(", "))) };
    match key {
        "name" => Ok(Some(clean_name(v)).filter(|n| !n.is_empty())),
        "larp" if crate::is_layer(std::path::Path::new(v)) => Ok(Some(v.to_string())),
        "larp" => Err(format!("{v} is not a game folder VI:MP knows (bin\\larp.exe, vodka.exe, bin\\darner.exe or victory.exe)")),
        "runtime" => crate::Family::parse(v).map(|f| f.map(|f| f.word().to_string())),
        "game" if std::path::Path::new(v).is_file() => Ok(Some(v.to_string())),
        "game" => Err(format!("{v} is not a file")),
        "resolution" => match v.split_once('x') {
            Some((w, h)) if w.parse::<u32>().is_ok() && h.parse::<u32>().is_ok() => Ok(Some(v.to_string())),
            _ => Err(format!("resolution: {v} is not WIDTHxHEIGHT")),
        },
        "upscaler" => one_of(&["off", "dlss", "fsr", "dittosr"]),
        "quality" => one_of(&["native", "quality", "balanced", "performance", "ultra-performance"]),
        "fg" => one_of(&["off", "2x", "3x", "4x"]),
        "controls" => one_of(&["mnk", "pad"]),
        // on (skip the startup movies) is the default: no key. `vimp play` reads it from config.ini.
        "skip_intro" if v == "on" => Ok(None),
        "skip_intro" => one_of(&["off"]),
        // auto is the default: no key.
        "auto_update" if v == "auto" => Ok(None),
        "auto_update" => one_of(&["notify", "off"]),
        // stable is the default: no key.
        "update_channel" if v == "stable" => Ok(None),
        "update_channel" => one_of(&["beta"]),
        _ => Err(format!("unknown setting {key}")),
    }
}

fn profile_name(ctx: &Ctx) -> String {
    ctx.get("name").or_else(|| std::env::var("USERNAME").ok()).unwrap_or_else(|| "Player".into())
}

// ---- quick setup (the first-run wizard) ----------------------------------------------------------
//
// The page walks a new player through what Connect needs, one step at a time: which build ("port") they play
// with, its folder, the game and their name. Each step is checked here while they go (`setup_check`, nothing is
// saved), and saved at the end with the Settings screen's own `settings` message plus `setup: done`.

/// Whether the window opens the quick setup by itself: it was never finished or skipped, and VI:MP has no game
/// layer to play with yet (a player who set the folder before this screen existed never sees it).
fn needs_setup(ctx: &Ctx, have_layer: bool) -> bool {
    ctx.get("setup").is_none() && !have_layer
}

/// A build's name for people.
fn family_name(f: crate::runtime::Family) -> &'static str {
    use crate::runtime::Family;
    match f {
        Family::Larp => "larp",
        Family::Victory => "VIctory",
        Family::Darner => "Darner",
        Family::Custom => "a custom layer",
    }
}

/// One check for the page: whether it is fine, a line for people, and more fields (each already JSON).
fn check_json(ok: bool, text: &str, more: &[(&str, String)]) -> String {
    let mut s = format!("{{\"ok\":{ok},\"text\":{}", jstr(text));
    for (k, v) in more {
        s.push_str(&format!(",{}:{v}", jstr(k)));
    }
    s.push('}');
    s
}

/// The checks of what the quick setup has so far: `runtime` (the build, empty for "find it"), `larp` (its folder
/// or program), `game` (empty: the one the build knows) and `name`. `seq` comes back, so the page can drop an
/// answer to something it has typed over since.
fn setup_check_json(ctx: &Ctx, msg: &str) -> String {
    use crate::runtime::{detect, Family, Runtime};
    let f = |k: &str| field(msg, k).unwrap_or_default().trim().trim_matches('"').to_string();
    let (larp, game, name) = (f("larp"), f("game"), f("name"));
    let path = Path::new(&larp);
    let layer: Result<Runtime, (String, Option<Family>)> = match Family::parse(&f("runtime")) {
        Err(e) => Err((e, None)),
        Ok(Some(Family::Custom)) => Err(("A custom layer is set in config.ini (runtime_command and runtime_mods), not here.".into(), None)),
        Ok(_) if larp.is_empty() => Err(("No folder yet.".into(), None)),
        Ok(_) if !path.exists() => Err((format!("{larp} does not exist."), None)),
        Ok(want) => Runtime::open(path, want, None, None).map_err(|e| match (want, detect(path, None)) {
            // The folder holds another build: say which, so the page can offer to switch to it.
            (Some(w), Ok((other, _, _))) => (format!("This is a {} folder, not {}.", family_name(other), family_name(w)), Some(other)),
            _ => (e, None),
        }),
    };
    let layer_json = match &layer {
        Ok(rt) => check_json(
            true,
            &format!("{} found: {}", family_name(rt.family), rt.exe.display()),
            &[
                ("family", jstr(rt.family.word())),
                ("label", jstr(&rt.label())),
                ("root", jstr(&rt.root.display().to_string())),
                ("mods", jstr(&rt.mods.display().to_string())),
            ],
        ),
        Err((e, other)) => check_json(false, e, &[("other", other.map(|o| jstr(o.word())).unwrap_or_else(|| "null".into()))]),
    };

    let first = "Pick the game folder first.";
    let game_json = match &layer {
        Err(_) => check_json(false, first, &[]),
        Ok(_) if !game.is_empty() && !Path::new(&game).is_file() => check_json(false, &format!("{game} is not a file."), &[]),
        Ok(_) if !game.is_empty() => {
            let named = Path::new(&game).file_name().is_some_and(|n| n.eq_ignore_ascii_case("game_scarlett_master.exe"));
            let text = if named {
                "game_scarlett_master.exe picked."
            } else {
                "Picked, but it is not game_scarlett_master.exe: VI:MP is made for that one (1.0.2.1)."
            };
            check_json(true, text, &[("path", jstr(&game)), ("auto", "false".into()), ("warn", (!named).to_string())])
        }
        Ok(rt) => match rt.known_game().or_else(|| std::env::var_os("VIMP_GAME").map(PathBuf::from).filter(|p| p.is_file())) {
            Some(p) => check_json(
                true,
                &format!("Found by itself: {}", p.display()),
                &[("path", jstr(&p.display().to_string())), ("auto", "true".into())],
            ),
            None => check_json(false, &format!("{} does not say where the game is: pick game_scarlett_master.exe.", family_name(rt.family)), &[]),
        },
    };

    let client_json = match &layer {
        Err(_) => check_json(false, first, &[]),
        Ok(rt) => {
            let st = crate::client_state(ctx, rt);
            let names = st.iter().map(|(n, _, _)| *n).collect::<Vec<_>>().join(", ");
            let broken: Vec<String> = st.iter().filter(|(_, _, fix)| !fix).map(|(n, w, _)| format!("{n}: {w}")).collect();
            if !broken.is_empty() {
                check_json(false, &format!("{}. Unzip VI:MP again and keep its files together.", broken.join("; ")), &[])
            } else if st.iter().all(|(_, w, _)| *w == "ready") {
                check_json(true, &format!("{names}: already in {}.", rt.mods.display()), &[])
            } else {
                check_json(true, &format!("{names}: VI:MP puts them in {} when you connect.", rt.mods.display()), &[])
            }
        }
    };

    let clean = clean_name(&name);
    let name_json = if clean.is_empty() {
        check_json(false, "Type a name: up to 24 letters and numbers.", &[])
    } else if clean != name {
        check_json(true, &format!("Saved as {clean}: no = [ ] ; # or quotes, up to 24."), &[("value", jstr(&clean))])
    } else {
        check_json(true, &format!("The others see {clean} over your head and in the player list."), &[("value", jstr(&clean))])
    };

    let seq = field(msg, "seq").and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    format!("{{\"seq\":{seq},\"layer\":{layer_json},\"game\":{game_json},\"client\":{client_json},\"name\":{name_json}}}")
}

#[link(name = "kernel32")]
extern "system" {
    fn GetLogicalDrives() -> u32;
    fn GetDriveTypeW(root: *const u16) -> u32;
}

/// Game layers already on this PC, for the quick setup to offer: folders named like one (larp, VODKA, VIctory,
/// Raptor, Darner) at the top of each local disk and in its Games folder, and on the desktop, in Downloads and in
/// Documents. Local disks only: a network drive that is gone would hang the look.
fn find_layers() -> Vec<crate::runtime::Runtime> {
    const WORDS: [&str; 5] = ["larp", "vodka", "victory", "raptor", "darner"];
    const DRIVE_FIXED: u32 = 3;
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mask = unsafe { GetLogicalDrives() };
    for (i, letter) in (b'A'..=b'Z').enumerate() {
        let root = format!("{}:\\", letter as char);
        let wide: Vec<u16> = root.encode_utf16().chain(std::iter::once(0)).collect();
        if mask & (1 << i) != 0 && unsafe { GetDriveTypeW(wide.as_ptr()) } == DRIVE_FIXED {
            let root = PathBuf::from(root);
            dirs.extend([root.clone(), root.join("Games"), root.join("Juegos")]);
        }
    }
    if let Some(home) = std::env::var_os("USERPROFILE").map(PathBuf::from) {
        dirs.extend(["Desktop", "Downloads", "Documents", "Games"].map(|d| home.join(d)));
    }
    let mut found: Vec<crate::runtime::Runtime> = Vec::new();
    let mut add = |p: &Path| {
        if let Ok(rt) = crate::runtime::Runtime::open(p, None, None, None) {
            if !found.iter().any(|f| f.root == rt.root) {
                found.push(rt);
            }
        }
    };
    if let Some(p) = std::env::var_os("VIMP_LARP") {
        add(Path::new(&p));
    }
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            let n = e.file_name().to_string_lossy().to_ascii_lowercase();
            if WORDS.iter().any(|w| n.contains(w)) && e.path().is_dir() {
                add(&e.path());
            }
        }
    }
    found.truncate(6);
    found
}

// ---- messages from the page ---------------------------------------------------------------------

/// One field of a flat JSON object from the page: a string (unescaped), or a bare value (true, 12...).
fn field(json: &str, key: &str) -> Option<String> {
    let k = format!("\"{key}\"");
    // The key, not the same word as a value ({"runtime":"larp","larp":"C:\\L"}): the first one a colon follows.
    let rest = json.match_indices(&k).find_map(|(at, _)| json[at + k.len()..].trim_start().strip_prefix(':'))?.trim_start();
    if let Some(s) = rest.strip_prefix('"') {
        let mut out = String::new();
        let mut chars = s.chars();
        while let Some(c) = chars.next() {
            match c {
                '"' => return Some(out),
                '\\' => match chars.next()? {
                    'n' => out.push('\n'),
                    't' => out.push('\t'),
                    'u' => {
                        let hex: String = chars.by_ref().take(4).collect();
                        out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?).unwrap_or('?'));
                    }
                    c => out.push(c),
                },
                c => out.push(c),
            }
        }
        None
    } else {
        Some(rest.split(|c| c == ',' || c == '}').next()?.trim().to_string())
    }
}

enum UserEvent {
    Eval(String),
    Win(String),
}

/// The vimp-server this window started.
struct Hosted {
    child: Child,
    name: String,
    addr: String,
    log: PathBuf,
    started: Instant,
    /// How it ended, once it has.
    exit: Option<String>,
}

struct Host {
    proxy: EventLoopProxy<UserEvent>,
    refresh: Sender<()>,
    hosted: Mutex<Option<Hosted>>,
    /// The microphone, while Settings tests it.
    mic: Mutex<Option<crate::audio::MicTest>>,
    /// The page's `update` (JSON), sent again when the page (re)loads.
    update: Mutex<String>,
    /// The newer release the last check found.
    release: Mutex<Option<Release>>,
    updating: AtomicBool,
    /// GitHub's releases that can be picked (Settings > Updates > Version to play), and when they came.
    versions: Mutex<Option<(Instant, Vec<Release>)>>,
    /// The masterlist, as last fetched (Servers > Public).
    public: Mutex<masterlist::Public>,
    public_busy: AtomicBool,
    /// The page shows Servers > Public: only then is the masterlist fetched and its servers asked.
    public_open: AtomicBool,
    /// Read handles on client files beside vimp.exe (see client_digest::hold_client_files).
    client_hold: Mutex<Option<crate::client_digest::ClientHold>>,
}

impl Host {
    fn release_client_hold(&self) {
        *self.client_hold.lock().unwrap() = None;
    }

    fn acquire_client_hold(&self) {
        let mut g = self.client_hold.lock().unwrap();
        if g.is_none() {
            *g = Some(crate::client_digest::hold_client_files(&exe_dir()));
        }
    }

    fn eval(&self, js: String) {
        let _ = self.proxy.send_event(UserEvent::Eval(js));
    }

    fn notice(&self, kind: &str, text: &str) {
        self.eval(format!("window.vimp.notice&&window.vimp.notice({{kind:{},text:{}}})", jstr(kind), jstr(text)));
    }

    fn join_progress(&self, step: &str, sub: &str, progress: f64, log: &[String]) {
        let lines: String = log.iter().map(|l| jstr(l).to_string()).collect::<Vec<_>>().join(",");
        let log_js = if lines.is_empty() { "[]".into() } else { format!("[{lines}]") };
        self.eval(format!(
            "window.vimp.join&&window.vimp.join({{active:true,step:{},sub:{},progress:{progress:.3},log:{log_js}}})",
            jstr(step),
            jstr(sub),
        ));
    }

    fn on_message(self: &Arc<Self>, msg: &str) {
        let cmd = field(msg, "cmd").unwrap_or_default();
        match cmd.as_str() {
            "ready" => {
                let _ = self.refresh.send(());
                let u = self.update.lock().unwrap().clone();
                if !u.is_empty() {
                    self.eval(format!("window.vimp.update&&window.vimp.update({u})"));
                }
            }
            "update_check" => {
                let me = self.clone();
                std::thread::spawn(move || me.check_update(true));
            }
            "update_install" => {
                let me = self.clone();
                std::thread::spawn(move || me.install_update());
            }
            "update_restart" => {
                let me = self.clone();
                std::thread::spawn(move || me.restart());
            }
            "versions" => {
                let me = self.clone();
                let force = field(msg, "force").as_deref() == Some("true");
                std::thread::spawn(move || me.send_versions(force));
            }
            "version_use" => {
                let Some(to) = field(msg, "to") else { return };
                let me = self.clone();
                std::thread::spawn(move || me.switch_version(&to));
            }
            "play" | "direct" => {
                let Some(addr) = field(msg, if cmd == "play" { "id" } else { "addr" }) else { return };
                let addr = addr.trim().to_string();
                if resolve(&addr).is_none() {
                    return self.notice("bad", &format!("{addr} is not an address (IP or name, and :port)"));
                }
                let addr = if addr.contains(':') { addr } else { format!("{addr}:{DEFAULT_PORT}") };
                let label = field(msg, "serverName").filter(|s| !s.is_empty());
                self.play(addr, field(msg, "password").filter(|p| !p.is_empty()), label);
            }
            "fav" => {
                let (Some(id), on) = (field(msg, "id"), field(msg, "on").as_deref() == Some("true")) else { return };
                let mut ctx = Ctx::load();
                if on {
                    let name: String = field(msg, "name").unwrap_or_else(|| id.clone()).chars().filter(|c| *c != '=' && *c != '[' && *c != ']').collect();
                    ctx.cfg.set("servers", name.trim(), &id);
                } else {
                    for (k, _) in ctx.cfg.pairs("servers").into_iter().filter(|(_, v)| v == &id) {
                        ctx.cfg.remove("servers", &k);
                    }
                }
                if let Err(e) = ctx.save() {
                    self.notice("bad", &e);
                }
                let _ = self.refresh.send(());
            }
            "manual" => {
                let mut ctx = Ctx::load();
                if field(msg, "on").as_deref() == Some("false") {
                    let Some(addr) = field(msg, "addr") else { return };
                    if ctx.cfg.remove(MANUAL, &addr) {
                        self.notice("info", &format!("{addr} removed from the list."));
                    }
                } else {
                    let addr = match manual_addr(&field(msg, "host").unwrap_or_default(), &field(msg, "port").unwrap_or_default()) {
                        Ok(a) => a,
                        Err(e) => return self.notice("bad", &e),
                    };
                    if resolve(&addr).is_none() {
                        return self.notice("bad", &format!("Cannot find {addr}: check the name, or use the IP."));
                    }
                    let name: String =
                        field(msg, "name").unwrap_or_default().chars().filter(|c| !"=[]\r\n".contains(*c)).collect::<String>().trim().to_string();
                    ctx.cfg.set(MANUAL, &addr, &name);
                    self.notice("ok", &format!("{addr} added. It stays in the list until you remove it."));
                }
                if let Err(e) = ctx.save() {
                    self.notice("bad", &e);
                }
                let _ = self.refresh.send(());
            }
            "open" => {
                let Some(url) = field(msg, "link").as_deref().and_then(link_url) else { return };
                if !open_url(url) {
                    self.notice("bad", &format!("Could not open {url}"));
                }
            }
            "copy" => {
                if let Some(t) = field(msg, "text") {
                    if clipboard(&t) {
                        self.notice("ok", &format!("{t} copied"));
                    }
                }
            }
            "host_save" => {
                let me = self.clone();
                let msg = msg.to_string();
                std::thread::spawn(move || me.host_save(&msg));
            }
            "audio_devices" => {
                let me = self.clone();
                std::thread::spawn(move || {
                    let list = |input: bool| {
                        crate::audio::devices(input)
                            .iter()
                            .map(|d| format!("{{\"id\":{},\"name\":{},\"default\":{}}}", jstr(&d.id), jstr(&d.name), d.default))
                            .collect::<Vec<_>>()
                            .join(",")
                    };
                    me.eval(format!("window.vimp.audio&&window.vimp.audio({{inputs:[{}],outputs:[{}]}})", list(true), list(false)));
                });
            }
            "mic_test" => {
                // A new one replaces the old one (another device, hearing yourself on or off).
                let mut mic = self.mic.lock().unwrap();
                *mic = None;
                if field(msg, "on").as_deref() != Some("true") {
                    return;
                }
                let me = self.clone();
                let last = Mutex::new((Instant::now(), 0f32));
                let level = Box::new(move |rms: f32| {
                    // 25 times a second, the loudest of what came since.
                    let mut l = last.lock().unwrap();
                    l.1 = l.1.max(rms);
                    if l.0.elapsed() >= Duration::from_millis(40) || rms == 0.0 {
                        me.eval(format!("window.vimp.level&&window.vimp.level({:.3})", crate::audio::meter(l.1)));
                        *l = (Instant::now(), 0.0);
                    }
                });
                let gain = field(msg, "gain").and_then(|g| g.parse::<f32>().ok()).filter(|g| (0.0..=4.0).contains(g)).unwrap_or(1.0);
                match crate::audio::MicTest::start(
                    &field(msg, "input").unwrap_or_default(),
                    &field(msg, "output").unwrap_or_default(),
                    field(msg, "monitor").as_deref() == Some("true"),
                    gain,
                    level,
                ) {
                    Ok(t) => *mic = Some(t),
                    Err(e) => {
                        drop(mic);
                        self.notice("bad", &e);
                        self.eval("window.vimp.level&&window.vimp.level(-1)".into());
                    }
                }
            }
            "sound_test" => {
                let me = self.clone();
                let out = field(msg, "output").unwrap_or_default();
                std::thread::spawn(move || {
                    if let Err(e) = crate::audio::play_test(&out) {
                        me.notice("bad", &e);
                    }
                });
            }
            "host_stop" => {
                if self.stop_hosted() {
                    self.notice("info", "The server stopped.");
                }
                let _ = self.refresh.send(());
            }
            "settings" => {
                let mut ctx = Ctx::load();
                let channel_was = update::channel(ctx.get("update_channel"));
                let mut bad = Vec::new();
                for k in SETTINGS {
                    let Some(v) = field(msg, k) else { continue };
                    match check_setting(k, &v) {
                        Ok(Some(v)) => ctx.cfg.set("vimp", k, &v),
                        Ok(None) => {
                            ctx.cfg.remove("vimp", k);
                        }
                        Err(e) => bad.push(e),
                    }
                }
                if let Some(n) = ctx.get("name") {
                    ctx.cfg.set("profiles", &n, "");
                }
                // The in-game settings go to the client's vimp.ini, where a running game reads them.
                let mut game_saved = Ok(());
                if let Some(path) = game_ini(&ctx) {
                    let mut ini = Ini::load(&path);
                    let mut changed = false;
                    for (k, _) in GAME_SETTINGS {
                        let Some(v) = field(msg, k) else { continue };
                        match check_game_setting(k, &v) {
                            Ok(v) if ini.get("vimp", k).unwrap_or_default() != v => {
                                ini.set("vimp", k, &v);
                                changed = true;
                            }
                            Ok(_) => {}
                            Err(e) => bad.push(e),
                        }
                    }
                    if changed {
                        game_saved = ini.save(&path).map_err(|e| format!("cannot write {}: {e}", path.display()));
                    }
                }
                if let Err(e) = game_saved {
                    bad.push(e);
                }
                // The quick setup's Save: done, unless something in it did not pass.
                let setup = field(msg, "setup").as_deref() == Some("done");
                if setup && bad.is_empty() {
                    ctx.cfg.set("vimp", "setup", "done");
                }
                match ctx.save() {
                    Err(e) => self.notice("bad", &e),
                    Ok(()) if bad.is_empty() && setup => self.notice("ok", "All set. Pick a server and press Connect."),
                    Ok(()) if bad.is_empty() => self.notice("ok", "Settings saved."),
                    Ok(()) => self.notice("bad", &format!("Saved the rest. {}", bad.join(". "))),
                }
                // Another channel: look again there (stable and beta can have different latest releases).
                if update::channel(Ctx::load().get("update_channel")) != channel_was {
                    let me = self.clone();
                    std::thread::spawn(move || me.check_update(true));
                }
                let _ = self.refresh.send(());
            }
            "profile" => {
                let Some(name) = field(msg, "name").map(|n| clean_name(&n)).filter(|n| !n.is_empty()) else { return };
                let mut ctx = Ctx::load();
                if field(msg, "remove").as_deref() == Some("true") {
                    ctx.cfg.remove("profiles", &name);
                } else {
                    ctx.cfg.set("profiles", &name, "");
                    ctx.cfg.set("vimp", "name", &name);
                }
                if let Err(e) = ctx.save() {
                    self.notice("bad", &e);
                }
                let _ = self.refresh.send(());
            }
            // The quick setup: check what it has so far (off this thread: it reads the layer's program and the
            // client's files), look for layers on this PC, or leave it for good (Skip).
            "setup_check" => {
                let (me, msg) = (self.clone(), msg.to_string());
                std::thread::spawn(move || {
                    let json = setup_check_json(&Ctx::load(), &msg);
                    me.eval(format!("window.vimp.setupCheck&&window.vimp.setupCheck({json})"));
                });
            }
            "setup_scan" => {
                let me = self.clone();
                std::thread::spawn(move || {
                    let list: Vec<String> = find_layers()
                        .iter()
                        .map(|rt| {
                            format!(
                                "{{\"family\":{},\"label\":{},\"root\":{},\"exe\":{}}}",
                                jstr(rt.family.word()),
                                jstr(&rt.label()),
                                jstr(&rt.root.display().to_string()),
                                jstr(&rt.exe.display().to_string())
                            )
                        })
                        .collect();
                    me.eval(format!("window.vimp.setupFound&&window.vimp.setupFound([{}])", list.join(",")));
                });
            }
            "setup_done" => {
                let mut ctx = Ctx::load();
                ctx.cfg.set("vimp", "setup", "done");
                if let Err(e) = ctx.save() {
                    self.notice("bad", &e);
                }
                let _ = self.refresh.send(());
            }
            "browse" => {
                let what = field(msg, "what").unwrap_or_default();
                // The quick setup says which build it is looking for: only that program in the list.
                let (filter, title) = match field(msg, "runtime").as_deref() {
                    Some("larp") => ("larp or a fork (larp.exe, vodka.exe)\0larp.exe;vodka.exe\0\0", "Pick larp.exe (in larp's bin folder) or vodka.exe"),
                    Some("victory") => ("VIctory or a fork (victory.exe)\0victory.exe\0\0", "Pick victory.exe (VIctory, or a fork such as Raptor)"),
                    Some("darner") => ("Darner (darner.exe)\0darner.exe\0\0", "Pick darner.exe (in Darner's bin folder)"),
                    _ => (
                        "Game layer (larp, VODKA, VIctory, Darner)\0larp.exe;vodka.exe;victory.exe;darner.exe\0\0",
                        "Pick the game layer's program: larp.exe (larp and its forks), vodka.exe, victory.exe or darner.exe",
                    ),
                };
                let picked = match what.as_str() {
                    "larp" => pick_file(filter, title)
                    .map(|p| crate::runtime::detect(&p, None).map(|(_, root, _)| root).unwrap_or_else(|_| p.parent().map(std::path::Path::to_path_buf).unwrap_or_default())),
                    "game" => pick_file("GTA VI\0game_scarlett_master.exe\0Programs\0*.exe\0\0", "Pick game_scarlett_master.exe"),
                    "resources" => pick_folder("Pick the resources folder (the one with a folder per resource)"),
                    "mapping-folder" => pick_folder("Pick the folder created by Export game"),
                    "mapping-kit" => pick_folder("Pick the folder containing the GTA6 Mapper kit"),
                    _ => None,
                };
                if let Some(p) = picked {
                    self.eval(format!("window.vimp.picked&&window.vimp.picked({{what:{},path:{}}})", jstr(&what), jstr(&p.display().to_string())));
                }
            }
            // { on }: the page opened (or left) Servers > Public.
            "public" => {
                let on = field(msg, "on").as_deref() == Some("true");
                if self.public_open.swap(on, Ordering::SeqCst) != on {
                    if on {
                        self.fetch_public(true);
                    }
                    let _ = self.refresh.send(());
                }
            }
            "refresh" => {
                self.fetch_public(true);
                let _ = self.refresh.send(());
            }
            // Removes every server added by hand (Servers > Added > Remove all).
            "manual_clear" => {
                let mut ctx = Ctx::load();
                let n = ctx.cfg.clear(MANUAL);
                match ctx.save() {
                    Err(e) => self.notice("bad", &e),
                    Ok(()) if n > 0 => self.notice("ok", &format!("Removed {n} server{} you added.", if n == 1 { "" } else { "s" })),
                    Ok(()) => {}
                }
                let _ = self.refresh.send(());
            }
            // { addr }: takes one server out of Recent; { all: true }: all of them.
            "recent_remove" => {
                let mut ctx = Ctx::load();
                let n = if field(msg, "all").as_deref() == Some("true") {
                    ctx.cfg.clear(RECENT)
                } else {
                    field(msg, "addr").map_or(0, |a| ctx.cfg.remove(RECENT, &a) as usize)
                };
                match ctx.save() {
                    Err(e) => self.notice("bad", &e),
                    Ok(()) if n > 0 => self.notice("info", if n == 1 { "Taken out of Recent." } else { "Recent is empty." }),
                    Ok(()) => {}
                }
                let _ = self.refresh.send(());
            }
            "win" => {
                if let Some(w) = field(msg, "what") {
                    let _ = self.proxy.send_event(UserEvent::Win(w));
                }
            }
            _ => {}
        }
    }

    /// The page's `update`: { status, current, latest, beta, page, notes, progress, error, mode, channel, pin }.
    /// beta: the release found is a pre-release. pin: the version picked to stay on (this one), or null.
    /// status: checking, current, available, pinned (a newer one is out, but this version was picked),
    /// downloading, installing, restarting, error, off (auto_update=off) or dev (a build from the repo, which
    /// does not update itself).
    fn set_update(&self, status: &str, extra: &[(&str, String)]) {
        let mut ctx = Ctx::load();
        let pin = crate::pinned(&mut ctx);
        let mut f = vec![
            format!("\"status\":{}", jstr(status)),
            format!("\"current\":{}", jstr(&update::current())),
            format!("\"mode\":{}", jstr(update::mode(ctx.get("auto_update")))),
            format!("\"channel\":{}", jstr(update::channel(ctx.get("update_channel")))),
            format!("\"pin\":{}", pin.as_deref().map(jstr).unwrap_or_else(|| "null".into())),
        ];
        if let Some(r) = self.release.lock().unwrap().as_ref() {
            f.push(format!("\"latest\":{},\"page\":{},\"beta\":{}", jstr(r.tag.trim_start_matches('v')), jstr(&r.page), r.prerelease));
            let notes: String = r.notes.chars().take(1200).collect();
            f.push(format!("\"notes\":{}", jstr(&notes)));
        }
        f.extend(extra.iter().map(|(k, v)| format!("{}:{v}", jstr(k))));
        let json = format!("{{{}}}", f.join(","));
        *self.update.lock().unwrap() = json.clone();
        self.eval(format!("window.vimp.update&&window.vimp.update({json})"));
    }

    /// Asks GitHub for the latest release. On opening (`manual` false) only when auto_update is not off, and
    /// with auto, installs it at once.
    fn check_update(self: &Arc<Self>, manual: bool) {
        if self.updating.load(Ordering::SeqCst) {
            return;
        }
        if update::dev_build(&exe_dir()) {
            self.set_update("dev", &[]);
            if manual {
                self.notice("info", "This vimp.exe was built from the repo, so it does not update itself. Releases do.");
            }
            return;
        }
        // First: a pin left from another version goes, and auto_update gets its mode back.
        let pin = crate::pinned(&mut Ctx::load());
        let mode = update::mode(Ctx::load().get("auto_update"));
        if !manual && mode == "off" {
            return self.set_update("off", &[]);
        }
        self.set_update("checking", &[]);
        let cur = update::current();
        match update::latest(update::channel(Ctx::load().get("update_channel"))) {
            Err(e) => {
                self.set_update("error", &[("error", jstr(&e))]);
                if manual {
                    self.notice("bad", &format!("Cannot check for updates: {e}"));
                }
            }
            // A version picked to stay on: it is said, never installed by itself.
            Ok(rel) if update::newer(&rel.tag, &cur) && pin.is_some() => {
                let tag = rel.tag.clone();
                *self.release.lock().unwrap() = Some(rel);
                self.set_update("pinned", &[]);
                if manual {
                    self.notice(
                        "info",
                        &format!("VI:MP {tag} is out. You stay on {cur}, the version you picked: Settings > Updates > Version to play moves on."),
                    );
                }
            }
            Ok(rel) if update::newer(&rel.tag, &cur) => {
                let tag = rel.tag.clone();
                *self.release.lock().unwrap() = Some(rel);
                self.set_update("available", &[]);
                if !manual && mode == "auto" {
                    self.notice("info", &format!("VI:MP {tag} is out: updating..."));
                    self.install_update();
                }
            }
            Ok(rel) => {
                *self.release.lock().unwrap() = None;
                self.set_update("current", &[]);
                if manual {
                    self.notice("ok", &format!("VI:MP {cur} is the latest ({} on GitHub).", rel.tag));
                }
            }
        }
    }

    /// Downloads and installs the release the check found, then opens the new vimp.exe and closes this one.
    /// After an update: opens the new vimp.exe, which waits for this one to be gone (VIMP_WAIT_PID), and
    /// closes this window. When Windows will not start it, the page shows "updated" with a Restart now
    /// button (`update_restart`) instead.
    fn restart(self: &Arc<Self>) {
        self.set_update("restarting", &[]);
        match relaunch(&exe_dir().join("vimp.exe")) {
            Ok(()) => {
                let _ = self.proxy.send_event(UserEvent::Win("close".into()));
            }
            Err(e) => {
                eprintln!("restart after the update: {e}");
                self.set_update("updated", &[("error", jstr(&e))]);
            }
        }
    }

    fn install_update(self: &Arc<Self>) {
        let Some(rel) = self.release.lock().unwrap().clone() else { return self.check_update(true) };
        // Update now on a version picked to stay on: the newest of the channel, so the pin goes.
        self.install(rel, || {
            let mut ctx = Ctx::load();
            if crate::unpin(&mut ctx) {
                let _ = ctx.save();
            }
        });
    }

    /// GitHub's releases that can be picked: the ones fetched less than 5 minutes ago (GitHub allows 60
    /// questions an hour), unless `force`.
    fn release_list(&self, force: bool) -> Result<Vec<Release>, String> {
        if let Some((at, list)) = self.versions.lock().unwrap().as_ref() {
            if !force && at.elapsed() < Duration::from_secs(300) {
                return Ok(list.clone());
            }
        }
        let list = update::releases()?;
        *self.versions.lock().unwrap() = Some((Instant::now(), list.clone()));
        Ok(list)
    }

    /// The page's `versions`: { current, channel, pin, dev, stable, staging, list: [{ v, beta, date, page }],
    /// error }. stable / staging: the version each would install (null when there is none).
    fn send_versions(&self, force: bool) {
        let mut ctx = Ctx::load();
        let pin = crate::pinned(&mut ctx);
        let head = format!(
            "\"current\":{},\"channel\":{},\"pin\":{},\"dev\":{}",
            jstr(&update::current()),
            jstr(update::channel(ctx.get("update_channel"))),
            pin.as_deref().map(jstr).unwrap_or_else(|| "null".into()),
            update::dev_build(&exe_dir()),
        );
        let v = |r: &Release| jstr(r.tag.trim_start_matches(['v', 'V']));
        let json = match self.release_list(force) {
            Err(e) => format!("{{{head},\"list\":[],\"error\":{}}}", jstr(&e)),
            Ok(list) => {
                let stable = update::pick(&list, &update::Want::Latest("stable")).ok().map(v);
                let staging = update::pick(&list, &update::Want::Latest("beta")).ok().map(v);
                let items: Vec<String> = list
                    .iter()
                    .map(|r| format!("{{\"v\":{},\"beta\":{},\"date\":{},\"page\":{}}}", v(r), r.prerelease, jstr(&r.date), jstr(&r.page)))
                    .collect();
                format!(
                    "{{{head},\"stable\":{},\"staging\":{},\"list\":[{}]}}",
                    stable.unwrap_or_else(|| "null".into()),
                    staging.unwrap_or_else(|| "null".into()),
                    items.join(",")
                )
            }
        };
        self.eval(format!("window.vimp.versions&&window.vimp.versions({json})"));
    }

    /// Settings > Updates > Version to play, and a server's "Play its version": installs the release `to`
    /// names (stable, staging or a version), older than this one or not, and restarts. The settings follow
    /// (`crate::set_pick`) once its files are in place.
    fn switch_version(self: &Arc<Self>, to: &str) {
        if self.updating.load(Ordering::SeqCst) {
            return;
        }
        if update::dev_build(&exe_dir()) {
            return self.notice("info", "This vimp.exe was built from the repo, so it does not switch versions. Releases do.");
        }
        let want = match update::want(to) {
            Ok(w) => w,
            Err(e) => return self.notice("bad", &e),
        };
        let list = match self.release_list(false) {
            Ok(l) => l,
            Err(e) => return self.notice("bad", &format!("Cannot ask GitHub for its versions: {e}")),
        };
        let rel = match update::pick(&list, &want) {
            Ok(r) => r.clone(),
            Err(e) => return self.notice("bad", &e),
        };
        let tag = rel.tag.trim_start_matches(['v', 'V']).to_string();
        let save = move || {
            let mut ctx = Ctx::load();
            crate::set_pick(&mut ctx, &want, &tag);
            if let Err(e) = ctx.save() {
                eprintln!("version pick: {e}");
            }
        };
        if update::compare(&rel.tag, &update::current()) == std::cmp::Ordering::Equal {
            save();
            self.notice("ok", &format!("You have VI:MP {} already.", update::current()));
            *self.release.lock().unwrap() = None;
            self.send_versions(false);
            let _ = self.refresh.send(());
            // The footer and Settings follow the new channel or pin.
            return self.check_update(false);
        }
        self.notice("info", &format!("Switching to VI:MP {}...", rel.tag.trim_start_matches('v')));
        *self.release.lock().unwrap() = Some(rel.clone());
        self.install(rel, save);
    }

    /// Downloads and installs `rel` over these files; `done` runs once they are in place, then VI:MP restarts.
    fn install(self: &Arc<Self>, rel: Release, after: impl FnOnce()) {
        if self.updating.swap(true, Ordering::SeqCst) {
            return;
        }
        self.release_client_hold();
        let dir = exe_dir();
        let last = Mutex::new(Instant::now());
        let result = update::update(
            &rel,
            &dir,
            |step| {
                if step.starts_with("Installing") {
                    self.set_update("installing", &[]);
                }
            },
            |done, total| {
                let mut l = last.lock().unwrap();
                if l.elapsed() >= Duration::from_millis(200) || done == total {
                    *l = Instant::now();
                    let p = if total > 0 { done as f64 / total as f64 } else { 0.0 };
                    self.set_update("downloading", &[("progress", format!("{p:.3}"))]);
                }
            },
        );
        match result {
            // `updating` stays set: this process is the old version now, and must not check or install again.
            Ok(_) => {
                after();
                self.restart()
            }
            Err(e) => {
                self.updating.store(false, Ordering::SeqCst);
                self.acquire_client_hold();
                if update::newer(&rel.tag, &update::current()) {
                    self.set_update("available", &[("error", jstr(&e))]);
                    self.notice("bad", &format!("The update failed: {e}"));
                } else {
                    // Going back failed: this version stays, as it was.
                    *self.release.lock().unwrap() = None;
                    self.set_update("current", &[]);
                    self.notice("bad", &format!("Could not switch to {}: {e}", rel.tag));
                }
            }
        }
    }

    /// Fetches the masterlist in the background, only while the Public tab is open: when `force` (Refresh or
    /// opening the tab, at most every 5 s) or when the last try is a minute old. The list follows when it comes.
    fn fetch_public(self: &Arc<Self>, force: bool) {
        if !self.public_open.load(Ordering::SeqCst) {
            return;
        }
        let age = self.public.lock().ok().and_then(|p| p.at.map(|t| t.elapsed()));
        let due = match age {
            None => true,
            Some(a) => a >= Duration::from_secs(if force { 5 } else { 60 }),
        };
        if !due || self.public_busy.swap(true, Ordering::SeqCst) {
            return;
        }
        let me = self.clone();
        std::thread::spawn(move || {
            let got = masterlist::fetch(&masterlist::url(Ctx::load().get("masterlist")));
            if let Ok(mut p) = me.public.lock() {
                p.at = Some(Instant::now());
                match got {
                    Ok(list) => {
                        p.servers = list;
                        p.error = None;
                    }
                    Err(e) => p.error = Some(e),
                }
            }
            me.public_busy.store(false, Ordering::SeqCst);
            let _ = me.refresh.send(());
        });
    }

    /// On opening: the client is only in the layer's mods while a game VI:MP started runs (`vimp play` puts it
    /// in and its guard takes it out), so nothing is copied here. What a game that is gone left in (vimp.exe
    /// closed early, a crash, a restart) comes out, so a game opened without VI:MP runs without it.
    fn check_client(&self) {
        let lines = crate::mods_cleanup();
        if !lines.is_empty() {
            self.notice("info", &format!("Took out what an earlier game left in the mods: {}.", lines.join("; ")));
        }
    }

    /// `vimp play <addr> --name <profile>`: our own CLI, so the window and the command line start the game
    /// the same way. It returns once the game is on its way.
    fn play(self: &Arc<Self>, addr: String, password: Option<String>, server_label: Option<String>) {
        let me = self.clone();
        std::thread::spawn(move || {
            let mut ctx = Ctx::load();
            ctx.cfg.set(RECENT, &addr, &now_ms().to_string());
            let _ = ctx.save();
            let name = profile_name(&ctx);
            let label = server_label.as_deref().unwrap_or(&addr);
            let mut log = vec![format!("Connecting to {addr}"), format!("Profile: {name}")];
            me.join_progress("Connecting", &format!("Checking {label}…"), 0.06, &log);
            let out = Command::new(std::env::current_exe().unwrap_or_else(|_| exe_dir().join("vimp.exe")))
                .args(["play", &addr, "--name", &name, "--join-progress"])
                .env("VIMP_PASSWORD", password.unwrap_or_default())
                .args(PLAY_OPTIONS.iter().filter_map(|(k, f)| ctx.get(k).map(|v| [f.to_string(), v])).flatten())
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
                .and_then(|mut child| {
                    let mut stderr = child.stderr.take().unwrap();
                    let errors = std::thread::spawn(move || {
                        let mut text = String::new();
                        let _ = stderr.read_to_string(&mut text);
                        text
                    });
                    for line in BufReader::new(child.stdout.take().unwrap()).lines().map_while(Result::ok) {
                        let Some(event) = line.strip_prefix("VIMP_JOIN\t") else { continue };
                        let mut fields = event.splitn(3, '\t');
                        let (Some(percent), Some(step), Some(detail)) = (fields.next(), fields.next(), fields.next()) else { continue };
                        let Ok(percent) = percent.parse::<u8>() else { continue };
                        if !step.starts_with("Downloading") && log.last().is_none_or(|last| last != detail) {
                            log.push(detail.into());
                        }
                        me.join_progress(step, detail, f64::from(percent) / 100.0, &log);
                    }
                    let status = child.wait();
                    let error = errors.join().unwrap_or_default();
                    status.map(|status| (status, error))
                });
            match out {
                Ok((status, _)) if status.success() => {
                    log.push("Game process started".into());
                    me.join_progress("Starting game", "The in-game load screen takes over from here.", 0.96, &log);
                    me.notice("ok", "The game is starting: it takes a minute or two to reach the street.");
                    me.eval("window.vimp.join&&window.vimp.join({active:false})".into());
                }
                Ok((_, err)) => {
                    let err = err.trim().trim_start_matches("vimp: ");
                    me.notice("bad", if err.is_empty() { "vimp play failed" } else { err });
                }
                Err(e) => me.notice("bad", &format!("cannot run vimp play: {e}")),
            }
            let _ = me.refresh.send(());
        });
    }

    fn host_save(&self, msg: &str) {
        let mut ctx = Ctx::load();
        let (mut cfg, bad) = host_cfg_from(msg, host_cfg(&ctx));
        if !bad.is_empty() {
            return self.notice("bad", &format!("Not saved. {}.", bad.join(". ")));
        }
        let path = host_cfg_path();
        let selected = field(msg, "mappingKit");
        let kit = selected.clone().or_else(|| ctx.get("host_mapping_kit")).unwrap_or_default();
        let configured = ctx.get(vimp_proto::mapping::MAP_LOADER.client_key)
            .zip(ctx.get(vimp_proto::mapping::VICE_HOOK.client_key))
            .map(|(loader, vicehook)| hostcfg::MappingKit {
                loader: PathBuf::from(loader),
                vicehook: PathBuf::from(vicehook),
                runtime: ctx.get("mapping_runtime").map(PathBuf::from),
            });
        let dependencies = match cfg.prepare_mapping(&path, kit.trim(), configured) {
            Ok(dependencies) => dependencies,
            Err(e) => {
                self.eval(format!("window.vimp.mappingError&&window.vimp.mappingError({})", jstr(&e)));
                return;
            }
        };
        let changed_kit = selected.as_deref().map(str::trim).filter(|selected| {
            ctx.get("host_mapping_kit").as_deref().unwrap_or_default() != *selected
        });
        if let Some(selected) = changed_kit {
            if selected.is_empty() {
                ctx.cfg.remove("vimp", "host_mapping_kit");
            } else {
                ctx.cfg.set("vimp", "host_mapping_kit", selected);
            }
        }
        let save_local = changed_kit.is_some() || dependencies.is_some();
        if let Some(dependencies) = dependencies {
            ctx.cfg.set("vimp", "mapping_loader", &dependencies.loader.display().to_string());
            ctx.cfg.set("vimp", "mapping_vicehook", &dependencies.vicehook.display().to_string());
            if let Some(runtime) = dependencies.runtime {
                ctx.cfg.set("vimp", "mapping_runtime", &runtime.display().to_string());
            }
        }
        let wrote = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|_| std::fs::write(&path, cfg.to_cfg()))
            .map_err(|e| format!("cannot write {}: {e}", path.display()));
        if let Err(e) = wrote.and_then(|_| if save_local { ctx.save() } else { Ok(()) }) {
            return self.notice("bad", &e);
        }
        if field(msg, "start").as_deref() == Some("true") {
            match self.host_start(&cfg, &path) {
                Ok(t) => self.notice("ok", &t),
                Err(e) => self.notice("bad", &e),
            }
        } else {
            self.notice("ok", &format!("Saved to {}.", path.display()));
        }
        let _ = self.refresh.send(());
    }

    /// Starts vimp-server with the Host server screen's server.cfg (stopping the one we started before).
    /// The server stops when the window closes.
    fn host_start(&self, cfg: &HostCfg, path: &std::path::Path) -> Result<String, String> {
        let server = exe_dir().join("vimp-server.exe");
        if !server.is_file() {
            return Err(format!("{} not found", server.display()));
        }
        self.stop_hosted();
        let ip = if cfg.lan { "0.0.0.0" } else { "127.0.0.1" };
        if UdpSocket::bind((ip, cfg.port)).is_err() {
            return Err(format!("Port {} is in use by another program (another server?). Pick another port.", cfg.port));
        }
        let res = cfg.resources_dir(path);
        if cfg.resources.trim().is_empty() {
            let _ = std::fs::create_dir_all(&res);
        }
        let log = path.with_file_name("server.log");
        let out = std::fs::File::create(&log).map_err(|e| format!("cannot write {}: {e}", log.display()))?;
        let mut c = Command::new(&server);
        c.arg("--cfg").arg(path).stdin(Stdio::null()).creation_flags(CREATE_NO_WINDOW);
        if let Ok(o2) = out.try_clone() {
            c.stdout(out).stderr(o2);
        }
        let mut child = c.spawn().map_err(|e| format!("cannot start vimp-server: {e}"))?;
        // A server that cannot start says so at once.
        std::thread::sleep(Duration::from_millis(400));
        if let Ok(Some(st)) = child.try_wait() {
            let last = log_tail(&log, 1).pop().unwrap_or_default();
            return Err(format!("vimp-server stopped at once ({st}). {last}"));
        }
        let addr = format!("{}:{}", if cfg.lan { "0.0.0.0" } else { "127.0.0.1" }, cfg.port);
        *self.hosted.lock().unwrap() =
            Some(Hosted { child, name: cfg.name.clone(), addr: addr.clone(), log, started: Instant::now(), exit: None });
        Ok(format!("{} is running on {addr}. It stops when you close VI:MP.", cfg.name))
    }

    /// The page's `hosting`: whether our server runs, where, since when, and the end of its log.
    fn hosting_json(&self) -> String {
        let mut g = self.hosted.lock().unwrap();
        let Some(h) = g.as_mut() else { return "null".into() };
        if h.exit.is_none() {
            if let Ok(Some(st)) = h.child.try_wait() {
                h.exit = Some(match st.code() {
                    Some(c) => format!("exited with code {c}"),
                    None => "ended".into(),
                });
            }
        }
        let lines = log_tail(&h.log, 12);
        format!(
            "{{\"running\":{},\"name\":{},\"addr\":{},\"port\":{},\"pid\":{},\"uptime\":{},\"exit\":{},\"logPath\":{},\"log\":[{}]}}",
            h.exit.is_none(),
            jstr(&h.name),
            jstr(&h.addr),
            h.addr.rsplit(':').next().unwrap_or("0"),
            h.child.id(),
            h.started.elapsed().as_secs(),
            h.exit.as_deref().map(jstr).unwrap_or_else(|| "null".into()),
            jstr(&h.log.display().to_string()),
            lines.iter().map(|l| jstr(l)).collect::<Vec<_>>().join(",")
        )
    }
}

/// The last `n` lines of a log.
fn log_tail(path: &std::path::Path, n: usize) -> Vec<String> {
    let text = std::fs::read(path).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(n)..].iter().map(|l| l.to_string()).collect()
}

impl Host {
    /// The server this window started stops with it. True if one was running.
    fn stop_hosted(&self) -> bool {
        let Some(mut h) = self.hosted.lock().unwrap().take() else { return false };
        let running = h.child.try_wait().ok().flatten().is_none();
        let _ = h.child.kill();
        let _ = h.child.wait();
        running
    }
}

// ---- Win32 bits ---------------------------------------------------------------------------------

#[link(name = "kernel32")]
extern "system" {
    fn GetConsoleProcessList(list: *mut u32, count: u32) -> u32;
    fn FreeConsole() -> i32;
    fn SetStdHandle(which: u32, h: *mut core::ffi::c_void) -> i32;
    fn GlobalAlloc(flags: u32, bytes: usize) -> *mut core::ffi::c_void;
    fn GlobalLock(h: *mut core::ffi::c_void) -> *mut core::ffi::c_void;
    fn GlobalUnlock(h: *mut core::ffi::c_void) -> i32;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut core::ffi::c_void;
    fn WaitForSingleObject(h: *mut core::ffi::c_void, ms: u32) -> u32;
    fn CloseHandle(h: *mut core::ffi::c_void) -> i32;
}

/// After an update, the old vimp.exe closes as the new one opens: wait (5 s at most) until it is gone, so
/// the two never share the window's WebView2 folder.
/// Starts the vimp.exe an update put in place, detached from this one. Nothing is inherited: a window
/// opened from Explorer has no console to hand on (see drop_own_console). If Windows refuses that, Explorer
/// opens it instead (without VIMP_WAIT_PID: the new one then finds this one still closing, which is fine).
fn relaunch(exe: &Path) -> Result<(), String> {
    let direct = Command::new(exe)
        .env("VIMP_UPDATED_FROM", update::current())
        .env("VIMP_WAIT_PID", std::process::id().to_string())
        .env_remove("VIMP_FAKE_VERSION")
        .current_dir(exe.parent().unwrap_or(Path::new(".")))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
    let e1 = match direct {
        Ok(_) => return Ok(()),
        Err(e) => e,
    };
    let explorer = std::env::var_os("SystemRoot")
        .map(|r| PathBuf::from(r).join("explorer.exe"))
        .unwrap_or_else(|| PathBuf::from("explorer.exe"));
    match Command::new(explorer).arg(exe).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
        Ok(_) => Ok(()),
        Err(e2) => Err(format!("{e1}; through Explorer: {e2}")),
    }
}

fn wait_for_old(pid: u32) {
    const SYNCHRONIZE: u32 = 0x0010_0000;
    let h = unsafe { OpenProcess(SYNCHRONIZE, 0, pid) };
    if !h.is_null() {
        unsafe {
            WaitForSingleObject(h, 5000);
            CloseHandle(h);
        }
    }
}

#[link(name = "user32")]
extern "system" {
    fn OpenClipboard(owner: *mut core::ffi::c_void) -> i32;
    fn EmptyClipboard() -> i32;
    fn SetClipboardData(format: u32, h: *mut core::ffi::c_void) -> *mut core::ffi::c_void;
    fn CloseClipboard() -> i32;
}

/// Started from Explorer, the console that came with us is ours alone: let it go, so only the window shows.
/// Our standard handles still name that console afterwards; a program started with them inherited fails
/// with "The request is not supported" (os error 50), so they are cleared as well.
fn drop_own_console() {
    let mut ids = [0u32; 4];
    if unsafe { GetConsoleProcessList(ids.as_mut_ptr(), 4) } == 1 {
        unsafe { FreeConsole() };
        // STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE
        for which in [-10i32 as u32, -11i32 as u32, -12i32 as u32] {
            unsafe { SetStdHandle(which, std::ptr::null_mut()) };
        }
    }
}

#[repr(C)]
struct OpenFileName {
    size: u32,
    owner: *mut core::ffi::c_void,
    instance: *mut core::ffi::c_void,
    filter: *const u16,
    custom_filter: *mut u16,
    max_cust_filter: u32,
    filter_index: u32,
    file: *mut u16,
    max_file: u32,
    file_title: *mut u16,
    max_file_title: u32,
    initial_dir: *const u16,
    title: *const u16,
    flags: u32,
    file_offset: u16,
    file_extension: u16,
    def_ext: *const u16,
    cust_data: isize,
    hook: *mut core::ffi::c_void,
    template_name: *const u16,
    reserved_ptr: *mut core::ffi::c_void,
    reserved: u32,
    flags_ex: u32,
}

#[link(name = "comdlg32")]
extern "system" {
    fn GetOpenFileNameW(ofn: *mut OpenFileName) -> i32;
}

/// Windows' Open dialog. `filter` is "label\0pattern\0...\0\0".
fn pick_file(filter: &str, title: &str) -> Option<PathBuf> {
    let filter: Vec<u16> = filter.encode_utf16().collect();
    let title: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let mut file = vec![0u16; 1024];
    let mut ofn = OpenFileName {
        size: std::mem::size_of::<OpenFileName>() as u32,
        owner: std::ptr::null_mut(),
        instance: std::ptr::null_mut(),
        filter: filter.as_ptr(),
        custom_filter: std::ptr::null_mut(),
        max_cust_filter: 0,
        filter_index: 1,
        file: file.as_mut_ptr(),
        max_file: file.len() as u32,
        file_title: std::ptr::null_mut(),
        max_file_title: 0,
        initial_dir: std::ptr::null(),
        title: title.as_ptr(),
        flags: 0x0008_0000 | 0x1000 | 0x0800 | 0x0008, // explorer, file and path must exist, no chdir
        file_offset: 0,
        file_extension: 0,
        def_ext: std::ptr::null(),
        cust_data: 0,
        hook: std::ptr::null_mut(),
        template_name: std::ptr::null(),
        reserved_ptr: std::ptr::null_mut(),
        reserved: 0,
        flags_ex: 0,
    };
    if unsafe { GetOpenFileNameW(&mut ofn) } == 0 {
        return None;
    }
    let end = file.iter().position(|c| *c == 0).unwrap_or(file.len());
    Some(PathBuf::from(String::from_utf16_lossy(&file[..end])))
}

#[repr(C)]
struct BrowseInfo {
    owner: *mut core::ffi::c_void,
    root: *const core::ffi::c_void,
    display_name: *mut u16,
    title: *const u16,
    flags: u32,
    callback: *mut core::ffi::c_void,
    lparam: isize,
    image: i32,
}

#[link(name = "shell32")]
extern "system" {
    fn SHBrowseForFolderW(bi: *mut BrowseInfo) -> *mut core::ffi::c_void;
    fn SHGetPathFromIDListW(pidl: *const core::ffi::c_void, path: *mut u16) -> i32;
    fn ShellExecuteW(
        hwnd: *mut core::ffi::c_void,
        op: *const u16,
        file: *const u16,
        params: *const u16,
        dir: *const u16,
        show: i32,
    ) -> *mut core::ffi::c_void;
}

/// Opens a web address in the default browser.
fn open_url(url: &str) -> bool {
    let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let (op, file) = (wide("open"), wide(url));
    let null = std::ptr::null();
    // SW_SHOWNORMAL; anything above 32 means it worked
    unsafe { ShellExecuteW(std::ptr::null_mut(), op.as_ptr(), file.as_ptr(), null, null, 1) as isize > 32 }
}

#[link(name = "ole32")]
extern "system" {
    fn CoTaskMemFree(p: *mut core::ffi::c_void);
}

/// Windows' folder picker.
fn pick_folder(title: &str) -> Option<PathBuf> {
    let title: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let mut name = vec![0u16; 260];
    let mut bi = BrowseInfo {
        owner: std::ptr::null_mut(),
        root: std::ptr::null(),
        display_name: name.as_mut_ptr(),
        title: title.as_ptr(),
        flags: 0x0001 | 0x0040, // only file system folders, the resizable dialog with "Make new folder"
        callback: std::ptr::null_mut(),
        lparam: 0,
        image: 0,
    };
    let pidl = unsafe { SHBrowseForFolderW(&mut bi) };
    if pidl.is_null() {
        return None;
    }
    let mut path = vec![0u16; 1024];
    let ok = unsafe { SHGetPathFromIDListW(pidl, path.as_mut_ptr()) } != 0;
    unsafe { CoTaskMemFree(pidl) };
    let end = path.iter().position(|c| *c == 0).unwrap_or(0);
    (ok && end > 0).then(|| PathBuf::from(String::from_utf16_lossy(&path[..end])))
}

fn clipboard(text: &str) -> bool {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return false;
        }
        EmptyClipboard();
        let h = GlobalAlloc(0x0002, wide.len() * 2); // GMEM_MOVEABLE
        let ok = !h.is_null() && {
            let p = GlobalLock(h) as *mut u16;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
            }
            GlobalUnlock(h);
            !SetClipboardData(13, h).is_null() // CF_UNICODETEXT
        };
        CloseClipboard();
        ok
    }
}

// ---- the window ---------------------------------------------------------------------------------

pub fn run(from_explorer: bool) -> Result<(), String> {
    if from_explorer {
        drop_own_console();
    }
    if let Some(pid) = std::env::var("VIMP_WAIT_PID").ok().and_then(|p| p.parse().ok()) {
        wait_for_old(pid);
    }
    // Set by the vimp.exe that installed this one; not for the programs we start.
    let updated_from = std::env::var("VIMP_UPDATED_FROM").ok();
    std::env::remove_var("VIMP_UPDATED_FROM");
    std::env::remove_var("VIMP_WAIT_PID");
    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    let window = WindowBuilder::new()
        .with_title("VI:MP")
        .with_decorations(false)
        .with_inner_size(LogicalSize::new(1440.0, 860.0))
        .with_min_inner_size(LogicalSize::new(1100.0, 640.0))
        .with_window_icon(Icon::from_resource(1, None).ok())
        .with_taskbar_icon(Icon::from_resource(1, None).ok())
        .build(&event_loop)
        .map_err(|e| format!("cannot open the window: {e}"))?;

    let (refresh, wake) = channel::<()>();
    let host = Arc::new(Host {
        proxy: proxy.clone(),
        refresh,
        hosted: Mutex::new(None),
        mic: Mutex::new(None),
        update: Mutex::new(String::new()),
        release: Mutex::new(None),
        updating: AtomicBool::new(false),
        versions: Mutex::new(None),
        public: Mutex::new(masterlist::Public::default()),
        public_busy: AtomicBool::new(false),
        public_open: AtomicBool::new(false),
        client_hold: Mutex::new(Some(crate::client_digest::hold_client_files(&exe_dir()))),
    });

    // The server list, every few seconds or when something changed.
    {
        let host = host.clone();
        // VIMP_UI_EVAL: a script run once after the first list, to drive the page in tests.
        let mut test = std::env::var("VIMP_UI_EVAL").ok();
        let mut checked = false;
        let mut updated_from = updated_from;
        std::thread::spawn(move || loop {
            match wake.recv_timeout(Duration::from_secs(4)) {
                Ok(()) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            while wake.try_recv().is_ok() {}
            if !checked {
                checked = true;
                host.check_client();
                if let Some(from) = updated_from.take() {
                    host.notice("ok", &format!("Updated: VI:MP {from} to {}.", update::current()));
                }
                let h = host.clone();
                std::thread::spawn(move || h.check_update(false));
            }
            host.fetch_public(false);
            let ctx = Ctx::load();
            let state = {
                let public = host.public.lock().unwrap_or_else(|e| e.into_inner());
                state_json(&ctx, &host.hosting_json(), &public, host.public_open.load(Ordering::SeqCst))
            };
            host.eval(format!("window.vimp&&window.vimp.state({state})"));
            if let Some(js) = test.take() {
                host.eval(js);
            }
        });
    }

    let data = std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("ViMP").join("webview"));
    let mut web = WebContext::new(data);
    let ipc_host = host.clone();
    let webview = WebViewBuilder::new_with_web_context(&mut web)
        .with_background_color((11, 9, 20, 255))
        .with_custom_protocol("vimp".into(), |_id, req| serve(req))
        .with_ipc_handler(move |req: Request<String>| ipc_host.on_message(req.body()))
        .with_devtools(std::env::var_os("VIMP_UI_DEVTOOLS").is_some())
        .with_url("http://vimp.localhost/launcher/index.html")
        .build(&window)
        .map_err(|e| format!("cannot start WebView2 (is the WebView2 runtime installed?): {e}"))?;

    event_loop.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(UserEvent::Eval(js)) => {
                let _ = webview.evaluate_script(&js);
            }
            Event::UserEvent(UserEvent::Win(w)) => match w.as_str() {
                "min" => window.set_minimized(true),
                "max" => window.set_maximized(!window.is_maximized()),
                "drag" => {
                    let _ = window.drag_window();
                }
                "close" => {
                    let _ = host.stop_hosted();
                    *flow = ControlFlow::Exit;
                }
                _ => {}
            },
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                let _ = host.stop_hosted();
                *flow = ControlFlow::Exit;
            }
            _ => {}
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_of_page_messages() {
        let m = r#"{"cmd":"fav","id":"127.0.0.1:7788","on":true,"name":"Lu\"cia's á"}"#;
        assert_eq!(field(m, "cmd").as_deref(), Some("fav"));
        assert_eq!(field(m, "id").as_deref(), Some("127.0.0.1:7788"));
        assert_eq!(field(m, "on").as_deref(), Some("true"));
        assert_eq!(field(m, "name").as_deref(), Some("Lu\"cia's á"));
        assert_eq!(field(m, "addr"), None);
    }

    #[test]
    fn server_http_documents() {
        let i = parse_info(r#"{"enhancedHostSupport":false,"resources":["vimp-trainer","",7,"he\u0001llo"],"server":"VI:MP 0.2.8-beta.6","vars":{"sv_maxClients":"32"},"version":0}"#);
        assert_eq!(i, HttpInfo { version: "0.2.8-beta.6".into(), resources: vec!["vimp-trainer".into(), "hello".into()] });
        // FXServer: its resources, no VI:MP version.
        assert_eq!(parse_info(r#"{"resources":["chat"],"server":"FXServer-master"}"#).version, "");
        assert_eq!(parse_info("not json"), HttpInfo::default());

        let w = parse_players(
            r#"[{"endpoint":"127.0.0.1","id":834,"identifiers":["vimp:ItsLenny"],"name":"ItsLenny","ping":0},
               {"id":2,"name":"  Eva \"the boss\"  ","ping":48},{"id":3,"name":""},{"id":4}]"#,
        );
        assert_eq!(w, Some(vec![("ItsLenny".into(), None), ("Eva \"the boss\"".into(), Some(48))]));
        assert_eq!(parse_players("[]"), Some(vec![]));
        assert_eq!(parse_players(r#"{"error":"not found"}"#), None);
    }

    #[test]
    fn server_players_over_http() {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let t = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut buf = [0u8; 512];
            let n = s.read(&mut buf).unwrap();
            assert!(String::from_utf8_lossy(&buf[..n]).starts_with("GET /players.json "));
            let body = r#"[{"id":1,"name":"Ana","ping":0}]"#;
            let _ = s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes());
        });
        let got = server_players(&[addr]);
        t.join().unwrap();
        assert_eq!(got.get(&addr), Some(&vec![("Ana".to_string(), None)]));
    }

    #[test]
    fn only_listed_links_open() {
        assert_eq!(link_url("discord"), Some("https://discord.gg/PAAVfqVw6M"));
        assert_eq!(link_url("fluxer"), Some("https://fluxer.gg/d1mOVKb1"));
        assert_eq!(link_url("github"), Some("https://github.com/VALOU3336/VI-MP_custom_mapping"));
        assert_eq!(link_url("https://example.com"), None);
        assert_eq!(link_url(""), None);
        assert!(LINKS.iter().all(|(_, url)| url.starts_with("https://")));
    }

    #[test]
    fn manual_addresses() {
        assert_eq!(manual_addr("203.0.113.7", ""), Ok("203.0.113.7:7788".into()));
        assert_eq!(manual_addr(" play.example.com ", "7790"), Ok("play.example.com:7790".into()));
        assert_eq!(manual_addr("10.0.0.2:30120", "7788"), Ok("10.0.0.2:30120".into()));
        assert!(manual_addr("", "7788").is_err());
        assert!(manual_addr("a b", "7788").is_err());
        assert!(manual_addr("x=y", "7788").is_err());
        assert!(manual_addr("10.0.0.2", "70000").is_err());
    }

    #[test]
    fn advanced_host_fields() {
        let m = r#"{"cmd":"host_save","name":"A","port":"7788","max":"32","lan":false,"spawn":"1,2,3","tickHz":"30","range":"600"}"#;
        let (c, bad) = host_cfg_from(m, HostCfg::new("x"));
        assert!(bad.is_empty(), "{bad:?}");
        assert_eq!((c.tick_hz, c.range), (30, 600));
        let (_, bad) = host_cfg_from(&m.replace("\"30\"", "\"90\""), HostCfg::new("x"));
        assert!(bad.iter().any(|b| b.starts_with("Tick rate")), "{bad:?}");
    }

    #[test]
    fn settings_are_checked() {
        assert_eq!(check_setting("fg", "2x"), Ok(Some("2x".into())));
        assert!(check_setting("fg", "5x").is_err());
        assert_eq!(check_setting("resolution", " 2560x1440 "), Ok(Some("2560x1440".into())));
        assert!(check_setting("resolution", "big").is_err());
        assert_eq!(check_setting("upscaler", ""), Ok(None));
        assert_eq!(check_setting("name", "  Lu[c]ia=  "), Ok(Some("Lucia".into())));
        assert!(check_setting("larp", "C:\\nowhere").is_err());
        assert_eq!(check_setting("skip_intro", "on"), Ok(None));
        assert_eq!(check_setting("skip_intro", "off"), Ok(Some("off".into())));
        assert!(check_setting("skip_intro", "maybe").is_err());
        assert_eq!(check_setting("auto_update", "auto"), Ok(None));
        assert_eq!(check_setting("auto_update", "off"), Ok(Some("off".into())));
        assert!(check_setting("auto_update", "sometimes").is_err());
        assert_eq!(check_setting("update_channel", "stable"), Ok(None));
        assert_eq!(check_setting("update_channel", "beta"), Ok(Some("beta".into())));
        assert!(check_setting("update_channel", "nightly").is_err());
    }

    #[test]
    fn game_settings_are_checked() {
        assert_eq!(check_game_setting("debug", "0"), Ok("0".into()));
        assert!(check_game_setting("debug", "yes").is_err());
        assert_eq!(check_game_setting("ui_scale", " 1.25 "), Ok("1.25".into()));
        assert!(check_game_setting("ui_scale", "9").is_err());
        assert_eq!(check_game_setting("voice_mode", "open"), Ok("open".into()));
        assert!(check_game_setting("server", "1").is_err());
        let mic = "{0.0.1.00000000}.{8a3f1c52-07b1-4c1e-9d8e-2a4b6c8d0e1f}";
        assert_eq!(check_game_setting("voice_input_device", mic), Ok(mic.into()));
        assert_eq!(check_game_setting("voice_output_device", ""), Ok("".into()));
        assert!(check_game_setting("voice_input_device", "a\nb").is_err());
        assert!(GAME_SETTINGS.iter().all(|(k, d)| check_game_setting(k, d).is_ok()));
    }

    #[test]
    fn quick_setup_checks_each_step() {
        let ctx = Ctx { cfg: Ini::parse(""), cfg_path: PathBuf::new() };
        assert!(needs_setup(&ctx, false));
        assert!(!needs_setup(&ctx, true), "a folder set before the quick setup existed");
        assert!(!needs_setup(&Ctx { cfg: Ini::parse("[vimp]\nsetup=done\n"), cfg_path: PathBuf::new() }, false));

        let dir = std::env::temp_dir().join(format!("vimp-setup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::write(dir.join("bin").join("larp.exe"), b"..LARP_NO_MODS..").unwrap();
        let ask = |runtime: &str, larp: &str, game: &str, name: &str| {
            setup_check_json(&ctx, &format!(r#"{{"cmd":"setup_check","seq":7,"runtime":{},"larp":{},"game":{},"name":{}}}"#, jstr(runtime), jstr(larp), jstr(game), jstr(name)))
        };
        let larp = dir.display().to_string();

        // Nothing yet: every step waits, the name too.
        let j = ask("", "", "", "");
        assert!(j.starts_with(r#"{"seq":7,"layer":{"ok":false"#), "{j}");
        assert!(j.contains(r#""name":{"ok":false"#), "{j}");

        // larp's folder: found, its mods folder; no game-dir.txt, so the game is not known yet.
        let j = ask("larp", &larp, "", "Lu[c]ia");
        assert!(j.contains(r#""layer":{"ok":true"#) && j.contains(r#""family":"larp""#), "{j}");
        assert!(j.contains(&jstr(&dir.join("mods").display().to_string())), "{j}");
        assert!(j.contains(r#""game":{"ok":false"#), "{j}");
        assert!(j.contains(r#""value":"Lucia""#), "{j}");

        // The same folder picked as Darner: it says which build it is, for the page to offer.
        let j = ask("darner", &larp, "", "Lucia");
        assert!(j.contains(r#""layer":{"ok":false,"text":"This is a larp folder, not Darner.","other":"larp""#), "{j}");

        // larp's game-dir.txt points at the game: found by itself.
        let game_dir = dir.join("game");
        std::fs::create_dir_all(&game_dir).unwrap();
        std::fs::write(game_dir.join("game_scarlett_master.exe"), b"x").unwrap();
        std::fs::write(dir.join("game-dir.txt"), game_dir.display().to_string()).unwrap();
        let j = ask("", &larp, "", "Lucia");
        assert!(j.contains(r#""game":{"ok":true"#) && j.contains(r#""auto":true"#), "{j}");
        assert!(ask("", &larp, &dir.join("nope.exe").display().to_string(), "Lucia").contains(r#""game":{"ok":false"#));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_page_is_inside() {
        assert!(page_file("/launcher/index.html").is_some());
        assert!(page_file("/assets/fonts/Barlow-Regular.ttf").is_some());
        assert!(page_file("/../Cargo.toml").is_none());
    }
}
