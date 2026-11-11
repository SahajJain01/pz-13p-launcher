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

/// The refusal as the UI receives it: `[E_CODE] message`.
fn refused_ipc(result: Result<impl std::fmt::Debug, BackendError>) -> String {
    match result {
        Err(error) => crate::ipc_error::CommandError::from(error).to_string(),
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
    assert!(message.contains("not empty"), "{message}");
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
        .unwrap()
        .to_string();
    assert!(message.contains("No install folder"), "{message}");

    env.choose(&install).unwrap();
    let pack = roots::trusted_pack_root(&env.config, &install.to_string_lossy()).unwrap();
    assert_eq!(pack.root(), fs::canonicalize(&install).unwrap());
    let spelled = install.join(".").join("..").join("install");
    assert!(roots::trusted_pack_root(&env.config, &spelled.to_string_lossy()).is_ok());
    assert!(roots::trusted_pack_root(&env.config, &other.to_string_lossy()).is_err());
    assert!(roots::trusted_pack_root(&env.config, "").is_err());
    // The maintenance resolver accepts the install root and nothing else here (no Workshop).
    let anchors = roots::Anchors {
        config: &env.config,
        default_root: &env.path("default"),
        workshop: None,
    };
    assert!(roots::trusted_maintenance_root(&anchors, &install.to_string_lossy()).is_ok());
    assert!(roots::trusted_maintenance_root(&anchors, &other.to_string_lossy()).is_err());
    assert!(roots::trusted_cleanup_root(&anchors, &install.to_string_lossy()).is_ok());
    assert!(roots::trusted_cleanup_root(&anchors, &other.to_string_lossy()).is_err());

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
        let message = refused_ipc(prepare(&install, channel));
        assert!(message.starts_with("[E_NOT_INSTALLED] "), "{message}");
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
    let message = refused_ipc(prepare(&install, &behind));
    assert!(message.starts_with("[E_BEHIND] "), "{message}");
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
        let message = refused_ipc(prepare(&install, channel));
        assert!(message.starts_with("[E_UPDATE_INTERRUPTED] "), "{message}");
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
    let message = refused_ipc(import(&env, &workshop));
    assert_eq!(
        message,
        format!(
            "[E_WORKSHOP_OPTIMIZED] {}",
            super::import::OPTIMIZATION_APPLIED
        )
    );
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
    let message = refused_ipc(result);
    assert_eq!(
        message,
        format!("[E_CANCELLED] {}", super::import::IMPORT_CANCELLED)
    );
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

/// Fix wave FN-2: every imported copy is flushed to disk before it is renamed into place
/// (a resumed import skips destinations by size and mtime, so an unflushed copy that
/// survived a power loss as zeroes would never be repaired).
#[test]
fn imported_copies_are_flushed_before_they_are_renamed_into_place() {
    use super::import::IMPORT_OPS;
    let env = Env::new();
    let workshop = Workshop::new(&env);
    let install = env.path("install");
    env.choose(&install).unwrap();
    IMPORT_OPS.with(|ops| *ops.borrow_mut() = Some(Vec::new()));
    let result = import(&env, &workshop);
    let ops = IMPORT_OPS.with(|ops| ops.borrow_mut().take()).unwrap();
    let imported = result.unwrap();
    let placed: Vec<&str> = ops
        .iter()
        .filter_map(|op| op.strip_prefix("place "))
        .collect();
    assert_eq!(placed.len() as u64, imported.copied_files, "{ops:?}");
    for relative in placed {
        let copy = ops
            .iter()
            .position(|op| *op == format!("copy {relative}"))
            .unwrap();
        let place = ops
            .iter()
            .position(|op| *op == format!("place {relative}"))
            .unwrap();
        assert!(
            ops[copy..place].iter().any(|op| op.starts_with("flush ")),
            "{relative} renamed before a flush: {ops:?}"
        );
    }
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
    assert!(
        refused_ipc(slot.begin().map(drop)).starts_with("[E_BUSY] "),
        "one operation at a time"
    );
    slot.cancel();
    assert!(guard.cancel_flag().load(Ordering::SeqCst));
    drop(guard);
    assert!(!slot.is_running());
}

// ---------------------------------------------------------------------------------------
// Fix round 1
// ---------------------------------------------------------------------------------------

/// Pack files below `root`'s pack folder, relative and sorted (`Launcher/` excluded).
fn pack_files(root: &Path) -> Vec<String> {
    let pack = PackRoot::from_workshop(root).pack_dir();
    let mut found = Vec::new();
    let mut pending = vec![pack.clone()];
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(&directory).unwrap() {
            let path = entry.unwrap().path();
            let relative = path
                .strip_prefix(&pack)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if relative == "Launcher" {
                continue;
            }
            if fs::symlink_metadata(&path).unwrap().is_dir() {
                pending.push(path);
            } else {
                found.push(relative);
            }
        }
    }
    found.sort();
    found
}

#[test]
fn changing_the_install_root_requires_the_current_one_to_be_missing_or_empty() {
    let env = Env::new();
    let first = env.path("roots/first");
    let second = env.path("roots/second");
    env.choose(&first).unwrap();

    // Only the maintenance lock (any command that looked at the root) and empty folders:
    // still replaceable.
    drop(crate::lock::MaintenanceLock::acquire(&first).unwrap());
    fs::create_dir_all(first.join(".pack")).unwrap();
    env.choose(&second).unwrap();
    env.choose(&first).unwrap();

    // Any state refuses: optimization state, sync state, a stray file.
    let launcher = PackRoot::from_workshop(&first).launcher_root();
    for (path, what) in [
        (launcher.join("optimizations.json"), "manifest"),
        (launcher.join("backup/ProjectZomboid/x.dll"), "backup"),
        (launcher.join("delete-everything.json"), "delete marker"),
        (first.join(".pack/staging/abc"), "staged blob"),
        (first.join("notes.txt"), "stray file"),
    ] {
        write(&path, b"state");
        let message = refused_ipc(env.choose(&second));
        assert!(
            message.starts_with("[E_ROOT_NOT_EMPTY] "),
            "{what}: {message}"
        );
        assert!(message.contains("not empty"), "{what}: {message}");
        assert_eq!(
            settings::install_root(&env.config).unwrap(),
            Some(fs::canonicalize(&first).unwrap()),
            "{what}: the setting is unchanged"
        );
        fs::remove_file(&path).unwrap();
    }
    #[cfg(unix)]
    {
        let link = first.join("link");
        std::os::unix::fs::symlink(env.path("roots"), &link).unwrap();
        assert!(refused(env.choose(&second)).contains("not empty"));
        fs::remove_file(&link).unwrap();
    }

    // Import, then Apply on the install root, then choose another root: refused.
    let workshop = Workshop::new(&env);
    import(&env, &workshop).unwrap();
    assert!(refused(env.choose(&second)).contains("not empty"));
    let game = env.path("game");
    write(&game.join("tweak.txt"), b"original");
    write(
        &PackRoot::from_workshop(&first)
            .legacy_source_root()
            .join("tweak.txt"),
        b"optimized",
    );
    crate::optimization::apply_to_root(&first, &game).unwrap();
    assert!(refused(env.choose(&second)).contains("not empty"));
    // Re-choosing the same root still works.
    env.choose(&first).unwrap();

    // A configured root that is gone may be replaced.
    crate::maintenance::delete_everything_at_roots(&first, Some(&game)).unwrap();
    fs::remove_dir_all(&first).unwrap();
    env.choose(&second).unwrap();
}

#[test]
fn root_creation_creates_only_below_the_existing_ancestor_and_revalidates() {
    let temp = TempDir::new().unwrap();
    let nested = temp.path().join("a/b/c");
    let created = root::create_root(&nested, None, &no_forbidden()).unwrap();
    assert_eq!(created, fs::canonicalize(&nested).unwrap());
    // An existing non-empty folder that is not an install is refused after creation too.
    write(&nested.join("x"), b"x");
    assert!(root::create_root(&nested, None, &no_forbidden()).is_err());
    #[cfg(unix)]
    {
        // A link along the chain is refused and nothing is created through it.
        let target = temp.path().join("target");
        fs::create_dir_all(&target).unwrap();
        std::os::unix::fs::symlink(&target, temp.path().join("link")).unwrap();
        assert!(root::create_root(&temp.path().join("link/new"), None, &no_forbidden()).is_err());
        assert!(!target.join("new").exists());
    }
}

#[test]
fn the_workshop_copy_is_trusted_only_for_status_and_restore() {
    let env = Env::new();
    let workshop = Workshop::new(&env);
    let install = env.path("install");
    env.choose(&install).unwrap();
    let default_root = env.path("default");
    let anchors = roots::Anchors {
        config: &env.config,
        default_root: &default_root,
        workshop: Some(&workshop.root),
    };
    let workshop_path = workshop.root.to_string_lossy().into_owned();
    assert!(roots::trusted_maintenance_root(&anchors, &workshop_path).is_ok());
    assert!(roots::trusted_cleanup_root(&anchors, &workshop_path).is_err());

    // Delete Data and Delete Everything refuse the Workshop copy; its saves stay.
    let confirmed = crate::maintenance::Confirmed::for_test();
    assert!(
        crate::maintenance::delete_everything_at_path(&confirmed, &anchors, &workshop_path)
            .is_err()
    );
    assert!(crate::maintenance::delete_data_at_path(&confirmed, &anchors, &workshop_path).is_err());
    assert!(pack_file(&workshop.root, "Zomboid/Saves/Survivor/map_1.bin").exists());
    // Restore accepts it (nothing applied here, so nothing to do).
    let restored =
        crate::maintenance::restore_optimizations_at_path(&confirmed, &anchors, &workshop_path)
            .unwrap();
    assert!(!restored.restored);
}

#[test]
fn unreadable_settings_still_allow_cleanup_on_the_default_install_root() {
    let env = Env::new();
    let workshop = Workshop::new(&env);
    let default_root = env.path("default");
    let other = env.path("other");
    for dir in [&default_root, &other] {
        fs::create_dir_all(dir).unwrap();
    }
    fs::create_dir_all(&env.config).unwrap();
    let preferences = env.config.join("launcher-settings.json");
    fs::write(&preferences, b"broken").unwrap();
    let anchors = roots::Anchors {
        config: &env.config,
        default_root: &default_root,
        workshop: Some(&workshop.root),
    };
    let default_path = default_root.to_string_lossy().into_owned();
    let confirmed = crate::maintenance::Confirmed::for_test();

    // The default root without an install is not trusted.
    assert!(roots::trusted_cleanup_root(&anchors, &default_path).is_err());
    // With an install it is trusted by the cleanup and restore resolvers.
    write(
        &default_root.join(".pack/installed.json"),
        br#"{"format":1,"release":null,"in_progress":null}"#,
    );
    assert!(roots::trusted_cleanup_root(&anchors, &default_path).is_ok());
    assert!(roots::trusted_maintenance_root(&anchors, &default_path).is_ok());
    assert!(roots::trusted_cleanup_root(&anchors, &other.to_string_lossy()).is_err());
    // The Workshop copy keeps its status/restore-only trust.
    let workshop_path = workshop.root.to_string_lossy().into_owned();
    assert!(roots::trusted_maintenance_root(&anchors, &workshop_path).is_ok());
    assert!(roots::trusted_cleanup_root(&anchors, &workshop_path).is_err());
    // Preferences themselves still fail closed; Apply/Play's resolver refuses.
    assert!(roots::trusted_pack_root(&env.config, &default_path).is_err());

    // Delete Data and Delete Everything run on the default root; the preferences file is
    // untouched.
    let data = PackRoot::from_workshop(&default_root).data_root();
    write(&data.join("Saves/x.bin"), b"save");
    crate::maintenance::delete_data_at_path(&confirmed, &anchors, &default_path).unwrap();
    assert!(!data.join("Saves").exists());
    write(&data.join("Saves/x.bin"), b"save");
    crate::maintenance::delete_everything_at_path(&confirmed, &anchors, &default_path).unwrap();
    assert!(!data.join("Saves").exists());
    let restored =
        crate::maintenance::restore_optimizations_at_path(&confirmed, &anchors, &default_path)
            .unwrap();
    assert!(!restored.restored);
    assert_eq!(fs::read(&preferences).unwrap(), b"broken");
}

#[test]
fn settings_readers_wait_for_the_lock_instead_of_failing_busy() {
    let env = Env::new();
    let install = env.path("install");
    env.choose(&install).unwrap();
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(env.config.join("launcher-settings.lock"))
        .unwrap();
    lock.lock().unwrap();
    let holder = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        drop(lock);
    });
    let started = Instant::now();
    assert_eq!(
        settings::install_root(&env.config).unwrap(),
        Some(fs::canonicalize(&install).unwrap())
    );
    assert!(started.elapsed() >= Duration::from_millis(250));
    holder.join().unwrap();

    // The wait is bounded.
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(env.config.join("launcher-settings.lock"))
        .unwrap();
    lock.lock().unwrap();
    let started = Instant::now();
    assert!(matches!(
        settings::install_root_waiting(&env.config, Duration::from_millis(200)),
        Err(BackendError::MaintenanceBusy)
    ));
    assert!(started.elapsed() < Duration::from_secs(3));
    assert_eq!(settings::SETTINGS_LOCK_WAIT, Duration::from_secs(5));
    drop(lock);
}

