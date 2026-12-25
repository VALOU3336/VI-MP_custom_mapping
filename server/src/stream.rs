//! Streamed assets: the `stream/` folder of each started resource, as in FiveM. A server whose resources have none
//! streams nothing and checks nobody.
//!
//! A resource may carry GTA VI streaming files (RAGE 9: `.zdr` models, `.zft` fragments, `.ztd` textures, `.ztyp`
//! archetypes, `.zmap` placements...) in a `stream/` folder. The game cannot take them once it runs (a new model's
//! archetype must be there before the game reads its archetype files), so the launcher downloads them before it
//! starts the game: `/vimp/stream.json` lists them with their SHA-256 and `/vimp/stream/<sha256>` sends each, read
//! from disk (http.rs). The game loads them from the folder the launcher made (client/vimp_stream.cpp).
//!
//! Two resources cannot stream a file of one name: the first started keeps it. The game's list of vehicles
//! (`vehiclecontent.zmt`) is the exception, since every resource that adds a vehicle carries one: they are sent as
//! one list (vehicle_list.rs).
//!
//! The list has a revision (a SHA-256 of what it holds). A game that loaded streamed files says which revision in
//! KIND_HELLO_STREAM; one with another revision, or none, is put out with a message to join from the launcher.
//! An older client never says it and is let in (it sees the server's maps without the custom models).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use vimp_proto::sha256;

pub use vimp_proto::streamfile::{path_allowed, EXTENSIONS, MAX_PATH};
use vimp_proto::streamfile::{asset_name, platform_path};

use crate::vehicle_list;

/// Defaults of `vimp_stream_max_file_mb` and `vimp_stream_max_total_mb`.
pub const DEFAULT_MAX_FILE_MB: u64 = 64;
pub const DEFAULT_MAX_TOTAL_MB: u64 = 2048;
/// The most files listed.
pub const MAX_FILES: usize = 8192;

/// One streamed file of a started resource.
#[derive(Debug, Clone, PartialEq)]
pub struct StreamFile {
    pub resource: String,
    /// Its path under the resource's `stream/` folder, with `/` (`props/bench.zdr`).
    pub path: String,
    pub disk: PathBuf,
    pub size: u64,
    pub sha: [u8; 32],
}

/// Every streamed file of the started resources, for HTTP and the HELLO_STREAM check. Rebuilt when a resource
/// starts or stops.
#[derive(Debug, Default)]
pub struct StreamIndex {
    pub files: Vec<StreamFile>,
    /// SHA-256 of the list (resource, path and hash of each file, in order). None: nothing streamed.
    pub revision: Option<[u8; 32]>,
    /// `/vimp/stream.json`.
    pub list: String,
    pub by_hash: HashMap<[u8; 32], (PathBuf, u64)>,
    /// The files this server made from several (the vehicle list), sent from memory.
    pub made: HashMap<[u8; 32], Arc<Vec<u8>>>,
}

/// Limits from server.cfg.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Limits {
    pub max_file: u64,
    pub max_total: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { max_file: DEFAULT_MAX_FILE_MB << 20, max_total: DEFAULT_MAX_TOTAL_MB << 20 }
    }
}

/// What a file's hash was, by (path, size, modified time): a resource restart does not read gigabytes again.
#[derive(Debug, Default)]
pub struct HashCache {
    known: HashMap<PathBuf, (u64, Option<SystemTime>, [u8; 32])>,
}

impl HashCache {
    fn hash(&mut self, p: &Path, size: u64, modified: Option<SystemTime>) -> std::io::Result<[u8; 32]> {
        if let Some((s, m, h)) = self.known.get(p) {
            if *s == size && *m == modified && modified.is_some() {
                return Ok(*h);
            }
        }
        let bytes = std::fs::read(p)?;
        let h = sha256::sha256(&bytes);
        self.known.insert(p.to_path_buf(), (size, modified, h));
        Ok(h)
    }
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>, depth: u32) {
    if depth > 8 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let Ok(ft) = e.file_type() else { continue };
        // No links: a resource must not hand out files from elsewhere on the machine.
        if ft.is_symlink() {
            continue;
        }
        let p = e.path();
        if ft.is_dir() {
            walk(root, &p, out, depth + 1);
        } else if ft.is_file() {
            if let Ok(rel) = p.strip_prefix(root) {
                let rel: Vec<String> = rel.components().map(|c| c.as_os_str().to_string_lossy().to_string()).collect();
                out.push((rel.join("/"), p));
            }
        }
    }
}

