import { useState } from 'react';
import { Link, useNavigate } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Banner } from '@kovan/ds/components/Feedback';
import { Illustration } from '@kovan/ds/components/Illustration';
import { ImageSlot, StockIndicator } from '@kovan/ds/components/Product';
import { availableStock } from '../../api/checkout';
import { findVariantSync } from '../../api/catalog';
import { Empty } from '../../app/StateView';
import { variantDetail } from '../../features/browse/CartParts';
import { checkoutTextC } from '../../features/checkout/textC';
import { useT, useText } from '../../i18n';
import { checkoutText } from '../../i18n/checkout';
import { useCart } from '../../state/cart';
import type { CartItem } from '../../state/cart';
import { startCheckout } from '../../state/checkout';

type Outcome = { kind: 'idle' } | { kind: 'partial'; names: string[] } | { kind: 'failed' };

function useLineName() {
  const { pick } = useT();
  return (product_id: string) => {
    const found = findVariantSync(product_id);
    return found ? pick(found.family.name) : product_id;
  };
}

function Line({ item }: { item: CartItem }) {
  const { pick } = useT();
  const text = useText(checkoutText).expired;
  const more = useText(checkoutTextC).expired;
  const found = findVariantSync(item.product_id);
  const stock = availableStock(item.product_id);
  const name = found ? pick(found.family.name) : item.product_id;
  const detail = found ? variantDetail(found.family, found.variant, pick) : '';
  const status =
    stock <= 0
      ? { tone: 'danger' as const, label: text.notAvailable }
      : stock < item.quantity
        ? { tone: 'warning' as const, label: more.onlyLeft(stock) }
        : { tone: 'success' as const, label: more.available };
  return (
    <li className="flex items-center gap-4 border-b-hairline border-line py-4 last:border-b-0">
      {found ? <ImageSlot shape={found.family.shape} alt={name} className="w-16 shrink-0 md:w-20" /> : null}
      <div className="flex min-w-0 flex-1 flex-col gap-1">
        <p className="type-title">{name}</p>
        {detail ? <p className="type-small text-muted">{detail}</p> : null}
        <p className="type-small text-muted">{more.quantity(item.quantity)}</p>
      </div>
      <StockIndicator tone={status.tone} label={status.label} className="shrink-0" />
    </li>
  );
}

export function Expired() {
  const text = useText(checkoutText).expired;
  const more = useText(checkoutTextC).expired;
  const items = useCart((s) => s.items);
  const navigate = useNavigate();
  const lineName = useLineName();
  const [busy, setBusy] = useState(false);
  const [outcome, setOutcome] = useState<Outcome>({ kind: 'idle' });

  if (items.length === 0) {
    return (
      <div className="flex flex-col gap-8">
        <h1 className="type-display-xl">{text.heading}</h1>
        <Empty
          illustration="empty-cart"
          title={text.emptyTitle}
          body={text.emptyBody}
          action={
            <Link to="/products" className={buttonClass({ variant: 'primary', size: 'md' })}>
              {more.browse}
            </Link>
          }
        />
      </div>
    );
  }

  async function reserve() {
    setBusy(true);
    setOutcome({ kind: 'idle' });
    try {
      const session = await startCheckout();
      if (session.unavailable.length > 0) {
        setOutcome({ kind: 'partial', names: session.unavailable.map(lineName) });
        setBusy(false);
        return;
      }
      navigate('/checkout/delivery');
    } catch {
      setOutcome({ kind: 'failed' });
      setBusy(false);
    }
  }

  return (
    <div className="flex flex-col gap-8">
      <div className="flex flex-col items-start gap-6 md:flex-row md:items-center">
        <Illustration scene="empty-cart" className="w-32 shrink-0 md:w-40" />
        <div className="flex max-w-prose flex-col gap-3">
          <h1 className="type-display-xl">{text.heading}</h1>
          <p className="type-body-lg">{text.lead}</p>
          <p className="text-muted">
            {text.kept} {more.charged}
          </p>
        </div>
      </div>

      <div aria-live="polite">
        {outcome.kind === 'partial' ? (
          <Banner
            tone="warning"
            title={more.partialTitle}
            action={
              <div className="flex flex-wrap gap-2">
                <Link to="/cart" className={buttonClass({ variant: 'secondary', size: 'sm' })}>
                  {more.toCart}
                </Link>
                <Link to="/checkout/delivery" className={buttonClass({ variant: 'ghost', size: 'sm' })}>
                  {more.continueAnyway}
                </Link>
              </div>
            }
          >
            {more.partialBody(outcome.names.join(', '))}
          </Banner>
        ) : null}
        {outcome.kind === 'failed' ? (
          <Banner
            tone="danger"
            title={more.failTitle}
            action={
              <Link to="/cart" className={buttonClass({ variant: 'secondary', size: 'sm' })}>
                {more.toCart}
              </Link>
            }
          >
            {more.failBody}
          </Banner>
        ) : null}
      </div>

      <section aria-labelledby="expired-lines" className="flex flex-col gap-2 rounded-skin border-skin border-line bg-surface p-4 md:p-6">
        <h2 id="expired-lines" className="type-heading">
          {text.inCart}
        </h2>
        <ul aria-label={more.lines}>
          {items.map((item) => (
            <Line key={item.product_id} item={item} />
          ))}
        </ul>
      </section>

      <div className="flex flex-col gap-3 sm:flex-row sm:items-center">
        <Button size="lg" loading={busy} onClick={reserve} aria-label={busy ? more.reserving : undefined}>
          {text.restart}
        </Button>
        <Link to="/cart" className={buttonClass({ variant: 'ghost', size: 'lg' })}>
          {more.toCart}
        </Link>
      </div>
    </div>
  );
}
