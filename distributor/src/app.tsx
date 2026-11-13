import { useCallback, useEffect, useRef, useState, type RefObject } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";
import { ActionButton } from "./components/ActionButton";
import { PathListView } from "./components/PathListView";
import { ProgressPanel } from "./components/ProgressPanel";
import { SettingRow } from "./components/SettingRow";
import { DEFAULT_KEEP, MAX_KEEP, parseKeep, settleKeep } from "./keep";
import {
  NOTE_EVENT,
  PROGRESS_EVENT,
  formatBytes,
  formatCount,
  parseNativeError,
  type Operation,
  type ProgressEvent,
  type PruneReport,
  type PublishOutcome,
  type ScanReport,
  type Status,
  type VerifyReport,
} from "./native";

/** What is running. `status` and `settings` are short; the rest show progress. */
type Busy = null | "status" | "settings" | Operation | "prune";
type Field = "pack" | "site" | "signingKey";

const FIELD_LABELS: Record<Field, string> = {
  pack: "Pack folder",
  site: "Site folder",
  signingKey: "Signing key",
};

const BUSY_TITLES: Record<Operation, string> = {
  scan: "Scanning the pack folder",
  publish: "Publishing",
  verify: "Verifying the live release",
};

const LOG_LIMIT = 400;

function formatPublishedAt(value: string): string {
  const date = new Date(value);
  return Number.isNaN(date.getTime()) ? value : date.toLocaleString() + " (" + value + ")";
}

