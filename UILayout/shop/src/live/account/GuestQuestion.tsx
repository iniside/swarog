import { useEffect } from 'react';
import { Link, useLocation } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Skeleton } from '@kovan/ds/components/Feedback';
import { useText } from '../../i18n/core';
import { useAsync } from '../../lib/useAsync';
import { hasAlerts } from '../alerts';
import { usePoints, wantPoints } from '../loyalty';
import { hasOrders } from '../orders';
import { askAs } from './api';
import type { Ask } from './api';
import { AuthFrame } from './Frame';
import { returnPath } from './rules';
import { useAccount } from './session';
import type { Stake } from './session';
import { accountText } from './text';

export type GuestLoss = 'checking' | 'none' | Stake;

/** Returns, points and reviews come only with an order. */
export async function leftBehind(ask: Ask): Promise<Stake | undefined> {
  try {
    const [orders, alerts] = await Promise.all([hasOrders(ask), hasAlerts(ask)]);
    return orders || alerts ? 'some' : undefined;
  } catch {
    return 'unread';
  }
}

/** What a guest leaves behind by signing in to an account they have; with `ask` false it stays `checking`. */
export function useGuestLoss(userId: string, ask: boolean): GuestLoss {
  const read = useAsync(async () => {
    return ask ? { userId, loss: (await leftBehind(askAs(userId))) ?? ('none' as const) } : undefined;
  }, [userId, ask]);
  return ask && read.status === 'ready' && read.data?.userId === userId ? read.data.loss : 'checking';
}

/** Asked before a guest signs in to an account they have: what they made here does not move there. */
export function GuestQuestion({ loss, agree }: { loss: GuestLoss; agree: () => void }) {
  const text = useText(accountText);
  const { state } = useLocation();
  const { guestsCannotRegister } = useAccount();
  const { standing, failed, absent } = usePoints();
  useEffect(wantPoints, []);
  if (loss === 'checking' || (standing === undefined && !failed && !absent)) return <Skeleton className="h-64 w-full" label={text.checking} />;
  return (
    <AuthFrame title={text.switchTitle} lead={text.switchLead}>
      <div className="flex max-w-2xl flex-col gap-4">
        {loss === 'unread' && <p>{text.switchUnread}</p>}
        <p>{standing === null || absent ? text.switchLoses : text.switchLosesPoints}</p>
        <p>{text.switchMails}</p>
        <p>{text.switchTakes}</p>
      </div>
      <div className="flex flex-wrap gap-3">
        <Button onClick={agree}>{text.switchYes}</Button>
        {!guestsCannotRegister && (
          <Link to="/register" state={state} className={buttonClass({ variant: 'secondary', size: 'md' })}>
            {text.register}
          </Link>
        )}
        <Link to={returnPath(state)} className={buttonClass({ variant: 'ghost', size: 'md' })}>
          {text.switchStay}
        </Link>
      </div>
    </AuthFrame>
  );
}
