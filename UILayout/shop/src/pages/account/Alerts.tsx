import { useState } from 'react';
import type { FormEvent, ReactNode } from 'react';
import { Link, useSearchParams } from 'react-router';
import { BellRing, ShoppingCart, Trash2 } from 'lucide-react';
import { Panel } from '@kovan/ds/components/Account';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Input } from '@kovan/ds/components/Field';
import { Badge, StatusPill } from '@kovan/ds/components/Feedback';
import { useToast } from '@kovan/ds/components/Overlay';
import { HoodMarker } from '@kovan/ds/components/Platform';
import { ImageSlot, Price, StockIndicator } from '@kovan/ds/components/Product';
import { accountApi, useAccount } from '../../api/account';
import { catalog, findVariantSync } from '../../api/catalog';
import { minPrice, totalStock } from '../../lib/family';
import type { AlertTargets } from '../../api/contract/account';
import type { Family, Variant } from '../../api/contract/catalog';
import { Empty, StateView } from '../../app/StateView';
import { PageHeader, RowsSkeleton, useAction, useCustomerId, useDay, useHoodOn } from '../../features/account/shared';
import { alertsText } from '../../features/account/text/alerts';
import { usePrice } from '../../features/price';
import { useStock } from '../../features/stock';
import { useT, useText } from '../../i18n';
import type { Async } from '../../lib/useAsync';
import { useAsync } from '../../lib/useAsync';
import { useCart } from '../../state/cart';
import { clock } from '../../state/clock';
import { emit } from '../../state/hood';
import { useLists } from '../../state/lists';

const DAY = 24 * 60 * 60 * 1000;

interface Data {
  targets: AlertTargets;
  families: Family[];
}

type Kind = 'stock' | 'price' | 'wait';

function useVariantName() {
  const { pick } = useT();
  return (family: Family, variant: Variant) => {
    const parts = family.axes.map((axis) => axis.options.find((o) => o.value === variant.options[axis.id])).filter((o) => o !== undefined);
    return parts.length ? parts.map((o) => pick(o.label)).join(' · ') : undefined;
  };
}

function useRemove() {
  const a = useText(alertsText);
  const toast = useToast();
  return (kind: Kind, key: string, name: string) => {
    const lists = useLists.getState();
    const flip = kind === 'stock' ? lists.toggleStockAlert : kind === 'price' ? lists.togglePriceAlert : lists.toggleWaitlist;
    flip(key);
    emit({
      name: 'alert.removed',
      plain: { en: `Alert removed: ${name}`, pl: `Usunięto powiadomienie: ${name}` },
      source: 'shop',
      destination: 'swarog',
      path: ['shop', 'swarog'],
      payload: { kind, key },
      proposed: true,
    });
    toast({
      title: a.removed,
      body: a.removedBody(name),
      actionLabel: a.undo,
      onAction: () => {
        flip(key);
        emit({ name: 'alert.restored', plain: { en: `Alert restored: ${name}`, pl: `Przywrócono powiadomienie: ${name}` }, source: 'shop', destination: 'swarog', path: ['shop', 'swarog'], payload: { kind, key }, proposed: true });
        toast({ tone: 'success', title: a.restored });
      },
    });
  };
}

function AlertRow({ family, name, detail, aside, onRemove, removeLabel }: { family: Family; name: string; detail?: string; aside: ReactNode; onRemove: () => void; removeLabel: string }) {
  const a = useText(alertsText);
  return (
    <li className="flex flex-col gap-4 border-t-hairline border-line pt-4 md:flex-row md:items-center">
      <div className="flex flex-1 items-center gap-4">
        <ImageSlot shape={family.shape} alt="" className="size-16 shrink-0" />
        <div className="flex min-w-0 flex-col gap-1">
          <Link to={`/product/${family.id}`} className="focus-ring rounded-sm type-title hover:text-accent">
            {name}
          </Link>
          {detail ? <span className="type-small text-muted">{detail}</span> : null}
        </div>
      </div>
      <div className="flex flex-wrap items-center gap-3 md:justify-end">
        {aside}
        <Button variant="ghost" size="sm" onClick={onRemove} aria-label={removeLabel} iconStart={<Trash2 aria-hidden="true" className="size-4" />}>
          {a.remove}
        </Button>
      </div>
    </li>
  );
}

