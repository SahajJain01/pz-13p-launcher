use std::fs;

use tempfile::TempDir;

use crate::{
    launch::prepare_session,
    maintenance::{
        delete_data_at_root, delete_data_at_roots, delete_everything_at_roots,
        delete_everything_at_roots_with_post_clear_failure,
    },
    optimization::{
        apply_to_root, optimization_status_at_root, recover_pending_at_root, StatusKind,
    },
};

use super::helpers::{fixture_roots, write};

fn convert_committed_to_pending(workshop: &std::path::Path) {
    let launcher = workshop.join("mods/13thPandemic/Launcher");
    fs::rename(
        launcher.join("optimizations.json"),
        launcher.join("optimizations.pending.json"),
    )
    .expect("committed fixture should become pending");
}

fn launcher_root(workshop: &std::path::Path) -> std::path::PathBuf {
    workshop.join("mods/13thPandemic/Launcher")
}

fn applied_fixture() -> (TempDir, std::path::PathBuf, std::path::PathBuf) {
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, game) = fixture_roots(&temp);
    write(
        &workshop.join("mods/13thPandemic/ProjectZomboid/a.txt"),
        b"optimized",
    );
    write(&game.join("a.txt"), b"original");
    apply_to_root(&workshop, &game).expect("optimization apply should succeed");
    (temp, workshop, game)
}

#[test]
fn publication_recovery_cleans_manifest_temp_boundary_without_touching_game() {
    let (_temp, workshop, game) = applied_fixture();
    let launcher = launcher_root(&workshop);
    fs::rename(
        launcher.join("optimizations.json"),
        launcher.join("optimizations.pending.tmp"),
    )
    .expect("manifest should move to its first publication boundary");
    fs::remove_file(launcher.join("optimizations.owner"))
        .expect("owner does not exist at the first publication boundary");
    write(&game.join("a.txt"), b"original");

    let status = optimization_status_at_root(&workshop, &game)
        .expect("status should finish cleanup after the first publication boundary");

    assert_eq!(status.state, StatusKind::NotApplied);
    assert_eq!(
        fs::read(game.join("a.txt")).expect("game file exists"),
        b"original"
    );
    assert!(!launcher.join("optimizations.pending.tmp").exists());
    assert!(!launcher.join("backup/ProjectZomboid").exists());
}

#[test]
fn publication_recovery_rolls_back_verified_manifest_and_owner_temps() {
    let (_temp, workshop, game) = applied_fixture();
    let launcher = launcher_root(&workshop);
    fs::rename(
        launcher.join("optimizations.json"),
        launcher.join("optimizations.pending.tmp"),
    )
    .expect("manifest temp boundary should be created");
    fs::rename(
        launcher.join("optimizations.owner"),
        launcher.join("optimizations.owner.tmp"),
    )
    .expect("owner temp boundary should be created");

    let status = optimization_status_at_root(&workshop, &game)
        .expect("matching temporary publications should recover");

    assert_eq!(status.state, StatusKind::NotApplied);
    assert_eq!(
        fs::read(game.join("a.txt")).expect("game file exists"),
        b"original"
    );
    assert!(!launcher.join("optimizations.pending.tmp").exists());
    assert!(!launcher.join("optimizations.owner.tmp").exists());
}

#[test]
fn publication_recovery_rolls_back_pending_with_temporary_owner() {
    let (_temp, workshop, game) = applied_fixture();
    let launcher = launcher_root(&workshop);
    fs::rename(
        launcher.join("optimizations.json"),
        launcher.join("optimizations.pending.json"),
    )
    .expect("pending manifest boundary should be created");
    fs::rename(
        launcher.join("optimizations.owner"),
        launcher.join("optimizations.owner.tmp"),
    )
    .expect("temporary owner boundary should be created");

    let status = optimization_status_at_root(&workshop, &game)
        .expect("pending manifest with verified temporary owner should recover");

    assert_eq!(status.state, StatusKind::NotApplied);
    assert_eq!(
        fs::read(game.join("a.txt")).expect("game file exists"),
        b"original"
    );
    assert!(!launcher.join("optimizations.pending.json").exists());
    assert!(!launcher.join("optimizations.owner.tmp").exists());
}

