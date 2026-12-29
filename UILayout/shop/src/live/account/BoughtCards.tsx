import { useCallback, useEffect, useRef, useState } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { StatusPill } from '@kovan/ds/components/Feedback';
import type { Tone } from '@kovan/ds/components/Feedback';
import { Input } from '@kovan/ds/components/Field';
import { useI18n, useText } from '../../i18n/core';
import { serverDay } from '../../lib/points';
import { readPurchase, readPurchases, sendAgain } from '../giftCardSales';
import type { Purchase } from '../giftCardSales';
import { refusalWord } from '../quote';
import { useLeave } from '../useLeave';
import { POLL_MS } from '../useOrder';
import { useProblemPages } from '../useOrderPages';
import { usePress } from '../usePress';
import { isAbsent } from './api';
import { BuyCard } from './BuyCard';
import { useSaveForm } from './Form';
import type { Errors } from './Form';
import { FormDialog } from './FormDialog';
import { giftCardSalesText } from './giftCardSalesText';
import { OrderList } from './OrderList';
import { isOrderEmail } from './rules';
import { useAccount } from './session';

const SEND_TO = 'gift-send-to';
const TONES: Record<Purchase['state'], Tone> = { unpaid: 'warning', not_paid: 'neutral', waiting: 'info', sent: 'success', added: 'success', taken_back: 'neutral', other: 'neutral' };

/** Buying a card for somebody and what became of those bought. A server without the calls shows nothing of either. */
export function GiftCardSales({ userId, guest }: { userId: string; guest: boolean }) {
  const x = useText(giftCardSalesText);
  const { renewed } = useAccount();
  const { pages, problem: absent } = useProblemPages(useCallback((cursor: string) => readPurchases(cursor, userId), [userId, renewed]), isAbsent);
  const { shown, failed } = pages;
  const listed = !absent && (shown ? shown.orders.length > 0 || shown.next !== '' : failed);
  return (
    <>
      {!guest && <BuyCard userId={userId} changed={pages.retry} />}
      {listed && (
        <section aria-label={x.bought} className="flex flex-col gap-4">
          <h2 className="type-heading">{x.bought}</h2>
          <OrderList pages={pages} label={x.bought} failed={x.listFailed} moreFailed={x.moreFailed} empty={null} row={(purchase) => <BoughtCard purchase={purchase} userId={userId} />} />
        </section>
      )}
    </>
  );
}

/** The purchase as it stands: an unpaid one is asked about for a while, and again when the tab is shown, as the way back from the provider tells nothing. */
function usePurchase(read: Purchase, userId: string): [Purchase, (purchase: Purchase) => void] {
  const [purchase, setPurchase] = useState(read);
  const { id } = read;
  const unpaid = purchase.state === 'unpaid';
  useEffect(() => setPurchase(read), [read]);
  useEffect(() => {
    if (!unpaid) return;
    let live = true;
    let timer: ReturnType<typeof setTimeout>;
    let tries = 0;
    const ask = async () => {
      const now = await readPurchase(id, userId).catch(() => undefined);
      if (!live) return;
      if (now) setPurchase(now);
      if ((!now || now.state === 'unpaid') && tries < POLL_MS.length) {
        clearTimeout(timer);
        timer = setTimeout(() => void ask(), POLL_MS[tries++]);
      }
    };
    const shown = () => {
      if (document.visibilityState !== 'visible') return;
      tries = 0;
      void ask();
    };
    void ask();
    document.addEventListener('visibilitychange', shown);
    return () => {
      live = false;
      clearTimeout(timer);
      document.removeEventListener('visibilitychange', shown);
    };
  }, [id, userId, unpaid]);
  return [purchase, setPurchase];
}

