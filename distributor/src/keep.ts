// The clean-up's Keep field (prune --keep).

export const DEFAULT_KEEP = 3;
export const MAX_KEEP = 100;

/** The Keep field as typed: a whole number 1-100, else null (Preview stays disabled). */
export function parseKeep(text: string): number | null {
  if (!/^\d+$/.test(text.trim())) return null;
  const value = Number(text.trim());
  return value >= 1 && value <= MAX_KEEP ? value : null;
}

/** What the Keep field settles to when it loses focus. */
export function settleKeep(text: string): number {
  const value = Number(text.trim());
  if (text.trim() === "" || !Number.isFinite(value)) return DEFAULT_KEEP;
  return Math.min(MAX_KEEP, Math.max(1, Math.floor(value)));
}
