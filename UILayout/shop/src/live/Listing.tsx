import { useEffect, useState } from 'react';
import { useSearchParams } from 'react-router';
import { Button } from '@kovan/ds/components/Button';
import { Banner, Rating } from '@kovan/ds/components/Feedback';
import { Price } from '@kovan/ds/components/Product';
import { Icon } from '@kovan/ds/icons';
import { Empty, GridSkeleton } from '../app/StateView';
import { DidYouMean, FilterDrawer, LoadMore, SortSelect } from '../features/browse/PlainFilters';
import { ShopCard } from '../features/ShopCard';
import { useI18n, useText } from '../i18n/core';
import { browseText } from '../i18n/browse';
import { percentOff } from '../lib/reduction';
import { PublicPricesNote } from './CompanyParts';
import { placed, summary } from './cards';
import { HeartIcon } from './Heart';
import type { LiveCard } from './catalog';
import { localized } from './family';
import { ActiveFilters, FilterPanel } from './ListingFilters';
import { oneDecimal, reviewText, spokenAverage } from './reviewText';
import { hasFilters, readQuestion, unfiltered, writeQuestion } from './question';
import type { Question, SortKey } from './question';
import { SearchBox } from './SearchBox';
import { liveText } from './text';
import { useListing } from './useListing';

function Card({ card, search }: { card: LiveCard; search: string }) {
  const { t, lang, moneyIn } = useI18n();
  const reviews = useText(reviewText);
  const average = card.rating && card.rating.averageHundredths / 100;
  const { prices, target, stock } = placed(card);
  // A card with prices in two currencies announces no reduction: there is one place for it.
  const only = prices.length === 1 ? prices[0]! : undefined;
  const off = only && percentOff(only.price, only.lowestPrice);
  const reduction = off === undefined ? undefined : { lowest: moneyIn(only!.lowestPrice!, only!.currency), label: t.product.lowestBefore, current: t.product.priceNow };
  return (
    <ShopCard
      to={`/product/${encodeURIComponent(target.id)}${search && `?${search}`}`}
      name={localized(card.names, lang, card.name)}
      subtitle={summary(localized(card.tagline, lang))}
      badge={off ? `−${off}%` : localized(card.badge, lang) || undefined}
      shape="neutral"
      image={card.image && { src: card.image.path, alt: localized(card.image.alt, lang, localized(card.names, lang, card.name)) }}
      price={
        <>
          {card.rating ? <Rating className="self-start" value={average!} shown={oneDecimal(lang, average!)} count={card.rating.count} label={reviews.average(spokenAverage(lang, average!), card.rating.count)} /> : null}
          <Price
            amount={prices.map(({ price, currency: code, from }) => (from ? `${t.product.from} ${moneyIn(price, code)}` : moneyIn(price, code))).join(' / ')}
            reduction={reduction}
          />
        </>
      }
      stock={stock}
      actions={<HeartIcon target={{ familyId: card.id, productId: target.id, productIds: card.variants.map((v) => v.id) }} name={localized(card.names, lang, card.name)} />}
    />
  );
}

