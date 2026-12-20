import { useEffect, useState } from 'react';
import type { FormEvent } from 'react';
import { CheckCircle2, MailOpen } from 'lucide-react';
import { Link, useLocation, useSearchParams } from 'react-router';
import { RuleList } from '@kovan/ds/components/Account';
import { Button } from '@kovan/ds/components/Button';
import { Input } from '@kovan/ds/components/Field';
import { Banner } from '@kovan/ds/components/Feedback';
import { cx } from '@kovan/ds/lib/cx';
import { authApi } from '../../api/account';
import { AuthFrame, PasswordInput, isEmail, passwordRules } from '../../features/account/auth';
import { useText } from '../../i18n';
import { accountText, authText } from '../../i18n/account';
import { clock } from '../../state/clock';
import { emit } from '../../state/hood';

type Step = 'request' | 'sent' | 'new' | 'done';
const steps: Step[] = ['request', 'sent', 'new', 'done'];
const COOLDOWN = 30_000;

export function Reset() {
  const text = useText(authText);
  const x = useText(accountText);
  const location = useLocation();
  const [params, setParams] = useSearchParams();
  const raw = params.get('step') as Step | null;
  const step: Step = raw && steps.includes(raw) ? raw : 'request';
  const go = (next: Step) => setParams(next === 'request' ? {} : { step: next }, { state: location.state });
  const [email, setEmail] = useState('');
  const [error, setError] = useState<string | undefined>();
  const [down, setDown] = useState(false);
  const [busy, setBusy] = useState(false);
  const [sentAt, setSentAt] = useState(() => clock.now());
  const [now, setNow] = useState(() => clock.now());
  const [resent, setResent] = useState(false);
  const [password, setPassword] = useState('');
  const [confirm, setConfirm] = useState('');
  const [pwErrors, setPwErrors] = useState<{ password?: string; confirm?: string }>({});
  const rules = passwordRules(password, email, text);

  useEffect(() => {
    if (step !== 'sent') return;
    const id = window.setInterval(() => setNow(clock.now()), 1000);
    return () => window.clearInterval(id);
  }, [step]);

  const attempt = async (action: () => Promise<void>) => {
    setBusy(true);
    setDown(false);
    try {
      await action();
      return true;
    } catch {
      setDown(true);
      return false;
    } finally {
      setBusy(false);
    }
  };

  const request = async (event: FormEvent) => {
    event.preventDefault();
    const problem = email.trim() === '' ? text.emailRequired : !isEmail(email) ? text.emailInvalid : undefined;
    setError(problem);
    if (problem) return;
    if (await attempt(() => authApi.requestReset(email))) {
      emit({ name: 'accounts.password_reset_requested', plain: { en: 'Swarog queued a reset email', pl: 'Swarog zlecił wysłanie e-maila z resetem' }, source: 'shop', destination: 'swarog', path: ['shop', 'swarog'], payload: { channel: 'mail.send_requested', ttl_minutes: 30 }, proposed: true });
      setSentAt(clock.now());
      setNow(clock.now());
      go('sent');
    }
  };

  const resend = async () => {
    if (await attempt(() => authApi.requestReset(email))) {
      setSentAt(clock.now());
      setNow(clock.now());
      setResent(true);
    }
  };

  const save = async (event: FormEvent) => {
    event.preventDefault();
    const next = { password: rules.every((r) => r.met) ? undefined : text.passwordWeak, confirm: confirm !== password ? text.mismatch : undefined };
    setPwErrors(next);
    if (next.password || next.confirm) return;
    if (await attempt(() => authApi.completeReset(password))) go('done');
  };

  const wait = Math.ceil((COOLDOWN - (now - sentAt)) / 1000);
  const index = steps.indexOf(step);
  const labels = [text.stepRequest, text.stepInbox, text.stepNew, text.stepDone];
  const titles: Record<Step, [string, string]> = {
    request: [text.resetTitle, text.resetLead],
    sent: [text.inboxTitle, text.inboxBody(email)],
    new: [text.newTitle, text.newLead],
    done: [text.doneTitle, text.doneBody],
  };
  const signInLink = (
    <Link to="/signin" state={location.state} className="focus-ring inline-flex min-h-11 items-center rounded-sm type-small font-semibold text-accent hover:underline">
      {text.backToSignIn}
    </Link>
  );

  return (
    <AuthFrame title={titles[step][0]} lead={titles[step][1]} aside={<MailOpen aria-hidden="true" className="size-16 text-accent" />}>
      <ol aria-label={text.steps} className="grid grid-cols-4 gap-2">
        {labels.map((label, i) => (
          <li key={label} aria-current={i === index ? 'step' : undefined} className="flex flex-col gap-2">
            <span aria-hidden="true" className={cx('h-1 rounded-pill transition motion-heat', i <= index ? 'bg-accent' : 'bg-line')} />
            <span className={cx('type-caption', i === index ? 'font-semibold text-text' : 'text-muted')}>{label}</span>
          </li>
        ))}
      </ol>

      {down ? (
        <Banner tone="danger" title={x.failed}>
          {x.failedBody}
        </Banner>
      ) : null}

      {step === 'request' ? (
        <form noValidate onSubmit={request} className="flex flex-col gap-5">
          <Input label={text.email} type="email" autoComplete="email" inputMode="email" value={email} error={error} onChange={(event) => setEmail(event.target.value)} />
          <div className="flex flex-wrap items-center gap-4">
            <Button type="submit" size="lg" loading={busy}>
              {text.sendLink}
            </Button>
            {signInLink}
          </div>
        </form>
      ) : null}

      {step === 'sent' ? (
        <div className="flex flex-col gap-5">
          <div className="flex flex-col gap-3 rounded-skin border-skin border-dashed border-accent p-5">
            <p className="type-small text-muted">{text.inboxDemo}</p>
            <Button className="self-start" iconStart={<MailOpen aria-hidden="true" className="size-5" />} onClick={() => go('new')}>
              {text.openLink}
            </Button>
          </div>
          <p className="type-small text-muted">{text.spam}</p>
          <div className="flex flex-wrap items-center gap-4">
            <Button variant="secondary" disabled={wait > 0} loading={busy} onClick={resend}>
              {text.resend}
            </Button>
            <span aria-live="polite" className="type-small text-muted">
              {wait > 0 ? text.resendIn(wait) : resent ? text.resent : ''}
            </span>
          </div>
          <div className="flex flex-wrap gap-4">
            <button type="button" onClick={() => go('request')} className="focus-ring inline-flex min-h-11 items-center rounded-sm type-small font-semibold text-accent hover:underline">
              {text.otherEmail}
            </button>
            {signInLink}
          </div>
        </div>
      ) : null}

      {step === 'new' ? (
        <form noValidate onSubmit={save} className="flex flex-col gap-5">
          <div className="flex flex-col gap-3">
            <PasswordInput label={text.newPassword} autoComplete="new-password" value={password} error={pwErrors.password} onChange={(event) => setPassword(event.target.value)} />
            <RuleList label={text.rulesLabel} rules={rules} metLabel={text.met} missingLabel={text.missing} />
          </div>
          <PasswordInput label={text.confirm} autoComplete="new-password" value={confirm} error={pwErrors.confirm} onChange={(event) => setConfirm(event.target.value)} />
          <Button type="submit" size="lg" className="self-start" loading={busy}>
            {text.setPassword}
          </Button>
        </form>
      ) : null}

      {step === 'done' ? (
        <div className="flex flex-col items-start gap-5">
          <CheckCircle2 aria-hidden="true" className="size-12 text-success" />
          <Link to="/signin" state={location.state} className="focus-ring inline-flex min-h-12 items-center rounded-skin border-skin border-accent bg-accent px-6 font-semibold text-on-accent transition motion-strike hover:shadow-glow">
            {text.submit}
          </Link>
        </div>
      ) : null}
    </AuthFrame>
  );
}
