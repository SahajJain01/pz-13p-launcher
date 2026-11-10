#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod archive;
mod archive_limits;
mod cleanup;
mod discovery;
mod error;
mod launch;
mod lock;
mod maintenance;
mod optimization;
mod paths;
mod roots;
mod settings;
mod steam;
// Pack sync engine (self-hosted pack, v0.5.0). Its Tauri commands arrive with the UI work, so
// outside tests nothing calls it yet.
#[cfg_attr(not(test), allow(dead_code))]
mod sync;

#[cfg(test)]
mod configuration_tests;
#[cfg(test)]
mod safety_tests;

use cleanup::CleanupResult;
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
    let trusted = roots::trusted_open_path(&path)?;
    open::that(trusted).map_err(|error| error.to_string())
}

#[tauri::command]
fn resolve_game_root() -> Result<String, String> {
    roots::game_root()
        .map(|path| path.to_string_lossy().to_string())
        .ok_or_else(|| "Project Zomboid install not found".to_owned())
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
        let pack = roots::trusted_pack_root(&workshop_path)?;
        let maintenance =
            lock::acquire_maintenance_lock(pack.root()).map_err(|error| error.to_string())?;
        let config = settings::config_root(&app_handle).map_err(|error| error.to_string())?;
        let preferences =
            settings::read_at(&config, pack.root()).map_err(|error| error.to_string())?;
        optimization::apply_archive_locked(
            &maintenance,
            &roots::discovered_game_root()?,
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
        let pack = roots::trusted_pack_root(&workshop_path)?;
        let _maintenance =
            lock::acquire_maintenance_lock(pack.root()).map_err(|error| error.to_string())?;
        let config = settings::config_root(&app_handle).map_err(|error| error.to_string())?;
        settings::read_for_workshop(&config, pack.root()).map_err(|error| error.to_string())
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
        let pack = roots::trusted_pack_root(&workshop_path)?;
        let maintenance =
            lock::acquire_maintenance_lock(pack.root()).map_err(|error| error.to_string())?;
        lock::ensure_no_interrupted_delete_locked(&maintenance)
            .map_err(|error| error.to_string())?;
        let config = settings::config_root(&app_handle).map_err(|error| error.to_string())?;
        settings::save_for_workshop(
            &config,
            pack.root(),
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
        let pack = roots::trusted_pack_root(&workshop_path)?;
        let maintenance =
            lock::acquire_maintenance_lock(pack.root()).map_err(|error| error.to_string())?;
        let config = settings::config_root(&app_handle).map_err(|error| error.to_string())?;
        let preferences =
            settings::read_at(&config, pack.root()).map_err(|error| error.to_string())?;
        optimization::archive_status_locked(
            &maintenance,
            &roots::discovered_game_root()?,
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
    let confirmed = require_confirmation(
        &app_handle,
        "Restore Original Files",
        "Restore every backed-up original file?",
    )
    .await?;
    native_task(move || maintenance::restore_optimizations_at_path(&confirmed, &workshop_path))
        .await
}

#[tauri::command]
async fn delete_data(
    app_handle: tauri::AppHandle,
    workshop_path: String,
) -> Result<CleanupResult, String> {
    let confirmed = require_confirmation(
        &app_handle,
        "Delete Data",
        "Delete Data contents except Lua, Mods, and options.ini? The top-level Launcher.xml outside Data will be preserved. Anything inside Data/Workshop will be deleted. Data deletion cannot be undone.",
    )
    .await?;
    native_task(move || maintenance::delete_data_at_path(&confirmed, &workshop_path)).await
}

#[tauri::command]
async fn delete_everything(
    app_handle: tauri::AppHandle,
    workshop_path: String,
) -> Result<CleanupResult, String> {
    let confirmed = require_confirmation(
        &app_handle,
        "Delete Everything",
        "Delete all Data contents and automatically restore all Optimization-owned Game files? The top-level Launcher.xml outside Data, unrelated Game files, and saved launcher settings stay untouched. Data deletion cannot be undone.",
    )
    .await?;
    native_task(move || maintenance::delete_everything_at_path(&confirmed, &workshop_path)).await
}

/// Shows the native warning dialog; only an explicit approval yields a [`maintenance::Confirmed`].
async fn require_confirmation(
    app_handle: &tauri::AppHandle,
    title: &str,
    message: &str,
) -> Result<maintenance::Confirmed, String> {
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
    .map_err(|error| format!("Failed to show native confirmation: {error}"))?;
    maintenance::confirm(answer).map_err(|error| error.to_string())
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
