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
    cleanup, discovery,
    error::{BackendError, BackendResult},
    optimization,
    paths::{
        canonical_directory, ensure_existing_components_safe, identities_match,
        workshop_zomboid_root,
    },
};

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
    _maintenance: optimization::MaintenanceLock,
}

impl SessionLease {
    pub(crate) fn new(
        maintenance: optimization::MaintenanceLock,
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
    let cachedir = workshop_zomboid_root(workshop)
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

pub(crate) fn launch_command(steam_root: &str, args: &[String]) -> Result<Command, String> {
    let mut steam = Command::new(Path::new(steam_root).join("steam.exe"));
    steam.args(args);
    // Let Steam resolve missing or ambiguous installs rather than executing a stale script.
    let mut installs = discovery::parse_libraryfolders(steam_root)
        .into_iter()
        .map(|apps| apps.components().collect::<std::path::PathBuf>())
        .filter(|apps| apps.is_absolute() && apps.join("appmanifest_108600.acf").is_file());
    let Some(apps) = installs.next() else {
        return Ok(steam);
    };
    if installs.any(|other| !identities_match(&apps.to_string_lossy(), &other.to_string_lossy())) {
        return Ok(steam);
    }
    #[cfg(windows)]
    if !matches!(apps.components().next(), Some(std::path::Component::Prefix(p)) if matches!(p.kind(), std::path::Prefix::Disk(_)))
    {
        return Ok(steam);
    }
    let game = apps.join("common").join("ProjectZomboid");
    let exe = game.join("ProjectZomboid64.exe");
    let wrapper = game.join("pzopt-launch.cmd");
    if !exe.is_file() || !wrapper.is_file() {
        return Ok(steam);
    }
    canonical_directory(&game).map_err(|error| error.to_string())?;
    for file in [&exe, &wrapper] {
        ensure_existing_components_safe(&game, file).map_err(|error| error.to_string())?;
    }
    // The batch wrapper forwards %*. Reject shell syntax even for paths without spaces.
    let game_args = &args[2..]; // Replace Steam's -applaunch <id> with the expanded %command%.
    if game.to_string_lossy().contains([',', ';', '='])
        || std::iter::once(game.to_string_lossy().as_ref())
            .chain(game_args.iter().map(String::as_str))
            .any(|arg| arg.contains(['&', '|', '<', '>', '^', '%', '!', '"', '\r', '\n']))
    {
        return Err("Unsupported command characters in PZ Optimization paths".to_owned());
    }
    let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let mut command = Command::new(Path::new(&windows).join("System32").join("conhost.exe"));
    command
        .current_dir(&game)
        .env("SteamAppId", discovery::APPID)
        .arg("--headless")
        .arg(wrapper)
        .arg(exe)
        .args(game_args);
    Ok(command)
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
    let workshop_id = trusted_workshop_id(workshop_id).map_err(|error| error.to_string())?;

    let steam_root = discovery::steam_root();
    let detected = discovery::find_workshop_item(&steam_root, workshop_id)
        .ok_or_else(|| "Detected Steam Workshop item is unavailable".to_owned())?;
    let workshop = validate_workshop_path(Path::new(workshop_path), Path::new(&detected))
        .map_err(|error| error.to_string())?;
    let cachedir = workshop_zomboid_root(&workshop);
    ensure_existing_components_safe(&workshop, &cachedir).map_err(|error| error.to_string())?;
    let maintenance =
        optimization::acquire_maintenance_lock(&workshop).map_err(|error| error.to_string())?;
    ensure_session_start_is_safe(&maintenance).map_err(|error| error.to_string())?;
    let config = crate::settings::config_root(&app_handle).map_err(|error| error.to_string())?;
    let preferences =
        crate::settings::read_at(&config, &workshop).map_err(|error| error.to_string())?;
    let args = build_launch_args_with_agent(appid, &workshop, preferences.use_agent);
    let mut command = launch_command(&steam_root, &args)?;
    if optimization::has_pending_state_locked(&maintenance).map_err(|error| error.to_string())? {
        let destination = command
            .get_current_dir()
            .map(Path::to_owned)
            .or_else(|| discovery::pz_install_dir(&steam_root))
            .ok_or_else(|| "Could not locate ProjectZomboid install directory".to_owned())?;
        optimization::recover_pending_at_root_locked(&maintenance, &destination)
            .map_err(|error| error.to_string())?;
    }
    ensure_existing_components_safe(&workshop, &cachedir).map_err(|error| error.to_string())?;
    fs::create_dir_all(&cachedir)
        .map_err(|error| format!("Failed to create cachedir {}: {error}", cachedir.display()))?;

    let steam_exe = Path::new(&steam_root).join("steam.exe");
    let mut system = System::new_all();
    system.refresh_processes();
    let steam_running = system
        .processes()
        .values()
        .any(|process| process.name().eq_ignore_ascii_case("steam.exe"));
    let baseline = pz_process_identities(&system);
    if !steam_running {
        Command::new(&steam_exe)
            .spawn()
            .map_err(|error| format!("Failed to start Steam: {error}"))?;
        thread::sleep(Duration::from_secs(3));
    }

    let cachedir_windows = cachedir.to_string_lossy().replace('/', "\\");
    command
        .spawn()
        .map_err(|error| format!("Failed to launch Steam/PZ: {error}"))?;

    let _ = app_handle.emit(
        "pz-session-launched",
        serde_json::json!({ "cachedir": cachedir_windows.clone() }),
    );
    watch_session_end(app_handle, cachedir_windows, baseline, maintenance);
    Ok(())
}

fn ensure_session_start_is_safe(maintenance: &optimization::MaintenanceLock) -> BackendResult<()> {
    if cleanup::read_delete_everything_state(maintenance.workshop())?.is_some() {
        Err(BackendError::InvalidManifest(
            "Delete Everything was interrupted; retry Delete Everything to finish recovery"
                .to_owned(),
        ))
    } else {
        Ok(())
    }
}

#[cfg(test)]
pub(crate) fn prepare_session_lease_at_root(
    workshop: &Path,
    pending_destination: Option<&Path>,
) -> BackendResult<optimization::MaintenanceLock> {
    let maintenance = optimization::acquire_maintenance_lock(workshop)?;
    ensure_session_start_is_safe(&maintenance)?;
    if optimization::has_pending_state_locked(&maintenance)? {
        let destination = pending_destination.ok_or_else(|| {
            BackendError::NotFound(
                "Game root is required to recover pending optimizations before Play".to_owned(),
            )
        })?;
        optimization::recover_pending_at_root_locked(&maintenance, destination)?;
    }
    Ok(maintenance)
}

#[cfg(test)]
pub(crate) fn validate_workshop_id(workshop_id: &str) -> BackendResult<&str> {
    trusted_workshop_id(workshop_id).map(|id| id.as_str())
}

fn trusted_workshop_id(workshop_id: &str) -> BackendResult<discovery::WorkshopId<'_>> {
    let workshop_id = discovery::WorkshopId::parse(workshop_id)?;
    if workshop_id.as_str() == discovery::WORKSHOP_ID {
        Ok(workshop_id)
    } else {
        Err(BackendError::InvalidPath(format!(
            "Unsupported Workshop id: {}",
            workshop_id.as_str()
        )))
    }
}

pub(crate) fn validate_workshop_path(
    supplied: &Path,
    detected: &Path,
) -> BackendResult<std::path::PathBuf> {
    let supplied = canonical_directory(supplied)?;
    let detected = canonical_directory(detected)?;
    let supplied_identity = supplied.to_string_lossy();
    let detected_identity = detected.to_string_lossy();
    if identities_match(&supplied_identity, &detected_identity) {
        Ok(supplied)
    } else {
        Err(BackendError::InvalidPath(
            "supplied Workshop path does not match the detected Steam Workshop item".to_owned(),
        ))
    }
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
    maintenance: optimization::MaintenanceLock,
) {
    thread::spawn(move || {
        let mut watcher = System::new_all();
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
