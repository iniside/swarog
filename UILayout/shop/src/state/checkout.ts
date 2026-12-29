import { checkoutApi, createSession, getSession, markSoldOut, patchSession, useSessionStore } from '../api/checkout';
import type { Standing } from '../api/contract/account';
import type { CheckoutItem, CheckoutSession, DeliveryChoice, PaymentOutcome, StartInput } from '../api/contract/checkout';
import type { Address, DeliveryKind, Order, PaymentMethod } from '../api/contract/orders';
import { seedLine, trackingFor } from '../api/mock/seed/orders';
import { findOrder, nextOrderId, patchOrder, putOrder, withHistory } from '../api/orders';
import { pieceGross } from '../features/b2b/pricing';
import { quote, useCart } from './cart';
import { clock } from './clock';
import { emit } from './hood';
import { useSession } from './session';
import { useSettings } from './settings';

export function useCurrentCheckout(): CheckoutSession | undefined {
  return useSessionStore((s) => (s.current ? s.sessions[s.current] : undefined));
}

export function useCheckoutById(id?: string): CheckoutSession | undefined {
  return useSessionStore((s) => (id ? s.sessions[id] : undefined));
}

export function reservableItems(session: CheckoutSession): CheckoutItem[] {
  return session.items.filter((i) => !session.unavailable.includes(i.product_id) && !session.gone.includes(i.product_id));
}

export function checkoutQuote(session: CheckoutSession, delivery = session.delivery?.price ?? 0) {
  return quote(reservableItems(session), session.promo, delivery, session.b2b, session.gift_card);
}

/** What a paid order brings: the whole zł paid without the delivery, at the rate of the customer's level. A company's order brings none. */
export function loyaltyPoints({ totals, address }: Order, { levels, level }: Standing) {
  const paid = Math.floor(Math.max(0, totals.amount_due - totals.delivery) / 100);
  return address.vat_id ? 0 : Math.floor((paid * levels[level]!.points_per_100_zl) / 100);
}

function startInput(): StartInput {
  const cart = useCart.getState();
  const session = useSession.getState();
  return {
    items: cart.items.map((i) => ({ ...i })),
    email: session.customer?.email ?? session.guestEmail ?? '',
    customer_id: session.customer?.id,
    promo: cart.promo,
    gift_card: cart.giftCard,
    b2b: useSettings.getState().view === 'b2b',
    gift: cart.gift,
    gift_message: cart.giftMessage,
    deliver_on: cart.giftDate,
  };
}

function announceStart(session: CheckoutSession) {
  emit({ name: 'checkout.started', plain: { en: 'Checkout started', pl: 'Rozpoczęto zamówienie' }, source: 'shop', destination: 'swarog', path: ['shop', 'swarog'], payload: { checkout_id: session.id, items: session.items.length }, proposed: false });
  emit({ name: 'erp.stock_reserved', plain: { en: 'The warehouse holds the items for 35 minutes', pl: 'Magazyn trzyma produkty przez 35 minut' }, source: 'swarog', destination: 'odoo', path: ['shop', 'swarog', 'odoo'], payload: { checkout_id: session.id, expires_at: new Date(session.expires_at).toISOString(), lines: session.items.map((i) => ({ product_id: i.product_id, quantity: i.quantity, reserved: !session.unavailable.includes(i.product_id) })) }, proposed: false });
}

export async function startCheckout(): Promise<CheckoutSession> {
  const session = await checkoutApi.start(startInput());
  announceStart(session);
  return session;
}

export function openCheckoutNow(): CheckoutSession {
  const session = createSession(startInput());
  announceStart(session);
  return session;
}

function current(id?: string): CheckoutSession {
  const session = getSession(id);
  if (!session) throw new Error('No checkout in progress');
  return session;
}

export function setAddress(address: Address, extra: { recipient?: Address; deliver_on?: string; gift_message?: string } = {}, id?: string) {
  const session = current(id);
  patchSession(session.id, { address, recipient: extra.recipient, deliver_on: extra.deliver_on ?? session.deliver_on, gift_message: extra.gift_message ?? session.gift_message });
  emit({ name: 'checkout.address_set', plain: { en: 'Delivery address saved on the order', pl: 'Adres dostawy zapisany w zamówieniu' }, source: 'shop', destination: 'swarog', path: ['shop', 'swarog'], payload: { checkout_id: session.id, city: (extra.recipient ?? address).city, company: Boolean(address.vat_id) }, proposed: false });
}

