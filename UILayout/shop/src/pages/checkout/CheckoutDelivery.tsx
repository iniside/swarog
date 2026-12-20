import { useEffect, useState } from 'react';
import { Link, useNavigate } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { Icon } from '@kovan/ds/icons';
import type { IconName } from '@kovan/ds/icons';
import { cx } from '@kovan/ds/lib/cx';
import { checkoutApi } from '../../api/checkout';
import type { CheckoutSession, DeliveryOption } from '../../api/contract/checkout';
import type { DeliveryKind } from '../../api/contract/orders';
import { Empty, StateView } from '../../app/StateView';
import { LockerPicker } from '../../features/checkout/LockerPicker';
import { StepFrame } from '../../features/checkout/StepFrame';
import { SummaryPanel } from '../../features/checkout/SummaryPanel';
import { checkoutTextB } from '../../features/checkout/textB';
import { useT, useText } from '../../i18n';
import { checkoutText } from '../../i18n/checkout';
import { useAsync } from '../../lib/useAsync';
import { FREE_SHIPPING_FROM } from '../../state/cart';
import { checkoutQuote, cutoffLeft, estimateArrival, setDelivery, useCurrentCheckout } from '../../state/checkout';
import { clock } from '../../state/clock';

const icons: Record<DeliveryKind, IconName> = { courier: 'truck', locker: 'locker', pickup: 'store' };

function priceFor(kind: DeliveryKind, session: CheckoutSession, options: DeliveryOption[]): number {
  const option = options.find((o) => o.kind === kind);
  if (!option || kind === 'pickup') return 0;
  return checkoutQuote(session, 0).lines_total >= FREE_SHIPPING_FROM ? 0 : option.base_price;
}

export function CheckoutDelivery() {
  const x = useText(checkoutText);
  const xb = useText(checkoutTextB);
  const session = useCurrentCheckout();
  const [kind, setKind] = useState<DeliveryKind | undefined>(session?.delivery?.kind);
  const [lockerId, setLockerId] = useState<string | undefined>(session?.delivery?.locker_id);
  const options = useAsync(() => checkoutApi.deliveryOptions(), []);
  const ready = options.status === 'ready' ? options.data : undefined;

  return (
    <StepFrame
      step="delivery"
      title={x.delivery.heading}
      lead={xb.delivery.lead}
      aside={(s) => <SummaryPanel session={s} delivery={kind && ready ? priceFor(kind, s, ready) : undefined} />}
    >
      {(s) => (
        <StateView
          state={options}
          reload={options.reload}
          skeleton={
            <div className="flex flex-col gap-3">
              <Skeleton className="h-28 w-full rounded-skin" />
              <Skeleton className="h-28 w-full rounded-skin" />
              <Skeleton className="h-28 w-full rounded-skin" />
            </div>
          }
        >
          {(list) =>
            list.length === 0 ? (
              <Empty title={x.delivery.emptyTitle} body={x.delivery.emptyBody} action={<Button variant="secondary" onClick={options.reload}>{xb.lockers.retry}</Button>} />
            ) : (
              <DeliveryForm session={s} options={list} kind={kind} setKind={setKind} lockerId={lockerId} setLockerId={setLockerId} />
            )
          }
        </StateView>
      )}
    </StepFrame>
  );
}

interface FormProps {
  session: CheckoutSession;
  options: DeliveryOption[];
  kind?: DeliveryKind;
  setKind: (kind: DeliveryKind) => void;
  lockerId?: string;
  setLockerId: (id: string) => void;
}

function useMinuteTick() {
  const [, setTick] = useState(0);
  useEffect(() => {
    const id = window.setInterval(() => setTick((n) => n + 1), 30_000);
    return () => window.clearInterval(id);
  }, []);
}

