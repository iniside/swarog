import { useEffect, useState } from 'react';
import { Link } from 'react-router';
import { Badge, Banner } from '@kovan/ds/components/Feedback';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Checkbox, QuantityControl, Switch } from '@kovan/ds/components/Choice';
import { CartLine, OrderSummary } from '@kovan/ds/components/Commerce';
import type { SummaryRow } from '@kovan/ds/components/Commerce';
import { useToast } from '@kovan/ds/components/Overlay';
import { HoodMarker } from '@kovan/ds/components/Platform';
import { browse } from '../api/browse';
import { catalog, findVariantSync } from '../api/catalog';
import type { Text } from '../api/contract/catalog';
import { services } from '../api/mock/seed/catalog';
import { Empty } from '../app/StateView';
import { BundleOffers, CodesPanel, CrossSell, GiftPanel, ShippingMeter, SourceBanner, variantDetail } from '../features/browse/CartParts';
import { useSourceRefusal } from '../features/browse/quickAdd';
import { useT, useText } from '../i18n';
import { browseText } from '../i18n/browse';
import { cartMoreText } from '../i18n/cartMore';
import { useAsync } from '../lib/useAsync';
import { quote, useCart } from '../state/cart';
import type { CartItem } from '../state/cart';
import { clock } from '../state/clock';
import { emit } from '../state/hood';
import { useSettings } from '../state/settings';

export function useSummaryRows(items: CartItem[], promo: string | undefined, delivery: number | undefined, giftCard?: string) {
  const { t, money, b2b, net } = useT();
  const text = useText(browseText);
  const storeCard = useCart((s) => s.giftCard);
  const card = giftCard ?? storeCard;
  const q = quote(items, promo, delivery ?? 0, b2b, card);
  const show = (minor: number) => money(b2b ? net(minor) : minor);
  const rows: SummaryRow[] = [{ label: t.cart.lines, value: show(q.lines_total) }];
  const engraved = items.filter((i) => i.engraving).length;
  const wrapped = items.filter((i) => i.gift_wrap).length;
  if (engraved > 0) rows.push({ label: text.cart.engravingRow(engraved), value: show(engraved * services.engraving.price) });
  if (wrapped > 0) rows.push({ label: text.cart.wrapRow(wrapped), value: show(wrapped * services.gift_wrap.price) });
  const adj = (code: string) => q.adjustments.find((a) => a.code === code);
  const bundle = adj('bundle');
  if (bundle) rows.push({ label: text.cart.bundleRow, value: show(bundle.amount), tone: 'discount' });
  const off = adj('promo');
  if (off) rows.push({ label: `${t.cart.discount} ${promo?.toUpperCase() ?? ''}`.trim(), value: show(off.amount), tone: 'discount' });
  const gift = adj('gift_card');
  if (gift) rows.push({ label: `${text.cart.giftCardRow} ${card?.toUpperCase() ?? ''}`.trim(), value: show(gift.amount), tone: 'discount' });
  rows.push({ label: t.cart.delivery, value: delivery === undefined ? t.cart.deliveryLater : show(delivery), tone: delivery === undefined ? 'muted' : 'default' });
  return { rows, quote: q, total: show(q.amount_due), note: b2b ? t.cart.netNote : t.cart.vatNote };
}

type Change = { name: Text; stock: number };
type Check = { status: 'checking' } | { status: 'failed' } | { status: 'done'; at: number; changes: Change[] };

function useStockRecheck(): Check {
  const [check, setCheck] = useState<Check>({ status: 'checking' });
  useEffect(() => {
    const ids = useCart.getState().items.map((i) => i.product_id);
    if (ids.length === 0) {
      setCheck({ status: 'done', at: clock.now(), changes: [] });
      return;
    }
    let live = true;
    browse.recheck(ids).then(
      (checks) => {
        if (!live) return;
        const cart = useCart.getState();
        const changes: Change[] = [];
        for (const c of checks) {
          const item = cart.items.find((i) => i.product_id === c.product_id);
          const found = findVariantSync(c.product_id);
          if (!item || !found || c.stock >= item.quantity) continue;
          if (c.stock <= 0) cart.saveForLater(c.product_id);
          else cart.setQuantity(c.product_id, c.stock);
          changes.push({ name: found.family.name, stock: Math.max(0, c.stock) });
        }
        emit({
          name: 'erp.stock_rechecked',
          plain: { en: 'The shop asked the ERP for live stock of every cart line', pl: 'Sklep zapytał ERP o aktualny stan każdej pozycji w koszyku' },
          source: 'shop',
          destination: 'odoo',
          path: ['shop', 'swarog', 'odoo'],
          payload: { checks, clamped: changes.length },
          proposed: false,
        });
        setCheck({ status: 'done', at: checks[0]?.checked_at ?? clock.now(), changes });
      },
      () => live && setCheck({ status: 'failed' }),
    );
    return () => {
      live = false;
    };
  }, []);
  return check;
}

