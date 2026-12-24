/** Finding a parcel locker: a search, a list to pick from and how a picked one is written. */
import { useEffect, useRef, useState } from 'react';
import type { FormEvent, ReactNode } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { Radio } from '@kovan/ds/components/Choice';
import { Banner } from '@kovan/ds/components/Feedback';
import { Input } from '@kovan/ds/components/Field';
import { useText } from '../../i18n/core';
import { MAX_FOUND, MAX_QUERY, MIN_QUERY, sameLocker, searchLockers } from '../lockers';
import type { Locker, Search } from '../lockers';
import { TYPING_PAUSE_MS } from '../SearchBox';
import { lockerText } from './lockerText';

const FIELD = 'locker-query';
const placeOf = (l: Locker) => [l.line1, l.line2, `${l.postal_code} ${l.city}`, l.country].filter((row) => row.trim());

export function LockerCard({ locker }: { locker: Locker }) {
  const x = useText(lockerText);
  return (
    <div className="flex flex-col">
      <p className="font-semibold">{locker.name}</p>
      <p>{x.code(locker.code)}</p>
      <address className="not-italic">
        {placeOf(locker).map((row, at) => (
          <div key={at}>{row}</div>
        ))}
      </address>
      {locker.note && <p className="type-small text-muted">{locker.note}</p>}
    </div>
  );
}

/** `unavailable` is said instead of "choose another method", where the page has no such choice. */
export function LockerSearch({ chosen, onPick, unavailable }: { chosen?: Locker; onPick: (locker: Locker) => void; unavailable?: { title: string; body: string; action?: ReactNode } }) {
  const x = useText(lockerText);
  const [text, setText] = useState('');
  const [short, setShort] = useState(false);
  const [state, setState] = useState<Search | { kind: 'idle' | 'asking' }>({ kind: 'idle' });
  const timer = useRef<number>(undefined);
  /** The search whose answer is waited for; an answer to any other one is dropped. */
  const latest = useRef<{ query: string }>(undefined);

  const forget = () => {
    window.clearTimeout(timer.current);
    latest.current = undefined;
  };
  useEffect(() => forget, []);

  const fits = (typed: string) => [...typed.trim()].length >= MIN_QUERY;

  async function ask(typed: string) {
    window.clearTimeout(timer.current);
    const query = typed.trim();
    if (latest.current?.query === query) return;
    const mine = { query };
    latest.current = mine;
    setState({ kind: 'asking' });
    const answer = await searchLockers(query);
    if (latest.current !== mine) return;
    latest.current = undefined;
    setState(answer);
  }
  function typing(typed: string) {
    setText(typed);
    setShort(false);
    forget();
    setState({ kind: 'idle' });
    if (fits(typed)) timer.current = window.setTimeout(() => void ask(typed), TYPING_PAUSE_MS);
  }
  function submit(event: FormEvent) {
    event.preventDefault();
    if (fits(text)) return void ask(text);
    setShort(true);
    document.getElementById(FIELD)?.focus();
  }
  /** The button leaves the page with its banner, so the field takes the focus. */
  function again() {
    document.getElementById(FIELD)?.focus();
    void ask(text);
  }

  const lockers = state.kind === 'found' ? state.lockers : [];
  const said =
    state.kind === 'asking' ? x.searching : state.kind !== 'found' ? '' : lockers.length === 0 ? x.nothing : lockers.length >= MAX_FOUND ? x.first(lockers.length) : x.count(lockers.length);
  const failed =
    unavailable && (state.kind === 'noProvider' || state.kind === 'off')
      ? [unavailable.title, unavailable.body]
      : {
          noProvider: [x.noProvider, x.noProviderBody],
          noAnswer: [x.noAnswer, x.noAnswerBody],
          off: [x.off, x.offBody],
        }[state.kind as string];
  return (
    <div className="flex flex-col gap-4">
      <form role="search" aria-label={x.title} noValidate onSubmit={submit} className="flex flex-col gap-3 sm:flex-row sm:items-end">
        <Input
          id={FIELD}
          type="search"
          autoComplete="off"
          maxLength={MAX_QUERY}
          label={x.label}
          placeholder={x.placeholder}
          value={text}
          error={short ? x.short : undefined}
          onChange={(event) => typing(event.target.value)}
          className="w-full sm:flex-1"
        />
        <Button type="submit" variant="secondary">
          {x.search}
        </Button>
      </form>
      <p role="status" className="type-small text-muted">
        {said}
      </p>
      {failed && (
        <div role="alert">
          <Banner tone="warning" title={failed[0]!} action={state.kind === 'noAnswer' ? <Button variant="secondary" size="sm" onClick={again}>{x.retry}</Button> : unavailable?.action}>
            {failed[1]}
          </Banner>
        </div>
      )}
      {lockers.length > 0 && (
        <fieldset className="flex flex-col gap-3">
          <legend className="mb-2 type-title">{x.results}</legend>
          {lockers.map((locker) => (
            <Radio
              key={`${locker.carrier} ${locker.code}`}
              name="checkout-locker"
              checked={sameLocker(locker, chosen)}
              onChange={() => onPick(locker)}
              label={`${locker.name} (${locker.code})`}
              hint={[...placeOf(locker), locker.note].filter(Boolean).join(', ')}
            />
          ))}
        </fieldset>
      )}
    </div>
  );
}