function DeliveryForm({ session, options, kind, setKind, lockerId, setLockerId }: FormProps) {
  const x = useText(checkoutText);
  const xb = useText(checkoutTextB);
  const { money, net, date, lang } = useT();
  const navigate = useNavigate();
  const [error, setError] = useState<'method' | 'locker' | undefined>();
  useMinuteTick();

  const show = (minor: number) => money(session.b2b ? net(minor) : minor);
  const linesTotal = checkoutQuote(session, 0).lines_total;
  const left = cutoffLeft(clock.now());
  const ordered: DeliveryKind[] = ['courier', 'locker', 'pickup'];
  const available = ordered.filter((k) => options.some((o) => o.kind === k));
  const names: Record<DeliveryKind, { label: string; hint: string }> = {
    courier: { label: x.delivery.courier, hint: x.delivery.courierHint },
    locker: { label: x.delivery.locker, hint: x.delivery.lockerHint },
    pickup: { label: x.delivery.pickup, hint: x.delivery.pickupHint },
  };

  const recipient = session.recipient?.name ?? session.address?.name ?? '';
  const giftDate = session.deliver_on ? new Intl.DateTimeFormat(lang === 'pl' ? 'pl-PL' : 'en-GB', { dateStyle: 'long' }).format(new Date(session.deliver_on)) : undefined;

  const pickKind = (k: DeliveryKind) => {
    setKind(k);
    if (error === 'method' || (error === 'locker' && k !== 'locker')) setError(undefined);
  };

  const submit = () => {
    if (!kind) {
      setError('method');
      document.getElementById(`delivery-${available[0]}`)?.focus();
      return;
    }
    if (kind === 'locker' && !lockerId) {
      setError('locker');
      document.querySelector<HTMLInputElement>('input[name="checkout-locker"]')?.focus();
      return;
    }
    const option = options.find((o) => o.kind === kind);
    setDelivery({ kind, carrier: option?.carrier ?? '', price: priceFor(kind, session, options), eta: estimateArrival(kind), locker_id: kind === 'locker' ? lockerId : undefined }, session.id);
    navigate('/checkout/payment');
  };

  return (
    <div className="flex flex-col gap-6">
      {session.gift && recipient ? (
        <Banner tone="accent" title={giftDate ? xb.delivery.giftTo(recipient, giftDate) : xb.delivery.giftNoDate(recipient)} />
      ) : null}
      <p className="type-small flex items-center gap-2 text-muted">
        <Icon name="truck" size="sm" className="text-accent" />
        {linesTotal >= FREE_SHIPPING_FROM ? x.delivery.freeReached : x.delivery.freeLeft(show(FREE_SHIPPING_FROM - linesTotal))}
      </p>
      <fieldset className="flex flex-col gap-3" aria-describedby={error === 'method' ? 'delivery-error' : undefined}>
        <legend className="type-title mb-3">{x.delivery.method}</legend>
        {available.map((k) => {
          const price = priceFor(k, session, options);
          const eta = estimateArrival(k, clock.now());
          const selected = kind === k;
          const freeReason = k === 'pickup' ? xb.delivery.freePickup : xb.delivery.freeOver(show(FREE_SHIPPING_FROM));
          return (
            <label
              key={k}
              className={cx(
                'flex cursor-pointer flex-col gap-3 rounded-skin border-skin bg-surface p-4 transition motion-strike hover:border-muted md:p-5',
                selected ? 'border-accent shadow-glow' : error === 'method' ? 'border-danger' : 'border-line',
              )}
            >
              <span className="flex items-start gap-4">
                <input
                  id={`delivery-${k}`}
                  type="radio"
                  name="delivery-method"
                  value={k}
                  checked={selected}
                  onChange={() => pickKind(k)}
                  className="focus-ring mt-1 size-5 shrink-0 cursor-pointer appearance-none rounded-pill border-strong border-line bg-surface transition motion-strike checked:border-accent checked:bg-accent"
                />
                <Icon name={icons[k]} size="md" className="mt-0.5 shrink-0 text-accent" />
                <span className="flex min-w-0 flex-1 flex-col gap-1">
                  <span className="flex flex-wrap items-baseline justify-between gap-x-4 gap-y-1">
                    <span className="type-body font-semibold">{names[k].label}</span>
                    <span className={cx('type-body tabular-nums', price === 0 ? 'text-success' : 'text-text')}>{price === 0 ? x.delivery.free : show(price)}</span>
                  </span>
                  <span className="type-small text-muted">{names[k].hint}</span>
                  {price === 0 ? <span className="type-caption text-success">{freeReason}</span> : null}
                  <span className="type-small">{k === 'pickup' ? x.delivery.ready(date(eta)) : x.delivery.arrives(date(eta))}</span>
                  {left !== undefined ? <span className="type-caption text-muted">{x.delivery.within(xb.delivery.hm(left))}</span> : null}
                </span>
              </span>
            </label>
          );
        })}
      </fieldset>

      {kind === 'locker' ? (
        <section aria-label={x.delivery.lockerPick} className="flex flex-col gap-3">
          <h2 className="type-title">{x.delivery.lockerPick}</h2>
          <LockerPicker
            value={lockerId}
            invalid={error === 'locker'}
            onChange={(l) => {
              setLockerId(l.id);
              if (error === 'locker') setError(undefined);
            }}
          />
        </section>
      ) : null}

      {kind === 'pickup' ? (
        <section className="flex flex-col gap-3 rounded-skin border-skin border-line bg-surface p-4 md:p-5">
          <h2 className="type-title flex items-center gap-2">
            <Icon name="store" size="sm" className="text-accent" />
            {xb.delivery.pickupTitle}
          </h2>
          <p className="type-body">{xb.delivery.pickupAddress}</p>
          <dl className="type-small grid grid-cols-2 gap-x-4 gap-y-1 sm:max-w-sm">
            {xb.delivery.pickupHours.map((row) => (
              <div key={row.day} className="contents">
                <dt className="text-muted">{row.day}</dt>
                <dd className="tabular-nums">{row.hours}</dd>
              </div>
            ))}
          </dl>
          <p className="type-small text-muted">{xb.delivery.pickupNote}</p>
        </section>
      ) : null}

      <div className="flex flex-col gap-3">
        <div aria-live="assertive" className="min-h-6">
          {error ? (
            <p id="delivery-error" className="type-small flex items-center gap-2 text-danger">
              <Icon name="alert" size="sm" />
              {error === 'method' ? xb.delivery.choose : x.delivery.lockerNeeded}
            </p>
          ) : null}
        </div>
        <div className="flex flex-col-reverse gap-3 sm:flex-row sm:items-center sm:justify-between">
          <Link to="/checkout/address" className={buttonClass({ variant: 'ghost' })}>
            {xb.delivery.back}
          </Link>
          <Button size="lg" onClick={submit}>
            {x.delivery.next}
          </Button>
        </div>
      </div>
    </div>
  );
}
