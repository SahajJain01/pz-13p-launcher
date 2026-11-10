import { forwardRef, type ButtonHTMLAttributes, type ReactNode } from "react";

type ActionButtonProps = ButtonHTMLAttributes<HTMLButtonElement> & {
  readonly children: ReactNode;
  readonly busy?: boolean;
  readonly variant?: "primary" | "secondary" | "danger";
  readonly size?: "main" | "compact";
};

export const ActionButton = forwardRef<HTMLButtonElement, ActionButtonProps>(function ActionButton({
  busy = false,
  children,
  className = "",
  disabled = false,
  variant = "secondary",
  size = "compact",
  type = "button",
  onClick,
  ...buttonProps
}, ref) {
  const classes = ["action-button", "action-button--" + variant, "action-button--" + size, busy ? "action-button--busy" : "", className]
    .filter(Boolean)
    .join(" ");

  return (
    // Busy keeps the native button enabled (aria-disabled + click guard) so the button the
    // user just pressed keeps keyboard focus (FE-5); `disabled` stays native for real
    // unavailability. Callers' operation guards still prevent re-entry.
    <button ref={ref} type={type} className={classes} {...buttonProps}
      aria-busy={busy}
      aria-disabled={busy || undefined}
      disabled={!busy && disabled}
      onClick={event => { if (!busy) onClick?.(event); }}>
      {children}
    </button>
  );
});
