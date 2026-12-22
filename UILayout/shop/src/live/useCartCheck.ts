import { useEffect, useState } from 'react';
import { applyCheck, useCart } from './cart';
import { checkProducts } from './catalog';
import type { ProductCheck } from './catalog';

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

/** Asks the server about the cart's products: on opening, when the products change and when the page is shown again. */
export function useCartCheck(): CartCheck {
  const ids = useCart((s) => s.lines.map((line) => line.productId).sort().join('\n'));
  const [tick, setTick] = useState(0);
  const [state, setState] = useState<Omit<CartCheck, 'again' | 'forget'>>({ status: 'checking', asked: new Set(), answers: new Map(), lowered: {} });
  useEffect(() => {
    if (ids === '') return;
    let live = true;
    const asked = ids.split('\n');
    setState((before) => ({ ...before, status: 'checking' }));
    checkProducts(asked).then(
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
  }, [ids, tick]);
  useEffect(() => {
    const shown = () => {
      if (document.visibilityState === 'visible') setTick((n) => n + 1);
    };
    document.addEventListener('visibilitychange', shown);
    return () => document.removeEventListener('visibilitychange', shown);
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
