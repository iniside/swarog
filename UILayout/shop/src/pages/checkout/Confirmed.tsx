import { Link, useParams } from 'react-router';
import { buttonClass } from '@kovan/ds/components/Button';
import { CartLine, OrderSummary } from '@kovan/ds/components/Commerce';
import type { SummaryRow } from '@kovan/ds/components/Commerce';
import { Banner } from '@kovan/ds/components/Feedback';
import { HoodMarker } from '@kovan/ds/components/Platform';
import type { SilhouetteShape } from '@kovan/ds/components/Product';
import { Timeline } from '@kovan/ds/components/Structure';
import { useAccount } from '../../api/account';
import { findVariantSync } from '../../api/catalog';
import type { Order } from '../../api/contract/orders';
import { seedLoyalty } from '../../api/mock/seed/account';
import { useOrderStore } from '../../api/orders';
import { Empty } from '../../app/StateView';
import { confirmText } from '../../features/checkout/textD';
import { OrderPointsLine } from '../../features/points/OrderPointsLine';
import { useT, useText } from '../../i18n';
import { cartMoreText } from '../../i18n/cartMore';
import { checkoutText } from '../../i18n/checkout';
import { estimateArrival, loyaltyPoints, shipDay } from '../../state/checkout';
import { useSession } from '../../state/session';
import { useSettings } from '../../state/settings';

function useDay() {
  const lang = useSettings((s) => s.lang);
  return (ms: number) => new Intl.DateTimeFormat(lang === 'pl' ? 'pl-PL' : 'en-GB', { weekday: 'long', day: 'numeric', month: 'long' }).format(ms);
}

function NextSteps({ order }: { order: Order }) {
  const d = useText(confirmText).confirmed;
  const c = useText(checkoutText).confirmed;
  const { date } = useT();
  const day = useDay();
  const kind = order.shipment.kind;
  const arrival = order.shipment.eta ?? estimateArrival(kind, order.placed_at);
  const packDay = shipDay(order.payment.confirmed_at ?? order.placed_at).getTime();
  const steps = [
    { id: 'paid', label: d.paid, state: 'done' as const, at: order.payment.confirmed_at ? date(order.payment.confirmed_at) : undefined, detail: order.payment.confirmed_at ? d.paidAt(date(order.payment.confirmed_at)) : undefined },
    { id: 'packed', label: d.packed, state: 'current' as const, detail: d.packedOn(day(packDay)) },
    ...(kind === 'pickup'
      ? [{ id: 'ready', label: d.ready, state: 'coming' as const, detail: d.expected(day(arrival)) }]
      : [
          { id: 'handed', label: d.handed, state: 'coming' as const, detail: d.handedBy(order.shipment.carrier) },
          { id: 'delivered', label: d.delivered, state: 'coming' as const, detail: d.expected(day(arrival)) },
        ]),
  ];
  return (
    <section aria-labelledby="confirmed-next" className="flex flex-col gap-4">
      <h2 id="confirmed-next" className="type-heading">
        {c.next}
      </h2>
      <Timeline steps={steps} label={d.timeline} />
      <ul className="flex flex-col gap-2 type-small text-muted">
        {c.nextSteps.map((s) => (
          <li key={s}>{s}</li>
        ))}
      </ul>
    </section>
  );
}

function Summary({ order }: { order: Order }) {
  const { t, pick, money } = useT();
  const d = useText(confirmText).confirmed;
  const p = useText(checkoutText).payment;
  const del = useText(checkoutText).delivery;
  const more = useText(cartMoreText);
  const hood = useSettings((s) => s.hood);
  const rows: SummaryRow[] = [{ label: t.cart.lines, value: money(order.totals.lines_total) }];
  if (order.totals.discount > 0) rows.push({ label: t.cart.discount, value: money(-order.totals.discount), tone: 'discount' });
  rows.push({ label: t.cart.delivery, value: order.totals.delivery === 0 ? d.free : money(order.totals.delivery) });
  const { amount_due, gift_card } = order.totals;
  rows.push({ label: d.paidWith, value: gift_card === amount_due ? more.paidByGiftCard : order.payment.method === 'blik' ? p.blik : p.card, tone: 'muted' });
  const a = order.address;
  const kind = order.shipment.kind;
  return (
    <section aria-labelledby="confirmed-summary" className="flex flex-col gap-4">
      <h2 id="confirmed-summary" className="type-heading">
        {d.summary}
      </h2>
      <ul className="flex flex-col gap-2">
        {order.lines.map((line) => {
          const shape: SilhouetteShape = findVariantSync(line.product_id)?.family.shape ?? 'tool';
          return (
            <li key={line.product_id}>
              <CartLine name={pick(line.name)} detail={pick(line.detail)} shape={shape} price={money(line.unit_price * line.quantity)} quantity={`× ${line.quantity}`} />
            </li>
          );
        })}
      </ul>
      <HoodMarker on={hood} label="erp.sale_order">
        <OrderSummary title={d.summary} rows={rows} totalLabel={t.cart.total} total={money(amount_due)} totalNote={t.cart.vatNote} after={gift_card ? [{ label: more.fromGiftCard, value: money(-gift_card) }] : undefined} />
      </HoodMarker>
      <div className="flex flex-col gap-1 rounded-skin border-skin border-line bg-surface p-4">
        <h3 className="type-title">{kind === 'pickup' ? del.pickup : d.shipTo}</h3>
        {kind === 'pickup' ? (
          <p className="type-small text-muted">{d.pickupAt}</p>
        ) : (
          <address className="type-small not-italic text-muted">
            {[a.company, a.name, a.line1, a.line2, `${a.postcode} ${a.city}`].filter(Boolean).join(', ')}
            <br />
            {`${kind === 'locker' ? del.locker : del.courier} · ${order.shipment.carrier}`}
          </address>
        )}
      </div>
    </section>
  );
}

