import { useState } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { Switch } from '@kovan/ds/components/Choice';
import { Chip } from '@kovan/ds/components/Feedback';
import { EventCard, SystemDiagram } from '@kovan/ds/components/Platform';
import { Icon } from '@kovan/ds/icons';
import { useT, useText } from '../../i18n';
import { hoodText } from '../../i18n/hood';
import { useHood } from '../../state/hood';
import type { SystemId } from '../../state/hood';

const SYSTEM_IDS: SystemId[] = ['shop', 'swarog', 'odoo', 'stripe'];

export function HoodPanel({ heading }: { heading: boolean }) {
  const x = useText(hoodText);
  const { pick, time } = useT();
  const { events, active, select, clear, paused, setPaused } = useHood();
  const [system, setSystem] = useState<SystemId | 'all'>('all');
  const [plannedOnly, setPlannedOnly] = useState(false);
  const [replay, setReplay] = useState(0);

  const shown = events.filter((e) => (system === 'all' || e.path.includes(system)) && (!plannedOnly || e.proposed));
  const current = events.find((e) => e.id === active) ?? shown[0] ?? events[0];
  const systems = SYSTEM_IDS.map((id) => ({ id, label: x.names[id], role: x.roles[id] }));
  const systemLabel = (id: string) => x.names[id as SystemId] ?? id;
  const latestOwn = events.find((e) => !e.ambient);

  const choose = (id: string) => {
    select(id);
    setReplay((n) => n + 1);
  };

  return (
    <div className="flex flex-col gap-5">
      <div className="flex flex-col gap-1">
        {heading ? <h2 className="type-title">{x.title}</h2> : null}
        <p className="type-small text-muted">{x.lead}</p>
      </div>

      <SystemDiagram
        label={x.systems}
        systems={systems}
        activePath={current?.path ?? []}
        activeKey={current ? `${current.id}:${replay}` : undefined}
        caption={current ? pick(current.plain) : x.idle}
      />

      <div className="flex flex-col gap-3">
        <div role="group" aria-label={x.filterLabel} className="flex flex-wrap gap-2">
          <Chip selected={system === 'all'} onClick={() => setSystem('all')}>
            {x.all}
          </Chip>
          {SYSTEM_IDS.map((id) => (
            <Chip key={id} selected={system === id} onClick={() => setSystem(id)}>
              {x.names[id]}
            </Chip>
          ))}
        </div>
        <Switch label={x.plannedOnly} hint={x.plannedHint} checked={plannedOnly} onChange={(e) => setPlannedOnly(e.currentTarget.checked)} />
      </div>

      <div className="flex flex-wrap items-center justify-between gap-2 border-t-hairline border-line pt-3">
        <h3 className="type-small font-semibold">
          {x.stream} <span className="font-normal text-muted">· {x.count(shown.length, events.length)}</span>
        </h3>
        <div className="flex gap-1">
          <Button
            variant="ghost"
            size="sm"
            aria-pressed={paused}
            iconStart={<Icon name={paused ? 'play' : 'pause'} size="sm" />}
            onClick={() => setPaused(!paused)}
          >
            {paused ? x.resume : x.pause}
          </Button>
          <Button variant="ghost" size="sm" disabled={events.length === 0} onClick={clear}>
            {x.clear}
          </Button>
        </div>
      </div>
      <p className="type-caption text-muted">{paused ? x.pausedNote : x.liveNote}</p>

      <p className="sr-only" aria-live="polite">
        {latestOwn ? `${x.latest}: ${pick(latestOwn.plain)}` : ''}
      </p>

      {events.length === 0 ? (
        <p className="rounded-skin border-skin border-line bg-surface p-4 type-small text-muted">{x.empty}</p>
      ) : shown.length === 0 ? (
        <div className="flex flex-col items-start gap-2 rounded-skin border-skin border-line bg-surface p-4">
          <p className="type-small text-muted">{x.emptyFiltered}</p>
          <Button
            variant="secondary"
            size="sm"
            onClick={() => {
              setSystem('all');
              setPlannedOnly(false);
            }}
          >
            {x.showAll}
          </Button>
        </div>
      ) : (
        <ol className="flex flex-col gap-2">
          {shown.map((event) => (
            <EventCard
              key={event.id}
              active={event.id === current?.id}
              onSelect={() => choose(event.id)}
              proposedLabel={x.proposed}
              payloadLabel={x.payload}
              systemLabel={systemLabel}
              event={{ ...event, at: time(event.at), plain: pick(event.plain) }}
            />
          ))}
        </ol>
      )}
    </div>
  );
}
