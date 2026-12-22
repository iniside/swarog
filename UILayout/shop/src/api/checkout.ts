import { create } from 'zustand';
import { persist } from 'zustand/middleware';
import { clock } from '../state/clock';
import { findVariantSync } from './catalog';
import { RESERVATION_MS } from './contract/checkout';
import type { CheckoutApi, CheckoutSession, DeliveryOption, StartInput } from './contract/checkout';
import { respond } from './mock/control';
import { ApiError } from './error';
import { lockers, savedAddresses } from './mock/seed/orders';

interface SessionStore {
  sessions: Record<string, CheckoutSession>;
  current?: string;
  soldOut: string[];
}

export const useSessionStore = create<SessionStore>()(persist(() => ({ sessions: {}, soldOut: [] as string[] }), { name: 'kovan-checkout', version: 1 }));

export const deliveryOptions: DeliveryOption[] = [
  { kind: 'courier', carrier: 'DPD', base_price: 1900, days: 1 },
  { kind: 'locker', carrier: 'InPost', base_price: 1290, days: 1 },
  { kind: 'pickup', carrier: 'KOVAN', base_price: 0, days: 1 },
];

export function availableStock(product_id: string): number {
  if (useSessionStore.getState().soldOut.includes(product_id)) return 0;
  return findVariantSync(product_id)?.variant.stock ?? 0;
}

export function markSoldOut(product_id: string) {
  const list = useSessionStore.getState().soldOut;
  if (!list.includes(product_id)) useSessionStore.setState({ soldOut: [...list, product_id] });
}

export function clearSoldOut() {
  useSessionStore.setState({ soldOut: [] });
}

export function createSession(input: StartInput): CheckoutSession {
  const now = clock.now();
  const unavailable = input.items.filter((i) => availableStock(i.product_id) < i.quantity).map((i) => i.product_id);
  const session: CheckoutSession = {
    id: `chk_${Math.random().toString(36).slice(2, 10)}`,
    created_at: now,
    expires_at: now + RESERVATION_MS,
    customer_id: input.customer_id,
    email: input.email,
    items: input.items.map((i) => ({ ...i })),
    unavailable,
    gone: [],
    promo: input.promo,
    gift_card: input.gift_card,
    b2b: input.b2b,
    gift: input.gift,
    gift_message: input.gift_message,
    deliver_on: input.deliver_on,
    method: 'blik',
    status: 'open',
  };
  storeSession(session, true);
  return session;
}

export function storeSession(session: CheckoutSession, makeCurrent = false) {
  const state = useSessionStore.getState();
  useSessionStore.setState({ sessions: { ...state.sessions, [session.id]: session }, current: makeCurrent ? session.id : state.current });
}

export function getSession(id?: string): CheckoutSession | undefined {
  const state = useSessionStore.getState();
  const key = id ?? state.current;
  return key ? state.sessions[key] : undefined;
}

export function patchSession(id: string, patch: Partial<CheckoutSession>): CheckoutSession | undefined {
  const current = getSession(id);
  if (!current) return undefined;
  const next = { ...current, ...patch };
  storeSession(next);
  return next;
}

export const checkoutApi: CheckoutApi = {
  start: (input) =>
    respond(() => {
      if (input.items.length === 0) throw new ApiError('Invalid', 'The cart is empty');
      return createSession(input);
    }),
  get: (id) =>
    respond(() => {
      const session = getSession(id);
      if (!session) throw new ApiError('NotFound', `No checkout ${id}`);
      return session;
    }),
  lockers: () => respond(() => lockers, []),
  deliveryOptions: () => respond(() => deliveryOptions, []),
  savedAddresses: (customer_id) => respond(() => savedAddresses[customer_id] ?? [], []),
};
