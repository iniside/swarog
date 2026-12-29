import { useState } from 'react';
import type { FormEvent } from 'react';
import { Link, useNavigate } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { OrderSummary } from '@kovan/ds/components/Commerce';
import { Banner } from '@kovan/ds/components/Feedback';
import { Input } from '@kovan/ds/components/Field';
import { Icon } from '@kovan/ds/icons';
import { findVariantSync } from '../../api/catalog';
import type { CheckoutSession } from '../../api/contract/checkout';
import { Empty } from '../../app/StateView';
import { checkoutTextA } from '../../features/checkout/textA';
import { isEmail } from '../../features/checkout/validation';
import { useT, useText } from '../../i18n';
import { checkoutText } from '../../i18n/checkout';
import { useCart } from '../../state/cart';
import { startCheckout, useCurrentCheckout } from '../../state/checkout';
import { clock } from '../../state/clock';
import { useSession } from '../../state/session';
import { useSummaryRows } from '../Cart';

const panel = 'flex flex-col gap-4 rounded-skin border-skin border-line bg-surface p-4 md:p-6';
const textLink = 'focus-ring inline-flex min-h-11 items-center rounded-sm underline decoration-line underline-offset-4 transition motion-strike hover:decoration-accent';

type Problem = { kind: 'failed' } | { kind: 'partial'; session: CheckoutSession };

