use std::{
    collections::HashSet,
    fs,
    path::Path,
    process::Command,
    thread,
    time::{Duration, Instant},
};

use sysinfo::System;
use tauri::Emitter;

use crate::{
    discovery,
    lock::{self, MaintenanceLock},
    optimization,
    paths::{ensure_existing_components_safe, PackRoot},
    roots,
};

#[cfg(test)]
use crate::error::{BackendError, BackendResult};

const SERVER_IP: &str = "pz.13thpandemic.net";
const SERVER_PORT: u16 = 16261;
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

pub(crate) fn build_launch_args_with_agent(
    appid: &str,
    workshop: &Path,
    use_agent: bool,
) -> Vec<String> {
    let cachedir = PackRoot::from_workshop(workshop)
        .data_root()
        .to_string_lossy()
        .replace('/', "\\");
    let mut arguments = vec!["-applaunch".to_owned(), appid.to_owned()];
    if use_agent {
        arguments.extend(["-agentlib:zbNative".to_owned(), "--".to_owned()]);
    }
    arguments.extend([
        format!("-cachedir={cachedir}"),
        format!("-connect={SERVER_IP}"),
        format!("-port={SERVER_PORT}"),
    ]);
    arguments
}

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
    let workshop = pack.root();
    let cachedir = pack.data_root();
    ensure_existing_components_safe(workshop, &cachedir).map_err(|error| error.to_string())?;
    let maintenance =
        lock::acquire_maintenance_lock(workshop).map_err(|error| error.to_string())?;
    lock::ensure_no_interrupted_delete_locked(&maintenance).map_err(|error| error.to_string())?;
    let config = crate::settings::config_root(&app_handle).map_err(|error| error.to_string())?;
    let preferences =
        crate::settings::read_at(&config, workshop).map_err(|error| error.to_string())?;
    if optimization::recover_and_check_pending_locked(&maintenance)
        .map_err(|error| error.to_string())?
    {
        let destination = roots::discovered_game_root()?;
        optimization::recover_pending_at_root_locked(&maintenance, &destination)
            .map_err(|error| error.to_string())?;
    }
    ensure_existing_components_safe(workshop, &cachedir).map_err(|error| error.to_string())?;
    fs::create_dir_all(&cachedir)
        .map_err(|error| format!("Failed to create cachedir {}: {error}", cachedir.display()))?;

    let steam_exe = Path::new(&discovery::steam_root()).join("steam.exe");
    let system = lock::process_snapshot();
    let steam_running = system
        .processes()
        .values()
        .any(|process| process.name().eq_ignore_ascii_case("steam.exe"));
    let baseline = pz_process_identities(&system);
    let bootstrap_error = if steam_running {
        None
    } else {
        let bootstrap = Command::new(&steam_exe).spawn().err();
        thread::sleep(Duration::from_secs(3));
        bootstrap
    };

    let cachedir_windows = cachedir.to_string_lossy().replace('/', "\\");
    Command::new(&steam_exe)
        .args(build_launch_args_with_agent(
            appid,
            workshop,
            preferences.use_agent,
        ))
        .spawn()
        .map_err(|error| launch_error_message(&error, bootstrap_error.as_ref()))?;

    let _ = app_handle.emit(
        "pz-session-launched",
        serde_json::json!({ "cachedir": cachedir_windows.clone() }),
    );
    watch_session_end(app_handle, cachedir_windows, baseline, maintenance);
    Ok(())
}

#[cfg(test)]
pub(crate) fn prepare_session_lease_at_root(
    workshop: &Path,
    pending_destination: Option<&Path>,
) -> BackendResult<MaintenanceLock> {
    let maintenance = lock::acquire_maintenance_lock(workshop)?;
    lock::ensure_no_interrupted_delete_locked(&maintenance)?;
    if optimization::recover_and_check_pending_locked(&maintenance)? {
        let destination = pending_destination.ok_or_else(|| {
            BackendError::NotFound(
                "Game root is required to recover pending optimizations before Play".to_owned(),
            )
        })?;
        optimization::recover_pending_at_root_locked(&maintenance, destination)?;
    }
    Ok(maintenance)
}

fn pz_process_identities(system: &System) -> Vec<ProcessIdentity> {
    system
        .processes()
        .iter()
        .filter(|(_, process)| process.name().eq_ignore_ascii_case("ProjectZomboid64.exe"))
        .map(|(pid, process)| ProcessIdentity::new(pid.as_u32(), process.start_time()))
        .collect()
}

/// Folds a failed Steam bootstrap spawn into the launch error instead of discarding it.
pub(crate) fn launch_error_message(
    launch: &std::io::Error,
    bootstrap: Option<&std::io::Error>,
) -> String {
    match bootstrap {
        Some(bootstrap) => {
            format!("Failed to launch Steam/PZ: {launch} (starting Steam first also failed: {bootstrap})")
        }
        None => format!("Failed to launch Steam/PZ: {launch}"),
    }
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
