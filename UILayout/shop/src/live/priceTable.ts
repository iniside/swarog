/** The rows of the price table: one for each product on sale. */
import type { Lang } from '../api/contract/catalog';
import { productsByCode } from './catalog';
import type { CodeMatch, CodeProduct, LiveCard } from './catalog';
import { localized } from './family';

export interface PriceRow {
  productId: string;
  /** Absent when the shop does not tell it. */
  code?: string;
  name: string;
  options: string;
  /** 0 is sold out. */
  available: number;
  /** It stands first because the text typed is its code. */
  byCode: boolean;
}

/** What has the typed text as its code; nothing when the shop has no such call. */
export async function findByCode(query: string): Promise<CodeMatch & { query: string }> {
  const [match] = (query !== '' && (await productsByCode([query]))) || [];
  return { query, products: match?.products ?? [], more: match?.more ?? false };
}

type Told = Pick<CodeProduct, 'productId' | 'names' | 'name' | 'titles' | 'axes' | 'available'> & { code?: string; title?: string };

const rowOf = ({ productId, code, names, name, titles, title, axes, available }: Told, lang: Lang, byCode: boolean): PriceRow => ({
  productId,
  code,
  name: localized(titles, lang, title) || localized(names, lang, name),
  options: axes.map((axis) => localized(axis.valueLabel, lang, axis.value)).join(' · '),
  available,
  byCode,
});

/** What the code finds stands first and once, whatever the filters of the list say. */
export function priceRows(found: CodeProduct[], cards: LiveCard[], lang: Lang): PriceRow[] {
  const ids = new Set(found.map(({ productId }) => productId));
  const listed = cards.flatMap(({ name, names, variants }) => variants.filter((one) => !one.filteredOut && !ids.has(one.id)).map((one) => rowOf({ ...one, productId: one.id, name, names }, lang, false)));
  return [...found.map((one) => rowOf(one, lang, true)), ...listed];
}
