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
//   ?state=ready             installed and up to date
//   &missing                 no RAM presets in Launcher.xml
//   &fail=<command>          that command rejects (e.g. fail=sync_pack, fail=check_pack_update)
import React from "react";
import { createRoot } from "react-dom/client";
import { emit } from "@tauri-apps/api/event";
import { mockIPC } from "@tauri-apps/api/mocks";
import App from "../src/app";

if (!import.meta.env.DEV) throw new Error("QA fixture is development-only");
const params = new URLSearchParams(location.search);
const state = params.get("state") ?? "first-run";
const failing = params.get("fail");
const DEFAULT_ROOT = "C:\\Users\\Player\\AppData\\Local\\13thPandemic";
const LEGACY = "D:\\SteamLibrary\\steamapps\\workshop\\content\\108600\\3487726294";
const GAME = "D:\\SteamLibrary\\steamapps\\common\\ProjectZomboid";
const CHANNEL = state === "rollback" ? "r41" : "r43";
const firstRun = state === "first-run" || state === "legacy-applied";

let settings = { useAgent: false, allocationGb: null as number | null };
let applied = false;
let legacyApplied = state === "legacy-applied";
let installRoot: string | null = firstRun ? null : DEFAULT_ROOT;
let installed: string | null = firstRun || state === "installed" ? null
  : ["update", "updating", "interrupted", "rollback"].includes(state) ? "r42" : CHANNEL;
let inProgress = state === "interrupted";
let cancelled = false;
const legacy = params.has("legacy") || state === "legacy-applied" ? LEGACY : null;
const available = params.has("missing") ? [] : [8, 12, 16, 20, 24, 28, 32, 36, 40];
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
    if (cancelled) throw "Operation cancelled; no files were changed";
    await progress("downloading", Math.round(totalBytes * step / 20), totalBytes, Math.round(totalFiles * step / 20), totalFiles);
    await sleep(stepMs);
  }
  await progress("installing", totalBytes, totalBytes, totalFiles, totalFiles);
  await sleep(stepMs);
  await progress("done", totalBytes, totalBytes, totalFiles, totalFiles);
  installed = CHANNEL;
  inProgress = false;
  return { release: CHANNEL, downloadedBytes: totalBytes, files: totalFiles };
}

mockIPC(async (command, args) => {
  await sleep(180);
  if (command === failing) throw "QA fixture: " + command + " failed";
  switch (command) {
    case "get_install_state": return installState();
    case "choose_install_root": installRoot = (args as { path: string }).path; return installState();
    case "check_pack_update":
      if (state === "offline") return { channelRelease: null, installedRelease: installed, upToDate: false, offline: true, downloadBytes: 0, channelOlder: false };
      return {
        channelRelease: CHANNEL, installedRelease: installed, upToDate: installed === CHANNEL && !inProgress, offline: false,
        downloadBytes: installed === CHANNEL || state === "rollback" ? 0 : installed ? 48_300_000 : 2_430_000_000, channelOlder: state === "rollback",
      };
    case "sync_pack": return simulateSync(installed ? 48_300_000 : 2_430_000_000, installed ? 37 : 18_204, state === "updating" ? 900 : 150);
    case "verify_pack": return simulateSync(1_200_000, 2, 120);
    case "cancel_sync": cancelled = true; return undefined;
    case "import_workshop": {
      if (legacyApplied) throw "The Steam Workshop copy still has optimizations applied to the game folder. Restore the original game files from the Workshop copy first, then import again.";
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
    case "get_optimization_status": return { state: applied ? "applied" : "not_applied", files: applied ? 125 : 0, destination_root: GAME, available_allocations: available };
    case "apply_optimizations": applied = true; return { already: false, applied: true, copied: 100, replaced: 25, source: "QA archive", dest: "QA game" };
    case "restore_optimizations": legacyApplied = false; return { restored: true, files: 125 };
    // Exact native BackendError::Cancelled text, rejected as a raw string like Tauri does.
    case "delete_data": throw "Operation cancelled; no files were changed";
    case "delete_everything": applied = false; return { removed: 4 };
    case "play": throw new Error("QA fixture: game launch disabled");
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
