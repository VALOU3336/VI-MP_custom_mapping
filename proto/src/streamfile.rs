//! What a streamed file may be called (server/src/stream.rs lists them, cli/src/streamcache.rs writes them): one
//! rule for both sides.
//!
//! The extensions are GTA VI's own: its executable keeps two tables of them (types 0 to 18 and 64 to 115), and a
//! streamed file's type is its extension. Taken here: every type the game has a store for (so it can load one),
//! except its scripts. Left out: `zscript` (compiled game scripts: a server's scripts are its resources, which run
//! in VI:MP's sandbox, not the game's script machine), the types the game names but has no store for (`zmf`, `zbd`,
//! `zpd`, `zbs`, `zsd`, `zsc`, `zcs`, `zpl`, `znd`...), and nested archives (`rpf`).
//!
//! Taken too, though it is in neither table: `ttpf`, the game's texture banks, which have a loader of their own
//! (client/texture_pools.h).

/// Lower case, without the dot.
pub const EXTENSIONS: &[&str] = &[
    // models and what they are made of
    "zdr", "zft", "zdd", "ztd", "zbn", "zbdr", "zbdd", "zbft", "zvert", "zcd", "zfid", "ztsl",
    // archetypes, placements and other map data
    "ztyp", "zmap", "znv", "zcov", "zsp", "zsm", "zhdat", "zmsk", "zpt", "zkit", "zcg", "zcgc", "zcps",
    // metadata
    "zmt", "zdatb", "zldbmt", "zfc", "zlfc",
    // animation and movement
    "zad", "zas", "zasd", "zascd", "zpm", "zpmd", "zmmd", "zrd", "zjd", "zfd", "zsmam", "mrf",
    // interface movies
    "gfx",
    // texture banks
    "ttpf",
];

/// The longest path of a file under `stream/`, and the longest file name: the game's own path buffer is 250 bytes,
/// with the launcher's cache folder in it.
pub const MAX_PATH: usize = 160;
pub const MAX_NAME: usize = 96;

/// Names Windows keeps for devices, whatever follows the first dot (`nul.zdr` is the device, not a file).
fn device_name(s: &str) -> bool {
    let stem = s.split('.').next().unwrap_or(s).to_ascii_lowercase();
    matches!(stem.as_str(), "con" | "prn" | "aux" | "nul")
        || (stem.len() == 4 && (stem.starts_with("com") || stem.starts_with("lpt")) && stem.as_bytes()[3].is_ascii_digit())
}

fn ok_part(s: &str) -> bool {
    !s.is_empty()
        && !device_name(s)
        && s != "."
        && s != ".."
        && !s.ends_with('.')
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'+' | b'@' | b'^' | b'~'))
}

/// Whether a path under `stream/` is taken: `/` between parts of A-Z a-z 0-9 _ - . + @ ^ ~ (no `..`, no empty
/// part), a file name of at most MAX_NAME with one of EXTENSIONS.
pub fn path_allowed(path: &str) -> bool {
    if path.is_empty() || path.len() > MAX_PATH || !path.split('/').all(ok_part) {
        return false;
    }
    let name = path.rsplit('/').next().unwrap_or(path);
    if name.len() > MAX_NAME {
        return false;
    }
    match name.rsplit_once('.') {
        Some((stem, ext)) => !stem.is_empty() && EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()),
        None => false,
    }
}

/// The file's name as the game knows it (stem and extension, lower case): two files with one name would fight.
pub fn asset_name(path: &str) -> String {
    path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase()
}

/// A file as extraction tools name it for no platform (`bench.#dr`) under the name this game reads (`bench.zdr`);
/// any other path as it is.
pub fn platform_path(path: &str) -> String {
    match path.rsplit_once('.') {
        Some((stem, ext)) if ext.starts_with('#') && !ext[1..].contains('/') => format!("{stem}.z{}", &ext[1..]),
        _ => path.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        assert!(path_allowed("bench.zdr"));
        assert!(!path_allowed("nul.zdr") && !path_allowed("COM1.ztd") && !path_allowed("aux/bench.zdr"));
        assert!(path_allowed("console.zdr") && path_allowed("com10.zdr"));
        assert!(path_allowed("props/plaza_bench-01.ZTYP"));
        assert!(path_allowed("cars/adder+hi.ztd"));
        assert!(path_allowed("anim@heists.zcd"));
        assert!(path_allowed("ui/hud.gfx"));
        assert!(path_allowed("clothes/shirts.ttpf"));
        for bad in ["../x.zdr", "a/../x.zdr", "/x.zdr", "a//x.zdr", "x.dll", "x.asi", "x", ".zdr", "a\\b.zdr", "C:/x.zdr", "x.zdr.", "a b.zdr", "x.zscript", "x.zsc", "x.rpf", "pack.rpf/x.zdr."] {
            assert!(!path_allowed(bad), "{bad}");
        }
        assert!(!path_allowed(&format!("{}.zdr", "a".repeat(MAX_NAME))));
        assert!(!path_allowed(&format!("{}/x.zdr", "a/".repeat(MAX_PATH / 2))));
    }

    #[test]
    fn names() {
        assert_eq!(asset_name("Props/Bench.ZDR"), "bench.zdr");
        assert_eq!(platform_path("props/bench.#dr"), "props/bench.zdr");
        assert_eq!(platform_path("am_electronics.#typ"), "am_electronics.ztyp");
        assert_eq!(platform_path("bench.zdr"), "bench.zdr");
        assert_eq!(platform_path("a.#b/c"), "a.#b/c");
        let mut e = EXTENSIONS.to_vec();
        e.sort();
        e.dedup();
        assert_eq!(e.len(), EXTENSIONS.len(), "an extension twice");
    }
}
