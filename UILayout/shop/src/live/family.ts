/** A family's words, prices and variant choices, as pure functions of what the server answered. */
import type { Lang } from '../api/contract/catalog';
import type { LiveOption, LiveVariant, LocalText } from './catalog';

/** The page's language, else the other one, else `plain`. */
export function localized(text: LocalText, lang: Lang, plain = ''): string {
  return text[lang] ?? text[lang === 'pl' ? 'en' : 'pl'] ?? plain;
}

export interface FromPrice {
  price: number;
  currency: string;
  /** Whether the currency's prices differ, so the price reads "from". */
  from: boolean;
  /** That of the variants at `price`; absent unless every one of them has the same. */
  lowestPrice?: number;
}

/** The lowest price of each currency, in currency code order. Amounts of two currencies are never compared. */
export function fromPrices(variants: LiveOption[]): FromPrice[] {
  const byCurrency = new Map<string, FromPrice>();
  for (const { price, currency } of variants) {
    const known = byCurrency.get(currency);
    if (!known) byCurrency.set(currency, { price, currency, from: false });
    else if (price !== known.price) byCurrency.set(currency, { price: Math.min(price, known.price), currency, from: true });
  }
  // A reduction is of one variant: it is shown only for the price it was read with.
  const withReduction = [...byCurrency.values()].map((from) => {
    const [first, ...rest] = variants.filter((v) => v.currency === from.currency && v.price === from.price);
    const lowest = rest.every((v) => v.lowestPrice === first!.lowestPrice) ? first!.lowestPrice : undefined;
    return lowest === undefined ? from : { ...from, lowestPrice: lowest };
  });
  return withReduction.sort((a, b) => a.currency.localeCompare(b.currency));
}

/** The variant a page opens on: in stock before sold out, then the cheapest of the first currency. */
export function preferred<T extends LiveOption>(variants: T[]): T | undefined {
  const rank = (a: T, b: T) => Number(a.available <= 0) - Number(b.available <= 0) || a.currency.localeCompare(b.currency) || a.price - b.price;
  return [...variants].sort(rank)[0];
}

export interface Choice {
  /** The axis value, or `''` for a variant that has none on this axis. */
  value: string;
  label: string;
  /** `elsewhere`: no variant has this value together with the other chosen ones. */
  state: 'available' | 'soldOut' | 'elsewhere';
  /** The variant choosing this value leads to. */
  target: string;
}

export interface Axis {
  axis: string;
  label: string;
  chosen?: string;
  choices: Choice[];
}

const valueOn = (variant: LiveVariant, axis: string) => variant.axes.find((a) => a.axis === axis)?.value ?? '';

/**
 * One group of choices per axis, against the chosen variant (absent when the addressed one is not
 * on sale). A choice leads to the variant with that value that keeps most of the other values, on a
 * tie the earlier ones, then in stock before sold out. Keeping the earlier axes over stock is what
 * lets choosing axis by axis reach every variant of up to three axes.
 */
export function axesOf(variants: LiveVariant[], chosen: LiveVariant | undefined, lang: Lang, none: string): Axis[] {
  const names = [...new Set(variants.flatMap((v) => v.axes.map((a) => a.axis)))];
  const collator = new Intl.Collator(lang, { numeric: true });
  return names.map((axis) => {
    const entries = variants.flatMap((v) => v.axes.filter((a) => a.axis === axis));
    const axisLabel = entries.map((a) => localized(a.axisLabel, lang)).find(Boolean) ?? axis;
    const others = names.filter((name) => name !== axis);
    const keeps = (v: LiveVariant) => others.map((name) => Number(chosen !== undefined && valueOn(v, name) === valueOn(chosen, name)));
    const kept = (v: LiveVariant) => keeps(v).reduce((sum, one) => sum + one, 0);
    const earlier = (a: LiveVariant, b: LiveVariant) => keeps(b).join('').localeCompare(keeps(a).join(''));
    const values = [...new Set(variants.map((v) => valueOn(v, axis)))].sort(collator.compare);
    const labelOf = (value: string) => (value === '' ? none : (entries.filter((a) => a.value === value).map((a) => localized(a.valueLabel, lang)).find(Boolean) ?? value));
    const uses = new Map<string, number>();
    for (const label of values.map((value) => labelOf(value).toLocaleLowerCase(lang))) uses.set(label, (uses.get(label) ?? 0) + 1);
    const choices = values.map((value): Choice => {
      const having = variants.filter((v) => valueOn(v, axis) === value);
      const exact = chosen ? having.filter((v) => kept(v) === others.length) : having;
      const best = [...having].sort((a, b) => kept(b) - kept(a) || earlier(a, b) || Number(a.available <= 0) - Number(b.available <= 0))[0]!;
      // Two values that would read the same also show what tells them apart.
      const plain = labelOf(value);
      const label = value !== '' && uses.get(plain.toLocaleLowerCase(lang))! > 1 ? `${plain} (${value})` : plain;
      const state = exact.length === 0 ? 'elsewhere' : exact.some((v) => v.available > 0) ? 'available' : 'soldOut';
      return { value, label, state, target: chosen && valueOn(chosen, axis) === value ? chosen.id : best.id };
    });
    return { axis, label: axisLabel, chosen: chosen ? valueOn(chosen, axis) : undefined, choices };
  });
}
