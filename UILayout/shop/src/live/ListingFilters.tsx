/** The filter panel and chips of the live listing, over the counts the server answered. */
import { useEffect, useId, useState } from 'react';
import type { FormEvent } from 'react';
import { FilterGroup } from '@kovan/ds/components/Browse';
import { Button } from '@kovan/ds/components/Button';
import { Checkbox } from '@kovan/ds/components/Choice';
import { Input, Select } from '@kovan/ds/components/Field';
import { ChipBar, ChoiceFilter } from '../features/browse/PlainFilters';
import { useI18n, useText } from '../i18n/core';
import { browseText } from '../i18n/browse';
import type { Facets } from './catalog';
import { localized } from './family';
import { amountText, parseAmount, unfiltered } from './question';
import type { Question } from './question';
import { liveText } from './text';

interface Props {
  question: Question;
  facets?: Facets;
  onChange: (next: Question) => void;
}

export const categoryValue = (c: { source: string; reference: string }) => `${c.source}/${c.reference}`;

/** The chosen entries stay in their lists with no count, so they can be taken back. */
export function useGroups({ question, facets }: Pick<Props, 'question' | 'facets'>) {
  const { lang } = useI18n();
  const categories = (facets?.categories ?? []).map((c) => ({ value: categoryValue(c), source: c.source, reference: c.reference, name: localized(c.name, lang, c.reference), families: c.families }));
  const chosen = question.category;
  if (chosen && !categories.some((c) => c.value === categoryValue(chosen))) categories.push({ value: categoryValue(chosen), ...chosen, name: chosen.reference, families: 0 });
  const axes = (facets?.axes ?? []).map((a) => ({ axis: a.axis, label: localized(a.label, lang, a.axis), values: a.values.map((v) => ({ value: v.value, name: localized(v.label, lang, v.value), families: v.families })) }));
  for (const { axis, value } of question.axes) {
    let group = axes.find((a) => a.axis === axis);
    if (!group) axes.push((group = { axis, label: axis, values: [] }));
    if (!group.values.some((v) => v.value === value)) group.values.push({ value, name: value, families: 0 });
  }
  const stars = (facets?.stars ?? []).map((s) => ({ stars: s.stars, families: s.families }));
  if (question.stars && !stars.some((s) => s.stars === question.stars)) stars.push({ stars: question.stars, families: 0 });
  stars.sort((a, b) => b.stars - a.stars);
  return { categories, axes, stars };
}

function PriceRange({ question, facets, onChange }: Props) {
  const { lang, moneyIn } = useI18n();
  const x = useText(liveText);
  const separator = lang === 'pl' ? ',' : '.';
  const currencies = [...new Set([...(facets?.prices.map((p) => p.currency) ?? []), ...(question.currency ? [question.currency] : [])])].sort();
  const [picked, setPicked] = useState(question.currency);
  const currency = picked !== undefined && currencies.includes(picked) ? picked : currencies[0];
  const written = (minor?: number) => (minor === undefined || !question.currency ? '' : amountText(minor, question.currency, separator));
  const [min, setMin] = useState(written(question.min));
  const [max, setMax] = useState(written(question.max));
  const [error, setError] = useState<'min' | 'max' | 'range'>();
  useEffect(() => {
    setPicked(question.currency);
    setMin(written(question.min));
    setMax(written(question.max));
    setError(undefined);
  }, [question.currency, question.min, question.max, separator]);
  if (currency === undefined) return null;

  const bounds = facets?.prices.find((p) => p.currency === currency);
  const submit = (event: FormEvent) => {
    event.preventDefault();
    const low = parseAmount(min, currency);
    const high = parseAmount(max, currency);
    if (low === null) return setError('min');
    if (high === null) return setError('max');
    if (low !== undefined && high !== undefined && low > high) return setError('range');
    setError(undefined);
    const priced = low !== undefined || high !== undefined;
    onChange({ ...question, currency: priced ? currency : undefined, min: low, max: high });
  };
  const hint = (minor?: number) => (minor === undefined ? undefined : amountText(minor, currency, separator));
  return (
    <FilterGroup legend={currencies.length > 1 ? x.price : x.priceIn(currency)}>
      <form noValidate onSubmit={submit} className="flex flex-col gap-2">
        {currencies.length > 1 ? <Select label={x.currency} value={currency} onChange={(event) => setPicked(event.target.value)} options={currencies.map((code) => ({ value: code, label: code }))} /> : null}
        <div className="grid grid-cols-2 gap-2">
          <Input label={x.priceMin} inputMode="decimal" autoComplete="off" value={min} placeholder={hint(bounds?.min)} error={error === 'min' ? x.badAmount : error === 'range' ? x.badRange : undefined} onChange={(event) => setMin(event.target.value)} />
          <Input label={x.priceMax} inputMode="decimal" autoComplete="off" value={max} placeholder={hint(bounds?.max)} error={error === 'max' ? x.badAmount : undefined} onChange={(event) => setMax(event.target.value)} />
        </div>
        <Button type="submit" variant="secondary" size="sm">
          {x.priceApply}
        </Button>
        {bounds ? <p className="type-caption text-muted">{x.priceBetween(moneyIn(bounds.min, currency), moneyIn(bounds.max, currency))}</p> : null}
      </form>
    </FilterGroup>
  );
}

