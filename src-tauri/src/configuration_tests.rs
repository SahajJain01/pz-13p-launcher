use crate::{archive, launch, lock, optimization, paths, settings};

#[test]
fn archive_source_is_beside_data_not_inside_it() {
    let temp = TempDir::new().unwrap();
    let expected = temp.path().join("mods/13thPandemic/Launcher.xml");
    assert_eq!(archive::source_path(temp.path()), expected);
    zip_fixture(temp.path(), &[]);
    assert!(expected.is_file());
    assert_eq!(
        archive::Bundle::open(temp.path()).unwrap().allocations(),
        [8, 12]
    );
    assert!(!paths::PackRoot::from_workshop(temp.path())
        .launcher_root()
        .exists());
}

#[test]
fn nested_archive_is_not_an_apply_fallback() {
    let temp = TempDir::new().unwrap();
    zip_fixture(temp.path(), &[]);
    let nested = paths::PackRoot::from_workshop(temp.path())
        .data_root()
        .join("Workshop/13thPandemic/Contents/mods/13thPandemic/Launcher.xml");
    fs::create_dir_all(nested.parent().unwrap()).unwrap();
    fs::rename(archive::source_path(temp.path()), &nested).unwrap();
    assert!(matches!(
        archive::Bundle::open(temp.path()),
        Err(crate::error::BackendError::NotFound(_))
    ));
}

#[test]
fn delete_data_preserves_top_level_archive_but_clears_nested_copy() {
    let temp = TempDir::new().unwrap();
    zip_fixture(temp.path(), &[]);
    let source = archive::source_path(temp.path());
    let original = fs::read(&source).unwrap();
    let data = paths::PackRoot::from_workshop(temp.path()).data_root();
    fs::create_dir_all(data.join("Workshop")).unwrap();
    fs::write(data.join("Workshop/Launcher.xml"), b"obsolete").unwrap();
    crate::maintenance::delete_data_at_root(temp.path()).unwrap();
    assert_eq!(fs::read(&source).unwrap(), original);
    assert!(!data.join("Workshop").exists());
}

fn write_archive(workshop: &Path, entries: &[(&str, &[u8])]) {
    let path = archive::source_path(workshop);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
    for (name, data) in entries {
        zip.start_file(
            *name,
            zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored),
        )
        .unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap();
}

#[test]
fn archive_rejects_exact_duplicate_records_hidden_by_zip_index() {
    let temp = TempDir::new().unwrap();
    zip_fixture(temp.path(), &[("Launcher/other/nestex.txt", b"bad")]);
    let path = archive::source_path(temp.path());
    let mut bytes = fs::read(&path).unwrap();
    let name = b"Launcher/other/nestex.txt";
    for offset in 0..=bytes.len() - name.len() {
        if &bytes[offset..offset + name.len()] == name {
            bytes[offset..offset + name.len()].copy_from_slice(b"Launcher/other/nested.txt");
        }
    }
    fs::write(path, bytes).unwrap();
    assert!(archive::Bundle::open(temp.path()).is_err());
}

#[test]
fn archive_rejects_unix_links_windows_reparse_attributes_and_special_files() {
    for attributes in [0o120777u32 << 16, 0x400u32, 0o010644u32 << 16] {
        let temp = TempDir::new().unwrap();
        zip_fixture(temp.path(), &[]);
        let path = archive::source_path(temp.path());
        let mut bytes = fs::read(&path).unwrap();
        let central = bytes
            .windows(4)
            .position(|value| value == [0x50, 0x4b, 0x01, 0x02])
            .unwrap();
        bytes[central + 38..central + 42].copy_from_slice(&attributes.to_le_bytes());
        fs::write(path, bytes).unwrap();
        assert!(archive::Bundle::open(temp.path()).is_err());
    }
}