impl StreamIndex {
    /// The streamed files of `resources` (name, folder), in start order. What is left out, and why, goes to `log`.
    pub fn build(resources: &[(String, PathBuf)], limits: Limits, cache: &mut HashCache, log: &mut Vec<String>) -> StreamIndex {
        let mut files = Vec::new();
        let mut names: HashMap<String, String> = HashMap::new();
        let mut total = 0u64;
        // The vehicle lists after the first one.
        let mut lists = Vec::new();
        'res: for (res, dir) in resources {
            let root = dir.join("stream");
            if !root.is_dir() {
                continue;
            }
            let mut found = Vec::new();
            walk(&root, &root, &mut found, 0);
            for (path, disk) in found {
                let low = path.to_ascii_lowercase();
                if low.ends_with(".md") || low.ends_with(".txt") || low.ends_with(".ini") {
                    continue;
                }
                // A file as an extraction tool names it (`bench.#dr`) goes out under the game's name (`bench.zdr`).
                let path = platform_path(&path);
                let low = path.to_ascii_lowercase();
                if low.ends_with(".zscript") || low.ends_with(".zsc") || low.ends_with(".zascript") {
                    log.push(format!("stream: {res}/stream/{path}: left out (game scripts are not streamed)"));
                    continue;
                }
                if !path_allowed(&path) {
                    log.push(format!("stream: {res}/stream/{path}: left out (not a streaming file type of the game, or a name that is not allowed)"));
                    continue;
                }
                let Ok(meta) = std::fs::metadata(&disk) else { continue };
                let size = meta.len();
                if size == 0 || size > limits.max_file {
                    log.push(format!("stream: {res}/stream/{path}: left out ({size} bytes; the most is {} MB)", limits.max_file >> 20));
                    continue;
                }
                let name = asset_name(&path);
                let more_vehicles = name == vehicle_list::NAME && names.contains_key(&name);
                if let Some(first) = names.get(&name).filter(|_| !more_vehicles) {
                    log.push(format!("stream: {res}/stream/{path}: left out ({name} is already streamed by {first})"));
                    continue;
                }
                if files.len() >= MAX_FILES {
                    log.push(format!("stream: more than {MAX_FILES} files: the rest are left out"));
                    break 'res;
                }
                if total + size > limits.max_total {
                    log.push(format!("stream: over {} MB in all: {res}/stream/{path} and after are left out", limits.max_total >> 20));
                    break 'res;
                }
                let sha = match cache.hash(&disk, size, meta.modified().ok()) {
                    Ok(h) => h,
                    Err(e) => {
                        log.push(format!("stream: {res}/stream/{path}: {e}"));
                        continue;
                    }
                };
                let file = StreamFile { resource: res.clone(), path, disk, size, sha };
                if more_vehicles {
                    lists.push(file);
                    continue;
                }
                names.insert(name, res.clone());
                total += size;
                files.push(file);
            }
        }
        let made = one_vehicle_list(&mut files, lists, log);
        let mut index = Self::of(files);
        if let Some((sha, bytes)) = made {
            index.by_hash.remove(&sha);
            index.made.insert(sha, bytes);
        }
        index
    }

    /// The index of these files.
    pub fn of(files: Vec<StreamFile>) -> StreamIndex {
        if files.is_empty() {
            return StreamIndex { list: "{\"revision\":\"\",\"files\":[]}".into(), ..Default::default() };
        }
        let mut sum = Vec::new();
        let mut items = Vec::new();
        let mut by_hash = HashMap::new();
        for f in &files {
            sum.extend_from_slice(f.resource.as_bytes());
            sum.push(0);
            sum.extend_from_slice(f.path.as_bytes());
            sum.push(0);
            sum.extend_from_slice(&f.sha);
            by_hash.entry(f.sha).or_insert_with(|| (f.disk.clone(), f.size));
            items.push(format!(
                "{{\"resource\":{},\"path\":{},\"sha256\":\"{}\",\"size\":{}}}",
                crate::http::esc(&f.resource),
                crate::http::esc(&f.path),
                sha256::hex(&f.sha),
                f.size
            ));
        }
        let revision = sha256::sha256(&sum);
        let list = format!("{{\"revision\":\"{}\",\"files\":[{}]}}", sha256::hex(&revision), items.join(","));
        StreamIndex { files, revision: Some(revision), list, by_hash, made: HashMap::new() }
    }

    /// Bytes in all.
    pub fn bytes(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }
}

