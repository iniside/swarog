import { expect, test } from 'vitest';
import { bundleAdjustment, findVariantSync } from '../src/api/catalog';
import { pieceGross } from '../src/features/b2b/pricing';
import { quote } from '../src/state/cart';

const saved = (items: { product_id: string; quantity: number }[]) => quote(items, undefined).adjustments.find((a) => a.code === 'bundle')?.amount ?? 0;

test('the mock cart takes off a set only when it is whole, once for each time it is', () => {
  const trio = ['chef-210-oak-satin', 'care-oil-50', 'sharpening'];
  const one = trio.map((product_id) => ({ product_id, quantity: 1 }));
  expect(saved(one.slice(0, 2))).toBe(0);
  const once = saved(one);
  expect(once).toBeLessThan(0);
  expect(saved([{ ...one[0]!, quantity: 3 }, ...one.slice(1)])).toBe(once);
  expect(saved(one.map((i) => ({ ...i, quantity: 2 })))).toBe(once * 2);
  // Rounded per piece, as the shop does.
  expect(bundleAdjustment(one, () => 1)[0]!.amount).toBe(-3);
});

test('the mock cart of a company takes the break its pieces reach, as the catalogue does', () => {
  const product_id = 'care-oil-50';
  const piece = (quantity: number, b2b = true) => quote([{ product_id, quantity }], undefined, 0, b2b).lines_total / quantity;
  const gross = findVariantSync(product_id)!.variant.price;
  expect(piece(9)).toBe(pieceGross(gross, 1));
  expect(piece(10)).toBe(Math.round(pieceGross(gross, 1) * 0.95));
  expect(piece(25)).toBe(Math.round(pieceGross(gross, 1) * 0.92));
  expect(piece(25, false)).toBe(gross);
});
