/** The order page's returns: each one with its history, and asking for another. */
import { useEffect, useId, useRef, useState } from 'react';
import type { FormEvent } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { Checkbox, QuantityControl } from '@kovan/ds/components/Choice';
import { Badge, Banner } from '@kovan/ds/components/Feedback';
import { Select, Textarea } from '@kovan/ds/components/Field';
import { Timeline } from '@kovan/ds/components/Structure';
import type { TimelineStep } from '@kovan/ds/components/Structure';
import { useI18n, useText } from '../i18n/core';
import { statusOf, Refused } from './account/api';
import { checkoutText } from './checkout/text';
import { companyText } from './companyText';
import type { LiveOrder } from './orders';
import { askReturn, isOpen, NOTE_BYTES, REASONS, withdrawReturn } from './returns';
import type { LiveReturn, LiveReturns, ReturnReason } from './returns';
import { returnText } from './returnText';
import { usePress } from './usePress';
import { useReturns } from './useReturns';

const DAY_MS = 86_400_000;

/** `again` reads the order anew, after a move. */
export function Returns({ order, userId, again }: { order: LiveOrder; userId: string; again: () => void }) {
  const x = useText(returnText);
  const c = useText(checkoutText);
  const { lang } = useI18n();
  const read = useReturns(order, userId);
  const { data, failed, reload } = read;
  const [asking, setAsking] = useState(false);

  /** The order is read with the returns, so that the sums agree. */
  const moved = () => {
    reload();
    again();
  };
  const changed = (answered: LiveReturn) => {
    read.changed(answered);
    again();
  };

  if (data === null) return null;
  const retry = (
    <Button variant="secondary" size="sm" onClick={reload}>
      {c.retry}
    </Button>
  );
  if (!data) return failed ? <Banner tone="warning" title={x.failed} action={retry} /> : null;

  const left = piecesLeft(order, data);
  /** The server would still take a return of this order, as far as the last day allows. */
  const returnable =
    (order.state === 'paid' || order.state === 'fulfilled') &&
    !order.refunding &&
    (order.refundedInParts ?? 0) < order.total &&
    !data.returns.some((one) => isOpen(one.state)) &&
    left.some((count) => count > 0);
  const offered = returnable && data.canAsk;
  // `can_ask` can be false for other reasons, so the day itself has to be over.
  const passed = returnable && !data.canAsk && data.lastDay !== undefined && (data.answeredAt ?? Date.now()) >= Date.parse(data.lastDay) + DAY_MS;
  if (!offered && !passed && data.returns.length === 0) return null;
  const day = data.lastDay && new Intl.DateTimeFormat(lang === 'pl' ? 'pl-PL' : 'en-GB', { dateStyle: 'long', timeZone: 'UTC' }).format(Date.parse(data.lastDay));

  return (
    <section aria-label={x.title} className="flex flex-col gap-4 border-t border-line pt-4">
      <h2 className="type-title">{x.title}</h2>
      {(order.code || order.sets) && <p className="type-small text-muted">{order.sets ? x.paidDiscounted : x.paidPrice}</p>}
      {failed && <Banner tone="warning" title={x.failed} action={retry} />}
      {data.returns.map((one) => (
        <Return key={one.id} one={one} order={order} userId={userId} changed={changed} moved={moved} />
      ))}
      {passed && <p>{x.passed(day!)}</p>}
      {offered && (
        <>
          {day && <p className="type-small text-muted">{x.until(day)}</p>}
          {asking ? (
            <Ask
              order={order}
              userId={userId}
              left={left}
              close={() => setAsking(false)}
              sent={(made) => {
                setAsking(false);
                changed(made);
              }}
              refused={moved}
            />
          ) : (
            <Button variant="secondary" onClick={() => setAsking(true)}>
              {x.start}
            </Button>
          )}
        </>
      )}
    </section>
  );
}

/** For each line of the order, how many pieces no return holds; none for a line the server does not name. */
function piecesLeft(order: LiveOrder, data: LiveReturns): number[] {
  return order.lines.map((line) => {
    if (line.index === undefined) return 0;
    const held = data.held.reduce((sum, pieces) => (pieces.index === line.index ? sum + pieces.quantity : sum), 0);
    return Math.max(0, line.quantity - held);
  });
}

type SendFailure = 'busy' | 'noAnswer' | 'refused' | 'open' | 'daily' | 'pieces' | 'late' | 'invalid';

