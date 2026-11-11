//! Sync engine tests: a pack-core fixture site served by a tiny_http range server, synced
//! into temporary install roots. No real Workshop, Game or install folder is touched.

use std::{
    collections::BTreeMap,
    fs,
    io::Cursor,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    thread::JoinHandle,
    time::Duration,
};

use pack_core::{
    channel_to_json, encode_manifest, generate_signing_key, limits::MAX_CHANNEL_JSON_BYTES,
    manifest_object_path, pack_object_path, sha256_hex, BlobRef, Channel, Codec, EncodedBlob,
    FileEntry, Manifest, Mode, PackRef, PackWriter, SealedPack, SigningKey,
};
use tempfile::TempDir;

use super::{
    sync, HttpTimeouts, InstalledState, RetrySettings, SyncConfig, SyncMode, SyncOutcome,
    SyncPhase, SyncProgressReport,
};
use crate::{error::BackendError, lock::MaintenanceLock, sync::NoProgress};

const PREFIX: &str = "mods/13thPandemic/";

// ---------------------------------------------------------------------------------------
// Range server
// ---------------------------------------------------------------------------------------

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Served {
    pub(crate) path: String,
    pub(crate) range: Option<(u64, u64)>,
    pub(crate) status: u16,
    pub(crate) bytes: u64,
}

/// How the server misbehaves for requests matching the fault prefix (packs by default).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ServeMode {
    Normal,
    /// Ignore `Range` and always answer 200 with the whole file.
    IgnoreRange,
    /// 206 whose `Content-Range` names another start.
    WrongContentRange,
    /// 206 with one byte more than requested, declared in `Content-Length`.
    WrongContentLength,
    /// 206 without `Content-Length` (chunked) carrying extra bytes after the range.
    TrailingBytes,
    /// Chunked 206 that ends after this many bytes of the requested range.
    Truncate(u64),
    /// `Content-Encoding: gzip` on an otherwise correct response.
    ContentEncoding,
    /// Chunked body (no `Content-Length`), otherwise correct.
    Chunked,
    /// Correct response, delivered `chunk` bytes at a time with a pause before each.
    Drip {
        chunk: usize,
        interval_ms: u64,
    },
}

struct Fault {
    prefix: String,
    mode: ServeMode,
    /// Matching requests left to apply `mode` to.
    budget: usize,
}

#[derive(Default)]
struct Knobs {
    fault: Option<Fault>,
    /// Upcoming requests under this prefix answered with 503.
    fail: Option<(String, usize)>,
    /// `Location` template (`{path}` is replaced) for a 302 on every request not under `alt/`.
    redirect: Option<String>,
}

pub(crate) struct RangeServer {
    pub(crate) url: String,
    log: Arc<Mutex<Vec<Served>>>,
    knobs: Arc<Mutex<Knobs>>,
    /// Upcoming pack requests to answer with 503.
    fail_packs: Arc<AtomicUsize>,
    server: Arc<tiny_http::Server>,
    thread: Option<JoinHandle<()>>,
}

impl RangeServer {
    pub(crate) fn start(site: &Path) -> Self {
        let server = Arc::new(tiny_http::Server::http("127.0.0.1:0").expect("bind test server"));
        let port = server.server_addr().to_ip().expect("ip address").port();
        let log = Arc::new(Mutex::new(Vec::new()));
        let knobs = Arc::new(Mutex::new(Knobs::default()));
        let fail_packs = Arc::new(AtomicUsize::new(0));
        let thread = {
            let (server, log, knobs, fail_packs) = (
                Arc::clone(&server),
                Arc::clone(&log),
                Arc::clone(&knobs),
                Arc::clone(&fail_packs),
            );
            let site = site.to_path_buf();
            std::thread::spawn(move || {
                for request in server.incoming_requests() {
                    // One thread per request, so slow (dripping) bodies do not serialize the
                    // concurrent range workers.
                    let (site, log, knobs, fail_packs) = (
                        site.clone(),
                        Arc::clone(&log),
                        Arc::clone(&knobs),
                        Arc::clone(&fail_packs),
                    );
                    std::thread::spawn(move || serve(&site, request, &knobs, &log, &fail_packs));
                }
            })
        };
        Self {
            url: format!("http://127.0.0.1:{port}"),
            log,
            knobs,
            fail_packs,
            server,
            thread: Some(thread),
        }
    }

    /// Applies `mode` to every pack request until changed.
    fn set_mode(&self, mode: ServeMode) {
        self.set_fault("packs/", mode, usize::MAX);
    }

    fn set_fault(&self, prefix: &str, mode: ServeMode, budget: usize) {
        self.knobs.lock().unwrap().fault = Some(Fault {
            prefix: prefix.to_owned(),
            mode,
            budget,
        });
    }

    fn fail(&self, prefix: &str, count: usize) {
        self.knobs.lock().unwrap().fail = Some((prefix.to_owned(), count));
    }

    fn redirect(&self, template: Option<&str>) {
        self.knobs.lock().unwrap().redirect = template.map(str::to_owned);
    }

    pub(crate) fn take_log(&self) -> Vec<Served> {
        std::mem::take(&mut *self.log.lock().unwrap())
    }
}

impl Drop for RangeServer {
    fn drop(&mut self) {
        self.server.unblock();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn parse_range(value: &str, total: u64) -> Option<(u64, u64)> {
    let (start, end) = value.strip_prefix("bytes=")?.split_once('-')?;
    let start: u64 = start.parse().ok()?;
    let end: u64 = end.parse().ok()?;
    (start <= end && end < total).then_some((start, end + 1))
}

/// A body delivered in small pieces with a pause before each.
struct Drip {
    data: Cursor<Vec<u8>>,
    chunk: usize,
    interval: Duration,
}

impl std::io::Read for Drip {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        std::thread::sleep(self.interval);
        let limit = buffer.len().min(self.chunk);
        self.data.read(&mut buffer[..limit])
    }
}

fn header(name: &str, value: impl AsRef<str>) -> tiny_http::Header {
    tiny_http::Header::from_bytes(name, value.as_ref()).unwrap()
}

fn serve(
    site: &Path,
    request: tiny_http::Request,
    knobs: &Mutex<Knobs>,
    log: &Mutex<Vec<Served>>,
    fail_packs: &AtomicUsize,
) {
    let mut path = request.url().trim_start_matches('/').to_owned();
    let range_header = request
        .headers()
        .iter()
        .find(|header| header.field.equiv("Range"))
        .map(|header| header.value.as_str().to_owned());
    let mut entry = Served {
        path: path.clone(),
        range: None,
        status: 200,
        bytes: 0,
    };
    let is_pack = path.starts_with("packs/");
    let (mode, fail, redirect) = {
        let mut knobs = knobs.lock().unwrap();
        let mut mode = ServeMode::Normal;
        if let Some(fault) = knobs.fault.as_mut() {
            if path.starts_with(&fault.prefix) && fault.budget > 0 {
                fault.budget -= 1;
                mode = fault.mode;
            }
        }
        let mut fail = false;
        if let Some((prefix, count)) = knobs.fail.as_mut() {
            if path.starts_with(prefix.as_str()) && *count > 0 {
                *count -= 1;
                fail = true;
            }
        }
        (mode, fail, knobs.redirect.clone())
    };
    let fail = fail
        || (is_pack
            && fail_packs
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                .is_ok());
    if fail {
        entry.status = 503;
        log.lock().unwrap().push(entry);
        let _ = request.respond(tiny_http::Response::empty(503));
        return;
    }
    if let Some(alt) = path.strip_prefix("alt/") {
        path = alt.to_owned();
    } else if let Some(template) = redirect {
        entry.status = 302;
        log.lock().unwrap().push(entry);
        let response = tiny_http::Response::empty(302)
            .with_header(header("Location", template.replace("{path}", &path)));
        let _ = request.respond(response);
        return;
    }
    let Ok(bytes) = fs::read(site.join(&path)) else {
        entry.status = 404;
        log.lock().unwrap().push(entry);
        let _ = request.respond(tiny_http::Response::empty(404));
        return;
    };
    let total = bytes.len() as u64;
    let range = match &range_header {
        Some(value) if mode != ServeMode::IgnoreRange => parse_range(value, total),
        _ => None,
    };
    let mut headers = Vec::new();
    let (status, mut body) = if let Some((start, end)) = range {
        entry.range = Some((start, end));
        let first = if mode == ServeMode::WrongContentRange {
            start + 1
        } else {
            start
        };
        headers.push(header(
            "Content-Range",
            format!("bytes {first}-{}/{total}", end - 1),
        ));
        (206, bytes[start as usize..end as usize].to_vec())
    } else {
        (200, bytes)
    };
    let mut length = Some(body.len());
    match mode {
        ServeMode::WrongContentLength => {
            body.push(b'!');
            length = Some(body.len());
        }
        ServeMode::TrailingBytes => {
            body.extend_from_slice(b"trailing");
            length = None;
        }
        ServeMode::Truncate(keep) => {
            body.truncate(keep as usize);
            length = None;
        }
        ServeMode::ContentEncoding => headers.push(header("Content-Encoding", "gzip")),
        ServeMode::Chunked => length = None,
        _ => {}
    }
    entry.status = status;
    entry.bytes = body.len() as u64;
    log.lock().unwrap().push(entry);
    let status = tiny_http::StatusCode(status);
    // tiny_http switches to chunked encoding above 32 KiB unless told otherwise; a declared
    // length is always sent as `Content-Length`, like a static file server does.
    let threshold = if length.is_some() { usize::MAX } else { 0 };
    if let ServeMode::Drip { chunk, interval_ms } = mode {
        let drip = Drip {
            data: Cursor::new(body),
            chunk,
            interval: Duration::from_millis(interval_ms),
        };
        let response = tiny_http::Response::new(status, headers, drip, length, None)
            .with_chunked_threshold(threshold);
        let _ = request.respond(response);
    } else {
        let response = tiny_http::Response::new(status, headers, Cursor::new(body), length, None)
            .with_chunked_threshold(threshold);
        let _ = request.respond(response);
    }
}

// ---------------------------------------------------------------------------------------
// Fixture site (publisher behaviour replicated with pack-core)
// ---------------------------------------------------------------------------------------

pub(crate) struct Site {
    dir: PathBuf,
    pub(crate) key: SigningKey,
    blobs: BTreeMap<String, BlobRef>,
    pack_sizes: BTreeMap<String, u64>,
    pack_target: u64,
}

#[derive(Clone)]
pub(crate) struct Spec {
    path: String,
    content: Vec<u8>,
    mode: Mode,
}

pub(crate) fn managed(path: &str, content: impl Into<Vec<u8>>) -> Spec {
    Spec {
        path: format!("{PREFIX}{path}"),
        content: content.into(),
        mode: Mode::Managed,
    }
}

pub(crate) fn seed(path: &str, content: impl Into<Vec<u8>>) -> Spec {
    Spec {
        mode: Mode::Seed,
        ..managed(path, content)
    }
}

/// Deterministic incompressible bytes (stored `raw`).
pub(crate) fn noise(seed: u64, len: usize) -> Vec<u8> {
    let mut state = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
    (0..len)
        .map(|_| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) as u8
        })
        .collect()
}

/// Compressible text (stored `zstd`).
pub(crate) fn text(label: &str, lines: usize) -> Vec<u8> {
    (0..lines)
        .map(|n| format!("{label} line {n}: the quick brown fox jumps over the lazy dog\n"))
        .collect::<String>()
        .into_bytes()
}

/// The publisher's codec rule with zstd level 1 instead of 19, so debug-build tests stay fast
/// (the engine only cares that frames decode to the manifest hash).
fn encode_fast(raw: &[u8]) -> EncodedBlob {
    let compressed = zstd::bulk::compress(raw, 1).unwrap();
    let (codec, data) = if compressed.len() * 100 >= raw.len() * 95 {
        (Codec::Raw, raw.to_vec())
    } else {
        (Codec::Zstd, compressed)
    };
    EncodedBlob {
        sha256: sha256_hex(raw),
        size: raw.len() as u64,
        codec,
        data,
    }
}