#[test]
fn truncated_manifest_temp_is_removed_and_next_apply_succeeds() {
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, game) = fixture_roots(&temp);
    let launcher = launcher_root(&workshop);
    write(
        &workshop.join("mods/13thPandemic/ProjectZomboid/a.txt"),
        b"optimized",
    );
    write(&game.join("a.txt"), b"original");
    write(
        &launcher.join("optimizations.pending.tmp"),
        b"{\"version\":",
    );

    let status = optimization_status_at_root(&workshop, &game)
        .expect("a torn uninstalled manifest temp should be discarded");
    let apply = apply_to_root(&workshop, &game)
        .expect("maintenance should remain usable after torn-temp cleanup");

    assert_eq!(status.state, StatusKind::NotApplied);
    assert!(apply.applied);
    assert!(!launcher.join("optimizations.pending.tmp").exists());
}

#[test]
fn truncated_owner_temp_is_removed_and_next_apply_succeeds() {
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, game) = fixture_roots(&temp);
    let launcher = launcher_root(&workshop);
    write(
        &workshop.join("mods/13thPandemic/ProjectZomboid/a.txt"),
        b"optimized",
    );
    write(&game.join("a.txt"), b"original");
    write(&launcher.join("optimizations.owner.tmp"), b"{\"version\":");

    let status = optimization_status_at_root(&workshop, &game)
        .expect("a torn uninstalled owner temp should be discarded");
    let apply = apply_to_root(&workshop, &game)
        .expect("maintenance should remain usable after torn-temp cleanup");

    assert_eq!(status.state, StatusKind::NotApplied);
    assert!(apply.applied);
    assert!(!launcher.join("optimizations.owner.tmp").exists());
}

#[test]
fn mismatched_temporary_publication_is_discarded_without_mutating_game() {
    let (_temp, workshop, game) = applied_fixture();
    let launcher = launcher_root(&workshop);
    fs::rename(
        launcher.join("optimizations.json"),
        launcher.join("optimizations.pending.tmp"),
    )
    .expect("manifest temp boundary should be created");
    fs::rename(
        launcher.join("optimizations.owner"),
        launcher.join("optimizations.owner.tmp"),
    )
    .expect("owner temp boundary should be created");
    let mut manifest = fs::read(launcher.join("optimizations.pending.tmp"))
        .expect("manifest temp should be readable");
    manifest.push(b'\n');
    write(&launcher.join("optimizations.pending.tmp"), &manifest);

    let status = optimization_status_at_root(&workshop, &game)
        .expect("an inconsistent uninstalled temp pair should be discarded");

    assert_eq!(status.state, StatusKind::NotApplied);
    assert_eq!(
        fs::read(game.join("a.txt")).expect("game file should remain untouched"),
        b"optimized"
    );
    assert!(!launcher.join("optimizations.pending.tmp").exists());
    assert!(!launcher.join("optimizations.owner.tmp").exists());
    assert!(!launcher.join("backup/ProjectZomboid").exists());
}

#[test]
fn malformed_delete_everything_temp_without_commit_is_discarded_before_retry() {
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, game) = fixture_roots(&temp);
    let launcher = launcher_root(&workshop);
    let data = workshop.join("mods/13thPandemic/Zomboid/Saves/player.bin");
    write(&data, b"save");
    write(&launcher.join("delete-everything.tmp"), b"{\"phase\":");

    let retry = delete_everything_at_roots(&workshop, Some(&game))
        .expect("malformed uncommitted state must not deadlock retry");

    assert_eq!(retry.removed, 1);
    assert!(!data.exists());
    assert!(!launcher.join("delete-everything.tmp").exists());
}

