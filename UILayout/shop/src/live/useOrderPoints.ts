/** The points of an order, read with every read of a paid one. */
import { useEffect, useRef, useState } from 'react';
import type { OrderPoints } from '../api/contract/account';
import { isAbsent } from './account/api';
import { wasPaid } from './checkout/settle';
import { readOrderPoints } from './loyalty';
import type { LiveOrder } from './orders';

/** The pauses before the points are asked for again, for as long as the page is open. */
export const AGAIN_MS = [2_000, 5_000, 10_000, 20_000];
/** After it, points nobody has heard of are points the order does not bring. */
const RECENT_MS = 60 * 60_000;

/** The money given back in parts whose points were taken back too, and those points. */
interface Parts {
  money: number;
  taken: number;
}

/** The points follow a payment, a delivery and a refund a little later than the order does. */
function behind({ state, paidAt, refundedInParts = 0 }: LiveOrder, told: OrderPoints | null, parts: Parts) {
  if (!told) return paidAt !== undefined && Date.now() - paidAt < RECENT_MS;
  if (state === 'refunded' || state === 'chargeback') return told.points > 0;
  if (refundedInParts !== parts.money && told.taken_back === parts.taken) return true;
  return state === 'fulfilled' && !told.usable && told.usable_from === undefined;
}

/** `null` while there is nothing to say. A company's order brings none and is not asked about. */
export function useOrderPoints(order: LiveOrder, userId: string): OrderPoints | null {
  const [points, setPoints] = useState<OrderPoints | null>(null);
  const tries = useRef(0);
  const parts = useRef<Parts>({ money: 0, taken: 0 });
  useEffect(() => {
    if (!wasPaid(order) || order.company) return;
    let live = true;
    let timer: ReturnType<typeof setTimeout>;
    const read = async () => {
      let again = true;
      try {
        const told = await readOrderPoints(order.id, userId);
        if (!live) return;
        setPoints(told);
        again = behind(order, told, parts.current);
        if (told && told.taken_back !== parts.current.taken) parts.current = { money: order.refundedInParts ?? 0, taken: told.taken_back };
      } catch (error) {
        if (!live) return;
        // Any other failure leaves what was known.
        if (isAbsent(error)) {
          setPoints(null);
          again = false;
        }
      }
      if (again && tries.current < AGAIN_MS.length) timer = setTimeout(() => void read(), AGAIN_MS[tries.current++]);
    };
    void read();
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [order, userId]);
  return points;
}
