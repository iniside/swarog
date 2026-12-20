import type { Text } from './catalog';
import type { Address, DeliveryKind, PaymentMethod } from './orders';

export type PaymentOutcome = 'succeed' | 'slow' | 'declined' | 'mismatch';
export type CheckoutStatus = 'open' | 'expired' | 'paid';

export const RESERVATION_MS = 35 * 60 * 1000;

export interface CheckoutItem {
  product_id: string;
  quantity: number;
  engraving?: string;
  gift_wrap?: boolean;
}

export interface DeliveryChoice {
  kind: DeliveryKind;
  carrier: string;
  price: number;
  eta: number;
  locker_id?: string;
}

export interface CheckoutSession {
  id: string;
  created_at: number;
  expires_at: number;
  customer_id?: string;
  email: string;
  items: CheckoutItem[];
  unavailable: string[];
  gone: string[];
  promo?: string;
  gift_card?: string;
  b2b: boolean;
  gift: boolean;
  gift_message?: string;
  deliver_on?: string;
  address?: Address;
  recipient?: Address;
  delivery?: DeliveryChoice;
  method: PaymentMethod;
  outcome?: PaymentOutcome;
  order_id?: string;
  status: CheckoutStatus;
}

export interface Locker {
  id: string;
  name: string;
  street: string;
  x: number;
  y: number;
  hours: Text;
  distance_m: number;
}

export interface DeliveryOption {
  kind: DeliveryKind;
  carrier: string;
  base_price: number;
  days: number;
}

export interface SavedAddress {
  id: string;
  label: Text;
  address: Address;
  default?: boolean;
}

export interface StartInput {
  items: CheckoutItem[];
  email: string;
  customer_id?: string;
  promo?: string;
  gift_card?: string;
  b2b: boolean;
  gift: boolean;
  gift_message?: string;
  deliver_on?: string;
}

export interface CheckoutApi {
  start(input: StartInput): Promise<CheckoutSession>;
  get(id: string): Promise<CheckoutSession>;
  lockers(): Promise<Locker[]>;
  deliveryOptions(): Promise<DeliveryOption[]>;
  savedAddresses(customer_id: string): Promise<SavedAddress[]>;
}
