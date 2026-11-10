use std::{fs, path::Path};

use tempfile::TempDir;

use crate::launch::{
    build_launch_args, ProcessIdentity, SessionLease, SessionLeaseUpdate, SessionObservation,
    SessionTracker,
};
use crate::roots::{trusted_open_path_from_roots, validate_workshop_id, validate_workshop_path};

#[test]
fn launch_arguments_preserve_required_order_without_agent() {
    // Given
    let workshop = Path::new(r"D:\Steam\workshop\3487726294");

    // When
    let arguments = build_launch_args("108600", workshop);

    // Then
    assert_eq!(
        arguments,
        [
            "-applaunch",
            "108600",
            r"-cachedir=D:\Steam\workshop\3487726294\mods\13thPandemic\Zomboid",
            "-connect=pz.13thpandemic.net",
            "-port=16261",
        ]
    );
}

#[test]
fn workshop_id_validator_rejects_path_components() {
    // Given / When
    let valid = validate_workshop_id("3487726294");
    let traversal = validate_workshop_id("../outside");
    let absolute = validate_workshop_id(r"C:\outside");

    // Then
    assert!(valid.is_ok());
    assert!(traversal.is_err());
    assert!(absolute.is_err());
}

#[test]
fn workshop_id_validator_rejects_a_different_numeric_workshop_item() {
    // Given / When
    let result = validate_workshop_id("1234567890");

    // Then
    assert!(result.is_err());
}

#[test]
fn workshop_path_validator_accepts_only_the_detected_canonical_directory() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let detected = temp.path().join("detected");
    let different = temp.path().join("different");
    fs::create_dir_all(&detected).expect("detected fixture should be created");
    fs::create_dir_all(&different).expect("different fixture should be created");

    // When
    let accepted = validate_workshop_path(&detected, &detected);
    let rejected = validate_workshop_path(&different, &detected);

    // Then
    assert!(accepted.is_ok());
    assert!(rejected.is_err());
}

#[test]
fn maintenance_workshop_validator_rejects_an_arbitrary_ipc_root() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let detected = temp.path().join("detected");
    let arbitrary = temp.path().join("arbitrary");
    fs::create_dir_all(&detected).expect("detected fixture should be created");
    fs::create_dir_all(&arbitrary).expect("arbitrary fixture should be created");

    // When
    let result = validate_workshop_path(&arbitrary, &detected);

    // Then
    assert!(result.is_err());
}

#[test]
fn session_tracker_ignores_preexisting_processes_and_tracks_start_time_across_pid_reuse() {
    // Given
    let preexisting = ProcessIdentity::new(10, 100);
    let launched = ProcessIdentity::new(10, 200);
    let mut tracker = SessionTracker::new([preexisting]);

    // When / Then
    assert_eq!(tracker.observe(&[preexisting]), SessionObservation::Waiting);
    assert_eq!(tracker.observe(&[launched]), SessionObservation::Active);
    assert_eq!(tracker.observe(&[launched]), SessionObservation::Active);
    assert_eq!(tracker.observe(&[]), SessionObservation::Ended);
}

#[test]
fn startup_timeout_emits_fallback_without_ending_the_session_lease() {
    let mut tracker = SessionTracker::new([]);

    assert_eq!(
        tracker.update(&[], true),
        SessionLeaseUpdate::EmitNotFoundFallback
    );
    assert_eq!(tracker.update(&[], true), SessionLeaseUpdate::Waiting);
}

#[test]
fn process_starting_after_timeout_remains_tracked_until_exit() {
    let launched = ProcessIdentity::new(42, 200);
    let mut tracker = SessionTracker::new([]);

    assert_eq!(
        tracker.update(&[], true),
        SessionLeaseUpdate::EmitNotFoundFallback
    );
    assert_eq!(
        tracker.update(&[launched], true),
        SessionLeaseUpdate::Active
    );
    assert_eq!(tracker.update(&[], true), SessionLeaseUpdate::Ended);
}