/// Makes one vehicle list of the one in `files` and the `others`, in start order: its entry says the new file, which
/// is returned. A list that cannot be read is left out and said; when that leaves one, it goes out as it is.
fn one_vehicle_list(files: &mut [StreamFile], others: Vec<StreamFile>, log: &mut Vec<String>) -> Option<([u8; 32], Arc<Vec<u8>>)> {
    if others.is_empty() {
        return None;
    }
    let entry = files.iter_mut().find(|f| asset_name(&f.path) == vehicle_list::NAME)?;
    let mut from = vec![entry.clone()];
    from.extend(others);
    let mut lists: Vec<Vec<u8>> = from.iter().map(|f| std::fs::read(&f.disk).unwrap_or_default()).collect();
    while from.len() > 1 {
        match vehicle_list::merge(&lists) {
            Ok((bytes, added)) => {
                let names: Vec<&str> = from.iter().map(|f| f.resource.as_str()).collect();
                log.push(format!("stream: {}: one list from {} ({added} vehicle(s) added to the first)", vehicle_list::NAME, names.join(", ")));
                *entry = StreamFile { sha: sha256::sha256(&bytes), size: bytes.len() as u64, ..from.swap_remove(0) };
                return Some((entry.sha, Arc::new(bytes)));
            }
            Err((i, why)) => {
                let f = from.remove(i);
                lists.remove(i);
                log.push(format!("stream: {}/stream/{}: left out ({why})", f.resource, f.path));
            }
        }
    }
    *entry = from.swap_remove(0);
    None
}

/// What a game's KIND_HELLO_STREAM says against this server's revision: None, let it in; Some(text), put it out.
pub fn check_hello(index: &StreamIndex, body: &[u8]) -> Option<String> {
    let want = index.revision?;
    if body == want {
        return None;
    }
    Some(if body == [0] {
        "Your game could not load this server's custom models and maps (game build other than 1.0.2.1, or a game layer that loads no mods DLL). See vimp_stream.log.".into()
    } else if body.is_empty() {
        "This server streams custom models and maps. Join it from the VI:MP launcher: it downloads them before the game starts.".into()
    } else {
        "This server's custom models and maps changed since the game started. Join again from the VI:MP launcher to get them.".into()
    })
}

