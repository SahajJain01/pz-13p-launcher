import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { StrictMode } from "react";
import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import { beforeEach, describe, expect, it, vi, type Mock } from "vitest";
import App from "./app";
import { PathListView } from "./components/PathListView";
import { parseKeep, settleKeep } from "./keep";
import { parseNativeError, type PruneReport, type PublishOutcome, type ScanReport, type Status } from "./native";

type EventPayload = { readonly payload?: unknown };
const { listeners, listenMock } = vi.hoisted(() => {
  const eventListeners: Record<string, (event: EventPayload) => void> = {};
  const mock = vi.fn((event: string, handler: (event: EventPayload) => void): Promise<() => void> => {
    eventListeners[event] = handler;
    // Like Tauri's unlisten: removes this registration only (StrictMode registers twice).
    return Promise.resolve(() => { if (eventListeners[event] === handler) delete eventListeners[event]; });
  });
  return { listeners: eventListeners, listenMock: mock };
});

vi.mock("@tauri-apps/api/event", () => ({ listen: listenMock }));
vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: vi.fn() }));

const ok = { state: "ok", message: null } as const;
const status: Status = {
  config: {
    path: "C:\\pz13p\\publisher\\publish.toml",
    exists: true,
    error: null,
    pack: "C:\\pz13p\\pack",
    site: "C:\\pz13p\\site",
    signingKey: "C:\\pz13p\\keys\\pack-signing.key",
    seedGlobs: ["mods/13thPandemic/Zomboid/options.ini", "mods/13thPandemic/Zomboid/Lua/**"],
    seedGlobsDefault: false,
    previousPublicKey: false,
  },
  pack: { state: "ok", message: "install-root layout: contains mods/13thPandemic" },
  site: ok,
  key: ok,
  live: { release: "20261101-120000", publishedAt: "2026-11-01T12:00:00Z", verified: true, signedByPrevious: false },
  liveError: null,
  freeBytes: 120 * 1024 ** 3,
};
const statusAfter: Status = { ...status, live: { ...status.live!, release: "20261113-090000", publishedAt: "2026-11-13T09:00:00Z" } };

const LAYOUT = "Pack folder: C:\\pz13p\\pack\\mods\\13thPandemic (install-root layout: contains mods/13thPandemic)";
function scanReport(overrides: Partial<ScanReport> = {}): ScanReport {
  return {
    release: "20261113-090000",
    previousRelease: "20261101-120000",
    hasChanges: true,
    layoutLine: LAYOUT,
    files: 179_801,
    seedFiles: 40,
    emptyFiles: 3,
    totalBytes: 11_700_000_000,
    added: 2,
    changed: 1,
    removed: 1,
    reusedBlobs: 170_000,
    newBlobs: 3,
    newBlobBytes: 5_000_000,
    estimatedNewPacks: 1,
    addedPaths: { paths: ["mods/13thPandemic/a.txt", "mods/13thPandemic/b.txt"], more: 0 },
    changedPaths: { paths: ["mods/13thPandemic/mod.info"], more: 0 },
    removedPaths: { paths: ["mods/13thPandemic/old.txt"], more: 0 },
    warnings: [],
    lines: [],
    ...overrides,
  };
}
const published: PublishOutcome = { kind: "published", release: "20261113-090000", previousRelease: "20261101-120000", newPacks: 1, newPackBytes: 2_000_000, lines: ["Published release 20261113-090000"] };

type Handlers = Record<string, (args?: Record<string, unknown>) => Promise<unknown>>;
let invokeMock: Mock;
function mockNative(handlers: Handlers): void {
  invokeMock.mockImplementation((command: string, args?: Record<string, unknown>) => {
    const handler = handlers[command];
    return handler ? handler(args) : Promise.reject(new Error("unexpected command " + command));
  });
}

async function renderReady(): Promise<void> {
  render(<StrictMode><App /></StrictMode>);
  await screen.findByText("20261101-120000");
  await waitFor(() => expect(screen.getByRole("button", { name: "Scan" })).not.toHaveAttribute("aria-busy", "true"));
}

