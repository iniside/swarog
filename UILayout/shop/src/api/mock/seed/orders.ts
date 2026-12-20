import type { Text } from '../../contract/catalog';
import type { Locker, SavedAddress } from '../../contract/checkout';
import type { Address, DeliveryKind, Order, OrderHistoryEntry, OrderIssue, OrderLine, OrderState, PaymentMethod, ReturnRequest, ShipmentState, TrackingEvent } from '../../contract/orders';
import { families } from './catalog';

const t = (en: string, pl: string): Text => ({ en, pl });
const MIN = 60 * 1000;
const HOUR = 60 * MIN;
const DAY = 24 * HOUR;

export const FORGE_ADDRESS: Address = { name: 'Kuźnia KOVAN', line1: 'ul. Kowalska 3', postcode: '34-400', city: 'Nowy Targ', country: 'PL', phone: '+48 18 200 30 40' };

export const anna: Address = { name: 'Anna Kowalska', line1: 'ul. Długa 14/3', postcode: '31-147', city: 'Kraków', country: 'PL', phone: '+48 601 234 567' };
const annaOffice: Address = { name: 'Anna Kowalska', line1: 'ul. Rakowicka 7', line2: 'Biuro 210', postcode: '31-511', city: 'Kraków', country: 'PL', phone: '+48 601 234 567' };
const marek: Address = { name: 'Marek Nowak', line1: 'ul. Piotrkowska 120', postcode: '90-006', city: 'Łódź', country: 'PL', phone: '+48 42 630 11 22', company: 'Bistro Ogień sp. z o.o.', vat_id: '7251801126' };
const ola: Address = { name: 'Ola Wiśniewska', line1: 'ul. Słowackiego 22', postcode: '80-257', city: 'Gdańsk', country: 'PL', phone: '+48 512 778 900' };

export const savedAddresses: Record<string, SavedAddress[]> = {
  'c-anna': [
    { id: 'a-home', label: t('Home', 'Dom'), address: anna, default: true },
    { id: 'a-office', label: t('Office', 'Biuro'), address: annaOffice },
  ],
  'c-marek': [{ id: 'a-bistro', label: t('Bistro', 'Bistro'), address: marek, default: true }],
  'c-ola': [{ id: 'a-ola', label: t('Home', 'Dom'), address: ola, default: true }],
};

export const lockers: Locker[] = [
  { id: 'KRA01M', name: 'KRA01M', street: 'ul. Długa 20', x: 22, y: 14, hours: t('Open 24/7', 'Czynny całą dobę'), distance_m: 120 },
  { id: 'KRA07N', name: 'KRA07N', street: 'ul. Basztowa 15', x: 38, y: 24, hours: t('Open 24/7', 'Czynny całą dobę'), distance_m: 450 },
  { id: 'KRA12M', name: 'KRA12M', street: 'pl. Matejki 2', x: 46, y: 10, hours: t('Open 24/7', 'Czynny całą dobę'), distance_m: 610 },
  { id: 'KRA19A', name: 'KRA19A', street: 'ul. Lubicz 4', x: 62, y: 30, hours: t('Open 6:00 to 23:00', 'Czynny 6:00–23:00'), distance_m: 900 },
  { id: 'KRA23P', name: 'KRA23P', street: 'ul. Karmelicka 31', x: 14, y: 36, hours: t('Open 24/7', 'Czynny całą dobę'), distance_m: 1100 },
  { id: 'KRA30M', name: 'KRA30M', street: 'ul. Starowiślna 60', x: 74, y: 44, hours: t('Open 24/7', 'Czynny całą dobę'), distance_m: 1500 },
  { id: 'KRA41N', name: 'KRA41N', street: 'al. Słowackiego 50', x: 30, y: 46, hours: t('Inside a shop, 7:00 to 22:00', 'W sklepie, 7:00–22:00'), distance_m: 1800 },
  { id: 'KRA52A', name: 'KRA52A', street: 'ul. Mogilska 21', x: 86, y: 18, hours: t('Open 24/7', 'Czynny całą dobę'), distance_m: 2300 },
];

export function seedLine(product_id: string, quantity: number, extra?: Partial<OrderLine>): OrderLine {
  for (const family of families) {
    const variant = family.variants.find((v) => v.product_id === product_id);
    if (!variant) continue;
    const parts = family.axes.map((a) => a.options.find((o) => o.value === variant.options[a.id])?.label).filter((x): x is Text => Boolean(x));
    return {
      product_id,
      family_id: family.id,
      name: family.name,
      detail: { en: parts.map((p) => p.en).join(' · '), pl: parts.map((p) => p.pl).join(' · ') },
      quantity,
      unit_price: variant.price,
      ...extra,
    };
  }
  throw new Error(`Seed refers to unknown product ${product_id}`);
}

