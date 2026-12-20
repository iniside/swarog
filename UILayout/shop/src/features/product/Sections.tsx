import { useEffect, useId, useState } from 'react';
import { useReducedMotion } from 'motion/react';
import { SourceFrame, SpecTable, TabStrip } from '@kovan/ds/components/ProductDetail';
import type { Family, Question } from '../../api/contract/catalog';
import { catalog } from '../../api/catalog';
import { useAsync } from '../../lib/useAsync';
import { useT, useText } from '../../i18n';
import { productSectionsText } from '../../i18n/productSections';
import type { Cite } from '../agent/slots';
import { Reviews } from './Reviews';
import { Questions } from './Questions';

type Tab = 'spec' | 'care' | 'reviews' | 'questions';

const tabOf: Record<Cite['kind'], Tab> = { spec: 'spec', care: 'care', review: 'reviews' };

const sentences = (text: string) =>
  text
    .split(/(?<=[.!?])\s+/)
    .map((s) => s.trim())
    .filter(Boolean);

export function ProductSections({ family, cite, onCite }: { family: Family; cite: Cite | null; onCite: (cite: Cite | null) => void }) {
  const x = useText(productSectionsText);
  const { pick } = useT();
  const reduce = useReducedMotion();
  const base = useId();
  const [tab, setTab] = useState<Tab>('spec');
  const [added, setAdded] = useState<{ family: string; items: Question[] }>({ family: family.id, items: [] });
  const questions = useAsync(() => catalog.questions(family.id), [family.id]);
  const addedHere = added.family === family.id ? added.items : [];

  const idOf = (kind: Cite['kind'], index: number) => `${base}-${kind}-${index}`;

  useEffect(() => {
    if (cite) setTab(tabOf[cite.kind]);
  }, [cite]);

  useEffect(() => {
    if (!cite || tab !== tabOf[cite.kind]) return;
    const frame = requestAnimationFrame(() => {
      const target = document.getElementById(idOf(cite.kind, cite.index)) ?? (cite.kind === 'care' ? document.getElementById(`${base}-care`) : null);
      target?.scrollIntoView({ block: 'center', behavior: reduce ? 'auto' : 'smooth' });
    });
    return () => cancelAnimationFrame(frame);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [cite, tab, reduce]);

  const onAdded = (question: Question) =>
    setAdded((prev) => ({ family: family.id, items: [question, ...(prev.family === family.id ? prev.items : [])] }));

  const mark = { label: x.sourceLabel, clearLabel: x.sourceClear, onClear: () => onCite(null) };
  const careLines = sentences(pick(family.care));
  const careCited = cite?.kind === 'care' ? Math.min(Math.max(cite.index, 0), Math.max(careLines.length - 1, 0)) : null;
  const questionCount = questions.status === 'ready' ? questions.data.filter((q) => !addedHere.some((a) => a.id === q.id)).length + addedHere.length : undefined;

  const items = [
    { id: 'spec', label: x.tabSpec },
    { id: 'care', label: x.tabCare },
    { id: 'reviews', label: x.tabReviews(Math.max(family.review_count, family.reviews.length)) },
    { id: 'questions', label: x.tabQuestions(questionCount) },
  ];

  return (
    <section aria-label={x.tabsLabel} className="flex flex-col">
      <TabStrip items={items} active={tab} onChange={(id) => setTab(id as Tab)} label={x.tabsLabel}>
        {tab === 'spec' ? (
          family.specs.length ? (
            <SpecTable
              caption={x.specCaption}
              rows={family.specs.map((s) => ({ label: pick(s.label), value: pick(s.value) }))}
              rowId={(index) => idOf('spec', index)}
              highlight={cite?.kind === 'spec' ? { ...mark, index: cite.index } : undefined}
            />
          ) : (
            <p className="type-body text-muted">{x.specEmpty}</p>
          )
        ) : null}
        {tab === 'care' ? (
          <div id={`${base}-care`} className="flex max-w-prose flex-col gap-2">
            <h3 className="type-title">{x.careTitle}</h3>
            {careLines.length ? (
              <ol className="flex flex-col gap-1">
                {careLines.map((line, index) => (
                  <li key={index}>
                    <SourceFrame id={idOf('care', index)} mark={careCited === index ? mark : undefined} className="px-3 py-2">
                      <p className="type-body">{line}</p>
                    </SourceFrame>
                  </li>
                ))}
              </ol>
            ) : (
              <p className="type-body text-muted">{x.careEmpty}</p>
            )}
          </div>
        ) : null}
        {tab === 'reviews' ? <Reviews family={family} cite={cite} onCite={onCite} idFor={(index) => idOf('review', index)} /> : null}
        {tab === 'questions' ? <Questions family={family} state={questions} reload={questions.reload} added={addedHere} onAdded={onAdded} /> : null}
      </TabStrip>
    </section>
  );
}
