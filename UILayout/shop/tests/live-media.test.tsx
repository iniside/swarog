import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { createMemoryRouter, RouterProvider } from 'react-router';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { PICTURE_RETRY_MS } from '@kovan/ds/components/Product';
import { routes } from '../src/live/routes';
import { useSettings } from '../src/state/settings';
import { card, family, json, serve } from './live-fixtures';

/** The WebGL scene jsdom cannot draw: what it reports is called by the test. */
const scene = vi.hoisted(() => ({ props: null as null | { own?: boolean; modelUrl?: string; onReady: () => void; onFail: () => void } }));
vi.mock('../../shop-design-system/src/three/Scene', () => ({
  default: (props: NonNullable<typeof scene.props>) => {
    scene.props = props;
    return null;
  },
}));

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  useSettings.setState({ lang: 'en' });
  scene.props = null;
});

const open = (path: string) => render(<RouterProvider router={createMemoryRouter(routes, { initialEntries: [path] })} />);
const main = () => screen.getByRole('main');
const pictures = () => [...main().querySelectorAll('img')].map((img) => img.getAttribute('src'));
const picture = (name: string) => within(main()).getByRole('img', { name });

const shot = (n: number, alt?: object) => ({ path: `/store/media/${n}`, kind: 'image', ...(alt ? { alt } : {}) });
const model = { path: '/store/media/9', kind: 'model', alt: { en: 'Turnable knife' } };

/** Family `f`: `a` with two pictures and a model, `b` with one picture, `c` with none. */
const shop = (extra: object = {}) => {
  const answer = family('f', [{ id: 'a', axes: { s: '1' } }, { id: 'b', axes: { s: '2' } }, { id: 'c', axes: { s: '3' } }], extra);
  const media = [[shot(1, { en: 'Knife, side', pl: 'Nóż z boku' }), shot(2), model], [shot(3, { en: 'Longer knife' })]];
  const view = { ...answer, variants: answer.variants.map((v, i) => (media[i] ? { ...v, media: media[i] } : v)) };
  return serve({ families: Object.fromEntries(['f', 'a', 'b', 'c'].map((id) => [id, () => json(view)])) });
};
const ready = () => screen.findByRole('heading', { level: 1, name: 'Name f' });
const choose = (value: string) => act(async () => fireEvent.click(within(main()).getByRole('radio', { name: new RegExp(`^${value} en`) })));

