import type { ReactNode } from 'react';
import { cx } from '../lib/cx';
import { toneText } from './Feedback';
import type { Tone } from './Feedback';

export interface AccountNavItem {
  id: string;
  label: string;
  icon?: ReactNode;
  current: boolean;
  group?: string;
}

export function AccountNav({
  label,
  items,
  renderLink,
  footer,
  className,
}: {
  label: string;
  items: AccountNavItem[];
  renderLink: (item: AccountNavItem, className: string, children: ReactNode) => ReactNode;
  footer?: ReactNode;
  className?: string;
}) {
  return (
    <nav aria-label={label} className={cx('flex flex-col gap-3', className)}>
      <ul className="-mx-4 flex gap-2 overflow-x-auto px-4 pb-2 lg:mx-0 lg:flex-col lg:gap-1 lg:overflow-visible lg:px-0 lg:pb-0">
        {items.map((item, index) => {
          const divider = index > 0 && item.group !== items[index - 1]?.group;
          const link = cx(
            'focus-ring flex min-h-11 items-center gap-3 whitespace-nowrap rounded-skin border-skin px-3 type-small font-semibold transition motion-strike',
            item.current ? 'border-accent bg-raised text-text' : 'border-line text-muted hover:text-text lg:border-transparent lg:hover:bg-raised',
          );
          return (
            <li key={item.id} className={cx('shrink-0', divider && 'lg:mt-3 lg:border-t lg:border-line lg:pt-3')}>
              {renderLink(
                item,
                link,
                <>
                  {item.icon ? <span aria-hidden="true" className={item.current ? 'text-accent' : 'text-muted'}>{item.icon}</span> : null}
                  <span>{item.label}</span>
                </>,
              )}
            </li>
          );
        })}
      </ul>
      {footer}
    </nav>
  );
}

export function Panel({
  title,
  action,
  children,
  className,
  level = 2,
}: {
  title: string;
  action?: ReactNode;
  children: ReactNode;
  className?: string;
  level?: 2 | 3;
}) {
  const Heading = level === 2 ? 'h2' : 'h3';
  return (
    <section className={cx('flex flex-col gap-4 rounded-skin border-skin border-line bg-surface p-5 md:p-6', className)}>
      <div className="flex flex-wrap items-center justify-between gap-3">
        <Heading className="type-title">{title}</Heading>
        {action}
      </div>
      {children}
    </section>
  );
}

export function StatTile({
  label,
  value,
  detail,
  footer,
  tone = 'neutral',
  className,
}: {
  label: string;
  value: ReactNode;
  detail?: ReactNode;
  footer?: ReactNode;
  tone?: Tone;
  className?: string;
}) {
  return (
    <div className={cx('flex flex-col gap-2 rounded-skin border-skin border-line bg-surface p-5 transition motion-cool hover:border-muted', className)}>
      <p className="type-caption font-semibold uppercase text-muted">{label}</p>
      <div className={cx('type-heading', tone !== 'neutral' && toneText[tone])}>{value}</div>
      {detail ? <div className="type-small text-muted">{detail}</div> : null}
      {footer ? <div className="mt-auto pt-2">{footer}</div> : null}
    </div>
  );
}

export function SettingsRow({ title, description, children, className }: { title: string; description?: string; children: ReactNode; className?: string }) {
  return (
    <div className={cx('flex flex-col gap-3 border-b border-line py-4 last:border-b-0 md:flex-row md:items-center md:justify-between md:gap-8', className)}>
      <div className="flex min-w-0 flex-col gap-1">
        <p className="font-semibold">{title}</p>
        {description ? <p className="type-small text-muted">{description}</p> : null}
      </div>
      <div className="flex shrink-0 flex-wrap items-center gap-3">{children}</div>
    </div>
  );
}

export function RuleList({ label, rules, metLabel, missingLabel }: { label: string; rules: { label: string; met: boolean }[]; metLabel: string; missingLabel: string }) {
  return (
    <ul aria-label={label} aria-live="polite" className="flex flex-col gap-1">
      {rules.map((rule) => (
        <li key={rule.label} className={cx('flex items-center gap-2 type-small transition motion-heat', rule.met ? 'text-success' : 'text-muted')}>
          <span aria-hidden="true" className={cx('inline-flex size-4 items-center justify-center rounded-pill border-hairline', rule.met ? 'border-success bg-success text-on-accent' : 'border-line')}>
            {rule.met ? '✓' : ''}
          </span>
          <span>{rule.label}</span>
          <span className="sr-only">{rule.met ? metLabel : missingLabel}</span>
        </li>
      ))}
    </ul>
  );
}

