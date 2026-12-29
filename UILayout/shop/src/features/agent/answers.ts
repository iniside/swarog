import type { Family, Lang, Review, ReviewTheme, Text } from '../../api/contract/catalog';
import { services } from '../../api/mock/seed/catalog';
import { FREE_SHIPPING_FROM } from '../../state/cart';
import { minPriceOf, passagesOf, retrieve, sentences } from './rag';
import type { Cite } from './types';

const t = (en: string, pl: string): Text => ({ en, pl });
const join = (...parts: Text[]): Text => ({ en: parts.map((p) => p.en).join(' '), pl: parts.map((p) => p.pl).join(' ') });
const fmt = (minor: number, lang: Lang) =>
  new Intl.NumberFormat(lang === 'pl' ? 'pl-PL' : 'en-GB', { style: 'currency', currency: 'PLN', maximumFractionDigits: 0 }).format(minor / 100);
const zl = (minor: number): Text => ({ en: fmt(minor, 'en'), pl: fmt(minor, 'pl') });
const lcFirst = (s: string) => s.charAt(0).toLowerCase() + s.slice(1);

export type Topic = 'dishwasher' | 'heat' | 'rust' | 'weight' | 'size' | 'steel' | 'care' | 'engraving' | 'delivery' | 'returns' | 'sharpen';

export interface Evidence {
  cite?: Cite;
  source: Text;
  passage: Text;
}

export interface Answer {
  topic: Topic | 'retrieved' | 'unknown';
  text: Text;
  evidence?: Evidence;
  contact?: boolean;
}

const topicRules: [Topic, RegExp][] = [
  ['dishwasher', /dishwasher|zmywar/],
  ['sharpen', /sharpen|whetstone|\bhone|ostrzy|ostrzen|naostrz|osełk/],
  ['engraving', /engrav|initials|grawer|inicja|napis/],
  ['returns', /return|refund|zwrot|oddać|reklamac/],
  ['delivery', /deliver|ship|courier|locker|arrive|dostaw|wysył|wysyl|kurier|paczkomat|przyjdzie|dotrze|przesył/],
  ['heat', /induction|open fire|campfire|grill|\bhob|stove|oven|\bgas\b|heat|indukc|kuchenk|płyt|plyt|piekarnik|\bgaz|ogni|ogień/],
  ['rust', /rust|stainless|patina|corro|rdz|nierdzew|patyn|koroz/],
  ['weight', /heavy|weigh|light|ciężk|ciezk|waży|wazy|waga|wagę|lekk/],
  ['steel', /steel|hardness|hrc|edge|sharp|stal|twardo|ostro/],
  ['size', /long|length|size|\bbig|small|diameter|tall|height|dług|dlug|rozmiar|średnic|srednic|duż|mał|wysok/],
  ['care', /care|\boil|clean|wash|season|look after|olej|pielęgn|pielegn|myć|myj|czyść|czysc|wypal|dbać/],
];

export const detectTopic = (question: string): Topic | null => topicRules.find(([, re]) => re.test(question.toLowerCase()))?.[0] ?? null;

const specAt = (family: Family, re: RegExp) => family.specs.findIndex((s) => re.test(s.label.en));

function specEvidence(family: Family, index: number): Evidence {
  const { label, value } = family.specs[index]!;
  return {
    cite: { kind: 'spec', index },
    source: t(`Specification, ${label.en.toLowerCase()}`, `Specyfikacja, ${label.pl.toLowerCase()}`),
    passage: t(`${label.en}: ${value.en}`, `${label.pl}: ${value.pl}`),
  };
}

function careEvidence(family: Family, re?: RegExp): Evidence | undefined {
  const en = sentences(family.care.en);
  const pl = sentences(family.care.pl);
  const i = re ? en.findIndex((s) => re.test(s)) : 0;
  if (i < 0 || !en[i]) return undefined;
  const passage = re ? t(en[i]!, pl[i] ?? family.care.pl) : t(en.slice(0, 2).join(' '), pl.slice(0, 2).join(' '));
  return { cite: { kind: 'care', index: 0 }, source: t('Care guide', 'Instrukcja pielęgnacji'), passage };
}

const isCarbon = (family: Family) => family.specs.some((s) => /carbon/i.test(s.value.en));
const isBlade = (family: Family) => family.category === 'knives' || family.shape === 'axe';

type Handler = (family: Family, q: string) => Answer | null;

