import { useCallback, useId, useState } from 'react';
import { Link } from 'react-router';
import { GiftCardFace, Panel } from '@kovan/ds/components/Account';
import { Button } from '@kovan/ds/components/Button';
import { Banner, Skeleton, StatusPill } from '@kovan/ds/components/Feedback';
import { NotFound } from '../../app/StateView';
import { useI18n, useText } from '../../i18n/core';
import { serverDay } from '../../lib/points';
import { AddCardForm } from '../giftCardForm';
import { GIFT_CARDS_PAGE, readCardHistory, useMyCards } from '../giftCards';
import type { CardMovement, GiftCard } from '../giftCards';
import { useOrderPages } from '../useOrderPages';
import { GiftCardSales } from './BoughtCards';
import { giftCardsText } from './giftCardsText';
import { OrderList } from './OrderList';
import { useAccount } from './session';
import { useMe } from './useMe';

export function GiftCardsPage() {
  const x = useText(giftCardsText);
  const { userId, guestsCannotRegister } = useAccount();
  const me = useMe(userId);
  const { cards, loading, failed, absent, add, reload } = useMyCards(userId, true);
  const guest = me.status === 'ready' && me.data.guest;

  if (absent) return <NotFound />;
  return (
    <>
      <div className="flex max-w-prose flex-col gap-2">
        <h1 className="type-display-lg">{x.title}</h1>
        <p className="text-muted">{x.lead}</p>
      </div>
      {loading ? (
        <Skeleton className="h-40 w-full" label={x.loading} />
      ) : failed ? (
        <Banner tone="danger" title={x.failed} action={<Button variant="secondary" onClick={reload}>{x.retry}</Button>}>
          {x.failedBody}
        </Banner>
      ) : !cards ? (
        <Banner tone="neutral" title={x.off}>
          {x.offBody}
        </Banner>
      ) : (
        <>
          {guest ? (
            <p>
              {x.guest}{' '}
              {!guestsCannotRegister && (
                <Link to="/register" state={{ from: GIFT_CARDS_PAGE }} className="focus-ring rounded-sm font-semibold underline">
                  {x.register}
                </Link>
              )}
            </p>
          ) : (
            <Panel title={x.addTitle} className="max-w-xl">
              <p className="type-small text-muted">{x.addLead}</p>
              <AddCardForm add={add} />
            </Panel>
          )}
          <section aria-label={x.yours} className="flex flex-col gap-4">
            <h2 className="type-heading">{x.yours}</h2>
            {cards.length === 0 ? (
              <p className="text-muted">{x.empty}</p>
            ) : (
              <ul className="grid gap-8 xl:grid-cols-2">
                {cards.map((card) => (
                  <CardItem key={card.id} card={card} />
                ))}
              </ul>
            )}
          </section>
        </>
      )}
      <GiftCardSales userId={userId} guest={guest} />
    </>
  );
}

function CardItem({ card }: { card: GiftCard }) {
  const x = useText(giftCardsText);
  const { moneyIn } = useI18n();
  const [open, setOpen] = useState(false);
  const history = useId();
  const money = (minor: number) => moneyIn(minor, card.currency);
  const spent = card.state === 'active' && card.balance === 0 && card.held === 0;
  const state = spent ? 'spent' : card.state;
  const tone = state === 'active' ? 'success' : state === 'blocked' ? 'warning' : 'neutral';
  return (
    <li className="flex min-w-0 flex-col gap-3">
      <GiftCardFace className="max-w-md" amount={money(card.balance)} code={card.number} dimmed={state !== 'active'} status={<StatusPill tone={tone} label={x[state]} />} />
      <p className="type-small text-muted">{x.left(money(card.balance), money(card.value))}</p>
      {card.held > 0 && <p className="type-small">{x.held(money(card.held))}</p>}
      {card.state === 'blocked' && <p className="type-small">{x.blockedBody}</p>}
      {card.state === 'closed' && <p className="type-small">{x.closedBody}</p>}
      <Button variant="ghost" size="sm" className="self-start" aria-expanded={open} aria-controls={history} onClick={() => setOpen(!open)}>
        {open ? x.hide : x.show}
      </Button>
      <div id={history}>{open && <History card={card} />}</div>
    </li>
  );
}

function History({ card: { id, number, balance, held, currency } }: { card: GiftCard }) {
  const x = useText(giftCardsText);
  const { userId, renewed } = useAccount();
  const pages = useOrderPages(useCallback((cursor: string) => readCardHistory(id, cursor, userId), [id, balance, held, userId, renewed]));
  return (
    <OrderList
      pages={pages}
      label={x.historyOf(number)}
      failed={x.historyFailed}
      moreFailed={x.moreFailed}
      empty={<p className="type-small text-muted">{x.noHistory}</p>}
      row={(movement) => <Row movement={movement} currency={currency} />}
    />
  );
}

function Row({ movement: { at, kind, amount, order_id: order }, currency }: { movement: CardMovement; currency: string }) {
  const x = useText(giftCardsText);
  const { locale, moneyIn } = useI18n();
  const day = serverDay(at, locale);
  return (
    <div className="flex flex-wrap items-baseline justify-between gap-x-6 gap-y-1 rounded-skin border-skin border-line bg-surface p-4 type-small">
      <div className="flex min-w-0 flex-col gap-1">
        <p className="font-semibold">{x.kinds[kind]}</p>
        <p className="text-muted">{day}</p>
        {order !== undefined && (
          <Link to={`/orders/${encodeURIComponent(order)}`} aria-label={x.orderOf(x.kinds[kind], day)} className="focus-ring inline-flex min-h-11 items-center self-start rounded-sm underline hover:text-accent">
            {x.order}
          </Link>
        )}
      </div>
      <p className={amount < 0 ? 'tabular-nums text-muted' : 'font-semibold tabular-nums text-success'}>
        {amount < 0 ? '−' : '+'}
        {moneyIn(Math.abs(amount), currency)}
      </p>
    </div>
  );
}
