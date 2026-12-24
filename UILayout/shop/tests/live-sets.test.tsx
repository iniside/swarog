import { cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { createMemoryRouter, RouterProvider } from 'react-router';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { useCart } from '../src/live/cart';
import { routes } from '../src/live/routes';
import { useSettings } from '../src/state/settings';
import { family, json, serve } from './live-fixtures';
import type { Spec } from './live-fixtures';

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  useCart.setState({ lines: [], code: undefined });
  localStorage.clear();
  useSettings.setState({ lang: 'en' });
});

const knives: Spec[] = [
  { id: 'a', price: 10000, currency: 'PLN', available: 2, axes: { size: '20' } },
  { id: 'b', price: 20000, currency: 'PLN', available: 5, axes: { size: '30' } },
  { id: 'c', price: 30000, currency: 'PLN', available: 5, axes: { size: '40' } },
];

const size = (value: string) => ({ axes: [{ axis: 'size', value, axis_label: { en: 'size en' }, value_label: { en: `${value} en` } }] });

const piece = (id: string, familyId: string, name: string, price: number, setPrice: number, extra: object = {}) => ({
  product_id: id,
  family_id: familyId,
  name,
  price,
  set_price: setPrice,
  available: 5,
  ...extra,
});

/** A knife (`a` or `b`) with one of two sharpeners. */
const knifeSet = {
  id: 's1',
  name: { en: 'Sharp pair' },
  text: { en: 'Knife and sharpener.' },
  percent: 10,
  currency: 'PLN',
  parts: [
    { products: [piece('a', 'f', 'Name f', 10000, 9000, { available: 2, ...size('20') }), piece('b', 'f', 'Name f', 20000, 18000, size('30'))] },
    { products: [piece('s', 'g', 'Stone', 4000, 3600), piece('t', 'g', 'Steel', 6000, 5400)] },
  ],
};

async function open(id: string, sets: object[] | null = [knifeSet]) {
  const answer = () => json(family('f', knives, sets ? { sets } : {}));
  serve({ families: { f: answer, a: answer, b: answer, c: answer } });
  const router = createMemoryRouter(routes, { initialEntries: [`/product/${id}`] });
  render(<RouterProvider router={router} />);
  await screen.findByRole('heading', { level: 1, name: 'Name f' });
  return router;
}

const card = () => screen.getByRole('heading', { name: 'Sharp pair' }).closest('article')!;
const money = (amount: string) => new RegExp(`^(?:.* )?PLN\\s${amount.replace('.', '\\.')}$`);
const press = () => fireEvent.click(within(card()).getByRole('button', { name: 'Add all 2 to cart' }));
const held = () => useCart.getState().lines.map((l) => [l.productId, l.quantity]);

describe('the sets of a product page', () => {
  it('shows nothing at all for an answer without sets', async () => {
    await open('a', null);
    expect(screen.queryByRole('heading', { name: 'Complete the set' })).toBeNull();
  });

  it('follows the variant of the page, offers a choice for the other part and sums what the server said', async () => {
    await open('a');
    const selects = () => within(card()).getAllByRole<HTMLSelectElement>('combobox');
    expect(selects()).toHaveLength(1);
    expect(within(card()).getByText(money('140.00')).textContent).toContain('Bought separately');
    expect(within(card()).getByText(money('126.00')).textContent).toContain('Set price');
    expect(within(card()).getByText(/You save PLN\s14\.00 \(10%\)/)).toBeTruthy();

    fireEvent.change(selects()[0]!, { target: { value: 't' } });
    expect(within(card()).getByText(money('144.00'))).toBeTruthy();

    fireEvent.click(screen.getByRole('radio', { name: /^30 en/ }));
    await within(card()).findByText(money('234.00'));
    expect(within(card()).getByText(money('260.00'))).toBeTruthy();
    expect(selects()).toHaveLength(1);
  });

  it('lets both parts be chosen when the viewed variant is not in the set, and says so', async () => {
    await open('c');
    expect(within(card()).getByText('The version you are viewing cannot be bought in this set.')).toBeTruthy();
    expect(within(card()).getAllByRole('combobox')).toHaveLength(2);
  });

  it('adds one of each with one press, also of what the cart already holds', async () => {
    await open('a');
    press();
    expect(held()).toEqual([['a', 1], ['s', 1]]);
    expect(useCart.getState().lines[1]).toMatchObject({ familyId: 'g', name: 'Stone', price: 4000, currency: 'PLN', source: 'fake' });
    press();
    expect(held()).toEqual([['a', 2], ['s', 2]]);
    expect(within(card()).getByRole('status').textContent).toContain('Added one of each');
  });

  it('adds nothing when a piece does not fit, and names it', async () => {
    await open('a');
    press();
    press();
    press();
    expect(held()).toEqual([['a', 2], ['s', 2]]);
    const status = within(card()).getByRole('status').textContent;
    expect(status).toContain('Nothing was added.');
    expect(status).toContain('Name f, 20 en: your cart already holds 2');
    expect(status).not.toContain('Stone');
  });

  it('adds nothing to a cart of another supplier', async () => {
    useCart.setState({ lines: [{ productId: 'z', familyId: 'z', name: 'Z', names: {}, axes: [], price: 1, currency: 'PLN', source: 'other', quantity: 1 }] });
    await open('a');
    press();
    expect(held()).toEqual([['z', 1]]);
    expect(within(card()).getByRole('status').textContent).toContain('another supplier');
  });
});
