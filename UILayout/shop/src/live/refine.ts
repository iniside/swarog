/** Price, stock and sort, applied in the browser over the whole list of families. */
import type { LiveCard, LiveOption } from './catalog';
import { fromPrices } from './family';
import type { FromPrice } from './family';

export type LiveSort = 'default' | 'price_asc' | 'price_desc';

export interface Refinement {
  max?: number;
  stock: boolean;
  sort: LiveSort;
}

export interface Listed {
  card: LiveCard;
  /** What the card says it costs, one entry per currency. */
  prices: FromPrice[];
  /** The variants that satisfy the price and the stock control together. */
  matching: LiveOption[];
}

/** The variants a card's price speaks for: those in stock, or all when everything is sold out. */
function priced(card: LiveCard): LiveOption[] {
  const inStock = card.variants.filter((v) => v.available > 0);
  return inStock.length > 0 ? inStock : card.variants;
}

/** The one currency of every variant. With several, amounts do not compare and there is no price filter. */
export function singleCurrency(cards: LiveCard[]): string | undefined {
  const all = new Set(cards.flatMap((card) => card.variants.map((v) => v.currency)));
  return all.size === 1 ? [...all][0] : undefined;
}

/** Up to three round "price up to" limits taken from the families' lowest prices, in any currency's scale. */
export function priceSteps(cards: LiveCard[]): number[] {
  const prices = cards.map((card) => Math.min(...priced(card).map((v) => v.price))).sort((a, b) => a - b);
  const highest = prices[prices.length - 1] ?? 0;
  const steps = [0.25, 0.5, 0.75].map((quantile) => {
    const price = prices[Math.floor(quantile * (prices.length - 1))] ?? 0;
    const unit = 10 ** Math.max(0, Math.floor(Math.log10(Math.max(1, price))) - 1);
    return Math.ceil(price / unit) * unit;
  });
  return [...new Set(steps)].filter((step) => step > 0 && step < highest);
}

const SUMMARY_LENGTH = 140;

/** A card's short form of a text, cut between code points so no character is halved. */
export function summary(text: string): string {
  const points = [...text];
  return points.length > SUMMARY_LENGTH ? `${points.slice(0, SUMMARY_LENGTH).join('').trimEnd()}…` : text;
}

export function refine(cards: LiveCard[], { max, stock, sort }: Refinement): Listed[] {
  const limit = singleCurrency(cards) === undefined ? undefined : max;
  const listed = cards.flatMap((card): Listed[] => {
    const pool = priced(card);
    // The price control reads the same variants as the card's price, so no card shows more than it allows.
    const matching = pool.filter((v) => (!stock || v.available > 0) && (limit === undefined || v.price <= limit));
    return matching.length === 0 ? [] : [{ card, matching, prices: fromPrices(pool) }];
  });
  if (sort === 'default') return listed;
  const direction = sort === 'price_asc' ? 1 : -1;
  // Several currencies are kept apart; a family with more than one stands under its first.
  return listed.sort((a, b) => a.prices[0]!.currency.localeCompare(b.prices[0]!.currency) || direction * (a.prices[0]!.price - b.prices[0]!.price));
}
