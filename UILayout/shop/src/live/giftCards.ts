/** The gift cards of the customer (`api/giftcards`: `Card`). A card is a means of payment, not a discount. */
import { useCallback, useState } from 'react';
import { useAsync } from '../lib/useAsync';
import { Refused, send } from './account/api';
import { amount } from './orders';
import { refusalWord } from './quote';

const STATES = ['active', 'blocked', 'closed'] as const;

export interface GiftCard {
  id: string;
  /** What people call it by; it opens nothing. */
  number: string;
  currency: string;
  /** What is left to pay with now, in minor units. */
  balance: number;
  /** `unknown` is a state this page does not know: it pays for nothing. */
  state: (typeof STATES)[number] | 'unknown';
}

function toCard(value: unknown): GiftCard {
  const { id, number, currency, balance, state } = (value ?? {}) as Record<string, unknown>;
  if (typeof id !== 'string' || typeof number !== 'string' || typeof currency !== 'string' || amount(balance) === undefined) throw new Refused(0);
  return { id, number, currency, balance: balance as number, state: STATES.find((name) => name === state) ?? 'unknown' };
}

/** Null while gift cards are switched off. */
export async function readMyCards(as: string): Promise<GiftCard[] | null> {
  const { cards } = ((await send('GET', '/giftcards/mine', undefined, as)) ?? {}) as { cards?: unknown };
  if (cards === null) return null;
  if (!Array.isArray(cards)) throw new Refused(0);
  return cards.map(toCard);
}

/** Gives the account the card a code opens. A wrong code is counted at every call, so it is never repeated by itself. */
export async function addCard(code: string, as: string): Promise<GiftCard> {
  return toCard(((await send('POST', '/giftcards/mine', { code }, as)) as { card?: unknown } | undefined)?.card);
}

/** Whether something of an order in `currency` can be paid with the card. */
export const usable = (card: GiftCard, currency: string) => card.state === 'active' && card.currency === currency && card.balance > 0;

export interface MyCards {
  /** Null while they are not known or not to be told about: no answer never reads as "no cards". */
  cards: GiftCard[] | null;
  /** Answers the card, or the store's word for why there is none ('' without one). */
  add: (code: string) => Promise<GiftCard | string>;
  reload: () => void;
}

/** The cards of `userId`, read while `ask` is true. */
export function useMyCards(userId: string, ask: boolean): MyCards {
  const { reload, ...read } = useAsync(() => (ask ? readMyCards(userId) : Promise.resolve(null)), [userId, ask]);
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
  const known = ask && read.status === 'ready' ? read.data : null;
  return { cards: known && [...mine.filter((card) => !known.some(({ id }) => id === card.id)), ...known], add, reload };
}
