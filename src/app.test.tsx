import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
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
    expect(refresh).toHaveAttribute("aria-busy", "true");
    expect(refresh).toBeDisabled();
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
    expect(playing).toHaveAttribute("aria-busy", "true");
    expect(playing).toBeDisabled();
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
    fireEvent.click(await screen.findByRole("button", { name: "Play" }));
    expect(await screen.findByRole("button", { name: "Playing..." })).toBeDisabled();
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
          dataPath="C:\\Data"
          gamePath="C:\\ProjectZomboid"
          isPlaying
          log=""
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
    expect(toggle).toHaveAttribute("aria-pressed", "false");
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(toggle).toHaveAttribute("aria-controls", "settings-panel");
    fireEvent.click(toggle);

    const panel = await screen.findByRole("complementary");
    expect(toggle).toHaveAttribute("aria-pressed", "true");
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
    console.info("MANUAL_QA visible=[Data Folder,Game Folder,Optimization,Apply Optimization,Cleaning,Delete Data,Delete Everything] absent=[Restore Original Files,Steam Root,Workshop Parent]");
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
    expect(busy).toHaveAttribute("aria-busy", "true");
    expect(busy).toBeDisabled();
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
    console.info("MANUAL_QA destination_changed=Destination changed · 3 files apply=enabled restore=automatic-with-delete-everything");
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
    console.info("MANUAL_QA ipc=apply_optimizations payload={workshopPath:C:\\Steam\\workshop\\3487726294} refresh=get_optimization_status");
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
    console.info(`MANUAL_QA native_confirm=confirm ipc=${command} payload={workshopPath:C:\\Steam\\workshop\\3487726294}`);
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
    expect(await screen.findByText(/Delete Data failed: Operation cancelled; no files were changed/i)).toBeInTheDocument();
    expect(invokeMock).toHaveBeenCalledWith("delete_data", { workshopPath: detectedPaths.workshop_path });
    expect(screen.queryByText(/Delete Data completed/i)).not.toBeInTheDocument();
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
    expect(screen.getByRole("button", { name: "Deleting Data…" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Deleting Data…" })).toHaveAttribute("aria-busy", "true");
    expect(screen.getByRole("button", { name: "Delete Everything" })).toBeDisabled();
    console.info("MANUAL_QA native_confirmation_pending disabled=[Play,Deleting Data…,Delete Everything] mutation_count=1");
    resolveDelete?.({ removed: 1 });
    await waitFor(() => expect(screen.getByRole("button", { name: "Delete Data" })).toBeEnabled());
    expect(invokeMock).not.toHaveBeenCalledWith("delete_everything", expect.anything());
    console.info("MANUAL_QA native_confirmation_guard=one_mutation delete_data payload={workshopPath:C:\\Steam\\workshop\\3487726294}");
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
    expect(await screen.findByRole("button", { name: "Applying…" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Play" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Delete Data" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Delete Everything" })).toBeDisabled();
    console.info("MANUAL_QA disabled=[Play,Applying…,Delete Data,Delete Everything]");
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
    expect(await screen.findByText(/Delete Data failed: locked file/i)).toBeInTheDocument();
    expect(screen.queryByText(/Removed \d+ items/i)).not.toBeInTheDocument();
  });
});
