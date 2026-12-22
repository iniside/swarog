import { expect, test } from 'vitest';
import { formatMoney } from '../src/lib/money';

const nbsp = String.fromCharCode(160);

test('money is formatted in its own currency and minor units', () => {
  expect(formatMoney(123456, 'EUR', 'en-GB')).toBe('€1,234.56');
  expect(formatMoney(1234, 'JPY', 'en-GB')).toBe('JP¥1,234');
  // HUF has two ISO minor units but is shown without decimals.
  expect(formatMoney(1299000, 'HUF', 'en-GB')).toBe(`HUF${nbsp}12,990`);
  expect(formatMoney(1234567, 'BHD', 'en-GB')).toBe(`BHD${nbsp}1,234.567`);
  expect(formatMoney(123456, 'PLN', 'pl-PL')).toBe(`1234,56${nbsp}zł`);
});
