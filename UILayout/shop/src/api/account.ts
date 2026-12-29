import { create } from 'zustand';
import type { AccountApi, AlertTargets, AuthApi, GiftCard, LoyaltyAccount, NotificationSettings, Profile, SavedAddress, SavedCard, Subscription } from './contract/account';
import { findVariantSync } from './catalog';
import { respond } from './mock/control';
import { ApiError } from './error';
import {
  POINT_VALUE,
  REDEEM_STEP,
  SUBSCRIPTION_DISCOUNT,
  seedAddresses,
  seedAlertTargets,
  seedGiftCards,
  seedLoyalty,
  seedNotifications,
  seedProfile,
  seedSavedCards,
  seedSubscriptions,
} from './mock/seed/account';
import { giftCardBalances } from '../state/cart';
import { clock } from '../state/clock';
import { demoCustomers, useSession } from '../state/session';

export interface AccountRecord {
  profile: Profile;
  addresses: SavedAddress[];
  notifications: NotificationSettings;
  loyalty: LoyaltyAccount;
  subscriptions: Subscription[];
  savedCards: SavedCard[];
  giftCards: GiftCard[];
  alerts: AlertTargets;
}

interface AccountStore {
  records: Record<string, AccountRecord>;
  patch: (customer_id: string, change: (record: AccountRecord) => Partial<AccountRecord>) => AccountRecord;
}

function seed(customer_id: string): AccountRecord {
  const now = clock.now();
  const session = useSession.getState().customer;
  const customer = demoCustomers[customer_id] ?? (session?.id === customer_id ? session : undefined);
  return {
    profile: seedProfile(customer_id, customer?.email ?? '', customer?.name ?? '', now),
    addresses: seedAddresses(customer_id),
    notifications: seedNotifications(customer_id),
    loyalty: seedLoyalty(customer_id, now),
    subscriptions: seedSubscriptions(customer_id, now),
    savedCards: seedSavedCards(customer_id, now),
    giftCards: seedGiftCards(customer_id, now),
    alerts: seedAlertTargets(now),
  };
}

export const useAccount = create<AccountStore>((set, get) => ({
  records: {},
  patch: (customer_id, change) => {
    const current = get().records[customer_id] ?? seed(customer_id);
    const next = { ...current, ...change(current) };
    set({ records: { ...get().records, [customer_id]: next } });
    return next;
  },
}));

export function accountRecord(customer_id: string): AccountRecord {
  const found = useAccount.getState().records[customer_id];
  if (found) return found;
  return useAccount.getState().patch(customer_id, () => ({}));
}

export function resetAccount(customer_id: string) {
  const records = { ...useAccount.getState().records };
  delete records[customer_id];
  useAccount.setState({ records });
}

const NONE_ADDRESSES: SavedAddress[] = [];
const NONE_SUBSCRIPTIONS: Subscription[] = [];
const NONE_SAVED_CARDS: SavedCard[] = [];
const NONE_GIFT_CARDS: GiftCard[] = [];
const NONE_LOYALTY: LoyaltyAccount = { balance: 0, year_points: 0, history: [], vouchers: [] };
const faultEmpty = new Set<unknown>([NONE_ADDRESSES, NONE_SUBSCRIPTIONS, NONE_SAVED_CARDS, NONE_GIFT_CARDS, NONE_LOYALTY]);

export function isFaultEmpty(value: unknown) {
  return faultEmpty.has(value);
}

let seq = 100;
const nextId = (prefix: string) => `${prefix}-${++seq}`;
const code = (prefix: string) => `${prefix}-${Math.random().toString(36).slice(2, 6).toUpperCase()}${(++seq).toString(36).toUpperCase()}`;

export function giftCardBalance(card: GiftCard): number {
  if (card.state === 'spent') return 0;
  return giftCardBalances[card.code] ?? card.history.reduce((sum, e) => sum + e.amount, 0);
}

