import type { Family, Variant } from '../../api/contract/catalog';

export type LineCheck =
  | { kind: 'ok' }
  | { kind: 'short'; available: number }
  | { kind: 'sold_out' }
  | { kind: 'unknown'; code: string; suggestion?: string }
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

function suggest(code: string, all: { family: Family; variant: Variant }[]): string | undefined {
  const prefixed = all.find((x) => x.variant.product_id.startsWith(`${code}-`) && x.variant.stock > 0) ?? all.find((x) => x.variant.product_id.startsWith(`${code}-`));
  if (prefixed) return prefixed.variant.product_id;
  let best: { id: string; d: number } | undefined;
  for (const x of all) {
    const d = distance(code, x.variant.product_id);
    if (!best || d < best.d) best = { id: x.variant.product_id, d };
  }
  return best && best.d <= 3 ? best.id : undefined;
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
    const tokens = raw
      .replace(/["']/g, ' ')
      .split(/[\s,;|]+/)
      .filter(Boolean);
    if (tokens.length === 0) return;
    if (out.length === 0 && HEADERS.has(tokens[0]!.toLowerCase())) return;
    const codeToken = tokens.find((tk) => !/^\d+$/.test(tk));
    const qtyToken = tokens.find((tk) => tk !== codeToken);
    const sku = (codeToken ?? tokens[0]!).toLowerCase();
    const found = byId.get(sku);
    const base = { index, sku, quantity: 0, family: found?.family, variant: found?.variant, inCart: inCart(sku) };
    if (!codeToken || !found) {
      out.push({ ...base, check: { kind: 'unknown', code: codeToken ?? raw.trim(), suggestion: codeToken ? suggest(sku, all) : undefined } });
      return;
    }
    if (qtyToken === undefined) {
      out.push({ ...base, check: { kind: 'no_qty' } });
      return;
    }
    const quantity = /^\d+$/.test(qtyToken) ? Number(qtyToken) : NaN;
    if (!Number.isInteger(quantity) || quantity < 1 || quantity > 999) {
      out.push({ ...base, check: { kind: 'bad_qty', raw: qtyToken } });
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
  const typo = good ? good.product_id.slice(0, -2) + good.product_id.slice(-1) : 'chef-21O';
  const errors = [
    'SKU;Qty',
    good ? `${good.product_id};2` : '',
    `${typo};1`,
    soldOut ? `${soldOut.product_id};2` : '',
    short ? `${short.product_id};${short.stock + 4}` : '',
    'pan-crepe',
    `hook-rail-40;${lang === 'pl' ? 'dwa' : 'two'}`,
    good ? `${good.product_id};1` : '',
    partner ? `${partner.product_id};2` : '',
    'dragon-blade 3',
  ].filter(Boolean);
  return { clean: ['SKU\tQty', ...clean].join('\n'), errors: errors.join('\n') };
}
