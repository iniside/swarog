/** How a customer stands with their points: the same in the live shop and in the mockup. */
import type { ReactNode } from 'react';
import { Link } from 'react-router';
import { Panel, PointsMeter, TierLadder } from '@kovan/ds/components/Account';
import { buttonClass } from '@kovan/ds/components/Button';
import type { Movement, Standing } from '../../api/contract/account';
import { Empty } from '../../app/StateView';
import { useI18n, useText } from '../../i18n/core';
import { loyaltyText } from '../../i18n/loyalty';
import { levelOf, serverDay } from '../../lib/points';

export function PointsView({ standing, history }: { standing: Standing; history: ReactNode }) {
  const x = useText(loyaltyText);
  const { pick, locale } = useI18n();
  const count = (n: number) => new Intl.NumberFormat(locale).format(n);
  const { current, next, progress } = levelOf(standing);
  return (
    <div className="flex flex-col gap-8">
      <div className="grid gap-6 lg:grid-cols-5">
        <section aria-label={x.balance} className="flex flex-col gap-4 rounded-skin border-skin border-line bg-surface p-5 md:p-6 lg:col-span-3">
          <PointsMeter
            balance={count(standing.balance)}
            balanceLabel={x.balance}
            progress={progress}
            progressLabel={next ? x.progress : x.progressTop}
            from={pick(current.name)}
            to={next && pick(next.name)}
            caption={
              <span className="flex flex-col gap-1">
                <span>{x.yearPoints(count(standing.year_points))}</span>
                <span className="font-semibold text-text">{next ? x.toNext(count(standing.to_next_level ?? next.from_points - standing.year_points), pick(next.name)) : x.topReached}</span>
              </span>
            }
          />
          {standing.balance < 0 && <p>{x.belowZero}</p>}
        </section>
        <Panel title={x.waitingTitle} className="lg:col-span-2">
          {standing.waiting.length === 0 ? (
            <p className="text-muted">{x.waitingNone}</p>
          ) : (
            <ul aria-label={x.waitingTitle} className="flex flex-col">
              {standing.waiting.map(({ points, usable_from: day }) => (
                <li key={day ?? ''} className="flex flex-wrap justify-between gap-3 border-b border-line py-3 last:border-b-0">
                  <span className="font-semibold tabular-nums">{x.points(points, count(points))}</span>
                  <span className="text-muted">{day === undefined ? x.afterDelivery : x.from(serverDay(day, locale))}</span>
                </li>
              ))}
            </ul>
          )}
          <p className="type-small text-muted">{x.waitingLead(standing.days_after_delivery)}</p>
        </Panel>
      </div>

      <section aria-labelledby="points-levels" className="flex flex-col gap-4">
        <div className="flex max-w-prose flex-col gap-1">
          <h2 id="points-levels" className="type-heading">
            {x.levelsTitle}
          </h2>
          <p className="type-small text-muted">{x.levelsLead}</p>
        </div>
        <TierLadder
          label={x.levelsTitle}
          tiers={standing.levels.map((level, at) => ({
            id: String(at),
            name: pick(level.name),
            threshold: level.from_points === 0 ? x.thresholdFirst : x.threshold(level.from_points, count(level.from_points)),
            perks: [x.rate(level.points_per_100_zl / 100, count(level.points_per_100_zl / 100))],
            state: at < standing.level ? 'reached' : at === standing.level ? 'current' : at === standing.level + 1 ? 'next' : 'locked',
            badge: at === standing.level ? x.here : at === standing.level + 1 ? x.next : undefined,
          }))}
        />
      </section>

      <section aria-labelledby="points-history" className="flex flex-col gap-4">
        <h2 id="points-history" className="type-heading">
          {x.historyTitle}
        </h2>
        {history}
      </section>
    </div>
  );
}

export function MovementRow({ movement: { at, kind, points, order_id: order }, orderPage }: { movement: Movement; orderPage: (id: string) => string }) {
  const x = useText(loyaltyText);
  const { locale } = useI18n();
  const day = serverDay(at, locale);
  return (
    <div className="flex flex-wrap items-center justify-between gap-x-6 gap-y-2 rounded-skin border-skin border-line bg-surface p-4">
      <div className="flex min-w-0 flex-col gap-1">
        <p className="font-semibold">{x.kinds[kind]}</p>
        <p className="type-small text-muted">{day}</p>
        {order !== undefined && (
          <Link to={orderPage(order)} aria-label={x.orderLabel(x.kinds[kind], day)} className="focus-ring inline-flex min-h-11 items-center self-start rounded-sm underline hover:text-accent">
            {x.order}
          </Link>
        )}
      </div>
      <p className={points < 0 ? 'tabular-nums text-muted' : 'font-semibold tabular-nums text-success'}>{x.points(points, new Intl.NumberFormat(locale, { signDisplay: 'exceptZero' }).format(points))}</p>
    </div>
  );
}

export function NoPoints() {
  const x = useText(loyaltyText);
  return (
    <Empty
      title={x.emptyTitle}
      body={x.emptyBody}
      action={
        <Link to="/products" className={buttonClass({ variant: 'primary' })}>
          {x.shop}
        </Link>
      }
    />
  );
}
