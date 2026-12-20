import { useEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';
import type { KeyboardEvent } from 'react';
import { useNavigate } from 'react-router';
import { buttonClass } from '@kovan/ds/components/Button';
import { SearchField } from '@kovan/ds/components/Field';
import { Drawer, Popover } from '@kovan/ds/components/Overlay';
import { Icon } from '@kovan/ds/icons';
import { cx } from '@kovan/ds/lib/cx';
import type { Lang } from '../../api/contract/catalog';
import { usePlay, stopDemo } from '../../demo/play';
import { demoStates, enterDemoState } from '../../demo/states';
import type { DemoState } from '../../demo/types';
import { useT, useText } from '../../i18n';
import { shellText } from '../../i18n/shell';

const WIDE = '(min-width: 64rem)';

function subscribeWide(notify: () => void) {
  const query = window.matchMedia(WIDE);
  query.addEventListener('change', notify);
  return () => query.removeEventListener('change', notify);
}

export function useWide() {
  return useSyncExternalStore(subscribeWide, () => window.matchMedia(WIDE).matches, () => true);
}

function fold(text: string, lang: Lang) {
  return text
    .toLocaleLowerCase(lang)
    .replace(/ł/g, 'l')
    .normalize('NFD')
    .replace(/\p{Diacritic}/gu, '');
}

interface Group {
  name: string;
  states: DemoState[];
}

function groupStates(query: string, lang: Lang): Group[] {
  const tokens = fold(query, lang).split(/\s+/).filter(Boolean);
  const groups = new Map<string, DemoState[]>();
  for (const state of demoStates) {
    const name = state.group[lang];
    const hay = fold(`${name} ${state.label[lang]} ${state.path}`, lang);
    if (!tokens.every((token) => hay.includes(token))) continue;
    const list = groups.get(name);
    if (list) list.push(state);
    else groups.set(name, [state]);
  }
  return [...groups].map(([name, states]) => ({ name, states }));
}

function StateList({ onPick }: { onPick: (state: DemoState) => void }) {
  const { lang } = useT();
  const x = useText(shellText);
  const [query, setQuery] = useState('');
  const root = useRef<HTMLDivElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const groups = useMemo(() => groupStates(query, lang), [query, lang]);
  const count = groups.reduce((sum, group) => sum + group.states.length, 0);

  useEffect(() => {
    const frame = requestAnimationFrame(() => root.current?.querySelector('input')?.focus());
    return () => cancelAnimationFrame(frame);
  }, []);

  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    const options = Array.from(list.current?.querySelectorAll<HTMLButtonElement>('button[data-option]') ?? []);
    if (options.length === 0) return;
    const index = options.indexOf(document.activeElement as HTMLButtonElement);
    const field = root.current?.querySelector('input');
    const inInput = document.activeElement === field;
    let next: HTMLElement | null | undefined;
    if (event.key === 'ArrowDown') next = inInput ? options[0] : options[Math.min(index + 1, options.length - 1)];
    else if (event.key === 'ArrowUp') next = index <= 0 ? field : options[index - 1];
    else if (event.key === 'Home' && !inInput) next = options[0];
    else if (event.key === 'End' && !inInput) next = options[options.length - 1];
    else if (event.key === 'Enter' && inInput) {
      event.preventDefault();
      options[0].click();
      return;
    }
    if (next) {
      event.preventDefault();
      next.focus();
    }
  };

  return (
    <div ref={root} className="flex min-h-0 flex-col gap-3" onKeyDown={onKeyDown}>
      <SearchField
        label={x.search}
        placeholder={x.searchPlaceholder}
        value={query}
        onChange={(event) => setQuery(event.target.value)}
        autoComplete="off"
      />
      <p aria-live="polite" className="type-caption text-muted">
        {x.count(count)}
      </p>
      <div ref={list} className="-mx-2 max-h-96 overflow-auto overscroll-contain px-2">
        {groups.length === 0 ? (
          <p className="py-6 type-small text-muted">{x.none(query.trim())}</p>
        ) : (
          groups.map((group) => (
            <section key={group.name} aria-label={group.name} className="pb-3">
              <h3 className="sticky top-0 z-sticky bg-surface py-1 type-caption text-accent">{group.name}</h3>
              <ul className="flex flex-col">
                {group.states.map((state) => (
                  <li key={state.id}>
                    <button
                      type="button"
                      data-option=""
                      onClick={() => onPick(state)}
                      className="focus-ring flex min-h-11 w-full flex-col items-start justify-center rounded-sm px-2 py-1 text-left transition motion-strike hover:bg-raised focus-visible:bg-raised"
                    >
                      <span className="type-small text-text">{state.label[lang]}</span>
                      <span className="type-mono text-muted">{state.path}</span>
                    </button>
                  </li>
                ))}
              </ul>
            </section>
          ))
        )}
      </div>
    </div>
  );
}

export function StatePicker() {
  const x = useText(shellText);
  const navigate = useNavigate();
  const wide = useWide();
  const running = usePlay((s) => s.running);
  const [open, setOpen] = useState(false);
  const trigger = useRef<HTMLButtonElement>(null);

  const close = () => setOpen(false);
  const pick = (state: DemoState) => {
    if (running) stopDemo();
    const path = enterDemoState(state);
    setOpen(false);
    navigate(path, { state: { reload: Date.now() } });
  };

  return (
    <div className="relative">
      <button
        ref={trigger}
        type="button"
        aria-haspopup="dialog"
        aria-expanded={open}
        onClick={() => setOpen((value) => !value)}
        className={buttonClass({ variant: 'secondary', size: 'sm', className: 'h-11 lg:h-9' })}
      >
        <Icon name="list" size="sm" aria-hidden="true" />
        <span className={cx(wide ? 'inline' : 'hidden sm:inline')}>{x.jump}</span>
        <span className={cx(wide ? 'hidden' : 'sm:hidden')}>{x.jumpShort}</span>
      </button>
      {wide ? (
        <Popover open={open} onClose={close} label={x.pickerTitle} ignore={trigger} className="w-104 max-w-screen-sm">
          <StateList onPick={pick} />
        </Popover>
      ) : (
        <Drawer open={open} onClose={close} side="bottom" title={x.pickerTitle} closeLabel={x.close}>
          <StateList onPick={pick} />
        </Drawer>
      )}
    </div>
  );
}
