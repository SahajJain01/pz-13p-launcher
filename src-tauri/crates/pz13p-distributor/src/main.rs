#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! 13th Pandemic Distributor: a portable window over the `pz13p-publish` library for the
//! server owner. One exe next to `publish.toml`; no installer, no updater, no network.
//!
//! Commands return `Result<T, String>` with errors as `[E_CODE] message`
//! (`E_BUSY`, `E_CANCELLED`, `E_CONFIG`, `E_FAILED`, `E_INTERNAL`). Long work runs on the
//! blocking pool; progress is the event `distributor-progress` (about 10 per second, from
//! the library's reporter) and publisher notes are `distributor-note`.

// Enforced by build.rs; compiled here only for its tests.
#[cfg(test)]
mod build_check;
mod config;
mod ops;
#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use pz13p_publish::observe::{stage, Observer, ObserverHandle, ProgressUpdate};
use serde::Serialize;
use tauri::{Emitter, Manager, WindowEvent};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

const PROGRESS_EVENT: &str = "distributor-progress";
const NOTE_EVENT: &str = "distributor-note";
/// Running-operation names (shown in `E_BUSY` messages and used by the close guard).
const PUBLISH: &str = "A publish";
const PRUNE: &str = "A clean-up";

type CommandResult<T> = Result<T, String>;

fn error(code: &str, message: impl std::fmt::Display) -> String {
    format!("[{code}] {message}")
}

fn failed(err: anyhow::Error) -> String {
    error("E_FAILED", format!("{err:#}"))
}

/// The running operation (one at a time) and whether a publish is switching the channel.
#[derive(Default)]
struct AppState {
    running: Mutex<Option<&'static str>>,
    committing: AtomicBool,
}

