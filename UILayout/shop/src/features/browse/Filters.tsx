import { useSearchParams } from 'react-router';
import { Button } from '@kovan/ds/components/Button';
import { Checkbox, Radio } from '@kovan/ds/components/Choice';
import { Chip } from '@kovan/ds/components/Feedback';
import { FilterGroup } from '@kovan/ds/components/Browse';
import type { AxisOption, CatalogQuery, CategoryId } from '../../api/contract/catalog';
import { categories, families } from '../../api/mock/seed/catalog';
import { useT, useText } from '../../i18n';
import { browseText } from '../../i18n/browse';
import { parseIntent } from '../intent';
import type { Intent } from '../intent';

export type ListingSort = NonNullable<CatalogQuery['sort']>;

export const PAGE_SIZE = 8;
export const PRICE_STEPS = [15000, 30000, 50000, 80000];
export const RATING_STEPS = [4.5, 4];

export const woodOptions: AxisOption[] = (() => {
  const seen = new Map<string, AxisOption>();
  for (const family of families) {
    for (const axis of family.axes) {
      if (axis.id !== 'wood') continue;
      for (const option of axis.options) if (!seen.has(option.value)) seen.set(option.value, option);
    }
  }
  return [...seen.values()];
})();

export interface FilterValues {
  category?: CategoryId;
  max?: number;
  stock: boolean;
  wood?: string;
  engr: boolean;
  rating?: number;
  sort: ListingSort;
  show: number;
}

export type FilterKey = 'category' | 'max' | 'stock' | 'wood' | 'engr' | 'rating' | 'sort' | 'q';

const sorts: ListingSort[] = ['featured', 'price_asc', 'price_desc', 'rating'];
const isCategory = (v: string | null): v is CategoryId => categories.some((c) => c.id === v);
const positive = (v: string | null) => {
  const n = Number(v);
  return v && Number.isFinite(n) && n > 0 ? n : undefined;
};

export function useListingParams() {
  const [params, setParams] = useSearchParams();
  const q = params.get('q') ?? '';
  const intent: Intent = parseIntent(q);
  const rawCategory = params.get('category');
  const rawSort = params.get('sort') as ListingSort | null;
  const values: FilterValues = {
    category: isCategory(rawCategory) ? rawCategory : intent.category,
    max: positive(params.get('max')) ?? intent.max_price,
    stock: params.get('stock') === '1',
    wood: params.get('wood') ?? undefined,
    engr: params.get('engr') === '1',
    rating: positive(params.get('rating')),
    sort: rawSort && sorts.includes(rawSort) ? rawSort : 'featured',
    show: Math.max(PAGE_SIZE, Math.floor(positive(params.get('show')) ?? PAGE_SIZE)),
  };
  const set = (name: FilterKey, value?: string) => {
    const next = new URLSearchParams(params);
    if (value) next.set(name, value);
    else next.delete(name);
    next.delete('show');
    setParams(next, { replace: true });
  };
  const showMore = () => {
    const next = new URLSearchParams(params);
    next.set('show', String(values.show + PAGE_SIZE));
    setParams(next, { replace: true });
  };
  const clearAll = () => {
    const next = new URLSearchParams();
    if (values.sort !== 'featured') next.set('sort', values.sort);
    setParams(next, { replace: true });
  };
  const explicit = ['category', 'max', 'stock', 'wood', 'engr', 'rating'].filter((k) => params.has(k)).length;
  const has = (name: FilterKey) => params.has(name);
  return { q, intent, values, set, showMore, clearAll, explicit, has };
}

export type ListingParams = ReturnType<typeof useListingParams>;

function useLabels() {
  const { t, pick, money, lang } = useT();
  const text = useText(browseText).list;
  const rating = (r: number) => text.ratingAtLeast(r.toLocaleString(lang === 'pl' ? 'pl-PL' : 'en-GB'));
  const wood = (value: string) => {
    const option = woodOptions.find((o) => o.value === value);
    return option ? pick(option.label) : value;
  };
  const category = (id: CategoryId) => {
    const c = categories.find((x) => x.id === id);
    return c ? pick(c.name) : id;
  };
  return { t, text, money, rating, wood, category };
}

export function FilterPanel({ filters }: { filters: ListingParams }) {
  const { values, set } = filters;
  const { t, text, money, rating, wood, category } = useLabels();
  return (
    <form aria-label={t.list.filters} className="flex flex-col gap-4" onSubmit={(event) => event.preventDefault()}>
      <FilterGroup legend={t.list.category}>
        <Radio name="f-category" label={t.list.any} checked={!values.category} onChange={() => set('category')} />
        {categories.map((c) => (
          <Radio key={c.id} name="f-category" label={category(c.id)} checked={values.category === c.id} onChange={() => set('category', c.id)} />
        ))}
      </FilterGroup>
      <FilterGroup legend={t.list.price}>
        <Radio name="f-max" label={t.list.any} checked={!values.max} onChange={() => set('max')} />
        {PRICE_STEPS.map((p) => (
          <Radio key={p} name="f-max" label={text.priceUpTo(money(p))} checked={values.max === p} onChange={() => set('max', String(p))} />
        ))}
      </FilterGroup>
      <FilterGroup legend={t.list.wood}>
        <Radio name="f-wood" label={t.list.any} checked={!values.wood} onChange={() => set('wood')} />
        {woodOptions.map((o) => (
          <Radio key={o.value} name="f-wood" label={wood(o.value)} checked={values.wood === o.value} onChange={() => set('wood', o.value)} />
        ))}
      </FilterGroup>
      <FilterGroup legend={text.rating}>
        <Radio name="f-rating" label={t.list.any} checked={!values.rating} onChange={() => set('rating')} />
        {RATING_STEPS.map((r) => (
          <Radio key={r} name="f-rating" label={rating(r)} checked={values.rating === r} onChange={() => set('rating', String(r))} />
        ))}
      </FilterGroup>
      <FilterGroup legend={t.list.filters} className="border-b-0">
        <Checkbox label={t.list.stock} checked={values.stock} onChange={(event) => set('stock', event.target.checked ? '1' : undefined)} />
        <Checkbox label={text.engravable} checked={values.engr} onChange={(event) => set('engr', event.target.checked ? '1' : undefined)} />
      </FilterGroup>
    </form>
  );
}

export function ActiveFilters({ filters }: { filters: ListingParams }) {
  const { values, set, clearAll, explicit, has } = filters;
  const { t, text, money, rating, wood, category } = useLabels();
  if (explicit === 0) return null;
  const chips: { key: FilterKey; label: string; on: boolean }[] = [
    { key: 'category', label: values.category ? category(values.category) : '', on: has('category') && Boolean(values.category) },
    { key: 'max', label: values.max ? text.priceUpTo(money(values.max)) : '', on: has('max') && Boolean(values.max) },
    { key: 'wood', label: values.wood ? wood(values.wood) : '', on: Boolean(values.wood) },
    { key: 'rating', label: values.rating ? rating(values.rating) : '', on: Boolean(values.rating) },
    { key: 'stock', label: t.list.stock, on: values.stock },
    { key: 'engr', label: text.engravable, on: values.engr },
  ];
  const shown = chips.filter((c) => c.on);
  return (
    <section aria-label={text.active} className="flex flex-wrap items-center gap-2">
      {shown.map((c) => (
        <Chip key={c.key} selected onClick={() => set(c.key)} onRemove={() => set(c.key)} removeLabel={text.removeChip(c.label)}>
          {c.label}
        </Chip>
      ))}
      <Button variant="ghost" size="sm" onClick={clearAll}>
        {text.clearAll}
      </Button>
    </section>
  );
}
