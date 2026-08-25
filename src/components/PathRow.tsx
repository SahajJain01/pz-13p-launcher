import { ActionButton } from "./ActionButton";

type PathRowProps = {
  readonly disabled: boolean;
  readonly label: string;
  readonly onOpen: () => void;
  readonly path: string;
};

export function PathRow({ disabled, label, onOpen, path }: PathRowProps) {
  const inputId = "path-" + label.toLowerCase().replace(/ /g, "-");

  return (
    <div className="path-row">
      <label htmlFor={inputId}>{label}</label>
      <div className="path-row__control">
        <input id={inputId} value={path} readOnly title={path} />
        <ActionButton disabled={disabled || path.length === 0} onClick={onOpen}>
          {"Open " + label}
        </ActionButton>
      </div>
    </div>
  );
}
