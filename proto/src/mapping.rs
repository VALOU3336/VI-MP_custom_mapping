//! Pre-launch publication for GTA6 Mapper exports.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

pub const GAME_BUILD: &str = "xbox-series-1.0.2.1";
pub const GAME_TIMESTAMP: u32 = 1794606036;
pub const HTTP_ROOT: &str = "/vimp/mapping/";
pub const MAX_MANIFEST: usize = 4096;
pub const PLACEMENTS: &str = "mapping.rmp";
pub const FACADES: &str = "mapping.rpfmod";
pub const MAX_PLACEMENTS: usize = 4 << 20;
pub const MAX_FACADES: usize = 16 << 20;
pub type Revision = [u8; 32];

/// Native dependencies that launchers may accept from a game server. The server's manifest
/// identifies the required build. This list, shipped with VI:MP, is the source of trust.
pub struct Dependency {
    pub name: &'static str,
    pub client_key: &'static str,
    pub hash_var: &'static str,
    pub file_var: &'static str,
    sha256: &'static str,
    size: usize,
}

impl Dependency {
    pub fn approved_size(&self, sha256: &str) -> Option<usize> {
        sha256.eq_ignore_ascii_case(self.sha256).then_some(self.size)
    }
}

pub const MAP_LOADER: Dependency = Dependency {
    name: "MapLoader.asi",
    client_key: "mapping_loader",
    hash_var: "vimp_mapping_loader_sha256",
    file_var: "vimp_mapping_loader_file",
    sha256: "3a6ca567bf648f14c1f06753a5f100a6a1679cc39fa7159a32280e164f9b3bfc",
    size: 370688,
};

pub const VICE_HOOK: Dependency = Dependency {
    name: "ViceHook.dll",
    client_key: "mapping_vicehook",
    hash_var: "vimp_mapping_vicehook_sha256",
    file_var: "vimp_mapping_vicehook_file",
    sha256: "d571aabb9c8a4484b10b4f12c00e023dba1fb975e47dbe9b6ac34bfc93e2c284",
    size: 1067008,
};

