/**
 * The store counts the stock an unpaid order holds as gone, for its own customer too. What the order
 * placed from this browser holds is theirs, so whoever reads stock adds it back. Too much is added when
 * that order was never made: the store then refuses the checkout and the attempt is forgotten.
 */
import { session, useAccount } from './account/session';
import { mayHold, readAttempt, useAttempt } from './checkout/attempt';
import type { Attempt } from './checkout/attempt';
import { getOrder } from './orders';

/** Whose hold on stock a reader has to know of: undefined while the session is not known, empty for nobody's. */
function holderOf(attempt: Attempt | undefined): string | undefined {
  if (!attempt || !mayHold(attempt)) return '';
  const { status, userId } = session.state.getState();
  if (status === 'checking') return undefined;
  // Who is signed in was not said: lowering the cart now could not be undone, and the store still judges the order.
  return status === 'unreachable' || attempt.userId === userId ? attempt.userId : '';
}

/** Changes when an order of this customer starts or stops holding stock: what was read is then read again. */
export function useHolder(): string | undefined {
  const { attempt } = useAttempt();
  useAccount();
  return holderOf(attempt);
}

/** Reads stock with `read`, and says how much of each product the customer's own order holds on top of it. */
export async function readWithOwnHold<T>(read: () => Promise<T>): Promise<{ value: T; held: (productId: string) => number }> {
  const before = readAttempt();
  let over: string | undefined;
  // Read before the stock: an order that ends in between is counted once too often, never too seldom.
  if (before?.orderId && holderOf(before) && session.state.getState().status === 'signedIn') {
    const order = await getOrder(before.orderId, before.userId).catch(() => 'unknown' as const);
    if (order !== 'unknown' && !order?.payable) over = before.orderId;
  }
  const value = await read();
  const attempt = readAttempt();
  const lines = attempt && holderOf(attempt) && !(over !== undefined && attempt.orderId === over) ? attempt.lines : [];
  return { value, held: (productId) => lines.reduce((sum, line) => (line.product_id === productId ? sum + line.quantity : sum), 0) };
}
