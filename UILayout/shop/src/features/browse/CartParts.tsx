import { useId, useState } from 'react';
import type { ReactNode } from 'react';
import { Link } from 'react-router';
import { FreeShippingMeter, GiftSlip, ProductRow } from '@kovan/ds/components/Browse';
import type { SlipLine } from '@kovan/ds/components/Browse';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Checkbox } from '@kovan/ds/components/Choice';
import { Badge, Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { Input, Textarea } from '@kovan/ds/components/Field';
import { useToast } from '@kovan/ds/components/Overlay';
import { ImageSlot, Price, StockIndicator } from '@kovan/ds/components/Product';
import { browse } from '../../api/browse';
import { findVariantSync } from '../../api/catalog';
import { minPrice, totalStock } from '../../lib/family';
import type { AxisOption, Family, Text, Variant } from '../../api/contract/catalog';
import { services } from '../../api/mock/seed/catalog';
import { useT, useText } from '../../i18n';
import { browseText } from '../../i18n/browse';
import { cartMoreText } from '../../i18n/cartMore';
import { useAsync } from '../../lib/useAsync';
import { FREE_SHIPPING_FROM, giftCardBalances, promoCodes, quote, useCart } from '../../state/cart';
import { clock } from '../../state/clock';
import { useLists } from '../../state/lists';
import { usePrice } from '../price';
import { useStock } from '../stock';
import { useQuickAdd, useSourceRefusal } from './quickAdd';

export const GIFT_MESSAGE_MAX = 200;

export function variantDetail(family: Family, variant: Variant, pick: (text: Text) => string) {
  return family.axes
    .map((axis) => axis.options.find((o) => o.value === variant.options[axis.id]))
    .filter((o): o is AxisOption => Boolean(o))
    .map((o) => pick(o.label))
    .join(' · ');
}

function Applied({ label, detail, removeLabel, onRemove }: { label: string; detail?: string; removeLabel: string; onRemove: () => void }) {
  const text = useText(browseText);
  return (
    <div className="flex items-start justify-between gap-3 rounded-skin border-skin border-success bg-raised p-3">
      <div className="flex flex-col gap-1">
        <p className="type-small font-semibold text-success">{label}</p>
        {detail ? <p className="type-caption text-muted">{detail}</p> : null}
      </div>
      <Button variant="ghost" size="sm" aria-label={removeLabel} onClick={onRemove}>
        {text.cart.removeCode}
      </Button>
    </div>
  );
}

export function CodesPanel() {
  const { t, money, b2b } = useT();
  const text = useText(browseText);
  const more = useText(cartMoreText);
  const cart = useCart();
  const [code, setCode] = useState('');
  const [bad, setBad] = useState(false);
  const [card, setCard] = useState('');
  const [cardBad, setCardBad] = useState(false);
  const promo = cart.promo?.toUpperCase();
  const q = quote(cart.items, cart.promo, 0, b2b, cart.giftCard);
  const used = -(q.adjustments.find((a) => a.code === 'gift_card')?.amount ?? 0);
  const balance = cart.giftCard ? (giftCardBalances[cart.giftCard.toUpperCase()] ?? 0) : 0;
  return (
    <div className="flex flex-col gap-4">
      {promo ? (
        <Applied label={text.cart.promoOn(promo, promoCodes[promo] ?? 0)} removeLabel={text.cart.removeCodeFor(promo)} onRemove={() => cart.setPromo(undefined)} />
      ) : (
        <form
          className="flex items-end gap-2"
          onSubmit={(event) => {
            event.preventDefault();
            const value = code.trim().toUpperCase();
            const ok = Boolean(promoCodes[value]);
            setBad(!ok && value !== '');
            if (ok) {
              cart.setPromo(value);
              setCode('');
            }
          }}
        >
          <Input className="flex-1" label={t.cart.promo} hint={t.cart.promoHint} error={bad ? t.cart.promoBad : undefined} value={code} onChange={(event) => setCode(event.target.value)} />
          <Button type="submit" variant="secondary">
            {t.cart.promoApply}
          </Button>
        </form>
      )}
      {cart.giftCard ? (
        <Applied label={more.giftCardOn(cart.giftCard)} detail={text.cart.giftCardUsed(money(used), money(balance - used))} removeLabel={text.cart.removeCodeFor(cart.giftCard)} onRemove={() => cart.setGiftCard(undefined)} />
      ) : (
        <form
          className="flex items-end gap-2"
          onSubmit={(event) => {
            event.preventDefault();
            const value = card.trim().toUpperCase();
            const ok = giftCardBalances[value] !== undefined;
            setCardBad(!ok && value !== '');
            if (ok) {
              cart.setGiftCard(value);
              setCard('');
            }
          }}
        >
          <Input className="flex-1" label={text.cart.giftCard} hint={text.cart.giftCardHint} error={cardBad ? text.cart.giftCardBad : undefined} value={card} onChange={(event) => setCard(event.target.value)} />
          <Button type="submit" variant="secondary">
            {more.giftCardApply}
          </Button>
        </form>
      )}
    </div>
  );
}

function today() {
  const d = new Date(clock.now());
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
}

export function GiftPanel() {
  const { pick, money, lang } = useT();
  const text = useText(browseText);
  const more = useText(cartMoreText);
  const cart = useCart();
  const headId = useId();
  const message = cart.giftMessage ?? '';
  const lines: SlipLine[] = cart.items.flatMap((item) => {
    const found = findVariantSync(item.product_id);
    return found ? [{ name: pick(found.family.name), detail: variantDetail(found.family, found.variant, pick) || undefined, quantity: item.quantity, wrapped: item.gift_wrap }] : [];
  });
  const allWrapped = cart.items.length > 0 && cart.items.every((i) => i.gift_wrap);
  const shown = cart.giftDate ? new Intl.DateTimeFormat(lang === 'pl' ? 'pl-PL' : 'en-GB', { dateStyle: 'long' }).format(new Date(`${cart.giftDate}T12:00:00`)) : undefined;
  return (
    <section aria-labelledby={headId} className="grid gap-6 rounded-skin border-skin border-accent bg-surface p-4 md:grid-cols-2 md:p-6">
      <div className="flex flex-col gap-4">
        <h2 id={headId} className="type-title">
          {more.giftOn}
        </h2>
        <Checkbox label={text.cart.wrapAll} hint={text.cart.wrapLine(money(services.gift_wrap.price))} checked={allWrapped} onChange={(event) => cart.wrapAll(event.target.checked)} />
        <Textarea
          label={text.cart.message}
          hint={`${text.cart.messageHint} ${text.cart.count(message.length, GIFT_MESSAGE_MAX)}`}
          maxLength={GIFT_MESSAGE_MAX}
          value={message}
          onChange={(event) => cart.setGiftDetails({ giftMessage: event.target.value })}
        />
        <Input type="date" label={text.cart.date} hint={text.cart.dateHint} min={today()} value={cart.giftDate ?? ''} onChange={(event) => cart.setGiftDetails({ giftDate: event.target.value || undefined })} />
        <p className="type-small text-muted">{text.cart.recipient}</p>
      </div>
      <div className="flex flex-col gap-2">
        <p className="type-caption text-muted">{text.cart.slipPreview}</p>
        <GiftSlip title={text.cart.slipTitle} lines={lines} message={message} messageEmpty={text.cart.slipEmpty} dateLabel={shown ? text.cart.slipDate : undefined} date={shown} footer={text.cart.slipFooter} wrapLabel={text.cart.wrapped} />
      </div>
    </section>
  );
}

export function ShippingMeter({ families }: { families: Family[] }) {
  const { pick, money, unit } = useT();
  const text = useText(browseText);
  const cart = useCart();
  const quickAdd = useQuickAdd();
  const total = quote(cart.items, undefined, 0).lines_total;
  const gap = FREE_SHIPPING_FROM - total;
  const done = gap <= 0;
  const first = cart.items[0] ? findVariantSync(cart.items[0].product_id) : undefined;
  const inCart = new Set(cart.items.map((i) => findVariantSync(i.product_id)?.family.id));
  const best = done
    ? undefined
    : families
        .filter((f) => f.kind === 'product' && f.source === (first?.family.source ?? 'own') && !inCart.has(f.id))
        .flatMap((f) => f.variants.filter((v) => v.stock > 0 && v.price >= gap).map((v) => ({ f, v })))
        .sort((a, b) => a.v.price - b.v.price)[0];
  const action = best ? (
    <div className="flex flex-wrap items-center gap-3">
      <span className="type-small text-muted">{text.cart.closeGap(pick(best.f.name), money(unit(best.v.price)))}</span>
      <Button variant="secondary" size="sm" aria-label={text.cart.addFor(pick(best.f.name))} onClick={() => quickAdd(best.v.product_id)}>
        {text.cart.add}
      </Button>
    </div>
  ) : undefined;
  return <FreeShippingMeter value={total} goal={FREE_SHIPPING_FROM} label={text.cart.meter} message={done ? text.cart.freeDone : text.cart.freeLeft(money(gap))} done={done} action={action} />;
}

export function BundleOffers() {
  const { t, pick } = useT();
  const text = useText(browseText);
  const headId = useId();
  const quickAdd = useQuickAdd();
  const ids = useCart((s) => s.items).map((i) => i.product_id);
  const state = useAsync(() => browse.bundles(ids), [ids.join(',')]);
  if (state.status === 'loading') return <Skeleton className="h-24 w-full" label={t.state.loading} />;
  if (state.status !== 'ready' || state.data.length === 0) return null;
  return (
    <section aria-labelledby={headId} className="flex flex-col gap-3">
      <h2 id={headId} className="type-title">
        {text.cart.bundlesTitle}
      </h2>
      <ul className="flex flex-col gap-3">
        {state.data.map((bundle) => {
          const found = findVariantSync(bundle.add_product_id);
          if (!found) return null;
          return (
            <li key={bundle.id} className="flex flex-wrap items-center justify-between gap-4 rounded-skin border-skin border-line bg-surface p-4">
              <div className="flex min-w-0 items-center gap-4">
                <div className="w-16 shrink-0">
                  <ImageSlot shape={found.family.shape} alt="" />
                </div>
                <div className="flex min-w-0 flex-col gap-1">
                  <p className="flex flex-wrap items-center gap-2 font-semibold">
                    {pick(bundle.title)} <Badge tone="success">{text.cart.bundleTag(bundle.percent)}</Badge>
                  </p>
                  <p className="type-small text-muted">{pick(bundle.body)}</p>
                </div>
              </div>
              <Button variant="secondary" size="sm" onClick={() => quickAdd(bundle.add_product_id, 1, () => useCart.getState().setBundle(bundle.add_product_id, { id: bundle.id, percent: bundle.percent }))}>
                {text.cart.bundleAdd}
              </Button>
            </li>
          );
        })}
      </ul>
    </section>
  );
}

export function FamilyAdd({ family }: { family: Family }) {
  const { pick } = useT();
  const text = useText(browseText);
  const quickAdd = useQuickAdd();
  if (family.variants.length > 1) {
    return (
      <Link to={`/product/${family.id}`} className={buttonClass({ variant: 'secondary', size: 'sm', className: 'focus-ring' })}>
        {text.quick.choose}
      </Link>
    );
  }
  const variant = family.variants.find((v) => v.stock > 0);
  if (!variant) return null;
  return (
    <Button variant="secondary" size="sm" aria-label={text.quick.addFor(pick(family.name))} onClick={() => quickAdd(variant.product_id)}>
      {text.quick.add}
    </Button>
  );
}

export function FamilyLine({ family, reason, actions, meta }: { family: Family; reason?: string; actions?: ReactNode; meta?: ReactNode }) {
  const { t, pick } = useT();
  const price = usePrice();
  const stock = useStock()(totalStock(family));
  const cheapest = family.variants.find((v) => v.price === minPrice(family)) ?? family.variants[0]!;
  const view = price(cheapest.price, cheapest.lowest_price);
  return (
    <ProductRow
      name={pick(family.name)}
      subtitle={pick(family.tagline)}
      shape={family.shape}
      reason={reason}
      meta={meta}
      price={<Price amount={family.variants.length > 1 ? `${t.product.from} ${view.amount}` : view.amount} reduction={view.reduction} secondary={view.secondary} />}
      stock={<StockIndicator tone={stock.tone} label={stock.label} />}
      link={(children, className) => (
        <Link to={`/product/${family.id}`} className={className}>
          {children}
        </Link>
      )}
      actions={actions}
    />
  );
}

export function CrossSell() {
  const { pick } = useT();
  const text = useText(browseText);
  const headId = useId();
  const recent = useLists((s) => s.recent);
  const familyIds = [...new Set(useCart((s) => s.items).flatMap((i) => findVariantSync(i.product_id)?.family.id ?? []))];
  const state = useAsync(() => browse.rows({ recent, cart_family_ids: familyIds }), [familyIds.join(',')]);
  if (state.status !== 'ready') return null;
  const row = state.data.find((r) => r.kind === 'cart');
  if (!row || row.families.length === 0) return null;
  return (
    <section aria-labelledby={headId} className="flex flex-col gap-4">
      <div className="flex flex-col gap-1">
        <h2 id={headId} className="type-heading">
          {text.cart.crossTitle}
        </h2>
        <p className="type-small text-accent">{pick(row.reason)}</p>
      </div>
      <ul className="grid gap-4 md:grid-cols-2">
        {row.families.map((family) => (
          <li key={family.id}>
            <FamilyLine family={family} reason={text.cart.crossReason} actions={<FamilyAdd family={family} />} />
          </li>
        ))}
      </ul>
    </section>
  );
}

export function SourceBanner() {
  const { pick } = useT();
  const text = useText(browseText);
  const more = useText(cartMoreText);
  const toast = useToast();
  const refused = useSourceRefusal((s) => s.product_id);
  const refuse = useSourceRefusal((s) => s.refuse);
  if (!refused) return null;
  const found = findVariantSync(refused);
  return (
    <Banner
      tone="info"
      title={text.quick.sourceTitle}
      action={
        <div className="flex flex-wrap gap-2">
          <Button
            variant="secondary"
            size="sm"
            onClick={() => {
              useCart.getState().saveItem({ product_id: refused, quantity: 1 });
              refuse(undefined);
              toast({ tone: 'success', title: text.quick.savedForLater });
            }}
          >
            {text.quick.saveForLater}
          </Button>
          <Button variant="ghost" size="sm" onClick={() => refuse(undefined)}>
            {more.dismiss}
          </Button>
        </div>
      }
    >
      {found ? <strong>{pick(found.family.name)}. </strong> : null}
      {text.quick.sourceBody}
    </Banner>
  );
}
