import type { ButtonHTMLAttributes, ReactNode } from 'react';
import { cx } from '../lib/cx';

export type ButtonVariant = 'primary' | 'secondary' | 'ghost' | 'danger';
export type ButtonSize = 'sm' | 'md' | 'lg';

export interface ButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: ButtonVariant;
  size?: ButtonSize;
  loading?: boolean;
  block?: boolean;
  iconStart?: ReactNode;
  iconEnd?: ReactNode;
  forceState?: 'hover' | 'focus' | 'active';
}

const variants: Record<ButtonVariant, string> = {
  primary:
    'bg-accent text-on-accent border-accent hover:shadow-glow data-[state=hover]:shadow-glow active:translate-y-px data-[state=active]:translate-y-px',
  secondary:
    'bg-transparent text-text border-line hover:border-text data-[state=hover]:border-text active:bg-raised data-[state=active]:bg-raised',
  ghost:
    'bg-transparent text-text border-transparent hover:bg-raised data-[state=hover]:bg-raised active:bg-line data-[state=active]:bg-line',
  danger:
    'bg-transparent text-danger border-danger hover:bg-raised data-[state=hover]:bg-raised active:translate-y-px',
};

const sizes: Record<ButtonSize, string> = {
  sm: 'min-h-9 px-3 type-small',
  md: 'min-h-11 px-4 type-body',
  lg: 'min-h-12 px-6 type-body-lg',
};

export interface ButtonClassOptions {
  variant?: ButtonVariant;
  size?: ButtonSize;
  block?: boolean;
  className?: string;
}

const base =
  'focus-ring inline-flex items-center justify-center gap-2 rounded-skin border-skin font-semibold transition motion-strike select-none disabled:cursor-not-allowed disabled:opacity-50 aria-disabled:cursor-not-allowed aria-disabled:opacity-50';

export function buttonClass({ variant = 'primary', size = 'md', block = false, className }: ButtonClassOptions = {}): string {
  return cx(base, block && 'w-full', variants[variant], sizes[size], className);
}

export function Button({
  variant = 'primary',
  size = 'md',
  loading = false,
  block = false,
  iconStart,
  iconEnd,
  forceState,
  disabled,
  className,
  children,
  type = 'button',
  onClick,
  ...rest
}: ButtonProps) {
  return (
    <button
      type={type}
      disabled={disabled}
      aria-busy={loading || undefined}
      data-state={forceState}
      onClick={loading ? (event) => event.preventDefault() : onClick}
      className={cx(
        base,
        forceState === 'focus' && 'outline-solid outline-focus outline-offset-focus-offset outline-accent',
        loading && 'cursor-progress',
        block && 'w-full',
        variants[variant],
        sizes[size],
        className,
      )}
      {...rest}
    >
      {loading ? (
        <span
          aria-hidden="true"
          className="size-4 animate-spin rounded-pill border-strong border-current border-t-transparent motion-reduce:animate-none"
        />
      ) : (
        iconStart
      )}
      <span>{children}</span>
      {iconEnd}
    </button>
  );
}