export default function App() {
  const [status, setStatus] = useState<Status | null>(null);
  const [busy, setBusy] = useState<Busy>("status");
  const [alert, setAlert] = useState<string | null>(null);
  const [progress, setProgress] = useState<ProgressEvent | null>(null);
  const [scan, setScan] = useState<ScanReport | null>(null);
  const [outcome, setOutcome] = useState<PublishOutcome | null>(null);
  const [verifyReport, setVerifyReport] = useState<VerifyReport | null>(null);
  const [prune, setPrune] = useState<PruneReport | null>(null);
  // Raw text, so clearing the field and typing never jumps (validated, settled on blur).
  const [keepText, setKeepText] = useState(String(DEFAULT_KEEP));
  const keep = parseKeep(keepText);
  const [log, setLog] = useState<string[]>([]);
  // The operation lock is a ref so a second click in the same render never starts twice.
  const busyRef = useRef<Busy>("status");
  const resultRef = useRef<HTMLHeadingElement>(null);
  const outcomeRef = useRef<HTMLHeadingElement>(null);
  const pruneRef = useRef<HTMLHeadingElement>(null);
  const focusAfter = useRef<"result" | "outcome" | "prune" | null>(null);

  const begin = (next: Exclude<Busy, null>): boolean => {
    if (busyRef.current !== null) return false;
    busyRef.current = next;
    setBusy(next);
    setAlert(null);
    setProgress(null);
    return true;
  };
  const end = () => {
    busyRef.current = null;
    setBusy(null);
    setProgress(null);
  };
  /** Every native error reaches the UI as text; a cancelled confirmation is silent. */
  const fail = (error: unknown) => {
    const parsed = parseNativeError(error);
    if (parsed.code === "E_CANCELLED") return;
    setAlert(parsed.message);
  };

  const loadStatus = useCallback(async (): Promise<void> => {
    try {
      setStatus(await invoke<Status>("get_status"));
    } catch (error) {
      fail(error);
    }
  }, []);

  useEffect(() => {
    let active = true;
    const unlisten: (() => void)[] = [];
    void listen<ProgressEvent>(PROGRESS_EVENT, event => {
      // A sample that arrives after its run ended (or from another operation) is dropped,
      // so it never shows at the start of the next run.
      if (active && busyRef.current === event.payload.operation) setProgress(event.payload);
    }).then(stop => (active ? unlisten.push(stop) : stop()));
    void listen<string>(NOTE_EVENT, event => {
      if (active) setLog(lines => [...lines, event.payload].slice(-LOG_LIMIT));
    }).then(stop => (active ? unlisten.push(stop) : stop()));
    void (async () => {
      await loadStatus();
      if (active) end();
    })();
    return () => {
      active = false;
      unlisten.forEach(stop => stop());
    };
  }, [loadStatus]);

  // Focus moves to the new result heading after an operation, never to <body>.
  useEffect(() => {
    if (busy !== null || focusAfter.current === null) return;
    const target = { result: resultRef, outcome: outcomeRef, prune: pruneRef }[focusAfter.current].current;
    focusAfter.current = null;
    target?.focus();
  }, [busy, scan, outcome, prune, verifyReport]);

  const refresh = async () => {
    if (!begin("status")) return;
    await loadStatus();
    end();
  };

  const choose = async (field: Field) => {
    if (busyRef.current !== null) return;
    const current = status?.config[field] ?? undefined;
    let picked: string | string[] | null;
    try {
      picked = await open(field === "signingKey"
        ? { title: "Choose the pack signing key (pack-signing.key)", multiple: false, directory: false, defaultPath: current, filters: [{ name: "Pack signing key", extensions: ["key"] }, { name: "All files", extensions: ["*"] }] }
        : { title: field === "pack" ? "Choose the pack folder (contains mods\\13thPandemic)" : "Choose the site folder (the web root Caddy serves)", multiple: false, directory: true, defaultPath: current });
    } catch (error) {
      fail(error);
      return;
    }
    if (typeof picked !== "string") return;
    if (!begin("settings")) return;
    try {
      setStatus(await invoke<Status>("set_path", { field, path: picked }));
      // A different pack, site or key makes the last scan meaningless.
      setScan(null);
      setOutcome(null);
      setVerifyReport(null);
      setPrune(null);
    } catch (error) {
      fail(error);
    }
    end();
  };

  const runScan = async () => {
    if (!begin("scan")) return;
    setOutcome(null);
    setVerifyReport(null);
    setLog([]);
    try {
      setScan(await invoke<ScanReport>("scan"));
      focusAfter.current = "result";
    } catch (error) {
      setScan(null);
      fail(error);
    }
    end();
  };

  const runPublish = async (force: boolean) => {
    if (!begin("publish")) return;
    setVerifyReport(null);
    try {
      const result = await invoke<PublishOutcome>("publish", { force });
      setOutcome(result);
      focusAfter.current = "outcome";
      if (result.kind === "failed") setAlert(result.error);
      if (result.kind === "liveIncomplete") setAlert(result.error);
      if (result.kind === "published" || result.kind === "liveIncomplete") {
        // What was scanned is now live (or the pack changed): scan again before the next one.
        // A clean-up preview no longer matches the site either.
        setScan(null);
        setPrune(null);
        await loadStatus();
      }
    } catch (error) {
      fail(error);
    }
    end();
  };

  const runVerify = async () => {
    if (!begin("verify")) return;
    try {
      setVerifyReport(await invoke<VerifyReport>("verify"));
      focusAfter.current = "result";
    } catch (error) {
      setVerifyReport(null);
      fail(error);
    }
    end();
  };

  const runPrune = async (dryRun: boolean, acceptHistory: boolean) => {
    if (keep === null || !begin("prune")) return;
    try {
      const report = await invoke<PruneReport>("prune", { keep, dryRun, acceptHistory });
      setPrune(report);
      focusAfter.current = "prune";
      if (report.error) setAlert(report.error);
    } catch (error) {
      fail(error);
    }
    end();
  };

  const working = busy !== null;
  const operation: Operation | null = busy === "scan" || busy === "publish" || busy === "verify" ? busy : null;
  const ready = status !== null && status.config.error === null
    && status.pack.state === "ok" && status.site.state === "ok" && status.key.state === "ok";
  const canPublish = ready && ((scan?.hasChanges ?? false) || outcome?.kind === "liveIncomplete");
  const offerForce = ready && scan !== null && !scan.hasChanges;
  const live = status?.live ?? null;

  return (
    <div className="distributor">
      <header className="distributor__header">
        <h1 className="title">13th Pandemic Distributor</h1>
        <p className="setting-hint">Publishes modpack updates for players from this server.</p>
      </header>

      {alert ? <p className="main-alert distributor__alert" role="alert">{alert}</p> : null}

      <section className="settings-section" aria-labelledby="live-heading">
        <div className="settings-section__header">
          <div>
            <h2 id="live-heading">Live release</h2>
            <p>What the player launchers download now.</p>
          </div>
          <ActionButton busy={working} onClick={() => void refresh()} aria-label="Refresh status">Refresh</ActionButton>
        </div>
        {status === null ? <p className="setting-hint">{busy === "status" ? "Reading publish.toml…" : "Status unavailable."}</p> : (
          <dl className="release-list">
            <div><dt>Release</dt><dd>{live ? live.release : status.liveError ? "Cannot read" : "Nothing published yet"}</dd></div>
            {live ? <div><dt>Published</dt><dd>{formatPublishedAt(live.publishedAt)}</dd></div> : null}
            {live && !live.verified ? <div><dt>Signature</dt><dd>Not checked (no usable signing key)</dd></div> : null}
            {live?.signedByPrevious ? <div><dt>Signature</dt><dd>Previous pack key (key change in progress)</dd></div> : null}
            <div><dt>Free space on the site drive</dt><dd>{status.freeBytes === null ? "Unknown" : formatBytes(status.freeBytes)}</dd></div>
          </dl>
        )}
        {status?.liveError ? <p className="main-warning distributor__left">{status.liveError}</p> : null}
      </section>

      <section className="settings-section" aria-labelledby="settings-heading">
        <div className="settings-section__header">
          <div>
            <h2 id="settings-heading">Settings</h2>
            <p>Saved in {status?.config.path ?? "publish.toml next to this app"}{status && !status.config.exists ? " (created when you choose the first folder)" : ""}.</p>
          </div>
        </div>
        {status?.config.error ? <p className="main-warning distributor__left">publish.toml cannot be used: {status.config.error}</p> : null}
        {status ? (
          <div className="path-list">
            <SettingRow id="pack" label={FIELD_LABELS.pack} value={status.config.pack} check={status.pack} busy={working} onChange={() => void choose("pack")} />
            <SettingRow id="site" label={FIELD_LABELS.site} value={status.config.site} check={status.site} busy={working} onChange={() => void choose("site")} />
            <SettingRow id="signingKey" label={FIELD_LABELS.signingKey} value={status.config.signingKey} check={status.key} busy={working} onChange={() => void choose("signingKey")} />
            <p className="setting-hint">
              Installed only when missing (player edits survive): {status.config.seedGlobs.join(", ")}{status.config.seedGlobsDefault ? " (default)" : ""}.
              {status.config.previousPublicKey ? " A previous pack key is set (key change); remove it from publish.toml after the first publish with the new key." : ""}
            </p>
          </div>
        ) : null}
      </section>

      <section className="settings-section" aria-labelledby="publish-heading">
        <div className="settings-section__header">
          <div>
            <h2 id="publish-heading">Publish</h2>
            <p>Scan to see what changed, then publish. Players get the new release the next time they open the launcher.</p>
          </div>
        </div>
        <div className="settings-actions">
          <ActionButton variant={canPublish ? "secondary" : "primary"} busy={working} disabled={!ready} onClick={() => void runScan()}>Scan</ActionButton>
          <ActionButton variant="primary" busy={working} disabled={!canPublish} onClick={() => void runPublish(false)}>Publish</ActionButton>
          {offerForce ? <ActionButton busy={working} onClick={() => void runPublish(true)}>Publish anyway…</ActionButton> : null}
          <ActionButton busy={working} disabled={!ready || live === null} onClick={() => void runVerify()}>Verify live release</ActionButton>
        </div>
        {!ready && status !== null ? <p className="setting-hint">Choose the pack folder, the site folder and the signing key first.</p> : null}

        {operation ? <ProgressPanel title={BUSY_TITLES[operation]} progress={progress?.operation === operation ? progress : null} /> : null}

        {outcome ? <OutcomeView outcome={outcome} headingRef={outcomeRef} liveRelease={live?.release ?? null} /> : null}

        {verifyReport && !working ? (
          <div className="distributor__result">
            <h3 ref={resultRef} tabIndex={-1}>Verify</h3>
            <p role="status">{verifyReport.line}</p>
          </div>
        ) : null}

        {scan && busy !== "scan" ? (
          <div className="distributor__result">
            <h3 ref={verifyReport ? undefined : resultRef} tabIndex={-1}>Scan result</h3>
            <p className="setting-hint">{scan.layoutLine}</p>
            {scan.warnings.map(warning => <p key={warning} className="main-warning distributor__left">{warning}</p>)}
            <p role="status">
              {scan.hasChanges
                ? scan.previousRelease ? "Changes since release " + scan.previousRelease + "." : "First publish: everything is new."
                : "No changes since release " + (scan.previousRelease ?? "") + ". Nothing to publish."}
            </p>
            <dl className="release-list">
              <div><dt>Files</dt><dd>{formatCount(scan.files)} ({formatBytes(scan.totalBytes)})</dd></div>
              <div><dt>Added / changed / removed</dt><dd>{formatCount(scan.added)} / {formatCount(scan.changed)} / {formatCount(scan.removed)}</dd></div>
              <div><dt>New data to store</dt><dd>{formatBytes(scan.newBlobBytes)} before compression ({formatCount(scan.newBlobs)} blobs)</dd></div>
              <div><dt>New packs</dt><dd>{scan.estimatedNewPacks === 0 ? "None" : "At most " + formatCount(scan.estimatedNewPacks)}</dd></div>
            </dl>
            <PathListView title="Added" list={scan.addedPaths} total={scan.added} />
            <PathListView title="Changed" list={scan.changedPaths} total={scan.changed} />
            <PathListView title="Removed" list={scan.removedPaths} total={scan.removed} />
          </div>
        ) : null}
      </section>

      <section className="settings-section" aria-labelledby="prune-heading">
        <div className="settings-section__header">
          <div>
            <h2 id="prune-heading">Clean up old releases</h2>
            <p>Deletes releases older than the newest ones you keep, and packs only they use. Preview first.</p>
          </div>
        </div>
        <div className="settings-actions">
          <label className="distributor__keep" htmlFor="keep">Keep newest
            <input id="keep" type="number" min={1} max={MAX_KEEP} value={keepText} aria-invalid={keep === null}
              aria-describedby={keep === null ? "keep-hint" : undefined}
              onChange={event => { setKeepText(event.target.value); setPrune(null); }}
              onBlur={() => setKeepText(String(settleKeep(keepText)))} />
          </label>
          <ActionButton busy={working} disabled={!status?.config.site || keep === null} onClick={() => void runPrune(true, false)}>Preview</ActionButton>
          <ActionButton variant="danger" busy={working} disabled={prune === null || !prune.dryRun || (prune.deletedReleases.length === 0 && prune.deletedPacks === 0 && prune.historyIncomplete === null)} onClick={() => void runPrune(false, false)}>Delete…</ActionButton>
          {prune?.historyIncomplete && !prune.dryRun ? (
            <ActionButton variant="danger" busy={working} onClick={() => void runPrune(false, true)}>Accept history and delete…</ActionButton>
          ) : null}
        </div>
        {keep === null ? <p id="keep-hint" className="setting-hint">Keep a whole number of releases from 1 to {MAX_KEEP}.</p> : null}
        {prune && busy !== "prune" ? (
          <div className="distributor__result">
            <h3 ref={pruneRef} tabIndex={-1}>{prune.dryRun ? "Preview (nothing deleted)" : "Clean-up result"}</h3>
            <pre className="console__log distributor__report">{prune.lines.map(line => (line.warning ? "! " : "") + line.text).join("\n")}</pre>
            {prune.historyIncomplete && prune.dryRun ? <p className="setting-hint">The publish history is incomplete. Press Delete… once to record that (nothing is deleted), check the list, then use Accept history and delete….</p> : null}
          </div>
        ) : null}
      </section>

      <details className="settings-section console">
        <summary>Publisher log</summary>
        <pre className="console__log" aria-live="off">{log.length ? log.join("\n") : "Nothing yet."}</pre>
      </details>
    </div>
  );
}

