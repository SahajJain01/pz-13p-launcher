import { formatBytes, formatCount, type ProgressEvent } from "../native";

const PHASE_LABELS: Record<string, string> = {
  hashing: "Hashing files",
  "checking packs": "Checking reused packs",
  compressing: "Compressing and writing packs",
  "writing manifest": "Writing the manifest",
  "switching channel": "Switching the channel (going live)",
  bookkeeping: "Recording the release",
  verifying: "Verifying packs",
};

export function phaseLabel(phase: string): string {
  return PHASE_LABELS[phase] ?? "Working";
}

export function progressPercent(progress: ProgressEvent): number | null {
  const ratio = progress.totalBytes > 0
    ? progress.doneBytes / progress.totalBytes
    : progress.totalFiles > 0 ? progress.doneFiles / progress.totalFiles : null;
  return ratio === null ? null : Math.min(100, Math.max(0, Math.floor(ratio * 100)));
}

type ProgressPanelProps = {
  readonly title: string;
  /** Null until the first event arrives. */
  readonly progress: ProgressEvent | null;
};

export function ProgressPanel({ title, progress }: ProgressPanelProps) {
  const percent = progress ? progressPercent(progress) : null;
  const rate = progress && progress.elapsedMs > 0 && progress.doneBytes > 0
    ? formatBytes((progress.doneBytes * 1000) / progress.elapsedMs) + "/s"
    : null;
  const details = progress ? [
    phaseLabel(progress.phase),
    progress.totalFiles > 0 ? formatCount(progress.doneFiles) + " of " + formatCount(progress.totalFiles) + (progress.phase === "verifying" || progress.phase === "checking packs" ? " packs" : " files") : null,
    progress.totalBytes > 0 ? formatBytes(progress.doneBytes) + " of " + formatBytes(progress.totalBytes) : null,
    rate,
  ].filter(Boolean).join(" · ") : "Starting…";
  return (
    <div className="sync-progress">
      <progress className="sync-progress__bar" aria-label={title} max={100}
        value={percent ?? undefined}
        aria-valuemin={0} aria-valuemax={100} aria-valuenow={percent ?? undefined}
        aria-valuetext={percent !== null ? percent + "% · " + details : details} />
      <p className="sync-progress__details">{details}</p>
    </div>
  );
}