const handlers: Record<Topic, Handler> = {
  dishwasher: (f) => {
    const i = specAt(f, /dishwasher/i);
    if (i >= 0) {
      const v = f.specs[i]!.value;
      const text = /^no/i.test(v.en)
        ? t('No. Wash it by hand and dry it straight away: a dishwasher strips the oil and invites rust.', 'Nie. Myj ręcznie i od razu wytrzyj: zmywarka zmywa olej i sprzyja rdzy.')
        : t(`The specification says: ${v.en}.`, `Specyfikacja mówi: ${v.pl}.`);
      return { topic: 'dishwasher', text, evidence: specEvidence(f, i) };
    }
    const care = careEvidence(f, /dishwasher/i);
    if (care) return { topic: 'dishwasher', text: t('No. The care guide rules it out: wash it by hand and dry it at once.', 'Nie. Instrukcja pielęgnacji to wyklucza: myj ręcznie i od razu wytrzyj.'), evidence: care };
    const none = careEvidence(f, /no care/i);
    if (none) return { topic: 'dishwasher', text: t('It does not need washing in normal use; a damp cloth is enough. It is not a dishwasher item.', 'W zwykłym użyciu nie wymaga mycia; wystarczy wilgotna szmatka. To nie jest rzecz do zmywarki.'), evidence: none };
    return null;
  },
  heat: (f, q) => {
    const asksInduction = /induc|indukc/.test(q);
    const i = specAt(f, /heat source/i);
    if (i >= 0) {
      const v = f.specs[i]!.value;
      const lead = asksInduction ? (/induction/i.test(v.en) ? t('Yes.', 'Tak.') : t('No.', 'Nie.')) : t('', '');
      return { topic: 'heat', text: join(lead, t(`It works on ${v.en.toLowerCase()}.`, `Działa na: ${v.pl.toLowerCase()}.`)), evidence: specEvidence(f, i) };
    }
    const care = careEvidence(f, /induction|gas|fire/i);
    if (care) {
      const text = asksInduction && /induction/i.test(care.passage.en)
        ? t('Yes. The care guide names induction among its heat sources.', 'Tak. Instrukcja pielęgnacji wymienia indukcję wśród źródeł ciepła.')
        : t('The care guide says where it can be used.', 'Instrukcja pielęgnacji mówi, gdzie można jej używać.');
      return { topic: 'heat', text, evidence: care };
    }
    if (f.category !== 'pans') return { topic: 'heat', text: t(`${f.name.en} is not cookware, so it does not go on a hob.`, `${f.name.pl} to nie naczynie, więc nie stawia się tego na płycie.`) };
    return null;
  },
  rust: (f) => {
    const care = careEvidence(f, /rust|stainless|patina/i);
    if (isCarbon(f)) {
      const material = specAt(f, /^steel|material/i);
      return {
        topic: 'rust',
        text: t(
          'It can if it is left wet: carbon steel is not stainless. Dry it, give it a thin coat of oil, and the grey patina that forms will protect it.',
          'Może, jeśli zostanie mokra: stal węglowa nie jest nierdzewna. Wytrzyj ją, przetrzyj cienką warstwą oleju, a szara patyna, która się wytworzy, będzie ją chronić.',
        ),
        evidence: care ?? (material >= 0 ? specEvidence(f, material) : undefined),
      };
    }
    if (care) return { topic: 'rust', text: t('Only on the surface, and it wipes off. The care guide explains how.', 'Najwyżej powierzchniowo i da się to zetrzeć. Instrukcja pielęgnacji mówi, jak.'), evidence: care };
    return null;
  },
  weight: (f) => {
    const i = specAt(f, /weight/i);
    if (i < 0) return null;
    const { label, value } = f.specs[i]!;
    const size = /\(([^)]+)\)/.exec(label.en)?.[1];
    const text = join(t(`It weighs ${value.en}.`, `Waży ${value.pl}.`), size ? t(`That is for the ${size} size.`, `To waga rozmiaru ${size}.`) : t('', ''));
    return { topic: 'weight', text, evidence: specEvidence(f, i) };
  },
  size: (f) => {
    const i = [/^length/i, /diameter/i, /^size/i, /height/i, /^handle$/i].map((re) => specAt(f, re)).find((n) => n >= 0);
    if (i === undefined) return null;
    const { label, value } = f.specs[i]!;
    const axis = f.axes.find((a) => a.id === 'size');
    const sizes = axis ? t(`It comes in ${axis.options.map((o) => o.label.en).join(', ')}.`, `Dostępne rozmiary: ${axis.options.map((o) => o.label.pl).join(', ')}.`) : t('', '');
    return { topic: 'size', text: join(t(`${label.en}: ${value.en}.`, `${label.pl}: ${value.pl}.`), sizes), evidence: specEvidence(f, i) };
  },
  steel: (f, q) => {
    const hard = specAt(f, /hardness/i);
    const steel = specAt(f, /^steel|material/i);
    if (hard >= 0 && (/edge|hard|hrc|ostro|twardo/.test(q) || steel < 0)) {
      const v = f.specs[hard]!.value;
      return {
        topic: 'steel',
        text: t(
          `${v.en} on the Rockwell scale. Hard carbon steel takes a fine edge and keeps it for weeks of home cooking; it wants a whetstone, not a pull-through sharpener.`,
          `${v.pl} w skali Rockwella. Twarda stal węglowa przyjmuje cienkie ostrze i trzyma je tygodniami w domowej kuchni; ostrzy się ją na kamieniu, nie na ostrzałce przeciąganej.`,
        ),
        evidence: specEvidence(f, hard),
      };
    }
    if (steel < 0) return null;
    const v = f.specs[steel]!.value;
    const hv = hard >= 0 ? f.specs[hard]!.value : undefined;
    return {
      topic: 'steel',
      text: t(`It is ${v.en}${hv ? `, hardened to ${hv.en}` : ''}.`, `To ${lcFirst(v.pl)}${hv ? `, hartowana do ${hv.pl}` : ''}.`),
      evidence: specEvidence(f, steel),
    };
  },
  care: (f) => {
    const care = careEvidence(f);
    if (!care) return null;
    return { topic: 'care', text: t('Here is the short version from the care guide.', 'Oto skrót z instrukcji pielęgnacji.'), evidence: care };
  },
  engraving: (f) => ({
    topic: 'engraving',
    text: f.engravable
      ? t(`Yes. Engraving costs ${zl(services.engraving.price).en} a piece; choose it on this page before adding to the cart. Initials or a short name read best on a blade.`, `Tak. Grawer kosztuje ${zl(services.engraving.price).pl} za sztukę; wybiera się go na tej stronie przed dodaniem do koszyka. Na ostrzu najlepiej wyglądają inicjały lub krótkie imię.`)
      : t('Not this piece: engraving is offered on selected blades only.', 'Nie ten przedmiot: grawer oferujemy tylko na wybranych ostrzach.'),
  }),
  delivery: (f) => {
    const partner = f.source === 'partner';
    const base = t(
      `It ships from ${partner ? 'a partner workshop' : 'the forge'} within 1–2 working days, by courier or to a parcel locker. Delivery is free from ${zl(FREE_SHIPPING_FROM).en}.`,
      `Wysyłamy ${partner ? 'z warsztatu partnera' : 'prosto z kuźni'} w ciągu 1–2 dni roboczych, kurierem lub do paczkomatu. Dostawa jest darmowa od ${zl(FREE_SHIPPING_FROM).pl}.`,
    );
    const note = partner ? t('Because it comes from a partner, it goes in a separate cart from forge pieces.', 'Ponieważ pochodzi od partnera, trafia do osobnego koszyka niż wyroby kuźni.') : t('', '');
    return { topic: 'delivery', text: join(base, note) };
  },
  returns: () => ({
    topic: 'returns',
    text: t(
      'You have 14 days from delivery to return an unused piece. Start the return from the order in your account; the refund goes back the way you paid. Engraved pieces can be returned only if they are faulty.',
      'Na zwrot nieużywanego przedmiotu jest 14 dni od dostawy. Zwrot zaczyna się z poziomu zamówienia na koncie; pieniądze wracają tą samą drogą, którą przyszła płatność. Przedmioty z grawerem przyjmujemy z powrotem tylko w razie wady.',
    ),
  }),
  sharpen: (f) => {
    if (!isBlade(f)) return null;
    const hard = specAt(f, /hardness/i);
    const angle = f.shape === 'axe' ? 25 : 15;
    return {
      topic: 'sharpen',
      text: t(
        `On a whetstone: 1000 grit to set the edge, then 6000 to polish, at about ${angle} degrees. Or send it to us: the sharpening service puts a new edge on it and posts it back.`,
        `Na kamieniu: gradacja 1000 do wyprowadzenia krawędzi, potem 6000 do polerowania, pod kątem około ${angle} stopni. Można też odesłać go do nas: usługa ostrzenia wyprowadzi nowe ostrze i odeśle przesyłkę.`,
      ),
      evidence: hard >= 0 ? specEvidence(f, hard) : undefined,
    };
  },
};

