/** The customer's orders, read page by page. */
import { useCallback, useEffect, useRef, useState } from 'react';
import { listOrders } from './orders';
import type { LiveOrder } from './orders';

export interface MyOrders {
  /** Absent until the first page is read. */
  shown?: { orders: LiveOrder[]; next: string };
  /** The first page was not read. */
  failed: boolean;
  more: 'idle' | 'loading' | 'error';
  loadMore: () => void;
  retry: () => void;
}

export function useMyOrders(userId: string): MyOrders {
  const [shown, setShown] = useState<MyOrders['shown']>();
  const [failed, setFailed] = useState(false);
  const [more, setMore] = useState<MyOrders['more']>('idle');
  const [round, setRound] = useState(0);
  const busy = useRef(false);
  /** Grows when the list starts over or is left: an older answer is dropped. */
  const turn = useRef(0);

  useEffect(() => {
    const mine = ++turn.current;
    busy.current = false;
    setFailed(false);
    setMore('idle');
    listOrders('', userId).then(
      (page) => turn.current === mine && setShown(page),
      () => turn.current === mine && setFailed(true),
    );
    return () => {
      turn.current += 1;
    };
  }, [userId, round]);

  const retry = useCallback(() => setRound((n) => n + 1), []);
  const loadMore = () => {
    if (busy.current || !shown?.next) return;
    const mine = turn.current;
    const cursor = shown.next;
    busy.current = true;
    setMore('loading');
    listOrders(cursor, userId).then(
      (page) => {
        if (turn.current !== mine) return;
        busy.current = false;
        setMore('idle');
        setShown((now) => {
          if (!now) return now;
          const have = new Set(now.orders.map((order) => order.id));
          // A cursor that comes back would be walked for ever.
          return { orders: [...now.orders, ...page.orders.filter((order) => !have.has(order.id))], next: page.next === cursor ? '' : page.next };
        });
      },
      () => {
        if (turn.current !== mine) return;
        busy.current = false;
        setMore('error');
      },
    );
  };

  return { shown, failed, more, loadMore, retry };
}