export function setDelivery(choice: DeliveryChoice, id?: string) {
  const session = current(id);
  const before = session.delivery;
  // An address given for a courier is none for a locker, and the other way round.
  const other = before !== undefined && (before.locker_id !== choice.locker_id);
  patchSession(session.id, { delivery: choice, ...(other && { address: undefined }) });
  emit({ name: 'checkout.delivery_set', plain: { en: 'Delivery method chosen', pl: 'Wybrano sposób dostawy' }, source: 'shop', destination: 'swarog', path: ['shop', 'swarog'], payload: { checkout_id: session.id, ...choice, eta: new Date(choice.eta).toISOString() }, proposed: false });
}

export function setPaymentMethod(method: PaymentMethod, id?: string) {
  patchSession(current(id).id, { method });
}

const CUTOFF_HOUR = 14;

function nextWorkday(d: Date) {
  const next = new Date(d);
  do next.setDate(next.getDate() + 1);
  while (next.getDay() === 0 || next.getDay() === 6);
  return next;
}

export function shipDay(now = clock.now()): Date {
  const d = new Date(now);
  const weekend = d.getDay() === 0 || d.getDay() === 6;
  return weekend || d.getHours() >= CUTOFF_HOUR ? nextWorkday(d) : d;
}

export function estimateArrival(kind: DeliveryKind, now = clock.now()): number {
  const ship = shipDay(now);
  const arrive = kind === 'pickup' ? ship : nextWorkday(ship);
  arrive.setHours(kind === 'pickup' ? 15 : 12, 0, 0, 0);
  return arrive.getTime();
}

export function cutoffLeft(now = clock.now()): number | undefined {
  const d = new Date(now);
  if (d.getDay() === 0 || d.getDay() === 6 || d.getHours() >= CUTOFF_HOUR) return undefined;
  const cut = new Date(d);
  cut.setHours(CUTOFF_HOUR, 0, 0, 0);
  return cut.getTime() - now;
}

const timers = new Map<string, number[]>();

function later(orderId: string, ms: number, fn: () => void) {
  const list = timers.get(orderId) ?? [];
  list.push(window.setTimeout(fn, ms));
  timers.set(orderId, list);
}

function stopTimers(orderId: string) {
  for (const id of timers.get(orderId) ?? []) window.clearTimeout(id);
  timers.delete(orderId);
}

function buildOrder(session: CheckoutSession, method: PaymentMethod): Order {
  const items = reservableItems(session);
  const q = checkoutQuote(session);
  const services = q.adjustments.filter((a) => a.code === 'services').reduce((s, a) => s + a.amount, 0);
  const discount = -q.adjustments.filter((a) => a.amount < 0).reduce((s, a) => s + a.amount, 0);
  const kind = session.delivery?.kind ?? 'courier';
  const now = clock.now();
  const id = nextOrderId();
  return {
    id,
    number: `KV-${id.slice(2)}`,
    customer_id: session.customer_id ?? `guest:${session.email}`,
    email: session.email,
    checkout_id: session.id,
    placed_at: now,
    state: 'pending',
    shipment: { state: 'awaiting', kind, carrier: session.delivery?.carrier ?? 'DPD', locker_id: session.delivery?.locker_id, eta: session.delivery?.eta, events: [] },
    lines: items.map((i) => {
      const line = seedLine(i.product_id, i.quantity, { engraving: i.engraving, gift_wrap: i.gift_wrap });
      return session.b2b ? { ...line, unit_price: pieceGross(line.unit_price, i.quantity) } : line;
    }),
    totals: { lines_total: q.lines_total + services, discount, delivery: q.delivery, amount_due: q.amount_due, ...(q.gift_card > 0 && { gift_card: q.gift_card }), amount_paid: 0, amount_refunded: 0 },
    payment: { method, provider_ref: `pi_3Q${Math.random().toString(36).slice(2, 12)}` },
    address: session.recipient ?? session.address ?? { name: '', line1: '', postcode: '', city: '', country: 'PL', phone: '' },
    gift: session.gift ? { message: session.gift_message, deliver_on: session.deliver_on ? Date.parse(session.deliver_on) : undefined, hide_prices: true, recipient: session.recipient } : undefined,
    history: [{ at: now, label: { en: 'Order placed', pl: 'Zamówienie złożone' }, technical: 'order.placed' }],
  };
}

