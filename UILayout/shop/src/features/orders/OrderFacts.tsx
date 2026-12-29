import type { ReactNode } from 'react';
import { Panel } from '@kovan/ds/components/Account';
import { Tag } from '@kovan/ds/components/Feedback';
import { HoodMarker } from '@kovan/ds/components/Platform';
import { ImageSlot } from '@kovan/ds/components/Product';
import type { Order } from '../../api/contract/orders';
import { findVariantSync } from '../../api/catalog';
import { useSettings } from '../../state/settings';
import { useT, useText } from '../../i18n';
import { cartMoreText } from '../../i18n/cartMore';
import { ordersText } from '../../i18n/orders';

function Row({ label, value, strong = false }: { label: string; value: ReactNode; strong?: boolean }) {
  return (
    <div className={strong ? 'flex justify-between gap-4 border-t-hairline border-line pt-3 type-title' : 'flex justify-between gap-4 type-body'}>
      <dt className={strong ? undefined : 'text-muted'}>{label}</dt>
      <dd className="tabular-nums">{value}</dd>
    </div>
  );
}

export function OrderLines({ order }: { order: Order }) {
  const tx = useText(ordersText);
  const { pick, money } = useT();
  return (
    <Panel title={tx.lines} level={2}>
      <ul className="flex flex-col gap-5">
        {order.lines.map((line) => (
          <li key={line.product_id} className="flex gap-4">
            <div className="w-16 shrink-0">
              <ImageSlot shape={findVariantSync(line.product_id)?.family.shape ?? 'tool'} alt={pick(line.name)} />
            </div>
            <div className="flex min-w-0 flex-1 flex-col gap-1">
              <p className="type-title">{pick(line.name)}</p>
              <p className="type-small text-muted">{pick(line.detail)}</p>
              <div className="flex flex-wrap gap-2">
                {line.engraving ? <Tag>{tx.engraving(line.engraving)}</Tag> : null}
                {line.gift_wrap ? <Tag>{tx.giftWrap}</Tag> : null}
              </div>
            </div>
            <div className="flex flex-col items-end gap-1 text-right">
              <span className="type-title tabular-nums">{money(line.unit_price * line.quantity)}</span>
              <span className="type-small text-muted">
                {tx.qty(line.quantity)} × {money(line.unit_price)}
              </span>
            </div>
          </li>
        ))}
      </ul>
    </Panel>
  );
}

export function OrderTotals({ order }: { order: Order }) {
  const tx = useText(ordersText);
  const { money, date } = useT();
  const hood = useSettings((s) => s.hood);
  const more = useText(cartMoreText);
  const t = order.totals;
  const byCard = t.gift_card === t.amount_due;
  const p = order.payment;
  return (
    <div className="flex flex-col gap-6">
      <Panel title={tx.totals} level={2}>
        <dl className="flex flex-col gap-2">
          <Row label={tx.linesTotal} value={money(t.lines_total)} />
          {t.discount > 0 ? <Row label={tx.discount} value={`−${money(t.discount)}`} /> : null}
          <Row label={tx.deliveryCost} value={t.delivery === 0 ? tx.free : money(t.delivery)} />
          <Row label={tx.due} value={money(t.amount_due)} strong />
          {t.gift_card ? <Row label={more.fromGiftCard} value={money(t.gift_card)} /> : null}
          <Row label={tx.paid} value={money(t.amount_paid)} />
          {t.amount_refunded > 0 ? <Row label={tx.refunded} value={money(t.amount_refunded)} /> : null}
        </dl>
      </Panel>
      <HoodMarker on={hood} label="stripe.payment_intent">
        <Panel title={tx.payment} level={2}>
          <div className="flex flex-col gap-2">
            <p className="type-title">{byCard ? more.paidByGiftCard : tx.method[p.method]}</p>
            <p className={p.failure ? 'type-small text-danger' : 'type-small text-muted'}>
              {p.failure ? tx.paymentDeclined : p.confirmed_at ? tx.paymentConfirmed(date(p.confirmed_at)) : tx.paymentWaiting}
            </p>
            {p.provider_ref && !byCard ? (
              <p className="type-small text-muted">
                {tx.paymentRef}: <span className="type-mono">{p.provider_ref}</span>
              </p>
            ) : null}
          </div>
        </Panel>
      </HoodMarker>
    </div>
  );
}

export function OrderAddress({ order }: { order: Order }) {
  const tx = useText(ordersText);
  const { date } = useT();
  const a = order.address;
  const g = order.gift;
  return (
    <div className="grid gap-6 md:grid-cols-2">
      <Panel title={tx.address} level={2}>
        <address className="flex flex-col not-italic type-body">
          <span className="font-semibold">{a.name}</span>
          {a.company ? <span>{a.company}</span> : null}
          <span>{a.line1}</span>
          {a.line2 ? <span>{a.line2}</span> : null}
          <span>
            {a.postcode} {a.city}
          </span>
          <span className="text-muted">{a.phone}</span>
          {a.vat_id ? <span className="type-small text-muted">NIP {a.vat_id}</span> : null}
        </address>
      </Panel>
      {g ? (
        <Panel title={tx.gift} level={2}>
          <dl className="flex flex-col gap-2">
            {g.message ? <Row label={tx.giftMessage} value={`„${g.message}”`} /> : null}
            {g.deliver_on ? <Row label={tx.giftDeliverOn} value={date(g.deliver_on)} /> : null}
            {g.recipient ? <Row label={tx.giftRecipient} value={`${g.recipient.name}, ${g.recipient.city}`} /> : null}
            {g.hide_prices ? <p className="type-small text-muted">{tx.giftHidePrices}</p> : null}
          </dl>
        </Panel>
      ) : null}
    </div>
  );
}

export function OrderHistoryList({ order }: { order: Order }) {
  const tx = useText(ordersText);
  const { pick, date } = useT();
  const hood = useSettings((s) => s.hood);
  const entries = [...order.history].sort((a, b) => b.at - a.at);
  return (
    <Panel title={tx.history} level={2}>
      <ol className="flex flex-col gap-3">
        {entries.map((h, i) => (
          <li key={`${h.at}-${i}`} className="flex flex-wrap items-baseline justify-between gap-x-4 gap-y-1">
            <span className="type-body">{pick(h.label)}</span>
            <span className="flex items-baseline gap-3">
              {hood ? <span className="type-mono text-accent">{h.technical}</span> : null}
              <time className="type-small text-muted" dateTime={new Date(h.at).toISOString()}>
                {date(h.at)}
              </time>
            </span>
          </li>
        ))}
      </ol>
    </Panel>
  );
}
