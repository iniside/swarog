import { cleanup, fireEvent, render, screen, act, within } from '@testing-library/react';
import { createMemoryRouter, RouterProvider } from 'react-router';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { Price } from '@kovan/ds/components/Product';
import { families } from '../src/api/mock/seed/catalog';
import { percentOff } from '../src/lib/reduction';
import { fromPrices } from '../src/live/family';
import { toCard } from '../src/live/catalog';
import { routes } from '../src/live/routes';
import { useSettings } from '../src/state/settings';
import { card, family, json, serve } from './live-fixtures';
import type { Spec } from './live-fixtures';

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  useSettings.setState({ lang: 'en' });
});

const open = (path: string) => render(<RouterProvider router={createMemoryRouter(routes, { initialEntries: [path] })} />);
const struck = () => [...document.querySelectorAll('s')].map((s) => s.textContent!.replace(/\s/g, ' '));
/** What the element of the struck-through price reads as, label and all. */
const labelled = () => document.querySelector('s')!.parentElement!.textContent!.replace(/\s/g, ' ');

describe('the percentage', () => {
  it('counts from the lowest price, rounded down, and needs that price above the shown one', () => {
    expect(percentOff(8000, 10000)).toBe(20);
    expect(percentOff(6667, 10000)).toBe(33);
    expect(percentOff(9999, 10000)).toBe(0);
    expect(percentOff(10000, 10000)).toBeUndefined();
    expect(percentOff(11000, 10000)).toBeUndefined();
    expect(percentOff(10000, undefined)).toBeUndefined();
  });
});

describe('the live product page', () => {
  const variants: Spec[] = [
    { id: 'a', price: 6667, lowest: 10000, axes: { size: '1' } },
    { id: 'b', price: 9000, axes: { size: '2' } },
    { id: 'c', price: 9999, lowest: 10000, axes: { size: '3' } },
    { id: 'd', price: 9000, lowest: 8000, axes: { size: '4' } },
  ];

  it('follows the chosen variant, with no percentage at 0 and nothing for a price that is not lower', async () => {
    const answer = () => json(family('f', variants));
    serve({ families: { a: answer, b: answer, c: answer, d: answer } });
    open('/product/a');
    await screen.findByRole('heading', { level: 1, name: 'Name f' });
    expect(labelled()).toBe('Lowest price in the 30 days before the reduction: €100.00');
    expect(screen.getByText('Current price:')).toBeTruthy();
    expect(screen.getByText('−33%')).toBeTruthy();
    const choose = (size: string) => act(async () => fireEvent.click(screen.getByRole('radio', { name: new RegExp(`^${size} en`) })));
    await choose('2');
    expect(struck()).toEqual([]);
    expect(screen.queryByText('Current price:')).toBeNull();
    expect(screen.queryByText(/%/)).toBeNull();
    await choose('3');
    expect(struck()).toEqual(['€100.00']);
    expect(screen.queryByText(/%/)).toBeNull();
    await choose('4');
    expect(struck()).toEqual([]);
  });

  it('words it in Polish', async () => {
    useSettings.setState({ lang: 'pl' });
    serve({ families: { a: () => json(family('a', [{ id: 'a', price: 8000, currency: 'PLN', lowest: 10000 }])) } });
    open('/product/a');
    await screen.findByRole('heading', { level: 1, name: 'Name a' });
    expect(labelled()).toBe('Najniższa cena z 30 dni przed obniżką: 100,00 zł');
    expect(screen.getByText('Aktualna cena:')).toBeTruthy();
    expect(screen.getByText('−20%')).toBeTruthy();
  });
});

describe('the live card', () => {
  const lowest = (specs: Spec[]) => fromPrices(toCard(card('f', specs)).variants).map((p) => p.lowestPrice);

  it('takes the reduction of the very variant whose price it shows', () => {
    // The "from" price has none: the dearer variant's is not borrowed.
    expect(lowest([{ id: 'a', price: 500 }, { id: 'b', price: 900, lowest: 1200 }])).toEqual([undefined]);
    expect(lowest([{ id: 'a', price: 900, lowest: 1200 }, { id: 'b', price: 500, lowest: 600 }])).toEqual([600]);
    // Two variants at the shown price that disagree: the card names neither.
    expect(lowest([{ id: 'a', price: 500, lowest: 600 }, { id: 'b', price: 500 }])).toEqual([undefined]);
    expect(lowest([{ id: 'a', price: 500, lowest: 600 }, { id: 'b', price: 500, lowest: 700 }])).toEqual([undefined]);
    expect(lowest([{ id: 'a', price: 500, lowest: 600 }, { id: 'b', price: 500, lowest: 600 }])).toEqual([600]);
  });

  it('shows it with its percentage, and none for a card priced in two currencies', async () => {
    const items = [
      card('one', [{ id: 'a', price: 8000, lowest: 10000 }, { id: 'b', price: 9000 }], { badge: { en: 'New' } }),
      card('two', [{ id: 'c', price: 8000, lowest: 10000 }, { id: 'd', price: 9000, currency: 'PLN' }]),
    ];
    serve({ page: () => json({ items, next_cursor: '' }) });
    open('/products');
    const [one, two] = await screen.findAllByRole('article');
    expect(within(one!).getByText('−20%')).toBeTruthy();
    expect(within(one!).getByText('€100.00')).toBeTruthy();
    expect(two!.querySelector('s')).toBeNull();
    expect(within(two!).queryByText(/%/)).toBeNull();
  });
});

describe('the mock', () => {
  it('claims a lowest price only above the price it reduces', () => {
    const reduced = families.flatMap((f) => f.variants).filter((v) => v.lowest_price !== undefined);
    expect(reduced.length).toBeGreaterThan(0);
    for (const v of reduced) expect(v.lowest_price!).toBeGreaterThan(v.price);
  });

  it('strikes through only the lowest price, with its label', () => {
    render(<Price amount="80" reduction={{ lowest: '100', label: 'Lowest', current: 'Current' }} />);
    expect(struck()).toEqual(['100']);
    expect(labelled()).toBe('Lowest: 100');
  });
});
