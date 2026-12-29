import { useState } from 'react';
import { Plus } from 'lucide-react';
import { Button } from '@kovan/ds/components/Button';
import { Radio } from '@kovan/ds/components/Choice';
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
import { cardName, paymentMethodsText } from '../../i18n/paymentMethods';
import { subscriptionText } from '../../i18n/subscriptions';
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

const TONES = { starting: 'info', active: 'success', paused: 'warning', ended: 'neutral' } as const;
/** What the courier costs in the mockup, in minor units. */
const DELIVERY = 1500;

export function Subscriptions() {
  const x = useText(subscriptionText);
  const s = useText(subscriptionsText);
  const id = useCustomerId();
  const state = useAsync(() => accountApi.subscriptions(id), [id]);
  const view = live(state, useAccount((r) => r.records[id])?.subscriptions);
  const [starting, setStarting] = useState(false);
  const start = (
    <Button iconStart={<Plus aria-hidden="true" className="size-5" />} onClick={() => setStarting(true)}>
      {s.start}
    </Button>
  );
  return (
    <div className="flex flex-col gap-8">
      <PageHeader title={x.title} lead={x.lead} action={start} />
      <StateView state={view} reload={state.reload} skeleton={<RowsSkeleton rows={3} label={x.loading} />}>
        {(subs) =>
          subs.length === 0 ? (
            <Empty title={x.emptyTitle} body={x.emptyBody} action={start} />
          ) : (
            <ul aria-label={x.listLabel} className="flex flex-col gap-4">
              {[...subs].sort((a, b) => Number(a.state === 'ended') - Number(b.state === 'ended')).map((sub) => (
                <li key={sub.id}>
                  <SubscriptionCard sub={sub} customerId={id} />
                </li>
              ))}
            </ul>
          )
        }
      </StateView>
      <StartModal open={starting} onClose={() => setStarting(false)} customerId={id} />
    </div>
  );
}

type Asking = 'contents' | 'rhythm' | 'resume' | 'end';

