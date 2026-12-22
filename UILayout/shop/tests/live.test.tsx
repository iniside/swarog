import { afterEach, describe, expect, it, vi } from 'vitest';
import { getFamily, listFamilies, MAX_PAGES, toCard, toFamily } from '../src/live/catalog';
import { axesOf, fromPrices, localized, preferred } from '../src/live/family';
import { priceSteps, refine, singleCurrency, summary } from '../src/live/refine';
import { card, family, json, serve } from './live-fixtures';
import type { Spec } from './live-fixtures';

afterEach(() => vi.unstubAllGlobals());

const none = { items: [], next_cursor: '' };

describe('the live catalogue', () => {
  it('reads a card and a family with their absent fields', () => {
    expect(toCard(card('f', [{ id: 'a', price: 1299, currency: 'HUF', available: 0 }]))).toEqual({
      id: 'f',
      name: 'Name f',
      names: {},
      tagline: {},
      badge: {},
      category: {},
      variants: [{ id: 'a', axes: [], price: 1299, currency: 'HUF', available: 0, vatRateBp: undefined }],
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

  it('reads pages until next_cursor is empty, with the key and no bearer, each family once', async () => {
    const calls = serve({ page: (cursor) => json(cursor === '' ? { items: [card('a'), card('b')], next_cursor: 'p2' } : { items: [card('b'), card('c')], next_cursor: '' }) });
    expect((await listFamilies()).map((f) => f.id)).toEqual(['a', 'b', 'c']);
    expect(calls.map((c) => c.url)).toEqual(['config.json', '/store/families/list', '/store/families/list']);
    expect(calls[2]!.init).toMatchObject({ method: 'POST', body: '{"cursor":"p2","limit":100}', credentials: 'omit' });
    expect(calls[2]!.init.headers).toEqual({ 'Content-Type': 'application/json', 'X-Api-Key': 'browser-key' });
  });

  it('reads one family by id, and an unknown id is NotFound', async () => {
    const calls = serve({ families: { 'a%2Fb': () => json(family('a/b')) } });
    expect((await getFamily('a/b')).id).toBe('a/b');
    expect(calls[1]!.init.headers).toEqual({ 'X-Api-Key': 'browser-key' });
    await expect(getFamily('nope')).rejects.toMatchObject({ kind: 'NotFound' });
  });

  it('stops on a repeated cursor and at the page cap', async () => {
    serve({ page: () => json({ items: [], next_cursor: 'same' }) });
    await expect(listFamilies()).rejects.toThrow('repeated');
    let page = 0;
    const calls = serve({ page: () => json({ items: [], next_cursor: String((page += 1)) }) });
    await expect(listFamilies()).rejects.toThrow('longer than');
    expect(calls).toHaveLength(MAX_PAGES + 1);
  });

  it.each([
    [401, 'Unavailable'],
    [403, 'Unavailable'],
    [429, 'Unavailable'],
    [503, 'Unavailable'],
    [400, 'Invalid'],
    [404, 'NotFound'],
  ])('maps status %i to %s', async (status, kind) => {
    serve({ page: () => json({}, status) });
    await expect(listFamilies()).rejects.toMatchObject({ kind });
  });

  it('is unavailable without a config, a key, a network or JSON', async () => {
    for (const config of [() => json({}, 404), () => json({}), () => json({ api_key: '' }), () => new Response('<html>')]) {
      serve({ page: () => json(none), config });
      await expect(listFamilies()).rejects.toMatchObject({ kind: 'Unavailable' });
    }
    serve({ page: () => Promise.reject(new TypeError('offline')) });
    await expect(listFamilies()).rejects.toMatchObject({ kind: 'Unavailable' });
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

describe('price, stock and sort over families', () => {
  const families = [
    card('a', [{ id: 'a1', price: 3000 }]),
    card('b', [{ id: 'b1', price: 1000, available: 0 }, { id: 'b2', price: 5000 }]),
    card('c', [{ id: 'c1', price: 2000 }, { id: 'c2', price: 8000 }]),
    card('d', [{ id: 'd1', price: 90000 }]),
  ].map(toCard);
  const ids = (list: { card: { id: string } }[]) => list.map((f) => f.card.id).join('');

  it('wants one variant to satisfy price and stock together', () => {
    // b has a cheap variant that is sold out and a dear one in stock.
    expect(ids(refine(families, { max: 2000, stock: false, sort: 'default' }))).toBe('c');
    expect(ids(refine(families, { max: 2000, stock: true, sort: 'default' }))).toBe('c');
  });

  it('prices a card by its variants in stock, and by all only when everything is sold out', () => {
    expect(refine(families, { stock: false, sort: 'default' })[1]!.prices).toEqual([{ price: 5000, currency: 'EUR', from: false }]);
    const soldOut = [card('e', [{ id: 'e1', price: 700, available: 0 }, { id: 'e2', price: 400, available: 0 }])].map(toCard);
    expect(refine(soldOut, { max: 500, stock: false, sort: 'default' })[0]!.prices).toEqual([{ price: 400, currency: 'EUR', from: true }]);
    expect(refine(soldOut, { stock: true, sort: 'default' })).toEqual([]);
  });

  it('sorts by the price a card shows', () => {
    expect(ids(refine(families, { stock: false, sort: 'price_asc' }))).toBe('cabd');
    expect(ids(refine(families, { stock: true, sort: 'price_asc' }))).toBe('cabd');
    expect(ids(refine(families, { stock: false, sort: 'price_desc' }))).toBe('dbac');
    expect(priceSteps(families)).toEqual([2000, 3000, 5000]);
  });

  it('cuts a long text between characters', () => {
    const fire = String.fromCodePoint(0x1f525);
    expect(summary(`${'x'.repeat(139)}${fire} and more`)).toBe(`${'x'.repeat(139)}${fire}…`);
    expect(summary('short')).toBe('short');
  });

  it('compares no amounts across currencies, also inside one family', () => {
    const mixed = [card('a', [{ id: 'a1', price: 3000, currency: 'PLN' }, { id: 'a2', price: 5, currency: 'EUR' }]), card('b', [{ id: 'b1', price: 100, currency: 'PLN' }])].map(toCard);
    expect(singleCurrency(mixed)).toBeUndefined();
    const listed = refine(mixed, { max: 50, stock: false, sort: 'price_asc' });
    expect(ids(listed)).toBe('ab');
    expect(listed[0]!.prices.map((p) => p.currency)).toEqual(['EUR', 'PLN']);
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
