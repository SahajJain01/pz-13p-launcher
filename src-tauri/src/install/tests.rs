//! Install root, pack commands, Play gating and Workshop migration (Task 4). Temporary
//! fixtures only, served by the sync tests' range server and pack-core fixture site.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::{atomic::AtomicBool, Mutex},
    time::{Duration, Instant},
};

use tempfile::TempDir;

use super::{
    check_pack_update, choose_install_root, install_state,
    progress::{ProgressEvent, ProgressPhase, Throttle},
    root::{self, ForbiddenRoots},
    run_import, run_sync, OperationSlot,
};
use crate::{
    error::BackendError,
    launch::{self, ChannelCheck},
    paths::PackRoot,
    roots, settings,
    sync::{
        self,
        tests::{managed, noise, seed, text, RangeServer, Site, Spec},
        HttpTimeouts, NoProgress, RetrySettings, SyncConfig, SyncMode,
    },
};

const PREFIX: &str = "mods/13thPandemic/";

fn no_forbidden() -> ForbiddenRoots {
    ForbiddenRoots::default()
}

fn write(path: &Path, content: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn pack_file(root: &Path, relative: &str) -> PathBuf {
    let mut path = root.to_path_buf();
    for component in format!("{PREFIX}{relative}").split('/') {
        path.push(component);
    }
    path
}

fn refused(result: Result<impl std::fmt::Debug, BackendError>) -> String {
    match result {
        Err(error) => error.to_string(),
        Ok(value) => panic!("expected a refusal, got {value:?}"),
    }
}

/// A served fixture site, a config directory and a place for install roots.
struct Env {
    temp: TempDir,
    site: Site,
    server: RangeServer,
    config: PathBuf,
    slot: OperationSlot,
}

impl Env {
    fn new() -> Self {
        let temp = TempDir::new().unwrap();
        let site_dir = temp.path().join("site");
        fs::create_dir_all(&site_dir).unwrap();
        let config = temp.path().join("config");
        Self {
            server: RangeServer::start(&site_dir),
            site: Site::new(site_dir),
            config,
            temp,
            slot: OperationSlot::new(),
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.temp.path().join(name)
    }

    fn sync_config(&self) -> SyncConfig {
        let mut config = SyncConfig::new(self.server.url.clone(), self.site.key.verifying_key());
        config.retry = RetrySettings {
            max_retries: 0,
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

    /// A config pointing at a closed loopback port: every request fails to connect.
    fn offline_config(&self) -> SyncConfig {
        let mut config = self.sync_config();
        config.base_url = "http://127.0.0.1:1".to_owned();
        config
    }

    fn choose(&self, root: &Path) -> Result<super::InstallState, BackendError> {
        choose_install_root(
            &self.slot,
            &self.config,
            root,
            &no_forbidden(),
            &self.path("default"),
            None,
        )
    }

    fn sync(&self, mode: SyncMode) -> Result<super::SyncResult, BackendError> {
        run_sync(
            &self.slot,
            &self.config,
            &self.sync_config(),
            mode,
            &no_forbidden(),
            &NoProgress,
        )
    }
}

/// `a.lua` first (tests replace it by skipping the first entry).
fn release_files() -> Vec<Spec> {
    vec![
        managed("Zomboid/Mods/A/a.lua", text("a", 40)),
        managed("Zomboid/Mods/B/big.bin", noise(2, 20_000)),
        managed("Zomboid/Mods/C/c.txt", text("new c", 5)),
        seed("Zomboid/options.ini", b"volume=5\n".to_vec()),
        managed("Launcher.xml", noise(3, 500)),
    ]
}

// ---------------------------------------------------------------------------------------
// choose_install_root
// ---------------------------------------------------------------------------------------

#[test]
fn install_root_validation_matrix() {
    let temp = TempDir::new().unwrap();
    let base = temp.path();
    let library = base.join("SteamLibrary");
    let game = library.join("steamapps/common/ProjectZomboid");
    let program_files = base.join("Program Files");
    for dir in [&game, &program_files] {
        fs::create_dir_all(dir).unwrap();
    }
    let forbidden = ForbiddenRoots {
        overlap: vec![library.clone(), game.clone()],
        containing: vec![program_files.clone()],
    };
    let check = |path: &Path| root::validate_candidate(path, None, &forbidden);

    // Refused shapes.
    assert!(check(Path::new("")).is_err());
    assert!(check(Path::new("relative/13thPandemic")).is_err());
    assert!(check(Path::new("/")).is_err());
    assert!(check(&base.join("a/../b")).is_err());
    // Steam library / Game root, either direction.
    assert!(check(&library.join("13thPandemic")).is_err());
    assert!(check(&game.join("13thPandemic")).is_err());
    assert!(check(&game).is_err());
    assert!(check(base).is_err(), "a folder containing the library");
    // Program Files / Windows style containers.
    assert!(check(&program_files.join("13thPandemic")).is_err());
    // Cloud-sync folders.
    assert!(check(&base.join("OneDrive - Contoso/13thPandemic")).is_err());
    assert!(check(&base.join("Dropbox/13thPandemic")).is_err());

    // Content rules.
    let empty = base.join("empty");
    fs::create_dir_all(&empty).unwrap();
    assert!(check(&empty).is_ok());
    assert!(check(&base.join("missing/nested")).is_ok());
    let busy = base.join("busy");
    write(&busy.join("notes.txt"), b"player files");
    let message = check(&busy).unwrap_err().to_string();
    assert!(message.contains("not empty"), "{message}");
    let previous = base.join("previous");
    write(&previous.join(".pack/installed.json"), b"{}");
    write(&previous.join("mods/13thPandemic/x"), b"x");
    assert!(check(&previous).is_ok(), "an existing launcher install");
    assert!(
        root::validate_candidate(&busy, Some(&busy), &forbidden).is_ok(),
        "the configured root itself"
    );
    let file = base.join("file");
    fs::write(&file, b"x").unwrap();
    assert!(check(&file).is_err());
    assert!(check(&file.join("below")).is_err());

    #[cfg(unix)]
    {
        let target = base.join("target");
        fs::create_dir_all(&target).unwrap();
        let link = base.join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(check(&link).is_err());
        assert!(check(&link.join("13thPandemic")).is_err());
    }
}

#[test]
fn choosing_creates_and_stores_the_root_and_refuses_to_move_an_install() {
    let env = Env::new();
    let first = env.path("roots/first");
    let state = env.choose(&first).unwrap();
    assert!(first.is_dir(), "the chosen root is created");
    let stored = fs::canonicalize(&first).unwrap();
    assert_eq!(
        state.install_root.as_deref(),
        Some(stored.to_string_lossy().as_ref())
    );
    assert_eq!(state.installed_release, None);
    assert!(!state.in_progress);
    assert_eq!(
        settings::install_root(&env.config).unwrap(),
        Some(stored.clone())
    );

    // Without installed state the root may still change.
    let second = env.path("roots/second");
    env.choose(&second).unwrap();
    assert_eq!(
        settings::install_root(&env.config).unwrap(),
        Some(fs::canonicalize(&second).unwrap())
    );

    // Once installed, moving is refused (spec non-goal) but re-choosing the same root works.
    write(
        &second.join(".pack/installed.json"),
        br#"{"format":1,"release":null,"in_progress":null}"#,
    );
    let message = refused(env.choose(&first));
    assert!(message.contains("already installed"), "{message}");
    env.choose(&second).unwrap();

    // A running pack operation blocks the choice.
    let _busy = env.slot.begin().unwrap();
    assert!(env.choose(&second).is_err());
}

// ---------------------------------------------------------------------------------------
// Settings file
// ---------------------------------------------------------------------------------------

#[test]
fn version_1_settings_are_migrated_and_bad_files_fail_closed() {
    let temp = TempDir::new().unwrap();
    let config = temp.path().join("config");
    let file = config.join("launcher-settings.json");
    let pack = temp.path().join("pack");
    fs::create_dir_all(&pack).unwrap();
    let key = PackRoot::from_workshop(&pack).settings_key().unwrap();
    let v1 = serde_json::json!({
        "version": 1,
        "installations": { key.clone(): { "useAgent": true, "allocationGb": null } }
    });
    write(&file, v1.to_string().as_bytes());

    // v1 reads as before and has no root.
    assert_eq!(settings::install_root(&config).unwrap(), None);
    assert!(settings::read_at(&config, &pack).unwrap().use_agent);

    // The first write upgrades the file to version 2 and keeps the preferences.
    let root = temp.path().join("root");
    settings::update_install_root(&config, |current| {
        assert_eq!(current, None);
        Ok(root.clone())
    })
    .unwrap();
    let stored: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    assert_eq!(stored["version"], 2);
    assert_eq!(stored["installRoot"], root.to_string_lossy().as_ref());
    assert_eq!(stored["installations"][&key]["useAgent"], true);
    assert_eq!(settings::install_root(&config).unwrap(), Some(root.clone()));

    // A failed choice leaves the file unchanged.
    let before = fs::read(&file).unwrap();
    assert!(settings::update_install_root(&config, |_| Err(BackendError::Cancelled)).is_err());
    assert_eq!(fs::read(&file).unwrap(), before);

    // Fail closed: unknown version, a v1 file with a root, a relative or empty root, unknown
    // fields, corrupt bytes. Nothing is overwritten.
    for bad in [
        serde_json::json!({ "version": 3, "installations": {} }).to_string(),
        serde_json::json!({ "version": 1, "installRoot": "/x", "installations": {} }).to_string(),
        serde_json::json!({ "version": 2, "installRoot": "relative", "installations": {} })
            .to_string(),
        serde_json::json!({ "version": 2, "installRoot": "", "installations": {} }).to_string(),
        serde_json::json!({ "version": 2, "other": 1, "installations": {} }).to_string(),
        "broken".to_owned(),
    ] {
        fs::write(&file, &bad).unwrap();
        assert!(settings::install_root(&config).is_err(), "{bad}");
        assert!(
            settings::update_install_root(&config, |_| Ok(root.clone())).is_err(),
            "{bad}"
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), bad);
    }
}

// ---------------------------------------------------------------------------------------
// Trusted roots
// ---------------------------------------------------------------------------------------

#[test]
fn the_trusted_pack_root_is_the_configured_install_root() {
    let env = Env::new();
    let install = env.path("install");
    let other = env.path("other");
    fs::create_dir_all(&other).unwrap();

    // Nothing configured: refused.
    let message = roots::trusted_pack_root(&env.config, &install.to_string_lossy())
        .err()
        .unwrap();
    assert!(message.contains("No install folder"), "{message}");

    env.choose(&install).unwrap();
    let pack = roots::trusted_pack_root(&env.config, &install.to_string_lossy()).unwrap();
    assert_eq!(pack.root(), fs::canonicalize(&install).unwrap());
    let spelled = install.join(".").join("..").join("install");
    assert!(roots::trusted_pack_root(&env.config, &spelled.to_string_lossy()).is_ok());
    assert!(roots::trusted_pack_root(&env.config, &other.to_string_lossy()).is_err());
    assert!(roots::trusted_pack_root(&env.config, "").is_err());
    // The maintenance resolver accepts the install root and nothing else here (no Steam).
    assert!(roots::trusted_maintenance_root(&env.config, &install.to_string_lossy()).is_ok());
    assert!(roots::trusted_maintenance_root(&env.config, &other.to_string_lossy()).is_err());

    // open_path: Game, install and (once it exists) Data roots only.
    let game = env.path("game");
    fs::create_dir_all(&game).unwrap();
    let data = PackRoot::from_workshop(&install).data_root();
    assert!(roots::trusted_open_path_from_roots(&install, Some(&game), Some(&install)).is_ok());
    assert!(roots::trusted_open_path_from_roots(&data, Some(&game), Some(&install)).is_err());
    fs::create_dir_all(&data).unwrap();
    assert!(roots::trusted_open_path_from_roots(&data, None, Some(&install)).is_ok());
    assert!(roots::trusted_open_path_from_roots(&game, Some(&game), None).is_ok());
    assert!(roots::trusted_open_path_from_roots(&other, Some(&game), Some(&install)).is_err());
}

// ---------------------------------------------------------------------------------------
// Commands: state, update check, sync, verify
// ---------------------------------------------------------------------------------------

#[test]
fn update_check_install_and_verify_report_the_expected_shapes() {
    let mut env = Env::new();
    let files = release_files();
    let r1 = env.site.publish("r1", "2026-11-10T10:00:00Z", &files);
    let full: u64 = {
        let mut seen = std::collections::BTreeSet::new();
        r1.manifest
            .files
            .iter()
            .filter(|file| file.size > 0 && seen.insert(file.sha256.clone()))
            .map(|file| file.blob.length)
            .sum()
    };

    // No root yet: a fresh install's estimate.
    let check = check_pack_update(&env.config, &env.sync_config()).unwrap();
    assert_eq!(check.channel_release.as_deref(), Some("r1"));
    assert_eq!(check.installed_release, None);
    assert!(!check.up_to_date && !check.offline);
    assert_eq!(check.download_bytes, full);
    let json = serde_json::to_value(&check).unwrap();
    for key in [
        "channelRelease",
        "installedRelease",
        "upToDate",
        "offline",
        "downloadBytes",
    ] {
        assert!(json.get(key).is_some(), "{key}");
    }

    // Sync before choosing a root is refused.
    assert!(env.sync(SyncMode::Normal).is_err());
    let install = env.path("install");
    env.choose(&install).unwrap();
    // The player removed the folder: sync validates and recreates it.
    fs::remove_dir_all(&install).unwrap();
    let synced = env.sync(SyncMode::Normal).unwrap();
    assert_eq!(synced.release, "r1");
    assert_eq!(synced.files, 5);
    assert!(synced.downloaded_bytes >= full);
    let json = serde_json::to_value(&synced).unwrap();
    assert!(json.get("downloadedBytes").is_some() && json.get("files").is_some());

    let state = install_state(&env.config, &env.path("default"), None).unwrap();
    assert_eq!(state.installed_release.as_deref(), Some("r1"));
    assert!(!state.in_progress);
    let json = serde_json::to_value(&state).unwrap();
    for key in [
        "installRoot",
        "defaultInstallRoot",
        "installedRelease",
        "inProgress",
        "legacyWorkshopPath",
    ] {
        assert!(json.get(key).is_some(), "{key}");
    }

    let check = check_pack_update(&env.config, &env.sync_config()).unwrap();
    assert!(check.up_to_date);
    assert_eq!(check.download_bytes, 0);
    assert_eq!(check.installed_release.as_deref(), Some("r1"));

    // A new release: the estimate is exactly the new blob.
    let mut next: Vec<Spec> = release_files().into_iter().skip(1).collect();
    next.push(managed("Zomboid/Mods/A/a.lua", text("a2", 41)));
    let r2 = env.site.publish("r2", "2026-11-11T10:00:00Z", &next);
    let changed = r2
        .manifest
        .files
        .iter()
        .find(|file| file.path.ends_with("a.lua"))
        .unwrap()
        .blob
        .length;
    let check = check_pack_update(&env.config, &env.sync_config()).unwrap();
    assert!(!check.up_to_date);
    assert_eq!(check.channel_release.as_deref(), Some("r2"));
    assert_eq!(check.download_bytes, changed);

    // Offline: reported, never an error.
    let offline = check_pack_update(&env.config, &env.offline_config()).unwrap();
    assert!(offline.offline);
    assert_eq!(offline.channel_release, None);
    assert_eq!(offline.installed_release.as_deref(), Some("r1"));

    // Verify repairs a same-size edit.
    env.sync(SyncMode::Normal).unwrap();
    let big = pack_file(&install, "Zomboid/Mods/B/big.bin");
    let mut bytes = fs::read(&big).unwrap();
    bytes[0] ^= 0xff;
    fs::write(&big, &bytes).unwrap();
    let verified = env.sync(SyncMode::Verify).unwrap();
    assert_eq!(verified.release, "r2");
    assert_eq!(verified.files, 1);
    assert_eq!(fs::read(&big).unwrap(), noise(2, 20_000));
}

// ---------------------------------------------------------------------------------------
// Play gating
// ---------------------------------------------------------------------------------------

fn prepare(root: &Path, channel: &ChannelCheck) -> Result<(), BackendError> {
    let pack = PackRoot::from_workshop(&fs::canonicalize(root).unwrap());
    launch::prepare_play_session(&pack, channel, |_| Ok(Default::default()), || None).map(drop)
}

#[test]
fn play_requires_a_complete_install_that_matches_a_reachable_channel() {
    let mut env = Env::new();
    let files = release_files();
    env.site.publish("r1", "2026-11-10T10:00:00Z", &files);
    let install = env.path("install");
    env.choose(&install).unwrap();

    // Not installed: refused, online or offline, and no Data folder is created.
    let online = launch::channel_check(&env.sync_config()).unwrap();
    let offline = launch::channel_check(&env.offline_config()).unwrap();
    assert_eq!(offline, ChannelCheck::Offline);
    for channel in [&online, &offline] {
        let message = refused(prepare(&install, channel));
        assert!(message.contains("not installed"), "{message}");
    }
    assert!(!PackRoot::from_workshop(&install).data_root().exists());

    // Installed and current: allowed.
    env.sync(SyncMode::Normal).unwrap();
    prepare(
        &install,
        &launch::channel_check(&env.sync_config()).unwrap(),
    )
    .unwrap();

    // Behind a reachable channel: refused; offline: allowed on the last complete install.
    let mut next = files.clone();
    next.push(managed("Zomboid/Mods/D/new.txt", text("d", 3)));
    env.site.publish("r2", "2026-11-11T10:00:00Z", &next);
    let behind = launch::channel_check(&env.sync_config()).unwrap();
    let message = refused(prepare(&install, &behind));
    assert!(message.contains("update is available"), "{message}");
    prepare(&install, &ChannelCheck::Offline).unwrap();

    // An interrupted update: refused even offline.
    let mut failing = env.sync_config();
    failing.fail_after_placements = Some(0);
    let failed = sync::sync(
        &fs::canonicalize(&install).unwrap(),
        &failing,
        &NoProgress,
        &AtomicBool::new(false),
    );
    assert!(failed.is_err());
    let state = install_state(&env.config, &env.path("default"), None).unwrap();
    assert!(state.in_progress);
    for channel in [&behind, &ChannelCheck::Offline] {
        let message = refused(prepare(&install, channel));
        assert!(message.contains("did not finish"), "{message}");
    }

    // Finishing the update makes Play available again.
    env.sync(SyncMode::Normal).unwrap();
    prepare(
        &install,
        &launch::channel_check(&env.sync_config()).unwrap(),
    )
    .unwrap();
}

// ---------------------------------------------------------------------------------------
// Workshop migration
// ---------------------------------------------------------------------------------------

struct Workshop {
    root: PathBuf,
}

impl Workshop {
    fn new(env: &Env) -> Self {
        let root = env.path("steam/workshop/content/108600/3487726294");
        let workshop = Self { root };
        workshop.write("Zomboid/Mods/A/a.lua", &text("a", 40));
        workshop.write("Zomboid/Mods/B/big.bin", &noise(2, 20_000));
        workshop.write("Zomboid/Mods/C/c.txt", &text("old c", 5));
        workshop.write("Zomboid/options.ini", b"volume=9\n");
        workshop.write("Zomboid/Saves/Survivor/map_1.bin", b"player save");
        workshop.write("Launcher.xml", &noise(3, 500));
        workshop.write("Launcher/stray-state.txt", b"launcher state");
        write(&workshop.root.join("preview.png"), b"outside the pack tree");
        workshop
    }

    fn write(&self, relative: &str, content: &[u8]) {
        write(&pack_file(&self.root, relative), content);
    }
}

fn import(env: &Env, workshop: &Workshop) -> Result<super::ImportResult, BackendError> {
    run_import(
        &env.slot,
        &env.config,
        Some(&workshop.root),
        &no_forbidden(),
        &|_| {},
    )
}

#[test]
fn import_copies_the_workshop_tree_except_launcher_state_and_sync_downloads_only_differences() {
    let mut env = Env::new();
    let workshop = Workshop::new(&env);
    #[cfg(unix)]
    {
        let outside = env.path("outside");
        write(&outside.join("secret.txt"), b"never copied");
        std::os::unix::fs::symlink(&outside, pack_file(&workshop.root, "Zomboid/linked")).unwrap();
        std::os::unix::fs::symlink(
            outside.join("secret.txt"),
            pack_file(&workshop.root, "Zomboid/linked.txt"),
        )
        .unwrap();
    }
    settings::save_at(
        &env.config,
        &workshop.root,
        settings::LauncherSettings {
            use_agent: true,
            allocation_gb: None,
        },
        &[],
    )
    .unwrap();

    // Refused without a Workshop item or without a chosen root.
    assert!(run_import(&env.slot, &env.config, None, &no_forbidden(), &|_| {}).is_err());
    assert!(import(&env, &workshop).is_err());

    let install = env.path("install");
    env.choose(&install).unwrap();
    let events = Mutex::new(Vec::<ProgressEvent>::new());
    let imported = run_import(
        &env.slot,
        &env.config,
        Some(&workshop.root),
        &no_forbidden(),
        &|event| events.lock().unwrap().push(event),
    )
    .unwrap();
    assert_eq!(imported.copied_files, 6);
    let expected_bytes = (text("a", 40).len()
        + 20_000
        + text("old c", 5).len()
        + b"volume=9\n".len()
        + b"player save".len()
        + 500) as u64;
    assert_eq!(imported.copied_bytes, expected_bytes);
    let json = serde_json::to_value(imported).unwrap();
    assert!(json.get("copiedFiles").is_some() && json.get("copiedBytes").is_some());
    let events = events.into_inner().unwrap();
    assert!(events
        .iter()
        .all(|event| event.phase == ProgressPhase::Import));
    let last = events.last().unwrap();
    assert_eq!(
        (last.done_files, last.total_files, last.done_bytes),
        (6, 6, expected_bytes)
    );

    // Copied: pack files and the player's Data. Not copied: Launcher/ state, links, files
    // outside mods/13thPandemic. No installed state was written.
    assert_eq!(
        fs::read(pack_file(&install, "Zomboid/Saves/Survivor/map_1.bin")).unwrap(),
        b"player save"
    );
    let launcher = PackRoot::from_workshop(&install).launcher_root();
    let launcher_entries: Vec<String> = fs::read_dir(&launcher)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(launcher_entries, ["maintenance.lock"]);
    assert!(!install.join("preview.png").exists());
    assert!(!pack_file(&install, "Zomboid/linked").exists());
    assert!(!pack_file(&install, "Zomboid/linked.txt").exists());
    assert!(!install.join(".pack/installed.json").exists());
    assert!(!install.join(".pack/import").exists());
    // Preferences moved to the install root's own key.
    assert!(settings::read_at(&env.config, &install).unwrap().use_agent);
    // The Workshop copy is untouched.
    assert_eq!(
        fs::read(pack_file(&workshop.root, "Zomboid/Mods/C/c.txt")).unwrap(),
        text("old c", 5)
    );

    // The first sync downloads only the file that differs.
    let r1 = env
        .site
        .publish("r1", "2026-11-10T10:00:00Z", &release_files());
    let changed = r1
        .manifest
        .files
        .iter()
        .find(|file| file.path.ends_with("c.txt"))
        .unwrap()
        .blob
        .length;
    let check = check_pack_update(&env.config, &env.sync_config()).unwrap();
    assert!(
        check.download_bytes > changed,
        "the estimate ignores local files"
    );
    env.server.take_log();
    let synced = env.sync(SyncMode::Normal).unwrap();
    assert_eq!(synced.downloaded_bytes, changed);
    assert_eq!(synced.files, 1);
    let pack_bytes: u64 = env
        .server
        .take_log()
        .iter()
        .filter(|served| served.path.starts_with("packs/"))
        .map(|served| served.bytes)
        .sum();
    assert_eq!(pack_bytes, changed);
    assert_eq!(
        fs::read(pack_file(&install, "Zomboid/Mods/C/c.txt")).unwrap(),
        text("new c", 5)
    );
    // The player's seed edit and save survive.
    assert_eq!(
        fs::read(pack_file(&install, "Zomboid/options.ini")).unwrap(),
        b"volume=9\n"
    );
    assert!(pack_file(&install, "Zomboid/Saves/Survivor/map_1.bin").exists());

    // Once installed, a second import is refused.
    let message = refused(import(&env, &workshop));
    assert!(message.contains("already installed"), "{message}");
}

#[test]
fn import_refuses_while_the_workshop_copy_has_applied_optimizations() {
    let env = Env::new();
    let workshop = Workshop::new(&env);
    let game = env.path("game");
    let source = PackRoot::from_workshop(&workshop.root).legacy_source_root();
    write(&source.join("tweak.txt"), b"optimized");
    write(&game.join("tweak.txt"), b"original");
    crate::optimization::apply_to_root(&workshop.root, &game).unwrap();

    let install = env.path("install");
    env.choose(&install).unwrap();
    let message = refused(import(&env, &workshop));
    assert_eq!(message, super::import::OPTIMIZATION_APPLIED);
    assert!(!PackRoot::from_workshop(&install)
        .pack_dir()
        .join("Zomboid")
        .exists());

    // After the existing restore code undoes it, the import runs.
    crate::maintenance::delete_everything_at_roots(&workshop.root, Some(&game)).unwrap();
    assert_eq!(fs::read(game.join("tweak.txt")).unwrap(), b"original");
    assert!(import(&env, &workshop).is_ok());
}

#[test]
fn import_can_be_cancelled_and_resumed() {
    let env = Env::new();
    let workshop = Workshop::new(&env);
    let install = env.path("install");
    env.choose(&install).unwrap();
    let result = run_import(
        &env.slot,
        &env.config,
        Some(&workshop.root),
        &no_forbidden(),
        &|event| {
            if event.done_files == 2 {
                env.slot.cancel();
            }
        },
    );
    let message = refused(result);
    assert_eq!(message, super::import::IMPORT_CANCELLED);
    assert!(!env.slot.is_running());
    // A temporary left by a crashed import (another process id) does not block the resume.
    write(&install.join(".pack/import/99999.part"), b"half a file");
    let resumed = import(&env, &workshop).unwrap();
    assert!(!install.join(".pack/import").exists());
    assert_eq!(resumed.copied_files, 4, "the two finished files are reused");
    assert_eq!(
        fs::read(pack_file(&install, "Zomboid/Mods/C/c.txt")).unwrap(),
        text("old c", 5)
    );
}

// ---------------------------------------------------------------------------------------
// Progress throttling
// ---------------------------------------------------------------------------------------

fn event(phase: ProgressPhase, done: u64) -> ProgressEvent {
    ProgressEvent {
        phase,
        done_bytes: done,
        total_bytes: 1000,
        done_files: done,
        total_files: 1000,
    }
}

#[test]
fn progress_is_throttled_to_ten_per_second_plus_a_final_event() {
    let emitted = Mutex::new(Vec::new());
    let throttle = Throttle::with_interval(
        |event: ProgressEvent| emitted.lock().unwrap().push(event),
        Duration::from_millis(100),
    );
    let start = Instant::now();
    // 1,000 reports over one second.
    for n in 0..1000 {
        throttle.report_at(
            event(ProgressPhase::Downloading, n),
            start + Duration::from_millis(n),
        );
    }
    throttle.finish();
    let emitted = emitted.into_inner().unwrap();
    assert_eq!(emitted.len(), 11, "10 per second plus the final event");
    assert_eq!(emitted[0].done_bytes, 0);
    assert_eq!(emitted[1].done_bytes, 100);
    assert_eq!(emitted.last().unwrap().done_bytes, 999);

    // Nothing pending: no extra final event. Serialized camelCase with snake_case phases.
    let count = Mutex::new(0);
    let quiet = Throttle::new(|_| *count.lock().unwrap() += 1);
    quiet.report(event(ProgressPhase::Done, 1));
    quiet.finish();
    assert_eq!(*count.lock().unwrap(), 1);
    let json = serde_json::to_value(event(ProgressPhase::Import, 5)).unwrap();
    assert_eq!(
        json,
        serde_json::json!({
            "phase": "import", "doneBytes": 5, "totalBytes": 1000, "doneFiles": 5, "totalFiles": 1000
        })
    );
}

#[test]
fn a_real_sync_through_the_throttle_ends_with_the_done_event() {
    let mut env = Env::new();
    let files: Vec<Spec> = (0..300)
        .map(|n| {
            managed(
                &format!("Zomboid/Mods/M/f{n}.txt"),
                text(&format!("f{n}"), 3),
            )
        })
        .collect();
    env.site.publish("r1", "2026-11-10T10:00:00Z", &files);
    let install = env.path("install");
    env.choose(&install).unwrap();
    let emitted = Mutex::new(Vec::<ProgressEvent>::new());
    let throttle = Throttle::new(|event: ProgressEvent| emitted.lock().unwrap().push(event));
    let started = Instant::now();
    run_sync(
        &env.slot,
        &env.config,
        &env.sync_config(),
        SyncMode::Normal,
        &no_forbidden(),
        &throttle,
    )
    .unwrap();
    throttle.finish();
    let elapsed = started.elapsed();
    let emitted = emitted.into_inner().unwrap();
    let allowed = (elapsed.as_millis() / 100) as usize + 2;
    assert!(
        emitted.len() <= allowed,
        "{} events in {elapsed:?}",
        emitted.len()
    );
    assert_eq!(emitted.last().unwrap().phase, ProgressPhase::Done);
}

#[test]
fn cancel_sync_cancels_the_running_operation_only() {
    use std::sync::atomic::Ordering;
    let slot = OperationSlot::new();
    slot.cancel();
    let guard = slot.begin().unwrap();
    assert!(
        !guard.cancel_flag().load(Ordering::SeqCst),
        "a cancel while idle does not leak into the next run"
    );
    assert!(slot.begin().is_err(), "one operation at a time");
    slot.cancel();
    assert!(guard.cancel_flag().load(Ordering::SeqCst));
    drop(guard);
    assert!(!slot.is_running());
}
