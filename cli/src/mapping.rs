use crate::{runtime, Ctx};
use std::fs::{self, File};
use std::io::{BufReader, Read, Seek, SeekFrom, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use std::sync::Arc;

use rustls::{pki_types::{pem::PemObject, CertificateDer, ServerName}, ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use vimp_proto::mapping::{self, Dependency, Manifest, Overlay, Revision, FACADES, MAP_LOADER, PLACEMENTS, VICE_HOOK};

const MAX_DEPENDENCY: usize = 32 << 20;
const MAX_HTTP_HEADERS: usize = 8192;

pub struct Prepared {
    pub revision: Revision,
    pub game: PathBuf,
    pub placements: PathBuf,
    pub facades: Option<PathBuf>,
    pub loader: Vec<u8>,
    pub vicehook: Vec<u8>,
    pub runtime: runtime::Runtime,
}

struct Downloads<'a> {
    http: &'a JoinHttp,
    prefix: String,
}

impl Downloads<'_> {
    fn file(&self, name: &str, size: usize, progress: impl FnMut(usize, usize)) -> Result<Vec<u8>, String> {
        let endpoint = format!("{}{name}", self.prefix);
        self.http.get("GET", &endpoint, size, Some(size), progress)
    }
}

pub fn prepare(
    ctx: &Ctx,
    rt: &runtime::Runtime,
    game: &Path,
    http: &JoinHttp,
    revision: Revision,
    mut progress: impl FnMut(u8, &str, &str),
) -> Result<Prepared, String> {
    progress(15, "Checking mapping", "Receiving the server's mapping manifest");
    let bytes = http.get(
        "GET",
        "/vimp/mapping/manifest.json",
        mapping::MAX_MANIFEST,
        None,
        |_, _| {},
    )?;
    if mapping::sha256(&bytes) != revision {
        return Err("server mapping changed during connection. Connect again to get the current revision".into());
    }
    let manifest = Manifest::parse(&bytes)?;
    let game = std::path::absolute(game).map_err(|e| format!("cannot resolve game executable: {e}"))?;
    let archive_dir = game.parent().ok_or("cannot locate the game's archives")?;
    let protected_dir = archive_dir
        .canonicalize()
        .map_err(|e| format!("cannot resolve the original game folder: {e}"))?;
    if pe_timestamp(&game).map_err(|e| format!("cannot check the game's build: {e}"))? != mapping::GAME_TIMESTAMP {
        return Err(format!("{} requires GTA VI {}", manifest.release, mapping::GAME_BUILD));
    }
    let mut launch_rt = if let Some(exe) = ctx.get("mapping_runtime") {
        runtime::Runtime::open(Path::new(&exe), Some(runtime::Family::Larp), None, None)?
    } else {
        rt.clone()
    };
    if launch_rt.family != runtime::Family::Larp
        || !launch_rt.variant().starts_with("vodka")
        || launch_rt.loader
        || !runtime::file_has(&launch_rt.exe, "LARP_MODS_DIR")
    {
        return Err("server mappings require a compatible VODKA runtime. Set vimp config mapping_runtime <vodka.exe>".into());
    }
    if let Some(want) = &manifest.runtime.vodka_compact_sha256 {
        if !runtime::file_has(&launch_rt.exe, "LARP_LEVELS_RPF_PATCH") {
            return Err("this mapping includes facades. Set vimp config mapping_runtime <vodka-tequesta-compact.exe>".into());
        }
        if !crate::update::sha256_file(&launch_rt.exe)?.eq_ignore_ascii_case(want) {
            return Err(format!(
                "the installed VODKA compact runtime does not match the server's SHA-256 ({want})"
            ));
        }
    }
    let cache = std::path::absolute(
        ctx.cfg_path
            .parent()
            .filter(|d| !d.as_os_str().is_empty())
            .unwrap_or(Path::new(".")),
    )
    .map_err(|e| format!("cannot locate the VI:MP config directory: {e}"))?
    .join("mapping-cache");
    let revision_hex = mapping::hex(&revision);
    let downloads = Downloads { http, prefix: format!("{}{revision_hex}/", mapping::HTTP_ROOT) };
    let dir = cache.join(revision_hex);
    let mods = dir.join("mods");
    // Test existing ancestors as well, so a linked cache cannot point back to the original game.
    for path in [
        &dir,
        &mods.join("CustomMap"),
        &mods.join("MapLoader.asi"),
        &mods.join("ViceHook.dll"),
        &mods.join("vimp.asi"),
        &mods.join("vimp.ini"),
        &cache.join("trusted-dependencies"),
    ] {
        check_cache_path(path, &protected_dir)?;
    }
    let load_dependency = |dependency: &Dependency, hash: &str, progress: &mut _| {
        let name = dependency.name;
        let candidates = [launch_rt.mods.join(name), rt.mods.join(name), crate::exe_dir().join(name)];
        get_dependency(ctx, dependency, hash, &candidates, &cache, &downloads, progress)
    };
    progress(
        20,
        "Checking mapping dependencies",
        "Verifying MapLoader.asi and ViceHook.dll",
    );
    let loader = load_dependency(&MAP_LOADER, &manifest.runtime.map_loader_sha256, &mut progress)?;
    let vicehook = load_dependency(&VICE_HOOK, &manifest.runtime.vice_hook_sha256, &mut progress)?;
    let total: usize = manifest.files.iter().map(|f| f.size).sum();
    let mut completed = 0;
    let mut facades = None;
    for entry in &manifest.files {
        let path = dir.join(&entry.name);
        check_cache_path(&path, &protected_dir)?;
        let mut cached = true;
        let data = match read_bounded(&path, entry.size).ok().filter(|data| entry.verify(data).is_ok()) {
            Some(data) => data,
            None => {
                cached = false;
                downloads.file(&entry.name, entry.size, |done, size| {
                    let percent = 30 + 43 * (completed + done) / total;
                    progress(
                        percent as u8,
                        "Downloading mapping",
                        &format!("{} · {done} / {size} bytes", entry.name),
                    );
                })?
            }
        };
        entry.verify(&data)?;
        if entry.name == FACADES {
            progress(
                (30 + 43 * (completed + entry.size) / total) as u8,
                "Checking facades",
                "Verifying the local levels.rpf blocks",
            );
            let source = archive_dir.join("levels.rpf");
            let mut archive = File::open(&source).map_err(|e| format!("cannot open {}: {e}", source.display()))?;
            Overlay::parse(&data)?
                .verify_source(&mut archive)
                .map_err(|e| format!("facade add-on: {e}"))?;
            facades = Some(path.clone());
        }
        if !cached {
            publish(&path, &data)?;
        }
        completed += entry.size;
        progress(
            (30 + 43 * completed / total) as u8,
            "Mapping verified",
            &format!(
                "{} · {}",
                entry.name,
                if cached {
                    "verified in cache"
                } else {
                    "downloaded and verified"
                }
            ),
        );
    }
    fs::create_dir_all(mods.join("CustomMap")).map_err(|e| format!("cannot prepare {}: {e}", mods.display()))?;
    let ini = mods.join("vimp.ini");
    if !ini.exists() {
        if let Ok(settings) = fs::read(rt.mods.join("vimp.ini")) {
            publish(&ini, &settings)?;
        }
    }
    launch_rt.mods = mods;
    launch_rt.exe = std::path::absolute(&launch_rt.exe).map_err(|e| format!("cannot resolve VODKA: {e}"))?;
    Ok(Prepared {
        revision,
        game,
        placements: dir.join(PLACEMENTS),
        facades,
        loader,
        vicehook,
        runtime: launch_rt,
    })
}