function FiredAlert({ family, variant, since, example }: { family: Family; variant: Variant; since: number; example: boolean }) {
  const a = useText(alertsText);
  const { pick } = useT();
  const day = useDay();
  const toast = useToast();
  const hood = useHoodOn();
  const name = pick(family.name);
  const [added, setAdded] = useState(false);
  const when = clock.now() - since < 2 * DAY ? a.yesterday : day(since);

  const add = () => {
    const result = useCart.getState().add(variant.product_id);
    if (!result.ok) {
      toast(result.reason === 'source' ? { tone: 'warning', title: a.otherSource, body: a.otherSourceBody } : { tone: 'warning', title: a.noStock, body: a.noStockBody });
      return;
    }
    setAdded(true);
    toast({ tone: 'success', title: a.added, body: a.addedBody(name) });
    emit({
      name: 'alert.back_in_stock_converted',
      plain: { en: `Back-in-stock alert led to a cart: ${name}`, pl: `Powiadomienie o dostępności skończyło się koszykiem: ${name}` },
      source: 'shop',
      destination: 'swarog',
      path: ['shop', 'swarog'],
      payload: { product_id: variant.product_id, since },
      proposed: true,
    });
  };

  return (
    <section aria-labelledby="fired-alert" className="grid gap-6 rounded-skin border-skin border-accent bg-surface p-5 shadow-glow md:grid-cols-3 md:p-6">
      <ImageSlot shape={family.shape} alt={name} lit ratio="wide" />
      <div className="flex flex-col gap-4 md:col-span-2">
        <div className="flex flex-wrap items-center gap-3">
          <Badge>{a.firedBadge}</Badge>
          <span aria-live="polite" className="type-small text-muted">
            {a.firedSince(when)}
          </span>
        </div>
        <h2 id="fired-alert" className="type-heading">
          {a.firedTitle(name)}
        </h2>
        <HoodMarker on={hood} label={a.liveStock}>
          <p className="text-muted">{a.firedLeft(variant.stock)}</p>
        </HoodMarker>
        {example ? <p className="type-caption text-muted">{a.firedExample}</p> : null}
        <div className="flex flex-wrap gap-3">
          <Button onClick={add} disabled={added} iconStart={<ShoppingCart aria-hidden="true" className="size-5" />}>
            {added ? a.added : a.addToCart}
          </Button>
          <Link to={`/product/${family.id}`} className={buttonClass({ variant: 'secondary' })}>
            {a.viewProduct}
          </Link>
        </div>
      </div>
    </section>
  );
}

function PriceTarget({ family, target, customerId }: { family: Family; target: number; customerId: string }) {
  const a = useText(alertsText);
  const { pick, money } = useT();
  const toast = useToast();
  const { busy, run } = useAction();
  const now = minPrice(family);
  const [value, setValue] = useState(String(Math.round(target / 100)));
  const [error, setError] = useState<string | undefined>();
  const name = pick(family.name);

  const save = async (event: FormEvent) => {
    event.preventDefault();
    const minor = Math.round(Number(value.replace(',', '.')) * 100);
    if (!Number.isFinite(minor) || minor <= 0 || minor >= now) {
      setError(a.targetInvalid);
      return;
    }
    setError(undefined);
    await run('target', () => accountApi.setPriceTarget(customerId, family.id, minor), () => {
      toast({ tone: 'success', title: a.targetSaved, body: a.targetSavedBody(money(minor)) });
      emit({
        name: 'alert.price_target_set',
        plain: { en: `Price alert for ${name} set to ${money(minor)}`, pl: `Cena docelowa dla: ${name} to ${money(minor)}` },
        source: 'shop',
        destination: 'swarog',
        path: ['shop', 'swarog'],
        payload: { family_id: family.id, target: minor, current: now },
        proposed: true,
      });
    });
  };

  return (
    <form noValidate onSubmit={save} className="flex items-start gap-2">
      <Input label={a.targetLabel(name)} hideLabel inputMode="decimal" value={value} error={error} onChange={(e) => setValue(e.target.value)} className="w-28" />
      <Button type="submit" variant="secondary" loading={busy === 'target'}>
        {a.saveTarget}
      </Button>
    </form>
  );
}

