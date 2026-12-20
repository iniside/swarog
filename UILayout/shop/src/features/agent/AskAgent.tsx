import { useEffect, useRef, useState, type FormEvent } from 'react';
import { Link } from 'react-router';
import { AgentBlock, Thinking } from '@kovan/ds/components/AgentUI';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Badge } from '@kovan/ds/components/Feedback';
import { Input } from '@kovan/ds/components/Field';
import { AgentMessage, HoodMarker, SourceCitation } from '@kovan/ds/components/Platform';
import type { Family } from '../../api/contract/catalog';
import { useT, useText } from '../../i18n';
import { agentAskText } from '../../i18n/agentAsk';
import { emit } from '../../state/hood';
import { useSettings } from '../../state/settings';
import { answer, suggestions, type Answer } from './answers';
import type { Cite } from './types';
import { useStream, useThinking } from './useStream';

interface Turn {
  id: number;
  question: string;
  answer: Answer;
}

export const chipButton =
  'focus-ring inline-flex min-h-11 items-center rounded-pill border-skin border-line px-4 type-small text-text transition motion-strike duration-quick hover:border-accent';

export function AskAgent({ family, onCite }: { family: Family; onCite?: (cite: Cite | null) => void }) {
  const x = useText(agentAskText);
  const { pick } = useT();
  const hood = useSettings((s) => s.hood);
  const [turns, setTurns] = useState<Turn[]>([]);
  const [draft, setDraft] = useState('');
  const seq = useRef(0);
  const landed = useRef(-1);

  useEffect(() => setTurns([]), [family.id]);

  const current = turns[turns.length - 1];
  const earlier = turns.slice(0, -1);
  const thinking = useThinking(current?.id ?? 'idle', 700);
  const full = current ? pick(current.answer.text) : '';
  const { shown, done } = useStream(full, Boolean(current) && !thinking);

  useEffect(() => {
    if (!current || !done || landed.current === current.id) return;
    landed.current = current.id;
    const cite = current.answer.evidence?.cite;
    if (cite) onCite?.(cite);
    emit({
      name: 'agent.product_answer',
      plain: { en: agentAskText.en.hoodAnswer, pl: agentAskText.pl.hoodAnswer },
      source: 'shop',
      destination: 'swarog',
      path: ['shop', 'swarog'],
      payload: { family_id: family.id, question: current.question, topic: current.answer.topic, cite: cite ?? null },
      proposed: true,
    });
  }, [current, done, onCite, family.id]);

  const ask = (question: string) => {
    const q = question.trim();
    if (!q) return;
    seq.current += 1;
    const turn = { id: seq.current, question: q, answer: answer(family, q) };
    setTurns((list) => [...list, turn].slice(-5));
    setDraft('');
  };

  const submit = (event: FormEvent) => {
    event.preventDefault();
    ask(draft);
  };

  const clear = () => {
    setTurns([]);
    onCite?.(null);
  };

  return (
    <AgentBlock title={x.askTitle(pick(family.name))} badge={<Badge tone="accent">{x.badge}</Badge>}>
      <p className="type-small text-muted">{x.simulated}</p>

      <div role="group" aria-label={x.suggested} className="flex flex-wrap gap-2">
        {suggestions(family).map((q) => (
          <button key={q.en} type="button" className={chipButton} onClick={() => ask(pick(q))}>
            {pick(q)}
          </button>
        ))}
      </div>

      <form onSubmit={submit} className="flex flex-col gap-3 sm:flex-row sm:items-end">
        <Input label={x.askLabel} value={draft} onChange={(e) => setDraft(e.target.value)} placeholder={x.askPlaceholder} className="flex-1" autoComplete="off" />
        <Button type="submit" disabled={!draft.trim()}>
          {x.ask}
        </Button>
      </form>

      {earlier.length > 0 ? (
        <div className="flex flex-col gap-3 border-t-hairline border-line pt-4">
          <h3 className="type-caption text-muted">{x.history}</h3>
          {earlier.map((turn) => (
            <div key={turn.id} className="flex flex-col gap-2 opacity-80">
              <AgentMessage from="user" name={x.you}>
                <p className="type-small">{turn.question}</p>
              </AgentMessage>
              <AgentMessage from="agent" name={x.agent}>
                <p className="type-small">{pick(turn.answer.text)}</p>
              </AgentMessage>
            </div>
          ))}
        </div>
      ) : null}

      {current ? (
        <div className="flex flex-col gap-3">
          <AgentMessage from="user" name={x.you}>
            <p>{current.question}</p>
          </AgentMessage>
          <AgentMessage
            from="agent"
            name={x.agent}
            actions={
              done ? (
                <>
                  {current.answer.evidence?.cite ? (
                    <Button variant="secondary" size="sm" onClick={() => onCite?.(current.answer.evidence!.cite!)}>
                      {x.showInPage}
                    </Button>
                  ) : null}
                  {current.answer.contact ? (
                    <Link to="/contact" className={buttonClass({ variant: 'secondary', size: 'sm' })}>
                      {x.contact}
                    </Link>
                  ) : null}
                  <Button variant="ghost" size="sm" onClick={clear}>
                    {x.clear}
                  </Button>
                </>
              ) : null
            }
          >
            <div aria-live="polite" className="flex flex-col gap-3">
              {thinking ? (
                <Thinking label={x.thinking} />
              ) : (
                <>
                  <p aria-hidden="true">{shown}</p>
                  <p className="sr-only">{done ? full : ''}</p>
                </>
              )}
              {done && current.answer.evidence ? (
                <HoodMarker on={hood} label="erp.catalog">
                  <SourceCitation
                    source={pick(current.answer.evidence.source)}
                    passage={pick(current.answer.evidence.passage)}
                    onOpen={current.answer.evidence.cite ? () => onCite?.(current.answer.evidence!.cite!) : undefined}
                  />
                </HoodMarker>
              ) : null}
              {done && !current.answer.evidence && !current.answer.contact ? <p className="type-caption text-muted">{x.noSource}</p> : null}
            </div>
          </AgentMessage>
        </div>
      ) : null}
    </AgentBlock>
  );
}
