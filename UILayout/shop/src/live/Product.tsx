import { useEffect } from 'react';
import { Link, useLocation, useParams } from 'react-router';
import { buttonClass } from '@kovan/ds/components/Button';
import { Skeleton } from '@kovan/ds/components/Feedback';
import { ImageSlot, Price, StockIndicator } from '@kovan/ds/components/Product';
import { Icon } from '@kovan/ds/icons';
import { ApiError } from '../api/error';
import { Empty, StateView } from '../app/StateView';
import { useStock } from '../features/stock';
import { useI18n, useText } from '../i18n/core';
import { useAsync } from '../lib/useAsync';
import { getProduct, onSale } from './catalog';
import type { LiveProduct } from './catalog';
import { liveText } from './text';

function Details({ product }: { product: LiveProduct }) {
  const { moneyIn } = useI18n();
  const x = useText(liveText);
  const stock = useStock()(product.available);
  useEffect(() => {
    const before = document.title;
    document.title = `${product.title} · ${before}`;
    return () => {
      document.title = before;
    };
  }, [product.title]);
  const level = onSale(product, Date.now()) ? stock : { tone: 'neutral' as const, label: x.notOnSale };
  return (
    <article className="grid grid-cols-1 gap-8 md:grid-cols-2">
      <ImageSlot shape="neutral" alt={product.title} />
      <div className="flex min-w-0 flex-col gap-4 wrap-break-word">
        <h1 className="type-display-lg">{product.title}</h1>
        <Price size="lg" amount={moneyIn(product.price, product.currency)} />
        <StockIndicator tone={level.tone} label={level.label} />
        <p className="max-w-prose whitespace-pre-line type-body-lg text-muted">{product.description}</p>
      </div>
    </article>
  );
}

function ProductPage({ id }: { id: string }) {
  const { t } = useI18n();
  const x = useText(liveText);
  // The listing's filters ride along in the address, so the way back keeps them.
  const { search } = useLocation();
  const listing = { pathname: '/products', search };
  const state = useAsync(() => getProduct(id), [id]);
  const unknown = state.status === 'error' && state.error instanceof ApiError && state.error.kind === 'NotFound';
  return (
    <div className="flex flex-col gap-6">
      <Link to={listing} className="focus-ring inline-flex min-h-11 w-fit items-center gap-2 rounded-sm type-small font-semibold hover:text-accent">
        <Icon name="chevronLeft" size="sm" />
        {t.nav.all}
      </Link>
      {unknown ? (
        <Empty
          illustration="no-results"
          title={x.noProductTitle}
          body={x.noProductBody}
          action={
            <Link to={listing} className={buttonClass({ variant: 'primary', size: 'md' })}>
              {t.nav.all}
            </Link>
          }
        />
      ) : (
        <StateView state={state} reload={state.reload} skeleton={<Skeleton className="h-96 w-full" />}>
          {(product) => <Details product={product} />}
        </StateView>
      )}
    </div>
  );
}

export function Product() {
  const { id = '' } = useParams();
  // One page per id: what was loaded for one product is never drawn for the next.
  return <ProductPage key={id} id={id} />;
}
