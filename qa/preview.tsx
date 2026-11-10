// Development-only visual fixture. Never opens Steam or touches native files.
import React from "react";
import { createRoot } from "react-dom/client";
import { mockIPC } from "@tauri-apps/api/mocks";
import App from "../src/app";

if (!import.meta.env.DEV) throw new Error("QA fixture is development-only");
let settings = { useAgent: false, allocationGb: null as number | null };
let applied = false;
const available = new URLSearchParams(location.search).has("missing") ? [] : [8, 12, 16, 20, 24, 28, 32, 36, 40];
mockIPC(async (command, args) => {
  await new Promise(resolve => setTimeout(resolve, 180));
  switch (command) {
    case "auto_detect": return { steam_root: "C:\\Steam", workshop_path: "D:\\SteamLibrary\\steamapps\\workshop\\content\\108600\\3487726294" };
    case "resolve_game_root": return "D:\\SteamLibrary\\steamapps\\common\\ProjectZomboid";
    case "get_launcher_settings": return settings;
    case "set_launcher_settings": {
      const { useAgent, allocationGb } = args as typeof settings;
      settings = { useAgent, allocationGb };
      return settings;
    }
    case "get_optimization_status": return { state: applied ? "applied" : "not_applied", files: applied ? 125 : 0, destination_root: "D:\\SteamLibrary\\steamapps\\common\\ProjectZomboid", available_allocations: available };
    case "apply_optimizations": applied = true; return { already: false, applied: true, copied: 100, replaced: 25, source: "QA archive", dest: "QA game" };
    // Exact native BackendError::Cancelled text, rejected as a raw string like Tauri does.
    case "delete_data": throw "Operation cancelled; no files were changed";
    case "delete_everything": applied = false; return { removed: 4 };
    case "play": throw new Error("QA fixture: game launch disabled");
    default: return undefined;
  }
}, { shouldMockEvents: true });
createRoot(document.getElementById("root")!).render(<React.StrictMode><App /></React.StrictMode>);
