import { useState } from 'react';
import { Link } from 'react-router';
import { Button } from '@kovan/ds/components/Button';
import { QuantityControl } from '@kovan/ds/components/Choice';
import { useI18n, useText } from '../i18n/core';
import { addToCart, extraOf, lineOf, MAX_LINES, MAX_QUANTITY } from './cart';
import type { Added } from './cart';
import { cartText } from './cartText';
import type { LiveFamily, LiveVariant } from './catalog';
import { useCompany } from './company';
import { ExtrasPicker, isMissing, textFieldId } from './ExtrasPicker';
import type { ChosenExtras } from './ExtrasPicker';

/** The extras, the quantity and the button of the chosen variant. Mounted anew for each variant, while `extras`, what was chosen of them, stays with the page. */
export function AddToCart({ family, variant, extras, onExtras }: { family: LiveFamily; variant: LiveVariant; extras: ChosenExtras; onExtras: (extras: ChosenExtras) => void }) {
  const { t } = useI18n();
  const x = useText(cartText);
  const [quantity, setQuantity] = useState(1);
  const [outcome, setOutcome] = useState<Added>();
  const [tried, setTried] = useState(false);
  const { companyId } = useCompany();
  // Nothing for a company takes extras.
  const offered = companyId === undefined ? family.extras.filter((extra) => extra.productIds.includes(variant.id) && extra.currency === variant.currency) : [];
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
  const add = () => {
    const wanted = offered.filter(({ key }) => extras[key] !== undefined);
    const missing = wanted.find((extra) => isMissing(extra, extras));
    setTried(missing !== undefined);
    if (missing) {
      setOutcome(undefined);
      document.getElementById(textFieldId(missing.key))?.focus();
      return;
    }
    const line = { ...lineOf(family, variant), ...(wanted.length > 0 && { extras: wanted.map((extra) => extraOf(extra, extras[extra.key])) }) };
    setOutcome(addToCart(line, asked, max));
  };
  return (
    <div className="flex flex-col gap-2">
      {max > 0 && offered.length > 0 && <ExtrasPicker offered={offered} chosen={extras} onChange={onExtras} tried={tried} />}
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
        <Button size="lg" disabled={max === 0} onClick={add}>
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
