//! The command layer against temporary sites, with the publisher's real keygen and publish.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use pz13p_publish::fsutil::SiteLock;
use pz13p_publish::keygen::keygen;
use pz13p_publish::observe::{stage, Observer, ObserverHandle, ProgressUpdate};
use pz13p_publish::publish::LiveButIncomplete;

use crate::config::{self, Field};
use crate::ops::{self, PublishOutcome};

struct Fixture {
    dir: tempfile::TempDir,
    pack: PathBuf,
    site: PathBuf,
    key: PathBuf,
    config: PathBuf,
}

fn put(root: &Path, rel: &str, bytes: &[u8]) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

/// A pack (with Launcher.xml), an empty site, a key and a publish.toml naming all three,
/// written through the app's own save path.
fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let pack = dir.path().join("pack");
    let site = dir.path().join("site");
    fs::create_dir_all(&site).unwrap();
    put(&pack, "mods/13thPandemic/mod.info", b"name=13th Pandemic\n");
    put(&pack, "mods/13thPandemic/Launcher.xml", &[7u8; 4_000]);
    put(&pack, "mods/13thPandemic/Zomboid/options.ini", b"fov=90\n");
    put(&pack, "mods/13thPandemic/Zomboid/Lua/a.lua", b"print(1)\n");
    for n in 0..5u8 {
        put(
            &pack,
            &format!("mods/13thPandemic/Zomboid/Mods/m/f{n}.txt"),
            &vec![n; 1_000 + usize::from(n)],
        );
    }
    let key = keygen(&dir.path().join("keys"), None).unwrap().key;
    let config = dir.path().join("app").join(config::CONFIG_FILE);
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    ops::set_path(&config, Field::Pack, &pack).unwrap();
    ops::set_path(&config, Field::Site, &site).unwrap();
    ops::set_path(&config, Field::SigningKey, &key).unwrap();
    Fixture {
        dir,
        pack,
        site,
        key,
        config,
    }
}

