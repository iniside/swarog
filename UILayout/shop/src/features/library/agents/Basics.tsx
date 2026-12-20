import { useState } from 'react';
import { Thinking, AgentBlock } from '@kovan/ds/components/AgentUI';
import { AgentMessage, AgentSuggestion, SourceCitation } from '@kovan/ds/components/Platform';
import { ChatConversation, ChatNote, StreamedText, PromptChips, ChatComposer, ChatCard, ActionLog, ActionLogItem } from '@kovan/ds/components/AgentChat';
import { Badge } from '@kovan/ds/components/Feedback';
import { Button } from '@kovan/ds/components/Button';
import { useText } from '../../../i18n';
import { LibSection, Specimen, StateRow } from '../kit';
import { agentsText } from '../text/agents';

const noop = () => undefined;

export function BasicsSection() {
  const x = useText(agentsText);
  const b = x.basics;
  const c = x.common;
  const [opened, setOpened] = useState(0);
  return (
    <LibSection id="agent-basics" title={b.title} lead={b.lead}>
      <Specimen name="Thinking">
        <StateRow label={c.states.default}>
          <Thinking label={b.thinkingStock} />
          <Thinking label={b.thinkingReviews} />
        </StateRow>
      </Specimen>
      <Specimen name="AgentBlock">
        <StateRow label={c.states.withBadge} stack>
          <AgentBlock title={b.blockTitle} badge={<Badge tone="info">{c.agentBadge}</Badge>}>
            <p className="type-body">{b.blockBody}</p>
          </AgentBlock>
        </StateRow>
        <StateRow label={c.states.withoutBadge} stack>
          <AgentBlock title={b.blockPlainTitle}>
            <p className="type-body">{b.blockPlainBody}</p>
          </AgentBlock>
        </StateRow>
      </Specimen>
      <Specimen name="AgentMessage">
        <StateRow label={c.states.user} stack>
          <AgentMessage from="user" name={c.userName}>
            {b.userMsg}
          </AgentMessage>
        </StateRow>
        <StateRow label={c.states.agent} stack>
          <AgentMessage from="agent" name={c.agentName}>
            {b.agentMsg}
          </AgentMessage>
        </StateRow>
        <StateRow label={c.states.withActions} stack>
          <AgentMessage
            from="agent"
            name={c.agentName}
            actions={
              <Button variant="secondary" size="sm" onClick={noop}>
                {b.msgActionCompare}
              </Button>
            }
          >
            {b.agentMsg}
          </AgentMessage>
        </StateRow>
      </Specimen>
      <Specimen name="AgentSuggestion">
        <StateRow label={c.states.default} stack>
          <AgentSuggestion
            title={b.suggestionTitle}
            reason={b.suggestionReason}
            actions={
              <>
                <Button size="sm" onClick={noop}>
                  {c.accept}
                </Button>
                <Button variant="ghost" size="sm" onClick={noop}>
                  {c.dismiss}
                </Button>
              </>
            }
          />
        </StateRow>
      </Specimen>
      <Specimen name="SourceCitation" note={opened > 0 ? `${b.citeOpen} · ${opened}` : undefined}>
        <StateRow label={c.states.withScore} stack>
          <SourceCitation source={b.citeSource} passage={b.citePassage} score={0.92} scoreLabel={c.relevance} onOpen={() => setOpened((n) => n + 1)} />
        </StateRow>
        <StateRow label={c.states.withoutScore} stack>
          <SourceCitation source={b.citeSourceFaq} passage={b.citePassageFaq} />
        </StateRow>
      </Specimen>
    </LibSection>
  );
}

function LiveLog() {
  const x = useText(agentsText).chat;
  const [undone, setUndone] = useState<number[]>([]);
  const [expanded, setExpanded] = useState(false);
  const times = ['14:02', '14:03', '14:05'];
  return (
    <ActionLog title={x.logTitle} emptyText={x.logEmpty} count={x.logItems.length} expanded={expanded} onToggle={() => setExpanded((v) => !v)} toggleLabel={x.logToggle(expanded)}>
      {x.logItems.map((label, i) => (
        <ActionLogItem key={label} label={label} time={times[i] ?? ''} undone={undone.includes(i)} undoLabel={x.undo} undoneLabel={x.undone} onUndo={() => setUndone((u) => [...u, i])} />
      ))}
    </ActionLog>
  );
}

