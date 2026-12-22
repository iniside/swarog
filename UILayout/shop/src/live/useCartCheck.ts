import { useEffect, useState } from 'react';
import { session, useAccount } from './account/session';
import { applyCheck, CART_KEY, useCart } from './cart';
import { checkProducts } from './catalog';
import type { ProductCheck } from './catalog';
import { mayHold, readAttempt, useAttempt } from './checkout/attempt';
import type { Attempt } from './checkout/attempt';
import { getOrder } from './orders';

export interface CartCheck {
  status: 'checking' | 'failed' | 'done';
  /** The products the last answer was asked about; one of them that it lacks is gone. */
  asked: ReadonlySet<string>;
  answers: ReadonlyMap<string, ProductCheck>;
  /** Quantities a check lowered, by product id. */
  lowered: Record<string, number>;
  again: () => void;
  forget: (productId: string) => void;
}

/** Whose hold on stock the check has to know of: undefined while the session is not known, empty for nobody's. */
function holderOf(attempt: Attempt | undefined): string | undefined {
  if (!attempt || !mayHold(attempt)) return '';
  const { status, userId } = session.state.getState();
  if (status === 'checking') return undefined;
  // Who is signed in was not said: lowering the cart now could not be undone, and the store still judges the order.
  return status === 'unreachable' || attempt.userId === userId ? attempt.userId : '';
}

/**
 * The store counts the stock an unpaid order holds as gone, for its own customer too. What the order
 * placed from this browser holds is theirs, so it is added back. Too much is added when that order was
 * never made: the store then refuses the checkout and the attempt is forgotten.
 */
async function checkForCustomer(productIds: string[]): Promise<ProductCheck[]> {
  const before = readAttempt();
  let over: string | undefined;
  // Read before the check: an order that ends in between is counted once too often, never too seldom.
  if (before?.orderId && holderOf(before) && session.state.getState().status === 'signedIn') {
    const order = await getOrder(before.orderId, before.userId).catch(() => 'unknown' as const);
    if (order !== 'unknown' && !order?.payable) over = before.orderId;
  }
  const checks = await checkProducts(productIds);
  const attempt = readAttempt();
  if (!attempt || !holderOf(attempt) || (over !== undefined && attempt.orderId === over)) return checks;
  return checks.map((check) => ({ ...check, available: check.available + attempt.lines.reduce((sum, line) => (line.product_id === check.productId ? sum + line.quantity : sum), 0) }));
}

/** Asks the server about the cart's products: on opening, when the products change, when an order of this customer starts or stops holding stock, when another tab writes the cart and when the page is shown again. */
export function useCartCheck(): CartCheck {
  const ids = useCart((s) => s.lines.map((line) => line.productId).sort().join('\n'));
  const { attempt } = useAttempt();
  useAccount();
  const holder = holderOf(attempt);
  const [tick, setTick] = useState(0);
  const [state, setState] = useState<Omit<CartCheck, 'again' | 'forget'>>({ status: 'checking', asked: new Set(), answers: new Map(), lowered: {} });
  useEffect(() => {
    if (ids === '' || holder === undefined) return;
    let live = true;
    const asked = ids.split('\n');
    setState((before) => ({ ...before, status: 'checking' }));
    checkForCustomer(asked).then(
      (checks) => {
        if (!live) return;
        const lowered = applyCheck(checks);
        setState((before) => ({ status: 'done', asked: new Set(asked), answers: new Map(checks.map((c) => [c.productId, c])), lowered: { ...before.lowered, ...lowered } }));
      },
      () => live && setState((before) => ({ ...before, status: 'failed' })),
    );
    return () => {
      live = false;
    };
  }, [ids, tick, holder]);
  useEffect(() => {
    const shown = () => {
      if (document.visibilityState === 'visible') setTick((n) => n + 1);
    };
    // A check that changes nothing writes nothing, so two tabs do not keep asking each other.
    const written = (event: StorageEvent) => {
      if (event.key === CART_KEY) setTick((n) => n + 1);
    };
    document.addEventListener('visibilitychange', shown);
    window.addEventListener('storage', written);
    return () => {
      document.removeEventListener('visibilitychange', shown);
      window.removeEventListener('storage', written);
    };
  }, []);
  return {
    ...state,
    again: () => setTick((n) => n + 1),
    forget: (productId) =>
      setState((before) => {
        const { [productId]: _, ...lowered } = before.lowered;
        return { ...before, lowered };
      }),
  };
}