#[derive(Default)]
struct Recorder {
    phases: Mutex<Vec<&'static str>>,
    stages: Mutex<Vec<&'static str>>,
    on_stage: Option<Box<dyn Fn(&'static str) + Send + Sync>>,
}

impl Observer for Recorder {
    fn progress(&self, update: &ProgressUpdate) {
        self.phases.lock().unwrap().push(update.label);
    }
    fn stage(&self, name: &'static str) {
        self.stages.lock().unwrap().push(name);
        if let Some(hook) = &self.on_stage {
            hook(name);
        }
    }
}

#[test]
fn status_reports_missing_config_then_the_live_release() {
    let dir = tempfile::tempdir().unwrap();
    let missing = ops::status(&dir.path().join(config::CONFIG_FILE));
    assert!(!missing.config.exists);
    assert_eq!(missing.pack.state, "notSet");
    assert_eq!(missing.key.state, "notSet");
    assert!(missing.config.seed_globs_default);

    let fx = fixture();
    let before = ops::status(&fx.config);
    assert!(before.config.exists && before.config.error.is_none());
    assert_eq!(before.pack.state, "ok");
    assert!(before
        .pack
        .message
        .as_deref()
        .unwrap()
        .contains("install-root layout"));
    assert_eq!((before.site.state, before.key.state), ("ok", "ok"));
    assert!(before.live.is_none() && before.live_error.is_none());
    assert!(before.free_bytes.is_some());

    let outcome = ops::publish_release(&fx.config, false, None).unwrap();
    let PublishOutcome::Published { release, .. } = outcome else {
        panic!("{outcome:?}");
    };
    let after = ops::status(&fx.config);
    let live = after.live.unwrap();
    assert_eq!(live.release, release);
    assert!(live.verified && !live.signed_by_previous);
    assert!(live.published_at.ends_with('Z'));

    // Another key: the channel no longer verifies; status says so instead of trusting it.
    let other = keygen(&fx.dir.path().join("other"), None).unwrap().key;
    ops::set_path(&fx.config, Field::SigningKey, &other).unwrap();
    let wrong = ops::status(&fx.config);
    assert!(wrong.live.is_none());
    assert!(wrong
        .live_error
        .unwrap()
        .contains("does not verify with this signing key"));
}

#[test]
fn scan_reports_counts_lists_and_layout_and_writes_nothing() {
    let fx = fixture();
    let report = ops::scan(&fx.config, None).unwrap();
    assert!(report.has_changes);
    assert_eq!(report.files, 9);
    assert_eq!(report.added, 9);
    assert_eq!(report.added_paths.paths.len(), 9);
    assert_eq!(report.added_paths.more, 0);
    assert!(report.layout_line.starts_with("Pack folder: "));
    assert!(report
        .layout_line
        .ends_with("(install-root layout: contains mods/13thPandemic)"));
    assert_eq!(report.estimated_new_packs, 1);
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    // A dry run writes nothing, not even the lock.
    assert_eq!(fs::read_dir(&fx.site).unwrap().count(), 0);

    ops::publish_release(&fx.config, false, None).unwrap();
    let base = fx.pack.join("mods/13thPandemic");
    fs::write(base.join("mod.info"), b"changed\n").unwrap();
    fs::remove_file(base.join("Zomboid/Mods/m/f2.txt")).unwrap();
    put(&fx.pack, "mods/13thPandemic/new.txt", b"new");
    let recorder = Arc::new(Recorder::default());
    let report = ops::scan(&fx.config, Some(ObserverHandle(recorder.clone()))).unwrap();
    assert_eq!((report.added, report.changed, report.removed), (1, 1, 1));
    assert_eq!(report.added_paths.paths, ["mods/13thPandemic/new.txt"]);
    assert_eq!(report.changed_paths.paths, ["mods/13thPandemic/mod.info"]);
    assert_eq!(
        report.removed_paths.paths,
        ["mods/13thPandemic/Zomboid/Mods/m/f2.txt"]
    );
    assert!(report.previous_release.is_some());
    assert!(recorder.phases.lock().unwrap().contains(&"hashing"));
    assert!(recorder.stages.lock().unwrap().is_empty());
}

#[test]
fn path_lists_are_capped() {
    let list = ops::scan_report(pz13p_publish::publish::PublishSummary {
        added_paths: (0..ops::LIST_CAP + 7).map(|n| format!("p{n}")).collect(),
        ..Default::default()
    })
    .added_paths;
    assert_eq!(list.paths.len(), ops::LIST_CAP);
    assert_eq!(list.more, 7);
}

#[test]
fn launcher_xml_missing_or_older_than_the_launcher_folder_warns() {
    let fx = fixture();
    let base = fx.pack.join("mods/13thPandemic");
    fs::remove_file(base.join("Launcher.xml")).unwrap();
    let report = ops::scan(&fx.config, None).unwrap();
    assert_eq!(report.warnings, [ops::LAUNCHER_XML_MISSING]);

    put(&fx.pack, "mods/13thPandemic/Launcher.xml", b"zip");
    let xml = fs::File::options()
        .write(true)
        .open(base.join("Launcher.xml"))
        .unwrap();
    xml.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(3_600))
        .unwrap();
    // Launcher state alone never warns...
    put(&fx.pack, "mods/13thPandemic/Launcher/maintenance.lock", b"");
    put(&fx.pack, "mods/13thPandemic/Launcher/backup/x", b"x");
    assert!(ops::launcher_xml_warnings(&base).is_empty());
    // ...a newer source file does.
    put(
        &fx.pack,
        "mods/13thPandemic/Launcher/ProjectZomboid/media/a.txt",
        b"x",
    );
    let warnings = ops::launcher_xml_warnings(&base);
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("newer than Launcher.xml"));
    // Never published, never blocking.
    let report = ops::scan(&fx.config, None).unwrap();
    assert!(report.has_changes);
    assert!(report
        .added_paths
        .paths
        .iter()
        .all(|p| !p.starts_with("mods/13thPandemic/Launcher/")));
}

