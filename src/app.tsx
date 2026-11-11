import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";
import { relaunch } from "@tauri-apps/plugin-process";
import { check, type Update } from "@tauri-apps/plugin-updater";
import { ActionButton } from "./components/ActionButton";
import { FirstRunPanel } from "./components/FirstRunPanel";
import { LauncherUpdateBanner, type LauncherUpdatePhase } from "./components/LauncherUpdateBanner";
import { SettingsIcon } from "./components/SettingsIcon";
import {
  SettingsPanel,
  type NativeOperation,
  type OptimizationStatus,
  type LauncherSettings,
} from "./components/SettingsPanel";
import { SyncProgressPanel, formatBytes, type SyncProgress } from "./components/SyncProgressPanel";
import { nativeError, parseNativeError } from "./native-errors";
import "./app.css";

// "waiting": native emitted pz-session-ended {found:false} but keeps the session lease
// (a late game start stays protected), so nothing may run until the real found:true end.
// "updating": an install, import, update or verify is running in this window.
// "checking": installed, and the first update check has not settled yet (no Install/Play flash).
// "needs_repair": Delete Data / Delete Everything removed modpack files; Repair runs verify_pack.
type Status = "not_installed" | "checking" | "needs_update" | "needs_repair" | "updating" | "ready" | "playing" | "waiting";
// Mirrors native `InstallState` / `PackUpdate` / `SyncResult` / `ImportResult` (src-tauri/src/install/).
type InstallState = {
  readonly installRoot: string | null;
  readonly defaultInstallRoot: string;
  readonly installedRelease: string | null;
  /** An update started and did not finish (not "a sync is running now"). */
  readonly inProgress: boolean;
  readonly legacyWorkshopPath: string | null;
  /** Delete Data / Delete Everything removed (or started removing) modpack files: Repair before Play. */
  readonly needsRepair?: boolean;
};
type PackUpdate = {
  readonly channelRelease: string | null;
  readonly installedRelease: string | null;
  readonly upToDate: boolean;
  readonly offline: boolean;
  readonly downloadBytes: number;
  /** The published release is older than the installed one (a rollback): Play, no Update. */
  readonly channelOlder?: boolean;
  /** Delete Data / Delete Everything removed modpack files; native refuses Play (E_NEEDS_REPAIR) until verify_pack. */
  readonly needsRepair?: boolean;
};
type SyncResult = { readonly release: string; readonly downloadedBytes: number; readonly files: number };
// `skippedLinks` (symlinks/reparse points not copied) is optional until the native fix lands.
type ImportResult = { readonly copiedFiles: number; readonly copiedBytes: number; readonly skippedLinks?: number };
type RestoreResult = { readonly restored: boolean; readonly files: number };
// Mirrors native `ApplyResult`: `already`/`applied` are always serialized; the counts are
// omitted (`skip_serializing_if`) when there are none to report.
type ApplyResult = {
  readonly already: boolean;
  readonly applied: boolean;
  readonly copied?: number;
  readonly replaced?: number;
  readonly source: string;
  readonly dest: string;
};
type DeleteResult = { readonly removed: number };
type SessionEndedPayload = { readonly cachedir?: string; readonly found?: boolean };
type PackOperation = "install" | "import" | "update" | "verify";
type MessageKey =
  | Exclude<Status, "not_installed" | "needs_update" | "needs_repair">
  | "state_unavailable"
  | "first_run"
  | "not_installed"
  | "not_installed_offline"
  | "install_interrupted"
  | "needs_update"
  | "update_interrupted"
  | "needs_repair"
  | "needs_repair_offline"
  | "update_offline"
  | "settings_unavailable"
  | "session_tracking_unavailable";

const USER_MESSAGES: Record<MessageKey, string> = {
  checking: "Checking the modpack…",
  state_unavailable: "The launcher could not read the modpack install. Click Refresh to try again.",
  first_run: "Choose where to install the modpack, then click Install.",
  not_installed: "The modpack is not installed yet. Click Install to download it.",
  not_installed_offline: "Couldn't reach the update server. Check your connection, then click Refresh.",
  install_interrupted: "The last install did not finish. Click Install to continue; files already downloaded are reused.",
  needs_update: "A modpack update is available. Update before playing.",
  update_interrupted: "The last modpack update did not finish. Update the modpack before playing.",
  needs_repair: "Delete Data or Delete Everything removed modpack files. Click Repair to restore them before playing.",
  needs_repair_offline: "Delete Data or Delete Everything removed modpack files. Repair needs the update server: check your connection, then click Refresh.",
  update_offline: "The last modpack update did not finish and the update server is unreachable. Check your connection, then click Refresh.",
  updating: "Working on the modpack. Cancel keeps the files downloaded so far for next time.",
  ready: "Ready to play! Click Play to start Project Zomboid with the modpack and join the server.",
  playing: "Game is running. Please wait until the session ends.",
  waiting: "Project Zomboid was not detected yet. If it is still starting (for example, a Steam update), keep waiting: the launcher unlocks when the game exits. If the game will not start, fully exit Steam, then close and reopen the launcher to clear this.",
  settings_unavailable: "Launcher settings could not be loaded. Open Settings and Refresh.",
  session_tracking_unavailable: "Session tracking is unavailable, so Play is disabled. Close and reopen the launcher.",
};
const MAIN_LABELS: Record<Status, string> = {
  not_installed: "Install",
  checking: "Checking...",
  needs_update: "Update",
  needs_repair: "Repair",
  updating: "Updating...",
  ready: "Play",
  playing: "Playing...",
  waiting: "Waiting for game...",
};
// The main button while the install state is unknown (FF-1): never "Install" before
// get_install_state has answered, and a neutral label after it failed (Refresh + alert).
const STATE_UNAVAILABLE_LABEL = "Unavailable";
const PACK_OPERATION_LABELS: Record<PackOperation, string> = {
  install: "Install",
  import: "Import",
  update: "Update",
  verify: "Verify files",
};
const PACK_OPERATION_TITLES: Record<PackOperation, string> = {
  install: "Installing the modpack",
  import: "Importing the modpack",
  update: "Updating the modpack",
  verify: "Verifying files",
};
const OFFLINE_WARNING = "Couldn't reach the update server; you can still play the last installed version.";
const APPID = "108600";
const WORKSHOP_ID = "3487726294";
const SETTINGS_PANEL_ID = "settings-panel";
// Display-only copies of the native pack layout (`PackRoot`); `open_path` canonicalizes.
const DATA_SUFFIX = "\\mods\\13thPandemic\\Zomboid";
const ARCHIVE_SUFFIX = "\\mods\\13thPandemic\\Launcher.xml";