#[test]
fn apply_on_the_install_root_refuses_while_the_workshop_copy_is_optimized() {
    let env = Env::new();
    let workshop = Workshop::new(&env);
    let install = env.path("install");
    env.choose(&install).unwrap();
    let game = env.path("game");
    write(&game.join("tweak.txt"), b"original");
    write(
        &PackRoot::from_workshop(&workshop.root)
            .legacy_source_root()
            .join("tweak.txt"),
        b"optimized",
    );

    // No Workshop copy, or a clean one: allowed (the clean copy's lock is held).
    assert!(
        super::ensure_workshop_unoptimized(None, &install, super::WORKSHOP_OPTIMIZED_APPLY)
            .unwrap()
            .is_none()
    );
    let held = super::ensure_workshop_unoptimized(
        Some(&workshop.root),
        &install,
        super::WORKSHOP_OPTIMIZED_APPLY,
    )
    .unwrap();
    assert!(held.is_some());
    drop(held);

    crate::optimization::apply_to_root(&workshop.root, &game).unwrap();
    let message = refused(
        super::ensure_workshop_unoptimized(
            Some(&workshop.root),
            &install,
            super::WORKSHOP_OPTIMIZED_APPLY,
        )
        .map(|lock| lock.is_some()),
    );
    assert_eq!(message, super::WORKSHOP_OPTIMIZED_APPLY);
    assert!(refused_ipc(
        super::ensure_workshop_unoptimized(
            Some(&workshop.root),
            &install,
            super::WORKSHOP_OPTIMIZED_APPLY,
        )
        .map(|lock| lock.is_some())
    )
    .starts_with("[E_WORKSHOP_OPTIMIZED] "));
    assert!(message.starts_with(
        super::import::OPTIMIZATION_APPLIED
            .trim_end_matches("then import again.")
            .trim_end()
    ));
    // After the existing restore on the Workshop copy, Apply may proceed.
    crate::maintenance::delete_everything_at_roots(&workshop.root, Some(&game)).unwrap();
    assert!(super::ensure_workshop_unoptimized(
        Some(&workshop.root),
        &install,
        super::WORKSHOP_OPTIMIZED_APPLY
    )
    .is_ok());
}

