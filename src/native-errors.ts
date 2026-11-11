// The native IPC error contract (src-tauri/src/ipc_error.rs): every command error is the
// string `[E_CODE] human message`. The UI decides only on the code and shows the message
// without the prefix. This list mirrors `ErrorCode::ALL`; the shared fixture
// src-tauri/tests/fixtures/error-codes.json is asserted against both lists (Rust test
// `every_code_is_in_the_shared_fixture`, Vitest `native-errors.test.ts`).
export const NATIVE_ERROR_CODES = [
  "E_CANCELLED",
  "E_GAME_RUNNING",
  "E_GAME_ALREADY_RUNNING",
  "E_BUSY",
  "E_WORKSHOP_OPTIMIZED",
  "E_WORKSHOP_LINKED",
  "E_WORKSHOP_DELETE_INTERRUPTED",
  "E_NOT_INSTALLED",
  "E_ALREADY_INSTALLED",
  "E_UPDATE_INTERRUPTED",
  "E_BEHIND",
  "E_NEEDS_REPAIR",
  "E_STATE_CORRUPT",
  "E_OFFLINE",
  "E_DOWNGRADE",
  "E_PACK_INTEGRITY",
  "E_PACK_CONFLICT",
  "E_INVALID_PATH",
  "E_ROOT_NOT_EMPTY",
  "E_NO_INSTALL_ROOT",
  "E_NO_WORKSHOP",
  "E_INVALID_MANIFEST",
  "E_INVALID_SETTINGS",
  "E_INVALID_ARCHIVE",
  "E_NOT_FOUND",
  "E_ROOT_MISMATCH",
  "E_SOURCE_CHANGED",
  "E_DESTINATION_CHANGED",
  "E_IO",
  "E_LAUNCH_FAILED",
  "E_INTERNAL",
] as const;

export type NativeErrorCode = (typeof NATIVE_ERROR_CODES)[number];

export type NativeError = {
  /** The machine code, or null for an unknown code or an error without one. */
  readonly code: NativeErrorCode | null;
  /** The text to show, without the code prefix. */
  readonly message: string;
};

const PREFIX = /^\[(E_[A-Z_]+)\] ?/;
const KNOWN: ReadonlySet<string> = new Set(NATIVE_ERROR_CODES);

function isKnownCode(code: string): code is NativeErrorCode {
  return KNOWN.has(code);
}

/** Splits a rejected `invoke` value (raw string or Error) into code and display text. */
export function parseNativeError(error: unknown): NativeError {
  const raw = error instanceof Error ? error.message : String(error);
  const match = PREFIX.exec(raw);
  if (!match) return { code: null, message: raw };
  return { code: isKnownCode(match[1]) ? match[1] : null, message: raw.slice(match[0].length) };
}

/** Builds a coded error string the way native does (for launcher-side outcomes and tests). */
export function nativeError(code: NativeErrorCode, message: string): string {
  return "[" + code + "] " + message;
}
