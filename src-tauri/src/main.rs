#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod archive;
mod archive_limits;
mod cleanup;
mod discovery;
mod error;
mod launch;
mod optimization;
mod paths;
mod settings;

#[cfg(test)]
mod configuration_tests;
#[cfg(test)]
mod safety_tests;

use std::path::Path;

use cleanup::{CleanupMode, CleanupResult};
use discovery::DetectResp;
use optimization::{ApplyResult, OptimizationStatus, RestoreResult};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

#[tauri::command]
fn auto_detect(workshop_id: String) -> DetectResp {
    discovery::auto_detect(&workshop_id)
}

#[tauri::command]
fn open_workshop(workshop_id: String) -> Result<(), String> {
    let uri = discovery::workshop_uri(&workshop_id).map_err(|error| error.to_string())?;
    open::that(uri).map_err(|error| error.to_string())
}

#[tauri::command]
fn open_path(path: String) -> Result<(), String> {
    if path.is_empty() {
        return Err("Empty path".to_owned());
    }
    let steam_root = discovery::steam_root();
    let workshop_id =
        discovery::WorkshopId::parse(discovery::WORKSHOP_ID).map_err(|error| error.to_string())?;
    let workshop = discovery::find_workshop_item(&steam_root, workshop_id)
        .ok_or_else(|| "Detected Steam Workshop item is unavailable".to_owned())?;
    let game = discovery::pz_install_dir(&steam_root)
        .ok_or_else(|| "Project Zomboid install not found".to_owned())?;
    let trusted = trusted_open_path_from_roots(Path::new(&path), &game, Path::new(&workshop))
        .map_err(|error| error.to_string())?;
    open::that(trusted).map_err(|error| error.to_string())
}

pub(crate) fn trusted_open_path_from_roots(
    supplied: &Path,
    game: &Path,
    workshop: &Path,
) -> error::BackendResult<std::path::PathBuf> {
    let supplied = paths::canonical_directory(supplied)?;
    let allowed = [
        paths::canonical_directory(game)?,
        paths::canonical_directory(workshop)?,
        paths::canonical_directory(&paths::workshop_zomboid_root(workshop))?,
    ];
    if allowed
        .iter()
        .any(|root| paths::identities_match(&supplied.to_string_lossy(), &root.to_string_lossy()))
    {
        Ok(supplied)
    } else {
        Err(error::BackendError::InvalidPath(
            "open_path accepts only the detected Game, Workshop, or Data root".to_owned(),
        ))
    }
}

#[tauri::command]
fn resolve_game_root() -> Result<String, String> {
    discovery::pz_install_dir(&discovery::steam_root())
        .map(|path| path.to_string_lossy().to_string())
        .ok_or_else(|| "Project Zomboid install not found".to_owned())
}

fn discovered_game_root() -> Result<std::path::PathBuf, String> {
    discovery::pz_install_dir(&discovery::steam_root())
        .ok_or_else(|| "Could not locate ProjectZomboid install directory".to_owned())
}

async fn native_task<T: Send + 'static>(
    action: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(action)
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn apply_optimizations(
    app_handle: tauri::AppHandle,
    workshop_path: String,
) -> Result<ApplyResult, String> {
    native_task(move || {
        let workshop = trusted_workshop(&workshop_path)?;
        let maintenance =
            optimization::acquire_maintenance_lock(&workshop).map_err(|error| error.to_string())?;
        let config = settings::config_root(&app_handle).map_err(|error| error.to_string())?;
        let preferences =
            settings::read_at(&config, &workshop).map_err(|error| error.to_string())?;
        optimization::apply_archive_locked(
            &maintenance,
            &discovered_game_root()?,
            preferences.allocation_gb,
        )
        .map_err(|error| error.to_string())
    })
    .await
}

#[tauri::command]
async fn get_launcher_settings(
    app_handle: tauri::AppHandle,
    workshop_path: String,
) -> Result<settings::LauncherSettings, String> {
    native_task(move || {
        let workshop = trusted_workshop(&workshop_path)?;
        let _maintenance =
            optimization::acquire_maintenance_lock(&workshop).map_err(|error| error.to_string())?;
        let config = settings::config_root(&app_handle).map_err(|error| error.to_string())?;
        settings::read_for_workshop(&config, &workshop).map_err(|error| error.to_string())
    })
    .await
}