const STOP = new Set(['this', 'that', 'with', 'does', 'will', 'have', 'what', 'when', 'from', 'your', 'czy', 'jest', 'mogę', 'można', 'jaki', 'jaka', 'jakie', 'tego', 'przy', 'dla', 'about', 'there', 'they', 'them', 'into', 'should']);

export function answer(family: Family, question: string): Answer {
  const q = question.toLowerCase();
  const topic = detectTopic(q);
  const ruled = topic ? handlers[topic](family, q) : null;
  if (ruled) return ruled;
  const terms = q.split(/[^\p{L}\d]+/u).filter((w) => w.length > 3 && !STOP.has(w));
  const top = retrieve(terms, passagesOf(family), 1)[0];
  if (top && top.score >= 0.4) {
    const p = top.passage;
    const cite: Cite | undefined = p.kind === 'spec' || p.kind === 'care' || p.kind === 'review' ? { kind: p.kind, index: p.index } : undefined;
    return { topic: 'retrieved', text: t('This is the closest thing in the product data.', 'Najbliższe temu pytaniu jest to, co mówią dane produktu.'), evidence: { cite, source: p.source, passage: p.text } };
  }
  return {
    topic: 'unknown',
    text: t('I do not know that from the product data. The forge answers questions like this in person.', 'Tego nie wiem z danych produktu. Na takie pytania kuźnia odpowiada osobiście.'),
    contact: true,
  };
}

