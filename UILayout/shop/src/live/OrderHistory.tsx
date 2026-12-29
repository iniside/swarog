/** The order page's timeline and shipment. */
import { useState } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { Icon } from '@kovan/ds/icons';
import { Timeline } from '@kovan/ds/components/Structure';
import { useI18n, useText } from '../i18n/core';
import { addressLines } from './account/addresses';
import { providerName } from './checkout/PaymentChoice';
import { LockerCard } from './checkout/LockerSearch';
import { giftCardText } from './checkout/giftCardText';
import { lockerText } from './checkout/lockerText';
import { wasPaid } from './checkout/settle';
import { checkoutText } from './checkout/text';
import { isLocker } from './delivery';
import { orderEvents } from './orderEvents';
import { lockerOf } from './orders';
import type { LiveOrder, LiveShipment } from './orders';
import { orderText } from './orderText';
import { ParcelNow, ParcelWay } from './ParcelParts';
import type { ShipmentRead } from './useShipment';

/** The method with the provider; only the provider when the store does not know the method. */
function paidBy(provider: string, method: LiveOrder['paidMethod'], c: { payFake: string; methodNames: Record<NonNullable<LiveOrder['paidMethod']>, string> }) {
  const name = providerName(provider, c.payFake);
  return method ? `${c.methodNames[method]} (${name})` : name;
}

export function History({ order, shipment }: { order: LiveOrder; shipment?: LiveShipment }) {
  const x = useText(orderText);
  const c = useText(checkoutText);
  const { date } = useI18n();
  const t = useText(giftCardText);
  const { card, paidProvider } = order;
  const means = [...(card?.amount ? [t.named(card.number ?? '')] : []), ...(paidProvider ? [paidBy(paidProvider, order.paidMethod, c)] : [])];
  const events = orderEvents(order, shipment);
  if (events.length === 0) return null;
  return (
    <section aria-label={x.history} className="flex flex-col gap-3 border-t border-line pt-4">
      <h2 className="type-title">{x.history}</h2>
      <Timeline
        label={x.history}
        steps={events.map(({ kind, at }) => ({
          id: kind,
          label: kind === 'paid' && means.length > 0 ? x.paidWith(means.join(t.and)) : x.events[kind],
          at: date(at),
          state: kind === 'cancelled' || kind === 'shipmentCancelled' || kind === 'chargedBack' ? 'problem' : 'done',
        }))}
      />
    </section>
  );
}

export function Shipment({ order, read: { shipment, failed, stopped, reload } }: { order: LiveOrder; read: ShipmentRead }) {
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
  const parcel = paid ? shipment?.parcel : undefined;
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
          {parcel && shipment.status === 'shipped' ? <ParcelNow order={order} parcel={parcel} /> : paid && !stale && <p className="font-semibold">{x.shipmentState[shipment.status]}</p>}
          {shipment.tracking && <Tracking number={shipment.tracking} />}
          {parcel && <ParcelWay shipment={shipment} parcel={parcel} stopped={stopped} reload={reload} />}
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
