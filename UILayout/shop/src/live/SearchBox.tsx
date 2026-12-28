/** The search field: it asks after a pause in typing, and one history entry holds what was typed. */
import { useEffect, useRef, useState } from 'react';
import type { FormEvent } from 'react';
import { useLocation, useNavigationType, useSearchParams } from 'react-router';
import { Button } from '@kovan/ds/components/Button';
import { SearchField } from '@kovan/ds/components/Field';
import { useText } from '../i18n/core';
import { browseText } from '../i18n/browse';
import { cleanQuery, readQuestion, writeQuestion } from './question';
import { liveText } from './text';

export const TYPING_PAUSE_MS = 400;

export function SearchBox({ label, placeholder }: { label?: string; placeholder?: string }) {
  const x = useText(liveText);
  const submitLabel = useText(browseText).search.submit;
  const [params, setParams] = useSearchParams();
  const location = useLocation();
  const navigationType = useNavigationType();
  const { query } = readQuestion(params);
  const [draft, setDraft] = useState(query);
  const timer = useRef<number>(undefined);
  /** The query this field last put in the address: its arrival does not rewrite what is being typed. */
  const sent = useRef(query);
  const latest = useRef({ params, state: location.state as unknown });
  latest.current = { params, state: location.state };

  const stop = () => window.clearTimeout(timer.current);
  /** `typing` entries are rewritten by later typing, so back leaves the whole word at once. */
  const commit = (text: string, typing: boolean) => {
    stop();
    const question = readQuestion(latest.current.params);
    const next = cleanQuery(text);
    const rewrite = (latest.current.state as { typing?: boolean } | null)?.typing === true;
    if (next === question.query) {
      if (!typing && rewrite) setParams(writeQuestion(question), { replace: true });
      return;
    }
    sent.current = next;
    setParams(writeQuestion({ ...question, query: next }), { replace: rewrite, state: typing ? { typing: true } : null });
  };

  useEffect(() => {
    if (navigationType !== 'POP' && query === sent.current) return;
    stop();
    sent.current = query;
    setDraft(query);
  }, [location.key, query]);
  useEffect(() => stop, []);

  const submit = (event: FormEvent) => {
    event.preventDefault();
    commit(draft, false);
  };
  return (
    <form role="search" onSubmit={submit} className="flex flex-col gap-3 sm:flex-row sm:items-end">
      <SearchField
        label={label ?? x.searchLabel}
        placeholder={placeholder ?? x.searchPlaceholder}
        autoComplete="off"
        value={draft}
        onChange={(event) => {
          const text = event.target.value;
          setDraft(text);
          stop();
          timer.current = window.setTimeout(() => commit(text, true), TYPING_PAUSE_MS);
        }}
        className="w-full sm:flex-1"
      />
      <Button type="submit" variant="primary">
        {submitLabel}
      </Button>
    </form>
  );
}
