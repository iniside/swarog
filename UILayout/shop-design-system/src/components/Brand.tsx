import { cx } from '../lib/cx';

const ANVIL =
  'M4 22 C10 22 13 20.5 15 20.5 H44 V27 H38 C35 27 33 29 33 32 V36 H38 V42 H12 V36 H17 V32 C17 29 15 27 12 27 C9 27 6 25 4 22 Z';
const SPARK = 'M33 2 L34.4 7.6 L40 9 L34.4 10.4 L33 16 L31.6 10.4 L26 9 L31.6 7.6 Z';

export function LogoMark({ className, title }: { className?: string; title?: string }) {
  return (
    <svg
      viewBox="0 0 48 48"
      className={cx('size-8 shrink-0', className)}
      role={title ? 'img' : undefined}
      aria-label={title}
      aria-hidden={title ? undefined : 'true'}
      focusable="false"
    >
      <rect x="0" y="0" width="48" height="48" rx="10" className="hidden fill-accent skin-pop:block" />
      <path
        d={ANVIL}
        strokeWidth={2}
        strokeLinejoin="round"
        className="fill-current stroke-none skin-paper:fill-none skin-paper:stroke-current skin-pop:fill-on-accent"
      />
      <path d={SPARK} className="fill-accent skin-pop:fill-on-accent" />
      <path
        d="M40 15 L43 12 M24 15 L22 13"
        strokeWidth={1.5}
        strokeLinecap="round"
        className="fill-none stroke-accent skin-pop:stroke-on-accent"
      />
    </svg>
  );
}

const LETTERS = [
  'M2 2 V22 M15 2 L4 12 L15 22',
  'M28 2 H36 L40 6 V18 L36 22 H28 L24 18 V6 Z',
  'M48 2 L56 22 L64 2',
  'M72 22 L80 2 L88 22 M75.5 15 H84.5',
  'M96 22 V2 L112 22 V2',
];

export function Wordmark({ className }: { className?: string }) {
  return (
    <svg viewBox="-2 -2 118 28" className={cx('h-5 w-auto shrink-0', className)} aria-hidden="true" focusable="false">
      <g
        strokeLinecap="square"
        strokeLinejoin="miter"
        className="fill-none stroke-current stroke-3 skin-paper:stroke-2 skin-pop:stroke-4"
      >
        {LETTERS.map((d) => (
          <path key={d} d={d} />
        ))}
      </g>
    </svg>
  );
}

export function Logo({ compact = false, className, label }: { compact?: boolean; className?: string; label: string }) {
  return (
    <span role="img" aria-label={label} className={cx('inline-flex items-center gap-2 text-text', className)}>
      <LogoMark />
      {!compact && <Wordmark />}
    </span>
  );
}
