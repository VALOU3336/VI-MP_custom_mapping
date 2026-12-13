//! The server's information over HTTP, in the shape FXServer gives it: `/info.json`,
//! `/players.json` and `/dynamic.json`, on the TCP port of the same number as the game's UDP port.
//! Server lists, launchers and bots written for FiveM read these.
//!
//! Bounded HTTP workers keep asset transfers off the gameplay thread.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;

use rustls::{pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer}, ServerConfig, ServerConnection, StreamOwned};
use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};
use std::time::{Duration, Instant};
use crate::{auth::JoinAuth, mapping::Publication};
use vimp_proto::JOIN_TICKET_PATH;

const MAX_CONNECTIONS: usize = 16;
const MAX_REQUEST: usize = 4096;
/// What the answers are made of, taken from the server when a request comes.
#[derive(Debug, Default, Clone)]
pub struct Info {
    pub version: String,
    pub max: usize,
    /// (id, name)
    pub players: Vec<(u16, String)>,
    pub resources: Vec<String>,
    /// The convars set with `sets` (public by definition), in order.
    pub vars: Vec<(String, String)>,
}

pub(crate) fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

impl Info {
    fn var(&self, name: &str) -> Option<&str> {
        self.vars.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    /// The JSON for a request path, or None (404).
    pub fn respond(&self, path: &str) -> Option<String> {
        let path = path.split('?').next().unwrap_or("");
        match path {
            "/info.json" => {
                let res: Vec<String> = self.resources.iter().map(|r| esc(r)).collect();
                let mut vars: Vec<String> = self.vars.iter().map(|(k, v)| format!("{}:{}", esc(k), esc(v))).collect();
                if self.var("sv_maxClients").is_none() {
                    vars.push(format!("\"sv_maxClients\":{}", esc(&self.max.to_string())));
                }
                Some(format!(
                    "{{\"enhancedHostSupport\":false,\"resources\":[{}],\"server\":{},\"vars\":{{{}}},\"version\":0}}",
                    res.join(","),
                    esc(&format!("VI:MP {}", self.version)),
                    vars.join(",")
                ))
            }
            // The players' addresses are not given out: FXServer also answers a fixed one.
            "/players.json" => {
                let p: Vec<String> = self
                    .players
                    .iter()
                    .map(|(id, name)| {
                        format!(
                            "{{\"endpoint\":\"127.0.0.1\",\"id\":{id},\"identifiers\":[{}],\"name\":{},\"ping\":0}}",
                            esc(&format!("vimp:{name}")),
                            esc(name)
                        )
                    })
                    .collect();
                Some(format!("[{}]", p.join(",")))
            }
            "/dynamic.json" => Some(format!(
                "{{\"clients\":{},\"gametype\":{},\"hostname\":{},\"iv\":\"0\",\"mapname\":{},\"sv_maxclients\":{}}}",
                self.players.len(),
                esc(self.var("gametype").unwrap_or("")),
                esc(self.var("sv_hostname").unwrap_or("VI:MP")),
                esc(self.var("mapname").unwrap_or("")),
                esc(&self.max.to_string())
            )),
            _ => None,
        }
    }
}

pub struct Http {
    listener: TcpListener,
    active: Arc<AtomicUsize>,
    mapping: Option<Arc<Publication>>,
    tls: Option<Arc<ServerConfig>>,
    auth: Option<Arc<JoinAuth>>,
}

struct RequestSlot(Arc<AtomicUsize>);

impl Drop for RequestSlot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Http {
    pub fn bind(addr: &str, mapping: Option<Arc<Publication>>, tls: Option<Arc<ServerConfig>>, auth: Option<Arc<JoinAuth>>) -> std::io::Result<Http> {
        if tls.is_none() && (auth.is_some() || mapping.as_ref().is_some_and(|m| m.locked())) {
            return Err(std::io::Error::other("password-protected servers require a TLS certificate and private key"));
        }
        let listener = TcpListener::bind(addr)?;
        listener.set_nonblocking(true)?;
        Ok(Http { listener, active: Arc::new(AtomicUsize::new(0)), mapping, tls, auth })
    }