#[test]
fn publish_produces_a_site_that_verify_accepts_and_no_change_needs_force() {
    let fx = fixture();
    let recorder = Arc::new(Recorder::default());
    let outcome =
        ops::publish_release(&fx.config, false, Some(ObserverHandle(recorder.clone()))).unwrap();
    let PublishOutcome::Published {
        release,
        previous_release,
        new_packs,
        ..
    } = outcome
    else {
        panic!("{outcome:?}");
    };
    assert!(previous_release.is_none());
    assert_eq!(new_packs, 1);
    assert_eq!(
        *recorder.stages.lock().unwrap(),
        [
            stage::WRITING_MANIFEST,
            stage::SWITCHING_CHANNEL,
            stage::BOOKKEEPING
        ]
    );
    let phases = recorder.phases.lock().unwrap().clone();
    assert!(phases.contains(&"hashing") && phases.contains(&"compressing"));

    let verified = ops::verify_live(&fx.config, None).unwrap();
    assert_eq!(verified.release, release);
    assert_eq!(verified.files, 9);
    assert!(verified
        .line
        .starts_with(&format!("Release {release} verified: 9 files")));

    // Nothing changed: no release unless forced.
    let again = ops::publish_release(&fx.config, false, None).unwrap();
    assert!(matches!(
        again,
        PublishOutcome::NothingChanged { previous_release: Some(ref p), history_repaired: false } if *p == release
    ));
    assert!(!ops::scan(&fx.config, None).unwrap().has_changes);
    let forced = ops::publish_release(&fx.config, true, None).unwrap();
    let PublishOutcome::Published {
        previous_release, ..
    } = forced
    else {
        panic!("{forced:?}");
    };
    assert_eq!(previous_release.as_deref(), Some(release.as_str()));
}

#[test]
fn verify_without_a_release_is_an_error() {
    let fx = fixture();
    let error = format!("{:#}", ops::verify_live(&fx.config, None).unwrap_err());
    assert!(error.contains("nothing is published yet"), "{error}");
}

#[test]
fn a_held_site_lock_is_reported_with_the_library_message() {
    let fx = fixture();
    let _held = SiteLock::acquire(&fx.site).unwrap();
    let outcome = ops::publish_release(&fx.config, false, None).unwrap();
    let PublishOutcome::Failed { error } = outcome else {
        panic!("{outcome:?}");
    };
    assert!(error.contains("another pz13p-publish run"), "{error}");
    // A scan takes no lock and still works.
    assert!(ops::scan(&fx.config, None).is_ok());
}

#[test]
fn library_refusals_are_failures_and_missing_settings_are_errors() {
    let fx = fixture();
    put(&fx.pack, "mods/13thPandemic/stray.key", b"secret");
    let outcome = ops::publish_release(&fx.config, false, None).unwrap();
    let PublishOutcome::Failed { error } = outcome else {
        panic!("{outcome:?}");
    };
    assert!(error.contains("look like private keys"), "{error}");
    assert!(!pz13p_publish::site::channel_path(&fx.site).exists());

    let missing = fx.dir.path().join("missing").join(config::CONFIG_FILE);
    let error = format!(
        "{:#}",
        ops::publish_release(&missing, false, None).unwrap_err()
    );
    assert!(error.contains("does not exist yet"), "{error}");
    let partial = fx.dir.path().join("partial").join(config::CONFIG_FILE);
    fs::create_dir_all(partial.parent().unwrap()).unwrap();
    config::save_field(&partial, Field::Site, &fx.site).unwrap();
    let error = format!("{:#}", ops::scan(&partial, None).unwrap_err());
    assert!(error.contains("choose the pack folder first"), "{error}");
}

#[test]
fn live_but_incomplete_maps_to_its_own_outcome() {
    let outcome = ops::classify(Err(anyhow::Error::new(LiveButIncomplete {
        release: "r9".to_owned(),
        error: anyhow::anyhow!("disk full"),
    })));
    let PublishOutcome::LiveIncomplete { release, error } = outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(release, "r9");
    assert!(
        error.contains("r9 IS LIVE") && error.contains("disk full"),
        "{error}"
    );
    assert!(matches!(
        ops::classify(Err(anyhow::anyhow!("boom"))),
        PublishOutcome::Failed { .. }
    ));
}

/// The real thing: the history write fails after the channel swap.
#[cfg(unix)]
#[test]
fn a_bookkeeping_failure_after_the_channel_swap_is_live_but_incomplete() {
    use std::os::unix::fs::PermissionsExt;
    let fx = fixture();
    let publisher_dir = fx.site.join(".publisher");
    let hook_dir = publisher_dir.clone();
    let recorder = Arc::new(Recorder {
        on_stage: Some(Box::new(move |name| {
            if name == stage::BOOKKEEPING {
                fs::set_permissions(&hook_dir, fs::Permissions::from_mode(0o555)).unwrap();
            }
        })),
        ..Recorder::default()
    });
    let outcome =
        ops::publish_release(&fx.config, false, Some(ObserverHandle(recorder.clone()))).unwrap();
    fs::set_permissions(&publisher_dir, fs::Permissions::from_mode(0o755)).unwrap();
    if let PublishOutcome::Published { .. } = outcome {
        // Running as root: permissions do not stop the write; nothing to check.
        return;
    }
    let PublishOutcome::LiveIncomplete { release, error } = outcome else {
        panic!("{outcome:?}");
    };
    assert!(error.contains("IS LIVE"), "{error}");
    // The release really is live, and the next publish reconciles the history and says so
    // (the UI's "bookkeeping finished"); a further one has nothing left to repair.
    assert_eq!(ops::status(&fx.config).live.unwrap().release, release);
    assert!(matches!(
        ops::publish_release(&fx.config, false, None).unwrap(),
        PublishOutcome::NothingChanged { history_repaired: true, previous_release: Some(ref p) } if *p == release
    ));
    assert!(matches!(
        ops::publish_release(&fx.config, false, None).unwrap(),
        PublishOutcome::NothingChanged {
            history_repaired: false,
            ..
        }
    ));
}

