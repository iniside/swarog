/**
 * What the signed-in customer has delivered again and again (`api/subscriptions`: `Keeping`). Kept in memory only. Every
 * change can be repeated: after a lost answer the same one sent again is no refusal.
 */
import { create } from 'zustand';
import { isAbsent, Refused, send, statusOf } from './account/api';
import { answerLost, session, useAccount } from './account/session';
import type { AccountState } from './account/session';
import { connect } from './client';
import { fields, present } from './quote';

export const SUBSCRIPTIONS_PAGE = '/account/subscriptions';
export const MAX_QUANTITY = 10;
/** How far ahead the next delivery can be moved. */
export const MAX_DAYS_TO_NEXT = 184;

const STATES = ['starting', 'active', 'paused', 'ended'] as const;

/** The delivery that is being prepared: from here on the subscription's `next` is the one after it. */
export interface OpenDelivery {
  number: number;
  day: string;
  skipped: boolean;
  /** The charge is on its way: nothing but a pause or an end is taken. */
  charging: boolean;
  told: boolean;
  /** When a declined charge is tried again; it means nothing until the delivery is `told`. */
  nextTry?: number;
  /** The order the customer has to pay themselves. */
  orderToPay?: string;
}

export interface Subscription {
  id: string;
  state: (typeof STATES)[number];
  version: number;
  productId: string;
  quantity: number;
  rhythm: number;
  discount: number;
  delivery: string;
  addressId?: string;
  methodId?: string;
  /** What a delivery costs as the customer was told; absent once it is of another quantity or delivery method. */
  total?: number;
  currency: string;
  next?: string;
  nextNumber: number;
  nextSkipped: boolean;
  reason?: string;
  /** Until when an ended one can be taken up again. */
  takeUpUntil?: number;
  /** The days of `takeUpUntil` and of `open.nextTry` where the shop is. An older service does not tell them. */
  takeUpDay?: string;
  nextTryDay?: string;
  open?: OpenDelivery;
  obstacle?: string;
  /** The next delivery in each rhythm there is. */
  rhythms: { months: number; day: string }[];
  /** The soonest day the next delivery can be moved to; absent from an older server. */
  nearest?: string;
}

/** Only what is to be changed. */
export interface Change {
  quantity?: number;
  rhythm_months?: number;
  delivery_method?: string;
  address_id?: string;
  method_id?: string;
  next_day?: string;
}

export interface DeliveryPrice {
  currency: string;
  unitPrice: number;
  products: number;
  delivery: number;
  total: number;
}

const unreadable = () => new Refused(0);

function whole(value: unknown): number {
  if (!Number.isSafeInteger(value) || (value as number) < 0) throw unreadable();
  return value as number;
}

function word(value: unknown): string {
  if (typeof value !== 'string' || value === '') throw unreadable();
  return value;
}

function day(value: unknown): string {
  if (typeof value !== 'string' || !/^\d{4}-\d{2}-\d{2}$/.test(value) || Number.isNaN(Date.parse(value))) throw unreadable();
  return value;
}

const moment = (value: unknown) => {
  const at = Date.parse(word(value));
  if (Number.isNaN(at)) throw unreadable();
  return at;
};

function readOpen(value: unknown): OpenDelivery {
  const open = fields(value);
  return {
    number: whole(open.number),
    day: day(open.day),
    skipped: open.skipped === true,
    charging: open.charging === true,
    told: open.told === true,
    ...(present(open.next_try) && { nextTry: moment(open.next_try) }),
    ...(present(open.order_to_pay) && { orderToPay: word(open.order_to_pay) }),
  };
}

function readKept(value: unknown): Subscription {
  const kept = fields(value);
  const held = fields(kept.subscription);
  const state = STATES.find((name) => name === held.state);
  if (!state || !Array.isArray(kept.rhythm_days)) throw unreadable();
  return {
    id: word(held.id),
    state,
    version: whole(kept.version),
    productId: word(held.product_id),
    quantity: whole(held.quantity),
    rhythm: whole(held.rhythm_months),
    discount: whole(held.discount_percent),
    delivery: word(held.delivery_method),
    ...(present(held.address_id) && { addressId: word(held.address_id) }),
    ...(present(held.method_id) && { methodId: word(held.method_id) }),
    ...(kept.told_total_holds === true && { total: whole(held.told_total) }),
    currency: word(held.currency),
    ...(present(held.next_delivery) && { next: day(held.next_delivery) }),
    nextNumber: whole(kept.next_number),
    nextSkipped: kept.next_skipped === true,
    ...(present(kept.state_reason) && { reason: word(kept.state_reason) }),
    ...(present(kept.take_up_until) && { takeUpUntil: moment(kept.take_up_until) }),
    ...(present(kept.take_up_until_day) && { takeUpDay: day(kept.take_up_until_day) }),
    ...(present(kept.next_try_day) && { nextTryDay: day(kept.next_try_day) }),
    ...(present(kept.open) && { open: readOpen(kept.open) }),
    ...(present(kept.obstacle) && { obstacle: word(kept.obstacle) }),
    rhythms: kept.rhythm_days.map(fields).map((one) => ({ months: whole(one.rhythm_months), day: day(one.next_delivery) })),
    ...(present(kept.nearest_day) && { nearest: day(kept.nearest_day) }),
  };
}