#[test]
fn corrupt_unselected_preset_blocks_apply_before_any_game_mutation() {
    let temp = TempDir::new().unwrap();
    let workshop = temp.path().join("workshop");
    let game = temp.path().join("game");
    fs::create_dir_all(&game).unwrap();
    fs::write(game.join("ProjectZomboid64.json"), b"vanilla").unwrap();
    zip_fixture(&workshop, &[]);
    let path = archive::source_path(&workshop);
    let mut bytes = fs::read(&path).unwrap();
    let payload = bytes
        .windows(6)
        .position(|value| value == b"twelve")
        .unwrap();
    bytes[payload] = b'T';
    fs::write(path, bytes).unwrap();
    let lock = lock::acquire_maintenance_lock(&workshop).unwrap();
    assert!(optimization::apply_archive_locked(&lock, &game, Some(8)).is_err());
    assert_eq!(
        fs::read(game.join("ProjectZomboid64.json")).unwrap(),
        b"vanilla"
    );
    assert!(!game.join("media/new.txt").exists());
    assert!(!paths::PackRoot::from_workshop(&workshop)
        .backup_root()
        .exists());
}

#[test]
fn source_hash_changes_require_cleanup_and_status_discovers_all_presets() {
    let temp = TempDir::new().unwrap();
    let workshop = temp.path().join("workshop");
    let game = temp.path().join("game");
    fs::create_dir_all(&game).unwrap();
    let entries = [
        ("Launcher/ProjectZomboid/media/file", b"aaaa".as_slice()),
        (
            "Launcher/Allocation/8GB/ProjectZomboid64.json",
            b"8".as_slice(),
        ),
    ];
    write_archive(&workshop, &entries);
    let lock = lock::acquire_maintenance_lock(&workshop).unwrap();
    assert_eq!(
        optimization::archive_status_locked(&lock, &game, None)
            .unwrap()
            .available_allocations,
        [8]
    );
    assert!(optimization::apply_archive_locked(&lock, &game, None).is_err());
    optimization::apply_archive_locked(&lock, &game, Some(8)).unwrap();
    assert_eq!(
        optimization::archive_status_locked(&lock, &game, Some(8))
            .unwrap()
            .state,
        optimization::StatusKind::Applied
    );
    write_archive(&workshop, &[(entries[0].0, b"bbbb"), entries[1]]);
    assert!(optimization::apply_archive_locked(&lock, &game, Some(8)).is_err());
    assert_eq!(fs::read(game.join("media/file")).unwrap(), b"aaaa");
    assert_eq!(
        optimization::archive_status_locked(&lock, &game, Some(8))
            .unwrap()
            .state,
        optimization::StatusKind::SourceChanged
    );
}

// TG-2: changing only the selected RAM allocation after Apply is a source change. Status
// reports it, Apply refuses without touching Game, and reverting the choice is idempotent.
#[test]
fn allocation_change_after_apply_requires_restore_before_reapply() {
    // Given: the archive applied with the 8 GB preset
    let temp = TempDir::new().unwrap();
    let workshop = temp.path().join("workshop");
    let game = temp.path().join("game");
    fs::create_dir_all(&game).unwrap();
    fs::write(game.join("ProjectZomboid64.json"), b"vanilla").unwrap();
    zip_fixture(&workshop, &[]);
    let lock = lock::acquire_maintenance_lock(&workshop).unwrap();
    optimization::apply_archive_locked(&lock, &game, Some(8)).unwrap();
    let manifest = paths::PackRoot::from_workshop(&workshop)
        .launcher_root()
        .join("optimizations.json");
    let manifest_bytes = fs::read(&manifest).unwrap();

    // When: the user selects the 12 GB preset
    let status = optimization::archive_status_locked(&lock, &game, Some(12)).unwrap();
    let reapply = optimization::apply_archive_locked(&lock, &game, Some(12));

    // Then
    assert_eq!(status.state, optimization::StatusKind::SourceChanged);
    assert!(matches!(
        reapply,
        Err(crate::error::BackendError::SourceChanged)
    ));
    assert_eq!(
        fs::read(game.join("ProjectZomboid64.json")).unwrap(),
        b"eight"
    );
    assert_eq!(fs::read(&manifest).unwrap(), manifest_bytes);
    assert_eq!(
        optimization::archive_status_locked(&lock, &game, Some(8))
            .unwrap()
            .state,
        optimization::StatusKind::Applied
    );
    assert!(
        optimization::apply_archive_locked(&lock, &game, Some(8))
            .unwrap()
            .already
    );
}

