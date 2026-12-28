import { pieceGross } from '../features/b2b/pricing';
import { useSettings } from '../state/settings';
import { useI18n } from './core';

export { useText } from './core';
export type { Dict } from './core';

/** `useI18n` plus the mock demo's money, which is all PLN, and its business view. */
export function useT() {
  const shared = useI18n();
  const view = useSettings((s) => s.view);
  const money = (minor: number) => shared.moneyIn(minor, 'PLN');
  const net = (minor: number, vat = 23) => Math.round(minor / (1 + vat / 100));
  const b2b = view === 'b2b';
  return {
    ...shared,
    b2b,
    money,
    /** The price of one of `quantity` pieces. */
    unit: (gross: number, quantity = 1) => (b2b ? pieceGross(gross, quantity) : gross),
    net,
  };
}
