/** The pages of the listing under one question. */
import { useCallback, useEffect, useRef, useState } from 'react';
import { ApiError } from '../api/error';
import { listPage } from './catalog';
import type { Facets, LiveCard, Page } from './catalog';
import { readQuestion, requestOf } from './question';
import type { Question } from './question';

interface Shown {
  /** The address form of the question these cards answer. */
  search: string;
  cards: LiveCard[];
  cursor: string;
  facets?: Facets;
  suggestion?: string;
}

export interface Listing {
  /** `error`: the question was not answered; `shown` is still the last answer there was. */
  status: 'loading' | 'ready' | 'error';
  shown?: Shown;
  more: 'idle' | 'loading' | 'error';
  loadMore: () => void;
  retry: () => void;
  /** The server refused the question itself, so asking it again would not help. */
  refused: boolean;
}

/** A card that changed between two pages can be on both. */
const fresh = (have: LiveCard[], add: LiveCard[]) => {
  const ids = new Set(have.map((card) => card.id));
  return [...have, ...add.filter((card) => !ids.has(card.id) && ids.add(card.id))];
};

/**
 * `search` is `writeQuestion` of the question, so a new object for the same question asks nothing. A page that reads
 * more than the list with `read` names in `about` what that depends on: a change of it asks again from the first page.
 */
export function useListing(search: string, read: (asked: object, cursor: string) => Promise<Page> = listPage, about = ''): Listing {
  const [shown, setShown] = useState<Shown>();
  const [status, setStatus] = useState<Listing['status']>('loading');
  const [more, setMore] = useState<Listing['more']>('idle');
  const [tick, setTick] = useState(0);
  // The question that was refused, so that a newer one does not inherit it.
  const [refusedSearch, setRefusedSearch] = useState<string>();
  // Grows with every question: an answer to an older one is dropped.
  const turn = useRef(0);
  const busy = useRef(false);
  const question = useRef<Question>(undefined);
  question.current = readQuestion(new URLSearchParams(search));

  useEffect(() => {
    const mine = ++turn.current;
    busy.current = false;
    setStatus('loading');
    setMore('idle');
    setRefusedSearch(undefined);
    read(requestOf(question.current!), '').then(
      (page) => {
        if (turn.current !== mine) return;
        setShown({ ...page, search, cards: fresh([], page.cards) });
        setStatus('ready');
      },
      (error: unknown) => {
        if (turn.current !== mine) return;
        setStatus('error');
        if (error instanceof ApiError && error.kind === 'Invalid') setRefusedSearch(search);
      },
    );
    return () => {
      turn.current += 1;
    };
  }, [search, tick, about]);

  const retry = useCallback(() => setTick((n) => n + 1), []);
  const loadMore = () => {
    if (busy.current || status !== 'ready' || !shown?.cursor) return;
    const mine = turn.current;
    const { cursor } = shown;
    busy.current = true;
    setMore('loading');
    read(requestOf(question.current!), cursor).then(
      (page) => {
        if (turn.current !== mine) return;
        busy.current = false;
        setMore('idle');
        // A cursor that comes back would be walked for ever.
        setShown((now) => now && { ...now, cards: fresh(now.cards, page.cards), cursor: page.cursor === cursor ? '' : page.cursor });
      },
      (error: unknown) => {
        if (turn.current !== mine) return;
        busy.current = false;
        // A refused cursor: the walk starts again from the first page, which carries none.
        if (error instanceof ApiError && error.kind === 'Invalid') retry();
        else setMore('error');
      },
    );
  };

  return { status, shown, more, loadMore, retry, refused: refusedSearch === search };
}
