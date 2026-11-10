use std::fs;

use sha2::{Digest, Sha256};
use tempfile::TempDir;

use crate::optimization::{
    apply_to_root, optimization_status_at_root, restore_to_root, StatusKind,
};

use super::helpers::{fixture_roots, write};

#[test]
fn optimization_backs_up_overwritten_files_and_restores_all_owned_files() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, game) = fixture_roots(&temp);
    write(
        &workshop.join("mods/13thPandemic/ProjectZomboid/a.txt"),
        b"optimized",
    );
    write(
        &workshop.join("mods/13thPandemic/ProjectZomboid/new.txt"),
        b"new",
    );
    write(&game.join("a.txt"), b"original");

    // When
    let applied = apply_to_root(&workshop, &game);
    let restored = applied.and_then(|_| restore_to_root(&workshop, &game));

    // Then
    assert!(restored.is_ok());
    assert_eq!(
        fs::read(game.join("a.txt")).expect("restored file should exist"),
        b"original"
    );
    assert!(!game.join("new.txt").exists());
}

#[test]
fn restore_restores_original_when_an_overwritten_destination_is_missing() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, game) = fixture_roots(&temp);
    write(
        &workshop.join("mods/13thPandemic/ProjectZomboid/a.txt"),
        b"optimized",
    );
    write(&game.join("a.txt"), b"original");
    apply_to_root(&workshop, &game).expect("optimization apply should succeed");
    fs::remove_file(game.join("a.txt")).expect("overwritten destination should be removed");

    // When
    let result = restore_to_root(&workshop, &game);

    // Then
    assert!(result.is_ok());
    assert_eq!(
        fs::read(game.join("a.txt")).expect("original file should be restored"),
        b"original"
    );
}

#[test]
fn restore_restores_original_when_an_overwritten_destination_drifts() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, game) = fixture_roots(&temp);
    write(
        &workshop.join("mods/13thPandemic/ProjectZomboid/a.txt"),
        b"optimized",
    );
    write(&game.join("a.txt"), b"original");
    apply_to_root(&workshop, &game).expect("optimization apply should succeed");
    write(&game.join("a.txt"), b"changed by the user");

    // When
    let result = restore_to_root(&workshop, &game);

    // Then
    assert!(result.is_ok());
    assert_eq!(
        fs::read(game.join("a.txt")).expect("original file should be restored"),
        b"original"
    );
}

#[test]
fn restore_succeeds_when_an_optimization_created_file_is_already_absent() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, game) = fixture_roots(&temp);
    write(
        &workshop.join("mods/13thPandemic/ProjectZomboid/new.txt"),
        b"optimized",
    );
    apply_to_root(&workshop, &game).expect("optimization apply should succeed");
    fs::remove_file(game.join("new.txt")).expect("created destination should be removed");

    // When
    let result = restore_to_root(&workshop, &game);

    // Then
    assert!(result.is_ok());
    assert!(!game.join("new.txt").exists());
    assert!(!workshop
        .join("mods/13thPandemic/Launcher/optimizations.json")
        .exists());
}

#[test]
fn optimization_uses_locked_launcher_manifest_and_backup_locations() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, game) = fixture_roots(&temp);
    write(
        &workshop.join("mods/13thPandemic/ProjectZomboid/owned.txt"),
        b"optimized",
    );
    write(&game.join("owned.txt"), b"original");

    // When
    apply_to_root(&workshop, &game).expect("optimization apply should succeed");
    let manifest = workshop.join("mods/13thPandemic/Launcher/optimizations.json");
    let owner = workshop.join("mods/13thPandemic/Launcher/optimizations.owner");
    let backup = workshop.join("mods/13thPandemic/Launcher/backup/ProjectZomboid/owned.txt");

    // Then
    assert!(manifest.exists());
    let manifest_bytes = fs::read(&manifest).expect("manifest should be readable");
    let owner: serde_json::Value =
        serde_json::from_slice(&fs::read(owner).expect("owner sidecar should be readable"))
            .expect("owner sidecar should parse");
    assert_eq!(owner["version"], 1);
    assert_eq!(
        owner["manifest_sha256"],
        format!("{:x}", Sha256::digest(&manifest_bytes))
    );
    assert_eq!(
        owner["manifest"],
        serde_json::from_slice::<serde_json::Value>(&manifest_bytes)
            .expect("manifest should parse")
    );
    assert_eq!(fs::read(backup).expect("backup should exist"), b"original");
    assert!(!workshop.join(".13p-launcher").exists());
}

