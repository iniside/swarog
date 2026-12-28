import { afterEach, describe, expect, it, vi } from 'vitest';
import { placed, summary } from '../src/live/cards';
import { getFamily, listPage, PAGE_LIMIT, toCard, toFamily } from '../src/live/catalog';
import { axesOf, fromPrices, localized, preferred } from '../src/live/family';
import { amountText, cleanQuery, parseAmount, readQuestion, requestOf, writeQuestion } from '../src/live/question';
import { card, facets, family, json, serve, refuse } from './live-fixtures';
import type { Spec } from './live-fixtures';

afterEach(() => vi.unstubAllGlobals());

const none = { items: [], next_cursor: '' };

describe('the live catalogue', () => {
  it('reads a card and a family with their absent fields', () => {
    expect(toCard(card('f', [{ id: 'a', price: 1299, currency: 'HUF', available: 0 }]))).toEqual({
      id: 'f',
      source: 'fake',
      name: 'Name f',
      names: {},
      tagline: {},
      badge: {},
      category: {},
      variants: [{ id: 'a', titles: {}, axes: [], price: 1299, currency: 'HUF', available: 0, vatRateBp: undefined }],
    });
    const full = toFamily(family('f', [{ id: 'a', vat: 2300, texts: { description: { pl: 'Opis' } } }], { category: { reference: 'k', name: { pl: 'Noże' } } }));
    expect(full.category).toEqual({ pl: 'Noże' });
    expect(full.variants[0]).toMatchObject({ id: 'a', title: 'Title a', vatRateBp: 2300, localDescription: { pl: 'Opis' } });
    expect(toFamily(family('f', [])).variants).toEqual([]);
  });

  it('refuses an answer that is not a catalogue', () => {
    for (const bad of [null, {}, card('f', []), card('f', [{ id: 'a', price: 1.5 }]), card('f', [{ id: 'a', currency: 'zł' }])]) expect(() => toCard(bad)).toThrow('not a catalogue');
    for (const bad of [null, { id: 'f', name: 'n' }, family('f', [{ id: '' }])]) expect(() => toFamily(bad)).toThrow('not a catalogue');
  });

  it('asks for facets with the first page only, with the key and no bearer', async () => {
    const calls = serve({ page: (cursor) => json(cursor === '' ? { items: [card('a')], next_cursor: 'p2', facets: facets() } : { items: [card('b')], next_cursor: '' }) });
    const first = await listPage(requestOf(readQuestion(new URLSearchParams('stock=1&sort=price_asc'))), '');
    expect(first).toMatchObject({ cursor: 'p2', facets: { total: 1, inStock: 1 } });
    await listPage({}, first.cursor);
    expect(calls[1]!.init.body).toBe(JSON.stringify({ cursor: '', limit: PAGE_LIMIT, filter: { in_stock: true }, sort: 'price_asc', facets: true }));
    expect(calls[3]!.init.body).toBe(JSON.stringify({ cursor: 'p2', limit: PAGE_LIMIT }));
    expect(calls[3]!.init).toMatchObject({ method: 'POST', credentials: 'omit' });
    expect(calls[3]!.init.headers).toEqual({ 'Content-Type': 'application/json', 'X-Api-Key': 'browser-key' });
  });

  it('reads one family by id, and an unknown id is NotFound', async () => {
    const calls = serve({ families: { 'a%2Fb': () => json(family('a/b')) } });
    expect((await getFamily('a/b')).id).toBe('a/b');
    expect(calls[1]!.init.headers).toEqual({ 'X-Api-Key': 'browser-key' });
    await expect(getFamily('nope')).rejects.toMatchObject({ kind: 'NotFound' });
  });

  it.each([
    [401, 'Unavailable'],
    [403, 'Unavailable'],
    [429, 'Unavailable'],
    [503, 'Unavailable'],
    [400, 'Invalid'],
    [404, 'NotFound'],
  ])('maps status %i to %s', async (status, kind) => {
    serve({ page: () => refuse(status) });
    await expect(listPage({}, '')).rejects.toMatchObject({ kind });
  });

  it('is unavailable without a config, a key, a network or JSON', async () => {
    for (const config of [() => json({}, 404), () => json({}), () => json({ api_key: '' }), () => new Response('<html>')]) {
      serve({ page: () => json(none), config });
      await expect(listPage({}, '')).rejects.toMatchObject({ kind: 'Unavailable' });
    }
    serve({ page: () => Promise.reject(new TypeError('offline')) });
    await expect(listPage({}, '')).rejects.toMatchObject({ kind: 'Unavailable' });
  });
});

