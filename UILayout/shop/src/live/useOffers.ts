import { useEffect, useState } from 'react';
import { readOffers } from './subscribing';
import type { Offer } from './subscribing';

/** The subscriptions the shop offers of the products. Nothing until it has told, nor when it does not tell: one can still buy one time. */
export function useOffers(productIds: string[]): Offer[] {
  const [offers, setOffers] = useState<Offer[]>([]);
  const asked = productIds.join('\n');
  useEffect(() => {
    setOffers([]);
    if (asked === '') return;
    let live = true;
    readOffers(asked.split('\n')).then(
      (told) => live && setOffers(told),
      () => undefined,
    );
    return () => {
      live = false;
    };
  }, [asked]);
  return offers;
}