fn get_dependency(
    ctx: &Ctx,
    dependency: &Dependency,
    want: &str,
    candidates: &[PathBuf],
    cache: &Path,
    downloads: &Downloads<'_>,
    progress: &mut impl FnMut(u8, &str, &str),
) -> Result<Vec<u8>, String> {
    let (name, key) = (dependency.name, dependency.client_key);
    let source = ctx.get(key);
    let expected = mapping::parse_digest(want).ok_or_else(|| format!("invalid {name} SHA-256"))?;
    let verified = |bytes: &[u8]| mapping::sha256(bytes) == expected;
    let local = source
        .iter()
        .filter(|s| !s.starts_with("https://"))
        .map(Path::new)
        .chain(candidates.iter().map(PathBuf::as_path));
    if let Some(data) = local
        .filter_map(|path| read_bounded(path, MAX_DEPENDENCY).ok())
        .find(|data| verified(data))
    {
        return Ok(data);
    }
    let approved_size = dependency.approved_size(want);
    let pinned_locally = ctx.get(&format!("{key}_sha256")).and_then(|s| mapping::parse_digest(&s)) == Some(expected);
    let source_url = source.as_deref().filter(|s| pinned_locally && s.starts_with("https://"));
    let store = cache.join("trusted-dependencies");
    let file = store.join(format!("{}-{name}", mapping::hex(&expected)));
    let percent = if name == MAP_LOADER.name { 22 } else { 26 };
    if approved_size.is_some() || pinned_locally {
        if let Ok(data) = read_bounded(&file, MAX_DEPENDENCY) {
            if verified(&data) {
                progress(
                    percent + 2,
                    "Mapping dependency verified",
                    &format!("{name} · verified in cache"),
                );
                return Ok(data);
            }
        }
    }
    let bytes = match (approved_size, source_url) {
        (Some(size), url) => {
            let result = downloads.file(name, size, |done, total| {
                progress(
                    percent,
                    "Downloading mapping dependencies",
                    &format!("{name} · {done} / {total} bytes"),
                );
            });
            match (result, url) {
                (Ok(bytes), _) => bytes,
                (Err(_), Some(url)) => download_dependency(url).map_err(|e| format!("{name}: {e}"))?,
                (Err(e), None) => return Err(format!("{name} is missing locally and the server could not supply it. {e}")),
            }
        }
        (None, Some(url)) => {
            progress(
                percent,
                "Downloading mapping dependencies",
                &format!("Downloading {name} from the configured HTTPS source"),
            );
            download_dependency(url).map_err(|e| format!("{name}: {e}"))?
        }
        (None, None) => {
            return Err(format!(
                "no local {name} matches the server's SHA-256 ({want}). Set vimp config {key} <local path or trusted HTTPS URL>"
            ));
        }
    };
    if !verified(&bytes) {
        return Err(format!("{name} download does not match the required SHA-256 ({want})"));
    }
    if name == VICE_HOOK.name && approved_size.is_some() {
        publish(&store.join("ViceHook-NOTICES.txt"), mapping::VICE_HOOK_NOTICES.as_bytes())?;
    }
    publish(&file, &bytes)?;
    progress(
        percent + 2,
        "Mapping dependency verified",
        &format!("{name} · downloaded and verified"),
    );
    Ok(bytes)
}

