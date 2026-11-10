use std::{fs, path::Path};

use sha2::Digest;
use tempfile::TempDir;

use crate::{
    maintenance::delete_everything_at_roots,
    optimization::{apply_to_root, recover_pending_at_root, restore_to_root},
};

use super::helpers::{fixture_roots, write};

fn rewrite_manifest_and_rehash_owner(workshop: &Path, mutate: impl FnOnce(&mut serde_json::Value)) {
    let launcher = workshop.join("mods/13thPandemic/Launcher");
    let manifest_path = launcher.join("optimizations.json");
    let mut manifest: serde_json::Value = serde_json::from_slice(
        &fs::read(&manifest_path).expect("manifest fixture should be readable"),
    )
    .expect("manifest fixture should parse");
    mutate(&mut manifest);
    let bytes = serde_json::to_vec_pretty(&manifest).expect("changed manifest should serialize");
    write(&manifest_path, &bytes);
    let owner_path = launcher.join("optimizations.owner");
    let mut owner: serde_json::Value =
        serde_json::from_slice(&fs::read(&owner_path).expect("owner fixture should be readable"))
            .expect("owner fixture should parse");
    owner["manifest_sha256"] = serde_json::json!(format!("{:x}", sha2::Sha256::digest(&bytes)));
    write(
        &owner_path,
        &serde_json::to_vec_pretty(&owner).expect("owner fixture should serialize"),
    );
}

fn write_manifest_without_owner(workshop: &Path, game: &Path, entries: serde_json::Value) {
    let destination_root = fs::canonicalize(game)
        .expect("game fixture should canonicalize")
        .to_string_lossy()
        .replace('/', "\\");
    let manifest = serde_json::json!({
        "version": 1,
        "destination_root": destination_root,
        "entries": entries
    });
    write(
        &workshop.join("mods/13thPandemic/Launcher/optimizations.json"),
        &serde_json::to_vec(&manifest).expect("manifest fixture should serialize"),
    );
}

#[test]
fn restore_rejects_forged_matching_hash_created_entry_without_mutating_unrelated_file() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, game) = fixture_roots(&temp);
    let unrelated = game.join("unrelated.txt");
    let optimized = b"optimized file";
    write(
        &workshop.join("mods/13thPandemic/ProjectZomboid/unrelated.txt"),
        optimized,
    );
    write(&unrelated, optimized);
    write_manifest_without_owner(
        &workshop,
        &game,
        serde_json::json!([{
            "relative_path": "unrelated.txt",
            "source_size": optimized.len(),
            "source_sha256": format!("{:x}", sha2::Sha256::digest(optimized)),
            "state": "created",
            "backup_relative_path": null,
            "backup_size": null,
            "backup_sha256": null
        }]),
    );

    // When
    let result = restore_to_root(&workshop, &game);

    // Then
    assert!(result.is_err());
    assert_eq!(fs::read(&unrelated).expect("file should remain"), optimized);
    assert!(workshop
        .join("mods/13thPandemic/Launcher/optimizations.json")
        .exists());
}

#[test]
fn restore_rejects_forged_matching_hash_overwritten_entry_without_mutating_unrelated_file() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, game) = fixture_roots(&temp);
    let optimized = b"optimized file";
    let original = b"unrelated user file";
    let unrelated = game.join("unrelated.txt");
    let backup = workshop.join("mods/13thPandemic/Launcher/backup/ProjectZomboid/unrelated.txt");
    write(
        &workshop.join("mods/13thPandemic/ProjectZomboid/unrelated.txt"),
        optimized,
    );
    write(&unrelated, optimized);
    write(&backup, original);
    write_manifest_without_owner(
        &workshop,
        &game,
        serde_json::json!([{
            "relative_path": "unrelated.txt",
            "source_size": optimized.len(),
            "source_sha256": format!("{:x}", sha2::Sha256::digest(optimized)),
            "state": "overwritten",
            "backup_relative_path": "unrelated.txt",
            "backup_size": original.len(),
            "backup_sha256": format!("{:x}", sha2::Sha256::digest(original))
        }]),
    );

    // When
    let result = restore_to_root(&workshop, &game);

    // Then
    assert!(result.is_err());
    assert_eq!(fs::read(&unrelated).expect("file should remain"), optimized);
    assert!(backup.exists());
}