#[test]
fn a_broken_publish_toml_marks_every_path_row_unusable() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(config::CONFIG_FILE);
    fs::write(&path, "pack = [").unwrap();
    let status = ops::status(&path);
    assert!(status.config.error.is_some());
    for check in [&status.pack, &status.site, &status.key] {
        assert_eq!(check.state, "invalid");
        assert_eq!(
            check.message.as_deref(),
            Some("publish.toml cannot be used")
        );
    }
}

#[test]
fn free_space_queries_a_unc_share_root_with_a_trailing_backslash() {
    let wide = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
    for (input, expected) in [
        (r"\\server\pz13p-site", r"\\server\pz13p-site\"),
        (r"\\server\pz13p-site\", r"\\server\pz13p-site\"),
        (r"D:\site", r"D:\site\"),
        (r"C:\", r"C:\"),
        ("/srv/site/", "/srv/site/"),
    ] {
        assert_eq!(
            ops::with_trailing_backslash(wide(input)),
            wide(expected),
            "{input}"
        );
    }
}

#[test]
fn the_close_warning_speaks_about_the_running_operation() {
    let publish = crate::close_warning(crate::PUBLISH);
    assert!(publish.contains("channel is switched last"), "{publish}");
    let prune = crate::close_warning(crate::PRUNE);
    assert!(
        prune.contains("clean-up") && prune.contains("live release is never deleted"),
        "{prune}"
    );
    assert!(!prune.contains("channel"), "{prune}");
}

#[test]
fn saving_keeps_comments_seed_globs_and_previous_key() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(config::CONFIG_FILE);
    let text = "# owner note\r\npack = 'C:\\old\\pack'\r\n\r\n# the site\r\nsite = '/srv/site'\r\nsigning_key = 'keys/pack-signing.key'\r\nseed_globs = [\"mods/13thPandemic/Zomboid/options.ini\"]\r\nprevious_public_key = 'AAAA'\r\n";
    fs::write(&path, text).unwrap();
    let new_pack = dir.path().join("new pack");
    config::save_field(&path, Field::Pack, &new_pack).unwrap();
    let saved = fs::read_to_string(&path).unwrap();
    assert!(saved.contains("# owner note") && saved.contains("# the site"));
    assert!(
        saved.contains(&format!("pack = '{}'", new_pack.display())),
        "{saved}"
    );
    assert!(saved.contains("signing_key = 'keys/pack-signing.key'"));
    let loaded = pz13p_publish::config::PublishConfig::load(&path).unwrap();
    assert_eq!(loaded.pack.unwrap(), new_pack);
    assert_eq!(
        loaded.seed_globs.unwrap(),
        ["mods/13thPandemic/Zomboid/options.ini"]
    );
    assert_eq!(loaded.previous_public_key.unwrap(), "AAAA");
    assert_eq!(
        loaded.signing_key.unwrap(),
        dir.path().join("keys/pack-signing.key")
    );
    // A path with a quote falls back to an escaped string and still round-trips.
    let odd = dir.path().join("it's here");
    config::save_field(&path, Field::Site, &odd).unwrap();
    assert_eq!(
        pz13p_publish::config::PublishConfig::load(&path)
            .unwrap()
            .site
            .unwrap(),
        odd
    );
    // Relative paths are refused; a broken file is never overwritten.
    assert!(config::save_field(&path, Field::Site, Path::new("rel")).is_err());
    fs::write(&path, "pack = [").unwrap();
    assert!(config::save_field(&path, Field::Site, &odd).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "pack = [");
}

#[test]
fn a_new_config_comes_from_the_documented_template_without_placeholders() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(config::CONFIG_FILE);
    let site = dir.path().join("site");
    config::save_field(&path, Field::Site, &site).unwrap();
    let saved = fs::read_to_string(&path).unwrap();
    assert!(saved.contains("seed_globs"));
    assert!(saved.contains("# previous_public_key"));
    let loaded = pz13p_publish::config::PublishConfig::load(&path).unwrap();
    assert_eq!(loaded.site.unwrap(), site);
    assert!(loaded.pack.is_none() && loaded.signing_key.is_none());
    assert_eq!(
        loaded.seed_globs.unwrap(),
        pz13p_publish::publish::DEFAULT_SEED_GLOBS
    );
}

#[test]
fn a_signing_key_inside_the_site_or_pack_is_refused_when_saving() {
    let fx = fixture();
    let inside = fx.site.join("pack-signing.key");
    fs::copy(&fx.key, &inside).unwrap();
    assert!(ops::set_path(&fx.config, Field::SigningKey, &inside).is_err());
    let in_pack = fx.pack.join("k.key");
    assert!(ops::set_path(&fx.config, Field::SigningKey, &in_pack).is_err());
    // Unchanged on disk.
    let loaded = pz13p_publish::config::PublishConfig::load(&fx.config).unwrap();
    assert_eq!(loaded.signing_key.unwrap(), fx.key);
}

#[test]
fn prune_previews_then_deletes_and_waits_for_accept_history() {
    let fx = fixture();
    let mut releases = Vec::new();
    for n in 0..4u8 {
        put(&fx.pack, "mods/13thPandemic/mod.info", &[b'a' + n; 50]);
        match ops::publish_release(&fx.config, false, None).unwrap() {
            PublishOutcome::Published { release, .. } => releases.push(release),
            other => panic!("{other:?}"),
        }
    }
    let preview = ops::prune_site(&fx.config, 3, true, false).unwrap();
    assert_eq!(preview.deleted_releases, [releases[0].clone()]);
    assert!(preview.lines[1]
        .text
        .starts_with("would delete 1 release(s)"));
    assert!(pz13p_publish::site::manifest_path(&fx.site, &releases[0]).exists());
    let real = ops::prune_site(&fx.config, 3, false, false).unwrap();
    assert_eq!(real.deleted_releases, [releases[0].clone()]);
    assert!(real.error.is_none());
    assert!(!pz13p_publish::site::manifest_path(&fx.site, &releases[0]).exists());

    // Lost history: nothing deleted until a second run with accept-history.
    fs::remove_file(pz13p_publish::site::history_path(&fx.site)).unwrap();
    let first = ops::prune_site(&fx.config, 1, false, true).unwrap();
    assert!(first.history_incomplete.is_some() && first.accept_refused);
    assert!(first.deleted_releases.is_empty());
    assert!(first
        .lines
        .iter()
        .any(|l| l.warning && l.text.contains("--accept-history")));
    let second = ops::prune_site(&fx.config, 1, false, true).unwrap();
    assert!(second.accepted_history);
    assert_eq!(second.kept_releases, [releases[3].clone()]);
    assert_eq!(second.deleted_releases.len(), 2);
    assert!(ops::verify_live(&fx.config, None).is_ok());
}

#[test]
fn tauri_config_is_separate_from_the_launcher_offline_and_minimal() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let read = |path: &Path| -> serde_json::Value {
        serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
    };
    let conf = read(&dir.join("tauri.conf.json"));
    let launcher = read(&dir.join("../../tauri.conf.json"));
    assert_eq!(conf["identifier"], "net.13thpandemic.distributor");
    assert_eq!(conf["productName"], "13th Pandemic Distributor");
    assert_ne!(conf["identifier"], launcher["identifier"]);
    assert_ne!(conf["productName"], launcher["productName"]);
    // Portable exe: no installer bundle, no updater.
    assert_eq!(conf["bundle"]["active"], false);
    assert!(conf.get("plugins").is_none());
    // The launcher's 'self'-only CSP, unchanged.
    assert_eq!(
        conf["app"]["security"]["csp"],
        launcher["app"]["security"]["csp"]
    );
    let caps = read(&dir.join("capabilities/default.json"));
    assert_eq!(
        caps["permissions"],
        serde_json::json!(["core:default", "dialog:allow-open"])
    );
}
