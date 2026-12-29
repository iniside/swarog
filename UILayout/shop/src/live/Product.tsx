import { useEffect, useState } from 'react';
import { Link, useLocation, useNavigate, useParams } from 'react-router';
import { buttonClass } from '@kovan/ds/components/Button';
import { Badge, Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { Price, StockIndicator, VariantPicker } from '@kovan/ds/components/Product';
import { SpecTable } from '@kovan/ds/components/ProductDetail';
import { Icon } from '@kovan/ds/icons';
import { ApiError } from '../api/error';
import { Empty, StateView } from '../app/StateView';
import { useStock } from '../features/stock';
import { useI18n, useText } from '../i18n/core';
import { percentOff } from '../lib/reduction';
import { BuyChoice } from '../features/subscribe/BuyChoice';
import { AddToCart } from './AddToCart';
import type { ChosenExtras } from './ExtrasPicker';
import { ProductAlerts } from './ProductAlerts';
import { useCompany } from './company';
import { CompanyOffer } from './CompanyParts';
import type { LiveFamily, LiveVariant } from './catalog';
import { axesOf, localized, preferred } from './family';
import type { Axis } from './family';
import { Gallery } from './Gallery';
import { HeartButton } from './Heart';
import { ReviewsSection } from './ReviewsSection';
import { SetOffers } from './SetOffers';
import { subscribePage } from './subscribing';
import { liveText } from './text';
import { useOffers } from './useOffers';
import { useFamily } from './useFamily';

/** No axis value holds a control character, so this checks none. */
const NOTHING_CHOSEN = '\n';

/** The price, stock and VAT of the chosen variant. */
function Offer({ variant }: { variant: LiveVariant }) {
  const { t, lang, moneyIn } = useI18n();
  const x = useText(liveText);
  const level = useStock()(Math.max(0, variant.available));
  const { companyId } = useCompany();
  const off = percentOff(variant.price, variant.lowestPrice);
  const percent = new Intl.NumberFormat(lang === 'pl' ? 'pl-PL' : 'en-GB', { style: 'percent', maximumFractionDigits: 2 });
  return (
    <>
      {companyId !== undefined ? (
        // Mounted anew for each, so one company's price is never drawn for another.
        <CompanyOffer key={`${companyId} ${variant.id}`} companyId={companyId} productId={variant.id} />
      ) : (
        <>
          {off ? (
            <Badge tone="danger" className="w-fit">
              −{off}%
            </Badge>
          ) : null}
          <Price
            size="lg"
            amount={moneyIn(variant.price, variant.currency)}
            reduction={off === undefined ? undefined : { lowest: moneyIn(variant.lowestPrice!, variant.currency), label: t.product.lowestBefore, current: t.product.priceNow }}
          />
        </>
      )}
      {variant.vatRateBp !== undefined && <p className="type-caption text-muted">{x.vat(percent.format(variant.vatRateBp / 10_000))}</p>}
      <StockIndicator tone={level.tone} label={level.label} />
    </>
  );
}

function Picker({ family, chosen, onChoose }: { family: LiveFamily; chosen?: LiveVariant; onChoose: (id: string) => void }) {
  const { t, lang } = useI18n();
  const x = useText(liveText);
  const axes = axesOf(family.variants, chosen, lang, x.noValue);
  const notes = { available: undefined, soldOut: t.product.out, elsewhere: x.elsewhere };
  // Without axes there is nothing to name the variants by but their titles.
  const groups: Axis[] =
    axes.length > 0
      ? axes
      : [
          {
            axis: '',
            label: x.variant,
            chosen: chosen?.id,
            choices: family.variants.map((v) => ({ value: v.id, label: v.title, state: v.available > 0 ? 'available' : 'soldOut', target: v.id })),
          },
        ];
  return groups.map((group) => (
    <VariantPicker
      key={group.axis}
      // Two axes can read the same, and radios of one name are one group.
      name={`axis-${group.axis}`}
      className="min-w-0"
      label={group.label}
      value={group.chosen ?? NOTHING_CHOSEN}
      unavailableLabel={t.product.unavailable}
      // Every choice can be taken: a sold-out variant has a page, and a missing combination leads to the nearest one.
      options={group.choices.map((choice) => ({ value: choice.value, label: choice.label, available: true, note: notes[choice.state] }))}
      onChange={(value) => onChoose(group.choices.find((choice) => choice.value === value)!.target)}
    />
  ));
}

function Details({ family, id }: { family: LiveFamily; id: string }) {
  const { t, lang } = useI18n();
  const x = useText(liveText);
  const { search } = useLocation();
  const { companyId } = useCompany();
  const navigate = useNavigate();
  const [extras, setExtras] = useState<ChosenExtras>({});
  const asFamily = id === family.id && !family.variants.some((v) => v.id === id);
  const chosen = asFamily ? preferred(family.variants) : family.variants.find((v) => v.id === id);
  // Replaced, not pushed: arrow keys walk a radio group, and each step must not become history.
  const choose = (variant: string) => navigate({ pathname: `/product/${encodeURIComponent(variant)}`, search }, { replace: true });

  // A link by the family's id comes to name the variant it shows.
  const named = asFamily ? chosen?.id : undefined;
  useEffect(() => {
    if (named) void choose(named);
  }, [named]);

  // Nothing is subscribed to for a company.
  const offer = useOffers(companyId === undefined ? family.variants.map((v) => v.id) : []).find((one) => one.productId === chosen?.id);

  const name = localized(family.names, lang, family.name);
  useEffect(() => {
    const before = document.title;
    document.title = `${name} · ${before}`;
    return () => {
      document.title = before;
    };
  }, [name]);

  // With no variant chosen, no variant's words stand in for the family's.
  const description = localized(family.description, lang) || (chosen ? localized(chosen.localDescription, lang, chosen.description) : '');
  const category = localized(family.category, lang);
  const badge = localized(family.badge, lang);
  const tagline = localized(family.tagline, lang);
  const care = localized(family.care, lang);
  const specs = family.specs.map((row) => ({ label: localized(row.label, lang), value: localized(row.value, lang) })).filter((row) => row.label && row.value);
  const tags = family.tags.map((tag) => localized(tag, lang)).filter(Boolean);
  const gone = !chosen && family.variants.length > 0;
  // A variant no longer sold keeps its review readable and deletable, though none is written for it.
  const reviewed = chosen?.id ?? (id === family.id ? undefined : id);
  return (
    <>
      <article className="grid grid-cols-1 gap-8 md:grid-cols-2">
        <Gallery of={chosen?.id ?? ''} media={chosen?.media ?? []} name={name} />
        <div className="flex min-w-0 flex-col gap-4 wrap-break-word">
          {category && <p className="type-caption text-muted uppercase">{category}</p>}
          {badge && <Badge className="w-fit">{badge}</Badge>}
          <h1 className="type-display-lg">{name}</h1>
          {tagline && <p className="type-body-lg">{tagline}</p>}
          {tags.length > 0 && (
            <ul aria-label={x.tags} className="flex flex-wrap gap-2">
              {tags.map((tag, n) => (
                <li key={n}>
                  <Badge tone="neutral">{tag}</Badge>
                </li>
              ))}
            </ul>
          )}
          <div aria-live="polite" className="flex flex-col gap-2">
            {chosen && <Offer variant={chosen} />}
            {gone && (
              <Banner tone="warning" title={x.goneTitle}>
                {x.goneBody}
              </Banner>
            )}
            {family.variants.length === 0 && <StockIndicator tone="neutral" label={x.notOnSale} />}
          </div>
          {(family.variants.length > 1 || gone) && <Picker family={family} chosen={chosen} onChoose={choose} />}
          {chosen && (
            <BuyChoice offer={offer} soldOut={chosen.available <= 0} to={(rhythm, quantity) => subscribePage(chosen.id, { rhythm, quantity })}>
              <AddToCart key={chosen.id} family={family} variant={chosen} extras={extras} onExtras={setExtras} />
            </BuyChoice>
          )}
          {chosen && <ProductAlerts variant={chosen} name={name} />}
          {reviewed && <HeartButton target={{ familyId: family.id, productId: reviewed, productIds: [reviewed, ...family.variants.map((v) => v.id)] }} name={name} />}
          {description && <p className="max-w-prose whitespace-pre-line type-body-lg text-muted">{description}</p>}
          {specs.length > 0 && (
            <section className="flex flex-col gap-2">
              <h2 className="type-heading">{t.product.specs}</h2>
              <SpecTable caption={t.product.specs} rows={specs} />
            </section>
          )}
          {care && (
            <section className="flex flex-col gap-2">
              <h2 className="type-heading">{t.product.care}</h2>
              <p className="max-w-prose whitespace-pre-line">{care}</p>
            </section>
          )}
        </div>
      </article>
      {companyId === undefined && <SetOffers family={family} viewed={chosen} />}
    {reviewed && <ReviewsSection key={family.id} family={family} productId={reviewed} canWrite={chosen !== undefined} />}
    </>
  );
}

export function Product() {
  const { id = '' } = useParams();
  const { t } = useI18n();
  const x = useText(liveText);
  // The listing's filters ride along in the address, so the way back keeps them.
  const { search } = useLocation();
  const listing = { pathname: '/products', search };
  const state = useFamily(id);
  const unknown = state.status === 'error' && state.error instanceof ApiError && state.error.kind === 'NotFound';
  return (
    <div className="flex flex-col gap-6">
      <Link to={listing} className="focus-ring inline-flex min-h-11 w-fit items-center gap-2 rounded-sm type-small font-semibold hover:text-accent">
        <Icon name="chevronLeft" size="sm" />
        {t.nav.all}
      </Link>
      {unknown ? (
        <Empty
          illustration="no-results"
          title={x.noProductTitle}
          body={x.noProductBody}
          action={
            <Link to={listing} className={buttonClass({ variant: 'primary', size: 'md' })}>
              {t.nav.all}
            </Link>
          }
        />
      ) : (
        <StateView state={state} reload={state.reload} skeleton={<Skeleton className="h-96 w-full" />}>
          {(family) => <Details key={family.id} family={family} id={id} />}
        </StateView>
      )}
    </div>
  );
}
