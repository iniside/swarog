import { afterEach, describe, expect, it, vi } from 'vitest';
import { checkList, lookUpCodes, MAX_LIST_LINES, quoteLines, readList, wantedLines, withoutAdded } from '../src/live/bulkList';
import type { Choices, LineState } from '../src/live/bulkList';
import { addMany, CART_KEY, codeOf, MAX_LINES, MAX_QUANTITY, parseCart, useCart } from '../src/live/cart';
import type { CartLine } from '../src/live/cart';
import type { CodeMatch, CodeProduct } from '../src/live/catalog';
import { json, refuse } from './live-fixtures';

afterEach(() => {
  vi.unstubAllGlobals();
  localStorage.clear();
  useCart.setState({ lines: [], code: undefined });
});

const product = (code: string, extra: Partial<CodeProduct> = {}): CodeProduct => ({
  productId: `id-${code}`,
  source: 'erp',
  code,
  familyId: `f-${code}`,
  name: `Name ${code}`,
  names: {},
  title: `Name ${code}`,
  titles: {},
  axes: [],
  price: 1000,
  currency: 'PLN',
  available: 10,
  vatRateBp: 2300,
  ...extra,
});
const held = (id: string, extra: Partial<CartLine> = {}): CartLine => ({ productId: id, familyId: 'f', name: id, names: {}, axes: [], price: 1000, currency: 'PLN', source: 'erp', quantity: 1, ...extra });

/** Every code of the list is known to the shop when `products` has it, and to nobody otherwise. */
function check(text: string, products: CodeProduct[], { cart = [], choices, more = false }: { cart?: CartLine[]; choices?: Choices; more?: boolean } = {}) {
  const { lines } = readList(text);
  const matches = new Map<string, CodeMatch>(lines.map(({ code }) => [codeOf(code), { products: products.filter((p) => codeOf(p.code) === codeOf(code)), more }]));
  return checkList(lines, matches, cart, choices);
}
const states = (...args: Parameters<typeof check>) => check(...args).map(({ state }) => state);
const kinds = (found: LineState[]) => found.map(({ kind }) => kind);

describe('reading the text', () => {
  const read = (row: string) => {
    const { code, typed, quantity } = readList(row).lines[0]!;
    return [code, typed, quantity];
  };

  it.each([
    ['AB-1\t2', 'AB-1', '2', 2],
    ['AB 1, X ; 2', 'AB 1, X', '2', 2],
    ['AB-1|2', 'AB-1', '2', 2],
    ['AB 1 2;', 'AB 1 2', '', undefined],
    ['AB-1;20;5', 'AB-1', '20; 5', undefined],
    ['AB-1\t20\t5', 'AB-1', '20; 5', undefined],
    ['AB-1|2|| ', 'AB-1', '2', 2],
    ['AB-1;;2', 'AB-1', '; 2', undefined],
    ['AB-1\t\t"2"', 'AB-1', '; 2', undefined],
    ['"AB 1"\t"2"', 'AB 1', '2', 2],
    ['"AB;1" ; 2', 'AB;1', '2', 2],
    ['"3"" AB";2', '3" AB', '2', 2],
    ['AB 3";2', 'AB 3"', '2', 2],
    ['AB-1\xa02', 'AB-1', '2', 2],
    ['\xa0AB-1\xa0;\xa02\xa0', 'AB-1', '2', 2],
    ['AB-1;1\xa0000', 'AB-1', '1\xa0000', undefined],
    ['NOZ 1 200', 'NOZ 1', '200', 200],
    [';2', '', '2', 2],
    ['  AB-1   2 ', 'AB-1', '2', 2],
    ['AB-1, 2', 'AB-1', '2', 2],
    ['AB-1 , 2', 'AB-1', '2', 2],
    ['AB-1 ,2', 'AB-1', '2', 2],
    ['AB,1 X 2', 'AB,1 X', '2', 2],
    ['AB-1,2', 'AB-1,2', '', undefined],
    ['5901234123457 012', '5901234123457', '012', 12],
    ['5901234123457', '5901234123457', '', undefined],
    ['2 AB-1', '2', 'AB-1', undefined],
    ['AB-1 0', 'AB-1', '0', undefined],
    ['AB-1 -2', 'AB-1', '-2', undefined],
    ['AB-1;1,5', 'AB-1', '1,5', undefined],
    ['AB-1 99999999999999999999', 'AB-1', '99999999999999999999', undefined],
  ])('splits %j', (row, code, typed, quantity) => {
    expect(read(row)).toEqual([code, typed, quantity]);
  });

  it('skips blank lines and keeps the place of the others', () => {
    expect(readList('\r\nA 1\r\n\t\t\r\n;;\nB 2\n').lines.map(({ at, code }) => [at, code])).toEqual([[1, 'A'], [4, 'B']]);
    expect(readList(' \n')).toEqual({ lines: [], over: 0 });
  });

  it('skips headings on the first line alone, and never a line with a number', () => {
    for (const heading of ['SKU;Qty', '"SKU";"Qty"', 'Kod produktu\tIlość (szt.)', 'code quantity', 'Indeks']) {
      const list = readList(`\n${heading}\nA 1`);
      expect(list.heading).toBe(heading);
      expect(list.lines.map(({ at, code }) => [at, code])).toEqual([[2, 'A']]);
    }
    expect(readList('code 2').lines).toHaveLength(1);
    expect(readList('---').lines).toHaveLength(1);
    expect(readList('A 1\nSKU;Qty').lines).toHaveLength(2);
  });

  it('reads 500 lines and counts the rest', () => {
    const rows = Array.from({ length: MAX_LIST_LINES + 3 }, (_, n) => `P${n} 1`).join('\n');
    const list = readList(`SKU;Qty\n${rows}`);
    expect(list.lines).toHaveLength(MAX_LIST_LINES);
    expect(list.lines.at(-1)!.code).toBe('P499');
    expect(list.over).toBe(3);
  });
});