/// Shared by the HTTP thread.
pub type Shared = Arc<StreamIndex>;

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("vimp-stream-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn paths() {
        assert!(path_allowed("bench.zdr"));
        assert!(path_allowed("props/plaza_bench-01.ZTYP"));
        assert!(!path_allowed("../x.zdr"));
        assert!(!path_allowed("a/../x.zdr"));
        assert!(!path_allowed("/x.zdr"));
        assert!(!path_allowed("x.exe"));
        assert!(!path_allowed("x"));
        assert!(!path_allowed(".zdr"));
        assert!(!path_allowed("dir/.zdr"));
        assert!(!path_allowed("a b.zdr"));
        assert!(!path_allowed("a\\b.zdr"));
        assert!(!path_allowed(&format!("{}.zdr", "a".repeat(MAX_PATH))));
        assert!(EXTENSIONS.contains(&"zmap") && !EXTENSIONS.contains(&"zscript"));
    }

    #[test]
    fn builds_an_index_with_a_revision() {
        let d = tmp("build");
        let a = d.join("plaza");
        std::fs::create_dir_all(a.join("stream/props")).unwrap();
        std::fs::write(a.join("stream/props/bench.zdr"), b"RSC8bench").unwrap();
        std::fs::write(a.join("stream/props/bench.ztyp"), b"RSC8typ").unwrap();
        std::fs::write(a.join("stream/README.md"), b"notes").unwrap();
        std::fs::write(a.join("stream/run.exe"), b"MZ").unwrap();
        let b = d.join("other");
        std::fs::create_dir_all(b.join("stream")).unwrap();
        std::fs::write(b.join("stream/BENCH.zdr"), b"RSC8dupe").unwrap();
        std::fs::write(b.join("stream/wall.#dr"), b"RSC8wall").unwrap();
        std::fs::write(b.join("stream/logic.zscript"), b"RSC8code").unwrap();
        std::fs::write(b.join("stream/hud.gfx"), b"GFX*").unwrap();
        let none = d.join("none");
        std::fs::create_dir_all(&none).unwrap();
        let res = vec![("plaza".to_string(), a.clone()), ("other".to_string(), b), ("none".to_string(), none)];
        let mut log = Vec::new();
        let mut cache = HashCache::default();
        let i = StreamIndex::build(&res, Limits::default(), &mut cache, &mut log);
        let paths: Vec<_> = i.files.iter().map(|f| format!("{}/{}", f.resource, f.path)).collect();
        assert_eq!(paths, vec!["plaza/props/bench.zdr", "plaza/props/bench.ztyp", "other/hud.gfx", "other/wall.zdr"]);
        assert!(log.iter().any(|l| l.contains("logic.zscript") && l.contains("game scripts")));
        assert!(log.iter().any(|l| l.contains("run.exe")));
        assert!(log.iter().any(|l| l.contains("already streamed by plaza")));
        assert!(i.revision.is_some());
        assert!(i.list.contains("\"path\":\"props/bench.zdr\""));
        assert_eq!(i.bytes(), 28);
        assert_eq!(i.by_hash[&sha256::sha256(b"RSC8bench")].1, 9);
        // The same files again: the same revision. A changed file: another.
        let again = StreamIndex::build(&res, Limits::default(), &mut cache, &mut Vec::new());
        assert_eq!(again.revision, i.revision);
        std::fs::write(a.join("stream/props/bench.zdr"), b"RSC8bench2").unwrap();
        let changed = StreamIndex::build(&res, Limits::default(), &mut cache, &mut Vec::new());
        assert_ne!(changed.revision, i.revision);
        // Limits.
        let small = Limits { max_file: 8, max_total: 1 << 20 };
        let mut log = Vec::new();
        let s = StreamIndex::build(&res[..1], small, &mut cache, &mut log);
        assert_eq!(s.files.len(), 1);
        assert!(log.iter().any(|l| l.contains("bench.zdr: left out")));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn vehicle_lists_become_one() {
        use crate::vehicle_list::tests::{lines, list};
        let d = tmp("vehicles");
        let mut res = Vec::new();
        for (name, body) in [
            ("car-a", list(&["common_vehicle", "a_vehicleinfo"], &[1, 10])),
            ("car-b", list(&["common_vehicle", "b_vehicleinfo"], &[1, 20])),
            ("broken", b"PSIN".to_vec()),
        ] {
            let dir = d.join(name);
            std::fs::create_dir_all(dir.join("stream/addon")).unwrap();
            std::fs::write(dir.join("stream/vehiclecontent.zmt"), body).unwrap();
            std::fs::write(dir.join(format!("stream/addon/{name}.zft")), name).unwrap();
            res.push((name.to_string(), dir));
        }
        let mut log = Vec::new();
        let mut cache = HashCache::default();
        let i = StreamIndex::build(&res, Limits::default(), &mut cache, &mut log);
        assert!(log.iter().any(|l| l.contains("broken/stream/vehiclecontent.zmt: left out")), "{log:?}");
        assert!(log.iter().any(|l| l.contains("one list from car-a, car-b (1 vehicle(s) added to the first)")), "{log:?}");
        // One entry for the list, and every resource's other files.
        assert_eq!(i.files.len(), 4);
        let f = i.files.iter().find(|f| f.path == "vehiclecontent.zmt").unwrap();
        let made = &i.made[&f.sha];
        assert_eq!((made.len() as u64, sha256::sha256(made)), (f.size, f.sha));
        assert!(!i.by_hash.contains_key(&f.sha));
        assert_eq!(lines(made), (vec!["common_vehicle".into(), "a_vehicleinfo".into(), "b_vehicleinfo".into()], vec![1, 10, 20]));
        // The same again: the same revision. One resource alone sends its own file, from disk.
        assert_eq!(StreamIndex::build(&res, Limits::default(), &mut cache, &mut Vec::new()).revision, i.revision);
        let one = StreamIndex::build(&res[..1], Limits::default(), &mut cache, &mut Vec::new());
        assert!(one.made.is_empty() && one.files.iter().all(|f| one.by_hash.contains_key(&f.sha)));
        // The first list cannot be read: the others still make one.
        res.rotate_right(1);
        let i = StreamIndex::build(&res, Limits::default(), &mut cache, &mut Vec::new());
        let f = i.files.iter().find(|f| f.path == "vehiclecontent.zmt").unwrap();
        assert_eq!((f.resource.as_str(), &i.made[&f.sha]), ("car-a", made));
        // And with one left, that one goes out, from disk.
        let i = StreamIndex::build(&res[..2], Limits::default(), &mut cache, &mut Vec::new());
        let f = i.files.iter().find(|f| f.path == "vehiclecontent.zmt").unwrap();
        assert!(i.made.is_empty() && f.resource == "car-a" && i.by_hash.contains_key(&f.sha));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn hello_check() {
        let empty = StreamIndex::of(Vec::new());
        assert!(empty.revision.is_none());
        assert_eq!(empty.list, "{\"revision\":\"\",\"files\":[]}");
        assert!(check_hello(&empty, &[]).is_none());
        assert!(check_hello(&empty, &[1; 32]).is_none());
        let f = StreamFile { resource: "r".into(), path: "a.zdr".into(), disk: "a".into(), size: 1, sha: [7; 32] };
        let i = StreamIndex::of(vec![f]);
        let rev = i.revision.unwrap();
        assert!(check_hello(&i, &rev).is_none());
        assert!(check_hello(&i, &[]).unwrap().contains("launcher"));
        assert!(check_hello(&i, &[1; 32]).unwrap().contains("changed"));
        assert!(check_hello(&i, &[0]).unwrap().contains("could not load"));
        assert!(check_hello(&empty, &[0]).is_none());
    }
}