/** The server's words tell the refusals of one status apart. */
function sendFailure(error: unknown): SendFailure {
  const status = statusOf(error);
  const words = error instanceof Refused ? error.reason : '';
  if (status === 503) return 'busy';
  if (status === 400) return 'invalid';
  if (status === 409) {
    if (words.includes('open return')) return 'open';
    if (words.includes('in 24 hours')) return 'daily';
    if (words.includes('more pieces')) return 'pieces';
    if (words.includes('last day')) return 'late';
    return 'refused';
  }
  return status === 0 || status >= 500 ? 'noAnswer' : 'refused';
}

interface AskProps {
  order: LiveOrder;
  userId: string;
  left: number[];
  close: () => void;
  sent: (made: LiveReturn) => void;
  refused: () => void;
}

/** A line's name; its price tells apart the lines of one product. */
const nameOf = (order: LiveOrder, line: LiveOrder['lines'][number], money: (minor: number) => string) =>
  order.lines.filter((other) => other.title === line.title).length > 1 ? `${line.title}, ${money(line.unitPrice)}` : line.title;

function Ask({ order, userId, left, close, sent, refused }: AskProps) {
  const x = useText(returnText);
  const y = useText(companyText);
  const { moneyIn } = useI18n();
  const money = (minor: number) => moneyIn(minor, order.currency);
  const id = useId();
  const reasonId = useId();
  const noteId = useId();
  /** By the line's place in the order: how many pieces are chosen. */
  const [picks, setPicks] = useState<Record<number, number>>({});
  const [reason, setReason] = useState<ReturnReason | ''>('');
  const [note, setNote] = useState('');
  const [tried, setTried] = useState(false);
  const [failure, setFailure] = useState<SendFailure>();
  const { busy, press } = usePress();
  const alert = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (failure) alert.current?.focus();
  }, [failure]);

  // What another return has taken since it was picked is not asked for.
  const chosen = order.lines.flatMap((line, at) => {
    const quantity = Math.min(picks[at] ?? 0, left[at]!);
    return quantity > 0 ? [{ index: line.index!, quantity }] : [];
  });
  const long = new TextEncoder().encode(note.trim()).length > NOTE_BYTES;

  function submit(event: FormEvent) {
    event.preventDefault();
    setTried(true);
    if (chosen.length === 0) return document.getElementById(`${id}-first`)?.focus();
    if (!reason) return document.getElementById(reasonId)?.focus();
    if (long) return document.getElementById(noteId)?.focus();
    setFailure(undefined);
    void press(
      () => askReturn(order.id, { lines: chosen, reason, ...(note.trim() && { note: note.trim() }) }, userId),
      sent,
      (error) => {
        setFailure(sendFailure(error));
        refused();
      },
    );
  }

  const first = left.findIndex((count) => count > 0);
  return (
    <form noValidate onSubmit={submit} aria-label={x.formTitle} className="flex flex-col gap-4">
      <h3 className="type-title">{x.formTitle}</h3>
      <fieldset className="flex flex-col gap-3" aria-describedby={tried && chosen.length === 0 ? `${id}-error` : undefined}>
        <legend className="mb-2 font-semibold">{x.linesLegend}</legend>
        {order.lines.map((line, at) => {
          const max = left[at]!;
          const picked = Math.min(picks[at] ?? 0, max);
          return (
            <div key={at} className="flex flex-col gap-2 rounded-skin border-skin border-line p-3">
              <Checkbox
                id={at === first ? `${id}-first` : undefined}
                checked={picked > 0}
                disabled={max === 0}
                onChange={(e) => setPicks((now) => ({ ...now, [at]: e.target.checked ? max : 0 }))}
                label={nameOf(order, line, money)}
                hint={`${max === 0 ? x.held : max < line.quantity ? x.left(max, line.quantity) : x.bought(line.quantity)} · ${x.piecePrice(order.company ? y.gross(money(line.unitPrice)) : money(line.unitPrice))}`}
              />
              {picked > 0 && max > 1 && (
                <QuantityControl
                  label={x.quantity(nameOf(order, line, money))}
                  value={picked}
                  max={max}
                  onChange={(value) => setPicks((now) => ({ ...now, [at]: value }))}
                  refusal={x.atMost}
                  decreaseLabel={x.decrease}
                  increaseLabel={x.increase}
                />
              )}
            </div>
          );
        })}
        {tried && chosen.length === 0 && (
          <p id={`${id}-error`} className="type-small text-danger">
            {x.chooseLines}
          </p>
        )}
      </fieldset>
      <Select id={reasonId} label={x.reason} value={reason} error={tried && !reason ? x.chooseReason : undefined} onChange={(e) => setReason(e.target.value as ReturnReason)}>
        <option value="" disabled>
          {x.choose}
        </option>
        {REASONS.map((code) => (
          <option key={code} value={code}>
            {x.reasons[code]}
          </option>
        ))}
      </Select>
      <Textarea id={noteId} label={x.note} hint={x.noteHint} error={long ? x.noteLong : undefined} rows={3} value={note} onChange={(e) => setNote(e.target.value)} />
      {failure && (
        <div ref={alert} tabIndex={-1} className="focus-ring rounded-skin">
          <Banner tone="danger" title={failure === 'noAnswer' ? x.unanswered : x.sendFailed}>
            {x[failure]}
          </Banner>
        </div>
      )}
      <Button type="submit" size="lg" loading={busy}>
        {x.send}
      </Button>
      <Button variant="ghost" disabled={busy} onClick={close}>
        {x.close}
      </Button>
    </form>
  );
}

