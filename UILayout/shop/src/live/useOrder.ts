import { useCallback, useEffect, useState } from 'react';
import { useAccount } from './account/session';
import { mayStillBePaid } from './checkout/settle';
import { getOrder } from './orders';
import type { LiveOrder } from './orders';

/** The pauses between the reads of an order whose payment may still arrive; after the last one the page stops asking. */
export const POLL_MS = [2_000, 3_000, 5_000, 8_000, 13_000, 21_000, 30_000];

/** The clock the time left is counted on: the computer's clock being set does not move it. */
export const now = () => performance.now();

export interface OrderRead {
  /** The last one read; absent once read when the user has no such order. */
  order?: LiveOrder;
  /** When it can no longer be paid, on `now`'s scale. */
  endsAt?: number;
  /** The server has answered at least once. */
  read: boolean;
  /** The last try got no answer. */
  failed: boolean;
  /** Another read is coming by itself. */
  asking: boolean;
  again: () => void;
  /** Shows the order a change of it answered, and reads again. */
  take: (order: LiveOrder) => void;
}

const held = (order?: LiveOrder) => ({ order, endsAt: order?.timeLeft === undefined ? undefined : now() + order.timeLeft });

export function useOrder(id: string, userId: string): OrderRead {
  const [state, setState] = useState<Omit<OrderRead, 'again' | 'take'>>({ read: false, failed: false, asking: true });
  const [round, setRound] = useState(0);
  const { renewed } = useAccount();
  const again = useCallback(() => setRound((n) => n + 1), []);
  const take = useCallback(
    (order: LiveOrder) => {
      setState((before) => ({ ...before, ...held(order) }));
      again();
    },
    [again],
  );
  useEffect(() => {
    let live = true;
    let timer: ReturnType<typeof setTimeout>;
    let tries = 0;
    let waits = false;
    setState((before) => ({ ...before, failed: false, asking: true }));
    const read = async () => {
      let answer: { order?: LiveOrder } | undefined;
      try {
        answer = { order: await getOrder(id, userId) };
      } catch {
        // What was read before stays.
      }
      if (!live) return;
      if (answer) waits = answer.order !== undefined && (answer.order.payable || answer.order.charging === true || mayStillBePaid(answer.order));
      const asking = waits && tries < POLL_MS.length;
      if (answer) setState({ ...held(answer.order), read: true, failed: false, asking });
      else setState((before) => ({ ...before, failed: true, asking }));
      if (asking) timer = setTimeout(() => void read(), POLL_MS[tries++]);
    };
    void read();
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [id, userId, round, renewed]);
  useEffect(() => {
    const shown = () => {
      if (document.visibilityState === 'visible') again();
    };
    document.addEventListener('visibilitychange', shown);
    return () => document.removeEventListener('visibilitychange', shown);
  }, [again]);
  return { ...state, again, take };
}
