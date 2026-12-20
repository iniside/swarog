import { useCallback, useState } from 'react';
import type { ReactNode } from 'react';
import { Skeleton } from '@kovan/ds/components/Feedback';
import { useToast } from '@kovan/ds/components/Overlay';
import { isFaultEmpty } from '../../api/account';
import { useText } from '../../i18n';
import { accountText } from '../../i18n/account';
import { useSession } from '../../state/session';
import { useSettings } from '../../state/settings';
import type { Async } from '../../lib/useAsync';

export function useCustomerId(): string {
  return useSession((s) => s.customer?.id) ?? 'c-anna';
}

export function useHoodOn(): boolean {
  return useSettings((s) => s.hood);
}

export function useDay() {
  const lang = useSettings((s) => s.lang);
  const locale = lang === 'pl' ? 'pl-PL' : 'en-GB';
  return (ms: number, style: 'long' | 'medium' = 'long') => new Intl.DateTimeFormat(locale, { dateStyle: style }).format(ms);
}

export function useCount() {
  const lang = useSettings((s) => s.lang);
  return (n: number) => new Intl.NumberFormat(lang === 'pl' ? 'pl-PL' : 'en-GB').format(n);
}

export function live<T>(state: Async<T>, current: T | undefined): Async<T> {
  if (state.status !== 'ready' || isFaultEmpty(state.data) || current === undefined) return state;
  return { status: 'ready', data: current };
}

export function useAction() {
  const toast = useToast();
  const x = useText(accountText);
  const [busy, setBusy] = useState<string | undefined>();
  const run = useCallback(
    async <T,>(key: string, action: () => Promise<T>, done?: (value: T) => void) => {
      setBusy(key);
      try {
        const value = await action();
        done?.(value);
        return value;
      } catch {
        toast({ tone: 'danger', title: x.failed, body: x.failedBody });
        return undefined;
      } finally {
        setBusy(undefined);
      }
    },
    [toast, x],
  );
  return { busy, run };
}

export function PageHeader({ title, lead, action }: { title: string; lead?: ReactNode; action?: ReactNode }) {
  return (
    <div className="flex flex-col gap-4 md:flex-row md:items-end md:justify-between">
      <div className="flex max-w-prose flex-col gap-2">
        <h1 className="type-display-lg">{title}</h1>
        {lead ? <p className="type-body-lg text-muted">{lead}</p> : null}
      </div>
      {action}
    </div>
  );
}

export function RowsSkeleton({ rows = 3, label }: { rows?: number; label: string }) {
  return (
    <div role="status" aria-label={label} className="flex flex-col gap-3">
      {Array.from({ length: rows }, (_, i) => (
        <div key={i} className="flex items-center gap-4 rounded-skin border-skin border-line p-5">
          <Skeleton className="size-14 shrink-0" />
          <div className="flex flex-1 flex-col gap-2">
            <Skeleton className="h-5 w-1/2" />
            <Skeleton className="h-4 w-1/3" />
          </div>
          <Skeleton className="hidden h-9 w-24 md:block" />
        </div>
      ))}
    </div>
  );
}

export function TilesSkeleton({ count = 4, label }: { count?: number; label: string }) {
  return (
    <div role="status" aria-label={label} className="grid gap-4 sm:grid-cols-2 xl:grid-cols-4">
      {Array.from({ length: count }, (_, i) => (
        <div key={i} className="flex flex-col gap-3 rounded-skin border-skin border-line p-5">
          <Skeleton className="h-3 w-1/3" />
          <Skeleton className="h-7 w-2/3" />
          <Skeleton className="h-4 w-1/2" />
        </div>
      ))}
    </div>
  );
}

export function FormSkeleton({ fields = 4, label }: { fields?: number; label: string }) {
  return (
    <div role="status" aria-label={label} className="flex flex-col gap-5 rounded-skin border-skin border-line p-6">
      {Array.from({ length: fields }, (_, i) => (
        <div key={i} className="flex flex-col gap-2">
          <Skeleton className="h-4 w-24" />
          <Skeleton className="h-11 w-full" />
        </div>
      ))}
    </div>
  );
}
