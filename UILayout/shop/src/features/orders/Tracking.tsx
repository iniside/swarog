import { Button } from '@kovan/ds/components/Button';
import { Banner } from '@kovan/ds/components/Feedback';
import { TrackingPanel } from '@kovan/ds/components/Orders';
import { useToast } from '@kovan/ds/components/Overlay';
import { HoodMarker } from '@kovan/ds/components/Platform';
import { Timeline } from '@kovan/ds/components/Structure';
import type { TimelineStep } from '@kovan/ds/components/Structure';
import { Icon } from '@kovan/ds/icons';
import type { Order } from '../../api/contract/orders';
import { useSettings } from '../../state/settings';
import { useT, useText } from '../../i18n';
import { ordersText } from '../../i18n/orders';
import { ShipmentPill } from './OrderBits';

export function Tracking({ order }: { order: Order }) {
  const tx = useText(ordersText);
  const { pick, date } = useT();
  const hood = useSettings((s) => s.hood);
  const toast = useToast();
  const s = order.shipment;

  const events: TimelineStep[] = s.events.map((e, i) => ({ id: `e${i}`, label: pick(e.label), detail: e.place, at: date(e.at), state: 'done' }));
  let steps: TimelineStep[];
  if (s.state === 'cancelled') {
    steps = [...events, { id: 'cancelled', label: tx.stepCancelled, detail: tx.stepCancelledDetail, state: 'problem' }];
  } else if (s.state === 'awaiting') {
    steps = [
      ...events,
      { id: 'packing', label: tx.stepPacking, detail: tx.stepPackingDetail, state: order.state === 'paid' || order.state === 'fulfilled' ? 'current' : 'coming' },
      { id: 'way', label: tx.stepOnTheWay, state: 'coming' },
      { id: 'delivered', label: tx.stepDelivered, at: s.eta ? tx.eta(date(s.eta)) : undefined, state: 'coming' },
    ];
  } else if (s.parcel) {
    steps = events.map((e, i) => (i === events.length - 1 ? { ...e, state: s.parcel === 'ready_to_collect' ? 'current' : 'problem' } : e));
  } else if (s.state === 'shipped') {
    const shipped = events.length ? events.map((e, i) => (i === events.length - 1 ? { ...e, state: 'current' as const } : e)) : [{ id: 'way', label: tx.stepOnTheWay, state: 'current' as const }];
    steps = [...shipped, { id: 'delivered', label: tx.stepDelivered, at: s.eta ? tx.eta(date(s.eta)) : undefined, state: 'coming' }];
  } else {
    steps = events.length ? events : [{ id: 'delivered', label: tx.stepDelivered, state: 'done' }];
  }

  const copy = async () => {
    if (!s.tracking_number) return;
    try {
      await navigator.clipboard.writeText(s.tracking_number);
      toast({ title: tx.copied, tone: 'success' });
    } catch {
      toast({ title: tx.copyFailed, tone: 'warning' });
    }
  };

  return (
    <HoodMarker on={hood} label="erp.stock.picking">
      <TrackingPanel
        title={tx.tracking}
        status={<ShipmentPill order={order} />}
        tracking={
          <>
            <span className="type-small text-muted">
              {tx.delivery[s.kind]} · {tx.carrier}: {s.carrier}
            </span>
            {s.tracking_number ? (
              <span className="flex flex-wrap items-center gap-2">
                <span className="type-small text-muted">{tx.trackingNumber}:</span>
                <span className="type-mono">{s.tracking_number}</span>
                <Button variant="ghost" size="sm" iconStart={<Icon name="copy" size="sm" />} onClick={() => void copy()} aria-label={`${tx.copy} ${tx.trackingNumber}`}>
                  {tx.copy}
                </Button>
              </span>
            ) : null}
          </>
        }
      >
        <div className="flex flex-col gap-5">
          {s.parcel && (
            <Banner tone={s.parcel === 'ready_to_collect' ? 'accent' : 'warning'} title={tx.parcel[s.parcel].title}>
              {tx.parcel[s.parcel].body}
            </Banner>
          )}
          <Timeline steps={steps} label={tx.timelineLabel} />
        </div>
      </TrackingPanel>
    </HoodMarker>
  );
}
