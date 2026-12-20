import { useEffect, useMemo, useState } from 'react';
import { Link, useNavigate, useParams } from 'react-router';
import { useReducedMotion } from 'motion/react';
import { Check } from 'lucide-react';
import { buttonClass } from '@kovan/ds/components/Button';
import { ConfirmSeal } from '@kovan/ds/components/Checkout';
import { Banner, Countdown } from '@kovan/ds/components/Feedback';
import { HoodMarker } from '@kovan/ds/components/Platform';
import { cx } from '@kovan/ds/lib/cx';
import type { Order } from '../../api/contract/orders';
import { useOrderStore } from '../../api/orders';
import { Empty } from '../../app/StateView';
import { confirmText } from '../../features/checkout/textD';
import { useT, useText } from '../../i18n';
import { checkoutText } from '../../i18n/checkout';
import { ensureWebhook, useCheckoutById } from '../../state/checkout';
import { clock } from '../../state/clock';
import { useHood } from '../../state/hood';
import type { PlatformEvent } from '../../state/hood';
import { useSettings } from '../../state/settings';

type Phase = 'missing' | 'waiting' | 'paid' | 'declined' | 'mismatch' | 'cancelled' | 'other';

function phaseOf(order?: Order): Phase {
  if (!order) return 'missing';
  if (order.state === 'paid' || order.state === 'fulfilled') return 'paid';
  if (order.issue === 'amount_mismatch') return 'mismatch';
  if (order.state === 'cancelled') return 'cancelled';
  if (order.state !== 'pending') return 'other';
  return order.payment.failure ? 'declined' : 'waiting';
}

const STEPS = [
  { key: 'received', names: ['payment.webhook_received'] },
  { key: 'verified', names: ['payment.webhook_verified'] },
  { key: 'paid', names: ['order.paid', 'order.revived'] },
  { key: 'erp', names: ['erp.sale_order_created'] },
  { key: 'erpOk', names: ['erp.sale_order_confirmed'] },
  { key: 'mail', names: ['notification.order_confirmed'] },
] as const;

function aboutOrder(event: PlatformEvent, orderId: string) {
  const payload = event.payload;
  return typeof payload === 'object' && payload !== null && (payload as { order_id?: unknown }).order_id === orderId;
}

function useSteps(order: Order | undefined, orderId: string) {
  const events = useHood((s) => s.events);
  return useMemo(() => {
    const seen = new Set(events.filter((e) => aboutOrder(e, orderId)).map((e) => e.name));
    const paid = order?.state === 'paid' || order?.state === 'fulfilled';
    return STEPS.map((step) => ({
      key: step.key,
      done: step.names.some((n) => seen.has(n)) || (paid && (step.key === 'received' || step.key === 'verified' || step.key === 'paid')) || (Boolean(order?.erp_ref) && (step.key === 'erp' || step.key === 'erpOk')),
    }));
  }, [events, order, orderId]);
}

function StepList({ steps }: { steps: { key: (typeof STEPS)[number]['key']; done: boolean }[] }) {
  const c = useText(checkoutText).confirming;
  const d = useText(confirmText).confirming;
  const next = steps.findIndex((s) => !s.done);
  return (
    <ol aria-label={c.progress} aria-live="polite" className="flex w-full max-w-md flex-col gap-2 text-left">
      {steps.map((step, index) => (
        <li key={step.key} className={cx('flex items-center gap-3 type-small', step.done ? 'text-text' : 'text-muted')}>
          <span aria-hidden="true" className={cx('flex size-6 shrink-0 items-center justify-center rounded-pill border-hairline', step.done ? 'border-accent bg-accent text-on-accent' : 'border-line')}>
            {step.done ? <Check aria-hidden="true" className="size-4" /> : null}
          </span>
          <span>
            {c.steps[step.key]}
            {index === next ? <span className="sr-only">{`: ${d.waitingHint}`}</span> : null}
          </span>
          {index === next ? (
            <span aria-hidden="true" className="ml-auto type-caption text-muted motion-safe:animate-pulse">
              {d.waitingHint}
            </span>
          ) : null}
        </li>
      ))}
    </ol>
  );
}

function PayAgain({ checkoutId }: { checkoutId?: string }) {
  const c = useText(checkoutText).confirming;
  const d = useText(confirmText).confirming;
  const session = useCheckoutById(checkoutId);
  const [ended, setEnded] = useState(false);
  const holding = Boolean(session && session.status === 'open' && session.expires_at > clock.now()) && !ended;
  if (!session || !holding) {
    return (
      <div className="flex flex-col items-center gap-4">
        <p className="type-body text-muted">{d.declinedExpired}</p>
        <Link to="/checkout/expired" className={buttonClass({ variant: 'primary', size: 'lg' })}>
          {d.startAgain}
        </Link>
      </div>
    );
  }
  return (
    <div className="flex flex-col items-center gap-4">
      <p className="type-body text-muted">{c.declinedBody}</p>
      <Countdown endsAt={session.expires_at} now={clock.now} label={d.held} expiredLabel={d.heldEnded} onExpire={() => setEnded(true)} />
      <div className="flex flex-wrap justify-center gap-3">
        <Link to="/checkout/payment" className={buttonClass({ variant: 'primary', size: 'lg' })}>
          {c.payAgain}
        </Link>
        <Link to="/checkout/payment" className={buttonClass({ variant: 'secondary', size: 'lg' })}>
          {c.otherMethod}
        </Link>
      </div>
    </div>
  );
}