#[test]
fn delete_everything_rejects_forged_entry_before_mutating_data_or_unrelated_file() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, game) = fixture_roots(&temp);
    let unrelated = game.join("unrelated.txt");
    let data = workshop.join("mods/13thPandemic/Zomboid/Saves/keep.txt");
    let backup = workshop.join("mods/13thPandemic/Launcher/backup/ProjectZomboid/unrelated.txt");
    write(
        &workshop.join("mods/13thPandemic/ProjectZomboid/unrelated.txt"),
        b"optimized",
    );
    write(&unrelated, b"optimized");
    write(&data, b"user data");
    write(&backup, b"forged backup");
    write_manifest_without_owner(
        &workshop,
        &game,
        serde_json::json!([{
            "relative_path": "unrelated.txt",
            "source_size": 9,
            "source_sha256": format!("{:x}", sha2::Sha256::digest(b"optimized")),
            "state": "overwritten",
            "backup_relative_path": "unrelated.txt",
            "backup_size": 13,
            "backup_sha256": format!("{:x}", sha2::Sha256::digest(b"forged backup"))
        }]),
    );

    // When
    let result = delete_everything_at_roots(&workshop, Some(&game));

    // Then
    assert!(result.is_err());
    assert_eq!(
        fs::read(&unrelated).expect("file should remain"),
        b"optimized"
    );
    assert_eq!(fs::read(data).expect("data should remain"), b"user data");
}

#[test]
fn restore_rejects_manifest_changed_after_apply_with_original_owner_sidecar() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, game) = fixture_roots(&temp);
    let source = workshop.join("mods/13thPandemic/ProjectZomboid/owned.txt");
    let destination = game.join("owned.txt");
    let launcher = workshop.join("mods/13thPandemic/Launcher");
    write(&source, b"optimized");
    write(&destination, b"original");
    apply_to_root(&workshop, &game).expect("optimization apply should succeed");
    let manifest_path = launcher.join("optimizations.json");
    let mut manifest: serde_json::Value = serde_json::from_slice(
        &fs::read(&manifest_path).expect("manifest fixture should be readable"),
    )
    .expect("manifest fixture should parse");
    manifest["entries"][0]["source_size"] = serde_json::json!(999);
    write(
        &manifest_path,
        &serde_json::to_vec_pretty(&manifest).expect("changed manifest should serialize"),
    );

    // When
    let result = restore_to_root(&workshop, &game);

    // Then
    assert!(result.is_err());
    assert_eq!(
        fs::read(&destination).expect("file should remain"),
        b"optimized"
    );
    assert!(manifest_path.exists());
    assert!(launcher.join("optimizations.owner").exists());
    assert!(launcher.join("backup/ProjectZomboid/owned.txt").exists());
}

#[test]
fn unverified_pending_boundary_is_cleaned_without_trusting_it_for_game_mutation() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, game) = fixture_roots(&temp);
    let optimized = b"optimized";
    let source = workshop.join("mods/13thPandemic/ProjectZomboid/unrelated.txt");
    let destination = game.join("unrelated.txt");
    let launcher = workshop.join("mods/13thPandemic/Launcher");
    write(&source, optimized);
    write(&destination, optimized);
    write_manifest_without_owner(
        &workshop,
        &game,
        serde_json::json!([{
            "relative_path": "unrelated.txt",
            "source_size": optimized.len(),
            "source_sha256": format!("{:x}", sha2::Sha256::digest(optimized)),
            "state": "created",
            "backup_relative_path": null,
            "backup_size": null,
            "backup_sha256": null
        }]),
    );
    fs::rename(
        launcher.join("optimizations.json"),
        launcher.join("optimizations.pending.json"),
    )
    .expect("forged manifest should become pending");

    // When
    let result = recover_pending_at_root(&workshop, &game);

    // Then
    assert!(result.is_ok());
    assert_eq!(
        fs::read(destination).expect("file should remain"),
        optimized
    );
    assert!(!launcher.join("optimizations.pending.json").exists());
}

#[test]
fn restore_rejects_non_file_owner_sidecar_before_game_mutation() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, game) = fixture_roots(&temp);
    let source = workshop.join("mods/13thPandemic/ProjectZomboid/owned.txt");
    let destination = game.join("owned.txt");
    let launcher = workshop.join("mods/13thPandemic/Launcher");
    write(&source, b"optimized");
    write(&destination, b"original");
    apply_to_root(&workshop, &game).expect("optimization apply should succeed");
    let owner = launcher.join("optimizations.owner");
    fs::remove_file(&owner).expect("owner sidecar should be removed");
    fs::create_dir(&owner).expect("owner directory fixture should be created");

    // When
    let result = restore_to_root(&workshop, &game);

    // Then
    assert!(result.is_err());
    assert_eq!(
        fs::read(destination).expect("file should remain"),
        b"optimized"
    );
    assert!(launcher.join("optimizations.json").exists());
    assert!(launcher.join("backup/ProjectZomboid/owned.txt").exists());
}

