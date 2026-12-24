import { clock } from '../state/clock';
import type { Bundle, CatalogApi, CatalogQuery, Family, Question } from './contract/catalog';
import { minPrice, totalStock } from '../lib/family';
import { ApiError } from './error';
import { respond } from './mock/control';
import { categories, families } from './mock/seed/catalog';
import { bundles as bundleSeed, recommendationsByFamily } from './mock/seed/catalog-extras';
import { seedQuestions } from './mock/seed/catalog-questions';

export { mockControl, respond } from './mock/control';

function matches(family: Family, query: CatalogQuery): boolean {
  if (query.category && family.category !== query.category) return false;
  if (query.max_price !== undefined && minPrice(family) > query.max_price) return false;
  if (query.in_stock && totalStock(family) === 0) return false;
  if (query.wood && !family.variants.some((v) => v.options.wood === query.wood)) return false;
  if (query.text) {
    const hay = [family.name.en, family.name.pl, family.tagline.en, family.tagline.pl, family.description.en, family.description.pl, ...family.tags].join(' ').toLowerCase();
    const words = query.text.toLowerCase().split(/\s+/).filter((w) => w.length > 2);
    if (words.length > 0 && !words.some((w) => hay.includes(w))) return false;
  }
  return true;
}

const asked: Question[] = [];

export const catalog: CatalogApi = {
  categories: () => respond(() => categories),
  families: (query = {}) =>
    respond(() => {
      const list = families.filter((f) => matches(f, query));
      const sort = query.sort ?? 'featured';
      if (sort === 'price_asc') list.sort((a, b) => minPrice(a) - minPrice(b));
      if (sort === 'price_desc') list.sort((a, b) => minPrice(b) - minPrice(a));
      if (sort === 'rating') list.sort((a, b) => b.rating - a.rating);
      return list;
    }, []),
  family: (id) =>
    respond(() => {
      const family = families.find((f) => f.id === id);
      if (!family) throw new ApiError('NotFound', `No product ${id}`);
      return family;
    }),
  variant: (product_id) =>
    respond(() => {
      for (const family of families) {
        const variant = family.variants.find((v) => v.product_id === product_id);
        if (variant) return { family, variant };
      }
      throw new ApiError('NotFound', `No product ${product_id}`);
    }),
  questions: (family_id) =>
    respond(
      () => [...asked, ...seedQuestions].filter((q) => q.family_id === family_id).sort((a, b) => b.asked_at - a.asked_at),
      [],
    ),
  ask: (family_id, text, author) =>
    respond(() => {
      const body = text.trim();
      if (!families.some((f) => f.id === family_id)) throw new ApiError('NotFound', `No product ${family_id}`);
      if (body.length < 3) throw new ApiError('Invalid', 'The question is too short.');
      const question: Question = { id: `q-${family_id}-${asked.length + 1}`, family_id, author: author.trim() || 'Guest', text: { en: body, pl: body }, asked_at: clock.now(), pending: true };
      asked.unshift(question);
      return question;
    }),
  recommendations: (family_id) =>
    respond(() => (recommendationsByFamily[family_id] ?? []).filter((r) => r.family_id !== family_id && families.some((f) => f.id === r.family_id)), []),
  bundles: (family_id) =>
    respond(() => (family_id ? bundleSeed.filter((b) => b.product_ids.some((id) => findVariantSync(id)?.family.id === family_id)) : bundleSeed), []),
};

export function findVariantSync(product_id: string) {
  for (const family of families) {
    const variant = family.variants.find((v) => v.product_id === product_id);
    if (variant) return { family, variant };
  }
  return undefined;
}

export function bundlePrice(bundle: Bundle): number {
  return bundle.product_ids.reduce((sum, id) => sum + (findVariantSync(id)?.variant.price ?? 0), 0);
}

/** What a set takes off one piece: rounded per piece to the nearest minor unit, at least one. */
export function setPieceOff(unit: number, percent: number): number {
  return Math.max(1, Math.round((unit * percent) / 100));
}

const listPrice = (product_id: string) => findVariantSync(product_id)?.variant.price ?? 0;

/**
 * The whole-set rule: a set counts as many times as the cart has all its pieces, a piece is in one set, and
 * sets apply by percentage, highest first, then by id. `unit` is what a piece costs alone.
 */
export function bundleAdjustment(items: { product_id: string; quantity: number }[], unit: (product_id: string) => number = listPrice): { bundle: Bundle; amount: number }[] {
  const left = new Map<string, number>();
  for (const item of items) left.set(item.product_id, (left.get(item.product_id) ?? 0) + Math.max(0, item.quantity));
  const result: { bundle: Bundle; amount: number }[] = [];
  for (const bundle of [...bundleSeed].sort((a, b) => b.discount_percent - a.discount_percent || a.id.localeCompare(b.id))) {
    const sets = Math.min(...bundle.product_ids.map((id) => left.get(id) ?? 0));
    if (sets <= 0) continue;
    for (const id of bundle.product_ids) left.set(id, (left.get(id) ?? 0) - sets);
    const off = bundle.product_ids.reduce((sum, id) => sum + setPieceOff(unit(id), bundle.discount_percent), 0);
    result.push({ bundle, amount: -off * sets });
  }
  return result;
}