describe('words and prices', () => {
  it('takes the page language, else the other, else the plain one', () => {
    expect(localized({ pl: 'P', en: 'E' }, 'pl', 'x')).toBe('P');
    expect(localized({ en: 'E' }, 'pl', 'x')).toBe('E');
    expect(localized({ pl: 'P' }, 'en', 'x')).toBe('P');
    expect(localized({}, 'en', 'x')).toBe('x');
  });

  it('is "from" the lowest of one currency only when its prices differ, and never compares two', () => {
    const variants = (specs: Spec[]) => toCard(card('f', specs)).variants;
    expect(fromPrices(variants([{ id: 'a', price: 500 }, { id: 'b', price: 500 }]))).toEqual([{ price: 500, currency: 'EUR', from: false }]);
    expect(fromPrices(variants([{ id: 'a', price: 900 }, { id: 'b', price: 500 }]))).toEqual([{ price: 500, currency: 'EUR', from: true }]);
    expect(fromPrices(variants([{ id: 'a', price: 9000, currency: 'PLN' }, { id: 'b', price: 1, currency: 'HUF' }]))).toEqual([
      { price: 1, currency: 'HUF', from: false },
      { price: 9000, currency: 'PLN', from: false },
    ]);
  });

  it('opens on a variant in stock before a cheaper sold-out one', () => {
    expect(preferred(toCard(card('f', [{ id: 'a', price: 100, available: 0 }, { id: 'b', price: 900 }, { id: 'c', price: 500 }])).variants)!.id).toBe('c');
  });
});

describe('the price on a card', () => {
  const variants = (specs: Spec[], out: string[] = []) => {
    const answer = card('f', specs);
    return toCard({ ...answer, variants: answer.variants.map((v) => (out.includes(v.product_id) ? { ...v, filtered_out: true } : v)) });
  };

  it('counts only the variants that match, and opens on the one that gives the price', () => {
    const family = variants([{ id: 'cheap', price: 100 }, { id: 'b', price: 700 }, { id: 'c', price: 500 }], ['cheap']);
    expect(placed(family)).toMatchObject({ prices: [{ price: 500, currency: 'EUR', from: true }], target: { id: 'c' } });
  });

  it('counts the sold-out ones only when no matching variant is in stock', () => {
    const family = variants([{ id: 'a', price: 100, available: 0 }, { id: 'b', price: 900 }]);
    expect(placed(family)).toMatchObject({ prices: [{ price: 900, from: false }], target: { id: 'b' } });
    // The variant in stock is filtered out, so the matching sold-out one gives the price.
    expect(placed(variants([{ id: 'a', price: 100, available: 0 }, { id: 'b', price: 900 }], ['b']))).toMatchObject({ prices: [{ price: 100 }], target: { id: 'a' }, stock: 0 });
  });

  it('stands under the first currency the matching variants in stock have', () => {
    const family = variants([{ id: 'a', price: 1, currency: 'EUR', available: 0 }, { id: 'b', price: 900, currency: 'PLN' }, { id: 'c', price: 800, currency: 'USD' }]);
    expect(placed(family).prices.map((p) => p.currency)).toEqual(['PLN', 'USD']);
    expect(placed(family).target.id).toBe('b');
  });

  it('cuts a long text between characters', () => {
    const fire = String.fromCodePoint(0x1f525);
    expect(summary(`${'x'.repeat(139)}${fire} and more`)).toBe(`${'x'.repeat(139)}${fire}…`);
    expect(summary('short')).toBe('short');
  });
});

describe('the question in the address', () => {
  const read = (text: string) => readQuestion(new URLSearchParams(text));

  it('comes back from its own address as it was', () => {
    const address = 'q=n%C3%B3%C5%BC+d%C4%85b&cat=odoo%2Fknives&a.size=20&a.wood=oak&cur=PLN&min=10000&max=50050&stock=1&sort=price_desc';
    expect(writeQuestion(read(address)).toString()).toBe(address);
  });

  it('ignores what it cannot read', () => {
    const garbage = 'sort=cheapest&cat=nothing&cat=/x&a.=1&a.wood=&min=5&max=9&cur=zloty&stock=yes&page=7&q=%00';
    expect(writeQuestion(read(garbage)).toString()).toBe('');
    expect(writeQuestion(read('cur=PLN&min=-1&max=1e3')).toString()).toBe('cur=PLN');
    expect(writeQuestion(read('cur=PLN&min=9&max=5')).toString()).toBe('cur=PLN');
    expect(writeQuestion(read(`a.${'x'.repeat(33)}=1&max=99999999999&cur=PLN`)).toString()).toBe('cur=PLN');
  });

  it('cuts a query to the words and bytes the server takes', () => {
    expect(cleanQuery('a b c d e f g h i j k l')).toBe('a b c d e f g h i j');
    expect(new TextEncoder().encode(cleanQuery('ż'.repeat(300))).length).toBe(200);
    expect(cleanQuery('  two\nlines ')).toBe('two lines');
  });

  it('reads an amount with a comma or a dot into exact minor units', () => {
    expect(['1,5', '1.50', ' 1 234,05 ', '0,29', '1234'].map((t) => parseAmount(t, 'PLN'))).toEqual([150, 150, 123405, 29, 123400]);
    expect(['1,005', '1.234,50', '-1', 'abc', '99999999999'].map((t) => parseAmount(t, 'PLN'))).toEqual([null, null, null, null, null]);
    expect([parseAmount('', 'PLN'), parseAmount('12,5', 'JPY'), parseAmount('12', 'JPY'), parseAmount('1,005', 'KWD')]).toEqual([undefined, null, 12, 1005]);
    expect([amountText(123405, 'PLN', ','), amountText(150000, 'PLN', ','), amountText(5, 'PLN', '.'), amountText(12, 'JPY', ',')]).toEqual(['1234,05', '1500', '0.05', '12']);
  });
});

