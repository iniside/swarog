/** What happened to one order, from the store's times and the shipment's, oldest first. */
import type { LiveOrder, LiveShipment } from './orders';

/** The order in which things happen, for times too close to tell them apart. */
const KINDS = ['ordered', 'cancelled', 'paid', 'shipped', 'delivered', 'refundAsked', 'refunded', 'chargedBack', 'shipmentCancelled'] as const;
export type EventKind = (typeof KINDS)[number];

export interface OrderEvent {
  kind: EventKind;
  at: number;
}

/** Two modules write their times apart: closer than this, one does not say which was first. */
const CLOSE_MS = 60_000;

const rank = (event: OrderEvent) => KINDS.indexOf(event.kind);

const happened = (times: [EventKind, number | undefined][]) =>
  times.flatMap(([kind, at]) => (at === undefined ? [] : [{ kind, at }])).sort((a, b) => a.at - b.at || rank(a) - rank(b));

export function orderEvents(order: LiveOrder, shipment?: LiveShipment): OrderEvent[] {
  const store = happened([
    ['ordered', order.createdAt],
    ['paid', order.paidAt],
    ['cancelled', order.cancelledAt],
    ['refundAsked', order.refundRequestedAt],
    ['refunded', order.refundedAt],
    ['chargedBack', order.chargedBackAt],
  ]);
  const parcel = happened([
    ['shipped', shipment?.shippedAt],
    ['delivered', shipment?.deliveredAt],
    ['shipmentCancelled', shipment?.cancelledAt],
  ]);
  // A merge of the two: each module's own times keep their order.
  const all: OrderEvent[] = [];
  while (store.length > 0 && parcel.length > 0) {
    const [a, b] = [store[0]!, parcel[0]!];
    const parcelFirst = Math.abs(a.at - b.at) <= CLOSE_MS ? rank(b) < rank(a) : b.at < a.at;
    all.push((parcelFirst ? parcel : store).shift()!);
  }
  return [...all, ...store, ...parcel];
}
