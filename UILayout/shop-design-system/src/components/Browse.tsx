import { useEffect, useState } from 'react';
import type { ReactNode } from 'react';
import { AnimatePresence, motion, useReducedMotion } from 'motion/react';
import { cx } from '../lib/cx';
import { Badge, Progress } from './Feedback';
import { ImageSlot } from './Product';
import type { SilhouetteShape } from './Product';

const ease = [0.22, 1, 0.36, 1] as const;

export interface HeroProps {
  eyebrow: string;
  title: string;
  lead: string;
  actions?: ReactNode;
  media: ReactNode;
  footnote?: ReactNode;
  className?: string;
}

export function Hero({ eyebrow, title, lead, actions, media, footnote, className }: HeroProps) {
  const reduce = useReducedMotion();
  const words = title.split(' ');
  const rise = (delay: number) =>
    reduce ? { initial: false as const } : { initial: { opacity: 0, y: 28 }, animate: { opacity: 1, y: 0 }, transition: { duration: 0.9, ease, delay } };
  return (
    <section className={cx('relative grid items-center gap-10 lg:grid-cols-12', className)}>
      <div className="flex flex-col gap-6 lg:col-span-6 xl:col-span-5">
        <motion.span className="type-mono text-accent" {...rise(0)}>
          {eyebrow}
        </motion.span>
        <h1 className="type-display-xl md:type-display-2xl text-balance" aria-label={title}>
          {words.map((word, index) => (
            <span key={`${word}-${index}`} aria-hidden="true" className="inline-block overflow-hidden pb-1 align-bottom">
              <motion.span className="inline-block" {...rise(0.12 + index * 0.07)}>
                {word}
                {index < words.length - 1 ? '\u00a0' : ''}
              </motion.span>
            </span>
          ))}
        </h1>
        <motion.p className="type-body-lg max-w-prose text-muted" {...rise(0.5)}>
          {lead}
        </motion.p>
        {actions ? (
          <motion.div className="flex flex-wrap gap-3" {...rise(0.65)}>
            {actions}
          </motion.div>
        ) : null}
        {footnote ? (
          <motion.div className="type-small text-muted" {...rise(0.8)}>
            {footnote}
          </motion.div>
        ) : null}
      </div>
      <div className="relative lg:col-span-6 xl:col-span-7">
        {reduce ? null : (
          <motion.span
            aria-hidden="true"
            className="pointer-events-none absolute inset-x-1/4 bottom-0 h-1/2 rounded-pill bg-accent blur-3xl"
            initial={{ opacity: 0 }}
            animate={{ opacity: [0.08, 0.22, 0.12, 0.2, 0.08] }}
            transition={{ duration: 9, ease: 'easeInOut', repeat: Infinity }}
          />
        )}
        <motion.div
          className="relative"
          initial={reduce ? false : { opacity: 0, scale: 0.96, rotate: -1.5 }}
          animate={{ opacity: 1, scale: 1, rotate: 0 }}
          transition={{ duration: 1.6, ease, delay: 0.2 }}
        >
          {media}
        </motion.div>
      </div>
    </section>
  );
}

export function SectionHead({ id, title, reason, action, className }: { id?: string; title: string; reason?: string; action?: ReactNode; className?: string }) {
  return (
    <div className={cx('flex flex-wrap items-end justify-between gap-4', className)}>
      <div className="flex flex-col gap-1">
        <h2 id={id} className="type-heading md:type-display-lg">
          {title}
        </h2>
        {reason ? <p className="type-small text-accent">{reason}</p> : null}
      </div>
      {action}
    </div>
  );
}

export interface DropBannerProps {
  eyebrow: string;
  title: string;
  lead: string;
  shape: SilhouetteShape;
  alt: string;
  status: ReactNode;
  left: number;
  batch: number;
  leftLabel: string;
  meterLabel: string;
  actions?: ReactNode;
  note?: ReactNode;
  dimmed?: boolean;
  className?: string;
}

export function DropBanner({ eyebrow, title, lead, shape, alt, status, left, batch, leftLabel, meterLabel, actions, note, dimmed = false, className }: DropBannerProps) {
  return (
    <section className={cx('grid gap-6 overflow-hidden rounded-skin border-skin bg-surface p-4 md:p-8 lg:grid-cols-2 lg:gap-10', dimmed ? 'border-line' : 'border-accent', className)}>
      <ImageSlot shape={shape} ratio="wide" alt={alt} lit={!dimmed} />
      <div className="flex flex-col justify-center gap-4">
        <span className="type-mono text-accent">{eyebrow}</span>
        <h2 className="type-display-lg text-balance">{title}</h2>
        <p className="max-w-prose text-muted">{lead}</p>
        <div className="flex flex-wrap items-center gap-4">{status}</div>
        <div className="flex flex-col gap-2">
          <span className={cx('type-small font-semibold', left === 0 ? 'text-muted' : left <= 4 ? 'text-warning' : 'text-text')}>{leftLabel}</span>
          <Progress value={left} max={batch} label={meterLabel} tone={left <= 4 ? 'warning' : 'accent'} />
        </div>
        {actions ? <div className="flex flex-wrap gap-3">{actions}</div> : null}
        {note ? <div className="type-small text-muted">{note}</div> : null}
      </div>
    </section>
  );
}