pub(crate) struct Published {
    pub(crate) manifest: Manifest,
    pub(crate) new_packs: Vec<String>,
}

impl Site {
    pub(crate) fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            key: generate_signing_key(),
            blobs: BTreeMap::new(),
            pack_sizes: BTreeMap::new(),
            pack_target: 8 * 1024,
        }
    }

    fn write_object(&self, object: &str, bytes: &[u8]) {
        let path = self.dir.join(object);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    fn seal(&mut self, sealed: Vec<SealedPack>, new_packs: &mut Vec<String>) {
        for pack in sealed {
            self.write_object(&pack_object_path(&pack.id), &pack.bytes);
            self.pack_sizes
                .insert(pack.id.clone(), pack.bytes.len() as u64);
            for placed in pack.blobs {
                self.blobs.insert(placed.sha256, placed.blob);
            }
            new_packs.push(pack.id);
        }
    }

    /// Publishes `files` as `release`: only new content goes into new packs.
    pub(crate) fn publish(
        &mut self,
        release: &str,
        published_at: &str,
        files: &[Spec],
    ) -> Published {
        let mut files = files.to_vec();
        files.sort_by(|a, b| a.path.cmp(&b.path));
        let mut writer = PackWriter::with_target_size(self.pack_target);
        let mut new_packs = Vec::new();
        let mut appended = std::collections::BTreeSet::new();
        for file in &files {
            let sha = sha256_hex(&file.content);
            if file.content.is_empty() || self.blobs.contains_key(&sha) || !appended.insert(sha) {
                continue;
            }
            let sealed = writer.append_encoded(encode_fast(&file.content));
            self.seal(sealed, &mut new_packs);
        }
        let sealed = writer.finish().into_iter().collect();
        self.seal(sealed, &mut new_packs);

        let entries: Vec<FileEntry> = files
            .iter()
            .map(|file| {
                let sha256 = sha256_hex(&file.content);
                let blob = if file.content.is_empty() {
                    BlobRef::empty()
                } else {
                    self.blobs[&sha256].clone()
                };
                FileEntry {
                    path: file.path.clone(),
                    size: file.content.len() as u64,
                    sha256,
                    mode: file.mode,
                    blob,
                }
            })
            .collect();
        let packs: std::collections::BTreeSet<&String> = entries
            .iter()
            .filter(|entry| entry.size > 0)
            .map(|entry| &entry.blob.pack)
            .collect();
        let manifest = Manifest {
            format: 1,
            release: release.to_owned(),
            packs: packs
                .into_iter()
                .map(|id| PackRef {
                    id: id.clone(),
                    size: self.pack_sizes[id],
                })
                .collect(),
            files: entries,
        };
        let (bytes, manifest_sha256) = encode_manifest(&manifest).unwrap();
        self.write_object(&manifest_object_path(release), &bytes);
        self.point_channel(release, published_at, &manifest_sha256);
        Published {
            manifest,
            new_packs,
        }
    }

    pub(crate) fn point_channel(&self, release: &str, published_at: &str, manifest_sha256: &str) {
        let mut channel = Channel {
            format: 1,
            release: release.to_owned(),
            manifest: manifest_object_path(release),
            manifest_sha256: manifest_sha256.to_owned(),
            published_at: published_at.to_owned(),
            signature: String::new(),
        };
        channel.sign(&self.key);
        self.write_object("channel/stable.json", &channel_to_json(&channel));
    }
}

// ---------------------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------------------

struct Fixture {
    site: Site,
    server: RangeServer,
    root: PathBuf,
    _temp: TempDir,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let site_dir = temp.path().join("site");
        fs::create_dir_all(&site_dir).unwrap();
        let root = temp.path().join("install root");
        // The caller (Task 4) creates the validated root; sync never does.
        fs::create_dir_all(&root).unwrap();
        let server = RangeServer::start(&site_dir);
        Self {
            site: Site::new(site_dir),
            root,
            server,
            _temp: temp,
        }
    }

    fn config(&self) -> SyncConfig {
        let mut config = SyncConfig::new(self.server.url.clone(), self.site.key.verifying_key());
        config.retry = RetrySettings {
            max_retries: 5,
            base_delay: Duration::from_millis(1),
            max_delay: Duration::from_millis(5),
        };
        config.timeouts = HttpTimeouts {
            connect: Duration::from_secs(5),
            response: Duration::from_secs(10),
            read: Duration::from_secs(10),
            ..HttpTimeouts::default()
        };
        config
    }

    fn sync(&self) -> Result<SyncOutcome, BackendError> {
        self.sync_with(&self.config())
    }

    fn sync_with(&self, config: &SyncConfig) -> Result<SyncOutcome, BackendError> {
        sync(&self.root, config, &NoProgress, &AtomicBool::new(false))
    }

    fn file(&self, path: &str) -> PathBuf {
        let mut location = self.root.clone();
        for component in format!("{PREFIX}{path}").split('/') {
            location.push(component);
        }
        location
    }

    fn write(&self, path: &str, content: &[u8]) {
        let location = self.file(path);
        fs::create_dir_all(location.parent().unwrap()).unwrap();
        fs::write(location, content).unwrap();
    }

    fn read(&self, path: &str) -> Option<Vec<u8>> {
        fs::read(self.file(path)).ok()
    }

    fn installed(&self) -> InstalledState {
        serde_json::from_slice(&fs::read(self.root.join(".pack/installed.json")).unwrap()).unwrap()
    }

    /// Everything under the root except sync state and the launcher's own lock directory.
    fn snapshot(&self) -> BTreeMap<String, Option<Vec<u8>>> {
        let mut out = BTreeMap::new();
        if !self.root.exists() {
            return out;
        }
        let mut stack = vec![self.root.clone()];
        while let Some(dir) = stack.pop() {
            for entry in fs::read_dir(&dir).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                let relative = path
                    .strip_prefix(&self.root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                if relative == ".pack" || relative == format!("{PREFIX}Launcher") {
                    continue;
                }
                if entry.file_type().unwrap().is_dir() {
                    out.insert(relative, None);
                    stack.push(path);
                } else {
                    out.insert(relative, Some(fs::read(&path).unwrap()));
                }
            }
        }
        out
    }

    /// Asserts that every listed file has exactly the listed content.
    fn assert_matches(&self, files: &[Spec]) {
        for file in files {
            let relative = file.path.strip_prefix(PREFIX).unwrap();
            assert_eq!(
                self.read(relative).as_deref(),
                Some(file.content.as_slice()),
                "{relative}"
            );
        }
    }

    fn pack_requests(&self) -> Vec<Served> {
        self.server
            .take_log()
            .into_iter()
            .filter(|served| served.path.starts_with("packs/"))
            .collect()
    }
}

fn release_one() -> Vec<Spec> {
    vec![
        managed("Zomboid/Mods/A/media/a.lua", text("a", 40)),
        managed("Zomboid/Mods/A/media/b.bin", noise(1, 3000)),
        managed("Zomboid/Mods/B/info.txt", text("b", 5)),
        managed("Zomboid/Mods/B/big.bin", noise(2, 20_000)),
        managed("Zomboid/Mods/C/copy1.txt", text("dup", 10)),
        managed("Zomboid/Mods/C/copy2.txt", text("dup", 10)),
        managed("Zomboid/Mods/C/old.txt", text("old", 3)),
        managed("Zomboid/Mods/C/empty.flag", Vec::new()),
        seed("Zomboid/options.ini", b"volume=5\n".to_vec()),
        seed("Zomboid/Lua/settings.lua", text("seed", 2)),
        seed("Zomboid/Lua/empty.lua", Vec::new()),
        managed("Launcher.xml", noise(3, 500)),
    ]
}

fn with(files: &[Spec], changes: impl FnOnce(&mut Vec<Spec>)) -> Vec<Spec> {
    let mut files = files.to_vec();
    changes(&mut files);
    files
}

fn replace(files: &mut Vec<Spec>, spec: Spec) {
    files.retain(|file| file.path != spec.path);
    files.push(spec);
}

fn remove(files: &mut Vec<Spec>, path: &str) {
    let full = format!("{PREFIX}{path}");
    files.retain(|file| file.path != full);
}

fn no_zomboid_files(fixture: &Fixture) -> bool {
    fixture
        .snapshot()
        .keys()
        .all(|path| !path.contains("Zomboid"))
}

// ---------------------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------------------

#[test]
fn fresh_install_writes_every_file_and_records_the_release() {
    let mut fixture = Fixture::new();
    let files = release_one();
    let published = fixture.site.publish("r1", "2026-11-10T10:00:00Z", &files);
    let reports = Mutex::new(Vec::<SyncProgressReport>::new());
    let progress = |report: SyncProgressReport| reports.lock().unwrap().push(report);

    let outcome = sync(
        &fixture.root,
        &fixture.config(),
        &progress,
        &AtomicBool::new(false),
    )
    .expect("fresh install");

    fixture.assert_matches(&files);
    assert_eq!(fixture.read("Zomboid/Mods/C/empty.flag"), Some(Vec::new()));
    assert_eq!(fixture.read("Zomboid/Lua/empty.lua"), Some(Vec::new()));
    assert_eq!(outcome.release, "r1");
    assert_eq!(outcome.placed_files, files.len() as u64);
    assert_eq!(outcome.deleted_files, 0);
    // Duplicate content is fetched once; every new pack is downloaded exactly once.
    let requests = fixture.pack_requests();
    let pack_bytes: u64 = published
        .new_packs
        .iter()
        .map(|id| fixture.site.pack_sizes[id])
        .sum();
    assert_eq!(requests.iter().map(|r| r.bytes).sum::<u64>(), pack_bytes);
    assert_eq!(outcome.downloaded_bytes, pack_bytes);
    assert!(requests.iter().all(|r| r.status == 206));

    let installed = fixture.installed();
    let release = installed.release.expect("installed release");
    assert_eq!(release.release, "r1");
    assert_eq!(release.published_at, "2026-11-10T10:00:00Z");
    assert!(installed.in_progress.is_none());
    let state = fixture.root.join(".pack");
    assert!(state.join("index.json").is_file());
    assert!(!state.join("journal.log").exists());
    assert_eq!(fs::read_dir(state.join("staging")).unwrap().count(), 0);
    assert_eq!(fs::read_dir(state.join("manifests")).unwrap().count(), 1);

    let reports = reports.into_inner().unwrap();
    for phase in [
        SyncPhase::Checking,
        SyncPhase::Scanning,
        SyncPhase::Downloading,
        SyncPhase::Installing,
        SyncPhase::Done,
    ] {
        assert!(reports.iter().any(|r| r.phase == phase), "{phase:?}");
    }
    let last_download = reports
        .iter()
        .rev()
        .find(|r| r.phase == SyncPhase::Downloading)
        .unwrap();
    assert_eq!(last_download.done_bytes, last_download.total_bytes);
    assert_eq!(last_download.done_files, last_download.total_files);

    // A second run is a no-op: no pack bytes, nothing placed.
    let again = fixture.sync().expect("noop sync");
    assert_eq!(again.downloaded_bytes, 0);
    assert_eq!(again.placed_files, 0);
    assert!(fixture.pack_requests().is_empty());
}

