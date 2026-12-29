import { cleanup, render, screen } from '@testing-library/react';
import { afterEach, expect, it } from 'vitest';
import { ToastProvider } from '@kovan/ds/components/Overlay';
import { findOrder } from '../src/api/orders';
import { checkoutStates } from '../src/demo/states/checkout';
import { Tracking } from '../src/features/orders/Tracking';
import { useSettings } from '../src/state/settings';

afterEach(cleanup);

it.each([
  ['order-o-1002-ready', /Ready to collect.*Collect the parcel/, /Gotowa do odbioru.*Odbierz paczkę/],
  ['order-o-1003-attempt-failed', /The delivery did not succeed.*Look for a message/, /Nie udało się doręczyć paczki.*Poszukaj wiadomości/],
  ['order-o-1003-returning', /On its way back to us.*You do not have to do anything/, /Wraca do nas.*Nie musisz nic robić/],
  ['order-o-1003-returned', /Back with us.*You do not have to do anything/, /Wróciła do nas.*Nie musisz nic robić/],
])('the demo state %s says what to do, in both languages and with nothing still to come', (id, en, pl) => {
  const state = checkoutStates.find((one) => one.id === id)!;
  state.setup?.();
  const order = findOrder(state.path.split('/').at(-1)!)!;
  for (const [lang, told] of [['en', en], ['pl', pl]] as const) {
    useSettings.setState({ lang });
    cleanup();
    const shown = render(
      <ToastProvider dismissLabel="Dismiss">
        <Tracking order={order} />
      </ToastProvider>,
    );
    expect(shown.container.textContent).toMatch(told);
  }
  expect(screen.getAllByRole('listitem').at(-1)!.textContent).not.toMatch(/^(Delivered|Doręczone)/);
  expect(order.shipment.events.every(({ at }) => at > order.placed_at && at < Date.now())).toBe(true);
});
