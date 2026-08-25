use std::fs;

use tempfile::TempDir;

use crate::{
    cleanup::{clear_data_root, CleanupMode},
    optimization::{apply_to_root, restore_to_root},
};

use super::helpers::{fixture_roots, write};

#[test]
fn destructive_command_boundary_does_not_run_mutation_when_cancelled() {
    let mutated = std::cell::Cell::new(false);

    let result = crate::execute_if_confirmed(false, || {
        mutated.set(true);
        Ok(())
    });

    assert!(matches!(result, Err(crate::error::BackendError::Cancelled)));
    assert!(!mutated.get());
}

#[test]
fn destructive_command_boundary_runs_mutation_only_after_confirmation() {
    let mutated = std::cell::Cell::new(false);

    let result = crate::execute_if_confirmed(true, || {
        mutated.set(true);
        Ok(())
    });

    assert!(result.is_ok());
    assert!(mutated.get());
}

#[test]
fn delete_data_preserves_named_data_case_insensitively() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let data = temp.path().join("Zomboid");
    write(&data.join("lUa/keep.txt"), b"keep");
    write(&data.join("MODS/keep.txt"), b"keep");
    write(&data.join("OPTIONS.INI"), b"keep");
    write(&data.join("Saves/delete.txt"), b"delete");

    // When
    clear_data_root(&data, CleanupMode::PreserveUserConfig)
        .expect("selective cleanup should succeed");

    // Then
    assert!(data.join("lUa/keep.txt").exists());
    assert!(data.join("MODS/keep.txt").exists());
    assert!(data.join("OPTIONS.INI").exists());
    assert!(!data.join("Saves").exists());
}

#[test]
fn delete_everything_mode_clears_only_data_contents() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let data = temp.path().join("Zomboid");
    write(&data.join("Lua/keep.txt"), b"delete");
    write(&data.join("options.ini"), b"delete");

    // When
    clear_data_root(&data, CleanupMode::Everything).expect("full cleanup should succeed");

    // Then
    assert!(data.exists());
    assert_eq!(
        fs::read_dir(&data)
            .expect("data root should be readable")
            .count(),
        0
    );
}

#[test]
fn cleanup_leaves_a_truly_missing_data_root_as_a_no_op() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let data = temp.path().join("Zomboid");

    // When
    let result = clear_data_root(&data, CleanupMode::Everything);

    // Then
    assert_eq!(
        result.expect("missing data root should be a no-op").removed,
        0
    );
    assert!(fs::symlink_metadata(&data).is_err());
}

#[test]
fn delete_everything_flow_preserves_workshop_sources_and_unrelated_game_files() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, game) = fixture_roots(&temp);
    let source = workshop.join("mods/13thPandemic/ProjectZomboid/owned.txt");
    let data = workshop.join("mods/13thPandemic/Zomboid");
    write(&source, b"optimized");
    write(&game.join("owned.txt"), b"original");
    write(&game.join("unrelated.txt"), b"unrelated");
    write(&data.join("Saves/delete.txt"), b"cached data");
    apply_to_root(&workshop, &game).expect("optimization apply should succeed");

    // When
    let result = clear_data_root(&data, CleanupMode::Everything)
        .and_then(|_| restore_to_root(&workshop, &game).map(|_| ()));

    // Then
    assert!(result.is_ok());
    assert_eq!(
        fs::read(&source).expect("source should remain"),
        b"optimized"
    );
    assert_eq!(
        fs::read(game.join("owned.txt")).expect("owned file should restore"),
        b"original"
    );
    assert_eq!(
        fs::read(game.join("unrelated.txt")).expect("unrelated file should remain"),
        b"unrelated"
    );
    assert_eq!(
        fs::read_dir(data).expect("data root should remain").count(),
        0
    );
}

#[cfg(unix)]
#[test]
fn cleanup_rejects_symbolic_links_without_following_them() {
    use std::os::unix::fs::symlink;

    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let data = temp.path().join("Zomboid");
    let outside = temp.path().join("outside");
    write(&outside.join("keep.txt"), b"keep");
    fs::create_dir_all(&data).expect("data fixture should be created");
    symlink(&outside, data.join("linked")).expect("symlink fixture should be created");

    // When
    let result = clear_data_root(&data, CleanupMode::Everything);

    // Then
    assert!(result.is_err());
    assert!(outside.join("keep.txt").exists());
}

#[cfg(unix)]
#[test]
fn cleanup_rejects_dangling_data_root_instead_of_treating_it_as_missing() {
    use std::os::unix::fs::symlink;

    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let data = temp.path().join("Zomboid");
    symlink("missing-data-target", &data).expect("dangling root symlink should be created");

    // When
    let result = clear_data_root(&data, CleanupMode::Everything);

    // Then
    assert!(result.is_err());
    assert!(fs::symlink_metadata(&data).is_ok());
}
