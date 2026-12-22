import { Highlight } from '@kovan/ds/components/Browse';
import { Price } from '@kovan/ds/components/Product';
import type { Family } from '../api/contract/catalog';
import { useT, useText } from '../i18n';
import { browseText } from '../i18n/browse';
import { minPrice, totalStock } from '../lib/family';
import { fold } from '../lib/fold';
import { QuickActions } from './browse/QuickActions';
import { usePrice } from './priceStock';
import { ShopCard } from './ShopCard';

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
  const price = usePrice();
  const cheapest = family.variants.find((v) => v.price === minPrice(family)) ?? family.variants[0]!;
  const many = family.variants.length > 1;
  const onSale = cheapest.was_price !== undefined && cheapest.was_price > cheapest.price;
  const view = price(cheapest.price, onSale ? cheapest.was_price : undefined, onSale ? cheapest.lowest_30d : undefined);
  const percent = onSale ? Math.round((1 - cheapest.price / cheapest.was_price!) * 100) : 0;
  const name = pick(family.name);
  const marks = (terms ?? []).map(fold).filter((term) => term.length > 1);

  return (
    <ShopCard
      to={`/product/${family.id}`}
      name={name}
      nameNode={marks.length > 0 ? <Highlight text={name} terms={marks} /> : undefined}
      subtitle={pick(family.tagline)}
      shape={family.shape}
      badge={percent > 0 ? text.quick.sale(percent) : family.badge ? pick(family.badge) : undefined}
      reason={reason}
      price={<Price amount={many ? `${t.product.from} ${view.amount}` : view.amount} was={view.was} secondary={view.secondary} lowest30={view.lowest30} />}
      stock={totalStock(family)}
      actions={quick ? <QuickActions family={family} /> : undefined}
      layout={layout}
    />
  );
}