export function suggestions(family: Family): Text[] {
  const care = family.care.en;
  const list: [boolean, Text][] = [
    [specAt(family, /dishwasher/i) >= 0 || /dishwasher/i.test(care), t('Can it go in the dishwasher?', 'Czy można myć w zmywarce?')],
    [family.category === 'pans', t('Does it work on induction?', 'Czy działa na indukcji?')],
    [isCarbon(family) || /rust/i.test(care), t('Will it rust?', 'Czy będzie rdzewieć?')],
    [specAt(family, /hardness/i) >= 0, t('How long does the edge last?', 'Jak długo trzyma ostrość?')],
    [specAt(family, /weight/i) >= 0, t('How heavy is it?', 'Ile waży?')],
    [family.engravable, t('Can I have it engraved?', 'Czy można dodać grawer?')],
    [true, t('How do I look after it?', 'Jak o to dbać?')],
    [true, t('When will it arrive?', 'Kiedy dotrze przesyłka?')],
  ];
  return list.filter(([ok]) => ok).map(([, q]) => q).slice(0, 4);
}

export interface ReviewPoint {
  theme: ReviewTheme;
  label: Text;
  count: number;
  quotes: { index: number; author: string; text: Text }[];
}

const themeRules: [ReviewTheme, RegExp][] = [
  ['edge', /edge|sharp|ostr/i],
  ['patina', /patina|patyn/i],
  ['weight', /heav|light|weigh|balance|cięż|lekk|wyważ/i],
  ['delivery', /arriv|deliver|wrapped|packed|przysz|dostaw|papier/i],
  ['engraving', /engrav|letters|grawer|liter/i],
  ['care', /\boil|care guide|naoliw|olej|instrukc/i],
  ['value', /price|worth|value|cena|warto/i],
  ['finish', /beautiful|finish|crisp|piękn|robota|wykończ/i],
];

const pointLabels: Record<ReviewTheme, [Text, Text]> = {
  edge: [t('Sharp, long-lasting edge', 'Ostre, trwałe ostrze'), t('Edge needs work', 'Ostrze wymaga poprawek')],
  patina: [t('Handsome patina', 'Ładna patyna'), t('Patinas quickly', 'Szybko łapie patynę')],
  weight: [t('Weight and balance', 'Waga i wyważenie'), t('Heavier than expected', 'Cięższy, niż się spodziewano')],
  delivery: [t('Arrives well packed', 'Starannie zapakowany'), t('Delivery trouble', 'Kłopoty z dostawą')],
  engraving: [t('Crisp engraving', 'Wyraźny grawer'), t('Engraving issues', 'Zastrzeżenia do graweru')],
  care: [t('Clear care advice', 'Jasne wskazówki pielęgnacji'), t('Needs regular oiling', 'Wymaga regularnego olejowania')],
  value: [t('Worth the price', 'Wart swojej ceny'), t('Pricey', 'Wysoka cena')],
  finish: [t('Beautiful work', 'Piękne wykonanie'), t('Finish flaws', 'Usterki wykończenia')],
};

