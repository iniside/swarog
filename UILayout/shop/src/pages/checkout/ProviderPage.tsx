import { useEffect, useId, useRef, useState } from 'react';
import type { FormEvent } from 'react';
import { Link, useNavigate, useParams } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { ProviderFrame } from '@kovan/ds/components/Checkout';
import { Radio, Segmented } from '@kovan/ds/components/Choice';
import { Badge } from '@kovan/ds/components/Feedback';
import { Input } from '@kovan/ds/components/Field';
import type { CheckoutSession, PaymentOutcome } from '../../api/contract/checkout';
import type { PaymentMethod } from '../../api/contract/orders';
import { checkoutTextC } from '../../features/checkout/textC';
import { useT, useText } from '../../i18n';
import { checkoutText } from '../../i18n/checkout';
import { checkoutQuote, submitPayment, useCheckoutById } from '../../state/checkout';
import { clock } from '../../state/clock';
import { applySettings, useSettings } from '../../state/settings';

const OUTCOMES: PaymentOutcome[] = ['succeed', 'slow', 'declined', 'mismatch'];
const BUSY_MS = 1200;

function useProviderText() {
  const base = useText(checkoutText).provider;
  const more = useText(checkoutTextC).provider;
  return { base, more };
}

function Guard({ title, body, to, action }: { title: string; body: string; to: string; action: string }) {
  return (
    <div className="flex flex-col gap-4">
      <h1 className="type-heading">{title}</h1>
      <p className="text-muted">{body}</p>
      <Link to={to} className={buttonClass({ variant: 'primary', size: 'md', block: true })}>
        {action}
      </Link>
    </div>
  );
}

export function ProviderPage() {
  const { checkoutId } = useParams();
  const session = useCheckoutById(checkoutId);
  const skin = useSettings((s) => s.skin);
  const mode = useSettings((s) => s.mode);
  const lang = useSettings((s) => s.lang);
  const { base, more } = useProviderText();

  useEffect(() => {
    applySettings(useSettings.getState());
  }, [skin, mode, lang]);

  return (
    <ProviderFrame brand={more.brand} notice={base.banner} footer={<FrameFooter />}>
      <ProviderBody session={session} checkoutId={checkoutId} />
    </ProviderFrame>
  );
}

function FrameFooter() {
  const { base, more } = useProviderText();
  return (
    <div className="flex flex-col gap-1">
      <span>{base.bannerBody}</span>
      <span>
        {base.secure} · {more.footer(base.domain)}
      </span>
    </div>
  );
}

function ProviderBody({ session, checkoutId }: { session?: CheckoutSession; checkoutId?: string }) {
  const { more } = useProviderText();
  const text = useText(checkoutText);
  if (!session || !checkoutId) return <Guard title={more.invalidTitle} body={more.invalidBody} to="/cart" action={more.toCart} />;
  if (session.status === 'paid') {
    const to = session.order_id ? `/checkout/confirmed/${session.order_id}` : '/account/orders';
    return <Guard title={more.paidTitle} body={more.paidBody} to={to} action={more.paidAction} />;
  }
  if (session.status === 'expired' || session.expires_at <= clock.now()) {
    return <Guard title={text.provider.expiredTitle} body={more.expiredBody} to="/checkout/expired" action={more.expiredAction} />;
  }
  return <PayForm session={session} checkoutId={checkoutId} />;
}

