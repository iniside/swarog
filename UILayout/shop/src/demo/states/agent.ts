import { setAgentScenario } from '../../api/agent';
import type { AgentScenario } from '../../api/agent';
import type { Text } from '../../api/contract/catalog';
import { openChat, sendChat } from '../../state/chat';
import { useSession } from '../../state/session';
import type { DemoState } from '../types';

const group: Text = { en: 'Agents', pl: 'Agenci' };

const myAgentState = (scenario: AgentScenario, label: Text): DemoState => ({
  id: `agent-mine-${scenario}`,
  group,
  label,
  path: '/account/agent',
  setup: () => {
    setAgentScenario(scenario);
    useSession.getState().signIn();
  },
});

export const agentStates: DemoState[] = [
  { id: 'agent-chat-open', group, label: { en: 'Chat panel open', pl: 'Otwarty panel czatu' }, path: '/', setup: () => openChat() },
  {
    id: 'agent-chat-cart',
    group,
    label: { en: 'Chat with an agent-built cart', pl: 'Czat z koszykiem od agenta' },
    path: '/',
    setup: () => {
      openChat();
      sendChat('build me a starter kitchen set under 1200 zł');
    },
  },
  {
    id: 'agent-search',
    group,
    label: { en: 'Agentic search', pl: 'Wyszukiwanie agentowe' },
    path: `/search?q=${encodeURIComponent('gift for my father under 400 zł who cooks a lot')}`,
  },
  myAgentState('normal', { en: 'My agent: normal', pl: 'Mój agent: zwykły stan' }),
  myAgentState('pending', { en: 'My agent: approvals waiting', pl: 'Mój agent: prośby czekają na zgodę' }),
  myAgentState('none', { en: 'My agent: not set up', pl: 'Mój agent: nie połączono' }),
  myAgentState('over', { en: 'My agent: over budget', pl: 'Mój agent: budżet przekroczony' }),
];
