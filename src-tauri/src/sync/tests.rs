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
    channel_to_json, encode_manifest, generate_signing_key, manifest_object_path, pack_object_path,
    sha256_hex, BlobRef, Channel, Codec, EncodedBlob, FileEntry, Manifest, Mode, PackRef,
    PackWriter, SealedPack, SigningKey,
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
struct Served {
    path: String,
    range: Option<(u64, u64)>,
    status: u16,
    bytes: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ServeMode {
    Normal,
    /// Ignore `Range` and always answer 200 with the whole file.
    IgnoreRange,
}

struct RangeServer {
    url: String,
    log: Arc<Mutex<Vec<Served>>>,
    mode: Arc<Mutex<ServeMode>>,
    /// Upcoming pack requests to answer with 503.
    fail_packs: Arc<AtomicUsize>,
    server: Arc<tiny_http::Server>,
    thread: Option<JoinHandle<()>>,
}

impl RangeServer {
    fn start(site: &Path) -> Self {
        let server = Arc::new(tiny_http::Server::http("127.0.0.1:0").expect("bind test server"));
        let port = server.server_addr().to_ip().expect("ip address").port();
        let log = Arc::new(Mutex::new(Vec::new()));
        let mode = Arc::new(Mutex::new(ServeMode::Normal));
        let fail_packs = Arc::new(AtomicUsize::new(0));
        let thread = {
            let (server, log, mode, fail_packs) = (
                Arc::clone(&server),
                Arc::clone(&log),
                Arc::clone(&mode),
                Arc::clone(&fail_packs),
            );
            let site = site.to_path_buf();
            std::thread::spawn(move || {
                for request in server.incoming_requests() {
                    let mode = *mode.lock().unwrap();
                    serve(&site, request, mode, &log, &fail_packs);
                }
            })
        };
        Self {
            url: format!("http://127.0.0.1:{port}"),
            log,
            mode,
            fail_packs,
            server,
            thread: Some(thread),
        }
    }

    fn set_mode(&self, mode: ServeMode) {
        *self.mode.lock().unwrap() = mode;
    }

    fn take_log(&self) -> Vec<Served> {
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

fn serve(
    site: &Path,
    request: tiny_http::Request,
    mode: ServeMode,
    log: &Mutex<Vec<Served>>,
    fail_packs: &AtomicUsize,
) {
    let path = request.url().trim_start_matches('/').to_owned();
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
    if is_pack
        && fail_packs
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            .is_ok()
    {
        entry.status = 503;
        log.lock().unwrap().push(entry);
        let _ = request.respond(tiny_http::Response::empty(503));
        return;
    }
    let Ok(bytes) = fs::read(site.join(&path)) else {
        entry.status = 404;
        log.lock().unwrap().push(entry);
        let _ = request.respond(tiny_http::Response::empty(404));
        return;
    };
    let total = bytes.len() as u64;
    let range = match (&range_header, mode) {
        (Some(value), ServeMode::Normal) => parse_range(value, total),
        _ => None,
    };
    let response = if let Some((start, end)) = range {
        entry.range = Some((start, end));
        entry.status = 206;
        let body = bytes[start as usize..end as usize].to_vec();
        entry.bytes = body.len() as u64;
        let content_range = format!("bytes {start}-{}/{total}", end - 1);
        let length = body.len();
        tiny_http::Response::new(
            tiny_http::StatusCode(206),
            vec![tiny_http::Header::from_bytes("Content-Range", content_range).unwrap()],
            Cursor::new(body),
            Some(length),
            None,
        )
    } else {
        entry.bytes = total;
        let length = bytes.len();
        tiny_http::Response::new(
            tiny_http::StatusCode(200),
            vec![],
            Cursor::new(bytes),
            Some(length),
            None,
        )
    };
    log.lock().unwrap().push(entry);
    let _ = request.respond(response);
}

// ---------------------------------------------------------------------------------------
// Fixture site (publisher behaviour replicated with pack-core)
// ---------------------------------------------------------------------------------------

struct Site {
    dir: PathBuf,
    key: SigningKey,
    blobs: BTreeMap<String, BlobRef>,
    pack_sizes: BTreeMap<String, u64>,
    pack_target: u64,
}

#[derive(Clone)]
struct Spec {
    path: String,
    content: Vec<u8>,
    mode: Mode,
}

fn managed(path: &str, content: impl Into<Vec<u8>>) -> Spec {
    Spec {
        path: format!("{PREFIX}{path}"),
        content: content.into(),
        mode: Mode::Managed,
    }
}

fn seed(path: &str, content: impl Into<Vec<u8>>) -> Spec {
    Spec {
        mode: Mode::Seed,
        ..managed(path, content)
    }
}

/// Deterministic incompressible bytes (stored `raw`).
fn noise(seed: u64, len: usize) -> Vec<u8> {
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
fn text(label: &str, lines: usize) -> Vec<u8> {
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

struct Published {
    manifest: Manifest,
    new_packs: Vec<String>,
}

impl Site {
    fn new(dir: PathBuf) -> Self {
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
    fn publish(&mut self, release: &str, published_at: &str, files: &[Spec]) -> Published {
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

    fn point_channel(&self, release: &str, published_at: &str, manifest_sha256: &str) {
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
    wrong_key.public_key = generate_signing_key().verifying_key();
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
