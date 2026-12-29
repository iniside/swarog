/** What the pages show about buying for a company: the choice, its notices, and the amounts net first. */
import { Button } from '@kovan/ds/components/Button';
import { Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { Select } from '@kovan/ds/components/Field';
import { Price } from '@kovan/ds/components/Product';
import { SpecTable } from '@kovan/ds/components/ProductDetail';
import { useI18n, useText } from '../i18n/core';
import { useAsync } from '../lib/useAsync';
import { useAccount } from './account/session';
import { chooseCompany, companyLabel, loadCompanies, useBuying, useCompany } from './company';
import { COMPANY_OVER_LIMIT, companyPrice, problemOf } from './companyPrices';
import type { CompanyProblem } from './companyPrices';
import { companyText } from './companyText';
import { extrasText } from './extrasText';
import { EXTRAS_NOT_TAKEN } from './quote';
import type { CartPrice, OrderLimit } from './quote';
import { RequestNotice } from './RequestNotice';
import { useRequestOrder } from './requestOrder';
import type { Pricing } from './useCartPricing';
import { lineName } from './useCartRows';
import type { CartRows } from './useCartRows';

/** An amount for a company: net first, the gross beside it. Without a known net only the gross, named so. */
export function useNetGross(currency: string | undefined) {
  const x = useText(companyText);
  const { moneyIn } = useI18n();
  return (net: number | undefined, gross: number) => {
    const named = x.gross(moneyIn(gross, currency!));
    return net === undefined ? named : `${x.net(moneyIn(net, currency!))} (${named})`;
  };
}

/** The limit of the buyer, what `price` comes to when that is over it, and what they can do. */
export function useOverLimit() {
  const x = useText(companyText);
  const { moneyIn } = useI18n();
  return (limit: OrderLimit, price: CartPrice | undefined) => {
    const known = x.limitIs(moneyIn(limit.amount, limit.currency));
    if (price && price.currency !== limit.currency) return [known, x.otherCurrency(price.currency), x.limitWaysCurrency].join(' ');
    const net = price?.company?.net;
    return [known, net !== undefined && net > limit.amount && (price!.delivery === undefined ? x.comesToBare : x.comesTo)(moneyIn(net, price!.currency)), x.limitWays].filter(Boolean).join(' ');
  };
}

/** Shown only to a customer who may buy for a company. */
export function HeaderCompany() {
  const x = useText(companyText);
  const { companies, companyId, company } = useCompany();
  if (companies.length === 0 && companyId === undefined) return null;
  return (
    <Select
      label={x.buyFor}
      hideLabel
      className="w-56"
      value={companyId ?? ''}
      onChange={(event) => chooseCompany(event.target.value || undefined)}
      options={[
        { value: '', label: x.forMe },
        ...(companyId !== undefined && !company ? [{ value: companyId, label: x.chosenUnread }] : []),
        ...companies.map((one) => ({ value: one.id, label: companyLabel(one, companies) })),
      ]}
    />
  );
}

const ForMe = () => {
  const x = useText(companyText);
  return (
    <Button variant="secondary" size="sm" onClick={() => chooseCompany(undefined)}>
      {x.buyForMe}
    </Button>
  );
};

/** Says, on whichever page, what changed the choice without the customer or why the company is not known. */
export function CompanyNotice() {
  const x = useText(companyText);
  const { notice, read, companyId, company } = useCompany();
  const close = (
    <Button variant="ghost" size="sm" onClick={() => useBuying.setState({ notice: undefined })}>
      {x.dismiss}
    </Button>
  );
  // The live region is always there, so what appears in it is read out.
  return (
    <div aria-live="polite">
      {notice === 'gone' ? (
        <Banner className="mb-6" tone="warning" title={x.gone} action={close}>
          {x.goneBody}
        </Banner>
      ) : notice === 'elsewhere' ? (
        <Banner className="mb-6" tone="info" title={companyId === undefined ? x.elsewhereMe : x.elsewhere(company?.name ?? x.chosenUnread)} action={close} />
      ) : null}
      {companyId !== undefined && read === 'failed' && (
        <Banner
          className="mb-6"
          tone="warning"
          title={x.unread}
          action={
            <div className="flex flex-wrap gap-2">
              <Button variant="secondary" size="sm" onClick={() => void loadCompanies()}>
                {x.retry}
              </Button>
              <ForMe />
            </div>
          }
        >
          {x.unreadBody}
        </Banner>
      )}
    </div>
  );
}

/** Whose purchase the cart and the checkout are; nothing for a private one. */
export function BuyingFor() {
  const x = useText(companyText);
  const { company } = useCompany();
  return company ? (
    <p className="flex flex-col">
      <span className="font-semibold">{x.buyingFor(company.name)}</span>
      {company.taxNumber && <span className="type-small text-muted">{x.taxNumber(company.taxNumber)}</span>}
    </p>
  ) : null;
}

/** For a page of public prices. */
export function PublicPricesNote() {
  const x = useText(companyText);
  const { companyId, company } = useCompany();
  return companyId === undefined ? null : <p className="type-small text-muted">{x.publicPrices(company?.name ?? x.theCompany)}</p>;
}

export function Problem({ problem, retry }: { problem: CompanyProblem; retry: () => void }) {
  const x = useText(companyText);
  const request = useRequestOrder();
  const [title, body] = x.problem[problem];
  return (
    <Banner
      tone="warning"
      title={title!}
      action={
        <div className="flex flex-wrap gap-2">
          <Button variant="secondary" size="sm" onClick={retry}>
            {x.retry}
          </Button>
          {!request && (problem === 'notAllowed' || problem === 'unsupported') && <ForMe />}
        </div>
      }
    >
      {body}
    </Banner>
  );
}

/** Why the cart has no price of the company, or cannot be ordered for it. `refocus` takes the focus of a button that goes away. */
export function CompanyCartNotice({ pricing, cart, refocus }: { pricing: Pricing; cart: CartRows; refocus: () => void }) {
  const x = useText(companyText);
  const e = useText(extrasText);
  const { lang } = useI18n();
  const overLimit = useOverLimit();
  const request = useRequestOrder();
  const { problem, obstacle } = pricing;
  if (problem) {
    return (
      <Problem
        problem={problem}
        retry={() => {
          refocus();
          pricing.again();
        }}
      />
    );
  }
  const notice = request && <RequestNotice pricing={pricing} refocus={refocus} />;
  if (!obstacle || (notice && obstacle.reason === COMPANY_OVER_LIMIT)) return notice ?? null;
  if (obstacle.reason === COMPANY_OVER_LIMIT) {
    return (
      <Banner
        tone="warning"
        title={x.overLimit}
        action={
          <Button
            variant="secondary"
            size="sm"
            onClick={() => {
              refocus();
              pricing.again();
            }}
          >
            {x.checkAgain}
          </Button>
        }
      >
        {obstacle.limit ? overLimit(obstacle.limit, pricing.price) : x.refused.company_over_limit}
      </Banner>
    );
  }
  if (obstacle.reason === EXTRAS_NOT_TAKEN) {
    return (
      <>
        {notice}
        <Banner tone="warning" title={e.company}>
          {e.companyBody}
        </Banner>
      </>
    );
  }
  const names = cart.rows.filter((row) => obstacle.productIds.includes(row.line.productId)).map((row) => lineName(row.line, lang));
  const known = obstacle.reason === 'company_vat_unknown';
  return (
    <>
      {notice}
      <Banner tone="warning" title={x.obstacle}>
        {[known && names.length > 0 && x.obstacleLines(names.join('; ')), known && obstacle.delivery && x.obstacleDelivery].filter(Boolean).join(' ') || x.obstacleOther}
      </Banner>
    </>
  );
}

/** The price of a product for the chosen company, with its breaks. Until it is known no other price stands in for it. */
export function CompanyOffer({ companyId, productId }: { companyId: string; productId: string }) {
  const x = useText(companyText);
  const { userId } = useAccount();
  const read = useAsync(() => companyPrice(companyId, productId, userId), [companyId, productId, userId]);
  const both = useNetGross(read.status === 'ready' ? read.data.currency : undefined);
  const { moneyIn } = useI18n();
  if (read.status === 'loading') return <Skeleton className="h-12 w-48" label={x.priceLoading} />;
  if (read.status === 'error') return <Problem problem={problemOf(read.error)} retry={read.reload} />;
  const { currency, breaks } = read.data;
  const { price, net } = breaks[0]!;
  const gross = x.gross(moneyIn(price, currency));
  return (
    <>
      <Price size="lg" amount={net === undefined ? gross : x.net(moneyIn(net, currency))} secondary={net === undefined ? undefined : gross} />
      {breaks.length > 1 && (
        <section aria-label={x.breaks} className="flex flex-col gap-2">
          <h2 className="type-title">{x.breaks}</h2>
          <SpecTable caption={x.breaks} rows={breaks.map((one) => ({ label: x.from(one.least), value: both(one.net, one.price) }))} />
          <p className="type-small text-muted">{x.breaksBody}</p>
        </section>
      )}
      {net === undefined && <p className="type-small text-warning">{x.noVat}</p>}
      <p className="type-small text-muted">{x.noOffers}</p>
    </>
  );
}