export function submitPayment(method: PaymentMethod, outcome: PaymentOutcome, checkoutId?: string): string {
  const session = current(checkoutId);
  const existing = session.order_id ? findOrder(session.order_id) : undefined;
  let order: Order;
  if (existing && existing.state === 'pending') {
    order = withHistory({ ...existing, payment: { ...existing.payment, method, failure: undefined } }, { at: clock.now(), label: { en: 'Payment tried again', pl: 'Ponowna próba płatności' }, technical: 'payment.retried' });
  } else {
    order = buildOrder(session, method);
  }
  putOrder(order);
  patchSession(session.id, { order_id: order.id, outcome, method });
  emit({ name: 'payment.authorised', plain: { en: method === 'blik' ? 'BLIK code accepted by the provider' : 'Card details accepted by the provider', pl: method === 'blik' ? 'Operator przyjął kod BLIK' : 'Operator przyjął dane karty' }, source: 'stripe', destination: 'stripe', path: ['stripe'], payload: { order_id: order.id, amount: order.totals.amount_due - (order.totals.gift_card ?? 0), currency: 'PLN', method }, proposed: false });
  emit({ name: 'order.pending', plain: { en: 'Order waits for the payment confirmation', pl: 'Zamówienie czeka na potwierdzenie płatności' }, source: 'shop', destination: 'swarog', path: ['shop', 'swarog'], payload: { order_id: order.id, state: 'pending' }, proposed: false });
  scheduleWebhook(order.id, outcome);
  return order.id;
}

/** The gift card pays for all of it: no payment provider is asked. */
export function payWithGiftCard(checkoutId?: string): string {
  const session = current(checkoutId);
  const order = buildOrder(session, session.method);
  putOrder(order);
  patchSession(session.id, { order_id: order.id });
  markPaid(order.id);
  return order.id;
}

function scheduleWebhook(orderId: string, outcome: PaymentOutcome) {
  stopTimers(orderId);
  const k = outcome === 'slow' ? 4.6 : 1;
  const order = findOrder(orderId);
  if (!order) return;
  const pay = { order_id: orderId, provider_ref: order.payment.provider_ref };
  later(orderId, 1500 * k, () =>
    emit({ name: 'payment.webhook_received', plain: { en: 'Stripe sent the payment result', pl: 'Stripe przesłał wynik płatności' }, source: 'stripe', destination: 'swarog', path: ['stripe', 'swarog'], payload: { ...pay, type: outcome === 'declined' ? 'payment_intent.payment_failed' : 'payment_intent.succeeded' }, proposed: false }),
  );
  if (outcome === 'declined') {
    later(orderId, 2200, () => {
      patchOrder(orderId, (o) => withHistory({ ...o, payment: { ...o.payment, failure: 'declined' } }, { at: clock.now(), label: { en: 'The bank declined the payment', pl: 'Bank odrzucił płatność' }, technical: 'payment.failed' }));
      emit({ name: 'payment.failed', plain: { en: 'The bank declined the payment; the order stays open', pl: 'Bank odrzucił płatność; zamówienie czeka' }, source: 'swarog', destination: 'shop', path: ['stripe', 'swarog', 'shop'], payload: { ...pay, decline_code: 'insufficient_funds' }, proposed: false });
    });
    return;
  }
  later(orderId, 2000 * k, () =>
    emit({ name: 'payment.webhook_verified', plain: { en: 'Signature checked: the message really is from Stripe', pl: 'Podpis sprawdzony: wiadomość naprawdę jest od Stripe' }, source: 'swarog', destination: 'swarog', path: ['stripe', 'swarog'], payload: { ...pay, signature: 'valid' }, proposed: false }),
  );
  if (outcome === 'mismatch') {
    later(orderId, 2600, () => {
      patchOrder(orderId, (o) => {
        const received = Math.max(100, o.totals.amount_due - Math.min(4900, Math.round(o.totals.amount_due / 2)));
        return withHistory({ ...o, issue: 'amount_mismatch', payment: { ...o.payment, amount_received: received }, totals: { ...o.totals, amount_paid: received } }, { at: clock.now(), label: { en: 'Payment received with a different amount', pl: 'Płatność wpłynęła w innej kwocie' }, technical: 'payment.amount_mismatch' });
      });
      emit({ name: 'payment.amount_mismatch', plain: { en: 'The amount paid differs from the order; held for a check', pl: 'Kwota wpłaty różni się od zamówienia; wstrzymane do sprawdzenia' }, source: 'swarog', destination: 'shop', path: ['stripe', 'swarog', 'shop'], payload: pay, proposed: false });
    });
    return;
  }
  later(orderId, 2500 * k, () => markPaid(orderId));
  later(orderId, 3200 * k, () =>
    emit({ name: 'erp.sale_order_created', plain: { en: 'Order sent to the warehouse system', pl: 'Zamówienie wysłane do systemu magazynowego' }, source: 'swarog', destination: 'odoo', path: ['swarog', 'odoo'], payload: { order_id: orderId, origin: findOrder(orderId)?.number }, proposed: false }),
  );
  later(orderId, 4000 * k, () => {
    patchOrder(orderId, (o) => withHistory({ ...o, erp_ref: `S0${orderId.slice(2)}` }, { at: clock.now(), label: { en: 'Order accepted by the warehouse', pl: 'Magazyn przyjął zamówienie' }, technical: 'erp.sale_order_confirmed' }));
    emit({ name: 'erp.sale_order_confirmed', plain: { en: 'The warehouse confirmed the order', pl: 'Magazyn potwierdził zamówienie' }, source: 'odoo', destination: 'swarog', path: ['odoo', 'swarog'], payload: { order_id: orderId, erp_ref: `S0${orderId.slice(2)}` }, proposed: false });
  });
  later(orderId, 4700 * k, () =>
    emit({ name: 'notification.order_confirmed', plain: { en: 'Confirmation email sent', pl: 'Wysłano e-mail z potwierdzeniem' }, source: 'swarog', destination: 'shop', path: ['swarog', 'shop'], payload: { order_id: orderId, channel: 'email', to: findOrder(orderId)?.email ?? 'customer' }, proposed: false }),
  );
}

