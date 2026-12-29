import type { Lang, Text } from './catalog';
import type { Address } from './orders';

export interface Profile {
  customer_id: string;
  first_name: string;
  last_name: string;
  email: string;
  phone: string;
  language: Lang;
  member_since: number;
  password_changed_at: number;
}

export interface SavedAddress {
  id: string;
  label: string;
  address: Address;
  is_default: boolean;
}

export type Channel = 'email' | 'sms' | 'push';
export type Topic = 'orders' | 'back_in_stock' | 'price_drops' | 'drops' | 'agent_approvals';
export type NotificationSettings = Record<Topic, Record<Channel, boolean>>;

/** The points of a customer, as `api/loyalty` tells them. */
export interface PointsLevel {
  name: Text;
  from_points: number;
  /** 125 is 1.25 points for every 1 zł. */
  points_per_100_zl: number;
}

export interface WaitingPoints {
  points: number;
  /** The first day they can be used, `YYYY-MM-DD` in UTC; absent until the order is delivered. */
  usable_from?: string;
}

export interface Standing {
  /** What can be used now; it can be below zero. */
  balance: number;
  waiting: WaitingPoints[];
  days_after_delivery: number;
  /** Rising; never empty. */
  levels: PointsLevel[];
  /** The place of the customer's level in `levels`. */
  level: number;
  year_points: number;
  /** Absent on the highest level. */
  to_next_level?: number;
}

/** What one paid order brings. */
export interface OrderPoints {
  /** After what was taken back; never below zero. */
  points: number;
  taken_back: number;
  usable: boolean;
  /** As in `WaitingPoints`. */
  usable_from?: string;
  days_after_delivery: number;
}

export const MOVEMENT_KINDS = ['earned', 'taken_back', 'given_back', 'correction', 'spent', 'spending_returned', 'other'] as const;
export type MovementKind = (typeof MOVEMENT_KINDS)[number];

export interface Movement {
  id: string;
  /** RFC 3339 in UTC. */
  at: string;
  kind: MovementKind;
  points: number;
  order_id?: string;
}

export interface LoyaltyAccount {
  standing: Standing;
  /** The newest first. */
  history: Movement[];
}

export type SubscriptionState = 'starting' | 'active' | 'paused' | 'ended';

export interface Subscription {
  id: string;
  family_id: string;
  product_id: string;
  quantity: number;
  interval_months: number;
  next_at: number;
  unit_price: number;
  state: SubscriptionState;
  started_at: number;
  /** The next delivery is passed over; its day stays, and the skip can be taken back until then. */
  skip_next?: boolean;
  /** What is in the way of the next delivery, in a word of `subscriptions`. */
  obstacle?: string;
  /** The card is being charged for the next delivery. */
  charging?: boolean;
  /** Until when an ended one can be taken up again. */
  take_up_until?: number;
}

export interface SavedCard {
  id: string;
  brand: string;
  last_four: string;
  expiry_month: number;
  expiry_year: number;
  state: 'active' | 'expired';
  /** How many repeated payments use it. */
  schedules: number;
}

export type GiftCardState = 'active' | 'scheduled' | 'spent' | 'blocked' | 'closed';

export interface GiftCardEntry {
  at: number;
  label: Text;
  amount: number;
}

export interface GiftCard {
  code: string;
  initial: number;
  state: GiftCardState;
  received_from?: string;
  recipient?: string;
  message?: string;
  deliver_on?: number;
  bought: boolean;
  history: GiftCardEntry[];
}

export interface GiftCardPurchase {
  amount: number;
  recipient_name: string;
  recipient_email: string;
  message: string;
  deliver_on: number;
}

export interface AlertTargets {
  price_targets: Record<string, number>;
  stock_since: Record<string, number>;
}

export interface Registration {
  name: string;
  email: string;
  password: string;
  marketing: boolean;
}

export interface AuthApi {
  signIn(email: string, password: string): Promise<{ customer_id: string }>;
  register(input: Registration): Promise<{ customer_id: string }>;
  requestReset(email: string): Promise<void>;
  completeReset(password: string): Promise<void>;
}

export interface AccountApi {
  profile(customer_id: string): Promise<Profile>;
  saveProfile(customer_id: string, patch: Partial<Omit<Profile, 'customer_id' | 'member_since'>>): Promise<Profile>;
  changePassword(customer_id: string, current: string, next: string): Promise<void>;
  addresses(customer_id: string): Promise<SavedAddress[]>;
  saveAddress(customer_id: string, address: Omit<SavedAddress, 'id' | 'is_default'> & { id?: string }): Promise<SavedAddress>;
  removeAddress(customer_id: string, id: string): Promise<SavedAddress>;
  restoreAddress(customer_id: string, address: SavedAddress): Promise<void>;
  setDefaultAddress(customer_id: string, id: string): Promise<void>;
  notifications(customer_id: string): Promise<NotificationSettings>;
  saveNotifications(customer_id: string, settings: NotificationSettings): Promise<void>;
  loyalty(customer_id: string): Promise<LoyaltyAccount>;
  subscriptions(customer_id: string): Promise<Subscription[]>;
  startSubscription(customer_id: string, input: { product_id: string; interval_months: number; quantity: number }): Promise<Subscription>;
  updateSubscription(customer_id: string, id: string, patch: Partial<Pick<Subscription, 'interval_months' | 'state' | 'next_at' | 'skip_next' | 'quantity' | 'obstacle' | 'charging' | 'take_up_until'>>): Promise<Subscription>;
  savedCards(customer_id: string): Promise<SavedCard[]>;
  /** What the provider's page would do: the card typed there is saved. */
  saveCard(customer_id: string): Promise<SavedCard>;
  removeCard(customer_id: string, id: string): Promise<void>;
  giftCards(customer_id: string): Promise<GiftCard[]>;
  buyGiftCard(customer_id: string, input: GiftCardPurchase): Promise<GiftCard>;
  checkGiftCard(code: string): Promise<{ code: string; balance: number } | null>;
  alertTargets(customer_id: string): Promise<AlertTargets>;
  setPriceTarget(customer_id: string, family_id: string, target: number): Promise<void>;
}
