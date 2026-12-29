/** Reading an order's shipment: with the order, and again by itself while its parcel is on the way. */
import { useEffect, useRef, useState } from 'react';
import { wasPaid } from './checkout/settle';
import { isLocker } from './delivery';
import { getShipment } from './orders';
import type { LiveOrder, LiveShipment } from './orders';

/** The pause between two reads of a parcel on its way. */
export const FOLLOW_MS = 20_000;
/** Reads without an answer, one after another, that end the following. */
const MAX_ERRORS = 3;
/** Answers in a row that told nothing new: half an hour. The server does not say when it stopped asking the carrier. */
const MAX_QUIET = 90;
/** The pauses before the order is read again, whose state follows the delivery a little later. */
const ARRIVAL_MS = [1_000, 4_000, 10_000];

export interface ShipmentRead {
  /** Null: there is none. Absent until a read answers. */
  shipment?: LiveShipment | null;
  /** The last read got no answer. */
  failed: boolean;
  /** The parcel is still on its way and the page reads it no more, until `reload`. */
  stopped?: 'errors' | 'quiet';
  reload: () => void;
  forget: () => void;
}

/** The parcel can still move, and the server still asks about it. */
const follows = (order: LiveOrder, shipment?: LiveShipment | null) =>
  shipment?.status === 'shipped' && shipment.parcel !== undefined && shipment.parcel.state !== 'returned' && order.state !== 'refunded' && order.state !== 'chargeback';

/** An order that waits for its payment and can be a present: of a delivery by courier only that is told then. */
const readOnce = (order: LiveOrder) => order.payable && !order.company && !order.subscription;

/** Read with every read of an order that got past payment or goes to a locker, and once for one that `readOnce`; the last answer stays while the next is on its way. */
export function useShipment(order: LiveOrder, userId: string): ShipmentRead {
  const [state, setState] = useState<Omit<ShipmentRead, 'reload' | 'forget'>>({ failed: false });
  const [round, setRound] = useState(0);
  const last = useRef<LiveShipment | null>(undefined);
  // A parcel ships, or is cancelled, without the order's state changing: each order read is a reason to ask.
  useEffect(() => {
    if (!wasPaid(order) && !isLocker(order.delivery) && !(readOnce(order) && last.current === undefined)) return;
    let live = true;
    let timer: ReturnType<typeof setTimeout>;
    let errors = 0;
    let quiet = 0;
    let goesOn = false;
    const wait = () => {
      clearTimeout(timer);
      if (goesOn && document.visibilityState === 'visible') timer = setTimeout(() => void read(), FOLLOW_MS);
    };
    const read = async () => {
      let found: LiveShipment | null | undefined;
      try {
        found = (await getShipment(order.id, userId)) ?? null;
      } catch {
        // What was read before stays.
      }
      if (!live) return;
      if (found !== undefined) {
        errors = 0;
        quiet = JSON.stringify(found) === JSON.stringify(last.current) ? quiet + 1 : 0;
        last.current = found;
        const followed = follows(order, found);
        goesOn = followed && quiet < MAX_QUIET;
        setState({ shipment: found, failed: false, ...(followed && !goesOn && { stopped: 'quiet' }) });
      } else if (follows(order, last.current)) {
        errors += 1;
        goesOn = errors < MAX_ERRORS;
        if (!goesOn) setState((before) => ({ ...before, stopped: 'errors' }));
      } else {
        goesOn = false;
        setState((before) => ({ ...before, failed: true }));
      }
      wait();
    };
    setState((before) => (before.stopped ? { ...before, stopped: undefined } : before));
    void read();
    document.addEventListener('visibilitychange', wait);
    return () => {
      live = false;
      clearTimeout(timer);
      document.removeEventListener('visibilitychange', wait);
    };
  }, [order, userId, round]);
  const reload = () => {
    setState((before) => ({ ...before, failed: false }));
    setRound((n) => n + 1);
  };
  /** For after a write: the last answer no longer says what the order holds. */
  const forget = () => {
    last.current = undefined;
    setState({ failed: false });
    setRound((n) => n + 1);
  };
  return { ...state, reload, forget };
}

/** Reads the order again once the parcel this page followed is delivered, until the order says so too. */
export function useArrival(order: LiveOrder, shipment: LiveShipment | null | undefined, again: () => void) {
  const followed = useRef(false);
  const tries = useRef(0);
  const delivered = shipment?.status === 'delivered';
  useEffect(() => {
    if (follows(order, shipment)) followed.current = true;
  }, [order, shipment]);
  useEffect(() => {
    if (!delivered || !followed.current || order.state !== 'paid' || tries.current >= ARRIVAL_MS.length) return;
    const timer = setTimeout(again, ARRIVAL_MS[tries.current++]);
    return () => clearTimeout(timer);
  }, [order, delivered, again]);
}
