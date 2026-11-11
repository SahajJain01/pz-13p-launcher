import type { ReactNode, Ref } from "react";
import { ActionButton } from "./ActionButton";
import { PathRow } from "./PathRow";
import { DevelopmentTools } from "./PrimitiveShowcase";
import { SettingsSection } from "./SettingsSection";

export type NativeOperation =
  | "refresh"
  | "chooseFolder"
  | "install"
  | "import"
  | "update"
  | "verify"
  | "restoreLegacy"
  | "play"
  | "apply"
  | "deleteData"
  | "deleteEverything"
  | "saveSettings"
  | "launcherUpdate"
  | null;

export type OptimizationStatus = {
  readonly available_allocations: readonly number[];
  readonly destination_root: string | null;
  readonly files: number;
  readonly state: "not_applied" | "applied" | "source_changed" | "destination_changed";
};

export type LauncherSettings = { readonly useAgent: boolean; readonly allocationGb: number | null };

type SettingsPanelProps = {
  readonly archivePath: string;
  readonly optimizationError: string | null;
  /** The launcher's current operation error; shown here while Settings is open. */
  readonly lastError: string | null;
  readonly installRoot: string;
  readonly dataPath: string;
  readonly gamePath: string;
  readonly installedRelease: string | null;
  /** The published release, or null when unknown (offline or the check failed). */
  readonly channelRelease: string | null;
  readonly offline: boolean;
  /** Verify needs the update server (offline). On a rolled-back channel native verifies against the installed release. */
  readonly verifyUnavailable: boolean;
  readonly onVerify: () => void;
  /** The old Steam Workshop copy when it still has optimizations applied; null hides the restore. */
  readonly legacyRestorePath: string | null;
  readonly onRestoreLegacy: () => void;
  readonly log: readonly string[];
  readonly onApply: () => void;
  readonly onClose: () => void;
  readonly onDeleteData: () => void;
  readonly onDeleteEverything: () => void;
  readonly onOpenPath: (path: string) => void;
  readonly operation: NativeOperation;
  readonly optimizationStatus: OptimizationStatus | null;
  readonly isPlaying: boolean;
  /** False until an install folder is configured; maintenance actions need one. */
  readonly installRootConfigured: boolean;
  readonly launcherSettings: LauncherSettings | null;
  readonly saveOutcome: "idle" | "saved" | "failed";
  readonly onSettingsChange: (settings: LauncherSettings) => void;
  readonly onRefresh: () => void;
  /** The running pack task's progress and Cancel (rendered in the Modpack section, FF-4), or null. */
  readonly progress?: ReactNode;
  /** The Close button, the focus target when a focused Settings control unmounts (FF-3). */
  readonly closeButtonRef?: Ref<HTMLButtonElement>;
};

function optimizationSummary(status: OptimizationStatus | null): string {
  if (!status) return "Status unavailable";
  const labels: Record<OptimizationStatus["state"], string> = {
    not_applied: "Not applied",
    applied: "Applied",
    source_changed: "Source changed",
    destination_changed: "Destination changed",
  };
  // `invoke<T>` is an unchecked cast; an unknown native state must not render "undefined".
  const label: string | undefined = labels[status.state];
  return (label ?? "Unknown state") + " · " + status.files + " files";
}