#[test]
fn delta_update_fetches_only_the_changed_byte_ranges() {
    let mut fixture = Fixture::new();
    let r1 = release_one();
    fixture.site.publish("r1", "2026-11-10T10:00:00Z", &r1);
    fixture.sync().expect("install r1");
    fixture.server.take_log();

    let r2 = with(&r1, |files| {
        replace(files, managed("Zomboid/Mods/A/media/a.lua", text("a2", 41)));
        replace(files, managed("Zomboid/Mods/B/new.bin", noise(9, 2500)));
        remove(files, "Zomboid/Mods/C/old.txt");
    });
    let published = fixture.site.publish("r2", "2026-11-10T11:00:00Z", &r2);
    // Only the two new blobs were stored, in one new pack.
    assert_eq!(published.new_packs.len(), 1);
    let new_pack = &published.new_packs[0];
    let blob_bytes: u64 = published
        .manifest
        .files
        .iter()
        .filter(|f| &f.blob.pack == new_pack)
        .map(|f| f.blob.length)
        .sum();

    let outcome = fixture.sync().expect("update to r2");
    let requests = fixture.pack_requests();
    assert!(
        requests
            .iter()
            .all(|r| r.path == pack_object_path(new_pack)),
        "{requests:?}"
    );
    assert_eq!(requests.iter().map(|r| r.bytes).sum::<u64>(), blob_bytes);
    assert_eq!(outcome.downloaded_bytes, blob_bytes);
    assert_eq!(outcome.fetched_blobs, 2);
    assert_eq!(outcome.placed_files, 2);
    assert_eq!(outcome.deleted_files, 1);
    fixture.assert_matches(&r2);
    assert_eq!(fixture.read("Zomboid/Mods/C/old.txt"), None);
    assert_eq!(fixture.installed().release.unwrap().release, "r2");

    // A changed file whose new blob sits in the middle of a pack: only its bytes are requested.
    fixture.site.pack_target = 1 << 20;
    let r3 = with(&r2, |files| {
        replace(files, managed("Zomboid/Mods/F/a.bin", noise(31, 3000)));
        replace(files, managed("Zomboid/Mods/F/b.bin", noise(32, 3000)));
        replace(files, managed("Zomboid/Mods/F/c.bin", noise(33, 3000)));
    });
    fixture.site.publish("r3", "2026-11-10T12:00:00Z", &r3);
    fixture.sync().expect("update to r3");
    fixture.server.take_log();
    fixture.write("Zomboid/Mods/F/b.bin", b"damaged by the player");
    let r3_manifest = fixture.site.blobs[&sha256_hex(&noise(32, 3000))].clone();
    fixture.sync().expect("repair b.bin");
    let requests = fixture.pack_requests();
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert_eq!(
        requests[0].range,
        Some((r3_manifest.offset, r3_manifest.end()))
    );
    assert!(r3_manifest.offset > 0);
    fixture.assert_matches(&r3);
}

#[test]
fn tampered_blob_is_rejected_without_touching_the_install() {
    let mut fixture = Fixture::new();
    let r1 = release_one();
    fixture.site.publish("r1", "2026-11-10T10:00:00Z", &r1);
    fixture.sync().expect("install r1");
    let r2 = with(&r1, |files| {
        replace(files, managed("Zomboid/Mods/B/info.txt", noise(5, 900)));
        remove(files, "Zomboid/Mods/C/old.txt");
    });
    let published = fixture.site.publish("r2", "2026-11-10T11:00:00Z", &r2);
    let pack = fixture
        .site
        .dir
        .join(pack_object_path(&published.new_packs[0]));
    let mut bytes = fs::read(&pack).unwrap();
    bytes[10] ^= 0xff;
    fs::write(&pack, bytes).unwrap();
    let before = fixture.snapshot();
    let installed_before = fixture.installed();
    fixture.server.take_log();

    let error = fixture.sync().expect_err("tampered blob");

    assert!(matches!(error, BackendError::PackIntegrity(_)), "{error}");
    assert_eq!(fixture.snapshot(), before);
    assert_eq!(fixture.installed(), installed_before);
    // Verification failures are not retried.
    assert_eq!(fixture.pack_requests().len(), 1);
}

#[test]
fn bad_signature_and_tampered_channel_are_rejected_before_any_change() {
    let mut fixture = Fixture::new();
    fixture
        .site
        .publish("r1", "2026-11-10T10:00:00Z", &release_one());

    let mut wrong_key = fixture.config();
    wrong_key.public_keys = vec![generate_signing_key().verifying_key()];
    let error = fixture.sync_with(&wrong_key).expect_err("wrong key");
    assert!(matches!(error, BackendError::PackIntegrity(_)), "{error}");

    let channel_path = fixture.site.dir.join("channel/stable.json");
    let tampered = String::from_utf8(fs::read(&channel_path).unwrap())
        .unwrap()
        .replace("2026-11-10T10:00:00Z", "2026-11-10T10:00:01Z");
    fs::write(&channel_path, tampered).unwrap();
    let error = fixture.sync().expect_err("tampered channel");
    assert!(matches!(error, BackendError::PackIntegrity(_)), "{error}");

    assert!(no_zomboid_files(&fixture));
    assert!(fixture.pack_requests().is_empty());
    assert!(!fixture.root.join(".pack/installed.json").exists());
}

#[test]
fn a_channel_signed_by_any_configured_key_is_accepted() {
    // Pack key rotation: a launcher shipped with [old, new] accepts channels signed by either.
    let mut fixture = Fixture::new();
    fixture
        .site
        .publish("r1", "2026-11-10T10:00:00Z", &release_one());
    let mut rotated = fixture.config();
    let site_key = rotated.public_keys[0];
    rotated.public_keys = vec![generate_signing_key().verifying_key(), site_key];
    fixture
        .sync_with(&rotated)
        .expect("signed by the second key");
    assert!(fixture.root.join(".pack/installed.json").exists());
}

#[test]
fn tampered_manifest_is_rejected() {
    let mut fixture = Fixture::new();
    fixture
        .site
        .publish("r1", "2026-11-10T10:00:00Z", &release_one());
    let manifest = fixture.site.dir.join(manifest_object_path("r1"));
    let mut bytes = fs::read(&manifest).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    fs::write(&manifest, bytes).unwrap();
    let error = fixture.sync().expect_err("tampered manifest");
    assert!(matches!(error, BackendError::PackIntegrity(_)), "{error}");
    assert!(no_zomboid_files(&fixture));
}

#[test]
fn downgrade_is_refused_unless_allowed() {
    let mut fixture = Fixture::new();
    let r1 = release_one();
    let p1 = fixture.site.publish("r1", "2026-11-10T10:00:00Z", &r1);
    let r2 = with(&r1, |files| {
        replace(files, managed("Zomboid/Mods/B/info.txt", text("b2", 6)));
    });
    fixture.site.publish("r2", "2026-11-10T11:00:00Z", &r2);
    fixture.sync().expect("install r2");

    // An old (validly signed) channel is replayed.
    let (_, r1_sha) = encode_manifest(&p1.manifest).unwrap();
    fixture
        .site
        .point_channel("r1", "2026-11-10T10:00:00Z", &r1_sha);
    let before = fixture.snapshot();
    let error = fixture.sync().expect_err("downgrade");
    assert!(
        matches!(error, BackendError::PackDowngrade { .. }),
        "{error}"
    );
    assert_eq!(fixture.snapshot(), before);
    assert_eq!(fixture.installed().release.unwrap().release, "r2");

    let mut allow = fixture.config();
    allow.allow_downgrade = true;
    let outcome = fixture.sync_with(&allow).expect("allowed downgrade");
    assert_eq!(outcome.release, "r1");
    fixture.assert_matches(&r1);
}

#[test]
fn interrupted_commit_resumes_to_the_target_release() {
    let mut fixture = Fixture::new();
    let r1 = release_one();
    fixture.site.publish("r1", "2026-11-10T10:00:00Z", &r1);
    fixture.sync().expect("install r1");
    let r2 = with(&r1, |files| {
        replace(files, managed("Zomboid/Mods/A/media/a.lua", text("a2", 50)));
        replace(files, managed("Zomboid/Mods/B/big.bin", noise(7, 9000)));
        replace(files, managed("Zomboid/Mods/D/one.txt", text("d1", 4)));
        replace(files, managed("Zomboid/Mods/D/two.txt", text("d2", 4)));
        replace(files, managed("Zomboid/Mods/D/three.txt", text("dup", 10)));
        remove(files, "Zomboid/Mods/C/old.txt");
    });
    fixture.site.publish("r2", "2026-11-10T11:00:00Z", &r2);

    let mut failing = fixture.config();
    failing.fail_after_placements = Some(2);
    let error = fixture.sync_with(&failing).expect_err("injected failure");
    assert!(error.to_string().contains("injected"), "{error}");
    let interrupted = fixture.installed();
    assert_eq!(interrupted.release.as_ref().unwrap().release, "r1");
    assert_eq!(interrupted.in_progress.as_ref().unwrap().release, "r2");
    let journal = fs::read_to_string(fixture.root.join(".pack/journal.log")).unwrap();
    assert!(journal.contains("delete mods/13thPandemic/Zomboid/Mods/C/old.txt"));
    assert_eq!(journal.matches("place ").count(), 2);
    fixture.server.take_log();

    let outcome = fixture.sync().expect("resume");
    assert!(outcome.resumed);
    assert_eq!(outcome.release, "r2");
    // Everything still needed was staged and verified: no pack bytes again.
    assert!(fixture.pack_requests().is_empty());
    fixture.assert_matches(&r2);
    assert_eq!(fixture.read("Zomboid/Mods/C/old.txt"), None);
    let installed = fixture.installed();
    assert_eq!(installed.release.unwrap().release, "r2");
    assert!(installed.in_progress.is_none());
    assert!(!fixture.root.join(".pack/journal.log").exists());
}

#[test]
fn interrupted_commit_is_finished_before_moving_to_a_newer_release() {
    let mut fixture = Fixture::new();
    let r1 = release_one();
    fixture.site.publish("r1", "2026-11-10T10:00:00Z", &r1);
    fixture.sync().expect("install r1");
    let r2 = with(&r1, |files| {
        replace(
            files,
            managed("Zomboid/Mods/E/only_r2.txt", text("r2 only", 3)),
        );
        replace(files, managed("Zomboid/Mods/E/later.txt", text("later", 3)));
    });
    fixture.site.publish("r2", "2026-11-10T11:00:00Z", &r2);
    let mut failing = fixture.config();
    failing.fail_after_placements = Some(1);
    fixture.sync_with(&failing).expect_err("injected failure");
    let placed = [
        fixture.read("Zomboid/Mods/E/only_r2.txt").is_some(),
        fixture.read("Zomboid/Mods/E/later.txt").is_some(),
    ];
    assert_eq!(placed.iter().filter(|placed| **placed).count(), 1);

    // r3 drops both again: they must be removed, which needs r2 to have been finished.
    fixture.site.publish("r3", "2026-11-10T12:00:00Z", &r1);
    let outcome = fixture.sync().expect("finish r2, then r3");
    assert!(outcome.resumed);
    assert_eq!(outcome.release, "r3");
    assert_eq!(fixture.read("Zomboid/Mods/E/only_r2.txt"), None);
    assert_eq!(fixture.read("Zomboid/Mods/E/later.txt"), None);
    fixture.assert_matches(&r1);
}

#[test]
fn seed_files_survive_player_edits_and_missing_seeds_are_restored() {
    let mut fixture = Fixture::new();
    let r1 = release_one();
    fixture.site.publish("r1", "2026-11-10T10:00:00Z", &r1);
    fixture.sync().expect("install r1");
    fixture.write("Zomboid/options.ini", b"volume=9\nplayer=edit\n");
    fs::remove_file(fixture.file("Zomboid/Lua/settings.lua")).unwrap();

    let r2 = with(&r1, |files| {
        replace(files, seed("Zomboid/options.ini", b"volume=7\n".to_vec()));
    });
    fixture.site.publish("r2", "2026-11-10T11:00:00Z", &r2);
    fixture.sync().expect("update");

    assert_eq!(
        fixture.read("Zomboid/options.ini"),
        Some(b"volume=9\nplayer=edit\n".to_vec())
    );
    assert_eq!(
        fixture.read("Zomboid/Lua/settings.lua"),
        Some(text("seed", 2))
    );

    // A seed dropped from the release is never deleted, even when unmodified.
    let r3 = with(&r2, |files| remove(files, "Zomboid/Lua/settings.lua"));
    fixture.site.publish("r3", "2026-11-10T12:00:00Z", &r3);
    fixture.sync().expect("update r3");
    assert_eq!(
        fixture.read("Zomboid/Lua/settings.lua"),
        Some(text("seed", 2))
    );
}