function PayForm({ session, checkoutId }: { session: CheckoutSession; checkoutId: string }) {
  const { money } = useT();
  const { base, more } = useProviderText();
  const navigate = useNavigate();
  const outcomeName = useId();
  const [method, setMethod] = useState<PaymentMethod>(session.method);
  const [outcome, setOutcome] = useState<PaymentOutcome>('succeed');
  const [card, setCard] = useState({ number: '4242 4242 4242 4242', expiry: '12/30', cvc: '123', holder: 'TEST CARD' });
  const [blik, setBlik] = useState('777 123');
  const [tried, setTried] = useState(false);
  const [busy, setBusy] = useState(false);
  const timer = useRef<number | undefined>(undefined);

  useEffect(() => () => window.clearTimeout(timer.current), []);

  const { amount_due, gift_card } = checkoutQuote(session);
  const total = amount_due - gift_card;
  const blikDigits = blik.replace(/\s/g, '');
  const blikError = tried && !/^\d{6}$/.test(blikDigits) ? base.blikBad : undefined;
  const cardError = (value: string) => (tried && value.trim() === '' ? more.cardRequired : undefined);
  const cardValid = Object.values(card).every((v) => v.trim() !== '');
  const valid = method === 'blik' ? /^\d{6}$/.test(blikDigits) : cardValid;

  function onSubmit(event: FormEvent) {
    event.preventDefault();
    setTried(true);
    if (!valid || busy) return;
    setBusy(true);
    timer.current = window.setTimeout(() => {
      const orderId = submitPayment(method, outcome, checkoutId);
      navigate(`/checkout/confirming/${orderId}`);
    }, BUSY_MS);
  }

  const setField = (key: keyof typeof card) => (value: string) => setCard((c) => ({ ...c, [key]: value }));

  return (
    <form noValidate onSubmit={onSubmit} className="flex flex-col gap-6" aria-busy={busy}>
      <div className="flex flex-col gap-1">
        <h1 className="type-small text-muted">{base.merchant}</h1>
        <p className="type-display-lg">
          <span className="sr-only">{more.amount}: </span>
          {money(total)}
        </p>
        <p className="type-mono text-muted">{base.orderRef(session.id)}</p>
      </div>

      <div className="flex flex-col gap-2">
        <Segmented
          label={base.method}
          value={method}
          onChange={(m) => {
            setMethod(m);
            setTried(false);
          }}
          options={[
            { value: 'card', label: more.card },
            { value: 'blik', label: more.blik },
          ]}
        />
      </div>

      {method === 'card' ? (
        <fieldset className="flex flex-col gap-4" disabled={busy}>
          <legend className="sr-only">{more.card}</legend>
          <div className="flex flex-wrap items-center justify-between gap-2">
            <Badge tone="warning">{more.testBadge}</Badge>
            <span className="type-caption text-muted">{more.testOnly}</span>
          </div>
          <Input label={base.cardNumber} hint={base.testCard} error={cardError(card.number)} inputMode="numeric" autoComplete="off" value={card.number} onChange={(e) => setField('number')(e.target.value)} />
          <div className="grid grid-cols-2 gap-4">
            <Input label={base.expiry} error={cardError(card.expiry)} autoComplete="off" value={card.expiry} onChange={(e) => setField('expiry')(e.target.value)} />
            <Input label={base.cvc} error={cardError(card.cvc)} inputMode="numeric" autoComplete="off" value={card.cvc} onChange={(e) => setField('cvc')(e.target.value)} />
          </div>
          <Input label={base.holder} error={cardError(card.holder)} autoComplete="off" value={card.holder} onChange={(e) => setField('holder')(e.target.value)} />
        </fieldset>
      ) : (
        <fieldset className="flex flex-col gap-4" disabled={busy}>
          <legend className="sr-only">{more.blik}</legend>
          <div className="flex flex-wrap items-center justify-between gap-2">
            <Badge tone="warning">{more.testBadge}</Badge>
            <span className="type-caption text-muted">{more.testOnly}</span>
          </div>
          <Input
            label={base.blikCode}
            hint={base.blikHint}
            error={blikError}
            inputMode="numeric"
            autoComplete="one-time-code"
            maxLength={7}
            value={blik}
            onChange={(e) => setBlik(e.target.value.replace(/[^\d\s]/g, ''))}
          />
        </fieldset>
      )}

      <fieldset className="flex flex-col gap-1 rounded-md border-hairline border-dashed border-line bg-raised p-4" disabled={busy}>
        <legend className="flex items-center gap-2 px-1">
          <span className="type-title">{base.outcome}</span>
          <Badge tone="info">{more.demoOnly}</Badge>
        </legend>
        <p className="type-caption text-muted">{more.outcomeHint}</p>
        {OUTCOMES.map((o) => (
          <Radio key={o} name={outcomeName} label={base.outcomes[o]} checked={outcome === o} onChange={() => setOutcome(o)} />
        ))}
      </fieldset>

      <div className="flex flex-col gap-3">
        <Button type="submit" size="lg" block loading={busy}>
          {busy ? base.processing : base.pay(money(total))}
        </Button>
        <p className="type-small text-muted" aria-live="polite">
          {more.pending}
        </p>
        <Link to="/checkout/payment" className={buttonClass({ variant: 'ghost', size: 'md', block: true })}>
          {base.cancel}
        </Link>
      </div>
    </form>
  );
}
