import { useRef, useState } from 'react';
import { Check, Circle } from 'lucide-react';
import { Link, useLocation } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Banner } from '@kovan/ds/components/Feedback';
import { Input } from '@kovan/ds/components/Field';
import { useI18n, useText } from '../../i18n/core';
import { orderEmail } from '../checkout/orderEmail';
import { SignedOutOnly, useAuthForm } from './Form';
import type { Refusal } from './Form';
import { AuthFrame, PasswordInput } from './Frame';
import { register } from './me';
import { afterRegistering, emailIn, isEmail, passwordRules, returnPath } from './rules';
import { session, useAccount } from './session';
import type { Registration } from './session';
import { accountText } from './text';
import { useMe } from './useMe';

/** For a visitor, and for a signed-in guest, who stays the same customer. */
export function Register() {
  const text = useText(accountText);
  const { state } = useLocation();
  const { lang } = useI18n();
  const { status, userId, note, asked, guestsCannotRegister } = useAccount();
  const me = useMe(userId, status === 'signedIn' && !guestsCannotRegister);
  const guest = status === 'signedIn' && me.status === 'ready' && me.data.guest;
  const [typed, setTyped] = useState<string | undefined>(() => emailIn(state) || undefined);
  const { order } = (state ?? {}) as { order?: string };
  const email = typed ?? (guest ? orderEmail(order) : undefined) ?? '';
  const [password, setPassword] = useState('');
  const [name, setName] = useState('');
  const reason = useRef('');
  const form = useAuthForm<Exclude<Registration, number>>({
    check: () => ({
      email: !email.trim() ? text.emailRequired : !isEmail(email) ? text.emailInvalid : undefined,
      password: password ? undefined : text.passwordRequired,
    }),
    send: async () => {
      reason.current = '';
      // The kept email goes with the registration; the form holds on to it.
      setTyped(email);
      const answer = await register({ email: email.trim(), password, name: name.trim(), language: lang }, (said) => (reason.current = said));
      if (answer === 'already') me.reload();
      return answer;
    },
    landing: (asked) => returnPath(afterRegistering(asked)),
    refusal: (status): Refusal => {
      if (status === 'gone') return { title: text.maybeRegistered, body: text.maybeRegisteredBody };
      if (status === 'unsure') return { title: text.maybeRegistered, body: text.registerUnsureBody };
      if (status === 'kept') return { title: text.unavailable, body: text.registerKeptBody };
      if (status === 401 && reason.current.includes('suspended')) return { title: text.suspended, body: text.suspendedBody };
      if (status === 'ended' || status === 401) return { title: text.sessionEnded, body: text.sessionEndedBody };
      // accounts answers 409 for a taken email and for a public name with no free handle.
      if (status === 409 && reason.current.includes('free handle')) return { title: text.nameTaken, body: text.nameTakenBody };
      if (status === 409 && guest) {
        return {
          title: text.taken,
          body: text.takenGuestBody,
          action: (
            <Link to="/signin" state={{ ...(state as object | null), email: email.trim() }} className={buttonClass({ variant: 'secondary', size: 'sm' })}>
              {text.signInThere}
            </Link>
          ),
        };
      }
      if (status === 409) return { title: text.taken, body: text.takenBody };
      if (status === 404) return { title: text.closed, body: text.closedBody };
      if (status === 400) return { title: text.rejected, body: guest ? text.rejectedGuestBody : text.rejectedBody };
      if (status === 429) return { title: text.limited, body: text.limitedBody };
      return { title: text.unavailable, body: text.unavailableBody };
    },
  });
  const rules = passwordRules(password, email);
  const list = [
    { label: text.ruleLength, met: rules.length },
    { label: text.ruleCases, met: rules.cases },
    { label: text.ruleDigit, met: rules.digit },
    { label: text.ruleEmail, met: rules.notEmail },
  ];
  if (status === 'signedOut' && note === 'registerUnanswered' && !form.busy) {
    return (
      <AuthFrame title={text.registerTitle} lead={text.registerLead}>
        <div role="alert" className="max-w-md">
          <Banner tone="warning" title={text.maybeRegistered}>
            {text.maybeRegisteredBody}
          </Banner>
        </div>
        <div className="flex flex-wrap gap-3">
          <Link to="/signin" state={{ ...afterRegistering(state), email: asked }} className={buttonClass({ variant: 'primary', size: 'md' })}>
            {text.signIn}
          </Link>
          <Button variant="ghost" onClick={session.clearNote}>
            {text.registerAnew}
          </Button>
        </div>
      </AuthFrame>
    );
  }
  return (
    <SignedOutOnly busy={form.busy} me={guestsCannotRegister ? undefined : me}>
      <AuthFrame title={text.registerTitle} lead={guest ? text.registerGuestLead : text.registerLead}>
        <form noValidate onSubmit={(event) => void form.submit(event)} className="flex max-w-md flex-col gap-4">
          {form.alert}
          <Input id="email" name="email" type="email" autoComplete="username" required label={text.email} value={email} error={form.errors.email} onChange={(e) => setTyped(e.target.value)} />
          <PasswordInput id="password" name="password" autoComplete="new-password" required label={text.password} value={password} error={form.errors.password} onChange={(e) => setPassword(e.target.value)} />
          <ul aria-label={text.rulesLabel} className="flex flex-col gap-1 type-caption">
            {list.map((rule) => (
              <li key={rule.label} className={rule.met ? 'flex items-center gap-2 text-success' : 'flex items-center gap-2 text-muted'}>
                {rule.met ? <Check aria-hidden="true" className="size-4" /> : <Circle aria-hidden="true" className="size-4" />}
                {rule.label}
                <span className="sr-only">: {rule.met ? text.met : text.missing}</span>
              </li>
            ))}
          </ul>
          {!guest && <Input id="display_name" name="display_name" autoComplete="nickname" label={text.publicName} hint={text.publicNameHint} value={name} onChange={(e) => setName(e.target.value)} />}
          <Button type="submit" loading={form.busy}>
            {text.create}
          </Button>
        </form>
        <p className="type-body">
          {text.haveAccount}{' '}
          <Link to="/signin" state={state} className="focus-ring rounded-sm font-semibold underline">
            {text.signIn}
          </Link>
        </p>
      </AuthFrame>
    </SignedOutOnly>
  );
}
