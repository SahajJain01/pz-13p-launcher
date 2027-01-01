import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { ActionButton } from "./components/ActionButton";
import { SettingsIcon } from "./components/SettingsIcon";
import {
  SettingsPanel,
  type LauncherSettings,
  type NativeOperation,
  type OptimizationStatus,
} from "./components/SettingsPanel";
import "./app.css";

type Status = "not_found" | "ready" | "starting" | "timeout" | "playing";
type DetectionResult = { readonly steam_root: string; readonly workshop_path: string };
type ApplyResult = {
  readonly already?: boolean;
  readonly copied?: number;
  readonly replaced?: number;
  readonly source: string;
  readonly dest: string;
};
type DeleteResult = { readonly removed: number };

const USER_MESSAGES: Record<Status, string> = {
  not_found: "Mod not found. Click Download to open the Steam Workshop page and subscribe. Once the mod finishes downloading in Steam, click Refresh.",
  ready: "Ready to play! Click Play to start Project Zomboid with the modpack and join the server.",
  timeout: "No new ProjectZomboid64.exe was detected after 120 seconds. Check Steam and pzopt-launch.cmd. Fully exit Steam first, then ensure no game is running and no launch is pending before closing the launcher and reopening it to retry.",
  starting: "Starting Project Zomboid…",
  playing: "Game is running. Please wait until the session ends.",
};
const MAIN_LABELS: Record<Status, string> = {
  not_found: "Download",
  ready: "Play",
  starting: "Starting…",
  timeout: "Launch timed out",
  playing: "Playing...",
};
const APPID = "108600";
const WORKSHOP_ID = "3487726294";
const SETTINGS_PANEL_ID = "settings-panel";

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function App() {
  const [showSettings, setShowSettings] = useState(false);
  const [workshopPath, setWorkshopPath] = useState("");
  const [dataPath, setDataPath] = useState("");
  const [gamePath, setGamePath] = useState("");
  const [monitor, setMonitor] = useState<"pending" | "ready" | "failed">("pending");
  const [playError, setPlayError] = useState("");
  const [log, setLog] = useState("");
  const [status, setStatus] = useState<Status>("not_found");
  const [operation, setOperation] = useState<NativeOperation>(null);
  const [optimizationStatus, setOptimizationStatus] = useState<OptimizationStatus | null>(null);
  const [optimizationError, setOptimizationError] = useState<string | null>(null);
  const [launcherSettings, setLauncherSettings] = useState<LauncherSettings | null>(null);
  const [saveOutcome, setSaveOutcome] = useState<"idle" | "saved" | "failed">("idle");
  // A session event supersedes any outstanding response from the play command.
  const pendingPlay = useRef<symbol | null>(null);
  const operationInFlight = useRef<NativeOperation>(null);
  const settingsToggleRef = useRef<HTMLButtonElement>(null);
  const settingsPanelRef = useRef<HTMLDivElement>(null);
  const closeSettingsAutomatically = useCallback(() => {
    if (settingsPanelRef.current?.contains(document.activeElement)) settingsToggleRef.current?.focus();
    setShowSettings(false);
  }, []);

  const beginOperation = useCallback((next: Exclude<NativeOperation, null>) => {
    if (operationInFlight.current !== null) return false;
    operationInFlight.current = next;
    setOperation(next);
    return true;
  }, []);
  const endOperation = useCallback(() => { operationInFlight.current = null; setOperation(null); }, []);

  const addLog = useCallback((entry: string) => {
    setLog(previous => previous + "[" + new Date().toLocaleTimeString() + "] " + entry + "\n");
  }, []);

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
    setPlayError("");
    setSaveOutcome("idle");
    try {
      const result = await invoke<DetectionResult>("auto_detect", { workshopId: WORKSHOP_ID });
      const nextDataPath = result.workshop_path
        ? result.workshop_path + "\\mods\\13thPandemic\\Zomboid"
        : "";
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
      else {
        setOptimizationStatus(null);
        setOptimizationError(null);
        setLauncherSettings(null);
      }
    } catch (error) {
      addLog("Auto-detect error: " + errorMessage(error));
    } finally {
      endOperation();
    }
  }, [addLog, refreshOptimizationStatus, beginOperation, endOperation]);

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
      const launchedRegistration = register(Promise.resolve().then(() => listen<{ cachedir?: string }>("pz-session-launched", event => {
        if (disposed || operationInFlight.current !== "play") return;
        pendingPlay.current = null;
        setStatus("playing");
        addLog("Game detected (cachedir: " + (event.payload?.cachedir ?? "(unknown)") + ")");
      })));
      const endedRegistration = register(Promise.resolve().then(() => listen<{ cachedir?: string; found?: boolean }>("pz-session-ended", event => {
        if (disposed || operationInFlight.current !== "play") return;
        if (typeof event.payload?.found !== "boolean") return;
        pendingPlay.current = null;
        const info = event.payload?.cachedir ?? "(unknown)";
        if (event.payload?.found === false) {
          // Steam may still start the game. Keep the play lease until a real exit.
          setStatus("timeout");
          closeSettingsAutomatically();
          addLog(USER_MESSAGES.timeout + " Cachedir: " + info);
          return;
        }
        addLog("Game session ended. Cachedir: " + info);
        setStatus("ready");
        endOperation();
      })));
      try {
        await Promise.all([launchedRegistration, endedRegistration]);
        if (!disposed) setMonitor("ready");
      } catch (error) {
        registrationFailed = true;
        cleanup();
        if (disposed) return;
        addLog("Failed to bind session listeners: " + errorMessage(error));
        setMonitor("failed");
      }
    };
    void attach();
    return () => {
      disposed = true;
      cleanup();
    };
  }, [addLog, endOperation, closeSettingsAutomatically]);

  const handleMainButton = async () => {
    if (status === "not_found") {
      if (!beginOperation("refresh")) return;
      try {
        await invoke("open_workshop", { workshopId: WORKSHOP_ID });
        addLog("Opened Workshop page in Steam. Subscribe to the mod, then click Refresh after download completes.");
      } catch (error) {
        addLog("Failed to open Workshop: " + errorMessage(error));
      } finally {
        endOperation();
      }
      return;
    }
    if (status !== "ready" || monitor !== "ready" || !beginOperation("play")) return;
    setPlayError("");
    const attempt = Symbol();
    pendingPlay.current = attempt;
    setStatus("starting");
    try {
      addLog("Launching with cachedir: " + (dataPath || "(auto)"));
      await invoke("play", { appid: APPID, workshopId: WORKSHOP_ID, workshopPath });
      if (pendingPlay.current === attempt) addLog("Launch command sent.");
    } catch (error) {
      if (pendingPlay.current !== attempt) return;
      pendingPlay.current = null;
      const message = "Play error: " + errorMessage(error) + ". Check Steam and pzopt-launch.cmd, then try again.";
      addLog(message);
      closeSettingsAutomatically();
      setPlayError(message);
      setStatus("ready");
      endOperation();
    }
  };

  const handleApply = async () => {
    if (status !== "ready" || !launcherSettings?.allocationGb || !beginOperation("apply")) return;
    try {
      const result = await invoke<ApplyResult>("apply_optimizations", { workshopPath });
      if (result?.already) addLog("Optimization already applied; no files changed.");
      else addLog("Optimization applied. Copied " + (result?.copied ?? 0) + ", replaced " + (result?.replaced ?? 0) + ".");
      await refreshOptimizationStatus(workshopPath);
    } catch (error) {
      addLog("Apply Optimization failed: " + errorMessage(error));
      await refreshOptimizationStatus(workshopPath);
    } finally {
      endOperation();
    }
  };

  const handleSettingsChange = async (next: LauncherSettings) => {
    if (status !== "ready" || !beginOperation("saveSettings")) return;
    try {
      const saved = await invoke<LauncherSettings>("set_launcher_settings", {
        workshopPath,
        useAgent: false,
        allocationGb: next.allocationGb,
      });
      setLauncherSettings(saved);
      setSaveOutcome("saved");
      addLog("Launcher settings saved.");
      await refreshOptimizationStatus(workshopPath);
    } catch (error) {
      addLog("Save settings failed: " + errorMessage(error));
      setSaveOutcome("failed");
    } finally {
      endOperation();
    }
  };

  const handleDelete = async (kind: "data" | "everything") => {
    const label = kind === "data" ? "Delete Data" : "Delete Everything";
    if (status !== "ready" || !beginOperation(kind === "data" ? "deleteData" : "deleteEverything")) return;
    try {
      const command = kind === "data" ? "delete_data" : "delete_everything";
      const result = await invoke<DeleteResult>(command, { workshopPath });
      addLog(label + " completed. Removed " + result.removed + " items.");
      await refreshOptimizationStatus(workshopPath);
    } catch (error) {
      addLog(label + " failed: " + errorMessage(error));
    } finally {
      endOperation();
    }
  };

  const disabled = operation !== null || (status === "ready" && monitor !== "ready");
  const alert = monitor === "failed" && status === "ready"
    ? "Cannot monitor Project Zomboid. Restart the launcher before playing."
    : playError || (status === "timeout" ? USER_MESSAGES.timeout : "");
  return (
    <main className={"app-container" + (showSettings ? " app-container--settings-open" : "")}>
      <section className="main-panel" aria-labelledby="launcher-title">
        <h1 className="title" id="launcher-title">PZ 13th Pandemic</h1>
        {!showSettings && <p className="message" role={alert ? "alert" : "status"}>
          {alert || USER_MESSAGES[status]}
        </p>}
        <ActionButton variant="primary" size="main" busy={status === "starting" || status === "playing" || operation === "refresh"} disabled={disabled} onClick={handleMainButton}>
          {MAIN_LABELS[status]}
        </ActionButton>
        {status === "not_found" ? (
          <ActionButton busy={operation === "refresh"} disabled={operation !== null} onClick={runAutoDetect}>Refresh</ActionButton>
        ) : null}
      </section>

      {showSettings ? (
        <div ref={settingsPanelRef} id={SETTINGS_PANEL_ID} className="settings-panel-region">
          <SettingsPanel
            archivePath={workshopPath ? workshopPath + "\\mods\\13thPandemic\\Launcher.xml" : ""}
            optimizationError={optimizationError}
            dataPath={dataPath}
            gamePath={gamePath}
            log={log}
            sessionMessage={alert || USER_MESSAGES[status]}
            sessionAlert={Boolean(alert)}
            onApply={() => { void handleApply(); }}
            onClose={() => { setShowSettings(false); settingsToggleRef.current?.focus(); }}
            onDeleteData={() => { void handleDelete("data"); }}
            onDeleteEverything={() => { void handleDelete("everything"); }}
            onOpenPath={path => { if (path) void invoke("open_path", { path }).catch(error => addLog("Open folder failed: " + errorMessage(error))); }}
            operation={operation}
            optimizationStatus={optimizationStatus}
            launcherSettings={launcherSettings}
            saveOutcome={saveOutcome}
            onSettingsChange={next => { void handleSettingsChange(next); }}
            onRefresh={() => { void runAutoDetect(); }}
            isPlaying={status === "playing"}
            workshopDetected={workshopPath.length > 0}
          />
        </div>
      ) : null}

      <div className="settings-toggle-wrapper">
        <button ref={settingsToggleRef}
          type="button"
          onClick={() => setShowSettings(value => !value)}
          className={"settings-toggle" + (showSettings ? " active" : "")}
          title={showSettings ? "Hide Maintenance & Console" : "Show Maintenance & Console"}
          aria-label={showSettings ? "Hide Maintenance & Console" : "Show Maintenance & Console"}
          aria-pressed={showSettings}
          aria-expanded={showSettings}
          aria-controls={SETTINGS_PANEL_ID}
        >
          <SettingsIcon aria-hidden="true" />
        </button>
      </div>
    </main>
  );
}

export default App;
