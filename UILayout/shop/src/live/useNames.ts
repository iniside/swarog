import { useEffect, useState } from 'react';
import type { Lang } from '../api/contract/catalog';
import { familyCards, getFamily, MAX_CARD_PRODUCTS } from './catalog';
import type { LiveCard, LiveFamily, LiveOption } from './catalog';
import { localized } from './family';

export interface Named {
  /** Absent for an id the shop answered nothing about. */
  card?: LiveCard;
  /** Absent when the product is off sale. */
  variant?: LiveOption;
  family?: LiveFamily;
}

/** The names of products, up to 50 of them; a family of several variants is read too, for the words of its variants. */
export function useNames(productIds: string[]) {
  const [named, setNamed] = useState<Record<string, Named>>({});
  const [failed, setFailed] = useState(false);
  const [turn, setTurn] = useState(0);
  const asked = [...new Set(productIds)].slice(0, MAX_CARD_PRODUCTS);
  const missing = asked.some((id) => !named[id]);
  useEffect(() => {
    if (!missing) return;
    let live = true;
    setFailed(false);
    void (async () => {
      const cards = await familyCards(asked);
      const found: Record<string, Named> = {};
      await Promise.all(
        cards.map(async ({ card, productIds }) => {
          const family = card.variants.length > 1 ? await getFamily(card.id).catch(() => undefined) : undefined;
          for (const id of asked.filter((one) => productIds.some((other) => other.toLowerCase() === one.toLowerCase()))) {
            found[id] = { card, family, variant: card.variants.find((v) => v.id.toLowerCase() === id.toLowerCase()) };
          }
        }),
      );
      for (const id of asked) found[id] ??= {};
      if (live) setNamed(found);
    })().catch(() => live && setFailed(true));
    return () => {
      live = false;
    };
  }, [missing, turn]);
  return { named, failed: missing && failed, retry: () => setTurn((n) => n + 1) };
}

export const nameOf = (named: Named | undefined, lang: Lang) => named?.card && localized(named.card.names, lang, named.card.name);

/** The words of the variant, where the family has several. */
export const detailOf = (named: Named | undefined, lang: Lang) =>
  named?.family?.variants
    .find((v) => v.id === named.variant?.id)
    ?.axes.map((a) => localized(a.valueLabel, lang, a.value))
    .join(' · ');