export function Confirmed() {
  const { orderId = '' } = useParams();
  const order = useOrderStore((s) => s.orders.find((o) => o.id === orderId));
  const customer = useSession((s) => s.customer);
  const known = useAccount((s) => s.records[customer?.id ?? ''])?.loyalty;
  const c = useText(checkoutText).confirmed;
  const d = useText(confirmText).confirmed;

  if (!order) {
    return (
      <section className="mx-auto flex w-full max-w-2xl flex-col gap-6 px-4 py-16">
        <h1 className="type-display-lg">{d.notFoundTitle}</h1>
        <Empty title={d.notFoundTitle} body={d.notFoundBody} action={<Link to="/" className={buttonClass({ variant: 'primary' })}>{d.home}</Link>} />
      </section>
    );
  }

  if (order.state === 'pending') {
    return (
      <section className="mx-auto flex w-full max-w-2xl flex-col gap-6 px-4 py-16">
        <h1 className="type-display-lg">{c.notPaidTitle}</h1>
        <Banner tone="info" title={c.notPaidTitle} action={<Link to={`/checkout/confirming/${order.id}`} className={buttonClass({ variant: 'secondary', size: 'sm' })}>{c.notPaidAction}</Link>}>
          {c.notPaidBody}
        </Banner>
      </section>
    );
  }

  const signedIn = Boolean(customer && order.customer_id === customer.id);
  const { standing } = known ?? seedLoyalty(order.customer_id, order.placed_at);
  const points = { points: loyaltyPoints(order, standing), taken_back: 0, usable: false, days_after_delivery: standing.days_after_delivery };
  const email = order.email ?? customer?.email;

  return (
    <div className="mx-auto flex w-full max-w-6xl flex-col gap-12 px-4 py-12 sm:py-16">
      <header className="flex flex-col gap-4">
        <p className="type-caption text-accent">{d.eyebrow}</p>
        <h1 className="type-display-xl">{c.heading}</h1>
        <p className="type-body-lg text-muted">{email ? c.lead(email) : c.leadNoEmail}</p>
        <div className="flex flex-col gap-1">
          <span className="type-caption text-muted">{c.number}</span>
          <span className="type-display-lg text-accent">{order.number}</span>
        </div>
      </header>

      <div className="grid gap-12 lg:grid-cols-2">
        <Summary order={order} />
        <div className="flex flex-col gap-8">
          <NextSteps order={order} />
          {signedIn ? (
            <Banner tone="success" title={c.cartCleared}>
              <OrderPointsLine order={points} />
            </Banner>
          ) : (
            <section aria-labelledby="confirmed-guest" className="flex flex-col gap-3 rounded-skin border-skin border-accent bg-raised p-6">
              <h2 id="confirmed-guest" className="type-title">
                {d.guestTitle}
              </h2>
              <OrderPointsLine order={points} note={c.pointsGuest} />
              <p className="type-small text-muted">{c.guestBody}</p>
              <p className="type-small text-muted">{d.attach}</p>
              {email ? <p className="type-small text-muted">{d.emailWent(email)}</p> : null}
              <div>
                <Link to="/register" className={buttonClass({ variant: 'primary' })}>
                  {c.createAccount}
                </Link>
              </div>
            </section>
          )}
          <div className="flex flex-wrap gap-3">
            {signedIn ? (
              <Link to={`/account/orders/${order.id}`} className={buttonClass({ variant: 'primary', size: 'lg' })}>
                {c.viewOrder}
              </Link>
            ) : null}
            <Link to="/products" className={buttonClass({ variant: signedIn ? 'secondary' : 'ghost', size: 'lg' })}>
              {c.keepShopping}
            </Link>
            <Link to="/care" className={buttonClass({ variant: 'ghost', size: 'lg' })}>
              {c.care}
            </Link>
          </div>
        </div>
      </div>
    </div>
  );
}
