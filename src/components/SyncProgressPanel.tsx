import { ActionButton } from "./ActionButton";

// Mirrors the native `pack-sync-progress` payload (src-tauri/src/install/progress.rs).
export type SyncPhase = "checking" | "scanning" | "downloading" | "installing" | "done" | "import";
export type SyncProgress = {
  readonly phase: SyncPhase;
  readonly doneBytes: number;
  readonly totalBytes: number;
  readonly doneFiles: number;
  readonly totalFiles: number;
};

const PHASE_LABELS: Record<SyncPhase, string> = {
  checking: "Checking for updates",
  scanning: "Checking installed files",
  downloading: "Downloading",
  installing: "Installing files",
  done: "Finishing",
  // Emitted by the native import_workshop command, which the launcher UI no longer runs.
  import: "Copying files",
};

export function formatBytes(bytes: number): string {
  const safe = Number.isFinite(bytes) && bytes > 0 ? bytes : 0;
  if (safe >= 1_000_000_000) return (safe / 1_000_000_000).toFixed(2) + " GB";
  if (safe >= 1_000_000) return (safe / 1_000_000).toFixed(1) + " MB";
  // Small deltas never read "0.0 MB"; any non-zero size is at least 1 KB (M-5).
  return Math.ceil(safe / 1_000) + " KB";
}

function formatCount(count: number): string {
  return (Number.isFinite(count) && count > 0 ? Math.floor(count) : 0).toLocaleString("en-US");
}

export function formatEta(seconds: number): string {
  const total = Math.max(1, Math.ceil(seconds));
  if (total < 60) return "about " + total + " s left";
  const minutes = Math.ceil(total / 60);
  if (minutes < 60) return "about " + minutes + " min left";
  return "about " + Math.floor(minutes / 60) + " h " + (minutes % 60) + " min left";
}

/** Percent done, or null while the totals are unknown (an indeterminate bar). */
export function progressPercent(progress: SyncProgress): number | null {
  const ratio = progress.totalBytes > 0
    ? progress.doneBytes / progress.totalBytes
    : progress.totalFiles > 0 ? progress.doneFiles / progress.totalFiles : null;
  // Floor: 100% only when everything is done, never at 99.5% (M-5).
  return ratio === null ? null : Math.min(100, Math.max(0, Math.floor(ratio * 100)));
}

type SyncProgressPanelProps = {
  /** Null until the first progress event arrives. */
  readonly progress: SyncProgress | null;
  readonly etaSeconds: number | null;
  readonly title: string;
  readonly cancelling: boolean;
  readonly onCancel: () => void;
};

export function SyncProgressPanel({ progress, etaSeconds, title, cancelling, onCancel }: SyncProgressPanelProps) {
  const percent = progress ? progressPercent(progress) : null;
  // `invoke`/`listen` payloads are unchecked casts: an unknown phase must not render "undefined".
  const phase: string | undefined = progress ? PHASE_LABELS[progress.phase] : undefined;
  const details = progress ? [
    phase ?? "Working",
    progress.totalBytes > 0 ? formatBytes(progress.doneBytes) + " of " + formatBytes(progress.totalBytes) : null,
    progress.totalFiles > 0 ? formatCount(progress.doneFiles) + " of " + formatCount(progress.totalFiles) + " files" : null,
    etaSeconds !== null ? formatEta(etaSeconds) : null,
  ].filter(Boolean).join(" · ") : "Starting…";

  return (
    <div className="sync-progress">
      <progress className="sync-progress__bar" aria-label={title} max={100}
        value={percent ?? undefined}
        aria-valuemin={0} aria-valuemax={100} aria-valuenow={percent ?? undefined}
        aria-valuetext={percent !== null ? percent + "% · " + details : details} />
      <p className="sync-progress__details">{details}</p>
      <ActionButton busy={cancelling} onClick={onCancel}>{cancelling ? "Cancelling…" : "Cancel"}</ActionButton>
    </div>
  );
}
