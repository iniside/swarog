import { useCallback, useEffect, useRef, useState } from 'react';
import { ApiError } from '../api/error';
import type { Async } from '../lib/useAsync';
import { getFamily } from './catalog';
import type { LiveFamily } from './catalog';
import { readWithOwnHold, useHolder } from './ownHold';

interface Loaded {
  asked: string;
  family?: LiveFamily;
  error?: unknown;
}

/** The family with what the customer's own unpaid order holds counted as theirs. */
async function readFamily(id: string): Promise<LiveFamily> {
  const { value, held } = await readWithOwnHold(() => getFamily(id));
  const own = <T extends { available: number }>(product: T, id: string) => ({ ...product, available: product.available + held(id) });
  return {
    ...value,
    variants: value.variants.map((v) => own(v, v.id)),
    sets: value.sets.map((set) => ({ ...set, parts: set.parts.map((products) => products.map((p) => own(p, p.productId))) })),
  };
}

/** Longer than the gap between the repeats of a held key. */
export const RE_READ_MS = 300;

const answers = ({ asked, family }: Loaded, id: string) => asked === id || family?.id === id || family?.variants.some((v) => v.id === id) === true;

/**
 * The family of the addressed id. It is read again when the address changes, when the page is shown
 * again and when an order of this customer starts or stops holding stock; what is drawn stays meanwhile, and through a failed re-read, as long as it is the
 * addressed product's family. An address the drawn family already answers is read once it has
 * stayed for `RE_READ_MS`: a held arrow key walks through many, and the server limits requests.
 */
export function useFamily(id: string): Async<LiveFamily> & { reload: () => void } {
  const [loaded, setLoaded] = useState<Loaded>({ asked: '' });
  const [tick, setTick] = useState(0);
  const holder = useHolder();
  const drawn = useRef(loaded);
  drawn.current = loaded;
  const readTick = useRef(tick);
  useEffect(() => {
    let live = true;
    const read = () =>
      void readFamily(id).then(
        (family) => live && setLoaded({ asked: id, family }),
        (error: unknown) => {
          const gone = error instanceof ApiError && error.kind === 'NotFound';
          if (live) setLoaded((before) => (!gone && before.family && answers(before, id) ? before : { asked: id, error }));
        },
      );
    const waits = readTick.current === tick && drawn.current.family !== undefined && answers(drawn.current, id);
    readTick.current = tick;
    const timer = waits ? setTimeout(read, RE_READ_MS) : read();
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [id, tick, holder]);
  useEffect(() => {
    const shown = () => {
      if (document.visibilityState === 'visible') setTick((n) => n + 1);
    };
    document.addEventListener('visibilitychange', shown);
    return () => document.removeEventListener('visibilitychange', shown);
  }, []);
  const reload = useCallback(() => {
    setLoaded({ asked: '' });
    setTick((n) => n + 1);
  }, []);
  if (!answers(loaded, id)) return { status: 'loading', reload };
  if (!loaded.family) return { status: 'error', error: loaded.error, reload };
  return { status: 'ready', data: loaded.family, reload };
}
