import { useState } from 'react';
import { Pause, Play, Plus, SkipForward, X } from 'lucide-react';
import { Button } from '@kovan/ds/components/Button';
import { Badge, Banner, StatusPill } from '@kovan/ds/components/Feedback';
import { Select } from '@kovan/ds/components/Field';
import { Modal, useToast } from '@kovan/ds/components/Overlay';
import { HoodMarker } from '@kovan/ds/components/Platform';
import { ImageSlot } from '@kovan/ds/components/Product';
import { accountApi, useAccount } from '../../api/account';
import { findVariantSync } from '../../api/catalog';
import type { Subscription } from '../../api/contract/account';
import type { Family, Text, Variant } from '../../api/contract/catalog';
import { SUBSCRIPTION_DISCOUNT, subscribable } from '../../api/mock/seed/account';
import { Empty, StateView } from '../../app/StateView';
import { PageHeader, RowsSkeleton, live, useAction, useCustomerId, useDay, useHoodOn } from '../../features/account/shared';
import { subscriptionsText } from '../../features/account/text/subscriptions';
import { useT, useText } from '../../i18n';
import { accountText } from '../../i18n/account';
import { useAsync } from '../../lib/useAsync';
import { clock } from '../../state/clock';
import { emit } from '../../state/hood';

const INTERVALS = [1, 2, 3, 6];
const DAY = 24 * 60 * 60 * 1000;

function addMonths(ms: number, months: number) {
  const date = new Date(ms);
  date.setMonth(date.getMonth() + months);
  return date.getTime();
}

function useVariantName() {
  const { pick } = useT();
  return (family: Family, variant: Variant) => {
    const parts = family.axes.map((axis) => axis.options.find((o) => o.value === variant.options[axis.id])).filter((o) => o !== undefined);
    const name = pick(family.name);
    return parts.length ? `${name}, ${parts.map((o) => pick(o.label)).join(', ')}` : name;
  };
}

function report(name: string, plain: Text, payload: Record<string, unknown>) {
  emit({ name, plain, source: 'shop', destination: 'odoo', path: ['shop', 'swarog', 'odoo'], payload, proposed: true });
}

export function Subscriptions() {
  const x = useText(subscriptionsText);
  const a = useText(accountText);
  const id = useCustomerId();
  const state = useAsync(() => accountApi.subscriptions(id), [id]);
  const current = useAccount((s) => s.records[id])?.subscriptions;
  const view = live(state, current);
  const [starting, setStarting] = useState(false);
  return (
    <div className="flex flex-col gap-8">
      <PageHeader
        title={x.title}
        lead={x.lead}
        action={
          <Button iconStart={<Plus aria-hidden="true" className="size-5" />} onClick={() => setStarting(true)}>
            {x.start}
          </Button>
        }
      />
      <StateView state={view} reload={state.reload} skeleton={<RowsSkeleton rows={3} label={a.loading} />}>
        {(subs) => <List subs={subs.filter((s) => s.state !== 'cancelled')} customerId={id} onStart={() => setStarting(true)} />}
      </StateView>
      <StartModal open={starting} onClose={() => setStarting(false)} customerId={id} />
    </div>
  );
}

function List({ subs, customerId, onStart }: { subs: Subscription[]; customerId: string; onStart: () => void }) {
  const x = useText(subscriptionsText);
  if (subs.length === 0) {
    return <Empty title={x.emptyTitle} body={x.emptyBody} action={<Button onClick={onStart}>{x.start}</Button>} />;
  }
  return (
    <div className="flex flex-col gap-4">
      {subs.every((s) => s.state === 'paused') ? (
        <Banner tone="warning" title={x.allPausedTitle}>
          {x.allPausedBody}
        </Banner>
      ) : null}
      <p className="type-small text-muted">{x.discountNote(SUBSCRIPTION_DISCOUNT)}</p>
      <ul aria-label={x.listLabel} className="flex flex-col gap-4">
        {subs.map((sub) => (
          <li key={sub.id}>
            <SubscriptionCard sub={sub} customerId={customerId} />
          </li>
        ))}
      </ul>
    </div>
  );
}

