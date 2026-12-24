/** The order page's timeline and shipment. */
import { useEffect, useState } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { Icon } from '@kovan/ds/icons';
import { Timeline } from '@kovan/ds/components/Structure';
import { useI18n, useText } from '../i18n/core';
import { addressLines } from './account/addresses';
import { providerName } from './checkout/PaymentChoice';
import { LockerCard } from './checkout/LockerSearch';
import { lockerText } from './checkout/lockerText';
import { wasPaid } from './checkout/settle';
import { checkoutText } from './checkout/text';
import { isLocker } from './delivery';
import { orderEvents } from './orderEvents';
import { getShipment, lockerOf } from './orders';
import type { LiveOrder, LiveShipment } from './orders';
import { orderText } from './orderText';

export interface ShipmentRead {
  /** Null: there is none. Absent until a read answers. */
  shipment?: LiveShipment | null;
  /** The last read got no answer. */
  failed: boolean;
  reload: () => void;
  forget: () => void;
}

/** Read with every read of an order that got past payment or goes to a locker; the last answer stays while the next is on its way. */
export function useShipment(order: LiveOrder, userId: string): ShipmentRead {
  const [state, setState] = useState<Omit<ShipmentRead, 'reload' | 'forget'>>({ failed: false });
  const [round, setRound] = useState(0);
  // A parcel ships, or is cancelled, without the order's state changing: each order read is a reason to ask.
  useEffect(() => {
    if (!wasPaid(order) && !isLocker(order.delivery)) return;
    let live = true;
    getShipment(order.id, userId).then(
      (found) => live && setState({ shipment: found ?? null, failed: false }),
      () => live && setState((before) => ({ ...before, failed: true })),
    );
    return () => {
      live = false;
    };
  }, [order, userId, round]);
  const reload = () => {
    setState((before) => ({ ...before, failed: false }));
    setRound((n) => n + 1);
  };
  /** For after a write: the last answer no longer says what the order holds. */
  const forget = () => {
    setState({ failed: false });
    setRound((n) => n + 1);
  };
  return { ...state, reload, forget };
}

/** The method with the provider; only the provider when the store does not know the method. */
function paidBy(provider: string, method: LiveOrder['paidMethod'], c: { payFake: string; methodNames: Record<NonNullable<LiveOrder['paidMethod']>, string> }) {
  const name = providerName(provider, c.payFake);
  return method ? `${c.methodNames[method]} (${name})` : name;
}

export function History({ order, shipment }: { order: LiveOrder; shipment?: LiveShipment }) {
  const x = useText(orderText);
  const c = useText(checkoutText);
  const { date } = useI18n();
  const events = orderEvents(order, shipment);
  if (events.length === 0) return null;
  return (
    <section aria-label={x.history} className="flex flex-col gap-3 border-t border-line pt-4">
      <h2 className="type-title">{x.history}</h2>
      <Timeline
        label={x.history}
        steps={events.map(({ kind, at }) => ({
          id: kind,
          label: kind === 'paid' && order.paidProvider ? x.paidWith(paidBy(order.paidProvider, order.paidMethod, c)) : x.events[kind],
          at: date(at),
          state: kind === 'cancelled' || kind === 'shipmentCancelled' || kind === 'chargedBack' ? 'problem' : 'done',
        }))}
      />
    </section>
  );
}

export function Shipment({ order, read: { shipment, failed, reload } }: { order: LiveOrder; read: ShipmentRead }) {
  const x = useText(orderText);
  const c = useText(checkoutText);
  const p = useText(lockerText);
  const paid = wasPaid(order);
  const toLocker = isLocker(order.delivery);
  if (!paid && !toLocker) return null;
  if (shipment === undefined && !failed) return <Skeleton className="h-12 w-full" label={c.loading} />;
  // Money gone back: the parcel is not being prepared, whether or not shipping has heard of it yet.
  const stale = shipment?.status === 'awaiting' && (order.state === 'refunded' || order.state === 'chargeback');
  const locker = shipment ? lockerOf(shipment) : undefined;
  return (
    <>
      {failed && (
        <Banner tone="warning" title={x.shipmentFailed} action={<Button variant="secondary" size="sm" onClick={reload}>{c.retry}</Button>}>
          {toLocker && !shipment?.locker && p.unread}
        </Banner>
      )}
      {shipment && (paid || locker) && (
        <section aria-label={paid ? x.shipment : p.title} className="flex flex-col gap-3 border-t border-line pt-4">
          <h2 className="type-title">{paid ? x.shipment : p.title}</h2>
          {paid && !stale && <p className="font-semibold">{x.shipmentState[shipment.status]}</p>}
          {shipment.tracking && <Tracking number={shipment.tracking} />}
          {paid && <h3 className="type-small text-muted">{locker ? p.title : x.address}</h3>}
          {locker ? (
            <>
              <LockerCard locker={locker} />
              <p className="break-words">{[shipment.address.recipient, shipment.address.phone].filter(Boolean).join(', ')}</p>
            </>
          ) : (
            <address className="break-words not-italic">
              {addressLines(shipment.address).map((row, at) => (
                <div key={at}>{row}</div>
              ))}
            </address>
          )}
        </section>
      )}
    </>
  );
}

function Tracking({ number }: { number: string }) {
  const x = useText(orderText);
  const [copied, setCopied] = useState<boolean>();
  async function copy() {
    try {
      await navigator.clipboard.writeText(number);
      setCopied(true);
    } catch {
      setCopied(false);
    }
  }
  return (
    <div className="flex flex-col gap-1">
      <p className="flex flex-wrap items-center gap-2">
        <span className="type-small text-muted">{x.tracking}:</span>
        <span className="type-mono break-all">{number}</span>
        <Button variant="ghost" size="sm" iconStart={<Icon name="copy" size="sm" />} onClick={() => void copy()} aria-label={`${x.copy}: ${x.tracking}`}>
          {x.copy}
        </Button>
      </p>
      <p role="status" className="type-small text-muted">
        {copied !== undefined && (copied ? x.copied : x.copyFailed)}
      </p>
    </div>
  );
}
