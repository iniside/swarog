/** The customer's own review of one product: its state, writing, changing and deleting it. */
import { useEffect, useId, useRef, useState } from 'react';
import type { FormEvent } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { StarInput } from '@kovan/ds/components/Choice';
import { Banner, Rating } from '@kovan/ds/components/Feedback';
import { Input, Select, Textarea } from '@kovan/ds/components/Field';
import type { Lang } from '../api/contract/catalog';
import { useI18n, useText } from '../i18n/core';
import { answerLost } from './account/session';
import { Refused, statusOf } from './account/api';
import { checkoutText } from './checkout/text';
import { deleteReview, saveReview, SIGNATURE_BYTES, TEXT_CHARS } from './reviews';
import type { MyReview, ReviewContent, ReviewVersion } from './reviews';
import { oneDecimal, reviewText } from './reviewText';
import { usePress } from './usePress';
import { useOwnReview } from './useReviews';

/** What is typed and not yet saved, so that it survives a page that draws the form anew. */
const drafts = new Map<string, ReviewContent>();

interface Props {
  productId: string;
  userId: string;
  /** Names the product, where the page shows more than one. */
  name?: string;
  /** The product is still sold; absent while that is not known. */
  canWrite?: boolean;
  /** Reads that again, after it got no answer. */
  unchecked?: () => void;
  delay?: number;
  /** A review is gone, so the public list may have changed. */
  deleted?: () => void;
}

export function OwnReview({ productId, userId, name, canWrite, unchecked, delay, deleted }: Props) {
  const x = useText(reviewText);
  const c = useText(checkoutText);
  const read = useOwnReview(productId, userId, delay);
  const key = `${userId} ${productId}`;
  const [writing, setWriting] = useState(() => drafts.has(key));
  const { review, failed, reload } = read;

  if (read.absent) return null;
  const retry = (again: () => void) => (
    <Button variant="secondary" size="sm" onClick={again}>
      {c.retry}
    </Button>
  );
  if (review === undefined) return failed ? <Banner tone="warning" title={x.mineFailed} action={retry(reload)} /> : null;
  // Whether the purchase still allows it is the server's to say, at the save; `verified` is a mark, not that answer.
  const mayChange = canWrite === true;
  if (!review && !mayChange) return unchecked ? <Banner tone="warning" title={x.mineFailed} action={retry(unchecked)} /> : null;

  const close = () => {
    drafts.delete(key);
    setWriting(false);
  };
  const form = writing && mayChange && (
    <Write
      draftKey={key}
      productId={productId}
      userId={userId}
      review={review}
      title={review ? (name === undefined ? x.change : x.changeOf(name)) : name === undefined ? x.write : x.writeOf(name)}
      close={close}
      saved={(sent) => {
        close();
        read.changed({ ...(review ?? { hidden: false, verified: true }), sent });
      }}
      unanswered={reload}
    />
  );
  const title = name === undefined ? x.mine : x.mineOf(name);

  // The form keeps its place whether or not there is a review, so that one read meanwhile does not draw it anew.
  return (
    <div className="flex flex-col items-start gap-3">
      {failed && <Banner tone="warning" title={x.mineFailed} action={retry(reload)} />}
      {review && (
        <article aria-label={title} className="flex w-full flex-col gap-3 rounded-skin border-skin border-line p-4">
          <h3 className="type-title wrap-anywhere">{title}</h3>
          <Mine review={review} />
          {review.verified === false && <p className="type-small text-muted">{x.refunded}</p>}
          {!form && (
            <Actions
              productId={productId}
              userId={userId}
              change={mayChange ? () => setWriting(true) : undefined}
              gone={() => {
                close();
                read.changed(null);
                deleted?.();
              }}
              unanswered={() => {
                reload();
                deleted?.();
              }}
            />
          )}
        </article>
      )}
      {!review && !form && (
        <Button variant="secondary" onClick={() => setWriting(true)}>
          {name === undefined ? x.write : x.writeOf(name)}
        </Button>
      )}
      {form}
    </div>
  );
}

function Version({ version }: { version: ReviewVersion }) {
  const x = useText(reviewText);
  const { lang } = useI18n();
  return (
    <div className="flex flex-col gap-1">
      <Rating value={version.stars} shown={oneDecimal(lang, version.stars)} label={x.rated(version.stars)} />
      {version.text && (
        <p lang={version.language} className="whitespace-pre-line wrap-anywhere">
          {version.text}
        </p>
      )}
      <p className="type-small text-muted wrap-anywhere">{version.signature}</p>
    </div>
  );
}

