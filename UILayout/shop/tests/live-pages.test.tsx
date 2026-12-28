import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { createMemoryRouter, RouterProvider } from 'react-router';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { routes } from '../src/live/routes';
import { RE_READ_MS } from '../src/live/useFamily';
import { useSettings } from '../src/state/settings';
import { card, family, json, serve, refuse } from './live-fixtures';
import type { Spec } from './live-fixtures';

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  useSettings.setState({ lang: 'en' });
});

const open = (path: string) => {
  const router = createMemoryRouter(routes, { initialEntries: [path] });
  render(<RouterProvider router={router} />);
  return router;
};
const heading = (name: string) => screen.findByRole('heading', { level: 1, name });
const radio = (name: RegExp) => screen.getByRole<HTMLInputElement>('radio', { name });
/** The header has radios of its own (language, theme). */
const variantRadios = () => within(screen.getByRole('main')).queryAllByRole('radio');
const shownAgain = () => act(async () => void document.dispatchEvent(new Event('visibilitychange')));

const knives: Spec[] = [
  { id: 'a', price: 54900, currency: 'PLN', vat: 2300, axes: { size: '20', wood: 'oak' } },
  { id: 'b', price: 39900, currency: 'PLN', available: 0, axes: { size: '16', wood: 'oak' } },
  { id: 'c', price: 61900, currency: 'PLN', available: 1, axes: { size: '16', wood: 'walnut' } },
];
/** The family under every id that reads it. */
const under = (specs: Spec[], extra: object = {}) => {
  const answer = () => json(family('f', specs, extra));
  return Object.fromEntries(['f', 'a', 'b', 'c'].map((id) => [id, answer]));
};

describe('the listing page', () => {
  it('shows an error with a retry, then one card per family', async () => {
    let down = true;
    const item = card('f', knives, { tagline: { pl: 'Kuty ręcznie' }, badge: { en: 'New', pl: 'Nowość' }, names: { pl: 'Nóż szefa' } });
    serve({ page: () => (down ? refuse(503) : json({ items: [item], next_cursor: '' })) });
    open('/products');
    const retry = await screen.findByRole('button', { name: 'Try again' });
    down = false;
    fireEvent.click(retry);
    // Only the Polish name is there, so English shows it.
    expect(await screen.findByRole('heading', { name: 'Nóż szefa' })).toBeTruthy();
    const article = screen.getByRole('article');
    expect(within(article).getByText(/^from PLN\s549\.00$/)).toBeTruthy();
    expect(within(article).getByText('Kuty ręcznie')).toBeTruthy();
    expect(within(article).getByText('New')).toBeTruthy();
    expect(within(article).getByRole('link').getAttribute('href')).toBe('/product/a');
  });

  it('says so when nothing is on sale', async () => {
    serve({ page: () => json({ items: [], next_cursor: '' }) });
    open('/');
    expect(await screen.findByText('Nothing on sale yet')).toBeTruthy();
  });
});

