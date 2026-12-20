import { useCallback, useEffect } from 'react';
import type { ReactNode } from 'react';
import { Link, useNavigate } from 'react-router';
import { buttonClass } from '@kovan/ds/components/Button';
import { CheckoutSteps, ReservationBar } from '@kovan/ds/components/Checkout';
import type { CheckoutStep } from '@kovan/ds/components/Checkout';
import type { CheckoutSession } from '../../api/contract/checkout';
import { Empty } from '../../app/StateView';
import { useText } from '../../i18n';
import { checkoutText } from '../../i18n/checkout';
import { clock } from '../../state/clock';
import { expireCheckout, resolveGone, useCurrentCheckout } from '../../state/checkout';
import { CheckoutRescue } from '../agent/CheckoutRescue';
import { SummaryPanel } from './SummaryPanel';

export type CheckoutStepId = 'address' | 'delivery' | 'payment';

const order = ['start', 'address', 'delivery', 'payment'] as const;
const paths: Record<(typeof order)[number], string> = {
  start: '/checkout',
  address: '/checkout/address',
  delivery: '/checkout/delivery',
  payment: '/checkout/payment',
};

const stepLink = 'focus-ring inline-flex min-h-11 items-center rounded-sm underline decoration-line underline-offset-4 transition motion-strike hover:decoration-accent';

interface StepFrameProps {
  step: CheckoutStepId;
  title: string;
  lead?: string;
  children: (session: CheckoutSession) => ReactNode;
  aside?: (session: CheckoutSession) => ReactNode;
}

export function StepFrame({ step, title, lead, children, aside }: StepFrameProps) {
  const x = useText(checkoutText);
  const session = useCurrentCheckout();
  const navigate = useNavigate();
  const expired = !!session && session.status !== 'paid' && (session.status === 'expired' || session.expires_at <= clock.now());

  useEffect(() => {
    if (!session || !expired) return;
    expireCheckout(session.id);
    navigate('/checkout/expired', { replace: true });
  }, [session, expired, navigate]);

  const sessionId = session?.id;
  const onExpire = useCallback(() => {
    expireCheckout(sessionId);
    navigate('/checkout/expired', { replace: true });
  }, [sessionId, navigate]);

  const text = useCallback((remaining: string) => `${x.reservation.title} · ${remaining}`, [x]);

  if (!session) {
    return (
      <Frame heading={x.title}>
        <Empty title={x.noSession.title} body={x.noSession.body} action={<Link to="/cart" className={buttonClass({ variant: 'primary' })}>{x.noSession.action}</Link>} />
      </Frame>
    );
  }

  if (session.status === 'paid') {
    return (
      <Frame heading={x.title}>
        <Empty
          title={x.paidAlready.title}
          body={x.paidAlready.body}
          action={session.order_id ? <Link to={`/checkout/confirmed/${session.order_id}`} className={buttonClass({ variant: 'primary' })}>{x.paidAlready.action}</Link> : undefined}
        />
      </Frame>
    );
  }

  if (expired) {
    return (
      <Frame heading={x.title}>
        <Empty title={x.expiredHere.title} body={x.expiredHere.body} action={<Link to="/checkout/expired" className={buttonClass({ variant: 'primary' })}>{x.expiredHere.action}</Link>} />
      </Frame>
    );
  }

  const current = order.indexOf(step);
  const steps: CheckoutStep[] = order.map((id, index) => {
    const label = x.steps[id];
    const state = index < current ? 'done' : index === current ? 'current' : 'coming';
    return { id, label, state, node: state === 'done' ? <Link to={paths[id]} className={stepLink}>{label}</Link> : undefined };
  });

  return (
    <Frame>
      <div className="flex flex-col gap-4">
        <CheckoutSteps label={x.stepsLabel} steps={steps} />
        <ReservationBar
          endsAt={session.expires_at}
          startedAt={session.created_at}
          now={clock.now}
          label={x.reservation.timer}
          text={text}
          expiredLabel={x.reservation.expired}
          onExpire={onExpire}
          warnSlot={<CheckoutRescue reason="expiring" />}
        />
        {session.gone.map((product_id) => (
          <CheckoutRescue key={product_id} reason="gone" product_id={product_id} onResolved={() => resolveGone(product_id, session.id)} />
        ))}
      </div>
      <div className="grid gap-8 lg:grid-cols-12 lg:gap-12">
        <div className="flex min-w-0 flex-col gap-6 lg:col-span-7">
          <header className="flex flex-col gap-2">
            <p className="type-caption text-muted">{x.stepOf(current + 1, order.length)}</p>
            <h1 className="type-display-lg">{title}</h1>
            {lead ? <p className="type-body-lg max-w-prose text-muted">{lead}</p> : null}
          </header>
          {children(session)}
        </div>
        <aside aria-label={x.summary.title} className="lg:col-span-5">
          <div className="flex flex-col gap-4 lg:sticky lg:top-24">{aside?.(session) ?? <SummaryPanel session={session} />}</div>
        </aside>
      </div>
    </Frame>
  );
}

function Frame({ children, heading }: { children: ReactNode; heading?: string }) {
  return (
    <div className="mx-auto flex w-full max-w-6xl flex-col gap-8 px-4 py-8 md:px-6 md:py-12">
      {heading ? <h1 className="sr-only">{heading}</h1> : null}
      {children}
    </div>
  );
}