#[test]
fn malformed_delete_everything_temp_preserves_committed_recovery_for_retry() {
    let (_temp, workshop, game) = applied_fixture();
    let launcher = launcher_root(&workshop);
    let data = workshop.join("mods/13thPandemic/Zomboid/Saves/player.bin");
    write(&data, b"save");
    let first = delete_everything_at_roots_with_post_clear_failure(&workshop, Some(&game));
    assert!(first.is_err());
    write(&launcher.join("delete-everything.tmp"), b"{\"phase\":");

    let retry = delete_everything_at_roots(&workshop, Some(&game))
        .expect("valid committed Data-cleared state must survive a malformed temp");

    assert_eq!(retry.removed, 1);
    assert_eq!(
        fs::read(game.join("a.txt")).expect("game file should be restored"),
        b"original"
    );
    assert!(!launcher.join("delete-everything.json").exists());
    assert!(!launcher.join("delete-everything.tmp").exists());
}

#[test]
fn next_status_operation_recovers_a_pending_optimization_transaction() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, game) = fixture_roots(&temp);
    write(
        &workshop.join("mods/13thPandemic/ProjectZomboid/a.txt"),
        b"optimized",
    );
    write(&game.join("a.txt"), b"original");
    apply_to_root(&workshop, &game).expect("optimization apply should succeed");
    convert_committed_to_pending(&workshop);

    // When
    let status =
        optimization_status_at_root(&workshop, &game).expect("status should recover pending state");

    // Then
    assert_eq!(status.state, StatusKind::NotApplied);
    assert_eq!(
        fs::read(game.join("a.txt")).expect("game file should be restored"),
        b"original"
    );
    assert!(!workshop
        .join("mods/13thPandemic/Launcher/optimizations.pending.json")
        .exists());
}

#[test]
fn pending_recovery_rejects_an_incomplete_backup_set_before_mutation() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, game) = fixture_roots(&temp);
    let source = workshop.join("mods/13thPandemic/ProjectZomboid");
    write(&source.join("a.txt"), b"optimized-a");
    write(&source.join("b.txt"), b"optimized-b");
    write(&game.join("a.txt"), b"original-a");
    write(&game.join("b.txt"), b"original-b");
    apply_to_root(&workshop, &game).expect("optimization apply should succeed");
    convert_committed_to_pending(&workshop);
    fs::remove_file(workshop.join("mods/13thPandemic/Launcher/backup/ProjectZomboid/b.txt"))
        .expect("one backup should be removed to inject failure");

    // When
    let result = recover_pending_at_root(&workshop, &game);

    // Then
    assert!(result.is_err());
    assert_eq!(
        fs::read(game.join("a.txt")).expect("other entry should remain optimized"),
        b"optimized-a"
    );
    assert!(workshop
        .join("mods/13thPandemic/Launcher/optimizations.pending.json")
        .exists());
    assert!(workshop
        .join("mods/13thPandemic/Launcher/backup/ProjectZomboid/a.txt")
        .exists());
}

#[test]
fn delete_everything_leaves_data_untouched_when_pending_recovery_fails() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, game) = fixture_roots(&temp);
    let source = workshop.join("mods/13thPandemic/ProjectZomboid/a.txt");
    let data = workshop.join("mods/13thPandemic/Zomboid/Saves/keep.txt");
    write(&source, b"optimized");
    write(&game.join("a.txt"), b"original");
    write(&data, b"keep");
    apply_to_root(&workshop, &game).expect("optimization apply should succeed");
    convert_committed_to_pending(&workshop);
    fs::remove_file(workshop.join("mods/13thPandemic/Launcher/backup/ProjectZomboid/a.txt"))
        .expect("backup removal should inject recovery failure");

    // When
    let result = delete_everything_at_roots(&workshop, Some(&game));

    // Then
    assert!(result.is_err());
    assert_eq!(fs::read(data).expect("data should remain"), b"keep");
}

#[test]
fn delete_everything_leaves_data_untouched_when_committed_preflight_fails() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, game) = fixture_roots(&temp);
    let source = workshop.join("mods/13thPandemic/ProjectZomboid/a.txt");
    let data = workshop.join("mods/13thPandemic/Zomboid/Saves/keep.txt");
    write(&source, b"optimized");
    write(&game.join("a.txt"), b"original");
    write(&data, b"keep");
    apply_to_root(&workshop, &game).expect("optimization apply should succeed");
    fs::remove_file(workshop.join("mods/13thPandemic/Launcher/backup/ProjectZomboid/a.txt"))
        .expect("backup removal should inject preflight failure");

    // When
    let result = delete_everything_at_roots(&workshop, Some(&game));

    // Then
    assert!(result.is_err());
    assert_eq!(fs::read(data).expect("data should remain"), b"keep");
}