export function ensureWebhook(orderId: string) {
  const order = findOrder(orderId);
  if (!order?.checkout_id || order.state !== 'pending' || order.payment.failure || order.issue || timers.has(orderId)) return;
  const outcome = getSession(order.checkout_id)?.outcome;
  if (outcome) scheduleWebhook(orderId, outcome);
}

function markPaid(orderId: string) {
  const order = findOrder(orderId);
  if (!order) return;
  const revived = order.state === 'cancelled';
  const byCard = order.totals.gift_card === order.totals.amount_due;
  patchOrder(orderId, (o) =>
    withHistory({ ...o, state: 'paid', issue: revived ? 'late_payment_revived' : o.issue, shipment: { ...o.shipment, state: 'awaiting' }, payment: { ...o.payment, confirmed_at: clock.now() }, totals: { ...o.totals, amount_paid: o.totals.amount_due } }, { at: clock.now(), label: revived ? { en: 'Payment arrived after the cancellation; order revived', pl: 'Płatność dotarła po anulowaniu; zamówienie przywrócone' } : byCard ? { en: 'Paid with the gift card', pl: 'Opłacone kartą podarunkową' } : { en: 'Payment confirmed by Stripe', pl: 'Stripe potwierdził płatność' }, technical: revived ? 'order.revived' : 'order.paid' }),
  );
  emit({ name: revived ? 'order.revived' : 'order.paid', plain: revived ? { en: 'Late payment: the items were still there, so the order is back', pl: 'Spóźniona płatność: produkty były na stanie, więc zamówienie wróciło' } : { en: 'Order is paid', pl: 'Zamówienie opłacone' }, source: 'swarog', destination: 'shop', path: ['swarog', 'shop'], payload: { order_id: orderId, state: 'paid', amount: order.totals.amount_due }, proposed: false });
  if (order.checkout_id) {
    patchSession(order.checkout_id, { status: 'paid' });
    if (useSessionStore.getState().current === order.checkout_id) useCart.getState().clear();
  }
}

export function expireCheckout(id?: string) {
  const session = getSession(id);
  if (!session || session.status !== 'open') return;
  patchSession(session.id, { status: 'expired' });
  if (session.order_id) {
    patchOrder(session.order_id, (o) => (o.state === 'pending' ? withHistory({ ...o, state: 'cancelled', shipment: { ...o.shipment, state: 'cancelled' } }, { at: clock.now(), label: { en: 'Reservation ran out before payment', pl: 'Rezerwacja wygasła przed płatnością' }, technical: 'checkout.expired' }) : o));
  }
  emit({ name: 'checkout.expired', plain: { en: 'The 35-minute reservation ran out', pl: 'Minęło 35 minut rezerwacji' }, source: 'swarog', destination: 'shop', path: ['swarog', 'shop'], payload: { checkout_id: session.id }, proposed: false });
  emit({ name: 'erp.reservation_released', plain: { en: 'Items went back on the warehouse shelf', pl: 'Produkty wróciły na półkę w magazynie' }, source: 'swarog', destination: 'odoo', path: ['swarog', 'odoo'], payload: { checkout_id: session.id }, proposed: false });
}

