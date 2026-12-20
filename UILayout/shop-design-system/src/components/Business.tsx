import { useId } from 'react';
import type { ChangeEvent, ReactNode } from 'react';
import { cx } from '../lib/cx';
import { toneBorder, toneDot, toneText } from './Feedback';
import type { Tone } from './Feedback';

export function Panel({ title, action, children, className, tone }: { title?: string; action?: ReactNode; children: ReactNode; className?: string; tone?: Tone }) {
  return (
    <section className={cx('flex flex-col gap-4 rounded-skin border-skin bg-surface p-5 md:p-6', tone ? toneBorder[tone] : 'border-line', className)}>
      {title || action ? (
        <div className="flex flex-wrap items-baseline justify-between gap-2">
          {title ? <h2 className="type-title">{title}</h2> : null}
          {action}
        </div>
      ) : null}
      {children}
    </section>
  );
}

export interface Fact {
  label: string;
  value: ReactNode;
}

export function FactList({ facts, columns = 1, className }: { facts: Fact[]; columns?: 1 | 2; className?: string }) {
  return (
    <dl className={cx('grid gap-x-6 gap-y-3', columns === 2 && 'sm:grid-cols-2', className)}>
      {facts.map((fact) => (
        <div key={fact.label} className="flex flex-col gap-1">
          <dt className="type-caption text-muted">{fact.label}</dt>
          <dd className="type-body">{fact.value}</dd>
        </div>
      ))}
    </dl>
  );
}

export function CompanyCard({ name, legal, facts, badge }: { name: string; legal?: string; facts: Fact[]; badge?: ReactNode }) {
  return (
    <div className="flex flex-col gap-5 rounded-skin border-skin border-line bg-surface p-5 md:p-6">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="flex items-center gap-4">
          <span aria-hidden="true" className="flex size-14 items-center justify-center rounded-skin border-skin border-accent type-heading text-accent">
            {name.slice(0, 1)}
          </span>
          <div className="flex flex-col">
            <span className="type-heading">{name}</span>
            {legal ? <span className="type-small text-muted">{legal}</span> : null}
          </div>
        </div>
        {badge}
      </div>
      <FactList facts={facts} columns={2} />
    </div>
  );
}

export type BusinessRole = 'manager' | 'buyer' | 'accountant';

const roleTone: Record<BusinessRole, Tone> = { manager: 'accent', buyer: 'info', accountant: 'neutral' };

export function RoleBadge({ role, label, className }: { role: BusinessRole; label: string; className?: string }) {
  return (
    <span className={cx('inline-flex items-center gap-2 rounded-pill border-hairline px-3 py-1 type-caption font-semibold', toneBorder[roleTone[role]], toneText[roleTone[role]], className)}>
      {label}
    </span>
  );
}

export function CreditMeter({ used, limit, label, usedLabel, availableLabel, note }: { used: number; limit: number; label: string; usedLabel: string; availableLabel: string; note?: string }) {
  const share = limit > 0 ? Math.min(1, Math.max(0, used / limit)) : 0;
  const tone: Tone = share >= 0.9 ? 'danger' : share >= 0.7 ? 'warning' : 'success';
  return (
    <div className="flex flex-col gap-3">
      <div
        role="meter"
        aria-label={label}
        aria-valuemin={0}
        aria-valuemax={limit}
        aria-valuenow={Math.min(used, limit)}
        aria-valuetext={`${usedLabel}, ${availableLabel}`}
        className="relative h-3 w-full overflow-hidden rounded-pill bg-raised"
      >
        <div className={cx('h-full rounded-pill transition-all motion-drop', toneDot[tone])} style={{ width: `${share * 100}%` }} />
      </div>
      <div className="flex flex-wrap justify-between gap-2 type-small">
        <span className={cx('font-semibold tabular-nums', toneText[tone])}>{usedLabel}</span>
        <span className="tabular-nums text-muted">{availableLabel}</span>
      </div>
      {note ? <p className="type-caption text-muted">{note}</p> : null}
    </div>
  );
}