function SubscriptionCard({ sub, customerId }: { sub: Subscription; customerId: string }) {
  const x = useText(subscriptionText);
  const p = useText(paymentMethodsText);
  const { money, pick } = useT();
  const day = useDay();
  const hood = useHoodOn();
  const toast = useToast();
  const variantName = useVariantName();
  const { busy, run } = useAction();
  const record = useAccount((r) => r.records[customerId]);
  const [asking, setAsking] = useState<Asking>();
  const found = findVariantSync(sub.product_id);
  if (!found) return null;
  const { family, variant } = found;
  const name = variantName(family, variant);
  const { state } = sub;
  const card = record?.savedCards.find((one) => one.state === 'active');
  const address = record?.addresses.find((one) => one.is_default);

  const update = (key: string, patch: Partial<Subscription>, title: string, plain: Text) =>
    run(key, () => accountApi.updateSubscription(customerId, sub.id, patch), () => {
      setAsking(undefined);
      report(`subscription.${key}`, plain, { subscription_id: sub.id, product_id: sub.product_id, ...patch });
      toast({ tone: 'success', title });
    });
  const skip = (skip_next: boolean) => update('delivery_skipped', { skip_next }, skip_next ? x.done.skip : x.done.unskip, { en: 'The next recurring delivery was marked in the ERP', pl: 'W ERP oznaczono następną dostawę cykliczną' });
  const pause = () => update('paused', { state: 'paused', skip_next: false }, x.done.pause, { en: 'The recurring order was paused', pl: 'Zamówienie cykliczne wstrzymane' });
  const changeable = (state === 'active' || state === 'paused') && !sub.charging;
  const [title, body] = sub.obstacle === undefined ? [] : (x.obstacles[sub.obstacle] ?? x.obstacleOther);
  const fact = (label: string, value?: string, note?: string) => (
    <div className="flex flex-col gap-1">
      <dt className="type-caption font-semibold uppercase text-muted">{label}</dt>
      <dd className="font-semibold">{value}</dd>
      {note && <dd className="type-small text-muted">{note}</dd>}
    </div>
  );
  const button = (label: string, onClick: () => void, variant: 'secondary' | 'ghost' = 'secondary') => (
    <Button size="sm" variant={variant} disabled={busy !== undefined} onClick={onClick}>
      {label}
    </Button>
  );
  return (
    <article aria-label={name} className="flex flex-col gap-5 rounded-skin border-skin border-line bg-surface p-5 md:flex-row md:p-6">
      <div className="w-24 shrink-0 md:w-32">
        <ImageSlot shape={family.shape} alt={pick(family.name)} />
      </div>
      <div className="flex min-w-0 flex-1 flex-col gap-4">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div className="flex min-w-0 flex-col gap-1">
            <h2 className="type-title">{name}</h2>
            <p className="text-muted">{x.contents(sub.quantity, x.every(sub.interval_months))}</p>
            <Badge tone="accent">{x.discount(SUBSCRIPTION_DISCOUNT)}</Badge>
          </div>
          <StatusPill tone={TONES[state]} label={x.states[state]} />
        </div>
        {state === 'starting' && <p>{x.startingBody}</p>}
        {state === 'paused' && <p>{x.pausedBody}</p>}
        {state === 'ended' && (
          <p>
            {x.endedBody} {sub.take_up_until !== undefined && x.takeUp(day(sub.take_up_until))}
          </p>
        )}
        {sub.charging ? (
          <Banner title={x.chargingTitle}>{x.chargingBody(day(sub.next_at))}</Banner>
        ) : (
          title && (
            <Banner tone="warning" title={title}>
              {body} {sub.obstacle === 'charge_declined' && `${x.nextTry(day(clock.now() + 3 * DAY))} ${x.otherCard}`}
            </Banner>
          )
        )}
        {state !== 'ended' && (
          <HoodMarker on={hood} label="erp.recurring_order">
            <dl className="grid gap-4 sm:grid-cols-2">
              {fact(x.next, state === 'paused' ? x.wouldGoOn(day(sub.next_at)) : sub.skip_next ? x.skippedOn(day(sub.next_at)) : day(sub.next_at))}
              {fact(x.perDelivery, money(sub.unit_price * sub.quantity + DELIVERY), x.totalMayChange)}
              {fact(x.address, address ? `${address.address.line1}, ${address.address.city}` : x.addressGone)}
              {fact(x.card, card ? cardName(p, { brand: card.brand, lastFour: card.last_four }) : x.cardGone)}
            </dl>
          </HoodMarker>
        )}
        <div className="flex flex-wrap gap-2 border-t border-line pt-4">
          {state === 'active' && !sub.charging && button(sub.skip_next ? x.unskip : x.skip, () => void skip(!sub.skip_next))}
          {changeable && button(x.edit, () => setAsking('contents'))}
          {changeable && button(x.rhythm, () => setAsking('rhythm'))}
          {state === 'active' && button(x.pause, () => void pause())}
          {state === 'paused' && button(x.resume, () => setAsking('resume'))}
          {state === 'ended' && sub.take_up_until !== undefined && button(x.takeUpAgain, () => setAsking('resume'))}
          {(state === 'active' || state === 'paused') && button(x.end, () => setAsking('end'), 'ghost')}
        </div>
      </div>
      {asking && <Ask key={asking} asking={asking} sub={sub} name={name} busy={busy !== undefined} update={update} pause={pause} onClose={() => setAsking(undefined)} />}
    </article>
  );
}

interface AskProps {
  asking: Asking;
  sub: Subscription;
  name: string;
  busy: boolean;
  update: (key: string, patch: Partial<Subscription>, title: string, plain: Text) => Promise<unknown>;
  pause: () => Promise<unknown>;
  onClose: () => void;
}

