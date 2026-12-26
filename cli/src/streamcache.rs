//! Streamed files (a server's `stream/` folders, server/src/stream.rs): downloaded by `vimp play` before the game
//! starts, because the game takes new models only as it starts (client/vimp_stream.cpp).
//!
//! The server lists them at `/vimp/stream.json` (a revision and, per file, resource, path, SHA-256 and size) and
//! sends each at `/vimp/stream/<sha256>`. Files are kept once by their hash in
//! `%LOCALAPPDATA%\ViMP\cache\stream\blobs\<two hex digits>\<sha256>`, and each server gets a folder of its own,
//! `...\stream\servers\<server key>\<revision>\<file name>`, laid out flat with the files' real names (the game knows an
//! asset by its file name, and its path buffer is short), with a `.revision` file. Only files the resource keeps in a
//! folder named `addon` stay in one: the client registers those before the game reads its archetypes. `vimp play` hands that folder and the revision to the game
//! (VIMP_STREAM_DIR, VIMP_STREAM_REV); the game says the revision to the server (HELLO_STREAM).
//!
//! A server that streams nothing (or an older one) answers 404: its folder is removed and the game starts without.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use vimp_proto::sha256;

use crate::rescache;
use crate::update::Json;

/// The largest file and the most of one server taken (the server's own defaults are 64 MB and 2 GB).
const MAX_FILE: u64 = 512 << 20;
const MAX_TOTAL: u64 = 8 << 30;
const MAX_FILES: usize = 8192;
/// Past this the blob store drops the files used longest ago.
const KEEP_BYTES: u64 = 8 << 30;
const TRIES: u32 = 4;
/// The game's own limit on a streamed file's whole path (vise-vfs leaves longer ones out), with room to spare.
const MAX_FULL_PATH: usize = 240;

#[derive(Debug, Clone, PartialEq)]
pub struct Listed {
    pub resource: String,
    pub path: String,
    pub sha: [u8; 32],
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct List {
    pub revision: [u8; 32],
    pub files: Vec<Listed>,
}

/// What `fetch` did.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Done {
    /// The server did not answer the list request (why): nothing was fetched and its folder was left as it was.
    pub unreachable: Option<String>,
    /// The server's folder and revision; None when it streams nothing.
    pub ready: Option<(PathBuf, [u8; 32])>,
    pub files: usize,
    pub fetched: usize,
    pub bytes: u64,
}

/// `%LOCALAPPDATA%\ViMP\cache\stream` (VIMP_STREAM_CACHE overrides it).
pub fn base() -> PathBuf {
    if let Some(d) = std::env::var_os("VIMP_STREAM_CACHE").filter(|d| !d.is_empty()) {
        return PathBuf::from(d);
    }
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    local.join("ViMP").join("cache").join("stream")
}

/// A server's folder: a short key of its address (the game's paths are at most 250 bytes).
pub fn dir_for(base: &Path, server: &str) -> PathBuf {
    let h = sha256::sha256(server.trim().to_ascii_lowercase().as_bytes());
    base.join("servers").join(&sha256::hex(&h)[..16])
}

pub use vimp_proto::streamfile::path_allowed;
use vimp_proto::streamfile::asset_name;

