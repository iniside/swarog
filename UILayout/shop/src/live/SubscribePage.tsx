import { useEffect, useRef, useState } from 'react';
import type { ReactNode } from 'react';
import { Link, useNavigate, useParams, useSearchParams } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { ImageSlot } from '@kovan/ds/components/Product';
import { FIELDS, SubscribeForm } from '../features/subscribe/SubscribeForm';
import type { PickOne } from '../features/subscribe/SubscribeForm';
import { useI18n, useText } from '../i18n/core';
import { cardName, expiryOf, paymentMethodsText } from '../i18n/paymentMethods';
import { refusedText, subscribingText } from '../i18n/subscribing';
import { subscriptionText } from '../i18n/subscriptions';
import { useAsync } from '../lib/useAsync';
import { AddMethodDialog } from './account/AddMethodDialog';
import { AddressDialog } from './account/AddressDialog';
import { addressLines, listAddresses, MAX_ADDRESSES } from './account/addresses';
import { Refused } from './account/api';
import { useSaveForm } from './account/Form';
import { SavingNote } from './account/PaymentMethodsPage';
import { answerLost, useAccount } from './account/session';
import { useMe } from './account/useMe';
import { Known, StepHeading } from './checkout/Frame';
import { checkoutText } from './checkout/text';
import { isLocker, listDeliveryMethods, offeredIn } from './delivery';
import { localized } from './family';
import { loadPaymentMethods, usePaymentMethods } from './paymentMethods';
import { useSavingReturn } from './savingReturn';
import { openStart, readOffers, readStartConsent, startPrice, startSubscription, subscribePage } from './subscribing';
import type { Choice, Offer, Start } from './subscribing';
import { loadSubscriptions, MAX_QUANTITY, SUBSCRIPTIONS_PAGE, useSubscriptions, wantSubscriptions } from './subscriptions';
import { detailOf, nameOf, useNames } from './useNames';

/** What was chosen, in the address of the page. */
function useChoice(productId: string) {
  const [query, setQuery] = useSearchParams();
  const number = (name: string) => (/^\d{1,3}$/.test(query.get(name) ?? '') ? Number(query.get(name)) : undefined);
  const text = (name: string) => query.get(name) || undefined;
  const choice: Choice = { rhythm: number('rhythm'), quantity: number('quantity'), delivery: text('delivery'), address: text('address'), card: text('card') };
  const choose = (part: Choice) =>
    setQuery(
        (now) => {
          const next = new URLSearchParams(now);
          for (const [name, value] of Object.entries(part)) next.set(name, String(value));
          return next;
        },
        { replace: true },
      );
  return { choice, choose, here: subscribePage(productId, choice) };
}

/** Starting a subscription of one product, `:id`. */
export function SubscribePage() {
  const { id = '' } = useParams();
  const { status, userId } = useAccount();
  return (
    <Known>
      <Subscribe key={`${userId} ${id}`} productId={id} userId={status === 'signedIn' ? userId : undefined} accounts={status !== 'off'} />
    </Known>
  );
}

function Subscribe({ productId, userId, accounts }: { productId: string; userId?: string; accounts: boolean }) {
  const x = useText(subscribingText);
  const { lang } = useI18n();
  const offer = useAsync(async () => (await readOffers([productId])).find((one) => one.productId === productId), [productId]);
  const me = useMe(userId, userId !== undefined);
  const names = useNames([productId]);
  const { here } = useChoice(productId);
  const [open, setOpen] = useState(() => (userId === undefined ? undefined : openStart(userId, productId)));
  // A start nobody answered is settled here even when the offer is gone since.
  const [settling] = useState(open !== undefined);
  const product = names.named[productId];
  // While the offer is read again the form stays as it is.
  const last = useRef<Offer>(undefined);
  if (offer.status !== 'loading') last.current = offer.status === 'ready' ? offer.data : undefined;
  const known = last.current;
  const title = [nameOf(product, lang), detailOf(product, lang)].filter(Boolean).join(', ');
  const toProduct = (
    <Link to={`/product/${encodeURIComponent(productId)}`} className={buttonClass({ variant: 'secondary' })}>
      {x.toProduct}
    </Link>
  );
  const guest = me.status === 'ready' && me.data.guest;
  let body: ReactNode;
  if ((offer.status === 'loading' && !known && !settling) || (userId !== undefined && me.status === 'loading')) body = <Skeleton className="h-64 w-full" label={x.loading} />;
  else if (offer.status === 'error' && !open) body = <Banner tone="danger" title={x.offerFailed} action={<Button variant="secondary" onClick={offer.reload}>{x.retry}</Button>}>{x.downBody}</Banner>;
  else if (!settling && (!accounts || !known || (product && !product.variant))) body = <Banner title={x.notOffered} action={toProduct}>{x.notOfferedBody}</Banner>;
  else if (userId === undefined || guest) body = <SignInFirst guest={guest} from={here} />;
  else body = <Member productId={productId} offer={known} currency={open ? undefined : product?.variant?.currency} unnamed={names.failed ? names.retry : undefined} userId={userId} start={open} onStart={setOpen} reloadOffer={offer.reload} />;
  return (
    <div className="flex flex-col gap-6">
      <StepHeading title={x.title} />
      {title && (
        <div className="flex items-center gap-4">
          <ImageSlot shape="neutral" image={product?.card?.image?.path} alt="" className="w-20 shrink-0" />
          <h2 className="min-w-0 break-words type-title">{title}</h2>
        </div>
      )}
      {body}
    </div>
  );
}

