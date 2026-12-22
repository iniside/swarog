import type { ReactNode } from 'react';
import { Link } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { Illustration } from '@kovan/ds/components/Illustration';
import type { IllustrationScene } from '@kovan/ds/components/Illustration';
import { useI18n } from '../i18n/core';
import type { Async } from '../lib/useAsync';

export function GridSkeleton({ count = 8 }: { count?: number }) {
  const { t } = useI18n();
  return (
    <div role="status" aria-label={t.state.loading} className="grid grid-cols-2 gap-4 lg:grid-cols-4">
      {Array.from({ length: count }, (_, i) => (
        <div key={i} className="flex flex-col gap-3 rounded-skin border-skin border-line p-3">
          <Skeleton className="aspect-square w-full" />
          <Skeleton className="h-6 w-3/4" />
          <Skeleton className="h-4 w-1/2" />
          <Skeleton className="h-6 w-1/3" />
        </div>
      ))}
    </div>
  );
}

export function StateView<T>({ state, skeleton, children, reload }: { state: Async<T>; skeleton?: ReactNode; children: (data: T) => ReactNode; reload: () => void }) {
  const { t } = useI18n();
  if (state.status === 'loading') return <>{skeleton ?? <GridSkeleton />}</>;
  if (state.status === 'error') {
    return (
      <div className="flex items-center gap-6">
        <Illustration scene="error" className="hidden w-40 shrink-0 md:block" />
        <div className="min-w-0 flex-1">
          <Banner tone="danger" title={t.state.errorTitle} action={<Button variant="secondary" onClick={reload}>{t.state.retry}</Button>}>
            {t.state.errorBody}
          </Banner>
        </div>
      </div>
    );
  }
  return <>{children(state.data)}</>;
}

export function Empty({ title, body, action, illustration }: { title: string; body: string; action?: ReactNode; illustration?: IllustrationScene }) {
  return (
    <div className="flex flex-col items-center gap-4 rounded-skin border-skin border-dashed border-line p-12 text-center">
      {illustration && <Illustration scene={illustration} className="w-40 md:w-48" />}
      <h2 className="type-heading">{title}</h2>
      <p className="max-w-prose text-muted">{body}</p>
      {action}
    </div>
  );
}

export function NotFound() {
  const { t } = useI18n();
  return (
    <Empty
      illustration="no-results"
      title={t.state.notFound}
      body={t.state.notFoundBody}
      action={
        <Link to="/" className={buttonClass({ variant: 'primary', size: 'md' })}>
          {t.state.back}
        </Link>
      }
    />
  );
}