#[test]
fn modified_managed_files_are_repaired_and_verify_mode_ignores_the_index() {
    let mut fixture = Fixture::new();
    let r1 = release_one();
    fixture.site.publish("r1", "2026-11-10T10:00:00Z", &r1);
    fixture.sync().expect("install r1");

    // Size change: the index misses, the file is re-hashed and repaired.
    fixture.write("Zomboid/Mods/B/info.txt", b"player edit");
    let outcome = fixture.sync().expect("repair");
    assert_eq!(outcome.placed_files, 1);
    fixture.assert_matches(&r1);

    // Same size and restored mtime: the index vouches for it; only Verify notices.
    let location = fixture.file("Zomboid/Mods/A/media/a.lua");
    let mtime = fs::metadata(&location).unwrap().modified().unwrap();
    let mut forged = text("a", 40);
    forged[0] ^= 0x20;
    fs::write(&location, &forged).unwrap();
    fs::File::options()
        .write(true)
        .open(&location)
        .unwrap()
        .set_modified(mtime)
        .unwrap();
    let outcome = fixture.sync().expect("normal sync trusts the index");
    assert_eq!(outcome.placed_files, 0);
    assert_eq!(fixture.read("Zomboid/Mods/A/media/a.lua"), Some(forged));

    let mut verify = fixture.config();
    verify.mode = SyncMode::Verify;
    let outcome = fixture.sync_with(&verify).expect("verify");
    assert_eq!(outcome.placed_files, 1);
    fixture.assert_matches(&r1);
}

#[test]
fn removed_files_are_deleted_only_when_unmodified() {
    let mut fixture = Fixture::new();
    let r1 = release_one();
    fixture.site.publish("r1", "2026-11-10T10:00:00Z", &r1);
    fixture.sync().expect("install r1");
    fixture.write("Zomboid/Mods/A/media/b.bin", b"player changed this");

    let r2 = with(&r1, |files| {
        remove(files, "Zomboid/Mods/C/old.txt");
        remove(files, "Zomboid/Mods/A/media/b.bin");
    });
    fixture.site.publish("r2", "2026-11-10T11:00:00Z", &r2);
    let outcome = fixture.sync().expect("update");

    assert_eq!(outcome.deleted_files, 1);
    assert_eq!(fixture.read("Zomboid/Mods/C/old.txt"), None);
    assert_eq!(
        fixture.read("Zomboid/Mods/A/media/b.bin"),
        Some(b"player changed this".to_vec())
    );
    fixture.assert_matches(&r2);
}

#[test]
fn files_outside_the_manifests_are_never_touched() {
    let mut fixture = Fixture::new();
    fixture.write("Zomboid/Saves/Multiplayer/world/map_1.bin", &noise(11, 300));
    fixture.write("Zomboid/console.txt", b"log");
    fixture.write("Zomboid/Mods/A/media/player_extra.lua", b"mine");
    fixture.write("Launcher/optimizations.json", b"{}");
    fs::create_dir_all(fixture.root.join("unrelated")).unwrap();
    fs::write(fixture.root.join("unrelated/file.txt"), b"x").unwrap();
    let untracked = [
        "Zomboid/Saves/Multiplayer/world/map_1.bin",
        "Zomboid/console.txt",
        "Zomboid/Mods/A/media/player_extra.lua",
        "Launcher/optimizations.json",
    ];
    let before: Vec<_> = untracked.iter().map(|path| fixture.read(path)).collect();

    let r1 = release_one();
    fixture.site.publish("r1", "2026-11-10T10:00:00Z", &r1);
    fixture.sync().expect("install");
    let r2 = with(&r1, |files| {
        files.retain(|file| !file.path.contains("/Mods/A/"));
    });
    fixture.site.publish("r2", "2026-11-10T11:00:00Z", &r2);
    fixture.sync().expect("update removing mod A");

    let after: Vec<_> = untracked.iter().map(|path| fixture.read(path)).collect();
    assert_eq!(before, after);
    assert_eq!(
        fs::read(fixture.root.join("unrelated/file.txt")).unwrap(),
        b"x"
    );
    assert_eq!(fixture.read("Zomboid/Mods/A/media/a.lua"), None);
    // Mod A's folder holds a player file, so it stays; nothing else of it is left.
    assert!(fixture.file("Zomboid/Mods/A/media").is_dir());
}

#[test]
fn folders_emptied_by_deletes_are_removed() {
    let mut fixture = Fixture::new();
    let r1 = release_one();
    fixture.site.publish("r1", "2026-11-10T10:00:00Z", &r1);
    fixture.sync().expect("install");
    let r2 = with(&r1, |files| {
        files.retain(|file| !file.path.contains("/Mods/A/"));
    });
    fixture.site.publish("r2", "2026-11-10T11:00:00Z", &r2);
    fixture.sync().expect("update removing mod A");
    assert!(!fixture.file("Zomboid/Mods/A").exists());
    assert!(fixture.file("Zomboid/Mods/B").is_dir());
    fixture.assert_matches(&r2);
}

#[test]
fn empty_files_are_created_and_managed_ones_truncated() {
    let mut fixture = Fixture::new();
    fixture.write("Zomboid/Mods/C/empty.flag", b"not empty");
    fixture.write("Zomboid/Lua/empty.lua", b"player seed");
    let r1 = release_one();
    fixture.site.publish("r1", "2026-11-10T10:00:00Z", &r1);
    fixture.sync().expect("install");
    assert_eq!(fixture.read("Zomboid/Mods/C/empty.flag"), Some(Vec::new()));
    // An existing seed is kept even if the release's seed is empty.
    assert_eq!(
        fixture.read("Zomboid/Lua/empty.lua"),
        Some(b"player seed".to_vec())
    );
}

#[test]
fn file_and_directory_swaps_across_releases() {
    let mut fixture = Fixture::new();
    let r1 = vec![
        managed("Zomboid/Mods/X/data", text("x as file", 2)),
        managed("Zomboid/Mods/Y/dir/a.txt", text("y a", 2)),
        managed("Zomboid/Mods/Y/dir/sub/b.txt", text("y b", 2)),
        managed("Zomboid/Mods/Z/keep.txt", text("z", 2)),
    ];
    fixture.site.publish("r1", "2026-11-10T10:00:00Z", &r1);
    fixture.sync().expect("install r1");

    let r2 = vec![
        managed("Zomboid/Mods/X/data/inner.txt", text("x as dir", 2)),
        managed("Zomboid/Mods/Y/dir", text("y as file", 2)),
        managed("Zomboid/Mods/Z/keep.txt", text("z", 2)),
    ];
    fixture.site.publish("r2", "2026-11-10T11:00:00Z", &r2);
    fixture.sync().expect("swap");
    fixture.assert_matches(&r2);
    assert!(fixture.file("Zomboid/Mods/Y/dir").is_file());

    // A player file inside a folder that must become a file blocks the update, unchanged.
    let r3 = vec![
        managed("Zomboid/Mods/X/data", text("x as file again", 2)),
        managed("Zomboid/Mods/Z/keep.txt", text("z", 2)),
    ];
    fixture.write("Zomboid/Mods/X/data/player.txt", b"mine");
    fixture.site.publish("r3", "2026-11-10T12:00:00Z", &r3);
    let before = fixture.snapshot();
    let error = fixture.sync().expect_err("blocked by player file");
    assert!(matches!(error, BackendError::PackConflict(_)), "{error}");
    assert_eq!(fixture.snapshot(), before);

    // Without the player file the swap back works.
    fs::remove_file(fixture.file("Zomboid/Mods/X/data/player.txt")).unwrap();
    fixture.sync().expect("swap back");
    fixture.assert_matches(&r3);

    // A player file where a folder must go also blocks, unchanged.
    let r4 = vec![
        managed("Zomboid/Mods/Q/sub/file.txt", text("q", 2)),
        managed("Zomboid/Mods/Z/keep.txt", text("z", 2)),
    ];
    fixture.write("Zomboid/Mods/Q/sub", b"player file named like a folder");
    fixture.site.publish("r4", "2026-11-10T13:00:00Z", &r4);
    let before = fixture.snapshot();
    let error = fixture.sync().expect_err("blocked by player file");
    assert!(matches!(error, BackendError::PackConflict(_)), "{error}");
    assert_eq!(fixture.snapshot(), before);
}

#[test]
fn http_200_to_a_partial_range_is_rejected_but_accepted_for_whole_packs() {
    let mut fixture = Fixture::new();
    let r1 = release_one();
    fixture.site.publish("r1", "2026-11-10T10:00:00Z", &r1);
    fixture.server.set_mode(ServeMode::IgnoreRange);
    // Fresh install: every range is a whole pack, so a 200 with the full body is acceptable.
    fixture.sync().expect("whole-pack ranges");
    fixture.assert_matches(&r1);

    // Damage one file whose blob sits after another blob in its pack: its range is partial.
    let pack_of_b = fixture.site.blobs[&sha256_hex(&noise(1, 3000))].clone();
    assert!(
        pack_of_b.offset > 0,
        "fixture: b.bin is not first in its pack"
    );
    fixture.write("Zomboid/Mods/A/media/b.bin", b"damaged");
    let before = fixture.snapshot();
    let error = fixture.sync().expect_err("200 for a partial range");
    assert!(matches!(error, BackendError::Network(_)), "{error}");
    assert!(error.to_string().contains("ignored the Range"), "{error}");
    assert_eq!(fixture.snapshot(), before);

    fixture.server.set_mode(ServeMode::Normal);
    fixture.sync().expect("repair with a real range server");
    fixture.assert_matches(&r1);
}

#[test]
fn transient_server_errors_are_retried() {
    let mut fixture = Fixture::new();
    let r1 = release_one();
    fixture.site.publish("r1", "2026-11-10T10:00:00Z", &r1);
    fixture.server.fail_packs.store(3, Ordering::SeqCst);
    fixture.sync().expect("retries succeed");
    fixture.assert_matches(&r1);

    let r2 = with(&r1, |files| {
        replace(files, managed("Zomboid/Mods/B/info.txt", text("b3", 7)));
    });
    fixture.site.publish("r2", "2026-11-10T11:00:00Z", &r2);
    fixture.server.take_log();
    fixture.server.fail_packs.store(100, Ordering::SeqCst);
    let error = fixture.sync().expect_err("retries exhausted");
    assert!(matches!(error, BackendError::Network(_)), "{error}");
    // 1 attempt + 5 retries.
    assert_eq!(fixture.pack_requests().len(), 6);
    fixture.assert_matches(&r1);
}