export function markItemGone(product_id: string, id?: string) {
  const session = getSession(id);
  markSoldOut(product_id);
  if (session && !session.gone.includes(product_id)) patchSession(session.id, { gone: [...session.gone, product_id] });
  emit({ name: 'erp.stock_changed', plain: { en: 'The warehouse lost stock of an item in your checkout', pl: 'W magazynie zabrakło produktu z twojego zamówienia' }, source: 'odoo', destination: 'swarog', path: ['odoo', 'swarog', 'shop'], payload: { product_id, available: 0 }, proposed: false });
}

export function resolveGone(product_id: string, id?: string) {
  const session = getSession(id);
  if (session) patchSession(session.id, { items: session.items.filter((i) => i.product_id !== product_id), gone: session.gone.filter((g) => g !== product_id) });
  useCart.getState().remove(product_id);
}

export function advanceOrder(orderId: string): Order | undefined {
  const order = findOrder(orderId);
  if (!order) return undefined;
  const now = clock.now();
  if (order.state === 'paid' && order.shipment.state === 'awaiting') {
    const tracking = order.shipment.kind === 'pickup' ? undefined : `0000 ${String(now).slice(-12).replace(/(\d{4})(?=\d)/g, '$1 ')}`;
    const events = trackingFor(order.shipment.kind, 'shipped', now - 3 * 3600 * 1000, order.address.city, order.shipment.locker_id).slice(0, 2);
    const next = patchOrder(orderId, (o) => withHistory({ ...o, shipment: { ...o.shipment, state: 'shipped', tracking_number: tracking, events, eta: estimateArrival(o.shipment.kind, now) } }, { at: now, label: { en: 'Shipped', pl: 'Wysłane' }, technical: 'shipment.shipped' }));
    emit({ name: 'erp.picking_done', plain: { en: 'The warehouse packed and handed over the parcel', pl: 'Magazyn spakował i przekazał paczkę' }, source: 'odoo', destination: 'swarog', path: ['odoo', 'swarog'], payload: { order_id: orderId, erp_ref: order.erp_ref }, proposed: false });
    emit({ name: 'shipment.shipped', plain: { en: 'Shipment is on its way', pl: 'Przesyłka jest w drodze' }, source: 'swarog', destination: 'shop', path: ['swarog', 'shop'], payload: { order_id: orderId, carrier: order.shipment.carrier, tracking_number: tracking ?? null }, proposed: false });
    emit({ name: 'notification.shipped', plain: { en: 'Email with the tracking link sent', pl: 'Wysłano e-mail z linkiem do śledzenia' }, source: 'swarog', destination: 'shop', path: ['swarog', 'shop'], payload: { order_id: orderId, channel: 'email' }, proposed: false });
    return next;
  }
  if (order.shipment.state === 'shipped') {
    const events = trackingFor(order.shipment.kind, 'delivered', now - 26 * 3600 * 1000, order.address.city, order.shipment.locker_id);
    const next = patchOrder(orderId, (o) => withHistory({ ...o, state: o.state === 'paid' ? 'fulfilled' : o.state, shipment: { ...o.shipment, state: 'delivered', events, parcel: undefined, eta: undefined } }, { at: now, label: { en: 'Delivered', pl: 'Doręczone' }, technical: 'shipment.delivered' }));
    emit({ name: 'shipment.tracking_updated', plain: { en: 'The carrier reported the delivery', pl: 'Przewoźnik zgłosił doręczenie' }, source: 'swarog', destination: 'swarog', path: ['swarog'], payload: { order_id: orderId, status: 'delivered' }, proposed: true });
    emit({ name: 'order.fulfilled', plain: { en: 'Order completed', pl: 'Zamówienie zrealizowane' }, source: 'swarog', destination: 'odoo', path: ['swarog', 'odoo'], payload: { order_id: orderId, state: 'fulfilled' }, proposed: false });
    return next;
  }
  return undefined;
}
