import { useId } from 'react';
import type { InputHTMLAttributes, ReactNode } from 'react';
import { Icon } from '../icons';
import { cx } from '../lib/cx';

type NativeProps = Omit<InputHTMLAttributes<HTMLInputElement>, 'type' | 'className'>;

export interface ChoiceProps extends NativeProps {
  label: ReactNode;
  hint?: string;
  className?: string;
}

const row = 'flex min-h-11 cursor-pointer items-center gap-3 has-disabled:cursor-not-allowed has-disabled:opacity-50';

export function Checkbox({ label, hint, className, ...rest }: ChoiceProps) {
  return (
    <label className={cx(row, className)}>
      <span className="relative flex size-5 shrink-0">
        <input
          type="checkbox"
          className="focus-ring peer size-5 shrink-0 cursor-pointer appearance-none rounded-sm border-skin border-line bg-surface transition motion-strike hover:border-muted checked:border-accent checked:bg-accent aria-invalid:border-danger disabled:cursor-not-allowed"
          {...rest}
        />
        <Icon name="check" size="sm" strokeWidth={3} className="pointer-events-none absolute left-0.5 top-0.5 text-on-accent opacity-0 transition motion-strike peer-checked:opacity-100" />
      </span>
      <span className="flex flex-col">
        <span>{label}</span>
        {hint ? <span className="type-caption text-muted">{hint}</span> : null}
      </span>
    </label>
  );
}

export function Radio({ label, hint, className, ...rest }: ChoiceProps) {
  return (
    <label className={cx(row, className)}>
      <input
        type="radio"
        className="focus-ring size-5 shrink-0 appearance-none rounded-pill border-skin border-line bg-surface transition motion-strike hover:border-muted checked:border-accent checked:shadow-[inset_0_0_0_4px_var(--ds-color-surface)] checked:bg-accent"
        {...rest}
      />
      <span className="flex flex-col">
        <span>{label}</span>
        {hint ? <span className="type-caption text-muted">{hint}</span> : null}
      </span>
    </label>
  );
}

export function Switch({ label, hint, className, ...rest }: ChoiceProps) {
  return (
    <label className={cx(row, 'justify-between', className)}>
      <span className="flex flex-col">
        <span>{label}</span>
        {hint ? <span className="type-caption text-muted">{hint}</span> : null}
      </span>
      <span className="relative inline-flex h-6 w-11 shrink-0 items-center">
        <input
          type="checkbox"
          role="switch"
          className="focus-ring peer absolute inset-0 size-full cursor-pointer appearance-none rounded-pill border-skin border-line bg-raised transition motion-strike checked:border-accent checked:bg-accent"
          {...rest}
        />
        <span
          aria-hidden="true"
          className="pointer-events-none absolute left-1 size-4 rounded-pill bg-text transition motion-strike peer-checked:translate-x-5 peer-checked:bg-on-accent"
        />
      </span>
    </label>
  );
}

export interface SegmentedOption<T extends string> {
  value: T;
  label: ReactNode;
}

export interface SegmentedProps<T extends string> {
  label: string;
  value: T;
  options: SegmentedOption<T>[];
  onChange: (value: T) => void;
  size?: 'sm' | 'md';
  className?: string;
}

export function Segmented<T extends string>({ label, value, options, onChange, size = 'md', className }: SegmentedProps<T>) {
  const name = useId();
  return (
    <fieldset className={cx('inline-flex rounded-skin border-skin border-line', className)}>
      <legend className="sr-only">{label}</legend>
      {options.map((option) => (
        <label
          key={option.value}
          className={cx(
            'flex cursor-pointer items-center px-3 transition motion-strike first:rounded-l-skin last:rounded-r-skin has-checked:bg-accent has-checked:text-on-accent has-focus-visible:outline-solid has-focus-visible:outline-focus has-focus-visible:outline-accent',
            size === 'sm' ? 'min-h-9 type-caption' : 'min-h-11 type-small',
          )}
        >
          <input
            type="radio"
            name={name}
            className="sr-only"
            checked={option.value === value}
            onChange={() => onChange(option.value)}
          />
          {option.label}
        </label>
      ))}
    </fieldset>
  );
}

export interface StarInputProps {
  name: string;
  legend: string;
  /** 0: none chosen yet. */
  value: number;
  onChange: (stars: number) => void;
  /** What a star is called: "3 stars". */
  label: (stars: number) => string;
  error?: string;
}

/** One to five stars as radios: arrows move among them, each is read by its name. */
export function StarInput({ name, legend, value, onChange, label, error }: StarInputProps) {
  const errorId = `${useId()}-error`;
  return (
    <fieldset className="flex flex-col gap-1" aria-describedby={error ? errorId : undefined}>
      <legend className="type-small font-semibold">{legend}</legend>
      <div className="flex">
        {[1, 2, 3, 4, 5].map((stars) => (
          <label key={stars} className="flex size-11 cursor-pointer items-center justify-center rounded-sm has-focus-visible:outline-2 has-focus-visible:outline-accent">
            <input type="radio" name={name} value={stars} className="sr-only" checked={value === stars} onChange={() => onChange(stars)} />
            <span className="sr-only">{label(stars)}</span>
            <Icon name="star" className={stars <= value ? 'fill-accent text-accent' : 'fill-none text-muted'} />
          </label>
        ))}
      </div>
      {error ? (
        <p id={errorId} className="type-caption text-danger">
          {error}
        </p>
      ) : null}
    </fieldset>
  );
}

export interface QuantityControlProps {
  label: string;
  value: number;
  min?: number;
  max: number;
  onChange: (value: number) => void;
  refusal?: (max: number) => string;
  decreaseLabel: string;
  increaseLabel: string;
  className?: string;
}

export function QuantityControl({
  label,
  value,
  min = 1,
  max,
  onChange,
  refusal,
  decreaseLabel,
  increaseLabel,
  className,
}: QuantityControlProps) {
  const atMax = value >= max;
  const button =
    'focus-ring flex size-11 items-center justify-center text-text transition motion-strike hover:bg-raised disabled:opacity-40';
  return (
    <div className={cx('flex flex-col gap-1', className)}>
      <div role="group" aria-label={label} className="inline-flex w-fit items-center rounded-skin border-skin border-line">
        <button type="button" className={button} aria-label={decreaseLabel} disabled={value <= min} onClick={() => onChange(value - 1)}>
          <Icon name="minus" size="sm" />
        </button>
        <output aria-live="polite" className="type-mono w-10 text-center tabular-nums">
          {value}
        </output>
        <button
          type="button"
          className={button}
          aria-label={increaseLabel}
          aria-disabled={atMax || undefined}
          onClick={() => (atMax ? onChange(value) : onChange(value + 1))}
        >
          <Icon name="plus" size="sm" />
        </button>
      </div>
      {atMax && refusal ? (
        <p role="status" className="type-caption text-warning">
          {refusal(max)}
        </p>
      ) : null}
    </div>
  );
}