#[test]
fn delete_everything_records_post_clear_failure_and_retry_restores_game() {
    let (_temp, workshop, game) = applied_fixture();
    let data = workshop.join("mods/13thPandemic/Zomboid/Saves/player.bin");
    let launcher = launcher_root(&workshop);
    write(&data, b"save");

    let first = delete_everything_at_roots_with_post_clear_failure(&workshop, Some(&game));

    assert!(first.is_err());
    assert!(!data.exists());
    assert_eq!(
        fs::read(game.join("a.txt")).expect("game file exists"),
        b"optimized"
    );
    assert!(launcher.join("delete-everything.json").exists());
    assert!(launcher.join("backup/ProjectZomboid/a.txt").exists());
    fs::rename(
        launcher.join("delete-everything.json"),
        launcher.join("delete-everything.tmp"),
    )
    .expect("retry should also recover an interrupted state-file publication");

    let retry = delete_everything_at_roots(&workshop, Some(&game))
        .expect("retry should resume Game rollback without repeating Data loss");

    assert_eq!(retry.removed, 1);
    assert_eq!(
        fs::read(game.join("a.txt")).expect("game file exists"),
        b"original"
    );
    assert!(!launcher.join("delete-everything.json").exists());
    assert!(!launcher.join("delete-everything.tmp").exists());
    assert!(!launcher.join("backup/ProjectZomboid").exists());
}

#[test]
fn play_refuses_post_clear_recovery_without_retaining_the_session_lease() {
    let (_temp, workshop, game) = applied_fixture();
    let launcher = launcher_root(&workshop);
    let data = workshop.join("mods/13thPandemic/Zomboid/Saves/player.bin");
    write(&data, b"save");
    let first = delete_everything_at_roots_with_post_clear_failure(&workshop, Some(&game));
    assert!(first.is_err());
    fs::rename(
        launcher.join("delete-everything.json"),
        launcher.join("delete-everything.tmp"),
    )
    .expect("fixture should represent an interrupted state publication");

    let play = prepare_session(
        &crate::paths::PackRoot::from_workshop(&workshop),
        |_| Ok(crate::settings::LauncherSettings::default()),
        || Some(game.clone()),
    );
    assert!(play.is_err(), "Play must stop before its spawn boundary");
    assert!(launcher.join("delete-everything.json").exists());
    assert!(!launcher.join("delete-everything.tmp").exists());

    let retry = delete_everything_at_roots(&workshop, Some(&game))
        .expect("failed Play preflight must release its attempted session lease");
    assert_eq!(retry.removed, 1);
    assert_eq!(
        fs::read(game.join("a.txt")).expect("game file should be restored"),
        b"original"
    );
}

#[test]
fn delete_everything_retry_reports_planned_count_after_clear_before_phase_commit() {
    let (_temp, workshop, game) = applied_fixture();
    let data_root = workshop.join("mods/13thPandemic/Zomboid");
    write(&data_root.join("Saves/player.bin"), b"save");
    let state = crate::lock::DeleteEverythingState::clearing(
        Some(crate::paths::root_identity(&game).expect("game identity should resolve")),
        1,
    );
    crate::lock::write_delete_everything_state(
        &crate::paths::PackRoot::from_workshop(&workshop),
        &state,
    )
    .expect("clearing phase should be durable before Data mutation");
    fs::remove_dir_all(data_root.join("Saves"))
        .expect("fixture should model a crash after clear but before phase commit");

    let retry = delete_everything_at_roots(&workshop, Some(&game))
        .expect("retry should complete rollback from the clearing phase");

    assert_eq!(retry.removed, 1);
    assert_eq!(
        fs::read(game.join("a.txt")).expect("game file exists"),
        b"original"
    );
}

