/** The rows of the price table, one for each product on sale, and what of their quantities goes into the cart. */
import type { Lang } from '../api/contract/catalog';
import { itemOf, quantityOf } from './bulkList';
import { addMany } from './cart';
import type { Unfit, Wanted } from './cart';
import { listPage, productsByCode } from './catalog';
import type { CodeMatch, CodeProduct, LiveCard, Page } from './catalog';
import type { Break, CompanyPrice } from './companyPrices';
import { localized } from './family';
import { readWithOwnHold } from './ownHold';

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
  /** The product as a line of the cart. */
  item: Wanted['item'];
}

/** A page of the shop's list, with what the customer's own unpaid order holds counted as theirs. */
export async function listWithOwnHold(asked: object, cursor: string): Promise<Page> {
  const { value, held } = await readWithOwnHold(() => listPage(asked, cursor));
  return { ...value, cards: value.cards.map((card) => ({ ...card, variants: card.variants.map((one) => ({ ...one, available: one.available + held(one.id) })) })) };
}

/** What has the typed text as its code, the own hold counted as in the list; nothing when the shop has no such call. */
export async function findByCode(query: string): Promise<CodeMatch & { query: string }> {
  if (query === '') return { query, products: [], more: false };
  const { value, held } = await readWithOwnHold(() => productsByCode([query]));
  const [match] = value ?? [];
  return { query, products: (match?.products ?? []).map((one) => ({ ...one, available: one.available + held(one.productId) })), more: match?.more ?? false };
}

type Told = Omit<CodeProduct, 'code' | 'title'> & { code?: string; title?: string; image?: string };

const rowOf = ({ code, title, image, ...told }: Told, lang: Lang, byCode: boolean): PriceRow => ({
  productId: told.productId,
  code,
  name: localized(told.titles, lang, title) || localized(told.names, lang, told.name),
  options: told.axes.map((axis) => localized(axis.valueLabel, lang, axis.value)).join(' · '),
  available: told.available,
  byCode,
  item: { ...itemOf({ ...told, title: title ?? told.name }), ...(image !== undefined && { image }) },
});

/** What the code finds stands first and once, whatever the filters of the list say. */
export function priceRows(found: CodeProduct[], cards: LiveCard[], lang: Lang): PriceRow[] {
  const ids = new Set(found.map(({ productId }) => productId));
  const listed = cards.flatMap(({ id, source, name, names, image, variants }) => variants.filter((one) => !one.filteredOut && !ids.has(one.id)).map((one) => rowOf({ ...one, productId: one.id, familyId: id, source, name, names, image: image?.path }, lang, false)));
  return [...found.map((one) => rowOf(one, lang, true)), ...listed];
}

/** The pieces a typed quantity asks for; undefined when it is not a whole number above zero. */
export const piecesOf = (typed: string) => quantityOf(typed.trim());

/** The price of a piece when `pieces` are bought. */
export const breakAt = ({ breaks }: CompanyPrice, pieces: number): Break => breaks.reduce((best, one) => (one.least <= pieces && one.least > best.least ? one : best));

/** A row and the quantity typed for it. */
export interface Chosen {
  row: PriceRow;
  typed: string;
}

/** Why a quantity stays out of the cart; without a VAT rate a product cannot be ordered for a company. */
export type Why = Unfit | { kind: 'quantity' | 'noPrice' | 'noVat' | 'soldOut' };

export interface RefusedRow extends Chosen {
  why: Why;
}

function whyNot({ row, typed }: Chosen, price: CompanyPrice | undefined): Why | undefined {
  if (piecesOf(typed) === undefined) return { kind: 'quantity' };
  if (row.available <= 0) return { kind: 'soldOut' };
  if (!price) return { kind: 'noPrice' };
  return price.breaks[0]!.net === undefined ? { kind: 'noVat' } : undefined;
}

/** Puts into the cart each quantity that goes in whole and whose price the customer saw; `added` are product ids. `pictureOf` is as `usePictures` has it. */
export function addRows(chosen: Chosen[], prices: ReadonlyMap<string, CompanyPrice | undefined>, pictureOf: (productId: string, told?: string) => string | undefined): { added: string[]; refused: RefusedRow[] } {
  const reasons = new Map<string, Why>();
  const wanted = chosen.flatMap((one): Wanted[] => {
    const { item, available, productId } = one.row;
    const why = whyNot(one, prices.get(productId));
    if (why) reasons.set(productId, why);
    const { image: told, ...line } = item;
    const image = pictureOf(productId, told);
    return why ? [] : [{ item: { ...line, ...(image !== undefined && { image }) }, available, quantity: piecesOf(one.typed)! }];
  });
  const { added, refused } = addMany(wanted);
  for (const { productId, unfit } of refused) reasons.set(productId, unfit);
  return { added, refused: chosen.flatMap((one) => (reasons.has(one.row.productId) ? [{ ...one, why: reasons.get(one.row.productId)! }] : [])) };
}