#[test]
fn a_resumed_import_recopies_files_whose_size_or_time_changed() {
    let env = Env::new();
    let workshop = Workshop::new(&env);
    let install = env.path("install");
    env.choose(&install).unwrap();
    let first = refused(run_import(
        &env.slot,
        &env.config,
        Some(&workshop.root),
        &no_forbidden(),
        &|event| {
            if event.done_files == 3 {
                env.slot.cancel();
            }
        },
    ));
    assert_eq!(first, super::import::IMPORT_CANCELLED);
    let copied = pack_files(&install);
    assert_eq!(copied.len(), 3, "{copied:?}");
    // Copies keep the source's modification time.
    for relative in &copied {
        assert_eq!(
            fs::metadata(pack_file(&install, relative))
                .unwrap()
                .modified()
                .unwrap(),
            fs::metadata(pack_file(&workshop.root, relative))
                .unwrap()
                .modified()
                .unwrap(),
            "{relative}"
        );
    }
    // The player changes one copied file through Steam meanwhile, keeping its size.
    let changed = &copied[0];
    let source = pack_file(&workshop.root, changed);
    let mut bytes = fs::read(&source).unwrap();
    for byte in &mut bytes {
        *byte = byte.wrapping_add(1);
    }
    fs::write(&source, &bytes).unwrap();
    fs::File::options()
        .write(true)
        .open(&source)
        .unwrap()
        .set_modified(std::time::SystemTime::now() + Duration::from_secs(3600))
        .unwrap();

    // Leftovers of other imports in the scratch folder: a file, a folder, a link.
    write(&install.join(".pack/import/99999.part"), b"half");
    write(&install.join(".pack/import/stale/inner.part"), b"half");
    #[cfg(unix)]
    let outside = {
        let outside = env.path("outside");
        write(&outside.join("keep.txt"), b"keep");
        std::os::unix::fs::symlink(&outside, install.join(".pack/import/link")).unwrap();
        outside
    };
    let resumed = import(&env, &workshop).unwrap();
    assert_eq!(resumed.copied_files, 4, "3 remaining + 1 changed");
    assert_eq!(fs::read(pack_file(&install, changed)).unwrap(), bytes);
    assert!(!install.join(".pack/import").exists());
    #[cfg(unix)]
    assert_eq!(fs::read(outside.join("keep.txt")).unwrap(), b"keep");
}

#[cfg(unix)]
#[test]
fn import_counts_skipped_links_and_fails_on_entries_it_cannot_copy() {
    let env = Env::new();
    let workshop = Workshop::new(&env);
    let outside = env.path("outside");
    write(&outside.join("secret.txt"), b"never copied");
    std::os::unix::fs::symlink(&outside, pack_file(&workshop.root, "Zomboid/linked")).unwrap();
    std::os::unix::fs::symlink(
        outside.join("secret.txt"),
        pack_file(&workshop.root, "Zomboid/linked.txt"),
    )
    .unwrap();
    let install = env.path("install");
    env.choose(&install).unwrap();
    let imported = import(&env, &workshop).unwrap();
    assert_eq!(imported.skipped_links, 2);
    let json = serde_json::to_value(imported).unwrap();
    assert_eq!(json["skippedLinks"], 2);

    // A special file (here a socket) is neither skipped nor copied: the import fails.
    let other = Env::new();
    let workshop = Workshop::new(&other);
    // Bound at a short path (socket paths are length-limited), then moved into the tree.
    let _socket = std::os::unix::net::UnixListener::bind(other.path("s")).unwrap();
    fs::rename(other.path("s"), pack_file(&workshop.root, "Zomboid/sock")).unwrap();
    other.choose(&other.path("install")).unwrap();
    let message = refused(import(&other, &workshop));
    assert!(message.contains("neither a file nor a folder"), "{message}");
}

#[test]
fn an_older_channel_is_reported_and_does_not_block_play() {
    let mut env = Env::new();
    env.site
        .publish("r1", "2026-11-10T10:00:00Z", &release_files());
    let install = env.path("install");
    env.choose(&install).unwrap();
    env.sync(SyncMode::Normal).unwrap();

    // The channel is rolled back to an older release.
    let mut older = release_files();
    older.push(managed("Zomboid/Mods/D/old.txt", text("old", 2)));
    env.site.publish("r0", "2026-11-09T10:00:00Z", &older);
    let check = check_pack_update(&env.config, &env.sync_config()).unwrap();
    assert!(check.channel_older);
    assert!(!check.up_to_date && !check.offline);
    assert_eq!(check.download_bytes, 0);
    assert_eq!(check.channel_release.as_deref(), Some("r0"));
    assert_eq!(serde_json::to_value(&check).unwrap()["channelOlder"], true);
    let channel = launch::channel_check(&env.sync_config()).unwrap();
    prepare(&install, &channel).unwrap();

    // A newer channel is not "older" and still gates Play.
    env.site.publish("r2", "2026-11-11T10:00:00Z", &older);
    let check = check_pack_update(&env.config, &env.sync_config()).unwrap();
    assert!(!check.channel_older && !check.up_to_date);
    let channel = launch::channel_check(&env.sync_config()).unwrap();
    assert!(refused(prepare(&install, &channel)).contains("update is available"));
}

#[test]
fn plays_channel_check_has_a_total_deadline() {
    let env = Env::new();
    // Accepts connections (through the backlog) and never answers.
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut config = env.sync_config();
    config.base_url = format!("http://{}", silent.local_addr().unwrap());
    let started = Instant::now();
    let result = launch::channel_check_within(config, Duration::from_millis(300)).unwrap();
    assert_eq!(result, ChannelCheck::Offline);
    assert!(started.elapsed() < Duration::from_secs(3));
    assert_eq!(launch::PLAY_CHANNEL_TIMEOUT, Duration::from_secs(5));
    // A reachable server answers within the deadline as before.
    let mut env = env;
    env.site
        .publish("r1", "2026-11-10T10:00:00Z", &release_files());
    let reached = launch::channel_check_within(env.sync_config(), Duration::from_secs(5)).unwrap();
    assert!(matches!(reached, ChannelCheck::Release { .. }));
}

