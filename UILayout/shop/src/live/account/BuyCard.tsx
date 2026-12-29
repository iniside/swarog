import { useRef, useState } from 'react';
import { Link } from 'react-router';
import { Panel } from '@kovan/ds/components/Account';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Banner, Chip } from '@kovan/ds/components/Feedback';
import { Input, Textarea } from '@kovan/ds/components/Field';
import { useI18n, useText } from '../../i18n/core';
import { amountText, parseAmount } from '../../lib/money';
import { useAsync } from '../../lib/useAsync';
import { buyCard, MAX_MESSAGE, MAX_NAME, purchaseKey, readOffer } from '../giftCardSales';
import type { NewCard, Purchase } from '../giftCardSales';
import { usePaymentMethods } from '../paymentMethods';
import { refusalWord } from '../quote';
import { useLeave } from '../useLeave';
import { isAbsent } from './api';
import { useSaveForm } from './Form';
import type { Errors } from './Form';
import { giftCardSalesText } from './giftCardSalesText';
import { isOrderEmail } from './rules';

const [AMOUNT, NAME, EMAIL, MESSAGE, DAY] = ['gift-amount', 'gift-name', 'gift-email', 'gift-message', 'gift-day'] as const;

/** The field each of these refusals is about. */
const FIELD_OF: Record<string, string> = { amount_not_sold: AMOUNT, recipient_name_refused: NAME, recipient_refused: EMAIL, message_refused: MESSAGE, day_refused: DAY };

const lengthOf = (text: string) => [...text.trim()].length;

