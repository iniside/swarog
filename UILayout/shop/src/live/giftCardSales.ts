/** Gift cards the customer buys for somebody, who gets the code by mail (`api/giftcards`: `Sales`). */
import { Refused, send } from './account/api';
import { GIFT_CARDS_PAGE } from './giftCards';
import { newKey } from './newKey';
import { payPage } from './orders';
import { amount, fields, malformed, present } from './quote';
import type { Page } from './useOrderPages';

export const MAX_NAME = 60;
export const MAX_MESSAGE = 200;
const PAGE_ROWS = 20;
const STATES = ['unpaid', 'not_paid', 'waiting', 'sent', 'added', 'taken_back'] as const;

/** What is sold now, in minor units of `currency`. */
export interface Offer {
  currency: string;
  amounts: number[];
  /** What a free amount is between, both included; absent when none is sold. */
  free?: { smallest: number; largest: number };
  firstDay: string;
  lastDay: string;
}

export interface NewCard {
  amount: number;
  currency: string;
  recipient_email: string;
  recipient_name: string;
  message: string;
  day: string;
  language: 'pl' | 'en';
}

export interface Purchase {
  id: string;
  /** `other` is a state this page does not know. */
  state: (typeof STATES)[number] | 'other';
  amount: number;
  currency: string;
  email: string;
  name: string;
  message: string;
  day: string;
  /** How often it can still be sent again; absent when it cannot be, or the server does not tell. */
  sendsLeft?: number;
  /** Where to pay, while that is possible. */
  url?: string;
}

/** Null while no card is sold. */
export async function readOffer(as: string): Promise<Offer | null> {
  const { offer } = fields(await send('GET', '/giftcards/selling', undefined, as));
  if (offer === null) return null;
  const { currency, amounts, smallest, largest, first_day: firstDay, last_day: lastDay } = fields(offer);
  if (typeof currency !== 'string' || !Array.isArray(amounts) || typeof firstDay !== 'string' || typeof lastDay !== 'string') throw malformed();
  return { currency, amounts: amounts.map(amount), firstDay, lastDay, ...(present(smallest) && present(largest) && { free: { smallest: amount(smallest), largest: amount(largest) } }) };
}

function toPurchase(value: unknown): Purchase {
  const { id, state, currency, day, sends_left: left, url, ...more } = fields(value);
  if (typeof id !== 'string' || id === '' || typeof currency !== 'string' || typeof day !== 'string' || Number.isNaN(Date.parse(day))) throw malformed();
  const words = (one: unknown) => (typeof one === 'string' ? one : '');
  const page = payPage(url);
  return {
    id,
    state: STATES.find((name) => name === state) ?? 'other',
    amount: amount(more.amount),
    currency,
    email: words(more.recipient_email),
    name: words(more.recipient_name),
    message: words(more.message),
    day,
    ...(present(left) && { sendsLeft: amount(left) }),
    ...(page && { url: page }),
  };
}

/** Names a purchase, so a repeat after a lost answer is the same one. The server takes the written form of a uuid alone. */
export const purchaseKey = () => newKey().replace(/^(.{8})(.{4})(.{4})(.{4})/, '$1-$2-$3-$4-');

/** Writes the purchase down and answers it with the page to pay on, which comes back to the page of the gift cards. */
export async function buyCard(key: string, card: NewCard, as: string): Promise<Purchase> {
  const back = `${window.location.origin}${window.location.pathname}#${GIFT_CARDS_PAGE}`;
  return toPurchase(await send('POST', '/giftcards/purchases', { idempotency_key: key, purchase: { ...card, return_url: back } }, as));
}

const path = (id: string) => `/giftcards/purchases/${encodeURIComponent(id)}`;

function found(answer: unknown): Purchase {
  const { purchase } = fields(answer);
  if (!present(purchase)) throw new Refused(0);
  return toPurchase(purchase);
}

/** While it is unpaid, by what the provider says. */
export const readPurchase = async (id: string, as: string) => found(await send('GET', path(id), undefined, as));

/** Mails a new code, after which the one before opens nothing. With the same `left` it is the same sending, not another one. */
export const sendAgain = async (id: string, email: string, left: number, as: string) => found(await send('POST', `${path(id)}/send`, { recipient_email: email, sends_left: left }, as));

/** One page of what the customer bought, newest first. */
export async function readPurchases(cursor: string, as: string): Promise<Page<Purchase>> {
  const { items, next_cursor: next } = fields(await send('POST', '/giftcards/purchases/list', { cursor, limit: PAGE_ROWS }, as));
  if (!Array.isArray(items) || typeof next !== 'string') throw malformed();
  return { orders: items.map(toPurchase), next };
}
