import type { Family, Variant } from '../../api/contract/catalog';

export type LineCheck =
  | { kind: 'ok' }
  | { kind: 'short'; available: number }
  | { kind: 'sold_out' }
  | { kind: 'unknown'; code: string }
  | { kind: 'choice'; options: { family: Family; variant: Variant }[] }
  | { kind: 'no_vat' }
  | { kind: 'too_many'; left: number }
  | { kind: 'no_line' }
  | { kind: 'no_qty' }
  | { kind: 'bad_qty'; raw: string }
  | { kind: 'merged'; into: number };

export interface ParsedLine {
  index: number;
  sku: string;
  quantity: number;
  check: LineCheck;
  family?: Family;
  variant?: Variant;
  inCart: number;
}

const HEADERS = new Set(['sku', 'code', 'kod', 'product', 'produkt', 'product_id', 'indeks', 'index', 'qty', 'ilosc', 'ilość', 'quantity']);

/** Codes the demo keeps for states its own catalogue never reaches, with the families that stand behind them. */
const SPECIAL: Record<string, { families: string[]; check: 'choice' | 'no_vat' | 'too_many' | 'no_line' }> = {
  'kov-100': { families: ['paring-90', 'candle-holder'], check: 'choice' },
  'kov-200': { families: ['bread-240'], check: 'no_vat' },
  'kov-300': { families: ['care-oil'], check: 'too_many' },
  'kov-400': { families: ['fire-poker'], check: 'no_line' },
};
export const MOST_PIECES = 1000;
export const MOST_LINES = 50;

/** The code stands first; with a separator the quantity is the next cell, and a further filled one leaves no quantity to tell. */
function split(raw: string): [code: string, quantity: string] {
  if (/[\t;|]/.test(raw)) {
    const [code = '', ...rest] = raw.split(/[\t;|]/).map((cell) => cell.trim());
    while (rest.at(-1) === '') rest.pop();
    return [code, rest.join('; ')];
  }
  const [, code, quantity] = /^(.*\S)\s+(\S+)$/.exec(raw.trim()) ?? [];
  return code === undefined ? [raw.trim(), ''] : [code.replace(/\s*,$/, ''), quantity!];
}

export function splitLines(text: string): string[] {
  return text.split(/\r?\n/);
}

export function parseList(text: string, families: Family[], inCart: (product_id: string) => number): ParsedLine[] {
  const all = families.flatMap((family) => family.variants.map((variant) => ({ family, variant })));
  const byId = new Map(all.map((x) => [x.variant.product_id, x]));
  const out: ParsedLine[] = [];
  const first = new Map<string, ParsedLine>();
  splitLines(text).forEach((raw, index) => {
    if (!/[^\s;|]/.test(raw)) return;
    const [code, qty] = split(raw.replace(/["']/g, ''));
    if (out.length === 0 && HEADERS.has(code.toLowerCase())) return;
    const sku = code.toLowerCase();
    const special = SPECIAL[sku];
    const fits = (special?.families ?? []).flatMap((id) => all.find((x) => x.family.id === id) ?? []);
    const found = byId.get(sku) ?? (fits.length === 1 ? fits[0] : undefined);
    const base = { index, sku, quantity: 0, family: found?.family, variant: found?.variant, inCart: inCart(sku) };
    if (!found && fits.length === 0) {
      out.push({ ...base, check: { kind: 'unknown', code } });
      return;
    }
    if (qty === '') {
      out.push({ ...base, check: { kind: 'no_qty' } });
      return;
    }
    const quantity = /^\d+$/.test(qty) ? Number(qty) : NaN;
    if (!Number.isSafeInteger(quantity) || quantity < 1) {
      out.push({ ...base, check: { kind: 'bad_qty', raw: qty } });
      return;
    }
    if (special) {
      out.push({ ...base, quantity, check: special.check === 'choice' ? { kind: 'choice', options: fits } : special.check === 'too_many' ? { kind: 'too_many', left: MOST_PIECES } : { kind: special.check } });
      return;
    }
    const earlier = first.get(sku);
    if (earlier) {
      earlier.quantity += quantity;
      out.push({ ...base, quantity, check: { kind: 'merged', into: earlier.index } });
      return;
    }
    const line: ParsedLine = { ...base, quantity, check: { kind: 'ok' } };
    first.set(sku, line);
    out.push(line);
  });
  for (const line of first.values()) {
    const { family, variant } = line;
    if (!family || !variant || family.kind === 'service') continue;
    if (variant.stock === 0) line.check = { kind: 'sold_out' };
    else if (line.quantity + line.inCart > variant.stock) line.check = { kind: 'short', available: Math.max(0, variant.stock - line.inCart) };
  }
  return out;
}

export function replaceLine(text: string, index: number, next: string | null): string {
  const lines = splitLines(text);
  if (next === null) lines.splice(index, 1);
  else lines[index] = next;
  return lines.join('\n');
}

export function lowerLine(text: string, line: ParsedLine, all: ParsedLine[]): string {
  const merged = all.filter((l) => l.check.kind === 'merged' && l.check.into === line.index).map((l) => l.index);
  const lines = splitLines(text);
  const available = line.check.kind === 'short' ? line.check.available : line.quantity;
  lines[line.index] = available > 0 ? `${line.sku} ${available}` : '';
  return lines.filter((_, i) => !merged.includes(i)).join('\n');
}

export function sampleLists(families: Family[], lang: 'en' | 'pl') {
  const own = families.filter((f) => f.source === 'own' && f.kind === 'product');
  const pick = (id: string) => own.find((f) => f.id === id)?.variants.find((v) => v.stock >= 2);
  const clean = ['chef-210', 'santoku-165', 'pan-carbon', 'care-oil', 'hook-rail']
    .map((id, i) => {
      const v = pick(id);
      return v ? `${v.product_id}\t${Math.min(v.stock, [4, 2, 2, 3, 1][i]!)}` : '';
    })
    .filter(Boolean);
  const good = pick('chef-210');
  const soldOut = own.flatMap((f) => f.variants).find((v) => v.stock === 0);
  const short = own.find((f) => f.id === 'pan-carbon')?.variants[0];
  const partner = families.find((f) => f.source === 'partner')?.variants[0];
  const errors = [
    'SKU;Qty',
    good ? `${good.product_id};2` : '',
    soldOut ? `${soldOut.product_id};2` : '',
    short ? `${short.product_id};${short.stock + 4}` : '',
    'pan-crepe',
    `hook-rail-40;${lang === 'pl' ? 'dwa' : 'two'}`,
    good ? `${good.product_id};1` : '',
    partner ? `${partner.product_id};2` : '',
    'dragon-blade 3',
  ].filter(Boolean);
  const more = ['KOV-100;2', 'KOV-200;1', `KOV-300;${MOST_PIECES + 200}`, 'KOV-400;1', good ? `${good.product_id};20;5` : ''].filter(Boolean);
  return { clean: ['SKU\tQty', ...clean].join('\n'), errors: errors.join('\n'), more: more.join('\n') };
}
