import { clock } from '../state/clock';
import type { BrowseApi, Drop, PersonalRow, SearchResult } from './contract/browse';
import type { CategoryId, Family, Text } from './contract/catalog';
import { respond } from './mock/control';
import { families } from './mock/seed/catalog';
import { bundleSeeds, dropSeed, forgedThisMonth, pairings, popular, purchases, quotes, restocked } from './mock/seed/browse';

const HOUR = 60 * 60 * 1000;
const anchor = clock.now();

export type DropMode = 'live' | 'sold_out' | 'upcoming';

export const dropControl = { mode: 'live' as DropMode };

export function fold(text: string): string {
  return [...text.toLowerCase()].map((c) => (c === 'ł' ? 'l' : c.normalize('NFD').replace(/\p{M}/gu, '').charAt(0) || c)).join('');
}

const byId = (id: string) => families.find((f) => f.id === id);
const pickAll = (ids: string[], skip: string[]) => ids.filter((id) => !skip.includes(id)).map(byId).filter((f): f is Family => Boolean(f));

function currentDrop(): Drop {
  const mode = dropControl.mode;
  const opens_at = mode === 'upcoming' ? clock.now() + 30 * HOUR : anchor - dropSeed.opened_hours_ago * HOUR;
  const closes_at = mode === 'upcoming' ? opens_at + 72 * HOUR : anchor + dropSeed.closes_in_hours * HOUR;
  const left = mode === 'sold_out' ? 0 : mode === 'upcoming' ? dropSeed.batch : dropSeed.left;
  const now = clock.now();
  const status = now < opens_at ? 'upcoming' : left === 0 ? 'sold_out' : now >= closes_at ? 'closed' : 'open';
  return { id: dropSeed.id, family_id: dropSeed.family_id, title: dropSeed.title, lead: dropSeed.lead, batch: dropSeed.batch, left, opens_at, closes_at, next_batch: dropSeed.next_batch, status };
}

const lookedAt: Record<CategoryId, Text> = {
  knives: { en: 'knives', pl: 'noże' },
  pans: { en: 'pans', pl: 'patelnie' },
  fire: { en: 'axes and fire tools', pl: 'siekiery i narzędzia do ognia' },
  home: { en: 'things for the home', pl: 'rzeczy do domu' },
};

function personalRows(recent: string[], inCart: string[]): PersonalRow[] {
  const rows: PersonalRow[] = [];
  const seen = pickAll(recent, []);
  if (seen.length > 0) {
    const counts = new Map<CategoryId, number>();
    for (const f of seen) counts.set(f.category, (counts.get(f.category) ?? 0) + 1);
    const top = [...counts.entries()].sort((a, b) => b[1] - a[1])[0]![0];
    const others = families.filter((f) => f.category === top && !recent.includes(f.id) && !inCart.includes(f.id)).slice(0, 4);
    const list = others.length > 0 ? others : seen.filter((f) => f.category === top).slice(0, 4);
    rows.push({ id: 'looked', kind: 'looked', reason: { en: `Because you looked at ${lookedAt[top].en}`, pl: `Bo ostatnio oglądasz ${lookedAt[top].pl}` }, families: list });
  }
  const first = inCart.map(byId).find(Boolean);
  if (first) {
    rows.push({ id: 'cart', kind: 'cart', reason: { en: 'Goes with what is in your cart', pl: 'Pasuje do tego, co masz w koszyku' }, families: pickAll(pairings[first.category], inCart).slice(0, 4) });
  }
  if (seen.length > 0) {
    rows.push({ id: 'restocked', kind: 'restocked', reason: { en: 'Back in stock since you last visited', pl: 'Znów dostępne od twojej ostatniej wizyty' }, families: pickAll(restocked, inCart) });
  }
  if (rows.length === 0) {
    rows.push({ id: 'popular', kind: 'popular', reason: { en: 'Most chosen this week', pl: 'Najczęściej wybierane w tym tygodniu' }, families: pickAll(popular, []) });
  }
  return rows.filter((row) => row.families.length > 0);
}

function distance(a: string, b: string): number {
  const row = Array.from({ length: b.length + 1 }, (_, i) => i);
  for (let i = 1; i <= a.length; i++) {
    let prev = row[0]!;
    row[0] = i;
    for (let j = 1; j <= b.length; j++) {
      const keep = row[j]!;
      row[j] = Math.min(row[j]! + 1, row[j - 1]! + 1, prev + (a[i - 1] === b[j - 1] ? 0 : 1));
      prev = keep;
    }
  }
  return row[b.length]!;
}

const haystack = (f: Family) => fold([f.name.en, f.name.pl, f.tagline.en, f.tagline.pl, f.category, ...f.tags].join(' '));
const vocabulary = [...new Set(families.flatMap((f) => fold(`${f.name.en} ${f.name.pl} ${f.tags.join(' ')}`).split(/[^\p{L}\d]+/u)).filter((w) => w.length > 3))];

function classicSearch(query: string, category?: CategoryId): SearchResult {
  const words = fold(query).split(/[^\p{L}\d]+/u).filter((w) => w.length > 1);
  const scored = families
    .map((f) => {
      const hay = haystack(f);
      const hits = words.filter((w) => hay.includes(w));
      return { f, score: hits.length, hits };
    })
    .filter((s) => s.score > 0)
    .sort((a, b) => b.score - a.score || b.f.rating - a.f.rating);
  const terms = [...new Set(scored.flatMap((s) => s.hits))];
  const facets = (['knives', 'pans', 'fire', 'home'] as CategoryId[]).map((c) => ({ category: c, count: scored.filter((s) => s.f.category === c).length })).filter((x) => x.count > 0);
  const list = scored.map((s) => s.f).filter((f) => !category || f.category === category);
  let suggestion: string | undefined;
  if (scored.length === 0 && words.length > 0) {
    const fixed = words.map((w) => {
      const best = vocabulary.map((v) => ({ v, d: distance(w, v.slice(0, Math.max(w.length, 4))) })).sort((a, b) => a.d - b.d)[0];
      return best && best.d <= 2 ? best.v : w;
    });
    const candidate = fixed.join(' ');
    if (candidate !== words.join(' ')) suggestion = candidate;
  }
  return { query, terms, families: list, facets, suggestion };
}

export const browse: BrowseApi = {
  drop: () => respond(() => currentDrop()),
  proof: () => respond(() => ({ forged_this_month: forgedThisMonth, purchases, quotes }), { forged_this_month: forgedThisMonth, purchases: [], quotes: [] }),
  rows: ({ recent, cart_family_ids }) => respond(() => personalRows(recent, cart_family_ids), []),
  bundles: (product_ids) =>
    respond(() => {
      const inCart = product_ids.map((id) => families.find((f) => f.variants.some((v) => v.product_id === id))).filter((f): f is Family => Boolean(f));
      const cats = new Set(inCart.map((f) => f.category));
      return bundleSeeds
        .filter((b) => b.for.some((c) => cats.has(c)) && !inCart.some((f) => f.variants.some((v) => v.product_id === b.add_product_id)))
        .map(({ for: _for, ...bundle }) => bundle);
    }, []),
  search: (query, category) => respond(() => classicSearch(query, category), { query, terms: [], families: [], facets: [] }),
  recheck: (product_ids) =>
    respond(() =>
      product_ids.map((product_id) => {
        const variant = families.flatMap((f) => f.variants).find((v) => v.product_id === product_id);
        return { product_id, stock: variant?.stock ?? 0, checked_at: clock.now() };
      }),
    ),
};
