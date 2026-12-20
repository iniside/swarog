import { useId, useState } from 'react';
import type { KeyboardEvent, ReactNode } from 'react';
import { Icon } from '../icons';
import { cx } from '../lib/cx';

export interface TabItem {
  id: string;
  label: string;
  content: ReactNode;
}

export function Tabs({ items, label, initial }: { items: TabItem[]; label: string; initial?: string }) {
  const [active, setActive] = useState(initial ?? items[0]?.id);
  const base = useId();
  const onKey = (event: KeyboardEvent<HTMLButtonElement>, index: number) => {
    const step = event.key === 'ArrowRight' ? 1 : event.key === 'ArrowLeft' ? -1 : 0;
    if (step === 0) return;
    event.preventDefault();
    const next = items[(index + step + items.length) % items.length];
    if (!next) return;
    setActive(next.id);
    document.getElementById(`${base}-tab-${next.id}`)?.focus();
  };
  return (
    <div className="flex flex-col gap-4">
      <div role="tablist" aria-label={label} className="flex gap-1 overflow-x-auto border-b border-line">
        {items.map((item, index) => (
          <button
            key={item.id}
            id={`${base}-tab-${item.id}`}
            type="button"
            role="tab"
            aria-selected={item.id === active}
            aria-controls={`${base}-panel-${item.id}`}
            tabIndex={item.id === active ? 0 : -1}
            onClick={() => setActive(item.id)}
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
      {items.map((item) =>
        item.id === active ? (
          <div key={item.id} id={`${base}-panel-${item.id}`} role="tabpanel" aria-labelledby={`${base}-tab-${item.id}`} tabIndex={0}>
            {item.content}
          </div>
        ) : null,
      )}
    </div>
  );
}

export function Accordion({ items }: { items: { id: string; title: string; content: ReactNode }[] }) {
  return (
    <div className="flex flex-col border-t border-line">
      {items.map((item) => (
        <details key={item.id} className="group border-b border-line">
          <summary className="focus-ring flex min-h-11 cursor-pointer list-none items-center justify-between gap-4 rounded-sm py-3 font-semibold transition motion-strike hover:text-accent">
            {item.title}
            <Icon name="chevronDown" className="text-muted transition motion-strike group-open:rotate-180" />
          </summary>
          <div className="pb-4 text-muted">{item.content}</div>
        </details>
      ))}
    </div>
  );
}

export interface Crumb {
  label: string;
  node?: ReactNode;
}

export function Breadcrumbs({ items, label }: { items: Crumb[]; label: string }) {
  return (
    <nav aria-label={label}>
      <ol className="flex flex-wrap items-center gap-2 type-small text-muted">
        {items.map((item, index) => (
          <li key={item.label} className="flex items-center gap-2">
            {index > 0 ? <Icon name="chevronRight" size="sm" className="text-line" /> : null}
            {index === items.length - 1 ? <span aria-current="page" className="text-text">{item.label}</span> : (item.node ?? item.label)}
          </li>
        ))}
      </ol>
    </nav>
  );
}

export function Pagination({ page, pages, onChange, label, previousLabel, nextLabel }: { page: number; pages: number; onChange: (page: number) => void; label: string; previousLabel: string; nextLabel: string }) {
  const button = 'focus-ring flex min-h-11 min-w-11 items-center justify-center rounded-skin border-skin px-3 type-small transition motion-strike disabled:opacity-40';
  return (
    <nav aria-label={label} className="flex flex-wrap items-center gap-2">
      <button type="button" className={cx(button, 'border-line')} disabled={page <= 1} onClick={() => onChange(page - 1)}>
        {previousLabel}
      </button>
      {Array.from({ length: pages }, (_, index) => index + 1).map((n) => (
        <button
          key={n}
          type="button"
          aria-current={n === page ? 'page' : undefined}
          className={cx(button, n === page ? 'border-accent bg-accent text-on-accent' : 'border-line hover:border-text')}
          onClick={() => onChange(n)}
        >
          {n}
        </button>
      ))}
      <button type="button" className={cx(button, 'border-line')} disabled={page >= pages} onClick={() => onChange(page + 1)}>
        {nextLabel}
      </button>
    </nav>
  );
}

export interface Column<Row> {
  key: string;
  header: string;
  cell: (row: Row) => ReactNode;
  align?: 'left' | 'right';
  sort?: (a: Row, b: Row) => number;
}

export function DataTable<Row>({ columns, rows, rowKey, caption }: { columns: Column<Row>[]; rows: Row[]; rowKey: (row: Row) => string; caption: string }) {
  const [sort, setSort] = useState<{ key: string; dir: 1 | -1 } | null>(null);
  const column = sort ? columns.find((c) => c.key === sort.key) : undefined;
  const sorted = column?.sort && sort ? [...rows].sort((a, b) => column.sort!(a, b) * sort.dir) : rows;
  return (
    <div className="overflow-x-auto rounded-skin border-skin border-line">
      <table className="w-full border-collapse type-small">
        <caption className="sr-only">{caption}</caption>
        <thead className="bg-raised text-muted">
          <tr>
            {columns.map((c) => (
              <th
                key={c.key}
                scope="col"
                aria-sort={sort?.key === c.key ? (sort.dir === 1 ? 'ascending' : 'descending') : undefined}
                className={cx('px-4 py-3 font-semibold', c.align === 'right' ? 'text-right' : 'text-left')}
              >
                {c.sort ? (
                  <button
                    type="button"
                    className="focus-ring inline-flex min-h-9 items-center gap-1"
                    onClick={() => setSort((s) => (s?.key === c.key ? { key: c.key, dir: s.dir === 1 ? -1 : 1 } : { key: c.key, dir: 1 }))}
                  >
                    {c.header}
                    <Icon name={sort?.key === c.key ? (sort.dir === 1 ? 'arrowUp' : 'arrowDown') : 'sort'} size="sm" className={sort?.key === c.key ? 'text-accent' : 'text-line'} />
                  </button>
                ) : (
                  c.header
                )}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {sorted.map((row) => (
            <tr key={rowKey(row)} className="border-t border-line">
              {columns.map((c) => (
                <td key={c.key} className={cx('px-4 py-3', c.align === 'right' && 'text-right tabular-nums')}>
                  {c.cell(row)}
                </td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

export interface TimelineStep {
  id: string;
  label: string;
  detail?: ReactNode;
  at?: string;
  state: 'done' | 'current' | 'coming' | 'problem';
}

export function Timeline({ steps, label }: { steps: TimelineStep[]; label: string }) {
  return (
    <ol aria-label={label} className="flex flex-col">
      {steps.map((step, index) => (
        <li key={step.id} aria-current={step.state === 'current' ? 'step' : undefined} className="flex gap-4">
          <div className="flex flex-col items-center">
            <span
              aria-hidden="true"
              className={cx(
                'mt-1 size-3 shrink-0 rounded-pill border-strong',
                step.state === 'done' && 'border-accent bg-accent',
                step.state === 'current' && 'border-accent shadow-glow',
                step.state === 'coming' && 'border-line',
                step.state === 'problem' && 'border-danger bg-danger',
              )}
            />
            {index < steps.length - 1 ? <span aria-hidden="true" className={cx('w-px flex-1', step.state === 'done' ? 'bg-accent' : 'bg-line')} /> : null}
          </div>
          <div className={cx('flex flex-1 flex-col gap-1 pb-6', step.state === 'coming' && 'text-muted')}>
            <div className="flex flex-wrap items-baseline justify-between gap-2">
              <span className="font-semibold">{step.label}</span>
              {step.at ? <span className="type-mono text-muted">{step.at}</span> : null}
            </div>
            {step.detail ? <div className="type-small text-muted">{step.detail}</div> : null}
          </div>
        </li>
      ))}
    </ol>
  );
}
