import { useEffect, useState } from 'react';
import { Link, useParams, useSearchParams } from 'react-router';
import { Skeleton } from '@kovan/ds/components/Feedback';
import { Breadcrumbs } from '@kovan/ds/components/Structure';
import { catalog } from '../api/catalog';
import type { Family } from '../api/contract/catalog';
import { ApiError } from '../api/mock/control';
import { categories } from '../api/mock/seed/catalog';
import { NotFound, StateView } from '../app/StateView';
import { AskAgent } from '../features/agent/slots';
import type { Cite } from '../features/agent/slots';
import { BuyBox } from '../features/product/BuyBox';
import { ProductExtras } from '../features/product/Extras';
import { Gallery } from '../features/product/Gallery';
import { ProductSections } from '../features/product/Sections';
import { useT } from '../i18n';
import { useAsync } from '../lib/useAsync';
import { useLists } from '../state/lists';

function Detail({ family }: { family: Family }) {
  const { t, pick } = useT();
  const [params, setParams] = useSearchParams();
  const linked = family.variants.find((v) => v.product_id === params.get('variant'));
  const first = linked ?? family.variants.find((v) => v.stock > 0) ?? family.variants[0]!;
  const [options, setOptions] = useState(first.options);
  const [engraving, setEngraving] = useState('');
  const [cite, setCite] = useState<Cite | null>(null);
  const variant = family.variants.find((v) => family.axes.every((a) => v.options[a.id] === options[a.id])) ?? first;
  const category = categories.find((c) => c.id === family.category);
  const threeD = params.get('view') === '3d';

  useEffect(() => {
    useLists.getState().seen(family.id);
  }, [family.id]);

  const update = (key: string, value: string | null) =>
    setParams(
      (current) => {
        const next = new URLSearchParams(current);
        if (value === null) next.delete(key);
        else next.set(key, value);
        return next;
      },
      { replace: true, preventScrollReset: true },
    );

  const choose = (next: Record<string, string>) => {
    setOptions(next);
    const match = family.variants.find((v) => family.axes.every((a) => v.options[a.id] === next[a.id]));
    if (match) update('variant', match.product_id);
  };

  return (
    <div className="flex flex-col gap-12">
      <div className="flex flex-col gap-6">
        <Breadcrumbs
          label={t.nav.breadcrumbs}
          items={[
            { label: t.nav.home, node: <Link className="focus-ring rounded-sm hover:text-text" to="/">{t.nav.home}</Link> },
            ...(category ? [{ label: pick(category.name), node: <Link className="focus-ring rounded-sm hover:text-text" to={`/products?category=${category.id}`}>{pick(category.name)}</Link> }] : []),
            { label: pick(family.name) },
          ]}
        />
        <div className="grid gap-8 lg:grid-cols-2 lg:gap-12">
          <Gallery family={family} options={options} engraving={engraving} threeD={threeD} onThreeD={(on) => update('view', on ? '3d' : null)} />
          <BuyBox family={family} variant={variant} options={options} onOptions={choose} engraving={engraving} onEngraving={setEngraving} />
        </div>
      </div>
      <AskAgent family={family} onCite={setCite} />
      <ProductSections family={family} cite={cite} onCite={setCite} />
      <ProductExtras family={family} />
    </div>
  );
}

function ProductSkeleton() {
  const { t } = useT();
  return (
    <div role="status" aria-label={t.state.loading} className="flex flex-col gap-6">
      <Skeleton className="h-5 w-64 max-w-full" />
      <div className="grid gap-8 lg:grid-cols-2 lg:gap-12">
        <div className="flex flex-col gap-3">
          <Skeleton className="aspect-square w-full" />
          <div className="grid grid-cols-5 gap-2">
            {Array.from({ length: 5 }, (_, i) => (
              <Skeleton key={i} className="aspect-square w-full" />
            ))}
          </div>
        </div>
        <div className="flex flex-col gap-4">
          <Skeleton className="h-6 w-24" />
          <Skeleton className="h-14 w-3/4" />
          <Skeleton className="h-6 w-1/2" />
          <Skeleton className="h-12 w-1/3" />
          <Skeleton className="h-20 w-full" />
          <Skeleton className="h-12 w-full" />
          <Skeleton className="h-12 w-full" />
        </div>
      </div>
    </div>
  );
}

export function Product() {
  const { id = '' } = useParams();
  const state = useAsync(() => catalog.family(id), [id]);
  if (state.status === 'error' && state.error instanceof ApiError && state.error.kind === 'NotFound') return <NotFound />;
  return (
    <StateView state={state} reload={state.reload} skeleton={<ProductSkeleton />}>
      {(family) => <Detail key={family.id} family={family} />}
    </StateView>
  );
}