interface ReturnProps {
  one: LiveReturn;
  order: LiveOrder;
  userId: string;
  changed: (answered: LiveReturn) => void;
  moved: () => void;
}

function Return({ one, order, userId, changed, moved }: ReturnProps) {
  const x = useText(returnText);
  const { date, moneyIn } = useI18n();
  const { busy, press } = usePress();
  const [failure, setFailure] = useState<'withdrawLate' | 'withdrawAgain'>();
  const asked = one.changes[0]?.at;
  const title = asked === undefined ? x.bare : x.one(date(asked));

  const steps: TimelineStep[] = one.changes.map((change, at) => {
    const before = one.changes[at - 1]?.state;
    const failedRefund = change.state === 'received' && (before === 'refund_asked' || before === 'refunded');
    const label = failedRefund ? x.refundFailed : change.state === 'requested' && one.openedByShop ? x.byShop : x.entry[change.state];
    const last = at === one.changes.length - 1;
    return {
      id: String(at),
      label,
      ...(change.at !== undefined && { at: date(change.at) }),
      // Plain text, with the line breaks it was written with.
      ...(change.text && {
        detail: (
          <>
            <span className="font-semibold">{change.state === 'requested' && !one.openedByShop ? x.yourNote : x.shopNote}:</span>
            <p className="whitespace-pre-line break-words">{change.text}</p>
          </>
        ),
      }),
      state: change.state === 'rejected' || change.state === 'stopped' || failedRefund ? 'problem' : last && (isOpen(change.state) || change.state === 'unknown') ? 'current' : 'done',
    };
  });

  return (
    <article aria-label={title} className="flex flex-col gap-3 rounded-skin border-skin border-line p-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h3 className="font-semibold">{title}</h3>
        {one.openedByShop && <Badge tone="info">{x.byShop}</Badge>}
      </div>
      <p className="type-title">{x.state[one.state]}</p>
      {one.refunded !== undefined && <p className="font-semibold tabular-nums">{x.refunded(moneyIn(one.refunded, order.currency))}</p>}
      <ul className="flex flex-col gap-1">
        {one.lines.map((pieces) => {
          const line = order.lines.find((each) => each.index === pieces.index);
          return (
            <li key={pieces.index} className="break-words">
              {line ? nameOf(order, line, (minor) => moneyIn(minor, order.currency)) : x.product} × {pieces.quantity}
            </li>
          );
        })}
      </ul>
      <p className="type-small text-muted">
        {x.reason}: {x.reasons[one.reason]}
      </p>
      <Timeline label={x.history} steps={steps} />
      {/* An unanswered withdrawal may have arrived: once the return has moved on, there is nothing to tell. */}
      {failure && (failure === 'withdrawLate' || one.state === 'requested') && (
        <div role="alert">
          <Banner tone="danger" title={failure === 'withdrawLate' ? x.withdrawFailed : x.unanswered}>
            {x[failure]}
          </Banner>
        </div>
      )}
      {one.state === 'requested' && (
        <Button
          variant="ghost"
          loading={busy}
          onClick={() => {
            setFailure(undefined);
            void press(
              () => withdrawReturn(one.id, userId),
              changed,
              (error) => {
                setFailure(statusOf(error) === 409 ? 'withdrawLate' : 'withdrawAgain');
                moved();
              },
            );
          }}
        >
          {x.withdraw}
        </Button>
      )}
    </article>
  );
}
