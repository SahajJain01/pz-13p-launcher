import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { ActionButton } from "./components/ActionButton";
import { SettingsIcon } from "./components/SettingsIcon";
import {
  SettingsPanel,
  type NativeOperation,
  type OptimizationStatus,
  type LauncherSettings,
} from "./components/SettingsPanel";
import "./app.css";

// "waiting": native emitted pz-session-ended {found:false} but keeps the session lease
// (a late game start stays protected), so nothing may run until the real found:true end.
type Status = "not_found" | "ready" | "playing" | "waiting";
type DetectionResult = { readonly steam_root: string; readonly workshop_path: string };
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
type MessageKey = Status | "settings_unavailable" | "session_tracking_unavailable";

const USER_MESSAGES: Record<MessageKey, string> = {
  not_found: "Mod not found. Click Download to open the Steam Workshop page and subscribe. Once the mod finishes downloading in Steam, click Refresh.",
  ready: "Ready to play! Click Play to start Project Zomboid with the modpack and join the server.",
  playing: "Game is running. Please wait until the session ends.",
  waiting: "Project Zomboid was not detected yet. If it is still starting (for example, a Steam update), keep waiting: the launcher unlocks when the game exits. If the game will not start, fully exit Steam, then close and reopen the launcher to clear this.",
  settings_unavailable: "Launcher settings could not be loaded. Open Settings and Refresh.",
  session_tracking_unavailable: "Session tracking is unavailable, so Play is disabled. Close and reopen the launcher.",
};
const MAIN_LABELS: Record<Status, string> = {
  not_found: "Download",
  ready: "Play",
  playing: "Playing...",
  waiting: "Waiting for game...",
};
const APPID = "108600";
const WORKSHOP_ID = "3487726294";
const SETTINGS_PANEL_ID = "settings-panel";
// Display-only copies of the native pack layout (`PackRoot`); `open_path` canonicalizes.
const DATA_SUFFIX = "\\mods\\13thPandemic\\Zomboid";
const ARCHIVE_SUFFIX = "\\mods\\13thPandemic\\Launcher.xml";

// Pinned by the native BackendError::Cancelled Display test (src-tauri/src/error.rs).
const NATIVE_CANCELLED = "Operation cancelled; no files were changed";

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function packPath(workshopPath: string, suffix: string): string {
  return workshopPath ? workshopPath.replace(/[\\/]+$/, "") + suffix : "";
}

function messageKey(status: Status, launcherSettings: LauncherSettings | null, sessionTracking: SessionTracking): MessageKey {
  if (status !== "ready") return status;
  if (sessionTracking === "failed") return "session_tracking_unavailable";
  return launcherSettings ? "ready" : "settings_unavailable";
}

type SessionTracking = "pending" | "ready" | "failed";

