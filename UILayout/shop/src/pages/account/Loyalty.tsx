import { useState } from 'react';
import { Link } from 'react-router';
import { Copy, Gift } from 'lucide-react';
import { Panel, PointsMeter, TierLadder } from '@kovan/ds/components/Account';
import type { TierStep } from '@kovan/ds/components/Account';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Select } from '@kovan/ds/components/Field';
import { useToast } from '@kovan/ds/components/Overlay';
import { HoodMarker } from '@kovan/ds/components/Platform';
import { DataTable } from '@kovan/ds/components/Structure';
import type { Column } from '@kovan/ds/components/Structure';
import { accountApi, useAccount } from '../../api/account';
import type { LoyaltyAccount, PointsEntry, Voucher } from '../../api/contract/account';
import { POINT_VALUE, REDEEM_STEP, tiers } from '../../api/mock/seed/account';
import { Empty, StateView } from '../../app/StateView';
import { PageHeader, RowsSkeleton, TilesSkeleton, live, useAction, useCount, useCustomerId, useDay, useHoodOn } from '../../features/account/shared';
import { loyaltyText } from '../../features/account/text/loyalty';
import { useT, useText } from '../../i18n';
import { accountText } from '../../i18n/account';
import { useAsync } from '../../lib/useAsync';
import { emit } from '../../state/hood';

function tierPosition(yearPoints: number) {
  let index = 0;
  tiers.forEach((tier, i) => {
    if (yearPoints >= tier.threshold) index = i;
  });
  const current = tiers[index]!;
  const next = tiers[index + 1];
  const progress = next ? (yearPoints - current.threshold) / (next.threshold - current.threshold) : 1;
  return { index, current, next, progress };
}

export function Loyalty() {
  const x = useText(loyaltyText);
  const a = useText(accountText);
  const id = useCustomerId();
  const state = useAsync(() => accountApi.loyalty(id), [id]);
  const current = useAccount((s) => s.records[id])?.loyalty;
  const view = live(state, current);
  return (
    <div className="flex flex-col gap-8">
      <PageHeader title={x.title} lead={x.lead} />
      <StateView
        state={view}
        reload={state.reload}
        skeleton={
          <div className="flex flex-col gap-6">
            <TilesSkeleton count={3} label={a.loading} />
            <RowsSkeleton rows={4} label={a.loading} />
          </div>
        }
      >
        {(loyalty) => <LoyaltyBody loyalty={loyalty} customerId={id} />}
      </StateView>
    </div>
  );
}

