import { describe, expect, it } from 'vitest';
import { families, services } from '../src/api/mock/seed/catalog';
import { seedLine } from '../src/api/mock/seed/orders';
import { paidForPiece, returnable } from '../src/features/returns/policy';
import { quote } from '../src/state/cart';

const knife = seedLine(families.find((one) => one.engravable)!.variants[0]!.product_id, 2, { engraving: 'KOVAN', gift_wrap: true });

describe('extras in the mock shop', () => {
  it('cost their price for every piece', () => {
    const { engraving, gift_wrap: wrap } = services;
    const { adjustments } = quote([{ product_id: knife.product_id, quantity: 2, engraving: 'KOVAN', gift_wrap: true }], undefined);
    expect(adjustments).toEqual([{ code: 'services', amount: 2 * (engraving.price + wrap.price) }]);
    expect(paidForPiece(knife)).toBe(knife.unit_price + engraving.price + wrap.price);
  });

  it('let an engraved piece come back only for a fault', () => {
    expect(['damaged', 'wrong_item', 'not_as_described'].every((reason) => returnable(knife, reason))).toBe(true);
    expect(['', 'changed_mind', 'too_small', 'too_large', 'other'].some((reason) => returnable(knife, reason))).toBe(false);
    expect(returnable({ ...knife, engraving: undefined }, 'changed_mind')).toBe(true);
  });
});
