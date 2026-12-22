/** What a listing card says about its family, as pure functions of what the server answered. */
import type { LiveCard } from './catalog';
import { fromPrices, preferred } from './family';

/**
 * The server's rule for the price that gives a family its place: of the variants that match what was
 * asked, only those in stock count unless all of them are sold out; the family stands under their
 * first currency by code with its lowest price there, which is the first of `prices`, and the card
 * opens on that variant.
 */
export function placed(card: LiveCard) {
  const matching = card.variants.filter((v) => !v.filteredOut);
  const chosen = matching.length > 0 ? matching : card.variants;
  const inStock = chosen.filter((v) => v.available > 0);
  const pool = inStock.length > 0 ? inStock : chosen;
  return {
    /** One entry per currency, in code order. */
    prices: fromPrices(pool),
    target: preferred(pool)!,
    stock: chosen.reduce((sum, v) => sum + Math.max(0, v.available), 0),
  };
}

const SUMMARY_LENGTH = 140;

/** A card's short form of a text, cut between code points so no character is halved. */
export function summary(text: string): string {
  const points = [...text];
  return points.length > SUMMARY_LENGTH ? `${points.slice(0, SUMMARY_LENGTH).join('').trimEnd()}…` : text;
}