#[test]
fn a_cancel_racing_the_end_of_an_operation_never_cancels_the_next_one() {
    use std::sync::atomic::Ordering;
    let slot = std::sync::Arc::new(OperationSlot::new());
    for _ in 0..200 {
        let guard = slot.begin().unwrap();
        let canceller = {
            let slot = std::sync::Arc::clone(&slot);
            std::thread::spawn(move || slot.cancel())
        };
        drop(guard);
        canceller.join().unwrap();
        // Whatever the interleaving, the next operation starts uncancelled.
        let next = slot.begin().unwrap();
        assert!(!next.cancel_flag().load(Ordering::SeqCst));
    }
}

// ---------------------------------------------------------------------------------------
// Needs repair after Delete Data / Delete Everything (Task 5 fix round 1)
// ---------------------------------------------------------------------------------------

fn installed_json(root: &Path) -> serde_json::Value {
    serde_json::from_slice(&fs::read(root.join(".pack/installed.json")).unwrap()).unwrap()
}

#[test]
fn deletes_mark_the_install_for_repair_until_a_sync_or_verify_finishes() {
    use crate::ipc_error::{CommandError, ErrorCode};

    let mut env = Env::new();
    let mut files = release_files();
    files.push(managed("Zomboid/Server/servertest.ini", text("server", 4)));
    env.site.publish("r1", "2026-11-10T10:00:00Z", &files);
    let install = env.path("install");
    env.choose(&install).unwrap();
    let default_root = env.path("default");
    let anchors = roots::Anchors {
        config: &env.config,
        default_root: &default_root,
        workshop: None,
    };
    let path = install.to_string_lossy().into_owned();
    let confirmed = crate::maintenance::Confirmed::for_test();
    let data = PackRoot::from_workshop(&install).data_root();

    // Nothing installed yet: a delete records nothing.
    fs::create_dir_all(&data).unwrap();
    crate::maintenance::delete_data_at_path(&confirmed, &anchors, &path).unwrap();
    assert!(!install.join(".pack/installed.json").exists());

    env.sync(SyncMode::Normal).unwrap();
    let check = check_pack_update(&env.config, &env.sync_config()).unwrap();
    assert!(!check.needs_repair && check.up_to_date);
    assert_eq!(
        serde_json::to_value(&check).unwrap()["needsRepair"],
        serde_json::json!(false)
    );
    // A healthy state does not spell the flag (older launchers read it unchanged).
    assert!(installed_json(&install).get("needsRepair").is_none());

    // Delete Data removes a modpack file outside Lua/Mods/options.ini.
    let server = pack_file(&install, "Zomboid/Server/servertest.ini");
    crate::maintenance::delete_data_at_path(&confirmed, &anchors, &path).unwrap();
    assert!(!server.exists());
    assert_eq!(
        installed_json(&install)["needsRepair"],
        serde_json::json!(true)
    );
    for config in [env.sync_config(), env.offline_config()] {
        let check = check_pack_update(&env.config, &config).unwrap();
        assert!(check.needs_repair);
        assert_eq!(
            serde_json::to_value(&check).unwrap()["needsRepair"],
            serde_json::json!(true)
        );
    }
    let state = install_state(&env.config, &default_root, None).unwrap();
    assert_eq!(state.installed_release.as_deref(), Some("r1"));
    assert!(!state.in_progress);

    // Play refuses with E_NEEDS_REPAIR, online and offline.
    let online = launch::channel_check(&env.sync_config()).unwrap();
    for channel in [&online, &ChannelCheck::Offline] {
        let error = prepare(&install, channel).unwrap_err();
        assert_eq!(error.code(), ErrorCode::NeedsRepair, "{error}");
        assert_eq!(
            CommandError::from(error).to_string(),
            format!("[E_NEEDS_REPAIR] {}", launch::NEEDS_REPAIR_PLAY)
        );
    }

    // Verify files repairs the file and clears the flag; Play is allowed again.
    env.sync(SyncMode::Verify).unwrap();
    assert_eq!(fs::read(&server).unwrap(), text("server", 4));
    assert!(installed_json(&install).get("needsRepair").is_none());
    assert!(
        !check_pack_update(&env.config, &env.sync_config())
            .unwrap()
            .needs_repair
    );
    prepare(&install, &online).unwrap();

    // Delete Everything marks it too; a normal sync that has to place files clears it.
    crate::maintenance::delete_everything_at_path(&confirmed, &anchors, &path).unwrap();
    assert_eq!(
        installed_json(&install)["needsRepair"],
        serde_json::json!(true)
    );
    assert_eq!(
        prepare(&install, &online).unwrap_err().code(),
        ErrorCode::NeedsRepair
    );
    env.sync(SyncMode::Normal).unwrap();
    assert!(installed_json(&install).get("needsRepair").is_none());
    prepare(&install, &online).unwrap();

    // A sync with nothing to place (every file already matches) clears it as well.
    let pack = PackRoot::from_workshop(&fs::canonicalize(&install).unwrap());
    sync::mark_needs_repair_locked(&pack).unwrap();
    assert_eq!(
        installed_json(&install)["needsRepair"],
        serde_json::json!(true)
    );
    let synced = env.sync(SyncMode::Normal).unwrap();
    assert_eq!(synced.files, 0);
    assert!(installed_json(&install).get("needsRepair").is_none());
    prepare(&install, &online).unwrap();
}