function SubscriptionCard({ sub, customerId }: { sub: Subscription; customerId: string }) {
  const x = useText(subscriptionsText);
  const a = useText(accountText);
  const { money, pick } = useT();
  const day = useDay();
  const hood = useHoodOn();
  const toast = useToast();
  const variantName = useVariantName();
  const { busy, run } = useAction();
  const [confirming, setConfirming] = useState(false);
  const found = findVariantSync(sub.product_id);
  if (!found) return null;
  const { family, variant } = found;
  const name = variantName(family, variant);
  const paused = sub.state === 'paused';
  const service = family.kind === 'service';
  const ref = { subscription_id: sub.id, product_id: sub.product_id };

  const update = (key: string, patch: Partial<Subscription>, done: (next: Subscription) => void) =>
    run(key, () => accountApi.updateSubscription(customerId, sub.id, patch), done);

  const skip = () =>
    update('skip', { next_at: addMonths(sub.next_at, sub.interval_months), skipped: (sub.skipped ?? 0) + 1 }, (next) => {
      report('subscription.delivery_skipped', { en: 'The next recurring delivery was skipped in the ERP', pl: 'W ERP pominięto następną dostawę cykliczną' }, { ...ref, next_at: next.next_at });
      toast({
        title: x.skipped,
        body: x.skippedBody(day(next.next_at)),
        actionLabel: a.undo,
        onAction: () => void update('skip-undo', { next_at: sub.next_at, skipped: sub.skipped ?? 0 }, () => undefined),
      });
    });

  const changeInterval = (months: number) =>
    update('interval', { interval_months: months }, () => {
      report('subscription.interval_changed', { en: 'The delivery rhythm changed on the recurring order', pl: 'Zmieniono rytm dostaw zamówienia cyklicznego' }, { ...ref, interval_months: months });
      toast({ tone: 'success', title: x.intervalChanged, body: x.intervalChangedBody(x.every(months)) });
    });

  const pause = () =>
    update('pause', { state: 'paused' }, () => {
      setConfirming(false);
      report('subscription.paused', { en: 'The recurring order was paused', pl: 'Zamówienie cykliczne wstrzymane' }, ref);
      toast({ title: x.pausedToast, body: x.pausedToastBody });
    });

  const resume = () => {
    const now = clock.now();
    const next_at = sub.next_at > now ? sub.next_at : now + 3 * DAY;
    return update('resume', { state: 'active', next_at }, () => {
      report('subscription.resumed', { en: 'The recurring order was resumed', pl: 'Zamówienie cykliczne wznowione' }, { ...ref, next_at });
      toast({ tone: 'success', title: x.resumedToast, body: x.resumedToastBody(day(next_at)) });
    });
  };

  const cancel = () => {
    const previous = sub.state;
    return update('cancel', { state: 'cancelled' }, () => {
      setConfirming(false);
      report('subscription.cancelled', { en: 'The recurring order was cancelled', pl: 'Zamówienie cykliczne anulowane' }, ref);
      toast({
        title: x.cancelled,
        body: x.cancelledBody(name),
        actionLabel: a.undo,
        ttlMs: 10000,
        onAction: () =>
          void update('restore', { state: previous }, () => {
            report('subscription.restored', { en: 'The cancelled recurring order was restored', pl: 'Przywrócono anulowane zamówienie cykliczne' }, ref);
            toast({ tone: 'success', title: x.restored });
          }),
      });
    });
  };

  return (
    <article aria-labelledby={`sub-${sub.id}`} className="flex flex-col gap-5 rounded-skin border-skin border-line bg-surface p-5 transition motion-cool md:flex-row md:p-6">
      <div className="w-24 shrink-0 md:w-32">
        <ImageSlot shape={family.shape} alt={pick(family.name)} />
      </div>
      <div className="flex min-w-0 flex-1 flex-col gap-4">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div className="flex min-w-0 flex-col gap-1">
            <h2 id={`sub-${sub.id}`} className="type-title">
              {name}
            </h2>
            <p className="type-small text-muted">{x.quantity(sub.quantity)}</p>
          </div>
          <StatusPill tone={paused ? 'warning' : 'success'} label={paused ? x.paused : x.active} />
        </div>
        <HoodMarker on={hood} label={x.hoodSubscriptions}>
          <dl className="grid gap-4 sm:grid-cols-3">
            <div className="flex flex-col gap-1">
              <dt className="type-caption font-semibold uppercase text-muted">{service ? x.nextCollection : x.nextDelivery}</dt>
              <dd className={paused ? 'text-muted' : 'font-semibold'}>{paused ? x.pausedNote : day(sub.next_at)}</dd>
              {sub.skipped ? <dd className="type-caption text-muted">{x.skippedNote(sub.skipped)}</dd> : null}
            </div>
            <div className="flex flex-col gap-1">
              <dt className="type-caption font-semibold uppercase text-muted">{x.perDelivery}</dt>
              <dd className="flex flex-wrap items-center gap-2">
                <span className="type-title tabular-nums">{money(sub.unit_price * sub.quantity)}</span>
                <Badge tone="accent">{x.discount(SUBSCRIPTION_DISCOUNT)}</Badge>
              </dd>
              <dd className="type-caption text-muted">
                <span className="sr-only">{x.regular}: </span>
                <span className="line-through">{money(variant.price * sub.quantity)}</span>
              </dd>
            </div>
            <div className="flex flex-col gap-1">
              <Select
                label={x.interval}
                value={String(sub.interval_months)}
                disabled={busy !== undefined}
                onChange={(event) => void changeInterval(Number(event.target.value))}
                options={INTERVALS.map((n) => ({ value: String(n), label: x.every(n) }))}
              />
            </div>
          </dl>
        </HoodMarker>
        <div role="group" aria-label={x.actions(name)} className="flex flex-wrap gap-2 border-t border-line pt-4">
          {paused ? (
            <Button variant="primary" size="sm" loading={busy === 'resume'} iconStart={<Play aria-hidden="true" className="size-4" />} onClick={() => void resume()}>
              {x.resume}
            </Button>
          ) : (
            <>
              <Button variant="secondary" size="sm" loading={busy === 'skip'} iconStart={<SkipForward aria-hidden="true" className="size-4" />} onClick={() => void skip()}>
                {x.skip}
              </Button>
              <Button variant="secondary" size="sm" loading={busy === 'pause'} iconStart={<Pause aria-hidden="true" className="size-4" />} onClick={() => void pause()}>
                {x.pause}
              </Button>
            </>
          )}
          <Button variant="ghost" size="sm" iconStart={<X aria-hidden="true" className="size-4" />} onClick={() => setConfirming(true)}>
            {x.cancel}
          </Button>
        </div>
      </div>
      <Modal
        open={confirming}
        onClose={() => setConfirming(false)}
        title={x.cancelTitle}
        closeLabel={a.close}
        footer={
          <div className="flex flex-wrap justify-end gap-2">
            <Button variant="ghost" onClick={() => setConfirming(false)}>
              {x.cancelKeep}
            </Button>
            {paused ? null : (
              <Button variant="secondary" loading={busy === 'pause'} onClick={() => void pause()}>
                {x.cancelPauseInstead}
              </Button>
            )}
            <Button variant="danger" loading={busy === 'cancel'} onClick={() => void cancel()}>
              {x.cancelConfirm}
            </Button>
          </div>
        }
      >
        <div className="flex flex-col gap-3">
          <p>{x.cancelBody(name)}</p>
          {paused ? null : <p className="type-small text-muted">{x.cancelPauseHint}</p>}
        </div>
      </Modal>
    </article>
  );
}