const carriers: Record<DeliveryKind, string> = { courier: 'DPD', locker: 'InPost', pickup: 'KOVAN' };

export function trackingFor(kind: DeliveryKind, state: ShipmentState, from: number, city: string, locker?: string): TrackingEvent[] {
  if (state === 'awaiting' || state === 'cancelled') return [];
  const events: TrackingEvent[] = [
    { at: from, label: t('Packed at the forge', 'Spakowane w kuźni'), place: 'Nowy Targ' },
    { at: from + 3 * HOUR, label: t('Handed to the carrier', 'Przekazane przewoźnikowi'), place: 'Nowy Targ' },
    { at: from + 14 * HOUR, label: t('At the sorting hub', 'W sortowni'), place: 'Kraków' },
  ];
  if (state === 'delivered') {
    events.push({ at: from + 22 * HOUR, label: kind === 'locker' ? t('Placed in the locker', 'Umieszczone w paczkomacie') : t('Out for delivery', 'Wydane do doręczenia'), place: locker ?? city });
    events.push({ at: from + 26 * HOUR, label: kind === 'locker' ? t('Collected from the locker', 'Odebrane z paczkomatu') : t('Delivered', 'Doręczone'), place: city });
  }
  return events;
}

interface Def {
  id: string;
  customer: string;
  ago: number;
  state: OrderState;
  ship: ShipmentState;
  kind?: DeliveryKind;
  lines: OrderLine[];
  issue?: OrderIssue;
  method?: PaymentMethod;
  address?: Address;
  tracking?: string;
  extra?: OrderHistoryEntry[];
  refunded?: number;
  received?: number;
  company?: string;
  agent?: boolean;
  return_id?: string;
}

function make(def: Def): Order {
  const placed = Date.now() - def.ago;
  const kind = def.kind ?? 'courier';
  const lines_total = def.lines.reduce((s, l) => s + l.unit_price * l.quantity, 0);
  const delivery = kind === 'pickup' || lines_total >= 40000 ? 0 : kind === 'locker' ? 1290 : 1900;
  const amount_due = lines_total + delivery;
  const paid = def.state !== 'pending' && def.state !== 'cancelled';
  const address = def.address ?? anna;
  const history: OrderHistoryEntry[] = [{ at: placed, label: t('Order placed', 'Zamówienie złożone'), technical: 'order.placed' }];
  if (paid && def.issue !== 'late_payment_revived') {
    history.push({ at: placed + 40 * 1000, label: t('Payment confirmed by Stripe', 'Stripe potwierdził płatność'), technical: 'payment.webhook_verified' });
    history.push({ at: placed + 60 * 1000, label: t('Order accepted by the warehouse', 'Magazyn przyjął zamówienie'), technical: 'erp.sale_order_confirmed' });
  }
  const shippedAt = placed + 20 * HOUR;
  if (def.ship === 'shipped' || def.ship === 'delivered') history.push({ at: shippedAt, label: t('Shipped', 'Wysłane'), technical: 'shipment.shipped' });
  if (def.ship === 'delivered') history.push({ at: shippedAt + 26 * HOUR, label: t('Delivered', 'Doręczone'), technical: 'shipment.delivered' });
  history.push(...(def.extra ?? []).map((e) => ({ ...e, at: placed + e.at })));
  history.sort((a, b) => a.at - b.at);
  const locker = kind === 'locker' ? 'KRA12M' : undefined;
  const progress = def.ship === 'delivered' ? 1 : def.ship === 'shipped' ? 0.55 : 0;
  return {
    id: def.id,
    number: `KV-${def.id.slice(2)}`,
    customer_id: def.customer,
    placed_at: placed,
    state: def.state,
    issue: def.issue,
    shipment: {
      state: def.ship,
      kind,
      carrier: carriers[kind],
      tracking_number: def.tracking,
      locker_id: locker,
      eta: def.ship === 'shipped' ? shippedAt + 30 * HOUR : def.ship === 'awaiting' ? placed + 2 * DAY : undefined,
      events: trackingFor(kind, def.ship, shippedAt, address.city, locker),
      progress,
    },
    lines: def.lines,
    totals: { lines_total, discount: 0, delivery, amount_due, amount_paid: paid ? amount_due : (def.received ?? 0), amount_refunded: def.refunded ?? 0 },
    payment: { method: def.method ?? 'card', provider_ref: `pi_3Q${def.id.replace('-', '')}Kv`, confirmed_at: paid ? placed + 40 * 1000 : undefined, amount_received: def.received },
    address,
    history,
    company_id: def.company,
    placed_by_agent: def.agent,
    erp_ref: paid ? `S0${def.id.slice(2)}` : undefined,
    return_id: def.return_id,
  };
}

