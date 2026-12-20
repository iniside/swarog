import type { CategoryId, Family, Lang, Text } from '../../api/contract/catalog';
import type { Constraint, Passage, RankedFamily, RetrievedPassage, SearchResult } from '../../api/contract/agent';
import { families } from '../../api/mock/seed/catalog';

const t = (en: string, pl: string): Text => ({ en, pl });

const zl = (minor: number, lang: Lang) =>
  new Intl.NumberFormat(lang === 'pl' ? 'pl-PL' : 'en-GB', { style: 'currency', currency: 'PLN', maximumFractionDigits: 0 }).format(minor / 100);

export const minPriceOf = (family: Family) => Math.min(...family.variants.map((v) => v.price));
export const stockOf = (family: Family) => family.variants.reduce((sum, v) => sum + v.stock, 0);

export function sentences(text: string): string[] {
  return text
    .split(/(?<=\.)\s+|:\s+(?=[A-ZĄĆĘŁŃÓŚŹŻ])/)
    .map((s) => s.trim())
    .filter(Boolean);
}

export function passagesOf(family: Family): Passage[] {
  const out: Passage[] = [];
  family.specs.forEach((spec, index) =>
    out.push({
      id: `${family.id}:spec:${index}`,
      family_id: family.id,
      kind: 'spec',
      index,
      text: t(`${spec.label.en}: ${spec.value.en}`, `${spec.label.pl}: ${spec.value.pl}`),
      source: t(`Specification, ${spec.label.en.toLowerCase()}`, `Specyfikacja, ${spec.label.pl.toLowerCase()}`),
    }),
  );
  const en = sentences(family.care.en);
  const pl = sentences(family.care.pl);
  en.forEach((sentence, index) =>
    out.push({ id: `${family.id}:care:${index}`, family_id: family.id, kind: 'care', index: 0, text: t(sentence, pl[index] ?? family.care.pl), source: t('Care guide', 'Instrukcja pielęgnacji') }),
  );
  family.reviews.forEach((review, index) =>
    out.push({ id: `${family.id}:review:${index}`, family_id: family.id, kind: 'review', index, text: review.text, source: t(`Review by ${review.author}, ${review.rating}/5`, `Opinia: ${review.author}, ${review.rating}/5`) }),
  );
  out.push({
    id: `${family.id}:description:0`,
    family_id: family.id,
    kind: 'description',
    index: 0,
    text: t(`${family.tagline.en} ${family.description.en}`, `${family.tagline.pl} ${family.description.pl}`),
    source: t('Product description', 'Opis produktu'),
  });
  return out;
}

export const allPassages: Passage[] = families.flatMap(passagesOf);

const hay = (p: Passage) => `${p.text.en} ${p.text.pl}`.toLowerCase();

interface Rule {
  kind: Constraint['kind'];
  value: string;
  pattern: RegExp;
  label: Text;
  terms: string[];
  tags: string[];
  categories?: CategoryId[];
}

