import type { ReactNode } from 'react';
import { Link } from 'react-router';
import { FilterGroup } from '@kovan/ds/components/Browse';
import { Button } from '@kovan/ds/components/Button';
import { Checkbox, Radio } from '@kovan/ds/components/Choice';
import { Chip } from '@kovan/ds/components/Feedback';
import { Select } from '@kovan/ds/components/Field';
import { Drawer } from '@kovan/ds/components/Overlay';
import { useI18n, useText } from '../../i18n/core';
import { browseText } from '../../i18n/browse';

/** The parts of a listing both builds draw. Plain props: they know no catalogue and no currency. */
export function PriceFilter({ steps, value, format, onChange }: { steps: number[]; value?: number; format: (minor: number) => string; onChange: (max?: number) => void }) {
  const { t } = useI18n();
  const text = useText(browseText).list;
  return (
    <FilterGroup legend={t.list.price}>
      <Radio name="f-max" label={t.list.any} checked={!value} onChange={() => onChange()} />
      {steps.map((step) => (
        <Radio key={step} name="f-max" label={text.priceUpTo(format(step))} checked={value === step} onChange={() => onChange(step)} />
      ))}
    </FilterGroup>
  );
}

export function StockFilter({ checked, onChange }: { checked: boolean; onChange: (checked: boolean) => void }) {
  const { t } = useI18n();
  return <Checkbox label={t.list.stock} checked={checked} onChange={(event) => onChange(event.target.checked)} />;
}

export function SortSelect<T extends string>({ value, options, onChange }: { value: T; options: { value: T; label: string }[]; onChange: (value: T) => void }) {
  const { t } = useI18n();
  return <Select label={t.list.sort} value={value} onChange={(event) => onChange(event.target.value as T)} options={options} />;
}

export function ChoiceFilter({ legend, name, options, value, onChange }: { legend: string; name: string; options: { value: string; label: string }[]; value?: string; onChange: (value?: string) => void }) {
  const { t } = useI18n();
  return (
    <FilterGroup legend={legend}>
      <Radio name={name} label={t.list.any} checked={!value} onChange={() => onChange()} />
      {options.map((option) => (
        <Radio key={option.value} name={name} label={option.label} checked={value === option.value} onChange={() => onChange(option.value)} />
      ))}
    </FilterGroup>
  );
}

export function ChipBar({ chips, onClearAll }: { chips: { key: string; label: string; onRemove: () => void }[]; onClearAll: () => void }) {
  const text = useText(browseText).list;
  return (
    <section aria-label={text.active} className="flex flex-wrap items-center gap-2">
      {chips.map((c) => (
        <Chip key={c.key} selected onClick={c.onRemove} onRemove={c.onRemove} removeLabel={text.removeChip(c.label)}>
          {c.label}
        </Chip>
      ))}
      <Button variant="ghost" size="sm" onClick={onClearAll}>
        {text.clearAll}
      </Button>
    </section>
  );
}

/** The filters of a narrow screen. */
export function FilterDrawer({ open, onClose, done, children }: { open: boolean; onClose: () => void; done: string; children: ReactNode }) {
  const { t } = useI18n();
  return (
    <Drawer
      open={open}
      onClose={onClose}
      title={t.list.filters}
      closeLabel={t.common.close}
      side="left"
      footer={
        <Button variant="primary" block onClick={onClose}>
          {done}
        </Button>
      }
    >
      {children}
    </Drawer>
  );
}

/** Under a list: how much of it is drawn and, while there is more, the way to it. */
export function LoadMore({ shown, onMore, busy }: { shown: string; onMore?: () => void; busy?: boolean }) {
  const text = useText(browseText).list;
  return (
    <div className="flex flex-col items-center gap-3">
      <p className="type-small text-muted">{shown}</p>
      {onMore ? (
        <Button variant="secondary" loading={busy} onClick={onMore}>
          {text.showMore}
        </Button>
      ) : null}
    </div>
  );
}

export function DidYouMean({ query, to }: { query: string; to: string }) {
  const text = useText(browseText).search;
  return (
    <p className="type-body">
      {text.didYouMean}{' '}
      <Link to={to} className="focus-ring rounded-sm font-semibold text-accent underline underline-offset-4">
        {query}
      </Link>
      ?
    </p>
  );
}
