/**
 * The checkout of an approved request: its lines take the place of the stored cart, which is neither read nor
 * written meanwhile. The address of the page says which request it is, so each tab has its own and a reload finds it.
 */
import { createContext, useContext } from 'react';
import type { CartLine } from './cart';
import type { OrderLine } from './orders';

export interface RequestOrder {
  id: string;
  companyId: string;
  lines: CartLine[];
  /** What was asked for, whatever is ordered now. */
  asked: { lines: OrderLine[]; method: string | null };
  setQuantity: (productId: string, quantity: number) => void;
  removeLine: (productId: string) => void;
  /** Goes back to the lines and the delivery that were asked for. */
  restore: () => void;
}

export const RequestOrderContext = createContext<RequestOrder | undefined>(undefined);
/** Undefined where the stored cart is ordered. */
export const useRequestOrder = () => useContext(RequestOrderContext);

export const requestCheckout = (companyId: string, id: string) => `/checkout/request/${encodeURIComponent(companyId)}/${encodeURIComponent(id)}`;

/** The checkout an order was sent from. */
export const checkoutOf = (sent?: { companyId?: string; requestId?: string }) => (sent?.companyId !== undefined && sent.requestId !== undefined ? requestCheckout(sent.companyId, sent.requestId) : '/checkout');

/** Where the steps of this checkout and the page of its products are. */
export function useCheckoutPaths() {
  const request = useRequestOrder();
  const start = checkoutOf(request && { companyId: request.companyId, requestId: request.id });
  return { start, products: request ? `${start}/products` : '/cart' };
}
