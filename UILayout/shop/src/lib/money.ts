// ISO 4217 minor units (list one, published 2026-09-17): every currency not named here has 2.
const EXPONENTS: [number, string][] = [
  [0, 'BIF CLP DJF GNF ISK JPY KMF KRW PYG RWF UGX UYI VND VUV XAF XOF XPF'],
  [3, 'BHD IQD JOD KWD LYD OMR TND'],
  [4, 'CLF UYW'],
];

export function exponent(currency: string): number {
  return EXPONENTS.find(([, codes]) => codes.split(' ').includes(currency))?.[0] ?? 2;
}

/**
 * Formats an amount in the currency's ISO 4217 minor units (grosze for PLN, whole yen for JPY).
 * The locale data decides only how many digits are shown, which for some currencies (HUF) is fewer.
 */
export function formatMoney(minor: number, currency: string, locale: string): string {
  return new Intl.NumberFormat(locale, { style: 'currency', currency }).format(minor / 10 ** exponent(currency));
}