export function PointsMeter({
  balance,
  balanceLabel,
  progress,
  progressLabel,
  from,
  to,
  caption,
  className,
}: {
  balance: string;
  balanceLabel: string;
  progress: number;
  progressLabel: string;
  from: string;
  to?: string;
  caption?: ReactNode;
  className?: string;
}) {
  const percent = Math.round(Math.min(Math.max(progress, 0), 1) * 100);
  return (
    <div className={cx('flex flex-col gap-4', className)}>
      <div className="flex flex-col gap-1">
        <p className="type-caption font-semibold uppercase text-muted">{balanceLabel}</p>
        <p className="type-display-xl tabular-nums text-text">{balance}</p>
      </div>
      <div className="flex flex-col gap-2">
        <div role="progressbar" aria-label={progressLabel} aria-valuemin={0} aria-valuemax={100} aria-valuenow={percent} className="relative h-3 w-full overflow-hidden rounded-pill border-hairline border-line bg-raised">
          <div className="h-full rounded-pill bg-accent shadow-glow transition-all duration-heavy motion-drop motion-reduce:transition-none" style={{ width: `${percent}%` }} />
        </div>
        <div className="flex justify-between gap-4 type-caption text-muted">
          <span>{from}</span>
          {to ? <span className="text-right">{to}</span> : null}
        </div>
      </div>
      {caption ? <div className="type-small text-muted">{caption}</div> : null}
    </div>
  );
}

export type TierState = 'reached' | 'current' | 'next' | 'locked';

export interface TierStep {
  id: string;
  name: string;
  threshold: string;
  perks: string[];
  state: TierState;
  badge?: string;
}

export function TierLadder({ label, tiers }: { label: string; tiers: TierStep[] }) {
  return (
    <ol aria-label={label} className="grid gap-3 md:grid-cols-3">
      {tiers.map((tier, index) => (
        <li
          key={tier.id}
          aria-current={tier.state === 'current' ? 'step' : undefined}
          className={cx(
            'relative flex flex-col gap-3 rounded-skin border-skin p-5 transition motion-cool',
            tier.state === 'current' ? 'border-accent bg-raised shadow-glow' : tier.state === 'next' ? 'border-dashed border-accent bg-surface' : 'border-line bg-surface',
            tier.state === 'locked' && 'text-muted',
          )}
        >
          <div className="flex items-center justify-between gap-2">
            <span aria-hidden="true" className={cx('type-mono', tier.state === 'locked' ? 'text-muted' : 'text-accent')}>
              {String(index + 1).padStart(2, '0')}
            </span>
            {tier.badge ? <span className="rounded-sm border-hairline border-accent px-2 type-caption font-semibold uppercase text-accent">{tier.badge}</span> : null}
          </div>
          <div className="flex flex-col gap-1">
            <p className="type-heading">{tier.name}</p>
            <p className="type-small text-muted">{tier.threshold}</p>
          </div>
          <ul className="flex flex-col gap-2">
            {tier.perks.map((perk) => (
              <li key={perk} className="flex gap-2 type-small">
                <span aria-hidden="true" className={tier.state === 'locked' ? 'text-line' : 'text-accent'}>
                  —
                </span>
                <span>{perk}</span>
              </li>
            ))}
          </ul>
        </li>
      ))}
    </ol>
  );
}

export function GiftCardFace({ amount, code, status, caption, dimmed = false, className }: { amount: string; code: string; status?: ReactNode; caption?: string; dimmed?: boolean; className?: string }) {
  return (
    <div
      className={cx(
        'relative flex aspect-video w-full flex-col justify-between overflow-hidden rounded-lg border-skin p-5 shadow-2 transition motion-cool',
        dimmed ? 'border-line bg-surface text-muted' : 'border-accent bg-raised text-text hover:shadow-glow',
        className,
      )}
    >
      <svg aria-hidden="true" viewBox="0 0 120 120" className={cx('pointer-events-none absolute -right-6 -top-6 size-40', dimmed ? 'text-line' : 'text-accent opacity-40')}>
        <path d="M60 8 Q86 40 66 64 Q60 52 52 50 Q60 72 44 90 Q24 70 36 46 Q42 60 50 58 Q40 30 60 8 Z" className="fill-current" />
      </svg>
      <div className="relative flex items-start justify-between gap-3">
        <span className="type-title tracking-widest">
          KOVAN<span className={dimmed ? '' : 'text-accent'}>.</span>
        </span>
        {status}
      </div>
      <div className="relative flex flex-col gap-1">
        <span className="type-display-lg tabular-nums">{amount}</span>
        <span className="type-mono text-muted">{code}</span>
        {caption ? <span className="type-caption text-muted">{caption}</span> : null}
      </div>
    </div>
  );
}
