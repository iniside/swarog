import type { Text } from './catalog';

export type OrderState = 'pending' | 'paid' | 'fulfilled' | 'refunded' | 'chargeback' | 'cancelled';
export type ShipmentState = 'awaiting' | 'shipped' | 'delivered' | 'cancelled';
export type OrderIssue = 'out_of_stock_after_payment' | 'late_payment_revived' | 'refund_in_progress' | 'amount_mismatch';
export type PaymentMethod = 'card' | 'blik';
export type DeliveryKind = 'courier' | 'locker' | 'pickup';

export interface Address {
  name: string;
  line1: string;
  line2?: string;
  postcode: string;
  city: string;
  country: 'PL';
  phone: string;
  company?: string;
  vat_id?: string;
}

export interface OrderLine {
  product_id: string;
  family_id: string;
  name: Text;
  detail: Text;
  quantity: number;
  unit_price: number;
  engraving?: string;
  gift_wrap?: boolean;
}

/** What a shipped parcel asks to be told apart from being on its way. */
export type ParcelTurn = 'ready_to_collect' | 'attempt_failed' | 'returning' | 'returned';

export interface TrackingEvent {
  at: number;
  label: Text;
  place?: string;
}

export interface Shipment {
  state: ShipmentState;
  kind: DeliveryKind;
  carrier: string;
  tracking_number?: string;
  locker_id?: string;
  eta?: number;
  events: TrackingEvent[];
  parcel?: ParcelTurn;
}

export interface OrderTotals {
  lines_total: number;
  discount: number;
  delivery: number;
  amount_due: number;
  /** What a gift card pays of `amount_due`. */
  gift_card?: number;
  amount_paid: number;
  amount_refunded: number;
}

export interface GiftOptions {
  message?: string;
  deliver_on?: number;
  hide_prices: boolean;
  recipient?: Address;
}

export interface OrderHistoryEntry {
  at: number;
  label: Text;
  technical: string;
}

export type PaymentFailure = 'declined';
export type IssueChoice = 'refund' | 'wait' | 'return_mismatched';

export interface Order {
  id: string;
  number: string;
  customer_id: string;
  placed_at: number;
  state: OrderState;
  issue?: OrderIssue;
  shipment: Shipment;
  lines: OrderLine[];
  totals: OrderTotals;
  payment: { method: PaymentMethod; provider_ref?: string; confirmed_at?: number; failure?: PaymentFailure; amount_received?: number };
  address: Address;
  gift?: GiftOptions;
  history: OrderHistoryEntry[];
  company_id?: string;
  placed_by_agent?: boolean;
  checkout_id?: string;
  email?: string;
  erp_ref?: string;
  issue_choice?: IssueChoice;
  return_id?: string;
}

export interface OrdersApi {
  list(customer_id: string): Promise<Order[]>;
  get(id: string): Promise<Order>;
  resolveIssue?(id: string, choice: IssueChoice): Promise<Order>;
}

export type ReturnState = 'requested' | 'label_sent' | 'in_transit' | 'received' | 'refund_in_progress' | 'refunded' | 'rejected';

export interface ReturnRequest {
  id: string;
  order_id: string;
  lines: { product_id: string; quantity: number }[];
  reason: string;
  state: ReturnState;
  refund_amount: number;
  created_at: number;
  history: OrderHistoryEntry[];
}

export interface ReturnsApi {
  create(input: { order_id: string; lines: { product_id: string; quantity: number }[]; reason: string }): Promise<ReturnRequest>;
  get(id: string): Promise<ReturnRequest>;
  list(customer_id: string): Promise<ReturnRequest[]>;
}