// TG-2: preferences live outside cleanup, so a corrupt preferences file neither blocks
// Delete Data / Delete Everything nor is touched by them.
//
// Regression pin (FR-8a): this cannot fail today. By design no cleanup path reads
// preferences (`delete_*_at_path` read only `installRoot` to resolve the root, and fall back
// to the default install root when the file is unreadable; see
// `install::tests::unreadable_settings_still_allow_cleanup_on_the_default_install_root`) and
// the config directory is outside the pack, so it only pins that structure. It fails if a
// future change makes cleanup load preferences or widens cleanup to reach the config
// directory.
#[test]
fn cleanup_succeeds_and_leaves_corrupt_preferences_untouched() {
    let temp = TempDir::new().unwrap();
    let workshop = temp.path().join("workshop");
    let config = temp.path().join("config");
    let data = paths::PackRoot::from_workshop(&workshop).data_root();
    fs::create_dir_all(&config).unwrap();
    let preferences = config.join("launcher-settings.json");
    fs::write(&preferences, b"broken").unwrap();
    assert!(settings::read_at(&config, &workshop).is_err());
    for delete_everything in [false, true] {
        fs::create_dir_all(data.join("Saves")).unwrap();
        fs::write(data.join("Saves/x.bin"), b"data").unwrap();
        if delete_everything {
            crate::maintenance::delete_everything_at_roots(&workshop, None).unwrap();
        } else {
            crate::maintenance::delete_data_at_root(&workshop).unwrap();
        }
        assert!(!data.join("Saves").exists());
        assert_eq!(fs::read(&preferences).unwrap(), b"broken");
    }
}

// TG-2: the settings key is case-insensitive on Windows, so differently cased spellings of
// the same Workshop folder share one preference entry stored under the lower-case identity.
#[cfg(windows)]
#[test]
fn preferences_identity_is_case_insensitive_on_windows() {
    let temp = TempDir::new().unwrap();
    let config = temp.path().join("config");
    let workshop = temp.path().join("Workshop");
    fs::create_dir_all(&workshop).unwrap();
    let saved = settings::LauncherSettings {
        use_agent: true,
        allocation_gb: None,
    };
    settings::save_at(&config, &temp.path().join("WORKSHOP"), saved.clone(), &[]).unwrap();
    assert_eq!(
        settings::read_at(&config, &temp.path().join("workshop")).unwrap(),
        saved
    );
    let stored = fs::read_to_string(config.join("launcher-settings.json")).unwrap();
    let key = paths::root_identity(&workshop).unwrap().to_lowercase();
    assert!(
        stored.contains(&serde_json::to_string(&key).unwrap()),
        "{stored}"
    );
}

#[test]
fn legacy_manifest_without_archive_metadata_remains_restorable() {
    let temp = TempDir::new().unwrap();
    let workshop = temp.path().join("workshop");
    let game = temp.path().join("game");
    let source = paths::PackRoot::from_workshop(&workshop).legacy_source_root();
    fs::create_dir_all(&source).unwrap();
    fs::create_dir_all(&game).unwrap();
    fs::write(source.join("old-file"), b"mod").unwrap();
    fs::write(game.join("old-file"), b"original").unwrap();
    optimization::apply_to_root(&workshop, &game).unwrap();
    let manifest = fs::read_to_string(
        paths::PackRoot::from_workshop(&workshop)
            .launcher_root()
            .join("optimizations.json"),
    )
    .unwrap();
    assert!(!manifest.contains("archive"));
    assert!(!archive::source_path(&workshop).exists());
    crate::maintenance::delete_everything_at_roots(&workshop, Some(&game)).unwrap();
    assert_eq!(fs::read(game.join("old-file")).unwrap(), b"original");
}

