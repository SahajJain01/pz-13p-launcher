import { ActionButton } from "./ActionButton";
import { PathRow } from "./PathRow";
import { DevelopmentTools } from "./PrimitiveShowcase";
import { SettingsSection } from "./SettingsSection";

export type NativeOperation =
  | "refresh"
  | "play"
  | "deleteData"
  | "deleteEverything"
  | null;

type SettingsPanelProps = {
  readonly dataPath: string;
  readonly gamePath: string;
  readonly log: string;
  readonly sessionMessage?: string;
  readonly sessionAlert?: boolean;
  readonly onClose: () => void;
  readonly onDeleteData: () => void;
  readonly onDeleteEverything: () => void;
  readonly onOpenPath: (path: string) => void;
  readonly operation: NativeOperation;
  readonly isPlaying: boolean;
  readonly workshopDetected: boolean;
  readonly onRefresh: () => void;
};

export function SettingsPanel(props: SettingsPanelProps) {
  const disabled = props.operation !== null || props.isPlaying || !props.workshopDetected;
  const pathControlsDisabled = props.operation !== null || props.isPlaying;

  return (
    <aside className="settings-panel" aria-labelledby="settings-title">
      <header className="settings-panel__header">
        <div>
          <p className="settings-panel__eyebrow">Launcher maintenance</p>
          <h2 id="settings-title">Maintenance &amp; Console</h2>
          {props.sessionMessage && <p className="message" role={props.sessionAlert ? "alert" : "status"}>{props.sessionMessage}</p>}
        </div>
        <ActionButton autoFocus aria-label="Close Maintenance" onClick={props.onClose}>Close</ActionButton>
      </header>

      <SettingsSection title="Folders" description="Detected locations used by the launcher.">
        <div className="path-list">
          <PathRow label="Data Folder" path={props.dataPath} disabled={pathControlsDisabled} onOpen={() => props.onOpenPath(props.dataPath)} />
          <PathRow label="Game Folder" path={props.gamePath} disabled={pathControlsDisabled} onOpen={() => props.onOpenPath(props.gamePath)} />
        </div>
        <div className="settings-actions">
          <ActionButton disabled={disabled} busy={props.operation === "refresh"} onClick={props.onRefresh}>Refresh</ActionButton>
        </div>
      </SettingsSection>

      <SettingsSection title="Cleaning" description="Delete Data preserves Lua, Mods, and options.ini. Delete Everything clears the entire Data Folder, restores tracked Game originals, and removes tracked files added to Game.">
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
