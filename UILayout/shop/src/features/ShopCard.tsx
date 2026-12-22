import type { ReactNode } from 'react';
import { Link } from 'react-router';
import { ProductRow } from '@kovan/ds/components/Browse';
import { ProductCard, StockIndicator } from '@kovan/ds/components/Product';
import type { SilhouetteShape } from '@kovan/ds/components/Product';
import { useStock } from './stock';

export interface ShopCardProps {
  to: string;
  name: string;
  /** Replaces the plain name, to mark search terms. */
  nameNode?: ReactNode;
  subtitle: string;
  shape: SilhouetteShape;
  /** The card layout's picture. */
  image?: { src: string; alt: string };
  price: ReactNode;
  stock: number;
  badge?: string;
  reason?: string;
  actions?: ReactNode;
  layout?: 'card' | 'row';
}

/** A product card or row from plain values: it knows no catalogue. */
export function ShopCard({ to, name, nameNode, subtitle, shape, image, price, stock, badge, reason, actions, layout = 'card' }: ShopCardProps) {
  const level = useStock()(stock);
  const stockNode = <StockIndicator tone={level.tone} label={level.label} />;

  if (layout === 'row') {
    return (
      <ProductRow
        name={name}
        nameNode={nameNode}
        subtitle={subtitle}
        shape={shape}
        badge={badge}
        reason={reason}
        price={price}
        stock={stockNode}
        actions={actions}
        link={(children, className) => (
          <Link to={to} className={className}>
            {children}
          </Link>
        )}
      />
    );
  }

  return (
    <ProductCard
      name={name}
      subtitle={subtitle}
      shape={shape}
      image={image}
      badge={badge}
      reason={reason}
      price={price}
      stock={stockNode}
      actions={actions}
      link={(children: ReactNode, className) => (
        <Link to={to} className={className}>
          {nameNode ? <h3 className="type-title">{nameNode}</h3> : children}
        </Link>
      )}
    />
  );
}
