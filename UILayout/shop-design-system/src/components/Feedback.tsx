import { useEffect, useState } from 'react';
import type { ButtonHTMLAttributes, ReactNode } from 'react';
import { Icon } from '../icons';
import type { IconName } from '../icons';
import { cx } from '../lib/cx';

export type Tone = 'neutral' | 'accent' | 'success' | 'warning' | 'danger' | 'info';

const toneText: Record<Tone, string> = {
  neutral: 'text-muted',
  accent: 'text-accent',
  success: 'text-success',
  warning: 'text-warning',
  danger: 'text-danger',
  info: 'text-info',
};

const toneBorder: Record<Tone, string> = {
  neutral: 'border-line',
  accent: 'border-accent',
  success: 'border-success',
  warning: 'border-warning',
  danger: 'border-danger',
  info: 'border-info',
};

const toneDot: Record<Tone, string> = {
  neutral: 'bg-muted',
  accent: 'bg-accent',
  success: 'bg-success',
  warning: 'bg-warning',
  danger: 'bg-danger',
  info: 'bg-info',
};

export interface ChipProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  selected?: boolean;
  onRemove?: () => void;
  removeLabel?: string;
}

export function Chip({ selected = false, onRemove, removeLabel, className, children, ...rest }: ChipProps) {
  return (
    <span
      className={cx(
        'inline-flex min-h-9 items-center rounded-pill border-skin type-small transition motion-strike',
        selected ? 'border-accent bg-accent text-on-accent' : 'border-line text-text hover:border-text',
        className,
      )}
    >
      <button type="button" aria-pressed={selected} className="focus-ring min-h-9 rounded-pill px-3" {...rest}>
        {children}
      </button>
      {onRemove ? (
        <button type="button" aria-label={removeLabel} onClick={onRemove} className="focus-ring flex min-h-9 items-center rounded-pill pr-3 opacity-80 hover:opacity-100">
          <Icon name="close" size="sm" />
        </button>
      ) : null}
    </span>
  );
}

export function Badge({ tone = 'accent', children, className }: { tone?: Tone; children: ReactNode; className?: string }) {
  return (
    <span
      className={cx(
        'inline-flex items-center rounded-sm border-hairline px-2 type-caption font-semibold uppercase',
        tone === 'accent' ? 'border-accent bg-accent text-on-accent' : cx(toneBorder[tone], toneText[tone]),
        className,
      )}
    >
      {children}
    </span>
  );
}

export function Tag({ children, className }: { children: ReactNode; className?: string }) {
  return (
    <span className={cx('inline-flex items-center rounded-sm bg-raised px-2 type-caption text-muted', className)}>
      {children}
    </span>
  );
}

export function StatusPill({ tone, label, live = false, className }: { tone: Tone; label: string; live?: boolean; className?: string }) {
  return (
    <span
      className={cx(
        'inline-flex items-center gap-2 rounded-pill border-hairline px-3 py-1 type-caption font-semibold',
        toneBorder[tone],
        toneText[tone],
        className,
      )}
    >
      <span aria-hidden="true" className={cx('size-2 rounded-pill', toneDot[tone], live && 'animate-pulse motion-reduce:animate-none')} />
      {label}
    </span>
  );
}

export interface BannerProps {
  tone?: Tone;
  title: string;
  children?: ReactNode;
  action?: ReactNode;
  icon?: ReactNode;
  className?: string;
}

const bannerIcon: Record<Tone, IconName> = {
  neutral: 'info',
  accent: 'flame',
  success: 'checkCircle',
  warning: 'alert',
  danger: 'error',
  info: 'info',
};

export function Banner({ tone = 'info', title, children, action, icon, className }: BannerProps) {
  return (
    <div
      role={tone === 'danger' ? 'alert' : 'status'}
      className={cx('flex flex-wrap items-start gap-3 rounded-skin border-skin bg-surface p-4', toneBorder[tone], className)}
    >
      {icon !== null ? (
        <span aria-hidden="true" className={cx('flex pt-0.5', toneText[tone])}>
          {icon ?? <Icon name={bannerIcon[tone]} />}
        </span>
      ) : null}
      <div className="flex min-w-0 flex-1 flex-col gap-1">
        <p className="font-semibold">{title}</p>
        {children ? <div className="type-small text-muted">{children}</div> : null}
      </div>
      {action}
    </div>
  );
}

