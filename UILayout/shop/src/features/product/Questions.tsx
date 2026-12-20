import { useState } from 'react';
import type { FormEvent } from 'react';
import { Input, Textarea } from '@kovan/ds/components/Field';
import { Button } from '@kovan/ds/components/Button';
import { Skeleton } from '@kovan/ds/components/Feedback';
import { useToast } from '@kovan/ds/components/Overlay';
import { QaItem } from '@kovan/ds/components/ProductDetail';
import type { Family, Question } from '../../api/contract/catalog';
import { catalog } from '../../api/catalog';
import { Empty, StateView } from '../../app/StateView';
import type { Async } from '../../lib/useAsync';
import { useT, useText } from '../../i18n';
import { productSectionsText } from '../../i18n/productSections';
import { useSession } from '../../state/session';
import { emit } from '../../state/hood';

function QuestionsSkeleton() {
  const { t } = useT();
  return (
    <div className="flex flex-col gap-6">
      {[0, 1, 2].map((n) => (
        <div key={n} className="flex flex-col gap-2 border-b border-line pb-5">
          <Skeleton className="h-6 w-3/4" label={n === 0 ? t.state.loading : undefined} />
          <Skeleton className="h-4 w-1/3" />
          <Skeleton className="h-16 w-full" />
        </div>
      ))}
    </div>
  );
}

function AskForm({ family, onAdded }: { family: Family; onAdded: (q: Question) => void }) {
  const x = useText(productSectionsText);
  const toast = useToast();
  const customerName = useSession((s) => s.customer?.name);
  const [name, setName] = useState(customerName ?? '');
  const [text, setText] = useState('');
  const [tried, setTried] = useState(false);
  const [sending, setSending] = useState(false);
  const nameError = name.trim().length < 2 ? x.nameError : undefined;
  const textError = text.trim().length < 10 ? x.questionShort : text.trim().length > 500 ? x.questionLong : undefined;

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    setTried(true);
    if (nameError || textError || sending) return;
    setSending(true);
    try {
      const question = await catalog.ask(family.id, text.trim(), name.trim());
      onAdded(question);
      setText('');
      setTried(false);
      toast({ title: x.sentTitle, body: x.sentBody, tone: 'success' });
      emit({
        name: 'catalog.question_asked',
        plain: { en: productSectionsText.en.hoodPlain, pl: productSectionsText.pl.hoodPlain },
        source: 'shop',
        destination: 'swarog',
        path: ['shop', 'swarog'],
        payload: { family_id: family.id, question_id: question.id, pending: true },
        proposed: true,
      });
    } catch {
      toast({ title: x.failTitle, body: x.failBody, tone: 'danger' });
    } finally {
      setSending(false);
    }
  };

  return (
    <form noValidate onSubmit={submit} className="flex flex-col gap-4 rounded-skin border-skin border-line bg-surface p-6" aria-labelledby="ask-title">
      <div className="flex flex-col gap-1">
        <h3 id="ask-title" className="type-title">{x.askTitle}</h3>
        <p className="type-small text-muted">{x.askIntro}</p>
      </div>
      <Input
        label={x.nameLabel}
        hint={x.nameHint}
        value={name}
        autoComplete="name"
        maxLength={60}
        onChange={(event) => setName(event.target.value)}
        error={tried ? nameError : undefined}
        aria-invalid={tried && nameError ? true : undefined}
      />
      <Textarea
        label={x.questionLabel}
        hint={x.questionHint}
        value={text}
        rows={4}
        onChange={(event) => setText(event.target.value)}
        error={tried ? textError : undefined}
        aria-invalid={tried && textError ? true : undefined}
      />
      <div>
        <Button type="submit" loading={sending}>
          {x.submit}
        </Button>
      </div>
    </form>
  );
}

export function Questions({
  family,
  state,
  reload,
  added,
  onAdded,
}: {
  family: Family;
  state: Async<Question[]>;
  reload: () => void;
  added: Question[];
  onAdded: (q: Question) => void;
}) {
  const x = useText(productSectionsText);
  const { pick, date } = useT();
  return (
    <div className="grid gap-8 lg:grid-cols-3">
      <section aria-labelledby="qa-title" className="flex flex-col gap-2 lg:col-span-2">
        <h3 id="qa-title" className="sr-only">{x.questionsTitle}</h3>
        <StateView state={state} reload={reload} skeleton={<QuestionsSkeleton />}>
          {(loaded) => {
            const all = [...added, ...loaded.filter((q) => !added.some((a) => a.id === q.id))];
            if (all.length === 0) return <Empty title={x.questionsEmptyTitle} body={x.questionsEmptyBody} />;
            return (
              <ul aria-live="polite">
                {all.map((q) => (
                  <li key={q.id}>
                    <QaItem
                      question={pick(q.text)}
                      author={x.askedBy(q.author)}
                      asked={date(q.asked_at)}
                      pending={q.pending || !q.answer ? x.pending : undefined}
                      answer={
                        q.answer && !q.pending
                          ? {
                              by: q.answer.by === 'forge' ? x.byForge : x.byBuyer,
                              author: q.answer.author,
                              text: pick(q.answer.text),
                              forge: q.answer.by === 'forge',
                              at: date(q.answer.at),
                            }
                          : undefined
                      }
                    />
                  </li>
                ))}
              </ul>
            );
          }}
        </StateView>
      </section>
      <div className="lg:col-span-1">
        <AskForm family={family} onAdded={onAdded} />
      </div>
    </div>
  );
}
