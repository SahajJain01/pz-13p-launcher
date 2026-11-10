import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { StrictMode } from "react";
import { invoke } from "@tauri-apps/api/core";
import { beforeEach, describe, expect, it, vi, type Mock } from "vitest";
import App from "./app";
import { DevelopmentTools } from "./components/PrimitiveShowcase";
import { SettingsPanel } from "./components/SettingsPanel";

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

const detectedPaths = {
  steam_root: "C:\\Steam",
  workshop_path: "C:\\Steam\\workshop\\3487726294",
} as const;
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
  });

  function mockReadyDetection(): void {
    invokeMock.mockImplementation((command: string) => {
      switch (command) {
        case "auto_detect": return Promise.resolve(detectedPaths);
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

  function logText(): string {
    return screen.getByRole("log").textContent ?? "";
  }

  async function openSettings(): Promise<void> {
    await waitFor(() => expect(screen.getByRole("button", { name: "Play" })).toBeEnabled());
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
    expect(screen.getByText(detectedPaths.workshop_path + "\\mods\\13thPandemic\\Launcher.xml")).toBeInTheDocument();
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
    fireEvent.click(screen.getByRole("button", { name: "Refresh" }));
    await waitFor(() => expect(screen.queryByRole("alert")).not.toBeInTheDocument());
    await waitFor(() => expect(screen.getByRole("button", { name: "Apply Optimization" })).toBeEnabled());
  });

  it("loads saved settings and requires manual RAM selection with exact settings IPC", async () => {
    let preferences = { useAgent: false, allocationGb: null as number | null };
    invokeMock.mockImplementation((command: string, payload: typeof preferences) => {
      if (command === "auto_detect") return Promise.resolve(detectedPaths);
      if (command === "resolve_game_root") return Promise.resolve("C:\\ProjectZomboid");
      if (command === "get_optimization_status") return Promise.resolve(optimizationStatus);
      if (command === "get_launcher_settings") return Promise.resolve(preferences);
      if (command === "set_launcher_settings") { preferences = { useAgent: payload.useAgent, allocationGb: payload.allocationGb }; return Promise.resolve(preferences); }
      return Promise.resolve(undefined);
    });
    render(<App />);
    await openSettings();
    expect(invokeMock).toHaveBeenCalledWith("get_launcher_settings", { workshopPath: detectedPaths.workshop_path });
    expect(screen.getByLabelText("Enable zbNative agent")).not.toBeChecked();
    expect(screen.getByRole("button", { name: "Apply Optimization" })).toBeDisabled();
    expect(screen.queryByRole("option", { name: "Automatic" })).not.toBeInTheDocument();
    fireEvent.change(screen.getByLabelText("RAM allocation"), { target: { value: "12" } });
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("set_launcher_settings", { workshopPath: detectedPaths.workshop_path, useAgent: false, allocationGb: 12 }));
    await waitFor(() => expect(screen.getByRole("button", { name: "Apply Optimization" })).toBeEnabled());
    fireEvent.click(screen.getByLabelText("Enable zbNative agent"));
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("set_launcher_settings", { workshopPath: detectedPaths.workshop_path, useAgent: true, allocationGb: 12 }));
    await waitFor(() => expect(screen.getByLabelText("Enable zbNative agent")).toBeChecked());
    fireEvent.click(screen.getByRole("button", { name: "Play" }));
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("play", { appid: "108600", workshopId: "3487726294", workshopPath: detectedPaths.workshop_path }));
  });

  it("keeps saved settings on save failure and locks every action while saving", async () => {
    let failSave: ((error: Error) => void) | undefined;
    invokeMock.mockImplementation((command: string) => {
      if (command === "auto_detect") return Promise.resolve(detectedPaths);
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

  it("preserves download/open Workshop and refresh behavior", async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === "auto_detect") return Promise.resolve({ steam_root: "", workshop_path: "" });
      if (command === "resolve_game_root") return Promise.resolve("");
      return Promise.resolve(undefined);
    });
    render(<App />);
    expect(await screen.findByText(/Mod not found/i)).toBeInTheDocument();
    // "not_found" is also the initial status, so the message alone does not prove detection
    // finished. Wait until the initial auto_detect releases the operation lock before clicking.
    await waitFor(() => expect(screen.getByRole("button", { name: "Refresh" })).toBeEnabled());
    expect(screen.getByRole("button", { name: "Download" })).toBeEnabled();
    fireEvent.click(screen.getByRole("button", { name: "Download" }));
    expect(screen.getByRole("button", { name: "Download" })).toHaveAttribute("aria-busy", "true");
    expect(screen.getByRole("button", { name: "Refresh" })).toBeDisabled();
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("open_workshop", { workshopId: "3487726294" }));
    await waitFor(() => expect(screen.getByRole("button", { name: "Download" })).toBeEnabled());
    invokeMock.mockClear();
    fireEvent.click(screen.getByRole("button", { name: "Refresh" }));
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("auto_detect", { workshopId: "3487726294" }));
  });

  it("clears a removed preset on Refresh but retains available presets after full cleanup", async () => {
    let removed = false;
    let applied = true;
    invokeMock.mockImplementation((command: string) => {
      if (command === "auto_detect") return Promise.resolve(detectedPaths);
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
    fireEvent.click(screen.getByRole("button", { name: "Refresh" }));
    await waitFor(() => expect(screen.getByLabelText("RAM allocation")).toHaveValue(""));
    expect(screen.getByRole("button", { name: "Apply Optimization" })).toBeDisabled();
    expect(screen.getByLabelText("Enable zbNative agent")).toBeChecked();
    removed = false;
    fireEvent.click(screen.getByRole("button", { name: "Refresh" }));
    await waitFor(() => expect(screen.getByRole("button", { name: "Apply Optimization" })).toBeEnabled());
    fireEvent.click(screen.getByRole("button", { name: "Delete Everything" }));
    await waitFor(() => expect(screen.getByText("Not applied · 0 files")).toBeInTheDocument());
    expect(screen.getByLabelText("RAM allocation")).toHaveValue("8");
    expect(screen.getByRole("option", { name: "12 GB" })).toBeInTheDocument();
    await waitFor(() => expect(screen.getByRole("button", { name: "Apply Optimization" })).toBeEnabled());
    fireEvent.click(screen.getByRole("button", { name: "Apply Optimization" }));
    await waitFor(() => expect(screen.getByText("Applied · 7 files")).toBeInTheDocument());
    expect(invokeMock).not.toHaveBeenCalledWith("restore_optimizations", expect.anything());
  });

  it("keeps ordinary Play and agent settings available when the optimization archive is invalid", async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === "auto_detect") return Promise.resolve(detectedPaths);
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
      if (command === "auto_detect") return Promise.resolve(detectedPaths);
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
    await waitFor(() => expect(screen.getByRole("button", { name: "Play" })).toBeEnabled());
  });

  it("marks Refresh busy while detection IPC is pending", async () => {
    type TestDetectionResult = { readonly steam_root: string; readonly workshop_path: string };
    let detectionCalls = 0;
    let finishRefresh: ((result: TestDetectionResult) => void) | undefined;
    invokeMock.mockImplementation((command: string) => {
      if (command === "auto_detect") {
        detectionCalls += 1;
        return detectionCalls === 1
          ? Promise.resolve({ steam_root: "", workshop_path: "" })
          : new Promise<TestDetectionResult>(resolve => { finishRefresh = resolve; });
      }
      if (command === "resolve_game_root") return Promise.resolve("");
      return Promise.resolve(undefined);
    });
    render(<App />);
    expect(await screen.findByText(/Mod not found/i)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Refresh" }));
    const refresh = await screen.findByRole("button", { name: "Refresh" });
    expectBusyLocked(refresh);
    finishRefresh?.({ steam_root: "", workshop_path: "" });
    await waitFor(() => expect(screen.getByRole("button", { name: "Refresh" })).toBeEnabled());
  });

  it("marks Play busy while launch IPC is pending", async () => {
    let rejectPlay: ((reason?: unknown) => void) | undefined;
    invokeMock.mockImplementation((command: string) => {
      if (command === "auto_detect") return Promise.resolve(detectedPaths);
      if (command === "resolve_game_root") return Promise.resolve("C:\\ProjectZomboid");
      if (command === "get_optimization_status") return Promise.resolve(optimizationStatus);
      if (command === "get_launcher_settings") return Promise.resolve({ useAgent: false, allocationGb: 8 });
      if (command === "play") return new Promise<void>((_resolve, reject) => { rejectPlay = reject; });
      return Promise.resolve(undefined);
    });
    render(<App />);
    await waitFor(() => expect(screen.getByRole("button", { name: "Play" })).toBeEnabled());
    fireEvent.click(screen.getByRole("button", { name: "Play" }));
    const playing = await screen.findByRole("button", { name: "Playing..." });
    expectBusyLocked(playing);
    rejectPlay?.(new Error("launch failed"));
    await waitFor(() => expect(screen.getByRole("button", { name: "Play" })).toBeEnabled());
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

    await waitFor(() => expect(listenMock).toHaveBeenCalledTimes(2));
    expect(listenMock).toHaveBeenNthCalledWith(1, "pz-session-launched", expect.any(Function));
    expect(listenMock).toHaveBeenNthCalledWith(2, "pz-session-ended", expect.any(Function));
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
      if (command === "auto_detect") return Promise.resolve(detectedPaths);
      if (command === "resolve_game_root") return Promise.resolve("C:\\ProjectZomboid");
      if (command === "get_optimization_status") return Promise.resolve(optimizationStatus);
      if (command === "get_launcher_settings") return Promise.resolve({ useAgent: false, allocationGb: 8 });
      if (command === "play") return Promise.resolve(undefined);
      return Promise.resolve(undefined);
    });
    render(<App />);
    await waitFor(() => expect(screen.getByRole("button", { name: "Play" })).toBeEnabled());
    fireEvent.click(screen.getByRole("button", { name: "Play" }));
    expectBusyLocked(await screen.findByRole("button", { name: "Playing..." }));
    fireEvent.click(screen.getByTitle("Show Settings & Console"));
    await screen.findByRole("heading", { name: "Settings & Console" });

    for (const name of [
      "Apply Optimization",
      "Delete Data",
      "Delete Everything",
      "Open Data Folder",
      "Open Game Folder",
    ]) {
      expect(screen.getByRole("button", { name })).toBeDisabled();
    }
    invokeMock.mockClear();
    fireEvent.click(screen.getByRole("button", { name: "Open Data Folder" }));
    expect(invokeMock).not.toHaveBeenCalledWith("open_path", expect.anything());

    act(() => {
      listeners["pz-session-ended"]?.({ payload: { cachedir: "data", found: true } });
    });
    await waitFor(() => expect(screen.getByRole("button", { name: "Apply Optimization" })).toBeEnabled());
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
          workshopDetected
        />,
      );

      for (const name of [
        "Apply Optimization",
        "Delete Data",
        "Delete Everything",
        "Open Data Folder",
        "Open Game Folder",
      ]) {
        expect(screen.getByRole("button", { name })).toBeDisabled();
      }
    } finally {
      vi.unstubAllEnvs();
    }
  });

  it("logs resolve_game_root failures while clearing the unavailable Game Folder", async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === "auto_detect") return Promise.resolve(detectedPaths);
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

  it("renders exactly the two safe read-only path rows and opens them", async () => {
    mockReadyDetection();
    render(<App />);
    await openSettings();
    const dataPath = screen.getByRole("textbox", { name: "Data Folder" });
    const gamePath = screen.getByRole("textbox", { name: "Game Folder" });
    expect(dataPath).toHaveAttribute("readonly");
    expect(gamePath).toHaveAttribute("readonly");
    expect(dataPath).toHaveValue("C:\\Steam\\workshop\\3487726294\\mods\\13thPandemic\\Zomboid");
    expect(dataPath).toHaveAttribute("title", "C:\\Steam\\workshop\\3487726294\\mods\\13thPandemic\\Zomboid");
    expect(gamePath).toHaveValue("C:\\ProjectZomboid");
    expect(gamePath).toHaveAttribute("title", "C:\\ProjectZomboid");
    expect(screen.queryByText(/Steam Root/i)).not.toBeInTheDocument();
    expect(screen.queryByText(/Workshop Parent/i)).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Open Data Folder" }));
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("open_path", {
      path: "C:\\Steam\\workshop\\3487726294\\mods\\13thPandemic\\Zomboid",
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
      if (command === "auto_detect") return Promise.resolve(detectedPaths);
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
      if (command === "auto_detect") return Promise.resolve(detectedPaths);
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
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("apply_optimizations", { workshopPath: detectedPaths.workshop_path }));
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("get_optimization_status", { workshopPath: detectedPaths.workshop_path }));
    expect(await screen.findByText(/Copied 3, replaced 2/i)).toBeInTheDocument();
  });

  it.each([
    ["Delete Data", "delete_data", { removed: 5 }],
    ["Delete Everything", "delete_everything", { removed: 9 }],
  ] as const)("delegates %s confirmation to native %s with workshopPath", async (label, command, result) => {
    invokeMock.mockImplementation((calledCommand: string) => {
      if (calledCommand === "auto_detect") return Promise.resolve(detectedPaths);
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
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith(command, { workshopPath: detectedPaths.workshop_path }));
    await waitFor(() => expect(screen.getByRole("log")).toHaveTextContent(
      command === "delete_everything"
        ? `${label} completed. Removed ${result.removed} items. Optimization-owned Game files were restored automatically.`
        : `${label} completed. Removed ${result.removed} items.`,
    ));
  });

  it("surfaces native destructive cancellation without optimistic success", async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === "auto_detect") return Promise.resolve(detectedPaths);
      if (command === "resolve_game_root") return Promise.resolve("C:\\ProjectZomboid");
      if (command === "get_optimization_status") return Promise.resolve(optimizationStatus);
      if (command === "get_launcher_settings") return Promise.resolve({ useAgent: false, allocationGb: 8 });
      if (command === "delete_data") return Promise.reject(new Error("Operation cancelled; no files were changed"));
      return Promise.resolve(undefined);
    });
    render(<App />);
    await openSettings();
    invokeMock.mockClear();

    fireEvent.click(screen.getByRole("button", { name: "Delete Data" }));
    await waitFor(() => expect(logText()).toContain("Delete Data cancelled; no files were changed."));
    expect(invokeMock).toHaveBeenCalledWith("delete_data", { workshopPath: detectedPaths.workshop_path });
    // Status is still refreshed inside the lock after cancellation.
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("get_optimization_status", { workshopPath: detectedPaths.workshop_path }));
    await waitFor(() => expect(screen.getByRole("button", { name: "Delete Data" })).toBeEnabled());
    expect(screen.queryByText(/Delete Data completed/i)).not.toBeInTheDocument();
    expect(logText()).not.toMatch(/Delete Data failed/i);
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("treats a raw-string native cancellation from Delete Everything as a no-op without an alert", async () => {
    mockWith({ delete_everything: () => Promise.reject("Operation cancelled; no files were changed") });
    render(<App />);
    await openSettings();
    fireEvent.click(screen.getByRole("button", { name: "Delete Everything" }));
    await waitFor(() => expect(logText()).toContain("Delete Everything cancelled; no files were changed."));
    await waitFor(() => expect(screen.getByRole("button", { name: "Delete Everything" })).toBeEnabled());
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
      if (command === "auto_detect") return Promise.resolve(detectedPaths);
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

    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("delete_data", { workshopPath: detectedPaths.workshop_path }));
    expect(invokeMock).not.toHaveBeenCalledWith("delete_everything", expect.anything());
    expect(screen.getByRole("button", { name: "Play" })).toBeDisabled();
    expectBusyLocked(screen.getByRole("button", { name: "Deleting Data…" }));
    expect(screen.getByRole("button", { name: "Delete Everything" })).toBeDisabled();
    resolveDelete?.({ removed: 1 });
    await waitFor(() => expect(screen.getByRole("button", { name: "Delete Data" })).toBeEnabled());
    expect(invokeMock).not.toHaveBeenCalledWith("delete_everything", expect.anything());
  });

  it("locks all native actions while an operation is active", async () => {
    type ApplyResult = { readonly copied: number; readonly replaced: number; readonly source: string; readonly dest: string };
    let finishApply: ((value: ApplyResult) => void) | undefined;
    invokeMock.mockImplementation((command: string) => {
      if (command === "auto_detect") return Promise.resolve(detectedPaths);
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
    await waitFor(() => expect(screen.getByRole("button", { name: "Apply Optimization" })).toBeEnabled());
  });

  it("logs failures without optimistic success and preserves session lifecycle", async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === "auto_detect") return Promise.resolve(detectedPaths);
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
      appid: "108600", workshopId: "3487726294", workshopPath: detectedPaths.workshop_path,
    }));
    act(() => {
      listeners["pz-session-ended"]?.({ payload: { cachedir: "data", found: true } });
    });
    await waitFor(() => expect(screen.getByRole("button", { name: "Play" })).toBeEnabled());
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
    await waitFor(() => expect(screen.getByRole("button", { name: "Play" })).toBeEnabled());
    fireEvent.click(screen.getByRole("button", { name: "Play" }));
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("play", {
      appid: "108600", workshopId: "3487726294", workshopPath: detectedPaths.workshop_path,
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
    for (const name of ["Apply Optimization", "Delete Data", "Delete Everything", "Refresh", "Open Data Folder"]) {
      expect(screen.getByRole("button", { name })).toBeDisabled();
    }
    expect(screen.getByLabelText("Enable zbNative agent")).toBeDisabled();
    expect(invokeMock).not.toHaveBeenCalled();

    // A late-started game exits: native emits the real found:true end.
    act(() => listeners["pz-session-ended"]?.({ payload: { cachedir: "data", found: true } }));
    await waitFor(() => expect(screen.getByRole("button", { name: "Play" })).toBeEnabled());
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

    await waitFor(() => expect(screen.getByRole("button", { name: "Play" })).toBeEnabled());
    expect(settingsCalls()).toBe(before + 1);
    expect(invokeMock).toHaveBeenLastCalledWith("get_optimization_status", { workshopPath: detectedPaths.workshop_path });
    expect(screen.getByText(/Ready to play!/)).toBeInTheDocument();
  });

  it("FF-2: does not reload settings on a session end when they are already loaded", async () => {
    mockWith({ play: () => Promise.resolve(undefined) });
    render(<App />);
    await clickPlay();
    const settingsCalls = () => invokeMock.mock.calls.filter(([command]) => command === "get_launcher_settings").length;
    const before = settingsCalls();
    act(() => listeners["pz-session-ended"]?.({ payload: { cachedir: "data", found: true } }));
    await waitFor(() => expect(screen.getByRole("button", { name: "Play" })).toBeEnabled());
    expect(settingsCalls()).toBe(before);
  });

  it("FF-3: moves focus to the main button after a main-panel Refresh finds the mod", async () => {
    let found = false;
    mockWith({ auto_detect: () => Promise.resolve(found ? detectedPaths : { steam_root: "C:\\Steam", workshop_path: "" }) });
    render(<App />);
    const refresh = await screen.findByRole("button", { name: "Refresh" });
    await waitFor(() => expect(refresh).toBeEnabled());
    refresh.focus();
    expect(document.activeElement).toBe(refresh);

    found = true;
    fireEvent.click(refresh);

    const play = await screen.findByRole("button", { name: "Play" });
    await waitFor(() => expect(document.activeElement).toBe(play));
    expect(screen.queryByRole("button", { name: "Refresh" })).not.toBeInTheDocument();
  });

  it("FF-3: keeps focus on Refresh when the mod is still missing", async () => {
    mockWith({ auto_detect: () => Promise.resolve({ steam_root: "C:\\Steam", workshop_path: "" }) });
    render(<App />);
    const refresh = await screen.findByRole("button", { name: "Refresh" });
    await waitFor(() => expect(refresh).toBeEnabled());
    refresh.focus();
    fireEvent.click(refresh);
    await waitFor(() => expect(invokeMock.mock.calls.filter(([command]) => command === "auto_detect")).toHaveLength(2));
    await waitFor(() => expect(refresh).toBeEnabled());
    expect(screen.getByRole("button", { name: "Download" })).not.toBe(document.activeElement);
    expect(document.activeElement).toBe(refresh);
  });

  it("FE-2: shows a rejected Play in the main panel with Settings closed and clears it on the next operation", async () => {
    let fail = true;
    mockWith({ play: () => fail ? Promise.reject(new Error("Delete Everything was interrupted")) : Promise.resolve(undefined) });
    render(<App />);
    await clickPlay();
    expect(await screen.findByRole("alert")).toHaveTextContent("Play error: Delete Everything was interrupted");
    expect(screen.queryByRole("heading", { name: "Settings & Console" })).not.toBeInTheDocument();
    await waitFor(() => expect(screen.getByRole("button", { name: "Play" })).toBeEnabled());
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
    expect(invokeMock).toHaveBeenCalledWith(command, { workshopPath: detectedPaths.workshop_path });
  });

  it("FE-2/FE-7: alerts on a failed Download and marks only the main button busy while Steam opens", async () => {
    let rejectOpen: ((reason: unknown) => void) | undefined;
    invokeMock.mockImplementation((command: string) => {
      if (command === "auto_detect") return Promise.resolve({ steam_root: "", workshop_path: "" });
      if (command === "open_workshop") return new Promise((_resolve, reject) => { rejectOpen = reject; });
      return Promise.resolve("");
    });
    render(<App />);
    await waitFor(() => expect(screen.getByRole("button", { name: "Refresh" })).toBeEnabled());
    fireEvent.click(screen.getByRole("button", { name: "Download" }));
    expectBusyLocked(screen.getByRole("button", { name: "Download" }));
    const refresh = screen.getByRole("button", { name: "Refresh" });
    expect(refresh).toBeDisabled();
    expect(refresh).toHaveAttribute("aria-busy", "false");
    await act(async () => rejectOpen?.(new Error("steam.exe missing")));
    expect(await screen.findByRole("alert")).toHaveTextContent("Failed to open Workshop: steam.exe missing");
    expect(invokeMock).toHaveBeenCalledWith("open_workshop", { workshopId: "3487726294" });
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
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("get_optimization_status", { workshopPath: detectedPaths.workshop_path }));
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
    await waitFor(() => expect(screen.getByRole("button", { name: "Play" })).toBeEnabled());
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
    expect(invokeMock).toHaveBeenCalledWith("delete_everything", { workshopPath: detectedPaths.workshop_path });
    expect(invokeMock).toHaveBeenCalledWith("get_optimization_status", { workshopPath: detectedPaths.workshop_path });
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
    expect(sent).toStrictEqual({ workshopPath: detectedPaths.workshop_path, useAgent: true, allocationGb: 8 });
  });

  it("FE-10: shows an unknown native optimization state instead of undefined", async () => {
    mockWith({ get_optimization_status: () => Promise.resolve({ ...optimizationStatus, state: "weird", files: 0 }) });
    render(<App />);
    await openSettings();
    expect(screen.getByText("Unknown state · 0 files")).toBeInTheDocument();
  });

  it("FE-11: joins display paths with a single separator when the Workshop path ends in one", async () => {
    mockWith({ auto_detect: () => Promise.resolve({ ...detectedPaths, workshop_path: detectedPaths.workshop_path + "\\" }) });
    render(<App />);
    await openSettings();
    expect(screen.getByRole("textbox", { name: "Data Folder" })).toHaveValue(detectedPaths.workshop_path + "\\mods\\13thPandemic\\Zomboid");
    expect(screen.getByText(detectedPaths.workshop_path + "\\mods\\13thPandemic\\Launcher.xml")).toBeInTheDocument();
  });

  it("FE-12: runs auto-detect once under StrictMode and leaves no listeners after unmount", async () => {
    const active = new Map<string, Set<unknown>>();
    listenMock.mockImplementation((event: string, handler: (event: EventPayload) => void) => {
      const handlers = active.get(event) ?? new Set();
      handlers.add(handler);
      active.set(event, handlers);
      return Promise.resolve(() => { handlers.delete(handler); });
    });
    mockReadyDetection();
    const { unmount } = render(<StrictMode><App /></StrictMode>);
    await waitFor(() => expect(screen.getByRole("button", { name: "Play" })).toBeEnabled());
    expect(invokeMock.mock.calls.filter(([command]) => command === "auto_detect")).toHaveLength(1);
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
    await waitFor(() => expect(screen.getByRole("button", { name: "Play" })).toBeEnabled());
    fireEvent.click(screen.getByTitle("Show Settings & Console"));
    await screen.findByRole("heading", { name: "Settings & Console" });
    expect(logText()).toContain("Game session ended. Cachedir: data");
    expect(logText()).not.toContain("Waiting for Project Zomboid to exit");
  });
});
