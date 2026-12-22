import { useEffect, useLayoutEffect, useRef } from 'react';
import { Link } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { QuantityControl } from '@kovan/ds/components/Choice';
import { CartLine, OrderSummary } from '@kovan/ds/components/Commerce';
import { Empty } from '../app/StateView';
import { useI18n, useText } from '../i18n/core';
import { MAX_QUANTITY, removeLine, setQuantity, useCart } from './cart';
import type { CartLine as Line } from './cart';
import { cartText } from './cartText';
import { localized } from './family';
import { useCartCheck } from './useCartCheck';

export function CartPage() {
  const { t, lang, moneyIn } = useI18n();
  const x = useText(cartText);
  const lines = useCart((s) => s.lines);
  const check = useCartCheck();
  /** The price this page first drew for a line: what a change is measured from. */
  const seen = useRef(new Map<string, { price: number; currency: string }>());
  const page = useRef<HTMLDivElement>(null);
  const heading = useRef<HTMLHeadingElement>(null);
  /** The place of a removed line, until focus has moved to what took it. */
  const removedAt = useRef<number>(undefined);

  useEffect(() => {
    const before = document.title;
    document.title = `${x.cart} · ${before}`;
    return () => {
      document.title = before;
    };
  }, [x.cart]);

  useLayoutEffect(() => {
    const at = removedAt.current;
    if (at === undefined) return;
    removedAt.current = undefined;
    const buttons = page.current?.querySelectorAll<HTMLButtonElement>('[data-remove]');
    const next = buttons?.[Math.min(at, buttons.length - 1)];
    (next ?? heading.current)?.focus();
  }, [lines]);

  const rows = lines.map((line) => {
    if (!seen.current.has(line.productId)) seen.current.set(line.productId, { price: line.price, currency: line.currency });
    const answer = check.answers.get(line.productId);
    const gone = check.asked.has(line.productId) && !answer?.onSale;
    const soldOut = !gone && answer !== undefined && answer.available <= 0;
    return {
      line,
      gone,
      soldOut,
      price: answer?.price ?? line.price,
      currency: answer?.currency ?? line.currency,
      was: answer && !gone && !soldOut ? seen.current.get(line.productId)! : undefined,
      max: Math.min(answer && answer.available > 0 ? answer.available : MAX_QUANTITY, MAX_QUANTITY),
    };
  });
  // One order takes one currency: that of the first line that can be bought.
  const currency = (rows.find((row) => !row.gone && !row.soldOut) ?? rows[0])?.currency;
  const counted = rows.filter((row) => !row.gone && !row.soldOut && row.currency === currency);
  const sum = counted.reduce((total, row) => total + row.price * row.line.quantity, 0);

  const priceChanged = (row: (typeof rows)[number]) => row.was !== undefined && (row.was.price !== row.price || row.was.currency !== row.currency);
  const changed = rows.some((row) => row.gone || row.soldOut || priceChanged(row) || check.lowered[row.line.productId] !== undefined);
  const status = check.status === 'checking' ? x.checking : check.status === 'failed' ? x.checkFailed : changed ? x.checkedChanged : x.checked;

  const detail = (line: Line) =>
    [...line.axes.map((a) => `${localized(a.axisLabel, lang, a.axis)}: ${localized(a.valueLabel, lang, a.value)}`), line.variant].filter(Boolean).join(' · ');

  const remove = (index: number, productId: string) => {
    removedAt.current = index;
    seen.current.delete(productId);
    check.forget(productId);
    removeLine(productId);
  };

  return (
    <div ref={page} className="flex flex-col gap-8">
      <h1 ref={heading} tabIndex={-1} className="focus-ring w-fit type-display-xl">
        {x.cart}
      </h1>
      {lines.length === 0 ? (
        <Empty
          title={x.emptyTitle}
          body={x.emptyBody}
          action={
            <Link to="/products" className={buttonClass({ variant: 'primary', size: 'lg' })}>
              {x.browse}
            </Link>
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
                const name = localized(line.names, lang, line.name);
                const buyable = !gone && !soldOut;
                const lowered = check.lowered[id];
                const notes = [
                  gone && x.gone,
                  soldOut && x.soldOut,
                  buyable && row.currency !== currency && x.foreign(row.currency),
                  priceChanged(row) && x.priceWas(moneyIn(row.was!.price, row.was!.currency)),
                  buyable && lowered !== undefined && x.lowered(lowered),
                ].filter(Boolean);
                return (
                  <CartLine
                    key={id}
                    name={name}
                    detail={detail(line)}
                    shape="neutral"
                    image={line.image}
                    price={buyable ? moneyIn(row.price * line.quantity, row.currency) : '—'}
                    note={
                      <div className="flex flex-col gap-1">
                        {buyable && <p className="type-small text-muted">{x.unit(moneyIn(row.price, row.currency))}</p>}
                        <Link to={`/product/${encodeURIComponent(id)}`} aria-label={x.viewOf(name)} className="focus-ring w-fit rounded-sm type-small underline hover:text-accent">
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
                          label={x.quantityOf(name)}
                          value={line.quantity}
                          max={row.max}
                          onChange={(n) => {
                            check.forget(id);
                            setQuantity(id, Math.min(n, row.max));
                          }}
                          refusal={(n) => (n === MAX_QUANTITY ? x.mostPerLine(n) : t.product.refusal(n))}
                          decreaseLabel={x.lessOf(name)}
                          increaseLabel={x.moreOf(name)}
                        />
                      ) : null
                    }
                    actions={
                      <Button variant="ghost" size="sm" data-remove aria-label={x.removeOf(name)} onClick={() => remove(index, id)}>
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
              rows={[{ label: x.delivery, value: x.deliveryLater, tone: 'muted' }]}
              totalLabel={x.sum}
              total={moneyIn(sum, currency!)}
              // Step 6 puts the button to checkout here, as the summary's `footer`.
            />
          </div>
        </div>
      )}
    </div>
  );
}
