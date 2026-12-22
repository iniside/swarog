import { useSearchParams } from 'react-router';
import { Button } from '@kovan/ds/components/Button';
import { FilterGroup } from '@kovan/ds/components/Browse';
import { Price } from '@kovan/ds/components/Product';
import { Empty, GridSkeleton, StateView } from '../app/StateView';
import { PriceFilter, SortSelect, StockFilter } from '../features/browse/PlainFilters';
import { ShopCard } from '../features/ShopCard';
import { useI18n, useText } from '../i18n/core';
import { percentOff } from '../lib/reduction';
import { useAsync } from '../lib/useAsync';
import { listFamilies } from './catalog';
import type { LiveCard } from './catalog';
import { localized, preferred } from './family';
import { priceSteps, refine, singleCurrency, summary } from './refine';
import type { LiveSort } from './refine';
import { liveText } from './text';

function Catalogue({ families }: { families: LiveCard[] }) {
  const { t, lang, moneyIn } = useI18n();
  const x = useText(liveText);
  const [params, setParams] = useSearchParams();
  const rawSort = params.get('sort');
  const sort: LiveSort = rawSort === 'price_asc' || rawSort === 'price_desc' ? rawSort : 'default';
  const max = Number(params.get('max')) > 0 ? Number(params.get('max')) : undefined;
  const stock = params.get('stock') === '1';
  const set = (name: string, value?: string) => {
    const next = new URLSearchParams(params);
    if (value) next.set(name, value);
    else next.delete(name);
    setParams(next, { replace: true });
  };

  if (families.length === 0) return <Empty illustration="empty-list" title={x.nothingTitle} body={x.nothingBody} />;

  const filters = params.size > 0 ? `?${params}` : '';
  const currency = singleCurrency(families);
  const steps = currency ? priceSteps(families) : [];
  const list = refine(families, { max, stock, sort }).map((listed) => {
    // A card with prices in two currencies announces no reduction: there is one place for it.
    const only = listed.prices.length === 1 ? listed.prices[0]! : undefined;
    const off = only && percentOff(only.price, only.lowestPrice);
    const reduction = off === undefined ? undefined : { lowest: moneyIn(only!.lowestPrice!, only!.currency), label: t.product.lowestBefore, current: t.product.priceNow };
    return { ...listed, off, reduction };
  });
  return (
    <div className="grid gap-8 lg:grid-cols-4">
      <form aria-label={t.list.filters} className="flex flex-col gap-4 lg:col-span-1" onSubmit={(event) => event.preventDefault()}>
        {currency && (steps.length > 0 || max) ? (
          <PriceFilter steps={steps} value={max} format={(minor) => moneyIn(minor, currency)} onChange={(next) => set('max', next === undefined ? undefined : String(next))} />
        ) : null}
        <FilterGroup legend={t.list.filters} className="border-b-0">
          <StockFilter checked={stock} onChange={(checked) => set('stock', checked ? '1' : undefined)} />
        </FilterGroup>
      </form>
      <div className="flex min-w-0 flex-col gap-4 lg:col-span-3">
        <div className="flex flex-wrap items-end justify-between gap-4">
          <p role="status" aria-live="polite" className="type-small text-muted">
            {t.list.results(list.length)}
          </p>
          <SortSelect<LiveSort>
            value={sort}
            onChange={(next) => set('sort', next === 'default' ? undefined : next)}
            options={[
              { value: 'default', label: x.defaultOrder },
              { value: 'price_asc', label: t.list.priceAsc },
              { value: 'price_desc', label: t.list.priceDesc },
            ]}
          />
        </div>
        {list.length === 0 ? (
          <Empty
            title={t.list.emptyTitle}
            body={t.list.emptyBody}
            action={
              <Button variant="primary" onClick={() => setParams({}, { replace: true })}>
                {t.list.clear}
              </Button>
            }
          />
        ) : (
          <ul className="grid grid-cols-2 gap-4 xl:grid-cols-3">
            {list.map(({ card, prices, matching, off, reduction }) => (
              <li key={card.id} className="grid grid-cols-1">
                <ShopCard
                  to={`/product/${encodeURIComponent(preferred(matching)!.id)}${filters}`}
                  name={localized(card.names, lang, card.name)}
                  subtitle={summary(localized(card.tagline, lang))}
                  badge={off ? `−${off}%` : localized(card.badge, lang) || undefined}
                  shape="neutral"
                  image={card.image && { src: card.image.path, alt: localized(card.image.alt, lang, localized(card.names, lang, card.name)) }}
                  price={
                    <Price
                      amount={prices.map(({ price, currency: code, from }) => (from ? `${t.product.from} ${moneyIn(price, code)}` : moneyIn(price, code))).join(' / ')}
                      reduction={reduction}
                    />
                  }
                  stock={card.variants.reduce((sum, v) => sum + Math.max(0, v.available), 0)}
                />
              </li>
            ))}
          </ul>
        )}
      </div>
    </div>
  );
}

export function Listing() {
  const { t } = useI18n();
  const state = useAsync(listFamilies, []);
  return (
    <div className="flex flex-col gap-6">
      <h1 className="type-display-xl">{t.nav.all}</h1>
      <StateView state={state} reload={state.reload} skeleton={<GridSkeleton count={6} />}>
        {(families) => <Catalogue families={families} />}
      </StateView>
    </div>
  );
}
