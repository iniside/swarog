/** The pictures of the products a page puts into the cart, as the family cards tell them. */
import { useRef } from 'react';
import { useCart } from './cart';
import { familyCards } from './catalog';

export function usePictures() {
  const known = useRef(new Map<string, string | undefined>());
  return {
    /** Reads those not read yet, up to 50. One that was not read is left out: the line goes into the cart without it. */
    async read(productIds: string[]) {
      const wanted = productIds.filter((id) => !known.current.has(id));
      if (wanted.length === 0) return;
      for (const id of wanted) known.current.set(id, undefined);
      try {
        for (const { productIds: ids, card } of await familyCards(wanted)) for (const id of ids) known.current.set(id, card.image?.path);
      } catch {
        for (const id of wanted) known.current.delete(id);
      }
    },
    /** The picture for the cart, `told` before one that was read; none for a line that has its own. */
    of: (productId: string, told?: string) => (useCart.getState().lines.some((line) => line.productId === productId && line.image !== undefined) ? undefined : (told ?? known.current.get(productId))),
  };
}
