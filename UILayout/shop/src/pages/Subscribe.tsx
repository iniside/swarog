import { useState } from 'react';
import { Link, useNavigate, useParams, useSearchParams } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Banner } from '@kovan/ds/components/Feedback';
import { useToast } from '@kovan/ds/components/Overlay';
import { accountApi, accountRecord, useAccount } from '../api/account';
import { findVariantSync } from '../api/catalog';
import { SUBSCRIPTION_DISCOUNT, subscribable } from '../api/mock/seed/account';
import { useAction, useCustomerId } from '../features/account/shared';
import { FIELDS, SubscribeForm } from '../features/subscribe/SubscribeForm';
import { useT, useText } from '../i18n';
import { cardName, expiryOf, paymentMethodsText } from '../i18n/paymentMethods';
import { subscribingText } from '../i18n/subscribing';
import { subscriptionText } from '../i18n/subscriptions';
import { useSession } from '../state/session';
import { INTERVALS, SUBSCRIPTION_DELIVERY, reportSubscription, useVariantName } from './account/Subscriptions';

const consentText = {
  en: 'I agree that the shop orders this product for me in the rhythm I chose and charges the card I chose for each delivery. I am told of the day and the amount before each charge, and I can skip a delivery, pause or end the subscription in my account at any time.',
  pl: 'Zgadzam się, żeby sklep zamawiał dla mnie ten produkt w wybranym przeze mnie rytmie i za każdą dostawę obciążał wybraną przeze mnie kartę. O dniu i kwocie dowiem się przed każdą opłatą. W każdej chwili mogę na swoim koncie pominąć dostawę, wstrzymać subskrypcję albo ją zakończyć.',
};

/** Starting a subscription, `:id` a variant. `told` in the address shows what the shop may answer. */
export function Subscribe() {
  const { id: productId = '' } = useParams();
  const [query] = useSearchParams();
  const x = useText(subscribingText);
  const s = useText(subscriptionText);
  const p = useText(paymentMethodsText);
  const consent = useText(consentText);
  const { money } = useT();
  const toast = useToast();
  const navigate = useNavigate();
  const variantName = useVariantName();
  const { busy, run } = useAction();
  const customer = useSession((state) => state.customer);
  const customerId = useCustomerId();
  const record = useAccount((state) => state.records[customerId]) ?? accountRecord(customerId);
  const cards = record.savedCards.filter((card) => card.state !== 'expired');
  const [quantity, setQuantity] = useState(Number(query.get('quantity')) || 1);
  const [rhythm, setRhythm] = useState(Number(query.get('rhythm')) || INTERVALS[0]!);
  const [addressId, setAddress] = useState<string>();
  const [cardId, setCard] = useState<string>();
  const [agreed, setAgreed] = useState(false);
  const [errors, setErrors] = useState<Record<string, string>>({});
  const found = findVariantSync(productId);
  const told = query.get('told');
  const address = addressId ?? record.addresses.find((one) => one.is_default)?.id;
  const card = cardId ?? (cards.length === 1 ? cards[0]!.id : undefined);

  if (!found || !subscribable.some((one) => one.product_id === productId))
    return (
      <Banner title={x.notOffered} action={found && <Link to={`/product/${found.family.id}?variant=${productId}`} className={buttonClass({ variant: 'secondary' })}>{x.toProduct}</Link>}>
        {x.notOfferedBody}
      </Banner>
    );
  const list = found.variant.price;
  const unit = Math.round((list * (100 - SUBSCRIPTION_DISCOUNT)) / 100);
  const total = money(unit * quantity + SUBSCRIPTION_DELIVERY);
  const start = () => {
    const wrong = {
      ...(address === undefined && { [FIELDS.address]: x.pick.address }),
      ...(card === undefined && { [FIELDS.card]: x.pick.card }),
      ...(!agreed && { [FIELDS.agree]: p.agreeFirst }),
    };
    setErrors(wrong);
    if (Object.keys(wrong).length > 0) return;
    void run('start', () => accountApi.startSubscription(customerId, { product_id: productId, interval_months: rhythm, quantity }), (sub) => {
      reportSubscription('subscription.started', { en: 'A recurring order was created in the ERP', pl: 'W ERP utworzono zamówienie cykliczne' }, { subscription_id: sub.id, product_id: sub.product_id, interval_months: sub.interval_months, unit_price: sub.unit_price });
      toast({ tone: 'success', title: x.started, body: x.startedBody });
      navigate('/account/subscriptions');
    });
  };
  return (
    <div className="flex flex-col gap-6">
      <h1 className="type-headline">{x.title}</h1>
      <h2 className="type-title">{variantName(found.family, found.variant)}</h2>
      {!customer ? (
        <section className="flex max-w-prose flex-col items-start gap-4">
          <h2 className="type-title">{x.signInTitle}</h2>
          <p>{x.signInBody}</p>
          <div className="flex flex-wrap gap-3">
            <Link to="/signin" state={{ from: `/subscribe/${productId}` }} className={buttonClass({ variant: 'primary', size: 'lg' })}>
              {x.signIn}
            </Link>
            <Link to="/register" state={{ from: `/subscribe/${productId}` }} className={buttonClass({ variant: 'secondary', size: 'lg' })}>
              {x.register}
            </Link>
          </div>
        </section>
      ) : (
        <>
          {told === 'price_changed' && <Banner tone="danger" title={x.failed}>{x.refused.price_changed}</Banner>}
          {told === 'unsure' && <Banner tone="warning" title={x.unsure}>{x.unsureBody}</Banner>}
          <SubscribeForm
            quantity={quantity}
            onQuantity={setQuantity}
            rhythm={rhythm}
            rhythms={INTERVALS}
            onRhythm={setRhythm}
            delivery={{ value: 'courier', options: [{ value: 'courier', label: s.delivery }], onPick: () => undefined }}
            address={{
              value: address,
              options: record.addresses.map((one) => ({ value: one.id, label: one.label, hint: [one.address.name, one.address.line1, `${one.address.postcode} ${one.address.city}`].join(', ') })),
              onPick: setAddress,
              below: (
                <>
                  {record.addresses.length === 0 && <p>{x.noAddress}</p>}
                  <Link to="/account/addresses" className={buttonClass({ variant: 'secondary', size: 'sm', className: 'self-start' })}>
                    {x.addAddress}
                  </Link>
                </>
              ),
            }}
            card={{
              value: card,
              options: cards.map((one) => ({ value: one.id, label: cardName(p, { brand: one.brand, lastFour: one.last_four }), hint: p.expires(expiryOf({ month: one.expiry_month, year: one.expiry_year })) })),
              onPick: setCard,
              below: (
                <>
                  {cards.length === 0 && <p>{x.noCard}</p>}
                  <Button variant="secondary" size="sm" className="self-start" onClick={() => void run('card', () => accountApi.saveCard(customerId), (one) => setCard(one.id))}>
                    {x.addCard}
                  </Button>
                </>
              ),
            }}
            price={{ discount: SUBSCRIPTION_DISCOUNT, unit: money(unit), list: money(list), products: money(unit * quantity), delivery: money(SUBSCRIPTION_DELIVERY), total }}
            consent={consent}
            agreed={agreed}
            onAgree={setAgreed}
            total={total}
            errors={errors}
            busy={busy === 'start'}
            frozen={told === 'unsure'}
            onSubmit={(event) => {
              event.preventDefault();
              start();
            }}
          />
        </>
      )}
    </div>
  );
}