function Mine({ review }: { review: MyReview }) {
  const x = useText(reviewText);
  const { sent, published, hidden } = review;
  // Hiding and the newer version's fate are two facts, each with its own reason.
  const states = [
    hidden && { words: x.state.hidden, reason: review.hiddenReason },
    sent ? { words: hidden ? x.newer[sent.state] : x.state[sent.state], reason: sent.reason } : !hidden && { words: x.state.published, reason: undefined },
  ].filter((state) => state !== false);
  const newest = sent?.content ?? published;
  return (
    <>
      {states.map(({ words, reason }) => (
        <div key={words} className="flex flex-col gap-1">
          <p className="font-semibold">{words}</p>
          {reason && <p className="whitespace-pre-line wrap-anywhere">{x.because(reason)}</p>}
        </div>
      ))}
      {newest && <Version version={newest} />}
      {sent && published && !hidden && (
        <>
          <p className="type-small text-muted">{x.stillShown}</p>
          <Version version={published} />
        </>
      )}
      {review.reply && (
        <div className="flex flex-col gap-1 rounded-skin border-l-strong border-accent bg-surface p-3">
          <p className="type-caption font-semibold text-accent">{x.reply}</p>
          <p className="type-small whitespace-pre-line wrap-anywhere">{review.reply}</p>
        </div>
      )}
    </>
  );
}

interface ActionsProps {
  productId: string;
  userId: string;
  change?: () => void;
  gone: () => void;
  unanswered: () => void;
}

function Actions({ productId, userId, change, gone, unanswered }: ActionsProps) {
  const x = useText(reviewText);
  const [asking, setAsking] = useState(false);
  const [failed, setFailed] = useState<'removeFailed' | 'removeSignedOut' | 'removeRefused'>();
  const { busy, press } = usePress();
  return (
    <div className="flex flex-col items-start gap-2">
      {failed && (
        <div role="alert">
          <Banner tone="danger" title={x[failed]} />
        </div>
      )}
      {asking ? (
        <>
          <p>{x.removeQuestion}</p>
          <Button
            variant="secondary"
            loading={busy}
            onClick={() => {
              setFailed(undefined);
              void press(
                () => deleteReview(productId, userId),
                gone,
                (error) => {
                  const status = statusOf(error);
                  setFailed(answerLost(status) ? 'removeFailed' : status === 401 ? 'removeSignedOut' : 'removeRefused');
                  unanswered();
                },
              );
            }}
          >
            {x.removeYes}
          </Button>
          <Button variant="ghost" disabled={busy} onClick={() => setAsking(false)}>
            {x.removeNo}
          </Button>
        </>
      ) : (
        <>
          {change && (
            <Button variant="secondary" onClick={change}>
              {x.change}
            </Button>
          )}
          <Button variant="ghost" onClick={() => setAsking(true)}>
            {x.remove}
          </Button>
        </>
      )}
    </div>
  );
}

type SendFailure = 'noAnswer' | 'busy' | 'notAllowed' | 'daily' | 'link' | 'invisible' | 'long' | 'signedOut' | 'refused';

/** The server's words tell the refusals of a 400 apart. */
function sendFailure(error: unknown): SendFailure {
  const status = statusOf(error);
  const words = error instanceof Refused ? error.reason : '';
  if (answerLost(status)) return 'noAnswer';
  if (status === 503) return 'busy';
  if (status === 403) return 'notAllowed';
  if (status === 409) return 'daily';
  if (status === 401) return 'signedOut';
  if (status === 400) {
    if (words.includes('link')) return 'link';
    if (words.includes('invisible')) return 'invisible';
    if (words.includes('at most')) return 'long';
  }
  return 'refused';
}

const same = (a: ReviewContent, b: ReviewContent) => a.stars === b.stars && a.text === b.text && a.signature === b.signature && a.language === b.language;

/** The text as the server keeps it. */
const kept = (draft: ReviewContent): ReviewContent => ({ ...draft, text: draft.text.replace(/\r\n/g, '\n').trim(), signature: draft.signature.trim() });

interface WriteProps {
  draftKey: string;
  productId: string;
  userId: string;
  review: MyReview | null;
  title: string;
  close: () => void;
  saved: (sent: NonNullable<MyReview['sent']>) => void;
  unanswered: () => void;
}

