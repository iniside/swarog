import { useId } from 'react';
import type { ReactNode } from 'react';
import { cx } from '../lib/cx';

export type SwatchTint = 'oak' | 'walnut' | 'ash' | 'satin' | 'forge' | 'none';

const tintStyle: Record<Exclude<SwatchTint, 'none'>, string> = {
  oak: 'color-mix(in srgb, var(--ds-color-warning) 45%, var(--ds-color-ground))',
  walnut: 'color-mix(in srgb, var(--ds-color-warning) 22%, var(--ds-color-ground))',
  ash: 'color-mix(in srgb, var(--ds-color-warning) 30%, var(--ds-color-text))',
  satin: 'linear-gradient(135deg, var(--ds-color-muted), var(--ds-color-text))',
  forge: 'linear-gradient(135deg, var(--ds-color-ground), var(--ds-color-muted) 60%, var(--ds-color-ground))',
};

export interface SwatchOption {
  value: string;
  label: string;
  note?: string;
  available: boolean;
  tint?: SwatchTint;
}

export function OptionSwatch({
  legend,
  value,
  options,
  onChange,
  unavailableLabel,
  className,
}: {
  legend: string;
  value: string;
  options: SwatchOption[];
  onChange: (value: string) => void;
  unavailableLabel: string;
  className?: string;
}) {
  const name = useId();
  return (
    <fieldset className={cx('flex flex-col gap-3', className)}>
      <legend className="type-title mb-3">{legend}</legend>
      <div className="grid grid-cols-2 gap-3 sm:grid-cols-3">
        {options.map((option) => {
          const tint = option.tint ?? 'none';
          return (
            <label
              key={option.value}
              className={cx(
                'relative flex min-h-11 cursor-pointer items-center gap-3 rounded-skin border-skin border-line bg-surface p-3 transition motion-strike duration-quick',
                'hover:border-muted has-checked:border-accent has-checked:bg-raised has-checked:shadow-glow',
                'has-focus-visible:ring-2 has-focus-visible:ring-accent',
                !option.available && 'opacity-60',
              )}
            >
              <input
                type="radio"
                name={name}
                value={option.value}
                checked={value === option.value}
                onChange={() => onChange(option.value)}
                className="sr-only"
              />
              {tint !== 'none' ? (
                <span aria-hidden="true" className="size-9 shrink-0 rounded-pill border-hairline border-line shadow-1" style={{ background: tintStyle[tint] }} />
              ) : null}
              <span className="flex min-w-0 flex-col">
                <span className="font-semibold">{option.label}</span>
                <span className="type-caption text-muted">
                  {option.note ?? '\u00a0'}
                  {!option.available ? ` · ${unavailableLabel}` : ''}
                </span>
              </span>
            </label>
          );
        })}
      </div>
    </fieldset>
  );
}

export interface PriceLine {
  key: string;
  label: string;
  detail?: string;
  amount: string;
}

export function PriceLines({
  title,
  lines,
  totalLabel,
  total,
  secondary,
  footnote,
  className,
}: {
  title: string;
  lines: PriceLine[];
  totalLabel: string;
  total: string;
  secondary?: string;
  footnote?: ReactNode;
  className?: string;
}) {
  return (
    <section aria-label={title} className={cx('flex flex-col gap-3 rounded-skin border-skin border-line bg-surface p-4', className)}>
      <h2 className="type-caption uppercase tracking-wide text-muted">{title}</h2>
      <dl className="flex flex-col gap-2">
        {lines.map((line) => (
          <div key={line.key} className="flex items-baseline justify-between gap-4">
            <dt className="flex min-w-0 flex-col">
              <span>{line.label}</span>
              {line.detail ? <span className="type-caption text-muted">{line.detail}</span> : null}
            </dt>
            <dd className="type-mono shrink-0 tabular-nums">{line.amount}</dd>
          </div>
        ))}
        <div className="mt-1 flex items-baseline justify-between gap-4 border-t-skin border-line pt-3">
          <dt className="type-title">{totalLabel}</dt>
          <dd aria-live="polite" className="flex flex-col items-end">
            <span className="type-heading tabular-nums">{total}</span>
            {secondary ? <span className="type-caption text-muted">{secondary}</span> : null}
          </dd>
        </div>
      </dl>
      {footnote ? <div className="type-caption text-muted">{footnote}</div> : null}
    </section>
  );
}

export interface CompareColumn {
  key: string;
  header: ReactNode;
}

export interface CompareRow {
  key: string;
  label: string;
  cells: ReactNode[];
  differs: boolean;
}

export function CompareTable({
  caption,
  corner,
  columns,
  rows,
  differsLabel,
  className,
}: {
  caption: string;
  corner: string;
  columns: CompareColumn[];
  rows: CompareRow[];
  differsLabel: string;
  className?: string;
}) {
  return (
    <div className={cx('overflow-x-auto lg:overflow-visible', className)}>
      <table className="w-full min-w-xl border-separate border-spacing-0">
        <caption className="sr-only">{caption}</caption>
        <thead>
          <tr>
            <th scope="col" className="sticky top-16 z-sticky w-1/4 border-b-skin border-line bg-ground p-3 text-left align-bottom type-caption font-normal text-muted">
              {corner}
            </th>
            {columns.map((column) => (
              <th key={column.key} scope="col" className="sticky top-16 z-sticky border-b-skin border-line bg-ground p-3 text-left align-bottom font-normal">
                {column.header}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {rows.map((row) => (
            <tr key={row.key} className={cx('transition motion-cool duration-base', row.differs && 'bg-raised')}>
              <th scope="row" className={cx('border-b-hairline border-line p-3 text-left align-top font-normal text-muted', row.differs && 'border-l-strong border-l-accent')}>
                <span className="flex flex-col gap-1">
                  <span>{row.label}</span>
                  {row.differs ? <span className="type-caption text-accent">{differsLabel}</span> : null}
                </span>
              </th>
              {row.cells.map((cell, index) => (
                <td key={columns[index]?.key ?? index} className={cx('border-b-hairline border-line p-3 align-top', row.differs && 'font-semibold')}>
                  {cell}
                </td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}
