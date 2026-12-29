import { HoodMarker } from '@kovan/ds/components/Platform';
import { accountApi, useAccount } from '../../api/account';
import { StateView } from '../../app/StateView';
import { PageHeader, RowsSkeleton, TilesSkeleton, live, useCustomerId, useHoodOn } from '../../features/account/shared';
import { MovementRow, NoPoints, PointsView } from '../../features/points/PointsView';
import { useText } from '../../i18n';
import { loyaltyText } from '../../i18n/loyalty';
import { useAsync } from '../../lib/useAsync';

export function Loyalty() {
  const x = useText(loyaltyText);
  const id = useCustomerId();
  const hood = useHoodOn();
  const state = useAsync(() => accountApi.loyalty(id), [id]);
  const current = useAccount((s) => s.records[id])?.loyalty;
  return (
    <div className="flex flex-col gap-8">
      <PageHeader title={x.title} lead={x.lead} />
      <StateView
        state={live(state, current)}
        reload={state.reload}
        skeleton={
          <div className="flex flex-col gap-6">
            <TilesSkeleton count={3} label={x.loading} />
            <RowsSkeleton rows={4} label={x.loading} />
          </div>
        }
      >
        {({ standing, history }) => (
          <HoodMarker on={hood} label="swarog.loyalty">
            <PointsView
              standing={standing}
              history={
                history.length === 0 ? (
                  <NoPoints />
                ) : (
                  <ul aria-label={x.historyLabel} className="flex flex-col gap-4">
                    {history.map((movement) => (
                      <li key={movement.id}>
                        <MovementRow movement={movement} orderPage={(order) => `/account/orders/${order}`} />
                      </li>
                    ))}
                  </ul>
                )
              }
            />
          </HoodMarker>
        )}
      </StateView>
    </div>
  );
}