const h = (at: number, en: string, pl: string, technical: string): OrderHistoryEntry => ({ at, label: t(en, pl), technical });

export function seedOrders(): Order[] {
  const delivered1004 = seedLine('chef-210-walnut-satin', 1);
  return [
    make({ id: 'o-1001', customer: 'c-anna', ago: 3 * MIN, state: 'pending', ship: 'awaiting', method: 'blik', lines: [seedLine('pan-carbon-28', 1), seedLine('care-oil-50', 1)] }),
    make({ id: 'o-1002', customer: 'c-anna', ago: 5 * HOUR, state: 'paid', ship: 'awaiting', kind: 'locker', lines: [seedLine('santoku-165-oak', 1)] }),
    make({ id: 'o-1003', customer: 'c-anna', ago: 2 * DAY, state: 'paid', ship: 'shipped', tracking: '0000 1234 5678 9012', lines: [seedLine('axe-splitting-walnut', 1), seedLine('care-oil-100', 1)] }),
    make({ id: 'o-1004', customer: 'c-anna', ago: 9 * DAY, state: 'fulfilled', ship: 'delivered', tracking: '0000 2233 4455 6677', lines: [delivered1004, seedLine('candle-holder', 2)] }),
    make({
      id: 'o-1005', customer: 'c-anna', ago: 40 * DAY, state: 'refunded', ship: 'delivered', tracking: '0000 9988 7766 5544', lines: [seedLine('bread-240-oak', 1)], refunded: 0, return_id: 'r-502',
      extra: [h(5 * DAY, 'Return requested', 'Zgłoszono zwrot', 'return.requested'), h(8 * DAY, 'Return received at the forge', 'Zwrot dotarł do kuźni', 'return.received'), h(9 * DAY, 'Money sent back to your card', 'Pieniądze wróciły na kartę', 'payment.refund_succeeded')],
    }),
    make({
      id: 'o-1006', customer: 'c-anna', ago: 60 * DAY, state: 'chargeback', ship: 'delivered', tracking: '0000 4455 1122 3344', lines: [seedLine('hatchet-oak', 1)],
      extra: [h(20 * DAY, 'Your bank disputed the payment', 'Bank zakwestionował płatność', 'payment.dispute_created'), h(21 * DAY, 'We sent the delivery proof to the bank', 'Wysłaliśmy bankowi dowód doręczenia', 'payment.dispute_evidence_sent')],
    }),
    make({
      id: 'o-1007', customer: 'c-anna', ago: 12 * DAY, state: 'cancelled', ship: 'cancelled', lines: [seedLine('pan-crepe', 1)],
      extra: [h(35 * MIN, 'Reservation ran out before payment', 'Rezerwacja wygasła przed płatnością', 'checkout.expired'), h(35 * MIN + 2000, 'Items returned to stock', 'Produkty wróciły na stan', 'erp.reservation_released')],
    }),
    make({
      id: 'o-1008', customer: 'c-anna', ago: 1 * DAY, state: 'paid', ship: 'awaiting', issue: 'out_of_stock_after_payment', lines: [seedLine('chef-210-oak-forge', 1, { unavailable: true }), seedLine('care-oil-50', 1)],
      extra: [h(3 * HOUR, 'The warehouse found one item missing', 'Magazyn nie znalazł jednego produktu', 'erp.picking_short')],
    }),
    make({
      id: 'o-1009', customer: 'c-anna', ago: 3 * DAY, state: 'paid', ship: 'awaiting', issue: 'late_payment_revived', method: 'blik', lines: [seedLine('fire-poker', 1), seedLine('hook-rail-40', 1)],
      extra: [h(35 * MIN, 'Reservation ran out, order cancelled', 'Rezerwacja wygasła, zamówienie anulowane', 'checkout.expired'), h(47 * MIN, 'Payment arrived after the cancellation', 'Płatność dotarła po anulowaniu', 'payment.webhook_verified'), h(47 * MIN + 3000, 'Items still in stock, order revived', 'Produkty były na stanie, zamówienie przywrócone', 'order.revived')],
    }),
    make({
      id: 'o-1010', customer: 'c-anna', ago: 18 * DAY, state: 'fulfilled', ship: 'delivered', issue: 'refund_in_progress', tracking: '0000 5566 7788 9900', lines: [seedLine('paring-90-walnut', 1), seedLine('pan-carbon-24', 1)], return_id: 'r-501',
      extra: [h(6 * DAY, 'Return requested', 'Zgłoszono zwrot', 'return.requested'), h(9 * DAY, 'Return received at the forge', 'Zwrot dotarł do kuźni', 'return.received'), h(9 * DAY + HOUR, 'Refund sent to Stripe', 'Zwrot wysłany do Stripe', 'payment.refund_created')],
    }),
    make({
      id: 'o-1011', customer: 'c-anna', ago: 2 * HOUR, state: 'pending', ship: 'awaiting', issue: 'amount_mismatch', received: 50000, lines: [seedLine('cleaver-180-oak', 1)],
      extra: [h(60 * 1000, 'Payment received with a different amount', 'Płatność wpłynęła w innej kwocie', 'payment.amount_mismatch')],
    }),
    make({
      id: 'o-1012', customer: 'c-anna', ago: 6 * DAY, state: 'refunded', ship: 'cancelled', lines: [seedLine('pan-fire', 1)],
      extra: [h(2 * HOUR, 'You asked to cancel before dispatch', 'Prośba o anulowanie przed wysyłką', 'order.cancel_requested'), h(2 * HOUR + 60 * 1000, 'Shipment cancelled in the warehouse', 'Magazyn anulował wysyłkę', 'erp.picking_cancelled'), h(2 * HOUR + 5 * MIN, 'Full refund sent to your card', 'Pełny zwrot wysłany na kartę', 'payment.refund_succeeded')],
    }),
    make({
      id: 'o-1013', customer: 'c-anna', ago: 20 * HOUR, state: 'paid', ship: 'awaiting', agent: true, method: 'blik', lines: [seedLine('care-oil-100', 2)],
      extra: [h(-2 * MIN, 'Your agent prepared the cart', 'Twój agent przygotował koszyk', 'agent.cart_prepared'), h(-30 * 1000, 'You confirmed the payment', 'Płatność potwierdzona przez ciebie', 'agent.payment_confirmed_by_human')],
    }),
    make({ id: 'o-2001', customer: 'c-marek', company: 'co-bistro', ago: 1 * DAY, state: 'paid', ship: 'shipped', address: marek, lines: [seedLine('chef-210-oak-satin', 4), seedLine('pan-carbon-32', 6)] }),
    make({ id: 'o-2002', customer: 'c-marek', company: 'co-bistro', ago: 30 * DAY, state: 'fulfilled', ship: 'delivered', address: marek, tracking: '0000 7700 1100 2200', lines: [seedLine('cleaver-180-ash', 2), seedLine('care-oil-100', 10)] }),
  ].map((o) => (o.id === 'o-1005' ? { ...o, totals: { ...o.totals, amount_refunded: o.totals.amount_paid } } : o.id === 'o-1012' ? { ...o, totals: { ...o.totals, amount_refunded: o.totals.amount_paid } } : o));
}

