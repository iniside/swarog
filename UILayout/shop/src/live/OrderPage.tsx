import { useEffect } from 'react';
import { Link, useParams } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { useText } from '../i18n/core';
import { useAsync } from '../lib/useAsync';
import { useAccount } from './account/session';
import { forgetAttempt, readAttempt } from './checkout/attempt';
import { Known, StepHeading } from './checkout/Frame';
import { checkoutText } from './checkout/text';
import { getOrder } from './orders';

/** Where the payment provider sends the customer back: the order's number and state. */
export function OrderPage() {
  const x = useText(checkoutText);
  const { id = '' } = useParams();
  const { status, userId } = useAccount();
  return (
    <Known>
      {status === 'signedIn' ? (
        <Order key={`${userId} ${id}`} id={id} />
      ) : (
        <div className="flex flex-col items-start gap-4">
          <StepHeading title={x.orderSignIn} />
          <p>{x.orderNoneBody}</p>
          {status === 'signedOut' && (
            <Link to="/signin" state={{ from: `/orders/${encodeURIComponent(id)}` }} className={buttonClass({ variant: 'primary', size: 'lg' })}>
              {x.signIn}
            </Link>
          )}
        </div>
      )}
    </Known>
  );
}

function Order({ id }: { id: string }) {
  const x = useText(checkoutText);
  const order = useAsync(() => getOrder(id), [id]);
  const found = order.status === 'ready' ? order.data : undefined;
  useEffect(() => {
    // An order that is over is not gone on with: the same cart ordered again is a new one.
    if (found && !found.payable && readAttempt()?.orderId === found.id) forgetAttempt();
  }, [found]);

  if (order.status === 'loading') return <Skeleton className="h-40 w-full" label={x.loading} />;
  if (order.status === 'error') {
    return (
      <Banner tone="danger" title={x.orderFailed} action={<Button variant="secondary" onClick={order.reload}>{x.retry}</Button>}>
        {x.downBody}
      </Banner>
    );
  }
  if (!found) {
    return (
      <div className="flex flex-col gap-4">
        <StepHeading title={x.orderNone} />
        <p>{x.orderNoneBody}</p>
      </div>
    );
  }
  const states = { pending: found.payable ? x.statePending : x.stateExpired, paid: x.statePaid, fulfilled: x.stateFulfilled, refunded: x.stateRefunded, chargeback: x.stateChargeback, cancelled: x.stateCancelled };
  return (
    <div className="flex flex-col items-start gap-4">
      <StepHeading title={x.orderTitle(found.number ?? found.id)} />
      <p className="type-title">{states[found.state]}</p>
      {(found.state === 'pending' || found.state === 'cancelled') && (
        <Link to="/cart" className={buttonClass({ variant: 'secondary' })}>
          {x.toCart}
        </Link>
      )}
    </div>
  );
}