export function Confirming() {
  const { orderId = '' } = useParams();
  const order = useOrderStore((s) => s.orders.find((o) => o.id === orderId));
  const c = useText(checkoutText).confirming;
  const d = useText(confirmText).confirming;
  const { money } = useT();
  const hood = useSettings((s) => s.hood);
  const reduce = useReducedMotion();
  const navigate = useNavigate();
  const steps = useSteps(order, orderId);
  const phase = phaseOf(order);
  const [slow, setSlow] = useState(false);

  useEffect(() => {
    if (orderId) ensureWebhook(orderId);
  }, [orderId]);

  useEffect(() => {
    setSlow(false);
    if (phase !== 'waiting') return;
    const id = window.setTimeout(() => setSlow(true), 6000);
    return () => window.clearTimeout(id);
  }, [phase, orderId]);

  useEffect(() => {
    if (phase !== 'paid') return;
    const id = window.setTimeout(() => navigate(`/checkout/confirmed/${orderId}`, { replace: true }), reduce ? 0 : 1400);
    return () => window.clearTimeout(id);
  }, [phase, orderId, reduce, navigate]);

  if (!order) {
    return (
      <section className="mx-auto flex w-full max-w-2xl flex-col gap-6 px-4 py-16">
        <h1 className="type-display-lg">{d.notFoundTitle}</h1>
        <Empty title={d.notFoundTitle} body={d.notFoundBody} action={<Link to="/" className={buttonClass({ variant: 'primary' })}>{d.home}</Link>} />
      </section>
    );
  }

  const seal = phase === 'paid' ? 'confirmed' : phase === 'declined' || phase === 'cancelled' ? 'failed' : 'waiting';
  const sealLabel = phase === 'paid' ? c.done : phase === 'declined' ? c.declinedTitle : phase === 'mismatch' ? c.mismatchTitle : phase === 'cancelled' ? d.cancelledTitle : c.heading;

  return (
    <section className="mx-auto flex w-full max-w-2xl flex-col items-center gap-8 px-4 py-12 text-center sm:py-16">
      <p className="type-mono text-muted">{c.orderRef(order.number)}</p>
      <h1 className="type-display-lg">{phase === 'paid' ? c.done : phase === 'declined' ? c.declinedTitle : phase === 'mismatch' ? c.mismatchTitle : phase === 'cancelled' ? d.cancelledTitle : phase === 'other' ? d.movedTitle : c.heading}</h1>
      <HoodMarker on={hood} label="stripe.webhook">
        <ConfirmSeal state={seal} label={sealLabel} />
      </HoodMarker>

      {phase === 'waiting' ? (
        <>
          <p className="type-body-lg text-muted">{c.lead}</p>
          <StepList steps={steps} />
          <div aria-live="polite" className="w-full">
            {slow ? (
              <Banner tone="info" title={c.waitingTitle}>
                <p>{c.slow}</p>
                <p>{d.slowMore}</p>
              </Banner>
            ) : null}
          </div>
        </>
      ) : null}

      {phase === 'paid' ? (
        <>
          <StepList steps={steps} />
          {order.issue === 'late_payment_revived' ? (
            <Banner tone="success" title={c.revivedTitle}>
              {c.revivedBody}
            </Banner>
          ) : null}
          <p role="status" aria-live="assertive" className="type-body-lg">
            {`${c.done}. ${c.going}.`}
          </p>
        </>
      ) : null}

      {phase === 'declined' ? <PayAgain checkoutId={order.checkout_id} /> : null}

      {phase === 'mismatch' ? (
        <div className="flex w-full flex-col items-center gap-4">
          <Banner tone="warning" title={c.mismatchTitle}>
            <p>{c.mismatchBody(money(order.payment.amount_received ?? order.totals.amount_paid), money(order.totals.amount_due))}</p>
            <p>{d.nothingLost}</p>
          </Banner>
          <Link to={`/account/orders/${order.id}`} className={buttonClass({ variant: 'primary', size: 'lg' })}>
            {c.openOrder}
          </Link>
        </div>
      ) : null}

      {phase === 'cancelled' ? (
        <div className="flex flex-col items-center gap-4">
          <p className="type-body text-muted">{d.cancelledBody}</p>
          <Link to="/checkout/expired" className={buttonClass({ variant: 'primary', size: 'lg' })}>
            {d.startAgain}
          </Link>
        </div>
      ) : null}

      {phase === 'other' ? (
        <div className="flex flex-col items-center gap-4">
          <p className="type-body text-muted">{d.movedBody}</p>
          <Link to={`/account/orders/${order.id}`} className={buttonClass({ variant: 'primary', size: 'lg' })}>
            {c.openOrder}
          </Link>
        </div>
      ) : null}
    </section>
  );
}
