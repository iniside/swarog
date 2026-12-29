import { useState } from 'react';
import type { ReactNode } from 'react';
import { Link, useNavigate } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Checkbox } from '@kovan/ds/components/Choice';
import { PaymentMethodPicker } from '@kovan/ds/components/Commerce';
import { Banner } from '@kovan/ds/components/Feedback';
import { ImageSlot } from '@kovan/ds/components/Product';
import { Icon } from '@kovan/ds/icons';
import { cx } from '@kovan/ds/lib/cx';
import { findVariantSync } from '../../api/catalog';
import type { CheckoutSession } from '../../api/contract/checkout';
import type { Address, PaymentMethod } from '../../api/contract/orders';
import { StepFrame } from '../../features/checkout/StepFrame';
import { checkoutTextB } from '../../features/checkout/textB';
import { useGiftRows } from '../../features/checkout/useGiftRows';
import { useT, useText } from '../../i18n';
import { checkoutText } from '../../i18n/checkout';
import { cartMoreText } from '../../i18n/cartMore';
import { checkoutQuote, payWithGiftCard, reservableItems, setPaymentMethod } from '../../state/checkout';

const linkClass = 'focus-ring type-small inline-flex min-h-11 items-center rounded-sm underline decoration-line underline-offset-4 transition motion-strike hover:decoration-accent';

export function CheckoutPayment() {
  const x = useText(checkoutText);
  const xb = useText(checkoutTextB);
  return (
    <StepFrame step="payment" title={x.payment.heading} lead={xb.payment.lead}>
      {(s) => (!s.address || !s.delivery ? <Missing session={s} /> : <Review session={s} />)}
    </StepFrame>
  );
}

function Missing({ session }: { session: CheckoutSession }) {
  const x = useText(checkoutText);
  const xb = useText(checkoutTextB);
  const to = !session.delivery ? '/checkout/delivery' : '/checkout/address';
  return (
    <Banner tone="warning" title={x.payment.missing} action={<Link to={to} className={buttonClass({ variant: 'primary' })}>{x.payment.missingAction}</Link>}>
      <p>{!session.delivery ? xb.payment.missingDelivery : xb.payment.missingAddress}</p>
      <p>{x.payment.missingBody}</p>
    </Banner>
  );
}

function Section({ title, change, children }: { title: string; change?: string; children: ReactNode }) {
  const x = useText(checkoutText);
  return (
    <section aria-label={title} className="flex flex-col gap-2 border-t-hairline border-line pt-4">
      <div className="flex items-center justify-between gap-4">
        <h3 className="type-small font-semibold">{title}</h3>
        {change ? (
          <Link to={change} className={linkClass}>
            {x.payment.change}
            <span className="sr-only"> {title}</span>
          </Link>
        ) : null}
      </div>
      {children}
    </section>
  );
}

function AddressLines({ address }: { address: Address }) {
  return (
    <address className="type-small not-italic">
      <span className="block">{address.name}</span>
      {address.company ? <span className="block">{address.company}{address.vat_id ? `, NIP ${address.vat_id}` : ''}</span> : null}
      <span className="block">{address.line1}{address.line2 ? `, ${address.line2}` : ''}</span>
      <span className="block">{address.postcode} {address.city}</span>
      <span className="block text-muted">{address.phone}</span>
    </address>
  );
}

