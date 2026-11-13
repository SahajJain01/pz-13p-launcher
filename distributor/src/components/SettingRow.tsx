import { ActionButton } from "./ActionButton";
import type { Check } from "../native";

type SettingRowProps = {
  readonly id: string;
  readonly label: string;
  readonly value: string | null;
  readonly check: Check;
  readonly busy: boolean;
  readonly onChange: () => void;
};

const STATE_TEXT: Record<Check["state"], string> = {
  notSet: "Not chosen yet",
  missing: "Not found",
  invalid: "Problem",
  ok: "OK",
};

export function SettingRow({ id, label, value, check, busy, onChange }: SettingRowProps) {
  const problem = check.state !== "ok";
  return (
    <div className="path-row">
      <label htmlFor={id}>{label}</label>
      <div className="path-row__control">
        <input id={id} readOnly value={value ?? ""} placeholder="Not chosen yet" aria-describedby={id + "-state"} />
        <ActionButton busy={busy} onClick={onChange} aria-label={"Change " + label.toLowerCase()}>Change…</ActionButton>
      </div>
      <p id={id + "-state"} className={problem ? "setting-state setting-state--problem" : "setting-state"}>
        {STATE_TEXT[check.state]}{check.message ? " · " + check.message : ""}
      </p>
    </div>
  );
}
