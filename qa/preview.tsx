// Development-only visual fixture. Never opens Steam or touches native files.
import React from "react";
import { createRoot } from "react-dom/client";
import { mockIPC } from "@tauri-apps/api/mocks";
import App from "../src/app";

if (!import.meta.env.DEV) throw new Error("QA fixture is development-only");
let settings = { useAgent: false, allocationGb: null as number | null };
let applied = false;
let available = [8, 12, 16, 20, 24, 28, 32, 36, 40];
mockIPC(async (command, args) => {
  await new Promise(resolve => setTimeout(resolve, 180));
  switch (command) {
    case "auto_detect": return { steam_root: "C:\\Steam", workshop_path: "D:\\SteamLibrary\\steamapps\\workshop\\content\\108600\\3487726294" };
    case "resolve_game_root": return "D:\\SteamLibrary\\steamapps\\common\\ProjectZomboid";
    case "get_launcher_settings": return settings;
    case "set_launcher_settings": settings = args as typeof settings; return settings;
    case "get_optimization_status": return { state: applied ? "applied" : "not_applied", files: applied ? 125 : 0, destination_root: "D:\\SteamLibrary\\steamapps\\common\\ProjectZomboid", available_allocations: available };
    case "apply_optimizations": applied = true; return { copied: 100, replaced: 25, source: "QA archive", dest: "QA game" };
    case "delete_data": throw new Error("QA native cancellation — no files changed");
    case "delete_everything": applied = false; available = []; settings = { ...settings, allocationGb: null }; return { removed: 4 };
    case "play": throw new Error("QA fixture: game launch disabled");
    default: return undefined;
  }
}, { shouldMockEvents: true });
createRoot(document.getElementById("root")!).render(<React.StrictMode><App /></React.StrictMode>);
