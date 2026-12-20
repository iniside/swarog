import { useState } from 'react';
import { Link } from 'react-router';
import { Panel } from '@kovan/ds/components/Account';
import { ActivityRow } from '@kovan/ds/components/AgentAccount';
import type { Tone } from '@kovan/ds/components/Feedback';
import { Select } from '@kovan/ds/components/Field';
import type { IconName } from '@kovan/ds/icons';
import type { ActivityKind, AgentActivity } from '../../../api/contract/agent';
import { useT, useText } from '../../../i18n';
import { myAgentText } from '../../../i18n/myAgent';
import type { ActivityFilter } from '../../../i18n/myAgent';
import { catalogFamilyName, orderNumber, useAgo } from './shared';

const look: Record<ActivityKind, { icon: IconName; tone: Tone; filter: ActivityFilter }> = {
  connected: { icon: 'lock', tone: 'info', filter: 'settings' },
  searched: { icon: 'search', tone: 'neutral', filter: 'searched' },
  compared: { icon: 'compare', tone: 'neutral', filter: 'compared' },
  added_to_cart: { icon: 'cart', tone: 'accent', filter: 'added_to_cart' },
  proposed: { icon: 'approval', tone: 'accent', filter: 'proposed' },
  refused_limit: { icon: 'alert', tone: 'warning', filter: 'refused_limit' },
  approved: { icon: 'checkCircle', tone: 'success', filter: 'decisions' },
  rejected: { icon: 'close', tone: 'neutral', filter: 'decisions' },
  placed_order: { icon: 'truck', tone: 'success', filter: 'placed_order' },
  paused: { icon: 'pause', tone: 'warning', filter: 'settings' },
  resumed: { icon: 'play', tone: 'info', filter: 'settings' },
  limits_changed: { icon: 'sliders', tone: 'info', filter: 'settings' },
};

const FILTERS: ActivityFilter[] = ['all', 'searched', 'compared', 'added_to_cart', 'proposed', 'refused_limit', 'placed_order', 'decisions', 'settings'];

const linkClass = 'focus-ring inline-flex min-h-11 items-center rounded-sm font-semibold text-accent underline-offset-4 hover:underline';

export function Activity({ activity }: { activity: AgentActivity[] }) {
  const x = useText(myAgentText).activity;
  const { pick, money, date, lang } = useT();
  const ago = useAgo();
  const [filter, setFilter] = useState<ActivityFilter>('all');
  const rows = filter === 'all' ? activity : activity.filter((a) => look[a.kind].filter === filter);

  return (
    <Panel
      title={x.title}
      action={
        <Select
          label={x.filter}
          hideLabel
          value={filter}
          onChange={(e) => setFilter(e.target.value as ActivityFilter)}
          options={FILTERS.map((f) => ({ value: f, label: x.filters[f] }))}
        />
      }
    >
      <p aria-live="polite" className="type-small text-muted">
        {x.shown(rows.length)}
      </p>
      {rows.length === 0 ? (
        <p className="rounded-skin border-skin border-dashed border-line p-6 text-center text-muted">{activity.length ? x.empty : x.emptyAll}</p>
      ) : (
        <ol className="flex flex-col">
          {rows.map((row) => {
            const name = row.family_id ? catalogFamilyName(row.family_id, lang) : undefined;
            return (
              <ActivityRow
                key={row.id}
                icon={look[row.kind].icon}
                tone={look[row.kind].tone}
                title={pick(row.summary)}
                time={ago(row.at)}
                meta={
                  <>
                    <span>{x.kind[row.kind]}</span>
                    <span aria-hidden="true">·</span>
                    <time dateTime={new Date(row.at).toISOString()}>{date(row.at)}</time>
                    {row.amount !== undefined ? (
                      <>
                        <span aria-hidden="true">·</span>
                        <span className="type-mono">{money(row.amount)}</span>
                      </>
                    ) : null}
                  </>
                }
              >
                {row.order_id || (row.family_id && name) ? (
                  <div className="flex flex-wrap gap-x-4">
                    {row.order_id ? (
                      <Link to={`/account/orders/${row.order_id}`} className={linkClass}>
                        {x.order(orderNumber(row.order_id))}
                      </Link>
                    ) : null}
                    {row.family_id && name ? (
                      <Link to={`/product/${row.family_id}`} className={linkClass}>
                        {name}
                      </Link>
                    ) : null}
                  </div>
                ) : null}
              </ActivityRow>
            );
          })}
        </ol>
      )}
    </Panel>
  );
}