export const authApi: AuthApi = {
  signIn: (email, password) =>
    respond(() => {
      const wanted = email.trim().toLowerCase();
      const found = Object.values(demoCustomers).find((c) => c.email.toLowerCase() === wanted);
      if (!found || password.length === 0) throw new ApiError('Invalid', 'credentials');
      return { customer_id: found.id };
    }),
  register: (input) =>
    respond(() => {
      const wanted = input.email.trim().toLowerCase();
      if (Object.values(demoCustomers).some((c) => c.email.toLowerCase() === wanted)) throw new ApiError('Conflict', 'email');
      const id = nextId('c-new');
      demoCustomers[id] = { id, name: input.name.trim(), email: wanted };
      useAccount.getState().patch(id, () => ({}));
      return { customer_id: id };
    }),
  requestReset: () => respond(() => undefined),
  completeReset: () => respond(() => undefined),
};

export const accountApi: AccountApi = {
  profile: (id) => respond(() => accountRecord(id).profile),
  saveProfile: (id, change) => respond(() => useAccount.getState().patch(id, (r) => ({ profile: { ...r.profile, ...change } })).profile),
  changePassword: (id, current) =>
    respond(() => {
      if (current.length < 1) throw new ApiError('Invalid', 'current');
      useAccount.getState().patch(id, (r) => ({ profile: { ...r.profile, password_changed_at: clock.now() } }));
    }),
  addresses: (id) => respond(() => accountRecord(id).addresses, NONE_ADDRESSES),
  saveAddress: (id, input) =>
    respond(() => {
      const record = accountRecord(id);
      const existing = input.id ? record.addresses.find((a) => a.id === input.id) : undefined;
      const saved: SavedAddress = { id: existing?.id ?? nextId('a'), label: input.label, address: input.address, is_default: existing?.is_default ?? record.addresses.length === 0 };
      useAccount.getState().patch(id, (r) => ({ addresses: existing ? r.addresses.map((a) => (a.id === saved.id ? saved : a)) : [...r.addresses, saved] }));
      return saved;
    }),
  removeAddress: (id, addressId) =>
    respond(() => {
      const record = accountRecord(id);
      const removed = record.addresses.find((a) => a.id === addressId);
      if (!removed) throw new ApiError('NotFound', addressId);
      useAccount.getState().patch(id, (r) => {
        const rest = r.addresses.filter((a) => a.id !== addressId);
        if (removed.is_default && rest[0]) rest[0] = { ...rest[0], is_default: true };
        return { addresses: rest };
      });
      return removed;
    }),
  restoreAddress: (id, address) =>
    respond(() => {
      useAccount.getState().patch(id, (r) => ({
        addresses: [...r.addresses.map((a) => (address.is_default ? { ...a, is_default: false } : a)), address],
      }));
    }),
  setDefaultAddress: (id, addressId) =>
    respond(() => {
      useAccount.getState().patch(id, (r) => ({ addresses: r.addresses.map((a) => ({ ...a, is_default: a.id === addressId })) }));
    }),
  notifications: (id) => respond(() => accountRecord(id).notifications),
  saveNotifications: (id, notifications) =>
    respond(() => {
      useAccount.getState().patch(id, () => ({ notifications }));
    }),
  loyalty: (id) => respond(() => accountRecord(id).loyalty, NONE_LOYALTY),
  redeem: (id, points) =>
    respond(() => {
      const loyalty = accountRecord(id).loyalty;
      if (points < REDEEM_STEP || points % REDEEM_STEP !== 0 || points > loyalty.balance) throw new ApiError('Invalid', 'points');
      const voucher = { code: code('KOVAN-PTS'), amount: points * POINT_VALUE, points, created_at: clock.now() };
      giftCardBalances[voucher.code] = voucher.amount;
      useAccount.getState().patch(id, (r) => ({
        loyalty: {
          ...r.loyalty,
          balance: r.loyalty.balance - points,
          vouchers: [voucher, ...r.loyalty.vouchers],
          history: [{ id: nextId('p'), at: voucher.created_at, label: { en: 'Points exchanged for a voucher', pl: 'Punkty wymienione na bon' }, points: -points }, ...r.loyalty.history],
        },
      }));
      return voucher;
    }),
  subscriptions: (id) => respond(() => accountRecord(id).subscriptions, NONE_SUBSCRIPTIONS),
  startSubscription: (id, input) =>
    respond(() => {
      const found = findVariantSync(input.product_id);
      if (!found) throw new ApiError('NotFound', input.product_id);
      const now = clock.now();
      const sub: Subscription = {
        id: nextId('s'),
        family_id: found.family.id,
        product_id: input.product_id,
        quantity: 1,
        interval_months: input.interval_months,
        next_at: now + 3 * 24 * 60 * 60 * 1000,
        unit_price: Math.round((found.variant.price * (100 - SUBSCRIPTION_DISCOUNT)) / 100),
        state: 'active',
        started_at: now,
      };
      useAccount.getState().patch(id, (r) => ({ subscriptions: [sub, ...r.subscriptions] }));
      return sub;
    }),
  updateSubscription: (id, subId, change) =>
    respond(() => {
      const record = useAccount.getState().patch(id, (r) => ({ subscriptions: r.subscriptions.map((s) => (s.id === subId ? { ...s, ...change } : s)) }));
      const sub = record.subscriptions.find((s) => s.id === subId);
      if (!sub) throw new ApiError('NotFound', subId);
      return sub;
    }),
  savedCards: (id) => respond(() => accountRecord(id).savedCards, NONE_SAVED_CARDS),
  saveCard: (id) =>
    respond(() => {
      const card: SavedCard = { id: nextId('pm'), brand: 'visa', last_four: '4242', expiry_month: 12, expiry_year: new Date(clock.now()).getFullYear() + 3, state: 'active', schedules: 0 };
      useAccount.getState().patch(id, (r) => ({ savedCards: [card, ...r.savedCards] }));
      return card;
    }),
  removeCard: (id, cardId) =>
    respond(() => {
      useAccount.getState().patch(id, (r) => ({ savedCards: r.savedCards.filter((c) => c.id !== cardId) }));
    }),
  giftCards: (id) => respond(() => accountRecord(id).giftCards, NONE_GIFT_CARDS),
  buyGiftCard: (id, input) =>
    respond(() => {
      const now = clock.now();
      const scheduled = input.deliver_on > now + 60 * 60 * 1000;
      const card: GiftCard = {
        code: code('KOVAN-GIFT'),
        initial: input.amount,
        state: scheduled ? 'scheduled' : 'active',
        recipient: input.recipient_name,
        message: input.message,
        deliver_on: input.deliver_on,
        bought: true,
        history: [{ at: now, label: { en: `Bought for ${input.recipient_name}`, pl: `Kupiona dla: ${input.recipient_name}` }, amount: input.amount }],
      };
      if (!scheduled) giftCardBalances[card.code] = card.initial;
      useAccount.getState().patch(id, (r) => ({ giftCards: [card, ...r.giftCards] }));
      return card;
    }),
  checkGiftCard: (raw) =>
    respond(() => {
      const wanted = raw.trim().toUpperCase();
      if (wanted in giftCardBalances) return { code: wanted, balance: giftCardBalances[wanted]! };
      for (const record of Object.values(useAccount.getState().records)) {
        const card = record.giftCards.find((c) => c.code === wanted);
        if (card) return { code: wanted, balance: giftCardBalance(card) };
      }
      return null;
    }),
  alertTargets: (id) => respond(() => accountRecord(id).alerts),
  setPriceTarget: (id, family_id, target) =>
    respond(() => {
      useAccount.getState().patch(id, (r) => ({ alerts: { ...r.alerts, price_targets: { ...r.alerts.price_targets, [family_id]: target } } }));
    }),
};