impl AppState {
    fn running(&self) -> Option<&'static str> {
        *self.running.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// Clears the running operation when the command ends, however it ends.
struct Slot(Arc<AppState>);

impl Slot {
    fn take(state: &Arc<AppState>, name: &'static str) -> CommandResult<Self> {
        let mut running = state.running.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(current) = *running {
            return Err(error(
                "E_BUSY",
                format!("{current} is still running; wait for it to finish"),
            ));
        }
        *running = Some(name);
        Ok(Self(state.clone()))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.committing.store(false, Ordering::SeqCst);
        *self.0.running.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProgressEvent {
    operation: &'static str,
    phase: &'static str,
    done_files: u64,
    total_files: u64,
    done_bytes: u64,
    total_bytes: u64,
    elapsed_ms: u64,
}

/// Forwards library progress to the window and tracks the commit window.
struct Forwarder {
    app: tauri::AppHandle,
    state: Arc<AppState>,
    operation: &'static str,
}

impl Observer for Forwarder {
    fn progress(&self, update: &ProgressUpdate) {
        let _ = self.app.emit(
            PROGRESS_EVENT,
            ProgressEvent {
                operation: self.operation,
                phase: update.label,
                done_files: update.files,
                total_files: update.total_files,
                done_bytes: update.bytes,
                total_bytes: update.total_bytes,
                elapsed_ms: update.elapsed.as_millis() as u64,
            },
        );
    }

    fn note(&self, text: &str) {
        let _ = self.app.emit(NOTE_EVENT, text);
    }

    fn stage(&self, name: &'static str) {
        if name == stage::SWITCHING_CHANNEL {
            self.state.committing.store(true, Ordering::SeqCst);
        }
        let _ = self.app.emit(
            PROGRESS_EVENT,
            ProgressEvent {
                operation: self.operation,
                phase: name,
                done_files: 0,
                total_files: 0,
                done_bytes: 0,
                total_bytes: 0,
                elapsed_ms: 0,
            },
        );
    }
}

fn observer(app: &tauri::AppHandle, operation: &'static str) -> ObserverHandle {
    ObserverHandle::new(Forwarder {
        app: app.clone(),
        state: app.state::<Arc<AppState>>().inner().clone(),
        operation,
    })
}

fn config_path() -> CommandResult<PathBuf> {
    config::default_path().map_err(|e| error("E_CONFIG", format!("{e:#}")))
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> CommandResult<T> + Send + 'static,
) -> CommandResult<T> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|e| {
            error(
                "E_INTERNAL",
                format!("the operation stopped unexpectedly: {e}"),
            )
        })?
}

/// Native OK/Cancel; `Err(E_CANCELLED)` unless the owner confirms.
async fn confirm(
    app: &tauri::AppHandle,
    title: &str,
    message: &str,
    ok: &str,
) -> CommandResult<()> {
    let app = app.clone();
    let (title, message, ok) = (title.to_owned(), message.to_owned(), ok.to_owned());
    let answer = tauri::async_runtime::spawn_blocking(move || {
        app.dialog()
            .message(message)
            .title(title)
            .kind(MessageDialogKind::Warning)
            .buttons(MessageDialogButtons::OkCancelCustom(
                ok,
                "Cancel".to_owned(),
            ))
            .blocking_show()
    })
    .await
    .map_err(|e| {
        error(
            "E_INTERNAL",
            format!("could not show the confirmation: {e}"),
        )
    })?;
    if answer {
        Ok(())
    } else {
        Err(error("E_CANCELLED", "cancelled"))
    }
}

#[tauri::command]
async fn get_status() -> CommandResult<ops::Status> {
    let path = config_path()?;
    blocking(move || Ok(ops::status(&path))).await
}

#[tauri::command]
async fn set_path(
    state: tauri::State<'_, Arc<AppState>>,
    field: String,
    path: String,
) -> CommandResult<ops::Status> {
    // Not serialized: this only peeks at the running operation and takes no Slot, and the
    // check-probe name (`.publish.toml.check.tmp`) is fixed, so two concurrent saves over raw
    // IPC could race on the probe or lose one update. The UI's busy guard serializes its
    // saves; raw concurrent IPC is not guarded. Take a Slot or config mutex before allowing
    // concurrent config edits.
    if let Some(current) = state.running() {
        return Err(error(
            "E_BUSY",
            format!("{current} is still running; change settings when it has finished"),
        ));
    }
    let config = config_path()?;
    let field = config::Field::parse(&field).map_err(|e| error("E_CONFIG", e))?;
    blocking(move || {
        ops::set_path(&config, field, std::path::Path::new(&path))
            .map_err(|e| error("E_CONFIG", format!("{e:#}")))
    })
    .await
}

#[tauri::command]
async fn scan(
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<AppState>>,
) -> CommandResult<ops::ScanReport> {
    let slot = Slot::take(state.inner(), "A scan")?;
    let config = config_path()?;
    let observer = observer(&app, "scan");
    blocking(move || {
        let _slot = slot;
        ops::scan(&config, Some(observer)).map_err(failed)
    })
    .await
}

#[tauri::command]
async fn publish(
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<AppState>>,
    force: bool,
) -> CommandResult<ops::PublishOutcome> {
    let slot = Slot::take(state.inner(), PUBLISH)?;
    if force {
        confirm(
            &app,
            "Publish anyway",
            "Nothing changed since the live release. Publish a new release with the same files anyway? Players download almost nothing, but every launcher sees a new release.",
            "Publish anyway",
        )
        .await?;
    }
    let config = config_path()?;
    let observer = observer(&app, "publish");
    blocking(move || {
        let _slot = slot;
        ops::publish_release(&config, force, Some(observer))
            .map_err(|e| error("E_CONFIG", format!("{e:#}")))
    })
    .await
}

#[tauri::command]
async fn verify(
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<AppState>>,
) -> CommandResult<ops::VerifyReport> {
    let slot = Slot::take(state.inner(), "A verify")?;
    let config = config_path()?;
    let observer = observer(&app, "verify");
    blocking(move || {
        let _slot = slot;
        ops::verify_live(&config, Some(observer)).map_err(failed)
    })
    .await
}

#[tauri::command]
async fn prune(
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<AppState>>,
    keep: usize,
    dry_run: bool,
    accept_history: bool,
) -> CommandResult<ops::PruneReport> {
    let slot = Slot::take(state.inner(), PRUNE)?;
    if !dry_run {
        let message = if accept_history {
            format!(
                "Accept the publish history as complete and delete everything not needed by the newest {keep} release(s)? Releases the history does not list are treated as never published and deleted. Only do this after checking the list."
            )
        } else {
            format!(
                "Delete releases older than the newest {keep} and every pack only they use? The live release is always kept."
            )
        };
        confirm(&app, "Clean up old releases", &message, "Delete").await?;
    }
    let config = config_path()?;
    blocking(move || {
        let _slot = slot;
        ops::prune_site(&config, keep, dry_run, accept_history).map_err(failed)
    })
    .await
}

/// The close confirmation for the running operation, in its own terms.
fn close_warning(current: &str) -> String {
    match current {
        PUBLISH => "A publish is running. Closing now stops it. Players keep the release that is live now (the channel is switched last); publish again later. Close anyway?".to_owned(),
        PRUNE => "A clean-up is running. Closing now stops it part-way: some old releases or packs may stay on the site. The live release is never deleted, so players are not affected; run Clean up again later to finish. Close anyway?".to_owned(),
        other => format!("{other} is running. Closing now stops it. Close anyway?"),
    }
}

/// Closing during a publish or clean-up asks first; during the channel switch it refuses
/// (a few seconds) so the app never exits mid-commit silently. Scan and verify write
/// nothing and close at once.
fn on_close_requested(window: &tauri::Window, api: &tauri::CloseRequestApi) {
    let app = window.app_handle().clone();
    let state = app.state::<Arc<AppState>>().inner().clone();
    let Some(current) = state.running() else {
        return;
    };
    if current == "A scan" || current == "A verify" {
        return;
    }
    api.prevent_close();
    std::thread::spawn(move || {
        if state.committing.load(Ordering::SeqCst) {
            app.dialog()
                .message("The new release is being switched live right now. Wait a few seconds until the publish finishes, then close.")
                .title("Publishing")
                .kind(MessageDialogKind::Info)
                .blocking_show();
            return;
        }
        let close = app
            .dialog()
            .message(close_warning(current))
            .title("Close the Distributor?")
            .kind(MessageDialogKind::Warning)
            .buttons(MessageDialogButtons::OkCancelCustom(
                "Close anyway".to_owned(),
                "Keep running".to_owned(),
            ))
            .blocking_show();
        // Re-checked: the run may have reached its channel switch (or ended) meanwhile.
        if close && !state.committing.load(Ordering::SeqCst) {
            app.exit(0);
        } else if close {
            app.dialog()
                .message("The publish reached its final step while you decided. Wait a few seconds until it finishes, then close.")
                .title("Publishing")
                .kind(MessageDialogKind::Info)
                .blocking_show();
        }
    });
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(Arc::new(AppState::default()))
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                on_close_requested(window, api);
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_status, set_path, scan, publish, verify, prune
        ])
        .run(tauri::generate_context!())
        .expect("error while running the Distributor");
}
