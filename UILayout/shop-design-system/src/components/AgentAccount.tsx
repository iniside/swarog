import { useId } from 'react';
import type { ReactNode } from 'react';
import { Icon } from '../icons';
import type { IconName } from '../icons';
import { cx } from '../lib/cx';
import type { Tone } from './Feedback';

const barTone: Record<'accent' | 'warning' | 'danger', string> = {
  accent: 'bg-accent',
  warning: 'bg-warning',
  danger: 'bg-danger',
};

const textTone: Record<'accent' | 'warning' | 'danger', string> = {
  accent: 'text-accent',
  warning: 'text-warning',
  danger: 'text-danger',
};

export function budgetLevel(spent: number, budget: number, nearAt = 0.8): 'normal' | 'near' | 'over' {
  if (budget <= 0 || spent >= budget) return 'over';
  return spent / budget >= nearAt ? 'near' : 'normal';
}

export function BudgetMeter({
  label,
  spent,
  budget,
  spentText,
  budgetText,
  status,
  nearAt = 0.8,
  className,
}: {
  label: string;
  spent: number;
  budget: number;
  spentText: string;
  budgetText: string;
  status: { normal: string; near: string; over: string };
  nearAt?: number;
  className?: string;
}) {
  const level = budgetLevel(spent, budget, nearAt);
  const tone = level === 'over' ? 'danger' : level === 'near' ? 'warning' : 'accent';
  const ratio = budget > 0 ? Math.min(spent / budget, 1) : 1;
  return (
    <div className={cx('flex flex-col gap-3', className)}>
      <div className="flex flex-wrap items-baseline justify-between gap-2">
        <p className="type-caption font-semibold uppercase text-muted">{label}</p>
        <p className={cx('type-small font-semibold', textTone[tone])}>{status[level]}</p>
      </div>
      <p className="type-heading">
        {spentText} <span className="type-body text-muted">/ {budgetText}</span>
      </p>
      <div
        role="meter"
        aria-label={label}
        aria-valuemin={0}
        aria-valuemax={budget}
        aria-valuenow={Math.min(spent, budget)}
        aria-valuetext={`${spentText} / ${budgetText}. ${status[level]}`}
        className="relative h-3 w-full overflow-hidden rounded-pill bg-raised"
      >
        <div className={cx('h-full rounded-pill transition-all motion-drop duration-slow motion-reduce:transition-none', barTone[tone])} style={{ width: `${ratio * 100}%` }} />
        <span aria-hidden="true" className="absolute inset-y-0 w-px bg-muted" style={{ left: `${nearAt * 100}%` }} />
      </div>
    </div>
  );
}

