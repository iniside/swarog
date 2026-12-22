import { FilterGroup } from '@kovan/ds/components/Browse';
import { Checkbox, Radio } from '@kovan/ds/components/Choice';
import { Select } from '@kovan/ds/components/Field';
import { useI18n, useText } from '../../i18n/core';
import { browseText } from '../../i18n/browse';

/** The price, stock and sort controls. Plain props: they know no catalogue and no currency. */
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