export type InvoiceState = 'paid' | 'due' | 'overdue';

const invoiceTone: Record<InvoiceState, Tone> = { paid: 'success', due: 'info', overdue: 'danger' };

export function InvoiceStatus({ status, label }: { status: InvoiceState; label: string }) {
  return (
    <span className={cx('inline-flex items-center gap-2 rounded-pill border-hairline px-3 py-1 type-caption font-semibold', toneBorder[invoiceTone[status]], toneText[invoiceTone[status]])}>
      <span aria-hidden="true" className={cx('size-2 rounded-pill', toneDot[invoiceTone[status]])} />
      {label}
    </span>
  );
}

export function StatTile({ label, value, detail, tone = 'neutral' }: { label: string; value: ReactNode; detail?: string; tone?: Tone }) {
  return (
    <div className={cx('flex flex-col gap-1 rounded-skin border-skin bg-surface p-4', tone === 'neutral' ? 'border-line' : toneBorder[tone])}>
      <span className="type-caption text-muted">{label}</span>
      <span className={cx('type-heading tabular-nums', tone !== 'neutral' && toneText[tone])}>{value}</span>
      {detail ? <span className="type-caption text-muted">{detail}</span> : null}
    </div>
  );
}

export function ApprovalCard({ title, meta, amount, reason, status, note, children, actions }: { title: string; meta: string; amount: string; reason: string; status: ReactNode; note?: ReactNode; children?: ReactNode; actions?: ReactNode }) {
  return (
    <article className="flex flex-col gap-4 rounded-skin border-skin border-line bg-surface p-5">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="flex flex-col gap-1">
          <h3 className="type-title">{title}</h3>
          <p className="type-small text-muted">{meta}</p>
        </div>
        <div className="flex flex-col items-end gap-2">
          <span className="type-heading tabular-nums">{amount}</span>
          {status}
        </div>
      </div>
      <p className="rounded-sm border-l-4 border-warning bg-raised px-3 py-2 type-small">{reason}</p>
      {note ? <div className="type-small text-muted">{note}</div> : null}
      {children}
      {actions ? <div className="flex flex-wrap gap-2">{actions}</div> : null}
    </article>
  );
}

export interface PasteLineMark {
  tone: Tone;
  label: string;
}

export function SkuPasteBox({ label, hint, value, onChange, marks, placeholder, className }: { label: string; hint?: string; value: string; onChange: (value: string) => void; marks: (PasteLineMark | null)[]; placeholder?: string; className?: string }) {
  const id = useId();
  const lines = Math.max(6, value.split('\n').length + 1);
  return (
    <div className={cx('flex flex-col gap-1', className)}>
      <label htmlFor={id} className="type-small font-semibold">
        {label}
      </label>
      <div className="flex overflow-hidden rounded-skin border-skin border-line bg-surface transition motion-strike focus-within:border-accent">
        <ol aria-hidden="true" className="flex shrink-0 select-none flex-col border-r border-line bg-raised py-2 type-mono">
          {Array.from({ length: lines }, (_, index) => {
            const mark = marks[index];
            return (
              <li key={index} title={mark?.label} className="flex items-center gap-2 px-3 type-mono leading-6 text-muted tabular-nums">
                <span className={cx('size-2 rounded-pill', mark ? toneDot[mark.tone] : 'bg-transparent')} />
                {index + 1}
              </li>
            );
          })}
        </ol>
        <textarea
          id={id}
          value={value}
          rows={lines}
          spellCheck={false}
          autoCapitalize="off"
          autoComplete="off"
          placeholder={placeholder}
          aria-describedby={hint ? `${id}-hint` : undefined}
          onChange={(event: ChangeEvent<HTMLTextAreaElement>) => onChange(event.target.value)}
          className="focus-ring min-w-0 flex-1 resize-none overflow-x-auto overflow-y-hidden whitespace-pre bg-transparent px-3 py-2 type-mono leading-6 text-text outline-none placeholder:text-muted"
        />
      </div>
      {hint ? (
        <p id={`${id}-hint`} className="type-caption text-muted">
          {hint}
        </p>
      ) : null}
    </div>
  );
}

