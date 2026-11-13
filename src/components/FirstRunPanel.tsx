import { ActionButton } from "./ActionButton";

type FirstRunPanelProps = {
  /** The folder Install will use; null once a folder is already configured. */
  readonly installFolder: string | null;
  readonly disabled: boolean;
  readonly choosingFolder: boolean;
  readonly onChangeFolder: () => void;
};

// First run: the install folder (default + Change). The download size and the one Install
// button are the main panel's; the old Steam Workshop copy is never imported.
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
    </div>
  );
}