// Launcher self-update (spec "Self-update"): checked once at startup, before the pack checks.
// The check is bounded (the plugin's own timeout plus a launcher-side guard) and every failure
// is a log line only: it never blocks the pack checks, sync or Play.
const LAUNCHER_CHECK_TIMEOUT_MS = 10_000;
const LAUNCHER_CHECK_TIMED_OUT = Symbol("launcher update check timed out");
const LAUNCHER_UPDATE_BLOCKED_SESSION = "Close Project Zomboid first: the launcher restarts to update.";
const LAUNCHER_UPDATE_BLOCKED_PACK = "Available when the modpack operation finishes.";

/**
 * The log line for a failed launcher update check. Classified without matching the plugin's
 * error text: our own timeout, the browser's offline flag, or anything else.
 */
function launcherCheckFailureLog(error: unknown): string {
  if (error === LAUNCHER_CHECK_TIMED_OUT) return "Launcher update check timed out; skipped.";
  if (typeof navigator !== "undefined" && navigator.onLine === false) return "Launcher update check skipped: offline.";
  return "Launcher update check failed (skipped): " + errorMessage(error);
}

// Launcher-owned wording for a cancelled pack task (the outcome is decided by E_CANCELLED only).
const PACK_CANCELLED_LOGS: Record<PackOperation, string> = {
  install: "Install cancelled. Files downloaded so far are kept and reused by the next Install.",
  import: "Import cancelled. Files copied so far stay in the install folder and are reused by the next import or install.",
  update: "Update cancelled. Files downloaded so far are kept; Update again to finish before playing.",
  verify: "Verify files cancelled. Files repaired so far are kept.",
};
// After an import (FR-12): what unsubscribing from the Workshop item deletes.
const UNSUBSCRIBE_WARNING = "You can then unsubscribe from the Steam Workshop item, but unsubscribing deletes the Workshop copy, including its saves (they were copied into the install folder) and anything you play there after this import.";
// Cancel pressed while import_workshop was finishing: the sync is never started (I-3).
const IMPORT_CANCELLED_BEFORE_SYNC = nativeError("E_CANCELLED", "Import cancelled before the download started.");

/** The display text of a rejected IPC value, without the native code prefix. */
function errorMessage(error: unknown): string {
  return parseNativeError(error).message;
}

function isPackOperation(operation: NativeOperation): operation is PackOperation {
  return operation === "install" || operation === "import" || operation === "update" || operation === "verify";
}

function packPath(root: string, suffix: string): string {
  return root ? root.replace(/[\\/]+$/, "") + suffix : "";
}

// `update` is "pending" while the first check of this window has not settled: an installed
// player sees "checking" instead of an Install/Play flash (I-1).
function packStatus(state: InstallState, update: PackUpdate | null | "pending"): Status {
  if (!state.installRoot || !state.installedRelease) return "not_installed";
  if (state.inProgress) return "needs_update";
  if (update === "pending") return "checking";
  // Known from the install state too, so a failed update check still offers Repair.
  const needsRepair = state.needsRepair === true || update?.needsRepair === true;
  // Behind a reachable channel: Update (sync_pack) also repairs.
  if (update && !update.offline && !update.upToDate && update.channelOlder !== true && !needsRepair) return "needs_update";
  // Repair (verify_pack) also works while the channel is rolled back: native repairs against
  // the installed release without changing it.
  if (needsRepair) return "needs_repair";
  // Offline keeps the last complete install playable; a failed check (update === null) is
  // reported as an error and Play stays the native decision.
  return "ready";
}

function messageKey(
  status: Status,
  installState: InstallState | null,
  loading: boolean,
  packUpdate: PackUpdate | null,
  launcherSettings: LauncherSettings | null,
  sessionTracking: SessionTracking,
): MessageKey {
  if (installState === null) return loading ? "checking" : "state_unavailable";
  switch (status) {
    case "not_installed":
      if (packUpdate?.offline) return "not_installed_offline";
      if (installState.inProgress) return "install_interrupted";
      return installState.installRoot ? "not_installed" : "first_run";
    case "needs_update":
      if (installState.inProgress) return packUpdate?.offline ? "update_offline" : "update_interrupted";
      return "needs_update";
    case "needs_repair":
      return packUpdate?.offline ? "needs_repair_offline" : "needs_repair";
    case "ready":
      if (sessionTracking === "failed") return "session_tracking_unavailable";
      return launcherSettings ? "ready" : "settings_unavailable";
    default:
      return status;
  }
}

type SessionTracking = "pending" | "ready" | "failed";
type ProgressView = { readonly progress: SyncProgress | null; readonly etaSeconds: number | null };
const NO_PROGRESS: ProgressView = { progress: null, etaSeconds: null };