/// Fix wave FN-3: a corrupt `.pack/installed.json` never wedges the install. Status reports
/// it as needing repair, Play refuses with E_STATE_CORRUPT naming the recovery, both Deletes
/// still run (Delete Everything leaves no marker behind), and Verify files rebuilds it.
#[test]
fn a_corrupt_installed_state_is_reported_and_rebuilt_by_verify() {
    use crate::ipc_error::{CommandError, ErrorCode};

    let mut env = Env::new();
    let mut files = release_files();
    files.push(managed("Zomboid/Server/servertest.ini", text("server", 4)));
    env.site.publish("r1", "2026-11-10T10:00:00Z", &files);
    let install = env.path("install");
    env.choose(&install).unwrap();
    env.sync(SyncMode::Normal).unwrap();
    let default_root = env.path("default");
    let anchors = roots::Anchors {
        config: &env.config,
        default_root: &default_root,
        workshop: None,
    };
    let path = install.to_string_lossy().into_owned();
    let confirmed = crate::maintenance::Confirmed::for_test();
    let state_file = install.join(".pack/installed.json");
    let corrupt = |format: bool| {
        if format {
            fs::write(&state_file, br#"{"format":99}"#).unwrap();
        } else {
            fs::write(&state_file, b"{ not json").unwrap();
        }
    };

    for format in [false, true] {
        corrupt(format);
        // Status: no release known, needs repair (the UI offers Verify files / Install).
        let state = install_state(&env.config, &default_root, None).unwrap();
        assert_eq!(state.installed_release, None);
        assert!(state.needs_repair && !state.in_progress);
        for config in [env.sync_config(), env.offline_config()] {
            let check = check_pack_update(&env.config, &config).unwrap();
            assert!(check.needs_repair && !check.up_to_date, "{check:?}");
        }
        // Play: a clear code and the recovery.
        let online = launch::channel_check(&env.sync_config()).unwrap();
        let error = prepare(&install, &online).unwrap_err();
        assert_eq!(error.code(), ErrorCode::StateCorrupt, "{error}");
        let text = CommandError::from(error).to_string();
        assert!(text.starts_with("[E_STATE_CORRUPT] "), "{text}");
        assert!(text.contains("Verify files") && text.contains("installed.json"));
    }

    // Both Deletes run on a corrupt state; Delete Everything finishes and leaves no marker.
    crate::maintenance::delete_data_at_path(&confirmed, &anchors, &path).unwrap();
    crate::maintenance::delete_everything_at_path(&confirmed, &anchors, &path).unwrap();
    let marker = PackRoot::from_workshop(&install)
        .launcher_root()
        .join(super::DELETE_EVERYTHING_MARKER);
    assert!(!marker.exists());
    let server = pack_file(&install, "Zomboid/Server/servertest.ini");
    assert!(!server.exists());

    // Verify files rebuilds the state (the damaged file is kept for diagnosis) and repairs.
    env.sync(SyncMode::Verify).unwrap();
    assert_eq!(fs::read(&server).unwrap(), text("server", 4));
    let rebuilt = installed_json(&install);
    assert_eq!(rebuilt["release"]["release"], "r1");
    assert!(rebuilt.get("needsRepair").is_none());
    assert!(install.join(".pack/installed.json.corrupt").exists());
    let online = launch::channel_check(&env.sync_config()).unwrap();
    prepare(&install, &online).unwrap();

    // A normal sync (Install) rebuilds a corrupt state as well.
    corrupt(false);
    env.sync(SyncMode::Normal).unwrap();
    assert_eq!(installed_json(&install)["release"]["release"], "r1");
    prepare(&install, &online).unwrap();
}

#[test]
fn get_install_state_reports_needs_repair() {
    let mut env = Env::new();
    env.site
        .publish("r1", "2026-11-10T10:00:00Z", &release_files());
    let install = env.path("install");
    env.choose(&install).unwrap();
    let default_root = env.path("default");
    let state = install_state(&env.config, &default_root, None).unwrap();
    assert!(!state.needs_repair);
    assert_eq!(
        serde_json::to_value(&state).unwrap()["needsRepair"],
        serde_json::json!(false)
    );
    env.sync(SyncMode::Normal).unwrap();
    let pack = PackRoot::from_workshop(&fs::canonicalize(&install).unwrap());
    sync::mark_needs_repair_locked(&pack).unwrap();
    let state = install_state(&env.config, &default_root, None).unwrap();
    assert!(state.needs_repair);
    assert_eq!(
        serde_json::to_value(&state).unwrap()["needsRepair"],
        serde_json::json!(true)
    );
}

#[test]
fn delete_everything_marks_needs_repair_before_it_deletes_anything() {
    let mut env = Env::new();
    env.site
        .publish("r1", "2026-11-10T10:00:00Z", &release_files());
    let install = env.path("install");
    env.choose(&install).unwrap();
    env.sync(SyncMode::Normal).unwrap();
    let canonical = fs::canonicalize(&install).unwrap();
    // The run fails right after clearing Data (a crash at that point leaves the same disk
    // state): the flag must already be on disk.
    let error =
        crate::maintenance::delete_everything_at_roots_with_post_clear_failure(&canonical, None)
            .unwrap_err();
    assert!(error.to_string().contains("injected"), "{error}");
    assert_eq!(
        installed_json(&install)["needsRepair"],
        serde_json::json!(true)
    );
}

#[cfg(unix)]
#[test]
fn delete_data_marks_needs_repair_before_it_deletes_anything() {
    use std::os::unix::fs::PermissionsExt;

    let mut env = Env::new();
    let mut files = release_files();
    files.push(managed("Zomboid/Server/servertest.ini", text("server", 4)));
    env.site.publish("r1", "2026-11-10T10:00:00Z", &files);
    let install = env.path("install");
    env.choose(&install).unwrap();
    env.sync(SyncMode::Normal).unwrap();
    // A folder whose contents cannot be removed makes Delete Data fail part-way.
    let server = pack_file(&install, "Zomboid/Server/servertest.ini");
    let folder = server.parent().unwrap().to_path_buf();
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o500)).unwrap();
    let default_root = env.path("default");
    let anchors = roots::Anchors {
        config: &env.config,
        default_root: &default_root,
        workshop: None,
    };
    let result = crate::maintenance::delete_data_at_path(
        &crate::maintenance::Confirmed::for_test(),
        &anchors,
        &install.to_string_lossy(),
    );
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(result.is_err(), "the read-only folder stops the clear");
    assert_eq!(
        installed_json(&install)["needsRepair"],
        serde_json::json!(true)
    );
}

#[test]
fn verify_repairs_against_the_installed_release_while_the_channel_is_rolled_back() {
    use crate::ipc_error::ErrorCode;

    let mut env = Env::new();
    let mut r1 = release_files();
    r1.push(managed("Zomboid/Server/servertest.ini", text("server", 4)));
    let p1 = env.site.publish("r1", "2026-11-10T10:00:00Z", &r1);
    let mut r2 = release_files();
    r2.push(managed("Zomboid/Server/servertest.ini", text("server2", 5)));
    env.site.publish("r2", "2026-11-10T11:00:00Z", &r2);
    let install = env.path("install");
    env.choose(&install).unwrap();
    env.sync(SyncMode::Normal).unwrap();

    // The owner rolls the channel back to r1; Delete Data then removes a modpack file.
    let (_, r1_sha) = pack_core::encode_manifest(&p1.manifest).unwrap();
    env.site
        .point_channel("r1", "2026-11-10T10:00:00Z", &r1_sha);
    let default_root = env.path("default");
    let anchors = roots::Anchors {
        config: &env.config,
        default_root: &default_root,
        workshop: None,
    };
    crate::maintenance::delete_data_at_path(
        &crate::maintenance::Confirmed::for_test(),
        &anchors,
        &install.to_string_lossy(),
    )
    .unwrap();
    let server = pack_file(&install, "Zomboid/Server/servertest.ini");
    assert!(!server.exists());
    let check = check_pack_update(&env.config, &env.sync_config()).unwrap();
    assert!(check.channel_older && check.needs_repair);

    // An update still refuses the older channel...
    let error = env.sync(SyncMode::Normal).unwrap_err();
    assert_eq!(error.code(), ErrorCode::Downgrade, "{error}");
    // ...but Verify files repairs against the installed release r2, which stays installed.
    let repaired = env.sync(SyncMode::Verify).unwrap();
    assert_eq!(repaired.release, "r2");
    assert_eq!(fs::read(&server).unwrap(), text("server2", 5));
    assert!(installed_json(&install).get("needsRepair").is_none());
    assert_eq!(
        installed_json(&install)["release"]["release"],
        serde_json::json!("r2")
    );
    let online = launch::channel_check(&env.sync_config()).unwrap();
    prepare(&install, &online).unwrap();
}

