import { useEffect, useState } from 'react';
import { Link, useParams, useSearchParams } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { QuantityControl } from '@kovan/ds/components/Choice';
import { PriceLines } from '@kovan/ds/components/Configure';
import { Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { useToast } from '@kovan/ds/components/Overlay';
import { HoodMarker } from '@kovan/ds/components/Platform';
import { ImageSlot, StockIndicator } from '@kovan/ds/components/Product';
import { Breadcrumbs } from '@kovan/ds/components/Structure';
import { Viewer3D } from '@kovan/ds/components/Viewer3D';
import { catalog } from '../api/catalog';
import { ApiError } from '../api/error';
import type { Family } from '../api/contract/catalog';
import { Empty, StateView } from '../app/StateView';
import { useStock } from '../features/priceStock';
import { AxisGroups, EngravingPanel } from '../features/configure/Controls';
import type { EngravingFont, EngravingPlace } from '../features/configure/Controls';
import { ENGRAVING_MAX, useConfiguredPrice } from '../features/configure/price';
import { useT, useText } from '../i18n';
import { configureText } from '../i18n/configure';
import { useAsync } from '../lib/useAsync';
import { useCart } from '../state/cart';
import { emit } from '../state/hood';
import { useLists } from '../state/lists';
import { useSettings } from '../state/settings';

type Wood = 'oak' | 'walnut' | 'ash';
type Finish = 'satin' | 'forge';
const asWood = (v?: string): Wood | undefined => (v === 'oak' || v === 'walnut' || v === 'ash' ? v : undefined);
const asFinish = (v?: string): Finish | undefined => (v === 'satin' || v === 'forge' ? v : undefined);

function Builder({ family }: { family: Family }) {
  const { t, pick } = useT();
  const c = useText(configureText);
  const hood = useSettings((s) => s.hood);
  const toast = useToast();
  const cart = useCart();
  const stockAlerts = useLists((s) => s.stockAlerts);
  const toggleStockAlert = useLists((s) => s.toggleStockAlert);
  const [params, setParams] = useSearchParams();
  const preset = family.variants.find((v) => v.product_id === params.get('variant'));
  const first = preset ?? family.variants.find((v) => v.stock > 0) ?? family.variants[0]!;
  const [options, setOptions] = useState(first.options);
  const [engraving, setEngraving] = useState(family.engravable ? (params.get('engrave') ?? '').slice(0, ENGRAVING_MAX) : '');
  const [font, setFont] = useState<EngravingFont>('block');
  const [place, setPlace] = useState<EngravingPlace>('body');
  const [quantity, setQuantity] = useState(1);
  const variant = family.variants.find((v) => family.axes.every((a) => v.options[a.id] === options[a.id])) ?? first;
  const stock = useStock()(variant.stock);
  const price = useConfiguredPrice(family, variant, engraving, quantity);
  const inCart = cart.items.find((i) => i.product_id === variant.product_id)?.quantity ?? 0;
  const available = Math.max(0, variant.stock - inCart);
  const alerted = stockAlerts.includes(variant.product_id);
  const name = pick(family.name);

  useEffect(() => {
    const next = new URLSearchParams();
    if (family.axes.length > 0) next.set('variant', variant.product_id);
    if (engraving) next.set('engrave', engraving);
    if (next.toString() !== params.toString()) setParams(next, { replace: true });
  }, [variant.product_id, engraving, family.axes.length, params, setParams]);

  const add = () => {
    const result = cart.add(variant.product_id, quantity, engraving ? { engraving } : undefined);
    if (!result.ok) {
      toast({ tone: 'warning', title: result.reason === 'source' ? t.product.sourceConflict : t.product.refusal(variant.stock) });
      return;
    }
    emit({
      name: 'store.get_product',
      plain: { en: 'The shop checked stock and price for this exact combination', pl: 'Sklep sprawdził stan i cenę tej dokładnej kombinacji' },
      source: 'shop',
      destination: 'swarog',
      path: ['shop', 'swarog', 'odoo'],
      payload: { product_id: variant.product_id, quantity, engraving: engraving || null, font: engraving ? font : null, placement: engraving ? place : null, unit_price: price.unitGross },
      proposed: false,
    });
    const qty = quantity;
    toast({
      tone: 'success',
      title: t.product.added,
      body: c.addedBody(name, qty, engraving || undefined),
      actionLabel: t.product.undo,
      onAction: () => (inCart > 0 ? cart.setQuantity(variant.product_id, inCart) : cart.remove(variant.product_id)),
    });
    setQuantity(1);
  };

  const summary = [
    ...family.axes.map((a) => {
      const o = a.options.find((x) => x.value === options[a.id]);
      return o ? pick(o.label) : '';
    }),
    engraving ? c.engravingDetail(engraving) : '',
  ]
    .filter(Boolean)
    .join(', ');

  return (
    <div className="flex flex-col gap-8">
      <Breadcrumbs
        label={t.nav.breadcrumbs}
        items={[
          { label: t.nav.home, node: <Link className="focus-ring rounded-sm hover:text-text" to="/">{t.nav.home}</Link> },
          { label: name, node: <Link className="focus-ring rounded-sm hover:text-text" to={`/product/${family.id}`}>{name}</Link> },
          { label: c.crumb },
        ]}
      />
      <div className="grid gap-8 lg:grid-cols-12">
        <div className="flex flex-col gap-3 lg:sticky lg:top-24 lg:col-span-7 lg:self-start">
          <Viewer3D
            shape={family.shape}
            alt={`${name}. ${summary}`}
            model={family.model}
            wood={asWood(options.wood)}
            finish={asFinish(options.finish)}
            engraving={engraving || undefined}
            engravingFont={font}
            engravingPlace={place}
            ratio="square"
            labels={c.viewer}
            className="w-full"
          />
          <p className="type-caption text-muted" aria-live="polite">
            {c.preview} · {summary || name}
          </p>
        </div>
        <div className="flex flex-col gap-6 lg:col-span-5">
          <div className="flex flex-col gap-2">
            <h1 className="type-display-lg">{c.title(name)}</h1>
            <p className="type-body-lg text-muted">{c.intro}</p>
          </div>
          <AxisGroups family={family} options={options} onChange={(axisId, value) => { setOptions({ ...options, [axisId]: value }); setQuantity(1); }} />
          {family.engravable ? <EngravingPanel text={engraving} font={font} place={place} onText={setEngraving} onFont={setFont} onPlace={setPlace} /> : null}
          <PriceLines title={c.priceTitle} lines={price.lines} totalLabel={price.totalLabel} total={price.total} secondary={price.secondary} footnote={price.footnote} />
          <HoodMarker on={hood} label="erp.stock">
            <div className="flex flex-col gap-1" aria-live="polite">
              <span className="type-caption text-muted">{c.stockFor}</span>
              <StockIndicator tone={stock.tone} label={stock.label} />
              <span className="type-caption text-muted">{t.product.stockSource}</span>
            </div>
          </HoodMarker>
          {family.source === 'partner' ? <Banner tone="info" title={t.product.partner} /> : null}
          {variant.stock > 0 ? (
            <div className="flex flex-wrap items-start gap-4">
              <QuantityControl label={t.product.quantity} value={quantity} max={Math.max(1, available)} onChange={setQuantity} refusal={() => t.product.refusal(variant.stock)} decreaseLabel={t.product.less} increaseLabel={t.product.more} />
              <Button size="lg" onClick={add} disabled={available === 0} className="flex-1">
                {t.product.add}
              </Button>
            </div>
          ) : (
            <Banner
              tone="warning"
              title={c.soldOut}
              action={
                <Button variant="secondary" disabled={alerted} onClick={() => toggleStockAlert(variant.product_id)}>
                  {alerted ? c.notified : c.notify}
                </Button>
              }
            >
              {c.soldOutBody}
            </Banner>
          )}
          <Link to={`/product/${family.id}`} className={buttonClass({ variant: 'ghost', size: 'md' })}>
            {c.back}
          </Link>
        </div>
      </div>
    </div>
  );
}

function Nothing({ family }: { family: Family }) {
  const { pick } = useT();
  const c = useText(configureText);
  return (
    <div className="flex flex-col items-center gap-6">
      <h1 className="sr-only">{c.title(pick(family.name))}</h1>
      <ImageSlot shape={family.shape} alt={pick(family.name)} className="w-48" />
      <Empty
        title={c.nothingTitle}
        body={c.nothingBody(pick(family.name))}
        action={
          <Link to={`/product/${family.id}`} className={buttonClass({ variant: 'primary', size: 'lg' })}>
            {c.back}
          </Link>
        }
      />
    </div>
  );
}

function ConfiguratorSkeleton() {
  const { t } = useT();
  return (
    <div role="status" aria-label={t.state.loading} className="grid gap-8 lg:grid-cols-12">
      <Skeleton className="aspect-square w-full lg:col-span-7" />
      <div className="flex flex-col gap-4 lg:col-span-5">
        <Skeleton className="h-12 w-3/4" />
        <Skeleton className="h-6 w-full" />
        <Skeleton className="h-24 w-full" />
        <Skeleton className="h-24 w-full" />
        <Skeleton className="h-40 w-full" />
        <Skeleton className="h-12 w-full" />
      </div>
    </div>
  );
}

export function Configurator() {
  const { id = '' } = useParams();
  const c = useText(configureText);
  const state = useAsync(() => catalog.family(id), [id]);
  if (state.status === 'error' && state.error instanceof ApiError && state.error.kind === 'NotFound') {
    return (
      <Empty
        title={c.notFoundTitle}
        body={c.notFoundBody}
        action={
          <Link to="/products" className={buttonClass({ variant: 'primary', size: 'lg' })}>
            {c.toCatalogue}
          </Link>
        }
      />
    );
  }
  return (
    <StateView state={state} reload={state.reload} skeleton={<ConfiguratorSkeleton />}>
      {(family) => (family.axes.length === 0 && !family.engravable ? <Nothing key={family.id} family={family} /> : <Builder key={family.id} family={family} />)}
    </StateView>
  );
}
