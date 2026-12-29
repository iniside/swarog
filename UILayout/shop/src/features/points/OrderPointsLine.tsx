/** What a paid order brings: the same in the live shop and in the mockup. */
import type { ReactNode } from 'react';
import type { OrderPoints } from '../../api/contract/account';
import { useI18n, useText } from '../../i18n/core';
import { loyaltyText } from '../../i18n/loyalty';
import { serverDay } from '../../lib/points';

/** `note` stands under points the order still brings. */
export function OrderPointsLine({ order: { points, taken_back: taken, usable, usable_from: day, days_after_delivery: days }, note }: { order: OrderPoints; note?: ReactNode }) {
  const x = useText(loyaltyText);
  const { locale } = useI18n();
  const count = (n: number) => x.points(n, new Intl.NumberFormat(locale).format(n));
  if (points === 0 && taken === 0) return null;
  return (
    <div className="flex flex-col gap-1">
      <p className="font-semibold">{points > 0 ? x.brings(count(points)) : x.bringsNone}</p>
      {taken > 0 && <p className="type-small text-muted">{x.taken(count(taken))}</p>}
      {points > 0 && <p className="type-small text-muted">{usable ? x.usable : day === undefined ? x.waitingLead(days) : x.usableFrom(serverDay(day, locale))}</p>}
      {points > 0 && note && <p className="type-small text-muted">{note}</p>}
    </div>
  );
}
