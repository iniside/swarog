/** What the product page and the list of alerts share: the target price, the verified address and the words of an ask. */
import { useCallback, useEffect, useState } from 'react';
import type { FormEvent } from 'react';
import { Link } from 'react-router';
import { Button } from '@kovan/ds/components/Button';
import { Input } from '@kovan/ds/components/Field';
import { useToast } from '@kovan/ds/components/Overlay';
import { useI18n, useText } from '../i18n/core';
import { EmailStatus } from './account/EmailStatus';
import { loadProfile } from './account/profile';
import type { Profile } from './account/profile';
import { useAccount } from './account/session';
import { MAX_ALERTS } from './alerts';
import type { AlertKind, MyAlerts } from './alerts';
import { alertText } from './alertText';
import { amountText, parseAmount } from './question';

/** Asking and stopping with their words. Nothing is said to whoever came after the one who pressed. */
export function useAlertPresses({ ask, stop }: Pick<MyAlerts, 'ask' | 'stop'>, name: string) {
  const x = useText(alertText);
  const toast = useToast();
  const [busy, setBusy] = useState(false);
  return {
    busy,
    async ask(productId: string, kind: AlertKind, target?: number) {
      setBusy(true);
      const outcome = await ask(productId, kind, target);
      setBusy(false);
      if (outcome === 'gone') return;
      if (outcome === 'done') return toast({ tone: 'success', title: x.saved, body: name, ttlMs: 3000 });
      const title = { bought: x.bought, full: x.full(MAX_ALERTS), price: x.priceMoved, closed: x.closed, failed: x.saveFailed }[outcome];
      toast({ tone: outcome === 'failed' ? 'danger' : 'warning', title, body: name });
    },
    async stop(id: string) {
      setBusy(true);
      const stopped = await stop(id);
      setBusy(false);
      if (stopped === 'gone') return;
      if (stopped) toast({ tone: 'neutral', title: x.removed, body: x.removedBody(name), ttlMs: 3000 });
      else toast({ tone: 'danger', title: x.removeFailed, body: name });
    },
  };
}

interface TargetProps {
  label: string;
  currency: string;
  /** The price now, which a target stays below. */
  price: number;
  /** The open price alert's target. */
  target?: number;
  /** Whether an alert is open, so the field has a button of its own. */
  open: boolean;
}

/** The typed target: `read` answers it in minor units, undefined for none and null for a wrong one, which it says. */
export function useTarget({ price, currency, target }: Pick<TargetProps, 'price' | 'currency' | 'target'>) {
  const { lang } = useI18n();
  const x = useText(alertText);
  const written = target === undefined ? '' : amountText(target, currency, lang === 'pl' ? ',' : '.');
  const [typed, setTyped] = useState<string>();
  const [wrong, setWrong] = useState<'amount' | 'high'>();
  return {
    value: typed ?? written,
    error: wrong && (wrong === 'high' ? x.targetTooHigh : x.badAmount),
    type(text: string) {
      setTyped(text);
      setWrong(undefined);
    },
    read(): number | undefined | null {
      const minor = parseAmount(typed ?? written, currency);
      const found = minor === null || minor === 0 ? 'amount' : minor !== undefined && minor >= price ? 'high' : undefined;
      setWrong(found);
      return found ? null : minor;
    },
    clear() {
      setTyped(undefined);
      setWrong(undefined);
    },
  };
}

export function TargetForm({ field, label, hint, open, busy, onSubmit }: { field: ReturnType<typeof useTarget>; label: string; hint?: string; open: boolean; busy: boolean; onSubmit: () => void }) {
  const x = useText(alertText);
  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (!busy) onSubmit();
  };
  return (
    <form noValidate onSubmit={submit} className="flex flex-wrap items-end gap-2">
      <Input label={label} hint={hint} inputMode="decimal" autoComplete="off" value={field.value} error={field.error} onChange={(event) => field.type(event.target.value)} />
      {open && (
        <Button type="submit" variant="secondary" loading={busy}>
          {x.saveTarget}
        </Button>
      )}
    </form>
  );
}

/**
 * Says what waits for a verified contact address, by default the mails of the alerts, and how to verify it. The profile
 * alone says which it is.
 */
export function VerifyAddress({ user, words }: { user: string; words?: Pick<(typeof alertText)['en'], 'unverified' | 'unverifiedLater' | 'unchecked'> }) {
  const alerts = useText(alertText);
  const x = { ...alerts, ...words };
  const [profile, setProfile] = useState<Profile | 'failed'>();
  const [round, setRound] = useState(0);
  const { verified, renewed } = useAccount();
  useEffect(() => {
    let live = true;
    loadProfile(user).then(
      (held) => live && setProfile(held),
      () => live && setProfile((now) => now ?? 'failed'),
    );
    return () => {
      live = false;
    };
  }, [user, verified, renewed, round]);
  const reread = useCallback(() => setRound((n) => n + 1), []);
  if (profile === undefined) return null;
  if (profile === 'failed') return <p className="type-small text-muted">{x.unchecked}</p>;
  if (profile.verified) return null;
  const email = profile.details.contact_email;
  return (
    <div className="flex flex-col items-start gap-2">
      <p className="font-semibold text-warning">{x.unverified}</p>
      <p className="type-small text-muted">{x.unverifiedLater}</p>
      {email ? (
        <EmailStatus key={email} email={email} verified={false} reread={reread} />
      ) : (
        <Link to="/account/profile" className="focus-ring inline-flex min-h-11 items-center rounded-sm type-small font-semibold underline hover:text-accent">
          {x.addAddress}
        </Link>
      )}
    </div>
  );
}
