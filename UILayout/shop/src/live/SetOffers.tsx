/** The product sets of a family's page: a card for each, a choice where a part takes several products, one press for all. */
import { useId, useState } from 'react';
import { Link } from 'react-router';
import { BundleCard } from '@kovan/ds/components/Bundle';
import { Button } from '@kovan/ds/components/Button';
import { Select } from '@kovan/ds/components/Field';
import { useI18n, useText } from '../i18n/core';
import { addEach, lineOf, MAX_LINES } from './cart';
import type { Refused } from './cart';
import { cartText } from './cartText';
import type { LiveFamily, LiveSet, LiveSetProduct, LiveVariant } from './catalog';
import { localized } from './family';
import { setText } from './setText';

function SetCard({ set, family, viewed }: { set: LiveSet; family: LiveFamily; viewed?: string }) {
  const { lang, moneyIn } = useI18n();
  const x = useText(setText);
  const cart = useText(cartText);
  const [picked, setPicked] = useState<Record<number, string>>({});
  /** What the last press did, shown while the same pieces are chosen. */
  const [outcome, setOutcome] = useState<{ pieces: string; refused: Refused[] }>();

  const axesOfProduct = (p: LiveSetProduct) => p.axes.map((a) => localized(a.valueLabel, lang, a.value)).join(' · ');
  const nameOf = (p: LiveSetProduct) => {
    const title = p.axes.length === 0 && p.familyId === family.id && family.variants.length > 1 ? family.variants.find((v) => v.id === p.productId)?.title : undefined;
    return [localized(p.names, lang, p.name), title ?? axesOfProduct(p)].filter(Boolean).join(', ');
  };

  const chosen = set.parts.map((products, n) => {
    const followed = products.find((p) => p.productId === viewed);
    const product = followed ?? products.find((p) => p.productId === picked[n]) ?? products.find((p) => p.familyId === family.id) ?? products[0]!;
    return { n, products, product, followed: followed !== undefined };
  });
  const pieces = chosen.map((c) => c.product.productId).join(' ');
  const apart = chosen.reduce((sum, c) => sum + c.product.price, 0);
  const together = chosen.reduce((sum, c) => sum + c.product.setPrice, 0);
  const names = chosen.map((c) => nameOf(c.product)).join('; ');

  const lineFor = (p: LiveSetProduct) => {
    const variant = p.familyId === family.id ? family.variants.find((v) => v.id === p.productId) : undefined;
    if (variant) return lineOf(family, variant);
    const { productId, familyId, name, names, axes, price } = p;
    // A set is of one source and one currency, those of the family it is told with.
    return { productId, familyId, name, names, axes, image: p.image?.path, price, currency: set.currency, source: family.source };
  };
  const add = () => setOutcome({ pieces, refused: addEach(chosen.map((c) => ({ item: lineFor(c.product), available: c.product.available }))) });

  const why = ({ productId, outcome: o }: Refused) => {
    const name = nameOf(chosen.find((c) => c.product.productId === productId)!.product);
    if (o.kind === 'full') return x.noMore(name, o.quantity);
    if (o.kind === 'lines') return x.noLine(name, MAX_LINES);
    if (o.kind === 'currency') return x.noCurrency(name, o.held);
    return x.noSource(name);
  };
  const shown = outcome?.pieces === pieces ? outcome : undefined;
  const choosable = chosen.filter((c) => !c.followed && c.products.length > 1);

  return (
    <BundleCard
      title={localized(set.name, lang, set.id)}
      blurb={localized(set.text, lang) || undefined}
      pieces={chosen.map(({ product, followed }) => ({
        key: product.productId,
        name: nameOf(product),
        shape: 'neutral',
        image: product.image?.path,
        current: followed,
        note: product.available <= 3 ? x.left(Math.max(0, product.available)) : followed ? x.viewing : undefined,
      }))}
      choices={
        (choosable.length > 0 || !chosen.some((c) => c.followed)) && (
          <div className="flex flex-col gap-3">
            {!chosen.some((c) => c.followed) && <p className="type-small text-muted">{x.notViewed}</p>}
            {choosable.map(({ n, products, product }) => (
              <Select
                key={n}
                label={x.choose(n + 1)}
                value={product.productId}
                onChange={(event) => setPicked((before) => ({ ...before, [n]: event.target.value }))}
                options={labelled(products, (p) => `${nameOf(p)} (${moneyIn(p.price, set.currency)})`)}
              />
            ))}
          </div>
        )
      }
      listPrice={moneyIn(apart, set.currency)}
      listLabel={x.apart}
      price={moneyIn(together, set.currency)}
      priceLabel={x.together}
      saving={x.saving(moneyIn(apart - together, set.currency), set.percent)}
      action={
        <Button variant="primary" onClick={add}>
          {x.addSet(chosen.length)}
        </Button>
      }
      footnote={
        <div className="flex flex-col gap-1">
          <p className="type-caption text-muted">{x.addsOne(names)}</p>
          <div role="status" className={shown?.refused.length ? 'type-small text-warning' : 'type-small text-success'}>
            {shown && (shown.refused.length === 0 ? <p>{x.setAdded(names)}</p> : [x.nothingAdded, ...shown.refused.map(why)].map((line) => <p key={line}>{line}</p>))}
          </div>
          {shown && (
            <Link to="/cart" className="focus-ring inline-flex min-h-11 w-fit items-center rounded-sm type-small font-semibold underline hover:text-accent">
              {cart.seeCart}
            </Link>
          )}
        </div>
      }
    />
  );
}

/** Options of a part; products that would read the same are numbered apart. */
function labelled(products: LiveSetProduct[], labelOf: (p: LiveSetProduct) => string) {
  const seen = new Map<string, number>();
  return products.map((p) => {
    const label = labelOf(p);
    const nth = (seen.get(label) ?? 0) + 1;
    seen.set(label, nth);
    return { value: p.productId, label: nth === 1 ? label : `${label} #${nth}` };
  });
}

/** Nothing at all without a set. The part that holds the viewed product follows the variant chosen on the page. */
export function SetOffers({ family, viewed }: { family: LiveFamily; viewed?: LiveVariant }) {
  const x = useText(setText);
  const head = useId();
  if (family.sets.length === 0) return null;
  return (
    <section aria-labelledby={head} className="flex flex-col gap-4">
      <div className="flex flex-col gap-1">
        <h2 id={head} className="type-heading">
          {x.offers}
        </h2>
        <p className="type-body text-muted">{x.offersLead}</p>
      </div>
      <div className="grid gap-4 lg:grid-cols-2">
        {family.sets.map((set) => (
          <SetCard key={set.id} set={set} family={family} viewed={viewed?.id} />
        ))}
      </div>
    </section>
  );
}