#[test]
fn corrupt_preferences_are_not_silently_reset_or_overwritten() {
    let temp = TempDir::new().unwrap();
    let config = temp.path().join("config");
    fs::create_dir_all(&config).unwrap();
    let file = config.join("launcher-settings.json");
    fs::write(&file, b"broken").unwrap();
    assert!(settings::read_at(&config, temp.path()).is_err());
    assert!(settings::save_at(
        &config,
        temp.path(),
        settings::LauncherSettings::default(),
        &[]
    )
    .is_err());
    assert_eq!(fs::read(file).unwrap(), b"broken");
}

#[test]
fn invalid_optional_archive_does_not_hide_preferences_or_block_agent_updates() {
    for empty_zip in [false, true] {
        let temp = TempDir::new().unwrap();
        let config = temp.path().join("config");
        let workshop = temp.path().join("workshop");
        zip_fixture(&workshop, &[]);
        settings::save_at(
            &config,
            &workshop,
            settings::LauncherSettings {
                use_agent: true,
                allocation_gb: Some(8),
            },
            &[8],
        )
        .unwrap();
        if empty_zip {
            write_archive(&workshop, &[("Launcher/ProjectZomboid/file", b"file")]);
        } else {
            fs::write(archive::source_path(&workshop), b"truncated zip").unwrap();
        }
        let loaded = settings::read_for_workshop(&config, &workshop).unwrap();
        assert!(loaded.use_agent);
        assert_eq!(loaded.allocation_gb, None);
        let saved = settings::save_for_workshop(
            &config,
            &workshop,
            settings::LauncherSettings {
                use_agent: false,
                allocation_gb: None,
            },
        )
        .unwrap();
        assert!(!saved.use_agent);
        assert!(settings::save_for_workshop(
            &config,
            &workshop,
            settings::LauncherSettings {
                use_agent: false,
                allocation_gb: Some(8)
            }
        )
        .is_err());
    }
}

#[cfg(windows)]
#[test]
fn archive_and_preferences_reject_filesystem_links() {
    let temp = TempDir::new().unwrap();
    let workshop = temp.path().join("workshop");
    zip_fixture(&workshop, &[]);
    let archive_path = archive::source_path(&workshop);
    let outside = temp.path().join("outside");
    let archive_parent = archive_path.parent().unwrap();
    fs::rename(archive_parent, &outside).unwrap();
    junction::create(&outside, archive_parent).unwrap();
    assert!(archive::Bundle::open(&workshop).is_err());
    let config = temp.path().join("config");
    junction::create(&outside, &config).unwrap();
    assert!(settings::read_at(&config, &workshop).is_err());
    junction::delete(&config).unwrap();
    junction::delete(archive_parent).unwrap();
}
use std::{fs, io::Write, path::Path};
use tempfile::TempDir;

fn zip_fixture(workshop: &Path, extra: &[(&str, &[u8])]) {
    let path = archive::source_path(workshop);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
    for (name, contents) in [
        ("Launcher/ProjectZomboid/media/new.txt", b"new".as_slice()),
        (
            "Launcher/ProjectZomboid/zombie/original.txt",
            b"mod".as_slice(),
        ),
        (
            "Launcher/Allocation/8GB/ProjectZomboid64.json",
            b"eight".as_slice(),
        ),
        (
            "Launcher/Allocation/12GB/ProjectZomboid64.json",
            b"twelve".as_slice(),
        ),
        ("Launcher/other/nested.txt", b"other".as_slice()),
    ]
    .into_iter()
    .chain(extra.iter().copied())
    {
        zip.start_file(
            name,
            zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored),
        )
        .unwrap();
        zip.write_all(contents).unwrap();
    }
    zip.finish().unwrap();
}

#[test]
fn both_launch_modes_have_exact_order_and_windows_cachedir() {
    let path = Path::new("D:/Steam/workshop/3487726294");
    let suffix = [
        r"-cachedir=D:\Steam\workshop\3487726294\mods\13thPandemic\Zomboid",
        "-connect=13thpandemic.mywire.org",
        "-port=16261",
    ];
    for agent in [false, true] {
        let mut expected = vec!["-applaunch", "108600"];
        if agent {
            expected.extend(["-agentlib:zbNative", "--"]);
        }
        expected.extend(suffix);
        assert_eq!(
            launch::build_launch_args_with_agent("108600", path, agent),
            expected
        );
    }
}

