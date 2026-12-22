import { useEffect, useState } from 'react';
import type { ReactNode } from 'react';
import { cx } from '../lib/cx';
import { Badge, toneDot, toneText } from './Feedback';
import type { Tone } from './Feedback';

export type SilhouetteShape = 'knife' | 'pan' | 'axe' | 'tool' | 'hook' | 'candle' | 'bottle' | 'neutral';
export type SlotRatio = 'square' | 'portrait' | 'wide';

const ratios: Record<SlotRatio, string> = {
  square: 'aspect-square',
  portrait: 'aspect-3/4',
  wide: 'aspect-video',
};

const shapes: Record<SilhouetteShape, ReactNode> = {
  knife: (
    <>
      <path d="M14 62 L78 30 Q92 24 98 30 L40 70 Z" className="fill-current" />
      <rect x="6" y="60" width="34" height="12" rx="3" transform="rotate(-27 14 66)" className="fill-accent" />
    </>
  ),
  pan: (
    <>
      <ellipse cx="44" cy="56" rx="34" ry="20" className="fill-current" />
      <ellipse cx="44" cy="52" rx="28" ry="14" className="fill-ground opacity-60" />
      <rect x="74" y="50" width="42" height="7" rx="3" transform="rotate(-18 74 53)" className="fill-accent" />
    </>
  ),
  axe: (
    <>
      <rect x="54" y="14" width="8" height="92" rx="3" transform="rotate(24 58 60)" className="fill-accent" />
      <path d="M62 18 Q96 14 100 44 Q82 40 68 46 Z" className="fill-current" />
    </>
  ),
  tool: (
    <>
      <rect x="56" y="12" width="6" height="84" rx="3" className="fill-current" />
      <path d="M59 96 Q44 100 46 112 M59 96 Q74 100 72 112" className="fill-none stroke-current" strokeWidth="5" strokeLinecap="round" />
      <circle cx="59" cy="14" r="8" className="fill-none stroke-accent" strokeWidth="4" />
    </>
  ),
  hook: (
    <>
      <rect x="30" y="18" width="60" height="8" rx="2" className="fill-current" />
      <path d="M60 26 V70 Q60 92 42 92 Q30 92 30 80" className="fill-none stroke-current" strokeWidth="7" strokeLinecap="round" />
      <circle cx="40" cy="22" r="2" className="fill-accent" />
      <circle cx="80" cy="22" r="2" className="fill-accent" />
    </>
  ),
  candle: (
    <>
      <path d="M36 100 H84 L76 84 H44 Z" className="fill-current" />
      <rect x="54" y="44" width="12" height="40" className="fill-current opacity-70" />
      <path d="M60 22 Q70 36 60 44 Q50 36 60 22 Z" className="fill-accent" />
    </>
  ),
  bottle: (
    <>
      <rect x="42" y="44" width="36" height="62" rx="6" className="fill-current" />
      <rect x="52" y="22" width="16" height="24" rx="2" className="fill-current opacity-80" />
      <rect x="50" y="14" width="20" height="10" rx="2" className="fill-accent" />
    </>
  ),
  // No product silhouette: for a piece whose kind the shop does not know.
  neutral: (
    <>
      <rect x="28" y="28" width="64" height="64" rx="8" className="fill-current" />
      <rect x="28" y="54" width="64" height="12" className="fill-accent" />
    </>
  ),
};

/** Waits before a failed picture is asked for again; after the last the shape stays. */
export const PICTURE_RETRY_MS = [2000, 4000, 8000];

function Silhouette({ shape, name }: { shape: SilhouetteShape; name: string }) {
  return (
    <svg role="img" aria-label={name} viewBox="0 0 120 120" className="relative size-3/5">
      {shapes[shape]}
    </svg>
  );
}

