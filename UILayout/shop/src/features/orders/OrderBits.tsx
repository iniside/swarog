import { useNavigate } from 'react-router';
import { StatusPill, Tag } from '@kovan/ds/components/Feedback';
import type { Tone } from '@kovan/ds/components/Feedback';
import { ImageSlot } from '@kovan/ds/components/Product';
import { useToast } from '@kovan/ds/components/Overlay';
import { Icon } from '@kovan/ds/icons';
import type { Order, OrderState, ShipmentState } from '../../api/contract/orders';
import { findVariantSync } from '../../api/catalog';
import { useCart } from '../../state/cart';
import { emit } from '../../state/hood';
import { useT, useText } from '../../i18n';
import { ordersText } from '../../i18n/orders';

export const stateTone: Record<OrderState, Tone> = {
  pending: 'warning',
  paid: 'info',
  fulfilled: 'success',
  refunded: 'neutral',
  chargeback: 'danger',
  cancelled: 'neutral',
};

export const shipmentTone: Record<ShipmentState, Tone> = {
  awaiting: 'neutral',
  shipped: 'accent',
  delivered: 'success',
  cancelled: 'danger',
};

export function showsShipment(order: Order) {
  return order.shipment.state === 'cancelled' || order.state === 'paid' || order.state === 'fulfilled';
}

export function ShipmentPill({ order }: { order: Order }) {
  const tx = useText(ordersText);
  const { state, parcel } = order.shipment;
  if (parcel) return <StatusPill tone={parcel === 'ready_to_collect' ? 'accent' : 'warning'} label={tx.parcel[parcel].title} />;
  return <StatusPill tone={shipmentTone[state]} label={tx.shipment[state]} live={state === 'shipped'} />;
}

export function OrderPills({ order }: { order: Order }) {
  const tx = useText(ordersText);
  return (
    <>
      <StatusPill tone={stateTone[order.state]} label={tx.state[order.state]} live={order.state === 'pending'} />
      {showsShipment(order) ? <ShipmentPill order={order} /> : null}
    </>
  );
}

export function OrderTags({ order }: { order: Order }) {
  const tx = useText(ordersText);
  return (
    <>
      {order.placed_by_agent ? (
        <Tag className="gap-1">
          <Icon name="agent" size="xs" />
          {tx.byAgent}
        </Tag>
      ) : null}
      {order.company_id ? (
        <Tag className="gap-1">
          <Icon name="company" size="xs" />
          {tx.company}
        </Tag>
      ) : null}
    </>
  );
}

export function OrderThumbs({ order, max = 4 }: { order: Order; max?: number }) {
  const { pick } = useT();
  const tx = useText(ordersText);
  const shown = order.lines.slice(0, max);
  const rest = order.lines.length - shown.length;
  const count = order.lines.reduce((sum, l) => sum + l.quantity, 0);
  return (
    <ul aria-label={tx.items(count)} className="flex items-center gap-2">
      {shown.map((line) => (
        <li key={line.product_id} className="w-12">
          <ImageSlot shape={findVariantSync(line.product_id)?.family.shape ?? 'tool'} alt={pick(line.name)} className="w-12" />
        </li>
      ))}
      {rest > 0 ? (
        <li className="flex size-12 items-center justify-center rounded-skin bg-raised type-small text-muted" aria-hidden="true">
          +{rest}
        </li>
      ) : null}
      <li className="type-small text-muted">{tx.items(count)}</li>
    </ul>
  );
}

export function useReorder() {
  const toast = useToast();
  const tx = useText(ordersText);
  const { pick } = useT();
  const navigate = useNavigate();
  return (order: Order) => {
    const add = useCart.getState().add;
    const problems: string[] = [];
    let added = 0;
    for (const line of order.lines) {
      const result = add(line.product_id, line.quantity, { engraving: line.engraving, gift_wrap: line.gift_wrap });
      if (result.ok) {
        added += 1;
        continue;
      }
      const name = pick(line.name);
      problems.push(result.reason === 'stock' ? tx.reorderStock(name) : result.reason === 'source' ? tx.reorderSource(name) : tx.reorderGone(name));
    }
    emit({
      name: 'cart.reorder',
      plain: { en: 'Items from a past order went back into the cart, stock checked live', pl: 'Produkty z dawnego zamówienia wróciły do koszyka, stan sprawdzony na żywo' },
      source: 'shop',
      destination: 'odoo',
      path: ['shop', 'swarog', 'odoo'],
      payload: { order_id: order.id, added, refused: order.lines.length - added },
      proposed: false,
    });
    toast({
      title: added === 0 ? tx.reorderNone : tx.reorderAdded(added, order.lines.length),
      body: problems.length ? problems.join('. ') : undefined,
      tone: added === 0 ? 'warning' : problems.length ? 'info' : 'success',
      actionLabel: added > 0 ? tx.viewCart : undefined,
      onAction: added > 0 ? () => navigate('/cart') : undefined,
    });
  };
}
