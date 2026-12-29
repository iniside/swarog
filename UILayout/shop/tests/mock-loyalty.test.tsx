import { cleanup, render, screen } from '@testing-library/react';
import { MemoryRouter } from 'react-router';
import { afterEach, expect, it } from 'vitest';
import { mockControl } from '../src/api/mock/control';
import { accountStates } from '../src/demo/states/account';
import { Loyalty } from '../src/pages/account/Loyalty';
import { useSettings } from '../src/state/settings';

afterEach(() => {
  cleanup();
  mockControl.fault = 'none';
});

it.each([
  ['account-loyalty', ['690', 'after the delivery', 'Missing to the level Master smith: 297', 'Corrected by the shop']],
  ['account-loyalty-near-tier', ['Missing to the level Master smith: 50']],
  ['account-loyalty-below-zero', ['-120', /More points were taken off/]],
  ['account-loyalty-empty', ['No points yet', 'No points wait now.']],
])('the mockup shows %s and offers nothing to spend points on', async (id, said) => {
  accountStates.find((state) => state.id === id)!.setup?.();
  useSettings.setState({ lang: 'en' });
  render(
    <MemoryRouter>
      <Loyalty />
    </MemoryRouter>,
  );
  await screen.findByText('Levels', undefined, { timeout: 5_000 });
  for (const words of said) expect(screen.getAllByText(words).length).toBeGreaterThan(0);
  expect(screen.queryAllByRole('button')).toEqual([]);
});
