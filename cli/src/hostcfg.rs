//! The server the window hosts: its settings as a FiveM-style server.cfg, which vimp-server reads with
//! `--cfg`. The window's Host server screen edits it; the file can also be edited by hand (lines this
//! does not know, such as `add_ace` or `setr`, are kept as they are).

use std::path::{Path, PathBuf};

use vimp_proto::mapping;
use vimp_proto::{DEFAULT_PORT, DEFAULT_RANGE, DEFAULT_TICK_HZ, MAX_RANGE, MAX_TICK_HZ, MIN_RANGE, MIN_TICK_HZ};

/// Where a hosted server puts freeroam players unless told otherwise: a beach in Vice City.
pub const DEFAULT_SPAWN: &str = "-2283.9,-5936.5,2.9,0";
/// The protocol carries the player count in one byte.
pub const MAX_PLAYERS: u32 = 255;
pub const MAPPING_PINS: [&str; 3] =
    [mapping::MAP_LOADER.hash_var, mapping::VICE_HOOK.hash_var, "vimp_mapping_runtime_sha256"];

pub struct MappingKit {
    pub loader: PathBuf,
    pub vicehook: PathBuf,
    pub runtime: Option<PathBuf>,
}

impl MappingKit {
    fn in_folder(dir: &Path, needs_runtime: bool) -> Option<Self> {
        let find = |name| [dir.join("mods").join(name), dir.join(name)].into_iter().find(|p| p.is_file());
        Some(Self {
            loader: find(mapping::MAP_LOADER.name)?,
            vicehook: find(mapping::VICE_HOOK.name)?,
            runtime: ["vodka-tequesta-compact.exe", "vodka.exe"].into_iter().map(|name| dir.join(name))
                .find(|p| p.is_file() && (!needs_runtime || crate::runtime::file_has(p, "LARP_LEVELS_RPF_PATCH"))),
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct HostCfg {
    pub name: String,
    pub port: u16,
    /// 0.0.0.0 (other PCs may join: the firewall asks once) instead of 127.0.0.1.
    pub lan: bool,
    pub max: u32,
    pub password: String,
    /// x,y,z[,heading]
    pub spawn: String,
    /// vimp_tick_hz: snapshots a second (Advanced).
    pub tick_hz: u16,
    /// vimp_range: metres within which players see each other (Advanced).
    pub range: u32,
    /// The resources folder; empty: `resources` beside server.cfg.
    pub resources: String,
    /// The publication or GTA6 Mapper directory. Empty for an unmodified server map.
    pub mapping: String,
    pub mapping_facades: bool,
    /// `ensure` lines, in order.
    pub ensure: Vec<String>,
    /// `set key value` lines.
    pub convars: Vec<(String, String)>,
    /// Lines kept as they were (setr, sets, add_ace, exec...).
    pub extra: Vec<String>,
}

impl HostCfg {
    pub fn new(name: &str) -> HostCfg {
        HostCfg {
            name: name.to_string(),
            port: DEFAULT_PORT,
            lan: false,
            max: 32,
            password: String::new(),
            spawn: DEFAULT_SPAWN.to_string(),
            tick_hz: DEFAULT_TICK_HZ,
            range: DEFAULT_RANGE as u32,
            resources: String::new(),
            mapping: String::new(),
            mapping_facades: true,
            ensure: Vec::new(),
            convars: Vec::new(),
            extra: Vec::new(),
        }
    }

    /// Reads a server.cfg; what is missing keeps `defaults`.
    pub fn parse(text: &str, defaults: HostCfg) -> HostCfg {
        let mut c = HostCfg { ensure: Vec::new(), convars: Vec::new(), extra: Vec::new(), ..defaults };
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with("//") {
                continue;
            }
            let w = words(line);
            let cmd = w[0].to_ascii_lowercase();
            // `set sv_hostname x` and `sv_hostname x` are the same convar.
            let (key, val) = match (cmd.as_str(), w.len()) {
                ("set", n) if n >= 3 => (w[1].to_ascii_lowercase(), w[2..].join(" ")),
                (k, n) if n >= 2 && k.starts_with("sv_") => (k.to_string(), w[1..].join(" ")),
                _ => (String::new(), String::new()),
            };
            match (cmd.as_str(), key.as_str()) {
                (_, "sv_hostname") => c.name = val,
                (_, "sv_maxclients") => c.max = val.trim().parse().unwrap_or(c.max),
                (_, "sv_password") => c.password = val,
                (_, "vimp_spawn") => c.spawn = val,
                (_, "vimp_resources") => c.resources = val,
                (_, "vimp_mapping") => c.mapping = val,
                (_, "vimp_mapping_facades") => c.mapping_facades = val != "off",
                (_, "vimp_tick_hz") => c.tick_hz = val.trim().parse().unwrap_or(c.tick_hz),
                (_, "vimp_range") => c.range = val.trim().parse::<f32>().map(|r| r.round() as u32).unwrap_or(c.range),
                ("set", _) => c.convars.push((w[1].clone(), val)),
                ("ensure" | "start", _) if w.len() >= 2 => {
                    if !c.ensure.contains(&w[1]) {
                        c.ensure.push(w[1].clone());
                    }
                }
                ("endpoint_add_udp", _) if w.len() >= 2 => {
                    if let Some((ip, port)) = w[1].rsplit_once(':') {
                        c.port = port.parse().unwrap_or(c.port);
                        c.lan = ip != "127.0.0.1" && ip != "localhost";
                    }
                }
                ("endpoint_add_tcp", _) => {}
                _ => c.extra.push(line.to_string()),
            }
        }
        c
    }

    /// The problems that would stop it from being saved, for the screen.
    pub fn check(&self) -> Vec<String> {
        let mut bad = Vec::new();
        if self.name.trim().is_empty() {
            bad.push("Server name: it needs one".to_string());
        }
        if self.name.chars().count() > 64 {
            bad.push("Server name: 64 characters at most".to_string());
        }
        if self.port == 0 {
            bad.push("Port: 1 to 65535".to_string());
        }
        if self.max == 0 || self.max > MAX_PLAYERS {
            bad.push(format!("Max players: 1 to {MAX_PLAYERS}"));
        }
        if self.password.len() > vimp_proto::MAX_PASSWORD {
            bad.push(format!("Password: {} bytes at most", vimp_proto::MAX_PASSWORD));
        }
        if spawn(&self.spawn).is_none() {
            bad.push("Spawn: x, y, z and an optional heading, as numbers".to_string());
        }
        if !(MIN_TICK_HZ..=MAX_TICK_HZ).contains(&self.tick_hz) {
            bad.push(format!("Tick rate: {MIN_TICK_HZ} to {MAX_TICK_HZ} Hz"));
        }
        if !(MIN_RANGE as u32..=MAX_RANGE as u32).contains(&self.range) {
            bad.push(format!("Range: {MIN_RANGE} to {MAX_RANGE} m"));
        }
        if !self.resources.trim().is_empty() && !Path::new(self.resources.trim()).is_dir() {
            bad.push(format!("Resources folder: {} does not exist", self.resources.trim()));
        }
        for r in &self.ensure {
            if !is_word(r) {
                bad.push(format!("Resource \"{r}\": letters, digits, - _ . only"));
            }
        }
        for (k, _) in &self.convars {
            if !is_word(k) {
                bad.push(format!("Convar \"{k}\": letters, digits, - _ . : only"));
            }
        }
        bad
    }

    pub fn to_cfg(&self) -> String {
        let ip = if self.lan { "0.0.0.0" } else { "127.0.0.1" };
        let q = |s: &str| format!("\"{}\"", s.replace('"', "'").replace(['\r', '\n'], " "));
        let mut o = String::new();
        o.push_str("# VI:MP server, written by the window's Host server screen (it keeps lines it does not know).\n");
        o.push_str("# Start it with: vimp host --cfg <this file>, or vimp-server --cfg <this file>\n\n");
        o.push_str(&format!("endpoint_add_tcp \"{ip}:{}\"\nendpoint_add_udp \"{ip}:{}\"\n\n", self.port, self.port));
        o.push_str(&format!("sv_hostname {}\nsv_maxclients {}\n", q(self.name.trim()), self.max));
        if !self.password.is_empty() {
            o.push_str(&format!("set sv_password {}\n", q(&self.password)));
        }
        o.push_str(&format!("set vimp_spawn {}\n", q(self.spawn.trim())));
        // Advanced: only when not the default, so a server.cfg follows a newer default.
        if self.tick_hz != DEFAULT_TICK_HZ {
            o.push_str(&format!("set vimp_tick_hz {}\n", self.tick_hz));
        }
        if self.range != DEFAULT_RANGE as u32 {
            o.push_str(&format!("set vimp_range {}\n", self.range));
        }
        if !self.resources.trim().is_empty() {
            o.push_str(&format!("set vimp_resources {}\n", q(self.resources.trim())));
        }
        if !self.mapping.trim().is_empty() {
            o.push_str(&format!("set vimp_mapping {}\n", q(self.mapping.trim())));
        }
        if !self.mapping_facades {
            o.push_str("set vimp_mapping_facades \"off\"\n");
        }
        if !self.convars.is_empty() {
            o.push('\n');
            for (k, v) in &self.convars {
                o.push_str(&format!("set {k} {}\n", q(v)));
            }
        }
        if !self.extra.is_empty() {
            o.push('\n');
            for l in &self.extra {
                o.push_str(l);
                o.push('\n');
            }
        }
        if !self.ensure.is_empty() {
            o.push('\n');
            for r in &self.ensure {
                o.push_str(&format!("ensure {r}\n"));
            }
        }
        o
    }

    /// The resources folder the server will use.
    pub fn resources_dir(&self, cfg: &Path) -> PathBuf {
        match self.resources.trim() {
            "" => cfg.parent().unwrap_or(Path::new(".")).join("resources"),
            r => PathBuf::from(r),
        }
    }

    /// Reads the selected kit and configures its hashes and any approved server downloads.
    pub fn prepare_mapping(&mut self, cfg: &Path, kit: &str, configured: Option<MappingKit>) -> Result<Option<MappingKit>, String> {
        if self.mapping.is_empty() {
            return Ok(None);
        }
        let folder = cfg.parent().unwrap_or(Path::new(".")).join(&self.mapping);
        let export = mapping::Export::open(&folder)?;
        let needs_runtime = self.mapping_facades && export.facade_path()?.is_some();
        let resolved = if kit.is_empty() {
            let configured = configured.filter(|kit| kit.loader.is_file() && kit.vicehook.is_file());
            if export.manifest.is_some() {
                configured.or_else(|| MappingKit::in_folder(&folder, needs_runtime))
            } else {
                MappingKit::in_folder(&folder, needs_runtime).or(configured)
            }
        } else {
            MappingKit::in_folder(Path::new(kit), needs_runtime)
        };
        let Some(MappingKit { loader, vicehook, runtime }) = resolved else {
            // A server already configured by hand can continue using its pinned kit on another computer.
            let required_pins = if needs_runtime { &MAPPING_PINS[..] } else { &MAPPING_PINS[..2] };
            if kit.is_empty() && required_pins.iter().all(|key| {
                self.convars.iter().rev().find(|(k, _)| k.eq_ignore_ascii_case(key))
                    .is_some_and(|(_, value)| mapping::parse_digest(value).is_some())
            }) {
                return Ok(None);
            }
            return Err("In Mapping kit, choose the folder containing MapLoader.asi and ViceHook.dll. You can reuse it for other exports".into());
        };
        let runtime = runtime.filter(|p| p.is_file());
        if needs_runtime && !runtime.as_ref().is_some_and(|p| crate::runtime::file_has(p, "LARP_LEVELS_RPF_PATCH")) {
            return Err("This export has a facade add-on. Choose the kit containing vodka-tequesta-compact.exe, or select Placements only".into());
        }
        let absolute = |path: PathBuf| std::path::absolute(path).map_err(|e| e.to_string());
        let loader = absolute(loader)?;
        let vicehook = absolute(vicehook)?;
        let runtime = runtime.map(absolute).transpose()?;
        let hashes = mapping::Runtime {
            map_loader_sha256: crate::update::sha256_file(&loader)?,
            vice_hook_sha256: crate::update::sha256_file(&vicehook)?,
            vodka_compact_sha256: runtime.as_ref().filter(|_| needs_runtime).map(|p| crate::update::sha256_file(p)).transpose()?,
        };
        export.verify_kit(&hashes)?;
        self.convars.retain(|(key, _)| {
            !MAPPING_PINS.iter().any(|pin| key.eq_ignore_ascii_case(pin))
                && !key.eq_ignore_ascii_case(mapping::MAP_LOADER.file_var)
                && !key.eq_ignore_ascii_case(mapping::VICE_HOOK.file_var)
        });
        for (dependency, path, sha256) in [
            (mapping::MAP_LOADER, &loader, &hashes.map_loader_sha256),
            (mapping::VICE_HOOK, &vicehook, &hashes.vice_hook_sha256),
        ] {
            if dependency.approved_size(sha256).is_some() {
                self.convars.push((dependency.file_var.to_string(), path.display().to_string()));
            }
        }
        let pins = [Some(hashes.map_loader_sha256), Some(hashes.vice_hook_sha256), hashes.vodka_compact_sha256];
        self.convars.extend(MAPPING_PINS.into_iter().zip(pins).filter_map(|(key, hash)| Some((key.to_string(), hash?))));
        Ok(Some(MappingKit { loader, vicehook, runtime }))
    }
}

fn is_word(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_.:".contains(c))
}

/// x,y,z[,heading]
pub fn spawn(s: &str) -> Option<[f32; 4]> {
    let n: Vec<f32> = s.split(',').map(|x| x.trim().parse().ok()).collect::<Option<_>>()?;
    if n.len() < 3 || n.len() > 4 || n.iter().any(|v| !v.is_finite()) {
        return None;
    }
    Some([n[0], n[1], n[2], n.get(3).copied().unwrap_or(0.0)])
}

/// A cfg line's words; quotes group words (as vimp-server reads them).
pub fn words(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut had = false;
    for c in line.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => cur.push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                had = true;
            }
            None if c.is_whitespace() => {
                if had || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    had = false;
                }
            }
            None => cur.push(c),
        }
    }
    if had || !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// The resources in a folder: folders with an fxmanifest.lua (or __resource.lua), also inside
