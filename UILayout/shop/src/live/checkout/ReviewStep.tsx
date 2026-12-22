import { useEffect, useRef, useState } from 'react';
import type { ReactNode } from 'react';
import { Link, useNavigate } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Radio } from '@kovan/ds/components/Choice';
import { Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { useI18n, useText } from '../../i18n/core';
import { useAsync } from '../../lib/useAsync';
import type { Address } from '../account/addresses';
import { useAccount } from '../account/session';
import { listDeliveryMethods, priceFor } from '../delivery';
import type { DeliveryMethod } from '../delivery';
import { localized } from '../family';
import { listPaymentProviders } from '../orders';
import { linesOf, lineName, useCartRows } from '../useCartRows';
import type { CartRows } from '../useCartRows';
import { strayAttempt, useAttempt } from './attempt';
import type { Attempt } from './attempt';
import { useDraft } from './draft';
import { CheckoutLayout, Gate, retrying, useResumed } from './Frame';
import { leave } from './leave';
import { abandonOrder, placeOrder } from './placeOrder';
import type { Outcome } from './placeOrder';
import { checkoutText } from './text';

/** The last press, as the page tells about it. */
type Told = { kind: Exclude<Outcome['kind'], 'leave' | 'order'> | 'choose' | 'cancelFailed'; total: string };

const providerName = (provider: string, fake: string) => (provider === 'fake' ? fake : provider.charAt(0).toUpperCase() + provider.slice(1));

export function ReviewStep() {
  const x = useText(checkoutText);
  const cart = useCartRows();
  const methods = useAsync(listDeliveryMethods, []);
  const { method } = useDraft();
  /** The last list read, drawn while the next one is on its way. */
  const read = useRef<DeliveryMethod[]>(undefined);
  if (methods.status === 'ready') read.current = methods.data;
  const checked = cart.check.status === 'done';
  const offered = read.current?.filter((m) => m.currency === cart.currency);
  const chosen = offered?.find((m) => m.key === method);
  const delivery = chosen ? priceFor(chosen, cart.sum) : method === null && offered?.length === 0 && checked ? null : undefined;
  return (
    <Gate step="review" cart={cart}>
      <CheckoutLayout step="review" title={x.reviewTitle} cart={cart} delivery={delivery}>
        <Review cart={cart} chosen={chosen} delivery={delivery} methods={methods} />
      </CheckoutLayout>
    </Gate>
  );
}

function Part({ title, change, to, children }: { title: string; change: string; to: string; children: ReactNode }) {
  return (
    <section aria-label={title} className="flex flex-col gap-2 border-t border-line pt-4">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <h2 className="type-title">{title}</h2>
        <Link to={to} className="focus-ring inline-flex min-h-11 items-center rounded-sm type-small underline">
          {change}
        </Link>
      </div>
      {children}
    </section>
  );
}

const written = (a: Address) => [a.recipient, a.line1, a.line2, `${a.postal_code} ${a.city}`, a.country, a.phone].filter(Boolean);

function Review({ cart, chosen, delivery, methods }: { cart: CartRows; chosen?: DeliveryMethod; delivery?: number | null; methods: { status: 'loading' | 'error' | 'ready'; reload: () => void } }) {
  const x = useText(checkoutText);
  const { lang, moneyIn } = useI18n();
  const money = (minor: number) => moneyIn(minor, cart.currency!);
  const navigate = useNavigate();
  const { status, userId } = useAccount();
  const { attempt } = useAttempt();
  const { address, email, method } = useDraft();
  const resumed = useResumed(cart);
  const providers = useAsync(listPaymentProviders, []);
  const [picked, setPicked] = useState<string>();
  const [told, setTold] = useState<Told>();
  const [busy, setBusy] = useState(false);
  const [cancelling, setCancelling] = useState(false);
  /** Ahead of `busy`, which a second click in the same moment does not see yet. */
  const running = useRef(false);
  const here = useRef(true);
  const alert = useRef<HTMLDivElement>(null);
  const firstDelivery = useRef<string>(undefined);

  useEffect(() => {
    here.current = true;
    // Back from the provider's page, the browser may show this one as it was left.
    const shown = (event: PageTransitionEvent) => {
      if (!event.persisted) return;
      running.current = false;
      setBusy(false);
    };
    window.addEventListener('pageshow', shown);
    return () => {
      here.current = false;
      window.removeEventListener('pageshow', shown);
    };
  }, []);
  useEffect(() => {
    if (told) alert.current?.focus();
  }, [told]);

  const ready = cart.check.status === 'done' && methods.status === 'ready';
  const stale = ready && delivery === undefined;
  const cost = delivery === undefined ? undefined : delivery === null ? x.noChargeShort : delivery === 0 ? x.free : money(delivery);
  if (ready) firstDelivery.current ??= cost;
  const total = cart.sum + (delivery ?? 0);

  const offered = providers.status === 'ready' ? providers.data : [];
  const held = resumed?.opened && resumed.provider && offered.includes(resumed.provider) ? resumed.provider : undefined;
  /** Opened where no payments are taken now, while another provider takes them. */
  const closed = resumed?.opened && resumed.provider && offered.length > 0 && !held ? resumed : undefined;
  const options = held ? [held] : closed ? [] : offered;
  const wanted = options.length === 1 ? options[0] : (picked ?? resumed?.provider);
  const provider = options.find((name) => name === wanted);

  async function press() {
    if (running.current) return;
    if (!provider) {
      setTold({ kind: 'choose', total: '' });
      return;
    }
    running.current = true;
    setBusy(true);
    setTold(undefined);
    const outcome = await placeOrder({ lines: linesOf(cart), method: method ?? null, total, currency: cart.currency!, provider });
    // The customer went elsewhere meanwhile; the order waits for them.
    if (!here.current) return;
    if (outcome.kind === 'leave') {
      leave(outcome.url);
      return;
    }
    running.current = false;
    setBusy(false);
    if (outcome.kind === 'order') {
      void navigate(`/orders/${encodeURIComponent(outcome.id)}`);
      return;
    }
    setTold({ kind: outcome.kind, total: money(total) });
    if (outcome.kind === 'refused') {
      cart.check.again();
      methods.reload();
    }
    if (outcome.kind === 'providers') providers.reload();
  }

  async function abandon({ orderId, userId: owner }: Attempt) {
    if (running.current) return;
    running.current = true;
    setCancelling(true);
    const outcome = await abandonOrder(orderId!, owner);
    running.current = false;
    if (!here.current) return;
    setCancelling(false);
    if (outcome.kind === 'order') void navigate(`/orders/${encodeURIComponent(outcome.id)}`);
    else setTold(outcome.kind === 'cancelFailed' ? { kind: 'cancelFailed', total: '' } : undefined);
  }

  const words = {
    choose: [x.choose, x.chooseBody],
    refused: [x.refused, x.refusedBody],
    providers: [x.providersOutcome, x.providersOutcomeBody],
    notStarted: [x.notStarted, x.notStartedBody],
    addressChanged: [x.addressChanged, x.addressChangedBody],
    addressGone: [x.addressGone, x.addressGoneBody],
    addressRefused: [x.addressRefused, x.addressRefusedBody],
    addressNeeded: [x.addressNeeded, x.addressNeededBody],
    otherUser: [x.otherUser, x.otherUserBody],
    payFailed: [x.payFailed, x.payFailedBody],
    payElsewhere: [x.payElsewhere, x.payElsewhereBody],
    cancelFailed: [x.cancelFailed, x.cancelFailedBody],
    lost: [x.lost, x.lostBody],
  }[told?.kind ?? 'lost'];
  const toAddress = told && ['addressGone', 'addressRefused', 'addressNeeded'].includes(told.kind);

  return (
    <>
      {/* The payment part says what to do when the place the payment is open at is closed. */}
      {told && !(closed && told.kind === 'payElsewhere') && (
        <div ref={alert} tabIndex={-1} className="focus-ring rounded-skin">
          <Banner
            tone={told.kind === 'choose' ? 'warning' : 'danger'}
            title={words[0]!}
            action={toAddress ? <Link to="/checkout/address" className={buttonClass({ variant: 'secondary', size: 'sm' })}>{x.toAddress}</Link> : undefined}
          >
            {words[1]}
            {told.kind === 'refused' && ready && delivery !== undefined && told.total !== money(total) && <> {x.totalWas(told.total, money(total))}</>}
          </Banner>
        </div>
      )}
      {!busy && strayAttempt(attempt, userId, linesOf(cart), method) && (
        <Banner tone="info" title={x.stray}>
          {x.strayBody}
        </Banner>
      )}
      <Part title={x.products} change={x.changeCart} to="/cart">
        <ul className="flex flex-col gap-2">
          {cart.counted.map(({ line, price }) => (
            <li key={line.productId} className="flex justify-between gap-4">
              <span>
                {lineName(line, lang)} × {line.quantity}
              </span>
              <span className="tabular-nums">{money(price * line.quantity)}</span>
            </li>
          ))}
        </ul>
      </Part>
      <Part title={x.addressStep} change={x.changeAddress} to="/checkout/address">
        {address ? (
          <>
            <address className="not-italic">
              {written(address).map((row, at) => (
                <div key={at}>{row}</div>
              ))}
            </address>
            <p>
              {x.email}: {email}
            </p>
          </>
        ) : (
          <p>{x.addressHeld}</p>
        )}
      </Part>
      <Part title={x.deliveryStep} change={x.changeDelivery} to="/checkout/delivery">
        {cost !== undefined && (
          <p>
            {chosen ? `${localized(chosen.names, lang, chosen.key)}: ${cost}` : x.noCharge} {chosen && x.days(chosen.estimatedDays)}
          </p>
        )}
        {ready && cost !== undefined && firstDelivery.current !== undefined && firstDelivery.current !== cost && <p className="text-warning">{x.deliveryWas(firstDelivery.current)}</p>}
        {methods.status === 'loading' && cost === undefined && <Skeleton className="h-12 w-full" label={x.loading} />}
        {methods.status === 'error' && (
          <Banner tone="danger" title={x.methodsFailed} action={<Button variant="secondary" onClick={retrying(methods.reload)}>{x.retry}</Button>}>
            {x.methodsFailedBody}
          </Banner>
        )}
        {stale && (
          <div role="alert">
            <Banner tone="warning" title={x.methodGone} action={<Link to="/checkout/delivery" className={buttonClass({ variant: 'secondary', size: 'sm' })}>{x.toDeliveryStep}</Link>}>
              {x.methodGoneBody}
            </Banner>
          </div>
        )}
      </Part>
      <section aria-label={x.payment} className="flex flex-col gap-3 border-t border-line pt-4">
        <h2 className="type-title">{x.payment}</h2>
        {providers.status === 'loading' && <Skeleton className="h-12 w-full" label={x.loading} />}
        {providers.status === 'error' && (
          <Banner tone="danger" title={x.providersFailed} action={<Button variant="secondary" onClick={retrying(providers.reload)}>{x.retry}</Button>}>
            {x.providersFailedBody}
          </Banner>
        )}
        {providers.status === 'ready' && offered.length === 0 && (
          <Banner tone="warning" title={x.noPayment}>
            {x.noPaymentBody}
          </Banner>
        )}
        {closed && (
          <Banner
            tone="warning"
            title={x.payGone(providerName(closed.provider!, x.payFake))}
            action={
              <Button variant="secondary" loading={cancelling} onClick={() => void abandon(closed)}>
                {x.cancelOrder}
              </Button>
            }
          >
            {x.payGoneBody}
          </Banner>
        )}
        {options.length === 1 && <p className="font-semibold">{providerName(options[0]!, x.payFake)}</p>}
        {held && <p className="type-small text-muted">{x.payOpen}</p>}
        {options.length > 1 && (
          <fieldset className="flex flex-col gap-3">
            <legend className="mb-2">{x.payWith}</legend>
            {options.map((name) => (
              <Radio key={name} name="checkout-provider" checked={provider === name} disabled={busy} onChange={() => setPicked(name)} label={providerName(name, x.payFake)} />
            ))}
          </fieldset>
        )}
        {options.length > 0 && <p className="type-small text-muted">{x.paymentBody}</p>}
      </section>
      {status === 'off' ? (
        <Banner tone="warning" title={x.noOrders}>
          {x.noOrdersBody}
        </Banner>
      ) : (
        <div className="flex flex-col items-start gap-3">
          {delivery !== undefined && (
            <p className="type-title">
              {x.total}: <span className="tabular-nums">{money(total)}</span>
            </p>
          )}
          <Button size="lg" loading={busy} disabled={!busy && !(ready && delivery !== undefined && options.length > 0)} onClick={() => void press()}>
            {x.order}
          </Button>
          <p role="status" className="type-small text-muted">
            {busy && x.ordering}
          </p>
        </div>
      )}
    </>
  );
}