describe('pictures', () => {
  it('draws a card with the picture, and the shape without one', async () => {
    serve({ page: () => json({ items: [card('f', [{ id: 'a' }], { image: { path: '/store/media/1', alt: { pl: 'Nóż z boku' } } }), card('g')], next_cursor: '' }) });
    open('/products');
    await screen.findByRole('heading', { name: 'Name f' });
    expect(pictures()).toEqual(['/store/media/1']);
    const img = main().querySelector('img')!;
    expect(img.getAttribute('loading')).toBe('lazy');
    // Until it has loaded the shape has the name; then the picture has it.
    expect(picture('Nóż z boku').tagName).toBe('svg');
    fireEvent.load(img);
    expect(picture('Nóż z boku')).toBe(img);
    expect(main().querySelector('article svg[viewBox="0 0 120 120"][aria-label="Nóż z boku"]')).toBeNull();
    expect(picture('Name g').tagName).toBe('svg');
  });

  it('asks again for a picture that failed, then keeps the shape', async () => {
    serve({ page: () => json({ items: [card('f', [{ id: 'a' }], { image: { path: '/store/media/1' } })], next_cursor: '' }) });
    open('/products');
    await screen.findByRole('heading', { name: 'Name f' });
    vi.useFakeTimers();
    for (const wait of PICTURE_RETRY_MS) {
      fireEvent.error(main().querySelector('img')!);
      expect(pictures()).toEqual([]);
      expect(picture('Name f').tagName).toBe('svg');
      await act(() => vi.advanceTimersByTimeAsync(wait - 1));
      expect(pictures()).toEqual([]);
      await act(() => vi.advanceTimersByTimeAsync(wait / 2 + 1));
      expect(pictures()).toEqual(['/store/media/1']);
    }
    fireEvent.error(main().querySelector('img')!);
    await act(() => vi.advanceTimersByTimeAsync(60_000));
    expect(pictures()).toEqual([]);
    expect(picture('Name f').tagName).toBe('svg');
  });

  it('shows the pictures of the chosen variant only', async () => {
    shop();
    open('/product/a');
    await ready();
    // The large one, then the thumbnails.
    expect(pictures()).toEqual(['/store/media/1', '/store/media/1', '/store/media/2']);
    fireEvent.click(screen.getByRole('button', { name: 'Show picture 2 of 2' }));
    expect(pictures()[0]).toBe('/store/media/2');
    expect(screen.getByRole('button', { name: 'Show picture 2 of 2' }).getAttribute('aria-pressed')).toBe('true');
    const before = main().querySelector('img')!;
    fireEvent.load(before);

    await choose('2');
    expect(pictures()).toEqual(['/store/media/3']);
    // A new element: the old one would go on showing the old picture while the new one loads.
    expect(before.isConnected).toBe(false);
    expect(picture('Longer knife').tagName).toBe('svg');
    expect(screen.queryByRole('button', { name: /3D/ })).toBeNull();

    await choose('3');
    expect(pictures()).toEqual([]);
    expect(picture('Name f').tagName).toBe('svg');

    await choose('1');
    expect(pictures()[0]).toBe('/store/media/1');
  });

  it('draws the tags in the page language, else the other one', async () => {
    useSettings.setState({ lang: 'pl' });
    shop({ tags: [{ en: 'Forged', pl: 'Kuty' }, { en: 'Carbon steel' }, {}] });
    open('/product/a');
    await ready();
    const list = screen.getByRole('list', { name: 'Tagi' });
    expect(within(list).getAllByRole('listitem').map((li) => li.textContent)).toEqual(['Kuty', 'Carbon steel']);
    expect(picture('Nóż z boku')).toBeTruthy();
  });
});

describe('the 3D view', () => {
  const view = () => screen.getByRole('button', { name: '3D view' });
  const webgl = () => vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue({ getExtension: () => null } as never);

  it('keeps the picture when the browser has no WebGL', async () => {
    vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue(null);
    shop();
    open('/product/a');
    await ready();
    fireEvent.click(view());
    expect(await screen.findByText('No 3D view right now.')).toBeTruthy();
    expect(pictures()[0]).toBe('/store/media/1');
    expect(view().getAttribute('aria-pressed')).toBe('true');
  });

  it('shows the picture until the model has loaded, and again when it fails', async () => {
    webgl();
    shop();
    open('/product/a');
    await ready();
    expect(scene.props).toBeNull();
    fireEvent.click(view());
    expect(await screen.findByRole('application', { name: 'Turnable knife' })).toBeTruthy();
    await vi.waitFor(() => expect(scene.props).not.toBeNull());
    expect(scene.props).toMatchObject({ own: true, modelUrl: '/store/media/9' });
    expect(screen.getByText('Loading the 3D view…')).toBeTruthy();
    expect(pictures()[0]).toBe('/store/media/1');

    act(() => scene.props!.onReady());
    expect(screen.queryByText('Loading the 3D view…')).toBeNull();
    // Only the thumbnails are left.
    expect(pictures()).toEqual(['/store/media/1', '/store/media/2']);

    act(() => scene.props!.onFail());
    expect(screen.queryByRole('application')).toBeNull();
    expect(screen.getByText('No 3D view right now.')).toBeTruthy();
    expect(pictures()[0]).toBe('/store/media/1');
  });

  it('closes when another variant is chosen', async () => {
    webgl();
    shop();
    open('/product/a');
    await ready();
    fireEvent.click(view());
    await screen.findByRole('application');
    await choose('2');
    expect(screen.queryByRole('application')).toBeNull();
    await choose('1');
    expect(screen.queryByRole('application')).toBeNull();
    expect(view().getAttribute('aria-pressed')).toBe('false');
  });
});
