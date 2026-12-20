import { create } from 'zustand';
import type { Text } from '../api/contract/catalog';
import type { CartItem } from './cart';
import { clock } from './clock';

export type CartDiffStatus = 'proposed' | 'accepted' | 'rejected' | 'undone';

export type ChatAttachment =
  | { kind: 'cart-diff'; before: CartItem[]; after: CartItem[]; budget: number; notes: Text[]; status: CartDiffStatus }
  | { kind: 'order'; order_id: string }
  | { kind: 'return'; order_id: string; product_id?: string; return_id?: string }
  | { kind: 'link'; to: string; label: Text };

export interface ChatMessage {
  id: string;
  at: number;
  from: 'user' | 'agent';
  text: Text;
  attachment?: ChatAttachment;
}

export interface ChatAction {
  id: string;
  at: number;
  label: Text;
  undo?: () => void;
  undone: boolean;
}

export type ChatHandler = (text: string) => Promise<void>;

interface ChatState {
  open: boolean;
  draft: string;
  thinking: boolean;
  messages: ChatMessage[];
  actions: ChatAction[];
  queue: string[];
  setDraft: (draft: string) => void;
  close: () => void;
}

export const useChat = create<ChatState>((set) => ({
  open: false,
  draft: '',
  thinking: false,
  messages: [],
  actions: [],
  queue: [],
  setDraft: (draft) => set({ draft }),
  close: () => set({ open: false }),
}));

let seq = 0;
const nextId = (prefix: string) => `${prefix}${++seq}`;
let handler: ChatHandler | undefined;

export function openChat(prefill?: string) {
  useChat.setState((s) => ({ open: true, draft: prefill ?? s.draft }));
}

export function closeChat() {
  useChat.setState({ open: false });
}

export function say(text: Text, attachment?: ChatAttachment): string {
  const id = nextId('m');
  useChat.setState((s) => ({ messages: [...s.messages, { id, at: clock.now(), from: 'agent', text, attachment }] }));
  return id;
}

export function updateAttachment(id: string, patch: Partial<ChatAttachment>) {
  useChat.setState((s) => ({
    messages: s.messages.map((m) => (m.id === id && m.attachment ? { ...m, attachment: { ...m.attachment, ...patch } as ChatAttachment } : m)),
  }));
}

export function logAction(label: Text, undo?: () => void): string {
  const id = nextId('a');
  useChat.setState((s) => ({ actions: [{ id, at: clock.now(), label, undo, undone: false }, ...s.actions] }));
  return id;
}

export function undoAction(id: string) {
  const action = useChat.getState().actions.find((a) => a.id === id);
  if (!action || action.undone || !action.undo) return;
  action.undo();
  useChat.setState((s) => ({ actions: s.actions.map((a) => (a.id === id ? { ...a, undone: true } : a)) }));
}

async function run(text: string) {
  if (!handler) {
    useChat.setState((s) => ({ queue: [...s.queue, text] }));
    return;
  }
  useChat.setState({ thinking: true });
  try {
    await handler(text);
  } finally {
    useChat.setState({ thinking: false });
  }
}

export function sendChat(text: string) {
  const clean = text.trim();
  if (!clean) return;
  const id = nextId('m');
  useChat.setState((s) => ({ open: true, draft: '', messages: [...s.messages, { id, at: clock.now(), from: 'user', text: { en: clean, pl: clean } }] }));
  void run(clean);
}

export function registerChatHandler(next: ChatHandler) {
  handler = next;
  const queued = useChat.getState().queue;
  if (queued.length > 0) {
    useChat.setState({ queue: [] });
    void queued.reduce<Promise<void>>((chain, text) => chain.then(() => run(text)), Promise.resolve());
  }
  return () => {
    if (handler === next) handler = undefined;
  };
}

export function resetChat() {
  useChat.setState({ messages: [], actions: [], queue: [], draft: '', thinking: false });
}