// ---------------------------------------------------------------------------------------
// Fix round 2 (re-review N-1 to N-4)
// ---------------------------------------------------------------------------------------

#[test]
fn windows_shape_accepts_disk_and_verbatim_disk_paths_only() {
    // Accepted, with the drive letter (N-1: the canonical verbatim form too).
    for (text, drive) in [
        (r"C:\13thPandemic", 'C'),
        (r"d:\Games\13thPandemic", 'D'),
        ("C:/Games/13thPandemic", 'C'),
        (r"\\?\C:\Users\x\AppData\Local\13thPandemic", 'C'),
        (r"\\?\e:\13thPandemic\", 'E'),
        (r"C:\a\\b\", 'C'),
    ] {
        assert_eq!(root::windows_shape(text), Ok(drive), "{text}");
    }
    // Refused: network, device and other verbatim forms.
    for text in [
        r"\\server\share\13thPandemic",
        "//server/share/13thPandemic",
        r"\\?\UNC\server\share\13thPandemic",
        r"\\.\C:\13thPandemic",
        r"\\?\Volume{0000}\13thPandemic",
        r"\\?\GLOBALROOT\Device\x",
    ] {
        let why = root::windows_shape(text).unwrap_err();
        assert!(why.contains("local drive"), "{text}: {why}");
    }
    // Refused: relative, root-relative and drive-relative.
    for text in [
        "",
        "13thPandemic",
        r"\13thPandemic",
        "C:13thPandemic",
        "C:",
        r"\\?\C:",
    ] {
        let why = root::windows_shape(text).unwrap_err();
        assert!(why.contains("absolute"), "{text:?}: {why}");
    }
    // Refused: drive roots, dot components, names Windows alters or reserves.
    for text in [r"C:\", r"\\?\C:\", "C:/"] {
        assert!(
            root::windows_shape(text).unwrap_err().contains("root"),
            "{text}"
        );
    }
    for text in [r"C:\a\..\b", r"\\?\C:\a\.\b", r"C:\.."] {
        assert!(
            root::windows_shape(text).unwrap_err().contains(". or .."),
            "{text}"
        );
    }
    for text in [
        r"C:\games.",
        r"C:\games \x",
        r"C:\a:stream",
        r"C:\a?b",
        r"\\?\C:\a/b",
        r"C:\NUL",
        r"C:\x\con.txt",
        r"C:\COM1",
        r"\\?\C:\lpt9",
        // NB-1: superscript digits, console devices and the 0 forms.
        "C:\\COM\u{b9}",
        "C:\\x\\lpt\u{b3}.txt",
        "C:\\COM\u{b2}",
        r"C:\CONIN$",
        r"C:\x\conout$.log",
        r"C:\COM0",
        r"\\?\C:\LPT0",
    ] {
        assert!(
            root::windows_shape(text).unwrap_err().contains("reserved"),
            "{text}"
        );
    }
    // NB-2: an empty component in a verbatim path (NT does not collapse `\\`).
    for text in [r"\\?\C:\x\\y", r"\\?\C:\\x"] {
        let why = root::windows_shape(text).unwrap_err();
        assert!(why.contains("empty"), "{text}: {why}");
    }
    // Names that merely resemble reserved ones are fine.
    for text in [
        r"C:\CONSOLE",
        r"C:\COM10",
        r"C:\nul_x",
        r"C:\.hidden",
        r"C:\CONIN",
        "C:\\COM\u{b9}0",
    ] {
        assert!(root::windows_shape(text).is_ok(), "{text}");
    }
}

#[test]
fn verbatim_prefixes_are_normalized_for_display_and_comparison() {
    assert_eq!(root::normalize_verbatim(r"\\?\C:\x\y"), r"C:\x\y");
    assert_eq!(
        root::normalize_verbatim(r"\\?\UNC\server\share\x"),
        r"\\server\share\x"
    );
    assert_eq!(root::normalize_verbatim(r"C:\x"), r"C:\x");
    assert_eq!(root::normalize_verbatim("/home/x"), "/home/x");
    assert_eq!(
        root::display_path(Path::new(r"\\?\D:\Games")),
        r"D:\Games".to_owned()
    );
}

/// N-1 end to end on Windows: canonical (`\\?\C:\…`) paths pass validation and creation,
/// and the stored root is the plain form.
#[cfg(windows)]
#[test]
fn windows_install_roots_validate_in_canonical_form() {
    let temp = TempDir::new().unwrap();
    let canonical_base = fs::canonicalize(temp.path()).unwrap();
    assert!(canonical_base.to_string_lossy().starts_with(r"\\?\"));
    // Validation of a canonical (verbatim) path, existing and missing.
    assert!(root::validate_candidate(&canonical_base.join("new"), None, &no_forbidden()).is_ok());
    let plain = PathBuf::from(root::display_path(&canonical_base));
    // Creation through the plain form re-validates the canonical result.
    let created = root::create_root(&plain.join("a").join("b"), None, &no_forbidden()).unwrap();
    assert_eq!(
        created,
        fs::canonicalize(plain.join("a").join("b")).unwrap()
    );
    // And through the verbatim form.
    assert!(root::create_root(&canonical_base.join("c"), None, &no_forbidden()).is_ok());
    // choose_install_root stores the plain form.
    let env = Env::new();
    let target = PathBuf::from(root::display_path(
        &fs::canonicalize(env.temp.path()).unwrap(),
    ))
    .join("install");
    let state = env.choose(&target).unwrap();
    let stored = state.install_root.unwrap();
    assert!(!stored.starts_with(r"\\?\"), "{stored}");
    assert!(target.is_dir());
    // A forbidden root given in plain form still contains a canonical candidate.
    let forbidden = ForbiddenRoots {
        overlap: vec![plain.join("library")],
        containing: vec![plain.join("Program Files")],
    };
    assert!(
        root::validate_candidate(&canonical_base.join("library").join("x"), None, &forbidden)
            .is_err()
    );
    assert!(root::validate_candidate(
        &canonical_base.join("Program Files").join("x"),
        None,
        &forbidden
    )
    .is_err());
}

#[test]
fn forbidden_roots_compare_across_verbatim_and_plain_forms() {
    // `resolve_forbidden` may keep a forbidden path unresolved (plain form) while the
    // candidate is canonical (verbatim on Windows): both must still compare as nested.
    if cfg!(windows) {
        assert!(root::is_within(
            Path::new(r"\\?\C:\Program Files\x"),
            Path::new(r"C:\Program Files")
        ));
        assert!(root::is_within(
            Path::new(r"c:\program files\x"),
            Path::new(r"\\?\C:\Program Files")
        ));
    }
    assert!(root::is_within(Path::new("/a/b/c"), Path::new("/a/b")));
    assert!(!root::is_within(Path::new("/a/bc"), Path::new("/a/b")));
}

#[test]
fn root_creation_creates_one_component_at_a_time() {
    let temp = TempDir::new().unwrap();
    // A file in the middle of the chain stops creation at that component.
    write(&temp.path().join("a/file"), b"x");
    assert!(root::create_root(&temp.path().join("a/file/b/c"), None, &no_forbidden()).is_err());
    assert!(!temp.path().join("a/file/b").exists());
    let created = root::create_root(&temp.path().join("a/b/c/d"), None, &no_forbidden()).unwrap();
    assert!(created.is_dir());
    #[cfg(unix)]
    {
        // A link inside the chain is refused and nothing is created through it.
        let target = temp.path().join("target");
        fs::create_dir_all(&target).unwrap();
        fs::create_dir_all(temp.path().join("x")).unwrap();
        std::os::unix::fs::symlink(&target, temp.path().join("x/link")).unwrap();
        assert!(
            root::create_root(&temp.path().join("x/link/deep"), None, &no_forbidden()).is_err()
        );
        assert!(!target.join("deep").exists());
    }
}

#[test]
fn a_workshop_delete_everything_marker_gets_a_workshop_specific_refusal() {
    let env = Env::new();
    let workshop = Workshop::new(&env);
    let install = env.path("install");
    env.choose(&install).unwrap();
    let pack = PackRoot::from_workshop(&fs::canonicalize(&workshop.root).unwrap());
    crate::lock::write_delete_everything_state(
        &pack,
        &crate::lock::DeleteEverythingState::clearing(None, 0),
    )
    .unwrap();
    let marker = pack.launcher_root().join(super::DELETE_EVERYTHING_MARKER);
    assert!(
        marker.is_file(),
        "the constant names the lock module's marker"
    );

    let message = refused(
        super::ensure_workshop_unoptimized(
            Some(&workshop.root),
            &install,
            super::WORKSHOP_OPTIMIZED_APPLY,
        )
        .map(|lock| lock.is_some()),
    );
    assert_eq!(message, super::workshop_delete_marker_message(&marker));
    assert_eq!(
        refused_ipc(
            super::ensure_workshop_unoptimized(
                Some(&workshop.root),
                &install,
                super::WORKSHOP_OPTIMIZED_APPLY,
            )
            .map(|lock| lock.is_some()),
        ),
        format!("[E_WORKSHOP_DELETE_INTERRUPTED] {message}")
    );
    assert!(message.contains("v0.4.x"), "{message}");
    assert!(message.contains(&root::display_path(&marker)), "{message}");
    // The import says the same.
    assert_eq!(refused(import(&env, &workshop)), message);
    // Removing the marker as instructed unblocks Apply.
    fs::remove_file(&marker).unwrap();
    assert!(super::ensure_workshop_unoptimized(
        Some(&workshop.root),
        &install,
        super::WORKSHOP_OPTIMIZED_APPLY
    )
    .is_ok());
}

#[test]
fn a_malformed_workshop_delete_everything_marker_gets_a_recovery_hint() {
    let env = Env::new();
    let workshop = Workshop::new(&env);
    let install = env.path("install");
    env.choose(&install).unwrap();
    let pack = PackRoot::from_workshop(&fs::canonicalize(&workshop.root).unwrap());
    fs::create_dir_all(pack.launcher_root()).unwrap();
    let marker = pack.launcher_root().join(super::DELETE_EVERYTHING_MARKER);
    fs::write(&marker, b"{not json").unwrap();

    let attempt = || {
        super::ensure_workshop_unoptimized(
            Some(&workshop.root),
            &install,
            super::WORKSHOP_OPTIMIZED_APPLY,
        )
        .map(|lock| lock.is_some())
    };
    let message = refused(attempt());
    assert_eq!(
        message,
        super::workshop_delete_marker_damaged_message(&marker)
    );
    assert!(message.contains("damaged"), "{message}");
    assert!(message.contains("v0.4.x"), "{message}");
    assert!(message.contains(&root::display_path(&marker)), "{message}");
    assert!(refused_ipc(attempt()).starts_with("[E_WORKSHOP_DELETE_INTERRUPTED] "));
    assert_eq!(refused(import(&env, &workshop)), message);
    // Deleting the damaged marker as instructed unblocks Apply.
    fs::remove_file(&marker).unwrap();
    assert!(attempt().is_ok());
}

#[test]
fn the_linked_library_message_warns_that_unsubscribing_deletes_workshop_saves() {
    let message = super::workshop_linked_message(Path::new("/steam/workshop/content/108600/1"));
    assert!(message.contains("unsubscribe"), "{message}");
    assert!(
        message.contains("deletes the saves"),
        "unsubscribing removes the Workshop copy, including its Zomboid saves: {message}"
    );
}

#[cfg(unix)]
#[test]
fn a_workshop_copy_behind_a_link_gets_a_workshop_specific_refusal() {
    let env = Env::new();
    let _workshop = Workshop::new(&env);
    let install = env.path("install");
    env.choose(&install).unwrap();
    let linked_library = env.path("linked-steam");
    std::os::unix::fs::symlink(env.path("steam"), &linked_library).unwrap();
    let linked = linked_library.join("workshop/content/108600/3487726294");
    let message = refused(
        super::ensure_workshop_unoptimized(
            Some(&linked),
            &install,
            super::WORKSHOP_OPTIMIZED_APPLY,
        )
        .map(|lock| lock.is_some()),
    );
    assert_eq!(message, super::workshop_linked_message(&linked));
    assert_eq!(
        refused_ipc(
            super::ensure_workshop_unoptimized(
                Some(&linked),
                &install,
                super::WORKSHOP_OPTIMIZED_APPLY,
            )
            .map(|lock| lock.is_some()),
        ),
        format!("[E_WORKSHOP_LINKED] {message}")
    );
    assert!(message.contains("linked folder"), "{message}");
    let imported = run_import(
        &env.slot,
        &env.config,
        Some(&linked),
        &no_forbidden(),
        &|_| {},
    );
    assert_eq!(refused(imported), message);
}

#[cfg(unix)]
#[test]
fn only_corrupt_settings_fall_back_to_the_default_root_for_cleanup() {
    let env = Env::new();
    let default_root = env.path("default");
    write(
        &default_root.join(".pack/installed.json"),
        br#"{"format":1,"release":null,"in_progress":null}"#,
    );
    fs::create_dir_all(&env.config).unwrap();
    let anchors = roots::Anchors {
        config: &env.config,
        default_root: &default_root,
        workshop: None,
    };
    let default_path = default_root.to_string_lossy().into_owned();
    let preferences = env.config.join("launcher-settings.json");
    // Corrupt: the fallback applies.
    fs::write(&preferences, b"broken").unwrap();
    assert!(roots::trusted_cleanup_root(&anchors, &default_path).is_ok());
    // A link in place of the preferences (not a parse error): no fallback.
    fs::remove_file(&preferences).unwrap();
    let elsewhere = env.path("elsewhere.json");
    fs::write(&elsewhere, b"broken").unwrap();
    std::os::unix::fs::symlink(&elsewhere, &preferences).unwrap();
    let message = roots::trusted_cleanup_root(&anchors, &default_path)
        .map(|pack| pack.root().to_path_buf())
        .unwrap_err()
        .to_string();
    assert!(
        !message.contains("only the default install folder"),
        "{message}"
    );
}

/// Manual real-data migration check (Task 7 evidence): the shipped command path
/// `choose_install_root` → `run_import` → `run_sync`, against a served site. Environment:
/// `PZ13P_IMPORT_WORKSHOP` (a Workshop item folder containing `mods/13thPandemic`; a disposable
/// copy, never a real Steam folder), `PZ13P_IMPORT_CONFIG` (a scratch config dir),
/// `PZ13P_SYNC_ROOT` (a new, missing or empty install root), `PZ13P_SYNC_URL`,
/// `PZ13P_SYNC_PUBKEY`. Run with
/// `cargo test --release -p tauri-app real_data_import_then_sync -- --ignored --nocapture`.
#[test]
#[ignore = "manual real-data check; needs a served site and a Workshop copy"]
fn real_data_import_then_sync() {
    let env = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("set {name}"));
    let workshop = PathBuf::from(env("PZ13P_IMPORT_WORKSHOP"));
    let config = PathBuf::from(env("PZ13P_IMPORT_CONFIG"));
    let root = PathBuf::from(env("PZ13P_SYNC_ROOT"));
    let key = pack_core::decode_public_key(&env("PZ13P_SYNC_PUBKEY")).expect("public key");
    let sync_config = SyncConfig::new(env("PZ13P_SYNC_URL"), key);
    let slot = OperationSlot::new();

    choose_install_root(
        &slot,
        &config,
        &root,
        &no_forbidden(),
        &config.join("default-root"),
        None,
    )
    .expect("choose install root");
    let started = Instant::now();
    let imported =
        run_import(&slot, &config, Some(&workshop), &no_forbidden(), &|_| {}).expect("import");
    println!(
        "import: {imported:?} in {:.2}s",
        started.elapsed().as_secs_f64()
    );
    let started = Instant::now();
    let synced = run_sync(
        &slot,
        &config,
        &sync_config,
        SyncMode::Normal,
        &no_forbidden(),
        &NoProgress,
    )
    .expect("sync after import");
    println!(
        "sync after import: {synced:?} in {:.2}s",
        started.elapsed().as_secs_f64()
    );
}

// ---------------------------------------------------------------------------------------
// Launcher self-update probe (Task 6 review I-1)
// ---------------------------------------------------------------------------------------

#[test]
fn prepare_self_update_allows_an_unconfigured_launcher() {
    let env = Env::new();
    super::prepare_self_update(&env.slot, &env.config, &env.path("default"), None).unwrap();
    // A configured root that is missing on disk has nothing to lock and is not created.
    let missing = env.path("roots/missing");
    env.choose(&missing).unwrap();
    fs::remove_dir_all(&missing).unwrap();
    super::prepare_self_update(&env.slot, &env.config, &env.path("default"), None).unwrap();
    assert!(!missing.exists());
}

#[test]
fn prepare_self_update_refuses_while_native_state_is_held() {
    let env = Env::new();
    let install = env.path("install");
    env.choose(&install).unwrap();
    super::prepare_self_update(&env.slot, &env.config, &env.path("default"), None).unwrap();

    // The install root's maintenance lock (a sync, verify, import or Play session lease).
    let held = crate::lock::acquire_maintenance_lock(&install).unwrap();
    let message = refused_ipc(super::prepare_self_update(
        &env.slot,
        &env.config,
        &env.path("default"),
        None,
    ));
    assert!(message.starts_with("[E_BUSY] "), "{message}");
    drop(held);

    // The detected Workshop copy's lock (Apply or import hold it first).
    let workshop = Workshop::new(&env);
    let held = crate::lock::acquire_maintenance_lock(&workshop.root).unwrap();
    let message = refused_ipc(super::prepare_self_update(
        &env.slot,
        &env.config,
        &env.path("default"),
        Some(&workshop.root),
    ));
    assert!(message.starts_with("[E_BUSY] "), "{message}");
    drop(held);
    super::prepare_self_update(
        &env.slot,
        &env.config,
        &env.path("default"),
        Some(&workshop.root),
    )
    .unwrap();

    // A pack operation running in this launcher (before it reaches the lock).
    let busy = env.slot.begin().unwrap();
    let message = refused_ipc(super::prepare_self_update(
        &env.slot,
        &env.config,
        &env.path("default"),
        None,
    ));
    assert!(message.starts_with("[E_BUSY] "), "{message}");
    drop(busy);

    // The probe released everything: the slot and both locks are free again.
    assert!(!env.slot.is_running());
    drop(crate::lock::acquire_maintenance_lock(&install).unwrap());
    drop(crate::lock::acquire_maintenance_lock(&workshop.root).unwrap());
}

#[test]
fn prepare_self_update_probes_the_default_root_when_the_settings_are_corrupt() {
    let env = Env::new();
    let install = env.path("install");
    env.choose(&install).unwrap();
    let default_root = env.path("default");
    fs::create_dir_all(&default_root).unwrap();
    fs::write(env.config.join("launcher-settings.json"), b"{ not json").unwrap();
    assert!(matches!(
        settings::install_root(&env.config),
        Err(BackendError::InvalidSettings(_))
    ));
    // Not blocked by the corrupt preferences.
    super::prepare_self_update(&env.slot, &env.config, &default_root, None).unwrap();
    // The default root's lock is what gets probed.
    let held = crate::lock::acquire_maintenance_lock(&default_root).unwrap();
    let message = refused_ipc(super::prepare_self_update(
        &env.slot,
        &env.config,
        &default_root,
        None,
    ));
    assert!(message.starts_with("[E_BUSY] "), "{message}");
    drop(held);
    // A missing default root is simply skipped (and not created).
    fs::remove_dir_all(&default_root).unwrap();
    super::prepare_self_update(&env.slot, &env.config, &default_root, None).unwrap();
    assert!(!default_root.exists());
}

#[test]
fn prepare_self_update_names_this_launchers_own_play_session() {
    let env = Env::new();
    let install = env.path("install");
    env.choose(&install).unwrap();
    let default_root = env.path("default");
    let lease =
        launch::SessionLease::new(crate::lock::acquire_maintenance_lock(&install).unwrap(), []);
    let message = refused_ipc(super::prepare_self_update(
        &env.slot,
        &env.config,
        &default_root,
        None,
    ));
    assert_eq!(
        message,
        format!("[E_BUSY] {}", super::SELF_UPDATE_DURING_PLAY)
    );
    assert!(message.contains("A game session started by this launcher is still active"));
    drop(lease);
    super::prepare_self_update(&env.slot, &env.config, &default_root, None).unwrap();
    // Another holder of the lock (not a Play session of this launcher) keeps the generic busy text.
    let held = crate::lock::acquire_maintenance_lock(&install).unwrap();
    let message = refused_ipc(super::prepare_self_update(
        &env.slot,
        &env.config,
        &default_root,
        None,
    ));
    assert!(message.starts_with("[E_BUSY] "), "{message}");
    assert!(!message.contains("game session"), "{message}");
    drop(held);
}
