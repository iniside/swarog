import { useEffect } from 'react';
import { Link } from 'react-router';
import { buttonClass } from '@kovan/ds/components/Button';
import { useText } from '../i18n/core';
import { useAccount } from './account/session';
import { accountText } from './account/text';
import { usePoints, wantPoints } from './loyalty';
import type { LiveOrder } from './orders';
import { orderText } from './orderText';

/** At the order of a guest: an account keeps what is theirs. `points`: this order is known to bring some. */
export function GuestOffer({ order, points }: { order: LiveOrder; points: boolean }) {
  const x = useText(orderText);
  const a = useText(accountText);
  const { guestsCannotRegister } = useAccount();
  const { standing } = usePoints();
  useEffect(wantPoints, []);
  const keep = <p className="type-small text-muted">{x.keep(order.number ?? order.id)}</p>;
  if (guestsCannotRegister) return keep;
  return (
    <section aria-labelledby="guest-offer" className="flex flex-col items-start gap-3 rounded-skin border-skin border-accent bg-raised p-6">
      <h2 id="guest-offer" className="type-title">
        {x.offerTitle}
      </h2>
      <p>{points || standing ? x.offerPoints : x.offer}</p>
      <Link to="/register" state={{ from: `/orders/${encodeURIComponent(order.id)}`, order: order.id }} className={buttonClass({ variant: 'primary' })}>
        {a.register}
      </Link>
      {keep}
    </section>
  );
}
