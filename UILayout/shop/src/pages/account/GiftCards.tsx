import { useState } from 'react';
import type { FormEvent } from 'react';
import { Copy, Gift, Search } from 'lucide-react';
import { GiftCardFace, Panel } from '@kovan/ds/components/Account';
import { Button } from '@kovan/ds/components/Button';
import { Input, Textarea } from '@kovan/ds/components/Field';
import { Banner, Chip, StatusPill } from '@kovan/ds/components/Feedback';
import { useToast } from '@kovan/ds/components/Overlay';
import { HoodMarker } from '@kovan/ds/components/Platform';
import { accountApi, giftCardBalance, useAccount } from '../../api/account';
import type { GiftCard } from '../../api/contract/account';
import { Empty, StateView } from '../../app/StateView';
import { PageHeader, TilesSkeleton, live, useAction, useCustomerId, useDay, useHoodOn } from '../../features/account/shared';
import { giftText } from '../../features/account/text/gifts';
import { useT, useText } from '../../i18n';
import { useAsync } from '../../lib/useAsync';
import { clock } from '../../state/clock';
import { emit } from '../../state/hood';

const AMOUNTS = [10000, 20000, 30000, 50000];
const MESSAGE_MAX = 200;
const isEmail = (value: string) => /^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(value.trim());
const pad = (n: number) => String(n).padStart(2, '0');
const isoDay = (ms: number) => {
  const d = new Date(ms);
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
};

function CardItem({ card }: { card: GiftCard }) {
  const g = useText(giftText);
  const { money, pick } = useT();
  const day = useDay();
  const toast = useToast();
  const hood = useHoodOn();
  const balance = giftCardBalance(card);
  const tone = card.state === 'active' ? 'success' : card.state === 'scheduled' ? 'info' : card.state === 'blocked' ? 'warning' : 'neutral';
  const caption = card.bought
    ? [card.recipient ? g.forWhom(card.recipient) : undefined, card.state === 'scheduled' && card.deliver_on ? g.deliversOn(day(card.deliver_on)) : undefined].filter(Boolean).join(' · ')
    : card.received_from
      ? g.from(card.received_from)
      : undefined;

  const copy = async () => {
    try {
      await navigator.clipboard.writeText(card.code);
      toast({ tone: 'success', title: g.copied, body: g.copiedBody });
    } catch {
      toast({ tone: 'warning', title: g.copyFailed, body: g.copyFailedBody(card.code) });
    }
  };

  return (
    <li className="flex flex-col gap-4">
      <HoodMarker on={hood} label={g.liveBalance}>
        <GiftCardFace amount={money(card.state === 'scheduled' ? card.initial : balance)} code={card.code} caption={caption || undefined} dimmed={card.state !== 'active' && card.state !== 'scheduled'} status={<StatusPill tone={tone} label={g[card.state]} />} />
      </HoodMarker>
      <div className="flex flex-wrap items-center justify-between gap-3">
        <p className="type-small text-muted">
          {g.balance}: <span className="font-semibold text-text">{money(balance)}</span> {g.of(money(card.initial))}
        </p>
        <Button variant="secondary" size="sm" onClick={copy} aria-label={g.copyLabel(card.code)} iconStart={<Copy aria-hidden="true" className="size-4" />}>
          {g.copy}
        </Button>
      </div>
      {card.state === 'blocked' || card.state === 'closed' ? <p className="type-small">{card.state === 'blocked' ? g.blockedBody : g.closedBody}</p> : null}
      {card.message ? <blockquote className="border-l-strong border-accent pl-3 type-small text-muted">{card.message}</blockquote> : null}
      <details className="group">
        <summary className="focus-ring flex min-h-11 cursor-pointer items-center rounded-sm type-small font-semibold">{g.history}</summary>
        <ol className="flex flex-col gap-2 pt-2">
          {card.history.map((entry, i) => (
            <li key={i} className="flex items-baseline justify-between gap-3 type-small">
              <span className="flex flex-col">
                <span>{pick(entry.label)}</span>
                <span className="type-caption text-muted">{day(entry.at, 'medium')}</span>
              </span>
              <span className={entry.amount < 0 ? 'tabular-nums text-muted' : 'tabular-nums text-success'}>
                {entry.amount > 0 ? '+' : ''}
                {money(entry.amount)}
              </span>
            </li>
          ))}
        </ol>
      </details>
    </li>
  );
}