function SignInFirst({ guest, from }: { guest: boolean; from: string }) {
  const x = useText(subscribingText);
  const { guestsCannotRegister } = useAccount();
  return (
    <section className="flex max-w-prose flex-col items-start gap-4">
      <h2 className="type-title">{x.signInTitle}</h2>
      <p>{guest ? x.guestBody : x.signInBody}</p>
      <div className="flex flex-wrap gap-3">
        <Link to="/signin" state={{ from }} className={buttonClass({ variant: 'primary', size: 'lg' })}>
          {x.signIn}
        </Link>
        {!(guest && guestsCannotRegister) && (
          <Link to="/register" state={{ from }} className={buttonClass({ variant: 'secondary', size: 'lg' })}>
            {x.register}
          </Link>
        )}
      </div>
    </section>
  );
}

/** `unnamed` reads the product again, whose `currency` could not be read. `start` is the open one. */
function Member({ productId, offer, currency, unnamed, userId, start, onStart, reloadOffer }: { productId: string; offer?: Offer; currency?: string; unnamed?: () => void; userId: string; start?: Start; onStart: (start?: Start) => void; reloadOffer: () => void }) {
  const x = useText(subscribingText);
  const s = useText(subscriptionText);
  const p = useText(paymentMethodsText);
  const c = useText(checkoutText);
  const { lang, moneyIn } = useI18n();
  const navigate = useNavigate();
  const { choice, choose } = useChoice(productId);
  const open = start?.wish;
  const methods = useAsync(listDeliveryMethods, []);
  const addresses = useAsync(() => listAddresses(userId), [userId]);
  const saved = usePaymentMethods();
  const { news, again } = useSavingReturn(userId);
  const consent = useAsync(() => readStartConsent(lang), [lang]);
  const { items: mine } = useSubscriptions();
  /** The text that was agreed to: another language or version is asked about anew. */
  const [agreed, setAgreed] = useState<string>();
  const [adding, setAdding] = useState<'card' | 'address'>();
  /** The addresses there were before one was added here: the new one is the one meant. */
  const [before, setBefore] = useState<string[]>();
  const [refused, setRefused] = useState<{ status: number; reason: string }>();
  const mounted = useRef(true);
  const started = useRef(false);

  useEffect(() => {
    mounted.current = true;
    void loadPaymentMethods();
    wantSubscriptions();
    return () => {
      mounted.current = false;
    };
  }, []);
  const savedNow = news?.kind === 'saved' ? news.method?.id : undefined;
  useEffect(() => {
    if (savedNow) choose({ card: savedNow });
  }, [savedNow]);

  const offered = methods.status === 'ready' ? offeredIn(methods.data, open?.currency ?? currency).offered.filter((one) => !isLocker(one)) : [];
  const book = addresses.status === 'ready' ? addresses.data : [];
  const cards = (saved.methods ?? []).filter(({ expired }) => !expired);
  const added = before && book.find((one) => !before.includes(one.id));
  /** What was picked while it is still there; one of its kind needs no picking. */
  const kept = <T,>(all: T[], idOf: (one: T) => string, wanted?: string, usual?: T) => {
    const one = all.find((each) => idOf(each) === wanted) ?? usual ?? (all.length === 1 ? all[0] : undefined);
    return one && idOf(one);
  };
  const quantity = open?.quantity ?? (choice.quantity !== undefined && choice.quantity >= 1 && choice.quantity <= MAX_QUANTITY ? choice.quantity : 1);
  const rhythms = open ? [open.rhythm_months] : (offer?.rhythms ?? []);
  const rhythm = rhythms.find((months) => months === choice.rhythm) ?? rhythms[0]!;
  const delivery = open?.delivery_method ?? kept(offered, (one) => one.key, choice.delivery);
  const address = open?.address_id ?? added?.id ?? kept(book, (one) => one.id, choice.address, book.find((one) => one.is_default));
  const card = open?.method_id ?? kept(cards, (one) => one.id, choice.card);

  const asked = `${quantity} ${delivery}`;
  const price = useAsync(async () => (delivery === undefined || open ? undefined : { ...(await startPrice(productId, quantity, delivery, userId)), asked }), [productId, asked, open]);
  /** Never the price of what was chosen a moment ago. */
  const shown = price.status === 'ready' && price.data?.asked === asked ? price.data : undefined;
  const text = consent.status === 'ready' ? consent.data : undefined;
  const consentId = text && `${lang} ${text.version}`;
  const agrees = consentId !== undefined && agreed === consentId;

  const form = useSaveForm({
    check: () =>
      open
        ? {}
        : {
            ...(delivery === undefined && { [FIELDS.delivery]: x.pick.delivery }),
            ...(address === undefined && { [FIELDS.address]: x.pick.address }),
            ...(card === undefined && { [FIELDS.card]: x.pick.card }),
            ...(!agrees && { [FIELDS.agree]: p.agreeFirst }),
          },
    save: async () => {
      setRefused(undefined);
      const wish = open ?? {
        product_id: productId,
        quantity,
        rhythm_months: rhythm,
        delivery_method: delivery!,
        address_id: address!,
        method_id: card!,
        shown_total: shown!.total,
        currency: shown!.currency,
        consent_version: text!.version,
        language: lang,
      };
      started.current = await (start?.answer ?? startSubscription(wish, userId, start));
    },
    saved: () => {
      if (mounted.current) void navigate(SUBSCRIPTIONS_PAGE, { replace: true, state: { started: started.current } });
    },
    refused: (status, reason) => {
      setRefused({ status, reason });
      onStart(openStart(userId, productId));
      // Whether it runs after all may be on the list.
      if (answerLost(status) || status === 503) void loadSubscriptions();
      const word = reason.split(':')[0]!;
      if (word === 'consent_changed') {
        setAgreed(undefined);
        consent.reload();
      }
      if (word === 'price_changed' || word === 'total_too_small') price.reload();
      if (word === 'not_offered' || word === 'not_open' || word === 'no_payment_provider') reloadOffer();
      if (word === 'no_delivery') methods.reload();
      if (word === 'no_address') addresses.reload();
      if (word === 'method_unusable') void loadPaymentMethods();
    },
  });

  // Sent before this page was opened: it waits for the same answer.
  useEffect(() => {
    if (start?.answer) void form.submit();
  }, []);

  const unread = (reload: () => void) => <Banner tone="danger" title={s.readFailed} action={<Button variant="secondary" onClick={reload}>{x.retry}</Button>} />;
  const loading = <Skeleton className="h-24 w-full" label={x.loading} />;
  const adder = (what: 'card' | 'address', label: string) => !open && (
    <Button variant="secondary" size="sm" className="self-start" onClick={() => setAdding(what)}>
      {label}
    </Button>
  );
  const picks: Record<'delivery' | 'address' | 'card', PickOne> = {
    delivery: {
      value: delivery,
      options: offered.map((one) => ({ value: one.key, label: localized(one.names, lang, one.key), hint: c.days(one.estimatedDays) })),
      onPick: (value) => choose({ delivery: value }),
      below: open ? undefined : methods.status === 'error' ? unread(methods.reload) : unnamed ? unread(unnamed) : methods.status === 'loading' || currency === undefined ? loading : offered.length === 0 && <p>{x.noDelivery}</p>,
    },
    address: {
      value: address,
      options: book.map(({ id, label, address: at }) => ({ value: id, label: label || at.recipient, hint: addressLines(at).join(', ') })),
      onPick: (value) => {
        setBefore(undefined);
        choose({ address: value });
      },
      below:
        addresses.status === 'loading' ? loading : addresses.status === 'error' ? unread(addresses.reload) : (
          <>
            {book.length === 0 && <p>{x.noAddress}</p>}
            {book.length < MAX_ADDRESSES && adder('address', x.addAddress)}
          </>
        ),
    },
    card: {
      value: card,
      options: cards.map((one) => ({ value: one.id, label: cardName(p, one), hint: p.expires(expiryOf(one)) })),
      onPick: (value) => choose({ card: value }),
      below: !saved.methods ? (saved.loading ? loading : unread(() => void loadPaymentMethods())) : (
        <>
          {cards.length === 0 && <p>{x.noCard}</p>}
          {saved.armed && adder('card', x.addCard)}
        </>
      ),
    },
  };

  const money = (minor: number, unit = shown?.currency ?? '') => moneyIn(minor, unit);
  const why = refused && refusedText(x, s, refused.status, refused.reason);
  const word = refused?.reason.split(':')[0];
  const priceError = price.status === 'error' && price.error instanceof Refused ? refusedText(x, s, price.error.status, price.error.reason) : undefined;
  return (
    <>
      {news && <SavingNote news={news} again={again} />}
      {mine?.some((one) => one.productId === productId && one.state !== 'ended') && (
        <Banner title={x.already} action={<Link to={SUBSCRIPTIONS_PAGE} className={buttonClass({ variant: 'secondary', size: 'sm' })}>{x.toMine}</Link>}>
          {x.alreadyBody}
        </Banner>
      )}
      {((open && !start?.answer) || refused) && (
        <div ref={form.alert} tabIndex={-1} className="focus-ring rounded-skin">
          {open ? (
            <Banner tone="warning" title={x.unsure} action={<Link to={SUBSCRIPTIONS_PAGE} className={buttonClass({ variant: 'secondary', size: 'sm' })}>{x.toMine}</Link>}>
              {why} {x.unsureBody}
            </Banner>
          ) : (
            <Banner tone="danger" title={x.failed} action={word === 'email_not_verified' && <Link to="/account/profile" className={buttonClass({ variant: 'secondary', size: 'sm' })}>{s.toProfile}</Link>}>
              {why ?? x.downBody}
            </Banner>
          )}
        </div>
      )}
      {open || offer ? (
        <SubscribeForm
          quantity={quantity}
          onQuantity={(value) => choose({ quantity: value })}
          rhythm={rhythm}
          rhythms={rhythms}
          onRhythm={(value) => choose({ rhythm: value })}
          {...picks}
          price={shown && { discount: shown.discount, unit: money(shown.unitPrice), list: money(shown.listPrice), products: money(shown.products), delivery: shown.delivery === 0 ? x.free : money(shown.delivery), total: money(shown.total) }}
          noPrice={
            !open && (
              <div className="flex flex-col items-start gap-2 rounded-skin border-skin border-line bg-surface p-4">
                <p>{delivery === undefined ? x.priceNeeds : price.status === 'error' ? (priceError ?? x.priceFailed) : x.counting}</p>
                {delivery !== undefined && price.status === 'error' && (
                  <Button variant="secondary" size="sm" onClick={price.reload}>
                    {x.retry}
                  </Button>
                )}
              </div>
            )
          }
          consent={text?.text}
          noConsent={consent.status === 'error' ? <Banner tone="danger" title={p.consentFailed} action={<Button variant="secondary" onClick={consent.reload}>{x.retry}</Button>} /> : loading}
          agreed={agrees}
          onAgree={(yes) => setAgreed(yes ? consentId : undefined)}
          total={open ? money(open.shown_total, open.currency) : shown && money(shown.total)}
          errors={form.errors}
          busy={form.busy}
          frozen={open !== undefined}
          onSubmit={(event) => void form.submit(event)}
        />
      ) : (
        <Banner title={x.notOffered}>{x.notOfferedBody}</Banner>
      )}
      {adding === 'card' && <AddMethodDialog userId={userId} back={subscribePage(productId, { rhythm, quantity, delivery, address, card })} onClose={() => setAdding(undefined)} />}
      {adding === 'address' && (
        <AddressDialog
          known={book.map(({ id }) => id)}
          first={book.length === 0}
          onClose={() => setAdding(undefined)}
          onRefused={(status) => {
            if (status === 409 || answerLost(status)) addresses.reload();
          }}
          onSaved={() => {
            setBefore(book.map(({ id }) => id));
            setAdding(undefined);
            addresses.reload();
          }}
        />
      )}
    </>
  );
}
