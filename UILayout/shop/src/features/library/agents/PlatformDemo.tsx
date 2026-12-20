import { useState } from 'react';
import { SystemDiagram, EventCard, DiffRow, HoodMarker } from '@kovan/ds/components/Platform';
import type { HoodEvent } from '@kovan/ds/components/Platform';
import { DemoTag, DemoStrip, DemoControlGroup } from '@kovan/ds/components/DemoBar';
import { Progress } from '@kovan/ds/components/Feedback';
import { Segmented } from '@kovan/ds/components/Choice';
import { Button } from '@kovan/ds/components/Button';
import { Icon } from '@kovan/ds/icons';
import { useText } from '../../../i18n';
import { LibSection, Specimen, StateRow } from '../kit';
import { agentsText } from '../text/agents';

export function PlatformSection() {
  const x = useText(agentsText);
  const p = x.platform;
  const [replays, setReplays] = useState(0);
  const [selected, setSelected] = useState('ev-paid');
  const events: HoodEvent[] = [
    { id: 'ev-stock', at: '14:02:11', name: 'erp.stock_reported', plain: p.events.stock, source: 'odoo', destination: 'shop', path: ['odoo', 'swarog', 'shop'], payload: { sku: 'chef-210', on_hand: 3, warehouse: 'KRK' } },
    { id: 'ev-paid', at: '14:07:42', name: 'payment.webhook_verified', plain: p.events.paid, source: 'stripe', destination: 'swarog', path: ['stripe', 'swarog'], payload: { order: 'KV-1002', amount: 34900, currency: 'PLN', method: 'blik' } },
    { id: 'ev-agent', at: '14:12:05', name: 'agent.order_placed', plain: p.events.agent, source: 'shop', destination: 'swarog', path: ['shop', 'swarog'], payload: { order: 'KV-1013', budget_left: 108000 }, proposed: true },
  ];
  const [stock, paid, agent] = events as [HoodEvent, HoodEvent, HoodEvent];
  return (
    <LibSection id="platform" title={p.title} lead={p.lead}>
      <Specimen name="SystemDiagram">
        <StateRow label={p.diagramStates.idle} stack>
          <SystemDiagram systems={p.systems} activePath={[]} label={p.diagramLabel} className="max-w-lg" />
        </StateRow>
        <StateRow label={p.diagramStates.pay} stack>
          <SystemDiagram systems={p.systems} activePath={['shop', 'swarog', 'stripe']} activeKey={`pay-${replays}`} label={p.diagramLabel} caption={p.captionPay} className="max-w-lg" />
          <div>
            <Button variant="secondary" size="sm" iconStart={<Icon name="play" size="sm" aria-hidden="true" />} onClick={() => setReplays((n) => n + 1)}>
              {p.replay}
            </Button>
          </div>
        </StateRow>
        <StateRow label={p.diagramStates.odoo} stack>
          <SystemDiagram systems={p.systems} activePath={['shop', 'swarog', 'odoo']} label={p.diagramLabel} caption={p.captionOdoo} className="max-w-lg" />
        </StateRow>
      </Specimen>
      <Specimen name="EventCard">
        <StateRow label={p.eventStates.normal} stack>
          <ul className="grid max-w-lg gap-2">
            <EventCard event={{ ...stock, payload: undefined }} proposedLabel={p.proposed} payloadLabel={p.payload} systemLabel={p.systemsLabel} />
          </ul>
        </StateRow>
        <StateRow label={p.eventStates.active} stack>
          <ul className="grid max-w-lg gap-2">
            {[stock, paid].map((ev) => (
              <EventCard key={ev.id} event={ev} active={selected === ev.id} onSelect={() => setSelected(ev.id)} proposedLabel={p.proposed} payloadLabel={p.payload} systemLabel={p.systemsLabel} />
            ))}
          </ul>
        </StateRow>
        <StateRow label={p.eventStates.proposed} stack>
          <ul className="grid max-w-lg gap-2">
            <EventCard event={agent} proposedLabel={p.proposed} payloadLabel={p.payload} systemLabel={p.systemsLabel} />
          </ul>
        </StateRow>
        <StateRow label={p.eventStates.payload} stack>
          <ul className="grid max-w-lg gap-2">
            <EventCard event={paid} proposedLabel={p.proposed} payloadLabel={p.payload} systemLabel={p.systemsLabel} />
          </ul>
        </StateRow>
      </Specimen>
      <Specimen name="DiffRow">
        <StateRow label={p.diffKinds.added} stack>
          <DiffRow kind="added" kindLabel={p.diffKinds.added} label={p.diffRows.added} after="39,00 zł" />
        </StateRow>
        <StateRow label={p.diffKinds.removed} stack>
          <DiffRow kind="removed" kindLabel={p.diffKinds.removed} label={p.diffRows.removed} before="15,00 zł" />
        </StateRow>
        <StateRow label={p.diffKinds.changed} stack>
          <DiffRow kind="changed" kindLabel={p.diffKinds.changed} label={p.diffRows.changed} before="4" after="3" />
        </StateRow>
      </Specimen>
      <Specimen name="HoodMarker">
        <StateRow label={p.markerStates.on}>
          <HoodMarker on label={p.markerLabel}>
            <span className="type-small font-semibold text-warning">{p.markerContent}</span>
          </HoodMarker>
        </StateRow>
        <StateRow label={p.markerStates.off}>
          <HoodMarker on={false} label={p.markerLabel}>
            <span className="type-small font-semibold text-warning">{p.markerContent}</span>
          </HoodMarker>
        </StateRow>
      </Specimen>
    </LibSection>
  );
}

export function DemoSection() {
  const d = useText(agentsText).demo;
  const [skin, setSkin] = useState('Forge');
  return (
    <LibSection id="demo" title={d.title} lead={d.lead}>
      <Specimen name="DemoBar">
        <p className="type-small text-muted">{d.barNote}</p>
      </Specimen>
      <Specimen name="DemoTag">
        <StateRow label={d.tagStates.default}>
          <DemoTag />
        </StateRow>
        <StateRow label={d.tagStates.custom}>
          <DemoTag>{d.tagCustom}</DemoTag>
        </StateRow>
      </Specimen>
      <Specimen name="DemoStrip">
        <StateRow label={d.stripStates.progress} stack>
          <DemoStrip caption={d.stripCaption} meta={d.stripMeta} progress={<Progress value={3} max={6} label={d.stripProgress} />} />
        </StateRow>
        <StateRow label={d.stripStates.plain} stack>
          <DemoStrip caption={d.stripPlain} />
        </StateRow>
      </Specimen>
      <Specimen name="DemoControlGroup">
        <StateRow label={d.tagStates.default}>
          <DemoControlGroup label={d.groupLabel}>
            <Segmented label={d.groupLabel} value={skin} onChange={setSkin} size="sm" options={d.groupOptions.map((o) => ({ value: o, label: o }))} />
          </DemoControlGroup>
        </StateRow>
      </Specimen>
    </LibSection>
  );
}