#[test]
fn delete_data_refuses_pending_recovery_without_mutating_game_or_data() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, game) = fixture_roots(&temp);
    let source = workshop.join("mods/13thPandemic/ProjectZomboid/a.txt");
    let data = workshop.join("mods/13thPandemic/Zomboid/Saves/keep.txt");
    write(&source, b"optimized");
    write(&game.join("a.txt"), b"original");
    write(&data, b"keep");
    apply_to_root(&workshop, &game).expect("optimization apply should succeed");
    convert_committed_to_pending(&workshop);

    // When
    let result = delete_data_at_root(&workshop);

    // Then
    assert!(result.is_err());
    assert_eq!(fs::read(data).expect("data should remain"), b"keep");
    assert_eq!(
        fs::read(game.join("a.txt")).expect("game file should remain optimized"),
        b"optimized"
    );
}

#[test]
fn delete_data_recovers_verified_pending_copies_before_clearing_data() {
    let (_temp, workshop, game) = applied_fixture();
    let data = workshop.join("mods/13thPandemic/Zomboid/Saves/remove.txt");
    write(&data, b"remove");
    convert_committed_to_pending(&workshop);

    let result = delete_data_at_roots(&workshop, Some(&game))
        .expect("Delete Data should recover the pending Game transaction first");

    assert_eq!(result.removed, 1);
    assert!(!data.exists());
    assert_eq!(
        fs::read(game.join("a.txt")).expect("game file exists"),
        b"original"
    );
}

#[cfg(windows)]
#[test]
fn restore_retries_cleanup_after_an_observable_filesystem_cleanup_failure() {
    use std::os::windows::fs::OpenOptionsExt;

    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, game) = fixture_roots(&temp);
    let source = workshop.join("mods/13thPandemic/ProjectZomboid");
    let launcher = workshop.join("mods/13thPandemic/Launcher");
    let backup = launcher.join("backup/ProjectZomboid/a.txt");
    write(&source.join("a.txt"), b"optimized");
    write(&game.join("a.txt"), b"original");
    apply_to_root(&workshop, &game).expect("optimization apply should succeed");
    write(&game.join("a.txt"), b"original");
    fs::rename(
        launcher.join("optimizations.json"),
        launcher.join("optimizations.cleanup.json"),
    )
    .expect("fixture should represent a completed rollback awaiting cleanup");
    let locked_backup = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&backup)
        .expect("backup should be exclusively locked");

    // When
    let first = crate::optimization::restore_to_root(&workshop, &game);

    // Then
    assert!(first.is_err());
    assert!(launcher.join("optimizations.cleanup.json").exists());
    assert!(backup.exists());

    // Given the ordinary filesystem obstacle is repaired, when Restore is retried
    drop(locked_backup);
    let retry = crate::optimization::restore_to_root(&workshop, &game);

    // Then the retained state supports a complete recovery
    assert!(retry.is_ok());
    assert!(!launcher.join("optimizations.cleanup.json").exists());
    assert!(!launcher.join("backup/ProjectZomboid").exists());
    assert!(!launcher.join("optimizations.owner").exists());
}

