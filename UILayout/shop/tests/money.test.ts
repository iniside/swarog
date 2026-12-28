import { expect, test } from 'vitest';
import { amountText, formatMoney, parseAmount } from '../src/lib/money';

const nbsp = String.fromCharCode(160);

test('money is formatted in its own currency and minor units', () => {
  expect(formatMoney(123456, 'EUR', 'en-GB')).toBe('€1,234.56');
  expect(formatMoney(1234, 'JPY', 'en-GB')).toBe('JP¥1,234');
  // HUF has two ISO minor units but is shown without decimals.
  expect(formatMoney(1299000, 'HUF', 'en-GB')).toBe(`HUF${nbsp}12,990`);
  expect(formatMoney(1234567, 'BHD', 'en-GB')).toBe(`BHD${nbsp}1,234.567`);
  expect(formatMoney(123456, 'PLN', 'pl-PL')).toBe(`1234,56${nbsp}zł`);
});

test.each([
  ['pl-PL', 'PLN', '2000', 200000],
  ['pl-PL', 'PLN', ' 2 000,50 ', 200050],
  ['pl-PL', 'PLN', `12${nbsp}000,5`, 1200050],
  ['pl-PL', 'PLN', '2.000,50', 200050],
  ['pl-PL', 'PLN', '2000.50', 200050],
  ['en-GB', 'EUR', '2,000', 200000],
  ['en-GB', 'EUR', '1,234,567.89', 123456789],
  ['en-GB', 'EUR', '2000,50', 200050],
  ['en-GB', 'JPY', '2,000', 2000],
  ['pl-PL', 'KWD', '2,000', 2000],
])('in %s an amount of %s typed as "%s" is %i', (locale, currency, typed, minor) => {
  expect(parseAmount(typed, currency, locale)).toBe(minor);
  expect(parseAmount(amountText(minor, currency, locale), currency, locale)).toBe(minor);
});

test.each([
  ['pl-PL', 'PLN', '2.000'],
  ['pl-PL', 'PLN', '2,000'],
  ['en-GB', 'EUR', '2.000'],
  ['en-GB', 'EUR', '20,00,000'],
  ['en-GB', 'JPY', '20.50'],
  ['en-GB', 'EUR', '-5'],
  ['en-GB', 'EUR', '1e3'],
  ['en-GB', 'EUR', ''],
  ['en-GB', 'EUR', '9'.repeat(20)],
])('in %s an amount of %s typed as "%s" is not guessed at', (locale, currency, typed) => {
  expect(parseAmount(typed, currency, locale)).toBeUndefined();
});