export function SettingsPanel(props: SettingsPanelProps) {
  const disabled = props.operation !== null || props.isPlaying || !props.installRootConfigured;
  const pathControlsDisabled = props.operation !== null || props.isPlaying;
  const allocations = props.optimizationStatus?.available_allocations ?? [];

  return (
    <aside className="settings-panel" aria-labelledby="settings-title"
      onKeyDown={event => { if (event.key === "Escape") { event.stopPropagation(); props.onClose(); } }}>
      <header className="settings-panel__header">
        <div>
          <p className="settings-panel__eyebrow">Launcher maintenance</p>
          <h2 id="settings-title">Settings &amp; Console</h2>
        </div>
        <ActionButton ref={props.closeButtonRef} autoFocus aria-label="Close Settings" onClick={props.onClose}>Close</ActionButton>
      </header>

      {props.lastError ? <p className="main-alert settings-panel__alert" role="alert">{props.lastError}</p> : null}

      <SettingsSection title="Folders" description="Locations used by the launcher.">
        <div className="path-list">
          <PathRow label="Install Folder" path={props.installRoot} disabled={pathControlsDisabled} onOpen={() => props.onOpenPath(props.installRoot)} />
          <PathRow label="Data Folder" path={props.dataPath} disabled={pathControlsDisabled} onOpen={() => props.onOpenPath(props.dataPath)} />
          <PathRow label="Game Folder" path={props.gamePath} disabled={pathControlsDisabled} onOpen={() => props.onOpenPath(props.gamePath)} />
        </div>
      </SettingsSection>

      <SettingsSection title="Modpack" description="Verify files re-checks every installed file against the published release and repairs any that changed.">
        <dl className="release-list">
          <div><dt>Installed release</dt><dd>{props.installedRelease ?? "Not installed"}</dd></div>
          <div><dt>Available release</dt><dd>{props.channelRelease ?? (props.offline ? "Unavailable (offline)" : "Unknown")}</dd></div>
        </dl>
        <div className="settings-actions">
          <ActionButton busy={props.operation === "verify"} disabled={disabled || props.installedRelease === null || props.verifyUnavailable} onClick={props.onVerify}>
            {props.operation === "verify" ? "Verifying…" : "Verify files"}
          </ActionButton>
        </div>
        {props.verifyUnavailable && props.installedRelease !== null
          ? <p className="setting-hint">Verify files needs the update server. Check your connection, then Refresh.</p>
          : null}
        {props.progress ?? null}
      </SettingsSection>

      <SettingsSection title="Launch options" description="Preferences are saved per install folder, outside the Data Folder.">
        <label className="setting-checkbox">
          <input type="checkbox" checked={props.launcherSettings?.useAgent ?? false}
            disabled={disabled || !props.launcherSettings}
            onChange={event => { if (props.launcherSettings) props.onSettingsChange({ ...props.launcherSettings, useAgent: event.target.checked }); }} />
          Enable zbNative agent
        </label>
        <p className="setting-hint" role="status">{props.operation === "saveSettings" ? "Saving settings…" : !props.launcherSettings ? "Settings unavailable. Refresh to retry." : props.saveOutcome === "failed" ? "Save failed. Previous settings kept." : props.saveOutcome === "saved" ? "Settings saved" : "Preferences loaded"}</p>
      </SettingsSection>

      <SettingsSection
        title="Optimization"
        description="Select RAM manually, then apply Launcher.xml. Source or allocation changes require Delete Everything before reapplying."
        status={optimizationSummary(props.optimizationStatus)}
      >
        <label className="setting-field" htmlFor="ram-allocation">RAM allocation</label>
        <select id="ram-allocation" className="setting-select" required
          value={props.launcherSettings?.allocationGb ?? ""}
          disabled={disabled || !props.launcherSettings || !allocations.length}
          onChange={event => { if (props.launcherSettings) props.onSettingsChange({ ...props.launcherSettings, allocationGb: event.target.value ? Number(event.target.value) : null }); }}>
          <option value="" disabled>Select RAM allocation</option>
          {allocations.map(gb => <option key={gb} value={gb}>{gb} GB</option>)}
        </select>
        {props.archivePath ? <p className="setting-hint">Expected archive: <code>{props.archivePath}</code></p> : null}
        {props.optimizationError
          // Exactly one role="alert" in Settings at a time (M-6): the launcher error wins.
          ? <p className="setting-hint" role={props.lastError ? undefined : "alert"}>Optimization unavailable: {props.optimizationError}</p>
          : !allocations.length && props.installRootConfigured
            ? <p className="setting-hint">No RAM presets found at the expected archive path. Install or update the modpack, then Refresh. Launcher.xml must be beside the Zomboid folder.</p>
            : null}
        {props.legacyRestorePath ? (
          <p className="setting-hint">
            The old Steam Workshop copy at <code>{props.legacyRestorePath}</code> still has optimizations applied
            to the game folder. Restore its original game files before applying optimizations here.
          </p>
        ) : null}
        <div className="settings-actions">
          {props.legacyRestorePath ? (
            <ActionButton busy={props.operation === "restoreLegacy"} disabled={props.operation !== null || props.isPlaying} onClick={props.onRestoreLegacy}>
              {props.operation === "restoreLegacy" ? "Restoring…" : "Restore original game files on the old Workshop copy"}
            </ActionButton>
          ) : null}
          <ActionButton busy={props.operation === "apply"} disabled={disabled || !props.launcherSettings?.allocationGb || !allocations.includes(props.launcherSettings.allocationGb)} onClick={props.onApply}>
            {props.operation === "apply" ? "Applying…" : "Apply Optimization"}
          </ActionButton>
          {/* Distinct from the main panel's "Refresh modpack status" (M-13). */}
          <ActionButton aria-label="Refresh settings and status" disabled={disabled} busy={props.operation === "refresh"} onClick={props.onRefresh}>Refresh</ActionButton>
        </div>
      </SettingsSection>

      <SettingsSection title="Cleaning" description="The top-level Launcher.xml is preserved outside Data. Delete Data preserves Lua, Mods, and options.ini. Delete Everything clears all Data and automatically restores vanilla Game files changed by Optimization.">
        <div className="settings-actions">
          <ActionButton variant="danger" busy={props.operation === "deleteData"} disabled={disabled} onClick={props.onDeleteData}>
            {props.operation === "deleteData" ? "Deleting Data…" : "Delete Data"}
          </ActionButton>
          <ActionButton variant="danger" busy={props.operation === "deleteEverything"} disabled={disabled} onClick={props.onDeleteEverything}>
            {props.operation === "deleteEverything" ? "Deleting Everything…" : "Delete Everything"}
          </ActionButton>
        </div>
      </SettingsSection>

      <section className="console" aria-labelledby="console-title">
        <h3 id="console-title">Console</h3>
        {/* One node per entry: appends add nodes instead of replacing one growing text node,
            so screen readers announce only the new line (role="log" is polite by default). */}
        <div className="console__log" role="log">
          {props.log.map((entry, index) => <div key={index}>{entry}</div>)}
        </div>
      </section>

      {import.meta.env.DEV ? <DevelopmentTools /> : null}
    </aside>
  );
}
