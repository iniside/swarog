/** The product page's reviews: the public ones of the family, and the customer's own. */
import { useState } from 'react';
import { Link } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Banner, Rating, Skeleton } from '@kovan/ds/components/Feedback';
import { Select } from '@kovan/ds/components/Field';
import { RatingBreakdown, ReviewCard } from '@kovan/ds/components/ProductDetail';
import { useI18n, useText } from '../i18n/core';
import { useAccount } from './account/session';
import type { LiveFamily, LiveVariant } from './catalog';
import { checkoutText } from './checkout/text';
import { localized } from './family';
import { OwnReview } from './OwnReview';
import { SORTS } from './reviews';
import type { ReviewPage, ReviewSort } from './reviews';
import { oneDecimal, reviewText } from './reviewText';
import { RE_READ_MS } from './useFamily';
import { useReviewList } from './useReviews';

interface Props {
  family: LiveFamily;
  /** The product the customer's own review is of: the chosen variant, or the addressed one that is no longer sold. */
  productId: string;
  canWrite: boolean;
}

export function ReviewsSection({ family, productId, canWrite }: Props) {
  const x = useText(reviewText);
  const c = useText(checkoutText);
  const from = `/product/${encodeURIComponent(productId)}`;
  const { status, userId } = useAccount();
  // Any variant answers for the family, so choosing another does not read the list again.
  const [asked] = useState(productId);
  const [sort, setSort] = useState<ReviewSort>('newest');
  const list = useReviewList(asked, sort);
  const { page } = list;

  if (page === null) return null;
  const retry = (
    <Button variant="secondary" size="sm" onClick={list.reload}>
      {c.retry}
    </Button>
  );
  if (!page && !list.failed) return <Skeleton className="h-24 w-full" />;
  return (
    <section aria-label={x.title} className="flex flex-col gap-4 border-t border-line pt-6">
      <h2 className="type-heading">{x.title}</h2>
      <p className="max-w-prose type-small text-muted">{x.rules}</p>
      {status === 'signedIn' && <OwnReview key={`${userId} ${productId}`} productId={productId} userId={userId} canWrite={canWrite} delay={RE_READ_MS} deleted={list.reload} />}
      {status === 'signedOut' && canWrite && (
        <Link to="/signin" state={{ from }} className={buttonClass({ variant: 'secondary' })}>
          {x.signInToWrite}
        </Link>
      )}
      {list.failed && <Banner tone="warning" title={x.failed} action={list.failed === 'more' ? undefined : retry} />}
      {page && <Public family={family} page={page} sort={sort} onSort={setSort} loading={list.loadingMore} more={list.more} />}
    </section>
  );
}

interface PublicProps {
  family: LiveFamily;
  page: ReviewPage;
  sort: ReviewSort;
  onSort: (sort: ReviewSort) => void;
  loading: boolean;
  more: () => void;
}

function Public({ family, page, sort, onSort, loading, more }: PublicProps) {
  const x = useText(reviewText);
  const { lang } = useI18n();
  const locale = lang === 'pl' ? 'pl-PL' : 'en-GB';
  if (page.count === 0) return <p>{x.none}</p>;
  const day = new Intl.DateTimeFormat(locale, { dateStyle: 'long' });
  const average = (page.average ?? 0) / 100;
  const shown = new Intl.NumberFormat(locale, { minimumFractionDigits: 1, maximumFractionDigits: 2 }).format(average);
  const nameOf = (variant: LiveVariant) => variant.axes.map((a) => localized(a.valueLabel, lang) || a.value).join(' / ') || variant.title;
  const variantOf = (productId?: string) => {
    const variant = family.variants.length > 1 ? family.variants.find((v) => v.id === productId) : undefined;
    return variant ? [x.variant(nameOf(variant))] : [];
  };
  return (
    <div className="grid grid-cols-1 gap-8 lg:grid-cols-3">
      <div className="flex min-w-0 flex-col gap-4">
        <Rating value={average} shown={oneDecimal(lang, average)} count={page.count} label={x.average(shown, page.count)} />
        <RatingBreakdown title={x.breakdown} rowLabel={x.breakdownRow} counts={[5, 4, 3, 2, 1].map((stars) => ({ stars, count: page.stars[stars - 1]! }))} />
        <Select label={x.sort} value={sort} onChange={(e) => onSort(e.target.value as ReviewSort)} options={SORTS.map((value) => ({ value, label: x.sorts[value] }))} />
      </div>
      <div className="flex min-w-0 flex-col items-start gap-4 lg:col-span-2">
        <ul className="flex w-full flex-col gap-2">
          {page.items.map((review) => (
            <li key={review.id}>
              <ReviewCard
                author={review.signature}
                rating={review.stars}
                ratingLabel={x.rated(review.stars)}
                ratingShown={oneDecimal(lang, review.stars)}
                date={review.sentAt === undefined ? undefined : day.format(review.sentAt)}
                verified={review.verified ? x.verified : undefined}
                themes={variantOf(review.productId)}
                text={review.text}
                lang={review.language}
                reply={review.reply === undefined ? undefined : { title: x.reply, text: review.reply }}
              />
            </li>
          ))}
        </ul>
        {page.next && (
          <Button variant="secondary" loading={loading} onClick={more}>
            {x.more}
          </Button>
        )}
      </div>
    </div>
  );
}