const rules: Rule[] = [
  { kind: 'recipient', value: 'father', pattern: /\b(father|dad|ojc\w*|tat\w*)\b/i, label: t('For: father', 'Dla: taty'), terms: [], tags: ['gift'] },
  { kind: 'recipient', value: 'mother', pattern: /\b(mother|mum|mom|mam\w*)\b/i, label: t('For: mother', 'Dla: mamy'), terms: [], tags: ['gift'] },
  { kind: 'recipient', value: 'partner', pattern: /\b(wife|husband|partner\w*|żon\w*|zon\w*|męż\w*|mez\w*)\b/i, label: t('For: partner', 'Dla: partnera'), terms: [], tags: ['gift'] },
  { kind: 'recipient', value: 'friend', pattern: /\b(friend|host|przyjaci\w*|gospodar\w*)\b/i, label: t('For: a friend', 'Dla: przyjaciela'), terms: [], tags: ['gift'] },
  { kind: 'occasion', value: 'gift', pattern: /\b(gift|present|prezent\w*|upomin\w*)\b/i, label: t('Occasion: a gift', 'Okazja: prezent'), terms: ['gift', 'engraving', 'prezent', 'grawer'], tags: ['gift', 'gift-under-300'] },
  { kind: 'use', value: 'cooking', pattern: /\b(cook\w*|kitchen|chef|gotuj\w*|gotowa\w*|kuch\w*)\b/i, label: t('Use: cooks a lot', 'Zastosowanie: dużo gotuje'), terms: ['edge', 'balance', 'sear', 'knife', 'pan', 'ostrość', 'wyważenie', 'smaży', 'nóż', 'patelnia'], tags: ['cook', 'everyday'], categories: ['knives', 'pans'] },
  { kind: 'use', value: 'vegetables', pattern: /\b(vegetabl\w*|veg|warzyw\w*)\b/i, label: t('Use: vegetables', 'Zastosowanie: warzywa'), terms: ['vegetables', 'push cuts', 'flat', 'warzyw', 'płaska'], tags: ['vegetables'], categories: ['knives'] },
  { kind: 'use', value: 'bread', pattern: /\b(bread|sourdough|chleb\w*|zakwas\w*)\b/i, label: t('Use: bread', 'Zastosowanie: chleb'), terms: ['bread', 'crust', 'chleb', 'skórki'], tags: ['bread'], categories: ['knives'] },
  { kind: 'use', value: 'outdoor', pattern: /\b(outdoor\w*|camp\w*|trail|forest|ognisk\w*|biwak\w*|las\w*|szlak\w*)\b/i, label: t('Use: outdoors', 'Zastosowanie: na zewnątrz'), terms: ['coals', 'campfire', 'trail', 'belt', 'ognisku', 'żarze', 'szlak'], tags: ['outdoor'], categories: ['fire', 'pans'] },
  { kind: 'use', value: 'wood', pattern: /\b(firewood|log\w*|split\w*|drew\w*|rąb\w*|rab\w*|łupa\w*)\b/i, label: t('Use: firewood', 'Zastosowanie: drewno na opał'), terms: ['splitting', 'log', 'firewood', 'rąbania', 'kłodę', 'drewna'], tags: ['wood'], categories: ['fire'] },
  { kind: 'use', value: 'hearth', pattern: /\b(fireplace|hearth|stove|kominek\w*|komink\w*|piec\w*)\b/i, label: t('Use: the fireplace', 'Zastosowanie: kominek'), terms: ['poker', 'log', 'burning', 'pogrzebacz', 'polano'], tags: ['fire'], categories: ['fire'] },
  { kind: 'use', value: 'induction', pattern: /\b(induction|indukc\w*)\b/i, label: t('Needs: induction', 'Wymaga: indukcji'), terms: ['induction', 'indukcji'], tags: ['induction'], categories: ['pans'] },
  { kind: 'use', value: 'small', pattern: /\b(small|tiny|compact|mał\w*|mal\w*|niewielk\w*)\b/i, label: t('Fits: a small space', 'Pasuje: do małej przestrzeni'), terms: ['small', 'short', 'małe', 'krótki'], tags: ['small'] },
  { kind: 'use', value: 'home', pattern: /\b(home|flat|apartment|decor\w*|candle\w*|dom\w*|mieszka\w*|świec\w*)\b/i, label: t('Use: the home', 'Zastosowanie: dom'), terms: ['hooks', 'candle', 'haków', 'świecę'], tags: ['home'], categories: ['home'] },
];

const categoryRules: [CategoryId, RegExp, Text][] = [
  ['knives', /\b(kni(fe|ves)|n[oó]ż\w*|noż\w*|noz\w*)\b/i, t('Category: knives', 'Kategoria: noże')],
  ['pans', /\b(pans?|skillet\w*|pateln\w*)\b/i, t('Category: pans', 'Kategoria: patelnie')],
  ['fire', /\b(axe\w*|hatchet\w*|siekier\w*|topor\w*)\b/i, t('Category: axes and fire tools', 'Kategoria: siekiery i narzędzia do ognia')],
];

export interface Understood {
  constraints: Constraint[];
  budget?: number;
  category?: CategoryId;
  terms: string[];
  tags: string[];
  categories: CategoryId[];
  gift: boolean;
}

const stop = new Set(['the', 'and', 'for', 'who', 'with', 'that', 'something', 'under', 'below', 'about', 'some', 'for', 'dla', 'który', 'która', 'które', 'coś', 'jakiś', 'mój', 'moja', 'mojego', 'mojej', 'lot', 'dużo', 'bardzo', 'wants', 'need', 'needs', 'chce', 'potrzebuję', 'szukam', 'looking']);

