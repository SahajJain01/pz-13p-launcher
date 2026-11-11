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
    discovery, distribution,
    error::{BackendError, BackendResult},
    ipc_error::{CommandError, CommandResult, ErrorCode},
    lock::{self, MaintenanceLock},
    optimization,
    paths::{ensure_existing_components_safe, PackRoot},
    roots,
    settings::{self, LauncherSettings},
    steam,
    sync::{self, InstalledState},
};
/// Total time Play waits for the channel pointer (connect, response and body together)
/// before treating the server as offline.
pub(crate) const PLAY_CHANNEL_TIMEOUT: Duration = Duration::from_secs(5);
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
    /// The canonical root registered in [`PLAY_SESSIONS`] while this lease lives.
    root: PathBuf,
}

/// Canonical install roots whose maintenance lock is held by a Play session lease of this
/// process (one entry per live lease). Lets the self-update probe tell "this launcher's own
/// game session" apart from another holder of the lock.
static PLAY_SESSIONS: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

fn play_sessions() -> std::sync::MutexGuard<'static, Vec<PathBuf>> {
    PLAY_SESSIONS
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
}

/// True while a Play session lease of this process holds the lock of `root` (canonical, as
/// returned by `canonical_directory`).
pub(crate) fn play_session_holds(root: &Path) -> bool {
    play_sessions().iter().any(|held| held == root)
}

impl SessionLease {
    pub(crate) fn new(
        maintenance: MaintenanceLock,
        baseline: impl IntoIterator<Item = ProcessIdentity>,
    ) -> Self {
        let root = maintenance.pack().root().to_path_buf();
        play_sessions().push(root.clone());
        Self {
            tracker: SessionTracker::new(baseline),
            _maintenance: maintenance,
            root,
        }
    }

    pub(crate) fn update(
        &mut self,
        current: &[ProcessIdentity],
        startup_timed_out: bool,
    ) -> SessionLeaseUpdate {
        self.tracker.update(current, startup_timed_out)
    }
}

impl Drop for SessionLease {
    fn drop(&mut self) {
        let mut sessions = play_sessions();
        if let Some(index) = sessions.iter().position(|held| *held == self.root) {
            sessions.remove(index);
        }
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

/// What the channel pointer said when Play checked it (before taking the lease).
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum ChannelCheck {
    /// The server could not be reached: Play uses the last complete install (spec Goal 3; the
    /// UI shows the offline warning).
    Offline,
    /// The verified channel release.
    Release {
        release: String,
        published_at: String,
        manifest_sha256: String,
    },
    /// Pre-v0.5.0 session tests that exercise only the lock/recovery pipeline.
    #[cfg(test)]
    NotChecked,
}

/// Play refusal while Delete Data / Delete Everything left the install needing a repair.
pub(crate) const NEEDS_REPAIR_PLAY: &str = "Delete Data or Delete Everything removed modpack files. Repair the modpack (Verify files) before playing.";

/// Play gating (spec Goal 3): the install must be complete (no interrupted update) and, when
/// the channel was reachable, equal to the channel release.
pub(crate) fn ensure_playable(
    installed: Option<&InstalledState>,
    channel: &ChannelCheck,
) -> BackendResult<()> {
    #[cfg(test)]
    if *channel == ChannelCheck::NotChecked {
        return Ok(());
    }
    let Some(installed) = installed else {
        return Err(BackendError::Refused(
            ErrorCode::NotInstalled,
            "The modpack is not installed yet. Install it before playing.".to_owned(),
        ));
    };
    if installed.in_progress.is_some() || !installed.interrupted.is_empty() {
        return Err(BackendError::Refused(
            ErrorCode::UpdateInterrupted,
            "The last modpack update did not finish. Update the modpack before playing.".to_owned(),
        ));
    }
    let Some(release) = &installed.release else {
        return Err(BackendError::Refused(
            ErrorCode::NotInstalled,
            "The modpack is not installed yet. Install it before playing.".to_owned(),
        ));
    };
    if installed.needs_repair {
        return Err(BackendError::Refused(
            ErrorCode::NeedsRepair,
            NEEDS_REPAIR_PLAY.to_owned(),
        ));
    }
    match channel {
        // A channel older than the install (a rollback) does not block Play: sync refuses
        // the downgrade, so the installed release stays the newest one available.
        ChannelCheck::Release {
            release: channel_release,
            published_at,
            manifest_sha256,
        } if *manifest_sha256 != release.manifest_sha256
            && !sync::channel_is_older(installed, published_at) =>
        {
            Err(BackendError::Refused(
                ErrorCode::Behind,
                format!(
                "A modpack update is available ({} installed, {channel_release} published). Update before playing.",
                release.release
            )))
        }
        _ => Ok(()),
    }
}

/// Checks the channel for Play within [`PLAY_CHANNEL_TIMEOUT`] in total; unreachable or too
/// slow means [`ChannelCheck::Offline`]. A channel that is reachable but fails verification
/// refuses Play.
pub(crate) fn check_channel_for_play() -> BackendResult<ChannelCheck> {
    channel_check_within(
        distribution::load()?.quick_check_config(PLAY_CHANNEL_TIMEOUT)?,
        PLAY_CHANNEL_TIMEOUT,
    )
}

/// [`channel_check`] bounded by a total `deadline`: the per-phase HTTP timeouts alone allow
/// a server that trickles bytes to hold Play for several times the timeout. The request runs
/// on a helper thread; past the deadline Play proceeds as offline and the thread ends on its
/// own HTTP timeouts.
pub(crate) fn channel_check_within(
    config: sync::SyncConfig,
    deadline: Duration,
) -> BackendResult<ChannelCheck> {
    let (sender, receiver) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let _ = sender.send(channel_check(&config));
    });
    match receiver.recv_timeout(deadline) {
        Ok(result) => result,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Ok(ChannelCheck::Offline),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(BackendError::Refused(
            ErrorCode::Internal,
            "The modpack update check failed unexpectedly. Try again.".to_owned(),
        )),
    }
}