export function LineIssue({ tone, title, children, actions }: { tone: Tone; title: string; children?: ReactNode; actions?: ReactNode }) {
  return (
    <div className={cx('flex flex-wrap items-start gap-3 rounded-sm border-l-4 bg-raised px-3 py-2', toneBorder[tone])}>
      <div className="flex min-w-0 flex-1 flex-col">
        <span className={cx('type-small font-semibold', toneText[tone])}>{title}</span>
        {children ? <span className="type-caption text-muted">{children}</span> : null}
      </div>
      {actions ? <div className="flex flex-wrap gap-2">{actions}</div> : null}
    </div>
  );
}

export function InvoiceSheet({ children, label }: { children: ReactNode; label: string }) {
  return (
    <article aria-label={label} className="flex flex-col gap-8 rounded-skin border-skin border-line bg-surface p-6 shadow-2 md:p-10">
      {children}
    </article>
  );
}

export function PartyBlock({ title, lines }: { title: string; lines: string[] }) {
  return (
    <div className="flex flex-col gap-1">
      <span className="type-caption font-semibold uppercase text-muted">{title}</span>
      {lines.map((line, index) => (
        <span key={line} className={index === 0 ? 'font-semibold' : 'type-small'}>
          {line}
        </span>
      ))}
    </div>
  );
}

export function Article({ eyebrow, title, lead, meta, children, aside }: { eyebrow?: string; title: string; lead?: string; meta?: ReactNode; children: ReactNode; aside?: ReactNode }) {
  return (
    <article className="flex flex-col gap-12">
      <header className="flex max-w-4xl flex-col gap-4">
        {eyebrow ? <span className="type-mono text-accent">{eyebrow}</span> : null}
        <h1 className="type-display-xl md:type-display-2xl">{title}</h1>
        {lead ? <p className="max-w-3xl type-body-lg text-muted">{lead}</p> : null}
        {meta ? <div className="type-small text-muted">{meta}</div> : null}
      </header>
      {aside ? (
        <div className="grid gap-12 lg:grid-cols-3">
          <div className="flex flex-col gap-12 lg:col-span-2">{children}</div>
          <aside className="flex flex-col gap-6">{aside}</aside>
        </div>
      ) : (
        children
      )}
    </article>
  );
}

export function ProseSection({ title, children, className }: { title?: string; children: ReactNode; className?: string }) {
  return (
    <section className={cx('flex max-w-prose flex-col gap-4', className)}>
      {title ? <h2 className="type-heading">{title}</h2> : null}
      <div className="flex flex-col gap-4 type-body-lg text-text">{children}</div>
    </section>
  );
}

export function StepList({ steps, media }: { steps: { title: string; body: string }[]; media?: (index: number) => ReactNode }) {
  return (
    <ol className={cx('grid gap-6', media ? 'sm:grid-cols-2 lg:grid-cols-4' : 'flex flex-col')}>
      {steps.map((step, index) => (
        <li key={step.title} className={cx('flex gap-4', media ? 'flex-col' : 'items-start')}>
          {media ? media(index) : null}
          <span aria-hidden="true" className={cx('type-mono text-accent', !media && 'flex size-10 shrink-0 items-center justify-center rounded-pill border-skin border-accent')}>
            {String(index + 1).padStart(2, '0')}
          </span>
          <div className="flex flex-col gap-1">
            <h3 className="type-title">{step.title}</h3>
            <p className="text-muted">{step.body}</p>
          </div>
        </li>
      ))}
    </ol>
  );
}