function LoyaltyBody({ loyalty, customerId }: { loyalty: LoyaltyAccount; customerId: string }) {
  const x = useText(loyaltyText);
  const { pick } = useT();
  const count = useCount();
  const hood = useHoodOn();
  const position = tierPosition(loyalty.year_points);

  const steps: TierStep[] = tiers.map((tier, i) => ({
    id: tier.id,
    name: pick(tier.name),
    threshold: x.threshold(count(tier.threshold)),
    perks: tier.perks.map(pick),
    state: i < position.index ? 'reached' : i === position.index ? 'current' : i === position.index + 1 ? 'next' : 'locked',
    badge: i === position.index ? x.badgeCurrent : i === position.index + 1 ? x.badgeNext : undefined,
  }));

  return (
    <div className="flex flex-col gap-8">
      <div className="grid gap-6 lg:grid-cols-5">
        <section aria-label={x.balance} className="rounded-skin border-skin border-line bg-surface p-5 md:p-6 lg:col-span-3">
          <HoodMarker on={hood} label={x.hoodLoyalty}>
            <PointsMeter
              balance={count(loyalty.balance)}
              balanceLabel={x.balance}
              progress={position.progress}
              progressLabel={position.next ? x.progressLabel : x.progressTop}
              from={x.fromTier(pick(position.current.name))}
              to={position.next ? pick(position.next.name) : undefined}
              caption={
                <span className="flex flex-col gap-1">
                  <span>{x.yearPoints(count(loyalty.year_points))}</span>
                  <span className="font-semibold text-text">
                    {position.next ? x.toNext(count(position.next.threshold - loyalty.year_points), pick(position.next.name)) : x.topReached}
                  </span>
                </span>
              }
            />
          </HoodMarker>
        </section>
        <Panel title={x.nextTitle} className="lg:col-span-2">
          {position.next ? (
            <>
              <p className="type-small text-muted">{x.nextLead(pick(position.next.name))}</p>
              <ul className="flex flex-col gap-3">
                {position.next.perks.map((perk) => (
                  <li key={perk.en} className="flex items-start gap-3">
                    <Gift aria-hidden="true" className="mt-0.5 size-5 shrink-0 text-accent" />
                    <span>{pick(perk)}</span>
                  </li>
                ))}
              </ul>
            </>
          ) : (
            <p className="text-muted">{x.nextTop}</p>
          )}
        </Panel>
      </div>

      <section aria-labelledby="loyalty-tiers" className="flex flex-col gap-4">
        <div className="flex flex-col gap-1">
          <h2 id="loyalty-tiers" className="type-heading">
            {x.ladderTitle}
          </h2>
          <p className="type-small text-muted">{x.ladderLead}</p>
        </div>
        <TierLadder label={x.ladder} tiers={steps} />
      </section>

      <div className="grid gap-6 lg:grid-cols-2">
        <Redeem loyalty={loyalty} customerId={customerId} />
        <Panel title={x.earnTitle}>
          <dl className="flex flex-col">
            {x.earn.map((row) => (
              <div key={row.what} className="flex flex-col gap-1 border-b border-line py-3 last:border-b-0">
                <dt className="font-semibold">{row.what}</dt>
                <dd className="type-small text-muted">{row.how}</dd>
              </div>
            ))}
          </dl>
        </Panel>
      </div>

      <Codes vouchers={loyalty.vouchers} />

      <section aria-labelledby="loyalty-history" className="flex flex-col gap-4">
        <h2 id="loyalty-history" className="type-heading">
          {x.historyTitle}
        </h2>
        {loyalty.history.length === 0 ? (
          <Empty
            title={x.historyEmptyTitle}
            body={x.historyEmptyBody}
            action={
              <Link to="/products" className={buttonClass({ variant: 'primary', size: 'md' })}>
                {x.historyEmptyAction}
              </Link>
            }
          />
        ) : (
          <History loyalty={loyalty} />
        )}
      </section>
    </div>
  );
}

function Redeem({ loyalty, customerId }: { loyalty: LoyaltyAccount; customerId: string }) {
  const x = useText(loyaltyText);
  const { money } = useT();
  const count = useCount();
  const toast = useToast();
  const { busy, run } = useAction();
  const stepsAvailable = Math.floor(loyalty.balance / REDEEM_STEP);
  const [steps, setSteps] = useState(1);
  const chosen = Math.min(Math.max(steps, 1), Math.max(stepsAvailable, 1));
  const points = chosen * REDEEM_STEP;

  const redeem = () =>
    run('redeem', () => accountApi.redeem(customerId, points), (voucher) => {
      emit({
        name: 'loyalty.points_redeemed',
        plain: { en: `Swarog exchanged ${voucher.points} points for a discount code`, pl: `Swarog wymienił ${voucher.points} pkt na kod rabatowy` },
        source: 'shop',
        destination: 'swarog',
        path: ['shop', 'swarog'],
        payload: { customer_id: customerId, points: voucher.points, amount: voucher.amount, code: voucher.code },
        proposed: true,
      });
      toast({ tone: 'success', title: x.redeemDone, body: x.redeemDoneBody(money(voucher.amount)) });
      setSteps(1);
    });

  return (
    <Panel title={x.redeemTitle}>
      <p className="type-small text-muted">{x.redeemLead(count(REDEEM_STEP), money(REDEEM_STEP * POINT_VALUE))}</p>
      {stepsAvailable === 0 ? (
        <p className="rounded-skin border-skin border-dashed border-line p-4 text-muted">{x.redeemNotEnough(count(REDEEM_STEP - loyalty.balance))}</p>
      ) : (
        <div className="flex flex-col gap-4 sm:flex-row sm:items-end">
          <Select
            label={x.redeemPick}
            className="flex-1"
            value={String(chosen)}
            onChange={(event) => setSteps(Number(event.target.value))}
            options={Array.from({ length: stepsAvailable }, (_, i) => ({
              value: String(i + 1),
              label: x.redeemOption(count((i + 1) * REDEEM_STEP), money((i + 1) * REDEEM_STEP * POINT_VALUE)),
            }))}
          />
          <Button onClick={redeem} loading={busy === 'redeem'} size="lg">
            {x.redeemAction}
          </Button>
        </div>
      )}
    </Panel>
  );
}