#[test]
fn archive_maps_every_nonpreset_file_and_only_the_selected_preset() {
    let temp = TempDir::new().unwrap();
    zip_fixture(temp.path(), &[]);
    let archive = archive::Bundle::open(temp.path()).unwrap();
    assert_eq!(archive.allocations(), vec![8, 12]);
    let staged = archive.stage(12).unwrap();
    assert_eq!(
        fs::read(staged.path().join("media/new.txt")).unwrap(),
        b"new"
    );
    assert_eq!(
        fs::read(staged.path().join("other/nested.txt")).unwrap(),
        b"other"
    );
    assert_eq!(
        fs::read(staged.path().join("ProjectZomboid64.json")).unwrap(),
        b"twelve"
    );
    assert!(!staged.path().join("Allocation").exists());
    assert!(!staged.path().join("ProjectZomboid").exists());
}

#[test]
fn archive_rejects_unsafe_and_conflicting_entries_even_in_unselected_presets() {
    for name in [
        "../outside",
        "/outside",
        "C:/outside",
        "Launcher/../outside",
        "Launcher/file:ads",
        "Launcher/NUL.txt",
        "Launcher/file.",
        "Launcher/ProjectZomboid/MEDIA/new.txt",
        "Launcher/media",
        "Launcher/Allocation/08GB/ProjectZomboid64.json",
        "Launcher/Allocation/16GB/extra.txt",
        "Launcher/Allocation/12GB/link/child",
        "Outside/file",
    ] {
        let temp = TempDir::new().unwrap();
        zip_fixture(temp.path(), &[(name, b"bad")]);
        assert!(
            archive::Bundle::open(temp.path()).is_err(),
            "accepted {name}"
        );
    }
}

#[test]
fn preferences_persist_per_workshop_and_stale_presets_clear() {
    let temp = TempDir::new().unwrap();
    let config = temp.path().join("config");
    let workshop = temp.path().join("workshop");
    let other = temp.path().join("other");
    fs::create_dir_all(&workshop).unwrap();
    fs::create_dir_all(&other).unwrap();
    assert_eq!(
        settings::read_at(&config, &workshop).unwrap(),
        settings::LauncherSettings::default()
    );
    settings::save_at(
        &config,
        &workshop,
        settings::LauncherSettings {
            use_agent: true,
            allocation_gb: Some(12),
        },
        &[8, 12],
    )
    .unwrap();
    assert!(settings::read_at(&config, &workshop).unwrap().use_agent);
    assert!(!settings::read_at(&config, &other).unwrap().use_agent);
    let cleared = settings::reconcile_at(&config, &workshop, &[8]).unwrap();
    assert_eq!(cleared.allocation_gb, None);
    assert!(cleared.use_agent);
    assert_eq!(settings::read_at(&config, &workshop).unwrap(), cleared);
    assert!(settings::save_at(
        &config,
        &workshop,
        settings::LauncherSettings {
            use_agent: false,
            allocation_gb: Some(99)
        },
        &[8]
    )
    .is_err());
}

