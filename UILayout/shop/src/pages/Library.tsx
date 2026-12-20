import { useState } from 'react';
import { Switch } from '@kovan/ds/components/Choice';
import { useT, useText } from '../i18n';
import { AllSkinsContext } from '../features/library/kit';
import { FoundationsSection, foundationsNav } from '../features/library/Foundations';
import { ControlsSection, controlsNav } from '../features/library/Controls';
import { CommerceSection, commerceNav } from '../features/library/Commerce';
import { FlowSection, flowNav } from '../features/library/Flow';
import { AgentsSection, agentsNav } from '../features/library/Agents';

const text = {
  en: {
    title: 'Component library',
    lead: 'Every token and every component of the KOVAN design system, in all its states. The shop pages are built only from what is on this page. Switch skin, dark or light and language in the demo bar; everything here follows.',
    allSkins: 'Show every specimen in all three skins',
    allSkinsHint: 'Forge, Paper and Pop side by side, in the current dark or light mode.',
    nav: 'Library sections',
  },
  pl: {
    title: 'Biblioteka komponentów',
    lead: 'Każdy token i każdy komponent systemu KOVAN, we wszystkich stanach. Strony sklepu są zbudowane wyłącznie z tego, co widać tutaj. Skórkę, tryb ciemny lub jasny i język zmienia pasek demo; wszystko tutaj za nim podąża.',
    allSkins: 'Pokaż każdy okaz we wszystkich trzech skórkach',
    allSkinsHint: 'Forge, Paper i Pop obok siebie, w bieżącym trybie ciemnym lub jasnym.',
    nav: 'Sekcje biblioteki',
  },
};

export function Library() {
  const copy = useText(text);
  const { lang } = useT();
  const [all, setAll] = useState(false);
  const nav = [...foundationsNav, ...controlsNav, ...commerceNav, ...flowNav, ...agentsNav];

  const jump = (id: string) => {
    const target = document.getElementById(`lib-${id}`);
    if (!target) return;
    const calm = window.matchMedia('(prefers-reduced-motion: reduce)').matches;
    target.scrollIntoView({ behavior: calm ? 'auto' : 'smooth', block: 'start' });
    target.querySelector('h2')?.setAttribute('tabindex', '-1');
    (target.querySelector('h2') as HTMLElement | null)?.focus({ preventScroll: true });
  };

  return (
    <div className="mx-auto w-full max-w-screen-2xl px-4 py-10 md:px-8">
      <header className="max-w-4xl">
        <h1 className="type-display-lg text-text">{copy.title}</h1>
        <p className="type-body-lg mt-4 text-muted">{copy.lead}</p>
        <div className="mt-6">
          <Switch label={copy.allSkins} hint={copy.allSkinsHint} checked={all} onChange={(event) => setAll(event.currentTarget.checked)} />
        </div>
      </header>
      <nav aria-label={copy.nav} className="sticky top-16 z-sticky -mx-4 mt-8 overflow-x-auto border-b-hairline border-line bg-ground px-4 py-2 md:-mx-8 md:px-8">
        <ul className="flex gap-1">
          {nav.map((item) => (
            <li key={item.id}>
              <button type="button" onClick={() => jump(item.id)} className="type-small focus-ring min-h-11 whitespace-nowrap rounded-skin px-3 text-muted hover:bg-surface hover:text-text">
                {item[lang]}
              </button>
            </li>
          ))}
        </ul>
      </nav>
      <AllSkinsContext.Provider value={all}>
        <FoundationsSection />
        <ControlsSection />
        <CommerceSection />
        <FlowSection />
        <AgentsSection />
      </AllSkinsContext.Provider>
    </div>
  );
}
