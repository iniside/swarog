/**
 * The words and formats both builds share. It has no default currency: an amount is formatted with
 * the currency it came with. The mock demo's PLN prices live in `useT` (./index), which the live
 * build must not import (tests/live-graph.test.ts).
 */
import type { Lang, Text } from '../api/contract/catalog';
import { formatMoney } from '../lib/money';
import { useSettings } from '../state/settings';
import { en } from './en';
import { pl } from './pl';

export type Dict = typeof en;

const dicts: Record<Lang, Dict> = { en, pl };

export function useI18n() {
  const lang = useSettings((s) => s.lang);
  const locale = lang === 'pl' ? 'pl-PL' : 'en-GB';
  return {
    t: dicts[lang],
    lang,
    locale,
    pick: (text: Text) => text[lang],
    moneyIn: (minor: number, currency: string) => formatMoney(minor, currency, locale),
    date: (ms: number) => new Intl.DateTimeFormat(locale, { dateStyle: 'medium', timeStyle: 'short' }).format(ms),
    time: (ms: number) => new Intl.DateTimeFormat(locale, { timeStyle: 'medium' }).format(ms),
  };
}

export function useText<T>(dict: Record<Lang, T>): T {
  const lang = useSettings((s) => s.lang);
  return dict[lang];
}