    /// Answers the requests that are waiting (a few at most, so a flood cannot hold the game's tick).
    pub fn poll(&self, info: impl Fn() -> Info) {
        for _ in 0..4 {
            if self.active.load(Ordering::Relaxed) >= MAX_CONNECTIONS {
                return;
            }
            let Ok((stream, _)) = self.listener.accept() else { return };
            self.active.fetch_add(1, Ordering::Relaxed);
            let slot = RequestSlot(self.active.clone());
            let (info, mapping, tls, auth) = (info(), self.mapping.clone(), self.tls.clone(), self.auth.clone());
            let _ = std::thread::Builder::new().name("vimp-http".into()).spawn(move || {
                let _slot = slot;
                let _ = serve(stream, &info, mapping.as_deref(), tls, auth.as_deref());
            });
        }
    }
}

pub fn tls_config(cert: &Path, key: &Path) -> Result<Arc<ServerConfig>, String> {
    let certificates = CertificateDer::pem_file_iter(cert)
        .and_then(|certs| certs.collect::<Result<Vec<_>, _>>())
        .map_err(|e| format!("{}: {e}", cert.display()))?;
    let private_key = PrivateKeyDer::from_pem_file(key).map_err(|e| format!("{}: {e}", key.display()))?;
    ServerConfig::builder().with_no_client_auth().with_single_cert(certificates, private_key)
        .map(Arc::new).map_err(|e| format!("TLS configuration: {e}"))
}

fn serve(stream: TcpStream, info: &Info, mapping: Option<&Publication>, tls: Option<Arc<ServerConfig>>, auth: Option<&JoinAuth>) -> std::io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    let mut first = [0];
    if stream.peek(&mut first)? == 0 {
        return Ok(());
    }
    let socket = stream.try_clone()?;
    if first[0] == 22 {
        let config = tls.ok_or_else(|| std::io::Error::other("TLS is disabled"))?;
        let conn = ServerConnection::new(config).map_err(std::io::Error::other)?;
        let mut secure = StreamOwned::new(conn, stream);
        respond(&mut secure, &socket, true, info, mapping, auth)?;
        secure.conn.send_close_notify();
        secure.flush()
    } else {
        respond(stream, &socket, false, info, mapping, auth)
    }
}

