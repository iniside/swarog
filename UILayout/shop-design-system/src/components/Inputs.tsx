import { useId, useState } from 'react';
import type { AnchorHTMLAttributes, KeyboardEvent, ReactNode } from 'react';
import { cx } from '../lib/cx';
import { Icon } from '../icons';
import { buttonClass } from './Button';
import type { ButtonSize, ButtonVariant } from './Button';

export type TextLinkVariant = 'inline' | 'standalone' | 'external';

const linkBase =
  'focus-ring rounded-sm transition motion-strike duration-quick aria-disabled:pointer-events-none aria-disabled:opacity-50';

const linkVariants: Record<TextLinkVariant, string> = {
  inline:
    'text-text underline decoration-line underline-offset-4 hover:decoration-accent hover:text-accent active:opacity-80',
  standalone:
    'inline-flex min-h-11 items-center gap-1 font-semibold text-accent underline-offset-4 hover:underline active:opacity-80',
  external:
    'inline-flex items-baseline gap-1 text-text underline decoration-line underline-offset-4 hover:decoration-accent hover:text-accent active:opacity-80',
};

export function textLinkClass({ variant = 'inline', className }: { variant?: TextLinkVariant; className?: string } = {}): string {
  return cx(linkBase, linkVariants[variant], className);
}

export interface TextLinkProps extends AnchorHTMLAttributes<HTMLAnchorElement> {
  variant?: TextLinkVariant;
  externalLabel?: string;
}

export function TextLink({ variant = 'inline', externalLabel, className, children, rel, ...rest }: TextLinkProps) {
  const external = variant === 'external';
  return (
    <a
      className={textLinkClass({ variant, className })}
      rel={external ? cx('noopener noreferrer', rel) : rel}
      {...rest}
    >
      {children}
      {external && (
        <>
          <Icon name="external" size="xs" aria-hidden="true" className="self-center" />
          {externalLabel && <span className="sr-only">{externalLabel}</span>}
        </>
      )}
    </a>
  );
}

export function ButtonLink({
  variant = 'primary',
  size = 'md',
  block = false,
  className,
  render,
}: {
  variant?: ButtonVariant;
  size?: ButtonSize;
  block?: boolean;
  className?: string;
  render: (className: string) => ReactNode;
}) {
  return <>{render(buttonClass({ variant, size, block, className }))}</>;
}

function clamp(n: number, min: number, max: number) {
  return Math.min(max, Math.max(min, n));
}

function snap(n: number, min: number, step: number) {
  const decimals = (String(step).split('.')[1] ?? '').length;
  return Number((Math.round((n - min) / step) * step + min).toFixed(decimals));
}

const stepButton =
  'focus-ring flex min-h-11 min-w-11 items-center justify-center text-text transition motion-strike duration-quick hover:bg-raised active:bg-line disabled:cursor-not-allowed disabled:opacity-40 disabled:hover:bg-transparent';

export interface StepperProps {
  label: string;
  value: number;
  min: number;
  max: number;
  step?: number;
  onChange: (value: number) => void;
  decreaseLabel: string;
  increaseLabel: string;
  unit?: string;
  disabled?: boolean;
  error?: string;
  hideLabel?: boolean;
  className?: string;
}

