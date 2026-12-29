import { useCallback, useEffect } from 'react';
import { Link } from 'react-router';
import { Button } from '@kovan/ds/components/Button';
import { Banner, Skeleton } from '@kovan/ds/components/Feedback';
import type { Standing } from '../../api/contract/account';
import { NotFound, StateView } from '../../app/StateView';
import { MovementRow, NoPoints, PointsView } from '../../features/points/PointsView';
import { useText } from '../../i18n/core';
import { loyaltyText } from '../../i18n/loyalty';
import type { Async } from '../../lib/useAsync';
import { loadPoints, POINTS_PAGE, readPointsHistory, usePoints } from '../loyalty';
import { useOrderPages } from '../useOrderPages';
import { OrderList } from './OrderList';
import { useAccount } from './session';
import { useMe } from './useMe';

const reload = () => void loadPoints();

export function PointsPage() {
  const x = useText(loyaltyText);
  const { standing, loading, failed, absent } = usePoints();
  const { userId, guestsCannotRegister } = useAccount();
  const me = useMe(userId);

  useEffect(() => {
    reload();
    const shown = () => {
      if (document.visibilityState === 'visible') reload();
    };
    document.addEventListener('visibilitychange', shown);
    return () => document.removeEventListener('visibilitychange', shown);
  }, []);

  if (absent || standing === null) return <NotFound />;
  const state: Async<Standing> = standing ? { status: 'ready', data: standing } : failed && !loading ? { status: 'error', error: undefined } : { status: 'loading' };
  return (
    <>
      <div className="flex max-w-prose flex-col gap-2">
        <h1 className="type-display-lg">{x.title}</h1>
        <p className="text-muted">{x.lead}</p>
        {me.status === 'ready' && me.data.guest && (
          <p>
            {x.guest}{' '}
            {!guestsCannotRegister && (
              <Link to="/register" state={{ from: POINTS_PAGE }} className="focus-ring rounded-sm font-semibold underline">
                {x.guestKeep}
              </Link>
            )}
          </p>
        )}
      </div>
      <StateView state={state} reload={reload} skeleton={<Skeleton className="h-64 w-full" label={x.loading} />}>
        {(known) => (
          <>
            {failed && (
              <Banner
                tone="warning"
                title={x.notRefreshed}
                action={
                  <Button variant="secondary" loading={loading} onClick={reload}>
                    {x.retry}
                  </Button>
                }
              />
            )}
            <PointsView standing={known} history={<History sum={known.waiting.reduce((sum, { points }) => sum + points, known.balance)} />} />
          </>
        )}
      </StateView>
    </>
  );
}

/** `sum` is that of all movements: when it changes there are new ones, and the list starts over. */
function History({ sum }: { sum: number }) {
  const x = useText(loyaltyText);
  const { userId, renewed } = useAccount();
  const pages = useOrderPages(useCallback((cursor: string) => readPointsHistory(cursor, userId), [userId, sum, renewed]));
  return (
    <OrderList
      pages={pages}
      label={x.historyLabel}
      failed={x.historyFailed}
      moreFailed={x.moreFailed}
      empty={<NoPoints />}
      row={(movement) => <MovementRow movement={movement} orderPage={(id) => `/orders/${encodeURIComponent(id)}`} />}
    />
  );
}
