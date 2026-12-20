import type { ReactNode } from 'react';
import { cx } from '../lib/cx';

export function Thinking({ label, className }: { label: string; className?: string }) {
  return (
    <span role="status" className={cx('inline-flex items-center gap-2 type-small text-muted', className)}>
      <span aria-hidden="true" className="flex gap-1">
        <span className="size-2 animate-pulse rounded-pill bg-accent motion-reduce:animate-none" />
        <span className="size-2 animate-pulse rounded-pill bg-accent opacity-70 motion-reduce:animate-none" />
        <span className="size-2 animate-pulse rounded-pill bg-accent opacity-40 motion-reduce:animate-none" />
      </span>
      {label}
    </span>
  );
}

export function AgentBlock({ title, badge, children, className }: { title: string; badge?: ReactNode; children: ReactNode; className?: string }) {
  return (
    <section aria-label={title} className={cx('flex flex-col gap-4 rounded-skin border-skin border-accent bg-surface p-4 md:p-6', className)}>
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 className="type-title">{title}</h2>
        {badge}
      </div>
      {children}
    </section>
  );
}
