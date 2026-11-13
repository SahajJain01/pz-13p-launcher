use std::{fs, path::Path};

use tempfile::TempDir;

use crate::launch::{
    build_launch_args, run_session_watch, ProcessIdentity, SessionEvent, SessionLease,
    SessionLeaseUpdate, SessionObservation, SessionTracker, SessionWatchEnv,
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
            "-connect=13thpandemic.mywire.org",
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

/// Scripted watcher environment: each poll pops the next process snapshot; the startup
/// window times out after `timeout_after` polls. Records events and whether the
/// maintenance lock was still held at each emit.
struct ScriptedWatch {
    workshop: std::path::PathBuf,
    snapshots: std::collections::VecDeque<Vec<ProcessIdentity>>,
    polls: usize,
    timeout_after: usize,
    events: Vec<(SessionEvent, bool)>,
}

impl SessionWatchEnv for ScriptedWatch {
    fn processes(&mut self) -> Vec<ProcessIdentity> {
        self.polls += 1;
        self.snapshots
            .pop_front()
            .expect("script must end the session before running out of snapshots")
    }

    fn startup_timed_out(&mut self) -> bool {
        self.polls > self.timeout_after
    }

    fn sleep(&mut self, _duration: std::time::Duration) {}

    fn emit(&mut self, event: SessionEvent) {
        let lock_held = crate::lock::acquire_maintenance_lock(&self.workshop).is_err();
        self.events.push((event, lock_held));
    }
}

fn scripted_watch(
    snapshots: Vec<Vec<ProcessIdentity>>,
    timeout_after: usize,
) -> (TempDir, ScriptedWatch) {
    let temp = TempDir::new().expect("temporary fixture should be created");
    let workshop = temp.path().join("workshop");
    fs::create_dir_all(&workshop).expect("workshop fixture should be created");
    (
        temp,
        ScriptedWatch {
            workshop,
            snapshots: snapshots.into(),
            polls: 0,
            timeout_after,
            events: Vec::new(),
        },
    )
}

// FE-1/NS-3: a game that starts only after the found:false fallback must still produce the
// real found:true end, with the lease held through the wait and released before that emit.
#[test]
fn late_started_game_emits_real_session_end_after_fallback() {
    // Given: two empty polls (the second times out), then the game runs for two polls.
    let late = ProcessIdentity::new(42, 200);
    let (_temp, mut env) = scripted_watch(vec![vec![], vec![], vec![late], vec![late], vec![]], 1);
    let maintenance = crate::lock::acquire_maintenance_lock(&env.workshop)
        .expect("session should acquire the maintenance lease");

    // When
    run_session_watch(SessionLease::new(maintenance, []), &mut env);

    // Then
    assert_eq!(
        env.events,
        [
            (SessionEvent::NotFoundFallback, true),
            (SessionEvent::Ended, false)
        ]
    );
    assert!(crate::lock::acquire_maintenance_lock(&env.workshop).is_ok());
}

#[test]
fn normal_session_emits_one_end_after_releasing_the_lease() {
    // Given: the game appears on the first poll and exits on the third.
    let game = ProcessIdentity::new(7, 100);
    let (_temp, mut env) = scripted_watch(vec![vec![game], vec![game], vec![]], usize::MAX);
    let maintenance = crate::lock::acquire_maintenance_lock(&env.workshop)
        .expect("session should acquire the maintenance lease");

    // When
    run_session_watch(SessionLease::new(maintenance, []), &mut env);

    // Then
    assert_eq!(env.events, [(SessionEvent::Ended, false)]);
}

#[test]
fn open_path_accepts_only_game_install_and_data_roots() {
    let temp = TempDir::new().expect("temporary fixture should be created");
    let game = temp.path().join("game");
    let workshop = temp.path().join("workshop");
    let data = workshop.join("mods/13thPandemic/Zomboid");
    let arbitrary = temp.path().join("arbitrary");
    for path in [&game, &workshop, &data, &arbitrary] {
        fs::create_dir_all(path).expect("fixture root should be created");
    }

    assert!(trusted_open_path_from_roots(&game, Some(&game), Some(&workshop)).is_ok());
    assert!(trusted_open_path_from_roots(&workshop, Some(&game), Some(&workshop)).is_ok());
    assert!(trusted_open_path_from_roots(&data, Some(&game), Some(&workshop)).is_ok());
    assert!(trusted_open_path_from_roots(&arbitrary, Some(&game), Some(&workshop)).is_err());
    assert!(trusted_open_path_from_roots(
        Path::new("https://example.com"),
        Some(&game),
        Some(&workshop)
    )
    .is_err());
}

#[test]
fn open_path_accepts_game_and_install_roots_before_data_exists() {
    let temp = TempDir::new().expect("temporary fixture should be created");
    let game = temp.path().join("game");
    let workshop = temp.path().join("workshop");
    for path in [&game, &workshop] {
        fs::create_dir_all(path).expect("fixture root should be created");
    }

    // Before the first Play there is no Data folder; the other roots must still open (NS-21).
    assert!(trusted_open_path_from_roots(&game, Some(&game), Some(&workshop)).is_ok());
    assert!(trusted_open_path_from_roots(&workshop, Some(&game), Some(&workshop)).is_ok());
    assert!(trusted_open_path_from_roots(
        &workshop.join("mods/13thPandemic/Zomboid"),
        Some(&game),
        Some(&workshop)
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

// TG-2: with no saved preference the agent defaults off, so Play's argv omits both tokens.
#[test]
fn play_preparation_without_saved_settings_omits_the_agent_tokens() {
    // Given: a pack with no preference entry
    let temp = TempDir::new().expect("temporary fixture should be created");
    let workshop = temp.path().join("workshop");
    let config = temp.path().join("config");
    fs::create_dir_all(&workshop).expect("workshop fixture should be created");
    let pack = crate::paths::PackRoot::from_workshop(&workshop);

    // When
    let prepared = crate::launch::prepare_session(
        &pack,
        |root| crate::settings::read_at(&config, root),
        || None,
    )
    .expect("Play should prepare");

    // Then
    assert_eq!(
        prepared.settings,
        crate::settings::LauncherSettings::default()
    );
    let arguments =
        crate::steam::launch_args("108600", &prepared.cachedir, prepared.settings.use_agent);
    assert_eq!(&arguments[..2], ["-applaunch", "108600"]);
    assert!(arguments[2].starts_with("-cachedir="), "{arguments:?}");
    assert!(!arguments
        .iter()
        .any(|argument| argument == "--" || argument == "-agentlib:zbNative"));
}
