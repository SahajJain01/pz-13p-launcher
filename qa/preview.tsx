// Development-only visual fixture. Never opens Steam, touches native files or the network.
// Query parameters pick the starting state so every launcher state can be shown in a browser:
//   ?state=first-run         no install folder yet (default); add &legacy for a Workshop copy
//   ?state=legacy-applied    first run whose import is refused until the old copy is restored
//   ?state=installed         configured folder, nothing installed yet
//   ?state=update            an update is available
//   ?state=updating          an update starts by itself and runs slowly (Cancel works)
//   ?state=interrupted       the last update did not finish
//   ?state=offline           installed, update server unreachable
//   ?state=rollback          published release older than the installed one (Play, no Update)
//   ?state=offline-first     no install yet and the update server is unreachable (Install disabled)
//   ?state=apply-refused     installed; the old Workshop copy is still optimized, so Apply is
//                            refused (E_WORKSHOP_OPTIMIZED) and Settings offers its restore
//   ?state=repair            Delete Data/Everything removed modpack files: Repair (verify_pack)
//   ?state=ready             installed and up to date
//   &missing                 no RAM presets in Launcher.xml
//   &fail=<command>          that command rejects (e.g. fail=sync_pack, fail=check_pack_update,
//                            fail=plugin:updater|check, fail=plugin:updater|install)
//   &launcher-update         a launcher update 0.5.0 is published (banner; Update now simulates
//                            the download and install, then reloads the page as the relaunch)
// Errors are rejected as native does: raw strings `[E_CODE] message` (src/native-errors.ts).
import React from "react";
import { createRoot } from "react-dom/client";
import { emit } from "@tauri-apps/api/event";
import { mockIPC } from "@tauri-apps/api/mocks";
import App from "../src/app";
import { nativeError } from "../src/native-errors";

if (!import.meta.env.DEV) throw new Error("QA fixture is development-only");
const params = new URLSearchParams(location.search);
const state = params.get("state") ?? "first-run";
const failing = params.get("fail");
const DEFAULT_ROOT = "C:\\Users\\Player\\AppData\\Local\\13thPandemic";
const LEGACY = "D:\\SteamLibrary\\steamapps\\workshop\\content\\108600\\3487726294";
const GAME = "D:\\SteamLibrary\\steamapps\\common\\ProjectZomboid";
const CHANNEL = state === "rollback" ? "r41" : "r43";
const firstRun = state === "first-run" || state === "legacy-applied" || state === "offline-first";
const unreachable = state === "offline" || state === "offline-first";

let settings = { useAgent: false, allocationGb: null as number | null };
let applied = false;
let legacyApplied = state === "legacy-applied" || state === "apply-refused";
let needsRepair = state === "repair";
let installRoot: string | null = firstRun ? null : DEFAULT_ROOT;
let installed: string | null = firstRun || state === "installed" ? null
  : ["update", "updating", "interrupted", "rollback"].includes(state) ? "r42" : CHANNEL;
let inProgress = state === "interrupted";
let cancelled = false;
const legacy = params.has("legacy") || state === "legacy-applied" || state === "apply-refused" ? LEGACY : null;
const available = params.has("missing") ? [] : [8, 12, 16, 20, 24, 28, 32, 36, 40];
const launcherUpdate = params.has("launcher-update");
const sleep = (ms: number) => new Promise(resolve => setTimeout(resolve, ms));
const installState = () => ({ installRoot, defaultInstallRoot: DEFAULT_ROOT, installedRelease: installed, inProgress, legacyWorkshopPath: legacy });
const progress = (phase: string, doneBytes: number, totalBytes: number, doneFiles: number, totalFiles: number) =>
  emit("pack-sync-progress", { phase, doneBytes, totalBytes, doneFiles, totalFiles });

// Emits pack-sync-progress like native: checking, scanning, downloading, installing, done.
async function simulateSync(totalBytes: number, totalFiles: number, stepMs: number) {
  cancelled = false;
  inProgress = true;
  await progress("checking", 0, 0, 0, 0);
  await sleep(stepMs);
  await progress("scanning", 0, 0, 0, totalFiles);
  await sleep(stepMs);
  for (let step = 0; step <= 20; step += 1) {
    if (cancelled) throw nativeError("E_CANCELLED", "Operation cancelled; no files were changed");
    await progress("downloading", Math.round(totalBytes * step / 20), totalBytes, Math.round(totalFiles * step / 20), totalFiles);
    await sleep(stepMs);
  }
  await progress("installing", totalBytes, totalBytes, totalFiles, totalFiles);
  await sleep(stepMs);
  await progress("done", totalBytes, totalBytes, totalFiles, totalFiles);
  installed = CHANNEL;
  inProgress = false;
  needsRepair = false;
  return { release: CHANNEL, downloadedBytes: totalBytes, files: totalFiles };
}

