import type { Family } from '../api/contract/catalog';

export function minPrice(family: Family): number {
  return Math.min(...family.variants.map((v) => v.price));
}

export function totalStock(family: Family): number {
  return family.variants.reduce((sum, v) => sum + v.stock, 0);
}
