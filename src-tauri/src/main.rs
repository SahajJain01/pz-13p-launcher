#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod archive;
mod archive_limits;
mod cleanup;
mod discovery;
mod distribution;
mod error;
mod install;
mod ipc_error;
mod launch;
mod lock;
mod maintenance;
mod optimization;
mod paths;
mod roots;
mod settings;
mod steam;
// Pack sync engine (self-hosted pack, v0.5.0); driven by the `install` commands below. Some
// of its reporting fields and test seams are only read by tests.
#[cfg_attr(not(test), allow(dead_code))]
mod sync;

#[cfg(test)]
mod configuration_tests;
#[cfg(test)]
mod safety_tests;
// Also compiled into build.rs (`#[path]`), which enforces it at build time. Production code
// uses only the staging-key denylist (`distribution::parse`); the rest is for the tests.
#[cfg_attr(not(test), allow(dead_code))]
mod updater_config;

use cleanup::CleanupResult;
use discovery::DetectResp;
use install::{
    progress::Throttle, root::ForbiddenRoots, ImportResult, InstallState, PackUpdate, SyncResult,
};
use ipc_error::{CommandError, CommandResult, ErrorCode};
use optimization::{ApplyResult, OptimizationStatus, RestoreResult};
use tauri::{Emitter, Manager};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

#[tauri::command]
fn auto_detect(workshop_id: String) -> DetectResp {
    discovery::auto_detect(&workshop_id)
}

#[tauri::command]
fn open_workshop(workshop_id: String) -> CommandResult<()> {
    let uri = discovery::workshop_uri(&workshop_id)?;
    open::that(uri).map_err(|error| CommandError::new(ErrorCode::LaunchFailed, error.to_string()))
}

#[tauri::command]
fn open_path(app_handle: tauri::AppHandle, path: String) -> CommandResult<()> {
    let config = settings::config_root(&app_handle)?;
    let trusted = roots::trusted_open_path(&config, &path)?;
    open::that(trusted)
        .map_err(|error| CommandError::new(ErrorCode::LaunchFailed, error.to_string()))
}

#[tauri::command]
fn resolve_game_root() -> CommandResult<String> {
    roots::game_root()
        .map(|path| path.to_string_lossy().to_string())
        .ok_or_else(|| CommandError::new(ErrorCode::NotFound, "Project Zomboid install not found"))
}

/// Runs a command body on the blocking pool. Every command error leaves through
/// [`CommandError`], so the UI always receives `[E_CODE] message` (see `ipc_error`).
async fn native_task<T: Send + 'static>(
    action: impl FnOnce() -> CommandResult<T> + Send + 'static,
) -> CommandResult<T> {
    tauri::async_runtime::spawn_blocking(action)
        .await
        .map_err(CommandError::internal)?
}

#[tauri::command]
async fn apply_optimizations(
    app_handle: tauri::AppHandle,
    workshop_path: String,
) -> CommandResult<ApplyResult> {
    native_task(move || {
        let config = settings::config_root(&app_handle)?;
        let pack = roots::trusted_pack_root(&config, &workshop_path)?;
        // Held for the whole Apply (lock order: Workshop copy, then install root).
        let _workshop = install::ensure_workshop_unoptimized(
            roots::detected_workshop().as_deref(),
            pack.root(),
            install::WORKSHOP_OPTIMIZED_APPLY,
        )?;
        let maintenance = lock::acquire_maintenance_lock(pack.root())?;
        let preferences = settings::read_at(&config, pack.root())?;
        Ok(optimization::apply_archive_locked(
            &maintenance,
            &roots::discovered_game_root()?,
            preferences.allocation_gb,
        )?)
    })
    .await
}

#[tauri::command]
async fn get_launcher_settings(
    app_handle: tauri::AppHandle,
    workshop_path: String,
) -> CommandResult<settings::LauncherSettings> {
    native_task(move || {
        let config = settings::config_root(&app_handle)?;
        let pack = roots::trusted_pack_root(&config, &workshop_path)?;
        let _maintenance = lock::acquire_maintenance_lock(pack.root())?;
        Ok(settings::read_for_workshop(&config, pack.root())?)
    })
    .await
}

#[tauri::command]
async fn set_launcher_settings(
    app_handle: tauri::AppHandle,
    workshop_path: String,
    use_agent: bool,
    allocation_gb: Option<u32>,
) -> CommandResult<settings::LauncherSettings> {
    native_task(move || {
        let config = settings::config_root(&app_handle)?;
        let pack = roots::trusted_pack_root(&config, &workshop_path)?;
        let maintenance = lock::acquire_maintenance_lock(pack.root())?;
        lock::ensure_no_interrupted_delete_locked(&maintenance)?;
        Ok(settings::save_for_workshop(
            &config,
            pack.root(),
            settings::LauncherSettings {
                use_agent,
                allocation_gb,
            },
        )?)
    })
    .await
}

