/** What went wrong with an order, and what its customer can choose about it. */
import { useEffect, useRef, useState } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { Banner } from '@kovan/ds/components/Feedback';
import { IssueFact, IssuePanel } from '@kovan/ds/components/Orders';
import { Modal } from '@kovan/ds/components/Overlay';
import { useI18n, useText } from '../i18n/core';
import { Refused } from './account/api';
import { wasPaid } from './checkout/settle';
import type { ShipmentRead } from './OrderHistory';
import { chooseOnProblem } from './orders';
import type { LiveOrder, ProblemChoice } from './orders';
import { problemText } from './problemText';
import { usePress } from './usePress';

/** What the last press came to, when it was not taken. `later`: it may have been. */
type Told = { kind: 'changed'; word: string } | { kind: 'later'; choice: ProblemChoice };

export function OrderProblem({ order, userId, shipment, again }: { order: LiveOrder; userId: string; shipment: ShipmentRead; again: () => void }) {
  const x = useText(problemText);
  const { moneyIn } = useI18n();
  const { busy, press } = usePress();
  const [pressed, setPressed] = useState<ProblemChoice>();
  const [asking, setAsking] = useState(false);
  const [told, setTold] = useState<Told>();
  /** The order as it was when a choice was taken: until it is read again, it does not know of the choice. */
  const [takenOn, setTakenOn] = useState<LiveOrder>();
  const latest = useRef(order);
  latest.current = order;
  const area = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (told || takenOn) area.current?.focus();
  }, [told, takenOn]);

  const status = shipment.shipment?.status;
  const standing = order.state === 'paid' && !order.refunding && (shipment.shipment !== undefined || shipment.failed) && status !== 'shipped' && status !== 'delivered';
  const short = standing && order.attention.includes('out_of_stock');
  const late = standing && !short && order.attention.includes('paid_after_cancel');
  const refundAsked = order.state === 'paid' && order.stockChoice === 'refund';
  const waits = order.stockChoice === 'wait';

  const unpaid = !wasPaid(order);
  const held = unpaid ? order.mismatched.filter((payment) => payment.state === 'held').length : 0;
  // An older server marks the order and lists no payment.
  const mismatch = order.mismatched.length > 0 || (order.attention.includes('payment_mismatch') && order.state !== 'refunded' && order.state !== 'chargeback');

  const taken = takenOn === order;
  const offers = (choice: ProblemChoice) => !taken && (choice === 'return_mismatched' ? held > 0 : short && order.openStockChoices.includes(choice));
  const paid = moneyIn(order.total, order.currency);

  function choose(choice: ProblemChoice) {
    if (busy) return;
    setAsking(false);
    setPressed(choice);
    setTold(undefined);
    void press(
      () => chooseOnProblem(order.id, choice, userId),
      () => {
        setTakenOn(latest.current);
        again();
      },
      (error) => {
        if (error instanceof Refused && error.status === 409) {
          setTold({ kind: 'changed', word: error.reason.split(': ')[0]! });
          shipment.reload();
        } else setTold({ kind: 'later', choice });
        again();
      },
    );
  }

  const button = (choice: ProblemChoice, label: string, onClick: () => void) =>
    offers(choice) && (
      <Button variant="secondary" loading={busy && pressed === choice} disabled={busy && pressed !== choice} onClick={onClick}>
        {label}
      </Button>
    );
  // Once the order says that the choice was taken, or that it cannot be, there is nothing to send again.
  const notice =
    told?.kind === 'changed'
      ? { title: x.changedTitle, body: Object.hasOwn(x.changed, told.word) ? x.changed[told.word] : x.changedOther }
      : told && offers(told.choice)
        ? { title: x.laterTitle, body: x.laterBody }
        : undefined;
  if (!notice && !taken && !short && !late && !refundAsked && !mismatch) return null;

  return (
    <div ref={area} tabIndex={-1} className="focus-ring flex flex-col gap-4 rounded-skin">
      {notice && (
        <Banner tone="warning" title={notice.title}>
          {notice.body}
        </Banner>
      )}
      {taken && (
        <p role="status" className="type-small text-muted">
          {x.taken}
        </p>
      )}
      {short && !refundAsked && (
        <IssuePanel
          tone={waits ? 'info' : 'warning'}
          title={waits ? x.waitingTitle : x.shortTitle}
          actions={
            (offers('wait') || offers('refund')) && (
              <>
                {button('wait', x.wait, () => choose('wait'))}
                {button('refund', x.refund, () => setAsking(true))}
              </>
            )
          }
        >
          {waits ? x.waitingBody : x.shortBody} {offers('refund') && (waits ? x.waitingOffer : offers('wait') && x.shortOffer)}
        </IssuePanel>
      )}
      {refundAsked && (
        <IssuePanel tone="info" title={x.refundTitle}>
          {x.refundBody(paid)}
        </IssuePanel>
      )}
      {late && !refundAsked && (
        <IssuePanel tone="info" title={x.lateTitle}>
          {x.lateBody}
        </IssuePanel>
      )}
      {mismatch && (
        <IssuePanel
          tone={held > 0 ? 'warning' : 'info'}
          title={x.mismatchTitle}
          facts={order.mismatched.length > 0 && order.mismatched.map((payment, at) => <IssueFact key={at} label={x.mismatchState[payment.state]} value={moneyIn(payment.amount, payment.currency)} />)}
          actions={button('return_mismatched', x.mismatchReturn(held), () => choose('return_mismatched'))}
        >
          {unpaid ? x.mismatchUnpaid : x.mismatchPaid} {offers('return_mismatched') && x.mismatchOffer(held)} {offers('return_mismatched') && order.payable && x.mismatchPayable}{' '}
          {order.mismatched.some((payment) => payment.state === 'asked') && x.mismatchAsked}
        </IssuePanel>
      )}
      <Modal
        open={asking && offers('refund')}
        onClose={() => setAsking(false)}
        title={x.askTitle}
        closeLabel={x.close}
        footer={
          <>
            <Button variant="ghost" onClick={() => setAsking(false)}>
              {x.askCancel}
            </Button>
            <Button variant="danger" onClick={() => choose('refund')}>
              {x.askConfirm(paid)}
            </Button>
          </>
        }
      >
        <p>{x.askBody(paid)}</p>
        <p className="font-semibold">{x.askFinal}</p>
      </Modal>
    </div>
  );
}
