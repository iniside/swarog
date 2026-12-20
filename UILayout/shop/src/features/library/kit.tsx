import { createContext, useContext, type ReactNode } from 'react';
import { Badge } from '@kovan/ds/components/Feedback';
import { cx } from '@kovan/ds/lib/cx';
import type { Skin } from '../../state/settings';
import { useSettings } from '../../state/settings';
import { useText } from '../../i18n';

export const libraryKitText = {
  en: { planned: 'Planned', plannedHint: 'Not in the backend yet: a proposed capability.', skin: { forge: 'Forge', paper: 'Paper', pop: 'Pop' } },
  pl: { planned: 'Planowane', plannedHint: 'Backend tego jeszcze nie ma: proponowana funkcja.', skin: { forge: 'Forge', paper: 'Paper', pop: 'Pop' } },
};

const SKINS: Skin[] = ['forge', 'paper', 'pop'];

/** True when the library shows every specimen in all three skins at once. */
export const AllSkinsContext = createContext(false);

/** A subtree rendered in a given skin, whatever the page skin is. */
export function SkinFrame({ skin, children, className }: { skin: Skin; children: ReactNode; className?: string }) {
  const mode = useSettings((s) => s.mode);
  const text = useText(libraryKitText);
  return (
    <div data-skin={skin} data-mode={mode} className={cx('rounded-skin border-hairline border-line bg-ground p-4 text-text', className)}>
      <p className="type-caption mb-3 font-mono text-muted">{text.skin[skin]}</p>
      {children}
    </div>
  );
}

export function LibSection({ id, title, lead, children }: { id: string; title: string; lead?: string; children: ReactNode }) {
  return (
    <section id={`lib-${id}`} aria-labelledby={`lib-${id}-title`} className="scroll-mt-32 border-t-hairline border-line py-10">
      <h2 id={`lib-${id}-title`} className="type-display-lg text-text">{title}</h2>
      {lead ? <p className="type-body-lg mt-2 max-w-3xl text-muted">{lead}</p> : null}
      <div className="mt-8 grid gap-6">{children}</div>
    </section>
  );
}

/**
 * One component (or one token group) on show. `children` render once in the page skin,
 * or three times (Forge, Paper, Pop) when the "all skins" switch of the library is on.
 */
export function Specimen({ name, note, proposed = false, children, className }: { name: string; note?: string; proposed?: boolean; children: ReactNode; className?: string }) {
  const all = useContext(AllSkinsContext);
  const text = useText(libraryKitText);
  return (
    <article className="rounded-skin border-hairline border-line bg-surface p-5">
      <header className="mb-4 flex flex-wrap items-center gap-x-3 gap-y-1">
        <h3 className="type-mono text-text">{name}</h3>
        {proposed ? <Badge tone="info">{text.planned}</Badge> : null}
        {note ? <p className="type-small w-full text-muted">{note}</p> : null}
        {proposed ? <p className="type-caption w-full text-muted">{text.plannedHint}</p> : null}
      </header>
      {all ? (
        <div className="grid gap-4 2xl:grid-cols-3">
          {SKINS.map((skin) => (
            <SkinFrame key={skin} skin={skin}>
              <div className={cx('grid gap-5', className)}>{children}</div>
            </SkinFrame>
          ))}
        </div>
      ) : (
        <div className={cx('grid gap-5', className)}>{children}</div>
      )}
    </article>
  );
}

/** A labelled row of variants or states inside a Specimen. */
export function StateRow({ label, children, stack = false }: { label: string; children: ReactNode; stack?: boolean }) {
  return (
    <div className="grid gap-2">
      <p className="type-caption text-muted">{label}</p>
      <div className={cx(stack ? 'grid gap-3' : 'flex flex-wrap items-center gap-3')}>{children}</div>
    </div>
  );
}