export function understand(query: string): Understood {
  let rest = ` ${query} `;
  const constraints: Constraint[] = [];
  let budget: number | undefined;
  const money = rest.match(/(?:under|below|less than|up to|max\.?|at most|do|poniżej|ponizej|maks\.?|najwyżej)\s*(\d[\d\s]{1,6})\s*(?:zł|zl|pln|złotych)?/i);
  if (money?.[1]) {
    budget = Number(money[1].replace(/\s/g, '')) * 100;
    rest = rest.replace(money[0], ' ');
    constraints.push({ kind: 'budget', value: String(budget), label: { en: `Budget: up to ${zl(budget, 'en')}`, pl: `Budżet: do ${zl(budget, 'pl')}` } });
  }
  const terms: string[] = [];
  const tags: string[] = [];
  const categories: CategoryId[] = [];
  let gift = false;
  for (const rule of rules) {
    if (!rule.pattern.test(rest)) continue;
    if (rule.value === 'gift' || rule.kind === 'recipient') gift = true;
    constraints.push({ kind: rule.kind, value: rule.value, label: rule.label });
    terms.push(...rule.terms);
    tags.push(...rule.tags);
    categories.push(...(rule.categories ?? []));
    rest = rest.replace(rule.pattern, ' ');
  }
  if (gift && !constraints.some((c) => c.value === 'gift')) constraints.push({ kind: 'occasion', value: 'gift', label: t('Occasion: a gift', 'Okazja: prezent') });
  let category: CategoryId | undefined;
  for (const [id, pattern, label] of categoryRules) {
    if (pattern.test(rest)) {
      category = id;
      constraints.push({ kind: 'category', value: id, label });
      rest = rest.replace(pattern, ' ');
      break;
    }
  }
  const words = rest
    .toLowerCase()
    .split(/[^\p{L}\d]+/u)
    .filter((w) => w.length > 3 && !stop.has(w));
  terms.push(...words);
  return { constraints, budget, category, terms: [...new Set(terms)], tags: [...new Set(tags)], categories: [...new Set(categories)], gift };
}

const idf = (term: string) => {
  const df = allPassages.filter((p) => hay(p).includes(term)).length;
  return df === 0 ? 0 : Math.log(1 + allPassages.length / df);
};

export function retrieve(terms: string[], pool: Passage[] = allPassages, limit = 10): RetrievedPassage[] {
  const weights = terms.map((term) => [term, idf(term)] as const).filter(([, w]) => w > 0);
  const scored = pool.map((passage) => {
    const text = hay(passage);
    const hits = weights.filter(([term]) => text.includes(term));
    const kindBoost = passage.kind === 'review' ? 1.1 : passage.kind === 'spec' ? 1.05 : 1;
    return { passage, terms: hits.map(([term]) => term), score: (hits.reduce((s, [, w]) => s + w, 0) / 6) * kindBoost };
  });
  return scored.filter((r) => r.score > 0).sort((a, b) => b.score - a.score).slice(0, limit);
}

const round = (n: number) => Math.round(n * 100) / 100;

function reasonFor(family: Family, u: Understood, top: Passage | undefined): Text {
  const price = minPriceOf(family);
  const lead: Text = u.budget
    ? t(`${zl(price, 'en')}, within your budget`, `${zl(price, 'pl')}, mieści się w budżecie`)
    : t(`From ${zl(price, 'en')}`, `Od ${zl(price, 'pl')}`);
  if (!top) return { en: `${lead.en}. ${family.tagline.en}`, pl: `${lead.pl}. ${family.tagline.pl}` };
  const quote = (s: string) => (s.length > 90 ? `${s.slice(0, 88)}…` : s);
  const said: Text =
    top.kind === 'review'
      ? t(`a buyer says: “${quote(top.text.en)}”`, `kupujący pisze: „${quote(top.text.pl)}”`)
      : t(`the ${top.source.en.toLowerCase()} says: “${quote(top.text.en)}”`, `${top.source.pl.toLowerCase()}: „${quote(top.text.pl)}”`);
  return { en: `${lead.en}; ${said.en}`, pl: `${lead.pl}; ${said.pl}` };
}

