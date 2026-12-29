/** Orders read page by page, newest first. */
import { useCallback, useEffect, useRef, useState } from 'react';

export interface Page<T> {
  orders: T[];
  /** The cursor of the next page; empty on the last one. */
  next: string;
}

export interface OrderPages<T> {
  /** Absent until the first page is read. */
  shown?: Page<T>;
  /** The first page was not read; `shown` is then what was read before, if anything was. */
  failed: boolean;
  more: 'idle' | 'loading' | 'error';
  loadMore: () => void;
  retry: () => void;
}

/** The same with why the last read failed. Both functions have to stay the same between renders. */
export function useProblemPages<T extends { id: string }, P>(load: (cursor: string) => Promise<Page<T>>, problemOf: (error: unknown) => P): { pages: OrderPages<T>; problem?: P } {
  const [problem, setProblem] = useState<P>();
  const told = useCallback(
    async (cursor: string) => {
      try {
        const page = await load(cursor);
        setProblem(undefined);
        return page;
      } catch (error) {
        setProblem(() => problemOf(error));
        throw error;
      }
    },
    [load, problemOf],
  );
  return { pages: useOrderPages(told), problem };
}

/** The list starts over whenever `load` is another function. */
export function useOrderPages<T extends { id: string }>(load: (cursor: string) => Promise<Page<T>>): OrderPages<T> {
  const [shown, setShown] = useState<Page<T>>();
  const [failed, setFailed] = useState(false);
  const [more, setMore] = useState<OrderPages<T>['more']>('idle');
  const [round, setRound] = useState(0);
  const busy = useRef(false);
  /** Grows when the list starts over or is left: an older answer is dropped. */
  const turn = useRef(0);

  useEffect(() => {
    const mine = ++turn.current;
    busy.current = false;
    setFailed(false);
    setMore('idle');
    load('').then(
      (page) => turn.current === mine && setShown(page),
      () => turn.current === mine && setFailed(true),
    );
    return () => {
      turn.current += 1;
    };
  }, [load, round]);

  const retry = useCallback(() => setRound((n) => n + 1), []);
  const loadMore = () => {
    if (busy.current || !shown?.next) return;
    const mine = turn.current;
    const cursor = shown.next;
    busy.current = true;
    setMore('loading');
    load(cursor).then(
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
