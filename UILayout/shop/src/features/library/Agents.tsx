import { agentsText } from './text/agents';
import { BasicsSection, ChatSection } from './agents/Basics';
import { SearchSection, AccountSection } from './agents/SearchAccount';
import { PlatformSection, DemoSection } from './agents/PlatformDemo';

export function AgentsSection() {
  return (
    <>
      <BasicsSection />
      <ChatSection />
      <SearchSection />
      <AccountSection />
      <PlatformSection />
      <DemoSection />
    </>
  );
}

const { en, pl } = agentsText;

export const agentsNav: { id: string; en: string; pl: string }[] = [
  { id: 'agent-basics', en: en.nav.basics, pl: pl.nav.basics },
  { id: 'agent-chat', en: en.nav.chat, pl: pl.nav.chat },
  { id: 'agent-search', en: en.nav.search, pl: pl.nav.search },
  { id: 'agent-account', en: en.nav.account, pl: pl.nav.account },
  { id: 'platform', en: en.nav.platform, pl: pl.nav.platform },
  { id: 'demo', en: en.nav.demo, pl: pl.nav.demo },
];