export function Skeleton({ className, label }: { className?: string; label?: string }) {
  return (
    <span
      role={label ? 'status' : undefined}
      aria-label={label}
      aria-hidden={label ? undefined : true}
      className={cx('block animate-pulse rounded-skin bg-raised motion-reduce:animate-none', className)}
    />
  );
}

export function Progress({ value, max = 100, label, tone = 'accent', className }: { value: number; max?: number; label: string; tone?: Tone; className?: string }) {
  const bounded = Math.min(Math.max(value, 0), max);
  return (
    <div
      role="progressbar"
      aria-label={label}
      aria-valuemin={0}
      aria-valuemax={max}
      aria-valuenow={bounded}
      className={cx('h-2 w-full overflow-hidden rounded-pill bg-raised', className)}
    >
      <div
        className={cx('h-full rounded-pill transition-all motion-drop', toneDot[tone])}
        style={{ width: `${(bounded / max) * 100}%` }}
      />
    </div>
  );
}

export interface CountdownProps {
  endsAt: number;
  now: () => number;
  label: string;
  expiredLabel: string;
  warnUnderMs?: number;
  onExpire?: () => void;
  className?: string;
}

export function formatRemaining(ms: number): string {
  const total = Math.max(0, Math.ceil(ms / 1000));
  const hours = Math.floor(total / 3600);
  const minutes = Math.floor((total % 3600) / 60);
  const seconds = total % 60;
  const pad = (n: number) => String(n).padStart(2, '0');
  return hours > 0 ? `${hours}:${pad(minutes)}:${pad(seconds)}` : `${pad(minutes)}:${pad(seconds)}`;
}

export function Countdown({ endsAt, now, label, expiredLabel, warnUnderMs = 5 * 60 * 1000, onExpire, className }: CountdownProps) {
  const [remaining, setRemaining] = useState(() => endsAt - now());
  useEffect(() => {
    const tick = () => setRemaining(endsAt - now());
    tick();
    const id = window.setInterval(tick, 250);
    return () => window.clearInterval(id);
  }, [endsAt, now]);
  const expired = remaining <= 0;
  useEffect(() => {
    if (expired) onExpire?.();
  }, [expired, onExpire]);
  return (
    <span
      role="timer"
      aria-label={label}
      className={cx(
        'type-mono inline-flex items-center gap-2 tabular-nums',
        expired ? 'text-danger' : remaining < warnUnderMs ? 'text-warning' : 'text-text',
        className,
      )}
    >
      {expired ? expiredLabel : formatRemaining(remaining)}
    </span>
  );
}

export function Avatar({ name, className }: { name: string; className?: string }) {
  const initials = name
    .split(/\s+/)
    .filter(Boolean)
    .slice(0, 2)
    .map((part) => part[0]?.toUpperCase())
    .join('');
  return (
    <span
      role="img"
      aria-label={name}
      className={cx('inline-flex size-10 items-center justify-center rounded-pill border-skin border-line bg-raised type-small font-semibold', className)}
    >
      {initials}
    </span>
  );
}

/** `shown` is the number beside the stars, for a page that writes it its own way. */
export function Rating({ value, shown = value.toFixed(1), count, label, className }: { value: number; shown?: string; count?: number; label: string; className?: string }) {
  const full = Math.round(value);
  return (
    <span role="img" aria-label={label} className={cx('inline-flex items-center gap-2', className)}>
      <span aria-hidden="true" className="flex items-center gap-0.5">
        {Array.from({ length: 5 }, (_, index) => (
          <Icon
            key={index}
            name="star"
            size="sm"
            className={index < full ? 'fill-accent text-accent' : 'fill-none text-line'}
          />
        ))}
      </span>
      <span aria-hidden="true" className="type-small text-muted tabular-nums">
        {shown}
        {count !== undefined ? ` (${count})` : ''}
      </span>
    </span>
  );
}

export { toneText, toneBorder, toneDot };
