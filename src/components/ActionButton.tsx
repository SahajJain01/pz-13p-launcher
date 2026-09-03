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
  ...buttonProps
}, ref) {
  const classes = ["action-button", "action-button--" + variant, "action-button--" + size, busy ? "action-button--busy" : "", className]
    .filter(Boolean)
    .join(" ");

  return (
    <button ref={ref} type={type} className={classes} {...buttonProps} aria-busy={busy} disabled={busy || disabled}>
      {children}
    </button>
  );
});