/** What a change asks first: the new total, the day of a rhythm, the day to go on with. */
function Ask({ asking, sub, name, busy, update, pause, onClose }: AskProps) {
  const x = useText(subscriptionText);
  const p = useText(paymentMethodsText);
  const { money } = useT();
  const day = useDay();
  const [quantity, setQuantity] = useState(sub.quantity);
  const [months, setMonths] = useState(sub.interval_months);
  const now = clock.now();
  const nearest = now + 3 * DAY;
  const usual = Math.max(sub.next_at, nearest);
  const [next, setNext] = useState(usual);
  const after = (n: number) => (n === sub.interval_months ? sub.next_at : Math.max(addMonths(sub.next_at, n - sub.interval_months), nearest));
  const plain = { en: 'The recurring order was changed', pl: 'Zmieniono zamówienie cykliczne' };
  const view = {
    contents: { title: x.edit, submit: x.save, run: () => update('changed', { quantity }, x.done.change, plain) },
    rhythm: { title: x.rhythm, submit: x.save, run: () => update('changed', { interval_months: months, next_at: after(months) }, x.done.change, plain) },
    resume: { title: x.resumeTitle, submit: sub.state === 'ended' ? x.takeUpAgain : x.resume, run: () => update('resumed', { state: 'active', next_at: next, take_up_until: undefined }, x.done.resume, plain) },
    end: { title: x.endTitle, submit: x.end, run: () => update('ended', { state: 'ended', skip_next: false, take_up_until: now + 30 * DAY }, x.done.end, plain) },
  }[asking];
  return (
    <Modal
      open
      onClose={onClose}
      title={view.title}
      closeLabel={p.close}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            {p.cancel}
          </Button>
          {asking === 'end' && sub.state === 'active' && (
            <Button variant="secondary" loading={busy} onClick={() => void pause()}>
              {x.pauseInstead}
            </Button>
          )}
          <Button variant={asking === 'end' ? 'danger' : 'primary'} loading={busy} onClick={() => void view.run()}>
            {view.submit}
          </Button>
        </>
      }
    >
      <div className="flex flex-col gap-4">
        {asking === 'contents' && (
          <>
            <Select label={x.quantity} value={String(quantity)} options={Array.from({ length: 10 }, (_, at) => ({ value: String(at + 1), label: String(at + 1) }))} onChange={(event) => setQuantity(Number(event.target.value))} />
            <p className="font-semibold" aria-live="polite">
              {x.newTotal}: {money(sub.unit_price * quantity + DELIVERY)}
            </p>
            <p className="type-small text-muted">{x.newTotalParts(money(sub.unit_price * quantity), money(DELIVERY))}</p>
            <p className="type-small text-muted">{x.holdsFrom(day(sub.next_at))}</p>
          </>
        )}
        {asking === 'rhythm' && INTERVALS.map((n) => <Radio key={n} name="rhythm" label={x.every(n)} hint={x.rhythmDay(day(after(n)))} checked={n === months} onChange={() => setMonths(n)} />)}
        {asking === 'resume' && (
          <>
            <p>{x.resumeBody}</p>
            <Radio name="resume" label={x.resumeUsual(day(usual))} checked={next === usual} onChange={() => setNext(usual)} />
            {usual > nearest && <Radio name="resume" label={x.resumeSoon(day(nearest))} checked={next !== usual} onChange={() => setNext(nearest)} />}
          </>
        )}
        {asking === 'end' && (
          <>
            <p>{x.endBody(name)}</p>
            {sub.state === 'active' && <p className="type-small text-muted">{x.endPauseHint}</p>}
          </>
        )}
      </div>
    </Modal>
  );
}

function StartModal({ open, onClose, customerId }: { open: boolean; onClose: () => void; customerId: string }) {
  const x = useText(subscriptionText);
  const s = useText(subscriptionsText);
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
      toast({ tone: 'success', title: s.started });
      onClose();
    });

  return (
    <Modal
      open={open}
      onClose={onClose}
      title={s.start}
      closeLabel={a.close}
      footer={
        <div className="flex flex-wrap justify-end gap-2">
          <Button variant="ghost" onClick={onClose}>
            {a.cancel}
          </Button>
          <Button loading={busy === 'start'} disabled={!found} onClick={() => void start()}>
            {s.startConfirm}
          </Button>
        </div>
      }
    >
      <div className="flex flex-col gap-5">
        <Select
          label={s.startProduct}
          value={productId}
          onChange={(event) => setProductId(event.target.value)}
          options={subscribable.flatMap((item) => {
            const hit = findVariantSync(item.product_id);
            return hit ? [{ value: item.product_id, label: variantName(hit.family, hit.variant) }] : [];
          })}
        />
        <Select label={x.rhythm} value={String(interval)} onChange={(event) => setInterval(Number(event.target.value))} options={INTERVALS.map((n) => ({ value: String(n), label: x.every(n) }))} />
        <div className="flex flex-col gap-1 rounded-skin border-skin border-line bg-raised p-4" aria-live="polite">
          <p className="flex flex-wrap items-center gap-2">
            <span className="type-title tabular-nums">{s.startPrice(money(price + DELIVERY))}</span>
            <Badge tone="accent">{x.discount(SUBSCRIPTION_DISCOUNT)}</Badge>
          </p>
          <p className="type-small text-muted">{s.startFirst}</p>
        </div>
      </div>
    </Modal>
  );
}
