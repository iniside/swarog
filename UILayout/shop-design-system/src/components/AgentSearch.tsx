import type { ReactNode } from 'react';
import { cx } from '../lib/cx';
import { Tag } from './Feedback';

const escape = (s: string) => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');

export function markTerms(text: string, terms: string[]): ReactNode {
  const clean = [...new Set(terms.map((term) => term.trim()).filter((term) => term.length > 1))].sort((a, b) => b.length - a.length);
  if (clean.length === 0) return text;
  const pattern = new RegExp(`(${clean.map(escape).join('|')})`, 'gi');
  const parts = text.split(pattern);
  return parts.map((part, i) =>
    i % 2 === 1 ? (
      <mark key={i} className="rounded-sm bg-transparent font-semibold text-text underline decoration-accent decoration-2 underline-offset-4">
        {part}
      </mark>
    ) : (
      <span key={i}>{part}</span>
    ),
  );
}

export interface TraceStep {
  title: string;
  body: ReactNode;
}

export function RetrievalTrace({ title, lead, steps, className }: { title: string; lead?: string; steps: TraceStep[]; className?: string }) {
  return (
    <section aria-label={title} className={cx('flex flex-col gap-4 rounded-skin border-skin border-dashed border-line bg-ground p-4', className)}>
      <div className="flex flex-col gap-1">
        <h3 className="type-title">{title}</h3>
        {lead ? <p className="type-small text-muted">{lead}</p> : null}
      </div>
      <ol className="flex flex-col gap-5">
        {steps.map((step, i) => (
          <li key={step.title} className="flex gap-3">
            <span aria-hidden="true" className="type-mono flex size-7 shrink-0 items-center justify-center rounded-pill border-skin border-accent text-accent">
              {i + 1}
            </span>
            <div className="flex min-w-0 flex-1 flex-col gap-2">
              <h4 className="type-body font-semibold">{step.title}</h4>
              {step.body}
            </div>
          </li>
        ))}
      </ol>
    </section>
  );
}

export function ScoreBar({ label, value, max = 1, display, strong = false, className }: { label: string; value: number; max?: number; display?: string; strong?: boolean; className?: string }) {
  const pct = max > 0 ? Math.max(0, Math.min(100, (value / max) * 100)) : 0;
  const shown = display ?? value.toFixed(2);
  return (
    <div className={cx('flex items-center gap-3 type-caption', className)}>
      <span className={cx('w-24 shrink-0', strong ? 'font-semibold text-text' : 'text-muted')}>{label}</span>
      <span
        role="meter"
        aria-label={label}
        aria-valuemin={0}
        aria-valuemax={max}
        aria-valuenow={Math.round(value * 100) / 100}
        aria-valuetext={shown}
        className="relative h-2 flex-1 overflow-hidden rounded-pill bg-raised"
      >
        <span
          className={cx('absolute inset-y-0 left-0 rounded-pill transition-all motion-heat duration-slow motion-reduce:transition-none', strong ? 'bg-accent' : 'bg-muted')}
          style={{ width: `${pct}%` }}
        />
      </span>
      <span className={cx('type-mono w-12 shrink-0 text-right tabular-nums', strong ? 'text-text' : 'text-muted')}>{shown}</span>
    </div>
  );
}

export function PassageRow({ kind, product, text, terms, score, scoreLabel, className }: { kind: string; product: string; text: string; terms: string[]; score: number; scoreLabel: string; className?: string }) {
  return (
    <li className={cx('flex flex-col gap-1 border-b border-line py-3 last:border-b-0', className)}>
      <div className="flex flex-wrap items-center gap-2">
        <Tag>{kind}</Tag>
        <span className="type-small font-semibold">{product}</span>
        <span className="type-mono ml-auto tabular-nums text-muted">
          {scoreLabel} {score.toFixed(2)}
        </span>
      </div>
      <p className="type-small text-muted">{markTerms(text, terms)}</p>
    </li>
  );
}

export interface ReasonCardProps {
  rank: number;
  rankLabel: string;
  media: ReactNode;
  title: ReactNode;
  price: ReactNode;
  stock: ReactNode;
  reasonLabel: string;
  reason: string;
  sources?: ReactNode;
  actions?: ReactNode;
  className?: string;
}

export function ReasonCard({ rank, rankLabel, media, title, price, stock, reasonLabel, reason, sources, actions, className }: ReasonCardProps) {
  return (
    <article className={cx('flex flex-col gap-4 rounded-skin border-skin border-line bg-raised p-4 transition motion-strike hover:border-accent sm:flex-row', className)}>
      <div className="relative w-full shrink-0 sm:w-36">
        {media}
        <span className="type-mono absolute left-2 top-2 rounded-pill bg-accent px-2 text-on-accent" aria-label={rankLabel}>
          {rank}
        </span>
      </div>
      <div className="flex min-w-0 flex-1 flex-col gap-3">
        <div className="flex flex-col gap-1">
          <h3 className="type-title">{title}</h3>
          <div className="flex flex-wrap items-center gap-x-4 gap-y-1">
            {price}
            {stock}
          </div>
        </div>
        <p className="type-body">
          <span className="type-caption block text-accent">{reasonLabel}</span>
          {reason}
        </p>
        {sources ? <div className="flex flex-col gap-2">{sources}</div> : null}
        {actions ? <div className="mt-auto flex flex-wrap gap-2 pt-1">{actions}</div> : null}
      </div>
    </article>
  );
}