// NS-1: a pending manifest whose owner sidecar vanished after install began must not
// discard the verified backups; that used to leave the Game folder optimized with the
// originals permanently deleted.
#[test]
fn pending_manifest_without_owner_keeps_backups_and_fails_closed() {
    // Given
    let (_temp, workshop, game) = applied_fixture();
    let launcher = launcher_root(&workshop);
    convert_committed_to_pending(&workshop);
    fs::remove_file(launcher.join("optimizations.owner")).expect("owner sidecar should be removed");
    let backup = launcher.join("backup/ProjectZomboid/a.txt");
    let data_file = workshop.join("mods/13thPandemic/Zomboid/Saves/x.bin");
    write(&data_file, b"data");

    // When: every maintenance entry point that recovers pending state is tried
    let recovery = recover_pending_at_root(&workshop, &game);
    let status = optimization_status_at_root(&workshop, &game);
    let delete_data = delete_data_at_roots(&workshop, Some(&game));
    let delete_everything = delete_everything_at_roots(&workshop, Some(&game));
    let restore = crate::optimization::restore_to_root(&workshop, &game);
    let apply = apply_to_root(&workshop, &game);
    // Play (FN-5/FR-7): the Data folder is removed first so a refusal that still created the
    // cachedir is visible.
    let data_root = workshop.join("mods/13thPandemic/Zomboid");
    let data_snapshot = fs::read(&data_file).expect("Data fixture exists");
    fs::remove_dir_all(&data_root).expect("Data fixture should be removable for the Play check");
    let pack = crate::paths::PackRoot::from_workshop(&workshop);
    let play_game = game.clone();
    let play = prepare_session(&pack, |_| Ok(Default::default()), move || Some(play_game));
    let play_created_cachedir = data_root.exists();
    write(&data_file, &data_snapshot);

    // Then: all refuse with the same fail-closed error and nothing is mutated
    assert!(
        !play_created_cachedir,
        "Play must refuse before creating the cachedir"
    );
    for (name, result) in [
        ("play", play.map(|_| ())),
        ("recover", recovery.map(|_| ())),
        ("status", status.map(|_| ())),
        ("delete data", delete_data.map(|_| ())),
        ("delete everything", delete_everything.map(|_| ())),
        ("restore", restore.map(|_| ())),
        ("apply", apply.map(|_| ())),
    ] {
        assert!(
            matches!(
                result,
                Err(crate::error::BackendError::InvalidManifest(ref message))
                    if message.contains("ownership sidecar is missing")
            ),
            "{name}: {result:?}"
        );
    }
    assert_eq!(fs::read(&data_file).expect("Data should survive"), b"data");
    assert!(!launcher.join("delete-everything.json").exists());
    assert_eq!(
        fs::read(&backup).expect("backup should survive"),
        b"original"
    );
    assert_eq!(
        fs::read(game.join("a.txt")).expect("game file exists"),
        b"optimized"
    );
    assert!(launcher.join("optimizations.pending.json").exists());
    // The refused Play did not keep its session lease.
    assert!(crate::lock::acquire_maintenance_lock(&workshop).is_ok());
}

// NS-1 follow-up: the fail-closed error blocks every maintenance path, so it must name the
// kept backup directory, the pending manifest, and a concrete next step.
#[test]
fn pending_manifest_without_owner_error_names_backups_and_next_step() {
    // Given
    let (_temp, workshop, game) = applied_fixture();
    let launcher = launcher_root(&workshop);
    convert_committed_to_pending(&workshop);
    fs::remove_file(launcher.join("optimizations.owner")).expect("owner sidecar should be removed");
    let pack = crate::paths::PackRoot::from_workshop(&workshop);

    // When
    let message = optimization_status_at_root(&workshop, &game)
        .map(|_| ())
        .expect_err("status must fail closed")
        .to_string();

    // Then
    assert!(
        message.contains(&pack.backup_root().display().to_string()),
        "{message}"
    );
    assert!(
        message.contains(
            &pack
                .launcher_root()
                .join("optimizations.pending.json")
                .display()
                .to_string()
        ),
        "{message}"
    );
    assert!(
        message.contains("Verify integrity of game files"),
        "{message}"
    );
    // FR-9/FN-2: Verify does not remove files Apply created, so the files listed as created
    // in the pending manifest must be removed before that manifest (their only list) is.
    assert!(
        message.contains("does not remove files the optimization added"),
        "{message}"
    );
    let created_step = message
        .find("every file listed as created")
        .expect("message must tell the user to remove created files");
    let delete_manifest_step = message
        .find("Then delete ")
        .expect("message must tell the user to delete the pending manifest afterwards");
    assert!(created_step < delete_manifest_step, "{message}");
    assert!(message.contains("and click Refresh"), "{message}");
}

// NS-9: status-driven recovery is idempotent; the second call performs no mutation.
#[test]
fn status_recovery_is_idempotent() {
    // Given
    let (_temp, workshop, game) = applied_fixture();
    convert_committed_to_pending(&workshop);

    // When
    let first = optimization_status_at_root(&workshop, &game).expect("first status recovers");
    let after_first = fs::read(game.join("a.txt")).expect("game file exists");
    write(&game.join("a.txt"), b"user change after recovery");
    let second = optimization_status_at_root(&workshop, &game).expect("second status succeeds");

    // Then
    assert_eq!(first.state, StatusKind::NotApplied);
    assert_eq!(second.state, StatusKind::NotApplied);
    assert_eq!(after_first, b"original");
    assert_eq!(
        fs::read(game.join("a.txt")).expect("game file exists"),
        b"user change after recovery"
    );
}