export interface ProductRowProps {
  name: string;
  nameNode?: ReactNode;
  subtitle?: string;
  shape: SilhouetteShape;
  price: ReactNode;
  stock?: ReactNode;
  badge?: string;
  reason?: string;
  meta?: ReactNode;
  link: (children: ReactNode, className: string) => ReactNode;
  actions?: ReactNode;
  className?: string;
}

export function ProductRow({ name, nameNode, subtitle, shape, price, stock, badge, reason, meta, link, actions, className }: ProductRowProps) {
  return (
    <article className={cx('group grid grid-cols-3 gap-4 wrap-break-word rounded-skin border-skin border-line bg-surface p-3 transition motion-strike hover:border-accent sm:grid-cols-4 md:p-4', className)}>
      <div className="relative col-span-1">
        <ImageSlot shape={shape} alt={name} />
        {badge ? <Badge className="absolute left-2 top-2">{badge}</Badge> : null}
      </div>
      <div className="col-span-2 flex flex-col gap-2 sm:col-span-3 md:flex-row md:items-start md:justify-between md:gap-6">
        <div className="flex min-w-0 flex-col gap-1">
          {link(<h3 className="type-title">{nameNode ?? name}</h3>, 'focus-ring rounded-sm')}
          {subtitle ? <p className="type-small text-muted">{subtitle}</p> : null}
          {reason ? <p className="type-caption text-accent">{reason}</p> : null}
          {meta}
        </div>
        <div className="flex shrink-0 flex-col gap-2 md:items-end md:text-right">
          {price}
          {stock}
          {actions ? <div className="flex flex-wrap gap-2 md:justify-end">{actions}</div> : null}
        </div>
      </div>
    </article>
  );
}

export function FilterGroup({ legend, children, className }: { legend: string; children: ReactNode; className?: string }) {
  return (
    <fieldset className={cx('flex flex-col gap-2 border-b border-line pb-4', className)}>
      <legend className="mb-2 type-small font-semibold">{legend}</legend>
      {children}
    </fieldset>
  );
}

export function FreeShippingMeter({ value, goal, label, message, done = false, action, className }: { value: number; goal: number; label: string; message: ReactNode; done?: boolean; action?: ReactNode; className?: string }) {
  return (
    <div className={cx('flex flex-col gap-3 rounded-skin border-skin bg-surface p-4', done ? 'border-success' : 'border-line', className)}>
      <div className="flex flex-wrap items-center justify-between gap-3">
        <p aria-live="polite" className={cx('type-small font-semibold', done ? 'text-success' : 'text-text')}>
          {message}
        </p>
        {action}
      </div>
      <Progress value={Math.min(value, goal)} max={goal} label={label} tone={done ? 'success' : 'accent'} />
    </div>
  );
}

export interface ProofTickerProps {
  items: string[];
  label: string;
  pauseLabel: string;
  playLabel: string;
  intervalMs?: number;
  className?: string;
}

export function ProofTicker({ items, label, pauseLabel, playLabel, intervalMs = 7000, className }: ProofTickerProps) {
  const reduce = useReducedMotion();
  const [index, setIndex] = useState(0);
  const [paused, setPaused] = useState(false);
  const [held, setHeld] = useState(false);
  const still = paused || held || items.length < 2;
  useEffect(() => {
    if (still) return;
    const id = window.setInterval(() => setIndex((n) => (n + 1) % items.length), intervalMs);
    return () => window.clearInterval(id);
  }, [still, items.length, intervalMs]);
  const current = items[index % Math.max(items.length, 1)] ?? '';
  return (
    <div
      className={cx('flex min-h-11 items-center gap-3 rounded-pill border-hairline border-line bg-surface py-1 pl-4 pr-1', className)}
      onMouseEnter={() => setHeld(true)}
      onMouseLeave={() => setHeld(false)}
      onFocus={() => setHeld(true)}
      onBlur={() => setHeld(false)}
    >
      <span aria-hidden="true" className={cx('size-2 shrink-0 rounded-pill bg-accent', !still && 'animate-pulse motion-reduce:animate-none')} />
      <div role="region" aria-label={label} className="relative min-w-0 flex-1 overflow-hidden">
        <p aria-live={paused ? 'off' : 'polite'} aria-atomic="true" className="type-small">
          <AnimatePresence mode="wait" initial={false}>
            <motion.span
              key={current}
              className="block truncate"
              initial={reduce ? false : { opacity: 0, y: 10 }}
              animate={{ opacity: 1, y: 0 }}
              exit={reduce ? { opacity: 1 } : { opacity: 0, y: -10 }}
              transition={{ duration: 0.5, ease }}
            >
              {current}
            </motion.span>
          </AnimatePresence>
        </p>
      </div>
      <button
        type="button"
        aria-pressed={paused}
        onClick={() => setPaused((p) => !p)}
        className="focus-ring flex min-h-11 shrink-0 items-center rounded-pill px-3 type-caption font-semibold text-muted transition motion-strike hover:text-text"
      >
        {paused ? playLabel : pauseLabel}
      </button>
    </div>
  );
}

