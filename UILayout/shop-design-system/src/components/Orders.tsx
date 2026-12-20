import type { ReactNode } from 'react';
import { cx } from '../lib/cx';
import { Icon } from '../icons';
import type { IconName } from '../icons';
import { toneBorder, toneText } from './Feedback';
import type { Tone } from './Feedback';

export function OrderCard({
  title,
  date,
  pills,
  thumbnails,
  total,
  tag,
  actions,
  className,
}: {
  title: ReactNode;
  date: string;
  pills: ReactNode;
  thumbnails: ReactNode;
  total: string;
  tag?: ReactNode;
  actions?: ReactNode;
  className?: string;
}) {
  return (
    <article className={cx('flex flex-col gap-4 rounded-skin border-skin border-line bg-surface p-4 transition motion-cool duration-base hover:border-accent md:p-5', className)}>
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="flex min-w-0 flex-col gap-1">
          <h2 className="type-title">{title}</h2>
          <p className="type-small text-muted">{date}</p>
        </div>
        <div className="flex flex-wrap items-center gap-2">{pills}</div>
      </div>
      <div className="flex flex-wrap items-center justify-between gap-4">
        <div className="flex flex-wrap items-center gap-2">
          {thumbnails}
          {tag}
        </div>
        <p className="type-title tabular-nums">{total}</p>
      </div>
      {actions ? <div className="flex flex-wrap items-center gap-3 border-t-hairline border-line pt-4">{actions}</div> : null}
    </article>
  );
}

const issueIcon: Record<Tone, IconName> = {
  neutral: 'info',
  accent: 'flame',
  success: 'check',
  warning: 'alert',
  danger: 'error',
  info: 'info',
};

export function IssuePanel({
  tone,
  title,
  children,
  actions,
  facts,
  className,
}: {
  tone: Tone;
  title: string;
  children: ReactNode;
  actions?: ReactNode;
  facts?: ReactNode;
  className?: string;
}) {
  return (
    <section
      role={tone === 'danger' ? 'alert' : 'status'}
      className={cx('flex flex-col gap-4 rounded-skin border-strong bg-surface p-5 md:p-6', toneBorder[tone], className)}
    >
      <div className="flex items-start gap-3">
        <span aria-hidden="true" className={cx('flex pt-1', toneText[tone])}>
          <Icon name={issueIcon[tone]} size="md" />
        </span>
        <div className="flex min-w-0 flex-1 flex-col gap-2">
          <h2 className="type-heading">{title}</h2>
          <div className="max-w-prose type-body text-muted">{children}</div>
        </div>
      </div>
      {facts ? <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-3">{facts}</div> : null}
      {actions ? <div className="flex flex-wrap gap-3">{actions}</div> : null}
    </section>
  );
}

export function IssueFact({ label, value, tone }: { label: string; value: ReactNode; tone?: Tone }) {
  return (
    <div className="flex flex-col gap-1 rounded-skin bg-raised p-3">
      <span className="type-caption text-muted">{label}</span>
      <span className={cx('type-title tabular-nums', tone ? toneText[tone] : undefined)}>{value}</span>
    </div>
  );
}

export function TrackingPanel({
  title,
  status,
  tracking,
  map,
  children,
  className,
}: {
  title: string;
  status?: ReactNode;
  tracking?: ReactNode;
  map?: ReactNode;
  children: ReactNode;
  className?: string;
}) {
  return (
    <section className={cx('flex flex-col gap-5 rounded-skin border-skin border-line bg-surface p-5 md:p-6', className)}>
      <div className="flex flex-wrap items-center justify-between gap-3">
        <h2 className="type-heading">{title}</h2>
        {status}
      </div>
      {tracking ? <div className="flex flex-wrap items-center gap-3">{tracking}</div> : null}
      <div className={cx('grid gap-6', map ? 'lg:grid-cols-2' : undefined)}>
        <div>{children}</div>
        {map ? <div className="flex flex-col gap-2">{map}</div> : null}
      </div>
    </section>
  );
}
