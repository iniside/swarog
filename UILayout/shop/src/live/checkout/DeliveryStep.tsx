import { useEffect, useState } from 'react';
import { Link } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Radio } from '@kovan/ds/components/Choice';
import { Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { useI18n, useText } from '../../i18n/core';
import { useAsync } from '../../lib/useAsync';
import { isLocker, listDeliveryMethods, offeredIn, priceFor } from '../delivery';
import type { DeliveryMethod } from '../delivery';
import { localized } from '../family';
import { approvalText } from '../approvalText';
import { companyText } from '../companyText';
import { useCheckoutPaths, useRequestOrder } from '../requestOrder';
import { deliveryWith, useCartPricing } from '../useCartPricing';
import { useCartRows } from '../useCartRows';
import { pickLocker, pickMethod, useDraft } from './draft';
import { CheckoutLayout, Gate, retrying, useResumed } from './Frame';
import { LockerCard, LockerSearch } from './LockerSearch';
import { lockerText } from './lockerText';
import { checkoutText } from './text';

export function DeliveryStep() {
  const x = useText(checkoutText);
  const p = useText(lockerText);
  const cart = useCartRows();
  const { start, products } = useCheckoutPaths();
  const request = useRequestOrder();
  const a = useText(approvalText).order;
  const methods = useAsync(listDeliveryMethods, []);
  const { method, toLocker, locker } = useDraft();
  const { offered, others } = methods.status === 'ready' ? offeredIn(methods.data, cart.currency) : { offered: undefined, others: false };
  const chosen = offered?.find((m) => m.key === method);
  // Until the check answers, the currency is the stored one and may not be the order's.
  const confirmed = cart.check.status === 'done';
  const none = offered?.length === 0 && !others;
  // The server takes an order without a method only when none is on in its currency (D3).
  const byPage = none ? (confirmed ? null : undefined) : chosen && priceFor(chosen, cart.sum);
  const pricing = useCartPricing(cart, { method, offered: chosen?.key, waiting: methods.status === 'loading', reread: methods.reload });
  const delivery = deliveryWith(pricing, method, byPage);
  /** An order that holds its address is not asked for it again while its method is kept. */
  const resumed = useResumed(cart);
  const lockerMissing = (toLocker || isLocker(chosen)) && !locker && !resumed;
  const next = resumed ? { to: `${start}/review`, label: x.review } : { to: `${start}/address`, label: x.toAddressStep };
  return (
    <Gate step="delivery" cart={cart}>
      <CheckoutLayout step="delivery" title={x.deliveryTitle} cart={cart} pricing={pricing} delivery={delivery}>
        {(methods.status === 'loading' || (none && cart.check.status === 'checking')) && <Skeleton className="h-40 w-full" label={x.loading} />}
        {methods.status === 'error' && (
          <div role="alert">
            <Banner tone="danger" title={x.methodsFailed} action={<Button variant="secondary" onClick={retrying(methods.reload)}>{x.retry}</Button>}>
              {x.methodsFailedBody}
            </Banner>
          </div>
        )}
        {offered && (confirmed || !none) && <Methods offered={offered} others={others} sum={pricing.price?.listTotal ?? (pricing.companyId === undefined ? cart.sum : undefined)} forCompany={pricing.companyId !== undefined} confirmed={confirmed} />}
        {isLocker(chosen) && (
          <section aria-labelledby="locker-title" className="flex flex-col gap-4 border-t border-line pt-4">
            <h2 id="locker-title" className="type-title">
              {p.title}
            </h2>
            {resumed && !locker && <p>{p.held}</p>}
            <LockerSearch chosen={locker} onPick={pickLocker} />
            {locker && (
              <section aria-labelledby="locker-chosen" className="flex flex-col gap-2 rounded-skin border-skin border-line bg-surface p-4">
                <h3 id="locker-chosen" className="type-small text-muted">
                  {p.chosen}
                </h3>
                <LockerCard locker={locker} />
              </section>
            )}
          </section>
        )}
        <div className="flex flex-wrap items-start justify-between gap-3">
          <Link to={products} className={buttonClass({ variant: 'ghost' })}>
            {request ? a.toProducts : x.toCart}
          </Link>
          {delivery !== undefined && !lockerMissing ? (
            <Link to={next.to} className={buttonClass({ variant: 'primary', size: 'lg' })}>
              {next.label}
            </Link>
          ) : (
            <div className="flex flex-col items-end gap-2">
              <Button size="lg" disabled aria-describedby="address-needs">
                {next.label}
              </Button>
              <p id="address-needs" className="max-w-prose type-small text-muted">
                {delivery !== undefined ? p.needsLocker : x.addressNeedsMethod}
              </p>
            </div>
          )}
        </div>
      </CheckoutLayout>
    </Gate>
  );
}

/** `others`: the shop also has methods this page cannot take an order for. `sum` is absent while the company's prices are not known. */
function Methods({ offered, others, sum, forCompany, confirmed }: { offered: DeliveryMethod[]; others: boolean; sum?: number; forCompany: boolean; confirmed: boolean }) {
  const x = useText(checkoutText);
  const y = useText(companyText);
  const p = useText(lockerText);
  const { lang, moneyIn } = useI18n();
  const { method, toLocker = false } = useDraft();
  // Kept while it is still offered; a single method needs no picking.
  const next = offered.length === 0 ? (others ? undefined : null) : offered.some((m) => m.key === method) ? method : offered.length === 1 ? offered[0]!.key : undefined;
  const nextToLocker = isLocker(offered.find((m) => m.key === next));
  const [gone, setGone] = useState(false);
  useEffect(() => {
    if (!confirmed || (next === method && nextToLocker === toLocker)) return;
    if (method !== undefined && next !== method) setGone(true);
    pickMethod(next, nextToLocker);
  }, [confirmed, next, method, nextToLocker, toLocker]);
  const notice = gone && (
    <div role="alert">
      <Banner tone="warning" title={x.methodGone}>
        {x.methodGoneBody}
      </Banner>
    </div>
  );

  if (offered.length === 0)
    return (
      <>
        {notice}
        {others ? (
          <Banner tone="warning" title={p.methodsUnknown}>
            {p.methodsUnknownBody}
          </Banner>
        ) : (
          <p>{x.noCharge}</p>
        )}
      </>
    );
  return (
    <>
      {notice}
      <fieldset className="flex flex-col gap-3">
        <legend className="mb-2 type-title">{x.methods}</legend>
        {offered.map((m) => {
          const price = sum === undefined ? m.price : priceFor(m, sum);
          const free =
            m.freeFrom === undefined || m.price === 0 ? '' : price === 0 ? x.reached : [x.freeFrom(moneyIn(m.freeFrom, m.currency)), sum !== undefined && x.missing(moneyIn(m.freeFrom - sum, m.currency))].filter(Boolean).join(' ');
          const amount = moneyIn(price, m.currency);
          return (
            <Radio
              key={m.key}
              name="checkout-delivery"
              checked={method === m.key}
              onChange={() => pickMethod(m.key, isLocker(m))}
              label={`${localized(m.names, lang, m.key)}: ${price === 0 ? x.free : forCompany ? y.gross(amount) : amount}`}
              hint={[x.days(m.estimatedDays), free].filter(Boolean).join(' ')}
            />
          );
        })}
      </fieldset>
    </>
  );
}
