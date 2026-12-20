import { useMemo, useRef, useState } from 'react';
import { useReducedMotion } from 'motion/react';
import { MapFrame } from '@kovan/ds/components/Commerce';
import type { MapPin } from '@kovan/ds/components/Commerce';
import { Input } from '@kovan/ds/components/Field';
import { Skeleton } from '@kovan/ds/components/Feedback';
import { Button } from '@kovan/ds/components/Button';
import { Icon } from '@kovan/ds/icons';
import { cx } from '@kovan/ds/lib/cx';
import { checkoutApi } from '../../api/checkout';
import type { Locker } from '../../api/contract/checkout';
import { StateView } from '../../app/StateView';
import { useT, useText } from '../../i18n';
import { checkoutText } from '../../i18n/checkout';
import { useAsync } from '../../lib/useAsync';
import { checkoutTextB } from './textB';

interface LockerPickerProps {
  value?: string;
  onChange: (locker: Locker) => void;
  invalid?: boolean;
}

export function LockerPicker({ value, onChange, invalid = false }: LockerPickerProps) {
  const xb = useText(checkoutTextB);
  const state = useAsync(() => checkoutApi.lockers(), []);
  return (
    <StateView
      state={state}
      reload={state.reload}
      skeleton={
        <div className="grid gap-4 md:grid-cols-5">
          <Skeleton className="aspect-video w-full rounded-skin md:col-span-3" label={xb.delivery.lockersLoading} />
          <div className="flex flex-col gap-2 md:col-span-2">
            <Skeleton className="h-16 w-full rounded-skin" />
            <Skeleton className="h-16 w-full rounded-skin" />
            <Skeleton className="h-16 w-full rounded-skin" />
          </div>
        </div>
      }
    >
      {(lockers) => <LockerBody lockers={lockers} value={value} onChange={onChange} invalid={invalid} />}
    </StateView>
  );
}

function LockerBody({ lockers, value, onChange, invalid }: { lockers: Locker[]; value?: string; onChange: (locker: Locker) => void; invalid: boolean }) {
  const x = useText(checkoutText);
  const xb = useText(checkoutTextB);
  const { pick } = useT();
  const reduced = useReducedMotion();
  const [query, setQuery] = useState('');
  const rows = useRef<Record<string, HTMLInputElement | null>>({});

  const sorted = useMemo(() => [...lockers].sort((a, b) => a.distance_m - b.distance_m), [lockers]);
  const needle = query.trim().toLowerCase();
  const shown = needle
    ? sorted.filter((l) => l.street.toLowerCase().includes(needle) || l.id.toLowerCase().includes(needle) || l.name.toLowerCase().includes(needle))
    : sorted;
  const chosen = sorted.find((l) => l.id === value);
  const pins: MapPin[] = (chosen && !shown.includes(chosen) ? [...shown, chosen] : shown).map((l) => ({ id: l.id, x: l.x, y: l.y, label: xb.lockers.pin(l.name, l.street) }));

  if (lockers.length === 0) {
    return <p className="type-small rounded-skin border-skin border-line bg-surface p-4 text-muted">{x.delivery.noLockers}</p>;
  }

  const choose = (id: string, fromMap: boolean) => {
    const locker = sorted.find((l) => l.id === id);
    if (!locker) return;
    onChange(locker);
    if (!fromMap) return;
    if (!shown.includes(locker)) setQuery('');
    window.requestAnimationFrame(() => {
      const input = rows.current[id];
      if (!input) return;
      input.focus({ preventScroll: true });
      input.closest('label')?.scrollIntoView({ block: 'nearest', behavior: reduced ? 'auto' : 'smooth' });
    });
  };

  return (
    <div className="flex flex-col gap-4">
      <div className="flex flex-col gap-2 sm:flex-row sm:items-end">
        <Input
          label={xb.lockers.filter}
          hint={xb.lockers.filterHint}
          type="search"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          autoComplete="off"
          className="flex-1"
        />
      </div>
      <div className="grid gap-4 md:grid-cols-5">
        <MapFrame label={x.delivery.lockerMap} pins={pins} selected={value} onSelect={(id) => choose(id, true)} className="md:col-span-3" />
        <fieldset className="flex min-w-0 flex-col gap-2 md:col-span-2" aria-invalid={invalid || undefined}>
          <legend className="type-small mb-2 font-semibold">{x.delivery.lockerList}</legend>
          <p className="sr-only" aria-live="polite">{xb.lockers.count(shown.length)}</p>
          {shown.length === 0 ? (
            <div className="flex flex-col items-start gap-2 rounded-skin border-skin border-dashed border-line p-4">
              <p className="type-small text-muted">{xb.lockers.noMatch(query.trim())}</p>
              <Button variant="ghost" size="sm" onClick={() => setQuery('')}>
                {xb.lockers.clear}
              </Button>
            </div>
          ) : (
            <div className="flex max-h-80 flex-col gap-2 overflow-y-auto p-1 md:max-h-96">
              {shown.map((l) => (
                <label
                  key={l.id}
                  className={cx(
                    'flex min-h-11 cursor-pointer items-start gap-3 rounded-skin border-skin bg-surface p-3 transition motion-strike hover:border-muted',
                    l.id === value ? 'border-accent shadow-glow' : invalid ? 'border-danger' : 'border-line',
                  )}
                >
                  <input
                    ref={(el) => {
                      rows.current[l.id] = el;
                    }}
                    type="radio"
                    name="checkout-locker"
                    value={l.id}
                    checked={l.id === value}
                    onChange={() => choose(l.id, false)}
                    className="focus-ring mt-1 size-5 shrink-0 cursor-pointer appearance-none rounded-pill border-strong border-line bg-surface transition motion-strike checked:border-accent checked:bg-accent"
                  />
                  <span className="flex min-w-0 flex-col">
                    <span className="type-small font-semibold">{l.name}</span>
                    <span className="type-small truncate">{l.street}</span>
                    <span className="type-caption text-muted">
                      {x.delivery.away(l.distance_m)} · {pick(l.hours)}
                    </span>
                  </span>
                </label>
              ))}
            </div>
          )}
        </fieldset>
      </div>
      <div aria-live="polite" className="min-h-11">
        {chosen ? (
          <p className="type-small flex items-start gap-3 rounded-skin bg-raised p-3">
            <Icon name="locker" size="sm" className="mt-1 shrink-0 text-accent" />
            <span className="flex flex-col">
              <span className="font-semibold">{x.delivery.chosen(chosen.name)}</span>
              <span className="text-muted">
                {chosen.street} · {pick(chosen.hours)} · {x.delivery.away(chosen.distance_m)}
              </span>
            </span>
          </p>
        ) : (
          <p className={cx('type-small', invalid ? 'text-danger' : 'text-muted')}>{x.delivery.lockerNeeded}</p>
        )}
      </div>
    </div>
  );
}