function Write({ draftKey, productId, userId, review, title, close, saved, unanswered }: WriteProps) {
  const x = useText(reviewText);
  const { lang } = useI18n();
  const id = useId();
  const titleId = useId();
  const textId = useId();
  const signatureId = useId();
  const newest = review?.sent?.content ?? review?.published;
  const [draft, setDraft] = useState<ReviewContent>(
    () => drafts.get(draftKey) ?? (newest ? { stars: newest.stars, text: newest.text, signature: newest.signature, language: newest.language } : { stars: 0, text: '', signature: '', language: lang }),
  );
  const [tried, setTried] = useState(false);
  const [failure, setFailure] = useState<SendFailure>();
  /** What was sent and got no answer, with the version that was the newest then. */
  const lost = useRef<{ content: ReviewContent; after: number }>(undefined);
  const { busy, press } = usePress();
  const alert = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (failure) alert.current?.focus();
  }, [failure]);
  // It did arrive: the review read since then holds it.
  useEffect(() => {
    const sent = review?.sent;
    const asked = lost.current;
    if (!asked || !sent || sent.content.version <= asked.after || !same(sent.content, asked.content)) return;
    lost.current = undefined;
    // What was typed since is not in it, so the form stays.
    if (same(kept(draft), asked.content)) saved(sent);
    else setFailure(undefined);
  }, [review]);

  const change = (more: Partial<ReviewContent>) => {
    const next = { ...draft, ...more };
    drafts.set(draftKey, next);
    setDraft(next);
  };
  const content = kept(draft);
  const textLong = [...content.text].length > TEXT_CHARS;
  const signatureLong = new TextEncoder().encode(content.signature).length > SIGNATURE_BYTES;

  function submit(event: FormEvent) {
    event.preventDefault();
    setTried(true);
    if (!content.stars) return document.getElementById(id)?.querySelector('input')?.focus();
    if (textLong) return document.getElementById(textId)?.focus();
    if (!content.signature || signatureLong) return document.getElementById(signatureId)?.focus();
    setFailure(undefined);
    drafts.set(draftKey, draft);
    const after = newest?.version ?? 0;
    void press(
      async () => {
        const sent = await saveReview(productId, content, userId);
        // Also when the page is gone by now; what was typed since stays.
        if (drafts.get(draftKey) === draft) drafts.delete(draftKey);
        return sent;
      },
      saved,
      (error) => {
        const why = sendFailure(error);
        setFailure(why);
        if (why === 'noAnswer') {
          lost.current = { content, after };
          unanswered();
        }
      },
    );
  }

  return (
    <form noValidate onSubmit={submit} aria-labelledby={titleId} className="flex w-full flex-col gap-4">
      <h3 id={titleId} className="type-title wrap-anywhere">
        {title}
      </h3>
      <p className="type-small text-muted">{x.rules}</p>
      <div id={id}>
        <StarInput name={`${id}-stars`} legend={x.stars} value={draft.stars} label={x.star} error={tried && !draft.stars ? x.chooseStars : undefined} onChange={(stars) => change({ stars })} />
      </div>
      <Textarea id={textId} label={x.text} hint={x.textHint} error={textLong ? x.textLong(TEXT_CHARS) : undefined} rows={5} value={draft.text} onChange={(e) => change({ text: e.target.value })} />
      <Input
        id={signatureId}
        label={x.signature}
        hint={x.signatureHint}
        error={signatureLong ? x.signatureLong : tried && !content.signature ? x.signatureMissing : undefined}
        value={draft.signature}
        onChange={(e) => change({ signature: e.target.value })}
      />
      <Select
        label={x.language}
        value={draft.language}
        onChange={(e) => change({ language: e.target.value as Lang })}
        options={[
          { value: 'pl', label: x.languages.pl },
          { value: 'en', label: x.languages.en },
        ]}
      />
      {failure && (
        <div ref={alert} tabIndex={-1} className="focus-ring rounded-skin">
          <Banner tone="danger" title={failure === 'noAnswer' ? x.unanswered : x.notSaved}>
            {x[failure]}
          </Banner>
        </div>
      )}
      <Button type="submit" size="lg" loading={busy}>
        {x.send}
      </Button>
      <Button variant="ghost" disabled={busy} onClick={close}>
        {x.close}
      </Button>
    </form>
  );
}
