import { ActionButton } from "./ActionButton";
import { PathRow } from "./PathRow";
import { DevelopmentTools } from "./PrimitiveShowcase";
import { SettingsSection } from "./SettingsSection";

export type NativeOperation =
  | "refresh"
  | "openWorkshop"
  | "play"
  | "apply"
  | "deleteData"
  | "deleteEverything"
  | "saveSettings"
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
  readonly dataPath: string;
  readonly gamePath: string;
  readonly log: readonly string[];
  readonly onApply: () => void;
  readonly onClose: () => void;
  readonly onDeleteData: () => void;
  readonly onDeleteEverything: () => void;
  readonly onOpenPath: (path: string) => void;
  readonly operation: NativeOperation;
  readonly optimizationStatus: OptimizationStatus | null;
  readonly isPlaying: boolean;
  readonly workshopDetected: boolean;
  readonly launcherSettings: LauncherSettings | null;
  readonly saveOutcome: "idle" | "saved" | "failed";
  readonly onSettingsChange: (settings: LauncherSettings) => void;
  readonly onRefresh: () => void;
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
  const disabled = props.operation !== null || props.isPlaying || !props.workshopDetected;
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
        <ActionButton autoFocus aria-label="Close Settings" onClick={props.onClose}>Close</ActionButton>
      </header>

      {props.lastError ? <p className="main-alert settings-panel__alert" role="alert">{props.lastError}</p> : null}

      <SettingsSection title="Folders" description="Detected locations used by the launcher.">
        <div className="path-list">
          <PathRow label="Data Folder" path={props.dataPath} disabled={pathControlsDisabled} onOpen={() => props.onOpenPath(props.dataPath)} />
          <PathRow label="Game Folder" path={props.gamePath} disabled={pathControlsDisabled} onOpen={() => props.onOpenPath(props.gamePath)} />
        </div>
      </SettingsSection>

      <SettingsSection title="Launch options" description="Preferences are saved per Workshop installation, outside the Data Folder.">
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
          ? <p className="setting-hint" role="alert">Optimization unavailable: {props.optimizationError}</p>
          : !allocations.length && props.workshopDetected
            ? <p className="setting-hint">No RAM presets found at the expected archive path. Update the modpack in Steam, then Refresh. Launcher.xml must be beside the Zomboid folder.</p>
            : null}
        <div className="settings-actions">
          <ActionButton busy={props.operation === "apply"} disabled={disabled || !props.launcherSettings?.allocationGb || !allocations.includes(props.launcherSettings.allocationGb)} onClick={props.onApply}>
            {props.operation === "apply" ? "Applying…" : "Apply Optimization"}
          </ActionButton>
          <ActionButton disabled={disabled} busy={props.operation === "refresh"} onClick={props.onRefresh}>Refresh</ActionButton>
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