describe('looking the codes up', () => {
  const answered = (code: string) => ({ product_id: `id-${code}`, source: 'erp', code, family_id: 'f', name: 'Knife', title: 'Knife 20', axes: [{ axis: 'size', value: '20', axis_label: { pl: 'Rozmiar' } }], price: 1234, currency: 'PLN', available: 3 });

  function serve(answer: (codes: string[], call: number) => Response | Promise<Response>) {
    const asked: string[][] = [];
    vi.stubGlobal('fetch', async (url: string, init: RequestInit) => {
      if (url === 'config.json') return json({ api_key: 'browser-key' });
      expect([url, init.method]).toEqual(['/store/products/by-code', 'POST']);
      const { codes } = JSON.parse(init.body as string) as { codes: string[] };
      asked.push(codes);
      return answer(codes, asked.length);
    });
    return asked;
  }
  const all = (codes: string[]) => json(codes.map((code) => ({ products: [answered(code)] })));

  it('asks for parts of 50 one after another, each code once', async () => {
    let open = 0;
    const asked = serve(async (codes) => {
      open += 1;
      expect(open).toBe(1);
      await new Promise((done) => setTimeout(done, 1));
      open -= 1;
      return all(codes);
    });
    const codes = Array.from({ length: 120 }, (_, n) => `p${n}`);
    const found = await lookUpCodes([...codes, 'P0', ' p1 ']);
    expect(asked.map((part) => part.length)).toEqual([50, 50, 20]);
    if (found.kind !== 'found') throw new Error(found.kind);
    expect(found.matches.size).toBe(120);
    expect(found.matches.get('P119')!.products[0]!.productId).toBe('id-P119');
  });

  it('reads what is told and what is left out', async () => {
    serve(() => json([{ products: [{ ...answered('A'), names: { pl: 'Nóż' }, vat_rate_bp: 0 }, answered('a')], more: true }, { products: [] }]));
    const found = await lookUpCodes(['a', 'b']);
    if (found.kind !== 'found') throw new Error(found.kind);
    expect(found.matches.get('A')).toMatchObject({
      more: true,
      products: [
        { productId: 'id-A', source: 'erp', code: 'A', familyId: 'f', name: 'Knife', names: { pl: 'Nóż' }, title: 'Knife 20', axes: [{ axis: 'size', value: '20', axisLabel: { pl: 'Rozmiar' }, valueLabel: {} }], price: 1234, currency: 'PLN', available: 3, vatRateBp: 0 },
        { names: {}, vatRateBp: undefined },
      ],
    });
    expect(found.matches.get('B')).toEqual({ products: [], more: false });
  });

  it('answers an empty and an over-long code without asking', async () => {
    const asked = serve(all);
    const found = await lookUpCodes(['', 'x'.repeat(129), 'ż'.repeat(65), 'y'.repeat(128)]);
    expect(asked).toEqual([['Y'.repeat(128)]]);
    if (found.kind !== 'found') throw new Error(found.kind);
    expect(found.matches.get('')).toEqual({ products: [], more: false });
    expect(found.matches.get('X'.repeat(129))).toEqual({ products: [], more: false });
  });

  it('tells an older shop from one that fails', async () => {
    for (const status of [404, 403]) {
      serve(() => refuse(status));
      expect(await lookUpCodes(['a'])).toEqual({ kind: 'unsupported' });
    }
    serve((codes, call) => (call === 1 ? all(codes) : refuse(503)));
    await expect(lookUpCodes(Array.from({ length: 51 }, (_, n) => `p${n}`))).rejects.toMatchObject({ status: 503 });
    for (const body of [{}, [], [{ products: [{ ...answered('A'), price: 1.5 }] }]]) {
      serve(() => json(body));
      await expect(lookUpCodes(['a'])).rejects.toMatchObject({ kind: 'Unavailable' });
    }
  });

  it('stops between the parts once the list is no longer wanted', async () => {
    let wanted = true;
    const asked = serve((codes) => {
      wanted = false;
      return all(codes);
    });
    expect(await lookUpCodes(Array.from({ length: 51 }, (_, n) => `p${n}`), () => wanted)).toEqual({ kind: 'stopped' });
    expect(asked).toHaveLength(1);
    wanted = true;
    expect(await lookUpCodes(['a'], () => wanted)).toEqual({ kind: 'stopped' });
    serve(() => {
      wanted = false;
      return refuse(503);
    });
    wanted = true;
    expect(await lookUpCodes(['a'], () => wanted)).toEqual({ kind: 'stopped' });
  });
});

