import { OrderSummary } from '@kovan/ds/components/Commerce';
import type { SummaryRow } from '@kovan/ds/components/Commerce';
import { Icon } from '@kovan/ds/icons';
import { ImageSlot } from '@kovan/ds/components/Product';
import { findVariantSync } from '../../api/catalog';
import type { CheckoutSession } from '../../api/contract/checkout';
import { useT, useText } from '../../i18n';
import { checkoutText } from '../../i18n/checkout';
import { checkoutQuote, reservableItems } from '../../state/checkout';
import { useGiftRows } from './useGiftRows';

export function SummaryPanel({ session, delivery }: { session: CheckoutSession; delivery?: number }) {
  const x = useText(checkoutText);
  const { pick, money, unit, net } = useT();
  const giftRows = useGiftRows();
  const deliveryPrice = delivery ?? session.delivery?.price;
  const q = checkoutQuote(session, deliveryPrice ?? 0);
  const show = (minor: number) => money(session.b2b ? net(minor) : minor);
  const items = reservableItems(session);

  const rows: SummaryRow[] = [{ label: x.summary.lines, value: show(q.lines_total) }];
  for (const adj of q.adjustments) {
    if (adj.code === 'services') rows.push({ label: x.summary.services, value: show(adj.amount) });
    else rows.push({ label: adj.code === 'promo' && session.promo ? `${x.summary.promo} ${session.promo.toUpperCase()}` : x.summary.promo, value: show(adj.amount), tone: 'discount' });
  }
  rows.push({
    label: x.summary.delivery,
    value: deliveryPrice === undefined ? x.summary.later : deliveryPrice === 0 ? x.summary.free : show(deliveryPrice),
    tone: deliveryPrice === undefined ? 'muted' : deliveryPrice === 0 ? 'discount' : 'default',
  });

  return (
    <div className="flex flex-col gap-4">
      <OrderSummary
        title={x.summary.title}
        rows={rows}
        totalLabel={x.summary.total}
        total={show(q.amount_due)}
        totalNote={session.b2b ? x.summary.net : x.summary.vat}
        after={giftRows(q.amount_due, q.gift_card)}
        footer={
          <div className="flex flex-col gap-4">
            <details className="group" open>
              <summary className="focus-ring type-small flex min-h-11 cursor-pointer list-none items-center justify-between gap-2 rounded-sm text-muted">
                {x.summary.items(items.reduce((s, i) => s + i.quantity, 0))}
                <Icon name="plus" size="sm" className="transition motion-strike duration-quick group-open:rotate-45" />
              </summary>
              <ul className="flex flex-col gap-3 pt-2">
                {items.map((item) => {
                  const found = findVariantSync(item.product_id);
                  if (!found) return null;
                  const { family, variant } = found;
                  const detail = family.axes
                    .map((a) => a.options.find((o) => o.value === variant.options[a.id]))
                    .filter((o) => o !== undefined)
                    .map((o) => pick(o.label))
                    .join(' · ');
                  return (
                    <li key={item.product_id} className="flex items-center gap-3">
                      <div className="relative w-14 shrink-0">
                        <ImageSlot shape={family.shape} alt="" />
                        <span className="type-caption absolute -right-2 -top-2 flex size-6 items-center justify-center rounded-pill bg-text text-ground tabular-nums">
                          {item.quantity}
                        </span>
                      </div>
                      <div className="flex min-w-0 flex-1 flex-col">
                        <span className="type-small truncate font-semibold">{pick(family.name)}</span>
                        {detail ? <span className="type-caption truncate text-muted">{detail}</span> : null}
                        {item.engraving ? <span className="type-caption truncate text-muted">“{item.engraving}”</span> : null}
                      </div>
                      <span className="type-small tabular-nums">{show(unit(variant.price, item.quantity) * item.quantity)}</span>
                    </li>
                  );
                })}
              </ul>
            </details>
            {session.gift ? (
              <p className="type-small flex items-start gap-2 rounded-sm bg-raised p-3 text-muted">
                <Icon name="sparkles" size="sm" className="mt-1 text-accent" />
                <span>{x.summary.hidden}</span>
              </p>
            ) : null}
          </div>
        }
      />
    </div>
  );
}
