// The Distributor's IPC contract (src-tauri/crates/pz13p-distributor/src/main.rs and ops.rs).
// Errors are `[E_CODE] message`; the UI decides on the code only and shows the message.

export const DISTRIBUTOR_ERROR_CODES = ["E_BUSY", "E_CANCELLED", "E_CONFIG", "E_FAILED", "E_INTERNAL"] as const;
export type DistributorErrorCode = (typeof DISTRIBUTOR_ERROR_CODES)[number];

export type NativeError = { readonly code: DistributorErrorCode | null; readonly message: string };

export function parseNativeError(error: unknown): NativeError {
  const text = typeof error === "string" ? error : error instanceof Error ? error.message : String(error);
  const match = /^\[(E_[A-Z_]+)\] ([\s\S]*)$/.exec(text);
  if (match && (DISTRIBUTOR_ERROR_CODES as readonly string[]).includes(match[1])) {
    return { code: match[1] as DistributorErrorCode, message: match[2] };
  }
  return { code: null, message: text };
}

export type Check = { readonly state: "notSet" | "missing" | "invalid" | "ok"; readonly message: string | null };

export type ConfigView = {
  readonly path: string;
  readonly exists: boolean;
  readonly error: string | null;
  readonly pack: string | null;
  readonly site: string | null;
  readonly signingKey: string | null;
  readonly seedGlobs: readonly string[];
  readonly seedGlobsDefault: boolean;
  readonly previousPublicKey: boolean;
};

export type LiveRelease = {
  readonly release: string;
  readonly publishedAt: string;
  readonly verified: boolean;
  readonly signedByPrevious: boolean;
};

export type Status = {
  readonly config: ConfigView;
  readonly pack: Check;
  readonly site: Check;
  readonly key: Check;
  readonly live: LiveRelease | null;
  readonly liveError: string | null;
  readonly freeBytes: number | null;
};

export type PathList = { readonly paths: readonly string[]; readonly more: number };

export type ScanReport = {
  readonly release: string;
  readonly previousRelease: string | null;
  readonly hasChanges: boolean;
  readonly layoutLine: string;
  readonly files: number;
  readonly seedFiles: number;
  readonly emptyFiles: number;
  readonly totalBytes: number;
  readonly added: number;
  readonly changed: number;
  readonly removed: number;
  readonly reusedBlobs: number;
  readonly newBlobs: number;
  readonly newBlobBytes: number;
  readonly estimatedNewPacks: number;
  readonly addedPaths: PathList;
  readonly changedPaths: PathList;
  readonly removedPaths: PathList;
  readonly warnings: readonly string[];
  readonly lines: readonly string[];
};

export type PublishOutcome =
  | { readonly kind: "published"; readonly release: string; readonly previousRelease: string | null; readonly newPacks: number; readonly newPackBytes: number; readonly lines: readonly string[] }
  /** `historyRepaired`: this run recorded the live release in the publish history (the
   *  bookkeeping a LIVE BUT INCOMPLETE publish left undone). */
  | { readonly kind: "nothingChanged"; readonly previousRelease: string | null; readonly historyRepaired: boolean }
  | { readonly kind: "liveIncomplete"; readonly release: string; readonly error: string }
  | { readonly kind: "failed"; readonly error: string };

export type VerifyReport = {
  readonly release: string;
  readonly files: number;
  readonly bytes: number;
  readonly packs: number;
  readonly packBytes: number;
  readonly line: string;
};

export type ReportLine = { readonly warning: boolean; readonly text: string };

export type PruneReport = {
  readonly dryRun: boolean;
  readonly keep: number;
  readonly keptReleases: readonly string[];
  readonly deletedReleases: readonly string[];
  readonly orphanReleases: readonly string[];
  readonly deletedPacks: number;
  readonly freedBytes: number;
  readonly historyIncomplete: string | null;
  readonly unlistedReleases: readonly string[];
  readonly acceptRefused: boolean;
  readonly acceptedHistory: boolean;
  readonly lines: readonly ReportLine[];
  readonly error: string | null;
};

export type Operation = "scan" | "publish" | "verify";

/** `distributor-progress`: the library's phase labels plus the publish stages. */
export type ProgressEvent = {
  readonly operation: Operation;
  readonly phase: string;
  readonly doneFiles: number;
  readonly totalFiles: number;
  readonly doneBytes: number;
  readonly totalBytes: number;
  readonly elapsedMs: number;
};

export const PROGRESS_EVENT = "distributor-progress";
export const NOTE_EVENT = "distributor-note";

/** Binary units, like the publisher's own output (KiB, MiB, GiB). */
export function formatBytes(bytes: number): string {
  const safe = Number.isFinite(bytes) && bytes > 0 ? bytes : 0;
  const units = ["B", "KiB", "MiB", "GiB", "TiB"];
  let value = safe;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return unit === 0 ? value + " B" : value.toFixed(1) + " " + units[unit];
}

export function formatCount(count: number): string {
  return (Number.isFinite(count) && count > 0 ? Math.floor(count) : 0).toLocaleString("en-US");
}
