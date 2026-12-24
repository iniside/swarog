/** The chosen delivery method and what it costs with the cart, for the steps that show it and do not choose it. */
import { useRef } from 'react';
import { useAsync } from '../../lib/useAsync';
import { listDeliveryMethods, offeredIn, priceFor } from '../delivery';
import type { DeliveryMethod } from '../delivery';
import { deliveryWith, useCartPricing } from '../useCartPricing';
import type { CartRows } from '../useCartRows';
import { useDraft } from './draft';

export function useDelivery(cart: CartRows) {
  const methods = useAsync(listDeliveryMethods, []);
  const { method } = useDraft();
  /** The last list read, drawn while the next one is on its way. */
  const read = useRef<DeliveryMethod[]>(undefined);
  if (methods.status === 'ready') read.current = methods.data;
  const checked = cart.check.status === 'done';
  const { offered, others } = offeredIn(read.current ?? [], cart.currency);
  const chosen = offered.find((m) => m.key === method);
  const byPage = chosen ? priceFor(chosen, cart.sum) : method === null && read.current && offered.length === 0 && !others && checked ? null : undefined;
  const pricing = useCartPricing(cart, { method, offered: chosen?.key, waiting: !read.current && methods.status === 'loading', reread: methods.reload });
  return { methods, chosen, pricing, delivery: deliveryWith(pricing, method, byPage) };
}
