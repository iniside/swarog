import type { ReactNode } from 'react';
import { Link } from 'react-router';
import type { Family } from '../../../api/contract/catalog';
import { families } from '../../../api/mock/seed/catalog';
import { minPrice } from '../../../api/catalog';

export function fam(id: string): Family {
  return families.find((family) => family.id === id) ?? families[0]!;
}

export function priceOf(id: string): number {
  return minPrice(fam(id));
}

export function productLink(id: string) {
  return (children: ReactNode, className: string) => (
    <Link to={`/product/${id}`} className={className}>
      {children}
    </Link>
  );
}

export const roundUp = (minor: number, factor: number) => Math.round((minor * factor) / 1000) * 1000;
