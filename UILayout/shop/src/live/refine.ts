/** Price, stock and sort, applied in the browser over the whole list. */
import type { LiveProduct } from './catalog';

export type LiveSort = 'default' | 'price_asc' | 'price_desc';

export interface Refinement {
  max?: number;
  stock: boolean;
  sort: LiveSort;
}

/** The one currency of every offer. With several, amounts do not compare and there is no price filter. */
export function singleCurrency(products: LiveProduct[]): string | undefined {
  const first = products[0]?.currency;
  return products.every((p) => p.currency === first) ? first : undefined;
}

/** Up to three round "price up to" limits taken from the prices themselves, in any currency's scale. */
export function priceSteps(products: LiveProduct[]): number[] {
  const prices = products.map((p) => p.price).sort((a, b) => a - b);
  const highest = prices[prices.length - 1] ?? 0;
  const steps = [0.25, 0.5, 0.75].map((quantile) => {
    const price = prices[Math.floor(quantile * (prices.length - 1))] ?? 0;
    const unit = 10 ** Math.max(0, Math.floor(Math.log10(Math.max(1, price))) - 1);
    return Math.ceil(price / unit) * unit;
  });
  return [...new Set(steps)].filter((step) => step > 0 && step < highest);
}

const SUMMARY_LENGTH = 140;

/** The card's short form of a description, cut between code points so no character is halved. */
export function summary(text: string): string {
  const points = [...text];
  return points.length > SUMMARY_LENGTH ? `${points.slice(0, SUMMARY_LENGTH).join('').trimEnd()}…` : text;
}

export function refine(products: LiveProduct[], { max, stock, sort }: Refinement): LiveProduct[] {
  const limit = singleCurrency(products) === undefined ? undefined : max;
  const list = products.filter((p) => (limit === undefined || p.price <= limit) && (!stock || p.available > 0));
  if (sort === 'default') return list;
  const direction = sort === 'price_asc' ? 1 : -1;
  // Several currencies are kept apart and sorted within each.
  return list.sort((a, b) => a.currency.localeCompare(b.currency) || direction * (a.price - b.price));
}