#[test]
fn cancellation_leaves_a_resumable_state() {
    let mut fixture = Fixture::new();
    let r1 = release_one();
    let published = fixture.site.publish("r1", "2026-11-10T10:00:00Z", &r1);
    let cancel = AtomicBool::new(false);
    let progress = |report: SyncProgressReport| {
        if report.phase == SyncPhase::Downloading && report.done_files > 0 {
            cancel.store(true, Ordering::SeqCst);
        }
    };
    let mut config = fixture.config();
    config.concurrency = 1;
    let error = sync(&fixture.root, &config, &progress, &cancel).expect_err("cancelled");
    assert!(matches!(error, BackendError::Cancelled), "{error}");
    assert!(no_zomboid_files(&fixture));
    assert!(!fixture.root.join(".pack/installed.json").exists());
    let staged: Vec<_> = fs::read_dir(fixture.root.join(".pack/staging"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(!staged.is_empty());
    assert!(staged.iter().all(|name| !name.ends_with(".part")));
    assert!(!fixture.pack_requests().is_empty());
    let all_packs: u64 = published
        .new_packs
        .iter()
        .map(|id| fixture.site.pack_sizes[id])
        .sum();

    let outcome = fixture.sync().expect("resume after cancel");
    assert!(outcome.reused_blobs >= 1);
    assert!(outcome.downloaded_bytes < all_packs);
    fixture.assert_matches(&r1);
}

#[test]
fn staged_blob_corrupted_between_runs_is_refetched() {
    let mut fixture = Fixture::new();
    let r1 = release_one();
    fixture.site.publish("r1", "2026-11-10T10:00:00Z", &r1);
    let content = text("a", 40);
    let staging = fixture.root.join(".pack/staging");
    fs::create_dir_all(&staging).unwrap();
    let mut wrong = content.clone();
    wrong[3] ^= 1;
    fs::write(staging.join(sha256_hex(&content)), wrong).unwrap();
    let outcome = fixture.sync().expect("install");
    assert_eq!(outcome.reused_blobs, 0);
    fixture.assert_matches(&r1);
}

#[test]
fn sync_refuses_while_maintenance_holds_the_lock() {
    let mut fixture = Fixture::new();
    fixture
        .site
        .publish("r1", "2026-11-10T10:00:00Z", &release_one());
    fs::create_dir_all(&fixture.root).unwrap();
    let lock = MaintenanceLock::acquire(&fixture.root).expect("lock");
    let error = fixture.sync().expect_err("busy");
    assert!(matches!(error, BackendError::MaintenanceBusy), "{error}");
    drop(lock);
    fixture.sync().expect("after release");
}

#[cfg(unix)]
#[test]
fn symlinked_pack_directories_are_refused() {
    let mut fixture = Fixture::new();
    fixture
        .site
        .publish("r1", "2026-11-10T10:00:00Z", &release_one());
    let outside = fixture.root.parent().unwrap().join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::create_dir_all(fixture.file("Zomboid")).unwrap();
    std::os::unix::fs::symlink(&outside, fixture.file("Zomboid/Mods")).unwrap();
    let error = fixture.sync().expect_err("symlink");
    assert!(matches!(error, BackendError::InvalidPath(_)), "{error}");
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
}

#[test]
fn large_files_stream_through_staging() {
    let mut fixture = Fixture::new();
    // Several MiB in both codecs, bigger than the HTTP and hashing buffers.
    let files = vec![
        managed("Zomboid/Mods/L/raw.bin", noise(21, 5 * 1024 * 1024 + 7)),
        managed("Zomboid/Mods/L/text.txt", text("large", 120_000)),
    ];
    fixture.site.pack_target = 64 * 1024 * 1024;
    fixture.site.publish("r1", "2026-11-10T10:00:00Z", &files);
    fixture.sync().expect("install");
    fixture.assert_matches(&files);
}

#[test]
fn installed_release_and_channel_can_be_read_without_the_lock() {
    let mut fixture = Fixture::new();
    assert_eq!(super::installed_release(&fixture.root).unwrap(), None);
    fixture
        .site
        .publish("r1", "2026-11-10T10:00:00Z", &release_one());
    let channel = super::fetch_channel(&fixture.config()).expect("channel");
    assert_eq!(channel.release, "r1");
    fixture.sync().expect("install");
    let _lock = MaintenanceLock::acquire(&fixture.root).expect("lock");
    let installed = super::installed_release(&fixture.root).unwrap().unwrap();
    assert_eq!(installed.release.unwrap().release, "r1");
}

// ---------------------------------------------------------------------------------------
// Review round 1: interrupted updates, cancellation, HTTP contract, commit edge cases
// ---------------------------------------------------------------------------------------

const T10: &str = "2026-11-10T10:00:00Z";
const T11: &str = "2026-11-10T11:00:00Z";
const T12: &str = "2026-11-10T12:00:00Z";
const T13: &str = "2026-11-10T13:00:00Z";

fn manifest_sha(published: &Published) -> String {
    encode_manifest(&published.manifest).unwrap().1
}

fn staging_names(fixture: &Fixture) -> Vec<String> {
    fs::read_dir(fixture.root.join(".pack/staging"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect()
}

fn clear_staging(fixture: &Fixture) {
    for entry in fs::read_dir(fixture.root.join(".pack/staging")).unwrap() {
        fs::remove_file(entry.unwrap().path()).unwrap();
    }
}

/// Runs `sync` with `cancel` set from another thread after `after`.
fn sync_cancelled_after(
    fixture: &Fixture,
    config: &SyncConfig,
    after: Duration,
) -> (Result<SyncOutcome, BackendError>, Duration) {
    let cancel = AtomicBool::new(false);
    let started = std::time::Instant::now();
    let result = std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(after);
            cancel.store(true, Ordering::SeqCst);
        });
        sync(&fixture.root, config, &NoProgress, &cancel)
    });
    (result, started.elapsed())
}

#[test]
fn interrupted_update_superseded_by_a_newer_release_never_needs_the_abandoned_packs() {
    let mut fixture = Fixture::new();
    let r1 = release_one();
    fixture.site.publish("r1", T10, &r1);
    fixture.sync().expect("install r1");
    let r2_only = [
        "Zomboid/Mods/E/one.txt",
        "Zomboid/Mods/E/two.txt",
        "Zomboid/Mods/E/three.txt",
        "Zomboid/Mods/E/four.txt",
    ];
    let r2 = with(&r1, |files| {
        replace(files, managed("Zomboid/Mods/B/info.txt", text("b r2", 9)));
        for (n, path) in r2_only.iter().enumerate() {
            replace(files, managed(path, text(&format!("r2 file {n}"), 3)));
        }
    });
    let p2 = fixture.site.publish("r2", T11, &r2);
    // Five placements; the commit dies after four.
    let mut failing = fixture.config();
    failing.fail_after_placements = Some(4);
    fixture.sync_with(&failing).expect_err("injected failure");
    let placed: Vec<&str> = r2_only
        .iter()
        .copied()
        .filter(|path| fixture.read(path).is_some())
        .collect();
    assert!(placed.len() >= 3, "{placed:?}");
    // The player deletes one file r2 placed and edits another.
    fs::remove_file(fixture.file(placed[0])).unwrap();
    fixture.write(placed[1], b"player edit of an r2 file");
    // The publisher prunes r2 and nothing of it is left in staging.
    for id in &p2.new_packs {
        fs::remove_file(fixture.site.dir.join(pack_object_path(id))).unwrap();
    }
    clear_staging(&fixture);
    let r3 = with(&r1, |files| {
        replace(files, managed("Zomboid/Mods/N/new.txt", text("r3 new", 4)));
    });
    fixture.site.publish("r3", T12, &r3);
    fixture.server.take_log();

    let outcome = fixture.sync().expect("r3 despite the abandoned, pruned r2");

    assert!(outcome.resumed);
    assert_eq!(outcome.release, "r3");
    let requests = fixture.pack_requests();
    assert!(
        requests
            .iter()
            .all(|r| r.status == 206
                && !p2.new_packs.iter().any(|id| r.path == pack_object_path(id))),
        "{requests:?}"
    );
    fixture.assert_matches(&r3);
    for path in r2_only.iter().filter(|path| **path != placed[1]) {
        assert_eq!(fixture.read(path), None, "{path}");
    }
    assert_eq!(
        fixture.read(placed[1]),
        Some(b"player edit of an r2 file".to_vec())
    );
    let installed = fixture.installed();
    assert_eq!(installed.release.unwrap().release, "r3");
    assert!(installed.in_progress.is_none());
    assert!(installed.interrupted.is_empty());
    assert_eq!(
        fs::read_dir(fixture.root.join(".pack/manifests"))
            .unwrap()
            .count(),
        1
    );
}

#[test]
fn a_chain_of_interrupted_updates_is_remembered_until_a_commit_finishes() {
    let mut fixture = Fixture::new();
    let r1 = release_one();
    fixture.site.publish("r1", T10, &r1);
    fixture.sync().expect("install r1");
    let r2 = with(&r1, |files| {
        replace(files, managed("Zomboid/Mods/E/a.txt", text("e a", 3)));
        replace(files, managed("Zomboid/Mods/E/b.txt", text("e b", 3)));
    });
    let p2 = fixture.site.publish("r2", T11, &r2);
    let mut failing = fixture.config();
    failing.fail_after_placements = Some(1);
    fixture.sync_with(&failing).expect_err("r2 interrupted");

    let r3 = with(&r1, |files| {
        replace(files, managed("Zomboid/Mods/F/a.txt", text("f a", 3)));
        replace(files, managed("Zomboid/Mods/F/b.txt", text("f b", 3)));
    });
    fixture.site.publish("r3", T12, &r3);
    fixture.sync_with(&failing).expect_err("r3 interrupted");
    let installed = fixture.installed();
    assert_eq!(installed.release.as_ref().unwrap().release, "r1");
    assert_eq!(installed.in_progress.as_ref().unwrap().release, "r3");
    assert_eq!(installed.interrupted.len(), 1);
    assert_eq!(installed.interrupted[0].manifest_sha256, manifest_sha(&p2));
    // The pending r2 files were unmodified, so r3's commit already removed them.
    assert!(!fixture.file("Zomboid/Mods/E").exists());
    assert!(fixture.file("Zomboid/Mods/F").is_dir());

    fixture.site.publish("r4", T13, &r1);
    let outcome = fixture.sync().expect("r4");
    assert!(outcome.resumed);
    fixture.assert_matches(&r1);
    assert!(!fixture.file("Zomboid/Mods/E").exists());
    assert!(!fixture.file("Zomboid/Mods/F").exists());
    let installed = fixture.installed();
    assert_eq!(installed.release.unwrap().release, "r4");
    assert!(installed.in_progress.is_none() && installed.interrupted.is_empty());
}

#[test]
fn transient_failure_loading_an_interrupted_manifest_fails_the_sync() {
    let mut fixture = Fixture::new();
    let r1 = release_one();
    fixture.site.publish("r1", T10, &r1);
    fixture.sync().expect("install r1");
    let r2 = with(&r1, |files| {
        replace(files, managed("Zomboid/Mods/E/one.txt", text("e one", 3)));
        replace(files, managed("Zomboid/Mods/E/two.txt", text("e two", 3)));
    });
    let p2 = fixture.site.publish("r2", T11, &r2);
    let mut failing = fixture.config();
    failing.fail_after_placements = Some(1);
    fixture.sync_with(&failing).expect_err("r2 interrupted");
    let leftover = ["Zomboid/Mods/E/one.txt", "Zomboid/Mods/E/two.txt"]
        .into_iter()
        .find(|path| fixture.read(path).is_some())
        .unwrap();
    // The stored r2 manifest is lost and the server is briefly failing.
    fs::remove_file(
        fixture
            .root
            .join(format!(".pack/manifests/{}.json.zst", manifest_sha(&p2))),
    )
    .unwrap();
    fixture.site.publish("r3", T12, &r1);
    fixture.server.fail("manifests/", usize::MAX);
    let before = fixture.snapshot();
    let installed_before = fixture.installed();

    let error = fixture.sync().expect_err("transient manifest failure");
    assert!(matches!(error, BackendError::Network(_)), "{error}");
    assert_eq!(fixture.snapshot(), before);
    assert_eq!(fixture.installed(), installed_before);

    // Once the server answers that r2 is gone (404), r3 installs; the file r2 left behind
    // cannot be proven unmodified any more, so it is kept rather than deleted.
    fixture.server.fail("manifests/", 0);
    fs::remove_file(fixture.site.dir.join(manifest_object_path("r2"))).unwrap();
    let outcome = fixture.sync().expect("r3");
    assert_eq!(outcome.release, "r3");
    fixture.assert_matches(&r1);
    assert!(fixture.read(leftover).is_some());
    assert!(fixture.installed().interrupted.is_empty());
}