function calls(command: string): unknown[][] {
  return invokeMock.mock.calls.filter(call => call[0] === command);
}

describe("Distributor", () => {
  beforeEach(() => {
    invokeMock = invoke as Mock;
    invokeMock.mockReset();
    (open as Mock).mockReset();
    listenMock.mockClear();
    for (const key of Object.keys(listeners)) delete listeners[key];
  });

  it("parses native errors by code and strips the prefix", () => {
    expect(parseNativeError("[E_BUSY] A publish is still running")).toEqual({ code: "E_BUSY", message: "A publish is still running" });
    expect(parseNativeError("plain")).toEqual({ code: null, message: "plain" });
    expect(parseNativeError("[E_UNKNOWN] x")).toEqual({ code: null, message: "[E_UNKNOWN] x" });
  });

  it("scans, shows what changed, then publishes with progress and re-reads the status", async () => {
    let isLive = false;
    let finishPublish: (value: PublishOutcome) => void = () => undefined;
    mockNative({
      get_status: () => Promise.resolve(isLive ? statusAfter : status),
      scan: () => Promise.resolve(scanReport()),
      publish: () => new Promise(resolve => { finishPublish = value => { isLive = true; resolve(value); }; }),
    });
    await renderReady();
    expect(screen.getByText(/120\.0 GiB/)).toBeInTheDocument();
    const publishButton = screen.getByRole("button", { name: "Publish" });
    expect(publishButton).toBeDisabled();

    fireEvent.click(screen.getByRole("button", { name: "Scan" }));
    const heading = await screen.findByRole("heading", { name: "Scan result" });
    await waitFor(() => expect(heading).toHaveFocus());
    expect(screen.getByText(LAYOUT)).toBeInTheDocument();
    expect(screen.getByText("2 / 1 / 1")).toBeInTheDocument();
    expect(screen.getByText("At most 1")).toBeInTheDocument();
    expect(screen.getByText("Changes since release 20261101-120000.")).toBeInTheDocument();
    expect(screen.getByText("Added (2)")).toBeInTheDocument();
    // Rows exist only while their list is open.
    expect(screen.queryByText("mods/13thPandemic/mod.info")).not.toBeInTheDocument();
    fireEvent.click(screen.getByText("Changed (1)"));
    expect(await screen.findByText("mods/13thPandemic/mod.info")).toBeInTheDocument();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();

    expect(publishButton).toBeEnabled();
    fireEvent.click(publishButton);
    // A second press while it runs never starts another publish.
    fireEvent.click(publishButton);
    expect(calls("publish")).toEqual([["publish", { force: false }]]);
    await waitFor(() => expect(listeners["distributor-progress"]).toBeDefined());
    act(() => listeners["distributor-progress"]({ payload: { operation: "publish", phase: "compressing", doneFiles: 1, totalFiles: 3, doneBytes: 1_048_576, totalBytes: 5_242_880, elapsedMs: 1000 } }));
    const bar = screen.getByRole("progressbar", { name: "Publishing" });
    expect(bar).toHaveAttribute("aria-valuenow", "20");
    expect(screen.getByText("Compressing and writing packs · 1 of 3 files · 1.0 MiB of 5.0 MiB · 1.0 MiB/s")).toBeInTheDocument();
    act(() => listeners["distributor-progress"]({ payload: { operation: "publish", phase: "switching channel", doneFiles: 0, totalFiles: 0, doneBytes: 0, totalBytes: 0, elapsedMs: 0 } }));
    expect(screen.getByText("Switching the channel (going live)")).toBeInTheDocument();

    await act(async () => finishPublish(published));
    const outcome = await screen.findByRole("heading", { name: "Release 20261113-090000 is live" });
    await waitFor(() => expect(outcome).toHaveFocus());
    expect(screen.queryByRole("progressbar")).not.toBeInTheDocument();
    // Status re-read after success; the old scan is gone, so Publish waits for a new scan.
    expect(await screen.findByText("20261113-090000")).toBeInTheDocument();
    expect(screen.queryByRole("heading", { name: "Scan result" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Publish" })).toBeDisabled();
  });

  it("maps LIVE BUT INCOMPLETE to its own screen and lets Publish run again", async () => {
    const error = "release 20261113-090000 IS LIVE; post-publish bookkeeping failed: disk full; re-run publish or prune to reconcile";
    const outcomes: PublishOutcome[] = [
      { kind: "liveIncomplete", release: "20261113-090000", error },
      { kind: "nothingChanged", previousRelease: "20261113-090000", historyRepaired: true },
      { kind: "nothingChanged", previousRelease: "20261113-090000", historyRepaired: false },
    ];
    mockNative({
      get_status: () => Promise.resolve(status),
      scan: () => Promise.resolve(scanReport()),
      publish: () => Promise.resolve(outcomes.shift()),
    });
    await renderReady();
    fireEvent.click(screen.getByRole("button", { name: "Scan" }));
    await screen.findByRole("heading", { name: "Scan result" });
    const statusReads = calls("get_status").length;
    fireEvent.click(screen.getByRole("button", { name: "Publish" }));
    const heading = await screen.findByRole("heading", { name: "LIVE BUT INCOMPLETE" });
    await waitFor(() => expect(heading).toHaveFocus());
    expect(screen.getByRole("alert")).toHaveTextContent(error);
    expect(screen.getByText("Press Publish again to finish the bookkeeping.")).toBeInTheDocument();
    expect(screen.getByText(/players already get it/)).toBeInTheDocument();
    // Live: the status is re-read.
    expect(calls("get_status")).toHaveLength(statusReads + 1);

    const again = screen.getByRole("button", { name: "Publish" });
    expect(again).toBeEnabled();
    fireEvent.click(again);
    // The re-run recorded the live release: the owner is told the bookkeeping is done.
    const done = await screen.findByRole("heading", { name: "Bookkeeping finished" });
    await waitFor(() => expect(done).toHaveFocus());
    expect(screen.getByText(/Release 20261113-090000 is live and now recorded in the publish history/)).toBeInTheDocument();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();

    // A later no-change publish with nothing to repair is the plain "Nothing published".
    fireEvent.click(screen.getByRole("button", { name: "Scan" }));
    await screen.findByRole("heading", { name: "Scan result" });
    fireEvent.click(screen.getByRole("button", { name: "Publish" }));
    expect(await screen.findByRole("heading", { name: "Nothing published" })).toBeInTheDocument();
  });

  it("memoises the path lists and renders their rows only while open", async () => {
    expect((PathListView as unknown as { $$typeof: symbol }).$$typeof).toBe(Symbol.for("react.memo"));
    const list = { paths: Array.from({ length: 50 }, (_, n) => "mods/13thPandemic/f" + n), more: 7 };
    render(<PathListView title="Added" list={list} total={57} />);
    expect(screen.queryAllByRole("listitem")).toHaveLength(0);
    expect(screen.getByText("and 7 more")).toBeInTheDocument();
    fireEvent.click(screen.getByText("Added (57)"));
    await waitFor(() => expect(screen.getAllByRole("listitem")).toHaveLength(50));
    fireEvent.click(screen.getByText("Added (57)"));
    await waitFor(() => expect(screen.queryAllByRole("listitem")).toHaveLength(0));
  });

  it("drops progress events that arrive after their run ended", async () => {
    let finishScan: (value: ScanReport) => void = () => undefined;
    mockNative({
      get_status: () => Promise.resolve(status),
      scan: () => new Promise(resolve => { finishScan = resolve; }),
    });
    await renderReady();
    fireEvent.click(screen.getByRole("button", { name: "Scan" }));
    await waitFor(() => expect(listeners["distributor-progress"]).toBeDefined());
    await act(async () => finishScan(scanReport()));
    await screen.findByRole("heading", { name: "Scan result" });
    // A late 100% sample of the finished scan (and one from another operation).
    act(() => listeners["distributor-progress"]({ payload: { operation: "scan", phase: "hashing", doneFiles: 9, totalFiles: 9, doneBytes: 100, totalBytes: 100, elapsedMs: 900 } }));
    fireEvent.click(screen.getByRole("button", { name: "Scan" }));
    const bar = await screen.findByRole("progressbar", { name: "Scanning the pack folder" });
    expect(bar).not.toHaveAttribute("aria-valuenow");
    expect(screen.getByText("Starting…")).toBeInTheDocument();
    // Another operation's sample during this run is ignored too.
    act(() => listeners["distributor-progress"]({ payload: { operation: "verify", phase: "verifying", doneFiles: 1, totalFiles: 2, doneBytes: 0, totalBytes: 0, elapsedMs: 10 } }));
    expect(screen.getByText("Starting…")).toBeInTheDocument();
    act(() => listeners["distributor-progress"]({ payload: { operation: "scan", phase: "hashing", doneFiles: 1, totalFiles: 4, doneBytes: 0, totalBytes: 0, elapsedMs: 10 } }));
    expect(bar).toHaveAttribute("aria-valuenow", "25");
    await act(async () => finishScan(scanReport()));
  });

  it("forgets a clean-up preview once a publish changed the site", async () => {
    const preview: PruneReport = {
      dryRun: true, keep: 3, keptReleases: ["r2", "r3", "r4"], deletedReleases: ["r1"], orphanReleases: [], deletedPacks: 2, freedBytes: 10,
      historyIncomplete: null, unlistedReleases: [], acceptRefused: false, acceptedHistory: false, lines: [{ warning: false, text: "would delete 1 release(s): r1" }], error: null,
    };
    mockNative({
      get_status: () => Promise.resolve(status),
      prune: () => Promise.resolve(preview),
      scan: () => Promise.resolve(scanReport()),
      publish: () => Promise.resolve(published),
    });
    await renderReady();
    fireEvent.click(screen.getByRole("button", { name: "Preview" }));
    await screen.findByRole("heading", { name: "Preview (nothing deleted)" });
    expect(screen.getByRole("button", { name: "Delete…" })).toBeEnabled();
    fireEvent.click(screen.getByRole("button", { name: "Scan" }));
    await screen.findByRole("heading", { name: "Scan result" });
    fireEvent.click(screen.getByRole("button", { name: "Publish" }));
    await screen.findByRole("heading", { name: "Release 20261113-090000 is live" });
    expect(screen.queryByRole("heading", { name: "Preview (nothing deleted)" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Delete…" })).toBeDisabled();
  });

  it("lets the Keep field be cleared and retyped, and settles it on blur", async () => {
    expect([parseKeep("5"), parseKeep(" 15 "), parseKeep(""), parseKeep("0"), parseKeep("101"), parseKeep("2.5")]).toEqual([5, 15, null, null, null, null]);
    expect([settleKeep(""), settleKeep("0"), settleKeep("500"), settleKeep("7.9")]).toEqual([3, 1, 100, 7]);
    mockNative({ get_status: () => Promise.resolve(status), prune: () => Promise.resolve({
      dryRun: true, keep: 5, keptReleases: [], deletedReleases: [], orphanReleases: [], deletedPacks: 0, freedBytes: 0,
      historyIncomplete: null, unlistedReleases: [], acceptRefused: false, acceptedHistory: false, lines: [], error: null,
    }) });
    await renderReady();
    const field = screen.getByRole("spinbutton", { name: "Keep newest" });
    const preview = screen.getByRole("button", { name: "Preview" });
    fireEvent.change(field, { target: { value: "" } });
    expect(field).toHaveValue(null);
    expect(field).toHaveAttribute("aria-invalid", "true");
    expect(preview).toBeDisabled();
    fireEvent.change(field, { target: { value: "5" } });
    expect(field).toHaveValue(5);
    expect(preview).toBeEnabled();
    fireEvent.click(preview);
    await waitFor(() => expect(calls("prune")[0][1]).toEqual({ keep: 5, dryRun: true, acceptHistory: false }));
    await screen.findByRole("heading", { name: "Preview (nothing deleted)" });
    fireEvent.change(field, { target: { value: "500" } });
    expect(screen.getByRole("button", { name: "Preview" })).toBeDisabled();
    expect(screen.getByText("Keep a whole number of releases from 1 to 100.")).toBeInTheDocument();
    fireEvent.blur(field);
    expect(field).toHaveValue(100);
    expect(screen.getByRole("button", { name: "Preview" })).toBeEnabled();
  });

  it("maps a failed publish to 'nothing changed for players' with one alert", async () => {
    mockNative({
      get_status: () => Promise.resolve(status),
      scan: () => Promise.resolve(scanReport()),
      publish: () => Promise.resolve({ kind: "failed", error: "another pz13p-publish run is using this site (C:\\pz13p\\site\\.publisher\\publish.lock is locked); wait for it to finish" }),
    });
    await renderReady();
    fireEvent.click(screen.getByRole("button", { name: "Scan" }));
    await screen.findByRole("heading", { name: "Scan result" });
    fireEvent.click(screen.getByRole("button", { name: "Publish" }));
    expect(await screen.findByRole("heading", { name: "Publish failed" })).toBeInTheDocument();
    expect(screen.getAllByRole("alert")).toHaveLength(1);
    expect(screen.getByRole("alert")).toHaveTextContent("another pz13p-publish run is using this site");
    expect(screen.getByText(/Nothing changed for players: they still get release 20261101-120000/)).toBeInTheDocument();
    // The scan stays, so the owner can press Publish again once the other run ends.
    expect(screen.getByRole("button", { name: "Publish" })).toBeEnabled();
  });

  it("warns about Launcher.xml without blocking Publish", async () => {
    mockNative({
      get_status: () => Promise.resolve(status),
      scan: () => Promise.resolve(scanReport({ warnings: ["mods/13thPandemic/Launcher.xml is missing from the pack folder: Optimize stays disabled for players."] })),
    });
    await renderReady();
    fireEvent.click(screen.getByRole("button", { name: "Scan" }));
    expect(await screen.findByText(/Optimize stays disabled for players/)).toBeInTheDocument();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Publish" })).toBeEnabled();
  });

  it("offers Publish anyway (force) only when nothing changed", async () => {
    mockNative({
      get_status: () => Promise.resolve(status),
      scan: () => Promise.resolve(scanReport({ hasChanges: false, added: 0, changed: 0, removed: 0, addedPaths: { paths: [], more: 0 }, changedPaths: { paths: [], more: 0 }, removedPaths: { paths: [], more: 0 } })),
      publish: () => Promise.reject("[E_CANCELLED] cancelled"),
    });
    await renderReady();
    expect(screen.queryByRole("button", { name: "Publish anyway…" })).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Scan" }));
    expect(await screen.findByText("No changes since release 20261101-120000. Nothing to publish.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Publish" })).toBeDisabled();
    fireEvent.click(screen.getByRole("button", { name: "Publish anyway…" }));
    await waitFor(() => expect(calls("publish")).toEqual([["publish", { force: true }]]));
    // Declining the native confirmation is silent.
    await waitFor(() => expect(screen.getByRole("button", { name: "Scan" })).not.toHaveAttribute("aria-busy", "true"));
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("shows native errors as one alert without the code and clears it on the next action", async () => {
    let scans = 0;
    mockNative({
      get_status: () => Promise.resolve(status),
      scan: () => (scans++ === 0 ? Promise.reject("[E_FAILED] 2 path(s) cannot be published; rename or remove them:\n  mods/13thPandemic/NUL.txt: reserved name") : Promise.resolve(scanReport())),
    });
    await renderReady();
    fireEvent.click(screen.getByRole("button", { name: "Scan" }));
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("2 path(s) cannot be published");
    expect(alert.textContent).not.toContain("E_FAILED");
    fireEvent.click(screen.getByRole("button", { name: "Scan" }));
    await screen.findByRole("heading", { name: "Scan result" });
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("keeps Scan disabled until the three paths are usable and saves a chosen folder", async () => {
    const unset: Status = { ...status, config: { ...status.config, exists: false, pack: null }, pack: { state: "notSet", message: null }, live: null };
    mockNative({
      get_status: () => Promise.resolve(unset),
      set_path: () => Promise.resolve(status),
    });
    render(<App />);
    expect(await screen.findByText("Nothing published yet")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Scan" })).toBeDisabled();
    expect(screen.getByText("Choose the pack folder, the site folder and the signing key first.")).toBeInTheDocument();
    (open as Mock).mockResolvedValue("D:\\server\\pack");
    fireEvent.click(screen.getByRole("button", { name: "Change pack folder" }));
    await waitFor(() => expect(calls("set_path")).toEqual([["set_path", { field: "pack", path: "D:\\server\\pack" }]]));
    expect((open as Mock).mock.calls[0][0]).toMatchObject({ directory: true });
    await waitFor(() => expect(screen.getByRole("button", { name: "Scan" })).toBeEnabled());
  });

  it("verifies the live release and shows the result line", async () => {
    mockNative({
      get_status: () => Promise.resolve(status),
      verify: () => Promise.resolve({ release: "20261101-120000", files: 9, bytes: 10, packs: 1, packBytes: 5, line: "Release 20261101-120000 verified: 9 files (10 B), 1 packs (5 B)" }),
    });
    await renderReady();
    fireEvent.click(screen.getByRole("button", { name: "Verify live release" }));
    expect(await screen.findByText("Release 20261101-120000 verified: 9 files (10 B), 1 packs (5 B)")).toBeInTheDocument();
    await waitFor(() => expect(screen.getByRole("heading", { name: "Verify" })).toHaveFocus());
  });

  it("cleans up in two steps and needs Accept history when the history is incomplete", async () => {
    const report = (overrides: Partial<PruneReport>): PruneReport => ({
      dryRun: true, keep: 3, keptReleases: ["r4"], deletedReleases: [], orphanReleases: [], deletedPacks: 0, freedBytes: 0,
      historyIncomplete: null, unlistedReleases: [], acceptRefused: false, acceptedHistory: false, lines: [{ warning: false, text: "Kept releases: r4" }], error: null,
      ...overrides,
    });
    const answers = [
      report({ historyIncomplete: "release history was missing", unlistedReleases: ["r1"] }),
      report({ dryRun: false, historyIncomplete: "release history was missing", unlistedReleases: ["r1"], lines: [{ warning: true, text: "warning: the publish history is incomplete" }] }),
      report({ dryRun: false, acceptedHistory: true, deletedReleases: ["r1"], lines: [{ warning: false, text: "deleted 1 release(s): r1" }] }),
    ];
    mockNative({ get_status: () => Promise.resolve(status), prune: () => Promise.resolve(answers.shift()) });
    await renderReady();
    const deleteButton = screen.getByRole("button", { name: "Delete…" });
    expect(deleteButton).toBeDisabled();
    fireEvent.click(screen.getByRole("button", { name: "Preview" }));
    expect(await screen.findByRole("heading", { name: "Preview (nothing deleted)" })).toBeInTheDocument();
    expect(calls("prune")[0][1]).toEqual({ keep: 3, dryRun: true, acceptHistory: false });
    expect(screen.queryByRole("button", { name: "Accept history and delete…" })).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Delete…" }));
    expect(await screen.findByRole("heading", { name: "Clean-up result" })).toBeInTheDocument();
    expect(calls("prune")[1][1]).toEqual({ keep: 3, dryRun: false, acceptHistory: false });
    fireEvent.click(screen.getByRole("button", { name: "Accept history and delete…" }));
    expect(await screen.findByText("deleted 1 release(s): r1")).toBeInTheDocument();
    expect(calls("prune")[2][1]).toEqual({ keep: 3, dryRun: false, acceptHistory: true });
    expect(within(screen.getByRole("region", { name: "Clean up old releases" })).getByRole("button", { name: "Delete…" })).toBeDisabled();
  });
});
