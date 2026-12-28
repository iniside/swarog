// ISO 4217 minor units (list one, published 2026-09-17): every currency not named here has 2.
const EXPONENTS: [number, string][] = [
  [0, 'BIF CLP DJF GNF ISK JPY KMF KRW PYG RWF UGX UYI VND VUV XAF XOF XPF'],
  [3, 'BHD IQD JOD KWD LYD OMR TND'],
  [4, 'CLF UYW'],
];

export function exponent(currency: string): number {
  return EXPONENTS.find(([, codes]) => codes.split(' ').includes(currency))?.[0] ?? 2;
}

/** The amount as somebody types it in this locale, with all its digits and without the currency. */
export function amountText(minor: number, currency: string, locale: string): string {
  const digits = exponent(currency);
  return new Intl.NumberFormat(locale, { minimumFractionDigits: digits, maximumFractionDigits: digits }).format(minor / 10 ** digits);
}

/**
 * The minor units of an amount as people of this locale write it: `2 000,50` in Polish, `2,000.50` in English. The
 * other language's way is taken where it can mean one thing only. Undefined for everything else: `2.000` in Polish
 * could be two or two thousand.
 */
export function parseAmount(typed: string, currency: string, locale: string): number | undefined {
  const own = new Intl.NumberFormat(locale).formatToParts(1.1).find(({ type }) => type === 'decimal')?.value;
  const text = typed.replace(/\s+/g, ' ').trim();
  const lone = /[.,]\d{1,2}$/.exec(text)?.index ?? -1;
  const cut = Math.max(text.lastIndexOf(own === ',' ? ',' : '.'), lone);
  const [whole, separator, fraction] = cut < 0 ? [text, '', ''] : [text.slice(0, cut), text[cut], text.slice(cut + 1)];
  if ((separator && !/^\d+$/.test(fraction)) || fraction.length > exponent(currency)) return undefined;
  const thousands = separator === ',' ? '.' : separator === '.' || own !== ',' ? ',' : ' ';
  if (!/^\d+$/.test(whole) && !new RegExp(`^\\d{1,3}(?:[ ${thousands}]\\d{3})+$`).test(whole)) return undefined;
  const minor = Number(whole.replace(/\D/g, '') + fraction.padEnd(exponent(currency), '0'));
  return Number.isSafeInteger(minor) ? minor : undefined;
}

/**
 * Formats an amount in the currency's ISO 4217 minor units (grosze for PLN, whole yen for JPY).
 * The locale data decides only how many digits are shown, which for some currencies (HUF) is fewer.
 */
export function formatMoney(minor: number, currency: string, locale: string): string {
  return new Intl.NumberFormat(locale, { style: 'currency', currency }).format(minor / 10 ** exponent(currency));
}
