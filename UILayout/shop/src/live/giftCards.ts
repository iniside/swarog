/** The gift cards of the customer (`api/giftcards`: `Card`). A card is a means of payment, not a discount. */
import { useCallback, useState } from 'react';
import { create } from 'zustand';
import { useAsync } from '../lib/useAsync';
import { isAbsent, Refused, send } from './account/api';
import { amount } from './orders';
import { fields, refusalWord } from './quote';
import type { Page } from './useOrderPages';

export const GIFT_CARDS_PAGE = '/account/gift-cards';
const PAGE_ROWS = 20;
const KINDS = ['loaded', 'paid', 'released', 'returned', 'correction', 'removed'] as const;

const STATES = ['active', 'blocked', 'closed'] as const;

export interface GiftCard {
  id: string;
  /** What people call it by; it opens nothing. */
  number: string;
  currency: string;
  /** What is left to pay with now, in minor units, without `held`. */
  balance: number;
  /** The value the card was made with. */
  value: number;
  /** What orders that are not paid yet hold. */
  held: number;
  /** `unknown` is a state this page does not know: it pays for nothing. */
  state: (typeof STATES)[number] | 'unknown';
}

function toCard(value: unknown): GiftCard {
  const { id, number, currency, balance, value: made, held, state } = fields(value);
  if (typeof id !== 'string' || typeof number !== 'string' || typeof currency !== 'string' || [balance, made, held].some((one) => amount(one) === undefined)) throw new Refused(0);
  return { id, number, currency, balance: balance as number, value: made as number, held: held as number, state: STATES.find((name) => name === state) ?? 'unknown' };
}

interface Told {
  /** Null while gift cards are switched off. */
  cards: GiftCard[] | null;
  /** Whether money is on the cards, told also while they are switched off; undefined from an older server, which never means "no". */
  moneyOnCards?: boolean;
}

/** Whether gift cards were on when the server last told `of`. */
const useLastTold = create<{ of: string; on: boolean }>()(() => ({ of: '', on: false }));

/** For the menu: any page's read counts, and one without an answer changes nothing. */
export const useCardsOn = (userId: string) => useLastTold(({ of, on }) => of === userId && on);

async function readMyCards(as: string): Promise<Told> {
  const { cards, money_on_cards: money } = fields(await send('GET', '/giftcards/mine', undefined, as));
  if (cards !== null && !Array.isArray(cards)) throw new Refused(0);
  const told = { cards: cards && cards.map(toCard), ...(typeof money === 'boolean' && { moneyOnCards: money }) };
  useLastTold.setState({ of: as, on: cards !== null });
  return told;
}

/** Gives the account the card a code opens. A wrong code is counted at every call, so it is never repeated by itself. */
export async function addCard(code: string, as: string): Promise<GiftCard> {
  return toCard(((await send('POST', '/giftcards/mine', { code }, as)) as { card?: unknown } | undefined)?.card);
}

export interface CardMovement {
  id: string;
  at: string;
  /** `other` is a kind this page does not know. */
  kind: (typeof KINDS)[number] | 'other';
  /** Below zero when the balance went down. */
  amount: number;
  order_id?: string;
}

function toMovement(value: unknown): CardMovement {
  const { id, at, kind, amount: change, order_id: order } = fields(value);
  if (typeof id !== 'string' || id === '' || typeof at !== 'string' || Number.isNaN(Date.parse(at)) || !Number.isSafeInteger(change)) throw new Refused(0);
  return { id, at, kind: KINDS.find((name) => name === kind) ?? 'other', amount: change as number, ...(typeof order === 'string' && order !== '' && { order_id: order }) };
}

/** One page of what came to a card and went from it, newest first. */
export async function readCardHistory(cardId: string, cursor: string, as: string): Promise<Page<CardMovement>> {
  const { items, next_cursor: next } = fields(await send('POST', `/giftcards/${encodeURIComponent(cardId)}/history`, { cursor, limit: PAGE_ROWS }, as));
  if (!Array.isArray(items) || typeof next !== 'string') throw new Refused(0);
  return { orders: items.map(toMovement), next };
}

/** Whether something of an order in `currency` can be paid with the card. */
export const usable = (card: GiftCard, currency: string) => card.state === 'active' && card.currency === currency && card.balance > 0;

export interface MyCards {
  /** Null while they are not known or not to be told about: no answer never reads as "no cards". */
  cards: GiftCard[] | null;
  /** As the server told it; undefined is not known. */
  moneyOnCards?: boolean;
  /** The read is under way, got no answer, or this server or its key does not have the call. None of them: `cards` null is switched off. */
  loading: boolean;
  failed: boolean;
  absent: boolean;
  /** Answers the card, or the store's word for why there is none ('' without one). */
  add: (code: string) => Promise<GiftCard | string>;
  reload: () => void;
}

/** The cards of `userId`, read while `ask` is true. */
export function useMyCards(userId: string, ask: boolean): MyCards {
  const { reload, ...read } = useAsync(() => (ask ? readMyCards(userId) : Promise.resolve<Told>({ cards: null })), [userId, ask]);
  const [added, setAdded] = useState<{ of: string; cards: GiftCard[] }>({ of: userId, cards: [] });
  const add = useCallback(
    async (code: string) => {
      try {
        const card = await addCard(code, userId);
        setAdded((before) => ({ of: userId, cards: [card, ...(before.of === userId ? before.cards.filter(({ id }) => id !== card.id) : [])] }));
        return card;
      } catch (error) {
        return (error instanceof Refused && refusalWord(error.reason)) || '';
      }
    },
    [userId],
  );
  const mine = added.of === userId ? added.cards : [];
  const { cards: known, moneyOnCards } = ask && read.status === 'ready' ? read.data : { cards: null };
  const absent = read.status === 'error' && isAbsent(read.error);
  return {
    cards: known && [...mine.filter((card) => !known.some(({ id }) => id === card.id)), ...known],
    moneyOnCards,
    loading: read.status === 'loading',
    failed: read.status === 'error' && !absent,
    absent,
    add,
    reload,
  };
}
