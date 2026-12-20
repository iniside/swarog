import { useEffect, useRef, useState } from 'react';
import { Link, useLocation, useNavigate } from 'react-router';
import { useReducedMotion } from 'motion/react';
import { Drawer } from '@kovan/ds/components/Overlay';
import { AgentMessage } from '@kovan/ds/components/Platform';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { StatusPill } from '@kovan/ds/components/Feedback';
import { Thinking } from '@kovan/ds/components/AgentUI';
import { ActionLog, ActionLogItem, ChatCard, ChatComposer, ChatConversation, ChatNote, PromptChips, StreamedText } from '@kovan/ds/components/AgentChat';
import { Icon } from '@kovan/ds/icons';
import { cx } from '@kovan/ds/lib/cx';
import { useOrderStore } from '../../api/orders';
import { closeChat, openChat, registerChatHandler, resetChat, sendChat, undoAction, useChat } from '../../state/chat';
import type { ChatAttachment, ChatMessage } from '../../state/chat';
import { useT, useText } from '../../i18n';
import { agentText } from '../../i18n/agent';
import { agentChatText, orderStateText } from '../../i18n/agentChat';
import { handleChat } from './chatBrain';
import { CartDiff } from './CartDiff';
import { useStream } from './useStream';

const streamed = new Set<string>();

function useWide(): boolean {
  const query = '(min-width: 48rem)';
  const [wide, setWide] = useState(() => typeof window !== 'undefined' && window.matchMedia(query).matches);
  useEffect(() => {
    const media = window.matchMedia(query);
    const update = () => setWide(media.matches);
    update();
    media.addEventListener('change', update);
    return () => media.removeEventListener('change', update);
  }, []);
  return wide;
}

function AgentText({ id, text }: { id: string; text: string }) {
  const [fresh] = useState(() => !streamed.has(id));
  useEffect(() => {
    streamed.add(id);
  }, [id]);
  const { shown, done } = useStream(text, fresh);
  return fresh ? <StreamedText shown={shown} full={text} done={done} /> : <StreamedText shown={text} full={text} done />;
}

function OrderAttachment({ orderId }: { orderId: string }) {
  const { pick, money, date } = useT();
  const x = useText(agentChatText);
  const c = useText(agentText).chat;
  const order = useOrderStore((s) => s.orders.find((o) => o.id === orderId));
  if (!order) return null;
  const tone = order.state === 'paid' || order.state === 'fulfilled' ? 'success' : order.state === 'pending' ? 'warning' : order.state === 'cancelled' ? 'neutral' : 'info';
  return (
    <ChatCard
      title={x.orderCard(order.number)}
      icon="truck"
      badge={<StatusPill tone={tone} label={pick(orderStateText[order.state])} />}
      actions={
        <Link to={`/account/orders/${order.id}`} className={buttonClass({ variant: 'secondary', size: 'sm' })}>
          {c.openOrder}
        </Link>
      }
    >
      <p className="type-small text-muted">
        {x.placed(date(order.placed_at))} · {x.lines(order.lines.length)} · <span className="tabular-nums">{money(order.lines.reduce((sum, l) => sum + l.unit_price * l.quantity, 0))}</span>
      </p>
    </ChatCard>
  );
}

function Attachment({ message, attachment }: { message: ChatMessage; attachment: ChatAttachment }) {
  const { pick } = useT();
  const x = useText(agentChatText);
  if (attachment.kind === 'cart-diff') return <CartDiff messageId={message.id} diff={attachment} />;
  if (attachment.kind === 'order') return <OrderAttachment orderId={attachment.order_id} />;
  if (attachment.kind === 'return') {
    return (
      <ChatCard
        title={x.returnCard}
        icon="undo"
        actions={
          <Link to={`/account/orders/${attachment.order_id}/return`} className={buttonClass({ variant: 'secondary', size: 'sm' })}>
            {x.openReturn}
          </Link>
        }
      >
        <p className="type-small text-muted">{x.returnBody}</p>
      </ChatCard>
    );
  }
  return (
    <Link to={attachment.to} className={buttonClass({ variant: 'secondary', size: 'sm' })}>
      {pick(attachment.label)}
    </Link>
  );
}