describe('the state of a line', () => {
  it('tells an unread, an unknown and a wrongly written line', () => {
    expect(checkList(readList('A 1').lines, new Map(), [])[0]!.state).toEqual({ kind: 'asking' });
    expect(states('X 1\n2 A\nA\nA two\na 2', [product('A')])).toEqual([
      { kind: 'unknown' },
      { kind: 'unknown' },
      { kind: 'noQuantity' },
      { kind: 'wrongQuantity', typed: 'two' },
      { kind: 'ready', product: product('A'), quantity: 2 },
    ]);
  });

  it('counts the pieces in the cart against the stock', () => {
    const a = product('A', { available: 5 });
    const cart = [held('id-A', { quantity: 3 })];
    expect(kinds(states('A 2', [a], { cart }))).toEqual(['ready']);
    expect(states('A 3', [a], { cart })).toEqual([{ kind: 'short', product: a, quantity: 3, left: 2, held: 3 }]);
    expect(states('A 3', [a], { cart: [held('id-A', { quantity: 7 })] })).toEqual([{ kind: 'short', product: a, quantity: 3, left: 0, held: 7 }]);
    const none = product('A', { available: 0 });
    expect(states('A 1', [none])).toEqual([{ kind: 'soldOut', product: none }]);
  });

  it('adds a repeated product to its first good line, and tells the sum there', () => {
    const a = product('A', { available: 5 });
    expect(states('A x\nA 2\na 3', [a])).toEqual([{ kind: 'wrongQuantity', typed: 'x' }, { kind: 'ready', product: a, quantity: 5 }, { kind: 'merged', product: a, into: 1 }]);
    expect(states('A 2\nA 4', [a])).toEqual([{ kind: 'short', product: a, quantity: 6, left: 5, held: 0 }, { kind: 'merged', product: a, into: 0 }]);
  });

  it('asks which product a code of several means', () => {
    const upper = product('AB');
    const lower = product('ab', { source: 'odoo' });
    const both = [upper, lower];
    expect(states('ab 1', both, { more: true })).toEqual([{ kind: 'choice', products: both, more: true }]);
    expect(states('ab 1\nAB 2', both, { choices: { AB: 'id-ab' } })).toEqual([{ kind: 'ready', product: lower, quantity: 3 }, { kind: 'merged', product: lower, into: 0 }]);
    expect(kinds(states('ab 1', both, { choices: { AB: 'id-gone' } }))).toEqual(['choice']);
  });

  it('leaves a product without a VAT rate out of what is quoted and added', () => {
    const b = product('B', { vatRateBp: undefined, source: 'odoo' });
    const checked = check('B 1\nA 2\nC 1', [product('A'), b, product('C', { vatRateBp: 0 })]);
    expect(checked.map(({ state }) => state.kind)).toEqual(['noVat', 'ready', 'ready']);
    expect(quoteLines(checked)).toEqual([{ product_id: 'id-A', quantity: 2, price: 1000 }, { product_id: 'id-C', quantity: 1, price: 1000 }]);
    expect(wantedLines(checked).map(({ item }) => item.productId)).toEqual(['id-A', 'id-C']);
  });

  it('keeps to the source and the currency of the cart, else of the first ready line', () => {
    const a = product('A');
    const odoo = product('O', { source: 'odoo' });
    const euro = product('E', { currency: 'EUR' });
    // A line that is not ready decides nothing for those after it.
    expect(kinds(states('O 99\nA 1\nE 1', [a, odoo, euro]))).toEqual(['short', 'ready', 'apart']);
    expect(states('A 1\nO 1\nE 1', [a, odoo, euro]).slice(1)).toEqual([
      { kind: 'apart', product: odoo, by: 'source', from: 'list' },
      { kind: 'apart', product: euro, by: 'currency', from: 'list', held: 'PLN' },
    ]);
    expect(states('A 1\nE 1', [a, euro], { cart: [held('z', { currency: 'EUR' })] })).toEqual([
      { kind: 'apart', product: a, by: 'currency', from: 'cart', held: 'EUR' },
      { kind: 'ready', product: euro, quantity: 1 },
    ]);
    expect(states('A 1', [a], { cart: [held('z', { source: 'odoo' })] })).toEqual([{ kind: 'apart', product: a, by: 'source', from: 'cart' }]);
  });

  it('keeps to the lines and the pieces the cart takes', () => {
    const many = product('M', { available: 5000 });
    expect(states('M 1000', [many])).toMatchObject([{ kind: 'ready' }]);
    expect(states('M 1000', [many], { cart: [held('id-M', { quantity: 4 })] })).toEqual([{ kind: 'tooMany', product: many, quantity: 1000, most: MAX_QUANTITY, left: 996, held: 4 }]);

    const cart = Array.from({ length: MAX_LINES - 1 }, (_, n) => held(`p${n}`));
    const [a, b] = [product('A'), product('B')];
    const p0 = product('P', { productId: 'p0' });
    const sold = product('S', { available: 0 });
    expect(states('S 1\nA 1\nB 1\nP 1', [a, b, p0, sold], { cart })).toEqual([
      { kind: 'soldOut', product: sold },
      { kind: 'ready', product: a, quantity: 1 },
      { kind: 'noLine', product: b, most: MAX_LINES, held: MAX_LINES - 1 },
      { kind: 'ready', product: p0, quantity: 1 },
    ]);
  });
});

