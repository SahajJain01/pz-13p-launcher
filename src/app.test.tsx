import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { StrictMode } from "react";
import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import { beforeEach, describe, expect, it, vi, type Mock } from "vitest";
import App from "./app";
import { DevelopmentTools } from "./components/PrimitiveShowcase";
import { SettingsPanel } from "./components/SettingsPanel";
import { nativeError } from "./native-errors";

type EventPayload = { readonly payload?: Record<string, unknown> };
const { listeners, listenMock } = vi.hoisted(() => {
  const eventListeners: Record<string, (event: EventPayload) => void> = {};
  const mock = vi.fn((event: string, handler: (event: EventPayload) => void): Promise<() => void> => {
    eventListeners[event] = handler;
    return Promise.resolve(() => { delete eventListeners[event]; });
  });
  return { listeners: eventListeners, listenMock: mock };
});

vi.mock("@tauri-apps/api/event", () => ({ listen: listenMock }));
vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: vi.fn() }));
// The launcher self-update plugins. By default no launcher update is published.
const { checkMock, relaunchMock } = vi.hoisted(() => ({ checkMock: vi.fn(), relaunchMock: vi.fn() }));
vi.mock("@tauri-apps/plugin-updater", () => ({ check: checkMock }));
vi.mock("@tauri-apps/plugin-process", () => ({ relaunch: relaunchMock }));

const ROOT = "C:\\Users\\p\\AppData\\Local\\13thPandemic";
const installedState = { installRoot: ROOT, defaultInstallRoot: ROOT, installedRelease: "r42", inProgress: false, legacyWorkshopPath: null } as const;
const upToDate = { channelRelease: "r42", installedRelease: "r42", upToDate: true, offline: false, downloadBytes: 0 } as const;
const DEFAULT_ROOT = "C:\\Users\\p\\AppData\\Local\\13thPandemic";
const LEGACY = "C:\\Steam\\steamapps\\workshop\\content\\108600\\3487726294";
const firstRunState = { installRoot: null, defaultInstallRoot: DEFAULT_ROOT, installedRelease: null, inProgress: false, legacyWorkshopPath: null } as const;
const offlineUpdate = { channelRelease: null, installedRelease: "r42", upToDate: false, offline: true, downloadBytes: 0 } as const;
const freshInstall = { channelRelease: "r42", installedRelease: null, upToDate: false, offline: false, downloadBytes: 2_430_000_000 } as const;
const behind = { channelRelease: "r43", installedRelease: "r42", upToDate: false, offline: false, downloadBytes: 48_300_000 } as const;
function readyBase(command: string): Promise<unknown> {
  return Promise.resolve(command === "get_install_state" ? installedState : upToDate);
}
// The two Refresh buttons have distinct accessible names (M-13).
const MAIN_REFRESH = "Refresh modpack status";
const SETTINGS_REFRESH = "Refresh settings and status";
const optimizationStatus = { state: "applied", files: 7, destination_root: "C:\\ProjectZomboid", available_allocations: [8, 12] } as const;