function BoughtCard({ purchase: read, userId }: { purchase: Purchase; userId: string }) {
  const x = useText(giftCardSalesText);
  const { locale, moneyIn } = useI18n();
  const [purchase, setPurchase] = usePurchase(read, userId);
  const { busy, press } = usePress();
  const { leaving, go } = useLeave();
  const [told, setTold] = useState<string>();
  const [sending, setSending] = useState(false);
  const { id, state, name, email, sendsLeft } = purchase;
  const money = moneyIn(purchase.amount, purchase.currency);

  const pay = () => {
    setTold(undefined);
    // The page may have ended or been paid on since it was read.
    void press(
      () => readPurchase(id, userId),
      (now) => {
        setPurchase(now);
        if (now.url) go(now.url);
        else if (now.state === 'unpaid') setTold(x.noPage);
      },
      () => setTold(x.payFailed),
    );
  };
  return (
    <div className="flex flex-col gap-2 rounded-skin border-skin border-line bg-surface p-4 type-small">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <p className="min-w-0 break-words font-semibold">{x.cardFor(money, name)}</p>
        <StatusPill tone={TONES[state]} label={x.states[state]} />
      </div>
      <p className="break-words text-muted">{email}</p>
      {state !== 'taken_back' && state !== 'not_paid' && <p className="text-muted">{x.mailDay(serverDay(purchase.day, locale))}</p>}
      {x.about[state] && <p>{x.about[state]}</p>}
      {purchase.message && <blockquote className="whitespace-pre-line break-words border-l-strong border-accent pl-3 text-muted">{purchase.message}</blockquote>}
      {state === 'unpaid' && (
        <Button variant="secondary" size="sm" className="self-start" loading={busy || leaving} aria-label={x.payLabel(money, name)} onClick={pay}>
          {x.pay}
        </Button>
      )}
      {state === 'sent' && sendsLeft === 0 && <p className="text-muted">{x.refusedAgain.no_sends_left}</p>}
      {state === 'sent' && !!sendsLeft && (
        <Button
          variant="secondary"
          size="sm"
          className="self-start"
          aria-label={x.sendLabel(money, name)}
          onClick={() => {
            setTold(undefined);
            setSending(true);
          }}
        >
          {x.send}
        </Button>
      )}
      <p role="status" className="empty:hidden">
        {told}
      </p>
      {sending && (
        <SendAgain
          purchase={purchase}
          userId={userId}
          changed={setPurchase}
          onSent={(now) => {
            setPurchase(now);
            setSending(false);
            setTold(x.sentAgain(now.email));
          }}
          onClose={() => setSending(false)}
        />
      )}
    </div>
  );
}

function SendAgain({ purchase, userId, changed, onSent, onClose }: { purchase: Purchase; userId: string; changed: (now: Purchase) => void; onSent: (now: Purchase) => void; onClose: () => void }) {
  const x = useText(giftCardSalesText);
  const [email, setEmail] = useState(purchase.email);
  const [problem, setProblem] = useState<string>();
  const sent = useRef<Purchase>(undefined);
  const left = purchase.sendsLeft ?? 0;
  const form = useSaveForm({
    check: (): Errors => (isOrderEmail(email) ? {} : { [SEND_TO]: x.fields['gift-email']! }),
    save: async () => {
      setProblem(undefined);
      sent.current = await sendAgain(purchase.id, email.trim(), left, userId);
    },
    saved: () => onSent(sent.current!),
    refused: (status, reason) => {
      const word = refusalWord(reason) ?? '';
      if (word === 'recipient_refused') return { [SEND_TO]: x.fields['gift-email']! };
      const known = x.refusedAgain[word];
      setProblem(known ?? (status === 429 ? x.limited : x.sendUnanswered));
      // The word says that the purchase is not as it was read.
      if (known) void readPurchase(purchase.id, userId).then(changed, () => {});
    },
  });
  return (
    <FormDialog id="send-gift-card" title={x.sendTitle} submit={x.send} form={form} busy={form.busy} ready={left > 0} problem={problem ? { title: x.sendFailed, body: problem } : undefined} onClose={onClose}>
      <p>{x.sendLead}</p>
      <Input id={SEND_TO} label={x.email} type="email" autoComplete="off" value={email} error={form.errors[SEND_TO]} onChange={(event) => setEmail(event.target.value)} />
      <p className="type-small text-muted">{x.sendsLeft(left)}</p>
    </FormDialog>
  );
}