/// [`check_channel_for_play`] for an explicit configuration (no total deadline).
pub(crate) fn channel_check(config: &sync::SyncConfig) -> BackendResult<ChannelCheck> {
    match sync::fetch_channel(config) {
        Ok(channel) => Ok(ChannelCheck::Release {
            release: channel.release,
            published_at: channel.published_at,
            manifest_sha256: channel.manifest_sha256,
        }),
        Err(BackendError::Network(_)) => Ok(ChannelCheck::Offline),
        Err(error) => Err(error),
    }
}

/// [`prepare_play_session`] without pack gating, for the pre-v0.5.0 session tests.
#[cfg(test)]
pub(crate) fn prepare_session(
    pack: &PackRoot,
    load_settings: impl FnOnce(&Path) -> BackendResult<LauncherSettings>,
    resolve_game_root: impl FnOnce() -> Option<PathBuf>,
) -> BackendResult<PreparedSession> {
    prepare_play_session(
        pack,
        &ChannelCheck::NotChecked,
        load_settings,
        resolve_game_root,
    )
}

/// Everything Play does between root trust and Steam (AR-11): take the maintenance lease,
/// refuse after an interrupted Delete Everything, refuse unless the pack is playable
/// ([`ensure_playable`], read under the lease so no sync can change it meanwhile), load
/// preferences, roll back a pending Apply (resolving the Game root only then), and create the
/// Data folder.
pub(crate) fn prepare_play_session(
    pack: &PackRoot,
    channel: &ChannelCheck,
    load_settings: impl FnOnce(&Path) -> BackendResult<LauncherSettings>,
    resolve_game_root: impl FnOnce() -> Option<PathBuf>,
) -> BackendResult<PreparedSession> {
    let cachedir = pack.data_root();
    ensure_existing_components_safe(pack.root(), &cachedir)?;
    let maintenance =
        lock::acquire_maintenance_lock(pack.root()).map_err(BackendError::for_play)?;
    lock::ensure_no_interrupted_delete_locked(&maintenance)?;
    #[cfg(test)]
    let gated = *channel != ChannelCheck::NotChecked;
    #[cfg(not(test))]
    let gated = true;
    if gated {
        let installed = sync::installed_release(maintenance.pack().root())?;
        ensure_playable(installed.as_ref(), channel)?;
    }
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

/// The `play` command: validate ids → trust the root → check the channel →
/// [`prepare_play_session`] → [`steam::launch`] → watch the session.
pub(crate) fn play(
    app_handle: tauri::AppHandle,
    appid: &str,
    workshop_id: &str,
    workshop_path: &str,
) -> CommandResult<()> {
    if workshop_path.is_empty() {
        return Err(CommandError::new(
            ErrorCode::InvalidPath,
            "Workshop path is empty",
        ));
    }
    if appid != discovery::APPID {
        return Err(CommandError::new(
            ErrorCode::InvalidPath,
            format!("Unsupported Steam app id: {appid}"),
        ));
    }
    // Validation only: the id selects nothing here, because the trusted pack root below is
    // the detected item for the one supported Workshop id (and `steam::launch` passes
    // `appid`, not the Workshop id). Rejecting any other id keeps the IPC payload honest.
    let _validated_supported_workshop_id: discovery::WorkshopId<'_> =
        roots::trusted_workshop_id(workshop_id)?;
    let config = settings::config_root(&app_handle)?;
    let pack = roots::trusted_pack_root(&config, workshop_path)?;
    let channel = check_channel_for_play()?;
    let session = prepare_play_session(
        &pack,
        &channel,
        |root| settings::read_at(&config, root),
        roots::game_root,
    )?;

    let system = lock::process_snapshot();
    let baseline = pz_process_identities(&system);
    steam::launch(
        &discovery::steam_root(),
        steam::is_running(&system),
        appid,
        &session.cachedir,
        session.settings.use_agent,
    )
    .map_err(|message| CommandError::new(ErrorCode::LaunchFailed, message))?;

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

/// What the session watcher reports to the UI. Both map onto the existing
/// `pz-session-ended {found, cachedir}` payload; no event or field is renamed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SessionEvent {
    /// No new PZ process within [`SESSION_STARTUP_TIMEOUT`]: `found: false`. The lease is
    /// intentionally kept (NS-3/FE-1 ruling) so a late start stays protected; the UI shows a
    /// waiting state instead of "Ready".
    NotFoundFallback,
    /// The tracked PZ process exited: `found: true`. Also emitted when the process started
    /// only after the fallback, so the UI leaves its waiting state (FE-1).
    Ended,
}

/// Clock/process/event seams for [`run_session_watch`], so the watcher loop is testable
/// without sysinfo, real time, or a Tauri runtime.
pub(crate) trait SessionWatchEnv {
    fn processes(&mut self) -> Vec<ProcessIdentity>;
    fn startup_timed_out(&mut self) -> bool;
    fn sleep(&mut self, duration: Duration);
    fn emit(&mut self, event: SessionEvent);
}

/// Watches one session until its PZ process exits, then drops the lease *before* emitting
/// [`SessionEvent::Ended`], so maintenance is available when the UI unlocks. If no process
/// ever appears, this loops forever holding the lease, by design (released on app exit).
pub(crate) fn run_session_watch(mut session: SessionLease, env: &mut impl SessionWatchEnv) {
    loop {
        let current = env.processes();
        let timed_out = env.startup_timed_out();
        match session.update(&current, timed_out) {
            SessionLeaseUpdate::Active => break,
            SessionLeaseUpdate::EmitNotFoundFallback => {
                env.emit(SessionEvent::NotFoundFallback);
                env.sleep(STARTUP_POLL_INTERVAL);
            }
            SessionLeaseUpdate::Waiting => env.sleep(STARTUP_POLL_INTERVAL),
            // Unreachable before a process was seen; treat it as the end regardless.
            SessionLeaseUpdate::Ended => {
                drop(session);
                env.emit(SessionEvent::Ended);
                return;
            }
        }
    }
    loop {
        env.sleep(ACTIVE_POLL_INTERVAL);
        let current = env.processes();
        if session.update(&current, true) == SessionLeaseUpdate::Ended {
            break;
        }
    }
    drop(session);
    env.emit(SessionEvent::Ended);
}

struct LiveSessionWatch {
    app_handle: tauri::AppHandle,
    cachedir: String,
    system: System,
    startup_deadline: Instant,
}

impl SessionWatchEnv for LiveSessionWatch {
    fn processes(&mut self) -> Vec<ProcessIdentity> {
        // Refreshed before every read; nothing else is needed (NS-13).
        self.system.refresh_processes();
        pz_process_identities(&self.system)
    }

    fn startup_timed_out(&mut self) -> bool {
        Instant::now() >= self.startup_deadline
    }

    fn sleep(&mut self, duration: Duration) {
        thread::sleep(duration);
    }

    fn emit(&mut self, event: SessionEvent) {
        let found = event == SessionEvent::Ended;
        let _ = self.app_handle.emit(
            "pz-session-ended",
            serde_json::json!({ "found": found, "cachedir": self.cachedir.clone() }),
        );
    }
}

fn watch_session_end(
    app_handle: tauri::AppHandle,
    cachedir: String,
    baseline: Vec<ProcessIdentity>,
    maintenance: MaintenanceLock,
) {
    thread::spawn(move || {
        let session = SessionLease::new(maintenance, baseline);
        let mut env = LiveSessionWatch {
            app_handle,
            cachedir,
            system: System::new(),
            startup_deadline: Instant::now() + SESSION_STARTUP_TIMEOUT,
        };
        run_session_watch(session, &mut env);
    });
}