mockIPC(async (command, args) => {
  await sleep(180);
  if (command === failing) throw nativeError("E_INTERNAL", "QA fixture: " + command + " failed");
  switch (command) {
    case "get_install_state": return installState();
    case "choose_install_root": installRoot = (args as { path: string }).path; return installState();
    case "check_pack_update":
      if (unreachable) return { channelRelease: null, installedRelease: installed, upToDate: false, offline: true, downloadBytes: 0, channelOlder: false, needsRepair };
      return {
        channelRelease: CHANNEL, installedRelease: installed, upToDate: installed === CHANNEL && !inProgress, offline: false,
        downloadBytes: installed === CHANNEL || state === "rollback" ? 0 : installed ? 48_300_000 : 2_430_000_000, channelOlder: state === "rollback", needsRepair,
      };
    case "sync_pack": return simulateSync(installed ? 48_300_000 : 2_430_000_000, installed ? 37 : 18_204, state === "updating" ? 900 : 150);
    case "verify_pack": return simulateSync(1_200_000, 2, 120);
    case "cancel_sync": cancelled = true; return undefined;
    case "import_workshop": {
      if (legacyApplied) throw nativeError("E_WORKSHOP_OPTIMIZED", "The Steam Workshop copy still has optimizations applied to the game folder. Restore the original game files from the Workshop copy first, then import again.");
      for (let step = 0; step <= 10; step += 1) {
        await progress("import", step * 210_000_000, 2_100_000_000, step * 1_800, 18_000);
        await sleep(150);
      }
      return { copiedFiles: 18_000, copiedBytes: 2_100_000_000, skippedLinks: 2 };
    }
    case "resolve_game_root": return GAME;
    case "get_launcher_settings": return settings;
    case "set_launcher_settings": {
      const { useAgent, allocationGb } = args as typeof settings;
      settings = { useAgent, allocationGb };
      return settings;
    }
    case "get_optimization_status": {
      const onLegacy = (args as { workshopPath: string }).workshopPath === LEGACY;
      const owned = onLegacy ? legacyApplied : applied;
      return { state: owned ? "applied" : "not_applied", files: owned ? 125 : 0, destination_root: GAME, available_allocations: available };
    }
    case "apply_optimizations":
      if (legacyApplied) throw nativeError("E_WORKSHOP_OPTIMIZED", "The Steam Workshop copy still has optimizations applied to the game folder. Restore the original game files from the Workshop copy first, then apply again.");
      applied = true; return { already: false, applied: true, copied: 100, replaced: 25, source: "QA archive", dest: "QA game" };
    case "restore_optimizations": legacyApplied = false; return { restored: true, files: 125 };
    // Native BackendError::Cancelled, rejected as a raw coded string like Tauri does.
    case "delete_data": throw nativeError("E_CANCELLED", "Operation cancelled; no files were changed");
    // Native marks the install needsRepair after a successful delete.
    case "delete_everything": applied = false; if (installed) needsRepair = true; return { removed: 4 };
    case "play": throw new Error("QA fixture: game launch disabled");
    // tauri-plugin-updater / tauri-plugin-process (the JS API invokes these).
    case "plugin:updater|check":
      return launcherUpdate ? { rid: 1, currentVersion: "0.4.2", version: "0.5.0", rawJson: {} } : null;
    case "plugin:updater|download": {
      const channel = (args as { onEvent: { onmessage: (event: unknown) => void } }).onEvent;
      const total = 9_800_000;
      channel.onmessage({ event: "Started", data: { contentLength: total } });
      for (let step = 0; step < 10; step += 1) {
        await sleep(250);
        channel.onmessage({ event: "Progress", data: { chunkLength: total / 10 } });
      }
      channel.onmessage({ event: "Finished" });
      return 2;
    }
    case "prepare_self_update": return undefined;
    case "plugin:updater|install": await sleep(1200); return undefined;
    case "plugin:process|restart": location.reload(); return undefined;
    default: return undefined;
  }
}, { shouldMockEvents: true });

// "updating" starts the update by itself once the page has settled.
if (state === "updating") {
  setTimeout(() => {
    [...document.querySelectorAll("button")].find(element => element.textContent === "Update")?.click();
  }, 1500);
}
createRoot(document.getElementById("root")!).render(<React.StrictMode><App /></React.StrictMode>);
