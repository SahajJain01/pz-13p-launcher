import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";
import { ActionButton } from "./components/ActionButton";
import { FirstRunPanel } from "./components/FirstRunPanel";
import { SettingsIcon } from "./components/SettingsIcon";
import {
  SettingsPanel,
  type NativeOperation,
  type OptimizationStatus,
  type LauncherSettings,
} from "./components/SettingsPanel";
import { SyncProgressPanel, formatBytes, type SyncProgress } from "./components/SyncProgressPanel";
import "./app.css";

// "waiting": native emitted pz-session-ended {found:false} but keeps the session lease
// (a late game start stays protected), so nothing may run until the real found:true end.
// "updating": an install, import, update or verify is running in this window.
type Status = "not_installed" | "needs_update" | "updating" | "ready" | "playing" | "waiting";
// Mirrors native `InstallState` / `PackUpdate` / `SyncResult` / `ImportResult` (src-tauri/src/install/).
type InstallState = {
  readonly installRoot: string | null;
  readonly defaultInstallRoot: string;
  readonly installedRelease: string | null;
  /** An update started and did not finish (not "a sync is running now"). */
  readonly inProgress: boolean;
  readonly legacyWorkshopPath: string | null;
};
type PackUpdate = {
  readonly channelRelease: string | null;
  readonly installedRelease: string | null;
  readonly upToDate: boolean;
  readonly offline: boolean;
  readonly downloadBytes: number;
  /** The published release is older than the installed one (a rollback): Play, no Update. Optional until the native fix lands. */
  readonly channelOlder?: boolean;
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
  | Exclude<Status, "not_installed" | "needs_update">
  | "checking"
  | "state_unavailable"
  | "first_run"
  | "not_installed"
  | "not_installed_offline"
  | "install_interrupted"
  | "needs_update"
  | "update_interrupted"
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
  updating: "Working on the modpack. Cancel keeps the files downloaded so far for next time.",
  ready: "Ready to play! Click Play to start Project Zomboid with the modpack and join the server.",
  playing: "Game is running. Please wait until the session ends.",
  waiting: "Project Zomboid was not detected yet. If it is still starting (for example, a Steam update), keep waiting: the launcher unlocks when the game exits. If the game will not start, fully exit Steam, then close and reopen the launcher to clear this.",
  settings_unavailable: "Launcher settings could not be loaded. Open Settings and Refresh.",
  session_tracking_unavailable: "Session tracking is unavailable, so Play is disabled. Close and reopen the launcher.",
};
const MAIN_LABELS: Record<Status, string> = {
  not_installed: "Install",
  needs_update: "Update",
  updating: "Updating...",
  ready: "Play",
  playing: "Playing...",
  waiting: "Waiting for game...",
};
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

// Pinned by the native BackendError::Cancelled Display test (src-tauri/src/error.rs).
const NATIVE_CANCELLED = "Operation cancelled; no files were changed";
// Pinned to src-tauri/src/install/import.rs IMPORT_CANCELLED / OPTIMIZATION_APPLIED.
const IMPORT_CANCELLED = "Import cancelled. Files copied so far stay in the install folder and are reused by the next import or install.";
const IMPORT_OPTIMIZATION_APPLIED = "The Steam Workshop copy still has optimizations applied to the game folder. Restore the original game files from the Workshop copy first, then import again.";

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function isCancellation(message: string): boolean {
  return message === NATIVE_CANCELLED || message === IMPORT_CANCELLED;
}

function isPackOperation(operation: NativeOperation): operation is PackOperation {
  return operation === "install" || operation === "import" || operation === "update" || operation === "verify";
}

function packPath(root: string, suffix: string): string {
  return root ? root.replace(/[\\/]+$/, "") + suffix : "";
}