describe('the product page', () => {
  it('picks a variant by its axes, and the address names it', async () => {
    document.title = 'KOVAN';
    const calls = serve({ families: under(knives) });
    const router = open('/product/a?sort=price_asc');
    await heading('Name f');
    expect(screen.getByText(/PLN\s549\.00/)).toBeTruthy();
    expect(screen.getByText('Price includes 23% VAT.')).toBeTruthy();
    expect(screen.getByText('About a')).toBeTruthy();
    expect(document.title).toBe('Name f · KOVAN');
    expect(radio(/^20 en/).checked).toBe(true);
    // Sold out and not in this combination read differently.
    expect(radio(/^16 en/).closest('label')!.textContent).toBe('16 en, Sold out');
    expect(radio(/^walnut en/).closest('label')!.textContent).toBe('walnut en, Changes other options');
    expect(radio(/^16 en\s*,\s*Sold out$/)).toBeTruthy();

    radio(/^16 en/).focus();
    const focused = radio(/^16 en/);
    await act(async () => fireEvent.click(focused));
    expect(router.state.location.pathname + router.state.location.search).toBe('/product/b?sort=price_asc');
    expect(router.state.historyAction).toBe('REPLACE');
    // The page is not drawn anew, so focus stays where the keyboard is.
    expect(document.activeElement).toBe(focused);
    expect(screen.getByText(/PLN\s399\.00/)).toBeTruthy();
    expect(screen.getAllByText('Sold out').length).toBeGreaterThan(0);
    expect(screen.queryByText(/VAT/)).toBeNull();
    // The choice reads the family again.
    await waitFor(() => expect(calls.map((c) => c.url)).toContain('/store/families/b'));

    await act(async () => fireEvent.click(radio(/^walnut en/)));
    expect(router.state.location.pathname).toBe('/product/c');
    expect(screen.getByText('Only 1 left')).toBeTruthy();
    expect(screen.getAllByRole('link', { name: 'All products' }).map((l) => l.getAttribute('href'))).toContain('/products?sort=price_asc');
  });

  it('reads the family once for choices that follow each other at once', async () => {
    const calls = serve({ families: under(knives) });
    const router = open('/product/a');
    await heading('Name f');
    for (const next of [/^16 en/, /^walnut en/, /^oak en/]) await act(async () => fireEvent.click(radio(next)));
    expect(router.state.location.pathname).toBe('/product/b');
    const reads = () => calls.map((c) => c.url).filter((url) => url.startsWith('/store/families/'));
    expect(reads()).toEqual(['/store/families/a']);
    await act(() => new Promise((resolve) => setTimeout(resolve, RE_READ_MS + 50)));
    expect(reads()).toEqual(['/store/families/a', '/store/families/b']);
  });

  it('keeps two axes of one name apart', async () => {
    const answer = family('f', [{ id: 'a', axes: { size: '1', length: '2' } }, { id: 'b', axes: { size: '3', length: '4' } }]);
    const named = { ...answer, variants: answer.variants.map((v) => ({ ...v, axes: v.axes!.map((a) => ({ ...a, axis_label: { en: 'Size' } })) })) };
    serve({ families: { a: () => json(named) } });
    open('/product/a');
    await heading('Name f');
    const radios = variantRadios() as HTMLInputElement[];
    expect(new Set(radios.map((r) => r.name)).size).toBe(2);
    expect(radios.filter((r) => r.checked)).toHaveLength(2);
  });

  it('opens a shared address on its variant, in Polish', async () => {
    useSettings.setState({ lang: 'pl' });
    serve({ families: under(knives, { names: { en: "Chef's knife" } }) });
    open('/product/c');
    await heading("Chef's knife");
    expect(screen.getByRole('group', { name: 'size pl' })).toBeTruthy();
    expect(radio(/^walnut en/).checked).toBe(true);
    expect(screen.queryByText(/VAT/)).toBeNull();
  });

  it("names a variant in the address of a link by the family's id", async () => {
    serve({ families: under(knives) });
    const router = open('/product/f');
    await waitFor(() => expect(router.state.location.pathname).toBe('/product/a'));
    await heading('Name f');
    expect(radio(/^20 en/).checked).toBe(true);
  });

  it('shows no picker for a family of one', async () => {
    serve({ families: { a: () => json(family('a', [{ id: 'a', axes: { size: '20' }, description: 'One\n<b>two</b>' }])) } });
    open('/product/a');
    await heading('Name a');
    expect(variantRadios()).toEqual([]);
    expect(screen.getByText(/<b>two<\/b>/).textContent).toBe('One\n<b>two</b>');
    expect(screen.queryByRole('button', { name: /buy/i })).toBeNull();
    // Nothing absent leaves a heading behind.
    expect(screen.queryByRole('heading', { level: 2 })).toBeNull();
    expect(screen.queryByRole('table')).toBeNull();
  });

  it('draws category, badge, tagline, specs and care when the shop has them', async () => {
    const extra = {
      description: { en: 'The family text' },
      category: { reference: 'knives', name: { pl: 'Noże' } },
      badge: { en: 'New' },
      tagline: { en: 'Forged by hand' },
      specs: [{ label: { en: 'Steel' }, value: { pl: '1.4116' } }, { label: {}, value: { en: 'lost' } }],
      care: { en: 'Dry it.' },
    };
    serve({ families: under(knives, extra) });
    open('/product/a');
    await heading('Name f');
    for (const text of ['Noże', 'New', 'Forged by hand', 'The family text', 'Dry it.']) expect(screen.getByText(text)).toBeTruthy();
    expect(screen.queryByText('About a')).toBeNull();
    expect(screen.getAllByRole('heading', { level: 2 }).map((h) => h.textContent)).toEqual(['Specification', 'Care']);
    expect(screen.getByRole('row', { name: 'Steel 1.4116' })).toBeTruthy();
    expect(screen.getAllByRole('row')).toHaveLength(1);
  });

  it('says a linked variant is not on sale and offers the others', async () => {
    serve({ families: { gone: () => json(family('f', [knives[0]!])) , a: () => json(family('f', [knives[0]!])) } });
    const router = open('/product/gone');
    expect(await screen.findByText('This variant is not on sale')).toBeTruthy();
    expect(screen.queryByText(/PLN/)).toBeNull();
    // Another variant's words would describe the one that is not on sale.
    expect(screen.queryByText(/^About/)).toBeNull();
    expect(radio(/^20 en/).checked).toBe(false);
    await act(async () => fireEvent.click(radio(/^20 en/)));
    expect(router.state.location.pathname).toBe('/product/a');
    expect(screen.getByText(/PLN\s549\.00/)).toBeTruthy();
    expect(screen.queryByText('This variant is not on sale')).toBeNull();
  });

  it('says nothing of the family is on sale, which is not sold out', async () => {
    serve({ families: { a: () => json(family('f', [])) } });
    open('/product/a');
    expect(await screen.findByText('Not on sale')).toBeTruthy();
    expect(screen.queryByText('Sold out')).toBeNull();
    expect(variantRadios()).toEqual([]);
  });

  it('handles a variant that vanishes while the page is open, and keeps the page through a failure', async () => {
    let answer = () => json(family('f', knives));
    serve({ families: { a: () => answer(), c: () => answer() } });
    open('/product/a');
    await heading('Name f');

    answer = () => refuse(503);
    await shownAgain();
    expect(screen.getByText(/PLN\s549\.00/)).toBeTruthy();

    answer = () => json(family('f', knives.slice(1)));
    await shownAgain();
    expect(await screen.findByText('This variant is not on sale')).toBeTruthy();
    expect(screen.queryByText(/PLN\s549\.00/)).toBeNull();
    expect(radio(/^walnut en/)).toBeTruthy();
  });

  it('is a 404 for an unknown id and an error with a retry for a failure', async () => {
    serve({});
    open('/product/nope');
    expect(await screen.findByText('No such product')).toBeTruthy();
    expect(screen.queryByRole('button', { name: 'Try again' })).toBeNull();
    cleanup();

    let down = true;
    serve({ families: { a: () => (down ? refuse(503) : json(family('a'))) } });
    open('/product/a');
    const retry = await screen.findByRole('button', { name: 'Try again' });
    down = false;
    fireEvent.click(retry);
    expect(await heading('Name a')).toBeTruthy();
  });

  it('never shows the product it came from', async () => {
    let answerB: (response: Response) => void = () => undefined;
    serve({ families: { a: () => json(family('a')), b: () => new Promise<Response>((resolve) => (answerB = resolve)) } });
    const router = open('/product/a');
    await heading('Name a');
    await act(() => router.navigate('/product/b'));
    expect(screen.queryByText('Name a')).toBeNull();
    await act(async () => answerB(json(family('b'))));
    expect(await heading('Name b')).toBeTruthy();
  });
});