export function Cart() {
  const { t, pick, money, unit, time } = useT();
  const text = useText(browseText);
  const more = useText(cartMoreText);
  const cart = useCart();
  const hood = useSettings((s) => s.hood);
  const toast = useToast();
  const check = useStockRecheck();
  const summary = useSummaryRows(cart.items, cart.promo, undefined);
  const all = useAsync(() => catalog.families(), []);
  const families = all.status === 'ready' ? all.data : [];

  const removeLine = (item: CartItem, name: string) => {
    const index = cart.items.findIndex((i) => i.product_id === item.product_id);
    cart.remove(item.product_id);
    toast({ tone: 'info', title: text.cart.removed(name), actionLabel: text.quick.undo, onAction: () => useCart.getState().insertAt(item, index) });
  };

  const restore = (item: CartItem) => {
    const found = findVariantSync(item.product_id);
    const first = cart.items[0] ? findVariantSync(cart.items[0].product_id) : undefined;
    if (found && first && first.family.source !== found.family.source) {
      useSourceRefusal.getState().refuse(item.product_id);
      return;
    }
    cart.restore(item.product_id);
    if (found && item.quantity > found.variant.stock && found.variant.stock > 0) cart.setQuantity(item.product_id, found.variant.stock);
  };

  const line = (item: CartItem, saved: boolean) => {
    const found = findVariantSync(item.product_id);
    if (!found) return null;
    const { family, variant } = found;
    const name = pick(family.name);
    const detail = [variantDetail(family, variant, pick), item.engraving ? `${t.product.engraving}: “${item.engraving}”` : ''].filter(Boolean).join(' · ');
    const note =
      !saved && (item.bundle || cart.gift) ? (
        <div className="flex flex-wrap items-center gap-3">
          {item.bundle ? <Badge tone="success">{text.cart.bundleTag(item.bundle.percent)}</Badge> : null}
          {cart.gift ? <Checkbox label={text.cart.wrapLine(money(services.gift_wrap.price))} checked={Boolean(item.gift_wrap)} onChange={(event) => cart.setLineWrap(item.product_id, event.target.checked)} /> : null}
        </div>
      ) : undefined;
    return (
      <CartLine
        key={item.product_id}
        name={name}
        detail={detail}
        shape={family.shape}
        price={money(unit(variant.price) * item.quantity)}
        note={note}
        quantity={
          saved ? null : (
            <QuantityControl label={t.product.quantity} value={item.quantity} max={variant.stock} onChange={(n) => cart.setQuantity(item.product_id, n)} refusal={() => t.product.refusal(variant.stock)} decreaseLabel={t.product.less} increaseLabel={t.product.more} />
          )
        }
        actions={
          saved ? (
            <Button variant="ghost" size="sm" onClick={() => restore(item)}>
              {t.cart.restore}
            </Button>
          ) : (
            <div role="group" aria-label={text.cart.lineActions} className="flex flex-wrap gap-1">
              <Button variant="ghost" size="sm" onClick={() => cart.saveForLater(item.product_id)}>
                {t.cart.save}
              </Button>
              <Button variant="ghost" size="sm" onClick={() => removeLine(item, name)}>
                {t.cart.remove}
              </Button>
            </div>
          )
        }
      />
    );
  };

  const checkLine = check.status === 'checking' ? text.cart.checking : check.status === 'failed' ? text.cart.checkFailed : text.cart.checked(time(check.at));

  return (
    <div className="flex flex-col gap-8">
      <h1 className="type-display-xl">{t.cart.title}</h1>
      <SourceBanner />
      {cart.items.length === 0 ? (
        <Empty
          title={t.cart.empty}
          body={t.cart.emptyBody}
          action={
            <Link to="/products" className={buttonClass({ variant: 'primary', size: 'lg', className: 'focus-ring' })}>
              {t.home.shop}
            </Link>
          }
        />
      ) : (
        <div className="grid gap-8 lg:grid-cols-3">
          <div className="flex flex-col gap-6 lg:col-span-2">
            <HoodMarker on={hood} label="erp.stock">
              <p aria-live="polite" className={check.status === 'failed' ? 'type-small text-warning' : 'type-small text-muted'}>
                {checkLine}
              </p>
            </HoodMarker>
            {check.status === 'done' && check.changes.length > 0 ? (
              <Banner tone="warning" title={more.stockChanged}>
                <ul className="flex flex-col gap-1">
                  {check.changes.map((c) => (
                    <li key={c.name.en}>{c.stock === 0 ? more.soldOutMoved(pick(c.name)) : text.cart.lowered(pick(c.name), c.stock)}</li>
                  ))}
                </ul>
              </Banner>
            ) : null}
            <ul className="flex flex-col border-t border-line">{cart.items.map((item) => line(item, false))}</ul>
            <ShippingMeter families={families} />
            <Switch label={t.cart.gift} hint={t.cart.giftHint} checked={cart.gift} onChange={(event) => cart.setGift(event.target.checked)} />
            {cart.gift ? <GiftPanel /> : null}
            <BundleOffers />
          </div>
          <div className="flex flex-col gap-4">
            <OrderSummary
              title={t.cart.summary}
              rows={summary.rows}
              totalLabel={t.cart.total}
              total={summary.total}
              totalNote={summary.note}
              footer={
                <div className="flex flex-col gap-4">
                  <CodesPanel />
                  <Link to="/checkout" className={buttonClass({ variant: 'primary', size: 'lg', block: true, className: 'focus-ring' })}>
                    {t.cart.checkout}
                  </Link>
                  <p className="type-small text-muted">{t.cart.reservation}</p>
                </div>
              }
            />
          </div>
        </div>
      )}
      {cart.saved.length > 0 ? (
        <section aria-labelledby="cart-saved" className="flex flex-col gap-2">
          <h2 id="cart-saved" className="type-heading">
            {t.cart.saved} <span className="type-small text-muted">{more.savedCount(cart.saved.length)}</span>
          </h2>
          <ul className="flex flex-col border-t border-line">{cart.saved.map((item) => line(item, true))}</ul>
        </section>
      ) : null}
      {cart.items.length > 0 ? <CrossSell /> : null}
    </div>
  );
}
