import { useEffect, useLayoutEffect, useRef } from 'react';
import { Link } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { QuantityControl } from '@kovan/ds/components/Choice';
import { CartLine, OrderSummary } from '@kovan/ds/components/Commerce';
import { Empty } from '../app/StateView';
import { useI18n, useText } from '../i18n/core';
import { lineKey, MAX_QUANTITY, removeExtra, removeLine, setQuantity, useCart } from './cart';
import { CartExtras, extraName } from './CartExtras';
import { cartText } from './cartText';
import { BuyingFor, CompanyCartNotice, useNetGross } from './CompanyParts';
import { companyText } from './companyText';
import { approvalText } from './approvalText';
import { checkoutText } from './checkout/text';
import { useDraft } from './checkout/draft';
import { CodePanel } from './CodePanel';
import { codeText } from './codeText';
import { extrasText } from './extrasText';
import { localized } from './family';
import { EXTRAS_NOT_TAKEN } from './quote';
import { useCheckoutPaths, useRequestOrder } from './requestOrder';
import { inSetNotes, loweredNotes, setRows, setText } from './setText';
import { extrasOf, pieceOf, useCartPricing } from './useCartPricing';
import { lineDetail, priceChanged, useCartRows } from './useCartRows';

/** The stored cart, or the products of the request being ordered. */
export function CartPage() {
  const { t, lang, moneyIn } = useI18n();
  const x = useText(cartText);
  const k = useText(codeText);
  const s = useText(setText);
  const y = useText(companyText);
  const c = useText(checkoutText);
  const e = useText(extrasText);
  const cart = useCartRows();
  const { rows, currency, sum, blocked, changed, check, forget } = cart;
  const { method } = useDraft();
  const pricing = useCartPricing(cart, { method });
  const { price, kept, companyId, obstacle } = pricing;
  const forCompany = companyId !== undefined;
  const both = useNetGross(price?.currency ?? currency);
  const a = useText(approvalText).order;
  const request = useRequestOrder();
  const { start } = useCheckoutPaths();
  const title = request ? a.products : x.cart;
  const stored = useCart((s) => s.lines);
  const lines = request?.lines ?? stored;
  const ownCode = useCart((s) => s.code);
  const page = useRef<HTMLDivElement>(null);
  const heading = useRef<HTMLHeadingElement>(null);
  /** The place of a removed line, until focus has moved to what took it. */
  const removedAt = useRef<number>(undefined);

  useEffect(() => {
    const before = document.title;
    document.title = `${title} · ${before}`;
    return () => {
      document.title = before;
    };
  }, [title]);

  useLayoutEffect(() => {
    const at = removedAt.current;
    if (at === undefined) return;
    removedAt.current = undefined;
    const buttons = page.current?.querySelectorAll<HTMLButtonElement>('[data-remove]');
    const next = buttons?.[Math.min(at, buttons.length - 1)];
    (next ?? heading.current)?.focus();
  }, [lines]);

  const status = check.status === 'checking' ? x.checking : check.status === 'failed' ? x.checkFailed : (forCompany ? rows.some((row) => row.gone || row.soldOut || row.short !== undefined || check.lowered[lineKey(row.line)] !== undefined) : changed) ? x.checkedChanged : x.checked;

  const money = (minor: number) => moneyIn(minor, price?.currency ?? currency!);
  const discounts = price
    ? [...setRows(price.sets, s, lang, money), ...(price.code ? [{ label: k.discount(price.code), value: `−${money(price.takenOff)}`, tone: 'discount' as const }] : [])]
    : [];
  /** The server is to tell the total and has not yet: the page shows none of its own. */
  const unknown = pricing.status !== 'none' && !price && cart.counted.length > 0;

  const extrasTotal = price?.extrasTotal ?? 0;
  const refusedExtras = rows.some(({ line }) => (extrasOf(pricing, line)?.refused.length ?? 0) > 0);

  const remove = (index: number, key: string) => {
    removedAt.current = index;
    forget(key);
    (request?.removeLine ?? removeLine)(key);
  };
  const removeOne = (index: number, key: string, extra: string) => {
    removedAt.current = index;
    forget(key);
    removeExtra(key, extra);
  };

  return (
    <div ref={page} className="flex flex-col gap-8">
      <h1 ref={heading} tabIndex={-1} className="focus-ring w-fit type-display-xl">
        {title}
      </h1>
      <BuyingFor />
      {lines.length === 0 ? (
        <Empty
          title={request ? a.empty : x.emptyTitle}
          body={request ? a.emptyBody : x.emptyBody}
          action={
            request ? (
              <Button size="lg" onClick={request.restore}>
                {a.restore}
              </Button>
            ) : (
              <Link to="/products" className={buttonClass({ variant: 'primary', size: 'lg' })}>
                {x.browse}
              </Link>
            )
          }
        />
      ) : (
        <div className="grid gap-8 lg:grid-cols-3">
          <div className="flex min-w-0 flex-col gap-4 lg:col-span-2">
            <div className="flex flex-wrap items-center gap-3">
              <p role="status" className={check.status === 'failed' ? 'type-small text-warning' : 'type-small text-muted'}>
                {status}
              </p>
              {check.status === 'failed' && (
                <Button variant="secondary" size="sm" onClick={check.again}>
                  {x.retry}
                </Button>
              )}
            </div>
            <ul className="flex flex-col border-t border-line">
              {rows.map((row, index) => {
                const { line, gone, soldOut } = row;
                const id = line.productId;
                const key = lineKey(line);
                const name = localized(line.names, lang, line.name);
                const detail = lineDetail(line, lang);
                /** Tells the lines of one product apart in a control's name. */
                const full = [name, detail, ...(line.extras ?? []).map((extra) => extraName(extra, lang))].filter(Boolean).join(', ');
                const buyable = !gone && !soldOut;
                const piece = pieceOf(pricing, row);
                /** Of a company; until they are known the public price does not stand in for them. */
                const amounts = price?.company?.lines[key];
                const inWay = obstacle?.reason !== EXTRAS_NOT_TAKEN && obstacle?.productIds.includes(id);
                const lowered = check.lowered[key];
                const notes = [
                  gone && x.gone,
                  soldOut && (row.taken ? x.taken : x.soldOut),
                  buyable && row.currency !== currency && x.foreign(row.currency),
                  !forCompany && !kept && priceChanged(row) && x.priceWas(moneyIn(row.was!.price, row.was!.currency)),
                  buyable && lowered !== undefined && x.lowered(lowered),
                  row.short !== undefined && a.short(row.short),
                  inWay && (obstacle!.reason === 'company_vat_unknown' ? y.obstacleLine : y.obstacle),
                ].filter(Boolean);
                return (
                  <CartLine
                    key={key}
                    name={name}
                    detail={detail}
                    shape="neutral"
                    image={line.image}
                    price={
                      !buyable || (forCompany && !amounts)
                        ? '—'
                        : !amounts
                          ? moneyIn(piece.price * line.quantity, piece.currency)
                          : amounts.netTotal === undefined
                            ? y.gross(money(amounts.total))
                            : y.net(money(amounts.netTotal))
                    }
                    note={
                      <div className="flex flex-col gap-1">
                        {buyable && !forCompany && <p className="type-small text-muted">{x.unit(moneyIn(piece.price, piece.currency))}</p>}
                        {buyable && amounts && <p className="type-small text-muted">{y.each(both(amounts.net, amounts.price))}</p>}
                        {buyable && amounts?.netTotal !== undefined && <p className="type-small text-muted">{y.lineGross(money(amounts.total))}</p>}
                        {buyable &&
                          [...inSetNotes(price?.inSets?.[key], s, money), ...loweredNotes(price?.lowered?.[key], s, money)].map((note) => (
                            <p key={note} className="type-small text-success">
                              {note}
                            </p>
                          ))}
                        {line.extras && <CartExtras line={line} of={[name, detail].filter(Boolean).join(', ')} priced={extrasOf(pricing, line)} money={money} remove={(extra) => removeOne(index, key, extra)} />}
                        <Link to={`/product/${encodeURIComponent(id)}`} aria-label={x.viewOf(full)} className="focus-ring w-fit rounded-sm type-small underline hover:text-accent">
                          {x.view}
                        </Link>
                        {notes.map((note) => (
                          <p key={String(note)} className="type-small text-warning">
                            {note}
                          </p>
                        ))}
                      </div>
                    }
                    quantity={
                      buyable ? (
                        <QuantityControl
                          label={x.quantityOf(full)}
                          value={line.quantity}
                          max={row.max}
                          onChange={(n) => {
                            check.forget(key);
                            (request?.setQuantity ?? setQuantity)(key, Math.min(n, row.max));
                          }}
                          refusal={(n) => (n === MAX_QUANTITY ? x.mostPerLine(n) : t.product.refusal(n))}
                          decreaseLabel={x.lessOf(full)}
                          increaseLabel={x.moreOf(full)}
                        />
                      ) : null
                    }
                    actions={
                      <Button variant="ghost" size="sm" data-remove aria-label={x.removeOf(full)} onClick={() => remove(index, key)}>
                        {x.remove}
                      </Button>
                    }
                  />
                );
              })}
            </ul>
          </div>
          <div className="flex flex-col gap-4">
            <OrderSummary
              title={x.summary}
              rows={[
                ...(price && (discounts.length > 0 || extrasTotal > 0) ? [{ label: x.sum, value: money(price.listTotal) }, ...discounts] : []),
                ...(extrasTotal > 0 ? [{ label: e.row, value: money(extrasTotal) }] : []),
                ...(price?.company?.net !== undefined && price.total === price.productsTotal ? [{ label: y.sumNet, value: money(price.company.net) }] : []),
                { label: x.delivery, value: x.deliveryLater, tone: 'muted' },
              ]}
              totalNote={price?.company && price.vat !== undefined && price.total === price.productsTotal ? c.vatIncluded(money(price.vat)) : undefined}
              totalLabel={forCompany ? y.sumGross : extrasTotal > 0 ? e.sumWith : price?.code ? k.sumWith : discounts.length > 0 ? s.sumWith : x.sum}
              total={price ? money(price.productsTotal + extrasTotal) : unknown ? (pricing.status === 'failed' ? '—' : k.counting) : money(sum)}
              footer={
                <div className="flex flex-col gap-4">
                  {forCompany ? (
                    <div aria-live="polite" className="flex flex-col gap-3">
                      <CompanyCartNotice pricing={pricing} cart={cart} refocus={() => heading.current?.focus()} />
                      <p className="type-small text-muted">
                        {y.noOffers} {!request && ownCode !== undefined && y.codeStays(ownCode)}
                      </p>
                    </div>
                  ) : (
                    <CodePanel pricing={pricing} currency={currency} />
                  )}
                  {blocked || refusedExtras || (obstacle && obstacle.productIds.length > 0) ? (
                    <div className="flex flex-col gap-2">
                      <p id="cart-blocked" className="type-small text-warning">
                        {blocked ? (request ? a.blocked : x.blocked) : refusedExtras ? e.blocked : y.blocked}
                      </p>
                      <Button size="lg" block disabled aria-describedby="cart-blocked">
                        {x.checkout}
                      </Button>
                    </div>
                  ) : (
                    <Link to={start} className={buttonClass({ variant: 'primary', size: 'lg' })}>
                      {x.checkout}
                    </Link>
                  )}
                </div>
              }
            />
          </div>
        </div>
      )}
    </div>
  );
}