#[tauri::command]
async fn set_launcher_settings(
    app_handle: tauri::AppHandle,
    workshop_path: String,
    use_agent: bool,
    allocation_gb: Option<u32>,
) -> Result<settings::LauncherSettings, String> {
    native_task(move || {
        let workshop = trusted_workshop(&workshop_path)?;
        let maintenance =
            optimization::acquire_maintenance_lock(&workshop).map_err(|error| error.to_string())?;
        optimization::ensure_no_interrupted_delete_locked(&maintenance)
            .map_err(|error| error.to_string())?;
        let config = settings::config_root(&app_handle).map_err(|error| error.to_string())?;
        settings::save_for_workshop(
            &config,
            &workshop,
            settings::LauncherSettings {
                use_agent,
                allocation_gb,
            },
        )
        .map_err(|error| error.to_string())
    })
    .await
}

#[tauri::command]
async fn get_optimization_status(
    app_handle: tauri::AppHandle,
    workshop_path: String,
) -> Result<OptimizationStatus, String> {
    native_task(move || {
        let workshop = trusted_workshop(&workshop_path)?;
        let maintenance =
            optimization::acquire_maintenance_lock(&workshop).map_err(|error| error.to_string())?;
        let config = settings::config_root(&app_handle).map_err(|error| error.to_string())?;
        let preferences =
            settings::read_at(&config, &workshop).map_err(|error| error.to_string())?;
        optimization::archive_status_locked(
            &maintenance,
            &discovered_game_root()?,
            preferences.allocation_gb,
        )
        .map_err(|error| error.to_string())
    })
    .await
}

#[tauri::command]
async fn restore_optimizations(
    app_handle: tauri::AppHandle,
    workshop_path: String,
) -> Result<RestoreResult, String> {
    require_confirmation(
        &app_handle,
        "Restore Original Files",
        "Restore every backed-up original file?",
    )
    .await?;
    native_task(move || restore_optimizations_at_path(&workshop_path)).await
}

fn restore_optimizations_at_path(workshop_path: &str) -> Result<RestoreResult, String> {
    let workshop = trusted_workshop(workshop_path)?;
    let maintenance =
        optimization::acquire_maintenance_lock(&workshop).map_err(|error| error.to_string())?;
    optimization::ensure_no_interrupted_delete_locked(&maintenance)
        .map_err(|error| error.to_string())?;
    if !optimization::has_applied_state_locked(&maintenance).map_err(|error| error.to_string())? {
        return Ok(RestoreResult {
            restored: false,
            files: 0,
        });
    }
    let game_root = discovered_game_root()?;
    let plan = optimization::prepare_restore_at_root_locked(&maintenance, &game_root)
        .map_err(|error| error.to_string())?;
    optimization::execute_restore_plan_locked(&maintenance, plan).map_err(|error| error.to_string())
}

#[tauri::command]
async fn delete_data(
    app_handle: tauri::AppHandle,
    workshop_path: String,
) -> Result<CleanupResult, String> {
    require_confirmation(
        &app_handle,
        "Delete Data",
        "Delete Data contents except Lua, Mods, and options.ini? The top-level Launcher.xml outside Data will be preserved. Anything inside Data/Workshop will be deleted. Data deletion cannot be undone.",
    )
    .await?;
    native_task(move || delete_data_at_path(&workshop_path)).await
}

fn delete_data_at_path(workshop_path: &str) -> Result<CleanupResult, String> {
    let workshop = trusted_workshop(workshop_path)?;
    delete_data_resolving_game_root(&workshop, || {
        discovery::pz_install_dir(&discovery::steam_root())
    })
    .map_err(|error| error.to_string())
}

#[cfg(test)]
pub(crate) fn delete_data_at_root(workshop: &Path) -> error::BackendResult<CleanupResult> {
    delete_data_at_roots(workshop, None)
}

#[cfg(test)]
pub(crate) fn delete_data_at_roots(
    workshop: &Path,
    game_root: Option<&Path>,
) -> error::BackendResult<CleanupResult> {
    delete_data_resolving_game_root(workshop, || game_root.map(Path::to_path_buf))
}