export function seedReturns(): ReturnRequest[] {
  const now = Date.now();
  return [
    {
      id: 'r-501', order_id: 'o-1010', lines: [{ product_id: 'paring-90-walnut', quantity: 1 }], reason: 'too_small', state: 'refund_in_progress', refund_amount: seedLine('paring-90-walnut', 1).unit_price, created_at: now - 12 * DAY,
      history: [h(now - 12 * DAY, 'Return requested', 'Zgłoszono zwrot', 'return.requested'), h(now - 12 * DAY + MIN, 'Return label sent', 'Wysłaliśmy etykietę zwrotną', 'return.label_sent'), h(now - 11 * DAY, 'Parcel on its way back', 'Paczka w drodze do nas', 'return.in_transit'), h(now - 9 * DAY, 'Received and checked at the forge', 'Odebrane i sprawdzone w kuźni', 'return.received'), h(now - 9 * DAY + HOUR, 'Refund sent to Stripe', 'Zwrot wysłany do Stripe', 'payment.refund_created')],
    },
    {
      id: 'r-502', order_id: 'o-1005', lines: [{ product_id: 'bread-240-oak', quantity: 1 }], reason: 'changed_mind', state: 'refunded', refund_amount: seedLine('bread-240-oak', 1).unit_price, created_at: now - 35 * DAY,
      history: [h(now - 35 * DAY, 'Return requested', 'Zgłoszono zwrot', 'return.requested'), h(now - 35 * DAY + MIN, 'Return label sent', 'Wysłaliśmy etykietę zwrotną', 'return.label_sent'), h(now - 34 * DAY, 'Parcel on its way back', 'Paczka w drodze do nas', 'return.in_transit'), h(now - 32 * DAY, 'Received and checked at the forge', 'Odebrane i sprawdzone w kuźni', 'return.received'), h(now - 32 * DAY + HOUR, 'Refund sent to Stripe', 'Zwrot wysłany do Stripe', 'payment.refund_created'), h(now - 31 * DAY, 'Money is back on your card', 'Pieniądze są z powrotem na karcie', 'payment.refund_succeeded')],
    },
  ];
}
