import { useState } from 'react';
import type { FormEvent } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { Input } from '@kovan/ds/components/Field';
import { useToast } from '@kovan/ds/components/Overlay';
import { Icon } from '@kovan/ds/icons';
import type { IconName } from '@kovan/ds/icons';
import { myAgent } from '../../../api/agent';
import { useText } from '../../../i18n';
import { myAgentText } from '../../../i18n/myAgent';
import { report, useFailToast } from './shared';

const pointIcons: IconName[] = ['lock', 'sliders', 'approval'];

export function Intro({ onConnected }: { onConnected: (token: string) => void }) {
  const x = useText(myAgentText);
  const toast = useToast();
  const fail = useFailToast();
  const [name, setName] = useState('');
  const [busy, setBusy] = useState(false);

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    setBusy(true);
    try {
      const { account, token } = await myAgent.create(name.trim() || x.intro.defaultName);
      report('accounts.agent_created', { en: 'Swarog created an agent account under yours and issued its key', pl: 'Swarog założył konto agenta pod twoim i wydał mu klucz' }, { agent_id: account.id, parent: 'c-anna', key_prefix: account.key_prefix }, false);
      report('shop.agent_limits_set', { en: 'The shop stored the default limits for the agent', pl: 'Sklep zapisał domyślne limity agenta' }, account.limits, true);
      toast({ title: x.intro.connected, body: x.intro.connectedBody, tone: 'success' });
      onConnected(token);
    } catch {
      fail();
    } finally {
      setBusy(false);
    }
  };

  return (
    <section aria-labelledby="agent-intro" className="flex flex-col gap-8 rounded-skin border-skin border-line bg-surface p-6 md:p-10">
      <div className="flex flex-col gap-3">
        <span aria-hidden="true" className="flex size-12 items-center justify-center rounded-pill bg-raised text-accent">
          <Icon name="agent" size="lg" />
        </span>
        <h2 id="agent-intro" className="type-display-lg">
          {x.intro.title}
        </h2>
        <p className="max-w-prose type-body-lg text-muted">{x.intro.body}</p>
      </div>
      <ul className="grid gap-4 md:grid-cols-3">
        {x.intro.points.map((point, i) => (
          <li key={point.title} className="flex flex-col gap-2 rounded-skin border-skin border-line bg-ground p-5">
            <Icon name={pointIcons[i]} className="text-accent" />
            <h3 className="type-title">{point.title}</h3>
            <p className="type-small text-muted">{point.body}</p>
          </li>
        ))}
      </ul>
      <form onSubmit={submit} className="flex flex-col gap-4 md:flex-row md:items-end">
        <Input
          className="md:max-w-sm md:flex-1"
          label={x.intro.nameLabel}
          hint={x.intro.nameHint}
          placeholder={x.intro.namePlaceholder}
          value={name}
          maxLength={40}
          onChange={(e) => setName(e.target.value)}
        />
        <Button type="submit" size="lg" loading={busy} iconStart={<Icon name="agent" size="sm" />} className="md:mb-6">
          {x.intro.connect}
        </Button>
      </form>
    </section>
  );
}
