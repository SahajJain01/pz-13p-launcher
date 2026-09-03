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

type Status = "not_found" | "ready" | "playing";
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
  playing: "Game is running. Please wait until the session ends.",
};
const MAIN_LABELS: Record<Status, string> = {
  not_found: "Download",
  ready: "Play",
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
  const [log, setLog] = useState("");
  const [status, setStatus] = useState<Status>("not_found");
  const [operation, setOperation] = useState<NativeOperation>(null);
  const [optimizationStatus, setOptimizationStatus] = useState<OptimizationStatus | null>(null);
  const [optimizationError, setOptimizationError] = useState<string | null>(null);
  const operationInFlight = useRef<NativeOperation>(null);
  const [launcherSettings, setLauncherSettings] = useState<LauncherSettings | null>(null);
  const [saveOutcome, setSaveOutcome] = useState<"idle" | "saved" | "failed">("idle");
  const settingsToggleRef = useRef<HTMLButtonElement>(null);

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
      else { setOptimizationStatus(null); setOptimizationError(null); setLauncherSettings(null); }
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
        addLog("Game launch initiated (cachedir: " + (event.payload?.cachedir ?? "(unknown)") + ")");
      })));
      const endedRegistration = register(Promise.resolve().then(() => listen<{ cachedir?: string; found?: boolean }>("pz-session-ended", event => {
        const info = event.payload?.cachedir ?? "(unknown)";
        addLog(event.payload?.found === false
          ? "Game session ended (process not detected). Cachedir: " + info
          : "Game session ended. Cachedir: " + info);
        setStatus(previous => previous === "playing" ? "ready" : previous);
        if (operationInFlight.current === "play") endOperation();
      })));
      try {
        await Promise.all([launchedRegistration, endedRegistration]);
      } catch (error) {
        registrationFailed = true;
        cleanup();
        addLog("Failed to bind session listeners: " + errorMessage(error));
        setStatus(previous => previous === "playing" ? "ready" : previous);
        if (operationInFlight.current === "play") endOperation();
      }
    };
    void attach();
    return () => {
      disposed = true;
      cleanup();
    };
  }, [addLog, endOperation]);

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
    if (status !== "ready" || !launcherSettings || !beginOperation("play")) return;
    setStatus("playing");
    try {
      addLog("Launching with cachedir: " + (dataPath || "(auto)"));
      await invoke("play", { appid: APPID, workshopId: WORKSHOP_ID, workshopPath });
      addLog("Launch command sent. Waiting for Project Zomboid to exit...");
    } catch (error) {
      addLog("Play error: " + errorMessage(error));
      setStatus("ready");
      endOperation();
    }
  };

  const handleApply = async () => {
    if (status === "playing" || !launcherSettings?.allocationGb || !beginOperation("apply")) return;
    try {
      const result = await invoke<ApplyResult>("apply_optimizations", { workshopPath });
      if (result.already) addLog("Optimization already applied; no files changed.");
      else addLog("Optimization applied. Copied " + (result.copied ?? 0) + ", replaced " + (result.replaced ?? 0) + ".");
      await refreshOptimizationStatus(workshopPath);
    } catch (error) {
      addLog("Apply Optimization failed: " + errorMessage(error));
      await refreshOptimizationStatus(workshopPath);
    } finally {
      endOperation();
    }
  };

  const handleDelete = async (kind: "data" | "everything") => {
    const label = kind === "data" ? "Delete Data" : "Delete Everything";
    if (status === "playing" || !beginOperation(kind === "data" ? "deleteData" : "deleteEverything")) return;
    try {
      const command = kind === "data" ? "delete_data" : "delete_everything";
      const result = await invoke<DeleteResult>(command, { workshopPath });
      addLog(kind === "everything"
        ? label + " completed. Removed " + result.removed + " items. Optimization-owned Game files were restored automatically."
        : label + " completed. Removed " + result.removed + " items.");
      await refreshOptimizationStatus(workshopPath);
    } catch (error) {
      addLog(label + " failed: " + errorMessage(error));
    } finally {
      endOperation();
    }
  };

  const handleSettingsChange = async (next: LauncherSettings) => {
    if (status === "playing" || !beginOperation("saveSettings")) return;
    try {
      const saved = await invoke<LauncherSettings>("set_launcher_settings", { workshopPath, ...next });
      setLauncherSettings(saved);
      setSaveOutcome("saved");
      addLog("Launcher settings saved.");
      await refreshOptimizationStatus(workshopPath);
    } catch (error) {
      addLog("Save settings failed: " + errorMessage(error));
      setSaveOutcome("failed");
    } finally { endOperation(); }
  };

  const disabled = operation !== null || status === "playing" || (status === "ready" && !launcherSettings);
  return (
    <main className={"app-container" + (showSettings ? " app-container--settings-open" : "")}>
      <section className="main-panel" aria-labelledby="launcher-title">
        <h1 className="title" id="launcher-title">PZ 13th Pandemic</h1>
        <p className="message">{USER_MESSAGES[status]}</p>
        <ActionButton variant="primary" size="main" busy={operation === "play" || operation === "refresh"} disabled={disabled} onClick={handleMainButton}>
          {MAIN_LABELS[status]}
        </ActionButton>
        {status === "not_found" ? (
          <ActionButton busy={operation === "refresh"} disabled={operation !== null} onClick={runAutoDetect}>Refresh</ActionButton>
        ) : null}
      </section>

      {showSettings ? (
        <div id={SETTINGS_PANEL_ID} className="settings-panel-region">
          <SettingsPanel
            archivePath={workshopPath ? workshopPath + "\\mods\\13thPandemic\\Launcher.xml" : ""}
            optimizationError={optimizationError}
            dataPath={dataPath}
            gamePath={gamePath}
            log={log}
            onApply={handleApply}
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
          title={showSettings ? "Hide Settings & Console" : "Show Settings & Console"}
          aria-label={showSettings ? "Hide Settings & Console" : "Show Settings & Console"}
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
