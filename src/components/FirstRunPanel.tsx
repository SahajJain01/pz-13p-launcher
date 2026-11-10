import { ActionButton } from "./ActionButton";

type FirstRunPanelProps = {
  /** The folder Install will use; null once a folder is already configured. */
  readonly installFolder: string | null;
  readonly legacyWorkshopPath: string | null;
  /** Set after the import was refused because the Workshop copy still has optimizations applied. */
  readonly legacyRestoreNeeded: boolean;
  readonly disabled: boolean;
  readonly choosingFolder: boolean;
  readonly importing: boolean;
  readonly restoring: boolean;
  readonly onChangeFolder: () => void;
  readonly onImport: () => void;
  readonly onRestoreLegacy: () => void;
};

export function FirstRunPanel(props: FirstRunPanelProps) {
  return (
    <div className="first-run">
      {props.installFolder !== null ? (
        <div className="path-row first-run__folder">
          <label htmlFor="install-folder">Install folder</label>
          <div className="path-row__control">
            <input id="install-folder" value={props.installFolder} readOnly title={props.installFolder} />
            <ActionButton busy={props.choosingFolder} disabled={props.disabled} onClick={props.onChangeFolder}>Change folder</ActionButton>
          </div>
        </div>
      ) : null}
      {props.legacyWorkshopPath ? (
        <section className="first-run__import" aria-labelledby="import-title">
          <h2 id="import-title">Already have the Steam Workshop copy?</h2>
          <p>
            Import copies the modpack and your saves from <code>{props.legacyWorkshopPath}</code> into the
            install folder, then downloads only what changed. Afterwards you can unsubscribe from the
            Workshop item in Steam.
          </p>
          {props.legacyRestoreNeeded ? (
            <p>
              The Workshop copy still has optimizations applied to the game folder. Restore the original
              game files on the old Workshop copy; the import then runs again.
            </p>
          ) : null}
          <div className="settings-actions">
            {props.legacyRestoreNeeded ? (
              <ActionButton busy={props.restoring} disabled={props.disabled} onClick={props.onRestoreLegacy}>
                {props.restoring ? "Restoring…" : "Restore original game files on the old Workshop copy"}
              </ActionButton>
            ) : null}
            <ActionButton busy={props.importing} disabled={props.disabled} onClick={props.onImport}>
              Import from Steam Workshop copy
            </ActionButton>
          </div>
        </section>
      ) : null}
    </div>
  );
}
