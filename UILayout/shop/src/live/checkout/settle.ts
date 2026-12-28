import { browserLock } from '../account/lock';
import { takeFromCart } from '../cart';
import type { LiveOrder } from '../orders';
import { forgetAttempt, readAttempt } from './attempt';

/** It was paid, whatever happened to the money afterwards. */
export const wasPaid = ({ state }: LiveOrder) => state !== 'pending' && state !== 'cancelled';

/**
 * This browser opened the payment page of an order that can no longer be paid and is not seen paid: the
 * payment may still be on its way, so the order is asked about for a while before it counts as over.
 */
export const mayStillBePaid = (order: LiveOrder) => {
  const attempt = readAttempt();
  return !order.payable && !wasPaid(order) && attempt?.orderId === order.id && attempt.opened === true;
};

/**
 * Lets go of the attempt whose order is over: the same cart ordered again is a new order. What a paid
 * one bought leaves the cart first, its promo code too, unless it was a request, which is apart from the cart. Under the order's lock, so two tabs do it once.
 */
export const settleOrder = async (order: LiveOrder): Promise<void> => {
  if (order.payable || readAttempt()?.orderId !== order.id) return;
  await browserLock(async () => {
    const attempt = readAttempt();
    if (attempt?.orderId !== order.id) return;
    if (wasPaid(order) && attempt.requestId === undefined) takeFromCart(attempt.lines, attempt.code);
    forgetAttempt();
  }, 'kovan-order');
};