describe("App", () => {
  let invokeMock: Mock;

  beforeEach(() => {
    invokeMock = invoke as Mock;
    invokeMock.mockReset();
    listenMock.mockReset();
    listenMock.mockImplementation((event: string, handler: (event: EventPayload) => void) => {
      listeners[event] = handler;
      return Promise.resolve(() => { delete listeners[event]; });
    });
    for (const key of Object.keys(listeners)) delete listeners[key];
    checkMock.mockReset();
    checkMock.mockResolvedValue(null);
    relaunchMock.mockReset();
    relaunchMock.mockResolvedValue(undefined);
  });

  function mockReadyDetection(): void {
    invokeMock.mockImplementation((command: string) => {
      switch (command) {
        case "get_install_state": return Promise.resolve(installedState);
        case "check_pack_update": return Promise.resolve(upToDate);
        case "resolve_game_root": return Promise.resolve("C:\\ProjectZomboid");
        case "get_optimization_status": return Promise.resolve(optimizationStatus);
        case "get_launcher_settings": return Promise.resolve({ useAgent: false, allocationGb: 8 });
        default: return Promise.resolve(undefined);
      }
    });
  }

  // Busy buttons stay natively enabled so keyboard focus survives (FE-5); they are
  // announced unavailable through aria-disabled and ignore clicks.
  function expectBusyLocked(button: HTMLElement): void {
    expect(button).toHaveAttribute("aria-busy", "true");
    expect(button).toHaveAttribute("aria-disabled", "true");
    expect(button).toBeEnabled();
  }

  // A busy button is natively enabled (FE-5), so `toBeEnabled()` alone also matches the
  // busy main button of the initial refresh, and a click on it is ignored. Waits for a
  // control the user can actually use: enabled and not aria-disabled (busy).
  function expectActionable(button: HTMLElement): void {
    expect(button).toBeEnabled();
    expect(button).not.toHaveAttribute("aria-disabled", "true");
  }

  function logText(): string {
    return screen.getByRole("log").textContent ?? "";
  }

  async function openSettings(): Promise<void> {
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Play" })));
    fireEvent.click(await screen.findByTitle("Show Settings & Console"));
    await screen.findByRole("heading", { name: "Settings & Console" });
  }

  it("shows the top-level archive path when presets are missing and preserves ordinary Play", async () => {
    mockReadyDetection();
    const ready = invokeMock.getMockImplementation()!;
    invokeMock.mockImplementation((command: string, payload: unknown) => command === "get_optimization_status"
      ? Promise.resolve({ ...optimizationStatus, state: "not_applied", files: 0, available_allocations: [] })
      : ready(command, payload));
    render(<App />);
    await openSettings();
    expect(screen.getByText(ROOT + "\\mods\\13thPandemic\\Launcher.xml")).toBeInTheDocument();
    expect(screen.getByText(/No RAM presets found at the expected archive path/)).toBeInTheDocument();
    expect(screen.getByText(/The top-level Launcher.xml is preserved/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Apply Optimization" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Play" })).toBeEnabled();
  });

  it("shows native status errors inline and clears them after a successful Refresh", async () => {
    mockReadyDetection();
    const ready = invokeMock.getMockImplementation()!;
    let broken = true;
    invokeMock.mockImplementation((command: string, payload: unknown) => command === "get_optimization_status" && broken
      ? Promise.reject("Launcher.xml: duplicate path") : ready(command, payload));
    render(<App />);
    await openSettings();
    expect(screen.getByRole("alert")).toHaveTextContent("Launcher.xml: duplicate path");
    expect(screen.queryByText(/No RAM presets found/)).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Apply Optimization" })).toBeDisabled();
    broken = false;
    fireEvent.click(screen.getByRole("button", { name: SETTINGS_REFRESH }));
    await waitFor(() => expect(screen.queryByRole("alert")).not.toBeInTheDocument());
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Apply Optimization" })));
  });

  it("M-6: Settings shows exactly one role=alert when a launcher error and an optimization error coexist", async () => {
    mockWith({
      get_optimization_status: () => Promise.reject("Launcher.xml: duplicate path"),
      delete_data: () => Promise.reject(new Error("locked file")),
    });
    render(<App />);
    await openSettings();
    expect(screen.getByRole("alert")).toHaveTextContent("Launcher.xml: duplicate path");
    fireEvent.click(screen.getByRole("button", { name: "Delete Data" }));
    await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent("Delete Data failed: locked file"));
    expect(screen.getAllByRole("alert")).toHaveLength(1);
    // The optimization error is still shown, as plain text.
    expect(screen.getByText(/Optimization unavailable: Launcher.xml: duplicate path/)).toBeInTheDocument();
  });

  it("M-13: the main-panel and Settings Refresh buttons have distinct accessible names", async () => {
    mockPack({ state: installedState, update: offlineUpdate });
    render(<App />);
    await openSettings();
    // Offline keeps the main-panel Refresh next to Play; Settings has its own.
    const main = screen.getByRole("button", { name: MAIN_REFRESH });
    const settings = within(screen.getByRole("complementary")).getByRole("button", { name: SETTINGS_REFRESH });
    expect(main).not.toBe(settings);
    expect(main).toHaveTextContent("Refresh");
    expect(settings).toHaveTextContent("Refresh");
    expect(screen.queryByRole("button", { name: "Refresh" })).not.toBeInTheDocument();
  });

  it("loads saved settings and requires manual RAM selection with exact settings IPC", async () => {
    let preferences = { useAgent: false, allocationGb: null as number | null };
    invokeMock.mockImplementation((command: string, payload: typeof preferences) => {
      if (command === "get_install_state" || command === "check_pack_update") return readyBase(command);
      if (command === "resolve_game_root") return Promise.resolve("C:\\ProjectZomboid");
      if (command === "get_optimization_status") return Promise.resolve(optimizationStatus);
      if (command === "get_launcher_settings") return Promise.resolve(preferences);
      if (command === "set_launcher_settings") { preferences = { useAgent: payload.useAgent, allocationGb: payload.allocationGb }; return Promise.resolve(preferences); }
      return Promise.resolve(undefined);
    });
    render(<App />);
    await openSettings();
    expect(invokeMock).toHaveBeenCalledWith("get_launcher_settings", { workshopPath: ROOT });
    expect(screen.getByLabelText("Enable zbNative agent")).not.toBeChecked();
    expect(screen.getByRole("button", { name: "Apply Optimization" })).toBeDisabled();
    expect(screen.queryByRole("option", { name: "Automatic" })).not.toBeInTheDocument();
    fireEvent.change(screen.getByLabelText("RAM allocation"), { target: { value: "12" } });
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("set_launcher_settings", { workshopPath: ROOT, useAgent: false, allocationGb: 12 }));
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Apply Optimization" })));
    fireEvent.click(screen.getByLabelText("Enable zbNative agent"));
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("set_launcher_settings", { workshopPath: ROOT, useAgent: true, allocationGb: 12 }));
    await waitFor(() => expect(screen.getByLabelText("Enable zbNative agent")).toBeChecked());
    fireEvent.click(screen.getByRole("button", { name: "Play" }));
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("play", { appid: "108600", workshopId: "3487726294", workshopPath: ROOT }));
  });

  it("keeps saved settings on save failure and locks every action while saving", async () => {
    let failSave: ((error: Error) => void) | undefined;
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_install_state" || command === "check_pack_update") return readyBase(command);
      if (command === "resolve_game_root") return Promise.resolve("C:\\ProjectZomboid");
      if (command === "get_optimization_status") return Promise.resolve(optimizationStatus);
      if (command === "get_launcher_settings") return Promise.resolve({ useAgent: false, allocationGb: 8 });
      if (command === "set_launcher_settings") return new Promise((_resolve, reject) => { failSave = reject; });
      return Promise.resolve(undefined);
    });
    render(<App />);
    await openSettings();
    fireEvent.click(screen.getByLabelText("Enable zbNative agent"));
    expect(screen.getByRole("button", { name: "Play" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Delete Everything" })).toBeDisabled();
    expect(screen.getByLabelText("RAM allocation")).toBeDisabled();
    expect(screen.getByLabelText("Enable zbNative agent")).not.toBeChecked();
    await act(async () => failSave?.(new Error("disk full")));
    expect(screen.getByRole("log")).toHaveTextContent("disk full");
    expect(screen.getByRole("status")).toHaveTextContent("Save failed. Previous settings kept.");
    expect(screen.queryByText("Settings saved")).not.toBeInTheDocument();
    expect(screen.getByLabelText("Enable zbNative agent")).not.toBeChecked();
    expect(screen.getByRole("button", { name: "Play" })).toBeEnabled();
  });

  it("never calls the removed Workshop detection or Download commands", async () => {
    mockReadyDetection();
    render(<App />);
    await openSettings();
    fireEvent.click(screen.getByRole("button", { name: SETTINGS_REFRESH }));
    await waitFor(() => expect(invokeMock.mock.calls.filter(([command]) => command === "get_install_state")).toHaveLength(2));
    const commands = invokeMock.mock.calls.map(([command]) => command);
    expect(commands).not.toContain("auto_detect");
    expect(commands).not.toContain("open_workshop");
    expect(screen.queryByRole("button", { name: "Download" })).not.toBeInTheDocument();
  });

  it("clears a removed preset on Refresh but retains available presets after full cleanup", async () => {
    let removed = false;
    let applied = true;
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_install_state" || command === "check_pack_update") return readyBase(command);
      if (command === "resolve_game_root") return Promise.resolve("C:\\ProjectZomboid");
      if (command === "get_launcher_settings") return Promise.resolve({ useAgent: true, allocationGb: removed ? null : 8 });
      if (command === "get_optimization_status") return Promise.resolve({ ...optimizationStatus, state: applied ? "applied" : "not_applied", files: applied ? 7 : 0, available_allocations: removed ? [] : [8, 12] });
      if (command === "delete_everything") { applied = false; return Promise.resolve({ removed: 4 }); }
      if (command === "apply_optimizations") { applied = true; return Promise.resolve({ copied: 7, replaced: 0 }); }
      return Promise.resolve(undefined);
    });
    render(<App />);
    await openSettings();
    expect(screen.getByLabelText("RAM allocation")).toHaveValue("8");
    removed = true;
    fireEvent.click(screen.getByRole("button", { name: SETTINGS_REFRESH }));
    await waitFor(() => expect(screen.getByLabelText("RAM allocation")).toHaveValue(""));
    expect(screen.getByRole("button", { name: "Apply Optimization" })).toBeDisabled();
    expect(screen.getByLabelText("Enable zbNative agent")).toBeChecked();
    removed = false;
    fireEvent.click(screen.getByRole("button", { name: SETTINGS_REFRESH }));
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Apply Optimization" })));
    fireEvent.click(screen.getByRole("button", { name: "Delete Everything" }));
    await waitFor(() => expect(screen.getByText("Not applied · 0 files")).toBeInTheDocument());
    expect(screen.getByLabelText("RAM allocation")).toHaveValue("8");
    expect(screen.getByRole("option", { name: "12 GB" })).toBeInTheDocument();
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Apply Optimization" })));
    fireEvent.click(screen.getByRole("button", { name: "Apply Optimization" }));
    await waitFor(() => expect(screen.getByText("Applied · 7 files")).toBeInTheDocument());
    expect(invokeMock).not.toHaveBeenCalledWith("restore_optimizations", expect.anything());
  });

  it("keeps ordinary Play and agent settings available when the optimization archive is invalid", async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_install_state" || command === "check_pack_update") return readyBase(command);
      if (command === "resolve_game_root") return Promise.resolve("C:\\ProjectZomboid");
      if (command === "get_launcher_settings") return Promise.resolve({ useAgent: true, allocationGb: null });
      if (command === "get_optimization_status") return Promise.reject(new Error("Launcher.xml is malformed"));
      return Promise.resolve(undefined);
    });
    render(<App />);
    await openSettings();
    expect(screen.getByRole("button", { name: "Play" })).toBeEnabled();
    expect(screen.getByLabelText("Enable zbNative agent")).toBeEnabled();
    expect(screen.getByLabelText("Enable zbNative agent")).toBeChecked();
    expect(screen.getByRole("button", { name: "Apply Optimization" })).toBeDisabled();
    expect(screen.getByRole("log")).toHaveTextContent("Launcher.xml is malformed");
  });

  it("does not let a late session event unlock pending settings IPC", async () => {
    let finishSave: ((value: { useAgent: boolean; allocationGb: number }) => void) | undefined;
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_install_state" || command === "check_pack_update") return readyBase(command);
      if (command === "resolve_game_root") return Promise.resolve("C:\\ProjectZomboid");
      if (command === "get_launcher_settings") return Promise.resolve({ useAgent: false, allocationGb: 8 });
      if (command === "get_optimization_status") return Promise.resolve(optimizationStatus);
      if (command === "set_launcher_settings") return new Promise(resolve => { finishSave = resolve; });
      return Promise.resolve(undefined);
    });
    render(<App />);
    await openSettings();
    fireEvent.click(screen.getByLabelText("Enable zbNative agent"));
    act(() => listeners["pz-session-ended"]?.({ payload: { found: true } }));
    expect(screen.getByRole("button", { name: "Play" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Delete Everything" })).toBeDisabled();
    await act(async () => finishSave?.({ useAgent: true, allocationGb: 8 }));
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Play" })));
  });

  it("marks Refresh busy while the install-state IPC is pending", async () => {
    let calls = 0;
    let finishRefresh: ((state: unknown) => void) | undefined;
    mockWith({
      get_install_state: () => {
        calls += 1;
        return calls === 1 ? Promise.resolve(installedState) : new Promise(resolve => { finishRefresh = resolve; });
      },
      check_pack_update: () => Promise.resolve(offlineUpdate),
    });
    render(<App />);
    const refresh = await screen.findByRole("button", { name: MAIN_REFRESH });
    await waitFor(() => expectActionable(refresh));
    fireEvent.click(refresh);
    expectBusyLocked(screen.getByRole("button", { name: MAIN_REFRESH }));
    await act(async () => finishRefresh?.(installedState));
    await waitFor(() => expectActionable(screen.getByRole("button", { name: MAIN_REFRESH })));
  });

  it("marks Play busy while launch IPC is pending", async () => {
    let rejectPlay: ((reason?: unknown) => void) | undefined;
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_install_state" || command === "check_pack_update") return readyBase(command);
      if (command === "resolve_game_root") return Promise.resolve("C:\\ProjectZomboid");
      if (command === "get_optimization_status") return Promise.resolve(optimizationStatus);
      if (command === "get_launcher_settings") return Promise.resolve({ useAgent: false, allocationGb: 8 });
      if (command === "play") return new Promise<void>((_resolve, reject) => { rejectPlay = reject; });
      return Promise.resolve(undefined);
    });
    render(<App />);
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Play" })));
    fireEvent.click(screen.getByRole("button", { name: "Play" }));
    const playing = await screen.findByRole("button", { name: "Playing..." });
    expectBusyLocked(playing);
    rejectPlay?.(new Error("launch failed"));
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Play" })));
  });

  it("starts both session listeners before either registration resolves and cleans up both", async () => {
    let releaseLaunch: (() => void) | undefined;
    const unlistenCalls: string[] = [];
    listenMock.mockImplementation((event: string, handler: (event: EventPayload) => void) => {
      listeners[event] = handler;
      const unlisten = () => {
        unlistenCalls.push(event);
        delete listeners[event];
      };
      if (event === "pz-session-launched") {
        return new Promise(resolve => { releaseLaunch = () => resolve(unlisten); });
      }
      return Promise.resolve(unlisten);
    });
    mockReadyDetection();
    const { unmount } = render(<App />);

    // The third registration is the independent pack-sync-progress listener.
    await waitFor(() => expect(listenMock).toHaveBeenCalledTimes(3));
    expect(listenMock).toHaveBeenNthCalledWith(1, "pz-session-launched", expect.any(Function));
    expect(listenMock).toHaveBeenNthCalledWith(2, "pz-session-ended", expect.any(Function));
    expect(listenMock).toHaveBeenNthCalledWith(3, "pack-sync-progress", expect.any(Function));
    releaseLaunch?.();
    await waitFor(() => expect(listeners["pz-session-launched"]).toBeDefined());
    fireEvent.click(screen.getByTitle("Show Settings & Console"));
    await screen.findByRole("heading", { name: "Settings & Console" });
    act(() => {
      listeners["pz-session-launched"]?.({ payload: { cachedir: "launch-cache" } });
      listeners["pz-session-ended"]?.({ payload: { cachedir: "end-cache", found: false } });
    });
    expect(screen.getByRole("log")).toHaveTextContent("Game launch initiated (cachedir: launch-cache)");
    expect(screen.getByRole("log")).toHaveTextContent("Game session ended (process not detected). Cachedir: end-cache");

    unmount();
    await waitFor(() => expect(unlistenCalls).toEqual(expect.arrayContaining([
      "pz-session-launched",
      "pz-session-ended",
    ])));
  });

  it("disables maintenance and path controls while the session is playing", async () => {
    mockReadyDetection();
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_install_state" || command === "check_pack_update") return readyBase(command);
      if (command === "resolve_game_root") return Promise.resolve("C:\\ProjectZomboid");
      if (command === "get_optimization_status") return Promise.resolve(optimizationStatus);
      if (command === "get_launcher_settings") return Promise.resolve({ useAgent: false, allocationGb: 8 });
      if (command === "play") return Promise.resolve(undefined);
      return Promise.resolve(undefined);
    });
    render(<App />);
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Play" })));
    fireEvent.click(screen.getByRole("button", { name: "Play" }));
    expectBusyLocked(await screen.findByRole("button", { name: "Playing..." }));
    fireEvent.click(screen.getByTitle("Show Settings & Console"));
    await screen.findByRole("heading", { name: "Settings & Console" });

    for (const name of [
      "Apply Optimization",
      "Delete Data",
      "Delete Everything",
      "Open Install Folder",
      "Open Data Folder",
      "Open Game Folder",
      "Verify files",
    ]) {
      expect(screen.getByRole("button", { name })).toBeDisabled();
    }
    invokeMock.mockClear();
    fireEvent.click(screen.getByRole("button", { name: "Open Data Folder" }));
    expect(invokeMock).not.toHaveBeenCalledWith("open_path", expect.anything());

    act(() => {
      listeners["pz-session-ended"]?.({ payload: { cachedir: "data", found: true } });
    });
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Apply Optimization" })));
  });

  it("keeps maintenance and path controls disabled when playing is the only lock", () => {
    vi.stubEnv("DEV", false);
    try {
      render(
        <SettingsPanel
          archivePath="C:\\Workshop\\mods\\13thPandemic\\Launcher.xml"
          optimizationError={null}
          lastError={null}
          dataPath="C:\\Data"
          gamePath="C:\\ProjectZomboid"
          isPlaying
          log={[]}
          onApply={() => {}}
          onClose={() => {}}
          onDeleteData={() => {}}
          onDeleteEverything={() => {}}
          onOpenPath={() => {}}
          operation={null}
          optimizationStatus={optimizationStatus}
          launcherSettings={{ useAgent: false, allocationGb: 8 }}
          saveOutcome="idle"
          onSettingsChange={() => {}}
          onRefresh={() => {}}
          installRootConfigured
          installRoot={ROOT}
          installedRelease="r42"
          channelRelease="r42"
          offline={false}
          verifyUnavailable={false}
          onVerify={() => {}}
          legacyRestorePath={LEGACY}
          onRestoreLegacy={() => {}}
        />,
      );

      for (const name of [
        "Restore original game files on the old Workshop copy",
        "Apply Optimization",
        "Delete Data",
        "Delete Everything",
        "Open Install Folder",
        "Open Data Folder",
        "Open Game Folder",
        "Verify files",
      ]) {
        expect(screen.getByRole("button", { name })).toBeDisabled();
      }
    } finally {
      vi.unstubAllEnvs();
    }
  });

  it("logs resolve_game_root failures while clearing the unavailable Game Folder", async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_install_state" || command === "check_pack_update") return readyBase(command);
      if (command === "resolve_game_root") return Promise.reject(new Error("game root unavailable"));
      if (command === "get_optimization_status") return Promise.resolve(optimizationStatus);
      if (command === "get_launcher_settings") return Promise.resolve({ useAgent: false, allocationGb: 8 });
      return Promise.resolve(undefined);
    });
    render(<App />);
    await openSettings();

    expect(screen.getByRole("textbox", { name: "Game Folder" })).toHaveValue("");
    expect(screen.getByRole("log")).toHaveTextContent("Game root resolution failed: game root unavailable");
  });

  it("renders exactly the three safe read-only path rows and opens them", async () => {
    mockReadyDetection();
    render(<App />);
    await openSettings();
    expect(screen.getAllByRole("textbox")).toHaveLength(3);
    expect(screen.getByRole("textbox", { name: "Install Folder" })).toHaveValue(ROOT);
    fireEvent.click(screen.getByRole("button", { name: "Open Install Folder" }));
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("open_path", { path: ROOT }));
    const dataPath = screen.getByRole("textbox", { name: "Data Folder" });
    const gamePath = screen.getByRole("textbox", { name: "Game Folder" });
    expect(dataPath).toHaveAttribute("readonly");
    expect(gamePath).toHaveAttribute("readonly");
    expect(dataPath).toHaveValue(ROOT + "\\mods\\13thPandemic\\Zomboid");
    expect(dataPath).toHaveAttribute("title", ROOT + "\\mods\\13thPandemic\\Zomboid");
    expect(gamePath).toHaveValue("C:\\ProjectZomboid");
    expect(gamePath).toHaveAttribute("title", "C:\\ProjectZomboid");
    expect(screen.queryByText(/Steam Root/i)).not.toBeInTheDocument();
    expect(screen.queryByText(/Workshop Parent/i)).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Open Data Folder" }));
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("open_path", {
      path: ROOT + "\\mods\\13thPandemic\\Zomboid",
    }));
  });

  it("exposes Settings as a controlled disclosure region", async () => {
    mockReadyDetection();
    render(<App />);
    const toggle = await screen.findByTitle("Show Settings & Console");
    // FE-8: a disclosure uses aria-expanded only, and never points aria-controls at a
    // panel that is not rendered.
    expect(toggle).not.toHaveAttribute("aria-pressed");
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(toggle).not.toHaveAttribute("aria-controls");
    fireEvent.click(toggle);

    const panel = await screen.findByRole("complementary");
    expect(toggle).not.toHaveAttribute("aria-pressed");
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    expect(toggle).toHaveAttribute("aria-controls", "settings-panel");
    expect(document.getElementById("settings-panel")).toContainElement(panel);
    expect(screen.getByRole("main")).toHaveClass("app-container--settings-open");
  });

  it("moves focus into Settings on open and restores it to the toggle on close", async () => {
    mockReadyDetection();
    render(<App />);
    await openSettings();
    expect(screen.getByRole("main")).toHaveClass("app-container--settings-open");
    const close = screen.getByRole("button", { name: "Close Settings" });
    expect(close).toHaveFocus();
    fireEvent.click(close);
    await waitFor(() => {
      expect(screen.getByTitle("Show Settings & Console")).toHaveFocus();
      expect(screen.getByRole("main")).not.toHaveClass("app-container--settings-open");
    });
  });

  it("shows optimization and cleaning sections with status counts", async () => {
    mockReadyDetection();
    render(<App />);
    await openSettings();
    expect(screen.getByRole("heading", { name: "Optimization" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Apply Optimization" })).toBeEnabled();
    expect(screen.queryByRole("button", { name: "Restore Original Files" })).not.toBeInTheDocument();
    expect(screen.getByText("Applied · 7 files")).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "Cleaning" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Delete Data" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Delete Everything" })).toBeEnabled();
    expect(screen.getByText("Primitive showcase")).toBeInTheDocument();
  });

  it("showcases primary main and accessible busy action states in development", async () => {
    mockReadyDetection();
    render(<App />);
    await openSettings();
    fireEvent.click(screen.getByText("Primitive showcase"));
    const primary = screen.getByRole("button", { name: "Primary main" });
    const busy = screen.getByRole("button", { name: "Busy…" });
    expect(primary).toHaveClass("action-button--primary", "action-button--main");
    expect(busy).toHaveClass("action-button--busy");
    expectBusyLocked(busy);
  });

  it("contains synchronous throws and rejected promises from dev-tool adapters", async () => {
    const debugSpy = vi.spyOn(console, "debug").mockImplementation(() => undefined);
    try {
      expect(() => render(
        <DevelopmentTools
          adapters={[
            {
              name: "react-grab",
              install: () => { throw new Error("sync install failed"); },
            },
            {
              name: "react-scan",
              install: () => Promise.reject(new Error("async install failed")),
            },
          ]}
        />,
      )).not.toThrow();

      await waitFor(() => {
        const messages = debugSpy.mock.calls.map(([message]) => String(message));
        expect(messages).toEqual(expect.arrayContaining([
          expect.stringContaining("Optional React dev tool adapter failed: react-grab (sync install failed)"),
          expect.stringContaining("Optional React dev tool adapter failed: react-scan (async install failed)"),
        ]));
      });
    } finally {
      debugSpy.mockRestore();
    }
  });

  it("shows destination drift with a file count while keeping Apply Optimization available", async () => {
    const destinationChangedStatus = {
      state: "destination_changed",
      files: 3,
      destination_root: "C:\\ProjectZomboid",
      available_allocations: [8, 12],
    } as const;
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_install_state" || command === "check_pack_update") return readyBase(command);
      if (command === "resolve_game_root") return Promise.resolve("C:\\ProjectZomboid");
      if (command === "get_optimization_status") return Promise.resolve(destinationChangedStatus);
      if (command === "get_launcher_settings") return Promise.resolve({ useAgent: false, allocationGb: 8 });
      return Promise.resolve(undefined);
    });
    render(<App />);
    await openSettings();
    expect(screen.getByText("Destination changed · 3 files")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Apply Optimization" })).toBeEnabled();
    expect(screen.queryByRole("button", { name: "Restore Original Files" })).not.toBeInTheDocument();
  });

  it("applies optimization with exact IPC and refreshes status after success", async () => {
    mockReadyDetection();
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_install_state" || command === "check_pack_update") return readyBase(command);
      if (command === "resolve_game_root") return Promise.resolve("C:\\ProjectZomboid");
      if (command === "get_optimization_status") return Promise.resolve(optimizationStatus);
      if (command === "get_launcher_settings") return Promise.resolve({ useAgent: false, allocationGb: 8 });
      if (command === "apply_optimizations") return Promise.resolve({ copied: 3, replaced: 2, source: "source", dest: "dest" });
      return Promise.resolve(undefined);
    });
    render(<App />);
    await openSettings();
    invokeMock.mockClear();
    fireEvent.click(screen.getByRole("button", { name: "Apply Optimization" }));
    expect(screen.getByRole("button", { name: "Applying…" })).toHaveAttribute("aria-busy", "true");
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("apply_optimizations", { workshopPath: ROOT }));
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("get_optimization_status", { workshopPath: ROOT }));
    expect(await screen.findByText(/Copied 3, replaced 2/i)).toBeInTheDocument();
  });

  it.each([
    ["Delete Data", "delete_data", { removed: 5 }],
    ["Delete Everything", "delete_everything", { removed: 9 }],
  ] as const)("delegates %s confirmation to native %s with workshopPath", async (label, command, result) => {
    invokeMock.mockImplementation((calledCommand: string) => {
      if (calledCommand === "get_install_state" || calledCommand === "check_pack_update") return readyBase(calledCommand);
      if (calledCommand === "resolve_game_root") return Promise.resolve("C:\\ProjectZomboid");
      if (calledCommand === "get_optimization_status") return Promise.resolve(optimizationStatus);
      if (calledCommand === "get_launcher_settings") return Promise.resolve({ useAgent: false, allocationGb: 8 });
      if (calledCommand === command) return Promise.resolve(result);
      return Promise.resolve(undefined);
    });
    render(<App />);
    await openSettings();
    invokeMock.mockClear();
    fireEvent.click(screen.getByRole("button", { name: label }));
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith(command, { workshopPath: ROOT }));
    await waitFor(() => expect(screen.getByRole("log")).toHaveTextContent(
      command === "delete_everything"
        ? `${label} completed. Removed ${result.removed} items. Optimization-owned Game files were restored automatically.`
        : `${label} completed. Removed ${result.removed} items.`,
    ));
  });

  it("surfaces native destructive cancellation without optimistic success", async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_install_state" || command === "check_pack_update") return readyBase(command);
      if (command === "resolve_game_root") return Promise.resolve("C:\\ProjectZomboid");
      if (command === "get_optimization_status") return Promise.resolve(optimizationStatus);
      if (command === "get_launcher_settings") return Promise.resolve({ useAgent: false, allocationGb: 8 });
      if (command === "delete_data") return Promise.reject(new Error(nativeError("E_CANCELLED", "Operation cancelled; no files were changed")));
      return Promise.resolve(undefined);
    });
    render(<App />);
    await openSettings();
    invokeMock.mockClear();

    fireEvent.click(screen.getByRole("button", { name: "Delete Data" }));
    await waitFor(() => expect(logText()).toContain("Delete Data cancelled; no files were changed."));
    expect(invokeMock).toHaveBeenCalledWith("delete_data", { workshopPath: ROOT });
    // Status is still refreshed inside the lock after cancellation.
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("get_optimization_status", { workshopPath: ROOT }));
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Delete Data" })));
    expect(screen.queryByText(/Delete Data completed/i)).not.toBeInTheDocument();
    expect(logText()).not.toMatch(/Delete Data failed/i);
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("treats a coded native cancellation (E_CANCELLED) from Delete Everything as a no-op without an alert", async () => {
    mockWith({ delete_everything: () => Promise.reject(nativeError("E_CANCELLED", "Operation cancelled; no files were changed")) });
    render(<App />);
    await openSettings();
    fireEvent.click(screen.getByRole("button", { name: "Delete Everything" }));
    await waitFor(() => expect(logText()).toContain("Delete Everything cancelled; no files were changed."));
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Delete Everything" })));
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Close Settings" }));
    await waitFor(() => expect(screen.queryByRole("complementary")).not.toBeInTheDocument());
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("FE-2: with Settings open, a failed Delete yields exactly one alert inside the complementary landmark", async () => {
    mockWith({ delete_data: () => Promise.reject(new Error("locked file")) });
    render(<App />);
    await openSettings();
    fireEvent.click(screen.getByRole("button", { name: "Delete Data" }));
    await waitFor(() => expect(screen.getAllByRole("alert")).toHaveLength(1));
    const alert = screen.getByRole("alert");
    expect(alert).toHaveTextContent("Delete Data failed: locked file");
    expect(within(screen.getByRole("complementary")).getByRole("alert")).toBe(alert);
    // Closing Settings moves the single alert back to the main panel.
    fireEvent.click(screen.getByRole("button", { name: "Close Settings" }));
    await waitFor(() => expect(screen.queryByRole("complementary")).not.toBeInTheDocument());
    expect(screen.getAllByRole("alert")).toHaveLength(1);
    expect(screen.getByRole("alert")).toHaveTextContent("Delete Data failed: locked file");
  });

  it("guards rapid destructive clicks while native confirmation and mutation are unresolved", async () => {
    mockReadyDetection();
    let resolveDelete: ((result: { readonly removed: number }) => void) | undefined;
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_install_state" || command === "check_pack_update") return readyBase(command);
      if (command === "resolve_game_root") return Promise.resolve("C:\\ProjectZomboid");
      if (command === "get_optimization_status") return Promise.resolve(optimizationStatus);
      if (command === "get_launcher_settings") return Promise.resolve({ useAgent: false, allocationGb: 8 });
      if (command === "delete_data") return new Promise<{ readonly removed: number }>(resolve => {
        resolveDelete = resolve;
      });
      return Promise.resolve(undefined);
    });

    render(<App />);
    await openSettings();
    invokeMock.mockClear();
    const deleteData = screen.getByRole("button", { name: "Delete Data" });
    const deleteEverything = screen.getByRole("button", { name: "Delete Everything" });
    act(() => {
      fireEvent.click(deleteData);
      fireEvent.click(deleteEverything);
    });

    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("delete_data", { workshopPath: ROOT }));
    expect(invokeMock).not.toHaveBeenCalledWith("delete_everything", expect.anything());
    expect(screen.getByRole("button", { name: "Play" })).toBeDisabled();
    expectBusyLocked(screen.getByRole("button", { name: "Deleting Data…" }));
    expect(screen.getByRole("button", { name: "Delete Everything" })).toBeDisabled();
    resolveDelete?.({ removed: 1 });
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Delete Data" })));
    expect(invokeMock).not.toHaveBeenCalledWith("delete_everything", expect.anything());
  });

  it("locks all native actions while an operation is active", async () => {
    type ApplyResult = { readonly copied: number; readonly replaced: number; readonly source: string; readonly dest: string };
    let finishApply: ((value: ApplyResult) => void) | undefined;
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_install_state" || command === "check_pack_update") return readyBase(command);
      if (command === "resolve_game_root") return Promise.resolve("C:\\ProjectZomboid");
      if (command === "get_optimization_status") return Promise.resolve(optimizationStatus);
      if (command === "get_launcher_settings") return Promise.resolve({ useAgent: false, allocationGb: 8 });
      if (command === "apply_optimizations") return new Promise<ApplyResult>(resolve => { finishApply = resolve; });
      return Promise.resolve(undefined);
    });
    render(<App />);
    await openSettings();
    fireEvent.click(screen.getByRole("button", { name: "Apply Optimization" }));
    expectBusyLocked(await screen.findByRole("button", { name: "Applying…" }));
    expect(screen.getByRole("button", { name: "Play" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Delete Data" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Delete Everything" })).toBeDisabled();
    finishApply?.({ copied: 1, replaced: 0, source: "source", dest: "dest" });
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Apply Optimization" })));
  });

  it("logs failures without optimistic success and preserves session lifecycle", async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_install_state" || command === "check_pack_update") return readyBase(command);
      if (command === "resolve_game_root") return Promise.resolve("C:\\ProjectZomboid");
      if (command === "get_optimization_status") return Promise.resolve(optimizationStatus);
      if (command === "get_launcher_settings") return Promise.resolve({ useAgent: false, allocationGb: 8 });
      if (command === "delete_data") return Promise.reject(new Error("locked file"));
      if (command === "play") return Promise.resolve(undefined);
      return Promise.resolve(undefined);
    });
    render(<App />);
    fireEvent.click(await screen.findByRole("button", { name: "Play" }));
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("play", {
      appid: "108600", workshopId: "3487726294", workshopPath: ROOT,
    }));
    act(() => {
      listeners["pz-session-ended"]?.({ payload: { cachedir: "data", found: true } });
    });
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Play" })));
    await openSettings();
    fireEvent.click(screen.getByRole("button", { name: "Delete Data" }));
    await waitFor(() => expect(logText()).toMatch(/Delete Data failed: locked file/i));
    expect(screen.queryByText(/Removed \d+ items/i)).not.toBeInTheDocument();
  });

  function mockWith(overrides: Record<string, (payload: unknown) => unknown>): void {
    mockReadyDetection();
    const ready = invokeMock.getMockImplementation()!;
    invokeMock.mockImplementation((command: string, payload: unknown) => command in overrides
      ? overrides[command](payload)
      : ready(command, payload));
  }

  async function clickPlay(): Promise<void> {
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Play" })));
    fireEvent.click(screen.getByRole("button", { name: "Play" }));
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("play", {
      appid: "108600", workshopId: "3487726294", workshopPath: ROOT,
    }));
  }

  it("FE-1: keeps a distinct waiting state after the found:false fallback until the real session end", async () => {
    mockWith({ play: () => Promise.resolve(undefined) });
    render(<App />);
    await clickPlay();
    act(() => listeners["pz-session-ended"]?.({ payload: { cachedir: "data", found: false } }));

    const waiting = await screen.findByRole("button", { name: "Waiting for game..." });
    expect(waiting).toBeDisabled();
    expect(screen.queryByText(/Ready to play!/)).not.toBeInTheDocument();
    expect(screen.getByText(/Project Zomboid was not detected yet/)).toHaveTextContent("close and reopen the launcher to clear this");
    invokeMock.mockClear();
    fireEvent.click(waiting);
    fireEvent.click(screen.getByTitle("Show Settings & Console"));
    await screen.findByRole("heading", { name: "Settings & Console" });
    for (const name of ["Apply Optimization", "Delete Data", "Delete Everything", SETTINGS_REFRESH, "Open Data Folder"]) {
      expect(screen.getByRole("button", { name })).toBeDisabled();
    }
    expect(screen.getByLabelText("Enable zbNative agent")).toBeDisabled();
    expect(invokeMock).not.toHaveBeenCalled();

    // A late-started game exits: native emits the real found:true end.
    act(() => listeners["pz-session-ended"]?.({ payload: { cachedir: "data", found: true } }));
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Play" })));
    expect(screen.getByRole("button", { name: "Delete Everything" })).toBeEnabled();
    expect(logText()).toContain("Game session ended. Cachedir: data");
  });

  it("FF-5: the waiting main button is natively disabled, not announced busy indefinitely", async () => {
    mockWith({ play: () => Promise.resolve(undefined) });
    render(<App />);
    await clickPlay();
    act(() => listeners["pz-session-ended"]?.({ payload: { cachedir: "data", found: false } }));
    const waiting = await screen.findByRole("button", { name: "Waiting for game..." });
    expect(waiting).toBeDisabled();
    expect(waiting).not.toHaveAttribute("aria-busy", "true");
    expect(waiting).not.toHaveAttribute("aria-disabled");
  });

  it("FF-2: reloads launcher settings on the real session end when they could not be loaded", async () => {
    // A webview reload during a session: the native lease makes the settings read fail.
    let locked = true;
    mockWith({
      get_launcher_settings: () => locked
        ? Promise.reject(new Error("Another launcher instance is using optimization or maintenance state"))
        : Promise.resolve({ useAgent: false, allocationGb: 8 }),
    });
    render(<App />);
    await screen.findByText("Launcher settings could not be loaded. Open Settings and Refresh.");
    await waitFor(() => expect(listeners["pz-session-ended"]).toBeDefined());
    const play = screen.getByRole("button", { name: "Play" });
    expect(play).toBeDisabled();
    const settingsCalls = () => invokeMock.mock.calls.filter(([command]) => command === "get_launcher_settings").length;
    const before = settingsCalls();

    locked = false;
    act(() => listeners["pz-session-ended"]?.({ payload: { cachedir: "data", found: true } }));

    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Play" })));
    expect(settingsCalls()).toBe(before + 1);
    expect(invokeMock).toHaveBeenLastCalledWith("get_optimization_status", { workshopPath: ROOT });
    expect(screen.getByText(/Ready to play!/)).toBeInTheDocument();
  });

  it("FF-2: does not reload settings on a session end when they are already loaded", async () => {
    mockWith({ play: () => Promise.resolve(undefined) });
    render(<App />);
    await clickPlay();
    const settingsCalls = () => invokeMock.mock.calls.filter(([command]) => command === "get_launcher_settings").length;
    const before = settingsCalls();
    act(() => listeners["pz-session-ended"]?.({ payload: { cachedir: "data", found: true } }));
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Play" })));
    expect(settingsCalls()).toBe(before);
  });

  it("FF-3: moves focus to the main button after a main-panel Refresh reaches the server again", async () => {
    let reachable = false;
    mockWith({ check_pack_update: () => Promise.resolve(reachable ? upToDate : offlineUpdate) });
    render(<App />);
    const refresh = await screen.findByRole("button", { name: MAIN_REFRESH });
    await waitFor(() => expectActionable(refresh));
    refresh.focus();
    expect(document.activeElement).toBe(refresh);

    reachable = true;
    fireEvent.click(refresh);

    const play = await screen.findByRole("button", { name: "Play" });
    await waitFor(() => expect(screen.queryByRole("button", { name: MAIN_REFRESH })).not.toBeInTheDocument());
    await waitFor(() => expect(document.activeElement).toBe(play));
  });

  it("FF-3: keeps focus on Refresh when the server is still unreachable", async () => {
    mockWith({ check_pack_update: () => Promise.resolve(offlineUpdate) });
    render(<App />);
    const refresh = await screen.findByRole("button", { name: MAIN_REFRESH });
    await waitFor(() => expectActionable(refresh));
    refresh.focus();
    fireEvent.click(refresh);
    await waitFor(() => expect(invokeMock.mock.calls.filter(([command]) => command === "get_install_state")).toHaveLength(2));
    await waitFor(() => expectActionable(refresh));
    expect(document.activeElement).toBe(refresh);
  });

  it("FE-2: shows a rejected Play in the main panel with Settings closed and clears it on the next operation", async () => {
    let fail = true;
    mockWith({ play: () => fail ? Promise.reject(new Error("Delete Everything was interrupted")) : Promise.resolve(undefined) });
    render(<App />);
    await clickPlay();
    expect(await screen.findByRole("alert")).toHaveTextContent("Play error: Delete Everything was interrupted");
    expect(screen.queryByRole("heading", { name: "Settings & Console" })).not.toBeInTheDocument();
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Play" })));
    fail = false;
    fireEvent.click(screen.getByRole("button", { name: "Play" }));
    await waitFor(() => expect(screen.queryByRole("alert")).not.toBeInTheDocument());
  });

  it("NS-1: surfaces the fail-closed ownership error with its recovery steps in the main panel", async () => {
    const ns1 = "Invalid optimization manifest: pending manifest ownership sidecar is missing; optimization backups were kept for manual recovery in C:\\Steam\\workshop\\3487726294\\mods\\13thPandemic\\Launcher\\backup\\ProjectZomboid. To recover: in Steam, open Project Zomboid > Properties > Installed Files > Verify integrity of game files. Verify restores overwritten game files but does not remove files the optimization added: delete from the Project Zomboid folder every file listed as created (\"state\": \"created\", path in \"relative_path\") in C:\\Steam\\workshop\\3487726294\\mods\\13thPandemic\\Launcher\\optimizations.pending.json. Then delete C:\\Steam\\workshop\\3487726294\\mods\\13thPandemic\\Launcher\\optimizations.pending.json and the folder C:\\Steam\\workshop\\3487726294\\mods\\13thPandemic\\Launcher\\backup\\ProjectZomboid, and click Refresh.";
    mockWith({ play: () => Promise.reject(ns1) });
    render(<App />);
    await clickPlay();
    expect(await screen.findByRole("alert")).toHaveTextContent("Play error: " + ns1);
  });

  it.each([
    ["Apply Optimization", "apply_optimizations", "Apply Optimization failed: archive locked"],
    ["Delete Data", "delete_data", "Delete Data failed: archive locked"],
  ] as const)("FE-2: alerts when %s fails", async (label, command, message) => {
    mockWith({ [command]: () => Promise.reject(new Error("archive locked")) });
    render(<App />);
    await openSettings();
    fireEvent.click(screen.getByRole("button", { name: label }));
    expect(await screen.findByRole("alert")).toHaveTextContent(message);
    expect(invokeMock).toHaveBeenCalledWith(command, { workshopPath: ROOT });
  });

  it("FE-2/FE-7: alerts on a failed Install and marks only the main button busy while it runs", async () => {
    let rejectSync: ((reason: unknown) => void) | undefined;
    mockWith({
      get_install_state: () => Promise.resolve(firstRunState),
      check_pack_update: () => Promise.resolve(freshInstall),
      choose_install_root: () => Promise.resolve({ ...firstRunState, installRoot: DEFAULT_ROOT }),
      sync_pack: () => new Promise((_resolve, reject) => { rejectSync = reject; }),
    });
    render(<App />);
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Install" })));
    fireEvent.click(screen.getByRole("button", { name: "Install" }));
    expectBusyLocked(screen.getByRole("button", { name: "Install" }));
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("sync_pack"));
    expect(screen.getByRole("button", { name: "Cancel" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Cancel" })).toHaveAttribute("aria-busy", "false");
    await act(async () => rejectSync?.(new Error("server returned 500")));
    expect(await screen.findByRole("alert")).toHaveTextContent("Install failed: server returned 500");
    expect(screen.getAllByRole("alert")).toHaveLength(1);
  });

  it("FE-3: disables Play and explains when a session listener cannot be bound", async () => {
    listenMock.mockImplementation((event: string, handler: (event: EventPayload) => void) => {
      if (event === "pz-session-ended") return Promise.reject(new Error("event bridge down"));
      listeners[event] = handler;
      return Promise.resolve(() => { delete listeners[event]; });
    });
    mockReadyDetection();
    render(<App />);
    expect(await screen.findByRole("alert")).toHaveTextContent("Failed to bind session listeners: event bridge down");
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("get_optimization_status", { workshopPath: ROOT }));
    expect(await screen.findByText(/Session tracking is unavailable, so Play is disabled/)).toBeInTheDocument();
    const play = screen.getByRole("button", { name: "Play" });
    expect(play).toBeDisabled();
    fireEvent.click(play);
    expect(invokeMock).not.toHaveBeenCalledWith("play", expect.anything());
    expect(listeners["pz-session-launched"]).toBeUndefined();
  });

  it("FE-4: renders the console as one node per entry and keeps earlier nodes on append", async () => {
    mockReadyDetection();
    render(<App />);
    await openSettings();
    const log = screen.getByRole("log");
    expect(log).not.toHaveAttribute("aria-live");
    const before = log.children.length;
    expect(before).toBeGreaterThan(0);
    const first = log.children[0];
    invokeMock.mockImplementation((command: string) => command === "open_path" ? Promise.reject(new Error("denied")) : Promise.resolve(undefined));
    fireEvent.click(screen.getByRole("button", { name: "Open Game Folder" }));
    await waitFor(() => expect(log.children).toHaveLength(before + 1));
    expect(log.children[0]).toBe(first);
    expect(log.children[before]).toHaveTextContent("Open folder failed: denied");
  });

  it("FE-5: explains unavailable settings in a live main message", async () => {
    mockWith({ get_launcher_settings: () => Promise.reject(new Error("preferences corrupt")) });
    render(<App />);
    const message = await screen.findByText("Launcher settings could not be loaded. Open Settings and Refresh.");
    expect(message).toHaveAttribute("aria-live", "polite");
    expect(screen.getByRole("button", { name: "Play" })).toBeDisabled();
  });

  it("FE-5: keeps keyboard focus on the pressed Play button while it is busy", async () => {
    mockWith({ play: () => new Promise(() => undefined) });
    render(<App />);
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Play" })));
    const play = screen.getByRole("button", { name: "Play" });
    play.focus();
    fireEvent.click(play);
    const playing = await screen.findByRole("button", { name: "Playing..." });
    expect(playing).toBe(play);
    // jsdom never blurs a natively disabled button, so focus alone cannot catch a
    // regression; the real signal is that busy keeps the button natively enabled (FR-8d).
    expect(play).not.toBeDisabled();
    expect(play).toHaveAttribute("aria-disabled", "true");
    expect(document.activeElement).toBe(play);
    expect(play).toHaveAttribute("aria-busy", "true");
    fireEvent.click(play);
    expect(invokeMock.mock.calls.filter(([command]) => command === "play")).toHaveLength(1);
  });

  it("FE-6: refreshes optimization status after a failed Delete Everything", async () => {
    let state = "applied";
    mockWith({
      get_optimization_status: () => Promise.resolve({ ...optimizationStatus, state, files: state === "applied" ? 7 : 0 }),
      delete_everything: () => { state = "not_applied"; return Promise.reject(new Error("restore failed after Data was cleared")); },
    });
    render(<App />);
    await openSettings();
    expect(screen.getByText("Applied · 7 files")).toBeInTheDocument();
    invokeMock.mockClear();
    fireEvent.click(screen.getByRole("button", { name: "Delete Everything" }));
    await waitFor(() => expect(screen.getByText("Not applied · 0 files")).toBeInTheDocument());
    expect(invokeMock).toHaveBeenCalledWith("delete_everything", { workshopPath: ROOT });
    expect(invokeMock).toHaveBeenCalledWith("get_optimization_status", { workshopPath: ROOT });
    expect(screen.getByRole("alert")).toHaveTextContent("Delete Everything failed: restore failed after Data was cleared");
  });

  it("FE-8: closes Settings on Escape and returns focus to the toggle", async () => {
    mockReadyDetection();
    render(<App />);
    await openSettings();
    fireEvent.keyDown(screen.getByRole("button", { name: "Close Settings" }), { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("complementary")).not.toBeInTheDocument());
    expect(screen.getByTitle("Show Settings & Console")).toHaveFocus();
  });

  it("FE-9: sends only the settings fields, never extra keys from the native object", async () => {
    mockWith({
      get_launcher_settings: () => Promise.resolve({ useAgent: false, allocationGb: 8, workshopPath: "C:\\Elsewhere", extra: 1 }),
      set_launcher_settings: payload => Promise.resolve(payload),
    });
    render(<App />);
    await openSettings();
    fireEvent.click(screen.getByLabelText("Enable zbNative agent"));
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("set_launcher_settings", expect.anything()));
    const sent = invokeMock.mock.calls.find(([command]) => command === "set_launcher_settings")?.[1];
    expect(sent).toStrictEqual({ workshopPath: ROOT, useAgent: true, allocationGb: 8 });
  });

  it("FE-10: shows an unknown native optimization state instead of undefined", async () => {
    mockWith({ get_optimization_status: () => Promise.resolve({ ...optimizationStatus, state: "weird", files: 0 }) });
    render(<App />);
    await openSettings();
    expect(screen.getByText("Unknown state · 0 files")).toBeInTheDocument();
  });

  it("FE-11: joins display paths with a single separator when the install root ends in one", async () => {
    mockWith({ get_install_state: () => Promise.resolve({ ...installedState, installRoot: ROOT + "\\" }) });
    render(<App />);
    await openSettings();
    expect(screen.getByRole("textbox", { name: "Data Folder" })).toHaveValue(ROOT + "\\mods\\13thPandemic\\Zomboid");
    expect(screen.getByText(ROOT + "\\mods\\13thPandemic\\Launcher.xml")).toBeInTheDocument();
  });

  it("FE-12: reads the install state once under StrictMode and leaves no listeners after unmount", async () => {
    const active = new Map<string, Set<unknown>>();
    listenMock.mockImplementation((event: string, handler: (event: EventPayload) => void) => {
      const handlers = active.get(event) ?? new Set();
      handlers.add(handler);
      active.set(event, handlers);
      return Promise.resolve(() => { handlers.delete(handler); });
    });
    mockReadyDetection();
    const { unmount } = render(<StrictMode><App /></StrictMode>);
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Play" })));
    expect(invokeMock.mock.calls.filter(([command]) => command === "get_install_state")).toHaveLength(1);
    expect(invokeMock.mock.calls.filter(([command]) => command === "check_pack_update")).toHaveLength(1);
    expect(listenMock.mock.calls.filter(([event]) => event === "pz-session-launched")).toHaveLength(2);
    expect(listenMock.mock.calls.filter(([event]) => event === "pz-session-ended")).toHaveLength(2);
    expect(active.get("pz-session-ended")?.size).toBe(1);
    unmount();
    await waitFor(() => expect([...active.values()].every(handlers => handlers.size === 0)).toBe(true));
  });

  it("FE-12: installs each dev-tool adapter once across StrictMode replays and remounts", () => {
    const install = vi.fn();
    const adapters = [{ name: "react-grab", install }] as const;
    const first = render(<StrictMode><DevelopmentTools adapters={adapters} /></StrictMode>);
    first.unmount();
    render(<StrictMode><DevelopmentTools adapters={adapters} /></StrictMode>);
    expect(install).toHaveBeenCalledTimes(1);
  });

  it("FE-13: does not log the waiting line when the session ends before the play reply", async () => {
    let resolvePlay: (() => void) | undefined;
    mockWith({ play: () => new Promise<void>(resolve => { resolvePlay = resolve; }) });
    render(<App />);
    await clickPlay();
    act(() => listeners["pz-session-ended"]?.({ payload: { cachedir: "data", found: true } }));
    await act(async () => resolvePlay?.());
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Play" })));
    fireEvent.click(screen.getByTitle("Show Settings & Console"));
    await screen.findByRole("heading", { name: "Settings & Console" });
    expect(logText()).toContain("Game session ended. Cachedir: data");
    expect(logText()).not.toContain("Waiting for Project Zomboid to exit");
  });

  // ---- Self-hosted pack (v0.5.0): install, import, update, progress, offline, verify ----

  const NATIVE_CANCELLED = nativeError("E_CANCELLED", "Operation cancelled; no files were changed");
  const OPTIMIZATION_APPLIED_TEXT = "The Steam Workshop copy still has optimizations applied to the game folder. Restore the original game files from the Workshop copy first, then import again.";
  const OPTIMIZATION_APPLIED = nativeError("E_WORKSHOP_OPTIMIZED", OPTIMIZATION_APPLIED_TEXT);
  const IMPORT_CANCELLED = nativeError("E_CANCELLED", "Import cancelled. Files copied so far stay in the install folder and are reused by the next import or install.");
  const openMock = open as unknown as Mock;

  function callsOf(command: string): unknown[][] {
    return invokeMock.mock.calls.filter(([called]) => called === command);
  }

  function emitProgress(payload: Record<string, unknown>): void {
    act(() => listeners["pack-sync-progress"]?.({ payload }));
  }

  type Deferred<T> = { promise: Promise<T>; resolve: (value: T) => void; reject: (reason: unknown) => void };
  function deferred<T>(): Deferred<T> {
    let resolve!: (value: T) => void;
    let reject!: (reason: unknown) => void;
    const promise = new Promise<T>((res, rej) => { resolve = res; reject = rej; });
    return { promise, resolve, reject };
  }

  // A stateful native double: install state follows choose_install_root and successful syncs.
  function mockPack(options: {
    state?: Record<string, unknown>;
    update?: Record<string, unknown>;
    overrides?: Record<string, (payload: unknown) => unknown>;
  } = {}): { current: () => Record<string, unknown> } {
    let state: Record<string, unknown> = { ...(options.state ?? firstRunState) };
    let update: Record<string, unknown> = { ...(options.update ?? freshInstall) };
    mockReadyDetection();
    const ready = invokeMock.getMockImplementation()!;
    invokeMock.mockImplementation((command: string, payload: unknown) => {
      // An override that returns undefined falls through to the stateful default.
      if (options.overrides && command in options.overrides) {
        const result = options.overrides[command](payload);
        if (result !== undefined) return result;
      }
      switch (command) {
        case "get_install_state": return Promise.resolve(state);
        case "check_pack_update": return Promise.resolve(update);
        // The old Workshop copy is clean unless a test says otherwise.
        case "get_optimization_status":
          if ((payload as { workshopPath: string }).workshopPath === LEGACY) return Promise.resolve({ ...optimizationStatus, state: "not_applied", files: 0 });
          return ready(command, payload);
        case "choose_install_root":
          state = { ...state, installRoot: (payload as { path: string }).path };
          return Promise.resolve(state);
        case "sync_pack":
        case "verify_pack":
          state = { ...state, installedRelease: "r42", inProgress: false };
          update = upToDate;
          return Promise.resolve({ release: "r42", downloadedBytes: 1_500_000, files: 3 });
        default: return ready(command, payload);
      }
    });
    return { current: () => state };
  }

  it("first run without a Workshop copy: default folder, download size, Install with exact IPC", async () => {
    mockPack();
    render(<App />);
    expect(await screen.findByText("Choose where to install the modpack, then click Install.")).toBeInTheDocument();
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Install" })));
    expect(screen.getByRole("textbox", { name: "Install folder" })).toHaveValue(DEFAULT_ROOT);
    expect(screen.getByText("Download size: about 2.43 GB")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Import from Steam Workshop copy" })).not.toBeInTheDocument();
    expect(callsOf("get_install_state")).toStrictEqual([["get_install_state"]]);
    expect(callsOf("check_pack_update")).toStrictEqual([["check_pack_update"]]);
    // No install root yet: no per-root preference or optimization reads.
    expect(callsOf("get_launcher_settings")).toHaveLength(0);
    expect(callsOf("get_optimization_status")).toHaveLength(0);

    fireEvent.click(screen.getByRole("button", { name: "Install" }));
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Play" })));
    expect(callsOf("choose_install_root")).toStrictEqual([["choose_install_root", { path: DEFAULT_ROOT }]]);
    expect(callsOf("sync_pack")).toStrictEqual([["sync_pack"]]);
    expect(invokeMock).toHaveBeenCalledWith("get_launcher_settings", { workshopPath: DEFAULT_ROOT });
    expect(screen.queryByRole("textbox", { name: "Install folder" })).not.toBeInTheDocument();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("Change folder uses the native folder picker and Install stores the picked folder", async () => {
    mockPack();
    openMock.mockReset();
    openMock.mockResolvedValueOnce(null).mockResolvedValueOnce("D:\\Games\\13thPandemic");
    render(<App />);
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Change folder" })));
    fireEvent.click(screen.getByRole("button", { name: "Change folder" }));
    await waitFor(() => expect(openMock).toHaveBeenCalledTimes(1));
    expect(openMock.mock.calls[0]).toStrictEqual([{ directory: true, multiple: false, defaultPath: DEFAULT_ROOT, title: "Choose the install folder" }]);
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Change folder" })));
    expect(screen.getByRole("textbox", { name: "Install folder" })).toHaveValue(DEFAULT_ROOT);
    fireEvent.click(screen.getByRole("button", { name: "Change folder" }));
    await waitFor(() => expect(screen.getByRole("textbox", { name: "Install folder" })).toHaveValue("D:\\Games\\13thPandemic"));
    fireEvent.click(screen.getByRole("button", { name: "Install" }));
    await waitFor(() => expect(callsOf("choose_install_root")).toStrictEqual([["choose_install_root", { path: "D:\\Games\\13thPandemic" }]]));
  });

  it("a refused install folder alerts once and keeps the first-run chooser", async () => {
    mockPack({ overrides: { choose_install_root: () => Promise.reject("The install folder must be empty") } });
    render(<App />);
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Install" })));
    fireEvent.click(screen.getByRole("button", { name: "Install" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Install failed: The install folder must be empty");
    expect(screen.getAllByRole("alert")).toHaveLength(1);
    expect(callsOf("sync_pack")).toHaveLength(0);
    await waitFor(() => expect(screen.getByRole("textbox", { name: "Install folder" })).toHaveValue(DEFAULT_ROOT));
  });

  it("shows an accessible progressbar with phase, sizes, file counts and ETA while updating", async () => {
    const sync = deferred<unknown>();
    mockPack({ state: installedState, update: behind, overrides: { sync_pack: () => sync.promise } });
    const now = vi.spyOn(Date, "now");
    try {
      render(<App />);
      await waitFor(() => expect(listeners["pack-sync-progress"]).toBeDefined());
      // Events outside a pack operation are ignored.
      emitProgress({ phase: "downloading", doneBytes: 1, totalBytes: 2, doneFiles: 1, totalFiles: 2 });
      await waitFor(() => expectActionable(screen.getByRole("button", { name: "Update" })));
      expect(screen.queryByRole("progressbar")).not.toBeInTheDocument();
      expect(screen.getByText("A modpack update is available. Update before playing.")).toBeInTheDocument();
      expect(screen.getByText("Download size: about 48.3 MB")).toBeInTheDocument();

      fireEvent.click(screen.getByRole("button", { name: "Update" }));
      const bar = await screen.findByRole("progressbar", { name: "Updating the modpack" });
      expect(screen.getByRole("button", { name: "Updating..." })).toHaveAttribute("aria-busy", "true");
      expect(screen.getByText("Starting…")).toBeInTheDocument();

      now.mockReturnValue(1_000);
      emitProgress({ phase: "scanning", doneBytes: 0, totalBytes: 0, doneFiles: 0, totalFiles: 0 });
      expect(bar).not.toHaveAttribute("aria-valuenow");
      expect(screen.getByText("Checking installed files")).toBeInTheDocument();

      now.mockReturnValue(2_000);
      emitProgress({ phase: "downloading", doneBytes: 0, totalBytes: 48_300_000, doneFiles: 0, totalFiles: 3000 });
      expect(bar).toHaveAttribute("aria-valuenow", "0");
      now.mockReturnValue(12_000);
      emitProgress({ phase: "downloading", doneBytes: 24_150_000, totalBytes: 48_300_000, doneFiles: 1500, totalFiles: 3000 });
      expect(bar).toHaveAttribute("aria-valuenow", "50");
      expect(bar).toHaveAttribute("aria-valuemin", "0");
      expect(bar).toHaveAttribute("aria-valuemax", "100");
      expect(screen.getByText("Downloading · 24.1 MB of 48.3 MB · 1,500 of 3,000 files · about 10 s left")).toBeInTheDocument();
      expect(bar.getAttribute("aria-valuetext")).toBe("50% · Downloading · 24.1 MB of 48.3 MB · 1,500 of 3,000 files · about 10 s left");

      now.mockReturnValue(13_000);
      emitProgress({ phase: "weird", doneBytes: 0, totalBytes: 0, doneFiles: 2, totalFiles: 4 });
      expect(screen.getByText("Working · 2 of 4 files")).toBeInTheDocument();

      await act(async () => sync.resolve({ release: "r43", downloadedBytes: 48_300_000, files: 37 }));
      expect(screen.queryByRole("progressbar")).not.toBeInTheDocument();
      expect(callsOf("sync_pack")).toStrictEqual([["sync_pack"]]);
      fireEvent.click(screen.getByTitle("Show Settings & Console"));
      expect(logText()).toContain("Updated to release r43: 48.3 MB downloaded, 37 files written.");
    } finally {
      now.mockRestore();
    }
  });

  it("Cancel calls cancel_sync with no payload and treats the cancellation as a log entry, not an error", async () => {
    const sync = deferred<unknown>();
    mockPack({ overrides: { sync_pack: () => sync.promise, cancel_sync: () => Promise.resolve(undefined) } });
    render(<App />);
    // Flaked before: `toBeEnabled()` matched the busy Install of the initial refresh, whose
    // click is ignored. `expectActionable` waits for the settled button; 3 s for load.
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Install" })), { timeout: 3_000 });
    fireEvent.click(screen.getByRole("button", { name: "Install" }));
    const cancel = await screen.findByRole("button", { name: "Cancel" });
    fireEvent.click(cancel);
    expectBusyLocked(screen.getByRole("button", { name: "Cancelling…" }));
    fireEvent.click(screen.getByRole("button", { name: "Cancelling…" }));
    expect(callsOf("cancel_sync")).toStrictEqual([["cancel_sync"]]);
    await act(async () => sync.reject(NATIVE_CANCELLED));
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Install" })));
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    expect(screen.queryByRole("progressbar")).not.toBeInTheDocument();
    fireEvent.click(screen.getByTitle("Show Settings & Console"));
    expect(logText()).toContain("Install cancelled. Files downloaded so far are kept and reused by the next Install.");
    expect(logText()).not.toContain("Install failed");
  });

  it("an interrupted first install offers Install again and explains reuse", async () => {
    mockPack({ state: { ...installedState, installedRelease: null, inProgress: true } });
    render(<App />);
    expect(await screen.findByText("The last install did not finish. Click Install to continue; files already downloaded are reused.")).toBeInTheDocument();
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Install" })));
    // The folder is already configured: no chooser, and Install does not choose again.
    expect(screen.queryByRole("textbox", { name: "Install folder" })).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Install" }));
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Play" })));
    expect(callsOf("choose_install_root")).toHaveLength(0);
  });

  it("an interrupted update needs Update even when the channel reports up to date", async () => {
    mockPack({ state: { ...installedState, inProgress: true }, update: upToDate });
    render(<App />);
    expect(await screen.findByText("The last modpack update did not finish. Update the modpack before playing.")).toBeInTheDocument();
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Update" })));
    expect(screen.queryByRole("button", { name: "Play" })).not.toBeInTheDocument();
  });

  it.each([
    ["with the new skippedLinks field", { copiedFiles: 6, copiedBytes: 3_000_000, skippedLinks: 2 }, true],
    ["without skippedLinks (Task 4 shape)", { copiedFiles: 6, copiedBytes: 3_000_000 }, false],
    ["with skippedLinks: 0", { copiedFiles: 6, copiedBytes: 3_000_000, skippedLinks: 0 }, false],
  ] as const)("first run with a Workshop copy imports then syncs %s", async (_label, imported, skippedLogged) => {
    const importProgress = () => emitProgress({ phase: "import", doneBytes: 1_500_000, totalBytes: 3_000_000, doneFiles: 3, totalFiles: 6 });
    mockPack({
      state: { ...firstRunState, legacyWorkshopPath: LEGACY },
      overrides: {
        import_workshop: () => { importProgress(); return Promise.resolve(imported); },
      },
    });
    render(<App />);
    const importButton = await screen.findByRole("button", { name: "Import from Steam Workshop copy" });
    expect(screen.getByText(/You can unsubscribe from the\s+Workshop item in Steam|Afterwards you can unsubscribe/)).toBeInTheDocument();
    expect(screen.getByText(LEGACY)).toBeInTheDocument();
    await waitFor(() => expectActionable(importButton));
    fireEvent.click(importButton);
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Play" })));
    expect(callsOf("choose_install_root")).toStrictEqual([["choose_install_root", { path: DEFAULT_ROOT }]]);
    expect(callsOf("import_workshop")).toStrictEqual([["import_workshop"]]);
    expect(callsOf("sync_pack")).toStrictEqual([["sync_pack"]]);
    const commands = invokeMock.mock.calls.map(([command]) => command as string);
    expect(commands.indexOf("choose_install_root")).toBeLessThan(commands.indexOf("import_workshop"));
    expect(commands.indexOf("import_workshop")).toBeLessThan(commands.indexOf("sync_pack"));
    // The Workshop copy is never the target of a maintenance or preference command.
    for (const [command, payload] of invokeMock.mock.calls) {
      if (command === "restore_optimizations" || command === "get_optimization_status") continue;
      expect(payload).not.toStrictEqual(expect.objectContaining({ workshopPath: LEGACY }));
    }
    fireEvent.click(screen.getByTitle("Show Settings & Console"));
    expect(logText()).toContain("Imported 6 files (3.0 MB) from the Steam Workshop copy.");
    // FR-12: the unsubscribe advice warns what unsubscribing deletes; shown on screen and logged.
    const warning = "You can then unsubscribe from the Steam Workshop item, but unsubscribing deletes the Workshop copy, including its saves (they were copied into the install folder) and anything you play there after this import.";
    if (skippedLogged) {
      expect(logText()).toContain("Skipped 2 linked files or folders");
      // The count comes before the unsubscribe advice, in the same line.
      const advice = "The modpack now runs from the install folder. 2 linked files or folders in the Workshop copy were not copied: copy anything you still need from them first. " + warning;
      expect(logText()).toContain(advice);
      expect(within(screen.getByRole("region", { name: "PZ 13th Pandemic" })).getByText(advice)).toBeInTheDocument();
    } else {
      const advice = "The modpack now runs from the install folder. " + warning;
      expect(logText()).toContain(advice);
      expect(within(screen.getByRole("region", { name: "PZ 13th Pandemic" })).getByText(advice)).toBeInTheDocument();
      expect(logText()).not.toContain("Skipped");
      expect(logText()).not.toContain("were not copied");
    }
  });

  it("shows import progress with the import phase", async () => {
    const importing = deferred<unknown>();
    mockPack({ state: { ...firstRunState, legacyWorkshopPath: LEGACY }, overrides: { import_workshop: () => importing.promise } });
    render(<App />);
    const importButton = await screen.findByRole("button", { name: "Import from Steam Workshop copy" });
    await waitFor(() => expectActionable(importButton));
    fireEvent.click(importButton);
    const bar = await screen.findByRole("progressbar", { name: "Importing the modpack" });
    emitProgress({ phase: "import", doneBytes: 750_000, totalBytes: 3_000_000, doneFiles: 1, totalFiles: 6 });
    expect(bar).toHaveAttribute("aria-valuenow", "25");
    expect(screen.getByText("Copying from the Steam Workshop copy · 750 KB of 3.0 MB · 1 of 6 files")).toBeInTheDocument();
    await act(async () => importing.reject(IMPORT_CANCELLED));
    await waitFor(() => expect(screen.queryByRole("progressbar")).not.toBeInTheDocument());
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("a refused import offers the restore on the old Workshop copy, then imports again", async () => {
    let applied = true;
    mockPack({
      state: { ...firstRunState, legacyWorkshopPath: LEGACY },
      overrides: {
        import_workshop: () => applied ? Promise.reject(OPTIMIZATION_APPLIED) : Promise.resolve({ copiedFiles: 6, copiedBytes: 3_000_000, skippedLinks: 0 }),
        restore_optimizations: () => { applied = false; return Promise.resolve({ restored: true, files: 7 }); },
      },
    });
    render(<App />);
    const importButton = await screen.findByRole("button", { name: "Import from Steam Workshop copy" });
    await waitFor(() => expectActionable(importButton));
    expect(screen.queryByRole("button", { name: "Restore original game files on the old Workshop copy" })).not.toBeInTheDocument();
    fireEvent.click(importButton);
    expect(await screen.findByRole("alert")).toHaveTextContent("Import failed: " + OPTIMIZATION_APPLIED_TEXT);
    expect(screen.getByRole("alert").textContent).not.toContain("[E_");
    expect(callsOf("sync_pack")).toHaveLength(0);
    const restore = await screen.findByRole("button", { name: "Restore original game files on the old Workshop copy" });
    await waitFor(() => expectActionable(restore));
    // The root was stored by the first attempt. Settings offers the same restore-only action
    // for the old copy; its Delete actions target only the install folder (M-8).
    fireEvent.click(screen.getByTitle("Show Settings & Console"));
    const settings = within(await screen.findByRole("complementary"));
    expect(settings.getByRole("button", { name: "Restore original game files on the old Workshop copy" })).toBeInTheDocument();
    expect(settings.getByText(LEGACY)).toBeInTheDocument();
    for (const button of settings.getAllByRole("button", { name: /Delete/ })) expect(button.textContent).not.toMatch(/Workshop/);
    fireEvent.click(screen.getByRole("button", { name: "Close Settings" }));
    await waitFor(() => expect(screen.queryByRole("complementary")).not.toBeInTheDocument());
    fireEvent.click(restore);
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Play" })));
    expect(callsOf("restore_optimizations")).toStrictEqual([["restore_optimizations", { workshopPath: LEGACY }]]);
    expect(callsOf("import_workshop")).toHaveLength(2);
    expect(callsOf("choose_install_root")).toHaveLength(1);
    expect(callsOf("sync_pack")).toStrictEqual([["sync_pack"]]);
    expect(callsOf("delete_data")).toHaveLength(0);
    expect(callsOf("delete_everything")).toHaveLength(0);
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("a cancelled restore on the old Workshop copy is logged and does not import again", async () => {
    mockPack({
      state: { ...firstRunState, legacyWorkshopPath: LEGACY },
      overrides: {
        import_workshop: () => Promise.reject(OPTIMIZATION_APPLIED),
        restore_optimizations: () => Promise.reject(NATIVE_CANCELLED),
      },
    });
    render(<App />);
    const importButton = await screen.findByRole("button", { name: "Import from Steam Workshop copy" });
    await waitFor(() => expectActionable(importButton));
    fireEvent.click(importButton);
    const restore = await screen.findByRole("button", { name: "Restore original game files on the old Workshop copy" });
    await waitFor(() => expectActionable(restore));
    fireEvent.click(restore);
    await waitFor(() => expect(callsOf("restore_optimizations")).toHaveLength(1));
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Restore original game files on the old Workshop copy" })));
    expect(callsOf("import_workshop")).toHaveLength(1);
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    fireEvent.click(screen.getByTitle("Show Settings & Console"));
    expect(logText()).toContain("Restore original game files cancelled; no files were changed.");
  });

  // ---- Fix round 1 (Task 5 review): codes, checking, focus, cancel, legacy restore, repair ----

  it("I-1: an installed player sees a checking state, never Install or the first-run panel, until the check settles", async () => {
    const check = deferred<unknown>();
    mockPack({ state: { ...installedState, legacyWorkshopPath: LEGACY }, update: upToDate, overrides: { check_pack_update: () => check.promise } });
    render(<App />);
    await waitFor(() => expect(callsOf("check_pack_update")).toHaveLength(1));
    expect(await screen.findByText("Checking the modpack…")).toBeInTheDocument();
    const main = screen.getByRole("button", { name: "Checking..." });
    expect(main).toHaveAttribute("aria-busy", "true");
    expect(screen.queryByRole("button", { name: "Install" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Import from Steam Workshop copy" })).not.toBeInTheDocument();
    expect(screen.queryByRole("textbox", { name: "Install folder" })).not.toBeInTheDocument();
    expect(screen.queryByText(/not installed/i)).not.toBeInTheDocument();
    await act(async () => check.resolve(upToDate));
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Play" })));
  });

  it("FF-1: from the first render an installed player never sees Install while the launcher check is pending", async () => {
    const launcherCheck = deferred<null>();
    checkMock.mockReturnValue(launcherCheck.promise);
    mockPack({ state: installedState, update: upToDate });
    render(<App />);
    // The very first render, before any effect settled.
    expect(screen.queryByRole("button", { name: "Install" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Checking..." })).toBeInTheDocument();
    expect(screen.getByText("Checking the modpack…")).toBeInTheDocument();
    await waitFor(() => expect(checkMock).toHaveBeenCalledTimes(1));
    expect(callsOf("get_install_state")).toHaveLength(0);
    expect(screen.queryByRole("button", { name: "Install" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Checking..." })).toHaveAttribute("aria-busy", "true");
    await act(async () => launcherCheck.resolve(null));
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Play" })));
  });

  it("FF-5: a Cancel sent before native registered the sync is re-sent once per phase when progress arrives", async () => {
    const sync = deferred<unknown>();
    mockPack({ state: installedState, update: behind, overrides: { sync_pack: () => sync.promise } });
    render(<App />);
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Update" })));
    fireEvent.click(screen.getByRole("button", { name: "Update" }));
    fireEvent.click(await screen.findByRole("button", { name: "Cancel" }));
    expect(callsOf("cancel_sync")).toHaveLength(1);
    // Native had not begun yet, so that cancel was a no-op there; progress proves it has now.
    emitProgress({ phase: "checking", doneBytes: 0, totalBytes: 0, doneFiles: 0, totalFiles: 0 });
    await waitFor(() => expect(callsOf("cancel_sync")).toHaveLength(2));
    emitProgress({ phase: "checking", doneBytes: 0, totalBytes: 0, doneFiles: 0, totalFiles: 0 });
    expect(callsOf("cancel_sync")).toHaveLength(2);
    emitProgress({ phase: "downloading", doneBytes: 1, totalBytes: 10, doneFiles: 0, totalFiles: 1 });
    await waitFor(() => expect(callsOf("cancel_sync")).toHaveLength(3));
    await act(async () => sync.reject(NATIVE_CANCELLED));
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Update" })));
    // Without a Cancel, progress never sends cancel_sync.
    const second = deferred<unknown>();
    mockPack({ state: installedState, update: behind, overrides: { sync_pack: () => second.promise } });
    fireEvent.click(screen.getByRole("button", { name: "Update" }));
    await screen.findByRole("button", { name: "Cancel" });
    const before = callsOf("cancel_sync").length;
    emitProgress({ phase: "checking", doneBytes: 0, totalBytes: 0, doneFiles: 0, totalFiles: 0 });
    expect(callsOf("cancel_sync")).toHaveLength(before);
    await act(async () => second.resolve({ release: "r43", downloadedBytes: 1, files: 1 }));
  });

  it("FF-4: Verify files started from Settings shows its progress and Cancel inside Settings", async () => {
    const verify = deferred<unknown>();
    mockPack({ state: installedState, update: upToDate, overrides: { verify_pack: () => verify.promise } });
    render(<App />);
    await openSettings();
    const settings = screen.getByRole("complementary");
    fireEvent.click(within(settings).getByRole("button", { name: "Verify files" }));
    const bar = await within(settings).findByRole("progressbar", { name: "Verifying files" });
    const cancel = within(settings).getByRole("button", { name: "Cancel" });
    // Exactly one progress panel (none hidden behind Settings in the main panel).
    expect(screen.getAllByRole("progressbar")).toHaveLength(1);
    emitProgress({ phase: "scanning", doneBytes: 5, totalBytes: 10, doneFiles: 1, totalFiles: 2 });
    expect(bar).toHaveAttribute("aria-valuenow", "50");
    cancel.focus();
    fireEvent.click(cancel);
    expect(callsOf("cancel_sync")).toHaveLength(1);
    await act(async () => verify.reject(NATIVE_CANCELLED));
    await waitFor(() => expect(within(settings).queryByRole("progressbar")).not.toBeInTheDocument());
    // The focused Cancel unmounted inside Settings: focus stays in Settings (its Close button).
    await waitFor(() => expect(within(settings).getByRole("button", { name: "Close Settings" })).toHaveFocus());
    // Closing Settings shows the main panel again without a stale progress panel.
    fireEvent.click(within(settings).getByRole("button", { name: "Close Settings" }));
    expect(screen.queryByRole("progressbar")).not.toBeInTheDocument();
  });

  it("I-1: a Refresh keeps Play on screen while the update check is pending", async () => {
    let pending: Deferred<unknown> | null = null;
    mockPack({ state: installedState, update: offlineUpdate, overrides: { check_pack_update: () => pending ? pending.promise : Promise.resolve(offlineUpdate) } });
    render(<App />);
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Play" })));
    pending = deferred<unknown>();
    fireEvent.click(screen.getByRole("button", { name: MAIN_REFRESH }));
    await waitFor(() => expect(callsOf("check_pack_update")).toHaveLength(2));
    expect(screen.getByRole("button", { name: "Play" })).toHaveAttribute("aria-busy", "true");
    expect(screen.queryByRole("button", { name: "Install" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Checking..." })).not.toBeInTheDocument();
    await act(async () => pending?.resolve(upToDate));
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Play" })));
  });

  it("I-2: focus moves to the main button when Import unmounts and when Cancel unmounts", async () => {
    const sync = deferred<unknown>();
    mockPack({
      state: { ...firstRunState, legacyWorkshopPath: LEGACY },
      overrides: { import_workshop: () => Promise.resolve({ copiedFiles: 1, copiedBytes: 10, skippedLinks: 0 }), sync_pack: () => sync.promise },
    });
    render(<App />);
    const importButton = await screen.findByRole("button", { name: "Import from Steam Workshop copy" });
    await waitFor(() => expectActionable(importButton));
    importButton.focus();
    fireEvent.click(importButton);
    const cancel = await screen.findByRole("button", { name: "Cancel" });
    expect(importButton).not.toBeInTheDocument();
    const main = screen.getByRole("button", { name: "Updating..." });
    await waitFor(() => expect(main).toHaveFocus());
    cancel.focus();
    fireEvent.click(cancel);
    await act(async () => sync.reject(NATIVE_CANCELLED));
    await waitFor(() => expect(screen.queryByRole("progressbar")).not.toBeInTheDocument());
    expect(cancel).not.toBeInTheDocument();
    await waitFor(() => expect(screen.getByRole("button", { name: "Install" })).toHaveFocus());
  });

  it("I-2: focus moves to the main button when the restore button unmounts as the import starts", async () => {
    let applied = true;
    const importing = deferred<unknown>();
    mockPack({
      state: { ...firstRunState, legacyWorkshopPath: LEGACY },
      overrides: {
        import_workshop: () => applied ? Promise.reject(OPTIMIZATION_APPLIED) : importing.promise,
        restore_optimizations: () => { applied = false; return Promise.resolve({ restored: true, files: 7 }); },
      },
    });
    render(<App />);
    const importButton = await screen.findByRole("button", { name: "Import from Steam Workshop copy" });
    await waitFor(() => expectActionable(importButton));
    fireEvent.click(importButton);
    const restore = await screen.findByRole("button", { name: "Restore original game files on the old Workshop copy" });
    await waitFor(() => expectActionable(restore));
    restore.focus();
    fireEvent.click(restore);
    await screen.findByRole("progressbar", { name: "Importing the modpack" });
    expect(restore).not.toBeInTheDocument();
    await waitFor(() => expect(screen.getByRole("button", { name: "Updating..." })).toHaveFocus());
    await act(async () => importing.reject(IMPORT_CANCELLED));
  });

  it("N-5: focus reaches the main button after restore then import when the restored copy reports clean", async () => {
    let applied = true;
    const importing = deferred<unknown>();
    mockPack({
      state: { ...firstRunState, legacyWorkshopPath: LEGACY },
      overrides: {
        import_workshop: () => applied ? Promise.reject(OPTIMIZATION_APPLIED) : importing.promise,
        restore_optimizations: () => { applied = false; return Promise.resolve({ restored: true, files: 7 }); },
        // Production behaviour: after the restore the old copy reports not_applied, so the
        // restore button unmounts before the import starts.
        get_optimization_status: payload => (payload as { workshopPath: string }).workshopPath === LEGACY
          ? Promise.resolve({ ...optimizationStatus, state: applied ? "applied" : "not_applied", files: applied ? 7 : 0 })
          : undefined,
      },
    });
    render(<App />);
    const importButton = await screen.findByRole("button", { name: "Import from Steam Workshop copy" });
    await waitFor(() => expectActionable(importButton));
    fireEvent.click(importButton);
    const restore = await screen.findByRole("button", { name: "Restore original game files on the old Workshop copy" });
    await waitFor(() => expectActionable(restore));
    restore.focus();
    fireEvent.click(restore);
    await screen.findByRole("progressbar", { name: "Importing the modpack" });
    expect(restore).not.toBeInTheDocument();
    expect(callsOf("get_optimization_status")).toContainEqual(["get_optimization_status", { workshopPath: LEGACY }]);
    await waitFor(() => expect(screen.getByRole("button", { name: "Updating..." })).toHaveFocus());
    await act(async () => importing.reject(IMPORT_CANCELLED));
  });

  it("I-3: a Cancel that lands while the import finishes never starts sync_pack and always resets Cancelling", async () => {
    const importing = deferred<unknown>();
    mockPack({
      state: { ...firstRunState, legacyWorkshopPath: LEGACY },
      overrides: { import_workshop: () => importing.promise, cancel_sync: () => Promise.resolve(undefined) },
    });
    render(<App />);
    const importButton = await screen.findByRole("button", { name: "Import from Steam Workshop copy" });
    await waitFor(() => expectActionable(importButton));
    fireEvent.click(importButton);
    fireEvent.click(await screen.findByRole("button", { name: "Cancel" }));
    expect(callsOf("cancel_sync")).toStrictEqual([["cancel_sync"]]);
    // Native finished the copy before it reached a cancel check.
    await act(async () => importing.resolve({ copiedFiles: 6, copiedBytes: 3_000_000, skippedLinks: 0 }));
    await waitFor(() => expect(screen.queryByRole("progressbar")).not.toBeInTheDocument());
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Install" })));
    expect(callsOf("sync_pack")).toHaveLength(0);
    expect(screen.queryByRole("button", { name: "Cancelling…" })).not.toBeInTheDocument();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    fireEvent.click(screen.getByTitle("Show Settings & Console"));
    expect(logText()).toContain("Import cancelled. Files copied so far stay in the install folder");
    expect(logText()).not.toContain("Import failed");
  });

  it("I-4: Settings offers the restore on the old Workshop copy whenever its status is applied", async () => {
    let legacyApplied = true;
    mockPack({
      state: { ...installedState, legacyWorkshopPath: LEGACY },
      update: upToDate,
      overrides: {
        get_optimization_status: payload => Promise.resolve((payload as { workshopPath: string }).workshopPath === LEGACY
          ? { ...optimizationStatus, state: legacyApplied ? "applied" : "not_applied", files: legacyApplied ? 7 : 0 }
          : { ...optimizationStatus, state: "not_applied", files: 0 }),
        restore_optimizations: () => { legacyApplied = false; return Promise.resolve({ restored: true, files: 7 }); },
      },
    });
    render(<App />);
    await openSettings();
    expect(callsOf("get_optimization_status")).toContainEqual(["get_optimization_status", { workshopPath: LEGACY }]);
    const restore = screen.getByRole("button", { name: "Restore original game files on the old Workshop copy" });
    expect(screen.getByText(/still has optimizations applied/)).toBeInTheDocument();
    fireEvent.click(restore);
    await waitFor(() => expect(screen.queryByRole("button", { name: "Restore original game files on the old Workshop copy" })).not.toBeInTheDocument());
    expect(callsOf("restore_optimizations")).toStrictEqual([["restore_optimizations", { workshopPath: LEGACY }]]);
    // Restore only: no import, no other command on the old copy.
    expect(callsOf("import_workshop")).toHaveLength(0);
    for (const [command, payload] of invokeMock.mock.calls) {
      if (command === "restore_optimizations" || command === "get_optimization_status") continue;
      expect(payload).not.toStrictEqual(expect.objectContaining({ workshopPath: LEGACY }));
    }
    expect(logText()).toContain("Restored the original game files from the old Steam Workshop copy (7 files).");
    expect(logText()).not.toContain("Importing again");
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("FF-3: after a successful restore from Settings, focus moves to Settings' Close button", async () => {
    let legacyApplied = true;
    mockPack({
      state: { ...installedState, legacyWorkshopPath: LEGACY },
      update: upToDate,
      overrides: {
        get_optimization_status: payload => Promise.resolve((payload as { workshopPath: string }).workshopPath === LEGACY
          ? { ...optimizationStatus, state: legacyApplied ? "applied" : "not_applied", files: legacyApplied ? 7 : 0 }
          : { ...optimizationStatus, state: "not_applied", files: 0 }),
        restore_optimizations: () => { legacyApplied = false; return Promise.resolve({ restored: true, files: 7 }); },
      },
    });
    render(<App />);
    await openSettings();
    const restore = screen.getByRole("button", { name: "Restore original game files on the old Workshop copy" });
    restore.focus();
    fireEvent.click(restore);
    await waitFor(() => expect(restore).not.toBeInTheDocument());
    await waitFor(() => expect(screen.getByRole("button", { name: "Close Settings" })).toHaveFocus());
  });

  it("I-4: an Apply refused with E_WORKSHOP_OPTIMIZED offers the restore in Settings", async () => {
    mockPack({
      state: { ...installedState, legacyWorkshopPath: LEGACY },
      update: upToDate,
      overrides: {
        apply_optimizations: () => Promise.reject(nativeError("E_WORKSHOP_OPTIMIZED", "The Steam Workshop copy still has optimizations applied to the game folder. Restore the original game files from the Workshop copy first, then apply again.")),
      },
    });
    render(<App />);
    await openSettings();
    expect(screen.queryByRole("button", { name: "Restore original game files on the old Workshop copy" })).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Apply Optimization" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Apply Optimization failed: The Steam Workshop copy still has optimizations applied");
    expect(screen.getByRole("alert").textContent).not.toContain("E_WORKSHOP_OPTIMIZED");
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Restore original game files on the old Workshop copy" })));
  });

  it("I-5/M-1: only E_CANCELLED is a cancel; the old uncoded cancel text and a failure racing Cancel both alert", async () => {
    const sync = deferred<unknown>();
    mockPack({ state: installedState, update: behind, overrides: { sync_pack: () => sync.promise, cancel_sync: () => Promise.resolve(undefined) } });
    render(<App />);
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Update" })));
    fireEvent.click(screen.getByRole("button", { name: "Update" }));
    fireEvent.click(await screen.findByRole("button", { name: "Cancel" }));
    await act(async () => sync.reject(nativeError("E_PACK_INTEGRITY", "Pack verification failed: bad signature")));
    expect(await screen.findByRole("alert")).toHaveTextContent("Update failed: Pack verification failed: bad signature");
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Update" })));
    expect(screen.queryByRole("button", { name: "Cancelling…" })).not.toBeInTheDocument();

    // Wording no longer matters: the uncoded legacy text is an ordinary failure.
    invokeMock.mockImplementationOnce(() => Promise.reject("Operation cancelled; no files were changed"));
    fireEvent.click(screen.getByRole("button", { name: "Update" }));
    await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent("Update failed: Operation cancelled; no files were changed"));
  });

  it("M-3: a cancelled update logs launcher wording, not the native 'no files were changed'", async () => {
    const sync = deferred<unknown>();
    mockPack({ state: installedState, update: behind, overrides: { sync_pack: () => sync.promise, cancel_sync: () => Promise.resolve(undefined) } });
    render(<App />);
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Update" })));
    fireEvent.click(screen.getByRole("button", { name: "Update" }));
    fireEvent.click(await screen.findByRole("button", { name: "Cancel" }));
    await act(async () => sync.reject(NATIVE_CANCELLED));
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Update" })));
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    fireEvent.click(screen.getByTitle("Show Settings & Console"));
    expect(logText()).toContain("Update cancelled. Files downloaded so far are kept; Update again to finish before playing.");
    expect(logText()).not.toContain("no files were changed");
  });

  it("I-6: a failed reload after an install leaves a recoverable state with a main-panel Refresh and an alert", async () => {
    let broken = false;
    mockPack({
      overrides: {
        get_install_state: () => broken ? Promise.reject(nativeError("E_PACK_INTEGRITY", "installed.json is corrupt")) : Promise.resolve(firstRunState),
        sync_pack: () => { broken = true; return Promise.resolve({ release: "r42", downloadedBytes: 1, files: 1 }); },
      },
    });
    render(<App />);
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Install" })));
    fireEvent.click(screen.getByRole("button", { name: "Install" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Could not read the modpack install: installed.json is corrupt");
    expect(screen.getAllByRole("alert")).toHaveLength(1);
    expect(screen.getByText("The launcher could not read the modpack install. Click Refresh to try again.")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Updating..." })).not.toBeInTheDocument();
    expect(screen.queryByRole("progressbar")).not.toBeInTheDocument();
    const refresh = screen.getByRole("button", { name: MAIN_REFRESH });
    await waitFor(() => expectActionable(refresh));
    broken = false;
    fireEvent.click(refresh);
    await waitFor(() => expect(screen.queryByRole("alert")).not.toBeInTheDocument());
    expect(callsOf("get_install_state").length).toBeGreaterThanOrEqual(3);
  });

  const repairUpdate = { ...upToDate, needsRepair: true } as const;

  it("needsRepair: shows Repair, runs verify_pack with exact IPC, then Play", async () => {
    mockPack({ state: installedState, update: repairUpdate });
    render(<App />);
    expect(await screen.findByText("Delete Data or Delete Everything removed modpack files. Click Repair to restore them before playing.")).toBeInTheDocument();
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Repair" })));
    expect(screen.queryByRole("button", { name: "Play" })).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Repair" }));
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Play" })));
    expect(callsOf("verify_pack")).toStrictEqual([["verify_pack"]]);
    expect(callsOf("sync_pack")).toHaveLength(0);
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("M-7: an interrupted update offline disables Update and asks for a connection", async () => {
    mockPack({ state: { ...installedState, inProgress: true }, update: offlineUpdate });
    render(<App />);
    expect(await screen.findByText("The last modpack update did not finish and the update server is unreachable. Check your connection, then click Refresh.")).toBeInTheDocument();
    await waitFor(() => expectActionable(screen.getByRole("button", { name: MAIN_REFRESH })));
    expect(screen.getByRole("button", { name: "Update" })).toBeDisabled();
  });

  it("needsRepair offline: Repair is disabled and the message asks for a connection", async () => {
    mockPack({ state: installedState, update: { ...offlineUpdate, needsRepair: true } });
    render(<App />);
    expect(await screen.findByText(/Repair needs the update server/)).toBeInTheDocument();
    await waitFor(() => expectActionable(screen.getByRole("button", { name: MAIN_REFRESH })));
    expect(screen.getByRole("button", { name: "Repair" })).toBeDisabled();
  });

  it("needsRepair: a successful Delete Data re-checks and offers Repair; a refused Play does too", async () => {
    let update: Record<string, unknown> = upToDate;
    mockPack({
      state: installedState,
      update: upToDate,
      overrides: {
        check_pack_update: () => Promise.resolve(update),
        delete_data: () => { update = repairUpdate; return Promise.resolve({ removed: 3 }); },
      },
    });
    render(<App />);
    await openSettings();
    fireEvent.click(screen.getByRole("button", { name: "Delete Data" }));
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Repair" })));
    expect(callsOf("delete_data")).toStrictEqual([["delete_data", { workshopPath: ROOT }]]);
    expect(logText()).toContain("Delete Data completed. Removed 3 items.");
    fireEvent.click(screen.getByRole("button", { name: "Close Settings" }));

    // Native refuses Play with E_NEEDS_REPAIR (e.g. another window deleted): the re-check offers Repair.
    update = upToDate;
    fireEvent.click(screen.getByRole("button", { name: "Repair" }));
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Play" })));
    invokeMock.mockImplementation((command: string) => {
      if (command === "play") { update = repairUpdate; return Promise.reject(nativeError("E_NEEDS_REPAIR", "Delete Data or Delete Everything removed modpack files. Repair the modpack (Verify files) before playing.")); }
      if (command === "check_pack_update") return Promise.resolve(update);
      if (command === "get_install_state") return Promise.resolve(installedState);
      if (command === "get_launcher_settings") return Promise.resolve({ useAgent: false, allocationGb: 8 });
      if (command === "get_optimization_status") return Promise.resolve(optimizationStatus);
      return Promise.resolve(undefined);
    });
    await clickPlay();
    expect(await screen.findByRole("alert")).toHaveTextContent("Play error: Delete Data or Delete Everything removed modpack files.");
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Repair" })));
  });

  it("M-2: Change folder stays available while nothing is installed, and Install stores the newly picked folder", async () => {
    let refuse = true;
    mockPack({
      overrides: {
        sync_pack: () => refuse ? Promise.reject(nativeError("E_OFFLINE", "Could not download the pack: connection refused")) : undefined,
      },
    });
    openMock.mockReset();
    openMock.mockResolvedValue("E:\\Games\\13thPandemic");
    render(<App />);
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Install" })));
    fireEvent.click(screen.getByRole("button", { name: "Install" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Install failed: Could not download the pack: connection refused");
    // The root is stored, nothing is installed: the chooser stays and shows the stored folder.
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Change folder" })));
    expect(screen.getByRole("textbox", { name: "Install folder" })).toHaveValue(DEFAULT_ROOT);
    // Retrying with the same folder does not choose again.
    fireEvent.click(screen.getByRole("button", { name: "Install" }));
    await waitFor(() => expect(callsOf("sync_pack")).toHaveLength(2));
    expect(callsOf("choose_install_root")).toHaveLength(1);
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Change folder" })));
    fireEvent.click(screen.getByRole("button", { name: "Change folder" }));
    await waitFor(() => expect(screen.getByRole("textbox", { name: "Install folder" })).toHaveValue("E:\\Games\\13thPandemic"));
    refuse = false;
    fireEvent.click(screen.getByRole("button", { name: "Install" }));
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Play" })));
    expect(callsOf("choose_install_root")).toStrictEqual([
      ["choose_install_root", { path: DEFAULT_ROOT }],
      ["choose_install_root", { path: "E:\\Games\\13thPandemic" }],
    ]);
    expect(screen.queryByRole("button", { name: "Change folder" })).not.toBeInTheDocument();
  });

  it("M-4: ignores a progress event that arrives after the command settled", async () => {
    const sync = deferred<unknown>();
    const reloadState = deferred<unknown>();
    let reloading = false;
    mockPack({
      state: installedState,
      update: behind,
      overrides: {
        sync_pack: () => { const promise = sync.promise; reloading = true; return promise; },
        get_install_state: () => reloading ? reloadState.promise : Promise.resolve(installedState),
      },
    });
    render(<App />);
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Update" })));
    fireEvent.click(screen.getByRole("button", { name: "Update" }));
    await screen.findByRole("progressbar");
    await act(async () => sync.resolve({ release: "r43", downloadedBytes: 1, files: 1 }));
    await waitFor(() => expect(screen.queryByRole("progressbar")).not.toBeInTheDocument());
    // The throttle's trailing event, during the reload.
    emitProgress({ phase: "done", doneBytes: 10, totalBytes: 10, doneFiles: 1, totalFiles: 1 });
    expect(screen.queryByRole("progressbar")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Cancel" })).not.toBeInTheDocument();
    await act(async () => reloadState.resolve(installedState));
  });

  it("M-5: percent is floored and small download sizes are shown in KB", async () => {
    const sync = deferred<unknown>();
    mockPack({ state: installedState, update: { ...behind, downloadBytes: 12_300 }, overrides: { sync_pack: () => sync.promise } });
    render(<App />);
    expect(await screen.findByText("Download size: about 13 KB")).toBeInTheDocument();
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Update" })));
    fireEvent.click(screen.getByRole("button", { name: "Update" }));
    const bar = await screen.findByRole("progressbar");
    emitProgress({ phase: "downloading", doneBytes: 995, totalBytes: 1000, doneFiles: 0, totalFiles: 0 });
    expect(bar).toHaveAttribute("aria-valuenow", "99");
    expect(screen.getByText("Downloading · 1 KB of 1 KB")).toBeInTheDocument();
    await act(async () => sync.resolve({ release: "r43", downloadedBytes: 1000, files: 1 }));
  });

  it("M-7: Install is disabled offline before the first install; Verify files is disabled offline but available on a rolled-back channel", async () => {
    mockPack({ update: { ...offlineUpdate, installedRelease: null } });
    const { unmount } = render(<App />);
    // Flaked before: `toBeEnabled()` matched the busy Refresh of the initial load, while
    // Install was still busy rather than disabled. 3 s for load.
    await waitFor(() => expectActionable(screen.getByRole("button", { name: MAIN_REFRESH })), { timeout: 3_000 });
    expect(screen.getByRole("button", { name: "Install" })).toBeDisabled();
    unmount();

    mockPack({ state: installedState, update: offlineUpdate });
    const offline = render(<App />);
    await openSettings();
    expect(screen.getByRole("button", { name: "Verify files" })).toBeDisabled();
    expect(screen.getByText("Verify files needs the update server. Check your connection, then Refresh.")).toBeInTheDocument();
    offline.unmount();

    // Native verifies against the installed release while the channel is rolled back.
    mockPack({ state: installedState, update: { channelRelease: "r41", installedRelease: "r42", upToDate: false, offline: false, downloadBytes: 0, channelOlder: true } });
    render(<App />);
    await openSettings();
    expect(screen.getByRole("button", { name: "Verify files" })).toBeEnabled();
    expect(screen.queryByText(/cannot be verified/)).not.toBeInTheDocument();
  });

  it("needsRepair on a rolled-back channel: Repair stays available (native repairs against the installed release)", async () => {
    mockPack({ state: installedState, update: { channelRelease: "r41", installedRelease: "r42", upToDate: false, offline: false, downloadBytes: 0, channelOlder: true, needsRepair: true } });
    render(<App />);
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Repair" })));
    fireEvent.click(screen.getByRole("button", { name: "Repair" }));
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Play" })));
    expect(callsOf("verify_pack")).toStrictEqual([["verify_pack"]]);
    expect(callsOf("sync_pack")).toHaveLength(0);
  });

  it("needsRepair from get_install_state offers Repair even when the update check fails", async () => {
    mockPack({ state: { ...installedState, needsRepair: true }, overrides: { check_pack_update: () => Promise.reject(nativeError("E_PACK_INTEGRITY", "bad channel")) } });
    render(<App />);
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Repair" })));
    expect(screen.queryByRole("button", { name: "Play" })).not.toBeInTheDocument();
  });

  it("offline with a complete install keeps Play available with a warning and no alert", async () => {
    mockPack({ state: installedState, update: offlineUpdate });
    render(<App />);
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Play" })));
    expect(screen.getByText("Couldn't reach the update server; you can still play the last installed version.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: MAIN_REFRESH })).toBeEnabled();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    expect(screen.queryByText(/Download size/)).not.toBeInTheDocument();
    fireEvent.click(screen.getByTitle("Show Settings & Console"));
    expect(screen.getByText("Unavailable (offline)")).toBeInTheDocument();
    expect(screen.getByText("r42")).toBeInTheDocument();
    fireEvent.click(screen.getAllByRole("button", { name: "Play" })[0]);
    await waitFor(() => expect(callsOf("play")).toStrictEqual([["play", { appid: "108600", workshopId: "3487726294", workshopPath: ROOT }]]));
  });

  it("offline before the first install explains the connection problem", async () => {
    mockPack({ update: { ...offlineUpdate, installedRelease: null } });
    render(<App />);
    expect(await screen.findByText("Couldn't reach the update server. Check your connection, then click Refresh.")).toBeInTheDocument();
    expect(screen.queryByText(/you can still play/)).not.toBeInTheDocument();
    expect(screen.queryByText(/Download size/)).not.toBeInTheDocument();
  });

  it.each([
    ["channelOlder: true", { channelRelease: "r41", installedRelease: "r42", upToDate: false, offline: false, downloadBytes: 0, channelOlder: true }],
    ["upToDate with channelOlder: false", { ...upToDate, channelOlder: false }],
  ] as const)("treats %s as ready: Play, no Update", async (_label, update) => {
    mockPack({ state: installedState, update });
    render(<App />);
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Play" })));
    expect(screen.queryByRole("button", { name: "Update" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: MAIN_REFRESH })).not.toBeInTheDocument();
  });

  it("shows install folder, installed and available releases and runs Verify files with exact IPC", async () => {
    const verify = deferred<unknown>();
    mockPack({ state: installedState, update: behind, overrides: { verify_pack: () => verify.promise } });
    render(<App />);
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Update" })));
    fireEvent.click(screen.getByTitle("Show Settings & Console"));
    await screen.findByRole("heading", { name: "Modpack" });
    expect(screen.getByText("Installed release").nextSibling).toHaveTextContent("r42");
    expect(screen.getByText("Available release").nextSibling).toHaveTextContent("r43");
    expect(screen.getByRole("textbox", { name: "Install Folder" })).toHaveValue(ROOT);
    fireEvent.click(screen.getByRole("button", { name: "Verify files" }));
    expectBusyLocked(screen.getByRole("button", { name: "Verifying…" }));
    for (const name of ["Delete Data", "Delete Everything", SETTINGS_REFRESH]) expect(screen.getByRole("button", { name })).toBeDisabled();
    expect(callsOf("verify_pack")).toStrictEqual([["verify_pack"]]);
    await act(async () => verify.resolve({ release: "r42", downloadedBytes: 1_200_000, files: 1 }));
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Verify files" })));
    expect(logText()).toContain("Verified release r42: 1.2 MB downloaded, 1 files written.");
  });

  it("disables Verify files and maintenance before an install folder exists", async () => {
    mockPack();
    render(<App />);
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Install" })));
    fireEvent.click(screen.getByTitle("Show Settings & Console"));
    await screen.findByRole("heading", { name: "Settings & Console" });
    for (const name of ["Verify files", "Delete Data", "Delete Everything", "Apply Optimization", "Open Install Folder", "Open Data Folder"]) {
      expect(screen.getByRole("button", { name })).toBeDisabled();
    }
    expect(screen.getByText("Not installed")).toBeInTheDocument();
  });

  it("a failed Verify alerts exactly once inside Settings while it is open", async () => {
    mockPack({ state: installedState, update: upToDate, overrides: { verify_pack: () => Promise.reject(new Error("disk full")) } });
    render(<App />);
    await openSettings();
    fireEvent.click(screen.getByRole("button", { name: "Verify files" }));
    await waitFor(() => expect(screen.getAllByRole("alert")).toHaveLength(1));
    expect(within(screen.getByRole("complementary")).getByRole("alert")).toHaveTextContent("Verify files failed: disk full");
  });

  it("re-checks after a natively refused Play so the main button offers Update", async () => {
    let published = upToDate as Record<string, unknown>;
    mockPack({
      state: installedState,
      update: upToDate,
      overrides: {
        check_pack_update: () => Promise.resolve(published),
        play: () => { published = behind; return Promise.reject("A modpack update is available (r42 installed, r43 published). Update before playing."); },
      },
    });
    render(<App />);
    await clickPlay();
    expect(await screen.findByRole("alert")).toHaveTextContent("Play error: A modpack update is available");
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Update" })));
    expect(screen.getAllByRole("alert")).toHaveLength(1);
  });

  it("a failed update check alerts once but leaves Play to the native gate", async () => {
    mockPack({ state: installedState, overrides: { check_pack_update: () => Promise.reject("channel signature is invalid") } });
    render(<App />);
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Play" })));
    expect(screen.getAllByRole("alert")).toHaveLength(1);
    expect(screen.getByRole("alert")).toHaveTextContent("Update check failed: channel signature is invalid");
  });

  it("an unreadable install state disables the main button and offers Refresh", async () => {
    let broken = true;
    mockPack({ state: installedState, update: upToDate, overrides: { get_install_state: () => broken ? Promise.reject("installed.json is corrupt") : Promise.resolve(installedState) } });
    render(<App />);
    expect(await screen.findByRole("alert")).toHaveTextContent("Could not read the modpack install: installed.json is corrupt");
    expect(screen.getByText("The launcher could not read the modpack install. Click Refresh to try again.")).toBeInTheDocument();
    // FF-1: never "Install" while the install state is unknown.
    expect(screen.getByRole("button", { name: "Unavailable" })).toBeDisabled();
    expect(screen.queryByRole("button", { name: "Install" })).not.toBeInTheDocument();
    broken = false;
    fireEvent.click(screen.getByRole("button", { name: MAIN_REFRESH }));
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Play" })));
  });

  it("keeps one progress listener under StrictMode and removes it on unmount", async () => {
    const active = new Map<string, Set<unknown>>();
    listenMock.mockImplementation((event: string, handler: (event: EventPayload) => void) => {
      const handlers = active.get(event) ?? new Set();
      handlers.add(handler);
      active.set(event, handlers);
      return Promise.resolve(() => { handlers.delete(handler); });
    });
    mockPack({ state: installedState, update: upToDate });
    const { unmount } = render(<StrictMode><App /></StrictMode>);
    await waitFor(() => expectActionable(screen.getByRole("button", { name: "Play" })));
    await waitFor(() => expect(active.get("pack-sync-progress")?.size).toBe(1));
    unmount();
    await waitFor(() => expect(active.get("pack-sync-progress")?.size).toBe(0));
  });

  it("logs a failed progress registration without blocking Play", async () => {
    listenMock.mockImplementation((event: string, handler: (event: EventPayload) => void) => {
      if (event === "pack-sync-progress") return Promise.reject(new Error("bridge down"));
      listeners[event] = handler;
      return Promise.resolve(() => { delete listeners[event]; });
    });
    mockPack({ state: installedState, update: upToDate });
    render(<App />);
    await openSettings();
    expect(logText()).toContain("Progress updates are unavailable: bridge down");
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  describe("launcher self-update", () => {
    type DownloadEvent = { event: "Started"; data: { contentLength?: number } } | { event: "Progress"; data: { chunkLength: number } } | { event: "Finished" };
    function fakeUpdate(options: { download?: (onEvent: (event: DownloadEvent) => void) => Promise<void>; install?: () => Promise<void> } = {}) {
      return {
        version: "0.5.0",
        currentVersion: "0.4.2",
        download: vi.fn(options.download ?? (async (onEvent: (event: DownloadEvent) => void) => {
          onEvent({ event: "Started", data: { contentLength: 4_000_000 } });
          onEvent({ event: "Progress", data: { chunkLength: 4_000_000 } });
          onEvent({ event: "Finished" });
        })),
        install: vi.fn(options.install ?? (() => Promise.resolve())),
        close: vi.fn(() => Promise.resolve()),
      };
    }
    const banner = () => screen.queryByRole("region", { name: "Launcher update" });

    it("checks for a launcher update once, with a 10 s timeout, before any pack check", async () => {
      const order: string[] = [];
      checkMock.mockImplementation(() => { order.push("launcher-check"); return Promise.resolve(null); });
      mockPack({ state: installedState, update: upToDate });
      const pack = invokeMock.getMockImplementation()!;
      invokeMock.mockImplementation((command: string, payload: unknown) => { order.push(command); return pack(command, payload); });
      render(<StrictMode><App /></StrictMode>);
      await waitFor(() => expectActionable(screen.getByRole("button", { name: "Play" })));
      expect(checkMock).toHaveBeenCalledTimes(1);
      expect(checkMock).toHaveBeenCalledWith({ timeout: 10_000 });
      expect(order[0]).toBe("launcher-check");
      expect(order.indexOf("get_install_state")).toBeGreaterThan(0);
      expect(banner()).not.toBeInTheDocument();
      fireEvent.click(screen.getByTitle("Show Settings & Console"));
      expect(logText()).toContain("The launcher is up to date.");
    });

    it("offers an available update without blocking the pack checks or Play", async () => {
      checkMock.mockResolvedValue(fakeUpdate());
      mockPack({ state: installedState, update: upToDate });
      render(<App />);
      const region = await screen.findByRole("region", { name: "Launcher update" });
      expect(region).toHaveTextContent("Launcher update 0.5.0 available");
      expect(within(region).getByRole("button", { name: "Update now" })).toBeEnabled();
      expect(within(region).getByRole("button", { name: "Later" })).toBeEnabled();
      await waitFor(() => expectActionable(screen.getByRole("button", { name: "Play" })));
      expect(callsOf("check_pack_update")).toHaveLength(1);
      expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    });

    it("Update now shows download progress, installs, relaunches and locks Play meanwhile", async () => {
      const download = deferred<void>();
      let emit: (event: DownloadEvent) => void = () => undefined;
      const update = fakeUpdate({ download: onEvent => { emit = onEvent; return download.promise; } });
      checkMock.mockResolvedValue(update);
      mockPack({ state: installedState, update: upToDate });
      render(<App />);
      await waitFor(() => expectActionable(screen.getByRole("button", { name: "Play" })));
      const updateNow = within(banner()!).getByRole("button", { name: "Update now" });
      updateNow.focus();
      fireEvent.click(updateNow);
      act(() => { emit({ event: "Started", data: { contentLength: 4_000_000 } }); emit({ event: "Progress", data: { chunkLength: 1_000_000 } }); });
      const bar = within(banner()!).getByRole("progressbar", { name: "Launcher update 0.5.0" });
      expect(bar).toHaveAttribute("aria-valuenow", "25");
      expect(banner()).toHaveTextContent("Downloading 1.0 MB of 4.0 MB");
      // The pressed button stays mounted and focused, announced busy.
      const busy = within(banner()!).getByRole("button", { name: "Updating…" });
      expectBusyLocked(busy);
      expect(busy).toHaveFocus();
      expect(within(banner()!).queryByRole("button", { name: "Later" })).not.toBeInTheDocument();
      // No Play (or any pack operation) while the launcher updates.
      expect(screen.getByRole("button", { name: "Play" })).toBeDisabled();
      await act(async () => { download.resolve(); });
      await waitFor(() => expect(relaunchMock).toHaveBeenCalledTimes(1));
      expect(update.install).toHaveBeenCalledTimes(1);
      expect(update.download.mock.invocationCallOrder[0]).toBeLessThan(update.install.mock.invocationCallOrder[0]);
      // The native probe runs after the download, immediately before install().
      const prepareIndex = invokeMock.mock.calls.findIndex(([command]) => command === "prepare_self_update");
      expect(prepareIndex).toBeGreaterThanOrEqual(0);
      expect(update.download.mock.invocationCallOrder[0]).toBeLessThan(invokeMock.mock.invocationCallOrder[prepareIndex]);
      expect(invokeMock.mock.invocationCallOrder[prepareIndex]).toBeLessThan(update.install.mock.invocationCallOrder[0]);
      expect(update.install.mock.invocationCallOrder[0]).toBeLessThan(relaunchMock.mock.invocationCallOrder[0]);
      expect(callsOf("play")).toHaveLength(0);
    });

    it("a failed install alerts, keeps the offer and leaves Play available", async () => {
      const update = fakeUpdate({ install: () => Promise.reject("signature mismatch") });
      checkMock.mockResolvedValue(update);
      mockPack({ state: installedState, update: upToDate });
      render(<App />);
      await waitFor(() => expectActionable(screen.getByRole("button", { name: "Play" })));
      fireEvent.click(within(banner()!).getByRole("button", { name: "Update now" }));
      expect(await screen.findByRole("alert")).toHaveTextContent("Launcher update failed: signature mismatch");
      expect(relaunchMock).not.toHaveBeenCalled();
      await waitFor(() => expectActionable(within(banner()!).getByRole("button", { name: "Update now" })));
      expect(screen.getByRole("button", { name: "Play" })).toBeEnabled();
    });

    it("a native refusal before install (e.g. after a webview reload) blocks the install", async () => {
      const update = fakeUpdate();
      checkMock.mockResolvedValue(update);
      mockPack({
        state: installedState, update: upToDate,
        overrides: { prepare_self_update: () => Promise.reject("[E_BUSY] Another launcher instance is using optimization or maintenance state; retry after it finishes") },
      });
      render(<App />);
      await waitFor(() => expectActionable(screen.getByRole("button", { name: "Play" })));
      fireEvent.click(within(banner()!).getByRole("button", { name: "Update now" }));
      const alert = await screen.findByRole("alert");
      expect(alert).toHaveTextContent("Launcher update refused: Another launcher instance is using optimization or maintenance state; retry after it finishes");
      expect(alert).not.toHaveTextContent("E_BUSY");
      expect(screen.getAllByRole("alert")).toHaveLength(1);
      expect(update.download).toHaveBeenCalledTimes(1);
      expect(update.install).not.toHaveBeenCalled();
      expect(relaunchMock).not.toHaveBeenCalled();
      // The offer stays and nothing stays locked.
      await waitFor(() => expectActionable(within(banner()!).getByRole("button", { name: "Update now" })));
      expect(screen.getByRole("button", { name: "Play" })).toBeEnabled();
    });

    it("the native game-running refusal also blocks the install", async () => {
      const update = fakeUpdate();
      checkMock.mockResolvedValue(update);
      mockPack({
        state: installedState, update: upToDate,
        overrides: { prepare_self_update: () => Promise.reject("[E_GAME_RUNNING] Project Zomboid is running; close the game before changing optimization or maintenance state") },
      });
      render(<App />);
      await waitFor(() => expectActionable(screen.getByRole("button", { name: "Play" })));
      fireEvent.click(within(banner()!).getByRole("button", { name: "Update now" }));
      expect(await screen.findByRole("alert")).toHaveTextContent("Launcher update refused: Project Zomboid is running");
      expect(update.install).not.toHaveBeenCalled();
      expect(banner()).toBeInTheDocument();
    });

    it.each([
      ["a bad signature", "the signature verification failed"],
      ["a missing installer (404)", "Download request failed with status: 404 Not Found"],
    ])("a download failure (%s) alerts once, never installs and leaves Play available", async (_label, reason) => {
      const update = fakeUpdate({ download: () => Promise.reject(reason) });
      checkMock.mockResolvedValue(update);
      mockPack({ state: installedState, update: upToDate });
      render(<App />);
      await waitFor(() => expectActionable(screen.getByRole("button", { name: "Play" })));
      fireEvent.click(within(banner()!).getByRole("button", { name: "Update now" }));
      expect(await screen.findByRole("alert")).toHaveTextContent("Launcher update failed: " + reason);
      expect(screen.getAllByRole("alert")).toHaveLength(1);
      expect(update.install).not.toHaveBeenCalled();
      expect(callsOf("prepare_self_update")).toHaveLength(0);
      expect(relaunchMock).not.toHaveBeenCalled();
      await waitFor(() => expectActionable(within(banner()!).getByRole("button", { name: "Update now" })));
      expect(screen.getByRole("button", { name: "Play" })).toBeEnabled();
    });

    it("Later dismisses the offer for this session and releases the update", async () => {
      const update = fakeUpdate();
      checkMock.mockResolvedValue(update);
      mockPack({ state: installedState, update: upToDate });
      render(<App />);
      fireEvent.click(within(await screen.findByRole("region", { name: "Launcher update" })).getByRole("button", { name: "Later" }));
      expect(banner()).not.toBeInTheDocument();
      expect(update.close).toHaveBeenCalledTimes(1);
      expect(update.download).not.toHaveBeenCalled();
      await waitFor(() => expectActionable(screen.getByRole("button", { name: "Play" })));
    });

    it("FF-2: Later moves keyboard focus to the main button instead of <body>", async () => {
      checkMock.mockResolvedValue(fakeUpdate());
      mockPack({ state: installedState, update: upToDate });
      render(<App />);
      await waitFor(() => expectActionable(screen.getByRole("button", { name: "Play" })));
      const later = within(await screen.findByRole("region", { name: "Launcher update" })).getByRole("button", { name: "Later" });
      later.focus();
      fireEvent.click(later);
      expect(banner()).not.toBeInTheDocument();
      await waitFor(() => expect(screen.getByRole("button", { name: "Play" })).toHaveFocus());
    });

    it("a failed check is a log line only: no alert, pack checks and Play continue", async () => {
      checkMock.mockRejectedValue("Could not fetch a valid release JSON from the remote");
      mockPack({ state: installedState, update: upToDate });
      render(<App />);
      await openSettings();
      expect(logText()).toContain("Launcher update check failed (skipped): Could not fetch a valid release JSON from the remote");
      expect(screen.queryByRole("alert")).not.toBeInTheDocument();
      expect(banner()).not.toBeInTheDocument();
      expect(callsOf("check_pack_update")).toHaveLength(1);
    });

    it("offline: the check is skipped silently with a log line", async () => {
      const online = vi.spyOn(navigator, "onLine", "get").mockReturnValue(false);
      try {
        checkMock.mockRejectedValue(new Error("error sending request"));
        mockPack({ state: installedState, update: offlineUpdate });
        render(<App />);
        await waitFor(() => expectActionable(screen.getByRole("button", { name: "Play" })));
        fireEvent.click(screen.getByTitle("Show Settings & Console"));
        expect(logText()).toContain("Launcher update check skipped: offline.");
        expect(logText()).not.toContain("error sending request");
        expect(screen.queryByRole("alert")).not.toBeInTheDocument();
      } finally {
        online.mockRestore();
      }
    });

    it("a check that never answers is abandoned after 10 s and the pack checks run", async () => {
      vi.useFakeTimers({ shouldAdvanceTime: true });
      try {
        const late = deferred<ReturnType<typeof fakeUpdate> | null>();
        checkMock.mockReturnValue(late.promise);
        mockPack({ state: installedState, update: upToDate });
        render(<App />);
        await act(async () => { await vi.advanceTimersByTimeAsync(9_000); });
        expect(callsOf("get_install_state")).toHaveLength(0);
        await act(async () => { await vi.advanceTimersByTimeAsync(1_500); });
        await waitFor(() => expectActionable(screen.getByRole("button", { name: "Play" })));
        expect(screen.queryByRole("alert")).not.toBeInTheDocument();
        // A late answer is released, never offered.
        const update = fakeUpdate();
        await act(async () => { late.resolve(update); });
        await waitFor(() => expect(update.close).toHaveBeenCalledTimes(1));
        expect(banner()).not.toBeInTheDocument();
        fireEvent.click(screen.getByTitle("Show Settings & Console"));
        expect(logText()).toContain("Launcher update check timed out; skipped.");
      } finally {
        vi.useRealTimers();
      }
    });

    it("refuses to self-update while a game session is active", async () => {
      checkMock.mockResolvedValue(fakeUpdate());
      mockPack({ state: installedState, update: upToDate });
      render(<App />);
      await waitFor(() => expectActionable(screen.getByRole("button", { name: "Play" })));
      fireEvent.click(screen.getByRole("button", { name: "Play" }));
      await waitFor(() => expect(screen.getByRole("button", { name: "Playing..." })).toBeInTheDocument());
      expect(banner()).toHaveTextContent("Close Project Zomboid first: the launcher restarts to update.");
      expect(within(banner()!).getByRole("button", { name: "Update now" })).toBeDisabled();
      act(() => listeners["pz-session-ended"]?.({ payload: { cachedir: "data", found: false } }));
      expect(within(banner()!).getByRole("button", { name: "Update now" })).toBeDisabled();
      act(() => listeners["pz-session-ended"]?.({ payload: { cachedir: "data", found: true } }));
      await waitFor(() => expectActionable(within(banner()!).getByRole("button", { name: "Update now" })));
    });

    it("refuses to self-update while a pack operation runs", async () => {
      const sync = deferred<unknown>();
      const update = fakeUpdate();
      checkMock.mockResolvedValue(update);
      mockPack({ state: installedState, update: behind, overrides: { sync_pack: () => sync.promise } });
      render(<App />);
      await waitFor(() => expectActionable(screen.getByRole("button", { name: "Update" })));
      fireEvent.click(screen.getByRole("button", { name: "Update" }));
      await waitFor(() => expect(banner()).toHaveTextContent("Available when the modpack operation finishes."));
      const updateNow = within(banner()!).getByRole("button", { name: "Update now" });
      expect(updateNow).toBeDisabled();
      fireEvent.click(updateNow);
      expect(update.download).not.toHaveBeenCalled();
      await act(async () => { sync.resolve({ release: "r43", downloadedBytes: 1, files: 1 }); });
      await waitFor(() => expectActionable(within(banner()!).getByRole("button", { name: "Update now" })));
    });
  });
});