fn download_dependency(url: &str) -> Result<Vec<u8>, String> {
    let curl = if cfg!(windows) { "curl.exe" } else { "curl" };
    let mut cmd = Command::new(curl);
    cmd.args([
        "-q",
        "--fail",
        "--silent",
        "--location",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--max-redirs",
        "4",
        "--max-time",
        "60",
        "--max-filesize",
        &MAX_DEPENDENCY.to_string(),
        "--url",
        url,
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().map_err(|e| format!("cannot start curl: {e}"))?;
    let mut bytes = Vec::new();
    let result = child
        .stdout
        .take()
        .unwrap()
        .take(MAX_DEPENDENCY as u64 + 1)
        .read_to_end(&mut bytes);
    if result.is_err() || bytes.len() > MAX_DEPENDENCY {
        let _ = child.kill();
    }
    let status = child
        .wait()
        .map_err(|e| format!("cannot wait for the dependency download: {e}"))?;
    if result.is_err() || !status.success() || bytes.len() > MAX_DEPENDENCY {
        return Err("could not download from its configured HTTPS URL".into());
    }
    Ok(bytes)
}

pub struct JoinHttp {
    addr: SocketAddr,
    tls: Option<(Arc<ClientConfig>, ServerName<'static>, String)>,
}

trait HttpIo: Read + Write {}
impl<T: Read + Write> HttpIo for T {}

impl JoinHttp {
    pub fn new(ctx: &Ctx, addr: SocketAddr, address: &str, password: Option<&str>) -> Result<Self, String> {
        let tls = if let Some(password) = password {
            let hostname = address.rsplit_once(':').map_or(address, |(host, _)| host);
            let name = ServerName::try_from(hostname.to_string()).map_err(|e| format!("invalid TLS server name: {e}"))?;
            let mut roots = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            if let Some(file) = ctx.get("tls_ca") {
                let certificates = CertificateDer::pem_file_iter(&file).map_err(|e| format!("TLS CA {file}: {e}"))?;
                for certificate in certificates {
                    roots.add(certificate.map_err(|e| format!("TLS CA {file}: {e}"))?)
                        .map_err(|e| format!("TLS CA {file}: {e}"))?;
                }
            }
            let config = ClientConfig::builder().with_root_certificates(roots).with_no_client_auth();
            Some((Arc::new(config), name, mapping::password_header(password)))
        } else {
            None
        };
        Ok(Self { addr, tls })
    }

    pub fn ticket(&self) -> Result<String, String> {
        let bytes = self.get("POST", vimp_proto::JOIN_TICKET_PATH, 64, Some(64), |_, _| {})?;
        let ticket = std::str::from_utf8(&bytes).map_err(|_| "invalid server join ticket")?;
        if mapping::parse_digest(ticket).is_none() {
            return Err("invalid server join ticket".into());
        }
        Ok(ticket.into())
    }

    fn get(
        &self, method: &str, endpoint: &str, limit: usize, expected: Option<usize>,
        mut progress: impl FnMut(usize, usize),
    ) -> Result<Vec<u8>, String> {
    let addr = self.addr;
    let mut fetch = || -> std::io::Result<Vec<u8>> {
        let timeout = Duration::from_secs(5);
        let socket = TcpStream::connect_timeout(&addr, timeout)?;
        socket.set_read_timeout(Some(timeout))?;
        socket.set_write_timeout(Some(timeout))?;
        let control = socket.try_clone()?;
        let mut stream: Box<dyn HttpIo> = if let Some((config, name, _)) = &self.tls {
            let conn = ClientConnection::new(config.clone(), name.clone()).map_err(std::io::Error::other)?;
            Box::new(StreamOwned::new(conn, socket))
        } else {
            Box::new(socket)
        };
        write!(stream, "{method} {endpoint} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Length: 0\r\n")?;
        if let Some((_, _, password)) = &self.tls {
            write!(stream, "X-Vimp-Password: {password}\r\n")?;
        }
        stream.write_all(b"\r\n")?;
        stream.flush()?;
        let mut reader = BufReader::new(stream);
        let mut header = Vec::new();
        let header_deadline = Instant::now() + timeout;
        loop {
            let time = header_deadline.saturating_duration_since(Instant::now());
            if time.is_zero() {
                return Err(std::io::Error::other("mapping HTTP header timed out"));
            }
            if reader.buffer().is_empty() {
                control.set_read_timeout(Some(time))?;
            }
            let mut byte = [0];
            reader.read_exact(&mut byte)?;
            header.push(byte[0]);
            if header.ends_with(b"\r\n\r\n") {
                break;
            }
            if header.len() >= MAX_HTTP_HEADERS {
                return Err(std::io::Error::other("mapping HTTP headers exceed their size limit"));
            }
        }
        let header = std::str::from_utf8(&header).map_err(std::io::Error::other)?;
        let mut lines = header.lines();
        match lines.next().and_then(|line| line.split_ascii_whitespace().nth(1)) {
            Some("200") => {}
            Some("403") => return Err(std::io::Error::other("the server requires HTTPS and the correct password")),
            Some("404") => return Err(std::io::Error::other("mapping revision is unavailable. Connect again")),
            _ => return Err(std::io::Error::other("invalid mapping HTTP status")),
        }
        let size = lines
            .filter_map(|line| line.split_once(':'))
            .find(|(key, _)| key.eq_ignore_ascii_case("Content-Length"))
            .and_then(|(_, size)| size.trim().parse::<usize>().ok())
            .filter(|&size| size != 0 && size <= limit && expected.is_none_or(|n| n == size))
            .ok_or_else(|| std::io::Error::other("missing or unexpected mapping download size"))?;
        let mut bytes = Vec::with_capacity(size);
        let mut buffer = [0; 65536];
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut last_update = Instant::now() - Duration::from_secs(1);
        while bytes.len() < size {
            let time = deadline.saturating_duration_since(Instant::now());
            if time.is_zero() {
                return Err(std::io::Error::other("mapping download timed out"));
            }
            control.set_read_timeout(Some(time.min(timeout)))?;
            let len = (size - bytes.len()).min(buffer.len());
            let got = reader.read(&mut buffer[..len])?;
            if got == 0 {
                return Err(std::io::Error::other("incomplete mapping download"));
            }
            bytes.extend_from_slice(&buffer[..got]);
            if bytes.len() == size || last_update.elapsed() >= Duration::from_millis(100) {
                progress(bytes.len(), size);
                last_update = Instant::now();
            }
        }
        Ok(bytes)
    };
    let transport = if self.tls.is_some() { "HTTPS" } else { "HTTP" };
    fetch().map_err(|e| format!("cannot fetch {endpoint} from {addr} over {transport}: {e}"))
    }
}

fn pe_timestamp(path: &Path) -> std::io::Result<u32> {
    let mut file = File::open(path)?;
    let mut dos = [0; 64];
    file.read_exact(&mut dos)?;
    if &dos[..2] != b"MZ" {
        return Err(std::io::Error::other("invalid game executable"));
    }
    file.seek(SeekFrom::Start(u32::from_le_bytes(dos[60..64].try_into().unwrap()).into()))?;
    let mut pe = [0; 12];
    file.read_exact(&mut pe)?;
    if &pe[..4] != b"PE\0\0" {
        return Err(std::io::Error::other("invalid game executable PE header"));
    }
    Ok(u32::from_le_bytes(pe[8..12].try_into().unwrap()))
}

fn check_cache_path(path: &Path, game: &Path) -> Result<(), String> {
    for ancestor in path.ancestors() {
        match ancestor.canonicalize() {
            Ok(actual) if actual.starts_with(game) => {
                return Err("the VI:MP mapping cache must be outside the original game's folder".into())
            }
            Ok(_) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("cannot resolve {}: {e}", ancestor.display())),
        }
    }
    Err(format!("cannot locate {}", path.display()))
}

fn read_bounded(path: &Path, limit: usize) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|file| file.take(limit as u64 + 1).read_to_end(&mut bytes))
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if bytes.len() > limit {
        return Err(format!("{} exceeds its size limit", path.display()));
    }
    Ok(bytes)
}

pub fn publish(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if read_bounded(path, bytes.len()).is_ok_and(|data| data == bytes) {
        return Ok(());
    }
    let parent = path.parent().ok_or("cannot locate mapping cache directory")?;
    fs::create_dir_all(parent).map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    let temp = parent.join(format!(".{}-{}.part", std::process::id(), crate::now_ms()));
    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&temp)
        .map_err(|e| format!("cannot create {}: {e}", temp.display()))?;
    let result = file.write_all(bytes).and_then(|_| file.sync_all());
    drop(file);
    let result = result.and_then(|_| fs::rename(&temp, path));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
        // A concurrent join can already have published and opened the same file.
        if read_bounded(path, bytes.len()).is_ok_and(|data| data == bytes) {
            return Ok(());
        }
    }
    result.map_err(|e| format!("cannot publish {}: {e}", path.display()))
}
