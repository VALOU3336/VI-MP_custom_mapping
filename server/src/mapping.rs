use crate::resources::ServerCfg;
use std::io::Read;
use std::path::Path;
use vimp_proto::mapping::{self, Dependency, Export, File, Manifest, Revision, Runtime, FACADES, MAP_LOADER, PLACEMENTS, VICE_HOOK};

/// One immutable publication for the life of this server process.
pub struct Publication {
    pub revision: Revision,
    pub release: String,
    manifest: Vec<u8>,
    placements: Vec<u8>,
    facades: Option<Vec<u8>>,
    loader: Option<Vec<u8>>,
    vicehook: Option<Vec<u8>>,
    prefix: String,
    password: Option<String>,
}

impl Publication {
    pub fn load(cfg: &ServerCfg, cfg_path: &Path, password: Option<&str>) -> Result<Option<Self>, String> {
        let Some(dir) = cfg.var("vimp_mapping").filter(|dir| !dir.trim().is_empty()) else {
            return Ok(None);
        };
        let dir = cfg_path.parent().unwrap_or(Path::new(".")).join(dir);
        let export = Export::open(&dir)?;
        let (placements, entry) = load_file(&export.placements, PLACEMENTS, export.entry(PLACEMENTS))?;
        let mut files = vec![entry];
        let mut facades = None;
        if cfg.var("vimp_mapping_facades") != Some("off") {
            if let Some(path) = export.facade_path()? {
                let (bytes, entry) = load_file(path, FACADES, export.entry(FACADES))?;
                files.push(entry);
                facades = Some(bytes);
            }
        }
        let hash = |key, fallback: Option<&str>| -> Result<String, String> {
            let value = cfg.var(key).or(fallback.filter(|value| !value.is_empty()))
                .ok_or_else(|| format!("set {key} in server.cfg"))?;
            mapping::parse_digest(value)
                .map(|d| mapping::hex(&d))
                .ok_or_else(|| format!("{key} needs a SHA-256"))
        };
        let source = export.manifest.as_ref();
        let release = cfg.var("vimp_mapping_release").or_else(|| source.map(|m| m.release.as_str()))
            .unwrap_or("server-mapping").to_string();
        let manifest = Manifest {
            schema: 1,
            release: release.clone(),
            game_build: mapping::GAME_BUILD.to_string(),
            runtime: Runtime {
                map_loader_sha256: hash(MAP_LOADER.hash_var, source.map(|m| m.runtime.map_loader_sha256.as_str()))?,
                vice_hook_sha256: hash(VICE_HOOK.hash_var, source.map(|m| m.runtime.vice_hook_sha256.as_str()))?,
                vodka_compact_sha256: facades.as_ref().map(|_| {
                    hash("vimp_mapping_runtime_sha256", source.and_then(|m| m.runtime.vodka_compact_sha256.as_deref()))
                }).transpose()?,
            },
            files,
        };
        export.verify_kit(&manifest.runtime)?;
        let loader = load_dependency(cfg, cfg_path, &MAP_LOADER, &manifest.runtime.map_loader_sha256)?;
        let vicehook = load_dependency(cfg, cfg_path, &VICE_HOOK, &manifest.runtime.vice_hook_sha256)?;
        let manifest = serde_json::to_vec(&manifest).map_err(|e| e.to_string())?;
        Manifest::parse(&manifest)?;
        let revision = mapping::sha256(&manifest);
        Ok(Some(Self {
            revision,
            release,
            manifest,
            placements,
            facades,
            loader,
            vicehook,
            prefix: format!("{}{}/", mapping::HTTP_ROOT, mapping::hex(&revision)),
            password: password.filter(|p| !p.is_empty()).map(mapping::password_header),
        }))
    }

    pub fn locked(&self) -> bool {
        self.password.is_some()
    }

    pub fn respond(&self, path: &str, password: Option<&str>) -> (&'static str, &'static str, &[u8]) {
        if self.password.is_some() && self.password.as_deref() != password {
            return ("403 Forbidden", "text/plain", b"Incorrect server password");
        }
        if path == "/vimp/mapping/manifest.json" {
            return ("200 OK", "application/json", &self.manifest);
        }
        let bytes = match path.strip_prefix(&self.prefix) {
            Some(PLACEMENTS) => Some(self.placements.as_slice()),
            Some(FACADES) => self.facades.as_deref(),
            Some(name) if name == MAP_LOADER.name => self.loader.as_deref(),
            Some(name) if name == VICE_HOOK.name => self.vicehook.as_deref(),
            Some("ViceHook-NOTICES.txt") if self.vicehook.is_some() => {
                return ("200 OK", "text/plain; charset=utf-8", mapping::VICE_HOOK_NOTICES.as_bytes());
            }
            _ => None,
        };
        match bytes {
            Some(bytes) => ("200 OK", "application/octet-stream", bytes),
            None => ("404 Not Found", "text/plain", b"Mapping file or revision not found"),
        }
    }
}

fn load_dependency(cfg: &ServerCfg, cfg_path: &Path, dependency: &Dependency, hash: &str) -> Result<Option<Vec<u8>>, String> {
    let Some(path) = cfg.var(dependency.file_var).filter(|path| !path.trim().is_empty()) else {
        return Ok(None);
    };
    let size = dependency
        .approved_size(hash)
        .ok_or_else(|| format!("{} requires a VI:MP-approved {} build", dependency.file_var, dependency.name))?;
    let path = cfg_path.parent().unwrap_or(Path::new(".")).join(path);
    let mut bytes = Vec::new();
    std::fs::File::open(&path)
        .and_then(|f| f.take(size as u64 + 1).read_to_end(&mut bytes))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if bytes.len() != size || Some(mapping::sha256(&bytes)) != mapping::parse_digest(hash) {
        return Err(format!(
            "{} does not match the approved {} build",
            path.display(),
            dependency.name
        ));
    }
    Ok(Some(bytes))
}

fn load_file(path: &Path, name: &str, expected: Option<&File>) -> Result<(Vec<u8>, File), String> {
    let (format, limit) = mapping::format_for(name).unwrap();
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(limit as u64 + 1).read_to_end(&mut bytes))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if bytes.is_empty() || bytes.len() > limit {
        return Err(format!(
            "{} is empty or exceeds {limit} bytes",
            path.display()
        ));
    }
    let file = expected.cloned().unwrap_or_else(|| File {
        name: name.into(),
        format: format.into(),
        size: bytes.len(),
        sha256: mapping::hex(&mapping::sha256(&bytes)),
    });
    file.verify(&bytes)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok((bytes, file))
}