#[test]
fn removed_files_edited_with_a_preserved_mtime_are_kept() {
    let mut fixture = Fixture::new();
    let r1 = release_one();
    fixture.site.publish("r1", T10, &r1);
    fixture.sync().expect("install r1");
    // Same size, mtime restored: the index would vouch for the old hash.
    let location = fixture.file("Zomboid/Mods/C/old.txt");
    let mtime = fs::metadata(&location).unwrap().modified().unwrap();
    let mut edited = text("old", 3);
    edited[0] ^= 0x20;
    fs::write(&location, &edited).unwrap();
    fs::File::options()
        .write(true)
        .open(&location)
        .unwrap()
        .set_modified(mtime)
        .unwrap();
    let r2 = with(&r1, |files| remove(files, "Zomboid/Mods/C/old.txt"));
    fixture.site.publish("r2", T11, &r2);

    let outcome = fixture.sync().expect("update");

    assert_eq!(outcome.deleted_files, 0);
    assert_eq!(fixture.read("Zomboid/Mods/C/old.txt"), Some(edited));
    fixture.assert_matches(&r2);
}

fn big_release() -> Vec<Spec> {
    vec![
        managed("Zomboid/Mods/L/big.bin", noise(41, 4 * 1024 * 1024)),
        managed("Zomboid/Mods/L/small.txt", text("small", 3)),
    ]
}

#[test]
fn cancel_interrupts_a_blob_mid_stream() {
    let mut fixture = Fixture::new();
    fixture.site.pack_target = 64 * 1024 * 1024;
    let files = big_release();
    fixture.site.publish("r1", T10, &files);
    // About 2.6 s for the whole 4 MiB blob.
    fixture.server.set_mode(ServeMode::Drip {
        chunk: 16 * 1024,
        interval_ms: 10,
    });

    let (result, elapsed) =
        sync_cancelled_after(&fixture, &fixture.config(), Duration::from_millis(400));

    let error = result.expect_err("cancelled");
    assert!(matches!(error, BackendError::Cancelled), "{error}");
    assert!(elapsed < Duration::from_millis(1500), "{elapsed:?}");
    assert!(no_zomboid_files(&fixture));
    fixture.server.set_mode(ServeMode::Normal);
    fixture.sync().expect("after cancel");
    fixture.assert_matches(&files);
}

#[test]
fn a_failing_worker_stops_the_others_mid_blob() {
    let mut fixture = Fixture::new();
    fixture.site.pack_target = 64 * 1024 * 1024;
    let big = fixture.site.publish("r0", T10, &big_release());
    let mut files = big_release();
    files.push(managed("Zomboid/Mods/M/other.bin", noise(42, 5000)));
    let published = fixture.site.publish("r1", T11, &files);
    let (big_pack, missing_pack) = (&big.new_packs[0], &published.new_packs[0]);
    fs::remove_file(fixture.site.dir.join(pack_object_path(missing_pack))).unwrap();
    fixture.server.set_fault(
        &pack_object_path(big_pack),
        ServeMode::Drip {
            chunk: 16 * 1024,
            interval_ms: 10,
        },
        usize::MAX,
    );

    let started = std::time::Instant::now();
    let error = fixture.sync().expect_err("missing pack");

    assert!(matches!(error, BackendError::Network(_)), "{error}");
    assert!(error.to_string().contains("404"), "{error}");
    assert!(
        started.elapsed() < Duration::from_millis(1500),
        "{:?}",
        started.elapsed()
    );
    assert!(no_zomboid_files(&fixture));
}

#[test]
fn retry_backoff_is_cancellable() {
    let mut fixture = Fixture::new();
    fixture.site.publish("r1", T10, &release_one());
    fixture.server.fail("channel/", usize::MAX);
    let mut config = fixture.config();
    config.retry = RetrySettings {
        max_retries: 5,
        base_delay: Duration::from_secs(10),
        max_delay: Duration::from_secs(10),
    };

    let (result, elapsed) = sync_cancelled_after(&fixture, &config, Duration::from_millis(200));

    let error = result.expect_err("cancelled");
    assert!(matches!(error, BackendError::Cancelled), "{error}");
    assert!(elapsed < Duration::from_secs(2), "{elapsed:?}");
}

#[test]
fn stalled_downloads_are_aborted_and_retried() {
    let mut fixture = Fixture::new();
    fixture.site.pack_target = 64 * 1024 * 1024;
    let files = big_release();
    fixture.site.publish("r1", T10, &files);
    // About 200 KB/s, under the 256 KiB per 300 ms floor configured below.
    fixture.server.set_mode(ServeMode::Drip {
        chunk: 4096,
        interval_ms: 20,
    });
    let mut config = fixture.config();
    config.retry.max_retries = 2;
    config.timeouts.stall_window = Duration::from_millis(300);
    config.timeouts.stall_min_bytes = 256 * 1024;

    let error = fixture.sync_with(&config).expect_err("stalled");

    assert!(matches!(error, BackendError::Network(_)), "{error}");
    assert!(error.to_string().contains("stalled"), "{error}");
    assert_eq!(fixture.pack_requests().len(), 3);
    assert!(no_zomboid_files(&fixture));
    fixture.server.set_mode(ServeMode::Normal);
    fixture.sync_with(&config).expect("normal speed");
    fixture.assert_matches(&files);
}

#[test]
fn http_contract_violations_are_refused_without_retry() {
    for (mode, message) in [
        (ServeMode::WrongContentRange, "Content-Range"),
        (ServeMode::WrongContentLength, "Content-Length"),
        (ServeMode::TrailingBytes, "more bytes than requested"),
        (ServeMode::ContentEncoding, "Content-Encoding"),
    ] {
        let mut fixture = Fixture::new();
        fixture.site.publish("r1", T10, &release_one());
        fixture.server.set_mode(mode);
        // One worker, so "not retried" is exactly one pack request.
        let mut config = fixture.config();
        config.concurrency = 1;
        let error = fixture.sync_with(&config).expect_err("contract violation");
        assert!(
            matches!(error, BackendError::Network(_)),
            "{mode:?}: {error}"
        );
        assert!(error.to_string().contains(message), "{mode:?}: {error}");
        let requests = fixture.pack_requests();
        assert_eq!(requests.len(), 1, "{mode:?}: {requests:?}");
        assert!(no_zomboid_files(&fixture), "{mode:?}");
        assert!(!fixture.root.join(".pack/installed.json").exists());
    }

    // A chunked body without Content-Length is fine when it is exact.
    let mut fixture = Fixture::new();
    let files = release_one();
    fixture.site.publish("r1", T10, &files);
    fixture.server.set_fault("", ServeMode::Chunked, usize::MAX);
    fixture.sync().expect("chunked responses");
    fixture.assert_matches(&files);
}

#[test]
fn cross_host_redirects_are_refused_and_same_host_ones_followed() {
    let mut fixture = Fixture::new();
    let files = release_one();
    fixture.site.publish("r1", T10, &files);
    let port = fixture.server.url.rsplit(':').next().unwrap().to_owned();
    for target in [
        "http://evil.example/{path}".to_owned(),
        format!("http://localhost:{port}/alt/{{path}}"),
        format!("https://127.0.0.1:{port}/alt/{{path}}"),
    ] {
        fixture.server.redirect(Some(&target));
        let error = fixture.sync().expect_err("cross-origin redirect");
        assert!(
            matches!(error, BackendError::Network(_)),
            "{target}: {error}"
        );
        assert!(error.to_string().contains("another host"), "{error}");
        assert_eq!(fixture.server.take_log().len(), 1, "{target}");
        assert!(no_zomboid_files(&fixture));
    }

    fixture.server.redirect(Some("/alt/{path}"));
    fixture.sync().expect("same-origin redirects");
    fixture.assert_matches(&files);
    assert!(fixture
        .server
        .take_log()
        .iter()
        .any(|served| served.path.starts_with("alt/packs/")));
}

fn three_blob_release() -> Vec<Spec> {
    (0..3)
        .map(|n| managed(&format!("Zomboid/Mods/T/{n}.bin"), noise(50 + n, 3000)))
        .collect()
}

#[test]
fn a_truncated_range_is_retried_from_the_first_unstaged_blob() {
    let mut fixture = Fixture::new();
    fixture.site.pack_target = 1 << 20;
    let files = three_blob_release();
    fixture.site.publish("r1", T10, &files);
    let mut blobs: Vec<BlobRef> = files
        .iter()
        .map(|file| fixture.site.blobs[&sha256_hex(&file.content)].clone())
        .collect();
    blobs.sort_by_key(|blob| blob.offset);
    let (first, second, last) = (&blobs[0], &blobs[1], &blobs[2]);
    fixture.server.set_fault(
        "packs/",
        ServeMode::Truncate(first.length + second.length / 2),
        1,
    );

    let outcome = fixture.sync().expect("retried");

    let requests = fixture.pack_requests();
    assert_eq!(requests.len(), 2, "{requests:?}");
    assert_eq!(requests[0].range, Some((first.offset, last.end())));
    assert_eq!(requests[0].bytes, first.length + second.length / 2);
    assert_eq!(requests[1].range, Some((second.offset, last.end())));
    assert_eq!(outcome.fetched_blobs, 3);
    fixture.assert_matches(&files);
}

#[test]
fn progress_resets_the_retry_budget() {
    let mut fixture = Fixture::new();
    fixture.site.pack_target = 1 << 20;
    let files: Vec<Spec> = (0..8)
        .map(|n| managed(&format!("Zomboid/Mods/T/{n}.bin"), noise(60 + n, 3000)))
        .collect();
    fixture.site.publish("r1", T10, &files);
    // Every response breaks just after its first blob: each attempt stages exactly one.
    fixture
        .server
        .set_fault("packs/", ServeMode::Truncate(3100), usize::MAX);
    let mut config = fixture.config();
    config.retry.max_retries = 1;

    fixture.sync_with(&config).expect("progressing range");

    assert_eq!(fixture.pack_requests().len(), 8);
    fixture.assert_matches(&files);
}

#[test]
fn oversized_small_objects_are_refused_without_retry() {
    let mut fixture = Fixture::new();
    fixture.site.publish("r1", T10, &release_one());
    let channel = fixture.site.dir.join("channel/stable.json");
    let mut bytes = fs::read(&channel).unwrap();
    bytes.resize(MAX_CHANNEL_JSON_BYTES as usize + 10, b' ');
    fs::write(&channel, bytes).unwrap();

    for chunked in [false, true] {
        if chunked {
            fixture
                .server
                .set_fault("channel/", ServeMode::Chunked, usize::MAX);
        }
        let error = fixture.sync().expect_err("oversized channel");
        assert!(
            matches!(error, BackendError::PackIntegrity(_)),
            "chunked {chunked}: {error}"
        );
        assert!(error.to_string().contains("larger than"), "{error}");
        assert_eq!(fixture.server.take_log().len(), 1, "chunked {chunked}");
    }
    assert!(no_zomboid_files(&fixture));
}

#[test]
fn game_started_during_the_download_blocks_the_commit() {
    let mut fixture = Fixture::new();
    let r1 = release_one();
    fixture.site.publish("r1", T10, &r1);
    fixture.sync().expect("install r1");
    let r2 = with(&r1, |files| {
        replace(files, managed("Zomboid/Mods/B/info.txt", text("b2", 8)));
        remove(files, "Zomboid/Mods/C/old.txt");
    });
    fixture.site.publish("r2", T11, &r2);
    let before = fixture.snapshot();
    let installed_before = fixture.installed();
    let mut config = fixture.config();
    config.processes_before_commit = Some(vec!["ProjectZomboid64.exe".to_owned()]);

    let error = fixture.sync_with(&config).expect_err("game running");

    assert!(matches!(error, BackendError::GameRunning), "{error}");
    assert_eq!(fixture.snapshot(), before);
    assert_eq!(fixture.installed(), installed_before);
    assert!(!staging_names(&fixture).is_empty());
    fixture.server.take_log();
    let outcome = fixture.sync().expect("after the game closed");
    assert_eq!(outcome.downloaded_bytes, 0);
    assert!(outcome.reused_blobs >= 1);
    fixture.assert_matches(&r2);
}