function StartModal({ open, onClose, customerId }: { open: boolean; onClose: () => void; customerId: string }) {
  const x = useText(subscriptionsText);
  const a = useText(accountText);
  const { money } = useT();
  const toast = useToast();
  const variantName = useVariantName();
  const { busy, run } = useAction();
  const [productId, setProductId] = useState(subscribable[0]?.product_id ?? '');
  const [interval, setInterval] = useState(3);
  const found = findVariantSync(productId);
  const price = found ? Math.round((found.variant.price * (100 - SUBSCRIPTION_DISCOUNT)) / 100) : 0;

  const start = () =>
    run('start', () => accountApi.startSubscription(customerId, { product_id: productId, interval_months: interval }), (sub) => {
      report('subscription.started', { en: 'A recurring order was created in the ERP', pl: 'W ERP utworzono zamówienie cykliczne' }, { subscription_id: sub.id, product_id: sub.product_id, interval_months: sub.interval_months, unit_price: sub.unit_price });
      toast({ tone: 'success', title: x.started, body: found ? x.startedBody(variantName(found.family, found.variant)) : undefined });
      onClose();
    });

  return (
    <Modal
      open={open}
      onClose={onClose}
      title={x.startTitle}
      closeLabel={a.close}
      footer={
        <div className="flex flex-wrap justify-end gap-2">
          <Button variant="ghost" onClick={onClose}>
            {a.cancel}
          </Button>
          <Button loading={busy === 'start'} disabled={!found} onClick={() => void start()}>
            {x.startConfirm}
          </Button>
        </div>
      }
    >
      <div className="flex flex-col gap-5">
        <Select
          label={x.startProduct}
          value={productId}
          onChange={(event) => setProductId(event.target.value)}
          options={subscribable.flatMap((item) => {
            const hit = findVariantSync(item.product_id);
            return hit ? [{ value: item.product_id, label: variantName(hit.family, hit.variant) }] : [];
          })}
        />
        <Select label={x.startInterval} value={String(interval)} onChange={(event) => setInterval(Number(event.target.value))} options={INTERVALS.map((n) => ({ value: String(n), label: x.every(n) }))} />
        <div className="flex flex-col gap-1 rounded-skin border-skin border-line bg-raised p-4" aria-live="polite">
          <p className="flex flex-wrap items-center gap-2">
            <span className="type-title tabular-nums">{x.startPrice(money(price))}</span>
            <Badge tone="accent">{x.discount(SUBSCRIPTION_DISCOUNT)}</Badge>
          </p>
          <p className="type-small text-muted">{x.startFirst}</p>
        </div>
      </div>
    </Modal>
  );
}
