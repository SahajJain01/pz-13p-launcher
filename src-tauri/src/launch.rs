use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

use sysinfo::System;
use tauri::Emitter;

use crate::{
    discovery,
    error::{BackendError, BackendResult},
    lock::{self, MaintenanceLock},
    optimization,
    paths::{ensure_existing_components_safe, PackRoot},
    roots,
    settings::{self, LauncherSettings},
    steam,
};
// Steam may update or bootstrap PZ before creating its process. Keep the UI locked for a
// bounded two-minute startup window, then emit the existing found=false fallback payload.
pub(crate) const SESSION_STARTUP_TIMEOUT: Duration = Duration::from_secs(120);
const STARTUP_POLL_INTERVAL: Duration = Duration::from_secs(1);
const ACTIVE_POLL_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) struct ProcessIdentity {
    pid: u32,
    started_at: u64,
}

impl ProcessIdentity {
    pub(crate) const fn new(pid: u32, started_at: u64) -> Self {
        Self { pid, started_at }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum SessionObservation {
    Waiting,
    Active,
    Ended,
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum SessionLeaseUpdate {
    Waiting,
    EmitNotFoundFallback,
    Active,
    Ended,
}

pub(crate) struct SessionTracker {
    baseline: HashSet<ProcessIdentity>,
    active: Option<ProcessIdentity>,
    fallback_emitted: bool,
}

pub(crate) struct SessionLease {
    tracker: SessionTracker,
    _maintenance: MaintenanceLock,
}

impl SessionLease {
    pub(crate) fn new(
        maintenance: MaintenanceLock,
        baseline: impl IntoIterator<Item = ProcessIdentity>,
    ) -> Self {
        Self {
            tracker: SessionTracker::new(baseline),
            _maintenance: maintenance,
        }
    }

    pub(crate) fn update(
        &mut self,
        current: &[ProcessIdentity],
        startup_timed_out: bool,
    ) -> SessionLeaseUpdate {
        self.tracker.update(current, startup_timed_out)
    }

    fn fallback_emitted(&self) -> bool {
        self.tracker.fallback_emitted()
    }
}

impl SessionTracker {
    pub(crate) fn new(baseline: impl IntoIterator<Item = ProcessIdentity>) -> Self {
        Self {
            baseline: baseline.into_iter().collect(),
            active: None,
            fallback_emitted: false,
        }
    }

    pub(crate) fn observe(&mut self, current: &[ProcessIdentity]) -> SessionObservation {
        if let Some(active) = self.active {
            return if current.contains(&active) {
                SessionObservation::Active
            } else {
                SessionObservation::Ended
            };
        }
        self.active = current
            .iter()
            .filter(|identity| !self.baseline.contains(identity))
            .max_by_key(|identity| identity.started_at)
            .copied();
        if self.active.is_some() {
            SessionObservation::Active
        } else {
            SessionObservation::Waiting
        }
    }

    pub(crate) fn update(
        &mut self,
        current: &[ProcessIdentity],
        startup_timed_out: bool,
    ) -> SessionLeaseUpdate {
        match self.observe(current) {
            SessionObservation::Active => SessionLeaseUpdate::Active,
            SessionObservation::Ended => SessionLeaseUpdate::Ended,
            SessionObservation::Waiting if startup_timed_out && !self.fallback_emitted => {
                self.fallback_emitted = true;
                SessionLeaseUpdate::EmitNotFoundFallback
            }
            SessionObservation::Waiting => SessionLeaseUpdate::Waiting,
        }
    }

    fn fallback_emitted(&self) -> bool {
        self.fallback_emitted
    }
}

#[cfg(test)]
pub(crate) fn build_launch_args(appid: &str, workshop: &Path) -> Vec<String> {
    build_launch_args_with_agent(appid, workshop, false)
}

/// The argv `play` sends for a pack rooted at `workshop`; production derives the same
/// cachedir through [`prepare_session`].
#[cfg(test)]
pub(crate) fn build_launch_args_with_agent(
    appid: &str,
    workshop: &Path,
    use_agent: bool,
) -> Vec<String> {
    steam::launch_args(
        appid,
        &PackRoot::from_workshop(workshop).data_root(),
        use_agent,
    )
}

/// A session that may start: the maintenance lease (held until the game exits), the saved
/// preferences, and a created Data folder to pass as `-cachedir`.
pub(crate) struct PreparedSession {
    pub(crate) maintenance: MaintenanceLock,
    pub(crate) settings: LauncherSettings,
    pub(crate) cachedir: PathBuf,
}

/// Everything Play does between root trust and Steam (AR-11): take the maintenance lease,
/// refuse after an interrupted Delete Everything, load preferences, roll back a pending
/// Apply (resolving the Game root only then), and create the Data folder.
pub(crate) fn prepare_session(
    pack: &PackRoot,
    load_settings: impl FnOnce(&Path) -> BackendResult<LauncherSettings>,
    resolve_game_root: impl FnOnce() -> Option<PathBuf>,
) -> BackendResult<PreparedSession> {
    let cachedir = pack.data_root();
    ensure_existing_components_safe(pack.root(), &cachedir)?;
    let maintenance = lock::acquire_maintenance_lock(pack.root())?;
    lock::ensure_no_interrupted_delete_locked(&maintenance)?;
    let settings = load_settings(pack.root())?;
    if optimization::recover_and_check_pending_locked(&maintenance)? {
        let destination = resolve_game_root().ok_or_else(|| {
            BackendError::NotFound("Could not locate ProjectZomboid install directory".to_owned())
        })?;
        optimization::recover_pending_at_root_locked(&maintenance, &destination)?;
    }
    ensure_existing_components_safe(pack.root(), &cachedir)?;
    fs::create_dir_all(&cachedir)
        .map_err(|error| BackendError::io("create cachedir", &cachedir, error))?;
    Ok(PreparedSession {
        maintenance,
        settings,
        cachedir,
    })
}

/// The `play` command: validate ids → trust the root → [`prepare_session`] →
/// [`steam::launch`] → watch the session.
pub(crate) fn play(
    app_handle: tauri::AppHandle,
    appid: &str,
    workshop_id: &str,
    workshop_path: &str,
) -> Result<(), String> {
    if workshop_path.is_empty() {
        return Err("Workshop path is empty".to_owned());
    }
    if appid != discovery::APPID {
        return Err(format!("Unsupported Steam app id: {appid}"));
    }
    roots::trusted_workshop_id(workshop_id).map_err(|error| error.to_string())?;
    let pack = roots::trusted_pack_root(workshop_path)?;
    let session = prepare_session(
        &pack,
        |root| settings::read_at(&settings::config_root(&app_handle)?, root),
        roots::game_root,
    )
    .map_err(|error| error.to_string())?;

    let system = lock::process_snapshot();
    let baseline = pz_process_identities(&system);
    steam::launch(
        &discovery::steam_root(),
        steam::is_running(&system),
        appid,
        &session.cachedir,
        session.settings.use_agent,
    )?;

    let cachedir_windows = session.cachedir.to_string_lossy().replace('/', "\\");
    let _ = app_handle.emit(
        "pz-session-launched",
        serde_json::json!({ "cachedir": cachedir_windows.clone() }),
    );
    watch_session_end(app_handle, cachedir_windows, baseline, session.maintenance);
    Ok(())
}

fn pz_process_identities(system: &System) -> Vec<ProcessIdentity> {
    system
        .processes()
        .iter()
        .filter(|(_, process)| process.name().eq_ignore_ascii_case("ProjectZomboid64.exe"))
        .map(|(pid, process)| ProcessIdentity::new(pid.as_u32(), process.start_time()))
        .collect()
}

fn watch_session_end(
    app_handle: tauri::AppHandle,
    cachedir: String,
    baseline: Vec<ProcessIdentity>,
    maintenance: MaintenanceLock,
) {
    thread::spawn(move || {
        // The loop refreshes processes before every read; nothing else is needed (NS-13).
        let mut watcher = System::new();
        let mut session = SessionLease::new(maintenance, baseline);
        let startup_deadline = Instant::now() + SESSION_STARTUP_TIMEOUT;
        let mut found = false;
        loop {
            watcher.refresh_processes();
            match session.update(
                &pz_process_identities(&watcher),
                Instant::now() >= startup_deadline,
            ) {
                SessionLeaseUpdate::Active => {
                    found = true;
                    break;
                }
                SessionLeaseUpdate::EmitNotFoundFallback => {
                    let _ = app_handle.emit(
                        "pz-session-ended",
                        serde_json::json!({ "found": false, "cachedir": cachedir.clone() }),
                    );
                    thread::sleep(STARTUP_POLL_INTERVAL);
                }
                SessionLeaseUpdate::Waiting => thread::sleep(STARTUP_POLL_INTERVAL),
                SessionLeaseUpdate::Ended => break,
            }
        }
        if found {
            loop {
                thread::sleep(ACTIVE_POLL_INTERVAL);
                watcher.refresh_processes();
                if session.update(&pz_process_identities(&watcher), true)
                    == SessionLeaseUpdate::Ended
                {
                    break;
                }
            }
        }
        if found && !session.fallback_emitted() {
            let _ = app_handle.emit(
                "pz-session-ended",
                serde_json::json!({ "found": true, "cachedir": cachedir }),
            );
        }
    });
}