/// `/vimp/stream.json` into its list. Err when it is not one, or lists a file this launcher will not take: the game
/// would say the server's revision without having all of its files.
pub fn parse_list(body: &str) -> Result<List, String> {
    let j = Json::parse(body.trim()).ok_or("the streamed file list is not readable")?;
    let revision = j.str("revision").and_then(sha256::from_hex).ok_or("the streamed file list has no revision")?;
    let Some(Json::Arr(a)) = j.get("files") else { return Err("the streamed file list has no files".into()) };
    if a.len() > MAX_FILES {
        return Err(format!("it streams more than {MAX_FILES} files"));
    }
    let mut files: Vec<Listed> = Vec::new();
    let mut names = std::collections::HashSet::new();
    for f in a.iter() {
        let (Some(resource), Some(path), Some(sha), Some(size)) =
            (f.str("resource"), f.str("path"), f.str("sha256").and_then(sha256::from_hex), f.num("size"))
        else {
            return Err("an entry of the streamed file list is not readable".into());
        };
        let shown: String = path.chars().take(80).filter(|c| !c.is_control()).collect();
        if !path_allowed(path) {
            return Err(format!("it streams a file this version of VI:MP does not take ({shown}): update VI:MP, or tell the server's owner"));
        }
        if !(1.0..=MAX_FILE as f64).contains(&size) {
            return Err(format!("it streams a file of a size VI:MP does not take ({shown}: {size} bytes)"));
        }
        if !names.insert(asset_name(path)) {
            return Err(format!("it streams two files named {}", asset_name(path)));
        }
        files.push(Listed { resource: resource.to_string(), path: path.to_string(), sha, size: size as u64 });
    }
    Ok(List { revision, files })
}

fn blob_path(base: &Path, sha: &[u8; 32]) -> PathBuf {
    rescache::path_of(&base.join("blobs"), sha)
}

fn have(base: &Path, f: &Listed) -> bool {
    let p = blob_path(base, &f.sha);
    match std::fs::metadata(&p) {
        Ok(m) if m.len() == f.size => {}
        Ok(_) => {
            let _ = std::fs::remove_file(&p);
            return false;
        }
        Err(_) => return false,
    }
    match std::fs::read(&p) {
        Ok(b) if sha256::sha256(&b) == f.sha => true,
        _ => {
            let _ = std::fs::remove_file(&p);
            false
        }
    }
}

/// Where a file goes in the server's folder: its own name, in `addon/` when that is the folder it is in at the server
/// (`props/addon/bench.zdr`). vise-vfs takes that folder for models the game does not have (is_early_addon_path): they
/// must be there before the game reads its archetype files, and at that point it cannot tell them from replacements.
fn place(path: &str) -> PathBuf {
    let name = asset_name(path);
    match path.rsplit('/').nth(1) {
        Some(p) if p.eq_ignore_ascii_case("addon") => Path::new("addon").join(name),
        _ => PathBuf::from(name),
    }
}

/// Lays out the server's folder from the blobs: each file under its own name, flat but for `addon/` (names are unique in a list),
/// then `.revision` last (a folder without it is half made and is made again).
fn lay_out(base: &Path, dir: &Path, list: &List) -> std::io::Result<()> {
    if laid_out(dir, list) {
        return Ok(());
    }
    if dir.exists() {
        std::fs::remove_dir_all(dir)?;
    }
    std::fs::create_dir_all(dir)?;
    for f in &list.files {
        let to = dir.join(place(&f.path));
        if to.as_os_str().len() > MAX_FULL_PATH {
            return Err(std::io::Error::other(format!("{} is too long a path for the game", to.display())));
        }
        if let Some(p) = to.parent() {
            std::fs::create_dir_all(p)?;
        }
        let from = blob_path(base, &f.sha);
        // A link where the disk has them (no second copy of gigabytes); the folder was just made, so `to` is new.
        if std::fs::hard_link(&from, &to).is_err() {
            std::fs::copy(&from, &to)?;
        }
    }
    std::fs::write(dir.join(".revision"), sha256::hex(&list.revision))
}

/// Whether `dir` already holds this list: its `.revision`, and every file with its size.
fn laid_out(dir: &Path, list: &List) -> bool {
    std::fs::read_to_string(dir.join(".revision")).ok().as_deref() == Some(sha256::hex(&list.revision).as_str())
        && list.files.iter().all(|f| std::fs::metadata(dir.join(place(&f.path))).is_ok_and(|m| m.is_file() && m.len() == f.size))
}

/// Removes what else a server's folder holds (older revisions), as far as it can: a game that still runs with one
/// keeps its files, and they go at a later start.
fn drop_others(server_dir: &Path, keep: &Path) {
    let Ok(rd) = std::fs::read_dir(server_dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p == keep {
            continue;
        }
        let _ = if p.is_dir() { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) };
    }
}

