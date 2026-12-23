import { useId } from 'react';
import type { KeyboardEvent, ReactNode } from 'react';
import { Icon } from '../icons';
import { cx } from '../lib/cx';
import { ImageSlot } from './Product';
import type { SilhouetteShape } from './Product';
import { Rating, Tag } from './Feedback';

export interface TabStripItem {
  id: string;
  label: string;
}

export function TabStrip({
  items,
  active,
  onChange,
  label,
  children,
}: {
  items: TabStripItem[];
  active: string;
  onChange: (id: string) => void;
  label: string;
  children: ReactNode;
}) {
  const base = useId();
  const onKey = (event: KeyboardEvent<HTMLButtonElement>, index: number) => {
    let next: TabStripItem | undefined;
    if (event.key === 'ArrowRight') next = items[(index + 1) % items.length];
    else if (event.key === 'ArrowLeft') next = items[(index - 1 + items.length) % items.length];
    else if (event.key === 'Home') next = items[0];
    else if (event.key === 'End') next = items[items.length - 1];
    if (!next) return;
    event.preventDefault();
    onChange(next.id);
    document.getElementById(`${base}-tab-${next.id}`)?.focus();
  };
  return (
    <div className="flex flex-col gap-6">
      <div role="tablist" aria-label={label} className="flex gap-1 overflow-x-auto border-b border-line">
        {items.map((item, index) => (
          <button
            key={item.id}
            id={`${base}-tab-${item.id}`}
            type="button"
            role="tab"
            aria-selected={item.id === active}
            aria-controls={`${base}-panel`}
            tabIndex={item.id === active ? 0 : -1}
            onClick={() => onChange(item.id)}
            onKeyDown={(event) => onKey(event, index)}
            className={cx(
              'focus-ring min-h-11 whitespace-nowrap border-b-strong px-4 type-small font-semibold transition motion-strike',
              item.id === active ? 'border-accent text-text' : 'border-transparent text-muted hover:text-text',
            )}
          >
            {item.label}
          </button>
        ))}
      </div>
      <div id={`${base}-panel`} role="tabpanel" aria-labelledby={`${base}-tab-${active}`} tabIndex={0} className="focus-ring rounded-sm">
        {children}
      </div>
    </div>
  );
}

export interface SourceMarkProps {
  label: string;
  clearLabel: string;
  onClear: () => void;
}

function SourceMarkBar({ label, clearLabel, onClear }: SourceMarkProps) {
  return (
    <span className="flex items-center justify-between gap-3">
      <span className="inline-flex items-center gap-1 type-caption font-semibold text-accent">
        <Icon name="sparkles" size="sm" />
        {label}
      </span>
      <button
        type="button"
        onClick={onClear}
        aria-label={clearLabel}
        className="focus-ring inline-flex min-h-11 min-w-11 items-center justify-center rounded-pill text-muted transition motion-strike hover:text-text"
      >
        <Icon name="close" size="sm" />
      </button>
    </span>
  );
}

export function SourceFrame({ id, mark, children, className }: { id?: string; mark?: SourceMarkProps; children: ReactNode; className?: string }) {
  return (
    <div
      id={id}
      className={cx(
        'flex flex-col gap-2 rounded-skin border-skin p-4 transition motion-heat duration-slow',
        mark ? 'border-accent bg-raised shadow-glow' : 'border-transparent',
        className,
      )}
    >
      {mark ? <SourceMarkBar {...mark} /> : null}
      {children}
    </div>
  );
}

export function SpecTable({
  rows,
  caption,
  rowId,
  highlight,
}: {
  rows: { label: string; value: string }[];
  caption: string;
  rowId?: (index: number) => string;
  highlight?: SourceMarkProps & { index: number };
}) {
  return (
    <table className="w-full border-collapse text-left">
      <caption className="sr-only">{caption}</caption>
      <tbody>
        {rows.map((row, index) => {
          const lit = highlight?.index === index;
          return (
            <tr
              key={`${row.label}-${index}`}
              id={rowId?.(index)}
              className={cx('border-b border-line align-top transition motion-heat duration-slow', lit && 'bg-raised')}
            >
              <th scope="row" className={cx('w-2/5 py-3 pr-4 type-small font-semibold text-muted border-l-strong', lit ? 'border-accent pl-3' : 'border-transparent pl-0')}>
                {lit && highlight ? (
                  <span className="mb-1 block">
                    <SourceMarkBar label={highlight.label} clearLabel={highlight.clearLabel} onClear={highlight.onClear} />
                  </span>
                ) : null}
                {row.label}
              </th>
              <td className="py-3 type-body">{row.value}</td>
            </tr>
          );
        })}
      </tbody>
    </table>
  );
}

