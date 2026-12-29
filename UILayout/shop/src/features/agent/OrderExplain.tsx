import { useEffect, useId, useState } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { Skeleton } from '@kovan/ds/components/Feedback';
import { AgentBlock, Thinking } from '@kovan/ds/components/AgentUI';
import { ApiError } from '../../api/error';
import type { Order } from '../../api/contract/orders';
import { orders } from '../../api/orders';
import { StateView } from '../../app/StateView';
import { useText, useT } from '../../i18n';
import { agentCareText } from '../../i18n/agentCare';
import type { ExplainCtx, HappenedKey, NextKey, TodoKey } from '../../i18n/agentCare';
import { useAsync } from '../../lib/useAsync';
import { openChat } from '../../state/chat';
import { emit } from '../../state/hood';
import { useStream, useThinking } from './useStream';

const DAY = 24 * 60 * 60 * 1000;

export function OrderExplain({ order_id }: { order_id: string }) {
  const x = useText(agentCareText).explain;
  const state = useAsync(() => orders.get(order_id), [order_id]);
  if (state.status === 'error' && state.error instanceof ApiError && state.error.kind === 'NotFound') return null;
  return (
    <StateView
      state={state}
      reload={state.reload}
      skeleton={
        <div role="status" aria-label={x.loading} className="flex flex-col gap-3 rounded-skin border-skin border-line p-4 md:p-6">
          <Skeleton className="h-6 w-1/3" />
          <Skeleton className="h-4 w-full" />
          <Skeleton className="h-4 w-5/6" />
          <Skeleton className="h-4 w-2/3" />
        </div>
      }
    >
      {(order) => <Explanation order={order} />}
    </StateView>
  );
}

function keysFor(order: Order): [HappenedKey, NextKey, TodoKey] {
  const chosen = !!order.issue_choice;
  switch (order.issue) {
    case 'out_of_stock_after_payment':
      return ['out_of_stock_after_payment', order.issue_choice === 'refund' ? 'oos_refund' : order.issue_choice === 'wait' ? 'oos_wait' : chosen ? 'chosen' : 'oos_open', chosen ? 'nothing' : 'oos_open'];
    case 'late_payment_revived':
      return ['late_payment_revived', 'revived', 'nothing'];
    case 'refund_in_progress':
      return ['refund_in_progress', 'refund_in_progress', 'refund'];
    case 'amount_mismatch':
      return ['amount_mismatch', chosen ? 'chosen' : 'mismatch_open', chosen ? 'nothing' : 'mismatch_open'];
    default:
      break;
  }
  switch (order.state) {
    case 'pending':
      return ['pending', 'pending', 'pending'];
    case 'refunded':
      return ['refunded', 'refunded', 'refund'];
    case 'chargeback':
      return ['chargeback', 'chargeback', 'chargeback'];
    case 'cancelled':
      return ['cancelled', 'cancelled', 'cancelled'];
    default: {
      const happened: HappenedKey = order.state === 'fulfilled' ? 'fulfilled' : 'paid';
      const s = order.shipment;
      if (s.state === 'delivered') return [happened, 'delivered', 'delivered'];
      if (s.state === 'cancelled') return [happened, 'ship_cancelled', 'nothing'];
      if (s.parcel === 'ready_to_collect') return [happened, 'parcel_ready', 'parcel_ready'];
      if (s.parcel === 'attempt_failed') return [happened, 'parcel_failed', 'parcel_failed'];
      if (s.parcel) return [happened, s.parcel === 'returned' ? 'parcel_returned' : 'parcel_returning', 'nothing'];
      if (s.state === 'shipped') return [happened, s.tracking_number ? 'shipped_tracking' : 'shipped_plain', 'nothing'];
      return [happened, 'awaiting', 'nothing'];
    }
  }
}

function Explanation({ order }: { order: Order }) {
  const x = useText(agentCareText).explain;
  const { pick, money, date, lang } = useT();
  const day = (ms: number) => new Intl.DateTimeFormat(lang === 'pl' ? 'pl-PL' : 'en-GB', { dateStyle: 'long' }).format(ms);
  const bodyId = useId();
  const [open, setOpen] = useState(true);

  const lastEvent = order.shipment.events.at(-1)?.at;
  const deliveredAt = order.shipment.state === 'delivered' ? (lastEvent ?? order.placed_at) : order.placed_at;
  const received = order.payment.amount_received ?? order.totals.amount_paid;
  const ctx: ExplainCtx = {
    number: order.number,
    placed: date(order.placed_at),
    items: order.lines.map((l) => (l.quantity > 1 ? `${pick(l.name)} × ${l.quantity}` : pick(l.name))).join(', '),
    due: money(order.totals.amount_due),
    paid: money(order.totals.amount_paid),
    refunded: money(order.totals.amount_refunded || order.totals.amount_paid),
    received: money(received),
    method: order.payment.method === 'blik' ? x.blik : x.card,
    confirmed: order.payment.confirmed_at ? date(order.payment.confirmed_at) : date(order.placed_at),
    carrier: order.shipment.carrier,
    tracking: order.shipment.tracking_number ?? '',
    eta: order.shipment.eta ? day(order.shipment.eta) : x.soon,
    delivered: day(deliveredAt),
    returnBy: day(deliveredAt + 30 * DAY),
  };
  const [h, n, d] = keysFor(order);
  const parts = [x.happenedText[h](ctx), x.nextText[n](ctx), x.todoText[d](ctx)];
  const headings = [x.happened, x.next, x.todo];

  const thinking = useThinking(order.id, 700);
  const full = parts.join('');
  const { shown, done } = useStream(full, !thinking);

  useEffect(() => {
    emit({
      name: 'agent.order_explained',
      plain: { en: 'The assistant read the order and explained it in plain words', pl: 'Asystent przeczytał zamówienie i wyjaśnił je prostymi słowami' },
      source: 'swarog',
      destination: 'shop',
      path: ['odoo', 'swarog', 'shop'],
      payload: { order_id: order.id, state: order.state, shipment: order.shipment.state, issue: order.issue ?? null, explained: [h, n, d] },
      proposed: true,
    });
  }, [order.id, order.state, order.shipment.state, order.issue, h, n, d]);

  let offset = 0;
  const slices = parts.map((p) => {
    const start = offset;
    offset += p.length;
    return shown.slice(start, start + p.length);
  });

  return (
    <AgentBlock
      title={x.title}
      badge={
        <Button variant="ghost" size="sm" aria-expanded={open} aria-controls={bodyId} onClick={() => setOpen((o) => !o)}>
          {open ? x.hide : x.show}
        </Button>
      }
    >
      <div id={bodyId} hidden={!open} className="flex flex-col gap-4">
        {thinking ? (
          <Thinking label={x.thinking} />
        ) : (
          <>
            <div aria-live="polite" aria-busy={!done} className="grid gap-4 md:grid-cols-3">
              {headings.map((heading, i) => (
                <div key={heading} className="flex flex-col gap-1">
                  <h3 className="type-caption text-muted">{heading}</h3>
                  <p className="type-body">{slices[i] || '\u00a0'}</p>
                </div>
              ))}
            </div>
            <div>
              <Button variant="secondary" size="sm" onClick={() => openChat(x.prefill(order.number))}>
                {x.followUp}
              </Button>
            </div>
          </>
        )}
      </div>
    </AgentBlock>
  );
}