export function search(query: string): SearchResult {
  const u = understand(query);
  const retrieved = retrieve(u.terms, allPassages, 40);
  const excluded: SearchResult['excluded'] = [];
  const ranked: RankedFamily[] = [];
  for (const family of families) {
    const price = minPriceOf(family);
    if (u.category && family.category !== u.category) continue;
    if (u.gift && family.kind === 'service') {
      excluded.push({ family_id: family.id, why: t('A service, not a gift to unwrap', 'Usługa, nie prezent do rozpakowania') });
      continue;
    }
    const hits = retrieved.filter((r) => r.passage.family_id === family.id);
    const relevance = Math.min(1, hits.reduce((s, r) => s + r.score, 0) / 1.5);
    const tagHits = u.tags.filter((tag) => family.tags.includes(tag)).length;
    const catFit = u.categories.includes(family.category) ? 0.5 : 0;
    const fit = Math.min(1, tagHits * 0.35 + catFit + (u.category ? 0.4 : 0));
    if (relevance === 0 && fit === 0) continue;
    if (u.budget !== undefined && price > u.budget) {
      excluded.push({ family_id: family.id, why: { en: `Over budget: from ${zl(price, 'en')}`, pl: `Ponad budżet: od ${zl(price, 'pl')}` } });
      continue;
    }
    if (stockOf(family) === 0) {
      excluded.push({ family_id: family.id, why: t('Sold out right now', 'Chwilowo wyprzedane') });
      continue;
    }
    const rating = round((family.rating - 4) / 1);
    const priceFit = u.budget ? round(0.4 + 0.6 * (price / u.budget)) : 0.5;
    const parts = { relevance: round(relevance), fit: round(fit), rating, price: priceFit };
    const score = round(parts.relevance * 0.4 + parts.fit * 0.35 + parts.rating * 0.15 + parts.price * 0.1);
    const sources = hits.slice(0, 2).map((h) => h.passage);
    ranked.push({ family, score, parts, reason: reasonFor(family, u, sources[0]), sources });
  }
  ranked.sort((a, b) => b.score - a.score);
  const top = ranked.slice(0, 6);
  const rewritten = rewrite(u);
  let empty: Text | undefined;
  if (top.length === 0) {
    const cheapest = [...families].filter((f) => f.kind === 'product').sort((a, b) => minPriceOf(a) - minPriceOf(b))[0]!;
    if (u.budget !== undefined && excluded.some((e) => e.why.en.startsWith('Over budget'))) {
      empty = {
        en: `Nothing we make fits under ${zl(u.budget, 'en')} for this. The least expensive thing in the forge is ${cheapest.name.en} at ${zl(minPriceOf(cheapest), 'en')}. I would rather say so than show you something that does not fit.`,
        pl: `Nic, co robimy, nie mieści się w ${zl(u.budget, 'pl')} przy tych założeniach. Najtańsza rzecz z kuźni to ${cheapest.name.pl} za ${zl(minPriceOf(cheapest), 'pl')}. Wolę to powiedzieć wprost, niż pokazać coś, co nie pasuje.`,
      };
    } else {
      empty = t(
        'I could not connect this to anything in the catalogue: specs, care guides and reviews say nothing about it. Try describing who it is for and what they will use it for.',
        'Nie umiem powiązać tego z niczym w katalogu: specyfikacje, instrukcje i opinie nic o tym nie mówią. Opisz, dla kogo to jest i do czego posłuży.',
      );
    }
  }
  return { query, rewritten, constraints: u.constraints, terms: u.terms, retrieved: retrieved.slice(0, 8), ranked: top, excluded, empty };
}

function rewrite(u: Understood): Text {
  const parts = (lang: Lang) => {
    const out: string[] = [];
    if (u.category) out.push(`category=${u.category}`);
    else if (u.categories.length) out.push(`category∈{${u.categories.join(',')}}`);
    if (u.budget !== undefined) out.push(`price≤${u.budget / 100}`);
    if (u.gift) out.push(lang === 'pl' ? 'prezent=tak' : 'gift=yes');
    if (u.tags.length) out.push(`tags∋{${u.tags.join(',')}}`);
    if (u.terms.length) out.push(`"${u.terms.slice(0, 8).join(' ')}"`);
    return out.join(' ∧ ') || '∅';
  };
  return { en: parts('en'), pl: parts('pl') };
}