/// `[category]` folders, sorted by name.
pub fn available(root: &Path) -> Vec<String> {
    fn walk(dir: &Path, depth: u32, out: &mut Vec<String>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if !p.is_dir() {
                continue;
            }
            let n = e.file_name().to_string_lossy().to_string();
            if n.starts_with('[') && n.ends_with(']') {
                if depth < 4 {
                    walk(&p, depth + 1, out);
                }
            } else if p.join("fxmanifest.lua").is_file() || p.join("__resource.lua").is_file() {
                out.push(n);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, 0, &mut out);
    out.sort_by_key(|s| s.to_lowercase());
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_through_server_cfg() {
        let mut c = HostCfg::new("Alex's server");
        c.port = 7790;
        c.lan = true;
        c.max = 12;
        c.password = "hunter \"2\"".into();
        c.tick_hz = 30;
        c.range = 500;
        c.mapping = r"D:\Jeux\Test GTA6 Mapping".into();
        c.mapping_facades = false;
        c.ensure = vec!["chat".into(), "hello".into()];
        c.convars = vec![("game_mode".into(), "freeroam race".into())];
        c.extra = vec!["setr voice_enableUi 0".into(), "add_ace group.admin command allow".into()];
        let text = c.to_cfg();
        assert!(text.contains("endpoint_add_udp \"0.0.0.0:7790\""), "{text}");
        assert!(text.contains("sv_maxclients 12"));
        assert!(text.contains("set vimp_tick_hz 30") && text.contains("set vimp_range 500"), "{text}");
        assert!(text.contains(r#"set vimp_mapping "D:\Jeux\Test GTA6 Mapping""#));
        assert!(text.contains("set vimp_mapping_facades \"off\""));
        assert!(!HostCfg::new("x").to_cfg().contains("vimp_tick_hz"), "defaults are not written");
        let back = HostCfg::parse(&text, HostCfg::new("x"));
        assert_eq!(back, HostCfg { password: "hunter '2'".into(), ..c });
    }

    #[test]
    fn reads_a_hand_written_fivem_cfg() {
        let text = "endpoint_add_tcp \"127.0.0.1:30120\"\nendpoint_add_udp \"127.0.0.1:30120\"\nset sv_hostname \"Leonida RP\"\nsv_maxclients 48\nstart chat\nensure chat\nsets tags \"rp\"\n";
        let c = HostCfg::parse(text, HostCfg::new("x"));
        assert_eq!((c.name.as_str(), c.port, c.lan, c.max), ("Leonida RP", 30120, false, 48));
        assert_eq!(c.ensure, vec!["chat"]);
        assert_eq!(c.extra, vec!["sets tags \"rp\""]);
        assert_eq!(c.spawn, DEFAULT_SPAWN);
    }

    #[test]
    fn prepares_mapper_exports_and_pins_the_kit() {
        let root = std::env::temp_dir().join(format!("vimp-host-mapping-{}", std::process::id()));
        let kit = root.join("GTA6 Mapper");
        let exports = [
            ("mods/CustomMap/mapping.rmp", "MAPLOADER_WORLD 1\n"),
            ("mods/MapperFacades/files/mapping.rpfmod", "facades"),
            ("mods/MapLoader.asi", "map loader"),
            ("mods/ViceHook.dll", "vice hook"),
            ("vodka-tequesta-compact.exe", "LARP_LEVELS_RPF_PATCH"),
        ];
        for (path, bytes) in exports {
            let path = kit.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
        let path = root.join("server.cfg");
        let mut cfg = HostCfg::new("Custom world");
        cfg.mapping = "GTA6 Mapper".into();
        let local = cfg.prepare_mapping(&path, "", None).unwrap().unwrap();
        assert_eq!(local.loader, kit.join("mods/MapLoader.asi"));
        assert_eq!(local.vicehook, kit.join("mods/ViceHook.dll"));
        assert_eq!(local.runtime.as_deref(), Some(kit.join("vodka-tequesta-compact.exe").as_path()));
        assert_eq!(cfg.convars.len(), 3);
        assert!(cfg.convars.iter().all(|(key, value)| MAPPING_PINS.contains(&key.as_str()) && mapping::parse_digest(value).is_some()));

        cfg.mapping_facades = false;
        cfg.prepare_mapping(&path, "", None).unwrap();
        assert_eq!(cfg.convars.len(), 2);
        assert!(cfg.to_cfg().contains("set vimp_mapping_facades \"off\""));

        let direct = root.join("Project - Export");
        std::fs::create_dir(&direct).unwrap();
        let placements = b"MAPLOADER_WORLD 1\n";
        std::fs::write(direct.join(mapping::PLACEMENTS), placements).unwrap();
        std::fs::write(direct.join(mapping::FACADES), b"stale facade").unwrap();
        let manifest = format!(
            r#"{{"schema":1,"gameBuild":"{}","release":"project-1","runtime":{{"mapLoaderSha256":"{}","vodkaCompactSha256":"{}"}},"files":[{{"name":"mapping.rmp","format":"MAPLOADER_WORLD 1","size":{},"sha256":"{}"}}]}}"#,
            mapping::GAME_BUILD,
            crate::update::sha256_file(&local.loader).unwrap(),
            crate::update::sha256_file(local.runtime.as_ref().unwrap()).unwrap(),
            placements.len(),
            mapping::hex(&mapping::sha256(placements)),
        );
        std::fs::write(direct.join("manifest.json"), manifest).unwrap();
        let mut cfg = HostCfg::new("Export folder");
        cfg.mapping = "Project - Export".into();
        let reused = cfg.prepare_mapping(&path, "", Some(local)).unwrap().unwrap();
        assert_eq!(reused.loader, kit.join("mods/MapLoader.asi"));
        assert_eq!(cfg.convars.len(), 2);
        assert!(cfg.to_cfg().contains("set vimp_mapping \"Project - Export\""));
        for name in [mapping::PLACEMENTS, mapping::FACADES, "manifest.json"] {
            std::fs::remove_file(direct.join(name)).unwrap();
        }
        std::fs::remove_dir(direct).unwrap();

        for (path, _) in exports {
            std::fs::remove_file(kit.join(path)).unwrap();
        }
        for path in ["mods/MapperFacades/files", "mods/MapperFacades", "mods/CustomMap", "mods"] {
            std::fs::remove_dir(kit.join(path)).unwrap();
        }
        std::fs::remove_dir(kit).unwrap();
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn bad_settings_are_named() {
        let mut c = HostCfg::new(" ");
        c.port = 0;
        c.max = 0;
        c.spawn = "1,2".into();
        c.ensure = vec!["two words".into()];
        c.tick_hz = 5;
        c.range = 5000;
        let bad = c.check().join("; ");
        for w in ["Server name", "Port", "Max players", "Spawn", "two words", "Tick rate", "Range"] {
            assert!(bad.contains(w), "{bad}");
        }
        assert!(HostCfg::new("ok").check().is_empty());
        assert_eq!(spawn("1, 2.5, -3"), Some([1.0, 2.5, -3.0, 0.0]));
    }

    #[test]
    fn finds_resources_in_categories() {
        let root = std::env::temp_dir().join(format!("vimp-hostcfg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (p, f) in [("chat", "fxmanifest.lua"), ("[voice]/pma-voice", "fxmanifest.lua"), ("old", "__resource.lua"), ("notone", "readme.txt")] {
            std::fs::create_dir_all(root.join(p)).unwrap();
            std::fs::write(root.join(p).join(f), "").unwrap();
        }
        assert_eq!(available(&root), vec!["chat", "old", "pma-voice"]);
        let _ = std::fs::remove_dir_all(&root);
    }
}
