import { useEffect, useRef, useState } from 'react';
import { Link, useNavigate } from 'react-router';
import { AnimatePresence, motion, useReducedMotion } from 'motion/react';
import { Bell, BellRing, Check, GitCompareArrows, Heart, ShoppingBag, Truck } from 'lucide-react';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { QuantityControl, Switch } from '@kovan/ds/components/Choice';
import { Badge, Banner, Rating, Tag } from '@kovan/ds/components/Feedback';
import { Input } from '@kovan/ds/components/Field';
import { useToast } from '@kovan/ds/components/Overlay';
import { HoodMarker } from '@kovan/ds/components/Platform';
import { Price, StockIndicator, VariantPicker } from '@kovan/ds/components/Product';
import { cx } from '@kovan/ds/lib/cx';
import type { Family, Variant } from '../../api/contract/catalog';
import { SUBSCRIPTION_DISCOUNT, subscribable } from '../../api/mock/seed/account';
import { services } from '../../api/mock/seed/catalog';
import { useT, useText } from '../../i18n';
import { productText } from '../../i18n/product';
import { useCart } from '../../state/cart';
import { clock } from '../../state/clock';
import { emit } from '../../state/hood';
import { useLists } from '../../state/lists';
import { useSettings } from '../../state/settings';
import { percentOff } from '../../lib/reduction';
import { usePrice } from '../price';
import { BuyChoice } from '../subscribe/BuyChoice';
import { useStock } from '../stock';

const CUTOFF_HOUR = 14;
const working = (d: Date) => d.getDay() !== 0 && d.getDay() !== 6;
const nextWorking = (d: Date) => {
  const n = new Date(d);
  do n.setDate(n.getDate() + 1);
  while (!working(n));
  return n;
};

type Estimate = { kind: 'today'; h: number; m: number; day: number } | { kind: 'tomorrow'; day: number } | { kind: 'later'; ship: number; day: number };

export function estimateDelivery(now: number): Estimate {
  const d = new Date(now);
  const cutoff = new Date(d);
  cutoff.setHours(CUTOFF_HOUR, 0, 0, 0);
  if (working(d) && d < cutoff) {
    const left = Math.max(1, Math.ceil((cutoff.getTime() - now) / 60000));
    return { kind: 'today', h: Math.floor(left / 60), m: left % 60, day: nextWorking(d).getDay() };
  }
  const ship = nextWorking(d);
  const courier = nextWorking(ship).getDay();
  const tomorrow = new Date(d);
  tomorrow.setDate(d.getDate() + 1);
  return ship.toDateString() === tomorrow.toDateString() ? { kind: 'tomorrow', day: courier } : { kind: 'later', ship: ship.getDay(), day: courier };
}

function useNow(everyMs: number) {
  const [now, setNow] = useState(() => clock.now());
  useEffect(() => {
    const id = setInterval(() => setNow(clock.now()), everyMs);
    return () => clearInterval(id);
  }, [everyMs]);
  return now;
}

function DeliveryLine({ service }: { service: boolean }) {
  const text = useText(productText);
  const now = useNow(15000);
  const e = estimateDelivery(now);
  const line = service ? text.delivery.service : e.kind === 'today' ? text.delivery.today(e.h, e.m, e.day) : e.kind === 'tomorrow' ? text.delivery.tomorrow(e.day) : text.delivery.later(e.ship, e.day);
  return (
    <p className="flex items-start gap-3 rounded-skin bg-raised p-3 type-small">
      <Truck aria-hidden="true" className="mt-0.5 size-5 shrink-0 text-accent" />
      <span>
        <span className="sr-only">{text.delivery.label}: </span>
        {line}
      </span>
    </p>
  );
}

export interface BuyBoxProps {
  family: Family;
  variant: Variant;
  options: Record<string, string>;
  onOptions: (options: Record<string, string>) => void;
  engraving: string;
  onEngraving: (value: string) => void;
}