/// Downloads what the server streams and lays out its folder. `can_load`: this game will load them (vimp_stream.dll
/// goes into its mods); when not, a server that streams is an error and nothing is downloaded. `progress` gets bytes done, bytes to fetch and the
/// file (resource/path) before each file, and an empty name at the end.
pub fn fetch(a: &SocketAddr, server: &str, password: Option<&str>, base: &Path, can_load: bool, progress: impl FnMut(u64, u64, &str)) -> Result<Done, String> {
    fetch_with(a, server, password, base, can_load, true, progress)
}

/// The same for a game that is running (`vimp stream-fetch`, client/vimp_stream.cpp): the folders of the revisions
/// before stay, because the game reads its files from them as it needs them.
pub fn fetch_live(a: &SocketAddr, server: &str, password: Option<&str>, base: &Path) -> Result<Done, String> {
    fetch_with(a, server, password, base, true, false, |_, _, _| {})
}

fn fetch_with(
    a: &SocketAddr,
    server: &str,
    password: Option<&str>,
    base: &Path,
    can_load: bool,
    drop_old: bool,
    mut progress: impl FnMut(u64, u64, &str),
) -> Result<Done, String> {
    let dir = dir_for(base, server);
    // A server that does not answer at all is not ours to refuse here: the game starts without streamed files and
    // says itself that it cannot connect (a server that streams puts out a game that started without its files).
    let (status, body) = match rescache::get(a, "/vimp/stream.json", password, 8 << 20) {
        Ok(r) => r,
        Err(e) => return Ok(Done { unreachable: Some(e), ..Done::default() }),
    };
    if status == 404 {
        if drop_old {
            let _ = std::fs::remove_dir_all(&dir);
        }
        return Ok(Done::default());
    }
    if status == 401 {
        return Err("the server's password is not right".into());
    }
    if status != 200 {
        return Err(format!("{a}: the streamed file list answered {status}"));
    }
    let list = parse_list(&String::from_utf8_lossy(&body)).map_err(|e| format!("{a}: {e}"))?;
    if list.files.is_empty() {
        if drop_old {
            let _ = std::fs::remove_dir_all(&dir);
        }
        return Ok(Done::default());
    }
    // Said before gigabytes are downloaded: the server would put this game out as it joins.
    if !can_load {
        return Err(format!("{a} streams custom models and maps, and this game build cannot load them (vimp_stream.dll is missing, or the game layer loads no mods DLL)"));
    }
    // One folder per revision: a game still running with the last one keeps its files open, and they stay.
    let server_dir = dir;
    let dir = server_dir.join(&sha256::hex(&list.revision)[..12]);
    let mut done = Done { files: list.files.len(), ..Default::default() };
    if laid_out(&dir, &list) {
        // As the last game left it: nothing is read or hashed again (gigabytes, at every start).
        if drop_old {
            drop_others(&server_dir, &dir);
        }
        done.ready = Some((dir, list.revision));
        return Ok(done);
    }
    let mut todo: Vec<&Listed> = Vec::new();
    for f in &list.files {
        if !todo.iter().any(|t| t.sha == f.sha) && !have(base, f) {
            todo.push(f);
        }
    }
    let total: u64 = todo.iter().map(|f| f.size).sum();
    if list.files.iter().map(|f| f.size).sum::<u64>() > MAX_TOTAL {
        return Err(format!("{a}: its streamed files are over {} GB", MAX_TOTAL >> 30));
    }
    for f in todo {
        let name = format!("{}/{}", f.resource, f.path);
        progress(done.bytes, total, &name);
        let path = format!("/vimp/stream/{}", sha256::hex(&f.sha));
        let mut last = String::new();
        let mut got = None;
        for k in 0..TRIES {
            if k > 0 {
                std::thread::sleep(std::time::Duration::from_millis(300 * k as u64));
            }
            match rescache::get(a, &path, password, f.size) {
                Ok((200, b)) if sha256::sha256(&b) == f.sha => {
                    got = Some(b);
                    break;
                }
                Ok((200, _)) => last = format!("{name}: the server sent other bytes than it listed"),
                Ok((s, _)) => last = format!("{name}: the server answered {s}"),
                Err(e) => last = e,
            }
        }
        let Some(b) = got else { return Err(last) };
        rescache::put(&base.join("blobs"), &f.sha, &b).map_err(|e| format!("cannot write the stream cache ({}): {e}", base.display()))?;
        done.fetched += 1;
        done.bytes += b.len() as u64;
    }
    progress(done.bytes, total, "");
    lay_out(base, &dir, &list).map_err(|e| format!("cannot lay out the streamed files ({}): {e}", dir.display()))?;
    if drop_old {
        drop_others(&server_dir, &dir);
    }
    rescache::trim(&base.join("blobs"), KEEP_BYTES);
    done.ready = Some((dir, list.revision));
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("vimp-streamcache-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn serve(n: usize, answer: impl Fn(&str) -> (u16, Vec<u8>) + Send + 'static) -> SocketAddr {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let a = l.local_addr().unwrap();
        std::thread::spawn(move || {
            for s in l.incoming().take(n) {
                let mut s = s.unwrap();
                let mut buf = [0u8; 1024];
                let k = s.read(&mut buf).unwrap();
                let req = String::from_utf8_lossy(&buf[..k]).to_string();
                let path = req.split_whitespace().nth(1).unwrap_or("").to_string();
                let (st, body) = answer(&path);
                let _ = s.write_all(format!("HTTP/1.1 {st} X\r\nContent-Length: {}\r\n\r\n", body.len()).as_bytes());
                let _ = s.write_all(&body);
            }
        });
        a
    }

    #[test]
    fn lists() {
        let h = sha256::hex(&[3; 32]);
        let one = |path: &str, size: u64| format!(r#"{{"resource":"r","path":"{path}","sha256":"{h}","size":{size}}}"#);
        let list = |files: &[String]| format!(r#"{{"revision":"{h}","files":[{}]}}"#, files.join(","));
        assert_eq!(parse_list(&list(&[one("props/bench.zdr", 9), one("bench.ztyp", 9), one("shirts.ttpf", 9)])).unwrap().files.len(), 3);
        // Anything it will not write stops the whole list: the game must not say a revision it does not have.
        assert!(parse_list(&list(&[one("a.zdr", 9), one("../evil.zdr", 9)])).unwrap_err().contains("does not take"));
        assert!(parse_list(&list(&[one("x.dll", 9)])).is_err());
        assert!(parse_list(&list(&[one("a.zdr", 0)])).unwrap_err().contains("size"));
        assert!(parse_list(&list(&[one("a/x.zdr", 9), one("b/X.zdr", 9)])).unwrap_err().contains("two files"));
        assert!(parse_list("{}").is_err());
    }

    #[test]
    fn new_models_keep_their_addon_folder() {
        assert_eq!(place("bench.zdr"), PathBuf::from("bench.zdr"));
        assert_eq!(place("props/bench.zdr"), PathBuf::from("bench.zdr"));
        assert_eq!(place("addon/bench.zdr"), Path::new("addon").join("bench.zdr"));
        assert_eq!(place("props/Addon/Bench.zdr"), Path::new("addon").join(asset_name("Bench.zdr")));
        // Only the folder the file is in, as vise-vfs reads it.
        assert_eq!(place("addon/props/bench.zdr"), PathBuf::from("bench.zdr"));

        let base = tmp("addon");
        let sha = sha256::sha256(b"RSC8model");
        rescache::put(&base.join("blobs"), &sha, b"RSC8model").unwrap();
        let file = |path: &str| Listed { resource: "r".into(), path: path.into(), sha, size: 9 };
        let list = List { revision: [7; 32], files: vec![file("addon/new.zdr"), file("addon/new.ztyp"), file("stock.zdr")] };
        let dir = base.join("servers").join("x");
        lay_out(&base, &dir, &list).unwrap();
        assert!(laid_out(&dir, &list));
        assert!(dir.join("addon").join("new.zdr").is_file() && dir.join("addon").join("new.ztyp").is_file() && dir.join("stock.zdr").is_file());
        assert!(!dir.join("new.zdr").exists());
        // A folder laid out flat by an older launcher is made again.
        std::fs::rename(dir.join("addon").join("new.zdr"), dir.join("new.zdr")).unwrap();
        assert!(!laid_out(&dir, &list));
        lay_out(&base, &dir, &list).unwrap();
        assert!(laid_out(&dir, &list) && !dir.join("new.zdr").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn downloads_lays_out_and_clears() {
        let base = tmp("fetch");
        let (zdr, typ) = (b"RSC8model".to_vec(), b"RSC8types".to_vec());
        let rev = [5u8; 32];
        let list = format!(
            r#"{{"revision":"{}","files":[{{"resource":"plaza","path":"props/bench.zdr","sha256":"{}","size":9}},{{"resource":"plaza","path":"bench.ztyp","sha256":"{}","size":9}}]}}"#,
            sha256::hex(&rev),
            sha256::hex(&sha256::sha256(&zdr)),
            sha256::hex(&sha256::sha256(&typ)),
        );
        let (z2, t2) = (zdr.clone(), typ.clone());
        let answer = move |p: &str| {
            if p == "/vimp/stream.json" {
                return (200, list.clone().into_bytes());
            }
            for b in [&z2, &t2] {
                if p == format!("/vimp/stream/{}", sha256::hex(&sha256::sha256(b))) {
                    return (200, b.clone());
                }
            }
            (404, vec![])
        };
        let a = serve(3, answer.clone());
        let d = fetch(&a, "1.2.3.4:7788", None, &base, true, |_, _, _| {}).unwrap();
        assert_eq!((d.files, d.fetched, d.bytes), (2, 2, 18));
        let (dir, r) = d.ready.clone().unwrap();
        assert_eq!(r, rev);
        assert_eq!(std::fs::read(dir.join("bench.zdr")).unwrap(), zdr);
        assert_eq!(std::fs::read(dir.join("bench.ztyp")).unwrap(), typ);
        assert_eq!(std::fs::read_to_string(dir.join(".revision")).unwrap(), sha256::hex(&rev));
        // Again: only the list.
        let a = serve(1, answer);
        assert_eq!(fetch(&a, "1.2.3.4:7788", None, &base, true, |_, _, _| {}).unwrap().fetched, 0);
        // Another revision: a folder of its own, and the last one goes.
        let rev2 = [6u8; 32];
        let l2 = format!(r#"{{"revision":"{}","files":[{{"resource":"plaza","path":"bench.zdr","sha256":"{}","size":9}}]}}"#, sha256::hex(&rev2), sha256::hex(&sha256::sha256(&zdr)));
        let a = serve(1, move |_| (200, l2.clone().into_bytes()));
        let d2 = fetch(&a, "1.2.3.4:7788", None, &base, true, |_, _, _| {}).unwrap();
        let (dir2, _) = d2.ready.clone().unwrap();
        assert!(dir2 != dir && dir2.join("bench.zdr").is_file() && !dir.exists() && d2.fetched == 0);
        let dir = dir2;
        // The server stops streaming: the folder goes.
        let a = serve(1, |_| (404, vec![]));
        assert!(fetch(&a, "1.2.3.4:7788", None, &base, true, |_, _, _| {}).unwrap().ready.is_none());
        assert!(!dir.exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_running_game_keeps_the_folders_it_reads() {
        let base = tmp("live");
        let (zdr, typ) = (b"RSC8model".to_vec(), b"RSC8types".to_vec());
        let one = |rev: [u8; 32], files: &[&Vec<u8>]| {
            let items: Vec<String> = files
                .iter()
                .enumerate()
                .map(|(i, b)| format!(r#"{{"resource":"r","path":"f{i}.zdr","sha256":"{}","size":9}}"#, sha256::hex(&sha256::sha256(b))))
                .collect();
            format!(r#"{{"revision":"{}","files":[{}]}}"#, sha256::hex(&rev), items.join(","))
        };
        let serve_list = |list: String, blobs: Vec<Vec<u8>>| {
            serve(1 + blobs.len(), move |p: &str| {
                if p == "/vimp/stream.json" {
                    return (200, list.clone().into_bytes());
                }
                for b in &blobs {
                    if p == format!("/vimp/stream/{}", sha256::hex(&sha256::sha256(b))) {
                        return (200, b.clone());
                    }
                }
                (404, vec![])
            })
        };
        let a = serve_list(one([1; 32], &[&zdr]), vec![zdr.clone()]);
        let (first, _) = fetch(&a, "5.6.7.8:7788", None, &base, true, |_, _, _| {}).unwrap().ready.unwrap();
        // A resource with more files starts while the game runs: a new folder, and the first one stays.
        let a = serve_list(one([2; 32], &[&zdr, &typ]), vec![typ.clone()]);
        let d = fetch_live(&a, "5.6.7.8:7788", None, &base).unwrap();
        let (second, rev) = d.ready.unwrap();
        assert_eq!((rev, d.fetched), ([2; 32], 1));
        assert!(first.join("f0.zdr").is_file() && second.join("f1.zdr").is_file() && first != second);
        // The server stops streaming: nothing is removed under the game.
        let a = serve(1, |_| (404, vec![]));
        assert!(fetch_live(&a, "5.6.7.8:7788", None, &base).unwrap().ready.is_none());
        assert!(first.is_dir() && second.is_dir());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_wrong_file_stops_it() {
        let base = tmp("wrong");
        let list = format!(
            r#"{{"revision":"{}","files":[{{"resource":"r","path":"a.zdr","sha256":"{}","size":4}}]}}"#,
            sha256::hex(&[1; 32]),
            sha256::hex(&sha256::sha256(b"good")),
        );
        let a = serve(1 + TRIES as usize, move |p| if p == "/vimp/stream.json" { (200, list.clone().into_bytes()) } else { (200, b"evil".to_vec()) });
        assert!(fetch(&a, "s", None, &base, true, |_, _, _| {}).unwrap_err().contains("other bytes"));
        assert!(!dir_for(&base, "s").join(".revision").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A server that does not answer does not stop the game: nothing is fetched, and it is said why.
    #[test]
    fn a_server_that_does_not_answer_streams_nothing() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let a = l.local_addr().unwrap();
        drop(l);
        let base = std::env::temp_dir().join(format!("vimp-stream-none-{}", std::process::id()));
        let d = fetch(&a, "nobody", None, &base, true, |_, _, _| {}).unwrap();
        assert!(d.unreachable.is_some() && d.ready.is_none() && d.fetched == 0);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A game that cannot load streamed files downloads none: the server that streams is refused with the reason.
    #[test]
    fn a_game_that_cannot_load_them_downloads_nothing() {
        let base = tmp("cannot");
        let h = sha256::hex(&[7; 32]);
        let list = format!(r#"{{"revision":"{h}","files":[{{"resource":"r","path":"a.zdr","sha256":"{h}","size":9}}]}}"#);
        let a = serve(1, move |_| (200, list.clone().into_bytes()));
        assert!(fetch(&a, "s", None, &base, false, |_, _, _| {}).unwrap_err().contains("cannot load"));
        let a = serve(1, |_| (404, vec![]));
        assert!(fetch(&a, "s", None, &base, false, |_, _, _| {}).is_ok());
        let _ = std::fs::remove_dir_all(&base);
    }
}