/// Delete Data needs the Game root only to recover a pending optimization transaction, so
/// it is discovered lazily and a missing PZ install does not block clearing Data (NS-4).
pub(crate) fn delete_data_resolving_game_root(
    workshop: &Path,
    resolve_game_root: impl FnOnce() -> Option<std::path::PathBuf>,
) -> error::BackendResult<CleanupResult> {
    let maintenance = optimization::acquire_maintenance_lock(workshop)?;
    optimization::ensure_no_interrupted_delete_locked(&maintenance)?;
    if optimization::has_pending_state_locked(&maintenance)? {
        let destination = resolve_game_root().ok_or_else(|| {
            error::BackendError::NotFound(
                "Game root is required to recover pending optimizations before deleting Data"
                    .to_owned(),
            )
        })?;
        optimization::recover_pending_at_root_locked(&maintenance, &destination)?;
    }
    cleanup::clear_data_root(
        &paths::workshop_zomboid_root(maintenance.workshop()),
        CleanupMode::PreserveUserConfig,
    )
}

#[tauri::command]
async fn delete_everything(
    app_handle: tauri::AppHandle,
    workshop_path: String,
) -> Result<CleanupResult, String> {
    require_confirmation(
        &app_handle,
        "Delete Everything",
        "Delete all Data contents and automatically restore all Optimization-owned Game files? The top-level Launcher.xml outside Data, unrelated Game files, and saved launcher settings stay untouched. Data deletion cannot be undone.",
    )
    .await?;
    native_task(move || delete_everything_at_path(&workshop_path)).await
}

fn delete_everything_at_path(workshop_path: &str) -> Result<CleanupResult, String> {
    let workshop = trusted_workshop(workshop_path)?;
    let maintenance =
        optimization::acquire_maintenance_lock(&workshop).map_err(|error| error.to_string())?;
    let interrupted_destination = cleanup::read_delete_everything_state(&workshop)
        .map_err(|error| error.to_string())?
        .and_then(|state| state.destination_root);
    let game_root = if optimization::has_applied_state_locked(&maintenance)
        .map_err(|error| error.to_string())?
        || interrupted_destination.is_some()
    {
        Some(discovered_game_root()?)
    } else {
        None
    };
    delete_everything_locked(&maintenance, game_root.as_deref()).map_err(|error| error.to_string())
}

async fn require_confirmation(
    app_handle: &tauri::AppHandle,
    title: &str,
    message: &str,
) -> Result<(), String> {
    let app_handle = app_handle.clone();
    let title = title.to_owned();
    let message = message.to_owned();
    let confirmed = tauri::async_runtime::spawn_blocking(move || {
        app_handle
            .dialog()
            .message(message)
            .title(&title)
            .kind(MessageDialogKind::Warning)
            .buttons(MessageDialogButtons::OkCancelCustom(
                title,
                "Cancel".to_owned(),
            ))
            .blocking_show()
    })
    .await
    .map_err(|error| format!("Failed to show native confirmation: {error}"))?;
    execute_if_confirmed(confirmed, || Ok(())).map_err(|error| error.to_string())
}

pub(crate) fn execute_if_confirmed<T>(
    confirmed: bool,
    operation: impl FnOnce() -> error::BackendResult<T>,
) -> error::BackendResult<T> {
    if confirmed {
        operation()
    } else {
        Err(error::BackendError::Cancelled)
    }
}

#[cfg(test)]
pub(crate) fn delete_everything_at_roots(
    workshop: &Path,
    game_root: Option<&Path>,
) -> error::BackendResult<CleanupResult> {
    let maintenance = optimization::acquire_maintenance_lock(workshop)?;
    delete_everything_locked(&maintenance, game_root)
}

fn delete_everything_locked(
    maintenance: &optimization::MaintenanceLock,
    game_root: Option<&Path>,
) -> error::BackendResult<CleanupResult> {
    delete_everything_locked_with_hook(maintenance, game_root, || Ok(()))
}

