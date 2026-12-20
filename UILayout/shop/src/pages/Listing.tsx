import { useState } from 'react';
import { Link } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Segmented } from '@kovan/ds/components/Choice';
import { Chip } from '@kovan/ds/components/Feedback';
import { Select } from '@kovan/ds/components/Field';
import { Drawer } from '@kovan/ds/components/Overlay';
import { Breadcrumbs } from '@kovan/ds/components/Structure';
import { Icon } from '@kovan/ds/icons';
import { catalog } from '../api/catalog';
import type { CatalogQuery, Family } from '../api/contract/catalog';
import { categories } from '../api/mock/seed/catalog';
import { Empty, GridSkeleton, StateView } from '../app/StateView';
import { ActiveFilters, FilterPanel, useListingParams } from '../features/browse/Filters';
import type { FilterValues, ListingSort } from '../features/browse/Filters';
import { FamilyCard } from '../features/FamilyCard';
import { useT, useText } from '../i18n';
import { browseText } from '../i18n/browse';
import { useAsync } from '../lib/useAsync';
import { useLists } from '../state/lists';

const refine = (list: Family[], values: FilterValues) => list.filter((f) => (!values.engr || f.engravable) && (!values.rating || f.rating >= values.rating));

export function Listing() {
  const { t, pick, lang, b2b } = useT();
  const text = useText(browseText).list;
  const filters = useListingParams();
  const { intent, values, set, showMore, clearAll, explicit } = filters;
  const view = useLists((s) => s.view);
  const setView = useLists((s) => s.setView);
  const [drawer, setDrawer] = useState(false);
  const query: CatalogQuery = {
    category: values.category,
    text: intent.rest || undefined,
    max_price: values.max,
    in_stock: values.stock,
    wood: values.wood,
    sort: values.sort,
  };
  const state = useAsync(() => catalog.families(query), [JSON.stringify(query)]);
  const results = state.status === 'ready' ? refine(state.data, values) : undefined;
  const category = categories.find((c) => c.id === values.category);
  const title = category ? pick(category.name) : t.nav.all;
  const layout = view === 'list' ? 'row' : 'card';

  return (
    <div className="flex flex-col gap-6">
      <Breadcrumbs
        label={t.nav.breadcrumbs}
        items={[
          { label: t.nav.home, node: <Link className="focus-ring rounded-sm hover:text-text" to="/">{t.nav.home}</Link> },
          ...(category ? [{ label: t.nav.all, node: <Link className="focus-ring rounded-sm hover:text-text" to="/products">{t.nav.all}</Link> }] : []),
          { label: title },
        ]}
      />
      <div className="flex flex-col gap-2">
        <h1 className="type-display-xl">{title}</h1>
        {category ? <p className="max-w-prose type-body-lg text-muted">{pick(category.blurb)}</p> : null}
      </div>
      {intent.understood.length > 0 ? (
        <div className="flex flex-wrap items-center gap-2 rounded-skin border-skin border-accent bg-surface p-3">
          <span className="type-small text-muted">{t.list.understood}:</span>
          {intent.understood.map((part) => (
            <Chip key={part.en} selected>
              {part[lang]}
            </Chip>
          ))}
          <Button variant="ghost" size="sm" onClick={() => set('q')}>
            {t.product.undo}
          </Button>
        </div>
      ) : null}
      {b2b ? (
        <p className="flex items-center gap-2 rounded-skin border-skin border-line bg-surface p-3 type-small text-muted">
          <Icon name="company" size="sm" />
          {text.netNote}
        </p>
      ) : null}
      <div className="grid gap-8 lg:grid-cols-4">
        <aside className="hidden lg:col-span-1 lg:block">
          <FilterPanel filters={filters} />
        </aside>
        <div className="flex min-w-0 flex-col gap-4 lg:col-span-3">
          <div className="flex flex-wrap items-end justify-between gap-4">
            <div className="flex flex-wrap items-center gap-3">
              <Button variant="secondary" className="lg:hidden" iconStart={<Icon name="filter" size="sm" />} onClick={() => setDrawer(true)}>
                {text.filtersButton(explicit)}
              </Button>
              <p role="status" aria-live="polite" className="type-small text-muted">
                {results ? t.list.results(results.length) : '\u00a0'}
              </p>
            </div>
            <div className="flex flex-wrap items-end gap-3">
              <Segmented
                label={text.view}
                size="sm"
                value={view}
                onChange={setView}
                options={[
                  { value: 'grid', label: <span className="flex items-center gap-1"><Icon name="grid" size="sm" />{text.grid}</span> },
                  { value: 'list', label: <span className="flex items-center gap-1"><Icon name="list" size="sm" />{text.list}</span> },
                ]}
              />
              <Select
                label={t.list.sort}
                value={values.sort}
                onChange={(event) => set('sort', event.target.value === 'featured' ? undefined : (event.target.value as ListingSort))}
                options={[
                  { value: 'featured', label: t.list.featured },
                  { value: 'price_asc', label: t.list.priceAsc },
                  { value: 'price_desc', label: t.list.priceDesc },
                  { value: 'rating', label: t.list.rating },
                ]}
              />
            </div>
          </div>
          <ActiveFilters filters={filters} />
          <StateView state={state} reload={state.reload} skeleton={<GridSkeleton count={6} />}>
            {() => {
              const list = results ?? [];
              if (list.length === 0) {
                return (
                  <Empty
                    title={t.list.emptyTitle}
                    body={t.list.emptyBody}
                    action={
                      <div className="flex flex-col items-center gap-4">
                        <div className="flex flex-wrap justify-center gap-3">
                          <Button variant="primary" onClick={clearAll}>
                            {t.list.clear}
                          </Button>
                          <Link to="/products" className={buttonClass({ variant: 'secondary' })}>
                            {text.emptyAction}
                          </Link>
                        </div>
                        <nav aria-label={t.home.categories} className="flex flex-wrap justify-center gap-2">
                          {categories.map((c) => (
                            <Link key={c.id} to={`/products?category=${c.id}`} className="focus-ring inline-flex min-h-11 items-center rounded-pill border-skin border-line px-4 type-small hover:border-text">
                              {pick(c.name)}
                            </Link>
                          ))}
                        </nav>
                      </div>
                    }
                  />
                );
              }
              const visible = list.slice(0, values.show);
              return (
                <div className="flex flex-col gap-6">
                  {layout === 'row' ? (
                    <ul className="flex flex-col gap-3">
                      {visible.map((f) => (
                        <li key={f.id}>
                          <FamilyCard family={f} layout="row" quick />
                        </li>
                      ))}
                    </ul>
                  ) : (
                    <ul className="grid grid-cols-2 gap-4 xl:grid-cols-3">
                      {visible.map((f) => (
                        <li key={f.id} className="flex">
                          <FamilyCard family={f} layout="card" quick />
                        </li>
                      ))}
                    </ul>
                  )}
                  <div className="flex flex-col items-center gap-3">
                    <p className="type-small text-muted">{text.shown(visible.length, list.length)}</p>
                    {visible.length < list.length ? (
                      <Button variant="secondary" onClick={showMore}>
                        {text.showMore}
                      </Button>
                    ) : null}
                  </div>
                </div>
              );
            }}
          </StateView>
        </div>
      </div>
      <Drawer
        open={drawer}
        onClose={() => setDrawer(false)}
        title={t.list.filters}
        closeLabel={t.common.close}
        side="left"
        footer={
          <Button variant="primary" block onClick={() => setDrawer(false)}>
            {results ? text.showResults(results.length) : t.list.filters}
          </Button>
        }
      >
        <FilterPanel filters={filters} />
        <div className="pt-4">
          <ActiveFilters filters={filters} />
        </div>
      </Drawer>
    </div>
  );
}