describe('the choices on the axes', () => {
  const variants = toFamily(
    family('f', [
      { id: 'a', axes: { size: '20', wood: 'oak' } },
      { id: 'b', axes: { size: '16', wood: 'oak' }, available: 0 },
      { id: 'c', axes: { size: '16', wood: 'walnut' } },
    ]),
  ).variants;
  const of = (id: string) => axesOf(variants, variants.find((v) => v.id === id), 'en', 'Standard');

  it('tells a sold-out combination from one that does not exist', () => {
    const [size, wood] = of('a');
    expect(size).toMatchObject({ label: 'size en', chosen: '20' });
    expect(size!.choices.map((c) => [c.value, c.state, c.target])).toEqual([['16', 'soldOut', 'b'], ['20', 'available', 'a']]);
    // No walnut in size 20: choosing it leads to the walnut there is.
    expect(wood!.choices.map((c) => [c.value, c.state, c.target])).toEqual([['oak', 'available', 'a'], ['walnut', 'elsewhere', 'c']]);
  });

  it('keeps the other values when it can', () => {
    expect(of('b')[1]!.choices.find((c) => c.value === 'walnut')).toMatchObject({ state: 'available', target: 'c' });
  });

  /** The ids of `specs` that choosing on the axes leads to from each of them. */
  const unreachable = (specs: Spec[]) => {
    const all = toFamily(family('f', specs)).variants;
    return all.flatMap((start) => {
      const seen = new Set([start.id]);
      // A set is walked in insertion order, ids added on the way included.
      for (const id of seen) {
        const chosen = all.find((v) => v.id === id);
        for (const axis of axesOf(all, chosen, 'en', 'Standard')) for (const choice of axis.choices) seen.add(choice.target);
      }
      return all.filter((v) => !seen.has(v.id)).map((v) => `${v.id} from ${start.id}`);
    });
  };
  const three = (id: string, [x, y, z]: number[], available = 2): Spec => ({ id, available, axes: { x: String(x), y: String(y), z: String(z) } });

  it('reaches every variant of a three-axis family by choosing', () => {
    expect(unreachable([three('a', [1, 2, 2]), three('b', [2, 1, 2]), three('c', [2, 2, 1]), three('d', [1, 1, 1])])).toEqual([]);
  });

  it('reaches every variant of generated three-axis families', () => {
    let seed = 1;
    const random = (below: number) => (seed = (seed * 48_271) % 2_147_483_647) % below;
    for (let round = 0; round < 600; round += 1) {
      const values = 2 + (round % 2);
      const combos = new Map<string, number[]>();
      for (let n = 2 + random(9); n > 0; n -= 1) {
        const combo = [random(values), random(values), random(values)];
        combos.set(combo.join(), combo);
      }
      const specs = [...combos.values()].map((combo, i) => three(`v${i}`, combo, random(3)));
      expect(unreachable(specs), JSON.stringify(specs)).toEqual([]);
    }
  });

  it('tells apart two values that would read the same', () => {
    const same = (value: string) => ({ axis: 'size', value, value_label: { en: 'Medium' } });
    const answer = family('f', [{ id: 'a' }, { id: 'b' }, { id: 'c' }]);
    const [a, b] = toFamily({ ...answer, variants: answer.variants.map((v, i) => ({ ...v, axes: [same(['m', 'M', 'm'][i]!)] })) }).variants;
    expect(axesOf([a!, b!], a, 'en', 'Standard')[0]!.choices.map((c) => c.label).sort()).toEqual(['Medium (M)', 'Medium (m)']);
    const standard = toFamily(family('f', [{ id: 'a' }, { id: 'b', axes: { size: 'std' } }])).variants;
    standard[1]!.axes[0]!.valueLabel = { en: 'Standard' };
    expect(axesOf(standard, standard[0], 'en', 'Standard')[0]!.choices.map((c) => c.label)).toEqual(['Standard', 'Standard (std)']);
  });

  it('names a variant that has no value on an axis', () => {
    const uneven = toFamily(family('f', [{ id: 'a', axes: { size: '20' } }, { id: 'b' }])).variants;
    expect(axesOf(uneven, uneven[1], 'pl', 'Standard')[0]!.choices.map((c) => [c.value, c.label, c.target])).toEqual([['', 'Standard', 'b'], ['20', '20 en', 'a']]);
  });
});