export interface SlipLine {
  name: string;
  detail?: string;
  quantity: number;
  wrapped?: boolean;
}

export function GiftSlip({ title, lines, message, messageEmpty, dateLabel, date, footer, wrapLabel, className }: { title: string; lines: SlipLine[]; message?: string; messageEmpty: string; dateLabel?: string; date?: string; footer: string; wrapLabel: string; className?: string }) {
  return (
    <figure className={cx('flex flex-col gap-4 rounded-sm border-hairline border-dashed border-line bg-raised p-5 shadow-1', className)}>
      <figcaption className="flex items-baseline justify-between gap-4 border-b border-line pb-3">
        <span className="type-mono">KOVAN</span>
        <span className="type-caption text-muted">{title}</span>
      </figcaption>
      <ul className="flex flex-col gap-2 type-small">
        {lines.map((line) => (
          <li key={line.name + (line.detail ?? '')} className="flex justify-between gap-4">
            <span className="flex flex-col">
              <span>{line.name}</span>
              {line.detail ? <span className="type-caption text-muted">{line.detail}</span> : null}
            </span>
            <span className="flex shrink-0 items-center gap-2 tabular-nums">
              {line.wrapped ? <span className="type-caption text-accent">{wrapLabel}</span> : null}× {line.quantity}
            </span>
          </li>
        ))}
      </ul>
      <blockquote className={cx('whitespace-pre-line border-l-skin border-accent pl-3 italic', message ? 'text-text' : 'text-muted')}>{message || messageEmpty}</blockquote>
      {date ? (
        <p className="type-caption text-muted">
          {dateLabel} {date}
        </p>
      ) : null}
      <p className="type-caption text-muted">{footer}</p>
    </figure>
  );
}

function foldChars(text: string): string[] {
  return [...text.toLowerCase()].map((c) => (c === 'ł' ? 'l' : c.normalize('NFD').replace(/\p{M}/gu, '').charAt(0) || c));
}

export function Highlight({ text, terms }: { text: string; terms: string[] }) {
  const chars = [...text];
  const folded = foldChars(text).join('');
  const marks = new Array<boolean>(chars.length).fill(false);
  for (const term of terms.filter((x) => x.length > 1)) {
    let from = folded.indexOf(term);
    while (from !== -1) {
      for (let i = from; i < from + term.length && i < marks.length; i++) marks[i] = true;
      from = folded.indexOf(term, from + term.length);
    }
  }
  const parts: { text: string; mark: boolean }[] = [];
  chars.forEach((c, i) => {
    const last = parts[parts.length - 1];
    if (last && last.mark === marks[i]) last.text += c;
    else parts.push({ text: c, mark: marks[i] ?? false });
  });
  return (
    <>
      {parts.map((part, i) =>
        part.mark ? (
          <mark key={i} className="rounded-sm bg-accent px-px text-on-accent">
            {part.text}
          </mark>
        ) : (
          <span key={i}>{part.text}</span>
        ),
      )}
    </>
  );
}

export function MakingStrip({ steps, className }: { steps: { title: string; body: string; link?: ReactNode }[]; className?: string }) {
  return (
    <ol className={cx('grid gap-px overflow-hidden rounded-skin border-skin border-line bg-line md:grid-cols-2 xl:grid-cols-4', className)}>
      {steps.map((step, index) => (
        <li key={step.title} className="flex flex-col gap-3 bg-surface p-5 md:p-6">
          <span aria-hidden="true" className="type-mono text-accent">
            {String(index + 1).padStart(2, '0')}
          </span>
          <h3 className="type-title">{step.title}</h3>
          <p className="type-small text-muted">{step.body}</p>
          {step.link}
        </li>
      ))}
    </ol>
  );
}
