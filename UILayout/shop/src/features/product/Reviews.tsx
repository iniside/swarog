import { useEffect, useMemo, useState } from 'react';
import { Select } from '@kovan/ds/components/Field';
import { Chip } from '@kovan/ds/components/Feedback';
import { Button } from '@kovan/ds/components/Button';
import { RatingBreakdown, ReviewCard } from '@kovan/ds/components/ProductDetail';
import type { Family, Review, ReviewTheme } from '../../api/contract/catalog';
import { Empty } from '../../app/StateView';
import { useT, useText } from '../../i18n';
import { productSectionsText } from '../../i18n/productSections';
import { ReviewSummary } from '../agent/slots';
import type { Cite } from '../agent/slots';
import { WriteReview } from './WriteReview';

type Sort = 'newest' | 'highest' | 'lowest' | 'helpful';

const photoCount = (review: Review) => review.photos ?? (review.with_photo ? 1 : 0);

function breakdown(family: Family) {
  const counts = [0, 0, 0, 0, 0];
  if (family.rating_breakdown) family.rating_breakdown.forEach((n, i) => (counts[i] = n));
  else family.reviews.forEach((r) => {
    const star = Math.min(5, Math.max(1, Math.round(r.rating)));
    counts[star - 1] = (counts[star - 1] ?? 0) + 1;
  });
  return [5, 4, 3, 2, 1].map((stars) => ({ stars, count: counts[stars - 1] ?? 0 }));
}

export function Reviews({
  family,
  cite,
  onCite,
  idFor,
}: {
  family: Family;
  cite: Cite | null;
  onCite: (cite: Cite | null) => void;
  idFor: (index: number) => string;
}) {
  const x = useText(productSectionsText);
  const { pick, lang } = useT();
  const [sort, setSort] = useState<Sort>('newest');
  const [themes, setThemes] = useState<ReviewTheme[]>([]);
  const [photosOnly, setPhotosOnly] = useState(false);
  const [voted, setVoted] = useState<Set<string>>(() => new Set());
  const citedIndex = cite?.kind === 'review' ? cite.index : null;

  useEffect(() => {
    if (citedIndex === null) return;
    setThemes([]);
    setPhotosOnly(false);
  }, [citedIndex]);

  const available = useMemo(() => {
    const seen = new Set<ReviewTheme>();
    family.reviews.forEach((r) => r.themes?.forEach((t) => seen.add(t)));
    return [...seen];
  }, [family.reviews]);

  const visible = useMemo(() => {
    const rows = family.reviews
      .map((review, index) => ({ review, index }))
      .filter(({ review }) => (!photosOnly || photoCount(review) > 0) && (themes.length === 0 || themes.some((t) => review.themes?.includes(t))));
    const helpful = (r: Review) => (r.helpful ?? 0) + (voted.has(r.id) ? 1 : 0);
    const by: Record<Sort, (a: Review, b: Review) => number> = {
      newest: (a, b) => (b.date ?? 0) - (a.date ?? 0),
      highest: (a, b) => b.rating - a.rating || (b.date ?? 0) - (a.date ?? 0),
      lowest: (a, b) => a.rating - b.rating || (b.date ?? 0) - (a.date ?? 0),
      helpful: (a, b) => helpful(b) - helpful(a),
    };
    return rows.sort((a, b) => by[sort](a.review, b.review));
  }, [family.reviews, photosOnly, themes, sort, voted]);

  const dateFormat = new Intl.DateTimeFormat(lang === 'pl' ? 'pl-PL' : 'en-GB', { dateStyle: 'long' });
  const toggleTheme = (theme: ReviewTheme) =>
    setThemes((list) => (list.includes(theme) ? list.filter((t) => t !== theme) : [...list, theme]));
  const toggleVote = (id: string) =>
    setVoted((set) => {
      const next = new Set(set);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  const clearFilters = () => {
    setThemes([]);
    setPhotosOnly(false);
  };

  if (family.reviews.length === 0) {
    return (
      <div className="flex flex-col gap-6">
        <Empty title={x.noReviewsTitle} body={x.noReviewsBody} />
        <WriteReview />
      </div>
    );
  }

  const anyPhotos = family.reviews.some((r) => photoCount(r) > 0);

  return (
    <div className="flex flex-col gap-8">
      <ReviewSummary family={family} onCite={onCite} />
      <WriteReview />
      <div className="grid gap-8 lg:grid-cols-3">
        <aside className="flex flex-col gap-6 lg:col-span-1">
          <RatingBreakdown counts={breakdown(family)} rowLabel={x.breakdownRow} title={x.breakdownTitle} />
          <Select
            label={x.sortLabel}
            value={sort}
            onChange={(event) => setSort(event.target.value as Sort)}
            options={[
              { value: 'newest', label: x.sortNewest },
              { value: 'highest', label: x.sortHighest },
              { value: 'lowest', label: x.sortLowest },
              { value: 'helpful', label: x.sortHelpful },
            ]}
          />
          {available.length || anyPhotos ? (
            <fieldset className="flex flex-col gap-2">
              <legend className="mb-2 type-small font-semibold">{x.filterLabel}</legend>
              <div className="flex flex-wrap gap-2">
                {available.map((theme) => (
                  <Chip key={theme} selected={themes.includes(theme)} onClick={() => toggleTheme(theme)}>
                    {x.themes[theme]}
                  </Chip>
                ))}
                {anyPhotos ? (
                  <Chip selected={photosOnly} onClick={() => setPhotosOnly((v) => !v)}>
                    {x.withPhotos}
                  </Chip>
                ) : null}
              </div>
            </fieldset>
          ) : null}
        </aside>
        <div className="flex flex-col gap-4 lg:col-span-2">
          <p className="type-caption text-muted" aria-live="polite">
            {x.shown(visible.length, family.reviews.length)}
          </p>
          {visible.length === 0 ? (
            <Empty
              title={x.emptyTitle}
              body={x.emptyBody}
              action={
                <Button variant="secondary" onClick={clearFilters}>
                  {x.clearFilters}
                </Button>
              }
            />
          ) : (
            <ul className="flex flex-col gap-2">
              {visible.map(({ review, index }) => (
                <li key={review.id}>
                  <ReviewCard
                    id={idFor(index)}
                    author={review.author}
                    rating={review.rating}
                    ratingLabel={x.ratingLabel(review.rating)}
                    date={review.date ? dateFormat.format(review.date) : undefined}
                    verified={review.verified ? x.verified : undefined}
                    themes={(review.themes ?? []).map((t) => x.themes[t])}
                    text={pick(review.text)}
                    photos={{ count: photoCount(review), shape: family.shape, alt: x.photoAlt, label: x.photosLabel }}
                    helpful={{
                      summary: x.helpfulCount((review.helpful ?? 0) + (voted.has(review.id) ? 1 : 0)),
                      buttonLabel: x.helpful,
                      pressed: voted.has(review.id),
                      onToggle: () => toggleVote(review.id),
                    }}
                    reply={review.reply ? { title: x.forgeReply, text: pick(review.reply) } : undefined}
                    mark={citedIndex === index ? { label: x.sourceLabel, clearLabel: x.sourceClear, onClear: () => onCite(null) } : undefined}
                  />
                </li>
              ))}
            </ul>
          )}
        </div>
      </div>
    </div>
  );
}
