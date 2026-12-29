/** Paying with a gift card: the choice on the review page and the card an order holds on its own page. */
import { useId, useState } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { Radio } from '@kovan/ds/components/Choice';
import { Banner } from '@kovan/ds/components/Feedback';
import { Input } from '@kovan/ds/components/Field';
import { useI18n, useText } from '../../i18n/core';
import { usable } from '../giftCards';
import type { GiftCard, MyCards } from '../giftCards';
import type { LiveOrder } from '../orders';
import { giftCardText } from './giftCardText';

/** What a card pays of `total` and what is left to pay another way. */
export function CardSplit({ number, pays, left, currency }: { number?: string; pays: number; left: number; currency: string }) {
  const t = useText(giftCardText);
  const { moneyIn } = useI18n();
  const name = number ?? t.unnamed;
  return <p className="font-semibold">{left === 0 ? t.all(name, moneyIn(pays, currency)) : t.split(name, moneyIn(pays, currency), moneyIn(left, currency))}</p>;
}

interface PickerProps {
  mine: MyCards & { cards: GiftCard[] };
  currency: string;
  picked?: string;
  /** Undefined is without a card. */
  onPick: (id: string | undefined) => void;
  /** A guest has no cards and can add none. */
  guest: boolean;
  busy: boolean;
}

export function GiftCardPicker({ mine: { cards, add }, currency, picked, onPick, guest, busy }: PickerProps) {
  const t = useText(giftCardText);
  const { moneyIn } = useI18n();
  const name = useId();
  const [code, setCode] = useState('');
  const [adding, setAdding] = useState(false);
  const [told, setTold] = useState<GiftCard | string>();
  if (guest) return <p className="type-small text-muted">{t.needsAccount}</p>;

  const why = (card: GiftCard) => {
    if (card.state === 'blocked') return t.blocked;
    if (card.state === 'closed') return t.closed;
    if (card.state === 'unknown') return t.unusable;
    return card.currency === currency ? t.empty : t.otherCurrency;
  };
  async function send() {
    if (adding || code.trim() === '') return;
    setAdding(true);
    setTold(undefined);
    const answer = await add(code.trim());
    setAdding(false);
    setTold(answer);
    if (typeof answer === 'string') return;
    setCode('');
    if (usable(answer, currency)) onPick(answer.id);
  }
  return (
    <>
      <p className="type-small text-muted">{t.lead}</p>
      {cards.length > 0 && (
        <fieldset disabled={busy} className="flex min-w-0 flex-col gap-1">
          <legend className="mb-1 type-small font-semibold">{t.choose}</legend>
          <Radio name={name} checked={picked === undefined} onChange={() => onPick(undefined)} label={t.without} />
          {cards.map((card) => (
            <Radio key={card.id} name={name} disabled={!usable(card, currency)} checked={picked === card.id} onChange={() => onPick(card.id)} label={card.number} hint={usable(card, currency) ? t.onCard(moneyIn(card.balance, currency)) : why(card)} />
          ))}
        </fieldset>
      )}
      <form
        noValidate
        className="flex items-end gap-2"
        onSubmit={(event) => {
          event.preventDefault();
          void send();
        }}
      >
        <Input className="flex-1" label={t.code} autoComplete="off" autoCapitalize="characters" spellCheck={false} maxLength={256} value={code} error={typeof told === 'string' ? (t.codeRefused[told] ?? t.codeFailed) : undefined} onChange={(event) => setCode(event.target.value)} />
        <Button type="submit" variant="secondary" loading={adding} disabled={busy}>
          {t.add}
        </Button>
      </form>
      <p role="status" className="type-small text-muted">
        {typeof told === 'object' && t.added(told.number)}
      </p>
    </>
  );
}

interface OnOrderProps {
  order: LiveOrder;
  mine: MyCards;
  guest: boolean;
  /** The card call under way, and whether something else is. */
  changing: boolean;
  busy: boolean;
  /** Puts the card with this id on the order; undefined takes off the one that is there. */
  onChange: (cardId: string | undefined) => void;
}

/** The card part of an order that can still be paid. */
export function GiftCardOnOrder({ order, mine, guest, changing, busy, onChange }: OnOrderProps) {
  const t = useText(giftCardText);
  const [picked, setPicked] = useState<string>();
  const { card, currency } = order;
  const { cards } = mine;
  if (!card && (!cards || order.total === 0)) return null;
  const chosen = cards?.find(({ id }) => id === picked);
  const takeOff = (
    <Button variant="secondary" size="sm" loading={changing} disabled={busy} onClick={() => onChange(undefined)}>
      {t.takeOff}
    </Button>
  );
  return (
    <section aria-label={t.title} className="flex flex-col items-start gap-3">
      <h2 className="type-title">{t.title}</h2>
      {!card ? (
        <>
          <GiftCardPicker mine={{ ...mine, cards: cards! }} currency={currency} picked={picked} onPick={setPicked} guest={guest} busy={busy || changing} />
          {chosen && (
            <Button variant="secondary" loading={changing} disabled={busy} onClick={() => onChange(chosen.id)}>
              {t.use}
            </Button>
          )}
        </>
      ) : card.state === 'on' ? (
        <>
          <CardSplit number={card.number} pays={card.amount ?? 0} left={card.left} currency={currency} />
          {takeOff}
        </>
      ) : (
        <Banner
          tone="warning"
          title={card.state === 'adding' ? t.adding : t.removing}
          action={
            <div className="flex flex-wrap gap-2">
              {card.state === 'adding' && (
                <Button variant="secondary" size="sm" loading={changing} disabled={busy} onClick={() => onChange(card.id)}>
                  {t.again}
                </Button>
              )}
              {takeOff}
            </div>
          }
        />
      )}
    </section>
  );
}
