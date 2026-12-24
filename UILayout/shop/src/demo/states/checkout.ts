import { clearSoldOut, useSessionStore } from '../../api/checkout';
import type { CheckoutSession, PaymentOutcome } from '../../api/contract/checkout';
import { RESERVATION_MS } from '../../api/contract/checkout';
import { savedAddresses } from '../../api/mock/seed/orders';
import { patchOrder, resetOrders } from '../../api/orders';
import { FREE_SHIPPING_FROM, quote, useCart } from '../../state/cart';
import type { CartItem } from '../../state/cart';
import { estimateArrival, expireCheckout, markItemGone, openCheckoutNow, setAddress, setDelivery, setPaymentMethod, submitPayment } from '../../state/checkout';
import { clock } from '../../state/clock';
import { useSession } from '../../state/session';
import { useSettings } from '../../state/settings';
import type { DemoState } from '../types';

const group = { en: 'Checkout and orders', pl: 'Zamówienie i płatność' };

const standard: CartItem[] = [
  { product_id: 'chef-210-oak-satin', quantity: 1 },
  { product_id: 'care-oil-50', quantity: 2 },
];

interface Setup {
  customer?: string;
  view?: 'b2c' | 'b2b';
  gift?: boolean;
  items?: CartItem[];
}

function prepare({ customer, view = 'b2c', gift = false, items = standard }: Setup) {
  clearSoldOut();
  resetOrders();
  useSessionStore.setState({ current: undefined });
  useSettings.setState({ view });
  useCart.setState({ items: items.map((i) => ({ ...i })), saved: [], promo: undefined, gift, giftMessage: undefined, giftDate: undefined, giftCard: undefined });
  const session = useSession.getState();
  if (customer) session.signIn(customer);
  else {
    session.signOut();
    useSession.setState({ guestEmail: undefined });
  }
}

function courier() {
  const cart = useCart.getState();
  const lines = quote(cart.items, undefined, 0, useSettings.getState().view === 'b2b').lines_total;
  return { kind: 'courier' as const, carrier: 'DPD', price: lines >= FREE_SHIPPING_FROM ? 0 : 1900, eta: estimateArrival('courier') };
}

/** How far the checkout got: the delivery comes before the address. */
type Step = 'open' | 'delivery' | 'address';

function checkoutTo(step: Step, setup: Setup = {}): CheckoutSession {
  const customer = setup.customer ?? 'c-anna';
  prepare({ ...setup, customer });
  const session = openCheckoutNow();
  if (step === 'open') return session;
  setDelivery(courier());
  if (step === 'delivery') return session;
  const address = savedAddresses[customer]?.[0]?.address;
  if (address) setAddress(address);
  setPaymentMethod('blik');
  return session;
}

function pay(outcome: PaymentOutcome) {
  return () => {
    checkoutTo('address');
    const orderId = submitPayment('card', outcome);
    return `/checkout/confirming/${orderId}`;
  };
}

function confirmed(guest: boolean) {
  return () => {
    if (guest) {
      prepare({});
      useSession.getState().continueAsGuest('guest.buyer@example.com');
      openCheckoutNow();
      setAddress(savedAddresses['c-ola'][0].address);
      setDelivery(courier());
    } else {
      checkoutTo('address');
    }
    const orderId = submitPayment('blik', 'succeed');
    const now = clock.now();
    patchOrder(orderId, (o) => ({ ...o, state: 'paid', payment: { ...o.payment, confirmed_at: now }, totals: { ...o.totals, amount_paid: o.totals.amount_due } }));
    useCart.getState().clear();
    return `/checkout/confirmed/${orderId}`;
  };
}

function signedIn(customer = 'c-anna', after?: () => void) {
  return () => {
    prepare({ customer, items: [] });
    after?.();
  };
}

const s = (id: string, en: string, pl: string, path: string, setup?: () => void | string): DemoState => ({ id, group, label: { en, pl }, path, setup });

const orderState = (id: string, en: string, pl: string, after?: () => void) => s(`order-${id}`, `Order: ${en}`, `Zamówienie: ${pl}`, `/account/orders/${id}`, signedIn('c-anna', after));