#[test]
fn restore_removes_only_locked_launcher_backup_and_manifest_state() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, game) = fixture_roots(&temp);
    write(
        &workshop.join("mods/13thPandemic/ProjectZomboid/owned.txt"),
        b"optimized",
    );
    write(&game.join("owned.txt"), b"original");
    write(
        &workshop.join("mods/13thPandemic/Launcher/unrelated.txt"),
        b"keep",
    );
    apply_to_root(&workshop, &game).expect("optimization apply should succeed");

    // When
    let restored = restore_to_root(&workshop, &game);

    // Then
    assert!(restored.is_ok());
    assert!(!workshop
        .join("mods/13thPandemic/Launcher/optimizations.json")
        .exists());
    assert!(!workshop
        .join("mods/13thPandemic/Launcher/optimizations.owner")
        .exists());
    assert!(!workshop
        .join("mods/13thPandemic/Launcher/backup/ProjectZomboid")
        .exists());
    assert_eq!(
        fs::read(workshop.join("mods/13thPandemic/Launcher/unrelated.txt"))
            .expect("unrelated launcher state should remain"),
        b"keep"
    );
}

#[test]
fn optimization_is_idempotent_when_source_is_unchanged() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, game) = fixture_roots(&temp);
    write(
        &workshop.join("mods/13thPandemic/ProjectZomboid/a.txt"),
        b"optimized",
    );
    apply_to_root(&workshop, &game).expect("first apply should succeed");

    // When
    let result = apply_to_root(&workshop, &game).expect("second apply should succeed");

    // Then
    assert!(result.already);
    assert!(!result.applied);
}

#[test]
fn optimization_requires_restore_when_source_hash_changes() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, game) = fixture_roots(&temp);
    let source = workshop.join("mods/13thPandemic/ProjectZomboid/a.txt");
    write(&source, b"first");
    apply_to_root(&workshop, &game).expect("first apply should succeed");
    write(&source, b"other");

    // When
    let status = optimization_status_at_root(&workshop, &game).expect("status should be readable");
    let reapplied = apply_to_root(&workshop, &game);

    // Then
    assert_eq!(status.state, StatusKind::SourceChanged);
    assert!(reapplied.is_err());
}

#[test]
fn restore_allows_source_content_changes_when_source_path_remains_a_file() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, game) = fixture_roots(&temp);
    let source = workshop.join("mods/13thPandemic/ProjectZomboid/a.txt");
    write(&source, b"first");
    write(&game.join("a.txt"), b"original");
    apply_to_root(&workshop, &game).expect("optimization apply should succeed");
    write(&source, b"changed after apply");

    // When
    let result = restore_to_root(&workshop, &game);

    // Then
    assert!(result.is_ok());
    assert_eq!(
        fs::read(game.join("a.txt")).expect("original file should restore"),
        b"original"
    );
}

#[test]
fn restore_succeeds_when_the_live_optimization_source_is_removed_after_apply() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, game) = fixture_roots(&temp);
    let source_root = workshop.join("mods/13thPandemic/ProjectZomboid");
    write(&source_root.join("a.txt"), b"optimized");
    write(&game.join("a.txt"), b"original");
    apply_to_root(&workshop, &game).expect("optimization apply should succeed");
    fs::remove_dir_all(&source_root).expect("source fixture should be removed");

    // When
    let result = restore_to_root(&workshop, &game);

    // Then
    assert!(result.is_ok());
    assert_eq!(
        fs::read(game.join("a.txt")).expect("original file should restore"),
        b"original"
    );
}