function packStatus(state: InstallState, update: PackUpdate | null): Status {
  if (!state.installRoot || !state.installedRelease) return "not_installed";
  if (state.inProgress) return "needs_update";
  // Offline keeps the last complete install playable; a failed check (update === null) is
  // reported as an error and Play stays the native decision.
  if (update && !update.offline && !update.upToDate && update.channelOlder !== true) return "needs_update";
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
      return installState.inProgress ? "update_interrupted" : "needs_update";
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
  const [legacyRestoreNeeded, setLegacyRestoreNeeded] = useState(false);
  const [progressView, setProgressView] = useState<ProgressView>(NO_PROGRESS);
  const [cancelling, setCancelling] = useState(false);
  const [gamePath, setGamePath] = useState("");
  const [log, setLog] = useState<readonly string[]>([]);
  const [lastError, setLastError] = useState<string | null>(null);
  const [sessionTracking, setSessionTracking] = useState<SessionTracking>("pending");
  const [status, setStatus] = useState<Status>("not_installed");
  const [operation, setOperation] = useState<NativeOperation>(null);
  const [optimizationStatus, setOptimizationStatus] = useState<OptimizationStatus | null>(null);
  const [optimizationError, setOptimizationError] = useState<string | null>(null);
  const operationInFlight = useRef<NativeOperation>(null);
  const cancelRequested = useRef(false);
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
      reportError("Could not read the modpack install: " + errorMessage(error));
      return;
    }
    setInstallState(state);
    setPendingRoot(previous => previous ?? state.defaultInstallRoot);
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
    setPackUpdate(update);
    setStatus(previous => previous === "playing" || previous === "waiting" ? previous : packStatus(state, update));
    if (state.installRoot) await refreshOptimizationStatus(state.installRoot);
    else { setOptimizationStatus(null); setOptimizationError(null); setLauncherSettings(null); }
  }, [addLog, reportError, refreshOptimizationStatus]);

  const runRefresh = useCallback(async () => {
    if (!beginOperation("refresh")) return;
    setSaveOutcome("idle");
    try {
      await reload();
    } finally {
      endOperation();
    }
  }, [beginOperation, endOperation, reload]);

  useEffect(() => { void runRefresh(); }, [runRefresh]);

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
      if (!progress || !isPackOperation(operationInFlight.current)) return;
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
  const runPackTask = async (kind: PackOperation, task: () => Promise<void>) => {
    if (sessionActive || !beginOperation(kind)) return;
    cancelRequested.current = false;
    etaBase.current = null;
    setCancelling(false);
    setProgressView(NO_PROGRESS);
    const label = PACK_OPERATION_LABELS[kind];
    try {
      await task();
    } catch (error) {
      const message = errorMessage(error);
      // Cancellation is a deliberate choice: log it, never alert.
      if (cancelRequested.current || isCancellation(message)) addLog(label + " cancelled. " + message);
      else {
        reportError(label + " failed: " + message);
        if (message === IMPORT_OPTIMIZATION_APPLIED) setLegacyRestoreNeeded(true);
      }
    } finally {
      cancelRequested.current = false;
      etaBase.current = null;
      setCancelling(false);
      setProgressView(NO_PROGRESS);
      await reload();
      endOperation();
    }
  };

  // Stores the chosen folder on first run; native validates it (refusals become the error).
  const ensureInstallRoot = async () => {
    if (installState?.installRoot) return;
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

  const handleVerify = () => runPackTask("verify", async () => {
    setStatus("updating");
    logSync("Verified", await invoke<SyncResult>("verify_pack"));
  });

  const handleImport = () => runPackTask("import", async () => {
    await ensureInstallRoot();
    setStatus("updating");
    const imported = await invoke<ImportResult>("import_workshop");
    addLog("Imported " + imported.copiedFiles + " files (" + formatBytes(imported.copiedBytes) + ") from the Steam Workshop copy.");
    if ((imported.skippedLinks ?? 0) > 0) addLog("Skipped " + imported.skippedLinks + " linked files or folders (symlinks or junctions) in the Workshop copy; they were not copied.");
    logSync("Installed", await invoke<SyncResult>("sync_pack"));
    addLog("The modpack now runs from the install folder. You can unsubscribe from the Steam Workshop item.");
  });

  const handleCancel = () => {
    if (!isPackOperation(operationInFlight.current) || cancelRequested.current) return;
    cancelRequested.current = true;
    setCancelling(true);
    addLog("Cancelling…");
    invoke("cancel_sync").catch(error => addLog("Cancel failed: " + errorMessage(error)));
  };

  const handleChangeFolder = async () => {
    if (installState?.installRoot || !beginOperation("chooseFolder")) return;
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
  const handleRestoreLegacy = async () => {
    const legacy = installState?.legacyWorkshopPath;
    if (!legacy || sessionActive || !beginOperation("restoreLegacy")) return;
    let restored = false;
    try {
      const result = await invoke<RestoreResult>("restore_optimizations", { workshopPath: legacy });
      addLog("Restored the original game files from the old Steam Workshop copy (" + result.files + " files). Importing again.");
      setLegacyRestoreNeeded(false);
      restored = true;
    } catch (error) {
      if (errorMessage(error) === NATIVE_CANCELLED) addLog("Restore original game files cancelled; no files were changed.");
      else reportError("Restore original game files failed: " + errorMessage(error));
    } finally {
      endOperation();
    }
    if (restored) await handleImport();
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
      // Native refuses Play when the install is behind or incomplete: re-check so the main
      // button offers Update instead of a Play that keeps failing.
      await reload();
      endOperation();
    }
  };

  const handleMainButton = () => {
    if (status === "not_installed") void handleInstall();
    else if (status === "needs_update") void handleUpdate();
    else if (status === "ready") void handlePlay();
  };

  const offline = packUpdate?.offline === true;
  const showMainRefresh = !sessionActive && status !== "updating" && (installState === null || status !== "ready" || offline);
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
      reportError("Apply Optimization failed: " + errorMessage(error));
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
      addLog("Run Verify files to restore modpack files from the update server.");
      await refreshOptimizationStatus(installRoot);
    } catch (error) {
      // Native cancellation is a deliberate no-op: log it, never alert.
      if (errorMessage(error) === NATIVE_CANCELLED) addLog(label + " cancelled; no files were changed.");
      else reportError(label + " failed: " + errorMessage(error));
      // A failure may follow partial mutation (FE-6); cancellation mutates nothing, so the
      // refresh is harmless there. Still inside the operation lock.
      await refreshOptimizationStatus(installRoot);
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
  const disabled = operation !== null || sessionActive || playUnavailable || installState === null || status === "updating";
  const firstRun = installState !== null && status === "not_installed";
  const showDownloadSize = (status === "not_installed" || status === "needs_update") && packUpdate !== null && !offline && packUpdate.downloadBytes > 0;
  const closeSettings = () => { setShowSettings(false); settingsToggleRef.current?.focus(); };
  return (
    <main className={"app-container" + (showSettings ? " app-container--settings-open" : "")}>
      <section className="main-panel" aria-labelledby="launcher-title">
        <h1 className="title" id="launcher-title">PZ 13th Pandemic</h1>
        <p className="message" aria-live="polite">{USER_MESSAGES[messageKey(status, installState, operation === "refresh", packUpdate, launcherSettings, sessionTracking)]}</p>
        {offline && status === "ready" ? <p className="main-warning">{OFFLINE_WARNING}</p> : null}
        {showDownloadSize ? <p className="main-hint">Download size: about {formatBytes(packUpdate.downloadBytes)}</p> : null}
        {/* At <=1200px the main panel is hidden while Settings is open, so Settings renders
            the alert instead: exactly one alert at a time. */}
        {lastError && !showSettings ? <p className="main-alert" role="alert">{lastError}</p> : null}
        {/* Waiting has no operation in flight and may last indefinitely, so the button is
            natively disabled rather than announced busy forever (FF-5). */}
        <ActionButton ref={mainButtonRef} variant="primary" size="main"
          busy={operation === "play" || operation === "refresh" || operation === "install" || operation === "update"}
          disabled={disabled} onClick={handleMainButton}>
          {MAIN_LABELS[status]}
        </ActionButton>
        {status === "updating" && isPackOperation(operation) ? (
          <SyncProgressPanel progress={progressView.progress} etaSeconds={progressView.etaSeconds}
            title={PACK_OPERATION_TITLES[operation]} cancelling={cancelling} onCancel={handleCancel} />
        ) : null}
        {firstRun ? (
          <FirstRunPanel
            installFolder={installState.installRoot ? null : pendingRoot ?? installState.defaultInstallRoot}
            legacyWorkshopPath={installState.legacyWorkshopPath}
            legacyRestoreNeeded={legacyRestoreNeeded}
            disabled={operation !== null || sessionActive}
            choosingFolder={operation === "chooseFolder"}
            importing={operation === "import"}
            restoring={operation === "restoreLegacy"}
            onChangeFolder={() => { void handleChangeFolder(); }}
            onImport={() => { void handleImport(); }}
            onRestoreLegacy={() => { void handleRestoreLegacy(); }}
          />
        ) : null}
        {showMainRefresh ? (
          <ActionButton busy={operation === "refresh"} disabled={operation !== null} onClick={handleMainRefresh}>Refresh</ActionButton>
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
            onVerify={() => { void handleVerify(); }}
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
          />
        </div>
      ) : null}
    </main>
  );
}

export default App;
