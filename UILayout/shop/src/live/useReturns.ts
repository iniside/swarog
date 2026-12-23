/** The returns of one order, read with every read of the order. */
import { useCallback, useEffect, useRef, useState } from 'react';
import { wasPaid } from './checkout/settle';
import type { LiveOrder } from './orders';
import { getReturns, isOpen } from './returns';
import type { LiveReturn, LiveReturns } from './returns';

export interface ReturnsRead {
  /** Null: there is nothing to show. Absent until a read answers. */
  data?: LiveReturns | null;
  /** The last read got no answer. */
  failed: boolean;
  reload: () => void;
  /** Takes a return as a press answered it, and reads again. */
  changed: (answered: LiveReturn) => void;
}

export function useReturns(order: LiveOrder, userId: string): ReturnsRead {
  const [state, setState] = useState<Pick<ReturnsRead, 'data' | 'failed'>>({ failed: false });
  const [round, setRound] = useState(0);
  /** Grows when what is on its way is out of date: its answer is dropped. */
  const turn = useRef(0);
  useEffect(() => {
    if (!wasPaid(order)) return;
    const mine = ++turn.current;
    getReturns(order.id, userId).then(
      (found) => turn.current === mine && setState({ data: found ?? null, failed: false }),
      () => turn.current === mine && setState((before) => ({ ...before, failed: true })),
    );
    return () => {
      turn.current += 1;
    };
  }, [order, userId, round]);

  const reload = useCallback(() => {
    turn.current += 1;
    setState((before) => ({ ...before, failed: false }));
    setRound((n) => n + 1);
  }, []);

  const changed = useCallback(
    (answered: LiveReturn) => {
      setState((before) => {
        const data = before.data;
        if (!data) return before;
        const known = data.returns.some((one) => one.id === answered.id);
        const returns = known ? data.returns.map((one) => (one.id === answered.id ? answered : one)) : [answered, ...data.returns];
        return { ...before, data: { ...data, canAsk: data.canAsk && !isOpen(answered.state), returns } };
      });
      reload();
    },
    [reload],
  );

  return { ...state, reload, changed };
}