function Conversation() {
  const { pick } = useT();
  const c = useText(agentText).chat;
  const x = useText(agentChatText);
  const messages = useChat((s) => s.messages);
  const thinking = useChat((s) => s.thinking);
  const reduced = useReducedMotion();
  const end = useRef<HTMLDivElement>(null);
  useEffect(() => {
    end.current?.scrollIntoView({ block: 'end', behavior: reduced ? 'auto' : 'smooth' });
  }, [messages.length, thinking, reduced]);
  return (
    <div className="flex flex-col gap-5">
      <ChatNote>{c.note}</ChatNote>
      <ChatConversation label={x.conversation}>
        <AgentMessage from="agent" name={x.agent}>
          <p className="type-body">{c.intro}</p>
        </AgentMessage>
        {messages.map((m) =>
          m.from === 'user' ? (
            <AgentMessage key={m.id} from="user" name={x.you}>
              <p className="type-body">{pick(m.text)}</p>
            </AgentMessage>
          ) : (
            <AgentMessage key={m.id} from="agent" name={x.agent} className="w-full">
              <div className="flex flex-col gap-3">
                <AgentText id={m.id} text={pick(m.text)} />
                {m.attachment ? <Attachment message={m} attachment={m.attachment} /> : null}
              </div>
            </AgentMessage>
          ),
        )}
      </ChatConversation>
      {thinking ? <Thinking label={x.thinking} /> : null}
      <PromptChips label={x.promptsLabel} prompts={c.prompts} onPick={(p) => sendChat(p)} disabled={thinking} />
      <div ref={end} />
    </div>
  );
}

function Footer() {
  const { pick, time } = useT();
  const c = useText(agentText).chat;
  const x = useText(agentChatText);
  const actions = useChat((s) => s.actions);
  const draft = useChat((s) => s.draft);
  const setDraft = useChat((s) => s.setDraft);
  const thinking = useChat((s) => s.thinking);
  const [expanded, setExpanded] = useState(false);
  const visible = expanded ? actions : actions.slice(0, 1);
  return (
    <div className="flex flex-col gap-3">
      <ActionLog
        title={c.log}
        emptyText={c.logEmpty}
        count={actions.length}
        expanded={expanded}
        onToggle={() => setExpanded((v) => !v)}
        toggleLabel={expanded ? x.showLess : x.showAll(actions.length)}
      >
        {visible.map((a) => (
          <ActionLogItem
            key={a.id}
            label={pick(a.label)}
            time={time(a.at)}
            undone={a.undone}
            undoLabel={x.undo}
            undoneLabel={x.undone}
            onUndo={a.undo ? () => undoAction(a.id) : undefined}
          />
        ))}
      </ActionLog>
      <ChatComposer value={draft} onChange={setDraft} onSubmit={sendChat} label={c.input} placeholder={c.placeholder} sendLabel={c.send} disabled={thinking} />
    </div>
  );
}

export function ChatPanel() {
  const c = useText(agentText).chat;
  const open = useChat((s) => s.open);
  const hasHistory = useChat((s) => s.messages.length > 0 || s.actions.length > 0);
  const wide = useWide();
  const navigate = useNavigate();
  const location = useLocation();
  const navRef = useRef(navigate);
  const locRef = useRef(location);
  useEffect(() => {
    navRef.current = navigate;
    locRef.current = location;
  });
  useEffect(
    () =>
      registerChatHandler((text) =>
        handleChat(text, {
          navigate: (to) => {
            void navRef.current(to);
          },
          here: () => `${locRef.current.pathname}${locRef.current.search}`,
        }),
      ),
    [],
  );
  return (
    <Drawer open={open} onClose={closeChat} title={c.title} closeLabel={c.close} side={wide ? 'right' : 'bottom'} footer={<Footer />}>
      {hasHistory ? (
        <div className="mb-4 flex justify-end">
          <Button variant="ghost" size="sm" onClick={resetChat} iconStart={<Icon name="refresh" size="sm" aria-hidden="true" />}>
            {c.reset}
          </Button>
        </div>
      ) : null}
      <Conversation />
    </Drawer>
  );
}

export function ChatLauncher({ className }: { className?: string }) {
  const c = useText(agentText).chat;
  const x = useText(agentChatText);
  const open = useChat((s) => s.open);
  return (
    <Button
      variant="ghost"
      size="md"
      aria-label={c.open}
      aria-haspopup="dialog"
      aria-expanded={open}
      onClick={() => openChat()}
      className={cx('min-h-11 px-2 sm:px-4', className)}
      iconStart={<Icon name="sparkles" size="md" aria-hidden="true" className="text-accent" />}
    >
      <span className="sr-only sm:not-sr-only">{x.ask}</span>
    </Button>
  );
}