function App() {
  const [showSettings, setShowSettings] = useState(false);
  const [workshopPath, setWorkshopPath] = useState("");
  const [dataPath, setDataPath] = useState("");
  const [gamePath, setGamePath] = useState("");
  const [log, setLog] = useState<readonly string[]>([]);
  const [lastError, setLastError] = useState<string | null>(null);
  const [sessionTracking, setSessionTracking] = useState<SessionTracking>("pending");
  const [status, setStatus] = useState<Status>("not_found");
  const [operation, setOperation] = useState<NativeOperation>(null);
  const [optimizationStatus, setOptimizationStatus] = useState<OptimizationStatus | null>(null);
  const [optimizationError, setOptimizationError] = useState<string | null>(null);
  const operationInFlight = useRef<NativeOperation>(null);
  const [launcherSettings, setLauncherSettings] = useState<LauncherSettings | null>(null);
  const [saveOutcome, setSaveOutcome] = useState<"idle" | "saved" | "failed">("idle");
  const settingsToggleRef = useRef<HTMLButtonElement>(null);
  const mainButtonRef = useRef<HTMLButtonElement>(null);
  // Set by the main-panel Refresh: once detection settles in ready, that Refresh button has
  // unmounted, so focus moves to the main button instead of falling to <body> (FF-3).
  const focusMainAfterRefresh = useRef(false);
  // Read by the session listener, which is bound once and must see current values (FF-2).
  const launcherSettingsRef = useRef<LauncherSettings | null>(null);
  const workshopPathRef = useRef("");
  useEffect(() => { launcherSettingsRef.current = launcherSettings; }, [launcherSettings]);
  useEffect(() => { workshopPathRef.current = workshopPath; }, [workshopPath]);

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

  const runAutoDetect = useCallback(async () => {
    if (!beginOperation("refresh")) return;
    setSaveOutcome("idle");
    try {
      const result = await invoke<DetectionResult>("auto_detect", { workshopId: WORKSHOP_ID });
      const nextDataPath = packPath(result.workshop_path, DATA_SUFFIX);
      setWorkshopPath(result.workshop_path);
      setDataPath(nextDataPath);
      setStatus(result.workshop_path ? "ready" : "not_found");
      addLog("Steam: " + result.steam_root);
      addLog("Workshop: " + (result.workshop_path || "(not found)"));
      if (nextDataPath) addLog("Cachedir: " + nextDataPath);
      try {
        setGamePath(await invoke<string>("resolve_game_root"));
      } catch (error) {
        setGamePath("");
        addLog("Game root resolution failed: " + errorMessage(error));
      }
      if (result.workshop_path) await refreshOptimizationStatus(result.workshop_path);
      else { setOptimizationStatus(null); setOptimizationError(null); setLauncherSettings(null); }
    } catch (error) {
      reportError("Auto-detect error: " + errorMessage(error));
    } finally {
      endOperation();
    }
  }, [addLog, reportError, refreshOptimizationStatus, beginOperation, endOperation]);

  useEffect(() => { void runAutoDetect(); }, [runAutoDetect]);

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
        const path = workshopPathRef.current;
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

  const handleMainButton = async () => {
    if (status === "not_found") {
      if (!beginOperation("openWorkshop")) return;
      try {
        await invoke("open_workshop", { workshopId: WORKSHOP_ID });
        addLog("Opened Workshop page in Steam. Subscribe to the mod, then click Refresh after download completes.");
      } catch (error) {
        reportError("Failed to open Workshop: " + errorMessage(error));
      } finally {
        endOperation();
      }
      return;
    }
    if (status !== "ready" || !launcherSettings || sessionTracking !== "ready" || !beginOperation("play")) return;
    setStatus("playing");
    try {
      addLog("Launching with cachedir: " + (dataPath || "(auto)"));
      await invoke("play", { appid: APPID, workshopId: WORKSHOP_ID, workshopPath });
      // pz-session-ended travels on its own channel and may beat this reply (FE-13).
      if (operationInFlight.current === "play") addLog("Launch command sent. Waiting for Project Zomboid to exit...");
    } catch (error) {
      reportError("Play error: " + errorMessage(error));
      setStatus("ready");
      endOperation();
    }
  };

  const sessionActive = status === "playing" || status === "waiting";

  const handleMainRefresh = () => {
    focusMainAfterRefresh.current = true;
    void runAutoDetect();
  };
  useEffect(() => {
    if (!focusMainAfterRefresh.current || operation !== null) return;
    focusMainAfterRefresh.current = false;
    if (status === "ready") mainButtonRef.current?.focus();
  }, [operation, status]);

  const handleApply = async () => {
    if (sessionActive || !launcherSettings?.allocationGb || !beginOperation("apply")) return;
    try {
      const result = await invoke<ApplyResult>("apply_optimizations", { workshopPath });
      if (result.already) addLog("Optimization already applied; no files changed.");
      else addLog("Optimization applied. Copied " + (result.copied ?? 0) + ", replaced " + (result.replaced ?? 0) + ".");
      await refreshOptimizationStatus(workshopPath);
    } catch (error) {
      reportError("Apply Optimization failed: " + errorMessage(error));
      await refreshOptimizationStatus(workshopPath);
    } finally {
      endOperation();
    }
  };

  const handleDelete = async (kind: "data" | "everything") => {
    const label = kind === "data" ? "Delete Data" : "Delete Everything";
    if (sessionActive || !beginOperation(kind === "data" ? "deleteData" : "deleteEverything")) return;
    try {
      const command = kind === "data" ? "delete_data" : "delete_everything";
      const result = await invoke<DeleteResult>(command, { workshopPath });
      addLog(kind === "everything"
        ? label + " completed. Removed " + result.removed + " items. Optimization-owned Game files were restored automatically."
        : label + " completed. Removed " + result.removed + " items.");
      await refreshOptimizationStatus(workshopPath);
    } catch (error) {
      // Native cancellation is a deliberate no-op: log it, never alert.
      if (errorMessage(error) === NATIVE_CANCELLED) addLog(label + " cancelled; no files were changed.");
      else reportError(label + " failed: " + errorMessage(error));
      // A failure may follow partial mutation (FE-6); cancellation mutates nothing, so the
      // refresh is harmless there. Still inside the operation lock.
      await refreshOptimizationStatus(workshopPath);
    } finally {
      endOperation();
    }
  };

  const handleSettingsChange = async (next: LauncherSettings) => {
    if (sessionActive || !beginOperation("saveSettings")) return;
    try {
      // Explicit fields only: never forward extra keys from a native-sourced object (FE-9).
      const saved = await invoke<LauncherSettings>("set_launcher_settings", { workshopPath, useAgent: next.useAgent, allocationGb: next.allocationGb });
      setLauncherSettings(saved);
      setSaveOutcome("saved");
      addLog("Launcher settings saved.");
      await refreshOptimizationStatus(workshopPath);
    } catch (error) {
      addLog("Save settings failed: " + errorMessage(error));
      setSaveOutcome("failed");
    } finally { endOperation(); }
  };

  const playUnavailable = status === "ready" && (!launcherSettings || sessionTracking !== "ready");
  const disabled = operation !== null || sessionActive || playUnavailable;
  const closeSettings = () => { setShowSettings(false); settingsToggleRef.current?.focus(); };
  return (
    <main className={"app-container" + (showSettings ? " app-container--settings-open" : "")}>
      <section className="main-panel" aria-labelledby="launcher-title">
        <h1 className="title" id="launcher-title">PZ 13th Pandemic</h1>
        <p className="message" aria-live="polite">{USER_MESSAGES[messageKey(status, launcherSettings, sessionTracking)]}</p>
        {/* At <=1200px the main panel is hidden while Settings is open, so Settings renders
            the alert instead: exactly one alert at a time. */}
        {lastError && !showSettings ? <p className="main-alert" role="alert">{lastError}</p> : null}
        {/* Waiting has no operation in flight and may last indefinitely, so the button is
            natively disabled rather than announced busy forever (FF-5). */}
        <ActionButton ref={mainButtonRef} variant="primary" size="main"
          busy={operation === "play" || operation === "refresh" || operation === "openWorkshop"}
          disabled={disabled} onClick={handleMainButton}>
          {MAIN_LABELS[status]}
        </ActionButton>
        {status === "not_found" ? (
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
            archivePath={packPath(workshopPath, ARCHIVE_SUFFIX)}
            optimizationError={optimizationError}
            lastError={lastError}
            dataPath={dataPath}
            gamePath={gamePath}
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
            onRefresh={() => { void runAutoDetect(); }}
            isPlaying={sessionActive}
            workshopDetected={workshopPath.length > 0}
          />
        </div>
      ) : null}
    </main>
  );
}

export default App;