#[test]
fn timeout_and_late_process_keep_maintenance_locked_until_observed_exit() {
    let temp = TempDir::new().expect("temporary fixture should be created");
    let workshop = temp.path().join("workshop");
    fs::create_dir_all(&workshop).expect("workshop fixture should be created");
    let maintenance = crate::lock::acquire_maintenance_lock(&workshop)
        .expect("session should acquire the maintenance lease");
    let mut session = SessionLease::new(maintenance, []);
    let late_process = ProcessIdentity::new(42, 200);

    assert_eq!(
        session.update(&[], true),
        SessionLeaseUpdate::EmitNotFoundFallback
    );
    assert!(crate::lock::acquire_maintenance_lock(&workshop).is_err());
    assert_eq!(
        session.update(&[late_process], true),
        SessionLeaseUpdate::Active
    );
    assert!(crate::lock::acquire_maintenance_lock(&workshop).is_err());
    assert_eq!(session.update(&[], true), SessionLeaseUpdate::Ended);
    drop(session);
    assert!(crate::lock::acquire_maintenance_lock(&workshop).is_ok());
}

#[test]
fn open_path_accepts_only_detected_game_workshop_and_data_roots() {
    let temp = TempDir::new().expect("temporary fixture should be created");
    let game = temp.path().join("game");
    let workshop = temp.path().join("workshop");
    let data = workshop.join("mods/13thPandemic/Zomboid");
    let arbitrary = temp.path().join("arbitrary");
    for path in [&game, &workshop, &data, &arbitrary] {
        fs::create_dir_all(path).expect("fixture root should be created");
    }

    assert!(trusted_open_path_from_roots(&game, &game, &workshop).is_ok());
    assert!(trusted_open_path_from_roots(&workshop, &game, &workshop).is_ok());
    assert!(trusted_open_path_from_roots(&data, &game, &workshop).is_ok());
    assert!(trusted_open_path_from_roots(&arbitrary, &game, &workshop).is_err());
    assert!(
        trusted_open_path_from_roots(Path::new("https://example.com"), &game, &workshop).is_err()
    );
}

#[test]
fn open_path_accepts_game_and_workshop_roots_before_data_exists() {
    let temp = TempDir::new().expect("temporary fixture should be created");
    let game = temp.path().join("game");
    let workshop = temp.path().join("workshop");
    for path in [&game, &workshop] {
        fs::create_dir_all(path).expect("fixture root should be created");
    }

    // Before the first Play there is no Data folder; the other roots must still open (NS-21).
    assert!(trusted_open_path_from_roots(&game, &game, &workshop).is_ok());
    assert!(trusted_open_path_from_roots(&workshop, &game, &workshop).is_ok());
    assert!(trusted_open_path_from_roots(
        &workshop.join("mods/13thPandemic/Zomboid"),
        &game,
        &workshop
    )
    .is_err());
}

#[test]
fn play_preparation_reads_the_saved_agent_and_holds_the_lease() {
    // Given: the agent preference saved for this pack
    let temp = TempDir::new().expect("temporary fixture should be created");
    let workshop = temp.path().join("workshop");
    let config = temp.path().join("config");
    fs::create_dir_all(&workshop).expect("workshop fixture should be created");
    crate::settings::save_at(
        &config,
        &workshop,
        crate::settings::LauncherSettings {
            use_agent: true,
            allocation_gb: None,
        },
        &[],
    )
    .expect("preference should save");
    let pack = crate::paths::PackRoot::from_workshop(&workshop);

    // When: Play prepares the session with the production settings reader
    let prepared = crate::launch::prepare_session(
        &pack,
        |root| crate::settings::read_at(&config, root),
        || None,
    )
    .expect("Play should prepare");

    // Then: the saved agent flag drives the argv, the cachedir exists, and the lease is held
    assert!(prepared.settings.use_agent);
    assert!(prepared.cachedir.is_dir());
    assert_eq!(prepared.cachedir, pack.data_root());
    let arguments =
        crate::steam::launch_args("108600", &prepared.cachedir, prepared.settings.use_agent);
    assert_eq!(
        &arguments[..4],
        ["-applaunch", "108600", "-agentlib:zbNative", "--"]
    );
    assert!(crate::lock::acquire_maintenance_lock(&workshop).is_err());
    drop(prepared);
    assert!(crate::lock::acquire_maintenance_lock(&workshop).is_ok());
}