#[test]
fn crash_during_deletes_resumes_and_prunes_emptied_folders() {
    let mut fixture = Fixture::new();
    let r1 = release_one();
    fixture.site.publish("r1", T10, &r1);
    fixture.sync().expect("install r1");
    // Dropping mod A: two deletes (a.lua, b.bin), nothing to download.
    let r2 = with(&r1, |files| {
        files.retain(|file| !file.path.contains("/Mods/A/"))
    });
    fixture.site.publish("r2", T11, &r2);
    let mut failing = fixture.config();
    failing.fail_after_deletes = Some(1);

    fixture
        .sync_with(&failing)
        .expect_err("crash after the first delete");
    assert_eq!(fixture.read("Zomboid/Mods/A/media/a.lua"), None);
    assert!(fixture.read("Zomboid/Mods/A/media/b.bin").is_some());
    assert_eq!(fixture.installed().in_progress.unwrap().release, "r2");

    // The resumed run deletes the second file and crashes again before pruning folders.
    fixture
        .sync_with(&failing)
        .expect_err("crash after the last delete");
    assert_eq!(fixture.read("Zomboid/Mods/A/media/b.bin"), None);
    assert!(fixture.file("Zomboid/Mods/A/media").is_dir());

    let outcome = fixture.sync().expect("resume");
    assert!(outcome.resumed);
    assert_eq!(outcome.deleted_files, 0);
    assert!(!fixture.file("Zomboid/Mods/A").exists());
    fixture.assert_matches(&r2);
    let installed = fixture.installed();
    assert_eq!(installed.release.unwrap().release, "r2");
    assert!(installed.in_progress.is_none());
}

#[test]
fn staging_junk_is_cleaned_and_purged_when_up_to_date() {
    let mut fixture = Fixture::new();
    let r1 = release_one();
    fixture.site.publish("r1", T10, &r1);
    fixture.sync().expect("install r1");
    let new_content = text("b changed", 6);
    let r2 = with(&r1, |files| {
        replace(
            files,
            managed("Zomboid/Mods/B/info.txt", new_content.clone()),
        );
    });
    fixture.site.publish("r2", T11, &r2);
    // A folder (with content) where the needed blob would be staged.
    let staging = fixture.root.join(".pack/staging");
    fs::create_dir_all(staging.join(sha256_hex(&new_content)).join("inner")).unwrap();
    fs::write(staging.join(sha256_hex(&new_content)).join("inner/x"), b"x").unwrap();
    fixture.sync().expect("folder in staging is replaced");
    fixture.assert_matches(&r2);

    // Leftovers of a cancelled run are purged even when nothing needs installing.
    fs::write(staging.join("leftover"), b"x").unwrap();
    fs::create_dir_all(staging.join("dir")).unwrap();
    let outcome = fixture.sync().expect("no-op");
    assert_eq!(outcome.placed_files, 0);
    assert!(staging_names(&fixture).is_empty());
}

#[test]
fn empty_files_replace_hard_links_without_writing_through() {
    let mut fixture = Fixture::new();
    let shared = fixture.root.join("shared.txt");
    fs::write(&shared, b"shared content").unwrap();
    let flag = fixture.file("Zomboid/Mods/C/empty.flag");
    fs::create_dir_all(flag.parent().unwrap()).unwrap();
    fs::hard_link(&shared, &flag).unwrap();
    fixture.site.publish("r1", T10, &release_one());

    fixture.sync().expect("install");

    assert_eq!(fixture.read("Zomboid/Mods/C/empty.flag"), Some(Vec::new()));
    assert_eq!(fs::read(&shared).unwrap(), b"shared content");
}

#[test]
fn a_missing_install_root_is_refused_and_not_created() {
    let mut fixture = Fixture::new();
    fixture.site.publish("r1", T10, &release_one());
    let missing = fixture.root.join("not created");
    let error = sync(
        &missing,
        &fixture.config(),
        &NoProgress,
        &AtomicBool::new(false),
    )
    .expect_err("missing root");
    assert!(matches!(error, BackendError::InvalidPath(_)), "{error}");
    assert!(!missing.exists());
}

/// Synthetic scale check (review M2), not run by default:
/// `cargo test --release -p tauri-app sync_benchmark_180k_small_files -- --ignored --nocapture`
/// (run it under `/usr/bin/time -v` for peak RSS; the fixture's own memory, including every
/// file's content and the published packs, is included). `PZ13P_BENCH_FILES` overrides the
/// file count.
#[test]
#[ignore = "benchmark: 180,000 files; run in release mode"]
fn sync_benchmark_180k_small_files() {
    fn status_kib(field: &str) -> u64 {
        fs::read_to_string("/proc/self/status")
            .ok()
            .and_then(|status| {
                status
                    .lines()
                    .find(|line| line.starts_with(field))
                    .and_then(|line| line.split_whitespace().nth(1)?.parse().ok())
            })
            .unwrap_or(0)
    }
    fn vm_hwm_kib() -> u64 {
        status_kib("VmHWM:")
    }
    fn timed_sync(fixture: &Fixture, label: &str) -> SyncOutcome {
        let phases = Mutex::new(Vec::<(SyncPhase, std::time::Instant)>::new());
        let progress = |report: SyncProgressReport| {
            let mut phases = phases.lock().unwrap();
            if phases.last().map(|(phase, _)| *phase) != Some(report.phase) {
                phases.push((report.phase, std::time::Instant::now()));
            }
        };
        // Reset the peak-RSS counter (Linux), so VmHWM below is this sync's peak; the fixture's
        // resident memory (VmRSS before) is part of it.
        let _ = fs::write("/proc/self/clear_refs", "5");
        let rss_before = status_kib("VmRSS:");
        let started = std::time::Instant::now();
        let outcome = sync(
            &fixture.root,
            &fixture.config(),
            &progress,
            &AtomicBool::new(false),
        )
        .expect(label);
        let end = std::time::Instant::now();
        let phases = phases.into_inner().unwrap();
        let breakdown: Vec<String> = phases
            .iter()
            .enumerate()
            .map(|(at, (phase, when))| {
                let next = phases.get(at + 1).map_or(end, |(_, next)| *next);
                format!("{phase:?} {:.2}s", (next - *when).as_secs_f64())
            })
            .collect();
        println!(
            "{label}: {:.2}s [{}], placed {}, deleted {}, unchanged {}, {} bytes, \
             VmRSS before {} KiB, peak during {} KiB",
            (end - started).as_secs_f64(),
            breakdown.join(", "),
            outcome.placed_files,
            outcome.deleted_files,
            outcome.unchanged_files,
            outcome.downloaded_bytes,
            rss_before,
            vm_hwm_kib()
        );
        outcome
    }
    let count: u64 = std::env::var("PZ13P_BENCH_FILES")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(180_000);
    let mut fixture = Fixture::new();
    fixture.site.pack_target = 32 * 1024 * 1024;
    let files: Vec<Spec> = (0..count)
        .map(|n| {
            let path = format!(
                "Zomboid/Mods/M{:03}/media/lua/d{:02}/f{n:06}.lua",
                n % 400,
                n % 37
            );
            managed(
                &path,
                format!("-- file {n}\nlocal value = {}\n", n * 7919).into_bytes(),
            )
        })
        .collect();
    let started = std::time::Instant::now();
    fixture.site.publish("r1", T10, &files);
    println!(
        "publish (fixture): {:.2}s, VmHWM {} KiB",
        started.elapsed().as_secs_f64(),
        vm_hwm_kib()
    );

    let outcome = timed_sync(&fixture, "fresh sync");
    assert_eq!(outcome.placed_files, count);
    timed_sync(&fixture, "no-op sync (index)");

    let r2: Vec<Spec> = files
        .iter()
        .enumerate()
        .filter(|(n, _)| n % 100 != 0)
        .map(|(n, file)| {
            if n % 100 == 1 {
                Spec {
                    content: format!("-- changed {n}\n").into_bytes(),
                    ..file.clone()
                }
            } else {
                file.clone()
            }
        })
        .collect();
    fixture.site.publish("r2", T11, &r2);
    let outcome = timed_sync(&fixture, "delta sync (1% changed, 1% removed)");
    assert_eq!(outcome.deleted_files, count.div_ceil(100));
}

/// Manual real-data check, not run by default. Serve a published site (e.g. with Caddy), then:
/// `PZ13P_SYNC_URL=http://127.0.0.1:8080 PZ13P_SYNC_PUBKEY=<base64> PZ13P_SYNC_ROOT=<temp dir>
/// cargo test --release -p tauri-app real_data_sync -- --ignored --nocapture`
/// (`PZ13P_SYNC_VERIFY=1` re-hashes everything). Never point it at a real install.
#[test]
#[ignore = "manual real-data check; needs a served site"]
fn real_data_sync() {
    let env = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("set {name}"));
    let key = pack_core::decode_public_key(&env("PZ13P_SYNC_PUBKEY")).expect("public key");
    let mut config = SyncConfig::new(env("PZ13P_SYNC_URL"), key);
    if std::env::var("PZ13P_SYNC_VERIFY").is_ok_and(|value| value == "1") {
        config.mode = SyncMode::Verify;
    }
    let phases = Mutex::new(Vec::<(SyncPhase, std::time::Instant)>::new());
    let progress = |report: SyncProgressReport| {
        let mut phases = phases.lock().unwrap();
        if phases.last().map(|(phase, _)| *phase) != Some(report.phase) {
            phases.push((report.phase, std::time::Instant::now()));
        }
    };
    let started = std::time::Instant::now();
    let outcome = sync(
        Path::new(&env("PZ13P_SYNC_ROOT")),
        &config,
        &progress,
        &AtomicBool::new(false),
    )
    .expect("sync");
    let total = started.elapsed();
    println!("outcome: {outcome:?}");
    let phases = phases.into_inner().unwrap();
    for (at, (phase, when)) in phases.iter().enumerate() {
        let end = phases
            .get(at + 1)
            .map_or(started + total, |(_, next)| *next);
        println!("phase {phase:?}: {:.2}s", (end - *when).as_secs_f64());
    }
    println!("total: {:.2}s", total.as_secs_f64());
}

// ---------------------------------------------------------------------------------------
// Review round 2: durable copies before rename, stored manifest repair, bounded state
// ---------------------------------------------------------------------------------------

fn manifest_requests(fixture: &Fixture) -> Vec<Served> {
    fixture
        .server
        .take_log()
        .into_iter()
        .filter(|served| served.path.starts_with("manifests/"))
        .collect()
}

/// release_one plus a seed sharing its content with two managed files; the seed sorts first,
/// so it is placed from a copy, not from the staged blob.
fn release_with_shared_seed() -> Vec<Spec> {
    with(&release_one(), |files| {
        replace(files, seed("Zomboid/Lua/defaults.lua", text("dup", 10)));
    })
}

#[test]
fn a_seed_that_appears_after_the_check_is_kept_at_rename_time() {
    let mut fixture = Fixture::new();
    let files = release_with_shared_seed();
    fixture.site.publish("r1", T10, &files);
    let mut config = fixture.config();
    // Both seeds are missing when the commit plans its placements; the player's files appear
    // before the renames. `defaults.lua` would be placed from a copy, `settings.lua` from the
    // staged blob.
    config.appear_before_rename = vec![
        (
            format!("{PREFIX}Zomboid/Lua/defaults.lua"),
            b"mine".to_vec(),
        ),
        (
            format!("{PREFIX}Zomboid/Lua/settings.lua"),
            b"also mine".to_vec(),
        ),
    ];
    let ops = std::sync::Arc::new(Mutex::new(Vec::<String>::new()));
    config.commit_ops = Some(ops.clone());

    fixture.sync_with(&config).expect("install");

    assert_eq!(
        fixture.read("Zomboid/Lua/defaults.lua"),
        Some(b"mine".to_vec())
    );
    assert_eq!(
        fixture.read("Zomboid/Lua/settings.lua"),
        Some(b"also mine".to_vec())
    );
    let ops = ops.lock().unwrap().clone();
    assert!(
        ops.contains(&format!("keep-seed {PREFIX}Zomboid/Lua/defaults.lua")),
        "{ops:?}"
    );
    // The managed files sharing the seed's content are still placed.
    assert_eq!(
        fixture.read("Zomboid/Mods/C/copy1.txt"),
        Some(text("dup", 10))
    );
    assert_eq!(
        fixture.read("Zomboid/Mods/C/copy2.txt"),
        Some(text("dup", 10))
    );
    // The next run sees a complete install and keeps the player's seeds.
    fixture.sync().expect("second sync");
    assert_eq!(
        fixture.read("Zomboid/Lua/defaults.lua"),
        Some(b"mine".to_vec())
    );
}

