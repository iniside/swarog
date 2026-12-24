import { create } from 'zustand';
import { getSession } from '../api/checkout';
import type { Text } from '../api/contract/catalog';
import { mockControl } from '../api/mock/control';
import { families } from '../api/mock/seed/catalog';
import { lockers, savedAddresses } from '../api/mock/seed/orders';
import { FREE_SHIPPING_FROM, useCart } from '../state/cart';
import { advanceOrder, checkoutQuote, estimateArrival, openCheckoutNow, setAddress, setDelivery, setPaymentMethod, submitPayment } from '../state/checkout';
import { closeChat } from '../state/chat';
import { clock } from '../state/clock';
import { DEMO_CUSTOMER_ID, useSession } from '../state/session';
import { useSettings } from '../state/settings';

/**
 * "Play demo": one scripted run through the whole journey with "Under the hood" on.
 * Every step calls the same flow functions the pages call, so the platform events,
 * the reservation and the order are the real mock flow, not a recording.
 */

interface PlayState {
  running: boolean;
  caption?: Text;
  step: number;
  total: number;
}

export const usePlay = create<PlayState>(() => ({ running: false, step: 0, total: 0 }));

type Navigate = (to: string) => void;

interface Run {
  navigate: Navigate;
  checkoutId?: string;
  orderId?: string;
}

interface Step {
  caption: Text;
  /** How long the step stays on screen, in milliseconds. */
  hold: number;
  run: (ctx: Run) => void;
}

const QUERY = 'A gift for my father who cooks a lot, under 800 zł';
const ENGRAVING = 'TATA 60';

function inStock(familyId: string): string | undefined {
  const family = families.find((f) => f.id === familyId);
  return family?.variants.find((v) => v.stock > 0)?.product_id;
}

