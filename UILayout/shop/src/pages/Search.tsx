import { useEffect, useState } from 'react';
import type { FormEvent } from 'react';
import { Link, useSearchParams } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Segmented } from '@kovan/ds/components/Choice';
import { Chip, Skeleton } from '@kovan/ds/components/Feedback';
import { SearchField } from '@kovan/ds/components/Field';
import { SectionHead } from '@kovan/ds/components/Browse';
import { browse } from '../api/browse';
import type { SearchResult } from '../api/contract/browse';
import type { CategoryId } from '../api/contract/catalog';
import { suggestedIntents } from '../api/mock/seed/browse';
import { categories } from '../api/mock/seed/catalog';
import { Empty, StateView } from '../app/StateView';
import { AgenticResults } from '../features/agent/slots';
import { FamilyCard } from '../features/FamilyCard';
import { parseIntent } from '../features/intent';
import { useT, useText } from '../i18n';
import { browseText } from '../i18n/browse';
import { useAsync } from '../lib/useAsync';
import { useLists } from '../state/lists';

type Mode = 'assistant' | 'classic';

const searchLink = (q: string) => `/search?q=${encodeURIComponent(q)}`;
const pillLink = 'focus-ring inline-flex min-h-11 items-center rounded-pill border-skin border-line px-4 type-small text-text transition motion-strike hover:border-text';

export function isIntentQuery(q: string): boolean {
  const words = q.trim().split(/\s+/).filter(Boolean).length;
  return words >= 4 || (words >= 3 && parseIntent(q).understood.length > 0);
}

export function Search() {
  const text = useText(browseText).search;
  const [params, setParams] = useSearchParams();
  const q = (params.get('q') ?? '').trim();
  const rawCategory = params.get('category');
  const category = categories.some((c) => c.id === rawCategory) ? (rawCategory as CategoryId) : undefined;
  const agentic = q !== '' && isIntentQuery(q);
  const mode: Mode = params.get('mode') === 'classic' ? 'classic' : 'assistant';
  const showAgent = agentic && mode === 'assistant';
  const rememberSearch = useLists((s) => s.rememberSearch);
  const [draft, setDraft] = useState(q);

  useEffect(() => {
    setDraft(q);
    if (q) rememberSearch(q);
  }, [q, rememberSearch]);

  const state = useAsync<SearchResult | null>(() => (q ? browse.search(q, category) : Promise.resolve(null)), [q, category]);

  const update = (name: 'category' | 'mode', value?: string) => {
    const next = new URLSearchParams(params);
    if (value) next.set(name, value);
    else next.delete(name);
    setParams(next, { replace: true });
  };

  const submit = (event: FormEvent) => {
    event.preventDefault();
    const value = draft.trim();
    setParams(value ? { q: value } : {});
  };

  return (
    <div className="flex flex-col gap-8">
      <div className="flex flex-col gap-4">
        <h1 className="type-display-xl">{q ? text.titleFor(q) : text.title}</h1>
        <form role="search" onSubmit={submit} className="flex flex-col gap-3 sm:flex-row">
          <SearchField
            label={text.input}
            placeholder={text.placeholder}
            value={draft}
            intent={isIntentQuery(draft)}
            onChange={(event) => setDraft(event.target.value)}
            className="w-full sm:flex-1"
          />
          <Button type="submit" variant="primary">
            {text.submit}
          </Button>
        </form>
      </div>
      {q === '' ? (
        <EmptyQuery />
      ) : (
        <>
          {agentic ? (
            <div className="flex flex-col gap-2 sm:flex-row sm:items-center sm:justify-between">
              <p className="type-small text-muted">{mode === 'assistant' ? text.smartNote : text.classicNote}</p>
              <Segmented<Mode>
                label={text.mode}
                size="sm"
                value={mode}
                onChange={(value) => update('mode', value === 'classic' ? 'classic' : undefined)}
                options={[
                  { value: 'assistant', label: text.smart },
                  { value: 'classic', label: text.classic },
                ]}
              />
            </div>
          ) : null}
          {showAgent ? <AgenticResults query={q} /> : null}
          <section aria-labelledby="search-matches" className="flex flex-col gap-4">
            <h2 id="search-matches" className={showAgent ? 'type-heading' : 'sr-only'}>
              {text.allMatches}
            </h2>
            <StateView state={state} reload={state.reload} skeleton={<RowsSkeleton />}>
              {(result) => (result ? <Matches result={result} category={category} onCategory={(c) => update('category', c)} /> : null)}
            </StateView>
          </section>
        </>
      )}
      <RecentSearches current={q} />
    </div>
  );
}

