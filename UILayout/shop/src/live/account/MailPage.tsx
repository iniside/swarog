/** What the pages behind the mailed links share: the frame of a form and the page an outcome replaces it with. */
import { useEffect, useRef } from 'react';
import type { ReactNode } from 'react';
import { Link } from 'react-router';
import { buttonClass } from '@kovan/ds/components/Button';
import { NotFound } from '../../app/StateView';
import { useAccount } from './session';

export function MailPage({ title, lead, children }: { title: string; lead: string; children: ReactNode }) {
  return (
    <div className="flex max-w-md flex-col gap-6 py-4 lg:py-10">
      <div className="flex flex-col gap-2">
        <h1 className="type-display-lg">{title}</h1>
        <p className="type-body-lg text-muted">{lead}</p>
      </div>
      {children}
    </div>
  );
}

/** Takes the focus when it appears, so it is read out. */
export function Outcome({ title, body, children }: { title: string; body: string; children: ReactNode }) {
  const heading = useRef<HTMLHeadingElement>(null);
  useEffect(() => heading.current?.focus(), []);
  return (
    <div className="flex flex-col items-start gap-4 py-8">
      <h1 ref={heading} tabIndex={-1} className="focus-ring rounded-sm type-display-lg">
        {title}
      </h1>
      <p className="max-w-prose text-muted">{body}</p>
      <div className="flex flex-wrap gap-3">{children}</div>
    </div>
  );
}

export const Go = ({ to, state, quiet, children }: { to: string; state?: object; quiet?: boolean; children: ReactNode }) => (
  <Link to={to} state={state} className={buttonClass({ variant: quiet ? 'secondary' : 'primary', size: 'md' })}>
    {children}
  </Link>
);

/** A server without accounts has none of these pages. */
export function WithAccounts({ children }: { children: ReactNode }) {
  return useAccount().status === 'off' ? <NotFound /> : <>{children}</>;
}
