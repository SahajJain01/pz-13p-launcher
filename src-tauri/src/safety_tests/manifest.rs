use std::{fs, path::Path};

use sha2::Digest;
use tempfile::TempDir;

use crate::optimization::{optimization_status_at_root, restore_to_root};

use super::helpers::{fixture_roots, write};

fn write_manifest_with_owner(workshop: &Path, game: &Path, entries: serde_json::Value) {
    let destination_root = fs::canonicalize(game)
        .expect("game fixture should canonicalize")
        .to_string_lossy()
        .replace('/', "\\");
    let manifest = serde_json::json!({
        "version": 1,
        "destination_root": destination_root,
        "entries": entries
    });
    let bytes = serde_json::to_vec(&manifest).expect("manifest fixture should serialize");
    let launcher = workshop.join("mods/13thPandemic/Launcher");
    write(&launcher.join("optimizations.json"), &bytes);
    write(
        &launcher.join("optimizations.owner"),
        &serde_json::to_vec(&serde_json::json!({
            "version": 1,
            "manifest_sha256": format!("{:x}", sha2::Sha256::digest(&bytes)),
            "manifest": manifest
        }))
        .expect("owner fixture should serialize"),
    );
}

fn created_entry(relative_path: &str) -> serde_json::Value {
    serde_json::json!({
        "relative_path": relative_path,
        "source_size": 1,
        "source_sha256": "00",
        "state": "created",
        "backup_relative_path": null,
        "backup_size": null,
        "backup_sha256": null
    })
}

#[cfg(unix)]
#[test]
fn manifest_read_rejects_dangling_reparse_marker() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, game) = fixture_roots(&temp);
    let marker = workshop.join("mods/13thPandemic/Launcher/optimizations.json");
    fs::create_dir_all(marker.parent().expect("marker should have a parent"))
        .expect("launcher fixture should be created");
    std::os::unix::fs::symlink("missing-manifest-target", &marker)
        .expect("dangling marker symlink should be created");

    // When
    let result = optimization_status_at_root(&workshop, &game);

    // Then
    assert!(result.is_err());
}

#[test]
fn manifest_rejects_unnormalized_relative_paths() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, game) = fixture_roots(&temp);
    write_manifest_with_owner(
        &workshop,
        &game,
        serde_json::json!([created_entry("folder/./file.txt")]),
    );

    // When
    let result = optimization_status_at_root(&workshop, &game);

    // Then
    assert!(result.is_err());
}

#[test]
fn manifest_rejects_duplicate_normalized_relative_paths() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, game) = fixture_roots(&temp);
    write_manifest_with_owner(
        &workshop,
        &game,
        serde_json::json!([created_entry("file.txt"), created_entry("file.txt")]),
    );

    // When
    let result = optimization_status_at_root(&workshop, &game);

    // Then
    assert!(result.is_err());
}

#[test]
fn restore_rejects_mismatched_backup_relative_paths() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, game) = fixture_roots(&temp);
    let unowned_state_file =
        workshop.join("mods/13thPandemic/Launcher/backup/ProjectZomboid/mods/unowned.txt");
    write(&unowned_state_file, b"not a backup");
    write(&game.join("a.txt"), b"game file");
    let hash = format!("{:x}", sha2::Sha256::digest(b"not a backup"));
    write_manifest_with_owner(
        &workshop,
        &game,
        serde_json::json!([{
            "relative_path": "a.txt",
            "source_size": 12,
            "source_sha256": hash,
            "state": "overwritten",
            "backup_relative_path": "mods/unowned.txt",
            "backup_size": 12,
            "backup_sha256": hash
        }]),
    );

    // When
    let result = restore_to_root(&workshop, &game);

    // Then
    assert!(result.is_err());
    assert_eq!(
        fs::read(game.join("a.txt")).expect("game file should remain"),
        b"game file"
    );
}

#[cfg(windows)]
#[test]
fn manifest_rejects_case_equivalent_windows_relative_paths() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, game) = fixture_roots(&temp);
    write_manifest_with_owner(
        &workshop,
        &game,
        serde_json::json!([
            created_entry("Folder/file.txt"),
            created_entry("folder/FILE.txt")
        ]),
    );

    // When
    let result = optimization_status_at_root(&workshop, &game);

    // Then
    assert!(result.is_err());
}
