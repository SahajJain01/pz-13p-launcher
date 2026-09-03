import type { ReactNode } from "react";

type SettingsSectionProps = {
  readonly children: ReactNode;
  readonly description?: string;
  readonly status?: string;
  readonly title: string;
};

export function SettingsSection({ children, description, status, title }: SettingsSectionProps) {
  const headingId = "settings-" + title.toLowerCase().replace(/ /g, "-");

  return (
    <section className="settings-section" aria-labelledby={headingId}>
      <div className="settings-section__header">
        <div>
          <h3 id={headingId}>{title}</h3>
          {description ? <p>{description}</p> : null}
        </div>
        {status ? <span className="settings-section__status" aria-live="polite">{status}</span> : null}
      </div>
      {children}
    </section>
  );
}
