import { useState } from 'react';
import type { FormEvent } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { StarInput } from '@kovan/ds/components/Choice';
import { Banner } from '@kovan/ds/components/Feedback';
import { Input, Textarea } from '@kovan/ds/components/Field';
import { useText } from '../../i18n';
import { productSectionsText } from '../../i18n/productSections';

/** The mockup's form: nothing is sent. */
export function WriteReview() {
  const x = useText(productSectionsText);
  const [open, setOpen] = useState(false);
  const [sent, setSent] = useState(false);
  const [stars, setStars] = useState(0);
  const [tried, setTried] = useState(false);

  function submit(event: FormEvent) {
    event.preventDefault();
    setTried(true);
    if (stars) setSent(true);
  }

  return (
    <div className="flex flex-col items-start gap-3">
      <p className="max-w-prose type-small text-muted">{x.reviewRules}</p>
      {sent ? (
        <Banner tone="success" title={x.reviewSentTitle}>
          {x.reviewSentBody}
        </Banner>
      ) : open ? (
        <form noValidate onSubmit={submit} aria-label={x.writeReview} className="flex w-full max-w-prose flex-col gap-4">
          <StarInput name="review-stars" legend={x.reviewStars} value={stars} onChange={setStars} label={x.reviewStar} error={tried && !stars ? x.reviewStarsError : undefined} />
          <Textarea label={x.reviewTextLabel} rows={5} />
          <Input label={x.reviewSignature} />
          <Button type="submit">{x.reviewSend}</Button>
        </form>
      ) : (
        <Button variant="secondary" onClick={() => setOpen(true)}>
          {x.writeReview}
        </Button>
      )}
    </div>
  );
}
