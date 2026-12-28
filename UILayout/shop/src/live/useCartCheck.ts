import { useEffect, useState } from 'react';
import { applyCheck, CART_KEY } from './cart';
import type { CartLine } from './cart';
import { checkProducts } from './catalog';
import type { ProductCheck } from './catalog';
import { readWithOwnHold, useHolder } from './ownHold';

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

async function checkForCustomer(productIds: string[]): Promise<ProductCheck[]> {
  const { value, held } = await readWithOwnHold(() => checkProducts(productIds));
  return value.map((check) => ({ ...check, available: check.available + held(check.productId) }));
}

/** Asks the server about the cart's products: on opening, when the products change, when an order of this customer starts or stops holding stock, when another tab writes the cart and when the page is shown again. `stored`: these are the lines of the stored cart, which takes the answer over. */
export function useCartCheck(lines: CartLine[], stored: boolean): CartCheck {
  const ids = lines.map((line) => line.productId).sort().join('\n');
  const holder = useHolder();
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
        const lowered = stored ? applyCheck(checks) : {};
        setState((before) => ({ status: 'done', asked: new Set(asked), answers: new Map(checks.map((c) => [c.productId, c])), lowered: { ...before.lowered, ...lowered } }));
      },
      () => live && setState((before) => ({ ...before, status: 'failed' })),
    );
    return () => {
      live = false;
    };
  }, [ids, tick, holder, stored]);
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
