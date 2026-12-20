import { useState } from 'react';
import { Link } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { HoodMarker } from '@kovan/ds/components/Platform';
import { IssueFact, IssuePanel } from '@kovan/ds/components/Orders';
import { useToast } from '@kovan/ds/components/Overlay';
import type { IssueChoice, Order } from '../../api/contract/orders';
import { orders } from '../../api/orders';
import { emit } from '../../state/hood';
import type { PlatformEvent } from '../../state/hood';
import { useSettings } from '../../state/settings';
import { useT, useText } from '../../i18n';
import { ordersText } from '../../i18n/orders';

const DAY = 24 * 3600 * 1000;

type HoodEvent = Omit<PlatformEvent, 'id' | 'at'>;

const choiceEvents: Record<IssueChoice, HoodEvent> = {
  refund: { name: 'payment.refund_created', plain: { en: 'Refund for the missing item sent to Stripe', pl: 'Zlecono w Stripe zwrot za brakujący produkt' }, source: 'swarog', destination: 'stripe', path: ['shop', 'swarog', 'stripe'], proposed: false },
  wait: { name: 'erp.backorder_created', plain: { en: 'Odoo reserved the item from the next batch', pl: 'Odoo zarezerwowało produkt z następnej partii' }, source: 'swarog', destination: 'odoo', path: ['shop', 'swarog', 'odoo'], proposed: true },
  pay_rest: { name: 'payment.top_up_confirmed', plain: { en: 'Stripe confirmed the remaining amount', pl: 'Stripe potwierdził dopłatę' }, source: 'stripe', destination: 'swarog', path: ['shop', 'stripe', 'swarog'], proposed: true },
  cancel: { name: 'order.cancelled', plain: { en: 'Order cancelled, Odoo released the stock, Stripe refunds the money', pl: 'Zamówienie anulowane, Odoo zwolniło towar, Stripe zwraca pieniądze' }, source: 'swarog', destination: 'odoo', path: ['shop', 'swarog', 'odoo', 'stripe'], proposed: false },
};

export function IssueBlock({ order }: { order: Order }) {
  const tx = useText(ordersText).issue;
  const { money, date, pick } = useT();
  const hood = useSettings((s) => s.hood);
  const toast = useToast();
  const [busy, setBusy] = useState<IssueChoice | undefined>();

  const choose = async (choice: IssueChoice) => {
    setBusy(choice);
    try {
      await orders.resolveIssue?.(order.id, choice);
      emit({ ...choiceEvents[choice], payload: { order_id: order.id, choice } });
      const done = { refund: tx.doneRefund, wait: tx.doneWait, pay_rest: tx.donePayRest, cancel: tx.doneCancel }[choice];
      toast({ title: done, tone: 'success' });
    } catch {
      toast({ title: tx.failed, tone: 'danger' });
    } finally {
      setBusy(undefined);
    }
  };

  const action = (choice: IssueChoice, label: string, variant: 'primary' | 'secondary') => (
    <Button variant={variant} loading={busy === choice} disabled={busy !== undefined && busy !== choice} onClick={() => void choose(choice)}>
      {label}
    </Button>
  );

  if (order.issue === 'out_of_stock_after_payment') {
    const missing = order.lines.filter((l) => l.unavailable).map((l) => pick(l.name)).join(', ');
    if (order.issue_choice === 'wait') {
      return <IssuePanel tone="info" title={tx.oosWaitingTitle}>{tx.oosWaitingBody}</IssuePanel>;
    }
    return (
      <IssuePanel tone="warning" title={tx.oosTitle} actions={<>{action('refund', tx.oosRefund, 'primary')}{action('wait', tx.oosWait, 'secondary')}</>}>
        {tx.oosBody(missing)}
      </IssuePanel>
    );
  }

  if (order.issue === 'late_payment_revived') {
    return <IssuePanel tone="info" title={tx.lateTitle}>{tx.lateBody}</IssuePanel>;
  }

  if (order.issue === 'refund_in_progress') {
    const refundEntry = [...order.history].reverse().find((h) => h.technical.includes('refund'));
    const expected = (refundEntry?.at ?? order.placed_at) + 5 * DAY;
    return (
      <IssuePanel
        tone="info"
        title={tx.refundTitle}
        facts={
          <>
            <HoodMarker on={hood} label="stripe.refund">
              <IssueFact label={tx.refundAmount} value={money(order.totals.amount_refunded)} />
            </HoodMarker>
            <IssueFact label={tx.refundBy} value={date(expected)} />
          </>
        }
        actions={order.return_id ? <Link to={`/account/returns/${order.return_id}`} className={buttonClass({ variant: 'secondary' })}>{tx.refundReturn}</Link> : undefined}
      >
        {tx.refundBody}
      </IssuePanel>
    );
  }

  if (order.issue === 'amount_mismatch') {
    const received = order.payment.amount_received ?? order.totals.amount_paid;
    const due = order.totals.amount_due;
    return (
      <IssuePanel
        tone="warning"
        title={tx.mismatchTitle}
        facts={
          <>
            <HoodMarker on={hood} label="stripe.payment_intent.amount_received">
              <IssueFact label={tx.received} value={money(received)} />
            </HoodMarker>
            <IssueFact label={tx.dueLabel} value={money(due)} />
            <IssueFact label={tx.missing} value={money(Math.max(0, due - received))} tone="warning" />
          </>
        }
        actions={<>{action('pay_rest', tx.payRest, 'primary')}{action('cancel', tx.cancelRefund, 'secondary')}</>}
      >
        {tx.mismatchBody}
      </IssuePanel>
    );
  }

  if (order.state === 'chargeback') return <IssuePanel tone="danger" title={tx.chargebackTitle}>{tx.chargebackBody}</IssuePanel>;
  if (order.state === 'cancelled') {
    return (
      <IssuePanel tone="neutral" title={tx.cancelledTitle} actions={<Link to="/products" className={buttonClass({ variant: 'secondary' })}>{tx.cancelledAction}</Link>}>
        {tx.cancelledBody}
      </IssuePanel>
    );
  }
  if (order.state === 'refunded') {
    return <IssuePanel tone="success" title={tx.refundedTitle}>{tx.refundedBody(money(order.totals.amount_refunded))}</IssuePanel>;
  }
  if (order.state === 'pending') return <IssuePanel tone="info" title={tx.pendingTitle}>{tx.pendingBody}</IssuePanel>;
  return null;
}