const steps: Step[] = [
  {
    caption: {
      en: 'A visitor arrives. "Under the hood" is on: the panel shows what the platform does behind every step.',
      pl: 'Ktoś wchodzi do sklepu. Tryb „Pod maską” jest włączony: panel pokazuje, co platforma robi przy każdym kroku.',
    },
    hold: 4200,
    run: ({ navigate }) => navigate('/'),
  },
  {
    caption: {
      en: 'They describe what they need in plain words. The shop reads the intent: a gift, a cook, a budget.',
      pl: 'Opisuje potrzebę zwykłymi słowami. Sklep odczytuje intencję: prezent, gotowanie, budżet.',
    },
    hold: 7000,
    run: ({ navigate }) => navigate(`/search?q=${encodeURIComponent(QUERY)}`),
  },
  {
    caption: {
      en: 'The chef knife. Price and stock are read live from the warehouse system through Swarog.',
      pl: 'Nóż szefa. Cena i stan pochodzą na żywo z systemu magazynowego, przez Swarog.',
    },
    hold: 5200,
    run: ({ navigate }) => navigate('/product/chef-210'),
  },
  {
    caption: {
      en: 'The configurator: handle wood, finish and an engraving, shown in 3D. The price follows every choice.',
      pl: 'Konfigurator: drewno rękojeści, wykończenie i grawer, pokazane w 3D. Cena podąża za każdym wyborem.',
    },
    hold: 6500,
    run: ({ navigate }) => {
      const variant = inStock('chef-210');
      navigate(`/product/chef-210/configure?${variant ? `variant=${encodeURIComponent(variant)}&` : ''}engrave=${encodeURIComponent(ENGRAVING)}`);
    },
  },
  {
    caption: {
      en: 'Into the cart, with care oil. Opening the cart re-checks stock with the warehouse.',
      pl: 'Do koszyka, razem z olejem do pielęgnacji. Otwarcie koszyka ponownie sprawdza stan w magazynie.',
    },
    hold: 5200,
    run: ({ navigate }) => {
      const cart = useCart.getState();
      cart.clear();
      const knife = inStock('chef-210');
      const oil = inStock('care-oil');
      if (knife) cart.add(knife, 1, { engraving: ENGRAVING });
      if (oil) cart.add(oil, 1);
      navigate('/cart');
    },
  },
  {
    caption: {
      en: 'Checkout starts. The warehouse reserves the items for 35 minutes; the countdown is the real reservation.',
      pl: 'Zaczyna się zamówienie. Magazyn rezerwuje produkty na 35 minut; licznik pokazuje prawdziwą rezerwację.',
    },
    hold: 5200,
    run: (ctx) => {
      useSession.getState().signIn(DEMO_CUSTOMER_ID);
      ctx.checkoutId = openCheckoutNow().id;
      ctx.navigate('/checkout/delivery');
    },
  },
  {
    caption: {
      en: 'Delivery to a parcel locker picked on the map, then who collects it.',
      pl: 'Dostawa do paczkomatu wybranego na mapie, potem dane odbiorcy.',
    },
    hold: 4800,
    run: (ctx) => {
      const session = ctx.checkoutId ? getSession(ctx.checkoutId) : undefined;
      const free = session ? checkoutQuote(session, 0).lines_total >= FREE_SHIPPING_FROM : false;
      setDelivery({ kind: 'locker', carrier: 'InPost', price: free ? 0 : 1290, eta: estimateArrival('locker'), locker_id: lockers[0]?.id }, ctx.checkoutId);
      ctx.navigate('/checkout/address');
    },
  },
  {
    caption: {
      en: 'Review and pay. BLIK is chosen; the shop never sees or stores payment details.',
      pl: 'Podsumowanie i płatność. Wybrany BLIK; sklep nie widzi i nie przechowuje danych płatniczych.',
    },
    hold: 5200,
    run: (ctx) => {
      const saved = savedAddresses[DEMO_CUSTOMER_ID]?.find((a) => a.default) ?? savedAddresses[DEMO_CUSTOMER_ID]?.[0];
      const locker = lockers[0];
      if (saved && locker) setAddress({ ...saved.address, line1: locker.street, line2: locker.id }, {}, ctx.checkoutId);
      setPaymentMethod('blik', ctx.checkoutId);
      ctx.navigate('/checkout/payment');
    },
  },
  {
    caption: {
      en: 'The customer leaves for the payment provider. This page is a simulation: no money moves.',
      pl: 'Klient przechodzi do operatora płatności. Ta strona to symulacja: żadne pieniądze nie są pobierane.',
    },
    hold: 4200,
    run: (ctx) => ctx.navigate(`/pay/${ctx.checkoutId ?? ''}`),
  },
  {
    caption: {
      en: 'Back in the shop the order is only "pending". It becomes paid when the provider\'s confirmation arrives, never on the redirect.',
      pl: 'Po powrocie zamówienie ma tylko status „oczekuje”. Opłacone staje się dopiero po potwierdzeniu od operatora, nigdy po samym przekierowaniu.',
    },
    hold: 7200,
    run: (ctx) => {
      ctx.orderId = submitPayment('blik', 'succeed', ctx.checkoutId);
      ctx.navigate(`/checkout/confirming/${ctx.orderId}`);
    },
  },
  {
    caption: {
      en: 'Payment confirmed. The order went to the warehouse system, the warehouse accepted it, the email is out.',
      pl: 'Płatność potwierdzona. Zamówienie trafiło do systemu magazynowego, magazyn je przyjął, e-mail wysłany.',
    },
    hold: 5600,
    run: (ctx) => ctx.navigate(`/checkout/confirmed/${ctx.orderId ?? ''}`),
  },
  {
    caption: {
      en: 'The order page. The warehouse packs the parcel and hands it to the carrier: tracking appears.',
      pl: 'Strona zamówienia. Magazyn pakuje paczkę i przekazuje ją przewoźnikowi: pojawia się śledzenie.',
    },
    hold: 6200,
    run: (ctx) => {
      ctx.navigate(`/account/orders/${ctx.orderId ?? ''}`);
      if (ctx.orderId) advanceOrder(ctx.orderId);
    },
  },
  {
    caption: {
      en: 'Delivered. One journey, every step backed by a platform event you can open in the panel.',
      pl: 'Doręczone. Jedna ścieżka, a za każdym krokiem zdarzenie platformy, które można otworzyć w panelu.',
    },
    hold: 6500,
    run: (ctx) => {
      if (ctx.orderId) advanceOrder(ctx.orderId);
    },
  },
];

let token = 0;
let timer: number | undefined;

function runStep(index: number, ctx: Run, mine: number) {
  if (mine !== token) return;
  const step = steps[index];
  if (!step) {
    usePlay.setState({ running: false, caption: undefined, step: 0, total: 0 });
    return;
  }
  usePlay.setState({ running: true, caption: step.caption, step: index + 1, total: steps.length });
  try {
    step.run(ctx);
  } catch {
    stopDemo();
    return;
  }
  timer = window.setTimeout(() => runStep(index + 1, ctx, mine), step.hold);
}

export function startDemo(navigate: Navigate) {
  stopDemo();
  mockControl.fault = 'none';
  clock.reset();
  closeChat();
  useSettings.getState().set({ hood: true, view: 'b2c' });
  token += 1;
  runStep(0, { navigate }, token);
}

export function stopDemo() {
  token += 1;
  if (timer !== undefined) window.clearTimeout(timer);
  timer = undefined;
  usePlay.setState({ running: false, caption: undefined, step: 0, total: 0 });
}