function Codes({ vouchers }: { vouchers: Voucher[] }) {
  const x = useText(loyaltyText);
  const { money } = useT();
  const count = useCount();
  const day = useDay();
  const toast = useToast();

  const copy = async (code: string) => {
    try {
      await navigator.clipboard.writeText(code);
      toast({ tone: 'success', title: x.copied, body: x.copiedBody(code) });
    } catch {
      toast({ tone: 'warning', title: x.copyFailed, body: x.copyFailedBody });
    }
  };

  return (
    <Panel title={x.codesTitle}>
      {vouchers.length === 0 ? (
        <p className="text-muted">{x.codesEmpty}</p>
      ) : (
        <ul aria-live="polite" className="grid gap-3 md:grid-cols-2">
          {vouchers.map((voucher) => (
            <li key={voucher.code} className="flex items-center justify-between gap-4 rounded-skin border-skin border-accent bg-raised p-4">
              <div className="flex min-w-0 flex-col gap-1">
                <span className="type-title tabular-nums">{money(voucher.amount)}</span>
                <span className="type-mono break-all">{voucher.code}</span>
                <span className="type-caption text-muted">{x.codeMeta(count(voucher.points), day(voucher.created_at, 'medium'))}</span>
              </div>
              <Button variant="secondary" size="sm" aria-label={x.copyLabel(voucher.code)} iconStart={<Copy aria-hidden="true" className="size-4" />} onClick={() => void copy(voucher.code)}>
                {x.copy}
              </Button>
            </li>
          ))}
        </ul>
      )}
    </Panel>
  );
}

interface HistoryRow {
  entry: PointsEntry;
  after: number;
}

function History({ loyalty }: { loyalty: LoyaltyAccount }) {
  const x = useText(loyaltyText);
  const { pick } = useT();
  const count = useCount();
  const day = useDay();
  let running = loyalty.balance;
  const rows: HistoryRow[] = loyalty.history.map((entry) => {
    const row = { entry, after: running };
    running -= entry.points;
    return row;
  });

  const columns: Column<HistoryRow>[] = [
    { key: 'date', header: x.colDate, cell: (r) => <span className="whitespace-nowrap">{day(r.entry.at, 'medium')}</span>, sort: (p, q) => p.entry.at - q.entry.at },
    {
      key: 'what',
      header: x.colWhat,
      cell: (r) =>
        r.entry.order_id ? (
          <Link to={`/account/orders/${r.entry.order_id}`} className="focus-ring inline-flex min-h-11 items-center rounded-sm text-accent hover:underline">
            {pick(r.entry.label)}
          </Link>
        ) : (
          pick(r.entry.label)
        ),
    },
    {
      key: 'points',
      header: x.colPoints,
      align: 'right',
      cell: (r) => <span className={r.entry.points < 0 ? 'tabular-nums text-muted' : 'tabular-nums font-semibold text-success'}>{`${r.entry.points > 0 ? '+' : ''}${count(r.entry.points)}`}</span>,
      sort: (p, q) => p.entry.points - q.entry.points,
    },
    { key: 'balance', header: x.colBalance, align: 'right', cell: (r) => <span className="tabular-nums">{count(r.after)}</span> },
  ];

  return <DataTable columns={columns} rows={rows} rowKey={(r) => r.entry.id} caption={x.historyCaption} />;
}
