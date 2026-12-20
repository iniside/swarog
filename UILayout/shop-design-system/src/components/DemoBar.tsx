import type { ReactNode } from 'react';
import { cx } from '../lib/cx';

export function DemoTag({ children = 'DEMO', className }: { children?: ReactNode; className?: string }) {
  return (
    <span
      className={cx(
        'inline-flex min-h-7 shrink-0 items-center rounded-sm border-hairline border-accent px-2 type-mono text-accent',
        className,
      )}
    >
      {children}
    </span>
  );
}

export interface DemoBarProps {
  label: string;
  tag?: ReactNode;
  primary: ReactNode;
  secondary?: ReactNode;
  compact?: ReactNode;
  note?: ReactNode;
  strip?: ReactNode;
  className?: string;
}

export function DemoBar({ label, tag, primary, secondary, compact, note, strip, className }: DemoBarProps) {
  return (
    <aside aria-label={label} className={cx('relative z-demobar border-b-hairline border-accent bg-raised text-text', className)}>
      <div className="mx-auto flex min-h-12 max-w-screen-2xl items-center gap-3 px-3 py-1 sm:px-4 lg:gap-4">
        {tag ?? <DemoTag />}
        <div className="flex min-w-0 items-center gap-2">{primary}</div>
        {secondary ? (
          <div className="hidden min-w-0 flex-1 flex-wrap items-center gap-x-3 gap-y-1 border-l-hairline border-line pl-4 lg:flex">
            {secondary}
          </div>
        ) : null}
        {note ? <span className="hidden max-w-xs shrink type-caption text-muted 2xl:block">{note}</span> : null}
        {compact ? <div className="ml-auto flex items-center lg:hidden">{compact}</div> : null}
      </div>
      {strip}
    </aside>
  );
}

export function DemoStrip({ caption, meta, progress, className }: { caption: ReactNode; meta?: ReactNode; progress?: ReactNode; className?: string }) {
  return (
    <div className={cx('border-t-hairline border-line bg-surface', className)}>
      <div className="mx-auto flex max-w-screen-2xl flex-col gap-1 px-3 py-2 sm:px-4">
        <div className="flex items-baseline justify-between gap-4">
          <p className="type-small text-text">{caption}</p>
          {meta ? <span className="shrink-0 type-mono text-muted">{meta}</span> : null}
        </div>
        {progress}
      </div>
    </div>
  );
}

export function DemoControlGroup({ label, children, className }: { label: string; children: ReactNode; className?: string }) {
  return (
    <div className={cx('flex flex-col gap-1', className)}>
      <span aria-hidden="true" className="type-caption text-muted">
        {label}
      </span>
      {children}
    </div>
  );
}
