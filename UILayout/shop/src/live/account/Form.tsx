/** What the sign-in and registration forms share: field errors, the server's refusal and the focus. */
import { useEffect, useRef, useState } from 'react';
import type { FormEvent, ReactNode } from 'react';
import { Link, useLocation, useNavigate } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { NotFound } from '../../app/StateView';
import { useText } from '../../i18n/core';
import { Refused, statusOf } from './api';
import { returnPath } from './rules';
import { useAccount } from './session';
import { useSignOut, SignOutButton } from './SignOut';
import { accountText } from './text';
import type { useMe } from './useMe';

export interface Refusal {
  title: string;
  body: string;
  action?: ReactNode;
}

export type Errors = Partial<Record<string, string>>;

/**
 * A form that stays on its page: a wrong field takes the focus, a refusal by the server takes it to the
 * alert, and what was typed stays. `save` rejects with the refusal; `refused` may answer the fields it is
 * about, and the first of them takes the focus instead of the alert.
 */
export function useSaveForm({ check, save, saved, refused }: { check: () => Errors; save: () => Promise<unknown>; saved: () => void; refused: (status: number, reason: string) => Errors | void }) {
  const [errors, setErrors] = useState<Errors>({});
  const [status, setStatus] = useState<number>();
  const [busy, setBusy] = useState(false);
  const [attempt, setAttempt] = useState(0);
  /** Ahead of `busy`, which a second press in the same moment does not see yet. */
  const running = useRef(false);
  const alert = useRef<HTMLDivElement>(null);
  /** The field the last refusal is about. */
  const refusedField = useRef<string>(undefined);

  // After the render that enables the fields again: a disabled one takes no focus.
  useEffect(() => {
    if (attempt === 0) return;
    if (refusedField.current) document.getElementById(refusedField.current)?.focus();
    else alert.current?.focus();
  }, [attempt]);

  async function submit(event?: FormEvent) {
    event?.preventDefault();
    if (running.current) return;
    const found = check();
    setErrors(found);
    const first = Object.keys(found).find((id) => found[id]);
    if (first) {
      document.getElementById(first)?.focus();
      return;
    }
    running.current = true;
    setBusy(true);
    setStatus(undefined);
    try {
      await save();
    } catch (error) {
      setStatus(statusOf(error));
      const about = refused(statusOf(error), error instanceof Refused ? error.reason : '') ?? {};
      refusedField.current = Object.keys(about).find((id) => about[id]);
      if (refusedField.current) setErrors(about);
      setAttempt((n) => n + 1);
      return;
    } finally {
      running.current = false;
      setBusy(false);
    }
    saved();
  }

  return { errors, busy, submit, status, alert };
}

/** `check` answers the message of each wrong field by its input's id, in page order; `send` answers the route's status, or `A` for an end that has none; `landing` is the page after a 200, by default the one asked for. Without a refusal to word there is no alert. */
export function useAuthForm<A = never>({ check, send, refusal, landing = returnPath }: { check: () => Errors; send: () => Promise<number | A>; refusal: (answer: number | A) => Refusal | undefined; landing?: (state: unknown) => string }) {
  const [errors, setErrors] = useState<Errors>({});
  const [status, setStatus] = useState<number | A>();
  const [busy, setBusy] = useState(false);
  const [refused, setRefused] = useState(0);
  const alert = useRef<HTMLDivElement>(null);
  const navigate = useNavigate();
  const { state } = useLocation();

  useEffect(() => {
    if (refused > 0) alert.current?.focus();
  }, [refused]);

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (busy) return;
    const found = check();
    setErrors(found);
    const first = Object.keys(found).find((id) => found[id]);
    if (first) {
      document.getElementById(first)?.focus();
      return;
    }
    setBusy(true);
    setStatus(undefined);
    const answer = await send();
    setBusy(false);
    if (answer === 200) {
      void navigate(landing(state), { replace: true });
      return;
    }
    setStatus(() => answer);
    setRefused((n) => n + 1);
  }

  const said = status === undefined ? undefined : refusal(status);
  return {
    errors,
    busy,
    submit,
    alert:
      said === undefined ? null : (
        <div ref={alert} tabIndex={-1} className="focus-ring rounded-skin">
          <Banner tone="danger" title={said.title} action={said.action}>
            {said.body}
          </Banner>
        </div>
      ),
  };
}

/** The form, unless there are no accounts here or the visitor is signed in already. With `me` a signed-in guest gets it too. */
export function SignedOutOnly({ busy, me, children }: { busy: boolean; me?: ReturnType<typeof useMe>; children: ReactNode }) {
  const text = useText(accountText);
  const { status } = useAccount();
  const signOut = useSignOut();
  if (status === 'off') return <NotFound />;
  if (status === 'checking') return <Skeleton className="h-64 w-full" label={text.checking} />;
  if (status === 'signedIn' && !busy && me?.status === 'loading') return <Skeleton className="h-64 w-full" label={text.checking} />;
  if (status === 'signedIn' && !busy && me?.status === 'error') {
    return (
      <Banner tone="danger" title={text.down} action={<Button variant="secondary" onClick={me.reload}>{text.retry}</Button>}>
        {text.downBody}
      </Banner>
    );
  }
  if (status === 'signedIn' && !busy && !(me?.status === 'ready' && me.data.guest)) {
    return (
      <div className="flex flex-col items-start gap-4 py-8">
        <h1 className="type-title">{text.already}</h1>
        <p className="text-muted">{text.alreadyBody}</p>
        <div className="flex flex-wrap items-center gap-3">
          <Link to="/account" className={buttonClass({ variant: 'primary', size: 'md' })}>
            {text.toAccount}
          </Link>
          <SignOutButton {...signOut} />
        </div>
      </div>
    );
  }
  return <>{children}</>;
}
