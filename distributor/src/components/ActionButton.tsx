import { forwardRef, type ButtonHTMLAttributes, type ReactNode } from "react";

type ActionButtonProps = ButtonHTMLAttributes<HTMLButtonElement> & {
  readonly children: ReactNode;
  readonly busy?: boolean;
  readonly variant?: "primary" | "secondary" | "danger";
  readonly size?: "main" | "compact";
};

// The launcher's button look (same classes); busy keeps the button focusable
// (aria-disabled + click guard) so keyboard focus survives a running operation.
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
  const classes = ["action-button", "action-button--" + variant, "action-button--" + size, className]
    .filter(Boolean)
    .join(" ");
  return (
    <button ref={ref} type={type} className={classes} {...buttonProps}
      aria-busy={busy}
      aria-disabled={busy || undefined}
      disabled={!busy && disabled}
      onClick={event => { if (!busy) onClick?.(event); }}>
      {children}
    </button>
  );
});
