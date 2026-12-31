use std::{fs, path::Path};

use tempfile::TempDir;

use crate::launch::{
    build_launch_args, validate_workshop_id, validate_workshop_path, ProcessIdentity, SessionLease,
    SessionLeaseUpdate, SessionObservation, SessionTracker,
};
use crate::trusted_open_path_from_roots;
use crate::trusted_workshop_from_detected;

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
fn pzopt_play_wraps_only_the_game_and_keeps_one_cachedir() {
    let temp = TempDir::new().unwrap();
    let steam = temp.path().join("Steam");
    let library = temp.path().join("Other Games");
    let apps = library.join("steamapps");
    let game = apps.join("common").join("ProjectZomboid");
    fs::create_dir_all(&game).unwrap();
    fs::create_dir_all(steam.join("steamapps/common/ProjectZomboid")).unwrap();
    fs::write(
        steam.join("steamapps/libraryfolders.vdf"),
        format!(r#""path" "{}""#, library.display()),
    )
    .unwrap();
    fs::write(apps.join("appmanifest_108600.acf"), "fixture").unwrap();
    let exe = game.join("ProjectZomboid64.exe");
    let wrapper = game.join("pzopt-launch.cmd");
    fs::write(&exe, "").unwrap();
    let root = steam.to_str().unwrap();
    let workshop = Path::new(r"D:\Steam Library\workshop\3487726294");
    let args = build_launch_args("108600", workshop);
    let plain = crate::launch::launch_command(root, &args).unwrap();
    assert_eq!(plain.get_program(), steam.join("steam.exe"));
    assert!(plain.get_args().eq(args.iter().map(std::ffi::OsStr::new)));

    fs::write(&wrapper, "").unwrap();
    {
        let cmd = crate::launch::launch_command(root, &args).unwrap();
        let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        assert_eq!(
            cmd.get_program(),
            Path::new(&windows).join("System32").join("conhost.exe")
        );
        assert_eq!(cmd.get_current_dir(), Some(game.as_path()));
        let mut actual = cmd.get_args();
        assert_eq!(actual.next().unwrap(), "--headless");
        assert_eq!(actual.next().unwrap(), wrapper);
        assert_eq!(actual.next().unwrap(), exe);
        assert!(actual.eq(args[2..].iter().map(std::ffi::OsStr::new)));
    }
    let unsafe_args = build_launch_args("108600", Path::new(r"D:\Mods&Games"));
    assert!(crate::launch::launch_command(root, &unsafe_args).is_err());
    let duplicate = steam.join("steamapps/appmanifest_108600.acf");
    fs::write(&duplicate, "fixture").unwrap();
    assert_eq!(
        crate::launch::launch_command(root, &args)
            .unwrap()
            .get_program(),
        steam.join("steam.exe")
    );
    fs::remove_file(duplicate).unwrap();
    let odd_library = temp.path().join("Games,Old");
    fs::rename(&library, &odd_library).unwrap();
    fs::write(
        steam.join("steamapps/libraryfolders.vdf"),
        format!(r#""path" "{}""#, odd_library.display()),
    )
    .unwrap();
    assert!(crate::launch::launch_command(root, &args).is_err());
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
    let result = trusted_workshop_from_detected(&arbitrary, &detected);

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
        SessionLeaseUpdate::Started
    );
    assert_eq!(tracker.update(&[], true), SessionLeaseUpdate::Ended);
}

#[test]
fn timeout_and_late_process_keep_maintenance_locked_until_observed_exit() {
    let temp = TempDir::new().expect("temporary fixture should be created");
    let workshop = temp.path().join("workshop");
    fs::create_dir_all(&workshop).expect("workshop fixture should be created");
    let maintenance = crate::optimization::acquire_maintenance_lock(&workshop)
        .expect("session should acquire the maintenance lease");
    let mut session = SessionLease::new(maintenance, []);
    let late_process = ProcessIdentity::new(42, 200);

    assert_eq!(
        session.update(&[], true),
        SessionLeaseUpdate::EmitNotFoundFallback
    );
    assert!(crate::optimization::acquire_maintenance_lock(&workshop).is_err());
    assert_eq!(
        session.update(&[late_process], true),
        SessionLeaseUpdate::Started
    );
    assert!(crate::optimization::acquire_maintenance_lock(&workshop).is_err());
    assert_eq!(session.update(&[], true), SessionLeaseUpdate::Ended);
    drop(session);
    assert!(crate::optimization::acquire_maintenance_lock(&workshop).is_ok());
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
fn startup_notifies_once_only_after_a_new_game_appears() {
    let old = ProcessIdentity::new(1, 1);
    let game = ProcessIdentity::new(2, 2);
    let mut tracker = SessionTracker::new([old]);
    assert_eq!(tracker.update(&[old], false), SessionLeaseUpdate::Waiting);
    assert_eq!(tracker.update(&[game], false), SessionLeaseUpdate::Started);
    assert_eq!(tracker.update(&[game], false), SessionLeaseUpdate::Active);
    assert_eq!(tracker.update(&[], false), SessionLeaseUpdate::Ended);
}