#[tauri::command]
async fn get_optimization_status(
    app_handle: tauri::AppHandle,
    workshop_path: String,
) -> CommandResult<OptimizationStatus> {
    native_task(move || {
        let config = settings::config_root(&app_handle)?;
        let default_root = default_install_root(&app_handle)?;
        let workshop = roots::detected_workshop();
        // The legacy Workshop copy is accepted too, so the migration UI can see whether it
        // still has optimizations applied.
        let pack = roots::trusted_maintenance_root(
            &roots::Anchors {
                config: &config,
                default_root: &default_root,
                workshop: workshop.as_deref(),
            },
            &workshop_path,
        )?;
        let maintenance = lock::acquire_maintenance_lock(pack.root())?;
        let preferences = settings::read_at(&config, pack.root())?;
        Ok(optimization::archive_status_locked(
            &maintenance,
            &roots::discovered_game_root()?,
            preferences.allocation_gb,
        )?)
    })
    .await
}

#[tauri::command]
async fn restore_optimizations(
    app_handle: tauri::AppHandle,
    workshop_path: String,
) -> CommandResult<RestoreResult> {
    let confirmed = require_confirmation(
        &app_handle,
        "Restore Original Files",
        "Restore every backed-up original file?",
    )
    .await?;
    native_task(move || {
        let config = settings::config_root(&app_handle)?;
        let default_root = default_install_root(&app_handle)?;
        let workshop = roots::detected_workshop();
        let anchors = roots::Anchors {
            config: &config,
            default_root: &default_root,
            workshop: workshop.as_deref(),
        };
        Ok(maintenance::restore_optimizations_at_path(
            &confirmed,
            &anchors,
            &workshop_path,
        )?)
    })
    .await
}

#[tauri::command]
async fn delete_data(
    app_handle: tauri::AppHandle,
    workshop_path: String,
) -> CommandResult<CleanupResult> {
    let confirmed = require_confirmation(
        &app_handle,
        "Delete Data",
        "Delete Data contents except Lua, Mods, and options.ini? The top-level Launcher.xml outside Data will be preserved. Anything inside Data/Workshop will be deleted. Data deletion cannot be undone.",
    )
    .await?;
    native_task(move || {
        let config = settings::config_root(&app_handle)?;
        let default_root = default_install_root(&app_handle)?;
        // Never the Workshop copy: the Delete commands would clear the saves it carries.
        let anchors = roots::Anchors {
            config: &config,
            default_root: &default_root,
            workshop: None,
        };
        Ok(maintenance::delete_data_at_path(
            &confirmed,
            &anchors,
            &workshop_path,
        )?)
    })
    .await
}

#[tauri::command]
async fn delete_everything(
    app_handle: tauri::AppHandle,
    workshop_path: String,
) -> CommandResult<CleanupResult> {
    let confirmed = require_confirmation(
        &app_handle,
        "Delete Everything",
        "Delete all Data contents and automatically restore all Optimization-owned Game files? The top-level Launcher.xml outside Data, unrelated Game files, and saved launcher settings stay untouched. Data deletion cannot be undone.",
    )
    .await?;
    native_task(move || {
        let config = settings::config_root(&app_handle)?;
        let default_root = default_install_root(&app_handle)?;
        // Never the Workshop copy: the Delete commands would clear the saves it carries.
        let anchors = roots::Anchors {
            config: &config,
            default_root: &default_root,
            workshop: None,
        };
        Ok(maintenance::delete_everything_at_path(
            &confirmed,
            &anchors,
            &workshop_path,
        )?)
    })
    .await
}