type OutcomeViewProps = {
  readonly outcome: PublishOutcome;
  readonly headingRef: RefObject<HTMLHeadingElement | null>;
  readonly liveRelease: string | null;
};

// The CLI's endings: 0 published, 2 live but incomplete, 1 failed (plus "nothing changed").
function OutcomeView({ outcome, headingRef, liveRelease }: OutcomeViewProps) {
  switch (outcome.kind) {
    case "published":
      return (
        <div className="distributor__result distributor__result--ok">
          <h3 ref={headingRef} tabIndex={-1}>Release {outcome.release} is live</h3>
          <p role="status">Players get it the next time they open the launcher. {outcome.newPacks > 0 ? formatCount(outcome.newPacks) + " new pack(s), " + formatBytes(outcome.newPackBytes) + "." : "No new packs were needed."}</p>
          <pre className="console__log distributor__report">{outcome.lines.join("\n")}</pre>
        </div>
      );
    case "nothingChanged":
      if (outcome.historyRepaired) {
        return (
          <div className="distributor__result distributor__result--ok">
            <h3 ref={headingRef} tabIndex={-1}>Bookkeeping finished</h3>
            <p role="status">Release {outcome.previousRelease ?? ""} is live and now recorded in the publish history. No files changed, so nothing new was published.</p>
          </div>
        );
      }
      return (
        <div className="distributor__result">
          <h3 ref={headingRef} tabIndex={-1}>Nothing published</h3>
          <p role="status">No changes since release {outcome.previousRelease ?? ""}. Players keep that release.</p>
        </div>
      );
    case "liveIncomplete":
      return (
        <div className="distributor__result distributor__result--warning">
          <h3 ref={headingRef} tabIndex={-1}>LIVE BUT INCOMPLETE</h3>
          <p>Release {outcome.release} is live: players already get it. The publisher could not finish its bookkeeping (error above).</p>
          <p><strong>Press Publish again to finish the bookkeeping.</strong></p>
        </div>
      );
    case "failed":
      return (
        <div className="distributor__result distributor__result--failed">
          <h3 ref={headingRef} tabIndex={-1}>Publish failed</h3>
          <p>Nothing changed for players{liveRelease ? ": they still get release " + liveRelease : ""}. Fix the cause shown above, then Scan and Publish again.</p>
        </div>
      );
  }
}
