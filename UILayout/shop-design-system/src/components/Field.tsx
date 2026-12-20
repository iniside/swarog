import { useId } from 'react';
import type { InputHTMLAttributes, ReactNode, SelectHTMLAttributes, TextareaHTMLAttributes } from 'react';
import { Icon } from '../icons';
import { cx } from '../lib/cx';

interface FieldShellProps {
  label: string;
  hint?: string;
  error?: string;
  hideLabel?: boolean;
  className?: string;
}

const control =
  'focus-ring w-full min-h-11 rounded-skin border-skin border-line bg-surface px-3 text-text placeholder:text-muted transition motion-strike hover:border-muted disabled:cursor-not-allowed disabled:opacity-50 aria-invalid:border-danger';

function Shell({
  id,
  label,
  hint,
  error,
  hideLabel,
  className,
  children,
}: FieldShellProps & { id: string; children: ReactNode }) {
  return (
    <div className={cx('flex flex-col gap-1', className)}>
      <label htmlFor={id} className={cx('type-small font-semibold', hideLabel && 'sr-only')}>
        {label}
      </label>
      {children}
      {hint && !error ? (
        <p id={`${id}-hint`} className="type-caption text-muted">
          {hint}
        </p>
      ) : null}
      {error ? (
        <p id={`${id}-error`} className="type-caption text-danger">
          {error}
        </p>
      ) : null}
    </div>
  );
}

function describedBy(id: string, hint?: string, error?: string) {
  if (error) return `${id}-error`;
  if (hint) return `${id}-hint`;
  return undefined;
}

export type InputProps = FieldShellProps & Omit<InputHTMLAttributes<HTMLInputElement>, 'className'>;

export function Input({ label, hint, error, hideLabel, className, id, ...rest }: InputProps) {
  const auto = useId();
  const fieldId = id ?? auto;
  return (
    <Shell id={fieldId} label={label} hint={hint} error={error} hideLabel={hideLabel} className={className}>
      <input
        id={fieldId}
        aria-invalid={error ? true : undefined}
        aria-describedby={describedBy(fieldId, hint, error)}
        className={control}
        {...rest}
      />
    </Shell>
  );
}

export type TextareaProps = FieldShellProps & Omit<TextareaHTMLAttributes<HTMLTextAreaElement>, 'className'>;

export function Textarea({ label, hint, error, hideLabel, className, id, rows = 4, ...rest }: TextareaProps) {
  const auto = useId();
  const fieldId = id ?? auto;
  return (
    <Shell id={fieldId} label={label} hint={hint} error={error} hideLabel={hideLabel} className={className}>
      <textarea
        id={fieldId}
        rows={rows}
        aria-invalid={error ? true : undefined}
        aria-describedby={describedBy(fieldId, hint, error)}
        className={cx(control, 'py-2')}
        {...rest}
      />
    </Shell>
  );
}

export interface SelectOption {
  value: string;
  label: string;
  disabled?: boolean;
}

export type SelectProps = FieldShellProps &
  Omit<SelectHTMLAttributes<HTMLSelectElement>, 'className'> & { options?: SelectOption[] };

const selectControl = cx(
  control,
  'appearance-none cursor-pointer pr-10 *:bg-surface *:text-text',
);

export function Select({ label, hint, error, hideLabel, className, id, options = [], children, ...rest }: SelectProps) {
  const auto = useId();
  const fieldId = id ?? auto;
  return (
    <Shell id={fieldId} label={label} hint={hint} error={error} hideLabel={hideLabel} className={className}>
      <span className="relative flex">
        <select
          id={fieldId}
          aria-invalid={error ? true : undefined}
          aria-describedby={describedBy(fieldId, hint, error)}
          className={selectControl}
          {...rest}
        >
          {children ??
            options.map((option) => (
              <option key={option.value} value={option.value} disabled={option.disabled}>
                {option.label}
              </option>
            ))}
        </select>
        <Icon name="chevronDown" size="sm" className="pointer-events-none absolute right-3 top-1/2 -translate-y-1/2 text-muted" />
      </span>
    </Shell>
  );
}

export interface SearchFieldProps extends Omit<InputHTMLAttributes<HTMLInputElement>, 'className' | 'type'> {
  label: string;
  intent?: boolean;
  icon?: ReactNode;
  trailing?: ReactNode;
  className?: string;
}

export function SearchField({ label, intent = false, icon, trailing, className, id, ...rest }: SearchFieldProps) {
  const auto = useId();
  const fieldId = id ?? auto;
  return (
    <div
      className={cx(
        'flex min-h-11 items-center gap-2 rounded-skin border-skin bg-surface px-3 transition motion-strike focus-within:border-accent',
        intent ? 'border-accent shadow-glow' : 'border-line',
        className,
      )}
    >
      <label htmlFor={fieldId} className="sr-only">
        {label}
      </label>
      <span aria-hidden="true" className={cx('flex transition motion-heat', intent ? 'text-accent' : 'text-muted')}>
        {icon ?? <Icon name={intent ? 'sparkles' : 'search'} />}
      </span>
      <input
        id={fieldId}
        type="search"
        className="min-h-10 w-full bg-transparent text-text outline-none placeholder:text-muted"
        {...rest}
      />
      {trailing}
    </div>
  );
}