function Lists({ data, customerId }: { data: Data; customerId: string }) {
  const a = useText(alertsText);
  const { pick } = useT();
  const hood = useHoodOn();
  const stock = useStock();
  const price = usePrice();
  const variantName = useVariantName();
  const remove = useRemove();
  const [params] = useSearchParams();
  const { stockAlerts, priceAlerts, waitlist } = useLists();
  const byId = (fid: string) => data.families.find((f) => f.id === fid);
  const known = new Set(data.families.map((f) => f.id));
  const stockItems = stockAlerts.map((pid) => findVariantSync(pid)).filter((x) => x !== undefined && known.has(x.family.id));
  const priceItems = priceAlerts.map(byId).filter((f) => f !== undefined);
  const waitItems = waitlist.map(byId).filter((f) => f !== undefined);
  const since = (pid: string) => data.targets.stock_since[pid] ?? data.targets.stock_since.default ?? clock.now() - DAY;

  const back = stockItems.find((x) => x!.variant.stock > 0);
  const sample = params.get('fired') === '1' && !back ? data.families.filter((f) => f.kind === 'product').flatMap((f) => f.variants.filter((v) => v.stock > 0).map((variant) => ({ family: f, variant })))[0] : undefined;
  const fired = back ?? sample;

  if (stockItems.length + priceItems.length + waitItems.length === 0 && !fired) {
    return (
      <Empty title={a.emptyTitle} body={a.emptyBody} action={<Link to="/products" className={buttonClass({ variant: 'primary' })}>{a.toShop}</Link>} />
    );
  }

  return (
    <div className="flex flex-col gap-6">
      {fired ? <FiredAlert family={fired.family} variant={fired.variant} since={since(fired.variant.product_id)} example={!back} /> : null}

      <Panel title={a.stockTitle} action={<BellRing aria-hidden="true" className="size-5 text-accent" />}>
        <p className="type-small text-muted">{a.stockLead}</p>
        {stockItems.length === 0 ? (
          <p className="text-muted">{a.stockNone}</p>
        ) : (
          <ul className="flex flex-col gap-4">
            {stockItems.map((item) => {
              const { family, variant } = item!;
              const name = pick(family.name);
              const s = stock(variant.stock);
              return (
                <AlertRow
                  key={variant.product_id}
                  family={family}
                  name={name}
                  detail={variantName(family, variant)}
                  removeLabel={a.removeLabel(name)}
                  onRemove={() => remove('stock', variant.product_id, name)}
                  aside={
                    <HoodMarker on={hood} label={a.liveStock}>
                      <StockIndicator tone={s.tone} label={s.label} />
                    </HoodMarker>
                  }
                />
              );
            })}
          </ul>
        )}
      </Panel>

      <Panel title={a.priceTitle}>
        <p className="type-small text-muted">{a.priceLead}</p>
        {priceItems.length === 0 ? (
          <p className="text-muted">{a.priceNone}</p>
        ) : (
          <ul className="flex flex-col gap-4">
            {priceItems.map((family) => {
              const name = pick(family.name);
              const now = minPrice(family);
              const target = data.targets.price_targets[family.id] ?? Math.round((now * 0.9) / 100) * 100;
              // The reduction of the variant whose price this is, not of another.
              const p = price(now, family.variants.find((v) => v.price === now)?.lowest_price);
              return (
                <AlertRow
                  key={family.id}
                  family={family}
                  name={name}
                  detail={pick(family.tagline)}
                  removeLabel={a.removeLabel(name)}
                  onRemove={() => remove('price', family.id, name)}
                  aside={
                    <>
                      <HoodMarker on={hood} label={a.livePrice}>
                        <span className="flex flex-col">
                          <span className="type-caption text-muted">{a.priceNow}</span>
                          <Price amount={p.amount} reduction={p.reduction} />
                        </span>
                      </HoodMarker>
                      {now <= target ? <StatusPill tone="success" label={a.reached} /> : <StatusPill tone="info" label={a.watching} />}
                      <PriceTarget key={target} family={family} target={target} customerId={customerId} />
                    </>
                  }
                />
              );
            })}
          </ul>
        )}
      </Panel>

      <Panel title={a.waitTitle}>
        <p className="type-small text-muted">{a.waitLead}</p>
        {waitItems.length === 0 ? (
          <p className="text-muted">{a.waitNone}</p>
        ) : (
          <ul className="flex flex-col gap-4">
            {waitItems.map((family) => {
              const name = pick(family.name);
              const s = stock(totalStock(family));
              return (
                <AlertRow
                  key={family.id}
                  family={family}
                  name={name}
                  detail={a.nextDrop}
                  removeLabel={a.removeLabel(name)}
                  onRemove={() => remove('wait', family.id, name)}
                  aside={
                    <>
                      <HoodMarker on={hood} label={a.liveStock}>
                        <StockIndicator tone={s.tone} label={s.label} />
                      </HoodMarker>
                      <StatusPill tone="accent" label={a.waiting} />
                    </>
                  }
                />
              );
            })}
          </ul>
        )}
      </Panel>
    </div>
  );
}

export function Alerts() {
  const a = useText(alertsText);
  const id = useCustomerId();
  const state = useAsync(() => Promise.all([accountApi.alertTargets(id), catalog.families()]).then(([targets, families]) => ({ targets, families })), [id]);
  const targets = useAccount((s) => s.records[id]?.alerts);
  const view: Async<Data> = state.status === 'ready' && targets ? { status: 'ready', data: { ...state.data, targets } } : state;

  return (
    <div className="flex flex-col gap-8">
      <PageHeader title={a.title} lead={a.lead} />
      <StateView state={view} reload={state.reload} skeleton={<RowsSkeleton rows={4} label={a.loading} />}>
        {(data) => <Lists data={data} customerId={id} />}
      </StateView>
    </div>
  );
}
