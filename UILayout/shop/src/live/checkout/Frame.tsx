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
import { lineKey } from '../cart';
import { extraName, fullName } from '../CartExtras';
import { cartText } from '../cartText';
import { useCompany } from '../company';
import { BuyingFor, CompanyCartNotice, useNetGross } from '../CompanyParts';
import { companyText } from '../companyText';
import { CodeNotice } from '../CodePanel';
import { codeText } from '../codeText';
import { extrasText } from '../extrasText';
import { useCheckoutPaths, useRequestOrder } from '../requestOrder';
import { setRows, setText } from '../setText';
import { pieceOf, refusedExtras, useCartCode } from '../useCartPricing';
import type { Pricing } from '../useCartPricing';
import { linesOf, lineName, priceChanged } from '../useCartRows';
import type { CartRows } from '../useCartRows';
import { sameOrder, useAttempt } from './attempt';
import { setDraft, useDraft } from './draft';
import { checkoutText } from './text';

const STEPS = ['delivery', 'address', 'review'] as const;
export type Step = (typeof STEPS)[number];

const HEADING = 'checkout-heading';

export const focusHeading = () => document.getElementById(HEADING)?.focus();

/** A retry whose button leaves the page with the error: the focus goes to the heading first. */
export const retrying = (retry: () => void) => () => {
  focusHeading();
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

/** The order of exactly this cart, code, method and company that this user has sent and that already holds its address and locker. */
export function useAddressed(cart: CartRows) {
  const { attempt } = useAttempt();
  const { userId } = useAccount();
  const { method } = useDraft();
  const code = useCartCode();
  const { companyId } = useCompany();
  const requestId = useRequestOrder()?.id;
  return attempt?.addressed && attempt.userId === userId && sameOrder(attempt, { lines: linesOf(cart), method, code, companyId, requestId }) ? attempt : undefined;
}

/**
 * That order while no other address, email, locker or present is begun here: a change counts from the first keystroke or
 * pick, and is passed only by sending it on from the address step.
 */
export function useResumed(cart: CartRows) {
  const attempt = useAddressed(cart);
  const { address, email, typed, savedId, locker, present } = useDraft();
  const unsent = !address && [typed, savedId, email, locker, present].some((part) => part !== undefined);
  return unsent ? undefined : attempt;
}

/** Opened without what comes before it, a step leads back to the first missing thing. */
export function Gate({ step, cart, children }: { step: Step; cart: CartRows; children: ReactNode }) {
  const { status } = useAccount();
  const { guest, email, address, method, toLocker, locker } = useDraft();
  const resumed = useResumed(cart);
  const { start, products } = useCheckoutPaths();
  // An order that holds its locker does not tell this page which one, and a contact is sent only with it.
  const lockerMissing = toLocker && !locker && !(step === 'review' && resumed);
  if (cart.rows.length === 0 || (cart.check.status === 'done' && cart.blocked)) return <Navigate to={products} replace />;
  return (
    <Known>
      {status === 'signedOut' && !guest ? (
        <Navigate to={start} replace />
      ) : step !== 'delivery' && (method === undefined || lockerMissing) ? (
        <Navigate to={`${start}/delivery`} replace />
      ) : step === 'review' && !(address && email && isOrderEmail(email)) && !resumed ? (
        <Navigate to={`${start}/address`} replace />
      ) : (
        children
      )}
    </Known>
  );
}

/** `delivery` is its price, null when the shop charges none, and absent while it is not chosen. */
export function CheckoutLayout({ step, title, cart, pricing, delivery, children }: { step: Step; title: string; cart: CartRows; pricing: Pricing; delivery?: number | null; children: ReactNode }) {
  const x = useText(checkoutText);
  const words = useText(cartText);
  const k = useText(codeText);
  const s = useText(setText);
  const y = useText(companyText);
  const e = useText(extrasText);
  const { lang, moneyIn } = useI18n();
  const { start, products } = useCheckoutPaths();
  const requestId = useRequestOrder()?.id;
  useEffect(() => {
    if (useDraft.getState().requestId !== requestId) setDraft({ requestId });
  }, [requestId]);
  const { code, price, companyId } = pricing;
  const forCompany = companyId !== undefined;
  const both = useNetGross(price?.currency ?? cart.currency);
  const money = (minor: number) => moneyIn(minor, price?.currency ?? cart.currency!);
  // Said here: the check has written the cart, so the cart page opened next has nothing to compare with.
  const changes = cart.rows.flatMap((row) => {
    const lowered = cart.check.lowered[lineKey(row.line)];
    const notes = [!forCompany && !pricing.kept && priceChanged(row) && words.priceWas(moneyIn(row.was!.price, row.was!.currency)), lowered !== undefined && words.lowered(lowered)].filter(Boolean);
    return notes.length ? [{ id: lineKey(row.line), text: `${fullName(row.line, lang)}: ${notes.join(' ')}` }] : [];
  });
  const extrasInWay = refusedExtras(pricing, cart);
  const labels = { delivery: x.deliveryStep, address: x.addressStep, review: x.reviewStep };
  const steps = STEPS.map((id, at): CheckoutStep => {
    const state = at === STEPS.indexOf(step) ? 'current' : at < STEPS.indexOf(step) ? 'done' : 'coming';
    const link = (
      <Link to={`${start}/${id}`} className="focus-ring inline-flex min-h-11 items-center rounded-sm underline">
        {labels[id]}
      </Link>
    );
    return { id, label: labels[id], state, node: state === 'done' ? link : undefined };
  });
  /** The server has no quote, so the page adds up by itself. */
  const own = pricing.status === 'none';
  const asking = !price && pricing.status === 'asking';
  const unknown = asking ? k.counting : '—';
  const discounts = price
    ? [...setRows(price.sets, s, lang, money), ...(price.code ? [{ label: k.discount(price.code), value: `−${money(price.takenOff)}`, tone: 'discount' as const }] : [])]
    : [];
  const extrasTotal = price?.extrasTotal ?? 0;
  const total = forCompany
    ? { label: delivery === undefined ? y.sumGross : y.toPay, amount: !price ? unknown : money(delivery === undefined ? price.productsTotal : price.total) }
    : price
    ? delivery === undefined
      ? { label: extrasTotal > 0 ? e.sumWith : price.code ? k.sumWith : discounts.length > 0 ? s.sumWith : x.sum, amount: money(price.productsTotal + extrasTotal) }
      : { label: x.total, amount: money(price.total) }
    : { label: delivery === undefined ? x.sum : x.total, amount: own ? money(cart.sum + (delivery ?? 0)) : unknown };
  /** The VAT is that of the quote's total, so it is told only under that amount. */
  const vat = price?.vat !== undefined && (delivery !== undefined || price.productsTotal + extrasTotal === price.total) ? x.vatIncluded(money(price.vat)) : undefined;
  const inSets = (key: string) => (price?.inSets?.[key] ?? []).map((one) => `${one.quantity} × ${s.tag(one.percent)}`).join(', ');
  const rows = [
    // The review page lists the products itself.
    ...(step === 'review'
      ? price || own
        ? [price?.company ? { label: y.sumGross, value: money(price.productsTotal) } : { label: x.sum, value: money(price?.listTotal ?? cart.sum) }]
        : []
      : cart.counted.map((row) => {
          const key = lineKey(row.line);
          const sets = inSets(key);
          const amounts = price?.company?.lines[key];
          if (forCompany) return { label: `${fullName(row.line, lang)} × ${row.line.quantity}`, value: amounts ? both(amounts.netTotal, amounts.total) : unknown };
          return { label: `${fullName(row.line, lang)} × ${row.line.quantity}${sets && ` (${sets})`}`, value: money(pieceOf(pricing, row).price * row.line.quantity) };
        })),
    ...discounts,
    ...(extrasTotal > 0 ? [{ label: e.row, value: money(extrasTotal) }] : []),
    ...(asking && code !== undefined ? [{ label: k.discount(code), value: k.counting, tone: 'muted' as const }] : []),
    {
      label: x.delivery,
      value: delivery === undefined ? x.deliveryLater : delivery === null ? x.noChargeShort : forCompany && !price ? unknown : delivery === 0 ? x.free : price?.company ? both(price.company.deliveryNet, delivery) : money(delivery),
      ...(delivery === undefined && { tone: 'muted' as const }),
    },
    ...(vat !== undefined && price?.company?.net !== undefined ? [{ label: y.netTotal, value: money(price.company.net) }] : []),
  ];
  return (
    <div className="flex flex-col gap-8">
      <CheckoutSteps label={x.steps} steps={steps} />
      <div className="grid gap-8 lg:grid-cols-3">
        <div className="flex min-w-0 flex-col gap-6 lg:col-span-2">
          <StepHeading title={title} />
          <BuyingFor />
          <div aria-live="polite" className="flex flex-col gap-3">
            {cart.check.status === 'failed' && (
              <Banner tone="warning" title={x.checkFailed} action={<Button variant="secondary" size="sm" onClick={retrying(cart.check.again)}>{x.retry}</Button>} />
            )}
            {changes.length > 0 && (
              <Banner tone="warning" title={x.changed} action={<Link to={products} className={buttonClass({ variant: 'secondary', size: 'sm' })}>{x.toCart}</Link>}>
                <ul>
                  {changes.map((change) => (
                    <li key={change.id}>{change.text}</li>
                  ))}
                </ul>
              </Banner>
            )}
            {extrasInWay.length > 0 && (
              <Banner tone="warning" title={e.blocked} action={<Link to={products} className={buttonClass({ variant: 'secondary', size: 'sm' })}>{x.toCart}</Link>}>
                <ul>
                  {extrasInWay.map(({ line, extra, reason }) => (
                    <li key={`${lineKey(line)} ${extra.key}`}>
                      {lineName(line, lang)}, {extraName(extra, lang)}: {e.refused[reason] ?? e.refusedOther}
                    </li>
                  ))}
                </ul>
              </Banner>
            )}
            {forCompany ? <CompanyCartNotice pricing={pricing} cart={cart} refocus={focusHeading} /> : <CodeNotice pricing={pricing} currency={cart.currency} refocus={focusHeading} />}
          </div>
          {children}
        </div>
        <div>
          <OrderSummary title={x.summary} rows={rows} totalLabel={total.label} total={total.amount} totalNote={vat} />
        </div>
      </div>
    </div>
  );
}