interface State {
  /** The user it is about; empty while nobody is signed in. */
  owner: string;
  /** Those that have not ended first; undefined until the server has told. */
  items?: Subscription[];
  loading: boolean;
  /** The last read got no answer; `items` is then what was known before. */
  failed: boolean;
  /** This server or its key does not have the calls. */
  absent: boolean;
}

const NOBODY: State = { owner: '', items: undefined, loading: false, failed: false, absent: false };
const useStored = create<State>()(() => NOBODY);

let turn = 0;

export async function loadSubscriptions(): Promise<void> {
  const { owner } = useStored.getState();
  if (owner === '') return;
  const mine = ++turn;
  useStored.setState({ loading: true });
  let told: Partial<State>;
  try {
    const items = await send('GET', '/subscriptions/mine', undefined, owner);
    if (!Array.isArray(items)) throw unreadable();
    told = { items: items.map(readKept), failed: false, absent: false };
  } catch (error) {
    told = isAbsent(error) ? { items: undefined, failed: false, absent: true } : { failed: true };
  }
  if (mine === turn && useStored.getState().owner === owner) useStored.setState({ ...told, loading: false });
}

/** For the menu, which only needs to know whether there is anything to show. */
export function wantSubscriptions() {
  const { items, loading, absent } = useStored.getState();
  if (!loading && !absent && items === undefined) void loadSubscriptions();
}

const pathOf = (id: string, call: string) => `/subscriptions/mine/${encodeURIComponent(id)}/${call}`;

/** Puts what the call answers into the list. A refusal and a lost answer have the list read again: it tells how things stand. */
async function act(id: string, call: string, body: object, as: string): Promise<Subscription> {
  try {
    const kept = readKept(await send('POST', pathOf(id, call), body, as));
    const { owner, items } = useStored.getState();
    if (owner === as) {
      // A read asked for before the change would bring back what was.
      turn += 1;
      useStored.setState({ items: items?.map((one) => (one.id === id ? kept : one)), loading: false });
    }
    return kept;
  } catch (error) {
    const status = statusOf(error);
    if (answerLost(status) || status === 409 || status === 404) await loadSubscriptions();
    throw error;
  }
}

/** `seen` is the subscription the customer decided on: another one changed meanwhile is refused. */
export const changeSubscription = (seen: Pick<Subscription, 'id' | 'version'>, change: Change, as: string) => act(seen.id, 'change', { seen_version: seen.version, change }, as);
export const skipDelivery = (id: string, number: number, skip: boolean, as: string) => act(id, 'skip', { number, skip }, as);
export const pauseSubscription = (id: string, as: string) => act(id, 'pause', {}, as);
export const endSubscription = (id: string, as: string) => act(id, 'end', {}, as);

/** `soon` moves the next delivery to that day in the same step. `moved` is false when it goes on with another day, and absent when nobody could tell. */
export async function resumeSubscription(id: string, soon: string | undefined, as: string): Promise<{ kept: Subscription; moved?: boolean }> {
  const resumed = await act(id, 'resume', {}, as);
  if (soon === undefined || resumed.next === soon) return { kept: resumed, moved: true };
  try {
    return { kept: await changeSubscription(resumed, { next_day: soon }, as), moved: true };
  } catch (error) {
    // The list was read again if the answer was lost.
    const { items, failed } = useStored.getState();
    const kept = items?.find((one) => one.id === id);
    if (answerLost(statusOf(error)) && (failed || !kept)) return { kept: resumed };
    return { kept: kept ?? resumed, moved: kept?.next === soon };
  }
}

/** What a delivery would cost at the subscription's own discount. */
export async function priceOf(id: string, quantity: number, deliveryMethod: string, as: string): Promise<DeliveryPrice> {
  const price = fields(await send('POST', pathOf(id, 'price'), { quantity, delivery_method: deliveryMethod }, as));
  return { currency: word(price.currency), unitPrice: whole(price.unit_price), products: whole(price.products_total), delivery: whole(price.delivery), total: whole(price.total) };
}

/** The rhythms the shop delivers a product in now; none when it is not offered any more. */
export async function offeredRhythms(productId: string): Promise<number[]> {
  const offers = await (await connect()).post('/subscriptions/offers/list', { product_ids: [productId] });
  if (!Array.isArray(offers)) throw unreadable();
  const offer = offers.map(fields).find((one) => one.product_id === productId);
  return Array.isArray(offer?.rhythms) ? offer.rhythms.map(whole) : [];
}

function follow({ status, userId, renewed }: AccountState, before?: AccountState) {
  const { owner, items, loading } = useStored.getState();
  if (owner !== '' && owner === userId && before?.renewed !== renewed && (loading || items !== undefined)) void loadSubscriptions();
  else if (status === 'signedIn' && owner !== userId) useStored.setState({ ...NOBODY, owner: userId }, true);
  else if ((status === 'signedOut' || status === 'off') && owner !== '') useStored.setState(NOBODY, true);
}

session.state.subscribe(follow);
follow(session.state.getState());

export function useSubscriptions(): State {
  const { status, userId } = useAccount();
  const stored = useStored();
  return status === 'signedIn' && stored.owner === userId ? stored : NOBODY;
}