export function CheckoutStart() {
  const x = useText(checkoutText);
  const a = useText(checkoutTextA);
  const { pick } = useT();
  const navigate = useNavigate();
  const items = useCart((s) => s.items);
  const customer = useSession((s) => s.customer);
  const guestEmail = useSession((s) => s.guestEmail);
  const current = useCurrentCheckout();
  const open = !!current && current.status === 'open' && current.expires_at > clock.now();

  const [email, setEmail] = useState(guestEmail ?? '');
  const [emailError, setEmailError] = useState<string>();
  const [busy, setBusy] = useState<'member' | 'guest' | 'demo'>();
  const [problem, setProblem] = useState<Problem>();

  const checkEmail = (value: string) => (value.trim() === '' ? x.start.emailEmpty : isEmail(value) ? undefined : x.start.emailBad);

  const reserve = async (who: 'member' | 'guest' | 'demo') => {
    setBusy(who);
    setProblem(undefined);
    try {
      const session = await startCheckout();
      if (session.unavailable.length > 0) setProblem({ kind: 'partial', session });
      else navigate('/checkout/delivery');
    } catch {
      setProblem({ kind: 'failed' });
    } finally {
      setBusy(undefined);
    }
  };

  const onGuest = (event: FormEvent) => {
    event.preventDefault();
    const error = checkEmail(email);
    setEmailError(error);
    if (error) {
      document.getElementById('guest-email')?.focus();
      return;
    }
    useSession.getState().continueAsGuest(email.trim());
    void reserve('guest');
  };

  const onDemo = () => {
    useSession.getState().signIn();
    void reserve('demo');
  };

  const openBanner = open ? (
    <Banner tone="info" title={a.openTitle} action={<Link to="/checkout/delivery" className={buttonClass({ variant: 'primary' })}>{a.openGo}</Link>}>
      {a.openBody}
    </Banner>
  ) : null;

  if (items.length === 0) {
    return (
      <div className="mx-auto flex w-full max-w-6xl flex-col gap-8 px-4 py-8 md:px-6 md:py-12">
        <h1 className="type-display-lg">{x.title}</h1>
        {openBanner}
        <Empty title={x.start.emptyTitle} body={x.start.emptyBody} action={<Link to="/products" className={buttonClass({ variant: 'primary' })}>{x.start.shop}</Link>} />
      </div>
    );
  }

  const disabled = busy !== undefined;

  return (
    <div className="mx-auto flex w-full max-w-6xl flex-col gap-8 px-4 py-8 md:px-6 md:py-12">
      <Link to="/cart" className={`${textLink} type-small self-start gap-2 text-muted`}>
        <Icon name="undo" size="sm" />
        {a.backToCart}
      </Link>
      <div className="grid gap-8 lg:grid-cols-12 lg:gap-12">
        <div className="flex min-w-0 flex-col gap-6 lg:col-span-7">
          <header className="flex flex-col gap-2">
            <p className="type-caption text-muted">{x.stepOf(1, 4)}</p>
            <h1 className="type-display-lg">{x.start.heading}</h1>
            <p className="type-body-lg max-w-prose text-muted">{x.start.reserveNote}</p>
          </header>
          {openBanner}
          {ProblemBanner({ problem, onRetry: () => void reserve(customer ? 'member' : 'guest'), onContinue: () => navigate('/checkout/delivery'), disabled })}
          {customer ? (
            <section aria-labelledby="start-member" className={panel}>
              <p className="type-caption text-muted">{a.signedIn}</p>
              <h2 id="start-member" className="type-heading">{x.start.signedAs(customer.name.split(' ')[0])}</h2>
              <p className="type-body text-muted">{x.start.signedBody(customer.email)}</p>
              <div className="flex flex-col gap-3 sm:flex-row sm:items-center">
                <Button size="lg" loading={busy === 'member'} disabled={disabled} onClick={() => void reserve('member')}>
                  {x.start.signedAs(customer.name.split(' ')[0])}
                </Button>
                <Button variant="ghost" disabled={disabled} onClick={() => useSession.getState().signOut()}>
                  {x.start.notYou}
                </Button>
              </div>
            </section>
          ) : (
            <div className="grid gap-4 md:grid-cols-2">
              <section aria-labelledby="start-signin" className={panel}>
                <h2 id="start-signin" className="type-title">{x.start.signIn}</h2>
                <p className="type-body text-muted">{x.start.signInBody}</p>
                <Button size="lg" block loading={busy === 'demo'} disabled={disabled} onClick={onDemo}>
                  {x.start.signInDemo}
                </Button>
                <div className="mt-auto flex flex-wrap gap-x-4">
                  <Link to="/signin" className={`${textLink} type-small`}>{a.passwordSignIn}</Link>
                  <Link to="/register" className={`${textLink} type-small`}>{a.register}</Link>
                </div>
              </section>
              <form noValidate onSubmit={onGuest} aria-labelledby="start-guest" className={panel}>
                <h2 id="start-guest" className="type-title">{x.start.guest}</h2>
                <p className="type-body text-muted">{a.guestBody}</p>
                <Input
                  id="guest-email"
                  type="email"
                  autoComplete="email"
                  label={x.start.email}
                  hint={x.start.emailHint}
                  error={emailError}
                  value={email}
                  aria-required
                  onChange={(e) => {
                    setEmail(e.target.value);
                    if (emailError) setEmailError(checkEmail(e.target.value));
                  }}
                  onBlur={() => setEmailError(email.trim() === '' ? undefined : checkEmail(email))}
                />
                <Button type="submit" size="lg" variant="secondary" block loading={busy === 'guest'} disabled={disabled} className="mt-auto">
                  {x.start.guestGo}
                </Button>
              </form>
            </div>
          )}
        </div>
        <aside aria-label={a.cartTitle} className="lg:col-span-5">
          <div className="lg:sticky lg:top-24">
            <CartPreview pick={pick} />
          </div>
        </aside>
      </div>
    </div>
  );

  function ProblemBanner({ problem, onRetry, onContinue, disabled }: { problem?: Problem; onRetry: () => void; onContinue: () => void; disabled: boolean }) {
    if (!problem) return null;
    if (problem.kind === 'failed') {
      return (
        <Banner tone="danger" title={x.start.error} action={<Button variant="secondary" size="sm" disabled={disabled} onClick={onRetry}>{a.retry}</Button>}>
          {x.start.errorBody}
        </Banner>
      );
    }
    const missing = problem.session.unavailable;
    const none = missing.length >= problem.session.items.length;
    return (
      <Banner
        tone="warning"
        title={x.start.unavailableTitle}
        action={
          none ? (
            <Link to="/cart" className={buttonClass({ variant: 'secondary', size: 'sm' })}>{a.editCart}</Link>
          ) : (
            <Button size="sm" onClick={onContinue}>{a.continueRest}</Button>
          )
        }
      >
        <p>{none ? a.noneReserved : x.start.unavailableBody}</p>
        <ul className="mt-2 list-disc pl-5">
          {missing.map((id) => {
            const found = findVariantSync(id);
            return <li key={id}>{found ? pick(found.family.name) : id}</li>;
          })}
        </ul>
      </Banner>
    );
  }
}

function CartPreview({ pick }: { pick: ReturnType<typeof useT>['pick'] }) {
  const x = useText(checkoutText);
  const items = useCart((s) => s.items);
  const promo = useCart((s) => s.promo);
  const giftCard = useCart((s) => s.giftCard);
  const gift = useCart((s) => s.gift);
  const summary = useSummaryRows(items, promo, undefined, giftCard);
  const count = items.reduce((s, i) => s + i.quantity, 0);
  return (
    <OrderSummary
      title={x.summary.title}
      rows={summary.rows}
      totalLabel={x.summary.total}
      total={summary.total}
      totalNote={summary.note}
      after={summary.after}
      gift={gift}
      giftNote={x.summary.hidden}
      footer={
        <div className="flex flex-col gap-2">
          <p className="type-small text-muted">{x.summary.items(count)}</p>
          <ul className="flex flex-col gap-2">
            {items.map((item) => {
              const found = findVariantSync(item.product_id);
              return (
                <li key={item.product_id} className="type-small flex justify-between gap-3">
                  <span className="min-w-0 truncate">{found ? pick(found.family.name) : item.product_id}</span>
                  <span className="tabular-nums text-muted">× {item.quantity}</span>
                </li>
              );
            })}
          </ul>
        </div>
      }
    />
  );
}