export function RatingBreakdown({
  counts,
  rowLabel,
  title,
}: {
  counts: { stars: number; count: number }[];
  rowLabel: (stars: number, count: number, percent: number) => string;
  title: string;
}) {
  const total = counts.reduce((sum, row) => sum + row.count, 0);
  return (
    <div className="flex flex-col gap-2">
      <h3 className="type-small font-semibold">{title}</h3>
      <ul className="flex flex-col gap-2">
        {counts.map((row) => {
          const percent = total ? Math.round((row.count / total) * 100) : 0;
          return (
            <li key={row.stars} className="flex items-center gap-3 type-small">
              <span className="sr-only">{rowLabel(row.stars, row.count, percent)}</span>
              <span aria-hidden="true" className="inline-flex w-8 items-center gap-1 tabular-nums text-muted">
                {row.stars}
                <Icon name="star" size="xs" className="fill-accent text-accent" />
              </span>
              <span aria-hidden="true" className="relative h-2 flex-1 overflow-hidden rounded-pill bg-raised">
                <span className="absolute inset-y-0 left-0 rounded-pill bg-accent transition-all motion-heat duration-heavy" style={{ width: `${percent}%` }} />
              </span>
              <span aria-hidden="true" className="w-10 text-right tabular-nums text-muted">{row.count}</span>
            </li>
          );
        })}
      </ul>
    </div>
  );
}

export interface ReviewCardProps {
  id?: string;
  author: string;
  rating: number;
  ratingLabel: string;
  ratingShown?: string;
  date?: string;
  verified?: string;
  themes: string[];
  text: string;
  /** The language the review is written in, when it can differ from the page's. */
  lang?: string;
  photos?: { count: number; shape: SilhouetteShape; alt: (n: number) => string; label: string };
  helpful?: { summary: string; buttonLabel: string; pressed: boolean; onToggle: () => void };
  reply?: { title: string; text: string };
  mark?: SourceMarkProps;
}

export function ReviewCard({ id, author, rating, ratingLabel, ratingShown, date, verified, themes, text, lang, photos, helpful, reply, mark }: ReviewCardProps) {
  return (
    <SourceFrame id={id} mark={mark} className={cx(!mark && 'border-b-hairline border-line rounded-none px-0')}>
      <article className="flex flex-col gap-3">
        <header className="flex flex-wrap items-center gap-x-3 gap-y-1">
          <h3 className="min-w-0 type-title wrap-anywhere">{author}</h3>
          <Rating value={rating} shown={ratingShown} label={ratingLabel} />
          {date ? <span className="type-caption text-muted">{date}</span> : null}
          {verified ? (
            <span className="inline-flex items-center gap-1 type-caption text-success">
              <Icon name="checkCircle" size="sm" />
              {verified}
            </span>
          ) : null}
        </header>
        {themes.length ? (
          <ul className="flex flex-wrap gap-2">
            {themes.map((theme) => (
              <li key={theme}>
                <Tag>{theme}</Tag>
              </li>
            ))}
          </ul>
        ) : null}
        <p lang={lang} className="max-w-prose type-body whitespace-pre-line wrap-anywhere">{text}</p>
        {photos?.count ? (
          <ul aria-label={photos.label} className="flex flex-wrap gap-2">
            {Array.from({ length: photos.count }, (_, index) => (
              <li key={index} className="w-20">
                <ImageSlot shape={photos.shape} alt={photos.alt(index + 1)} />
              </li>
            ))}
          </ul>
        ) : null}
        {reply ? (
          <div className="flex flex-col gap-1 rounded-skin border-l-strong border-accent bg-surface p-3">
            <p className="inline-flex items-center gap-1 type-caption font-semibold text-accent">
              <Icon name="hammer" size="sm" />
              {reply.title}
            </p>
            <p className="type-small text-muted whitespace-pre-line wrap-anywhere">{reply.text}</p>
          </div>
        ) : null}
        {helpful ? (
          <div className="flex flex-wrap items-center gap-3">
            <button
              type="button"
              aria-pressed={helpful.pressed}
              onClick={helpful.onToggle}
              className={cx(
                'focus-ring inline-flex min-h-11 items-center gap-2 rounded-pill border-skin px-4 type-small transition motion-strike',
                helpful.pressed ? 'border-accent text-accent' : 'border-line text-muted hover:border-text hover:text-text',
              )}
            >
              <Icon name="check" size="sm" />
              {helpful.buttonLabel}
            </button>
            <span className="type-caption text-muted" aria-live="polite">{helpful.summary}</span>
          </div>
        ) : null}
      </article>
    </SourceFrame>
  );
}

export function QaItem({
  question,
  author,
  asked,
  answer,
  pending,
}: {
  question: string;
  author: string;
  asked: string;
  answer?: { by: string; author: string; text: string; forge: boolean; at: string };
  pending?: string;
}) {
  return (
    <article className="flex flex-col gap-3 border-b border-line py-5">
      <div className="flex flex-col gap-1">
        <h3 className="type-title">{question}</h3>
        <p className="type-caption text-muted">
          {author} · {asked}
        </p>
      </div>
      {answer ? (
        <div className={cx('flex flex-col gap-1 rounded-skin p-3 border-l-strong', answer.forge ? 'border-accent bg-raised' : 'border-line bg-surface')}>
          <p className={cx('inline-flex items-center gap-1 type-caption font-semibold', answer.forge ? 'text-accent' : 'text-muted')}>
            <Icon name={answer.forge ? 'hammer' : 'user'} size="sm" />
            {answer.by} · {answer.author} · {answer.at}
          </p>
          <p className="type-body">{answer.text}</p>
        </div>
      ) : pending ? (
        <p className="inline-flex items-center gap-2 type-small text-muted">
          <Icon name="clock" size="sm" />
          {pending}
        </p>
      ) : null}
    </article>
  );
}