/** The form that buys a card for somebody and leaves for the provider's page; nothing while no card is sold. `changed` is told of a purchase that is on the list and was not left for. */
export function BuyCard({ userId, changed }: { userId: string; changed: () => void }) {
  const x = useText(giftCardSalesText);
  const { lang, locale, moneyIn } = useI18n();
  const { armed } = usePaymentMethods();
  const offer = useAsync(() => readOffer(userId), [userId]);
  const [choice, setChoice] = useState<number | 'free'>();
  const [typed, setTyped] = useState('');
  const [name, setName] = useState('');
  const [email, setEmail] = useState('');
  const [message, setMessage] = useState('');
  const [chosenDay, setDay] = useState('');
  const [refusal, setRefusal] = useState<{ word?: string; body: string }>();
  const [paid, setPaid] = useState(false);
  const { leaving, go } = useLeave();
  /** The same purchase keeps its key until it is known how it ended. */
  const request = useRef<{ of: string; key: string }>(undefined);
  const answer = useRef<Purchase>(undefined);

  const sold = offer.status === 'ready' ? offer.data : null;
  const picked = choice ?? sold?.amounts[0] ?? 'free';
  const amount = sold && picked === 'free' ? parseAmount(typed, sold.currency, locale) : picked === 'free' ? undefined : picked;
  const day = chosenDay || (sold?.firstDay ?? '');
  const free = sold?.free;
  const sells = (minor: number) => sold !== null && (sold.amounts.includes(minor) || (free !== undefined && minor >= free.smallest && minor <= free.largest));
  const limits = sold && free ? x.between(moneyIn(free.smallest, sold.currency), moneyIn(free.largest, sold.currency)) : undefined;

  const form = useSaveForm({
    check: (): Errors => ({
      ...((amount === undefined || !sells(amount)) && { [AMOUNT]: limits ?? x.fields[AMOUNT] }),
      ...((lengthOf(name) === 0 || lengthOf(name) > MAX_NAME) && { [NAME]: x.fields[NAME] }),
      ...(!isOrderEmail(email) && { [EMAIL]: x.fields[EMAIL] }),
      ...(lengthOf(message) > MAX_MESSAGE && { [MESSAGE]: x.fields[MESSAGE] }),
      ...((day < sold!.firstDay || day > sold!.lastDay) && { [DAY]: x.fields[DAY] }),
    }),
    save: async () => {
      setRefusal(undefined);
      setPaid(false);
      const card: NewCard = { amount: amount!, currency: sold!.currency, recipient_email: email.trim(), recipient_name: name.trim(), message: message.trim(), day, language: lang };
      // The server does not compare the language of a repeat, so another one is no other purchase.
      const of = JSON.stringify({ ...card, language: undefined });
      if (request.current?.of !== of) request.current = { of, key: purchaseKey() };
      answer.current = await buyCard(request.current.key, card, userId);
    },
    saved: () => {
      const { url, state } = answer.current!;
      if (url) return go(url);
      // Without a page an unpaid one can still be paid, so the next press asks for it again.
      if (state === 'unpaid') setRefusal({ body: x.noPage });
      else {
        request.current = undefined;
        if (state === 'not_paid') setRefusal({ body: x.ended });
        else setPaid(true);
      }
      changed();
    },
    refused: (status, reason) => {
      const word = refusalWord(reason) ?? '';
      const field = FIELD_OF[word];
      if (word === 'other_purchase') request.current = undefined;
      if (word === 'amount_not_sold') setChoice(undefined);
      if (word === 'amount_not_sold' || word === 'day_refused') offer.reload();
      if (field) return { [field]: word === 'amount_not_sold' ? x.amountGone : x.fields[field]! };
      setRefusal({ word, body: x.refused[word] ?? (status === 429 ? x.limited : status >= 400 && status < 500 ? x.notHere : x.unanswered) });
    },
  });

  if (offer.status === 'error' && !isAbsent(offer.error)) {
    return (
      <Banner tone="warning" title={x.offerFailed} action={<Button variant="secondary" onClick={offer.reload}>{x.retry}</Button>} />
    );
  }
  if (!sold || armed === false) return null;
  const inform = (error?: string) => error && <p className="type-caption text-danger">{error}</p>;
  return (
    <Panel title={x.buyTitle}>
      <p className="type-small text-muted">{x.buyLead}</p>
      {paid && (
        <div role="status">
          <Banner tone="success" title={x.alreadyPaid} />
        </div>
      )}
      {refusal && (
        <div ref={form.alert} tabIndex={-1} className="focus-ring rounded-skin">
          <Banner
            tone="danger"
            title={x.buyFailed}
            action={
              refusal.word === 'email_not_verified' && (
                <Link to="/account/profile" className={buttonClass({ variant: 'secondary', size: 'sm' })}>
                  {x.toProfile}
                </Link>
              )
            }
          >
            {refusal.body}
          </Banner>
        </div>
      )}
      <form noValidate onSubmit={(event) => void form.submit(event)}>
        <fieldset disabled={form.busy || leaving} className="flex min-w-0 flex-col gap-5">
          <fieldset id={picked === 'free' ? undefined : AMOUNT} tabIndex={-1} className="flex flex-col gap-3">
            <legend className="pb-2 type-small font-semibold">{x.amount}</legend>
            {sold.amounts.length > 0 && (
              <div className="flex flex-wrap gap-2">
                {sold.amounts.map((value) => (
                  <Chip key={value} selected={picked === value} onClick={() => setChoice(value)}>
                    {moneyIn(value, sold.currency)}
                  </Chip>
                ))}
                {free && (
                  <Chip selected={picked === 'free'} onClick={() => setChoice('free')}>
                    {x.otherAmount}
                  </Chip>
                )}
              </div>
            )}
            {picked === 'free' ? (
              <Input id={AMOUNT} className="max-w-xs" label={x.amountIn(sold.currency)} hint={limits} inputMode="decimal" placeholder={free && amountText(free.smallest, sold.currency, locale)} value={typed} error={form.errors[AMOUNT]} onChange={(event) => setTyped(event.target.value)} />
            ) : (
              inform(form.errors[AMOUNT])
            )}
          </fieldset>
          <div className="grid gap-5 md:grid-cols-2">
            <Input id={NAME} label={x.name} autoComplete="off" maxLength={MAX_NAME} value={name} error={form.errors[NAME]} onChange={(event) => setName(event.target.value)} />
            <Input id={EMAIL} label={x.email} type="email" autoComplete="off" value={email} error={form.errors[EMAIL]} onChange={(event) => setEmail(event.target.value)} />
          </div>
          <Textarea id={MESSAGE} label={x.message} hint={x.messageHint(MAX_MESSAGE - lengthOf(message))} rows={3} value={message} error={form.errors[MESSAGE]} onChange={(event) => setMessage(event.target.value)} />
          <Input id={DAY} className="max-w-xs" label={x.day} hint={x.dayHint} type="date" min={sold.firstDay} max={sold.lastDay} value={day} error={form.errors[DAY]} onChange={(event) => setDay(event.target.value)} />
          <Button type="submit" className="self-start" loading={form.busy || leaving}>
            {amount !== undefined && sells(amount) ? x.buyFor(moneyIn(amount, sold.currency)) : x.buy}
          </Button>
        </fieldset>
      </form>
    </Panel>
  );
}