export function Stepper({
  label,
  value,
  min,
  max,
  step = 1,
  onChange,
  decreaseLabel,
  increaseLabel,
  unit,
  disabled = false,
  error,
  hideLabel = false,
  className,
}: StepperProps) {
  const id = useId();
  const [draft, setDraft] = useState<string | null>(null);
  const commit = (n: number) => {
    const next = clamp(snap(n, min, step), min, max);
    if (next !== value) onChange(next);
  };
  const finish = () => {
    if (draft === null) return;
    const parsed = Number(draft.replace(',', '.'));
    setDraft(null);
    if (draft.trim() !== '' && Number.isFinite(parsed)) commit(parsed);
  };
  const onKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === 'ArrowUp') {
      event.preventDefault();
      setDraft(null);
      commit(value + step);
    } else if (event.key === 'ArrowDown') {
      event.preventDefault();
      setDraft(null);
      commit(value - step);
    } else if (event.key === 'Enter') {
      finish();
    } else if (event.key === 'Escape') {
      setDraft(null);
    }
  };
  const describedBy = cx(unit && `${id}-unit`, error && `${id}-error`) || undefined;
  return (
    <div className={cx('flex flex-col gap-2', disabled && 'opacity-60', className)}>
      <label htmlFor={id} className={cx('type-small font-semibold text-text', hideLabel && 'sr-only')}>
        {label}
      </label>
      <div className="flex items-center gap-2">
        <div
          className={cx(
            'inline-flex items-stretch overflow-hidden rounded-skin border-skin bg-surface transition motion-strike duration-quick',
            error ? 'border-danger' : 'border-line hover:border-muted focus-within:border-accent',
          )}
        >
          <button
            type="button"
            className={stepButton}
            aria-label={decreaseLabel}
            aria-controls={id}
            disabled={disabled || value <= min}
            onClick={() => commit(value - step)}
          >
            <Icon name="minus" size="sm" aria-hidden="true" />
          </button>
          <input
            id={id}
            type="text"
            inputMode={Number.isInteger(step) ? 'numeric' : 'decimal'}
            role="spinbutton"
            aria-valuemin={min}
            aria-valuemax={max}
            aria-valuenow={value}
            aria-invalid={error ? true : undefined}
            aria-describedby={describedBy}
            disabled={disabled}
            value={draft ?? String(value)}
            onChange={(event) => setDraft(event.target.value)}
            onBlur={finish}
            onKeyDown={onKeyDown}
            className="focus-ring min-h-11 w-16 border-l-hairline border-r-hairline border-line bg-transparent text-center type-body tabular-nums text-text disabled:cursor-not-allowed"
          />
          <button
            type="button"
            className={stepButton}
            aria-label={increaseLabel}
            aria-controls={id}
            disabled={disabled || value >= max}
            onClick={() => commit(value + step)}
          >
            <Icon name="plus" size="sm" aria-hidden="true" />
          </button>
        </div>
        {unit && (
          <span id={`${id}-unit`} className="type-small text-muted">
            {unit}
          </span>
        )}
      </div>
      {error && (
        <p id={`${id}-error`} role="alert" className="type-small text-danger">
          {error}
        </p>
      )}
    </div>
  );
}

export interface SliderProps {
  label: string;
  value: number;
  min: number;
  max: number;
  step?: number;
  onChange: (value: number) => void;
  format?: (value: number) => string;
  disabled?: boolean;
  hint?: string;
  className?: string;
}

export function Slider({ label, value, min, max, step = 1, onChange, format = String, disabled = false, hint, className }: SliderProps) {
  const id = useId();
  return (
    <div className={cx('flex flex-col gap-2', disabled && 'opacity-60', className)}>
      <div className="flex items-baseline justify-between gap-4">
        <label htmlFor={id} className="type-small font-semibold text-text">
          {label}
        </label>
        <output htmlFor={id} aria-live="polite" className="type-small font-semibold tabular-nums text-text">
          {format(value)}
        </output>
      </div>
      <input
        id={id}
        type="range"
        min={min}
        max={max}
        step={step}
        value={value}
        disabled={disabled}
        aria-valuetext={format(value)}
        aria-describedby={hint ? `${id}-hint` : undefined}
        onChange={(event) => onChange(Number(event.target.value))}
        className="focus-ring min-h-11 w-full cursor-pointer rounded-pill accent-accent transition motion-strike duration-quick hover:opacity-90 active:cursor-grabbing disabled:cursor-not-allowed"
      />
      <div className="flex justify-between type-caption text-muted" aria-hidden="true">
        <span>{format(min)}</span>
        <span>{format(max)}</span>
      </div>
      {hint && (
        <p id={`${id}-hint`} className="type-small text-muted">
          {hint}
        </p>
      )}
    </div>
  );
}