const CAVEATS = new Set<ReviewTheme>(['patina', 'weight', 'care']);

export const themesOf = (review: Review): ReviewTheme[] =>
  review.themes ?? themeRules.filter(([, re]) => re.test(`${review.text.en} ${review.text.pl}`)).map(([theme]) => theme);

export function summarizeReviews(family: Family): { total: number; praised: ReviewPoint[]; concerns: ReviewPoint[] } | null {
  if (family.reviews.length < 2) return null;
  const praised = new Map<ReviewTheme, ReviewPoint>();
  const concerns = new Map<ReviewTheme, ReviewPoint>();
  family.reviews.forEach((review, index) => {
    for (const theme of themesOf(review)) {
      const bad = review.rating <= 3 || (review.rating === 4 && CAVEATS.has(theme));
      const bucket = bad ? concerns : praised;
      const point = bucket.get(theme) ?? { theme, label: pointLabels[theme][bad ? 1 : 0], count: 0, quotes: [] };
      point.count += 1;
      point.quotes.push({ index, author: review.author, text: t(sentences(review.text.en)[0] ?? review.text.en, sentences(review.text.pl)[0] ?? review.text.pl) });
      bucket.set(theme, point);
    }
  });
  const top = (m: Map<ReviewTheme, ReviewPoint>, n: number) => [...m.values()].sort((a, b) => b.count - a.count).slice(0, n);
  return { total: family.reviews.length, praised: top(praised, 4), concerns: top(concerns, 3) };
}

export type CriterionId = 'small' | 'light' | 'care' | 'value' | 'rated' | 'edge';

export const criteria: { id: CriterionId; label: Text; pattern: RegExp }[] = [
  { id: 'small', label: t('Small kitchen', 'Mała kuchnia'), pattern: /small|compact|tiny|short|mał|ciasn|kompakt|krótk/ },
  { id: 'light', label: t('Lightest', 'Najlżejszy'), pattern: /light|weigh|lekk|lżej|waga|waży/ },
  { id: 'care', label: t('Easiest care', 'Najłatwiejsza pielęgnacja'), pattern: /care|mainten|easy|clean|pielęgn|łatw|czyszcz/ },
  { id: 'edge', label: t('Holds an edge longest', 'Najdłużej trzyma ostrość'), pattern: /edge|sharp|hrc|hard|ostr|tward/ },
  { id: 'value', label: t('Best value', 'Najlepsza cena do jakości'), pattern: /value|cheap|price|budget|afford|opłac|cen|tani|budżet/ },
  { id: 'rated', label: t('Best rated', 'Najwyżej oceniany'), pattern: /rated|rating|review|best|top|opini|ocen|najlep/ },
];

export const detectCriterion = (text: string): CriterionId | null => criteria.find((c) => c.pattern.test(text.toLowerCase()))?.id ?? null;

export interface CompareRow {
  label: Text;
  cells: (Text | null)[];
  winner: number;
}

export interface CompareResult {
  criterion: CriterionId;
  rows: CompareRow[];
  verdict: Text;
  sources: { family: Text; source: Text; passage: Text }[];
}

const UNITS: Record<string, number> = { mm: 1, cm: 10, kg: 1000, g: 1, hrc: 1 };
function measure(value: string): number | null {
  const m = /(\d+(?:[.,]\d+)?)\s*(mm|cm|kg|g|hrc)\b/i.exec(value);
  return m ? parseFloat(m[1]!.replace(',', '.')) * UNITS[m[2]!.toLowerCase()]! : null;
}

const pickBest = (values: (number | null)[], lower: boolean) =>
  values.reduce<number>((best, v, i) => (v === null ? best : best < 0 || (lower ? v < values[best]! : v > values[best]!) ? i : best), -1);

function specRow(families: Family[], re: RegExp, label: Text, lower?: boolean): { row: CompareRow; idx: number[] } {
  const idx = families.map((f) => specAt(f, re));
  const cells = families.map((f, i) => (idx[i]! >= 0 ? f.specs[idx[i]!]!.value : null));
  const winner = lower === undefined ? -1 : pickBest(cells.map((c) => (c ? measure(c.en) : null)), lower);
  return { row: { label, cells, winner }, idx };
}