export function FilterPanel(props: Props) {
  const { question, facets, onChange } = props;
  const { t } = useI18n();
  const text = useText(browseText).list;
  const { categories, axes, stars } = useGroups(props);
  // The panel is drawn twice, beside the list and in the drawer: each has radio groups of its own.
  const name = useId();
  const counted = (label: string, families: number) => `${label} (${families})`;
  return (
    <div role="group" aria-label={t.list.filters} className="flex flex-col gap-4">
      {categories.length > 0 ? (
        <ChoiceFilter
          legend={t.list.category}
          name={`${name}-category`}
          value={question.category && categoryValue(question.category)}
          options={categories.map((c) => ({ value: c.value, label: counted(c.name, c.families) }))}
          onChange={(value) => {
            const found = categories.find((c) => c.value === value);
            onChange({ ...question, category: found && { source: found.source, reference: found.reference } });
          }}
        />
      ) : null}
      <PriceRange {...props} />
      {axes.map((group) => (
        <ChoiceFilter
          key={group.axis}
          legend={group.label}
          name={`${name}-${group.axis}`}
          value={question.axes.find((a) => a.axis === group.axis)?.value}
          options={group.values.map((v) => ({ value: v.value, label: counted(v.name, v.families) }))}
          onChange={(value) => {
            const others = question.axes.filter((a) => a.axis !== group.axis);
            onChange({ ...question, axes: value === undefined ? others : [...others, { axis: group.axis, value }] });
          }}
        />
      ))}
      {stars.length > 0 ? (
        <ChoiceFilter
          legend={text.rating}
          name={`${name}-stars`}
          value={question.stars ? String(question.stars) : undefined}
          options={stars.map((s) => ({ value: String(s.stars), label: counted(text.ratingAtLeast(String(s.stars)), s.families) }))}
          onChange={(value) => onChange({ ...question, stars: value === undefined ? undefined : Number(value) })}
        />
      ) : null}
      <FilterGroup legend={t.list.filters} className="border-b-0">
        <Checkbox label={facets ? counted(t.list.stock, facets.inStock) : t.list.stock} checked={question.stock} onChange={(event) => onChange({ ...question, stock: event.target.checked })} />
      </FilterGroup>
    </div>
  );
}

export function ActiveFilters(props: Props) {
  const { question, onChange } = props;
  const { t, moneyIn } = useI18n();
  const x = useText(liveText);
  const text = useText(browseText).list;
  const { categories, axes } = useGroups(props);
  const chips: { key: string; label: string; next: Question }[] = [];
  if (question.category) {
    const value = categoryValue(question.category);
    chips.push({ key: 'category', label: categories.find((c) => c.value === value)!.name, next: { ...question, category: undefined } });
  }
  const { currency, min, max } = question;
  if (currency) {
    const low = min === undefined ? undefined : moneyIn(min, currency);
    const high = max === undefined ? undefined : moneyIn(max, currency);
    const label = low && high ? x.priceBetween(low, high) : low ? x.priceFrom(low) : high ? text.priceUpTo(high) : currency;
    chips.push({ key: 'price', label, next: { ...question, currency: undefined, min: undefined, max: undefined } });
  }
  for (const { axis, value } of question.axes) {
    const group = axes.find((a) => a.axis === axis)!;
    const label = `${group.label}: ${group.values.find((v) => v.value === value)!.name}`;
    chips.push({ key: `a.${axis}`, label, next: { ...question, axes: question.axes.filter((a) => a.axis !== axis) } });
  }
  if (question.stock) chips.push({ key: 'stock', label: t.list.stock, next: { ...question, stock: false } });
  if (question.stars) chips.push({ key: 'stars', label: `${text.rating}: ${text.ratingAtLeast(String(question.stars))}`, next: { ...question, stars: undefined } });
  if (chips.length === 0) return null;
  return <ChipBar chips={chips.map(({ key, label, next }) => ({ key, label, onRemove: () => onChange(next) }))} onClearAll={() => onChange(unfiltered(question))} />;
}
