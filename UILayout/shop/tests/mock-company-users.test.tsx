import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { ToastProvider } from '@kovan/ds/components/Overlay';
import { afterEach, expect, it } from 'vitest';
import { b2bText } from '../src/i18n/b2b';
import { Users } from '../src/pages/b2b/Users';
import { useSettings } from '../src/state/settings';

afterEach(cleanup);

it('the mockup asks before a person is removed, and they are gone', async () => {
  useSettings.setState({ lang: 'en' });
  render(
    <ToastProvider dismissLabel="Dismiss">
      <Users />
    </ToastProvider>,
  );
  const name = 'Remove Katarzyna Lis from the company';
  fireEvent.click(await screen.findByRole('button', { name }, { timeout: 5000 }));
  const dialog = within(screen.getByRole('dialog', { name: `${name.replace('the company', 'the company?')}` }));
  await act(async () => void fireEvent.click(dialog.getByRole('button', { name: 'Remove' })));
  await waitFor(() => expect(screen.queryByRole('button', { name })).toBeNull(), { timeout: 5000 });
  for (const { inviteLead } of [b2bText.en.users, b2bText.pl.users]) expect(inviteLead).not.toMatch(/password|hasł/);
});