function Review({ session }: { session: CheckoutSession }) {
  const x = useText(checkoutText);
  const xb = useText(checkoutTextB);
  const { pick, money, unit, net, date } = useT();
  const navigate = useNavigate();
  const more = useText(cartMoreText);
  const giftRows = useGiftRows();
  const [method, setMethod] = useState<PaymentMethod>(session.method);
  const [terms, setTerms] = useState(false);
  const [termsError, setTermsError] = useState(false);

  const q = checkoutQuote(session);
  const left = q.amount_due - q.gift_card;
  const covered = q.gift_card > 0 && left === 0;
  const show = (minor: number) => money(session.b2b ? net(minor) : minor);
  const items = reservableItems(session);
  const delivery = session.delivery;
  const address = session.address;
  if (!delivery || !address) return null;

  const deliveryName = delivery.kind === 'courier' ? x.delivery.courier : delivery.kind === 'locker' ? x.delivery.locker : x.delivery.pickup;

  const rows: { label: string; value: string; tone?: 'discount' | 'muted' }[] = [{ label: xb.payment.lines, value: show(q.lines_total) }];
  for (const adj of q.adjustments) {
    if (adj.code === 'services') rows.push({ label: x.summary.services, value: show(adj.amount) });
    else if (adj.code === 'bundle') rows.push({ label: xb.payment.bundle, value: show(adj.amount), tone: 'discount' });
    else rows.push({ label: session.promo ? `${x.summary.promo} ${session.promo.toUpperCase()}` : x.summary.promo, value: show(adj.amount), tone: 'discount' });
  }
  rows.push({ label: x.summary.delivery, value: delivery.price === 0 ? x.summary.free : show(delivery.price), tone: delivery.price === 0 ? 'discount' : undefined });

  const pay = () => {
    if (!terms) {
      setTermsError(true);
      document.getElementById('checkout-terms')?.focus();
      return;
    }
    if (covered) {
      navigate(`/checkout/confirmed/${payWithGiftCard(session.id)}`);
      return;
    }
    setPaymentMethod(method, session.id);
    navigate(`/pay/${session.id}`);
  };

  return (
    <div className="flex flex-col gap-8">
      {session.outcome === 'declined' ? <Banner tone="warning" title={x.payment.retryTitle}>{x.payment.retryBody}</Banner> : null}

      {covered ? null : (
        <PaymentMethodPicker
          label={x.payment.method}
          value={method}
          onChange={(v) => setMethod(v === 'blik' ? 'blik' : 'card')}
          options={[
            { value: 'card', label: x.payment.card, hint: `${x.payment.cardHint} ${xb.payment.nextCard}`, icon: <Icon name="card" size="md" /> },
            { value: 'blik', label: x.payment.blik, hint: `${x.payment.blikHint} ${xb.payment.nextBlik}`, icon: <Icon name="phone" size="md" /> },
          ]}
        />
      )}

      <section aria-labelledby="review-heading" className="flex flex-col gap-4 rounded-skin border-skin border-line bg-surface p-4 md:p-6">
        <h2 id="review-heading" className="type-title">{x.payment.review}</h2>

        <Section title={xb.payment.lines} change="/cart">
          <ul className="flex flex-col gap-4">
            {items.map((item) => {
              const found = findVariantSync(item.product_id);
              if (!found) return null;
              const { family, variant } = found;
              const detail = family.axes
                .map((a) => a.options.find((o) => o.value === variant.options[a.id]))
                .filter((o) => o !== undefined)
                .map((o) => pick(o.label))
                .join(' · ');
              return (
                <li key={item.product_id} className="flex items-start gap-4">
                  <div className="w-16 shrink-0">
                    <ImageSlot shape={family.shape} alt="" />
                  </div>
                  <div className="flex min-w-0 flex-1 flex-col gap-0.5">
                    <span className="type-body font-semibold">{pick(family.name)}</span>
                    {detail ? <span className="type-small text-muted">{detail}</span> : null}
                    {item.engraving ? <span className="type-small text-muted">{xb.payment.engraving(item.engraving)}</span> : null}
                    {item.gift_wrap ? <span className="type-small text-muted">{xb.payment.wrap}</span> : null}
                    <span className="type-caption text-muted">{xb.payment.qty(item.quantity)}</span>
                  </div>
                  <span className="type-body tabular-nums">{show(unit(variant.price, item.quantity) * item.quantity)}</span>
                </li>
              );
            })}
          </ul>
        </Section>

        <Section title={x.payment.contact} change="/checkout">
          <p className="type-small">{session.email}</p>
        </Section>

        <Section title={x.payment.shipTo} change="/checkout/address">
          <AddressLines address={address} />
        </Section>

        {session.gift && session.recipient ? (
          <Section title={x.payment.giftFor} change="/checkout/address">
            <AddressLines address={session.recipient} />
            {session.gift_message ? <p className="type-small italic text-muted">“{session.gift_message}”</p> : null}
          </Section>
        ) : null}

        <Section title={x.payment.delivery} change="/checkout/delivery">
          <p className="type-small">
            {deliveryName}
            {delivery.locker_id ? ` · ${xb.payment.locker(delivery.locker_id)}` : ''}
          </p>
          <p className="type-small text-muted">{xb.payment.estimate(date(delivery.eta))}</p>
        </Section>

        <Section title={xb.payment.totals}>
          <dl className="type-small flex flex-col gap-2">
            {rows.map((row) => (
              <div key={row.label} className="flex justify-between gap-4">
                <dt className="text-muted">{row.label}</dt>
                <dd className={cx('tabular-nums', row.tone === 'discount' && 'text-success')}>{row.value}</dd>
              </div>
            ))}
            {session.b2b ? (
              <>
                <div className="flex justify-between gap-4 border-t-hairline border-line pt-2">
                  <dt className="font-semibold">{xb.payment.netTotal}</dt>
                  <dd className="tabular-nums font-semibold">{money(net(q.amount_due))}</dd>
                </div>
                <div className="flex justify-between gap-4">
                  <dt className="text-muted">{xb.payment.vat}</dt>
                  <dd className="tabular-nums">{money(q.amount_due - net(q.amount_due))}</dd>
                </div>
              </>
            ) : null}
            <div className="flex items-baseline justify-between gap-4 border-t-hairline border-line pt-2">
              <dt className="type-body font-semibold">{session.b2b ? xb.payment.gross : x.summary.total}</dt>
              <dd className="type-heading tabular-nums">{money(q.amount_due)}</dd>
            </div>
          </dl>
          <p className="type-caption text-muted">{session.b2b ? x.summary.net : x.summary.vat}</p>
          {q.gift_card > 0 ? (
            <dl className="type-small flex flex-col gap-2">
              {giftRows(q.amount_due, q.gift_card)!.map((row) => (
                <div key={row.label} className="flex justify-between gap-4">
                  <dt className="text-muted">{row.label}</dt>
                  <dd className="tabular-nums">{row.value}</dd>
                </div>
              ))}
            </dl>
          ) : null}
        </Section>
      </section>

      <section aria-label={xb.payment.payTitle} className="flex flex-col gap-4">
        <div className="flex flex-col gap-1">
          <Checkbox
            id="checkout-terms"
            label={x.payment.terms}
            hint={x.payment.termsHint}
            checked={terms}
            required
            aria-invalid={termsError && !terms ? true : undefined}
            aria-describedby={termsError && !terms ? 'checkout-terms-error' : undefined}
            onChange={(e) => {
              setTerms(e.target.checked);
              if (e.target.checked) setTermsError(false);
            }}
          />
          {termsError && !terms ? (
            <p id="checkout-terms-error" role="alert" className="type-small flex items-center gap-2 text-danger">
              <Icon name="alert" size="sm" />
              {x.payment.termsNeeded}
            </p>
          ) : null}
        </div>
        <Button size="lg" block onClick={pay} iconEnd={<Icon name="lock" size="sm" />}>
          {covered ? more.payByGiftCard : x.payment.pay(money(left))}
        </Button>
        <div className="flex flex-col gap-1">
          {covered ? null : <p className="type-small text-muted">{x.payment.payNote}</p>}
          <p className="type-caption text-muted">{xb.payment.demoNote}</p>
        </div>
        <Link to="/checkout/address" className={cx(buttonClass({ variant: 'ghost' }), 'self-start')}>
          {x.steps.address}
        </Link>
      </section>
    </div>
  );
}
