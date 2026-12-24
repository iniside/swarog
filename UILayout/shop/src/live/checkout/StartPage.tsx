import { Link, Navigate, useNavigate } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { useText } from '../../i18n/core';
import { useAccount } from '../account/session';
import { useCart } from '../cart';
import { setDraft, useDraft } from './draft';
import { Known, StepHeading } from './Frame';
import { checkoutText } from './text';

const panel = 'flex flex-col gap-4 rounded-skin border-skin border-line bg-surface p-4 md:p-6';

/** Sign in, or go on without an account. A signed-in customer passes straight through. */
export function StartPage() {
  const x = useText(checkoutText);
  const empty = useCart((s) => s.lines.length === 0);
  const { status } = useAccount();
  const { guest } = useDraft();
  const navigate = useNavigate();
  if (empty) return <Navigate to="/cart" replace />;
  return (
    <Known>
      {status !== 'signedOut' || guest ? (
        <Navigate to="/checkout/delivery" replace />
      ) : (
        <div className="flex max-w-3xl flex-col gap-6">
          <StepHeading title={x.startTitle} />
          <div className="grid gap-4 md:grid-cols-2">
            <section aria-labelledby="start-signin" className={panel}>
              <h2 id="start-signin" className="type-title">
                {x.signInTitle}
              </h2>
              <p className="text-muted">{x.signInBody}</p>
              <Link to="/signin" state={{ from: '/checkout' }} className={buttonClass({ variant: 'primary', size: 'lg' })}>
                {x.signIn}
              </Link>
              <Link to="/register" state={{ from: '/checkout' }} className="focus-ring inline-flex min-h-11 items-center self-start rounded-sm type-small underline">
                {x.register}
              </Link>
            </section>
            <section aria-labelledby="start-guest" className={panel}>
              <h2 id="start-guest" className="type-title">
                {x.guestTitle}
              </h2>
              <p className="text-muted">{x.guestBody}</p>
              <Button
                size="lg"
                variant="secondary"
                className="mt-auto"
                onClick={() => {
                  setDraft({ guest: true });
                  void navigate('/checkout/delivery');
                }}
              >
                {x.guestGo}
              </Button>
            </section>
          </div>
          <Link to="/cart" className="focus-ring inline-flex min-h-11 items-center self-start rounded-sm type-small underline">
            {x.toCart}
          </Link>
        </div>
      )}
    </Known>
  );
}
