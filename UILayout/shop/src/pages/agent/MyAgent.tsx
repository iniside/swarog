import { useEffect, useState } from 'react';
import { Skeleton } from '@kovan/ds/components/Feedback';
import { myAgent, useAgentStore } from '../../api/agent';
import type { MyAgentView } from '../../api/contract/agent';
import { StateView } from '../../app/StateView';
import { Activity } from '../../features/agent/myagent/Activity';
import { Approvals } from '../../features/agent/myagent/Approvals';
import { Connection } from '../../features/agent/myagent/Connection';
import { Intro } from '../../features/agent/myagent/Intro';
import { Limits } from '../../features/agent/myagent/Limits';
import { useText } from '../../i18n';
import { myAgentText } from '../../i18n/myAgent';
import { useAsync } from '../../lib/useAsync';

function PageSkeleton() {
  const x = useText(myAgentText);
  return (
    <div role="status" aria-label={x.loading} className="flex flex-col gap-6">
      <div className="grid gap-6 xl:grid-cols-2">
        {[0, 1].map((i) => (
          <div key={i} className="flex flex-col gap-4 rounded-skin border-skin border-line bg-surface p-6">
            <Skeleton className="h-6 w-1/3" />
            <Skeleton className="h-10 w-2/3" />
            <Skeleton className="h-3 w-full" />
            <Skeleton className="h-11 w-full" />
            <Skeleton className="h-11 w-1/2" />
          </div>
        ))}
      </div>
      <div className="flex flex-col gap-4 rounded-skin border-skin border-line bg-surface p-6">
        <Skeleton className="h-6 w-1/4" />
        {[0, 1, 2, 3].map((i) => (
          <div key={i} className="flex gap-4">
            <Skeleton className="size-10 rounded-pill" />
            <div className="flex flex-1 flex-col gap-2">
              <Skeleton className="h-4 w-3/4" />
              <Skeleton className="h-3 w-1/3" />
            </div>
          </div>
        ))}
      </div>
    </div>
  );
}

function Loaded({ initial }: { initial: MyAgentView }) {
  const live = useAgentStore();
  const [touched, setTouched] = useState(false);
  const [token, setToken] = useState<string>();
  useEffect(() => useAgentStore.subscribe(() => setTouched(true)), []);
  const view: MyAgentView = touched ? live : initial;

  if (!view.account) return <Intro onConnected={setToken} />;
  return (
    <div className="flex flex-col gap-6">
      <div className="grid items-start gap-6 xl:grid-cols-2">
        <Connection account={view.account} token={token} onRevoked={() => setToken(undefined)} />
        <Limits account={view.account} />
      </div>
      <Approvals approvals={view.approvals} />
      <Activity activity={view.activity} />
    </div>
  );
}

export function MyAgent() {
  const x = useText(myAgentText);
  const state = useAsync(() => myAgent.get(), []);
  return (
    <div className="flex flex-col gap-6">
      <header className="flex flex-col gap-2">
        <h1 className="type-display-lg">{x.title}</h1>
        <p className="max-w-prose text-muted">{x.lede}</p>
      </header>
      <StateView state={state} reload={state.reload} skeleton={<PageSkeleton />}>
        {(data) => <Loaded initial={data} />}
      </StateView>
    </div>
  );
}