describe('adding the ready lines', () => {
  const text = 'SKU;Qty\nA;2\nX;1\nB;1\nA;1';

  it('puts them in with one write and leaves the other lines in the text', () => {
    const checked = check(text, [product('A', { name: 'Knife', title: 'Knife 20' }), product('B')]);
    const writes = vi.fn();
    const stop = useCart.subscribe(writes);
    const { added, refused } = addMany(wantedLines(checked));
    stop();
    expect([added, refused]).toEqual([['id-A', 'id-B'], []]);
    expect(writes).toHaveBeenCalledTimes(1);
    expect(parseCart(localStorage.getItem(CART_KEY))).toMatchObject([
      { productId: 'id-A', familyId: 'f-A', name: 'Knife', variant: 'Knife 20', source: 'erp', currency: 'PLN', price: 1000, quantity: 3 },
      { productId: 'id-B', quantity: 1 },
    ]);
    expect(parseCart(localStorage.getItem(CART_KEY))[1]!.variant).toBeUndefined();
    expect(withoutAdded(text, checked, added)).toBe('SKU;Qty\nX;1');
    expect(withoutAdded(text, checked, ['id-B'])).toBe('SKU;Qty\nA;2\nX;1\nA;1');
    const good = 'SKU;Qty\r\nB;1\r\n';
    expect(withoutAdded(good, check(good, [product('B')]), ['id-B'])).toBe('');
  });

  it('refuses whole what the cart, changed since, no longer takes', () => {
    const wanted = wantedLines(check('A 8\nB 1\nM 999', [product('A'), product('B'), product('M', { available: 5000 })]));
    useCart.setState({ lines: [held('id-A', { quantity: 5, image: 'a.jpg' }), held('id-B', { image: 'b.jpg' }), held('id-M', { quantity: 2 })] });
    expect(addMany(wanted)).toEqual({
      added: ['id-B'],
      refused: [
        { productId: 'id-A', unfit: { kind: 'stock', left: 5, held: 5 } },
        { productId: 'id-M', unfit: { kind: 'pieces', left: 998, held: 2 } },
      ],
    });
    // The lookup tells no picture, so the line keeps the one it has.
    expect(useCart.getState().lines.map(({ quantity, image }) => [quantity, image])).toEqual([[5, 'a.jpg'], [2, 'b.jpg'], [2, undefined]]);
    useCart.setState({ lines: [held('z', { currency: 'EUR' })] });
    expect(addMany(wanted).refused.map(({ unfit }) => unfit)).toEqual(Array(3).fill({ kind: 'currency', held: 'EUR' }));
    expect(useCart.getState().lines).toHaveLength(1);
  });
});
