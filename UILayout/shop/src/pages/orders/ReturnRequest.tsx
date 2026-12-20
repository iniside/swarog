import { useState } from 'react';
import { Link, useNavigate, useParams } from 'react-router';
import { Panel } from '@kovan/ds/components/Account';
import { buttonClass } from '@kovan/ds/components/Button';
import { Segmented } from '@kovan/ds/components/Choice';
import { Banner } from '@kovan/ds/components/Feedback';
import { cx } from '@kovan/ds/lib/cx';
import type { Order } from '../../api/contract/orders';
import { orders } from '../../api/orders';
import { Empty, StateView } from '../../app/StateView';
import { ReturnConversation } from '../../features/agent/ReturnConversation';
import { ReturnForm } from '../../features/returns/ReturnForm';
import { BackLink, ReturnSkeleton } from '../../features/returns/parts';
import { isNotFound, returnBlock } from '../../features/returns/policy';
import { useT, useText } from '../../i18n';
import { returnsText } from '../../i18n/returns';
import { useAsync } from '../../lib/useAsync';

type Way = 'form' | 'guided';

export function ReturnRequest() {
  const { id = '' } = useParams();
  const x = useText(returnsText);
  const state = useAsync(() => orders.get(id), [id]);

  if (state.status === 'error' && isNotFound(state.error)) {
    return (
      <Empty
        title={x.notFoundOrder}
        body={x.notFoundOrderBody}
        action={
          <Link to="/account/orders" className={buttonClass({ variant: 'secondary' })}>
            {x.backToOrders}
          </Link>
        }
      />
    );
  }

  return (
    <StateView state={state} reload={state.reload} skeleton={<ReturnSkeleton />}>
      {(order) => <ReturnRequestView order={order} />}
    </StateView>
  );
}

function ReturnRequestView({ order }: { order: Order }) {
  const x = useText(returnsText);
  const { date } = useT();
  const navigate = useNavigate();
  const [way, setWay] = useState<Way>('form');
  const block = returnBlock(order);

  return (
    <div className="flex flex-col gap-8">
      <header className="flex flex-col gap-3">
        <BackLink to={`/account/orders/${order.id}`} label={x.backToOrder} />
        <h1 className="type-display-lg">{x.requestTitle(order.number)}</h1>
        {block ? null : <p className="max-w-prose type-body-lg text-muted">{x.requestLead}</p>}
      </header>

      {block?.kind === 'open' ? (
        <Banner
          tone="info"
          title={x.alreadyTitle}
          action={
            <Link to={`/account/returns/${block.return_id}`} className={buttonClass({ variant: 'primary' })}>
              {x.alreadyLink}
            </Link>
          }
        >
          {x.alreadyBody}
        </Banner>
      ) : block ? (
        <Banner
          tone="warning"
          title={x.blockedTitle}
          action={
            <div className="flex flex-wrap gap-2">
              <Link to={`/account/orders/${order.id}`} className={buttonClass({ variant: 'secondary' })}>
                {x.backToOrder}
              </Link>
              {block.kind === 'window' ? (
                <Link to="/contact" className={buttonClass({ variant: 'ghost' })}>
                  {x.contact}
                </Link>
              ) : null}
            </div>
          }
        >
          {block.kind === 'window' ? x.windowClosed(date(block.closed)) : x.blocked[block.state]}
        </Banner>
      ) : (
        <>
          <Segmented<Way>
            label={x.waysLabel}
            value={way}
            onChange={setWay}
            className="w-fit lg:hidden"
            options={[
              { value: 'form', label: x.wayForm },
              { value: 'guided', label: x.wayGuided },
            ]}
          />
          <div className="grid items-start gap-6 lg:grid-cols-2">
            <div className={cx(way !== 'form' && 'hidden lg:block')}>
              <Panel title={x.formTitle}>
                <p className="text-muted">{x.formLead}</p>
                <ReturnForm order={order} />
              </Panel>
            </div>
            <div className={cx(way !== 'guided' && 'hidden lg:block')}>
              <Panel title={x.guidedTitle}>
                <p className="text-muted">{x.guidedLead}</p>
                <ReturnConversation order_id={order.id} onDone={(returnId) => navigate(`/account/returns/${returnId}`)} />
              </Panel>
            </div>
          </div>
        </>
      )}
    </div>
  );
}
