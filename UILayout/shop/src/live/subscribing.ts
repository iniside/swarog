/** Subscribing to a product (`api/subscriptions`: `Offers`, `Subscribing`). Every price, day and rule comes from the service. */
import { ApiError } from '../api/error';
import { Refused, send } from './account/api';
import { connect } from './client';
import { newKey } from './newKey';
import { fields } from './quote';

const MAX_ASKED = 100;
/** The words of the service that say for certain that nothing is kept under the key, or that the key is spent. */
const SETTLED = ['guest_account', 'email_not_verified', 'no_payment_provider'];
/** Said before the service looks whether the key has a subscription already. */
const NOT_OPEN = 'not_open';

export interface Offer {
  productId: string;
  discount: number;
  rhythms: number[];
}

/** What the customer chose; it is kept in the address of the page, so it outlives a sign-in and the provider's page. */
export interface Choice {
  rhythm?: number;
  quantity?: number;
  delivery?: string;
  address?: string;
  card?: string;
}

export const SUBSCRIBE_PAGE = '/subscribe/';

export function subscribePage(productId: string, choice: Choice): string {
  const query = new URLSearchParams(Object.entries(choice).flatMap(([name, value]) => (value === undefined ? [] : [[name, String(value)]])));
  return `${SUBSCRIBE_PAGE}${encodeURIComponent(productId)}?${query}`;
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

function readOffer(value: unknown): Offer {
  const offer = fields(value);
  if (!Array.isArray(offer.rhythms) || offer.rhythms.length === 0) throw unreadable();
  return { productId: word(offer.product_id), discount: whole(offer.discount_percent), rhythms: offer.rhythms.map(whole) };
}

/**
 * The offers of the products; none from a service, a gateway or a key without the calls. A key may know the offers and not
 * the start, so an offer counts only where the text of the consent, which needs no sign-in either, can be read.
 */
export async function readOffers(productIds: string[]): Promise<Offer[]> {
  const { get, post } = await connect();
  try {
    const asked = Array.from({ length: Math.ceil(productIds.length / MAX_ASKED) }, (_, at) => productIds.slice(at * MAX_ASKED, (at + 1) * MAX_ASKED));
    const told = await Promise.all(asked.map((product_ids) => post('/subscriptions/offers/list', { product_ids })));
    if (!told.every(Array.isArray)) throw unreadable();
    const offers = told.flat().map(readOffer);
    if (offers.length > 0) await get('/subscriptions/consents/en');
    return offers;
  } catch (error) {
    if (error instanceof ApiError && (error.status === 403 || error.status === 404)) return [];
    throw error;
  }
}

export interface StartConsent {
  version: string;
  text: string;
}

export async function readStartConsent(language: 'pl' | 'en'): Promise<StartConsent> {
  const { version, language: said, text } = fields(await (await connect()).get(`/subscriptions/consents/${language}`));
  if (said !== language) throw unreadable();
  return { version: word(version), text: word(text) };
}

export interface StartPrice {
  currency: string;
  discount: number;
  listPrice: number;
  unitPrice: number;
  products: number;
  delivery: number;
  total: number;
}

export async function startPrice(productId: string, quantity: number, deliveryMethod: string, as: string): Promise<StartPrice> {
  const price = fields(await send('POST', '/subscriptions/price', { product_id: productId, quantity, delivery_method: deliveryMethod }, as));
  return {
    currency: word(price.currency),
    discount: whole(price.discount_percent),
    listPrice: whole(price.list_price),
    unitPrice: whole(price.unit_price),
    products: whole(price.products_total),
    delivery: whole(price.delivery),
    total: whole(price.total),
  };
}

/** `NewSubscription` of `api/subscriptions`. */
export interface Wish {
  product_id: string;
  quantity: number;
  rhythm_months: number;
  delivery_method: string;
  address_id: string;
  method_id: string;
  shown_total: number;
  currency: string;
  consent_version: string;
  language: string;
}

export interface Start {
  key: string;
  wish: Wish;
  /** Of one that was sent from this tab and is not answered yet: whether it runs now. */
  answer?: Promise<boolean>;
}

const slot = (user: string, productId: string) => `kovan-live-subscribing ${user} ${productId}`;
/** For a browser that refuses the storage. */
const memory = new Map<string, Start>();
const answers = new Map<string, Promise<boolean>>();

/** The start nobody answered for certain. Until it is settled only it may be sent: another one could be a second subscription. */
export function openStart(user: string, productId: string): Start | undefined {
  const name = slot(user, productId);
  const start = heldStart(name);
  return start && { ...start, answer: answers.get(name) };
}

function heldStart(name: string): Start | undefined {
  try {
    const { key, wish } = fields(JSON.parse(sessionStorage.getItem(name) ?? 'null'));
    if (typeof key === 'string' && typeof wish === 'object' && wish !== null) return { key, wish: wish as Wish };
  } catch {
    // Nothing readable is kept.
  }
  return memory.get(name);
}

function hold(name: string, start?: Start) {
  if (start) memory.set(name, start);
  else memory.delete(name);
  try {
    if (start) sessionStorage.setItem(name, JSON.stringify(start));
    else sessionStorage.removeItem(name);
  } catch {
    // Kept in memory only.
  }
}

/**
 * Starts it, or sends the start `open` again as it was, under its own key even when nothing is kept any more. Answers
 * whether it runs now: a repeat can find one that was stopped since.
 */
export function startSubscription(wish: Wish, as: string, open?: Start): Promise<boolean> {
  const name = slot(as, wish.product_id);
  const answer = sendStart(name, wish, as, open).finally(() => answers.delete(name));
  answers.set(name, answer);
  return answer;
}

async function sendStart(name: string, wish: Wish, as: string, open?: Start): Promise<boolean> {
  const before = open ?? heldStart(name);
  const start = before ? { key: before.key, wish: before.wish } : { key: newKey(), wish };
  // Before it is sent: a reload meanwhile must find it.
  hold(name, start);
  try {
    const { state } = fields(await send('POST', '/subscriptions', { idempotency_key: start.key, subscription: start.wish }, as));
    const said = word(state);
    hold(name);
    return said === 'starting' || said === 'active';
  } catch (error) {
    const { status, reason } = error instanceof Refused ? error : unreadable();
    const said = reason.split(':')[0]!;
    const untaken = said === NOT_OPEN || [400, 401, 403, 404, 413, 429].includes(status);
    if (status === 409 || SETTLED.includes(said) || (untaken && !before)) hold(name);
    throw error;
  }
}
