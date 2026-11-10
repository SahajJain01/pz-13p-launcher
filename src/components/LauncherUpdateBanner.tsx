import { ActionButton } from "./ActionButton";
import { formatBytes } from "./SyncProgressPanel";

/** Where the launcher self-update is: offered, downloading (bytes so far, total if known), or installing. */
export type LauncherUpdatePhase =
  | { readonly kind: "available" }
  | { readonly kind: "downloading"; readonly downloadedBytes: number; readonly totalBytes: number | null }
  | { readonly kind: "installing" };

type LauncherUpdateBannerProps = {
  readonly version: string;
  readonly phase: LauncherUpdatePhase;
  /** Why Update now is unavailable right now (a pack operation or a game session), or null. */
  readonly blockedReason: string | null;
  /** Another launcher operation (a refresh, a settings save) is running: Update now waits. */
  readonly busy: boolean;
  readonly onUpdate: () => void;
  readonly onLater: () => void;
};

/** Percent of the download, or null while the size is unknown (an indeterminate bar). */
function downloadPercent(downloaded: number, total: number | null): number | null {
  if (total === null || !(total > 0)) return null;
  return Math.min(100, Math.max(0, Math.floor(downloaded / total * 100)));
}

function progressDetails(phase: Exclude<LauncherUpdatePhase, { kind: "available" }>): string {
  if (phase.kind === "installing") return "Installing. The launcher restarts when it finishes.";
  const total = phase.totalBytes !== null && phase.totalBytes > 0 ? " of " + formatBytes(phase.totalBytes) : "";
  return "Downloading " + formatBytes(phase.downloadedBytes) + total;
}

/**
 * A non-blocking offer to update the launcher itself; the main controls stay usable while it
 * is offered. Update now stays mounted (busy) while the update runs, so keyboard focus is kept.
 */
export function LauncherUpdateBanner({ version, phase, blockedReason, busy, onUpdate, onLater }: LauncherUpdateBannerProps) {
  const running = phase.kind !== "available";
  const percent = phase.kind === "downloading" ? downloadPercent(phase.downloadedBytes, phase.totalBytes) : phase.kind === "installing" ? 100 : null;
  const details = running ? progressDetails(phase) : null;
  return (
    <section className="launcher-update" aria-label="Launcher update">
      <p className="launcher-update__text">
        {running ? "Updating the launcher to " + version : "Launcher update " + version + " available"}
      </p>
      {running ? (
        <progress className="launcher-update__bar" aria-label={"Launcher update " + version} max={100}
          value={percent ?? undefined}
          aria-valuemin={0} aria-valuemax={100} aria-valuenow={percent ?? undefined}
          aria-valuetext={percent !== null ? percent + "% · " + details : details ?? undefined} />
      ) : null}
      {running ? <p className="launcher-update__hint" role="status">{details}</p> : null}
      {!running && blockedReason ? <p className="launcher-update__hint">{blockedReason}</p> : null}
      <div className="launcher-update__actions">
        <ActionButton busy={running} disabled={blockedReason !== null || busy} onClick={onUpdate}>
          {running ? "Updating…" : "Update now"}
        </ActionButton>
        {running ? null : <ActionButton onClick={onLater}>Later</ActionButton>}
      </div>
    </section>
  );
}