// NS-4: Delete Data resolves the Game root only when pending recovery needs it.
#[test]
fn delete_data_resolves_game_root_only_for_pending_recovery() {
    // Given: no optimization state, Data present, PZ not installed.
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, _game) = fixture_roots(&temp);
    write(
        &workshop.join("mods/13thPandemic/Zomboid/Saves/x.bin"),
        b"data",
    );
    let resolved = std::cell::Cell::new(false);

    // When
    let result = crate::maintenance::delete_data_resolving_game_root(
        &crate::maintenance::Confirmed::for_test(),
        &workshop,
        || {
            resolved.set(true);
            None
        },
    );

    // Then
    assert_eq!(result.expect("delete data should succeed").removed, 1);
    assert!(!resolved.get());
    assert!(!workshop.join("mods/13thPandemic/Zomboid/Saves").exists());
}

#[test]
fn delete_data_resolves_game_root_when_pending_recovery_is_required() {
    // Given
    let (_temp, workshop, game) = applied_fixture();
    convert_committed_to_pending(&workshop);
    write(
        &workshop.join("mods/13thPandemic/Zomboid/Saves/x.bin"),
        b"data",
    );
    let resolved = std::cell::Cell::new(false);

    // When
    let result = crate::maintenance::delete_data_resolving_game_root(
        &crate::maintenance::Confirmed::for_test(),
        &workshop,
        || {
            resolved.set(true);
            Some(game.clone())
        },
    );

    // Then
    assert!(result.is_ok());
    assert!(resolved.get());
    assert_eq!(
        fs::read(game.join("a.txt")).expect("game file exists"),
        b"original"
    );
}

#[test]
fn delete_data_without_game_root_refuses_pending_recovery() {
    // Given
    let (_temp, workshop, game) = applied_fixture();
    convert_committed_to_pending(&workshop);
    write(
        &workshop.join("mods/13thPandemic/Zomboid/Saves/x.bin"),
        b"data",
    );

    // When
    let result = crate::maintenance::delete_data_resolving_game_root(
        &crate::maintenance::Confirmed::for_test(),
        &workshop,
        || None,
    );

    // Then
    assert!(matches!(
        result,
        Err(crate::error::BackendError::NotFound(_))
    ));
    assert!(workshop
        .join("mods/13thPandemic/Zomboid/Saves/x.bin")
        .exists());
    assert_eq!(
        fs::read(game.join("a.txt")).expect("game file exists"),
        b"optimized"
    );
}

#[test]
fn play_preparation_recovers_a_pending_apply_only_with_a_game_root() {
    // Given: an Apply interrupted after installing its files
    let (_temp, workshop, game) = applied_fixture();
    convert_committed_to_pending(&workshop);
    let pack = crate::paths::PackRoot::from_workshop(&workshop);
    let settings = |_: &std::path::Path| Ok(crate::settings::LauncherSettings::default());

    // When: the Game root cannot be discovered
    let missing = prepare_session(&pack, settings, || None);

    // Then: Play refuses without touching the Game folder or creating Data
    assert_eq!(
        missing.err().map(|error| error.to_string()),
        Some("Could not locate ProjectZomboid install directory".to_owned())
    );
    assert_eq!(fs::read(game.join("a.txt")).unwrap(), b"optimized");
    assert!(!pack.data_root().exists());

    // When: the Game root is available
    let prepared =
        prepare_session(&pack, settings, || Some(game.clone())).expect("Play should prepare");

    // Then: the pending Apply was rolled back before the cachedir was created
    assert_eq!(fs::read(game.join("a.txt")).unwrap(), b"original");
    assert!(prepared.cachedir.is_dir());
    assert!(!launcher_root(&workshop)
        .join("optimizations.pending.json")
        .exists());
}
