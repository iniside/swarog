import { useEffect, useState } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { Checkbox } from '@kovan/ds/components/Choice';
import { Banner } from '@kovan/ds/components/Feedback';
import { useI18n, useText } from '../../i18n/core';
import { useMyCards } from '../giftCards';
import { beginDelete, deleteAccount } from './me';
import { pagesText, refusalBody } from './pagesText';
import { securityText } from './securityText';
import { useAccount } from './session';
import type { Deletion } from './session';
import { useMe } from './useMe';

export function DeletePage() {
  const text = useText(securityText);
  const shared = useText(pagesText);
  const me = useMe();
  const { moneyIn } = useI18n();
  const { userId } = useAccount();
  const { cards, moneyOnCards, loading: cardsLoading, failed: cardsFailed, absent: noCards, reload: readCards } = useMyCards(userId, true);
  // What orders not yet paid hold is lost too: it can only come back to a closed card.
  const onCards = new Map<string, number>();
  for (const { state, currency, balance, held } of cards ?? []) {
    if (state !== 'closed' && balance + held > 0) onCards.set(currency, (onCards.get(currency) ?? 0) + balance + held);
  }
  // A server that does not tell has not said "no".
  const cardsUnread = cardsFailed || (!cardsLoading && !noCards && cards === null && moneyOnCards === undefined);
  const cardsWarning = onCards.size > 0 ? text.giftCardsLost([...onCards].map(([currency, sum]) => moneyIn(sum, currency)).join(', ')) : moneyOnCards ? text.giftCardsLostToo : undefined;
  // The server's ticket stands for the first step; `sure` is the second.
  const [ticket, setTicket] = useState('');
  const [sure, setSure] = useState(false);
  const [unticked, setUnticked] = useState(false);
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<{ title: string; body: string }>();

  // The button that asked for the ticket is gone: the step that replaced it takes the focus.
  useEffect(() => {
    if (ticket) document.getElementById('delete-sure')?.focus();
  }, [ticket]);

  const failed = (body: string) => setProblem({ title: text.deletionFailed, body });
  /** An outcome that left the customer on the page; `title` is for a refusal. */
  const report = (outcome: Exclude<Deletion, 'kept'>, title: string) => setProblem(outcome === 'unknown' ? { title: text.unknownTitle, body: text.unknownBody } : { title, body: refusalBody(shared, outcome) });
  const restart = () => {
    setTicket('');
    setSure(false);
    setUnticked(false);
    setProblem(undefined);
  };

  async function start() {
    setBusy(true);
    setProblem(undefined);
    const begun = await beginDelete();
    if ('ticket' in begun) setTicket(begun.ticket);
    else if (begun.outcome !== 'kept') report(begun.outcome, text.startFailed);
    setBusy(false);
  }

  async function erase() {
    if (!sure) {
      setUnticked(true);
      return;
    }
    setBusy(true);
    setProblem(undefined);
    // A 200 signs out, which leaves this page.
    const outcome = await deleteAccount(ticket);
    setBusy(false);
    if (outcome === 'kept') failed(text.deletionUnanswered);
    else if (outcome === 404) {
      restart();
      failed(text.expired);
    } else if (outcome !== 200) report(outcome, text.deletionFailed);
  }

  return (
    <>
      <div className="flex flex-col gap-2">
        <h1 className="type-display-lg">{text.deletion}</h1>
        <p className="text-muted">{text.deletionLead}</p>
      </div>
      {problem && (
        <Banner tone="danger" title={problem.title}>
          {problem.body}
        </Banner>
      )}
      <div className="flex max-w-xl flex-col gap-3 rounded-skin border-skin border-line bg-surface p-5">
        <h2 className="type-title">{text.warningTitle}</h2>
        <ul className="flex list-disc flex-col gap-1 pl-5">
          {text.warningPoints.map((point) => (
            <li key={point}>{point}</li>
          ))}
        </ul>
        {cardsLoading && <p role="status">{text.giftCardsChecking}</p>}
        {cardsWarning && <p className="font-semibold">{cardsWarning}</p>}
        {cardsUnread && (
          <>
            <p className="font-semibold">{text.giftCardsUnknown}</p>
            {cardsFailed && (
              <Button variant="secondary" size="sm" className="self-start" onClick={readCards}>
                {text.giftCardsCheck}
              </Button>
            )}
          </>
        )}
        {me.status === 'ready' && me.data.guest && <p>{text.guestDeletion}</p>}
      </div>
      {ticket ? (
        <div className="flex flex-col items-start gap-3">
          <Checkbox id="delete-sure" label={text.sure} checked={sure} onChange={(e) => setSure(e.target.checked)} />
          {unticked && !sure && (
            <p role="alert" className="type-caption text-danger">
              {text.sureRequired}
            </p>
          )}
          <div className="flex flex-wrap gap-3">
            <Button variant="danger" loading={busy} disabled={cardsLoading} onClick={() => void erase()}>
              {text.confirmDeletion}
            </Button>
            <Button variant="ghost" disabled={busy} onClick={restart}>
              {shared.cancel}
            </Button>
          </div>
        </div>
      ) : (
        <Button variant="danger" loading={busy} disabled={cardsLoading} onClick={() => void start()} className="self-start">
          {text.startDeletion}
        </Button>
      )}
    </>
  );
}
