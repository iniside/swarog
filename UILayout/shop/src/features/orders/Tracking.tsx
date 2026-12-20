import { useState } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { MapFrame } from '@kovan/ds/components/Commerce';
import type { MapPin } from '@kovan/ds/components/Commerce';
import { StatusPill } from '@kovan/ds/components/Feedback';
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
import { shipmentTone } from './OrderBits';

const ROUTE = [
  { x: 12, y: 46 },
  { x: 52, y: 30 },
  { x: 88, y: 12 },
];

function along(progress: number) {
  const p = Math.min(1, Math.max(0, progress));
  const lengths = ROUTE.slice(1).map((pt, i) => Math.hypot(pt.x - ROUTE[i].x, pt.y - ROUTE[i].y));
  let left = p * lengths.reduce((a, b) => a + b, 0);
  for (let i = 0; i < lengths.length; i += 1) {
    if (left <= lengths[i]) {
      const f = lengths[i] === 0 ? 0 : left / lengths[i];
      return { x: ROUTE[i].x + (ROUTE[i + 1].x - ROUTE[i].x) * f, y: ROUTE[i].y + (ROUTE[i + 1].y - ROUTE[i].y) * f };
    }
    left -= lengths[i];
  }
  return ROUTE[ROUTE.length - 1];
}

export function Tracking({ order }: { order: Order }) {
  const tx = useText(ordersText);
  const { pick, date } = useT();
  const hood = useSettings((s) => s.hood);
  const toast = useToast();
  const [pin, setPin] = useState('parcel');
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

  const parcel = along(s.progress);
  const pins: MapPin[] = [
    { id: 'forge', x: ROUTE[0].x, y: ROUTE[0].y, label: tx.pinForge },
    { id: 'home', x: ROUTE[2].x, y: ROUTE[2].y, label: `${tx.pinHome}: ${order.address.city}` },
    { id: 'parcel', x: parcel.x, y: parcel.y, label: tx.pinParcel },
  ];
  const pinText = pins.find((p) => p.id === pin)?.label;

  return (
    <HoodMarker on={hood} label="erp.stock.picking">
      <TrackingPanel
        title={tx.tracking}
        status={<StatusPill tone={shipmentTone[s.state]} label={tx.shipment[s.state]} live={s.state === 'shipped'} />}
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
        map={
          s.state === 'shipped' ? (
            <>
              <MapFrame label={tx.mapLabel} pins={pins} selected={pin} onSelect={setPin} route={ROUTE} />
              <p aria-live="polite" className="type-small text-muted">
                {pinText}
                {pin === 'parcel' && s.eta ? ` · ${tx.eta(date(s.eta))}` : ''}
              </p>
            </>
          ) : undefined
        }
      >
        <Timeline steps={steps} label={tx.timelineLabel} />
      </TrackingPanel>
    </HoodMarker>
  );
}