export function ChatSection() {
  const x = useText(agentsText);
  const h = x.chat;
  const c = x.common;
  const [draft, setDraft] = useState('');
  const [sent, setSent] = useState<string[]>([]);
  const [typing, setTyping] = useState(h.composerTyping);
  const card = (
    <ChatCard
      title={h.cardTitle}
      icon="flame"
      badge={<Badge tone="success">{h.cardBadge}</Badge>}
      actions={
        <>
          <Button size="sm" onClick={noop}>
            {c.addToCart}
          </Button>
          <Button variant="ghost" size="sm" onClick={noop}>
            {c.details}
          </Button>
        </>
      }
    >
      <p className="type-small text-muted">{h.cardBody}</p>
    </ChatCard>
  );
  return (
    <LibSection id="agent-chat" title={h.title} lead={h.lead}>
      <Specimen name={h.composedName} note={h.composedNote} proposed>
        <div className="grid max-w-xl gap-5 rounded-skin border-hairline border-line bg-ground p-4">
          <ChatConversation label={h.convoLabel}>
            <ChatNote>{h.note}</ChatNote>
            <AgentMessage from="user" name={c.userName}>
              {h.q}
            </AgentMessage>
            <AgentMessage from="agent" name={c.agentName}>
              <StreamedText shown={h.a} full={h.a} done />
            </AgentMessage>
            {card}
            <LiveLog />
          </ChatConversation>
          <ChatComposer value="" onChange={noop} onSubmit={noop} label={h.composerLabel} placeholder={h.composerPlaceholder} sendLabel={h.send} />
        </div>
      </Specimen>
      <Specimen name="ChatConversation" proposed>
        <StateRow label={c.states.default} stack>
          <ChatConversation label={h.convoLabel}>
            <AgentMessage from="user" name={c.userName}>
              {h.q}
            </AgentMessage>
            <AgentMessage from="agent" name={c.agentName}>
              {h.streamFull}
            </AgentMessage>
          </ChatConversation>
        </StateRow>
      </Specimen>
      <Specimen name="ChatNote" proposed>
        <StateRow label={c.states.default} stack>
          <ChatNote>{h.note}</ChatNote>
        </StateRow>
      </Specimen>
      <Specimen name="StreamedText" proposed>
        <StateRow label={h.streamStates.streaming} stack>
          <StreamedText shown={h.streamShown} full={h.streamFull} done={false} />
        </StateRow>
        <StateRow label={h.streamStates.done} stack>
          <StreamedText shown={h.streamFull} full={h.streamFull} done />
        </StateRow>
      </Specimen>
      <Specimen name="PromptChips" proposed>
        <StateRow label={h.chipsStates.enabled} stack>
          <PromptChips label={h.chipsLabel} prompts={h.chips} onPick={setDraft} />
        </StateRow>
        <StateRow label={h.chipsStates.disabled} stack>
          <PromptChips label={h.chipsLabel} prompts={h.chips} onPick={noop} disabled />
        </StateRow>
      </Specimen>
      <Specimen name="ChatComposer" proposed note={sent.length > 0 ? sent[sent.length - 1] : undefined}>
        <StateRow label={h.composerStates.empty} stack>
          <ChatComposer
            value={draft}
            onChange={setDraft}
            onSubmit={(v) => {
              setSent((s) => [...s, v]);
              setDraft('');
            }}
            label={h.composerLabel}
            placeholder={h.composerPlaceholder}
            sendLabel={h.send}
          />
        </StateRow>
        <StateRow label={h.composerStates.typing} stack>
          <ChatComposer value={typing} onChange={setTyping} onSubmit={noop} label={h.composerLabel} placeholder={h.composerPlaceholder} sendLabel={h.send} />
        </StateRow>
        <StateRow label={h.composerStates.disabled} stack>
          <ChatComposer value="" onChange={noop} onSubmit={noop} label={h.composerLabel} placeholder={h.composerPlaceholder} sendLabel={h.send} disabled />
        </StateRow>
      </Specimen>
      <Specimen name="ChatCard" proposed>
        <StateRow label={h.cardStates.withBadge} stack>
          {card}
        </StateRow>
        <StateRow label={h.cardStates.plain} stack>
          <ChatCard title={h.cardPlainTitle} icon="truck">
            <p className="type-small text-muted">{h.cardPlainBody}</p>
          </ChatCard>
        </StateRow>
      </Specimen>
      <Specimen name="ActionLog / ActionLogItem" proposed>
        <StateRow label={h.logStates.live} stack>
          <LiveLog />
        </StateRow>
        <StateRow label={h.logStates.undone} stack>
          <ActionLog title={h.logTitle} emptyText={h.logEmpty} count={2} expanded={false} onToggle={noop} toggleLabel={h.logToggle(false)}>
            <ActionLogItem label={h.logItems[0] ?? ''} time="14:02" undone undoLabel={h.undo} undoneLabel={h.undone} />
            <ActionLogItem label={h.logItems[1] ?? ''} time="14:03" undone={false} undoLabel={h.undo} undoneLabel={h.undone} onUndo={noop} />
          </ActionLog>
        </StateRow>
        <StateRow label={h.logStates.empty} stack>
          <ActionLog title={h.logTitle} emptyText={h.logEmpty} count={0} expanded={false} onToggle={noop} toggleLabel={h.logToggle(false)}>
            {null}
          </ActionLog>
        </StateRow>
      </Specimen>
    </LibSection>
  );
}
