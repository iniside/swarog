/** What the checkout's pages share: who may see them, the steps, the cart's summary and the focus. */
import { useEffect, useRef } from 'react';
import type { ReactNode } from 'react';
import { Link, Navigate } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { CheckoutSteps } from '@kovan/ds/components/Checkout';
import type { CheckoutStep } from '@kovan/ds/components/Checkout';
import { OrderSummary } from '@kovan/ds/components/Commerce';
import { Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { useI18n, useText } from '../../i18n/core';
import { isOrderEmail } from '../account/rules';
import { session, useAccount } from '../account/session';
import { cartText } from '../cartText';
import { localized } from '../family';
import { lineDetail, priceChanged } from '../useCartRows';
import type { CartRows } from '../useCartRows';
import { useDraft } from './draft';
import { checkoutText } from './text';

export type Step = 'address' | 'delivery';

const HEADING = 'checkout-heading';

/** A retry whose button leaves the page with the error: the focus goes to the heading first. */
export const retrying = (retry: () => void) => () => {
  document.getElementById(HEADING)?.focus();
  retry();
};

/** The page's heading takes the focus and names the document, so a step change is announced. */
export function StepHeading({ title }: { title: string }) {
  const x = useText(checkoutText);
  const heading = useRef<HTMLHeadingElement>(null);
  useEffect(() => heading.current?.focus(), []);
  useEffect(() => {
    const before = document.title;
    document.title = `${title} · ${x.checkout} · ${before}`;
    return () => {
      document.title = before;
    };
  }, [title, x.checkout]);
  return (
    <h1 id={HEADING} ref={heading} tabIndex={-1} className="focus-ring w-fit type-display-lg">
      {title}
    </h1>
  );
}

/** Who is visiting, once that is known; until then, or when the server did not say, what to draw instead. */
export function Known({ children }: { children: ReactNode }) {
  const x = useText(checkoutText);
  const { status } = useAccount();
  if (status === 'checking') return <Skeleton className="h-64 w-full" label={x.loading} />;
  if (status === 'unreachable') {
    return (
      <Banner tone="danger" title={x.down} action={<Button variant="secondary" onClick={() => void session.retry()}>{x.retry}</Button>}>
        {x.downBody}
      </Banner>
    );
  }
  return <>{children}</>;
}

/** Opened without what comes before it, a step leads back to the first missing thing. */
export function Gate({ step, cart, children }: { step: Step; cart: CartRows; children: ReactNode }) {
  const { status } = useAccount();
  const { guest, email, address } = useDraft();
  if (cart.rows.length === 0 || (cart.check.status === 'done' && cart.blocked)) return <Navigate to="/cart" replace />;
  return (
    <Known>
      {status === 'signedOut' && !guest ? (
        <Navigate to="/checkout" replace />
      ) : step === 'delivery' && !(address && email && isOrderEmail(email)) ? (
        <Navigate to="/checkout/address" replace />
      ) : (
        children
      )}
    </Known>
  );
}

/** `delivery` is its price, null when the shop charges none, and absent while it is not chosen. */
export function CheckoutLayout({ step, title, cart, delivery, children }: { step: Step; title: string; cart: CartRows; delivery?: number | null; children: ReactNode }) {
  const x = useText(checkoutText);
  const words = useText(cartText);
  const { lang, moneyIn } = useI18n();
  const money = (minor: number) => moneyIn(minor, cart.currency!);
  // Said here: the check has written the cart, so the cart page opened next has nothing to compare with.
  const changes = cart.rows.flatMap((row) => {
    const lowered = cart.check.lowered[row.line.productId];
    const notes = [priceChanged(row) && words.priceWas(moneyIn(row.was!.price, row.was!.currency)), lowered !== undefined && words.lowered(lowered)].filter(Boolean);
    const name = [localized(row.line.names, lang, row.line.name), lineDetail(row.line, lang)].filter(Boolean).join(', ');
    return notes.length ? [{ id: row.line.productId, text: `${name}: ${notes.join(' ')}` }] : [];
  });
  const steps: CheckoutStep[] = [
    {
      id: 'address',
      label: x.addressStep,
      state: step === 'address' ? 'current' : 'done',
      node:
        step === 'address' ? undefined : (
          <Link to="/checkout/address" className="focus-ring inline-flex min-h-11 items-center rounded-sm underline">
            {x.addressStep}
          </Link>
        ),
    },
    { id: 'delivery', label: x.deliveryStep, state: step === 'delivery' ? 'current' : 'coming' },
    { id: 'review', label: x.reviewStep, state: 'coming' },
  ];
  const rows = [
    ...cart.counted.map(({ line, price }) => ({
      label: `${[localized(line.names, lang, line.name), lineDetail(line, lang)].filter(Boolean).join(', ')} × ${line.quantity}`,
      value: money(price * line.quantity),
    })),
    {
      label: x.delivery,
      value: delivery === undefined ? x.deliveryLater : delivery === null ? x.noChargeShort : delivery === 0 ? x.free : money(delivery),
      ...(delivery === undefined && { tone: 'muted' as const }),
    },
  ];
  return (
    <div className="flex flex-col gap-8">
      <CheckoutSteps label={x.steps} steps={steps} />
      <div className="grid gap-8 lg:grid-cols-3">
        <div className="flex min-w-0 flex-col gap-6 lg:col-span-2">
          <StepHeading title={title} />
          <div aria-live="polite" className="flex flex-col gap-3">
            {cart.check.status === 'failed' && (
              <Banner tone="warning" title={x.checkFailed} action={<Button variant="secondary" size="sm" onClick={retrying(cart.check.again)}>{x.retry}</Button>} />
            )}
            {changes.length > 0 && (
              <Banner tone="warning" title={x.changed} action={<Link to="/cart" className={buttonClass({ variant: 'secondary', size: 'sm' })}>{x.toCart}</Link>}>
                <ul>
                  {changes.map((change) => (
                    <li key={change.id}>{change.text}</li>
                  ))}
                </ul>
              </Banner>
            )}
          </div>
          {children}
        </div>
        <div>
          <OrderSummary title={x.summary} rows={rows} totalLabel={delivery === undefined ? x.sum : x.total} total={money(cart.sum + (delivery ?? 0))} />
        </div>
      </div>
    </div>
  );
}
