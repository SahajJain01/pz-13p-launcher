import { ActionButton } from "./ActionButton";
import { PathRow } from "./PathRow";
import { DevelopmentTools } from "./PrimitiveShowcase";
import { SettingsSection } from "./SettingsSection";

export type NativeOperation =
  | "refresh"
  | "play"
  | "apply"
  | "restore"
  | "deleteData"
  | "deleteEverything"
  | null;

export type OptimizationStatus = {
  readonly destination_root: string | null;
  readonly files: number;
  readonly state: "not_applied" | "applied" | "source_changed" | "destination_changed";
};

type SettingsPanelProps = {
  readonly dataPath: string;
  readonly gamePath: string;
  readonly log: string;
  readonly onApply: () => void;
  readonly onClose: () => void;
  readonly onDeleteData: () => void;
  readonly onDeleteEverything: () => void;
  readonly onOpenPath: (path: string) => void;
  readonly onRestore: () => void;
  readonly operation: NativeOperation;
  readonly optimizationStatus: OptimizationStatus | null;
  readonly isPlaying: boolean;
  readonly workshopDetected: boolean;
};

function optimizationSummary(status: OptimizationStatus | null): string {
  if (!status) return "Status unavailable";
  const labels: Record<OptimizationStatus["state"], string> = {
    not_applied: "Not applied",
    applied: "Applied",
    source_changed: "Source changed",
    destination_changed: "Destination changed",
  };
  return labels[status.state] + " · " + status.files + " files";
}

export function SettingsPanel(props: SettingsPanelProps) {
  const disabled = props.operation !== null || props.isPlaying || !props.workshopDetected;
  const pathControlsDisabled = props.operation !== null || props.isPlaying;

  return (
    <aside className="settings-panel" aria-labelledby="settings-title">
      <header className="settings-panel__header">
        <div>
          <p className="settings-panel__eyebrow">Launcher maintenance</p>
          <h2 id="settings-title">Settings &amp; Console</h2>
        </div>
        <ActionButton autoFocus aria-label="Close Settings" onClick={props.onClose}>Close</ActionButton>
      </header>

      <SettingsSection title="Folders" description="Detected locations used by the launcher.">
        <div className="path-list">
          <PathRow label="Data Folder" path={props.dataPath} disabled={pathControlsDisabled} onOpen={() => props.onOpenPath(props.dataPath)} />
          <PathRow label="Game Folder" path={props.gamePath} disabled={pathControlsDisabled} onOpen={() => props.onOpenPath(props.gamePath)} />
        </div>
      </SettingsSection>

      <SettingsSection
        title="Optimization"
        description="Apply performance files or restore backed-up originals."
        status={optimizationSummary(props.optimizationStatus)}
      >
        <div className="settings-actions">
          <ActionButton busy={props.operation === "apply"} disabled={disabled} onClick={props.onApply}>
            {props.operation === "apply" ? "Applying…" : "Apply Optimization"}
          </ActionButton>
          <ActionButton busy={props.operation === "restore"} disabled={disabled} onClick={props.onRestore}>
            {props.operation === "restore" ? "Restoring…" : "Restore Original Files"}
          </ActionButton>
        </div>
      </SettingsSection>

      <SettingsSection title="Cleaning" description="Remove generated data or the complete local modpack data set.">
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
        <pre className="console__log" role="log" aria-live="polite">{props.log}</pre>
      </section>

      {import.meta.env.DEV ? <DevelopmentTools /> : null}
    </aside>
  );
}