#[test]
fn archive_apply_and_delete_everything_preserve_top_level_archive_for_reapply() {
    let temp = TempDir::new().unwrap();
    let workshop = temp.path().join("workshop");
    let game = temp.path().join("game");
    fs::create_dir_all(game.join("zombie")).unwrap();
    fs::write(game.join("zombie/original.txt"), b"vanilla").unwrap();
    fs::write(game.join("unrelated"), b"keep").unwrap();
    zip_fixture(&workshop, &[]);
    let source_bytes = fs::read(archive::source_path(&workshop)).unwrap();
    let data = paths::PackRoot::from_workshop(&workshop).data_root();
    fs::create_dir_all(data.join("Workshop")).unwrap();
    fs::write(data.join("Workshop/Launcher.xml"), b"old nested archive").unwrap();
    let apply = |gb| {
        let lock = lock::acquire_maintenance_lock(&workshop).unwrap();
        optimization::apply_archive_locked(&lock, &game, Some(gb))
    };
    assert!(apply(8).unwrap().applied);
    assert!(apply(8).unwrap().already);
    assert!(apply(12).is_err());
    assert_eq!(
        fs::read(
            paths::PackRoot::from_workshop(&workshop)
                .backup_root()
                .join("zombie/original.txt")
        )
        .unwrap(),
        b"vanilla"
    );
    assert!(!paths::PackRoot::from_workshop(&workshop)
        .backup_root()
        .join("media/new.txt")
        .exists());
    crate::maintenance::delete_everything_at_roots(&workshop, Some(&game)).unwrap();
    assert_eq!(
        fs::read(game.join("zombie/original.txt")).unwrap(),
        b"vanilla"
    );
    assert!(!game.join("media/new.txt").exists());
    assert_eq!(fs::read(game.join("unrelated")).unwrap(), b"keep");
    assert_eq!(
        fs::read(archive::source_path(&workshop)).unwrap(),
        source_bytes
    );
    assert_eq!(fs::read_dir(&data).unwrap().count(), 0);
    assert!(apply(12).unwrap().applied);
}

// NS-11: preference and archive failures keep their own labels instead of "Unsafe path".
#[test]
fn preference_and_archive_errors_are_labelled_by_kind() {
    let temp = TempDir::new().unwrap();
    let config = temp.path().join("config");
    fs::create_dir_all(&config).unwrap();
    fs::write(config.join("launcher-settings.json"), b"broken").unwrap();
    let settings_error = settings::read_at(&config, temp.path()).unwrap_err();
    assert!(
        settings_error
            .to_string()
            .starts_with("Invalid launcher settings: Invalid preferences"),
        "{settings_error}"
    );
    let unavailable = settings::save_at(
        &temp.path().join("other-config"),
        temp.path(),
        settings::LauncherSettings {
            use_agent: false,
            allocation_gb: Some(8),
        },
        &[],
    )
    .unwrap_err();
    assert!(matches!(
        unavailable,
        crate::error::BackendError::InvalidSettings(_)
    ));

    let workshop = temp.path().join("workshop");
    zip_fixture(&workshop, &[]);
    fs::write(archive::source_path(&workshop), b"truncated zip").unwrap();
    let archive_error = archive::Bundle::open(&workshop).err().unwrap();
    assert!(
        archive_error
            .to_string()
            .starts_with("Invalid optimization archive: Launcher.xml"),
        "{archive_error}"
    );
}

#[test]
fn contended_preferences_lock_reports_busy() {
    let temp = TempDir::new().unwrap();
    let config = temp.path().join("config");
    fs::create_dir_all(&config).unwrap();
    let held = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(config.join("launcher-settings.lock"))
        .unwrap();
    held.try_lock().unwrap();
    assert!(matches!(
        settings::read_at(&config, temp.path()),
        Err(crate::error::BackendError::MaintenanceBusy)
    ));
    drop(held);
    assert!(settings::read_at(&config, temp.path()).is_ok());
}

/// AGENTS.md: package.json, Cargo.toml (and its Cargo.lock entry) and tauri.conf.json report
/// the same release version.
#[test]
fn release_versions_are_synchronized() {
    let version = env!("CARGO_PKG_VERSION");
    let package: serde_json::Value =
        serde_json::from_str(include_str!("../../package.json")).unwrap();
    let tauri: serde_json::Value =
        serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
    assert_eq!(package["version"], version);
    assert_eq!(tauri["version"], version);
    let lock = include_str!("../Cargo.lock");
    assert!(
        lock.contains(&format!("name = \"tauri-app\"\nversion = \"{version}\"\n")),
        "Cargo.lock records tauri-app {version}"
    );
    assert_eq!(version, "0.5.0", "the self-hosted pack release line");
}
