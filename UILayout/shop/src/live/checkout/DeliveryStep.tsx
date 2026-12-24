import { useEffect, useState } from 'react';
import { Link } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Radio } from '@kovan/ds/components/Choice';
import { Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { useI18n, useText } from '../../i18n/core';
import { useAsync } from '../../lib/useAsync';
import { listDeliveryMethods, priceFor } from '../delivery';
import type { DeliveryMethod } from '../delivery';
import { localized } from '../family';
import { deliveryWith, useCartPricing } from '../useCartPricing';
import { useCartRows } from '../useCartRows';
import { setDraft, useDraft } from './draft';
import { CheckoutLayout, Gate, retrying, useResumed } from './Frame';
import { checkoutText } from './text';

export function DeliveryStep() {
  const x = useText(checkoutText);
  const cart = useCartRows();
  const methods = useAsync(listDeliveryMethods, []);
  const { method } = useDraft();
  const offered = methods.status === 'ready' ? methods.data.filter((m) => m.currency === cart.currency) : undefined;
  const chosen = offered?.find((m) => m.key === method);
  // Until the check answers, the currency is the stored one and may not be the order's.
  const confirmed = cart.check.status === 'done';
  const none = offered?.length === 0;
  // The server takes an order without a method only when none is on in its currency (D3).
  const byPage = none ? (confirmed ? null : undefined) : chosen && priceFor(chosen, cart.sum);
  const pricing = useCartPricing(cart, { method, offered: chosen?.key, waiting: methods.status === 'loading', reread: methods.reload });
  const delivery = deliveryWith(pricing, method, byPage);
  /** An order that holds its address is not asked for it again while its method is kept. */
  const resumed = useResumed(cart);
  const next = resumed ? { to: '/checkout/review', label: x.review } : { to: '/checkout/address', label: x.toAddressStep };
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
        {offered && (confirmed || !none) && <Methods offered={offered} sum={pricing.price?.listTotal ?? cart.sum} confirmed={confirmed} />}
        <div className="flex flex-wrap items-start justify-between gap-3">
          <Link to="/cart" className={buttonClass({ variant: 'ghost' })}>
            {x.toCart}
          </Link>
          {delivery !== undefined ? (
            <Link to={next.to} className={buttonClass({ variant: 'primary', size: 'lg' })}>
              {next.label}
            </Link>
          ) : (
            <div className="flex flex-col items-end gap-2">
              <Button size="lg" disabled aria-describedby="address-needs">
                {next.label}
              </Button>
              <p id="address-needs" className="max-w-prose type-small text-muted">
                {x.addressNeedsMethod}
              </p>
            </div>
          )}
        </div>
      </CheckoutLayout>
    </Gate>
  );
}

function Methods({ offered, sum, confirmed }: { offered: DeliveryMethod[]; sum: number; confirmed: boolean }) {
  const x = useText(checkoutText);
  const { lang, moneyIn } = useI18n();
  const { method } = useDraft();
  // Kept while it is still offered; a single method needs no picking.
  const next = offered.length === 0 ? null : offered.some((m) => m.key === method) ? method : offered.length === 1 ? offered[0]!.key : undefined;
  const [gone, setGone] = useState(false);
  useEffect(() => {
    if (!confirmed || next === method) return;
    if (method !== undefined) setGone(true);
    setDraft({ method: next });
  }, [confirmed, next, method]);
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
        <p>{x.noCharge}</p>
      </>
    );
  return (
    <>
      {notice}
      <fieldset className="flex flex-col gap-3">
        <legend className="mb-2 type-title">{x.methods}</legend>
        {offered.map((m) => {
          const price = priceFor(m, sum);
          const free = m.freeFrom === undefined || m.price === 0 ? '' : price === 0 ? x.reached : `${x.freeFrom(moneyIn(m.freeFrom, m.currency))} ${x.missing(moneyIn(m.freeFrom - sum, m.currency))}`;
          return (
            <Radio
              key={m.key}
              name="checkout-delivery"
              checked={method === m.key}
              onChange={() => setDraft({ method: m.key })}
              label={`${localized(m.names, lang, m.key)}: ${price === 0 ? x.free : moneyIn(price, m.currency)}`}
              hint={[x.days(m.estimatedDays), free].filter(Boolean).join(' ')}
            />
          );
        })}
      </fieldset>
    </>
  );
}