pub const VICE_HOOK_NOTICES: &str = include_str!("../../third_party/licenses/Mapping-ViceHook-NOTICES.txt");

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str, data: &[u8]) -> File {
        File {
            name: name.into(),
            format: format_for(name).unwrap().0.into(),
            size: data.len(),
            sha256: hex(&sha256(data)),
        }
    }

    fn manifest() -> Manifest {
        Manifest {
            schema: 1,
            release: "suburbs-1".into(),
            game_build: GAME_BUILD.into(),
            runtime: Runtime {
                map_loader_sha256: MAP_LOADER.sha256.into(),
                vice_hook_sha256: VICE_HOOK.sha256.into(),
                vodka_compact_sha256: None,
            },
            files: vec![file(PLACEMENTS, b"MAPLOADER_WORLD 1\n")],
        }
    }

    fn manifest_valid(m: &Manifest) -> bool {
        Manifest::parse(&serde_json::to_vec(m).unwrap()).is_ok()
    }

    #[test]
    fn manifest_requires_supported_files_unique_names_and_compatible_runtime_fields() {
        let mut m = manifest();
        assert!(manifest_valid(&m));
        m.schema = 2;
        assert!(!manifest_valid(&m));
        m.schema = 1;
        m.game_build = "other-build".into();
        assert!(!manifest_valid(&m));
        m.game_build = GAME_BUILD.into();
        m.files.push(file(PLACEMENTS, b"MAPLOADER_WORLD 1\n"));
        assert!(!manifest_valid(&m));
        m.files.pop();
        m.files[0].name = "../mapping.rmp".into();
        assert!(!manifest_valid(&m));
        m.files[0].name = PLACEMENTS.into();
        m.files[0].size = MAX_PLACEMENTS + 1;
        assert!(!manifest_valid(&m));
        m.files[0] = file(PLACEMENTS, b"MAPLOADER_WORLD 1\n");
        m.runtime.map_loader_sha256 = "not-a-sha256".into();
        assert!(!manifest_valid(&m));
        m.runtime.map_loader_sha256 = MAP_LOADER.sha256.into();
        m.files.push(file(FACADES, b"RPF9OVL1"));
        assert!(!manifest_valid(&m));
        m.runtime.vodka_compact_sha256 = Some("1".repeat(64));
        assert!(manifest_valid(&m));
        m.files.remove(0);
        assert!(!manifest_valid(&m));
        assert!(Manifest::parse(&vec![b' '; MAX_MANIFEST + 1]).is_err());
    }

    #[test]
    fn placements_validate_operations_and_reject_bad_coordinates_and_reused_ids() {
        let data = b"MAPLOADER_WORLD 1\r\n# testing\r\nA add 123 31 -21 0 90 0 crate\r\nH hide tree 0 0 0 0.3\r\nR move crate 0 0 0 0.4 0 2 2 2 -90 0 crate\r\n";
        let f = file(PLACEMENTS, data);
        assert!(f.verify(data).is_ok());
        let mut changed = data.to_vec();
        changed[0] = b'X';
        assert!(f.verify(&changed).unwrap_err().contains("SHA-256"));
        for row in [
            "A id 0 0 0 0 0 0 crate",
            "A id 123 NaN 0 0 0 0 crate",
            "A id 123 20001 0 0 0 0 crate",
            "A id 123 0 0 0 0 2 crate",
            "H id tree 0 0 0 0.19",
            "R id crate 0 0 0 0.4 0 2 2 2 0 0 tree",
            "H ../id tree 0 0 0 0.4",
            "A id 123 0 0 0 0 0 crate\nH id crate 0 0 0 0.4",
        ] {
            assert!(verify_placements(format!("MAPLOADER_WORLD 1\n{row}\n").as_bytes()).is_err(), "{row}");
        }
        let oversized = (0..8193).map(|id| format!("H h{id} tree 0 0 0 0.3\n")).collect::<String>();
        assert!(verify_placements(format!("MAPLOADER_WORLD 1\n{oversized}").as_bytes()).is_err());
    }

    fn overlay_bytes(source: &[u8], offsets: &[usize]) -> Vec<u8> {
        let mut data = b"RPF9OVL1".to_vec();
        data.extend((source.len() as u64).to_le_bytes());
        data.extend((offsets.len() as u32).to_le_bytes());
        for &offset in offsets {
            data.extend((offset as u64).to_le_bytes());
            data.extend(4_u32.to_le_bytes());
            data.extend(blake3::hash(&source[offset..offset + 4]).as_bytes());
            data.extend(*b"fake");
        }
        data.extend(*blake3::hash(&data).as_bytes());
        data
    }

    #[test]
    fn facade_overlay_checks_its_checksum_ranges_and_the_original_archive() {
        let mut source = [0; 128];
        source[..4].copy_from_slice(b"9FPR");
        let data = overlay_bytes(&source, &[16, 20, 124]);
        let overlay = Overlay::parse(&data).unwrap();
        assert!(overlay.verify_source(&mut io::Cursor::new(source)).is_ok());
        assert!(overlay.verify_source(&mut io::Cursor::new(&source[..127])).is_err());
        source[20] ^= 1;
        assert!(overlay.verify_source(&mut io::Cursor::new(source)).is_err());

        let mut damaged = data.clone();
        damaged[64] ^= 1;
        assert!(Overlay::parse(&damaged).is_err());
        assert!(Overlay::parse(&data[..data.len() - 1]).is_err());
        for offsets in [&[0][..], &[16, 18], &[20, 16], &[]] {
            assert!(Overlay::parse(&overlay_bytes(&source, offsets)).is_err());
        }
    }


    #[test]
    fn a_mapping_kit_download_requires_the_approved_digest_for_its_role() {
        assert_eq!(MAP_LOADER.approved_size(MAP_LOADER.sha256), Some(370688));
        assert_eq!(VICE_HOOK.approved_size(&VICE_HOOK.sha256.to_ascii_uppercase()), Some(1067008));
        assert_eq!(MAP_LOADER.approved_size(VICE_HOOK.sha256), None);
        assert_eq!(VICE_HOOK.approved_size(MAP_LOADER.sha256), None);
        assert_eq!(MAP_LOADER.approved_size(&hex(&sha256(b"unapproved client binary"))), None);
    }
}