/** A picture over the shape, which holds its place until it has loaded and stays when it cannot. */
function Picture({ src, alt, shape }: { src: string; alt: string; shape: SilhouetteShape }) {
  const [attempt, setAttempt] = useState(0);
  const [phase, setPhase] = useState<'asking' | 'loaded' | 'waiting' | 'failed'>('asking');
  useEffect(() => {
    if (phase !== 'waiting') return;
    // Spread out: pictures refused together must not all come back together.
    const wait = PICTURE_RETRY_MS[attempt]! * (1 + Math.random() / 2);
    const timer = setTimeout(() => {
      setAttempt(attempt + 1);
      setPhase('asking');
    }, wait);
    return () => clearTimeout(timer);
  }, [phase, attempt]);
  const loaded = phase === 'loaded';
  return (
    <>
      {loaded ? null : <Silhouette shape={shape} name={alt} />}
      {phase === 'asking' || loaded ? (
        <img
          key={attempt}
          src={src}
          alt={loaded ? alt : ''}
          loading="lazy"
          decoding="async"
          className={cx('absolute inset-0 size-full object-contain', !loaded && 'opacity-0')}
          onLoad={() => setPhase('loaded')}
          onError={() => setPhase(attempt < PICTURE_RETRY_MS.length ? 'waiting' : 'failed')}
        />
      ) : null}
    </>
  );
}

export interface ImageSlotProps {
  shape: SilhouetteShape;
  /** The picture's address; without one the shape is drawn. */
  image?: string;
  ratio?: SlotRatio;
  alt: string;
  lit?: boolean;
  caption?: string;
  className?: string;
}

export function ImageSlot({ shape, image, ratio = 'square', alt, lit = false, caption, className }: ImageSlotProps) {
  // A caller that sets its own width (w-*, size-*) wins: Tailwind would otherwise let w-full override size-*.
  const sized = /(^|\s)(?:[a-z0-9]+:)*(?:w|size)-/.test(className ?? '');
  return (
    <div
      className={cx(
        'relative flex items-center justify-center overflow-hidden rounded-skin border-skin border-line bg-raised text-muted',
        !sized && 'w-full',
        ratios[ratio],
        className,
      )}
    >
      <span aria-hidden="true" className={cx('absolute inset-x-1/4 bottom-0 h-1/2 rounded-pill bg-accent opacity-10 blur-3xl transition motion-heat', lit && 'opacity-30')} />
      {image ? <Picture key={image} src={image} alt={alt} shape={shape} /> : <Silhouette shape={shape} name={alt} />}
      {caption ? <span className="absolute bottom-2 left-2 type-caption text-muted">{caption}</span> : null}
    </div>
  );
}

export interface PriceProps {
  amount: string;
  secondary?: string;
  /**
   * An announced price reduction: `lowest`, the lowest price of the 30 days before it, is struck
   * through after `label`. `current` names `amount` to a screen reader.
   */
  reduction?: { lowest: string; label: string; current: string };
  hidden?: string;
  size?: 'md' | 'lg';
  className?: string;
}

export function Price({ amount, secondary, reduction, hidden, size = 'md', className }: PriceProps) {
  if (hidden) {
    return <span className={cx('type-small text-muted', className)}>{hidden}</span>;
  }
  return (
    <span className={cx('flex flex-col gap-1', className)}>
      {reduction ? <span className="sr-only">{reduction.current}: </span> : null}
      <span className={cx('font-semibold tabular-nums', size === 'lg' ? 'type-display-lg' : 'type-title')}>{amount}</span>
      {secondary ? <span className="type-caption text-muted tabular-nums">{secondary}</span> : null}
      {reduction ? (
        <span className="type-caption text-muted">
          {reduction.label}: <s className="tabular-nums">{reduction.lowest}</s>
        </span>
      ) : null}
    </span>
  );
}

export function StockIndicator({ tone, label, detail, className }: { tone: Tone; label: string; detail?: string; className?: string }) {
  return (
    <span className={cx('inline-flex flex-wrap items-center gap-2 type-small', className)}>
      <span className={cx('inline-flex items-center gap-2 font-semibold', toneText[tone])}>
        <span aria-hidden="true" className={cx('size-2 rounded-pill', toneDot[tone])} />
        {label}
      </span>
      {detail ? <span className="text-muted">{detail}</span> : null}
    </span>
  );
}

