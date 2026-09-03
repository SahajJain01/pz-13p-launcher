use std::fs;

use tempfile::TempDir;

use crate::{
    delete_data_at_root, delete_everything_at_roots,
    error::BackendError,
    optimization::{
        acquire_maintenance_lock, apply_to_root, ensure_process_names_allow_maintenance,
        optimization_status_at_root, recover_pending_at_root, restore_to_root,
    },
};

use super::helpers::fixture_roots;

#[test]
fn maintenance_operations_fail_while_another_instance_holds_the_os_lock() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, game) = fixture_roots(&temp);
    let held = acquire_maintenance_lock(&workshop).expect("first lock should be acquired");

    // When
    let apply = apply_to_root(&workshop, &game);
    let status = optimization_status_at_root(&workshop, &game);
    let restore = restore_to_root(&workshop, &game);
    let recovery = recover_pending_at_root(&workshop, &game);
    let delete_data = delete_data_at_root(&workshop);
    let delete_everything = delete_everything_at_roots(&workshop, Some(&game));

    // Then
    assert!(matches!(apply, Err(BackendError::MaintenanceBusy)));
    assert!(matches!(status, Err(BackendError::MaintenanceBusy)));
    assert!(matches!(restore, Err(BackendError::MaintenanceBusy)));
    assert!(matches!(recovery, Err(BackendError::MaintenanceBusy)));
    assert!(matches!(delete_data, Err(BackendError::MaintenanceBusy)));
    assert!(matches!(
        delete_everything,
        Err(BackendError::MaintenanceBusy)
    ));
    drop(held);
    assert!(acquire_maintenance_lock(&workshop).is_ok());
}

#[test]
fn blocked_delete_data_does_not_repair_recovery_state_before_lock() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, _) = fixture_roots(&temp);
    let launcher = workshop.join("mods/13thPandemic/Launcher");
    fs::create_dir_all(&launcher).expect("launcher fixture should be created");
    let state = crate::cleanup::DeleteEverythingState::clearing(None, 0);
    fs::write(
        launcher.join("delete-everything.tmp"),
        serde_json::to_vec(&state).expect("recovery fixture should serialize"),
    )
    .expect("temporary recovery state should be written");
    let held = acquire_maintenance_lock(&workshop).expect("first lock should be acquired");

    // When
    let result = delete_data_at_root(&workshop);

    // Then
    assert!(matches!(result, Err(BackendError::MaintenanceBusy)));
    assert!(launcher.join("delete-everything.tmp").exists());
    assert!(!launcher.join("delete-everything.json").exists());
    drop(held);
}

#[test]
fn native_process_guard_blocks_play_process_case_insensitively() {
    assert!(matches!(
        ensure_process_names_allow_maintenance(["steam.exe", "projectzomboid64.EXE"]),
        Err(BackendError::MaintenanceBusy)
    ));
    assert!(ensure_process_names_allow_maintenance(["steam.exe"]).is_ok());
}

#[test]
fn play_session_lease_blocks_every_maintenance_entrypoint_until_drop() {
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, game) = fixture_roots(&temp);
    let session_lease =
        acquire_maintenance_lock(&workshop).expect("Play should acquire its session lease");

    assert!(matches!(
        apply_to_root(&workshop, &game),
        Err(BackendError::MaintenanceBusy)
    ));
    assert!(matches!(
        delete_data_at_root(&workshop),
        Err(BackendError::MaintenanceBusy)
    ));

    drop(session_lease);
    assert!(acquire_maintenance_lock(&workshop).is_ok());
}

#[test]
fn unlocked_stale_lock_file_is_reused_without_trusting_its_contents() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, _) = fixture_roots(&temp);
    let lock_path = workshop.join("mods/13thPandemic/Launcher/maintenance.lock");
    fs::create_dir_all(lock_path.parent().expect("lock should have a parent"))
        .expect("lock parent should be created");
    fs::write(&lock_path, b"corrupt stale metadata").expect("stale lock should be written");

    // When
    let acquired = acquire_maintenance_lock(&workshop);

    // Then
    assert!(acquired.is_ok());
}

#[cfg(windows)]
#[test]
#[ignore = "run explicitly because the real guarded process intentionally blocks parallel maintenance tests"]
fn real_project_zomboid_named_process_blocks_native_maintenance() {
    use std::{process::Command, process::Stdio, thread, time::Duration};

    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, _) = fixture_roots(&temp);
    let fake_game = temp.path().join("ProjectZomboid64.exe");
    fs::copy(
        std::env::current_exe().expect("test executable path should be available"),
        &fake_game,
    )
    .expect("test binary should be copied under the guarded process name");
    let mut child = Command::new(&fake_game)
        .args([
            "--exact",
            "safety_tests::locking::project_zomboid_process_fixture",
        ])
        .env("PZ_PROCESS_FIXTURE", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("guarded process fixture should start");

    let mut blocked = false;
    for _ in 0..10 {
        if matches!(
            acquire_maintenance_lock(&workshop),
            Err(BackendError::MaintenanceBusy)
        ) {
            blocked = true;
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    let _ = child.kill();
    let _ = child.wait();

    assert!(
        blocked,
        "native maintenance must observe the real process table"
    );
}

#[test]
fn project_zomboid_process_fixture() {
    if std::env::var_os("PZ_PROCESS_FIXTURE").is_some() {
        std::thread::sleep(std::time::Duration::from_secs(10));
    }
}
