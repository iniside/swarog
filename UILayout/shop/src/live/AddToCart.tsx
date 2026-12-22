import { useState } from 'react';
import { Link } from 'react-router';
import { Button } from '@kovan/ds/components/Button';
import { QuantityControl } from '@kovan/ds/components/Choice';
import { useI18n, useText } from '../i18n/core';
import { addToCart, lineOf, MAX_LINES, MAX_QUANTITY } from './cart';
import type { Added } from './cart';
import { cartText } from './cartText';
import type { LiveFamily, LiveVariant } from './catalog';

/** The quantity and the button of the chosen variant. Mounted anew for each variant. */
export function AddToCart({ family, variant }: { family: LiveFamily; variant: LiveVariant }) {
  const { t } = useI18n();
  const x = useText(cartText);
  const [quantity, setQuantity] = useState(1);
  const [outcome, setOutcome] = useState<Added>();
  const max = Math.min(Math.max(0, variant.available), MAX_QUANTITY);
  // The stock can shrink while the page stays open.
  const asked = Math.min(quantity, Math.max(1, max));
  const words = (o: Added) => {
    if (o.kind === 'added') return o.capped ? x.capped(o.quantity) : x.added(o.quantity);
    if (o.kind === 'full') return x.full(o.quantity);
    if (o.kind === 'lines') return x.tooManyLines(MAX_LINES);
    if (o.kind === 'currency') return x.otherCurrency(o.held, variant.currency);
    return x.otherSource;
  };
  return (
    <div className="flex flex-col gap-2">
      <div className="flex flex-wrap items-start gap-3">
        {max > 0 && (
          <QuantityControl
            label={t.product.quantity}
            value={asked}
            max={max}
            onChange={setQuantity}
            refusal={(n) => (n === MAX_QUANTITY ? x.mostPerLine(n) : t.product.refusal(n))}
            decreaseLabel={t.product.less}
            increaseLabel={t.product.more}
          />
        )}
        <Button size="lg" disabled={max === 0} onClick={() => setOutcome(addToCart(lineOf(family, variant), asked, max))}>
          {t.product.add}
        </Button>
      </div>
      <p role="status" className={outcome && outcome.kind !== 'added' ? 'type-small text-warning' : 'type-small text-success'}>
        {outcome ? words(outcome) : ''}
      </p>
      {outcome && (
        <Link to="/cart" className="focus-ring inline-flex min-h-11 w-fit items-center rounded-sm type-small font-semibold underline hover:text-accent">
          {x.seeCart}
        </Link>
      )}
    </div>
  );
}
