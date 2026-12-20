import type { ReactNode } from 'react';
import { Link } from 'react-router';
import { Highlight, ProductRow } from '@kovan/ds/components/Browse';
import { Price, ProductCard, StockIndicator } from '@kovan/ds/components/Product';
import { fold } from '../api/browse';
import { minPrice, totalStock } from '../api/catalog';
import type { Family } from '../api/contract/catalog';
import { useT, useText } from '../i18n';
import { browseText } from '../i18n/browse';
import { QuickActions } from './browse/QuickActions';

export function useStock() {
  const { t } = useT();
  return (stock: number) =>
    stock === 0
      ? { tone: 'danger' as const, label: t.product.out }
      : stock <= 3
        ? { tone: 'warning' as const, label: t.product.low(stock) }
        : { tone: 'success' as const, label: t.product.inStock };
}

export function usePrice() {
  const { t, money, unit, net, b2b } = useT();
  return (gross: number, was?: number, lowest?: number) => {
    const price = unit(gross);
    return {
      amount: b2b ? t.product.net(money(net(price))) : money(price),
      secondary: b2b ? t.product.gross(money(price)) : undefined,
      was: was ? money(unit(was)) : undefined,
      lowest30: lowest ? t.product.lowest(money(unit(lowest))) : undefined,
    };
  };
}

export interface FamilyCardProps {
  family: Family;
  reason?: string;
  quick?: boolean;
  layout?: 'card' | 'row';
  terms?: string[];
}

export function FamilyCard({ family, reason, quick = false, layout = 'card', terms }: FamilyCardProps) {
  const { t, pick } = useT();
  const text = useText(browseText);
  const stock = useStock()(totalStock(family));
  const price = usePrice();
  const cheapest = family.variants.find((v) => v.price === minPrice(family)) ?? family.variants[0]!;
  const many = family.variants.length > 1;
  const onSale = cheapest.was_price !== undefined && cheapest.was_price > cheapest.price;
  const view = price(cheapest.price, onSale ? cheapest.was_price : undefined, onSale ? cheapest.lowest_30d : undefined);
  const percent = onSale ? Math.round((1 - cheapest.price / cheapest.was_price!) * 100) : 0;
  const badge = percent > 0 ? text.quick.sale(percent) : family.badge ? pick(family.badge) : undefined;
  const name = pick(family.name);
  const marks = (terms ?? []).map(fold).filter((term) => term.length > 1);
  const nameNode = marks.length > 0 ? <Highlight text={name} terms={marks} /> : undefined;
  const priceNode = <Price amount={many ? `${t.product.from} ${view.amount}` : view.amount} was={view.was} secondary={view.secondary} lowest30={view.lowest30} />;
  const stockNode = <StockIndicator tone={stock.tone} label={stock.label} />;
  const actions = quick ? <QuickActions family={family} /> : undefined;

  if (layout === 'row') {
    return (
      <ProductRow
        name={name}
        nameNode={nameNode}
        subtitle={pick(family.tagline)}
        shape={family.shape}
        badge={badge}
        reason={reason}
        price={priceNode}
        stock={stockNode}
        actions={actions}
        link={(children, className) => (
          <Link to={`/product/${family.id}`} className={className}>
            {children}
          </Link>
        )}
      />
    );
  }

  return (
    <ProductCard
      name={name}
      subtitle={pick(family.tagline)}
      shape={family.shape}
      badge={badge}
      reason={reason}
      price={priceNode}
      stock={stockNode}
      actions={actions}
      link={(children: ReactNode, className) => (
        <Link to={`/product/${family.id}`} className={className}>
          {nameNode ? <h3 className="type-title">{nameNode}</h3> : children}
        </Link>
      )}
    />
  );
}