export function BuyBox({ family, variant, options, onOptions, engraving, onEngraving }: BuyBoxProps) {
  const { t, pick, money } = useT();
  const text = useText(productText);
  const hood = useSettings((s) => s.hood);
  const toast = useToast();
  const navigate = useNavigate();
  const reduce = useReducedMotion();
  const cart = useCart();
  const lists = useLists();
  const [quantity, setQuantity] = useState(1);
  const [added, setAdded] = useState(0);
  const timer = useRef<ReturnType<typeof setTimeout>>(undefined);
  useEffect(() => () => clearTimeout(timer.current), []);

  const stock = useStock()(variant.stock);
  const price = usePrice()(variant.price, variant.lowest_price);
  const off = percentOff(variant.price, variant.lowest_price);
  const inCart = cart.items.find((i) => i.product_id === variant.product_id)?.quantity ?? 0;
  const available = Math.max(0, variant.stock - inCart);
  const wished = lists.wishlist.includes(family.id);
  const compared = lists.compare.includes(family.id);
  const alerted = lists.stockAlerts.includes(variant.product_id);
  const priceAlert = lists.priceAlerts.includes(family.id);
  const configurable = family.axes.length > 0 || family.engravable;
  const offer = subscribable.some((one) => one.product_id === variant.product_id) ? { discount: SUBSCRIPTION_DISCOUNT, rhythms: [1, 2, 3, 6] } : undefined;
  const otherInStock = family.variants.some((v) => v.product_id !== variant.product_id && v.stock > 0);

  const add = () => {
    const result = cart.add(variant.product_id, quantity, engraving.trim() ? { engraving: engraving.trim() } : undefined);
    if (!result.ok) {
      toast({ tone: 'warning', title: result.reason === 'source' ? t.product.sourceConflict : t.product.refusal(variant.stock) });
      return;
    }
    emit({ name: 'store.get_product', plain: { en: 'The shop checked stock and price', pl: 'Sklep sprawdził stan i cenę' }, source: 'shop', destination: 'swarog', path: ['shop', 'swarog', 'odoo'], payload: { product_id: variant.product_id, stock: variant.stock }, proposed: false });
    const before = inCart;
    toast({
      tone: 'success',
      title: t.product.added,
      body: `${pick(family.name)} × ${quantity}`,
      actionLabel: t.product.undo,
      onAction: () => (before > 0 ? cart.setQuantity(variant.product_id, before) : cart.remove(variant.product_id)),
    });
    setQuantity(1);
    setAdded((n) => n + 1);
    clearTimeout(timer.current);
    timer.current = setTimeout(() => setAdded(0), 1600);
  };

  const toggleWish = () => {
    lists.toggleWish(family.id);
    toast({ tone: 'neutral', title: wished ? text.wishRemoved : text.wishAdded, body: pick(family.name), ttlMs: 2500 });
  };

  const toggleCompare = () => {
    const result = lists.toggleCompare(family.id);
    if (!result.ok) {
      toast({ tone: 'warning', title: text.compareFull, body: text.compareFullBody, actionLabel: text.compareOpen, onAction: () => navigate('/compare') });
      return;
    }
    if (!compared) toast({ tone: 'neutral', title: text.compareAdded, body: pick(family.name), actionLabel: text.compareOpen, onAction: () => navigate('/compare') });
  };

  return (
    <div className="flex flex-col gap-6">
      <div className="flex flex-col gap-2">
        {family.badge || family.kind === 'service' || off ? (
          <div className="flex flex-wrap gap-2">
            {family.badge ? <Badge>{pick(family.badge)}</Badge> : null}
            {off ? <Badge tone="danger">−{off}%</Badge> : null}
            {family.kind === 'service' ? <Tag>{t.product.service}</Tag> : null}
          </div>
        ) : null}
        <h1 className="type-display-xl">{pick(family.name)}</h1>
        <p className="type-body-lg text-muted">{pick(family.tagline)}</p>
        <Rating value={family.rating} count={family.review_count} label={t.product.reviewsOf(family.rating, family.review_count)} />
      </div>

      <Price size="lg" {...price} />

      {family.axes.map((axis) => (
        <VariantPicker
          key={axis.id}
          label={pick(axis.label)}
          value={options[axis.id] ?? ''}
          unavailableLabel={t.product.unavailable}
          onChange={(value) => {
            onOptions({ ...options, [axis.id]: value });
            setQuantity(1);
          }}
          options={axis.options.map((option) => {
            const match = family.variants.find((v) => family.axes.every((a) => v.options[a.id] === (a.id === axis.id ? option.value : options[a.id])));
            return {
              value: option.value,
              label: pick(option.label),
              available: (match?.stock ?? 0) > 0,
              note: option.price_delta ? `${option.price_delta > 0 ? '+' : '−'}${money(Math.abs(option.price_delta))}` : undefined,
            };
          })}
        />
      ))}

      <HoodMarker on={hood} label="erp.stock">
        <div className="flex flex-col gap-1" aria-live="polite">
          <StockIndicator tone={stock.tone} label={stock.label} detail={inCart > 0 ? text.inCart(inCart) : undefined} />
          <span className="type-caption text-muted">{t.product.stockSource}</span>
        </div>
      </HoodMarker>

      {family.source === 'partner' ? <Banner tone="info" title={t.product.partner} /> : null}

      {family.engravable ? (
        <Input
          label={t.product.engraving}
          hint={`${t.product.engravingHint} ${text.engravingPrice(money(services.engraving.price))}. ${text.engravingPreview}`}
          maxLength={18}
          value={engraving}
          onChange={(event) => onEngraving(event.target.value)}
        />
      ) : null}

      <BuyChoice offer={offer} soldOut={variant.stock === 0} to={(rhythm, count) => `/subscribe/${variant.product_id}?rhythm=${rhythm}&quantity=${count}`}>
        {variant.stock > 0 ? (
          <div className="flex flex-col gap-3">
            <div className="flex flex-wrap items-start gap-4">
              <QuantityControl label={t.product.quantity} value={quantity} max={Math.max(1, available)} onChange={setQuantity} refusal={() => t.product.refusal(variant.stock)} decreaseLabel={t.product.less} increaseLabel={t.product.more} />
              <div className="relative min-w-48 flex-1">
                <AnimatePresence>
                  {added && !reduce ? (
                    <motion.span
                      key={added}
                      aria-hidden="true"
                      className="pointer-events-none absolute inset-0 rounded-skin border-strong border-accent"
                      initial={{ opacity: 0.8, scale: 1 }}
                      animate={{ opacity: 0, scale: 1.08 }}
                      exit={{ opacity: 0 }}
                      transition={{ duration: 0.7, ease: [0.2, 0.8, 0.2, 1] }}
                    />
                  ) : null}
                </AnimatePresence>
                <Button size="lg" block onClick={add} disabled={available === 0} iconStart={added ? <Check aria-hidden="true" className="size-5" /> : <ShoppingBag aria-hidden="true" className="size-5" />}>
                  <AnimatePresence mode="wait" initial={false}>
                    <motion.span
                      key={added ? 'added' : 'add'}
                      className="inline-block"
                      initial={reduce ? false : { opacity: 0, y: 6 }}
                      animate={{ opacity: 1, y: 0 }}
                      exit={reduce ? { opacity: 1 } : { opacity: 0, y: -6 }}
                      transition={{ duration: 0.18 }}
                    >
                      {added ? text.addedShort : t.product.add}
                    </motion.span>
                  </AnimatePresence>
                </Button>
              </div>
            </div>
            <DeliveryLine service={family.kind === 'service'} />
          </div>
        ) : (
          <div className="flex flex-col gap-3 rounded-skin border-skin border-line p-4">
            <p className="font-semibold">{text.soldOut}</p>
            {otherInStock ? <p className="type-small text-muted">{text.otherVariant}</p> : null}
            <Button
              size="lg"
              variant={alerted ? 'secondary' : 'primary'}
              aria-pressed={alerted}
              onClick={() => lists.toggleStockAlert(variant.product_id)}
              iconStart={alerted ? <BellRing aria-hidden="true" className="size-5" /> : <Bell aria-hidden="true" className="size-5" />}
            >
              {alerted ? text.stockAlertOn : text.stockAlert}
            </Button>
            {alerted ? (
              <button type="button" className="focus-ring min-h-11 self-start rounded-sm type-small text-muted underline hover:text-text" onClick={() => lists.toggleStockAlert(variant.product_id)}>
                {text.stockAlertOff}
              </button>
            ) : null}
          </div>
        )}
      </BuyChoice>

      <div className="flex flex-wrap gap-2">
        <Button variant="secondary" aria-pressed={wished} onClick={toggleWish} iconStart={<Heart aria-hidden="true" className={cx('size-5 transition motion-strike', wished && 'fill-accent text-accent')} />}>
          {wished ? text.wished : text.wish}
        </Button>
        <Button variant="secondary" aria-pressed={compared} onClick={toggleCompare} iconStart={<GitCompareArrows aria-hidden="true" className={cx('size-5', compared && 'text-accent')} />}>
          {compared ? text.compared : text.compare}
        </Button>
        {configurable ? (
          <Link to={`/product/${family.id}/configure?variant=${variant.product_id}`} className={buttonClass({ variant: 'ghost' })}>
            {text.configure}
          </Link>
        ) : null}
      </div>

      <Switch label={priceAlert ? text.priceAlertOn : text.priceAlert} hint={text.priceAlertHint} checked={priceAlert} onChange={() => lists.togglePriceAlert(family.id)} />

      <p className="text-muted">{pick(family.description)}</p>
    </div>
  );
}