#[test]
fn optimization_reports_destination_changed_when_a_managed_file_drifts() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, game) = fixture_roots(&temp);
    write(
        &workshop.join("mods/13thPandemic/ProjectZomboid/a.txt"),
        b"optimized",
    );
    apply_to_root(&workshop, &game).expect("first apply should succeed");
    write(&game.join("a.txt"), b"drifted");

    // When
    let status = optimization_status_at_root(&workshop, &game).expect("status should be readable");
    let reapplied = apply_to_root(&workshop, &game);

    // Then
    assert_eq!(status.state, StatusKind::DestinationChanged);
    assert_eq!(
        serde_json::to_value(&status).expect("status should serialize")["state"],
        "destination_changed"
    );
    assert!(reapplied.is_err());
}

#[test]
fn optimization_rolls_back_prior_copies_when_a_later_copy_fails() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, game) = fixture_roots(&temp);
    let source = workshop.join("mods/13thPandemic/ProjectZomboid");
    write(&source.join("a.txt"), b"optimized");
    write(&source.join("z/child.txt"), b"blocked");
    write(&game.join("a.txt"), b"original");
    write(&game.join("z"), b"not a directory");

    // When
    let result = apply_to_root(&workshop, &game);

    // Then
    assert!(result.is_err());
    assert_eq!(
        fs::read(game.join("a.txt")).expect("original should remain"),
        b"original"
    );
    assert!(!workshop
        .join("mods/13thPandemic/Launcher/optimizations.json")
        .exists());
}

// NS-10 / AR-5: Apply, restore and pending recovery share the overlap guard Status uses.
#[test]
fn apply_rejects_game_root_inside_workshop_without_writing() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, _game) = fixture_roots(&temp);
    write(
        &workshop.join("mods/13thPandemic/ProjectZomboid/a.txt"),
        b"optimized",
    );
    let overlapping = workshop.join("mods/13thPandemic");

    // When
    let result = apply_to_root(&workshop, &overlapping);

    // Then
    assert!(matches!(
        result,
        Err(crate::error::BackendError::InvalidPath(ref message)) if message.contains("overlap")
    ));
    assert!(!overlapping.join("a.txt").exists());
    let launcher = overlapping.join("Launcher");
    assert!(!launcher.join("optimizations.json").exists());
    assert!(!launcher.join("optimizations.pending.json").exists());
    assert!(!launcher.join("backup").exists());
}

#[test]
fn apply_rejects_game_root_containing_workshop() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let game = temp.path().join("game");
    let workshop = game.join("workshop");
    write(
        &workshop.join("mods/13thPandemic/ProjectZomboid/a.txt"),
        b"optimized",
    );

    // When
    let result = apply_to_root(&workshop, &game);

    // Then
    assert!(matches!(
        result,
        Err(crate::error::BackendError::InvalidPath(_))
    ));
    assert!(!game.join("a.txt").exists());
}

#[test]
fn restore_and_recovery_reject_overlapping_roots() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, _game) = fixture_roots(&temp);
    let overlapping = workshop.join("mods/13thPandemic");
    fs::create_dir_all(&overlapping).expect("overlap fixture should be created");

    // When
    let restore = restore_to_root(&workshop, &overlapping);
    let recovery = crate::optimization::recover_pending_at_root(&workshop, &overlapping);
    let status = optimization_status_at_root(&workshop, &overlapping);

    // Then
    assert!(matches!(
        restore,
        Err(crate::error::BackendError::InvalidPath(_))
    ));
    assert!(matches!(
        recovery,
        Err(crate::error::BackendError::InvalidPath(_))
    ));
    assert!(matches!(
        status,
        Err(crate::error::BackendError::InvalidPath(_))
    ));
}

#[test]
fn overlap_guard_accepts_sibling_roots_sharing_a_name_prefix() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let workshop = temp.path().join("root");
    let game = temp.path().join("root-game");
    fs::create_dir_all(&game).expect("game fixture should be created");
    write(
        &workshop.join("mods/13thPandemic/ProjectZomboid/a.txt"),
        b"optimized",
    );

    // When
    let applied = apply_to_root(&workshop, &game);
    let status = optimization_status_at_root(&workshop, &game);
    let restored = restore_to_root(&workshop, &game);

    // Then
    assert!(applied.is_ok());
    assert_eq!(
        status.expect("status should succeed").state,
        StatusKind::Applied
    );
    assert!(restored.is_ok());
}