const steps = (n: number): Text => t(`${n} ${n === 1 ? 'step' : 'steps'}`, `${n} ${n === 1 ? 'krok' : n % 10 >= 2 && n % 10 <= 4 && (n % 100 < 12 || n % 100 > 14) ? 'kroki' : 'kroków'}`);

export function compareOn(families: Family[], id: CriterionId): CompareResult {
  const label = criteria.find((c) => c.id === id)!.label;
  let rows: CompareRow[] = [];
  let sources: CompareResult['sources'] = [];
  const fromSpecs = (idx: number[]) =>
    families.flatMap((f, i) => (idx[i]! >= 0 ? [{ family: f.name, ...(({ source, passage }) => ({ source, passage }))(specEvidence(f, idx[i]!)) }] : []));
  if (id === 'small' || id === 'light' || id === 'edge') {
    const primary =
      id === 'small' ? specRow(families, /^length|diameter|^size|height/i, t('Size', 'Rozmiar'), true)
      : id === 'light' ? specRow(families, /weight/i, t('Weight', 'Waga'), true)
      : specRow(families, /hardness/i, t('Hardness', 'Twardość'), false);
    const second = id === 'edge' ? specRow(families, /^steel|material/i, t('Steel', 'Stal')) : specRow(families, id === 'small' ? /weight/i : /^length|diameter/i, id === 'small' ? t('Weight', 'Waga') : t('Size', 'Rozmiar'));
    rows = [primary.row, second.row];
    sources = fromSpecs(primary.idx);
  } else if (id === 'care') {
    const counts = families.map((f) => sentences(f.care.en).length);
    rows = [
      { label: t('Care routine', 'Pielęgnacja'), cells: counts.map(steps), winner: pickBest(counts, true) },
      specRow(families, /dishwasher/i, t('Dishwasher', 'Zmywarka')).row,
    ];
    sources = families.map((f) => ({ family: f.name, ...(({ source, passage }) => ({ source, passage }))(careEvidence(f)!) }));
  } else {
    const ratings = families.map((f) => f.rating);
    const prices = families.map(minPriceOf);
    const ratingRow: CompareRow = { label: t('Rating', 'Ocena'), cells: ratings.map((r) => t(`${r.toFixed(1)} / 5`, `${r.toFixed(1).replace('.', ',')} / 5`)), winner: id === 'rated' ? pickBest(ratings, false) : -1 };
    const countRow: CompareRow = { label: t('Reviews', 'Opinie'), cells: families.map((f) => t(String(f.review_count), String(f.review_count))), winner: -1 };
    const priceRow: CompareRow = { label: t('Price from', 'Cena od'), cells: prices.map(zl), winner: -1 };
    if (id === 'value') {
      const per = ratings.map((r, i) => r / (prices[i]! / 10000));
      rows = [{ label: t('Rating per 100 zł', 'Ocena na 100 zł'), cells: per.map((v) => t(v.toFixed(2), v.toFixed(2).replace('.', ','))), winner: pickBest(per, false) }, priceRow, ratingRow];
    } else rows = [ratingRow, countRow, priceRow];
    sources = families.map((f, i) => ({
      family: f.name,
      source: t('Ratings and catalogue price', 'Oceny i cena katalogowa'),
      passage: t(`${f.rating}/5 from ${f.review_count} reviews, from ${zl(prices[i]!).en}`, `${f.rating}/5 z ${f.review_count} opinii, od ${zl(prices[i]!).pl}`),
    }));
  }
  const main = rows[0]!;
  const w = main.winner;
  const verdict =
    w >= 0
      ? t(`On “${label.en.toLowerCase()}”, ${families[w]!.name.en} comes out ahead: ${main.label.en.toLowerCase()} ${main.cells[w]!.en}.`, `Pod względem „${label.pl.toLowerCase()}” najlepiej wypada ${families[w]!.name.pl}: ${main.label.pl.toLowerCase()} ${main.cells[w]!.pl}.`)
      : t(`None of these lists ${main.label.en.toLowerCase()} in its data, so I cannot pick one on this.`, `Żaden z tych produktów nie podaje w danych tej wartości (${main.label.pl.toLowerCase()}), więc nie wskażę zwycięzcy.`);
  return { criterion: id, rows, verdict, sources };
}