function CheckBalance() {
  const g = useText(giftText);
  const { money } = useT();
  const { busy, run } = useAction();
  const [code, setCode] = useState('');
  const [error, setError] = useState<string | undefined>();
  const [result, setResult] = useState<{ code: string; balance: number } | null | undefined>();

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (!code.trim()) {
      setError(g.codeRequired);
      return;
    }
    setError(undefined);
    await run('check', () => accountApi.checkGiftCard(code), (found) => {
      setResult(found);
      emit({
        name: 'giftcard.balance_checked',
        plain: { en: found ? 'Gift card balance read' : 'Unknown gift card code', pl: found ? 'Odczytano saldo karty' : 'Nieznany kod karty' },
        source: 'shop',
        destination: 'swarog',
        path: ['shop', 'swarog'],
        payload: { code: code.trim().toUpperCase(), found: Boolean(found), balance: found?.balance },
        proposed: true,
      });
    });
  };

  return (
    <Panel title={g.checkTitle} action={<Search aria-hidden="true" className="size-5 text-accent" />}>
      <p className="type-small text-muted">{g.checkLead}</p>
      <form noValidate onSubmit={submit} className="flex flex-col gap-3 sm:flex-row sm:items-start">
        <Input label={g.code} hint={g.codeHint} value={code} error={error} autoComplete="off" autoCapitalize="characters" spellCheck={false} onChange={(e) => setCode(e.target.value)} className="flex-1" />
        <Button type="submit" variant="secondary" loading={busy === 'check'} className="sm:mt-7">
          {g.check}
        </Button>
      </form>
      <div aria-live="polite">
        {result === undefined ? null : result ? (
          <Banner tone={result.balance > 0 ? 'success' : 'neutral'} title={g.checkFound(result.code)}>
            {result.balance > 0 ? g.checkBalance(money(result.balance)) : g.checkEmpty}
          </Banner>
        ) : (
          <Banner tone="warning" title={g.checkMissing}>
            {g.checkMissingBody}
          </Banner>
        )}
      </div>
    </Panel>
  );
}

