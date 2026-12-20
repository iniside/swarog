import { Link, useParams } from 'react-router';
import { Panel } from '@kovan/ds/components/Account';
import { buttonClass } from '@kovan/ds/components/Button';
import { StatusPill } from '@kovan/ds/components/Feedback';
import type { Tone } from '@kovan/ds/components/Feedback';
import { HoodMarker } from '@kovan/ds/components/Platform';
import { ImageSlot } from '@kovan/ds/components/Product';
import { findVariantSync } from '../../api/catalog';
import type { Order, ReturnRequest, ReturnState } from '../../api/contract/orders';
import { orders, returnsApi } from '../../api/orders';
import { Empty, StateView } from '../../app/StateView';
import { BackLink, LabelCode, ReturnProgress, ReturnSkeleton } from '../../features/returns/parts';
import { isNotFound, isReason, labelCode } from '../../features/returns/policy';
import { useT, useText } from '../../i18n';
import { returnsText } from '../../i18n/returns';
import { useAsync } from '../../lib/useAsync';
import { useSettings } from '../../state/settings';

const TONE: Record<ReturnState, Tone> = {
  requested: 'accent',
  label_sent: 'accent',
  in_transit: 'info',
  received: 'info',
  refund_in_progress: 'info',
  refunded: 'success',
  rejected: 'danger',
};

async function load(id: string): Promise<{ request: ReturnRequest; order?: Order }> {
  const request = await returnsApi.get(id);
  const order = await orders.get(request.order_id).catch(() => undefined);
  return { request, order };
}

export function RefundStatus() {
  const { id = '' } = useParams();
  const x = useText(returnsText);
  const state = useAsync(() => load(id), [id]);

  if (state.status === 'error' && isNotFound(state.error)) {
    return (
      <Empty
        title={x.notFoundReturn}
        body={x.notFoundReturnBody}
        action={
          <Link to="/account/orders" className={buttonClass({ variant: 'secondary' })}>
            {x.backToOrders}
          </Link>
        }
      />
    );
  }

  return (
    <StateView state={state} reload={state.reload} skeleton={<ReturnSkeleton columns={3} />}>
      {({ request, order }) => <RefundStatusView request={request} order={order} />}
    </StateView>
  );
}

function RefundStatusView({ request, order }: { request: ReturnRequest; order?: Order }) {
  const x = useText(returnsText);
  const { pick, money, date } = useT();
  const hood = useSettings((s) => s.hood);
  const showLabel = request.state === 'requested' || request.state === 'label_sent';

  return (
    <div className="flex flex-col gap-8">
      <header className="flex flex-col gap-3">
        <BackLink to={order ? `/account/orders/${order.id}` : '/account/orders'} label={order ? x.backToOrder : x.backToOrders} />
        <h1 className="type-display-lg">{order ? x.statusTitle(order.number) : x.statusTitleBare}</h1>
        <div className="flex flex-wrap items-center gap-3">
          <HoodMarker on={hood} label="erp.return">
            <StatusPill tone={TONE[request.state]} label={x.states[request.state]} live={request.state !== 'refunded' && request.state !== 'rejected'} />
          </HoodMarker>
          <span className="type-small text-muted">{x.requestedOn(date(request.created_at))}</span>
        </div>
      </header>

      <div className="grid items-start gap-6 lg:grid-cols-3">
        <div className="flex flex-col gap-6 lg:col-span-2">
          <Panel title={x.progressTitle}>
            <div aria-live="polite">
              <ReturnProgress request={request} />
            </div>
          </Panel>

          <Panel title={x.linesTitle}>
            <ul className="flex flex-col">
              {request.lines.map((line) => {
                const source = order?.lines.find((l) => l.product_id === line.product_id);
                return (
                  <li key={line.product_id} className="flex items-center gap-4 py-3">
                    <div className="w-14 shrink-0">
                      <ImageSlot shape={findVariantSync(line.product_id)?.family.shape ?? 'knife'} alt="" />
                    </div>
                    <div className="flex flex-1 flex-col">
                      <span className="font-semibold">{source ? pick(source.name) : x.unknownItem}</span>
                      {source ? <span className="type-small text-muted">{pick(source.detail)}</span> : null}
                    </div>
                    <span className="type-small text-muted">{x.qty(line.quantity)}</span>
                    {source ? <span className="tabular-nums">{money(source.unit_price * line.quantity)}</span> : null}
                  </li>
                );
              })}
            </ul>
            {order ? (
              <Link to={`/account/orders/${order.id}`} className={buttonClass({ variant: 'ghost', className: 'w-fit' })}>
                {x.orderLink}
              </Link>
            ) : null}
          </Panel>
        </div>

        <div className="flex flex-col gap-6">
          <Panel title={x.nowTitle}>
            <p>{x.now[request.state]}</p>
            {showLabel ? <LabelCode code={labelCode(request, order)} /> : null}
            {request.state === 'rejected' ? (
              <Link to="/contact" className={buttonClass({ variant: 'secondary', className: 'w-fit' })}>
                {x.contact}
              </Link>
            ) : null}
          </Panel>

          <Panel title={x.refundTitle}>
            <div className="flex items-baseline justify-between gap-4">
              <span className="text-muted">{request.state === 'refunded' ? x.refundDone : x.refundAmount}</span>
              <HoodMarker on={hood} label="stripe.refund">
                <span className="type-heading tabular-nums">{money(request.refund_amount)}</span>
              </HoodMarker>
            </div>
            <ul className="flex flex-col gap-1 type-small text-muted">
              {order ? <li>{x.refundTo[order.payment.method]}</li> : null}
              {request.state !== 'refunded' && request.state !== 'rejected' ? <li>{x.refundTiming}</li> : null}
            </ul>
            <dl className="flex flex-col gap-1 border-t-hairline border-line pt-3">
              <dt className="type-caption text-muted">{x.reasonTitle}</dt>
              <dd>{isReason(request.reason) ? x.reasons[request.reason] : request.reason}</dd>
            </dl>
          </Panel>
        </div>
      </div>
    </div>
  );
}