fn delete_everything_locked_with_hook(
    maintenance: &optimization::MaintenanceLock,
    game_root: Option<&Path>,
    after_data_clear: impl FnOnce() -> error::BackendResult<()>,
) -> error::BackendResult<CleanupResult> {
    let existing_state = cleanup::read_delete_everything_state(maintenance.workshop())?;
    let restore_plan = if optimization::has_applied_state_locked(maintenance)? {
        let destination = game_root.ok_or_else(|| {
            error::BackendError::NotFound(
                "Could not locate ProjectZomboid install directory".to_owned(),
            )
        })?;
        Some(optimization::prepare_restore_at_root_locked(
            maintenance,
            destination,
        )?)
    } else {
        None
    };
    let destination_identity = game_root.map(paths::root_identity).transpose()?;
    let state = match existing_state {
        Some(state) if state.destination_root == destination_identity => state,
        Some(_) => {
            return Err(error::BackendError::InvalidManifest(
                "Delete Everything recovery belongs to a different Game root".to_owned(),
            ))
        }
        None => {
            let planned_removed = cleanup::preflight_clear_data_root(
                &paths::workshop_zomboid_root(maintenance.workshop()),
                CleanupMode::Everything,
            )?;
            let state =
                cleanup::DeleteEverythingState::clearing(destination_identity, planned_removed);
            cleanup::write_delete_everything_state(maintenance.workshop(), &state)?;
            state
        }
    };
    let cleanup_result = if matches!(state.phase, cleanup::DeleteEverythingPhase::ClearingData) {
        let result = cleanup::clear_data_root(
            &paths::workshop_zomboid_root(maintenance.workshop()),
            CleanupMode::Everything,
        )?;
        cleanup::write_delete_everything_state(maintenance.workshop(), &state.cleared())?;
        CleanupResult {
            removed: state.removed.unwrap_or(result.removed),
        }
    } else {
        CleanupResult {
            removed: state.removed.unwrap_or(0),
        }
    };
    after_data_clear()?;
    if let Some(plan) = restore_plan {
        optimization::execute_restore_plan_locked(maintenance, plan)?;
    }
    cleanup::finish_delete_everything(maintenance.workshop())?;
    Ok(cleanup_result)
}

#[cfg(test)]
pub(crate) fn delete_everything_at_roots_with_post_clear_failure(
    workshop: &Path,
    game_root: Option<&Path>,
) -> error::BackendResult<CleanupResult> {
    let maintenance = optimization::acquire_maintenance_lock(workshop)?;
    delete_everything_locked_with_hook(&maintenance, game_root, || {
        Err(error::BackendError::InvalidManifest(
            "injected post-clear restore failure".to_owned(),
        ))
    })
}

fn trusted_workshop(workshop_path: &str) -> Result<std::path::PathBuf, String> {
    let supplied = parse_workshop(workshop_path)?;
    let steam_root = discovery::steam_root();
    let workshop_id =
        discovery::WorkshopId::parse(discovery::WORKSHOP_ID).map_err(|error| error.to_string())?;
    let detected = discovery::find_workshop_item(&steam_root, workshop_id)
        .ok_or_else(|| "Detected Steam Workshop item is unavailable".to_owned())?;
    trusted_workshop_from_detected(supplied, Path::new(&detected))
        .map_err(|error| error.to_string())
}

pub(crate) fn trusted_workshop_from_detected(
    supplied: &Path,
    detected: &Path,
) -> error::BackendResult<std::path::PathBuf> {
    launch::validate_workshop_path(supplied, detected)
}

fn parse_workshop(workshop_path: &str) -> Result<&Path, String> {
    if workshop_path.is_empty() {
        Err("Workshop path is empty".to_owned())
    } else {
        Ok(Path::new(workshop_path))
    }
}

#[tauri::command]
async fn play(
    app_handle: tauri::AppHandle,
    appid: String,
    workshop_id: String,
    workshop_path: String,
) -> Result<(), String> {
    native_task(move || launch::play(app_handle, &appid, &workshop_id, &workshop_path)).await
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .invoke_handler(tauri::generate_handler![
            auto_detect,
            open_workshop,
            play,
            open_path,
            apply_optimizations,
            resolve_game_root,
            get_optimization_status,
            get_launcher_settings,
            set_launcher_settings,
            restore_optimizations,
            delete_data,
            delete_everything
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri app");
}
