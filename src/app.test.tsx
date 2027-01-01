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
    fireEvent.click(await screen.findByTitle("Show Maintenance & Console"));
    await screen.findByRole("heading", { name: "Maintenance & Console" });
  }

  it("only invokes detection, optimization status, and Play commands across refresh and launch", async () => {
    mockReadyDetection();
    render(<App />);
    await openSettings();
    fireEvent.click(screen.getByRole("button", { name: "Refresh" }));
    await waitFor(() => expect(screen.getByRole("button", { name: "Play" })).toBeEnabled());
    fireEvent.click(screen.getByRole("button", { name: "Play" }));
    expect(invokeMock.mock.calls.map(([command]) => command)).toEqual([
      "auto_detect", "resolve_game_root", "get_launcher_settings", "get_optimization_status",
      "auto_detect", "resolve_game_root", "get_launcher_settings", "get_optimization_status",
      "play",
    ]);
  });

  it("starts while Play IPC is pending and shows starting until launch detection", async () => {
    let finishPlay!: () => void;
    mockReadyDetection();
    const ready = invokeMock.getMockImplementation()!;
    invokeMock.mockImplementation((command: string, payload: unknown) => command === "play"
      ? new Promise<void>(resolve => { finishPlay = resolve; })
      : ready(command, payload));
    render(<App />);
    await screen.findByRole("button", { name: "Play" });
    fireEvent.click(screen.getByRole("button", { name: "Play" }));
    expect(screen.getByText("Starting Project Zomboid…")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Starting…" })).toBeDisabled();
    await act(async () => finishPlay());
    expect(screen.getByText("Starting Project Zomboid…")).toBeInTheDocument();
    act(() => listeners["pz-session-launched"]?.({ payload: {} }));
    expect(screen.getByText(/Game is running/)).toBeInTheDocument();
  });

  it("preserves download/open Workshop and refresh behavior", async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === "auto_detect") return Promise.resolve({ steam_root: "", workshop_path: "" });
      if (command === "resolve_game_root") return Promise.resolve("");
      return Promise.resolve(undefined);
    });
    render(<App />);
    expect(await screen.findByText(/Mod not found/i)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Download" }));
    expect(screen.getByRole("button", { name: "Download" })).toHaveAttribute("aria-busy", "true");
    expect(screen.getByRole("button", { name: "Refresh" })).toBeDisabled();
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("open_workshop", { workshopId: "3487726294" }));
    await waitFor(() => expect(screen.getByRole("button", { name: "Download" })).toBeEnabled());
    invokeMock.mockClear();
    fireEvent.click(screen.getByRole("button", { name: "Refresh" }));
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("auto_detect", { workshopId: "3487726294" }));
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

  it("does not release a timed-out session on a late IPC rejection", async () => {
    mockReadyDetection();
    render(<App />);
    await openSettings();
    let rejectPlay!: (error: Error) => void;
    invokeMock.mockImplementationOnce(() => new Promise<void>((_, reject) => { rejectPlay = reject; }));
    fireEvent.click(screen.getByRole("button", { name: "Play" }));
    act(() => listeners["pz-session-ended"]({ payload: { found: false } }));
    await act(async () => rejectPlay(new Error("late rejection")));
    expect(screen.getByRole("alert")).toHaveTextContent(/120 seconds/);
    expect(screen.getByRole("button", { name: "Launch timed out" })).toBeDisabled();
  });

  it("keeps cleanup locked after timeout until a delayed game launches and exits", async () => {
    mockReadyDetection();
    render(<App />);
    await openSettings();
    fireEvent.click(screen.getByRole("button", { name: "Play" }));
    await act(async () => listeners["pz-session-ended"]({ payload: { found: false } }));
    const alert = screen.getByRole("alert");
    expect(alert).toBeVisible();
    expect(alert).toHaveTextContent(/No new ProjectZomboid64\.exe.*120 seconds.*fully exit Steam.*no game.*launch.*pending.*closing the launcher.*retry/i);
    expect(screen.getByTitle("Show Maintenance & Console")).toBeInTheDocument();
    fireEvent.click(screen.getByTitle("Show Maintenance & Console"));
    invokeMock.mockClear();
    for (const name of ["Delete Data", "Delete Everything", "Refresh", "Launch timed out"]) {
      const button = screen.getByRole("button", { name });
      expect(button).toBeDisabled();
      fireEvent.click(button);
    }
    expect(invokeMock).not.toHaveBeenCalled();
    act(() => listeners["pz-session-launched"]({ payload: {} }));
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Playing..." })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Delete Data" })).toBeDisabled();
    act(() => listeners["pz-session-ended"]({ payload: { found: true } }));
    expect(screen.getByRole("button", { name: "Play" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Delete Everything" })).toBeEnabled();
  });

  it("marks Play busy while launch IPC is pending", async () => {
    let rejectPlay: ((reason?: unknown) => void) | undefined;
    invokeMock.mockImplementation((command: string) => {
      if (command === "auto_detect") return Promise.resolve(detectedPaths);
      if (command === "resolve_game_root") return Promise.resolve("C:\\ProjectZomboid");
      if (command === "play") return new Promise<void>((_resolve, reject) => { rejectPlay = reject; });
      return Promise.resolve(undefined);
    });
    render(<App />);
    await waitFor(() => expect(screen.getByRole("button", { name: "Play" })).toBeEnabled());
    fireEvent.click(screen.getByRole("button", { name: "Play" }));
    const playing = await screen.findByRole("button", { name: "Starting…" });
    expect(playing).toHaveAttribute("aria-busy", "true");
    expect(playing).toBeDisabled();
    await act(async () => rejectPlay?.(new Error("launch failed")));
    expect(screen.getByRole("alert")).toHaveTextContent(/launch failed.*Steam.*pzopt-launch\.cmd.*try again/i);
    invokeMock.mockResolvedValueOnce(undefined);
    fireEvent.click(screen.getByRole("button", { name: "Play" }));
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Starting…" })).toBeDisabled();
    await act(async () => listeners["pz-session-ended"]({ payload: { found: true } }));
    await waitFor(() => expect(screen.getByRole("button", { name: "Play" })).toBeEnabled());
  });

  it("blocks Play if session monitoring cannot start", async () => {
    mockReadyDetection();
    listenMock.mockRejectedValueOnce(new Error("unavailable"));
    render(<App />);
    expect(await screen.findByRole("alert")).toHaveTextContent(/restart the launcher/i);
    expect(screen.getByRole("button", { name: "Play" })).toBeDisabled();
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
    expect(await screen.findByRole("button", { name: "Play" })).toBeDisabled();
    releaseLaunch?.();
    await waitFor(() => expect(screen.getByRole("button", { name: "Play" })).toBeEnabled());
    expect(listeners["pz-session-launched"]).toBeDefined();
    fireEvent.click(screen.getByTitle("Show Maintenance & Console"));
    await screen.findByRole("heading", { name: "Maintenance & Console" });
    fireEvent.click(screen.getByRole("button", { name: "Play" }));
    act(() => {
      listeners["pz-session-launched"]?.({ payload: { cachedir: "launch-cache" } });
      listeners["pz-session-ended"]?.({ payload: { cachedir: "end-cache", found: true } });
    });
    expect(screen.getByRole("log")).toHaveTextContent("Game detected (cachedir: launch-cache)");
    expect(screen.getByRole("log")).toHaveTextContent("Game session ended. Cachedir: end-cache");

    unmount();
    await waitFor(() => expect(unlistenCalls).toEqual(expect.arrayContaining([
      "pz-session-launched",
      "pz-session-ended",
    ])));
  });

  it("keeps session status visible in Maintenance through delayed launch and exit", async () => {
    mockReadyDetection();
    render(<App />);
    await openSettings();
    fireEvent.click(screen.getByRole("button", { name: "Play" }));
    expect(screen.getByRole("complementary")).toContainElement(screen.getByRole("status"));
    expect(screen.getByRole("status")).toHaveTextContent("Starting Project Zomboid");
    act(() => listeners["pz-session-ended"]({ payload: { found: false } }));
    fireEvent.click(screen.getByTitle("Show Maintenance & Console"));
    expect(screen.getByRole("complementary")).toContainElement(screen.getByRole("alert"));
    expect(screen.getByRole("alert")).toBeVisible();
    act(() => listeners["pz-session-launched"]({ payload: {} }));
    expect(screen.getByRole("complementary")).toContainElement(screen.getByRole("status"));
    expect(screen.getByRole("status")).toHaveTextContent("Game is running");
    act(() => listeners["pz-session-ended"]({ payload: { found: true } }));
    expect(screen.getByRole("complementary")).toContainElement(screen.getByRole("status"));
    expect(screen.getByRole("status")).toHaveTextContent("Ready to play");
  });

  it("disables maintenance and path controls while the session is playing", async () => {
    mockReadyDetection();
    render(<App />);
    fireEvent.click(await screen.findByRole("button", { name: "Play" }));
    act(() => listeners["pz-session-launched"]?.({ payload: {} }));
    expect(await screen.findByRole("button", { name: "Playing..." })).toBeDisabled();
    fireEvent.click(screen.getByTitle("Show Maintenance & Console"));
    await screen.findByRole("heading", { name: "Maintenance & Console" });

    for (const name of [
      "Apply Optimization",
      "Refresh",
      "Delete Data",
      "Delete Everything",
      "Open Data Folder",
      "Open Game Folder",
    ]) {
      expect(screen.getByRole("button", { name })).toBeDisabled();
    }
    expect(screen.getByLabelText("RAM allocation")).toBeDisabled();
    invokeMock.mockClear();
    fireEvent.click(screen.getByRole("button", { name: "Open Data Folder" }));
    expect(invokeMock).not.toHaveBeenCalledWith("open_path", expect.anything());

    act(() => {
      listeners["pz-session-ended"]?.({ payload: { cachedir: "data", found: true } });
    });
    await waitFor(() => expect(screen.getByRole("button", { name: "Refresh" })).toBeEnabled());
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
        "Refresh",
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
    const toggle = await screen.findByTitle("Show Maintenance & Console");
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

  it("restores focus after automatic maintenance closure on timeout", async () => {
    mockReadyDetection();
    render(<App />);
    await openSettings();
    fireEvent.click(screen.getByRole("button", { name: "Play" }));
    screen.getByRole("button", { name: "Close Maintenance" }).focus();
    act(() => listeners["pz-session-ended"]({ payload: { found: false } }));
    expect(screen.getByTitle("Show Maintenance & Console")).toHaveFocus();
  });

  it("restores focus on a play failure only when focus was inside Maintenance", async () => {
    mockReadyDetection();
    let rejectPlay!: (error: Error) => void;
    const ready = invokeMock.getMockImplementation()!;
    invokeMock.mockImplementation((command: string, payload: unknown) => command === "play"
      ? new Promise<void>((_, reject) => { rejectPlay = reject; }) : ready(command, payload));
    render(<App />);
    await openSettings();
    fireEvent.click(screen.getByRole("button", { name: "Play" }));
    screen.getByRole("button", { name: "Close Maintenance" }).focus();
    await act(async () => rejectPlay(new Error("launch failed")));
    expect(screen.getByTitle("Show Maintenance & Console")).toHaveFocus();
  });

  it("does not steal focus outside Maintenance when timeout closes it", async () => {
    mockReadyDetection();
    render(<App />);
    await openSettings();
    fireEvent.click(screen.getByRole("button", { name: "Play" }));
    const toggle = screen.getByTitle("Hide Maintenance & Console");
    toggle.focus();
    toggle.blur();
    expect(document.body).toHaveFocus();
    act(() => listeners["pz-session-ended"]({ payload: { found: false } }));
    expect(toggle).not.toHaveFocus();
  });

  it("moves focus into Settings on open and restores it to the toggle on close", async () => {
    mockReadyDetection();
    render(<App />);
    await openSettings();
    expect(screen.getByRole("main")).toHaveClass("app-container--settings-open");
    const close = screen.getByRole("button", { name: "Close Maintenance" });
    expect(close).toHaveFocus();
    fireEvent.click(close);
    await waitFor(() => {
      expect(screen.getByTitle("Show Maintenance & Console")).toHaveFocus();
      expect(screen.getByRole("main")).not.toHaveClass("app-container--settings-open");
    });
  });

  it("shows optimization and cleaning controls without zbNative or restore", async () => {
    mockReadyDetection();
    render(<App />);
    await openSettings();
    expect(screen.getByRole("main")).not.toHaveTextContent(/zbNative|Launch options/i);
    expect(screen.queryByLabelText("Enable zbNative agent")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Restore Original Files" })).not.toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "Optimization" })).toBeInTheDocument();
    expect(screen.getByLabelText("RAM allocation")).toHaveValue("8");
    expect(screen.getByRole("option", { name: "12 GB" })).toBeInTheDocument();
    expect(screen.getByText("Applied · 7 files")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Apply Optimization" })).toBeEnabled();
    expect(screen.getByText(/Delete Everything clears the entire Data Folder.*restores tracked Game originals.*removes.*added/i)).toBeVisible();
    expect(screen.getByRole("heading", { name: "Cleaning" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Delete Data" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Delete Everything" })).toBeEnabled();
    expect(screen.getByText("Primitive showcase")).toBeInTheDocument();
  });

  it("shows the top-level archive path when presets are missing and preserves ordinary Play", async () => {
    mockReadyDetection();
    const ready = invokeMock.getMockImplementation()!;
    invokeMock.mockImplementation((command: string, payload: unknown) => {
      if (command === "get_optimization_status") return Promise.resolve({ ...optimizationStatus, state: "not_applied", files: 0, available_allocations: [] });
      if (command === "get_launcher_settings") return Promise.resolve({ useAgent: false, allocationGb: null });
      return ready(command, payload);
    });
    render(<App />);
    await openSettings();
    expect(screen.getByText(detectedPaths.workshop_path + "\\mods\\13thPandemic\\Launcher.xml")).toBeInTheDocument();
    expect(screen.getByText(/No RAM presets found at the expected archive path/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Apply Optimization" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Play" })).toBeEnabled();
  });

  it("saves a selected RAM allocation and applies optimization", async () => {
    let preferences = { useAgent: false, allocationGb: null as number | null };
    invokeMock.mockImplementation((command: string, payload: { useAgent: boolean; allocationGb: number | null }) => {
      if (command === "auto_detect") return Promise.resolve(detectedPaths);
      if (command === "resolve_game_root") return Promise.resolve("C:\\ProjectZomboid");
      if (command === "get_optimization_status") return Promise.resolve(optimizationStatus);
      if (command === "get_launcher_settings") return Promise.resolve(preferences);
      if (command === "set_launcher_settings") {
        preferences = { useAgent: payload.useAgent, allocationGb: payload.allocationGb };
        return Promise.resolve(preferences);
      }
      if (command === "apply_optimizations") return Promise.resolve({ copied: 2, replaced: 1 });
      return Promise.resolve(undefined);
    });
    render(<App />);
    await openSettings();
    expect(screen.getByRole("button", { name: "Apply Optimization" })).toBeDisabled();
    fireEvent.change(screen.getByLabelText("RAM allocation"), { target: { value: "12" } });
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("set_launcher_settings", {
      workshopPath: detectedPaths.workshop_path, useAgent: false, allocationGb: 12,
    }));
    await waitFor(() => expect(screen.getByRole("button", { name: "Apply Optimization" })).toBeEnabled());
    fireEvent.click(screen.getByRole("button", { name: "Apply Optimization" }));
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("apply_optimizations", { workshopPath: detectedPaths.workshop_path }));
    await waitFor(() => expect(screen.getByRole("log")).toHaveTextContent("Optimization applied. Copied 2, replaced 1."));
  });

  it("shows native optimization status errors inline and clears them after Refresh", async () => {
    mockReadyDetection();
    const ready = invokeMock.getMockImplementation()!;
    let broken = true;
    invokeMock.mockImplementation((command: string, payload: unknown) =>
      command === "get_optimization_status" && broken
        ? Promise.reject("Launcher.xml: duplicate path")
        : ready(command, payload));
    render(<App />);
    await openSettings();
    expect(screen.getByRole("alert")).toHaveTextContent("Launcher.xml: duplicate path");
    expect(screen.getByRole("button", { name: "Apply Optimization" })).toBeDisabled();
    broken = false;
    fireEvent.click(screen.getByRole("button", { name: "Refresh" }));
    await waitFor(() => expect(screen.queryByRole("alert")).not.toBeInTheDocument());
    await waitFor(() => expect(screen.getByRole("button", { name: "Apply Optimization" })).toBeEnabled());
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

  it.each([
    ["Delete Data", "delete_data", { removed: 5 }],
    ["Delete Everything", "delete_everything", { removed: 9 }],
  ] as const)("delegates %s confirmation to native %s with workshopPath", async (label, command, result) => {
    invokeMock.mockImplementation((calledCommand: string) => {
      if (calledCommand === "auto_detect") return Promise.resolve(detectedPaths);
      if (calledCommand === "resolve_game_root") return Promise.resolve("C:\\ProjectZomboid");
      if (calledCommand === command) return Promise.resolve(result);
      return Promise.resolve(undefined);
    });
    render(<App />);
    await openSettings();
    invokeMock.mockClear();
    fireEvent.click(screen.getByRole("button", { name: label }));
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith(command, { workshopPath: detectedPaths.workshop_path }));
    await waitFor(() => expect(screen.getByRole("log")).toHaveTextContent(
      `${label} completed. Removed ${result.removed} items.`,
    ));
    expect(invokeMock.mock.calls.filter(([called]) => called === command)).toHaveLength(1);
    expect(screen.getByRole("log")).not.toHaveTextContent(/restored|optimization/i);
    console.info(`MANUAL_QA native_confirm=confirm ipc=${command} payload={workshopPath:C:\\Steam\\workshop\\3487726294}`);
  });

  it("surfaces native destructive cancellation without optimistic success", async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === "auto_detect") return Promise.resolve(detectedPaths);
      if (command === "resolve_game_root") return Promise.resolve("C:\\ProjectZomboid");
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
    act(() => listeners["pz-session-ended"]?.({ payload: { found: true } }));
    for (const name of ["Delete Everything", "Open Data Folder", "Open Game Folder", "Refresh", "Play"]) {
      expect(screen.getByRole("button", { name })).toBeDisabled();
    }
    console.info("MANUAL_QA native_confirmation_pending disabled=[Play,Deleting Data…,Delete Everything] mutation_count=1");
    resolveDelete?.({ removed: 1 });
    await waitFor(() => expect(screen.getByRole("button", { name: "Delete Data" })).toBeEnabled());
    expect(invokeMock).not.toHaveBeenCalledWith("delete_everything", expect.anything());
    console.info("MANUAL_QA native_confirmation_guard=one_mutation delete_data payload={workshopPath:C:\\Steam\\workshop\\3487726294}");
  });

  it("logs failures without optimistic success and preserves session lifecycle", async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === "auto_detect") return Promise.resolve(detectedPaths);
      if (command === "resolve_game_root") return Promise.resolve("C:\\ProjectZomboid");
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
