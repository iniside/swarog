import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { ToastProvider } from '@kovan/ds/components/Overlay';
import { MemoryRouter, Route, Routes } from 'react-router';
import { afterEach, expect, it } from 'vitest';
import { accountStates } from '../src/demo/states/account';
import { Subscribe } from '../src/pages/Subscribe';
import { useSettings } from '../src/state/settings';

afterEach(cleanup);

const show = (id: string) => {
  const state = accountStates.find((one) => one.id === id)!;
  state.setup?.();
  useSettings.setState({ lang: 'en' });
  render(
    <MemoryRouter initialEntries={[state.path]}>
      <ToastProvider dismissLabel="Dismiss">
        <Routes>
          <Route path="/subscribe/:id" element={<Subscribe />} />
          <Route path="/account/subscriptions" element={<p>The list</p>} />
        </Routes>
      </ToastProvider>
    </MemoryRouter>,
  );
};

it.each([
  ['subscribe-signed-out', 'Sign in to subscribe'],
  ['subscribe-no-card', /You have no saved card/],
  ['subscribe-no-address', /Your address book is empty/],
  ['subscribe-price-changed', /A delivery costs more now/],
  ['subscribe-unsure', 'We could not confirm the start'],
  ['subscribe-not-offered', 'This product has no subscription now'],
])('the mockup shows %s', (id, words) => {
  show('subscribe');
  cleanup();
  show(id);
  expect(screen.getByText(words)).toBeTruthy();
});

it('the mockup starts a subscription after the consent', async () => {
  show('subscribe');
  const start = screen.getByRole('button', { name: /^Subscribe and pay/ });
  fireEvent.click(start);
  expect(screen.getByText('Tick the box to go on.')).toBeTruthy();
  fireEvent.click(screen.getByLabelText('I have read this and I agree'));
  fireEvent.click(start);
  await screen.findByText('The list', undefined, { timeout: 5_000 });
});
