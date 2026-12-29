/** What the carrier told about the parcel of a shipment. */
import { Button } from '@kovan/ds/components/Button';
import { Banner } from '@kovan/ds/components/Feedback';
import { Timeline } from '@kovan/ds/components/Structure';
import { useI18n, useText } from '../i18n/core';
import type { LiveOrder, LiveParcel, LiveShipment, ParcelState } from './orders';
import { orderText } from './orderText';
import { parcelText } from './parcelText';
import type { ShipmentRead } from './useShipment';

const DAY_MS = 86_400_000;
const TROUBLE: readonly ParcelState[] = ['attempt_failed', 'returning', 'returned'];
/** There is no day to wait for any more, or not one anybody knows. */
const NO_ESTIMATE: readonly (ParcelState | undefined)[] = ['ready_to_collect', 'delivered', 'returning', 'returned'];

/** The carrier's day, else the one counted from the payment. */
function expectedAt(order: LiveOrder, parcel: LiveParcel) {
  if (parcel.estimatedAt !== undefined) return parcel.estimatedAt;
  const days = order.delivery?.estimatedDays;
  if (order.paidAt === undefined || days === undefined) return undefined;
  const day = new Date(order.paidAt);
  return day.setDate(day.getDate() + days);
}

/** Where the parcel of a shipment on its way is, what to do and when it comes. */
export function ParcelNow({ order, parcel }: { order: LiveOrder; parcel: LiveParcel }) {
  const x = useText(orderText);
  const p = useText(parcelText);
  const { locale, date } = useI18n();
  const { state, answeredAt } = parcel;
  const paidBack = order.refunding || order.state === 'refunded' || order.state === 'chargeback';
  const advice = state && !paidBack ? p.advice[state] : undefined;
  const now = state ? p.now[state] : x.shipmentState.shipped;
  const expected = NO_ESTIMATE.includes(state) || paidBack ? undefined : expectedAt(order, parcel);
  const day = expected !== undefined && new Intl.DateTimeFormat(locale, { dateStyle: 'long' }).format(expected);
  const over = expected !== undefined && new Date(expected).setHours(24, 0, 0, 0) <= Date.now();
  const old = answeredAt !== undefined && state !== 'returned' && Date.now() - answeredAt > DAY_MS;
  return (
    <>
      {advice ? (
        <Banner tone={state === 'ready_to_collect' ? 'accent' : 'warning'} title={now}>
          {advice}
        </Banner>
      ) : (
        <p role="status" className="font-semibold">
          {now}
        </p>
      )}
      {day && <p>{over ? p.wasAbout(day) : p.about(day)}</p>}
      <p className={old ? 'type-small text-warning' : 'type-small text-muted'}>{answeredAt === undefined ? p.unanswered : old ? p.old(date(answeredAt)) : p.answered(date(answeredAt))}</p>
    </>
  );
}

/** The carrier and the way of the parcel so far, and how to go on when the page has stopped reading it. */
export function ParcelWay({ shipment, parcel, stopped, reload }: { shipment: LiveShipment; parcel: LiveParcel; stopped: ShipmentRead['stopped']; reload: () => void }) {
  const p = useText(parcelText);
  const { date } = useI18n();
  const { carrier, pageUrl, events } = parcel;
  return (
    <>
      <p className="wrap-anywhere">
        <span className="type-small text-muted">{p.carrier}:</span> {carrier}
      </p>
      {pageUrl && (
        <a href={pageUrl} target="_blank" rel="noreferrer" className="focus-ring inline-flex min-h-11 w-fit items-center rounded-sm type-small font-semibold underline hover:text-accent">
          {p.page}
        </a>
      )}
      {stopped && (
        <Banner
          tone={stopped === 'errors' ? 'warning' : 'neutral'}
          title={p[stopped]}
          action={
            <Button variant="secondary" size="sm" onClick={reload}>
              {p.goOn}
            </Button>
          }
        />
      )}
      {events.length > 0 && (
        <Timeline
          label={p.way}
          steps={events.map(({ state, place, at }, nth) => ({
            id: String(events.length - nth),
            label: p.events[state],
            detail: place && <span className="wrap-anywhere">{place}</span>,
            at: date(at),
            state: TROUBLE.includes(state) ? 'problem' : nth === 0 && shipment.status === 'shipped' ? 'current' : 'done',
          }))}
        />
      )}
    </>
  );
}
