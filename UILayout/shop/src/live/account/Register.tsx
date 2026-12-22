import { useRef, useState } from 'react';
import { Check, Circle } from 'lucide-react';
import { Link, useLocation } from 'react-router';
import { Button } from '@kovan/ds/components/Button';
import { Input } from '@kovan/ds/components/Field';
import { useI18n, useText } from '../../i18n/core';
import { SignedOutOnly, useAuthForm } from './Form';
import type { Refusal } from './Form';
import { AuthFrame, PasswordInput } from './Frame';
import { isEmail, passwordRules } from './rules';
import { session } from './session';
import { accountText } from './text';

export function Register() {
  const text = useText(accountText);
  const { state } = useLocation();
  const { lang } = useI18n();
  const [email, setEmail] = useState('');
  const [password, setPassword] = useState('');
  const [name, setName] = useState('');
  const reason = useRef('');
  const form = useAuthForm({
    check: () => ({
      email: !email.trim() ? text.emailRequired : !isEmail(email) ? text.emailInvalid : undefined,
      password: password ? undefined : text.passwordRequired,
    }),
    send: () => session.signIn('register', { email: email.trim(), password, display_name: name.trim(), language: lang }, (said) => (reason.current = said)),
    refusal: (status): Refusal => {
      // accounts answers 409 for a taken email and for a public name with no free handle.
      if (status === 409 && reason.current.includes('free handle')) return { title: text.nameTaken, body: text.nameTakenBody };
      if (status === 409) return { title: text.taken, body: text.takenBody };
      if (status === 404) return { title: text.closed, body: text.closedBody };
      if (status === 400) return { title: text.rejected, body: text.rejectedBody };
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
  return (
    <SignedOutOnly busy={form.busy}>
      <AuthFrame title={text.registerTitle} lead={text.registerLead}>
        <form noValidate onSubmit={(event) => void form.submit(event)} className="flex max-w-md flex-col gap-4">
          {form.alert}
          <Input id="email" name="email" type="email" autoComplete="username" required label={text.email} value={email} error={form.errors.email} onChange={(e) => setEmail(e.target.value)} />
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
          <Input id="display_name" name="display_name" autoComplete="nickname" label={text.publicName} hint={text.publicNameHint} value={name} onChange={(e) => setName(e.target.value)} />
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