#[test]
fn every_copy_of_shared_content_is_flushed_before_any_file_is_renamed_into_place() {
    let mut fixture = Fixture::new();
    let files = release_with_shared_seed();
    fixture.site.publish("r1", T10, &files);
    let ops = std::sync::Arc::new(Mutex::new(Vec::<String>::new()));
    let mut config = fixture.config();
    config.commit_ops = Some(ops.clone());

    fixture.sync_with(&config).expect("install");

    fixture.assert_matches(&files);
    let ops = ops.lock().unwrap().clone();
    let seed_path = format!("{PREFIX}Zomboid/Lua/defaults.lua");
    let copies: Vec<&str> = ops
        .iter()
        .filter_map(|op| op.strip_prefix("copy "))
        .collect();
    assert!(copies.contains(&seed_path.as_str()), "{ops:?}");
    assert!(copies.contains(&format!("{PREFIX}Zomboid/Mods/C/copy1.txt").as_str()));
    let first_place = ops
        .iter()
        .position(|op| op.starts_with("place "))
        .expect("placements");
    // Structural: every copy is written and flushed before the first rename of anything.
    for copy in &copies {
        let flushed = ops
            .iter()
            .position(|op| *op == format!("flush {copy}"))
            .unwrap_or_else(|| panic!("{copy} never flushed: {ops:?}"));
        let written = ops
            .iter()
            .position(|op| *op == format!("copy {copy}"))
            .unwrap();
        let placed = ops
            .iter()
            .position(|op| *op == format!("place {copy}"))
            .unwrap();
        assert!(
            written < flushed && flushed < first_place && first_place <= placed,
            "{ops:?}"
        );
    }
    assert!(
        ops[first_place..].iter().all(|op| op.starts_with("place ")),
        "{ops:?}"
    );
}

#[test]
fn a_crash_after_the_copies_leaves_only_staging_temps_and_resumes() {
    let mut fixture = Fixture::new();
    let files = release_with_shared_seed();
    fixture.site.publish("r1", T10, &files);
    let mut failing = fixture.config();
    failing.fail_after_placements = Some(0);

    fixture.sync_with(&failing).expect_err("injected failure");

    // Copies exist only as staging temps; no file reached the install tree (parent folders
    // may already exist).
    assert!(
        fixture
            .snapshot()
            .iter()
            .all(|(path, content)| content.is_none() || !path.contains("Zomboid")),
        "{:?}",
        fixture.snapshot().keys().collect::<Vec<_>>()
    );
    assert!(
        staging_names(&fixture)
            .iter()
            .any(|name| name.contains(".copy.") && name.ends_with(".part")),
        "{:?}",
        staging_names(&fixture)
    );
    let outcome = fixture.sync().expect("resume");
    assert!(outcome.resumed);
    fixture.assert_matches(&files);
    assert!(staging_names(&fixture).is_empty());
}

#[test]
fn a_corrupt_stored_manifest_is_replaced_and_still_steers_deletes() {
    let mut fixture = Fixture::new();
    let r1 = release_one();
    let p1 = fixture.site.publish("r1", T10, &r1);
    fixture.sync().expect("install r1");
    let stored = fixture
        .root
        .join(format!(".pack/manifests/{}.json.zst", manifest_sha(&p1)));
    let good = fs::read(&stored).unwrap();
    fs::write(&stored, b"not a manifest").unwrap();
    fixture.server.take_log();

    fixture.sync().expect("up to date");
    assert_eq!(manifest_requests(&fixture).len(), 1, "re-downloaded once");
    assert_eq!(fs::read(&stored).unwrap(), good, "corrupt copy replaced");
    fixture.sync().expect("up to date again");
    assert!(
        manifest_requests(&fixture).is_empty(),
        "no further downloads"
    );

    // The repaired r1 manifest still proves the dropped file unmodified, so it is deleted.
    let r2 = with(&r1, |files| remove(files, "Zomboid/Mods/C/old.txt"));
    fixture.site.publish("r2", T11, &r2);
    fixture.sync().expect("r2");
    assert_eq!(fixture.read("Zomboid/Mods/C/old.txt"), None);
    fixture.assert_matches(&r2);
}

#[test]
fn only_the_newest_interrupted_targets_are_remembered() {
    let mut fixture = Fixture::new();
    let r1 = release_one();
    fixture.site.publish("r1", T10, &r1);
    fixture.sync().expect("install r1");
    // Twelve abandoned targets the server no longer has (forged directly in the state).
    let mut installed = fixture.installed();
    installed.interrupted = (1..=12)
        .map(|n| super::state::ReleaseRef {
            release: format!("gone{n:02}"),
            published_at: format!("2026-11-10T09:{n:02}:00Z"),
            manifest_sha256: format!("{n:064x}"),
        })
        .collect();
    fs::write(
        fixture.root.join(".pack/installed.json"),
        serde_json::to_vec_pretty(&installed).unwrap(),
    )
    .unwrap();
    fixture.site.publish("r2", T11, &r1);
    fixture.server.take_log();

    let outcome = fixture.sync().expect("r2");

    assert!(outcome.resumed);
    let mut asked: Vec<String> = manifest_requests(&fixture)
        .into_iter()
        .map(|served| served.path)
        .filter(|path| path.contains("gone"))
        .collect();
    asked.sort();
    let expected: Vec<String> = (5..=12)
        .map(|n| manifest_object_path(&format!("gone{n:02}")))
        .collect();
    assert_eq!(asked, expected);
    let installed = fixture.installed();
    assert!(installed.interrupted.is_empty() && installed.in_progress.is_none());
}

#[test]
fn installed_state_over_the_read_limit_is_never_written() {
    let fixture = Fixture::new();
    let pack = crate::paths::PackRoot::from_workshop(&fixture.root);
    let state = super::state::StateDir::new(&pack);
    state.ensure_dirs().unwrap();
    let huge = InstalledState {
        format: 1,
        release: None,
        in_progress: None,
        interrupted: (0..1000)
            .map(|n| super::state::ReleaseRef {
                release: format!("r{n}"),
                published_at: T10.to_owned(),
                manifest_sha256: format!("{n:064x}"),
            })
            .collect(),
        needs_repair: false,
    };
    let error = state.write_installed(&huge).expect_err("too large");
    assert!(matches!(error, BackendError::PackIntegrity(_)), "{error}");
    assert!(!fixture.root.join(".pack/installed.json").exists());
}

// ---------------------------------------------------------------------------------------
// Publisher -> launcher end to end (fix wave FR-14)
// ---------------------------------------------------------------------------------------

/// Every regular file under `<base>/mods/13thPandemic`, keyed by its `/` path relative to
/// that folder, skipping the launcher's own `Launcher/` state.
fn pack_tree(base: &Path) -> BTreeMap<String, Vec<u8>> {
    let top = base.join("mods").join("13thPandemic");
    let mut out = BTreeMap::new();
    let mut stack = vec![top.clone()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let relative = path
                .strip_prefix(&top)
                .unwrap()
                .components()
                .map(|part| part.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            if relative == "Launcher" {
                continue;
            }
            if path.is_dir() {
                stack.push(path);
            } else {
                out.insert(relative, fs::read(&path).unwrap());
            }
        }
    }
    out
}

/// Publishes with the real publisher (`pz13p_publish::publish`, including the streaming
/// encoder for files of 32 MiB and more and the raw fallback for an incompressible one),
/// serves the site over HTTP and syncs it with the launcher's engine; then publishes an
/// update (changed large file, added and removed files) and syncs again. Byte equality both
/// times. Format drift between the two writers would fail here.
#[test]
fn publisher_output_syncs_byte_exact_through_the_launcher_engine() {
    use pz13p_publish::{
        keygen::keygen,
        publish::{publish, PublishOptions, STREAM_ENCODE_BYTES},
    };

    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("pack");
    let site_dir = temp.path().join("site");
    let root = temp.path().join("install root");
    fs::create_dir_all(&site_dir).unwrap();
    fs::create_dir_all(&root).unwrap();
    let put = |relative: &str, bytes: &[u8]| {
        let mut path = source.join("mods").join("13thPandemic");
        for part in relative.split('/') {
            path.push(part);
        }
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    };
    // ~40 MiB, compressible (mostly zeros with noise islands): streaming zstd path.
    let stream = usize::try_from(STREAM_ENCODE_BYTES).unwrap();
    let mut big = vec![0_u8; stream + 8 * 1024 * 1024];
    for (index, chunk) in big.chunks_mut(1024 * 1024).enumerate() {
        let island = noise(index as u64 + 1, 4096);
        chunk[..island.len()].copy_from_slice(&island);
    }
    put("Zomboid/Mods/big/media/big.bin", &big);
    // Just over the streaming threshold and incompressible: streamed, then stored raw.
    put(
        "Zomboid/Mods/big/media/random.bin",
        &noise(99, stream + 64 * 1024),
    );
    put("Launcher.xml", &noise(1, 3_000));
    put("mod.info", b"name=13th Pandemic\n");
    put("Zomboid/options.ini", b"fov=90\n");
    put("Zomboid/Lua/a.lua", &text("lua", 400));
    put("Zomboid/Mods/m1/empty.txt", b"");
    for n in 0..150 {
        put(
            &format!("Zomboid/Mods/m2/f{n}.txt"),
            &text(&format!("f{n}"), 20 + n),
        );
    }
    put("Zomboid/Mods/m2/gone.txt", b"removed by the update\n");

    let keys = keygen(&temp.path().join("keys"), None).unwrap();
    let verifying = pack_core::decode_public_key(&keys.public_key).unwrap();
    let options = |release: &str| {
        let mut options = PublishOptions::new(source.clone(), site_dir.clone(), keys.key.clone());
        options.release = Some(release.to_owned());
        options.quiet = true;
        options
    };
    let server = RangeServer::start(&site_dir);
    let mut config = SyncConfig::new(server.url.clone(), verifying);
    config.timeouts = HttpTimeouts {
        connect: Duration::from_secs(5),
        response: Duration::from_secs(30),
        read: Duration::from_secs(30),
        ..HttpTimeouts::default()
    };

    let first = publish(&options("r1")).unwrap();
    assert!(first.published);
    let outcome = sync(&root, &config, &NoProgress, &AtomicBool::new(false)).unwrap();
    assert_eq!(outcome.release, "r1");
    assert_eq!(pack_tree(&root), pack_tree(&source));

    // An update: a changed region in the large file, one file added, one removed.
    big[stream + 1234..stream + 1234 + 4096].copy_from_slice(&noise(7, 4096));
    put("Zomboid/Mods/big/media/big.bin", &big);
    put("Zomboid/Mods/m3/new.txt", &text("new", 50));
    let mut gone = source.join("mods/13thPandemic/Zomboid/Mods/m2/gone.txt");
    if !gone.exists() {
        gone = source
            .join("mods")
            .join("13thPandemic")
            .join("Zomboid")
            .join("Mods")
            .join("m2")
            .join("gone.txt");
    }
    fs::remove_file(gone).unwrap();
    let second = publish(&options("r2")).unwrap();
    assert!(second.published && second.reused_blobs > 0);
    let update = sync(&root, &config, &NoProgress, &AtomicBool::new(false)).unwrap();
    assert_eq!(update.release, "r2");
    assert_eq!(update.deleted_files, 1);
    assert_eq!(pack_tree(&root), pack_tree(&source));
}