export function LimitField({
  label,
  hint,
  value,
  min,
  max,
  step = 10,
  unit,
  error,
  disabled,
  onChange,
}: {
  label: string;
  hint?: string;
  value: number;
  min: number;
  max: number;
  step?: number;
  unit: string;
  error?: string;
  disabled?: boolean;
  onChange: (value: number) => void;
}) {
  const id = useId();
  const described = error ? `${id}-error` : hint ? `${id}-hint` : undefined;
  const set = (raw: string) => {
    const n = Math.round(Number(raw));
    if (Number.isFinite(n)) onChange(Math.min(Math.max(n, min), max));
  };
  return (
    <div className={cx('flex flex-col gap-2', disabled && 'opacity-50')}>
      <label htmlFor={`${id}-n`} className="type-small font-semibold">
        {label}
      </label>
      <div className="flex items-center gap-4">
        <input
          type="range"
          aria-label={label}
          aria-describedby={described}
          min={min}
          max={max}
          step={step}
          value={value}
          disabled={disabled}
          onChange={(e) => set(e.target.value)}
          className="focus-ring min-h-11 flex-1 cursor-pointer rounded-pill disabled:cursor-not-allowed"
          style={{ accentColor: 'var(--ds-color-accent)' }}
        />
        <div className="flex items-center gap-2">
          <input
            id={`${id}-n`}
            type="number"
            inputMode="numeric"
            min={min}
            max={max}
            step={step}
            value={value}
            disabled={disabled}
            aria-describedby={described}
            aria-invalid={error ? true : undefined}
            onChange={(e) => set(e.target.value)}
            className="focus-ring min-h-11 w-28 rounded-skin border-skin border-line bg-surface px-3 text-right type-mono text-text transition motion-strike hover:border-muted aria-invalid:border-danger"
          />
          <span className="type-small text-muted">{unit}</span>
        </div>
      </div>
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

export function SecretField({
  label,
  value,
  masked,
  copyLabel,
  copyState = 'idle',
  copiedLabel,
  failedLabel,
  onCopy,
  note,
}: {
  label: string;
  value: string;
  masked: boolean;
  copyLabel: string;
  copyState?: 'idle' | 'copied' | 'failed';
  copiedLabel: string;
  failedLabel: string;
  onCopy?: () => void;
  note?: ReactNode;
}) {
  const id = useId();
  const shown = masked ? `${value}${'•'.repeat(16)}` : value;
  return (
    <div className="flex flex-col gap-2">
      <p id={id} className="type-small font-semibold">
        {label}
      </p>
      <div className="flex flex-wrap items-center gap-2">
        <code aria-labelledby={id} className="min-h-11 min-w-0 flex-1 break-all rounded-skin border-skin border-dashed border-line bg-raised px-3 py-3 type-mono">
          {shown}
        </code>
        {onCopy ? (
          <button
            type="button"
            onClick={onCopy}
            className="focus-ring inline-flex min-h-11 items-center gap-2 rounded-skin border-skin border-line bg-surface px-4 font-semibold transition motion-strike hover:border-accent"
          >
            <Icon name={copyState === 'copied' ? 'check' : 'copy'} size="sm" />
            {copyLabel}
          </button>
        ) : null}
      </div>
      <p aria-live="polite" className={cx('type-caption', copyState === 'failed' ? 'text-danger' : 'text-success')}>
        {copyState === 'copied' ? copiedLabel : copyState === 'failed' ? failedLabel : ''}
      </p>
      {note ? <div className="type-caption text-muted">{note}</div> : null}
    </div>
  );
}

export function ApprovalCard({
  title,
  meta,
  status,
  why,
  whyLabel,
  lines,
  totalLabel,
  total,
  actions,
  decided = false,
}: {
  title: string;
  meta: string;
  status?: ReactNode;
  why: string;
  whyLabel: string;
  lines: ReactNode;
  totalLabel: string;
  total: string;
  actions?: ReactNode;
  decided?: boolean;
}) {
  return (
    <article className={cx('flex flex-col gap-4 rounded-skin border-skin bg-surface p-5', decided ? 'border-line' : 'border-accent shadow-1')}>
      <header className="flex flex-wrap items-start justify-between gap-3">
        <div className="flex items-center gap-3">
          <span aria-hidden="true" className="flex size-10 items-center justify-center rounded-pill bg-raised text-accent">
            <Icon name="agent" />
          </span>
          <div className="flex flex-col">
            <h3 className="type-title">{title}</h3>
            <p className="type-caption text-muted">{meta}</p>
          </div>
        </div>
        {status}
      </header>
      <div className="flex flex-col gap-2">{lines}</div>
      <blockquote className="rounded-skin border-l-strong border-accent bg-raised px-4 py-3">
        <p className="type-caption font-semibold uppercase text-muted">{whyLabel}</p>
        <p className="type-small">{why}</p>
      </blockquote>
      <div className="flex flex-wrap items-center justify-between gap-4 border-t-hairline border-line pt-4">
        <p className="flex items-baseline gap-2">
          <span className="type-small text-muted">{totalLabel}</span>
          <span className="type-heading">{total}</span>
        </p>
        {actions ? <div className="flex flex-wrap gap-2">{actions}</div> : null}
      </div>
    </article>
  );
}

const rowTone: Record<Tone, string> = {
  neutral: 'text-muted',
  accent: 'text-accent',
  success: 'text-success',
  warning: 'text-warning',
  danger: 'text-danger',
  info: 'text-info',
};

export function ActivityRow({ icon, tone = 'neutral', title, time, meta, children }: { icon: IconName; tone?: Tone; title: string; time: string; meta?: ReactNode; children?: ReactNode }) {
  return (
    <li className="relative flex gap-4 pb-6 last:pb-0">
      <span aria-hidden="true" className="absolute left-5 top-11 bottom-0 w-px bg-line" />
      <span aria-hidden="true" className={cx('relative flex size-10 shrink-0 items-center justify-center rounded-pill border-skin border-line bg-surface', rowTone[tone])}>
        <Icon name={icon} size="sm" />
      </span>
      <div className="flex min-w-0 flex-1 flex-col gap-1 pt-2">
        <div className="flex flex-wrap items-baseline justify-between gap-x-3">
          <p className="font-semibold">{title}</p>
          <p className="type-caption text-muted">{time}</p>
        </div>
        {meta ? <div className="flex flex-wrap items-center gap-2 type-small text-muted">{meta}</div> : null}
        {children}
      </div>
    </li>
  );
}