function BuyCard({ customerId }: { customerId: string }) {
  const g = useText(giftText);
  const { money } = useT();
  const day = useDay();
  const toast = useToast();
  const { busy, run } = useAction();
  const today = isoDay(clock.now());
  const [preset, setPreset] = useState<number | 'custom'>(20000);
  const [custom, setCustom] = useState('');
  const [name, setName] = useState('');
  const [email, setEmail] = useState('');
  const [message, setMessage] = useState('');
  const [date, setDate] = useState(today);
  const [errors, setErrors] = useState<Partial<Record<'amount' | 'name' | 'email' | 'date', string>>>({});

  const amount = preset === 'custom' ? Math.round(Number(custom.replace(',', '.')) * 100) : preset;
  const amountOk = Number.isFinite(amount) && amount >= 5000 && amount <= 200000;

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    const next = {
      amount: amountOk ? undefined : g.amountInvalid,
      name: name.trim() ? undefined : g.nameRequired,
      email: isEmail(email) ? undefined : g.emailInvalid,
      date: date && date >= today ? undefined : g.dateInvalid,
    };
    setErrors(next);
    if (next.amount || next.name || next.email || next.date) return;
    const [y, m, d] = date.split('-').map(Number);
    const deliver_on = date === today ? clock.now() : new Date(y!, m! - 1, d!, 9).getTime();
    const recipient = name.trim();
    await run('buy', () => accountApi.buyGiftCard(customerId, { amount, recipient_name: recipient, recipient_email: email.trim(), message: message.trim(), deliver_on }), (card) => {
      const scheduled = card.state === 'scheduled';
      toast({ tone: 'success', title: scheduled ? g.boughtScheduled : g.bought, body: scheduled ? g.boughtScheduledBody(recipient, day(deliver_on)) : g.boughtBody(recipient) });
      emit({
        name: 'giftcard.issued',
        plain: { en: `Gift card for ${money(amount)} ${scheduled ? 'scheduled' : 'issued'}`, pl: `Karta na ${money(amount)} ${scheduled ? 'zaplanowana' : 'wydana'}` },
        source: 'shop',
        destination: 'swarog',
        path: ['shop', 'swarog'],
        payload: { code: card.code, amount, state: card.state, deliver_on },
        proposed: true,
      });
      setName('');
      setEmail('');
      setMessage('');
      setDate(today);
    });
  };

  return (
    <Panel title={g.buyTitle} action={<Gift aria-hidden="true" className="size-5 text-accent" />}>
      <p className="type-small text-muted">{g.buyLead}</p>
      <form noValidate onSubmit={submit} className="flex flex-col gap-5">
        <fieldset className="flex flex-col gap-3">
          <legend className="pb-2 type-small font-semibold">{g.amount}</legend>
          <div className="flex flex-wrap gap-2">
            {AMOUNTS.map((value) => (
              <Chip key={value} selected={preset === value} onClick={() => setPreset(value)}>
                {money(value)}
              </Chip>
            ))}
            <Chip selected={preset === 'custom'} onClick={() => setPreset('custom')}>
              {g.custom}
            </Chip>
          </div>
          {preset === 'custom' ? (
            <Input label={g.customLabel} hint={g.customHint} inputMode="decimal" value={custom} error={errors.amount} onChange={(e) => setCustom(e.target.value)} className="max-w-xs" />
          ) : errors.amount ? (
            <p className="type-small text-danger">{errors.amount}</p>
          ) : null}
        </fieldset>
        <div className="grid gap-5 md:grid-cols-2">
          <Input label={g.recipientName} autoComplete="off" value={name} error={errors.name} onChange={(e) => setName(e.target.value)} />
          <Input label={g.recipientEmail} type="email" inputMode="email" autoComplete="off" value={email} error={errors.email} onChange={(e) => setEmail(e.target.value)} />
        </div>
        <Textarea label={g.message} hint={g.messageHint(MESSAGE_MAX - message.length)} maxLength={MESSAGE_MAX} rows={3} value={message} onChange={(e) => setMessage(e.target.value)} />
        <Input label={g.deliverOn} hint={g.deliverHint} type="date" min={today} value={date} error={errors.date} onChange={(e) => setDate(e.target.value)} className="max-w-xs" />
        <div>
          <Button type="submit" size="lg" loading={busy === 'buy'} disabled={preset === 'custom' && custom !== '' && !amountOk}>
            {g.buy(money(amountOk ? amount : preset === 'custom' ? 0 : preset))}
          </Button>
        </div>
      </form>
    </Panel>
  );
}

export function GiftCards() {
  const g = useText(giftText);
  const id = useCustomerId();
  const state = useAsync(() => accountApi.giftCards(id), [id]);
  const current = useAccount((s) => s.records[id]?.giftCards);
  const view = live(state, current);

  return (
    <div className="flex flex-col gap-8">
      <PageHeader title={g.title} lead={g.lead} />
      <section aria-labelledby="gift-yours" className="flex flex-col gap-4">
        <h2 id="gift-yours" className="type-heading">
          {g.yours}
        </h2>
        <StateView state={view} reload={state.reload} skeleton={<TilesSkeleton count={3} label={g.loading} />}>
          {(cards) =>
            cards.length === 0 ? (
              <Empty title={g.emptyTitle} body={g.emptyBody} />
            ) : (
              <ul className="grid gap-8 md:grid-cols-2 xl:grid-cols-3">
                {cards.map((card) => (
                  <CardItem key={card.code} card={card} />
                ))}
              </ul>
            )
          }
        </StateView>
      </section>
      <div className="grid gap-6 lg:grid-cols-5">
        <div className="lg:col-span-3">
          <BuyCard customerId={id} />
        </div>
        <div className="lg:col-span-2">
          <CheckBalance />
        </div>
      </div>
    </div>
  );
}
