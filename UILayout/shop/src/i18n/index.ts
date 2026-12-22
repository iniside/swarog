import type { Lang, Text } from '../api/contract/catalog';
import { formatMoney } from '../lib/money';
import { useSettings } from '../state/settings';
import { en } from './en';
import { pl } from './pl';

export type Dict = typeof en;

const dicts: Record<Lang, Dict> = { en, pl };

export function useT() {
  const lang = useSettings((s) => s.lang);
  const view = useSettings((s) => s.view);
  const locale = lang === 'pl' ? 'pl-PL' : 'en-GB';
  const moneyIn = (minor: number, currency: string) => formatMoney(minor, currency, locale);
  /** The mock demo's prices, which are all PLN. An API price goes through `moneyIn` with its own currency. */
  const money = (minor: number) => moneyIn(minor, 'PLN');
  const net = (minor: number, vat = 23) => Math.round(minor / (1 + vat / 100));
  const b2b = view === 'b2b';
  return {
    t: dicts[lang],
    lang,
    b2b,
    pick: (text: Text) => text[lang],
    money,
    moneyIn,
    unit: (gross: number) => (b2b ? Math.round(gross * 0.88) : gross),
    net,
    date: (ms: number) => new Intl.DateTimeFormat(locale, { dateStyle: 'medium', timeStyle: 'short' }).format(ms),
    time: (ms: number) => new Intl.DateTimeFormat(locale, { timeStyle: 'medium' }).format(ms),
  };
}

export function useText<T>(dict: Record<Lang, T>): T {
  const lang = useSettings((s) => s.lang);
  return dict[lang];
}
