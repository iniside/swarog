import { useEffect, useState } from 'react';
import { Link } from 'react-router';
import { buttonClass } from '@kovan/ds/components/Button';
import { Countdown } from '@kovan/ds/components/Feedback';
import type { Tone } from '@kovan/ds/components/Feedback';
import { Segmented } from '@kovan/ds/components/Choice';
import { Panel, SystemStatusRow } from '@kovan/ds/components/Business';
import { ImageSlot } from '@kovan/ds/components/Product';
import type { Lang } from '../../api/contract/catalog';
import { useText } from '../../i18n';
import { helpText } from '../../i18n/help';
import { clock } from '../../state/clock';
import { applySettings, useSettings } from '../../state/settings';

const BREAK_MS = 42 * 60 * 1000;

const systems: { key: 'shop' | 'platform' | 'erp' | 'payments'; tone: Tone }[] = [
  { key: 'shop', tone: 'warning' },
  { key: 'platform', tone: 'success' },
  { key: 'erp', tone: 'info' },
  { key: 'payments', tone: 'success' },
];

export function Maintenance() {
  const x = useText(helpText).maintenance;
  const lang = useSettings((s) => s.lang);
  const skin = useSettings((s) => s.skin);
  const mode = useSettings((s) => s.mode);
  const [endsAt] = useState(() => clock.now() + BREAK_MS);

  useEffect(() => {
    applySettings(useSettings.getState());
  }, [lang, skin, mode]);

  const at = new Intl.DateTimeFormat(lang === 'pl' ? 'pl-PL' : 'en-GB', { timeStyle: 'short' }).format(endsAt);

  return (
    <div className="min-h-screen bg-ground text-text">
      <div className="mx-auto flex min-h-screen max-w-6xl flex-col gap-12 px-5 py-8 md:px-8 md:py-12">
        <header className="flex flex-wrap items-center justify-between gap-4">
          <span className="type-title tracking-widest">KOVAN</span>
          <Segmented<Lang>
            label={x.language}
            size="sm"
            value={lang}
            onChange={(next) => useSettings.getState().set({ lang: next })}
            options={[
              { value: 'en', label: 'English' },
              { value: 'pl', label: 'Polski' },
            ]}
          />
        </header>
        <main className="grid flex-1 items-center gap-12 lg:grid-cols-2">
          <div className="flex flex-col gap-8">
            <div className="flex flex-col gap-4">
              <span className="type-mono text-accent">{x.eyebrow}</span>
              <h1 className="type-display-xl md:type-display-2xl">{x.title}</h1>
              <p className="max-w-prose type-body-lg text-muted">{x.lead}</p>
            </div>
            <div className="flex flex-col gap-2">
              <Countdown endsAt={endsAt} now={clock.now} label={x.back} expiredLabel={x.expired} warnUnderMs={0} />
              <p className="type-small text-muted">{x.backAt(at)}</p>
            </div>
            <div>
              <Link to="/" className={buttonClass({ variant: 'primary', size: 'lg' })}>
                {x.home}
              </Link>
            </div>
          </div>
          <div className="flex flex-col gap-6">
            <ImageSlot shape="tool" ratio="wide" alt="" className="hidden lg:flex" />
            <Panel title={x.systemsTitle} action={<span className="type-caption text-muted">{x.updated}</span>}>
              <ul aria-live="polite">
                {systems.map((s) => (
                  <SystemStatusRow key={s.key} name={x.systems[s.key].name} role={x.systems[s.key].role} state={x.systems[s.key].state} tone={s.tone} />
                ))}
              </ul>
              <p className="type-small text-muted">{x.paidNote}</p>
            </Panel>
          </div>
        </main>
      </div>
    </div>
  );
}
