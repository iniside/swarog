import type { ReactNode } from 'react';
import { cx } from '../lib/cx';
import { ImageSlot } from './Product';
import type { SilhouetteShape } from './Product';

export interface CartLineProps {
  name: string;
  detail?: string;
  shape: SilhouetteShape;
  /** The picture's address; without one the shape is drawn. */
  image?: string;
  price: string;
  quantity: ReactNode;
  note?: ReactNode;
  actions?: ReactNode;
  className?: string;
}

export function CartLine({ name, detail, shape, image, price, quantity, note, actions, className }: CartLineProps) {
  return (
    <li className={cx('flex gap-4 border-b border-line py-4', className)}>
      <div className="w-20 shrink-0 md:w-24">
        <ImageSlot shape={shape} image={image} alt="" />
      </div>
      <div className="flex min-w-0 flex-1 flex-col gap-2">
        <div className="flex flex-wrap items-start justify-between gap-2">
          <div className="flex flex-col">
            <span className="font-semibold">{name}</span>
            {detail ? <span className="type-small text-muted">{detail}</span> : null}
          </div>
          <span className="font-semibold tabular-nums">{price}</span>
        </div>
        {note}
        <div className="flex flex-wrap items-end justify-between gap-2">
          {quantity}
          <div className="flex flex-wrap gap-2">{actions}</div>
        </div>
      </div>
    </li>
  );
}

export interface SummaryRow {
  label: string;
  value: string;
  tone?: 'default' | 'discount' | 'muted';
}

function SummaryRows({ rows }: { rows: SummaryRow[] }) {
  return (
    <dl className="flex flex-col gap-2 type-small">
      {rows.map((row) => (
        <div key={row.label} className="flex justify-between gap-4">
          <dt className="text-muted">{row.label}</dt>
          <dd className={cx('tabular-nums', row.tone === 'discount' && 'text-success', row.tone === 'muted' && 'text-muted')}>{row.value}</dd>
        </div>
      ))}
    </dl>
  );
}

export function OrderSummary({ title, rows, totalLabel, total, totalNote, after, footer, gift = false, giftNote, className }: { title: string; rows: SummaryRow[]; totalLabel: string; total: string; totalNote?: string; after?: SummaryRow[]; footer?: ReactNode; gift?: boolean; giftNote?: string; className?: string }) {
  return (
    <section aria-label={title} className={cx('flex flex-col gap-4 rounded-skin border-skin border-line bg-surface p-4 md:p-6', className)}>
      <h2 className="type-title">{title}</h2>
      {gift ? (
        <p className="type-small text-muted">{giftNote}</p>
      ) : (
        <>
          <SummaryRows rows={rows} />
          <div className="flex items-baseline justify-between gap-4 border-t border-line pt-4">
            <span className="font-semibold">{totalLabel}</span>
            <span className="type-heading tabular-nums">{total}</span>
          </div>
          {totalNote ? <p className="type-caption text-muted">{totalNote}</p> : null}
          {after ? <SummaryRows rows={after} /> : null}
        </>
      )}
      {footer}
    </section>
  );
}

export interface PaymentOption {
  value: string;
  label: string;
  hint: string;
  icon?: ReactNode;
}

export function PaymentMethodPicker({ label, options, value, onChange }: { label: string; options: PaymentOption[]; value: string; onChange: (value: string) => void }) {
  return (
    <fieldset className="flex flex-col gap-3">
      <legend className="type-small font-semibold">{label}</legend>
      {options.map((option) => (
        <label
          key={option.value}
          className="flex min-h-16 cursor-pointer items-center gap-4 rounded-skin border-skin border-line bg-surface p-4 transition motion-strike has-checked:border-accent has-checked:shadow-glow has-focus-visible:outline-solid has-focus-visible:outline-focus has-focus-visible:outline-accent"
        >
          <input type="radio" name={label} className="sr-only" checked={option.value === value} onChange={() => onChange(option.value)} />
          <span aria-hidden="true" className="text-accent">
            {option.icon}
          </span>
          <span className="flex flex-col">
            <span className="font-semibold">{option.label}</span>
            <span className="type-small text-muted">{option.hint}</span>
          </span>
        </label>
      ))}
    </fieldset>
  );
}

export interface MapPin {
  id: string;
  x: number;
  y: number;
  label: string;
}

export function MapFrame({ label, pins, selected, onSelect, route, className }: { label: string; pins: MapPin[]; selected?: string; onSelect?: (id: string) => void; route?: { x: number; y: number }[]; className?: string }) {
  return (
    <div className={cx('relative aspect-video w-full overflow-hidden rounded-skin border-skin border-line bg-raised', className)}>
      <svg aria-hidden="true" viewBox="0 0 100 56" preserveAspectRatio="none" className="absolute inset-0 size-full text-line">
        {[8, 20, 33, 46].map((y) => (
          <path key={`h${y}`} d={`M0 ${y} H100`} className="stroke-current" strokeWidth="1.4" />
        ))}
        {[12, 30, 52, 71, 88].map((x) => (
          <path key={`v${x}`} d={`M${x} 0 V56`} className="stroke-current" strokeWidth="1.4" />
        ))}
        <path d="M0 50 Q30 30 60 40 T100 14" className="fill-none stroke-current" strokeWidth="2.4" />
        {route && route.length > 1 ? (
          <polyline points={route.map((p) => `${p.x},${p.y}`).join(' ')} className="fill-none stroke-accent" strokeWidth="1.2" strokeDasharray="2 1.5" />
        ) : null}
      </svg>
      <div role="group" aria-label={label} className="absolute inset-0">
        {pins.map((pin) => (
          <button
            key={pin.id}
            type="button"
            aria-pressed={pin.id === selected}
            aria-label={pin.label}
            onClick={() => onSelect?.(pin.id)}
            style={{ left: `${pin.x}%`, top: `${(pin.y / 56) * 100}%` }}
            className={cx(
              'focus-ring absolute flex size-11 -translate-x-1/2 -translate-y-1/2 items-center justify-center rounded-pill transition motion-strike',
            )}
          >
            <span className={cx('size-4 rounded-pill border-strong', pin.id === selected ? 'border-on-accent bg-accent shadow-glow' : 'border-accent bg-ground')} />
          </button>
        ))}
      </div>
    </div>
  );
}