function Matches({ result, category, onCategory }: { result: SearchResult; category?: CategoryId; onCategory: (c?: CategoryId) => void }) {
  const { pick } = useT();
  const text = useText(browseText).search;
  const total = result.facets.reduce((sum, f) => sum + f.count, 0);
  if (total === 0) {
    return (
      <Empty
        title={text.noneTitle(result.query)}
        body={text.noneBody}
        action={
          <div className="flex flex-col items-center gap-4">
            {result.suggestion ? (
              <p className="type-body">
                {text.didYouMean}{' '}
                <Link to={searchLink(result.suggestion)} className="focus-ring rounded-sm font-semibold text-accent underline underline-offset-4">
                  {result.suggestion}
                </Link>
                ?
              </p>
            ) : null}
            <IntentChips />
            <Link to="/products" className={buttonClass({ variant: 'secondary' })}>
              {text.browseAll}
            </Link>
          </div>
        }
      />
    );
  }
  return (
    <div className="flex flex-col gap-4">
      <div className="flex flex-col gap-3">
        <p role="status" aria-live="polite" className="type-small text-muted">
          {text.results(result.families.length)}
        </p>
        {result.facets.length > 1 || category ? (
          <div role="group" aria-label={text.facets} className="flex flex-wrap gap-2">
            <Chip selected={!category} onClick={() => onCategory()}>
              {`${text.anyCategory} (${total})`}
            </Chip>
            {result.facets.map((f) => {
              const c = categories.find((x) => x.id === f.category);
              return (
                <Chip key={f.category} selected={category === f.category} onClick={() => onCategory(category === f.category ? undefined : f.category)}>
                  {`${c ? pick(c.name) : f.category} (${f.count})`}
                </Chip>
              );
            })}
          </div>
        ) : null}
      </div>
      <ul className="flex flex-col gap-3">
        {result.families.map((f) => (
          <li key={f.id}>
            <FamilyCard family={f} layout="row" terms={result.terms} quick />
          </li>
        ))}
      </ul>
    </div>
  );
}

function IntentChips() {
  const { pick } = useT();
  const text = useText(browseText).search;
  return (
    <nav aria-label={text.tryIntents} className="flex flex-col items-center gap-2">
      <p className="type-small text-muted">{text.tryIntents}</p>
      <ul className="flex flex-wrap justify-center gap-2">
        {suggestedIntents.map((s) => (
          <li key={s.en}>
            <Link to={searchLink(pick(s))} className={pillLink}>
              {pick(s)}
            </Link>
          </li>
        ))}
      </ul>
    </nav>
  );
}

function EmptyQuery() {
  const text = useText(browseText).search;
  return <Empty title={text.emptyTitle} body={text.emptyBody} action={<IntentChips />} />;
}

function RecentSearches({ current }: { current: string }) {
  const text = useText(browseText).search;
  const searches = useLists((s) => s.searches);
  const clearSearches = useLists((s) => s.clearSearches);
  const others = searches.filter((s) => s.toLowerCase() !== current.toLowerCase());
  if (others.length === 0) return null;
  return (
    <section aria-labelledby="recent-searches" className="flex flex-col gap-3">
      <SectionHead
        id="recent-searches"
        title={text.recent}
        action={
          <Button variant="ghost" size="sm" onClick={clearSearches}>
            {text.clearRecent}
          </Button>
        }
      />
      <ul className="flex flex-wrap gap-2">
        {others.map((s) => (
          <li key={s}>
            <Link to={searchLink(s)} className={pillLink}>
              {s}
            </Link>
          </li>
        ))}
      </ul>
    </section>
  );
}

function RowsSkeleton() {
  const { t } = useT();
  return (
    <div role="status" aria-label={t.state.loading} className="flex flex-col gap-3">
      {Array.from({ length: 4 }, (_, i) => (
        <div key={i} className="flex items-center gap-4 rounded-skin border-skin border-line p-3">
          <Skeleton className="aspect-square w-20 shrink-0" />
          <span className="flex flex-1 flex-col gap-2">
            <Skeleton className="h-5 w-1/2" />
            <Skeleton className="h-4 w-1/3" />
          </span>
        </div>
      ))}
    </div>
  );
}
