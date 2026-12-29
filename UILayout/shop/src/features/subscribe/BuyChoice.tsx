import { useState } from 'react';
import type { ReactNode } from 'react';
import { Link } from 'react-router';
import { buttonClass } from '@kovan/ds/components/Button';
import { Radio } from '@kovan/ds/components/Choice';
import { Select } from '@kovan/ds/components/Field';
import { useText } from '../../i18n/core';
import { subscribingText } from '../../i18n/subscribing';
import { subscriptionText } from '../../i18n/subscriptions';

export const QUANTITIES = Array.from({ length: 10 }, (_, at) => ({ value: String(at + 1), label: String(at + 1) }));

/** Buying one time, which is `children`, or again and again. Without an offer there is nothing to choose. */
export function BuyChoice({ offer, soldOut, to, children }: { offer?: { discount: number; rhythms: number[] }; soldOut: boolean; to: (rhythm: number, quantity: number) => string; children: ReactNode }) {
  const x = useText(subscribingText);
  const s = useText(subscriptionText);
  const [again, setAgain] = useState(false);
  const [picked, setPicked] = useState<number>();
  const [quantity, setQuantity] = useState(1);
  const rhythm = offer?.rhythms.find((months) => months === picked) ?? offer?.rhythms[0];
  return (
    <>
      {offer && (
        <fieldset className="flex min-w-0 flex-col gap-2 rounded-skin border-skin border-line bg-surface p-4">
          <legend className="type-small font-semibold">{x.how}</legend>
          <Radio name="buy-how" label={x.once} checked={!again} onChange={() => setAgain(false)} />
          <Radio name="buy-how" label={x.again} hint={x.againHint(offer.discount)} checked={again} onChange={() => setAgain(true)} />
        </fieldset>
      )}
      {!(offer && again) && children}
      {offer && again && rhythm !== undefined && (
        <div className="flex flex-col gap-4">
          <div className="grid gap-4 sm:grid-cols-2">
            <Select label={x.rhythm} value={String(rhythm)} options={offer.rhythms.map((months) => ({ value: String(months), label: s.every(months) }))} onChange={(event) => setPicked(Number(event.target.value))} />
            <Select label={x.quantity} value={String(quantity)} options={QUANTITIES} onChange={(event) => setQuantity(Number(event.target.value))} />
          </div>
          {soldOut && <p className="type-small text-warning">{x.soldOut}</p>}
          <Link to={to(rhythm, quantity)} className={buttonClass({ variant: 'primary', size: 'lg', className: 'self-start' })}>
            {x.goOn}
          </Link>
        </div>
      )}
    </>
  );
}
