import { useState } from 'react';
import { Link } from 'react-router';
import { Button } from '@kovan/ds/components/Button';
import { Skeleton } from '@kovan/ds/components/Feedback';
import { Timeline } from '@kovan/ds/components/Structure';
import type { TimelineStep } from '@kovan/ds/components/Structure';
import { Icon } from '@kovan/ds/icons';
import type { ReturnRequest } from '../../api/contract/orders';
import { useT, useText } from '../../i18n';
import { returnsText } from '../../i18n/returns';
import { STEPS, reachedAt } from './policy';

export function ReturnSkeleton({ columns = 2 }: { columns?: 2 | 3 }) {
  const x = useText(returnsText);
  return (
    <div role="status" aria-label={x.loading} className="flex flex-col gap-6">
      <Skeleton className="h-5 w-40" />
      <Skeleton className="h-10 w-3/4" />
      <Skeleton className="h-5 w-1/2" />
      <div className={columns === 3 ? 'grid gap-6 lg:grid-cols-3' : 'grid gap-6 lg:grid-cols-2'}>
        {Array.from({ length: 2 }, (_, i) => (
          <div key={i} className={i === 0 && columns === 3 ? 'flex flex-col gap-4 rounded-skin border-skin border-line p-6 lg:col-span-2' : 'flex flex-col gap-4 rounded-skin border-skin border-line p-6'}>
            <Skeleton className="h-6 w-1/3" />
            <Skeleton className="h-20 w-full" />
            <Skeleton className="h-20 w-full" />
            <Skeleton className="h-11 w-1/2" />
          </div>
        ))}
      </div>
    </div>
  );
}

export function BackLink({ to, label }: { to: string; label: string }) {
  return (
    <Link to={to} className="focus-ring inline-flex min-h-11 w-fit items-center gap-2 rounded-sm text-muted transition motion-strike hover:text-text">
      <Icon name="undo" size="sm" aria-hidden="true" />
      <span>{label}</span>
    </Link>
  );
}

export function ReturnProgress({ request }: { request: ReturnRequest }) {
  const x = useText(returnsText);
  const { date } = useT();
  const reached = reachedAt(request);
  const stamp = (at?: number) => (at === undefined ? undefined : date(at));
  let steps: TimelineStep[];
  if (request.state === 'rejected') {
    steps = [
      ...STEPS.filter((s) => reached.has(s)).map((s): TimelineStep => ({ id: s, label: x.states[s], at: stamp(reached.get(s)), state: 'done' })),
      { id: 'rejected', label: x.states.rejected, detail: x.stateDetail.rejected, at: stamp(reached.get('rejected')), state: 'problem' },
    ];
  } else {
    const current = STEPS.indexOf(request.state);
    const finished = request.state === 'refunded';
    steps = STEPS.map((s, i): TimelineStep => ({
      id: s,
      label: x.states[s],
      at: i <= current ? stamp(reached.get(s)) : undefined,
      detail: i === current ? x.stateDetail[s] : undefined,
      state: i < current || finished ? 'done' : i === current ? 'current' : 'coming',
    }));
  }
  return <Timeline steps={steps} label={x.progressLabel} />;
}

export function LabelCode({ code }: { code: string }) {
  const x = useText(returnsText);
  const [result, setResult] = useState<'idle' | 'copied' | 'failed'>('idle');
  async function copy() {
    try {
      await navigator.clipboard.writeText(code);
      setResult('copied');
    } catch {
      setResult('failed');
    }
  }
  return (
    <div className="flex flex-col gap-3">
      <div className="flex flex-wrap items-center justify-between gap-3 rounded-skin border-skin border-dashed border-accent bg-raised p-4">
        <div className="flex flex-col gap-1">
          <span className="type-caption text-muted">{x.labelCode}</span>
          <span className="type-mono type-title select-all tracking-wider">{code}</span>
        </div>
        <Button variant="secondary" onClick={copy} iconStart={<Icon name={result === 'copied' ? 'check' : 'copy'} size="sm" aria-hidden="true" />}>
          {x.copy}
        </Button>
      </div>
      <p aria-live="polite" className={result === 'failed' ? 'type-small text-warning' : 'type-small text-success'}>
        {result === 'copied' ? x.copied : result === 'failed' ? x.copyFailed : ''}
      </p>
      <ol className="flex list-decimal flex-col gap-2 pl-5 type-small">
        {x.labelSteps.map((step) => (
          <li key={step}>{step}</li>
        ))}
      </ol>
      <p className="type-small text-muted">{x.labelDeadline}</p>
    </div>
  );
}