export const checkoutStates: DemoState[] = [
  s('checkout-guest', 'Checkout, sign in or continue as guest', 'Zamówienie, logowanie lub zakup bez konta', '/checkout', () => prepare({})),
  s('checkout-empty', 'Checkout with an empty cart', 'Zamówienie z pustym koszykiem', '/checkout', () => prepare({ customer: 'c-anna', items: [] })),
  s('checkout-address', 'Address step', 'Krok adresu', '/checkout/address', () => {
    checkoutTo('open');
  }),
  s('checkout-address-gift', 'Address step, sent as a gift', 'Krok adresu, wysyłka jako prezent', '/checkout/address', () => {
    checkoutTo('open', { gift: true });
  }),
  s('checkout-address-b2b', 'Address step, business view', 'Krok adresu, widok firmowy', '/checkout/address', () => {
    checkoutTo('open', { customer: 'c-marek', view: 'b2b' });
  }),
  s('checkout-delivery', 'Delivery step', 'Krok dostawy', '/checkout/delivery', () => {
    checkoutTo('open');
  }),
  s('checkout-payment', 'Payment step', 'Krok płatności', '/checkout/payment', () => {
    checkoutTo('address');
  }),
  s('checkout-reservation-ending', 'Reservation about to run out', 'Rezerwacja zaraz wygaśnie', '/checkout/payment', () => {
    checkoutTo('address');
    clock.advance(RESERVATION_MS - 4 * 60 * 1000);
  }),
  s('checkout-expired', 'Reservation expired', 'Rezerwacja wygasła', '/checkout/expired', () => {
    checkoutTo('address');
    clock.advance(RESERVATION_MS + 60 * 1000);
    expireCheckout();
  }),
  s('checkout-item-gone', 'Item sold out during checkout', 'Produkt wyprzedany w trakcie zamówienia', '/checkout/delivery', () => {
    checkoutTo('open');
    markItemGone('chef-210-oak-satin');
  }),
  s('checkout-provider', 'Payment provider page', 'Strona operatora płatności', '/checkout', () => `/pay/${checkoutTo('address').id}`),
  s('confirming', 'Confirming the payment', 'Potwierdzanie płatności', '/checkout', pay('succeed')),
  s('confirming-slow', 'Confirming the payment, slow provider', 'Potwierdzanie płatności, operator zwleka', '/checkout', pay('slow')),
  s('confirming-declined', 'Payment declined by the bank', 'Bank odrzucił płatność', '/checkout', pay('declined')),
  s('confirming-mismatch', 'Payment arrived with a different amount', 'Wpłynęła inna kwota niż w zamówieniu', '/checkout', pay('mismatch')),
  s('confirmed', 'Order confirmed', 'Zamówienie potwierdzone', '/checkout', confirmed(false)),
  s('confirmed-guest', 'Order confirmed, bought as a guest', 'Zamówienie potwierdzone, zakup bez konta', '/checkout', confirmed(true)),
  s('orders', 'Order history', 'Historia zamówień', '/account/orders', signedIn()),
  s('orders-empty', 'Order history, no orders yet', 'Historia zamówień, jeszcze pusta', '/account/orders', signedIn('c-ola')),
  orderState('o-1001', 'waiting for payment', 'czeka na płatność'),
  orderState('o-1002', 'paid, awaiting shipment', 'opłacone, czeka na wysyłkę'),
  orderState('o-1003', 'shipped with a tracking number', 'wysłane z numerem przesyłki'),
  s('order-o-1003-no-tracking', 'Order: shipped without a tracking number', 'Zamówienie: wysłane bez numeru przesyłki', '/account/orders/o-1003', signedIn('c-anna', () => {
    patchOrder('o-1003', (o) => ({ ...o, shipment: { ...o.shipment, tracking_number: undefined } }));
  })),
  orderState('o-1004', 'delivered', 'doręczone'),
  orderState('o-1005', 'refunded', 'zwrócone pieniądze'),
  orderState('o-1006', 'payment disputed by the bank', 'płatność zakwestionowana przez bank'),
  orderState('o-1007', 'cancelled, reservation ran out', 'anulowane, rezerwacja wygasła'),
  orderState('o-1008', 'item out of stock after payment', 'produkt niedostępny po płatności'),
  orderState('o-1009', 'late payment revived the order', 'spóźniona płatność przywróciła zamówienie'),
  orderState('o-1010', 'refund in progress', 'zwrot pieniędzy w toku'),
  orderState('o-1011', 'amount mismatch', 'niezgodna kwota wpłaty'),
  orderState('o-1012', 'shipment cancelled, refunded', 'wysyłka anulowana, pieniądze zwrócone'),
  orderState('o-1013', 'placed by your agent', 'złożone przez twojego agenta'),
  s('return-request', 'Return request for a delivered order', 'Zgłoszenie zwrotu doręczonego zamówienia', '/account/orders/o-1004/return', signedIn()),
  s('return-refunding', 'Return, refund in progress', 'Zwrot, pieniądze w drodze', '/account/returns/r-501', signedIn()),
  s('return-refunded', 'Return, refunded', 'Zwrot, pieniądze oddane', '/account/returns/r-502', signedIn()),
];