/// Shows the native warning dialog; only an explicit approval yields a [`maintenance::Confirmed`].
async fn require_confirmation(
    app_handle: &tauri::AppHandle,
    title: &str,
    message: &str,
) -> CommandResult<maintenance::Confirmed> {
    let app_handle = app_handle.clone();
    let title = title.to_owned();
    let message = message.to_owned();
    let answer = tauri::async_runtime::spawn_blocking(move || {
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
    .map_err(|error| {
        CommandError::internal(format!("Failed to show native confirmation: {error}"))
    })?;
    Ok(maintenance::confirm(answer)?)
}

#[tauri::command]
async fn play(
    app_handle: tauri::AppHandle,
    appid: String,
    workshop_id: String,
    workshop_path: String,
) -> CommandResult<()> {
    native_task(move || launch::play(app_handle, &appid, &workshop_id, &workshop_path)).await
}

fn config_dir(app_handle: &tauri::AppHandle) -> CommandResult<std::path::PathBuf> {
    Ok(settings::config_root(app_handle)?)
}

/// `%LOCALAPPDATA%\13thPandemic` on Windows (Tauri's local data directory elsewhere).
fn default_install_root(app_handle: &tauri::AppHandle) -> CommandResult<std::path::PathBuf> {
    app_handle
        .path()
        .local_data_dir()
        .map(|base| base.join("13thPandemic"))
        .map_err(CommandError::internal)
}

fn sync_config() -> CommandResult<sync::SyncConfig> {
    Ok(distribution::load().and_then(|distribution| distribution.sync_config())?)
}

fn progress_emitter(
    app_handle: &tauri::AppHandle,
) -> Throttle<impl Fn(install::progress::ProgressEvent) + Sync> {
    let app_handle = app_handle.clone();
    Throttle::new(move |event| {
        let _ = app_handle.emit(install::progress::PROGRESS_EVENT, event);
    })
}

#[tauri::command]
async fn get_install_state(app_handle: tauri::AppHandle) -> CommandResult<InstallState> {
    native_task(move || {
        Ok(install::install_state(
            &config_dir(&app_handle)?,
            &default_install_root(&app_handle)?,
            roots::detected_workshop().as_deref(),
        )?)
    })
    .await
}

#[tauri::command]
async fn choose_install_root(
    app_handle: tauri::AppHandle,
    path: String,
) -> CommandResult<InstallState> {
    native_task(move || {
        Ok(install::choose_install_root(
            install::slot(),
            &config_dir(&app_handle)?,
            std::path::Path::new(&path),
            &ForbiddenRoots::detect(),
            &default_install_root(&app_handle)?,
            roots::detected_workshop().as_deref(),
        )?)
    })
    .await
}

#[tauri::command]
async fn check_pack_update(app_handle: tauri::AppHandle) -> CommandResult<PackUpdate> {
    native_task(move || {
        let distribution = distribution::load()?;
        let config = distribution.quick_check_config(install::CHECK_TIMEOUT)?;
        Ok(install::check_pack_update(
            &config_dir(&app_handle)?,
            &config,
        )?)
    })
    .await
}

async fn run_sync_command(
    app_handle: tauri::AppHandle,
    mode: sync::SyncMode,
) -> CommandResult<SyncResult> {
    native_task(move || {
        let progress = progress_emitter(&app_handle);
        let result = install::run_sync(
            install::slot(),
            &config_dir(&app_handle)?,
            &sync_config()?,
            mode,
            &ForbiddenRoots::detect(),
            &progress,
        );
        progress.finish();
        Ok(result?)
    })
    .await
}

#[tauri::command]
async fn sync_pack(app_handle: tauri::AppHandle) -> CommandResult<SyncResult> {
    run_sync_command(app_handle, sync::SyncMode::Normal).await
}

#[tauri::command]
async fn verify_pack(app_handle: tauri::AppHandle) -> CommandResult<SyncResult> {
    run_sync_command(app_handle, sync::SyncMode::Verify).await
}

#[tauri::command]
fn cancel_sync() {
    install::slot().cancel();
}

#[tauri::command]
async fn import_workshop(app_handle: tauri::AppHandle) -> CommandResult<ImportResult> {
    native_task(move || {
        let progress = progress_emitter(&app_handle);
        let result = install::run_import(
            install::slot(),
            &config_dir(&app_handle)?,
            roots::detected_workshop().as_deref(),
            &ForbiddenRoots::detect(),
            &|event| progress.report(event),
        );
        progress.finish();
        Ok(result?)
    })
    .await
}

/// Called by the frontend immediately before the launcher self-update's `install()` (which
/// exits the process): refuses (`E_BUSY` / `E_GAME_RUNNING`) while a pack operation, a
/// maintenance command or a Play session holds native state. See
/// [`install::prepare_self_update`].
#[tauri::command]
async fn prepare_self_update(app_handle: tauri::AppHandle) -> CommandResult<()> {
    native_task(move || {
        Ok(install::prepare_self_update(
            install::slot(),
            &config_dir(&app_handle)?,
            &default_install_root(&app_handle)?,
            roots::detected_workshop().as_deref(),
        )?)
    })
    .await
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        // Launcher self-update: the frontend checks, downloads and installs through the JS
        // API (`updater:default`) and relaunches with `process:allow-restart`. Endpoint and
        // public key come from tauri.conf.json (checked against distribution.json by build.rs).
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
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
            delete_everything,
            get_install_state,
            choose_install_root,
            check_pack_update,
            sync_pack,
            verify_pack,
            cancel_sync,
            import_workshop,
            prepare_self_update
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri app");
}