#[test]
fn restore_rejects_an_omitted_owned_entry_even_when_the_manifest_hash_is_recomputed() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, game) = fixture_roots(&temp);
    let source = workshop.join("mods/13thPandemic/ProjectZomboid");
    write(&source.join("a.txt"), b"optimized-a");
    write(&source.join("b.txt"), b"optimized-b");
    write(&game.join("a.txt"), b"original-a");
    write(&game.join("b.txt"), b"original-b");
    apply_to_root(&workshop, &game).expect("optimization apply should succeed");
    rewrite_manifest_and_rehash_owner(&workshop, |manifest| {
        manifest["entries"]
            .as_array_mut()
            .expect("entries should be an array")
            .remove(1);
    });

    // When
    let result = restore_to_root(&workshop, &game);

    // Then
    assert!(result.is_err());
    assert_eq!(
        fs::read(game.join("a.txt")).expect("a should remain"),
        b"optimized-a"
    );
    assert_eq!(
        fs::read(game.join("b.txt")).expect("b should remain"),
        b"optimized-b"
    );
    assert!(workshop
        .join("mods/13thPandemic/Launcher/backup/ProjectZomboid/b.txt")
        .exists());
}

#[test]
fn restore_rejects_an_extra_owned_entry_even_when_the_manifest_hash_is_recomputed() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, game) = fixture_roots(&temp);
    let source = workshop.join("mods/13thPandemic/ProjectZomboid");
    write(&source.join("owned.txt"), b"optimized");
    apply_to_root(&workshop, &game).expect("optimization apply should succeed");
    write(&source.join("unowned.txt"), b"unowned");
    write(&game.join("unowned.txt"), b"unowned");
    rewrite_manifest_and_rehash_owner(&workshop, |manifest| {
        manifest["entries"]
            .as_array_mut()
            .expect("entries should be an array")
            .push(serde_json::json!({
                "relative_path": "unowned.txt",
                "source_size": 7,
                "source_sha256": format!("{:x}", sha2::Sha256::digest(b"unowned")),
                "state": "created",
                "backup_relative_path": null,
                "backup_size": null,
                "backup_sha256": null
            }));
    });

    // When
    let result = restore_to_root(&workshop, &game);

    // Then
    assert!(result.is_err());
    assert_eq!(
        fs::read(game.join("unowned.txt")).expect("unowned file should remain"),
        b"unowned"
    );
}

#[test]
fn delete_everything_rejects_an_omitted_owned_entry_before_data_or_game_mutation() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, game) = fixture_roots(&temp);
    let source = workshop.join("mods/13thPandemic/ProjectZomboid");
    let data = workshop.join("mods/13thPandemic/Zomboid/Saves/keep.txt");
    write(&source.join("a.txt"), b"optimized-a");
    write(&source.join("b.txt"), b"optimized-b");
    write(&game.join("a.txt"), b"original-a");
    write(&game.join("b.txt"), b"original-b");
    write(&data, b"keep");
    apply_to_root(&workshop, &game).expect("optimization apply should succeed");
    rewrite_manifest_and_rehash_owner(&workshop, |manifest| {
        manifest["entries"]
            .as_array_mut()
            .expect("entries should be an array")
            .remove(1);
    });

    // When
    let result = delete_everything_at_roots(&workshop, Some(&game));

    // Then
    assert!(result.is_err());
    assert_eq!(fs::read(data).expect("data should remain"), b"keep");
    assert_eq!(
        fs::read(game.join("a.txt")).expect("a should remain optimized"),
        b"optimized-a"
    );
    assert_eq!(
        fs::read(game.join("b.txt")).expect("b should remain optimized"),
        b"optimized-b"
    );
}

#[test]
fn restore_rejects_an_extra_backup_file_before_game_mutation() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, game) = fixture_roots(&temp);
    let source = workshop.join("mods/13thPandemic/ProjectZomboid/owned.txt");
    let destination = game.join("owned.txt");
    write(&source, b"optimized");
    write(&destination, b"original");
    apply_to_root(&workshop, &game).expect("optimization apply should succeed");
    write(
        &workshop.join("mods/13thPandemic/Launcher/backup/ProjectZomboid/extra.txt"),
        b"unowned backup",
    );

    // When
    let result = restore_to_root(&workshop, &game);

    // Then
    assert!(result.is_err());
    assert_eq!(
        fs::read(destination).expect("destination should remain optimized"),
        b"optimized"
    );
}
