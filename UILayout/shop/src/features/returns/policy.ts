import type { Order, OrderLine, OrderState, ReturnRequest, ReturnState } from '../../api/contract/orders';
import { ApiError } from '../../api/error';
import { services } from '../../api/mock/seed/catalog';
import { clock } from '../../state/clock';

export const RETURN_DAYS = 30;
const DAY = 86_400_000;

export const REASONS = ['changed_mind', 'too_small', 'too_large', 'not_as_described', 'damaged', 'wrong_item', 'other'] as const;
export type Reason = (typeof REASONS)[number];

export function isReason(value: string): value is Reason {
  return (REASONS as readonly string[]).includes(value);
}

export const STEPS: ReturnState[] = ['requested', 'label_sent', 'in_transit', 'received', 'refund_in_progress', 'refunded'];

const TECHNICAL: Record<string, ReturnState> = {
  'return.requested': 'requested',
  'return.label_sent': 'label_sent',
  'return.in_transit': 'in_transit',
  'return.received': 'received',
  'payment.refund_created': 'refund_in_progress',
  'payment.refund_succeeded': 'refunded',
  'return.rejected': 'rejected',
};

export function reachedAt(request: ReturnRequest): Map<ReturnState, number> {
  const reached = new Map<ReturnState, number>();
  for (const entry of request.history) {
    const state = TECHNICAL[entry.technical];
    if (state && !reached.has(state)) reached.set(state, entry.at);
  }
  return reached;
}

export function isNotFound(error: unknown): boolean {
  return error instanceof ApiError && error.kind === 'NotFound';
}

export function deliveredAt(order: Order): number {
  const events = order.shipment.events;
  return events.length > 0 ? Math.max(...events.map((e) => e.at)) : order.placed_at;
}

export function returnDeadline(order: Order): number {
  return deliveredAt(order) + RETURN_DAYS * DAY;
}

export type ReturnBlock =
  | { kind: 'open'; return_id: string }
  | { kind: 'state'; state: OrderState }
  | { kind: 'window'; closed: number };

export function returnBlock(order: Order): ReturnBlock | undefined {
  if (order.return_id) return { kind: 'open', return_id: order.return_id };
  if (order.state !== 'fulfilled' || order.shipment.state !== 'delivered') return { kind: 'state', state: order.state };
  const deadline = returnDeadline(order);
  if (clock.now() > deadline) return { kind: 'window', closed: deadline };
  return undefined;
}

const FAULTS: readonly string[] = ['not_as_described', 'damaged', 'wrong_item'] satisfies Reason[];

/** An engraved piece comes back only for a fault of the piece or of the shop. */
export const returnable = (line: OrderLine, reason: string) => !line.engraving || FAULTS.includes(reason);

/** What was paid for one piece with its extras. */
export const paidForPiece = (line: OrderLine) => line.unit_price + (line.engraving ? services.engraving.price : 0) + (line.gift_wrap ? services.gift_wrap.price : 0);

export function refundFor(order: Order, picks: Record<string, number>): number {
  return Object.entries(picks).reduce((sum, [product_id, quantity]) => {
    const line = order.lines.find((l) => l.product_id === product_id);
    return line ? sum + paidForPiece(line) * quantity : sum;
  }, 0);
}

export function labelCode(request: ReturnRequest, order?: Order): string {
  const ret = request.id.replace(/^r-/, '').toUpperCase();
  const tail = order ? order.number.replace(/\D/g, '') : '';
  return tail ? `KVR-${ret}-${tail}` : `KVR-${ret}`;
}