function App() {
  const [showSettings, setShowSettings] = useState(false);
  const [installState, setInstallState] = useState<InstallState | null>(null);
  const [pendingRoot, setPendingRoot] = useState<string | null>(null);
  const [packUpdate, setPackUpdate] = useState<PackUpdate | null>(null);
  // The old Workshop copy still owns applied optimizations: known from its status probe, or
  // from a native E_WORKSHOP_OPTIMIZED refusal (import or Apply). Restore-only (I-4).
  const [legacyRestoreNeeded, setLegacyRestoreNeeded] = useState(false);
  const [legacyOptimized, setLegacyOptimized] = useState(false);
  const [progressView, setProgressView] = useState<ProgressView>(NO_PROGRESS);
  const [cancelling, setCancelling] = useState(false);
  // The pack command (not the reload after it) is running: the progress panel and Cancel show
  // only meanwhile (M-4).
  const [packRunning, setPackRunning] = useState(false);
  const [gamePath, setGamePath] = useState("");
  const [log, setLog] = useState<readonly string[]>([]);
  const [lastError, setLastError] = useState<string | null>(null);
  const [sessionTracking, setSessionTracking] = useState<SessionTracking>("pending");
  // "checking" until the install state is known, so the first render never says Install (FF-1).
  const [status, setStatus] = useState<Status>("checking");
  // get_install_state failed on the last reload (the state_unavailable presentation).
  const [stateFailed, setStateFailed] = useState(false);
  // A notice after a successful import (the unsubscribe warning, FR-12); cleared by the next pack task.
  const [importNotice, setImportNotice] = useState<string | null>(null);
  const [operation, setOperation] = useState<NativeOperation>(null);
  const [optimizationStatus, setOptimizationStatus] = useState<OptimizationStatus | null>(null);
  const [optimizationError, setOptimizationError] = useState<string | null>(null);
  // A launcher update found at startup and not dismissed with Later.
  const [launcherUpdate, setLauncherUpdate] = useState<Update | null>(null);
  const [launcherUpdatePhase, setLauncherUpdatePhase] = useState<LauncherUpdatePhase>({ kind: "available" });
  const operationInFlight = useRef<NativeOperation>(null);
  const cancelRequested = useRef(false);
  // The progress phase for which cancel_sync was re-sent (FF-5).
  const cancelResentPhase = useRef<string | null>(null);
  // Progress events are applied only while a pack task's command runs; the throttle's trailing
  // event after completion is ignored (M-4).
  const progressAccepting = useRef(false);
  // The last settled update check, so a Refresh keeps the current presentation (I-1).
  const packUpdateRef = useRef<PackUpdate | null | "pending">("pending");
  // A focused control that is about to unmount (first-run panel, progress panel, launcher
  // update banner, a Settings control): once it leaves the DOM, focus moves to the main
  // button, or to Settings' Close button for a control inside Settings, instead of falling
  // to <body> (I-2, FF-2, FF-3, FF-4).
  const focusRescueFrom = useRef<{ readonly from: Element; readonly target: "main" | "settings" } | null>(null);
  const settingsCloseRef = useRef<HTMLButtonElement>(null);
  // Start of the current progress phase, for the transfer-rate ETA.
  const etaBase = useRef<{ phase: string; time: number; bytes: number } | null>(null);
  const [launcherSettings, setLauncherSettings] = useState<LauncherSettings | null>(null);
  const [saveOutcome, setSaveOutcome] = useState<"idle" | "saved" | "failed">("idle");
  const settingsToggleRef = useRef<HTMLButtonElement>(null);
  const mainButtonRef = useRef<HTMLButtonElement>(null);
  // Set by the main-panel Refresh: once checking settles in ready, that Refresh button has
  // unmounted, so focus moves to the main button instead of falling to <body> (FF-3).
  const focusMainAfterRefresh = useRef(false);
  // Read by the session listener, which is bound once and must see current values (FF-2).
  const launcherSettingsRef = useRef<LauncherSettings | null>(null);
  const installRootRef = useRef("");
  const installRoot = installState?.installRoot ?? "";
  useEffect(() => { launcherSettingsRef.current = launcherSettings; }, [launcherSettings]);
  useEffect(() => { installRootRef.current = installRoot; }, [installRoot]);

  const beginOperation = useCallback((next: Exclude<NativeOperation, null>) => {
    if (operationInFlight.current !== null) return false;
    operationInFlight.current = next;
    setOperation(next);
    setLastError(null);
    return true;
  }, []);
  const endOperation = useCallback(() => { operationInFlight.current = null; setOperation(null); }, []);

  const addLog = useCallback((entry: string) => {
    setLog(previous => [...previous, "[" + new Date().toLocaleTimeString() + "] " + entry]);
  }, []);
  const reportError = useCallback((entry: string) => {
    addLog(entry);
    setLastError(entry);
  }, [addLog]);

  // Status of the old Workshop copy (native trusts it for status and restore only).
  const refreshLegacyStatus = useCallback(async (legacy: string | null) => {
    if (!legacy) { setLegacyOptimized(false); return; }
    try {
      const result = await invoke<OptimizationStatus>("get_optimization_status", { workshopPath: legacy });
      setLegacyOptimized(result.state !== "not_applied");
    } catch (error) {
      setLegacyOptimized(false);
      addLog("Steam Workshop copy optimization status failed: " + errorMessage(error));
    }
  }, [addLog]);

  const refreshOptimizationStatus = useCallback(async (path: string) => {
    try {
      setLauncherSettings(await invoke<LauncherSettings>("get_launcher_settings", { workshopPath: path }));
    } catch (error) {
      setLauncherSettings(null);
      addLog("Launcher settings failed: " + errorMessage(error));
    }
    try {
      const result = await invoke<OptimizationStatus>("get_optimization_status", { workshopPath: path });
      setOptimizationStatus(result);
      setOptimizationError(null);
    } catch (error) {
      setOptimizationStatus(null);
      setOptimizationError(errorMessage(error));
      addLog("Optimization status failed: " + errorMessage(error));
    }
  }, [addLog]);

  // Reads install state, the update check, the Game root and the per-root preferences.
  // Callers hold the operation lock.
  const reload = useCallback(async () => {
    let state: InstallState;
    try {
      state = await invoke<InstallState>("get_install_state");
    } catch (error) {
      // Recoverable: the state_unavailable presentation (main-panel Refresh, disabled main
      // button) replaces whatever this window showed, including "updating" after a pack task
      // (I-6). An earlier failure of the same operation stays in the alert.
      const entry = "Could not read the modpack install: " + errorMessage(error);
      addLog(entry);
      setLastError(previous => previous ? previous + " " + entry : entry);
      setInstallState(null);
      setStateFailed(true);
      setStatus(previous => previous === "playing" || previous === "waiting" ? previous : "not_installed");
      return;
    }
    setStateFailed(false);
    setInstallState(state);
    // The chooser shows the stored root while nothing is installed yet (M-2).
    setPendingRoot(previous => previous ?? state.installRoot ?? state.defaultInstallRoot);
    // Right away, before the slower checks: cached presentation or "checking" (I-1).
    setStatus(previous => previous === "playing" || previous === "waiting" ? previous : packStatus(state, packUpdateRef.current));
    if (state.installRoot) addLog("Install folder: " + state.installRoot + " (release " + (state.installedRelease ?? "not installed") + ")");
    try {
      setGamePath(await invoke<string>("resolve_game_root"));
    } catch (error) {
      setGamePath("");
      addLog("Game root resolution failed: " + errorMessage(error));
    }
    let update: PackUpdate | null = null;
    try {
      update = await invoke<PackUpdate>("check_pack_update");
      if (update.offline) addLog("Update server unreachable.");
      else addLog("Published release: " + (update.channelRelease ?? "(none)") + (update.upToDate ? " (up to date)" : update.channelOlder ? " (older than the installed release)" : ""));
    } catch (error) {
      reportError("Update check failed: " + errorMessage(error));
    }
    packUpdateRef.current = update;
    setPackUpdate(update);
    setStatus(previous => previous === "playing" || previous === "waiting" ? previous : packStatus(state, update));
    if (update?.needsRepair) addLog("Modpack files were removed by Delete Data or Delete Everything; Repair restores them.");
    if (state.installRoot) await refreshOptimizationStatus(state.installRoot);
    else { setOptimizationStatus(null); setOptimizationError(null); setLauncherSettings(null); }
    await refreshLegacyStatus(state.legacyWorkshopPath);
  }, [addLog, reportError, refreshOptimizationStatus, refreshLegacyStatus]);

  const runRefresh = useCallback(async () => {
    if (!beginOperation("refresh")) return;
    setSaveOutcome("idle");
    try {
      await reload();
    } finally {
      endOperation();
    }
  }, [beginOperation, endOperation, reload]);

  // Startup: the launcher update check first (spec), then the pack checks. Both run under the
  // "refresh" operation so nothing else starts meanwhile; the check never throws.
  const checkLauncherUpdate = useCallback(async () => {
    let timer: ReturnType<typeof setTimeout> | undefined;
    let timedOut = false;
    const pending = check({ timeout: LAUNCHER_CHECK_TIMEOUT_MS });
    try {
      const found = await Promise.race([
        pending,
        new Promise<never>((_, reject) => { timer = setTimeout(() => { timedOut = true; reject(LAUNCHER_CHECK_TIMED_OUT); }, LAUNCHER_CHECK_TIMEOUT_MS); }),
      ]);
      if (found) {
        addLog("Launcher update " + found.version + " is available (this is " + found.currentVersion + ").");
        setLauncherUpdatePhase({ kind: "available" });
        setLauncherUpdate(found);
      } else {
        addLog("The launcher is up to date.");
      }
    } catch (error) {
      addLog(launcherCheckFailureLog(error));
      // A check that answers after the guard gave up still holds a native resource.
      if (timedOut) void pending.then(late => late?.close()).catch(() => undefined);
    } finally {
      clearTimeout(timer);
    }
  }, [addLog]);

  // One launcher check per page load by construction (review M-8), even if a dependency of
  // this effect ever changes identity; the pack checks still follow every run.
  const launcherCheckStarted = useRef(false);
  useEffect(() => {
    void (async () => {
      if (!beginOperation("refresh")) return;
      try {
        if (!launcherCheckStarted.current) {
          launcherCheckStarted.current = true;
          await checkLauncherUpdate();
        }
        await reload();
      } finally {
        endOperation();
      }
    })();
  }, [beginOperation, checkLauncherUpdate, endOperation, reload]);

  useEffect(() => {
    let disposed = false;
    let registrationFailed = false;
    const unlistenFns: UnlistenFn[] = [];
    const cleanup = () => {
      for (const unlisten of unlistenFns.splice(0)) unlisten();
    };
    const register = (registration: Promise<UnlistenFn>) => registration.then(unlisten => {
      if (disposed || registrationFailed) unlisten();
      else unlistenFns.push(unlisten);
    });
    const attach = async () => {
      // `Promise.resolve().then` turns a synchronous throw from `listen` into a rejection.
      const launchedRegistration = register(Promise.resolve().then(() => listen<{ cachedir?: string }>("pz-session-launched", event => {
        addLog("Game launch initiated (cachedir: " + (event.payload?.cachedir ?? "(unknown)") + ")");
      })));
      const endedRegistration = register(Promise.resolve().then(() => listen<SessionEndedPayload>("pz-session-ended", event => {
        const info = event.payload?.cachedir ?? "(unknown)";
        if (event.payload?.found === false) {
          // Native keeps the session lease after this fallback (FE-1/NS-3): wait for the
          // real found:true end instead of claiming "Ready".
          addLog("Game session ended (process not detected). Cachedir: " + info);
          setStatus(previous => previous === "playing" ? "waiting" : previous);
        } else {
          addLog("Game session ended. Cachedir: " + info);
          setStatus(previous => previous === "playing" || previous === "waiting" ? "ready" : previous);
        }
        if (operationInFlight.current === "play") endOperation();
        // FF-2: after a webview reload during a session, settings could not be read while
        // native held the session lease, which leaves Play disabled. The lease is released
        // before found:true is emitted, so reload them now.
        const path = installRootRef.current;
        if (event.payload?.found !== false && launcherSettingsRef.current === null && path && beginOperation("refresh")) {
          void refreshOptimizationStatus(path).finally(endOperation);
        }
      })));
      try {
        await Promise.all([launchedRegistration, endedRegistration]);
        if (!disposed) setSessionTracking("ready");
      } catch (error) {
        registrationFailed = true;
        cleanup();
        if (disposed) return;
        setSessionTracking("failed");
        reportError("Failed to bind session listeners: " + errorMessage(error) + ". Session tracking is unavailable; restart the launcher.");
        setStatus(previous => previous === "playing" ? "ready" : previous);
        if (operationInFlight.current === "play") endOperation();
      }
    };
    void attach();
    return () => {
      disposed = true;
      cleanup();
    };
  }, [addLog, beginOperation, endOperation, refreshOptimizationStatus, reportError]);

  // Progress is informative only: a failed registration is logged and never blocks work.
  useEffect(() => {
    let disposed = false;
    let unlisten: UnlistenFn | undefined;
    Promise.resolve().then(() => listen<SyncProgress>("pack-sync-progress", event => {
      const progress = event.payload;
      if (!progress || !progressAccepting.current || !isPackOperation(operationInFlight.current)) return;
      // A cancel_sync that reached native before the sync registered its operation (or
      // between import_workshop and sync_pack) is a no-op there. Progress proves the task is
      // registered now: send the (idempotent) cancel again, once per phase (FF-5).
      if (cancelRequested.current && cancelResentPhase.current !== progress.phase) {
        cancelResentPhase.current = progress.phase;
        invoke("cancel_sync").catch(error => addLog("Cancel failed: " + errorMessage(error)));
      }
      const now = Date.now();
      const base = etaBase.current;
      let etaSeconds: number | null = null;
      if (!base || base.phase !== progress.phase) {
        etaBase.current = { phase: progress.phase, time: now, bytes: progress.doneBytes };
      } else {
        const elapsed = now - base.time;
        const rate = elapsed > 0 ? (progress.doneBytes - base.bytes) / elapsed : 0;
        // At least a second of samples before estimating, so the first chunk does not swing it.
        if (elapsed >= 1000 && rate > 0 && progress.totalBytes > progress.doneBytes) {
          etaSeconds = (progress.totalBytes - progress.doneBytes) / rate / 1000;
        }
      }
      setProgressView({ progress, etaSeconds });
    })).then(fn => {
      if (disposed) fn();
      else unlisten = fn;
    }, error => {
      if (!disposed) addLog("Progress updates are unavailable: " + errorMessage(error));
    });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [addLog]);

  const sessionActive = status === "playing" || status === "waiting";

  // Install, import, update and verify: one lock, the progress panel, cancel, then a reload
  // inside the lock so the next state reflects what native now reports.
  const armFocusRescue = () => {
    const active = document.activeElement;
    if (!active || active === document.body) return;
    if (active.closest(".settings-panel")) focusRescueFrom.current = { from: active, target: "settings" };
    else if (active.closest(".first-run, .sync-progress, .launcher-update")) focusRescueFrom.current = { from: active, target: "main" };
  };
  useEffect(() => {
    const rescue = focusRescueFrom.current;
    if (!rescue) return;
    const { from, target } = rescue;
    const active = document.activeElement;
    if (from.isConnected && active === from) return;
    // Only when focus was lost with the control; a deliberate move elsewhere is kept.
    const lost = !from.isConnected && (active === null || active === document.body || active === from);
    if (!lost) { focusRescueFrom.current = null; return; }
    if (target === "settings") {
      focusRescueFrom.current = null;
      settingsCloseRef.current?.focus();
      return;
    }
    // A natively disabled main button cannot take focus (e.g. during the legacy restore):
    // stay armed and retry on a later render, once it is enabled or busy.
    const main = mainButtonRef.current;
    if (!main || main.disabled) return;
    focusRescueFrom.current = null;
    main.focus();
  });

  const runPackTask = async (kind: PackOperation, task: () => Promise<void>) => {
    if (sessionActive || !beginOperation(kind)) return;
    cancelRequested.current = false;
    cancelResentPhase.current = null;
    setImportNotice(null);
    progressAccepting.current = true;
    setPackRunning(true);
    etaBase.current = null;
    setCancelling(false);
    setProgressView(NO_PROGRESS);
    armFocusRescue();
    const label = PACK_OPERATION_LABELS[kind];
    try {
      await task();
    } catch (error) {
      const { code, message } = parseNativeError(error);
      // Only a native cancellation is a cancel (M-1): log it, never alert. A real failure
      // that raced a Cancel click is still reported.
      if (code === "E_CANCELLED") addLog(PACK_CANCELLED_LOGS[kind]);
      else {
        reportError(label + " failed: " + message);
        if (code === "E_WORKSHOP_OPTIMIZED") setLegacyRestoreNeeded(true);
      }
    } finally {
      progressAccepting.current = false;
      setPackRunning(false);
      cancelRequested.current = false;
      etaBase.current = null;
      setCancelling(false);
      setProgressView(NO_PROGRESS);
      armFocusRescue();
      // The task changed what is installed: re-check instead of showing the stale presentation.
      packUpdateRef.current = "pending";
      await reload();
      endOperation();
    }
  };

  // Stores the chosen folder on first run; native validates it (refusals become the error).
  // Native accepts a new folder only while nothing is installed in the stored one.
  const ensureInstallRoot = async () => {
    const stored = installState?.installRoot ?? null;
    if (stored && (installState?.installedRelease || installState?.inProgress || pendingRoot === null || pendingRoot === stored)) return;
    const path = pendingRoot ?? installState?.defaultInstallRoot ?? "";
    const state = await invoke<InstallState>("choose_install_root", { path });
    setInstallState(state);
    addLog("Install folder set: " + (state.installRoot ?? path));
  };

  const logSync = (verb: string, result: SyncResult) => {
    addLog(verb + " release " + result.release + ": " + formatBytes(result.downloadedBytes) + " downloaded, " + result.files + " files written.");
  };

  const handleInstall = () => runPackTask("install", async () => {
    await ensureInstallRoot();
    setStatus("updating");
    logSync("Installed", await invoke<SyncResult>("sync_pack"));
  });

  const handleUpdate = () => runPackTask("update", async () => {
    setStatus("updating");
    logSync("Updated to", await invoke<SyncResult>("sync_pack"));
  });

  // Only the server is needed: on a rolled-back channel native verifies against the installed release.
  const verifyUnavailable = packUpdate?.offline === true;
  const handleVerify = () => runPackTask("verify", async () => {
    setStatus("updating");
    logSync("Verified", await invoke<SyncResult>("verify_pack"));
  });

  const handleImport = () => runPackTask("import", async () => {
    await ensureInstallRoot();
    setStatus("updating");
    const imported = await invoke<ImportResult>("import_workshop");
    addLog("Imported " + imported.copiedFiles + " files (" + formatBytes(imported.copiedBytes) + ") from the Steam Workshop copy.");
    const skipped = imported.skippedLinks ?? 0;
    if (skipped > 0) addLog("Skipped " + skipped + " linked files or folders (symlinks or junctions) in the Workshop copy; they were not copied.");
    // A Cancel that landed as the import finished must not start a multi-GB download (I-3).
    if (cancelRequested.current) throw IMPORT_CANCELLED_BEFORE_SYNC;
    logSync("Installed", await invoke<SyncResult>("sync_pack"));
    // The skipped count comes first: unsubscribing removes the Workshop copy, links included,
    // and the saves in it (they were copied, so the install folder has them) (FR-12).
    const notice = skipped > 0
      ? "The modpack now runs from the install folder. " + skipped + " linked files or folders in the Workshop copy were not copied: copy anything you still need from them first. " + UNSUBSCRIBE_WARNING
      : "The modpack now runs from the install folder. " + UNSUBSCRIBE_WARNING;
    addLog(notice);
    setImportNotice(notice);
  });

  const handleCancel = () => {
    if (!isPackOperation(operationInFlight.current) || cancelRequested.current) return;
    cancelRequested.current = true;
    cancelResentPhase.current = null;
    setCancelling(true);
    addLog("Cancelling…");
    invoke("cancel_sync").catch(error => addLog("Cancel failed: " + errorMessage(error)));
  };

  const handleChangeFolder = async () => {
    if (installState?.installedRelease || installState?.inProgress || !beginOperation("chooseFolder")) return;
    try {
      const picked = await open({ directory: true, multiple: false, defaultPath: pendingRoot ?? undefined, title: "Choose the install folder" });
      if (typeof picked === "string") {
        setPendingRoot(picked);
        addLog("Selected install folder: " + picked);
      }
    } catch (error) {
      reportError("Folder picker failed: " + errorMessage(error));
    } finally {
      endOperation();
    }
  };

  // Migration step 1: the existing full restore (native confirmation) on the old Workshop
  // copy, then the import again. The Workshop copy is trusted natively only for status and
  // restore, so no other maintenance action is ever offered on it.
  // From the first-run panel the import runs again afterwards; from Settings it does not.
  const handleRestoreLegacy = async (thenImport: boolean) => {
    const legacy = installState?.legacyWorkshopPath;
    if (!legacy || sessionActive || !beginOperation("restoreLegacy")) return;
    let restored = false;
    try {
      const result = await invoke<RestoreResult>("restore_optimizations", { workshopPath: legacy });
      addLog("Restored the original game files from the old Steam Workshop copy (" + result.files + " files)." + (thenImport ? " Importing again." : ""));
      // The restore button unmounts with this update: keep focus on the main panel (N-5),
      // independent of when the import starts.
      armFocusRescue();
      setLegacyRestoreNeeded(false);
      restored = true;
    } catch (error) {
      const { code, message } = parseNativeError(error);
      if (code === "E_CANCELLED") addLog("Restore original game files cancelled; no files were changed.");
      else reportError("Restore original game files failed: " + message);
    }
    try {
      await refreshLegacyStatus(legacy);
    } finally {
      endOperation();
    }
    if (restored && thenImport) await handleImport();
  };

  // Download, ask the native side (prepare_self_update), install (on Windows the installer
  // replaces and relaunches the launcher), then relaunch. Refused while a pack operation or a
  // game session is active; while it runs it
  // holds the operation lock, so no pack operation or Play can start.
  const handleLauncherUpdate = async () => {
    const update = launcherUpdate;
    if (!update) return;
    if (sessionActive) { reportError("Launcher update refused: " + LAUNCHER_UPDATE_BLOCKED_SESSION); return; }
    if (!beginOperation("launcherUpdate")) { reportError("Launcher update refused: wait for the current operation to finish."); return; }
    let downloaded = 0;
    let total: number | null = null;
    setLauncherUpdatePhase({ kind: "downloading", downloadedBytes: 0, totalBytes: null });
    addLog("Downloading launcher update " + update.version + "…");
    try {
      await update.download(event => {
        if (event.event === "Started") total = event.data.contentLength ?? null;
        else if (event.event === "Progress") downloaded += event.data.chunkLength;
        setLauncherUpdatePhase({ kind: "downloading", downloadedBytes: downloaded, totalBytes: total });
      });
      // install() exits the process at once. The checks above are this page's view only (a
      // webview reload loses it), so the native side re-checks its own state right before:
      // a pack operation, maintenance command or Play session refuses (review I-1).
      try {
        await invoke("prepare_self_update");
      } catch (error) {
        reportError("Launcher update refused: " + parseNativeError(error).message);
        setLauncherUpdatePhase({ kind: "available" });
        return;
      }
      setLauncherUpdatePhase({ kind: "installing" });
      addLog("Installing launcher update " + update.version + ". The launcher restarts when it finishes.");
      await update.install();
      await relaunch();
    } catch (error) {
      reportError("Launcher update failed: " + errorMessage(error) + " The current launcher keeps working; try again later.");
      setLauncherUpdatePhase({ kind: "available" });
    } finally {
      endOperation();
    }
  };

  const handleLauncherUpdateLater = () => {
    const update = launcherUpdate;
    if (!update || operationInFlight.current === "launcherUpdate") return;
    // The banner (and the focused Later button) unmounts: focus moves to the main button (FF-2).
    armFocusRescue();
    setLauncherUpdate(null);
    addLog("Launcher update " + update.version + " postponed until the next start.");
    void update.close().catch(() => undefined);
  };

  const handlePlay = async () => {
    if (status !== "ready" || !installRoot || !launcherSettings || sessionTracking !== "ready" || !beginOperation("play")) return;
    setStatus("playing");
    try {
      addLog("Launching with cachedir: " + packPath(installRoot, DATA_SUFFIX));
      await invoke("play", { appid: APPID, workshopId: WORKSHOP_ID, workshopPath: installRoot });
      // pz-session-ended travels on its own channel and may beat this reply (FE-13).
      if (operationInFlight.current === "play") addLog("Launch command sent. Waiting for Project Zomboid to exit...");
    } catch (error) {
      reportError("Play error: " + errorMessage(error));
      setStatus("ready");
      // Native refuses Play when the install is behind, incomplete or needs a repair
      // (E_BEHIND, E_UPDATE_INTERRUPTED, E_NEEDS_REPAIR): re-check so the main button offers
      // Update or Repair instead of a Play that keeps failing.
      packUpdateRef.current = "pending";
      await reload();
      endOperation();
    }
  };

  const handleMainButton = () => {
    if (status === "not_installed") void handleInstall();
    else if (status === "needs_update") void handleUpdate();
    else if (status === "needs_repair") void handleVerify();
    else if (status === "ready") void handlePlay();
  };

  const offline = packUpdate?.offline === true;
  const showMainRefresh = !sessionActive && status !== "updating" && status !== "checking" && (installState === null || status !== "ready" || offline);
  const handleMainRefresh = () => {
    focusMainAfterRefresh.current = true;
    void runRefresh();
  };
  useEffect(() => {
    if (!focusMainAfterRefresh.current || operation !== null) return;
    focusMainAfterRefresh.current = false;
    if (status === "ready" && !offline) mainButtonRef.current?.focus();
  }, [operation, status, offline]);

  const handleApply = async () => {
    if (sessionActive || !installRoot || !launcherSettings?.allocationGb || !beginOperation("apply")) return;
    try {
      const result = await invoke<ApplyResult>("apply_optimizations", { workshopPath: installRoot });
      if (result.already) addLog("Optimization already applied; no files changed.");
      else addLog("Optimization applied. Copied " + (result.copied ?? 0) + ", replaced " + (result.replaced ?? 0) + ".");
      await refreshOptimizationStatus(installRoot);
    } catch (error) {
      const { code, message } = parseNativeError(error);
      reportError("Apply Optimization failed: " + message);
      // Offer the restore on the old Workshop copy in Settings (I-4).
      if (code === "E_WORKSHOP_OPTIMIZED") setLegacyRestoreNeeded(true);
      await refreshOptimizationStatus(installRoot);
    } finally {
      endOperation();
    }
  };

  const handleDelete = async (kind: "data" | "everything") => {
    const label = kind === "data" ? "Delete Data" : "Delete Everything";
    if (sessionActive || !installRoot || !beginOperation(kind === "data" ? "deleteData" : "deleteEverything")) return;
    try {
      const command = kind === "data" ? "delete_data" : "delete_everything";
      const result = await invoke<DeleteResult>(command, { workshopPath: installRoot });
      addLog(kind === "everything"
        ? label + " completed. Removed " + result.removed + " items. Optimization-owned Game files were restored automatically."
        : label + " completed. Removed " + result.removed + " items.");
      // Native marked the install needsRepair: the re-check shows Repair.
      packUpdateRef.current = "pending";
      await reload();
    } catch (error) {
      const { code, message } = parseNativeError(error);
      // Native cancellation is a deliberate no-op: log it, never alert.
      // A failure may follow partial mutation (FE-6), so it re-checks everything; a
      // cancellation mutates nothing. Still inside the operation lock.
      if (code === "E_CANCELLED") {
        addLog(label + " cancelled; no files were changed.");
        await refreshOptimizationStatus(installRoot);
      } else {
        reportError(label + " failed: " + message);
        packUpdateRef.current = "pending";
        await reload();
      }
    } finally {
      endOperation();
    }
  };

  const handleSettingsChange = async (next: LauncherSettings) => {
    if (sessionActive || !installRoot || !beginOperation("saveSettings")) return;
    try {
      // Explicit fields only: never forward extra keys from a native-sourced object (FE-9).
      const saved = await invoke<LauncherSettings>("set_launcher_settings", { workshopPath: installRoot, useAgent: next.useAgent, allocationGb: next.allocationGb });
      setLauncherSettings(saved);
      setSaveOutcome("saved");
      addLog("Launcher settings saved.");
      await refreshOptimizationStatus(installRoot);
    } catch (error) {
      addLog("Save settings failed: " + errorMessage(error));
      setSaveOutcome("failed");
    } finally { endOperation(); }
  };

  const playUnavailable = status === "ready" && (!launcherSettings || sessionTracking !== "ready");
  // Install, Update (an interrupted one is offered offline too) and Repair need the update
  // server (M-7).
  const needsServer = (status === "not_installed" || status === "needs_update" || status === "needs_repair") && offline;
  const disabled = operation !== null || sessionActive || playUnavailable || needsServer || installState === null || status === "updating" || status === "checking";
  const firstRun = installState !== null && status === "not_installed";
  const canChangeFolder = installState !== null && !installState.installedRelease && !installState.inProgress;
  const legacyRestoreOffered = installState?.legacyWorkshopPath ? legacyRestoreNeeded || legacyOptimized : false;
  const showDownloadSize = (status === "not_installed" || status === "needs_update") && packUpdate !== null && !offline && packUpdate.downloadBytes > 0;
  const closeSettings = () => { setShowSettings(false); settingsToggleRef.current?.focus(); };
  // Before the install state is known (or while it is re-read) the presentation is "checking".
  const stateLoading = installState === null && (!stateFailed || operation === "refresh");
  const mainLabel = installState === null && !sessionActive
    ? stateLoading ? MAIN_LABELS.checking : STATE_UNAVAILABLE_LABEL
    : MAIN_LABELS[status];
  const progressPanel = status === "updating" && isPackOperation(operation) && packRunning ? (
    <SyncProgressPanel progress={progressView.progress} etaSeconds={progressView.etaSeconds}
      title={PACK_OPERATION_TITLES[operation]} cancelling={cancelling} onCancel={handleCancel} />
  ) : null;
  return (
    <main className={"app-container" + (showSettings ? " app-container--settings-open" : "")}>
      <section className="main-panel" aria-labelledby="launcher-title">
        <h1 className="title" id="launcher-title">PZ 13th Pandemic</h1>
        <p className="message" aria-live="polite">{USER_MESSAGES[messageKey(status, installState, stateLoading, packUpdate, launcherSettings, sessionTracking)]}</p>
        {importNotice && !packRunning ? <p className="main-hint">{importNotice}</p> : null}
        {offline && status === "ready" ? <p className="main-warning">{OFFLINE_WARNING}</p> : null}
        {showDownloadSize ? <p className="main-hint">Download size: about {formatBytes(packUpdate.downloadBytes)}</p> : null}
        {/* At <=1200px the main panel is hidden while Settings is open, so Settings renders
            the alert instead: exactly one alert at a time. */}
        {lastError && !showSettings ? <p className="main-alert" role="alert">{lastError}</p> : null}
        {launcherUpdate ? (
          <LauncherUpdateBanner version={launcherUpdate.version} phase={launcherUpdatePhase}
            blockedReason={sessionActive ? LAUNCHER_UPDATE_BLOCKED_SESSION : isPackOperation(operation) || status === "updating" ? LAUNCHER_UPDATE_BLOCKED_PACK : null}
            busy={operation !== null}
            onUpdate={() => { void handleLauncherUpdate(); }}
            onLater={handleLauncherUpdateLater} />
        ) : null}
        {/* Waiting has no operation in flight and may last indefinitely, so the button is
            natively disabled rather than announced busy forever (FF-5). */}
        {/* Busy for every operation the main panel starts, so the button stays focusable and
            can take focus from a control that unmounts (I-2). */}
        <ActionButton ref={mainButtonRef} variant="primary" size="main"
          busy={operation === "play" || operation === "refresh" || isPackOperation(operation)}
          disabled={disabled} onClick={handleMainButton}>
          {mainLabel}
        </ActionButton>
        {/* While Settings is open the progress and Cancel render there instead: at <=1200px
            (the production window is 800px) the main panel is hidden behind it (FF-4). */}
        {progressPanel && !showSettings ? progressPanel : null}
        {firstRun ? (
          <FirstRunPanel
            installFolder={canChangeFolder ? pendingRoot ?? installState.installRoot ?? installState.defaultInstallRoot : null}
            legacyWorkshopPath={installState.legacyWorkshopPath}
            legacyRestoreNeeded={legacyRestoreOffered}
            disabled={operation !== null || sessionActive}
            choosingFolder={operation === "chooseFolder"}
            importing={operation === "import"}
            restoring={operation === "restoreLegacy"}
            onChangeFolder={() => { void handleChangeFolder(); }}
            onImport={() => { void handleImport(); }}
            onRestoreLegacy={() => { void handleRestoreLegacy(true); }}
          />
        ) : null}
        {showMainRefresh ? (
          <ActionButton aria-label="Refresh modpack status" busy={operation === "refresh"} disabled={operation !== null} onClick={handleMainRefresh}>Refresh</ActionButton>
        ) : null}
      </section>

      <div className="settings-toggle-wrapper">
        <button ref={settingsToggleRef}
          type="button"
          onClick={() => setShowSettings(value => !value)}
          className={"settings-toggle" + (showSettings ? " active" : "")}
          title={showSettings ? "Hide Settings & Console" : "Show Settings & Console"}
          aria-label={showSettings ? "Hide Settings & Console" : "Show Settings & Console"}
          aria-expanded={showSettings}
          aria-controls={showSettings ? SETTINGS_PANEL_ID : undefined}
        >
          <SettingsIcon aria-hidden="true" />
        </button>
      </div>

      {showSettings ? (
        <div id={SETTINGS_PANEL_ID} className="settings-panel-region">
          <SettingsPanel
            archivePath={packPath(installRoot, ARCHIVE_SUFFIX)}
            optimizationError={optimizationError}
            lastError={lastError}
            installRoot={installRoot}
            dataPath={packPath(installRoot, DATA_SUFFIX)}
            gamePath={gamePath}
            installedRelease={installState?.installedRelease ?? null}
            channelRelease={packUpdate?.channelRelease ?? null}
            offline={offline}
            verifyUnavailable={verifyUnavailable}
            onVerify={() => { void handleVerify(); }}
            legacyRestorePath={legacyRestoreOffered ? installState?.legacyWorkshopPath ?? null : null}
            onRestoreLegacy={() => { void handleRestoreLegacy(false); }}
            log={log}
            onApply={handleApply}
            onClose={closeSettings}
            onDeleteData={() => { void handleDelete("data"); }}
            onDeleteEverything={() => { void handleDelete("everything"); }}
            onOpenPath={path => { if (path) void invoke("open_path", { path }).catch(error => addLog("Open folder failed: " + errorMessage(error))); }}
            operation={operation}
            optimizationStatus={optimizationStatus}
            launcherSettings={launcherSettings}
            saveOutcome={saveOutcome}
            onSettingsChange={next => { void handleSettingsChange(next); }}
            onRefresh={() => { void runRefresh(); }}
            isPlaying={sessionActive}
            installRootConfigured={installRoot.length > 0}
            progress={progressPanel}
            closeButtonRef={settingsCloseRef}
          />
        </div>
      ) : null}
    </main>
  );
}

export default App;
