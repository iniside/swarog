/** The reads of the reviews part: the public list and the customer's own review. */
import { useCallback, useEffect, useRef, useState } from 'react';
import { getMyReview, listReviews } from './reviews';
import type { MyReview, ReviewPage, ReviewSort } from './reviews';

export interface ListRead {
  /** Null: there is nothing to show. Absent until a read answers. */
  page?: ReviewPage | null;
  /** Which read in the chosen order got no answer: of the first page, or of a further one. */
  failed?: 'first' | 'more';
  loadingMore: boolean;
  reload: () => void;
  more: () => void;
}

export function useReviewList(productId: string, sort: ReviewSort): ListRead {
  /** `sort` is the order the rows and the cursor of `page` were read in, `failed.sort` the one that was asked for. */
  const [state, setState] = useState<{ page?: ReviewPage | null; sort?: ReviewSort; failed?: { read: 'first' | 'more'; sort: ReviewSort }; loadingMore: boolean }>({ loadingMore: false });
  const [round, setRound] = useState(0);
  /** Grows when what is on its way is out of date: its answer is dropped. */
  const turn = useRef(0);
  const loading = useRef(false);
  useEffect(() => {
    const mine = ++turn.current;
    loading.current = false;
    listReviews(productId, sort, '').then(
      (page) => turn.current === mine && setState({ page: page ?? null, sort, loadingMore: false }),
      () => turn.current === mine && setState((before) => ({ ...before, failed: { read: 'first', sort }, loadingMore: false })),
    );
    return () => {
      turn.current += 1;
    };
  }, [productId, sort, round]);

  const reload = useCallback(() => {
    setState((before) => ({ ...before, failed: undefined }));
    setRound((n) => n + 1);
  }, []);

  // Rows of another order are not shown under the chosen one, and their cursor is not good for it.
  const stale = state.sort !== sort;
  const current = stale ? undefined : state.page;
  const more = useCallback(() => {
    if (!current?.next || loading.current) return;
    loading.current = true;
    const mine = turn.current;
    setState((before) => ({ ...before, failed: undefined, loadingMore: true }));
    listReviews(productId, sort, current.next).then(
      (page) => {
        if (turn.current !== mine) return;
        loading.current = false;
        const known = new Set(current.items.map((one) => one.id));
        setState({ page: page ? { ...page, items: [...current.items, ...page.items.filter((one) => !known.has(one.id))] } : null, sort, loadingMore: false });
      },
      () => {
        if (turn.current !== mine) return;
        loading.current = false;
        setState((before) => ({ ...before, failed: { read: 'more', sort }, loadingMore: false }));
      },
    );
  }, [productId, sort, current]);

  const page = stale && state.page ? { ...state.page, items: [], next: '' } : state.page;
  return { page, failed: state.failed?.sort === sort ? state.failed.read : undefined, loadingMore: !stale && state.loadingMore, reload, more };
}

export interface OwnRead {
  /** Null: no review. Absent until a read answers, and where there is no such operation. */
  review?: MyReview | null;
  /** There is no such operation here. */
  absent: boolean;
  failed: boolean;
  reload: () => void;
  /** Takes what a press answered, and reads again. */
  changed: (review: MyReview | null) => void;
}

/** `delay` lets a walk through variants pass without a read for each. */
export function useOwnReview(productId: string, userId: string, delay = 0): OwnRead {
  const [state, setState] = useState<Pick<OwnRead, 'review' | 'absent' | 'failed'>>({ absent: false, failed: false });
  const [round, setRound] = useState(0);
  const turn = useRef(0);
  useEffect(() => {
    const mine = ++turn.current;
    const read = () =>
      void getMyReview(productId, userId).then(
        (review) => turn.current === mine && setState({ review, absent: review === undefined, failed: false }),
        () => turn.current === mine && setState((before) => ({ ...before, failed: true })),
      );
    const timer = delay && round === 0 ? setTimeout(read, delay) : read();
    return () => {
      turn.current += 1;
      clearTimeout(timer);
    };
  }, [productId, userId, round, delay]);

  const reload = useCallback(() => {
    turn.current += 1;
    setState((before) => ({ ...before, failed: false }));
    setRound((n) => n + 1);
  }, []);

  const changed = useCallback(
    (review: MyReview | null) => {
      setState({ review, absent: false, failed: false });
      reload();
    },
    [reload],
  );

  return { ...state, reload, changed };
}
