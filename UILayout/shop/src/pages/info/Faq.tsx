import { useEffect, useState } from 'react';
import { Link, useSearchParams } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Skeleton } from '@kovan/ds/components/Feedback';
import { SearchField } from '@kovan/ds/components/Field';
import { Accordion } from '@kovan/ds/components/Structure';
import { Highlight, Panel } from '@kovan/ds/components/Business';
import { Search, X } from 'lucide-react';
import { faqCount, help } from '../../api/help';
import type { FaqGroup } from '../../api/contract/help';
import type { Lang, Text } from '../../api/contract/catalog';
import { Empty, StateView } from '../../app/StateView';
import { useT, useText } from '../../i18n';
import { helpText } from '../../i18n/help';
import { useAsync } from '../../lib/useAsync';
import { openChat } from '../../state/chat';

const words = (q: string) =>
  q
    .toLowerCase()
    .split(/\s+/)
    .filter((w) => w.length > 1);

export function Faq() {
  const x = useText(helpText).faq;
  const [params, setParams] = useSearchParams();
  const query = params.get('q') ?? '';
  const [draft, setDraft] = useState(query);
  const state = useAsync(() => help.faq(), []);

  useEffect(() => setDraft(query), [query]);

  const change = (value: string) => {
    setDraft(value);
    setParams(value.trim() ? { q: value } : {}, { replace: true });
  };

  return (
    <div className="flex flex-col gap-10">
      <header className="flex max-w-4xl flex-col gap-4">
        <span className="type-mono text-accent">{x.eyebrow}</span>
        <h1 className="type-display-xl md:type-display-2xl">{x.title}</h1>
        <p className="max-w-3xl type-body-lg text-muted">{x.lead}</p>
      </header>
      <form role="search" className="max-w-2xl" onSubmit={(e) => e.preventDefault()}>
        <SearchField
          label={x.search}
          placeholder={x.placeholder}
          value={draft}
          onChange={(e) => change(e.target.value)}
          icon={<Search aria-hidden="true" className="size-5" />}
          trailing={
            draft ? (
              <button type="button" onClick={() => change('')} aria-label={x.clear} className="focus-ring flex size-11 items-center justify-center rounded-pill text-muted hover:text-text">
                <X aria-hidden="true" className="size-5" />
              </button>
            ) : null
          }
        />
      </form>
      <StateView state={state} reload={state.reload} skeleton={<FaqSkeleton />}>
        {(groups) => <FaqBody groups={groups} query={query.trim()} />}
      </StateView>
      <Panel title={x.moreTitle} className="max-w-3xl">
        <p className="text-muted">{x.moreBody}</p>
        <div>
          <Link to="/contact" className={buttonClass({ variant: 'secondary' })}>
            {x.contact}
          </Link>
        </div>
      </Panel>
    </div>
  );
}

function matches(text: Text, lang: Lang, terms: string[]) {
  const hay = text[lang].toLowerCase();
  return terms.every((t) => hay.includes(t));
}

function FaqBody({ groups, query }: { groups: FaqGroup[]; query: string }) {
  const x = useText(helpText).faq;
  const { pick, lang } = useT();
  const terms = words(query);

  if (groups.length === 0) return <Empty illustration="empty-list" title={x.emptyTitle} body={x.emptyBody} />;

  if (terms.length === 0) {
    return (
      <div className="flex flex-col gap-10">
        <p aria-live="polite" className="type-small text-muted">
          {x.all(faqCount(groups), groups.length)}
        </p>
        <div className="grid gap-x-12 gap-y-10 lg:grid-cols-2">
          {groups.map((group) => (
            <section key={group.id} aria-labelledby={`faq-${group.id}`} className="flex flex-col gap-3">
              <h2 id={`faq-${group.id}`} className="type-heading">
                {pick(group.title)}
              </h2>
              <Accordion items={group.items.map((item) => ({ id: item.id, title: pick(item.question), content: <p>{pick(item.answer)}</p> }))} />
            </section>
          ))}
        </div>
      </div>
    );
  }

  const hits = groups
    .map((group) => ({ group, items: group.items.filter((item) => terms.every((t) => matches(item.question, lang, [t]) || matches(item.answer, lang, [t]))) }))
    .filter((g) => g.items.length > 0);
  const total = hits.reduce((n, g) => n + g.items.length, 0);

  return (
    <div className="flex flex-col gap-8">
      <p aria-live="polite" className={total > 0 ? 'type-small text-muted' : 'sr-only'}>
        {total > 0 ? x.hits(total, query) : x.noHitsTitle(query)}
      </p>
      {total === 0 ? (
        <Empty
          illustration="no-results"
          title={x.noHitsTitle(query)}
          body={x.noHitsBody}
          action={
            <div className="flex flex-wrap justify-center gap-3">
              <Link to="/contact" className={buttonClass({ variant: 'secondary' })}>
                {x.contact}
              </Link>
              <Button onClick={() => openChat(query)}>{x.ask}</Button>
            </div>
          }
        />
      ) : (
        hits.map(({ group, items }) => (
          <section key={group.id} aria-labelledby={`faq-hit-${group.id}`} className="flex max-w-3xl flex-col gap-4">
            <h2 id={`faq-hit-${group.id}`} className="type-heading">
              {pick(group.title)}
            </h2>
            <ul className="flex flex-col border-t border-line">
              {items.map((item) => (
                <li key={item.id} className="flex flex-col gap-2 border-b border-line py-4">
                  <h3 className="type-title">
                    <Highlight text={pick(item.question)} query={query} />
                  </h3>
                  <p className="text-muted">
                    <Highlight text={pick(item.answer)} query={query} />
                  </p>
                </li>
              ))}
            </ul>
          </section>
        ))
      )}
    </div>
  );
}

function FaqSkeleton() {
  const { t } = useT();
  return (
    <div role="status" aria-label={t.state.loading} className="grid gap-x-12 gap-y-10 lg:grid-cols-2">
      {Array.from({ length: 4 }, (_, i) => (
        <div key={i} className="flex flex-col gap-3">
          <Skeleton className="h-7 w-1/2" />
          {Array.from({ length: 3 }, (_, j) => (
            <Skeleton key={j} className="h-11 w-full" />
          ))}
        </div>
      ))}
    </div>
  );
}
