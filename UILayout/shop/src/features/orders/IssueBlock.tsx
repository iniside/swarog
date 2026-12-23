import { useState } from 'react';
import { Link } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { HoodMarker } from '@kovan/ds/components/Platform';
import { IssueFact, IssuePanel } from '@kovan/ds/components/Orders';
import { Modal, useToast } from '@kovan/ds/components/Overlay';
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
  refund: { name: 'payment.refund_created', plain: { en: 'Refund for the whole order sent to Stripe', pl: 'Zlecono w Stripe zwrot za całe zamówienie' }, source: 'swarog', destination: 'stripe', path: ['shop', 'swarog', 'stripe'], proposed: false },
  wait: { name: 'order.stock_choice_recorded', plain: { en: 'The shop recorded that the customer waits', pl: 'Sklep zapisał, że klient czeka' }, source: 'shop', destination: 'swarog', path: ['shop', 'swarog'], proposed: false },
  return_mismatched: { name: 'payment.refund_created', plain: { en: 'Return of the mismatched payment sent to Stripe', pl: 'Zlecono w Stripe zwrot niezgodnej płatności' }, source: 'swarog', destination: 'stripe', path: ['shop', 'swarog', 'stripe'], proposed: false },
};

export function IssueBlock({ order }: { order: Order }) {
  const tx = useText(ordersText).issue;
  const { money, date } = useT();
  const hood = useSettings((s) => s.hood);
  const toast = useToast();
  const [busy, setBusy] = useState<IssueChoice | undefined>();
  const [asking, setAsking] = useState(false);

  const choose = async (choice: IssueChoice) => {
    setAsking(false);
    setBusy(choice);
    try {
      await orders.resolveIssue?.(order.id, choice);
      emit({ ...choiceEvents[choice], payload: { order_id: order.id, choice } });
      const done = { refund: tx.doneRefund, wait: tx.doneWait, return_mismatched: tx.doneReturn }[choice];
      toast({ title: done, tone: 'success' });
    } catch {
      toast({ title: tx.failed, tone: 'danger' });
    } finally {
      setBusy(undefined);
    }
  };

  const action = (choice: IssueChoice, label: string, onClick: () => void = () => void choose(choice)) => (
    <Button variant="secondary" loading={busy === choice} disabled={busy !== undefined && busy !== choice} onClick={onClick}>
      {label}
    </Button>
  );

  if (order.issue === 'out_of_stock_after_payment') {
    const waits = order.issue_choice === 'wait';
    const paid = money(order.totals.amount_paid);
    return (
      <>
        <IssuePanel
          tone={waits ? 'info' : 'warning'}
          title={waits ? tx.oosWaitingTitle : tx.oosTitle}
          actions={<>{!waits && action('wait', tx.oosWait)}{action('refund', tx.oosRefund, () => setAsking(true))}</>}
        >
          {waits ? tx.oosWaitingBody : tx.oosBody}
        </IssuePanel>
        <Modal
          open={asking}
          onClose={() => setAsking(false)}
          title={tx.askTitle}
          closeLabel={tx.askClose}
          footer={
            <>
              <Button variant="ghost" onClick={() => setAsking(false)}>{tx.askCancel}</Button>
              <Button variant="danger" onClick={() => void choose('refund')}>{tx.askConfirm(paid)}</Button>
            </>
          }
        >
          <p>{tx.askBody(paid)}</p>
          <p className="font-semibold">{tx.askFinal}</p>
        </Modal>
      </>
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
            {order.return_id && <IssueFact label={tx.refundBy} value={date(expected)} />}
          </>
        }
        actions={order.return_id ? <Link to={`/account/returns/${order.return_id}`} className={buttonClass({ variant: 'secondary' })}>{tx.refundReturn}</Link> : undefined}
      >
        {tx.refundBody}
      </IssuePanel>
    );
  }

  if (order.issue === 'amount_mismatch') {
    const asked = order.issue_choice === 'return_mismatched';
    return (
      <IssuePanel
        tone={asked ? 'info' : 'warning'}
        title={tx.mismatchTitle}
        facts={
          <>
            <HoodMarker on={hood} label="stripe.payment_intent.amount_received">
              <IssueFact label={asked ? tx.returnAsked : tx.received} value={money(order.payment.amount_received ?? order.totals.amount_paid)} />
            </HoodMarker>
            <IssueFact label={tx.dueLabel} value={money(order.totals.amount_due)} />
          </>
        }
        actions={!asked && action('return_mismatched', tx.returnPayment)}
      >
        {asked ? tx.mismatchAskedBody : tx.mismatchBody}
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
