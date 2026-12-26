//! Streamed assets: the `stream/` folder of each started resource, as in FiveM. A server whose resources have none
//! streams nothing and checks nobody.
//!
//! A resource may carry GTA VI streaming files (RAGE 9: `.zdr` models, `.zft` fragments, `.ztd` textures, `.ztyp`
//! archetypes, `.zmap` placements...) in a `stream/` folder. The game cannot take them once it runs (a new model's
//! archetype must be there before the game reads its archetype files), so the launcher downloads them before it
//! starts the game: `/vimp/stream.json` lists them with their SHA-256 and `/vimp/stream/<sha256>` sends each, read
//! from disk (http.rs). The game loads them from the folder the launcher made (client/vimp_stream.cpp).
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
                if let Some(first) = names.get(&name) {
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
                names.insert(name, res.clone());
                total += size;
                files.push(StreamFile { resource: res.clone(), path, disk, size, sha });
            }
        }
        Self::of(files)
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
        StreamIndex { files, revision: Some(revision), list, by_hash }
    }

    /// Bytes in all.
    pub fn bytes(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }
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
        std::fs::write(b.join("stream/shirts.ttpf"), b"RDS5").unwrap();
        let none = d.join("none");
        std::fs::create_dir_all(&none).unwrap();
        let res = vec![("plaza".to_string(), a.clone()), ("other".to_string(), b), ("none".to_string(), none)];
        let mut log = Vec::new();
        let mut cache = HashCache::default();
        let i = StreamIndex::build(&res, Limits::default(), &mut cache, &mut log);
        let paths: Vec<_> = i.files.iter().map(|f| format!("{}/{}", f.resource, f.path)).collect();
        assert_eq!(paths, vec!["plaza/props/bench.zdr", "plaza/props/bench.ztyp", "other/hud.gfx", "other/shirts.ttpf", "other/wall.zdr"]);
        assert!(log.iter().any(|l| l.contains("logic.zscript") && l.contains("game scripts")));
        assert!(log.iter().any(|l| l.contains("run.exe")));
        assert!(log.iter().any(|l| l.contains("already streamed by plaza")));
        assert!(i.revision.is_some());
        assert!(i.list.contains("\"path\":\"props/bench.zdr\""));
        assert_eq!(i.bytes(), 32);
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