pub struct Export {
    pub placements: PathBuf,
    facades: PathBuf,
    pub manifest: Option<Manifest>,
}

impl Export {
    /// Reads the selected export folder directly. The live mapper layout is retained for existing servers.
    pub fn open(root: &Path) -> Result<Self, String> {
        let flat = root.join(PLACEMENTS);
        let path = root.join("manifest.json");
        if flat.is_file() || path.is_file() {
            if !flat.is_file() {
                return Err(format!("{} is missing from this mapping export", flat.display()));
            }
            let manifest = match std::fs::File::open(&path) {
                Ok(file) => {
                    let mut bytes = Vec::new();
                    file.take(MAX_MANIFEST as u64 + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
                    Some(Manifest::parse_export(&bytes).map_err(|e| format!("{}: {e}", path.display()))?)
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => None,
                Err(e) => return Err(format!("{}: {e}", path.display())),
            };
            return Ok(Self { placements: flat, facades: root.join(FACADES), manifest });
        }
        let placements = root.join("mods").join("CustomMap").join(PLACEMENTS);
        if placements.is_file() {
            return Ok(Self {
                placements,
                facades: root.join("mods").join("MapperFacades").join("files").join(FACADES),
                manifest: None,
            });
        }
        Err(format!("{} has no mapping.rmp. Choose the folder created by Export game", root.display()))
    }

    pub fn entry(&self, name: &str) -> Option<&File> {
        self.manifest.as_ref()?.files.iter().find(|file| file.name == name)
    }

    pub fn facade_path(&self) -> Result<Option<&Path>, String> {
        if self.manifest.is_some() && self.entry(FACADES).is_none() {
            return Ok(None);
        }
        match self.facades.metadata() {
            Ok(meta) if meta.is_file() => Ok(Some(&self.facades)),
            Err(e) if e.kind() == io::ErrorKind::NotFound && self.manifest.is_none() => Ok(None),
            Err(e) => Err(format!("{}: {e}", self.facades.display())),
            Ok(_) => Err(format!("{} must be a facade add-on file", self.facades.display())),
        }
    }

    pub fn verify_kit(&self, runtime: &Runtime) -> Result<(), String> {
        let Some(export) = self.manifest.as_ref().map(|manifest| &manifest.runtime) else { return Ok(()) };
        for (name, want, have) in [
            (MAP_LOADER.name, export.map_loader_sha256.as_str(), runtime.map_loader_sha256.as_str()),
            (VICE_HOOK.name, export.vice_hook_sha256.as_str(), runtime.vice_hook_sha256.as_str()),
            ("VODKA compact", export.vodka_compact_sha256.as_deref().unwrap_or_default(), runtime.vodka_compact_sha256.as_deref().unwrap_or_default()),
        ] {
            if !want.is_empty() && !have.is_empty() && !want.eq_ignore_ascii_case(have) {
                return Err(format!("{name} does not match the version in the export's manifest.json"));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Manifest {
    pub schema: u32,
    pub release: String,
    pub game_build: String,
    #[serde(default)]
    pub runtime: Runtime,
    pub files: Vec<File>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Runtime {
    #[serde(default)]
    pub map_loader_sha256: String,
    #[serde(default)]
    pub vice_hook_sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vodka_compact_sha256: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct File {
    pub name: String,
    pub format: String,
    pub size: usize,
    pub sha256: String,
}

pub fn hex(digest: &Revision) -> String {
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn sha256(bytes: &[u8]) -> Revision {
    Sha256::digest(bytes).into()
}

pub fn parse_digest(s: &str) -> Option<Revision> {
    if s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut digest = [0; 32];
    for (i, byte) in digest.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(digest)
}

/// HTTP header encoding for the existing VI:MP join password.
pub fn password_header(password: &str) -> String {
    password.bytes().map(|b| format!("{b:02x}")).collect()
}

pub fn format_for(name: &str) -> Option<(&'static str, usize)> {
    match name {
        PLACEMENTS => Some(("MAPLOADER_WORLD 1", MAX_PLACEMENTS)),
        FACADES => Some(("RPF9OVL1", MAX_FACADES)),
        _ => None,
    }
}

impl Manifest {
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        let manifest = Self::parse_export(bytes)?;
        if manifest.runtime.map_loader_sha256.is_empty() {
            return Err("server mapping manifest needs the SHA-256 of MapLoader.asi".into());
        }
        if manifest.runtime.vice_hook_sha256.is_empty() {
            return Err("server mapping manifest needs the SHA-256 of the mapper's ViceHook.dll".into());
        }
        if manifest.files.iter().any(|file| file.name == FACADES) != manifest.runtime.vodka_compact_sha256.is_some() {
            return Err("mapping.rpfmod needs the SHA-256 of its VODKA compact runtime".into());
        }
        Ok(manifest)
    }

    fn parse_export(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > MAX_MANIFEST {
            return Err("mapping manifest exceeds its size limit".into());
        }
        let manifest: Self = serde_json::from_slice(bytes).map_err(|e| format!("invalid mapping manifest: {e}"))?;
        if manifest.schema != 1 || manifest.game_build != GAME_BUILD || !word(&manifest.release, 64) {
            return Err("unsupported mapping schema, game build or release name".into());
        }
        if [&manifest.runtime.map_loader_sha256, &manifest.runtime.vice_hook_sha256]
            .into_iter().any(|hash| !hash.is_empty() && parse_digest(hash).is_none())
            || manifest.runtime.vodka_compact_sha256.as_deref().is_some_and(|hash| parse_digest(hash).is_none())
        {
            return Err("invalid runtime SHA-256 in mapping manifest".into());
        }
        let mut files = BTreeSet::new();
        for file in &manifest.files {
            let (format, limit) = format_for(&file.name).ok_or("unsupported file in mapping manifest")?;
            if file.format != format
                || file.size == 0
                || file.size > limit
                || parse_digest(&file.sha256).is_none()
                || !files.insert(file.name.as_str())
            {
                return Err(format!("invalid or duplicate mapping entry: {}", file.name));
            }
        }
        if !files.contains(PLACEMENTS) {
            return Err("mapping manifest needs mapping.rmp".into());
        }
        Ok(manifest)
    }
}

impl File {
    pub fn verify(&self, bytes: &[u8]) -> Result<(), String> {
        if bytes.len() != self.size || Some(sha256(bytes)) != parse_digest(&self.sha256) {
            return Err(format!("{} does not match the size or SHA-256 in the manifest", self.name));
        }
        match self.name.as_str() {
            PLACEMENTS => verify_placements(bytes),
            FACADES => Overlay::parse(bytes).map(|_| ()),
            _ => Err("unsupported mapping file".into()),
        }
    }
}

fn word(s: &str, max: usize) -> bool {
    !s.is_empty() && s.len() <= max && s.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}

fn number(s: &str, min: f32, max: f32) -> bool {
    s.parse::<f32>().is_ok_and(|n| (min..=max).contains(&n))
}

fn point(x: &str, y: &str, z: &str) -> bool {
    [x, y, z].iter().all(|s| number(s, -20000.0, 20000.0))
}

fn verify_placements(bytes: &[u8]) -> Result<(), String> {
    let text = std::str::from_utf8(bytes).map_err(|_| "mapping.rmp is not UTF-8")?;
    let mut lines = text.lines();
    if lines.next() != Some("MAPLOADER_WORLD 1") {
        return Err("mapping.rmp needs the MAPLOADER_WORLD 1 header".into());
    }
    let mut ids = BTreeSet::new();
    for (index, line) in lines.enumerate() {
        let line = line.trim_start_matches([' ', '\t', '\r']);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let bad = || format!("invalid mapping.rmp operation on line {}", index + 2);
        if line.len() > 512 || ids.len() >= 8192 {
            return Err(bad());
        }
        let fields = line.split_ascii_whitespace().collect::<Vec<_>>();
        let valid = match fields.as_slice() {
            ["A", id, key, x, y, z, heading, kind, model] => {
                key.parse::<u64>().is_ok_and(|key| key != 0)
                    && !key.starts_with('+')
                    && point(x, y, z)
                    && number(heading, -360000.0, 360000.0)
                    && matches!(kind.parse::<u8>(), Ok(0 | 1))
                    && word(model, 96)
                    && word(id, 48)
                    && ids.insert(*id)
            }
            ["H", id, model, x, y, z, radius] => {
                word(model, 96) && point(x, y, z) && number(radius, 0.2, 0.9) && word(id, 48) && ids.insert(*id)
            }
            ["R", id, original, x, y, z, radius, key, nx, ny, nz, heading, kind, model] => {
                word(original, 96)
                    && point(x, y, z)
                    && number(radius, 0.2, 0.9)
                    && !key.starts_with('+')
                    && key.parse::<u64>().is_ok_and(|key| key != 0 || model == original)
                    && point(nx, ny, nz)
                    && number(heading, -360000.0, 360000.0)
                    && kind.parse::<u8>() == Ok(0)
                    && word(model, 96)
                    && word(id, 48)
                    && ids.insert(*id)
            }
            _ => false,
        };
        if !valid {
            return Err(bad());
        }
    }
    Ok(())
}

pub struct Overlay {
    source_len: u64,
    blocks: Vec<(u64, u32, Revision)>,
}

impl Overlay {
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        let invalid = || "invalid RPF9OVL1 facade add-on".to_string();
        if !(52..=MAX_FACADES).contains(&bytes.len()) || !bytes.starts_with(b"RPF9OVL1") {
            return Err(invalid());
        }
        let (body, digest) = bytes.split_at(bytes.len() - 32);
        if blake3::hash(body).as_bytes() != digest {
            return Err(invalid());
        }
        let source_len = u64::from_le_bytes(body[8..16].try_into().unwrap());
        let count = u32::from_le_bytes(body[16..20].try_into().unwrap());
        if !(1..=128).contains(&count) || source_len < 16 {
            return Err(invalid());
        }
        let mut remaining = &body[20..];
        let mut end = 16;
        let mut blocks = Vec::new();
        for _ in 0..count {
            let h = remaining.get(..44).ok_or_else(invalid)?;
            let offset = u64::from_le_bytes(h[..8].try_into().unwrap());
            let len = u32::from_le_bytes(h[8..12].try_into().unwrap());
            if offset < end || len == 0 {
                return Err(invalid());
            }
            end = offset
                .checked_add(u64::from(len))
                .filter(|end| *end <= source_len)
                .ok_or_else(invalid)?;
            remaining = remaining.get(44..).and_then(|data| data.get(len as usize..)).ok_or_else(invalid)?;
            blocks.push((offset, len, h[12..44].try_into().unwrap()));
        }
        if !remaining.is_empty() {
            return Err(invalid());
        }
        Ok(Self { source_len, blocks })
    }

    pub fn verify_source(&self, source: &mut (impl Read + Seek)) -> io::Result<()> {
        let mut magic = [0; 4];
        source.seek(SeekFrom::Start(0))?;
        source.read_exact(&mut magic)?;
        if &magic != b"9FPR" || source.seek(SeekFrom::End(0))? != self.source_len {
            return Err(io::Error::other("levels.rpf does not match the facade add-on"));
        }
        let mut buf = [0; 65536];
        for &(offset, len, hash) in &self.blocks {
            source.seek(SeekFrom::Start(offset))?;
            let mut reader = source.take(u64::from(len));
            let mut hasher = blake3::Hasher::new();
            loop {
                let n = reader.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
            }
            if reader.limit() != 0 || hasher.finalize().as_bytes() != &hash {
                return Err(io::Error::other(format!(
                    "levels.rpf does not match the facade block at {offset}"
                )));
            }
        }
        Ok(())
    }
}