export interface ProductCardProps {
  name: string;
  subtitle?: string;
  shape: SilhouetteShape;
  image?: { src: string; alt: string };
  price: ReactNode;
  stock?: ReactNode;
  badge?: string;
  reason?: string;
  link: (children: ReactNode, className: string) => ReactNode;
  actions?: ReactNode;
  className?: string;
}

export function ProductCard({ name, subtitle, shape, image, price, stock, badge, reason, link, actions, className }: ProductCardProps) {
  return (
    <article className={cx('group flex flex-col gap-3 wrap-break-word rounded-skin border-skin border-line bg-surface p-3 transition motion-strike hover:border-accent', className)}>
      <div className="relative">
        <ImageSlot shape={shape} image={image?.src} alt={image?.alt ?? name} />
        {badge ? <Badge className="absolute left-2 top-2">{badge}</Badge> : null}
      </div>
      <div className="flex flex-1 flex-col gap-2">
        {link(<h3 className="type-title">{name}</h3>, 'focus-ring rounded-sm')}
        {subtitle ? <p className="type-small text-muted">{subtitle}</p> : null}
        {reason ? <p className="type-caption text-accent">{reason}</p> : null}
        <div className="mt-auto flex flex-col gap-1">
          {price}
          {stock}
        </div>
      </div>
      {actions ? <div className="flex flex-wrap gap-2">{actions}</div> : null}
    </article>
  );
}

export interface VariantOption {
  value: string;
  label: string;
  available: boolean;
  note?: string;
}

export function VariantPicker({ label, name = label, options, value, onChange, unavailableLabel, className }: { label: string; name?: string; options: VariantOption[]; value: string; onChange: (value: string) => void; unavailableLabel: string; className?: string }) {
  return (
    <fieldset className={cx('flex flex-col gap-2', className)}>
      <legend className="type-small font-semibold">{label}</legend>
      <div className="flex flex-wrap gap-2">
        {options.map((option) => (
          <label
            key={option.value}
            className={cx(
              'flex min-h-11 cursor-pointer flex-col justify-center rounded-skin border-skin px-3 type-small transition motion-strike has-checked:border-accent has-checked:shadow-glow has-focus-visible:outline-solid has-focus-visible:outline-focus has-focus-visible:outline-accent',
              option.available ? 'border-line hover:border-text' : 'cursor-not-allowed border-line text-muted line-through opacity-60',
            )}
          >
            <input
              type="radio"
              name={name}
              className="sr-only"
              value={option.value}
              checked={option.value === value}
              disabled={!option.available}
              onChange={() => onChange(option.value)}
            />
            <span>
              {option.label}
              {!option.available ? <span className="sr-only"> ({unavailableLabel})</span> : null}
              {option.note ? <span className="sr-only">, </span> : null}
            </span>
            {option.note ? <span className="type-caption text-muted no-underline">{option.note}</span> : null}
          </label>
        ))}
      </div>
    </fieldset>
  );
}

export function ProductGallery({ shape, name, views, active, onSelect, main }: { shape: SilhouetteShape; name: string; views: string[]; active: number; onSelect: (index: number) => void; main?: ReactNode }) {
  return (
    <div className="flex flex-col gap-3">
      {main ?? <ImageSlot shape={shape} alt={name} lit caption={views[active]} />}
      <div className="grid grid-cols-4 gap-2">
        {views.map((view, index) => (
          <button
            key={view}
            type="button"
            aria-pressed={index === active}
            aria-label={view}
            onClick={() => onSelect(index)}
            className={cx('focus-ring rounded-skin border-skin transition motion-strike', index === active ? 'border-accent' : 'border-transparent')}
          >
            <ImageSlot shape={shape} alt="" />
          </button>
        ))}
      </div>
    </div>
  );
}