export function DoDont({ doTitle, dontTitle, dos, donts }: { doTitle: string; dontTitle: string; dos: string[]; donts: string[] }) {
  const column = (title: string, items: string[], tone: Tone, mark: string) => (
    <div className={cx('flex flex-col gap-3 rounded-skin border-skin bg-surface p-5', toneBorder[tone])}>
      <h3 className={cx('type-title', toneText[tone])}>{title}</h3>
      <ul className="flex flex-col gap-2">
        {items.map((item) => (
          <li key={item} className="flex gap-3">
            <span aria-hidden="true" className={cx('font-semibold', toneText[tone])}>
              {mark}
            </span>
            <span>{item}</span>
          </li>
        ))}
      </ul>
    </div>
  );
  return (
    <div className="grid gap-4 md:grid-cols-2">
      {column(doTitle, dos, 'success', '+')}
      {column(dontTitle, donts, 'danger', '−')}
    </div>
  );
}

export function StatGrid({ stats }: { stats: { value: string; label: string }[] }) {
  return (
    <dl className="grid grid-cols-2 gap-px overflow-hidden rounded-skin border-skin border-line bg-line lg:grid-cols-4">
      {stats.map((stat) => (
        <div key={stat.label} className="flex flex-col-reverse gap-2 bg-ground p-6">
          <dt className="type-small text-muted">{stat.label}</dt>
          <dd className="type-display-lg tabular-nums">{stat.value}</dd>
        </div>
      ))}
    </dl>
  );
}

export function PersonCard({ name, role, bio }: { name: string; role: string; bio: string }) {
  return (
    <div className="flex flex-col gap-3 rounded-skin border-skin border-line bg-surface p-5">
      <span aria-hidden="true" className="flex size-14 items-center justify-center rounded-pill border-skin border-line bg-raised type-title">
        {name
          .split(/\s+/)
          .map((part) => part[0])
          .join('')}
      </span>
      <div className="flex flex-col">
        <h3 className="type-title">{name}</h3>
        <span className="type-small text-accent">{role}</span>
      </div>
      <p className="type-small text-muted">{bio}</p>
    </div>
  );
}

export function Highlight({ text, query }: { text: string; query: string }) {
  const words = query
    .toLowerCase()
    .split(/\s+/)
    .filter((w) => w.length > 1);
  if (words.length === 0) return <>{text}</>;
  const lower = text.toLowerCase();
  const parts: ReactNode[] = [];
  let index = 0;
  while (index < text.length) {
    let next = -1;
    let size = 0;
    for (const word of words) {
      const at = lower.indexOf(word, index);
      if (at !== -1 && (next === -1 || at < next)) {
        next = at;
        size = word.length;
      }
    }
    if (next === -1) {
      parts.push(text.slice(index));
      break;
    }
    if (next > index) parts.push(text.slice(index, next));
    parts.push(
      <mark key={next} className="rounded-sm bg-accent px-px text-on-accent">
        {text.slice(next, next + size)}
      </mark>,
    );
    index = next + size;
  }
  return <>{parts}</>;
}

export function SystemStatusRow({ name, role, state, tone }: { name: string; role: string; state: string; tone: Tone }) {
  return (
    <li className="flex flex-wrap items-center justify-between gap-3 border-b border-line py-3 last:border-b-0">
      <div className="flex flex-col">
        <span className="font-semibold">{name}</span>
        <span className="type-caption text-muted">{role}</span>
      </div>
      <span className={cx('inline-flex items-center gap-2 type-small font-semibold', toneText[tone])}>
        <span aria-hidden="true" className={cx('size-2 rounded-pill', toneDot[tone], tone === 'warning' && 'animate-pulse motion-reduce:animate-none')} />
        {state}
      </span>
    </li>
  );
}

export function SubNav({ label, children }: { label: string; children: ReactNode }) {
  return (
    <nav aria-label={label} className="-mx-4 overflow-x-auto px-4">
      <ul className="flex min-w-max gap-1 border-b border-line">{children}</ul>
    </nav>
  );
}

export const subNavLink = (active: boolean) =>
  cx(
    'focus-ring flex min-h-11 items-center gap-2 whitespace-nowrap border-b-2 px-4 type-small font-semibold transition motion-strike',
    active ? 'border-accent text-text' : 'border-transparent text-muted hover:text-text',
  );