export function Listing() {
  const { t } = useI18n();
  const x = useText(liveText);
  const text = useText(browseText).list;
  const [params, setParams] = useSearchParams();
  const question = readQuestion(params);
  const search = writeQuestion(question).toString();
  const { status, shown, more, loadMore, retry, refused } = useListing(search);
  const [drawer, setDrawer] = useState(false);
  // Each change is a history entry of its own, so back undoes it.
  const ask = (next: Question) => {
    const wanted = writeQuestion(next);
    if (wanted.toString() !== search) setParams(wanted);
  };

  // A server that knows no reviews refuses their order and drops their filter without a word: both
  // leave the address, so it says what is shown.
  const orderRefused = refused && question.sort === 'rating';
  const filterDropped = shown?.search === search && question.stars !== undefined && shown.cards.some((card) => !card.rating);
  useEffect(() => {
    if (!orderRefused && !filterDropped) return;
    setParams(writeQuestion({ ...question, stars: undefined, sort: orderRefused ? undefined : question.sort }), { replace: true });
  }, [orderRefused, filterDropped]);

  const facets = shown?.facets;
  // An answer that counted stars comes from a server that can also order by them.
  const byRating = question.sort === 'rating' || Boolean(facets?.stars.length);
  const total = facets?.total ?? shown?.cards.length ?? 0;
  const none = status === 'ready' && shown!.cards.length === 0 && shown!.cursor === '';
  const narrowed = hasFilters(question);
  const bare = none && !narrowed && !question.query;
  const filters = { question, facets, onChange: ask };

  return (
    <div className="flex flex-col gap-6">
      <h1 className="type-display-xl">{t.nav.all}</h1>
      <PublicPricesNote />
      <SearchBox />
      <div className="grid gap-8 lg:grid-cols-4">
        <aside className="hidden lg:col-span-1 lg:block">{bare ? null : <FilterPanel {...filters} />}</aside>
        <div className="flex min-w-0 flex-col gap-4 lg:col-span-3">
          <div className="flex flex-wrap items-end justify-between gap-4">
            <div className="flex flex-wrap items-center gap-3">
              <Button variant="secondary" className="lg:hidden" iconStart={<Icon name="filter" size="sm" />} onClick={() => setDrawer(true)}>
                {text.filtersButton([question.category, question.currency, question.stock || undefined, question.stars, ...question.axes].filter(Boolean).length)}
              </Button>
              <p role="status" aria-live="polite" className="type-small text-muted">
                {status === 'loading' ? t.state.loading : status === 'ready' ? t.list.results(total) : ''}
              </p>
            </div>
            <SortSelect<SortKey | 'default'>
              value={question.sort ?? 'default'}
              onChange={(sort) => ask({ ...question, sort: sort === 'default' ? undefined : sort })}
              options={[
                { value: 'default', label: x.defaultOrder },
                { value: 'price_asc', label: t.list.priceAsc },
                { value: 'price_desc', label: t.list.priceDesc },
                ...(byRating ? [{ value: 'rating' as const, label: t.list.rating }] : []),
              ]}
            />
          </div>
          <ActiveFilters {...filters} />
          {status === 'error' ? (
            <Banner tone="danger" title={x.updateFailed} action={<Button variant="secondary" onClick={retry}>{t.state.retry}</Button>}>
              {shown ? x.olderShown : t.state.errorBody}
            </Banner>
          ) : null}
          {!shown ? (
            status === 'loading' ? <GridSkeleton count={6} /> : null
          ) : bare ? (
            <Empty illustration="empty-list" title={x.nothingTitle} body={x.nothingBody} />
          ) : none ? (
            <Empty
              title={t.list.emptyTitle}
              body={t.list.emptyBody}
              action={
                <div className="flex flex-col items-center gap-4">
                  {shown.suggestion ? <DidYouMean query={shown.suggestion} to={`?${writeQuestion(unfiltered({ ...question, query: shown.suggestion }))}`} /> : null}
                  <Button variant="primary" onClick={() => ask(narrowed ? unfiltered(question) : { ...question, query: '' })}>
                    {narrowed ? t.list.clear : x.clearSearch}
                  </Button>
                </div>
              }
            />
          ) : (
            <div className="flex flex-col gap-6">
              <ul aria-busy={status === 'loading'} className={`grid grid-cols-2 gap-4 xl:grid-cols-3 ${status === 'loading' ? 'opacity-60' : ''}`}>
                {shown.cards.map((card) => (
                  <li key={card.id} className="grid grid-cols-1">
                    <Card card={card} search={shown.search} />
                  </li>
                ))}
              </ul>
              {more === 'error' ? (
                <Banner tone="danger" title={x.moreFailed} action={<Button variant="secondary" onClick={loadMore}>{t.state.retry}</Button>}>
                  {t.state.errorBody}
                </Banner>
              ) : null}
              <LoadMore shown={text.shown(shown.cards.length, Math.max(total, shown.cards.length))} busy={more === 'loading'} onMore={status === 'ready' && shown.cursor && more !== 'error' ? loadMore : undefined} />
            </div>
          )}
        </div>
      </div>
      <FilterDrawer open={drawer} onClose={() => setDrawer(false)} done={status === 'ready' ? text.showResults(total) : t.list.filters}>
        <FilterPanel {...filters} />
        <div className="pt-4">
          <ActiveFilters {...filters} />
        </div>
      </FilterDrawer>
    </div>
  );
}