fn respond(mut stream: impl Read + Write, socket: &TcpStream, encrypted: bool, info: &Info, mapping: Option<&Publication>, auth: Option<&JoinAuth>) -> std::io::Result<()> {
    let read_deadline = Instant::now() + Duration::from_secs(2);
    let mut buffer = [0; MAX_REQUEST];
    let mut used = 0;
    while !buffer[..used].windows(4).any(|w| w == b"\r\n\r\n") {
        let remaining = read_deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() || used == buffer.len() {
            return Ok(());
        }
        socket.set_read_timeout(Some(remaining))?;
        let n = stream.read(&mut buffer[used..])?;
        if n == 0 {
            return Ok(());
        }
        used += n;
    }
    let Ok(req) = std::str::from_utf8(&buffer[..used]) else { return Ok(()) };
    let mut lines = req.lines();
    let mut first = lines.next().unwrap_or("").split_whitespace();
    let (method, path) = (first.next().unwrap_or(""), first.next().unwrap_or(""));
    let password = lines.take_while(|line| !line.is_empty()).filter_map(|line| line.split_once(':'))
        .find(|(key, _)| key.eq_ignore_ascii_case("X-Vimp-Password")).map(|(_, value)| value.trim());
    let mut cors = "";
    let json;
    let ticket;
    let (status, content_type, body): (&str, &str, &[u8]) = if method == "POST" && path == JOIN_TICKET_PATH {
        match auth.filter(|auth| encrypted && auth.accepts_password(password)) {
            Some(auth) => match auth.issue(socket.peer_addr()?.ip(), Instant::now()) {
                Ok(value) => {
                    ticket = value;
                    ("200 OK", "text/plain", ticket.as_bytes())
                }
                Err(_) => ("503 Service Unavailable", "text/plain", b"Could not issue a join ticket"),
            },
            None => ("403 Forbidden", "text/plain", b"HTTPS and the correct server password are required"),
        }
    } else if method == "GET" && path.starts_with(vimp_proto::mapping::HTTP_ROOT) {
        if !encrypted && (password.is_some() || auth.is_some() || mapping.is_some_and(Publication::locked)) {
            ("403 Forbidden", "text/plain", b"Password-protected mapping downloads require HTTPS")
        } else if auth.is_some_and(|auth| !auth.accepts_password(password)) {
            ("403 Forbidden", "text/plain", b"Incorrect server password")
        } else {
            mapping.map_or(("404 Not Found", "text/plain", b"No mapping configured".as_slice()), |m| m.respond(path, password))
        }
    } else {
        cors = "Access-Control-Allow-Origin: *\r\n";
        json = (method == "GET").then(|| info.respond(path)).flatten();
        match json.as_deref() {
            Some(body) => ("200 OK", "application/json; charset=utf-8", body.as_bytes()),
            None => ("404 Not Found", "application/json; charset=utf-8", b"{\"error\":\"not found\"}"),
        }
    };
    socket.set_write_timeout(Some(Duration::from_secs(5)))?;
    write!(stream, "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n{cors}Cache-Control: no-store\r\nConnection: close\r\n\r\n", body.len())?;
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut remaining = body;
    while !remaining.is_empty() {
        let time = deadline.saturating_duration_since(Instant::now());
        if time.is_zero() {
            break;
        }
        socket.set_write_timeout(Some(time.min(Duration::from_secs(5))))?;
        let n = stream.write(&remaining[..remaining.len().min(64 * 1024)])?;
        if n == 0 {
            break;
        }
        remaining = &remaining[n..];
    }
    stream.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_three_documents() {
        let i = Info {
            version: "0.1.0".into(),
            max: 32,
            players: vec![(1, "Ana".into()), (2, "Eva \"the boss\"".into())],
            resources: vec!["pma-voice".into(), "hello".into()],
            vars: vec![("sv_hostname".into(), "My server".into()), ("tags".into(), "rp, en".into())],
        };
        assert_eq!(
            i.respond("/info.json").unwrap(),
            r#"{"enhancedHostSupport":false,"resources":["pma-voice","hello"],"server":"VI:MP 0.1.0","vars":{"sv_hostname":"My server","tags":"rp, en","sv_maxClients":"32"},"version":0}"#
        );
        assert_eq!(
            i.respond("/players.json?x=1").unwrap(),
            r#"[{"endpoint":"127.0.0.1","id":1,"identifiers":["vimp:Ana"],"name":"Ana","ping":0},{"endpoint":"127.0.0.1","id":2,"identifiers":["vimp:Eva \"the boss\""],"name":"Eva \"the boss\"","ping":0}]"#
        );
        assert_eq!(
            i.respond("/dynamic.json").unwrap(),
            r#"{"clients":2,"gametype":"","hostname":"My server","iv":"0","mapname":"","sv_maxclients":"32"}"#
        );
        assert!(i.respond("/server.cfg").is_none());
    }

    #[test]
    fn over_a_socket() {
        let h = Http::bind("127.0.0.1:0", None, None, None).unwrap();
        let addr = h.listener.local_addr().unwrap();
        let t = std::thread::spawn(move || {
            let mut s = std::net::TcpStream::connect(addr).unwrap();
            s.write_all(b"GET /dynamic.json HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
            let mut out = String::new();
            s.read_to_string(&mut out).unwrap();
            out
        });
        let mut out = None;
        for _ in 0..200 {
            h.poll(|| Info { max: 8, ..Default::default() });
            if t.is_finished() {
                out = Some(t.join().unwrap());
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let out = out.expect("no answer");
        assert!(out.starts_with("HTTP/1.1 200 OK"), "{out}");
        assert!(out.ends_with(r#""sv_maxclients":"8"}"#), "{out}");
    }
}
